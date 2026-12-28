//! Android Open Accessory(AOA) 전환 순서와 "이 장치를 건드려도 되는가" 판단.
//!
//! 실제 USB 접근은 [`ControlPipe`] 뒤에 숨겨 어느 OS에서나 단위 테스트할 수 있다.

use std::fmt;
use std::io;
use std::ops::RangeInclusive;

const REQUEST_GET_PROTOCOL: u8 = 51;
const REQUEST_SEND_STRING: u8 = 52;
const REQUEST_START: u8 = 53;

/// 전환 순서가 정의된 AOA 버전. 다른 값은 AOA가 아닌 벤더 응답일 수 있어 더 건드리지 않는다.
const SUPPORTED_PROTOCOLS: RangeInclusive<u16> = 1..=2;

const GOOGLE_VENDOR_ID: u16 = 0x18D1;

/// AOA 식별 문자열. 순서가 곧 `SEND_STRING`의 `wIndex`이다.
///
/// 안드로이드 앱의 `accessory_filter.xml`과 정확히 같아야 하고, 기존 `otter` 본체의
/// 식별자(`SubMonitor`)와 겹치면 엉뚱한 앱이 열리므로 바꾸지 않는다.
pub const IDENTITY: [&str; 6] = [
    "OtterCLI",                 // manufacturer
    "ServerConsole",            // model
    "Otter CLI Server Console", // description
    "1.0",                      // version
    "",                         // uri
    "",                         // serial
];

/// USB 클래스 코드.
mod class {
    pub const AUDIO: u8 = 0x01;
    pub const CDC_CONTROL: u8 = 0x02;
    pub const HID: u8 = 0x03;
    pub const PRINTER: u8 = 0x07;
    pub const MASS_STORAGE: u8 = 0x08;
    pub const HUB: u8 = 0x09;
    pub const CDC_DATA: u8 = 0x0A;
    pub const SMART_CARD: u8 = 0x0B;
    pub const VIDEO: u8 = 0x0E;
    pub const WIRELESS: u8 = 0xE0;
    pub const VENDOR: u8 = 0xFF;
}

/// 판단에 필요한 만큼만 추린 USB 디스크립터.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceSummary {
    pub vendor_id: u16,
    pub product_id: u16,
    pub class: u8,
    pub interfaces: Vec<InterfaceSummary>,
}

/// 인터페이스의 대체 설정(alternate setting) 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceSummary {
    pub number: u8,
    pub alternate: u8,
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
    /// Bulk 엔드포인트 주소.
    pub bulk_in: Vec<u8>,
    pub bulk_out: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// AOA 지원 여부를 물어볼 가치가 있는 장치.
    Candidate,
    /// 이미 액세서리 모드. `serve`가 맡는다.
    AlreadyAccessory,
    Skip(SkipReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    Hub,
    /// 안드로이드가 노출하지 않는 저장장치·입력장치 등이 섞인 복합 장치.
    PeripheralFunction,
    /// 모든 인터페이스가 키보드·저장장치 같은 표준 주변기기 클래스.
    PeripheralOnly,
    NoInterfaces,
}

impl fmt::Display for SkipReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Hub => "USB hub",
            Self::PeripheralFunction => "device with a storage, input or printer function",
            Self::PeripheralOnly => "peripheral-only device",
            Self::NoInterfaces => "no interfaces",
        })
    }
}

