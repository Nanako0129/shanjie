//! The resident host's command line and its identity-dependent settings path, apart from the Windows code so they are tested on every platform.
use shanjie_win_proto::ids::IDS;
use shanjie_win_proto::{ClientConfig, MenuAction};
use std::time::{Duration, Instant};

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

/// Authorization gate for `T_MENU_ACTION` (WIN-W12 S2):
/// allows ONLY `!app_container && !restricted && integrity >= MEDIUM_RID`.
/// Unauthorized callers are silently disconnected with zero reply and zero side effect.
pub fn may_menu_action(app_container: bool, restricted: bool, integrity: u32) -> bool {
    !app_container && !restricted && integrity >= MEDIUM_RID
}

/// Stricter authorization gate for `ToggleThisAppChat` and per-connection `app_chat_state` (WIN-W12 S3):
/// allows ONLY plain non-elevated Medium desktop clients (`!app_container && !restricted && !elevated && integrity == MEDIUM_RID`).
pub fn may_toggle_app_chat(app_container: bool, restricted: bool, elevated: bool, integrity: u32) -> bool {
    !app_container && !restricted && !elevated && integrity == MEDIUM_RID
}

/// Executable basenames unconditionally excluded from `ToggleThisAppChat` and `app_chat_state` (WIN-W12 S3):
/// the 10 password managers plus `shanjie-settings.exe` and `shanjie-host.exe`.
pub const APP_CHAT_BLOCKED_EXES: [&str; 12] = [
    "1password.exe",
    "bitwarden.exe",
    "keepassxc.exe",
    "keepass.exe",
    "enpass.exe",
    "dashlane.exe",
    "lastpass.exe",
    "protonpass.exe",
    "roboform.exe",
    "nordpass.exe",
    "shanjie-settings.exe",
    "shanjie-host.exe",
];

/// Returns `true` if `clean_lower` is excluded from per-app chat toggling (WIN-W12 S3).
pub fn is_app_chat_blocked(clean_lower: &str) -> bool {
    APP_CHAT_BLOCKED_EXES.contains(&clean_lower)
}

/// Extracts and sanitizes the lowercase ASCII executable basename from an OS-queried UTF-16 Win32 image path (WIN-W12 S3).
/// Rejects unpaired surrogates, empty basenames, `.`/`..`, length > 128, and non-ASCII/disallowed characters.
pub fn extract_exe_basename(path_utf16: &[u16]) -> Option<String> {
    if path_utf16.is_empty() {
        return None;
    }
    let start = path_utf16
        .iter()
        .rposition(|&u| u == u16::from(b'\\') || u == u16::from(b'/'))
        .map_or(0, |i| i + 1);
    let base = &path_utf16[start..];
    if base.is_empty() {
        return None;
    }
    let decoded = String::from_utf16(base).ok()?;
    shanjie_win_proto::settings::sanitize_app_profile_name(&decoded)
}

/// Authoritative server-side precondition gate for `T_MENU_ACTION` (WIN-W12 S3, S5, S8).
/// Rejects dependent actions whose prerequisite is currently inactive.
pub fn menu_action_precondition_ok(
    action: MenuAction,
    cfg: &ClientConfig,
    may_toggle_chat: bool,
    release_ids: bool,
    timing: bool,
    current_ver: (u16, u16, u16),
) -> bool {
    match action {
        MenuAction::SetLayoutStandard
        | MenuAction::SetLayoutEten
        | MenuAction::ToggleDemoteSensitive
        | MenuAction::TogglePrediction
        | MenuAction::OpenSettings
        | MenuAction::OpenClearLearning => true,
        MenuAction::ToggleAbbreviation => cfg.prediction,
        MenuAction::ToggleEnglish => cfg.layout != 1,
        MenuAction::ToggleRerank => cfg.demote_sensitive && cfg.rerank_levels_mask != 0,
        MenuAction::ToggleThisAppChat => may_toggle_chat && cfg.profile_mode == 0,
        MenuAction::OpenUpdatePage => release_ids && !timing && cfg.update_avail != (0, 0, 0) && cfg.update_avail > current_ver,
    }
}

