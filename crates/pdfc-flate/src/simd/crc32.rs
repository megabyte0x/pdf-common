//! CRC-32 by carry-less multiplication ("folding").
//!
//! The input is viewed as one long polynomial over GF(2). In the reflected
//! bit order CRC-32 uses, sixteen bytes loaded little-endian form a 128-bit
//! value whose bit `k` is the coefficient of `x^(127 - k)`, counted from the
//! end of those bytes. An accumulator `A` that stands for everything up to
//! the end of its block can be carried `T` bits further along the message
//! with two 64 x 64-bit carry-less products: writing `A = H x^64 + L`,
//!
//! ```text
//! A x^T = H x^(64 + T) + L x^T  ≡  H (x^(T + 63) mod P) x + L (x^(T - 1) mod P) x   (mod P)
//! ```
//!
//! where the extra factor `x` is absorbed by how `PCLMULQDQ` aligns the
//! product of two reflected 64-bit operands. The result is congruent to
//! `A x^T` modulo the CRC polynomial `P`, still fits in 128 bits, and is
//! added (XOR) into the block `T` bits later. Several accumulators run side by
//! side to hide the multiplier latency and are merged the same way at the
//! end. The last 128-bit accumulator is itself a 16-byte message whose CRC
//! from a zero register is the CRC of everything folded into it, so the
//! final reduction reuses the table code, as does any tail shorter than a
//! block. The caller's register is added (XOR) into the first four bytes, which
//! is equivalent to starting from it.
//!
//! The constants are derived at compile time from the polynomial
//! (`x^n mod P` by square-and-multiply in [`crate::crc32`]).

use core::arch::x86_64::{
    __m128i, _mm_clmulepi64_si128, _mm_cvtsi128_si64, _mm_extract_epi64, _mm_set_epi64x,
    _mm_xor_si128,
};

use super::load::load128;
use crate::crc32::{update_serial, x_pow};

/// Folding constants for a distance of `bits` bits: `x^(bits + 63) mod P`
/// for the high-degree half (low quadword) and `x^(bits - 1) mod P` for the
/// low-degree half, each as a reflected 64-bit operand.
const fn fold_constants(bits: u64) -> (i64, i64) {
    (reflect64(x_pow(bits + 63)), reflect64(x_pow(bits - 1)))
}

/// Moves a reflected 32-bit polynomial (bit 31 = `x^0`) into a reflected
/// 64-bit operand (bit 63 = `x^0`).
const fn reflect64(r: u32) -> i64 {
    ((r as u64) << 32) as i64
}

/// Fold distance of one 16-byte block.
const K_128: (i64, i64) = fold_constants(128);
/// Fold distance of four blocks (64 bytes).
const K_512: (i64, i64) = fold_constants(512);

/// Advances a pre-inverted CRC register over `data` using the fastest
/// kernel this CPU supports, or returns `None` if it has none.
#[allow(unsafe_code)]
pub(crate) fn update(state: u32, data: &[u8]) -> Option<u32> {
    #[cfg(pdfc_avx512)]
    if data.len() >= avx512::LENGTH_MIN
        && std::is_x86_feature_detected!("avx512f")
        && std::is_x86_feature_detected!("vpclmulqdq")
        && std::is_x86_feature_detected!("pclmulqdq")
        && std::is_x86_feature_detected!("sse4.1")
    {
        // SAFETY: `update_avx512` only requires the four target features
        // checked just above.
        return Some(unsafe { avx512::update_avx512(state, data) });
    }
    if std::is_x86_feature_detected!("pclmulqdq") && std::is_x86_feature_detected!("sse4.1") {
        // SAFETY: `update_pclmul` only requires `pclmulqdq` and `sse4.1`,
        // both checked just above.
        return Some(unsafe { update_pclmul(state, data) });
    }
    None
}

/// The 16 bytes held in `v`, in memory order.
#[target_feature(enable = "sse4.1")]
#[inline]
fn store128(v: __m128i) -> [u8; 16] {
    let lo = _mm_cvtsi128_si64(v).to_le_bytes();
    let hi = _mm_extract_epi64::<1>(v).to_le_bytes();
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&lo);
    out[8..].copy_from_slice(&hi);
    out
}

