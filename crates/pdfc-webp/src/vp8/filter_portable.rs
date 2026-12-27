//! The portable loop filter: the reference for the NEON kernels, and what
//! other targets run.
//!
//! Each edge is filtered as 16 lanes of straight-line, branch-free code
//! (one lane per pixel along the edge) so that the compiler vectorises
//! it; the helpers are `#[inline(always)]` so the lane loops end up in
//! one function.

use super::filter::{MbFilter, Plane};

/// Lanes processed together: 16 pixels along an edge.
const LANES: usize = 16;

/// Pixels across an edge for every lane: rows `p3, p2, p1, p0, q0, q1,
/// q2, q3`.
type Taps = [[u8; LANES]; 8];

/// What the filter does to the lanes of one edge.
#[derive(Clone, Copy)]
enum Shape {
    Simple,
    Inner,
    Macroblock,
}

/// Limits of one edge filter call.
#[derive(Clone, Copy)]
struct EdgeLimits {
    edge: i16,
    interior: i16,
    hev: i16,
}

/// Per-lane `|a - b|`.
#[inline(always)]
fn abs_diff(a: &[u8; LANES], b: &[u8; LANES]) -> [u8; LANES] {
    let mut out = [0u8; LANES];
    for l in 0..LANES {
        out[l] = a[l].max(b[l]) - a[l].min(b[l]);
    }
    out
}

/// Lanes where the edge is filtered (0xff) or left alone (0).
#[inline(always)]
fn filter_mask(t: &Taps, shape: Shape, lim: EdgeLimits) -> [u8; LANES] {
    let d0 = abs_diff(&t[3], &t[4]);
    let d1 = abs_diff(&t[2], &t[5]);
    let edge = lim.edge.clamp(0, 255) as u8;
    let mut mask = [0u8; LANES];
    for l in 0..LANES {
        let sum = d0[l].saturating_add(d0[l]).saturating_add(d1[l] >> 1);
        mask[l] = if sum <= edge { 0xff } else { 0 };
    }
    if matches!(shape, Shape::Simple) {
        return mask;
    }
    let mut m = abs_diff(&t[0], &t[1]);
    for (a, b) in [(1, 2), (2, 3), (7, 6), (6, 5), (5, 4)] {
        let d = abs_diff(&t[a], &t[b]);
        for l in 0..LANES {
            m[l] = m[l].max(d[l]);
        }
    }
    let interior = lim.interior.clamp(0, 255) as u8;
    for l in 0..LANES {
        mask[l] &= if m[l] <= interior { 0xff } else { 0 };
    }
    mask
}

/// Lanes with high edge variance (0xff).
#[inline(always)]
fn hev_mask(t: &Taps, lim: EdgeLimits) -> [u8; LANES] {
    let a = abs_diff(&t[2], &t[3]);
    let b = abs_diff(&t[5], &t[4]);
    let hev = lim.hev.clamp(0, 255) as u8;
    let mut out = [0u8; LANES];
    for l in 0..LANES {
        out[l] = if a[l].max(b[l]) > hev { 0xff } else { 0 };
    }
    out
}

#[inline(always)]
fn signed(row: &[u8; LANES]) -> [i16; LANES] {
    let mut out = [0i16; LANES];
    for l in 0..LANES {
        out[l] = i16::from(row[l]) - 128;
    }
    out
}

#[inline(always)]
fn c8(v: i16) -> i16 {
    v.clamp(-128, 127)
}

/// Writes `value` (signed domain) into the lanes of `row` selected by
/// `mask`.
#[inline(always)]
fn store_masked(row: &mut [u8; LANES], value: &[i16; LANES], mask: &[u8; LANES]) {
    for l in 0..LANES {
        let v = (c8(value[l]) + 128) as u8;
        row[l] = (v & mask[l]) | (row[l] & !mask[l]);
    }
}

