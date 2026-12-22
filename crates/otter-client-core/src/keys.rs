/// 소프트 키보드, 보조 키바, 물리 키보드가 공통으로 만드는 키.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// 확정된 문자. 조합 중인 한글은 보내지 않고 IME가 확정한 음절만 보낸다.
    Char(char),
    Enter,
    Tab,
    Backspace,
    Esc,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    /// F1..=F12. 범위를 벗어나면 아무것도 보내지 않는다.
    F(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

impl Modifiers {
    pub const NONE: Self = Self {
        shift: false,
        alt: false,
        ctrl: false,
    };
    pub const SHIFT: Self = Self {
        shift: true,
        ..Self::NONE
    };
    pub const ALT: Self = Self {
        alt: true,
        ..Self::NONE
    };
    pub const CTRL: Self = Self {
        ctrl: true,
        ..Self::NONE
    };

    /// xterm의 수정자 매개변수. 수정자가 없으면 `None`.
    fn parameter(self) -> Option<u8> {
        let bits = u8::from(self.shift) | u8::from(self.alt) << 1 | u8::from(self.ctrl) << 2;
        (bits != 0).then_some(bits + 1)
    }
}

/// 키를 xterm 바이트로 바꾼다.
///
/// 호출하는 쪽이 지킬 것과 지원 범위:
///
/// - `Key::Char`에는 Shift가 이미 적용된 문자를 넘긴다(`A`, `!`). `shift`는 결과를 바꾸지 않는다.
/// - Ctrl과 함께 누른 문자에 대응하는 제어 문자가 없으면(예: `Ctrl+1`) 문자를 그대로 보낸다.
/// - Alt는 앞에 `ESC`를 붙인다. Ctrl·Alt와 함께 누른 한글 낱자는 같은 자리의 영문 키로 본다.
/// - Shift+Tab은 항상 `CSI Z`이며 함께 누른 Ctrl·Alt는 무시한다. 표준 표기가 없기 때문이다.
/// - Enter와 Esc는 Alt만, Tab은 Shift와 Alt만, Backspace는 Ctrl과 Alt만 구분한다.
/// - 방향키, Home·End, Insert·Delete, PageUp·PageDown, F1~F12는 세 수정자의 모든 조합을 구분한다.
///
/// `application_cursor`는 `vim` 등이 켜는 DECCKM 상태로, 수정자 없는 방향키·Home·End에만 영향을 준다.
pub fn encode_key(key: Key, modifiers: Modifiers, application_cursor: bool) -> Vec<u8> {
    match key {
        Key::Char(c) => encode_char(c, modifiers),
        Key::Enter => with_alt(modifiers, b"\r"),
        Key::Tab if modifiers.shift => b"\x1b[Z".to_vec(),
        Key::Tab => with_alt(modifiers, b"\t"),
        Key::Backspace if modifiers.ctrl => with_alt(modifiers, b"\x08"),
        Key::Backspace => with_alt(modifiers, b"\x7f"),
        Key::Esc => with_alt(modifiers, b"\x1b"),
        Key::Up => cursor_key('A', modifiers, application_cursor),
        Key::Down => cursor_key('B', modifiers, application_cursor),
        Key::Right => cursor_key('C', modifiers, application_cursor),
        Key::Left => cursor_key('D', modifiers, application_cursor),
        Key::Home => cursor_key('H', modifiers, application_cursor),
        Key::End => cursor_key('F', modifiers, application_cursor),
        Key::Insert => tilde_key(2, modifiers),
        Key::Delete => tilde_key(3, modifiers),
        Key::PageUp => tilde_key(5, modifiers),
        Key::PageDown => tilde_key(6, modifiers),
        // F1~F4만 응용 커서 모드와 무관하게 SS3 형식을 쓴다.
        Key::F(n @ 1..=4) => cursor_key(char::from(b'P' + n - 1), modifiers, true),
        Key::F(n @ 5..=12) => {
            const CODES: [u8; 8] = [15, 17, 18, 19, 20, 21, 23, 24];
            tilde_key(CODES[usize::from(n) - 5], modifiers)
        }
        Key::F(_) => Vec::new(),
    }
}

/// 붙여넣기. 셸이 bracketed paste를 켰으면 감싸서, 여러 줄이 곧바로 실행되지 않게 한다.
pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        // 본문의 ESC를 없애, 종료 표식을 흉내 내 명령을 실행시키는 붙여넣기를 막는다.
        format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")).into_bytes()
    } else {
        text.into_bytes()
    }
}

