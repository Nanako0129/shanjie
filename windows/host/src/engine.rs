//! The host's one engine (docs/spec/windows-tip.md §5.2 and §5.3; WIN-W1 §1.3). One engine behind
//! one lock (`SHARED`); its owner is assigned by the host as `(connection id, ctx)`, so a client's `ctx`
//! means nothing on any other connection. Only the core's C ABI is used.
//!
//! Non-blocking hot-swap and UAF safety (WIN-W1 §1.3, W1-04):
//! - Background pack rebuilds run `shanjie_engine_new_shared` completely OUTSIDE `SHARED`.
//! - Installing a rebuilt engine takes `SHARED` briefly and NEVER waits for an active composition:
//!   if `g.owner.is_none()` it swaps into `g.eng` immediately; otherwise it parks the rebuilt engine in
//!   `g.pending_eng` to be promoted at the next idle boundary (`release`, `drop_connection`, composition end,
//!   or error reset).
//! - Old engines (`EngineBox`) are ALWAYS dropped AFTER releasing `SHARED`.
//! - `catch_up()` and `key()` NEVER hold a raw `*mut ShanjieEngine` across `drop(g)`: after re-acquiring
//!   `SHARED`, they check `g.eng_gen` and re-read `g.eng`.
//! - Lock order is always `SHARED` -> `RR`, `SHARED` -> `PRED`, and `SHARED` -> `CONFIG_CACHE`;
//!   `SHARED` is never taken while `RR`, `PRED`, or `CONFIG_CACHE` is held, and `RR` and `PRED` are never nested.

use crate::guard;
use crate::pred::{self, PredJob};
use crate::profile::{self, ClientPolicy};
pub use crate::rerank::Owner;
use crate::rerank::Slots;
use crate::startup::{exit, EXIT_POISONED, EXIT_RERANK};
use crate::timing;
use shanjie_core::ffi::{self as core_ffi, ShanjieEngine, ShanjieKey, ShanjieOutput, ShanjiePredJob, ShanjieRerankJob, ShanjieShared};
use shanjie_win_proto::settings::{self, Settings};
use shanjie_win_proto::{ClientConfig, Key, Out, PollResult, Polled, LEARNING_STATUS_CANNOT_SAVE, LEARNING_STATUS_UNAVAILABLE};
/// Full 5-pack mask enabled in W6 (`SHANJIE_PACK_ACG | SHANJIE_PACK_QUOTES | SHANJIE_PACK_IT | SHANJIE_PACK_MEME | SHANJIE_PACK_BEAUTY`).
pub const PACK_ALL: u32 = 0x1F;
const _: () = assert!(
    PACK_ALL
        == settings::PACK_ACG
            | settings::PACK_QUOTES
            | settings::PACK_IT
            | settings::PACK_MEME
            | settings::PACK_BEAUTY
);

/// Effective 5-pack mask from `Settings` (`0..=0x1F`, default `29` = ACG + IT + Meme + Beauty).
pub fn active_packs_mask(settings: &Settings) -> u32 {
    settings.packs_mask() & PACK_ALL
}
use std::collections::{BTreeMap, HashMap};
use std::ffi::{CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, RwLock, TryLockError};
use std::time::{Duration, Instant};

/// Owned engine handle; freed on drop (ALWAYS outside the `SHARED` lock).
pub struct EngineBox {
    ptr: *mut ShanjieEngine,
    layout: u8,
    loaded_packs_mask: u8,
}
const _: () = {
    fn assert_send<T: Send>() {}
    #[allow(dead_code)]
    fn engine_is_send() {
        assert_send::<ShanjieEngine>();
    }
};
// SAFETY: `ShanjieEngine` is `Send` (asserted above); every call uses the engine exclusively under `SHARED`
// or while unshared before install / after swap-out.
unsafe impl Send for EngineBox {}

impl EngineBox {
    /// Wraps a raw handle returned by `load` / `warmed` / `rebuild_from_shared` together with its `layout` (0 or 1)
    /// and loaded 5-pack mask (`0..=0x1F`).
    ///
    /// # Safety
    /// `p` must be a live, uniquely owned `ShanjieEngine` handle created with `layout.min(1)` and `loaded_packs_mask & 0x1F`.
    pub unsafe fn from_raw_layout_packs(p: *mut ShanjieEngine, layout: u8, loaded_packs_mask: u8) -> Self {
        Self { ptr: p, layout: layout.min(1), loaded_packs_mask: loaded_packs_mask & shanjie_win_proto::LOADED_PACKS_MAX_MASK }
    }

    /// Wraps a raw handle with `layout` and default pack mask (`0`).
    ///
    /// # Safety
    /// `p` must be a live, uniquely owned `ShanjieEngine` handle created with `layout.min(1)`.
    #[allow(dead_code)]
    pub unsafe fn from_raw_layout(p: *mut ShanjieEngine, layout: u8) -> Self {
        Self { ptr: p, layout: layout.min(1), loaded_packs_mask: 0 }
    }

    /// Wraps a raw handle with default layout `0` and pack mask `0`.
    ///
    /// # Safety
    /// `p` must be a live, uniquely owned `ShanjieEngine` handle from the core C ABI.
    #[allow(dead_code)]
    pub unsafe fn from_raw(p: *mut ShanjieEngine) -> Self {
        Self { ptr: p, layout: 0, loaded_packs_mask: 0 }
    }

    pub fn as_ptr(&self) -> *mut ShanjieEngine {
        self.ptr
    }

    pub fn layout(&self) -> u8 {
        self.layout
    }

    pub fn loaded_packs_mask(&self) -> u8 {
        self.loaded_packs_mask
    }
}

impl Drop for EngineBox {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            // SAFETY: uniquely owned handle, freed once outside `SHARED`.
            unsafe { core_ffi::shanjie_engine_free(self.ptr) };
            self.ptr = ptr::null_mut();
            #[cfg(test)]
            probe::ENGINE_FREES.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// Owned `ShanjieShared` handle held exclusively by the single settings watcher thread (or test caller).
pub struct SharedHandle(*mut ShanjieShared);
// SAFETY: `shanjie.h`: `shanjie_engine_new_shared` and `shanjie_shared_free` may run on any thread,
// one call at a time on a given handle; `SharedHandle` is not `Sync` and is held by a single thread.
unsafe impl Send for SharedHandle {}

impl Drop for SharedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: uniquely owned `ShanjieShared` from `shanjie_engine_share`, freed once after all `new_shared` calls return.
            unsafe { core_ffi::shanjie_shared_free(self.0) };
            self.0 = ptr::null_mut();
        }
    }
}

/// One rerank job of the core. Dropping it frees it, and a job is in one place at a time.
struct Job(*mut ShanjieRerankJob);
// SAFETY: `shanjie.h`: run and free take no engine and may be called on any thread.
unsafe impl Send for Job {}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: a job `shanjie_engine_rerank_take` handed out, not running, freed once.
        unsafe { core_ffi::shanjie_rerank_free(self.0) };
        #[cfg(test)]
        probe::FREES.fetch_add(1, Ordering::SeqCst);
    }
}

/// The composition as the last applied rerank or prediction job left it, kept until its owner confirms it wrote it (`poll`) or anything else happens.
struct Snapshot {
    owner: Owner,
    id: u64,
    from_rerank: bool,
    out: Out,
}

struct PendingEngine {
    eng: EngineBox,
    levels_mask: u8,
}

pub struct Shared {
    eng: Option<EngineBox>,
    /// Keyboard layout (`0` or `1`) of the currently installed live `eng` (never reflects a parked `pending_eng`).
    live_layout: u8,
    /// 5-bit pack mask actually loaded in the currently installed live `eng` (never reflects a parked `pending_eng`).
    live_packs_mask: u8,
    /// Validated newer release version from `HKCU\<IDS.settings_key>\Update`, or `(0, 0, 0)` when none (WIN-W12 S5).
    update_avail: (u16, u16, u16),
    /// Rebuilt engine parked while an active composition owns `eng`; promoted at the next idle boundary.
    pending_eng: Option<PendingEngine>,
    /// Monotonic counter incremented every time `eng` is replaced, so `catch_up()` detects swaps across `drop(g)`.
    eng_gen: u64,
    owner: Option<Owner>,
    /// The owner currently has an open composition (`!preedit.is_empty() || candidate_selected >= 0`).
    composing: bool,
    /// The owner's last output had the candidate window open: an Enter then picks a row and does not wait for the rerank.
    window: bool,
    /// The one applied snapshot of the process; stored and cleared only under this lock.
    snap: Option<Snapshot>,
    /// The number of the last snapshot: counts up for the life of the process.
    snaps: u64,
    /// Current validated HKCU settings (with plaintext `app_profiles` stripped after hashing; F8;
    /// reflects desired non-rebuild settings even while `pending_eng` is parked).
    settings: Option<Settings>,
    /// Per-boot random-keyed `AppProfiles` override map (<= 256 entries, zero plaintext app names; F8).
    app_profiles_hashed: Option<HashMap<u64, u8>>,
    /// Profile currently active on `eng` (`0` chat / `1` formal); reset to `0` on every engine install/swap (F7).
    profile: u32,
    /// Supported rerank strengths bitmask reported by the loaded small model (`0..=7`).
    rerank_levels_mask: u8,
    /// Monotonic configuration generation; incremented when `ClientConfig` or active engine state changes.
    config_gen: u64,
    /// Latest wire `ClientConfig` served in `Welcome` and `T_CONFIG` (`layout` strictly matches live `eng`).
    client_config: ClientConfig,
    /// Active learning directory (UTF-8 CString) iff this host holds `host.lock` and opened learning.
    learning_dir: Option<CString>,
    /// True when `host.lock` was not acquired or `shanjie_engine_learning_open` failed (bit0 of `learning_status_flags`).
    learning_unavailable: bool,
    /// Whether the active owner's composition permits learning writes on subsequent mouse `pick` calls.
    /// Set to `auth.write` in `key_with_context_and_auth`; cleared unconditionally on `own(...)`, engine install/swap,
    /// composition end, `release`, `drop_connection`, and core errors.
    ctx_allow_learning: bool,
}

const DEFAULT_CLIENT_CONFIG: ClientConfig = ClientConfig {
    config_gen: 0,
    key_scheme: 1,
    layout: 0,
    punct_layout: 0,
    half_punct_mask: 0,
    english: true,
    cjk_spacing: false,
    prediction: true,
    browser_first_syllable: false,
    abbreviation: false,
    candidate_vertical: true,
    profile_mode: 0,
    diag_log: true,
    rerank_levels_mask: 0,
    learning_status_flags: LEARNING_STATUS_UNAVAILABLE,
    demote_sensitive: true,
    rerank: true,
    loaded_packs_mask: 0,
    app_chat_state: shanjie_win_proto::APP_CHAT_HIDDEN,
    update_avail: (0, 0, 0),
};

static SHARED: Mutex<Shared> = Mutex::new(Shared {
    eng: None,
    live_layout: 0,
    live_packs_mask: 0,
    update_avail: (0, 0, 0),
    pending_eng: None,
    eng_gen: 0,
    owner: None,
    composing: false,
    window: false,
    snap: None,
    snaps: 0,
    settings: None,
    app_profiles_hashed: None,
    profile: 0,
    rerank_levels_mask: 0,
    config_gen: 0,
    client_config: DEFAULT_CLIENT_CONFIG,
    learning_dir: None,
    learning_unavailable: true,
    ctx_allow_learning: false,
});
/// The rerank lock: taken after `SHARED` or alone, never before it.
static RR: Mutex<Slots<Job>> = Mutex::new(Slots::new());
/// Signalled when a job is queued (the rerank thread waits on it) and when a run returns (an Enter waits on it).
static RR_CHANGED: Condvar = Condvar::new();
/// Lock-free copy of `Shared.owner` for `poll`.
static OWNER_CONN: AtomicU64 = AtomicU64::new(0);
static OWNER_CTX: AtomicU64 = AtomicU64::new(0);
/// Lock-free mirror of `Shared.config_gen` for non-owner `poll` and `empty_out`.
static CONFIG_GEN: AtomicU64 = AtomicU64::new(0);
/// Whether rerank is currently enabled on the engine.
static RERANK: AtomicBool = AtomicBool::new(false);
/// How long an Enter waits for the rerank of its composition (`ENTER_RERANK_WAIT_MS`).
const ENTER_WAIT: Duration = Duration::from_millis(100);
/// `ShanjieKey.kind` of Enter (shanjie.h).
const KIND_ENTER: u32 = 3;
/// The model is loaded (the pipe exists before it is: until then every `Hello` and `Key` gets `NotReady`).
static READY: AtomicBool = AtomicBool::new(false);
/// Lock-free copy of the active `key_scheme` (0 or 1).
static KEY_SCHEME: AtomicU8 = AtomicU8::new(1);

/// Lock-free-from-`SHARED` config snapshot for `Welcome`, `T_GET_CONFIG`, and `T_MENU_ACTION` responses.
/// Strict lock order: `SHARED -> CONFIG_CACHE` (never acquire `SHARED` while holding `CONFIG_CACHE`,
/// and never hold `CONFIG_CACHE` write lock across core FFI calls).
struct ConfigCache {
    client_config: ClientConfig,
    profile_mode: u8,
    app_profiles_hashed: Option<HashMap<u64, u8>>,
}

static CONFIG_CACHE: OnceLock<RwLock<ConfigCache>> = OnceLock::new();

fn config_cache() -> &'static RwLock<ConfigCache> {
    CONFIG_CACHE.get_or_init(|| {
        RwLock::new(ConfigCache {
            client_config: DEFAULT_CLIENT_CONFIG,
            profile_mode: 0,
            app_profiles_hashed: None,
        })
    })
}

/// Refreshes `CONFIG_CACHE` from `Shared` (MUST be called strictly under `SHARED`).
fn sync_config_cache(g: &Shared) {
    let mut cache = config_cache().write().unwrap_or_else(|_| exit(EXIT_POISONED));
    cache.client_config = g.client_config;
    cache.profile_mode = g.settings.as_ref().map_or(0, |s| s.profile_mode);
    cache.app_profiles_hashed = g.app_profiles_hashed.clone();
}

/// Refreshes `learning_status_flags` and `CONFIG_CACHE` iff the live core status changed (MUST be called under `SHARED`).
fn sync_learning_flags_if_changed(g: &mut Shared) {
    let flags = compute_learning_status_flags(g);
    if flags != g.client_config.learning_status_flags {
        g.client_config.learning_status_flags = flags;
        sync_config_cache(g);
    }
}

pub fn ready() -> bool {
    READY.load(Ordering::Acquire)
}

fn lock_wait() -> MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(|_| exit(EXIT_POISONED))
}

fn rr() -> MutexGuard<'static, Slots<Job>> {
    RR.lock().unwrap_or_else(|_| exit(EXIT_POISONED))
}

/// The active key scheme (0 or 1).
#[cfg(test)]
pub fn key_scheme() -> u8 {
    KEY_SCHEME.load(Ordering::Acquire)
}

/// Current monotonic configuration generation.
pub fn config_gen() -> u64 {
    CONFIG_GEN.load(Ordering::Acquire)
}

/// Per-key learning read/write authority derived strictly from the verified client token and narrowed by
/// `ClientMsg::Key.allow_learning` (WIN-W4 §1.2, F3, F4, F6, F7).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct LearnAuth {
    pub write: bool,
    pub read: bool,
}

