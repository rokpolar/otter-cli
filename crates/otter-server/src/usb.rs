//! `nusb`(순수 Rust, `libusb` 불필요)로 실제 장치를 다룬다.

use std::fmt;
use std::io::{self, Read, Write};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use nusb::descriptors::{ConfigurationDescriptor, InterfaceDescriptor, TransferType};
use nusb::io::{EndpointRead, EndpointWrite};
use nusb::transfer::{
    Bulk, ControlIn, ControlOut, ControlType, Direction, In, Out, Recipient, TransferError,
};
use nusb::{Device, DeviceInfo, MaybeFuture};
use otter_proto::{Transport, USB_TRANSFER_LEN, deadline_after};

use crate::aoa::{
    self, ControlError, ControlPipe, DeviceSummary, EndpointError, InterfaceSummary, SkipReason,
    SwitchError, SwitchOutcome, Verdict,
};
use crate::marker::PortMarker;

/// `probe` 전체의 제한 시간. udev가 끝나기를 기다리므로 짧아야 한다.
const PROBE_LIMIT: Duration = Duration::from_millis(2500);
/// udev가 규칙을 실행하는 시점에는 커널이 아직 인터페이스를 구성하는 중일 수 있다.
const PROBE_READY_LIMIT: Duration = Duration::from_secs(1);
/// 제어 요청 하나의 제한 시간. `PROBE_LIMIT`가 먼저 끝나면 그만큼 줄어든다.
const CONTROL_TIMEOUT: Duration = Duration::from_millis(500);
const GET_PROTOCOL_ATTEMPTS: u32 = 3;

const SERVE_READY_LIMIT: Duration = Duration::from_secs(5);
const RETRY_INTERVAL: Duration = Duration::from_millis(50);
/// 막힌 전송이 취소 요청을 확인하는 주기.
const CANCEL_POLL: Duration = Duration::from_millis(500);
/// 보낸 데이터를 태블릿이 이만큼 받아 가지 않으면 끊긴 것으로 본다. 앱의 응답 여부를 보는
/// `--ping-timeout`과는 별개이다.
const WRITE_STALL_LIMIT: Duration = Duration::from_secs(30);

/// 커널의 `BUSNUM`/`DEVNUM`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsbAddress {
    pub bus: u8,
    pub dev: u8,
}

impl fmt::Display for UsbAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:03}-{:03}", self.bus, self.dev)
    }
}

/// systemd 인스턴스 이름(`001-005`)을 해석한다.
impl FromStr for UsbAddress {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let parse = |part: &str| part.parse::<u8>().ok();
        text.split_once('-')
            .and_then(|(bus, dev)| {
                Some(Self {
                    bus: parse(bus)?,
                    dev: parse(dev)?,
                })
            })
            .ok_or_else(|| format!("expected <bus>-<dev> such as 001-005, got {text:?}"))
    }
}

#[derive(Debug)]
pub enum ProbeOutcome {
    Started {
        protocol: u16,
    },
    AlreadyAccessory,
    Skipped(SkipReason),
    Unsupported,
    /// AOA로 볼 수 없는 응답.
    UnexpectedReply(Vec<u8>),
}

/// 장치가 안드로이드면 AOA 모드로 전환을 요청한다. 전환된 장치는 새 주소로 다시 나타난다.
///
/// `marker`가 있으면 전환 요청 직전에 만들고, 장치가 요청을 거절하면 지운다.
pub fn probe(address: UsbAddress, marker: Option<&PortMarker>) -> io::Result<ProbeOutcome> {
    let deadline = deadline_after(PROBE_LIMIT);
    let device = retry(PROBE_READY_LIMIT, || {
        open(address).map(|(_, device)| device)
    })?;
    match aoa::classify(&summarize(&device)) {
        Verdict::AlreadyAccessory => return Ok(ProbeOutcome::AlreadyAccessory),
        Verdict::Skip(reason) => return Ok(ProbeOutcome::Skipped(reason)),
        Verdict::Candidate => {}
    }
    Ok(
        match switch_with_marker(&mut NusbControl { device, deadline }, marker)? {
            SwitchOutcome::Started { protocol } => ProbeOutcome::Started { protocol },
            SwitchOutcome::Unsupported => ProbeOutcome::Unsupported,
            SwitchOutcome::UnexpectedReply(reply) => ProbeOutcome::UnexpectedReply(reply),
        },
    )
}

