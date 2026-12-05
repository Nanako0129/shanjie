//! The geometry of the candidate window and prediction bar (docs/spec/windows-tip.md §4.3, §3.15; WIN-W8 §1.2, §1.3):
//! sizes at a DPI, four candidate geometries (vertical 1×9, vertical 3×9 expand, horizontal 1×9, horizontal 5×9 expand),
//! prediction bars (vertical & horizontal), footer/scroll controls, hit testing, saturating mouse-wheel stepping,
//! and work-area / 8192 px frame clamping (W8-07). Pure integer functions with saturating arithmetic: no Windows
//! types, so all unit tests run on every platform and no extreme coordinate or delta can overflow.
//!
//! Every pixel size below cites Microsoft Zhuyin measured at 100% / 150% in docs/spec/windows-tip.md §4.3 and scales with DPI.
#![cfg_attr(not(windows), allow(dead_code))]

/// A rectangle in physical screen pixels: `right` and `bottom` are exclusive, like `RECT`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Hard upper bound on any DIB / frame width or height in physical pixels (WIN-W8 §1.2, W8-07).
pub const MAX_FRAME_DIM: i32 = 8192;

/// Win32 `WHEEL_DELTA` (120 units per detent).
pub const WHEEL_DELTA: i32 = 120;

/// §4.3 "邊框": 1 px at 100%, 2 px at 150%.
const BORDER: i32 = 1;
/// §4.3 "邊框到內容的留白": 4 px at 100%, 6 px at 150%.
const PADDING: i32 = 4;
/// §4.3 "每列間距": 32 px at 100%, 48 px at 150%.
const ROW: i32 = 32;
/// §4.3 "選取列的底色塊": 28 px high at 100%, 42 px at 150% (2 above and 2 below inside its row).
const BLOCK_H: i32 = 28;
/// §4.3 "選取條": 3 px wide and 16 px high at 100% (1:1 measured on Win11 25H2 Microsoft Bopomofo: rel_y=27..42 = 16 px), centred in the block.
const BAR_W: i32 = 3;
const BAR_H: i32 = 16;
/// Selection block corner radius at 100% (unmeasured in §4.3; matches Fluent control corners).
const BLOCK_RADIUS: i32 = 4;
/// §4.3 "外框圓角": about 8 px at 100%.
const WINDOW_RADIUS: i32 = 8;
/// §4.3 "底部列上方分隔線": 1 px at 100%, 2 px at 150%.
const FOOTER_DIVIDER_H: i32 = 1;
/// §4.3 "底部列（▲▼、兩個圖示）": 28 px high at 100%, 42 px at 150%.
/// Verification: 2×1 + 4 + 9×32 + 1 + 28 = 323 at 100%; 2×2 + 6 + 9×48 + 2 + 42 = 486 at 150% (exact §4.3 match).
const FOOTER_H: i32 = 28;
/// Footer button box size and horizontal spacing at 100% (fits cleanly inside 28 px footer height).
const FOOTER_BTN_W: i32 = 24;
const FOOTER_BTN_H: i32 = 22;
const FOOTER_BTN_GAP: i32 = 2;
const FOOTER_MARGIN_X: i32 = 6;
/// Right-side multi-page scroll dots rail geometry at 100% (§4.3 "右側有捲動點").
const SCROLL_RAIL_W: i32 = 8;
const SCROLL_DOT_R: i32 = 2;
const SCROLL_DOT_STEP: i32 = 8;
/// Number and text X offsets inside a vertical cell block at 100%
/// (1:1 measured on Win11 25H2 Microsoft Bopomofo: digit rel_x=17..22, Han rel_x=34..45 with 5 px inset -> NUMBER_X=12, TEXT_X=28).
const NUMBER_X: i32 = 12;
const TEXT_X: i32 = 28;
const TEXT_PAD_RIGHT: i32 = 12;
/// Compact horizontal-inside-column offsets for 3×9 expanded vertical columns (3 cols in 306 px => ~98 px per col).
const EXPAND_COL_GAP: i32 = 4;
const EXPAND_NUMBER_X: i32 = 8;
const EXPAND_TEXT_X: i32 = 24;
const EXPAND_TEXT_PAD_RIGHT: i32 = 8;
/// Font sizes at 100% (1:1 measured on Win11 25H2 Microsoft Bopomofo: Han glyph height 12-13 px = 14 px Microsoft JhengHei UI, matching digit height).
const FONT_PX: i32 = 14;
const NUMBER_FONT_PX: i32 = 14;
/// Horizontal bar cell metrics at 100% (scaled with DPI).
const HORIZ_CELL_PAD_X: i32 = 8;
const HORIZ_NUM_W: i32 = 16;
const HORIZ_NUM_GAP: i32 = 4;
const HORIZ_CELL_GAP: i32 = 4;
/// Minimum cell width per column in horizontal 5×9 expanded grid at 100%.
const HORIZ_GRID_MIN_COL_W: i32 = 52;
/// §4.3 "候選窗外框" width: 142 px at 100% (96 dpi) and 215 px at 150% (144 dpi).
const MIN_W_100: i64 = 142;
const MIN_W_150: i64 = 215;
/// §4.3 "展開成三欄後的寬": 306 px at 100% (96 dpi) and 461 px at 150% (144 dpi).
const EXPAND_MIN_W_100: i64 = 306;
const EXPAND_MIN_W_150: i64 = 461;
const DPI_100: i64 = 96;
const DPI_150: i64 = 144;

/// Pure visual mode determined strictly from `(candidate_vertical, candidate_columns, candidate_selected)` (WIN-W2 §1.3, WIN-W8 §1.2).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Vertical 1×9 candidate window (`candidate_vertical == 1 && candidate_columns == 0 && candidate_selected >= 0`).
    VerticalCand,
    /// Vertical 3×9 expanded candidate window (`candidate_vertical == 1 && candidate_columns == 3 && candidate_selected >= 0`, up to 27 items).
    VerticalCandExpand,
    /// Horizontal 1×9 candidate window (`candidate_vertical == 0 && candidate_columns == 0 && candidate_selected >= 0`; also entered horizontal prediction row).
    HorizontalCand,
    /// Horizontal 5×9 expanded candidate grid (`candidate_vertical == 0 && candidate_columns == 9 && candidate_selected >= 0`, up to 45 items).
    HorizontalCandExpand,
    /// Vertical prediction row (`candidate_vertical == 2`), passive (`selected == None`) or entered (`selected == Some(i)`).
    VerticalPred,
    /// Passive horizontal prediction row (`candidate_vertical == 0 && candidate_selected == -1`).
    HorizontalPred,
}

impl Mode {
    /// True for any of the 4 candidate window geometries (as opposed to passive/vertical prediction bars).
    pub fn is_candidate_window(self) -> bool {
        matches!(self, Mode::VerticalCand | Mode::VerticalCandExpand | Mode::HorizontalCand | Mode::HorizontalCandExpand)
    }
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
        0 => {
            if out.candidate_columns == 9 {
                Mode::HorizontalCandExpand
            } else {
                Mode::HorizontalCand
            }
        }
        2 => Mode::VerticalPred,
        _ => {
            if out.candidate_columns == 3 {
                Mode::VerticalCandExpand
            } else {
                Mode::VerticalCand
            }
        }
    };
    Some((mode, Some(sel)))
}

/// Interactive hit-test targets inside the candidate window (W8-02).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HitTarget {
    Item(usize),
    PrevPage,
    NextPage,
    Expand,
    Settings,
}

/// One hit-testable rectangle paired with its `HitTarget`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct HitRegion {
    pub rect: Rect,
    pub target: HitTarget,
}

/// Footer / control eligibility derived strictly from `(mode, candidate_first, candidate_total, key_scheme, show_settings)` (WIN-W8 §1.2, W8-01).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FooterSpec {
    pub multi_page: bool,
    /// True => `▲▼` (vertical collapsed); False => `◀▶` (horizontal or expanded).
    pub arrows_vertical: bool,
    /// Strict rule: vertical requires `key_scheme == 1 && !expanded && candidate_total > 9`;
    /// horizontal requires `!expanded && candidate_total > 9`; false in all other modes.
    pub can_expand: bool,
    /// True ONLY when caller process token passes W8-01 `launch_settings` allowlist.
    pub show_settings: bool,
    pub page_index: usize,
    pub page_count: usize,
}

