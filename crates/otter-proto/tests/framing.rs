use std::io::{self, Cursor, Read};

use otter_proto::{
    CloseReason, EncodeError, MAX_PAYLOAD_LEN, Packet, ReadError, ReadyFlags, read_packet,
    write_packet,
};

fn frame(length: u32, body: &[u8]) -> Vec<u8> {
    [&length.to_le_bytes()[..], body].concat()
}

fn read(bytes: &[u8]) -> Result<Packet, ReadError> {
    read_packet(&mut Cursor::new(bytes))
}

fn hello(term: &str) -> Packet {
    Packet::Hello {
        cols: 120,
        rows: 40,
        term: term.into(),
    }
}

/// `docs/PROTOCOL.md`의 예시와 같은 바이트. 안드로이드 구현과 공유하는 기준값이다.
#[test]
fn every_packet_has_the_documented_bytes() {
    let cases: [(Packet, &[u8]); 7] = [
        (
            hello("xterm"),
            &[
                13, 0, 0, 0, 0x01, 1, 0, 120, 0, 40, 0, 5, b'x', b't', b'e', b'r', b'm',
            ],
        ),
        (
            Packet::Ready {
                flags: ReadyFlags::UNAUTHENTICATED_SHELL,
                hostname: "web1".into(),
            },
            &[9, 0, 0, 0, 0x02, 1, 0, 1, 4, b'w', b'e', b'b', b'1'],
        ),
        (
            Packet::Data("한".into()),
            &[4, 0, 0, 0, 0x03, 0xED, 0x95, 0x9C],
        ),
        (
            Packet::Resize {
                cols: 0x0102,
                rows: 0x0304,
            },
            &[5, 0, 0, 0, 0x04, 2, 1, 4, 3],
        ),
        (
            Packet::Ping { seq: 0x0102_0304 },
            &[5, 0, 0, 0, 0x05, 4, 3, 2, 1],
        ),
        (
            Packet::Pong { seq: u32::MAX },
            &[5, 0, 0, 0, 0x06, 255, 255, 255, 255],
        ),
        (
            Packet::Close {
                reason: CloseReason::ShellExited,
            },
            &[2, 0, 0, 0, 0x07, 1],
        ),
    ];
    for (packet, bytes) in cases {
        assert_eq!(packet.encode().unwrap(), bytes, "{packet:?}");
        assert_eq!(read(bytes).unwrap(), packet);
    }
}

#[test]
fn length_outside_the_range_is_rejected() {
    for length in [0, 65_537, u32::MAX] {
        let bytes = frame(length, &[0x03]);
        assert!(matches!(read(&bytes), Err(ReadError::InvalidLength(got)) if got == length));
    }
}

#[test]
fn data_length_boundaries_round_trip() {
    for len in [0, 1, MAX_PAYLOAD_LEN] {
        let packet = Packet::Data(vec![0xAB; len]);
        let bytes = packet.encode().unwrap();
        assert_eq!(bytes[..4], (len as u32 + 1).to_le_bytes());
        assert_eq!(read(&bytes).unwrap(), packet);
    }
    assert_eq!(
        Packet::Data(vec![0; MAX_PAYLOAD_LEN + 1]).encode(),
        Err(EncodeError::PayloadTooLong(MAX_PAYLOAD_LEN + 1))
    );
}

#[test]
fn string_length_boundaries_round_trip() {
    for len in [0, 255] {
        let packet = hello(&"t".repeat(len));
        assert_eq!(read(&packet.encode().unwrap()).unwrap(), packet);
    }
    assert_eq!(
        hello(&"t".repeat(256)).encode(),
        Err(EncodeError::StringTooLong(256))
    );
}

#[test]
fn unsupported_version_is_reported_even_if_the_rest_changed() {
    for version in [0u16, 2, u16::MAX] {
        let version_bytes = version.to_le_bytes();
        for packet_type in [0x01, 0x02] {
            let body = [packet_type, version_bytes[0], version_bytes[1], 9, 9];
            assert!(matches!(
                read(&frame(5, &body)),
                Err(ReadError::UnsupportedVersion(got)) if got == version
            ));
        }
    }
}

#[test]
fn malformed_payloads_are_rejected() {
    let bodies: [&[u8]; 9] = [
        &[0x01],                              // 빈 HELLO
        &[0x01, 1, 0, 80, 0, 24, 0],          // term_len 없음
        &[0x01, 1, 0, 80, 0, 24, 0, 3, b'x'], // term이 선언보다 짧음
        &[0x01, 1, 0, 80, 0, 24, 0, 0, b'x'], // term이 선언보다 긺
        &[0x01, 1, 0, 80, 0, 24, 0, 1, 0xFF], // UTF-8 아님
        &[0x04, 80, 0, 24],                   // RESIZE 부족
        &[0x05, 1, 2, 3],                     // PING 부족
        &[0x06, 1, 2, 3, 4, 5],               // PONG 초과
        &[0x07],                              // CLOSE 부족
    ];
    for body in bodies {
        assert!(
            matches!(read(&frame(body.len() as u32, body)), Err(ReadError::MalformedPayload(kind)) if kind == body[0]),
            "{body:?}"
        );
    }
}

#[test]
fn unknown_type_is_rejected() {
    for kind in [0x00, 0x08, 0xFF] {
        assert!(
            matches!(read(&frame(1, &[kind])), Err(ReadError::UnknownType(got)) if got == kind)
        );
    }
}

#[test]
fn clean_close_differs_from_a_cut_frame() {
    assert!(matches!(read(&[]), Err(ReadError::Closed)));
    let bytes = hello("xterm").encode().unwrap();
    for cut in 1..bytes.len() {
        assert!(
            matches!(read(&bytes[..cut]), Err(ReadError::Io(error)) if error.kind() == io::ErrorKind::UnexpectedEof),
            "cut at {cut}"
        );
    }
}

/// USB·TCP는 프레임을 임의로 쪼개 전달하고, 시그널은 읽기를 중단시킬 수 있다.
#[test]
fn frames_survive_fragmented_and_interrupted_reads() {
    struct Trickle(Cursor<Vec<u8>>, bool);
    impl Read for Trickle {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.1 = !self.1;
            if self.1 {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let len = buf.len().min(1);
            self.0.read(&mut buf[..len])
        }
    }

    let sent = [
        hello("xterm-256color"),
        Packet::Data(b"ls\r".to_vec()),
        Packet::Ping { seq: 7 },
    ];
    let mut bytes = Vec::new();
    for packet in &sent {
        write_packet(&mut bytes, packet).unwrap();
    }
    let mut reader = Trickle(Cursor::new(bytes), false);
    for packet in &sent {
        assert_eq!(&read_packet(&mut reader).unwrap(), packet);
    }
    assert!(matches!(read_packet(&mut reader), Err(ReadError::Closed)));
}

#[test]
fn close_reasons_keep_every_byte() {
    for code in 0..=255u8 {
        assert_eq!(u8::from(CloseReason::from(code)), code);
    }
}
