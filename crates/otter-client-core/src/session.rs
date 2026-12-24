use std::fmt;
use std::io;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use otter_proto::{
    CloseReason, DATA_CHUNK_LEN, Packet, PushError, Queue, ReadError, ReadyFlags, TermSize,
    Transport, deadline_after, read_packet, write_packet,
};

use crate::{Key, Modifiers, Screen, Terminal, encode_key, encode_paste};

/// 서버가 받아 가지 않을 때 쌓아 둘 입력의 상한.
const MAX_PENDING_ITEMS: usize = 1024;
const MAX_PENDING_BYTES: usize = 1024 * 1024;
/// 닫을 때 `CLOSE`가 전송되기를 기다리는 시간. 지나면 전송로를 바로 닫는다.
const CLOSE_LIMIT: Duration = Duration::from_secs(1);

#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// 0이 섞여 있으면 80×24, 너무 크면 [`TermSize`]의 상한을 쓴다.
    pub cols: u16,
    pub rows: u16,
    pub term: String,
    pub scrollback: usize,
    /// `READY`를 기다리는 시간. 케이블을 꽂은 뒤 서버의 서비스가 뜨는 시간을 포함한다.
    pub ready_timeout: Duration,
    pub ping_interval: Duration,
    /// 연결된 뒤 서버가 이 시간 동안 아무것도 보내지 않으면 끊는다.
    pub ping_timeout: Duration,
}

impl Default for ClientConfig {
    fn default() -> Self {
        let size = TermSize::default();
        Self {
            cols: size.cols(),
            rows: size.rows(),
            term: "xterm-256color".into(),
            scrollback: 2000,
            ready_timeout: Duration::from_secs(30),
            ping_interval: Duration::from_secs(5),
            ping_timeout: Duration::from_secs(15),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInfo {
    pub hostname: String,
    pub flags: ReadyFlags,
}

/// 세션의 단계. 앞으로만 나아간다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    /// `HELLO`를 보내고 `READY`를 기다림.
    Connecting,
    Ready(ServerInfo),
    /// 끝나기로 했지만 스레드와 전송로를 아직 정리하는 중.
    Closing(CloseCause),
    /// 스레드가 모두 끝나고 전송로도 놓았다. 이제 같은 장치를 다시 열 수 있다.
    Closed(CloseCause),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseCause {
    /// 이쪽에서 [`ClientSession::close`]를 호출함.
    Local,
    Server(CloseReason),
    /// 케이블 분리 등 전송로가 끊김.
    Disconnected(String),
    ProtocolError(String),
    /// `ready_timeout` 안에 `READY`가 오지 않음.
    ReadyTimeout,
    /// 연결된 뒤 서버가 응답하지 않음.
    Timeout,
}

impl CloseCause {
    /// 서버에 알릴 이유. 서버가 먼저 닫았거나 이미 끊겼으면 보내지 않는다.
    fn notice(&self) -> Option<CloseReason> {
        match self {
            Self::Local => Some(CloseReason::Normal),
            Self::ProtocolError(_) => Some(CloseReason::ProtocolError),
            Self::ReadyTimeout | Self::Timeout => Some(CloseReason::Timeout),
            Self::Server(_) | Self::Disconnected(_) => None,
        }
    }
}

impl fmt::Display for CloseCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local => f.write_str("closed"),
            Self::Server(reason) => write!(f, "closed by server ({reason})"),
            Self::Disconnected(detail) => write!(f, "disconnected ({detail})"),
            Self::ProtocolError(detail) => write!(f, "protocol error ({detail})"),
            Self::ReadyTimeout => f.write_str("server did not become ready in time"),
            Self::Timeout => f.write_str("server stopped responding"),
        }
    }
}

