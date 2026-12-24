//! 태블릿 쪽 코어. 안드로이드 앱은 `otter-client-jni`를 거쳐 쓴다.
//!
//! - [`ClientSession`]: 핸드셰이크, 송수신 스레드, 생존 확인
//! - [`Terminal`]: VT100/xterm 화면 상태(셀, 색상, 커서)
//! - [`encode_key`]: 키 입력을 xterm 이스케이프 시퀀스로 변환

mod keys;
mod session;
mod terminal;

pub use keys::{Key, Modifiers, encode_key, encode_paste};
pub use otter_proto::{CloseReason, ReadyFlags, TermSize, Transport};
pub use session::{
    ClientConfig, ClientSession, CloseCause, Phase, SendError, ServerInfo, Snapshot,
};
pub use terminal::{Cell, Color, Cursor, Screen, Terminal};
