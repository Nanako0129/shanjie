//! Windows 11 Fluent Design theme palette, measured layout geometry, and Direct2D/DirectWrite
//! painters for `shanjie-settings.exe` (Item A1).
//!
//! Pure-Rust layout geometry and palette constants live outside `#[cfg(windows)]` so unit tests
//! verify card heights, gaps, control IDs, DPI scaling, and scroll extents on every platform.
//!
//! Layout measurements (100% DPI = 96 dpi) were taken directly from Windows 11 25H2「設定」App
//! captures (`a1-winset-light-typing.png`, `a1-winset-dark-typing.png`, `a1-winset-light-lang.png`).

use crate::models::ModelRow;
use shanjie_win_proto::settings::HALF_PUNCT_ITEMS;

// ---- Control IDs (SetUi E2E compatibility contract: NEVER renumber) ----

pub const ID_SIDEBAR: usize = 100;

pub const ID_KEY_SCHEME: usize = 201;
pub const ID_LAYOUT: usize = 202;
pub const ID_PUNCT_LAYOUT: usize = 203;
pub const ID_HALF_PUNCT: usize = 204;
pub const ID_HALF_PUNCT_RESET: usize = 205;
pub const ID_PROFILE_MODE: usize = 206;
pub const ID_APP_PROFILES_LIST: usize = 207;
pub const ID_APP_PROFILES_REMOVE: usize = 208;
pub const ID_HALF_PUNCT_ETEN_NOTE: usize = 209;
pub const ID_APP_PROFILES_INPUT: usize = 210;
pub const ID_APP_PROFILES_ADD_MODE: usize = 211;
pub const ID_APP_PROFILES_ADD: usize = 212;
pub const ID_APP_PROFILES_TOGGLE: usize = 213;
pub const ID_APP_PROFILES_REFRESH: usize = 214;
pub const ID_APP_PROFILES_HINT: usize = 215;
pub const ID_HALF_PUNCT_BIT_BASE: usize = 220; // 220..=246 (27 bits)

pub const ID_PREDICTION: usize = 301;
pub const ID_BROWSER_FIRST: usize = 302;
pub const ID_ABBREVIATION: usize = 303;
pub const ID_ENGLISH: usize = 304;
pub const ID_ENGLISH_REV_GUARD: usize = 305;
pub const ID_ENGLISH_KEY_ORDER: usize = 306;
pub const ID_ENGLISH_OVERWRITE: usize = 307;
pub const ID_SHIFT_TOGGLE: usize = 308;
pub const ID_SHIFT_SIDE: usize = 309;
pub const ID_CJK_SPACING: usize = 310;
pub const ID_DEMOTE_SENSITIVE: usize = 311;
pub const ID_RERANK: usize = 312;
pub const ID_RERANK_LEVEL: usize = 313;
pub const ID_PACK_ACG: usize = 314;
pub const ID_PACK_QUOTES: usize = 315;
pub const ID_PACK_IT: usize = 316;
pub const ID_PACK_MEME: usize = 317;
pub const ID_PACK_BEAUTY: usize = 318;
pub const ID_PACK_ACG_DATE: usize = 319;
pub const ID_FUZZY_BASE: usize = 320; // 320..=325 (6 bits)
pub const ID_TONE3_SANDHI: usize = 326;
pub const ID_ABBREVIATION_TRY: usize = 327;

pub const ID_CAND_VERTICAL: usize = 401;

pub const ID_MEMORY_STATUS: usize = 501;
pub const ID_MEMORY_CLEAR: usize = 502;

pub const ID_DIAG_LOG: usize = 601;
pub const ID_DIAG_COPY: usize = 602;

pub const ID_ABOUT_WEBSITE: usize = 701;
pub const ID_ABOUT_AUTO_CHECK: usize = 702;
pub const ID_ABOUT_NOTIFY: usize = 703;
pub const ID_ABOUT_UPDATE_STATUS: usize = 704;
pub const ID_ABOUT_CHECK_NOW: usize = 705;
pub const ID_ABOUT_DOWNLOAD: usize = 706;

// ---- Pages & Fluent icon glyphs ----

pub const PAGES: [&str; 6] = ["一般", "選字", "外觀", "選字記憶", "診斷", "關於"];

/// Segoe Fluent Icons (fallback Segoe MDL2 Assets) codepoints for the 6 navigation items.
pub const PAGE_ICONS: [&str; 6] = [
    "\u{E713}", // 一般 (Settings)
    "\u{E8C1}", // 選字 (Characters)
    "\u{E771}", // 外觀 (Personalize)
    "\u{E81C}", // 選字記憶 (History)
    "\u{E9D9}", // 診斷 (Diagnostic)
    "\u{E946}", // 關於 (Info)
];

// ---- Measured Win11 Settings DIP constants (100% DPI = 96 dpi) ----

/// Default window width matching Win11 Settings (`a1-winset-light-typing.png`).
pub const DEFAULT_WIN_W_DIP: i32 = 900;
/// Default window height matching Win11 Settings (`a1-winset-light-typing.png`).
pub const DEFAULT_WIN_H_DIP: i32 = 640;
/// Minimum resizable window width so two-control cards (`ID_HALF_PUNCT_RESET` + toggle) never clip.
pub const MIN_WIN_W_DIP: i32 = 720;
/// Minimum resizable window height.
pub const MIN_WIN_H_DIP: i32 = 520;

/// Left navigation rail width (`a1-winset-light-typing.png`).
pub const NAV_PANE_W_DIP: i32 = 220;
/// Top spacer above the first navigation item so items align cleanly with the content page title.
pub const NAV_TOP_PAD_DIP: i32 = 12;
/// Vertical pitch per navigation item (measured 40 px at 100% DPI).
pub const NAV_ITEM_PITCH_DIP: i32 = 40;
/// Selected navigation pill height (measured 36 px at 100% DPI -> 2 DIP top/bottom inset).
pub const NAV_PILL_HEIGHT_DIP: i32 = 36;
/// Left/right margin of navigation selection pill inside the 220 DIP rail.
pub const NAV_PILL_MARGIN_X_DIP: i32 = 12;
/// Corner radius of the navigation pill.
pub const NAV_PILL_RADIUS_DIP: f32 = 4.0;
/// Left accent indicator bar width on the selected navigation item.
pub const NAV_ACCENT_BAR_W_DIP: i32 = 3;
/// Left accent indicator bar height on the selected navigation item.
pub const NAV_ACCENT_BAR_H_DIP: i32 = 16;
/// Inner horizontal padding from pill left edge to Fluent icon.
pub const NAV_ICON_PAD_LEFT_DIP: i32 = 12;
/// Fluent icon font size in the navigation rail.
pub const NAV_ICON_SIZE_DIP: i32 = 16;
/// Horizontal gap between Fluent icon and navigation label.
pub const NAV_ICON_GAP_DIP: i32 = 12;
/// Navigation label font size.
pub const NAV_TEXT_DIP: i32 = 14;

/// Content pane horizontal outer margin (measured 25–28 px at 100% DPI).
pub const CONTENT_PAD_X_DIP: i32 = 28;
/// Comfortable max content column width when the window is maximized.
pub const CONTENT_MAX_W_DIP: i32 = 960;
/// Page title font size (28 DIP Semibold `Segoe UI Variable Display`).
pub const PAGE_TITLE_DIP: i32 = 28;
/// Top padding above the page title.
pub const PAGE_TITLE_TOP_PAD_DIP: i32 = 16;
/// Height allocated for the page title line box.
pub const PAGE_TITLE_H_DIP: i32 = 38;
/// Vertical gap below page title before the first section or card.
pub const PAGE_TITLE_BOTTOM_GAP_DIP: i32 = 18;

/// Section header font size (14 DIP Semibold `Segoe UI Variable Text`).
pub const SECTION_HEADER_DIP: i32 = 14;
/// Top margin above a section header.
pub const SECTION_TOP_MARGIN_DIP: i32 = 20;
/// Height of a section header text box.
pub const SECTION_HEADER_H_DIP: i32 = 20;
/// Bottom margin below a section header before its first card.
pub const SECTION_BOTTOM_GAP_DIP: i32 = 8;

/// 2-line setting card height (title + subtitle; measured 69 px at 100% DPI).
pub const CARD_H_2LINE_DIP: i32 = 68;
/// 1-line setting card height (title only).
pub const CARD_H_1LINE_DIP: i32 = 56;
/// Vertical gap between consecutive setting cards (measured 3–4 px at 100% DPI).
pub const CARD_GAP_DIP: i32 = 4;
/// Setting card corner radius.
pub const CARD_RADIUS_DIP: f32 = 6.0;
/// Inner horizontal padding inside a setting card.
pub const CARD_PAD_X_DIP: i32 = 16;

/// Win11 ToggleSwitch capsule width (`40 x 20` DIP).
pub const TOGGLE_W_DIP: i32 = 40;
/// Win11 ToggleSwitch capsule height (`40 x 20` DIP).
pub const TOGGLE_H_DIP: i32 = 20;
/// Win11 ToggleSwitch capsule corner radius (`10` DIP).
pub const TOGGLE_RADIUS_DIP: f32 = 10.0;
/// Win11 ToggleSwitch inner thumb circle diameter (`12` DIP).
pub const TOGGLE_THUMB_DIP: i32 = 12;
/// Total ToggleSwitch child window width (`"開啟"/"關閉"` text + gap + capsule).
pub const TOGGLE_CTRL_W_DIP: i32 = 92;
/// Total ToggleSwitch child window height.
pub const TOGGLE_CTRL_H_DIP: i32 = 28;

/// Modern Win11 button corner radius.
pub const BTN_RADIUS_DIP: f32 = 4.0;
/// Standard button height inside setting cards.
pub const BTN_H_DIP: i32 = 30;
/// Standard combobox width inside setting cards.
pub const COMBO_W_DIP: i32 = 176;
/// Standard combobox height inside setting cards.
pub const COMBO_H_DIP: i32 = 30;
/// Compact checkbox square size (`18 x 18` DIP, 3 DIP corner radius).
pub const CHECKBOX_BOX_DIP: i32 = 18;
/// Compact checkbox corner radius.
pub const CHECKBOX_RADIUS_DIP: f32 = 3.0;

// ---- Light / Dark Palette (measured from a1-winset-light-typing.png & a1-winset-dark-typing.png) ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub window_fallback: u32,
    pub card_bg: u32,
    pub card_border: u32,
    pub nav_selected: u32,
    pub nav_hover: u32,
    pub accent: u32,
    pub accent_hover: u32,
    pub accent_pressed: u32,
    pub on_accent: u32,
    pub text_primary: u32,
    pub text_secondary: u32,
    pub text_disabled: u32,
    pub toggle_border_off: u32,
    pub toggle_thumb_off: u32,
    pub toggle_bg_off_hover: u32,
    pub btn_bg: u32,
    pub btn_bg_hover: u32,
    pub btn_bg_pressed: u32,
    pub btn_border: u32,
    pub input_bg: u32,
}