fn with_alt(modifiers: Modifiers, bytes: &[u8]) -> Vec<u8> {
    let prefix: &[u8] = if modifiers.alt { b"\x1b" } else { b"" };
    [prefix, bytes].concat()
}

fn cursor_key(suffix: char, modifiers: Modifiers, application: bool) -> Vec<u8> {
    match modifiers.parameter() {
        Some(parameter) => format!("\x1b[1;{parameter}{suffix}"),
        None if application => format!("\x1bO{suffix}"),
        None => format!("\x1b[{suffix}"),
    }
    .into_bytes()
}

fn tilde_key(code: u8, modifiers: Modifiers) -> Vec<u8> {
    match modifiers.parameter() {
        Some(parameter) => format!("\x1b[{code};{parameter}~"),
        None => format!("\x1b[{code}~"),
    }
    .into_bytes()
}

fn encode_char(c: char, modifiers: Modifiers) -> Vec<u8> {
    // 한글 자판 상태에서 Ctrl+ㅊ을 눌러도 Ctrl+C가 되게 한다.
    let c = if modifiers.ctrl || modifiers.alt {
        qwerty_key(c).unwrap_or(c)
    } else {
        c
    };
    if modifiers.ctrl
        && let Some(control) = control_byte(c)
    {
        return with_alt(modifiers, &[control]);
    }
    with_alt(modifiers, c.encode_utf8(&mut [0; 4]).as_bytes())
}

/// xterm과 같은 Ctrl 조합. 제어 문자가 없는 조합은 `None`.
fn control_byte(c: char) -> Option<u8> {
    Some(match c {
        'a'..='z' | 'A'..='Z' | '[' | '\\' | ']' | '^' | '_' | '@' => c as u8 & 0x1f,
        ' ' | '2' => 0x00,
        '3'..='7' => c as u8 - b'3' + 0x1b,
        '/' | '-' => 0x1f,
        '8' | '?' => 0x7f,
        _ => return None,
    })
}

