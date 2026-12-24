//! 화면 사본을 자바에 한 번에 넘기는 형식. 셀마다 JNI를 건너지 않으려고 배열 하나에 담는다.
//!
//! 모든 정수는 little-endian이고 `Snapshot.kt`의 `SnapshotDecoder`와 짝을 이룬다. 두 쪽 모두
//! `tests/golden/snapshot.bin`으로 확인한다.
//!
//! ```text
//! u8  version        1
//! u8  phase          0 연결 중, 1 준비됨, 2 닫는 중, 3 닫힘
//! u8  cause          0 없음, 1 이쪽에서 닫음, 2 서버가 닫음, 3 끊김, 4 프로토콜 오류,
//!                    5 READY 시간 초과, 6 응답 없음
//! u8  close_reason   cause가 2일 때 CLOSE.reason, 아니면 0
//! u8  ready_flags    준비됨일 때 READY.flags, 아니면 0
//! u8  cursor_visible
//! u16 cursor_row, u16 cursor_col
//! u16 cols, u16 rows
//! u32 scrollback     위로 올려 본 줄 수
//! u64 generation
//! str hostname       u16 바이트 수와 UTF-8. 준비됨일 때만
//! str detail         끊김과 프로토콜 오류의 설명
//! cell[cols * rows]  왼쪽 위부터 한 줄씩
//! ```
//!
//! 셀은 1바이트 속성으로 시작한다. 색이 앞 셀과 다를 때만(`COLORS`) `u32 fg`, `u32 bg`가 뒤따르고, 첫
//! 셀의 앞 색은 둘 다 기본색이다. 마지막은 `u8 바이트 수`와 UTF-8 글자이며 빈 칸은 0바이트다.
//! 대부분의 셀이 2~3바이트로 끝난다.
//!
//! 색의 최상위 바이트는 종류다. 0은 기본색, 1은 256색 번호(`0x010000NN`), 2는 `0x02RRGGBB`.

use otter_client_core::{Cell, CloseCause, Color, Phase, Snapshot};

pub const VERSION: u8 = 1;

pub mod attr {
    pub const BOLD: u8 = 1 << 0;
    pub const DIM: u8 = 1 << 1;
    pub const ITALIC: u8 = 1 << 2;
    pub const UNDERLINE: u8 = 1 << 3;
    pub const INVERSE: u8 = 1 << 4;
    pub const WIDE: u8 = 1 << 5;
    /// 셀의 속성이 아니라, 색이 뒤따른다는 표시.
    pub const COLORS: u8 = 1 << 7;
}

pub fn encode(snapshot: &Snapshot) -> Vec<u8> {
    let screen = &snapshot.screen;
    let size = screen.size;
    let mut out = Vec::with_capacity(64 + 4 * usize::from(size.cols()) * usize::from(size.rows()));

    let (phase, cause) = match &snapshot.phase {
        Phase::Connecting => (0, None),
        Phase::Ready(_) => (1, None),
        Phase::Closing(cause) => (2, Some(cause)),
        Phase::Closed(cause) => (3, Some(cause)),
    };
    let (cause, reason, detail) = match cause {
        None => (0, 0, ""),
        Some(CloseCause::Local) => (1, 0, ""),
        Some(CloseCause::Server(reason)) => (2, u8::from(*reason), ""),
        Some(CloseCause::Disconnected(detail)) => (3, 0, &detail[..]),
        Some(CloseCause::ProtocolError(detail)) => (4, 0, &detail[..]),
        Some(CloseCause::ReadyTimeout) => (5, 0, ""),
        Some(CloseCause::Timeout) => (6, 0, ""),
    };
    let (flags, hostname) = match &snapshot.phase {
        Phase::Ready(info) => (info.flags.0, &info.hostname[..]),
        _ => (0, ""),
    };

    out.extend([VERSION, phase, cause, reason, flags]);
    out.push(screen.cursor.visible.into());
    for value in [
        screen.cursor.row,
        screen.cursor.col,
        size.cols(),
        size.rows(),
    ] {
        out.extend(value.to_le_bytes());
    }
    let scrollback = u32::try_from(screen.scrollback).unwrap_or(u32::MAX);
    out.extend(scrollback.to_le_bytes());
    out.extend(snapshot.generation.to_le_bytes());
    for text in [hostname, detail] {
        let text = prefix(text, u16::MAX.into());
        out.extend((text.len() as u16).to_le_bytes());
        out.extend(text.bytes());
    }

    let mut colors = (Color::Default, Color::Default);
    for cell in screen.rows().flatten() {
        let changed = colors != (cell.fg, cell.bg);
        out.push(attributes(cell) | if changed { attr::COLORS } else { 0 });
        if changed {
            colors = (cell.fg, cell.bg);
            out.extend(color(cell.fg).to_le_bytes());
            out.extend(color(cell.bg).to_le_bytes());
        }
        let text = prefix(&cell.text, u8::MAX.into());
        out.push(text.len() as u8);
        out.extend(text.bytes());
    }
    out
}

fn attributes(cell: &Cell) -> u8 {
    [
        (cell.bold, attr::BOLD),
        (cell.dim, attr::DIM),
        (cell.italic, attr::ITALIC),
        (cell.underline, attr::UNDERLINE),
        (cell.inverse, attr::INVERSE),
        (cell.wide, attr::WIDE),
    ]
    .into_iter()
    .filter_map(|(is_set, bit)| is_set.then_some(bit))
    .sum()
}

fn color(color: Color) -> u32 {
    match color {
        Color::Default => 0,
        Color::Idx(index) => 0x0100_0000 | u32::from(index),
        Color::Rgb(r, g, b) => u32::from_be_bytes([2, r, g, b]),
    }
}

/// 글자를 쪼개지 않고 `max`바이트 안으로 자른다.
fn prefix(text: &str, max: usize) -> &str {
    &text[..text.floor_char_boundary(max)]
}