impl FooterSpec {
    pub fn from_parts(mode: Mode, candidate_first: u32, candidate_total: u32, key_scheme: u8, show_settings: bool) -> Self {
        let page_size: usize = match mode {
            Mode::VerticalCandExpand => 27,
            Mode::HorizontalCandExpand => 45,
            _ => 9,
        };
        let total = candidate_total as usize;
        let page_count = total.div_ceil(page_size).max(1);
        let page_index = ((candidate_first as usize) / page_size).min(page_count - 1);
        let multi_page = total > page_size;
        let can_expand = match mode {
            Mode::VerticalCand => key_scheme == 1 && total > 9,
            Mode::HorizontalCand => total > 9,
            _ => false,
        };
        let arrows_vertical = matches!(mode, Mode::VerticalCand);
        Self { multi_page, arrows_vertical, can_expand, show_settings, page_index, page_count }
    }
}

/// A DPI the code will lay out for: Windows reports 96 (100%) to a few hundred; anything else is a failed query.
pub fn sane_dpi(dpi: u32) -> u32 {
    if (96..=768).contains(&dpi) {
        dpi
    } else {
        96
    }
}

/// `px` at 100% scaled to `dpi`, rounded half up: 1 → 2, 4 → 6, 28 → 42, 32 → 48 at 150% (§4.3 150% column).
pub fn scale(px: i32, dpi: u32) -> i32 {
    ((i64::from(px) * i64::from(dpi) + 48) / 96) as i32
}

/// Clamps frame dimensions to `[1..=min(work, MAX_FRAME_DIM)]` (W8-07).
pub fn clamp_frame_dim(dim: i32, work_dim: i32) -> i32 {
    let cap = work_dim.max(1).min(MAX_FRAME_DIM);
    dim.clamp(1, cap)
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
    pub footer_divider_h: i32,
    pub footer_h: i32,
    pub footer_btn_w: i32,
    pub footer_btn_h: i32,
    pub footer_btn_gap: i32,
    pub footer_margin_x: i32,
    pub scroll_rail_w: i32,
    pub scroll_dot_r: i32,
    pub scroll_dot_step: i32,
    pub number_x: i32,
    pub text_x: i32,
    pub text_pad_right: i32,
    pub expand_col_gap: i32,
    pub expand_number_x: i32,
    pub expand_text_x: i32,
    pub expand_text_pad_right: i32,
    pub font_px: i32,
    pub number_font_px: i32,
    pub min_width: i32,
    pub expand_min_width: i32,
    pub horiz_cell_pad_x: i32,
    pub horiz_num_w: i32,
    pub horiz_num_gap: i32,
    pub horiz_cell_gap: i32,
    pub horiz_grid_min_col_w: i32,
}

impl Metrics {
    pub fn new(dpi: u32) -> Self {
        let dpi = sane_dpi(dpi);
        let d = i64::from(dpi);
        let min_width = MIN_W_100 + (d - DPI_100) * (MIN_W_150 - MIN_W_100) / (DPI_150 - DPI_100);
        let expand_min_width = EXPAND_MIN_W_100 + (d - DPI_100) * (EXPAND_MIN_W_150 - EXPAND_MIN_W_100) / (DPI_150 - DPI_100);
        Self {
            border: scale(BORDER, dpi),
            padding: scale(PADDING, dpi),
            row: scale(ROW, dpi),
            block_h: scale(BLOCK_H, dpi),
            bar_w: scale(BAR_W, dpi),
            bar_h: scale(BAR_H, dpi),
            block_radius: scale(BLOCK_RADIUS, dpi),
            window_radius: scale(WINDOW_RADIUS, dpi),
            footer_divider_h: scale(FOOTER_DIVIDER_H, dpi),
            footer_h: scale(FOOTER_H, dpi),
            footer_btn_w: scale(FOOTER_BTN_W, dpi),
            footer_btn_h: scale(FOOTER_BTN_H, dpi),
            footer_btn_gap: scale(FOOTER_BTN_GAP, dpi),
            footer_margin_x: scale(FOOTER_MARGIN_X, dpi),
            scroll_rail_w: scale(SCROLL_RAIL_W, dpi),
            scroll_dot_r: scale(SCROLL_DOT_R, dpi).max(1),
            scroll_dot_step: scale(SCROLL_DOT_STEP, dpi),
            number_x: scale(NUMBER_X, dpi),
            text_x: scale(TEXT_X, dpi),
            text_pad_right: scale(TEXT_PAD_RIGHT, dpi),
            expand_col_gap: scale(EXPAND_COL_GAP, dpi),
            expand_number_x: scale(EXPAND_NUMBER_X, dpi),
            expand_text_x: scale(EXPAND_TEXT_X, dpi),
            expand_text_pad_right: scale(EXPAND_TEXT_PAD_RIGHT, dpi),
            font_px: scale(FONT_PX, dpi),
            number_font_px: scale(NUMBER_FONT_PX, dpi),
            min_width: min_width as i32,
            expand_min_width: expand_min_width as i32,
            horiz_cell_pad_x: scale(HORIZ_CELL_PAD_X, dpi),
            horiz_num_w: scale(HORIZ_NUM_W, dpi),
            horiz_num_gap: scale(HORIZ_NUM_GAP, dpi),
            horiz_cell_gap: scale(HORIZ_CELL_GAP, dpi),
            horiz_grid_min_col_w: scale(HORIZ_GRID_MIN_COL_W, dpi),
        }
    }

    /// Height without footer (prediction bars: 294 for 9 rows at 100%, 442 at 150%).
    pub fn height(&self, rows: usize) -> i32 {
        let rows = i32::try_from(rows).unwrap_or(i32::MAX);
        self.border.saturating_mul(2).saturating_add(self.padding).saturating_add(self.row.saturating_mul(rows))
    }

    /// Height with divider + footer bar (§4.3: 323 for 9 rows at 100%, 486 at 150%).
    pub fn height_with_footer(&self, rows: usize) -> i32 {
        self.height(rows).saturating_add(self.footer_divider_h).saturating_add(self.footer_h)
    }

    /// The border and padding on one side of the content.
    pub fn inset(&self) -> i32 {
        self.border.saturating_add(self.padding)
    }

    /// The window's width for a widest candidate `text_w` px wide, in a work area `work_w` px wide:
    /// room for the number column, the text and the right margin, not narrower than `min_width`,
    /// not wider than half the work area (and capped at `MAX_FRAME_DIM`).
    pub fn width(&self, text_w: i32, work_w: i32) -> i32 {
        let natural = self.inset().saturating_mul(2).saturating_add(self.text_x).saturating_add(text_w.max(0)).saturating_add(self.text_pad_right);
        let cap = (work_w / 2).max(1).min(MAX_FRAME_DIM);
        natural.max(self.min_width).min(cap)
    }

    /// The width left for the text of a vertical 1×9 window `width` wide.
    pub fn text_width(&self, width: i32) -> i32 {
        width.saturating_sub(self.inset().saturating_mul(2)).saturating_sub(self.text_x).saturating_sub(self.text_pad_right).max(0)
    }

    /// The top of row `i`.
    pub fn row_top(&self, i: usize) -> i32 {
        let i = i32::try_from(i).unwrap_or(i32::MAX);
        self.inset().saturating_add(self.row.saturating_mul(i))
    }

    /// The selection block of row `i` in a vertical 1×9 window `width` wide.
    pub fn block(&self, i: usize, width: i32) -> Rect {
        let top = self.row_top(i).saturating_add((self.row - self.block_h) / 2);
        Rect { left: self.inset(), top, right: width.saturating_sub(self.inset()), bottom: top.saturating_add(self.block_h) }
    }

    /// The height of a horizontal single-row bar: symmetric inset on top and bottom around `block_h`.
    pub fn horiz_height(&self) -> i32 {
        self.inset().saturating_mul(2).saturating_add(self.block_h)
    }

    /// Compact single-line hint bar size (`"空白：英文斷開"`) at this DPI, bounded to half the work area width and `MAX_FRAME_DIM`.
    pub fn hint_size(&self, text_w: i32, work_w: i32) -> (i32, i32) {
        let h_pad = self.inset().saturating_mul(2).saturating_add(self.text_pad_right.saturating_mul(2));
        let half_work = (work_w / 2).max(1);
        let w = clamp_frame_dim(h_pad.saturating_add(text_w.max(0)).min(half_work), work_w);
        let h = self.border.saturating_mul(2).saturating_add(self.block_h).clamp(1, MAX_FRAME_DIM);
        (w, h)
    }

