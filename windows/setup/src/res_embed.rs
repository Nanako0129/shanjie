//! Pure-Rust 32-bit `.res` `RT_RCDATA` resource appender and MSI input validator (WIN-W11 S2, S9).
//!
//! Included by both `windows/setup/build.rs` and `windows/setup/src/main.rs` so its binary layout
//! and OLE2 validation are tested on every platform.

pub const RT_RCDATA: u16 = 10;
pub const EMBEDDED_MSI_RES_ID: u16 = 101;
pub const MAX_MSI_BYTES: usize = 256 * 1024 * 1024;
pub const MSI_OLE2_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

/// Validates that `bytes` is a non-empty, <= 256 MiB OLE2 MSI file.
pub fn validate_msi_bytes(bytes: &[u8]) -> Result<(), &'static str> {
    if bytes.is_empty() {
        return Err("embedded MSI file is empty");
    }
    if bytes.len() > MAX_MSI_BYTES {
        return Err("embedded MSI file exceeds 256 MiB limit");
    }
    if !bytes.starts_with(&MSI_OLE2_MAGIC) {
        return Err("embedded MSI file does not start with OLE2 magic D0 CF 11 E0 A1 B1 1A E1");
    }
    Ok(())
}

/// Appends one `RT_RCDATA` (type 10) integer-ID resource entry onto an existing 4-byte-aligned
/// 32-bit Windows `.res` buffer (such as `winres::build_version_res(...)`).
pub fn append_rcdata(res: &mut Vec<u8>, res_id: u16, payload: &[u8]) {
    assert_eq!(res.len() % 4, 0, "base .res must end on a 4-byte boundary");
    let data_size = u32::try_from(payload.len()).expect("RT_RCDATA payload exceeds u32::MAX");
    // 32-byte 32-bit resource header for ordinal type + ordinal name.
    res.extend_from_slice(&data_size.to_le_bytes()); // DataSize
    res.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    res.extend_from_slice(&0xFFFFu16.to_le_bytes()); // Type ordinal marker
    res.extend_from_slice(&RT_RCDATA.to_le_bytes()); // Type = RT_RCDATA (10)
    res.extend_from_slice(&0xFFFFu16.to_le_bytes()); // Name ordinal marker
    res.extend_from_slice(&res_id.to_le_bytes()); // Name = 101
    res.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    res.extend_from_slice(&0x0030u16.to_le_bytes()); // MemoryFlags = MOVEABLE | PURE
    res.extend_from_slice(&0x0409u16.to_le_bytes()); // LanguageId = en-US
    res.extend_from_slice(&0u32.to_le_bytes()); // Version
    res.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    res.extend_from_slice(payload);
    while res.len() % 4 != 0 {
        res.push(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_ole2_magic_and_bounds() {
        assert!(validate_msi_bytes(&[]).is_err());
        assert!(validate_msi_bytes(b"NOT_AN_MSI").is_err());
        let mut ok = MSI_OLE2_MAGIC.to_vec();
        ok.extend_from_slice(b"body");
        assert!(validate_msi_bytes(&ok).is_ok());
    }

    #[test]
    fn append_rcdata_writes_aligned_32bit_res_header_and_payload() {
        let mut res = vec![0u8; 32]; // fake 32-byte marker header
        let payload = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1, 0x55];
        append_rcdata(&mut res, EMBEDDED_MSI_RES_ID, &payload);
        assert_eq!(res.len() % 4, 0);
        assert_eq!(res.len(), 32 + 32 + 12); // 9 bytes padded to 12
        assert_eq!(u32::from_le_bytes(res[32..36].try_into().unwrap()), 9);
        assert_eq!(u32::from_le_bytes(res[36..40].try_into().unwrap()), 32);
        assert_eq!(u16::from_le_bytes(res[40..42].try_into().unwrap()), 0xFFFF);
        assert_eq!(u16::from_le_bytes(res[42..44].try_into().unwrap()), RT_RCDATA);
        assert_eq!(u16::from_le_bytes(res[44..46].try_into().unwrap()), 0xFFFF);
        assert_eq!(u16::from_le_bytes(res[46..48].try_into().unwrap()), EMBEDDED_MSI_RES_ID);
        assert_eq!(&res[64..73], &payload);
        assert_eq!(&res[73..76], &[0, 0, 0]);
    }
}
