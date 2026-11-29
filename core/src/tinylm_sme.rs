//! ARM SME / SME2 fixed-order transposed-B GEMM kernels for macOS aarch64 (ITEM-E §3.5–§3.8).
//!
//! Every output element accumulates strictly in `p = 0, 1, ..., K - 1` order using IEEE-754
//! fused multiply-add (`acc = fma(a[i][p], w[j][p], acc)`), then adds into `c` (`c[i][j] += acc`).
//! For int8 weights (`Q8`), `w[j][p] = (q[j][p] as i8 as f32) * scales[j]` (single f32 multiply,
//! single round). Output bits are therefore strictly independent of batch row count `m`.
//!
//! Safety & ABI invariants (§3.6, §3.7 F1–F8b, §3.8):
//! - Uses stable Rust `std::arch::global_asm!` with `.arch armv8.7-a+sme2` (no external crates,
//!   no nightly, no C compiler).
//! - Non-exported symbols (`.private_extern`) and non-`pub` Rust bindings (F4).
//! - Non-streaming, private-ZA entry/exit (`PSTATE.SM = 0`, `PSTATE.ZA = 0`): saves `d8–d15`,
//!   `x19–x28`, `x29/x30` with full CFI; checks `TPIDR2_EL0 == 0` (returns `1` without `smstart`
//!   or `___arm_tpidr2_save`) and `rdsvl == 64` (returns `2` without `smstart`); runs `smstop` on
//!   every post-`smstart` exit path before restoring `d8–d15`.
//! - Every compute entry point (not `shanjie_sme_rdsvl`, which never enters streaming mode) is
//!   wrapped in `super::with_signals_blocked` (§3.8) to prevent XNU `sigreturn` from truncating
//!   Streaming SVE `Z0–Z31` bits 128..511 on async signal delivery.
//! - Zero NEON or scalar-FP SIMD instructions, zero calls, and zero `FPCR` modifications between
//!   `smstart` and `smstop` (F5; does not assume `FEAT_SME_FA64`).
//! - All loads of `scales` and loads/stores of `c` are strictly predicated against actual `n`
//!   (`whilelo`), separate from padded panel width `n_pad` (F1).

use std::sync::OnceLock;

/// Column width of one prepacked Q8 weight panel (matches SVL = 64 bytes = 4 × 16 f32 lanes).
const PANEL_COLS: usize = 64;

/// Required Streaming Vector Length in bytes (512 bits).
const REQUIRED_SVL_BYTES: usize = 64;

/// Return status of an SME kernel invocation (§3.6, §3.7 F2 / F8b).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SmeStatus {
    Ok,
    /// `TPIDR2_EL0 != 0` on entry; kernel exited before `smstart` with code `1`.
    Tpidr2NonZero,
    /// Runtime `rdsvl != 64` (or SME unavailable); kernel exited before `smstart` with code `2`.
    UnsupportedSvl,
}

impl SmeStatus {
    fn from_asm_rc(rc: u64) -> Self {
        match rc {
            0 => SmeStatus::Ok,
            1 => SmeStatus::Tpidr2NonZero,
            2 => SmeStatus::UnsupportedSvl,
            other => panic!("sme kernel returned unexpected status code: {other}"),
        }
    }
}

/// Padded column count `n_pad = ceil(n / 64) * 64`, checked for overflow.
fn panel_n_pad(n: usize) -> Option<usize> {
    n.checked_add(PANEL_COLS - 1).map(|x| (x / PANEL_COLS) * PANEL_COLS)
}

/// Byte size of the prepacked `[n_panels, k, 64]` int8 panel, checked for overflow.
fn panel_bytes(n: usize, k: usize) -> Option<usize> {
    panel_n_pad(n)?.checked_mul(k)
}

/// Number of `f32` elements to allocate in `PurgeableSlab` for the prepacked int8 panel (§3.5).
pub(super) fn panel_slab_f32_len(n: usize, k: usize) -> Option<usize> {
    let bytes = panel_bytes(n, k)?;
    debug_assert_eq!(bytes % 4, 0);
    Some(bytes / 4)
}

/// Packs row-major int8 weights `q` (`[n, k]`) into the `[n_panels, k, 64]` SME panel stored
/// inside a `PurgeableSlab`'s `&mut [f32]` using safe `f32::from_bits` (zero `unsafe`, §3.5 / F7).
/// Padded columns `n..n_pad` are explicitly written as `0` on every restore.
pub(super) fn pack_q8_panel_into_slab(q: &[u8], n: usize, k: usize, dst_f32: &mut [f32]) {
    let n_pad = panel_n_pad(n).expect("pack_q8_panel: n_pad overflow");
    let total_bytes = n_pad.checked_mul(k).expect("pack_q8_panel: byte length overflow");
    assert!(n.checked_mul(k) == Some(q.len()), "pack_q8_panel: q length mismatch");
    assert!(dst_f32.len().checked_mul(4) == Some(total_bytes), "pack_q8_panel: slab length mismatch");
    if total_bytes == 0 {
        return;
    }
    let n_panels = n_pad / PANEL_COLS;
    for pnl in 0..n_panels {
        let j0 = pnl * PANEL_COLS;
        let valid = n.saturating_sub(j0).min(PANEL_COLS);
        let panel_dst = &mut dst_f32[pnl * k * 16..(pnl + 1) * k * 16];
        if valid == PANEL_COLS {
            let panel_q = &q[j0 * k..(j0 + PANEL_COLS) * k];
            for p in 0..k {
                let out_row = &mut panel_dst[p * 16..(p + 1) * 16];
                for (c4, out) in out_row.iter_mut().enumerate() {
                    let r = c4 * 4;
                    let word = u32::from_le_bytes([
                        panel_q[r * k + p],
                        panel_q[(r + 1) * k + p],
                        panel_q[(r + 2) * k + p],
                        panel_q[(r + 3) * k + p],
                    ]);
                    *out = f32::from_bits(word);
                }
            }
        } else {
            for p in 0..k {
                let out_row = &mut panel_dst[p * 16..(p + 1) * 16];
                for (c4, out) in out_row.iter_mut().enumerate() {
                    let mut bytes = [0u8; 4];
                    for (lane, b) in bytes.iter_mut().enumerate() {
                        let c = c4 * 4 + lane;
                        if c < valid {
                            *b = q[(j0 + c) * k + p];
                        }
                    }
                    *out = f32::from_bits(u32::from_le_bytes(bytes));
                }
            }
        }
    }
}

/// Named read-only byte view of a pinned `PurgeableSlab` holding a packed int8 SME panel (§3.5, F7).
/// The returned slice's lifetime is bound strictly to `guard`.
pub(super) fn slab_as_bytes<'a>(guard: &'a super::purgeable::PinGuard<'_>) -> &'a [u8] {
    let words: &'a [f32] = guard;
    let byte_len = words.len().checked_mul(4).expect("slab_as_bytes: byte length overflow");
    // SAFETY:
    // - `u8` has alignment 1 (≤ `f32`'s alignment 4) and `f32` has no padding bits; every bit
    //   pattern written by `pack_q8_panel_into_slab` via `f32::from_bits` is an initialized `u8`.
    // - `words` covers `words.len() * 4 == byte_len` contiguous bytes (`PurgeableSlab`'s
    //   `alloc_bytes` already checked `checked_mul(4)` and `<= isize::MAX`).
    // - The lifetime `'a` is tied to `&'a PinGuard`, keeping the slab pinned non-volatile and
    //   free of mutable aliases for the entire life of the slice.
    unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), byte_len) }
}

extern "C" {
    fn sysctlbyname(
        name: *const std::ffi::c_char,
        oldp: *mut u8,
        oldlenp: *mut usize,
        newp: *const std::ffi::c_char,
        newlen: usize,
    ) -> i32;
}

fn sysctl_flag_is_one(name: &[u8]) -> bool {
    debug_assert!(name.ends_with(b"\0"));
    let mut val: i32 = 0;
    let mut len = std::mem::size_of::<i32>();
    // SAFETY: `name` is NUL-terminated; `val` and `len` are valid 4-byte / usize out-pointers.
    let rc = unsafe {
        sysctlbyname(
            name.as_ptr().cast::<std::ffi::c_char>(),
            (&mut val as *mut i32).cast::<u8>(),
            &mut len,
            std::ptr::null(),
            0,
        )
    };
    rc == 0 && len == std::mem::size_of::<i32>() && val == 1
}

/// Evaluates SME dispatch conditions (§3.7 F2 & F8) with an injectable SVL reader (for tests).
pub(super) fn detect_sme_support_with_svl(read_svl: impl FnOnce() -> u64) -> bool {
    if !sysctl_flag_is_one(b"hw.optional.arm.FEAT_SME\0") {
        return false;
    }
    if !sysctl_flag_is_one(b"hw.optional.arm.FEAT_SME2\0") {
        return false;
    }
    read_svl() == REQUIRED_SVL_BYTES as u64
}

/// Reads Streaming Vector Length in bytes via `rdsvl x0, #1` in non-streaming mode (SM=0).
/// Returns `None` if `FEAT_SME` is not present on this CPU.
#[cfg(test)]
pub(super) fn rdsvl_bytes() -> Option<u64> {
    if !sysctl_flag_is_one(b"hw.optional.arm.FEAT_SME\0") {
        return None;
    }
    // SAFETY: `sysctlbyname` confirmed `hw.optional.arm.FEAT_SME == 1`; `rdsvl` is legal in
    // non-streaming mode (SM=0) and only writes `x0`.
    Some(unsafe { shanjie_sme_rdsvl() })
}