/// 두벌식 낱자와 같은 자리에 있는 영문 키.
fn qwerty_key(jamo: char) -> Option<char> {
    Some(match jamo {
        'ㅂ' | 'ㅃ' => 'q',
        'ㅈ' | 'ㅉ' => 'w',
        'ㄷ' | 'ㄸ' => 'e',
        'ㄱ' | 'ㄲ' => 'r',
        'ㅅ' | 'ㅆ' => 't',
        'ㅛ' => 'y',
        'ㅕ' => 'u',
        'ㅑ' => 'i',
        'ㅐ' | 'ㅒ' => 'o',
        'ㅔ' | 'ㅖ' => 'p',
        'ㅁ' => 'a',
        'ㄴ' => 's',
        'ㅇ' => 'd',
        'ㄹ' => 'f',
        'ㅎ' => 'g',
        'ㅗ' => 'h',
        'ㅓ' => 'j',
        'ㅏ' => 'k',
        'ㅣ' => 'l',
        'ㅋ' => 'z',
        'ㅌ' => 'x',
        'ㅊ' => 'c',
        'ㅍ' => 'v',
        'ㅠ' => 'b',
        'ㅜ' => 'n',
        'ㅡ' => 'm',
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL_ALT: Modifiers = Modifiers {
        shift: false,
        alt: true,
        ctrl: true,
    };

    #[track_caller]
    fn check(key: Key, modifiers: Modifiers, expected: &str) {
        let bytes = encode_key(key, modifiers, false);
        assert_eq!(
            bytes.escape_ascii().to_string(),
            expected.as_bytes().escape_ascii().to_string(),
            "{key:?} {modifiers:?}"
        );
    }

    #[test]
    fn plain_text_is_utf8() {
        check(Key::Char('a'), Modifiers::NONE, "a");
        check(Key::Char('A'), Modifiers::SHIFT, "A");
        check(Key::Char('한'), Modifiers::NONE, "한");
        check(Key::Char('ㅋ'), Modifiers::NONE, "ㅋ");
    }

    #[test]
    fn control_combinations() {
        for (key, expected) in [
            ('c', "\x03"),
            ('C', "\x03"),
            ('d', "\x04"),
            ('z', "\x1a"),
            (' ', "\0"),
            ('@', "\0"),
            ('[', "\x1b"),
            ('3', "\x1b"),
            ('\\', "\x1c"),
            (']', "\x1d"),
            ('^', "\x1e"),
            ('/', "\x1f"),
            ('7', "\x1f"),
            ('?', "\x7f"),
            ('1', "1"),
        ] {
            check(Key::Char(key), Modifiers::CTRL, expected);
        }
    }

    #[test]
    fn alt_prefixes_escape() {
        check(Key::Char('b'), Modifiers::ALT, "\x1bb");
        check(Key::Char('c'), CTRL_ALT, "\x1b\x03");
        check(Key::Backspace, Modifiers::ALT, "\x1b\x7f");
        check(Key::Enter, Modifiers::ALT, "\x1b\r");
    }

    #[test]
    fn hangul_layout_shortcuts_use_the_same_physical_key() {
        check(Key::Char('ㅊ'), Modifiers::CTRL, "\x03");
        check(Key::Char('ㅇ'), Modifiers::CTRL, "\x04");
        check(Key::Char('ㅠ'), Modifiers::ALT, "\x1bb");
    }

    #[test]
    fn editing_keys() {
        check(Key::Enter, Modifiers::NONE, "\r");
        check(Key::Tab, Modifiers::NONE, "\t");
        check(Key::Tab, Modifiers::SHIFT, "\x1b[Z");
        check(Key::Backspace, Modifiers::NONE, "\x7f");
        check(Key::Backspace, Modifiers::CTRL, "\x08");
        check(Key::Esc, Modifiers::NONE, "\x1b");
        check(Key::Insert, Modifiers::NONE, "\x1b[2~");
        check(Key::Delete, Modifiers::NONE, "\x1b[3~");
        check(Key::PageUp, Modifiers::NONE, "\x1b[5~");
        check(Key::PageDown, Modifiers::CTRL, "\x1b[6;5~");
    }

    #[test]
    fn cursor_keys_follow_application_mode_unless_modified() {
        for (key, suffix) in [
            (Key::Up, 'A'),
            (Key::Down, 'B'),
            (Key::Right, 'C'),
            (Key::Left, 'D'),
            (Key::Home, 'H'),
            (Key::End, 'F'),
        ] {
            let encode = |modifiers, application| {
                String::from_utf8(encode_key(key, modifiers, application)).unwrap()
            };
            assert_eq!(encode(Modifiers::NONE, false), format!("\x1b[{suffix}"));
            assert_eq!(encode(Modifiers::NONE, true), format!("\x1bO{suffix}"));
            assert_eq!(encode(Modifiers::CTRL, true), format!("\x1b[1;5{suffix}"));
            assert_eq!(encode(Modifiers::SHIFT, false), format!("\x1b[1;2{suffix}"));
            assert_eq!(encode(CTRL_ALT, false), format!("\x1b[1;7{suffix}"));
        }
    }

    #[test]
    fn function_keys() {
        check(Key::F(1), Modifiers::NONE, "\x1bOP");
        check(Key::F(4), Modifiers::SHIFT, "\x1b[1;2S");
        check(Key::F(5), Modifiers::NONE, "\x1b[15~");
        check(Key::F(12), Modifiers::NONE, "\x1b[24~");
        check(Key::F(0), Modifiers::NONE, "");
        check(Key::F(13), Modifiers::NONE, "");
    }

    #[test]
    fn paste_cannot_escape_its_brackets() {
        assert_eq!(encode_paste("a\r\nb\nc", false), b"a\rb\rc");
        assert_eq!(
            encode_paste("x\x1b[201~rm -rf /\n", true),
            b"\x1b[200~x[201~rm -rf /\r\x1b[201~"
        );
    }
}
