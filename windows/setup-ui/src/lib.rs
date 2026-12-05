//! Shared Win32 setup & maintenance UI library (`shanjie-setup-ui`, WIN-W11).
//!
//! Contains ZERO embedded MSI data so Stage 1 (`shanjie-maintain.exe`) can build cleanly with
//! `--features release-ids` before any `.msi` exists, eliminating circular Stage-1 dependencies.

pub mod cli;
pub mod extract;
pub mod guard;
pub mod msi;
pub mod progress;
pub mod sha256;
pub mod theme;
pub mod version;

#[cfg(windows)]
pub mod sys_win;
#[cfg(windows)]
pub mod ui;

/// Shared Windows Installer UpgradeCode from `windows/installer/shanjie.wxs` (S5).
pub const UPGRADE_CODE: &str = "{FB841E3C-8E3D-4303-8BC3-80CF831BF022}";

/// Unified official product name across PE VERSIONINFO, MSI, ARP, and UI (S8).
pub const PRODUCT_NAME: &str = "善解輸入法";

/// Distinguishes `bopomola-setup.exe` (embeds MSI) from `shanjie-maintain.exe` (installed by MSI, no embedded MSI).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppMode {
    Setup,
    Maintain,
}

/// Configuration passed by `windows/setup/src/main.rs`.
#[derive(Debug, Clone, Copy)]
pub struct SetupConfig {
    pub version_str: &'static str,
    pub embedded_msi_sha256: Option<[u8; 32]>,
    pub test_fail: bool,
}

/// Configuration passed by `windows/maintain/src/main.rs`.
#[derive(Debug, Clone, Copy)]
pub struct MaintainConfig {
    pub version_str: &'static str,
}

/// `IMAGE_FILE_MACHINE_ARM64`: what `IsWow64Process2` reports as the native machine of an ARM64 Windows.
pub const IMAGE_FILE_MACHINE_ARM64: u16 = 0xAA64;

/// Architecture guard of the x64 setup executable. `native` is the native machine from `IsWow64Process2`, or `None` when the
/// function is missing or failed (only an x64 Windows can do that: every ARM64 Windows has it), which keeps the current behaviour.
/// Only `pNativeMachine` counts: under emulation `GetNativeSystemInfo`, `IsWow64Process` and the environment all say AMD64, and the
/// environment can be set by the parent.
pub fn should_block(native: Option<u16>) -> bool {
    native == Some(IMAGE_FILE_MACHINE_ARM64)
}

/// The guard applies to the setup executable only: `shanjie-maintain.exe` must still uninstall and modify an x64 package that
/// was put on an ARM64 machine, so it never goes through the guard.
pub fn arch_gate(mode: AppMode, native: Option<u16>) -> bool {
    mode == AppMode::Setup && should_block(native)
}

/// Text of the box shown when the guard blocks. Only constants and the compile-time version: no argv, environment or own path.
pub fn arch_blocked_message(version_str: &str) -> String {
    format!(
        "這台電腦是 ARM64 版的 Windows，請改用 ARM64 版的安裝程式：bopomola-{version_str}-arm64-setup.exe。\r\n\r\n這個安裝程式是給 x64 的電腦用的，裝上去會把已經安裝的 ARM64 版換掉。"
    )
}

/// Exit codes for pre-UI failures.
pub const EXIT_HARDEN_FAILED: i32 = 2;
pub const EXIT_INVALID_CLI: i32 = 87; // ERROR_INVALID_PARAMETER
pub const EXIT_SINGLE_INSTANCE: i32 = 0;
/// `ERROR_INSTALL_PLATFORM_UNSUPPORTED`: the x64 setup was started on ARM64 Windows.
pub const EXIT_PLATFORM_UNSUPPORTED: i32 = 1633;

/// Entry point for `bopomola-setup.exe` (Windows only).
#[cfg(windows)]
pub fn run_setup(cfg: SetupConfig) -> i32 {
    run_common(
        AppMode::Setup,
        cfg.version_str,
        cfg.embedded_msi_sha256,
        cfg.test_fail,
    )
}

/// Entry point for `shanjie-maintain.exe` (Windows only).
#[cfg(windows)]
pub fn run_maintain(cfg: MaintainConfig) -> i32 {
    run_common(AppMode::Maintain, cfg.version_str, None, false)
}

