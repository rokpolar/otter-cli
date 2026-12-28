//! 전송로 하나를 PTY에 잇는 세션.
//!
//! 스레드 구성은 전송로 읽기·쓰기, PTY 읽기·쓰기, 자식 대기이고, 상태는 모두 [`run`]을 호출한
//! 스레드가 우편함(`Mailbox`)으로 모아 처리한다. 이 스레드는 전송로를 기다리며 막히지 않으므로, 케이블이나
//! 앱이 멈춰도 종료 신호를 바로 처리한다.

use std::fmt;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use otter_proto::{
    CloseReason, MAX_PAYLOAD_LEN, Packet, Pressure, PushError, Queue, ReadError, ReadyFlags,
    TermSize, Transport, deadline_after, read_packet, write_packet,
};

use crate::mailbox::{Event, Hello, Mailbox};
use crate::os;
use crate::pty::{CommandSpec, InputQueue, KILL_GRACE, Pty};
use crate::shutdown::Shutdown;

/// 보낼 패킷 대기열. 짧게 유지해야 `Ctrl+C` 뒤에 밀린 출력이 오래 이어지지 않는다.
const OUTGOING_QUEUE_LEN: usize = 8;
/// 셸이 읽지 않고 있을 때 쌓아 둘 입력 패킷 수와 바이트.
const INPUT_QUEUE_LEN: usize = 16;
const INPUT_QUEUE_BYTES: usize = 128 * 1024;
const _: () = assert!(INPUT_QUEUE_BYTES >= MAX_PAYLOAD_LEN);
const FLUSH_LIMIT: Duration = Duration::from_secs(1);
/// `CLOSE`를 보낸 뒤 상대가 먼저 닫기를 기다리는 시간.
const LINGER: Duration = Duration::from_millis(500);

const FALLBACK_TERM: &str = "xterm-256color";

/// 이보다 빨리 끝난 로그인 프로그램은 실행에 실패한 것으로 센다.
const FAST_EXIT: Duration = Duration::from_secs(1);
const MAX_FAST_EXITS: u32 = 5;
/// 터미널 전체 초기화(RIS). 이전 사용자의 화면을 다음 로그인 화면에 남기지 않는다.
const RESET_TERMINAL: &[u8] = b"\x1bc";

#[derive(Debug, Clone)]
pub struct SessionConfig {
    pub command: CommandSpec,
    /// 로그아웃하면 `getty`처럼 로그인 화면을 다시 띄운다.
    pub respawn: bool,
    pub flags: ReadyFlags,
    pub hostname: String,
    /// `None`이면 `HELLO`를 무한정 기다린다.
    pub hello_timeout: Option<Duration>,
    pub ping_interval: Duration,
    /// 태블릿이 이 시간 동안 아무것도 보내지 않으면 끊는다.
    pub ping_timeout: Duration,
    /// 프로그램이 이 시간 동안 입력을 전혀 읽지 않으면 넘치는 입력을 버린다. 그래야 뒤따르는
    /// `CLOSE`나 연결 끊김, 생존 신호를 읽을 수 있다.
    pub input_stall_limit: Duration,
}

/// 세션이 끝난 이유.
#[derive(Debug)]
pub enum SessionEnd {
    PeerClosed(CloseReason),
    /// 케이블 분리 등 전송로가 끊김.
    Disconnected(String),
    ShellExited,
    HelloTimeout,
    PingTimeout,
    ProtocolError(String),
    UnsupportedVersion(u16),
    Shutdown,
    Failed(io::Error),
}

impl SessionEnd {
    /// 상대에게 알릴 이유. 이미 끊긴 상대에게는 보내지 않는다.
    fn close_reason(&self) -> Option<CloseReason> {
        match self {
            Self::PeerClosed(_) | Self::Disconnected(_) => None,
            Self::ShellExited => Some(CloseReason::ShellExited),
            Self::HelloTimeout | Self::PingTimeout => Some(CloseReason::Timeout),
            Self::ProtocolError(_) => Some(CloseReason::ProtocolError),
            Self::UnsupportedVersion(_) => Some(CloseReason::UnsupportedVersion),
            Self::Shutdown => Some(CloseReason::ServerShutdown),
            Self::Failed(_) => Some(CloseReason::InternalError),
        }
    }
}

