//! SHA-256 with the x86 SHA extensions (SHA-NI).
//!
//! `SHA256RNDS2` performs two rounds of FIPS 180-4 §6.2.2 step 3 on a state
//! split across two registers, `ABEF` and `CDGH` (the working variables
//! `a, b, e, f` and `c, d, g, h`, highest 32-bit lane first), taking
//! `W[t] + K[t]` for the two rounds from the low half of a third register.
//! After two rounds the old `ABEF` holds what `CDGH` should, so the two
//! registers trade roles every call. `SHA256MSG1` and `SHA256MSG2` compute
//! the σ0 and σ1 terms of the message schedule (step 1) four words at a
//! time; the `W[t-7]` term is added in between with an ordinary vector add.
//!
//! The state stays in registers across all the blocks of one call.

use core::arch::x86_64::{
    __m128i, _mm_add_epi32, _mm_alignr_epi8, _mm_extract_epi32, _mm_set_epi32, _mm_set_epi64x,
    _mm_sha256msg1_epu32, _mm_sha256msg2_epu32, _mm_sha256rnds2_epu32, _mm_shuffle_epi8,
    _mm_shuffle_epi32,
};

use crate::x86::load128;

use super::sha256::K;

/// Whether the CPU has the instructions this module uses.
#[inline]
pub(super) fn available() -> bool {
    std::arch::is_x86_feature_detected!("sha")
        && std::arch::is_x86_feature_detected!("sse4.1")
        && std::arch::is_x86_feature_detected!("ssse3")
}

/// Runs the compression function over `blocks`. Returns `false`, without
/// touching `state`, if the CPU lacks SHA-NI.
pub(super) fn compress_blocks(state: &mut [u32; 8], blocks: &[[u8; 64]]) -> bool {
    if !available() {
        return false;
    }
    // SAFETY: `available()` returned true just above, so the CPU supports
    // every target feature `compress_ni` enables.
    #[allow(unsafe_code)]
    unsafe {
        compress_ni(state, blocks);
    }
    true
}

/// The round constants as little-endian bytes, four per vector, so that
/// `K[t..t+4]` is a single load.
const K_LANES: [[u8; 16]; 16] = {
    let mut out = [[0u8; 16]; 16];
    let mut t = 0;
    while t < 64 {
        let bytes = K[t].to_le_bytes();
        let mut j = 0;
        while j < 4 {
            out[t / 4][(t % 4) * 4 + j] = bytes[j];
            j += 1;
        }
        t += 1;
    }
    out
};

// Four round constants per 16-byte entry cover all 64 rounds.
const _: () = assert!(4 * K_LANES.len() == K.len());

/// The next four schedule words from the previous sixteen (`w0` oldest).
#[inline]
#[target_feature(enable = "sha,sse2,ssse3,sse4.1")]
fn schedule(w0: __m128i, w1: __m128i, w2: __m128i, w3: __m128i) -> __m128i {
    // W[t-16] + σ0(W[t-15]), then + W[t-7], then + σ1(W[t-2]).
    let s = _mm_sha256msg1_epu32(w0, w1);
    let s = _mm_add_epi32(s, _mm_alignr_epi8::<4>(w3, w2));
    _mm_sha256msg2_epu32(s, w3)
}

#[target_feature(enable = "sha,sse2,ssse3,sse4.1")]
fn compress_ni(state: &mut [u32; 8], blocks: &[[u8; 64]]) {
    // Reverses the bytes of each 32-bit lane (the words are big-endian).
    let bswap = _mm_set_epi64x(0x0c0d_0e0f_0809_0a0b, 0x0405_0607_0001_0203);
    let [a, b, c, d, e, f, g, h] = state.map(|x| x as i32);
    let mut abef = _mm_set_epi32(a, b, e, f);
    let mut cdgh = _mm_set_epi32(c, d, g, h);

    // Four rounds from `t` with schedule words `w` = W[t..t+4].
    macro_rules! rounds4 {
        ($w:expr, $t:expr) => {{
            let wk = _mm_add_epi32($w, load128(&K_LANES[$t / 4]));
            cdgh = _mm_sha256rnds2_epu32(cdgh, abef, wk);
            abef = _mm_sha256rnds2_epu32(abef, cdgh, _mm_shuffle_epi32::<0x0e>(wk));
        }};
    }

    for block in blocks {
        let (abef_in, cdgh_in) = (abef, cdgh);
        let words = block.as_chunks::<16>().0;
        let mut w0 = _mm_shuffle_epi8(load128(&words[0]), bswap);
        let mut w1 = _mm_shuffle_epi8(load128(&words[1]), bswap);
        let mut w2 = _mm_shuffle_epi8(load128(&words[2]), bswap);
        let mut w3 = _mm_shuffle_epi8(load128(&words[3]), bswap);
        rounds4!(w0, 0);
        rounds4!(w1, 4);
        rounds4!(w2, 8);
        rounds4!(w3, 12);
        for t in [16, 32, 48] {
            w0 = schedule(w0, w1, w2, w3);
            rounds4!(w0, t);
            w1 = schedule(w1, w2, w3, w0);
            rounds4!(w1, t + 4);
            w2 = schedule(w2, w3, w0, w1);
            rounds4!(w2, t + 8);
            w3 = schedule(w3, w0, w1, w2);
            rounds4!(w3, t + 12);
        }
        abef = _mm_add_epi32(abef, abef_in);
        cdgh = _mm_add_epi32(cdgh, cdgh_in);
    }
    *state = [
        _mm_extract_epi32::<3>(abef),
        _mm_extract_epi32::<2>(abef),
        _mm_extract_epi32::<3>(cdgh),
        _mm_extract_epi32::<2>(cdgh),
        _mm_extract_epi32::<1>(abef),
        _mm_extract_epi32::<0>(abef),
        _mm_extract_epi32::<1>(cdgh),
        _mm_extract_epi32::<0>(cdgh),
    ]
    .map(|x| x as u32);
}
