use std::fmt;

use crate::wire::{EncodeError, ReadError};
use crate::{MAX_PAYLOAD_LEN, PROTOCOL_VERSION};

const TYPE_HELLO: u8 = 0x01;
const TYPE_READY: u8 = 0x02;
const TYPE_DATA: u8 = 0x03;
const TYPE_RESIZE: u8 = 0x04;
const TYPE_PING: u8 = 0x05;
const TYPE_PONG: u8 = 0x06;
const TYPE_CLOSE: u8 = 0x07;

/// 프로토콜 v1의 패킷 7종.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Packet {
    /// 태블릿 → 서버. 연결 후 첫 패킷.
    Hello { cols: u16, rows: u16, term: String },
    /// 서버 → 태블릿. `HELLO` 수락.
    Ready { flags: ReadyFlags, hostname: String },
    /// 양방향 원시 TTY 바이트.
    Data(Vec<u8>),
    /// 태블릿 → 서버. 화면 크기 변경.
    Resize { cols: u16, rows: u16 },
    /// 양방향 생존 확인.
    Ping { seq: u32 },
    /// `PING`과 같은 `seq`로 응답.
    Pong { seq: u32 },
    /// 양방향 종료 통보. 받은 쪽은 전송로를 닫는다.
    Close { reason: CloseReason },
}

/// `READY.flags`. 정의되지 않은 비트는 무시한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReadyFlags(pub u8);

impl ReadyFlags {
    /// 로그인 인증 없이 셸이 바로 열린 개발용 세션(`--shell`).
    pub const UNAUTHENTICATED_SHELL: ReadyFlags = ReadyFlags(0x01);
    /// 관리자가 `--login-cmd`로 지정한 프로그램. 인증하는지는 서버가 알 수 없다.
    pub const CUSTOM_LOGIN: ReadyFlags = ReadyFlags(0x02);

    pub fn contains(self, other: ReadyFlags) -> bool {
        self.0 & other.0 == other.0
    }
}

/// `CLOSE.reason`. 모르는 값도 `Other`로 보존한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseReason {
    /// 사용자가 연결을 끊음.
    Normal,
    /// 셸(또는 로그인 프로그램)이 종료됨.
    ShellExited,
    ProtocolError,
    UnsupportedVersion,
    /// `HELLO` 또는 생존 확인 시간 초과.
    Timeout,
    /// 서버 프로세스가 종료 신호를 받음.
    ServerShutdown,
    InternalError,
    Other(u8),
}

impl From<u8> for CloseReason {
    fn from(value: u8) -> Self {
        match value {
            0 => Self::Normal,
            1 => Self::ShellExited,
            2 => Self::ProtocolError,
            3 => Self::UnsupportedVersion,
            4 => Self::Timeout,
            5 => Self::ServerShutdown,
            6 => Self::InternalError,
            other => Self::Other(other),
        }
    }
}

impl From<CloseReason> for u8 {
    fn from(value: CloseReason) -> Self {
        match value {
            CloseReason::Normal => 0,
            CloseReason::ShellExited => 1,
            CloseReason::ProtocolError => 2,
            CloseReason::UnsupportedVersion => 3,
            CloseReason::Timeout => 4,
            CloseReason::ServerShutdown => 5,
            CloseReason::InternalError => 6,
            CloseReason::Other(other) => other,
        }
    }
}

impl fmt::Display for CloseReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Normal => f.write_str("normal"),
            Self::ShellExited => f.write_str("shell exited"),
            Self::ProtocolError => f.write_str("protocol error"),
            Self::UnsupportedVersion => f.write_str("unsupported version"),
            Self::Timeout => f.write_str("timeout"),
            Self::ServerShutdown => f.write_str("server shutdown"),
            Self::InternalError => f.write_str("internal error"),
            Self::Other(code) => write!(f, "reason {code}"),
        }
    }
}

impl Packet {
    fn type_byte(&self) -> u8 {
        match self {
            Self::Hello { .. } => TYPE_HELLO,
            Self::Ready { .. } => TYPE_READY,
            Self::Data(_) => TYPE_DATA,
            Self::Resize { .. } => TYPE_RESIZE,
            Self::Ping { .. } => TYPE_PING,
            Self::Pong { .. } => TYPE_PONG,
            Self::Close { .. } => TYPE_CLOSE,
        }
    }

