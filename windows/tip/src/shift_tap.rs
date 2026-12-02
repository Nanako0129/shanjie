//! Lone Shift tap state machine (docs/spec/keys-and-composition.md §9.1; WIN-W3 §1.2).
//!
//! Pure state machine compiled and unit-tested on every platform. On Windows, small Win32 helpers
//! distinguish `VK_LSHIFT` / `VK_RSHIFT` via `MapVirtualKeyW(sc, MAPVK_VSC_TO_VK_EX)` and read
//! modifier/mouse/Caps Lock state at both press and release.
#![cfg_attr(not(windows), allow(dead_code))]

/// Maximum press-to-release duration (milliseconds) that counts as a lone Shift tap.
pub const SHIFT_TAP_MAX_MS: u64 = 500;

/// Physical side of a Shift key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShiftSide {
    Left,
    Right,
}

/// Returns whether `side` is allowed to toggle under `ClientConfig.shift_side`
/// (`0` both / `1` right / `2` left).
pub fn side_allowed(cfg_shift_side: u8, side: ShiftSide) -> bool {
    match cfg_shift_side {
        1 => side == ShiftSide::Right,
        2 => side == ShiftSide::Left,
        _ => true,
    }
}

/// Modifier, toggle, and mouse-button state sampled at Shift press and release.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShiftEnv {
    /// Ctrl, Alt, or Win key currently down.
    pub other_mods: bool,
    /// Caps Lock toggle is currently on (`GetKeyState(VK_CAPITAL) & 1 != 0`).
    pub caps_lock: bool,
    /// Any mouse button (`VK_LBUTTON`, `VK_RBUTTON`, `VK_MBUTTON`) currently down.
    pub mouse_down: bool,
    /// Left Shift currently down.
    pub left_down: bool,
    /// Right Shift currently down.
    pub right_down: bool,
}

#[derive(Clone, Copy)]
struct Press {
    side: ShiftSide,
    at_ms: u64,
    other_down: bool,
    spoiled: bool,
}

/// Resolves Shift side on key-down (`OnTestKeyDown`):
/// - When `msg_side` is `Some(side)` (`VK_LSHIFT`/`VK_RSHIFT` or `sc != 0` via `MapVirtualKeyW`), it is strictly authoritative.
/// - Only when `vk == VK_SHIFT` and `sc == 0` (`zero_sc == true`), falls back to `env.left_down ^ env.right_down`.
pub fn resolve_down_side(msg_side: Option<ShiftSide>, zero_sc: bool, env: ShiftEnv) -> Option<ShiftSide> {
    if msg_side.is_some() {
        return msg_side;
    }
    if !zero_sc {
        return None;
    }
    match (env.left_down, env.right_down) {
        (true, false) => Some(ShiftSide::Left),
        (false, true) => Some(ShiftSide::Right),
        _ => None,
    }
}

/// Tracks whether a Shift press-and-release sequence is a clean lone tap.
#[derive(Default)]
pub struct ShiftTap {
    press: Option<Press>,
}

impl ShiftTap {
    /// Marks any in-progress Shift press as interrupted (non-Shift key down, focus loss, etc.).
    pub fn interrupt(&mut self) {
        self.press = None;
    }

    /// Resolves Shift side on key-up (`OnTestKeyUp`):
    /// - When `msg_side` is `Some(side)` (`VK_LSHIFT`/`VK_RSHIFT` or `sc != 0` via `MapVirtualKeyW`), it is strictly authoritative.
    /// - Only when `vk == VK_SHIFT` and `sc == 0` (`zero_sc == true`), falls back to the recorded press side iff neither Shift is down.
    pub fn resolve_up_side(&self, msg_side: Option<ShiftSide>, zero_sc: bool, env: ShiftEnv) -> Option<ShiftSide> {
        if msg_side.is_some() {
            return msg_side;
        }
        if !zero_sc || env.left_down || env.right_down {
            return None;
        }
        self.press.map(|p| p.side)
    }

