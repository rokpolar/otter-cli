//! 서버가 보낸 바이트는 무엇이든 화면 해석기를 거친다. 릴리스 빌드에서는 패닉이 곧 앱 종료이므로,
//! 어떤 출력과 크기 변경이 섞여도 패닉 없이 규칙에 맞는 화면이 나와야 한다.

use otter_client_core::{TermSize, Terminal};

/// 실패를 그대로 재현할 수 있는 xorshift 난수.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, limit: u64) -> u64 {
        (self.next() >> 16) % limit
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len() as u64) as usize]
    }
}

/// 의미 있는 시퀀스가 자주 나오도록 문법에 맞춘 조각을 이어 붙인다.
fn output(rng: &mut Rng) -> Vec<u8> {
    let mut bytes = Vec::new();
    for _ in 0..rng.below(24) {
        match rng.below(8) {
            0 | 1 => {
                let text = [
                    "한",
                    "글",
                    "x",
                    "abc",
                    "🦦",
                    "e\u{301}",
                    "\u{200d}",
                    "\u{ad}",
                    "❤",
                    "\u{fe0f}",
                    "1\u{fe0f}\u{20e3}",
                ];
                for _ in 0..rng.below(12) {
                    bytes.extend(rng.pick(&text).bytes());
                }
            }
            2 => bytes.extend(
                rng.pick(&["\r\n", "\n", "\t", "\x08", "\x0b", "\r"])
                    .bytes(),
            ),
            3 => bytes.extend(
                rng.pick(&["\x1b7", "\x1b8", "\x1bM", "\x1bc", "\x1b=", "\x1bD"])
                    .bytes(),
            ),
            4 => {
                let mode = rng.pick(&["6", "7", "25", "47", "1047", "1048", "1049", "2004"]);
                let set = rng.pick(&["h", "l"]);
                bytes.extend(format!("\x1b[?{mode}{set}").bytes());
            }
            5 | 6 => {
                let number = |rng: &mut Rng| {
                    rng.pick(&["", "0", "1", "2", "3", "5", "24", "65535", "99999"])
                };
                let (a, b) = (number(rng), number(rng));
                let command = rng.pick(b"@ABCDEFGHJKLMPSTXdrmnct`aefgsu");
                bytes.extend(format!("\x1b[{a};{b}{}", char::from(command)).bytes());
            }
            _ => bytes.extend((0..rng.below(8)).map(|_| rng.next() as u8)),
        }
    }
    bytes
}

#[test]
fn no_output_or_resize_can_break_the_screen() {
    let sides = [1, 2, 3, 5, 24];
    for seed in 1..=2_000u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let size = |rng: &mut Rng| TermSize::new(rng.pick(&sides), rng.pick(&sides)).unwrap();
        let mut terminal = Terminal::new(size(&mut rng), rng.pick(&[0, 1, 7]));
        for _ in 0..20 {
            match rng.below(5) {
                0 => terminal.resize(size(&mut rng)),
                1 => {
                    terminal.scroll_to(rng.pick(&[0, 1, 5, usize::MAX]));
                }
                _ => {
                    let _ = terminal.process(&output(&mut rng));
                }
            }
            let screen = terminal.snapshot();
            assert_eq!(screen.size, terminal.size());
            assert!(screen.cursor.row < screen.size.rows(), "seed {seed}");
            assert!(screen.cursor.col < screen.size.cols(), "seed {seed}");
        }
    }
}
