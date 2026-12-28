//! PTY 하나와 그 위에서 도는 자식 프로세스의 수명.

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::fcntl::{FcntlArg, FdFlag, OFlag, fcntl};
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::pty::{Winsize, openpty};
use nix::sys::signal::{Signal, killpg};
use nix::sys::termios::{InputFlags, SetArg, tcgetattr, tcsetattr};
use nix::unistd::{Pid, pipe, read, setsid, write};
use otter_proto::{DATA_CHUNK_LEN, Queue, TermSize, deadline_after};

use crate::os;

/// 셸 종료 후 남은 출력을 거두는 최대 시간. 백그라운드 작업이 계속 출력해도 여기서 끊는다.
const DRAIN_LIMIT: Duration = Duration::from_millis(500);
/// 이만큼 새 출력이 없으면 다 거둔 것으로 본다.
const DRAIN_IDLE_MS: u8 = 20;
/// 터미널을 닫은 뒤 셸이 스스로 정리하기를 기다리는 시간.
const HANGUP_GRACE: Duration = Duration::from_millis(500);
/// 종료 신호를 보낸 뒤 다음 단계로 넘어가기 전에 기다리는 시간.
pub(crate) const KILL_GRACE: Duration = Duration::from_secs(2);
/// `SIGKILL` 뒤 커널이 프로세스를 거둘 때까지 기다리는 시간.
const REAP_LIMIT: Duration = Duration::from_millis(500);

pub(crate) type InputQueue = Queue<Vec<u8>>;

