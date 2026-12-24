//! 안드로이드 앱과 [`otter_client_core`] 사이의 얇은 JNI 계층.
//!
//! - `bridge`: `com.rokpolar.otter.cli.NativeBridge`의 네이티브 메서드
//! - [`sessions`]: 자바가 들고 있는 번호와 세션을 잇는 표
//! - [`wire`]: 화면을 한 번에 넘기는 바이너리 형식
//! - [`input`]: 자바가 넘긴 정수를 키와 수정자로 해석

mod bridge;
pub mod input;
pub mod sessions;
pub mod wire;
