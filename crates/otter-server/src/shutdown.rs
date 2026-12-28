use std::io;
use std::sync::{Arc, Mutex};

use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;

use crate::os;

type Notify = Box<dyn Fn() + Send>;

/// 종료 신호를 진행 중인 세션에 전달해, 셸을 정리한 뒤 끝나게 한다.
#[derive(Clone, Default)]
pub struct Shutdown(Arc<Mutex<Option<Notify>>>);

impl Shutdown {
    /// `SIGTERM`/`SIGINT`/`SIGHUP` 처리를 시작한다. 정리할 세션이 없으면 즉시 종료한다.
    pub fn on_signals() -> io::Result<Self> {
        let shutdown = Self::default();
        let on_signal = shutdown.clone();
        let mut signals = Signals::new([SIGTERM, SIGINT, SIGHUP])?;
        os::spawn("signals", move || {
            for _ in signals.forever() {
                if !on_signal.trigger() {
                    std::process::exit(0);
                }
            }
        })?;
        Ok(shutdown)
    }

    /// 진행 중인 세션에 종료를 알린다. 세션이 없으면 `false`.
    pub fn trigger(&self) -> bool {
        let slot = self.0.lock().expect("shutdown lock poisoned");
        slot.as_ref().map(|notify| notify()).is_some()
    }

    /// 반환값이 살아 있는 동안 종료 신호를 `notify`로 받는다.
    pub(crate) fn subscribe(&self, notify: impl Fn() + Send + 'static) -> Subscription<'_> {
        *self.0.lock().expect("shutdown lock poisoned") = Some(Box::new(notify));
        Subscription(self)
    }
}

pub(crate) struct Subscription<'a>(&'a Shutdown);

impl Drop for Subscription<'_> {
    fn drop(&mut self) {
        *self.0.0.lock().expect("shutdown lock poisoned") = None;
    }
}