fn winsize(size: TermSize) -> Winsize {
    Winsize {
        ws_row: size.rows(),
        ws_col: size.cols(),
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

/// PTY에서 실행할 프로그램.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub argv: Vec<String>,
    /// 서버 프로세스의 환경 변수를 물려주지 않는다. 로그인 프로그램에 사용한다.
    pub clean_env: bool,
}

impl CommandSpec {
    fn command(&self, term: &str) -> io::Result<Command> {
        let (program, args) = self
            .argv
            .split_first()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty command"))?;
        let mut command = Command::new(program);
        command.args(args);
        if self.clean_env {
            command
                .env_clear()
                .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
                .current_dir("/");
        } else {
            // 서버를 띄운 터미널의 크기가 새 PTY의 크기를 가리지 않게 한다.
            command.env_remove("COLUMNS").env_remove("LINES");
        }
        command.env("TERM", term);
        Ok(command)
    }
}

pub(crate) struct Pty {
    master: Arc<File>,
    /// 서버도 slave를 열어 둔다. `/bin/login`은 `vhangup()` 전후로 slave를 모두 닫았다가 다시
    /// 여는데, 그 순간 master 읽기가 `EIO`로 끝나는 것을 막는다.
    _slave: OwnedFd,
    child: Child,
    input: Arc<InputQueue>,
    /// 닫으면 입출력 스레드가 `poll`에서 깨어난다.
    wake: OwnedFd,
    draining: Arc<AtomicBool>,
    reader_done: Receiver<()>,
}

impl Pty {
    /// 자식을 새 세션의 리더로, 이 PTY를 제어 터미널로 하여 실행한다.
    ///
    /// `input`에 들어온 바이트를 자식에게 전달하고, PTY가 끝나면 닫는다.
    /// `on_output`이 `false`를 반환하면 출력 읽기를 멈춘다. `on_exit`는 자식이 끝나거나 그 상태를
    /// 알 수 없게 되었을 때(오류) 한 번 호출된다.
    pub(crate) fn spawn(
        spec: &CommandSpec,
        term: &str,
        size: TermSize,
        input: Arc<InputQueue>,
        on_output: impl Fn(Vec<u8>) -> bool + Send + 'static,
        on_exit: impl FnOnce(io::Result<()>) + Send + 'static,
    ) -> io::Result<Self> {
        let pair = openpty(&winsize(size), None)?;
        let (wake_reader, wake) = pipe()?;
        for fd in [&pair.master, &pair.slave, &wake_reader, &wake] {
            fcntl(fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC))?;
        }
        fcntl(&pair.master, FcntlArg::F_SETFL(OFlag::O_NONBLOCK))?;

        // 줄 편집 모드에서 백스페이스가 한글 한 글자를 통째로 지우게 한다.
        let mut attributes = tcgetattr(&pair.slave)?;
        attributes.input_flags |= InputFlags::IUTF8;
        tcsetattr(&pair.slave, SetArg::TCSANOW, &attributes)?;

        let mut command = spec.command(term)?;
        command
            .stdin(pair.slave.try_clone()?)
            .stdout(pair.slave.try_clone()?)
            .stderr(pair.slave.try_clone()?);
        // SAFETY: fork와 exec 사이에서 async-signal-safe한 시스템 콜만 호출한다.
        unsafe {
            command.pre_exec(|| {
                // 부모가 무시하거나 막아 둔 시그널(SIGHUP 등)을 자식이 물려받지 않게 초기화한다.
                for sig in [
                    libc::SIGHUP,
                    libc::SIGINT,
                    libc::SIGQUIT,
                    libc::SIGTERM,
                    libc::SIGTSTP,
                    libc::SIGTTIN,
                    libc::SIGTTOU,
                    libc::SIGPIPE,
                ] {
                    libc::signal(sig, libc::SIG_DFL);
                }
                let mut empty: libc::sigset_t = std::mem::zeroed();
                if libc::sigemptyset(&raw mut empty) == -1
                    || libc::sigprocmask(libc::SIG_SETMASK, &raw const empty, std::ptr::null_mut())
                        == -1
                {
                    return Err(io::Error::last_os_error());
                }
                setsid()?;
                if libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn().map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("cannot run {}: {error}", spec.argv[0]),
            )
        })?;

        let master = Arc::new(File::from(pair.master));
        let wake_reader = Arc::new(wake_reader);
        let draining = Arc::new(AtomicBool::new(false));
        let (reader_done_tx, reader_done) = mpsc::channel();

        let pid = child.id();
        let pty = Self {
            master: master.clone(),
            _slave: pair.slave,
            child,
            input: input.clone(),
            wake,
            draining: draining.clone(),
            reader_done,
        };
        let started = os::spawn("pty-output", {
            let (master, wake) = (master.clone(), wake_reader.clone());
            move || {
                pump_output(&master, &wake, &draining, on_output);
                drop(master);
                let _ = reader_done_tx.send(());
            }
        })
        .and_then(|()| {
            os::spawn("pty-input", move || {
                pump_input(&master, &wake_reader, &input)
            })
        })
        .and_then(|()| os::spawn("pty-wait", move || on_exit(wait_without_reaping(pid))));
        match started {
            Ok(()) => Ok(pty),
            // 이미 실행된 로그인 프로그램을 돌보는 이 없이 남기지 않는다.
            Err(error) => {
                pty.terminate(KILL_GRACE);
                Err(error)
            }
        }
    }

    /// 커널이 전경 프로세스 그룹에 `SIGWINCH`를 보낸다.
    pub fn resize(&self, size: TermSize) -> io::Result<()> {
        let size = winsize(size);
        // SAFETY: 열려 있는 fd와 유효한 winsize 포인터를 넘긴다.
        let result = unsafe {
            libc::ioctl(
                self.master.as_raw_fd(),
                libc::TIOCSWINSZ as _,
                &raw const size,
            )
        };
        Errno::result(result)?;
        Ok(())
    }

    /// 자식이 스스로 끝난 뒤 남은 출력을 전달하고, 같은 프로세스 그룹에 남은 작업을 정리한다.
    pub fn finish(self) {
        self.draining.store(true, Ordering::Release);
        self.stop(DRAIN_LIMIT * 2).end(KILL_GRACE);
    }

    /// 연결이 끊겼을 때 자식과 그 프로세스 그룹을 정리한다.
    ///
    /// 터미널이 닫힐 때 커널이 보내는 `SIGHUP` 하나로 끝나기를 먼저 기다린다. 신호를 곧바로 더 보내면
    /// `/bin/login`이 셸에 또 전달하고, bash는 `SIGHUP`이 겹치면 배경 작업에 전달하지 못한 채
    /// 끝나기도 한다.
    pub fn terminate(self, grace: Duration) {
        let mut group = self.stop(DRAIN_LIMIT);
        if !group.gone_within(HANGUP_GRACE) {
            group.end(grace);
        }
    }

    /// 입출력 스레드를 멈추고 터미널을 닫는다. master가 모두 닫히면 커널이 세션 리더와 전경
    /// 프로세스 그룹에 `SIGHUP`을 보낸다. 셸이 별도 그룹으로 띄운 전경 작업은 이렇게 끝난다.
    fn stop(self, limit: Duration) -> ProcessGroup {
        self.input.close();
        drop(self.wake);
        // 전송로가 막혀 전달이 끝나지 않으면 기다리지 않는다. 송신 큐가 닫힐 때 스레드도 끝난다.
        let _ = self.reader_done.recv_timeout(limit);
        ProcessGroup { leader: self.child }
    }
}

