//! SHA-1 with the x86 SHA extensions (SHA-NI).
//!
//! `SHA1RNDS4` performs four rounds of FIPS 180-4 §6.1.2 step 3 on the
//! working variables `a, b, c, d` (highest 32-bit lane first), taking
//! `W[t..t+4]` with `e` already added to the first. Its immediate picks the
//! mixing function and the constant of the twenty rounds it belongs to.
//! `SHA1NEXTE` adds `e`, which is the `a` of four rounds before, rotated.
//! `SHA1MSG1` and `SHA1MSG2` compute the message schedule (step 1) four
//! words at a time, with one XOR between them for the `W[t-8]` term.
//!
//! On Intel cores with AVX-512 the schedule is computed with ordinary
//! vector instructions instead: `SHA1MSG2` takes four to five cycles there
//! on the execution unit that `SHA1RNDS4` needs, which cost a third of the
//! time of a block.
//!
//! The state stays in registers across all the blocks of one call.

use core::arch::x86_64::{
    __m128i, _mm_add_epi32, _mm_extract_epi32, _mm_set_epi32, _mm_set_epi64x, _mm_setzero_si128,
    _mm_sha1msg1_epu32, _mm_sha1msg2_epu32, _mm_sha1nexte_epu32, _mm_sha1rnds4_epu32,
    _mm_shuffle_epi8, _mm_xor_si128,
};
#[cfg(pdfc_avx512)]
#[clippy::msrv = "1.89"]
use core::arch::x86_64::{
    _mm_alignr_epi8, _mm_maskz_rol_epi32, _mm_rol_epi32, _mm_slli_si128, _mm_srli_si128,
    _mm_ternarylogic_epi32,
};

use crate::x86::load128;

/// Whether the CPU has the instructions this module uses.
#[inline]
pub(super) fn available() -> bool {
    std::arch::is_x86_feature_detected!("sha")
        && std::arch::is_x86_feature_detected!("sse4.1")
        && std::arch::is_x86_feature_detected!("ssse3")
}

/// Runs the compression function over `blocks`. Returns `false`, without
/// touching `state`, if the CPU lacks SHA-NI.
pub(super) fn compress_blocks(state: &mut [u32; 5], blocks: &[[u8; 64]]) -> bool {
    if !available() {
        return false;
    }
    #[cfg(pdfc_avx512)]
    if std::arch::is_x86_feature_detected!("avx512f")
        && std::arch::is_x86_feature_detected!("avx512vl")
    {
        // SAFETY: `available()` returned true above and AVX-512F and VL
        // were just detected, so the CPU supports every target feature
        // `compress_ni_avx512` enables.
        #[allow(unsafe_code)]
        unsafe {
            compress_ni_avx512(state, blocks);
        }
        return true;
    }
    compress_blocks_sse(state, blocks);
    true
}

/// [`compress_blocks`] without AVX-512, on a CPU that has SHA-NI.
pub(super) fn compress_blocks_sse(state: &mut [u32; 5], blocks: &[[u8; 64]]) {
    assert!(available());
    // SAFETY: `available()` returned true just above, so the CPU supports
    // every target feature `compress_ni` enables.
    #[allow(unsafe_code)]
    unsafe {
        compress_ni(state, blocks);
    }
}

/// The next four schedule words from the previous sixteen (`w0` oldest).
#[inline]
#[target_feature(enable = "sha,sse2,ssse3,sse4.1")]
fn schedule(w0: __m128i, w1: __m128i, w2: __m128i, w3: __m128i) -> __m128i {
    _mm_sha1msg2_epu32(_mm_xor_si128(_mm_sha1msg1_epu32(w0, w1), w2), w3)
}

/// [`schedule`] without the SHA instructions.
///
/// `W[t] = (W[t-3] ^ W[t-8] ^ W[t-14] ^ W[t-16]) <<< 1`. Of four words,
/// the last needs the first (`W[t-3]`), which is added in afterwards.
#[cfg(pdfc_avx512)]
#[clippy::msrv = "1.89"]
#[inline]
#[target_feature(enable = "avx512f,avx512vl,ssse3")]
fn schedule_near(w0: __m128i, w1: __m128i, w2: __m128i, w3: __m128i) -> __m128i {
    const XOR3: i32 = 0x96;
    // The oldest word of four is in the highest lane, so "two words later"
    // shifts toward the higher lanes.
    let two_later = _mm_alignr_epi8::<8>(w0, w1);
    let first_three_of_w3 = _mm_slli_si128::<4>(w3);
    let sum = _mm_ternarylogic_epi32::<XOR3>(w0, two_later, w2);
    let sum = _mm_rol_epi32::<1>(_mm_xor_si128(sum, first_three_of_w3));
    _mm_xor_si128(sum, _mm_rol_epi32::<1>(_mm_srli_si128::<12>(sum)))
}

