//! SSE2 builds of the lossless inverse transforms (section 4), four
//! pixels at a time where pixels do not depend on their left neighbour
//! and one pixel at a time, in vector registers, where they do. SSE2 is
//! part of the x86-64 baseline. The portable functions of
//! [`super::transform`] define the results; tests compare the two.

use core::arch::x86_64::{
    __m128i, _mm_add_epi8, _mm_add_epi16, _mm_and_si128, _mm_andnot_si128, _mm_avg_epu8,
    _mm_cmpgt_epi32, _mm_cvtsi32_si128, _mm_cvtsi128_si32, _mm_mulhi_epi16, _mm_or_si128,
    _mm_packs_epi32, _mm_packus_epi16, _mm_sad_epu8, _mm_set1_epi8, _mm_set1_epi32, _mm_setr_epi8,
    _mm_setzero_si128, _mm_shuffle_epi8, _mm_shuffle_epi32, _mm_shufflehi_epi16,
    _mm_shufflelo_epi16, _mm_slli_epi16, _mm_slli_si128, _mm_srai_epi16, _mm_srli_epi16,
    _mm_srli_epi32, _mm_srli_si128, _mm_sub_epi8, _mm_sub_epi16, _mm_unpackhi_epi32,
    _mm_unpacklo_epi8, _mm_unpacklo_epi32, _mm_xor_si128,
};

use crate::x86::{load_u32x4, store_u8x16, store_u32x4};

/// Pixels per vector.
const LANES: usize = 4;

/// The four pixels of `values` from `at`.
#[inline]
#[target_feature(enable = "sse2")]
fn load(values: &[u32], at: usize) -> __m128i {
    let window: &[u32] = &values[at..at + LANES];
    match window.first_chunk() {
        Some(pixels) => load_u32x4(pixels),
        None => _mm_setzero_si128(),
    }
}

/// Stores four pixels at `values[at..at + 4]`.
#[inline]
fn store(values: &mut [u32], at: usize, pixels: __m128i) {
    let window: &mut [u32] = &mut values[at..at + LANES];
    if let Some(slot) = window.first_chunk_mut() {
        store_u32x4(slot, pixels);
    }
}

/// Adds green to red and blue, in place.
#[target_feature(enable = "sse2")]
pub(super) fn add_green(row: &mut [u32]) {
    let (chunks, _) = row.as_chunks_mut::<LANES>();
    for chunk in chunks {
        let argb = load_u32x4(chunk);
        // 0 a 0 g per pixel, then g in both 16-bit lanes.
        let green = _mm_srli_epi16::<8>(argb);
        let green = _mm_shufflelo_epi16::<0b1010_0000>(green);
        let green = _mm_shufflehi_epi16::<0b1010_0000>(green);
        store_u32x4(chunk, _mm_add_epi8(argb, green));
    }
    let done = chunks_len(row.len());
    super::transform::add_green_portable(&mut row[done..]);
}

/// Pixels covered by whole vectors.
#[inline]
fn chunks_len(len: usize) -> usize {
    len - len % LANES
}

/// The multiplier `m` of `ColorTransformDelta` as a 16-bit factor:
/// `mulhi(t << 8, m << 8 >> 5)` is `(t * m) >> 5` for signed bytes.
#[inline]
fn delta_factor(m: u8) -> i32 {
    (i32::from(m as i8) * 8) & 0xffff
}

