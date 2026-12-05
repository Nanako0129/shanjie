//! Signed update manifest verifier, hardened WinHTTP client, and native `Shell_NotifyIconW` notifier (WIN-W9 §1.2, §1.4–§1.6).
//!
//! Security invariants (W9-01..05, W9-ED-04..05, W9-SP-04):
//! - Manifest (`windows-update.txt`) is pure ASCII <= 16 KiB, LF-only, ending with `ed25519=<88-char canonical Base64>\n`.
//! - Ed25519 signature over all raw bytes before the final `ed25519=` line is verified BEFORE parsing body fields.
//! - Body line 1 MUST be `format=shanjie-windows-update-v1` (domain separation from macOS Sparkle key reuse, W9-ED-05).
//! - Feed URL and Ed25519 public key are compile-time constants (overridable ONLY at compile time when the non-shipping
//!   `update-test` feature is enabled, which also exports `SjMarkUpdateTest` forbidden by `check-msi.ps1`).
//! - NEVER downloads or executes any installer; NEVER stores a URL in HKCU; opens only the hardcoded release-tag URL
//!   template `https://github.com/Nanako0129/BopoMola/releases/tag/v{M}.{m}.{p}` upon explicit user click.
//! - WinHTTP enforces TLS 1.2+1.3 (Win10 22H2 `ERROR_INVALID_PARAMETER` fallback to TLS 1.2 only), SSL revocation,
//!   zero redirects, zero cookies, high autologon level, bounded timeouts, HTTP 200 only, 16 KiB hard body cap, and
//!   ZERO `SECURITY_FLAG_IGNORE_*`.

use crate::ed25519;
use shanjie_win_proto::winres::parse_version;

/// Production signed manifest URL (compile-time constant; never read from HKCU or runtime env).
pub const PROD_FEED_URL: &str = "https://raw.githubusercontent.com/Nanako0129/BopoMola/main/windows-update.txt";
/// Production Ed25519 public key (shared with macOS `SUPublicEDKey`; domain-separated via `format=shanjie-windows-update-v1`).
pub const PROD_PUBKEY_B64: &str = "cM3S7qQf78Hi2yH5gwD+nZm5T/6Vw05tD9ZWET3Rcew=";
/// Hardcoded official release download URL prefix.
pub const DOWNLOAD_URL_PREFIX: &str = "https://github.com/Nanako0129/BopoMola/releases/tag/v";
/// Hard upper bound on `windows-update.txt` response size (bytes).
pub const MAX_MANIFEST_BYTES: usize = 16 * 1024;
/// Required domain-separation first line of `windows-update.txt` (W9-ED-05).
pub const EXPECTED_FORMAT_LINE: &str = "format=shanjie-windows-update-v1";

/// WinHTTP TLS 1.2 and TLS 1.3 protocol flag constants (duplicated for portable unit tests).
pub const PROTO_TLS1_2: u32 = 0x0000_0800; // WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2
pub const PROTO_TLS1_3: u32 = 0x0000_2000; // WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3
pub const WIN32_ERROR_INVALID_PARAMETER: u32 = 87;

/// Active feed URL for this build (`update-test` compile-time override only when that non-shipping feature is enabled).
pub fn feed_url() -> &'static str {
    #[cfg(feature = "update-test")]
    {
        if let Some(u) = option_env!("SHANJIE_TEST_UPDATE_URL") {
            if !u.is_empty() {
                return u;
            }
        }
    }
    PROD_FEED_URL
}

/// Active Ed25519 public key Base64 for this build (`update-test` compile-time override only when enabled).
pub fn pubkey_b64() -> &'static str {
    #[cfg(feature = "update-test")]
    {
        if let Some(k) = option_env!("SHANJIE_TEST_UPDATE_PUBKEY") {
            if !k.is_empty() {
                return k;
            }
        }
    }
    PROD_PUBKEY_B64
}

/// Constructs the official download URL strictly from validated numeric `(major, minor, patch)` (W9-02).
pub fn download_url_for(ver: (u16, u16, u16)) -> String {
    format!("{DOWNLOAD_URL_PREFIX}{}.{}.{}", ver.0, ver.1, ver.2)
}

/// Target CPU architecture for canonical Windows GitHub Release installer assets.
#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WinArch {
    X64,
    Arm64,
}

#[allow(dead_code)]
impl WinArch {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::X64 => "x64",
            Self::Arm64 => "arm64",
        }
    }
}

/// Canonical Windows GitHub Release installer package kind.
#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WinInstallerKind {
    Msi,
    SetupExe,
}

/// Canonical GitHub Release asset filename for a Windows installer (zero spaces; matches `.github/workflows/release.yml`).
#[allow(dead_code)]
pub fn release_asset_name(arch: WinArch, kind: WinInstallerKind, ver: (u16, u16, u16)) -> String {
    let arch_s = arch.as_str();
    match kind {
        WinInstallerKind::Msi => format!("bopomola-{}.{}.{}-{arch_s}.msi", ver.0, ver.1, ver.2),
        WinInstallerKind::SetupExe => format!("bopomola-{}.{}.{}-{arch_s}-setup.exe", ver.0, ver.1, ver.2),
    }
}

/// Canonical `.sha256` sidecar filename for a Windows GitHub Release installer asset.
#[allow(dead_code)]
pub fn release_checksum_asset_name(arch: WinArch, kind: WinInstallerKind, ver: (u16, u16, u16)) -> String {
    format!("{}.sha256", release_asset_name(arch, kind, ver))
}

/// Errors returned when parsing a `shasum -a 256` release `.sha256` sidecar file.
#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sha256FileError {
    InvalidAscii,
    MissingTrailingNewline,
    MultipleLines,
    InvalidFormat,
    InvalidDigest,
    FilenameMismatch,
}

/// Strictly parses a `shasum -a 256` release sidecar (`<64-char lowercase hex>  <expected_filename>\n`).
///
/// Rejects UTF-8 BOM or any non-ASCII byte, CR/CRLF, missing trailing LF, extra lines, single-space
/// or binary-mode separators, uppercase hex, wrong digest length, and filename mismatches.
#[allow(dead_code)]
pub fn parse_sha256_file(raw: &[u8], expected_filename: &str) -> Result<String, Sha256FileError> {
    if expected_filename.is_empty() || !expected_filename.bytes().all(|b| (0x21..=0x7E).contains(&b)) {
        return Err(Sha256FileError::FilenameMismatch);
    }
    if !raw.iter().all(|&b| b == b'\n' || (0x20..=0x7E).contains(&b)) {
        return Err(Sha256FileError::InvalidAscii);
    }
    let Some(line_bytes) = raw.strip_suffix(b"\n") else {
        return Err(Sha256FileError::MissingTrailingNewline);
    };
    if line_bytes.contains(&b'\n') {
        return Err(Sha256FileError::MultipleLines);
    }
    let line = std::str::from_utf8(line_bytes).map_err(|_| Sha256FileError::InvalidAscii)?;
    let (digest, filename) = line.split_once("  ").ok_or(Sha256FileError::InvalidFormat)?;
    if !is_lower_hex64(digest) {
        return Err(Sha256FileError::InvalidDigest);
    }
    if filename != expected_filename {
        return Err(Sha256FileError::FilenameMismatch);
    }
    Ok(digest.to_owned())
}

/// Persisted status code stored in `HKCU\<IDS.settings_key>\Update\UpdateStatus`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub enum UpdateStatus {
    Never = 0,
    UpToDate = 1,
    Available = 2,
    Error = 3,
}

impl UpdateStatus {
    pub fn from_u32(v: u32) -> Self {
        match v {
            1 => Self::UpToDate,
            2 => Self::Available,
            3 => Self::Error,
            _ => Self::Never,
        }
    }
}

/// Verified update state read from / written to `HKCU\<IDS.settings_key>\Update` (never contains a URL).
#[derive(Clone, PartialEq, Eq)]
pub struct UpdateState {
    pub auto_check: bool,
    pub notify: bool,
    pub last_check_unix: u64,
    pub status: UpdateStatus,
    pub available_version: Option<(u16, u16, u16)>,
}

