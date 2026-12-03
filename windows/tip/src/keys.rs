//! Virtual key to `ShanjieKey` and the `OnTestKeyDown` predicate (docs/spec/windows-tip.md §3.6).
//! Pure functions: no TSF, so the unit tests need no host (and the module is built on every platform). `Key` holds a typed character, so no `Debug` (R2).
#![cfg_attr(not(windows), allow(dead_code))]

pub const KIND_CHAR: u32 = 1;

pub const MOD_SHIFT: u32 = 1;
pub const MOD_CONTROL: u32 = 2;
pub const MOD_CAPS: u32 = 16;

/// The `ShanjieKey` the host gets (docs/spec/windows-tip.md §5.3).
pub use shanjie_win_proto::Key;
use shanjie_win_proto::settings::HALF_PUNCT_ALL_MASK;
use shanjie_win_proto::ClientConfig;

/// Modifier state read by the sink with `GetKeyState`.
#[derive(Clone, Copy, Default)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub win: bool,
    pub caps: bool,
}

/// `VK_PRIOR` and `VK_NEXT` are absent on purpose: `map_key` adds them only while the candidate window is open (docs/spec/windows-tip.md §3.6).
const SPECIAL: [(u32, u32); 12] = [
    (0x20, 2),  // VK_SPACE
    (0x0D, 3),  // VK_RETURN
    (0x08, 4),  // VK_BACK
    (0x2E, 5),  // VK_DELETE
    (0x1B, 6),  // VK_ESCAPE
    (0x25, 7),  // VK_LEFT
    (0x27, 8),  // VK_RIGHT
    (0x26, 9),  // VK_UP
    (0x28, 10), // VK_DOWN
    (0x24, 11), // VK_HOME
    (0x23, 12), // VK_END
    (0x09, 13), // VK_TAB
];

/// The keycap on a US keyboard without Shift: the standard zhuyin layout is physical, so a fixed table, never `ToUnicode`.
const OEM: [(u32, char); 11] = [
    (0xBA, ';'),  // VK_OEM_1
    (0xBF, '/'),  // VK_OEM_2
    (0xC0, '`'),  // VK_OEM_3
    (0xDB, '['),  // VK_OEM_4
    (0xDC, '\\'), // VK_OEM_5
    (0xDD, ']'),  // VK_OEM_6
    (0xDE, '\''), // VK_OEM_7
    (0xBB, '='),  // VK_OEM_PLUS
    (0xBD, '-'),  // VK_OEM_MINUS
    (0xBC, ','),  // VK_OEM_COMMA
    (0xBE, '.'),  // VK_OEM_PERIOD
];

const VK_PRIOR: u32 = 0x21;
const VK_NEXT: u32 = 0x22;
/// `PAGE_UP` and `PAGE_DOWN` of shanjie.h.
const KIND_PAGE_UP: u32 = 14;
const KIND_PAGE_DOWN: u32 = 15;

/// `None` for a key the core never sees (Alt or Win held, or a key outside the table): the key goes to the app.
/// `page_keys_open`: `out.candidate_vertical == 1 && out.candidate_selected >= 0` (vertical candidate window open).
/// Page Up and Page Down map ONLY then and only with no modifier held: on an entered vertical prediction row
/// (`candidate_vertical == 2`) or a passive prediction row (`candidate_selected == -1`), `page_keys_open` is false so
/// `OnTestKeyDown` returns FALSE and never swallows `VK_PRIOR`/`VK_NEXT` into `VK_PROCESSKEY` (WIN-W2 §1.3).
pub fn map_key(vk: u32, m: Mods, page_keys_open: bool) -> Option<Key> {
    if m.alt || m.win {
        return None;
    }
    let modifiers = (m.shift as u32 * MOD_SHIFT) | (m.ctrl as u32 * MOD_CONTROL) | (m.caps as u32 * MOD_CAPS);
    let (kind, ch) = if let Some(&(_, kind)) = SPECIAL.iter().find(|(v, _)| *v == vk) {
        (kind, 0)
    } else if (vk == VK_PRIOR || vk == VK_NEXT) && page_keys_open && modifiers == 0 {
        (if vk == VK_PRIOR { KIND_PAGE_UP } else { KIND_PAGE_DOWN }, 0)
    } else if let Some(&(_, c)) = OEM.iter().find(|(v, _)| *v == vk) {
        (KIND_CHAR, c as u32)
    } else if (0x30..=0x39).contains(&vk) {
        (KIND_CHAR, vk) // '0'..'9' have the VK of their character
    } else if (0x41..=0x5A).contains(&vk) {
        (KIND_CHAR, vk + 0x20) // 'A'..'Z' to 'a'..'z'
    } else {
        return None;
    };
    Some(Key { kind, ch, modifiers })
}

/// True iff Page Up / Page Down should be claimed (`candidate_vertical == 1 && candidate_selected >= 0`).
pub fn page_keys_open(out: &shanjie_win_proto::Out) -> bool {
    out.candidate_vertical == 1 && out.candidate_selected >= 0
}

/// The keycaps whose Shift form is a punctuation key of docs/spec/keys-and-composition.md §8.1 (Shift+, gives ，, Shift+1 gives ！, …).
const SHIFT_PUNCT: [char; 13] = [',', '.', '/', '1', ';', '\\', '=', '[', ']', '9', '0', '`', '\''];

/// Key scheme 1 (Win11 Microsoft Bopomofo): the 6 active `Ctrl+<symbol>` keys and 6 plain symbol keys (`'`, `=` are Zhuyin on ETen).
const MS_CTRL_PUNCT: [char; 6] = [',', '.', ';', '\'', '[', ']'];
const MS_PLAIN_PUNCT: [char; 6] = ['[', ']', '\\', '\'', '=', '`'];