/// Inverse cross-colour transform of `row` with one element `(g2r, g2b,
/// r2b)`, in place.
#[target_feature(enable = "sse2")]
pub(super) fn cross_color(row: &mut [u32], g2r: u8, g2b: u8, r2b: u8) {
    // Lane 0 of each pixel holds blue, lane 1 red.
    let green_factors = _mm_set1_epi32(delta_factor(g2r) << 16 | delta_factor(g2b));
    let red_factor = _mm_set1_epi32(delta_factor(r2b) << 16);
    let alpha_green = _mm_set1_epi32(0xff00_ff00_u32 as i32);
    let (chunks, _) = row.as_chunks_mut::<LANES>();
    for chunk in chunks {
        let argb = load_u32x4(chunk);
        let ag = _mm_and_si128(argb, alpha_green);
        // Green in the high byte of both 16-bit lanes.
        let green = _mm_shufflelo_epi16::<0b1010_0000>(ag);
        let green = _mm_shufflehi_epi16::<0b1010_0000>(green);
        // Low bytes: blue + delta(g2b, g), red + delta(g2r, g).
        let first = _mm_add_epi8(argb, _mm_mulhi_epi16(green, green_factors));
        // New red and blue in the high bytes, then delta(r2b, red) moved
        // under blue.
        let shifted = _mm_slli_epi16::<8>(first);
        let red_delta = _mm_srli_epi32::<8>(_mm_mulhi_epi16(shifted, red_factor));
        let rb = _mm_srli_epi16::<8>(_mm_add_epi8(shifted, red_delta));
        store_u32x4(chunk, _mm_or_si128(rb, ag));
    }
    let done = chunks_len(row.len());
    super::transform::cross_color_portable(&mut row[done..], g2r, g2b, r2b);
}

/// Per-channel floor average.
#[inline]
#[target_feature(enable = "sse2")]
fn average2(a: __m128i, b: __m128i) -> __m128i {
    let rounded = _mm_avg_epu8(a, b);
    let odd = _mm_and_si128(_mm_xor_si128(a, b), _mm_set1_epi8(1));
    _mm_sub_epi8(rounded, odd)
}

/// Inverse prediction of `row[start..end]` with one `mode`, where `top`
/// is the row above plus its top-right entry. Returns `false`, having
/// changed nothing, for modes left to the portable code.
#[target_feature(enable = "sse2")]
pub(super) fn predict_span(
    row: &mut [u32],
    top: &[u32],
    start: usize,
    end: usize,
    mode: u32,
) -> bool {
    assert!(start >= 1 && start <= end && end <= row.len() && top.len() == row.len() + 1);
    // Whole vectors from `start`; the portable code finishes the rest.
    let vector_end = start + chunks_len(end - start);
    match mode {
        1 => span_left(row, start, vector_end),
        2 => span_above(row, top, start, vector_end, |t, _, _| t),
        3 => span_above(row, top, start, vector_end, |_, tr, _| tr),
        4 => span_above(row, top, start, vector_end, |_, _, tl| tl),
        8 => span_above(row, top, start, vector_end, |t, _, tl| average2(tl, t)),
        9 => span_above(row, top, start, vector_end, |t, tr, _| average2(t, tr)),
        5 => span_serial(row, top, start, vector_end, |l, t, _, tr| {
            average2(average2(l, tr), t)
        }),
        6 => span_serial(row, top, start, vector_end, |l, _, tl, _| average2(l, tl)),
        7 => span_serial(row, top, start, vector_end, |l, t, _, _| average2(l, t)),
        10 => span_serial(row, top, start, vector_end, |l, t, tl, tr| {
            average2(average2(l, tl), average2(t, tr))
        }),
        11 => span_select(row, top, start, vector_end),
        12 => span_serial(row, top, start, vector_end, |l, t, tl, _| {
            clamp_add_subtract_full(l, t, tl)
        }),
        13 => span_serial(row, top, start, vector_end, |l, t, tl, _| {
            clamp_add_subtract_half(l, t, tl)
        }),
        _ => return false,
    }
    if vector_end < end {
        super::transform::predict_span_portable(row, top, vector_end, end, mode);
    }
    true
}

/// Modes whose predictor uses only the row above: `pred(T, TR, TL)`.
#[inline]
#[target_feature(enable = "sse2")]
fn span_above(
    row: &mut [u32],
    top: &[u32],
    start: usize,
    end: usize,
    pred: impl Fn(__m128i, __m128i, __m128i) -> __m128i,
) {
    let mut x = start;
    while x < end {
        let predicted = pred(load(top, x), load(top, x + 1), load(top, x - 1));
        store(row, x, _mm_add_epi8(load(row, x), predicted));
        x += LANES;
    }
}

