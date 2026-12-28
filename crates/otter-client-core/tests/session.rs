//! 서버를 흉내 내어 세션의 상한, 종료 경로, 프로토콜 위반 처리를 검증한다.

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use otter_client_core::{
    ClientConfig, ClientSession, CloseCause, Phase, ReadyFlags, SendError, TermSize, Transport,
};
use otter_proto::{CloseReason, Packet, read_packet, write_packet};

const WAIT: Duration = Duration::from_secs(15);

fn ready() -> Packet {
    Packet::Ready {
        flags: ReadyFlags::default(),
        hostname: "web1".into(),
    }
}

struct Server(TcpStream);

impl Server {
    fn accept(config: ClientConfig) -> (Self, ClientSession) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let session = ClientSession::connect_tcp(listener.local_addr().unwrap(), config).unwrap();
        let (stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(WAIT)).unwrap();
        (Self(stream), session)
    }

    fn receive(&mut self) -> Packet {
        read_packet(&mut self.0).unwrap()
    }

    fn send(&mut self, packet: &Packet) {
        write_packet(&mut self.0, packet).unwrap();
    }

    fn greet(&mut self, session: &ClientSession) {
        assert!(matches!(self.receive(), Packet::Hello { .. }));
        self.send(&ready());
        session.wait_ready(WAIT).unwrap().unwrap();
    }

    fn expect_close(&mut self, expected: CloseReason) {
        loop {
            match self.receive() {
                Packet::Close { reason } => return assert_eq!(reason, expected),
                Packet::Ping { .. } | Packet::Data(_) => {}
                other => panic!("{other:?}"),
            }
        }
    }
}

/// 바이트를 채널로 주고받는 전송로. 쓰기는 `writes`를 받아 갈 때까지 막히고, 읽기와 쓰기 모두
/// `shutdown`이 호출되어야만 풀린다.
struct Manual {
    reads: Option<Sender<Vec<u8>>>,
    writes: Receiver<Vec<u8>>,
    /// 전송로의 두 끝이 모두 버려졌는지 확인하는 데 쓴다.
    alive: Arc<()>,
}

struct ManualReader(Receiver<Vec<u8>>, #[expect(dead_code)] Arc<()>);
struct ManualWriter(mpsc::SyncSender<Vec<u8>>, #[expect(dead_code)] Arc<()>);

impl Read for ManualReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let Ok(bytes) = self.0.recv() else {
            return Ok(0);
        };
        buf[..bytes.len()].copy_from_slice(&bytes);
        Ok(bytes.len())
    }
}

impl Write for ManualWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .send(buf.to_vec())
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Manual {
    /// 핸드셰이크를 마친 세션. `shutdown`이 호출되면 `ended`로 알린다.
    fn greeted(on_shutdown: impl FnOnce() + Send + 'static) -> (Self, ClientSession) {
        let (reads, reads_rx) = mpsc::channel();
        let (writes_tx, writes) = mpsc::sync_channel(0);
        let alive = Arc::new(());
        let transport = Transport::new(
            ManualReader(reads_rx, alive.clone()),
            ManualWriter(writes_tx, alive.clone()),
            on_shutdown,
        );
        let session = ClientSession::start(transport, ClientConfig::default());
        let manual = Self {
            reads: Some(reads),
            writes,
            alive,
        };
        assert!(matches!(manual.written(), Packet::Hello { .. }));
        manual.deliver(&ready());
        session.wait_ready(WAIT).unwrap().unwrap();
        (manual, session)
    }

    fn deliver(&self, packet: &Packet) {
        let frame = packet.encode().unwrap();
        self.reads.as_ref().unwrap().send(frame).unwrap();
    }

    fn written(&self) -> Packet {
        let frame = self.writes.recv_timeout(WAIT).unwrap();
        read_packet(&mut &frame[..]).unwrap()
    }
}

