//! The geometry of the candidate window (docs/spec/windows-tip.md §4.3 and §3.13's candidate window section): sizes at a DPI, the window's width
//! for the text it holds, and where the window goes next to the composition. Pure integer functions with saturating arithmetic: no Windows
//! types, so the unit tests run on every platform, and no value from the host or the app (a text rectangle of `i32::MIN` included) can overflow.
//!
//! Every pixel size below is the Microsoft Zhuyin's, measured at 100% in docs/spec/windows-tip.md §4.3 and scaled with the window's DPI; a row of that
//! table that was not measured says so.
#![cfg_attr(not(windows), allow(dead_code))]

/// A rectangle in physical screen pixels: `right` and `bottom` are exclusive, like `RECT`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// §4.3 "邊框": 1 px at 100%.
const BORDER: i32 = 1;
/// §4.3 "邊框到內容的留白": 4 px at 100%, above the first row and on both sides. The window's height 294 = 2 × 1 + 4 + 9 × 32 leaves none below.
const PADDING: i32 = 4;
/// §4.3 "每列間距": 32 px at 100%.
const ROW: i32 = 32;
/// §4.3 "選取列的底色塊": 28 px high (2 above and 2 below inside its row), as wide as the window less the border and padding on both sides.
const BLOCK_H: i32 = 28;
/// §4.3 "選取條": 3 px wide and 14 px high at 100% (the height measured in the test VM's 24-bit capture of Microsoft Zhuyin, Notepad, light and
/// dark), centred in the block. The block's corners (4 px) are not measured: a guess to be corrected by the side-by-side screenshots.
const BAR_W: i32 = 3;
const BAR_H: i32 = 14;
const BLOCK_RADIUS: i32 = 4;
/// §4.3 "外框圓角": about 8 px (not measured at 150%: it scales).
const WINDOW_RADIUS: i32 = 8;
/// Where the number and the text start inside the block, and the space kept right of the text. §4.3 has no column positions: a guess that fits
/// a 3-px bar, a one-digit number and a 132-px block holding a four-character word.
const NUMBER_X: i32 = 12;
const TEXT_X: i32 = 36;
const TEXT_PAD_RIGHT: i32 = 12;
/// Font sizes at 100%. §4.3 gives none either; the candidate text fills most of the 28-px block and the number is a little smaller.
const FONT_PX: i32 = 16;
const NUMBER_FONT_PX: i32 = 14;
/// Horizontal prediction bar cell metrics at 100% (scaled with DPI).
const HORIZ_CELL_PAD_X: i32 = 8;
const HORIZ_NUM_W: i32 = 16;
const HORIZ_NUM_GAP: i32 = 4;
const HORIZ_CELL_GAP: i32 = 4;
/// §4.3 "候選窗外框" width without the bottom row: 142 px at 100% (96 dpi) and 215 px at 150% (144 dpi); the width of the other DPIs is on the line
/// between those two points (extended past them). 150% is not 1.5 × 142: the measured window is 2 px wider.
const MIN_W_100: i64 = 142;
const MIN_W_150: i64 = 215;
const DPI_100: i64 = 96;
const DPI_150: i64 = 144;

/// Pure visual mode determined strictly from `(candidate_vertical, candidate_selected)` (WIN-W2 §1.3).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Standard candidate window (`candidate_vertical == 1 && candidate_selected >= 0`).
    CandidateWindow,
    /// Vertical prediction row (`candidate_vertical == 2`), passive (`selected == None`) or entered (`selected == Some(i)`).
    VerticalPred,
    /// Horizontal prediction row (`candidate_vertical == 0`), passive (`selected == None`) or entered (`selected == Some(i)`).
    HorizontalPred,
}

/// Derives visual mode and optional 0-based selection index from an `Out`.
pub fn mode_of(out: &shanjie_win_proto::Out) -> Option<(Mode, Option<usize>)> {
    if out.candidates.is_empty() {
        return None;
    }
    if out.candidate_selected == -1 {
        let mode = if out.candidate_vertical == 0 { Mode::HorizontalPred } else { Mode::VerticalPred };
        return Some((mode, None));
    }
    let sel = usize::try_from(out.candidate_selected).ok()?;
    let mode = match out.candidate_vertical {
        0 => Mode::HorizontalPred,
        2 => Mode::VerticalPred,
        _ => Mode::CandidateWindow,
    };
    Some((mode, Some(sel)))
}

