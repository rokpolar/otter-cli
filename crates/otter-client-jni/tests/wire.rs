//! 화면 형식의 왕복 검증과, Kotlin 디코더와 함께 쓰는 기준값.
//!
//! 형식을 바꿨으면 `UPDATE_GOLDEN=1 cargo test -p otter-client-jni --test wire`로 기준값을 다시 만들고
//! `SnapshotDecoderTest.kt`도 고친다.

use std::path::Path;

use otter_client_core::{
    CloseCause, CloseReason, Color, Phase, ReadyFlags, Screen, ServerInfo, Snapshot, TermSize,
    Terminal,
};
use otter_client_jni::wire::{VERSION, attr, encode};

#[derive(Debug, Clone, PartialEq, Eq)]
struct DecodedCell {
    text: String,
    fg: u32,
    bg: u32,
    attributes: u8,
}

#[derive(Debug, PartialEq, Eq)]
struct Decoded {
    phase: u8,
    cause: u8,
    close_reason: u8,
    ready_flags: u8,
    cursor: (u16, u16, bool),
    size: (u16, u16),
    scrollback: u32,
    generation: u64,
    hostname: String,
    detail: String,
    cells: Vec<DecodedCell>,
}

struct Input<'a>(&'a [u8]);

impl Input<'_> {
    fn take(&mut self, len: usize) -> &[u8] {
        let (head, tail) = self.0.split_at(len);
        self.0 = tail;
        head
    }

    fn array<const N: usize>(&mut self) -> [u8; N] {
        self.take(N).try_into().unwrap()
    }

    fn u8(&mut self) -> u8 {
        self.array::<1>()[0]
    }

    fn u16(&mut self) -> u16 {
        u16::from_le_bytes(self.array())
    }

    fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.array())
    }

    fn string(&mut self, len: usize) -> String {
        String::from_utf8(self.take(len).to_vec()).unwrap()
    }
}

/// 인코더의 코드를 쓰지 않고 문서의 규격만 보고 만든 디코더.
fn decode(bytes: &[u8]) -> Decoded {
    let mut input = Input(bytes);
    assert_eq!(input.u8(), VERSION);
    let [phase, cause, close_reason, ready_flags, visible] = input.array();
    let (row, col) = (input.u16(), input.u16());
    let size = (input.u16(), input.u16());
    let scrollback = input.u32();
    let generation = u64::from_le_bytes(input.array());
    let len = input.u16().into();
    let hostname = input.string(len);
    let len = input.u16().into();
    let detail = input.string(len);

    let (mut fg, mut bg) = (0, 0);
    let cells = (0..usize::from(size.0) * usize::from(size.1))
        .map(|_| {
            let flags = input.u8();
            if flags & attr::COLORS != 0 {
                (fg, bg) = (input.u32(), input.u32());
            }
            let len = input.u8().into();
            DecodedCell {
                text: input.string(len),
                fg,
                bg,
                attributes: flags & !attr::COLORS,
            }
        })
        .collect();
    assert!(input.0.is_empty(), "trailing bytes");
    Decoded {
        phase,
        cause,
        close_reason,
        ready_flags,
        cursor: (row, col, visible != 0),
        size,
        scrollback,
        generation,
        hostname,
        detail,
        cells,
    }
}

fn packed(color: Color) -> u32 {
    match color {
        Color::Default => 0,
        Color::Idx(index) => 0x0100_0000 + u32::from(index),
        Color::Rgb(r, g, b) => {
            0x0200_0000 + (u32::from(r) << 16) + (u32::from(g) << 8) + u32::from(b)
        }
    }
}

fn expected_cells(screen: &Screen) -> Vec<DecodedCell> {
    let flag = |is_set: bool, bit: u8| if is_set { bit } else { 0 };
    screen
        .rows()
        .flatten()
        .map(|cell| DecodedCell {
            text: cell.text.clone(),
            fg: packed(cell.fg),
            bg: packed(cell.bg),
            attributes: flag(cell.bold, 1)
                | flag(cell.dim, 2)
                | flag(cell.italic, 4)
                | flag(cell.underline, 8)
                | flag(cell.inverse, 16)
                | flag(cell.wide, 32),
        })
        .collect()
}

fn screen(cols: u16, rows: u16, output: &str) -> Screen {
    let mut terminal = Terminal::new(TermSize::new(cols, rows).unwrap(), 100);
    let _ = terminal.process(output.as_bytes());
    terminal.snapshot()
}

fn ready(hostname: &str, flags: u8) -> Phase {
    Phase::Ready(ServerInfo {
        hostname: hostname.into(),
        flags: ReadyFlags(flags),
    })
}

