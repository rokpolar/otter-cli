//! `otter-cli` 서버 바이너리의 구현.
//!
//! - [`aoa`]: AOA 전환 순서와 장치 필터(OS 무관, 순수 로직)
//! - [`usb`]: `nusb`로 실제 장치를 열어 전환·연결
//! - [`marker`]: 전환한 장치의 포트 표시 파일
//! - [`pty`]: PTY 생성, 자식 프로세스 수명 관리
//! - [`session`]: 전송로와 PTY를 잇는 세션 루프
//! - [`status`]: 설치 상태 점검

pub mod aoa;
pub mod cli;
mod mailbox;
pub mod marker;
mod os;
pub mod pty;
pub mod session;
pub mod shutdown;
pub mod status;
pub mod usb;
