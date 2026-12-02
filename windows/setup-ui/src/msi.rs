//! Dynamic Windows Installer (`System32\msi.dll`) driver with `MsiSetExternalUIRecord` (WIN-W11 S1, S5, S6, E1).
//!
//! Zero static `msi.dll` import: loaded strictly via `LoadLibraryExW("msi.dll", LOAD_LIBRARY_SEARCH_SYSTEM32)`.
//! Product discovery and maintenance strictly filter to `MSIINSTALLCONTEXT_MACHINE` via `MsiGetProductInfoExW`
//! so a per-user package sharing `UPGRADE_CODE` can never be selected or targeted.
//! All external UI callbacks are wrapped in `guard::run` (`catch_unwind` + silent panic hook) and
//! unregistered unconditionally by `ExternalUiGuard::drop` before reclaiming the raw context allocation.

use crate::cli;
use crate::progress::ERR_PRODUCT_CODE_INVALID;
use crate::version::Version;

// Windows Installer constants from Msi.h (verified against windows-sys 0.59.0).
pub const MSIINSTALLCONTEXT_MACHINE: u32 = 4;
pub const MAX_RELATED_PRODUCTS: u32 = 64;

#[cfg(any(windows, test))]
const INSTALLUILEVEL_NONE: u32 = 2;
#[cfg(any(windows, test))]
const INSTALLUILEVEL_UACONLY: u32 = 0x200;
#[cfg(any(windows, test))]
const INSTALLSTATE_ABSENT: i32 = 2;
#[cfg(any(windows, test))]
const INSTALLSTATE_DEFAULT: i32 = 5;
#[cfg(any(windows, test))]
const INSTALLLEVEL_DEFAULT: i32 = 0;

#[cfg(any(windows, test))]
const INSTALLMESSAGE_FATALEXIT: u32 = 0x0000_0000;
#[cfg(any(windows, test))]
const INSTALLMESSAGE_ERROR: u32 = 0x0100_0000;
#[cfg(any(windows, test))]
const INSTALLMESSAGE_FILESINUSE: u32 = 0x0500_0000;
#[cfg(any(windows, test))]
const INSTALLMESSAGE_ACTIONSTART: u32 = 0x0800_0000;
#[cfg(any(windows, test))]
const INSTALLMESSAGE_ACTIONDATA: u32 = 0x0900_0000;
#[cfg(any(windows, test))]
const INSTALLMESSAGE_PROGRESS: u32 = 0x0A00_0000;
#[cfg(any(windows, test))]
const INSTALLMESSAGE_MASK: u32 = 0xFF00_0000;

#[cfg(any(windows, test))]
const INSTALLLOGMODE_FATALEXIT: u32 = 1 << 0;
#[cfg(any(windows, test))]
const INSTALLLOGMODE_ERROR: u32 = 1 << 1;
#[cfg(any(windows, test))]
const INSTALLLOGMODE_WARNING: u32 = 1 << 2;
#[cfg(any(windows, test))]
const INSTALLLOGMODE_USER: u32 = 1 << 3;
#[cfg(any(windows, test))]
const INSTALLLOGMODE_FILESINUSE: u32 = 1 << 5;
#[cfg(any(windows, test))]
const INSTALLLOGMODE_ACTIONSTART: u32 = 1 << 8;
#[cfg(any(windows, test))]
const INSTALLLOGMODE_ACTIONDATA: u32 = 1 << 9;
#[cfg(any(windows, test))]
const INSTALLLOGMODE_PROGRESS: u32 = 1 << 10;
#[cfg(windows)]
const INSTALLLOGMODE_COMMONDATA: u32 = 1 << 11;
#[cfg(windows)]
const INSTALLLOGMODE_INITIALIZE: u32 = 1 << 12;
#[cfg(windows)]
const INSTALLLOGMODE_TERMINATE: u32 = 1 << 13;

#[cfg(windows)]
const EXTERNAL_UI_FILTER: u32 = INSTALLLOGMODE_FATALEXIT
    | INSTALLLOGMODE_ERROR
    | INSTALLLOGMODE_WARNING
    | INSTALLLOGMODE_USER
    | INSTALLLOGMODE_FILESINUSE
    | INSTALLLOGMODE_ACTIONSTART
    | INSTALLLOGMODE_ACTIONDATA
    | INSTALLLOGMODE_PROGRESS
    | INSTALLLOGMODE_COMMONDATA
    | INSTALLLOGMODE_INITIALIZE
    | INSTALLLOGMODE_TERMINATE;