/// Computes live `ClientConfig.learning_status_flags` under `SHARED` (WIN-W4 §1.2):
/// bit0 = `learning_unavailable`, bit1 = `(shanjie_engine_learning_status(e, &flags) & 1 != 0)`.
fn compute_learning_status_flags(g: &Shared) -> u8 {
    let mut out = if g.learning_unavailable { LEARNING_STATUS_UNAVAILABLE } else { 0 };
    if !g.learning_unavailable {
        if let Some(eng) = g.eng.as_ref() {
            let mut flags = 0u32;
            // SAFETY: live engine under `SHARED`; `flags` is a valid out pointer.
            let rc = unsafe { core_ffi::shanjie_engine_learning_status(eng.as_ptr(), &mut flags) };
            if rc == 0 && (flags & 1 != 0) {
                out |= LEARNING_STATUS_CANNOT_SAVE;
            }
        }
    }
    out
}

fn resolve_app_chat_state(cache: &ConfigCache, identity: Option<profile::AppIdentity>) -> u8 {
    let Some(id) = identity else {
        return shanjie_win_proto::APP_CHAT_HIDDEN;
    };
    if id.app_id_hash.is_none() {
        return shanjie_win_proto::APP_CHAT_HIDDEN;
    }
    let policy = ClientPolicy { allow_left_context: false, is_app_container: false, identity: id };
    let resolved = profile::resolve_profile_opt(cache.profile_mode, cache.app_profiles_hashed.as_ref(), policy);
    if resolved == profile::PROFILE_CHAT {
        shanjie_win_proto::APP_CHAT_CHAT
    } else {
        shanjie_win_proto::APP_CHAT_FORMAL
    }
}

/// Current wire `ClientConfig` snapshot read strictly from `CONFIG_CACHE` (never locks `SHARED`).
pub fn client_config() -> ClientConfig {
    config_cache().read().unwrap_or_else(|_| exit(EXIT_POISONED)).client_config
}

/// Updates `ClientConfig.update_avail` under `SHARED` without touching any engine handle or setter (WIN-W12 §1.3, S5).
/// Bumps `config_gen` and returns `true` iff `update_avail` changed.
pub fn set_update_avail(avail: (u16, u16, u16)) -> bool {
    let mut g = lock_wait();
    if g.update_avail == avail && g.client_config.update_avail == avail {
        return false;
    }
    g.update_avail = avail;
    g.client_config.update_avail = avail;
    g.config_gen = g.config_gen.wrapping_add(1).max(1);
    g.client_config.config_gen = g.config_gen;
    CONFIG_GEN.store(g.config_gen, Ordering::Release);
    sync_config_cache(&g);
    true
}

/// Computes the per-connection `ClientConfig.app_chat_state` overlay strictly from `CONFIG_CACHE` (never locks `SHARED`; WIN-W12 §1.3, S3):
/// returns `0` (`APP_CHAT_HIDDEN`) when `identity` is `None` or unhashed; otherwise resolves the effective
/// profile for `identity` against cached `profile_mode` + `app_profiles_hashed` (`1` formal / `2` chat).
#[cfg(test)]
pub fn app_chat_state_for(identity: Option<profile::AppIdentity>) -> u8 {
    let Some(id) = identity else {
        return shanjie_win_proto::APP_CHAT_HIDDEN;
    };
    if id.app_id_hash.is_none() {
        return shanjie_win_proto::APP_CHAT_HIDDEN;
    }
    let cache = config_cache().read().unwrap_or_else(|_| exit(EXIT_POISONED));
    resolve_app_chat_state(&cache, Some(id))
}

/// Returns a consistent `ClientConfig` snapshot with per-connection `app_chat_state` overlaid from ONE
/// `CONFIG_CACHE` read guard (never locks `SHARED`).
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub fn client_config_for(identity: Option<profile::AppIdentity>) -> ClientConfig {
    let cache = config_cache().read().unwrap_or_else(|_| exit(EXIT_POISONED));
    let mut cfg = cache.client_config;
    cfg.app_chat_state = resolve_app_chat_state(&cache, identity);
    cfg
}

/// Applies an in-place single-field mutation to the live `Settings` without touching `SharedHandle` (WIN-W12 S7).
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub fn update_in_place_field(mutate: impl FnOnce(&mut Settings)) -> u64 {
    let mut updated = {
        let g = lock_wait();
        g.settings.clone().unwrap_or_default()
    };
    mutate(&mut updated);
    if updated.rerank {
        ensure_rerank_thread();
    }
    if updated.prediction {
        pred::ensure_pred_thread();
    }
    let mut g = lock_wait();
    let old = g.settings.clone().unwrap_or_default();
    let setters_changed = affects_in_place_setter(&old, &updated);
    let flags = compute_learning_status_flags(&g);
    let mut next_cfg = updated.to_client_config(g.client_config.config_gen, g.rerank_levels_mask, flags);
    next_cfg.layout = g.live_layout;
    next_cfg.loaded_packs_mask = g.live_packs_mask;
    next_cfg.update_avail = g.update_avail;
    let cfg_changed = next_cfg != g.client_config;
    if setters_changed {
        if let Some(eng) = g.eng.as_ref() {
            // SAFETY: live engine under `SHARED`.
            unsafe { apply_changed_setters_raw(eng.as_ptr(), &old, &updated) };
        }
        if let Some(pending) = g.pending_eng.as_ref() {
            // SAFETY: live parked engine under `SHARED`.
            unsafe { apply_changed_setters_raw(pending.eng.as_ptr(), &old, &updated) };
        }
        // Re-read after setters: `set_english(false)` / `set_abbreviation(true)` can flush an open run and rewrite the learning store.
        next_cfg.learning_status_flags = compute_learning_status_flags(&g);
        if !updated.rerank {
            drop(rr().discard());
            RR_CHANGED.notify_all();
        }
        if !updated.prediction {
            pred::discard();
            if g.snap.as_ref().is_some_and(|s| !s.from_rerank) {
                g.snap = None;
            }
        }
    }
    g.settings = Some(strip_plaintext_profiles(&updated));
    if setters_changed || cfg_changed {
        g.config_gen = g.config_gen.wrapping_add(1).max(1);
        next_cfg.config_gen = g.config_gen;
        g.client_config = next_cfg;
        CONFIG_GEN.store(g.config_gen, Ordering::Release);
        KEY_SCHEME.store(g.client_config.key_scheme, Ordering::Release);
        RERANK.store(updated.rerank, Ordering::Release);
    }
    sync_config_cache(&g);
    g.config_gen
}

/// Refreshes per-boot hashed `AppProfiles` in place without touching `SharedHandle` or other settings (WIN-W12 S3/S7).
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub fn update_app_profiles(app_profiles: BTreeMap<String, u8>) -> u64 {
    let new_hashed = profile::build_hashed_profiles(&app_profiles);
    let mut g = lock_wait();
    let changed = g.app_profiles_hashed.as_ref().map_or(!new_hashed.is_empty(), |old_h| *old_h != new_hashed);
    g.app_profiles_hashed = Some(new_hashed);
    if changed {
        g.config_gen = g.config_gen.wrapping_add(1).max(1);
        g.client_config.config_gen = g.config_gen;
        CONFIG_GEN.store(g.config_gen, Ordering::Release);
        sync_config_cache(&g);
    }
    g.config_gen
}

/// Opens `learning_dir` on a freshly warmed, unexposed engine before `install_with_learning` (WIN-W4 §1.1).
/// Returns `Some(CString)` on success, or `None` on failure (host stays memory-only, `learning_unavailable = true`).
///
/// # Safety
/// `e` is a live, uniquely owned engine handle not yet shared with any other thread.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub unsafe fn open_learning_raw(e: *mut ShanjieEngine, learning_dir: &Path) -> Option<CString> {
    let cdir = CString::new(learning_dir.to_str()?).ok()?;
    // SAFETY: caller contract; `cdir` is NUL-terminated UTF-8.
    let rc = unsafe { core_ffi::shanjie_engine_learning_open(e, cdir.as_ptr()) };
    if rc == 0 {
        Some(cdir)
    } else {
        None
    }
}

/// Clears learned choice memory (memory, pending learns, and files on disk) under `SHARED` (WIN-W4 §1.2, F3).
/// Returns `true` iff `shanjie_engine_learning_clear` returned 0.
pub fn clear_learning() -> bool {
    let mut g = lock_wait();
    let Some(e) = g.eng.as_ref().map(EngineBox::as_ptr) else {
        return false;
    };
    // SAFETY: live engine under `SHARED`.
    let ok = unsafe { core_ffi::shanjie_engine_learning_clear(e) == 0 };
    g.client_config.learning_status_flags = compute_learning_status_flags(&g);
    sync_config_cache(&g);
    ok
}

/// Lazy one-time spawn of the background rerank thread (called at initial install when `rerank` is on,
/// or on hot-reload when `Rerank` transitions `0 -> 1`).
pub fn ensure_rerank_thread() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        #[cfg(test)]
        probe::RERANK_THREAD_STARTS.fetch_add(1, Ordering::SeqCst);
        let spawned = std::thread::Builder::new().spawn(|| {
            guard::run((), || rerank_thread());
            exit(EXIT_RERANK)
        });
        if spawned.is_err() {
            exit(EXIT_RERANK);
        }
    });
}

/// Queries the loaded small model's supported rerank strengths bitmask (`0..=7`).
///
/// # Safety
/// `e` is a live engine handle used exclusively on the calling thread or under `SHARED`.
unsafe fn query_rerank_levels(e: *mut ShanjieEngine) -> u8 {
    let mut mask = 0u32;
    // SAFETY: caller contract; `mask` is a valid out pointer.
    let rc = unsafe { core_ffi::shanjie_engine_rerank_levels(e, &mut mask) };
    if rc == 0 {
        (mask & 0x07) as u8
    } else {
        0
    }
}

/// Extracts a `ShanjieShared` handle from a freshly loaded engine (before `install`).
///
/// # Safety
/// `e` is a live engine handle with a loaded n-gram model, used exclusively on this thread.
pub unsafe fn share(e: *mut ShanjieEngine) -> Option<SharedHandle> {
    let mut s: *mut ShanjieShared = ptr::null_mut();
    // SAFETY: caller contract; `s` is a valid out pointer.
    let rc = unsafe { core_ffi::shanjie_engine_share(e, &mut s) };
    if rc == 0 && !s.is_null() {
        Some(SharedHandle(s))
    } else {
        None
    }
}

/// Clones `settings` without plaintext `app_profiles` so `Shared` stores only per-boot hashed overrides (F8).
fn strip_plaintext_profiles(settings: &Settings) -> Settings {
    let mut s = settings.clone();
    s.app_profiles.clear();
    s
}

/// Puts a loaded engine in place with `settings` and optional opened `learning_dir` (WIN-W4 §1.1);
/// from now on clients are welcome.
pub fn install_with_learning(e: *mut ShanjieEngine, settings: &Settings, learning_dir: Option<CString>) {
    if settings.rerank {
        ensure_rerank_thread();
    }
    let layout = settings.layout.min(1);
    let packs_mask = active_packs_mask(settings) as u8;
    if settings.prediction {
        pred::ensure_pred_thread();
    }
    // SAFETY: `e` is not yet shared with any other thread.
    let levels_mask = unsafe { query_rerank_levels(e) };
    let hashed_profiles = profile::build_hashed_profiles(&settings.app_profiles);
    // SAFETY: uniquely owned handle from `load_with_settings` / `warmed_with_settings`, created with `layout` and `packs_mask`.
    let eng_box = unsafe { EngineBox::from_raw_layout_packs(e, layout, packs_mask) };
    let (old, old_pending) = {
        let mut g = lock_wait();
        let old_pending = g.pending_eng.take().map(|p| p.eng);
        g.live_layout = layout;
        g.live_packs_mask = packs_mask;
        // New core engine always starts at profile 0 (chat); reset tracker so next key re-applies formal if needed.
        g.profile = 0;
        g.ctx_allow_learning = false;
        g.rerank_levels_mask = levels_mask;
        g.config_gen = g.config_gen.wrapping_add(1).max(1);
        g.learning_unavailable = learning_dir.is_none();
        g.learning_dir = learning_dir;
        g.eng_gen = g.eng_gen.wrapping_add(1);
        let old = g.eng.replace(eng_box);
        let flags = compute_learning_status_flags(&g);
        g.client_config = settings.to_client_config(g.config_gen, levels_mask, flags);
        g.client_config.layout = layout;
        g.client_config.loaded_packs_mask = packs_mask;
        g.client_config.update_avail = g.update_avail;
        g.settings = Some(strip_plaintext_profiles(settings));
        g.app_profiles_hashed = Some(hashed_profiles);
        CONFIG_GEN.store(g.config_gen, Ordering::Release);
        KEY_SCHEME.store(g.client_config.key_scheme, Ordering::Release);
        RERANK.store(settings.rerank, Ordering::Release);
        sync_config_cache(&g);
        (old, old_pending)
    };
    // Old engines (if any, e.g. in tests) dropped strictly OUTSIDE `SHARED`.
    drop(old);
    drop(old_pending);
    READY.store(true, Ordering::Release);
}

/// Puts a loaded engine in place with `settings` (no persistent learning store); from now on clients are welcome.
#[cfg(test)]
pub fn install_with_settings(e: *mut ShanjieEngine, settings: &Settings) {
    install_with_learning(e, settings, None);
}

/// Compatibility wrapper for W0/W1 tests (`scheme`, `rerank`, `prediction = false`).
#[cfg(test)]
pub fn install(e: *mut ShanjieEngine, scheme: u32, rerank: bool) {
    let s = Settings { key_scheme: (scheme as u8).min(1), rerank, prediction: false, ..Settings::default() };
    install_with_settings(e, &s);
}

/// Whether `a` and `b` differ in a rebuild-requiring setting (`Packs & 0x1F` or `Layout`).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn affects_rebuild(a: &Settings, b: &Settings) -> bool {
    active_packs_mask(a) != active_packs_mask(b) || a.layout.min(1) != b.layout.min(1)
}

/// Whether any W3-active English engine setter changed (`English`, `EnglishReversalGuard`, `EnglishKeyOrder`, `EnglishOverwrite`).
pub(crate) fn affects_w3_english_setter(old: &Settings, new: &Settings) -> bool {
    old.english != new.english
        || old.english_reversal_guard != new.english_reversal_guard
        || old.english_key_order != new.english_key_order
        || old.english_overwrite != new.english_overwrite
}

/// Whether `a` and `b` differ in any in-place engine setter active in WIN-W1/W2/W3/W7/W8.
pub(crate) fn affects_in_place_setter(a: &Settings, b: &Settings) -> bool {
    a.affects_w1_engine_setter(b)
        || a.prediction != b.prediction
        || a.candidate_vertical != b.candidate_vertical
        || (a.fuzzy_flags & settings::FUZZY_ALL_MASK) != (b.fuzzy_flags & settings::FUZZY_ALL_MASK)
        || a.tone3_sandhi != b.tone3_sandhi
        || a.abbreviation != b.abbreviation
        || a.punct_layout.min(1) != b.punct_layout.min(1)
        || a.effective_half_punct_mask() != b.effective_half_punct_mask()
        || affects_w3_english_setter(a, b)
}

/// Whether any host-relevant setting (rebuild setting, in-place engine setters, `ClientConfig`, or diagnostics) changed.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn affects_anything(a: &Settings, b: &Settings) -> bool {
    affects_rebuild(a, b) || affects_in_place_setter(a, b) || a.affects_client_config(b) || a.diag_log != b.diag_log
}

