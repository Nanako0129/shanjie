//! Shared HKCU settings schema for the Windows host and settings app (WIN-W1 §1.1).
//!
//! Pure Rust, no platform code, so every clamping and sanitization rule is tested on every platform.
//! Every numeric value under `HKCU\<IDS.settings_key>` is a `REG_DWORD`; missing, wrong-type or
//! out-of-range values fall back safely to their defaults and never crash the resident host.
//!
//! R2: `Settings` holds per-app profile names (`app_profiles`), so it intentionally does not derive `Debug`.

use crate::ClientConfig;
use std::collections::BTreeMap;

// ---- Registry value names (single source of truth for host and settings UI) ----

// General page
pub const VAL_KEY_SCHEME: &str = "KeyScheme";
pub const VAL_LAYOUT: &str = "Layout";
pub const VAL_PUNCT_LAYOUT: &str = "PunctLayout";
pub const VAL_HALF_PUNCT: &str = "HalfPunct";
pub const VAL_HALF_PUNCT_MASK: &str = "HalfPunctMask";
pub const VAL_PROFILE_MODE: &str = "ProfileMode";
pub const SUBKEY_APP_PROFILES: &str = "AppProfiles";

// Candidates page
pub const VAL_PREDICTION: &str = "Prediction";
pub const VAL_BROWSER_FIRST_SYLLABLE: &str = "BrowserFirstSyllable";
pub const VAL_ABBREVIATION: &str = "Abbreviation";
pub const VAL_ENGLISH: &str = "English";
pub const VAL_ENGLISH_REVERSAL_GUARD: &str = "EnglishReversalGuard";
pub const VAL_ENGLISH_KEY_ORDER: &str = "EnglishKeyOrder";
pub const VAL_ENGLISH_OVERWRITE: &str = "EnglishOverwrite";
pub const VAL_SHIFT_TOGGLE: &str = "ShiftToggle";
pub const VAL_SHIFT_SIDE: &str = "ShiftSide";
pub const VAL_CJK_SPACING: &str = "CjkSpacing";
pub const VAL_DEMOTE_SENSITIVE: &str = "DemoteSensitive";
pub const VAL_RERANK: &str = "Rerank";
pub const VAL_RERANK_LEVEL: &str = "RerankLevel";

// Word packs (Candidates page)
pub const VAL_PACK_ACG: &str = "PackAcg";
pub const VAL_PACK_QUOTES: &str = "PackQuotes";
pub const VAL_PACK_IT: &str = "PackIt";
pub const VAL_PACK_MEME: &str = "PackMeme";
pub const VAL_PACK_BEAUTY: &str = "PackBeauty";

// Fuzzy input (Candidates page)
pub const VAL_FUZZY_FLAGS: &str = "FuzzyFlags";
pub const VAL_TONE3_SANDHI: &str = "Tone3Sandhi";

// Appearance page
pub const VAL_CANDIDATE_VERTICAL: &str = "CandidateVertical";

// Diagnostics page
pub const VAL_DIAG_LOG: &str = "DiagLog";

// Update subkey (reserved for W9; NEVER stores any URL)
pub const SUBKEY_UPDATE: &str = "Update";
pub const VAL_UPDATE_AUTO_CHECK: &str = "UpdateAutoCheck";
pub const VAL_UPDATE_NOTIFY: &str = "UpdateNotify";
pub const VAL_UPDATE_LAST_CHECK: &str = "UpdateLastCheck";
pub const VAL_UPDATE_STATUS: &str = "UpdateStatus";
pub const VAL_UPDATE_AVAILABLE_VERSION: &str = "UpdateAvailableVersion";
pub const VAL_UPDATE_CHECKED_BY_VERSION: &str = "UpdateCheckedByVersion";

// ---- Constants & bitmasks ----

