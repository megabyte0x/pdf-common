//! MD5 message digest (RFC 1321).
//!
//! MD5 is broken for collision resistance. It is here only because the PDF
//! standard security handler (ISO 32000-1 §7.6.3, revisions 2 to 4) is
//! defined in terms of it, and because the application fingerprints files
//! with it. Do not use it to authenticate data.

#[cfg(all(target_arch = "x86_64", pdfc_avx512))]
#[clippy::msrv = "1.89"]
mod avx512;
mod lanes;
#[cfg(test)]
mod tests;

use crate::buffer::BlockBuffer;
use crate::util::wipe;

/// The state before the first block (RFC 1321 §3.3).
const INITIAL: [u32; 4] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];

/// The digests of the first `len` bytes of many short messages, which takes
/// a fraction of the time of one [`digest`] each. PDF encryption up to
/// revision 4 derives a key for every object this way.
///
/// # Panics
///
/// If `len` is more than `N`. An `N` above 55 does not compile.
///
/// # Examples
///
/// ```
/// use pdfc_crypto::md5;
/// let digests = md5::digest_each(&[*b"abc ", *b"abd "], 3);
/// assert_eq!(digests, [md5::digest(b"abc"), md5::digest(b"abd")]);
/// ```
#[must_use]
pub fn digest_each<const N: usize>(messages: &[[u8; N]], len: usize) -> Vec<[u8; 16]> {
    lanes::digest_each(messages, len)
}

/// The digest of `data` in one call.
///
/// # Examples
///
/// ```
/// let digest = pdfc_crypto::md5::digest(b"abc");
/// assert_eq!(pdfc_crypto::to_hex(&digest), "900150983cd24fb0d6963f7d28e17f72");
/// ```
#[must_use]
pub fn digest(data: &[u8]) -> [u8; 16] {
    let mut hasher = Md5::new();
    hasher.update(data);
    hasher.finalize()
}

/// Streaming MD5 hasher.
///
/// Feed input with [`Md5::update`] in pieces of any size, then call
/// [`Md5::finalize`]. Cloning a hasher forks the computation, which is
/// useful for hashing a common prefix once.
///
/// # Examples
///
/// ```
/// use pdfc_crypto::md5::{self, Md5};
/// let mut hasher = Md5::new();
/// hasher.update(b"a");
/// hasher.update(b"bc");
/// assert_eq!(hasher.finalize(), md5::digest(b"abc"));
/// ```
#[derive(Clone)]
pub struct Md5 {
    state: [u32; 4],
    buffer: BlockBuffer<64>,
    length: u64,
}

