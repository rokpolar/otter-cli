//! 실패해도 패닉하지 않는 로그와 스레드.
//!
//! 릴리스 빌드는 `panic = "abort"`라서 패닉이 나면 셸을 정리하지 못하고 끝난다. 표준 라이브러리의
//! `eprintln!`과 `thread::spawn`은 저널이 죽었거나 자원이 모자랄 때 패닉하는데, 복구 콘솔은 바로 그런
//! 서버에서 쓰인다.

use std::fmt;
use std::io::{self, Write};
use std::thread;

/// udev와 systemd가 표준 오류를 저널에 기록한다. 기록할 수 없으면 버린다.
pub(crate) fn log(message: fmt::Arguments<'_>) {
    let _ = writeln!(io::stderr(), "otter-cli: {message}");
}

/// 기다릴 필요가 없는 스레드를 띄운다.
pub(crate) fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> io::Result<()> {
    thread::Builder::new()
        .name(name.into())
        .spawn(work)
        .map(drop)
        .map_err(|error| io::Error::new(error.kind(), format!("cannot start a thread: {error}")))
}