/// Mode 1: running sum from the left neighbour.
#[inline]
#[target_feature(enable = "sse2")]
fn span_left(row: &mut [u32], start: usize, end: usize) {
    let mut left = _mm_set1_epi32(row[start - 1] as i32);
    let mut x = start;
    while x < end {
        let residual = load(row, x);
        let pairs = _mm_add_epi8(residual, _mm_slli_si128::<4>(residual));
        let prefix = _mm_add_epi8(pairs, _mm_slli_si128::<8>(pairs));
        let out = _mm_add_epi8(prefix, left);
        store(row, x, out);
        left = _mm_shuffle_epi32::<0b1111_1111>(out);
        x += LANES;
    }
}

/// The pixel in lane 0 of `v`.
#[inline]
#[target_feature(enable = "sse2")]
fn lane0(v: __m128i) -> u32 {
    _mm_cvtsi128_si32(v) as u32
}

/// Modes whose predictor depends on the left neighbour, one pixel at a
/// time: `pred(L, T, TL, TR)` on the pixels in lane 0.
#[inline]
#[target_feature(enable = "sse2")]
fn span_serial(
    row: &mut [u32],
    top: &[u32],
    start: usize,
    end: usize,
    pred: impl Fn(__m128i, __m128i, __m128i, __m128i) -> __m128i,
) {
    let mut left = _mm_cvtsi32_si128(row[start - 1] as i32);
    let mut x = start;
    while x < end {
        let mut residual = load(row, x);
        let mut t = load(top, x);
        let mut tl = load(top, x - 1);
        let mut tr = load(top, x + 1);
        let mut out = [0u32; LANES];
        for slot in &mut out {
            left = _mm_add_epi8(residual, pred(left, t, tl, tr));
            *slot = lane0(left);
            residual = _mm_srli_si128::<4>(residual);
            t = _mm_srli_si128::<4>(t);
            tl = _mm_srli_si128::<4>(tl);
            tr = _mm_srli_si128::<4>(tr);
        }
        let window: &mut [u32] = &mut row[x..x + LANES];
        window.copy_from_slice(&out);
        x += LANES;
    }
}

/// The bytes of lane 0 as 16-bit lanes.
#[inline]
#[target_feature(enable = "sse2")]
fn widen(v: __m128i) -> __m128i {
    _mm_unpacklo_epi8(v, _mm_setzero_si128())
}

/// Mode 12: clamp(L + T - TL) per channel.
#[inline]
#[target_feature(enable = "sse2")]
fn clamp_add_subtract_full(left: __m128i, top: __m128i, top_left: __m128i) -> __m128i {
    let sum = _mm_sub_epi16(_mm_add_epi16(widen(left), widen(top)), widen(top_left));
    _mm_packus_epi16(sum, sum)
}

/// Mode 13: clamp(a + (a - TL) / 2) per channel, a = average(L, T), the
/// division rounding towards zero.
#[inline]
#[target_feature(enable = "sse2")]
fn clamp_add_subtract_half(left: __m128i, top: __m128i, top_left: __m128i) -> __m128i {
    let avg = widen(average2(left, top));
    let diff = _mm_sub_epi16(avg, widen(top_left));
    // Adding the sign bit first makes the shift round towards zero.
    let half = _mm_srai_epi16::<1>(_mm_add_epi16(diff, _mm_srli_epi16::<15>(diff)));
    let sum = _mm_add_epi16(avg, half);
    _mm_packus_epi16(sum, sum)
}