/// Resets core `self.ascii` to 0 under `SHARED` so a subsequent owner or session never inherits `ascii = 1`.
///
/// # Safety
/// `e` is a live engine handle under `SHARED` or exclusively owned before install.
unsafe fn reset_ascii_raw(e: *mut ShanjieEngine) {
    // SAFETY: caller contract; snapshot freed at once.
    let _ = unsafe { snap(|o| core_ffi::shanjie_engine_set_ascii(e, 0, o)) };
}

/// Applies all active in-place setters (`KeyScheme`, `DemoteSensitive`, `Rerank`, `RerankLevel`,
/// `Prediction`, `CandidateVertical`, `FuzzyFlags`, `Tone3Sandhi`, `Abbreviation`, `PunctLayout`, `HalfPunct`/`HalfPunctMask`,
/// `English`, `EnglishReversalGuard`, `EnglishKeyOrder`, `EnglishOverwrite`) to a single engine.
///
/// # Safety
/// `e` is a live engine handle, used exclusively on the calling thread or under `SHARED`.
unsafe fn apply_active_setters_raw(e: *mut ShanjieEngine, s: &Settings) -> bool {
    let scheme = u32::from(s.key_scheme.min(1));
    let demote = u32::from(s.demote_sensitive);
    let rerank = u32::from(s.rerank);
    let level = u32::from(s.rerank_level.min(2));
    let pred = u32::from(s.prediction);
    let vertical = u32::from(s.candidate_vertical);
    let fuzzy = s.fuzzy_flags & settings::FUZZY_ALL_MASK;
    let tone3 = u32::from(s.tone3_sandhi);
    let abbr = u32::from(s.abbreviation);
    let punct_layout = u32::from(s.punct_layout.min(1));
    let half_punct = s.effective_half_punct_mask();
    let english = u32::from(s.english);
    let rev_guard = u32::from(s.english_reversal_guard);
    let key_order = u32::from(s.english_key_order);
    let overwrite = u32::from(s.english_overwrite);
    // SAFETY: caller contract; snapshots returned by setters are freed immediately by `snap`.
    unsafe {
        snap(|o| core_ffi::shanjie_engine_set_demote(e, demote, o))
            && snap(|o| core_ffi::shanjie_engine_set_key_scheme(e, scheme, o))
            && snap(|o| core_ffi::shanjie_engine_set_rerank(e, rerank, o))
            && snap(|o| core_ffi::shanjie_engine_set_rerank_level(e, level, o))
            && snap(|o| core_ffi::shanjie_engine_set_prediction(e, pred, o))
            && snap(|o| core_ffi::shanjie_engine_set_candidate_vertical(e, vertical, o))
            && snap(|o| core_ffi::shanjie_engine_set_fuzzy(e, fuzzy, o))
            && snap(|o| core_ffi::shanjie_engine_set_tone3(e, tone3, o))
            && snap(|o| core_ffi::shanjie_engine_set_abbreviation(e, abbr, o))
            && snap(|o| core_ffi::shanjie_engine_set_punct_layout(e, punct_layout, o))
            && snap(|o| core_ffi::shanjie_engine_set_half_punct(e, half_punct, o))
            && snap(|o| core_ffi::shanjie_engine_set_english(e, english, o))
            && snap(|o| core_ffi::shanjie_engine_set_english_reversal_guard(e, rev_guard, o))
            && snap(|o| core_ffi::shanjie_engine_set_english_key_order(e, key_order, o))
            && snap(|o| core_ffi::shanjie_engine_set_english_overwrite(e, overwrite, o))
    }
}

/// Built-in Windows punctuation candidate table (`shanjie_engine_set_punctuation`,
/// `docs/spec/keys-and-composition.md` §8.3, `docs/spec/windows-tip.md` §3.4).
///
/// Preserves all 10 rows of `core::engine::DEFAULT_PUNCT` verbatim (`，`, `。`, `：`, `「`, `」`,
/// `、`, `『`, `』`, `‘`, `“`), and extends ONLY with public MIT-sourced `……` / `⋯⋯` / `——`
/// from `data/lexicon/mcbpmf-data.txt` (`_punctuation__` `…` U+2026 & `—` U+2014), zero Apple data:
/// - `。` appends `……` (U+2026 U+2026) and `⋯⋯` (U+22EF U+22EF)
/// - `、` appends `——` (U+2014 U+2014)
/// - `～` adds `——` (U+2014 U+2014)
const WINDOWS_PUNCT_TABLE_BYTES: &[u8] = concat!(
    "，\t〈\t《\t︿\t︽\n",
    "。\t．\t〉\t》\t﹀\t︾\t……\t⋯⋯\n",
    "：\t；\n",
    "「\t『\t《\t〔\t｛\t〈\t【\t〖\n",
    "」\t』\t》\t〕\t｝\t〉\t】\t〗\n",
    "、\t＼\t／\t——\n",
    "『\t「\t《\t〔\t｛\t〈\t【\t〖\n",
    "』\t」\t》\t〕\t｝\t〉\t】\t〗\n",
    "‘\t’\n",
    "“\t”\n",
    "～\t——\n\0",
)
.as_bytes();

const WINDOWS_PUNCT_TABLE_CSTR: &CStr = match CStr::from_bytes_with_nul(WINDOWS_PUNCT_TABLE_BYTES) {
    Ok(s) => s,
    Err(_) => panic!("WINDOWS_PUNCT_TABLE_BYTES must not contain interior NULs"),
};

#[cfg(test)]
pub const WINDOWS_PUNCT_TABLE: &str = match WINDOWS_PUNCT_TABLE_CSTR.to_str() {
    Ok(s) => s,
    Err(_) => panic!("WINDOWS_PUNCT_TABLE_BYTES must be valid UTF-8"),
};

/// Validates a punctuation candidate table against `docs/spec/keys-and-composition.md` §8.3:
/// non-empty, <= 64 KiB, <= 1,000 non-empty lines, col 0 = single Unicode scalar key,
/// cols 1+ = one or more non-empty alternatives.
#[cfg(test)]
pub fn validate_punct_table(table: &str) -> Result<Vec<(char, Vec<&str>)>, &'static str> {
    const MAX_BYTES: usize = 64 * 1024;
    const MAX_LINES: usize = 1000;
    if table.len() > MAX_BYTES {
        return Err("punctuation table exceeds 64 KiB");
    }
    let lines: Vec<&str> = table.split('\n').filter(|l| !l.is_empty()).collect();
    if lines.is_empty() || lines.len() > MAX_LINES {
        return Err("punctuation table line count out of range");
    }
    let mut rows = Vec::with_capacity(lines.len());
    for line in lines {
        let mut fields = line.split('\t');
        let mut key_chars = fields.next().unwrap_or("").chars();
        let (Some(mark), None) = (key_chars.next(), key_chars.next()) else {
            return Err("punctuation key must be a single Unicode scalar");
        };
        let alts: Vec<&str> = fields.collect();
        if alts.is_empty() || alts.iter().any(|s| s.is_empty()) {
            return Err("punctuation row must have non-empty alternatives");
        }
        rows.push((mark, alts));
    }
    Ok(rows)
}

/// Installs the built-in Windows punctuation candidate table on `e`.
///
/// # Safety
/// `e` is a live engine handle, used exclusively on the calling thread or under `SHARED`.
pub unsafe fn apply_windows_punctuation_raw(e: *mut ShanjieEngine) -> bool {
    // SAFETY: caller contract; `WINDOWS_PUNCT_TABLE_CSTR` is static, valid UTF-8, and NUL-terminated.
    unsafe { core_ffi::shanjie_engine_set_punctuation(e, WINDOWS_PUNCT_TABLE_CSTR.as_ptr()) == 0 }
}

/// Applies async prediction, vertical expand, active W1/W2/W3/W6/W7/W8 settings, ascii=0,
/// learning off, and the built-in Windows punctuation candidate table to a newly created engine handle.
///
/// # Safety
/// `e` is a live, uniquely owned `ShanjieEngine` handle not yet installed.
unsafe fn configure_engine_raw(e: *mut ShanjieEngine, settings: &Settings) -> bool {
    // SAFETY: caller contract; snapshots returned by setters are freed immediately by `snap`.
    unsafe {
        core_ffi::shanjie_engine_set_pred_async(e, 1) == 0
            && snap(|o| core_ffi::shanjie_engine_set_vertical_expand(e, 1, o))
            && apply_active_setters_raw(e, settings)
            && snap(|o| core_ffi::shanjie_engine_set_ascii(e, 0, o))
            && core_ffi::shanjie_engine_set_learning(e, 0) == 0
            && apply_windows_punctuation_raw(e)
    }
}

/// Applies only the active in-place setters that differ between `old` and `new` to a single live engine.
///
/// # Safety
/// `e` is a live engine handle under `SHARED`.
unsafe fn apply_changed_setters_raw(e: *mut ShanjieEngine, old: &Settings, new: &Settings) {
    // SAFETY: caller contract; snapshots returned by setters are freed immediately by `snap`.
    unsafe {
        if old.demote_sensitive != new.demote_sensitive {
            let _ = snap(|o| core_ffi::shanjie_engine_set_demote(e, u32::from(new.demote_sensitive), o));
        }
        if old.key_scheme.min(1) != new.key_scheme.min(1) {
            let _ = snap(|o| core_ffi::shanjie_engine_set_key_scheme(e, u32::from(new.key_scheme.min(1)), o));
        }
        if old.rerank != new.rerank {
            let _ = snap(|o| core_ffi::shanjie_engine_set_rerank(e, u32::from(new.rerank), o));
        }
        if old.rerank_level.min(2) != new.rerank_level.min(2) {
            let _ = snap(|o| core_ffi::shanjie_engine_set_rerank_level(e, u32::from(new.rerank_level.min(2)), o));
        }
        if old.prediction != new.prediction {
            let _ = snap(|o| core_ffi::shanjie_engine_set_prediction(e, u32::from(new.prediction), o));
        }
        if old.candidate_vertical != new.candidate_vertical {
            let _ = snap(|o| core_ffi::shanjie_engine_set_candidate_vertical(e, u32::from(new.candidate_vertical), o));
        }
        let old_fuzzy = old.fuzzy_flags & settings::FUZZY_ALL_MASK;
        let new_fuzzy = new.fuzzy_flags & settings::FUZZY_ALL_MASK;
        if old_fuzzy != new_fuzzy {
            let _ = snap(|o| core_ffi::shanjie_engine_set_fuzzy(e, new_fuzzy, o));
        }
        if old.tone3_sandhi != new.tone3_sandhi {
            let _ = snap(|o| core_ffi::shanjie_engine_set_tone3(e, u32::from(new.tone3_sandhi), o));
        }
        if old.abbreviation != new.abbreviation {
            let _ = snap(|o| core_ffi::shanjie_engine_set_abbreviation(e, u32::from(new.abbreviation), o));
        }
        if old.punct_layout.min(1) != new.punct_layout.min(1) {
            let _ = snap(|o| core_ffi::shanjie_engine_set_punct_layout(e, u32::from(new.punct_layout.min(1)), o));
        }
        let old_hp = old.effective_half_punct_mask();
        let new_hp = new.effective_half_punct_mask();
        if old_hp != new_hp {
            let _ = snap(|o| core_ffi::shanjie_engine_set_half_punct(e, new_hp, o));
        }
        if old.english != new.english {
            let _ = snap(|o| core_ffi::shanjie_engine_set_english(e, u32::from(new.english), o));
        }
        if old.english_reversal_guard != new.english_reversal_guard {
            let _ = snap(|o| core_ffi::shanjie_engine_set_english_reversal_guard(e, u32::from(new.english_reversal_guard), o));
        }
        if old.english_key_order != new.english_key_order {
            let _ = snap(|o| core_ffi::shanjie_engine_set_english_key_order(e, u32::from(new.english_key_order), o));
        }
        if old.english_overwrite != new.english_overwrite {
            let _ = snap(|o| core_ffi::shanjie_engine_set_english_overwrite(e, u32::from(new.english_overwrite), o));
        }
    }
}

/// Hot-applies non-rebuild settings changes in place (WIN-W1 §1.3, WIN-W2 §1.1, WIN-W3 §1.1–1.2, WIN-W5 §1.3, WIN-W7 §1.1, WIN-W8 §1.1).
/// Starts `rerank_thread` / `pred_thread` lazily via `Once` when `Rerank` / `Prediction` flips `0 -> 1`.
/// Updates BOTH `g.eng` and `g.pending_eng` (if queued) so a pending swap never reverts settings,
/// and refreshes per-boot hashed `AppProfiles` immediately for live open connections
/// (while leaving per-document ASCII mode untouched; WIN-W12 §1.1).
/// Invariant (b): `ClientConfig.layout` strictly preserves `g.live_layout` (never changes while `pending_eng` is parked).
/// Increments `config_gen` only when `ClientConfig` (at `g.live_layout`) or active engine setters changed.
pub fn apply_settings_in_place(new: &Settings) -> u64 {
    if new.rerank {
        ensure_rerank_thread();
    }
    if new.prediction {
        pred::ensure_pred_thread();
    }
    let new_hashed = profile::build_hashed_profiles(&new.app_profiles);
    let mut g = lock_wait();
    let old = g.settings.clone().unwrap_or_default();
    let setters_changed = affects_in_place_setter(&old, new);
    let flags = compute_learning_status_flags(&g);
    let mut next_cfg = new.to_client_config(g.client_config.config_gen, g.rerank_levels_mask, flags);
    // Invariant (b): `ClientConfig.layout` and `loaded_packs_mask` always reflect the currently installed `g.eng`.
    next_cfg.layout = g.live_layout;
    next_cfg.loaded_packs_mask = g.live_packs_mask;
    next_cfg.update_avail = g.update_avail;
    let cfg_changed = next_cfg != g.client_config;
    let profiles_changed = g.app_profiles_hashed.as_ref().map_or(!new_hashed.is_empty(), |old_h| *old_h != new_hashed);
    if !setters_changed && !cfg_changed && !profiles_changed {
        g.settings = Some(strip_plaintext_profiles(new));
        return g.config_gen;
    }
    if setters_changed {
        if let Some(eng) = g.eng.as_ref() {
            // SAFETY: live engine under `SHARED`.
            unsafe { apply_changed_setters_raw(eng.as_ptr(), &old, new) };
        }
        if let Some(pending) = g.pending_eng.as_ref() {
            // SAFETY: live parked engine under `SHARED`.
            unsafe { apply_changed_setters_raw(pending.eng.as_ptr(), &old, new) };
        }
        // Re-read after setters: `set_english(false)` / `set_abbreviation(true)` can flush an open run and rewrite the learning store.
        next_cfg.learning_status_flags = compute_learning_status_flags(&g);
        if !new.rerank {
            drop(rr().discard());
            RR_CHANGED.notify_all();
        }
        if !new.prediction {
            pred::discard();
            if g.snap.as_ref().is_some_and(|s| !s.from_rerank) {
                g.snap = None;
            }
        }
    }
    g.app_profiles_hashed = Some(new_hashed);
    g.settings = Some(strip_plaintext_profiles(new));
    if setters_changed || cfg_changed {
        g.config_gen = g.config_gen.wrapping_add(1).max(1);
        next_cfg.config_gen = g.config_gen;
        g.client_config = next_cfg;
        CONFIG_GEN.store(g.config_gen, Ordering::Release);
        KEY_SCHEME.store(g.client_config.key_scheme, Ordering::Release);
        RERANK.store(new.rerank, Ordering::Release);
    }
    sync_config_cache(&g);
    g.config_gen
}