pub const IDOK: i32 = 1;
pub const IDCANCEL: i32 = 2;
pub const IDRETRY: i32 = 4;
pub const IDIGNORE: i32 = 5;

#[cfg(windows)]
const ERROR_SUCCESS: u32 = 0;
#[cfg(windows)]
const ERROR_MORE_DATA: u32 = 234;
#[cfg(windows)]
const ERROR_NO_MORE_ITEMS: u32 = 259;

/// Bounded enumeration over `MsiEnumRelatedProductsW` selecting the first valid per-machine product.
///
/// - `next_related(index)` returns `Ok(Some(product_code))` on `ERROR_SUCCESS`,
///   `Ok(None)` on `ERROR_NO_MORE_ITEMS`, or `Err(code)` on unexpected MSI errors.
/// - `query_machine(product_code)` queries `MsiGetProductInfoExW(..., MSIINSTALLCONTEXT_MACHINE, ...)`
///   and returns `Some(Option<Version>)` if and only if the product is registered per-machine, or
///   `None` (e.g. `ERROR_UNKNOWN_PRODUCT` for a per-user install) to skip it.
pub fn select_machine_product<FNext, FMachine>(
    max_entries: u32,
    mut next_related: FNext,
    mut query_machine: FMachine,
) -> Result<Option<(String, Option<Version>)>, u32>
where
    FNext: FnMut(u32) -> Result<Option<String>, u32>,
    FMachine: FnMut(&str) -> Option<Option<Version>>,
{
    for idx in 0..max_entries {
        let Some(pc) = next_related(idx)? else {
            return Ok(None);
        };
        if !cli::is_valid_guid(&pc) {
            return Err(ERR_PRODUCT_CODE_INVALID);
        }
        if let Some(ver) = query_machine(&pc) {
            return Ok(Some((pc, ver)));
        }
    }
    Ok(None)
}

#[cfg(windows)]
mod win_impl {
    use super::*;
    use crate::guard;
    use crate::progress::{
        self, ProgressState, ERR_MSI_DLL_UNAVAILABLE, ERROR_UNKNOWN_PRODUCT_CODE, MSI_NULL_INTEGER,
    };
    use crate::sys_win::{load_system32_dll, wide_nul};
    use crate::UPGRADE_CODE;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use windows_sys::Win32::Foundation::HMODULE;
    use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;

    type MsiHandle = u32;
    type InstallUiHandlerRecord = unsafe extern "system" fn(*mut c_void, u32, MsiHandle) -> i32;

    type MsiSetInternalUiFn = unsafe extern "system" fn(u32, *mut *mut c_void) -> u32;
    type MsiSetExternalUiRecordFn = unsafe extern "system" fn(
        Option<InstallUiHandlerRecord>,
        u32,
        *const c_void,
        *mut Option<InstallUiHandlerRecord>,
    ) -> u32;
    type MsiInstallProductWFn = unsafe extern "system" fn(*const u16, *const u16) -> u32;
    type MsiConfigureProductExWFn =
        unsafe extern "system" fn(*const u16, i32, i32, *const u16) -> u32;
    type MsiEnumRelatedProductsWFn =
        unsafe extern "system" fn(*const u16, u32, u32, *mut u16) -> u32;
    // UINT MsiGetProductInfoExW(
    //   LPCWSTR szProductCode, LPCWSTR szUserSid,
    //   MSIINSTALLCONTEXT dwContext, LPCWSTR szProperty,
    //   LPWSTR szValue, LPDWORD pcchValue);
    type MsiGetProductInfoExWFn = unsafe extern "system" fn(
        *const u16,
        *const u16,
        u32,
        *const u16,
        *mut u16,
        *mut u32,
    ) -> u32;
    type MsiRecordGetIntegerFn = unsafe extern "system" fn(MsiHandle, u32) -> i32;
    type MsiRecordGetStringWFn =
        unsafe extern "system" fn(MsiHandle, u32, *mut u16, *mut u32) -> u32;
    type MsiRecordGetFieldCountFn = unsafe extern "system" fn(MsiHandle) -> u32;

