//! 실제 `otter-cli` 바이너리를 TCP 모드로 띄워 태블릿 쪽 코어와 끝까지 연결해 본다.

use std::io::{self, BufRead, BufReader, Read};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use otter_client_core::{
    ClientConfig, ClientSession, CloseCause, Color, Key, Modifiers, Phase, Screen, Transport,
};
use otter_proto::{CloseReason, Packet, ReadyFlags, read_packet};

const WAIT: Duration = Duration::from_secs(15);

/// 다른 패키지의 바이너리는 Cargo가 경로를 알려 주지 않으므로 직접 빌드해 찾는다.
/// 미리 만들어 둔 바이너리는 `OTTER_CLI_BIN`으로 지정한다.
fn server_binary() -> &'static PathBuf {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        if let Some(path) = std::env::var_os("OTTER_CLI_BIN") {
            return path.into();
        }
        let output = Command::new(env!("CARGO"))
            .args(["build", "--quiet", "--message-format=json"])
            .args(["--package=otter-server", "--bin=otter-cli"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .stderr(Stdio::inherit())
            .output()
            .unwrap();
        assert!(output.status.success(), "building otter-cli failed");
        serde_json::Deserializer::from_slice(&output.stdout)
            .into_iter::<serde_json::Value>()
            .map(|message| message.expect("cargo prints valid JSON"))
            .filter(|message| {
                message["reason"] == "compiler-artifact" && message["target"]["name"] == "otter-cli"
            })
            .find_map(|message| message["executable"].as_str().map(PathBuf::from))
            .expect("cargo reports the executable")
    })
}

struct Server {
    child: Child,
    address: String,
}

impl Server {
    fn start(shell: &str) -> Self {
        let mut child = Command::new(server_binary())
            .args(["serve", "--tcp", "127.0.0.1:0", "--once", "--shell", shell])
            .env("PS1", "$ ")
            // C 로캘의 bash는 입력에서 한글 바이트를 버린다.
            .env("LC_ALL", "en_US.UTF-8")
            .env_remove("ENV")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let address = line.trim().strip_prefix("listening on ").unwrap().into();
        Self { child, address }
    }

    fn connect(&self) -> ClientSession {
        let stream = TcpStream::connect(&self.address).unwrap();
        self.greet(Transport::tcp(stream).unwrap())
    }

    fn greet(&self, transport: Transport) -> ClientSession {
        let session = ClientSession::start(transport, ClientConfig::default());
        let info = session.wait_ready(WAIT).expect("READY in time").unwrap();
        assert!(!info.hostname.is_empty());
        assert!(info.flags.contains(ReadyFlags::UNAUTHENTICATED_SHELL));
        session
    }