    /// Compact square size for the `"英"` / `"注"` mode hint popup at this DPI (`28 x 28` at 100%).
    pub fn mode_hint_size(&self) -> (i32, i32) {
        let side = self.block_h.clamp(1, MAX_FRAME_DIM);
        (side, side)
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

/// Geometry of one rendered candidate cell across any of the 4 candidate window geometries.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct GridCell {
    pub block: Rect,
    pub label_x: Option<i32>,
    pub label_w: i32,
    pub label_digit: u8,
    pub text_x: i32,
    pub text_w: i32,
    pub text_top: i32,
    pub text_h: i32,
}

/// Geometry of the footer or inline control strip.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct ControlsLayout {
    pub divider: Option<Rect>,
    pub prev: Option<(Rect, bool)>,
    pub next: Option<(Rect, bool)>,
    pub expand: Option<Rect>,
    pub settings: Option<Rect>,
    pub arrows_vertical: bool,
}

/// Right-side multi-page scroll dots indicator geometry.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct ScrollDotsLayout {
    /// `(center_x, center_y, radius, is_active)` for each dot (empty when single-page).
    pub dots: Vec<(i32, i32, i32, bool)>,
}

/// Full layout output for any of the 4 candidate window modes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CandLayout {
    pub width: i32,
    pub height: i32,
    pub cells: Vec<GridCell>,
    pub controls: ControlsLayout,
    pub scroll: ScrollDotsLayout,
    pub regions: Vec<HitRegion>,
}

fn build_footer_controls(m: &Metrics, width: i32, divider_y: i32, footer: FooterSpec) -> ControlsLayout {
    let divider = Some(Rect {
        left: m.border,
        top: divider_y,
        right: width.saturating_sub(m.border),
        bottom: divider_y.saturating_add(m.footer_divider_h),
    });
    let bar_top = divider_y.saturating_add(m.footer_divider_h);
    let btn_top = bar_top.saturating_add((m.footer_h.saturating_sub(m.footer_btn_h)) / 2);
    let btn_bottom = btn_top.saturating_add(m.footer_btn_h);

    let left_x = m.border.saturating_add(m.footer_margin_x);
    let prev_rect = Rect { left: left_x, top: btn_top, right: left_x.saturating_add(m.footer_btn_w), bottom: btn_bottom };
    let next_x = prev_rect.right.saturating_add(m.footer_btn_gap);
    let next_rect = Rect { left: next_x, top: btn_top, right: next_x.saturating_add(m.footer_btn_w), bottom: btn_bottom };

    let mut right_edge = width.saturating_sub(m.border).saturating_sub(m.footer_margin_x);
    let settings = if footer.show_settings {
        let r = Rect { left: right_edge.saturating_sub(m.footer_btn_w), top: btn_top, right: right_edge, bottom: btn_bottom };
        right_edge = r.left.saturating_sub(m.footer_btn_gap);
        Some(r)
    } else {
        None
    };
    let expand = if footer.can_expand {
        let r = Rect { left: right_edge.saturating_sub(m.footer_btn_w), top: btn_top, right: right_edge, bottom: btn_bottom };
        Some(r)
    } else {
        None
    };

    ControlsLayout {
        divider,
        prev: Some((prev_rect, footer.multi_page)),
        next: Some((next_rect, footer.multi_page)),
        expand,
        settings,
        arrows_vertical: footer.arrows_vertical,
    }
}

fn build_scroll_dots(m: &Metrics, width: i32, list_top: i32, list_bottom: i32, footer: FooterSpec) -> ScrollDotsLayout {
    if !footer.multi_page || footer.page_count <= 1 {
        return ScrollDotsLayout::default();
    }
    let dot_count = footer.page_count.min(5);
    let active_dot = if footer.page_count <= dot_count {
        footer.page_index
    } else {
        (footer.page_index * (dot_count - 1)) / (footer.page_count - 1)
    };
    let cx = width.saturating_sub(m.border).saturating_sub(m.scroll_rail_w / 2).max(m.border);
    let total_h = (dot_count as i32 - 1).saturating_mul(m.scroll_dot_step);
    let mid_y = list_top.saturating_add(list_bottom.saturating_sub(list_top) / 2);
    let start_y = mid_y.saturating_sub(total_h / 2);
    let dots = (0..dot_count)
        .map(|i| (cx, start_y.saturating_add((i as i32).saturating_mul(m.scroll_dot_step)), m.scroll_dot_r, i == active_dot))
        .collect();
    ScrollDotsLayout { dots }
}

fn build_regions(cells: &[GridCell], controls: &ControlsLayout) -> Vec<HitRegion> {
    let mut regions = Vec::with_capacity(cells.len() + 4);
    for (i, c) in cells.iter().enumerate() {
        regions.push(HitRegion { rect: c.block, target: HitTarget::Item(i) });
    }
    if let Some((r, true)) = controls.prev {
        regions.push(HitRegion { rect: r, target: HitTarget::PrevPage });
    }
    if let Some((r, true)) = controls.next {
        regions.push(HitRegion { rect: r, target: HitTarget::NextPage });
    }
    if let Some(r) = controls.expand {
        regions.push(HitRegion { rect: r, target: HitTarget::Expand });
    }
    if let Some(r) = controls.settings {
        regions.push(HitRegion { rect: r, target: HitTarget::Settings });
    }
    regions
}

/// Vertical 1×9 candidate window with footer bar & multi-page scroll dots (§4.3: 142×323 at 100%, 215×486 at 150%).
pub fn layout_vertical_cand(m: &Metrics, count: usize, widest_text_w: i32, footer: FooterSpec, work_w: i32, work_h: i32) -> CandLayout {
    let count = count.min(9);
    let rail = if footer.multi_page { m.scroll_rail_w } else { 0 };
    let width = clamp_frame_dim(m.width(widest_text_w.saturating_add(rail), work_w), work_w);
    let height = clamp_frame_dim(m.height_with_footer(count), work_h);
    let right_limit = width.saturating_sub(m.inset()).saturating_sub(rail);
    let mut cells = Vec::with_capacity(count);
    for i in 0..count {
        let mut block = m.block(i, width);
        block.right = block.right.min(right_limit).max(block.left);
        let text_w = block.right.saturating_sub(block.left).saturating_sub(m.text_x).saturating_sub(m.text_pad_right).max(0);
        cells.push(GridCell {
            block,
            label_x: Some(block.left.saturating_add(m.number_x)),
            label_w: m.text_x.saturating_sub(m.number_x).max(0),
            label_digit: (i + 1) as u8,
            text_x: block.left.saturating_add(m.text_x),
            text_w,
            text_top: m.row_top(i),
            text_h: m.row,
        });
    }
    let divider_y = m.inset().saturating_add(m.row.saturating_mul(count as i32));
    let controls = build_footer_controls(m, width, divider_y, footer);
    let scroll = build_scroll_dots(m, width, m.inset(), divider_y, footer);
    let regions = build_regions(&cells, &controls);
    CandLayout { width, height, cells, controls, scroll, regions }
}

