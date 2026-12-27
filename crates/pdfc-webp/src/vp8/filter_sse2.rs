//! SSE2 build of the loop filter (RFC 6386 section 15): sixteen pixels of
//! an edge at a time in saturating 8-bit arithmetic, as in the NEON build.
//! SSE2 is part of the x86-64 baseline. The portable filter of
//! [`super::filter`] defines the results; tests compare the two.

use core::arch::x86_64::{
    __m128i, _mm_add_epi16, _mm_adds_epi8, _mm_adds_epu8, _mm_and_si128, _mm_cmpeq_epi8,
    _mm_max_epu8, _mm_mullo_epi16, _mm_or_si128, _mm_packs_epi16, _mm_set1_epi8, _mm_set1_epi16,
    _mm_setzero_si128, _mm_srai_epi16, _mm_srli_epi16, _mm_srli_si128, _mm_subs_epi8,
    _mm_subs_epu8, _mm_unpackhi_epi8, _mm_unpackhi_epi16, _mm_unpackhi_epi32, _mm_unpackhi_epi64,
    _mm_unpacklo_epi8, _mm_unpacklo_epi16, _mm_unpacklo_epi32, _mm_unpacklo_epi64, _mm_xor_si128,
};

use super::filter::{MbFilter, Plane};
use crate::x86::{load_u8x8, load_u8x16, store_u8x8, store_u8x16};

/// Pixels across an edge, sixteen lanes each: `p3, p2, p1, p0, q0, q1,
/// q2, q3`.
type Taps = [__m128i; 8];

/// What the filter does to an edge, as const generic parameters.
const SIMPLE: u8 = 0;
const INNER: u8 = 1;
const MACROBLOCK: u8 = 2;

/// Limits of one edge in every lane.
#[derive(Clone, Copy)]
struct Limits {
    edge: __m128i,
    interior: __m128i,
    hev: __m128i,
}

impl Limits {
    #[inline]
    #[target_feature(enable = "sse2")]
    fn new(filter: MbFilter, edge: i32) -> Self {
        // At most (63 + 2) * 2 + 63.
        debug_assert!((0..=255).contains(&edge));
        Self {
            edge: splat_u8(edge as u8),
            interior: splat_u8(filter.interior),
            hev: splat_u8(filter.hev_threshold),
        }
    }
}

#[inline]
#[target_feature(enable = "sse2")]
fn splat_u8(value: u8) -> __m128i {
    _mm_set1_epi8(value as i8)
}

/// See [`super::filter::simple_row`].
#[target_feature(enable = "sse2")]
pub(super) fn simple_row(y: &mut Plane<'_>, origin: usize, has_top: bool, filters: &[MbFilter]) {
    let stride = y.stride;
    for (mb_x, &f) in filters.iter().enumerate() {
        if f.level == 0 {
            continue;
        }
        let at = origin + mb_x * 16;
        let mb_limits = Limits::new(f, f.mb_edge_limit());
        let sub_limits = Limits::new(f, f.sub_edge_limit());
        if mb_x > 0 {
            luma_columns::<SIMPLE>(y.data, at, stride, mb_limits);
        }
        if f.inner {
            for x in [4, 8, 12] {
                luma_columns::<SIMPLE>(y.data, at + x, stride, sub_limits);
            }
        }
        if has_top {
            luma_rows::<SIMPLE>(y.data, at, stride, mb_limits);
        }
        if f.inner {
            for row in [4, 8, 12] {
                luma_rows::<SIMPLE>(y.data, at + row * stride, stride, sub_limits);
            }
        }
    }
}