    /// Dynamically resolved `System32\msi.dll` function table.
    pub struct MsiApi {
        _module: HMODULE,
        set_internal_ui: MsiSetInternalUiFn,
        set_external_ui_record: MsiSetExternalUiRecordFn,
        install_product_w: MsiInstallProductWFn,
        configure_product_ex_w: MsiConfigureProductExWFn,
        enum_related_products_w: MsiEnumRelatedProductsWFn,
        get_product_info_ex_w: MsiGetProductInfoExWFn,
        record_get_integer: MsiRecordGetIntegerFn,
        record_get_string_w: MsiRecordGetStringWFn,
        record_get_field_count: MsiRecordGetFieldCountFn,
    }

    // SAFETY: `MsiApi` holds function pointers into `msi.dll` loaded for the lifetime of the process.
    unsafe impl Send for MsiApi {}
    unsafe impl Sync for MsiApi {}

    impl MsiApi {
        pub fn load() -> Result<Self, u32> {
            let m = load_system32_dll("msi.dll");
            if m.is_null() {
                return Err(ERR_MSI_DLL_UNAVAILABLE);
            }
            unsafe {
                macro_rules! sym {
                    ($name:literal, $ty:ty) => {{
                        let Some(p) = GetProcAddress(m, concat!($name, "\0").as_ptr()) else {
                            return Err(ERR_MSI_DLL_UNAVAILABLE);
                        };
                        std::mem::transmute::<_, $ty>(p)
                    }};
                }
                Ok(Self {
                    _module: m,
                    set_internal_ui: sym!("MsiSetInternalUI", MsiSetInternalUiFn),
                    set_external_ui_record: sym!(
                        "MsiSetExternalUIRecord",
                        MsiSetExternalUiRecordFn
                    ),
                    install_product_w: sym!("MsiInstallProductW", MsiInstallProductWFn),
                    configure_product_ex_w: sym!(
                        "MsiConfigureProductExW",
                        MsiConfigureProductExWFn
                    ),
                    enum_related_products_w: sym!(
                        "MsiEnumRelatedProductsW",
                        MsiEnumRelatedProductsWFn
                    ),
                    get_product_info_ex_w: sym!("MsiGetProductInfoExW", MsiGetProductInfoExWFn),
                    record_get_integer: sym!("MsiRecordGetInteger", MsiRecordGetIntegerFn),
                    record_get_string_w: sym!("MsiRecordGetStringW", MsiRecordGetStringWFn),
                    record_get_field_count: sym!(
                        "MsiRecordGetFieldCount",
                        MsiRecordGetFieldCountFn
                    ),
                })
            }
        }

        /// Queries the per-machine installed product for our hardcoded `UPGRADE_CODE` (S5).
        ///
        /// Enumerates up to `MAX_RELATED_PRODUCTS` (64) related products, validates strict
        /// `{8-4-4-4-12}` GUID syntax, and verifies `MSIINSTALLCONTEXT_MACHINE` via
        /// `MsiGetProductInfoExW`, skipping any per-user products.
        pub fn detect_installed(&self) -> Result<Option<(String, Option<Version>)>, u32> {
            let upg_w = wide_nul(UPGRADE_CODE);
            select_machine_product(
                MAX_RELATED_PRODUCTS,
                |i_product_index| {
                    let mut prod_buf = [0u16; 40];
                    // SAFETY: `prod_buf` is >= 39 WCHARs as required by MsiEnumRelatedProductsW.
                    let rc = unsafe {
                        (self.enum_related_products_w)(
                            upg_w.as_ptr(),
                            0,
                            i_product_index,
                            prod_buf.as_mut_ptr(),
                        )
                    };
                    if rc == ERROR_NO_MORE_ITEMS {
                        return Ok(None);
                    }
                    if rc != ERROR_SUCCESS {
                        return Err(rc);
                    }
                    let end = prod_buf
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(prod_buf.len());
                    Ok(Some(String::from_utf16_lossy(&prod_buf[..end])))
                },
                |product_code| self.query_machine_product_version(product_code),
            )
        }

