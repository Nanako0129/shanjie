//! `shanjie-maintain.exe` — installed maintenance & ARP uninstall/repair entry point (WIN-W11).
//!
//! Windows GUI subsystem, static CRT, `asInvoker` manifest, zero embedded MSI.
//! Empty binary on non-Windows targets (portable unit tests still run).

#![cfg_attr(not(test), windows_subsystem = "windows")]

/// CI build marker exported when compiled with `--features release-ids`.
#[cfg(all(windows, feature = "release-ids"))]
#[no_mangle]
pub extern "C" fn SjMarkReleaseIds() {}

#[cfg(windows)]
fn main() {
    let rc = shanjie_setup_ui::run_maintain(shanjie_setup_ui::MaintainConfig {
        version_str: env!("SHANJIE_PKG_VERSION"),
    });
    std::process::exit(rc);
}

#[cfg(not(windows))]
fn main() {}

#[cfg(test)]
mod tests {
    use shanjie_setup_ui::{cli, version};

    #[test]
    fn maintain_version_env_is_valid_and_cli_allowlist_works() {
        assert!(version::Version::parse_strict(env!("SHANJIE_PKG_VERSION")).is_ok());
        assert_eq!(cli::parse_cli(&["--uninstall".to_owned(), "--quiet".to_owned()]), Ok(cli::CliAction::UninstallQuiet));
        assert_eq!(cli::parse_cli(&["KEEPSETTINGS=0".to_owned()]), Err(()));
        assert_eq!(cli::maintain_repair_properties(), "REINSTALL=ALL REINSTALLMODE=omus");
    }
}
