//! NEON build of the loop filter (RFC 6386 section 15): sixteen pixels of
//! an edge at a time in saturating 8-bit arithmetic. The portable filter
//! of [`super::filter`] defines the results; tests compare the two.

use core::arch::aarch64::{
    int8x16_t, uint8x16_t, vabdq_u8, vaddq_s16, vandq_s8, vandq_u8, vbicq_s8, vcgtq_u8, vcleq_u8,
    vcombine_s8, vcombine_u8, vdupq_n_s8, vdupq_n_s16, vdupq_n_u8, veorq_s8, vget_low_s8, vmaxq_u8,
    vmovl_high_s8, vmovl_s8, vmulq_n_s16, vqaddq_s8, vqaddq_u8, vqsubq_s8, vreinterpretq_s8_u8,
    vreinterpretq_u8_s8, vreinterpretq_u8_u16, vreinterpretq_u8_u32, vreinterpretq_u16_u8,
    vreinterpretq_u32_u8, vrshrq_n_s8, vshrn_n_s16, vshrq_n_s8, vshrq_n_u8, vtrn1q_u8, vtrn1q_u16,
    vtrn1q_u32, vtrn2q_u8, vtrn2q_u16, vtrn2q_u32, vzip1q_u8, vzip1q_u16, vzip2q_u8, vzip2q_u16,
};

use super::filter::{MbFilter, Plane};
use crate::neon::{load_u8x8, load_u8x16, store_u8x16};

/// Pixels across an edge, sixteen lanes each: `p3, p2, p1, p0, q0, q1,
/// q2, q3`.
type Taps = [uint8x16_t; 8];

/// What the filter does to an edge, as const generic parameters.
const SIMPLE: u8 = 0;
const INNER: u8 = 1;
const MACROBLOCK: u8 = 2;

/// Limits of one edge in every lane.
#[derive(Clone, Copy)]
struct Limits {
    edge: uint8x16_t,
    interior: uint8x16_t,
    hev: uint8x16_t,
}

impl Limits {
    #[inline]
    #[target_feature(enable = "neon")]
    fn new(filter: MbFilter, edge: i32) -> Self {
        // At most (63 + 2) * 2 + 63.
        debug_assert!((0..=255).contains(&edge));
        Self {
            edge: vdupq_n_u8(edge as u8),
            interior: vdupq_n_u8(filter.interior),
            hev: vdupq_n_u8(filter.hev_threshold),
        }
    }
}

/// See [`super::filter::simple_row`].
#[target_feature(enable = "neon")]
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
#[target_feature(enable = "neon")]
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

/// Filters the edge above the sixteen luma pixels at `at`.
#[inline]
#[target_feature(enable = "neon")]
fn luma_rows<const SHAPE: u8>(plane: &mut [u8], at: usize, stride: usize, limits: Limits) {
    let top = at - 4 * stride;
    let mut taps = [vdupq_n_u8(0); 8];
    for (k, tap) in taps.iter_mut().enumerate() {
        *tap = load_u8x16(bytes16(plane, top + k * stride));
    }
    filter_taps::<SHAPE>(&mut taps, limits);
    for (k, &tap) in taps.iter().enumerate().take(7).skip(1) {
        let start = top + k * stride;
        if let Some(row) = plane[start..].first_chunk_mut() {
            store_u8x16(row, tap);
        }
    }
}

/// Filters the edges above the eight pixels at `at` of both planes.
#[inline]
#[target_feature(enable = "neon")]
fn chroma_rows<const SHAPE: u8>(
    u: &mut [u8],
    v: &mut [u8],
    at: usize,
    stride: usize,
    limits: Limits,
) {
    let top = at - 4 * stride;
    let mut taps = [vdupq_n_u8(0); 8];
    for (k, tap) in taps.iter_mut().enumerate() {
        let start = top + k * stride;
        *tap = vcombine_u8(load_u8x8(bytes8(u, start)), load_u8x8(bytes8(v, start)));
    }
    filter_taps::<SHAPE>(&mut taps, limits);
    for (k, &tap) in taps.iter().enumerate().take(7).skip(1) {
        let start = top + k * stride;
        let mut row = [0; 16];
        store_u8x16(&mut row, tap);
        u[start..start + 8].copy_from_slice(&row[..8]);
        v[start..start + 8].copy_from_slice(&row[8..]);
    }
}

/// Filters the edge left of the sixteen luma rows at `at`.
#[inline]
#[target_feature(enable = "neon")]
fn luma_columns<const SHAPE: u8>(plane: &mut [u8], at: usize, stride: usize, limits: Limits) {
    let top = at - 4;
    let mut rows = [vdupq_n_u8(0); 8];
    for (r, row) in rows.iter_mut().enumerate() {
        let low = load_u8x8(bytes8(plane, top + r * stride));
        let high = load_u8x8(bytes8(plane, top + (r + 8) * stride));
        *row = vcombine_u8(low, high);
    }
    let mut taps = transpose_halves(rows);
    filter_taps::<SHAPE>(&mut taps, limits);
    if SHAPE == MACROBLOCK {
        for (r, row) in transpose_halves(taps).into_iter().enumerate() {
            let mut bytes = [0; 16];
            store_u8x16(&mut bytes, row);
            let (low, high) = (top + r * stride, top + (r + 8) * stride);
            plane[low..low + 8].copy_from_slice(&bytes[..8]);
            plane[high..high + 8].copy_from_slice(&bytes[8..]);
        }
    } else {
        for (r, quad) in inner_quads(&taps).iter().enumerate() {
            let start = top + r * stride + 2;
            plane[start..start + 4].copy_from_slice(quad);
        }
    }
}