pub const LIGHT_PALETTE: Palette = Palette {
    window_fallback: 0xF3F3F3,
    card_bg: 0xFFFFFF,
    card_border: 0xE5E5E5,
    nav_selected: 0xEAEAEA,
    nav_hover: 0xEFEFEF,
    accent: 0x005FB8,
    accent_hover: 0x0053A3,
    accent_pressed: 0x00478D,
    on_accent: 0xFFFFFF,
    text_primary: 0x1A1A1A,
    text_secondary: 0x5D5D5D,
    text_disabled: 0x9E9E9E,
    toggle_border_off: 0x868686,
    toggle_thumb_off: 0x5D5D5D,
    toggle_bg_off_hover: 0xF3F3F3,
    btn_bg: 0xFBFBFB,
    btn_bg_hover: 0xF3F3F3,
    btn_bg_pressed: 0xEAEAEA,
    btn_border: 0xD9D9D9,
    input_bg: 0xFFFFFF,
};

pub const DARK_PALETTE: Palette = Palette {
    window_fallback: 0x202020,
    card_bg: 0x2B2B2B,
    card_border: 0x363636,
    nav_selected: 0x2D2D2D,
    nav_hover: 0x292929,
    accent: 0x60CDFF,
    accent_hover: 0x75D4FF,
    accent_pressed: 0x49B8EC,
    on_accent: 0x000000,
    text_primary: 0xFFFFFF,
    text_secondary: 0xB4B4B4,
    text_disabled: 0x6B6B6B,
    toggle_border_off: 0x9E9E9E,
    toggle_thumb_off: 0xCECECE,
    toggle_bg_off_hover: 0x353535,
    btn_bg: 0x373737,
    btn_bg_hover: 0x3E3E3E,
    btn_bg_pressed: 0x313131,
    btn_border: 0x474747,
    input_bg: 0x2D2D2D,
};

pub const fn palette(dark: bool) -> &'static Palette {
    if dark {
        &DARK_PALETTE
    } else {
        &LIGHT_PALETTE
    }
}

/// Scales a DIP value to physical pixels at `dpi` (rounded to nearest integer, min 96 dpi).
pub const fn scale(dip: i32, dpi: u32) -> i32 {
    (dip * dpi as i32 + 48) / 96
}

/// Converts a physical pixel width/height to DIP (floored/rounded safely, min 96 dpi).
pub const fn px_to_dip(px: i32, dpi: u32) -> i32 {
    let d = if dpi < 96 { 96 } else { dpi as i32 };
    (px * 96 + d / 2) / d
}

