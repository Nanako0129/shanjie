//! Pure-Rust Windows 32-bit `.res` (`RT_VERSION` / `VS_VERSION_INFO`) binary generator and strict `SHANJIE_VERSION` parser (WIN-W9 §1.3, W9-SP-05).
//!
//! Included directly by each Windows PE crate's `build.rs` via `#[path = "../proto/src/winres.rs"]`
//! and also compiled into `shanjie-win-proto` so its unit tests run on every CI platform.
//!
//! Zero external `rc.exe` dependency: writes UTF-16LE directly, immune to ANSI codepage 1252 mojibake
//! and `.rc` script injection.

/// Parses `MAJOR.MINOR.PATCH` strictly matching `^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$`
/// within the Windows Installer / PE limits `255.255.65535`.
pub fn parse_version(s: &str) -> Result<(u16, u16, u16), &'static str> {
    let mut parts = s.split('.');
    let major_s = parts.next().ok_or("version must have 3 dot-separated parts")?;
    let minor_s = parts.next().ok_or("version must have 3 dot-separated parts")?;
    let patch_s = parts.next().ok_or("version must have 3 dot-separated parts")?;
    if parts.next().is_some() {
        return Err("version must have exactly 3 dot-separated parts");
    }
    let parse_part = |p: &str| -> Result<u16, &'static str> {
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return Err("version part must be non-empty ASCII digits");
        }
        if p.len() > 1 && p.starts_with('0') {
            return Err("version part must not have leading zeros");
        }
        p.parse::<u16>().map_err(|_| "version part exceeds u16 range")
    };
    let major = parse_part(major_s)?;
    let minor = parse_part(minor_s)?;
    let patch = parse_part(patch_s)?;
    if major > 255 || minor > 255 {
        return Err("version major/minor exceeds MSI limit 255");
    }
    Ok((major, minor, patch))
}

/// Reads and strictly validates `SHANJIE_VERSION` from the build environment (defaults to `"0.0.0"`).
#[allow(dead_code)]
pub fn env_version() -> (String, (u16, u16, u16)) {
    let raw = std::env::var("SHANJIE_VERSION").unwrap_or_else(|_| "0.0.0".to_owned());
    let parsed = parse_version(&raw).unwrap_or_else(|e| panic!("invalid SHANJIE_VERSION '{raw}': {e}"));
    (raw, parsed)
}

/// Reads `SHANJIE_PRODUCT_NAME` from the build environment (default `"善解輸入法"`), appending
/// `"（開發版）"` for non-release builds when `dev_suffix` is true.
#[allow(dead_code)]
pub fn env_product_name(release: bool) -> String {
    let base = std::env::var("SHANJIE_PRODUCT_NAME").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "善解輸入法".to_owned());
    assert!(!base.contains('\0'), "SHANJIE_PRODUCT_NAME must not contain NUL");
    if release {
        base
    } else {
        format!("{base}（開發版）")
    }
}

#[allow(dead_code)]
pub struct VersionInfo<'a> {
    pub version: (u16, u16, u16),
    pub version_str: &'a str,
    pub is_dll: bool,
    pub product_name: &'a str,
    pub file_description: &'a str,
    pub internal_name: &'a str,
    pub original_filename: &'a str,
    pub company_name: &'a str,
}

