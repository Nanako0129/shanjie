//! Host-side profile resolution, per-boot keyed `app_id` hashing, and left-context token policy
//! (WIN-W5 §1.1, §1.3, §1.4, F1, F2, F7, F8, F10).
//!
//! Pure Rust, compiled on every platform so unit tests run across all CI targets.
//! Plaintext `app_id` strings are hashed once at `Hello` and discarded immediately (F8);
//! no struct here derives `Debug` (R2).

use shanjie_win_proto::settings::{sanitize_app_profile_name, APP_PROFILES_MAX};
use std::collections::hash_map::RandomState;
use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, Hasher};
use std::sync::OnceLock;

/// `SECURITY_MANDATORY_MEDIUM_RID`.
pub const MEDIUM_RID: u32 = 0x2000;

/// Core profile enum values (`shanjie.h`: 0 chat, 1 formal).
pub const PROFILE_CHAT: u32 = 0;
pub const PROFILE_FORMAL: u32 = 1;

/// Built-in Windows chat application executable basenames (lowercase ASCII, contract §1.4).
pub const BUILTIN_CHAT_APPS: [&str; 14] = [
    "discord.exe",
    "line.exe",
    "slack.exe",
    "telegram.exe",
    "whatsapp.exe",
    "whatsapp.root.exe",
    "wechat.exe",
    "weixin.exe",
    "messenger.exe",
    "signal.exe",
    "element.exe",
    "teams.exe",
    "ms-teams.exe",
    "qq.exe",
];

/// Per-boot OS-CSPRNG keyed SipHash state (`BOOT_KEY` equivalent, never logged or persisted).
fn boot_hasher() -> &'static RandomState {
    static STATE: OnceLock<RandomState> = OnceLock::new();
    STATE.get_or_init(RandomState::new)
}

/// Hashes a validated lowercase ASCII executable basename with the process's per-boot random key.
pub fn hash_app_name(clean_lower: &str) -> u64 {
    let mut h = boot_hasher().build_hasher();
    h.write(clean_lower.as_bytes());
    h.finish()
}

/// Returns `true` if `clean_lower` is in the built-in Windows chat app list.
pub fn is_builtin_chat_app(clean_lower: &str) -> bool {
    BUILTIN_CHAT_APPS.contains(&clean_lower)
}

/// Host token gate for `left_context` (contract §1.1, §1.3, F1, F2):
/// permits ONLY non-elevated, Medium-integrity, non-AppContainer, non-restricted clients.
pub fn token_allows_left_context(elevated: bool, integrity: u32, is_app_container: bool, restricted: bool) -> bool {
    !elevated && integrity == MEDIUM_RID && !is_app_container && !restricted
}

/// Hashed per-connection application identity (plaintext `app_id` is discarded at `Hello`, F8).
/// Intentionally does NOT derive `Debug` (R2).
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct AppIdentity {
    pub is_builtin_chat: bool,
    pub app_id_hash: Option<u64>,
}

impl AppIdentity {
    /// Parses `Hello.app_id` UTF-16 into a hashed `AppIdentity` and immediately drops the plaintext string (F8).
    pub fn from_hello_app_id(raw_utf16: &[u16]) -> Self {
        let Some(decoded) = String::from_utf16(raw_utf16).ok() else {
            return Self::default();
        };
        Self::from_name(&decoded)
    }

    /// Parses a raw app basename string into a hashed `AppIdentity` (drops plaintext on return).
    pub fn from_name(raw: &str) -> Self {
        let Some(clean) = sanitize_app_profile_name(raw) else {
            return Self::default();
        };
        let is_builtin_chat = is_builtin_chat_app(&clean);
        let app_id_hash = Some(hash_app_name(&clean));
        Self { is_builtin_chat, app_id_hash }
    }
}

/// Per-connection security & profile policy evaluated on every `engine::key_with_context` call.
/// Intentionally does NOT derive `Debug` (R2).
#[derive(Clone, Copy)]
pub struct ClientPolicy {
    pub allow_left_context: bool,
    pub is_app_container: bool,
    pub identity: AppIdentity,
}

