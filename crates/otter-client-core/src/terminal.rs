use std::borrow::Cow;
use std::num::NonZeroU16;

use otter_proto::TermSize;
pub use vt100::Color;

/// 화면 한 칸. 한글처럼 두 칸을 차지하는 글자는 첫 칸에 `wide`로 나오고, 다음 칸은 글자 없이 색과
/// 속성만 같다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    /// 결합 문자를 포함할 수 있다. 빈 칸은 빈 문자열.
    pub text: String,
    pub fg: Color,
    pub bg: Color,
    pub wide: bool,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    /// 그릴 때 `fg`와 `bg`를 바꾼다.
    pub inverse: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub row: u16,
    pub col: u16,
    pub visible: bool,
}

/// 한순간의 화면. 원본과 분리된 사본이라 렌더링하는 동안 세션을 막지 않는다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screen {
    pub size: TermSize,
    pub cursor: Cursor,
    /// 최신 화면에서 위로 올려 본 줄 수. 0이면 최신 화면.
    pub scrollback: usize,
    cells: Vec<Cell>,
}

impl Screen {
    /// 화면 밖이면 `None`.
    pub fn cell(&self, row: u16, col: u16) -> Option<&Cell> {
        if row >= self.size.rows() || col >= self.size.cols() {
            return None;
        }
        self.cells
            .get(usize::from(row) * usize::from(self.size.cols()) + usize::from(col))
    }

    pub fn rows(&self) -> impl Iterator<Item = &[Cell]> {
        self.cells.chunks(self.size.cols().into())
    }

    /// 화면의 글자만. 줄 끝의 빈 칸과 화면 아래쪽의 빈 줄은 제거한다.
    pub fn text(&self) -> String {
        let mut text = String::new();
        for row in self.rows() {
            let mut after_wide = false;
            let mut line = String::new();
            for cell in row {
                match &cell.text[..] {
                    "" if after_wide => {}
                    "" => line.push(' '),
                    glyph => line.push_str(glyph),
                }
                after_wide = cell.wide;
            }
            text.push_str(line.trim_end());
            text.push('\n');
        }
        text.truncate(text.trim_end_matches('\n').len());
        text
    }
}

/// 서버가 보낸 바이트를 해석한 화면.
pub struct Terminal {
    parser: vt100::Parser<Replies>,
    /// 지난 출력의 마지막 두 바이트. 글자가 패킷 경계에서 잘려도 알아보는 데 쓴다.
    tail: [u8; 2],
}

impl Terminal {
    /// `scrollback`은 위로 스크롤해 볼 수 있는 줄 수이다.
    pub fn new(size: TermSize, scrollback: usize) -> Self {
        Self {
            parser: vt100::Parser::new_with_callbacks(
                side(size.rows()),
                side(size.cols()),
                scrollback,
                Replies::default(),
            ),
            tail: [0; 2],
        }
    }

    /// 출력을 반영하고, 프로그램이 터미널에 물은 질문(커서 위치 등)에 대한 답을 돌려준다.
    /// 답은 그대로 서버에 보내야 한다.
    #[must_use]
    pub fn process(&mut self, bytes: &[u8]) -> Vec<u8> {
        let bytes = self.without_widening(bytes);
        self.parser.process(&bytes);
        std::mem::take(&mut self.parser.callbacks_mut().pending)
    }