impl fmt::Display for SessionEnd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PeerClosed(reason) => write!(f, "closed by tablet ({reason})"),
            Self::Disconnected(detail) => write!(f, "disconnected ({detail})"),
            Self::ShellExited => f.write_str("shell exited"),
            Self::HelloTimeout => f.write_str("tablet app did not say hello in time"),
            Self::PingTimeout => f.write_str("tablet stopped responding"),
            Self::ProtocolError(detail) => write!(f, "protocol error ({detail})"),
            Self::UnsupportedVersion(version) => {
                write!(f, "tablet speaks unsupported protocol version {version}")
            }
            Self::Shutdown => f.write_str("server is shutting down"),
            Self::Failed(error) => write!(f, "failed: {error}"),
        }
    }
}

impl From<ReadError> for SessionEnd {
    fn from(error: ReadError) -> Self {
        match error {
            ReadError::Closed | ReadError::Io(_) => Self::Disconnected(error.to_string()),
            ReadError::UnsupportedVersion(version) => Self::UnsupportedVersion(version),
            ReadError::InvalidLength(_)
            | ReadError::UnknownType(_)
            | ReadError::MalformedPayload(_) => Self::ProtocolError(error.to_string()),
        }
    }
}

/// 보낼 것.
enum Outgoing {
    Control(Packet),
    /// 몇 번째 로그인의 출력인지 함께 담는다.
    Output {
        login: u32,
        bytes: Vec<u8>,
    },
}

type OutgoingQueue = Queue<Outgoing>;

/// 전송로 읽기 스레드와 공유하는 상태.
struct Inbound {
    last_received: Mutex<Instant>,
    gate: Mutex<InputGate>,
}

/// 받은 입력이 갈 곳.
struct InputGate {
    /// 현재 PTY의 입력 큐. 다시 로그인할 때마다 바뀐다.
    queue: Arc<InputQueue>,
    /// 새 큐를 열려면 받아야 하는 `PONG`의 `seq`.
    barrier: Option<u32>,
}

impl Inbound {
    fn gate(&self) -> MutexGuard<'_, InputGate> {
        self.gate.lock().expect("input lock poisoned")
    }

    fn input(&self) -> Arc<InputQueue> {
        self.gate().queue.clone()
    }

    /// `PONG`이 장벽을 지났으면 새 입력 큐를 연다.
    fn pass_barrier(&self, seq: u32) -> bool {
        let mut gate = self.gate();
        // `seq`는 한 바퀴 돌 수 있다.
        let passed = gate
            .barrier
            .is_some_and(|barrier| seq.wrapping_sub(barrier) <= u32::MAX / 2);
        if passed {
            *gate = InputGate::open();
        }
        passed
    }

    fn touch(&self) {
        *self.last_received.lock().expect("clock lock poisoned") = Instant::now();
    }

    fn is_silent_for(&self, limit: Duration) -> bool {
        // 읽기 스레드가 셸을 기다리는 동안에는 상대의 침묵을 판단할 수 없다. 이 유예는
        // `input_stall_limit` 안에 끝나고, 끝난 뒤에도 밀린 패킷을 읽을 시간을 준다.
        match self.input().pressure() {
            Pressure::Blocked => false,
            Pressure::Clear(since) => {
                let last = *self.last_received.lock().expect("clock lock poisoned");
                last.max(since).elapsed() >= limit
            }
        }
    }
}

impl InputGate {
    fn open() -> Self {
        Self {
            queue: Arc::new(Queue::new(INPUT_QUEUE_LEN, INPUT_QUEUE_BYTES, Vec::len)),
            barrier: None,
        }
    }
}