    /// Observes a Shift key-down event (`OnTestKeyDown`).
    /// Auto-repeats (`is_repeat`, bit 30 of `lParam`) and duplicate `OnTestKeyDown` notifications
    /// for the same Shift side (observed on Windows 11 TSF with bit 30 == 0) preserve the original
    /// press timestamp while propagating any new `bad_env`. True Left+Right overlap spoils the press.
    pub fn on_shift_down(&mut self, side: ShiftSide, is_repeat: bool, env: ShiftEnv, now_ms: u64) {
        let other_down = match side {
            ShiftSide::Left => env.right_down,
            ShiftSide::Right => env.left_down,
        };
        let bad_env = env.other_mods || env.caps_lock || env.mouse_down || other_down;
        if is_repeat {
            if let Some(p) = &mut self.press {
                if bad_env {
                    p.spoiled = true;
                }
            }
            return;
        }
        if let Some(p) = &mut self.press {
            if p.side != side {
                // Two Shift keys overlapped while pressed: spoil so neither release triggers.
                p.spoiled = true;
            } else if bad_env {
                // Duplicate OnTestKeyDown for the same side: keep original at_ms, propagate bad_env.
                p.spoiled = true;
            }
            return;
        }
        self.press = Some(Press {
            side,
            at_ms: now_ms,
            other_down,
            spoiled: bad_env,
        });
    }

    /// Observes a Shift key-up event (`OnTestKeyUp`).
    /// Returns `Some(side)` iff the press-and-release was a clean lone tap within `SHIFT_TAP_MAX_MS`.
    pub fn on_shift_up(&mut self, side: ShiftSide, env: ShiftEnv, now_ms: u64) -> Option<ShiftSide> {
        let p = self.press.take()?;
        if p.side != side || p.spoiled {
            return None;
        }
        let other_down = match side {
            ShiftSide::Left => env.right_down,
            ShiftSide::Right => env.left_down,
        };
        if p.other_down != other_down || other_down {
            return None;
        }
        if env.other_mods || env.caps_lock || env.mouse_down {
            return None;
        }
        if now_ms.saturating_sub(p.at_ms) > SHIFT_TAP_MAX_MS {
            return None;
        }
        Some(side)
    }
}

/// Extracts the hardware scan code byte (bits 16..23) from Win32 `lParam`.
pub fn scancode_from_lparam(lparam: isize) -> u32 {
    ((lparam as u32) >> 16) & 0xFF
}

#[cfg(windows)]
mod win {
    use super::{scancode_from_lparam, ShiftEnv, ShiftSide};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, MapVirtualKeyW, MAPVK_VSC_TO_VK_EX, VK_CAPITAL, VK_CONTROL, VK_LBUTTON, VK_LSHIFT, VK_LWIN, VK_MBUTTON, VK_MENU, VK_RBUTTON, VK_RSHIFT, VK_RWIN, VK_SHIFT,
    };

    /// Returns `true` when `vk` is `VK_SHIFT`, `VK_LSHIFT`, or `VK_RSHIFT`.
    pub fn is_shift_vk(vk: u32) -> bool {
        vk == u32::from(VK_SHIFT.0) || vk == u32::from(VK_LSHIFT.0) || vk == u32::from(VK_RSHIFT.0)
    }

    /// Distinguishes `ShiftSide::Left` vs `ShiftSide::Right` from `wParam` and `lParam` scan code.
    pub fn shift_side_from_msg(vk: u32, lparam: isize) -> Option<ShiftSide> {
        if vk == u32::from(VK_LSHIFT.0) {
            return Some(ShiftSide::Left);
        }
        if vk == u32::from(VK_RSHIFT.0) {
            return Some(ShiftSide::Right);
        }
        if vk != u32::from(VK_SHIFT.0) {
            return None;
        }
        let sc = scancode_from_lparam(lparam);
        if sc == 0 {
            return None;
        }
        // SAFETY: plain user32 stateless scan-code lookup.
        let mapped = unsafe { MapVirtualKeyW(sc, MAPVK_VSC_TO_VK_EX) };
        if mapped == u32::from(VK_LSHIFT.0) {
            Some(ShiftSide::Left)
        } else if mapped == u32::from(VK_RSHIFT.0) {
            Some(ShiftSide::Right)
        } else {
            None
        }
    }

    /// Returns `true` when `vk == VK_SHIFT` and `lParam` omits the scan code (`sc == 0`).
    pub fn is_zero_scancode_shift(vk: u32, lparam: isize) -> bool {
        vk == u32::from(VK_SHIFT.0) && scancode_from_lparam(lparam) == 0
    }

    /// Returns `true` if bit 30 (previous key state = down) is set in `lParam`.
    pub fn is_repeat_lparam(lparam: isize) -> bool {
        ((lparam as u32) & (1 << 30)) != 0
    }

    fn key_down(vk: u16) -> bool {
        // SAFETY: plain GetKeyState query.
        unsafe { GetKeyState(i32::from(vk)) < 0 }
    }

    /// Reads live modifier, Caps Lock, mouse-button, and left/right Shift states.
    pub fn read_env() -> ShiftEnv {
        // SAFETY: plain GetKeyState query; bit 0 is toggle state.
        let caps_lock = unsafe { GetKeyState(i32::from(VK_CAPITAL.0)) } & 1 != 0;
        ShiftEnv {
            other_mods: key_down(VK_CONTROL.0) || key_down(VK_MENU.0) || key_down(VK_LWIN.0) || key_down(VK_RWIN.0),
            caps_lock,
            mouse_down: key_down(VK_LBUTTON.0) || key_down(VK_RBUTTON.0) || key_down(VK_MBUTTON.0),
            left_down: key_down(VK_LSHIFT.0),
            right_down: key_down(VK_RSHIFT.0),
        }
    }
}

