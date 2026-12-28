//! 프로토콜 수준에서 세션을 검증한다. 태블릿 역할은 원시 소켓이 맡는다.

use std::io::{self, Read, Write};
use std::net::{Shutdown as SocketShutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use otter_proto::{
    CloseReason, MAX_PAYLOAD_LEN, Packet, ReadError, ReadyFlags, Transport, read_packet,
    write_packet,
};
use otter_server::pty::CommandSpec;
use otter_server::session::{self, SessionConfig, SessionEnd};
use otter_server::shutdown::Shutdown;

/// 태블릿 하나가 등장하는 시험 전체의 제한 시간.
const LIMIT: Duration = Duration::from_secs(30);

fn config(script: &str) -> SessionConfig {
    SessionConfig {
        command: CommandSpec {
            argv: ["/bin/sh", "-c", script].map(String::from).to_vec(),
            clean_env: false,
        },
        respawn: false,
        flags: ReadyFlags::default(),
        hostname: "test-host".into(),
        hello_timeout: Some(LIMIT),
        ping_interval: Duration::from_secs(10),
        ping_timeout: LIMIT,
        input_stall_limit: LIMIT,
    }
}

fn hello() -> Packet {
    Packet::Hello {
        cols: 80,
        rows: 24,
        term: "xterm".into(),
    }
}

fn data(text: &str) -> Packet {
    Packet::Data(text.into())
}

struct Tablet {
    stream: TcpStream,
    server: JoinHandle<SessionEnd>,
    deadline: Instant,
    /// 받았지만 아직 확인하지 않은 출력.
    output: Vec<u8>,
    /// `PING`에 알아서 답할지.
    answers_pings: bool,
}

impl Tablet {
    fn connect(config: SessionConfig) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (accepted, _) = listener.accept().unwrap();
        let server = thread::spawn(move || {
            let transport = Transport::tcp(accepted).unwrap();
            session::run(transport, &config, &Shutdown::default())
        });
        Self {
            stream,
            server,
            deadline: Instant::now() + LIMIT,
            output: Vec::new(),
            answers_pings: true,
        }
    }

    fn greeted(config: SessionConfig) -> Self {
        let mut tablet = Self::connect(config);
        tablet.send(&hello());
        assert_eq!(
            tablet.receive(),
            Packet::Ready {
                flags: ReadyFlags::default(),
                hostname: "test-host".into()
            }
        );
        tablet
    }

    fn send(&mut self, packet: &Packet) {
        write_packet(&mut self.stream, packet).unwrap();
    }

    fn receive(&mut self) -> Packet {
        loop {
            // 패킷이 계속 와도 전체 제한 시간을 넘기지 않는다.
            let remaining = self.deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out; unread output: {:?}",
                String::from_utf8_lossy(&self.output)
            );
            self.stream.set_read_timeout(Some(remaining)).unwrap();
            match read_packet(&mut self.stream).unwrap() {
                Packet::Ping { seq } if self.answers_pings => self.send(&Packet::Pong { seq }),
                packet => return packet,
            }
        }
    }

    /// `needle`까지의 출력을 돌려준다. 그 뒤의 출력은 다음 호출을 위해 남겨 둔다.
    fn read_until(&mut self, needle: &str) -> String {
        loop {
            let found = self
                .output
                .windows(needle.len())
                .position(|window| window == needle.as_bytes());
            if let Some(start) = found {
                let rest = self.output.split_off(start + needle.len());
                let bytes = std::mem::replace(&mut self.output, rest);
                return String::from_utf8(bytes).unwrap();
            }
            match self.receive() {
                Packet::Data(bytes) => self.output.extend(bytes),
                Packet::Ping { .. } | Packet::Pong { .. } => {}
                other => panic!("{other:?} before {needle:?}"),
            }
        }
    }

    fn wait_for_ping(&mut self) -> u32 {
        loop {
            match self.receive() {
                Packet::Ping { seq } => return seq,
                Packet::Data(bytes) => self.output.extend(bytes),
                other => panic!("{other:?}"),
            }
        }
    }

    fn expect_close(mut self, expected: CloseReason) -> SessionEnd {
        loop {
            match self.receive() {
                Packet::Close { reason } => {
                    assert_eq!(reason, expected);
                    break;
                }
                Packet::Data(_) | Packet::Ping { .. } | Packet::Pong { .. } => {}
                other => panic!("{other:?}"),
            }
        }
        drop(self.stream);
        self.server.join().unwrap()
    }

    fn hang_up(mut self) {
        self.send(&Packet::Close {
            reason: CloseReason::Normal,
        });
        assert!(matches!(
            self.server.join().unwrap(),
            SessionEnd::PeerClosed(CloseReason::Normal)
        ));
    }
}