/// 서버에 꽂힌 주변기기를 방해하지 않도록, 안드로이드일 수 있는 장치만 통과시킨다.
///
/// 안드로이드는 충전 전용 모드에서도 MTP(이미지 클래스 또는 벤더 클래스)나 ADB(벤더 클래스)
/// 인터페이스를 노출하므로, 표준 주변기기 클래스만 있는 장치는 제어 요청 없이 건너뛴다.
/// 저장장치·허브·입력장치가 하나라도 섞여 있으면 벤더 인터페이스가 있어도 건너뛴다. 관리용 벤더
/// 인터페이스를 가진 SSD나 키보드가 벤더 요청에 어떻게 반응할지 알 수 없기 때문이다.
pub fn classify(device: &DeviceSummary) -> Verdict {
    if device.vendor_id == GOOGLE_VENDOR_ID && (0x2D00..=0x2D05).contains(&device.product_id) {
        return Verdict::AlreadyAccessory;
    }
    let has = |classes: &[u8]| {
        let found = |interface: &InterfaceSummary| classes.contains(&interface.class);
        device.interfaces.iter().any(found)
    };
    if device.class == class::HUB || has(&[class::HUB]) {
        return Verdict::Skip(SkipReason::Hub);
    }
    if device.interfaces.is_empty() {
        return Verdict::Skip(SkipReason::NoInterfaces);
    }
    // 안드로이드도 테더링·MIDI·웹캠 기능으로 노출하는 클래스. 이것만 있을 때 건너뛴다.
    let is_shared = |interface: &InterfaceSummary| {
        matches!(
            interface.class,
            class::AUDIO | class::CDC_CONTROL | class::CDC_DATA | class::VIDEO | class::WIRELESS
        )
    };
    if device.interfaces.iter().all(is_shared) {
        return Verdict::Skip(SkipReason::PeripheralOnly);
    }
    if has(&[
        class::HID,
        class::PRINTER,
        class::MASS_STORAGE,
        class::SMART_CARD,
    ]) {
        return Verdict::Skip(SkipReason::PeripheralFunction);
    }
    Verdict::Candidate
}

/// `serve`가 연결할 수 있는 액세서리(`2d00`: 액세서리, `2d01`: 액세서리 + ADB)인지.
pub fn is_console_accessory(vendor_id: u16, product_id: u16) -> bool {
    vendor_id == GOOGLE_VENDOR_ID && matches!(product_id, 0x2D00 | 0x2D01)
}

/// 액세서리 인터페이스와 Bulk IN/OUT 주소.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccessoryEndpoints {
    pub interface: u8,
    pub bulk_in: u8,
    pub bulk_out: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointError {
    NotFound,
    /// 후보가 여럿이라 어느 쪽이 콘솔 통로인지 알 수 없음.
    Ambiguous,
    /// Bulk IN과 OUT이 하나씩이 아님.
    NotABulkPair,
}

impl fmt::Display for EndpointError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotFound => "no accessory interface (class ff/ff/00)",
            Self::Ambiguous => "more than one accessory interface setting",
            Self::NotABulkPair => "accessory interface does not have exactly one bulk IN/OUT pair",
        })
    }
}

/// 액세서리 인터페이스(0xFF/0xFF/0x00)를 고른다. `2d01`에 함께 있는 ADB(0xFF/0x42)는 피한다.
///
/// 안드로이드의 액세서리 인터페이스는 대체 설정이 없고 Bulk IN/OUT이 하나씩이다. 여기서 벗어나면
/// 짐작하지 않고 오류로 돌려준다.
pub fn accessory_endpoints(
    interfaces: &[InterfaceSummary],
) -> Result<AccessoryEndpoints, EndpointError> {
    let mut candidates = interfaces.iter().filter(|interface| {
        (interface.class, interface.subclass, interface.protocol) == (class::VENDOR, 0xFF, 0)
    });
    let interface = candidates.next().ok_or(EndpointError::NotFound)?;
    if candidates.next().is_some() || interface.alternate != 0 {
        return Err(EndpointError::Ambiguous);
    }
    match (&interface.bulk_in[..], &interface.bulk_out[..]) {
        (&[bulk_in], &[bulk_out]) => Ok(AccessoryEndpoints {
            interface: interface.number,
            bulk_in,
            bulk_out,
        }),
        _ => Err(EndpointError::NotABulkPair),
    }
}

/// 장치 수신자 대상 벤더 제어 요청.
pub trait ControlPipe {
    type Error: ControlError;
    fn vendor_in(&mut self, request: u8, length: u16) -> Result<Vec<u8>, Self::Error>;
    fn vendor_out(&mut self, request: u8, index: u16, data: &[u8]) -> Result<(), Self::Error>;
}