/// Cached process-wide SME availability check (§3.7 F2 & F8; no public write path).
pub(super) fn sme_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        detect_sme_support_with_svl(|| {
            // SAFETY: `detect_sme_support_with_svl` only invokes this closure after confirming
            // `hw.optional.arm.FEAT_SME == 1` and `hw.optional.arm.FEAT_SME2 == 1`.
            unsafe { shanjie_sme_rdsvl() }
        })
    })
}

/// Packs `a` (`[m, k]` row-major) into `[ceil(m/16), k, 16]` on the heap (zero-padded rows >= m).
fn pack_a_16(a: &[f32], m: usize, k: usize) -> Vec<f32> {
    let m_tiles = m.div_ceil(16);
    let mut out = vec![0f32; m_tiles * k * 16];
    for tile in 0..m_tiles {
        let i0 = tile * 16;
        let rem = (m - i0).min(16);
        let dst = &mut out[tile * k * 16..(tile + 1) * k * 16];
        if rem == 16 {
            let src = &a[i0 * k..(i0 + 16) * k];
            let k8 = k & !7;
            for p0 in (0..k8).step_by(8) {
                for r in 0..16 {
                    let row = &src[r * k + p0..r * k + p0 + 8];
                    for q in 0..8 {
                        dst[(p0 + q) * 16 + r] = row[q];
                    }
                }
            }
            for r in 0..16 {
                for p in k8..k {
                    dst[p * 16 + r] = src[r * k + p];
                }
            }
        } else {
            for r in 0..rem {
                let row = &a[(i0 + r) * k..(i0 + r + 1) * k];
                for p in 0..k {
                    dst[p * 16 + r] = row[p];
                }
            }
        }
    }
    out
}

#[repr(C)]
struct Q8M1Args {
    a: *const f32,
    panel: *const u8,
    scales: *const f32,
    c: *mut f32,
    k: usize,
    n: usize,
    n_pad: usize,
}

#[repr(C)]
struct Q8SmallArgs {
    a_pack: *const f32,
    panel: *const u8,
    scales: *const f32,
    c: *mut f32,
    m: usize,
    k: usize,
    n: usize,
    n_pad: usize,
}

#[repr(C)]
struct PanelFmopaArgs {
    a_pack: *const f32,
    panel_q8: *const u8,
    scales: *const f32,
    b_f32: *mut f32,
    c: *mut f32,
    m: usize,
    k: usize,
    n: usize,
    n_pad: usize,
    j0_start: usize,
}

// Compile-time layout assertions guaranteeing Rust struct offsets match assembly `ldr` offsets.
const _: () = {
    assert!(std::mem::offset_of!(Q8M1Args, a) == 0);
    assert!(std::mem::offset_of!(Q8M1Args, panel) == 8);
    assert!(std::mem::offset_of!(Q8M1Args, scales) == 16);
    assert!(std::mem::offset_of!(Q8M1Args, c) == 24);
    assert!(std::mem::offset_of!(Q8M1Args, k) == 32);
    assert!(std::mem::offset_of!(Q8M1Args, n) == 40);
    assert!(std::mem::offset_of!(Q8M1Args, n_pad) == 48);

    assert!(std::mem::offset_of!(Q8SmallArgs, a_pack) == 0);
    assert!(std::mem::offset_of!(Q8SmallArgs, panel) == 8);
    assert!(std::mem::offset_of!(Q8SmallArgs, scales) == 16);
    assert!(std::mem::offset_of!(Q8SmallArgs, c) == 24);
    assert!(std::mem::offset_of!(Q8SmallArgs, m) == 32);
    assert!(std::mem::offset_of!(Q8SmallArgs, k) == 40);
    assert!(std::mem::offset_of!(Q8SmallArgs, n) == 48);
    assert!(std::mem::offset_of!(Q8SmallArgs, n_pad) == 56);

    assert!(std::mem::offset_of!(PanelFmopaArgs, a_pack) == 0);
    assert!(std::mem::offset_of!(PanelFmopaArgs, panel_q8) == 8);
    assert!(std::mem::offset_of!(PanelFmopaArgs, scales) == 16);
    assert!(std::mem::offset_of!(PanelFmopaArgs, b_f32) == 24);
    assert!(std::mem::offset_of!(PanelFmopaArgs, c) == 32);
    assert!(std::mem::offset_of!(PanelFmopaArgs, m) == 40);
    assert!(std::mem::offset_of!(PanelFmopaArgs, k) == 48);
    assert!(std::mem::offset_of!(PanelFmopaArgs, n) == 56);
    assert!(std::mem::offset_of!(PanelFmopaArgs, n_pad) == 64);
    assert!(std::mem::offset_of!(PanelFmopaArgs, j0_start) == 72);
};

// Non-`pub` private assembly bindings (F4).
extern "C" {
    fn shanjie_sme_rdsvl() -> u64;
    fn shanjie_sme_q8_m1(args: *const Q8M1Args) -> u64;
    fn shanjie_sme_q8_small_m(args: *const Q8SmallArgs) -> u64;
    fn shanjie_sme_panel_fmopa(args: *const PanelFmopaArgs) -> u64;
}

/// Computes `c (m × n) += a (m × k) · B^T` from a prepacked Q8 SME panel (`[n_panels, k, 64]`)
/// and per-column `scales` (length `n`).
///
/// Preconditions (checked in release per F3):
/// - `a.len() == m * k`, `c.len() == m * n`, `scales.len() == n`, `panel.len() == n_pad * k`.
/// - `m == 0` / `n == 0` / `k == 0` return before entering assembly (`smstart` never runs).
/// - `.as_ptr()` / `.as_mut_ptr()` appear strictly on the single `unsafe` assembly call lines (F7).
pub(super) fn gemm_q8_panel(
    a: &[f32],
    panel: &[u8],
    scales: &[f32],
    c: &mut [f32],
    (m, k, n): (usize, usize, usize),
) -> SmeStatus {
    let n_pad = panel_n_pad(n).expect("sme gemm_q8_panel: n_pad overflow");
    assert!(
        m.checked_mul(k) == Some(a.len())
            && m.checked_mul(n) == Some(c.len())
            && scales.len() == n
            && n_pad.checked_mul(k) == Some(panel.len()),
        "sme gemm_q8_panel: matrix lengths do not match"
    );
    if m == 0 || n == 0 {
        return SmeStatus::Ok;
    }
    if k == 0 {
        c.iter_mut().for_each(|x| *x += 0.0);
        return SmeStatus::Ok;
    }
    if !sme_available() {
        return SmeStatus::UnsupportedSvl;
    }

    if m == 1 {
        // SAFETY: `sme_available()` confirmed FEAT_SME, FEAT_SME2, and SVL == 64; all slice
        // lengths (`a: k`, `panel: n_pad * k`, `scales: n`, `c: n`) were asserted above; `scales`
        // and `c` accesses are strictly predicated against actual `n` (`whilelo`).
        let rc = super::with_signals_blocked(|| unsafe {
            shanjie_sme_q8_m1(&Q8M1Args {
                a: a.as_ptr(),
                panel: panel.as_ptr(),
                scales: scales.as_ptr(),
                c: c.as_mut_ptr(),
                k,
                n,
                n_pad,
            })
        });
        return SmeStatus::from_asm_rc(rc);
    }

    let a_pack = pack_a_16(a, m, k);
    if m <= 16 {
        // SAFETY: `sme_available()` confirmed FEAT_SME, FEAT_SME2, and SVL == 64; `a_pack` holds
        // `k * 16` f32s; `panel`, `scales`, `c` lengths were asserted above; `scales` and `c` are
        // strictly predicated against `m` and actual `n`.
        let rc = super::with_signals_blocked(|| unsafe {
            shanjie_sme_q8_small_m(&Q8SmallArgs {
                a_pack: a_pack.as_ptr(),
                panel: panel.as_ptr(),
                scales: scales.as_ptr(),
                c: c.as_mut_ptr(),
                m,
                k,
                n,
                n_pad,
            })
        });
        return SmeStatus::from_asm_rc(rc);
    }

    let mut b_scratch = vec![0f32; k.checked_mul(PANEL_COLS).expect("sme scratch overflow")];
    // SAFETY: `sme_available()` confirmed FEAT_SME, FEAT_SME2, and SVL == 64; `a_pack` holds
    // `ceil(m/16) * k * 16` f32s; `b_scratch` holds `k * 64` f32s; `panel`, `scales`, `c` lengths
    // were asserted above; `scales` and `c` are strictly predicated against actual `n`.
    let rc = super::with_signals_blocked(|| unsafe {
        shanjie_sme_panel_fmopa(&PanelFmopaArgs {
            a_pack: a_pack.as_ptr(),
            panel_q8: panel.as_ptr(),
            scales: scales.as_ptr(),
            b_f32: b_scratch.as_mut_ptr(),
            c: c.as_mut_ptr(),
            m,
            k,
            n,
            n_pad,
            j0_start: 0,
        })
    });
    SmeStatus::from_asm_rc(rc)
}