#[test]
fn pending_input_is_bounded_while_the_writer_is_stuck() {
    let (_manual, session) = Manual::greeted(|| {});
    let chunk = "x".repeat(8 * 1024);
    let mut accepted = 0;
    let error = loop {
        match session.send_text(&chunk) {
            Ok(()) => accepted += chunk.len(),
            Err(error) => break error,
        }
        assert!(accepted < 4 * 1024 * 1024, "unbounded");
    };
    assert_eq!(error, SendError::Full);
    // 쓰기 스레드가 이미 꺼내 간 하나를 더할 수 있다.
    assert!((1024 * 1024..=1024 * 1024 + chunk.len()).contains(&accepted));

    // 작은 입력도 개수로 제한되고, 제어 패킷은 자리를 차지하지 않는다.
    assert_eq!(session.paste(&chunk), Err(SendError::Full));
    for cols in 1..=10_000 {
        session.resize(cols, 24);
    }
    assert_eq!(
        session.paste(&"x".repeat(1024 * 1024 + 1)),
        Err(SendError::TooLarge)
    );
}

/// 줄바꿈을 합치면 상한 안에 들어오더라도, 인코딩하기 전의 원문이 크면 거절한다.
#[test]
fn oversized_input_is_refused_before_encoding() {
    let (_manual, session) = Manual::greeted(|| {});
    let clipboard = "\r\n".repeat(600 * 1024);
    assert_eq!(session.paste(&clipboard), Err(SendError::TooLarge));
    assert_eq!(session.send_text(&clipboard), Err(SendError::TooLarge));
    assert_eq!(session.paste(&clipboard[..1024 * 1024]), Ok(()));
}

#[test]
fn many_tiny_inputs_are_bounded_too() {
    let (_manual, session) = Manual::greeted(|| {});
    let accepted = (0..10_000)
        .take_while(|_| session.send_text("x").is_ok())
        .count();
    assert!((1024..=1025).contains(&accepted), "{accepted}");
}

#[test]
fn close_overtakes_large_pastes() {
    let (manual, session) = Manual::greeted(|| {});
    // 하나는 나뉘어 나가는 중이고, 하나는 대기열에 남아 있다.
    for _ in 0..2 {
        session.paste(&"x".repeat(512 * 1024)).unwrap();
    }
    assert!(matches!(manual.written(), Packet::Data(bytes) if bytes.len() == 8192));
    session.close();
    assert_eq!(session.phase(), Phase::Closing(CloseCause::Local));
    assert_eq!(session.send_text("x"), Err(SendError::Closed));
    // 이미 쓰고 있던 조각 하나만 앞설 수 있다.
    let mut next = manual.written();
    if matches!(next, Packet::Data(_)) {
        next = manual.written();
    }
    let reason = CloseReason::Normal;
    assert_eq!(next, Packet::Close { reason });
}

#[test]
fn large_paste_is_split_without_loss() {
    let (manual, session) = Manual::greeted(|| {});
    let text: String = (0..100_000).map(|n| format!("{n},")).collect();
    session.paste(&text).unwrap();
    let mut received = Vec::new();
    while received.len() < text.len() {
        match manual.written() {
            Packet::Data(bytes) => {
                assert!(bytes.len() <= 8192);
                received.extend(bytes);
            }
            Packet::Ping { .. } => {}
            other => panic!("{other:?}"),
        }
    }
    assert!(received == text.as_bytes());
}

/// 읽기와 쓰기가 모두 막혀 있어도 `shutdown`을 거쳐 끝나고, 그 전에는 끝났다고 하지 않는다.
#[test]
fn closed_means_every_thread_and_handle_is_gone() {
    let (release_tx, release) = mpsc::channel();
    let (manual, session) = Manual::greeted(move || release_tx.send(()).unwrap());
    session.send_text("stuck").unwrap();
    session.close();
    assert_eq!(session.wait_closed(Duration::from_millis(200)), None);
    assert_eq!(session.phase(), Phase::Closing(CloseCause::Local));

    release.recv_timeout(WAIT).expect("shutdown is called");
    let alive = manual.alive.clone();
    drop(manual);
    assert_eq!(session.wait_closed(WAIT), Some(CloseCause::Local));
    assert_eq!(Arc::strong_count(&alive), 1, "transport is still held");
    assert_eq!(session.join(), CloseCause::Local);
}

#[test]
fn repeated_and_racing_closes_agree_on_one_cause() {
    for _ in 0..50 {
        let (mut server, session) = Server::accept(ClientConfig::default());
        server.greet(&session);
        thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| session.close());
            }
            scope.spawn(|| {
                // 클라이언트가 먼저 닫았으면 실패할 수 있다.
                let reason = CloseReason::ShellExited;
                let _ = write_packet(&mut server.0, &Packet::Close { reason });
            });
        });
        let cause = session.wait_closed(WAIT).expect("closed in time");
        assert!(
            matches!(cause, CloseCause::Local | CloseCause::Server(_)),
            "{cause:?}"
        );
        session.close();
        assert_eq!(session.phase(), Phase::Closed(cause.clone()));
        assert_eq!(session.join(), cause);
    }
}