#[test]
fn unsupported_version_is_refused() {
    let mut tablet = Tablet::connect(config("exit"));
    tablet
        .stream
        .write_all(&[9, 0, 0, 0, 0x01, 2, 0, 80, 0, 24, 0, 1, b'x'])
        .unwrap();
    assert!(matches!(
        tablet.expect_close(CloseReason::UnsupportedVersion),
        SessionEnd::UnsupportedVersion(2)
    ));
}

#[test]
fn only_hello_or_close_may_come_first() {
    let ready = Packet::Ready {
        flags: ReadyFlags::default(),
        hostname: "tablet".into(),
    };
    // 핸드셰이크 전의 입력은 셸에 닿지 않아야 한다.
    for early in [
        data("id\r"),
        Packet::Resize { cols: 80, rows: 24 },
        Packet::Ping { seq: 1 },
        ready,
    ] {
        let mut tablet = Tablet::connect(config("exit"));
        tablet.send(&early);
        assert!(matches!(
            tablet.expect_close(CloseReason::ProtocolError),
            SessionEnd::ProtocolError(_)
        ));
    }
    Tablet::connect(config("exit")).hang_up();
}

#[test]
fn protocol_violations_after_the_handshake_end_the_session() {
    let ready = Packet::Ready {
        flags: ReadyFlags::default(),
        hostname: "tablet".into(),
    };
    let violations = [
        hello().encode().unwrap(),
        ready.encode().unwrap(),
        65_537u32.to_le_bytes().to_vec(),
        vec![1, 0, 0, 0, 0x7F],
    ];
    for bytes in violations {
        let mut tablet = Tablet::greeted(config("sleep 100"));
        tablet.stream.write_all(&bytes).unwrap();
        assert!(matches!(
            tablet.expect_close(CloseReason::ProtocolError),
            SessionEnd::ProtocolError(_)
        ));
    }
}

#[test]
fn silent_app_times_out_before_hello() {
    let mut config = config("exit");
    config.hello_timeout = Some(Duration::from_millis(100));
    assert!(matches!(
        Tablet::connect(config).expect_close(CloseReason::Timeout),
        SessionEnd::HelloTimeout
    ));
}

#[test]
fn pings_are_answered_and_silence_ends_the_session() {
    let mut config = config("sleep 100");
    config.ping_interval = Duration::from_millis(200);
    config.ping_timeout = Duration::from_millis(1500);
    let mut tablet = Tablet::greeted(config);

    // 응답하는 동안에는 제한 시간보다 오래 살아 있다. 직접 보낸 PING의 답은 그 뒤에 온다.
    let started = Instant::now();
    tablet.answers_pings = false;
    while started.elapsed() < Duration::from_millis(2500) {
        let seq = tablet.wait_for_ping();
        tablet.send(&Packet::Pong { seq });
    }
    tablet.send(&Packet::Ping { seq: 77 });
    loop {
        match tablet.receive() {
            Packet::Ping { .. } => {}
            Packet::Pong { seq } => {
                assert_eq!(seq, 77);
                break;
            }
            other => panic!("{other:?}"),
        }
    }
    assert!(matches!(
        tablet.expect_close(CloseReason::Timeout),
        SessionEnd::PingTimeout
    ));
}

/// 셸이 입력을 읽지 않아 큐가 가득 차도, 살아 있는 태블릿을 끊으면 안 된다.
#[test]
fn unread_input_is_not_mistaken_for_a_dead_tablet() {
    let mut config = config("stty raw -echo; echo ready; sleep 3; echo survived");
    config.ping_interval = Duration::from_millis(200);
    config.ping_timeout = Duration::from_millis(1000);
    let mut tablet = Tablet::greeted(config);
    tablet.read_until("ready");
    // 이제부터 서버로 가는 것은 아래 스레드만 쓴다. PONG도 그 뒤에 막혀 도착하지 못한다.
    tablet.answers_pings = false;

    let mut writer = tablet.stream.try_clone().unwrap();
    let flood = thread::spawn(move || {
        let packet = Packet::Data(vec![b'x'; 8192]);
        while write_packet(&mut writer, &packet).is_ok() {}
    });
    tablet.read_until("survived");
    // 상대가 먼저 닫았을 수 있다.
    let _ = tablet.stream.shutdown(SocketShutdown::Both);
    flood.join().unwrap();
    tablet.server.join().unwrap();
}