/// Default 14-key half-width punctuation mask (`SHANJIE_HALF_PUNCT_DEFAULT_MASK` in `shanjie.h`).
pub const HALF_PUNCT_DEFAULT_MASK: u32 = 0x0060_99FF;
/// All 27 non-Zhuyin symbol keys (`SHANJIE_HALF_PUNCT_ALL_MASK` in `shanjie.h`).
pub const HALF_PUNCT_ALL_MASK: u32 = 0x07FF_FFFF;
/// 6-bit fuzzy flags mask (`0..=63`).
pub const FUZZY_ALL_MASK: u32 = 0x3F;

pub const PACK_ACG: u32 = 1;
pub const PACK_QUOTES: u32 = 2;
pub const PACK_IT: u32 = 4;
pub const PACK_MEME: u32 = 8;
pub const PACK_BEAUTY: u32 = 16;
/// Packs shipped in the W1 MSI (`SHANJIE_PACK_ACG | SHANJIE_PACK_IT`). W6 expands this to `0x1F`.
pub const W1_PACKS_MASK: u32 = PACK_ACG | PACK_IT;

/// Maximum number of `AppProfiles` entries loaded from HKCU.
pub const APP_PROFILES_MAX: usize = 256;
/// Maximum ASCII length of an `AppProfiles` executable basename.
pub const APP_PROFILE_NAME_MAX: usize = 128;

/// All 27 half-width punctuation bits with their labels, matching macOS `HalfPunctCatalog`.
pub const HALF_PUNCT_ITEMS: [(u8, &str); 27] = [
    // 程式與指令
    (21, "`（·）"),
    (0, "~（Shift+` ～）"),
    (1, "!（Shift+1 ！）"),
    (2, "@（Shift+2）"),
    (3, "#（Shift+3）"),
    (4, "$（Shift+4）"),
    (5, "%（Shift+5）"),
    (6, "^（Shift+6）"),
    (7, "&（Shift+7）"),
    (8, "*（Shift+8）"),
    (11, "_（Shift+-）"),
    (12, "+（Shift+= ＋）"),
    (22, "=（＝）"),
    (15, "|（Shift+\\ ｜）"),
    // 括號與引號
    (9, "(（Shift+9 （）"),
    (10, ")（Shift+0 ））"),
    (23, "[（「）"),
    (24, "]（」）"),
    (13, "{（Shift+[ 『）"),
    (14, "}（Shift+] 』）"),
    (26, "'（‘／、）"),
    (17, "\"（Shift+' “／；）"),
    (25, "\\（、／＼）"),
    // 中文句讀鍵位
    (18, "<（Shift+, ，）"),
    (19, ">（Shift+. 。）"),
    (20, "?（Shift+/ ？）"),
    (16, ":（Shift+; ：）"),
];

/// Validated, clamped settings read from `HKCU\<IDS.settings_key>`.
#[derive(Clone, PartialEq, Eq)]
pub struct Settings {
    // General
    /// 0 Mac / 1 Microsoft Zhuyin (default 1).
    pub key_scheme: u8,
    /// 0 Standard / 1 ETen (default 0; W1 stored-only in engine).
    pub layout: u8,
    /// 0 Apple / 1 McBopomofo (default 0; W1 stored-only in engine).
    pub punct_layout: u8,
    /// Half-width punctuation toggle (default false; W1 stored-only in engine).
    pub half_punct: bool,
    /// 27-bit half-width punctuation mask (default `HALF_PUNCT_DEFAULT_MASK`).
    pub half_punct_mask: u32,
    /// 0 auto / 1 chat / 2 formal (default 0; W1 stored-only in engine).
    pub profile_mode: u8,
    /// Per-app profile overrides (`lowercase exe basename` -> `0` chat / `1` formal), capped at 256 entries.
    pub app_profiles: BTreeMap<String, u8>,

