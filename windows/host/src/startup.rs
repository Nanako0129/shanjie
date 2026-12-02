//! The resident host's command line and its identity-dependent settings path, apart from the Windows code so they are tested on every platform.
use shanjie_win_proto::ids::IDS;

/// Exit codes of the host that the portable modules use (numbers only, R2); the others are in `server`.
/// The engine lock or the rerank lock is poisoned.
pub const EXIT_POISONED: i32 = 6;
/// The rerank thread could not be started, or ended (it never returns: a panic).
pub const EXIT_RERANK: i32 = 9;
/// The prediction thread could not be started, or ended (it never returns: a panic).
pub const EXIT_PRED: i32 = 10;

pub fn exit(code: i32) -> ! {
    std::process::exit(code)
}

/// `HKCU\<this build's settings key>\Rerank` (a DWORD, read like `KeyScheme`: `rc` is the return code of `RegGetValueW` with `RRF_RT_REG_DWORD`, `data` the value): whether the
/// host turns the semantic rerank on, and where that came from (event 76): 0 no value, 1 a valid value (0 or 1), 2 an invalid one. Only a readable DWORD 0 turns it
/// off; no value, a value of another type, any other error and any other number are "on" (docs/spec/windows-tip.md §5.2).
pub fn rerank_from(rc: u32, data: u32) -> (bool, u64) {
    const ERROR_SUCCESS: u32 = 0;
    const ERROR_FILE_NOT_FOUND: u32 = 2;
    const ERROR_PATH_NOT_FOUND: u32 = 3;
    match rc {
        ERROR_SUCCESS if data <= 1 => (data == 1, 1),
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => (true, 0),
        _ => (true, 2),
    }
}

/// How the host was started (docs/spec/windows-tip.md §5.2).
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Launch {
    /// Started by the text service DLL (`--resident`), or by anything else: no check before the start.
    Resident,
    /// Started at logon by the installer's Run value (`--resident --logon`): ends at once unless this build's profile is enabled for the user.
    Logon,
}

/// `args` is the command line without the program name. Exactly `["--resident", "--logon"]` is `Logon`; every other list, however long, in whatever
/// order and with whatever words, is `Resident`: an unknown argument never ends the process and nothing is printed.
pub fn parse_args(args: &[String]) -> Launch {
    match args {
        [a, b] if a == "--resident" && b == "--logon" => Launch::Logon,
        _ => Launch::Resident,
    }
}

/// The `HKCU` subkey the host reads `KeyScheme` and `Rerank` from: this build's settings key (`Software\shanjie-dev` or `Software\Shanjie`).
pub fn settings_subkey() -> &'static str {
    IDS.settings_key
}

/// `SECURITY_MANDATORY_MEDIUM_RID`, mirrored here so authorization predicates test on every platform.
pub const MEDIUM_RID: u32 = 0x2000;

/// Strict authorization gate for `T_GET_DIAG` (WIN-W1 §1.3, W1-02):
/// allows ONLY `!app_container && !restricted && !elevated && integrity == MEDIUM_RID` AND
/// verified OS PID image path matching `<install_dir>\shanjie-settings.exe`.
pub fn may_get_diag(app_container: bool, restricted: bool, elevated: bool, integrity: u32, image_is_settings: bool) -> bool {
    !app_container && !restricted && !elevated && integrity == MEDIUM_RID && image_is_settings
}

/// Self-contained authorization gate for `T_CLEAR_LEARNING` (WIN-W1 §1.2, WIN-W4 §1.2, F3):
/// allows ONLY `!app_container && !restricted && integrity >= MEDIUM_RID`.
pub fn may_clear_learning(app_container: bool, restricted: bool, integrity: u32) -> bool {
    !app_container && !restricted && integrity >= MEDIUM_RID
}

/// Allowed modifier bits from a TSF client (WIN-W4 §1.2, F2): `MOD_SHIFT (1) | MOD_CONTROL (2) | MOD_CAPS (16)`.
/// Strips `MOD_OPTION (4)`, `MOD_COMMAND (8)` and all unknown bits so no client can forge `MOD_COMMAND+Backspace`
/// to bypass `set_learning(0)` and call `forget_entry()`.
pub const ALLOWED_MODIFIERS: u32 = (1 << 0) | (1 << 1) | (1 << 4);