// ---- Declarative Pure-Rust Page Layout Model ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DipRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl DipRect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }
    pub const fn right(&self) -> i32 {
        self.x + self.w
    }
    pub const fn bottom(&self) -> i32 {
        self.y + self.h
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CardRect {
    pub rect: DipRect,
    pub divider_y: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextRole {
    PageTitle,
    SectionHeader,
    CardTitle,
    CardSubtitle,
    SubgroupHeader,
    Body,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextRun {
    pub rect: DipRect,
    pub text: String,
    pub role: TextRole,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlKind {
    ToggleSwitch,
    Checkbox,
    ComboBox,
    EditableComboBox,
    SecondaryButton,
    PrimaryButton,
    EditBox,
    ListBox,
    DynamicLabel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlSlot {
    pub id: usize,
    pub kind: ControlKind,
    pub rect: DipRect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageLayout {
    pub card_x: i32,
    pub card_w: i32,
    pub content_h_dip: i32,
    pub cards: Vec<CardRect>,
    pub texts: Vec<TextRun>,
    pub controls: Vec<ControlSlot>,
}

/// Inputs required to compute the declarative layout of a page without touching Win32 handles.
pub struct PageLayoutInput<'a> {
    pub page: usize,
    pub pane_w_dip: i32,
    pub acg_data_date: Option<&'a str>,
    pub models: &'a [ModelRow],
    pub product_name: &'a str,
    pub version_str: &'a str,
}

/// Computes the card, text, and child-control geometry in DIP for `input.page`.
pub fn build_page_layout(input: &PageLayoutInput<'_>) -> PageLayout {
    let min_card_w = 400;
    let card_w = (input.pane_w_dip - CONTENT_PAD_X_DIP * 2).clamp(min_card_w, CONTENT_MAX_W_DIP);
    let card_x = CONTENT_PAD_X_DIP;
    let inner_x = card_x + CARD_PAD_X_DIP;
    let inner_w = card_w - CARD_PAD_X_DIP * 2;
    let inner_right = card_x + card_w - CARD_PAD_X_DIP;

    let mut cards = Vec::new();
    let mut texts = Vec::new();
    let mut controls = Vec::new();

    let mut y = PAGE_TITLE_TOP_PAD_DIP;
    let title = PAGES.get(input.page).copied().unwrap_or(PAGES[0]);
    texts.push(TextRun {
        rect: DipRect::new(card_x, y, card_w, PAGE_TITLE_H_DIP),
        text: title.to_owned(),
        role: TextRole::PageTitle,
    });
    y += PAGE_TITLE_H_DIP + PAGE_TITLE_BOTTOM_GAP_DIP;

    let push_section = |texts: &mut Vec<TextRun>, y: &mut i32, header: &str, is_first: bool| {
        if !is_first {
            *y += SECTION_TOP_MARGIN_DIP;
        }
        texts.push(TextRun {
            rect: DipRect::new(card_x, *y, card_w, SECTION_HEADER_H_DIP),
            text: header.to_owned(),
            role: TextRole::SectionHeader,
        });
        *y += SECTION_HEADER_H_DIP + SECTION_BOTTOM_GAP_DIP;
    };

    let push_card_1line = |cards: &mut Vec<CardRect>,
                           texts: &mut Vec<TextRun>,
                           controls: &mut Vec<ControlSlot>,
                           y: &mut i32,
                           title_str: &str,
                           ctrl_id: Option<(usize, ControlKind, i32, i32)>| {
        cards.push(CardRect { rect: DipRect::new(card_x, *y, card_w, CARD_H_1LINE_DIP), divider_y: None });
        let right_reserved = ctrl_id.map_or(0, |(_, _, cw, _)| cw + 12);
        let text_w = (inner_w - right_reserved).max(120);
        texts.push(TextRun {
            rect: DipRect::new(inner_x, *y + (CARD_H_1LINE_DIP - 22) / 2, text_w, 22),
            text: title_str.to_owned(),
            role: TextRole::CardTitle,
        });
        if let Some((id, kind, cw, ch)) = ctrl_id {
            controls.push(ControlSlot {
                id,
                kind,
                rect: DipRect::new(inner_right - cw, *y + (CARD_H_1LINE_DIP - ch) / 2, cw, ch),
            });
        }
        *y += CARD_H_1LINE_DIP + CARD_GAP_DIP;
    };

    let push_card_2line = |cards: &mut Vec<CardRect>,
                           texts: &mut Vec<TextRun>,
                           controls: &mut Vec<ControlSlot>,
                           y: &mut i32,
                           title_str: &str,
                           sub_str: Option<&str>,
                           ctrl_id: Option<(usize, ControlKind, i32, i32)>| {
        cards.push(CardRect { rect: DipRect::new(card_x, *y, card_w, CARD_H_2LINE_DIP), divider_y: None });
        let right_reserved = ctrl_id.map_or(0, |(_, _, cw, _)| cw + 12);
        let text_w = (inner_w - right_reserved).max(120);
        texts.push(TextRun {
            rect: DipRect::new(inner_x, *y + 13, text_w, 22),
            text: title_str.to_owned(),
            role: TextRole::CardTitle,
        });
        if let Some(sub) = sub_str {
            texts.push(TextRun {
                rect: DipRect::new(inner_x, *y + 36, text_w, 20),
                text: sub.to_owned(),
                role: TextRole::CardSubtitle,
            });
        }
        if let Some((id, kind, cw, ch)) = ctrl_id {
            controls.push(ControlSlot {
                id,
                kind,
                rect: DipRect::new(inner_right - cw, *y + (CARD_H_2LINE_DIP - ch) / 2, cw, ch),
            });
        }
        *y += CARD_H_2LINE_DIP + CARD_GAP_DIP;
    };

    match input.page {
        0 => {
            // 一般頁
            push_section(&mut texts, &mut y, "鍵盤", true);
            push_card_2line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "按鍵習慣",
                Some("選擇注音與功能鍵的操作方式"),
                Some((ID_KEY_SCHEME, ControlKind::ComboBox, COMBO_W_DIP, COMBO_H_DIP)),
            );
            push_card_2line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "鍵盤排列",
                Some("選擇注音符號對應的實體鍵位"),
                Some((ID_LAYOUT, ControlKind::ComboBox, COMBO_W_DIP, COMBO_H_DIP)),
            );
            push_card_2line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "標點排列",
                Some("選擇全形標點符號的按鍵組合"),
                Some((ID_PUNCT_LAYOUT, ControlKind::ComboBox, COMBO_W_DIP, COMBO_H_DIP)),
            );

            push_section(&mut texts, &mut y, "半形符號", false);
            // Master HalfPunct card with Reset button + ToggleSwitch
            {
                cards.push(CardRect { rect: DipRect::new(card_x, y, card_w, CARD_H_2LINE_DIP), divider_y: None });
                let reset_w = 88;
                let gap = 12;
                let reserved = reset_w + gap + TOGGLE_CTRL_W_DIP + 12;
                let text_w = (inner_w - reserved).max(120);
                texts.push(TextRun {
                    rect: DipRect::new(inner_x, y + 13, text_w, 22),
                    text: "部分符號使用半形".to_owned(),
                    role: TextRole::CardTitle,
                });
                texts.push(TextRun {
                    rect: DipRect::new(inner_x, y + 36, text_w, 20),
                    text: "打字時將勾選的符號鍵直接輸出為半形".to_owned(),
                    role: TextRole::CardSubtitle,
                });
                let toggle_x = inner_right - TOGGLE_CTRL_W_DIP;
                let reset_x = toggle_x - gap - reset_w;
                controls.push(ControlSlot {
                    id: ID_HALF_PUNCT_RESET,
                    kind: ControlKind::SecondaryButton,
                    rect: DipRect::new(reset_x, y + (CARD_H_2LINE_DIP - BTN_H_DIP) / 2, reset_w, BTN_H_DIP),
                });
                controls.push(ControlSlot {
                    id: ID_HALF_PUNCT,
                    kind: ControlKind::ToggleSwitch,
                    rect: DipRect::new(toggle_x, y + (CARD_H_2LINE_DIP - TOGGLE_CTRL_H_DIP) / 2, TOGGLE_CTRL_W_DIP, TOGGLE_CTRL_H_DIP),
                });
                y += CARD_H_2LINE_DIP + CARD_GAP_DIP;
            }

            // 27 half-punct bit checkboxes inside a grouped container card
            {
                let card_top = y;
                let mut cy = card_top + 14;
                let cols = 2;
                let col_gap = 12;
                let col_w = (inner_w - col_gap) / cols;
                let groups: [(&str, usize, usize); 3] = [
                    ("程式與指令", 0, 14),
                    ("括號與引號", 14, 23),
                    ("中文句讀鍵位", 23, 27),
                ];
                for (g_idx, (g_title, start, end)) in groups.iter().enumerate() {
                    if g_idx > 0 {
                        cy += 8;
                    }
                    texts.push(TextRun {
                        rect: DipRect::new(inner_x, cy, inner_w, 20),
                        text: (*g_title).to_owned(),
                        role: TextRole::SubgroupHeader,
                    });
                    cy += 24;
                    let slice = &HALF_PUNCT_ITEMS[*start..*end];
                    for (offset, _) in slice.iter().enumerate() {
                        let idx = start + offset;
                        let col = (offset % 2) as i32;
                        let cx = inner_x + col * (col_w + col_gap);
                        controls.push(ControlSlot {
                            id: ID_HALF_PUNCT_BIT_BASE + idx,
                            kind: ControlKind::Checkbox,
                            rect: DipRect::new(cx, cy, col_w, 24),
                        });
                        if col == 1 || offset + 1 == slice.len() {
                            cy += 26;
                        }
                    }
                }
                cy += 4;
                controls.push(ControlSlot {
                    id: ID_HALF_PUNCT_ETEN_NOTE,
                    kind: ControlKind::DynamicLabel,
                    rect: DipRect::new(inner_x, cy, inner_w, 20),
                });
                cy += 28;
                cards.push(CardRect { rect: DipRect::new(card_x, card_top, card_w, cy - card_top), divider_y: None });
                y = cy + CARD_GAP_DIP;
            }

            push_section(&mut texts, &mut y, "聊天／書面", false);
            push_card_2line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "切換方式",
                Some("依使用中的應用程式自動切換語氣，或固定為聊天／書面"),
                Some((ID_PROFILE_MODE, ControlKind::ComboBox, COMBO_W_DIP, COMBO_H_DIP)),
            );

            // Per-app profile management card
            {
                let card_top = y;
                let mut cy = card_top + 14;
                texts.push(TextRun {
                    rect: DipRect::new(inner_x, cy, inner_w, 22),
                    text: "個別設定的 App".to_owned(),
                    role: TextRole::CardTitle,
                });
                cy += 22;
                texts.push(TextRun {
                    rect: DipRect::new(inner_x, cy, inner_w, 20),
                    text: "於「依 App 自動」時生效，最多 256 筆（可輸入或從目前執行中的程式挑選）".to_owned(),
                    role: TextRole::CardSubtitle,
                });
                cy += 28;

                let mode_w = 80;
                let add_w = 64;
                let ref_w = 64;
                let gap = 8;
                let in_w = (inner_w - mode_w - add_w - ref_w - gap * 3).max(120);
                let mode_x = inner_x + in_w + gap;
                let add_x = mode_x + mode_w + gap;
                let ref_x = add_x + add_w + gap;
                controls.push(ControlSlot {
                    id: ID_APP_PROFILES_INPUT,
                    kind: ControlKind::EditableComboBox,
                    rect: DipRect::new(inner_x, cy, in_w, 28),
                });
                controls.push(ControlSlot {
                    id: ID_APP_PROFILES_ADD_MODE,
                    kind: ControlKind::ComboBox,
                    rect: DipRect::new(mode_x, cy, mode_w, 28),
                });
                controls.push(ControlSlot {
                    id: ID_APP_PROFILES_ADD,
                    kind: ControlKind::PrimaryButton,
                    rect: DipRect::new(add_x, cy, add_w, 28),
                });
                controls.push(ControlSlot {
                    id: ID_APP_PROFILES_REFRESH,
                    kind: ControlKind::SecondaryButton,
                    rect: DipRect::new(ref_x, cy, ref_w, 28),
                });
                cy += 34;

                controls.push(ControlSlot {
                    id: ID_APP_PROFILES_HINT,
                    kind: ControlKind::DynamicLabel,
                    rect: DipRect::new(inner_x, cy, inner_w, 20),
                });
                cy += 22;

                controls.push(ControlSlot {
                    id: ID_APP_PROFILES_LIST,
                    kind: ControlKind::ListBox,
                    rect: DipRect::new(inner_x, cy, inner_w, 108),
                });
                cy += 116;

                controls.push(ControlSlot {
                    id: ID_APP_PROFILES_TOGGLE,
                    kind: ControlKind::SecondaryButton,
                    rect: DipRect::new(inner_x, cy, 136, BTN_H_DIP),
                });
                controls.push(ControlSlot {
                    id: ID_APP_PROFILES_REMOVE,
                    kind: ControlKind::SecondaryButton,
                    rect: DipRect::new(inner_x + 144, cy, 136, BTN_H_DIP),
                });
                cy += BTN_H_DIP + 16;

                cards.push(CardRect { rect: DipRect::new(card_x, card_top, card_w, cy - card_top), divider_y: None });
                y = cy + CARD_GAP_DIP;
            }
        }
        1 => {
            // 選字頁
            push_section(&mut texts, &mut y, "智慧輸入與預測", true);
            push_card_2line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "即時預測",
                Some("輸入時在候選列提示接下來可能用到的詞彙"),
                Some((ID_PREDICTION, ControlKind::ToggleSwitch, TOGGLE_CTRL_W_DIP, TOGGLE_CTRL_H_DIP)),
            );
            push_card_2line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "在瀏覽器裡，第一個字不顯示預測",
                Some("避免在網址列或搜尋框輸入第一個字時被預測詞干擾"),
                Some((ID_BROWSER_FIRST, ControlKind::ToggleSwitch, TOGGLE_CTRL_W_DIP, TOGGLE_CTRL_H_DIP)),
            );

            // Abbreviation card (toggle + divider + examples + try box)
            {
                let card_top = y;
                let reserved = TOGGLE_CTRL_W_DIP + 12;
                let text_w = (inner_w - reserved).max(120);
                texts.push(TextRun {
                    rect: DipRect::new(inner_x, y + 13, text_w, 22),
                    text: "可省略韻母".to_owned(),
                    role: TextRole::CardTitle,
                });
                texts.push(TextRun {
                    rect: DipRect::new(inner_x, y + 36, text_w, 20),
                    text: "只打聲母、不打聲調也能從預測列選詞（開著時中英混打不作用）".to_owned(),
                    role: TextRole::CardSubtitle,
                });
                controls.push(ControlSlot {
                    id: ID_ABBREVIATION,
                    kind: ControlKind::ToggleSwitch,
                    rect: DipRect::new(inner_right - TOGGLE_CTRL_W_DIP, y + (CARD_H_2LINE_DIP - TOGGLE_CTRL_H_DIP) / 2, TOGGLE_CTRL_W_DIP, TOGGLE_CTRL_H_DIP),
                });
                let div_y = card_top + CARD_H_2LINE_DIP;
                let mut cy = div_y + 12;
                texts.push(TextRun {
                    rect: DipRect::new(inner_x, cy, inner_w, 20),
                    text: "範例：ㄇ ㄊ → 明天　｜　ㄇ ㄅ ㄈ → 沒辦法　｜　ㄗㄨㄟ ㄐㄧㄣ → 最近".to_owned(),
                    role: TextRole::CardSubtitle,
                });
                cy += 26;
                controls.push(ControlSlot {
                    id: ID_ABBREVIATION_TRY,
                    kind: ControlKind::EditBox,
                    rect: DipRect::new(inner_x, cy, inner_w, 30),
                });
                cy += 30 + 14;
                cards.push(CardRect { rect: DipRect::new(card_x, card_top, card_w, cy - card_top), divider_y: Some(div_y) });
                y = cy + CARD_GAP_DIP;
            }

            push_section(&mut texts, &mut y, "中英混打與切換", false);
            push_card_2line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "中英混打",
                Some("不必切換輸入法，直接輸入常見英文單字"),
                Some((ID_ENGLISH, ControlKind::ToggleSwitch, TOGGLE_CTRL_W_DIP, TOGGLE_CTRL_H_DIP)),
            );
            push_card_1line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "快打時鍵序顛倒不當英文",
                Some((ID_ENGLISH_REV_GUARD, ControlKind::ToggleSwitch, TOGGLE_CTRL_W_DIP, TOGGLE_CTRL_H_DIP)),
            );
            push_card_1line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "依按鍵順序判斷英文",
                Some((ID_ENGLISH_KEY_ORDER, ControlKind::ToggleSwitch, TOGGLE_CTRL_W_DIP, TOGGLE_CTRL_H_DIP)),
            );
            push_card_1line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "重打同一個位置算英文",
                Some((ID_ENGLISH_OVERWRITE, ControlKind::ToggleSwitch, TOGGLE_CTRL_W_DIP, TOGGLE_CTRL_H_DIP)),
            );
            push_card_2line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "單按 Shift 切換中英",
                Some("輕按一下 Shift 鍵在中文與英文輸入模式之間切換"),
                Some((ID_SHIFT_TOGGLE, ControlKind::ToggleSwitch, TOGGLE_CTRL_W_DIP, TOGGLE_CTRL_H_DIP)),
            );
            push_card_1line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "Shift 鍵位置",
                Some((ID_SHIFT_SIDE, ControlKind::ComboBox, COMBO_W_DIP, COMBO_H_DIP)),
            );
            push_card_2line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "中英文之間自動加空格",
                Some("在中文字與英數字交界處自動補上空白"),
                Some((ID_CJK_SPACING, ControlKind::ToggleSwitch, TOGGLE_CTRL_W_DIP, TOGGLE_CTRL_H_DIP)),
            );

            push_section(&mut texts, &mut y, "候選詞排序與語意", false);
            push_card_2line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "避免把敏感字詞排在前面",
                Some("降低不雅或敏感詞彙出現在預設首選的機率"),
                Some((ID_DEMOTE_SENSITIVE, ControlKind::ToggleSwitch, TOGGLE_CTRL_W_DIP, TOGGLE_CTRL_H_DIP)),
            );
            push_card_2line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "語意校正",
                Some("使用本機語言模型依上下文調整同音字詞排序"),
                Some((ID_RERANK, ControlKind::ToggleSwitch, TOGGLE_CTRL_W_DIP, TOGGLE_CTRL_H_DIP)),
            );
            push_card_1line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "語意校正強度",
                Some((ID_RERANK_LEVEL, ControlKind::ComboBox, COMBO_W_DIP, COMBO_H_DIP)),
            );

            push_section(&mut texts, &mut y, "詞包", false);
            // ACG pack card: dynamic ID_PACK_ACG_DATE subtitle when acg_data_date is Some
            {
                cards.push(CardRect { rect: DipRect::new(card_x, y, card_w, CARD_H_2LINE_DIP), divider_y: None });
                let reserved = TOGGLE_CTRL_W_DIP + 12;
                let text_w = (inner_w - reserved).max(120);
                texts.push(TextRun {
                    rect: DipRect::new(inner_x, y + 13, text_w, 22),
                    text: "動漫與遊戲詞".to_owned(),
                    role: TextRole::CardTitle,
                });
                if input.acg_data_date.is_some() {
                    controls.push(ControlSlot {
                        id: ID_PACK_ACG_DATE,
                        kind: ControlKind::DynamicLabel,
                        rect: DipRect::new(inner_x, y + 36, text_w, 20),
                    });
                } else {
                    texts.push(TextRun {
                        rect: DipRect::new(inner_x, y + 36, text_w, 20),
                        text: "擴充作品名稱、角色與 ACG 常用詞彙".to_owned(),
                        role: TextRole::CardSubtitle,
                    });
                }
                controls.push(ControlSlot {
                    id: ID_PACK_ACG,
                    kind: ControlKind::ToggleSwitch,
                    rect: DipRect::new(inner_right - TOGGLE_CTRL_W_DIP, y + (CARD_H_2LINE_DIP - TOGGLE_CTRL_H_DIP) / 2, TOGGLE_CTRL_W_DIP, TOGGLE_CTRL_H_DIP),
                });
                y += CARD_H_2LINE_DIP + CARD_GAP_DIP;
            }
            push_card_1line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "經典台詞",
                Some((ID_PACK_QUOTES, ControlKind::ToggleSwitch, TOGGLE_CTRL_W_DIP, TOGGLE_CTRL_H_DIP)),
            );
            push_card_1line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "資訊與 AI 詞",
                Some((ID_PACK_IT, ControlKind::ToggleSwitch, TOGGLE_CTRL_W_DIP, TOGGLE_CTRL_H_DIP)),
            );
            push_card_1line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "迷因與實況用語",
                Some((ID_PACK_MEME, ControlKind::ToggleSwitch, TOGGLE_CTRL_W_DIP, TOGGLE_CTRL_H_DIP)),
            );
            push_card_1line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "美妝與保養詞",
                Some((ID_PACK_BEAUTY, ControlKind::ToggleSwitch, TOGGLE_CTRL_W_DIP, TOGGLE_CTRL_H_DIP)),
            );

            push_section(&mut texts, &mut y, "模糊輸入", false);
            {
                let card_top = y;
                let mut cy = card_top + 14;
                let col_gap = 12;
                let col_w = (inner_w - col_gap) / 2;
                for bit in 0..6usize {
                    let col = (bit % 2) as i32;
                    let cx = inner_x + col * (col_w + col_gap);
                    controls.push(ControlSlot {
                        id: ID_FUZZY_BASE + bit,
                        kind: ControlKind::Checkbox,
                        rect: DipRect::new(cx, cy, col_w, 24),
                    });
                    if col == 1 {
                        cy += 28;
                    }
                }
                cy += 10;
                cards.push(CardRect { rect: DipRect::new(card_x, card_top, card_w, cy - card_top), divider_y: None });
                y = cy + CARD_GAP_DIP;
            }
            push_card_2line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "變調與口語讀音",
                Some("容許常見口語變調與連音讀法"),
                Some((ID_TONE3_SANDHI, ControlKind::ToggleSwitch, TOGGLE_CTRL_W_DIP, TOGGLE_CTRL_H_DIP)),
            );
        }
        2 => {
            // 外觀頁
            push_section(&mut texts, &mut y, "候選窗", true);
            push_card_2line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "候選窗方向",
                Some("選擇候選詞列表以橫向或直向排列"),
                Some((ID_CAND_VERTICAL, ControlKind::ComboBox, COMBO_W_DIP, COMBO_H_DIP)),
            );
            push_card_2line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "系統主題",
                Some("Windows 版候選窗採純色淺／深主題，自動跟隨系統外觀。"),
                None,
            );
        }
        3 => {
            // 選字記憶頁
            push_section(&mut texts, &mut y, "本機學習與隱私", true);
            {
                cards.push(CardRect { rect: DipRect::new(card_x, y, card_w, CARD_H_2LINE_DIP), divider_y: None });
                texts.push(TextRun {
                    rect: DipRect::new(inner_x, y + 13, inner_w, 22),
                    text: "目前狀態".to_owned(),
                    role: TextRole::CardTitle,
                });
                controls.push(ControlSlot {
                    id: ID_MEMORY_STATUS,
                    kind: ControlKind::DynamicLabel,
                    rect: DipRect::new(inner_x, y + 36, inner_w, 20),
                });
                y += CARD_H_2LINE_DIP + CARD_GAP_DIP;
            }
            {
                let card_top = y;
                let btn_w = 148;
                let text_w = (inner_w - btn_w - 16).max(140);
                let mut cy = card_top + 14;
                texts.push(TextRun {
                    rect: DipRect::new(inner_x, cy, text_w, 22),
                    text: "清除選字記憶".to_owned(),
                    role: TextRole::CardTitle,
                });
                cy += 24;
                texts.push(TextRun {
                    rect: DipRect::new(inner_x, cy, text_w, 42),
                    text: "選字記憶僅存放於本機使用者目錄（%LOCALAPPDATA%），不會漫遊或上傳；清除不會影響 Windows 備份或陰影複製中的歷史副本。".to_owned(),
                    role: TextRole::CardSubtitle,
                });
                cy += 42 + 14;
                let card_h = cy - card_top;
                controls.push(ControlSlot {
                    id: ID_MEMORY_CLEAR,
                    kind: ControlKind::SecondaryButton,
                    rect: DipRect::new(inner_right - btn_w, card_top + (card_h - BTN_H_DIP) / 2, btn_w, BTN_H_DIP),
                });
                cards.push(CardRect { rect: DipRect::new(card_x, card_top, card_w, card_h), divider_y: None });
                y = cy + CARD_GAP_DIP;
            }
        }
        4 => {
            // 診斷頁
            push_section(&mut texts, &mut y, "除錯紀錄", true);
            {
                let card_top = y;
                let reserved = TOGGLE_CTRL_W_DIP + 12;
                let text_w = (inner_w - reserved).max(140);
                let mut cy = card_top + 14;
                texts.push(TextRun {
                    rect: DipRect::new(inner_x, cy, text_w, 22),
                    text: "記錄偶發問題的診斷資料".to_owned(),
                    role: TextRole::CardTitle,
                });
                cy += 24;
                texts.push(TextRun {
                    rect: DipRect::new(inner_x, cy, text_w, 40),
                    text: "只存在這台電腦的記憶體裡，不會自動送出，也不記你打的字。切換開關或結束常駐程序時會立刻清空。".to_owned(),
                    role: TextRole::CardSubtitle,
                });
                cy += 40 + 14;
                let card_h = cy - card_top;
                controls.push(ControlSlot {
                    id: ID_DIAG_LOG,
                    kind: ControlKind::ToggleSwitch,
                    rect: DipRect::new(inner_right - TOGGLE_CTRL_W_DIP, card_top + (card_h - TOGGLE_CTRL_H_DIP) / 2, TOGGLE_CTRL_W_DIP, TOGGLE_CTRL_H_DIP),
                });
                cards.push(CardRect { rect: DipRect::new(card_x, card_top, card_w, card_h), divider_y: None });
                y = cy + CARD_GAP_DIP;
            }
            push_card_2line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "複製診斷紀錄",
                Some("先在預覽視窗檢視內容，確認後再複製到剪貼簿"),
                Some((ID_DIAG_COPY, ControlKind::SecondaryButton, 148, BTN_H_DIP)),
            );
        }
        _ => {
            // 關於頁
            {
                let btn_w = 204;
                let text_w = (inner_w - btn_w - 12).max(120);
                cards.push(CardRect { rect: DipRect::new(card_x, y, card_w, CARD_H_2LINE_DIP), divider_y: None });
                texts.push(TextRun {
                    rect: DipRect::new(inner_x, y + 13, text_w, 22),
                    text: input.product_name.to_owned(),
                    role: TextRole::CardTitle,
                });
                texts.push(TextRun {
                    rect: DipRect::new(inner_x, y + 36, text_w, 20),
                    text: format!("版本：{}", input.version_str),
                    role: TextRole::CardSubtitle,
                });
                controls.push(ControlSlot {
                    id: ID_ABOUT_WEBSITE,
                    kind: ControlKind::SecondaryButton,
                    rect: DipRect::new(inner_right - btn_w, y + (CARD_H_2LINE_DIP - BTN_H_DIP) / 2, btn_w, BTN_H_DIP),
                });
                y += CARD_H_2LINE_DIP + CARD_GAP_DIP;
            }

            push_section(&mut texts, &mut y, "更新", false);
            push_card_2line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "自動檢查更新",
                Some("定期在背景確認是否有新版本釋出"),
                Some((ID_ABOUT_AUTO_CHECK, ControlKind::ToggleSwitch, TOGGLE_CTRL_W_DIP, TOGGLE_CTRL_H_DIP)),
            );
            push_card_2line(
                &mut cards,
                &mut texts,
                &mut controls,
                &mut y,
                "有新版本時顯示系統通知",
                Some("發現可用更新時於右下角顯示通知"),
                Some((ID_ABOUT_NOTIFY, ControlKind::ToggleSwitch, TOGGLE_CTRL_W_DIP, TOGGLE_CTRL_H_DIP)),
            );
            {
                let card_h = 88;
                cards.push(CardRect { rect: DipRect::new(card_x, y, card_w, card_h), divider_y: None });
                let chk_w = 120;
                let dl_w = 140;
                let gap = 8;
                controls.push(ControlSlot {
                    id: ID_ABOUT_UPDATE_STATUS,
                    kind: ControlKind::DynamicLabel,
                    rect: DipRect::new(inner_x, y + 14, inner_w, 22),
                });
                let chk_x = inner_right - chk_w;
                let dl_x = chk_x - gap - dl_w;
                let btn_y = y + 44;
                controls.push(ControlSlot {
                    id: ID_ABOUT_DOWNLOAD,
                    kind: ControlKind::PrimaryButton,
                    rect: DipRect::new(dl_x, btn_y, dl_w, BTN_H_DIP),
                });
                controls.push(ControlSlot {
                    id: ID_ABOUT_CHECK_NOW,
                    kind: ControlKind::PrimaryButton,
                    rect: DipRect::new(chk_x, btn_y, chk_w, BTN_H_DIP),
                });
                y += card_h + CARD_GAP_DIP;
            }

            push_section(&mut texts, &mut y, "語言模型（data\\models.tsv）", false);
            {
                let card_top = y;
                let mut cy = card_top + 14;
                if input.models.is_empty() {
                    texts.push(TextRun {
                        rect: DipRect::new(inner_x, cy, inner_w, 22),
                        text: "未找到 data\\models.tsv。".to_owned(),
                        role: TextRole::CardSubtitle,
                    });
                    cy += 24;
                } else {
                    for m in input.models {
                        let short_hash = &m.sha256[..8.min(m.sha256.len())];
                        let line = format!("{}  ·  {}  ·  {}  ({})", m.code, m.role, m.file, short_hash);
                        texts.push(TextRun {
                            rect: DipRect::new(inner_x, cy, inner_w, 20),
                            text: line,
                            role: TextRole::Body,
                        });
                        cy += 24;
                    }
                }
                cy += 10;
                cards.push(CardRect { rect: DipRect::new(card_x, card_top, card_w, cy - card_top), divider_y: None });
                y = cy + CARD_GAP_DIP;
            }

            {
                let card_top = y;
                let mut cy = card_top + 14;
                texts.push(TextRun {
                    rect: DipRect::new(inner_x, cy, inner_w, 22),
                    text: "開放原始碼授權".to_owned(),
                    role: TextRole::CardTitle,
                });
                cy += 24;
                texts.push(TextRun {
                    rect: DipRect::new(inner_x, cy, inner_w, 38),
                    text: "程式以 Apache-2.0 授權釋出；詞庫與模型的授權與出處位於安裝資料夾的 LICENSES。".to_owned(),
                    role: TextRole::CardSubtitle,
                });
                cy += 38 + 14;
                cards.push(CardRect { rect: DipRect::new(card_x, card_top, card_w, cy - card_top), divider_y: None });
                y = cy + CARD_GAP_DIP;
            }
        }
    }

    PageLayout {
        card_x,
        card_w,
        content_h_dip: y + PAGE_TITLE_TOP_PAD_DIP,
        cards,
        texts,
        controls,
    }
}

