//! Anti-symlink HKCU settings reader and `RegNotifyChangeKeyValue` hot-reload watcher (WIN-W1 §1.3, W1-03, W1-04).
//!
//! Security invariants:
//! - Uses `RegOpenCurrentUser` + layer-by-layer `RegOpenKeyExW(..., REG_OPTION_OPEN_LINK, ...)` and rejects any
//!   layer whose `SymbolicLinkValue` has type `REG_LINK`.
//! - Never creates the settings key when absent: instead watches `HKCU\Software` non-recursively (`bWatchSubtree = false`)
//!   with `REG_NOTIFY_CHANGE_NAME`.
//! - Handles `ERROR_KEY_DELETED` by closing the key handle, falling back to `Settings::default()`, and switching back to
//!   watching `HKCU\Software`. Unexpected errors sleep 500 ms and never busy-spin.
//! - Coalesces burst writes with a 200 ms debounce, diffs against active `Settings` (ignoring unrelated subkeys like `Update\*`),
//!   and enforces a 500 ms minimum cooldown between `ShanjieShared` background rebuilds.
//! - Holds the process's sole `SharedHandle` on the single watcher thread so `shanjie_engine_new_shared` runs one call at a
//!   time strictly OUTSIDE `SHARED`; rebuild failure keeps the live engine running.

use crate::diag;
use crate::engine::{self, SharedHandle};
use crate::guard;
use crate::startup;
use shanjie_win_proto::settings::{self, Settings};
use std::path::PathBuf;
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_KEY_DELETED, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, ERROR_UNSUPPORTED_TYPE, HANDLE,
    WAIT_OBJECT_0,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumValueW, RegNotifyChangeKeyValue, RegOpenCurrentUser, RegOpenKeyExW, RegQueryValueExW, HKEY, KEY_NOTIFY, KEY_QUERY_VALUE, KEY_READ, REG_DWORD, REG_LINK,
    REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME, REG_OPTION_OPEN_LINK, REG_SAM_FLAGS, REG_VALUE_TYPE,
};
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject, INFINITE};

pub const DEBOUNCE: Duration = Duration::from_millis(200);
pub const REBUILD_COOLDOWN: Duration = Duration::from_millis(500);
const ERROR_BACKOFF: Duration = Duration::from_millis(500);
/// Hard cap on values enumerated under `AppProfiles` to bound work even if an attacker floods the key.
const MAX_ENUM_VALUES: u32 = 2048;