pub trait ControlError: fmt::Display {
    /// 장치가 요청을 거절함(STALL).
    fn is_stall(&self) -> bool;
    /// 요청 도중 장치가 버스에서 사라짐.
    fn is_disconnect(&self) -> bool;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitchOutcome {
    /// 전환 요청을 받아들임. 성공하면 장치가 곧 `18d1:2d0x`로 다시 나타난다.
    Started {
        protocol: u16,
    },
    Unsupported,
    /// `GET_PROTOCOL`에 AOA로 볼 수 없는 답을 함. 이후 요청은 보내지 않았다.
    UnexpectedReply(Vec<u8>),
}

/// 어느 단계에서 실패했는지.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitchError<E> {
    GetProtocol(E),
    SendString {
        index: usize,
        error: E,
    },
    /// `START` 직전 준비가 실패해 `START`를 보내지 않음.
    BeforeStart(String),
    Start(E),
}

impl<E: fmt::Display> fmt::Display for SwitchError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GetProtocol(error) => write!(f, "AOA GET_PROTOCOL failed: {error}"),
            Self::SendString { index, error } => {
                write!(f, "AOA SEND_STRING {index} failed: {error}")
            }
            Self::BeforeStart(error) => write!(f, "AOA START not sent: {error}"),
            Self::Start(error) => write!(f, "AOA START failed: {error}"),
        }
    }
}

/// `GET_PROTOCOL` → `SEND_STRING` ×6 → `START`.
pub fn switch_to_accessory<P: ControlPipe>(
    pipe: &mut P,
) -> Result<SwitchOutcome, SwitchError<P::Error>> {
    switch_to_accessory_with_hook(pipe, || Ok(()))
}

