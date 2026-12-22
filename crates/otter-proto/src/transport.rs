use std::io::{self, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};

use crate::USB_TRANSFER_LEN;

/// 읽기·쓰기 스레드로 나눌 수 있는 양방향 바이트 전송로(USB Bulk, TCP, 안드로이드 액세서리 fd).
pub struct Transport {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    /// 막혀 있는 읽기·쓰기를 중단시킨다. 다른 스레드에서 호출되며, 호출된 뒤에는 `reader`와
    /// `writer`가 유한한 시간 안에 오류로 반환되어야 한다.
    pub shutdown: Box<dyn FnOnce() + Send>,
}

impl Transport {
    pub fn new(
        reader: impl Read + Send + 'static,
        writer: impl Write + Send + 'static,
        shutdown: impl FnOnce() + Send + 'static,
    ) -> Self {
        Self {
            // 액세서리 드라이버는 읽기 버퍼가 USB 전송보다 작으면 나머지를 버린다.
            reader: Box::new(BufReader::with_capacity(USB_TRANSFER_LEN, reader)),
            writer: Box::new(writer),
            shutdown: Box::new(shutdown),
        }
    }

    pub fn tcp(stream: TcpStream) -> io::Result<Self> {
        stream.set_nodelay(true)?;
        let reader = stream.try_clone()?;
        let writer = stream.try_clone()?;
        Ok(Self::new(reader, writer, move || {
            // 상대가 먼저 닫았으면 실패하지만 이미 목적은 달성된 상태다.
            let _ = stream.shutdown(Shutdown::Both);
        }))
    }
}
