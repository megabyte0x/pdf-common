//! AVX2 build of the forward transform in [`crate::dct`]: the same
//! single-precision operations in the same order, all eight columns of a
//! block in one register, so the coefficients are identical to the portable
//! ones. Callers check for AVX2 at run time before entering this code.

use core::arch::x86_64::{
    __m256, __m256i, _mm256_abs_epi16, _mm256_add_ps, _mm256_and_si256, _mm256_castps_si256,
    _mm256_cmpeq_epi16, _mm256_cmpgt_epi16, _mm256_loadu_ps, _mm256_loadu_si256, _mm256_max_ps,
    _mm256_min_ps, _mm256_movemask_epi8, _mm256_mul_ps, _mm256_packs_epi16, _mm256_packs_epi32,
    _mm256_permute2f128_ps, _mm256_permute4x64_epi64, _mm256_set1_epi16, _mm256_set1_epi32,
    _mm256_set1_ps, _mm256_setr_ps, _mm256_setzero_si256, _mm256_shuffle_ps, _mm256_slli_epi16,
    _mm256_storeu_si256, _mm256_sub_epi32, _mm256_sub_ps, _mm256_unpackhi_ps, _mm256_unpacklo_ps,
};

use crate::dct::{BitPlanes, C2MC6, C2PC6, C4, C6S, ROUND_MAGIC, ROUND_MAGIC_BITS, ZIGZAG_STORAGE};

/// The eight rows of a block, one register each.
type Rows = [__m256; 8];

/// Largest magnitude of a quantized coefficient.
const COEFFICIENT_MAX: f32 = 1023.0;
/// Smallest DC value; AC values stop at `-COEFFICIENT_MAX`.
const DC_MIN: f32 = -1024.0;

#[inline]
#[target_feature(enable = "avx2")]
fn load_row(values: &[f32; 8]) -> __m256 {
    // SAFETY: the array holds exactly one 32-byte vector, and `loadu` needs
    // no alignment.
    #[allow(unsafe_code)]
    unsafe {
        _mm256_loadu_ps(values.as_ptr())
    }
}

#[inline]
#[target_feature(enable = "avx2")]
fn load_i16x16(values: &[i16; 16]) -> __m256i {
    // SAFETY: the array holds exactly one 32-byte vector, and `loadu` needs
    // no alignment.
    #[allow(unsafe_code)]
    unsafe {
        _mm256_loadu_si256(values.as_ptr().cast())
    }
}

#[inline]
#[target_feature(enable = "avx2")]
fn store_i16x16(values: &mut [i16; 16], vector: __m256i) {
    // SAFETY: the array holds exactly one 32-byte vector, and `storeu` needs
    // no alignment.
    #[allow(unsafe_code)]
    unsafe {
        _mm256_storeu_si256(values.as_mut_ptr().cast(), vector);
    }
}

/// One 1-D pass down all eight columns; see `pass` in [`crate::dct`].
#[inline]
#[target_feature(enable = "avx2")]
fn pass(d: Rows) -> Rows {
    let tmp0 = _mm256_add_ps(d[0], d[7]);
    let tmp7 = _mm256_sub_ps(d[0], d[7]);
    let tmp1 = _mm256_add_ps(d[1], d[6]);
    let tmp6 = _mm256_sub_ps(d[1], d[6]);
    let tmp2 = _mm256_add_ps(d[2], d[5]);
    let tmp5 = _mm256_sub_ps(d[2], d[5]);
    let tmp3 = _mm256_add_ps(d[3], d[4]);
    let tmp4 = _mm256_sub_ps(d[3], d[4]);

    // Even part.
    let tmp10 = _mm256_add_ps(tmp0, tmp3);
    let tmp13 = _mm256_sub_ps(tmp0, tmp3);
    let tmp11 = _mm256_add_ps(tmp1, tmp2);
    let tmp12 = _mm256_sub_ps(tmp1, tmp2);
    let c4 = _mm256_set1_ps(C4);
    let z1 = _mm256_mul_ps(_mm256_add_ps(tmp12, tmp13), c4);
    let out0 = _mm256_add_ps(tmp10, tmp11);
    let out4 = _mm256_sub_ps(tmp10, tmp11);
    let out2 = _mm256_add_ps(tmp13, z1);
    let out6 = _mm256_sub_ps(tmp13, z1);

    // Odd part. Products and sums stay separate operations, as in the
    // portable code (Rust never fuses them), so rounding is identical.
    let tmp10 = _mm256_add_ps(tmp4, tmp5);
    let tmp11 = _mm256_add_ps(tmp5, tmp6);
    let tmp12 = _mm256_add_ps(tmp6, tmp7);
    let z5 = _mm256_mul_ps(_mm256_sub_ps(tmp10, tmp12), _mm256_set1_ps(C6S));
    let z2 = _mm256_add_ps(_mm256_mul_ps(_mm256_set1_ps(C2MC6), tmp10), z5);
    let z4 = _mm256_add_ps(_mm256_mul_ps(_mm256_set1_ps(C2PC6), tmp12), z5);
    let z3 = _mm256_mul_ps(tmp11, c4);
    let z11 = _mm256_add_ps(tmp7, z3);
    let z13 = _mm256_sub_ps(tmp7, z3);
    let out5 = _mm256_add_ps(z13, z2);
    let out3 = _mm256_sub_ps(z13, z2);
    let out1 = _mm256_add_ps(z11, z4);
    let out7 = _mm256_sub_ps(z11, z4);
    [out0, out1, out2, out3, out4, out5, out6, out7]
}

