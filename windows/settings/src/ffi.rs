//! C-ABI FFI exports implementing `windows/settings/include/shanjie_settings_ffi.h`.
//!
//! Every exported function is wrapped in `guard::run(...)` so Rust panics never unwind across
//! `extern "C"` or leak diagnostic/typed payloads (R2).

use crate::guard;
use crate::helpers;
use crate::json::{JsonWriter, ObjWriter};
use crate::models::ModelRow;
use crate::updater::{UpdateState, UpdateStatus};
use shanjie_win_proto::settings::{Settings, HALF_PUNCT_DEFAULT_MASK, HALF_PUNCT_ITEMS};
use shanjie_win_proto::ClientConfig;
use std::ffi::{c_char, CStr, CString};
use std::ptr;

const SJ_SETTINGS_LAUNCH_GUI: i32 = -1;
const EXIT_SELF_CHECK: i32 = 2;
const EXIT_SETUP: i32 = 3;
const EXIT_ARGS: i32 = 4;

const VER_BYTES: &[u8] = shanjie_win_proto::APP_VERSION_STR.as_bytes();
const VER_CSTR_BUF: [u8; VER_BYTES.len() + 1] = {
    let mut buf = [0u8; VER_BYTES.len() + 1];
    let mut i = 0;
    while i < VER_BYTES.len() {
        buf[i] = VER_BYTES[i];
        i += 1;
    }
    buf
};

const PRODUCT_NAME_CSTR: &CStr = if cfg!(feature = "release-ids") {
    c"善解輸入法"
} else {
    c"善解輸入法（開發版）"
};

const WINDOW_TITLE_CSTR: &CStr = if cfg!(feature = "release-ids") {
    c"善解輸入法設定"
} else {
    c"善解輸入法（開發版）設定"
};

fn into_c_str(s: String) -> *mut c_char {
    match CString::new(s) {
        Ok(cs) => cs.into_raw(),
        Err(e) => {
            let cleaned: Vec<u8> = e.into_vec().into_iter().filter(|&b| b != 0).collect();
            // SAFETY: `cleaned` contains zero NUL bytes.
            unsafe { CString::from_vec_unchecked(cleaned) }.into_raw()
        }
    }
}

unsafe fn cstr_to_str<'a>(p: *const c_char) -> Option<&'a str> {
    if p.is_null() {
        return None;
    }
    // SAFETY: caller contract guarantees `p` is a valid NUL-terminated string.
    unsafe { CStr::from_ptr(p) }.to_str().ok()
}

#[cfg_attr(not(windows), allow(dead_code))]
fn write_update_fields(o: &mut ObjWriter<'_>, st: &UpdateState) {
    o.kv_bool("auto_check", st.auto_check);
    o.kv_bool("notify", st.notify);
    let status_str = match st.status {
        UpdateStatus::Never => "never",
        UpdateStatus::UpToDate => "up_to_date",
        UpdateStatus::Available => "available",
        UpdateStatus::Error => "error",
    };
    o.kv_str("status", status_str);
    match st.available_version {
        Some((ma, mi, pa)) => o.kv_arr("available_version", |a| {
            a.elem_u16(ma);
            a.elem_u16(mi);
            a.elem_u16(pa);
        }),
        None => o.kv_null("available_version"),
    }
    o.kv_str("status_text", &helpers::update_status_text(st, false));
}

#[cfg_attr(not(windows), allow(dead_code))]
fn write_host_fields(o: &mut ObjWriter<'_>, host_cfg: Option<ClientConfig>, diag_empty: bool) {
    o.kv_bool("connected", host_cfg.is_some());
    o.kv_u32("learning_status_flags", host_cfg.map_or(0, |c| u32::from(c.learning_status_flags)));
    o.kv_str("memory_status_text", helpers::memory_status_text(host_cfg));
    o.kv_u32("rerank_levels_mask", host_cfg.map_or(0, |c| u32::from(c.rerank_levels_mask)));
    o.kv_bool("rerank_level_enabled_by_host", helpers::rerank_level_enabled_by_host(host_cfg));
    o.kv_bool("diag_empty", diag_empty);
}

