//! Zero-dependency pure-Rust RFC 8032 strict Ed25519 verification and FIPS 180-4 SHA-512 (WIN-W9 §1.2, W9-ED-01..06).
//!
//! Security properties:
//! - Strictly verify-only public API: only `verify(pk, msg, sig) -> bool` is exported (no signing or private-key code
//!   exists outside `#[cfg(test)]`, W9-ED-06).
//! - 5×51-bit `u64`/`u128` field arithmetic over `GF(2^255 - 19)` with explicit carry propagation and branchless final
//!   canonical reduction to `[0, p - 1]` (W9-ED-01).
//! - Complete unified extended twisted Edwards coordinates `(X:Y:Z:T)` with zero exceptional cases (W9-ED-01).
//! - Strict `verify_strict` semantics (W9-ED-01, W9-ED-02):
//!   1. Rejects `S >= L` (including `S == L` and non-zero top 4 bits).
//!   2. Canonical point decoding for both `A` and `R`: rejects `y >= 2^255 - 19`, off-curve points, and `x == 0 && sign == 1`.
//!   3. Rejects all 8 small-order torsion points for both `A` and `R` via `[8]A != identity` and `[8]R != identity`.
//!   4. Checks the cofactorless equation `([S]B - [k]A).to_bytes() == R_bytes` (rejects mixed-order `R + T` malleability).
//! - Pure-Rust FIPS 180-4 SHA-512 using `u128` bit length and `rem >= 112` second-block padding (W9-ED-03).

const MASK51: u64 = (1u64 << 51) - 1;

// ---- FIPS 180-4 SHA-512 (private) ----

const SHA512_IV: [u64; 8] = [
    0x6a09_e667_f3bc_c908,
    0xbb67_ae85_84ca_a73b,
    0x3c6e_f372_fe94_f82b,
    0xa54f_f53a_5f1d_36f1,
    0x510e_527f_ade6_82d1,
    0x9b05_688c_2b3e_6c1f,
    0x1f83_d9ab_fb41_bd6b,
    0x5be0_cd19_137e_2179,
];

const SHA512_K: [u64; 80] = [
    0x428a_2f98_d728_ae22, 0x7137_4491_23ef_65cd, 0xb5c0_fbcf_ec4d_3b2f, 0xe9b5_dba5_8189_dbbc,
    0x3956_c25b_f348_b538, 0x59f1_11f1_b605_d019, 0x923f_82a4_af19_4f9b, 0xab1c_5ed5_da6d_8118,
    0xd807_aa98_a303_0242, 0x1283_5b01_4570_6fbe, 0x2431_85be_4ee4_b28c, 0x550c_7dc3_d5ff_b4e2,
    0x72be_5d74_f27b_896f, 0x80de_b1fe_3b16_96b1, 0x9bdc_06a7_25c7_1235, 0xc19b_f174_cf69_2694,
    0xe49b_69c1_9ef1_4ad2, 0xefbe_4786_384f_25e3, 0x0fc1_9dc6_8b8c_d5b5, 0x240c_a1cc_77ac_9c65,
    0x2de9_2c6f_592b_0275, 0x4a74_84aa_6ea6_e483, 0x5cb0_a9dc_bd41_fbd4, 0x76f9_88da_8311_53b5,
    0x983e_5152_ee66_dfab, 0xa831_c66d_2db4_3210, 0xb003_27c8_98fb_213f, 0xbf59_7fc7_beef_0ee4,
    0xc6e0_0bf3_3da8_8fc2, 0xd5a7_9147_930a_a725, 0x06ca_6351_e003_826f, 0x1429_2967_0a0e_6e70,
    0x27b7_0a85_46d2_2ffc, 0x2e1b_2138_5c26_c926, 0x4d2c_6dfc_5ac4_2aed, 0x5338_0d13_9d95_b3df,
    0x650a_7354_8baf_63de, 0x766a_0abb_3c77_b2a8, 0x81c2_c92e_47ed_aee6, 0x9272_2c85_1482_353b,
    0xa2bf_e8a1_4cf1_0364, 0xa81a_664b_bc42_3001, 0xc24b_8b70_d0f8_9791, 0xc76c_51a3_0654_be30,
    0xd192_e819_d6ef_5218, 0xd699_0624_5565_a910, 0xf40e_3585_5771_202a, 0x106a_a070_32bb_d1b8,
    0x19a4_c116_b8d2_d0c8, 0x1e37_6c08_5141_ab53, 0x2748_774c_df8e_eb99, 0x34b0_bcb5_e19b_48a8,
    0x391c_0cb3_c5c9_5a63, 0x4ed8_aa4a_e341_8acb, 0x5b9c_ca4f_7763_e373, 0x682e_6ff3_d6b2_b8a3,
    0x748f_82ee_5def_b2fc, 0x78a5_636f_4317_2f60, 0x84c8_7814_a1f0_ab72, 0x8cc7_0208_1a64_39ec,
    0x90be_fffa_2363_1e28, 0xa450_6ceb_de82_bde9, 0xbef9_a3f7_b2c6_7915, 0xc671_78f2_e372_532b,
    0xca27_3ece_ea26_619c, 0xd186_b8c7_21c0_c207, 0xeada_7dd6_cde0_eb1e, 0xf57d_4f7f_ee6e_d178,
    0x06f0_67aa_7217_6fba, 0x0a63_7dc5_a2c8_98a6, 0x113f_9804_bef9_0dae, 0x1b71_0b35_131c_471b,
    0x28db_77f5_2304_7d84, 0x32ca_ab7b_40c7_2493, 0x3c9e_be0a_15c9_bebc, 0x431d_67c4_9c10_0d4c,
    0x4cc5_d4be_cb3e_42b6, 0x597f_299c_fc65_7e2a, 0x5fcb_6fab_3ad6_faec, 0x6c44_198c_4a47_5817,
];

struct Sha512 {
    state: [u64; 8],
    buf: [u8; 128],
    buf_len: usize,
    total_len: u128,
}