/// 입력을 보내지 못한 이유. 어느 경우든 일부만 보내는 일은 없다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendError {
    /// 아직 `READY` 전이라 입력을 받을 셸이 없음.
    NotReady,
    /// 서버가 밀린 입력을 받아 가지 않음. 나중에 다시 시도할 수 있다.
    Full,
    /// 원문이나 보낼 바이트가 한 번에 보낼 수 있는 크기(1 MiB)를 넘음. 다시 시도해도 같다.
    TooLarge,
    /// 닫히는 중이거나 닫힘. 이유는 [`ClientSession::phase`]가 알려 준다.
    Closed,
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotReady => "server is not ready yet",
            Self::Full => "server is not accepting input",
            Self::TooLarge => "input is too large to send at once",
            Self::Closed => "connection is closed",
        })
    }
}

impl std::error::Error for SendError {}

impl From<PushError> for SendError {
    fn from(error: PushError) -> Self {
        match error {
            PushError::Full => Self::Full,
            PushError::Closed => Self::Closed,
        }
    }
}

/// 한순간의 세션 상태. 렌더링하는 동안 세션을 막지 않는 사본이다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// [`ClientSession::wait_update`]에 넘길 값.
    pub generation: u64,
    pub phase: Phase,
    pub screen: Screen,
}

enum Outgoing {
    Packet(Packet),
    /// 쓰기 스레드가 `DATA` 여러 개로 나눠 보낸다. 큰 붙여넣기 도중에도 닫을 수 있다.
    Input(Vec<u8>),
}

impl Outgoing {
    fn weight(&self) -> usize {
        match self {
            Self::Packet(_) => 0,
            Self::Input(bytes) => bytes.len(),
        }
    }
}

struct State {
    phase: Phase,
    terminal: Terminal,
    /// 화면이나 단계가 바뀔 때마다 증가한다.
    generation: u64,
    last_received: Instant,
    /// 쓰기 스레드가 할 일을 마침.
    sender_done: bool,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    outgoing: Queue<Outgoing>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("session lock poisoned")
    }

    fn update<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let mut state = self.lock();
        let result = change(&mut state);
        state.generation += 1;
        self.changed.notify_all();
        result
    }

    fn wait_while(
        &self,
        deadline: Instant,
        waiting: impl Fn(&State) -> bool,
    ) -> MutexGuard<'_, State> {
        let timeout = deadline.saturating_duration_since(Instant::now());
        self.changed
            .wait_timeout_while(self.lock(), timeout, |state| waiting(state))
            .expect("session lock poisoned")
            .0
    }

    /// 어떤 이유로 끝나든 거치는 유일한 길. 실제 정리는 관리 스레드가 한다.
    ///
    /// 처음 알려진 이유만 남긴다. 이후의 오류는 닫는 과정에서 생긴 부산물이다.
    fn begin_close(&self, cause: CloseCause) {
        self.update(|state| {
            if !matches!(state.phase, Phase::Connecting | Phase::Ready(_)) {
                return;
            }
            match cause.notice() {
                // 밀린 입력을 버려 CLOSE가 바로 나가게 한다.
                Some(reason) => {
                    let close = Outgoing::Packet(Packet::Close { reason });
                    let _ = self.outgoing.finish_with(close, false);
                }
                None => self.outgoing.close(),
            }
            state.phase = Phase::Closing(cause);
        });
    }

    /// 최신 값만 의미 있는 제어 패킷을 보낸다. 같은 종류가 밀려 있으면 바꿔 넣는다.
    fn send_latest(&self, packet: Packet) {
        let kind = std::mem::discriminant(&packet);
        // 이미 닫혔으면 보낼 필요가 없다.
        let _ = self.outgoing.push_latest(
            Outgoing::Packet(packet),
            |old| matches!(old, Outgoing::Packet(old) if std::mem::discriminant(old) == kind),
        );
    }
}

/// 서버와의 연결 하나. `wait_*`와 [`join`](Self::join)을 뺀 모든 메서드는 전송로를 기다리지
/// 않으므로 UI 스레드에서 호출할 수 있다.
///
/// 버리면 [`close`](Self::close)와 같이 닫기 시작하고, 정리는 뒤에서 이어진다.
pub struct ClientSession {
    shared: Arc<Shared>,
    supervisor: Option<JoinHandle<()>>,
}