/// Computes `c (m × n) += a (m × k) · B^T` directly from the mapped file bytes `&raw[at..at + n*k]`
/// and `scales` (length `n`), without a purgeable slab (§3.5 fallback when `slab.pin()` returns `None`).
///
/// Preconditions (checked in release per F3):
/// - `a.len() == m * k`, `c.len() == m * n`, `scales.len() == n`, `at + n * k <= raw.len()`.
pub(super) fn gemm_q8_direct(
    a: &[f32],
    raw: &[u8],
    at: usize,
    scales: &[f32],
    c: &mut [f32],
    (m, k, n): (usize, usize, usize),
) -> SmeStatus {
    let nk = n.checked_mul(k).expect("sme gemm_q8_direct: n * k overflow");
    let end = at.checked_add(nk).expect("sme gemm_q8_direct: at + n * k overflow");
    let n_pad = panel_n_pad(n).expect("sme gemm_q8_direct: n_pad overflow");
    assert!(
        m.checked_mul(k) == Some(a.len())
            && m.checked_mul(n) == Some(c.len())
            && scales.len() == n
            && end <= raw.len(),
        "sme gemm_q8_direct: matrix lengths do not match"
    );
    if m == 0 || n == 0 {
        return SmeStatus::Ok;
    }
    if k == 0 {
        c.iter_mut().for_each(|x| *x += 0.0);
        return SmeStatus::Ok;
    }
    if !sme_available() {
        return SmeStatus::UnsupportedSvl;
    }

    let q_slice = &raw[at..end];
    let a_pack = pack_a_16(a, m, k);
    let mut b_panel = vec![0f32; k.checked_mul(PANEL_COLS).expect("sme panel overflow")];

    for j0 in (0..n).step_by(PANEL_COLS) {
        let valid = (n - j0).min(PANEL_COLS);
        b_panel.fill(0.0);
        for col in 0..valid {
            let row = &q_slice[(j0 + col) * k..(j0 + col + 1) * k];
            let sc = scales[j0 + col];
            for p in 0..k {
                b_panel[p * PANEL_COLS + col] = (row[p] as i8 as f32) * sc;
            }
        }
        // SAFETY: `sme_available()` confirmed FEAT_SME, FEAT_SME2, and SVL == 64; `panel_q8` is
        // null so the kernel runs one pre-filled f32 panel at column offset `j0` (`j0 < n`);
        // `scales` is never dereferenced in this mode; `c` accesses are strictly predicated
        // against actual `n`.
        let rc = super::with_signals_blocked(|| unsafe {
            shanjie_sme_panel_fmopa(&PanelFmopaArgs {
                a_pack: a_pack.as_ptr(),
                panel_q8: std::ptr::null(),
                scales: std::ptr::null(),
                b_f32: b_panel.as_mut_ptr(),
                c: c.as_mut_ptr(),
                m,
                k,
                n,
                n_pad,
                j0_start: j0,
            })
        });
        let st = SmeStatus::from_asm_rc(rc);
        if st != SmeStatus::Ok {
            return st;
        }
    }
    SmeStatus::Ok
}

/// Computes `c (m × n) += a (m × k) · b^T` for `Weights::F32` (`b` is `[n, k]` row-major) using
/// the exact same fixed-order SME `FMOPA` kernel (§3.6, F3).
pub(super) fn gemm_f32_trans_b(
    a: &[f32],
    b: &[f32],
    c: &mut [f32],
    (m, k, n): (usize, usize, usize),
) -> SmeStatus {
    let n_pad = panel_n_pad(n).expect("sme gemm_f32: n_pad overflow");
    assert!(
        m.checked_mul(k) == Some(a.len())
            && n.checked_mul(k) == Some(b.len())
            && m.checked_mul(n) == Some(c.len()),
        "sme gemm_f32: matrix lengths do not match"
    );
    if m == 0 || n == 0 {
        return SmeStatus::Ok;
    }
    if k == 0 {
        c.iter_mut().for_each(|x| *x += 0.0);
        return SmeStatus::Ok;
    }
    if !sme_available() {
        return SmeStatus::UnsupportedSvl;
    }

    let a_pack = pack_a_16(a, m, k);
    let mut b_panel = vec![0f32; k.checked_mul(PANEL_COLS).expect("sme panel overflow")];

    for j0 in (0..n).step_by(PANEL_COLS) {
        let valid = (n - j0).min(PANEL_COLS);
        b_panel.fill(0.0);
        for col in 0..valid {
            let row = &b[(j0 + col) * k..(j0 + col + 1) * k];
            for p in 0..k {
                b_panel[p * PANEL_COLS + col] = row[p];
            }
        }
        // SAFETY: `sme_available()` confirmed FEAT_SME, FEAT_SME2, and SVL == 64; `panel_q8` is
        // null so the kernel runs one pre-filled f32 panel at column offset `j0` (`j0 < n`);
        // `c` accesses are strictly predicated against actual `n`.
        let rc = super::with_signals_blocked(|| unsafe {
            shanjie_sme_panel_fmopa(&PanelFmopaArgs {
                a_pack: a_pack.as_ptr(),
                panel_q8: std::ptr::null(),
                scales: std::ptr::null(),
                b_f32: b_panel.as_mut_ptr(),
                c: c.as_mut_ptr(),
                m,
                k,
                n,
                n_pad,
                j0_start: j0,
            })
        });
        let st = SmeStatus::from_asm_rc(rc);
        if st != SmeStatus::Ok {
            return st;
        }
    }
    SmeStatus::Ok
}

