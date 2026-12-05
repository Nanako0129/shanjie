//! Named visual constants and light/dark palettes matching the real rendered macOS `ShanjieInstaller`
//! screens (WIN-W11 §1.1). Every dimension is in logical DIP (96 DPI baseline) and scaled per-monitor.

/// Default collapsed window width in logical DIP (matched to Mac `Look.windowSize` 560x430).
pub const WINDOW_WIDTH_DIP: i32 = 560;
/// Default collapsed window height in logical DIP (matched to Mac `Look.windowSize` 560x430).
pub const WINDOW_HEIGHT_DIP: i32 = 430;
/// Extra window height added when the welcome `> 詳細資訊` disclosure section is expanded.
pub const DETAILS_EXPANDED_EXTRA_DIP: i32 = 156;
/// Left and right horizontal margin around content (matched to Mac `Look.margin`).
pub const MARGIN_DIP: i32 = 28;
/// Top and bottom inset of the content column (matched to Mac `Look.verticalInset`).
pub const VERTICAL_INSET_DIP: i32 = 20;
/// Vertical gap below the 3-step indicator before the header/title (matched to Mac `Look.afterIndicatorSpacing`).
pub const AFTER_INDICATOR_DIP: i32 = 24;
/// Horizontal gap between the 56x56 vermilion seal and the 24pt heading (matched to Mac `Look.headerSpacing`).
pub const HEADER_GAP_DIP: i32 = 14;
/// Vertical gap between body paragraphs and control rows (matched to Mac `Look.rowSpacing`).
pub const ROW_GAP_DIP: i32 = 14;
/// Height of the monospaced read-only error detail box (~6 lines of 11pt Consolas, matched to Mac `Look.detailHeight`).
pub const DETAIL_HEIGHT_DIP: i32 = 90;
/// Square side length of the programmatic vermilion 「解」 seal (matched to Mac `Look.sealSize`).
pub const SEAL_SIZE_DIP: i32 = 56;
/// Diameter of each step indicator dot (matched to Mac `Look.dotSize`).
pub const STEP_DOT_SIZE_DIP: i32 = 8;
/// Horizontal spacing between step indicator items (matched to Mac `Look.indicatorSpacing`).
pub const INDICATOR_SPACING_DIP: i32 = 18;
/// Horizontal gap between a step dot and its label (matched to Mac `Look.dotLabelSpacing`).
pub const DOT_LABEL_SPACING_DIP: i32 = 6;
/// Height of bottom action buttons and secondary controls.
pub const BUTTON_HEIGHT_DIP: i32 = 30;
/// Horizontal gap between adjacent bottom buttons.
pub const BUTTON_GAP_DIP: i32 = 10;
/// Corner radius of owner-drawn native-style buttons (Windows 11 4 DIP).
pub const BUTTON_RADIUS_DIP: i32 = 4;
/// Height of the Win32 ComCtl v6 progress bar.
pub const PROGRESS_HEIGHT_DIP: i32 = 18;

/// Heading font size in typographic points (24pt bold serif, matched to Mac `Look.titleFont`).
pub const TITLE_PT: i32 = 24;
/// Body text font size in typographic points (13pt sans-serif, matched to Mac `Look.bodyFont`).
pub const BODY_PT: i32 = 13;
/// Secondary / step label / disclosure / button font size in typographic points (11pt, matched to Mac `Look.smallFont`).
pub const SMALL_PT: i32 = 11;
/// Monospaced error detail font size in typographic points (11pt Consolas).
pub const DETAIL_PT: i32 = 11;

/// Encodes `(r, g, b)` into Win32 `COLORREF` (`0x00BBGGRR`).
pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

/// Converts ARGB (`0xAARRGGBB`, e.g., `DwmGetColorizationColor`) to Win32 `COLORREF` (`0x00BBGGRR`).
pub const fn argb_to_colorref(argb: u32) -> u32 {
    let r = ((argb >> 16) & 0xFF) as u8;
    let g = ((argb >> 8) & 0xFF) as u8;
    let b = (argb & 0xFF) as u8;
    rgb(r, g, b)
}

/// Fallback primary button accent color: Windows 11 blue `#0067C0`.
pub const ACCENT_FALLBACK: u32 = rgb(0x00, 0x67, 0xC0);

/// Palette for either light or dark Windows theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub dark: bool,
    pub bg: u32,
    pub fg: u32,
    pub secondary: u32,
    pub seal: u32,
    pub dot_done: u32,
    pub detail_bg: u32,
    pub border: u32,
    pub btn_bg: u32,
    pub btn_hover: u32,
    pub btn_pressed: u32,
    pub accent: u32,
    pub accent_hover: u32,
    pub accent_fg: u32,
}