/// [`schedule`] from word 32 on, where substituting the recurrence into
/// itself gives `W[t] = (W[t-6] ^ W[t-16] ^ W[t-28] ^ W[t-32]) <<< 2`, in
/// which no word of four depends on another.
#[cfg(pdfc_avx512)]
#[clippy::msrv = "1.89"]
#[inline]
#[target_feature(enable = "avx512f,avx512vl,ssse3")]
fn schedule_far(w: &[__m128i; 8]) -> __m128i {
    const XOR3: i32 = 0x96;
    let six_before = _mm_alignr_epi8::<8>(w[6], w[7]);
    let sum = _mm_ternarylogic_epi32::<XOR3>(w[0], w[1], w[4]);
    _mm_rol_epi32::<2>(_mm_xor_si128(sum, six_before))
}

/// `SHA1NEXTE` without the SHA instructions: `words` with the highest lane
/// of `abcd`, rotated, added to its highest lane. The rounds wait for the
/// instruction on the same Intel cores, 15 cycles in a block.
#[cfg(pdfc_avx512)]
#[clippy::msrv = "1.89"]
#[inline]
#[target_feature(enable = "avx512f,avx512vl")]
fn next_e(abcd: __m128i, words: __m128i) -> __m128i {
    const HIGHEST_LANE: u8 = 0b1000;
    _mm_add_epi32(words, _mm_maskz_rol_epi32::<30>(HIGHEST_LANE, abcd))
}

/// The twenty groups of four rounds. `$schedule` gives the message words of
/// a group from its number and the words of the groups before, and
/// `$next_e` adds the `e` of a group to its words.
macro_rules! compress {
    ($state:ident, $blocks:ident, $next_e:ident, $schedule:expr) => {{
        // Reverses all 16 bytes: the words are big-endian, and the first
        // of four belongs in the highest lane.
        let reverse = _mm_set_epi64x(0x0001_0203_0405_0607, 0x0809_0a0b_0c0d_0e0f);
        let [a, b, c, d, e] = $state.map(|word| word as i32);
        let mut abcd = _mm_set_epi32(a, b, c, d);
        let mut e0 = _mm_set_epi32(e, 0, 0, 0);

        for block in $blocks {
            let lanes = block.as_chunks::<16>().0;
            let mut w = [_mm_setzero_si128(); 20];
            for (words, bytes) in w.iter_mut().zip(lanes) {
                *words = _mm_shuffle_epi8(load128(bytes), reverse);
            }
            let (abcd_start, e_start) = (abcd, e0);

            // Before the first four rounds `e0` holds `e` itself; from then
            // on the `abcd` of four rounds ago, whose `a`, rotated, is `e`.
            let first = _mm_add_epi32(e0, w[0]);
            e0 = abcd;
            abcd = _mm_sha1rnds4_epu32::<0>(abcd, first);
            macro_rules! four {
                ($f:literal: $group0:literal) => {
                    if $group0 >= 4 {
                        w[$group0] = $schedule($group0, &w);
                    }
                    let sum = $next_e(e0, w[$group0]);
                    e0 = abcd;
                    abcd = _mm_sha1rnds4_epu32::<$f>(abcd, sum);
                };
                ($f:literal: $group0:literal $group1:literal $group2:literal $group3:literal $group4:literal) => {
                    four!($f: $group0);
                    four!($f: $group1);
                    four!($f: $group2);
                    four!($f: $group3);
                    four!($f: $group4);
                };
            }
            four!(0: 1);
            four!(0: 2);
            four!(0: 3);
            four!(0: 4);
            four!(1: 5 6 7 8 9);
            four!(2: 10 11 12 13 14);
            four!(3: 15 16 17 18 19);

            e0 = $next_e(e0, e_start);
            abcd = _mm_add_epi32(abcd, abcd_start);
        }
        *$state = [
            _mm_extract_epi32::<3>(abcd),
            _mm_extract_epi32::<2>(abcd),
            _mm_extract_epi32::<1>(abcd),
            _mm_extract_epi32::<0>(abcd),
            _mm_extract_epi32::<3>(e0),
        ]
        .map(|word| word as u32);
    }};
}

#[target_feature(enable = "sha,sse2,ssse3,sse4.1")]
fn compress_ni(state: &mut [u32; 5], blocks: &[[u8; 64]]) {
    compress!(
        state,
        blocks,
        _mm_sha1nexte_epu32,
        |group: usize, w: &[__m128i; 20]| schedule(
            w[group - 4],
            w[group - 3],
            w[group - 2],
            w[group - 1]
        )
    );
}

#[cfg(pdfc_avx512)]
#[clippy::msrv = "1.89"]
#[target_feature(enable = "sha,sse2,ssse3,sse4.1,avx512f,avx512vl")]
fn compress_ni_avx512(state: &mut [u32; 5], blocks: &[[u8; 64]]) {
    compress!(state, blocks, next_e, |group: usize, w: &[__m128i; 20]| {
        if group < 8 {
            schedule_near(w[group - 4], w[group - 3], w[group - 2], w[group - 1])
        } else {
            schedule_far(&[
                w[group - 8],
                w[group - 7],
                w[group - 6],
                w[group - 5],
                w[group - 4],
                w[group - 3],
                w[group - 2],
                w[group - 1],
            ])
        }
    });
}
