//! SHA-256 (FIPS 180-4 §6.2).

use crate::buffer::BlockBuffer;
use crate::util::wipe;

/// Initial hash value: the first 32 bits of the fractional parts of the
/// square roots of the first eight primes (FIPS 180-4 §5.3.3).
pub(super) const H0: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

/// Round constants: the first 32 bits of the fractional parts of the cube
/// roots of the first 64 primes (FIPS 180-4 §4.2.2).
pub(super) const K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

/// Streaming SHA-256 hasher.
///
/// # Examples
///
/// ```
/// use pdfc_crypto::sha2::{self, Sha256};
/// let mut hasher = Sha256::new();
/// hasher.update(b"ab");
/// hasher.update(b"c");
/// assert_eq!(hasher.finalize(), sha2::sha256(b"abc"));
/// ```
#[derive(Clone)]
pub struct Sha256 {
    state: [u32; 8],
    buffer: BlockBuffer<64>,
    length: u64,
}

impl Sha256 {
    /// A hasher that has seen no input.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: H0,
            buffer: BlockBuffer::new(),
            length: 0,
        }
    }

    /// Appends `data` to the message.
    pub fn update(&mut self, data: &[u8]) {
        self.length = self.length.wrapping_add(data.len() as u64);
        let state = &mut self.state;
        self.buffer
            .update(data, |blocks| compress_blocks(state, blocks));
    }

    /// Completes the computation and returns the 32-byte digest.
    #[must_use]
    pub fn finalize(mut self) -> [u8; 32] {
        let bits = self.length.wrapping_mul(8).to_be_bytes();
        let state = &mut self.state;
        self.buffer
            .finish(&bits, |blocks| compress_blocks(state, blocks));
        let mut out = [0u8; 32];
        for (chunk, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(self.state) {
            chunk.copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Sha256 {
    fn drop(&mut self) {
        wipe(&mut self.state);
    }
}

/// One round with the working variables named in their current roles; the
/// caller rotates the names instead of moving values between them.
///
/// `Maj(a, b, c)` is computed as `b ^ ((a ^ b) & (b ^ c))`; `a ^ b` of this
/// round is `b ^ c` of the next, so it is carried in `$bc`.
macro_rules! round {
    ($a:ident, $b:ident, $c:ident, $d:ident, $e:ident, $f:ident, $g:ident, $h:ident, $k:expr, $w:expr, $bc:ident) => {
        let t1 = $h
            .wrapping_add($e.rotate_right(6) ^ $e.rotate_right(11) ^ $e.rotate_right(25))
            .wrapping_add($g ^ ($e & ($f ^ $g)))
            .wrapping_add($k)
            .wrapping_add($w);
        let ab = $a ^ $b;
        let t2 = ($a.rotate_right(2) ^ $a.rotate_right(13) ^ $a.rotate_right(22))
            .wrapping_add($b ^ (ab & $bc));
        $bc = ab;
        $d = $d.wrapping_add(t1);
        $h = t1.wrapping_add(t2);
    };
}

/// The next message schedule word (FIPS 180-4 §6.2.2 step 1), computed in
/// place in a 16-word window: `w[i]` holds `W[t - 16]` on entry and `W[t]`
/// on exit, where `t` is congruent to `i` mod 16. Interleaving these
/// updates with the rounds keeps the CPU's execution units busy while a
/// round waits on the previous one.
macro_rules! next {
    ($w:ident, $i:expr) => {{
        let w15 = $w[($i + 1) % 16];
        let w2 = $w[($i + 14) % 16];
        let s0 = w15.rotate_right(7) ^ w15.rotate_right(18) ^ (w15 >> 3);
        let s1 = w2.rotate_right(17) ^ w2.rotate_right(19) ^ (w2 >> 10);
        $w[$i] = $w[$i]
            .wrapping_add(s0)
            .wrapping_add($w[($i + 9) % 16])
            .wrapping_add(s1);
        $w[$i]
    }};
}

/// Runs the compression function over each block in turn, on SHA-NI when
/// the CPU has it.
#[inline]
pub(super) fn compress_blocks(state: &mut [u32; 8], blocks: &[[u8; 64]]) {
    #[cfg(target_arch = "x86_64")]
    if super::sha256_ni::compress_blocks(state, blocks) {
        return;
    }
    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    if std::arch::is_aarch64_feature_detected!("sha2") {
        // SAFETY: The CPU supports the required ARM SHA-256 instructions.
        #[allow(unsafe_code)]
        unsafe {
            super::arm::compress256(state, blocks);
        }
        return;
    }
    compress_soft(state, blocks);
}

/// The portable compression function over each block in turn.
pub(super) fn compress_soft(state: &mut [u32; 8], blocks: &[[u8; 64]]) {
    for block in blocks {
        compress(state, block);
    }
}

/// The SHA-256 compression function on one 64-byte block.
#[inline]
fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0u32; 16];
    for (word, bytes) in w.iter_mut().zip(block.as_chunks::<4>().0) {
        *word = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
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
    for t in (16..64).step_by(16) {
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
