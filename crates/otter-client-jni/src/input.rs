//! `NativeBridge.kt`의 `Keys`, `Mods`, `SendStatus`와 짝을 이루는 키 번호. 한쪽을 바꾸면 다른 쪽도 바꿔야 한다.

use otter_client_core::{Key, Modifiers, SendError};

/// 이보다 작은 번호는 유니코드 문자다.
const SPECIAL: u32 = 0x11_0000;
const FUNCTION: u32 = SPECIAL + 0x100;

pub fn key(code: i32) -> Option<Key> {
    let code = u32::try_from(code).ok()?;
    if code < SPECIAL {
        return char::from_u32(code).map(Key::Char);
    }
    if let Some(n @ 1..=12) = code.checked_sub(FUNCTION) {
        return Some(Key::F(n as u8));
    }
    Some(match code - SPECIAL {
        0 => Key::Enter,
        1 => Key::Tab,
        2 => Key::Backspace,
        3 => Key::Esc,
        4 => Key::Up,
        5 => Key::Down,
        6 => Key::Left,
        7 => Key::Right,
        8 => Key::Home,
        9 => Key::End,
        10 => Key::PageUp,
        11 => Key::PageDown,
        12 => Key::Insert,
        13 => Key::Delete,
        _ => return None,
    })
}

pub fn modifiers(bits: i32) -> Modifiers {
    Modifiers {
        shift: bits & 1 != 0,
        alt: bits & 2 != 0,
        ctrl: bits & 4 != 0,
    }
}

/// 입력 함수가 자바에 돌려주는 값.
pub fn send_status(result: Result<(), SendError>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(SendError::NotReady) => 1,
        Err(SendError::Full) => 2,
        Err(SendError::TooLarge) => 3,
        Err(SendError::Closed) => 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn characters_and_special_keys_do_not_overlap() {
        assert_eq!(key('c' as i32), Some(Key::Char('c')));
        assert_eq!(key('ㅊ' as i32), Some(Key::Char('ㅊ')));
        assert_eq!(key(0x10_FFFF), Some(Key::Char('\u{10FFFF}')));
        assert_eq!(key(0x11_0000), Some(Key::Enter));
        assert_eq!(key(0x11_000D), Some(Key::Delete));
        assert_eq!(key(0x11_0101), Some(Key::F(1)));
        assert_eq!(key(0x11_010C), Some(Key::F(12)));
    }

    #[test]
    fn unknown_codes_are_ignored() {
        for code in [-1, 0xD800, 0x11_000E, 0x11_0100, 0x11_010D, i32::MAX] {
            assert_eq!(key(code), None, "{code:#x}");
        }
    }

    #[test]
    fn modifier_bits() {
        assert_eq!(modifiers(0), Modifiers::NONE);
        assert_eq!(modifiers(1), Modifiers::SHIFT);
        assert_eq!(modifiers(2), Modifiers::ALT);
        assert_eq!(modifiers(4), Modifiers::CTRL);
        let all = modifiers(7);
        assert!(all.shift && all.alt && all.ctrl);
    }
}