impl Sha512 {
    fn new() -> Self {
        Self {
            state: SHA512_IV,
            buf: [0u8; 128],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn compress(state: &mut [u64; 8], block: &[u8; 128]) {
        let mut w = [0u64; 80];
        for i in 0..16 {
            let o = i * 8;
            w[i] = u64::from_be_bytes([
                block[o],
                block[o + 1],
                block[o + 2],
                block[o + 3],
                block[o + 4],
                block[o + 5],
                block[o + 6],
                block[o + 7],
            ]);
        }
        for i in 16..80 {
            let s0 = w[i - 15].rotate_right(1) ^ w[i - 15].rotate_right(8) ^ (w[i - 15] >> 7);
            let s1 = w[i - 2].rotate_right(19) ^ w[i - 2].rotate_right(61) ^ (w[i - 2] >> 6);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for i in 0..80 {
            let s1 = e.rotate_right(14) ^ e.rotate_right(18) ^ e.rotate_right(41);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(SHA512_K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(28) ^ a.rotate_right(34) ^ a.rotate_right(39);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }

        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u128);
        if self.buf_len > 0 {
            let take = (128 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 128 {
                let block = self.buf;
                Self::compress(&mut self.state, &block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 128 {
            let block: &[u8; 128] = data[..128].try_into().unwrap();
            Self::compress(&mut self.state, block);
            data = &data[128..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finalize(mut self) -> [u8; 64] {
        let bit_len = self.total_len.wrapping_mul(8);
        let rem = self.buf_len;
        self.buf[rem] = 0x80;
        if rem >= 112 {
            for b in &mut self.buf[rem + 1..128] {
                *b = 0;
            }
            let block = self.buf;
            Self::compress(&mut self.state, &block);
            self.buf = [0u8; 128];
        } else {
            for b in &mut self.buf[rem + 1..112] {
                *b = 0;
            }
        }
        self.buf[112..128].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        Self::compress(&mut self.state, &block);

        let mut out = [0u8; 64];
        for (i, &word) in self.state.iter().enumerate() {
            out[i * 8..(i + 1) * 8].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

fn sha512_3(a: &[u8], b: &[u8], c: &[u8]) -> [u8; 64] {
    let mut h = Sha512::new();
    h.update(a);
    h.update(b);
    h.update(c);
    h.finalize()
}

// ---- GF(2^255 - 19) in 5×51-bit limbs ----

#[derive(Clone, Copy)]
struct Fe([u64; 5]);

impl Fe {
    const ZERO: Self = Self([0, 0, 0, 0, 0]);
    const ONE: Self = Self([1, 0, 0, 0, 0]);
    /// `d = -121665 / 121666 mod p`.
    const D: Self = Self([
        0x34dca_1359_78a3,
        0x1a828_3b15_6ebd,
        0x5e7a2_6001_c029,
        0x739c6_63a0_3cbb,
        0x52036_cee2_b6ff,
    ]);
    /// `2 * d mod p`.
    const D2: Self = Self([
        0x69b94_26b2_f159,
        0x35050_762a_dd7a,
        0x3cf44_c003_8052,
        0x6738c_c740_7977,
        0x2406d_9dc5_6dff,
    ]);
    /// `sqrt(-1) = 2^((p - 1) / 4) mod p`.
    const SQRT_M1: Self = Self([
        0x61b27_4a0e_a0b0,
        0x0d5a5_fc8f_189d,
        0x7ef5e_9cbd_0c60,
        0x78595_a680_4c9e,
        0x2b832_4804_fc1d,
    ]);

    /// Canonical decoding of a 255-bit field element plus sign bit (bit 255).
    /// Strictly rejects `y >= 2^255 - 19` (W9-ED-01).
    fn from_bytes_canonical(b: &[u8; 32]) -> Option<(Self, u8)> {
        let sign = (b[31] >> 7) & 1;
        let mut raw = *b;
        raw[31] &= 0x7F;
        let w0 = u64::from_le_bytes(raw[0..8].try_into().unwrap());
        let w1 = u64::from_le_bytes(raw[8..16].try_into().unwrap());
        let w2 = u64::from_le_bytes(raw[16..24].try_into().unwrap());
        let w3 = u64::from_le_bytes(raw[24..32].try_into().unwrap());
        if w3 == 0x7FFF_FFFF_FFFF_FFFF && w2 == u64::MAX && w1 == u64::MAX && w0 >= 0xFFFF_FFFF_FFFF_FFED {
            return None;
        }
        let l0 = w0 & MASK51;
        let l1 = ((w0 >> 51) | (w1 << 13)) & MASK51;
        let l2 = ((w1 >> 38) | (w2 << 26)) & MASK51;
        let l3 = ((w2 >> 25) | (w3 << 39)) & MASK51;
        let l4 = (w3 >> 12) & MASK51;
        Some((Self([l0, l1, l2, l3, l4]), sign))
    }

    #[inline]
    fn reduce_u64(mut h: [u64; 5]) -> Self {
        let mut c = h[0] >> 51;
        h[0] &= MASK51;
        h[1] += c;
        c = h[1] >> 51;
        h[1] &= MASK51;
        h[2] += c;
        c = h[2] >> 51;
        h[2] &= MASK51;
        h[3] += c;
        c = h[3] >> 51;
        h[3] &= MASK51;
        h[4] += c;
        c = h[4] >> 51;
        h[4] &= MASK51;
        h[0] += c * 19;
        c = h[0] >> 51;
        h[0] &= MASK51;
        h[1] += c;
        c = h[1] >> 51;
        h[1] &= MASK51;
        h[2] += c;
        Self(h)
    }

    #[inline]
    fn add(self, rhs: Self) -> Self {
        Self::reduce_u64([
            self.0[0] + rhs.0[0],
            self.0[1] + rhs.0[1],
            self.0[2] + rhs.0[2],
            self.0[3] + rhs.0[3],
            self.0[4] + rhs.0[4],
        ])
    }

    #[inline]
    fn sub(self, rhs: Self) -> Self {
        // Add 2p before subtracting so every limb stays strictly non-negative (inputs < 2^51).
        const TWO_P0: u64 = 2 * (MASK51 - 18); // 2 * (2^51 - 19)
        const TWO_PI: u64 = 2 * MASK51; // 2 * (2^51 - 1)
        Self::reduce_u64([
            (self.0[0] + TWO_P0) - rhs.0[0],
            (self.0[1] + TWO_PI) - rhs.0[1],
            (self.0[2] + TWO_PI) - rhs.0[2],
            (self.0[3] + TWO_PI) - rhs.0[3],
            (self.0[4] + TWO_PI) - rhs.0[4],
        ])
    }

    #[inline]
    fn neg(self) -> Self {
        Self::ZERO.sub(self)
    }

    #[inline]
    fn mul(self, rhs: Self) -> Self {
        let a = [self.0[0] as u128, self.0[1] as u128, self.0[2] as u128, self.0[3] as u128, self.0[4] as u128];
        let b = [rhs.0[0] as u128, rhs.0[1] as u128, rhs.0[2] as u128, rhs.0[3] as u128, rhs.0[4] as u128];
        let b19 = [b[1] * 19, b[2] * 19, b[3] * 19, b[4] * 19];

        let mut t0 = a[0] * b[0] + a[1] * b19[3] + a[2] * b19[2] + a[3] * b19[1] + a[4] * b19[0];
        let mut t1 = a[0] * b[1] + a[1] * b[0] + a[2] * b19[3] + a[3] * b19[2] + a[4] * b19[1];
        let mut t2 = a[0] * b[2] + a[1] * b[1] + a[2] * b[0] + a[3] * b19[3] + a[4] * b19[2];
        let mut t3 = a[0] * b[3] + a[1] * b[2] + a[2] * b[1] + a[3] * b[0] + a[4] * b19[3];
        let mut t4 = a[0] * b[4] + a[1] * b[3] + a[2] * b[2] + a[3] * b[1] + a[4] * b[0];

        const M: u128 = MASK51 as u128;
        let mut c = t0 >> 51;
        t0 &= M;
        t1 += c;
        c = t1 >> 51;
        t1 &= M;
        t2 += c;
        c = t2 >> 51;
        t2 &= M;
        t3 += c;
        c = t3 >> 51;
        t3 &= M;
        t4 += c;
        c = t4 >> 51;
        t4 &= M;
        t0 += c * 19;
        c = t0 >> 51;
        t0 &= M;
        t1 += c;
        c = t1 >> 51;
        t1 &= M;
        t2 += c;
        c = t2 >> 51;
        t2 &= M;
        t3 += c;

        Self([t0 as u64, t1 as u64, t2 as u64, t3 as u64, t4 as u64])
    }

    #[inline]
    fn square(self) -> Self {
        self.mul(self)
    }

    fn pow_2k(mut self, k: usize) -> Self {
        for _ in 0..k {
            self = self.square();
        }
        self
    }

    /// Computes `self^(2^252 - 3)` using standard addition chain.
    fn pow22523(self) -> Self {
        let t0 = self.square(); // 2
        let t1 = t0.pow_2k(2); // 8
        let t1 = self.mul(t1); // 9
        let t0 = t0.mul(t1); // 11
        let t0 = t0.square(); // 22
        let t0 = t1.mul(t0); // 31 = 2^5 - 1
        let t1 = t0.pow_2k(5);
        let t0 = t1.mul(t0); // 2^10 - 1
        let t1 = t0.pow_2k(10);
        let t1 = t1.mul(t0); // 2^20 - 1
        let t2 = t1.pow_2k(20);
        let t1 = t2.mul(t1); // 2^40 - 1
        let t1 = t1.pow_2k(10);
        let t0 = t1.mul(t0); // 2^50 - 1
        let t1 = t0.pow_2k(50);
        let t1 = t1.mul(t0); // 2^100 - 1
        let t2 = t1.pow_2k(100);
        let t1 = t2.mul(t1); // 2^200 - 1
        let t1 = t1.pow_2k(50);
        let t0 = t1.mul(t0); // 2^250 - 1
        let t0 = t0.pow_2k(2); // 2^252 - 4
        t0.mul(self) // 2^252 - 3
    }

    /// Computes multiplicative inverse `self^(p - 2) mod p`.
    fn invert(self) -> Self {
        let t0 = self.square(); // 2
        let t1 = t0.pow_2k(2); // 8
        let t1 = self.mul(t1); // 9
        let t0 = t0.mul(t1); // 11
        let t2 = t0.square(); // 22
        let t1 = t1.mul(t2); // 31 = 2^5 - 1
        let t2 = t1.pow_2k(5);
        let t1 = t2.mul(t1); // 2^10 - 1
        let t2 = t1.pow_2k(10);
        let t2 = t2.mul(t1); // 2^20 - 1
        let t3 = t2.pow_2k(20);
        let t2 = t3.mul(t2); // 2^40 - 1
        let t2 = t2.pow_2k(10);
        let t1 = t2.mul(t1); // 2^50 - 1
        let t2 = t1.pow_2k(50);
        let t2 = t2.mul(t1); // 2^100 - 1
        let t3 = t2.pow_2k(100);
        let t2 = t3.mul(t2); // 2^200 - 1
        let t2 = t2.pow_2k(50);
        let t1 = t2.mul(t1); // 2^250 - 1
        let t1 = t1.pow_2k(5); // 2^255 - 32
        t1.mul(t0) // 2^255 - 21 = p - 2
    }

    /// Branchless canonical reduction to `[0, p - 1]` and serialization to 32 little-endian bytes (W9-ED-01).
    fn to_bytes(self) -> [u8; 32] {
        let mut t = Self::reduce_u64(self.0).0;
        // Propagate one final full carry so every limb is strictly < 2^51.
        let mut c = t[0] >> 51;
        t[0] &= MASK51;
        t[1] += c;
        c = t[1] >> 51;
        t[1] &= MASK51;
        t[2] += c;
        c = t[2] >> 51;
        t[2] &= MASK51;
        t[3] += c;
        c = t[3] >> 51;
        t[3] &= MASK51;
        t[4] += c;
        c = t[4] >> 51;
        t[4] &= MASK51;
        t[0] += c * 19;
        c = t[0] >> 51;
        t[0] &= MASK51;
        t[1] += c;
        c = t[1] >> 51;
        t[1] &= MASK51;
        t[2] += c;
        c = t[2] >> 51;
        t[2] &= MASK51;
        t[3] += c;
        c = t[3] >> 51;
        t[3] &= MASK51;
        t[4] += c;

        // Branchless conditional subtraction of p = 2^255 - 19:
        // q = 1 iff t >= p, else 0.
        let mut q = (t[0] + 19) >> 51;
        q = (t[1] + q) >> 51;
        q = (t[2] + q) >> 51;
        q = (t[3] + q) >> 51;
        q = (t[4] + q) >> 51;

        t[0] += 19 * q;
        c = t[0] >> 51;
        t[0] &= MASK51;
        t[1] += c;
        c = t[1] >> 51;
        t[1] &= MASK51;
        t[2] += c;
        c = t[2] >> 51;
        t[2] &= MASK51;
        t[3] += c;
        c = t[3] >> 51;
        t[3] &= MASK51;
        t[4] += c;
        t[4] &= MASK51;

        let w0 = t[0] | (t[1] << 51);
        let w1 = (t[1] >> 13) | (t[2] << 38);
        let w2 = (t[2] >> 26) | (t[3] << 25);
        let w3 = (t[3] >> 39) | (t[4] << 12);

        let mut out = [0u8; 32];
        out[0..8].copy_from_slice(&w0.to_le_bytes());
        out[8..16].copy_from_slice(&w1.to_le_bytes());
        out[16..24].copy_from_slice(&w2.to_le_bytes());
        out[24..32].copy_from_slice(&w3.to_le_bytes());
        out
    }

    fn eq_canonical(self, rhs: Self) -> bool {
        self.to_bytes() == rhs.to_bytes()
    }
}

// ---- Extended Twisted Edwards Coordinates (X : Y : Z : T) ----

#[derive(Clone, Copy)]
struct ExtPoint {
    x: Fe,
    y: Fe,
    z: Fe,
    t: Fe,
}

impl ExtPoint {
    const IDENTITY: Self = Self {
        x: Fe::ZERO,
        y: Fe::ONE,
        z: Fe::ONE,
        t: Fe::ZERO,
    };

    const BASE: Self = Self {
        x: Fe([
            0x62d60_8f25_d51a,
            0x412a4_b4f6_592a,
            0x75b71_71a4_b31d,
            0x1ff60_5271_18fe,
            0x21693_6d3c_d6e5,
        ]),
        y: Fe([
            0x66666_6666_6658,
            0x4cccc_cccc_cccc,
            0x19999_9999_9999,
            0x33333_3333_3333,
            0x66666_6666_6666,
        ]),
        z: Fe::ONE,
        t: Fe([
            0x68ab3_a5b7_dda3,
            0x0eea2_a5ea_dbb,
            0x2af8d_f483_c27e,
            0x332b3_7527_4732,
            0x67875_f0fd_78b7,
        ]),
    };

    /// Complete unified point addition over extended twisted Edwards coordinates (RFC 8032 §5.1.4).
    /// Handles all cases without exceptions (including `P + P`, `P + (-P)`, and `P + IDENTITY`).
    fn add(&self, rhs: &Self) -> Self {
        let a = self.y.sub(self.x).mul(rhs.y.sub(rhs.x));
        let b = self.y.add(self.x).mul(rhs.y.add(rhs.x));
        let c = self.t.mul(Fe::D2).mul(rhs.t);
        let d = self.z.mul(rhs.z);
        let d = d.add(d);
        let e = b.sub(a);
        let f = d.sub(c);
        let g = d.add(c);
        let h = b.add(a);
        Self {
            x: e.mul(f),
            y: g.mul(h),
            z: f.mul(g),
            t: e.mul(h),
        }
    }

    fn double(&self) -> Self {
        let a = self.x.square();
        let b = self.y.square();
        let z2 = self.z.square();
        let c = z2.add(z2);
        let h = a.add(b);
        let e = h.sub(self.x.add(self.y).square());
        let g = a.sub(b);
        let f = c.add(g);
        Self {
            x: e.mul(f),
            y: g.mul(h),
            z: f.mul(g),
            t: e.mul(h),
        }
    }

    fn neg(&self) -> Self {
        Self {
            x: self.x.neg(),
            y: self.y,
            z: self.z,
            t: self.t.neg(),
        }
    }

    fn is_identity(&self) -> bool {
        self.x.eq_canonical(Fe::ZERO) && self.y.eq_canonical(self.z)
    }

    /// Returns `true` if `self` is one of the 8 low-order torsion points (`[8]P == identity`, W9-ED-02).
    fn is_small_order(&self) -> bool {
        self.double().double().double().is_identity()
    }

    /// Strict RFC 8032 §5.1.3 point decompression: rejects `y >= p`, off-curve points, and `x == 0 && sign == 1`.
    fn decompress(bytes: &[u8; 32]) -> Option<Self> {
        let (y, sign) = Fe::from_bytes_canonical(bytes)?;
        let y2 = y.square();
        let u = y2.sub(Fe::ONE);
        let v = Fe::D.mul(y2).add(Fe::ONE);
        let v3 = v.square().mul(v);
        let v7 = v3.square().mul(v);
        let uv7 = u.mul(v7);
        let mut x = u.mul(v3).mul(uv7.pow22523());

        let vx2 = v.mul(x.square());
        if !vx2.eq_canonical(u) {
            if vx2.eq_canonical(u.neg()) {
                x = x.mul(Fe::SQRT_M1);
            } else {
                return None;
            }
        }
        // Re-verify curve equation defensively.
        if !v.mul(x.square()).eq_canonical(u) {
            return None;
        }
        let x_bytes = x.to_bytes();
        if x_bytes == [0u8; 32] && sign == 1 {
            return None;
        }
        if (x_bytes[0] & 1) != sign {
            x = x.neg();
        }
        Some(Self {
            x,
            y,
            z: Fe::ONE,
            t: x.mul(y),
        })
    }

    fn compress(&self) -> [u8; 32] {
        let z_inv = self.z.invert();
        let x = self.x.mul(z_inv);
        let y = self.y.mul(z_inv);
        let mut out = y.to_bytes();
        out[31] |= (x.to_bytes()[0] & 1) << 7;
        out
    }

    fn scalar_mul(&self, scalar: &[u8; 32]) -> Self {
        let mut acc = Self::IDENTITY;
        let mut base = *self;
        for &byte in scalar {
            for bit in 0..8 {
                if (byte >> bit) & 1 == 1 {
                    acc = acc.add(&base);
                }
                base = base.double();
            }
        }
        acc
    }
}

// ---- Scalar arithmetic mod L ----

/// Group order `L = 2^252 + 27742317777372353535851937790883648493` in little-endian u64 limbs.
const L_LIMBS: [u64; 4] = [
    0x5812_631a_5cf5_d3ed,
    0x14de_f9de_a2f7_9cd6,
    0x0000_0000_0000_0000,
    0x1000_0000_0000_0000,
];

/// Group order `L` in little-endian bytes.
const L_BYTES: [u8; 32] = [
    0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde, 0x14,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10,
];

/// Strict check `s < L` (rejects `S == L`, `S > L`, and any top-4-bit overflow, W9-ED-01).
fn scalar_is_canonical(s: &[u8; 32]) -> bool {
    for i in (0..32).rev() {
        if s[i] < L_BYTES[i] {
            return true;
        }
        if s[i] > L_BYTES[i] {
            return false;
        }
    }
    false // s == L is rejected
}

fn ge_l(a: &[u64; 4]) -> bool {
    for i in (0..4).rev() {
        if a[i] > L_LIMBS[i] {
            return true;
        }
        if a[i] < L_LIMBS[i] {
            return false;
        }
    }
    true
}

fn sub_l(a: &mut [u64; 4]) {
    let mut borrow = 0u64;
    for i in 0..4 {
        let (d1, b1) = a[i].overflowing_sub(L_LIMBS[i]);
        let (d2, b2) = d1.overflowing_sub(borrow);
        a[i] = d2;
        borrow = u64::from(b1 || b2);
    }
}

/// Exact reduction of a 512-bit little-endian integer modulo `L`.
///
/// Invariant: `acc < L < 2^253`, so `(acc << 1) | bit < 2*L < 2^254 < 2^256` (zero overflow possible).
fn reduce_512_mod_l(hash: &[u8; 64]) -> [u8; 32] {
    let mut acc = [0u64; 4];
    for byte_idx in (0..64).rev() {
        let byte = hash[byte_idx];
        for bit_idx in (0..8).rev() {
            let bit = u64::from((byte >> bit_idx) & 1);
            let c0 = acc[0] >> 63;
            let c1 = acc[1] >> 63;
            let c2 = acc[2] >> 63;
            acc[0] = (acc[0] << 1) | bit;
            acc[1] = (acc[1] << 1) | c0;
            acc[2] = (acc[2] << 1) | c1;
            acc[3] = (acc[3] << 1) | c2;
            if ge_l(&acc) {
                sub_l(&mut acc);
            }
        }
    }
    let mut out = [0u8; 32];
    for i in 0..4 {
        out[i * 8..(i + 1) * 8].copy_from_slice(&acc[i].to_le_bytes());
    }
    out
}

/// Strictly verifies an RFC 8032 Ed25519 signature (`verify_strict`, W9-ED-01..02, W9-ED-06).
///
/// Rejects:
/// - `S >= L`
/// - Non-canonical `A` or `R` (`y >= p`, off-curve, `x == 0 && sign == 1`)
/// - Any of the 8 low-order torsion points as `A` or `R` (`[8]A == id` or `[8]R == id`)
/// - Mixed-order / cofactor-malleated signatures (enforces cofactorless `([S]B - [k]A).to_bytes() == R_bytes`).
pub fn verify(pk: &[u8; 32], msg: &[u8], sig: &[u8; 64]) -> bool {
    let r_bytes: [u8; 32] = sig[0..32].try_into().unwrap();
    let s_bytes: [u8; 32] = sig[32..64].try_into().unwrap();

    if !scalar_is_canonical(&s_bytes) {
        return false;
    }
    let Some(a_pt) = ExtPoint::decompress(pk) else {
        return false;
    };
    let Some(r_pt) = ExtPoint::decompress(&r_bytes) else {
        return false;
    };
    if a_pt.is_small_order() || r_pt.is_small_order() {
        return false;
    }

    let k = reduce_512_mod_l(&sha512_3(&r_bytes, pk, msg));
    let sb = ExtPoint::BASE.scalar_mul(&s_bytes);
    let neg_ka = a_pt.neg().scalar_mul(&k);
    let check = sb.add(&neg_ka);
    check.compress() == r_bytes
}

/// Test-only RFC 8032 §5.1.5–§5.1.6 key derivation and signing from a fixed 32-byte seed, so manifest tests sign their
/// own mutated bodies with a throwaway key (W9-ED-06: no signing code outside `#[cfg(test)]`).
#[cfg(test)]
pub(crate) fn test_sign(seed: &[u8; 32], msg: &[u8]) -> ([u8; 32], [u8; 64]) {
    // x * y mod L via schoolbook 32x32-byte product (fits 64 bytes) and the exact 512-bit reduction.
    let mul_add_mod_l = |x: &[u8; 32], y: &[u8; 32], z: &[u8; 32]| -> [u8; 32] {
        let mut acc = [0u8; 64];
        for i in 0..32 {
            let mut carry = 0u32;
            for j in 0..32 {
                let cur = u32::from(acc[i + j]) + u32::from(x[i]) * u32::from(y[j]) + carry;
                acc[i + j] = (cur & 0xFF) as u8;
                carry = cur >> 8;
            }
            acc[i + 32] = carry as u8;
        }
        let mut carry = 0u16;
        for (i, a) in acc.iter_mut().enumerate() {
            let s = u16::from(*a) + u16::from(if i < 32 { z[i] } else { 0 }) + carry;
            *a = (s & 0xFF) as u8;
            carry = s >> 8;
        }
        reduce_512_mod_l(&acc)
    };
    let h = sha512_3(seed, &[], &[]);
    let mut a: [u8; 32] = h[..32].try_into().unwrap();
    a[0] &= 248;
    a[31] &= 127;
    a[31] |= 64;
    let pk = ExtPoint::BASE.scalar_mul(&a).compress();
    let r = reduce_512_mod_l(&sha512_3(&h[32..], msg, &[]));
    let r_bytes = ExtPoint::BASE.scalar_mul(&r).compress();
    let k = reduce_512_mod_l(&sha512_3(&r_bytes, &pk, msg));
    let s = mul_add_mod_l(&k, &a, &r);
    let mut sig = [0u8; 64];
    sig[..32].copy_from_slice(&r_bytes);
    sig[32..].copy_from_slice(&s);
    (pk, sig)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        assert_eq!(s.len() % 2, 0);
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    fn unhex32(s: &str) -> [u8; 32] {
        unhex(s).try_into().unwrap()
    }

    fn unhex64(s: &str) -> [u8; 64] {
        unhex(s).try_into().unwrap()
    }

    fn sha512(msg: &[u8]) -> [u8; 64] {
        let mut h = Sha512::new();
        h.update(msg);
        h.finalize()
    }

    #[test]
    fn sha512_nist_fips_180_4_and_boundary_lengths() {
        // NIST FIPS 180-4 "abc"
        assert_eq!(
            sha512(b"abc"),
            unhex64("ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f")
        );
        // NIST FIPS 180-4 112-byte two-block vector
        assert_eq!(
            sha512(b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu"),
            unhex64("8e959b75dae313da8cf4f72814fc143f8f7779c6eb9f7fa17299aeadb6889018501d289e4900f7e4331b99dec4b5433ac7d329eeb6dd26545e96e55b874be909")
        );

        // Exact boundary lengths 0, 3, 111, 112, 113, 127, 128, 129, 239, 240, 16384 (independent CryptoKit reference).
        let cases: &[(usize, &str)] = &[
            (0, "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e"),
            (3, "a4fb160ae2ee41d19cbec56b514cc5fb0c07adb0a398968a15857c9ef56ba3813d640099a21cd216a543d7e3feb42493cdf5f5787ec7c0f0a853bcb245f8f243"),
            (111, "da780d8338a8a920ceb6892cb4ecbb0cc0c66956269aadd5dd0f48790a00857bd975890f3b2955a317738cc7a770820c29f922ffbc22020f1909d594cc987d1b"),
            (112, "053182f7fa4e59f8636e415a77ed4fdc650f0a43834c9d35adf899599c3ab9c4153f02ff50bd01888060cd36a6fa12d9db242fc35164c80135613514186d5843"),
            (113, "766fea2f90094ecec1166ea4d6e9ddc6ae6fbe4a060e049300ecbe631a7d6547409b6ac39865409e6dd5dada112955fddf32698feb98806c1910f446ac5af7e3"),
            (127, "a7a75593826fd37d4e60f6101eabb9f8ab1cf4d5319ebc805266d5da8deb5097de1a235fc5d9d3d73c50ac100ffc75089fb454674ab61232091bd19cbdc67396"),
            (128, "df007a08f3aaae47e0c92ef840ecd43645ae6098c819f2a4a66174ef1cd49e5c6dfccf0616895e570b7564af641de5863dff9f89c752913d30cf0ecf678e1635"),
            (129, "a10ea769b79831bca33e9efb29fc501ded6e9c88885d079acb76eecaa8ac58d68bdc7e00103053e1519352c0d064c87accc3d553a6039decc2c4f1e7667eef79"),
            (239, "38980139aa28f1ccec548e21fd73d927488c4aa749a4b304fe0c5f7797fb80a03bc0557584ef42f47e0d3ff4eee0011084ac8421cf08dd2cea6a132bcd075c90"),
            (240, "eb5690f4b1753298de6626f031576ca2b93cec042d597a7a1f9e47534af610f409acb608d88fdaeade8b36fd09a6cd81f2ff8ec10962e79cd791eebc26d569f5"),
            (16384, "c7a92b2e9c51d6a9f11737ac58fb4d6478d51f2454d02883f985b041d6a4dfb826ca99bdbf4c515786b4c8f238789aef8e4d7d4d83a038285604a649f92fc356"),
        ];
        for &(len, want_hex) in cases {
            let msg: Vec<u8> = (0..len).map(|i| ((i * 31 + 7) & 0xFF) as u8).collect();
            assert_eq!(sha512(&msg), unhex64(want_hex), "sha512 mismatch at len={len}");
            // Also verify chunked streaming gives the exact same digest.
            let mut h = Sha512::new();
            for chunk in msg.chunks(17) {
                h.update(chunk);
            }
            assert_eq!(h.finalize(), unhex64(want_hex), "streaming sha512 mismatch at len={len}");
        }
    }

    #[test]
    fn test_sign_reproduces_rfc_8032_section_7_1_vectors() {
        // The test-only signer must match RFC 8032 byte for byte before manifest tests rely on it.
        let cases = [
            (
                "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
                "",
                "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
                "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
            ),
            (
                "c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7",
                "af82",
                "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025",
                "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a",
            ),
        ];
        for (seed, msg, pk, sig) in cases {
            let (got_pk, got_sig) = test_sign(&unhex32(seed), &unhex(msg));
            assert_eq!(got_pk, unhex32(pk));
            assert_eq!(got_sig, unhex64(sig));
        }
    }

    #[test]
    fn rfc_8032_section_7_1_all_vectors() {
        // TEST 1: empty message
        let pk1 = unhex32("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
        let sig1 = unhex64("e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b");
        assert!(verify(&pk1, b"", &sig1));
        assert!(!verify(&pk1, b"x", &sig1));

        // TEST 2: 1-byte message 0x72
        let pk2 = unhex32("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c");
        let sig2 = unhex64("92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00");
        assert!(verify(&pk2, &[0x72], &sig2));

        // TEST 3: 2-byte message 0xaf82
        let pk3 = unhex32("fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025");
        let sig3 = unhex64("6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a");
        assert!(verify(&pk3, &[0xaf, 0x82], &sig3));

        // TEST 1024 (RFC 8032 §7.1 key, 1024-byte message)
        let pk4 = unhex32("278117fc144c72340f67d0f2316e8386ceffbf2b2428c9c51fef7c597f1d426e");
        let msg4 = unhex(
            "08b8b2b733424243760fe426a4b54908632110a66c2f6591eabd3345e3e4eb98\
             fa6e264bf09efe12ee50f8f54e9f77b1e355f6c50544e23fb1433ddf73be84d8\
             79de7c0046dc4996d9e773f4bc9efe5738829adb26c81b37c93a1b270b20329d\
             658675fc6ea534e0810a4432826bf58c941efb65d57a338bbd2e26640f89ffbc\
             1a858efcb8550ee3a5e1998bd177e93a7363c344fe6b199ee5d02e82d522c4fe\
             ba15452f80288a821a579116ec6dad2b3b310da903401aa62100ab5d1a36553e\
             06203b33890cc9b832f79ef80560ccb9a39ce767967ed628c6ad573cb116dbef\
             efd75499da96bd68a8a97b928a8bbc103b6621fcde2beca1231d206be6cd9ec7\
             aff6f6c94fcd7204ed3455c68c83f4a41da4af2b74ef5c53f1d8ac70bdcb7ed1\
             85ce81bd84359d44254d95629e9855a94a7c1958d1f8ada5d0532ed8a5aa3fb2\
             d17ba70eb6248e594e1a2297acbbb39d502f1a8c6eb6f1ce22b3de1a1f40cc24\
             554119a831a9aad6079cad88425de6bde1a9187ebb6092cf67bf2b13fd65f270\
             88d78b7e883c8759d2c4f5c65adb7553878ad575f9fad878e80a0c9ba63bcbcc\
             2732e69485bbc9c90bfbd62481d9089becc8001e75b9d69ce6d8323e4c27ba34\
             b2c87069dc5fe69f3a18a0ba6b9529be06c2168e32127598761139a6d5679199\
             0f06a9976853c7b40751e435f28612b17e919529d7f55579410688081e7f5a30\
             343298916719847f6e62235449482c8105485d5111044d692381984487e30583\
             912a908016863522481632806144209e24557795400c363e8078610427162506\
             1944913485735586104127676228540499829032279207428575159872364860\
             4730680523288816908328208657566644462511975232448905677681866945\
             7847849108152354836770778428991933997149757438328311859500308046\
             7250595843882026342180758272579772940933348907909242797396499869\
             9631206101906651076214179025461487977355017118678742086464193524\
             7638580684829277928203259372585118571981696012075166016686524271\
             3326204109457536180268913764501763110221861923133622217003995736\
             9002016100110665093499567905200285426326296995965661401769195605\
             2187250368416003063358341606024603225856594726067942442670655640\
             5682221466011005167241078610992472242343850985328640711906690546\
             7100117976985094643106200309567330743667565770793818051470217408\
             0202617638300676085051660918460016310906034572110751142077250082\
             6385478791855795384118015987784286299474931214279628111547154632\
             2651811605656561144122726085354952645870933575645050442147881353",
        );
        let sig4 = unhex64("d3cbc70ba7619334a65a15e77e56187eb40d168f6c8e8fd3089374dc7616259223948f56c9f0f705cce8249e6fccb5ea89e6edce5ae8b98a6f9666db8009a40e");
        assert_eq!(msg4.len(), 1024);
        assert!(verify(&pk4, &msg4, &sig4));

        // TEST SHA(abc): 64-byte message = SHA-512("abc")
        let pk5 = unhex32("ec172b93ad5e563bf4932c70e1245034c35467ef2efd4d64ebf819683467e2bf");
        let msg5 = unhex("ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f");
        let sig5 = unhex64("dc2a4459e7369633a52b1bf277839a00201009a3efbf3ecb69bea2186c26b58909351fc9ac90b3ecfdfbc7c66431e0303dca179c138ac17ad9bef1177331a704");
        assert!(verify(&pk5, &msg5, &sig5));
    }

    #[test]
    fn independent_cryptokit_52_reference_vectors_including_boundaries() {
        let vectors: &[(usize, usize, &str, &str)] = &[
            (0, 0, "5be7a6526bcc78ffbbc76a72a32e8dd055340d076f420021ad77d8e7fe7fb439", "2f16ddc1fb745e9ea6a659df5e83d04d70edc9358ec9fb67b419df79073c14ebdf771dab4a00ccab3c6e9c05b98ce64ca61417a570bf2c1bb22f14f1c98d970c"),
            (1, 1, "9ce29d00dbacfaeb58679e6b695e73149d1f398349b14d4ffbdaaa9e39d7e0ba", "8822744b32bc4b49c8de83f58392f29608fd9b30e1cef0204d6327efda8b605b3afcc85a0a264c953c91153b1c67251af7fe3e324e2f91320d1c8ccc22999406"),
            (2, 2, "4eb400eeae049efc293816142622ba62a3cb3741f4c08d8c0ab1368df9b04851", "397e39d017fe793cf5b26f23c1c96ffc8721247748f3c97b02db96d91e58293bcb53c626fff708ef9c02c65111eebb692d6421124789c5fce1a7c98dbf258501"),
            (3, 3, "1f2acc1372ae471dda21fd67f9922750fb55ecb9169a19a4a5ed9d0de2e02a94", "55b3e694cde0bef5ff8839642e9007fc2f90be3261225f28ee0bc031b90ef18f10398e02a12e380980066b937778134db88cb09d7b5802e169d9279fbe1a3809"),
            (4, 7, "0e488d7283b31c2b93151942ae5ad773a81b17f684d886aa25eaefcba831fa9b", "4713c320ee4f14f9dac629c7374eb39cafb71b199e5c69a0b700ee65d8cd2d80e0e6f5855e7593396c4fd63521e6296702397924f77cbf916c58329ee3b1170e"),
            (5, 15, "de97d1fd60061880817e0f74cdd2055e1d7841cb2178da6c617d641950d756e0", "1e041cd0ce5478f4a05308dd0ab0710cce8890db60b71734f7f6e131f50f64df47034c2605ba6c9091e8c532222f592b3bfbc6e5d706ef6c76cc0086599fcb07"),
            (6, 31, "c5ac27e22ab0fa06a841036943d5a47b59340c014399953b10afcbb8224abeca", "b356937d9855eb3ef48813344006962e743306f8c2657167a0d9df03ca98472b17a64d4846cc5e7949afda3f1bd9fc29edd11bd082e33a1af6c2691a10c3460f"),
            (7, 32, "15ed65842ce992c056cd1eedec0331906732a5e48c0eb6a7228f23b19f04fab0", "cffdeee74765c3ed2709bfe03c60c4213b579e98451dd714184d8ba327062ac5d46f934faa31873b0af1406dc6a74a92967fa2c8cbae65486b0bc53dbb64850e"),
            (8, 46, "458763e8e6ebebcb94ac259e8422f2d4672cc83eb0f86ae9259cfde9295f72d7", "e98b1b1de0446295f4eff7cca85bb2417269fca79a5b5d9b3969d1f63f3b24efcfdbbd374a171c62dfa6129cb0ef5bb52e1859e5787d27cf7705ff4448999d0f"),
            (9, 47, "7bc5e0508c261bc8080e6277663aacea240d80f7f2972bbc1ee6e2fe2a973b77", "15824283f02a3f796ece240953fa7d68bf1be0d5b5d9847bad457e97f400e62dd86e13b9af15d2fc88da613365713dc050273b00089c1ce94dab39f22bcd000e"),
            (10, 48, "289659441f523f65f18f9652d52e833a00d2760155f9f337d86c7b318e663f7a", "cec1a05c85e2569020c4a981b73e6979782c3e9bec9df373d3eaba66eb00d56327415312629542099464158bbb877942e56dc4b690ba101667cf1add954ef60e"),
            (11, 49, "eb76f63c1ee0f22cb99503113087476a4b88b41d908daf0696f47255ddb88cbd", "b7da037145f6c44810d86c761fbb58a995336ca898b87575ed0e971ac28cd4deff1782dbb4ba1c6f03a874af7d8172012249bc8f09c6e9f444f84126faece60d"),
            (12, 63, "0f06ff83599443f88f7d188f9b40c1a02bf19c32b9b82a9c2d14e8d43eeecbf4", "a062a999da3c764346741539be11aa392bd22db563bc7618815d8bb5339108c4f15eb53f8f3f53d29631c597b4c7da2423969cd4df8d301c5a1ff5a1ba5c030c"),
            (13, 64, "dceef97be601337ad751280e1380855488992f6dabd6262fac56a6defe27b4d0", "db449e98396277efc40367390213dda3c8690d5b746281aa7bf01600c368bc15348306008ae0783662c0ca12a1e8c2f15ae2a2285ebfff876caf88f53b3c5d05"),
            (14, 65, "d8682bcbf400144217a4e46df54db2adf11c400e5e308f9fec96c565038b1ac6", "f67639b252fb3dbfff9cf32c59602b8b9da540d2b367875d6923c7dd7281b6c06de27e9187ed1021a8cd7459ed9dfa2c6b52a3490065ced0d4da2a65baa1e20d"),
            (15, 95, "dcba9b8912fdc09c88a252ea664ff1800889b507d0e4a92b33c5de710e1fd9c6", "9931f9e13a4e1de3e3c07129435d747f674144ffe0ee0cee8f24083519581c82b53bd358651a2637437b3154baa2d77f5f2c22fbb1e842578034868640e7d809"),
            (16, 111, "5ebd49af8d4d1de7d58ab2624a71c0843517602d4992980d65df8ad1726d0137", "ac1ac28252ed679b3b950d5a51d5d0537df9ebd187453976d8e22a2dec90cd8c381aca1df5ba0d32edb198291e95bb414faed5d14381c00f57979fc569530307"),
            (17, 112, "ed1969e3eb2b9f462e41da898d3d21d48768a6c98762e34bb58b91e31aa711df", "66b5204fe79cd99ec9b84189003d56a0b0d8fe3df993b71d67df1c18544c3e51fc758a897d140ef60de7feb320ff70266190758dcf51c0656549f800fea6700d"),
            (18, 113, "477e492a073d294d9a873f065926e9532abaad232fbcbb25a90af854307dfa09", "9736a30173f48ec78c989da2a2e6a38a1d899d12623fea7f1482776217972b97830cae91bb8ef70766ed20c7b1a92e99e54bdfeab134352feabcf3002b571e02"),
            (19, 127, "5b47b9c9d8abef5d781dda85b0c215b7bba58c7962f90e196499c05a0cad1f17", "8709ba99dc0a5c817ae1531143093569ea5b601035d6c60200b2c8df31ca12004c94617bc5613f56e0dda1ee9decb11aa1fe7e09102cd9495156617cd1d92e06"),
            (20, 128, "0511f585fc2c0a36353e8be3151206263794401a9ff48dd53e443adf009c30ae", "f27273ee5ac51c04de3a4f9673c8b8aafb7a37c346255e9ccc418626999d8031d1fe6881a55f6e7b0e62018002652dbef4257bfa11a5fca69d441d69ba2af901"),
            (21, 129, "fefd90fb400829c9aac2e090e36d58cb28fbf9e4790bb71f1926fa097358aa6c", "de1f8a7b82fa2750b528f160dee7e962ad70890279bc6666cb2facd5fb6fc966c0467f24a3dc49b53a685584e28aaab4c6a27e94947cb0c41d6ea95b7f33300e"),
            (22, 174, "a5800d34f30b950efe88e81720d08b4a39df2edbc74d72fd50c078a768f810d8", "111abc4add1f2445ea84194bd9032de9f0960093d8e5074b20539179662a5f88913ba23a9961070da1185f9dd77500cad78c5df3a370d98c6034b3c7e48b9a07"),
            (23, 175, "eb43d11df216f500f28afa691f90a140f4a71ee555b0ffd5c40161d8e138e25f", "5aa719ff48225d54737f828d8b1a7e55496a4b4c7bdafdbcb651ea83c86d07c29d82b2a5a9cfaee2329a90e458637a9a0c7c062a0bf19496ddf58cda968d0f04"),
            (24, 176, "cd6358187365fda02a05e9a491a863072f304ccf41d46367c405d520628de81f", "0a6446f232473bcfdbd5c136cde9a5e3228bb746e00ce97bad45a5c6176696d05e95bd05920476678779b9f401ceedac7b3a73ad1c2653b67a9eb353af900e0c"),
            (25, 177, "8d8340f6f4fe297e3ad150a28f7cac389ce098cc84f639329638491e05942ce5", "7ea521293a92e624770fc9ab2eb4bc56cb9e78a7bb75ca7e7c390227e031553c3e68e616802c275399d31a3ea1d8561f912bee9c190324643557be3f5f6a8401"),
            (26, 200, "d33e6e12c14fd1db43cf926d8bbed3ad85fb3faaa573e426669b2a7a90f7fee1", "8bc6d1ec4afa9da36e1703f9ecee882dbecf25146449f3dcf91d228f4d062ed661f8f4cd8127c8e82c281f345eefa995f6ff01c32a51a35b54feef381b1bf300"),
            (27, 239, "8d8df0f8d488b52355001824cb0be829ccbb49eeee4473da77cf15baf9958346", "701dcd83c278bad91e8bfe29e2ba21b219a29487de6d6413dc689fcd1d5b05bba3cb95843a8a89208314a6b5fd9c3461af27aeb3224667c2c7ac498eb8a27d06"),
            (28, 240, "3665f2f74dc7fb86f072fc456aed048ae469bd7d5b19bbff9620428737b281aa", "b0d212bba10f08fbbf72cfd5a98e3c3f14471796f59bc2f6b3b0648d3d263f0f9457aeca356e9db851e7309ae87da8dafa3f4315e335e9997dde28a69d36b10d"),
            (29, 241, "68de19c26174c314f186829c527d0ac474f0f92c4998b372cb365e3e3e778c7a", "b3169b58fe77f8b274782cd9b5ead771b034337b8b0b00fab50093b31754822b723397f0c34a819c7a3449cdef859b58e5f946cd7a41c7aa0140b212e3c21109"),
            (30, 255, "49cef532be71ba91bded93b9d163b14689a61685e719a8a03d776b2c68a05559", "2ec39e428b3a47ec249f4dd476bc31662216bb0f19bca61b14b0df817389aa3e2b9a45ec7dfd8ddd4ce3fdf4d85179a729c1ad2632f8df0be792da5bcc6c6205"),
            (31, 256, "9970189ee7bb234129462a17dfff77442a45c026e3e6052cda7d4efc352ec6e8", "2a31ed56abfa9e0e5466f4e1569489e99c11a50b6a5c65877969e2abfb756c792ed6e038f617f785189640a84b4c42cbb660274a98d4fb9c72f83f6b35fd6705"),
            (32, 300, "f908b2937c6819e7c8d05fef471120135486629332d3be8188db09f500d31349", "2d7358e9327f238367405c68e5615ee6869f337366fb57d1239561a3794ab44cc61a1b087c5b36ff823529a13e7b14fdf711ceecb14e32b6e6ea56a8b0d95602"),
            (33, 311, "3fe93013c1371bf13d4bdb8e641b7d582aecc232b272677d998b2d696dc2d334", "3aa4e10338a21a756d9f3f98b74fb71867711bf4757e5f90e7b76101caab4aacb4abb7c7ee15e17d039f4b8719847242623f6cd95c30dfc33bccfbc3c3b0a707"),
            (34, 312, "cee4d2f48db1d5f2508bd7b6ba4054a99e1cbdff867b287272d1595eabcc31b0", "6596c6a1a266bae1ec69448aab2b4d8c2bac3be3a0ea27bf14d66c8b420c20156830e8f79dbc824a1a8a8c9b9d5f7d6d01e11b2eebf6d6be5e487eb3e1e90805"),
            (35, 313, "be7ed1379b64c06c1dd09b756eb5a96af81f12fdbafe67204e8b9dd130116e93", "c56406a752147866777b3d405f125cdc019d5dcc9a2f9f9402fc6dec97ffe288cee6e9c9bb08262271db734d8e8739c12c9c8a00e4b47941580e79f0628bee0f"),
            (36, 383, "186bb785b5c8df287ed162eb89a3f959253bf2f77342b504cbbf8a6d79342962", "c0ae11d769df11b180e2e1e4dc4a8743d80f86c5158ea957f4a0d9f724dffdb360e56302fe7700c2e63b3754b54dc1ec15f6badea8b6270056009539fb9cbf08"),
            (37, 384, "5a011498a1f05786f8edb560d0a7b6690c406a9fd050b958a87171c0fd718694", "e5f8784d994ca25555c4ab357acab9f76e92b7d7bd4e92069fd127bad781d26fbf05995421343aa99b31ff4ce67796d26405bb5f0a02801deeb44d7607339c0a"),
            (38, 385, "901ce8da31ebd41bbbd5df5bb2609395fc896e4fffaae39a038bc7a5c378fe25", "8160e74c644f298981458e83c0723b4b4a0c50ecfdb7311f3063433818af5accc70b116be6b600a0192c175542ae70c0bb4c85c046749c8f50d1b9c2f927200c"),
            (39, 400, "d171964fd85510b3de5f8541d79c2537420fbcbb97d5190be1895f3b08ae9676", "a9abe501301ad708eb64a1c1a1f9f15665b89304734372c31cbfe5c10c380e01a3ec5cb96a1683354e3bdceded73441e2071fc83e96ea80571b5490cf71b580b"),
            (40, 440, "54be1e1ee6ffd78663be15f8c6ef6a25e0ac7cf566e9709ebc66bc728fd5f306", "ef997571e2a8eabdd1ae16df026ad2570d6c62908711f6b175dfe7a8afd354d881a97e62f0adb4523510aa2b8cb123700110e31d7314c6c3fc074721ab7df306"),
            (41, 441, "3c3159f0bb018c9e63ef5e4b5d435f7145192ceadd83440c31a5a43e40609dbe", "3d260033236244c69df22f0ee004182017b9c542cd4ebe95cc25e171ef3a73f7131190e5045c07215d02cdf65858e0496ff96e6af6888c141f2811c020fa0407"),
            (42, 447, "18157a66d7dc17a25e3586810b0eb6109a1a2cd177f2e25bbe85435cbefe958f", "179225bf0ecc234ef559db5e6c5192d6d68b5841c3a94bbd6d1a39d3ecd646438ed09d32c72af67555c59e1b0013550fa7e3b62796eecf110ea1c85a83231f00"),
            (43, 448, "f2bfc202bea48dd33c6afacae5a5666fa45aeff5414bfb053394a48e05acb23f", "92b3b8c5b5856454b5e8cc4bca7ef27b7d0a948078b530791807f63ddf99643dd8207eef9ad5a8aa5f175e7afa483551a96881db31602bf8b07c519f7689cd05"),
            (44, 449, "4b926f87a1013bcaa04d365ccfdd24463229f0ce511538e8257a49469d05177b", "86087a5cf969cb7852b23ec992038a77ab820b4dbb5e33f4b9bf0d4308e7e28d5561cd6a6cec45a283de62fe2358b5b86cc5eae32231158cb94fe3c085562e05"),
            (45, 500, "268bbb22c7590cee70b69bcb804f4563e39f3cce6f95da8f0965ffaa15dbdb5f", "c3de56932f6d8ce2b65e50ba6377b795f1103e746451bc97a8b4e0cb11b2f6e253e6e53fdfce8b4ec9a406507746b9b3830e890b5426a8f698b7e47ec32a6903"),
            (46, 511, "e0e78f7e02770dd1e0010e94e03a497c215a02a6a2f7b39cb8819e37f565366f", "63562add9ecebddc1a9fc25753218ab137176fd086f137ed6f073d9b3326413b07a87d0d707ee17e3e29ef517bb9095a026de902ebc06a0db0bc69aec40dd100"),
            (47, 512, "e5c09f2a5b32eb92829923b19f90e2029fa07bf858f5678974899f5fa007892f", "31c0310b0738c15c399f09bc51a0ee16175bc1353be63a9e48b8ff671ee1b3446601eb9311344c56aad2b303a81c7c2f5b31fa19eeb9acbf1796663daa8f930b"),
            (48, 600, "c443e14bfb1754aa80f19436f13269af3bc362eb5f536f9621a37dfab2c5a825", "9a6f2426090b33e405f63452c1a4defedb66a5a63f9533c23f27c7ff711b08714a8d08f3bc28626788d21144e67086cdd2480be9eb40222d0de35384d4fac70c"),
            (49, 768, "6e188fb7b9282cc3794d2f775ffcad133086d8b228c8a03fe7951d49adb42db6", "b4b3c6b76fb8fa6fe94e3e7e3639e2c975f834bd55afd28b3c38cdce6b5722a1678c78aeaeb6e27aaa04dc29b002a032c973cf698b1d43ef5994933ca914b300"),
            (50, 1000, "69a1531a312e15e6dcac8a6e6e9c28d035da0523d3482f3be7d7ed143b79aff2", "0463d2df08906af6024298951f18d3b005d16d7d53b7d1561594945f1b5e0de6ccd9b7dac2884c562f38cc67366ed0a89ee4f80fb127974c3ad7c15c9a53870e"),
            (51, 1024, "cb1a0d95ad237f1445f7a02b53657c3a3e4238dd9404167bb134bb7d8313d08c", "c2c1f3b61189f6f6cdcd5f4255d3474d051d2c7dfada471fde86a595f1987d8404450891aa17c1ada0aa2a00f15a5327b6849f49a2fb3273ade3d409bd9d2608"),
        ];
        assert!(vectors.len() >= 50);
        for &(idx, len, pk_hex, sig_hex) in vectors {
            let pk = unhex32(pk_hex);
            let sig = unhex64(sig_hex);
            let msg: Vec<u8> = (0..len).map(|i| (((idx + 3) * 41 + i * 13 + 11) & 0xFF) as u8).collect();
            assert!(verify(&pk, &msg, &sig), "reference vector {idx} (len={len}) must verify");
            let mut bad_sig = sig;
            bad_sig[0] ^= 1;
            assert!(!verify(&pk, &msg, &bad_sig), "flipped R bit must fail for vector {idx}");
            let mut bad_sig2 = sig;
            bad_sig2[63] ^= 1;
            assert!(!verify(&pk, &msg, &bad_sig2), "flipped S bit must fail for vector {idx}");
        }
    }

    #[test]
    fn strict_rejects_all_8_torsion_points_and_mixed_order_malleability() {
        // All 8 canonical low-order torsion points on Ed25519 (order 1, 2, 4, 4, 8, 8, 8, 8).
        let torsion: [[u8; 32]; 8] = [
            unhex32("0100000000000000000000000000000000000000000000000000000000000000"),
            unhex32("ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f"),
            unhex32("0000000000000000000000000000000000000000000000000000000000000000"),
            unhex32("0000000000000000000000000000000000000000000000000000000000000080"),
            unhex32("26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc05"),
            unhex32("26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc85"),
            unhex32("c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac037a"),
            unhex32("c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac03fa"),
        ];

        // Verify all 8 decompress cleanly and satisfy `[8]T == id`.
        let torsion_pts: Vec<ExtPoint> = torsion.iter().map(|t| ExtPoint::decompress(t).expect("valid torsion point")).collect();
        for (i, pt) in torsion_pts.iter().enumerate() {
            assert!(pt.is_small_order(), "torsion point {i} must be small order");
        }

        // 1. Any torsion point as A or R with S = 0 MUST be rejected (breaks naive cofactor verify!).
        for (i, &t) in torsion.iter().enumerate() {
            let mut sig = [0u8; 64];
            sig[0..32].copy_from_slice(&t);
            assert!(!verify(&t, b"test", &sig), "torsion A=R={i} with S=0 must be rejected");
        }

        // 2. Torsion point as A with valid-looking R, and torsion point as R with valid A.
        let valid_pk = unhex32("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
        let valid_sig = unhex64("e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b");
        for (i, &t) in torsion.iter().enumerate() {
            assert!(!verify(&t, b"", &valid_sig), "torsion A={i} must be rejected");
            let mut sig_r = valid_sig;
            sig_r[0..32].copy_from_slice(&t);
            assert!(!verify(&valid_pk, b"", &sig_r), "torsion R={i} must be rejected");
        }

        // 3. Mixed-order malleability: construct R' = R + T for every non-identity torsion T and matching S = r + k*a mod L
        //    Wait: even directly testing `[8]([S]B) == [8](R' + [k]A)` would pass cofactor verify if we forge with a known key!
        //    Here we sign with a test-only scalar `a` and shift R -> R + T_i (where T_i != id), proving verify_strict rejects it
        //    while cofactor verification would accept it (W9-ED-02 regression!).
        let mut a_scalar = [0u8; 32];
        a_scalar[0] = 8; // multiple of 8 so A = [a]B is prime order
        a_scalar[1] = 42;
        let a_pt = ExtPoint::BASE.scalar_mul(&a_scalar);
        let pk = a_pt.compress();
        let mut r_scalar = [0u8; 32];
        r_scalar[0] = 17;
        r_scalar[2] = 99;
        let r_pt = ExtPoint::BASE.scalar_mul(&r_scalar);

        let add_mod_l = |x: &[u8; 32], y: &[u8; 32]| -> [u8; 32] {
            // Simple 64-byte LE sum reduced mod L via reduce_512_mod_l.
            let mut sum = [0u8; 64];
            let mut carry = 0u16;
            for i in 0..32 {
                let s = u16::from(x[i]) + u16::from(y[i]) + carry;
                sum[i] = (s & 0xFF) as u8;
                carry = s >> 8;
            }
            sum[32] = carry as u8;
            reduce_512_mod_l(&sum)
        };
        let mul_mod_l = |x: &[u8; 32], y: &[u8; 32]| -> [u8; 32] {
            let mut prod = [0u8; 64];
            for i in 0..32 {
                let mut carry = 0u32;
                for j in 0..32 {
                    let cur = u32::from(prod[i + j]) + u32::from(x[i]) * u32::from(y[j]) + carry;
                    prod[i + j] = (cur & 0xFF) as u8;
                    carry = cur >> 8;
                }
                prod[i + 32] = carry as u8;
            }
            reduce_512_mod_l(&prod)
        };

        // First sanity-check genuine (R, S) verifies.
        let r_good = r_pt.compress();
        let k_good = reduce_512_mod_l(&sha512_3(&r_good, &pk, b"mixed-order-test"));
        let s_good = add_mod_l(&r_scalar, &mul_mod_l(&k_good, &a_scalar));
        let mut sig_good = [0u8; 64];
        sig_good[0..32].copy_from_slice(&r_good);
        sig_good[32..64].copy_from_slice(&s_good);
        assert!(verify(&pk, b"mixed-order-test", &sig_good));

        // Now for every non-identity torsion T_i (i = 1..8), form R' = R + T_i and S' = r + H(R'||A||m)*a mod L.
        // Notice: [8][S']B == [8](R' + [k']A) HOLDS (cofactor verify would ACCEPT!),
        // whereas cofactorless `[S']B - [k']A == R != R'` MUST REJECT!
        for (i, t_pt) in torsion_pts.iter().enumerate().skip(1) {
            let r_mixed_pt = r_pt.add(t_pt);
            assert!(!r_mixed_pt.is_small_order(), "R + T is mixed order, not small order");
            let r_mixed = r_mixed_pt.compress();
            let k_mixed = reduce_512_mod_l(&sha512_3(&r_mixed, &pk, b"mixed-order-test"));
            let s_mixed = add_mod_l(&r_scalar, &mul_mod_l(&k_mixed, &a_scalar));
            let mut sig_mixed = [0u8; 64];
            sig_mixed[0..32].copy_from_slice(&r_mixed);
            sig_mixed[32..64].copy_from_slice(&s_mixed);
            assert!(!verify(&pk, b"mixed-order-test", &sig_mixed), "mixed-order R + T_{i} MUST be rejected (W9-ED-02)");
        }
    }

    #[test]
    fn strict_rejects_non_canonical_y_sign_and_s_boundaries() {
        let valid_pk = unhex32("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
        let valid_sig = unhex64("e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b");

        // y in {p, p+1, 2^255 - 1}, both sign bits 0 and 1.
        let non_canon_y: [[u8; 32]; 6] = [
            unhex32("edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f"), // p, sign 0
            unhex32("edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"), // p, sign 1
            unhex32("eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f"), // p+1, sign 0
            unhex32("eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"), // p+1, sign 1
            unhex32("ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f"), // 2^255-1, sign 0
            unhex32("ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"), // 2^255-1, sign 1
        ];
        for (i, &bad_y) in non_canon_y.iter().enumerate() {
            assert!(ExtPoint::decompress(&bad_y).is_none(), "non-canonical y[{i}] must fail decompress");
            assert!(!verify(&bad_y, b"", &valid_sig));
            let mut s = valid_sig;
            s[0..32].copy_from_slice(&bad_y);
            assert!(!verify(&valid_pk, b"", &s));
        }

        // x == 0 && sign == 1 (y = 1 with sign 1, and y = p - 1 with sign 1).
        let x0_sign1_a = unhex32("0100000000000000000000000000000000000000000000000000000000000080");
        let x0_sign1_b = unhex32("ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff");
        assert!(ExtPoint::decompress(&x0_sign1_a).is_none());
        assert!(ExtPoint::decompress(&x0_sign1_b).is_none());

        // Off-curve y (y = 2 has u = 3, v = 4d + 1 -> quadratic non-residue).
        let mut off_curve = [0u8; 32];
        off_curve[0] = 2;
        assert!(ExtPoint::decompress(&off_curve).is_none());
        assert!(!verify(&off_curve, b"", &valid_sig));

        // S boundary checks: S = 0 (invalid for valid_pk/valid_sig), S = L, S = L + 1, S = S + L (malleability!).
        assert!(scalar_is_canonical(&[0u8; 32]));
        let mut s_zero = valid_sig;
        s_zero[32..64].copy_from_slice(&[0u8; 32]);
        assert!(!verify(&valid_pk, b"", &s_zero));

        assert!(!scalar_is_canonical(&L_BYTES), "S == L must be rejected");
        let mut s_eq_l = valid_sig;
        s_eq_l[32..64].copy_from_slice(&L_BYTES);
        assert!(!verify(&valid_pk, b"", &s_eq_l));

        let mut l_plus_1 = L_BYTES;
        l_plus_1[0] += 1;
        assert!(!scalar_is_canonical(&l_plus_1), "S == L+1 must be rejected");
        let mut s_l1 = valid_sig;
        s_l1[32..64].copy_from_slice(&l_plus_1);
        assert!(!verify(&valid_pk, b"", &s_l1));

        // S + L malleability on TEST 1 signature: MUST be rejected!
        let mut s_plus_l = [0u8; 32];
        let mut carry = 0u16;
        for i in 0..32 {
            let sum = u16::from(valid_sig[32 + i]) + u16::from(L_BYTES[i]) + carry;
            s_plus_l[i] = (sum & 0xFF) as u8;
            carry = sum >> 8;
        }
        assert_eq!(carry, 0);
        let mut sig_malleated = valid_sig;
        sig_malleated[32..64].copy_from_slice(&s_plus_l);
        assert!(!verify(&valid_pk, b"", &sig_malleated), "S + L malleability must be rejected");

        // High 4 bits set in S[31]
        let mut s_high = valid_sig;
        s_high[63] |= 0x10;
        assert!(!verify(&valid_pk, b"", &s_high));
    }
}