    // Candidates
    pub prediction: bool,
    pub browser_first_syllable: bool,
    pub abbreviation: bool,
    pub english: bool,
    pub english_reversal_guard: bool,
    pub english_key_order: bool,
    pub english_overwrite: bool,
    pub shift_toggle: bool,
    /// 0 both / 1 right / 2 left (default 0).
    pub shift_side: u8,
    pub cjk_spacing: bool,
    pub demote_sensitive: bool,
    pub rerank: bool,
    /// 0 conservative / 1 standard / 2 aggressive (default 1).
    pub rerank_level: u8,

    // Word packs
    pub pack_acg: bool,
    pub pack_quotes: bool,
    pub pack_it: bool,
    pub pack_meme: bool,
    pub pack_beauty: bool,

    // Fuzzy input
    /// 6-bit mask `0..=63` (default 0).
    pub fuzzy_flags: u32,
    pub tone3_sandhi: bool,

    // Appearance
    /// 0 horizontal / 1 vertical (Windows default true).
    pub candidate_vertical: bool,

    // Diagnostics
    pub diag_log: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            key_scheme: 1,
            layout: 0,
            punct_layout: 0,
            half_punct: false,
            half_punct_mask: HALF_PUNCT_DEFAULT_MASK,
            profile_mode: 0,
            app_profiles: BTreeMap::new(),
            prediction: true,
            browser_first_syllable: false,
            abbreviation: false,
            english: true,
            english_reversal_guard: true,
            english_key_order: true,
            english_overwrite: false,
            shift_toggle: false,
            shift_side: 0,
            cjk_spacing: false,
            demote_sensitive: true,
            rerank: true,
            rerank_level: 1,
            pack_acg: true,
            pack_quotes: false,
            pack_it: true,
            pack_meme: true,
            pack_beauty: true,
            fuzzy_flags: 0,
            tone3_sandhi: true,
            candidate_vertical: true,
            diag_log: true,
        }
    }
}

pub fn clamp_bool(v: Option<u32>, default: bool) -> bool {
    match v {
        Some(0) => false,
        Some(1) => true,
        _ => default,
    }
}

pub fn clamp_enum(v: Option<u32>, max: u8, default: u8) -> u8 {
    match v {
        Some(x) if x <= u32::from(max) => x as u8,
        _ => default,
    }
}

pub fn clamp_half_punct_mask(v: Option<u32>) -> u32 {
    match v {
        Some(x) => x & HALF_PUNCT_ALL_MASK,
        None => HALF_PUNCT_DEFAULT_MASK,
    }
}

pub fn clamp_fuzzy_flags(v: Option<u32>) -> u32 {
    match v {
        Some(x) if x <= FUZZY_ALL_MASK => x,
        _ => 0,
    }
}

/// Validates and lowercases an `AppProfiles` exe basename: non-empty, ASCII `[A-Za-z0-9._-]`,
/// at most `APP_PROFILE_NAME_MAX` (128) bytes, and not `.` or `..`.
pub fn sanitize_app_profile_name(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > APP_PROFILE_NAME_MAX || raw == "." || raw == ".." {
        return None;
    }
    if !raw.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')) {
        return None;
    }
    Some(raw.to_ascii_lowercase())
}