pub fn sanitize_modifiers(modifiers: u32) -> u32 {
    modifiers & ALLOWED_MODIFIERS
}

/// Per-key learning write authorization (WIN-W4 §1.2, F3, F7):
/// strictly plain Medium desktop client (`integrity == MEDIUM_RID && !app_container && !restricted && !elevated`).
/// Client-supplied `allow_learning` may only narrow this to `false`, never widen it.
pub fn may_learn_write(app_container: bool, restricted: bool, elevated: bool, integrity: u32) -> bool {
    integrity == MEDIUM_RID && !app_container && !restricted && !elevated
}

/// Per-key learning read authorization (WIN-W4 §1.2, F6):
/// Medium or higher, non-AppContainer, non-restricted (`integrity >= MEDIUM_RID && !app_container && !restricted`).
/// Low / AppContainer / Restricted receive `set_learning_read(0)` to prevent candidate-list side-channel probing.
pub fn may_learn_read(app_container: bool, restricted: bool, integrity: u32) -> bool {
    integrity >= MEDIUM_RID && !app_container && !restricted
}

fn fold_ascii(c: u16) -> u16 {
    if (u16::from(b'a')..=u16::from(b'z')).contains(&c) {
        c - 32
    } else {
        c
    }
}

/// ASCII case-insensitive UTF-16 path comparison (fails closed on any non-ASCII difference; same rule as `installer-ca`).
pub fn same_path(a: &[u16], b: &[u16]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| fold_ascii(*x) == fold_ascii(*y))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(a: &[&str]) -> Launch {
        parse_args(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn only_resident_logon_in_that_order_is_a_logon_start() {
        assert_eq!(parse(&["--resident", "--logon"]), Launch::Logon);
        assert_eq!(parse(&[]), Launch::Resident);
        assert_eq!(parse(&["--resident"]), Launch::Resident);
        assert_eq!(parse(&["--logon"]), Launch::Resident, "--logon alone");
        assert_eq!(parse(&["--logon", "--resident"]), Launch::Resident, "the other order");
        assert_eq!(parse(&["--resident", "--foo"]), Launch::Resident, "an unknown argument");
        assert_eq!(parse(&["--resident", "--logon", "--foo"]), Launch::Resident, "an extra argument after a logon start");
        assert_eq!(parse(&["--resident", "--LOGON"]), Launch::Resident, "case matters");
        assert_eq!(parse(&["", ""]), Launch::Resident);
    }

    /// docs/spec/windows-tip.md §5.2: only a DWORD 0 turns the rerank off.
    #[test]
    fn the_rerank_value_is_on_unless_it_is_a_dword_zero() {
        const ERROR_MORE_DATA: u32 = 234;
        const ERROR_UNSUPPORTED_TYPE: u32 = 1630;
        assert!(rerank_from(0, 0) == (false, 1), "a valid 0 turns it off");
        assert!(rerank_from(0, 1) == (true, 1), "a valid 1");
        for v in [2, 3, 255, 0x8000_0000, u32::MAX] {
            assert!(rerank_from(0, v) == (true, 2), "a DWORD other than 0 or 1 is on, invalid");
        }
        assert!(rerank_from(2, 0) == (true, 0) && rerank_from(3, 0) == (true, 0), "no value is on");
        for rc in [ERROR_MORE_DATA, ERROR_UNSUPPORTED_TYPE, 5, 87] {
            assert!(rerank_from(rc, 0) == (true, 2) && rerank_from(rc, 1) == (true, 2), "any other error is on, invalid");
        }
    }

    /// The path the host reads `KeyScheme` from is the identity table's, never a literal of its own.
    #[test]
    fn the_key_scheme_is_read_from_this_builds_settings_key() {
        assert_eq!(settings_subkey(), IDS.settings_key);
        assert_eq!(settings_subkey(), if cfg!(feature = "release-ids") { r"Software\Shanjie" } else { r"Software\shanjie-dev" });
    }

    #[test]
    fn get_diag_auth_allows_only_medium_plain_settings_exe() {
        const LOW_RID: u32 = 0x1000;
        const HIGH_RID: u32 = 0x3000;
        assert!(may_get_diag(false, false, false, MEDIUM_RID, true));
        assert!(!may_get_diag(false, false, false, MEDIUM_RID, false), "non-settings exe refused");
        assert!(!may_get_diag(true, false, false, MEDIUM_RID, true), "AppContainer refused");
        assert!(!may_get_diag(false, true, false, MEDIUM_RID, true), "restricted token refused");
        assert!(!may_get_diag(false, false, true, MEDIUM_RID, true), "elevated token refused");
        assert!(!may_get_diag(false, false, false, LOW_RID, true), "Low integrity refused");
        assert!(!may_get_diag(false, false, false, HIGH_RID, true), "High integrity refused");
    }

    #[test]
    fn clear_learning_auth_rejects_appcontainer_low_and_restricted() {
        const LOW_RID: u32 = 0x1000;
        const HIGH_RID: u32 = 0x3000;
        assert!(may_clear_learning(false, false, MEDIUM_RID));
        assert!(may_clear_learning(false, false, HIGH_RID));
        assert!(!may_clear_learning(true, false, MEDIUM_RID), "AppContainer refused");
        assert!(!may_clear_learning(false, true, MEDIUM_RID), "restricted token refused");
        assert!(!may_clear_learning(false, false, LOW_RID), "Low integrity refused");
        assert!(!may_clear_learning(false, false, 0), "Untrusted integrity refused");
    }

    #[test]
    fn modifier_allowlist_strips_command_option_and_unknown_bits() {
        const MOD_SHIFT: u32 = 1 << 0;
        const MOD_CONTROL: u32 = 1 << 1;
        const MOD_OPTION: u32 = 1 << 2;
        const MOD_COMMAND: u32 = 1 << 3;
        const MOD_CAPS: u32 = 1 << 4;
        assert_eq!(sanitize_modifiers(MOD_SHIFT | MOD_CONTROL | MOD_CAPS), MOD_SHIFT | MOD_CONTROL | MOD_CAPS);
        assert_eq!(sanitize_modifiers(MOD_COMMAND), 0, "MOD_COMMAND must be stripped");
        assert_eq!(sanitize_modifiers(MOD_OPTION), 0, "MOD_OPTION must be stripped");
        assert_eq!(sanitize_modifiers(u32::MAX), MOD_SHIFT | MOD_CONTROL | MOD_CAPS, "only allowlisted bits survive");
    }

    #[test]
    fn learn_write_and_read_auth_follow_token_hierarchy() {
        const LOW_RID: u32 = 0x1000;
        const HIGH_RID: u32 = 0x3000;
        // Plain Medium: read + write.
        assert!(may_learn_write(false, false, false, MEDIUM_RID));
        assert!(may_learn_read(false, false, MEDIUM_RID));
        // Elevated / High: read only, NO write (F7).
        assert!(!may_learn_write(false, false, true, MEDIUM_RID), "elevated Medium write refused");
        assert!(!may_learn_write(false, false, true, HIGH_RID), "elevated High write refused");
        assert!(!may_learn_write(false, false, false, HIGH_RID), "High IL write refused");
        assert!(may_learn_read(false, false, HIGH_RID), "High IL may read");
        // Low / AppContainer / Restricted: neither read nor write (F2, F3, F6).
        assert!(!may_learn_write(false, false, false, LOW_RID));
        assert!(!may_learn_read(false, false, LOW_RID));
        assert!(!may_learn_write(true, false, false, MEDIUM_RID));
        assert!(!may_learn_read(true, false, MEDIUM_RID));
        assert!(!may_learn_write(false, true, false, MEDIUM_RID));
        assert!(!may_learn_read(false, true, MEDIUM_RID));
    }
}