impl Md5 {
    /// A hasher that has seen no input.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: INITIAL,
            buffer: BlockBuffer::new(),
            length: 0,
        }
    }

    /// Appends `data` to the message.
    pub fn update(&mut self, data: &[u8]) {
        // RFC 1321 §3.2: the length is taken modulo 2^64.
        self.length = self.length.wrapping_add(data.len() as u64);
        let state = &mut self.state;
        self.buffer
            .update(data, |blocks| compress_blocks(state, blocks));
    }

    /// Completes the computation and returns the 16-byte digest.
    #[must_use]
    pub fn finalize(mut self) -> [u8; 16] {
        let bits = self.length.wrapping_mul(8).to_le_bytes();
        let state = &mut self.state;
        self.buffer
            .finish(&bits, |blocks| compress_blocks(state, blocks));
        let mut out = [0u8; 16];
        for (chunk, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(self.state) {
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        out
    }
}

impl Default for Md5 {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Md5 {
    fn drop(&mut self) {
        wipe(&mut self.state);
    }
}

/// The 64 additive constants: `floor(2^32 * |sin(i + 1)|)` (RFC 1321 §3.4).
pub(super) const T: [u32; 64] = [
    0xd76a_a478,
    0xe8c7_b756,
    0x2420_70db,
    0xc1bd_ceee,
    0xf57c_0faf,
    0x4787_c62a,
    0xa830_4613,
    0xfd46_9501,
    0x6980_98d8,
    0x8b44_f7af,
    0xffff_5bb1,
    0x895c_d7be,
    0x6b90_1122,
    0xfd98_7193,
    0xa679_438e,
    0x49b4_0821,
    0xf61e_2562,
    0xc040_b340,
    0x265e_5a51,
    0xe9b6_c7aa,
    0xd62f_105d,
    0x0244_1453,
    0xd8a1_e681,
    0xe7d3_fbc8,
    0x21e1_cde6,
    0xc337_07d6,
    0xf4d5_0d87,
    0x455a_14ed,
    0xa9e3_e905,
    0xfcef_a3f8,
    0x676f_02d9,
    0x8d2a_4c8a,
    0xfffa_3942,
    0x8771_f681,
    0x6d9d_6122,
    0xfde5_380c,
    0xa4be_ea44,
    0x4bde_cfa9,
    0xf6bb_4b60,
    0xbebf_bc70,
    0x289b_7ec6,
    0xeaa1_27fa,
    0xd4ef_3085,
    0x0488_1d05,
    0xd9d4_d039,
    0xe6db_99e5,
    0x1fa2_7cf8,
    0xc4ac_5665,
    0xf429_2244,
    0x432a_ff97,
    0xab94_23a7,
    0xfc93_a039,
    0x655b_59c3,
    0x8f0c_cc92,
    0xffef_f47d,
    0x8584_5dd1,
    0x6fa8_7e4f,
    0xfe2c_e6e0,
    0xa301_4314,
    0x4e08_11a1,
    0xf753_7e82,
    0xbd3a_f235,
    0x2ad7_d2bb,
    0xeb86_d391,
];

/// How the round functions are evaluated.
///
/// Each MD5 step is `a = b + ((a + x + t + f(b, c, d)) <<< s)`, and the
/// steps form one serial chain through `b`. Only the part of `f` that
/// reads `b` has to wait; `c` and `d` are older, so terms built from them
/// alone can be computed while the previous step is still in flight. The
/// round code below is written in that shape, with the `b`-independent
/// terms passed through [`Logic::opaque`].
trait Logic {
    /// Returns `x` unchanged. [`Scheduled`] hides the value from the
    /// optimiser so it is not folded back into the expression that
    /// consumes it, which would put more operations on the chain.
    fn opaque(x: u32) -> u32;
}

/// Leaves the association to the compiler: the portable reference, which
/// the tests compare [`Scheduled`] against.
#[cfg_attr(any(target_arch = "aarch64", target_arch = "x86_64"), allow(dead_code))]
struct Plain;

impl Logic for Plain {
    #[inline]
    fn opaque(x: u32) -> u32 {
        x
    }
}

/// Keeps the association as written. On `AArch64`, LLVM otherwise turns
/// `d ^ (b & (c ^ d))` into `(b & c) | (d & !b)` (three dependent
/// operations after `b` instead of two) and `(c & !d) + (b & d)` into
/// `(c & !d) | (b & d)`, which cannot be re-associated into the sum. Each
/// costs a cycle per step on the serial chain.
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
struct Scheduled;

#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
impl Logic for Scheduled {
    #[inline]
    #[allow(unsafe_code)]
    fn opaque(mut x: u32) -> u32 {
        // SAFETY: A template that only names its one in/out register
        // operand in a comment executes no instruction, touches no memory
        // and reads no flags; it only stops the optimiser from seeing
        // through `x`.
        #[cfg(target_arch = "aarch64")]
        unsafe {
            core::arch::asm!("/* {0:w} */", inout(reg) x, options(pure, nomem, nostack, preserves_flags));
        }
        // SAFETY: As above.
        #[cfg(target_arch = "x86_64")]
        unsafe {
            core::arch::asm!("/* {0:e} */", inout(reg) x, options(pure, nomem, nostack, preserves_flags));
        }
        x
    }
}

/// Applies one round step: `a = b + ((a + x + t + pre + post) <<< s)`,
/// where `pre` does not depend on `b` and `post` does. The sum is ordered
/// so that everything but `post` is computed off the critical path.
macro_rules! step {
    ($a:ident, $b:ident, $pre:expr, $post:expr, $x:expr, $t:expr, $s:expr) => {
        $a = $b.wrapping_add(
            $a.wrapping_add($x)
                .wrapping_add($t)
                .wrapping_add($pre)
                .wrapping_add($post)
                .rotate_left($s),
        );
    };
}

/// Runs the compression function over each block in turn.
#[inline]
fn compress_blocks(state: &mut [u32; 4], blocks: &[[u8; 64]]) {
    #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
    if avx512::compress_blocks(state, blocks) {
        return;
    }
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    {
        compress_scheduled(state, blocks);
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        compress_soft(state, blocks);
    }
}

/// The portable compression function over each block in turn.
#[cfg_attr(any(target_arch = "aarch64", target_arch = "x86_64"), allow(dead_code))]
pub(super) fn compress_soft(state: &mut [u32; 4], blocks: &[[u8; 64]]) {
    for block in blocks {
        compress::<Plain>(state, block);
    }
}

/// The same computation with the association fixed (see [`Scheduled`]).
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
pub(super) fn compress_scheduled(state: &mut [u32; 4], blocks: &[[u8; 64]]) {
    for block in blocks {
        compress::<Scheduled>(state, block);
    }
}

/// The MD5 compression function on one 64-byte block.
#[inline]
fn compress<L: Logic>(state: &mut [u32; 4], block: &[u8; 64]) {
    let mut x = [0u32; 16];
    for (word, bytes) in x.iter_mut().zip(block.as_chunks::<4>().0) {
        *word = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    }
    let [mut a, mut b, mut c, mut d] = *state;

    // Round 1: F(b, c, d) = (b & c) | (!b & d) = d ^ (b & (c ^ d)), message
    // words in order. `c ^ d` is ready before `b` is.
    for i in (0..16).step_by(4) {
        step!(a, b, 0, d ^ (b & L::opaque(c ^ d)), x[i], T[i], 7);
        step!(d, a, 0, c ^ (a & L::opaque(b ^ c)), x[i + 1], T[i + 1], 12);
        step!(c, d, 0, b ^ (d & L::opaque(a ^ b)), x[i + 2], T[i + 2], 17);
        step!(b, c, 0, a ^ (c & L::opaque(d ^ a)), x[i + 3], T[i + 3], 22);
    }
    // Round 2: G(b, c, d) = (b & d) | (c & !d), message word (5i + 1) mod 16.
    // The two terms share no set bits, so `|` can be `+`, and `c & !d`
    // joins the sum before `b` is known.
    for i in (16..32).step_by(4) {
        step!(a, b, L::opaque(c & !d), b & d, x[(5 * i + 1) % 16], T[i], 5);
        step!(
            d,
            a,
            L::opaque(b & !c),
            a & c,
            x[(5 * i + 6) % 16],
            T[i + 1],
            9
        );
        step!(
            c,
            d,
            L::opaque(a & !b),
            d & b,
            x[(5 * i + 11) % 16],
            T[i + 2],
            14
        );
        step!(
            b,
            c,
            L::opaque(d & !a),
            c & a,
            x[(5 * i + 16) % 16],
            T[i + 3],
            20
        );
    }
    // Round 3: H(b, c, d) = b ^ c ^ d, message word (3i + 5) mod 16.
    for i in (32..48).step_by(4) {
        step!(a, b, 0, b ^ L::opaque(c ^ d), x[(3 * i + 5) % 16], T[i], 4);
        step!(
            d,
            a,
            0,
            a ^ L::opaque(b ^ c),
            x[(3 * i + 8) % 16],
            T[i + 1],
            11
        );
        step!(
            c,
            d,
            0,
            d ^ L::opaque(a ^ b),
            x[(3 * i + 11) % 16],
            T[i + 2],
            16
        );
        step!(
            b,
            c,
            0,
            c ^ L::opaque(d ^ a),
            x[(3 * i + 14) % 16],
            T[i + 3],
            23
        );
    }
    // Round 4: I(b, c, d) = c ^ (b | !d), message word 7i mod 16. `b | !d`
    // is one instruction (`orn`), so nothing to hoist.
    for i in (48..64).step_by(4) {
        step!(a, b, 0, c ^ (b | !d), x[(7 * i) % 16], T[i], 6);
        step!(d, a, 0, b ^ (a | !c), x[(7 * i + 7) % 16], T[i + 1], 10);
        step!(c, d, 0, a ^ (d | !b), x[(7 * i + 14) % 16], T[i + 2], 15);
        step!(b, c, 0, d ^ (c | !a), x[(7 * i + 21) % 16], T[i + 3], 21);
    }

    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
}
