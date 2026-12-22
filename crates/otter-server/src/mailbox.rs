use std::io;
use std::sync::{Condvar, Mutex};
use std::time::Instant;

use otter_proto::TermSize;

use crate::session::SessionEnd;

/// 세션 스레드가 처리할 일. 앞에 있는 것일수록 먼저 전달된다.
#[derive(Debug)]
pub(crate) enum Event {
    Shutdown,
    /// 태블릿이 닫았거나 전송로가 끊겼거나 프로토콜 오류가 났다.
    LinkEnded(SessionEnd),
    /// 오류는 자식의 상태를 알 수 없게 되었음을 뜻한다.
    ChildExited(io::Result<()>),
    /// 보낼 패킷을 모두 보냈다.
    Flushed,
    /// 이전 로그인에 치던 입력이 모두 지나가고 새 입력 큐가 열렸다.
    InputSettled,
    Hello(Hello),
    Resize(TermSize),
}

#[derive(Debug)]
pub(crate) struct Hello {
    pub size: TermSize,
    pub term: String,
}

/// 여러 스레드가 세션 스레드에 알리는 통로.
///
/// 대기열 대신 종류별로 한 칸씩만 두어, 태블릿이 아무리 빨리 보내도 메모리가 늘지 않는다.
/// 크기는 최신 값만, 종료 이유는 처음 값만 의미가 있다.
#[derive(Default)]
pub(crate) struct Mailbox {
    slots: Mutex<Slots>,
    changed: Condvar,
}

#[derive(Default)]
struct Slots {
    shutdown: bool,
    link_ended: Option<SessionEnd>,
    child_exited: Option<io::Result<()>>,
    flushed: bool,
    input_settled: bool,
    hello: Option<Hello>,
    resize: Option<TermSize>,
}

impl Slots {
    fn take(&mut self) -> Option<Event> {
        if std::mem::take(&mut self.shutdown) {
            return Some(Event::Shutdown);
        }
        if let Some(end) = self.link_ended.take() {
            return Some(Event::LinkEnded(end));
        }
        if let Some(result) = self.child_exited.take() {
            return Some(Event::ChildExited(result));
        }
        if std::mem::take(&mut self.flushed) {
            return Some(Event::Flushed);
        }
        if std::mem::take(&mut self.input_settled) {
            return Some(Event::InputSettled);
        }
        self.hello
            .take()
            .map(Event::Hello)
            .or_else(|| self.resize.take().map(Event::Resize))
    }
}

impl Mailbox {
    pub fn post(&self, event: Event) {
        let mut slots = self.slots.lock().expect("mailbox lock poisoned");
        match event {
            Event::Shutdown => slots.shutdown = true,
            // 처음 원인만 남긴다. 이후의 오류는 닫는 과정에서 생긴 부산물이다.
            Event::LinkEnded(end) => {
                slots.link_ended.get_or_insert(end);
            }
            Event::ChildExited(result) => slots.child_exited = Some(result),
            Event::Flushed => slots.flushed = true,
            Event::InputSettled => slots.input_settled = true,
            Event::Hello(hello) => slots.hello = Some(hello),
            Event::Resize(size) => slots.resize = Some(size),
        }
        self.changed.notify_all();
    }

    /// 다음 일을 기다린다. `deadline`이 지나면 `None`.
    pub fn wait(&self, deadline: Option<Instant>) -> Option<Event> {
        let mut slots = self.slots.lock().expect("mailbox lock poisoned");
        loop {
            if let Some(event) = slots.take() {
                return Some(event);
            }
            slots = match deadline {
                None => self.changed.wait(slots).expect("mailbox lock poisoned"),
                Some(deadline) => {
                    let wait = deadline.checked_duration_since(Instant::now())?;
                    self.changed
                        .wait_timeout(slots, wait)
                        .expect("mailbox lock poisoned")
                        .0
                }
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn size(cols: u16) -> TermSize {
        TermSize::new(cols, 24).unwrap()
    }

    /// 세션 스레드가 바쁜 동안 제어 패킷이 쏟아져도 한 칸씩만 차지하고 중요한 일을 밀어내지 않는다.
    #[test]
    fn floods_are_coalesced_and_never_delay_important_events() {
        let mailbox = Mailbox::default();
        for n in 0..100_000u32 {
            mailbox.post(Event::Resize(size((n % 500 + 1) as u16)));
        }
        mailbox.post(Event::ChildExited(Ok(())));
        mailbox.post(Event::LinkEnded(SessionEnd::PingTimeout));
        mailbox.post(Event::LinkEnded(SessionEnd::Disconnected("later".into())));
        mailbox.post(Event::Shutdown);

        let soon = || mailbox.wait(Some(Instant::now()));
        assert!(matches!(soon(), Some(Event::Shutdown)));
        assert!(matches!(
            soon(),
            Some(Event::LinkEnded(SessionEnd::PingTimeout))
        ));
        assert!(matches!(soon(), Some(Event::ChildExited(Ok(())))));
        assert!(matches!(soon(), Some(Event::Resize(last)) if last == size(500)));
        assert!(soon().is_none());
    }

    #[test]
    fn waiting_ends_with_an_event_or_the_deadline() {
        let mailbox = Mailbox::default();
        let started = Instant::now();
        let limit = Duration::from_millis(30);
        assert!(mailbox.wait(Some(started + limit)).is_none());
        assert!(started.elapsed() >= limit);
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| mailbox.wait(None));
            mailbox.post(Event::Shutdown);
            assert!(matches!(waiter.join().unwrap(), Some(Event::Shutdown)));
        });
    }
}
