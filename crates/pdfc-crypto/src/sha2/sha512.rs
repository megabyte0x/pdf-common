//! SHA-512 and its truncation SHA-384 (FIPS 180-4 §6.4 and §6.5).

use crate::buffer::BlockBuffer;
use crate::util::wipe;

/// SHA-512 initial hash value: the first 64 bits of the fractional parts of
/// the square roots of the first eight primes (FIPS 180-4 §5.3.5).
pub(super) const H0_512: [u64; 8] = [
    0x6a09_e667_f3bc_c908,
    0xbb67_ae85_84ca_a73b,
    0x3c6e_f372_fe94_f82b,
    0xa54f_f53a_5f1d_36f1,
    0x510e_527f_ade6_82d1,
    0x9b05_688c_2b3e_6c1f,
    0x1f83_d9ab_fb41_bd6b,
    0x5be0_cd19_137e_2179,
];

/// SHA-384 initial hash value: the first 64 bits of the fractional parts of
/// the square roots of the ninth to sixteenth primes (FIPS 180-4 §5.3.4).
const H0_384: [u64; 8] = [
    0xcbbb_9d5d_c105_9ed8,
    0x629a_292a_367c_d507,
    0x9159_015a_3070_dd17,
    0x152f_ecd8_f70e_5939,
    0x6733_2667_ffc0_0b31,
    0x8eb4_4a87_6858_1511,
    0xdb0c_2e0d_64f9_8fa7,
    0x47b5_481d_befa_4fa4,
];

/// Round constants: the first 64 bits of the fractional parts of the cube
/// roots of the first 80 primes (FIPS 180-4 §4.2.3).
pub(super) const K: [u64; 80] = [
    0x428a_2f98_d728_ae22,
    0x7137_4491_23ef_65cd,
    0xb5c0_fbcf_ec4d_3b2f,
    0xe9b5_dba5_8189_dbbc,
    0x3956_c25b_f348_b538,
    0x59f1_11f1_b605_d019,
    0x923f_82a4_af19_4f9b,
    0xab1c_5ed5_da6d_8118,
    0xd807_aa98_a303_0242,
    0x1283_5b01_4570_6fbe,
    0x2431_85be_4ee4_b28c,
    0x550c_7dc3_d5ff_b4e2,
    0x72be_5d74_f27b_896f,
    0x80de_b1fe_3b16_96b1,
    0x9bdc_06a7_25c7_1235,
    0xc19b_f174_cf69_2694,
    0xe49b_69c1_9ef1_4ad2,
    0xefbe_4786_384f_25e3,
    0x0fc1_9dc6_8b8c_d5b5,
    0x240c_a1cc_77ac_9c65,
    0x2de9_2c6f_592b_0275,
    0x4a74_84aa_6ea6_e483,
    0x5cb0_a9dc_bd41_fbd4,
    0x76f9_88da_8311_53b5,
    0x983e_5152_ee66_dfab,
    0xa831_c66d_2db4_3210,
    0xb003_27c8_98fb_213f,
    0xbf59_7fc7_beef_0ee4,
    0xc6e0_0bf3_3da8_8fc2,
    0xd5a7_9147_930a_a725,
    0x06ca_6351_e003_826f,
    0x1429_2967_0a0e_6e70,
    0x27b7_0a85_46d2_2ffc,
    0x2e1b_2138_5c26_c926,
    0x4d2c_6dfc_5ac4_2aed,
    0x5338_0d13_9d95_b3df,
    0x650a_7354_8baf_63de,
    0x766a_0abb_3c77_b2a8,
    0x81c2_c92e_47ed_aee6,
    0x9272_2c85_1482_353b,
    0xa2bf_e8a1_4cf1_0364,
    0xa81a_664b_bc42_3001,
    0xc24b_8b70_d0f8_9791,
    0xc76c_51a3_0654_be30,
    0xd192_e819_d6ef_5218,
    0xd699_0624_5565_a910,
    0xf40e_3585_5771_202a,
    0x106a_a070_32bb_d1b8,
    0x19a4_c116_b8d2_d0c8,
    0x1e37_6c08_5141_ab53,
    0x2748_774c_df8e_eb99,
    0x34b0_bcb5_e19b_48a8,
    0x391c_0cb3_c5c9_5a63,
    0x4ed8_aa4a_e341_8acb,
    0x5b9c_ca4f_7763_e373,
    0x682e_6ff3_d6b2_b8a3,
    0x748f_82ee_5def_b2fc,
    0x78a5_636f_4317_2f60,
    0x84c8_7814_a1f0_ab72,
    0x8cc7_0208_1a64_39ec,
    0x90be_fffa_2363_1e28,
    0xa450_6ceb_de82_bde9,
    0xbef9_a3f7_b2c6_7915,
    0xc671_78f2_e372_532b,
    0xca27_3ece_ea26_619c,
    0xd186_b8c7_21c0_c207,
    0xeada_7dd6_cde0_eb1e,
    0xf57d_4f7f_ee6e_d178,
    0x06f0_67aa_7217_6fba,
    0x0a63_7dc5_a2c8_98a6,
    0x113f_9804_bef9_0dae,
    0x1b71_0b35_131c_471b,
    0x28db_77f5_2304_7d84,
    0x32ca_ab7b_40c7_2493,
    0x3c9e_be0a_15c9_bebc,
    0x431d_67c4_9c10_0d4c,
    0x4cc5_d4be_cb3e_42b6,
    0x597f_299c_fc65_7e2a,
    0x5fcb_6fab_3ad6_faec,
    0x6c44_198c_4a47_5817,
];