#[test]
fn every_cell_survives_the_round_trip() {
    let output = "\x1b[1;31mE\x1b[0;2;3;4;38;2;1;2;3;48;5;200mu\x1b[0;7mi\x1b[0m plain\r\n\
                  한글 e\u{301} 🦦\x1b[44m \x1b[K\r\n\x1b[31ma\x1b[32mb\x1b[31mc\x1b[?25l";
    let snapshot = Snapshot {
        generation: u64::MAX - 1,
        phase: ready("서버-1", 3),
        screen: screen(20, 5, output),
    };
    let decoded = decode(&encode(&snapshot));
    assert_eq!(decoded.cells, expected_cells(&snapshot.screen));
    assert_eq!(decoded.size, (20, 5));
    assert_eq!(decoded.cursor, (2, 3, false));
    assert_eq!(decoded.generation, u64::MAX - 1);
    assert_eq!((decoded.phase, decoded.ready_flags), (1, 3));
    assert_eq!(decoded.hostname, "서버-1");
    // 확인하려던 속성과 글자가 실제로 화면에 있었는지.
    let all = decoded
        .cells
        .iter()
        .fold(0, |all, cell| all | cell.attributes);
    assert_eq!(all, 0b11_1111);
    for text in ["한", "e\u{301}", "🦦"] {
        assert!(decoded.cells.iter().any(|cell| cell.text == text), "{text}");
    }
}

#[test]
fn every_phase_and_cause_is_distinct() {
    use CloseCause::*;
    for (phase, expected) in [
        (Phase::Connecting, (0, 0, 0, "")),
        (ready("", 0), (1, 0, 0, "")),
        (Phase::Closing(Local), (2, 1, 0, "")),
        (Phase::Closed(Local), (3, 1, 0, "")),
        (
            Phase::Closed(Server(CloseReason::ShellExited)),
            (3, 2, 1, ""),
        ),
        (
            Phase::Closed(Server(CloseReason::Other(200))),
            (3, 2, 200, ""),
        ),
        (
            Phase::Closed(Disconnected("분리됨".into())),
            (3, 3, 0, "분리됨"),
        ),
        (Phase::Closed(ProtocolError("bad".into())), (3, 4, 0, "bad")),
        (Phase::Closed(ReadyTimeout), (3, 5, 0, "")),
        (Phase::Closed(Timeout), (3, 6, 0, "")),
    ] {
        let decoded = decode(&encode(&Snapshot {
            generation: 0,
            phase: phase.clone(),
            screen: screen(2, 1, ""),
        }));
        let actual = (
            decoded.phase,
            decoded.cause,
            decoded.close_reason,
            &decoded.detail[..],
        );
        assert_eq!(actual, expected, "{phase:?}");
    }
}

#[test]
fn long_texts_are_cut_between_characters() {
    let detail = "가".repeat(30_000);
    let decoded = decode(&encode(&Snapshot {
        generation: 0,
        phase: Phase::Closed(CloseCause::Disconnected(detail)),
        screen: screen(1, 1, ""),
    }));
    assert_eq!(decoded.detail, "가".repeat(65_535 / 3));
}

#[test]
fn scrollback_position_is_included() {
    let mut terminal = Terminal::new(TermSize::new(4, 2).unwrap(), 100);
    let _ = terminal.process(b"1\r\n2\r\n3\r\n4");
    terminal.scroll_to(1);
    let decoded = decode(&encode(&Snapshot {
        generation: 0,
        phase: Phase::Connecting,
        screen: terminal.snapshot(),
    }));
    assert_eq!(decoded.scrollback, 1);
    assert_eq!(decoded.cells[0].text, "2");
}

/// 색이 바뀌지 않는 셀에 색을 반복하면 이 상한을 넘는다.
#[test]
fn plain_text_takes_about_three_bytes_per_cell() {
    let snapshot = Snapshot {
        generation: 0,
        phase: Phase::Connecting,
        screen: screen(200, 60, &"\x1b[32mx".repeat(200 * 60)),
    };
    assert!(encode(&snapshot).len() <= 200 * 60 * 3 + 64);
}

/// Kotlin의 `SnapshotDecoderTest`가 같은 파일을 읽는다.
#[test]
fn golden_file_matches() {
    let bytes = encode(&Snapshot {
        generation: 0x0102_0304_0506_0708,
        phase: ready("web-서울", 2),
        screen: screen(
            8,
            2,
            "\x1b[1;31mA\x1b[0;3;4;38;2;16;32;48;48;5;200mb\x1b[0;2;7m한\x1b[0me\u{301}🦦\r\nok",
        ),
    });
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/snapshot.bin");
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, &bytes).unwrap();
    }
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
}

/// 가장 큰 화면의 모든 칸이 색과 결합 문자를 가진 최악의 경우.
#[test]
fn the_largest_screen_survives_the_round_trip() {
    let mut output = String::new();
    for cell in 0..1000 * 250 {
        output.push_str(&format!("\x1b[38;5;{}me\u{301}\u{302}", cell % 256));
    }
    let snapshot = Snapshot {
        generation: 1,
        phase: ready(&"h".repeat(255), u8::MAX),
        screen: screen(u16::MAX, u16::MAX, &output),
    };
    let decoded = decode(&encode(&snapshot));
    assert_eq!(decoded.size, (1000, 250));
    assert_eq!(decoded.hostname.len(), 255);
    assert_eq!(decoded.cells.last().unwrap().text, "e\u{301}\u{302}");
    assert!(decoded.cells == expected_cells(&snapshot.screen));
}
