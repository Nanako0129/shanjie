//! Pure Rust left-context sanitization, terminal detection, and token policy gate
//! (WIN-W5 §1.1, §1.2, F1, F2, F3, F5).
//!
//! Built on every platform so every edge case (token gate, terminal truncation, surrogate-pair
//! boundary truncation, control chars, line breaks, 64-char cap) is unit-tested across CI.
//! No struct here derives `Debug` (R2).

use crate::keys::{self, Key};

/// `SECURITY_MANDATORY_MEDIUM_RID`.
pub const MEDIUM_RID: u32 = 0x2000;
/// Maximum Unicode scalar values sent for non-terminal left context (aligned with macOS / core).
pub const MAX_LEFT_CHARS: usize = 64;
/// Maximum UTF-16 code units kept from TSF before decoding (257 fetched to detect truncation).
pub const MAX_RAW_UTF16: usize = 256;
/// Fixed single-shot `GetText` buffer size (256 + 1 sentinel unit to detect truncation).
pub const FETCH_UTF16: usize = MAX_RAW_UTF16 + 1;

/// Windows terminal executable basenames (lowercase ASCII): left context is truncated to
/// at most the trailing 2 consecutive Han characters (contract §1.1, F3).
pub const TERMINALS: [&str; 16] = [
    "windowsterminal.exe",
    "conhost.exe",
    "openconsole.exe",
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "mintty.exe",
    "alacritty.exe",
    "wezterm-gui.exe",
    "warp.exe",
    "hyper.exe",
    "tabby.exe",
    "putty.exe",
    "kitty.exe",
    "ghostty.exe",
    "orca.exe",
];

/// Returns `true` if `lower_exe` is a known Windows terminal executable basename.
pub fn is_terminal(lower_exe: &str) -> bool {
    TERMINALS.contains(&lower_exe)
}

/// Token gate for reading and sending left context (contract §1.1, F1, F2):
/// - Denies elevated tokens (`elevated == true`)
/// - Denies non-Medium integrity (High `0x3000`, UIAccess `0x2100`, System `0x4000`, Low `0x1000`)
/// - Denies AppContainer tokens (`is_app_container == true`)
/// - Denies restricted tokens (`restricted == true`)
/// - Permits standard Medium and MSIX non-AppContainer Medium desktop apps (`has_package && !is_app_container`).
pub fn token_allows_left_context(elevated: bool, integrity: u32, is_app_container: bool, restricted: bool) -> bool {
    !elevated && integrity == MEDIUM_RID && !is_app_container && !restricted
}

/// Only keys that may start a composition read left context: `KIND_CHAR` with no modifier or Shift alone (contract §1.2).
pub fn should_read_for_key(k: Key) -> bool {
    k.kind == keys::KIND_CHAR && (k.modifiers == 0 || k.modifiers == keys::MOD_SHIFT)
}

/// Han character predicate matching `core/src/learn.rs::is_han` verbatim.
pub fn is_han(c: char) -> bool {
    matches!(
        c as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2A6DF
            | 0x2A700..=0x2EBEF
            | 0x30000..=0x3134F
            | 0x2F800..=0x2FA1F
            | 0x3007
    )
}

fn is_hard_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r' | '\x0B' | '\x0C' | '\u{0085}' | '\u{2028}' | '\u{2029}' | '\0' | '\u{FFFC}'
    )
}

fn is_combining_or_selector(c: char) -> bool {
    matches!(
        c as u32,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0xE0100..=0xE01EF
    )
}

