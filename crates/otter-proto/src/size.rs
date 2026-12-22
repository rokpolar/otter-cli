/// 터미널 크기. 항상 1 이상이고 상한 안에 있다.
///
/// 서버의 PTY와 태블릿의 화면이 같은 규칙으로 크기를 정해야 줄바꿈 위치가 어긋나지 않는다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TermSize {
    cols: u16,
    rows: u16,
}

impl TermSize {
    /// 한 변의 상한.
    pub const MAX_SIDE: u16 = 1000;
    /// 전체 칸 수의 상한. 넘으면 줄 수를 줄인다.
    pub const MAX_CELLS: u32 = 250_000;

    /// 상한에 맞춰 줄인 크기. 레이아웃이 끝나기 전처럼 0이 섞여 있으면 `None`.
    pub fn new(cols: u16, rows: u16) -> Option<Self> {
        if cols == 0 || rows == 0 {
            return None;
        }
        let cols = cols.min(Self::MAX_SIDE);
        let max_rows = Self::MAX_CELLS / u32::from(cols);
        let rows = u32::from(rows.min(Self::MAX_SIDE)).min(max_rows) as u16;
        Some(Self { cols, rows })
    }

    pub fn cols(self) -> u16 {
        self.cols
    }

    pub fn rows(self) -> u16 {
        self.rows
    }
}

impl Default for TermSize {
    /// 크기를 모를 때 쓰는 80×24.
    fn default() -> Self {
        Self { cols: 80, rows: 24 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_limited_by_side_and_by_cells() {
        let size = |cols, rows| TermSize::new(cols, rows).map(|size| (size.cols, size.rows));
        assert_eq!(size(0, 24), None);
        assert_eq!(size(80, 0), None);
        assert_eq!(size(1, 1), Some((1, 1)));
        assert_eq!(size(500, 500), Some((500, 500)));
        assert_eq!(size(1500, 50), Some((1000, 50)));
        assert_eq!(size(1, u16::MAX), Some((1, 1000)));
        assert_eq!(size(u16::MAX, u16::MAX), Some((1000, 250)));
    }
}