/// Filters every lane of `t` (section 15.2 to 15.4), as straight-line
/// lane loops that vectorise.
#[inline(always)]
fn filter_lanes(t: &mut Taps, shape: Shape, lim: EdgeLimits) -> bool {
    // Both terms of the adjustment vanish on symmetric taps.
    if t[3] == t[4] && t[2] == t[5] {
        return false;
    }
    let mask = filter_mask(t, shape, lim);
    if mask == [0; LANES] {
        return false;
    }
    let hev = if matches!(shape, Shape::Simple) {
        [0xff; LANES]
    } else {
        hev_mask(t, lim)
    };
    let (p1, p0, q0, q1) = (signed(&t[2]), signed(&t[3]), signed(&t[4]), signed(&t[5]));
    // w: the filter value; outer taps used unless an inner edge without
    // high variance.
    let mut w = [0i16; LANES];
    for l in 0..LANES {
        let outer = c8(p1[l] - q1[l]);
        let use_outer = !matches!(shape, Shape::Inner) || hev[l] != 0;
        w[l] = c8(if use_outer { outer } else { 0 } + 3 * (q0[l] - p0[l]));
    }
    let (mut np0, mut nq0) = ([0i16; LANES], [0i16; LANES]);
    let (mut a, mut b) = ([0i16; LANES], [0i16; LANES]);
    for l in 0..LANES {
        a[l] = c8(w[l] + 4) >> 3;
        b[l] = c8(w[l] + 3) >> 3;
        np0[l] = p0[l] + b[l];
        nq0[l] = q0[l] - a[l];
    }
    match shape {
        Shape::Simple => {}
        Shape::Inner => {
            let (mut np1, mut nq1) = (p1, q1);
            for l in 0..LANES {
                let a2 = (a[l] + 1) >> 1;
                if hev[l] == 0 {
                    np1[l] = p1[l] + a2;
                    nq1[l] = q1[l] - a2;
                }
            }
            store_masked(&mut t[2], &np1, &mask);
            store_masked(&mut t[5], &nq1, &mask);
        }
        Shape::Macroblock => {
            let (p2, q2) = (signed(&t[1]), signed(&t[6]));
            let (mut np2, mut np1, mut nq1, mut nq2) = (p2, p1, q1, q2);
            for l in 0..LANES {
                if hev[l] == 0 {
                    let a27 = c8((27 * w[l] + 63) >> 7);
                    let a18 = c8((18 * w[l] + 63) >> 7);
                    let a9 = c8((9 * w[l] + 63) >> 7);
                    np0[l] = p0[l] + a27;
                    nq0[l] = q0[l] - a27;
                    np1[l] = p1[l] + a18;
                    nq1[l] = q1[l] - a18;
                    np2[l] = p2[l] + a9;
                    nq2[l] = q2[l] - a9;
                }
            }
            store_masked(&mut t[1], &np2, &mask);
            store_masked(&mut t[2], &np1, &mask);
            store_masked(&mut t[5], &nq1, &mask);
            store_masked(&mut t[6], &nq2, &mask);
        }
    }
    store_masked(&mut t[3], &np0, &mask);
    store_masked(&mut t[4], &nq0, &mask);
    true
}

/// Lanes of a horizontal edge (between rows) at `start`, which is the
/// first pixel of row q0; `count` lanes along the row.
#[inline(always)]
fn load_rows(buf: &[u8], start: usize, stride: usize, count: usize, t: &mut Taps, lane0: usize) {
    for (k, row) in t.iter_mut().enumerate() {
        let at = start + k * stride - 4 * stride;
        row[lane0..lane0 + count].copy_from_slice(&buf[at..at + count]);
    }
}

#[inline(always)]
fn store_rows(buf: &mut [u8], start: usize, stride: usize, count: usize, t: &Taps, lane0: usize) {
    for (k, row) in t.iter().enumerate().take(7).skip(1) {
        let at = start + k * stride - 4 * stride;
        buf[at..at + count].copy_from_slice(&row[lane0..lane0 + count]);
    }
}

/// Lanes of a vertical edge (between columns) at `start`, the q0 pixel
/// of the first row; `count` rows.
#[inline(always)]
fn load_cols(buf: &[u8], start: usize, stride: usize, count: usize, t: &mut Taps, lane0: usize) {
    for r in 0..count {
        let at = start + r * stride - 4;
        let px = &buf[at..at + 8];
        for k in 0..8 {
            t[k][lane0 + r] = px[k];
        }
    }
}

#[inline(always)]
fn store_cols(buf: &mut [u8], start: usize, stride: usize, count: usize, t: &Taps, lane0: usize) {
    for r in 0..count {
        let at = start + r * stride - 4;
        let px = &mut buf[at..at + 8];
        for k in 1..7 {
            px[k] = t[k][lane0 + r];
        }
    }
}

/// Filters a full 16-pixel luma edge.
fn luma_edge(
    buf: &mut [u8],
    start: usize,
    stride: usize,
    vertical: bool,
    shape: Shape,
    lim: EdgeLimits,
) {
    let mut t: Taps = [[0; LANES]; 8];
    if vertical {
        load_cols(buf, start, stride, 16, &mut t, 0);
        if !filter_lanes(&mut t, shape, lim) {
            return;
        }
        store_cols(buf, start, stride, 16, &t, 0);
    } else {
        load_rows(buf, start, stride, 16, &mut t, 0);
        if !filter_lanes(&mut t, shape, lim) {
            return;
        }
        store_rows(buf, start, stride, 16, &t, 0);
    }
}

/// Filters the same 8-pixel edge of both chroma planes at once.
fn chroma_edge(
    u: &mut [u8],
    v: &mut [u8],
    start: usize,
    stride: usize,
    vertical: bool,
    shape: Shape,
    lim: EdgeLimits,
) {
    let mut t: Taps = [[0; LANES]; 8];
    if vertical {
        load_cols(u, start, stride, 8, &mut t, 0);
        load_cols(v, start, stride, 8, &mut t, 8);
        if !filter_lanes(&mut t, shape, lim) {
            return;
        }
        store_cols(u, start, stride, 8, &t, 0);
        store_cols(v, start, stride, 8, &t, 8);
    } else {
        load_rows(u, start, stride, 8, &mut t, 0);
        load_rows(v, start, stride, 8, &mut t, 8);
        if !filter_lanes(&mut t, shape, lim) {
            return;
        }
        store_rows(u, start, stride, 8, &t, 0);
        store_rows(v, start, stride, 8, &t, 8);
    }
}