/// Carries `acc` forward by the distance `k` was built for and adds `next`.
#[target_feature(enable = "pclmulqdq")]
#[inline]
fn fold128(acc: __m128i, k: __m128i, next: __m128i) -> __m128i {
    let high = _mm_clmulepi64_si128::<0x00>(acc, k);
    let low = _mm_clmulepi64_si128::<0x11>(acc, k);
    _mm_xor_si128(_mm_xor_si128(high, low), next)
}

/// Vector form of a constant pair from [`fold_constants`].
#[target_feature(enable = "sse2")]
#[inline]
fn constants128((high, low): (i64, i64)) -> __m128i {
    _mm_set_epi64x(low, high)
}

/// 128-bit PCLMULQDQ kernel: four accumulators, 64 bytes per step.
#[target_feature(enable = "pclmulqdq,sse4.1")]
fn update_pclmul(state: u32, data: &[u8]) -> u32 {
    let (blocks, tail) = data.as_chunks::<16>();
    if blocks.len() < 4 {
        return update_serial(state, data);
    }
    debug_assert!(tail.len() < 16);
    let first = _mm_xor_si128(load128(&blocks[0]), _mm_set_epi64x(0, i64::from(state)));
    let mut acc = [
        first,
        load128(&blocks[1]),
        load128(&blocks[2]),
        load128(&blocks[3]),
    ];
    let k512 = constants128(K_512);
    let (groups, rest) = blocks[4..].as_chunks::<4>();
    for group in groups {
        for (a, block) in acc.iter_mut().zip(group) {
            *a = fold128(*a, k512, load128(block));
        }
    }
    let k128 = constants128(K_128);
    let mut sum = fold128(acc[0], k128, acc[1]);
    sum = fold128(sum, k128, acc[2]);
    sum = fold128(sum, k128, acc[3]);
    for block in rest {
        sum = fold128(sum, k128, load128(block));
    }
    let folded = update_serial(0, &store128(sum));
    update_serial(folded, tail)
}

/// AVX-512 VPCLMULQDQ kernel (needs Rust 1.89 to build).
#[cfg(pdfc_avx512)]
// `build.rs` sets `pdfc_avx512` only on compilers (1.89+) that have these
// intrinsics, so the MSRV lint does not apply here.
#[allow(clippy::incompatible_msrv)]
mod avx512 {
    use core::arch::x86_64::{
        __m512i, _mm_xor_si128, _mm512_clmulepi64_epi128, _mm512_extracti32x4_epi32,
        _mm512_set_epi64, _mm512_ternarylogic_epi64, _mm512_xor_si512,
    };

    use super::{K_128, K_512, constants128, fold_constants, fold128, load128, store128};
    use crate::crc32::update_serial;

    /// Shortest input worth the set-up of this kernel.
    pub(super) const LENGTH_MIN: usize = 256;

    /// Fold distance of the main loop: four 64-byte vectors.
    const K_2048: (i64, i64) = fold_constants(2048);
    /// Fold distances that bring lanes 0, 1 and 2 of a vector level with lane 3.
    const K_384: (i64, i64) = fold_constants(384);
    const K_256: (i64, i64) = fold_constants(256);

    /// Loads 64 bytes with `xor` added to the first quadword.
    #[target_feature(enable = "avx512f")]
    #[inline]
    fn load512(chunk: &[u8; 64], xor: u64) -> __m512i {
        _mm512_xor_si512(
            crate::simd::load::load512(chunk),
            _mm512_set_epi64(0, 0, 0, 0, 0, 0, 0, xor as i64),
        )
    }

    /// The same constant pair in all four 128-bit lanes.
    #[target_feature(enable = "avx512f")]
    #[inline]
    fn constants512((high, low): (i64, i64)) -> __m512i {
        _mm512_set_epi64(low, high, low, high, low, high, low, high)
    }

    /// [`super::fold128`] on four lanes at once.
    #[target_feature(enable = "avx512f,vpclmulqdq")]
    #[inline]
    fn fold512(acc: __m512i, k: __m512i, next: __m512i) -> __m512i {
        let high = _mm512_clmulepi64_epi128::<0x00>(acc, k);
        let low = _mm512_clmulepi64_epi128::<0x11>(acc, k);
        _mm512_ternarylogic_epi64::<0x96>(high, low, next)
    }