/// Bit positions in `ClientConfig.half_punct_mask` for `MOD_SHIFT` character keys (bits 0..=20 in `shanjie.h` / `core/src/engine.rs`).
const HALF_PUNCT_SHIFT: [(char, u8); 21] = [
    ('`', 0),
    ('1', 1),
    ('2', 2),
    ('3', 3),
    ('4', 4),
    ('5', 5),
    ('6', 6),
    ('7', 7),
    ('8', 8),
    ('9', 9),
    ('0', 10),
    ('-', 11),
    ('=', 12),
    ('[', 13),
    (']', 14),
    ('\\', 15),
    (';', 16),
    ('\'', 17),
    (',', 18),
    ('.', 19),
    ('/', 20),
];

/// `OnTestKeyDown` does not advance the engine, so it can only say "may eat". Any key with `MOD_CAPS` is ALWAYS refused here (even with a composition or
/// candidate window open), because `core/src/engine.rs` Rule 1 never handles `MOD_CAPSLOCK` in any state and leaves the composition untouched; refusing it in
/// `OnTestKeyDown` keeps IMM32/CUAS hosts from swallowing `CapsLock+...` as `VK_PROCESSKEY`. Otherwise, with a composition or a candidate window open every
/// mapped key may be eaten, whatever the config; that covers what the core takes with a window open (rules 3v-8, and rules 3m-8m of scheme 1: the digits 1-9,
/// Up, Down, Left, Right, Space, Enter, Esc, Backspace, Page Up, Page Down, and in scheme 1 every other key too), checked against the real core by the host
/// crate's `window_keys_match_the_core`.
/// Without one, exactly the keys the core handles with an empty composition under `cfg` (`key_scheme`, `layout`, `punct_layout`,
/// `half_punct_mask`, `english`, `abbreviation`, from this connection's `Welcome` / `T_CONFIG`; this module never reads the registry):
/// - plain (`modifiers == 0`) character keys:
///   - `key_scheme == 0` (Mac): every mapped key on Standard (`layout != 1`), and every mapped key EXCEPT `'5'` and `'6'` on ETen (`layout == 1`, where
///     `5` and `6` are neither Zhuyin, tone, nor `PLAIN_PUNCT`, so the core passes them through);
///   - `key_scheme == 1` (MS): passes through `MS_PLAIN_PUNCT` (`[ ] \ ' = ` `` ` ``) when not Zhuyin/tone on the layout (ETen keeps `'` `=` as Zhuyin; ETen `5` `6` still pass through);
/// - `MOD_SHIFT`:
///   - `Shift+A..Z` when `english_shadow` (`cfg.english && cfg.layout == 0 && !cfg.abbreviation`) is true (both schemes);
///   - `key_scheme == 1`: all shifted symbols pass through to the app as half-width ASCII (regardless of `half_punct_mask` / `punct_layout`);
///   - `key_scheme == 0`: any keycap whose bit is set in `cfg.half_punct_mask`, else `SHIFT_PUNCT`, plus `'2'..='8'` when `cfg.punct_layout == 1` (McBopomofo);
/// - `MOD_CONTROL`: `\` in scheme 0; `,` `.` `;` `'` `[` `]` in scheme 1 (`Ctrl+\` passes through in scheme 1).
/// Everything else the core passes through (rules 1 and 22): Space, Shift+letter when `!english_shadow`, Caps Lock on, other modifiers. Those must be
/// refused here: in an IMM32 host a key `OnTestKeyDown` claims is lost when `OnKeyDown` then lets it go (docs/spec/windows-tip.md §5.4).
pub fn may_eat(cfg: &ClientConfig, composing: bool, window: bool, k: Key) -> bool {
    if k.modifiers & MOD_CAPS != 0 {
        return false;
    }
    if composing || window {
        return true;
    }
    if k.kind != KIND_CHAR {
        return false;
    }
    let Some(ch) = char::from_u32(k.ch) else {
        return false;
    };
    let ms = cfg.key_scheme == 1;
    let eten = cfg.layout == 1;
    let english_shadow = cfg.english && !eten && !cfg.abbreviation;
    match k.modifiers {
        0 => {
            if eten && (ch == '5' || ch == '6') {
                return false;
            }
            if ms && MS_PLAIN_PUNCT.contains(&ch) {
                return eten && (ch == '\'' || ch == '=');
            }
            true
        }
        MOD_SHIFT => {
            if english_shadow && ch.is_ascii_lowercase() {
                return true;
            }
            if ms {
                return false;
            }
            if let Some(&(_, bit)) = HALF_PUNCT_SHIFT.iter().find(|(c, _)| *c == ch) {
                if (cfg.half_punct_mask >> u32::from(bit)) & 1 == 1 {
                    return true;
                }
            }
            SHIFT_PUNCT.contains(&ch) || (cfg.punct_layout == 1 && ('2'..='8').contains(&ch))
        }
        MOD_CONTROL => {
            if ms {
                MS_CTRL_PUNCT.contains(&ch)
            } else {
                ch == '\\'
            }
        }
        _ => false,
    }
}