impl ClientSession {
    /// `HELLO`를 보내고 송수신을 시작한다. 결과는 [`wait_ready`](Self::wait_ready)나
    /// [`phase`](Self::phase)로 확인한다.
    pub fn start(transport: Transport, config: ClientConfig) -> Self {
        let Transport {
            mut reader,
            mut writer,
            shutdown,
        } = transport;
        let size = TermSize::new(config.cols, config.rows).unwrap_or_default();
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                phase: Phase::Connecting,
                terminal: Terminal::new(size, config.scrollback),
                generation: 0,
                last_received: Instant::now(),
                sender_done: false,
            }),
            changed: Condvar::new(),
            outgoing: Queue::new(MAX_PENDING_ITEMS, MAX_PENDING_BYTES, Outgoing::weight),
        });
        shared.send_latest(Packet::Hello {
            cols: size.cols(),
            rows: size.rows(),
            term: config.term.clone(),
        });

        let sender = thread::spawn({
            let shared = shared.clone();
            move || {
                if let Err(error) = send_all(&mut writer, &shared.outgoing) {
                    shared.begin_close(CloseCause::Disconnected(error.to_string()));
                }
                shared.update(|state| state.sender_done = true);
            }
        });
        let receiver = thread::spawn({
            let shared = shared.clone();
            move || shared.begin_close(receive(&mut reader, &shared))
        });
        let supervisor = thread::spawn({
            let shared = shared.clone();
            move || {
                keep_alive(&shared, &config);
                // 서버에 알릴 것이 있으면 보낼 시간을 준 뒤, 막혀 있는 읽기·쓰기를 중단시킨다.
                drop(shared.wait_while(deadline_after(CLOSE_LIMIT), |state| !state.sender_done));
                shutdown();
                for worker in [sender, receiver] {
                    let _ = worker.join();
                }
                shared.update(|state| {
                    if let Phase::Closing(cause) = &state.phase {
                        state.phase = Phase::Closed(cause.clone());
                    }
                });
            }
        });
        Self {
            shared,
            supervisor: Some(supervisor),
        }
    }

    /// 개발용 `otter-cli serve --tcp`에 연결한다.
    pub fn connect_tcp(address: impl ToSocketAddrs, config: ClientConfig) -> io::Result<Self> {
        let stream = TcpStream::connect(address)?;
        Ok(Self::start(Transport::tcp(stream)?, config))
    }

    pub fn phase(&self) -> Phase {
        self.shared.lock().phase.clone()
    }

    /// 지금 상태를 복사한다. 잠금은 복사하는 동안만 잡으므로, 받은 뒤에는 천천히 그려도 되고
    /// 그리는 도중에 이 세션의 다른 메서드를 불러도 된다.
    pub fn snapshot(&self) -> Snapshot {
        let state = self.shared.lock();
        Snapshot {
            generation: state.generation,
            phase: state.phase.clone(),
            screen: state.terminal.snapshot(),
        }
    }

    /// 최신 화면에서 위로 `lines`줄 올려 본다. 0이면 최신 화면. 지난 출력이 그보다 적으면 맨 위에서
    /// 멈추고, 실제로 올라간 줄 수를 돌려준다.
    pub fn scroll_to(&self, lines: usize) -> usize {
        self.shared.update(|state| state.terminal.scroll_to(lines))
    }

    pub fn send_key(&self, key: Key, modifiers: Modifiers) -> Result<(), SendError> {
        self.send_input(0, |terminal| {
            encode_key(key, modifiers, terminal.application_cursor())
        })
    }

    /// IME가 확정한 문자열을 그대로 보낸다.
    pub fn send_text(&self, text: &str) -> Result<(), SendError> {
        self.send_input(text.len(), |_| text.into())
    }

    /// 길어도 바로 반환하고, 뒤에서 나누어 보낸다.
    pub fn paste(&self, text: &str) -> Result<(), SendError> {
        self.send_input(text.len(), |terminal| {
            encode_paste(text, terminal.bracketed_paste())
        })
    }

    /// `source_len`은 인코딩하기 전 원문의 바이트 수.
    fn send_input(
        &self,
        source_len: usize,
        encode: impl FnOnce(&Terminal) -> Vec<u8>,
    ) -> Result<(), SendError> {
        let state = self.shared.lock();
        match state.phase {
            Phase::Connecting => return Err(SendError::NotReady),
            Phase::Ready(_) => {}
            Phase::Closing(_) | Phase::Closed(_) => return Err(SendError::Closed),
        }
        // 원문부터 검사해, 거대한 클립보드를 거절하려고 그 사본을 여러 벌 만들지 않는다.
        if source_len > MAX_PENDING_BYTES {
            return Err(SendError::TooLarge);
        }
        // 잠금을 잡은 채 넣는다. 놓은 틈에 서버가 화면을 지우면, 이전 화면을 보고 친 입력이 그 확인
        // 응답(PONG)보다 뒤에 나가 새 로그인 화면으로 들어간다.
        let bytes = encode(&state.terminal);
        match bytes.len() {
            0 => Ok(()),
            len if len > MAX_PENDING_BYTES => Err(SendError::TooLarge),
            _ => Ok(self.shared.outgoing.try_push(Outgoing::Input(bytes))?),
        }
    }

    /// 화면 크기가 바뀌었음을 알린다. 0이 섞인 과도기 값은 무시하고, 연속해서 바뀌면 마지막 크기만
    /// 전달한다. `READY` 전에도 호출할 수 있다.
    pub fn resize(&self, cols: u16, rows: u16) {
        let Some(size) = TermSize::new(cols, rows) else {
            return;
        };
        self.shared.update(|state| {
            state.terminal.resize(size);
            // 화면과 서버가 같은 순서로 바뀌도록 잠금 안에서 넣는다.
            self.shared.send_latest(Packet::Resize {
                cols: size.cols(),
                rows: size.rows(),
            });
        });
    }

    /// 닫기 시작하고 바로 반환한다. 밀린 입력은 버리고 `CLOSE`를 보내며, 서버는 셸을 정리한다.
    /// 여러 번 불러도 된다. 끝났는지는 [`wait_closed`](Self::wait_closed)로 확인한다.
    pub fn close(&self) {
        self.shared.begin_close(CloseCause::Local);
    }

    /// 닫고 모든 스레드가 끝날 때까지 기다린다.
    ///
    /// 전송로가 `shutdown`으로도 풀리지 않으면 **무한정** 기다리므로 UI 스레드에서 부르면 안 된다.
    /// 시간을 제한하려면 [`wait_closed`](Self::wait_closed)를 쓴다.
    pub fn join(mut self) -> CloseCause {
        self.close();
        if let Some(supervisor) = self.supervisor.take() {
            let _ = supervisor.join();
        }
        match self.phase() {
            Phase::Closing(cause) | Phase::Closed(cause) => cause,
            Phase::Connecting | Phase::Ready(_) => unreachable!("close was requested"),
        }
    }

    /// 화면이나 단계가 `seen` 이후로 바뀔 때까지 기다리고 최신 세대를 돌려준다.
    /// 렌더링 스레드의 주 루프에서 사용한다.
    pub fn wait_update(&self, seen: u64, timeout: Duration) -> u64 {
        self.wait_while(timeout, |state| state.generation == seen)
            .generation
    }

    /// 핸드셰이크가 끝나기를 기다린다. 시간이 지나면 `None`.
    pub fn wait_ready(&self, timeout: Duration) -> Option<Result<ServerInfo, CloseCause>> {
        let state = self.wait_while(timeout, |state| state.phase == Phase::Connecting);
        match &state.phase {
            Phase::Connecting => None,
            Phase::Ready(info) => Some(Ok(info.clone())),
            Phase::Closing(cause) | Phase::Closed(cause) => Some(Err(cause.clone())),
        }
    }

    /// 연결이 끝나고 정리까지 마치기를 기다린다. 시간이 지나면 `None`. 스스로 닫지는 않는다.
    pub fn wait_closed(&self, timeout: Duration) -> Option<CloseCause> {
        let state = self.wait_while(timeout, |state| !matches!(state.phase, Phase::Closed(_)));
        match &state.phase {
            Phase::Closed(cause) => Some(cause.clone()),
            _ => None,
        }
    }

    fn wait_while(
        &self,
        timeout: Duration,
        waiting: impl Fn(&State) -> bool,
    ) -> MutexGuard<'_, State> {
        self.shared.wait_while(deadline_after(timeout), waiting)
    }
}