/// Vertical 3×9 expanded candidate window (column-major, up to 27 items, §4.3: 306×323 at 100%, 461×486 at 150%).
pub fn layout_vertical_expand(m: &Metrics, count: usize, selected: Option<usize>, widest_text_w: i32, footer: FooterSpec, work_w: i32, work_h: i32) -> CandLayout {
    let count = count.min(27);
    let cols = 3usize;
    let rows = count.min(9).max(1);
    let rail = if footer.multi_page { m.scroll_rail_w } else { 0 };
    let max_win_w = (i64::from(work_w.max(1)) * 3 / 4).max(1).min(i64::from(MAX_FRAME_DIM)) as i32;
    let natural_col_w = m.expand_text_x.saturating_add(widest_text_w.max(0)).saturating_add(m.expand_text_pad_right);
    let natural_w = m.inset().saturating_mul(2).saturating_add(rail).saturating_add(natural_col_w.saturating_mul(cols as i32)).saturating_add(m.expand_col_gap.saturating_mul((cols - 1) as i32));
    let width = clamp_frame_dim(natural_w.max(m.expand_min_width).min(max_win_w), work_w);
    let height = clamp_frame_dim(m.height_with_footer(rows), work_h);

    let avail = width.saturating_sub(m.inset().saturating_mul(2)).saturating_sub(rail).saturating_sub(m.expand_col_gap.saturating_mul((cols - 1) as i32)).max(cols as i32);
    let col_w = avail / (cols as i32);
    let active_col = selected.map_or(0, |s| s / 9);

    let mut cells = Vec::with_capacity(count);
    for i in 0..count {
        let col = i / 9;
        let row = i % 9;
        let left = m.inset().saturating_add((col as i32).saturating_mul(col_w.saturating_add(m.expand_col_gap)));
        let top = m.row_top(row).saturating_add((m.row - m.block_h) / 2);
        let block = Rect { left, top, right: left.saturating_add(col_w), bottom: top.saturating_add(m.block_h) };
        let show_num = col == active_col;
        let text_w = col_w.saturating_sub(m.expand_text_x).saturating_sub(m.expand_text_pad_right).max(0);
        cells.push(GridCell {
            block,
            label_x: show_num.then(|| left.saturating_add(m.expand_number_x)),
            label_w: m.expand_text_x.saturating_sub(m.expand_number_x).max(0),
            label_digit: (row + 1) as u8,
            text_x: left.saturating_add(m.expand_text_x),
            text_w,
            text_top: m.row_top(row),
            text_h: m.row,
        });
    }
    let divider_y = m.inset().saturating_add(m.row.saturating_mul(rows as i32));
    let controls = build_footer_controls(m, width, divider_y, footer);
    let scroll = build_scroll_dots(m, width, m.inset(), divider_y, footer);
    let regions = build_regions(&cells, &controls);
    CandLayout { width, height, cells, controls, scroll, regions }
}

/// Horizontal 1×9 candidate window (1–9 cells in a row + right-side ◀▶, optional ▼ expand, optional settings gear).
pub fn layout_horizontal_cand(m: &Metrics, text_widths: &[i32], footer: FooterSpec, work_w: i32, work_h: i32) -> CandLayout {
    let count = text_widths.len().min(9);
    let height = clamp_frame_dim(m.horiz_height(), work_h);
    let inset = m.inset();
    let max_win_w = (i64::from(work_w.max(1)) * 3 / 4).max(1).min(i64::from(MAX_FRAME_DIM)) as i32;

    // Count right-side inline control buttons: prev + next (when multi_page), expand (when can_expand), settings (when show_settings).
    let show_nav = footer.multi_page;
    let btn_count: i32 = (if show_nav { 2 } else { 0 }) + i32::from(footer.can_expand) + i32::from(footer.show_settings);
    let controls_w = if btn_count > 0 {
        m.horiz_cell_gap
            .saturating_add(m.footer_divider_h)
            .saturating_add(m.horiz_cell_gap)
            .saturating_add(m.footer_btn_w.saturating_mul(btn_count))
            .saturating_add(m.footer_btn_gap.saturating_mul(btn_count.saturating_sub(1)))
    } else {
        0
    };

    let cell_work_w = max_win_w.saturating_sub(controls_w).max(1);
    let (_, _, hcells) = layout_horizontal_bounded(m, &text_widths[..count], true, cell_work_w);

    let cells_right = hcells.last().map_or(inset, |c| c.block.right);
    let raw_w = cells_right.saturating_add(controls_w).saturating_add(inset);
    let width = clamp_frame_dim(raw_w, work_w);

    let cells: Vec<GridCell> = hcells
        .iter()
        .enumerate()
        .map(|(i, hc)| GridCell {
            block: hc.block,
            label_x: hc.label_x,
            label_w: m.horiz_num_w,
            label_digit: (i + 1) as u8,
            text_x: hc.text_x,
            text_w: hc.text_w,
            text_top: hc.block.top,
            text_h: m.block_h,
        })
        .collect();

    let mut controls = ControlsLayout { arrows_vertical: false, ..Default::default() };
    if btn_count > 0 {
        let div_x = cells_right.saturating_add(m.horiz_cell_gap);
        controls.divider = Some(Rect {
            left: div_x,
            top: inset,
            right: div_x.saturating_add(m.footer_divider_h),
            bottom: height.saturating_sub(inset),
        });
        let btn_top = inset.saturating_add((m.block_h.saturating_sub(m.footer_btn_h)) / 2);
        let btn_bottom = btn_top.saturating_add(m.footer_btn_h);
        let mut bx = div_x.saturating_add(m.footer_divider_h).saturating_add(m.horiz_cell_gap);
        if show_nav {
            let p = Rect { left: bx, top: btn_top, right: bx.saturating_add(m.footer_btn_w), bottom: btn_bottom };
            bx = p.right.saturating_add(m.footer_btn_gap);
            let n = Rect { left: bx, top: btn_top, right: bx.saturating_add(m.footer_btn_w), bottom: btn_bottom };
            bx = n.right.saturating_add(m.footer_btn_gap);
            controls.prev = Some((p, true));
            controls.next = Some((n, true));
        }
        if footer.can_expand {
            let e = Rect { left: bx, top: btn_top, right: bx.saturating_add(m.footer_btn_w), bottom: btn_bottom };
            bx = e.right.saturating_add(m.footer_btn_gap);
            controls.expand = Some(e);
        }
        if footer.show_settings {
            let s = Rect { left: bx, top: btn_top, right: bx.saturating_add(m.footer_btn_w), bottom: btn_bottom };
            controls.settings = Some(s);
        }
    }

    let regions = build_regions(&cells, &controls);
    CandLayout { width, height, cells, controls, scroll: ScrollDotsLayout::default(), regions }
}

/// Horizontal 5×9 expanded candidate grid (row-major, up to 45 items + bottom footer bar with ◀▶ & gear + scroll dots).
pub fn layout_horizontal_expand(m: &Metrics, text_widths: &[i32], selected: Option<usize>, footer: FooterSpec, work_w: i32, work_h: i32) -> CandLayout {
    let count = text_widths.len().min(45);
    let cols = 9usize;
    let rows = count.div_ceil(cols).clamp(1, 5);
    let rail = if footer.multi_page { m.scroll_rail_w } else { 0 };
    let max_win_w = (i64::from(work_w.max(1)) * 3 / 4).max(1).min(i64::from(MAX_FRAME_DIM)) as i32;

    let widest = text_widths.iter().take(count).copied().map(|w| w.max(0)).max().unwrap_or(0);
    let label_room = m.horiz_num_w.saturating_add(m.horiz_num_gap);
    let overhead = m.horiz_cell_pad_x.saturating_mul(2).saturating_add(label_room);
    let natural_col_w = overhead.saturating_add(widest).max(m.horiz_grid_min_col_w);
    let gaps = m.horiz_cell_gap.saturating_mul((cols - 1) as i32);
    let natural_w = m.inset().saturating_mul(2).saturating_add(rail).saturating_add(gaps).saturating_add(natural_col_w.saturating_mul(cols as i32));
    let width = clamp_frame_dim(natural_w.min(max_win_w), work_w);
    let height = clamp_frame_dim(m.height_with_footer(rows), work_h);

    let avail = width.saturating_sub(m.inset().saturating_mul(2)).saturating_sub(rail).saturating_sub(gaps).max(cols as i32);
    let col_w = avail / (cols as i32);
    let active_row = selected.map_or(0, |s| s / 9);

    let mut cells = Vec::with_capacity(count);
    for i in 0..count {
        let row = i / 9;
        let col = i % 9;
        let left = m.inset().saturating_add((col as i32).saturating_mul(col_w.saturating_add(m.horiz_cell_gap)));
        let top = m.row_top(row).saturating_add((m.row - m.block_h) / 2);
        let block = Rect { left, top, right: left.saturating_add(col_w), bottom: top.saturating_add(m.block_h) };
        let show_num = row == active_row;
        let text_x = left.saturating_add(m.horiz_cell_pad_x).saturating_add(label_room);
        let text_w = col_w.saturating_sub(overhead).max(0);
        cells.push(GridCell {
            block,
            label_x: show_num.then(|| left.saturating_add(m.horiz_cell_pad_x)),
            label_w: m.horiz_num_w,
            label_digit: (col + 1) as u8,
            text_x,
            text_w,
            text_top: m.row_top(row),
            text_h: m.row,
        });
    }
    let divider_y = m.inset().saturating_add(m.row.saturating_mul(rows as i32));
    let controls = build_footer_controls(m, width, divider_y, footer);
    let scroll = build_scroll_dots(m, width, m.inset(), divider_y, footer);
    let regions = build_regions(&cells, &controls);
    CandLayout { width, height, cells, controls, scroll, regions }
}

