//! The loop filter of RFC 6386 section 15, applied to whole planes one
//! macroblock row at a time, by a NEON or SSE2 kernel or the portable one.

/// Filter strength of one macroblock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MbFilter {
    /// Filter level 0..=63; 0 disables filtering.
    pub level: u8,
    /// Interior limit (`I` in the spec).
    pub interior: u8,
    /// High edge variance threshold.
    pub hev_threshold: u8,
    /// Whether the inner (sub-block) edges are filtered.
    pub inner: bool,
}

impl MbFilter {
    /// Derives the limits of section 15.2 for a level and sharpness.
    pub(crate) fn new(level: i32, sharpness: u8, inner: bool) -> Self {
        let level = level.clamp(0, 63) as u8;
        let mut interior = level;
        if sharpness > 0 {
            interior >>= if sharpness > 4 { 2 } else { 1 };
            interior = interior.min(9 - sharpness);
        }
        let interior = interior.max(1);
        let hev_threshold = match level {
            40.. => 2,
            15..=39 => 1,
            _ => 0,
        };
        Self {
            level,
            interior,
            hev_threshold,
            inner,
        }
    }

    pub(super) fn mb_edge_limit(self) -> i32 {
        (i32::from(self.level) + 2) * 2 + i32::from(self.interior)
    }

    pub(super) fn sub_edge_limit(self) -> i32 {
        i32::from(self.level) * 2 + i32::from(self.interior)
    }
}

/// A plane and its stride.
pub(crate) struct Plane<'p> {
    pub data: &'p mut [u8],
    pub stride: usize,
}