#[cfg_attr(not(windows), allow(dead_code))]
fn write_settings_fields(o: &mut ObjWriter<'_>, s: &Settings) {
    o.kv_u8("key_scheme", s.key_scheme);
    o.kv_u8("layout", s.layout);
    o.kv_u8("punct_layout", s.punct_layout);
    o.kv_bool("half_punct", s.half_punct);
    o.kv_u32("half_punct_mask", s.half_punct_mask);
    o.kv_u32("half_punct_default_mask", HALF_PUNCT_DEFAULT_MASK);
    o.kv_u8("profile_mode", s.profile_mode);
    o.kv_arr("app_profiles", |a| {
        for (name, &mode) in &s.app_profiles {
            a.elem_obj(|item| {
                item.kv_str("name", name);
                item.kv_u8("mode", mode);
            });
        }
    });
    o.kv_bool("prediction", s.prediction);
    o.kv_bool("browser_first_syllable", s.browser_first_syllable);
    o.kv_bool("abbreviation", s.abbreviation);
    o.kv_bool("english", s.english);
    o.kv_bool("english_reversal_guard", s.english_reversal_guard);
    o.kv_bool("english_key_order", s.english_key_order);
    o.kv_bool("english_overwrite", s.english_overwrite);
    o.kv_bool("cjk_spacing", s.cjk_spacing);
    o.kv_bool("demote_sensitive", s.demote_sensitive);
    o.kv_bool("rerank", s.rerank);
    o.kv_u8("rerank_level", s.rerank_level);
    o.kv_bool("pack_acg", s.pack_acg);
    o.kv_bool("pack_quotes", s.pack_quotes);
    o.kv_bool("pack_it", s.pack_it);
    o.kv_bool("pack_meme", s.pack_meme);
    o.kv_bool("pack_beauty", s.pack_beauty);
    o.kv_u32("fuzzy_flags", s.fuzzy_flags);
    o.kv_bool("tone3_sandhi", s.tone3_sandhi);
    o.kv_bool("candidate_vertical", s.candidate_vertical);
    o.kv_bool("diag_log", s.diag_log);
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn build_state_json(
    settings: &Settings,
    update: &UpdateState,
    host_cfg: Option<ClientConfig>,
    diag_empty: bool,
    acg_date: Option<&str>,
    models: &[ModelRow],
    running_apps: &[String],
) -> String {
    let mut j = JsonWriter::new();
    j.obj(|o| {
        o.kv_obj("settings", |so| write_settings_fields(so, settings));
        o.kv_obj("update", |uo| write_update_fields(uo, update));
        o.kv_obj("host", |ho| write_host_fields(ho, host_cfg, diag_empty));
        o.kv_opt_str("acg_date", acg_date);
        o.kv_arr("models", |a| {
            for m in models {
                let short_hash = &m.sha256[..8.min(m.sha256.len())];
                a.elem_obj(|mo| {
                    mo.kv_str("code", &m.code);
                    mo.kv_str("role", &m.role);
                    mo.kv_str("file", &m.file);
                    mo.kv_str("sha256_short", short_hash);
                });
            }
        });
        o.kv_arr("running_apps", |a| {
            for app in running_apps {
                a.elem_str(app);
            }
        });
        o.kv_arr("half_punct_items", |a| {
            for (idx, &(bit, label)) in HALF_PUNCT_ITEMS.iter().enumerate() {
                let group: u8 = if idx < 14 {
                    0
                } else if idx < 23 {
                    1
                } else {
                    2
                };
                a.elem_obj(|io| {
                    io.kv_u8("bit", bit);
                    io.kv_str("label", label);
                    io.kv_u8("group", group);
                });
            }
        });
    });
    j.into_string()
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn build_external_json(host_cfg: Option<ClientConfig>, diag_empty: bool, update: &UpdateState, running_apps: &[String]) -> String {
    let mut j = JsonWriter::new();
    j.obj(|o| {
        o.kv_obj("host", |ho| write_host_fields(ho, host_cfg, diag_empty));
        o.kv_obj("update", |uo| write_update_fields(uo, update));
        o.kv_arr("running_apps", |a| {
            for app in running_apps {
                a.elem_str(app);
            }
        });
    });
    j.into_string()
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn build_running_apps_json(running_apps: &[String]) -> String {
    let mut j = JsonWriter::new();
    j.arr(|a| {
        for app in running_apps {
            a.elem_str(app);
        }
    });
    j.into_string()
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn build_update_json(update: &UpdateState) -> String {
    let mut j = JsonWriter::new();
    j.obj(|uo| write_update_fields(uo, update));
    j.into_string()
}

pub(crate) fn build_diag_preview_json(ok: bool, empty: bool, clear_gen: u64, text_crlf: &str) -> String {
    let mut j = JsonWriter::new();
    j.obj(|o| {
        o.kv_bool("ok", ok);
        o.kv_bool("empty", empty);
        o.kv_u64("clear_gen", clear_gen);
        o.kv_str("text", text_crlf);
    });
    j.into_string()
}

#[cfg(windows)]
static GUI_MUTEX_HANDLE: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

#[no_mangle]
pub extern "C" fn sj_settings_preflight_and_headless() -> i32 {
    guard::run(EXIT_SETUP, || {
        #[cfg(windows)]
        {
            use crate::helpers::{
                activate_existing_gui_window, clear_learning_mutex_name, mutex_name, open_update_mutex_name, parse_cli_mode, run_clear_learning_dialog, self_check, updater_mutex_name,
                CliMode,
            };
            use crate::{token, updater};
            use windows::core::PCWSTR;
            use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
            use windows::Win32::System::LibraryLoader::{
                SetDefaultDllDirectories, SetDllDirectoryW, LOAD_LIBRARY_SEARCH_SYSTEM32,
            };
            use windows::Win32::System::Threading::CreateMutexW;

            // 1. Silent panic hook (R2).
            guard::install_hook();

            // 2. Strict token self-check (plain unpackaged Medium desktop user).
            let Some(me) = token::process_facts().filter(self_check) else {
                return EXIT_SELF_CHECK;
            };

            // 3. Closed-world CLI parsing before DLL directory setup (GUI vs headless flags differ).
            let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
            let Some(mode) = parse_cli_mode(&args) else {
                return EXIT_ARGS;
            };

            let Some(sid) = token::sid_string(&me.user) else {
                return EXIT_SETUP;
            };

            match mode {
                CliMode::CheckUpdate => {
                    // SAFETY: constant Win32 flag.
                    if unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) }.is_err() {
                        return EXIT_SETUP;
                    }
                    let mname: Vec<u16> = updater_mutex_name(&sid, me.session).encode_utf16().chain([0]).collect();
                    // SAFETY: NUL-terminated mutex name; closed before return.
                    let Ok(mutex) = (unsafe { CreateMutexW(None, false, PCWSTR(mname.as_ptr())) }) else {
                        return EXIT_SETUP;
                    };
                    // SAFETY: reads Win32 last error immediately after `CreateMutexW`.
                    let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
                    if !already {
                        guard::run((), updater::run_background_check);
                    }
                    // SAFETY: handle created above.
                    unsafe {
                        let _ = CloseHandle(mutex);
                    }
                    0
                }
                CliMode::ClearLearning => {
                    // SAFETY: constant Win32 flag.
                    if unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) }.is_err() {
                        return EXIT_SETUP;
                    }
                    let mname: Vec<u16> = clear_learning_mutex_name(&sid, me.session).encode_utf16().chain([0]).collect();
                    // SAFETY: NUL-terminated mutex name; closed before return.
                    let Ok(mutex) = (unsafe { CreateMutexW(None, false, PCWSTR(mname.as_ptr())) }) else {
                        return EXIT_SETUP;
                    };
                    // SAFETY: reads Win32 last error immediately after `CreateMutexW`.
                    let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
                    if !already {
                        guard::run((), || {
                            let _ = run_clear_learning_dialog(None, &me);
                        });
                    }
                    // SAFETY: handle created above.
                    unsafe {
                        let _ = CloseHandle(mutex);
                    }
                    0
                }
                CliMode::OpenUpdate => {
                    // SAFETY: constant Win32 flag.
                    if unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) }.is_err() {
                        return EXIT_SETUP;
                    }
                    let mname: Vec<u16> = open_update_mutex_name(&sid, me.session).encode_utf16().chain([0]).collect();
                    // SAFETY: NUL-terminated mutex name; closed before return.
                    let Ok(mutex) = (unsafe { CreateMutexW(None, false, PCWSTR(mname.as_ptr())) }) else {
                        return EXIT_SETUP;
                    };
                    // SAFETY: reads Win32 last error immediately after `CreateMutexW`.
                    let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
                    if !already {
                        guard::run((), updater::run_open_update);
                    }
                    // SAFETY: handle created above.
                    unsafe {
                        let _ = CloseHandle(mutex);
                    }
                    0
                }
                CliMode::Gui => {
                    // Remove CWD from the DLL search order without calling SetDefaultDllDirectories(),
                    // which breaks WinUI 3 / MRM LOAD_WITH_ALTERED_SEARCH_PATH resource loads.
                    const EMPTY_WSTR: [u16; 1] = [0];
                    // SAFETY: constant NUL-terminated empty UTF-16 string.
                    if unsafe { SetDllDirectoryW(PCWSTR(EMPTY_WSTR.as_ptr())) }.is_err() {
                        return EXIT_SETUP;
                    }
                    let mname: Vec<u16> = mutex_name(&sid, me.session).encode_utf16().chain([0]).collect();
                    // SAFETY: NUL-terminated mutex name.
                    let Ok(mutex) = (unsafe { CreateMutexW(None, false, PCWSTR(mname.as_ptr())) }) else {
                        return EXIT_SETUP;
                    };
                    // SAFETY: reads Win32 last error immediately after `CreateMutexW`.
                    let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
                    if already {
                        activate_existing_gui_window();
                        // SAFETY: duplicate handle from already-running instance.
                        unsafe {
                            let _ = CloseHandle(mutex);
                        }
                        return 0;
                    }
                    // Keep the GUI single-instance mutex open until process exit.
                    GUI_MUTEX_HANDLE.store(mutex.0 as isize, std::sync::atomic::Ordering::Release);
                    SJ_SETTINGS_LAUNCH_GUI
                }
            }
        }
        #[cfg(not(windows))]
        {
            let _ = SJ_SETTINGS_LAUNCH_GUI;
            let _ = EXIT_SELF_CHECK;
            let _ = EXIT_ARGS;
            EXIT_SETUP
        }
    })
}