// ============================================================================
// Hand-written ARM SME / SME2 assembly kernels (stable `std::arch::global_asm!`)
//
// Directive: `.arch armv8.7-a+sme2` (NOT armv9-a, which implies non-streaming FEAT_SVE).
// Symbols: `.private_extern` (non-exported internal Mach-O visibility; F4).
// Register conventions:
// - Saves/restores x19–x28, x29/x30, d8–d15 in a 160-byte 16-byte-aligned stack frame with CFI.
// - Never touches x18 (Apple platform register), never modifies FPCR, never makes calls inside
//   streaming mode, and uses zero NEON / scalar-FP SIMD instructions between `smstart` and `smstop`.
// - Every exit path after `smstart` executes `smstop` before restoring `d8–d15`.
// ============================================================================
std::arch::global_asm!(
    ".arch armv8.7-a+sme2",
    ".text",

    // ------------------------------------------------------------------------
    // _shanjie_sme_rdsvl() -> u64
    // Reads Streaming Vector Length in bytes in non-streaming mode (SM=0).
    // Caller must verify hw.optional.arm.FEAT_SME == 1 first.
    // ------------------------------------------------------------------------
    ".private_extern _shanjie_sme_rdsvl",
    ".p2align 2",
    "_shanjie_sme_rdsvl:",
    ".cfi_startproc",
    "rdsvl x0, #1",
    "ret",
    ".cfi_endproc",

    // ------------------------------------------------------------------------
    // _shanjie_sme_q8_m1(args: *const Q8M1Args) -> u64
    // Prepacked Q8 panel, m == 1, using SME2 FMLA (vg1x4) on the fly.
    // ------------------------------------------------------------------------
    ".private_extern _shanjie_sme_q8_m1",
    ".p2align 2",
    "_shanjie_sme_q8_m1:",
    ".cfi_startproc",
    // Step 1: Save callee-saved d8-d15, x19-x28, x29/x30 (160-byte aligned frame)
    "stp d8,  d9,  [sp, #-160]!",
    ".cfi_def_cfa_offset 160",
    "stp d10, d11, [sp, #16]",
    "stp d12, d13, [sp, #32]",
    "stp d14, d15, [sp, #48]",
    "stp x19, x20, [sp, #64]",
    "stp x21, x22, [sp, #80]",
    "stp x23, x24, [sp, #96]",
    "stp x25, x26, [sp, #112]",
    "stp x27, x28, [sp, #128]",
    "stp x29, x30, [sp, #144]",
    "add x29, sp, #144",
    ".cfi_def_cfa x29, 16",
    ".cfi_offset x30, -8",
    ".cfi_offset x29, -16",
    ".cfi_offset x28, -24",
    ".cfi_offset x27, -32",
    ".cfi_offset x26, -40",
    ".cfi_offset x25, -48",
    ".cfi_offset x24, -56",
    ".cfi_offset x23, -64",
    ".cfi_offset x22, -72",
    ".cfi_offset x21, -80",
    ".cfi_offset x20, -88",
    ".cfi_offset x19, -96",
    ".cfi_offset d15, -104",
    ".cfi_offset d14, -112",
    ".cfi_offset d13, -120",
    ".cfi_offset d12, -128",
    ".cfi_offset d11, -136",
    ".cfi_offset d10, -144",
    ".cfi_offset d9,  -152",
    ".cfi_offset d8,  -160",

    // Step 2: Check TPIDR2_EL0 == 0 before entering streaming mode (no ___arm_tpidr2_save)
    "mrs x8, TPIDR2_EL0",
    "cbnz x8, Lm1_err_tpidr2",

    // Step 2b (F2): Verify SVL == 64 bytes before entering streaming mode
    "rdsvl x8, #1",
    "cmp x8, #64",
    "b.ne Lm1_err_svl",

    // Load Q8M1Args fields into x19..x25 (still SM=0; base A64 ldr)
    "ldr x19, [x0, #0]",    // a
    "ldr x20, [x0, #8]",    // panel (rolling)
    "ldr x21, [x0, #16]",   // scales
    "ldr x22, [x0, #24]",   // c
    "ldr x23, [x0, #32]",   // k (>= 1)
    "ldr x24, [x0, #40]",   // n (actual n >= 1)
    "ldr x25, [x0, #48]",   // n_pad (multiple of 64)

    // Step 3: Enter Streaming SVE + ZA
    "smstart",
    "ptrue p0.s",
    "ptrue p5.b",
    "mov x26, #0",          // j0 = 0

    "Lm1_panel_loop:",
    // F1: predicates strictly against actual n (x24)
    "whilelo p1.s, x26, x24",
    "add x11, x26, #16",
    "whilelo p2.s, x11, x24",
    "add x11, x26, #32",
    "whilelo p3.s, x11, x24",
    "add x11, x26, #48",
    "whilelo p4.s, x11, x24",

    // Load scales[j0..j0+64] predicated by p1..p4 (inactive lanes zeroed, never touches >= n)
    "add x12, x21, x26, lsl #2",
    "ld1w {{z16.s}}, p1/z, [x12]",
    "ld1w {{z17.s}}, p2/z, [x12, #1, mul vl]",
    "ld1w {{z18.s}}, p3/z, [x12, #2, mul vl]",
    "ld1w {{z19.s}}, p4/z, [x12, #3, mul vl]",

    // Step 4: Zero ZA before accumulating this 64-col panel
    "zero {{za}}",
    "mov x9, x19",          // a_ptr = a
    "mov x10, x23",         // p_rem = k
    "mov w8, #0",           // ZA vector-group slice index = 0
    "cmp x10, #2",
    "b.lo Lm1_p_tail",

    "Lm1_p2_loop:",
    "ld1b {{z5.b}}, p5/z, [x20]",
    "ld1b {{z13.b}}, p5/z, [x20, #1, mul vl]",
    "ld1rw {{z4.s}}, p0/z, [x9]",
    "ld1rw {{z12.s}}, p0/z, [x9, #4]",
    "add x20, x20, #128",
    "add x9, x9, #8",

    // Step p: unpack i8 -> f32 * scale
    "sunpklo z6.h, z5.b",
    "sunpkhi z7.h, z5.b",
    "sunpklo z0.s, z6.h",
    "sunpkhi z1.s, z6.h",
    "sunpklo z2.s, z7.h",
    "sunpkhi z3.s, z7.h",
    "scvtf z0.s, p0/m, z0.s",
    "scvtf z1.s, p0/m, z1.s",
    "scvtf z2.s, p0/m, z2.s",
    "scvtf z3.s, p0/m, z3.s",
    "fmul z0.s, z0.s, z16.s",
    "fmul z1.s, z1.s, z17.s",
    "fmul z2.s, z2.s, z18.s",
    "fmul z3.s, z3.s, z19.s",

    // Overlap step p+1 integer unpack before step p fmla
    "sunpklo z14.h, z13.b",
    "sunpkhi z15.h, z13.b",
    "sunpklo z8.s, z14.h",
    "sunpkhi z9.s, z14.h",
    "sunpklo z10.s, z15.h",
    "sunpkhi z11.s, z15.h",

    // Step 5 (p): exact sequential FMA into ZA[0..3]
    "fmla za.s[w8, 0, vgx4], {{z0.s-z3.s}}, z4.s",

    "scvtf z8.s, p0/m, z8.s",
    "scvtf z9.s, p0/m, z9.s",
    "scvtf z10.s, p0/m, z10.s",
    "scvtf z11.s, p0/m, z11.s",
    "fmul z8.s, z8.s, z16.s",
    "fmul z9.s, z9.s, z17.s",
    "fmul z10.s, z10.s, z18.s",
    "fmul z11.s, z11.s, z19.s",

    // Step 5 (p+1): exact sequential FMA into ZA[0..3]
    "fmla za.s[w8, 0, vgx4], {{z8.s-z11.s}}, z12.s",

    "sub x10, x10, #2",
    "cmp x10, #2",
    "b.hs Lm1_p2_loop",

    "Lm1_p_tail:",
    "cbz x10, Lm1_p_done",
    "ld1b {{z5.b}}, p5/z, [x20]",
    "ld1rw {{z4.s}}, p0/z, [x9]",
    "add x20, x20, #64",
    "sunpklo z6.h, z5.b",
    "sunpkhi z7.h, z5.b",
    "sunpklo z0.s, z6.h",
    "sunpkhi z1.s, z6.h",
    "sunpklo z2.s, z7.h",
    "sunpkhi z3.s, z7.h",
    "scvtf z0.s, p0/m, z0.s",
    "scvtf z1.s, p0/m, z1.s",
    "scvtf z2.s, p0/m, z2.s",
    "scvtf z3.s, p0/m, z3.s",
    "fmul z0.s, z0.s, z16.s",
    "fmul z1.s, z1.s, z17.s",
    "fmul z2.s, z2.s, z18.s",
    "fmul z3.s, z3.s, z19.s",
    "fmla za.s[w8, 0, vgx4], {{z0.s-z3.s}}, z4.s",

    "Lm1_p_done:",
    // Step 6: c[j0..j0+64] += acc (strictly predicated by p1..p4 against actual n)
    "mova {{z0.s-z3.s}}, za.s[w8, 0, vgx4]",
    "add x13, x22, x26, lsl #2",
    "ld1w {{z4.s}}, p1/z, [x13]",
    "ld1w {{z5.s}}, p2/z, [x13, #1, mul vl]",
    "ld1w {{z6.s}}, p3/z, [x13, #2, mul vl]",
    "ld1w {{z7.s}}, p4/z, [x13, #3, mul vl]",
    "fadd z4.s, z4.s, z0.s",
    "fadd z5.s, z5.s, z1.s",
    "fadd z6.s, z6.s, z2.s",
    "fadd z7.s, z7.s, z3.s",
    "st1w {{z4.s}}, p1, [x13]",
    "st1w {{z5.s}}, p2, [x13, #1, mul vl]",
    "st1w {{z6.s}}, p3, [x13, #2, mul vl]",
    "st1w {{z7.s}}, p4, [x13, #3, mul vl]",

    "add x26, x26, #64",
    "cmp x26, x25",
    "b.lo Lm1_panel_loop",

    // Step 7: Exit streaming mode BEFORE restoring d8-d15
    "smstop",
    "mov x0, #0",
    "b Lm1_epilogue",

    "Lm1_err_tpidr2:",
    "mov x0, #1",
    "b Lm1_epilogue",

    "Lm1_err_svl:",
    "mov x0, #2",

    // Step 8 & 9: Restore callee-saved registers and return
    "Lm1_epilogue:",
    "ldp x29, x30, [sp, #144]",
    "ldp x27, x28, [sp, #128]",
    "ldp x25, x26, [sp, #112]",
    "ldp x23, x24, [sp, #96]",
    "ldp x21, x22, [sp, #80]",
    "ldp x19, x20, [sp, #64]",
    "ldp d14, d15, [sp, #48]",
    "ldp d12, d13, [sp, #32]",
    "ldp d10, d11, [sp, #16]",
    "ldp d8,  d9,  [sp], #160",
    ".cfi_def_cfa sp, 0",
    ".cfi_restore x30",
    ".cfi_restore x29",
    ".cfi_restore x28",
    ".cfi_restore x27",
    ".cfi_restore x26",
    ".cfi_restore x25",
    ".cfi_restore x24",
    ".cfi_restore x23",
    ".cfi_restore x22",
    ".cfi_restore x21",
    ".cfi_restore x20",
    ".cfi_restore x19",
    ".cfi_restore d15",
    ".cfi_restore d14",
    ".cfi_restore d13",
    ".cfi_restore d12",
    ".cfi_restore d11",
    ".cfi_restore d10",
    ".cfi_restore d9",
    ".cfi_restore d8",
    "ret",
    ".cfi_endproc",

    // ------------------------------------------------------------------------
    // _shanjie_sme_q8_small_m(args: *const Q8SmallArgs) -> u64
    // Prepacked Q8 panel, 1 <= m <= 16, on-the-fly SSVE unpack + 16x64 FMOPA.
    // ------------------------------------------------------------------------
    ".private_extern _shanjie_sme_q8_small_m",
    ".p2align 2",
    "_shanjie_sme_q8_small_m:",
    ".cfi_startproc",
    "stp d8,  d9,  [sp, #-160]!",
    ".cfi_def_cfa_offset 160",
    "stp d10, d11, [sp, #16]",
    "stp d12, d13, [sp, #32]",
    "stp d14, d15, [sp, #48]",
    "stp x19, x20, [sp, #64]",
    "stp x21, x22, [sp, #80]",
    "stp x23, x24, [sp, #96]",
    "stp x25, x26, [sp, #112]",
    "stp x27, x28, [sp, #128]",
    "stp x29, x30, [sp, #144]",
    "add x29, sp, #144",
    ".cfi_def_cfa x29, 16",
    ".cfi_offset x30, -8",
    ".cfi_offset x29, -16",
    ".cfi_offset x28, -24",
    ".cfi_offset x27, -32",
    ".cfi_offset x26, -40",
    ".cfi_offset x25, -48",
    ".cfi_offset x24, -56",
    ".cfi_offset x23, -64",
    ".cfi_offset x22, -72",
    ".cfi_offset x21, -80",
    ".cfi_offset x20, -88",
    ".cfi_offset x19, -96",
    ".cfi_offset d15, -104",
    ".cfi_offset d14, -112",
    ".cfi_offset d13, -120",
    ".cfi_offset d12, -128",
    ".cfi_offset d11, -136",
    ".cfi_offset d10, -144",
    ".cfi_offset d9,  -152",
    ".cfi_offset d8,  -160",

    "mrs x8, TPIDR2_EL0",
    "cbnz x8, Lsm_err_tpidr2",
    "rdsvl x8, #1",
    "cmp x8, #64",
    "b.ne Lsm_err_svl",

    "ldr x19, [x0, #0]",    // a_pack
    "ldr x20, [x0, #8]",    // panel (rolling)
    "ldr x21, [x0, #16]",   // scales
    "ldr x22, [x0, #24]",   // c
    "ldr x23, [x0, #32]",   // m (1..=16)
    "ldr x24, [x0, #40]",   // k (>= 1)
    "ldr x25, [x0, #48]",   // n (actual n >= 1)
    "ldr x26, [x0, #56]",   // n_pad

    "smstart",
    "ptrue p0.s",
    "ptrue p5.b",
    "whilelo p6.s, xzr, x23", // pm = active rows 0..m
    "lsl x28, x25, #2",       // c_row_stride = n * 4 bytes (64-bit)
    "mov x27, #0",            // j0 = 0

    "Lsm_panel_loop:",
    "whilelo p1.s, x27, x25",
    "add x11, x27, #16",
    "whilelo p2.s, x11, x25",
    "add x11, x27, #32",
    "whilelo p3.s, x11, x25",
    "add x11, x27, #48",
    "whilelo p4.s, x11, x25",

    "add x11, x21, x27, lsl #2",
    "ld1w {{z16.s}}, p1/z, [x11]",
    "ld1w {{z17.s}}, p2/z, [x11, #1, mul vl]",
    "ld1w {{z18.s}}, p3/z, [x11, #2, mul vl]",
    "ld1w {{z19.s}}, p4/z, [x11, #3, mul vl]",

    "zero {{za}}",
    "mov x9, x19",          // a_ptr = a_pack
    "mov x10, x24",         // p_rem = k
    "cmp x10, #2",
    "b.lo Lsm_p_tail",

    "Lsm_p2_loop:",
    "ld1b {{z5.b}}, p5/z, [x20]",
    "ld1b {{z13.b}}, p5/z, [x20, #1, mul vl]",
    "ld1w {{z4.s}}, p0/z, [x9]",
    "ld1w {{z12.s}}, p0/z, [x9, #1, mul vl]",
    "add x20, x20, #128",
    "add x9, x9, #128",

    "sunpklo z6.h, z5.b",
    "sunpkhi z7.h, z5.b",
    "sunpklo z0.s, z6.h",
    "sunpkhi z1.s, z6.h",
    "sunpklo z2.s, z7.h",
    "sunpkhi z3.s, z7.h",
    "scvtf z0.s, p0/m, z0.s",
    "scvtf z1.s, p0/m, z1.s",
    "scvtf z2.s, p0/m, z2.s",
    "scvtf z3.s, p0/m, z3.s",
    "fmul z0.s, z0.s, z16.s",
    "fmul z1.s, z1.s, z17.s",
    "fmul z2.s, z2.s, z18.s",
    "fmul z3.s, z3.s, z19.s",

    "sunpklo z14.h, z13.b",
    "sunpkhi z15.h, z13.b",
    "sunpklo z8.s, z14.h",
    "sunpkhi z9.s, z14.h",
    "sunpklo z10.s, z15.h",
    "sunpkhi z11.s, z15.h",

    "fmopa za0.s, p6/m, p1/m, z4.s, z0.s",
    "fmopa za1.s, p6/m, p2/m, z4.s, z1.s",
    "fmopa za2.s, p6/m, p3/m, z4.s, z2.s",
    "fmopa za3.s, p6/m, p4/m, z4.s, z3.s",

    "scvtf z8.s, p0/m, z8.s",
    "scvtf z9.s, p0/m, z9.s",
    "scvtf z10.s, p0/m, z10.s",
    "scvtf z11.s, p0/m, z11.s",
    "fmul z8.s, z8.s, z16.s",
    "fmul z9.s, z9.s, z17.s",
    "fmul z10.s, z10.s, z18.s",
    "fmul z11.s, z11.s, z19.s",

    "fmopa za0.s, p6/m, p1/m, z12.s, z8.s",
    "fmopa za1.s, p6/m, p2/m, z12.s, z9.s",
    "fmopa za2.s, p6/m, p3/m, z12.s, z10.s",
    "fmopa za3.s, p6/m, p4/m, z12.s, z11.s",

    "sub x10, x10, #2",
    "cmp x10, #2",
    "b.hs Lsm_p2_loop",

    "Lsm_p_tail:",
    "cbz x10, Lsm_store",
    "ld1b {{z5.b}}, p5/z, [x20]",
    "ld1w {{z4.s}}, p0/z, [x9]",
    "add x20, x20, #64",
    "sunpklo z6.h, z5.b",
    "sunpkhi z7.h, z5.b",
    "sunpklo z0.s, z6.h",
    "sunpkhi z1.s, z6.h",
    "sunpklo z2.s, z7.h",
    "sunpkhi z3.s, z7.h",
    "scvtf z0.s, p0/m, z0.s",
    "scvtf z1.s, p0/m, z1.s",
    "scvtf z2.s, p0/m, z2.s",
    "scvtf z3.s, p0/m, z3.s",
    "fmul z0.s, z0.s, z16.s",
    "fmul z1.s, z1.s, z17.s",
    "fmul z2.s, z2.s, z18.s",
    "fmul z3.s, z3.s, z19.s",
    "fmopa za0.s, p6/m, p1/m, z4.s, z0.s",
    "fmopa za1.s, p6/m, p2/m, z4.s, z1.s",
    "fmopa za2.s, p6/m, p3/m, z4.s, z2.s",
    "fmopa za3.s, p6/m, p4/m, z4.s, z3.s",

    "Lsm_store:",
    "mov x12, #0",
    "add x13, x22, x27, lsl #2",
    "Lsm_row_loop:",
    "mova z0.s, p0/m, za0h.s[w12, 0]",
    "mova z1.s, p0/m, za1h.s[w12, 0]",
    "mova z2.s, p0/m, za2h.s[w12, 0]",
    "mova z3.s, p0/m, za3h.s[w12, 0]",
    "ld1w {{z4.s}}, p1/z, [x13]",
    "ld1w {{z5.s}}, p2/z, [x13, #1, mul vl]",
    "ld1w {{z6.s}}, p3/z, [x13, #2, mul vl]",
    "ld1w {{z7.s}}, p4/z, [x13, #3, mul vl]",
    "fadd z4.s, z4.s, z0.s",
    "fadd z5.s, z5.s, z1.s",
    "fadd z6.s, z6.s, z2.s",
    "fadd z7.s, z7.s, z3.s",
    "st1w {{z4.s}}, p1, [x13]",
    "st1w {{z5.s}}, p2, [x13, #1, mul vl]",
    "st1w {{z6.s}}, p3, [x13, #2, mul vl]",
    "st1w {{z7.s}}, p4, [x13, #3, mul vl]",
    "add x13, x13, x28",
    "add x12, x12, #1",
    "cmp x12, x23",
    "b.lo Lsm_row_loop",

    "add x27, x27, #64",
    "cmp x27, x26",
    "b.lo Lsm_panel_loop",

    "smstop",
    "mov x0, #0",
    "b Lsm_epilogue",

    "Lsm_err_tpidr2:",
    "mov x0, #1",
    "b Lsm_epilogue",

    "Lsm_err_svl:",
    "mov x0, #2",

    "Lsm_epilogue:",
    "ldp x29, x30, [sp, #144]",
    "ldp x27, x28, [sp, #128]",
    "ldp x25, x26, [sp, #112]",
    "ldp x23, x24, [sp, #96]",
    "ldp x21, x22, [sp, #80]",
    "ldp x19, x20, [sp, #64]",
    "ldp d14, d15, [sp, #48]",
    "ldp d12, d13, [sp, #32]",
    "ldp d10, d11, [sp, #16]",
    "ldp d8,  d9,  [sp], #160",
    ".cfi_def_cfa sp, 0",
    ".cfi_restore x30",
    ".cfi_restore x29",
    ".cfi_restore x28",
    ".cfi_restore x27",
    ".cfi_restore x26",
    ".cfi_restore x25",
    ".cfi_restore x24",
    ".cfi_restore x23",
    ".cfi_restore x22",
    ".cfi_restore x21",
    ".cfi_restore x20",
    ".cfi_restore x19",
    ".cfi_restore d15",
    ".cfi_restore d14",
    ".cfi_restore d13",
    ".cfi_restore d12",
    ".cfi_restore d11",
    ".cfi_restore d10",
    ".cfi_restore d9",
    ".cfi_restore d8",
    "ret",
    ".cfi_endproc",

    // ------------------------------------------------------------------------
    // _shanjie_sme_panel_fmopa(args: *const PanelFmopaArgs) -> u64
    // Unified 32x32 + 16x64 FMOPA kernel for:
    //   - panel_q8 != NULL: multi-panel Q8 unpack into b_f32 + sweep all m rows
    //   - panel_q8 == NULL: single pre-filled f32 panel at column j0_start + sweep all m rows
    // ------------------------------------------------------------------------
    ".private_extern _shanjie_sme_panel_fmopa",
    ".p2align 2",
    "_shanjie_sme_panel_fmopa:",
    ".cfi_startproc",
    "stp d8,  d9,  [sp, #-160]!",
    ".cfi_def_cfa_offset 160",
    "stp d10, d11, [sp, #16]",
    "stp d12, d13, [sp, #32]",
    "stp d14, d15, [sp, #48]",
    "stp x19, x20, [sp, #64]",
    "stp x21, x22, [sp, #80]",
    "stp x23, x24, [sp, #96]",
    "stp x25, x26, [sp, #112]",
    "stp x27, x28, [sp, #128]",
    "stp x29, x30, [sp, #144]",
    "add x29, sp, #144",
    ".cfi_def_cfa x29, 16",
    ".cfi_offset x30, -8",
    ".cfi_offset x29, -16",
    ".cfi_offset x28, -24",
    ".cfi_offset x27, -32",
    ".cfi_offset x26, -40",
    ".cfi_offset x25, -48",
    ".cfi_offset x24, -56",
    ".cfi_offset x23, -64",
    ".cfi_offset x22, -72",
    ".cfi_offset x21, -80",
    ".cfi_offset x20, -88",
    ".cfi_offset x19, -96",
    ".cfi_offset d15, -104",
    ".cfi_offset d14, -112",
    ".cfi_offset d13, -120",
    ".cfi_offset d12, -128",
    ".cfi_offset d11, -136",
    ".cfi_offset d10, -144",
    ".cfi_offset d9,  -152",
    ".cfi_offset d8,  -160",

    "mrs x8, TPIDR2_EL0",
    "cbnz x8, Lfp_err_tpidr2",
    "rdsvl x8, #1",
    "cmp x8, #64",
    "b.ne Lfp_err_svl",

    "ldr x19, [x0, #0]",    // a_pack
    "ldr x20, [x0, #8]",    // panel_q8 (null or rolling)
    "ldr x21, [x0, #16]",   // scales
    "ldr x22, [x0, #24]",   // b_f32 scratch ([k, 64])
    "ldr x23, [x0, #32]",   // c
    "ldr x24, [x0, #40]",   // m (>= 1)
    "ldr x25, [x0, #48]",   // k (>= 1)
    "ldr x26, [x0, #56]",   // n (actual n >= 1)
    "ldr x28, [x0, #64]",   // n_pad
    "ldr x27, [x0, #72]",   // j0_start

    // If panel_q8 == NULL, process exactly one 64-col panel: j0_end = j0_start + 64
    "cbnz x20, Lfp_q8_end_ok",
    "add x28, x27, #64",
    "Lfp_q8_end_ok:",

    "smstart",
    "ptrue p0.s",
    "ptrue p5.b",
    "lsl x13, x26, #2",     // c_row_stride = n * 4 bytes (64-bit)
    "lsl x14, x25, #6",     // a_tile_stride = k * 16 * 4 = k * 64 bytes (64-bit)

    "Lfp_panel_loop:",
    // Panel column predicates strictly against actual n (x26)
    "whilelo p1.s, x27, x26",
    "add x11, x27, #16",
    "whilelo p2.s, x11, x26",
    "add x11, x27, #32",
    "whilelo p3.s, x11, x26",
    "add x11, x27, #48",
    "whilelo p4.s, x11, x26",

    // Phase A: if panel_q8 != NULL, unpack one [k, 64] panel into b_f32
    "cbz x20, Lfp_sweep_m",
    "add x11, x21, x27, lsl #2",
    "ld1w {{z16.s}}, p1/z, [x11]",
    "ld1w {{z17.s}}, p2/z, [x11, #1, mul vl]",
    "ld1w {{z18.s}}, p3/z, [x11, #2, mul vl]",
    "ld1w {{z19.s}}, p4/z, [x11, #3, mul vl]",
    "mov x6, x22",          // dst = b_f32
    "mov x7, x25",          // p_rem = k
    "cmp x7, #2",
    "b.lo Lfp_unpk_tail",

    "Lfp_unpk_p2:",
    "ld1b {{z5.b}}, p5/z, [x20]",
    "ld1b {{z13.b}}, p5/z, [x20, #1, mul vl]",
    "add x20, x20, #128",
    "sunpklo z6.h, z5.b",
    "sunpkhi z7.h, z5.b",
    "sunpklo z0.s, z6.h",
    "sunpkhi z1.s, z6.h",
    "sunpklo z2.s, z7.h",
    "sunpkhi z3.s, z7.h",
    "scvtf z0.s, p0/m, z0.s",
    "scvtf z1.s, p0/m, z1.s",
    "scvtf z2.s, p0/m, z2.s",
    "scvtf z3.s, p0/m, z3.s",
    "fmul z0.s, z0.s, z16.s",
    "fmul z1.s, z1.s, z17.s",
    "fmul z2.s, z2.s, z18.s",
    "fmul z3.s, z3.s, z19.s",
    "st1w {{z0.s}}, p0, [x6]",
    "st1w {{z1.s}}, p0, [x6, #1, mul vl]",
    "st1w {{z2.s}}, p0, [x6, #2, mul vl]",
    "st1w {{z3.s}}, p0, [x6, #3, mul vl]",
    "sunpklo z14.h, z13.b",
    "sunpkhi z15.h, z13.b",
    "sunpklo z8.s, z14.h",
    "sunpkhi z9.s, z14.h",
    "sunpklo z10.s, z15.h",
    "sunpkhi z11.s, z15.h",
    "scvtf z8.s, p0/m, z8.s",
    "scvtf z9.s, p0/m, z9.s",
    "scvtf z10.s, p0/m, z10.s",
    "scvtf z11.s, p0/m, z11.s",
    "fmul z8.s, z8.s, z16.s",
    "fmul z9.s, z9.s, z17.s",
    "fmul z10.s, z10.s, z18.s",
    "fmul z11.s, z11.s, z19.s",
    "st1w {{z8.s}}, p0, [x6, #4, mul vl]",
    "st1w {{z9.s}}, p0, [x6, #5, mul vl]",
    "st1w {{z10.s}}, p0, [x6, #6, mul vl]",
    "st1w {{z11.s}}, p0, [x6, #7, mul vl]",
    "add x6, x6, #512",
    "sub x7, x7, #2",
    "cmp x7, #2",
    "b.hs Lfp_unpk_p2",

    "Lfp_unpk_tail:",
    "cbz x7, Lfp_sweep_m",
    "ld1b {{z5.b}}, p5/z, [x20]",
    "add x20, x20, #64",
    "sunpklo z6.h, z5.b",
    "sunpkhi z7.h, z5.b",
    "sunpklo z0.s, z6.h",
    "sunpkhi z1.s, z6.h",
    "sunpklo z2.s, z7.h",
    "sunpkhi z3.s, z7.h",
    "scvtf z0.s, p0/m, z0.s",
    "scvtf z1.s, p0/m, z1.s",
    "scvtf z2.s, p0/m, z2.s",
    "scvtf z3.s, p0/m, z3.s",
    "fmul z0.s, z0.s, z16.s",
    "fmul z1.s, z1.s, z17.s",
    "fmul z2.s, z2.s, z18.s",
    "fmul z3.s, z3.s, z19.s",
    "st1w {{z0.s}}, p0, [x6]",
    "st1w {{z1.s}}, p0, [x6, #1, mul vl]",
    "st1w {{z2.s}}, p0, [x6, #2, mul vl]",
    "st1w {{z3.s}}, p0, [x6, #3, mul vl]",

    // Sweep all m rows against b_f32 ([k, 64])
    "Lfp_sweep_m:",
    "mov x0, #0",           // i0 = 0
    "mov x1, x19",          // ap0 = a_pack
    "mov x15, x23",         // c_row0_base = c
    "cmp x24, #32",
    "b.lo Lfp_m16_check",

    // Phase B: 32x32 FMOPA blocks (2x2 ZA tiles, 2 halves of 32 cols each)
    "Lfp_m32_loop:",
    "add x2, x1, x14",      // ap1 = ap0 + k * 64 bytes
    "mov x3, #0",           // half_col_off = 0 (then 32)

    "Lfp_m32_half:",
    "add x8, x27, x3",      // j_half = j0 + half_col_off
    "whilelo p6.s, x8, x26",
    "add x11, x8, #16",
    "whilelo p7.s, x11, x26",

    "zero {{za}}",
    "mov x4, x1",           // a0_ptr = ap0
    "mov x5, x2",           // a1_ptr = ap1
    "add x6, x22, x3, lsl #2", // b_ptr = b_f32 + half_col_off * 4
    "mov x7, x25",          // p_rem = k
    "cmp x7, #2",
    "b.lo Lfp_m32_p_tail",

    "Lfp_m32_p2:",
    "ld1w {{z0.s}}, p0/z, [x4]",
    "ld1w {{z1.s}}, p0/z, [x5]",
    "ld1w {{z2.s}}, p0/z, [x6]",
    "ld1w {{z3.s}}, p0/z, [x6, #1, mul vl]",
    "ld1w {{z4.s}}, p0/z, [x4, #1, mul vl]",
    "ld1w {{z5.s}}, p0/z, [x5, #1, mul vl]",
    "ld1w {{z6.s}}, p0/z, [x6, #4, mul vl]",
    "ld1w {{z7.s}}, p0/z, [x6, #5, mul vl]",
    "add x4, x4, #128",
    "add x5, x5, #128",
    "add x6, x6, #512",

    "fmopa za0.s, p0/m, p6/m, z0.s, z2.s",
    "fmopa za1.s, p0/m, p7/m, z0.s, z3.s",
    "fmopa za2.s, p0/m, p6/m, z1.s, z2.s",
    "fmopa za3.s, p0/m, p7/m, z1.s, z3.s",

    "fmopa za0.s, p0/m, p6/m, z4.s, z6.s",
    "fmopa za1.s, p0/m, p7/m, z4.s, z7.s",
    "fmopa za2.s, p0/m, p6/m, z5.s, z6.s",
    "fmopa za3.s, p0/m, p7/m, z5.s, z7.s",

    "sub x7, x7, #2",
    "cmp x7, #2",
    "b.hs Lfp_m32_p2",

    "Lfp_m32_p_tail:",
    "cbz x7, Lfp_m32_store",
    "ld1w {{z0.s}}, p0/z, [x4]",
    "ld1w {{z1.s}}, p0/z, [x5]",
    "ld1w {{z2.s}}, p0/z, [x6]",
    "ld1w {{z3.s}}, p0/z, [x6, #1, mul vl]",
    "fmopa za0.s, p0/m, p6/m, z0.s, z2.s",
    "fmopa za1.s, p0/m, p7/m, z0.s, z3.s",
    "fmopa za2.s, p0/m, p6/m, z1.s, z2.s",
    "fmopa za3.s, p0/m, p7/m, z1.s, z3.s",

    "Lfp_m32_store:",
    "add x9, x15, x8, lsl #2",    // c_row0 = c_row0_base + j_half * 4
    "add x10, x9, x13, lsl #4",   // c_row1 = c_row0 + 16 * c_row_stride
    "mov x12, #0",
    "Lfp_m32_row_loop:",
    "mova z0.s, p0/m, za0h.s[w12, 0]",
    "mova z1.s, p0/m, za1h.s[w12, 0]",
    "mova z2.s, p0/m, za2h.s[w12, 0]",
    "mova z3.s, p0/m, za3h.s[w12, 0]",
    "ld1w {{z4.s}}, p6/z, [x9]",
    "ld1w {{z5.s}}, p7/z, [x9, #1, mul vl]",
    "ld1w {{z6.s}}, p6/z, [x10]",
    "ld1w {{z7.s}}, p7/z, [x10, #1, mul vl]",
    "fadd z4.s, z4.s, z0.s",
    "fadd z5.s, z5.s, z1.s",
    "fadd z6.s, z6.s, z2.s",
    "fadd z7.s, z7.s, z3.s",
    "st1w {{z4.s}}, p6, [x9]",
    "st1w {{z5.s}}, p7, [x9, #1, mul vl]",
    "st1w {{z6.s}}, p6, [x10]",
    "st1w {{z7.s}}, p7, [x10, #1, mul vl]",
    "add x9, x9, x13",
    "add x10, x10, x13",
    "add x12, x12, #1",
    "cmp x12, #16",
    "b.lo Lfp_m32_row_loop",

    // Second half (j0 + 32) if not already done and j0 + 32 < n
    "cbnz x3, Lfp_m32_next",
    "mov x3, #32",
    "add x8, x27, #32",
    "cmp x8, x26",
    "b.lo Lfp_m32_half",

    "Lfp_m32_next:",
    "add x0, x0, #32",
    "add x1, x1, x14, lsl #1",    // ap0 += 2 * a_tile_stride
    "add x15, x15, x13, lsl #5",  // c_row0_base += 32 * c_row_stride
    "add x11, x0, #32",
    "cmp x11, x24",
    "b.ls Lfp_m32_loop",

    // Phase C: remaining 1..31 rows in 16x64 FMOPA blocks
    "Lfp_m16_check:",
    "cmp x0, x24",
    "b.hs Lfp_next_panel",

    "Lfp_m16_loop:",
    "sub x11, x24, x0",           // rem = min(m - i0, 16)
    "mov x12, #16",
    "cmp x11, #16",
    "csel x11, x11, x12, lo",
    "whilelo p6.s, xzr, x11",     // pm = 0..rem

    "zero {{za}}",
    "mov x4, x1",                 // a0_ptr = ap0
    "mov x6, x22",                // b_ptr = b_f32
    "mov x7, x25",                // p_rem = k
    "cmp x7, #2",
    "b.lo Lfp_m16_p_tail",

    "Lfp_m16_p2:",
    "ld1w {{z0.s}}, p0/z, [x4]",
    "ld1w {{z1.s}}, p0/z, [x6]",
    "ld1w {{z2.s}}, p0/z, [x6, #1, mul vl]",
    "ld1w {{z3.s}}, p0/z, [x6, #2, mul vl]",
    "ld1w {{z4.s}}, p0/z, [x6, #3, mul vl]",
    "ld1w {{z5.s}}, p0/z, [x4, #1, mul vl]",
    "ld1w {{z6.s}}, p0/z, [x6, #4, mul vl]",
    "ld1w {{z7.s}}, p0/z, [x6, #5, mul vl]",
    "ld1w {{z8.s}}, p0/z, [x6, #6, mul vl]",
    "ld1w {{z9.s}}, p0/z, [x6, #7, mul vl]",
    "add x4, x4, #128",
    "add x6, x6, #512",

    "fmopa za0.s, p6/m, p1/m, z0.s, z1.s",
    "fmopa za1.s, p6/m, p2/m, z0.s, z2.s",
    "fmopa za2.s, p6/m, p3/m, z0.s, z3.s",
    "fmopa za3.s, p6/m, p4/m, z0.s, z4.s",

    "fmopa za0.s, p6/m, p1/m, z5.s, z6.s",
    "fmopa za1.s, p6/m, p2/m, z5.s, z7.s",
    "fmopa za2.s, p6/m, p3/m, z5.s, z8.s",
    "fmopa za3.s, p6/m, p4/m, z5.s, z9.s",

    "sub x7, x7, #2",
    "cmp x7, #2",
    "b.hs Lfp_m16_p2",

    "Lfp_m16_p_tail:",
    "cbz x7, Lfp_m16_store",
    "ld1w {{z0.s}}, p0/z, [x4]",
    "ld1w {{z1.s}}, p0/z, [x6]",
    "ld1w {{z2.s}}, p0/z, [x6, #1, mul vl]",
    "ld1w {{z3.s}}, p0/z, [x6, #2, mul vl]",
    "ld1w {{z4.s}}, p0/z, [x6, #3, mul vl]",
    "fmopa za0.s, p6/m, p1/m, z0.s, z1.s",
    "fmopa za1.s, p6/m, p2/m, z0.s, z2.s",
    "fmopa za2.s, p6/m, p3/m, z0.s, z3.s",
    "fmopa za3.s, p6/m, p4/m, z0.s, z4.s",

    "Lfp_m16_store:",
    "add x9, x15, x27, lsl #2",   // c_row = c_row0_base + j0 * 4
    "mov x12, #0",
    "Lfp_m16_row_loop:",
    "mova z0.s, p0/m, za0h.s[w12, 0]",
    "mova z1.s, p0/m, za1h.s[w12, 0]",
    "mova z2.s, p0/m, za2h.s[w12, 0]",
    "mova z3.s, p0/m, za3h.s[w12, 0]",
    "ld1w {{z4.s}}, p1/z, [x9]",
    "ld1w {{z5.s}}, p2/z, [x9, #1, mul vl]",
    "ld1w {{z6.s}}, p3/z, [x9, #2, mul vl]",
    "ld1w {{z7.s}}, p4/z, [x9, #3, mul vl]",
    "fadd z4.s, z4.s, z0.s",
    "fadd z5.s, z5.s, z1.s",
    "fadd z6.s, z6.s, z2.s",
    "fadd z7.s, z7.s, z3.s",
    "st1w {{z4.s}}, p1, [x9]",
    "st1w {{z5.s}}, p2, [x9, #1, mul vl]",
    "st1w {{z6.s}}, p3, [x9, #2, mul vl]",
    "st1w {{z7.s}}, p4, [x9, #3, mul vl]",
    "add x9, x9, x13",
    "add x12, x12, #1",
    "cmp x12, x11",
    "b.lo Lfp_m16_row_loop",

    "add x0, x0, #16",
    "cmp x0, x24",
    "b.hs Lfp_next_panel",
    "add x1, x1, x14",            // ap0 += a_tile_stride
    "add x15, x15, x13, lsl #4",  // c_row0_base += 16 * c_row_stride
    "b Lfp_m16_loop",

    "Lfp_next_panel:",
    "add x27, x27, #64",
    "cmp x27, x28",
    "b.lo Lfp_panel_loop",

    "smstop",
    "mov x0, #0",
    "b Lfp_epilogue",

    "Lfp_err_tpidr2:",
    "mov x0, #1",
    "b Lfp_epilogue",

    "Lfp_err_svl:",
    "mov x0, #2",

    "Lfp_epilogue:",
    "ldp x29, x30, [sp, #144]",
    "ldp x27, x28, [sp, #128]",
    "ldp x25, x26, [sp, #112]",
    "ldp x23, x24, [sp, #96]",
    "ldp x21, x22, [sp, #80]",
    "ldp x19, x20, [sp, #64]",
    "ldp d14, d15, [sp, #48]",
    "ldp d12, d13, [sp, #32]",
    "ldp d10, d11, [sp, #16]",
    "ldp d8,  d9,  [sp], #160",
    ".cfi_def_cfa sp, 0",
    ".cfi_restore x30",
    ".cfi_restore x29",
    ".cfi_restore x28",
    ".cfi_restore x27",
    ".cfi_restore x26",
    ".cfi_restore x25",
    ".cfi_restore x24",
    ".cfi_restore x23",
    ".cfi_restore x22",
    ".cfi_restore x21",
    ".cfi_restore x20",
    ".cfi_restore x19",
    ".cfi_restore d15",
    ".cfi_restore d14",
    ".cfi_restore d13",
    ".cfi_restore d12",
    ".cfi_restore d11",
    ".cfi_restore d10",
    ".cfi_restore d9",
    ".cfi_restore d8",
    "ret",
    ".cfi_endproc",
);