    fn wait_exit(&mut self) -> ExitStatus {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "server is still running");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn screen(session: &ClientSession) -> Screen {
    session.snapshot().screen
}

/// 화면이 조건을 만족할 때까지 기다린다. 연결이 끝난 뒤의 마지막 화면도 확인한다.
fn wait_screen(session: &ClientSession, matches: impl Fn(&Screen) -> bool) -> bool {
    let deadline = Instant::now() + WAIT;
    loop {
        let snapshot = session.snapshot();
        if matches(&snapshot.screen) {
            return true;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() || matches!(snapshot.phase, Phase::Closed(_)) {
            return false;
        }
        session.wait_update(snapshot.generation, remaining);
    }
}

/// 사람처럼 프롬프트가 나오고 화면이 멈춘 뒤에 입력한다.
///
/// busybox ash는 프롬프트마다 커서 위치를 묻고, 그 답에 곧바로 붙어 온 글자를 버린다. 멈춤을
/// 기다리는 것은 이 유실을 피하려는 것일 뿐이고, 명령이 끝났는지는 출력으로 확인한다.
#[track_caller]
fn type_command(session: &ClientSession, command: &str) {
    let at_prompt = wait_screen(session, |screen| screen.text().ends_with('$'));
    assert!(
        at_prompt,
        "no prompt on screen:\n{}",
        screen(session).text()
    );
    let mut generation = 0;
    loop {
        let latest = session.wait_update(generation, Duration::from_millis(100));
        if latest == generation {
            break;
        }
        generation = latest;
    }
    session.send_text(command).unwrap();
    session.send_key(Key::Enter, Modifiers::NONE).unwrap();
}

/// 명령을 실행하고, 끝났다는 고유한 표식이 출력될 때까지 기다린다.
#[track_caller]
fn run(session: &ClientSession, command: &str) {
    static COUNT: AtomicU32 = AtomicU32::new(1000);
    let n = COUNT.fetch_add(1, Ordering::Relaxed);
    // 되돌아온 입력에는 계산 전의 식만 보인다.
    type_command(session, &format!("{command}; echo done $(({n} + 1000))"));
    expect_line(session, &format!("done {}", n + 1000));
}

/// 입력이 되돌아온 줄과 구분하려고, 출력만으로 이루어진 줄을 찾는다.
#[track_caller]
fn expect_line(session: &ClientSession, expected: &str) {
    let found = wait_screen(session, |screen| {
        screen.text().lines().any(|line| line == expected)
    });
    assert!(
        found,
        "no line {expected:?} on screen:\n{}",
        screen(session).text()
    );
}

fn process_exists(pid: &str) -> bool {
    Command::new("kill")
        .args(["-0", pid])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

/// `$$`를 화면에서 읽는다.
fn shell_pid(session: &ClientSession) -> String {
    run(session, "echo pid=$$.");
    let read = |text: String| {
        text.lines()
            .filter_map(|line| {
                line.strip_prefix("pid=")?
                    .strip_suffix('.')
                    .map(String::from)
            })
            .find(|pid| pid.bytes().all(|byte| byte.is_ascii_digit()))
    };
    read(screen(session).text()).unwrap()
}

#[test]
fn command_screen_resize_and_exit() {
    let mut server = Server::start("/bin/sh");
    let session = server.connect();

    run(&session, "echo $((40 + 2)) $TERM");
    expect_line(&session, "42 xterm-256color");
    run(&session, "stty size");
    expect_line(&session, "24 80");

    // 색상과 한글이 셀 단위까지 정확한지 확인한다.
    run(&session, r"clear; printf '\033[1;32m한글\033[0m ok\n'");
    expect_line(&session, "한글 ok");
    let screen = screen(&session);
    let row = screen
        .text()
        .lines()
        .position(|line| line == "한글 ok")
        .unwrap() as u16;
    let cell = |col| screen.cell(row, col).unwrap();
    assert!(cell(0).text == "한" && cell(0).wide && cell(0).bold);
    assert_eq!(cell(0).fg, Color::Idx(2));
    assert_eq!(cell(2).text, "글");
    assert_eq!(cell(5).fg, Color::Default);

    // 가상 키보드가 올라와 화면이 줄어든 상황.
    session.resize(100, 12);
    let size = session.snapshot().screen.size;
    assert_eq!((size.cols(), size.rows()), (100, 12));
    run(&session, "stty size");
    expect_line(&session, "12 100");

    type_command(&session, "exit");
    assert_eq!(
        session.wait_closed(WAIT),
        Some(CloseCause::Server(CloseReason::ShellExited))
    );
    assert!(server.wait_exit().success());
}

#[test]
fn resize_signals_the_running_program() {
    let server = Server::start(
        r#"/bin/sh -c 'trap "stty size; exit" WINCH; echo waiting; while :; do sleep 0.05; done'"#,
    );
    let session = server.connect();
    expect_line(&session, "waiting");
    session.resize(66, 11);
    // 프로그램이 곧바로 끝나므로 화면은 연결이 닫힌 뒤에도 남아 있어야 한다.
    expect_line(&session, "11 66");
}

#[test]
fn control_keys_reach_the_shell() {
    let server = Server::start("/bin/sh");
    let session = server.connect();
    // 준비된 프로그램이 직접 알리게 한다. 셸이 알리면 아직 실행 전인 틈에 Ctrl+C가 사라진다.
    type_command(&session, "/bin/sh -c 'echo start\"\"ed; exec sleep 100'");
    expect_line(&session, "started");
    // 한글 자판 상태의 Ctrl+C.
    session.send_key(Key::Char('ㅊ'), Modifiers::CTRL).unwrap();
    run(&session, "echo after''wards");
    expect_line(&session, "afterwards");

    // Ctrl+D는 셸이 프롬프트에서 입력을 읽을 때만 종료로 해석된다.
    assert!(wait_screen(&session, |screen| screen.text().ends_with('$')));
    session.send_key(Key::Char('d'), Modifiers::CTRL).unwrap();
    assert_eq!(
        session.wait_closed(WAIT),
        Some(CloseCause::Server(CloseReason::ShellExited))
    );
}

/// 읽은 바이트를 모두 기록해 둔다.
struct Recorder {
    inner: Box<dyn Read + Send>,
    record: Arc<Mutex<Vec<u8>>>,
}

impl Read for Recorder {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let len = self.inner.read(buf)?;
        self.record.lock().unwrap().extend(&buf[..len]);
        Ok(len)
    }
}

/// 화면에는 마지막 몇 줄만 남으므로, 받은 `DATA`를 모두 이어 붙여 한 줄도 빠짐없이 확인한다.
#[test]
fn large_output_arrives_completely() {
    const LINES: u32 = 200_000;
    let mut server = Server::start(&format!("/bin/sh -c 'seq 1 {LINES}; echo done'"));
    let record = Arc::new(Mutex::new(Vec::new()));
    let mut transport = Transport::tcp(TcpStream::connect(&server.address).unwrap()).unwrap();
    transport.reader = Box::new(Recorder {
        inner: transport.reader,
        record: record.clone(),
    });
    let session = server.greet(transport);
    assert_eq!(
        session.wait_closed(Duration::from_secs(60)),
        Some(CloseCause::Server(CloseReason::ShellExited))
    );
    assert!(server.wait_exit().success());
    let text = screen(&session).text();
    assert!(
        text.ends_with(&format!("{}\n{LINES}\ndone", LINES - 1)),
        "{text}"
    );

    let record = record.lock().unwrap();
    let mut wire = &record[..];
    let mut output = Vec::new();
    while let Ok(packet) = read_packet(&mut wire) {
        if let Packet::Data(bytes) = packet {
            output.extend(bytes);
        }
    }
    let output = String::from_utf8(output).unwrap();
    // macOS는 출력 버퍼가 찬 순간의 `\r`을 두 번 내보내기도 하므로 줄 단위로 비교한다.
    let mut lines = output.lines().map(|line| line.trim_end_matches('\r'));
    for n in 1..=LINES {
        assert_eq!(lines.next(), Some(n.to_string().as_str()));
    }
    assert_eq!(lines.collect::<Vec<_>>(), ["done"]);
}

#[test]
fn closing_the_client_leaves_no_process_behind() {
    let mut server = Server::start("/bin/sh");
    let session = server.connect();
    let pid = shell_pid(&session);
    assert!(process_exists(&pid));

    session.close();
    assert_eq!(session.wait_closed(WAIT), Some(CloseCause::Local));
    assert!(server.wait_exit().success());
    assert!(!process_exists(&pid));
}

/// 서비스가 중지되면(`systemctl stop`, 케이블 분리 시 systemd의 정리) 태블릿에 알리고 셸을 거둔다.
#[test]
fn sigterm_notifies_the_tablet_and_cleans_up() {
    let mut server = Server::start("/bin/sh");
    let session = server.connect();
    let pid = shell_pid(&session);

    let status = Command::new("kill")
        .arg(server.child.id().to_string())
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(
        session.wait_closed(WAIT),
        Some(CloseCause::Server(CloseReason::ServerShutdown))
    );
    assert!(server.wait_exit().success());
    assert!(!process_exists(&pid));
}
