use std::collections::VecDeque;
use std::fmt;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::deadline_after;

/// 어느 쪽에서든 닫을 수 있는 유계 큐. 항목 수와 누적 바이트를 함께 제한한다.
///
/// `std::sync::mpsc`는 막힌 `send`를 다른 스레드가 깨울 수 없다. 케이블이 뽑히면 막혀 있는
/// 스레드까지 즉시 풀어야 하므로 직접 구현한다.
pub struct Queue<T> {
    state: Mutex<State<T>>,
    changed: Condvar,
    max_items: usize,
    max_bytes: usize,
    weigh: fn(&T) -> usize,
}

struct State<T> {
    items: VecDeque<T>,
    bytes: usize,
    accepting: bool,
    blocked_pushers: usize,
    clear_since: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushError {
    /// 자리가 없음.
    Full,
    /// 큐가 닫힘.
    Closed,
}

impl fmt::Display for PushError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Full => "queue is full",
            Self::Closed => "queue is closed",
        })
    }
}

impl std::error::Error for PushError {}

/// 넣는 쪽이 자리를 기다리고 있는지.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pressure {
    Blocked,
    /// 값은 마지막으로 막힘이 풀린(없으면 큐를 만든) 시각.
    Clear(Instant),
}

impl<T> Queue<T> {
    /// `weigh`는 항목의 바이트 수를 돌려준다.
    pub fn new(max_items: usize, max_bytes: usize, weigh: fn(&T) -> usize) -> Self {
        Self {
            state: Mutex::new(State {
                items: VecDeque::new(),
                bytes: 0,
                accepting: true,
                blocked_pushers: 0,
                clear_since: Instant::now(),
            }),
            changed: Condvar::new(),
            max_items,
            max_bytes,
            weigh,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().expect("queue lock poisoned")
    }

    fn has_room(&self, state: &State<T>, weight: usize) -> bool {
        state.items.len() < self.max_items && weight <= self.max_bytes.saturating_sub(state.bytes)
    }

    fn append(&self, state: &mut State<T>, item: T) {
        state.bytes += (self.weigh)(&item);
        state.items.push_back(item);
        self.changed.notify_all();
    }

    /// 자리가 날 때까지 기다려 넣는다. 닫히거나, 비어 있어도 들어갈 수 없는 크기일 때만 실패한다.
    pub fn push(&self, item: T) -> Result<(), PushError> {
        self.push_until(item, None)
    }

    /// 제한 시간 안에 자리가 나지 않으면 버리고 [`PushError::Full`].
    pub fn push_timeout(&self, item: T, timeout: Duration) -> Result<(), PushError> {
        self.push_until(item, Some(deadline_after(timeout)))
    }

    /// 기다리지 않는다.
    pub fn try_push(&self, item: T) -> Result<(), PushError> {
        self.push_timeout(item, Duration::ZERO)
    }

    fn push_until(&self, item: T, deadline: Option<Instant>) -> Result<(), PushError> {
        let weight = (self.weigh)(&item);
        let mut state = self.lock();
        let mut blocked = false;
        let result = loop {
            if !state.accepting {
                break Err(PushError::Closed);
            }
            if self.has_room(&state, weight) {
                break Ok(());
            }
            let wait = deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
            // 상한보다 큰 항목은 기다려도 자리가 나지 않는다.
            if weight > self.max_bytes || wait == Some(Duration::ZERO) {
                break Err(PushError::Full);
            }
            if !blocked {
                blocked = true;
                state.blocked_pushers += 1;
            }
            state = match wait {
                None => self.changed.wait(state).expect("queue lock poisoned"),
                Some(wait) => {
                    self.changed
                        .wait_timeout(state, wait)
                        .expect("queue lock poisoned")
                        .0
                }
            };
        };
        if blocked {
            state.blocked_pushers -= 1;
            state.clear_since = Instant::now();
        }
        if result.is_ok() {
            self.append(&mut state, item);
        }
        result
    }

    /// 같은 종류의 대기 항목을 지우고 맨 뒤에 넣는다. 자리가 없어도 들어간다.
    ///
    /// 최신 값만 의미 있는 제어 패킷용이다. 종류마다 하나씩만 남으므로 상한이 유지된다. 지울 항목이
    /// 없는 조건을 넘길 때는 호출하는 쪽이 개수를 제한해야 한다.
    pub fn push_latest(&self, item: T, same_kind: impl Fn(&T) -> bool) -> Result<(), PushError> {
        let mut state = self.lock();
        if !state.accepting {
            return Err(PushError::Closed);
        }
        state.items.retain(|old| !same_kind(old));
        state.bytes = state.items.iter().map(self.weigh).sum();
        self.append(&mut state, item);
        Ok(())
    }

    /// 마지막 항목을 넣고 더 받지 않는다. 자리가 없어도 들어간다.
    ///
    /// `keep_pending`이 거짓이면 밀린 항목을 버려 `last`가 바로 나가게 한다.
    pub fn finish_with(&self, last: T, keep_pending: bool) -> Result<(), PushError> {
        let mut state = self.lock();
        if !state.accepting {
            return Err(PushError::Closed);
        }
        state.accepting = false;
        if !keep_pending {
            state.items.clear();
            state.bytes = 0;
        }
        self.append(&mut state, last);
        Ok(())
    }

    /// 다음 항목을 기다린다. 닫혔고 남은 항목도 없으면 `None`.
    pub fn pop(&self) -> Option<T> {
        let mut state = self
            .changed
            .wait_while(self.lock(), |state| {
                state.accepting && state.items.is_empty()
            })
            .expect("queue lock poisoned");
        let item = state.items.pop_front()?;
        state.bytes -= (self.weigh)(&item);
        self.changed.notify_all();
        Some(item)
    }

    /// 더 받지 않고 남은 항목도 버린다. 막혀 있는 스레드는 모두 풀린다.
    pub fn close(&self) {
        let mut state = self.lock();
        state.accepting = false;
        state.items.clear();
        state.bytes = 0;
        self.changed.notify_all();
    }

    pub fn is_accepting(&self) -> bool {
        self.lock().accepting
    }

    pub fn pressure(&self) -> Pressure {
        let state = self.lock();
        if state.blocked_pushers > 0 {
            Pressure::Blocked
        } else {
            Pressure::Clear(state.clear_since)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    fn queue(max_items: usize) -> Queue<u8> {
        Queue::new(max_items, usize::MAX, |_| 1)
    }

    fn drain<T>(queue: &Queue<T>) -> Vec<T> {
        std::iter::from_fn(|| queue.pop()).collect()
    }

    /// 다른 스레드가 정말로 막힌 뒤에 다음 단계로 넘어가게 한다.
    fn wait_until_blocked<T>(queue: &Queue<T>) {
        while matches!(queue.pressure(), Pressure::Clear(_)) {
            thread::yield_now();
        }
    }

    #[test]
    fn items_and_bytes_are_both_limited() {
        let queue = Queue::<Vec<u8>>::new(3, 10, Vec::len);
        assert_eq!(queue.try_push(vec![0; 11]), Err(PushError::Full));
        assert_eq!(queue.try_push(vec![0; 6]), Ok(()));
        assert_eq!(queue.try_push(vec![0; 5]), Err(PushError::Full));
        assert_eq!(queue.try_push(vec![0; 4]), Ok(()));
        assert_eq!(queue.try_push(vec![]), Ok(()));
        assert_eq!(queue.try_push(vec![]), Err(PushError::Full));
        queue.pop();
        assert_eq!(queue.try_push(vec![0; 6]), Ok(()));
    }

    #[test]
    fn latest_value_replaces_its_kind_even_when_full() {
        let queue = queue(2);
        queue.try_push(1).unwrap();
        queue.try_push(10).unwrap();
        for value in 11..=99 {
            queue.push_latest(value, |old| *old >= 10).unwrap();
        }
        queue.finish_with(0, true).unwrap();
        assert_eq!(drain(&queue), [1, 99, 0]);
    }

    #[test]
    fn last_item_can_overtake_or_follow_pending_items() {
        for (keep_pending, expected) in [(true, vec![1, 2, 9]), (false, vec![9])] {
            let queue = queue(2);
            queue.try_push(1).unwrap();
            queue.try_push(2).unwrap();
            queue.finish_with(9, keep_pending).unwrap();
            assert_eq!(queue.try_push(3), Err(PushError::Closed));
            assert_eq!(queue.finish_with(8, true), Err(PushError::Closed));
            assert_eq!(drain(&queue), expected);
        }
    }

    #[test]
    fn close_releases_blocked_threads_and_drops_items() {
        let full = queue(1);
        full.push(1).unwrap();
        thread::scope(|scope| {
            let pusher = scope.spawn(|| full.push(2));
            wait_until_blocked(&full);
            full.close();
            assert_eq!(pusher.join().unwrap(), Err(PushError::Closed));
        });
        assert_eq!(full.pop(), None);

        let empty = queue(1);
        thread::scope(|scope| {
            let popper = scope.spawn(|| empty.pop());
            thread::sleep(Duration::from_millis(20));
            empty.close();
            assert_eq!(popper.join().unwrap(), None);
        });
    }

    /// 기다리면 큐가 닫힐 때까지 영원히 막힌다.
    #[test]
    fn an_item_that_can_never_fit_is_refused_at_once() {
        let queue = Queue::<Vec<u8>>::new(3, 10, Vec::len);
        assert_eq!(queue.push(vec![0; 11]), Err(PushError::Full));
        assert_eq!(
            queue.push_timeout(vec![0; 11], Duration::MAX),
            Err(PushError::Full)
        );
        assert_eq!(queue.push(vec![0; 10]), Ok(()));
    }

    /// 여러 스레드가 막힌 채 경쟁해도 항목을 잃거나 상한을 넘지 않고, 압력 표시도 제자리로 돌아온다.
    #[test]
    fn contended_pushes_keep_the_limits_and_lose_nothing() {
        let queue = Queue::<Vec<u8>>::new(3, 10, Vec::len);
        let popped = thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for len in 0..500 {
                        queue.push(vec![0; len % 11]).unwrap();
                    }
                });
            }
            (0..2000)
                .map(|_| {
                    let state = queue.lock();
                    assert!(state.items.len() <= 3 && state.bytes <= 10);
                    drop(state);
                    queue.pop().unwrap().len()
                })
                .sum::<usize>()
        });
        assert_eq!(popped, 4 * (0..500).map(|len| len % 11).sum::<usize>());
        assert!(matches!(queue.pressure(), Pressure::Clear(_)));
        assert_eq!(queue.lock().bytes, 0);
    }

    #[test]
    fn timed_push_gives_up() {
        let queue = queue(1);
        queue.push(1).unwrap();
        assert_eq!(
            queue.push_timeout(2, Duration::from_millis(10)),
            Err(PushError::Full)
        );
        assert!(matches!(queue.pressure(), Pressure::Clear(_)));
    }
}