fn push_u16(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn pad4(buf: &mut Vec<u8>) {
    while buf.len() % 4 != 0 {
        buf.push(0);
    }
}

fn push_wstr_nul(buf: &mut Vec<u8>, s: &str) {
    assert!(!s.contains('\0'), "VERSIONINFO string must not contain NUL");
    for unit in s.encode_utf16() {
        push_u16(buf, unit);
    }
    push_u16(buf, 0);
}

fn patch_len(buf: &mut [u8]) {
    let len = u16::try_from(buf.len()).expect("VERSIONINFO block exceeds u16::MAX");
    buf[0..2].copy_from_slice(&len.to_le_bytes());
}

fn build_string_entry(key: &str, val: &str) -> Vec<u8> {
    assert!(!key.contains('\0') && !val.contains('\0'), "VERSIONINFO string must not contain NUL");
    let val_wchars = u16::try_from(val.encode_utf16().count() + 1).expect("VERSIONINFO value length exceeds u16::MAX");
    let mut out = Vec::new();
    push_u16(&mut out, 0); // wLength (patched below)
    push_u16(&mut out, val_wchars); // wValueLength (in WCHARs including NUL)
    push_u16(&mut out, 1); // wType = 1 (text)
    push_wstr_nul(&mut out, key);
    pad4(&mut out);
    push_wstr_nul(&mut out, val);
    patch_len(&mut out);
    out
}

fn build_string_table(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    push_u16(&mut out, 0); // wLength
    push_u16(&mut out, 0); // wValueLength
    push_u16(&mut out, 1); // wType = 1 (text)
    push_wstr_nul(&mut out, "040904B0");
    pad4(&mut out);
    for (k, v) in entries {
        pad4(&mut out);
        out.extend_from_slice(&build_string_entry(k, v));
    }
    patch_len(&mut out);
    out
}

fn build_string_file_info(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    push_u16(&mut out, 0); // wLength
    push_u16(&mut out, 0); // wValueLength
    push_u16(&mut out, 1); // wType = 1 (text)
    push_wstr_nul(&mut out, "StringFileInfo");
    pad4(&mut out);
    out.extend_from_slice(&build_string_table(entries));
    patch_len(&mut out);
    out
}

fn build_var_file_info() -> Vec<u8> {
    let mut var = Vec::new();
    push_u16(&mut var, 0); // wLength
    push_u16(&mut var, 4); // wValueLength = 4 bytes (binary)
    push_u16(&mut var, 0); // wType = 0 (binary)
    push_wstr_nul(&mut var, "Translation");
    pad4(&mut var);
    push_u16(&mut var, 0x0409); // en-US
    push_u16(&mut var, 0x04B0); // Unicode (1200)
    patch_len(&mut var);

    let mut out = Vec::new();
    push_u16(&mut out, 0); // wLength
    push_u16(&mut out, 0); // wValueLength
    push_u16(&mut out, 1); // wType = 1 (text)
    push_wstr_nul(&mut out, "VarFileInfo");
    pad4(&mut out);
    out.extend_from_slice(&var);
    patch_len(&mut out);
    out
}

/// Builds a complete 32-bit Windows `.res` file containing one `RT_VERSION` (ID 1) `VS_VERSION_INFO` resource.
#[allow(dead_code)]
pub fn build_version_res(info: &VersionInfo<'_>) -> Vec<u8> {
    let (major, minor, patch) = info.version;
    let ver_ms = (u32::from(major) << 16) | u32::from(minor);
    let ver_ls = u32::from(patch) << 16;
    let file_type = if info.is_dll { 0x0000_0002u32 } else { 0x0000_0001u32 };

    let entries = [
        ("CompanyName", info.company_name),
        ("FileDescription", info.file_description),
        ("FileVersion", info.version_str),
        ("InternalName", info.internal_name),
        ("OriginalFilename", info.original_filename),
        ("ProductName", info.product_name),
        ("ProductVersion", info.version_str),
    ];

    let mut vs = Vec::new();
    push_u16(&mut vs, 0); // wLength
    push_u16(&mut vs, 52); // wValueLength = sizeof(VS_FIXEDFILEINFO)
    push_u16(&mut vs, 0); // wType = 0 (binary)
    push_wstr_nul(&mut vs, "VS_VERSION_INFO");
    pad4(&mut vs);

    // VS_FIXEDFILEINFO (52 bytes)
    push_u32(&mut vs, 0xFEEF_04BD); // dwSignature
    push_u32(&mut vs, 0x0001_0000); // dwStrucVersion
    push_u32(&mut vs, ver_ms); // dwFileVersionMS
    push_u32(&mut vs, ver_ls); // dwFileVersionLS
    push_u32(&mut vs, ver_ms); // dwProductVersionMS
    push_u32(&mut vs, ver_ls); // dwProductVersionLS
    push_u32(&mut vs, 0x0000_003F); // dwFileFlagsMask (VS_FFI_FILEFLAGSMASK)
    push_u32(&mut vs, 0); // dwFileFlags
    push_u32(&mut vs, 0x0004_0004); // dwFileOS (VOS_NT_WINDOWS32)
    push_u32(&mut vs, file_type); // dwFileType (VFT_APP / VFT_DLL)
    push_u32(&mut vs, 0); // dwFileSubtype
    push_u32(&mut vs, 0); // dwFileDateMS
    push_u32(&mut vs, 0); // dwFileDateLS

    pad4(&mut vs);
    vs.extend_from_slice(&build_string_file_info(&entries));
    pad4(&mut vs);
    vs.extend_from_slice(&build_var_file_info());
    patch_len(&mut vs);

    let mut res = Vec::with_capacity(64 + vs.len() + 4);
    // 1. Mandatory 32-byte 32-bit .res format marker header (DataSize = 0, HeaderSize = 32).
    push_u32(&mut res, 0); // DataSize
    push_u32(&mut res, 32); // HeaderSize
    push_u16(&mut res, 0xFFFF); // Type ordinal marker
    push_u16(&mut res, 0); // Type = 0
    push_u16(&mut res, 0xFFFF); // Name ordinal marker
    push_u16(&mut res, 0); // Name = 0
    push_u32(&mut res, 0); // DataVersion
    push_u16(&mut res, 0); // MemoryFlags
    push_u16(&mut res, 0); // LanguageId
    push_u32(&mut res, 0); // Version
    push_u32(&mut res, 0); // Characteristics

    // 2. RT_VERSION (16), ID 1 (VS_VERSION_INFO), Language 0x0409 (en-US).
    push_u32(&mut res, u32::try_from(vs.len()).expect("VS_VERSION_INFO exceeds u32::MAX"));
    push_u32(&mut res, 32); // HeaderSize
    push_u16(&mut res, 0xFFFF); // Type ordinal marker
    push_u16(&mut res, 16); // RT_VERSION
    push_u16(&mut res, 0xFFFF); // Name ordinal marker
    push_u16(&mut res, 1); // VS_VERSION_INFO
    push_u32(&mut res, 0); // DataVersion
    push_u16(&mut res, 0x0030); // MOVEABLE | PURE
    push_u16(&mut res, 0x0409); // en-US
    push_u32(&mut res, 0); // Version
    push_u32(&mut res, 0); // Characteristics

    res.extend_from_slice(&vs);
    pad4(&mut res);
    res
}

/// Writes `version.res` inside `OUT_DIR` and returns its path.
#[allow(dead_code)]
pub fn write_version_res(out_dir: &std::path::Path, info: &VersionInfo<'_>) -> std::path::PathBuf {
    let bytes = build_version_res(info);
    let path = out_dir.join("version.res");
    std::fs::write(&path, bytes).expect("write version.res");
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u16_at(b: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([b[off], b[off + 1]])
    }

    fn u32_at(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn read_wstr_nul(b: &[u8], mut off: usize) -> (String, usize) {
        let mut units = Vec::new();
        loop {
            let u = u16_at(b, off);
            off += 2;
            if u == 0 {
                break;
            }
            units.push(u);
        }
        (String::from_utf16(&units).expect("valid utf-16"), off)
    }

    fn align4(off: usize) -> usize {
        (off + 3) & !3
    }

    #[test]
    fn parse_version_strict_rules() {
        assert_eq!(parse_version("0.0.0"), Ok((0, 0, 0)));
        assert_eq!(parse_version("1.2.3"), Ok((1, 2, 3)));
        assert_eq!(parse_version("255.255.65535"), Ok((255, 255, 65535)));

        for bad in ["", "1.2", "1.2.3.4", "01.2.3", "1.02.3", "1.2.03", "256.0.0", "0.256.0", "0.0.65536", "1.2.3-rc1", " 1.2.3", "1.2.3\n", "+1.2.3", "v1.2.3"] {
            assert!(parse_version(bad).is_err(), "expected error for {bad:?}");
        }
    }

    #[test]
    fn res_binary_parses_back_with_exact_utf16le_product_name_and_versions() {
        let info = VersionInfo {
            version: (1, 2, 3),
            version_str: "1.2.3",
            is_dll: true,
            product_name: "善解輸入法",
            file_description: "善解輸入法文字服務",
            internal_name: "shanjie_tip.dll",
            original_filename: "shanjie_tip.dll",
            company_name: "善解輸入法",
        };
        let res = build_version_res(&info);
        assert_eq!(res.len() % 4, 0, ".res must end on 4-byte boundary");

        // 32-bit marker header
        assert_eq!(u32_at(&res, 0), 0);
        assert_eq!(u32_at(&res, 4), 32);
        assert_eq!(u16_at(&res, 8), 0xFFFF);
        assert_eq!(u16_at(&res, 10), 0);

        // RT_VERSION header
        let data_size = u32_at(&res, 32) as usize;
        assert_eq!(u32_at(&res, 36), 32);
        assert_eq!(u16_at(&res, 40), 0xFFFF);
        assert_eq!(u16_at(&res, 42), 16); // RT_VERSION
        assert_eq!(u16_at(&res, 44), 0xFFFF);
        assert_eq!(u16_at(&res, 46), 1); // VS_VERSION_INFO
        assert_eq!(u16_at(&res, 54), 0x0409); // en-US

        let vs = &res[64..64 + data_size];
        assert_eq!(u16_at(vs, 0) as usize, data_size);
        assert_eq!(u16_at(vs, 2), 52);
        assert_eq!(u16_at(vs, 4), 0);
        let (root_key, off) = read_wstr_nul(vs, 6);
        assert_eq!(root_key, "VS_VERSION_INFO");
        let off = align4(off);
        // VS_FIXEDFILEINFO
        assert_eq!(u32_at(vs, off), 0xFEEF_04BD);
        assert_eq!(u32_at(vs, off + 8), (1 << 16) | 2);
        assert_eq!(u32_at(vs, off + 12), 3 << 16);
        assert_eq!(u32_at(vs, off + 16), (1 << 16) | 2);
        assert_eq!(u32_at(vs, off + 20), 3 << 16);
        assert_eq!(u32_at(vs, off + 36), 2); // VFT_DLL

        // StringFileInfo
        let sfi_off = align4(off + 52);
        let sfi_len = u16_at(vs, sfi_off) as usize;
        let (sfi_key, off) = read_wstr_nul(vs, sfi_off + 6);
        assert_eq!(sfi_key, "StringFileInfo");
        let st_off = align4(off);
        let st_len = u16_at(vs, st_off) as usize;
        let (st_key, off) = read_wstr_nul(vs, st_off + 6);
        assert_eq!(st_key, "040904B0");
        let mut cur = align4(off);
        let st_end = st_off + st_len;
        let mut map = std::collections::BTreeMap::new();
        while cur < st_end {
            let entry_len = u16_at(vs, cur) as usize;
            let val_wchars = u16_at(vs, cur + 2) as usize;
            assert_eq!(u16_at(vs, cur + 4), 1);
            let (k, koff) = read_wstr_nul(vs, cur + 6);
            let voff = align4(koff);
            let (v, vend) = read_wstr_nul(vs, voff);
            assert_eq!(v.encode_utf16().count() + 1, val_wchars);
            assert_eq!(vend - cur, entry_len);
            map.insert(k, v);
            cur = align4(cur + entry_len);
        }
        assert_eq!(map.get("ProductName").map(String::as_str), Some("善解輸入法"));
        assert_eq!(map.get("ProductVersion").map(String::as_str), Some("1.2.3"));
        assert_eq!(map.get("FileVersion").map(String::as_str), Some("1.2.3"));
        assert_eq!(map.get("OriginalFilename").map(String::as_str), Some("shanjie_tip.dll"));

        // VarFileInfo
        let vfi_off = align4(sfi_off + sfi_len);
        let (vfi_key, off) = read_wstr_nul(vs, vfi_off + 6);
        assert_eq!(vfi_key, "VarFileInfo");
        let var_off = align4(off);
        assert_eq!(u16_at(vs, var_off + 2), 4);
        assert_eq!(u16_at(vs, var_off + 4), 0);
        let (var_key, off) = read_wstr_nul(vs, var_off + 6);
        assert_eq!(var_key, "Translation");
        let t_off = align4(off);
        assert_eq!(u16_at(vs, t_off), 0x0409);
        assert_eq!(u16_at(vs, t_off + 2), 0x04B0);
    }
}