/// Builds a replacement engine from `shared` OUTSIDE the `SHARED` lock (WIN-W1 §1.3, W1-04; WIN-W2 §1.1; WIN-W3; WIN-W6; WIN-W7 §1.1).
/// Uses `settings.layout.min(1)` and full 5-pack mask (`active_packs_mask(settings) & 0x1F`), then applies all active settings
/// and enables async prediction (`set_pred_async(1)`). Returns `None` on any failure without affecting the live engine.
pub fn rebuild_from_shared(shared: &SharedHandle, dir: &Path, settings: &Settings) -> Option<EngineBox> {
    let packs_dir = CString::new(dir.join("data").join("packs").to_str()?).ok()?;
    let packs = active_packs_mask(settings);
    let layout = settings.layout.min(1);
    let mut e: *mut ShanjieEngine = ptr::null_mut();
    // SAFETY: `shared.0` is a valid `ShanjieShared` used on one thread at a time; `packs_dir` is NUL-terminated.
    let rc = unsafe { core_ffi::shanjie_engine_new_shared(shared.0, u32::from(layout), packs_dir.as_ptr(), packs, &mut e) };
    if rc != 0 || e.is_null() {
        return None;
    }
    // SAFETY: uniquely owned fresh engine, not yet installed.
    let ok = unsafe { configure_engine_raw(e, settings) };
    if !ok {
        // SAFETY: failed fresh engine, freed once outside `SHARED`.
        unsafe { core_ffi::shanjie_engine_free(e) };
        return None;
    }
    // SAFETY: live, uniquely owned engine handle created with `layout` and `packs`.
    Some(unsafe { EngineBox::from_raw_layout_packs(e, layout, packs as u8) })
}

/// Single unified engine swap helper executed strictly under `SHARED` (WIN-W4 §1.1):
/// covers BOTH immediate idle replacement (`install_rebuilt`) and deferred replacement (`promote_pending`).
/// If this host holds `host.lock` (`g.learning_dir` is `Some`), opens learning on the unexposed `new_eng`
/// INSIDE `SHARED` BEFORE publishing it via `g.eng.replace(new_eng)`. Displaced `old` engine is returned
/// so the caller drops it strictly OUTSIDE `SHARED`.
fn swap_engine_locked(g: &mut Shared, new_eng: EngineBox) -> Option<EngineBox> {
    if let Some(dir) = g.learning_dir.as_ref() {
        // SAFETY: `new_eng` is uniquely owned and not yet exposed in `g.eng`; `dir` is NUL-terminated UTF-8.
        // `WIN-W4-CORE` `LearnStore` pins `learning` with `FILE_SHARE_READ | FILE_SHARE_WRITE` and closes
        // `learning.tsv` before returning, so idle `old` poses no lock conflict.
        let rc = unsafe { core_ffi::shanjie_engine_learning_open(new_eng.as_ptr(), dir.as_ptr()) };
        g.learning_unavailable = rc != 0;
    }
    // Fail-closed: freshly swapped engine starts with learning write off until an authorized key runs.
    g.ctx_allow_learning = false;
    // SAFETY: `new_eng` is live under `SHARED`.
    unsafe {
        let _ = core_ffi::shanjie_engine_set_learning(new_eng.as_ptr(), 0);
    }
    g.eng_gen = g.eng_gen.wrapping_add(1);
    g.eng.replace(new_eng)
}

/// Installs a rebuilt engine non-blockingly (WIN-W1 §1.3, W1-04; WIN-W2 §1.1; WIN-W3; WIN-W4 §1.1; WIN-W7 §1.1; WIN-W8 §1.1):
/// - If `g.owner.is_none() || !g.composing`, opens learning on `new_eng` inside `SHARED` via `swap_engine_locked`
///   and swaps into `g.eng` at once, updates `ClientConfig.layout` and `config_gen` atomically, and discards rerank/pred/snap state.
/// - If `g.owner.is_some() && g.composing`, parks it in `g.pending_eng` (replacing any earlier parked engine)
///   while keeping `ClientConfig.layout` at `g.live_layout`, to be promoted via `promote_pending` -> `swap_engine_locked`.
/// - Old engines (swapped-out `eng` or superseded `pending_eng`) are ALWAYS dropped AFTER releasing `SHARED`.
pub fn install_rebuilt(new_eng: EngineBox, settings: &Settings) -> u64 {
    if settings.rerank {
        ensure_rerank_thread();
    }
    if settings.prediction {
        pred::ensure_pred_thread();
    }
    // SAFETY: `new_eng` is uniquely owned before entering `SHARED`.
    let levels_mask = unsafe { query_rerank_levels(new_eng.as_ptr()) };
    let new_layout = new_eng.layout();
    let new_packs_mask = new_eng.loaded_packs_mask();
    let hashed_profiles = profile::build_hashed_profiles(&settings.app_profiles);
    let (config_gen, old_a, old_b) = {
        let mut g = lock_wait();
        let old_settings = g.settings.clone().unwrap_or_default();
        if g.owner.is_none() || !g.composing {
            own(&mut g, None);
            let old_pending = g.pending_eng.take().map(|p| p.eng);
            g.live_layout = new_layout;
            g.live_packs_mask = new_packs_mask;
            // Fresh rebuilt engine starts at core default profile 0 (chat); reset so next key re-applies formal if needed (WIN-W5 §1.3).
            g.profile = 0;
            g.rerank_levels_mask = levels_mask;
            let old_eng = swap_engine_locked(&mut g, new_eng);
            g.config_gen = g.config_gen.wrapping_add(1).max(1);
            let flags = compute_learning_status_flags(&g);
            g.client_config = settings.to_client_config(g.config_gen, levels_mask, flags);
            g.client_config.layout = g.live_layout;
            g.client_config.loaded_packs_mask = g.live_packs_mask;
            g.client_config.update_avail = g.update_avail;
            g.settings = Some(strip_plaintext_profiles(settings));
            g.app_profiles_hashed = Some(hashed_profiles);
            CONFIG_GEN.store(g.config_gen, Ordering::Release);
            KEY_SCHEME.store(g.client_config.key_scheme, Ordering::Release);
            RERANK.store(settings.rerank, Ordering::Release);
            sync_config_cache(&g);
            (g.config_gen, old_eng, old_pending)
        } else {
            // While active composition keeps `g.eng` live, sync any changed non-rebuild setters onto `g.eng`
            // without changing `ClientConfig.layout` or `loaded_packs_mask` (Invariant (b)).
            let setters_changed = affects_in_place_setter(&old_settings, settings);
            if setters_changed {
                if let Some(eng) = g.eng.as_ref() {
                    // SAFETY: live engine under `SHARED`.
                    unsafe { apply_changed_setters_raw(eng.as_ptr(), &old_settings, settings) };
                }
                if !settings.rerank {
                    drop(rr().discard());
                    RR_CHANGED.notify_all();
                }
                if !settings.prediction {
                    pred::discard();
                    if g.snap.as_ref().is_some_and(|s| !s.from_rerank) {
                        g.snap = None;
                    }
                }
            }
            let flags = compute_learning_status_flags(&g);
            let mut next_cfg = settings.to_client_config(g.client_config.config_gen, g.rerank_levels_mask, flags);
            next_cfg.layout = g.live_layout;
            next_cfg.loaded_packs_mask = g.live_packs_mask;
            next_cfg.update_avail = g.update_avail;
            let cfg_changed = next_cfg != g.client_config;
            if setters_changed || cfg_changed {
                g.config_gen = g.config_gen.wrapping_add(1).max(1);
                next_cfg.config_gen = g.config_gen;
                g.client_config = next_cfg;
                CONFIG_GEN.store(g.config_gen, Ordering::Release);
                KEY_SCHEME.store(g.client_config.key_scheme, Ordering::Release);
                RERANK.store(settings.rerank, Ordering::Release);
            }
            g.app_profiles_hashed = Some(hashed_profiles);
            g.settings = Some(strip_plaintext_profiles(settings));
            sync_config_cache(&g);
            let old_pending = g.pending_eng.replace(PendingEngine { eng: new_eng, levels_mask }).map(|p| p.eng);
            (g.config_gen, old_pending, None)
        }
    };
    // Drop old engines strictly OUTSIDE `SHARED`.
    drop(old_a);
    drop(old_b);
    config_gen
}

/// Promotes `g.pending_eng` into `g.eng` via `swap_engine_locked` when no owner holds an active composition.
/// Invariant (b): atomically updates `ClientConfig.layout` and `config_gen` inside `SHARED` at the exact swap.
/// Invariant (c): re-applies the latest `g.settings` non-rebuild setters onto `pending.eng` before swap.
/// Resets `g.profile = 0` and refreshes `rerank_levels_mask` from the newly promoted engine (WIN-W5 §1.3).
/// Returns the displaced old engine so the caller drops it strictly AFTER releasing `SHARED`.
fn promote_pending(g: &mut Shared) -> Option<EngineBox> {
    if g.owner.is_some() {
        return None;
    }
    let pending = g.pending_eng.take()?;
    g.profile = 0;
    g.window = false;
    g.snap = None;
    drop(rr().discard());
    RR_CHANGED.notify_all();
    pred::discard();
    let s = g.settings.clone().unwrap_or_default();
    // SAFETY: `pending.eng` is uniquely owned and being installed under `SHARED`.
    unsafe {
        let _ = apply_active_setters_raw(pending.eng.as_ptr(), &s);
    }
    let new_layout = pending.eng.layout();
    let new_packs_mask = pending.eng.loaded_packs_mask();
    g.live_layout = new_layout;
    g.live_packs_mask = new_packs_mask;
    g.rerank_levels_mask = pending.levels_mask;
    let old = swap_engine_locked(g, pending.eng);
    let flags = compute_learning_status_flags(g);
    let mut next_cfg = s.to_client_config(g.config_gen, g.rerank_levels_mask, flags);
    next_cfg.layout = new_layout;
    next_cfg.loaded_packs_mask = new_packs_mask;
    next_cfg.update_avail = g.update_avail;
    if next_cfg != g.client_config {
        g.config_gen = g.config_gen.wrapping_add(1).max(1);
        next_cfg.config_gen = g.config_gen;
        g.client_config = next_cfg;
        CONFIG_GEN.store(g.config_gen, Ordering::Release);
        KEY_SCHEME.store(g.client_config.key_scheme, Ordering::Release);
        RERANK.store(s.rerank, Ordering::Release);
    }
    sync_config_cache(g);
    old
}

// ---- the rerank thread ----

/// The one rerank thread: takes the waiting job, runs it with no lock held, and puts it back as finished, or frees it when unwanted. Runs at `THREAD_PRIORITY_NORMAL`.
fn rerank_thread() -> ! {
    loop {
        let (token, job) = {
            let mut s = rr();
            loop {
                if let Some(next) = s.start() {
                    break next;
                }
                s = RR_CHANGED.wait(s).unwrap_or_else(|_| exit(EXIT_POISONED));
            }
        };
        #[cfg(test)]
        let _running = probe::Running::enter();
        let t0 = timing::now_us();
        // SAFETY: a live job that only this thread holds.
        let _ = unsafe { core_ffi::shanjie_rerank_run(job.0) };
        timing::record(timing::EV_RERANK_RUN, t0, timing::now_us());
        #[cfg(test)]
        drop(_running);
        let mut s = rr();
        drop(s.finish(token, job));
        drop(s);
        RR_CHANGED.notify_all();
    }
}

// ---- loading ----

/// Calls a setter that returns a snapshot; the snapshot is freed at once.
///
/// # Safety
/// `f` calls a core export with a valid engine and the given out pointer.
unsafe fn snap(f: impl FnOnce(*mut *mut ShanjieOutput) -> i32) -> bool {
    let mut o: *mut ShanjieOutput = ptr::null_mut();
    let rc = f(&mut o);
    if !o.is_null() {
        // SAFETY: an output of the core, freed once.
        unsafe { core_ffi::shanjie_output_free(o) };
    }
    rc == 0
}

/// Loads the engine of `dir/data` using all active settings (`Layout`, `KeyScheme`, `DemoteSensitive`,
/// `Rerank`, `RerankLevel`, `Prediction`, `CandidateVertical`, `FuzzyFlags`, `Tone3Sandhi`, `Abbreviation`,
/// `PunctLayout`, `HalfPunct`/`HalfPunctMask`, `Packs & 0x1F`, `English`, `EnglishReversalGuard`,
/// `EnglishKeyOrder`, `EnglishOverwrite` [default 0]) with async prediction (`set_pred_async(1)`),
/// vertical 3-column expand (`set_vertical_expand(1)`), `ascii = 0`, and `Learning = 0`.
pub fn load_with_settings(dir: &Path, settings: &Settings) -> Option<*mut ShanjieEngine> {
    fn c(p: PathBuf) -> Option<CString> {
        CString::new(p.to_str()?).ok()
    }
    let data = dir.join("data");
    let (lexicon, packs_dir) = (c(data.join("lexicon"))?, c(data.join("packs"))?);
    let (lm, tiny, colloquial) = (c(data.join("lm").join("bigram.sjlm"))?, c(data.join("lm").join("tinylm.sjtl"))?, c(data.join("lm").join("colloquial.sjlm"))?);
    let packs = active_packs_mask(settings);
    let layout = u32::from(settings.layout.min(1));
    let mut e: *mut ShanjieEngine = ptr::null_mut();
    // SAFETY: valid NUL-terminated strings and a live handle; freed on the first failing call.
    unsafe {
        if core_ffi::shanjie_engine_new_packs(lexicon.as_ptr(), layout, packs_dir.as_ptr(), packs, &mut e) != 0 || e.is_null() {
            return None;
        }
        let ok = core_ffi::shanjie_engine_load_lm(e, lm.as_ptr()) == 0
            && core_ffi::shanjie_engine_load_tinylm(e, tiny.as_ptr()) == 0
            && core_ffi::shanjie_engine_load_colloquial(e, colloquial.as_ptr()) == 0
            && configure_engine_raw(e, settings);
        if !ok {
            core_ffi::shanjie_engine_free(e);
            return None;
        }
    }
    Some(e)
}

/// Compatibility wrapper used by existing tests (`scheme`, `rerank`, `prediction = false`, default W6 packs `ACG | IT | MEME | BEAUTY = 29`).
#[cfg(test)]
pub fn load(dir: &Path, scheme: u32, rerank: bool) -> Option<*mut ShanjieEngine> {
    let s = Settings { key_scheme: (scheme as u8).min(1), rerank, prediction: false, ..Settings::default() };
    load_with_settings(dir, &s)
}

// ---- warm-up ----

const fn chr(c: char) -> Key {
    Key { kind: 1, ch: c as u32, modifiers: 0 }
}

pub(crate) const WARM_KEYS: [Key; 14] = [
    chr('a'),
    chr('u'),
    chr('/'),
    chr('6'),
    chr('w'),
    chr('u'),
    chr('0'),
    Key { kind: 2, ch: 0, modifiers: 0 },
    chr('y'),
    chr('l'),
    chr('3'),
    chr('g'),
    chr(';'),
    chr('4'),
];

#[cfg(feature = "timing")]
fn warm_disabled() -> bool {
    std::env::var_os("SHANJIE_HOST_NO_WARM").is_some_and(|v| v == "1")
}
#[cfg(not(feature = "timing"))]
fn warm_disabled() -> bool {
    false
}