#[no_mangle]
pub extern "C" fn sj_settings_free_str(ptr: *mut c_char) {
    guard::run((), || {
        if !ptr.is_null() {
            // SAFETY: `ptr` was allocated by `CString::into_raw` in this library.
            unsafe {
                drop(CString::from_raw(ptr));
            }
        }
    });
}

#[no_mangle]
pub extern "C" fn sj_settings_is_release_ids() -> i32 {
    guard::run(0, || i32::from(cfg!(feature = "release-ids")))
}

#[no_mangle]
pub extern "C" fn sj_settings_product_name() -> *const c_char {
    debug_assert_eq!(helpers::product_name().as_bytes(), PRODUCT_NAME_CSTR.to_bytes());
    PRODUCT_NAME_CSTR.as_ptr()
}

#[no_mangle]
pub extern "C" fn sj_settings_window_title() -> *const c_char {
    debug_assert_eq!(helpers::window_title_str().as_bytes(), WINDOW_TITLE_CSTR.to_bytes());
    WINDOW_TITLE_CSTR.as_ptr()
}

#[no_mangle]
pub extern "C" fn sj_settings_app_version() -> *const c_char {
    VER_CSTR_BUF.as_ptr().cast::<c_char>()
}

#[no_mangle]
pub extern "C" fn sj_settings_load_state_json() -> *mut c_char {
    guard::run(ptr::null_mut(), || {
        #[cfg(windows)]
        {
            let me = crate::token::process_facts().filter(helpers::self_check);
            let settings = crate::reg::read_settings();
            let update = crate::reg::read_update_state();
            let host_cfg = me.as_ref().and_then(crate::pipe::get_config);
            let diag_empty = me.as_ref().and_then(crate::pipe::get_diag).is_none_or(|d| d.empty);
            let acg_date = helpers::read_acg_data_date();
            let models = crate::models::load_installed_models();
            let running_apps = me.as_ref().map(helpers::enumerate_same_user_running_apps).unwrap_or_default();
            into_c_str(build_state_json(&settings, &update, host_cfg, diag_empty, acg_date.as_deref(), &models, &running_apps))
        }
        #[cfg(not(windows))]
        {
            ptr::null_mut()
        }
    })
}