/// The state shared by SHA-384 and SHA-512, which differ only in their
/// initial value and in how much of the final state they output.
#[derive(Clone)]
struct Core {
    state: [u64; 8],
    buffer: BlockBuffer<128>,
    length: u128,
}

impl Core {
    const fn new(initial: [u64; 8]) -> Self {
        Self {
            state: initial,
            buffer: BlockBuffer::new(),
            length: 0,
        }
    }

    fn update(&mut self, data: &[u8]) {
        self.length = self.length.wrapping_add(data.len() as u128);
        let state = &mut self.state;
        self.buffer
            .update(data, |blocks| compress_blocks(state, blocks));
    }

    /// Pads, processes the final block(s) and writes the big-endian state
    /// into `out`: 48 bytes for SHA-384, 64 for SHA-512.
    fn finalize_into(&mut self, out: &mut [u8]) {
        assert!(out.len() == 48 || out.len() == 64);
        let bits = self.length.wrapping_mul(8).to_be_bytes();
        let state = &mut self.state;
        self.buffer
            .finish(&bits, |blocks| compress_blocks(state, blocks));
        for (chunk, word) in out.chunks_mut(8).zip(self.state) {
            chunk.copy_from_slice(&word.to_be_bytes()[..chunk.len()]);
        }
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        wipe(&mut self.state);
    }
}

/// Streaming SHA-512 hasher.
///
/// # Examples
///
/// ```
/// use pdfc_crypto::sha2::{self, Sha512};
/// let mut hasher = Sha512::new();
/// hasher.update(b"abc");
/// assert_eq!(hasher.finalize(), sha2::sha512(b"abc"));
/// ```
#[derive(Clone)]
pub struct Sha512(Core);

impl Sha512 {
    /// A hasher that has seen no input.
    #[must_use]
    pub const fn new() -> Self {
        Self(Core::new(H0_512))
    }

    /// Appends `data` to the message.
    pub fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    /// Completes the computation and returns the 64-byte digest.
    #[must_use]
    pub fn finalize(mut self) -> [u8; 64] {
        let mut out = [0u8; 64];
        self.0.finalize_into(&mut out);
        out
    }
}

impl Default for Sha512 {
    fn default() -> Self {
        Self::new()
    }
}

/// Streaming SHA-384 hasher.
///
/// # Examples
///
/// ```
/// use pdfc_crypto::sha2::{self, Sha384};
/// let mut hasher = Sha384::new();
/// hasher.update(b"abc");
/// assert_eq!(hasher.finalize(), sha2::sha384(b"abc"));
/// ```
#[derive(Clone)]
pub struct Sha384(Core);

impl Sha384 {
    /// A hasher that has seen no input.
    #[must_use]
    pub const fn new() -> Self {
        Self(Core::new(H0_384))
    }

    /// Appends `data` to the message.
    pub fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    /// Completes the computation and returns the 48-byte digest.
    #[must_use]
    pub fn finalize(mut self) -> [u8; 48] {
        let mut out = [0u8; 48];
        self.0.finalize_into(&mut out);
        out
    }
}

impl Default for Sha384 {
    fn default() -> Self {
        Self::new()
    }
}

/// One round with the working variables named in their current roles.
///
/// `Maj(a, b, c)` is computed as `b ^ ((a ^ b) & (b ^ c))`; `a ^ b` of this
/// round is `b ^ c` of the next, so it is carried in `$bc`.
macro_rules! round {
    ($a:ident, $b:ident, $c:ident, $d:ident, $e:ident, $f:ident, $g:ident, $h:ident, $k:expr, $w:expr, $bc:ident) => {
        let t1 = $h
            .wrapping_add($e.rotate_right(14) ^ $e.rotate_right(18) ^ $e.rotate_right(41))
            .wrapping_add($g ^ ($e & ($f ^ $g)))
            .wrapping_add($k)
            .wrapping_add($w);
        let ab = $a ^ $b;
        let t2 = ($a.rotate_right(28) ^ $a.rotate_right(34) ^ $a.rotate_right(39))
            .wrapping_add($b ^ (ab & $bc));
        $bc = ab;
        $d = $d.wrapping_add(t1);
        $h = t1.wrapping_add(t2);
    };
}