/// Mode 11: Select.
#[inline]
#[target_feature(enable = "sse2")]
fn span_select(row: &mut [u32], top: &[u32], start: usize, end: usize) {
    let mut left = _mm_cvtsi32_si128(row[start - 1] as i32);
    let mut x = start;
    while x < end {
        let mut t = load(top, x);
        let mut tl = load(top, x - 1);
        let mut residual = load(row, x);
        // sum |T - TL| of each pixel. Unpacking with T as the second pixel
        // of both operands adds nothing to the sums.
        let low = _mm_sad_epu8(_mm_unpacklo_epi32(t, t), _mm_unpacklo_epi32(tl, t));
        let high = _mm_sad_epu8(_mm_unpackhi_epi32(t, t), _mm_unpackhi_epi32(tl, t));
        // The sums of pixels 0 to 3 in 32-bit lanes 0 to 3.
        let mut pa = _mm_packs_epi32(low, high);
        let mut out = [0u32; LANES];
        for slot in &mut out {
            // sum |L - TL| in lane 0.
            let pb = _mm_sad_epu8(_mm_unpacklo_epi32(left, t), _mm_unpacklo_epi32(tl, t));
            // Left when sum |T - TL| < sum |L - TL|.
            let pick_left = _mm_cmpgt_epi32(pb, pa);
            let predicted = _mm_or_si128(
                _mm_and_si128(pick_left, left),
                _mm_andnot_si128(pick_left, t),
            );
            left = _mm_add_epi8(residual, predicted);
            *slot = lane0(left);
            residual = _mm_srli_si128::<4>(residual);
            t = _mm_srli_si128::<4>(t);
            tl = _mm_srli_si128::<4>(tl);
            pa = _mm_srli_si128::<4>(pa);
        }
        let window: &mut [u32] = &mut row[x..x + LANES];
        window.copy_from_slice(&out);
        x += LANES;
    }
}

/// Whether this CPU can run [`write_rgb`] and [`write_rgba`].
pub(super) fn has_ssse3() -> bool {
    std::is_x86_feature_detected!("ssse3")
}

/// Converts ARGB pixels to RGB bytes; `out` holds three bytes per pixel.
#[target_feature(enable = "ssse3")]
pub(super) fn write_rgb(pixels: &[u32], out: &mut [u8]) {
    assert_eq!(out.len(), pixels.len() * 3);
    // Bytes b, g, r, a of four pixels to r, g, b of each, zeros above.
    let to_rgb = _mm_setr_epi8(2, 1, 0, 6, 5, 4, 10, 9, 8, 14, 13, 12, -1, -1, -1, -1);
    let (quads, _) = pixels.as_chunks::<16>();
    let (blocks, _) = out.as_chunks_mut::<48>();
    for (quad, block) in quads.iter().zip(blocks.iter_mut()) {
        let [a, b, c, d] = core::array::from_fn(|k| {
            let four: &[u32; 4] = match quad[4 * k..].first_chunk() {
                Some(four) => four,
                None => &[0; 4],
            };
            _mm_shuffle_epi8(load_u32x4(four), to_rgb)
        });
        let packed = [
            _mm_or_si128(a, _mm_slli_si128::<12>(b)),
            _mm_or_si128(_mm_srli_si128::<4>(b), _mm_slli_si128::<8>(c)),
            _mm_or_si128(_mm_srli_si128::<8>(c), _mm_slli_si128::<4>(d)),
        ];
        for (chunk, vector) in block.as_chunks_mut::<16>().0.iter_mut().zip(packed) {
            store_u8x16(chunk, vector);
        }
    }
    let done = pixels.len() - pixels.len() % 16;
    super::transform::write_rgb_portable(&pixels[done..], &mut out[done * 3..]);
}

/// Converts ARGB pixels to RGBA bytes; `out` holds four bytes per pixel.
#[target_feature(enable = "ssse3")]
pub(super) fn write_rgba(pixels: &[u32], out: &mut [u8]) {
    assert_eq!(out.len(), pixels.len() * 4);
    let to_rgba = _mm_setr_epi8(2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15);
    let (quads, _) = pixels.as_chunks::<4>();
    let (blocks, _) = out.as_chunks_mut::<16>();
    for (quad, block) in quads.iter().zip(blocks.iter_mut()) {
        store_u8x16(block, _mm_shuffle_epi8(load_u32x4(quad), to_rgba));
    }
    let done = pixels.len() - pixels.len() % 4;
    super::transform::write_rgba_portable(&pixels[done..], &mut out[done * 4..]);
}