/// 핸드셰이크부터 종료까지 세션 하나를 처리한다. 반환 시점에는 자식 프로세스도 정리되어 있다.
pub fn run(transport: Transport, config: &SessionConfig, shutdown: &Shutdown) -> SessionEnd {
    let Transport {
        mut reader,
        mut writer,
        shutdown: close_transport,
    } = transport;
    let mailbox = Arc::new(Mailbox::default());
    let outgoing = Arc::new(OutgoingQueue::new(OUTGOING_QUEUE_LEN, usize::MAX, |_| 0));
    let inbound = Arc::new(Inbound {
        last_received: Mutex::new(Instant::now()),
        // READY 직후의 입력이 PTY보다 먼저 도착해도 잃지 않도록 미리 만들어 둔다.
        gate: Mutex::new(InputGate::open()),
    });

    let _subscription = shutdown.subscribe({
        let mailbox = mailbox.clone();
        move || mailbox.post(Event::Shutdown)
    });
    let receiver = os::spawn("receive", {
        let (mailbox, inbound, outgoing) = (mailbox.clone(), inbound.clone(), outgoing.clone());
        let stall_limit = config.input_stall_limit;
        move || {
            let end = receive(&mut reader, &inbound, &outgoing, &mailbox, stall_limit);
            mailbox.post(Event::LinkEnded(end));
        }
    });
    let sender = os::spawn("send", {
        let (mailbox, outgoing) = (mailbox.clone(), outgoing.clone());
        move || {
            mailbox.post(match send(&mut writer, &outgoing) {
                Ok(()) => Event::Flushed,
                Err(error) => Event::LinkEnded(SessionEnd::Disconnected(error.to_string())),
            });
            outgoing.close();
        }
    });
    if let Err(error) = receiver.and(sender) {
        // 먼저 뜬 스레드가 있으면 이것으로 끝난다.
        outgoing.close();
        close_transport();
        return SessionEnd::Failed(error);
    }

    let mut session = Session {
        config,
        mailbox,
        outgoing,
        inbound,
        pty: None,
        login: 0,
        size: TermSize::default(),
        next_ping: Instant::now(),
        ping_seq: 0,
    };
    let end = session.drive();
    session.say_goodbye(&end);
    session.outgoing.close();
    session.inbound.input().close();
    close_transport();
    if let Some(pty) = session.pty.take() {
        pty.terminate(KILL_GRACE);
    }
    end
}

/// 큐가 닫힐 때까지 전송로로 보낸다.
fn send(writer: &mut impl io::Write, outgoing: &OutgoingQueue) -> io::Result<()> {
    let mut current_login = 0;
    while let Some(item) = outgoing.pop() {
        let packet = match item {
            Outgoing::Control(packet) => packet,
            // 이전 로그인의 읽기 스레드가 뒤늦게 넣은 출력. 새 로그인 화면에 섞이면 안 된다.
            Outgoing::Output { login, .. } if login < current_login => continue,
            Outgoing::Output { login, bytes } => {
                current_login = login;
                Packet::Data(bytes)
            }
        };
        write_packet(writer, &packet)?;
    }
    Ok(())
}