/// Validates persisted `HKCU\<IDS.settings_key>\Update` fields for `ClientConfig.update_avail` (WIN-W12 S5).
/// Returns `(M, m, p)` only when `release_ids && !timing`, `UpdateStatus == 2 (Available)`,
/// `UpdateCheckedByVersion == current_ver_str`, `UpdateAvailableVersion` parses strictly as `M.m.p`,
/// and `parsed > current_ver`; otherwise `(0, 0, 0)`.
pub fn validate_update_avail(
    release_ids: bool,
    timing: bool,
    current_ver: (u16, u16, u16),
    current_ver_str: &str,
    status_dword: Option<u32>,
    checked_by: Option<&str>,
    avail_str: Option<&str>,
) -> (u16, u16, u16) {
    if !release_ids || timing || status_dword != Some(2) || checked_by != Some(current_ver_str) {
        return (0, 0, 0);
    }
    let Some(raw) = avail_str else {
        return (0, 0, 0);
    };
    match shanjie_win_proto::winres::parse_version(raw) {
        Ok(parsed) if parsed > current_ver => parsed,
        _ => (0, 0, 0),
    }
}

/// Monotonic rate limiter shared by host menu UI launches (`>= 2 s`) and HKCU writes (`>= 150 ms`) (WIN-W12 S7).
pub fn rate_limit_allow(last: &mut Option<Instant>, now: Instant, min_gap: Duration) -> bool {
    if last.is_some_and(|t| now.saturating_duration_since(t) < min_gap) {
        return false;
    }
    *last = Some(now);
    true
}

/// Win32 creation flags for host spawning `shanjie-settings.exe` (WIN-W12 S1):
/// `CREATE_UNICODE_ENVIRONMENT | CREATE_BREAKAWAY_FROM_JOB`, with single fallback without
/// `CREATE_BREAKAWAY_FROM_JOB` ONLY on `ERROR_ACCESS_DENIED` (5).
pub const HOST_FLAG_CREATE_UNICODE_ENVIRONMENT: u32 = 0x0000_0400;
pub const HOST_FLAG_CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
pub const HOST_WIN32_ERROR_ACCESS_DENIED: u32 = 5;

pub const fn host_settings_launch_flags() -> u32 {
    HOST_FLAG_CREATE_UNICODE_ENVIRONMENT | HOST_FLAG_CREATE_BREAKAWAY_FROM_JOB
}

