//! 자바는 포인터 대신 번호를 들고 있다. 이미 버린 번호를 쓰거나 두 스레드가 동시에 `destroy`와
//! 다른 함수를 불러도 해제된 메모리에 닿지 않는다.

use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::net::{TcpStream, ToSocketAddrs};
use std::os::fd::{FromRawFd, RawFd};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use otter_client_core::{ClientConfig, ClientSession, Transport};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

struct Sessions {
    last: i64,
    open: Option<HashMap<i64, Arc<ClientSession>>>,
}

static SESSIONS: Mutex<Sessions> = Mutex::new(Sessions {
    last: 0,
    open: None,
});

fn sessions() -> MutexGuard<'static, Sessions> {
    SESSIONS.lock().expect("session table lock poisoned")
}

/// 새 번호를 준다. 0은 쓰지 않고, 한 번 쓴 번호는 다시 쓰지 않는다.
fn register(session: ClientSession) -> i64 {
    let mut sessions = sessions();
    sessions.last += 1;
    let handle = sessions.last;
    sessions
        .open
        .get_or_insert_default()
        .insert(handle, Arc::new(session));
    handle
}

pub fn get(handle: i64) -> Option<Arc<ClientSession>> {
    sessions().open.as_ref()?.get(&handle).cloned()
}

/// 번호를 버리고 닫기 시작한다. 기다리지 않으며, `wait_update`로 기다리던 스레드도 깨어난다.
pub fn destroy(handle: i64) {
    let session = sessions()
        .open
        .as_mut()
        .and_then(|open| open.remove(&handle));
    if let Some(session) = session {
        session.close();
    }
}

fn config(cols: i32, rows: i32) -> ClientConfig {
    // 음수는 레이아웃 전의 크기처럼 0으로 본다. 코어가 기본값으로 바꾼다.
    let side = |value: i32| value.clamp(0, u16::MAX.into()) as u16;
    ClientConfig {
        cols: side(cols),
        rows: side(rows),
        ..ClientConfig::default()
    }
}

/// 액세서리 fd로 세션을 시작한다.
///
/// 음수가 아닌 `fd`는 성공하든 실패하든 이 함수가 닫는다.
///
/// # Safety
///
/// `fd`는 열려 있어야 하고 소유권이 이 함수로 넘어와야 한다. 자바에서는 `detachFd()`의 결과가 그렇고
/// `getFd()`의 결과는 그렇지 않다.
pub unsafe fn connect_accessory(fd: RawFd, cols: i32, rows: i32) -> io::Result<i64> {
    if fd < 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid file descriptor",
        ));
    }
    // SAFETY: 호출하는 쪽이 소유권을 넘겼다. 실패할 수 있는 일을 하기 전에 감싸야 새지 않는다.
    let file = unsafe { File::from_raw_fd(fd) };
    let reader = file.try_clone()?;
    // 액세서리 드라이버에는 막힌 읽기를 다른 스레드에서 풀 방법이 없다. 케이블을 뽑으면 풀리며,
    // 그때까지 세션은 `Closing`에 머문다.
    let transport = Transport::new(reader, file, || {});
    let session = ClientSession::start(transport, config(cols, rows));
    Ok(register(session))
}

/// 연결될 때까지 막힌다. 주소마다 최대 10초.
pub fn connect_tcp(host: &str, port: i32, cols: i32, rows: i32) -> io::Result<i64> {
    let port = u16::try_from(port)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid port"))?;
    let mut last_error = io::Error::new(io::ErrorKind::NotFound, "host has no address");
    for address in (host, port).to_socket_addrs()? {
        match TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
            Ok(stream) => {
                let session = ClientSession::start(Transport::tcp(stream)?, config(cols, rows));
                return Ok(register(session));
            }
            Err(error) => last_error = error,
        }
    }
    Err(last_error)
}
