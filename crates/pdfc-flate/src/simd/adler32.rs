//! Adler-32 with AVX2.
//!
//! 256-bit vectors are used even on AVX-512 CPUs: the checksum usually
//! runs in short bursts between stretches of scalar decoding, where the
//! clock-speed transitions of 512-bit integer multiplies cost more than the
//! wider vectors save (and long inputs are limited by memory bandwidth).
//!
//! The input is cut into chunks of `W = 32` bytes. For a run of `C`
//! chunks starting from sums `(a, b)`, with `S_c` the byte sum of chunk `c`
//! and `d_cj` its bytes,
//!
//! ```text
//! a' = a + Σ_c S_c
//! b' = b + C W a + W Σ_c (C - 1 - c) S_c + Σ_c Σ_j (W - j) d_cj
//! ```
//!
//! Per chunk the kernels add the chunk's byte sums (`PSADBW`) to one vector,
//! add that vector's previous value to a second one (which therefore ends
//! as `Σ_c (C - 1 - c) S_c`), and add the weighted byte sums
//! (`PMADDUBSW` against `W, W-1, …, 1`, then `PMADDWD` against ones) to a
//! third. Runs are short enough that no lane overflows; the lanes are then
//! summed and reduced modulo 65521 in 64-bit arithmetic.

use core::arch::x86_64::{
    __m256i, _mm256_add_epi32, _mm256_add_epi64, _mm256_extract_epi32, _mm256_extract_epi64,
    _mm256_madd_epi16, _mm256_maddubs_epi16, _mm256_sad_epu8, _mm256_set_epi8, _mm256_set1_epi16,
    _mm256_setzero_si256,
};

use super::load::load256;
use crate::adler32::{MODULUS, update_portable};

/// Chunks summed before the lanes are reduced. The weighted-sum lanes grow
/// by at most `4 * 32 * 255` per chunk, far below 2^32 after this many.
const RUN_CHUNKS: usize = 4096;
const _: () = assert!((RUN_CHUNKS as u64) * 4 * 32 * 255 < 1 << 32);

/// Advances the Adler-32 sums over `data` using the fastest kernel this CPU
/// supports, or returns `None` if it has none.
#[allow(unsafe_code)]
pub(crate) fn update(a: u32, b: u32, data: &[u8]) -> Option<(u32, u32)> {
    if std::is_x86_feature_detected!("avx2") {
        // SAFETY: `update_avx2` only requires `avx2`, checked just above.
        return Some(unsafe { update_avx2(a, b, data) });
    }
    None
}

/// Folds one run's lane totals into `(a, b)`: `bytes` bytes were summed,
/// `sum` is `Σ S_c`, `prev` is `Σ_c (C - 1 - c) S_c` and `weighted` is the
/// position-weighted byte sum, for chunks of `width` bytes.
#[inline]
fn finish_run(
    (a, b): (u32, u32),
    bytes: u64,
    width: u64,
    sum: u64,
    prev: u64,
    weighted: u64,
) -> (u32, u32) {
    let modulus = u64::from(MODULUS);
    let a64 = u64::from(a);
    let new_a = (a64 + sum) % modulus;
    let new_b = (u64::from(b) + (bytes % modulus) * a64 + width * prev + weighted) % modulus;
    debug_assert!(new_a < modulus && new_b < modulus);
    (new_a as u32, new_b as u32)
}

/// Sum of the four 64-bit lanes.
#[target_feature(enable = "avx2")]
#[inline]
fn sum_u64x4(v: __m256i) -> u64 {
    (_mm256_extract_epi64::<0>(v) as u64)
        .wrapping_add(_mm256_extract_epi64::<1>(v) as u64)
        .wrapping_add(_mm256_extract_epi64::<2>(v) as u64)
        .wrapping_add(_mm256_extract_epi64::<3>(v) as u64)
}

/// Sum of the eight 32-bit lanes.
#[target_feature(enable = "avx2")]
#[inline]
fn sum_u32x8(v: __m256i) -> u64 {
    [
        _mm256_extract_epi32::<0>(v),
        _mm256_extract_epi32::<1>(v),
        _mm256_extract_epi32::<2>(v),
        _mm256_extract_epi32::<3>(v),
        _mm256_extract_epi32::<4>(v),
        _mm256_extract_epi32::<5>(v),
        _mm256_extract_epi32::<6>(v),
        _mm256_extract_epi32::<7>(v),
    ]
    .iter()
    .map(|&lane| u64::from(lane as u32))
    .sum()
}

/// AVX2 kernel: 32-byte chunks.
#[target_feature(enable = "avx2")]
fn update_avx2(a: u32, b: u32, data: &[u8]) -> (u32, u32) {
    let weights = _mm256_set_epi8(
        1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
        26, 27, 28, 29, 30, 31, 32,
    );
    let ones = _mm256_set1_epi16(1);
    let zero = _mm256_setzero_si256();
    let mut sums = (a, b);
    let (chunks, tail) = data.as_chunks::<32>();
    for run in chunks.chunks(RUN_CHUNKS) {
        let mut s1 = zero;
        let mut prev = zero;
        let mut s2 = zero;
        for chunk in run {
            let v = load256(chunk);
            prev = _mm256_add_epi64(prev, s1);
            s1 = _mm256_add_epi64(s1, _mm256_sad_epu8(v, zero));
            s2 = _mm256_add_epi32(
                s2,
                _mm256_madd_epi16(_mm256_maddubs_epi16(v, weights), ones),
            );
        }
        sums = finish_run(
            sums,
            (run.len() * 32) as u64,
            32,
            sum_u64x4(s1),
            sum_u64x4(prev),
            sum_u32x8(s2),
        );
    }
    update_portable(sums.0, sums.1, tail)
}

#[cfg(test)]
mod tests {
    use super::update;
    use crate::adler32::update_portable;

    fn bytes(seed: u64, len: usize) -> Vec<u8> {
        let mut x = seed;
        (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 24) as u8
            })
            .collect()
    }

    #[test]
    fn simd_matches_portable_code() {
        let mut data = bytes(0xADD1E, 500_000);
        // A long run of 0xff stresses lane overflow.
        data[100_000..360_000].fill(0xff);
        let mut lengths: Vec<usize> = (0..300).collect();
        lengths.extend([4095, 4096, 4097, 131_072, 131_073, 262_145, 300_000]);
        for &len in &lengths {
            for offset in [0usize, 1, 5, 31, 100_001] {
                let slice = &data[offset..offset + len];
                for (a, b) in [(1, 0), (65_520, 65_520), (12_345, 54_321)] {
                    let expected = update_portable(a, b, slice);
                    if let Some(got) = update(a, b, slice) {
                        assert_eq!(got, expected, "len {len} offset {offset}");
                    }
                }
            }
        }
    }

    #[test]
    #[allow(unsafe_code)]
    fn avx2_kernel_matches_portable_code() {
        if !std::is_x86_feature_detected!("avx2") {
            return;
        }
        let mut data = bytes(99, 300_000);
        data[1000..290_000].fill(0xff);
        for len in [0, 1, 31, 32, 33, 1000, 131_071, 131_072, 131_105, 299_000] {
            // SAFETY: `avx2` was detected above.
            let got = unsafe { super::update_avx2(1, 0, &data[3..3 + len]) };
            assert_eq!(got, update_portable(1, 0, &data[3..3 + len]), "len {len}");
        }
    }
}