fn switch_with_marker<P: ControlPipe>(
    pipe: &mut P,
    marker: Option<&PortMarker>,
) -> io::Result<SwitchOutcome> {
    let write = || marker.map_or(Ok(()), PortMarker::write);
    aoa::switch_to_accessory_with_hook(pipe, write).map_err(|error| {
        let mut message = error.to_string();
        // 남겨 두면 나중에 다른 프로그램이 이 포트에서 전환한 장치를 우리 것으로 오인한다.
        if let (SwitchError::Start(_), Some(marker)) = (&error, marker)
            && let Err(error) = marker.clear()
        {
            message.push_str(&format!("; could not remove the port marker: {error}"));
        }
        io::Error::other(message)
    })
}

/// 액세서리 모드 장치의 Bulk 엔드포인트를 연다.
pub fn open_accessory(address: UsbAddress) -> io::Result<Transport> {
    retry(SERVE_READY_LIMIT, || {
        let (info, device) = open(address)?;
        if !aoa::is_console_accessory(info.vendor_id(), info.product_id()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{address} is {:04x}:{:04x}, not an Android accessory",
                    info.vendor_id(),
                    info.product_id()
                ),
            ));
        }
        let configuration = device.active_configuration().map_err(io::Error::other)?;
        let endpoints =
            aoa::accessory_endpoints(&interface_summaries(configuration)).map_err(|error| {
                match error {
                    // 커널이 아직 디스크립터를 읽는 중일 수 있으므로 다시 시도할 가치가 있다.
                    EndpointError::NotFound => io::Error::other(error.to_string()),
                    EndpointError::Ambiguous | EndpointError::NotABulkPair => {
                        io::Error::new(io::ErrorKind::InvalidInput, error.to_string())
                    }
                }
            })?;

        let interface = device.claim_interface(endpoints.interface).wait()?;
        let cancelled = Arc::new(AtomicBool::new(false));
        let reader = FrameReader {
            endpoint: interface
                .endpoint::<Bulk, In>(endpoints.bulk_in)?
                .reader(USB_TRANSFER_LEN)
                .with_read_timeout(CANCEL_POLL),
            cancelled: cancelled.clone(),
        };
        let writer = FrameWriter {
            endpoint: interface
                .endpoint::<Bulk, Out>(endpoints.bulk_out)?
                .writer(USB_TRANSFER_LEN)
                .with_write_timeout(CANCEL_POLL),
            cancelled: cancelled.clone(),
        };
        // 두 스레드가 끝나며 엔드포인트를 놓으면 `nusb`가 진행 중인 전송을 취소한다.
        Ok(Transport::new(reader, writer, move || {
            cancelled.store(true, Ordering::Release);
        }))
    })
}

/// 짧은 제한 시간으로 나누어 기다리면서 취소를 확인한다.
///
/// `attempt`가 `TimedOut`을 돌려주면 전송은 계속 진행 중이므로 다시 기다린다. `limit`이 지나면
/// 그 오류를 그대로 돌려준다.
fn wait_transfer<T>(
    cancelled: &AtomicBool,
    limit: Duration,
    mut attempt: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    let deadline = deadline_after(limit);
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "connection closed",
            ));
        }
        match attempt() {
            Err(error) if error.kind() == io::ErrorKind::TimedOut && Instant::now() < deadline => {}
            result => return result,
        }
    }
}

struct FrameReader {
    endpoint: EndpointRead<Bulk>,
    cancelled: Arc<AtomicBool>,
}

impl Read for FrameReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // 받을 것이 없는 것은 정상이다. 상대가 살아 있는지는 세션이 PING으로 판단한다.
        wait_transfer(&self.cancelled, Duration::MAX, || self.endpoint.read(buf))
    }
}

/// `flush`를 프레임 끝으로 보고 짧은 패킷이나 ZLP로 전송을 마무리한다.
///
/// 프레임이 최대 패킷 크기의 정확한 배수일 때 이 처리가 없으면, 태블릿의 `read`가 다음
/// 프레임이 올 때까지 반환되지 않는다.
struct FrameWriter {
    endpoint: EndpointWrite<Bulk>,
    cancelled: Arc<AtomicBool>,
}