/// See [`super::filter::normal_row`].
#[target_feature(enable = "sse2")]
pub(super) fn normal_row(
    [y, u, v]: [&mut Plane<'_>; 3],
    [luma, chroma]: [usize; 2],
    has_top: bool,
    filters: &[MbFilter],
) {
    assert_eq!(u.stride, v.stride);
    for (mb_x, &f) in filters.iter().enumerate() {
        if f.level == 0 {
            continue;
        }
        let (has_left, inner) = (mb_x > 0, f.inner);
        let mb_limits = Limits::new(f, f.mb_edge_limit());
        let sub_limits = Limits::new(f, f.sub_edge_limit());
        let (at, stride) = (luma + mb_x * 16, y.stride);
        if has_left {
            luma_columns::<MACROBLOCK>(y.data, at, stride, mb_limits);
        }
        if inner {
            for x in [4, 8, 12] {
                luma_columns::<INNER>(y.data, at + x, stride, sub_limits);
            }
        }
        if has_top {
            luma_rows::<MACROBLOCK>(y.data, at, stride, mb_limits);
        }
        if inner {
            for row in [4, 8, 12] {
                luma_rows::<INNER>(y.data, at + row * stride, stride, sub_limits);
            }
        }
        let (at, stride) = (chroma + mb_x * 8, u.stride);
        if has_left {
            chroma_columns::<MACROBLOCK>(u.data, v.data, at, stride, mb_limits);
        }
        if inner {
            chroma_columns::<INNER>(u.data, v.data, at + 4, stride, sub_limits);
        }
        if has_top {
            chroma_rows::<MACROBLOCK>(u.data, v.data, at, stride, mb_limits);
        }
        if inner {
            chroma_rows::<INNER>(u.data, v.data, at + 4 * stride, stride, sub_limits);
        }
    }
}

/// Eight bytes of `plane` from `at`.
#[inline]
fn bytes8(plane: &[u8], at: usize) -> &[u8; 8] {
    let window: &[u8] = &plane[at..at + 8];
    match window.first_chunk() {
        Some(bytes) => bytes,
        None => &[0; 8],
    }
}

/// Sixteen bytes of `plane` from `at`.
#[inline]
fn bytes16(plane: &[u8], at: usize) -> &[u8; 16] {
    let window: &[u8] = &plane[at..at + 16];
    match window.first_chunk() {
        Some(bytes) => bytes,
        None => &[0; 16],
    }
}

/// Stores the low eight bytes of `value` at `plane[at..at + 8]`.
#[inline]
fn put8(plane: &mut [u8], at: usize, value: __m128i) {
    let window: &mut [u8] = &mut plane[at..at + 8];
    if let Some(bytes) = window.first_chunk_mut() {
        store_u8x8(bytes, value);
    }
}

/// Filters the edge above the sixteen luma pixels at `at`.
#[inline]
#[target_feature(enable = "sse2")]
fn luma_rows<const SHAPE: u8>(plane: &mut [u8], at: usize, stride: usize, limits: Limits) {
    let top = at - 4 * stride;
    let mut taps = [_mm_setzero_si128(); 8];
    for (k, tap) in taps.iter_mut().enumerate() {
        *tap = load_u8x16(bytes16(plane, top + k * stride));
    }
    filter_taps::<SHAPE>(&mut taps, limits);
    for (k, &tap) in taps.iter().enumerate().take(7).skip(1) {
        let start = top + k * stride;
        let window: &mut [u8] = &mut plane[start..start + 16];
        if let Some(row) = window.first_chunk_mut() {
            store_u8x16(row, tap);
        }
    }
}

/// Filters the edges above the eight pixels at `at` of both planes.
#[inline]
#[target_feature(enable = "sse2")]
fn chroma_rows<const SHAPE: u8>(
    u: &mut [u8],
    v: &mut [u8],
    at: usize,
    stride: usize,
    limits: Limits,
) {
    let top = at - 4 * stride;
    let mut taps = [_mm_setzero_si128(); 8];
    for (k, tap) in taps.iter_mut().enumerate() {
        let start = top + k * stride;
        *tap = _mm_unpacklo_epi64(load_u8x8(bytes8(u, start)), load_u8x8(bytes8(v, start)));
    }
    filter_taps::<SHAPE>(&mut taps, limits);
    for (k, &tap) in taps.iter().enumerate().take(7).skip(1) {
        let start = top + k * stride;
        put8(u, start, tap);
        put8(v, start, _mm_srli_si128::<8>(tap));
    }
}

/// Filters the edge left of the sixteen luma rows at `at`.
#[inline]
#[target_feature(enable = "sse2")]
fn luma_columns<const SHAPE: u8>(plane: &mut [u8], at: usize, stride: usize, limits: Limits) {
    let top = at - 4;
    let rows: [__m128i; 16] = core::array::from_fn(|r| load_u8x8(bytes8(plane, top + r * stride)));
    let mut taps = transpose_in(&rows);
    filter_taps::<SHAPE>(&mut taps, limits);
    for (r, row) in transpose_out(&taps).into_iter().enumerate() {
        put8(plane, top + r * stride, row);
    }
}

/// Filters the edges left of the eight rows at `at` of both planes.
#[inline]
#[target_feature(enable = "sse2")]
fn chroma_columns<const SHAPE: u8>(
    u: &mut [u8],
    v: &mut [u8],
    at: usize,
    stride: usize,
    limits: Limits,
) {
    let top = at - 4;
    let rows: [__m128i; 16] = core::array::from_fn(|r| {
        let plane: &[u8] = if r < 8 { u } else { v };
        load_u8x8(bytes8(plane, top + (r % 8) * stride))
    });
    let mut taps = transpose_in(&rows);
    filter_taps::<SHAPE>(&mut taps, limits);
    for (r, row) in transpose_out(&taps).into_iter().enumerate() {
        let plane: &mut [u8] = if r < 8 { &mut *u } else { &mut *v };
        put8(plane, top + (r % 8) * stride, row);
    }
}

/// Turns sixteen rows of eight bytes (in the low halves of `rows`) into
/// eight vectors holding byte `k` of every row.
#[inline]
#[target_feature(enable = "sse2")]
fn transpose_in(rows: &[__m128i; 16]) -> Taps {
    // Bytes of row pairs, then 16-bit pairs of four rows, then 32-bit
    // quads of eight rows.
    let pairs: [__m128i; 8] =
        core::array::from_fn(|k| _mm_unpacklo_epi8(rows[2 * k], rows[2 * k + 1]));
    let mut quads = [_mm_setzero_si128(); 8];
    for k in 0..4 {
        quads[2 * k] = _mm_unpacklo_epi16(pairs[2 * k], pairs[2 * k + 1]);
        quads[2 * k + 1] = _mm_unpackhi_epi16(pairs[2 * k], pairs[2 * k + 1]);
    }
    // quads[0..2]: rows 0-3 (bytes 0-3, 4-7); quads[2..4]: rows 4-7; ...
    let mut octs = [_mm_setzero_si128(); 8];
    for half in 0..2 {
        let (a, b) = (4 * half, 4 * half + 2);
        octs[4 * half] = _mm_unpacklo_epi32(quads[a], quads[b]);
        octs[4 * half + 1] = _mm_unpackhi_epi32(quads[a], quads[b]);
        octs[4 * half + 2] = _mm_unpacklo_epi32(quads[a + 1], quads[b + 1]);
        octs[4 * half + 3] = _mm_unpackhi_epi32(quads[a + 1], quads[b + 1]);
    }
    // octs[j] holds bytes 2j, 2j+1 of rows 0-7; octs[4 + j] of rows 8-15.
    let mut taps = [_mm_setzero_si128(); 8];
    for j in 0..4 {
        taps[2 * j] = _mm_unpacklo_epi64(octs[j], octs[4 + j]);
        taps[2 * j + 1] = _mm_unpackhi_epi64(octs[j], octs[4 + j]);
    }
    taps
}

/// The inverse of [`transpose_in`]: row `r` in the low half of output `r`.
#[inline]
#[target_feature(enable = "sse2")]
fn transpose_out(taps: &Taps) -> [__m128i; 16] {
    let mut pairs = [_mm_setzero_si128(); 8];
    for j in 0..4 {
        // Taps 2j, 2j+1 of rows 0-7, then of rows 8-15.
        pairs[j] = _mm_unpacklo_epi8(taps[2 * j], taps[2 * j + 1]);
        pairs[4 + j] = _mm_unpackhi_epi8(taps[2 * j], taps[2 * j + 1]);
    }
    let mut out = [_mm_setzero_si128(); 16];
    for half in 0..2 {
        let p = &pairs[4 * half..4 * half + 4];
        let low = (
            _mm_unpacklo_epi16(p[0], p[1]),
            _mm_unpacklo_epi16(p[2], p[3]),
        );
        let high = (
            _mm_unpackhi_epi16(p[0], p[1]),
            _mm_unpackhi_epi16(p[2], p[3]),
        );
        // Two rows of eight bytes in each vector.
        let two = [
            _mm_unpacklo_epi32(low.0, low.1),
            _mm_unpackhi_epi32(low.0, low.1),
            _mm_unpacklo_epi32(high.0, high.1),
            _mm_unpackhi_epi32(high.0, high.1),
        ];
        for (k, &rows) in two.iter().enumerate() {
            out[8 * half + 2 * k] = rows;
            out[8 * half + 2 * k + 1] = _mm_srli_si128::<8>(rows);
        }
    }
    out
}

/// Per-lane `|a - b|` of unsigned bytes.
#[inline]
#[target_feature(enable = "sse2")]
fn abd(a: __m128i, b: __m128i) -> __m128i {
    _mm_or_si128(_mm_subs_epu8(a, b), _mm_subs_epu8(b, a))
}

/// Lanes where `a <= limit` (unsigned), as 0xff.
#[inline]
#[target_feature(enable = "sse2")]
fn le_u8(a: __m128i, limit: __m128i) -> __m128i {
    _mm_cmpeq_epi8(_mm_subs_epu8(a, limit), _mm_setzero_si128())
}

/// Arithmetic shift right of signed bytes by `SHIFT`.
#[inline]
#[target_feature(enable = "sse2")]
fn shift_right_i8<const SHIFT: i32>(value: __m128i) -> __m128i {
    const { assert!(SHIFT > 0 && SHIFT < 8) };
    let zero = _mm_setzero_si128();
    // Each byte in the high half of a 16-bit lane: an exact shift there.
    let low = _mm_srai_epi16::<8>(_mm_unpacklo_epi8(zero, value));
    let high = _mm_srai_epi16::<8>(_mm_unpackhi_epi8(zero, value));
    _mm_packs_epi16(_mm_srai_epi16::<SHIFT>(low), _mm_srai_epi16::<SHIFT>(high))
}

/// Filters every lane of `taps` (sections 15.2 to 15.4).
#[inline]
#[target_feature(enable = "sse2")]
fn filter_taps<const SHAPE: u8>(taps: &mut Taps, limits: Limits) {
    const { assert!(SHAPE <= MACROBLOCK) };
    let sign = splat_u8(0x80);
    let mask = filter_mask::<SHAPE>(taps, limits);
    let flip = |tap: __m128i| _mm_xor_si128(tap, sign);
    let (p1, p0) = (flip(taps[2]), flip(taps[3]));
    let (q0, q1) = (flip(taps[4]), flip(taps[5]));
    let outer = _mm_subs_epi8(p1, q1);
    if SHAPE == SIMPLE {
        let w = _mm_and_si128(base_delta(outer, p0, q0), mask);
        let (p0, q0, _) = adjust(p0, q0, w);
        (taps[3], taps[4]) = (flip(p0), flip(q0));
        return;
    }
    let variance = _mm_max_epu8(abd(taps[2], taps[3]), abd(taps[5], taps[4]));
    // High variance: not `variance <= threshold`.
    let low_variance = le_u8(variance, limits.hev);
    let hev = _mm_xor_si128(low_variance, _mm_set1_epi8(-1));
    if SHAPE == INNER {
        // The outer taps count only where the variance is high; the outer
        // pixels move only where it is not.
        let w = _mm_and_si128(base_delta(_mm_and_si128(outer, hev), p0, q0), mask);
        let (p0, q0, a) = adjust(p0, q0, w);
        // `(a + 1) >> 1`; `a` lies in -16..=15, so the addition is exact.
        let rounded = shift_right_i8::<1>(_mm_adds_epi8(a, _mm_set1_epi8(1)));
        let half = _mm_and_si128(rounded, low_variance);
        taps[2] = flip(_mm_adds_epi8(p1, half));
        (taps[3], taps[4]) = (flip(p0), flip(q0));
        taps[5] = flip(_mm_subs_epi8(q1, half));
        return;
    }
    let w = _mm_and_si128(base_delta(outer, p0, q0), mask);
    // Zero deltas change nothing, so each lane takes one of the two paths.
    let (p0, q0, _) = adjust(p0, q0, _mm_and_si128(w, hev));
    let wide = _mm_and_si128(w, low_variance);
    let (a27, a18, a9) = scaled_deltas(wide);
    let (p2, q2) = (flip(taps[1]), flip(taps[6]));
    taps[1] = flip(_mm_adds_epi8(p2, a9));
    taps[2] = flip(_mm_adds_epi8(p1, a18));
    taps[3] = flip(_mm_adds_epi8(p0, a27));
    taps[4] = flip(_mm_subs_epi8(q0, a27));
    taps[5] = flip(_mm_subs_epi8(q1, a18));
    taps[6] = flip(_mm_subs_epi8(q2, a9));
}

/// Lanes where the edge is filtered.
#[inline]
#[target_feature(enable = "sse2")]
fn filter_mask<const SHAPE: u8>(t: &Taps, limits: Limits) -> __m128i {
    let d0 = abd(t[3], t[4]);
    // `|p1 - q1| / 2`: the 16-bit shift drags in a bit of the next byte.
    let d1 = _mm_and_si128(_mm_srli_epi16::<1>(abd(t[2], t[5])), splat_u8(0x7f));
    let step = _mm_adds_epu8(_mm_adds_epu8(d0, d0), d1);
    if SHAPE == SIMPLE {
        return le_u8(step, limits.edge);
    }
    let p = _mm_max_epu8(abd(t[0], t[1]), abd(t[1], t[2]));
    let q = _mm_max_epu8(abd(t[7], t[6]), abd(t[6], t[5]));
    let inner = _mm_max_epu8(abd(t[2], t[3]), abd(t[5], t[4]));
    let interior = le_u8(_mm_max_epu8(_mm_max_epu8(p, q), inner), limits.interior);
    _mm_and_si128(interior, le_u8(step, limits.edge))
}

/// `clamp(outer + 3 * (q0 - p0))`. Saturating at every step gives the
/// clamped sum because all three added terms have one sign.
#[inline]
#[target_feature(enable = "sse2")]
fn base_delta(outer: __m128i, p0: __m128i, q0: __m128i) -> __m128i {
    let step = _mm_subs_epi8(q0, p0);
    _mm_adds_epi8(_mm_adds_epi8(_mm_adds_epi8(outer, step), step), step)
}

/// Moves `p0` and `q0` towards each other by about `w / 8`; also returns
/// the amount `q0` moved.
#[inline]
#[target_feature(enable = "sse2")]
fn adjust(p0: __m128i, q0: __m128i, w: __m128i) -> (__m128i, __m128i, __m128i) {
    let a = shift_right_i8::<3>(_mm_adds_epi8(w, _mm_set1_epi8(4)));
    let b = shift_right_i8::<3>(_mm_adds_epi8(w, _mm_set1_epi8(3)));
    (_mm_adds_epi8(p0, b), _mm_subs_epi8(q0, a), a)
}

/// `(f * w + 63) >> 7` for `f` = 27, 18 and 9; each fits eight bits.
#[inline]
#[target_feature(enable = "sse2")]
fn scaled_deltas(w: __m128i) -> (__m128i, __m128i, __m128i) {
    // Sign-extended 16-bit copies of the low and high eight lanes.
    let low = _mm_srai_epi16::<8>(_mm_unpacklo_epi8(w, w));
    let high = _mm_srai_epi16::<8>(_mm_unpackhi_epi8(w, w));
    let rounding = _mm_set1_epi16(63);
    let scale = |factor: i16| {
        let f = _mm_set1_epi16(factor);
        let lo = _mm_srai_epi16::<7>(_mm_add_epi16(_mm_mullo_epi16(low, f), rounding));
        let hi = _mm_srai_epi16::<7>(_mm_add_epi16(_mm_mullo_epi16(high, f), rounding));
        _mm_packs_epi16(lo, hi)
    };
    (scale(27), scale(18), scale(9))
}