#[cfg(windows)]
pub use win::{is_repeat_lparam, is_shift_vk, is_zero_scancode_shift, read_env, shift_side_from_msg};

#[cfg(test)]
mod tests {
    use super::*;

    fn env_left() -> ShiftEnv {
        ShiftEnv { left_down: true, ..Default::default() }
    }
    fn env_right() -> ShiftEnv {
        ShiftEnv { right_down: true, ..Default::default() }
    }
    fn env_up() -> ShiftEnv {
        ShiftEnv::default()
    }

    #[test]
    fn side_filter_matches_w1_schema() {
        assert!(side_allowed(0, ShiftSide::Left) && side_allowed(0, ShiftSide::Right));
        assert!(!side_allowed(1, ShiftSide::Left) && side_allowed(1, ShiftSide::Right));
        assert!(side_allowed(2, ShiftSide::Left) && !side_allowed(2, ShiftSide::Right));
        assert!(side_allowed(9, ShiftSide::Left) && side_allowed(9, ShiftSide::Right));
    }

    #[test]
    fn clean_tap_within_500ms_triggers_and_over_500ms_does_not() {
        let mut st = ShiftTap::default();
        st.on_shift_down(ShiftSide::Left, false, env_left(), 1000);
        assert_eq!(st.on_shift_up(ShiftSide::Left, env_up(), 1500), Some(ShiftSide::Left));

        st.on_shift_down(ShiftSide::Right, false, env_right(), 2000);
        assert_eq!(st.on_shift_up(ShiftSide::Right, env_up(), 2501), None);

        // Next clean tap recovers.
        st.on_shift_down(ShiftSide::Right, false, env_right(), 3000);
        assert_eq!(st.on_shift_up(ShiftSide::Right, env_up(), 3100), Some(ShiftSide::Right));
    }

    #[test]
    fn auto_repeat_does_not_reset_press_timestamp() {
        let mut st = ShiftTap::default();
        st.on_shift_down(ShiftSide::Left, false, env_left(), 1000);
        st.on_shift_down(ShiftSide::Left, true, env_left(), 1450);
        assert_eq!(st.on_shift_up(ShiftSide::Left, env_up(), 1550), None);

        // Repeat with no prior press does not fabricate a press.
        st.on_shift_down(ShiftSide::Left, true, env_left(), 2000);
        assert_eq!(st.on_shift_up(ShiftSide::Left, env_up(), 2050), None);
    }

    #[test]
    fn non_shift_key_or_focus_loss_interrupts_tap() {
        let mut st = ShiftTap::default();
        for _ in 0..4 {
            // Covers Shift+Arrow / Shift+2 / Shift+Space / Shift+Delete / focus loss.
            st.on_shift_down(ShiftSide::Left, false, env_left(), 1000);
            st.interrupt();
            assert_eq!(st.on_shift_up(ShiftSide::Left, env_up(), 1050), None);
        }
    }

    #[test]
    fn modifiers_caps_lock_and_mouse_at_press_or_release_reject_tap() {
        let mut st = ShiftTap::default();
        let bad_envs = [
            ShiftEnv { other_mods: true, left_down: true, ..Default::default() },
            ShiftEnv { caps_lock: true, left_down: true, ..Default::default() },
            ShiftEnv { mouse_down: true, left_down: true, ..Default::default() },
        ];
        // Rejected when present at press (even if cleared before release).
        for bad in bad_envs {
            st.on_shift_down(ShiftSide::Left, false, bad, 1000);
            assert_eq!(st.on_shift_up(ShiftSide::Left, env_up(), 1050), None);
        }
        // Rejected when present at release (even if clean at press).
        for bad in [
            ShiftEnv { other_mods: true, ..Default::default() },
            ShiftEnv { caps_lock: true, ..Default::default() },
            ShiftEnv { mouse_down: true, ..Default::default() },
        ] {
            st.on_shift_down(ShiftSide::Left, false, env_left(), 1000);
            assert_eq!(st.on_shift_up(ShiftSide::Left, bad, 1050), None);
        }
    }