/// Computes `(width, height, cell_blocks)` for a vertical prediction row (`Mode::VerticalPred`, WIN-W2 preserved).
pub fn layout_vertical(m: &Metrics, count: usize, widest_text_w: i32, work_w: i32) -> (i32, i32, Vec<Rect>) {
    let width = clamp_frame_dim(m.width(widest_text_w, work_w), work_w);
    let height = m.height(count).clamp(1, MAX_FRAME_DIM);
    let cells = (0..count).map(|i| m.block(i, width)).collect();
    (width, height, cells)
}

/// Computes `(width, height, cells)` for a horizontal prediction bar (`Mode::HorizontalPred`, WIN-W2 preserved).
/// Passive mode (`entered == false`) reserves label room ONLY on cell 0 (`⇥`); entered mode (`entered == true`)
/// reserves label room (`1`–`9`) on every cell. Total width is bounded by `min(max(1, work_w * 3 / 4), MAX_FRAME_DIM)`.
pub fn layout_horizontal(m: &Metrics, text_widths: &[i32], entered: bool, work_w: i32) -> (i32, i32, Vec<HorizCell>) {
    let max_win_w = (i64::from(work_w.max(1)) * 3 / 4).max(1).min(i64::from(MAX_FRAME_DIM)) as i32;
    layout_horizontal_bounded(m, text_widths, entered, max_win_w)
}

fn layout_horizontal_bounded(m: &Metrics, text_widths: &[i32], entered: bool, max_win_w: i32) -> (i32, i32, Vec<HorizCell>) {
    let height = m.horiz_height().clamp(1, MAX_FRAME_DIM);
    let count = text_widths.len();
    if count == 0 {
        return (m.min_width.min(max_win_w.max(1)).clamp(1, MAX_FRAME_DIM), height, Vec::new());
    }
    let inset = m.inset();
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
    let width = cells.last().map_or(inset.saturating_mul(2), |c| c.block.right.saturating_add(inset)).clamp(1, MAX_FRAME_DIM);
    (width, height, cells)
}

