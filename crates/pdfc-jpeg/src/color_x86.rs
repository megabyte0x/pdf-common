//! AVX2 build of the RGB to YCbCr conversion in [`crate::color`]: the same
//! single-precision products and sums in the same order, eight pixels per
//! step, so the samples are identical to the portable ones. Callers check
//! for AVX2 at run time before entering this code.

use core::arch::x86_64::{
    __m128i, __m256, __m256i, _mm_loadu_si128, _mm256_add_ps, _mm256_cvtepi32_ps,
    _mm256_loadu_si256, _mm256_mul_ps, _mm256_set_m128i, _mm256_set1_ps, _mm256_setr_epi8,
    _mm256_shuffle_epi8, _mm256_storeu_ps, _mm256_sub_ps,
};

use crate::color::{CBB, CBG, CBR, CRB, CRG, CRR, YB, YG, YR};

/// Pixels converted per step.
const LANES: usize = 8;
/// Source bytes of one step of RGB pixels.
const RGB_STEP_BYTES: usize = 3 * LANES;
/// Source bytes of one step of RGBA pixels.
const RGBA_STEP_BYTES: usize = 4 * LANES;

/// A byte shuffle that moves source bytes `first`, `first + stride`, … of
/// each 128-bit half into the low byte of four zero-extended 32-bit lanes.
/// `high_offset` is added to the indices of the upper half.
const fn spread(first: i8, stride: i8, high_offset: i8) -> [i8; 32] {
    let mut table = [-128i8; 32];
    let mut lane = 0;
    while lane < 4 {
        table[4 * lane] = first + stride * lane as i8;
        table[16 + 4 * lane] = first + high_offset + stride * lane as i8;
        lane += 1;
    }
    table
}

/// The halves of an RGB step: bytes 0..16 and 8..24, so pixels 0..4 start
/// at byte 0 of the low half and pixels 4..8 at byte 4 of the high half.
const RGB_SHUFFLES: [[i8; 32]; 3] = [spread(0, 3, 4), spread(1, 3, 4), spread(2, 3, 4)];
/// An RGBA step holds pixels 0..4 and 4..8 in its two halves.
const RGBA_SHUFFLES: [[i8; 32]; 3] = [spread(0, 4, 0), spread(1, 4, 0), spread(2, 4, 0)];

#[inline]
#[target_feature(enable = "avx2")]
fn shuffle_table(table: &[i8; 32]) -> __m256i {
    let t = table;
    _mm256_setr_epi8(
        t[0], t[1], t[2], t[3], t[4], t[5], t[6], t[7], t[8], t[9], t[10], t[11], t[12], t[13],
        t[14], t[15], t[16], t[17], t[18], t[19], t[20], t[21], t[22], t[23], t[24], t[25], t[26],
        t[27], t[28], t[29], t[30], t[31],
    )
}

#[inline]
#[target_feature(enable = "avx2")]
fn load_rgb_step(step: &[u8; RGB_STEP_BYTES]) -> __m256i {
    const HALF_BYTES: usize = 16;
    const HIGH_START: usize = RGB_STEP_BYTES - HALF_BYTES;
    // SAFETY: bytes `0..16` and `8..24` lie inside the 24-byte array, and
    // `loadu` needs no alignment.
    #[allow(unsafe_code)]
    let (low, high): (__m128i, __m128i) = unsafe {
        (
            _mm_loadu_si128(step.as_ptr().cast()),
            _mm_loadu_si128(step.as_ptr().add(HIGH_START).cast()),
        )
    };
    _mm256_set_m128i(high, low)
}

#[inline]
#[target_feature(enable = "avx2")]
fn load_rgba_step(step: &[u8; RGBA_STEP_BYTES]) -> __m256i {
    // SAFETY: the array holds exactly one 32-byte vector, and `loadu` needs
    // no alignment.
    #[allow(unsafe_code)]
    unsafe {
        _mm256_loadu_si256(step.as_ptr().cast())
    }
}

#[inline]
#[target_feature(enable = "avx2")]
fn store(out: &mut [f32; LANES], vector: __m256) {
    // SAFETY: the array holds exactly one 32-byte vector, and `storeu` needs
    // no alignment.
    #[allow(unsafe_code)]
    unsafe {
        _mm256_storeu_ps(out.as_mut_ptr(), vector);
    }
}

/// Converts eight pixels whose bytes `$pixels` holds and the shuffles
/// `$shuffles` place, storing Y, Cb and Cr. A macro rather than a function:
/// a nested `#[target_feature]` function is not inlined into the loop.
macro_rules! convert_step {
    ($pixels:expr, $shuffles:expr, $y:expr, $cb:expr, $cr:expr) => {{
        let pixels: __m256i = $pixels;
        let shuffles: &[[i8; 32]; 3] = $shuffles;
        let r = _mm256_cvtepi32_ps(_mm256_shuffle_epi8(pixels, shuffle_table(&shuffles[0])));
        let g = _mm256_cvtepi32_ps(_mm256_shuffle_epi8(pixels, shuffle_table(&shuffles[1])));
        let b = _mm256_cvtepi32_ps(_mm256_shuffle_epi8(pixels, shuffle_table(&shuffles[2])));
        // `wr * r + wg * g + wb * b` evaluates left to right, as in
        // `rgb_to_ycc`; products and sums stay separate operations.
        let weigh = |wr: f32, wg: f32, wb: f32| {
            _mm256_add_ps(
                _mm256_add_ps(
                    _mm256_mul_ps(_mm256_set1_ps(wr), r),
                    _mm256_mul_ps(_mm256_set1_ps(wg), g),
                ),
                _mm256_mul_ps(_mm256_set1_ps(wb), b),
            )
        };
        store($y, _mm256_sub_ps(weigh(YR, YG, YB), _mm256_set1_ps(128.0)));
        store($cb, weigh(CBR, CBG, CBB));
        store($cr, weigh(CRR, CRG, CRB));
    }};
}

/// Converts the leading whole steps of `src` (RGB when `bytes_per_pixel`
/// is 3, RGBA when 4) into `y`, `cb` and `cr`; returns the pixels done.
/// The caller converts the rest.
#[target_feature(enable = "avx2")]
pub(crate) fn convert_rgb(
    src: &[u8],
    bytes_per_pixel: usize,
    y: &mut [f32],
    cb: &mut [f32],
    cr: &mut [f32],
) -> usize {
    assert!(bytes_per_pixel == 3 || bytes_per_pixel == 4);
    let steps = (src.len() / bytes_per_pixel / LANES)
        .min(y.len() / LANES)
        .min(cb.len() / LANES)
        .min(cr.len() / LANES);
    let outputs = y
        .as_chunks_mut::<LANES>()
        .0
        .iter_mut()
        .zip(cb.as_chunks_mut::<LANES>().0)
        .zip(cr.as_chunks_mut::<LANES>().0)
        .take(steps);
    if bytes_per_pixel == 3 {
        let inputs = src.as_chunks::<RGB_STEP_BYTES>().0;
        for (((yo, cbo), cro), step) in outputs.zip(inputs) {
            convert_step!(load_rgb_step(step), &RGB_SHUFFLES, yo, cbo, cro);
        }
    } else {
        let inputs = src.as_chunks::<RGBA_STEP_BYTES>().0;
        for (((yo, cbo), cro), step) in outputs.zip(inputs) {
            convert_step!(load_rgba_step(step), &RGBA_SHUFFLES, yo, cbo, cro);
        }
    }
    steps * LANES
}