/// Feeds `keys` to `e`, then discards state (reset mode 1).
///
/// # Safety
/// `e` is a live engine handle that no other thread uses.
pub unsafe fn warm_with(e: *mut ShanjieEngine, keys: &[Key]) -> bool {
    for (n, k) in keys.iter().enumerate() {
        let mut o: *mut ShanjieOutput = ptr::null_mut();
        // SAFETY: caller contract; `o` is a valid out pointer, freed at once.
        let rc = unsafe {
            let rc = core_ffi::shanjie_engine_key(e, ShanjieKey { kind: k.kind, ch: k.ch, modifiers: k.modifiers }, &mut o);
            if !o.is_null() {
                core_ffi::shanjie_output_free(o);
            }
            rc
        };
        if rc != 0 {
            timing::record(timing::EV_WARM_FAILED, n as u64, u64::from(rc as u32));
            break;
        }
    }
    let mut j: *mut ShanjieRerankJob = ptr::null_mut();
    // SAFETY: caller contract; a job handed out is freed once, by `Job`.
    if unsafe { core_ffi::shanjie_engine_rerank_take(e, &mut j) } == 0 && !j.is_null() {
        #[cfg(test)]
        probe::TAKES.fetch_add(1, Ordering::SeqCst);
        drop(Job(j));
    }
    let mut pj: *mut ShanjiePredJob = ptr::null_mut();
    // SAFETY: caller contract; a job handed out is freed once, by `PredJob`.
    if unsafe { core_ffi::shanjie_engine_pred_take(e, &mut pj) } == 0 && !pj.is_null() {
        #[cfg(test)]
        probe::PRED_TAKES.fetch_add(1, Ordering::SeqCst);
        drop(PredJob(pj));
    }
    // SAFETY: caller contract.
    unsafe { reset(e) }
}

pub fn warmed_with_settings(dir: &Path, settings: &Settings, e: *mut ShanjieEngine) -> Option<*mut ShanjieEngine> {
    if warm_disabled() {
        return Some(e);
    }
    let t0 = timing::now_us();
    // SAFETY: `e` is the engine `load_with_settings` just made; nothing else holds it.
    let clean = unsafe { warm_with(e, &WARM_KEYS) };
    timing::record(timing::EV_WARM, t0, timing::now_us());
    if clean {
        return Some(e);
    }
    // SAFETY: freed once, never installed.
    unsafe { core_ffi::shanjie_engine_free(e) };
    load_with_settings(dir, settings)
}

#[allow(dead_code)]
pub fn warmed(dir: &Path, scheme: u32, rerank: bool, e: *mut ShanjieEngine) -> Option<*mut ShanjieEngine> {
    let s = Settings { key_scheme: (scheme as u8).min(1), rerank, prediction: false, ..Settings::default() };
    warmed_with_settings(dir, &s, e)
}

// ---- keys ----

struct CoreOut {
    handled: bool,
    commit: String,
    preedit: String,
    cursor: u32,
    candidate_selected: i32,
    candidate_first: u32,
    candidate_total: u32,
    candidate_vertical: u8,
    candidate_columns: u8,
    english_run_utf16_start: u32,
    english_run_utf16_len: u32,
    active_span_utf16_start: u32,
    active_span_utf16_len: u32,
    candidates: Vec<String>,
}

/// Copies and frees one output of the core; `None` for NULL.
/// Passes through both open windows (`candidate_selected >= 0`) and passive prediction rows
/// (`candidate_selected == -1 && candidate_count > 0`, `candidate_vertical ∈ {0, 2}`).
///
/// # Safety
/// `o` is NULL or a live output of the core that nothing else frees.
unsafe fn copy_out(o: *mut ShanjieOutput) -> Option<CoreOut> {
    if o.is_null() {
        return None;
    }
    // SAFETY: a live output of the core; its strings are valid NUL-terminated UTF-8 until freed.
    let out = unsafe {
        let r = &*o;
        let s = |p: *const std::os::raw::c_char| CStr::from_ptr(p).to_string_lossy().into_owned();
        let has_cands = r.candidate_count > 0 && !r.candidates.is_null();
        let candidates = if has_cands { (0..r.candidate_count as usize).map(|i| s(*r.candidates.add(i))).collect() } else { Vec::new() };
        let vertical = if has_cands { (r.candidate_vertical.min(2)) as u8 } else { 0 };
        let cols = if r.candidate_selected >= 0 && matches!(r.candidate_columns, 0 | 3 | 9) { r.candidate_columns as u8 } else { 0 };
        CoreOut {
            handled: r.handled != 0,
            commit: s(r.commit),
            preedit: s(r.preedit),
            cursor: r.cursor_utf16,
            candidate_selected: r.candidate_selected,
            candidate_first: if has_cands { r.candidate_first } else { 0 },
            candidate_total: if has_cands { r.candidate_total } else { 0 },
            candidate_vertical: vertical,
            candidate_columns: cols,
            english_run_utf16_start: r.english_run_utf16_start,
            english_run_utf16_len: r.english_run_utf16_len,
            active_span_utf16_start: r.active_span_utf16_start,
            active_span_utf16_len: r.active_span_utf16_len,
            candidates,
        }
    };
    // SAFETY: freed once, right after the copy.
    unsafe { core_ffi::shanjie_output_free(o) };
    Some(out)
}

/// # Safety
/// `e` is a live engine handle, used under `SHARED`.
unsafe fn send(e: *mut ShanjieEngine, k: Key) -> Option<CoreOut> {
    let mut o: *mut ShanjieOutput = ptr::null_mut();
    // SAFETY: caller contract; `o` is a valid out pointer.
    let rc = unsafe { core_ffi::shanjie_engine_key(e, ShanjieKey { kind: k.kind, ch: k.ch, modifiers: k.modifiers }, &mut o) };
    // SAFETY: the output of the call above.
    let out = unsafe { copy_out(o) };
    out.filter(|_| rc == 0)
}

/// # Safety
/// `e` is a live engine handle, used under `SHARED`.
unsafe fn reset(e: *mut ShanjieEngine) -> bool {
    // SAFETY: caller contract.
    unsafe { snap(|o| core_ffi::shanjie_engine_reset(e, 1, o)) }
}

pub enum Answer {
    NotReady,
    Busy,
    Out(Out),
}

/// Empty valid PROTO 5 `Out` for W1 stubs (`T_PICK`, `T_PAGE`).
pub fn empty_out(handled: bool) -> Out {
    Out {
        config_gen: config_gen(),
        ran: true,
        core_error: false,
        took_over: false,
        handled,
        pending: false,
        pred_pending: false,
        commit: Vec::new(),
        preedit: Vec::new(),
        cursor_utf16: 0,
        candidate_selected: -1,
        candidate_first: 0,
        candidate_total: 0,
        candidate_vertical: 0,
        candidate_columns: 0,
        english_run_utf16_start: 0,
        english_run_utf16_len: 0,
        active_span_utf16_start: 0,
        active_span_utf16_len: 0,
        candidates: Vec::new(),
    }
}

fn wire(config_gen: u64, took_over: bool, out: Option<CoreOut>, pending: bool, pred_pending: bool) -> Out {
    match out {
        Some(o) => Out {
            config_gen,
            ran: true,
            core_error: false,
            took_over,
            handled: o.handled,
            pending,
            pred_pending,
            commit: o.commit.encode_utf16().collect(),
            preedit: o.preedit.encode_utf16().collect(),
            cursor_utf16: o.cursor,
            candidate_selected: o.candidate_selected,
            candidate_first: o.candidate_first,
            candidate_total: o.candidate_total,
            candidate_vertical: o.candidate_vertical,
            candidate_columns: o.candidate_columns,
            english_run_utf16_start: o.english_run_utf16_start,
            english_run_utf16_len: o.english_run_utf16_len,
            active_span_utf16_start: o.active_span_utf16_start,
            active_span_utf16_len: o.active_span_utf16_len,
            candidates: o.candidates.iter().map(|c| c.encode_utf16().collect()).collect(),
        },
        None => Out {
            config_gen,
            ran: true,
            core_error: true,
            took_over,
            handled: false,
            pending,
            pred_pending,
            commit: Vec::new(),
            preedit: Vec::new(),
            cursor_utf16: 0,
            candidate_selected: -1,
            candidate_first: 0,
            candidate_total: 0,
            candidate_vertical: 0,
            candidate_columns: 0,
            english_run_utf16_start: 0,
            english_run_utf16_len: 0,
            active_span_utf16_start: 0,
            active_span_utf16_len: 0,
            candidates: Vec::new(),
        },
    }
}

/// Changes the owner under `SHARED`. Unconditionally clears `ctx_allow_learning` and, whenever clearing the
/// owner (`None`), resets core `self.ascii` to `0` and `set_learning(0)` fail-closed (W3 / W4 F4).
fn own(g: &mut Shared, owner: Option<Owner>) {
    g.owner = owner;
    OWNER_CTX.store(owner.map_or(0, |o| o.ctx), Ordering::SeqCst);
    OWNER_CONN.store(owner.map_or(0, |o| o.conn), Ordering::SeqCst);
    g.composing = false;
    g.window = false;
    g.snap = None;
    g.ctx_allow_learning = false;
    if owner.is_none() {
        if let Some(eng) = g.eng.as_ref() {
            // SAFETY: live engine under `SHARED`.
            unsafe {
                reset_ascii_raw(eng.as_ptr());
                let _ = core_ffi::shanjie_engine_set_learning(eng.as_ptr(), 0);
            }
        }
    }
    drop(rr().discard());
    RR_CHANGED.notify_all();
    pred::discard();
}

/// Queries `shanjie_engine_pred_pending(e)` under `SHARED`.
///
/// # Safety
/// `e` is `g.eng`'s current live handle under `SHARED`.
unsafe fn pred_pending_raw(e: *mut ShanjieEngine) -> bool {
    let mut p = 0u32;
    // SAFETY: caller contract; `p` is a valid out pointer.
    unsafe { core_ffi::shanjie_engine_pred_pending(e, &mut p) == 0 && p != 0 }
}

/// Applies a finished rerank job and frees it. Returns `(changed_out, displaced_old_engine)` — if a core error
/// cleared the owner and promoted `pending_eng`, the caller MUST drop `displaced_old_engine` AFTER releasing `SHARED`.
///
/// # Safety
/// `e` is `g.eng`'s current live handle and `g` is the guard of `SHARED`.
unsafe fn apply(g: &mut Shared, e: *mut ShanjieEngine, job: Job) -> (Option<CoreOut>, Option<EngineBox>) {
    let mut o: *mut ShanjieOutput = ptr::null_mut();
    // SAFETY: caller contract; the job's run has returned and it is freed right after apply.
    let (rc, out) = unsafe { (core_ffi::shanjie_engine_rerank_apply(e, job.0, &mut o), copy_out(o)) };
    drop(job);
    match rc {
        0 => (out, None),
        core_ffi::SHANJIE_NO_CHANGE => (None, None),
        _ => {
            // SAFETY: `e` is live under `SHARED`; clear left context on core error (F4).
            unsafe {
                let _ = core_ffi::shanjie_engine_set_left_context(e, ptr::null());
            }
            own(g, None);
            (None, promote_pending(g))
        }
    }
}

/// Applies a finished prediction job and frees it. `SHANJIE_NO_CHANGE` (5) is discarded without clearing waiting state.
///
/// # Safety
/// `e` is `g.eng`'s current live handle and `g` is the guard of `SHARED`.
unsafe fn apply_pred(g: &mut Shared, e: *mut ShanjieEngine, job: PredJob) -> (Option<CoreOut>, Option<EngineBox>) {
    let mut o: *mut ShanjieOutput = ptr::null_mut();
    // SAFETY: caller contract; the job's run has returned and it is freed right after apply.
    let (rc, out) = unsafe { (core_ffi::shanjie_engine_pred_apply(e, job.as_ptr(), &mut o), copy_out(o)) };
    drop(job);
    match rc {
        0 => (out, None),
        core_ffi::SHANJIE_NO_CHANGE => (None, None),
        _ => {
            // SAFETY: `e` is live under `SHARED`; clear left context on core error (F4).
            unsafe {
                let _ = core_ffi::shanjie_engine_set_left_context(e, ptr::null());
            }
            own(g, None);
            (None, promote_pending(g))
        }
    }
}

/// Takes any planned `PredJob` into `PRED` under `SHARED`, or discards stale `PRED` if nothing is owed.
///
/// # Safety
/// `e` is `g.eng`'s current live handle under `SHARED`.
unsafe fn take_pred_only(g: &mut Shared, e: *mut ShanjieEngine, me: Owner, ended: bool) -> (bool, Option<EngineBox>) {
    let mut pj: *mut ShanjiePredJob = ptr::null_mut();
    // SAFETY: `e` is live under `SHARED`.
    #[cfg(test)]
    probe::PRED_TAKE_CALLS.fetch_add(1, Ordering::SeqCst);
    let rc = unsafe { core_ffi::shanjie_engine_pred_take(e, &mut pj) };
    if !pj.is_null() {
        #[cfg(test)]
        probe::PRED_TAKES.fetch_add(1, Ordering::SeqCst);
        pred::put(me, pj);
        (true, None)
    } else if rc != 0 {
        // SAFETY: `e` is live under `SHARED`; clear left context on error (F4).
        unsafe {
            let _ = core_ffi::shanjie_engine_set_left_context(e, ptr::null());
        }
        own(g, None);
        (false, promote_pending(g))
    } else {
        if ended || !unsafe { pred_pending_raw(e) } {
            pred::discard();
        }
        (true, None)
    }
}

/// Pairs `rerank_take` and `pred_take` after `key` or `pick`, clears left context on end/error (F4),
/// and promotes `pending_eng` if the composition ended cleanly.
///
/// # Safety
/// `e` is `g.eng`'s current live handle under `SHARED`.
unsafe fn take_jobs_after_engine_call(g: &mut Shared, e: *mut ShanjieEngine, me: Owner, out: Option<&CoreOut>) -> (bool, Option<EngineBox>) {
    let ended = out.is_none_or(|o| o.preedit.is_empty() && o.candidate_selected < 0);
    let mut j: *mut ShanjieRerankJob = ptr::null_mut();
    // SAFETY: `e` is still the live `g.eng` under `SHARED`.
    #[cfg(test)]
    probe::RERANK_TAKE_CALLS.fetch_add(1, Ordering::SeqCst);
    let rc = unsafe { core_ffi::shanjie_engine_rerank_take(e, &mut j) };
    if !j.is_null() {
        #[cfg(test)]
        probe::TAKES.fetch_add(1, Ordering::SeqCst);
        drop(rr().put(me, Job(j)));
        RR_CHANGED.notify_all();
    } else if rc != 0 {
        // SAFETY: `e` is still the live `g.eng` under `SHARED`; clear left context on error (F4).
        unsafe {
            let _ = core_ffi::shanjie_engine_set_left_context(e, ptr::null());
        }
        own(g, None);
        return (false, promote_pending(g));
    } else if ended {
        drop(rr().discard());
    }
    let (pred_ok, displaced) = unsafe { take_pred_only(g, e, me, ended) };
    if !pred_ok {
        return (false, displaced);
    }
    if ended {
        // Composition ended cleanly: reset ascii, clear left context and learning write authority before any pending swap (W3/W4/W5 F4).
        g.ctx_allow_learning = false;
        // SAFETY: `e` is still the live `g.eng` under `SHARED`.
        unsafe {
            reset_ascii_raw(e);
            let _ = core_ffi::shanjie_engine_set_left_context(e, ptr::null());
            let _ = core_ffi::shanjie_engine_set_learning(e, 0);
        }
        if g.pending_eng.is_some() {
            own(g, None);
            return (true, promote_pending(g));
        }
    }
    (true, None)
}