/// Returns the 0-based index of the cell rectangle containing `(x, y)` in window client coordinates.
pub fn hit_test(cells: &[Rect], x: i32, y: i32) -> Option<usize> {
    cells.iter().position(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
}

/// Returns the `HitTarget` of the first region containing `(x, y)` in window client coordinates (W8-02).
pub fn hit_test_regions(regions: &[HitRegion], x: i32, y: i32) -> Option<HitTarget> {
    regions
        .iter()
        .find(|reg| x >= reg.rect.left && x < reg.rect.right && y >= reg.rect.top && y < reg.rect.bottom)
        .map(|reg| reg.target)
}

/// Saturating mouse-wheel accumulator (W8-02):
/// - Widens signed `i16` wheel delta to `i32` (never overflows `i16::MIN`).
/// - Saturating add with `accum`.
/// - Emits AT MOST ONE page step (`Some(-1)` for wheel up `>= +120`, `Some(1)` for wheel down `<= -120`)
///   and resets the accumulator on step emission so a spoofed `delta = 32760` cannot amplify into multiple IPC calls.
pub fn wheel_step(accum: i32, delta_raw: i16) -> (i32, Option<i8>) {
    let sum = accum.saturating_add(i32::from(delta_raw));
    if sum >= WHEEL_DELTA {
        (0, Some(-1))
    } else if sum <= -WHEEL_DELTA {
        (0, Some(1))
    } else {
        (sum, None)
    }
}

fn first_scalar_at(pre: &[u16], start: usize, max_end: usize) -> Option<(u32, u32)> {
    if start >= max_end || max_end > pre.len() {
        return None;
    }
    let is_high = (0xD800..=0xDBFF).contains(&pre[start]);
    let len = if is_high && start + 1 < max_end && (0xDC00..=0xDFFF).contains(&pre[start + 1]) {
        2
    } else {
        1
    };
    Some((u32::try_from(start).ok()?, len))
}

/// Returns the UTF-16 `(start, len)` of the Unicode scalar at or immediately before `cursor_utf16`.
///
/// - When `cur < pre.len()` (sentence start or mid-composition): returns the scalar starting at `cur`.
/// - When `cur == pre.len()` and `pre` is non-empty (end of composition / while typing): returns the
///   scalar immediately before `cur` without splitting a UTF-16 surrogate pair.
/// - Returns `None` when `pre` is empty.
fn cursor_scalar(pre: &[u16], cursor_utf16: u32) -> Option<(u32, u32)> {
    if pre.is_empty() {
        return None;
    }
    let cur = (cursor_utf16 as usize).min(pre.len());
    if cur < pre.len() {
        first_scalar_at(pre, cur, pre.len())
    } else {
        let mut s = cur - 1;
        let len = if s > 0 && (0xDC00..=0xDFFF).contains(&pre[s]) && (0xD800..=0xDBFF).contains(&pre[s - 1]) {
            s -= 1;
            2
        } else {
            1
        };
        Some((u32::try_from(s).ok()?, len))
    }
}

/// Returns the UTF-16 `(start, len)` sub-range of the single Unicode scalar (`len` is `1` or `2` UTF-16 code units)
/// at the anchor position so `GetTextExt` aligns the popup's left edge without wrapping across lines or
/// splitting a UTF-16 surrogate pair.
///
/// For passive prediction strips (`candidate_selected < 0`) and entered vertical prediction rows
/// (`candidate_vertical == 2`), returns `cursor_scalar(preedit, cursor_utf16)` directly so the left edge
/// tracks the cursor without jumping back to `active_span_utf16_*` or `english_run_utf16_*` and entering
/// `VerticalPred` on `Tab` produces zero horizontal jump.
///
/// For regular candidate windows (`candidate_selected >= 0 && candidate_vertical != 2`), priority is:
/// 1. First scalar of `active_span_utf16_*` when non-empty and within `preedit`.
/// 2. First scalar of `english_run_utf16_*` when non-empty and within `preedit`.
/// 3. `cursor_scalar(preedit, cursor_utf16)`.
///
/// Returns `None` when `preedit` is empty.
pub fn anchor_span(out: &shanjie_win_proto::Out) -> Option<(u32, u32)> {
    let pre = out.preedit.as_slice();
    if pre.is_empty() {
        return None;
    }
    if out.candidate_selected < 0 || out.candidate_vertical == 2 {
        return cursor_scalar(pre, out.cursor_utf16);
    }
    let valid_span_first = |start: u32, len: u32| -> Option<(u32, u32)> {
        if len == 0 {
            return None;
        }
        let end = u64::from(start) + u64::from(len);
        if end > pre.len() as u64 {
            return None;
        }
        first_scalar_at(pre, start as usize, end as usize)
    };
    if let Some(span) = valid_span_first(out.active_span_utf16_start, out.active_span_utf16_len) {
        return Some(span);
    }
    if let Some(span) = valid_span_first(out.english_run_utf16_start, out.english_run_utf16_len) {
        return Some(span);
    }
    cursor_scalar(pre, out.cursor_utf16)
}

/// Returns `true` when a `GetTextExt` anchor rectangle has non-degenerate vertical extent (`bottom > top`).
/// Single-character anchors may have zero width in degenerate hosts, so `left`/`right` are not required to differ.
pub fn rect_usable(left: i32, top: i32, right: i32, bottom: i32) -> bool {
    let _ = (left, right);
    bottom > top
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
        assert!((m.border, m.padding, m.row, m.block_h, m.bar_w, m.bar_h, m.window_radius) == (1, 4, 32, 28, 3, 16, 8));
        assert!((m.number_x, m.text_x, m.font_px, m.number_font_px) == (12, 28, 14, 14));
        assert!(m.height(9) == 294 && m.min_width == 142, "142 x 294 without the bottom row");
        assert!(m.height_with_footer(9) == 323 && m.expand_min_width == 306, "§4.3 100%: 142x323 collapsed, 306x323 expanded");
        let m150 = Metrics::new(144);
        assert!((m150.border, m150.padding, m150.row, m150.block_h, m150.footer_divider_h, m150.footer_h) == (2, 6, 48, 42, 2, 42));
        assert!(m150.height(9) == 442 && m150.min_width == 215, "215 x 442 without the bottom row");
        assert!(m150.height_with_footer(9) == 486 && m150.expand_min_width == 461, "§4.3 150%: 215x486 collapsed, 461x486 expanded");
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
        assert!(m.width(200, 1920) == 10 + 28 + 200 + 12);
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
        assert!(place(r(100, 200, 160, 224), 142, 323, work) == (100, 224));
    }

    #[test]
    fn the_window_goes_above_when_it_does_not_fit_below() {
        let work = r(0, 0, 1920, 1080);
        assert!(place(r(100, 800, 160, 824), 142, 294, work) == (100, 800 - 294));
        assert!(place(r(100, 762, 160, 786), 142, 294, work) == (100, 786));
        assert!(place(r(100, 763, 160, 787), 142, 294, work).1 == 763 - 294);
        assert!(place(r(100, 100, 160, 124), 142, 2000, work) == (100, 0));
        let work = r(-1920, -1080, 0, 0);
        assert!(place(r(-500, -30, -440, -6), 142, 294, work) == (-500, -30 - 294));
    }

    #[test]
    fn the_window_is_pushed_inside_the_work_area_sideways() {
        let work = r(0, 0, 1920, 1080);
        assert!(place(r(1900, 200, 1910, 224), 142, 294, work) == (1920 - 142, 224));
        assert!(place(r(-50, 200, -40, 224), 142, 294, work) == (0, 224));
        assert!(place(r(100, 200, 160, 224), 3000, 294, work).0 == 0);
    }

    #[test]
    fn extreme_rectangles_and_work_areas_never_panic() {
        let ext = [i32::MIN, i32::MIN + 1, -1, 0, 1, i32::MAX - 1, i32::MAX];
        for &a in &ext {
            for &b in &ext {
                for &c in &ext {
                    let comp = r(a, b, c, a);
                    let work = r(b, c, a, b);
                    for (w, h) in [(0, 0), (142, 323), (i32::MAX, i32::MAX), (i32::MIN, i32::MIN), (1, i32::MAX)] {
                        let _ = place(comp, w, h, work);
                    }
                }
            }
        }
        let work = r(0, 0, 1920, 1080);
        for &a in &ext {
            let (x, y) = place(r(a, a, a, a), 142, 323, work);
            assert!(x >= 0 && x + 142 <= 1920 && y >= 0, "left {a}: ({x}, {y})");
        }
    }

    #[test]
    fn mode_of_distinguishes_all_four_candidate_geometries_and_prediction_rows() {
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
        assert_eq!(mode_of(&shanjie_win_proto::Out { candidate_selected: 0, candidate_vertical: 0, candidate_columns: 0, ..base.clone() }), Some((Mode::HorizontalCand, Some(0))));
        assert_eq!(mode_of(&shanjie_win_proto::Out { candidate_selected: 0, candidate_vertical: 0, candidate_columns: 9, ..base.clone() }), Some((Mode::HorizontalCandExpand, Some(0))));
        assert_eq!(mode_of(&shanjie_win_proto::Out { candidate_selected: 0, candidate_vertical: 1, candidate_columns: 0, ..base.clone() }), Some((Mode::VerticalCand, Some(0))));
        assert_eq!(mode_of(&shanjie_win_proto::Out { candidate_selected: 0, candidate_vertical: 1, candidate_columns: 3, ..base.clone() }), Some((Mode::VerticalCandExpand, Some(0))));
        assert_eq!(mode_of(&shanjie_win_proto::Out { candidates: vec![], candidate_total: 0, candidate_vertical: 0, ..base }), None);
    }

    #[test]
    fn four_candidate_geometries_footer_expand_and_frame_cap() {
        let m100 = Metrics::new(96);
        let m150 = Metrics::new(144);

        // 1. Vertical 1x9 with footer: 142x323 at 100%, 215x486 at 150%; KeyScheme=0 hides expand button!
        let f_s0 = FooterSpec::from_parts(Mode::VerticalCand, 0, 29, 0, true);
        assert!(!f_s0.can_expand && f_s0.multi_page && f_s0.arrows_vertical, "KeyScheme=0 vertical MUST hide expand button");
        let l_s0 = layout_vertical_cand(&m100, 9, 32, f_s0, 1920, 1080);
        assert_eq!((l_s0.width, l_s0.height), (142, 323));
        assert!(l_s0.controls.expand.is_none() && !l_s0.regions.iter().any(|reg| reg.target == HitTarget::Expand));
        assert!(l_s0.controls.settings.is_some() && !l_s0.scroll.dots.is_empty());

        let f_s1 = FooterSpec::from_parts(Mode::VerticalCand, 0, 29, 1, false);
        assert!(f_s1.can_expand && !f_s1.show_settings, "KeyScheme=1 vertical > 9 shows expand; token ineligible hides settings");
        let l_150 = layout_vertical_cand(&m150, 9, 48, f_s1, 2880, 1620);
        assert_eq!((l_150.width, l_150.height), (215, 486));
        assert!(l_150.controls.expand.is_some() && l_150.controls.settings.is_none());

        // 2. Vertical 3x9 expand: 306x323 at 100%, 461x486 at 150%, arrows are horizontal (◀▶), no expand button.
        let f_v3 = FooterSpec::from_parts(Mode::VerticalCandExpand, 0, 40, 1, true);
        assert!(!f_v3.can_expand && !f_v3.arrows_vertical && f_v3.multi_page);
        let lv3_100 = layout_vertical_expand(&m100, 27, Some(10), 32, f_v3, 1920, 1080);
        assert_eq!((lv3_100.width, lv3_100.height), (306, 323));
        assert_eq!(lv3_100.cells.len(), 27);
        // Active column is col 1 (index 10 => 10/9 == 1): only col 1 cells have label_x.
        assert!(lv3_100.cells[0].label_x.is_none());
        assert!(lv3_100.cells[9].label_x.is_some());
        assert!(lv3_100.cells[18].label_x.is_none());
        let lv3_150 = layout_vertical_expand(&m150, 27, Some(0), 48, f_v3, 2880, 1620);
        assert_eq!((lv3_150.width, lv3_150.height), (461, 486));

        // 3. Horizontal 1x9: expand enabled for total > 9 even in KeyScheme=0.
        let f_h1 = FooterSpec::from_parts(Mode::HorizontalCand, 0, 25, 0, true);
        assert!(f_h1.can_expand && f_h1.multi_page && !f_h1.arrows_vertical);
        let lh1 = layout_horizontal_cand(&m100, &[32; 9], f_h1, 1920, 1080);
        assert_eq!(lh1.cells.len(), 9);
        assert_eq!(lh1.height, m100.horiz_height());
        assert!(lh1.controls.prev.is_some() && lh1.controls.next.is_some() && lh1.controls.expand.is_some() && lh1.controls.settings.is_some());

        // 4. Horizontal 5x9 expand: up to 45 items, bottom footer bar, no expand button.
        let f_h5 = FooterSpec::from_parts(Mode::HorizontalCandExpand, 0, 60, 0, true);
        assert!(!f_h5.can_expand && f_h5.multi_page && !f_h5.arrows_vertical);
        let lh5 = layout_horizontal_expand(&m100, &[32; 45], Some(12), f_h5, 1920, 1080);
        assert_eq!(lh5.cells.len(), 45);
        assert_eq!(lh5.height, m100.height_with_footer(5));
        assert!(lh5.cells[0].label_x.is_none());
        assert!(lh5.cells[9].label_x.is_some()); // active row 1 (12/9 == 1)

        // 5. Frame dimension cap <= 8192 px even on absurd work area / widths (W8-07).
        let huge = layout_horizontal_expand(&m100, &[10_000; 45], Some(0), f_h5, 100_000, 100_000);
        assert!(huge.width <= MAX_FRAME_DIM && huge.height <= MAX_FRAME_DIM && huge.width >= 1 && huge.height >= 1);
        let huge_v = layout_vertical_cand(&m100, 9, 100_000, f_s1, 100_000, 100_000);
        assert!(huge_v.width <= MAX_FRAME_DIM && huge_v.height <= MAX_FRAME_DIM);
    }

    #[test]
    fn hit_test_extreme_coords_and_wheel_step_saturation_are_safe() {
        let m = Metrics::new(96);
        let f = FooterSpec::from_parts(Mode::VerticalCand, 0, 30, 1, true);
        let l = layout_vertical_cand(&m, 9, 32, f, 1920, 1080);
        for &(x, y) in &[(i32::MIN, i32::MIN), (i32::MAX, i32::MAX), (-1, -1), (0, 0), (i16::MIN as i32, i16::MIN as i32), (i16::MAX as i32, i16::MAX as i32)] {
            assert_eq!(hit_test_regions(&l.regions, x, y), None);
        }
        // Positive hits on item 2, prev, next, expand, settings.
        let c2 = l.cells[2].block;
        assert_eq!(hit_test_regions(&l.regions, c2.left + 1, c2.top + 1), Some(HitTarget::Item(2)));
        let pr = l.controls.prev.unwrap().0;
        assert_eq!(hit_test_regions(&l.regions, pr.left + 1, pr.top + 1), Some(HitTarget::PrevPage));
        let nr = l.controls.next.unwrap().0;
        assert_eq!(hit_test_regions(&l.regions, nr.left + 1, nr.top + 1), Some(HitTarget::NextPage));
        let er = l.controls.expand.unwrap();
        assert_eq!(hit_test_regions(&l.regions, er.left + 1, er.top + 1), Some(HitTarget::Expand));
        let sr = l.controls.settings.unwrap();
        assert_eq!(hit_test_regions(&l.regions, sr.left + 1, sr.top + 1), Some(HitTarget::Settings));

        // Wheel stepping: i16::MIN, i16::MAX, 32760 emit AT MOST 1 step and reset accum with zero panic (W8-02).
        assert_eq!(wheel_step(0, -120), (0, Some(1)));
        assert_eq!(wheel_step(0, 120), (0, Some(-1)));
        assert_eq!(wheel_step(0, -60), (-60, None));
        assert_eq!(wheel_step(-60, -60), (0, Some(1)));
        assert_eq!(wheel_step(0, i16::MIN), (0, Some(1)));
        assert_eq!(wheel_step(0, i16::MAX), (0, Some(-1)));
        assert_eq!(wheel_step(0, 32760), (0, Some(-1)));
        assert_eq!(wheel_step(i32::MAX, i16::MAX), (0, Some(-1)));
        assert_eq!(wheel_step(i32::MIN, i16::MIN), (0, Some(1)));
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
        let (pw, ph, pcells) = layout_horizontal(&m, &tw, false, 1920);
        assert_eq!(ph, m.horiz_height());
        assert_eq!(ph, 38);
        assert_eq!(pcells.len(), 3);
        assert!(pcells[0].label_x.is_some());
        assert!(pcells[1].label_x.is_none());
        assert!(pcells[2].label_x.is_none());
        assert!(pcells[0].text_x > pcells[0].label_x.unwrap());
        assert!(pw > pcells[2].block.right);

        let (ew, eh, ecells) = layout_horizontal(&m, &tw, true, 1920);
        assert_eq!(eh, ph);
        assert!(ew > pw, "entered cells 1.. carry number slots");
        assert_eq!(ecells[0].text_x, pcells[0].text_x, "cell 0 text stays aligned between passive and entered");
        for (i, c) in ecells.iter().enumerate() {
            assert!(c.label_x.is_some());
            assert_eq!(c.text_w, tw[i]);
        }

        let rects: Vec<Rect> = pcells.iter().map(|c| c.block).collect();
        for (i, b) in rects.iter().enumerate() {
            assert_eq!(hit_test(&rects, b.left + 1, b.top + 1), Some(i));
        }
        assert_eq!(hit_test(&rects, rects[0].right, rects[0].top + 1), None, "gap between cells hits nothing");

        let work = r(0, 0, 1920, 1080);
        assert_eq!(place(r(100, 200, 160, 224), pw, ph, work), (100, 224));
        assert_eq!(place(r(100, 1050, 160, 1074), pw, ph, work), (100, 1050 - ph));

        let (cw, _, ccells) = layout_horizontal(&m, &[2000, 32, 2000], true, 1920);
        assert!(cw <= 1920 * 3 / 4);
        assert_eq!(ccells[1].text_w, 32, "short candidate keeps its full width under water-filling");
    }

    #[test]
    fn hint_and_mode_hint_sizes_scale_and_saturate() {
        let m96 = Metrics::new(96);
        assert_eq!(m96.mode_hint_size(), (28, 28));
        assert_eq!(m96.hint_size(100, 1920), (134, 30));
        assert_eq!(m96.hint_size(5000, 1920), (960, 30));
        assert_eq!(m96.hint_size(-10, 0), (1, 30));
        let (huge_w, huge_h) = m96.hint_size(100_000, 100_000);
        assert!(huge_w <= MAX_FRAME_DIM && huge_h <= MAX_FRAME_DIM && huge_w >= 1 && huge_h >= 1);

        let m144 = Metrics::new(144);
        assert_eq!(m144.mode_hint_size(), (42, 42));
    }

    fn test_out(preedit: &[u16], cursor_utf16: u32) -> shanjie_win_proto::Out {
        shanjie_win_proto::Out {
            config_gen: 1,
            ran: true,
            core_error: false,
            took_over: false,
            handled: true,
            pending: false,
            pred_pending: false,
            commit: vec![],
            preedit: preedit.to_vec(),
            cursor_utf16,
            candidate_selected: 0,
            candidate_first: 0,
            candidate_total: 1,
            candidate_vertical: 1,
            candidate_columns: 0,
            english_run_utf16_start: 0,
            english_run_utf16_len: 0,
            active_span_utf16_start: 0,
            active_span_utf16_len: 0,
            candidates: vec![vec![0x597D]],
        }
    }

    #[test]
    fn anchor_span_selects_first_scalar_of_active_span_and_falls_back() {
        // Empty preedit -> None.
        let empty = test_out(&[], 0);
        assert_eq!(anchor_span(&empty), None);

        // Single-char active_span at end of "他很喜歡".
        let pre: Vec<u16> = "他很喜歡".encode_utf16().collect();
        let mut o = test_out(&pre, 4);
        o.active_span_utf16_start = 3;
        o.active_span_utf16_len = 1;
        assert_eq!(anchor_span(&o), Some((3, 1)));

        // Multi-char word active_span ("喜歡", start=2, len=2) -> first scalar only (2, 1).
        o.cursor_utf16 = 2;
        o.active_span_utf16_start = 2;
        o.active_span_utf16_len = 2;
        assert_eq!(anchor_span(&o), Some((2, 1)));

        // Unfinished Zhuyin active_span ("她ㄏㄣ", active_span at "ㄏㄣ" start=1, len=2) -> (1, 1).
        let zh: Vec<u16> = "她ㄏㄣ".encode_utf16().collect();
        let mut oz = test_out(&zh, 3);
        oz.active_span_utf16_start = 1;
        oz.active_span_utf16_len = 2;
        assert_eq!(anchor_span(&oz), Some((1, 1)));

        // Mid-sentence cursor with active_span on "很" (start=1, len=1) -> (1, 1).
        o.cursor_utf16 = 2;
        o.active_span_utf16_start = 1;
        o.active_span_utf16_len = 1;
        assert_eq!(anchor_span(&o), Some((1, 1)));

        // Fallback to english_run when active_span is (0, 0).
        let mix: Vec<u16> = "他hello".encode_utf16().collect();
        let mut om = test_out(&mix, 6);
        om.english_run_utf16_start = 1;
        om.english_run_utf16_len = 5;
        assert_eq!(anchor_span(&om), Some((1, 1)));

        // Fallback to cursor_scalar when both active_span and english_run are empty or out-of-bounds.
        // At mid-composition cursor_utf16 = 3 in "他很喜歡" (len 4), cursor_scalar returns index 3 ('歡').
        let mut ofb = test_out(&pre, 3);
        assert_eq!(anchor_span(&ofb), Some((3, 1)));
        ofb.active_span_utf16_start = u32::MAX;
        ofb.active_span_utf16_len = 2;
        ofb.english_run_utf16_start = 2;
        ofb.english_run_utf16_len = 10;
        assert_eq!(anchor_span(&ofb), Some((3, 1)));

        // Mid-composition cursor_utf16 = 2 -> scalar at index 2 ('喜').
        ofb.cursor_utf16 = 2;
        assert_eq!(anchor_span(&ofb), Some((2, 1)));

        // End-of-preedit cursor_utf16 = 4 or out-of-bounds clamps to preedit.len() -> last scalar (3, 1).
        ofb.cursor_utf16 = 4;
        assert_eq!(anchor_span(&ofb), Some((3, 1)));
        ofb.cursor_utf16 = 999;
        assert_eq!(anchor_span(&ofb), Some((3, 1)));

        // cursor_utf16 == 0 fallback -> char 0.
        ofb.cursor_utf16 = 0;
        assert_eq!(anchor_span(&ofb), Some((0, 1)));

        // Horizontal candidate window (candidate_selected == 0, candidate_vertical == 0) still prioritizes active_span.
        let mut oh = test_out(&pre, 4);
        oh.candidate_vertical = 0;
        oh.active_span_utf16_start = 1;
        oh.active_span_utf16_len = 3;
        assert_eq!(anchor_span(&oh), Some((1, 1)));
    }

    #[test]
    fn anchor_span_passive_and_vertical_prediction_follow_cursor_without_jump() {
        // Empty preedit -> None even in passive / vertical prediction mode.
        let mut empty = test_out(&[], 0);
        empty.candidate_selected = -1;
        assert_eq!(anchor_span(&empty), None);
        empty.candidate_selected = 0;
        empty.candidate_vertical = 2;
        assert_eq!(anchor_span(&empty), None);

        // Helper asserting both passive pred (selected == -1, vertical 0 or 2) and entered VerticalPred
        // (vertical == 2, selected == 0) anchor identically to `expected`.
        let assert_pred_anchor = |pre: &[u16], cur: u32, active: (u32, u32), english: (u32, u32), expected: (u32, u32)| {
            let mut passive_h = test_out(pre, cur);
            passive_h.candidate_selected = -1;
            passive_h.candidate_vertical = 0;
            passive_h.active_span_utf16_start = active.0;
            passive_h.active_span_utf16_len = active.1;
            passive_h.english_run_utf16_start = english.0;
            passive_h.english_run_utf16_len = english.1;

            let mut passive_v = passive_h.clone();
            passive_v.candidate_vertical = 2;

            let mut entered_v = passive_v.clone();
            entered_v.candidate_selected = 0;

            let mut entered_v_next = passive_v.clone();
            entered_v_next.candidate_selected = 1;

            assert_eq!(anchor_span(&passive_h), Some(expected));
            assert_eq!(anchor_span(&passive_v), Some(expected));
            assert_eq!(anchor_span(&entered_v), Some(expected), "Tab into VerticalPred must not jump");
            assert_eq!(anchor_span(&entered_v_next), Some(expected));
        };

        // 1. Completed word at end: "他很喜歡", cur=4, active_span=(1, 3) -> '歡' (3, 1), NOT '很' (1, 1).
        let completed: Vec<u16> = "他很喜歡".encode_utf16().collect();
        assert_pred_anchor(&completed, 4, (1, 3), (0, 2), (3, 1));

        // 2. Unfinished Zhuyin at end: "他在家裡在ㄗㄞ", cur=7, active_span=(5, 2) -> 'ㄞ' (6, 1), NOT 'ㄗ' (5, 1).
        let zhuyin: Vec<u16> = "他在家裡在ㄗㄞ".encode_utf16().collect();
        assert_eq!(zhuyin.len(), 7);
        assert_pred_anchor(&zhuyin, 7, (5, 2), (0, 0), (6, 1));

        // 3. Mid-composition cursor: "他很喜歡", cur=2, active_span=(1, 3) -> '喜' (2, 1).
        assert_pred_anchor(&completed, 2, (1, 3), (0, 0), (2, 1));

        // 4. Sentence start cursor: "他很喜歡", cur=0, active_span=(0, 1) -> '他' (0, 1).
        assert_pred_anchor(&completed, 0, (0, 1), (0, 0), (0, 1));

        // 5. Surrogate pair (4-byte emoji) at cur < len and cur == len: never splits surrogate pair.
        let emoji_mid: Vec<u16> = "他\u{1F600}好".encode_utf16().collect();
        assert_eq!(emoji_mid.len(), 4);
        assert_pred_anchor(&emoji_mid, 1, (0, 4), (0, 0), (1, 2));

        let emoji_end: Vec<u16> = "他好\u{1F600}".encode_utf16().collect();
        assert_eq!(emoji_end.len(), 4);
        assert_pred_anchor(&emoji_end, 4, (0, 4), (0, 0), (2, 2));
    }

    #[test]
    fn anchor_span_never_splits_utf16_surrogate_pairs() {
        // U+20000 (Extension B Han, 2 UTF-16 units) + "好" (1 UTF-16 unit) + U+1F600 (emoji, 2 UTF-16 units).
        let pre: Vec<u16> = "\u{20000}好\u{1F600}".encode_utf16().collect();
        assert_eq!(pre.len(), 5);

        // Surrogate pair in active_span -> len == 2.
        let mut o = test_out(&pre, 5);
        o.active_span_utf16_start = 0;
        o.active_span_utf16_len = 3; // covers U+20000 + '好'
        assert_eq!(anchor_span(&o), Some((0, 2)));

        o.active_span_utf16_start = 3;
        o.active_span_utf16_len = 2; // covers U+1F600
        assert_eq!(anchor_span(&o), Some((3, 2)));

        // Surrogate pairs in cursor_scalar fallback (cur < len and cur == len) -> never splits!
        let mut o0 = test_out(&pre, 0);
        assert_eq!(anchor_span(&o0), Some((0, 2))); // U+20000 at cur=0 < 5
        o0.cursor_utf16 = 2;
        assert_eq!(anchor_span(&o0), Some((2, 1))); // BMP '好' at cur=2 < 5
        o0.cursor_utf16 = 3;
        assert_eq!(anchor_span(&o0), Some((3, 2))); // U+1F600 at cur=3 < 5
        o0.cursor_utf16 = 5;
        assert_eq!(anchor_span(&o0), Some((3, 2))); // U+1F600 immediately before cur=5 == pre.len()

        // Unpaired surrogates degrade safely to len == 1 without panic.
        let unpaired = [0xD800u16, 0x0041, 0xDC00u16];
        let mut ou = test_out(&unpaired, 0);
        assert_eq!(anchor_span(&ou), Some((0, 1)));
        ou.cursor_utf16 = 3;
        assert_eq!(anchor_span(&ou), Some((2, 1)));
    }

    #[test]
    fn rect_usable_checks_vertical_extent_including_negative_monitors() {
        assert!(rect_usable(100, 200, 116, 224));
        assert!(rect_usable(100, 200, 100, 224)); // zero width still usable
        assert!(!rect_usable(100, 200, 116, 200)); // bottom == top
        assert!(!rect_usable(100, 224, 116, 200)); // bottom < top
        assert!(rect_usable(-500, -200, -484, -180)); // negative multi-monitor coords
        assert!(!rect_usable(-500, -180, -484, -200));
    }

    #[test]
    fn place_with_single_char_anchor_at_window_and_work_area_edges() {
        let work = r(0, 0, 1920, 1032);
        let (w, h) = (142, 323);

        // Near Notepad right edge [40, 560], well inside work area -> unclamped (allowed past editor border).
        assert_eq!(place(r(496, 100, 512, 124), w, h, work), (496, 124));

        // Near screen work-area right edge -> clamped left to work.right - w.
        assert_eq!(place(r(1856, 100, 1872, 124), w, h, work), (1920 - w, 124));

        // Near left edge -> clamped right to work.left.
        assert_eq!(place(r(-12, 100, 4, 124), w, h, work), (0, 124));

        // Near bottom edge -> flips above to anchor.top - h.
        assert_eq!(place(r(496, 800, 512, 824), w, h, work), (496, 800 - h));
    }
}
