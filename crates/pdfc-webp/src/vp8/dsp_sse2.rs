//! SSE2 build of the inverse DCT of RFC 6386 section 14.3, bit-exact with
//! the portable [`super::dsp`] code for every input, hostile ones
//! included: the second pass keeps the portable code's 32-bit wrapping
//! arithmetic. SSE2 is part of the x86-64 baseline; tests compare the two.

use core::arch::x86_64::{
    __m128i, _mm_add_epi32, _mm_cvtsi32_si128, _mm_cvtsi64_si128, _mm_cvtsi128_si32, _mm_mul_epu32,
    _mm_mulhi_epi16, _mm_packs_epi32, _mm_packus_epi16, _mm_set1_epi16, _mm_set1_epi32,
    _mm_setzero_si128, _mm_shuffle_epi32, _mm_srai_epi32, _mm_srli_epi64, _mm_sub_epi32,
    _mm_unpackhi_epi32, _mm_unpackhi_epi64, _mm_unpacklo_epi8, _mm_unpacklo_epi16,
    _mm_unpacklo_epi32, _mm_unpacklo_epi64,
};

/// `cos(pi/8) * sqrt(2) - 1` and `sin(pi/8) * sqrt(2)` in 16-bit fixed
/// point, as in the portable code.
const COS_MINUS_1: i32 = 20_091;
const SIN: i32 = 35_468;

/// Four coefficients from `at`, as 16-bit lanes.
#[inline]
#[target_feature(enable = "sse2")]
fn load4(coeffs: &[i16], at: usize) -> __m128i {
    let window: &[i16] = &coeffs[at..at + 4];
    let quad: [i16; 4] = window.first_chunk().copied().unwrap_or([0; 4]);
    let bits = u64::from(quad[0] as u16)
        | u64::from(quad[1] as u16) << 16
        | u64::from(quad[2] as u16) << 32
        | u64::from(quad[3] as u16) << 48;
    _mm_cvtsi64_si128(bits as i64)
}

/// Sign-extends the low four 16-bit lanes to 32 bits.
#[inline]
#[target_feature(enable = "sse2")]
fn widen(v: __m128i) -> __m128i {
    _mm_srai_epi32::<16>(_mm_unpacklo_epi16(v, v))
}

/// `(x * k) >> 16` of 16-bit `x` for `k` below 2^16, exact, in 32-bit
/// lanes: the high half of the 16-bit product, plus `x` when `k` does
/// not fit a signed 16-bit factor.
#[inline]
#[target_feature(enable = "sse2")]
fn mul16(x: __m128i, k: i32) -> __m128i {
    if k < 1 << 15 {
        widen(_mm_mulhi_epi16(x, _mm_set1_epi16(k as i16)))
    } else {
        // (x * (k - 2^16)) >> 16 is ((x * k) >> 16) - x, exactly.
        let high = widen(_mm_mulhi_epi16(x, _mm_set1_epi16((k - (1 << 16)) as i16)));
        _mm_add_epi32(high, widen(x))
    }
}

/// `x.wrapping_mul(k)` of 32-bit lanes.
#[inline]
#[target_feature(enable = "sse2")]
fn mul32(x: __m128i, k: i32) -> __m128i {
    let factor = _mm_set1_epi32(k);
    let even = _mm_mul_epu32(x, factor);
    let odd = _mm_mul_epu32(_mm_srli_epi64::<32>(x), factor);
    // The low 32 bits of each 64-bit product are the wrapping product.
    let even = _mm_shuffle_epi32::<0b00_00_10_00>(even);
    let odd = _mm_shuffle_epi32::<0b00_00_10_00>(odd);
    _mm_unpacklo_epi32(even, odd)
}

/// Transposes a 4x4 matrix of 32-bit values held one row per vector.
#[inline]
#[target_feature(enable = "sse2")]
fn transpose(rows: [__m128i; 4]) -> [__m128i; 4] {
    let a = _mm_unpacklo_epi32(rows[0], rows[1]);
    let b = _mm_unpacklo_epi32(rows[2], rows[3]);
    let c = _mm_unpackhi_epi32(rows[0], rows[1]);
    let d = _mm_unpackhi_epi32(rows[2], rows[3]);
    [
        _mm_unpacklo_epi64(a, b),
        _mm_unpackhi_epi64(a, b),
        _mm_unpacklo_epi64(c, d),
        _mm_unpackhi_epi64(c, d),
    ]
}