/// Filters a macroblock row of the luma plane with the simple filter.
/// `origin` is the first sample of the row; `has_top` tells whether
/// another row lies above it.
pub(crate) fn simple_row(y: &mut Plane<'_>, origin: usize, has_top: bool, filters: &[MbFilter]) {
    #[cfg(target_arch = "aarch64")]
    {
        #[allow(unsafe_code)]
        // SAFETY: NEON is part of the baseline of every `aarch64` target
        // this crate builds for, and the kernel has no other precondition.
        unsafe {
            super::filter_neon::simple_row(y, origin, has_top, filters);
        }
    }
    #[cfg(target_arch = "x86_64")]
    {
        #[allow(unsafe_code)]
        // SAFETY: SSE2 is part of the baseline of every `x86_64` target,
        // and the kernel has no other precondition.
        unsafe {
            super::filter_sse2::simple_row(y, origin, has_top, filters);
        }
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    super::filter_portable::simple_row(y, origin, has_top, filters);
}

/// Filters a macroblock row of all planes with the normal filter.
/// `origins` are the first samples of the row in the luma plane and in
/// both chroma planes.
pub(crate) fn normal_row(
    planes: [&mut Plane<'_>; 3],
    origins: [usize; 2],
    has_top: bool,
    filters: &[MbFilter],
) {
    #[cfg(target_arch = "aarch64")]
    {
        #[allow(unsafe_code)]
        // SAFETY: NEON is part of the baseline of every `aarch64` target
        // this crate builds for, and the kernel has no other precondition.
        unsafe {
            super::filter_neon::normal_row(planes, origins, has_top, filters);
        }
    }
    #[cfg(target_arch = "x86_64")]
    {
        #[allow(unsafe_code)]
        // SAFETY: SSE2 is part of the baseline of every `x86_64` target,
        // and the kernel has no other precondition.
        unsafe {
            super::filter_sse2::normal_row(planes, origins, has_top, filters);
        }
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    super::filter_portable::normal_row(planes, origins, has_top, filters);
}

#[cfg(test)]
mod tests {
    use super::super::filter_portable;
    use super::*;

    /// The straightforward per-pixel filter the lane version must match.
    mod reference {
        use super::super::MbFilter;
        #[inline]
        fn u2s(v: u8) -> i32 {
            i32::from(v) - 128
        }

        #[inline]
        fn s2u(v: i32) -> u8 {
            (v.clamp(-128, 127) + 128) as u8
        }

        #[inline]
        fn c8(v: i32) -> i32 {
            v.clamp(-128, 127)
        }

        /// Pixels across one edge position: `buf[i - k * step]` are p0..p3 and
        /// `buf[i + k * step]` are q0..q3.
        struct Taps<'b> {
            buf: &'b mut [u8],
            i: usize,
            step: usize,
        }

        impl Taps<'_> {
            #[inline]
            fn p(&self, k: usize) -> u8 {
                self.buf[self.i - (k + 1) * self.step]
            }

            #[inline]
            fn q(&self, k: usize) -> u8 {
                self.buf[self.i + k * self.step]
            }

            #[inline]
            fn set_p(&mut self, k: usize, v: i32) {
                self.buf[self.i - (k + 1) * self.step] = s2u(v);
            }

            #[inline]
            fn set_q(&mut self, k: usize, v: i32) {
                self.buf[self.i + k * self.step] = s2u(v);
            }

            /// `2 |p0 - q0| + |p1 - q1| / 2 <= edge_limit`.
            #[inline]
            fn edge_ok(&self, edge_limit: i32) -> bool {
                let d0 = (i32::from(self.p(0)) - i32::from(self.q(0))).abs();
                let d1 = (i32::from(self.p(1)) - i32::from(self.q(1))).abs();
                d0 * 2 + (d1 >> 1) <= edge_limit
            }

            #[inline]
            fn interior_ok(&self, interior: i32) -> bool {
                let d = |a: u8, b: u8| (i32::from(a) - i32::from(b)).abs() <= interior;
                d(self.p(3), self.p(2))
                    && d(self.p(2), self.p(1))
                    && d(self.p(1), self.p(0))
                    && d(self.q(3), self.q(2))
                    && d(self.q(2), self.q(1))
                    && d(self.q(1), self.q(0))
            }

            #[inline]
            fn high_variance(&self, threshold: i32) -> bool {
                (i32::from(self.p(1)) - i32::from(self.p(0))).abs() > threshold
                    || (i32::from(self.q(1)) - i32::from(self.q(0))).abs() > threshold
            }

            /// The `common_adjust` step: moves p0 and q0 towards each other.
            #[inline]
            fn common_adjust(&mut self, use_outer_taps: bool) -> i32 {
                let (p1, p0, q0, q1) = (
                    u2s(self.p(1)),
                    u2s(self.p(0)),
                    u2s(self.q(0)),
                    u2s(self.q(1)),
                );
                let outer = if use_outer_taps { c8(p1 - q1) } else { 0 };
                let a = c8(outer + 3 * (q0 - p0));
                let b = c8(a + 3) >> 3;
                let a = c8(a + 4) >> 3;
                self.set_q(0, q0 - a);
                self.set_p(0, p0 + b);
                a
            }

            #[inline]
            fn simple(&mut self, edge_limit: i32) {
                if self.edge_ok(edge_limit) {
                    self.common_adjust(true);
                }
            }

            #[inline]
            fn inner_edge(&mut self, f: MbFilter) {
                if !self.edge_ok(f.sub_edge_limit()) || !self.interior_ok(i32::from(f.interior)) {
                    return;
                }
                let hev = self.high_variance(i32::from(f.hev_threshold));
                let (p1, q1) = (u2s(self.p(1)), u2s(self.q(1)));
                let a = (self.common_adjust(hev) + 1) >> 1;
                if !hev {
                    self.set_q(1, q1 - a);
                    self.set_p(1, p1 + a);
                }
            }

            #[inline]
            fn mb_edge(&mut self, f: MbFilter) {
                if !self.edge_ok(f.mb_edge_limit()) || !self.interior_ok(i32::from(f.interior)) {
                    return;
                }
                if self.high_variance(i32::from(f.hev_threshold)) {
                    self.common_adjust(true);
                    return;
                }
                let (p2, p1, p0) = (u2s(self.p(2)), u2s(self.p(1)), u2s(self.p(0)));
                let (q0, q1, q2) = (u2s(self.q(0)), u2s(self.q(1)), u2s(self.q(2)));
                let w = c8(c8(p1 - q1) + 3 * (q0 - p0));
                let a = c8((27 * w + 63) >> 7);
                self.set_q(0, q0 - a);
                self.set_p(0, p0 + a);
                let a = c8((18 * w + 63) >> 7);
                self.set_q(1, q1 - a);
                self.set_p(1, p1 + a);
                let a = c8((9 * w + 63) >> 7);
                self.set_q(2, q2 - a);
                self.set_p(2, p2 + a);
            }
        }

        /// Which filter shape to run along an edge.
        #[derive(Clone, Copy)]
        enum EdgeKind {
            Simple(i32),
            Inner(MbFilter),
            Macroblock(MbFilter),
        }

        /// Filters `count` positions of one edge starting at `start`: `step`
        /// crosses the edge, `pitch` moves along it.
        fn filter_edge(
            buf: &mut [u8],
            start: usize,
            step: usize,
            pitch: usize,
            count: usize,
            kind: EdgeKind,
        ) {
            let mut taps = Taps {
                buf,
                i: start,
                step,
            };
            for k in 0..count {
                taps.i = start + k * pitch;
                match kind {
                    EdgeKind::Simple(limit) => taps.simple(limit),
                    EdgeKind::Inner(f) => taps.inner_edge(f),
                    EdgeKind::Macroblock(f) => taps.mb_edge(f),
                }
            }
        }

        /// A plane and its stride.
        pub(crate) struct PlaneRef<'p> {
            pub data: &'p mut [u8],
            pub stride: usize,
        }

        /// Filters one macroblock of the luma plane with the simple filter.
        pub(crate) fn simple_mb(y: &mut PlaneRef<'_>, mb_x: usize, mb_y: usize, f: MbFilter) {
            if f.level == 0 {
                return;
            }
            let stride = y.stride;
            let origin = mb_y * 16 * stride + mb_x * 16;
            let mb_limit = EdgeKind::Simple(f.mb_edge_limit());
            let sub_limit = EdgeKind::Simple(f.sub_edge_limit());
            if mb_x > 0 {
                filter_edge(y.data, origin, 1, stride, 16, mb_limit);
            }
            if f.inner {
                for x in [4, 8, 12] {
                    filter_edge(y.data, origin + x, 1, stride, 16, sub_limit);
                }
            }
            if mb_y > 0 {
                filter_edge(y.data, origin, stride, 1, 16, mb_limit);
            }
            if f.inner {
                for r in [4, 8, 12] {
                    filter_edge(y.data, origin + r * stride, stride, 1, 16, sub_limit);
                }
            }
        }

        /// Filters one macroblock (luma and both chroma planes) with the normal
        /// filter, in the order of section 15: left edge, inner vertical edges,
        /// top edge, inner horizontal edges.
        pub(crate) fn normal_mb(
            planes: [&mut PlaneRef<'_>; 3],
            mb_x: usize,
            mb_y: usize,
            f: MbFilter,
        ) {
            if f.level == 0 {
                return;
            }
            for (index, plane) in planes.into_iter().enumerate() {
                let size = if index == 0 { 16 } else { 8 };
                let stride = plane.stride;
                let origin = mb_y * size * stride + mb_x * size;
                let inner_steps: &[usize] = if size == 16 { &[4, 8, 12] } else { &[4] };
                if mb_x > 0 {
                    filter_edge(plane.data, origin, 1, stride, size, EdgeKind::Macroblock(f));
                }
                if f.inner {
                    for &x in inner_steps {
                        filter_edge(plane.data, origin + x, 1, stride, size, EdgeKind::Inner(f));
                    }
                }
                if mb_y > 0 {
                    filter_edge(plane.data, origin, stride, 1, size, EdgeKind::Macroblock(f));
                }
                if f.inner {
                    for &r in inner_steps {
                        filter_edge(
                            plane.data,
                            origin + r * stride,
                            stride,
                            1,
                            size,
                            EdgeKind::Inner(f),
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn limits_follow_the_spec() {
        let f = MbFilter::new(20, 0, true);
        assert_eq!((f.interior, f.hev_threshold), (20, 1));
        assert_eq!(f.mb_edge_limit(), 64);
        assert_eq!(f.sub_edge_limit(), 60);
        let sharp = MbFilter::new(63, 7, false);
        assert_eq!((sharp.interior, sharp.hev_threshold), (2, 2));
        assert_eq!(MbFilter::new(1, 3, false).interior, 1);
    }

    #[test]
    fn smooths_a_small_step() {
        // A vertical edge between columns 15 and 16 of a 32-wide plane.
        let mut data = vec![0u8; 32 * 16];
        for row in data.chunks_mut(32) {
            row[..16].fill(100);
            row[16..].fill(108);
        }
        let mut plane = Plane {
            data: &mut data,
            stride: 32,
        };
        let f = MbFilter::new(30, 0, false);
        // The second macroblock of the row; the first is left alone.
        simple_row(&mut plane, 0, false, &[MbFilter::default(), f]);
        assert!(data[15] > 100 && data[16] < 108);
    }

    fn random_plane(seed: u64, len: usize) -> Vec<u8> {
        let mut x = seed | 1;
        (0..len)
            .map(|i| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                // Mostly smooth with occasional steps, so every branch runs.
                let base = (i % 37) as u8 * 3 + 60;
                base.wrapping_add((x % 9) as u8)
                    .wrapping_add(if x.is_multiple_of(23) { 70 } else { 0 })
            })
            .collect()
    }

    /// Columns around the test planes, as in the decoder's strips.
    const MARGIN_PX: usize = 16;

    /// Copies a plane into one with margins on both sides.
    fn pad(plane: &[u8], width: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for row in plane.chunks(width) {
            out.extend_from_slice(&[129; MARGIN_PX]);
            out.extend_from_slice(row);
            out.extend_from_slice(&[7; MARGIN_PX]);
        }
        out
    }

    type Planes = [Vec<u8>; 3];
    type SimpleRow = fn(&mut Plane<'_>, usize, bool, &[MbFilter]);
    type NormalRow = fn([&mut Plane<'_>; 3], [usize; 2], bool, &[MbFilter]);

    /// Filters every macroblock row of padded copies of `planes`.
    fn run(planes: &Planes, width_mbs: usize, filters: &[MbFilter], row: NormalRow) -> Planes {
        let (ys, cs) = (width_mbs * 16, width_mbs * 8);
        let mut y = pad(&planes[0], ys);
        let (mut u, mut v) = (pad(&planes[1], cs), pad(&planes[2], cs));
        let (ys, cs) = (ys + 2 * MARGIN_PX, cs + 2 * MARGIN_PX);
        for (mb_y, filters) in filters.chunks(width_mbs).enumerate() {
            let origins = [mb_y * 16 * ys, mb_y * 8 * cs].map(|at| at + MARGIN_PX);
            let mut y = Plane {
                data: &mut y,
                stride: ys,
            };
            let mut u = Plane {
                data: &mut u,
                stride: cs,
            };
            let mut v = Plane {
                data: &mut v,
                stride: cs,
            };
            row([&mut y, &mut u, &mut v], origins, mb_y > 0, filters);
        }
        [y, u, v]
    }

    fn run_simple(luma: &[u8], width_mbs: usize, filters: &[MbFilter], row: SimpleRow) -> Vec<u8> {
        let stride = width_mbs * 16 + 2 * MARGIN_PX;
        let mut y = pad(luma, width_mbs * 16);
        for (mb_y, filters) in filters.chunks(width_mbs).enumerate() {
            let mut plane = Plane {
                data: &mut y,
                stride,
            };
            row(
                &mut plane,
                mb_y * 16 * stride + MARGIN_PX,
                mb_y > 0,
                filters,
            );
        }
        y
    }

    fn run_reference(
        planes: &Planes,
        width_mbs: usize,
        filters: &[MbFilter],
        simple: bool,
    ) -> Planes {
        let mut out = planes.clone();
        let [y, u, v] = &mut out;
        let mut y = reference::PlaneRef {
            data: y,
            stride: width_mbs * 16,
        };
        let mut u = reference::PlaneRef {
            data: u,
            stride: width_mbs * 8,
        };
        let mut v = reference::PlaneRef {
            data: v,
            stride: width_mbs * 8,
        };
        for (i, &f) in filters.iter().enumerate() {
            let (mb_x, mb_y) = (i % width_mbs, i / width_mbs);
            if simple {
                reference::simple_mb(&mut y, mb_x, mb_y, f);
            } else {
                reference::normal_mb([&mut y, &mut u, &mut v], mb_x, mb_y, f);
            }
        }
        out
    }

    /// The kernel in use and the portable one both match the reference,
    /// and neither touches the margins.
    #[test]
    fn row_filters_match_the_reference() {
        let (mb_w, mb_h) = (3usize, 3usize);
        let mut changed = 0;
        for seed in 1..200u64 {
            let planes = [
                random_plane(seed, mb_w * mb_h * 256),
                random_plane(seed + 900, mb_w * mb_h * 64),
                random_plane(seed + 1900, mb_w * mb_h * 64),
            ];
            let filters: Vec<MbFilter> = (0..mb_w * mb_h)
                .map(|i| {
                    let x = seed
                        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
                        .rotate_left(i as u32 * 7);
                    MbFilter::new((x % 64) as i32, (x >> 8) as u8 % 8, x >> 16 & 1 == 1)
                })
                .collect();
            let [y, u, v] = run_reference(&planes, mb_w, &filters, false);
            changed += usize::from(y != planes[0]);
            let expected = [pad(&y, mb_w * 16), pad(&u, mb_w * 8), pad(&v, mb_w * 8)];
            for row in [normal_row as NormalRow, filter_portable::normal_row] {
                assert!(run(&planes, mb_w, &filters, row) == expected, "seed {seed}");
            }
            let [y, ..] = run_reference(&planes, mb_w, &filters, true);
            let expected = pad(&y, mb_w * 16);
            for row in [simple_row as SimpleRow, filter_portable::simple_row] {
                let out = run_simple(&planes[0], mb_w, &filters, row);
                assert!(out == expected, "simple, seed {seed}");
            }
        }
        assert!(changed > 100, "the test planes get filtered");
    }
}