/// Sanitizes raw UTF-16 left context read before the caret (contract §1.2, F5):
/// 1. If `raw_utf16.len() > 256`, slices the trailing 256 units (`truncated = true`) and drops
///    the leading boundary unit/character (handling a split UTF-16 surrogate pair cleanly).
/// 2. Decodes UTF-16 while dropping any unpaired surrogates.
/// 3. Keeps only text strictly after the last line break (`\n`, `\r`, `\x0B`, `\x0C`, `\x85`,
///    `\u{2028}`, `\u{2029}`), `'\0'`, or `'\u{FFFC}'`.
/// 4. Replaces remaining C0/C1/DEL control characters (e.g. `\t`, `\x07`) with ASCII space `' '`.
/// 5. For terminals, keeps only the trailing `<= 2` consecutive Han characters; otherwise keeps
///    the last `<= 64` Unicode scalar values (always `<= 256` UTF-16 code units).
///
/// Output is guaranteed to satisfy `shanjie_win_proto::line_text_ok` and `len <= LEFT_MAX_UTF16`.
pub fn sanitize_left_context(raw_utf16: &[u16], is_terminal: bool) -> Vec<u16> {
    if raw_utf16.is_empty() {
        return Vec::new();
    }
    let (slice, mut drop_first_char, mut skip_trailing_combining) = if raw_utf16.len() > MAX_RAW_UTF16 {
        let tail = &raw_utf16[raw_utf16.len() - MAX_RAW_UTF16..];
        if (0xDC00..=0xDFFF).contains(&tail[0]) {
            // Surrogate pair split at the 256-unit boundary: skip the lone low surrogate and any combining marks attached to it.
            (&tail[1..], false, true)
        } else {
            (tail, true, false)
        }
    } else {
        (raw_utf16, false, false)
    };

    let mut chars: Vec<char> = Vec::with_capacity(slice.len().min(MAX_RAW_UTF16));
    for decoded in char::decode_utf16(slice.iter().copied()) {
        let Ok(c) = decoded else {
            // Drop any unpaired surrogate so the result is always valid UTF-16 / UTF-8.
            continue;
        };
        if drop_first_char {
            drop_first_char = false;
            skip_trailing_combining = true;
            continue;
        }
        if skip_trailing_combining {
            if is_combining_or_selector(c) {
                continue;
            }
            skip_trailing_combining = false;
        }
        chars.push(c);
    }

    let line_start = chars.iter().rposition(|&c| is_hard_break(c)).map_or(0, |i| i + 1);
    let line = &chars[line_start..];
    if line.is_empty() {
        return Vec::new();
    }

    if is_terminal {
        let mut tail: Vec<char> = line.iter().copied().rev().take_while(|&c| is_han(c)).take(2).collect();
        tail.reverse();
        let mut out = Vec::with_capacity(tail.len() * 2);
        for c in tail {
            let mut buf = [0u16; 2];
            out.extend_from_slice(c.encode_utf16(&mut buf));
        }
        return out;
    }

    let keep_from = line.len().saturating_sub(MAX_LEFT_CHARS);
    let mut out = Vec::with_capacity((line.len() - keep_from) * 2);
    for &c in &line[keep_from..] {
        let clean = if c.is_control() { ' ' } else { c };
        let mut buf = [0u16; 2];
        out.extend_from_slice(clean.encode_utf16(&mut buf));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use shanjie_win_proto::{line_text_ok, LEFT_MAX_UTF16};

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    fn s(u: &[u16]) -> String {
        String::from_utf16(u).expect("valid utf-16")
    }

    #[test]
    fn token_gate_blocks_elevated_high_uiaccess_ac_restricted_low_and_allows_medium() {
        // Normal Medium desktop & MSIX non-AC Medium desktop pass.
        assert!(token_allows_left_context(false, MEDIUM_RID, false, false));
        // Elevated fails closed (F1).
        assert!(!token_allows_left_context(true, MEDIUM_RID, false, false));
        assert!(!token_allows_left_context(true, 0x3000, false, false));
        // High (0x3000), UIAccess (0x2100), System (0x4000), Low (0x1000) fail closed (F1).
        assert!(!token_allows_left_context(false, 0x2100, false, false));
        assert!(!token_allows_left_context(false, 0x3000, false, false));
        assert!(!token_allows_left_context(false, 0x4000, false, false));
        assert!(!token_allows_left_context(false, 0x1000, false, false));
        // AppContainer fails closed (F2).
        assert!(!token_allows_left_context(false, MEDIUM_RID, true, false));
        // Restricted token fails closed.
        assert!(!token_allows_left_context(false, MEDIUM_RID, false, true));
    }

    #[test]
    fn key_filter_reads_only_char_unmodified_or_shift() {
        assert!(should_read_for_key(Key { kind: keys::KIND_CHAR, ch: b'a' as u32, modifiers: 0 }));
        assert!(should_read_for_key(Key { kind: keys::KIND_CHAR, ch: b'a' as u32, modifiers: keys::MOD_SHIFT }));
        assert!(!should_read_for_key(Key { kind: keys::KIND_CHAR, ch: b'a' as u32, modifiers: keys::MOD_CONTROL }));
        assert!(!should_read_for_key(Key { kind: keys::KIND_CHAR, ch: b'a' as u32, modifiers: keys::MOD_CAPS }));
        assert!(!should_read_for_key(Key { kind: 2, ch: 0, modifiers: 0 })); // Space
        assert!(!should_read_for_key(Key { kind: 3, ch: 0, modifiers: 0 })); // Enter
    }

    #[test]
    fn terminal_list_and_trailing_two_han_truncation() {
        assert_eq!(TERMINALS.len(), 16);
        for t in [
            "windowsterminal.exe",
            "conhost.exe",
            "openconsole.exe",
            "cmd.exe",
            "powershell.exe",
            "pwsh.exe",
            "mintty.exe",
            "alacritty.exe",
            "wezterm-gui.exe",
            "warp.exe",
            "hyper.exe",
            "tabby.exe",
            "putty.exe",
            "kitty.exe",
            "ghostty.exe",
            "orca.exe",
        ] {
            assert!(is_terminal(t), "{t} must be in terminal list");
        }
        assert!(!is_terminal("notepad.exe"));

        // Terminal keeps only the last <= 2 consecutive Han characters.
        assert_eq!(s(&sanitize_left_context(&w("這間店的蛋糕很好吃"), true)), "好吃");
        assert_eq!(s(&sanitize_left_context(&w("echo 你"), true)), "你");
        assert_eq!(s(&sanitize_left_context(&w("你好 world"), true)), "");
        assert_eq!(s(&sanitize_left_context(&w("你好\n"), true)), "");
        // Extension B Han character (surrogate pair) counts as Han.
        let ext_b = "abc𠀀好";
        assert_eq!(s(&sanitize_left_context(&w(ext_b), true)), "𠀀好");
    }

    #[test]
    fn sanitization_handles_line_breaks_nul_fffc_controls_and_64_char_cap() {
        // Line breaks, NUL, U+FFFC cut everything before them.
        assert_eq!(s(&sanitize_left_context(&w("第一行\r\n第二行"), false)), "第二行");
        assert_eq!(s(&sanitize_left_context(&w("前\0後段文字"), false)), "後段文字");
        assert_eq!(s(&sanitize_left_context(&w("圖片\u{FFFC}之後"), false)), "之後");
        assert_eq!(s(&sanitize_left_context(&w("a\u{2028}b\u{2029}c\x0Bd\x0Ce\u{0085}最後"), false)), "最後");

        // Tab, BEL, C1 controls become ASCII space and pass `proto::line_text_ok`.
        let ctrl = sanitize_left_context(&w("甲\t乙\x07丙\x1B丁\u{009F}戊"), false);
        assert_eq!(s(&ctrl), "甲 乙 丙 丁 戊");
        assert!(line_text_ok(&ctrl));

        // 64 Unicode scalar cap.
        let long_80: String = "測".repeat(40) + &"試".repeat(40);
        let got = sanitize_left_context(&w(&long_80), false);
        assert_eq!(s(&got).chars().count(), 64);
        assert_eq!(s(&got), "測".repeat(24) + &"試".repeat(40));
        assert!(got.len() <= LEFT_MAX_UTF16);
        assert!(line_text_ok(&got));
    }

    #[test]
    fn truncated_surrogate_pair_and_unpaired_surrogates_produce_valid_utf16() {
        // 257 UTF-16 units: leading surrogate pair (0xD83D, 0xDE00) split right at index 1, followed by 255 ASCII chars.
        let mut raw = Vec::with_capacity(257);
        raw.push(0xD83D);
        raw.push(0xDE00);
        for _ in 0..255 {
            raw.push(u16::from(b'x'));
        }
        let got = sanitize_left_context(&raw, false);
        assert!(line_text_ok(&got));
        assert_eq!(s(&got), "x".repeat(64));

        // 257 UTF-16 units of 128 surrogate pairs (256 units) + 1 leading unit, so <= 64 chars remain after dropping split pair:
        // verify split surrogate pair is dropped cleanly without corrupting the next scalar.
        let mut raw_pairs = Vec::with_capacity(257);
        raw_pairs.push(0xD83D); // high surrogate at index 0 (cut off)
        raw_pairs.push(0xDE00); // low surrogate at index 1 (becomes tail[0] -> skipped!)
        // Fill next 255 units with 127 emoji pairs? Wait: test shorter tail after newline or 32 emoji pairs after spaces:
        // Easier: 257 units = [0xD83D, 0xDE00, 127 pairs of 𠀀 (254 units), '終'] -> len 257!
        for _ in 0..127 {
            raw_pairs.extend_from_slice(&w("𠀀"));
        }
        raw_pairs.push(w("終")[0]);
        assert_eq!(raw_pairs.len(), 257);
        let got_pairs = sanitize_left_context(&raw_pairs, false);
        assert!(line_text_ok(&got_pairs));
        assert_eq!(s(&got_pairs).chars().count(), 64);
        assert!(s(&got_pairs).ends_with('終'));

        // Interior unpaired surrogates are dropped cleanly.
        let bad = vec![w("你")[0], 0xD800, 0xDC00, w("好")[0]]; // note 0xD800 + 0xDC00 is valid pair; test isolated ones:
        let isolated = vec![w("你")[0], 0xD800, w("好")[0], 0xDFFF, w("嗎")[0]];
        let got_iso = sanitize_left_context(&isolated, false);
        assert!(line_text_ok(&got_iso));
        assert_eq!(s(&got_iso), "你好嗎");
        assert!(line_text_ok(&sanitize_left_context(&bad, false)));
    }
}