/// RAII wrapper around an opened `HKEY`.
pub struct RegKey(pub HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: handle opened by this module, closed once.
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

struct EventHandle(HANDLE);

impl Drop for EventHandle {
    fn drop(&mut self) {
        // SAFETY: event created by `CreateEventW`, closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Opens the current user's HKCU root via `RegOpenCurrentUser`.
pub fn open_hkcu(sam: REG_SAM_FLAGS) -> Result<RegKey, u32> {
    let mut h = HKEY::default();
    // SAFETY: valid out pointer; closed by `RegKey`.
    let rc = unsafe { RegOpenCurrentUser(sam.0, &mut h) };
    if rc == ERROR_SUCCESS {
        Ok(RegKey(h))
    } else {
        Err(rc.0)
    }
}

/// Returns `true` if `h` is a registry symbolic link (`SymbolicLinkValue` of type `REG_LINK`).
pub fn is_symlink(h: HKEY) -> bool {
    let mut ty = REG_VALUE_TYPE::default();
    let mut cb = 0u32;
    // SAFETY: `h` was opened with `KEY_QUERY_VALUE`; querying only type and size.
    let rc = unsafe { RegQueryValueExW(h, w!("SymbolicLinkValue"), None, Some(&mut ty), None, Some(&mut cb)) };
    (rc == ERROR_SUCCESS || rc == ERROR_MORE_DATA) && ty == REG_LINK
}

/// Opens one single subkey layer using `REG_OPTION_OPEN_LINK` and rejects it if it is a `REG_LINK`.
pub fn open_layer_nolink(parent: HKEY, layer: &str, sam: REG_SAM_FLAGS) -> Result<RegKey, u32> {
    let wname = wide_nul(layer);
    let mut h = HKEY::default();
    // SAFETY: `wname` is NUL-terminated; `REG_OPTION_OPEN_LINK` opens a link key as itself rather than following it.
    let rc = unsafe { RegOpenKeyExW(parent, PCWSTR(wname.as_ptr()), Some(REG_OPTION_OPEN_LINK.0), sam | KEY_QUERY_VALUE, &mut h) };
    if rc != ERROR_SUCCESS {
        return Err(rc.0);
    }
    let key = RegKey(h);
    if is_symlink(key.0) {
        return Err(ERROR_ACCESS_DENIED.0);
    }
    Ok(key)
}

/// Opens a `\`-separated subkey path under `root` layer by layer, rejecting any `REG_LINK` along the way.
pub fn open_path_nolink(root: HKEY, subkey_path: &str, final_sam: REG_SAM_FLAGS) -> Result<RegKey, u32> {
    let layers: Vec<&str> = subkey_path.split('\\').collect();
    if layers.is_empty() || layers.iter().any(|s| s.is_empty()) {
        return Err(ERROR_PATH_NOT_FOUND.0);
    }
    let mut cur: Option<RegKey> = None;
    let last = layers.len() - 1;
    for (i, layer) in layers.iter().enumerate() {
        let parent = cur.as_ref().map_or(root, |k| k.0);
        let sam = if i == last { final_sam } else { KEY_QUERY_VALUE };
        cur = Some(open_layer_nolink(parent, layer, sam)?);
    }
    cur.ok_or(ERROR_PATH_NOT_FOUND.0)
}

/// Reads a single `REG_DWORD` value directly from an already-verified non-link key handle.
/// Returns `(win32_rc, data)`. Wrong type or wrong byte count returns `ERROR_UNSUPPORTED_TYPE`.
pub fn query_dword(key: HKEY, name: &str) -> (u32, u32) {
    let wname = wide_nul(name);
    let mut ty = REG_VALUE_TYPE::default();
    let mut data = 0u32;
    let mut cb = std::mem::size_of::<u32>() as u32;
    // SAFETY: `data` is 4 bytes, `cb` is 4, `wname` is NUL-terminated.
    let rc = unsafe { RegQueryValueExW(key, PCWSTR(wname.as_ptr()), None, Some(&mut ty), Some((&mut data as *mut u32).cast::<u8>()), Some(&mut cb)) };
    if rc != ERROR_SUCCESS {
        return (rc.0, 0);
    }
    if ty != REG_DWORD || cb != 4 {
        return (ERROR_UNSUPPORTED_TYPE.0, 0);
    }
    (ERROR_SUCCESS.0, data)
}

/// Enumerates `(name, dword)` pairs under `AppProfiles` (bounded to `MAX_ENUM_VALUES`, skipping non-DWORD values).
fn read_app_profiles(settings_key: HKEY) -> Vec<(String, u32)> {
    let Ok(sub) = open_layer_nolink(settings_key, settings::SUBKEY_APP_PROFILES, KEY_READ) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut name_buf = vec![0u16; 256];
    for idx in 0..MAX_ENUM_VALUES {
        let mut name_len = name_buf.len() as u32;
        let mut ty = 0u32;
        let mut data = 0u32;
        let mut data_len = std::mem::size_of::<u32>() as u32;
        // SAFETY: valid buffers and out pointers; `sub.0` is an opened non-link key handle.
        let rc = unsafe {
            RegEnumValueW(
                sub.0,
                idx,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut ty),
                Some((&mut data as *mut u32).cast::<u8>()),
                Some(&mut data_len),
            )
        };
        if rc == ERROR_NO_MORE_ITEMS {
            break;
        }
        if rc == ERROR_SUCCESS && ty == REG_DWORD.0 && data_len == 4 {
            let name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            out.push((name, data));
        }
    }
    out
}

/// Startup read result: validated `Settings` plus timing event 71/76 source codes (0 missing, 1 valid, 2 invalid).
pub struct InitialSettings {
    pub settings: Settings,
    pub key_scheme_source: u64,
    pub rerank_source: u64,
}

/// Reads and clamps all settings under `root\subkey_path` without following `REG_LINK`s.
/// Missing keys, symlinks or read errors fall back safely to `Settings::default()`.
pub fn read_settings_from_key(root: HKEY, subkey_path: &str) -> InitialSettings {
    let key = match open_path_nolink(root, subkey_path, KEY_READ) {
        Ok(k) => k,
        Err(rc) => {
            let src = if rc == ERROR_FILE_NOT_FOUND.0 || rc == ERROR_PATH_NOT_FOUND.0 { 0 } else { 2 };
            return InitialSettings { settings: Settings::default(), key_scheme_source: src, rerank_source: src };
        }
    };
    let (ks_rc, ks_data) = query_dword(key.0, settings::VAL_KEY_SCHEME);
    let (_, key_scheme_source) = crate::server::key_scheme_from(ks_rc, ks_data);
    let (rr_rc, rr_data) = query_dword(key.0, settings::VAL_RERANK);
    let (_, rerank_source) = startup::rerank_from(rr_rc, rr_data);

    let profiles = read_app_profiles(key.0);
    let parsed = Settings::from_lookup(
        |name| {
            let (rc, data) = query_dword(key.0, name);
            (rc == ERROR_SUCCESS.0).then_some(data)
        },
        profiles,
    );
    InitialSettings { settings: parsed, key_scheme_source, rerank_source }
}

/// Reads initial settings from `HKCU\<IDS.settings_key>`.
pub fn read_initial_settings() -> InitialSettings {
    match open_hkcu(KEY_READ) {
        Ok(hkcu) => read_settings_from_key(hkcu.0, startup::settings_subkey()),
        Err(_) => InitialSettings { settings: Settings::default(), key_scheme_source: 2, rerank_source: 2 },
    }
}

/// Stateful reload driver: applies diffed settings with 500 ms rebuild cooldown, outside `SHARED`.
/// Separated from the OS event loop so unit tests can drive reload transitions directly.
pub struct ReloadDriver {
    dir: PathBuf,
    shared: Option<SharedHandle>,
    current: Settings,
    last_rebuild: Option<Instant>,
}

impl ReloadDriver {
    pub fn new(dir: PathBuf, shared: Option<SharedHandle>, initial: Settings) -> Self {
        Self { dir, shared, current: initial, last_rebuild: None }
    }

    /// Processes a freshly read `Settings` snapshot. Returns `true` if any active state changed
    /// (`affects_w1_anything` covers W1 engine setters, `Prediction`, `ClientConfig`, and `DiagLog`; `active_packs_mask` covers all 5 packs).
    pub fn apply(&mut self, next: Settings) -> bool {
        let profiles_changed = self.current.app_profiles != next.app_profiles;
        if !engine::affects_w7_anything(&self.current, &next) && !profiles_changed {
            // Unrelated change (e.g. `Update\*` subkey or unchanged values): do not touch engine or bump config_gen.
            self.current = next;
            return false;
        }
        if self.current.diag_log != next.diag_log {
            diag::set_enabled(next.diag_log);
        }
        let rebuild_needed = engine::affects_rebuild(&self.current, &next);
        if rebuild_needed {
            if let Some(prev) = self.last_rebuild {
                let elapsed = prev.elapsed();
                if elapsed < REBUILD_COOLDOWN {
                    std::thread::sleep(REBUILD_COOLDOWN - elapsed);
                }
            }
            self.last_rebuild = Some(Instant::now());
            let rebuilt = self.shared.as_ref().and_then(|s| engine::rebuild_from_shared(s, &self.dir, &next));
            if let Some(new_eng) = rebuilt {
                let gen = engine::install_rebuilt(new_eng, &next);
                diag::record_settings_reload(gen, next.key_scheme, next.rerank, engine::active_packs_mask(&next), true);
                self.current = next;
                return true;
            }
            // Rebuild failed: preserve existing live engine (never exit the host), keep all 5 old pack bits and layout,
            // and still apply non-rebuild settings / ClientConfig updates.
            let mut kept = next;
            kept.pack_acg = self.current.pack_acg;
            kept.pack_quotes = self.current.pack_quotes;
            kept.pack_it = self.current.pack_it;
            kept.pack_meme = self.current.pack_meme;
            kept.pack_beauty = self.current.pack_beauty;
            kept.layout = self.current.layout;
            let gen = engine::apply_settings_in_place(&kept);
            diag::record_settings_reload(gen, kept.key_scheme, kept.rerank, engine::active_packs_mask(&kept), false);
            self.current = kept;
            return true;
        }
        let gen = engine::apply_settings_in_place(&next);
        diag::record_settings_reload(gen, next.key_scheme, next.rerank, engine::active_packs_mask(&next), true);
        self.current = next;
        true
    }
}

/// Spawns the single settings watcher thread (owns the process's sole `SharedHandle`).
pub fn spawn_watcher(dir: PathBuf, shared: Option<SharedHandle>, initial: Settings) {
    let _ = std::thread::Builder::new().spawn(move || {
        guard::run((), || watcher_loop(dir, shared, initial));
    });
}

fn create_event() -> Option<EventHandle> {
    // SAFETY: unnamed manual-reset event, closed on drop.
    unsafe { CreateEventW(None, true, false, None) }.ok().map(EventHandle)
}

/// Watches `HKCU\<IDS.settings_key>` (or non-recursively `HKCU\Software` while absent) forever.
fn watcher_loop(dir: PathBuf, shared: Option<SharedHandle>, initial: Settings) {
    let mut driver = ReloadDriver::new(dir, shared, initial);
    watch_subkey_debounced(startup::settings_subkey(), DEBOUNCE, None, None, |fresh| {
        driver.apply(fresh);
    });
}

/// Core `RegNotifyChangeKeyValue` + debounce watch loop, parameterized so unit tests can drive
/// the exact production coalescing logic against a volatile HKCU test subkey and stop cleanly.
fn watch_subkey_debounced(
    subkey: &str,
    debounce: Duration,
    stop: Option<&std::sync::atomic::AtomicBool>,
    mut on_armed: Option<&mut dyn FnMut()>,
    mut on_settings: impl FnMut(Settings),
) {
    let Some(ev) = create_event() else { return };
    let stopped = || stop.is_some_and(|s| s.load(std::sync::atomic::Ordering::Acquire));

    while !stopped() {
        let Ok(hkcu) = open_hkcu(KEY_READ) else {
            std::thread::sleep(ERROR_BACKOFF);
            continue;
        };
        match open_path_nolink(hkcu.0, subkey, KEY_READ | KEY_NOTIFY) {
            Ok(key) => {
                while !stopped() {
                    // SAFETY: valid event handle.
                    unsafe {
                        let _ = ResetEvent(ev.0);
                    }
                    // Arm BEFORE reading so any write concurrent with the read signals `ev` for the next pass.
                    // Watch subtree (for `AppProfiles`); `Update\*` writes are filtered out by diff.
                    // SAFETY: `key.0` is an opened non-link key handle, `ev.0` is a valid event.
                    let rc = unsafe { RegNotifyChangeKeyValue(key.0, true, REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET, Some(ev.0), true) };
                    if rc == ERROR_KEY_DELETED {
                        // Key was deleted: close handle (by breaking), fall back to defaults, return to watching HKCU\Software.
                        on_settings(Settings::default());
                        break;
                    }
                    if rc != ERROR_SUCCESS {
                        std::thread::sleep(ERROR_BACKOFF);
                        break;
                    }
                    // Re-verify no symlink was introduced and read fresh settings.
                    let fresh = read_settings_from_key(hkcu.0, subkey).settings;
                    on_settings(fresh);
                    if open_path_nolink(hkcu.0, subkey, KEY_QUERY_VALUE).is_err() {
                        on_settings(Settings::default());
                        break;
                    }
                    if let Some(cb) = on_armed.as_deref_mut() {
                        cb();
                    }
                    // SAFETY: waiting on our own event handle (bounded timeout when a stop flag is supplied).
                    let wait_ms = if stop.is_some() { 100 } else { INFINITE };
                    loop {
                        if stopped() {
                            return;
                        }
                        let w = unsafe { WaitForSingleObject(ev.0, wait_ms) };
                        if w == WAIT_OBJECT_0 {
                            break;
                        }
                        if stop.is_none() {
                            std::thread::sleep(ERROR_BACKOFF);
                            break;
                        }
                    }
                    if stopped() {
                        return;
                    }
                    // Coalesce burst writes (200 ms debounce).
                    std::thread::sleep(debounce);
                }
            }
            Err(rc) if rc == ERROR_FILE_NOT_FOUND.0 || rc == ERROR_PATH_NOT_FOUND.0 => {
                // Key does not exist: NEVER create it; watch HKCU\Software non-recursively for subkey creation.
                on_settings(Settings::default());
                let Ok(sw) = open_layer_nolink(hkcu.0, "Software", KEY_READ | KEY_NOTIFY) else {
                    std::thread::sleep(ERROR_BACKOFF);
                    continue;
                };
                // SAFETY: valid event handle.
                unsafe {
                    let _ = ResetEvent(ev.0);
                }
                // SAFETY: non-recursive (`bWatchSubtree = false`) watch on `HKCU\Software` for child key creation.
                let rc = unsafe { RegNotifyChangeKeyValue(sw.0, false, REG_NOTIFY_CHANGE_NAME, Some(ev.0), true) };
                if rc != ERROR_SUCCESS {
                    std::thread::sleep(ERROR_BACKOFF);
                    continue;
                }
                // Re-check once after arming so a key created right before `RegNotifyChangeKeyValue` is not missed.
                if open_path_nolink(hkcu.0, subkey, KEY_QUERY_VALUE).is_ok() {
                    continue;
                }
                // SAFETY: waiting on our own event handle.
                let wait_ms = if stop.is_some() { 100 } else { INFINITE };
                loop {
                    if stopped() {
                        return;
                    }
                    let w = unsafe { WaitForSingleObject(ev.0, wait_ms) };
                    if w == WAIT_OBJECT_0 {
                        break;
                    }
                    if stop.is_none() {
                        break;
                    }
                }
                if stopped() {
                    return;
                }
                std::thread::sleep(debounce);
            }
            Err(_) => {
                // Symlink (`ERROR_ACCESS_DENIED`) or unexpected failure: fall back to defaults and back off.
                on_settings(Settings::default());
                std::thread::sleep(ERROR_BACKOFF);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use windows::Win32::System::Registry::{RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW, KEY_WRITE, REG_OPTION_VOLATILE};

    /// WIN-W1 §3.1: burst writes to HKCU within < 50 ms coalesce into a single reload callback after the 200 ms debounce window.
    #[test]
    fn hkcu_burst_writes_coalesce_into_one_debounced_reload() {
        let pid = std::process::id();
        let hkcu = open_hkcu(KEY_READ | KEY_WRITE).expect("RegOpenCurrentUser");
        let rel = format!(r"Software\shanjie-w1-test-debounce-{pid}");
        let rel_w = wide_nul(&rel);

        let mut h = HKEY::default();
        // SAFETY: volatile test key under current user's HKCU, deleted below.
        let rc = unsafe { RegCreateKeyExW(hkcu.0, PCWSTR(rel_w.as_ptr()), None, PCWSTR::null(), REG_OPTION_VOLATILE, KEY_WRITE, None, &mut h, None) };
        assert_eq!(rc, ERROR_SUCCESS, "create volatile debounce key");

        let armed = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let applies = Arc::new(Mutex::new(Vec::<Settings>::new()));

        let armed_t = Arc::clone(&armed);
        let stop_t = Arc::clone(&stop);
        let applies_t = Arc::clone(&applies);
        let rel_t = rel.clone();
        let watcher = std::thread::spawn(move || {
            let mut armed_cb = || {
                armed_t.store(true, Ordering::Release);
            };
            watch_subkey_debounced(&rel_t, DEBOUNCE, Some(&stop_t), Some(&mut armed_cb), |s| {
                if armed_t.load(Ordering::Acquire) {
                    applies_t.lock().unwrap().push(s);
                }
            });
        });

        let deadline = Instant::now() + Duration::from_secs(3);
        while !armed.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "watcher armed in time");
            std::thread::sleep(Duration::from_millis(5));
        }

        // Write 8 distinct DWORD values in a rapid burst (< 50 ms total), covering all 5 pack keys.
        let burst_start = Instant::now();
        let writes: [(&str, u32); 8] = [
            (settings::VAL_KEY_SCHEME, 0),
            (settings::VAL_RERANK_LEVEL, 2),
            (settings::VAL_DEMOTE_SENSITIVE, 0),
            (settings::VAL_PACK_ACG, 0),
            (settings::VAL_PACK_QUOTES, 1),
            (settings::VAL_PACK_IT, 0),
            (settings::VAL_PACK_MEME, 0),
            (settings::VAL_PACK_BEAUTY, 0),
        ];
        for (name, val) in writes {
            let nw = wide_nul(name);
            let bytes = val.to_le_bytes();
            // SAFETY: live volatile key handle and 4-byte DWORD buffer.
            let wrc = unsafe { RegSetValueExW(h, PCWSTR(nw.as_ptr()), None, REG_DWORD, Some(&bytes)) };
            assert_eq!(wrc, ERROR_SUCCESS);
        }
        assert!(burst_start.elapsed() < Duration::from_millis(150), "burst finished well within the 200 ms debounce window");

        // Wait past the 200 ms debounce window and allow the watcher one pass to read + invoke callback.
        let wait_until = Instant::now() + Duration::from_secs(3);
        while applies.lock().unwrap().is_empty() {
            assert!(Instant::now() < wait_until, "debounced reload fired");
            std::thread::sleep(Duration::from_millis(10));
        }
        // Give an extra 150 ms to verify no spurious duplicate reloads fire for the same burst.
        std::thread::sleep(Duration::from_millis(150));

        stop.store(true, Ordering::Release);
        watcher.join().expect("watcher thread exited cleanly");

        // SAFETY: close and delete volatile test key.
        unsafe {
            let _ = RegCloseKey(h);
            let _ = RegDeleteTreeW(hkcu.0, PCWSTR(rel_w.as_ptr()));
        }

        let got = applies.lock().unwrap();
        assert_eq!(got.len(), 1, "8 burst writes within <50 ms must coalesce into exactly 1 reload after 200 ms debounce");
        let last = &got[0];
        assert_eq!(last.key_scheme, 0);
        assert_eq!(last.rerank_level, 2);
        assert!(!last.demote_sensitive);
        assert!(!last.pack_acg && last.pack_quotes && !last.pack_it && !last.pack_meme && !last.pack_beauty);
        assert_eq!(engine::active_packs_mask(last), settings::PACK_QUOTES);
    }

    /// WIN-W6: `ReloadDriver` detects changes to `pack_meme`, `pack_beauty`, `pack_quotes` and preserves all 5 old pack bits on rebuild failure.
    #[test]
    fn reload_driver_tracks_and_preserves_all_five_packs_on_failure() {
        let _one = crate::testkit::ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        crate::testkit::installed();
        crate::testkit::quiet();
        crate::testkit::restore_test_baseline();

        let initial = Settings::default();
        let mut driver = ReloadDriver::new(crate::testkit::repo_root().to_path_buf(), None, initial.clone());
        // Toggle meme, beauty, quotes with shared=None (simulates rebuild failure):
        // ReloadDriver must detect pack change (`apply` returns true) and keep all 5 old pack bits.
        let mut next = initial.clone();
        next.pack_meme = false;
        next.pack_beauty = false;
        next.pack_quotes = true;
        next.key_scheme = 0;
        assert!(driver.apply(next), "toggling meme/beauty/quotes must trigger ReloadDriver");
        assert_eq!(engine::active_packs_mask(&driver.current), 29, "failed rebuild must preserve all 5 old pack bits");

        crate::testkit::restore_test_baseline();
    }

    /// WIN-W2 §3.1: `ReloadDriver::apply` propagates `Prediction` hot-reload (`0 -> 1 -> 0`) and ignores unchanged writes.
    #[test]
    fn reload_driver_propagates_prediction_toggle() {
        let _one = crate::testkit::ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        crate::testkit::installed();
        struct Restore;
        impl Drop for Restore {
            fn drop(&mut self) {
                crate::testkit::restore_test_baseline();
            }
        }
        let _restore = Restore;

        let mut base = Settings::default();
        base.key_scheme = 0;
        base.rerank = true;
        base.prediction = false;
        let gen0 = engine::apply_settings_in_place(&base);
        let mut driver = ReloadDriver::new(crate::testkit::repo_root().to_path_buf(), None, base.clone());

        let mut on = base.clone();
        on.prediction = true;
        assert!(driver.apply(on.clone()), "Prediction 0 -> 1 triggers reload");
        let gen1 = engine::config_gen();
        assert!(gen1 > gen0 && engine::client_config().prediction, "config_gen bumped and client_config.prediction is true");

        assert!(!driver.apply(on.clone()), "unchanged Settings with Prediction=1 does not re-apply");
        assert_eq!(engine::config_gen(), gen1, "unchanged Settings keeps config_gen steady");

        let mut off = on;
        off.prediction = false;
        assert!(driver.apply(off), "Prediction 1 -> 0 triggers reload");
        let gen2 = engine::config_gen();
        assert!(gen2 > gen1 && !engine::client_config().prediction, "config_gen bumped and client_config.prediction is false");
    }

    /// WIN-W8 §3.1: `ReloadDriver::apply` propagates `CandidateVertical` hot-reload (`1 -> 0 -> 1`) and ignores unchanged writes.
    #[test]
    fn reload_driver_propagates_candidate_vertical_toggle() {
        let _one = crate::testkit::ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        crate::testkit::installed();
        struct Restore;
        impl Drop for Restore {
            fn drop(&mut self) {
                crate::testkit::restore_test_baseline();
            }
        }
        let _restore = Restore;

        let mut base = Settings::default();
        base.key_scheme = 0;
        base.rerank = true;
        base.prediction = false;
        base.candidate_vertical = true;
        let gen0 = engine::apply_settings_in_place(&base);
        let mut driver = ReloadDriver::new(crate::testkit::repo_root().to_path_buf(), None, base.clone());

        let mut horiz = base.clone();
        horiz.candidate_vertical = false;
        assert!(driver.apply(horiz.clone()), "CandidateVertical 1 -> 0 triggers reload");
        let gen1 = engine::config_gen();
        assert!(gen1 > gen0 && !engine::client_config().candidate_vertical, "config_gen bumped and client_config.candidate_vertical is false");

        assert!(!driver.apply(horiz.clone()), "unchanged Settings with CandidateVertical=0 does not re-apply");
        assert_eq!(engine::config_gen(), gen1, "unchanged Settings keeps config_gen steady");

        let mut vert = horiz;
        vert.candidate_vertical = true;
        assert!(driver.apply(vert), "CandidateVertical 0 -> 1 triggers reload");
        let gen2 = engine::config_gen();
        assert!(gen2 > gen1 && engine::client_config().candidate_vertical, "config_gen bumped and client_config.candidate_vertical is true");
    }
}
