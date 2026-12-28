//! 세션 번호의 수명과 fd 소유권. 소켓 쌍이 액세서리 fd를 대신한다. 소켓도 액세서리처럼 다른 스레드가
//! 닫아도 막힌 읽기가 풀리지 않는다.

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener};
use std::os::fd::IntoRawFd;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use otter_client_core::{ClientSession, Phase, ReadyFlags};
use otter_client_jni::sessions;
use otter_proto::{CloseReason, Packet, read_packet, write_packet};

const WAIT: Duration = Duration::from_secs(15);

fn accessory(cols: i32, rows: i32) -> (UnixStream, i64) {
    let (tablet, server) = UnixStream::pair().unwrap();
    server.set_read_timeout(Some(WAIT)).unwrap();
    // SAFETY: `into_raw_fd`가 소유권을 내놓았다.
    let handle = unsafe { sessions::connect_accessory(tablet.into_raw_fd(), cols, rows) };
    (server, handle.unwrap())
}

fn greet(server: &mut UnixStream, handle: i64) -> Arc<ClientSession> {
    assert!(matches!(read_packet(server).unwrap(), Packet::Hello { .. }));
    let ready = Packet::Ready {
        flags: ReadyFlags::default(),
        hostname: "web1".into(),
    };
    write_packet(server, &ready).unwrap();
    let session = sessions::get(handle).unwrap();
    session.wait_ready(WAIT).unwrap().unwrap();
    session
}

fn expect_close(server: &mut UnixStream) {
    let packet = read_packet(server).unwrap();
    let reason = CloseReason::Normal;
    assert_eq!(packet, Packet::Close { reason });
}

#[test]
fn accessory_fd_is_owned_and_released_by_the_session() {
    let (mut server, handle) = accessory(100, 30);
    let session = greet(&mut server, handle);

    sessions::destroy(handle);
    expect_close(&mut server);
    // 막힌 읽기는 케이블을 뽑아야(여기서는 EOF) 풀리고, 그 전에는 닫혔다고 하지 않는다.
    assert_eq!(session.wait_closed(Duration::from_millis(1500)), None);
    assert!(matches!(session.phase(), Phase::Closing(_)));
    server.shutdown(Shutdown::Write).unwrap();
    assert!(session.wait_closed(WAIT).is_some());
    // 읽기와 쓰기용 사본이 모두 닫혀야 상대가 EOF를 본다.
    assert_eq!(server.read(&mut [0]).unwrap(), 0);
}

#[test]
fn accessory_fd_is_released_when_the_cable_is_pulled() {
    let (mut server, handle) = accessory(80, 24);
    let session = greet(&mut server, handle);
    server.shutdown(Shutdown::Write).unwrap();
    assert!(session.wait_closed(WAIT).is_some());
    assert_eq!(server.read(&mut [0]).unwrap(), 0);
    sessions::destroy(handle);
}

#[test]
fn invalid_fd_is_an_error() {
    // SAFETY: 음수는 fd로 쓰이지 않는다.
    let error = unsafe { sessions::connect_accessory(-1, 80, 24) }.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
}

#[test]
fn sizes_out_of_range_are_corrected() {
    for (size, expected) in [
        ((0, 0), (80, 24)),
        ((-5, 40), (80, 24)),
        ((i32::MAX, 10), (1000, 10)),
    ] {
        let (mut server, handle) = accessory(size.0, size.1);
        let Packet::Hello { cols, rows, .. } = read_packet(&mut server).unwrap() else {
            panic!("expected HELLO");
        };
        assert_eq!((cols, rows), expected);
        sessions::destroy(handle);
    }
}

#[test]
fn destroy_wakes_waiters_and_retires_the_handle() {
    let (mut server, handle) = accessory(80, 24);
    let session = greet(&mut server, handle);
    let waiter = thread::spawn(move || {
        let mut seen = session.snapshot().generation;
        while matches!(session.phase(), Phase::Ready(_)) {
            seen = session.wait_update(seen, WAIT);
        }
    });
    let started = Instant::now();
    sessions::destroy(handle);
    waiter.join().unwrap();
    assert!(started.elapsed() < Duration::from_secs(5));

    assert!(sessions::get(handle).is_none());
    sessions::destroy(handle);
    assert!(sessions::get(0).is_none());
    let (_server, next) = accessory(80, 24);
    assert_ne!(next, handle);
    sessions::destroy(next);
}

#[test]
fn tcp_failures_are_reported() {
    let closed_port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let error = sessions::connect_tcp("127.0.0.1", closed_port.into(), 80, 24).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ConnectionRefused);
    for port in [-1, 65_536] {
        let error = sessions::connect_tcp("127.0.0.1", port, 80, 24).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
    }
}

#[test]
fn tcp_connects_by_name() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = sessions::connect_tcp("localhost", port.into(), 90, 20).unwrap();
    let (mut server, _) = listener.accept().unwrap();
    let hello = read_packet(&mut server).unwrap();
    assert!(matches!(
        hello,
        Packet::Hello {
            cols: 90,
            rows: 20,
            ..
        }
    ));
    sessions::destroy(handle);
}

/// UI 스레드의 입력, 세션 스레드의 화면 읽기, 케이블 분리가 겹치는 상황.
#[test]
fn calls_racing_with_destroy_and_unplugging_are_harmless() {
    for round in 0..30 {
        let (mut server, handle) = accessory(80, 24);
        let session = greet(&mut server, handle);
        thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| {
                    // 번호가 사라질 때까지 여러 함수를 섞어 부른다.
                    while let Some(session) = sessions::get(handle) {
                        let _ = session.send_text("x");
                        session.resize(100, 30);
                        session.scroll_to(3);
                        session.snapshot();
                    }
                });
            }
            for _ in 0..2 {
                scope.spawn(|| sessions::destroy(handle));
            }
            if round % 2 == 0 {
                server.shutdown(Shutdown::Both).unwrap();
            }
        });
        // 이미 끊었으면 실패하는 OS가 있다.
        let _ = server.shutdown(Shutdown::Both);
        assert!(session.wait_closed(WAIT).is_some());
    }
}

#[test]
fn handles_opened_at_the_same_time_are_distinct() {
    let opened: Vec<_> = thread::scope(|scope| {
        let threads: Vec<_> = (0..16).map(|_| scope.spawn(|| accessory(80, 24))).collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let unique: std::collections::HashSet<_> = opened.iter().map(|(_, handle)| handle).collect();
    assert_eq!(unique.len(), opened.len());
    assert!(!unique.contains(&0));
    for (_, handle) in &opened {
        sessions::destroy(*handle);
        assert!(sessions::get(*handle).is_none());
    }
}

/// 핸드셰이크 도중이나 프레임 중간에 뽑혀도 정리까지 마치고 fd를 놓는다.
#[test]
fn unplugging_at_any_point_releases_the_descriptor() {
    let ready = Packet::Ready {
        flags: ReadyFlags::default(),
        hostname: "web1".into(),
    };
    let frame = ready.encode().unwrap();
    for cut in 0..=frame.len() {
        let (mut server, handle) = accessory(80, 24);
        let session = sessions::get(handle).unwrap();
        assert!(matches!(
            read_packet(&mut server).unwrap(),
            Packet::Hello { .. }
        ));
        server.write_all(&frame[..cut]).unwrap();
        server.shutdown(Shutdown::Write).unwrap();
        assert!(session.wait_closed(WAIT).is_some(), "{cut}");
        assert_eq!(server.read(&mut [0]).unwrap(), 0, "{cut}");
        sessions::destroy(handle);
    }
}
