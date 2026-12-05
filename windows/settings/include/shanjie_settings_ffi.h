#pragma once
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// Return value of sj_settings_preflight_and_headless() meaning:
// preflight passed, no headless CLI action was requested, single-instance GUI mutex is held,
// proceed to launch the WinUI 3 window.
// Any non-negative return value (0, 2, 3, 4) is the process exit code to return immediately.
#define SJ_SETTINGS_LAUNCH_GUI (-1)

// Runs panic-hook install, token self_check_ok, closed-world CLI parsing, DLL directory hardening,
// and single-instance mutex/activation.
// - Headless modes (--check-update, --open-update, --clear-learning) execute completely here and return 0.
// - Existing GUI instance activation restores foreground window and returns 0.
// - Unknown CLI args -> 4; token self-check fail -> 2; DLL dir setup fail -> 3.
// - GUI mode ready -> returns SJ_SETTINGS_LAUNCH_GUI (-1).
int32_t sj_settings_preflight_and_headless(void);

// Frees any heap-allocated UTF-8 string returned by sj_settings_*_json / out strings. Safe on NULL.
void sj_settings_free_str(char* ptr);

// Static metadata (all UTF-8, NUL-terminated, valid for process lifetime; do NOT free).
int32_t sj_settings_is_release_ids(void);
const char* sj_settings_product_name(void);
const char* sj_settings_window_title(void);
const char* sj_settings_app_version(void);

// Full initial state snapshot as UTF-8 JSON (caller must free with sj_settings_free_str):
// {
//   "settings": {
//     "key_scheme": 0|1, "layout": 0|1, "punct_layout": 0|1,
//     "half_punct": bool, "half_punct_mask": u32, "half_punct_default_mask": u32,
//     "profile_mode": 0|1|2,
//     "app_profiles": [ {"name": "...", "mode": 0|1}, ... ],
//     "prediction": bool, "browser_first_syllable": bool, "abbreviation": bool,
//     "english": bool, "english_reversal_guard": bool, "english_key_order": bool, "english_overwrite": bool,
//     "cjk_spacing": bool,
//     "demote_sensitive": bool, "rerank": bool, "rerank_level": 0|1|2,
//     "pack_acg": bool, "pack_quotes": bool, "pack_it": bool, "pack_meme": bool, "pack_beauty": bool,
//     "fuzzy_flags": u32, "tone3_sandhi": bool,
//     "candidate_vertical": bool,
//     "diag_log": bool
//   },
//   "update": {
//     "auto_check": bool, "notify": bool,
//     "status": "never"|"up_to_date"|"available"|"error",
//     "available_version": [major, minor, patch] | null,
//     "status_text": "..."
//   },
//   "host": {
//     "connected": bool,
//     "learning_status_flags": u32,
//     "memory_status_text": "...",
//     "rerank_levels_mask": u32,
//     "rerank_level_enabled_by_host": bool,
//     "diag_empty": bool
//   },
//   "acg_date": "YYYY-MM-DD" | null,
//   "models": [ {"code": "...", "role": "...", "file": "...", "sha256_short": "..."}, ... ],
//   "running_apps": [ "app.exe", ... ],
//   "half_punct_items": [ {"bit": u8, "label": "...", "group": 0|1|2}, ... ]
// }
char* sj_settings_load_state_json(void);

// Refreshes external live state (host pipe config + diag_empty + update HKCU state + running_apps).
// Returns JSON with keys: "host", "update", "running_apps". Caller frees with sj_settings_free_str.
char* sj_settings_refresh_external_json(void);

// Refreshes only running same-user visible apps: returns JSON array ["a.exe", ...]. Caller frees.
char* sj_settings_enum_running_apps_json(void);

// Immediate HKCU writes (allowlisted VAL_* keys only, anti-symlink reg.rs).
// Returns 1 on success, 0 on failure/rejected key.
int32_t sj_settings_write_dword(const char* val_name_utf8, uint32_t value);

// Writes UpdateAutoCheck (is_notify == 0) or UpdateNotify (is_notify != 0) under HKCU\...\Update.
// Returns 1 on success, 0 on failure.
int32_t sj_settings_write_update_flag(int32_t is_notify, int32_t enabled);

// Validates, checks 256 cap, and writes HKCU\...\AppProfiles\<sanitized_name> = mode (0=chat, 1=formal).
// Returns 1 on success (sets *out_sanitized_utf8 to sanitized name if non-NULL),
// or 0 on error (sets *out_err_utf8 to zh-TW user-facing error message if non-NULL).
// Caller frees non-NULL out strings with sj_settings_free_str.
int32_t sj_settings_upsert_app_profile(
    const char* raw_name_utf8,
    uint32_t mode,
    char** out_sanitized_utf8,
    char** out_err_utf8);

// Deletes an entry from HKCU\...\AppProfiles. Returns 1 on success, 0 on failure.
int32_t sj_settings_delete_app_profile(const char* name_utf8);

// Clears learning memory via pipe (if host running) or offline clear (ONLY if HostNotRunning).
// Returns 1 on success, 0 on failure.
int32_t sj_settings_clear_learning(void);

// Fetches diagnostic snapshot from host pipe for preview modal.
// Returns JSON: {"ok": bool, "empty": bool, "clear_gen": u64, "text": "..."} (CRLF normalized).
// Caller frees with sj_settings_free_str.
char* sj_settings_get_diag_preview_json(void);

// Copies diagnostic text to clipboard ONLY IF pipe recheck confirms clear_gen matches preview_clear_gen,
// attaching all 3 Windows clipboard privacy exclusion formats.
// Returns 1 = Copied, 0 = Aborted (cleared/changed), -1 = Failed.
int32_t sj_settings_copy_diag_checked(intptr_t hwnd, uint64_t preview_clear_gen, const char* text_utf8);

// Blocking network update check (call from a background thread, NOT the UI thread!).
// Returns JSON matching the "update" object shape above. Caller frees with sj_settings_free_str.
char* sj_settings_check_update_now_json(void);

// Opens https://github.com/Nanako0129/BopoMola/releases/tag/v{M}.{m}.{p} in the default browser.
// Returns 1 on success, 0 on failure.
int32_t sj_settings_open_download_page(intptr_t hwnd, uint32_t major, uint32_t minor, uint32_t patch);

// Opens https://bopomola.dev/ in the default browser. Returns 1 on success, 0 on failure.
int32_t sj_settings_open_website(intptr_t hwnd);

#ifdef __cplusplus
}
#endif