    /// 앞 글자를 이모지로 바꾸는 U+FE0F를, 글자 그대로 두는 U+FE0E로 바꾼다.
    ///
    /// `vt100`은 U+FE0F를 받으면 이미 놓은 글자의 폭을 바꾸는데, 그때 이웃 칸과 짝이 어긋나 이어지는
    /// 평범한 출력에서 패닉한다. 서버의 `wcwidth`도 대개 폭을 바꾸지 않으므로, 한 칸으로 두는 편이 커서
    /// 위치도 맞다. 둘은 UTF-8의 마지막 바이트만 다르다.
    fn without_widening<'a>(&mut self, bytes: &'a [u8]) -> Cow<'a, [u8]> {
        const HEAD: [u8; 2] = [0xEF, 0xB8];
        // 거의 모든 출력은 여기서 끝난다.
        if !bytes.contains(&0x8F) {
            self.tail = match *bytes {
                [] => self.tail,
                [last] => [self.tail[1], last],
                [.., before, last] => [before, last],
            };
            return Cow::Borrowed(bytes);
        }
        let mut bytes = Cow::Borrowed(bytes);
        for index in 0..bytes.len() {
            let byte = bytes[index];
            if byte == 0x8F && self.tail == HEAD {
                bytes.to_mut()[index] = 0x8E;
            }
            self.tail = [self.tail[1], byte];
        }
        bytes
    }

    pub fn resize(&mut self, size: TermSize) {
        self.parser.set_size(side(size.rows()), side(size.cols()));
    }

    pub fn size(&self) -> TermSize {
        let (rows, cols) = self.screen().size();
        TermSize::new(cols.get(), rows.get()).expect("sides are nonzero")
    }

    /// 지금 보이는 화면을 복사한다.
    pub fn snapshot(&self) -> Screen {
        let size = self.size();
        let cells = (0..size.rows())
            .flat_map(|row| (0..size.cols()).map(move |col| (row, col)))
            .map(|(row, col)| self.cell(row, col))
            .collect();
        Screen {
            size,
            cursor: self.cursor(),
            scrollback: self.screen().scrollback(),
            cells,
        }
    }

    fn cell(&self, row: u16, col: u16) -> Cell {
        let at = |col| self.screen().cell(row, col).expect("inside the grid");
        let cell = at(col);
        // vt100은 두 칸짜리 글자의 뒤 칸에 색을 남기지 않는다. 그대로 그리면 배경이 반만 칠해진다.
        let style = if cell.is_wide_continuation() && col > 0 {
            at(col - 1)
        } else {
            cell
        };
        Cell {
            text: cell.contents().to_owned(),
            fg: style.fgcolor(),
            bg: style.bgcolor(),
            wide: cell.is_wide(),
            bold: style.bold(),
            dim: style.dim(),
            italic: style.italic(),
            underline: style.underline(),
            inverse: style.inverse(),
        }
    }

    pub fn cursor(&self) -> Cursor {
        let (row, col) = cursor_in_grid(self.screen());
        Cursor {
            row,
            col,
            visible: !self.screen().hide_cursor(),
        }
    }

    /// 최신 화면에서 위로 `lines`줄 올려 보고, 실제로 올라간 줄 수를 돌려준다. 0이면 최신 화면.
    pub fn scroll_to(&mut self, lines: usize) -> usize {
        let screen = self.parser.screen_mut();
        screen.set_scrollback(lines);
        screen.scrollback()
    }

    pub fn application_cursor(&self) -> bool {
        self.screen().application_cursor()
    }

    pub fn bracketed_paste(&self) -> bool {
        self.screen().bracketed_paste()
    }

    fn screen(&self) -> &vt100::Screen {
        self.parser.screen()
    }
}

fn side(value: u16) -> NonZeroU16 {
    NonZeroU16::new(value).expect("TermSize sides are nonzero")
}

/// 줄 끝에서 줄바꿈을 기다리는 커서는 화면 밖 열을 가리키므로 마지막 열로 되돌린다.
fn cursor_in_grid(screen: &vt100::Screen) -> (u16, u16) {
    let (row, col) = screen.cursor_position();
    (row, col.min(screen.size().1.get() - 1))
}

/// 터미널 질의에 대한 응답. 답이 없으면 `fish`, `vim` 등이 시작할 때 멈칫한다.
#[derive(Default)]
struct Replies {
    pending: Vec<u8>,
}