/// 프로그램이 입력을 끝내 읽지 않아도, 그 뒤에 온 `CLOSE`를 처리할 수 있어야 한다.
#[test]
fn input_that_is_never_read_does_not_block_the_session_forever() {
    let mut config = config("stty raw -echo; echo ready; exec sleep 1000");
    config.input_stall_limit = Duration::from_millis(300);
    let mut tablet = Tablet::greeted(config);
    tablet.read_until("ready");
    for _ in 0..256 {
        tablet.send(&Packet::Data(vec![b'x'; 8192]));
    }
    tablet.hang_up();
}

/// 제어 패킷이 쏟아져도 세션이 밀리지 않고, 마지막 크기가 적용된다.
#[test]
fn control_floods_neither_pile_up_nor_starve_the_session() {
    let mut tablet = Tablet::greeted(config(
        "until [ \"$(stty size)\" = '33 77' ]; do sleep 0.05; done; echo resized; exec sleep 1000",
    ));
    let mut writer = tablet.stream.try_clone().unwrap();
    let flood = thread::spawn(move || {
        for n in 0..50_000u16 {
            let (cols, rows) = (n % 200 + 100, 50);
            write_packet(&mut writer, &Packet::Resize { cols, rows }).unwrap();
            write_packet(&mut writer, &Packet::Ping { seq: n.into() }).unwrap();
        }
        let (cols, rows) = (77, 33);
        write_packet(&mut writer, &Packet::Resize { cols, rows }).unwrap();
        write_packet(&mut writer, &Packet::Ping { seq: u32::MAX }).unwrap();
    });
    tablet.read_until("resized");
    flood.join().unwrap();
    tablet.hang_up();
}

#[test]
fn unusable_sizes_are_replaced_limited_or_ignored() {
    let mut tablet = Tablet::connect(config("stty size; read _; stty size"));
    tablet.send(&Packet::Hello {
        cols: 0,
        rows: 0,
        term: "../evil".into(),
    });
    assert!(matches!(tablet.receive(), Packet::Ready { .. }));
    tablet.read_until("24 80");
    tablet.send(&Packet::Resize { cols: 0, rows: 10 });
    tablet.send(&data("\r"));
    tablet.read_until("24 80");
    assert!(matches!(
        tablet.expect_close(CloseReason::ShellExited),
        SessionEnd::ShellExited
    ));

    let mut huge = Tablet::connect(config("stty size"));
    huge.send(&Packet::Hello {
        cols: u16::MAX,
        rows: u16::MAX,
        term: "xterm".into(),
    });
    assert!(matches!(huge.receive(), Packet::Ready { .. }));
    huge.read_until("250 1000");
}

/// 로그아웃하면 화면을 지우고 로그인 프로그램을 다시 띄우며, 바뀐 화면 크기를 이어받는다.
#[test]
fn login_program_is_restarted_after_logout() {
    let mut config = config("stty size; echo login:; read _");
    config.respawn = true;
    let mut tablet = Tablet::greeted(config);
    let first = tablet.read_until("login:");
    assert!(first.contains("24 80"), "{first:?}");

    tablet.send(&Packet::Resize {
        cols: 100,
        rows: 30,
    });
    tablet.send(&data("\r"));
    tablet.read_until("\x1bc");
    let second = tablet.read_until("login:");
    assert!(second.contains("30 100"), "{second:?}");
    tablet.hang_up();
}