/// A DPI the code will lay out for: Windows reports 96 (100%) to a few hundred; anything else is a failed query.
pub fn sane_dpi(dpi: u32) -> u32 {
    if (96..=768).contains(&dpi) {
        dpi
    } else {
        96
    }
}

/// `px` at 100% scaled to `dpi`, rounded half up: 1 → 2 and 4 → 6 and 28 → 42 and 32 → 48 at 150%, the §4.3 150% column.
pub fn scale(px: i32, dpi: u32) -> i32 {
    ((i64::from(px) * i64::from(dpi) + 48) / 96) as i32
}

/// The sizes of one window at one DPI.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Metrics {
    pub border: i32,
    pub padding: i32,
    pub row: i32,
    pub block_h: i32,
    pub bar_w: i32,
    pub bar_h: i32,
    pub block_radius: i32,
    pub window_radius: i32,
    pub number_x: i32,
    pub text_x: i32,
    pub text_pad_right: i32,
    pub font_px: i32,
    pub number_font_px: i32,
    pub min_width: i32,
    pub horiz_cell_pad_x: i32,
    pub horiz_num_w: i32,
    pub horiz_num_gap: i32,
    pub horiz_cell_gap: i32,
}

impl Metrics {
    pub fn new(dpi: u32) -> Self {
        let dpi = sane_dpi(dpi);
        let d = i64::from(dpi);
        let min_width = MIN_W_100 + (d - DPI_100) * (MIN_W_150 - MIN_W_100) / (DPI_150 - DPI_100);
        Self {
            border: scale(BORDER, dpi),
            padding: scale(PADDING, dpi),
            row: scale(ROW, dpi),
            block_h: scale(BLOCK_H, dpi),
            bar_w: scale(BAR_W, dpi),
            bar_h: scale(BAR_H, dpi),
            block_radius: scale(BLOCK_RADIUS, dpi),
            window_radius: scale(WINDOW_RADIUS, dpi),
            number_x: scale(NUMBER_X, dpi),
            text_x: scale(TEXT_X, dpi),
            text_pad_right: scale(TEXT_PAD_RIGHT, dpi),
            font_px: scale(FONT_PX, dpi),
            number_font_px: scale(NUMBER_FONT_PX, dpi),
            min_width: min_width as i32,
            horiz_cell_pad_x: scale(HORIZ_CELL_PAD_X, dpi),
            horiz_num_w: scale(HORIZ_NUM_W, dpi),
            horiz_num_gap: scale(HORIZ_NUM_GAP, dpi),
            horiz_cell_gap: scale(HORIZ_CELL_GAP, dpi),
        }
    }

    /// The window's height for `rows` candidates: the two borders, the padding above the first row and the rows (294 for nine at 100%, 442 at 150%).
    pub fn height(&self, rows: usize) -> i32 {
        let rows = i32::try_from(rows).unwrap_or(i32::MAX);
        self.border.saturating_mul(2).saturating_add(self.padding).saturating_add(self.row.saturating_mul(rows))
    }

    /// The border and padding on one side of the content.
    fn inset(&self) -> i32 {
        self.border + self.padding
    }

    /// The window's width for a widest candidate `text_w` px wide, in a work area `work_w` px wide: room for the number column, the text and the
    /// right margin, not narrower than the measured window, not wider than half the work area.
    pub fn width(&self, text_w: i32, work_w: i32) -> i32 {
        let natural = self.inset().saturating_mul(2).saturating_add(self.text_x).saturating_add(text_w.max(0)).saturating_add(self.text_pad_right);
        natural.max(self.min_width).min((work_w / 2).max(1))
    }

    /// The width left for the text of a window `width` wide (the part the layout is allowed to fill before it is trimmed).
    pub fn text_width(&self, width: i32) -> i32 {
        width.saturating_sub(self.inset().saturating_mul(2)).saturating_sub(self.text_x).saturating_sub(self.text_pad_right).max(0)
    }

    /// The top of row `i` (the row is `row` high, full width inside the border).
    pub fn row_top(&self, i: usize) -> i32 {
        let i = i32::try_from(i).unwrap_or(i32::MAX);
        self.inset().saturating_add(self.row.saturating_mul(i))
    }