impl Default for UpdateState {
    fn default() -> Self {
        Self {
            auto_check: true,
            notify: true,
            last_check_unix: 0,
            status: UpdateStatus::Never,
            available_version: None,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct UpdateManifest {
    pub version: (u16, u16, u16),
    pub sha256_x64: String,
    pub sha256_arm64: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ManifestError {
    SizeOutOfRange,
    InvalidAscii,
    MissingTrailingNewline,
    MissingSignatureLine,
    InvalidSignatureEncoding,
    InvalidPublicKeyEncoding,
    BadSignature,
    MissingFormatHeader,
    InvalidLine,
    DuplicateKey,
    UnknownKey,
    InvalidVersion,
    InvalidSha256,
    MissingRequiredField,
}

fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Strict canonical Base64 decoder for exact byte length `N` (W9-ED-04).
///
/// Rejects whitespace, non-standard alphabets, wrong length, wrong padding count, misplaced `=`,
/// and any non-zero trailing padding bits.
pub fn decode_base64_exact<const N: usize>(s: &str) -> Option<[u8; N]> {
    let expected_len = N.div_ceil(3) * 4;
    let bytes = s.as_bytes();
    if bytes.len() != expected_len {
        return None;
    }
    let rem = N % 3;
    let pad = (3 - rem) % 3;
    if pad == 1 && bytes[expected_len - 1] != b'=' {
        return None;
    }
    if pad == 2 && (bytes[expected_len - 2] != b'=' || bytes[expected_len - 1] != b'=') {
        return None;
    }
    let mut out = [0u8; N];
    let mut oi = 0usize;
    let groups = expected_len / 4;
    for g in 0..groups {
        let base = g * 4;
        let last_group = g + 1 == groups;
        if last_group && pad == 1 {
            let v0 = b64_val(bytes[base])?;
            let v1 = b64_val(bytes[base + 1])?;
            let v2 = b64_val(bytes[base + 2])?;
            // Last 2 bits of v2 MUST be zero (canonical encoding).
            if (v2 & 0x03) != 0 {
                return None;
            }
            out[oi] = (v0 << 2) | (v1 >> 4);
            out[oi + 1] = (v1 << 4) | (v2 >> 2);
            oi += 2;
        } else if last_group && pad == 2 {
            let v0 = b64_val(bytes[base])?;
            let v1 = b64_val(bytes[base + 1])?;
            // Last 4 bits of v1 MUST be zero (canonical encoding).
            if (v1 & 0x0F) != 0 {
                return None;
            }
            out[oi] = (v0 << 2) | (v1 >> 4);
            oi += 1;
        } else {
            let v0 = b64_val(bytes[base])?;
            let v1 = b64_val(bytes[base + 1])?;
            let v2 = b64_val(bytes[base + 2])?;
            let v3 = b64_val(bytes[base + 3])?;
            out[oi] = (v0 << 2) | (v1 >> 4);
            out[oi + 1] = (v1 << 4) | (v2 >> 2);
            out[oi + 2] = (v2 << 6) | v3;
            oi += 3;
        }
    }
    if oi != N {
        return None;
    }
    Some(out)
}

fn is_lower_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Strictly verifies and parses `windows-update.txt` (W9-01, W9-ED-04, W9-ED-05).
///
/// The Ed25519 signature over the exact raw bytes before the final `ed25519=` line is verified
/// BEFORE any body field is parsed.
pub fn parse_and_verify_manifest(raw: &[u8], pubkey_b64: &str) -> Result<UpdateManifest, ManifestError> {
    if raw.is_empty() || raw.len() > MAX_MANIFEST_BYTES {
        return Err(ManifestError::SizeOutOfRange);
    }
    // Pure printable ASCII + LF only (rejects \r, \0, \t, C0/C1 controls, and all non-ASCII bytes).
    if !raw.iter().all(|&b| b == b'\n' || (0x20..=0x7E).contains(&b)) {
        return Err(ManifestError::InvalidAscii);
    }
    if *raw.last().unwrap() != b'\n' {
        return Err(ManifestError::MissingTrailingNewline);
    }

    let without_final_nl = &raw[..raw.len() - 1];
    let last_nl = without_final_nl.iter().rposition(|&b| b == b'\n').ok_or(ManifestError::MissingSignatureLine)?;
    let signed_bytes = &raw[..=last_nl];
    let sig_line = std::str::from_utf8(&without_final_nl[last_nl + 1..]).map_err(|_| ManifestError::InvalidAscii)?;
    let sig_b64 = sig_line.strip_prefix("ed25519=").ok_or(ManifestError::MissingSignatureLine)?;
    let sig: [u8; 64] = decode_base64_exact(sig_b64).ok_or(ManifestError::InvalidSignatureEncoding)?;
    let pk: [u8; 32] = decode_base64_exact(pubkey_b64).ok_or(ManifestError::InvalidPublicKeyEncoding)?;

    // Verify cryptographic signature BEFORE parsing any body field.
    if !ed25519::verify(&pk, signed_bytes, &sig) {
        return Err(ManifestError::BadSignature);
    }

    // Safe: `signed_bytes` was already validated as pure ASCII ending in '\n'.
    let body = std::str::from_utf8(&signed_bytes[..signed_bytes.len() - 1]).map_err(|_| ManifestError::InvalidAscii)?;
    let mut lines = body.split('\n');
    let first = lines.next().ok_or(ManifestError::MissingFormatHeader)?;
    if first != EXPECTED_FORMAT_LINE {
        return Err(ManifestError::MissingFormatHeader);
    }

    let mut version: Option<(u16, u16, u16)> = None;
    let mut sha256_x64: Option<String> = None;
    let mut sha256_arm64: Option<String> = None;

    for line in lines {
        if line.is_empty() || line.bytes().any(|b| b == b' ') {
            return Err(ManifestError::InvalidLine);
        }
        let (key, val) = line.split_once('=').ok_or(ManifestError::InvalidLine)?;
        if key.is_empty() || val.is_empty() {
            return Err(ManifestError::InvalidLine);
        }
        match key {
            "version" => {
                if version.is_some() {
                    return Err(ManifestError::DuplicateKey);
                }
                version = Some(parse_version(val).map_err(|_| ManifestError::InvalidVersion)?);
            }
            "sha256_x64" => {
                if sha256_x64.is_some() {
                    return Err(ManifestError::DuplicateKey);
                }
                if !is_lower_hex64(val) {
                    return Err(ManifestError::InvalidSha256);
                }
                sha256_x64 = Some(val.to_owned());
            }
            "sha256_arm64" => {
                if sha256_arm64.is_some() {
                    return Err(ManifestError::DuplicateKey);
                }
                if !is_lower_hex64(val) {
                    return Err(ManifestError::InvalidSha256);
                }
                sha256_arm64 = Some(val.to_owned());
            }
            "format" | "ed25519" => return Err(ManifestError::DuplicateKey),
            _ => return Err(ManifestError::UnknownKey),
        }
    }

    Ok(UpdateManifest {
        version: version.ok_or(ManifestError::MissingRequiredField)?,
        sha256_x64: sha256_x64.ok_or(ManifestError::MissingRequiredField)?,
        sha256_arm64,
    })
}

/// Parsed strictly-HTTPS URL components for WinHTTP.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ParsedHttpsUrl {
    pub host: String,
    pub port: u16,
    pub path: String,
}

/// Parses an HTTPS URL strictly: rejects non-HTTPS, userinfo (`@`), fragments (`#`), whitespace/controls,
/// empty host, and out-of-range ports.
pub fn parse_https_url(url: &str) -> Option<ParsedHttpsUrl> {
    if url.len() > 2048 || !url.bytes().all(|b| (0x21..=0x7E).contains(&b)) {
        return None;
    }
    let rest = url.strip_prefix("https://")?;
    if rest.contains('#') {
        return None;
    }
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => return None, // Require explicit path starting with '/'
    };
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') || !path.starts_with('/') {
        return None;
    }
    let (host, port) = if let Some(after_open) = authority.strip_prefix('[') {
        // IPv6 literal, e.g. [::1]:8443
        let close = after_open.find(']')?;
        let h = &after_open[..close];
        if h.is_empty() {
            return None;
        }
        let tail = &after_open[close + 1..];
        let p = if tail.is_empty() {
            443u16
        } else {
            let ps = tail.strip_prefix(':')?;
            let p: u16 = ps.parse().ok()?;
            if p == 0 {
                return None;
            }
            p
        };
        (h.to_owned(), p)
    } else if let Some((h, ps)) = authority.rsplit_once(':') {
        if h.is_empty() || h.contains(':') {
            return None;
        }
        let p: u16 = ps.parse().ok()?;
        if p == 0 {
            return None;
        }
        (h.to_owned(), p)
    } else {
        (authority.to_owned(), 443u16)
    };
    if host.is_empty() || host.contains('?') {
        return None;
    }
    Some(ParsedHttpsUrl {
        host,
        port,
        path: path.to_owned(),
    })
}

/// Applies WinHTTP TLS protocol policy: attempts TLS 1.2 + TLS 1.3 first, and on Win10 22H2 (build 19045)
/// `ERROR_INVALID_PARAMETER` explicitly falls back to TLS 1.2 ONLY (never TLS 1.0/1.1, W9-03).
pub fn choose_tls_protocol<F>(mut set_proto: F) -> Result<u32, u32>
where
    F: FnMut(u32) -> Result<(), u32>,
{
    let both = PROTO_TLS1_2 | PROTO_TLS1_3;
    match set_proto(both) {
        Ok(()) => Ok(both),
        Err(code) if code == WIN32_ERROR_INVALID_PARAMETER => {
            set_proto(PROTO_TLS1_2)?;
            Ok(PROTO_TLS1_2)
        }
        Err(code) => Err(code),
    }
}

/// Validates that a version tuple represents a strictly newer version than `current`.
pub fn is_newer(candidate: (u16, u16, u16), current: (u16, u16, u16)) -> bool {
    candidate > current
}

/// Authoritative S5 gate for `shanjie-settings.exe --open-update` (WIN-W12 S5):
/// permits opening ONLY when `release_ids && !timing`, `state.status == UpdateStatus::Available`,
/// and `state.available_version` is strictly newer than `current`.
pub fn validated_open_update_version(release_ids: bool, timing: bool, current: (u16, u16, u16), state: &UpdateState) -> Option<(u16, u16, u16)> {
    if !release_ids || timing || state.status != UpdateStatus::Available {
        return None;
    }
    let avail = state.available_version?;
    is_newer(avail, current).then_some(avail)
}

/// Formats fixed local zh-TW notification strings interpolating ONLY numeric `(major, minor, patch)` (W9-05).
pub fn notification_text(ver: (u16, u16, u16)) -> (&'static str, String) {
    (
        "善解輸入法有新版本",
        format!("已推出善解輸入法 {}.{}.{}，按一下前往下載頁面。", ver.0, ver.1, ver.2),
    )
}

/// Accepts ONLY HTTP 200 OK; any 3xx redirect (e.g. 302) or 4xx/5xx fails without reading a body (W9-03).
pub fn validate_http_status(status: u32) -> Result<(), u32> {
    if status == 200 {
        Ok(())
    } else {
        Err(status)
    }
}

/// Streams chunked/arbitrary response bytes with a hard `MAX_MANIFEST_BYTES` (16 KiB) cap and total deadline (W9-03).
pub fn read_bounded_body<F>(deadline: std::time::Instant, mut next_chunk: F) -> Result<Vec<u8>, u32>
where
    F: FnMut(&mut [u8]) -> Result<usize, u32>,
{
    let mut body = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        if std::time::Instant::now() > deadline {
            return Err(12002); // ERROR_WINHTTP_TIMEOUT
        }
        let remaining = MAX_MANIFEST_BYTES.saturating_sub(body.len());
        let cap = buf.len().min(remaining + 1);
        let got = next_chunk(&mut buf[..cap])?;
        if got == 0 {
            break;
        }
        if body.len().saturating_add(got) > MAX_MANIFEST_BYTES {
            return Err(WIN32_ERROR_INVALID_PARAMETER);
        }
        body.extend_from_slice(&buf[..got]);
    }
    Ok(body)
}