/// Filters the edges left of the eight rows at `at` of both planes.
#[inline]
#[target_feature(enable = "neon")]
fn chroma_columns<const SHAPE: u8>(
    u: &mut [u8],
    v: &mut [u8],
    at: usize,
    stride: usize,
    limits: Limits,
) {
    let top = at - 4;
    let mut rows = [vdupq_n_u8(0); 8];
    for (r, row) in rows.iter_mut().enumerate() {
        let start = top + r * stride;
        *row = vcombine_u8(load_u8x8(bytes8(u, start)), load_u8x8(bytes8(v, start)));
    }
    let mut taps = transpose_halves(rows);
    filter_taps::<SHAPE>(&mut taps, limits);
    for (r, row) in transpose_halves(taps).into_iter().enumerate() {
        let start = top + r * stride;
        let mut bytes = [0; 16];
        store_u8x16(&mut bytes, row);
        u[start..start + 8].copy_from_slice(&bytes[..8]);
        v[start..start + 8].copy_from_slice(&bytes[8..]);
    }
}

/// Transposes the two 8x8 byte matrices held by the low and by the high
/// halves of `rows`. Its own inverse.
#[inline]
#[target_feature(enable = "neon")]
fn transpose_halves(rows: [uint8x16_t; 8]) -> [uint8x16_t; 8] {
    let mut pairs = [vdupq_n_u8(0); 8];
    for k in [0, 2, 4, 6] {
        pairs[k] = vtrn1q_u8(rows[k], rows[k + 1]);
        pairs[k + 1] = vtrn2q_u8(rows[k], rows[k + 1]);
    }
    let mut quads = [vdupq_n_u8(0); 8];
    for k in [0, 1, 4, 5] {
        let a = vreinterpretq_u16_u8(pairs[k]);
        let b = vreinterpretq_u16_u8(pairs[k + 2]);
        quads[k] = vreinterpretq_u8_u16(vtrn1q_u16(a, b));
        quads[k + 2] = vreinterpretq_u8_u16(vtrn2q_u16(a, b));
    }
    let mut out = [vdupq_n_u8(0); 8];
    for k in 0..4 {
        let a = vreinterpretq_u32_u8(quads[k]);
        let b = vreinterpretq_u32_u8(quads[k + 4]);
        out[k] = vreinterpretq_u8_u32(vtrn1q_u32(a, b));
        out[k + 4] = vreinterpretq_u8_u32(vtrn2q_u32(a, b));
    }
    out
}

/// The four middle taps `p1, p0, q0, q1` of each lane, side by side.
#[inline]
#[target_feature(enable = "neon")]
fn inner_quads(taps: &Taps) -> [[u8; 4]; 16] {
    let [_, _, p1, p0, q0, q1, _, _] = *taps;
    let low = (
        vreinterpretq_u16_u8(vzip1q_u8(p1, p0)),
        vreinterpretq_u16_u8(vzip1q_u8(q0, q1)),
    );
    let high = (
        vreinterpretq_u16_u8(vzip2q_u8(p1, p0)),
        vreinterpretq_u16_u8(vzip2q_u8(q0, q1)),
    );
    let vectors = [
        vzip1q_u16(low.0, low.1),
        vzip2q_u16(low.0, low.1),
        vzip1q_u16(high.0, high.1),
        vzip2q_u16(high.0, high.1),
    ];
    let mut out = [[0; 4]; 16];
    for (quads, vector) in out.as_chunks_mut::<4>().0.iter_mut().zip(vectors) {
        if let Some(bytes) = quads.as_flattened_mut().first_chunk_mut() {
            store_u8x16(bytes, vreinterpretq_u8_u16(vector));
        }
    }
    out
}

