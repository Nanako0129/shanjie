//! Memory-only CJK-ASCII automatic spacing (`CjkSpacing`, docs/spec/english-mixed.md §9; WIN-W3 §1.4).
//!
//! Security & privacy invariants:
//! - STRICTLY ZERO TSF `GetText` calls: tracks only `LastCharKind` (no characters ever stored).
//! - Excludes terminals and code editors by checking the host process image via `GetModuleFileNameW(None, ...)`
//!   cached in `OnceLock`, failing closed (`true` = excluded) on any error.
#![cfg_attr(not(windows), allow(dead_code))]

use crate::keys::Mods;

/// Memory-only classification of the character immediately before the caret.
/// Holds no character values (R2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LastCharKind {
    #[default]
    Unknown,
    Han,
    Ascii,
    Other,
}

/// Returns `true` for CJK unified ideographs matching `core/src/learn.rs::is_han` and `CJKSpacing.swift`.
pub fn is_han_scalar(c: char) -> bool {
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

fn is_variation_selector(c: char) -> bool {
    matches!(c as u32, 0xFE00..=0xFE0F | 0xE0100..=0xE01EF)
}

fn char_kind(c: char) -> LastCharKind {
    if c.is_ascii() {
        if c.is_ascii_alphanumeric() {
            LastCharKind::Ascii
        } else {
            LastCharKind::Other
        }
    } else if is_han_scalar(c) {
        LastCharKind::Han
    } else {
        LastCharKind::Other
    }
}

fn needs_space(a: LastCharKind, b: LastCharKind) -> bool {
    (a == LastCharKind::Han && b == LastCharKind::Ascii) || (a == LastCharKind::Ascii && b == LastCharKind::Han)
}

/// Inserts spaces at both the leading boundary against `prev` and every internal `Han <-> Ascii` boundary in `text`,
/// returning `(spaced_text, trailing_kind)` without modifying empty strings or trailing non-boundary text.
pub fn apply_str(prev: LastCharKind, text: &str) -> (String, LastCharKind) {
    let mut out = String::with_capacity(text.len() + 8);
    let mut last = prev;
    for c in text.chars() {
        if is_variation_selector(c) {
            out.push(c);
            continue;
        }
        let k = char_kind(c);
        if needs_space(last, k) {
            out.push(' ');
        }
        out.push(c);
        last = k;
    }
    (out, last)
}

/// UTF-16 wrapper of `apply_str` for `doc::apply`.
pub fn apply(prev: LastCharKind, commit_utf16: &[u16]) -> (Vec<u16>, LastCharKind) {
    let text = String::from_utf16_lossy(commit_utf16);
    let (spaced, next) = apply_str(prev, &text);
    if spaced == text {
        (commit_utf16.to_vec(), next)
    } else {
        (spaced.encode_utf16().collect(), next)
    }
}

/// Strict `A-Za-z0-9` single-key check for `ascii_mode && !composing` when `LastCharKind == Han`.
/// Rejects `Ctrl`, `Alt`, `Win`, `Caps Lock`, and `Shift+digit` symbols (`!`, `@`, etc.) so IMM32 never swallows symbols.
pub fn strict_ascii_alnum(vk: u32, mods: Mods) -> Option<char> {
    if mods.ctrl || mods.alt || mods.win || mods.caps {
        return None;
    }
    if (0x30..=0x39).contains(&vk) {
        if mods.shift {
            return None;
        }
        return char::from_u32(vk);
    }
    if (0x41..=0x5A).contains(&vk) {
        let ch = if mods.shift { vk } else { vk + 0x20 };
        return char::from_u32(ch);
    }
    None
}

fn is_oem_printable_vk(vk: u32) -> bool {
    matches!(vk, 0xBA | 0xBF | 0xC0 | 0xDB | 0xDC | 0xDD | 0xDE | 0xBB | 0xBD | 0xBC | 0xBE)
}

/// Updates `LastCharKind` when a key passes directly through to the application (`!composing`).
/// - Strict `A-Za-z0-9` (no Ctrl/Alt/Win/Caps) -> `Ascii`
/// - Space, `Shift+digit`, OEM punctuation (no Ctrl/Alt/Win) -> `Other` (prevents double spacing after space/punct)
/// - Navigation, deletion, Enter, Tab, Ctrl/Alt/Win combos, Caps Lock letters -> `Unknown`
pub fn passthrough_next_kind(vk: u32, mods: Mods) -> LastCharKind {
    if mods.ctrl || mods.alt || mods.win {
        return LastCharKind::Unknown;
    }
    if strict_ascii_alnum(vk, mods).is_some() {
        return LastCharKind::Ascii;
    }
    if vk == 0x20 || ((0x30..=0x39).contains(&vk) && mods.shift) || is_oem_printable_vk(vk) {
        return LastCharKind::Other;
    }
    LastCharKind::Unknown
}

const EXCLUDED_EXES: &[&str] = &[
    // Terminals
    "windowsterminal.exe",
    "wt.exe",
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "mintty.exe",
    "alacritty.exe",
    "wezterm-gui.exe",
    "kitty.exe",
    // Code editors
    "code.exe",
    "code - insiders.exe",
    "cursor.exe",
    "windsurf.exe",
    "devenv.exe",
    "idea64.exe",
    "clion64.exe",
    "rustrover64.exe",
    "pycharm64.exe",
    "zed.exe",
];

/// Returns `true` if `path`'s executable basename is in the terminal/editor exclusion list or the unified
/// 10-entry password-manager blocklist (`privacy_gate::PASSWORD_MANAGERS`), or if `path` is empty/unparseable (fail-closed).
pub fn is_excluded_path(path: &str) -> bool {
    let leaf = path.rsplit(['\\', '/']).next().unwrap_or("");
    if leaf.is_empty() {
        return true;
    }
    let lower = leaf.to_ascii_lowercase();
    EXCLUDED_EXES.contains(&lower.as_str()) || crate::privacy_gate::is_password_manager(&lower)
}

#[cfg(windows)]
pub fn host_excluded() -> bool {
    use std::sync::OnceLock;
    use windows::Win32::System::LibraryLoader::GetModuleFileNameW;

    static EXCLUDED: OnceLock<bool> = OnceLock::new();
    *EXCLUDED.get_or_init(|| {
        let mut cap = 512usize;
        loop {
            let mut buf = vec![0u16; cap];
            // SAFETY: `buf` holds `cap` UTF-16 code units; querying current executable (`None`).
            let n = unsafe { GetModuleFileNameW(None, &mut buf) } as usize;
            if n == 0 {
                return true; // Fail-closed on error.
            }
            if n < cap {
                let Ok(path) = String::from_utf16(&buf[..n]) else {
                    return true; // Fail-closed on invalid UTF-16.
                };
                return is_excluded_path(&path);
            }
            if cap >= 65_536 {
                return true; // Fail-closed on truncated/excessive path.
            }
            cap *= 2;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain() -> Mods {
        Mods::default()
    }

    #[test]
    fn apply_handles_internal_and_leading_bidirectional_boundaries() {
        assert_eq!(apply_str(LastCharKind::Unknown, "我用GPT寫"), ("我用 GPT 寫".to_string(), LastCharKind::Han));
        assert_eq!(apply_str(LastCharKind::Unknown, "2026年"), ("2026 年".to_string(), LastCharKind::Han));
        assert_eq!(apply_str(LastCharKind::Unknown, "2026下午3點"), ("2026 下午 3 點".to_string(), LastCharKind::Han));
        assert_eq!(apply_str(LastCharKind::Han, "GPT"), (" GPT".to_string(), LastCharKind::Ascii));
        assert_eq!(apply_str(LastCharKind::Ascii, "中文"), (" 中文".to_string(), LastCharKind::Han));
        assert_eq!(apply_str(LastCharKind::Other, "中文"), ("中文".to_string(), LastCharKind::Han));
        assert_eq!(apply_str(LastCharKind::Other, "GPT"), ("GPT".to_string(), LastCharKind::Ascii));
        assert_eq!(apply_str(LastCharKind::Han, " "), (" ".to_string(), LastCharKind::Other));
        assert_eq!(apply_str(LastCharKind::Ascii, "，"), ("，".to_string(), LastCharKind::Other));
        assert_eq!(apply_str(LastCharKind::Han, ""), (String::new(), LastCharKind::Han));

        // Han + variation selector keeps Han on both sides.
        assert_eq!(apply_str(LastCharKind::Unknown, "\u{845B}\u{E0100}a"), ("\u{845B}\u{E0100} a".to_string(), LastCharKind::Ascii));
        assert_eq!(apply_str(LastCharKind::Unknown, "a\u{845B}\u{E0100}"), ("a \u{845B}\u{E0100}".to_string(), LastCharKind::Han));

        // UTF-16 helper parity.
        let utf16_in: Vec<u16> = "我用GPT寫".encode_utf16().collect();
        let (utf16_out, kind) = apply(LastCharKind::Unknown, &utf16_in);
        assert_eq!(String::from_utf16_lossy(&utf16_out), "我用 GPT 寫");
        assert_eq!(kind, LastCharKind::Han);
    }

    #[test]
    fn strict_ascii_alnum_rejects_shift_digits_and_modifiers() {
        assert_eq!(strict_ascii_alnum(0x41, plain()), Some('a'));
        assert_eq!(strict_ascii_alnum(0x41, Mods { shift: true, ..plain() }), Some('A'));
        assert_eq!(strict_ascii_alnum(0x32, plain()), Some('2'));
        // Shift+digit symbols MUST NOT be eaten.
        assert_eq!(strict_ascii_alnum(0x32, Mods { shift: true, ..plain() }), None);
        assert_eq!(strict_ascii_alnum(0x31, Mods { shift: true, ..plain() }), None);
        // Modifiers MUST NOT be eaten.
        assert_eq!(strict_ascii_alnum(0x41, Mods { caps: true, ..plain() }), None);
        assert_eq!(strict_ascii_alnum(0x41, Mods { ctrl: true, ..plain() }), None);
        assert_eq!(strict_ascii_alnum(0x41, Mods { alt: true, ..plain() }), None);
        assert_eq!(strict_ascii_alnum(0x41, Mods { win: true, ..plain() }), None);
        assert_eq!(strict_ascii_alnum(0x20, plain()), None);
    }

    #[test]
    fn passthrough_transitions_prevent_double_spaces_and_invalidate_on_nav() {
        // Han -> Ascii ('a') -> Space (' ') gives Other -> switching to Chinese will NOT double-space.
        assert_eq!(passthrough_next_kind(0x41, plain()), LastCharKind::Ascii);
        assert_eq!(passthrough_next_kind(0x20, plain()), LastCharKind::Other);
        assert_eq!(passthrough_next_kind(0x32, Mods { shift: true, ..plain() }), LastCharKind::Other);
        assert_eq!(passthrough_next_kind(0xBC, plain()), LastCharKind::Other);
        // Navigation, deletion, Enter, Tab, Ctrl+V invalidate to Unknown.
        for vk in [0x25, 0x26, 0x27, 0x28, 0x24, 0x23, 0x21, 0x22, 0x08, 0x2E, 0x0D, 0x09] {
            assert_eq!(passthrough_next_kind(vk, plain()), LastCharKind::Unknown, "vk {vk:#x}");
        }
        assert_eq!(passthrough_next_kind(0x56, Mods { ctrl: true, ..plain() }), LastCharKind::Unknown);
    }

    #[test]
    fn exclusion_list_and_fail_closed_behavior() {
        for exe in EXCLUDED_EXES {
            assert!(is_excluded_path(&format!(r"C:\Apps\{exe}")), "{exe}");
            assert!(is_excluded_path(&format!(r"C:\Apps\{}", exe.to_ascii_uppercase())), "upper {exe}");
        }
        for pm in crate::privacy_gate::PASSWORD_MANAGERS {
            assert!(is_excluded_path(&format!(r"C:\Program Files\Vault\{pm}")), "password manager {pm} excluded");
            assert!(is_excluded_path(&format!(r"C:\Program Files\Vault\{}", pm.to_ascii_uppercase())), "upper pm {pm} excluded");
        }
        assert!(is_excluded_path(""), "empty path fails closed");
        assert!(is_excluded_path(r"C:\Apps\"), "trailing slash fails closed");
        assert!(!is_excluded_path(r"C:\Windows\System32\notepad.exe"));
    }
}