        /// Queries `VersionString` strictly within `MSIINSTALLCONTEXT_MACHINE`.
        ///
        /// Returns `Some(Option<Version>)` iff `product_code` is registered per-machine
        /// (`MsiGetProductInfoExW` returned `ERROR_SUCCESS`), or `None` otherwise (e.g.
        /// `ERROR_UNKNOWN_PRODUCT` for a per-user installation).
        fn query_machine_product_version(&self, product_code: &str) -> Option<Option<Version>> {
            let pc_w = wide_nul(product_code);
            let prop_w = wide_nul("VersionString");
            let mut buf = [0u16; 64];
            let mut len = buf.len() as u32;
            // SAFETY: NUL-terminated GUID and property name, NULL user SID (required for
            // MSIINSTALLCONTEXT_MACHINE), and bounded UTF-16 output buffer.
            let rc = unsafe {
                (self.get_product_info_ex_w)(
                    pc_w.as_ptr(),
                    std::ptr::null(),
                    MSIINSTALLCONTEXT_MACHINE,
                    prop_w.as_ptr(),
                    buf.as_mut_ptr(),
                    &mut len,
                )
            };
            if rc != ERROR_SUCCESS {
                return None;
            }
            let ver = if len > 0 && (len as usize) < buf.len() {
                let s = String::from_utf16_lossy(&buf[..len as usize]);
                Version::parse_msi_version(&s).ok()
            } else {
                None
            };
            Some(ver)
        }

        fn read_record_string(&self, rec: MsiHandle, field: u32) -> String {
            let mut buf = [0u16; 256];
            let mut len = buf.len() as u32;
            // SAFETY: bounded read of MSI record field.
            let rc = unsafe { (self.record_get_string_w)(rec, field, buf.as_mut_ptr(), &mut len) };
            if rc == ERROR_SUCCESS {
                let n = (len as usize).min(buf.len());
                return String::from_utf16_lossy(&buf[..n]);
            }
            if rc == ERROR_MORE_DATA && len < 4096 {
                let mut big = vec![0u16; len as usize + 1];
                let mut blen = big.len() as u32;
                // SAFETY: resized buffer fits `len + 1`.
                let rc2 =
                    unsafe { (self.record_get_string_w)(rec, field, big.as_mut_ptr(), &mut blen) };
                if rc2 == ERROR_SUCCESS {
                    let n = (blen as usize).min(big.len());
                    return String::from_utf16_lossy(&big[..n]);
                }
            }
            String::new()
        }

        /// Executes `MsiInstallProductW` with `INSTALLUILEVEL_NONE | INSTALLUILEVEL_UACONLY` and External UI callbacks.
        pub fn install_msi(
            &self,
            msi_path_wide: &[u16],
            properties_literal: &'static str,
            callbacks: UiCallbacks,
        ) -> u32 {
            let props_w = wide_nul(properties_literal);
            let _guard = match ExternalUiGuard::register(self, callbacks) {
                Ok(g) => g,
                Err(rc) => return rc,
            };
            // SAFETY: NUL-terminated path and compile-time literal property string.
            unsafe { (self.install_product_w)(msi_path_wide.as_ptr(), props_w.as_ptr()) }
        }

        /// Executes `MsiConfigureProductExW` for Repair (`INSTALLSTATE_DEFAULT`) or Uninstall (`INSTALLSTATE_ABSENT`).
        ///
        /// Re-verifies that `product_code` is currently registered in `MSIINSTALLCONTEXT_MACHINE`
        /// immediately before invoking `MsiConfigureProductExW`, failing closed with `1605`
        /// (`ERROR_UNKNOWN_PRODUCT`) if not per-machine.
        pub fn configure_product(
            &self,
            product_code: &str,
            install_state_absent: bool,
            properties_literal: &'static str,
            callbacks: UiCallbacks,
        ) -> u32 {
            if !cli::is_valid_guid(product_code) {
                return ERR_PRODUCT_CODE_INVALID;
            }
            if self.query_machine_product_version(product_code).is_none() {
                return ERROR_UNKNOWN_PRODUCT_CODE;
            }
            let pc_w = wide_nul(product_code);
            let props_w = wide_nul(properties_literal);
            let state = if install_state_absent {
                INSTALLSTATE_ABSENT
            } else {
                INSTALLSTATE_DEFAULT
            };
            let _guard = match ExternalUiGuard::register(self, callbacks) {
                Ok(g) => g,
                Err(rc) => return rc,
            };
            // SAFETY: validated per-machine GUID, Win32-compliant MsiConfigureProductExW signature, compile-time literal props.
            unsafe {
                (self.configure_product_ex_w)(
                    pc_w.as_ptr(),
                    INSTALLLEVEL_DEFAULT,
                    state,
                    props_w.as_ptr(),
                )
            }
        }