/// 전송로에서 패킷을 읽어 나눠 준다. `DATA`는 상태 스레드를 거치지 않고 PTY로 바로 보낸다.
fn receive(
    reader: &mut impl io::Read,
    inbound: &Inbound,
    outgoing: &OutgoingQueue,
    mailbox: &Mailbox,
    stall_limit: Duration,
) -> SessionEnd {
    match read_packet(reader) {
        Ok(Packet::Hello { cols, rows, term }) => {
            inbound.touch();
            mailbox.post(Event::Hello(Hello {
                size: TermSize::new(cols, rows).unwrap_or_default(),
                term,
            }));
        }
        Ok(Packet::Close { reason }) => return SessionEnd::PeerClosed(reason),
        Ok(_) => return SessionEnd::ProtocolError("expected HELLO".into()),
        Err(error) => return error.into(),
    }
    let mut discarding = false;
    loop {
        let packet = match read_packet(reader) {
            Ok(packet) => packet,
            Err(error) => return error.into(),
        };
        inbound.touch();
        match packet {
            Packet::Data(bytes) => {
                let patience = if discarding {
                    Duration::ZERO
                } else {
                    stall_limit
                };
                let result = inbound.input().push_timeout(bytes, patience);
                // 로그아웃 중이라 큐가 닫혔으면 조용히 버려진다. 이전 셸에 치던 입력이 다음 로그인
                // 화면으로 넘어가면 안 된다.
                let full = result == Err(PushError::Full);
                if full && !discarding {
                    os::log(format_args!(
                        "the program is not reading input; discarding the excess"
                    ));
                }
                discarding = full;
            }
            // 레이아웃이 끝나기 전의 화면은 크기를 0으로 보고하기도 한다.
            Packet::Resize { cols, rows } => {
                if let Some(size) = TermSize::new(cols, rows) {
                    mailbox.post(Event::Resize(size));
                }
            }
            Packet::Ping { seq } => {
                let _ = outgoing.push_latest(Outgoing::Control(Packet::Pong { seq }), |old| {
                    matches!(old, Outgoing::Control(Packet::Pong { .. }))
                });
            }
            Packet::Pong { seq } => {
                if inbound.pass_barrier(seq) {
                    mailbox.post(Event::InputSettled);
                }
            }
            Packet::Close { reason } => return SessionEnd::PeerClosed(reason),
            Packet::Hello { .. } | Packet::Ready { .. } => {
                return SessionEnd::ProtocolError("unexpected packet after handshake".into());
            }
        }
    }
}

struct Session<'a> {
    config: &'a SessionConfig,
    mailbox: Arc<Mailbox>,
    outgoing: Arc<OutgoingQueue>,
    inbound: Arc<Inbound>,
    pty: Option<Pty>,
    /// 몇 번째 로그인인지.
    login: u32,
    size: TermSize,
    next_ping: Instant,
    ping_seq: u32,
}