impl Settings {
    /// Parses and clamps all settings from a key-value lookup (missing / wrong-type values are `None`)
    /// and an iterator of raw `(value_name, dword)` pairs from `AppProfiles`.
    pub fn from_lookup<I>(get: impl Fn(&str) -> Option<u32>, raw_profiles: I) -> Self
    where
        I: IntoIterator<Item = (String, u32)>,
    {
        let def = Self::default();
        let mut app_profiles = BTreeMap::new();
        for (name, val) in raw_profiles {
            if val > 1 {
                continue;
            }
            let Some(clean) = sanitize_app_profile_name(&name) else { continue };
            if !app_profiles.contains_key(&clean) && app_profiles.len() >= APP_PROFILES_MAX {
                continue;
            }
            app_profiles.insert(clean, val as u8);
        }
        Self {
            key_scheme: clamp_enum(get(VAL_KEY_SCHEME), 1, def.key_scheme),
            layout: clamp_enum(get(VAL_LAYOUT), 1, def.layout),
            punct_layout: clamp_enum(get(VAL_PUNCT_LAYOUT), 1, def.punct_layout),
            half_punct: clamp_bool(get(VAL_HALF_PUNCT), def.half_punct),
            half_punct_mask: clamp_half_punct_mask(get(VAL_HALF_PUNCT_MASK)),
            profile_mode: clamp_enum(get(VAL_PROFILE_MODE), 2, def.profile_mode),
            app_profiles,
            prediction: clamp_bool(get(VAL_PREDICTION), def.prediction),
            browser_first_syllable: clamp_bool(get(VAL_BROWSER_FIRST_SYLLABLE), def.browser_first_syllable),
            abbreviation: clamp_bool(get(VAL_ABBREVIATION), def.abbreviation),
            english: clamp_bool(get(VAL_ENGLISH), def.english),
            english_reversal_guard: clamp_bool(get(VAL_ENGLISH_REVERSAL_GUARD), def.english_reversal_guard),
            english_key_order: clamp_bool(get(VAL_ENGLISH_KEY_ORDER), def.english_key_order),
            english_overwrite: clamp_bool(get(VAL_ENGLISH_OVERWRITE), def.english_overwrite),
            shift_toggle: clamp_bool(get(VAL_SHIFT_TOGGLE), def.shift_toggle),
            shift_side: clamp_enum(get(VAL_SHIFT_SIDE), 2, def.shift_side),
            cjk_spacing: clamp_bool(get(VAL_CJK_SPACING), def.cjk_spacing),
            demote_sensitive: clamp_bool(get(VAL_DEMOTE_SENSITIVE), def.demote_sensitive),
            rerank: clamp_bool(get(VAL_RERANK), def.rerank),
            rerank_level: clamp_enum(get(VAL_RERANK_LEVEL), 2, def.rerank_level),
            pack_acg: clamp_bool(get(VAL_PACK_ACG), def.pack_acg),
            pack_quotes: clamp_bool(get(VAL_PACK_QUOTES), def.pack_quotes),
            pack_it: clamp_bool(get(VAL_PACK_IT), def.pack_it),
            pack_meme: clamp_bool(get(VAL_PACK_MEME), def.pack_meme),
            pack_beauty: clamp_bool(get(VAL_PACK_BEAUTY), def.pack_beauty),
            fuzzy_flags: clamp_fuzzy_flags(get(VAL_FUZZY_FLAGS)),
            tone3_sandhi: clamp_bool(get(VAL_TONE3_SANDHI), def.tone3_sandhi),
            candidate_vertical: clamp_bool(get(VAL_CANDIDATE_VERTICAL), def.candidate_vertical),
            diag_log: clamp_bool(get(VAL_DIAG_LOG), def.diag_log),
        }
    }

    /// Full 5-bit pack mask (`SHANJIE_PACK_*`).
    pub fn packs_mask(&self) -> u32 {
        (u32::from(self.pack_acg) * PACK_ACG)
            | (u32::from(self.pack_quotes) * PACK_QUOTES)
            | (u32::from(self.pack_it) * PACK_IT)
            | (u32::from(self.pack_meme) * PACK_MEME)
            | (u32::from(self.pack_beauty) * PACK_BEAUTY)
    }

    /// W1-active pack mask: restricted to the packs currently shipped in the MSI (`ACG | IT = 0x5`).
    pub fn w1_packs_mask(&self) -> u32 {
        self.packs_mask() & W1_PACKS_MASK
    }

    /// Effective 27-bit half-width punctuation mask (`0` when `half_punct` is off).
    pub fn effective_half_punct_mask(&self) -> u32 {
        if self.half_punct {
            self.half_punct_mask & HALF_PUNCT_ALL_MASK
        } else {
            0
        }
    }