impl vt100::Callbacks for Replies {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        intermediate: Option<u8>,
        _: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        let first = params.first().and_then(|param| param.first()).copied();
        match (intermediate, c, first.unwrap_or(0)) {
            // 기본 장치 속성: 고급 비디오를 지원하는 VT100.
            (None, 'c', 0) => self.pending.extend(b"\x1b[?1;2c"),
            (None, 'n', 5) => self.pending.extend(b"\x1b[0n"),
            (None, 'n', 6) => {
                let (row, col) = cursor_in_grid(screen);
                self.pending
                    .extend(format!("\x1b[{};{}R", row + 1, col + 1).bytes());
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(cols: u16, rows: u16) -> TermSize {
        TermSize::new(cols, rows).unwrap()
    }

    fn terminal(output: &str) -> Terminal {
        let mut terminal = Terminal::new(size(20, 4), 100);
        let reply = terminal.process(output.as_bytes());
        assert!(reply.is_empty());
        terminal
    }

    fn position(terminal: &Terminal) -> (u16, u16) {
        (terminal.cursor().row, terminal.cursor().col)
    }

    #[test]
    fn colors_and_attributes_reach_cells() {
        let screen = terminal("\x1b[1;31mE\x1b[0;4;38;2;1;2;3;44mu\x1b[0;7mi").snapshot();
        let error = screen.cell(0, 0).unwrap();
        assert_eq!(
            (&error.text[..], error.fg, error.bold),
            ("E", Color::Idx(1), true)
        );
        let underlined = screen.cell(0, 1).unwrap();
        assert!(underlined.underline && !underlined.bold);
        assert_eq!(
            (underlined.fg, underlined.bg),
            (Color::Rgb(1, 2, 3), Color::Idx(4))
        );
        assert!(screen.cell(0, 2).unwrap().inverse);
        assert_eq!((screen.cell(4, 0), screen.cell(0, 20)), (None, None));
    }

    #[test]
    fn hangul_takes_two_columns_even_when_split_across_packets() {
        let mut terminal = Terminal::new(size(20, 4), 0);
        let (head, tail) = "한글".as_bytes().split_at(4);
        let _ = terminal.process(head);
        let _ = terminal.process(tail);
        let screen = terminal.snapshot();
        let first = screen.cell(0, 0).unwrap();
        assert!(first.wide && first.text == "한");
        assert_eq!(screen.cell(0, 1).unwrap().text, "");
        assert_eq!(screen.cell(0, 2).unwrap().text, "글");
        assert_eq!(position(&terminal), (0, 4));
    }

    #[test]
    fn both_halves_of_a_wide_character_share_their_style() {
        let screen = terminal("\x1b[7;44m한\x1b[0m.").snapshot();
        let [first, second, after] = [0, 1, 2].map(|col| screen.cell(0, col).unwrap());
        assert!(first.wide && first.inverse && first.bg == Color::Idx(4));
        assert!(!second.wide && second.inverse && second.bg == Color::Idx(4));
        assert!(!after.inverse && after.bg == Color::Default);
    }

    #[test]
    fn combining_characters_and_emoji_stay_in_one_cell() {
        let terminal = terminal("e\u{301}x🦦y");
        let screen = terminal.snapshot();
        assert_eq!(screen.cell(0, 0).unwrap().text, "e\u{301}");
        assert_eq!(screen.cell(0, 1).unwrap().text, "x");
        let otter = screen.cell(0, 2).unwrap();
        assert!(otter.wide && otter.text == "🦦");
        assert_eq!(screen.cell(0, 4).unwrap().text, "y");
        assert_eq!(screen.text(), "e\u{301}x🦦y");
    }

    /// 이모지 변형 선택자는 폭을 바꾸지 않는다. 패킷 경계에서 잘려도 같다.
    #[test]
    fn emoji_presentation_does_not_widen_a_cell() {
        let text = "❤\u{fe0f}x".as_bytes();
        for cut in 0..=text.len() {
            let mut terminal = Terminal::new(size(20, 4), 0);
            let _ = terminal.process(&text[..cut]);
            let _ = terminal.process(b"");
            let _ = terminal.process(&text[cut..]);
            let screen = terminal.snapshot();
            let heart = screen.cell(0, 0).unwrap();
            assert_eq!((&heart.text[..], heart.wide), ("❤\u{fe0e}", false), "{cut}");
            assert_eq!(screen.cell(0, 1).unwrap().text, "x");
        }
    }

    /// 마지막 한 칸에는 두 칸짜리 글자가 들어갈 수 없으므로 통째로 다음 줄에 놓인다.
    #[test]
    fn wide_character_in_the_last_column_wraps_whole() {
        let terminal = terminal(&format!("{}한", "x".repeat(19)));
        let screen = terminal.snapshot();
        assert_eq!(screen.cell(0, 19).unwrap().text, "");
        assert!(!screen.cell(0, 18).unwrap().wide);
        let wrapped = screen.cell(1, 0).unwrap();
        assert!(wrapped.wide && wrapped.text == "한");
        assert_eq!(position(&terminal), (1, 2));
    }

    #[test]
    fn cursor_stays_inside_the_grid() {
        let mut terminal = terminal(&"x".repeat(20));
        assert_eq!(position(&terminal), (0, 19));
        assert!(terminal.cursor().visible);
        let _ = terminal.process(b"\x1b[?25l");
        assert!(!terminal.cursor().visible);
    }

    #[test]
    fn queries_are_answered() {
        let mut terminal = Terminal::new(size(20, 4), 0);
        assert_eq!(terminal.process(b"\x1b[3;5H\x1b[6n"), b"\x1b[3;5R");
        assert_eq!(terminal.process(b"\x1b[5n\x1b[c"), b"\x1b[0n\x1b[?1;2c");
        assert_eq!(terminal.process(b"\x1b[>c\x1b[?6n"), b"");
    }

    #[test]
    fn scrollback_is_visible_on_request() {
        let mut terminal = terminal("1\r\n2\r\n3\r\n4\r\n5\r\n6");
        assert_eq!(terminal.snapshot().text(), "3\n4\n5\n6");
        assert_eq!(terminal.scroll_to(2), 2);
        assert_eq!(terminal.snapshot().text(), "1\n2\n3\n4");
        // 지난 출력보다 더 올릴 수는 없다. 앱은 이 값으로 드래그가 멈출 곳을 안다.
        assert_eq!(terminal.scroll_to(usize::MAX), 2);
        assert_eq!(terminal.snapshot().scrollback, 2);
        assert_eq!(terminal.scroll_to(0), 0);
        assert_eq!(terminal.snapshot().text(), "3\n4\n5\n6");
    }

    /// 서버가 로그아웃 때 보내는 `ESC c`는 이전 사용자의 화면을 스크롤백까지 지워야 한다.
    #[test]
    fn reset_clears_the_scrollback_too() {
        let mut terminal = terminal("1\r\n2\r\n3\r\n4\r\n5\r\n6\x1b[?2004h\x1b[31");
        terminal.scroll_to(2);
        let _ = terminal.process(b"\x1bclogin:");
        for lines in [0, 1, usize::MAX] {
            terminal.scroll_to(lines);
            assert_eq!(terminal.snapshot().text(), "login:");
        }
        assert!(!terminal.bracketed_paste());
    }

    #[test]
    fn resizing_while_scrolled_back_is_safe() {
        let mut terminal = terminal("1\r\n2\r\n3\r\n4\r\n5\r\n한글");
        for (cols, rows) in [(20, 2), (3, 6), (1, 1), (20, 4)] {
            terminal.scroll_to(2);
            terminal.resize(size(cols, rows));
            let screen = terminal.snapshot();
            assert_eq!(screen.size, size(cols, rows));
            assert_eq!(screen.rows().count(), usize::from(rows));
        }
    }

    #[test]
    fn input_modes_are_tracked() {
        let terminal = terminal("\x1b[?1h\x1b[?2004h");
        assert!(terminal.application_cursor() && terminal.bracketed_paste());
    }

    /// 가상 키보드가 열리고 닫힐 때 극단적인 크기를 거쳐도 화면이 망가지지 않아야 한다.
    #[test]
    fn any_resize_sequence_is_safe_with_wide_characters() {
        let mut terminal = terminal("한글 wide 문자\r\n둘째 줄");
        for (cols, rows) in [(1, 1), (3, 2), (2, 50), (u16::MAX, u16::MAX), (80, 24)] {
            terminal.resize(size(cols, rows));
            let _ =
                terminal.process("가나다abc라\r\n\x1b[2J\x1b[H한글\x1b[1;2H\x1b[K끝".as_bytes());
            let Screen { size, cursor, .. } = terminal.snapshot();
            assert!(cursor.col < size.cols() && cursor.row < size.rows());
        }
        assert_eq!(terminal.size(), size(80, 24));
    }
}
