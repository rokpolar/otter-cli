//! `NativeBridge.kt`의 `external fun`과 하나씩 대응한다.
//!
//! `connectTcp`와 `waitUpdate`만 막히고, 나머지는 UI 스레드에서 불러도 된다.

use std::io;
use std::time::Duration;

use jni::errors::{Error, ErrorPolicy};
use jni::objects::{JByteArray, JObject, JString};
use jni::strings::JNIString;
use jni::sys::{jint, jlong};
use jni::{Env, EnvUnowned, jni_mangle, jni_str};
use otter_client_core::{ClientSession, SendError};

use crate::{input, sessions, wire};

enum BridgeError {
    Jni(Error),
    Io(io::Error),
}

impl From<Error> for BridgeError {
    fn from(error: Error) -> Self {
        Self::Jni(error)
    }
}

impl From<io::Error> for BridgeError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// 실패를 자바 예외로 바꾼다. 연결 실패는 앱이 잡아서 보여 줄 `IOException`이다.
struct Throw;

impl<T: Default> ErrorPolicy<T, BridgeError> for Throw {
    type Captures<'unowned_env_local: 'native_method, 'native_method> = ();

    fn on_error<'unowned_env_local: 'native_method, 'native_method>(
        env: &mut Env<'unowned_env_local>,
        _: &mut Self::Captures<'unowned_env_local, 'native_method>,
        error: BridgeError,
    ) -> jni::errors::Result<T> {
        if !env.exception_check() {
            let (class, message) = match error {
                BridgeError::Io(error) => (jni_str!("java/io/IOException"), error.to_string()),
                BridgeError::Jni(error) => {
                    (jni_str!("java/lang/RuntimeException"), error.to_string())
                }
            };
            // 던지는 데 성공해도 예외가 걸려 있다는 뜻으로 `Err`를 돌려준다.
            let _ = env.throw_new(class, JNIString::from(message));
        }
        Ok(T::default())
    }

    fn on_panic<'unowned_env_local: 'native_method, 'native_method>(
        env: &mut Env<'unowned_env_local>,
        _: &mut Self::Captures<'unowned_env_local, 'native_method>,
        _: Box<dyn std::any::Any + Send + 'static>,
    ) -> jni::errors::Result<T> {
        let _ = env.throw_new(
            jni_str!("java/lang/IllegalStateException"),
            jni_str!("native code panicked"),
        );
        Ok(T::default())
    }
}

/// 세션이 없는 번호는 이미 닫힌 것으로 본다.
fn send(
    handle: jlong,
    action: impl FnOnce(&ClientSession) -> Result<(), SendError>,
) -> Result<jint, BridgeError> {
    let result = match sessions::get(handle) {
        Some(session) => action(&session),
        None => Err(SendError::Closed),
    };
    Ok(input::send_status(result))
}

#[jni_mangle("com.rokpolar.otter.cli.NativeBridge")]
pub fn connect_accessory_fd<'local>(
    mut env: EnvUnowned<'local>,
    _: JObject<'local>,
    fd: jint,
    cols: jint,
    rows: jint,
) -> jlong {
    env.with_env(|_| -> Result<_, BridgeError> {
        // SAFETY: `NativeBridge.kt`의 계약에 따라 `detachFd()`로 소유권이 넘어온 fd다.
        Ok(unsafe { sessions::connect_accessory(fd, cols, rows) }?)
    })
    .resolve::<Throw>()
}

#[jni_mangle("com.rokpolar.otter.cli.NativeBridge")]
pub fn connect_tcp<'local>(
    mut env: EnvUnowned<'local>,
    _: JObject<'local>,
    host: JString<'local>,
    port: jint,
    cols: jint,
    rows: jint,
) -> jlong {
    env.with_env(|env| -> Result<_, BridgeError> {
        let host = host.try_to_string(env)?;
        Ok(sessions::connect_tcp(&host, port, cols, rows)?)
    })
    .resolve::<Throw>()
}

/// 없는 번호이면 `null`.
#[jni_mangle("com.rokpolar.otter.cli.NativeBridge")]
pub fn snapshot<'local>(
    mut env: EnvUnowned<'local>,
    _: JObject<'local>,
    handle: jlong,
) -> JByteArray<'local> {
    env.with_env(|env| -> Result<_, BridgeError> {
        match sessions::get(handle) {
            Some(session) => Ok(env.byte_array_from_slice(&wire::encode(&session.snapshot()))?),
            None => Ok(JByteArray::default()),
        }
    })
    .resolve::<Throw>()
}

