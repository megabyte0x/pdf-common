//! SSE2 builds of the lossy encoder's hottest kernel, the Hadamard cost of
//! a 4x4 prediction error. SSE2 is part of the x86-64 baseline. The
//! portable function of [`super::enc_mb`] defines the result; tests
//! compare the two.

use core::arch::x86_64::{
    __m128i, _mm_add_epi16, _mm_add_epi32, _mm_cvtsi32_si128, _mm_cvtsi128_si32, _mm_madd_epi16,
    _mm_max_epi16, _mm_set1_epi16, _mm_setzero_si128, _mm_shuffle_epi32, _mm_sub_epi16,
    _mm_unpackhi_epi32, _mm_unpackhi_epi64, _mm_unpacklo_epi8, _mm_unpacklo_epi16,
    _mm_unpacklo_epi32, _mm_unpacklo_epi64,
};

/// Four bytes from `at` in the low lane of a vector.
#[inline]
#[target_feature(enable = "sse2")]
fn load4(plane: &[u8], at: usize) -> __m128i {
    let window: &[u8] = &plane[at..at + 4];
    let bytes = window.first_chunk().copied().unwrap_or([0; 4]);
    _mm_cvtsi32_si128(i32::from_le_bytes(bytes))
}

/// Lane-wise `|v|` of 16-bit values above `i16::MIN`.
#[inline]
#[target_feature(enable = "sse2")]
fn abs16(v: __m128i) -> __m128i {
    _mm_max_epi16(v, _mm_sub_epi16(_mm_setzero_si128(), v))
}

/// See [`super::enc_mb::satd4_portable`]: the sum of the absolute values
/// of the 2D Hadamard transform of `src - pred`, halved. The halving is
/// exact; the portable code folds it into its last stage.
#[target_feature(enable = "sse2")]
pub(super) fn satd4(src: &[u8], ss: usize, pred: &[u8], ps: usize) -> u32 {
    let zero = _mm_setzero_si128();
    // Rows of differences, 16-bit, in the low four lanes; at most 255 in
    // magnitude, so 4080 after the four butterfly stages.
    let rows: [__m128i; 4] = core::array::from_fn(|r| {
        let s = _mm_unpacklo_epi8(load4(src, r * ss), zero);
        let p = _mm_unpacklo_epi8(load4(pred, r * ps), zero);
        _mm_sub_epi16(s, p)
    });
    // Vertical butterflies: lane-wise across the rows.
    let (s0, s1) = (
        _mm_add_epi16(rows[0], rows[1]),
        _mm_add_epi16(rows[2], rows[3]),
    );
    let (t0, t1) = (
        _mm_sub_epi16(rows[0], rows[1]),
        _mm_sub_epi16(rows[2], rows[3]),
    );
    let v = [
        _mm_add_epi16(s0, s1),
        _mm_sub_epi16(s0, s1),
        _mm_add_epi16(t0, t1),
        _mm_sub_epi16(t0, t1),
    ];
    // Transpose: columns 0 and 1 in `low`, 2 and 3 in `high`.
    let pairs = (
        _mm_unpacklo_epi16(v[0], v[1]),
        _mm_unpacklo_epi16(v[2], v[3]),
    );
    let low = _mm_unpacklo_epi32(pairs.0, pairs.1);
    let high = _mm_unpackhi_epi32(pairs.0, pairs.1);
    // Horizontal butterflies: columns 0 | 2 against 1 | 3.
    let (even, odd) = (_mm_unpacklo_epi64(low, high), _mm_unpackhi_epi64(low, high));
    let sums = _mm_add_epi16(even, odd);
    let diffs = _mm_sub_epi16(even, odd);
    // |x + y| + |x - y| = 2 max(|x|, |y|) for the last stage, whose pairs
    // are the two halves of `sums` and of `diffs`.
    let max_of_halves = |v: __m128i| {
        let a = abs16(v);
        _mm_max_epi16(a, _mm_shuffle_epi32::<0b0100_1110>(a))
    };
    let both = _mm_add_epi16(max_of_halves(sums), max_of_halves(diffs));
    // Lanes 0 to 3 hold the four terms (the upper lanes repeat them).
    let quads = _mm_madd_epi16(both, _mm_set1_epi16(1));
    let total = _mm_add_epi32(quads, _mm_shuffle_epi32::<0b0101_0101>(quads));
    _mm_cvtsi128_si32(total) as u32
}

#[cfg(test)]
mod tests {
    use super::super::enc_mb::satd4_portable;

    #[test]
    fn matches_portable() {
        let mut x = 0x1234_5678_u32;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        };
        for round in 0..20_000 {
            let mut src = [0u8; 4 * 7];
            let mut pred = [0u8; 4 * 5];
            for v in src.iter_mut().chain(pred.iter_mut()) {
                *v = match round % 4 {
                    0 => next(),
                    1 => [0, 255][usize::from(next() & 1)],
                    _ => 100 + next() % 16,
                };
            }
            #[allow(unsafe_code)]
            // SAFETY: SSE2 is part of the x86-64 baseline.
            let fast = unsafe { super::satd4(&src, 7, &pred, 5) };
            assert_eq!(fast, satd4_portable(&src, 7, &pred, 5), "round {round}");
        }
    }
}
