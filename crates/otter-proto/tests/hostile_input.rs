//! 상대가 보낸 바이트는 믿을 수 없다. 무엇을 받아도 패닉이나 큰 할당 없이 오류로 끝나야 한다.

use std::io::{self, Cursor, Read};

use otter_proto::{MAX_FRAME_LEN, Packet, ReadError, ReadyFlags, read_packet};

/// 실패를 그대로 재현할 수 있는 xorshift 난수.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() >> 16) as usize % limit
    }
}

/// 요청받은 가장 큰 버퍼를 기록한다. 버퍼의 크기가 곧 할당한 크기다.
struct Metered<'a> {
    input: Cursor<&'a [u8]>,
    largest: usize,
}

impl Read for Metered<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.largest = self.largest.max(buf.len());
        self.input.read(buf)
    }
}

fn samples() -> Vec<Packet> {
    vec![
        Packet::Hello {
            cols: 80,
            rows: 24,
            term: "xterm-256color".into(),
        },
        Packet::Ready {
            flags: ReadyFlags(3),
            hostname: "서버-1".into(),
        },
        Packet::Data("한글\r\n".into()),
        Packet::Resize { cols: 1, rows: 1 },
        Packet::Ping { seq: 1 },
        Packet::Pong { seq: u32::MAX },
        Packet::Close { reason: 200.into() },
    ]
}

/// 올바른 흐름에서 바이트를 바꾸고, 지우고, 끼워 넣는다. 해석된 것은 다시 인코딩해도 같아야 한다.
#[test]
fn mutated_streams_end_in_an_error_and_never_panic() {
    let clean: Vec<u8> = samples()
        .iter()
        .flat_map(|packet| packet.encode().unwrap())
        .collect();
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for round in 0..50_000 {
        let mut bytes = clean.clone();
        for _ in 0..=rng.below(4) {
            let at = rng.below(bytes.len());
            match rng.below(4) {
                0 => bytes[at] = rng.next() as u8,
                1 => bytes[at] ^= 1 << rng.below(8),
                2 => drop(bytes.remove(at)),
                _ => bytes.insert(at, rng.next() as u8),
            }
        }
        let mut reader = Metered {
            input: Cursor::new(&bytes),
            largest: 0,
        };
        loop {
            let start = reader.input.position() as usize;
            match read_packet(&mut reader) {
                Ok(packet) => {
                    let end = reader.input.position() as usize;
                    assert_eq!(packet.encode().unwrap(), bytes[start..end], "{round}");
                }
                Err(_) => break,
            }
        }
        assert!(reader.largest < MAX_FRAME_LEN, "{round}");
    }
}

#[test]
fn random_bodies_of_every_type_are_handled() {
    let mut rng = Rng(42);
    for kind in 0..=255u8 {
        for len in 0..64 {
            let body: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
            let frame = [&(len as u32 + 1).to_le_bytes()[..], &[kind], &body].concat();
            let mut input = &frame[..];
            if let Ok(packet) = read_packet(&mut input) {
                assert_eq!(packet.encode().unwrap(), frame);
            }
            assert!(input.is_empty(), "the whole frame is consumed");
        }
    }
}

/// 범위를 벗어난 길이는 본문을 읽거나 할당하기 전에 거절한다.
#[test]
fn oversized_lengths_are_refused_after_the_header() {
    for length in [0, MAX_FRAME_LEN as u32 + 1, 0x7FFF_FFFF, u32::MAX] {
        let bytes = [&length.to_le_bytes()[..], &[3; 64]].concat();
        let mut reader = Metered {
            input: Cursor::new(&bytes),
            largest: 0,
        };
        let error = read_packet(&mut reader).unwrap_err();
        assert!(matches!(error, ReadError::InvalidLength(got) if got == length));
        assert_eq!((reader.input.position(), reader.largest <= 4), (4, true));
    }
}

/// 가장 큰 프레임이 어디에서 끊겨도 정상 종료로 착각하지 않는다.
#[test]
fn the_largest_frame_cut_anywhere_is_an_unexpected_eof() {
    let frame = Packet::Data(vec![7; MAX_FRAME_LEN - 1]).encode().unwrap();
    for cut in [1, 3, 4, 5, 6, 4096, frame.len() - 1] {
        let error = read_packet(&mut &frame[..cut]).unwrap_err();
        assert!(
            matches!(&error, ReadError::Io(error) if error.kind() == io::ErrorKind::UnexpectedEof),
            "{cut}: {error:?}"
        );
    }
}
