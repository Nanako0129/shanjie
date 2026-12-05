//! Strict closed CLI allowlist, GUID validator, and literal-only MSI property builders (WIN-W11 S5).
//!
//! No user-supplied strings ever reach Windows Installer command lines (`MsiInstallProductW`
//! or `MsiConfigureProductExW`). Every MSI property string returned by this module is a
//! compile-time `&'static str` literal.

/// Closed set of permitted CLI invocations for `bopomola-setup.exe` and `shanjie-maintain.exe`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliAction {
    /// `[]` — default interactive flow (install/upgrade/maintain for setup; maintain menu for maintain).
    Default,
    /// `["--uninstall"]` — interactive uninstall confirmation page (default-checked KEEPSETTINGS & KEEPMEMORY).
    Uninstall,
    /// `["--modify"]` — interactive maintenance choice page (Repair / Uninstall).
    Modify,
    /// `["--repair"]` — interactive repair flow.
    Repair,
    /// `["--uninstall", "--quiet"]` — strictly headless quiet uninstall with fail-closed `KEEPSETTINGS=1 KEEPMEMORY=1`.
    UninstallQuiet,
}

/// Parses command-line arguments (excluding argv[0]) against the strict closed allowlist (S5).
///
/// Any unknown flag, MSI property injection attempt (`TRANSFORMS=`, `MSIINSTALLPERUSER=1`,
/// `WIXFAILWHENDEFERRED=1`, `KEEPSETTINGS=0`, etc.), reordered flag, or extra argument is rejected.
pub fn parse_cli(args: &[String]) -> Result<CliAction, ()> {
    match args {
        [] => Ok(CliAction::Default),
        [a] if a == "--uninstall" => Ok(CliAction::Uninstall),
        [a] if a == "--modify" => Ok(CliAction::Modify),
        [a] if a == "--repair" => Ok(CliAction::Repair),
        [a, b] if a == "--uninstall" && b == "--quiet" => Ok(CliAction::UninstallQuiet),
        _ => Err(()),
    }
}

/// Validates a Windows Installer ProductCode / UpgradeCode GUID strictly in `{8-4-4-4-12}` hex form (S5).
pub fn is_valid_guid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 38 || b[0] != b'{' || b[37] != b'}' {
        return false;
    }
    if b[9] != b'-' || b[14] != b'-' || b[19] != b'-' || b[24] != b'-' {
        return false;
    }
    for (idx, &ch) in b[1..37].iter().enumerate() {
        let pos = idx + 1;
        if matches!(pos, 9 | 14 | 19 | 24) {
            continue;
        }
        if !ch.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

/// Compile-time literal MSI properties for fresh install or upgrade via `MsiInstallProductW`.
///
/// `test_fail` is ONLY ever `true` in non-shipping builds compiled with `--features test-fail`
/// (which export `SjMarkTestFail` and are rejected by `check-setup.ps1` and `release.yml`).
pub const fn install_properties(test_fail: bool) -> &'static str {
    if test_fail {
        "WIXFAILWHENDEFERRED=1"
    } else {
        ""
    }
}

/// Compile-time literal MSI properties for same-version repair from extracted MSI (`bopomola-setup.exe`).
///
/// Uses `REINSTALL=ALL REINSTALLMODE=vomus` so Windows Installer recaches the package and restores
/// missing or corrupted files directly from the embedded CAB (never hitting error 1612).
pub const fn setup_repair_properties(test_fail: bool) -> &'static str {
    if test_fail {
        "REINSTALL=ALL REINSTALLMODE=vomus WIXFAILWHENDEFERRED=1"
    } else {
        "REINSTALL=ALL REINSTALLMODE=vomus"
    }
}

/// Compile-time literal MSI properties for cached-package repair (`shanjie-maintain.exe`).
pub const fn maintain_repair_properties() -> &'static str {
    "REINSTALL=ALL REINSTALLMODE=omus"
}

/// Compile-time literal MSI properties for interactive uninstall via `MsiConfigureProductExW(..., INSTALLSTATE_ABSENT, ...)`.
///
/// Both `keep_settings` and `keep_memory` default to `true` (fail-closed).
pub const fn uninstall_properties(keep_settings: bool, keep_memory: bool, test_fail: bool) -> &'static str {
    match (keep_settings, keep_memory, test_fail) {
        (true, true, false) => "KEEPSETTINGS=1 KEEPMEMORY=1",
        (true, false, false) => "KEEPSETTINGS=1 KEEPMEMORY=0",
        (false, true, false) => "KEEPSETTINGS=0 KEEPMEMORY=1",
        (false, false, false) => "KEEPSETTINGS=0 KEEPMEMORY=0",
        (true, true, true) => "KEEPSETTINGS=1 KEEPMEMORY=1 WIXFAILWHENDEFERRED=1",
        (true, false, true) => "KEEPSETTINGS=1 KEEPMEMORY=0 WIXFAILWHENDEFERRED=1",
        (false, true, true) => "KEEPSETTINGS=0 KEEPMEMORY=1 WIXFAILWHENDEFERRED=1",
        (false, false, true) => "KEEPSETTINGS=0 KEEPMEMORY=0 WIXFAILWHENDEFERRED=1",
    }
}