#[cfg(test)]
pub(super) mod test_hooks {
    use super::*;

    extern "C" {
        fn shanjie_sme_test_set_tpidr2(val: u64);
    }

    std::arch::global_asm!(
        ".arch armv8.7-a+sme2",
        ".text",
        ".private_extern _shanjie_sme_test_set_tpidr2",
        ".p2align 2",
        "_shanjie_sme_test_set_tpidr2:",
        ".cfi_startproc",
        "msr TPIDR2_EL0, x0",
        "ret",
        ".cfi_endproc",
    );

    /// RAII guard that temporarily sets `TPIDR2_EL0` to a valid zero-slice lazy-save descriptor
    /// on the heap (safe even if inspected), then restores `TPIDR2_EL0 = 0` on drop.
    struct Tpidr2Guard {
        _block: Box<[u64; 2]>,
    }

    impl Tpidr2Guard {
        fn activate() -> Self {
            assert!(sme_available(), "TPIDR2_EL0 test requires FEAT_SME");
            // AArch64 SME ABI tpidr2_block: { za_save_buffer: ptr, num_za_save_slices: u16 = 0 }.
            let block = Box::new([0u64, 0u64]);
            let ptr = block.as_ptr() as u64;
            assert_ne!(ptr, 0);
            // SAFETY: `FEAT_SME` is active; writing a valid non-zero pointer (with 0 slices)
            // to EL0-accessible `TPIDR2_EL0` is safe and reverted unconditionally in `Drop`.
            unsafe { shanjie_sme_test_set_tpidr2(ptr) };
            Self { _block: block }
        }
    }