impl ClientPolicy {
    /// Test helper representing a standard Medium desktop chat client (`discord.exe`) with left context permitted.
    #[cfg(test)]
    pub fn chat_desktop() -> Self {
        Self {
            allow_left_context: true,
            is_app_container: false,
            identity: AppIdentity::from_name("discord.exe"),
        }
    }

    /// Test helper representing a standard Medium desktop non-chat client (e.g. `notepad.exe`) with left context permitted.
    #[cfg(test)]
    pub fn desktop_app(exe: &str) -> Self {
        Self {
            allow_left_context: true,
            is_app_container: false,
            identity: AppIdentity::from_name(exe),
        }
    }
}

/// Hashes validated `AppProfiles` entries (capped at `APP_PROFILES_MAX` = 256) with the per-boot key.
pub fn build_hashed_profiles(app_profiles: &BTreeMap<String, u8>) -> HashMap<u64, u8> {
    let mut out = HashMap::with_capacity(app_profiles.len().min(APP_PROFILES_MAX));
    for (name, &val) in app_profiles {
        if val > 1 {
            continue;
        }
        let Some(clean) = sanitize_app_profile_name(name) else {
            continue;
        };
        let hash = hash_app_name(&clean);
        if !out.contains_key(&hash) && out.len() >= APP_PROFILES_MAX {
            break;
        }
        out.insert(hash, val);
    }
    out
}

/// Resolves the core profile (`0` chat / `1` formal) for a connection against live settings (contract §1.3, F7, F10):
/// - `profile_mode == 1` -> chat (`0`)
/// - `profile_mode == 2` -> formal (`1`)
/// - `profile_mode == 0` (auto):
///   - Unknown/empty `app_id` -> formal (`1`)
///   - Non-AppContainer client matching `hashed_overrides` -> override (`0` or `1`)
///   - AppContainer client NEVER consults `hashed_overrides` (F10: prevents probing user's `AppProfiles`)
///   - Built-in chat app -> chat (`0`), otherwise formal (`1`).
#[cfg(test)]
pub fn resolve_profile(profile_mode: u8, hashed_overrides: &HashMap<u64, u8>, policy: ClientPolicy) -> u32 {
    resolve_profile_opt(profile_mode, Some(hashed_overrides), policy)
}