impl Session<'_> {
    fn drive(&mut self) -> SessionEnd {
        let term = match self.handshake() {
            Ok(term) => term,
            Err(end) => return end,
        };
        self.schedule_ping();

        let mut fast_exits = 0;
        loop {
            let started = Instant::now();
            if let Err(error) = self.start_pty(&term) {
                return SessionEnd::Failed(error);
            }
            if let Err(end) = self.relay_until_exit() {
                return end;
            }
            if let Some(pty) = self.pty.take() {
                pty.finish();
            }
            if !self.config.respawn {
                return SessionEnd::ShellExited;
            }
            fast_exits = if started.elapsed() < FAST_EXIT {
                fast_exits + 1
            } else {
                0
            };
            if fast_exits >= MAX_FAST_EXITS {
                return SessionEnd::ShellExited;
            }
            if let Err(end) = self.begin_next_login() {
                return end;
            }
        }
    }

    /// `HELLO`를 기다려 `READY`로 답하고, 자식에게 줄 `TERM`을 돌려준다.
    fn handshake(&mut self) -> Result<String, SessionEnd> {
        let deadline = self.config.hello_timeout.map(deadline_after);
        match self.mailbox.wait(deadline) {
            Some(Event::Hello(hello)) => {
                self.size = hello.size;
                // 실패하면 전송로가 끊긴 것이고, 그 이유는 곧 우편함으로 온다.
                let _ = self.outgoing.try_push(Outgoing::Control(Packet::Ready {
                    flags: self.config.flags,
                    hostname: self.config.hostname.clone(),
                }));
                Ok(usable_term(hello.term))
            }
            Some(Event::LinkEnded(end)) => Err(end),
            Some(Event::Shutdown) => Err(SessionEnd::Shutdown),
            Some(event) => unreachable!("{event:?} before HELLO"),
            None => Err(SessionEnd::HelloTimeout),
        }
    }

    fn start_pty(&mut self, term: &str) -> io::Result<()> {
        let (outgoing, login) = (self.outgoing.clone(), self.login);
        let mailbox = self.mailbox.clone();
        let pty = Pty::spawn(
            &self.config.command,
            term,
            self.size,
            self.inbound.input(),
            move |bytes| outgoing.push(Outgoing::Output { login, bytes }).is_ok(),
            move |result| mailbox.post(Event::ChildExited(result)),
        )?;
        self.pty = Some(pty);
        Ok(())
    }

    /// 자식이 끝날 때까지 중계한다. 세션 자체가 끝나야 하면 그 이유를 오류로 돌려준다.
    fn relay_until_exit(&mut self) -> Result<(), SessionEnd> {
        loop {
            // 이벤트가 끊임없이 와도 생존 확인을 거르지 않도록 시각을 먼저 본다.
            if Instant::now() >= self.next_ping {
                if self.inbound.is_silent_for(self.config.ping_timeout) {
                    return Err(SessionEnd::PingTimeout);
                }
                self.send_ping();
                self.schedule_ping();
            }
            match self.mailbox.wait(Some(self.next_ping)) {
                None => {}
                Some(Event::Resize(size)) => self.resize(size),
                Some(Event::ChildExited(Ok(()))) => return Ok(()),
                Some(Event::ChildExited(Err(error))) => {
                    return Err(SessionEnd::Failed(io::Error::new(
                        error.kind(),
                        format!("lost track of the login process: {error}"),
                    )));
                }
                Some(Event::LinkEnded(end)) => return Err(end),
                Some(Event::Shutdown) => return Err(SessionEnd::Shutdown),
                Some(event @ (Event::Hello(_) | Event::Flushed | Event::InputSettled)) => {
                    unreachable!("{event:?} while relaying")
                }
            }
        }
    }

    /// 화면을 지우고, 태블릿이 그 사실을 확인할 때까지 받은 입력을 모두 버린다.
    ///
    /// 화면을 지우라는 `DATA` 바로 뒤에 `PING`을 보낸다. 패킷은 순서대로 처리되므로, 그 `PONG`보다
    /// 먼저 온 입력은 이전 로그인 화면을 보고 친 것이고 나중에 온 입력은 새 화면을 보고 친 것이다.
    fn begin_next_login(&mut self) -> Result<(), SessionEnd> {
        self.login += 1;
        self.inbound.gate().barrier = Some(self.ping_seq.wrapping_add(1));
        // 큐가 가득 찼어도 기다리지 않는다. 확인이 와야 다음 로그인으로 넘어가므로 하나를 넘지 않는다.
        let reset = Outgoing::Output {
            login: self.login,
            bytes: RESET_TERMINAL.to_vec(),
        };
        let _ = self.outgoing.push_latest(reset, |_| false);
        self.send_ping();

        let deadline = deadline_after(self.config.ping_timeout);
        loop {
            // 우편함은 시각보다 일을 먼저 본다. 크기 변경이 끊임없이 와도 제한 시간은 지킨다.
            if Instant::now() >= deadline {
                return Err(SessionEnd::PingTimeout);
            }
            match self.mailbox.wait(Some(deadline)) {
                Some(Event::InputSettled) => {
                    self.schedule_ping();
                    return Ok(());
                }
                Some(Event::Resize(size)) => self.resize(size),
                Some(Event::LinkEnded(end)) => return Err(end),
                Some(Event::Shutdown) => return Err(SessionEnd::Shutdown),
                Some(event) => unreachable!("{event:?} between logins"),
                None => return Err(SessionEnd::PingTimeout),
            }
        }
    }

    fn send_ping(&mut self) {
        self.ping_seq = self.ping_seq.wrapping_add(1);
        let ping = Outgoing::Control(Packet::Ping { seq: self.ping_seq });
        let _ = self.outgoing.push_latest(ping, |old| {
            matches!(old, Outgoing::Control(Packet::Ping { .. }))
        });
    }

    fn schedule_ping(&mut self) {
        self.next_ping = deadline_after(self.config.ping_interval);
    }

    fn resize(&mut self, size: TermSize) {
        self.size = size;
        if let Some(pty) = &self.pty
            && let Err(error) = pty.resize(size)
        {
            os::log(format_args!("cannot resize terminal: {error}"));
        }
    }

    /// 상대가 아직 듣고 있으면 `CLOSE`를 보내고 전달될 때까지 잠시 기다린다.
    fn say_goodbye(&self, end: &SessionEnd) {
        let Some(reason) = end.close_reason() else {
            return;
        };
        // 셸이 끝났을 때만 마지막 출력을 먼저 보내고, 그 밖에는 종료 통보가 먼저다.
        let keep_pending = matches!(end, SessionEnd::ShellExited);
        let close = Outgoing::Control(Packet::Close { reason });
        if self.outgoing.finish_with(close, keep_pending).is_err() {
            return;
        }
        // 바로 닫으면 TCP에서는 RST가 CLOSE를 앞지를 수 있다. 상대가 닫거나 LINGER가 지나면 끝낸다.
        let mut deadline = deadline_after(FLUSH_LIMIT);
        loop {
            match self.mailbox.wait(Some(deadline)) {
                Some(Event::Flushed) => deadline = deadline_after(LINGER),
                Some(Event::LinkEnded(_)) | None => return,
                Some(_) if Instant::now() >= deadline => return,
                Some(_) => {}
            }
        }
    }
}