/// 자식과, 자식이 이끄는 프로세스 그룹.
struct ProcessGroup {
    leader: Child,
}

impl ProcessGroup {
    fn id(leader: &Child) -> Pid {
        Pid::from_raw(leader.id() as i32)
    }

    /// 그룹이 빌 때까지 `SIGHUP` → `SIGTERM` → `SIGKILL`로 강도를 높인다. 이미 비었으면 바로 끝난다.
    fn end(mut self, grace: Duration) {
        let group = Self::id(&self.leader);
        for signal in [Signal::SIGHUP, Signal::SIGTERM, Signal::SIGKILL] {
            let limit = match signal {
                Signal::SIGHUP if self.is_gone() => return,
                Signal::SIGKILL => REAP_LIMIT,
                _ => grace,
            };
            signal_group(group, signal);
            if self.gone_within(limit) {
                return;
            }
        }
        os::log(format_args!("some processes in group {group} did not end"));
    }

    fn gone_within(&mut self, limit: Duration) -> bool {
        let deadline = deadline_after(limit);
        loop {
            if self.is_gone() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// 리더뿐 아니라 그룹 전체가 사라졌는지 확인한다.
    ///
    /// 좀비도 그룹에 속하므로 먼저 리더를 거둔다. 그룹에 프로세스가 남아 있는 동안 커널은 그
    /// 번호를 다시 쓰지 않으므로, 거둔 뒤에도 남은 프로세스에 신호를 보낼 수 있다.
    fn is_gone(&mut self) -> bool {
        match self.leader.try_wait() {
            Ok(None) => false,
            Ok(Some(_)) => killpg(Self::id(&self.leader), None) == Err(Errno::ESRCH),
            Err(error) => {
                os::log(format_args!("cannot check the login process: {error}"));
                // 이미 거두어졌다면 그룹만 확인하면 되고, 그 밖의 오류에서는 끝났다고 가정하지 않는다.
                error.raw_os_error() == Some(libc::ECHILD)
                    && killpg(Self::id(&self.leader), None) == Err(Errno::ESRCH)
            }
        }
    }
}

/// 그룹이 이미 비었으면 실패해도 된다.
fn signal_group(group: Pid, signal: Signal) {
    let _ = killpg(group, signal);
}

/// 자식을 좀비로 남긴 채 종료만 기다린다. 거두기 전까지는 PID가 재사용되지 않는다.
fn wait_without_reaping(pid: u32) -> io::Result<()> {
    loop {
        // SAFETY: siginfo_t는 0으로 채워도 유효하고 waitid가 덮어쓴다.
        let result = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &raw mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        match Errno::result(result) {
            Ok(_) => return Ok(()),
            Err(Errno::EINTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

/// PTY 출력을 읽어 넘긴다. `wake`가 닫히면 멈추되, `draining`이면 남은 출력까지 거둔다.
fn pump_output(
    master: &File,
    wake: &OwnedFd,
    draining: &AtomicBool,
    on_output: impl Fn(Vec<u8>) -> bool,
) {
    let mut buffer = vec![0; DATA_CHUNK_LEN];
    let mut drain_deadline = None;
    loop {
        let ready = match drain_deadline {
            None => {
                let ready = wait_ready(master, PollFlags::POLLIN, Some(wake), PollTimeout::NONE);
                if ready == Ready::Woken {
                    if !draining.load(Ordering::Acquire) {
                        return;
                    }
                    drain_deadline = Some(Instant::now() + DRAIN_LIMIT);
                    continue;
                }
                ready
            }
            Some(deadline) if Instant::now() >= deadline => return,
            Some(_) => wait_ready(master, PollFlags::POLLIN, None, DRAIN_IDLE_MS.into()),
        };
        if ready != Ready::Io {
            return;
        }
        match read(master, &mut buffer) {
            Err(Errno::EAGAIN | Errno::EINTR) => {}
            // EIO는 리눅스에서 slave가 모두 닫혔음을 뜻한다.
            Ok(0) | Err(_) => return,
            Ok(len) => {
                if !on_output(buffer[..len].to_vec()) {
                    return;
                }
            }
        }
    }
}

fn pump_input(master: &File, wake: &OwnedFd, input: &InputQueue) {
    while let Some(bytes) = input.pop() {
        let mut rest = &bytes[..];
        while !rest.is_empty() {
            if wait_ready(master, PollFlags::POLLOUT, Some(wake), PollTimeout::NONE) != Ready::Io {
                return;
            }
            match write(master, rest) {
                Ok(len) => rest = &rest[len..],
                Err(Errno::EAGAIN | Errno::EINTR) => {}
                Err(_) => return,
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Ready {
    Io,
    Woken,
    TimedOut,
}

fn wait_ready(
    fd: &impl AsFd,
    interest: PollFlags,
    wake: Option<&OwnedFd>,
    timeout: PollTimeout,
) -> Ready {
    let mut fds = vec![PollFd::new(fd.as_fd(), interest)];
    fds.extend(wake.map(|wake| PollFd::new(wake.as_fd(), PollFlags::POLLIN)));
    loop {
        match poll(&mut fds, timeout) {
            Err(Errno::EINTR) => {}
            Err(_) | Ok(0) => return Ready::TimedOut,
            Ok(_) if fds.get(1).is_some_and(|wake| wake.any() == Some(true)) => {
                return Ready::Woken;
            }
            Ok(_) => return Ready::Io,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: Duration = Duration::from_secs(10);

    fn argv(argv: &[&str]) -> CommandSpec {
        CommandSpec {
            argv: argv.iter().map(|arg| arg.to_string()).collect(),
            clean_env: false,
        }
    }

    fn script(script: &str) -> CommandSpec {
        argv(&["/bin/sh", "-c", script])
    }

    struct Running {
        pty: Pty,
        output: Receiver<Vec<u8>>,
        exit: Receiver<io::Result<()>>,
        seen: Vec<u8>,
    }

    fn start(spec: &CommandSpec) -> Running {
        let (output_tx, output) = mpsc::channel();
        let (exit_tx, exit) = mpsc::channel();
        let pty = Pty::spawn(
            spec,
            "xterm-256color",
            TermSize::new(91, 27).unwrap(),
            Arc::new(Queue::new(4, usize::MAX, Vec::len)),
            move |bytes| output_tx.send(bytes).is_ok(),
            move |result| {
                let _ = exit_tx.send(result);
            },
        )
        .unwrap();
        Running {
            pty,
            output,
            exit,
            seen: Vec::new(),
        }
    }

    impl Running {
        /// 출력이 조건을 만족할 때까지 기다린다. 여러 조각에 걸친 글자도 맞게 읽도록 바이트를 모두
        /// 모은 뒤 해석한다.
        fn wait_for<T>(&mut self, find: impl Fn(&str) -> Option<T>) -> T {
            let deadline = Instant::now() + LIMIT;
            loop {
                let text = String::from_utf8_lossy(&self.seen).into_owned();
                if let Some(found) = find(&text) {
                    return found;
                }
                let wait = deadline.saturating_duration_since(Instant::now());
                let bytes = self
                    .output
                    .recv_timeout(wait)
                    .unwrap_or_else(|_| panic!("not found in {text:?}"));
                self.seen.extend(bytes);
            }
        }

        /// `name=<pid>.` 형식으로 출력된 PID. 되돌아온 입력의 `name=$$.`는 숫자가 아니라 지나친다.
        fn pid(&mut self, name: &str) -> Pid {
            let prefix = format!("{name}=");
            let pid = self.wait_for(|text| {
                text.split(&prefix)
                    .skip(1)
                    .find_map(|rest| rest.split_once('.')?.0.parse().ok())
            });
            Pid::from_raw(pid)
        }

        fn run_to_end(self) -> String {
            self.exit.recv_timeout(LIMIT).unwrap().unwrap();
            self.pty.finish();
            let bytes: Vec<u8> = self.output.iter().flatten().collect();
            String::from_utf8(bytes).unwrap()
        }
    }

    /// 부모가 바뀐 프로세스는 init이 거둘 때까지 잠깐 좀비로 남는다.
    fn assert_gone(pid: Pid) {
        let deadline = Instant::now() + LIMIT;
        while !is_dead(pid) {
            assert!(Instant::now() < deadline, "process {pid} is still alive");
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// 사라졌거나 좀비이면 참.
    #[cfg(target_os = "linux")]
    fn is_dead(pid: Pid) -> bool {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat.rsplit(") ").next().unwrap().starts_with('Z'),
            Err(_) => true,
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn is_dead(pid: Pid) -> bool {
        let output = Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        let state = String::from_utf8(output.stdout).unwrap();
        state.trim().is_empty() || state.trim().starts_with('Z')
    }

    #[test]
    fn child_gets_a_controlling_terminal_with_size_and_term() {
        let output = start(&script("stty size </dev/tty; echo term=$TERM")).run_to_end();
        assert_eq!(output, "27 91\r\nterm=xterm-256color\r\n");
    }

    #[test]
    fn output_written_right_before_exit_is_not_lost() {
        let output = start(&script("seq 1 3000; echo last-line")).run_to_end();
        // macOS는 출력 버퍼가 찬 순간의 `\r`을 두 번 내보내기도 하므로 줄 단위로 비교한다.
        let mut lines = output.lines().map(|line| line.trim_end_matches('\r'));
        for n in 1..=3000 {
            assert_eq!(lines.next(), Some(n.to_string().as_str()));
        }
        assert_eq!(lines.collect::<Vec<_>>(), ["last-line"]);
    }

    #[test]
    fn clean_env_hides_the_server_environment() {
        let mut spec = script("env");
        spec.clean_env = true;
        let output = start(&spec).run_to_end();
        assert!(output.contains("TERM=xterm-256color"), "{output:?}");
        assert!(!output.contains("CARGO"), "{output:?}");
    }

    #[test]
    fn missing_program_is_an_error() {
        let result = Pty::spawn(
            &argv(&["/nonexistent/login"]),
            "xterm",
            TermSize::default(),
            Arc::new(Queue::new(1, usize::MAX, Vec::len)),
            |_| true,
            |_| {},
        );
        let error = result.err().unwrap().to_string();
        assert!(error.contains("/nonexistent/login"), "{error}");
    }

    #[test]
    fn terminate_hangs_up_first() {
        let file = std::env::temp_dir().join(format!("otter-cli-hup-{}", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let mut running = start(&argv(&[
            "/bin/sh",
            "-c",
            "trap 'echo TERM >>\"$1\"' TERM; trap 'echo HUP >>\"$1\"; exit' HUP; \
             echo ready; while :; do sleep 0.05; done",
            "sh",
            file.to_str().unwrap(),
        ]));
        running.wait_for(|text| text.contains("ready").then_some(()));
        running.pty.terminate(LIMIT);
        // 시간이 아니라 자식이 실제로 받은 신호로 확인한다.
        let received = std::fs::read_to_string(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        // 커널도 터미널이 닫힐 때 SIGHUP을 보내므로 두 번 이상 받을 수 있다.
        assert!(received.starts_with("HUP\n"), "{received:?}");
        assert!(!received.contains("TERM"), "{received:?}");
    }

    /// 터미널이 닫힌 것만으로 끝나는 중이면 신호를 더 보내지 않는다.
    ///
    /// 셸이 전경 작업을 별도 그룹에서 실행하는 동안, 셸의 그룹에 있는 감시 프로세스는 커널의
    /// `SIGHUP`을 받지 않고 `killpg`로 보낸 신호만 받는다. 셸이 사라진 뒤 스스로 끝난다.
    #[test]
    fn terminate_does_not_repeat_the_hangup() {
        let file = std::env::temp_dir().join(format!("otter-cli-extra-{}", std::process::id()));
        std::fs::write(&file, "").unwrap();
        let mut running = start(&argv(&[
            "/bin/sh",
            "-c",
            "(trap 'echo EXTRA >>\"$1\"; exit' HUP TERM; echo watcher; \
              while kill -0 $$ 2>/dev/null; do sleep 0.02; done; sleep 0.1) & \
             set -m; /bin/sh -c 'echo job=$$.; exec sleep 1000'",
            "sh",
            file.to_str().unwrap(),
        ]));
        running.wait_for(|text| text.contains("watcher").then_some(()));
        let job = running.pid("job");
        running.pty.terminate(LIMIT);
        assert_gone(job);
        let extra = std::fs::read_to_string(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        assert_eq!(extra, "");
    }

    #[test]
    fn terminate_kills_a_child_that_ignores_signals() {
        let mut running = start(&script(
            "trap '' HUP TERM; echo pid=$$.; while :; do sleep 0.05; done",
        ));
        let pid = running.pid("pid");
        running.pty.terminate(Duration::from_millis(200));
        assert_gone(pid);
    }

    /// 자식이 먼저 끝나도, 신호를 무시하는 손자가 같은 그룹에 남아 있으면 끝까지 정리해야 한다.
    /// 손자는 신호를 무시하기 시작한 뒤에 PID를 알린다.
    fn stubborn_grandchild() -> (Running, Pid) {
        let mut running = start(&script(
            "/bin/sh -c 'trap \"\" HUP TERM; echo grandchild=$$.; exec >/dev/null 2>&1; \
             while :; do sleep 0.05; done' </dev/null & read _",
        ));
        let grandchild = running.pid("grandchild");
        assert!(!is_dead(grandchild));
        (running, grandchild)
    }

    #[test]
    fn terminate_kills_the_group_even_after_the_child_is_gone() {
        let (running, grandchild) = stubborn_grandchild();
        running.pty.terminate(Duration::from_millis(200));
        assert_gone(grandchild);
    }

    #[test]
    fn finish_kills_jobs_left_in_the_group() {
        let (running, grandchild) = stubborn_grandchild();
        running.pty.input.push(b"\r".to_vec()).unwrap();
        running.exit.recv_timeout(LIMIT).unwrap().unwrap();
        assert!(!is_dead(grandchild));
        running.pty.finish();
        assert_gone(grandchild);
    }

    /// 대화형 셸은 전경 작업을 별도 그룹에서 실행한다. 이 작업은 터미널이 닫힐 때 끝난다.
    #[test]
    fn terminate_ends_a_foreground_job_in_its_own_group() {
        let mut running = start(&argv(&["/bin/sh", "-i"]));
        let command = "/bin/sh -c 'echo job=$$.; exec sleep 1000'\r";
        running.pty.input.push(command.into()).unwrap();
        let job = running.pid("job");
        assert_ne!(
            nix::unistd::getpgid(Some(job)),
            Ok(ProcessGroup::id(&running.pty.child))
        );
        running.pty.terminate(Duration::from_secs(1));
        assert_gone(job);
    }

    /// `nohup`이나 `tmux`처럼 별도 그룹에서 `SIGHUP`을 무시하는 작업은 일부러 남긴 것으로 본다.
    #[test]
    fn terminate_leaves_a_detached_job_alone() {
        let mut running = start(&argv(&["/bin/sh", "-i"]));
        let command = "/bin/sh -c 'trap \"\" HUP; echo job=$$.; exec sleep 1000' &\r";
        running.pty.input.push(command.into()).unwrap();
        let job = running.pid("job");
        running.pty.terminate(Duration::from_secs(1));
        let survived = !is_dead(job);
        let _ = nix::sys::signal::kill(job, Signal::SIGKILL);
        assert!(survived);
    }

    #[test]
    fn a_lost_child_is_an_error_not_an_exit() {
        let error = wait_without_reaping(std::process::id()).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::ECHILD));
    }
}