impl Drop for ClientSession {
    fn drop(&mut self) {
        self.close();
    }
}

fn send_all(writer: &mut impl io::Write, outgoing: &Queue<Outgoing>) -> io::Result<()> {
    while let Some(item) = outgoing.pop() {
        match item {
            Outgoing::Packet(packet) => write_packet(writer, &packet)?,
            Outgoing::Input(bytes) => {
                for chunk in bytes.chunks(DATA_CHUNK_LEN) {
                    // 닫는 중이면 나머지를 버리고 CLOSE로 넘어간다.
                    if !outgoing.is_accepting() {
                        break;
                    }
                    write_packet(writer, &Packet::Data(chunk.to_vec()))?;
                }
            }
        }
    }
    Ok(())
}

fn receive(reader: &mut impl io::Read, shared: &Shared) -> CloseCause {
    let unexpected = || CloseCause::ProtocolError("unexpected packet from server".into());
    loop {
        let packet = match read_packet(reader) {
            Ok(packet) => packet,
            Err(error @ (ReadError::Closed | ReadError::Io(_))) => {
                return CloseCause::Disconnected(error.to_string());
            }
            Err(error) => return CloseCause::ProtocolError(error.to_string()),
        };
        let phase = {
            let mut state = shared.lock();
            state.last_received = Instant::now();
            state.phase.clone()
        };
        match (phase, packet) {
            (_, Packet::Close { reason }) => return CloseCause::Server(reason),
            // CLOSE가 나가는 동안 온 것은 버린다. 읽기를 멈추면 상대의 쓰기가 막힐 수 있다.
            (Phase::Closing(_) | Phase::Closed(_), _) => {}
            (Phase::Connecting, Packet::Ready { flags, hostname }) => shared.update(|state| {
                if state.phase == Phase::Connecting {
                    state.phase = Phase::Ready(ServerInfo { hostname, flags });
                }
            }),
            (Phase::Ready(_), Packet::Data(bytes)) => {
                let reply = shared.update(|state| state.terminal.process(&bytes));
                if !reply.is_empty() {
                    // 입력이 밀려 자리가 없으면 질의에 답하지 않는다. 프로그램은 답이 없어도 진행한다.
                    let _ = shared.outgoing.try_push(Outgoing::Input(reply));
                }
            }
            (_, Packet::Ping { seq }) => shared.send_latest(Packet::Pong { seq }),
            (_, Packet::Pong { .. }) => {}
            (Phase::Connecting, Packet::Data(_))
            | (Phase::Ready(_), Packet::Ready { .. })
            | (_, Packet::Hello { .. } | Packet::Resize { .. }) => return unexpected(),
        }
    }
}

/// 세션이 끝나기로 할 때까지 시간 제한을 지킨다.
///
/// 케이블은 꽂혀 있지만 서버 프로세스가 사라진 경우까지 알아채기 위해 이쪽에서도 확인한다.
fn keep_alive(shared: &Shared, config: &ClientConfig) {
    let ready_deadline = deadline_after(config.ready_timeout);
    let state = shared.wait_while(ready_deadline, |state| state.phase == Phase::Connecting);
    let is_late = state.phase == Phase::Connecting;
    drop(state);
    if is_late {
        shared.begin_close(CloseCause::ReadyTimeout);
        return;
    }
    let mut seq = 0u32;
    loop {
        let next_ping = deadline_after(config.ping_interval);
        let state = shared.wait_while(next_ping, |state| matches!(state.phase, Phase::Ready(_)));
        if !matches!(state.phase, Phase::Ready(_)) {
            return;
        }
        let is_silent = state.last_received.elapsed() >= config.ping_timeout;
        drop(state);
        if is_silent {
            shared.begin_close(CloseCause::Timeout);
            return;
        }
        seq = seq.wrapping_add(1);
        shared.send_latest(Packet::Ping { seq });
    }
}