    impl Drop for Tpidr2Guard {
        fn drop(&mut self) {
            // SAFETY: resets `TPIDR2_EL0` to 0 on the same thread.
            unsafe { shanjie_sme_test_set_tpidr2(0) };
        }
    }

    /// Runs `f` with `TPIDR2_EL0` set to a valid zero-slice lazy-save descriptor, then resets it to 0.
    pub(in super::super) fn with_tpidr2_nonzero<R>(f: impl FnOnce() -> R) -> R {
        let _guard = Tpidr2Guard::activate();
        f()
    }

    /// Verifies that every SME assembly entry point checks `TPIDR2_EL0 != 0` and returns
    /// `SmeStatus::Tpidr2NonZero` (code `1`) without entering streaming mode or modifying `c`.
    pub(in super::super) fn verify_tpidr2_nonzero_returns_error() {
        let _guard = Tpidr2Guard::activate();
        let a1 = [1.0f32; 4];
        let a2 = [1.0f32; 8];
        let a32 = [1.0f32; 32 * 4];
        let panel = vec![1u8; 64 * 4];
        let scales = [1.0f32; 5];
        let raw = vec![1u8; 5 * 4];
        let f32b = [1.0f32; 5 * 4];

        let mut c1 = [42.0f32; 5];
        assert_eq!(gemm_q8_panel(&a1, &panel, &scales, &mut c1, (1, 4, 5)), SmeStatus::Tpidr2NonZero);
        assert_eq!(c1, [42.0f32; 5], "c must be untouched on TPIDR2 error (m=1)");

        let mut c2 = [42.0f32; 10];
        assert_eq!(gemm_q8_panel(&a2, &panel, &scales, &mut c2, (2, 4, 5)), SmeStatus::Tpidr2NonZero);
        assert_eq!(c2, [42.0f32; 10], "c must be untouched on TPIDR2 error (m=2)");

        let mut c32 = [42.0f32; 32 * 5];
        assert_eq!(gemm_q8_panel(&a32, &panel, &scales, &mut c32, (32, 4, 5)), SmeStatus::Tpidr2NonZero);
        assert!(c32.iter().all(|&x| x == 42.0), "c must be untouched on TPIDR2 error (m=32)");

        let mut cd = [42.0f32; 10];
        assert_eq!(gemm_q8_direct(&a2, &raw, 0, &scales, &mut cd, (2, 4, 5)), SmeStatus::Tpidr2NonZero);
        assert_eq!(cd, [42.0f32; 10], "c must be untouched on TPIDR2 error (direct)");

        let mut cf = [42.0f32; 10];
        assert_eq!(gemm_f32_trans_b(&a2, &f32b, &mut cf, (2, 4, 5)), SmeStatus::Tpidr2NonZero);
        assert_eq!(cf, [42.0f32; 10], "c must be untouched on TPIDR2 error (f32)");
    }