    /// Four 512-bit accumulators, 256 bytes per step. Requires
    /// `data.len() >= LENGTH_MIN`.
    ///
    /// On large inputs this runs at the core's memory bandwidth; a single
    /// sequential stream already keeps as many cache-line fetches in flight
    /// as several interleaved ones or software prefetching would.
    #[target_feature(enable = "avx512f,vpclmulqdq,pclmulqdq,sse4.1")]
    pub(super) fn update_avx512(state: u32, data: &[u8]) -> u32 {
        let (chunks, tail) = data.as_chunks::<64>();
        if chunks.len() < 4 {
            return super::update_pclmul(state, data);
        }
        let mut acc = [
            load512(&chunks[0], u64::from(state)),
            load512(&chunks[1], 0),
            load512(&chunks[2], 0),
            load512(&chunks[3], 0),
        ];
        let k2048 = constants512(K_2048);
        let (groups, rest) = chunks[4..].as_chunks::<4>();
        for group in groups {
            for (a, chunk) in acc.iter_mut().zip(group) {
                *a = fold512(*a, k2048, load512(chunk, 0));
            }
        }
        finish(&acc, rest, tail)
    }

    /// Merges four accumulators, folds in the remaining whole chunks and
    /// the tail, and returns the CRC register.
    #[target_feature(enable = "avx512f,vpclmulqdq,pclmulqdq,sse4.1")]
    fn finish(acc: &[__m512i; 4], rest: &[[u8; 64]], tail: &[u8]) -> u32 {
        let k512 = constants512(K_512);
        let mut sum = fold512(acc[0], k512, acc[1]);
        sum = fold512(sum, k512, acc[2]);
        sum = fold512(sum, k512, acc[3]);
        for chunk in rest {
            sum = fold512(sum, k512, load512(chunk, 0));
        }
        // Bring lanes 0..=2 level with lane 3 and add them all up.
        let (k384, k256, k128) = (K_384, K_256, K_128);
        let lanes = _mm512_set_epi64(0, 0, k128.1, k128.0, k256.1, k256.0, k384.1, k384.0);
        let lanes = fold512(sum, lanes, _mm512_set_epi64(0, 0, 0, 0, 0, 0, 0, 0));
        let mut acc128 = _mm_xor_si128(
            _mm_xor_si128(
                _mm512_extracti32x4_epi32::<0>(lanes),
                _mm512_extracti32x4_epi32::<1>(lanes),
            ),
            _mm_xor_si128(
                _mm512_extracti32x4_epi32::<2>(lanes),
                _mm512_extracti32x4_epi32::<3>(sum),
            ),
        );
        let (blocks, tail) = tail.as_chunks::<16>();
        let k = constants128(K_128);
        for block in blocks {
            acc128 = fold128(acc128, k, load128(block));
        }
        let folded = update_serial(0, &store128(acc128));
        update_serial(folded, tail)
    }
}

#[cfg(test)]
mod tests {
    use super::update;
    use crate::crc32::update_serial;

    /// Deterministic xorshift64 bytes.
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
    fn simd_matches_table_code() {
        let data = bytes(0x00C0_FFEE, 70_000);
        let mut lengths: Vec<usize> = (0..600).collect();
        lengths.extend([1023, 1024, 1025, 4095, 4096, 4097, 65_536, 69_000]);
        for &len in &lengths {
            for offset in [0usize, 1, 3, 7, 13] {
                let slice = &data[offset..offset + len];
                for state in [!0u32, 0, 0x1234_5678] {
                    let expected = update_serial(state, slice);
                    if let Some(got) = update(state, slice) {
                        assert_eq!(got, expected, "len {len} offset {offset} state {state:#x}");
                    }
                }
            }
        }
    }

    #[test]
    #[allow(unsafe_code)]
    fn pclmul_kernel_matches_table_code() {
        if !(std::is_x86_feature_detected!("pclmulqdq") && std::is_x86_feature_detected!("sse4.1"))
        {
            return;
        }
        let data = bytes(7, 5_000);
        for len in (0..4_000).step_by(7) {
            let slice = &data[len % 5..len % 5 + len];
            // SAFETY: both required features were detected above.
            let got = unsafe { super::update_pclmul(!0, slice) };
            assert_eq!(got, update_serial(!0, slice), "len {len}");
        }
    }
}