pub const fn host_settings_launch_fallback_flags(last_err: u32) -> Option<u32> {
    if last_err == HOST_WIN32_ERROR_ACCESS_DENIED {
        Some(HOST_FLAG_CREATE_UNICODE_ENVIRONMENT)
    } else {
        None
    }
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

    #[test]
    fn menu_action_and_toggle_app_chat_token_matrices() {
        const LOW_RID: u32 = 0x1000;
        const HIGH_RID: u32 = 0x3000;
        // S2: may_menu_action allows Medium and High (elevated) non-AC non-restricted; rejects AC, Low, Restricted.
        assert!(may_menu_action(false, false, MEDIUM_RID));
        assert!(may_menu_action(false, false, HIGH_RID));
        assert!(!may_menu_action(true, false, MEDIUM_RID), "AppContainer refused");
        assert!(!may_menu_action(false, true, MEDIUM_RID), "Restricted refused");
        assert!(!may_menu_action(false, false, LOW_RID), "Low IL refused");
        assert!(!may_menu_action(false, false, 0), "Untrusted IL refused");

        // S3: may_toggle_app_chat allows ONLY plain non-elevated Medium desktop clients.
        assert!(may_toggle_app_chat(false, false, false, MEDIUM_RID));
        assert!(!may_toggle_app_chat(false, false, true, MEDIUM_RID), "elevated Medium refused");
        assert!(!may_toggle_app_chat(false, false, true, HIGH_RID), "elevated High refused");
        assert!(!may_toggle_app_chat(false, false, false, HIGH_RID), "High IL refused");
        assert!(!may_toggle_app_chat(false, false, false, 0x2100), "UIAccess IL refused");
        assert!(!may_toggle_app_chat(false, false, false, LOW_RID), "Low IL refused");
        assert!(!may_toggle_app_chat(true, false, false, MEDIUM_RID), "AppContainer refused");
        assert!(!may_toggle_app_chat(false, true, false, MEDIUM_RID), "Restricted refused");
    }

    #[test]
    fn app_chat_blocked_list_and_exe_basename_extraction() {
        assert_eq!(APP_CHAT_BLOCKED_EXES.len(), 12);
        for exe in [
            "1password.exe",
            "bitwarden.exe",
            "keepassxc.exe",
            "keepass.exe",
            "enpass.exe",
            "dashlane.exe",
            "lastpass.exe",
            "protonpass.exe",
            "roboform.exe",
            "nordpass.exe",
            "shanjie-settings.exe",
            "shanjie-host.exe",
        ] {
            assert!(is_app_chat_blocked(exe), "{exe} must be blocked");
        }
        assert!(!is_app_chat_blocked("notepad.exe"));
        assert!(!is_app_chat_blocked("discord.exe"));

        let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        assert_eq!(extract_exe_basename(&w(r"C:\Windows\System32\Notepad.EXE")).as_deref(), Some("notepad.exe"));
        assert_eq!(extract_exe_basename(&w(r"C:/Program Files/Shanjie/shanjie-settings.exe")).as_deref(), Some("shanjie-settings.exe"));
        assert_eq!(extract_exe_basename(&w(r"C:\Apps\has space.exe")), None);
        assert_eq!(extract_exe_basename(&w(r"C:\Apps\..")), None);
        assert_eq!(extract_exe_basename(&[]), None);
        let mut bad = w(r"C:\Apps\");
        bad.push(0xD800);
        assert_eq!(extract_exe_basename(&bad), None);
    }

    #[test]
    fn menu_action_preconditions_reject_inactive_dependencies() {
        let mut cfg = ClientConfig::default();
        cfg.prediction = true;
        cfg.layout = 0;
        cfg.demote_sensitive = true;
        cfg.rerank_levels_mask = 0b111;
        cfg.profile_mode = 0;
        cfg.update_avail = (2, 0, 0);

        // Baseline: all enabled.
        for a in 0..=MenuAction::MAX {
            let act = MenuAction::from_u8(a).unwrap();
            assert!(menu_action_precondition_ok(act, &cfg, true, true, false, (1, 0, 0)), "baseline allows {a}");
        }

        // ToggleAbbreviation requires prediction == true.
        cfg.prediction = false;
        assert!(!menu_action_precondition_ok(MenuAction::ToggleAbbreviation, &cfg, true, true, false, (1, 0, 0)));
        cfg.prediction = true;

        // ToggleEnglish requires layout != 1 (not ETen).
        cfg.layout = 1;
        assert!(!menu_action_precondition_ok(MenuAction::ToggleEnglish, &cfg, true, true, false, (1, 0, 0)));
        cfg.layout = 0;

        // ToggleRerank requires demote_sensitive && rerank_levels_mask != 0.
        cfg.demote_sensitive = false;
        assert!(!menu_action_precondition_ok(MenuAction::ToggleRerank, &cfg, true, true, false, (1, 0, 0)));
        cfg.demote_sensitive = true;
        cfg.rerank_levels_mask = 0;
        assert!(
            !menu_action_precondition_ok(MenuAction::ToggleRerank, &cfg, true, true, false, (1, 0, 0)),
            "ToggleRerank MUST be rejected when rerank_levels_mask == 0"
        );
        cfg.rerank_levels_mask = 0b010;
        assert!(menu_action_precondition_ok(MenuAction::ToggleRerank, &cfg, true, true, false, (1, 0, 0)));

        // ToggleThisAppChat requires may_toggle_chat && profile_mode == 0.
        assert!(!menu_action_precondition_ok(MenuAction::ToggleThisAppChat, &cfg, false, true, false, (1, 0, 0)));
        cfg.profile_mode = 1;
        assert!(!menu_action_precondition_ok(MenuAction::ToggleThisAppChat, &cfg, true, true, false, (1, 0, 0)));
        cfg.profile_mode = 2;
        assert!(!menu_action_precondition_ok(MenuAction::ToggleThisAppChat, &cfg, true, true, false, (1, 0, 0)));
        cfg.profile_mode = 0;

        // OpenUpdatePage requires release_ids && !timing && update_avail > current_ver.
        assert!(!menu_action_precondition_ok(MenuAction::OpenUpdatePage, &cfg, true, false, false, (1, 0, 0)));
        assert!(!menu_action_precondition_ok(MenuAction::OpenUpdatePage, &cfg, true, true, true, (1, 0, 0)));
        assert!(!menu_action_precondition_ok(MenuAction::OpenUpdatePage, &cfg, true, true, false, (2, 0, 0)));
        cfg.update_avail = (0, 0, 0);
        assert!(!menu_action_precondition_ok(MenuAction::OpenUpdatePage, &cfg, true, true, false, (1, 0, 0)));
    }

    #[test]
    fn validate_update_avail_enforces_s5_rules() {
        assert_eq!(validate_update_avail(true, false, (1, 0, 0), "1.0.0", Some(2), Some("1.0.0"), Some("1.0.1")), (1, 0, 1));
        // Non-release or timing builds always yield (0, 0, 0).
        assert_eq!(validate_update_avail(false, false, (1, 0, 0), "1.0.0", Some(2), Some("1.0.0"), Some("2.0.0")), (0, 0, 0));
        assert_eq!(validate_update_avail(true, true, (1, 0, 0), "1.0.0", Some(2), Some("1.0.0"), Some("2.0.0")), (0, 0, 0));
        // Status != Available (2), mismatched CheckedByVersion, <= current, or poisoned URL/string all yield (0, 0, 0).
        assert_eq!(validate_update_avail(true, false, (1, 0, 0), "1.0.0", Some(1), Some("1.0.0"), Some("2.0.0")), (0, 0, 0));
        assert_eq!(validate_update_avail(true, false, (1, 0, 0), "1.0.0", Some(2), Some("0.9.0"), Some("2.0.0")), (0, 0, 0));
        assert_eq!(validate_update_avail(true, false, (1, 0, 0), "1.0.0", Some(2), Some("1.0.0"), Some("1.0.0")), (0, 0, 0));
        assert_eq!(validate_update_avail(true, false, (1, 0, 0), "1.0.0", Some(2), Some("1.0.0"), Some("0.9.9")), (0, 0, 0));
        assert_eq!(validate_update_avail(true, false, (1, 0, 0), "1.0.0", Some(2), Some("1.0.0"), Some("https://evil.example/a.msi")), (0, 0, 0));
    }

    #[test]
    fn rate_limit_and_launch_flags_follow_s1_and_s7() {
        let t0 = Instant::now();
        let mut last = None;
        assert!(rate_limit_allow(&mut last, t0, Duration::from_secs(2)));
        assert!(!rate_limit_allow(&mut last, t0 + Duration::from_millis(1999), Duration::from_secs(2)));
        assert!(rate_limit_allow(&mut last, t0 + Duration::from_secs(2), Duration::from_secs(2)));

        let mut last_w = None;
        assert!(rate_limit_allow(&mut last_w, t0, Duration::from_millis(150)));
        assert!(!rate_limit_allow(&mut last_w, t0 + Duration::from_millis(149), Duration::from_millis(150)));
        assert!(rate_limit_allow(&mut last_w, t0 + Duration::from_millis(150), Duration::from_millis(150)));

        assert_eq!(host_settings_launch_flags(), HOST_FLAG_CREATE_UNICODE_ENVIRONMENT | HOST_FLAG_CREATE_BREAKAWAY_FROM_JOB);
        assert_eq!(host_settings_launch_fallback_flags(HOST_WIN32_ERROR_ACCESS_DENIED), Some(HOST_FLAG_CREATE_UNICODE_ENVIRONMENT));
        for err in [0u32, 2, 3, 87, 740] {
            assert_eq!(host_settings_launch_fallback_flags(err), None);
        }
    }
}