        /// Strictly headless quiet uninstall (`--uninstall --quiet`): zero UI, fail-closed `KEEPSETTINGS=1 KEEPMEMORY=1`,
        /// auto-`IDIGNORE` on `FilesInUse`, returns `1605` if no per-machine installation exists.
        pub fn quiet_uninstall(&self) -> u32 {
            match self.detect_installed() {
                Ok(Some((product_code, _))) => self.configure_product(
                    &product_code,
                    true,
                    cli::quiet_uninstall_properties(),
                    UiCallbacks::headless(),
                ),
                Ok(None) => ERROR_UNKNOWN_PRODUCT_CODE,
                Err(code) => code,
            }
        }
    }

    /// Callback hooks supplied by the UI (or headless runner) to the MSI External UI handler.
    pub struct UiCallbacks {
        pub quiet: bool,
        pub self_exe_name: &'static str,
        pub self_window_title: &'static str,
        pub cancel_flag: Arc<AtomicBool>,
        pub on_progress: Box<dyn Fn(Option<u8>, bool) + Send>,
        pub on_files_in_use: Box<dyn Fn(&[String]) -> i32 + Send>,
    }

    impl UiCallbacks {
        pub fn headless() -> Self {
            Self {
                quiet: true,
                self_exe_name: "",
                self_window_title: "",
                cancel_flag: Arc::new(AtomicBool::new(false)),
                on_progress: Box::new(|_, _| {}),
                on_files_in_use: Box::new(|_| IDIGNORE),
            }
        }
    }

    struct ExternalUiContext {
        api: *const MsiApi,
        self_pid: u32,
        progress: ProgressState,
        callbacks: UiCallbacks,
    }