/// 이전 화면을 보고 친 입력은 새 로그인 화면으로 넘어가지 않는다.
#[test]
fn input_typed_before_the_new_login_screen_is_dropped() {
    let mut config = config("stty -echo; echo login:; read line; echo \"[$line]\"");
    config.respawn = true;
    let mut tablet = Tablet::greeted(config);
    tablet.read_until("login:");
    tablet.answers_pings = false;
    tablet.send(&data("first\r"));
    tablet.read_until("[first]");

    tablet.read_until("\x1bc");
    let seq = tablet.wait_for_ping();
    // 화면이 지워졌음을 확인하기 전에 이미 떠난 입력.
    tablet.send(&data("old password\r"));
    tablet.send(&Packet::Pong { seq });
    tablet.send(&data("second\r"));
    assert_eq!(tablet.read_until("]").rsplit('[').next(), Some("second]"));
    tablet.answers_pings = true;
    tablet.hang_up();
}

#[test]
fn broken_login_program_does_not_restart_forever() {
    let mut config = config("exit 1");
    config.respawn = true;
    assert!(matches!(
        Tablet::greeted(config).expect_close(CloseReason::ShellExited),
        SessionEnd::ShellExited
    ));

    let mut missing = self::config("");
    missing.command.argv = vec!["/nonexistent/login".into()];
    assert!(matches!(
        Tablet::greeted(missing).expect_close(CloseReason::InternalError),
        SessionEnd::Failed(_)
    ));
}

/// 케이블이 뽑힌 상황: CLOSE 없이 끊기고, 셸은 HUP과 TERM을 무시한다.
#[test]
fn unplugging_kills_even_a_stubborn_shell_while_it_floods_output() {
    let mut tablet = Tablet::greeted(config(
        "trap '' HUP TERM; echo pid=$$.; while :; do echo flood; done",
    ));
    tablet.read_until("pid=");
    let pid = tablet.read_until(".");
    let pid = nix::unistd::Pid::from_raw(pid.trim_end_matches('.').parse().unwrap());

    drop(tablet.stream);
    let started = Instant::now();
    assert!(matches!(
        tablet.server.join().unwrap(),
        SessionEnd::Disconnected(_)
    ));
    // SIGHUP과 SIGTERM에 2초씩, SIGKILL 뒤에 최대 0.5초를 기다린다.
    assert!(started.elapsed() < Duration::from_secs(8));
    assert_eq!(
        nix::sys::signal::kill(pid, None),
        Err(nix::errno::Errno::ESRCH)
    );
}

#[test]
fn clean_disconnect_before_hello_is_not_an_error() {
    let tablet = Tablet::connect(config("exit"));
    drop(tablet.stream);
    match tablet.server.join().unwrap() {
        SessionEnd::Disconnected(detail) => assert_eq!(detail, ReadError::Closed.to_string()),
        other => panic!("{other:?}"),
    }
}

/// `HELLO`만 전달하고 영원히 멈춘 전송로. 닫아도 풀리지 않는 최악의 경우이다.
struct Stuck(io::Cursor<Vec<u8>>);

impl Read for Stuck {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.0.read(buf)? {
            0 => self.write(buf),
            len => Ok(len),
        }
    }
}