    /// Projects settings into the fixed-width, zero-string wire `ClientConfig`.
    pub fn to_client_config(&self, config_gen: u64, rerank_levels_mask: u8, learning_status_flags: u8) -> ClientConfig {
        ClientConfig {
            config_gen,
            key_scheme: self.key_scheme.min(1),
            layout: self.layout.min(1),
            punct_layout: self.punct_layout.min(1),
            half_punct_mask: self.effective_half_punct_mask(),
            english: self.english,
            shift_toggle: self.shift_toggle,
            shift_side: self.shift_side.min(2),
            cjk_spacing: self.cjk_spacing,
            prediction: self.prediction,
            browser_first_syllable: self.browser_first_syllable,
            abbreviation: self.abbreviation,
            candidate_vertical: self.candidate_vertical,
            profile_mode: self.profile_mode.min(2),
            diag_log: self.diag_log,
            rerank_levels_mask: rerank_levels_mask & 0x07,
            learning_status_flags: learning_status_flags & 0x03,
            demote_sensitive: self.demote_sensitive,
            rerank: self.rerank,
            loaded_packs_mask: 0,
            app_chat_state: crate::APP_CHAT_HIDDEN,
            update_avail: (0, 0, 0),
        }
    }

    /// Whether any field carried by `ClientConfig` changed.
    pub fn affects_client_config(&self, other: &Self) -> bool {
        self.to_client_config(0, 0, 0) != other.to_client_config(0, 0, 0)
    }

    /// Whether any W1-active in-place engine setter changed (`KeyScheme`, `DemoteSensitive`, `Rerank`, `RerankLevel`).
    pub fn affects_w1_engine_setter(&self, other: &Self) -> bool {
        self.key_scheme != other.key_scheme
            || self.demote_sensitive != other.demote_sensitive
            || self.rerank != other.rerank
            || self.rerank_level != other.rerank_level
    }

    /// Whether any W1-active pack bit changed (triggers `ShanjieShared` background rebuild).
    pub fn affects_w1_packs(&self, other: &Self) -> bool {
        self.w1_packs_mask() != other.w1_packs_mask()
    }