    /// RAII guard that configures `INSTALLUILEVEL_NONE | INSTALLUILEVEL_UACONLY`, registers
    /// `MsiSetExternalUIRecord`, and unconditionally unregisters on drop before reclaiming
    /// the raw `ExternalUiContext` allocation (S6; avoids `Box` `noalias` UB under Stacked Borrows).
    struct ExternalUiGuard<'a> {
        api: &'a MsiApi,
        ctx: *mut ExternalUiContext,
    }

    impl<'a> ExternalUiGuard<'a> {
        fn register(api: &'a MsiApi, callbacks: UiCallbacks) -> Result<Self, u32> {
            // SAFETY: queries current PID.
            let self_pid = unsafe { GetCurrentProcessId() };
            let ctx = Box::new(ExternalUiContext {
                api: api as *const MsiApi,
                self_pid,
                progress: ProgressState::new(),
                callbacks,
            });
            let ctx_ptr = Box::into_raw(ctx);
            // SAFETY: E1 sets internal UI to NONE|UACONLY so Windows Installer triggers UAC without internal dialogs,
            // and registers our catch_unwind-protected record handler with a raw pointer whose provenance stays
            // live until `Drop` unregisters and reclaims it via `Box::from_raw`.
            let rc = unsafe {
                (api.set_internal_ui)(
                    INSTALLUILEVEL_NONE | INSTALLUILEVEL_UACONLY,
                    std::ptr::null_mut(),
                );
                let mut prev: Option<InstallUiHandlerRecord> = None;
                (api.set_external_ui_record)(
                    Some(external_ui_record_trampoline),
                    EXTERNAL_UI_FILTER,
                    ctx_ptr as *const c_void,
                    &mut prev,
                )
            };
            if rc != ERROR_SUCCESS {
                // SAFETY: registration failed so MSI cannot invoke the callback; reclaim allocation now.
                unsafe {
                    drop(Box::from_raw(ctx_ptr));
                }
                return Err(rc);
            }
            Ok(Self { api, ctx: ctx_ptr })
        }
    }

    impl Drop for ExternalUiGuard<'_> {
        fn drop(&mut self) {
            // SAFETY: unregisters external UI handler FIRST so MSI can never invoke a dangling context,
            // THEN reclaims the `Box::into_raw` allocation.
            unsafe {
                let mut prev: Option<InstallUiHandlerRecord> = None;
                let _ =
                    (self.api.set_external_ui_record)(None, 0, std::ptr::null(), &mut prev);
                drop(Box::from_raw(self.ctx));
            }
        }
    }

    unsafe extern "system" fn external_ui_record_trampoline(
        context: *mut c_void,
        message_type: u32,
        record: MsiHandle,
    ) -> i32 {
        guard::run(0, || {
            if context.is_null() {
                return 0;
            }
            // SAFETY: `context` points to a live `ExternalUiContext` owned via raw pointer by `ExternalUiGuard`
            // on the calling thread; no live `Box` aliases it until after unregister in `Drop`.
            let ctx = unsafe { &mut *(context as *mut ExternalUiContext) };
            let api = unsafe { &*ctx.api };

            let msg_kind = message_type & INSTALLMESSAGE_MASK;
            if ctx.callbacks.cancel_flag.load(Ordering::Acquire)
                && matches!(
                    msg_kind,
                    INSTALLMESSAGE_PROGRESS
                        | INSTALLMESSAGE_ACTIONSTART
                        | INSTALLMESSAGE_ACTIONDATA
                )
            {
                return IDCANCEL;
            }

            match msg_kind {
                INSTALLMESSAGE_PROGRESS => {
                    if record != 0 {
                        // SAFETY: valid MSI record handle passed by Windows Installer.
                        let f1 = unsafe { (api.record_get_integer)(record, 1) };
                        let f2 = unsafe { (api.record_get_integer)(record, 2) };
                        let f3 = unsafe { (api.record_get_integer)(record, 3) };
                        let f4 = unsafe { (api.record_get_integer)(record, 4) };
                        ctx.progress.on_progress_record(f1, f2, f3, f4);
                        (ctx.callbacks.on_progress)(
                            ctx.progress.percent(),
                            ctx.progress.is_rollback(),
                        );
                    }
                    IDOK
                }
                INSTALLMESSAGE_ACTIONSTART => {
                    ctx.progress.on_action_start();
                    IDOK
                }
                INSTALLMESSAGE_ACTIONDATA => {
                    ctx.progress.on_action_data();
                    (ctx.callbacks.on_progress)(
                        ctx.progress.percent(),
                        ctx.progress.is_rollback(),
                    );
                    IDOK
                }
                INSTALLMESSAGE_FILESINUSE => {
                    if ctx.callbacks.quiet {
                        return IDIGNORE;
                    }
                    if record == 0 {
                        return IDIGNORE;
                    }
                    // SAFETY: reads field count from valid MSI record.
                    let count = unsafe { (api.record_get_field_count)(record) };
                    let count = if count == MSI_NULL_INTEGER as u32 {
                        0
                    } else {
                        count.min(64)
                    };
                    let mut pairs = Vec::new();
                    let mut i = 1u32;
                    while i <= count {
                        let first = api.read_record_string(record, i);
                        let second = if i + 1 <= count {
                            api.read_record_string(record, i + 1)
                        } else {
                            String::new()
                        };
                        pairs.push((first, second));
                        i += 2;
                    }
                    let others = progress::filter_files_in_use(
                        &pairs,
                        ctx.self_pid,
                        ctx.callbacks.self_exe_name,
                        ctx.callbacks.self_window_title,
                    );
                    if others.is_empty() {
                        // Self-only (e.g., shanjie-maintain.exe): silently ignore without prompting (S6).
                        IDIGNORE
                    } else {
                        (ctx.callbacks.on_files_in_use)(&others)
                    }
                }
                INSTALLMESSAGE_FATALEXIT | INSTALLMESSAGE_ERROR => {
                    // Suppress internal dialogs; final numeric return code drives our R2-safe error page (S6).
                    IDOK
                }
                _ => 0,
            }
        })
    }
}