    #[test]
    fn overlapping_left_and_right_shift_never_triggers_in_either_release_order() {
        let mut st = ShiftTap::default();
        let both = ShiftEnv { left_down: true, right_down: true, ..Default::default() };

        // Order 1: L down -> R down -> L up -> R up.
        st.on_shift_down(ShiftSide::Left, false, env_left(), 1000);
        st.on_shift_down(ShiftSide::Right, false, both, 1050);
        assert_eq!(st.on_shift_up(ShiftSide::Left, env_right(), 1100), None);
        assert_eq!(st.on_shift_up(ShiftSide::Right, env_up(), 1120), None);

        // Order 2: L down -> R down -> R up -> L up.
        st.on_shift_down(ShiftSide::Left, false, env_left(), 2000);
        st.on_shift_down(ShiftSide::Right, false, both, 2050);
        assert_eq!(st.on_shift_up(ShiftSide::Right, env_left(), 2100), None);
        assert_eq!(st.on_shift_up(ShiftSide::Left, env_up(), 2120), None);

        // Pre-held other Shift before press also rejects.
        st.on_shift_down(ShiftSide::Right, false, both, 3000);
        assert_eq!(st.on_shift_up(ShiftSide::Right, env_left(), 3050), None);

        // Clean single tap afterwards still works.
        st.on_shift_down(ShiftSide::Left, false, env_left(), 4000);
        assert_eq!(st.on_shift_up(ShiftSide::Left, env_up(), 4050), Some(ShiftSide::Left));
    }

    #[test]
    fn release_without_press_never_triggers() {
        let mut st = ShiftTap::default();
        assert_eq!(st.on_shift_up(ShiftSide::Left, env_up(), 100), None);
        assert_eq!(st.on_shift_up(ShiftSide::Right, env_up(), 100), None);
    }

    #[test]
    fn duplicate_on_test_key_down_same_side_still_triggers_and_preserves_timestamp_and_bad_env() {
        // Win11 TSF (RichEditD2DPT) can call OnTestKeyDown twice for the same Shift press with bit 30 == 0.
        let mut st = ShiftTap::default();
        st.on_shift_down(ShiftSide::Left, false, env_left(), 1000);
        st.on_shift_down(ShiftSide::Left, false, env_left(), 1010);
        assert_eq!(st.on_shift_up(ShiftSide::Left, env_up(), 1100), Some(ShiftSide::Left));

        st.on_shift_down(ShiftSide::Right, false, env_right(), 2000);
        st.on_shift_down(ShiftSide::Right, false, env_right(), 2020);
        assert_eq!(st.on_shift_up(ShiftSide::Right, env_up(), 2100), Some(ShiftSide::Right));

        // Duplicate down must preserve the ORIGINAL at_ms (so > 500 ms from 1st press still rejects).
        st.on_shift_down(ShiftSide::Left, false, env_left(), 3000);
        st.on_shift_down(ShiftSide::Left, false, env_left(), 3450);
        assert_eq!(st.on_shift_up(ShiftSide::Left, env_up(), 3501), None);

        // Duplicate down with bad_env (modifier / caps / mouse / other_down) on 2nd call still spoils.
        for bad in [
            ShiftEnv { other_mods: true, left_down: true, ..Default::default() },
            ShiftEnv { caps_lock: true, left_down: true, ..Default::default() },
            ShiftEnv { mouse_down: true, left_down: true, ..Default::default() },
            ShiftEnv { left_down: true, right_down: true, ..Default::default() },
        ] {
            st.on_shift_down(ShiftSide::Left, false, env_left(), 4000);
            st.on_shift_down(ShiftSide::Left, false, bad, 4010);
            assert_eq!(st.on_shift_up(ShiftSide::Left, env_up(), 4050), None);
        }
    }

