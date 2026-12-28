//! 실제 바이너리를 띄워, 프로세스 바깥의 고장(로그 통로 단절, 끊긴 접속, 종료 신호)을 견디는지 확인한다.

use std::io::{self, BufRead, BufReader};
use std::net::{SocketAddr, TcpStream};
use std::os::fd::AsRawFd;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use otter_proto::{CloseReason, Packet, read_packet, write_packet};

const LIMIT: Duration = Duration::from_secs(20);

struct Server {
    process: Child,
    address: SocketAddr,
}

impl Server {
    fn start(options: &[&str], stderr: impl Into<Stdio>) -> Self {
        let mut process = Command::new(env!("CARGO_BIN_EXE_otter-cli"))
            .args(["serve", "--tcp", "127.0.0.1:0"])
            .args(options)
            .stdout(Stdio::piped())
            .stderr(stderr)
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(process.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let address = line
            .trim_end()
            .strip_prefix("listening on ")
            .unwrap_or_else(|| panic!("server did not start: {line:?}"))
            .parse()
            .unwrap();
        Self { process, address }
    }

    /// 핸드셰이크를 마친 연결.
    fn greet(&self) -> TcpStream {
        let mut stream = TcpStream::connect(self.address).unwrap();
        stream.set_read_timeout(Some(LIMIT)).unwrap();
        let hello = Packet::Hello {
            cols: 80,
            rows: 24,
            term: "xterm".into(),
        };
        write_packet(&mut stream, &hello).unwrap();
        assert!(matches!(
            read_packet(&mut stream).unwrap(),
            Packet::Ready { .. }
        ));
        stream
    }

    fn wait(mut self) -> ExitStatus {
        let deadline = Instant::now() + LIMIT;
        loop {
            if let Some(status) = self.process.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "server is still running");
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// 받는 쪽이 이미 닫힌 파이프.
fn broken_pipe() -> io::PipeWriter {
    io::pipe().unwrap().1
}

/// `CLOSE`까지의 출력과 종료 이유.
fn read_to_close(stream: &mut TcpStream) -> (String, CloseReason) {
    let mut output = Vec::new();
    loop {
        match read_packet(stream).unwrap() {
            Packet::Data(bytes) => output.extend(bytes),
            Packet::Close { reason } => return (String::from_utf8(output).unwrap(), reason),
            Packet::Ping { .. } => {}
            other => panic!("{other:?}"),
        }
    }
}

/// 복구 모드처럼 저널이 죽어 있어도 콘솔은 떠야 한다.
#[test]
fn a_dead_log_does_not_take_the_console_down() {
    let server = Server::start(&["--once", "--shell", "echo hi"], broken_pipe());
    let (output, reason) = read_to_close(&mut server.greet());
    assert_eq!((&output[..], reason), ("hi\r\n", CloseReason::ShellExited));
    let status = server.wait();
    assert!(status.success(), "{status}");
}

#[test]
fn status_survives_a_closed_pipe() {
    let status = Command::new(env!("CARGO_BIN_EXE_otter-cli"))
        .arg("status")
        .stdout(broken_pipe())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    // 설치되지 않은 컴퓨터에서는 1이다. 패닉이면 101이거나 신호로 끝난다.
    assert!(matches!(status.code(), Some(0 | 1)), "{status}");
}

/// 연결하자마자 RST로 끊는 상대가 개발용 서버를 끝내면 안 된다.
#[test]
fn aborted_connections_do_not_stop_the_listener() {
    let server = Server::start(&["--shell", "echo hi"], Stdio::null());
    for _ in 0..20 {
        let stream = TcpStream::connect(server.address).unwrap();
        let abort = libc::linger {
            l_onoff: 1,
            l_linger: 0,
        };
        // SAFETY: 열려 있는 소켓과 유효한 linger 포인터를 넘긴다.
        let result = unsafe {
            libc::setsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_LINGER,
                (&raw const abort).cast(),
                size_of_val(&abort) as libc::socklen_t,
            )
        };
        assert_eq!(result, 0);
    }
    assert_eq!(read_to_close(&mut server.greet()).0, "hi\r\n");
}

/// systemd가 서비스를 멈출 때와 같은 경로.
#[test]
fn a_termination_signal_closes_the_session_and_the_shell() {
    let script = "sh -c 'echo pid=$$.; exec sleep 1000'";
    let server = Server::start(&["--shell", script], Stdio::null());
    let mut stream = server.greet();
    let mut output = String::new();
    let shell = loop {
        if let Packet::Data(bytes) = read_packet(&mut stream).unwrap() {
            output.push_str(std::str::from_utf8(&bytes).unwrap());
        }
        if let Some((pid, _)) = output.trim_start_matches("pid=").split_once('.') {
            break Pid::from_raw(pid.parse().unwrap());
        }
    };
    kill(Pid::from_raw(server.process.id() as i32), Signal::SIGTERM).unwrap();
    assert_eq!(read_to_close(&mut stream).1, CloseReason::ServerShutdown);
    drop(stream);
    assert!(server.wait().success());
    assert_eq!(kill(shell, None), Err(nix::errno::Errno::ESRCH));
}