impl Palette {
    /// Builds light or dark palette matching Mac `ShanjieInstaller` light/dark captures + Windows accent color.
    pub fn for_theme(dark: bool, accent: u32) -> Self {
        let accent = if accent == 0 { ACCENT_FALLBACK } else { accent };
        let accent_hover = adjust_brightness(accent, if dark { 18 } else { -16 });
        let accent_fg = if relative_luma(accent) > 175 { rgb(0x11, 0x11, 0x11) } else { rgb(0xFF, 0xFF, 0xFF) };
        if dark {
            Self {
                dark: true,
                bg: rgb(0x1E, 0x1E, 0x1E),
                fg: rgb(0xF3, 0xF3, 0xF3),
                secondary: rgb(0xA6, 0xA6, 0xA6),
                // Vermilion seal in dark theme: #D4553F (WIN-W11 §1.1).
                seal: rgb(0xD4, 0x55, 0x3F),
                dot_done: rgb(0x78, 0x78, 0x78),
                detail_bg: rgb(0x26, 0x26, 0x26),
                border: rgb(0x45, 0x45, 0x45),
                btn_bg: rgb(0x33, 0x33, 0x33),
                btn_hover: rgb(0x40, 0x40, 0x40),
                btn_pressed: rgb(0x2A, 0x2A, 0x2A),
                accent,
                accent_hover,
                accent_fg,
            }
        } else {
            Self {
                dark: false,
                bg: rgb(0xFF, 0xFF, 0xFF),
                fg: rgb(0x1A, 0x1A, 0x1A),
                secondary: rgb(0x66, 0x66, 0x66),
                // Vermilion seal in light theme: #B83A2E (WIN-W11 §1.1).
                seal: rgb(0xB8, 0x3A, 0x2E),
                dot_done: rgb(0xA8, 0xA8, 0xA8),
                detail_bg: rgb(0xFA, 0xFA, 0xFA),
                border: rgb(0xD4, 0xD4, 0xD4),
                btn_bg: rgb(0xF0, 0xF0, 0xF0),
                btn_hover: rgb(0xE4, 0xE4, 0xE4),
                btn_pressed: rgb(0xD8, 0xD8, 0xD8),
                accent,
                accent_hover,
                accent_fg,
            }
        }
    }
}

fn adjust_brightness(colorref: u32, delta: i32) -> u32 {
    let clamp = |c: u32| (c as i32 + delta).clamp(0, 255) as u8;
    rgb(clamp(colorref & 0xFF), clamp((colorref >> 8) & 0xFF), clamp((colorref >> 16) & 0xFF))
}

fn relative_luma(colorref: u32) -> u32 {
    let r = colorref & 0xFF;
    let g = (colorref >> 8) & 0xFF;
    let b = (colorref >> 16) & 0xFF;
    (299 * r + 587 * g + 114 * b) / 1000
}

/// Scales a logical DIP value to physical pixels at `dpi` (96 DPI = 100%).
pub const fn scale_dip(dip: i32, dpi: u32) -> i32 {
    let d = if dpi < 96 { 96 } else { dpi } as i32;
    (dip * d + 48) / 96
}

/// Converts typographic points to negative `LOGFONT.lfHeight` at `dpi`.
pub const fn pt_to_lf_height(pt: i32, dpi: u32) -> i32 {
    let d = if dpi < 96 { 96 } else { dpi } as i32;
    -((pt * d + 36) / 72)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_matches_spec_vermilion_and_fallback_accent() {
        let light = Palette::for_theme(false, ACCENT_FALLBACK);
        assert_eq!(light.seal, rgb(0xB8, 0x3A, 0x2E));
        assert_eq!(light.accent, rgb(0x00, 0x67, 0xC0));
        let dark = Palette::for_theme(true, 0);
        assert_eq!(dark.seal, rgb(0xD4, 0x55, 0x3F));
        assert_eq!(dark.accent, ACCENT_FALLBACK);
    }

    #[test]
    fn dip_and_pt_scaling() {
        assert_eq!(scale_dip(560, 96), 560);
        assert_eq!(scale_dip(560, 144), 840);
        assert_eq!(scale_dip(56, 192), 112);
        assert_eq!(pt_to_lf_height(24, 96), -32);
        assert_eq!(pt_to_lf_height(13, 96), -17);
        assert_eq!(argb_to_colorref(0xFF00_67C0), ACCENT_FALLBACK);
    }
}