/// Transposes the 8×8 block held in `r`.
#[inline]
#[target_feature(enable = "avx2")]
fn transpose(r: Rows) -> Rows {
    let t0 = _mm256_unpacklo_ps(r[0], r[1]);
    let t1 = _mm256_unpackhi_ps(r[0], r[1]);
    let t2 = _mm256_unpacklo_ps(r[2], r[3]);
    let t3 = _mm256_unpackhi_ps(r[2], r[3]);
    let t4 = _mm256_unpacklo_ps(r[4], r[5]);
    let t5 = _mm256_unpackhi_ps(r[4], r[5]);
    let t6 = _mm256_unpacklo_ps(r[6], r[7]);
    let t7 = _mm256_unpackhi_ps(r[6], r[7]);
    let u0 = _mm256_shuffle_ps::<0x44>(t0, t2);
    let u1 = _mm256_shuffle_ps::<0xEE>(t0, t2);
    let u2 = _mm256_shuffle_ps::<0x44>(t1, t3);
    let u3 = _mm256_shuffle_ps::<0xEE>(t1, t3);
    let u4 = _mm256_shuffle_ps::<0x44>(t4, t6);
    let u5 = _mm256_shuffle_ps::<0xEE>(t4, t6);
    let u6 = _mm256_shuffle_ps::<0x44>(t5, t7);
    let u7 = _mm256_shuffle_ps::<0xEE>(t5, t7);
    [
        _mm256_permute2f128_ps::<0x20>(u0, u4),
        _mm256_permute2f128_ps::<0x20>(u1, u5),
        _mm256_permute2f128_ps::<0x20>(u2, u6),
        _mm256_permute2f128_ps::<0x20>(u3, u7),
        _mm256_permute2f128_ps::<0x31>(u0, u4),
        _mm256_permute2f128_ps::<0x31>(u1, u5),
        _mm256_permute2f128_ps::<0x31>(u2, u6),
        _mm256_permute2f128_ps::<0x31>(u3, u7),
    ]
}

/// Quantizes two rows and rounds them to nearest, ties to even, as
/// 16 integers in row order. `low` is the lower clamp of the first row.
#[inline]
#[target_feature(enable = "avx2")]
fn quantize_pair(rows: [__m256; 2], recip: [&[f32; 8]; 2], low: __m256) -> __m256i {
    let max = _mm256_set1_ps(COEFFICIENT_MAX);
    let ac_min = _mm256_set1_ps(-COEFFICIENT_MAX);
    let magic = _mm256_set1_ps(ROUND_MAGIC);
    let magic_bits = _mm256_set1_epi32(ROUND_MAGIC_BITS);
    let round = |row: __m256, recip: &[f32; 8], min: __m256| {
        // `f32::clamp(min, max)` on a finite value is max-then-min.
        let v = _mm256_min_ps(_mm256_max_ps(_mm256_mul_ps(row, load_row(recip)), min), max);
        _mm256_sub_epi32(_mm256_castps_si256(_mm256_add_ps(v, magic)), magic_bits)
    };
    let first = round(rows[0], recip[0], low);
    let second = round(rows[1], recip[1], ac_min);
    // Values are within ±1024, so saturation never applies. `packs`
    // interleaves the 128-bit halves; the permute restores row order.
    _mm256_permute4x64_epi64::<0xD8>(_mm256_packs_epi32(first, second))
}

