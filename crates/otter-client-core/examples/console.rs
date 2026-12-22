//! 로컬 검증용 콘솔.
//!
//! ```text
//! otter-cli serve --tcp 127.0.0.1:27184 --shell /bin/sh
//! cargo run -p otter-client-core --example console -- 127.0.0.1:27184
//! ```
//!
//! 한 줄씩 입력해 보내고, 화면이 바뀔 때마다 렌더링된 화면 전체를 출력한다. 입력이 끝나면
//! Ctrl+D를 보내고, 그래도 서버가 끝내지 않으면 연결을 닫는다.

use std::error::Error;
use std::io::{self, BufRead};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use otter_client_core::{
    ClientConfig, ClientSession, Key, Modifiers, Phase, ReadyFlags, SendError,
};

const EXIT_LIMIT: Duration = Duration::from_secs(3);

fn main() -> Result<(), Box<dyn Error>> {
    let address = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:27184".into());
    let config = ClientConfig::default();
    let ready_timeout = config.ready_timeout;
    let session = Arc::new(ClientSession::connect_tcp(address, config)?);

    // 세션 자체의 제한 시간이 먼저 끝나므로 조금 더 기다리면 반드시 결과가 나온다.
    let info = session
        .wait_ready(ready_timeout + EXIT_LIMIT)
        .ok_or("no answer from the server")?
        .map_err(|cause| cause.to_string())?;
    eprintln!("connected to {}", info.hostname);
    if info.flags.contains(ReadyFlags::UNAUTHENTICATED_SHELL) {
        eprintln!("WARNING: this shell was opened WITHOUT authentication");
    }
    if info.flags.contains(ReadyFlags::CUSTOM_LOGIN) {
        eprintln!("note: the server uses a custom login program");
    }

    thread::spawn({
        let session = session.clone();
        move || {
            if let Err(error) = forward_stdin(&session) {
                eprintln!("input stopped: {error}");
            }
            if session.wait_closed(EXIT_LIMIT).is_none() {
                session.close();
            }
        }
    });

    let mut generation = 0;
    loop {
        generation = session.wait_update(generation, Duration::from_secs(60));
        let snapshot = session.snapshot();
        let cursor = snapshot.screen.cursor;
        println!(
            "--- cursor {}:{} ---\n{}",
            cursor.row,
            cursor.col,
            snapshot.screen.text()
        );
        if let Phase::Closed(cause) = snapshot.phase {
            println!("--- {cause} ---");
            return Ok(());
        }
    }
}

fn forward_stdin(session: &ClientSession) -> Result<(), SendError> {
    for line in io::stdin().lock().lines().map_while(Result::ok) {
        session.send_text(&line)?;
        session.send_key(Key::Enter, Modifiers::NONE)?;
    }
    session.send_key(Key::Char('d'), Modifiers::CTRL)
}
