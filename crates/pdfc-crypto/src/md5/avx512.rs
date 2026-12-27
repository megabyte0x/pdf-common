//! MD5 on AVX-512 vector registers.
//!
//! MD5 is one long chain of dependent steps, so its speed is set by the
//! latency of a step, `a = b + ((a + F(b, c, d) + X[k] + T[i]) <<< s)`:
//!
//! * `a + X[k] + T[i]` does not depend on the previous step and is
//!   computed off the chain;
//! * `F` is a single `VPTERNLOGD` for every round's Boolean function,
//!   where general-purpose code needs two dependent instructions for
//!   rounds 1 and 4;
//! * the rotation is a single `VPROLD`.
//!
//! That leaves four single-cycle operations per step on the chain, the
//! minimum for MD5 on this instruction set. The state words live in lane 0
//! of four 128-bit registers; the other lanes are ignored. Only 128-bit
//! operations are used: on current Intel cores, 512-bit operations in
//! flight take a vector port away from the 128-bit ones, which measurably
//! slowed the chain when `X[k] + T[i]` was computed in 512-bit registers.

use core::arch::x86_64::{
    _mm_add_epi32, _mm_add_epi64, _mm_cvtsi32_si128, _mm_cvtsi128_si32, _mm_rol_epi32,
    _mm_ternarylogic_epi32,
};

use super::T;

/// Whether the CPU has the instructions this module uses.
#[inline]
pub(super) fn available() -> bool {
    std::arch::is_x86_feature_detected!("avx512f")
        && std::arch::is_x86_feature_detected!("avx512vl")
}

/// Runs the compression function over `blocks`. Returns `false`, without
/// touching `state`, if the CPU lacks AVX-512F/VL.
pub(super) fn compress_blocks(state: &mut [u32; 4], blocks: &[[u8; 64]]) -> bool {
    if !available() {
        return false;
    }
    // SAFETY: `available()` returned true just above, so the CPU supports
    // every target feature `compress_avx512` enables.
    #[allow(unsafe_code)]
    unsafe {
        compress_avx512(state, blocks);
    }
    true
}

// Truth tables for VPTERNLOGD with operands in the order (d, c, b): bit
// `4d + 2c + b` of the immediate is the function's value. The instruction
// overwrites its first operand, so the compiler copies that operand
// first; putting the oldest word `d` there keeps the copy off the chain,
// which runs through `b`, the word the previous step produced.
/// `F(b, c, d) = (b & c) | (!b & d)`.
const F: i32 = 0xd8;
/// `G(b, c, d) = (b & d) | (c & !d)`.
const G: i32 = 0xac;
/// `H(b, c, d) = b ^ c ^ d`.
const H: i32 = 0x96;
/// `I(b, c, d) = c ^ (b | !d)`.
const I: i32 = 0x63;

/// Message word index of step `j` in round 1 (RFC 1321 §3.4), before
/// reduction mod 16.
const fn word_index_round1(j: usize) -> usize {
    j
}
/// Round 2's message word index.
const fn word_index_round2(j: usize) -> usize {
    5 * j + 1
}
/// Round 3's message word index.
const fn word_index_round3(j: usize) -> usize {
    3 * j + 5
}
/// Round 4's message word index.
const fn word_index_round4(j: usize) -> usize {
    7 * j
}

/// The compression function over `blocks`.
#[target_feature(enable = "avx512f,avx512vl")]
fn compress_avx512(state: &mut [u32; 4], blocks: &[[u8; 64]]) {
    let [mut a, mut b, mut c, mut d] = state.map(|v| _mm_cvtsi32_si128(v as i32));

    // Step `i` with message word `k` and rotation `s`.
    macro_rules! step {
        ($a:ident, $b:ident, $c:ident, $d:ident, $f:ident, $x:ident, $k:expr, $i:expr, $s:literal) => {
            let xt = _mm_cvtsi32_si128($x[$k].wrapping_add(T[$i]) as i32);
            // Added as 64-bit lanes: the low 32 bits of lane 0 are the
            // same, and the compiler cannot regroup a 64-bit add with the
            // 32-bit one below, so `(a + xt) + F` is not turned into
            // `(a + F) + xt`, which would put one more add on the chain.
            let axt = _mm_add_epi64($a, xt);
            let sum = _mm_add_epi32(axt, _mm_ternarylogic_epi32::<$f>($d, $c, $b));
            $a = _mm_add_epi32($b, _mm_rol_epi32::<$s>(sum));
        };
    }
    // Four steps of round `r` (0 to 3) starting at step `i`; the message
    // word of step `j` is `k(j)` (RFC 1321 §3.4).
    macro_rules! four {
        ($f:ident, $x:ident, $i:expr, $k:expr, $s0:literal, $s1:literal, $s2:literal, $s3:literal) => {
            step!(a, b, c, d, $f, $x, $k($i) % 16, $i, $s0);
            step!(d, a, b, c, $f, $x, $k($i + 1) % 16, $i + 1, $s1);
            step!(c, d, a, b, $f, $x, $k($i + 2) % 16, $i + 2, $s2);
            step!(b, c, d, a, $f, $x, $k($i + 3) % 16, $i + 3, $s3);
        };
    }
    for block in blocks {
        let mut x = [0u32; 16];
        for (word, bytes) in x.iter_mut().zip(block.as_chunks::<4>().0) {
            *word = u32::from_le_bytes(*bytes);
        }
        let (a0, b0, c0, d0) = (a, b, c, d);

        four!(F, x, 0, word_index_round1, 7, 12, 17, 22);
        four!(F, x, 4, word_index_round1, 7, 12, 17, 22);
        four!(F, x, 8, word_index_round1, 7, 12, 17, 22);
        four!(F, x, 12, word_index_round1, 7, 12, 17, 22);
        four!(G, x, 16, word_index_round2, 5, 9, 14, 20);
        four!(G, x, 20, word_index_round2, 5, 9, 14, 20);
        four!(G, x, 24, word_index_round2, 5, 9, 14, 20);
        four!(G, x, 28, word_index_round2, 5, 9, 14, 20);
        four!(H, x, 32, word_index_round3, 4, 11, 16, 23);
        four!(H, x, 36, word_index_round3, 4, 11, 16, 23);
        four!(H, x, 40, word_index_round3, 4, 11, 16, 23);
        four!(H, x, 44, word_index_round3, 4, 11, 16, 23);
        four!(I, x, 48, word_index_round4, 6, 10, 15, 21);
        four!(I, x, 52, word_index_round4, 6, 10, 15, 21);
        four!(I, x, 56, word_index_round4, 6, 10, 15, 21);
        four!(I, x, 60, word_index_round4, 6, 10, 15, 21);

        a = _mm_add_epi32(a, a0);
        b = _mm_add_epi32(b, b0);
        c = _mm_add_epi32(c, c0);
        d = _mm_add_epi32(d, d0);
    }
    *state = [a, b, c, d].map(|v| _mm_cvtsi128_si32(v) as u32);
}