#[test]
fn remote_close_ends_an_idle_session_completely() {
    let (mut server, session) = Server::accept(ClientConfig::default());
    server.greet(&session);
    let reason = CloseReason::ShellExited;
    server.send(&Packet::Close { reason });
    assert_eq!(session.wait_closed(WAIT), Some(CloseCause::Server(reason)));
}

#[test]
fn missing_ready_times_out_and_shuts_the_transport_down() {
    let (mut server, session) = Server::accept(ClientConfig {
        ready_timeout: Duration::from_millis(200),
        ..Default::default()
    });
    assert!(matches!(server.receive(), Packet::Hello { .. }));
    assert_eq!(session.send_text("early"), Err(SendError::NotReady));
    server.expect_close(CloseReason::Timeout);
    // 상대가 닫지 않아도 이쪽에서 전송로를 닫는다.
    assert_eq!(session.wait_closed(WAIT), Some(CloseCause::ReadyTimeout));
    assert!(read_packet(&mut server.0).is_err());
    assert_eq!(session.send_text("late"), Err(SendError::Closed));
}

#[test]
fn silent_server_times_out_after_ready() {
    let (mut server, session) = Server::accept(ClientConfig {
        ping_interval: Duration::from_millis(100),
        ping_timeout: Duration::from_millis(500),
        ..Default::default()
    });
    server.greet(&session);
    let started = Instant::now();
    server.expect_close(CloseReason::Timeout);
    assert!(started.elapsed() >= Duration::from_millis(400));
    assert_eq!(session.wait_closed(WAIT), Some(CloseCause::Timeout));
}

#[test]
fn server_violations_are_reported_to_both_sides() {
    let hello = Packet::Hello {
        cols: 80,
        rows: 24,
        term: "xterm".into(),
    };
    let resize = Packet::Resize { cols: 80, rows: 24 };
    let cases = [
        vec![Packet::Data(b"early".to_vec())],
        vec![hello.clone()],
        vec![ready(), ready()],
        vec![ready(), hello],
        vec![ready(), resize],
    ];
    for packets in cases {
        let (mut server, session) = Server::accept(ClientConfig::default());
        assert!(matches!(server.receive(), Packet::Hello { .. }));
        for packet in &packets {
            server.send(packet);
        }
        server.expect_close(CloseReason::ProtocolError);
        assert!(
            matches!(
                session.wait_closed(WAIT),
                Some(CloseCause::ProtocolError(_))
            ),
            "{packets:?}"
        );
    }
}

#[test]
fn unknown_flags_are_kept_but_harmless() {
    let (mut server, session) = Server::accept(ClientConfig::default());
    assert!(matches!(server.receive(), Packet::Hello { .. }));
    server.send(&Packet::Ready {
        flags: ReadyFlags(0xFE),
        hostname: String::new(),
    });
    let info = session.wait_ready(WAIT).unwrap().unwrap();
    assert_eq!(info.flags, ReadyFlags(0xFE));
    assert!(!info.flags.contains(ReadyFlags::UNAUTHENTICATED_SHELL));
    assert!(info.flags.contains(ReadyFlags::CUSTOM_LOGIN));
}

/// 서버의 PTY와 이쪽 화면의 크기가 처음부터 같아야 한다.
#[test]
fn hello_carries_the_size_of_the_actual_screen() {
    for (cols, rows) in [(0, 0), (0, 40), (120, 40), (u16::MAX, u16::MAX)] {
        let (mut server, session) = Server::accept(ClientConfig {
            cols,
            rows,
            ..Default::default()
        });
        let size = session.snapshot().screen.size;
        assert_eq!(size, TermSize::new(cols, rows).unwrap_or_default());
        match server.receive() {
            Packet::Hello { cols, rows, .. } => {
                assert_eq!((cols, rows), (size.cols(), size.rows()));
            }
            other => panic!("{other:?}"),
        }
    }
}