    /// Whether any W1-relevant behavior (engine setter, W1 packs, `ClientConfig`, or diagnostics) changed.
    pub fn affects_w1_anything(&self, other: &Self) -> bool {
        self.affects_w1_engine_setter(other) || self.affects_w1_packs(other) || self.affects_client_config(other) || self.diag_log != other.diag_log
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn defaults_match_contract() {
        let s = Settings::default();
        assert_eq!(s.key_scheme, 1);
        assert_eq!(s.layout, 0);
        assert_eq!(s.punct_layout, 0);
        assert!(!s.half_punct);
        assert_eq!(s.half_punct_mask, 0x0060_99FF);
        assert_eq!(s.profile_mode, 0);
        assert!(s.app_profiles.is_empty());
        assert!(s.prediction);
        assert!(!s.browser_first_syllable);
        assert!(!s.abbreviation);
        assert!(s.english);
        assert!(s.english_reversal_guard);
        assert!(s.english_key_order);
        assert!(!s.english_overwrite);
        assert!(!s.shift_toggle);
        assert_eq!(s.shift_side, 0);
        assert!(!s.cjk_spacing);
        assert!(s.demote_sensitive);
        assert!(s.rerank);
        assert_eq!(s.rerank_level, 1);
        assert!(s.pack_acg && !s.pack_quotes && s.pack_it && s.pack_meme && s.pack_beauty);
        assert_eq!(s.packs_mask(), PACK_ACG | PACK_IT | PACK_MEME | PACK_BEAUTY);
        assert_eq!(s.w1_packs_mask(), 0x5);
        assert_eq!(s.fuzzy_flags, 0);
        assert!(s.tone3_sandhi);
        assert!(s.candidate_vertical);
        assert!(s.diag_log);
    }

    #[test]
    fn out_of_range_dwords_clamp_safely_to_defaults() {
        let mut m = HashMap::new();
        m.insert(VAL_KEY_SCHEME, 99u32);
        m.insert(VAL_LAYOUT, 2);
        m.insert(VAL_PUNCT_LAYOUT, u32::MAX);
        m.insert(VAL_HALF_PUNCT, 2);
        m.insert(VAL_HALF_PUNCT_MASK, 0xFFFF_FFFF);
        m.insert(VAL_PROFILE_MODE, 3);
        m.insert(VAL_PREDICTION, 2);
        m.insert(VAL_SHIFT_SIDE, 3);
        m.insert(VAL_RERANK, 5);
        m.insert(VAL_RERANK_LEVEL, 3);
        m.insert(VAL_FUZZY_FLAGS, 64);
        m.insert(VAL_TONE3_SANDHI, 2);
        m.insert(VAL_CANDIDATE_VERTICAL, 2);
        m.insert(VAL_DIAG_LOG, 7);

        let s = Settings::from_lookup(|k| m.get(k).copied(), std::iter::empty());
        let def = Settings::default();
        assert_eq!(s.key_scheme, def.key_scheme);
        assert_eq!(s.layout, def.layout);
        assert_eq!(s.punct_layout, def.punct_layout);
        assert_eq!(s.half_punct, def.half_punct);
        assert_eq!(s.half_punct_mask, HALF_PUNCT_ALL_MASK);
        assert_eq!(s.profile_mode, def.profile_mode);
        assert_eq!(s.prediction, def.prediction);
        assert_eq!(s.shift_side, def.shift_side);
        assert_eq!(s.rerank, def.rerank);
        assert_eq!(s.rerank_level, def.rerank_level);
        assert_eq!(s.fuzzy_flags, 0);
        assert_eq!(s.tone3_sandhi, def.tone3_sandhi);
        assert_eq!(s.candidate_vertical, def.candidate_vertical);
        assert_eq!(s.diag_log, def.diag_log);

        // Effective half_punct_mask is 0 while half_punct is off, and masked to 27 bits when on.
        assert_eq!(s.to_client_config(1, 7, 1).half_punct_mask, 0);
        let mut on = s.clone();
        on.half_punct = true;
        assert_eq!(on.to_client_config(1, 7, 1).half_punct_mask, HALF_PUNCT_ALL_MASK);
    }

    #[test]
    fn app_profiles_sanitizes_and_caps_at_256() {
        let mut raw = vec![
            ("Notepad.EXE".to_string(), 0u32),
            ("code-insiders_1.exe".to_string(), 1),
            ("bad/path.exe".to_string(), 0),
            ("bad\\path.exe".to_string(), 0),
            ("has space.exe".to_string(), 0),
            ("".to_string(), 0),
            (".".to_string(), 0),
            ("..".to_string(), 0),
            ("bad_value.exe".to_string(), 2),
            ("a".repeat(129), 0),
            ("a".repeat(128), 1),
            ("中文.exe".to_string(), 0),
        ];
        for i in 0..300 {
            raw.push((format!("app{i:03}.exe"), (i % 2) as u32));
        }
        let s = Settings::from_lookup(|_| None, raw);
        assert_eq!(s.app_profiles.len(), APP_PROFILES_MAX);
        assert_eq!(s.app_profiles.get("notepad.exe"), Some(&0));
        assert_eq!(s.app_profiles.get("code-insiders_1.exe"), Some(&1));
        assert_eq!(s.app_profiles.get(&"a".repeat(128)), Some(&1));
        assert!(!s.app_profiles.contains_key("bad/path.exe"));
        assert!(!s.app_profiles.contains_key("bad_value.exe"));
    }

    #[test]
    fn half_punct_catalog_covers_all_27_unique_bits() {
        let mut mask = 0u32;
        for (bit, _) in HALF_PUNCT_ITEMS {
            assert!(bit < 27);
            assert_eq!(mask & (1 << bit), 0, "duplicate bit {bit}");
            mask |= 1 << bit;
        }
        assert_eq!(mask, HALF_PUNCT_ALL_MASK);
    }
}