    /// 길이 필드를 포함한 프레임 전체를 만든다.
    pub fn encode(&self) -> Result<Vec<u8>, EncodeError> {
        let mut frame = vec![0, 0, 0, 0, self.type_byte()];
        match self {
            Self::Hello { cols, rows, term } => {
                frame.extend(PROTOCOL_VERSION.to_le_bytes());
                frame.extend(cols.to_le_bytes());
                frame.extend(rows.to_le_bytes());
                push_short_string(&mut frame, term)?;
            }
            Self::Ready { flags, hostname } => {
                frame.extend(PROTOCOL_VERSION.to_le_bytes());
                frame.push(flags.0);
                push_short_string(&mut frame, hostname)?;
            }
            Self::Data(bytes) => {
                if bytes.len() > MAX_PAYLOAD_LEN {
                    return Err(EncodeError::PayloadTooLong(bytes.len()));
                }
                frame.extend_from_slice(bytes);
            }
            Self::Resize { cols, rows } => {
                frame.extend(cols.to_le_bytes());
                frame.extend(rows.to_le_bytes());
            }
            Self::Ping { seq } | Self::Pong { seq } => frame.extend(seq.to_le_bytes()),
            Self::Close { reason } => frame.push((*reason).into()),
        }
        let length = (frame.len() - 4) as u32;
        frame[..4].copy_from_slice(&length.to_le_bytes());
        Ok(frame)
    }

    /// 길이 필드를 뺀 나머지(`type` + `payload`)를 해석한다.
    pub(crate) fn decode(packet_type: u8, payload: Vec<u8>) -> Result<Self, ReadError> {
        if packet_type == TYPE_DATA {
            return Ok(Self::Data(payload));
        }
        let mut fields = Fields {
            packet_type,
            rest: &payload,
        };
        let packet = match packet_type {
            TYPE_HELLO => {
                fields.version()?;
                Self::Hello {
                    cols: fields.u16()?,
                    rows: fields.u16()?,
                    term: fields.short_string()?,
                }
            }
            TYPE_READY => {
                fields.version()?;
                Self::Ready {
                    flags: ReadyFlags(fields.u8()?),
                    hostname: fields.short_string()?,
                }
            }
            TYPE_RESIZE => Self::Resize {
                cols: fields.u16()?,
                rows: fields.u16()?,
            },
            TYPE_PING => Self::Ping { seq: fields.u32()? },
            TYPE_PONG => Self::Pong { seq: fields.u32()? },
            TYPE_CLOSE => Self::Close {
                reason: fields.u8()?.into(),
            },
            other => return Err(ReadError::UnknownType(other)),
        };
        fields.finish()?;
        Ok(packet)
    }
}

fn push_short_string(frame: &mut Vec<u8>, text: &str) -> Result<(), EncodeError> {
    let len = u8::try_from(text.len()).map_err(|_| EncodeError::StringTooLong(text.len()))?;
    frame.push(len);
    frame.extend_from_slice(text.as_bytes());
    Ok(())
}

/// 페이로드를 앞에서부터 잘라 읽는 커서.
struct Fields<'a> {
    packet_type: u8,
    rest: &'a [u8],
}

impl<'a> Fields<'a> {
    fn malformed(&self) -> ReadError {
        ReadError::MalformedPayload(self.packet_type)
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], ReadError> {
        let (head, rest) = self
            .rest
            .split_at_checked(len)
            .ok_or_else(|| self.malformed())?;
        self.rest = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], ReadError> {
        let mut out = [0; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    fn u8(&mut self) -> Result<u8, ReadError> {
        Ok(self.array::<1>()?[0])
    }

    fn u16(&mut self) -> Result<u16, ReadError> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    fn u32(&mut self) -> Result<u32, ReadError> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    /// 버전을 가장 먼저 확인해, 이후 필드 구성이 바뀐 미래 버전도 "미지원 버전"으로 구분한다.
    fn version(&mut self) -> Result<(), ReadError> {
        match self.u16()? {
            PROTOCOL_VERSION => Ok(()),
            other => Err(ReadError::UnsupportedVersion(other)),
        }
    }

    fn short_string(&mut self) -> Result<String, ReadError> {
        let len = self.u8()?;
        let bytes = self.take(len.into())?;
        String::from_utf8(bytes.to_vec()).map_err(|_| self.malformed())
    }

    fn finish(self) -> Result<(), ReadError> {
        if self.rest.is_empty() {
            Ok(())
        } else {
            Err(self.malformed())
        }
    }
}