/// Waits for an in-flight rerank job before Enter, releasing `SHARED` during the wait.
/// NEVER holds a raw `*mut ShanjieEngine` across `drop(g)`: after re-locking `SHARED`,
/// checks `g.owner == Some(me) && g.eng_gen == eng_gen` and re-reads `g.eng`.
/// Any displaced engine from an error-induced pending promotion is returned for the caller to drop AFTER `drop(g)`.
fn catch_up(mut g: MutexGuard<'static, Shared>, me: Owner) -> (MutexGuard<'static, Shared>, Option<EngineBox>) {
    let eng_gen = g.eng_gen;
    let mut s = rr();
    if let Some(job) = s.take_done(me) {
        drop(s);
        let old = if let Some(e) = g.eng.as_ref().map(EngineBox::as_ptr) {
            // SAFETY: live engine read under `SHARED`.
            unsafe { apply(&mut g, e, job) }.1
        } else {
            drop(job);
            None
        };
        return (g, old);
    }
    if !s.in_flight(me) {
        return (g, None);
    }
    // Release `SHARED` while waiting for the rerank job; no raw engine pointer is carried across this line.
    drop(g);
    #[cfg(test)]
    probe::ENTER_WAITS.fetch_add(1, Ordering::SeqCst);
    let until = Instant::now() + ENTER_WAIT;
    while s.in_flight(me) {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        s = RR_CHANGED.wait_timeout(s, left).unwrap_or_else(|_| exit(EXIT_POISONED)).0;
    }
    drop(s);
    let mut g = lock_wait();
    let mut old = None;
    // Re-check owner AND engine generation, and re-read `g.eng` fresh under `SHARED` (UAF-free).
    if g.owner == Some(me) && g.eng_gen == eng_gen {
        let done = rr().take_done(me);
        if let Some(job) = done {
            if let Some(e) = g.eng.as_ref().map(EngineBox::as_ptr) {
                // SAFETY: freshly read live engine under `SHARED`, same generation as the job.
                old = unsafe { apply(&mut g, e, job) }.1;
            } else {
                drop(job);
            }
        }
    }
    (g, old)
}

/// One key for `me` with per-connection profile/left-context policy (WIN-W5 §1.3, F1, F2, F4, F7, F10, F11)
/// and verified per-key learning authority (WIN-W4 §1.2, F2, F4, F6, F7).
/// Never holds a raw `*mut ShanjieEngine` across `drop(g)`, sanitizes `modifiers` to the allowlist,
/// sets `set_learning_read` and `set_learning` AFTER `catch_up()`, `took_over` `reset(e)`, and `set_profile`
/// immediately before `send(e, k)` inside the same `SHARED` lock hold, and drops any displaced engine
/// strictly AFTER releasing `SHARED`.
pub fn key_with_context_and_auth(
    me: Owner,
    k: Key,
    policy: ClientPolicy,
    left_context: &[u16],
    auth: LearnAuth,
) -> Answer {
    // F2: strip all non-allowlisted modifier bits (notably MOD_COMMAND) before touching the core.
    let k = Key { modifiers: crate::startup::sanitize_modifiers(k.modifiers), ..k };
    let mut g = match SHARED.try_lock() {
        Ok(g) => g,
        Err(TryLockError::WouldBlock) => return Answer::Busy,
        Err(TryLockError::Poisoned(_)) => exit(EXIT_POISONED),
    };
    if g.eng.is_none() {
        return Answer::NotReady;
    }
    g.snap = None;
    let mut old_a: Option<EngineBox> = None;
    if g.owner == Some(me) && k.kind == KIND_ENTER && !g.window {
        let (g2, old) = catch_up(g, me);
        g = g2;
        old_a = old;
    }
    // Always re-read `g.eng` fresh after `catch_up` (which may have released `SHARED`).
    let Some(e) = g.eng.as_ref().map(EngineBox::as_ptr) else {
        drop(g);
        drop(old_a);
        return Answer::NotReady;
    };
    let took_over = g.owner != Some(me);
    if took_over {
        // F4: unconditional `reset(e)` and `reset_ascii_raw(e)` on owner change even if previous `g.owner` was `None`.
        // SAFETY: `e` was just read from `g.eng` under `SHARED`.
        unsafe {
            reset(e);
            reset_ascii_raw(e);
        }
        own(&mut g, Some(me));
    }
    // F7 & F10: synchronize profile under `SHARED` against live `Settings.profile_mode` + hashed `AppProfiles`.
    let profile_mode = g.settings.as_ref().map_or(0, |s| s.profile_mode);
    let desired_profile = profile::resolve_profile_opt(profile_mode, g.app_profiles_hashed.as_ref(), policy);
    if desired_profile != g.profile {
        // SAFETY: `e` is the live `g.eng` under `SHARED`.
        if unsafe { snap(|o| core_ffi::shanjie_engine_set_profile(e, desired_profile, o)) } {
            g.profile = desired_profile;
            if !took_over {
                drop(rr().discard());
                RR_CHANGED.notify_all();
                pred::discard();
            }
        } else {
            // Failure leaves `g.profile` unchanged, clears left context and owner (and learning write off).
            // SAFETY: `e` is the live `g.eng` under `SHARED`.
            unsafe {
                let _ = core_ffi::shanjie_engine_set_left_context(e, ptr::null());
            }
            own(&mut g, None);
            let old_b = promote_pending(&mut g);
            let cfg_gen = g.config_gen;
            drop(g);
            drop(old_a);
            drop(old_b);
            return Answer::Out(wire(cfg_gen, took_over, None, false, false));
        }
    }
    // F1, F2, F4: three-branch left-context handling.
    // CRITICAL: when token-allowed and `left_context` is empty (Key 2+ of a composition), NEVER call
    // `shanjie_engine_set_left_context(e, NULL)` — that would wipe Key 1's left context!
    if !policy.allow_left_context {
        // SAFETY: `e` is the live `g.eng` under `SHARED`.
        unsafe {
            let _ = core_ffi::shanjie_engine_set_left_context(e, ptr::null());
        }
        timing::record(timing::EV_LEFT_CTX, 0, 1);
    } else if !left_context.is_empty() {
        let mut applied = false;
        if let Ok(utf8) = String::from_utf16(left_context) {
            if let Ok(cstr) = CString::new(utf8) {
                // SAFETY: `e` is live under `SHARED` and `cstr` is valid NUL-terminated UTF-8.
                applied = unsafe { core_ffi::shanjie_engine_set_left_context(e, cstr.as_ptr()) } == 0;
            }
        }
        if !applied {
            // SAFETY: `e` is live under `SHARED`.
            unsafe {
                let _ = core_ffi::shanjie_engine_set_left_context(e, ptr::null());
            }
        }
        timing::record(timing::EV_LEFT_CTX, u64::from(applied), 0);
    } else {
        timing::record(timing::EV_LEFT_CTX, 0, 0);
    }

    // F4/F6/F7: race-free per-key learning read/write gate in the same `SHARED` lock hold as `send(e, k)`.
    g.ctx_allow_learning = auth.write;
    // SAFETY: `e` is the live `g.eng` under `SHARED`.
    unsafe {
        let _ = core_ffi::shanjie_engine_set_learning_read(e, u32::from(auth.read));
        let _ = core_ffi::shanjie_engine_set_learning(e, u32::from(auth.write));
    }

    // SAFETY: `e` is the live `g.eng` under `SHARED`.
    let out = unsafe { send(e, k) };
    sync_learning_flags_if_changed(&mut g);
    let Some(o) = out else {
        // F4 & F11: core returned non-zero — immediately clear left context, learning write, owner, and residual rerank/pred jobs.
        // SAFETY: `e` is the live `g.eng` under `SHARED`.
        unsafe {
            let _ = core_ffi::shanjie_engine_set_left_context(e, ptr::null());
        }
        own(&mut g, None);
        let old_b = promote_pending(&mut g);
        let cfg_gen = g.config_gen;
        drop(g);
        drop(old_a);
        drop(old_b);
        return Answer::Out(wire(cfg_gen, took_over, None, false, false));
    };
    g.composing = !o.preedit.is_empty() || o.candidate_selected >= 0;
    g.window = o.candidate_selected >= 0;
    // SAFETY: `e` is still the live `g.eng` under `SHARED`.
    let (jobs_ok, old_b) = unsafe { take_jobs_after_engine_call(&mut g, e, me, Some(&o)) };
    let pending = rr().pending(me);
    let pred_pending = if jobs_ok && old_b.is_none() { (unsafe { pred_pending_raw(e) }) || pred::pending(me) } else { false };
    let cfg_gen = g.config_gen;
    drop(g);
    // Old engines dropped strictly OUTSIDE `SHARED`.
    drop(old_a);
    drop(old_b);
    Answer::Out(wire(cfg_gen, took_over, Some(o), pending, pred_pending))
}

/// Test convenience wrapper for W5 profile/left-context tests (fail-closed learning write = false, read = true).
#[cfg(test)]
pub fn key_with_context(me: Owner, k: Key, policy: ClientPolicy, left_context: &[u16]) -> Answer {
    key_with_context_and_auth(me, k, policy, left_context, LearnAuth { write: false, read: true })
}

/// Test convenience wrapper for W4 Windows learning-authority tests (chat desktop policy, no left context).
#[cfg(all(windows, test))]
pub fn key_with_auth(me: Owner, k: Key, auth: LearnAuth) -> Answer {
    key_with_context_and_auth(me, k, ClientPolicy::chat_desktop(), &[], auth)
}

/// Test convenience wrapper for pre-W5 chat-profile tests (no left context, fail-closed learning write = false).
#[cfg(test)]
pub fn key(me: Owner, k: Key) -> Answer {
    key_with_context_and_auth(me, k, ClientPolicy::chat_desktop(), &[], LearnAuth { write: false, read: true })
}

/// Mouse pick of index `index` for `me` with verified learning authority (WIN-W2 §1.1, WIN-W4 §1.2):
/// - If `g.owner != Some(me)`: touches nothing and returns `Out { ran: true, core_error: true, took_over: true, handled: false, .. }`.
/// - If `g.owner == Some(me)`: NEVER calls `catch_up()`; enforces `set_learning_read(auth.read)` and
///   `set_learning(auth.write && g.ctx_allow_learning)` immediately before `shanjie_engine_pick` under `SHARED`
///   so clicking a candidate in a `PRIVATE_ONLY` field (`ctx_allow_learning == false`) NEVER persists to `learning.tsv`.
/// - Clears `ctx_allow_learning` and `set_learning(0)` on composition end (`take_jobs_after_engine_call`) or core error (`own(None)`).
pub fn pick_with_auth(me: Owner, index: u32, auth: LearnAuth) -> Answer {
    let mut g = match SHARED.try_lock() {
        Ok(g) => g,
        Err(TryLockError::WouldBlock) => return Answer::Busy,
        Err(TryLockError::Poisoned(_)) => exit(EXIT_POISONED),
    };
    if g.eng.is_none() {
        return Answer::NotReady;
    }
    if g.owner != Some(me) {
        let mut o = empty_out(false);
        o.config_gen = g.config_gen;
        o.core_error = true;
        o.took_over = true;
        return Answer::Out(o);
    }
    g.snap = None;
    let Some(e) = g.eng.as_ref().map(EngineBox::as_ptr) else {
        return Answer::NotReady;
    };
    let allow_write = auth.write && g.ctx_allow_learning;
    // SAFETY: `e` is the live `g.eng` under `SHARED`.
    unsafe {
        let _ = core_ffi::shanjie_engine_set_learning_read(e, u32::from(auth.read));
        let _ = core_ffi::shanjie_engine_set_learning(e, u32::from(allow_write));
    }
    let mut o_ptr: *mut ShanjieOutput = ptr::null_mut();
    // SAFETY: `e` is the live `g.eng` under `SHARED`; `o_ptr` is a valid out pointer.
    let rc = unsafe { core_ffi::shanjie_engine_pick(e, index, &mut o_ptr) };
    // SAFETY: output of the call above, copied and freed once.
    let out = unsafe { copy_out(o_ptr) };
    sync_learning_flags_if_changed(&mut g);
    match rc {
        0 => {
            if let Some(o) = &out {
                g.composing = !o.preedit.is_empty() || o.candidate_selected >= 0;
                g.window = o.candidate_selected >= 0;
            } else {
                g.composing = false;
                g.window = false;
            }
            // SAFETY: `e` is still the live `g.eng` under `SHARED`.
            let (jobs_ok, old_eng) = unsafe { take_jobs_after_engine_call(&mut g, e, me, out.as_ref()) };
            let pending = rr().pending(me);
            let pred_pending = if jobs_ok && old_eng.is_none() { (unsafe { pred_pending_raw(e) }) || pred::pending(me) } else { false };
            let cfg_gen = g.config_gen;
            drop(g);
            drop(old_eng);
            Answer::Out(wire(cfg_gen, false, out, pending, pred_pending))
        }
        2 => {
            // No prediction row / window or index out of range: state unchanged, never reset.
            // If `pick` caught up an owed prediction row to empty before returning 2, discard any stale PRED slot.
            let pred_owed = unsafe { pred_pending_raw(e) };
            if !pred_owed {
                pred::discard();
            }
            let pending = rr().pending(me);
            let pred_pending = pred_owed || pred::pending(me);
            let cfg_gen = g.config_gen;
            drop(g);
            Answer::Out(wire(cfg_gen, false, None, pending, pred_pending))
        }
        _ => {
            // Core returned 4 (or unexpected error) and reset itself in discard mode; clear left context and learning write defensively (F4).
            // SAFETY: `e` is live under `SHARED`.
            unsafe {
                let _ = core_ffi::shanjie_engine_set_left_context(e, ptr::null());
            }
            own(&mut g, None);
            let old_eng = promote_pending(&mut g);
            let cfg_gen = g.config_gen;
            drop(g);
            drop(old_eng);
            Answer::Out(wire(cfg_gen, false, None, false, false))
        }
    }
}

/// Test convenience wrapper for pre-W4 `pick` tests (fail-closed learning write = false, read = true).
#[cfg(test)]
pub fn pick(me: Owner, index: u32) -> Answer {
    pick_with_auth(me, index, LearnAuth { write: false, read: true })
}