#[no_mangle]
pub extern "C" fn sj_settings_refresh_external_json() -> *mut c_char {
    guard::run(ptr::null_mut(), || {
        #[cfg(windows)]
        {
            let me = crate::token::process_facts().filter(helpers::self_check);
            let host_cfg = me.as_ref().and_then(crate::pipe::get_config);
            let diag_empty = me.as_ref().and_then(crate::pipe::get_diag).is_none_or(|d| d.empty);
            let update = crate::reg::read_update_state();
            let running_apps = me.as_ref().map(helpers::enumerate_same_user_running_apps).unwrap_or_default();
            into_c_str(build_external_json(host_cfg, diag_empty, &update, &running_apps))
        }
        #[cfg(not(windows))]
        {
            ptr::null_mut()
        }
    })
}

#[no_mangle]
pub extern "C" fn sj_settings_enum_running_apps_json() -> *mut c_char {
    guard::run(ptr::null_mut(), || {
        #[cfg(windows)]
        {
            let running_apps = crate::token::process_facts()
                .filter(helpers::self_check)
                .map(|me| helpers::enumerate_same_user_running_apps(&me))
                .unwrap_or_default();
            into_c_str(build_running_apps_json(&running_apps))
        }
        #[cfg(not(windows))]
        {
            ptr::null_mut()
        }
    })
}