impl Write for Stuck {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        loop {
            thread::park();
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// 멈춘 전송로에서 세션을 돌리고, 끝난 이유와 전송로를 닫았는지를 확인한다.
fn run_stuck(config: &SessionConfig, shutdown: &Shutdown) -> SessionEnd {
    let (closed_tx, closed) = mpsc::channel();
    let transport = Transport::new(
        Stuck(io::Cursor::new(hello().encode().unwrap())),
        Stuck(io::Cursor::default()),
        move || closed_tx.send(()).unwrap(),
    );
    let started = Instant::now();
    let end = session::run(transport, config, shutdown);
    assert!(started.elapsed() < Duration::from_secs(9), "{end:?}");
    closed.try_recv().expect("transport was shut down");
    end
}

#[test]
fn a_stuck_transport_cannot_keep_the_session_alive() {
    let mut logout = config("echo bye");
    assert!(matches!(
        run_stuck(&logout, &Shutdown::default()),
        SessionEnd::ShellExited
    ));

    // 출력으로 송신 큐가 가득 찬 채 로그아웃해도 화면 초기화를 기다리며 멈추지 않는다.
    logout.command.argv[2] = "head -c 200000 /dev/zero & sleep 1; kill $!".into();
    logout.respawn = true;
    logout.ping_interval = Duration::from_secs(1);
    logout.ping_timeout = Duration::from_secs(2);
    assert!(matches!(
        run_stuck(&logout, &Shutdown::default()),
        SessionEnd::PingTimeout
    ));
}

#[test]
fn a_stuck_transport_does_not_delay_shutdown() {
    let shutdown = Shutdown::default();
    assert!(!shutdown.trigger());
    let trigger = thread::spawn({
        let shutdown = shutdown.clone();
        move || {
            thread::sleep(Duration::from_millis(500));
            assert!(shutdown.trigger());
        }
    });
    let end = run_stuck(&config("exec yes"), &shutdown);
    assert!(matches!(end, SessionEnd::Shutdown), "{end:?}");
    trigger.join().unwrap();
}

/// `HELLO` 뒤에 `RESIZE`를 쉬지 않고 쏟아 내는 전송로. 닫으면 끝난다.
struct ResizeFlood {
    pending: io::Cursor<Vec<u8>>,
    frames: Vec<u8>,
    closed: Arc<AtomicBool>,
}

impl Read for ResizeFlood {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.closed.load(Ordering::Relaxed) {
            return Ok(0);
        }
        if self.pending.position() == self.pending.get_ref().len() as u64 {
            self.pending = io::Cursor::new(self.frames.clone());
        }
        self.pending.read(buf)
    }
}

/// 이벤트가 끊임없이 와도 시간 제한은 지켜져야 한다. `PONG`이 오지 않으므로 로그아웃 뒤의 화면 확인이
/// 시간을 넘기고, 이어지는 종료 통보도 상대가 닫지 않아 제한 시간까지 기다린다.
#[test]
fn a_flood_of_events_cannot_postpone_deadlines() {
    let mut config = config("exit");
    config.respawn = true;
    config.ping_interval = Duration::from_millis(200);
    config.ping_timeout = Duration::from_millis(500);
    let frames = (1..=200)
        .flat_map(|cols| Packet::Resize { cols, rows: 24 }.encode().unwrap())
        .collect();
    let closed = Arc::new(AtomicBool::new(false));
    let transport = Transport::new(
        ResizeFlood {
            pending: io::Cursor::new(hello().encode().unwrap()),
            frames,
            closed: closed.clone(),
        },
        io::sink(),
        move || closed.store(true, Ordering::Relaxed),
    );
    let (ended_tx, ended) = mpsc::channel();
    thread::spawn(move || {
        let _ = ended_tx.send(session::run(transport, &config, &Shutdown::default()));
    });
    let end = ended
        .recv_timeout(Duration::from_secs(10))
        .expect("session outlived its deadlines");
    assert!(matches!(end, SessionEnd::PingTimeout), "{end:?}");
}

/// 프레임 중간에서 끊긴 연결은 프로토콜 오류가 아니라 분리로 다루고, 셸을 남기지 않는다.
#[test]
fn a_frame_cut_by_unplugging_is_a_disconnect() {
    let frame = Packet::Data(vec![b'x'; 100]).encode().unwrap();
    for cut in [1, 4, 5, 50] {
        let mut tablet = Tablet::greeted(config("echo pid=$$.; exec sleep 1000"));
        tablet.read_until("pid=");
        let pid = tablet.read_until(".");
        let pid = nix::unistd::Pid::from_raw(pid.trim_end_matches('.').parse().unwrap());
        tablet.stream.write_all(&frame[..cut]).unwrap();
        drop(tablet.stream);
        let end = tablet.server.join().unwrap();
        assert!(matches!(end, SessionEnd::Disconnected(_)), "{cut}: {end:?}");
        assert_eq!(
            nix::sys::signal::kill(pid, None),
            Err(nix::errno::Errno::ESRCH)
        );
    }
}

/// 규격이 허용하는 가장 큰 `DATA`도 잃지 않고 전달한다.
#[test]
fn the_largest_input_frame_reaches_the_program() {
    let mut tablet = Tablet::greeted(config(&format!(
        "stty raw -echo; echo ready; head -c {MAX_PAYLOAD_LEN} | tr -d x | wc -c; echo end"
    )));
    tablet.read_until("ready");
    tablet.send(&Packet::Data(vec![b'x'; MAX_PAYLOAD_LEN]));
    let count = tablet.read_until("end");
    assert_eq!(count.trim_end_matches("end").trim(), "0");
    tablet.expect_close(CloseReason::ShellExited);
}