impl MbFilter {
    fn limits(self, edge: i32) -> EdgeLimits {
        EdgeLimits {
            edge: edge as i16,
            interior: i16::from(self.interior),
            hev: i16::from(self.hev_threshold),
        }
    }
}

/// Which edges of a macroblock row or macroblock adjoin decoded samples.
#[derive(Clone, Copy)]
struct Inside {
    top: bool,
    left: bool,
}

/// Filters one macroblock of the luma plane, at `origin`, with the simple
/// filter.
fn simple_mb(y: &mut Plane<'_>, origin: usize, inside: Inside, f: MbFilter) {
    if f.level == 0 {
        return;
    }
    let stride = y.stride;
    let (mb_lim, sub_lim) = (f.limits(f.mb_edge_limit()), f.limits(f.sub_edge_limit()));
    if inside.left {
        luma_edge(y.data, origin, stride, true, Shape::Simple, mb_lim);
    }
    if f.inner {
        for x in [4, 8, 12] {
            luma_edge(y.data, origin + x, stride, true, Shape::Simple, sub_lim);
        }
    }
    if inside.top {
        luma_edge(y.data, origin, stride, false, Shape::Simple, mb_lim);
    }
    if f.inner {
        for r in [4, 8, 12] {
            let at = origin + r * stride;
            luma_edge(y.data, at, stride, false, Shape::Simple, sub_lim);
        }
    }
}

/// Filters the luma part of a macroblock at `origin` with the normal
/// filter, in the order of section 15: left edge, inner vertical edges,
/// top edge, inner horizontal edges.
fn normal_luma(y: &mut Plane<'_>, origin: usize, inside: Inside, f: MbFilter) {
    let stride = y.stride;
    let (mb_lim, sub_lim) = (f.limits(f.mb_edge_limit()), f.limits(f.sub_edge_limit()));
    if inside.left {
        luma_edge(y.data, origin, stride, true, Shape::Macroblock, mb_lim);
    }
    if f.inner {
        for x in [4, 8, 12] {
            luma_edge(y.data, origin + x, stride, true, Shape::Inner, sub_lim);
        }
    }
    if inside.top {
        luma_edge(y.data, origin, stride, false, Shape::Macroblock, mb_lim);
    }
    if f.inner {
        for r in [4, 8, 12] {
            let at = origin + r * stride;
            luma_edge(y.data, at, stride, false, Shape::Inner, sub_lim);
        }
    }
}

/// Filters both chroma planes of a macroblock at `origin`, in the order of
/// [`normal_luma`].
fn normal_chroma(u: &mut Plane<'_>, v: &mut Plane<'_>, origin: usize, inside: Inside, f: MbFilter) {
    let stride = u.stride;
    assert_eq!(stride, v.stride);
    let (mb_lim, sub_lim) = (f.limits(f.mb_edge_limit()), f.limits(f.sub_edge_limit()));
    let mut edge = |at: usize, vertical: bool, shape: Shape, lim: EdgeLimits| {
        chroma_edge(u.data, v.data, at, stride, vertical, shape, lim);
    };
    if inside.left {
        edge(origin, true, Shape::Macroblock, mb_lim);
    }
    if f.inner {
        edge(origin + 4, true, Shape::Inner, sub_lim);
    }
    if inside.top {
        edge(origin, false, Shape::Macroblock, mb_lim);
    }
    if f.inner {
        edge(origin + 4 * stride, false, Shape::Inner, sub_lim);
    }
}

/// See [`super::filter::simple_row`].
pub(super) fn simple_row(y: &mut Plane<'_>, origin: usize, has_top: bool, filters: &[MbFilter]) {
    for (mb_x, &f) in filters.iter().enumerate() {
        let inside = Inside {
            top: has_top,
            left: mb_x > 0,
        };
        simple_mb(y, origin + mb_x * 16, inside, f);
    }
}

/// See [`super::filter::normal_row`].
pub(super) fn normal_row(
    [y, u, v]: [&mut Plane<'_>; 3],
    [luma, chroma]: [usize; 2],
    has_top: bool,
    filters: &[MbFilter],
) {
    for (mb_x, &f) in filters.iter().enumerate() {
        if f.level == 0 {
            continue;
        }
        let inside = Inside {
            top: has_top,
            left: mb_x > 0,
        };
        normal_luma(y, luma + mb_x * 16, inside, f);
        normal_chroma(u, v, chroma + mb_x * 8, inside, f);
    }
}