#[cfg(windows)]
pub use win_impl::{MsiApi, UiCallbacks};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msi_h_constants_match_windows_sdk() {
        assert_eq!(MSIINSTALLCONTEXT_MACHINE, 4);
        assert_eq!(MAX_RELATED_PRODUCTS, 64);
        assert_eq!(INSTALLUILEVEL_NONE, 2);
        assert_eq!(INSTALLUILEVEL_UACONLY, 0x200);
        assert_eq!(INSTALLUILEVEL_NONE | INSTALLUILEVEL_UACONLY, 0x202);
        assert_eq!(INSTALLSTATE_ABSENT, 2);
        assert_eq!(INSTALLSTATE_DEFAULT, 5);
        assert_eq!(INSTALLLEVEL_DEFAULT, 0);
        assert_eq!(INSTALLMESSAGE_FATALEXIT, 0x0000_0000);
        assert_eq!(INSTALLMESSAGE_ERROR, 0x0100_0000);
        assert_eq!(INSTALLMESSAGE_FILESINUSE, 0x0500_0000);
        assert_eq!(INSTALLMESSAGE_ACTIONSTART, 0x0800_0000);
        assert_eq!(INSTALLMESSAGE_ACTIONDATA, 0x0900_0000);
        assert_eq!(INSTALLMESSAGE_PROGRESS, 0x0A00_0000);
        assert_eq!(INSTALLMESSAGE_MASK, 0xFF00_0000);
        assert_eq!(INSTALLLOGMODE_FATALEXIT, 1 << 0);
        assert_eq!(INSTALLLOGMODE_ERROR, 1 << 1);
        assert_eq!(INSTALLLOGMODE_WARNING, 1 << 2);
        assert_eq!(INSTALLLOGMODE_USER, 1 << 3);
        assert_eq!(INSTALLLOGMODE_FILESINUSE, 1 << 5);
        assert_eq!(INSTALLLOGMODE_ACTIONSTART, 1 << 8);
        assert_eq!(INSTALLLOGMODE_ACTIONDATA, 1 << 9);
        assert_eq!(INSTALLLOGMODE_PROGRESS, 1 << 10);
    }

    #[test]
    fn select_machine_product_skips_per_user_and_returns_first_machine() {
        let entries = [
            "{11111111-1111-1111-1111-111111111111}",
            "{22222222-2222-2222-2222-222222222222}",
            "{33333333-3333-3333-3333-333333333333}",
            "{44444444-4444-4444-4444-444444444444}",
        ];
        let mut queried = Vec::new();
        let got = select_machine_product(
            MAX_RELATED_PRODUCTS,
            |idx| Ok(entries.get(idx as usize).map(|&s| s.to_owned())),
            |pc| {
                queried.push(pc.to_owned());
                if pc == entries[2] {
                    Some(Some(Version {
                        major: 0,
                        minor: 8,
                        patch: 1,
                    }))
                } else {
                    None
                }
            },
        );
        assert_eq!(
            got,
            Ok(Some((
                entries[2].to_owned(),
                Some(Version {
                    major: 0,
                    minor: 8,
                    patch: 1
                })
            )))
        );
        // Must have skipped per-user entries 0 and 1, stopped at first per-machine entry 2, and never touched entry 3.
        assert_eq!(queried, vec![entries[0], entries[1], entries[2]]);
    }

    #[test]
    fn select_machine_product_returns_none_when_only_per_user_present() {
        let entries = [
            "{AAAAAAAA-AAAA-AAAA-AAAA-AAAAAAAAAAAA}",
            "{BBBBBBBB-BBBB-BBBB-BBBB-BBBBBBBBBBBB}",
        ];
        let got = select_machine_product(
            MAX_RELATED_PRODUCTS,
            |idx| Ok(entries.get(idx as usize).map(|&s| s.to_owned())),
            |_| None,
        );
        assert_eq!(got, Ok(None));
    }

    #[test]
    fn select_machine_product_is_bounded_at_max_entries() {
        let mut enum_calls = 0u32;
        let got = select_machine_product(
            MAX_RELATED_PRODUCTS,
            |idx| {
                enum_calls += 1;
                Ok(Some(format!("{{{:08X}-0000-0000-0000-000000000000}}", idx)))
            },
            |_| None,
        );
        assert_eq!(got, Ok(None));
        assert_eq!(enum_calls, MAX_RELATED_PRODUCTS);
    }

    #[test]
    fn select_machine_product_rejects_invalid_guid_and_propagates_enum_errors() {
        let mut machine_checked = false;
        let bad = select_machine_product(
            MAX_RELATED_PRODUCTS,
            |_| Ok(Some("not-a-guid".to_owned())),
            |_| {
                machine_checked = true;
                Some(None)
            },
        );
        assert_eq!(bad, Err(ERR_PRODUCT_CODE_INVALID));
        assert!(!machine_checked);

        let err = select_machine_product(
            MAX_RELATED_PRODUCTS,
            |idx| match idx {
                0 => Ok(Some("{11111111-1111-1111-1111-111111111111}".to_owned())),
                _ => Err(1610),
            },
            |_| None,
        );
        assert_eq!(err, Err(1610));
    }
}