#[no_mangle]
pub extern "C" fn sj_settings_write_dword(val_name_utf8: *const c_char, value: u32) -> i32 {
    guard::run(0, || {
        // SAFETY: caller provides NULL or valid NUL-terminated UTF-8 pointer.
        let Some(name) = (unsafe { cstr_to_str(val_name_utf8) }) else {
            return 0;
        };
        let Some(clamped) = helpers::validate_settings_dword(name, value) else {
            return 0;
        };
        #[cfg(windows)]
        {
            i32::from(crate::reg::write_dword(name, clamped).is_ok())
        }
        #[cfg(not(windows))]
        {
            let _ = clamped;
            0
        }
    })
}

#[no_mangle]
pub extern "C" fn sj_settings_write_update_flag(is_notify: i32, enabled: i32) -> i32 {
    guard::run(0, || {
        let on = enabled != 0;
        #[cfg(windows)]
        {
            let res = if is_notify == 0 {
                crate::reg::write_update_auto_check(on)
            } else {
                crate::reg::write_update_notify(on)
            };
            i32::from(res.is_ok())
        }
        #[cfg(not(windows))]
        {
            let _ = (is_notify, on);
            0
        }
    })
}

#[no_mangle]
pub extern "C" fn sj_settings_upsert_app_profile(raw_name_utf8: *const c_char, mode: u32, out_sanitized_utf8: *mut *mut c_char, out_err_utf8: *mut *mut c_char) -> i32 {
    // Always clear out-pointers first, even if panicking or returning early.
    if !out_sanitized_utf8.is_null() {
        // SAFETY: caller provides valid writable out-pointer when non-NULL.
        unsafe { *out_sanitized_utf8 = ptr::null_mut() };
    }
    if !out_err_utf8.is_null() {
        // SAFETY: caller provides valid writable out-pointer when non-NULL.
        unsafe { *out_err_utf8 = ptr::null_mut() };
    }

    guard::run(0, || {
        // SAFETY: caller provides NULL or valid NUL-terminated UTF-8 pointer.
        let Some(raw) = (unsafe { cstr_to_str(raw_name_utf8) }) else {
            if !out_err_utf8.is_null() {
                // SAFETY: non-NULL out pointer checked above.
                unsafe {
                    *out_err_utf8 = into_c_str("請輸入合法檔名（例如 notepad.exe，僅限英數與 . _ -）。".to_owned());
                }
            }
            return 0;
        };
        #[cfg(windows)]
        {
            let mut settings = crate::reg::read_settings();
            let clamped_mode = mode.min(1) as u8;
            match helpers::validate_and_upsert_app_profile(&mut settings.app_profiles, raw, clamped_mode) {
                Ok(clean) => match crate::reg::write_app_profile(&clean, clamped_mode) {
                    Ok(()) => {
                        if !out_sanitized_utf8.is_null() {
                            // SAFETY: non-NULL out pointer checked above.
                            unsafe {
                                *out_sanitized_utf8 = into_c_str(clean);
                            }
                        }
                        1
                    }
                    Err(_) => {
                        if !out_err_utf8.is_null() {
                            // SAFETY: non-NULL out pointer checked above.
                            unsafe {
                                *out_err_utf8 = into_c_str("寫入設定失敗。".to_owned());
                            }
                        }
                        0
                    }
                },
                Err(msg) => {
                    if !out_err_utf8.is_null() {
                        // SAFETY: non-NULL out pointer checked above.
                        unsafe {
                            *out_err_utf8 = into_c_str(msg.to_owned());
                        }
                    }
                    0
                }
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (raw, mode);
            if !out_err_utf8.is_null() {
                // SAFETY: non-NULL out pointer checked above.
                unsafe {
                    *out_err_utf8 = into_c_str("僅支援 Windows 平台。".to_owned());
                }
            }
            0
        }
    })
}

#[no_mangle]
pub extern "C" fn sj_settings_delete_app_profile(name_utf8: *const c_char) -> i32 {
    guard::run(0, || {
        // SAFETY: caller provides NULL or valid NUL-terminated UTF-8 pointer.
        let Some(name) = (unsafe { cstr_to_str(name_utf8) }) else {
            return 0;
        };
        #[cfg(windows)]
        {
            i32::from(crate::reg::delete_app_profile(name).is_ok())
        }
        #[cfg(not(windows))]
        {
            let _ = name;
            0
        }
    })
}

#[no_mangle]
pub extern "C" fn sj_settings_clear_learning() -> i32 {
    guard::run(0, || {
        #[cfg(windows)]
        {
            use crate::pipe::{self, ClearPipeResult};
            let Some(me) = crate::token::process_facts().filter(helpers::self_check) else {
                return 0;
            };
            let cleared = match pipe::clear_learning_status(&me) {
                ClearPipeResult::HostAnswered(v) => v,
                ClearPipeResult::HostNotRunning => crate::clear_offline::clear().unwrap_or(false),
                ClearPipeResult::Failed => false,
            };
            i32::from(cleared)
        }
        #[cfg(not(windows))]
        {
            0
        }
    })
}

#[no_mangle]
pub extern "C" fn sj_settings_get_diag_preview_json() -> *mut c_char {
    guard::run(ptr::null_mut(), || {
        #[cfg(windows)]
        {
            let snap = crate::token::process_facts()
                .filter(helpers::self_check)
                .and_then(|me| crate::pipe::get_diag(&me));
            match snap {
                Some(d) => {
                    let raw = String::from_utf16_lossy(&d.text);
                    let norm = helpers::normalize_crlf(&raw);
                    into_c_str(build_diag_preview_json(true, d.empty, d.clear_gen, &norm))
                }
                None => into_c_str(build_diag_preview_json(false, true, 0, "")),
            }
        }
        #[cfg(not(windows))]
        {
            into_c_str(build_diag_preview_json(false, true, 0, ""))
        }
    })
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn recheck_diag_gen(clear_gen: u64, empty: bool) -> Option<u64> {
    if empty {
        None
    } else {
        Some(clear_gen)
    }
}

#[no_mangle]
pub extern "C" fn sj_settings_copy_diag_checked(hwnd: isize, preview_clear_gen: u64, text_utf8: *const c_char) -> i32 {
    guard::run(-1, || {
        // SAFETY: caller provides NULL or valid NUL-terminated UTF-8 pointer.
        let Some(text) = (unsafe { cstr_to_str(text_utf8) }) else {
            return -1;
        };
        #[cfg(windows)]
        {
            use crate::diag_ui::{self, CopyOutcome};
            use std::ffi::c_void;
            use windows::Win32::Foundation::HWND;

            let Some(me) = crate::token::process_facts().filter(helpers::self_check) else {
                return -1;
            };
            let owner = if hwnd != 0 { Some(HWND(hwnd as *mut c_void)) } else { None };
            let utf16: Vec<u16> = text.encode_utf16().collect();
            match diag_ui::copy_diag_checked(owner, &utf16, preview_clear_gen, || {
                crate::pipe::get_diag(&me).and_then(|d| recheck_diag_gen(d.clear_gen, d.empty))
            }) {
                CopyOutcome::Copied => 1,
                CopyOutcome::Aborted => 0,
                CopyOutcome::Failed => -1,
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (hwnd, preview_clear_gen, text);
            -1
        }
    })
}

#[no_mangle]
pub extern "C" fn sj_settings_check_update_now_json() -> *mut c_char {
    guard::run(ptr::null_mut(), || {
        #[cfg(windows)]
        {
            let st = crate::updater::check_now();
            into_c_str(build_update_json(&st))
        }
        #[cfg(not(windows))]
        {
            ptr::null_mut()
        }
    })
}

#[no_mangle]
pub extern "C" fn sj_settings_open_download_page(hwnd: isize, major: u32, minor: u32, patch: u32) -> i32 {
    guard::run(0, || {
        let (Ok(ma), Ok(mi), Ok(pa)) = (u16::try_from(major), u16::try_from(minor), u16::try_from(patch)) else {
            return 0;
        };
        #[cfg(windows)]
        {
            use std::ffi::c_void;
            use windows::Win32::Foundation::HWND;

            let owner = if hwnd != 0 { Some(HWND(hwnd as *mut c_void)) } else { None };
            i32::from(crate::updater::open_download_page_checked(owner, (ma, mi, pa)))
        }
        #[cfg(not(windows))]
        {
            let _ = (hwnd, ma, mi, pa);
            0
        }
    })
}

#[no_mangle]
pub extern "C" fn sj_settings_open_website(hwnd: isize) -> i32 {
    guard::run(0, || {
        #[cfg(windows)]
        {
            use std::ffi::c_void;
            use windows::Win32::Foundation::HWND;

            let owner = if hwnd != 0 { Some(HWND(hwnd as *mut c_void)) } else { None };
            i32::from(helpers::open_website(owner))
        }
        #[cfg(not(windows))]
        {
            let _ = hwnd;
            0
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use shanjie_win_proto::settings::{
        VAL_ABBREVIATION, VAL_BROWSER_FIRST_SYLLABLE, VAL_CANDIDATE_VERTICAL, VAL_CJK_SPACING, VAL_DEMOTE_SENSITIVE, VAL_DIAG_LOG, VAL_ENGLISH, VAL_ENGLISH_KEY_ORDER, VAL_ENGLISH_OVERWRITE,
        VAL_ENGLISH_REVERSAL_GUARD, VAL_FUZZY_FLAGS, VAL_HALF_PUNCT, VAL_HALF_PUNCT_MASK, VAL_KEY_SCHEME, VAL_LAYOUT, VAL_PACK_ACG, VAL_PACK_BEAUTY, VAL_PACK_IT, VAL_PACK_MEME, VAL_PACK_QUOTES,
        VAL_PREDICTION, VAL_PROFILE_MODE, VAL_PUNCT_LAYOUT, VAL_RERANK, VAL_RERANK_LEVEL, VAL_TONE3_SANDHI,
    };

    #[test]
    fn state_json_matches_ffi_contract_and_escapes_strings() {
        let mut s = Settings::default();
        s.app_profiles.insert("code.exe".to_owned(), 1);
        s.app_profiles.insert("notepad.exe".to_owned(), 0);

        let upd = UpdateState {
            auto_check: true,
            notify: false,
            last_check_unix: 123,
            status: UpdateStatus::Available,
            available_version: Some((1, 2, 3)),
        };

        let host_cfg = Some(ClientConfig {
            learning_status_flags: 0,
            rerank_levels_mask: 0b111,
            ..ClientConfig::default()
        });

        let models = vec![ModelRow {
            file: "bigram.sjlm".to_owned(),
            sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_owned(),
            role: "通語".to_owned(),
            code: "SJ-LM".to_owned(),
        }];
        let running = vec!["notepad.exe".to_owned(), "wt.exe".to_owned()];

        let json = build_state_json(&s, &upd, host_cfg, false, Some("2026-10-22"), &models, &running);
        assert!(json.contains(r#""key_scheme":1,"layout":0,"punct_layout":0"#));
        assert!(json.contains(r#""half_punct_default_mask":6330879"#));
        assert!(json.contains(r#""app_profiles":[{"name":"code.exe","mode":1},{"name":"notepad.exe","mode":0}]"#));
        assert!(json.contains(r#""status":"available","available_version":[1,2,3],"status_text":"更新狀態：有新版本可用（1.2.3）。""#));
        assert!(json.contains(r#""connected":true,"learning_status_flags":0"#));
        assert!(json.contains(r#""rerank_levels_mask":7,"rerank_level_enabled_by_host":true,"diag_empty":false"#));
        assert!(json.contains(r#""acg_date":"2026-10-22""#));
        assert!(json.contains(r#""models":[{"code":"SJ-LM","role":"通語","file":"bigram.sjlm","sha256_short":"01234567"}]"#));
        assert!(json.contains(r#""running_apps":["notepad.exe","wt.exe"]"#));
        // All 27 half_punct_items in exact groups 0..14, 14..23, 23..27
        assert!(json.contains(r#"{"bit":21,"label":"`（·）","group":0}"#));
        assert!(json.contains(r#"{"bit":15,"label":"|（Shift+\\ ｜）","group":0}"#));
        assert!(json.contains(r#"{"bit":9,"label":"(（Shift+9 （）","group":1}"#));
        assert!(json.contains(r#"{"bit":25,"label":"\\（、／＼）","group":1}"#));
        assert!(json.contains(r#"{"bit":18,"label":"<（Shift+, ，）","group":2}"#));
        assert!(json.contains(r#"{"bit":16,"label":":（Shift+; ：）","group":2}"#));

        // Check external, running_apps, update, diag_preview JSON helpers too
        let ext = build_external_json(None, true, &UpdateState::default(), &[]);
        assert!(ext.contains(r#""connected":false"#));
        assert!(ext.contains(r#""status":"never","available_version":null"#));
        assert!(ext.contains(r#""running_apps":[]"#));

        assert_eq!(build_running_apps_json(&running), r#"["notepad.exe","wt.exe"]"#);
        let upd_json = build_update_json(&upd);
        assert!(upd_json.contains(r#""status":"available","available_version":[1,2,3]"#));
        assert_eq!(
            build_diag_preview_json(true, false, 9, "line1\r\nline\"2\""),
            r#"{"ok":true,"empty":false,"clear_gen":9,"text":"line1\r\nline\"2\""}"#
        );
        assert_eq!(helpers::normalize_crlf("a\nb\r\nc\n"), "a\r\nb\r\nc\r\n");
    }

    #[test]
    fn dword_allowlist_accepts_all_26_settings_keys_and_rejects_unknown_or_update_keys() {
        let all_26 = [
            VAL_KEY_SCHEME,
            VAL_LAYOUT,
            VAL_PUNCT_LAYOUT,
            VAL_HALF_PUNCT,
            VAL_HALF_PUNCT_MASK,
            VAL_PROFILE_MODE,
            VAL_PREDICTION,
            VAL_BROWSER_FIRST_SYLLABLE,
            VAL_ABBREVIATION,
            VAL_ENGLISH,
            VAL_ENGLISH_REVERSAL_GUARD,
            VAL_ENGLISH_KEY_ORDER,
            VAL_ENGLISH_OVERWRITE,
            VAL_CJK_SPACING,
            VAL_DEMOTE_SENSITIVE,
            VAL_RERANK,
            VAL_RERANK_LEVEL,
            VAL_PACK_ACG,
            VAL_PACK_QUOTES,
            VAL_PACK_IT,
            VAL_PACK_MEME,
            VAL_PACK_BEAUTY,
            VAL_FUZZY_FLAGS,
            VAL_TONE3_SANDHI,
            VAL_CANDIDATE_VERTICAL,
            VAL_DIAG_LOG,
        ];
        for key in all_26 {
            assert!(helpers::validate_settings_dword(key, 1).is_some(), "{key} must be allowlisted");
        }
        assert_eq!(helpers::validate_settings_dword(VAL_KEY_SCHEME, 99), Some(1));
        assert_eq!(helpers::validate_settings_dword(VAL_PROFILE_MODE, 99), Some(2));
        assert_eq!(helpers::validate_settings_dword(VAL_RERANK_LEVEL, 99), Some(2));
        assert_eq!(helpers::validate_settings_dword(VAL_HALF_PUNCT_MASK, 0xFFFF_FFFF), Some(0x07FF_FFFF));
        assert_eq!(helpers::validate_settings_dword(VAL_FUZZY_FLAGS, 0xFFFF_FFFF), Some(0x3F));
        assert_eq!(helpers::validate_settings_dword(VAL_PREDICTION, 42), Some(1));

        for rejected in ["", "ArbitraryKey", "UpdateAutoCheck", "UpdateNotify", "UpdateStatus", "KeyScheme\0"] {
            assert_eq!(helpers::validate_settings_dword(rejected, 1), None, "{rejected:?} must be rejected");
        }
    }

    #[test]
    fn ffi_null_pointer_safety_and_static_metadata() {
        // Freeing NULL is a safe no-op.
        sj_settings_free_str(ptr::null_mut());

        // Static metadata pointers are valid non-null NUL-terminated UTF-8.
        // SAFETY: returned pointers point to static NUL-terminated strings.
        unsafe {
            assert!(!sj_settings_product_name().is_null());
            assert!(!sj_settings_window_title().is_null());
            assert!(!sj_settings_app_version().is_null());
            let ver = CStr::from_ptr(sj_settings_app_version()).to_str().unwrap();
            assert_eq!(ver, shanjie_win_proto::APP_VERSION_STR);
        }
        assert_eq!(sj_settings_is_release_ids(), i32::from(cfg!(feature = "release-ids")));

        // Null pointers rejected safely without side effects.
        assert_eq!(sj_settings_write_dword(ptr::null(), 1), 0);
        let bad_key = CString::new("UpdateStatus").unwrap();
        assert_eq!(sj_settings_write_dword(bad_key.as_ptr(), 1), 0);
        assert_eq!(sj_settings_delete_app_profile(ptr::null()), 0);
        assert_eq!(sj_settings_copy_diag_checked(0, 0, ptr::null()), -1);
        assert_eq!(sj_settings_open_download_page(0, u32::MAX, 0, 0), 0);

        let mut out_sanitized = 1usize as *mut c_char;
        let mut out_err: *mut c_char = ptr::null_mut();
        assert_eq!(sj_settings_upsert_app_profile(ptr::null(), 0, &mut out_sanitized, &mut out_err), 0);
        assert!(out_sanitized.is_null());
        assert!(!out_err.is_null());
        sj_settings_free_str(out_err);

        // Both out pointers NULL is also safe.
        assert_eq!(sj_settings_upsert_app_profile(ptr::null(), 0, ptr::null_mut(), ptr::null_mut()), 0);
    }

    #[test]
    fn recheck_diag_gen_rejects_empty_snapshot_even_when_gen_matches() {
        assert_eq!(recheck_diag_gen(0, true), None);
        assert_eq!(recheck_diag_gen(7, true), None);
        assert_eq!(recheck_diag_gen(0, false), Some(0));
        assert_eq!(recheck_diag_gen(7, false), Some(7));
    }
}