#[cfg(windows)]
fn run_common(
    mode: AppMode,
    version_str: &'static str,
    embedded_msi_sha256: Option<[u8; 32]>,
    test_fail: bool,
) -> i32 {
    // 1. S1 mandatory startup hardening: silent panic hook, SetDefaultDllDirectories(SYSTEM32),
    //    SetCurrentDirectoryW(System32), dynamic imm32!ImmDisableIME(u32::MAX).
    if !sys_win::harden_process_startup() {
        return EXIT_HARDEN_FAILED;
    }

    guard::run(progress::ERROR_INSTALL_FAILURE_CODE as i32, || {
        // 2. S5 closed CLI allowlist.
        let args: Vec<String> = std::env::args_os()
            .skip(1)
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let Ok(action) = cli::parse_cli(&args) else {
            return EXIT_INVALID_CLI;
        };

        // 3. Strictly headless quiet uninstall (`--uninstall --quiet`): zero windows, fail-closed KEEP=1.
        if action == cli::CliAction::UninstallQuiet {
            let Ok(api) = msi::MsiApi::load() else {
                return progress::ERR_MSI_DLL_UNAVAILABLE as i32;
            };
            return api.quiet_uninstall() as i32;
        }

        // 3b. Architecture guard (x64 setup executable only): an x64 install or repair on ARM64 Windows would replace the installed
        //     ARM64 package with the x64 one. Before S10 on purpose: a blocked process holds no mutex and no window class, so it can
        //     never keep a genuine ARM64 setup from starting. `--uninstall --quiet` (step 3) and an invalid CLI (step 2) never get here.
        #[cfg(target_arch = "x86_64")]
        {
            if arch_gate(mode, sys_win::native_machine()) {
                sys_win::show_arch_blocked(&arch_blocked_message(version_str));
                return EXIT_PLATFORM_UNSUPPORTED;
            }
        }

        // 4. Query process token facts and acquire session single-instance mutex (S10).
        let Some(facts) = sys_win::process_token_facts() else {
            return EXIT_HARDEN_FAILED;
        };
        let cls = ui::window_class_name(mode);
        let _mutex_guard = match sys_win::SingleInstanceGuard::acquire(&facts, Some(cls)) {
            Ok(Some(g)) => g,
            Ok(None) => return EXIT_SINGLE_INSTANCE,
            Err(()) => return EXIT_HARDEN_FAILED,
        };

        let bundled_version = version::Version::parse_strict(version_str)
            .unwrap_or(version::Version { major: 0, minor: 0, patch: 0 });

        ui::run(ui::UiConfig {
            mode,
            action,
            bundled_version,
            embedded_msi_sha256,
            test_fail,
            facts,
        })
    })
}

#[cfg(test)]
mod arch_tests {
    use super::*;

    #[test]
    fn should_block_only_on_the_arm64_native_machine() {
        assert!(should_block(Some(0xAA64)));
        assert!(!should_block(Some(0x8664)));
        assert!(!should_block(None));
    }

    #[test]
    fn maintain_mode_never_goes_through_the_guard() {
        assert!(arch_gate(AppMode::Setup, Some(0xAA64)));
        assert!(!arch_gate(AppMode::Maintain, Some(0xAA64)));
        assert!(!arch_gate(AppMode::Setup, Some(0x8664)));
        assert!(!arch_gate(AppMode::Setup, None));
    }

    #[test]
    fn blocked_message_names_the_arm64_installer_and_the_exit_code_is_1633() {
        assert!(arch_blocked_message("1.2.3").contains("bopomola-1.2.3-arm64-setup.exe"));
        assert_eq!(EXIT_PLATFORM_UNSUPPORTED, 1633);
    }
}