const fn max_eat_cfg(key_scheme: u8) -> ClientConfig {
    ClientConfig {
        config_gen: 0,
        key_scheme,
        layout: 0,
        punct_layout: 1,
        half_punct_mask: HALF_PUNCT_ALL_MASK,
        english: true,
        cjk_spacing: false,
        prediction: false,
        browser_first_syllable: false,
        abbreviation: false,
        candidate_vertical: true,
        profile_mode: 0,
        diag_log: true,
        rerank_levels_mask: 0,
        learning_status_flags: 0,
        demote_sensitive: true,
        rerank: true,
        loaded_packs_mask: 0,
        app_chat_state: 0,
        update_avail: (0, 0, 0),
    }
}

/// `may_eat` with an empty composition for a thread that has no connection yet, so no `Welcome` and no config: only a key that NO valid
/// `(key_scheme, layout, punct_layout, half_punct_mask, english, abbreviation)` eats is refused without connecting (the caller then connects
/// for any other key, including `Shift+A..Z`, and decides again with the live `ClientConfig` it learns).
pub fn may_eat_either(k: Key) -> bool {
    const MAX_0: ClientConfig = max_eat_cfg(0);
    const MAX_1: ClientConfig = max_eat_cfg(1);
    may_eat(&MAX_0, false, false, k) || may_eat(&MAX_1, false, false, k)
}

/// Maps an unshifted US keycap character to its Shift character (`0x21..=0x7E`).
fn shift_ascii_char(c: char) -> Option<char> {
    Some(match c {
        'a'..='z' => c.to_ascii_uppercase(),
        '1' => '!',
        '2' => '@',
        '3' => '#',
        '4' => '$',
        '5' => '%',
        '6' => '^',
        '7' => '&',
        '8' => '*',
        '9' => '(',
        '0' => ')',
        ';' => ':',
        '/' => '?',
        '`' => '~',
        '[' => '{',
        '\\' => '|',
        ']' => '}',
        '\'' => '"',
        '=' => '+',
        '-' => '_',
        ',' => '<',
        '.' => '>',
        _ => return None,
    })
}

/// Translates a printable ASCII key (without Ctrl/Alt/Win/Caps) when `ascii_mode && composing && layout == 0 && !abbreviation`
/// into `Key { kind: KIND_CHAR, ch: shifted_ascii, modifiers: 0 }` (matching `core/src/engine.rs:4989` and `shanjie.h:411`).
/// Non-char keys and keys with Ctrl or Caps Lock pass through untouched.
pub fn translate_ascii_composing(k: Key) -> Key {
    if k.kind != KIND_CHAR {
        return k;
    }
    if k.modifiers == 0 && (0x21..=0x7E).contains(&k.ch) {
        return k;
    }
    if k.modifiers == MOD_SHIFT {
        if let Some(shifted) = char::from_u32(k.ch).and_then(shift_ascii_char) {
            return Key { kind: KIND_CHAR, ch: u32::from(shifted), modifiers: 0 };
        }
    }
    k
}