    #[test]
    fn zero_scancode_fallback_works_only_when_zero_sc_and_keeps_sc_authoritative() {
        let mut st = ShiftTap::default();
        let both = ShiftEnv { left_down: true, right_down: true, ..Default::default() };

        // sc != 0 (msg_side = Some) is strictly authoritative regardless of zero_sc or env.
        assert_eq!(resolve_down_side(Some(ShiftSide::Right), false, env_left()), Some(ShiftSide::Right));
        assert_eq!(st.resolve_up_side(Some(ShiftSide::Left), false, env_right()), Some(ShiftSide::Left));

        // sc != 0 with unmapped scan code (msg_side = None, zero_sc = false) NEVER falls back.
        assert_eq!(resolve_down_side(None, false, env_left()), None);
        st.on_shift_down(ShiftSide::Left, false, env_left(), 1000);
        assert_eq!(st.resolve_up_side(None, false, env_up()), None);
        st.interrupt();

        // sc == 0 (msg_side = None, zero_sc = true) falls back cleanly on single-side down & all-up.
        let down_side = resolve_down_side(None, true, env_right()).unwrap();
        assert_eq!(down_side, ShiftSide::Right);
        st.on_shift_down(down_side, false, env_right(), 2000);
        // Duplicate sc == 0 down on same side preserves press.
        let dup_side = resolve_down_side(None, true, env_right()).unwrap();
        st.on_shift_down(dup_side, false, env_right(), 2010);
        // If a Shift is still down on release, sc == 0 up refuses.
        assert_eq!(st.resolve_up_side(None, true, env_right()), None);
        // Once all Shifts are up, sc == 0 up resolves to recorded press side and triggers.
        let up_side = st.resolve_up_side(None, true, env_up()).unwrap();
        assert_eq!(up_side, ShiftSide::Right);
        assert_eq!(st.on_shift_up(up_side, env_up(), 2100), Some(ShiftSide::Right));

        // After press consumed, sc == 0 up returns None.
        assert_eq!(st.resolve_up_side(None, true, env_up()), None);

        // sc == 0 with both Shifts down or neither Shift down rejects on down.
        assert_eq!(resolve_down_side(None, true, both), None);
        assert_eq!(resolve_down_side(None, true, env_up()), None);
    }

    #[test]
    fn direct_keydown_keyup_and_duplicate_test_plus_key_callbacks_toggle_once() {
        // Maps lParam hardware scan codes (LShift = 0x2A, RShift = 0x36) to ShiftSide.
        let sc_side = |lp: isize| match scancode_from_lparam(lp) {
            0x2A => Some(ShiftSide::Left),
            0x36 => Some(ShiftSide::Right),
            _ => None,
        };
        let mut st = ShiftTap::default();

        // 1. Direct OnKeyDown -> OnKeyUp (Win11 RichEditD2DPT path, zero OnTestKeyDown/OnTestKeyUp) for LShift (sc=0x2A) and RShift (sc=0x36).
        let l_down = resolve_down_side(sc_side(0x002A_0001), false, env_left()).unwrap();
        st.on_shift_down(l_down, false, env_left(), 1000);
        let l_up = st.resolve_up_side(sc_side(0xC02A_0001u32 as i32 as isize), false, env_up()).unwrap();
        assert_eq!(st.on_shift_up(l_up, env_up(), 1080), Some(ShiftSide::Left));

        let r_down = resolve_down_side(sc_side(0x0036_0001), false, env_right()).unwrap();
        st.on_shift_down(r_down, false, env_right(), 2000);
        let r_up = st.resolve_up_side(sc_side(0xC036_0001u32 as i32 as isize), false, env_up()).unwrap();
        assert_eq!(st.on_shift_up(r_up, env_up(), 2080), Some(ShiftSide::Right));

        // 2. Duplicate OnTestKeyDown + OnKeyDown followed by OnTestKeyUp + OnKeyUp toggles EXACTLY ONCE.
        st.on_shift_down(ShiftSide::Left, false, env_left(), 3000); // OnTestKeyDown
        st.on_shift_down(ShiftSide::Left, false, env_left(), 3005); // OnKeyDown
        assert_eq!(st.on_shift_up(ShiftSide::Left, env_up(), 3090), Some(ShiftSide::Left)); // OnTestKeyUp
        assert_eq!(st.on_shift_up(ShiftSide::Left, env_up(), 3095), None); // OnKeyUp: already consumed, no double-toggle

        // Also with zero scan code on duplicate up: press was consumed, so 2nd resolve_up_side + on_shift_up is None.
        st.on_shift_down(ShiftSide::Right, false, env_right(), 4000);
        st.on_shift_down(ShiftSide::Right, false, env_right(), 4005);
        assert_eq!(st.on_shift_up(ShiftSide::Right, env_up(), 4090), Some(ShiftSide::Right));
        assert_eq!(st.resolve_up_side(None, true, env_up()), None);

        // 3. Non-Shift OnKeyDown interrupts an in-progress Shift press even when OnTestKeyDown was never called.
        st.on_shift_down(ShiftSide::Left, false, env_left(), 5000); // OnKeyDown(Shift)
        st.interrupt(); // OnKeyDown(non-Shift)
        assert_eq!(st.on_shift_up(ShiftSide::Left, env_up(), 5050), None); // OnKeyUp(Shift)
    }
}