/// Filters every lane of `taps` (sections 15.2 to 15.4).
#[inline]
#[target_feature(enable = "neon")]
fn filter_taps<const SHAPE: u8>(taps: &mut Taps, limits: Limits) {
    const { assert!(SHAPE <= MACROBLOCK) };
    let sign = vdupq_n_s8(i8::MIN);
    let mask = vreinterpretq_s8_u8(filter_mask::<SHAPE>(taps, limits));
    let signed = |tap: uint8x16_t| veorq_s8(vreinterpretq_s8_u8(tap), sign);
    let unsigned = |tap: int8x16_t| vreinterpretq_u8_s8(veorq_s8(tap, sign));
    let (p1, p0) = (signed(taps[2]), signed(taps[3]));
    let (q0, q1) = (signed(taps[4]), signed(taps[5]));
    let outer = vqsubq_s8(p1, q1);
    if SHAPE == SIMPLE {
        let w = vandq_s8(base_delta(outer, p0, q0), mask);
        let (p0, q0, _) = adjust(p0, q0, w);
        (taps[3], taps[4]) = (unsigned(p0), unsigned(q0));
        return;
    }
    let hev = vreinterpretq_s8_u8(vcgtq_u8(
        vmaxq_u8(vabdq_u8(taps[2], taps[3]), vabdq_u8(taps[5], taps[4])),
        limits.hev,
    ));
    if SHAPE == INNER {
        // The outer taps count only where the variance is high; the outer
        // pixels move only where it is not.
        let w = vandq_s8(base_delta(vandq_s8(outer, hev), p0, q0), mask);
        let (p0, q0, a) = adjust(p0, q0, w);
        let half = vbicq_s8(vrshrq_n_s8::<1>(a), hev);
        taps[2] = unsigned(vqaddq_s8(p1, half));
        (taps[3], taps[4]) = (unsigned(p0), unsigned(q0));
        taps[5] = unsigned(vqsubq_s8(q1, half));
        return;
    }
    let w = vandq_s8(base_delta(outer, p0, q0), mask);
    // Zero deltas change nothing, so each lane takes one of the two paths.
    let (p0, q0, _) = adjust(p0, q0, vandq_s8(w, hev));
    let wide = vbicq_s8(w, hev);
    let a27 = scaled_delta::<27>(wide);
    let a18 = scaled_delta::<18>(wide);
    let a9 = scaled_delta::<9>(wide);
    let (p2, q2) = (signed(taps[1]), signed(taps[6]));
    taps[1] = unsigned(vqaddq_s8(p2, a9));
    taps[2] = unsigned(vqaddq_s8(p1, a18));
    taps[3] = unsigned(vqaddq_s8(p0, a27));
    taps[4] = unsigned(vqsubq_s8(q0, a27));
    taps[5] = unsigned(vqsubq_s8(q1, a18));
    taps[6] = unsigned(vqsubq_s8(q2, a9));
}

/// Lanes where the edge is filtered.
#[inline]
#[target_feature(enable = "neon")]
fn filter_mask<const SHAPE: u8>(t: &Taps, limits: Limits) -> uint8x16_t {
    let d0 = vabdq_u8(t[3], t[4]);
    let d1 = vshrq_n_u8::<1>(vabdq_u8(t[2], t[5]));
    let step = vqaddq_u8(vqaddq_u8(d0, d0), d1);
    if SHAPE == SIMPLE {
        return vcleq_u8(step, limits.edge);
    }
    let p = vmaxq_u8(vabdq_u8(t[0], t[1]), vabdq_u8(t[1], t[2]));
    let q = vmaxq_u8(vabdq_u8(t[7], t[6]), vabdq_u8(t[6], t[5]));
    let inner = vmaxq_u8(vabdq_u8(t[2], t[3]), vabdq_u8(t[5], t[4]));
    let interior = vcleq_u8(vmaxq_u8(vmaxq_u8(p, q), inner), limits.interior);
    let edge = vcleq_u8(step, limits.edge);
    vandq_u8(interior, edge)
}

/// `clamp(outer + 3 * (q0 - p0))`. Saturating at every step gives the
/// clamped sum because all three added terms have one sign.
#[inline]
#[target_feature(enable = "neon")]
fn base_delta(outer: int8x16_t, p0: int8x16_t, q0: int8x16_t) -> int8x16_t {
    let step = vqsubq_s8(q0, p0);
    vqaddq_s8(vqaddq_s8(vqaddq_s8(outer, step), step), step)
}

/// Moves `p0` and `q0` towards each other by about `w / 8`; also returns
/// the amount `q0` moved.
#[inline]
#[target_feature(enable = "neon")]
fn adjust(p0: int8x16_t, q0: int8x16_t, w: int8x16_t) -> (int8x16_t, int8x16_t, int8x16_t) {
    let a = vshrq_n_s8::<3>(vqaddq_s8(w, vdupq_n_s8(4)));
    let b = vshrq_n_s8::<3>(vqaddq_s8(w, vdupq_n_s8(3)));
    (vqaddq_s8(p0, b), vqsubq_s8(q0, a), a)
}

/// `(FACTOR * w + 63) >> 7`, which fits eight bits for factors up to 127.
#[inline]
#[target_feature(enable = "neon")]
fn scaled_delta<const FACTOR: i16>(w: int8x16_t) -> int8x16_t {
    const { assert!(FACTOR > 0 && FACTOR < 128) };
    let rounding = vdupq_n_s16(63);
    let low = vmulq_n_s16(vmovl_s8(vget_low_s8(w)), FACTOR);
    let high = vmulq_n_s16(vmovl_high_s8(w), FACTOR);
    vcombine_s8(
        vshrn_n_s16::<7>(vaddq_s16(low, rounding)),
        vshrn_n_s16::<7>(vaddq_s16(high, rounding)),
    )
}