/// 그리는 도중에 세션을 다시 불러도 멈추지 않고, 그 사이의 출력도 막지 않는다.
#[test]
fn snapshots_do_not_hold_the_session() {
    let (mut server, session) = Server::accept(ClientConfig::default());
    server.greet(&session);
    let before = session.snapshot();
    server.send(&Packet::Data(b"hello".to_vec()));
    session.wait_update(before.generation, WAIT);
    let after = session.snapshot();
    for cell in after.screen.rows().flatten() {
        assert!(session.send_text(&cell.text).is_ok());
    }
    assert_eq!(before.screen.text(), "");
    assert_eq!(after.screen.text(), "hello");
    assert!(after.generation > before.generation);
}

/// 자바의 `detachFd()`처럼 소유권을 넘겨받은 fd. 세션이 끝나면 정확히 한 번 닫힌다.
#[cfg(unix)]
#[test]
fn a_transferred_descriptor_is_closed_by_the_session() {
    use std::fs::File;
    use std::os::fd::{FromRawFd, IntoRawFd};
    use std::os::unix::net::UnixStream;

    let (tablet, mut server) = UnixStream::pair().unwrap();
    server.set_read_timeout(Some(WAIT)).unwrap();
    let unblock = tablet.try_clone().unwrap();
    // SAFETY: into_raw_fd가 소유권을 내놓았고 이 뒤로 아무도 그 번호를 쓰지 않는다.
    let file = unsafe { File::from_raw_fd(tablet.into_raw_fd()) };
    let transport = Transport::new(file.try_clone().unwrap(), file, move || {
        unblock.shutdown(std::net::Shutdown::Read).unwrap();
    });
    let session = ClientSession::start(transport, ClientConfig::default());
    assert!(matches!(
        read_packet(&mut server).unwrap(),
        Packet::Hello { .. }
    ));
    session.close();
    assert_eq!(session.wait_closed(WAIT), Some(CloseCause::Local));
    // 읽기 쪽만 중단시켰으므로, EOF는 쓰기용 fd까지 모두 닫혔을 때만 온다.
    let mut rest = Vec::new();
    server.read_to_end(&mut rest).unwrap();
    let reason = CloseReason::Normal;
    assert_eq!(rest, Packet::Close { reason }.encode().unwrap());
}

/// 프레임을 해석할 수 없는 것과 도중에 끊긴 것은 원인이 다르므로 다르게 알린다.
#[test]
fn broken_frames_and_cut_frames_are_told_apart() {
    let data = Packet::Data(b"hello".to_vec()).encode().unwrap();
    for (bytes, is_violation) in [
        (vec![0, 0, 0, 0], true),
        (65_537u32.to_le_bytes().to_vec(), true),
        (u32::MAX.to_le_bytes().to_vec(), true),
        (vec![1, 0, 0, 0, 0x7F], true),
        (vec![2, 0, 0, 0, 0x05, 1], true),
        (data[..2].to_vec(), false),
        (data[..5].to_vec(), false),
        (data[..data.len() - 1].to_vec(), false),
    ] {
        let (mut server, session) = Server::accept(ClientConfig::default());
        server.greet(&session);
        server.0.write_all(&bytes).unwrap();
        server.0.shutdown(std::net::Shutdown::Write).unwrap();
        match session.wait_closed(WAIT).expect("closed in time") {
            CloseCause::ProtocolError(_) => assert!(is_violation, "{bytes:?}"),
            CloseCause::Disconnected(_) => assert!(!is_violation, "{bytes:?}"),
            other => panic!("{bytes:?}: {other:?}"),
        }
    }
}

/// 질의를 쏟아 내면서 답을 받아 가지 않는 서버. 답은 상한까지만 쌓이고 세션은 계속 반응한다.
#[test]
fn unread_replies_are_bounded_and_do_not_stall_the_session() {
    let (manual, session) = Manual::greeted(|| {});
    let queries = Packet::Data("\x1b[c".repeat(2700).into());
    for _ in 0..100 {
        manual.deliver(&queries);
    }
    manual.deliver(&Packet::Data(b"done".to_vec()));
    let deadline = Instant::now() + WAIT;
    let mut seen = 0;
    while session.snapshot().screen.text() != "done" {
        assert!(Instant::now() < deadline, "session stalled");
        seen = session.wait_update(seen, Duration::from_millis(100));
    }
    assert_eq!(session.paste(&"x".repeat(64 * 1024)), Err(SendError::Full));
    session.close();
    assert_eq!(session.phase(), Phase::Closing(CloseCause::Local));
}