    /// Verifies that callee-saved `d8-d15` bit patterns are preserved identically across all three
    /// SME assembly entry points (both normal exit after `smstop` and early error exit).
    pub(in super::super) fn verify_d8_d15_preserved() {
        assert!(sme_available());
        let expected: [u64; 8] = [
            0x3ff1_2345_6789_abcd,
            0x4002_3456_789a_bcde,
            0x4013_4567_89ab_cdef,
            0x4024_5678_9abc_def0,
            0xbff5_6789_abcd_ef01,
            0xc006_789a_bcde_f012,
            0xc017_89ab_cdef_0123,
            0xc028_9abc_def0_1234,
        ];

        // Loads `expected` into d8-d15, calls `fn_ptr(arg)`, and reads d8-d15 back into `after`.
        unsafe fn call_checking_d8_d15(
            fn_ptr: usize,
            arg: usize,
            expected: &[u64; 8],
        ) -> (u64, [u64; 8]) {
            let mut after = [0u64; 8];
            let rc: u64;
            // SAFETY: Caller provides a valid AAPCS64 C function pointer and arg. Caller's d8-d15
            // and `after` pointer are saved on an 80-byte 16-byte-aligned stack frame across `blr`.
            unsafe {
                std::arch::asm!(
                    "stp d8,  d9,  [sp, #-80]!",
                    "stp d10, d11, [sp, #16]",
                    "stp d12, d13, [sp, #32]",
                    "stp d14, d15, [sp, #48]",
                    "str x10, [sp, #64]",
                    "ldp d8,  d9,  [x11, #0]",
                    "ldp d10, d11, [x11, #16]",
                    "ldp d12, d13, [x11, #32]",
                    "ldp d14, d15, [x11, #48]",
                    "blr x9",
                    "ldr x10, [sp, #64]",
                    "stp d8,  d9,  [x10, #0]",
                    "stp d10, d11, [x10, #16]",
                    "stp d12, d13, [x10, #32]",
                    "stp d14, d15, [x10, #48]",
                    "ldp d14, d15, [sp, #48]",
                    "ldp d12, d13, [sp, #32]",
                    "ldp d10, d11, [sp, #16]",
                    "ldp d8,  d9,  [sp], #80",
                    inout("x0") arg => rc,
                    in("x9") fn_ptr,
                    in("x10") after.as_mut_ptr(),
                    in("x11") expected.as_ptr(),
                    clobber_abi("C"),
                );
            }
            (rc, after)
        }

        let k = 5usize;
        let n = 67usize;
        let n_pad = 128usize;
        let panel = vec![3u8; n_pad * k];
        let scales = vec![0.25f32; n];

        // 1. m=1 normal
        let a1 = vec![1.5f32; k];
        let mut c1 = vec![0.0f32; n];
        let args1 = Q8M1Args {
            a: a1.as_ptr(),
            panel: panel.as_ptr(),
            scales: scales.as_ptr(),
            c: c1.as_mut_ptr(),
            k,
            n,
            n_pad,
        };
        let (rc, after) = unsafe {
            call_checking_d8_d15(
                shanjie_sme_q8_m1 as *const () as usize,
                &args1 as *const _ as usize,
                &expected,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(after, expected, "d8-d15 clobbered in shanjie_sme_q8_m1");

        // 2. small m normal
        let a_sm = pack_a_16(&vec![1.5f32; 3 * k], 3, k);
        let mut c_sm = vec![0.0f32; 3 * n];
        let args_sm = Q8SmallArgs {
            a_pack: a_sm.as_ptr(),
            panel: panel.as_ptr(),
            scales: scales.as_ptr(),
            c: c_sm.as_mut_ptr(),
            m: 3,
            k,
            n,
            n_pad,
        };
        let (rc, after) = unsafe {
            call_checking_d8_d15(
                shanjie_sme_q8_small_m as *const () as usize,
                &args_sm as *const _ as usize,
                &expected,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(after, expected, "d8-d15 clobbered in shanjie_sme_q8_small_m");

        // 3. panel_fmopa (m=35) normal
        let a_lg = pack_a_16(&vec![1.5f32; 35 * k], 35, k);
        let mut b_scr = vec![0.0f32; k * PANEL_COLS];
        let mut c_lg = vec![0.0f32; 35 * n];
        let args_lg = PanelFmopaArgs {
            a_pack: a_lg.as_ptr(),
            panel_q8: panel.as_ptr(),
            scales: scales.as_ptr(),
            b_f32: b_scr.as_mut_ptr(),
            c: c_lg.as_mut_ptr(),
            m: 35,
            k,
            n,
            n_pad,
            j0_start: 0,
        };
        let (rc, after) = unsafe {
            call_checking_d8_d15(
                shanjie_sme_panel_fmopa as *const () as usize,
                &args_lg as *const _ as usize,
                &expected,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(after, expected, "d8-d15 clobbered in shanjie_sme_panel_fmopa");

        // 4. Early error return (TPIDR2 != 0) on all 3 entry points
        {
            let _guard = Tpidr2Guard::activate();
            for (name, fptr, aptr) in [
                ("q8_m1", shanjie_sme_q8_m1 as *const () as usize, &args1 as *const _ as usize),
                ("q8_small_m", shanjie_sme_q8_small_m as *const () as usize, &args_sm as *const _ as usize),
                ("panel_fmopa", shanjie_sme_panel_fmopa as *const () as usize, &args_lg as *const _ as usize),
            ] {
                let (rc, after) = unsafe { call_checking_d8_d15(fptr, aptr, &expected) };
                assert_eq!(rc, 1, "{name} expected TPIDR2 error code 1");
                assert_eq!(after, expected, "d8-d15 clobbered on TPIDR2 error in {name}");
            }
        }
    }
}