/// Same as `resolve_profile` without allocating an empty map when no overrides are loaded yet.
pub fn resolve_profile_opt(profile_mode: u8, hashed_overrides: Option<&HashMap<u64, u8>>, policy: ClientPolicy) -> u32 {
    match profile_mode {
        1 => PROFILE_CHAT,
        2 => PROFILE_FORMAL,
        _ => {
            let Some(hash) = policy.identity.app_id_hash else {
                return PROFILE_FORMAL;
            };
            if !policy.is_app_container {
                if let Some(ov) = hashed_overrides.and_then(|m| m.get(&hash)).copied() {
                    return u32::from(ov.min(1));
                }
            }
            if policy.identity.is_builtin_chat {
                PROFILE_CHAT
            } else {
                PROFILE_FORMAL
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_fourteen_builtin_chat_apps_resolve_to_chat_in_auto_mode() {
        assert_eq!(BUILTIN_CHAT_APPS.len(), 14);
        let empty = HashMap::new();
        for app in BUILTIN_CHAT_APPS {
            let p = ClientPolicy::desktop_app(app);
            assert!(p.identity.is_builtin_chat, "{app} must be recognized as builtin chat");
            assert_eq!(resolve_profile(0, &empty, p), PROFILE_CHAT, "{app} in auto mode -> chat");
        }
        // Non-chat and unknown default to formal in auto mode.
        assert_eq!(resolve_profile(0, &empty, ClientPolicy::desktop_app("notepad.exe")), PROFILE_FORMAL);
        let unknown = ClientPolicy { allow_left_context: true, is_app_container: false, identity: AppIdentity::default() };
        assert_eq!(resolve_profile(0, &empty, unknown), PROFILE_FORMAL);
    }

    #[test]
    fn forced_modes_and_per_app_overrides_follow_spec_table() {
        let mut raw = BTreeMap::new();
        raw.insert("notepad.exe".to_owned(), 0u8); // override non-chat -> chat
        raw.insert("discord.exe".to_owned(), 1u8); // override chat -> formal
        let overrides = build_hashed_profiles(&raw);

        let notepad = ClientPolicy::desktop_app("Notepad.EXE");
        let discord = ClientPolicy::desktop_app("DISCORD.exe");
        let code = ClientPolicy::desktop_app("code.exe");

        // Auto mode (0): overrides win for non-AppContainer desktop apps.
        assert_eq!(resolve_profile(0, &overrides, notepad), PROFILE_CHAT);
        assert_eq!(resolve_profile(0, &overrides, discord), PROFILE_FORMAL);
        assert_eq!(resolve_profile(0, &overrides, code), PROFILE_FORMAL);

        // Forced chat (1) and forced formal (2) override everything.
        for p in [notepad, discord, code] {
            assert_eq!(resolve_profile(1, &overrides, p), PROFILE_CHAT);
            assert_eq!(resolve_profile(2, &overrides, p), PROFILE_FORMAL);
        }
    }

    #[test]
    fn app_container_cannot_probe_app_profiles_overrides_f10() {
        let mut raw = BTreeMap::new();
        raw.insert("notepad.exe".to_owned(), 0u8);
        raw.insert("whatsapp.exe".to_owned(), 1u8);
        let overrides = build_hashed_profiles(&raw);

        // AppContainer spoofing `notepad.exe` ignores AppProfiles override -> stays formal.
        let ac_notepad = ClientPolicy {
            allow_left_context: false,
            is_app_container: true,
            identity: AppIdentity::from_name("notepad.exe"),
        };
        assert_eq!(resolve_profile(0, &overrides, ac_notepad), PROFILE_FORMAL);

        // AppContainer spoofing `whatsapp.exe` ignores AppProfiles override -> stays built-in chat.
        let ac_whatsapp = ClientPolicy {
            allow_left_context: false,
            is_app_container: true,
            identity: AppIdentity::from_name("whatsapp.exe"),
        };
        assert_eq!(resolve_profile(0, &overrides, ac_whatsapp), PROFILE_CHAT);

        // Global forced modes still apply to AppContainer clients.
        assert_eq!(resolve_profile(2, &overrides, ac_whatsapp), PROFILE_FORMAL);
        assert_eq!(resolve_profile(1, &overrides, ac_notepad), PROFILE_CHAT);
    }

    #[test]
    fn token_gate_blocks_elevated_high_uiaccess_ac_restricted_low() {
        assert!(token_allows_left_context(false, MEDIUM_RID, false, false));
        assert!(!token_allows_left_context(true, MEDIUM_RID, false, false));
        assert!(!token_allows_left_context(false, 0x2100, false, false));
        assert!(!token_allows_left_context(false, 0x3000, false, false));
        assert!(!token_allows_left_context(false, 0x4000, false, false));
        assert!(!token_allows_left_context(false, 0x1000, false, false));
        assert!(!token_allows_left_context(false, MEDIUM_RID, true, false));
        assert!(!token_allows_left_context(false, MEDIUM_RID, false, true));
    }

    #[test]
    fn hello_app_id_rejects_unpaired_surrogates_and_paths() {
        let mut bad = "notepad.exe".encode_utf16().collect::<Vec<u16>>();
        bad.push(0xD800);
        assert!(AppIdentity::from_hello_app_id(&bad) == AppIdentity::default());
        assert!(AppIdentity::from_name(r"C:\Windows\notepad.exe") == AppIdentity::default());
        assert!(AppIdentity::from_name("..") == AppIdentity::default());
    }
}