    /// The selection block of row `i` in a window `width` wide: centred in the row, inside the border and padding.
    pub fn block(&self, i: usize, width: i32) -> Rect {
        let top = self.row_top(i).saturating_add((self.row - self.block_h) / 2);
        Rect { left: self.inset(), top, right: width.saturating_sub(self.inset()), bottom: top.saturating_add(self.block_h) }
    }

    /// The height of a horizontal single-row prediction bar: symmetric inset on top and bottom around `block_h`.
    pub fn horiz_height(&self) -> i32 {
        self.inset().saturating_mul(2).saturating_add(self.block_h)
    }
}

/// Geometry of a single cell in a horizontal prediction bar (`candidate_vertical == 0`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct HorizCell {
    pub block: Rect,
    /// Client X of the label (`⇥` on cell 0 when passive, `1`–`9` on every cell when entered), or `None` for unlabelled passive cells.
    pub label_x: Option<i32>,
    /// Client X where the candidate text begins.
    pub text_x: i32,
    /// Maximum width reserved for the candidate text.
    pub text_w: i32,
}

/// Computes `(width, height, cell_blocks)` for a vertical candidate window or vertical prediction row.
pub fn layout_vertical(m: &Metrics, count: usize, widest_text_w: i32, work_w: i32) -> (i32, i32, Vec<Rect>) {
    let width = m.width(widest_text_w, work_w);
    let height = m.height(count);
    let cells = (0..count).map(|i| m.block(i, width)).collect();
    (width, height, cells)
}