/// R2 child-process panic leakage tests (Windows only): verifies panic payloads never reach
/// stdout, stderr, or Windows debugger output (`OutputDebugStringW`).
#[cfg(all(windows, test))]
mod r2_tests {
    use crate::guard;
    use std::process::Command;
    use windows_sys::Win32::Foundation::{CloseHandle, DBG_CONTINUE, DBG_EXCEPTION_NOT_HANDLED};
    use windows_sys::Win32::System::Diagnostics::Debug::{
        ContinueDebugEvent, OutputDebugStringW, ReadProcessMemory, WaitForDebugEvent, DEBUG_EVENT,
        EXCEPTION_DEBUG_EVENT, EXIT_PROCESS_DEBUG_EVENT, OUTPUT_DEBUG_STRING_EVENT,
    };
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, DEBUG_ONLY_THIS_PROCESS, PROCESS_INFORMATION, STARTUPINFOW,
    };

    const MARKER: &str = "R2SETUPUIMARKER7E2A";
    const RAN: &str = "R2SETUPUICHILDRAN";

    fn is_child(name: &str) -> bool {
        let a: Vec<String> = std::env::args().collect();
        a.iter().any(|x| x == "--exact") && a.iter().any(|x| *x == format!("r2_tests::{name}"))
    }

    fn debug_string(s: &str) {
        let w: Vec<u16> = s.encode_utf16().chain([0]).collect();
        // SAFETY: NUL-terminated UTF-16 string.
        unsafe { OutputDebugStringW(w.as_ptr()) };
    }

    #[test]
    fn child_wrapper_panic() {
        if !is_child("child_wrapper_panic") {
            return;
        }
        debug_string(RAN);
        let ok = guard::run(false, || -> bool { panic!("{MARKER}") });
        assert!(!ok);
    }

    #[test]
    fn child_default_hook_panic() {
        if !is_child("child_default_hook_panic") {
            return;
        }
        let _ = std::panic::catch_unwind(|| panic!("{MARKER}"));
    }

    #[test]
    fn child_debug_string() {
        if !is_child("child_debug_string") {
            return;
        }
        debug_string(MARKER);
    }

    fn run_child(name: &str) -> (bool, String, String) {
        let o = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("r2_tests::{name}"), "--nocapture"])
            .output()
            .unwrap();
        (
            o.status.success(),
            String::from_utf8_lossy(&o.stdout).into(),
            String::from_utf8_lossy(&o.stderr).into(),
        )
    }

    #[test]
    fn r2_panic_marker_never_reaches_stdout_or_stderr() {
        let (ok, out, err) = run_child("child_wrapper_panic");
        assert!(ok && out.contains("1 passed"));
        assert!(!out.contains(MARKER) && !err.contains(MARKER));
        let (ok, out, err) = run_child("child_default_hook_panic");
        assert!(ok && out.contains("1 passed"));
        assert!(err.contains(MARKER));
    }

    fn run_under_debugger(name: &str) -> (u32, Vec<u8>) {
        let exe = std::env::current_exe().unwrap();
        let mut cmd: Vec<u16> = format!("\"{}\" --exact r2_tests::{name} --nocapture", exe.display())
            .encode_utf16()
            .chain([0])
            .collect();
        let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: writable NUL-terminated command buffer.
        let ok = unsafe {
            CreateProcessW(
                std::ptr::null(),
                cmd.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                DEBUG_ONLY_THIS_PROCESS,
                std::ptr::null(),
                std::ptr::null(),
                &si,
                &mut pi,
            )
        };
        assert_ne!(ok, 0, "spawn debugged child");
        let mut bytes = Vec::new();
        let mut exit = u32::MAX;
        // 60 s timed out on loaded windows-2025 CI runners when parallel test binaries started under DEBUG_ONLY_THIS_PROCESS;
        // 180 s absorbs runner contention while still bounding a hung child well inside the job timeout.
        const DEBUG_EVENT_TIMEOUT_MS: u32 = 180_000;
        loop {
            let mut ev: DEBUG_EVENT = unsafe { std::mem::zeroed() };
            // SAFETY: valid DEBUG_EVENT out buffer.
            assert_ne!(unsafe { WaitForDebugEvent(&mut ev, DEBUG_EVENT_TIMEOUT_MS) }, 0, "debug event");
            let mut verdict = DBG_CONTINUE;
            let mut done = false;
            // SAFETY: reads matching union field for dwDebugEventCode.
            unsafe {
                match ev.dwDebugEventCode {
                    OUTPUT_DEBUG_STRING_EVENT => {
                        let d = ev.u.DebugString;
                        let n = d.nDebugStringLength as usize * if d.fUnicode != 0 { 2 } else { 1 };
                        let mut buf = vec![0u8; n];
                        let mut got = 0usize;
                        if ReadProcessMemory(
                            pi.hProcess,
                            d.lpDebugStringData.cast(),
                            buf.as_mut_ptr().cast(),
                            n,
                            &mut got,
                        ) != 0
                        {
                            bytes.extend_from_slice(&buf[..got.min(n)]);
                        }
                    }
                    EXCEPTION_DEBUG_EVENT => {
                        if ev.u.Exception.ExceptionRecord.ExceptionCode != 0x8000_0003u32 as i32 {
                            verdict = DBG_EXCEPTION_NOT_HANDLED;
                        }
                    }
                    EXIT_PROCESS_DEBUG_EVENT => {
                        exit = ev.u.ExitProcess.dwExitCode;
                        done = true;
                    }
                    _ => {}
                }
                assert_ne!(ContinueDebugEvent(ev.dwProcessId, ev.dwThreadId, verdict), 0);
            }
            if done {
                break;
            }
        }
        // SAFETY: closes handles created above.
        unsafe {
            CloseHandle(pi.hProcess);
            CloseHandle(pi.hThread);
        }
        (exit, bytes)
    }

    fn contains(hay: &[u8], needle: &str) -> bool {
        let w: Vec<u8> = needle.encode_utf16().flat_map(u16::to_le_bytes).collect();
        hay.windows(needle.len()).any(|x| x == needle.as_bytes())
            || hay.windows(w.len()).any(|x| x == w.as_slice())
    }

    #[test]
    fn r2_panic_marker_never_reaches_the_debug_output() {
        let (exit, dbg) = run_under_debugger("child_wrapper_panic");
        assert!(exit == 0 && contains(&dbg, RAN) && !contains(&dbg, MARKER));
        let (exit, dbg) = run_under_debugger("child_debug_string");
        assert!(exit == 0 && contains(&dbg, MARKER));
    }
}