/// Compile-time literal MSI properties for strictly headless `--uninstall --quiet` (ARP `QuietUninstallString`).
///
/// Always fail-closed: preserves both settings and learning memory (`KEEPSETTINGS=1 KEEPMEMORY=1`).
pub const fn quiet_uninstall_properties() -> &'static str {
    "KEEPSETTINGS=1 KEEPMEMORY=1"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn cli_allowlist_accepts_only_five_exact_shapes() {
        assert_eq!(parse_cli(&s(&[])), Ok(CliAction::Default));
        assert_eq!(parse_cli(&s(&["--uninstall"])), Ok(CliAction::Uninstall));
        assert_eq!(parse_cli(&s(&["--modify"])), Ok(CliAction::Modify));
        assert_eq!(parse_cli(&s(&["--repair"])), Ok(CliAction::Repair));
        assert_eq!(parse_cli(&s(&["--uninstall", "--quiet"])), Ok(CliAction::UninstallQuiet));
    }

    #[test]
    fn cli_allowlist_rejects_property_injection_and_unknown_flags() {
        let rejected: &[&[&str]] = &[
            &["--quiet"],
            &["--quiet", "--uninstall"],
            &["--uninstall", "--quiet", "--extra"],
            &["--modify", "--quiet"],
            &["--repair", "--quiet"],
            &["TRANSFORMS=evil.mst"],
            &["MSIINSTALLPERUSER=1"],
            &["WIXFAILWHENDEFERRED=1"],
            &["KEEPSETTINGS=0"],
            &["KEEPMEMORY=0"],
            &["--uninstall", "KEEPSETTINGS=0"],
            &["--uninstall", "KEEPMEMORY=0"],
            &["--uninstall", "--quiet", "KEEPSETTINGS=0"],
            &["/i"],
            &["/x"],
            &["/qn"],
            &["/quiet"],
            &["--UNINSTALL"],
            &["--install"],
            &[""],
            &["--uninstall\0"],
            &["-u"],
            &["--help"],
        ];
        for case in rejected {
            assert_eq!(parse_cli(&s(case)), Err(()), "must reject {case:?}");
        }
    }

    #[test]
    fn guid_validation_is_strict() {
        assert!(is_valid_guid("{FB841E3C-8E3D-4303-8BC3-80CF831BF022}"));
        assert!(is_valid_guid("{00000000-0000-0000-0000-000000000000}"));
        assert!(is_valid_guid("{abcdef01-2345-6789-abcd-ef0123456789}"));

        for bad in [
            "",
            "FB841E3C-8E3D-4303-8BC3-80CF831BF022",
            "{FB841E3C-8E3D-4303-8BC3-80CF831BF02}",
            "{FB841E3C-8E3D-4303-8BC3-80CF831BF0222}",
            "{FB841E3C_8E3D_4303_8BC3_80CF831BF022}",
            "{GB841E3C-8E3D-4303-8BC3-80CF831BF022}",
            "{FB841E3C-8E3D-4303-8BC3-80CF831BF022} ",
            " {FB841E3C-8E3D-4303-8BC3-80CF831BF022}",
            "{FB841E3C-8E3D-4303-8BC3-80CF831BF02\0}",
        ] {
            assert!(!is_valid_guid(bad), "must reject {bad:?}");
        }
    }

    #[test]
    fn msi_property_builders_emit_only_expected_literals() {
        assert_eq!(install_properties(false), "");
        assert_eq!(install_properties(true), "WIXFAILWHENDEFERRED=1");
        assert_eq!(setup_repair_properties(false), "REINSTALL=ALL REINSTALLMODE=vomus");
        assert_eq!(setup_repair_properties(true), "REINSTALL=ALL REINSTALLMODE=vomus WIXFAILWHENDEFERRED=1");
        assert_eq!(maintain_repair_properties(), "REINSTALL=ALL REINSTALLMODE=omus");
        assert_eq!(uninstall_properties(true, true, false), "KEEPSETTINGS=1 KEEPMEMORY=1");
        assert_eq!(uninstall_properties(true, false, false), "KEEPSETTINGS=1 KEEPMEMORY=0");
        assert_eq!(uninstall_properties(false, true, false), "KEEPSETTINGS=0 KEEPMEMORY=1");
        assert_eq!(uninstall_properties(false, false, false), "KEEPSETTINGS=0 KEEPMEMORY=0");
        assert_eq!(quiet_uninstall_properties(), "KEEPSETTINGS=1 KEEPMEMORY=1");
    }
}