impl Write for FrameWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        wait_transfer(&self.cancelled, WRITE_STALL_LIMIT, || {
            self.endpoint.write(buf)
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        // 다시 기다릴 때 `flush_end`를 또 부르면 ZLP가 하나 더 나간다.
        let mut ended = false;
        wait_transfer(&self.cancelled, WRITE_STALL_LIMIT, || {
            if ended {
                self.endpoint.flush()
            } else {
                ended = true;
                self.endpoint.flush_end()
            }
        })
    }
}

struct NusbControl {
    device: Device,
    deadline: Instant,
}

impl NusbControl {
    fn timeout(&self) -> Result<Duration, TransferError> {
        match self.deadline.saturating_duration_since(Instant::now()) {
            Duration::ZERO => Err(TransferError::Cancelled),
            remaining => Ok(remaining.min(CONTROL_TIMEOUT)),
        }
    }
}

impl ControlError for TransferError {
    fn is_stall(&self) -> bool {
        *self == Self::Stall
    }

    fn is_disconnect(&self) -> bool {
        *self == Self::Disconnected
    }
}

impl ControlPipe for NusbControl {
    type Error = TransferError;

    fn vendor_in(&mut self, request: u8, length: u16) -> Result<Vec<u8>, TransferError> {
        let mut attempt = 1;
        loop {
            let control = ControlIn {
                control_type: ControlType::Vendor,
                recipient: Recipient::Device,
                request,
                value: 0,
                index: 0,
                length,
            };
            match self.device.control_in(control, self.timeout()?).wait() {
                // 케이블을 막 꽂은 태블릿은 첫 요청을 놓치기도 한다.
                Err(TransferError::Fault | TransferError::Cancelled)
                    if attempt < GET_PROTOCOL_ATTEMPTS =>
                {
                    attempt += 1;
                    sleep(RETRY_INTERVAL);
                }
                result => return result,
            }
        }
    }

    fn vendor_out(&mut self, request: u8, index: u16, data: &[u8]) -> Result<(), TransferError> {
        let control = ControlOut {
            control_type: ControlType::Vendor,
            recipient: Recipient::Device,
            request,
            value: 0,
            index,
            data,
        };
        self.device.control_out(control, self.timeout()?).wait()
    }
}

fn open(address: UsbAddress) -> io::Result<(DeviceInfo, Device)> {
    let info = nusb::list_devices()
        .wait()?
        .find(|info| bus_number(info) == Some(address.bus) && info.device_address() == address.dev)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("no USB device at {address}"),
            )
        })?;
    let device = info.open().wait()?;
    Ok((info, device))
}

#[cfg(target_os = "linux")]
fn bus_number(info: &DeviceInfo) -> Option<u8> {
    Some(info.busnum())
}

/// 다른 OS에는 커널 버스 번호가 없어 `nusb`의 16진 버스 ID로 대신한다(개발용).
#[cfg(not(target_os = "linux"))]
fn bus_number(info: &DeviceInfo) -> Option<u8> {
    u8::from_str_radix(info.bus_id(), 16).ok()
}

/// 활성 구성과 무관하게 디스크립터만 읽으므로 장치 상태를 바꾸지 않는다.
fn summarize(device: &Device) -> DeviceSummary {
    let descriptor = device.device_descriptor();
    DeviceSummary {
        vendor_id: descriptor.vendor_id(),
        product_id: descriptor.product_id(),
        class: descriptor.class(),
        interfaces: device
            .configurations()
            .flat_map(interface_summaries)
            .collect(),
    }
}

/// 대체 설정까지 모두 나열한다.
fn interface_summaries(configuration: ConfigurationDescriptor<'_>) -> Vec<InterfaceSummary> {
    let summarize = |setting: InterfaceDescriptor<'_>| {
        let bulk = |direction| {
            setting
                .endpoints()
                .filter(|endpoint| {
                    endpoint.transfer_type() == TransferType::Bulk
                        && endpoint.direction() == direction
                })
                .map(|endpoint| endpoint.address())
                .collect()
        };
        InterfaceSummary {
            number: setting.interface_number(),
            alternate: setting.alternate_setting(),
            class: setting.class(),
            subclass: setting.subclass(),
            protocol: setting.protocol(),
            bulk_in: bulk(Direction::In),
            bulk_out: bulk(Direction::Out),
        }
    };
    configuration
        .interface_alt_settings()
        .map(summarize)
        .collect()
}