#[cfg(windows)]
mod win_impl {
    use super::*;
    use crate::guard;
    use crate::reg;
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::sync::Once;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Networking::WinHttp::{
        WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
        WinHttpSetOption, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH, WINHTTP_DISABLE_COOKIES, WINHTTP_DISABLE_REDIRECTS,
        WINHTTP_ENABLE_SSL_REVOCATION, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_AUTOLOGON_POLICY, WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_OPTION_ENABLE_FEATURE, WINHTTP_OPTION_REDIRECT_POLICY,
        WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WINHTTP_OPTION_SECURE_PROTOCOLS, WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Shell::{
        ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_SETVERSION, NIN_BALLOONHIDE, NIN_BALLOONTIMEOUT, NIN_BALLOONUSERCLICK,
        NOTIFYICONDATAW, NOTIFYICONDATAW_0, NOTIFYICON_VERSION_4,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, KillTimer, LoadIconW, PostQuitMessage, RegisterClassExW, SetTimer, TranslateMessage, IDI_INFORMATION,
        MSG, SW_SHOWNORMAL, WM_APP, WM_LBUTTONUP, WM_NCDESTROY, WM_TIMER, WNDCLASSEXW, WS_POPUP,
    };

    const TOTAL_HTTP_BUDGET: Duration = Duration::from_secs(25);
    const NOTIFY_TIMEOUT_MS: u32 = 25_000;
    const NOTIFY_CALLBACK_MSG: u32 = WM_APP + 1;
    const NOTIFY_TIMER_ID: usize = 1;
    const NOTIFY_ICON_ID: u32 = 1;

    struct WinHttpHandle(*mut c_void);

    impl Drop for WinHttpHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: handle returned by WinHTTP API, closed once.
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    fn win32_err(e: &windows::core::Error) -> u32 {
        let hr = e.code().0 as u32;
        if (hr & 0xFFFF_0000) == 0x8007_0000 {
            hr & 0xFFFF
        } else {
            // SAFETY: fallback to thread last error.
            unsafe { GetLastError().0 }
        }
    }

    fn set_option_u32(handle: *mut c_void, opt: u32, val: u32) -> Result<(), u32> {
        let bytes = val.to_ne_bytes();
        // SAFETY: live WinHTTP handle and 4-byte DWORD slice.
        unsafe { WinHttpSetOption(Some(handle.cast_const()), opt, Some(&bytes)) }.map_err(|e| win32_err(&e))
    }

    /// Hardened WinHTTP GET returning raw body bytes up to `MAX_MANIFEST_BYTES` (W9-03).
    pub fn fetch_https_manifest(url: &str) -> Result<Vec<u8>, u32> {
        fetch_https_manifest_with_timeouts(url, 5000, 5000, 5000, 10_000, TOTAL_HTTP_BUDGET)
    }

    pub(crate) fn fetch_https_manifest_with_timeouts(
        url: &str,
        resolve_ms: i32,
        connect_ms: i32,
        send_ms: i32,
        receive_ms: i32,
        total_budget: Duration,
    ) -> Result<Vec<u8>, u32> {
        let parsed = parse_https_url(url).ok_or(WIN32_ERROR_INVALID_PARAMETER)?;
        let deadline = Instant::now() + total_budget;

        // SAFETY: static agent string, AUTOMATIC_PROXY, no proxy bypass, synchronous mode.
        let session = unsafe { WinHttpOpen(w!("Shanjie-Updater"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0) };
        if session.is_null() {
            return Err(unsafe { GetLastError().0 });
        }
        let session = WinHttpHandle(session);

        // Hard timeouts: resolve 5s, connect 5s, send 5s, receive 10s (overridable in tests).
        // SAFETY: live session handle.
        unsafe { WinHttpSetTimeouts(session.0, resolve_ms, connect_ms, send_ms, receive_ms) }.map_err(|e| win32_err(&e))?;

        // TLS 1.2 + TLS 1.3, with explicit Win10 22H2 ERROR_INVALID_PARAMETER fallback to TLS 1.2 only.
        choose_tls_protocol(|flags| set_option_u32(session.0, WINHTTP_OPTION_SECURE_PROTOCOLS, flags))?;

        // Disable all redirects at session level.
        set_option_u32(session.0, WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER)?;

        let host_w = wide_nul(&parsed.host);
        // SAFETY: live session handle and NUL-terminated host string.
        let connect = unsafe { WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), parsed.port, 0) };
        if connect.is_null() {
            return Err(unsafe { GetLastError().0 });
        }
        let connect = WinHttpHandle(connect);

        let path_w = wide_nul(&parsed.path);
        // SAFETY: live connect handle, GET method, WINHTTP_FLAG_SECURE (TLS mandatory, zero IGNORE flags).
        let req = unsafe { WinHttpOpenRequest(connect.0, w!("GET"), PCWSTR(path_w.as_ptr()), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE) };
        if req.is_null() {
            return Err(unsafe { GetLastError().0 });
        }
        let req = WinHttpHandle(req);

        // Request-level hardening (W9-03): revocation on, redirects off, cookies off, autologon high, ZERO SECURITY_FLAG_IGNORE_*.
        set_option_u32(req.0, WINHTTP_OPTION_ENABLE_FEATURE, WINHTTP_ENABLE_SSL_REVOCATION)?;
        set_option_u32(req.0, WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER)?;
        set_option_u32(req.0, WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_REDIRECTS)?;
        set_option_u32(req.0, WINHTTP_OPTION_AUTOLOGON_POLICY, WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH)?;

        // SAFETY: live request handle; no extra headers or request body.
        unsafe { WinHttpSendRequest(req.0, None, None, 0, 0, 0) }.map_err(|e| win32_err(&e))?;
        // SAFETY: live request handle after successful SendRequest.
        unsafe { WinHttpReceiveResponse(req.0, std::ptr::null_mut()) }.map_err(|e| win32_err(&e))?;

        // Only HTTP 200 OK is accepted; any 3xx/4xx/5xx fails without reading body.
        let mut status: u32 = 0;
        let mut status_len: u32 = std::mem::size_of::<u32>() as u32;
        let mut idx: u32 = 0;
        // SAFETY: `status` is 4 bytes matching `WINHTTP_QUERY_FLAG_NUMBER`.
        unsafe {
            WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&mut status as *mut u32).cast()),
                &mut status_len,
                &mut idx,
            )
        }
        .map_err(|e| win32_err(&e))?;
        validate_http_status(status)?;

        // Fast-reject declared Content-Length > MAX_MANIFEST_BYTES.
        let mut clen: u32 = 0;
        let mut clen_sz: u32 = std::mem::size_of::<u32>() as u32;
        let mut cidx: u32 = 0;
        // SAFETY: optional header query into 4-byte u32.
        if unsafe {
            WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&mut clen as *mut u32).cast()),
                &mut clen_sz,
                &mut cidx,
            )
        }
        .is_ok()
            && (clen as usize) > MAX_MANIFEST_BYTES
        {
            return Err(WIN32_ERROR_INVALID_PARAMETER);
        }

        read_bounded_body(deadline, |dst| {
            let mut avail: u32 = 0;
            // SAFETY: live request handle.
            unsafe { WinHttpQueryDataAvailable(req.0, &mut avail) }.map_err(|e| win32_err(&e))?;
            if avail == 0 {
                return Ok(0);
            }
            let want = (avail as usize).min(dst.len()) as u32;
            let mut got: u32 = 0;
            // SAFETY: `dst` holds at least `want` bytes.
            unsafe { WinHttpReadData(req.0, dst.as_mut_ptr().cast(), want, &mut got) }.map_err(|e| win32_err(&e))?;
            Ok(got as usize)
        })
    }

    pub fn now_unix() -> u64 {
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
    }

    /// Executes one signed update check, persists result to `HKCU\...\Update` (never storing a URL),
    /// and returns the resulting `UpdateState`.
    pub fn check_now() -> UpdateState {
        let mut st = reg::read_update_state();
        let current = shanjie_win_proto::APP_VERSION.tuple();
        let now = now_unix();
        st.last_check_unix = now;

        match fetch_https_manifest(feed_url()).ok().and_then(|raw| parse_and_verify_manifest(&raw, pubkey_b64()).ok()) {
            Some(manifest) => {
                if is_newer(manifest.version, current) {
                    st.status = UpdateStatus::Available;
                    st.available_version = Some(manifest.version);
                } else {
                    st.status = UpdateStatus::UpToDate;
                    st.available_version = None;
                }
            }
            None => {
                st.status = UpdateStatus::Error;
                st.available_version = None;
            }
        }
        let _ = reg::write_update_result(st.last_check_unix, st.status, st.available_version);
        st
    }

    /// Opens the official GitHub release page for `ver` in the user's browser (W9-02).
    pub(crate) fn open_download_page_checked(hwnd: Option<HWND>, ver: (u16, u16, u16)) -> bool {
        let url = download_url_for(ver);
        let url_w = wide_nul(&url);
        // SAFETY: hardcoded official HTTPS release-tag URL template with strictly numeric version components.
        let h = unsafe { ShellExecuteW(hwnd, w!("open"), PCWSTR(url_w.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
        (h.0 as isize) > 32
    }

    /// Opens the official GitHub release page for `ver` in the user's browser (W9-02).
    #[allow(dead_code)]
    pub fn open_download_page(hwnd: Option<HWND>, ver: (u16, u16, u16)) {
        let _ = open_download_page_checked(hwnd, ver);
    }

    /// Re-reads and re-validates `HKCU\<IDS.settings_key>\Update` (anti-link) and opens ONLY
    /// `download_url_for(ver)` when every S5 precondition holds; otherwise does nothing (WIN-W12 S5).
    pub fn run_open_update() {
        let st = reg::read_update_state();
        if let Some(ver) = validated_open_update_version(cfg!(feature = "release-ids"), cfg!(feature = "timing"), shanjie_win_proto::APP_VERSION.tuple(), &st) {
            open_download_page(None, ver);
        }
    }

    // ---- Native Shell_NotifyIconW (NIF_INFO) notification (W9-05) ----

    struct NotifyState {
        hwnd: HWND,
        version: (u16, u16, u16),
        clicked: bool,
    }

    thread_local! {
        static NOTIFY: RefCell<Option<NotifyState>> = const { RefCell::new(None) };
    }

    fn copy_wide_trunc(dst: &mut [u16], s: &str) {
        dst.fill(0);
        if dst.is_empty() {
            return;
        }
        let max = dst.len() - 1;
        for (i, u) in s.encode_utf16().take(max).enumerate() {
            dst[i] = u;
        }
    }

    fn notify_class_name() -> PCWSTR {
        if cfg!(feature = "release-ids") {
            w!("ShanjieUpdateNotifyWnd")
        } else {
            w!("ShanjieDevUpdateNotifyWnd")
        }
    }

    fn register_notify_class(hinst: HINSTANCE) {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            // SAFETY: plain hidden notification window class registration.
            unsafe {
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(notify_wnd_proc),
                    hInstance: hinst,
                    lpszClassName: notify_class_name(),
                    ..Default::default()
                };
                let _ = RegisterClassExW(&wc);
            }
        });
    }

    unsafe extern "system" fn notify_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        guard::run(LRESULT(0), || {
            let ours = NOTIFY.with(|c| c.borrow().as_ref().is_some_and(|s| s.hwnd == hwnd));
            if !ours {
                // SAFETY: non-matching window falls through.
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            match msg {
                NOTIFY_CALLBACK_MSG => {
                    let ev = (lparam.0 & 0xFFFF) as u32;
                    if ev == NIN_BALLOONUSERCLICK || ev == WM_LBUTTONUP {
                        let ver = NOTIFY.with(|c| {
                            let mut g = c.borrow_mut();
                            let st = g.as_mut().filter(|s| s.hwnd == hwnd)?;
                            if st.clicked {
                                return None;
                            }
                            st.clicked = true;
                            Some(st.version)
                        });
                        if let Some(v) = ver {
                            // Zero TLS borrow held across ShellExecuteW and PostQuitMessage.
                            open_download_page(Some(hwnd), v);
                            // SAFETY: exits notification message loop cleanly.
                            unsafe {
                                PostQuitMessage(0);
                            }
                        }
                        return LRESULT(0);
                    }
                    if ev == NIN_BALLOONTIMEOUT || ev == NIN_BALLOONHIDE {
                        // SAFETY: exits notification message loop cleanly.
                        unsafe {
                            PostQuitMessage(0);
                        }
                        return LRESULT(0);
                    }
                    LRESULT(0)
                }
                WM_TIMER => {
                    if wparam.0 == NOTIFY_TIMER_ID {
                        // SAFETY: 25s safety cap elapsed; exit loop cleanly.
                        unsafe {
                            PostQuitMessage(0);
                        }
                    }
                    LRESULT(0)
                }
                WM_NCDESTROY => {
                    NOTIFY.with(|c| {
                        if let Some(st) = c.borrow_mut().as_mut().filter(|s| s.hwnd == hwnd) {
                            st.hwnd = HWND::default();
                        }
                    });
                    LRESULT(0)
                }
                _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
            }
        })
    }

    struct TrayIconGuard(NOTIFYICONDATAW);

    impl Drop for TrayIconGuard {
        fn drop(&mut self) {
            // SAFETY: always removes the tray icon before exit (W9-05).
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &self.0);
            }
        }
    }

    /// Shows a native `Shell_NotifyIconW` (`NIF_INFO`) update notification for up to 25 seconds,
    /// opening the official release download page on click, and ALWAYS calling `NIM_DELETE` before returning.
    pub fn show_update_notification(ver: (u16, u16, u16)) {
        // SAFETY: standard Win32 hidden popup window + Shell_NotifyIconW lifecycle; RAII guard ensures NIM_DELETE.
        unsafe {
            let Ok(hmod) = GetModuleHandleW(None) else { return };
            let hinst = HINSTANCE(hmod.0);
            register_notify_class(hinst);
            let Ok(hwnd) = CreateWindowExW(Default::default(), notify_class_name(), w!(""), WS_POPUP, 0, 0, 0, 0, None, None, Some(hinst), None) else {
                return;
            };

            NOTIFY.with(|c| {
                *c.borrow_mut() = Some(NotifyState {
                    hwnd,
                    version: ver,
                    clicked: false,
                });
            });

            let (title, body) = notification_text(ver);
            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: NOTIFY_ICON_ID,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_INFO,
                uCallbackMessage: NOTIFY_CALLBACK_MSG,
                hIcon: LoadIconW(None, IDI_INFORMATION).unwrap_or_default(),
                dwInfoFlags: NIIF_INFO,
                Anonymous: NOTIFYICONDATAW_0 { uVersion: NOTIFYICON_VERSION_4 },
                ..Default::default()
            };
            copy_wide_trunc(&mut nid.szTip, "善解輸入法");
            copy_wide_trunc(&mut nid.szInfoTitle, title);
            copy_wide_trunc(&mut nid.szInfo, &body);

            if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                let _guard = TrayIconGuard(nid);
                let _ = Shell_NotifyIconW(NIM_SETVERSION, &nid);
                let _ = SetTimer(Some(hwnd), NOTIFY_TIMER_ID, NOTIFY_TIMEOUT_MS, None);
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                let _ = KillTimer(Some(hwnd), NOTIFY_TIMER_ID);
            }

            let _ = DestroyWindow(hwnd);
            NOTIFY.with(|c| {
                *c.borrow_mut() = None;
            });
        }
    }

    /// Background `--check-update` entrypoint: verifies feed, updates HKCU, and shows native notification
    /// ONLY if both `UpdateAutoCheck` and `UpdateNotify` are enabled and a newer version is available.
    pub fn run_background_check() {
        let st = check_now();
        if st.auto_check && st.notify && st.status == UpdateStatus::Available {
            if let Some(ver) = st.available_version {
                show_update_notification(ver);
            }
        }
    }
}