/// The next message schedule word (FIPS 180-4 §6.4.2 step 1), computed in
/// place in a 16-word window: `w[i]` holds `W[t - 16]` on entry and `W[t]`
/// on exit, where `t` is congruent to `i` mod 16. Interleaving these
/// updates with the rounds keeps the CPU's execution units busy while a
/// round waits on the previous one.
macro_rules! next {
    ($w:ident, $i:expr) => {{
        let w15 = $w[($i + 1) % 16];
        let w2 = $w[($i + 14) % 16];
        let s0 = w15.rotate_right(1) ^ w15.rotate_right(8) ^ (w15 >> 7);
        let s1 = w2.rotate_right(19) ^ w2.rotate_right(61) ^ (w2 >> 6);
        $w[$i] = $w[$i]
            .wrapping_add(s0)
            .wrapping_add($w[($i + 9) % 16])
            .wrapping_add(s1);
        $w[$i]
    }};
}

/// Runs the compression function over each block in turn.
#[inline]
pub(super) fn compress_blocks(state: &mut [u64; 8], blocks: &[[u8; 128]]) {
    #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
    if super::sha512_avx512::compress_blocks(state, blocks) {
        return;
    }
    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    if std::arch::is_aarch64_feature_detected!("sha3") {
        // SAFETY: The CPU supports the required ARM SHA-512 instructions.
        #[allow(unsafe_code)]
        unsafe {
            super::arm::compress512(state, blocks);
        }
        return;
    }
    compress_soft(state, blocks);
}

/// The portable compression function over each block in turn.
pub(super) fn compress_soft(state: &mut [u64; 8], blocks: &[[u8; 128]]) {
    for block in blocks {
        compress(state, block);
    }
}

/// The SHA-512 compression function on one 128-byte block.
#[inline]
fn compress(state: &mut [u64; 8], block: &[u8; 128]) {
    let mut w = [0u64; 16];
    for (word, bytes) in w.iter_mut().zip(block.as_chunks::<8>().0) {
        let mut be = [0u8; 8];
        be.copy_from_slice(bytes);
        *word = u64::from_be_bytes(be);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    let mut bc = b ^ c;
    for t in (0..16).step_by(8) {
        round!(a, b, c, d, e, f, g, h, K[t], w[t], bc);
        round!(h, a, b, c, d, e, f, g, K[t + 1], w[t + 1], bc);
        round!(g, h, a, b, c, d, e, f, K[t + 2], w[t + 2], bc);
        round!(f, g, h, a, b, c, d, e, K[t + 3], w[t + 3], bc);
        round!(e, f, g, h, a, b, c, d, K[t + 4], w[t + 4], bc);
        round!(d, e, f, g, h, a, b, c, K[t + 5], w[t + 5], bc);
        round!(c, d, e, f, g, h, a, b, K[t + 6], w[t + 6], bc);
        round!(b, c, d, e, f, g, h, a, K[t + 7], w[t + 7], bc);
    }
    for t in (16..80).step_by(16) {
        round!(a, b, c, d, e, f, g, h, K[t], next!(w, 0), bc);
        round!(h, a, b, c, d, e, f, g, K[t + 1], next!(w, 1), bc);
        round!(g, h, a, b, c, d, e, f, K[t + 2], next!(w, 2), bc);
        round!(f, g, h, a, b, c, d, e, K[t + 3], next!(w, 3), bc);
        round!(e, f, g, h, a, b, c, d, K[t + 4], next!(w, 4), bc);
        round!(d, e, f, g, h, a, b, c, K[t + 5], next!(w, 5), bc);
        round!(c, d, e, f, g, h, a, b, K[t + 6], next!(w, 6), bc);
        round!(b, c, d, e, f, g, h, a, K[t + 7], next!(w, 7), bc);
        round!(a, b, c, d, e, f, g, h, K[t + 8], next!(w, 8), bc);
        round!(h, a, b, c, d, e, f, g, K[t + 9], next!(w, 9), bc);
        round!(g, h, a, b, c, d, e, f, K[t + 10], next!(w, 10), bc);
        round!(f, g, h, a, b, c, d, e, K[t + 11], next!(w, 11), bc);
        round!(e, f, g, h, a, b, c, d, K[t + 12], next!(w, 12), bc);
        round!(d, e, f, g, h, a, b, c, K[t + 13], next!(w, 13), bc);
        round!(c, d, e, f, g, h, a, b, K[t + 14], next!(w, 14), bc);
        round!(b, c, d, e, f, g, h, a, K[t + 15], next!(w, 15), bc);
    }
    for (word, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
        *word = word.wrapping_add(value);
    }
}