/// 재시도해도 달라지지 않는 오류(권한, 잘못된 대상)는 바로 돌려준다.
fn retry<T>(limit: Duration, mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let deadline = deadline_after(limit);
    loop {
        match attempt() {
            Err(error)
                if !matches!(
                    error.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::InvalidInput
                ) && Instant::now() < deadline =>
            {
                sleep(RETRY_INTERVAL);
            }
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systemd_instance_names_parse() {
        let parsed: UsbAddress = "001-012".parse().unwrap();
        assert_eq!(parsed, UsbAddress { bus: 1, dev: 12 });
        assert_eq!(parsed.to_string(), "001-012");
        for bad in ["", "1", "1-", "-1", "256-1", "1-2-3", "a-b", "1/2"] {
            assert!(bad.parse::<UsbAddress>().is_err(), "{bad:?}");
        }
    }

    fn timed_out() -> io::Error {
        io::ErrorKind::TimedOut.into()
    }

    #[test]
    fn a_stuck_transfer_ends_when_cancelled() {
        let cancelled = AtomicBool::new(false);
        let mut attempts = 0;
        let result = wait_transfer::<()>(&cancelled, Duration::MAX, || {
            attempts += 1;
            // 다른 스레드가 세션을 닫은 상황.
            cancelled.store(attempts == 3, Ordering::Release);
            Err(timed_out())
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::ConnectionAborted);
        assert_eq!(attempts, 3);
    }

    #[test]
    fn a_stuck_transfer_ends_at_the_limit() {
        let cancelled = AtomicBool::new(false);
        let limit = Duration::from_millis(50);
        let started = Instant::now();
        let result = wait_transfer::<()>(&cancelled, limit, || {
            sleep(Duration::from_millis(5));
            Err(timed_out())
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() >= limit);
    }

    #[test]
    fn slow_transfers_and_other_errors_pass_through() {
        let cancelled = AtomicBool::new(false);
        let mut results = vec![Ok(7), Err(timed_out()), Err(timed_out())];
        let result = wait_transfer(&cancelled, Duration::MAX, || results.pop().unwrap());
        assert_eq!(result.unwrap(), 7);
        let result = wait_transfer::<()>(&cancelled, Duration::MAX, || {
            Err(io::ErrorKind::ConnectionReset.into())
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::ConnectionReset);
    }

    /// 지정한 `START` 응답을 돌려주고, 그 순간 표시 파일이 있었는지 기록하는 장치.
    struct FakePipe<'a> {
        start: Result<(), TransferError>,
        marker: &'a PortMarker,
        marked_at_start: Option<bool>,
    }

    impl ControlPipe for FakePipe<'_> {
        type Error = TransferError;

        fn vendor_in(&mut self, _: u8, _: u16) -> Result<Vec<u8>, TransferError> {
            Ok(vec![2, 0])
        }

        fn vendor_out(&mut self, request: u8, _: u16, _: &[u8]) -> Result<(), TransferError> {
            let marked = self.marker.dir.join(&self.marker.port).exists();
            if request == 53 {
                self.marked_at_start = Some(marked);
                return self.start;
            }
            assert!(!marked, "marked before the strings were sent");
            Ok(())
        }
    }

    #[test]
    fn the_marker_survives_only_an_accepted_start() {
        let dir = std::env::temp_dir().join(format!("otter-cli-usb-marker-{}", std::process::id()));
        let marker = PortMarker {
            dir: dir.clone(),
            port: "1-4.2".into(),
        };
        for (start, kept) in [
            (Ok(()), true),
            (Err(TransferError::Disconnected), true),
            (Err(TransferError::Stall), false),
            (Err(TransferError::Cancelled), false),
        ] {
            let mut pipe = FakePipe {
                start,
                marker: &marker,
                marked_at_start: None,
            };
            let result = switch_with_marker(&mut pipe, Some(&marker));
            assert_eq!(result.is_ok(), kept, "{start:?}");
            assert_eq!(pipe.marked_at_start, Some(true), "{start:?}");
            assert_eq!(dir.join("1-4.2").exists(), kept, "{start:?}");
            marker.clear().unwrap();

            pipe.marked_at_start = None;
            assert_eq!(switch_with_marker(&mut pipe, None).is_ok(), kept);
            assert_eq!(pipe.marked_at_start, Some(false), "{start:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
