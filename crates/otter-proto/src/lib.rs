//! Otter CLI 와이어 프로토콜.
//!
//! 프레임은 `u32 length(LE) · u8 type · payload[length - 1]` 이고, `length`는 1..=65536이다.
//! 바이트 단위 규격은 `docs/PROTOCOL.md`를 따른다.

use std::time::{Duration, Instant};

mod packet;
mod queue;
mod size;
mod transport;
mod wire;

pub use packet::{CloseReason, Packet, ReadyFlags};
pub use queue::{Pressure, PushError, Queue};
pub use size::TermSize;
pub use transport::Transport;
pub use wire::{EncodeError, ReadError, read_packet, write_packet};

/// 현재 프로토콜 버전. `HELLO`와 `READY`에 실린다.
pub const PROTOCOL_VERSION: u16 = 1;

/// `length` 필드의 최댓값(`type` 1바이트 포함).
pub const MAX_FRAME_LEN: usize = 65_536;

/// 한 패킷에 담을 수 있는 최대 페이로드.
pub const MAX_PAYLOAD_LEN: usize = MAX_FRAME_LEN - 1;

/// 송신 측이 `DATA` 하나에 담는 권장 최대 크기.
///
/// 안드로이드 액세서리 드라이버의 버퍼(16 KiB)보다 프레임이 작아야 USB 전송 하나가
/// 읽기 한 번에 온전히 들어간다.
pub const DATA_CHUNK_LEN: usize = 8 * 1024;

/// USB 전송 하나와 안드로이드 액세서리 드라이버 버퍼의 크기.
pub const USB_TRANSFER_LEN: usize = 16 * 1024;

const _: () = assert!(DATA_CHUNK_LEN + 5 < USB_TRANSFER_LEN);

/// 지금부터 `timeout` 뒤. 표현할 수 없을 만큼 크면 사실상 무한한 1년 뒤로 줄인다.
pub fn deadline_after(timeout: Duration) -> Instant {
    const FOREVER: Duration = Duration::from_secs(365 * 24 * 60 * 60);
    let now = Instant::now();
    now.checked_add(timeout).unwrap_or(now + FOREVER)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn huge_timeouts_do_not_overflow() {
        assert!(deadline_after(Duration::MAX) > deadline_after(Duration::from_secs(60)));
    }
}