/// Computes `(width, height, cells)` for a horizontal prediction bar (`candidate_vertical == 0`).
/// Passive mode (`entered == false`) reserves label room ONLY on cell 0 (`⇥`); entered mode (`entered == true`)
/// reserves label room (`1`–`9`) on every cell. Total width is bounded by `max(1, work_w * 3 / 4)`.
pub fn layout_horizontal(m: &Metrics, text_widths: &[i32], entered: bool, work_w: i32) -> (i32, i32, Vec<HorizCell>) {
    let height = m.horiz_height();
    let count = text_widths.len();
    if count == 0 {
        return (m.min_width.min(work_w.max(1)), height, Vec::new());
    }
    let inset = m.inset();
    let max_win_w = (i64::from(work_w.max(1)) * 3 / 4).max(1).min(i64::from(i32::MAX)) as i32;
    let gaps = i32::try_from(count.saturating_sub(1)).unwrap_or(i32::MAX);
    let avail_cells = max_win_w.saturating_sub(inset.saturating_mul(2)).saturating_sub(m.horiz_cell_gap.saturating_mul(gaps)).max(0);

    let label_room = m.horiz_num_w.saturating_add(m.horiz_num_gap);
    let cell_overhead = |i: usize| -> i32 {
        let base = m.horiz_cell_pad_x.saturating_mul(2);
        if i == 0 || entered {
            base.saturating_add(label_room)
        } else {
            base
        }
    };
    let total_overhead: i64 = (0..count).map(|i| i64::from(cell_overhead(i))).sum();
    let text_budget = i64::from(avail_cells).saturating_sub(total_overhead).max(0);
    let clamped_tw: Vec<i32> = text_widths.iter().map(|&w| w.max(0)).collect();
    let total_tw: i64 = clamped_tw.iter().map(|&w| i64::from(w)).sum();

    // Water-filling cap when total text exceeds budget so short candidates stay untruncated.
    let cap: i32 = if total_tw <= text_budget {
        i32::MAX
    } else {
        let mut lo = 0i32;
        let mut hi = clamped_tw.iter().copied().max().unwrap_or(0);
        while lo < hi {
            let mid = lo + (hi - lo + 1) / 2;
            let sum: i64 = clamped_tw.iter().map(|&w| i64::from(w.min(mid))).sum();
            if sum <= text_budget {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        lo
    };

    let mut cells = Vec::with_capacity(count);
    let mut x = inset;
    let top = inset;
    let bottom = inset.saturating_add(m.block_h);
    for (i, &raw_tw) in clamped_tw.iter().enumerate() {
        let has_label = i == 0 || entered;
        let text_w = raw_tw.min(cap);
        let overhead = cell_overhead(i);
        let cell_w = overhead.saturating_add(text_w);
        let label_x = has_label.then(|| x.saturating_add(m.horiz_cell_pad_x));
        let text_x = x.saturating_add(m.horiz_cell_pad_x).saturating_add(if has_label { label_room } else { 0 });
        cells.push(HorizCell {
            block: Rect { left: x, top, right: x.saturating_add(cell_w), bottom },
            label_x,
            text_x,
            text_w,
        });
        x = x.saturating_add(cell_w).saturating_add(m.horiz_cell_gap);
    }
    let width = cells.last().map_or(inset.saturating_mul(2), |c| c.block.right.saturating_add(inset));
    (width, height, cells)
}

/// Returns the 0-based index of the cell rectangle containing `(x, y)` in window client coordinates.
pub fn hit_test(cells: &[Rect], x: i32, y: i32) -> Option<usize> {
    cells.iter().position(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
}

/// Where the window's top-left corner goes: at the bottom-left of the composition `comp`; when it does not fit below inside `work` (the work area of
/// the monitor), above the composition, its bottom at the composition's top; never above the top of `work`; pushed left when it runs out on the
/// right, then right when out on the left, so it starts inside `work` (the left edge wins when the window is wider than the work area).
/// Saturating arithmetic only.
pub fn place(comp: Rect, w: i32, h: i32, work: Rect) -> (i32, i32) {
    let y = if comp.bottom.saturating_add(h) <= work.bottom { comp.bottom } else { comp.top.saturating_sub(h) }.max(work.top);
    let x = if comp.left.saturating_add(w) > work.right { work.right.saturating_sub(w) } else { comp.left };
    (x.max(work.left), y)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect { left, top, right, bottom }
    }

    #[test]
    fn the_sizes_at_100_and_150_percent_are_the_measured_ones() {
        let m = Metrics::new(96);
        assert!((m.border, m.padding, m.row, m.block_h, m.bar_w, m.window_radius) == (1, 4, 32, 28, 3, 8));
        assert!(m.height(9) == 294 && m.min_width == 142, "142 x 294 without the bottom row");
        let m = Metrics::new(144);
        assert!((m.border, m.padding, m.row, m.block_h) == (2, 6, 48, 42));
        assert!(m.height(9) == 442 && m.min_width == 215, "215 x 442 without the bottom row");
        // The block of the first row at 100%: 132 wide (142 less 1 + 4 on both sides), 28 high, 2 below the padding.
        let b = Metrics::new(96).block(0, 142);
        assert!(b == r(5, 7, 137, 35), "block {b:?}");
        let b = Metrics::new(96).block(8, 142);
        assert!(b.bottom == 5 + 8 * 32 + 2 + 28 && b.bottom + 2 + 1 == 294, "the last block ends 2 px and the border above the bottom edge");
    }

    #[test]
    fn other_dpis_scale_and_a_failed_query_is_100_percent() {
        for dpi in [96, 120, 144, 168, 192, 288] {
            let m = Metrics::new(dpi);
            assert!(m.row == scale(32, dpi) && m.height(1) < m.height(9) && m.min_width >= 142, "dpi {dpi}");
        }
        assert!(Metrics::new(192).min_width == 288 && Metrics::new(120).min_width == 142 + 24 * 73 / 48);
        for dpi in [0, 1, 95, 769, u32::MAX] {
            assert!(Metrics::new(dpi) == Metrics::new(96), "dpi {dpi}");
        }
        assert!(scale(0, 96) == 0 && scale(1, 144) == 2 && scale(4, 144) == 6 && scale(28, 144) == 42 && scale(32, 144) == 48);
    }

    #[test]
    fn the_width_follows_the_text_between_the_measured_width_and_half_the_work_area() {
        let m = Metrics::new(96);
        assert!(m.width(0, 1920) == 142 && m.width(40, 1920) == 142, "short text keeps the measured width");
        // 2 x (1 + 4) + 36 + text + 12.
        assert!(m.width(200, 1920) == 10 + 36 + 200 + 12);
        assert!(m.width(5000, 1920) == 960, "half of the work area");
        assert!(m.width(i32::MAX, 1920) == 960 && m.width(-5, 1920) == 142);
        assert!(m.width(40, 0) == 1 && m.width(40, i32::MIN) == 1, "a broken work area never gives zero or less");
        let w = m.width(200, 1920);
        assert!(m.text_width(w) == 200 && m.text_width(0) == 0 && m.text_width(i32::MIN) == 0);
    }

    #[test]
    fn rows_beyond_the_count_do_not_overflow() {
        let m = Metrics::new(96);
        assert!(m.height(0) == 6 && m.height(1) == 38);
        let _ = (m.height(usize::MAX), m.row_top(usize::MAX), m.block(usize::MAX, i32::MAX), m.block(0, i32::MIN), m.width(i32::MAX, i32::MAX));
    }

    #[test]
    fn the_window_goes_below_the_composition_left_aligned() {
        let work = r(0, 0, 1920, 1080);
        // A composition from (100, 200) to (160, 224), the window 142 x 294.
        assert!(place(r(100, 200, 160, 224), 142, 294, work) == (100, 224));
    }

    #[test]
    fn the_window_goes_above_when_it_does_not_fit_below() {
        let work = r(0, 0, 1920, 1080);
        // 800 + 24 + 294 > 1080: above, its bottom at the composition's top.
        assert!(place(r(100, 800, 160, 824), 142, 294, work) == (100, 800 - 294));
        // Exactly touching the bottom still fits below.
        assert!(place(r(100, 762, 160, 786), 142, 294, work) == (100, 786));
        assert!(place(r(100, 763, 160, 787), 142, 294, work).1 == 763 - 294);
        // Neither side fits: the top of the work area.
        assert!(place(r(100, 100, 160, 124), 142, 2000, work) == (100, 0));
        // A work area that does not start at 0 (a second monitor above or to the left).
        let work = r(-1920, -1080, 0, 0);
        assert!(place(r(-500, -30, -440, -6), 142, 294, work) == (-500, -30 - 294));
    }

    #[test]
    fn the_window_is_pushed_inside_the_work_area_sideways() {
        let work = r(0, 0, 1920, 1080);
        assert!(place(r(1900, 200, 1910, 224), 142, 294, work) == (1920 - 142, 224), "pushed left at the right edge");
        assert!(place(r(-50, 200, -40, 224), 142, 294, work) == (0, 224), "pushed right at the left edge");
        assert!(place(r(100, 200, 160, 224), 3000, 294, work).0 == 0, "wider than the work area: the left edge wins");
    }

    #[test]
    fn extreme_rectangles_and_work_areas_never_panic() {
        let ext = [i32::MIN, i32::MIN + 1, -1, 0, 1, i32::MAX - 1, i32::MAX];
        for &a in &ext {
            for &b in &ext {
                for &c in &ext {
                    let comp = r(a, b, c, a);
                    let work = r(b, c, a, b);
                    for (w, h) in [(0, 0), (142, 294), (i32::MAX, i32::MAX), (i32::MIN, i32::MIN), (1, i32::MAX)] {
                        let _ = place(comp, w, h, work);
                    }
                }
            }
        }
        // Real work, whatever the composition rectangle says: a result inside the work area when the window fits in it.
        let work = r(0, 0, 1920, 1080);
        for &a in &ext {
            let (x, y) = place(r(a, a, a, a), 142, 294, work);
            assert!(x >= 0 && x + 142 <= 1920 && y >= 0, "left {a}: ({x}, {y})");
        }
    }

    #[test]
    fn mode_of_distinguishes_window_and_vertical_or_horizontal_prediction_rows() {
        let base = shanjie_win_proto::Out {
            config_gen: 1,
            ran: true,
            core_error: false,
            took_over: false,
            handled: true,
            pending: false,
            pred_pending: false,
            commit: vec![],
            preedit: vec![0x4F60],
            cursor_utf16: 1,
            candidate_selected: -1,
            candidate_first: 0,
            candidate_total: 2,
            candidate_vertical: 2,
            candidate_columns: 0,
            english_run_utf16_start: 0,
            english_run_utf16_len: 0,
            active_span_utf16_start: 0,
            active_span_utf16_len: 0,
            candidates: vec![vec![0x597D], vec![0x5011]],
        };
        assert_eq!(mode_of(&base), Some((Mode::VerticalPred, None)));
        assert_eq!(mode_of(&shanjie_win_proto::Out { candidate_vertical: 0, ..base.clone() }), Some((Mode::HorizontalPred, None)));
        assert_eq!(mode_of(&shanjie_win_proto::Out { candidate_selected: 1, candidate_vertical: 2, ..base.clone() }), Some((Mode::VerticalPred, Some(1))));
        assert_eq!(mode_of(&shanjie_win_proto::Out { candidate_selected: 0, candidate_vertical: 0, ..base.clone() }), Some((Mode::HorizontalPred, Some(0))));
        assert_eq!(mode_of(&shanjie_win_proto::Out { candidate_selected: 0, candidate_vertical: 1, ..base.clone() }), Some((Mode::CandidateWindow, Some(0))));
        assert_eq!(mode_of(&shanjie_win_proto::Out { candidates: vec![], candidate_total: 0, candidate_vertical: 0, ..base }), None);
    }

    #[test]
    fn vertical_prediction_layout_and_hit_test() {
        let m = Metrics::new(96);
        let (w, h, cells) = layout_vertical(&m, 4, 48, 1920);
        assert_eq!(w, 142);
        assert_eq!(h, m.height(4));
        assert_eq!(cells.len(), 4);
        for (i, c) in cells.iter().enumerate() {
            assert_eq!(*c, m.block(i, w));
            let mid_x = (c.left + c.right) / 2;
            let mid_y = (c.top + c.bottom) / 2;
            assert_eq!(hit_test(&cells, mid_x, mid_y), Some(i));
            assert_eq!(hit_test(&cells, c.left, c.top), Some(i));
            assert_eq!(hit_test(&cells, c.right, c.top), None, "right edge is exclusive");
            assert_eq!(hit_test(&cells, c.left, c.bottom), None, "bottom edge is exclusive");
        }
        assert_eq!(hit_test(&cells, 0, 0), None, "border/padding outside cells");
    }

    #[test]
    fn horizontal_prediction_layout_passive_vs_entered_and_hit_test() {
        let m = Metrics::new(96);
        let tw = [32, 48, 32];
        // Passive: only cell 0 reserves label room (for ⇥); cells 1.. have label_x == None.
        let (pw, ph, pcells) = layout_horizontal(&m, &tw, false, 1920);
        assert_eq!(ph, m.horiz_height());
        assert_eq!(ph, 38);
        assert_eq!(pcells.len(), 3);
        assert!(pcells[0].label_x.is_some());
        assert!(pcells[1].label_x.is_none());
        assert!(pcells[2].label_x.is_none());
        assert!(pcells[0].text_x > pcells[0].label_x.unwrap());
        assert!(pw > pcells[2].block.right);

        // Entered: every cell reserves label room (1..9), cell 0 keeps identical text_x so cell 0 does not jump!
        let (ew, eh, ecells) = layout_horizontal(&m, &tw, true, 1920);
        assert_eq!(eh, ph);
        assert!(ew > pw, "entered cells 1.. carry number slots");
        assert_eq!(ecells[0].text_x, pcells[0].text_x, "cell 0 text stays aligned between passive and entered");
        for (i, c) in ecells.iter().enumerate() {
            assert!(c.label_x.is_some());
            assert_eq!(c.text_w, tw[i]);
        }

        // Hit-test across all horizontal cells and gaps.
        let rects: Vec<Rect> = pcells.iter().map(|c| c.block).collect();
        for (i, b) in rects.iter().enumerate() {
            assert_eq!(hit_test(&rects, b.left + 1, b.top + 1), Some(i));
        }
        assert_eq!(hit_test(&rects, rects[0].right, rects[0].top + 1), None, "gap between cells hits nothing");

        // Placement works for horizontal bar at bottom and flips above near bottom of work area.
        let work = r(0, 0, 1920, 1080);
        assert_eq!(place(r(100, 200, 160, 224), pw, ph, work), (100, 224));
        assert_eq!(place(r(100, 1050, 160, 1074), pw, ph, work), (100, 1050 - ph));

        // Very long candidates cap within 3/4 of work area without overflow.
        let (cw, _, ccells) = layout_horizontal(&m, &[2000, 32, 2000], true, 1920);
        assert!(cw <= 1920 * 3 / 4);
        assert_eq!(ccells[1].text_w, 32, "short candidate keeps its full width under water-filling");
    }
}