/// Maps a US physical key + modifiers to the printable ASCII character it produces when
/// passed through to an app (Rule 21 / `composing_before && !out.handled` while `OnTestKeyDown`
/// already claimed the key, docs/spec/windows-tip.md §3.6/§3.7).
pub fn passthrough_ascii(vk: u32, m: Mods) -> Option<char> {
    if m.ctrl || m.alt || m.win {
        return None;
    }
    if (0x41..=0x5A).contains(&vk) {
        let ch = if m.shift ^ m.caps { vk } else { vk + 0x20 };
        return char::from_u32(ch);
    }
    if (0x30..=0x39).contains(&vk) {
        let base = char::from_u32(vk)?;
        return if m.shift { shift_ascii_char(base) } else { Some(base) };
    }
    if let Some(&(_, base)) = OEM.iter().find(|(v, _)| *v == vk) {
        return if m.shift { shift_ascii_char(base) } else { Some(base) };
    }
    if vk == 0x20 {
        return Some(' ');
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain() -> Mods {
        Mods::default()
    }
    fn key(vk: u32, m: Mods) -> Key {
        map_key(vk, m, false).expect("mapped")
    }

    #[test]
    fn special_keys_map_to_their_kind() {
        let want = [(0x20, 2), (0x0D, 3), (0x08, 4), (0x2E, 5), (0x1B, 6), (0x25, 7), (0x27, 8), (0x26, 9), (0x28, 10), (0x24, 11), (0x23, 12), (0x09, 13)];
        for (vk, kind) in want {
            let k = key(vk, plain());
            assert!(k.kind == kind && k.ch == 0 && k.modifiers == 0, "vk {vk:#x}");
        }
    }

    #[test]
    fn unlisted_keys_are_not_sent() {
        for window in [false, true] {
            for vk in [0x10, 0x11, 0x12, 0x14, 0x70, 0x60, 0x6B, 0xE5, 0x00] {
                assert!(map_key(vk, plain(), window).is_none(), "vk {vk:#x}");
            }
        }
    }

    #[test]
    fn page_keys_map_only_with_a_window_open_and_no_modifier() {
        // Window closed: not mapped, so OnTestKeyDown answers FALSE for them even with a composition open.
        for vk in [0x21, 0x22] {
            assert!(map_key(vk, plain(), false).is_none(), "vk {vk:#x} without a window");
        }
        // Window open: kinds 14 and 15, no character.
        let up = map_key(0x21, plain(), true).expect("Page Up");
        let down = map_key(0x22, plain(), true).expect("Page Down");
        assert!(up.kind == 14 && up.ch == 0 && up.modifiers == 0);
        assert!(down.kind == 15 && down.ch == 0 && down.modifiers == 0);
        // Any modifier: not sent (the core would not handle it, shanjie.h), including Caps Lock.
        for vk in [0x21, 0x22] {
            for m in [Mods { shift: true, ..plain() }, Mods { ctrl: true, ..plain() }, Mods { caps: true, ..plain() }, Mods { alt: true, ..plain() }, Mods { win: true, ..plain() }] {
                assert!(map_key(vk, m, true).is_none(), "vk {vk:#x} with a modifier");
            }
        }
        // The window changes nothing else.
        for vk in [0x20, 0x0D, 0x28, 0x31, 0x41] {
            assert!(map_key(vk, plain(), true) == map_key(vk, plain(), false), "vk {vk:#x}");
        }
    }

    #[test]
    fn character_keys_carry_the_unshifted_keycap() {
        for (i, c) in ('0'..='9').enumerate() {
            let k = key(0x30 + i as u32, plain());
            assert!(k.kind == KIND_CHAR && k.ch == c as u32, "digit {c}");
        }
        for (i, c) in ('a'..='z').enumerate() {
            let k = key(0x41 + i as u32, plain());
            assert!(k.kind == KIND_CHAR && k.ch == c as u32, "letter {c}");
        }
        let oem = [(0xBA, ';'), (0xBB, '='), (0xBC, ','), (0xBD, '-'), (0xBE, '.'), (0xBF, '/'), (0xC0, '`'), (0xDB, '['), (0xDC, '\\'), (0xDD, ']'), (0xDE, '\'')];
        for (vk, c) in oem {
            let k = key(vk, plain());
            assert!(k.kind == KIND_CHAR && k.ch == c as u32, "oem {c}");
        }
        // Shift does not change the character, only bit0.
        let k = key(0xBA, Mods { shift: true, ..plain() });
        assert!(k.ch == ';' as u32 && k.modifiers == MOD_SHIFT);
    }

    #[test]
    fn modifier_bits() {
        let k = key(0x41, Mods { shift: true, ctrl: true, caps: true, ..plain() });
        assert!(k.modifiers == MOD_SHIFT | MOD_CONTROL | MOD_CAPS);
        assert!(key(0x41, Mods { ctrl: true, ..plain() }).modifiers == 2);
        assert!(key(0x41, Mods { caps: true, ..plain() }).modifiers == 16);
    }

    #[test]
    fn alt_and_win_keys_are_not_converted() {
        for vk in [0x41, 0x20, 0x0D, 0x30, 0xBA] {
            assert!(map_key(vk, Mods { alt: true, ..plain() }, false).is_none());
            assert!(map_key(vk, Mods { win: true, ..plain() }, false).is_none());
            assert!(map_key(vk, Mods { alt: true, ctrl: true, ..plain() }, false).is_none(), "AltGr");
        }
    }

    fn cfg(key_scheme: u8) -> ClientConfig {
        ClientConfig { key_scheme, ..ClientConfig::default() }
    }

    #[test]
    fn on_test_key_down_with_an_empty_composition() {
        let c0 = ClientConfig { english: false, ..cfg(0) };
        let c1 = ClientConfig { english: false, ..cfg(1) };
        let c0_en = cfg(0);
        let c1_en = cfg(1);
        // Plain character keys (Zhuyin, tone, punctuation) and the §8.1 Shift punctuation may be eaten.
        assert!(may_eat(&c0, false, false, key(0x41, plain())));
        assert!(may_eat(&c0, false, false, key(0x31, plain())));
        assert!(may_eat(&c0, false, false, key(0xBC, plain())));
        for vk in [0xBC, 0xBE, 0xBF, 0x31, 0xBA, 0xDC, 0xBB, 0xDB, 0xDD, 0x39, 0x30, 0xC0, 0xDE] {
            assert!(may_eat(&c0, false, false, key(vk, Mods { shift: true, ..plain() })), "Shift+vk {vk:#x}");
        }
        // What the core passes with an empty composition when english_shadow is off goes to the app:
        // Space, Shift+letter, Shift+2..8, Shift+-, and any key with Caps Lock on.
        assert!(!may_eat(&c0, false, false, key(0x20, plain())));
        assert!(!may_eat(&c0, false, false, key(0x41, Mods { shift: true, ..plain() })));
        assert!(!may_eat(&c0, false, false, key(0x32, Mods { shift: true, ..plain() })));
        assert!(!may_eat(&c0, false, false, key(0xBD, Mods { shift: true, ..plain() })));
        assert!(!may_eat(&c0, false, false, key(0x41, Mods { caps: true, ..plain() })));
        assert!(!may_eat(&c0, false, false, key(0x31, Mods { caps: true, ..plain() })));
        // When english_shadow is on (English=1, Layout=0, Abbreviation=0), Shift+A..Z is eaten in S0/S1.
        let c_abbr = ClientConfig { abbreviation: true, ..c0_en };
        let c_eten = ClientConfig { layout: 1, ..c0_en };
        for vk in 0x41..=0x5A {
            let k = key(vk, Mods { shift: true, ..plain() });
            assert!(may_eat(&c0_en, false, false, k), "S0 Shift+vk {vk:#x}");
            assert!(may_eat(&c1_en, false, false, k), "S1 Shift+vk {vk:#x}");
            assert!(!may_eat(&c0, false, false, k), "shadow off S0 Shift+vk {vk:#x}");
            assert!(!may_eat(&c1, false, false, k), "shadow off S1 Shift+vk {vk:#x}");
            assert!(!may_eat(&c_abbr, false, false, k), "abbr on Shift+vk {vk:#x}");
            assert!(!may_eat(&c_eten, false, false, k), "eten on Shift+vk {vk:#x}");
        }
        // Everything else goes to the app.
        for vk in [0x0D, 0x08, 0x2E, 0x1B, 0x25, 0x27, 0x26, 0x28, 0x24, 0x23, 0x09] {
            assert!(!may_eat(&c0, false, false, key(vk, plain())), "vk {vk:#x}");
        }
        // Ctrl+letter goes to the app; Ctrl+\ may be eaten; Ctrl+Shift+\ may not.
        assert!(!may_eat(&c0, false, false, key(0x41, Mods { ctrl: true, ..plain() })));
        assert!(!may_eat(&c0, false, false, key(0x20, Mods { ctrl: true, ..plain() })));
        assert!(may_eat(&c0, false, false, key(0xDC, Mods { ctrl: true, ..plain() })));
        assert!(!may_eat(&c0, false, false, key(0xDC, Mods { ctrl: true, shift: true, ..plain() })));
    }

    #[test]
    fn on_test_key_down_with_a_composition() {
        let c0 = cfg(0);
        for vk in [0x41, 0x31, 0x20, 0x0D, 0x08, 0x2E, 0x1B, 0x25, 0x27, 0x26, 0x28, 0x24, 0x23, 0x09, 0xBC] {
            assert!(may_eat(&c0, true, false, key(vk, plain())), "vk {vk:#x}");
        }
        assert!(may_eat(&c0, true, false, key(0x41, Mods { ctrl: true, ..plain() })));
    }

    #[test]
    fn on_test_key_down_with_a_window_open() {
        let c0 = cfg(0);
        // The keys of rules 3v-8, with a window open.
        for vk in [0x31, 0x39, 0x28, 0x26, 0x25, 0x27, 0x20, 0x0D, 0x1B, 0x08] {
            assert!(may_eat(&c0, false, true, map_key(vk, plain(), true).unwrap()), "vk {vk:#x}");
        }
        for vk in [0x21, 0x22] {
            assert!(may_eat(&c0, false, true, map_key(vk, plain(), true).unwrap()), "page key {vk:#x}");
        }
    }

    #[test]
    fn on_test_key_down_in_scheme_1_with_an_empty_composition() {
        let c0 = cfg(0);
        let c1 = cfg(1);
        let c1_no_en = ClientConfig { english: false, ..c1 };
        let shift = Mods { shift: true, ..plain() };
        let ctrl = Mods { ctrl: true, ..plain() };
        // In scheme 1, ALL 21 Shift+<symbol> keys pass through in S0 (even with punct_layout=1 or half_punct_mask=ALL);
        // in scheme 0, the 13 SHIFT_PUNCT keys are still eaten.
        let shift_13 = [0xBC, 0xBE, 0xBF, 0x31, 0xBA, 0xDC, 0xBB, 0xDB, 0xDD, 0x39, 0x30, 0xC0, 0xDE];
        for vk in shift_13 {
            assert!(may_eat(&c0, false, false, key(vk, shift)), "scheme 0, Shift+vk {vk:#x}");
            assert!(!may_eat(&c1, false, false, key(vk, shift)), "scheme 1, Shift+vk {vk:#x}");
        }
        for vk in (0x32..=0x38).chain([0xBD]) {
            assert!(!may_eat(&c0, false, false, key(vk, shift)), "scheme 0 baseline, Shift+vk {vk:#x}");
            assert!(!may_eat(&c1, false, false, key(vk, shift)), "scheme 1, Shift+vk {vk:#x}");
        }
        // In scheme 1, the 6 plain non-Zhuyin/non-tone symbol keys ([ ] \ ' = `) pass through in S0 on Standard;
        // in scheme 0 they are eaten. Plain Zhuyin keys (such as a, 1, ,) remain eaten in both.
        for vk in [0xDB, 0xDD, 0xDC, 0xDE, 0xBB, 0xC0] {
            assert!(may_eat(&c0, false, false, key(vk, plain())), "scheme 0 plain vk {vk:#x} eaten");
            assert!(!may_eat(&c1, false, false, key(vk, plain())), "scheme 1 plain vk {vk:#x} passed through");
        }
        for vk in [0x41, 0x31, 0xBC, 0xBE, 0xBF, 0xBA, 0xBD] {
            assert!(may_eat(&c1, false, false, key(vk, plain())), "scheme 1 Zhuyin/tone vk {vk:#x} eaten");
        }
        // Ctrl+<symbol>: 6 active MS keys (, . ; ' [ ]) eaten in scheme 1, passed in scheme 0;
        // Ctrl+\ eaten in scheme 0, passed in scheme 1; all other 14 Ctrl keys passed in both.
        for vk in [0xBC, 0xBE, 0xBA, 0xDE, 0xDB, 0xDD] {
            assert!(!may_eat(&c0, false, false, key(vk, ctrl)), "scheme 0 Ctrl+vk {vk:#x} passed");
            assert!(may_eat(&c1, false, false, key(vk, ctrl)), "scheme 1 Ctrl+vk {vk:#x} eaten");
            assert!(!may_eat(&c1, false, false, key(vk, Mods { ctrl: true, shift: true, ..plain() })), "Ctrl+Shift+vk {vk:#x}");
            assert!(!may_eat(&c1, false, false, key(vk, Mods { ctrl: true, caps: true, ..plain() })), "Ctrl+Caps+vk {vk:#x}");
        }
        assert!(may_eat(&c0, false, false, key(0xDC, ctrl)) && !may_eat(&c1, false, false, key(0xDC, ctrl)), "Ctrl+\\ eaten only in scheme 0");
        for vk in (0x30..=0x39).chain([0xBF, 0xC0, 0xBD, 0xBB, 0x41, 0x20]) {
            assert!(!may_eat(&c0, false, false, key(vk, ctrl)), "scheme 0 inactive Ctrl+vk {vk:#x}");
            assert!(!may_eat(&c1, false, false, key(vk, ctrl)), "scheme 1 inactive Ctrl+vk {vk:#x}");
        }
        // Space, Shift+letter (without shadow), Enter and the like passed on.
        assert!(!may_eat(&c1_no_en, false, false, key(0x20, plain())) && !may_eat(&c1_no_en, false, false, key(0x41, shift)) && !may_eat(&c1_no_en, false, false, key(0x0D, plain())));
        // A scheme the host never sends is read as 0.
        let c2 = cfg(2);
        assert!(may_eat(&c2, false, false, key(0xBC, shift)) && !may_eat(&c2, false, false, key(0xBC, ctrl)));
    }

    #[test]
    fn a_composition_or_a_window_eats_every_mapped_key_in_both_schemes() {
        for scheme in [0u8, 1] {
            let c = cfg(scheme);
            for vk in [0x41, 0x31, 0x20, 0x0D, 0x08, 0x2E, 0x1B, 0x25, 0x27, 0x26, 0x28, 0x24, 0x23, 0x09, 0xBC] {
                assert!(may_eat(&c, true, false, key(vk, plain())) && may_eat(&c, false, true, key(vk, plain())), "scheme {scheme} vk {vk:#x}");
            }
            assert!(may_eat(&c, true, false, key(0x41, Mods { shift: true, ..plain() })));
            assert!(may_eat(&c, false, true, key(0xBC, Mods { ctrl: true, ..plain() })));
        }
    }

    #[test]
    fn without_a_connection_only_a_key_no_config_eats_is_refused() {
        let shift = Mods { shift: true, ..plain() };
        let ctrl = Mods { ctrl: true, ..plain() };
        assert!(may_eat_either(key(0x41, plain())));
        assert!(may_eat_either(key(0x35, plain())), "5 eaten on Standard");
        assert!(may_eat_either(key(0x41, shift)), "Shift+A..Z admitted so uncached thread connects to read cfg.english");
        assert!(may_eat_either(key(0xBC, shift)), "eaten in scheme 0 / half_punct");
        for vk in [0xBC, 0xBE, 0xBA, 0xDE, 0xDB, 0xDD] {
            assert!(may_eat_either(key(vk, ctrl)), "Ctrl+vk {vk:#x} eaten in scheme 1");
        }
        assert!(may_eat_either(key(0xDC, ctrl)), "Ctrl+\\ eaten in scheme 0");
        assert!(may_eat_either(key(0xBD, shift)), "Shift+- eaten when half_punct bit 11 set");
        assert!(may_eat_either(key(0x32, shift)), "Shift+2 eaten on McBopomofo / half_punct");
        for k in [
            key(0x20, plain()),
            key(0x0D, plain()),
            key(0x41, ctrl),
            key(0xBF, ctrl),
            key(0xC0, ctrl),
            key(0xBD, ctrl),
            key(0xBB, ctrl),
            key(0x31, ctrl),
            key(0x41, Mods { caps: true, ..plain() }),
        ] {
            assert!(!may_eat_either(k));
        }
    }

    #[test]
    fn eten_punct_layout_and_half_punct_rules() {
        let shift = Mods { shift: true, ..plain() };
        // ETen layout in S0 with no modifiers:
        // - scheme 0: 5 and 6 MUST return false; all other mapped chars (including [ ] \ ' = `) return true.
        // - scheme 1: 5, 6, and non-Zhuyin plain symbols [ ] \ ` return false; ' (ㄘ) and = (ㄦ) remain Zhuyin and return true.
        let eten0 = ClientConfig { layout: 1, ..cfg(0) };
        let eten1 = ClientConfig { layout: 1, ..cfg(1) };
        assert!(!may_eat(&eten0, false, false, key(0x35, plain())) && !may_eat(&eten0, false, false, key(0x36, plain())));
        assert!(!may_eat(&eten1, false, false, key(0x35, plain())) && !may_eat(&eten1, false, false, key(0x36, plain())));
        for vk in [0xDB, 0xDD, 0xDC, 0xC0] {
            assert!(may_eat(&eten0, false, false, key(vk, plain())), "ETen scheme 0 plain vk {vk:#x} eaten");
            assert!(!may_eat(&eten1, false, false, key(vk, plain())), "ETen scheme 1 plain vk {vk:#x} passed through");
        }
        for vk in [0xDE, 0xBB] {
            assert!(may_eat(&eten0, false, false, key(vk, plain())), "ETen scheme 0 Zhuyin vk {vk:#x} eaten");
            assert!(may_eat(&eten1, false, false, key(vk, plain())), "ETen scheme 1 Zhuyin vk {vk:#x} eaten");
        }
        for vk in (0x30..=0x39).filter(|&v| v != 0x35 && v != 0x36).chain(0x41..=0x5A).chain([0xBA, 0xBB, 0xBC, 0xBD, 0xBE, 0xBF, 0xDE]) {
            assert!(may_eat(&eten1, false, false, key(vk, plain())), "ETen scheme 1 S0 vk {vk:#x} eaten");
        }
        // Under key_scheme == 0 (Mac): McBopomofo punct_layout == 1 adds Shift+2..8; half_punct_mask eats masked keys.
        let mcb0 = ClientConfig { punct_layout: 1, ..cfg(0) };
        for vk in 0x32..=0x38 {
            assert!(!may_eat(&cfg(0), false, false, key(vk, shift)), "Mac Apple Shift+{vk:#x} passed");
            assert!(may_eat(&mcb0, false, false, key(vk, shift)), "Mac McBopomofo Shift+{vk:#x} eaten");
        }
        let hp_def0 = ClientConfig { half_punct_mask: shanjie_win_proto::settings::HALF_PUNCT_DEFAULT_MASK, ..cfg(0) };
        for vk in 0x32..=0x38 {
            assert!(may_eat(&hp_def0, false, false, key(vk, shift)), "Mac half_punct default Shift+{vk:#x}");
        }
        assert!(may_eat(&hp_def0, false, false, key(0xBD, shift)), "Mac half_punct default Shift+-");
        // Under key_scheme == 1 (MS): punct_layout and half_punct_mask do NOT apply in S0 (all Shift+<symbol> pass through).
        let ms_all = ClientConfig { punct_layout: 1, half_punct_mask: HALF_PUNCT_ALL_MASK, ..cfg(1) };
        for vk in (0x30..=0x39).chain([0xBA, 0xBB, 0xBC, 0xBD, 0xBE, 0xBF, 0xC0, 0xDB, 0xDC, 0xDD, 0xDE]) {
            assert!(!may_eat(&ms_all, false, false, key(vk, shift)), "scheme 1 ignores punct_layout/half_punct for Shift+{vk:#x}");
        }
    }

    #[test]
    fn entered_and_passive_prediction_rows_do_not_claim_page_keys() {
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
        // Passive vertical/horizontal prediction rows: page_keys_open is false.
        assert!(!page_keys_open(&base));
        assert!(map_key(0x21, plain(), page_keys_open(&base)).is_none());
        assert!(map_key(0x22, plain(), page_keys_open(&base)).is_none());

        // Entered vertical prediction row (candidate_vertical == 2, candidate_selected == 0): STILL false!
        let entered_v = shanjie_win_proto::Out { candidate_selected: 0, ..base.clone() };
        assert!(!page_keys_open(&entered_v));
        assert!(map_key(0x21, plain(), page_keys_open(&entered_v)).is_none());
        assert!(map_key(0x22, plain(), page_keys_open(&entered_v)).is_none());
        // Entered prediction row still maps and eats arrow/digit/enter keys.
        assert!(may_eat(&cfg(1), true, true, map_key(0x28, plain(), page_keys_open(&entered_v)).unwrap()));

        // Normal vertical candidate window (candidate_vertical == 1, candidate_selected == 0): true!
        let win = shanjie_win_proto::Out { candidate_vertical: 1, candidate_selected: 0, ..base.clone() };
        assert!(page_keys_open(&win));
        assert!(map_key(0x21, plain(), page_keys_open(&win)).is_some());
        assert!(map_key(0x22, plain(), page_keys_open(&win)).is_some());

        // Vertical 3x9 expanded candidate window (candidate_vertical == 1, candidate_columns == 3): true!
        let win_v3 = shanjie_win_proto::Out { candidate_vertical: 1, candidate_columns: 3, candidate_selected: 0, ..base.clone() };
        assert!(page_keys_open(&win_v3));
        assert!(map_key(0x21, plain(), page_keys_open(&win_v3)).is_some());
        assert!(map_key(0x22, plain(), page_keys_open(&win_v3)).is_some());

        // Horizontal 1x9 and 5x9 candidate windows (candidate_vertical == 0): MUST be false so PageUp/PageDown pass through!
        for cols in [0u8, 9] {
            let horiz = shanjie_win_proto::Out { candidate_vertical: 0, candidate_columns: cols, candidate_selected: 0, ..base.clone() };
            assert!(!page_keys_open(&horiz), "horizontal candidate window (cols={cols}) must not claim page keys");
            assert!(map_key(0x21, plain(), page_keys_open(&horiz)).is_none(), "VK_PRIOR passes through on horizontal cols={cols}");
            assert!(map_key(0x22, plain(), page_keys_open(&horiz)).is_none(), "VK_NEXT passes through on horizontal cols={cols}");
        }
    }

    #[test]
    fn ascii_mode_composing_translates_shifted_printable_ascii_and_preserves_modifiers() {
        let shift = Mods { shift: true, ..plain() };
        assert!(translate_ascii_composing(key(0x41, shift)) == Key { kind: KIND_CHAR, ch: b'A' as u32, modifiers: 0 });
        assert!(translate_ascii_composing(key(0x31, shift)) == Key { kind: KIND_CHAR, ch: b'!' as u32, modifiers: 0 });
        assert!(translate_ascii_composing(key(0x32, shift)) == Key { kind: KIND_CHAR, ch: b'@' as u32, modifiers: 0 });
        assert!(translate_ascii_composing(key(0xBD, shift)) == Key { kind: KIND_CHAR, ch: b'_' as u32, modifiers: 0 });
        assert!(translate_ascii_composing(key(0xBA, shift)) == Key { kind: KIND_CHAR, ch: b':' as u32, modifiers: 0 });
        assert!(translate_ascii_composing(key(0x41, plain())) == Key { kind: KIND_CHAR, ch: b'a' as u32, modifiers: 0 });
        // Ctrl / Caps Lock / non-char keys keep their original modifiers and kind.
        let ctrl_a = key(0x41, Mods { ctrl: true, ..plain() });
        assert_eq!(translate_ascii_composing(ctrl_a).modifiers, MOD_CONTROL);
        let caps_a = key(0x41, Mods { caps: true, ..plain() });
        assert_eq!(translate_ascii_composing(caps_a).modifiers, MOD_CAPS);
        let space = key(0x20, plain());
        assert_eq!(translate_ascii_composing(space).kind, 2);
    }

    #[test]
    fn on_test_key_down_refuses_capslock_even_while_composing_or_window_open() {
        let caps = Mods { caps: true, ..plain() };
        let caps_shift = Mods { caps: true, shift: true, ..plain() };
        for scheme in [0u8, 1] {
            let c = cfg(scheme);
            for (composing, window) in [(false, false), (true, false), (true, true), (false, true)] {
                for vk in [0x41u32, 0x5A, 0x32, 0xBD, 0xBA, 0x20, 0x0D] {
                    assert!(!may_eat(&c, composing, window, key(vk, caps)), "scheme={scheme} comp={composing} win={window} Caps+vk {vk:#x}");
                    assert!(
                        !may_eat(&c, composing, window, key(vk, caps_shift)),
                        "scheme={scheme} comp={composing} win={window} Caps+Shift+vk {vk:#x}"
                    );
                }
            }
        }
    }

    #[test]
    fn passthrough_ascii_maps_us_physical_keys_and_rejects_non_printable_or_system_mods() {
        let shift = Mods { shift: true, ..plain() };
        let caps = Mods { caps: true, ..plain() };
        let caps_shift = Mods { caps: true, shift: true, ..plain() };

        // Letters A..Z: Shift ^ Caps controls case.
        for vk in 0x41..=0x5A {
            let upper = char::from_u32(vk).unwrap();
            let lower = char::from_u32(vk + 0x20).unwrap();
            assert_eq!(passthrough_ascii(vk, plain()), Some(lower), "plain {vk:#x}");
            assert_eq!(passthrough_ascii(vk, shift), Some(upper), "Shift {vk:#x}");
            assert_eq!(passthrough_ascii(vk, caps), Some(upper), "CapsLock {vk:#x}");
            assert_eq!(passthrough_ascii(vk, caps_shift), Some(lower), "CapsLock+Shift {vk:#x}");
        }

        // Digits 0..9: Shift maps to US symbols; CapsLock does NOT shift digits.
        let shifted_digits = [
            (0x30, '0', ')'),
            (0x31, '1', '!'),
            (0x32, '2', '@'),
            (0x33, '3', '#'),
            (0x34, '4', '$'),
            (0x35, '5', '%'),
            (0x36, '6', '^'),
            (0x37, '7', '&'),
            (0x38, '8', '*'),
            (0x39, '9', '('),
        ];
        for (vk, base, shifted) in shifted_digits {
            assert_eq!(passthrough_ascii(vk, plain()), Some(base), "plain digit {vk:#x}");
            assert_eq!(passthrough_ascii(vk, caps), Some(base), "CapsLock digit {vk:#x}");
            assert_eq!(passthrough_ascii(vk, shift), Some(shifted), "Shift digit {vk:#x}");
            assert_eq!(passthrough_ascii(vk, caps_shift), Some(shifted), "CapsLock+Shift digit {vk:#x}");
        }

        // All 11 US OEM keys: Shift maps to US shifted symbol; CapsLock does NOT shift OEM.
        let oem_cases = [
            (0xBA, ';', ':'),
            (0xBF, '/', '?'),
            (0xC0, '`', '~'),
            (0xDB, '[', '{'),
            (0xDC, '\\', '|'),
            (0xDD, ']', '}'),
            (0xDE, '\'', '"'),
            (0xBB, '=', '+'),
            (0xBD, '-', '_'),
            (0xBC, ',', '<'),
            (0xBE, '.', '>'),
        ];
        for (vk, base, shifted) in oem_cases {
            assert_eq!(passthrough_ascii(vk, plain()), Some(base), "plain OEM {vk:#x}");
            assert_eq!(passthrough_ascii(vk, caps), Some(base), "CapsLock OEM {vk:#x}");
            assert_eq!(passthrough_ascii(vk, shift), Some(shifted), "Shift OEM {vk:#x}");
            assert_eq!(passthrough_ascii(vk, caps_shift), Some(shifted), "CapsLock+Shift OEM {vk:#x}");
        }

        // Space (including CapsLock+Space and Shift+Space).
        for m in [plain(), shift, caps, caps_shift] {
            assert_eq!(passthrough_ascii(0x20, m), Some(' '));
        }

        // Ctrl, Alt, Win combinations must always return None.
        for vk in [0x41, 0x32, 0xBD, 0xBA, 0x20] {
            for m in [
                Mods { ctrl: true, ..plain() },
                Mods { ctrl: true, shift: true, ..plain() },
                Mods { alt: true, ..plain() },
                Mods { win: true, ..plain() },
                Mods { ctrl: true, alt: true, ..plain() },
            ] {
                assert_eq!(passthrough_ascii(vk, m), None, "sys mod vk {vk:#x}");
            }
        }

        // Non-printable special, navigation, modifier, numpad, and function keys must return None.
        let non_printable = [
            0x0D, // VK_RETURN
            0x1B, // VK_ESCAPE
            0x09, // VK_TAB
            0x08, // VK_BACK
            0x2E, // VK_DELETE
            0x25, 0x26, 0x27, 0x28, // arrows
            0x24, 0x23, // Home, End
            0x21, 0x22, // PageUp, PageDown
            0x10, 0x11, 0x12, 0x14, // Shift, Ctrl, Alt, CapsLock
            0x60, 0x6B, // Numpad0, Add
            0x70, 0x7B, // F1, F12
            0xE5, 0x00, // VK_PROCESSKEY, 0
        ];
        for vk in non_printable {
            for m in [plain(), shift, caps] {
                assert_eq!(passthrough_ascii(vk, m), None, "non-printable vk {vk:#x}");
            }
        }
    }
}