// ---- Windows Direct2D / DirectWrite / DWM Mica / UxTheme helpers ----

#[cfg(windows)]
pub mod win_paint {
    use super::*;
    use std::cell::RefCell;
    use std::ffi::c_void;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{COLORREF, HWND, RECT};
    use windows::Win32::Graphics::Direct2D::Common::{D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F};
    use windows::Win32::Graphics::Direct2D::{
        D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush, ID2D1StrokeStyle, D2D1_DEBUG_LEVEL_NONE, D2D1_DRAW_TEXT_OPTIONS_CLIP,
        D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_ELLIPSE, D2D1_FACTORY_OPTIONS, D2D1_FACTORY_TYPE_MULTI_THREADED, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_RENDER_TARGET_PROPERTIES,
        D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
    };
    use windows::Win32::Graphics::DirectWrite::{
        DWriteCreateFactory, IDWriteFactory, IDWriteFontCollection, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
        DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
    };
    use windows::Win32::Graphics::Dwm::{DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWINDOWATTRIBUTE, DWMWA_USE_IMMERSIVE_DARK_MODE};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleDC, CreateDIBSection, CreateSolidBrush, DeleteDC, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HBRUSH, HDC,
        HGDIOBJ, SelectObject, SRCCOPY,
    };
    use windows::Win32::Foundation::HINSTANCE;
    use windows::Win32::UI::Controls::{SetWindowTheme, MARGINS};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, LoadImageW, HICON, IMAGE_ICON, LR_DEFAULTCOLOR, LR_SHARED, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON,
    };

    const DWMWA_SYSTEMBACKDROP_TYPE_ATTR: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(38);
    const DWMSBT_MAINWINDOW_VAL: i32 = 2;
    const MAX_FRAME_DIM: i32 = 8192;

    const TRIM_CHAR: DWRITE_TRIMMING = DWRITE_TRIMMING {
        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
        delimiter: 0,
        delimiterCount: 0,
    };

    pub const fn colorref_from_rgb(rgb: u32) -> COLORREF {
        let r = (rgb >> 16) & 0xFF;
        let g = (rgb >> 8) & 0xFF;
        let b = rgb & 0xFF;
        COLORREF(r | (g << 8) | (b << 16))
    }

    pub const fn d2d_color(rgb: u32, alpha: f32) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: ((rgb >> 16) & 0xFF) as f32 / 255.0,
            g: ((rgb >> 8) & 0xFF) as f32 / 255.0,
            b: (rgb & 0xFF) as f32 / 255.0,
            a: alpha,
        }
    }

    pub const fn d2d_rect(l: f32, t: f32, r: f32, b: f32) -> D2D_RECT_F {
        D2D_RECT_F { left: l, top: t, right: r, bottom: b }
    }

    pub const fn d2d_round(l: f32, t: f32, r: f32, b: f32, rad: f32) -> D2D1_ROUNDED_RECT {
        D2D1_ROUNDED_RECT { rect: d2d_rect(l, t, r, b), radiusX: rad, radiusY: rad }
    }

    fn d2d_pt<T>(x: f32, y: f32) -> T {
        const { assert!(std::mem::size_of::<T>() == 8) };
        // SAFETY: `T` is `windows_numerics::Vector2` (`repr(C)` `[f32; 2]`).
        unsafe { std::mem::transmute_copy(&[x, y]) }
    }

    /// Creates a solid `HBRUSH` from a 24-bit `0xRRGGBB` color.
    pub fn solid_brush(rgb: u32) -> HBRUSH {
        // SAFETY: pure GDI brush creation.
        unsafe { CreateSolidBrush(colorref_from_rgb(rgb)) }
    }

    /// Loads the embedded official application icon (`RT_GROUP_ICON` ID 1) at standard and small icon sizes.
    /// Returns default null handles gracefully if resource ID 1 is absent (e.g. before icon resource integration).
    pub fn load_app_icons(hinst: HINSTANCE) -> (HICON, HICON) {
        const RT_ICON_ID_1: PCWSTR = PCWSTR(1usize as *const u16);
        // SAFETY: standard Win32 LoadImageW with `LR_SHARED` on `RT_GROUP_ICON` ID 1.
        unsafe {
            let cx = GetSystemMetrics(SM_CXICON);
            let cy = GetSystemMetrics(SM_CYICON);
            let sm_cx = GetSystemMetrics(SM_CXSMICON);
            let sm_cy = GetSystemMetrics(SM_CYSMICON);
            let big = LoadImageW(Some(hinst), RT_ICON_ID_1, IMAGE_ICON, cx, cy, LR_DEFAULTCOLOR | LR_SHARED)
                .map_or_else(|_| HICON::default(), |h| HICON(h.0));
            let small = LoadImageW(Some(hinst), RT_ICON_ID_1, IMAGE_ICON, sm_cx, sm_cy, LR_DEFAULTCOLOR | LR_SHARED)
                .map_or_else(|_| HICON::default(), |h| HICON(h.0));
            (big, small)
        }
    }

    /// Applies Win11 immersive dark mode title bar (attribute 20, fallback 19).
    ///
    /// # Safety
    /// `hwnd` must be a valid window handle owned by this thread.
    pub unsafe fn set_immersive_dark_mode(hwnd: HWND, dark: bool) {
        let dark_val: i32 = i32::from(dark);
        let ptr = (&dark_val as *const i32).cast::<c_void>();
        let size = std::mem::size_of::<i32>() as u32;
        // SAFETY: caller ensures `hwnd` is valid.
        unsafe {
            if DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, ptr, size).is_err() {
                const DWMWA_USE_IMMERSIVE_DARK_MODE_PRE_20H1: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(19);
                let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE_PRE_20H1, ptr, size);
            }
        }
    }

    /// Attempts to enable Windows 11 Mica (`DWMSBT_MAINWINDOW` = 2) with full-client frame extension.
    /// Returns `true` only if both `DwmSetWindowAttribute(38)` and `DwmExtendFrameIntoClientArea` succeed.
    ///
    /// # Safety
    /// `hwnd` must be a valid top-level window handle owned by this thread.
    pub unsafe fn enable_mica(hwnd: HWND) -> bool {
        let val = DWMSBT_MAINWINDOW_VAL;
        let ptr = (&val as *const i32).cast::<c_void>();
        let size = std::mem::size_of::<i32>() as u32;
        // SAFETY: valid DWM attribute call.
        let ok_attr = unsafe { DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE_ATTR, ptr, size).is_ok() };
        if !ok_attr {
            return false;
        }
        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        // SAFETY: valid top-level window handle.
        unsafe { DwmExtendFrameIntoClientArea(hwnd, &margins).is_ok() }
    }

    /// Applies Win11 Light/Dark UxTheme to native `COMBOBOX`, `LISTBOX`, and `EDIT` controls.
    ///
    /// # Safety
    /// `hwnd` must be a valid child window handle.
    pub unsafe fn apply_control_theme(hwnd: HWND, dark: bool, is_combo: bool) {
        let sub = if dark {
            if is_combo {
                w!("DarkMode_CFD")
            } else {
                w!("DarkMode_Explorer")
            }
        } else {
            w!("Explorer")
        };
        // SAFETY: valid HWND and static NUL-terminated theme name.
        unsafe {
            let _ = SetWindowTheme(hwnd, sub, PCWSTR::null());
        }
    }

    /// 32-bpp top-down premultiplied ARGB DIBSection backed by a memory DC.
    struct DibFrame {
        dc: HDC,
        bitmap: HBITMAP,
        old: HGDIOBJ,
        w: i32,
        h: i32,
    }

    impl DibFrame {
        fn new(w: i32, h: i32) -> Option<Self> {
            if w <= 0 || h <= 0 || w > MAX_FRAME_DIM || h > MAX_FRAME_DIM {
                return None;
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            // SAFETY: memory DC and 32-bpp DIBSection released cleanly in Drop.
            unsafe {
                let dc = CreateCompatibleDC(None);
                if dc.is_invalid() {
                    return None;
                }
                let mut bits: *mut c_void = std::ptr::null_mut();
                let Ok(bitmap) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
                    let _ = DeleteDC(dc);
                    return None;
                };
                let old = SelectObject(dc, bitmap.into());
                Some(Self { dc, bitmap, old, w, h })
            }
        }
    }

    impl Drop for DibFrame {
        fn drop(&mut self) {
            // SAFETY: handles created in `new`, released once.
            unsafe {
                SelectObject(self.dc, self.old);
                let _ = DeleteObject(self.bitmap.into());
                let _ = DeleteDC(self.dc);
            }
        }
    }

    #[derive(Clone)]
    pub struct TextFormats {
        pub dpi: u32,
        pub page_title: IDWriteTextFormat,
        pub section_hdr: IDWriteTextFormat,
        pub card_title: IDWriteTextFormat,
        pub card_sub: IDWriteTextFormat,
        pub body: IDWriteTextFormat,
        pub body_center: IDWriteTextFormat,
        pub body_right: IDWriteTextFormat,
        pub nav_label: IDWriteTextFormat,
        pub nav_label_bold: IDWriteTextFormat,
        pub nav_icon: IDWriteTextFormat,
    }

    fn font_exists(dw: &IDWriteFactory, family: PCWSTR) -> bool {
        // SAFETY: DirectWrite system font collection query.
        unsafe {
            let mut col: Option<IDWriteFontCollection> = None;
            if dw.GetSystemFontCollection(&mut col, false).is_err() {
                return false;
            }
            let Some(col) = col else { return false };
            let mut idx = 0u32;
            let mut exists = windows::core::BOOL(0);
            col.FindFamilyName(family, &mut idx, &mut exists).is_ok() && exists.as_bool()
        }
    }

    fn make_format(
        dw: &IDWriteFactory,
        family: PCWSTR,
        size_px: f32,
        semibold: bool,
        wrap: bool,
        align_center: bool,
        align_right: bool,
        vert_center: bool,
    ) -> Option<IDWriteTextFormat> {
        let weight = if semibold { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
        // SAFETY: DirectWrite text format construction with static family & locale.
        unsafe {
            let f = dw
                .CreateTextFormat(family, None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size_px.max(1.0), w!("zh-TW"))
                .ok()?;
            f.SetWordWrapping(if wrap { DWRITE_WORD_WRAPPING_WRAP } else { DWRITE_WORD_WRAPPING_NO_WRAP }).ok()?;
            let h_align = if align_center {
                DWRITE_TEXT_ALIGNMENT_CENTER
            } else if align_right {
                windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT_TRAILING
            } else {
                DWRITE_TEXT_ALIGNMENT_LEADING
            };
            f.SetTextAlignment(h_align).ok()?;
            f.SetParagraphAlignment(if vert_center { DWRITE_PARAGRAPH_ALIGNMENT_CENTER } else { DWRITE_PARAGRAPH_ALIGNMENT_NEAR }).ok()?;
            if !wrap {
                if let Ok(sign) = dw.CreateEllipsisTrimmingSign(&f) {
                    let _ = f.SetTrimming(&TRIM_CHAR, &sign);
                }
            }
            Some(f)
        }
    }

    fn build_formats(dw: &IDWriteFactory, dpi: u32, ui_fam: PCWSTR, disp_fam: PCWSTR, icon_fam: PCWSTR) -> Option<TextFormats> {
        let px = |dip: f32| -> f32 { dip * dpi as f32 / 96.0 };
        Some(TextFormats {
            dpi,
            page_title: make_format(dw, disp_fam, px(PAGE_TITLE_DIP as f32), true, false, false, false, true)?,
            section_hdr: make_format(dw, ui_fam, px(SECTION_HEADER_DIP as f32), true, false, false, false, true)?,
            card_title: make_format(dw, ui_fam, px(14.0), false, false, false, false, true)?,
            card_sub: make_format(dw, ui_fam, px(12.0), false, true, false, false, false)?,
            body: make_format(dw, ui_fam, px(13.0), false, false, false, false, true)?,
            body_center: make_format(dw, ui_fam, px(13.5), false, false, true, false, true)?,
            body_right: make_format(dw, ui_fam, px(14.0), false, false, false, true, true)?,
            nav_label: make_format(dw, ui_fam, px(NAV_TEXT_DIP as f32), false, false, false, false, true)?,
            nav_label_bold: make_format(dw, ui_fam, px(NAV_TEXT_DIP as f32), true, false, false, false, true)?,
            nav_icon: make_format(dw, icon_fam, px(NAV_ICON_SIZE_DIP as f32), false, false, true, false, true)?,
        })
    }

    struct D2dCtx {
        d2d: ID2D1Factory,
        dw: IDWriteFactory,
        rt: Option<ID2D1DCRenderTarget>,
        frame: Option<DibFrame>,
        formats: Option<TextFormats>,
        ui_fam: PCWSTR,
        disp_fam: PCWSTR,
        icon_fam: PCWSTR,
    }

    impl D2dCtx {
        fn new() -> Option<Self> {
            let opts = D2D1_FACTORY_OPTIONS { debugLevel: D2D1_DEBUG_LEVEL_NONE };
            // SAFETY: Direct2D & DirectWrite factory initialization.
            let (d2d, dw) = unsafe {
                let d2d = D2D1CreateFactory::<ID2D1Factory>(D2D1_FACTORY_TYPE_MULTI_THREADED, Some(&opts)).ok()?;
                let dw = DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED).ok()?;
                (d2d, dw)
            };
            let has_var_text = font_exists(&dw, w!("Segoe UI Variable Text"));
            let has_var_disp = font_exists(&dw, w!("Segoe UI Variable Display"));
            let has_fluent = font_exists(&dw, w!("Segoe Fluent Icons"));
            let ui_fam = if has_var_text { w!("Segoe UI Variable Text") } else { w!("Microsoft JhengHei UI") };
            let disp_fam = if has_var_disp { w!("Segoe UI Variable Display") } else { w!("Microsoft JhengHei UI") };
            let icon_fam = if has_fluent { w!("Segoe Fluent Icons") } else { w!("Segoe MDL2 Assets") };
            Some(Self { d2d, dw, rt: None, frame: None, formats: None, ui_fam, disp_fam, icon_fam })
        }

        fn ensure_ready(&mut self, w: i32, h: i32, dpi: u32) -> Option<(ID2D1DCRenderTarget, HDC, TextFormats)> {
            if self.rt.is_none() {
                let props = D2D1_RENDER_TARGET_PROPERTIES {
                    r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    usage: D2D1_RENDER_TARGET_USAGE_NONE,
                    minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
                };
                // SAFETY: live D2D factory.
                self.rt = unsafe { self.d2d.CreateDCRenderTarget(&props).ok() };
            }
            let rt = self.rt.as_ref()?.clone();
            let need_frame = self.frame.as_ref().is_none_or(|f| f.w < w || f.h < h || f.w > w.saturating_mul(2) || f.h > h.saturating_mul(2));
            if need_frame {
                self.frame = DibFrame::new(w, h);
            }
            let dc = self.frame.as_ref()?.dc;
            let need_fmt = self.formats.as_ref().is_none_or(|f| f.dpi != dpi);
            if need_fmt {
                self.formats = build_formats(&self.dw, dpi, self.ui_fam, self.disp_fam, self.icon_fam);
            }
            let fmts = self.formats.as_ref()?.clone();
            Some((rt, dc, fmts))
        }
    }

    thread_local! {
        static D2D: RefCell<Option<D2dCtx>> = const { RefCell::new(None) };
    }

    /// Releases cached Direct2D/DirectWrite resources and DIB frame on UI thread exit.
    pub fn shutdown_d2d() {
        D2D.with(|c| {
            *c.borrow_mut() = None;
        });
    }

    /// Executes `draw_fn` into a 32-bpp premultiplied DIBSection bound to an `ID2D1DCRenderTarget`,
    /// then blits it to `dest_dc` at `(dest_x, dest_y)`. Drops the `D2D` borrow before `BitBlt`, and
    /// recreates/retries once if `EndDraw` fails (e.g. `D2DERR_RECREATE_TARGET`).
    pub fn paint_d2d<F>(dest_dc: HDC, dest_x: i32, dest_y: i32, w: i32, h: i32, dpi: u32, clear_color: Option<u32>, mut draw_fn: F)
    where
        F: FnMut(&ID2D1DCRenderTarget, &ID2D1SolidColorBrush, &TextFormats),
    {
        if w <= 0 || h <= 0 {
            return;
        }
        for attempt in 0..2 {
            let prep = D2D.with(|cell| {
                let mut g = cell.borrow_mut();
                if g.is_none() {
                    *g = D2dCtx::new();
                }
                let ctx = g.as_mut()?;
                ctx.ensure_ready(w, h, dpi)
            });
            let Some((rt, mem_dc, fmts)) = prep else { return };

            // SAFETY: `rt` bound to live `mem_dc` sized `(w, h)`; zero `D2D` borrow held.
            let end_res = unsafe {
                let rc = RECT { left: 0, top: 0, right: w, bottom: h };
                if rt.BindDC(mem_dc, &rc).is_err() {
                    return;
                }
                rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                let Ok(brush) = rt.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None) else {
                    return;
                };
                rt.BeginDraw();
                let clr = match clear_color {
                    Some(rgb) => d2d_color(rgb, 1.0),
                    None => D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 },
                };
                rt.Clear(Some(&clr));
                draw_fn(&rt, &brush, &fmts);
                rt.EndDraw(None, None)
            };
            if end_res.is_err() {
                D2D.with(|c| {
                    if let Some(ctx) = c.borrow_mut().as_mut() {
                        ctx.rt = None;
                    }
                });
                if attempt == 0 {
                    continue;
                }
                return;
            }
            // SAFETY: `mem_dc` holds the freshly drawn `(w, h)` 32-bpp bitmap; `dest_dc` is valid during BeginPaint/WM_DRAWITEM.
            unsafe {
                let _ = BitBlt(dest_dc, dest_x, dest_y, w, h, Some(mem_dc), 0, 0, SRCCOPY);
            }
            return;
        }
    }

    pub fn draw_text_d2d(rt: &ID2D1DCRenderTarget, brush: &ID2D1SolidColorBrush, fmt: &IDWriteTextFormat, text: &str, l: f32, t: f32, r: f32, b: f32, rgb: u32) {
        let w: Vec<u16> = text.encode_utf16().collect();
        if w.is_empty() || r <= l || b <= t {
            return;
        }
        // SAFETY: valid D2D render target inside BeginDraw..EndDraw.
        unsafe {
            brush.SetColor(&d2d_color(rgb, 1.0));
            rt.DrawText(
                &w,
                fmt,
                &d2d_rect(l, t, r, b),
                brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    /// Paints a single owner-drawn navigation rail item (`40` DIP pitch, `36` DIP pill, `3x16` accent bar).
    pub fn draw_nav_item(
        dest_dc: HDC,
        rc: RECT,
        dpi: u32,
        dark: bool,
        mica_active: bool,
        selected: bool,
        hovered: bool,
        focused: bool,
        icon: &str,
        label: &str,
    ) {
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        let pal = palette(dark);
        let clear = (!mica_active).then_some(pal.window_fallback);
        paint_d2d(dest_dc, rc.left, rc.top, w, h, dpi, clear, |rt, brush, fmts| {
            let margin_x = scale(NAV_PILL_MARGIN_X_DIP, dpi) as f32;
            let pill_h = scale(NAV_PILL_HEIGHT_DIP, dpi) as f32;
            let pill_top = ((h as f32) - pill_h) * 0.5;
            let pill_rad = NAV_PILL_RADIUS_DIP * dpi as f32 / 96.0;
            let pill = d2d_round(margin_x, pill_top, (w as f32) - margin_x, pill_top + pill_h, pill_rad);

            if selected {
                // SAFETY: inside BeginDraw..EndDraw.
                unsafe {
                    brush.SetColor(&d2d_color(pal.nav_selected, 1.0));
                    rt.FillRoundedRectangle(&pill, brush);
                    let bar_w = scale(NAV_ACCENT_BAR_W_DIP, dpi) as f32;
                    let bar_h = scale(NAV_ACCENT_BAR_H_DIP, dpi) as f32;
                    let bar_top = ((h as f32) - bar_h) * 0.5;
                    let bar = d2d_round(margin_x, bar_top, margin_x + bar_w, bar_top + bar_h, bar_w * 0.5);
                    brush.SetColor(&d2d_color(pal.accent, 1.0));
                    rt.FillRoundedRectangle(&bar, brush);
                }
            } else if hovered {
                // SAFETY: inside BeginDraw..EndDraw.
                unsafe {
                    brush.SetColor(&d2d_color(pal.nav_hover, 1.0));
                    rt.FillRoundedRectangle(&pill, brush);
                }
            }

            if focused {
                // SAFETY: inside BeginDraw..EndDraw.
                unsafe {
                    brush.SetColor(&d2d_color(pal.text_primary, 0.6));
                    rt.DrawRoundedRectangle(&pill, brush, 1.0, None::<&ID2D1StrokeStyle>);
                }
            }

            let icon_x = margin_x + scale(NAV_ICON_PAD_LEFT_DIP, dpi) as f32;
            let icon_w = scale(NAV_ICON_SIZE_DIP + 4, dpi) as f32;
            let icon_color = if selected { pal.text_primary } else { pal.text_secondary };
            draw_text_d2d(rt, brush, &fmts.nav_icon, icon, icon_x, 0.0, icon_x + icon_w, h as f32, icon_color);

            let text_x = icon_x + icon_w + scale(NAV_ICON_GAP_DIP - 4, dpi) as f32;
            let text_right = (w as f32) - margin_x - scale(8, dpi) as f32;
            let fmt = if selected { &fmts.nav_label_bold } else { &fmts.nav_label };
            draw_text_d2d(rt, brush, fmt, label, text_x, 0.0, text_right, h as f32, pal.text_primary);
        });
    }

    /// Paints the scrollable content pane background, grouped rounded cards, dividers, and text runs.
    pub fn draw_pane(dest_dc: HDC, client_rc: RECT, dpi: u32, dark: bool, mica_active: bool, scroll_y: i32, layout: &PageLayout) {
        let w = client_rc.right - client_rc.left;
        let h = client_rc.bottom - client_rc.top;
        let pal = palette(dark);
        let clear = (!mica_active).then_some(pal.window_fallback);
        paint_d2d(dest_dc, 0, 0, w, h, dpi, clear, |rt, brush, fmts| {
            let rad = CARD_RADIUS_DIP * dpi as f32 / 96.0;
            let stroke = (dpi as f32 / 96.0).max(1.0);
            for c in &layout.cards {
                let l = scale(c.rect.x, dpi) as f32;
                let t = (scale(c.rect.y, dpi) - scroll_y) as f32;
                let r = scale(c.rect.right(), dpi) as f32;
                let b = (scale(c.rect.bottom(), dpi) - scroll_y) as f32;
                if b < 0.0 || t > h as f32 {
                    continue;
                }
                let rr = d2d_round(l + 0.5, t + 0.5, r - 0.5, b - 0.5, rad);
                // SAFETY: inside BeginDraw..EndDraw.
                unsafe {
                    brush.SetColor(&d2d_color(pal.card_bg, 1.0));
                    rt.FillRoundedRectangle(&rr, brush);
                    brush.SetColor(&d2d_color(pal.card_border, 1.0));
                    rt.DrawRoundedRectangle(&rr, brush, stroke, None::<&ID2D1StrokeStyle>);
                    if let Some(div_dip) = c.divider_y {
                        let dy = (scale(div_dip, dpi) - scroll_y) as f32 + 0.5;
                        rt.DrawLine(d2d_pt(l + 1.0, dy), d2d_pt(r - 1.0, dy), brush, stroke, None::<&ID2D1StrokeStyle>);
                    }
                }
            }
            for tr in &layout.texts {
                let l = scale(tr.rect.x, dpi) as f32;
                let t = (scale(tr.rect.y, dpi) - scroll_y) as f32;
                let r = scale(tr.rect.right(), dpi) as f32;
                let b = (scale(tr.rect.bottom(), dpi) - scroll_y) as f32;
                if b < 0.0 || t > h as f32 {
                    continue;
                }
                let (fmt, color) = match tr.role {
                    TextRole::PageTitle => (&fmts.page_title, pal.text_primary),
                    TextRole::SectionHeader => (&fmts.section_hdr, pal.text_primary),
                    TextRole::CardTitle => (&fmts.card_title, pal.text_primary),
                    TextRole::CardSubtitle => (&fmts.card_sub, pal.text_secondary),
                    TextRole::SubgroupHeader => (&fmts.section_hdr, pal.text_secondary),
                    TextRole::Body => (&fmts.body, pal.text_primary),
                };
                draw_text_d2d(rt, brush, fmt, &tr.text, l, t, r, b, color);
            }
        });
    }

    /// Paints a subclassed Win11 ToggleSwitch (`BS_AUTOCHECKBOX`): `"開啟"/"關閉"` + `40x20` capsule + `12` DIP thumb.
    pub fn draw_toggle_switch(dest_dc: HDC, rc: RECT, dpi: u32, dark: bool, checked: bool, enabled: bool, hovered: bool, pressed: bool, focused: bool) {
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        let pal = palette(dark);
        paint_d2d(dest_dc, 0, 0, w, h, dpi, Some(pal.card_bg), |rt, brush, fmts| {
            let cap_w = scale(TOGGLE_W_DIP, dpi) as f32;
            let cap_h = scale(TOGGLE_H_DIP, dpi) as f32;
            let cap_l = (w as f32) - cap_w - 1.0;
            let cap_t = ((h as f32) - cap_h) * 0.5;
            let cap_rad = TOGGLE_RADIUS_DIP * dpi as f32 / 96.0;
            let cap_rr = d2d_round(cap_l, cap_t, cap_l + cap_w, cap_t + cap_h, cap_rad);
            let stroke = (dpi as f32 / 96.0).max(1.0);

            let label = if checked { "開啟" } else { "關閉" };
            let text_color = if enabled { pal.text_primary } else { pal.text_disabled };
            draw_text_d2d(rt, brush, &fmts.body_right, label, 0.0, 0.0, (cap_l - scale(10, dpi) as f32).max(1.0), h as f32, text_color);

            // SAFETY: inside BeginDraw..EndDraw.
            unsafe {
                if checked {
                    let fill = if !enabled {
                        pal.text_disabled
                    } else if pressed {
                        pal.accent_pressed
                    } else if hovered {
                        pal.accent_hover
                    } else {
                        pal.accent
                    };
                    brush.SetColor(&d2d_color(fill, 1.0));
                    rt.FillRoundedRectangle(&cap_rr, brush);
                } else {
                    if hovered || pressed {
                        brush.SetColor(&d2d_color(pal.toggle_bg_off_hover, 1.0));
                        rt.FillRoundedRectangle(&cap_rr, brush);
                    }
                    let border = if enabled { pal.toggle_border_off } else { pal.text_disabled };
                    brush.SetColor(&d2d_color(border, 1.0));
                    rt.DrawRoundedRectangle(&d2d_round(cap_l + 0.5, cap_t + 0.5, cap_l + cap_w - 0.5, cap_t + cap_h - 0.5, cap_rad), brush, stroke, None::<&ID2D1StrokeStyle>);
                }

                let thumb_d = scale(TOGGLE_THUMB_DIP, dpi) as f32;
                let inset = (cap_h - thumb_d) * 0.5;
                let thumb_cx = if checked { cap_l + cap_w - inset - thumb_d * 0.5 } else { cap_l + inset + thumb_d * 0.5 };
                let thumb_cy = cap_t + cap_h * 0.5;
                let thumb_r = if hovered && enabled { thumb_d * 0.54 } else { thumb_d * 0.5 };
                let thumb_color = if !enabled {
                    if checked { pal.card_bg } else { pal.text_disabled }
                } else if checked {
                    pal.on_accent
                } else {
                    pal.toggle_thumb_off
                };
                brush.SetColor(&d2d_color(thumb_color, 1.0));
                rt.FillEllipse(&D2D1_ELLIPSE { point: d2d_pt(thumb_cx, thumb_cy), radiusX: thumb_r, radiusY: thumb_r }, brush);

                if focused {
                    brush.SetColor(&d2d_color(pal.text_primary, 0.65));
                    rt.DrawRoundedRectangle(&d2d_round(0.5, 0.5, (w as f32) - 0.5, (h as f32) - 0.5, 3.0), brush, stroke, None::<&ID2D1StrokeStyle>);
                }
            }
        });
    }

    /// Paints a compact modern Win11 checkbox (`BS_AUTOCHECKBOX`) inside a grouped card.
    pub fn draw_checkbox(dest_dc: HDC, rc: RECT, dpi: u32, dark: bool, label: &str, checked: bool, enabled: bool, hovered: bool, pressed: bool, focused: bool) {
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        let pal = palette(dark);
        let display_label = label.replace("&&", "&");
        paint_d2d(dest_dc, 0, 0, w, h, dpi, Some(pal.card_bg), |rt, brush, fmts| {
            let box_s = scale(CHECKBOX_BOX_DIP, dpi) as f32;
            let box_l = 1.0;
            let box_t = ((h as f32) - box_s) * 0.5;
            let rad = CHECKBOX_RADIUS_DIP * dpi as f32 / 96.0;
            let stroke = (dpi as f32 / 96.0).max(1.0);
            let box_rr = d2d_round(box_l, box_t, box_l + box_s, box_t + box_s, rad);

            // SAFETY: inside BeginDraw..EndDraw.
            unsafe {
                if checked {
                    let fill = if !enabled {
                        pal.text_disabled
                    } else if pressed {
                        pal.accent_pressed
                    } else if hovered {
                        pal.accent_hover
                    } else {
                        pal.accent
                    };
                    brush.SetColor(&d2d_color(fill, 1.0));
                    rt.FillRoundedRectangle(&box_rr, brush);

                    let check_col = if enabled { pal.on_accent } else { pal.card_bg };
                    brush.SetColor(&d2d_color(check_col, 1.0));
                    let p1 = d2d_pt(box_l + box_s * 0.24, box_t + box_s * 0.52);
                    let p2 = d2d_pt(box_l + box_s * 0.43, box_t + box_s * 0.72);
                    let p3 = d2d_pt(box_l + box_s * 0.78, box_t + box_s * 0.30);
                    let ck_stroke = (1.6 * dpi as f32 / 96.0).max(1.4);
                    rt.DrawLine(p1, p2, brush, ck_stroke, None::<&ID2D1StrokeStyle>);
                    rt.DrawLine(p2, p3, brush, ck_stroke, None::<&ID2D1StrokeStyle>);
                } else {
                    if hovered || pressed {
                        brush.SetColor(&d2d_color(pal.toggle_bg_off_hover, 1.0));
                        rt.FillRoundedRectangle(&box_rr, brush);
                    }
                    let border = if enabled { pal.toggle_border_off } else { pal.text_disabled };
                    brush.SetColor(&d2d_color(border, 1.0));
                    rt.DrawRoundedRectangle(&d2d_round(box_l + 0.5, box_t + 0.5, box_l + box_s - 0.5, box_t + box_s - 0.5, rad), brush, stroke, None::<&ID2D1StrokeStyle>);
                }

                if focused {
                    brush.SetColor(&d2d_color(pal.text_primary, 0.65));
                    rt.DrawRoundedRectangle(&d2d_round(0.5, 0.5, (w as f32) - 0.5, (h as f32) - 0.5, 3.0), brush, stroke, None::<&ID2D1StrokeStyle>);
                }
            }

            let text_l = box_l + box_s + scale(8, dpi) as f32;
            let text_col = if enabled { pal.text_primary } else { pal.text_disabled };
            draw_text_d2d(rt, brush, &fmts.body, &display_label, text_l, 0.0, w as f32, h as f32, text_col);
        });
    }

    /// Paints a subclassed Win11 rounded push button (`BS_PUSHBUTTON`).
    pub fn draw_push_button(dest_dc: HDC, rc: RECT, dpi: u32, dark: bool, label: &str, primary: bool, enabled: bool, hovered: bool, pressed: bool, focused: bool) {
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        let pal = palette(dark);
        paint_d2d(dest_dc, 0, 0, w, h, dpi, Some(pal.card_bg), |rt, brush, fmts| {
            let rad = BTN_RADIUS_DIP * dpi as f32 / 96.0;
            let stroke = (dpi as f32 / 96.0).max(1.0);
            let rr = d2d_round(0.5, 0.5, (w as f32) - 0.5, (h as f32) - 0.5, rad);
            let (bg, border, text_col) = if !enabled {
                (pal.btn_bg, pal.card_border, pal.text_disabled)
            } else if primary {
                let b = if pressed {
                    pal.accent_pressed
                } else if hovered {
                    pal.accent_hover
                } else {
                    pal.accent
                };
                (b, b, pal.on_accent)
            } else {
                let b = if pressed {
                    pal.btn_bg_pressed
                } else if hovered {
                    pal.btn_bg_hover
                } else {
                    pal.btn_bg
                };
                (b, pal.btn_border, pal.text_primary)
            };

            // SAFETY: inside BeginDraw..EndDraw.
            unsafe {
                brush.SetColor(&d2d_color(bg, 1.0));
                rt.FillRoundedRectangle(&rr, brush);
                brush.SetColor(&d2d_color(border, 1.0));
                rt.DrawRoundedRectangle(&rr, brush, stroke, None::<&ID2D1StrokeStyle>);
                if focused {
                    brush.SetColor(&d2d_color(pal.text_primary, 0.65));
                    rt.DrawRoundedRectangle(&d2d_round(2.0, 2.0, (w as f32) - 2.0, (h as f32) - 2.0, (rad - 1.0).max(1.0)), brush, stroke, None::<&ID2D1StrokeStyle>);
                }
            }
            draw_text_d2d(rt, brush, &fmts.body_center, label, 4.0, 0.0, (w as f32) - 4.0, h as f32, text_col);
        });
    }

    /// Paints a subclassed dynamic `STATIC` label cleanly on the card surface.
    pub fn draw_dynamic_label(dest_dc: HDC, rc: RECT, dpi: u32, dark: bool, label: &str, primary_text: bool) {
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        let pal = palette(dark);
        let col = if primary_text { pal.text_primary } else { pal.text_secondary };
        paint_d2d(dest_dc, 0, 0, w, h, dpi, Some(pal.card_bg), |rt, brush, fmts| {
            let fmt = if primary_text { &fmts.card_title } else { &fmts.card_sub };
            draw_text_d2d(rt, brush, fmt, label, 0.0, 0.0, w as f32, h as f32, col);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn dpi_scaling_and_palette_contrast_are_valid() {
        assert_eq!(scale(220, 96), 220);
        assert_eq!(scale(220, 144), 330);
        assert_eq!(scale(220, 192), 440);
        assert_eq!(scale(68, 120), 85);
        assert_eq!(px_to_dip(330, 144), 220);

        assert_ne!(LIGHT_PALETTE.window_fallback, DARK_PALETTE.window_fallback);
        assert_ne!(LIGHT_PALETTE.card_bg, DARK_PALETTE.card_bg);
        assert_ne!(LIGHT_PALETTE.text_primary, DARK_PALETTE.text_primary);
        assert_eq!(LIGHT_PALETTE.accent, 0x005FB8);
        assert_eq!(DARK_PALETTE.accent, 0x60CDFF);
        assert_eq!(palette(false), &LIGHT_PALETTE);
        assert_eq!(palette(true), &DARK_PALETTE);
    }

    #[test]
    fn all_six_pages_produce_expected_control_ids_without_overlaps_across_widths() {
        let sample_models = vec![ModelRow {
            code: "small".to_owned(),
            role: "rerank".to_owned(),
            file: "model.bin".to_owned(),
            sha256: "0123456789abcdef".to_owned(),
        }];

        let expected_ids: [Vec<usize>; 6] = [
            // Page 0: General
            {
                let mut v = vec![
                    ID_KEY_SCHEME,
                    ID_LAYOUT,
                    ID_PUNCT_LAYOUT,
                    ID_HALF_PUNCT,
                    ID_HALF_PUNCT_RESET,
                    ID_HALF_PUNCT_ETEN_NOTE,
                    ID_PROFILE_MODE,
                    ID_APP_PROFILES_INPUT,
                    ID_APP_PROFILES_ADD_MODE,
                    ID_APP_PROFILES_ADD,
                    ID_APP_PROFILES_REFRESH,
                    ID_APP_PROFILES_HINT,
                    ID_APP_PROFILES_LIST,
                    ID_APP_PROFILES_TOGGLE,
                    ID_APP_PROFILES_REMOVE,
                ];
                for i in 0..HALF_PUNCT_ITEMS.len() {
                    v.push(ID_HALF_PUNCT_BIT_BASE + i);
                }
                v
            },
            // Page 1: Selection
            {
                let mut v = vec![
                    ID_PREDICTION,
                    ID_BROWSER_FIRST,
                    ID_ABBREVIATION,
                    ID_ABBREVIATION_TRY,
                    ID_ENGLISH,
                    ID_ENGLISH_REV_GUARD,
                    ID_ENGLISH_KEY_ORDER,
                    ID_ENGLISH_OVERWRITE,
                    ID_SHIFT_TOGGLE,
                    ID_SHIFT_SIDE,
                    ID_CJK_SPACING,
                    ID_DEMOTE_SENSITIVE,
                    ID_RERANK,
                    ID_RERANK_LEVEL,
                    ID_PACK_ACG,
                    ID_PACK_ACG_DATE,
                    ID_PACK_QUOTES,
                    ID_PACK_IT,
                    ID_PACK_MEME,
                    ID_PACK_BEAUTY,
                    ID_TONE3_SANDHI,
                ];
                for i in 0..6 {
                    v.push(ID_FUZZY_BASE + i);
                }
                v
            },
            // Page 2: Appearance
            vec![ID_CAND_VERTICAL],
            // Page 3: Memory
            vec![ID_MEMORY_STATUS, ID_MEMORY_CLEAR],
            // Page 4: Diagnostics
            vec![ID_DIAG_LOG, ID_DIAG_COPY],
            // Page 5: About
            vec![ID_ABOUT_WEBSITE, ID_ABOUT_AUTO_CHECK, ID_ABOUT_NOTIFY, ID_ABOUT_UPDATE_STATUS, ID_ABOUT_CHECK_NOW, ID_ABOUT_DOWNLOAD],
        ];

        for width in [456, 460, 500, 680, 1100] {
            for page in 0..PAGES.len() {
                let layout = build_page_layout(&PageLayoutInput {
                    page,
                    pane_w_dip: width,
                    acg_data_date: Some("2026-10-22"),
                    models: &sample_models,
                    product_name: "善解輸入法",
                    version_str: "0.9.0",
                });

                assert_eq!(layout.card_x, CONTENT_PAD_X_DIP);
                assert!(layout.card_w <= CONTENT_MAX_W_DIP);
                assert!(layout.content_h_dip > 100);

                // Every expected control ID is present once.
                let actual: Vec<usize> = layout.controls.iter().map(|c| c.id).collect();
                let unique: BTreeSet<usize> = actual.iter().copied().collect();
                assert_eq!(actual.len(), unique.len(), "page {page} width {width} must have no duplicate control IDs");
                for &id in &expected_ids[page] {
                    assert!(unique.contains(&id), "page {page} width {width} missing control ID {id}");
                }

                // Every control sits inside the horizontal card span and within content_h_dip.
                for c in &layout.controls {
                    assert!(c.rect.x >= layout.card_x + CARD_PAD_X_DIP, "ctrl {} x={} out of card left", c.id, c.rect.x);
                    assert!(
                        c.rect.right() <= layout.card_x + layout.card_w - CARD_PAD_X_DIP,
                        "ctrl {} right={} exceeds card right {}",
                        c.id,
                        c.rect.right(),
                        layout.card_x + layout.card_w - CARD_PAD_X_DIP
                    );
                    assert!(c.rect.bottom() <= layout.content_h_dip, "ctrl {} bottom exceeds content_h", c.id);
                }

                // No two controls overlap.
                for i in 0..layout.controls.len() {
                    for j in (i + 1)..layout.controls.len() {
                        let a = layout.controls[i].rect;
                        let b = layout.controls[j].rect;
                        let overlap_x = a.x < b.right() && b.x < a.right();
                        let overlap_y = a.y < b.bottom() && b.y < a.bottom();
                        assert!(
                            !(overlap_x && overlap_y),
                            "page {page} width {width} controls {} ({a:?}) and {} ({b:?}) overlap",
                            layout.controls[i].id,
                            layout.controls[j].id
                        );
                    }
                }

                // No two cards overlap and all lie within content_h_dip.
                for i in 0..layout.cards.len() {
                    let ca = layout.cards[i].rect;
                    assert!(ca.bottom() <= layout.content_h_dip);
                    if i + 1 < layout.cards.len() {
                        let cb = layout.cards[i + 1].rect;
                        assert!(cb.y >= ca.bottom() + CARD_GAP_DIP, "cards {i} and {} gap < CARD_GAP_DIP", i + 1);
                    }
                }
            }
        }

        // Verify ID_PACK_ACG_DATE is omitted when acg_data_date is None.
        let no_acg = build_page_layout(&PageLayoutInput {
            page: 1,
            pane_w_dip: 680,
            acg_data_date: None,
            models: &[],
            product_name: "善解輸入法",
            version_str: "0.9.0",
        });
        assert!(no_acg.controls.iter().all(|c| c.id != ID_PACK_ACG_DATE));
    }
}