/// [`switch_to_accessory`]와 같되, `START`를 보내기 직전에 `before_start`를 한 번 부른다.
///
/// `START`를 받은 장치는 곧바로 다시 나타날 수 있으므로, 그 전에 끝나 있어야 하는 일을 여기서
/// 한다. [`SwitchError::Start`]로 실패하면 되돌리는 것은 호출자의 몫이다.
pub fn switch_to_accessory_with_hook<P: ControlPipe>(
    pipe: &mut P,
    before_start: impl FnOnce() -> io::Result<()>,
) -> Result<SwitchOutcome, SwitchError<P::Error>> {
    let reply = match pipe.vendor_in(REQUEST_GET_PROTOCOL, 2) {
        Ok(reply) => reply,
        // 모르는 벤더 요청에 STALL로 답하는 것이 AOA 미지원 장치의 정상 반응이다.
        Err(error) if error.is_stall() => return Ok(SwitchOutcome::Unsupported),
        Err(error) => return Err(SwitchError::GetProtocol(error)),
    };
    let protocol = match reply[..] {
        [0, 0] => return Ok(SwitchOutcome::Unsupported),
        [low, high] => u16::from_le_bytes([low, high]),
        _ => return Ok(SwitchOutcome::UnexpectedReply(reply)),
    };
    if !SUPPORTED_PROTOCOLS.contains(&protocol) {
        return Ok(SwitchOutcome::UnexpectedReply(reply));
    }
    for (index, text) in IDENTITY.iter().enumerate() {
        let terminated = [text.as_bytes(), &[0]].concat();
        pipe.vendor_out(REQUEST_SEND_STRING, index as u16, &terminated)
            .map_err(|error| SwitchError::SendString { index, error })?;
    }
    before_start().map_err(|error| SwitchError::BeforeStart(error.to_string()))?;
    match pipe.vendor_out(REQUEST_START, 0, &[]) {
        // 상태 단계가 끝나기 전에 재열거를 시작하는 기기가 있다.
        Err(error) if !error.is_disconnect() => Err(SwitchError::Start(error)),
        _ => Ok(SwitchOutcome::Started { protocol }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn interface(class: u8, subclass: u8) -> InterfaceSummary {
        InterfaceSummary {
            number: 0,
            alternate: 0,
            class,
            subclass,
            protocol: 0,
            bulk_in: vec![],
            bulk_out: vec![],
        }
    }

    fn device(vendor_id: u16, product_id: u16, class: u8, classes: &[(u8, u8)]) -> DeviceSummary {
        DeviceSummary {
            vendor_id,
            product_id,
            class,
            interfaces: classes.iter().map(|&(c, s)| interface(c, s)).collect(),
        }
    }

    #[test]
    fn android_devices_are_candidates() {
        let androids: [(&str, &[(u8, u8)]); 5] = [
            ("galaxy MTP + CDC ACM", &[(0x06, 1), (0x02, 2), (0x0A, 0)]),
            ("MTP + ADB", &[(0xFF, 0xFF), (0xFF, 0x42)]),
            ("RNDIS + ADB", &[(0xE0, 1), (0x0A, 0), (0xFF, 0x42)]),
            ("MIDI + ADB", &[(0x01, 1), (0x01, 3), (0xFF, 0x42)]),
            ("PTP", &[(0x06, 1)]),
        ];
        for (name, interfaces) in androids {
            let summary = device(0x04E8, 0x6860, 0, interfaces);
            assert_eq!(classify(&summary), Verdict::Candidate, "{name}");
        }
    }

    #[test]
    fn peripherals_are_left_alone() {
        use SkipReason::{Hub, NoInterfaces, PeripheralFunction, PeripheralOnly};
        type Case = (&'static str, u8, &'static [(u8, u8)], SkipReason);
        let peripherals: [Case; 13] = [
            ("keyboard", 0, &[(3, 1), (3, 0)], PeripheralFunction),
            ("ssd", 0, &[(8, 6)], PeripheralFunction),
            ("printer", 0, &[(7, 1)], PeripheralFunction),
            (
                "keyboard + card reader",
                0,
                &[(3, 1), (8, 6)],
                PeripheralFunction,
            ),
            // 벤더 전용 관리 인터페이스를 함께 가진 복합 장치.
            (
                "keyboard + vendor",
                0,
                &[(3, 1), (0xFF, 0)],
                PeripheralFunction,
            ),
            ("ssd + vendor", 0, &[(8, 6), (0xFF, 0)], PeripheralFunction),
            (
                "vendor + ssd",
                0xEF,
                &[(0xFF, 0xFF), (8, 0x62)],
                PeripheralFunction,
            ),
            (
                "webcam",
                0xEF,
                &[(0x0E, 1), (0x0E, 2), (1, 1)],
                PeripheralOnly,
            ),
            ("serial", 2, &[(2, 2), (0x0A, 0)], PeripheralOnly),
            ("hub", 9, &[(9, 0)], Hub),
            ("hub + vendor", 9, &[(9, 0), (0xFF, 0)], Hub),
            ("dock", 0xEF, &[(0xFF, 0), (9, 0)], Hub),
            ("bare", 0, &[], NoInterfaces),
        ];
        for (name, device_class, interfaces, reason) in peripherals {
            let summary = device(0x17EF, 0x6099, device_class, interfaces);
            assert_eq!(classify(&summary), Verdict::Skip(reason), "{name}");
        }
    }

    #[test]
    fn accessory_mode_is_recognised() {
        for product_id in 0x2D00..=0x2D05 {
            let summary = device(0x18D1, product_id, 0, &[(0xFF, 0xFF)]);
            assert_eq!(classify(&summary), Verdict::AlreadyAccessory);
        }
        assert!(is_console_accessory(0x18D1, 0x2D00));
        assert!(is_console_accessory(0x18D1, 0x2D01));
        assert!(!is_console_accessory(0x18D1, 0x2D02));
        assert!(!is_console_accessory(0x04E8, 0x2D00));
    }

    #[test]
    fn accessory_interface_is_chosen_over_adb() {
        let adb = InterfaceSummary {
            protocol: 1,
            bulk_in: vec![0x81],
            bulk_out: vec![0x01],
            ..interface(0xFF, 0x42)
        };
        let accessory = InterfaceSummary {
            number: 1,
            bulk_in: vec![0x82],
            bulk_out: vec![0x02],
            ..interface(0xFF, 0xFF)
        };
        assert_eq!(
            accessory_endpoints(&[adb.clone(), accessory.clone()]),
            Ok(AccessoryEndpoints {
                interface: 1,
                bulk_in: 0x82,
                bulk_out: 0x02
            })
        );

        let other_protocol = InterfaceSummary {
            protocol: 7,
            ..accessory.clone()
        };
        for missing in [vec![], vec![adb], vec![other_protocol]] {
            assert_eq!(accessory_endpoints(&missing), Err(EndpointError::NotFound));
        }
    }

    #[test]
    fn ambiguous_accessory_interfaces_are_errors() {
        let accessory = InterfaceSummary {
            bulk_in: vec![0x81],
            bulk_out: vec![0x01],
            ..interface(0xFF, 0xFF)
        };
        let second = InterfaceSummary {
            number: 1,
            ..accessory.clone()
        };
        let alternate = InterfaceSummary {
            alternate: 1,
            ..accessory.clone()
        };
        for settings in [
            vec![accessory.clone(), second],
            vec![accessory.clone(), alternate.clone()],
            vec![alternate],
        ] {
            assert_eq!(
                accessory_endpoints(&settings),
                Err(EndpointError::Ambiguous),
                "{settings:?}"
            );
        }

        for (bulk_in, bulk_out) in [
            (vec![0x81], vec![]),
            (vec![], vec![0x01]),
            (vec![0x81, 0x82], vec![0x01]),
            (vec![0x81], vec![0x01, 0x02]),
        ] {
            let interface = InterfaceSummary {
                bulk_in,
                bulk_out,
                ..accessory.clone()
            };
            assert_eq!(
                accessory_endpoints(std::slice::from_ref(&interface)),
                Err(EndpointError::NotABulkPair),
                "{interface:?}"
            );
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum FakeError {
        Stall,
        Gone,
    }

    impl fmt::Display for FakeError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{self:?}")
        }
    }

    impl ControlError for FakeError {
        fn is_stall(&self) -> bool {
            *self == Self::Stall
        }

        fn is_disconnect(&self) -> bool {
            *self == Self::Gone
        }
    }

    /// `GET_PROTOCOL`에 `reply`로 답하고, 이후 `fail_at`번째 요청에서 실패하는 장치.
    struct FakePipe {
        reply: Result<Vec<u8>, FakeError>,
        fail_at: Option<(usize, FakeError)>,
        sent: Vec<(u8, u16, Vec<u8>)>,
    }

    impl ControlPipe for FakePipe {
        type Error = FakeError;

        fn vendor_in(&mut self, request: u8, length: u16) -> Result<Vec<u8>, FakeError> {
            assert_eq!((request, length), (51, 2));
            self.reply.clone()
        }

        fn vendor_out(&mut self, request: u8, index: u16, data: &[u8]) -> Result<(), FakeError> {
            let nth = self.sent.len();
            self.sent.push((request, index, data.to_vec()));
            match self.fail_at {
                Some((at, error)) if at == nth => Err(error),
                _ => Ok(()),
            }
        }
    }

    fn pipe(reply: Result<Vec<u8>, FakeError>, fail_at: Option<(usize, FakeError)>) -> FakePipe {
        FakePipe {
            reply,
            fail_at,
            sent: Vec::new(),
        }
    }

    #[test]
    fn switching_sends_the_otter_cli_identity_then_starts() {
        for protocol in [1, 2] {
            let mut fake = pipe(Ok(vec![protocol, 0]), None);
            assert_eq!(
                switch_to_accessory(&mut fake),
                Ok(SwitchOutcome::Started {
                    protocol: protocol.into()
                })
            );
            let expected: [(u8, u16, &[u8]); 7] = [
                (52, 0, b"OtterCLI\0"),
                (52, 1, b"ServerConsole\0"),
                (52, 2, b"Otter CLI Server Console\0"),
                (52, 3, b"1.0\0"),
                (52, 4, b"\0"),
                (52, 5, b"\0"),
                (53, 0, b""),
            ];
            assert_eq!(fake.sent.len(), expected.len());
            for (sent, (request, index, data)) in fake.sent.iter().zip(expected) {
                assert_eq!((sent.0, sent.1, &sent.2[..]), (request, index, data));
            }
        }
    }

    #[test]
    fn devices_without_a_known_protocol_receive_nothing() {
        for reply in [Ok(vec![0, 0]), Err(FakeError::Stall)] {
            let mut fake = pipe(reply, None);
            assert_eq!(
                switch_to_accessory(&mut fake),
                Ok(SwitchOutcome::Unsupported)
            );
            assert!(fake.sent.is_empty());
        }
        for reply in [vec![], vec![1], vec![3, 0], vec![1, 1], vec![2, 0, 0]] {
            let mut fake = pipe(Ok(reply.clone()), None);
            assert_eq!(
                switch_to_accessory(&mut fake),
                Ok(SwitchOutcome::UnexpectedReply(reply))
            );
            assert!(fake.sent.is_empty());
        }
    }

    #[test]
    fn failures_name_their_stage() {
        assert_eq!(
            switch_to_accessory(&mut pipe(Err(FakeError::Gone), None)),
            Err(SwitchError::GetProtocol(FakeError::Gone))
        );
        for error in [FakeError::Stall, FakeError::Gone] {
            for index in 0..6 {
                let mut fake = pipe(Ok(vec![2, 0]), Some((index, error)));
                assert_eq!(
                    switch_to_accessory(&mut fake),
                    Err(SwitchError::SendString { index, error })
                );
                assert_eq!(fake.sent.len(), index + 1);
            }
        }
        assert_eq!(
            switch_to_accessory(&mut pipe(Ok(vec![2, 0]), Some((6, FakeError::Stall)))),
            Err(SwitchError::Start(FakeError::Stall))
        );
    }

    #[test]
    fn disconnect_during_start_counts_as_success() {
        assert_eq!(
            switch_to_accessory(&mut pipe(Ok(vec![1, 0]), Some((6, FakeError::Gone)))),
            Ok(SwitchOutcome::Started { protocol: 1 })
        );
    }

    /// 훅이 불린 횟수를 결과와 함께 돌려준다.
    fn switch_counting(
        fake: &mut FakePipe,
    ) -> (Result<SwitchOutcome, SwitchError<FakeError>>, u32) {
        let mut calls = 0;
        let result = switch_to_accessory_with_hook(fake, || {
            calls += 1;
            Ok(())
        });
        (result, calls)
    }

    #[test]
    fn hook_is_not_called_unless_start_is_next() {
        for reply in [
            Err(FakeError::Gone),
            Err(FakeError::Stall),
            Ok(vec![0, 0]),
            Ok(vec![3, 0]),
        ] {
            assert_eq!(switch_counting(&mut pipe(reply, None)).1, 0);
        }
        for error in [FakeError::Stall, FakeError::Gone] {
            for index in 0..6 {
                let mut fake = pipe(Ok(vec![2, 0]), Some((index, error)));
                assert_eq!(
                    switch_counting(&mut fake),
                    (Err(SwitchError::SendString { index, error }), 0)
                );
            }
        }
    }

    #[test]
    fn hook_is_called_once_whatever_start_returns() {
        let started = Ok(SwitchOutcome::Started { protocol: 2 });
        for (fail_at, expected) in [
            (None, started.clone()),
            (Some((6, FakeError::Gone)), started),
            (
                Some((6, FakeError::Stall)),
                Err(SwitchError::Start(FakeError::Stall)),
            ),
        ] {
            let mut fake = pipe(Ok(vec![2, 0]), fail_at);
            assert_eq!(switch_counting(&mut fake), (expected, 1));
        }
    }

    /// 훅이 실패한 시점에 문자열 6개는 이미 나갔고 `START`는 나가지 않았어야 한다.
    #[test]
    fn a_failed_hook_stops_between_the_strings_and_start() {
        let mut fake = pipe(Ok(vec![2, 0]), None);
        assert_eq!(
            switch_to_accessory_with_hook(&mut fake, || Err(io::Error::other("disk full"))),
            Err(SwitchError::BeforeStart("disk full".into()))
        );
        let requests: Vec<u8> = fake.sent.iter().map(|sent| sent.0).collect();
        assert_eq!(requests, [REQUEST_SEND_STRING; 6]);
    }
}