/// `TERM`은 terminfo 파일 경로를 만드는 데 쓰이므로 이름에 쓰는 문자만 허용한다.
fn usable_term(term: String) -> String {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+' | '.');
    if term.starts_with(|c: char| c.is_ascii_alphanumeric()) && term.chars().all(allowed) {
        term
    } else {
        FALLBACK_TERM.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suspicious_term_falls_back() {
        for good in ["xterm", "screen.xterm-256color", "tmux-256color"] {
            assert_eq!(usable_term(good.into()), good);
        }
        for bad in ["", "../../tmp/evil", "xterm;id", "x\n", ".hidden", "한글"] {
            assert_eq!(usable_term(bad.into()), FALLBACK_TERM, "{bad:?}");
        }
    }

    /// 막혀 있던 이전 로그인의 읽기 스레드가 화면을 지운 뒤에 출력을 넣어도 전송되지 않는다.
    #[test]
    fn output_of_an_earlier_login_is_dropped() {
        let outgoing = OutgoingQueue::new(8, usize::MAX, |_| 0);
        let output = |login, text: &str| Outgoing::Output {
            login,
            bytes: text.into(),
        };
        outgoing.try_push(output(0, "old ")).ok().unwrap();
        outgoing.try_push(output(1, "reset ")).ok().unwrap();
        outgoing.try_push(output(0, "SECRET ")).ok().unwrap();
        outgoing.try_push(output(1, "login:")).ok().unwrap();
        let close = Packet::Close {
            reason: CloseReason::Normal,
        };
        outgoing
            .finish_with(Outgoing::Control(close.clone()), true)
            .unwrap();
        let mut wire = Vec::new();
        send(&mut wire, &outgoing).unwrap();

        let mut wire = &wire[..];
        for expected in ["old ", "reset ", "login:"] {
            assert_eq!(
                read_packet(&mut wire).unwrap(),
                Packet::Data(expected.into())
            );
        }
        assert_eq!(read_packet(&mut wire).unwrap(), close);
    }

    #[test]
    fn only_a_pong_at_or_after_the_barrier_opens_the_input() {
        let inbound = Inbound {
            last_received: Mutex::new(Instant::now()),
            gate: Mutex::new(InputGate::open()),
        };
        assert!(!inbound.pass_barrier(0));
        inbound.input().close();
        inbound.gate().barrier = Some(1);
        assert!(!inbound.pass_barrier(0) && !inbound.pass_barrier(u32::MAX));
        assert!(!inbound.input().is_accepting());
        assert!(inbound.pass_barrier(2));
        assert!(inbound.input().is_accepting());
        assert!(!inbound.pass_barrier(3));
    }
}
