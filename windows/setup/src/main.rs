//! `shanjie-setup.exe` (`bopomola-<ver>-x64-setup.exe`, or `bopomola-<ver>-arm64-setup.exe` when built for aarch64) — custom
//! Win32 installer embedding the signed MSI of the same architecture into `RT_RCDATA` ID 101 with compile-time SHA-256 verification (WIN-W11).
//!
//! Windows GUI subsystem, static CRT, `asInvoker` manifest. Empty binary on non-Windows targets
//! (portable unit tests still run).

#![cfg_attr(not(test), windows_subsystem = "windows")]

#[allow(dead_code)]
mod res_embed;

#[allow(dead_code)]
mod embedded_hash {
    include!(concat!(env!("OUT_DIR"), "/embedded_msi_hash.rs"));
}

/// CI build marker exported when compiled with `--features release-ids`.
#[cfg(all(windows, feature = "release-ids"))]
#[no_mangle]
pub extern "C" fn SjMarkReleaseIds() {}

/// Non-shipping Variant-T rollback test marker exported when compiled with `--features test-fail`.
/// Strictly rejected by `check-setup.ps1`, `check-msi.ps1`, and `release.yml`.
#[cfg(all(windows, feature = "test-fail"))]
#[no_mangle]
pub extern "C" fn SjMarkTestFail() {}

#[cfg(windows)]
fn main() {
    let rc = shanjie_setup_ui::run_setup(shanjie_setup_ui::SetupConfig {
        version_str: env!("SHANJIE_PKG_VERSION"),
        embedded_msi_sha256: embedded_hash::EMBEDDED_MSI_SHA256,
        test_fail: cfg!(feature = "test-fail"),
    });
    std::process::exit(rc);
}

#[cfg(not(windows))]
fn main() {}

#[cfg(test)]
mod tests {
    #[cfg(all(windows, feature = "release-ids"))]
    use super::embedded_hash;
    use shanjie_setup_ui::{cli, version};

    #[test]
    fn setup_version_and_test_fail_flag_wiring() {
        assert!(version::Version::parse_strict(env!("SHANJIE_PKG_VERSION")).is_ok());
        assert_eq!(
            cli::install_properties(cfg!(feature = "test-fail")),
            if cfg!(feature = "test-fail") { "WIXFAILWHENDEFERRED=1" } else { "" }
        );
        assert_eq!(
            cli::setup_repair_properties(false),
            "REINSTALL=ALL REINSTALLMODE=vomus"
        );
        #[cfg(all(windows, feature = "release-ids"))]
        assert!(embedded_hash::EMBEDDED_MSI_SHA256.is_some());
    }
}