/// See [`crate::dct::forward_dct_quantize`].
#[target_feature(enable = "avx2")]
pub(crate) fn forward_dct_quantize(
    block: &[[f32; 8]; 8],
    recip: &[f32; 64],
    out: &mut [i16; 64],
) -> u64 {
    let rows = [
        load_row(&block[0]),
        load_row(&block[1]),
        load_row(&block[2]),
        load_row(&block[3]),
        load_row(&block[4]),
        load_row(&block[5]),
        load_row(&block[6]),
        load_row(&block[7]),
    ];
    let rows = pass(transpose(pass(rows)));
    let recip = recip.as_chunks::<8>().0;
    let ac_min = _mm256_set1_ps(-COEFFICIENT_MAX);
    let dc_row_min = _mm256_setr_ps(
        DC_MIN,
        -COEFFICIENT_MAX,
        -COEFFICIENT_MAX,
        -COEFFICIENT_MAX,
        -COEFFICIENT_MAX,
        -COEFFICIENT_MAX,
        -COEFFICIENT_MAX,
        -COEFFICIENT_MAX,
    );
    let mut rounded = [0i16; 64];
    let packed = [
        quantize_pair([rows[0], rows[1]], [&recip[0], &recip[1]], dc_row_min),
        quantize_pair([rows[2], rows[3]], [&recip[2], &recip[3]], ac_min),
        quantize_pair([rows[4], rows[5]], [&recip[4], &recip[5]], ac_min),
        quantize_pair([rows[6], rows[7]], [&recip[6], &recip[7]], ac_min),
    ];
    for (chunk, vector) in rounded.as_chunks_mut::<16>().0.iter_mut().zip(packed) {
        store_i16x16(chunk, vector);
    }
    *out = std::array::from_fn(|k| rounded[usize::from(ZIGZAG_STORAGE[k])]);
    nonzero_mask(out)
}

/// Bit `k` set when `coefficients[k]` is non-zero, bit 0 cleared.
#[inline]
#[target_feature(enable = "avx2")]
fn nonzero_mask(coefficients: &[i16; 64]) -> u64 {
    let chunks = coefficients.as_chunks::<16>().0;
    let zero = _mm256_setzero_si256();
    let is_zero = |a: &[i16; 16], b: &[i16; 16]| {
        let a = _mm256_cmpeq_epi16(load_i16x16(a), zero);
        let b = _mm256_cmpeq_epi16(load_i16x16(b), zero);
        // Packing keeps the all-ones and all-zeros lanes; the permute puts
        // the 128-bit halves back in order.
        let bytes = _mm256_permute4x64_epi64::<0xD8>(_mm256_packs_epi16(a, b));
        u64::from(_mm256_movemask_epi8(bytes) as u32)
    };
    let zero_mask = is_zero(&chunks[0], &chunks[1]) | is_zero(&chunks[2], &chunks[3]) << 32;
    !zero_mask & !1
}

/// Bit `k` of the result is the top bit of 16-bit lane `k` of `low`
/// (`k < 16`) or `high` (`16 <= k < 32`).
#[inline]
#[target_feature(enable = "avx2")]
fn top_bits(low: __m256i, high: __m256i) -> u64 {
    // Saturating packs keep each lane's sign; the permute puts the 128-bit
    // halves back in order.
    let bytes = _mm256_permute4x64_epi64::<0xD8>(_mm256_packs_epi16(low, high));
    u64::from(_mm256_movemask_epi8(bytes) as u32)
}

/// See [`crate::dct::bit_planes`].
#[target_feature(enable = "avx2")]
pub(crate) fn bit_planes(coefficients: &[i16; 64]) -> BitPlanes {
    let chunks = coefficients.as_chunks::<16>().0;
    let three = _mm256_set1_epi16(3);
    let one = _mm256_set1_epi16(1);
    let mut planes = BitPlanes::default();
    for (half, pair) in chunks.as_chunks::<2>().0.iter().enumerate() {
        let values = [load_i16x16(&pair[0]), load_i16x16(&pair[1])];
        let magnitude = [_mm256_abs_epi16(values[0]), _mm256_abs_epi16(values[1])];
        let shift = 32 * half;
        planes.bit0 |= top_bits(
            _mm256_slli_epi16::<15>(_mm256_and_si256(magnitude[0], one)),
            _mm256_slli_epi16::<15>(_mm256_and_si256(magnitude[1], one)),
        ) << shift;
        planes.bit1 |= top_bits(
            _mm256_slli_epi16::<14>(magnitude[0]),
            _mm256_slli_epi16::<14>(magnitude[1]),
        ) << shift;
        planes.large |= top_bits(
            _mm256_cmpgt_epi16(magnitude[0], three),
            _mm256_cmpgt_epi16(magnitude[1], three),
        ) << shift;
        planes.negative |= top_bits(values[0], values[1]) << shift;
    }
    // Position 0 holds DC, which the planes leave out.
    planes.bit0 &= !1;
    planes.bit1 &= !1;
    planes.large &= !1;
    planes.negative &= !1;
    planes
}