/// Candidate page turn (`delta` ∈ {-1, +1}) for `me` with verified learning authority (WIN-W8 §1.1, W8-05, WIN-W4 §1.2):
/// - First verifies `g.owner == Some(me)`: a non-owner touches NOTHING (neither `g.snap`, `RR`, `PRED` nor engine)
///   and returns the fixed empty `Out { ran: true, core_error: true, took_over: true, handled: false, pending: false, pred_pending: false, candidate_selected: -1, .. }`.
/// - Defensively verifies `delta ∈ {-1, 1}` (invalid returns `core_error: true, handled: false` without resetting).
/// - NEVER calls `catch_up()`, NEVER clears in-flight `RR`/`PRED` on valid or `rc == 2` calls.
/// - Enforces `set_learning_read(auth.read)` and `set_learning(auth.write && g.ctx_allow_learning)` before `shanjie_engine_page`
///   (`shanjie_engine_page` never writes to `LearnStore`, while enforcing `0` on any unauthorized/private context without
///   corrupting `paused`/`fixed.pre` of an active authorized composition).
/// - `rc == 0`: when `handled`, updates `g.composing`/`g.window` and clears `g.snap = None`; returns `Out` truthfully.
/// - `rc == 2`: never resets engine; returns `core_error: true, handled: false`.
/// - `rc == 4` (or other): calls `own(&mut g, None)` (clears `RR`/`PRED`/`g.snap`/`ctx_allow_learning`/`set_learning(0)`) and promotes `pending_eng` outside `SHARED`.
pub fn page_with_auth(me: Owner, delta: i8, auth: LearnAuth) -> Answer {
    let mut g = match SHARED.try_lock() {
        Ok(g) => g,
        Err(TryLockError::WouldBlock) => return Answer::Busy,
        Err(TryLockError::Poisoned(_)) => exit(EXIT_POISONED),
    };
    if g.eng.is_none() {
        return Answer::NotReady;
    }
    if g.owner != Some(me) {
        let mut o = empty_out(false);
        o.config_gen = g.config_gen;
        o.core_error = true;
        o.took_over = true;
        return Answer::Out(o);
    }
    if delta != -1 && delta != 1 {
        let mut o = empty_out(false);
        o.config_gen = g.config_gen;
        o.core_error = true;
        return Answer::Out(o);
    }
    let Some(e) = g.eng.as_ref().map(EngineBox::as_ptr) else {
        return Answer::NotReady;
    };
    let allow_write = auth.write && g.ctx_allow_learning;
    // SAFETY: `e` is the live `g.eng` under `SHARED`.
    unsafe {
        let _ = core_ffi::shanjie_engine_set_learning_read(e, u32::from(auth.read));
        let _ = core_ffi::shanjie_engine_set_learning(e, u32::from(allow_write));
    }
    let mut o_ptr: *mut ShanjieOutput = ptr::null_mut();
    // SAFETY: `e` is the live `g.eng` under `SHARED`; `o_ptr` is a valid out pointer.
    let rc = unsafe { core_ffi::shanjie_engine_page(e, i32::from(delta), &mut o_ptr) };
    // SAFETY: output of the call above, copied and freed once.
    let out = unsafe { copy_out(o_ptr) };
    sync_learning_flags_if_changed(&mut g);
    match rc {
        0 => {
            if let Some(o) = &out {
                if o.handled {
                    g.composing = !o.preedit.is_empty() || o.candidate_selected >= 0;
                    g.window = o.candidate_selected >= 0;
                    g.snap = None;
                }
            }
            let pending = rr().pending(me);
            // SAFETY: `e` is still the live `g.eng` under `SHARED`.
            let pred_pending = (unsafe { pred_pending_raw(e) }) || pred::pending(me);
            let cfg_gen = g.config_gen;
            drop(g);
            Answer::Out(wire(cfg_gen, false, out, pending, pred_pending))
        }
        2 => {
            // Closed window or invalid input: state unchanged, never reset engine or clear RR/PRED.
            let pending = rr().pending(me);
            // SAFETY: `e` is still the live `g.eng` under `SHARED`.
            let pred_pending = (unsafe { pred_pending_raw(e) }) || pred::pending(me);
            let cfg_gen = g.config_gen;
            drop(g);
            Answer::Out(wire(cfg_gen, false, None, pending, pred_pending))
        }
        _ => {
            // Core returned 4 (or unexpected error) and reset itself in discard mode; clear left context and learning write defensively (F4).
            // SAFETY: `e` is live under `SHARED`.
            unsafe {
                let _ = core_ffi::shanjie_engine_set_left_context(e, ptr::null());
            }
            own(&mut g, None);
            let old_eng = promote_pending(&mut g);
            let cfg_gen = g.config_gen;
            drop(g);
            drop(old_eng);
            Answer::Out(wire(cfg_gen, false, None, false, false))
        }
    }
}

/// Handles `T_SET_ASCII { ctx, on }` for `me` with verified learning authority (WIN-W3 §1.2, WIN-W4 §1.2, WIN-W5 F4):
/// - Non-owner (`g.owner != Some(me)`): leaves current owner and engine untouched and returns
///   `Out { ran: true, core_error: true, took_over: true, handled: false, .. }`.
/// - Owner (`g.owner == Some(me)`): enforces `set_learning_read(auth.read)` and
///   `set_learning(auth.write && g.ctx_allow_learning)` immediately before the core call under `SHARED`;
///   when `effective_on && !(layout == 0 && !abbreviation)`, runs `shanjie_engine_reset(e, 2, ...)`
///   to discard unfinished syllables and commit completed ones (empty `preedit`); otherwise runs
///   `shanjie_engine_set_ascii(e, effective_on, ...)`.
/// - Drains BOTH `shanjie_engine_rerank_take` and `shanjie_engine_pred_take`.
/// - Core error (`rc != 0`): clears left context (`set_left_context(NULL)`), calls `own(&mut g, None)`,
///   promotes any parked engine outside `SHARED`, and returns `core_error: true`.
/// - Composition end (`!g.composing`): resets `ascii = 0`, clears `ctx_allow_learning`, `set_learning(0)`,
///   `set_left_context(NULL)`, discards `PRED`, and promotes any parked engine outside `SHARED`.
pub fn set_ascii_with_auth(me: Owner, on: bool, auth: LearnAuth) -> Answer {
    let mut g = match SHARED.try_lock() {
        Ok(g) => g,
        Err(TryLockError::WouldBlock) => return Answer::Busy,
        Err(TryLockError::Poisoned(_)) => exit(EXIT_POISONED),
    };
    let Some(e) = g.eng.as_ref().map(EngineBox::as_ptr) else {
        return Answer::NotReady;
    };
    let cfg_gen = g.config_gen;
    if g.owner != Some(me) {
        return Answer::Out(wire(cfg_gen, true, None, false, false));
    }
    g.snap = None;
    drop(rr().discard());
    RR_CHANGED.notify_all();
    pred::discard();
    let allow_write = auth.write && g.ctx_allow_learning;
    // SAFETY: `e` is the live `g.eng` under `SHARED`.
    unsafe {
        let _ = core_ffi::shanjie_engine_set_learning_read(e, u32::from(auth.read));
        let _ = core_ffi::shanjie_engine_set_learning(e, u32::from(allow_write));
    }
    // Taskbar left-click `OnClick` toggles Chinese/English freely via `T_SET_ASCII` (WIN-W12 §1.1).
    let effective_on = on;
    let ascii_on = g.client_config.layout == 0 && !g.client_config.abbreviation;
    let mut o: *mut ShanjieOutput = ptr::null_mut();
    // SAFETY: `e` is the live `g.eng` under `SHARED`; `o` is freed by `copy_out`.
    let rc = unsafe {
        if effective_on && !ascii_on {
            core_ffi::shanjie_engine_reset(e, 2, &mut o)
        } else {
            core_ffi::shanjie_engine_set_ascii(e, u32::from(effective_on), &mut o)
        }
    };
    // SAFETY: output of the call above.
    let out = unsafe { copy_out(o) }.filter(|_| rc == 0);
    sync_learning_flags_if_changed(&mut g);
    let mut j: *mut ShanjieRerankJob = ptr::null_mut();
    // SAFETY: `e` is still the live `g.eng` under `SHARED`.
    let j_rc = unsafe { core_ffi::shanjie_engine_rerank_take(e, &mut j) };
    if !j.is_null() {
        #[cfg(test)]
        probe::TAKES.fetch_add(1, Ordering::SeqCst);
        drop(Job(j));
    }
    let mut pj: *mut ShanjiePredJob = ptr::null_mut();
    // SAFETY: `e` is still the live `g.eng` under `SHARED`.
    let pj_rc = unsafe { core_ffi::shanjie_engine_pred_take(e, &mut pj) };
    if !pj.is_null() {
        #[cfg(test)]
        probe::PRED_TAKES.fetch_add(1, Ordering::SeqCst);
        drop(PredJob(pj));
    }
    if rc != 0 || out.is_none() || j_rc != 0 || pj_rc != 0 {
        // SAFETY: `e` is live under `SHARED`; clear left context BEFORE `own(None)` (W5 F4).
        unsafe {
            let _ = core_ffi::shanjie_engine_set_left_context(e, ptr::null());
        }
        own(&mut g, None);
        let old_b = promote_pending(&mut g);
        let cfg_gen = g.config_gen;
        drop(g);
        drop(old_b);
        return Answer::Out(wire(cfg_gen, false, None, false, false));
    }
    let mut old_b: Option<EngineBox> = None;
    if let Some(ref co) = out {
        g.composing = !co.preedit.is_empty() || co.candidate_selected >= 0;
        g.window = co.candidate_selected >= 0;
        if !g.composing {
            g.ctx_allow_learning = false;
            // SAFETY: composition ended cleanly; ensure `self.ascii`, learning write, and left context do not linger (W3/W4/W5 F4).
            unsafe {
                reset_ascii_raw(e);
                let _ = core_ffi::shanjie_engine_set_learning(e, 0);
                let _ = core_ffi::shanjie_engine_set_left_context(e, ptr::null());
            }
            pred::discard();
            if g.pending_eng.is_some() {
                own(&mut g, None);
                old_b = promote_pending(&mut g);
            }
        }
    }
    let pred_pending = if old_b.is_none() {
        // SAFETY: `e` is still the live `g.eng` under `SHARED`.
        (unsafe { pred_pending_raw(e) }) || pred::pending(me)
    } else {
        false
    };
    let cfg_gen = g.config_gen;
    drop(g);
    drop(old_b);
    Answer::Out(wire(cfg_gen, false, out, false, pred_pending))
}

/// Test convenience wrapper for pre-W4 `set_ascii` tests (fail-closed learning write = false, read = true).
#[cfg(test)]
pub fn set_ascii(me: Owner, on: bool) -> Answer {
    set_ascii_with_auth(me, on, LearnAuth { write: false, read: true })
}

fn not_yours(config_gen: u64) -> Polled {
    Polled { config_gen, pending: false, pred_pending: false, what: PollResult::Idle }
}

/// `Poll { ctx, snap }` of `me`. Never waits for `SHARED`.
/// Checks `RR` first, then `PRED`; returns `Running` if EITHER `RR` or `PRED` is pending/in-flight.
pub fn poll(me: Owner, acked: u64) -> Polled {
    if OWNER_CONN.load(Ordering::SeqCst) != me.conn || OWNER_CTX.load(Ordering::SeqCst) != me.ctx {
        return not_yours(CONFIG_GEN.load(Ordering::Acquire));
    }
    let mut g = match SHARED.try_lock() {
        Ok(g) => g,
        Err(TryLockError::WouldBlock) => {
            return Polled { config_gen: CONFIG_GEN.load(Ordering::Acquire), pending: true, pred_pending: false, what: PollResult::Running };
        }
        Err(TryLockError::Poisoned(_)) => exit(EXIT_POISONED),
    };
    let mut cfg_gen = g.config_gen;
    let Some(e) = g.eng.as_ref().map(EngineBox::as_ptr) else { return not_yours(cfg_gen) };
    if g.owner != Some(me) {
        return not_yours(cfg_gen);
    }
    match &g.snap {
        Some(s) if s.owner == me && s.id != acked => {
            let pending = s.from_rerank || rr().pending(me);
            let pred_pending = unsafe { pred_pending_raw(e) } || pred::pending(me);
            return Polled { config_gen: cfg_gen, pending, pred_pending, what: PollResult::Snapshot { snap: s.id, out: s.out.clone() } };
        }
        Some(_) => g.snap = None,
        None => {}
    }
    let mut old_eng: Option<EngineBox> = None;
    // 1. Check RR first.
    if let Some(job) = rr().take_done(me) {
        // SAFETY: `e` is the live `g.eng` under `SHARED`.
        let (applied, displaced) = unsafe { apply(&mut g, e, job) };
        old_eng = displaced;
        cfg_gen = g.config_gen;
        if let Some(o) = applied {
            g.composing = !o.preedit.is_empty() || o.candidate_selected >= 0;
            g.window = o.candidate_selected >= 0;
            let ended = o.preedit.is_empty() && o.candidate_selected < 0;
            // SAFETY: `e` is still live under `SHARED`; immediately take any newly planned PredJob.
            let (pred_ok, displaced2) = unsafe { take_pred_only(&mut g, e, me, ended) };
            if !pred_ok {
                cfg_gen = g.config_gen;
                drop(g);
                drop(old_eng);
                drop(displaced2);
                return not_yours(cfg_gen);
            }
            let pred_pending = unsafe { pred_pending_raw(e) } || pred::pending(me);
            g.snaps += 1;
            let (id, out) = (g.snaps, wire(cfg_gen, false, Some(o), true, pred_pending));
            g.snap = Some(Snapshot { owner: me, id, from_rerank: true, out: out.clone() });
            drop(g);
            drop(old_eng);
            drop(displaced2);
            return Polled { config_gen: cfg_gen, pending: true, pred_pending, what: PollResult::Snapshot { snap: id, out } };
        }
        if g.owner != Some(me) {
            drop(g);
            drop(old_eng);
            return not_yours(cfg_gen);
        }
    }
    // 2. Check PRED second (if RR had nothing applied).
    if let Some(pjob) = pred::take_done(me) {
        // SAFETY: `e` is the live `g.eng` under `SHARED`.
        let (applied, displaced) = unsafe { apply_pred(&mut g, e, pjob) };
        if displaced.is_some() {
            old_eng = displaced;
        }
        cfg_gen = g.config_gen;
        if let Some(o) = applied {
            g.composing = !o.preedit.is_empty() || o.candidate_selected >= 0;
            g.window = o.candidate_selected >= 0;
            let pending = rr().pending(me);
            let pred_pending = unsafe { pred_pending_raw(e) } || pred::pending(me);
            g.snaps += 1;
            let (id, out) = (g.snaps, wire(cfg_gen, false, Some(o), pending, pred_pending));
            g.snap = Some(Snapshot { owner: me, id, from_rerank: false, out: out.clone() });
            drop(g);
            drop(old_eng);
            return Polled { config_gen: cfg_gen, pending, pred_pending, what: PollResult::Snapshot { snap: id, out } };
        }
        if g.owner != Some(me) {
            drop(g);
            drop(old_eng);
            return not_yours(cfg_gen);
        }
    }
    // 3. Running if EITHER RR or PRED is pending/in-flight (or core pred_pending != 0).
    let rr_pending = rr().pending(me);
    let pred_owed = unsafe { pred_pending_raw(e) };
    let pred_pending = pred_owed || pred::pending(me);
    let res = if rr_pending || pred_pending {
        Polled { config_gen: cfg_gen, pending: rr_pending, pred_pending, what: PollResult::Running }
    } else {
        not_yours(cfg_gen)
    };
    drop(g);
    drop(old_eng);
    res
}

/// `Release { ctx }`: discards the owner's state, resets learning write off (F4), and promotes any parked rebuilt engine.
pub fn release(me: Owner) {
    let old = {
        let mut g = lock_wait();
        g.snap = None;
        if g.owner == Some(me) {
            if let Some(e) = g.eng.as_ref().map(EngineBox::as_ptr) {
                // SAFETY: live engine, lock held.
                unsafe {
                    let _ = core_ffi::shanjie_engine_set_learning(e, 0);
                    reset(e);
                }
            }
            own(&mut g, None);
            promote_pending(&mut g)
        } else {
            None
        }
    };
    // Dropped strictly OUTSIDE `SHARED`.
    drop(old);
}

