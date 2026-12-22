use std::fmt;
use std::io::{self, Read, Write};

use crate::{MAX_FRAME_LEN, Packet};

/// 패킷을 읽지 못한 이유.
#[derive(Debug)]
pub enum ReadError {
    /// 프레임 경계에서 상대가 정상적으로 닫음.
    Closed,
    /// 전송로 오류. 프레임 중간에 끊기면 `UnexpectedEof`.
    Io(io::Error),
    /// `length`가 1..=65536을 벗어남.
    InvalidLength(u32),
    UnsupportedVersion(u16),
    UnknownType(u8),
    /// 필드가 모자라거나 남거나 UTF-8이 아님. 값은 패킷 타입.
    MalformedPayload(u8),
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed => f.write_str("connection closed"),
            Self::Io(error) => write!(f, "transport error: {error}"),
            Self::InvalidLength(length) => write!(f, "invalid frame length {length}"),
            Self::UnsupportedVersion(version) => {
                write!(f, "unsupported protocol version {version}")
            }
            Self::UnknownType(kind) => write!(f, "unknown packet type {kind:#04x}"),
            Self::MalformedPayload(kind) => {
                write!(f, "malformed payload in packet type {kind:#04x}")
            }
        }
    }
}

impl std::error::Error for ReadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

/// 규격에 담을 수 없는 값.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodeError {
    /// `term`/`hostname`이 255바이트를 넘음.
    StringTooLong(usize),
    /// `DATA`가 65535바이트를 넘음.
    PayloadTooLong(usize),
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StringTooLong(len) => write!(f, "string of {len} bytes exceeds 255"),
            Self::PayloadTooLong(len) => write!(f, "payload of {len} bytes exceeds 65535"),
        }
    }
}

impl std::error::Error for EncodeError {}

impl From<EncodeError> for io::Error {
    fn from(error: EncodeError) -> Self {
        io::Error::new(io::ErrorKind::InvalidInput, error)
    }
}

/// 패킷 하나를 읽는다. 길이를 먼저 검증하므로 잘못된 길이로 메모리를 할당하지 않는다.
pub fn read_packet(reader: &mut impl Read) -> Result<Packet, ReadError> {
    let mut header = [0; 4];
    // 첫 바이트를 따로 읽어 "프레임 경계에서 닫힘"과 "중간에 끊김"을 구분한다.
    loop {
        match reader.read(&mut header[..1]) {
            Ok(0) => return Err(ReadError::Closed),
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(ReadError::Io(error)),
        }
    }
    reader.read_exact(&mut header[1..]).map_err(ReadError::Io)?;

    let length = u32::from_le_bytes(header);
    if length == 0 || length as usize > MAX_FRAME_LEN {
        return Err(ReadError::InvalidLength(length));
    }

    let mut packet_type = [0];
    reader.read_exact(&mut packet_type).map_err(ReadError::Io)?;
    let mut payload = vec![0; length as usize - 1];
    reader.read_exact(&mut payload).map_err(ReadError::Io)?;
    Packet::decode(packet_type[0], payload)
}

/// 패킷 하나를 `write_all` 한 번으로 쓰고 `flush`한다.
///
/// `flush`는 프레임 끝을 뜻한다. USB 전송로는 이 시점에 짧은 패킷(또는 ZLP)으로 전송을 끝낸다.
pub fn write_packet(writer: &mut impl Write, packet: &Packet) -> io::Result<()> {
    writer.write_all(&packet.encode()?)?;
    writer.flush()
}