/// See [`super::dsp::idct_add`].
#[target_feature(enable = "sse2")]
pub(super) fn idct_add(coeffs: &[i16], dst: &mut [u8], stride: usize) {
    assert!(coeffs.len() >= 16 && dst.len() >= 3 * stride + 4);
    // Vertical pass: lane i is column i. Inputs are 16-bit, so these
    // products are exact and no sum overflows 32 bits.
    let [r0, r4, r8, r12] = [0, 4, 8, 12].map(|at| load4(coeffs, at));
    let (i0, i8) = (widen(r0), widen(r8));
    let a = _mm_add_epi32(i0, i8);
    let b = _mm_sub_epi32(i0, i8);
    let cos = |x: __m128i| _mm_add_epi32(widen(x), mul16(x, COS_MINUS_1));
    let c = _mm_sub_epi32(mul16(r4, SIN), cos(r12));
    let d = _mm_add_epi32(cos(r4), mul16(r12, SIN));
    let tmp = [
        _mm_add_epi32(a, d),
        _mm_add_epi32(b, c),
        _mm_sub_epi32(b, c),
        _mm_sub_epi32(a, d),
    ];
    // Horizontal pass on the transpose: lane r is row r. Wrapping
    // 32-bit arithmetic, as in the portable code.
    let [t0, t1, t2, t3] = transpose(tmp);
    let mul_cos = |x: __m128i| _mm_add_epi32(x, _mm_srai_epi32::<16>(mul32(x, COS_MINUS_1)));
    let mul_sin = |x: __m128i| _mm_srai_epi32::<16>(mul32(x, SIN));
    let a = _mm_add_epi32(t0, t2);
    let b = _mm_sub_epi32(t0, t2);
    let c = _mm_sub_epi32(mul_sin(t1), mul_cos(t3));
    let d = _mm_add_epi32(mul_cos(t1), mul_sin(t3));
    let four = _mm_set1_epi32(4);
    let rounded = |v: __m128i| _mm_srai_epi32::<3>(_mm_add_epi32(v, four));
    // Columns of the result, lane r being row r; back to rows.
    let rows = transpose([
        rounded(_mm_add_epi32(a, d)),
        rounded(_mm_add_epi32(b, c)),
        rounded(_mm_sub_epi32(b, c)),
        rounded(_mm_sub_epi32(a, d)),
    ]);
    let zero = _mm_setzero_si128();
    for (r, residual) in rows.into_iter().enumerate() {
        let row: &mut [u8] = &mut dst[r * stride..r * stride + 4];
        let Some(pixels) = row.first_chunk_mut::<4>() else {
            continue;
        };
        let before = _mm_unpacklo_epi16(
            _mm_unpacklo_epi8(_mm_cvtsi32_si128(i32::from_le_bytes(*pixels)), zero),
            zero,
        );
        // Below 2^28 + 255 in magnitude: saturating to 16 bits, then to
        // bytes, clamps to 0..=255 as the portable code does.
        let sum = _mm_add_epi32(before, residual);
        let words = _mm_packs_epi32(sum, sum);
        *pixels = _mm_cvtsi128_si32(_mm_packus_epi16(words, words)).to_le_bytes();
    }
}

#[cfg(test)]
mod tests {
    use super::super::dsp::idct_add_portable;

    #[test]
    fn matches_portable() {
        let mut x = 0x9e37_79b9_u32;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x
        };
        for round in 0..50_000 {
            let coeffs: [i16; 16] = core::array::from_fn(|_| {
                let v = next();
                match round % 4 {
                    // Any 16-bit value, as a hostile stream may store.
                    0 => v as i16,
                    1 => [i16::MIN, i16::MAX, 0, -1][(v & 3) as usize],
                    // Typical magnitudes.
                    2 => (v % 2048) as i16 - 1024,
                    _ => (v % 64) as i16 - 32,
                }
            });
            let pixels: [u8; 4 * 6] = core::array::from_fn(|_| next() as u8);
            let mut expected = pixels;
            idct_add_portable(&coeffs, &mut expected, 6);
            let mut actual = pixels;
            #[allow(unsafe_code)]
            // SAFETY: SSE2 is part of the x86-64 baseline.
            unsafe {
                super::idct_add(&coeffs, &mut actual, 6);
            }
            assert_eq!(actual, expected, "round {round}: {coeffs:?}");
        }
    }
}