/// `Reset` or connection close: discards this connection's state, resets learning write off (F4), and promotes any parked rebuilt engine.
pub fn drop_connection(conn: u64) {
    let old = {
        let mut g = lock_wait();
        if g.owner.is_some_and(|o| o.conn == conn) {
            g.snap = None;
            if let Some(e) = g.eng.as_ref().map(EngineBox::as_ptr) {
                // SAFETY: live engine, lock held.
                unsafe {
                    let _ = core_ffi::shanjie_engine_set_learning(e, 0);
                    reset(e);
                }
            }
            own(&mut g, None);
            promote_pending(&mut g)
        } else {
            None
        }
    };
    // Dropped strictly OUTSIDE `SHARED`.
    drop(old);
}

/// Test probes (docs/spec/windows-tip.md §5.11, WIN-W1 §3.1).
#[cfg(test)]
pub mod probe {
    use super::*;

    pub static TAKES: AtomicU64 = AtomicU64::new(0);
    pub static RERANK_TAKE_CALLS: AtomicU64 = AtomicU64::new(0);
    pub static FREES: AtomicU64 = AtomicU64::new(0);
    pub static RUNNING: AtomicU64 = AtomicU64::new(0);
    pub static RUNNING_MAX: AtomicU64 = AtomicU64::new(0);
    pub static RUNS: AtomicU64 = AtomicU64::new(0);
    pub static ENTER_WAITS: AtomicU64 = AtomicU64::new(0);
    pub static ENGINE_FREES: AtomicU64 = AtomicU64::new(0);
    pub static RERANK_THREAD_STARTS: AtomicU64 = AtomicU64::new(0);
    pub static PRED_TAKES: AtomicU64 = AtomicU64::new(0);
    pub static PRED_TAKE_CALLS: AtomicU64 = AtomicU64::new(0);
    pub static PRED_FREES: AtomicU64 = AtomicU64::new(0);
    pub static PRED_RUNNING: AtomicU64 = AtomicU64::new(0);
    pub static PRED_RUNS: AtomicU64 = AtomicU64::new(0);
    pub static PRED_THREAD_STARTS: AtomicU64 = AtomicU64::new(0);
    pub static GATE: Mutex<()> = Mutex::new(());
    pub static PRED_GATE: Mutex<()> = Mutex::new(());

    pub struct Running;
    impl Running {
        pub fn enter() -> Running {
            let n = RUNNING.fetch_add(1, Ordering::SeqCst) + 1;
            RUNNING_MAX.fetch_max(n, Ordering::SeqCst);
            drop(GATE.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
            Running
        }
    }
    impl Drop for Running {
        fn drop(&mut self) {
            RUNNING.fetch_sub(1, Ordering::SeqCst);
            RUNS.fetch_add(1, Ordering::SeqCst);
        }
    }

    pub struct PredRunning;
    impl PredRunning {
        pub fn enter() -> PredRunning {
            PRED_RUNNING.fetch_add(1, Ordering::SeqCst);
            drop(PRED_GATE.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
            PredRunning
        }
    }
    impl Drop for PredRunning {
        fn drop(&mut self) {
            PRED_RUNNING.fetch_sub(1, Ordering::SeqCst);
            PRED_RUNS.fetch_add(1, Ordering::SeqCst);
        }
    }

    pub fn hold() -> MutexGuard<'static, Shared> {
        lock_wait()
    }
    pub fn has_done(me: Owner) -> bool {
        rr().has_done(me)
    }
    pub fn in_flight(me: Owner) -> bool {
        rr().in_flight(me)
    }
    pub fn queued() -> bool {
        rr().has_queued()
    }
    pub fn idle() -> bool {
        rr().is_idle()
    }
    pub fn pred_has_done(me: Owner) -> bool {
        pred::has_done(me)
    }
    pub fn pred_queued() -> bool {
        pred::has_queued()
    }
    pub fn pred_idle() -> bool {
        pred::is_idle()
    }
    pub fn owner() -> Option<Owner> {
        lock_wait().owner
    }
    pub fn eng_gen() -> u64 {
        lock_wait().eng_gen
    }
    pub fn has_pending_eng() -> bool {
        lock_wait().pending_eng.is_some()
    }
    pub fn current_profile() -> u32 {
        lock_wait().profile
    }
    pub fn rerank_levels_mask() -> u8 {
        lock_wait().rerank_levels_mask
    }
    #[allow(dead_code)]
    pub fn set_test_rerank_levels_mask(mask: u8) {
        let mut g = lock_wait();
        g.rerank_levels_mask = mask & 0x07;
        g.client_config.rerank_levels_mask = g.rerank_levels_mask;
        sync_config_cache(&g);
    }
    pub fn learning_unavailable() -> bool {
        lock_wait().learning_unavailable
    }
    #[allow(dead_code)]
    pub fn learning_status_flags() -> u8 {
        compute_learning_status_flags(&lock_wait())
    }
    pub fn ctx_allow_learning() -> bool {
        lock_wait().ctx_allow_learning
    }
    /// Directly flips `shanjie_engine_set_learning` on the live engine under `SHARED` (for F4 `catch_up()` race regression tests).
    pub fn force_set_learning(enabled: bool) {
        let g = lock_wait();
        if let Some(eng) = g.eng.as_ref() {
            // SAFETY: live engine under `SHARED`.
            unsafe {
                let _ = core_ffi::shanjie_engine_set_learning(eng.as_ptr(), u32::from(enabled));
            }
        }
    }
    pub fn set_test_layout_abbr(layout: u8, abbreviation: bool) {
        let mut g = lock_wait();
        g.client_config.layout = layout;
        g.client_config.abbreviation = abbreviation;
        sync_config_cache(&g);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{check, chr, kind, parse_keys, repo_root, Need, DOWN, ENTER, ESC};

    const EXPECTED_ROWS: &[(char, &[&str])] = &[
        ('，', &["〈", "《", "︿", "︽"]),
        ('。', &["．", "〉", "》", "﹀", "︾", "……", "⋯⋯"]),
        ('：', &["；"]),
        ('「', &["『", "《", "〔", "｛", "〈", "【", "〖"]),
        ('」', &["』", "》", "〕", "｝", "〉", "】", "〗"]),
        ('、', &["＼", "／", "——"]),
        ('『', &["「", "《", "〔", "｛", "〈", "【", "〖"]),
        ('』', &["」", "》", "〕", "｝", "〉", "】", "〗"]),
        ('‘', &["’"]),
        ('“', &["”"]),
        ('～', &["——"]),
    ];

    fn send_key(e: *mut ShanjieEngine, k: Key) -> CoreOut {
        let mut o: *mut ShanjieOutput = ptr::null_mut();
        // SAFETY: live engine owned by this test; `o` is valid out pointer and freed by `copy_out`.
        let rc = unsafe { core_ffi::shanjie_engine_key(e, ShanjieKey { kind: k.kind, ch: k.ch, modifiers: k.modifiers }, &mut o) };
        // SAFETY: output returned by the core call above.
        let out = unsafe { copy_out(o) };
        check(rc == 0, "core accepts key");
        out.need("non-NULL output")
    }

    fn open_candidates(e: *mut ShanjieEngine, seq: &str) -> Vec<String> {
        // SAFETY: live engine owned by this test.
        check(unsafe { reset(e) }, "reset engine");
        for k in parse_keys(seq) {
            let _ = send_key(e, k);
        }
        let o = send_key(e, kind(DOWN));
        check(o.candidate_selected == 0 && !o.candidates.is_empty(), "down opens punctuation candidates");
        o.candidates
    }

    fn pick_and_commit(e: *mut ShanjieEngine, seq: &str, target: &str) -> String {
        let cands = open_candidates(e, seq);
        let pos = cands.iter().position(|c| c == target).need("target alternative present in candidates");
        let digit = char::from_digit((pos + 1) as u32, 10).need("candidate within single-digit page");
        let picked = send_key(e, chr(digit));
        check(picked.candidate_selected == -1 && picked.preedit == target, "digit pick updates preedit");
        let committed = send_key(e, kind(ENTER));
        check(committed.preedit.is_empty(), "enter clears preedit");
        committed.commit
    }

    #[test]
    fn windows_punct_table_matches_spec_and_validates() {
        check(WINDOWS_PUNCT_TABLE.len() <= 64 * 1024, "table fits 64 KiB limit");
        let rows = validate_punct_table(WINDOWS_PUNCT_TABLE).need("WINDOWS_PUNCT_TABLE validates");
        check(rows.len() == EXPECTED_ROWS.len(), "table has 11 rows");
        for ((got_mark, got_alts), (want_mark, want_alts)) in rows.iter().zip(EXPECTED_ROWS.iter()) {
            check(got_mark == want_mark, "row mark matches spec");
            check(got_alts.as_slice() == *want_alts, "row alternatives match spec");
        }
        check(EXPECTED_ROWS[1].1.contains(&"\u{2026}\u{2026}"), "period includes …… (U+2026 U+2026)");
        check(EXPECTED_ROWS[1].1.contains(&"\u{22EF}\u{22EF}"), "period includes ⋯⋯ (U+22EF U+22EF)");
        check(EXPECTED_ROWS[5].1.contains(&"\u{2014}\u{2014}"), "enumeration comma includes —— (U+2014 U+2014)");
        check(EXPECTED_ROWS[10].1.contains(&"\u{2014}\u{2014}"), "tilde includes —— (U+2014 U+2014)");

        check(validate_punct_table("").is_err(), "empty table rejected");
        check(validate_punct_table("ab\tcd\n").is_err(), "multi-char key rejected");
        check(validate_punct_table("，\n").is_err(), "row with no alternatives rejected");
        check(validate_punct_table("，\t\n").is_err(), "empty alternative rejected");
    }

    #[test]
    fn windows_punct_table_applies_to_core_and_serves_candidates() {
        struct RawEngine(*mut shanjie_core::ffi::ShanjieEngine);
        impl Drop for RawEngine {
            fn drop(&mut self) {
                // SAFETY: `self.0` was created by `shanjie_engine_new` and is uniquely owned here.
                unsafe { core_ffi::shanjie_engine_free(self.0) };
            }
        }

        let lexicon = CString::new(repo_root().join("data").join("lexicon").to_str().need("utf8 path")).need("cstring");
        let mut raw: *mut ShanjieEngine = ptr::null_mut();
        // SAFETY: `lexicon` is a valid NUL-terminated path to `data/lexicon`; `raw` is wrapped immediately in `RawEngine`.
        let rc = unsafe { core_ffi::shanjie_engine_new(lexicon.as_ptr(), 0, &mut raw) };
        check(rc == 0 && !raw.is_null(), "lexicon-only engine initializes");
        let eng = RawEngine(raw);
        let e = eng.0;

        // SAFETY: single-threaded exclusive access to `e` in this test.
        let applied = unsafe {
            apply_windows_punctuation_raw(e)
                && snap(|o| core_ffi::shanjie_engine_set_candidate_vertical(e, 1, o))
                && snap(|o| core_ffi::shanjie_engine_set_key_scheme(e, 0, o))
        };
        check(applied, "shanjie_engine_set_punctuation and scheme 0 setup succeed");

        // Scheme 0 (Mac): `S+.` produces `。` with `……` and `⋯⋯`; picking `……` commits exact `……`.
        let period_cands = open_candidates(e, "S+.");
        check(period_cands == ["。", "．", "〉", "》", "﹀", "︾", "\u{2026}\u{2026}", "\u{22EF}\u{22EF}"], "scheme 0 period candidates");
        check(pick_and_commit(e, "S+.", "\u{2026}\u{2026}") == "\u{2026}\u{2026}", "scheme 0 picking …… commits exact ……");

        // Scheme 0: `\` and `C+\` produce `、`, `S+`` produces `～`; all offer `——` and commit exact `——`.
        for (seq, head) in [("\\", "、"), ("C+\\", "、"), ("S+`", "～")] {
            let cands = open_candidates(e, seq);
            check(cands.first().map(String::as_str) == Some(head), "head matches typed mark");
            check(cands.contains(&"\u{2014}\u{2014}".to_string()), "candidates include ——");
            check(pick_and_commit(e, seq, "\u{2014}\u{2014}") == "\u{2014}\u{2014}", "picking —— commits exact ——");
        }

        // Scheme 0: all existing DEFAULT_PUNCT marks keep their original alternatives intact.
        for (seq, want) in [
            ("S+,", &["，", "〈", "《", "︿", "︽"][..]),
            ("S+;", &["：", "；"][..]),
            ("[", &["「", "『", "《", "〔", "｛", "〈", "【", "〖"][..]),
            ("]", &["」", "』", "》", "〕", "｝", "〉", "】", "〗"][..]),
            ("S+[", &["『", "「", "《", "〔", "｛", "〈", "【", "〖"][..]),
            ("S+]", &["』", "」", "》", "〕", "｝", "〉", "】", "〗"][..]),
            ("'", &["‘", "’"][..]),
            ("S+'", &["“", "”"][..]),
        ] {
            let cands = open_candidates(e, seq);
            check(cands.iter().map(String::as_str).collect::<Vec<_>>() == want, "existing DEFAULT_PUNCT alternatives preserved");
            let _ = send_key(e, kind(ESC));
        }

        // Scheme 1 (Windows MS default): no punctuation candidate table (`Rule 1m` Ctrl+<symbol> lists only typed mark;
        // `Ctrl+\` passes through; `Rule 2m` symbols pass through in S0 and list only half-width ASCII in S2).
        // SAFETY: exclusive access to `e`.
        check(unsafe { snap(|o| core_ffi::shanjie_engine_set_key_scheme(e, 1, o)) }, "switch to scheme 1");
        for (seq, want) in [("C+,", "，"), ("C+.", "。"), ("C+;", "；"), ("C+'", "、"), ("C+[", "【"), ("C+]", "】")] {
            let cands = open_candidates(e, seq);
            check(cands == [want], "scheme 1 punct Down lists only typed mark");
            let seven = send_key(e, chr('7'));
            check(seven.handled && seven.candidate_selected == 0 && seven.preedit == want, "scheme 1 digit 7 does not pick ……");
            let chosen = send_key(e, kind(ENTER));
            check(chosen.candidate_selected == -1 && chosen.preedit == want, "Enter closes window with typed mark");
            let committed = send_key(e, kind(ENTER));
            check(committed.preedit.is_empty() && committed.commit == want, "second Enter commits typed mark");
        }
        // SAFETY: live engine owned by this test.
        check(unsafe { reset(e) }, "reset engine");
        let cbs = send_key(e, parse_keys("C+\\")[0]);
        check(!cbs.handled && cbs.commit.is_empty(), "scheme 1 Ctrl+\\ passes through");
        for (seq, want) in [("\\", "\\"), ("S+`", "~")] {
            // SAFETY: live engine owned by this test.
            check(unsafe { reset(e) }, "reset engine");
            let s0_out = send_key(e, parse_keys(seq)[0]);
            check(!s0_out.handled && s0_out.commit.is_empty(), "scheme 1 symbol passes through in S0");
            let cands = open_candidates(e, &format!("s u 3 {seq}"));
            check(cands == [want], "scheme 1 half-width Down lists only typed ASCII");
            let _ = send_key(e, kind(ESC));
        }
    }
}