/// 화면이나 단계가 `seen` 세대 이후로 바뀔 때까지 기다리고 최신 세대를 돌려준다. 없는 번호이면 -1.
#[jni_mangle("com.rokpolar.otter.cli.NativeBridge")]
pub fn wait_update<'local>(
    mut env: EnvUnowned<'local>,
    _: JObject<'local>,
    handle: jlong,
    seen: jlong,
    timeout_millis: jint,
) -> jlong {
    env.with_env(|_| -> Result<_, BridgeError> {
        let timeout = Duration::from_millis(timeout_millis.max(0) as u64);
        Ok(sessions::get(handle).map_or(-1, |session| {
            session.wait_update(seen as u64, timeout) as jlong
        }))
    })
    .resolve::<Throw>()
}

#[jni_mangle("com.rokpolar.otter.cli.NativeBridge")]
pub fn send_text<'local>(
    mut env: EnvUnowned<'local>,
    _: JObject<'local>,
    handle: jlong,
    text: JString<'local>,
) -> jint {
    env.with_env(|env| {
        let text = text.try_to_string(env)?;
        send(handle, |session| session.send_text(&text))
    })
    .resolve::<Throw>()
}

/// 모르는 키는 아무것도 보내지 않는다.
#[jni_mangle("com.rokpolar.otter.cli.NativeBridge")]
pub fn send_key<'local>(
    mut env: EnvUnowned<'local>,
    _: JObject<'local>,
    handle: jlong,
    key: jint,
    modifiers: jint,
) -> jint {
    env.with_env(|_| {
        send(handle, |session| match input::key(key) {
            Some(key) => session.send_key(key, input::modifiers(modifiers)),
            None => Ok(()),
        })
    })
    .resolve::<Throw>()
}

#[jni_mangle("com.rokpolar.otter.cli.NativeBridge")]
pub fn paste<'local>(
    mut env: EnvUnowned<'local>,
    _: JObject<'local>,
    handle: jlong,
    text: JString<'local>,
) -> jint {
    env.with_env(|env| {
        let text = text.try_to_string(env)?;
        send(handle, |session| session.paste(&text))
    })
    .resolve::<Throw>()
}

#[jni_mangle("com.rokpolar.otter.cli.NativeBridge")]
pub fn resize<'local>(
    mut env: EnvUnowned<'local>,
    _: JObject<'local>,
    handle: jlong,
    cols: jint,
    rows: jint,
) {
    env.with_env(|_| -> Result<_, BridgeError> {
        if let (Some(session), Ok(cols), Ok(rows)) =
            (sessions::get(handle), cols.try_into(), rows.try_into())
        {
            session.resize(cols, rows);
        }
        Ok(())
    })
    .resolve::<Throw>()
}

/// 실제로 올라간 줄 수를 돌려준다.
#[jni_mangle("com.rokpolar.otter.cli.NativeBridge")]
pub fn scroll_to<'local>(
    mut env: EnvUnowned<'local>,
    _: JObject<'local>,
    handle: jlong,
    lines: jint,
) -> jint {
    env.with_env(|_| -> Result<_, BridgeError> {
        let lines = usize::try_from(lines).unwrap_or(0);
        let actual = sessions::get(handle).map_or(0, |session| session.scroll_to(lines));
        Ok(jint::try_from(actual).unwrap_or(jint::MAX))
    })
    .resolve::<Throw>()
}

#[jni_mangle("com.rokpolar.otter.cli.NativeBridge")]
pub fn close<'local>(mut env: EnvUnowned<'local>, _: JObject<'local>, handle: jlong) {
    env.with_env(|_| -> Result<_, BridgeError> {
        if let Some(session) = sessions::get(handle) {
            session.close();
        }
        Ok(())
    })
    .resolve::<Throw>()
}

#[jni_mangle("com.rokpolar.otter.cli.NativeBridge")]
pub fn destroy<'local>(mut env: EnvUnowned<'local>, _: JObject<'local>, handle: jlong) {
    env.with_env(|_| -> Result<_, BridgeError> {
        sessions::destroy(handle);
        Ok(())
    })
    .resolve::<Throw>()
}
