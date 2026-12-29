//! Paths and affine matrices in double precision.

use crate::edges::curve_at;

/// `[a, b, c, d, e, f]`, as PDF writes matrices.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Matrix(pub(crate) [f64; 6]);

impl Matrix {
    pub(crate) const IDENTITY: Self = Self([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    pub(crate) fn from_slice(v: &[f64]) -> Option<Self> {
        let m = Self(*v.first_chunk::<6>()?);
        m.0.iter().all(|x| x.is_finite()).then_some(m)
    }
    pub(crate) const fn translate(x: f64, y: f64) -> Self {
        Self([1.0, 0.0, 0.0, 1.0, x, y])
    }
    pub(crate) const fn scale(x: f64, y: f64) -> Self {
        Self([x, 0.0, 0.0, y, 0.0, 0.0])
    }
    /// Applies `self` first and `then` second.
    #[inline]
    pub(crate) fn then(&self, then: &Self) -> Self {
        let (m, n) = (&self.0, &then.0);
        Self([
            m[0] * n[0] + m[1] * n[2],
            m[0] * n[1] + m[1] * n[3],
            m[2] * n[0] + m[3] * n[2],
            m[2] * n[1] + m[3] * n[3],
            m[4] * n[0] + m[5] * n[2] + n[4],
            m[4] * n[1] + m[5] * n[3] + n[5],
        ])
    }
    #[inline]
    pub(crate) fn apply(&self, p: [f64; 2]) -> [f64; 2] {
        let m = &self.0;
        [
            p[0] * m[0] + p[1] * m[2] + m[4],
            p[0] * m[1] + p[1] * m[3] + m[5],
        ]
    }
    pub(crate) fn det(&self) -> f64 {
        self.0[0] * self.0[3] - self.0[1] * self.0[2]
    }
    pub(crate) fn invert(&self) -> Option<Self> {
        let m = &self.0;
        let d = self.det();
        if d == 0.0 || !d.is_finite() {
            return None;
        }
        let r = Self([
            m[3] / d,
            -m[1] / d,
            -m[2] / d,
            m[0] / d,
            (m[2] * m[5] - m[3] * m[4]) / d,
            (m[1] * m[4] - m[0] * m[5]) / d,
        ]);
        r.0.iter().all(|x| x.is_finite()).then_some(r)
    }
    /// The factor areas grow by, as a length: the mean scale.
    pub(crate) fn mean_scale(&self) -> f64 {
        self.det().abs().sqrt()
    }
    /// The largest and smallest factors a length can grow by.
    pub(crate) fn scales(&self) -> (f64, f64) {
        let m = &self.0;
        let p = m[0] * m[0] + m[1] * m[1] + m[2] * m[2] + m[3] * m[3];
        let d = self.det().abs();
        let q = (p * p - 4.0 * d * d).max(0.0).sqrt();
        let max = f64::midpoint(p, q).sqrt();
        (max, if max > 0.0 { d / max } else { 0.0 })
    }
    /// Whether no length comes out as long as `t` times itself.
    pub(crate) fn shrinks_below(&self, t: f64) -> bool {
        let m = &self.0;
        m[0] * m[0] + m[1] * m[1] + m[2] * m[2] + m[3] * m[3] < t * t || self.scales().0 < t
    }
    pub(crate) fn is_finite(&self) -> bool {
        self.0.iter().all(|x| x.is_finite())
    }
    /// Axes stay parallel to the axes, possibly swapped.
    pub(crate) fn is_rectilinear(&self) -> bool {
        let m = &self.0;
        (m[1] == 0.0 && m[2] == 0.0) || (m[0] == 0.0 && m[3] == 0.0)
    }
    /// The bounding box of a transformed rectangle: x0, y0, x1, y1.
    pub(crate) fn bounds(&self, r: [f64; 4]) -> [f64; 4] {
        let mut b = EMPTY;
        for p in [[r[0], r[1]], [r[2], r[1]], [r[2], r[3]], [r[0], r[3]]] {
            grow(&mut b, self.apply(p));
        }
        b
    }
}

/// The way back from pixels to a page's own space. Shadings made by a
/// function can magnify the smallest error of a coordinate, so it takes as
/// few steps as there can be.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Back {
    /// The page's box and how it is turned.
    pub(crate) page: [f64; 4],
    pub(crate) rotate: u16,
    /// The size of the result in pixels.
    pub(crate) size: [f64; 2],
    /// How far the page was moved, in pixels.
    pub(crate) shift: [f64; 2],
    /// From the page's space on, forwards.
    pub(crate) then: Matrix,
}

impl Back {
    pub(crate) fn page(&self, p: [f64; 2]) -> [f64; 2] {
        let b = self.page;
        let (w, h) = (b[2] - b[0], b[3] - b[1]);
        let part = |k: usize, of: f64| (p[k] - self.shift[k]) * of / self.size[k];
        match self.rotate {
            90 => [b[0] + part(1, w), b[1] + part(0, h)],
            180 => [b[2] - part(0, w), b[1] + part(1, h)],
            270 => [b[2] - part(1, w), b[3] - part(0, h)],
            _ => [b[0] + part(0, w), b[3] - part(1, h)],
        }
    }
}

/// A box that contains nothing yet.
pub(crate) const EMPTY: [f64; 4] = [
    f64::INFINITY,
    f64::INFINITY,
    f64::NEG_INFINITY,
    f64::NEG_INFINITY,
];
#[inline]
pub(crate) fn grow(b: &mut [f64; 4], p: [f64; 2]) {
    b[0] = b[0].min(p[0]);
    b[1] = b[1].min(p[1]);
    b[2] = b[2].max(p[0]);
    b[3] = b[3].max(p[1]);
}
pub(crate) fn intersect(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ]
}
pub(crate) fn is_empty(b: [f64; 4]) -> bool {
    !(b[0] < b[2] && b[1] < b[3])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verb {
    /// One point.
    Move,
    /// One point.
    Line,
    /// Three points: two controls and the end.
    Curve,
    /// No points.
    Close,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Path {
    pub(crate) verbs: Vec<Verb>,
    pub(crate) pts: Vec<[f64; 2]>,
}

/// A shape far too small to see, as a point: its area and its middle.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Dot {
    pub(crate) area: f64,
    pub(crate) at: [f64; 2],
}

impl Path {
    pub(crate) fn dot(&self) -> Dot {
        let mut p = self.pts.iter().copied();
        let mut next = || p.next().unwrap_or_default();
        let (mut twice, mut start, mut cur) = (0.0, [0.0; 2], [0.0; 2]);
        let mut line = |a: [f64; 2], b: [f64; 2]| twice += a[0] * b[1] - a[1] * b[0];
        for v in &self.verbs {
            match v {
                Verb::Move => {
                    line(cur, start);
                    start = next();
                    cur = start;
                }
                Verb::Line => {
                    let q = next();
                    line(cur, q);
                    cur = q;
                }
                Verb::Curve => {
                    let q = [next(), next(), next()];
                    let mut prev = cur;
                    for i in 1..=8 {
                        let t = f64::from(i) / 8.0;
                        let at = curve_at(cur, q[0], q[1], q[2], t);
                        line(prev, at);
                        prev = at;
                    }
                    cur = q[2];
                }
                Verb::Close => {
                    line(cur, start);
                    cur = start;
                }
            }
        }
        line(cur, start);
        let b = self.bounds();
        Dot {
            area: twice.abs() / 2.0,
            at: [(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0],
        }
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.verbs.is_empty()
    }
    pub(crate) fn clear(&mut self) {
        self.verbs.clear();
        self.pts.clear();
    }
    #[inline]
    pub(crate) fn move_to(&mut self, x: f64, y: f64) {
        self.verbs.push(Verb::Move);
        self.pts.push([x, y]);
    }
    #[inline]
    pub(crate) fn line_to(&mut self, x: f64, y: f64) {
        self.verbs.push(Verb::Line);
        self.pts.push([x, y]);
    }
    #[inline]
    pub(crate) fn curve_to(&mut self, a: [f64; 2], b: [f64; 2], c: [f64; 2]) {
        self.verbs.push(Verb::Curve);
        self.pts.extend_from_slice(&[a, b, c]);
    }
    #[inline]
    pub(crate) fn close(&mut self) {
        self.verbs.push(Verb::Close);
    }
    pub(crate) fn rect(&mut self, x: f64, y: f64, w: f64, h: f64) {
        self.move_to(x, y);
        self.line_to(x + w, y);
        self.line_to(x + w, y + h);
        self.line_to(x, y + h);
        self.close();
    }
    pub(crate) fn transform(&mut self, m: &Matrix) {
        for p in &mut self.pts {
            *p = m.apply(*p);
        }
    }
    pub(crate) fn append(&mut self, o: &Self, m: &Matrix) {
        self.verbs.extend_from_slice(&o.verbs);
        self.pts.extend(o.pts.iter().map(|p| m.apply(*p)));
    }
    /// The box around all points, controls included.
    pub(crate) fn bounds(&self) -> [f64; 4] {
        let mut b = EMPTY;
        for p in &self.pts {
            grow(&mut b, *p);
        }
        b
    }
}