#[cfg(windows)]
pub(crate) use win_impl::open_download_page_checked;
#[cfg(windows)]
pub use win_impl::{check_now, run_background_check, run_open_update};
#[cfg(all(windows, test))]
use win_impl::fetch_https_manifest;

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_PUBKEY_B64: &str = "fjuYpRHh1M3tlF9pTaEL0DEyB6/BnkZ640Fw7W3o7qY=";
    const M1_BODY: &str = "format=shanjie-windows-update-v1\nversion=1.2.3\nsha256_x64=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n";
    const M1_SIG: &str = "C9y8viHHxke2lpT9mL8uu91hE5B4jn8ihGfwr4GmYkfCY6qvup3K3et97ynQ/VXYLfVwHgMngDl9FffoMw5fDQ==";
    const M2_BODY: &str = "format=shanjie-windows-update-v1\nversion=2.0.1\nsha256_x64=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\nsha256_arm64=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\n";
    const M2_SIG: &str = "zGb99d59jQqE94m5vq4Tnjmy8qfVHMlS/q4XOZFXiqoqlVFmqAbBFgFOokx6nK64B7L2Zm2yWt1krluRe8yuDA==";
    const M3_NO_FMT_BODY: &str = "version=1.2.3\nsha256_x64=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n";
    const M3_NO_FMT_SIG: &str = "SmjsIQZ69+uTq8To6ytVoRqUaczbtNnauNbpEeo7jMKNiJdB7nBRsvrekXUsE4yt2s2J4Dpjh1juFfQVRRiuAg==";
    const M4_DUP_BODY: &str = "format=shanjie-windows-update-v1\nversion=1.2.3\nversion=1.2.4\nsha256_x64=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n";
    const M4_DUP_SIG: &str = "ydlqcltTsevhlG/AOgNn6rPL8Dl0lOxQWWEreljzBATGn31QrKGXU8UIh7ngW6AB1WyOMHW3mR5KP3lDZwbeDA==";
    const M5_UNK_BODY: &str = "format=shanjie-windows-update-v1\nversion=1.2.3\nsha256_x64=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\nurl=https://evil.example/\n";
    const M5_UNK_SIG: &str = "nr6aRcx8L+dxYVfgYiy1JHqLOFu0Tvyv08Uph+1ooFj7w1oPcUQLuMoVo/uEfqWWx+NkwtoAsBqtlYdhW2mBAQ==";
    const M6_LZ_BODY: &str = "format=shanjie-windows-update-v1\nversion=01.2.3\nsha256_x64=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n";
    const M6_LZ_SIG: &str = "EurqT1bqMWx9p5/CASM59/h3Nh+1a5svx5f/lCHEmkDxt65bo0m2S63tlDv/tRAzJm/NvWCd+bKDbZ+fFweuAQ==";
    const M7_EMPTY_BODY: &str = "format=shanjie-windows-update-v1\n\nversion=1.2.3\nsha256_x64=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n";
    const M7_EMPTY_SIG: &str = "EGdls1XC0ItEIIUwwCDubMC3Mx1MsMo4KtiGPB7dO7bvWKW3AxPx3nfHklkiBYVZXnd2nkNfu3mGjo6vOHVtCA==";
    const M8_ED_BODY: &str = "format=shanjie-windows-update-v1\nversion=1.2.3\ned25519=foo\nsha256_x64=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n";
    const M8_ED_SIG: &str = "JXRJRgimRYaGKOtdUZKtzheGfZOyrkAQFnn5ShxUzF32HKetWJRLb6Nh6efw9722ETHt4sDGCDOoM0c1XosFAw==";

    fn signed(body: &str, sig: &str) -> Vec<u8> {
        format!("{body}ed25519={sig}\n").into_bytes()
    }

    #[test]
    fn prod_pubkey_matches_build_app_sh_and_release_yml() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let build_app = std::fs::read_to_string(root.join("scripts/build-app.sh")).expect("read build-app.sh");
        let release_yml = std::fs::read_to_string(root.join(".github/workflows/release.yml")).expect("read release.yml");
        assert!(build_app.contains(PROD_PUBKEY_B64), "PROD_PUBKEY_B64 must match scripts/build-app.sh");
        assert!(release_yml.contains(PROD_PUBKEY_B64), "PROD_PUBKEY_B64 must match .github/workflows/release.yml");
        assert!(decode_base64_exact::<32>(PROD_PUBKEY_B64).is_some(), "PROD_PUBKEY_B64 must be canonical 32-byte Base64");
    }

    #[test]
    fn strict_base64_rejects_nonzero_padding_bits_and_whitespace() {
        // Valid 32-byte pubkey (44 chars, ends with '='; index 42 char 'w' = 48 = 0b110000 -> low 2 bits 0).
        assert!(decode_base64_exact::<32>(PROD_PUBKEY_B64).is_some());
        // Change index 42 from 'w' (48) to 'x' (49, low bit 1) -> MUST reject!
        let bad_pk = format!("{}x=", &PROD_PUBKEY_B64[..42]);
        assert!(decode_base64_exact::<32>(&bad_pk).is_none(), "non-zero 2-bit Base64 padding must fail");

        // Valid 64-byte sig (88 chars, ends with '=='; index 85 char 'Q' = 16 = 0b010000 -> low 4 bits 0).
        assert!(decode_base64_exact::<64>(M1_SIG).is_some());
        // Change index 85 from 'Q' (16) to 'R' (17, low bit 1) -> MUST reject!
        let bad_sig = format!("{}R==", &M1_SIG[..85]);
        assert!(decode_base64_exact::<64>(&bad_sig).is_none(), "non-zero 4-bit Base64 padding must fail");
        // Whitespace rejected.
        assert!(decode_base64_exact::<64>(&format!(" {M1_SIG}")).is_none());
        assert!(decode_base64_exact::<64>(&format!("{M1_SIG}\n")).is_none());
    }

    #[test]
    fn valid_manifests_verify_and_parse_including_optional_arm64() {
        let m1 = parse_and_verify_manifest(&signed(M1_BODY, M1_SIG), TEST_PUBKEY_B64).expect("M1 valid");
        assert_eq!(m1.version, (1, 2, 3));
        assert_eq!(m1.sha256_x64, "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef");
        assert_eq!(m1.sha256_arm64, None);

        let m2 = parse_and_verify_manifest(&signed(M2_BODY, M2_SIG), TEST_PUBKEY_B64).expect("M2 valid");
        assert_eq!(m2.version, (2, 0, 1));
        assert_eq!(m2.sha256_arm64.as_deref(), Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"));
    }

    #[test]
    fn manifest_rejects_domain_mismatch_bad_sig_crlf_duplicates_unknown_and_size() {
        // Missing format header rejected EVEN WITH valid Ed25519 signature (W9-ED-05).
        assert_eq!(parse_and_verify_manifest(&signed(M3_NO_FMT_BODY, M3_NO_FMT_SIG), TEST_PUBKEY_B64), Err(ManifestError::MissingFormatHeader));
        // Duplicate key rejected even with valid signature.
        assert_eq!(parse_and_verify_manifest(&signed(M4_DUP_BODY, M4_DUP_SIG), TEST_PUBKEY_B64), Err(ManifestError::DuplicateKey));
        // Unknown key (`url=...`) rejected even with valid signature.
        assert_eq!(parse_and_verify_manifest(&signed(M5_UNK_BODY, M5_UNK_SIG), TEST_PUBKEY_B64), Err(ManifestError::UnknownKey));
        // Leading-zero version rejected even with valid signature.
        assert_eq!(parse_and_verify_manifest(&signed(M6_LZ_BODY, M6_LZ_SIG), TEST_PUBKEY_B64), Err(ManifestError::InvalidVersion));
        // Empty line rejected even with valid signature.
        assert_eq!(parse_and_verify_manifest(&signed(M7_EMPTY_BODY, M7_EMPTY_SIG), TEST_PUBKEY_B64), Err(ManifestError::InvalidLine));
        // Body `ed25519=` rejected even with valid signature.
        assert_eq!(parse_and_verify_manifest(&signed(M8_ED_BODY, M8_ED_SIG), TEST_PUBKEY_B64), Err(ManifestError::DuplicateKey));

        // Tampered body fails signature check.
        let mut tampered = signed(M1_BODY, M1_SIG);
        tampered[40] ^= 1;
        assert_eq!(parse_and_verify_manifest(&tampered, TEST_PUBKEY_B64), Err(ManifestError::BadSignature));

        // CRLF rejected.
        let crlf = format!("{M1_BODY}ed25519={M1_SIG}\r\n");
        assert_eq!(parse_and_verify_manifest(crlf.as_bytes(), TEST_PUBKEY_B64), Err(ManifestError::InvalidAscii));

        // Missing trailing newline rejected.
        let no_nl = format!("{M1_BODY}ed25519={M1_SIG}");
        assert_eq!(parse_and_verify_manifest(no_nl.as_bytes(), TEST_PUBKEY_B64), Err(ManifestError::MissingTrailingNewline));

        // Over 16 KiB rejected.
        let big = vec![b'a'; MAX_MANIFEST_BYTES + 1];
        assert_eq!(parse_and_verify_manifest(&big, TEST_PUBKEY_B64), Err(ManifestError::SizeOutOfRange));
        assert_eq!(parse_and_verify_manifest(b"", TEST_PUBKEY_B64), Err(ManifestError::SizeOutOfRange));
    }

    /// Fixed test-only seed (WIN-UPDFEED acceptance 2); never a release key.
    const FEED_TEST_SEED: [u8; 32] = *b"shanjie-win-update-feed-test-key";
    const FEED_SHA: &str = "5115555dfdc9f6a5c4a81d16379d5481da2fa877e0d2bfbcfea74a26bb2c9241";

    fn b64(bytes: &[u8]) -> String {
        const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for c in bytes.chunks(3) {
            let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
            for i in 0..4 {
                out.push(if i <= c.len() { A[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
            }
        }
        out
    }

    /// `(public key Base64, signed_part + "ed25519=<sig>\n")`, the signature taken over `signed_part` exactly.
    fn feed_sign(signed_part: &str) -> (String, Vec<u8>) {
        let (pk, sig) = ed25519::test_sign(&FEED_TEST_SEED, signed_part.as_bytes());
        (b64(&pk), format!("{signed_part}ed25519={}\n", b64(&sig)).into_bytes())
    }

    /// The exact body release.yml's `feed_body` writes (WIN-UPDFEED §1.1).
    fn feed_body(ver: &str) -> String {
        format!("{EXPECTED_FORMAT_LINE}\nversion={ver}\nsha256_x64={FEED_SHA}\n")
    }

    #[test]
    fn feed_test_signer_round_trips_through_strict_base64() {
        let (pk, raw) = feed_sign(&feed_body("1.0.0"));
        assert!(decode_base64_exact::<32>(&pk).is_some());
        let line = std::str::from_utf8(&raw).unwrap().lines().last().unwrap().strip_prefix("ed25519=").unwrap().to_owned();
        assert_eq!(line.len(), 88);
        assert!(decode_base64_exact::<64>(&line).is_some());
    }

    #[test]
    fn generator_shaped_manifests_verify_for_release_and_dry_run_versions() {
        for (ver, tuple) in [("1.0.0", (1, 0, 0)), ("0.0.0", (0, 0, 0)), ("12.34.56", (12, 34, 56))] {
            let (pk, raw) = feed_sign(&feed_body(ver));
            let m = parse_and_verify_manifest(&raw, &pk).expect("generator-shaped manifest verifies");
            assert_eq!(m.version, tuple);
            assert_eq!(m.sha256_x64, FEED_SHA);
            assert_eq!(m.sha256_arm64, None);
        }
        // The dry run's 0.0.0 never reads as an update for any installed version (WIN-UPDFEED §1.5).
        assert!(!is_newer((0, 0, 0), (0, 0, 0)));
        assert!(!is_newer((0, 0, 0), (1, 0, 0)));
    }

    /// WIN-UPDFEED acceptance 2: every mutation is validly signed by the test key where a signature applies, so the
    /// rejection comes from the structural check named by the expected `ManifestError` variant.
    #[test]
    fn feed_mutations_are_rejected_with_their_manifest_error() {
        let f = EXPECTED_FORMAT_LINE;
        let v = "version=1.0.0";
        let s = format!("sha256_x64={FEED_SHA}");
        let (pk, good) = feed_sign(&feed_body("1.0.0"));
        let good_s = String::from_utf8(good.clone()).unwrap();
        let sig_line = good_s.lines().last().unwrap().to_owned();
        let check = |raw: &[u8], want: ManifestError, what: &str| {
            assert_eq!(parse_and_verify_manifest(raw, &pk), Err(want), "{what}");
        };
        let signed_check = |signed_part: String, want: ManifestError, what: &str| {
            let (pk2, raw) = feed_sign(&signed_part);
            assert_eq!(pk2, pk);
            check(&raw, want, what);
        };

        // `format=` not on the first line (moved, or absent).
        signed_check(format!("{v}\n{f}\n{s}\n"), ManifestError::MissingFormatHeader, "format= on line 2");
        signed_check(format!("{v}\n{s}\n{f}\n"), ManifestError::MissingFormatHeader, "format= on the last body line");
        signed_check(format!("{v}\n{s}\n"), ManifestError::MissingFormatHeader, "format= absent");
        signed_check(format!("{f}x\n{v}\n{s}\n"), ManifestError::MissingFormatHeader, "format= with a suffix");

        // `ed25519=` not on the last line, or followed by anything.
        check(format!("{good_s}{v}\n").as_bytes(), ManifestError::MissingSignatureLine, "a line after ed25519=");
        check(format!("{good_s}\n").as_bytes(), ManifestError::MissingSignatureLine, "an empty line after ed25519=");
        check(format!("{}{sig_line} \n", feed_body("1.0.0")).as_bytes(), ManifestError::InvalidSignatureEncoding, "a space after the signature");
        check(format!("{}{sig_line}x\n", feed_body("1.0.0")).as_bytes(), ManifestError::InvalidSignatureEncoding, "a byte after the signature");
        signed_check(format!("{f}\n{v}\n{sig_line}\n{s}\n"), ManifestError::DuplicateKey, "ed25519= inside the signed body");

        // Empty lines.
        signed_check(format!("{f}\n\n{v}\n{s}\n"), ManifestError::InvalidLine, "an empty line in the body");
        signed_check(format!("{f}\n{v}\n{s}\n\n"), ManifestError::InvalidLine, "an empty line before ed25519=");

        // `format` or `ed25519` repeated.
        signed_check(format!("{f}\n{v}\n{f}\n{s}\n"), ManifestError::DuplicateKey, "format= twice");
        signed_check(format!("{f}\n{v}\n{s}\ned25519=AAAA\n"), ManifestError::DuplicateKey, "ed25519= twice");

        // Unknown keys and repeated keys.
        signed_check(format!("{f}\n{v}\n{s}\nurl=https://evil.example/\n"), ManifestError::UnknownKey, "unknown key url=");
        signed_check(format!("{f}\nVersion=1.0.0\n{s}\n"), ManifestError::UnknownKey, "key with different case");
        signed_check(format!("{f}\n{v}\n{v}\n{s}\n"), ManifestError::DuplicateKey, "version= twice");
        signed_check(format!("{f}\n{v}\n{s}\n{s}\n"), ManifestError::DuplicateKey, "sha256_x64= twice");

        // CRLF, signed or only on the signature line.
        let (_, crlf_signed) = feed_sign(&format!("{f}\r\n{v}\r\n{s}\r\n"));
        check(&crlf_signed, ManifestError::InvalidAscii, "CRLF body");
        check(format!("{}{sig_line}\r\n", feed_body("1.0.0")).as_bytes(), ManifestError::InvalidAscii, "CRLF after ed25519=");

        // No final LF.
        check(&good[..good.len() - 1], ManifestError::MissingTrailingNewline, "missing final LF");

        // Any single byte changed: always rejected; inside the signed body, as BadSignature whenever the changed byte
        // stays printable ASCII (a byte turned into a control is refused earlier as InvalidAscii).
        assert!(parse_and_verify_manifest(&good, &pk).is_ok(), "the unmutated manifest verifies");
        let body_len = feed_body("1.0.0").len();
        for i in 0..good.len() {
            for flip in [0x01u8, 0x20] {
                let mut t = good.clone();
                t[i] ^= flip;
                let got = parse_and_verify_manifest(&t, &pk);
                assert!(got.is_err(), "byte {i} ^ {flip:#04x} accepted");
                if i < body_len && good[i] != b'\n' && (0x20..=0x7E).contains(&t[i]) && t[i] != b'\n' {
                    assert_eq!(got, Err(ManifestError::BadSignature), "byte {i} ^ {flip:#04x}");
                }
            }
        }
    }

    /// WIN-UPDFEED §1.3: release.yml's `verify-windows-feed` runs this against the manifest `sign-windows-feed` produced,
    /// with the production key. Ignored in ordinary runs; with `--ignored` a missing variable fails it, never skips it.
    #[test]
    #[ignore = "release.yml verify-windows-feed only (SHANJIE_FEED_MANIFEST, SHANJIE_FEED_VERSION, SHANJIE_FEED_SHA256_X64)"]
    fn release_feed_manifest_verifies_with_the_production_key() {
        let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} is not set"));
        let raw = std::fs::read(var("SHANJIE_FEED_MANIFEST")).expect("read the manifest");
        let want_ver = var("SHANJIE_FEED_VERSION");
        let want_sha = var("SHANJIE_FEED_SHA256_X64");
        let m = parse_and_verify_manifest(&raw, PROD_PUBKEY_B64).expect("the manifest verifies with PROD_PUBKEY_B64");
        assert_eq!(m.version, parse_version(&want_ver).expect("SHANJIE_FEED_VERSION is M.m.p"));
        assert_eq!(m.sha256_x64, want_sha);
        assert_eq!(m.sha256_arm64, None);
        // Exactly the generator's three body lines, in order (WIN-UPDFEED §1.1).
        let body = format!("{EXPECTED_FORMAT_LINE}\nversion={want_ver}\nsha256_x64={want_sha}\n");
        assert!(raw.starts_with(body.as_bytes()), "the body is not exactly format, version, sha256_x64");
        assert_eq!(raw[body.len()..].iter().filter(|&&b| b == b'\n').count(), 1, "more than one line after the body");
    }

    #[test]
    fn tls_fallback_falls_back_only_on_invalid_parameter_to_tls12() {
        // Win11: TLS 1.2 | TLS 1.3 succeeds directly.
        let mut seen = Vec::new();
        let got = choose_tls_protocol(|p| {
            seen.push(p);
            Ok(())
        });
        assert_eq!(got, Ok(PROTO_TLS1_2 | PROTO_TLS1_3));
        assert_eq!(seen, vec![PROTO_TLS1_2 | PROTO_TLS1_3]);

        // Win10 22H2 build 19045: TLS 1.2 | TLS 1.3 returns ERROR_INVALID_PARAMETER (87) -> retries TLS 1.2 ONLY.
        let mut seen = Vec::new();
        let got = choose_tls_protocol(|p| {
            seen.push(p);
            if p == (PROTO_TLS1_2 | PROTO_TLS1_3) {
                Err(WIN32_ERROR_INVALID_PARAMETER)
            } else {
                Ok(())
            }
        });
        assert_eq!(got, Ok(PROTO_TLS1_2));
        assert_eq!(seen, vec![PROTO_TLS1_2 | PROTO_TLS1_3, PROTO_TLS1_2]);

        // Any other Win32 error fails closed without retry.
        let mut seen = Vec::new();
        let got = choose_tls_protocol(|p| {
            seen.push(p);
            Err(5)
        });
        assert_eq!(got, Err(5));
        assert_eq!(seen, vec![PROTO_TLS1_2 | PROTO_TLS1_3]);
    }

    #[test]
    fn https_url_parser_and_download_url_block_injection() {
        let p = parse_https_url(PROD_FEED_URL).expect("prod URL valid");
        assert_eq!(p.host, "raw.githubusercontent.com");
        assert_eq!(p.port, 443);
        assert_eq!(p.path, "/Nanako0129/BopoMola/main/windows-update.txt");

        let p2 = parse_https_url("https://127.0.0.1:8443/windows-update.txt").expect("localhost port valid");
        assert_eq!(p2.host, "127.0.0.1");
        assert_eq!(p2.port, 8443);
        assert_eq!(p2.path, "/windows-update.txt");

        for bad in [
            "http://raw.githubusercontent.com/a",
            "file:///C:/Windows/calc.exe",
            "javascript:alert(1)",
            "https://user:pass@evil.example/x",
            "https://evil.example/x#frag",
            "https://evil.example/x\r\nHost: other",
            "https://evil.example/x y",
            "https://evil.example",
            "https://evil.example:0/x",
            "https://evil.example:99999/x",
            "https://evil.example\\foo/x",
        ] {
            assert!(parse_https_url(bad).is_none(), "expected URL rejection for {bad:?}");
        }

        assert_eq!(download_url_for((1, 2, 3)), "https://github.com/Nanako0129/BopoMola/releases/tag/v1.2.3");
        assert!(is_newer((1, 2, 4), (1, 2, 3)));
        assert!(!is_newer((1, 2, 3), (1, 2, 3)));
        assert!(!is_newer((1, 2, 2), (1, 2, 3)));

        // WIN-W12 S5: validated_open_update_version enforces release_ids && !timing, Available, and strictly newer.
        let avail_st = UpdateState { status: UpdateStatus::Available, available_version: Some((2, 0, 0)), ..UpdateState::default() };
        assert_eq!(validated_open_update_version(true, false, (1, 0, 0), &avail_st), Some((2, 0, 0)));
        assert_eq!(validated_open_update_version(false, false, (1, 0, 0), &avail_st), None, "dev build rejected");
        assert_eq!(validated_open_update_version(true, true, (1, 0, 0), &avail_st), None, "timing build rejected");
        assert_eq!(validated_open_update_version(true, false, (2, 0, 0), &avail_st), None, "equal version rejected");
        assert_eq!(validated_open_update_version(true, false, (2, 1, 0), &avail_st), None, "older version rejected");
        let never_st = UpdateState { status: UpdateStatus::Never, available_version: Some((2, 0, 0)), ..UpdateState::default() };
        assert_eq!(validated_open_update_version(true, false, (1, 0, 0), &never_st), None, "non-Available status rejected");
        let poisoned_st = UpdateState { status: UpdateStatus::Available, available_version: None, ..UpdateState::default() };
        assert_eq!(validated_open_update_version(true, false, (1, 0, 0), &poisoned_st), None, "poisoned/missing version never triggers ShellExecuteW");
    }

    #[test]
    fn http_status_rejects_302_and_non_200_and_chunked_reader_enforces_16kib_and_deadline() {
        // W9-03: HTTP 200 accepted; 302 redirect and any non-200 status rejected without reading body.
        assert!(validate_http_status(200).is_ok());
        for bad in [204, 301, 302, 303, 307, 308, 400, 403, 404, 500, 502] {
            assert_eq!(validate_http_status(bad), Err(bad), "status {bad} must be rejected");
        }

        // Exact 16 KiB across chunked reads succeeds.
        let future = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut chunks_ok = vec![vec![b'a'; 4096]; 4].into_iter();
        let got = read_bounded_body(future, |dst| match chunks_ok.next() {
            Some(c) => {
                let n = c.len().min(dst.len());
                dst[..n].copy_from_slice(&c[..n]);
                Ok(n)
            }
            None => Ok(0),
        })
        .expect("exact 16 KiB chunked body succeeds");
        assert_eq!(got.len(), MAX_MANIFEST_BYTES);

        // 16 KiB + 1 byte chunked stream MUST abort immediately with INVALID_PARAMETER.
        let mut chunks_over = vec![vec![b'a'; 4096], vec![b'b'; 4096], vec![b'c'; 4096], vec![b'd'; 4096], vec![b'e'; 1]].into_iter();
        let err = read_bounded_body(future, |dst| match chunks_over.next() {
            Some(c) => {
                let n = c.len().min(dst.len());
                dst[..n].copy_from_slice(&c[..n]);
                Ok(n)
            }
            None => Ok(0),
        });
        assert_eq!(err, Err(WIN32_ERROR_INVALID_PARAMETER), "chunked body > 16 KiB must abort");

        // Expired deadline returns ERROR_WINHTTP_TIMEOUT (12002) without looping.
        let past = std::time::Instant::now() - std::time::Duration::from_millis(1);
        assert_eq!(read_bounded_body(past, |_| Ok(1)), Err(12002));
    }

    #[test]
    fn release_asset_names_match_release_yml_and_have_no_spaces() {
        let ver = (1, 0, 0);
        let x64_msi = release_asset_name(WinArch::X64, WinInstallerKind::Msi, ver);
        let x64_setup = release_asset_name(WinArch::X64, WinInstallerKind::SetupExe, ver);

        assert_eq!(x64_msi, "bopomola-1.0.0-x64.msi");
        assert_eq!(x64_setup, "bopomola-1.0.0-x64-setup.exe");

        assert_eq!(
            release_checksum_asset_name(WinArch::X64, WinInstallerKind::Msi, ver),
            "bopomola-1.0.0-x64.msi.sha256"
        );
        assert_eq!(
            release_checksum_asset_name(WinArch::X64, WinInstallerKind::SetupExe, ver),
            "bopomola-1.0.0-x64-setup.exe.sha256"
        );

        // ARM64 ships the MSI and the self-made setup.exe too (windows-tip.md §8).
        let arm64_msi = release_asset_name(WinArch::Arm64, WinInstallerKind::Msi, ver);
        let arm64_setup = release_asset_name(WinArch::Arm64, WinInstallerKind::SetupExe, ver);
        assert_eq!(arm64_msi, "bopomola-1.0.0-arm64.msi");
        assert_eq!(arm64_setup, "bopomola-1.0.0-arm64-setup.exe");

        for name in [&x64_msi, &x64_setup, &arm64_msi, &arm64_setup] {
            assert!(!name.contains(' '), "asset name must not contain spaces: {name}");
            assert!(name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_')));
        }
        assert_eq!(
            download_url_for(ver),
            "https://github.com/Nanako0129/BopoMola/releases/tag/v1.0.0"
        );

        // `publish` only runs on a tag push and the dry run never reaches it, so this is where a Windows asset missing from the
        // release is caught before the merge. Each job is cut out of release.yml first: the x64 name templates also appear in
        // `sign-windows-feed` and `verify-windows-feed`, and a `contains` over the whole file would be satisfied by those.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let release_yml = std::fs::read_to_string(root.join(".github/workflows/release.yml")).expect("read release.yml");

        let publish = workflow_job(&release_yml, "publish");
        for line in [
            "      WIN_X64_MSI: bopomola-${{ needs.build.outputs.version }}-x64.msi",
            "      WIN_X64_SETUP: bopomola-${{ needs.build.outputs.version }}-x64-setup.exe",
            "      WIN_ARM64_MSI: bopomola-${{ needs.build.outputs.version }}-arm64.msi",
            "      WIN_ARM64_SETUP: bopomola-${{ needs.build.outputs.version }}-arm64-setup.exe",
        ] {
            assert!(publish.lines().any(|l| l == line), "job publish must have the env line `{}`", line.trim());
        }
        assert!(
            publish.lines().any(|l| l.trim() == r#"WIN_ASSETS=("$WIN_X64_MSI" "$WIN_X64_SETUP" "$WIN_ARM64_MSI" "$WIN_ARM64_SETUP")"#),
            "job publish must list all four Windows installers in WIN_ASSETS"
        );
        // The upload and the rerun comparison use ASSETS: it must be derived from the two lists, never written by hand again.
        let assets_lines: Vec<&str> = publish.lines().map(str::trim).filter(|l| l.starts_with("ASSETS=(")).collect();
        assert_eq!(
            assets_lines,
            [r#"ASSETS=("${MAC_ASSETS[@]}" "${WIN_ASSETS[@]}")"#],
            "job publish must derive ASSETS from MAC_ASSETS and WIN_ASSETS"
        );

        let build_windows = workflow_job(&release_yml, "build-windows");
        let want_line = build_windows
            .lines()
            // The x64 step's own list is built from `$expectedReleaseFiles`; the one with literal names is the ARM64 step's.
            .find(|l| l.trim_start().starts_with(r#"$wantReleaseFiles = @(""#))
            .expect("job build-windows must list the release files in a literal $wantReleaseFiles");
        for name in ["x64.msi", "x64-setup.exe", "arm64.msi", "arm64-setup.exe"] {
            for suffix in ["", ".sha256"] {
                let item = format!(r#""bopomola-$v-{name}{suffix}""#);
                assert!(want_line.contains(&item), "$wantReleaseFiles must list {item}");
            }
        }
        assert_eq!(want_line.matches(r#""bopomola-$v-"#).count(), 8, "$wantReleaseFiles must list exactly 8 names");
        assert!(
            build_windows.contains("$actualReleaseFiles.Count -ne 8"),
            "job build-windows must require exactly 8 release files"
        );
        assert!(
            build_windows.contains("check-setup.ps1 -Arch arm64"),
            "job build-windows must check the ARM64 setup.exe"
        );
    }

    /// The text of one top-level job of a workflow file: from its `  <job>:` line up to the next job key.
    fn workflow_job<'a>(yml: &'a str, job: &str) -> &'a str {
        let is_job_key = |l: &str| {
            let t = l.trim_end();
            t.starts_with("  ") && !t.starts_with("   ") && !t.starts_with("  #") && t.ends_with(':') && !t[2..].contains(' ')
        };
        let mut start = None;
        let mut offset = 0;
        for line in yml.split_inclusive('\n') {
            if start.is_none() {
                if line.trim_end() == format!("  {job}:") {
                    start = Some(offset);
                }
            } else if is_job_key(line) {
                return &yml[start.unwrap()..offset];
            }
            offset += line.len();
        }
        &yml[start.unwrap_or_else(|| panic!("release.yml has no job {job}"))..]
    }

    #[test]
    fn release_sha256_sidecars_feed_ed25519_signed_manifest_and_reject_malformed() {
        // Test-only Ed25519 keypair + signed v1.0.0 x64-only manifest vector (zero private key material in crate).
        const V100_PUBKEY_B64: &str = "lsKol8Y+PWZ1qCmwEtNjy2FZfuibIbBRWmu6LCwXXfc=";
        const V100_X64_MSI_SHA: &str = "c23c5d35a44c0cb25d4240dd36a1597b0938b94fcc2701766d2988a6a5471f07";
        const V100_X64_SETUP_SHA: &str = "5115555dfdc9f6a5c4a81d16379d5481da2fa877e0d2bfbcfea74a26bb2c9241";
        const V100_SIG_B64: &str = "d006sHAaabNvEsF82RslL7aHmCfd2zGHXwDq92gt4ur68vjYEFvH8hCmmZXJ8glcCtLDYQWQsy8S66WZtcx2CA==";

        let ver = (1, 0, 0);
        let x64_msi = release_asset_name(WinArch::X64, WinInstallerKind::Msi, ver);
        let x64_setup = release_asset_name(WinArch::X64, WinInstallerKind::SetupExe, ver);

        // Exact `shasum -a 256` format: `<64-char lowercase hex>  <filename>\n` (ASCII, no BOM, LF-only).
        let x64_msi_file = format!("{V100_X64_MSI_SHA}  {x64_msi}\n");
        let x64_setup_file = format!("{V100_X64_SETUP_SHA}  {x64_setup}\n");

        let parsed_x64_msi = parse_sha256_file(x64_msi_file.as_bytes(), &x64_msi).expect("x64 msi .sha256 valid");
        let parsed_x64_setup = parse_sha256_file(x64_setup_file.as_bytes(), &x64_setup).expect("x64 setup .sha256 valid");
        assert_eq!(parsed_x64_msi, V100_X64_MSI_SHA);
        assert_eq!(parsed_x64_setup, V100_X64_SETUP_SHA);

        // Feed parsed x64 sidecar digest verbatim into signed `windows-update.txt` (x64-only: `sha256_arm64: None`)
        // and verify with strict Ed25519.
        let body = format!("{EXPECTED_FORMAT_LINE}\nversion=1.0.0\nsha256_x64={parsed_x64_msi}\n");
        let manifest = parse_and_verify_manifest(&signed(&body, V100_SIG_B64), V100_PUBKEY_B64)
            .expect("v1.0.0 x64-only manifest signed over parsed .sha256 digest must verify");
        assert_eq!(manifest.version, (1, 0, 0));
        assert_eq!(manifest.sha256_x64, V100_X64_MSI_SHA);
        assert_eq!(manifest.sha256_arm64, None);
        assert_eq!(
            download_url_for(manifest.version),
            "https://github.com/Nanako0129/BopoMola/releases/tag/v1.0.0"
        );

        // Malformed `.sha256` sidecars MUST fail closed.
        let upper_hex = format!("{}  {x64_msi}\n", V100_X64_MSI_SHA.to_ascii_uppercase());
        assert_eq!(parse_sha256_file(upper_hex.as_bytes(), &x64_msi), Err(Sha256FileError::InvalidDigest));

        let crlf = format!("{V100_X64_MSI_SHA}  {x64_msi}\r\n");
        assert_eq!(parse_sha256_file(crlf.as_bytes(), &x64_msi), Err(Sha256FileError::InvalidAscii));

        let mut with_bom = vec![0xEF, 0xBB, 0xBF];
        with_bom.extend_from_slice(x64_msi_file.as_bytes());
        assert_eq!(parse_sha256_file(&with_bom, &x64_msi), Err(Sha256FileError::InvalidAscii));

        assert_eq!(
            parse_sha256_file(x64_setup_file.as_bytes(), &x64_msi),
            Err(Sha256FileError::FilenameMismatch)
        );

        let single_space = format!("{V100_X64_MSI_SHA} {x64_msi}\n");
        assert_eq!(parse_sha256_file(single_space.as_bytes(), &x64_msi), Err(Sha256FileError::InvalidFormat));

        let binary_marker = format!("{V100_X64_MSI_SHA} *{x64_msi}\n");
        assert_eq!(parse_sha256_file(binary_marker.as_bytes(), &x64_msi), Err(Sha256FileError::InvalidFormat));

        let extra_line = format!("{x64_msi_file}{x64_setup_file}");
        assert_eq!(parse_sha256_file(extra_line.as_bytes(), &x64_msi), Err(Sha256FileError::MultipleLines));

        let trailing_blank = format!("{x64_msi_file}\n");
        assert_eq!(parse_sha256_file(trailing_blank.as_bytes(), &x64_msi), Err(Sha256FileError::MultipleLines));

        let no_nl = format!("{V100_X64_MSI_SHA}  {x64_msi}");
        assert_eq!(parse_sha256_file(no_nl.as_bytes(), &x64_msi), Err(Sha256FileError::MissingTrailingNewline));

        let short_hex = format!("{}  {x64_msi}\n", &V100_X64_MSI_SHA[..63]);
        assert_eq!(parse_sha256_file(short_hex.as_bytes(), &x64_msi), Err(Sha256FileError::InvalidDigest));

        let trailing_space = format!("{V100_X64_MSI_SHA}  {x64_msi} \n");
        assert_eq!(parse_sha256_file(trailing_space.as_bytes(), &x64_msi), Err(Sha256FileError::FilenameMismatch));

        assert_eq!(parse_sha256_file(b"", &x64_msi), Err(Sha256FileError::MissingTrailingNewline));
    }

    #[cfg(windows)]
    #[test]
    fn winhttp_rejects_untrusted_tls_enforces_timeout_and_non_https() {
        // Non-HTTPS is rejected before WinHTTP is even opened.
        assert!(fetch_https_manifest("http://127.0.0.1:1/windows-update.txt").is_err());

        // 1. Local TCP listener speaking plain HTTP 302 on an HTTPS request MUST fail TLS handshake (never follows 302).
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind localhost");
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                use std::io::Write;
                let _ = s.write_all(b"HTTP/1.1 302 Found\r\nLocation: https://example.com/\r\nContent-Length: 0\r\n\r\n");
            }
        });
        assert!(fetch_https_manifest(&format!("https://127.0.0.1:{port}/windows-update.txt")).is_err());
        let _ = handle.join();

        // 2. Silent TCP peer MUST fail promptly via WinHttpSetTimeouts (never hangs indefinitely).
        let silent = std::net::TcpListener::bind("127.0.0.1:0").expect("bind silent localhost");
        let silent_port = silent.local_addr().unwrap().port();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let silent_thread = std::thread::spawn(move || {
            if let Ok((_conn, _)) = silent.accept() {
                // Hold the connection strictly longer than the test's 10 s ceiling so the test
                // proves WinHttpSetTimeouts aborted the handshake rather than a peer socket close.
                let _ = rx.recv_timeout(std::time::Duration::from_secs(15));
            }
        });
        let t0 = std::time::Instant::now();
        let res = win_impl::fetch_https_manifest_with_timeouts(
            &format!("https://127.0.0.1:{silent_port}/windows-update.txt"),
            300,
            300,
            300,
            400,
            std::time::Duration::from_millis(1000),
        );
        let elapsed = t0.elapsed();
        let peer_still_open = tx.send(()).is_ok();
        let _ = silent_thread.join();
        assert!(res.is_err(), "silent peer must fail with timeout");
        assert!(peer_still_open, "peer must still be holding the socket open when WinHTTP times out (elapsed {elapsed:?})");
        assert!(elapsed < std::time::Duration::from_secs(10), "timeout must fire promptly, got {elapsed:?}");
    }
}
