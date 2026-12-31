//! From paths to device-space line segments: flattening, strokes, dashes.
use crate::list::{BAND_ROWS, Geom};
use crate::path::{Matrix, Verb};
use crate::raster::border;
use std::sync::OnceLock;
use std::sync::atomic::AtomicUsize;

/// Largest distance in pixels between a curve and its segments.
pub(crate) const FLATNESS: f64 = 0.08;
/// Segments one curve is cut into.
const CURVE_SEGMENTS_MAX: f64 = 1024.0;
/// Dashes drawn one by one along one path; more are drawn by their mean ink.
const DASHES_MAX: f64 = 2_000_000.0;
/// Dash patterns shorter than this, in pixels, are drawn by their mean ink.
const FINE_DASH_MAX: f64 = 0.25;
/// Segments made from one path.
const SEGMENTS_MAX: usize = 40_000_000;

/// A segment in pixels. It goes down when `y0 < y1` and up otherwise.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Edge {
    pub(crate) x0: f32,
    pub(crate) y0: f32,
    pub(crate) x1: f32,
    pub(crate) y1: f32,
}

/// The share of a pixel a small part of a shape covers; a hole takes it away.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Speck {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) share: f32,
}

/// Side of the largest part of a shape turned into specks.
const SPECK_SIDE: f32 = 2.0;

/// The edges of one shape, ready for every band it reaches.
#[derive(Debug, Default)]
pub(crate) struct Kept {
    edges: Vec<Edge>,
    // Where those of each band end, from the band `first` on: an edge is
    // repeated for all it reaches. Empty for few edges.
    ends: Vec<u32>,
    specks: Vec<Speck>,
    speck_ends: Vec<u32>,
    first: i32,
    /// The pieces a stroke was made of.
    pub(crate) pieces: u32,
}

/// Paths with no more operators than this are traced again for each band:
/// that costs less than keeping their edges for the other bands.
pub(crate) const SHARED_VERBS_MIN: usize = 8;

/// In longer paths tall edges are not repeated for each band: there would be
/// too many of them to keep.
const REPEATED_VERBS_MAX: usize = 1 << 20;

/// Shapes with fewer edges than this are not sorted into bands.
const SORTED_EDGES_MIN: usize = 128;

impl Kept {
    /// `rows` are those the shape can show in, and `verbs` is how long the
    /// whole path is.
    pub(crate) fn new(edges: Vec<Edge>, specks: Vec<Speck>, rows: [i32; 2], verbs: usize) -> Self {
        if edges.len() + specks.len() < SORTED_EDGES_MIN || rows[0] >= rows[1] {
            return Self {
                edges,
                specks,
                ..Self::default()
            };
        }
        let first = rows[0].div_euclid(BAND_ROWS);
        let last = (rows[1] - 1).div_euclid(BAND_ROWS);
        let n = (last - first + 1) as usize;
        let k = 1.0 / BAND_ROWS as f32;
        let bands = |e: &Edge| {
            let at = |y: f32| ((y * k).floor() - first as f32).max(0.0) as usize;
            let (a, b) = (at(e.y0.min(e.y1)), at(e.y0.max(e.y1)));
            a..(b + 1).min(n)
        };
        let mut ends = vec![0u32; n + 1];
        for e in &edges {
            for b in bands(e) {
                ends[b + 1] += 1;
            }
        }
        for i in 0..n {
            ends[i + 1] += ends[i];
        }
        if verbs > REPEATED_VERBS_MAX && ends[n] as usize > edges.len() * 2 {
            // Every band looks through all of them instead.
            return Self {
                edges,
                specks,
                ..Self::default()
            };
        }
        let mut sorted = vec![
            Edge {
                x0: 0.0,
                y0: 0.0,
                x1: 0.0,
                y1: 0.0
            };
            ends[n] as usize
        ];
        for e in &edges {
            for b in bands(e) {
                sorted[ends[b] as usize] = *e;
                ends[b] += 1;
            }
        }
        ends.truncate(n);
        let band = |s: &Speck| {
            let b = s.y.div_euclid(BAND_ROWS) - first;
            (0..n as i32).contains(&b).then_some(b as usize)
        };
        let mut speck_ends = vec![0u32; n + 1];
        for b in specks.iter().filter_map(band) {
            speck_ends[b + 1] += 1;
        }
        for i in 0..n {
            speck_ends[i + 1] += speck_ends[i];
        }
        let mut sorted_specks = vec![Speck::default(); speck_ends[n] as usize];
        for s in &specks {
            if let Some(b) = band(s) {
                sorted_specks[speck_ends[b] as usize] = *s;
                speck_ends[b] += 1;
            }
        }
        speck_ends.truncate(n);
        Self {
            edges: sorted,
            ends,
            specks: sorted_specks,
            speck_ends,
            first,
            pieces: 0,
        }
    }

    /// Those that matter for some rows; there may be others among them.
    pub(crate) fn of(&self, rows: [i32; 2]) -> (&[Edge], &[Speck]) {
        if self.ends.is_empty() {
            return (&self.edges, &self.specks);
        }
        let band = rows[0].div_euclid(BAND_ROWS);
        debug_assert_eq!((rows[1] - 1).div_euclid(BAND_ROWS), band);
        let Ok(i) = usize::try_from(band - self.first) else {
            return (&[], &[]);
        };
        let range = |ends: &[u32]| {
            let end = ends.get(i).copied().unwrap_or(0) as usize;
            let start = if i == 0 {
                0
            } else {
                ends.get(i - 1).copied().unwrap_or(0) as usize
            };
            start.min(end)..end
        };
        (
            &self.edges[range(&self.ends)],
            &self.specks[range(&self.speck_ends)],
        )
    }
}

/// A shape traced by several threads, each a part of it.
#[derive(Debug)]
pub(crate) struct Traced {
    pub(crate) parts: Vec<(Geom, OnceLock<Kept>)>,
    /// The next part nobody has begun.
    pub(crate) next: AtomicUsize,
}

/// Path operators in one part.
const PART_VERBS: usize = 1 << 14;

impl Traced {
    pub(crate) fn new(g: &Geom, verbs: &[Verb]) -> Self {
        let mut parts = Vec::new();
        let mut from = (0u32, 0u32);
        let mut pts = 0u32;
        let part = |a: (u32, u32), b: (u32, u32)| {
            let geom = Geom {
                verbs: [g.verbs[0] + a.0, g.verbs[0] + b.0],
                pts: [g.pts[0] + a.1, g.pts[0] + b.1],
                matrix: g.matrix,
            };
            (geom, OnceLock::new())
        };
        if verbs.len() > PART_VERBS * 2 {
            for (i, v) in (0u32..).zip(verbs) {
                if *v == Verb::Move && (i - from.0) as usize >= PART_VERBS {
                    parts.push(part(from, (i, pts)));
                    from = (i, pts);
                }
                pts += match v {
                    Verb::Move | Verb::Line => 1,
                    Verb::Curve => 3,
                    Verb::Close => 0,
                };
            }
        }
        parts.push(part(from, (g.verbs[1] - g.verbs[0], g.pts[1] - g.pts[0])));
        Self {
            parts,
            next: AtomicUsize::new(0),
        }
    }
}

/// Collects edges, cut to the part of the page that can show.
pub(crate) struct Sink {
    pub(crate) edges: Vec<Edge>,
    /// Coverage of parts of a shape that are hardly larger than a pixel,
    /// worked out at once instead of through their edges.
    pub(crate) specks: Vec<Speck>,
    // Whether to look for them; and the last one's box and direction.
    pub(crate) small: bool,
    last: ([f32; 4], f32),
    /// How far a curve may be from the lines it becomes.
    pub(crate) flatness: f64,
    // The visible box, with a margin.
    clip: [f64; 4],
    /// Working memory of strokes.
    pub(crate) lines: Lines,
    /// The pieces of the strokes so far. They lie on top of each other: only
    /// one alone covers nothing twice.
    pub(crate) pieces: u32,
}

/// Points of the lines and joins of a stroke, and whether a line goes on
/// smoothly there.
#[derive(Default)]
pub(crate) struct Lines {
    poly: Vec<[f64; 2]>,
    line: Vec<[f64; 2]>,
    smooth: Vec<bool>,
}

impl Lines {
    /// Lets go of room for more than `most` points.
    pub(crate) fn rest(&mut self, most: usize) {
        for v in [&mut self.poly, &mut self.line] {
            v.clear();
            v.shrink_to(most);
        }
        self.smooth.clear();
        self.smooth.shrink_to(most);
    }
}

impl Sink {
    pub(crate) fn new(clip: [f64; 4]) -> Self {
        Self {
            edges: Vec::new(),
            specks: Vec::new(),
            small: false,
            last: ([0.0; 4], 0.0),
            flatness: FLATNESS,
            clip,
            lines: Lines::default(),
            pieces: 0,
        }
    }

    /// Turns to another shape, which is seen in this box.
    pub(crate) fn start(&mut self, clip: [f64; 4]) {
        self.clip = clip;
        self.last = ([0.0; 4], 0.0);
    }

    #[inline]
    pub(crate) fn line(&mut self, a: [f64; 2], b: [f64; 2]) {
        let [x0, y0, x1, y1] = self.clip;
        if a[1] == b[1] || self.edges.len() >= SEGMENTS_MAX {
            return;
        }
        // The common case: all inside.
        let inside = |p: [f64; 2]| p[0] >= x0 && p[0] <= x1 && p[1] >= y0 && p[1] <= y1;
        if inside(a) && inside(b) {
            self.push(a, b);
            return;
        }
        self.clipped(a, b);
    }

    #[inline]
    fn push(&mut self, a: [f64; 2], b: [f64; 2]) {
        let e = Edge {
            x0: a[0] as f32,
            y0: a[1] as f32,
            x1: b[0] as f32,
            y1: b[1] as f32,
        };
        if e.y0 != e.y1 {
            self.edges.push(e);
        }
    }

    #[cold]
    fn clipped(&mut self, mut a: [f64; 2], mut b: [f64; 2]) {
        let [x0, y0, x1, y1] = self.clip;
        if !(a[0] + a[1] + b[0] + b[1]).is_finite() {
            return;
        }
        if (a[1] <= y0 && b[1] <= y0) || (a[1] >= y1 && b[1] >= y1) {
            return;
        }
        // Nothing to the right of the box matters: coverage grows rightwards.
        if a[0] >= x1 && b[0] >= x1 {
            return;
        }
        let at_y = |a: [f64; 2], b: [f64; 2], y: f64| {
            [a[0] + (b[0] - a[0]) * ((y - a[1]) / (b[1] - a[1])), y]
        };
        let (a0, b0) = (a, b);
        for (p, other) in [(&mut a, b0), (&mut b, a0)] {
            if p[1] < y0 {
                *p = at_y(*p, other, y0);
            } else if p[1] > y1 {
                *p = at_y(*p, other, y1);
            }
        }
        if a[1] == b[1] {
            return;
        }
        if a[0] <= x0 && b[0] <= x0 {
            self.push([x0, a[1]], [x0, b[1]]);
            return;
        }
        // Parts left of the box become vertical at its side; parts right of
        // it are dropped.
        let mut cuts = [0.0, 1.0, 1.0, 1.0];
        let mut n = 1;
        let dx = b[0] - a[0];
        if dx != 0.0 {
            let mut t = [(x0 - a[0]) / dx, (x1 - a[0]) / dx];
            if t[0] > t[1] {
                t.swap(0, 1);
            }
            for v in t {
                if v > 0.0 && v < 1.0 {
                    cuts[n] = v;
                    n += 1;
                }
            }
        }
        cuts[n] = 1.0;
        let at = |t: f64| {
            if t == 0.0 {
                a
            } else if t == 1.0 {
                b
            } else {
                [a[0] + dx * t, a[1] + (b[1] - a[1]) * t]
            }
        };
        for i in 0..n {
            let (p, q) = (at(cuts[i]), at(cuts[i + 1]));
            let mid = f64::midpoint(p[0], q[0]);
            if mid < x0 {
                self.push([x0, p[1]], [x0, q[1]]);
            } else if mid <= x1 {
                self.push([p[0].clamp(x0, x1), p[1]], [q[0].clamp(x0, x1), q[1]]);
            }
        }
    }

    pub(crate) fn polygon(&mut self, pts: &[[f64; 2]]) {
        for w in pts.windows(2) {
            self.line(w[0], w[1]);
        }
        if let (Some(&first), Some(&last)) = (pts.first(), pts.last()) {
            self.line(last, first);
        }
    }

    /// Adds a fill: every contour is closed.
    pub(crate) fn fill(&mut self, verbs: &[Verb], pts: &[[f64; 2]], m: &Matrix, even_odd: bool) {
        let mut start = [0.0; 2];
        let mut cur = [0.0; 2];
        let mut open = false;
        let mut mark = self.edges.len();
        let mut p = pts.iter();
        let mut next = || p.next().map_or([f64::NAN; 2], |q| m.apply(*q));
        for v in verbs {
            match v {
                Verb::Move => {
                    if open {
                        self.line(cur, start);
                    }
                    if self.small {
                        self.speck(mark, even_odd);
                        mark = self.edges.len();
                    }
                    start = next();
                    cur = start;
                    open = false;
                }
                Verb::Line => {
                    let q = next();
                    self.line(cur, q);
                    cur = q;
                    open = true;
                }
                Verb::Curve => {
                    let (b, c, d) = (next(), next(), next());
                    self.curve(cur, b, c, d);
                    cur = d;
                    open = true;
                }
                Verb::Close => {
                    self.line(cur, start);
                    cur = start;
                    open = false;
                }
            }
        }
        if open {
            self.line(cur, start);
        }
        if self.small {
            self.speck(mark, even_odd);
        }
    }

    // Turns the edges from `mark` on into specks if they are close together.
    fn speck(&mut self, mark: usize, even_odd: bool) {
        let edges = &self.edges[mark..];
        if edges.is_empty() || edges.len() > 64 {
            return;
        }
        let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for e in edges {
            b[0] = b[0].min(e.x0.min(e.x1));
            b[1] = b[1].min(e.y0.min(e.y1));
            b[2] = b[2].max(e.x0.max(e.x1));
            b[3] = b[3].max(e.y0.max(e.y1));
        }
        if !(b[2] - b[0] <= SPECK_SIDE && b[3] - b[1] <= SPECK_SIDE) {
            return;
        }
        const ROWS: usize = SPECK_SIDE as usize + 1;
        const PITCH: usize = ROWS + 2;
        let (ox, oy) = (b[0].floor(), b[1].floor());
        let mut acc = [[0.0f32; PITCH]; ROWS];
        let mut area = 0.0;
        for e in edges {
            let down = e.y0 < e.y1;
            let (xa, ya, xb, yb) = if down {
                (e.x0 - ox, e.y0 - oy, e.x1 - ox, e.y1 - oy)
            } else {
                (e.x1 - ox, e.y1 - oy, e.x0 - ox, e.y0 - oy)
            };
            let sign = if down { 1.0 } else { -1.0 };
            area -= (yb - ya) * (xa + xb) * sign;
            let slope = (xb - xa) / (yb - ya);
            let last = (yb.ceil() as usize).min(ROWS);
            for (y, row) in acc.iter_mut().enumerate().take(last).skip(ya as usize) {
                let top = ya.max(y as f32);
                let bottom = yb.min((y + 1) as f32);
                if bottom > top {
                    border(
                        row,
                        xa + (top - ya) * slope,
                        xa + (bottom - ya) * slope,
                        (bottom - top) * sign,
                    );
                }
            }
        }
        // A part within the last one is a hole in it, or changes nothing.
        let (l, turn) = self.last;
        let inside = b[0] >= l[0] && b[1] >= l[1] && b[2] <= l[2] && b[3] <= l[3];
        let mut k = if area < 0.0 { -1.0 } else { 1.0 };
        if inside {
            if even_odd || turn * area < 0.0 {
                k = -k;
            } else {
                k = 0.0;
            }
        } else {
            self.last = (b, area);
        }
        for (y, row) in acc.iter().enumerate() {
            let mut sum = 0.0;
            for (x, a) in row[..ROWS].iter().enumerate() {
                sum += a;
                if sum != 0.0 {
                    self.specks.push(Speck {
                        x: ox as i32 + x as i32,
                        y: oy as i32 + y as i32,
                        share: (sum * k).clamp(-1.0, 1.0),
                    });
                }
            }
        }
        self.edges.truncate(mark);
    }

    fn curve(&mut self, a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) {
        let [x0, y0, x1, y1] = self.clip;
        let ys = [a[1], b[1], c[1], d[1]];
        let xs = [a[0], b[0], c[0], d[0]];
        // Entirely on one side: only its ends count.
        if ys.iter().all(|&y| y <= y0)
            || ys.iter().all(|&y| y >= y1)
            || xs.iter().all(|&x| x >= x1)
            || xs.iter().all(|&x| x <= x0)
        {
            self.line(a, d);
            return;
        }
        let n = curve_steps(a, b, c, d, self.flatness);
        let mut prev = a;
        for i in 1..n {
            let q = curve_at(a, b, c, d, f64::from(i) / f64::from(n));
            self.line(prev, q);
            prev = q;
        }
        self.line(prev, d);
    }
}

pub(crate) fn curve_steps(
    a: [f64; 2],
    b: [f64; 2],
    c: [f64; 2],
    d: [f64; 2],
    flatness: f64,
) -> u32 {
    let dev = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| {
        let x = p[0] - 2.0 * q[0] + r[0];
        let y = p[1] - 2.0 * q[1] + r[1];
        x * x + y * y
    };
    let e = dev(a, b, c).max(dev(b, c, d)).sqrt();
    // The error of n equal steps is at most 6/8 of this over n squared.
    let n = (0.75 * e / flatness).sqrt().ceil();
    if n.is_finite() {
        n.clamp(1.0, CURVE_SEGMENTS_MAX) as u32
    } else {
        1
    }
}

#[inline]
pub(crate) fn curve_at(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2], t: f64) -> [f64; 2] {
    let u = 1.0 - t;
    let (w0, w1, w2, w3) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    [
        w0 * a[0] + w1 * b[0] + w2 * c[0] + w3 * d[0],
        w0 * a[1] + w1 * b[1] + w2 * c[1] + w3 * d[1],
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Cap {
    #[default]
    Butt,
    Round,
    Square,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Join {
    #[default]
    Miter,
    Round,
    Bevel,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StrokeStyle {
    pub(crate) width: f64,
    pub(crate) cap: Cap,
    pub(crate) join: Join,
    pub(crate) miter: f64,
    pub(crate) dash: Vec<f64>,
    pub(crate) phase: f64,
}

impl Default for StrokeStyle {
    fn default() -> Self {
        Self {
            width: 1.0,
            cap: Cap::Butt,
            join: Join::Miter,
            miter: 10.0,
            dash: Vec::new(),
            phase: 0.0,
        }
    }
}

impl StrokeStyle {
    /// Dashes too fine to be seen one by one: the share of ink they leave.
    /// `None` when they have to be drawn, or there are none.
    pub(crate) fn dash_ink(&self, m: &Matrix) -> Option<f64> {
        if self.dash.is_empty() {
            return None;
        }
        let sum: f64 = self.dash.iter().sum();
        let (big, small) = m.scales();
        // A pattern of odd length swaps ink and gap each time: half and half.
        let odd = !self.dash.len().is_multiple_of(2);
        let period = if odd { sum * 2.0 } else { sum };
        if period * big > FINE_DASH_MAX && period * small > 0.0 {
            return None;
        }
        let mut on: f64 = self.dash.iter().step_by(2).sum();
        if odd {
            on = sum;
        }
        // Caps reach into the gaps.
        if self.cap != Cap::Butt {
            let gaps = self.dash.iter().skip(1).step_by(2).copied();
            let grow: f64 = gaps.map(|g| g.min(self.width)).sum();
            on += if odd { 0.0 } else { grow };
        }
        Some((on / period).clamp(0.0, 1.0))
    }
}

/// Segments of a gently curved line painted as one.
const STRIP_SEGMENTS_MAX: usize = 64;
/// Points of a closed line painted as what lies between two outlines.
const RING_POINTS_MIN: usize = 6;
const RING_POINTS_MAX: usize = 512;
/// Pixels by which kinds of joins may differ and still look alike.
const JOIN_SLACK: f64 = 0.06;

struct Stroker<'a> {
    sink: &'a mut Sink,
    m: Matrix,
    half: f64,
    cap: Cap,
    join: Join,
    miter: f64,
    // Radians between the points of round joins.
    step: f64,
    // The cosine of a turn so slight that all kinds of joins look alike.
    slight: f64,
    poly: Vec<[f64; 2]>,
}

fn unit(a: [f64; 2], b: [f64; 2]) -> Option<([f64; 2], f64)> {
    let d = [b[0] - a[0], b[1] - a[1]];
    let l = (d[0] * d[0] + d[1] * d[1]).sqrt();
    (l > 0.0 && l.is_finite()).then(|| ([d[0] / l, d[1] / l], l))
}

impl Stroker<'_> {
    // Emits a convex piece given in user space.
    fn piece(&mut self) {
        for p in &mut self.poly {
            *p = self.m.apply(*p);
        }
        // All pieces turn the same way, so that their union is what is filled.
        // Differences, because far from the origin the products cancel badly.
        let mut area = 0.0;
        let n = self.poly.len();
        if n >= 3 {
            let o = self.poly[0];
            for i in 1..n - 1 {
                let (p, q) = (self.poly[i], self.poly[i + 1]);
                area += (p[0] - o[0]) * (q[1] - o[1]) - (q[0] - o[0]) * (p[1] - o[1]);
            }
        }
        if area < 0.0 {
            self.poly.reverse();
        }
        self.sink.pieces += 1;
        self.sink.polygon(&self.poly);
        self.poly.clear();
    }

    fn segment(&mut self, a: [f64; 2], b: [f64; 2], u: [f64; 2]) {
        let n = [-u[1] * self.half, u[0] * self.half];
        self.poly.extend_from_slice(&[
            [a[0] + n[0], a[1] + n[1]],
            [b[0] + n[0], b[1] + n[1]],
            [b[0] - n[0], b[1] - n[1]],
            [a[0] - n[0], a[1] - n[1]],
        ]);
        self.piece();
    }

    // An arc from direction `a0` over `sweep` radians, as a fan with `p`.
    fn fan(&mut self, p: [f64; 2], a0: f64, sweep: f64) {
        let n = (sweep.abs() / self.step).ceil().clamp(1.0, 720.0) as u32;
        for i in 0..=n {
            let (s, c) = (a0 + sweep * f64::from(i) / f64::from(n)).sin_cos();
            self.poly.push([p[0] + c * self.half, p[1] + s * self.half]);
        }
    }

    fn disc(&mut self, p: [f64; 2]) {
        self.fan(p, 0.0, std::f64::consts::TAU);
        self.poly.pop();
        self.piece();
    }

    // `u` points out of the line at its end.
    fn end(&mut self, p: [f64; 2], u: [f64; 2]) {
        let h = self.half;
        match self.cap {
            Cap::Butt => {}
            Cap::Round => {
                self.fan(
                    p,
                    u[1].atan2(u[0]) - std::f64::consts::FRAC_PI_2,
                    std::f64::consts::PI,
                );
                self.piece();
            }
            Cap::Square => {
                let q = [p[0] + u[0] * h, p[1] + u[1] * h];
                self.segment(p, q, u);
            }
        }
    }

    fn corner(&mut self, p: [f64; 2], u: [f64; 2], v: [f64; 2]) {
        let cross = u[0] * v[1] - u[1] * v[0];
        let dot = u[0] * v[0] + u[1] * v[1];
        if cross == 0.0 && dot > 0.0 {
            return;
        }
        let h = self.half;
        // The outer side.
        let s = if cross > 0.0 { -1.0 } else { 1.0 };
        let a = [p[0] - u[1] * h * s, p[1] + u[0] * h * s];
        let b = [p[0] - v[1] * h * s, p[1] + v[0] * h * s];
        match self.join {
            Join::Round => {
                let a0 = (u[0] * s).atan2(-u[1] * s);
                let sweep = cross.atan2(dot);
                // Straight back: around the end, not through the line.
                let sweep = if cross == 0.0 {
                    -std::f64::consts::PI
                } else {
                    sweep
                };
                self.poly.push(p);
                self.fan(p, a0, sweep);
                self.piece();
            }
            Join::Miter => {
                // 1 / sin(half the angle) against the limit.
                let sin2 = f64::midpoint(1.0, dot);
                if sin2 > 0.0 && 1.0 <= self.miter * self.miter * sin2 * 1.000_001 && cross != 0.0 {
                    let k = h * s / (1.0 + dot);
                    let tip = [p[0] - (u[1] + v[1]) * k, p[1] + (u[0] + v[0]) * k];
                    self.poly.extend_from_slice(&[p, a, tip, b]);
                } else {
                    self.poly.extend_from_slice(&[p, a, b]);
                }
                self.piece();
            }
            Join::Bevel => {
                self.poly.extend_from_slice(&[p, a, b]);
                self.piece();
            }
        }
    }

    // Strokes one polyline without repeated points. `smooth[i]` tells that
    // point i lies inside a curve.
    fn polyline(&mut self, pts: &[[f64; 2]], smooth: &[bool], closed: bool) {
        // A line that ends where it began and goes on from there looks the
        // same open or closed.
        let n = pts.len();
        let ends_meet = !closed && self.cap != Cap::Square && pts[0] == pts[n - 1];
        if closed && self.ring(pts, smooth) || ends_meet && self.ring(&pts[1..], &smooth[1..]) {
            return;
        }
        let segs = if closed { n } else { n - 1 };
        let mut prev: Option<[f64; 2]> = None;
        let mut first = [0.0; 2];
        let mut i = 0;
        while i < segs {
            let (a, b) = (pts[i], pts[(i + 1) % n]);
            let Some((u, _)) = unit(a, b) else {
                i += 1;
                continue;
            };
            if let Some(p) = prev {
                self.joint(a, p, u, smooth[i]);
            } else {
                first = u;
            }
            // Within a gentle curve, one strip instead of many pieces.
            let mut j = i + 1;
            let mut last = u;
            while j < segs && j - i < STRIP_SEGMENTS_MAX {
                let (c, d) = (pts[j], pts[(j + 1) % n]);
                let Some((v, len)) = unit(c, d) else {
                    break;
                };
                if !smooth[j] && last[0] * v[0] + last[1] * v[1] < self.slight {
                    break;
                }
                let turn = (last[0] * v[1] - last[1] * v[0]).abs();
                let back = last[0] * v[0] + last[1] * v[1] <= 0.7;
                let prev_len = unit(pts[j - 1], c).map_or(0.0, |x| x.1);
                if back || turn * self.half > len.min(prev_len) {
                    break;
                }
                last = v;
                j += 1;
            }
            if j > i + 1 {
                self.strip(pts, i, j);
                prev = Some(last);
                i = j;
            } else {
                self.segment(a, b, u);
                prev = Some(u);
                i += 1;
            }
        }
        let Some(last) = prev else {
            return;
        };
        if closed {
            self.joint(pts[0], last, first, smooth[0]);
        } else {
            self.end(pts[0], [-first[0], -first[1]]);
            self.end(pts[n - 1], last);
        }
    }

    fn joint(&mut self, p: [f64; 2], u: [f64; 2], v: [f64; 2], smooth: bool) {
        if smooth {
            let dot = u[0] * v[0] + u[1] * v[1];
            let j = self.join;
            // Inside a curve the turn is part of the line, not a corner.
            self.join = if dot > 0.9 { Join::Miter } else { Join::Round };
            let miter = std::mem::replace(&mut self.miter, 4.0);
            self.corner(p, u, v);
            self.join = j;
            self.miter = miter;
        } else {
            self.corner(p, u, v);
        }
    }

    // Strokes a closed line that turns gently all the way, like a circle: it
    // lies between two outlines. `false` when it does not.
    fn ring(&mut self, pts: &[[f64; 2]], smooth: &[bool]) -> bool {
        let n = pts.len();
        if !(RING_POINTS_MIN..=RING_POINTS_MAX).contains(&n) {
            return false;
        }
        let Some((mut u, mut before)) = unit(pts[n - 1], pts[0]) else {
            return false;
        };
        self.poly.clear();
        self.poly.resize(2 * n, [0.0; 2]);
        for (i, p) in pts.iter().enumerate() {
            let Some((v, len)) = unit(*p, pts[(i + 1) % n]) else {
                self.poly.clear();
                return false;
            };
            let dot = u[0] * v[0] + u[1] * v[1];
            let turn = (u[0] * v[1] - u[1] * v[0]).abs();
            if dot <= if smooth[i] { 0.7 } else { self.slight }
                || turn * self.half > len.min(before)
            {
                self.poly.clear();
                return false;
            }
            let k = self.half / (1.0 + dot);
            let d = [-(u[1] + v[1]) * k, (u[0] + v[0]) * k];
            // On one side forwards, on the other one backwards.
            self.poly[i] = self.m.apply([p[0] - d[0], p[1] - d[1]]);
            self.poly[2 * n - 1 - i] = self.m.apply([p[0] + d[0], p[1] + d[1]]);
            (u, before) = (v, len);
        }
        // What lies between turns the way the other pieces do.
        if self.m.det() < 0.0 {
            self.poly.reverse();
        }
        let (a, b) = self.poly.split_at(n);
        self.sink.pieces += 1;
        self.sink.polygon(a);
        self.sink.polygon(b);
        self.poly.clear();
        true
    }

    // One polygon along the points i..=j of a gently curved line.
    fn strip(&mut self, pts: &[[f64; 2]], i: usize, j: usize) {
        let n = pts.len();
        let h = self.half;
        let mut normals = Vec::with_capacity(j - i + 1);
        for k in i..=j {
            let p = pts[k % n];
            let u = if k > i {
                unit(pts[(k - 1) % n], p).map(|x| x.0)
            } else {
                None
            };
            let v = if k < j {
                unit(p, pts[(k + 1) % n]).map(|x| x.0)
            } else {
                None
            };
            let nrm = match (u, v) {
                (Some(u), Some(v)) => {
                    let k = h / (1.0 + u[0] * v[0] + u[1] * v[1]);
                    [-(u[1] + v[1]) * k, (u[0] + v[0]) * k]
                }
                (Some(u), None) | (None, Some(u)) => [-u[1] * h, u[0] * h],
                (None, None) => [0.0, 0.0],
            };
            normals.push(nrm);
        }
        for (k, nrm) in (i..=j).zip(&normals) {
            let p = pts[k % n];
            self.poly.push([p[0] + nrm[0], p[1] + nrm[1]]);
        }
        for (k, nrm) in normals.iter().enumerate().rev() {
            let p = pts[(i + k) % n];
            self.poly.push([p[0] - nrm[0], p[1] - nrm[1]]);
        }
        self.piece();
    }

    // A subpath that is a single point.
    fn point(&mut self, p: [f64; 2]) {
        match self.cap {
            Cap::Round => self.disc(p),
            Cap::Butt | Cap::Square => {}
        }
    }
}

/// Lines up to this many pixels wide are counted by their ink alone.
const THIN_MAX: f64 = 0.125;

impl Sink {
    // Shares the ink of a very thin line among the pixels it runs through.
    fn thin(&mut self, mut a: [f64; 2], mut b: [f64; 2], mut ink: f64) {
        let c = self.clip;
        let d = [b[0] - a[0], b[1] - a[1]];
        let (mut t0, mut t1) = (0.0f64, 1.0f64);
        for k in 0..2 {
            let (lo, hi) = (c[k] - a[k], c[k + 2] - a[k]);
            if d[k] == 0.0 {
                if lo > 0.0 || hi < 0.0 {
                    return;
                }
                continue;
            }
            let (x, y) = (lo / d[k], hi / d[k]);
            t0 = t0.max(x.min(y));
            t1 = t1.min(x.max(y));
        }
        if !(t0 < t1) {
            return;
        }
        if t0 > 0.0 || t1 < 1.0 {
            b = [a[0] + d[0] * t1, a[1] + d[1] * t1];
            a = [a[0] + d[0] * t0, a[1] + d[1] * t0];
            ink *= t1 - t0;
        }
        let d = [b[0] - a[0], b[1] - a[1]];
        let mut cell = a.map(|v| v.floor() as i32);
        // Where the line leaves the cell, along each axis.
        let mut next = [f64::INFINITY; 2];
        let mut step = [0.0; 2];
        for k in 0..2 {
            if d[k] != 0.0 {
                let edge = f64::from(cell[k]) + if d[k] > 0.0 { 1.0 } else { 0.0 };
                next[k] = (edge - a[k]) / d[k];
                step[k] = (1.0 / d[k]).abs();
            }
        }
        let mut t = 0.0;
        while t < 1.0 {
            let k = usize::from(next[1] < next[0]);
            let to = next[k].min(1.0);
            if to > t {
                self.specks.push(Speck {
                    x: cell[0],
                    y: cell[1],
                    share: ((to - t) * ink) as f32,
                });
            }
            t = to.max(t);
            next[k] += step[k];
            cell[k] += if d[k] > 0.0 { 1 } else { -1 };
        }
    }

    // Square and round ends are not counted.
    fn thin_path(&mut self, verbs: &[Verb], pts: &[[f64; 2]], m: &Matrix, width: f64) {
        let det = m.det().abs();
        let Some(back) = Matrix([m.0[0], m.0[1], m.0[2], m.0[3], 0.0, 0.0]).invert() else {
            return;
        };
        let mut p = pts.iter();
        let mut next = || p.next().map_or([f64::NAN; 2], |q| m.apply(*q));
        let (mut start, mut cur) = ([0.0; 2], [0.0; 2]);
        let line = |s: &mut Self, a: [f64; 2], b: [f64; 2]| {
            let u = back.apply([b[0] - a[0], b[1] - a[1]]);
            let ink = (u[0] * u[0] + u[1] * u[1]).sqrt() * width * det;
            if ink > 0.0 && ink.is_finite() && s.specks.len() < SEGMENTS_MAX {
                s.thin(a, b, ink);
            }
        };
        for v in verbs {
            match v {
                Verb::Move => {
                    start = next();
                    cur = start;
                }
                Verb::Line => {
                    let q = next();
                    line(self, cur, q);
                    cur = q;
                }
                Verb::Curve => {
                    let (b, c, d) = (next(), next(), next());
                    let n = curve_steps(cur, b, c, d, self.flatness);
                    let mut prev = cur;
                    for i in 1..=n {
                        let q = curve_at(cur, b, c, d, f64::from(i) / f64::from(n));
                        line(self, prev, q);
                        prev = q;
                    }
                    cur = d;
                }
                Verb::Close => {
                    line(self, cur, start);
                    cur = start;
                }
            }
        }
    }
}

/// Adds the outline of a stroke. The path is in user space.
pub(crate) fn stroke(
    sink: &mut Sink,
    verbs: &[Verb],
    pts: &[[f64; 2]],
    m: &Matrix,
    style: &StrokeStyle,
) {
    let scale = m.mean_scale();
    let (big, _) = m.scales();
    if !m.is_finite() || big <= 0.0 {
        return;
    }
    // Lines thinner than a pixel can show keep their true, faint area; a
    // width of zero means the thinnest line there is, one pixel.
    let mut half = style.width.abs() / 2.0;
    if half == 0.0 {
        half = 0.5 / if scale > 0.0 { scale } else { big };
    }
    let r = half * big;
    if !r.is_finite() {
        return;
    }
    let dash = style.dash_ink(m).is_none() && !style.dash.is_empty();
    // A line without length still paints its ends.
    let dot = || {
        let mut at = 0;
        verbs.windows(2).any(|v| {
            let here = at;
            at += match v[0] {
                Verb::Move | Verb::Line => 1,
                Verb::Curve => 3,
                Verb::Close => 0,
            };
            v[0] == Verb::Move
                && (v[1] == Verb::Close || v[1] == Verb::Line && pts.get(here) == pts.get(here + 1))
        })
    };
    let exact = sink.flatness < FLATNESS;
    // By its ink a line that lies on itself would count twice.
    let alone = !exact || verbs.len() <= 2;
    if sink.small && !dash && alone && r * 2.0 <= THIN_MAX && (style.cap == Cap::Butt || !dot()) {
        sink.thin_path(verbs, pts, m, half * 2.0);
        return;
    }
    // Ends and joins lie on top of lines and of each other.
    sink.small = false;
    let step = 2.0 * (1.0 - (FLATNESS / r.max(FLATNESS)).min(1.0)).acos();
    let Lines {
        poly,
        mut line,
        mut smooth,
    } = std::mem::take(&mut sink.lines);
    let mut s = Stroker {
        sink,
        m: *m,
        half,
        cap: style.cap,
        join: style.join,
        miter: style.miter,
        step: step.clamp(0.02, 0.8),
        slight: {
            // The tip of a miter is this much farther out than a round join.
            let far = 1.0 + JOIN_SLACK / r.max(JOIN_SLACK);
            (2.0 / (far * far) - 1.0).max(0.7)
        },
        poly,
    };
    let mut p = pts.iter().copied();
    let mut next = || p.next().unwrap_or([f64::NAN; 2]);
    let mut finish = |line: &mut Vec<[f64; 2]>, smooth: &mut Vec<bool>, closed: bool, had: bool| {
        if line.is_empty() {
            return;
        }
        if closed && line.len() > 1 && line[0] == line[line.len() - 1] {
            line.pop();
            smooth.pop();
        }
        if line.len() == 1 {
            // A lone `m` paints nothing; `m h` or `m l` to itself a point.
            if had {
                s.point(line[0]);
            }
        } else if dash {
            dashed(&mut s, line, smooth, closed, style);
        } else {
            s.polyline(line, smooth, closed);
        }
        line.clear();
        smooth.clear();
    };
    let mut had = false;
    let mut start = [0.0; 2];
    let push = |line: &mut Vec<[f64; 2]>, smooth: &mut Vec<bool>, q: [f64; 2], sm: bool| {
        if line.last() != Some(&q) && (q[0] + q[1]).is_finite() {
            line.push(q);
            smooth.push(sm);
        }
    };
    for v in verbs {
        match v {
            Verb::Move => {
                finish(&mut line, &mut smooth, false, had);
                start = next();
                push(&mut line, &mut smooth, start, false);
                had = false;
            }
            Verb::Line => {
                let q = next();
                if line.is_empty() {
                    push(&mut line, &mut smooth, start, false);
                }
                push(&mut line, &mut smooth, q, false);
                had = true;
            }
            Verb::Curve => {
                let (b, c, d) = (next(), next(), next());
                if line.is_empty() {
                    push(&mut line, &mut smooth, start, false);
                }
                let a = line.last().copied().unwrap_or(start);
                // Wide lines need finer steps than their centre does.
                let k = big;
                let sc = |p: [f64; 2]| [p[0] * k, p[1] * k];
                let mut fine = FLATNESS / (1.0 + r * 0.05).min(8.0);
                if exact {
                    // Lines that lie on each other still have to.
                    fine = fine.min(r.max(0.01));
                }
                let n = curve_steps(sc(a), sc(b), sc(c), sc(d), fine);
                for i in 1..n {
                    let q = curve_at(a, b, c, d, f64::from(i) / f64::from(n));
                    push(&mut line, &mut smooth, q, true);
                }
                push(&mut line, &mut smooth, d, false);
                had = true;
            }
            Verb::Close => {
                finish(&mut line, &mut smooth, true, true);
                had = false;
            }
        }
    }
    finish(&mut line, &mut smooth, false, had);
    let poly = std::mem::take(&mut s.poly);
    s.sink.lines = Lines { poly, line, smooth };
}

// The part of a segment within `reach` of the visible box, as distances.
fn visible(s: &Stroker<'_>, a: [f64; 2], b: [f64; 2], len: f64) -> Option<(f64, f64)> {
    let (p, q) = (s.m.apply(a), s.m.apply(b));
    let c = s.sink.clip;
    let reach = s.half * s.m.scales().0 * s.miter.clamp(1.5, 4.0) + 2.0;
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    for k in 0..2 {
        let d = q[k] - p[k];
        let (lo, hi) = (c[k] - reach - p[k], c[k + 2] + reach - p[k]);
        if d == 0.0 {
            if lo > 0.0 || hi < 0.0 {
                return None;
            }
            continue;
        }
        let (x, y) = (lo / d, hi / d);
        t0 = t0.max(x.min(y));
        t1 = t1.min(x.max(y));
    }
    (t0 < t1).then_some((t0 * len, t1 * len))
}

fn dashed(
    s: &mut Stroker<'_>,
    pts: &[[f64; 2]],
    smooth: &[bool],
    closed: bool,
    style: &StrokeStyle,
) {
    let sum: f64 = style.dash.iter().sum();
    if !(sum > 0.0) || !sum.is_finite() {
        s.polyline(pts, smooth, closed);
        return;
    }
    let count = style.dash.len();
    let period = if count.is_multiple_of(2) {
        sum
    } else {
        sum * 2.0
    };
    // Where in the pattern a distance falls: index, what is left, ink or gap.
    let at = |d: f64| -> (usize, f64) {
        let mut r = (d + style.phase).rem_euclid(period);
        if !r.is_finite() {
            r = 0.0;
        }
        let mut i = 0;
        loop {
            let l = style.dash[i % count];
            // A dash of no length starts right here.
            let dot = l == 0.0 && r == 0.0 && i.is_multiple_of(2);
            if r < l || dot || i >= 2 * count {
                return (i, (l - r).max(0.0));
            }
            r -= l;
            i += 1;
        }
    };
    let n = pts.len();
    let segs = if closed { n } else { n - 1 };
    let mut done = 0.0;
    let mut line: Vec<[f64; 2]> = Vec::new();
    let mut sm: Vec<bool> = Vec::new();
    let mut first: Option<(Vec<[f64; 2]>, Vec<bool>)> = None;
    let (mut i, mut left) = at(0.0);
    let mut total = 0.0;
    let starts_on = i.is_multiple_of(2);
    if starts_on {
        line.push(pts[0]);
        sm.push(false);
    }
    let mut last_u = [1.0, 0.0];
    let flush = |s: &mut Stroker<'_>, line: &mut Vec<[f64; 2]>, sm: &mut Vec<bool>, u: [f64; 2]| {
        if line.len() > 1 {
            s.polyline(line, sm, false);
        } else if line.len() == 1 && s.cap != Cap::Butt {
            // A dash of no length still has its caps, along the line.
            s.end(line[0], u);
            s.end(line[0], [-u[0], -u[1]]);
        }
        line.clear();
        sm.clear();
    };
    for k in 0..segs {
        let (a, b) = (pts[k], pts[(k + 1) % n]);
        let Some((u, len)) = unit(a, b) else {
            continue;
        };
        last_u = u;
        let mut pos = 0.0;
        let vis = visible(s, a, b, len);
        let point = |d: f64| [a[0] + u[0] * d, a[1] + u[1] * d];
        let (v0, v1) = vis.unwrap_or((len, len));
        // Jump over what cannot be seen, keeping the pattern's place.
        if v0 > pos + 2.0 * period {
            flush(s, &mut line, &mut sm, u);
            pos = v0 - period;
            (i, left) = at(done + pos);
            if i.is_multiple_of(2) {
                line.push(point(pos));
                sm.push(false);
            }
        }
        while pos + left < len {
            pos += left;
            if left == 0.0 && sum < len * 1e-15 {
                break;
            }
            total += 1.0;
            if total > DASHES_MAX {
                return;
            }
            if i.is_multiple_of(2) {
                let q = point(pos);
                if line.last() != Some(&q) {
                    line.push(q);
                    sm.push(false);
                }
                if first.is_none() && closed && starts_on && total == 1.0 {
                    first = Some((std::mem::take(&mut line), std::mem::take(&mut sm)));
                } else {
                    flush(s, &mut line, &mut sm, u);
                }
            } else {
                line.push(point(pos));
                sm.push(false);
            }
            i += 1;
            if i >= 2 * count {
                i = 0;
            }
            left = style.dash[i % count];
            if pos > v1 + 2.0 * period && len - pos > 4.0 * period {
                flush(s, &mut line, &mut sm, u);
                pos = len - period;
                (i, left) = at(done + pos);
                if i.is_multiple_of(2) {
                    line.push(point(pos));
                    sm.push(false);
                }
            }
        }
        left -= len - pos;
        done += len;
        if i.is_multiple_of(2) && line.last() != Some(&b) {
            line.push(b);
            sm.push(smooth[(k + 1) % n]);
        }
    }
    if let Some((mut pts1, sm1)) = first {
        if i.is_multiple_of(2) && !line.is_empty() {
            // The last dash runs on into the first.
            pts1.remove(0);
            line.append(&mut pts1);
            sm.extend_from_slice(&sm1[1..]);
        } else {
            s.polyline(&pts1, &sm1, false);
        }
    }
    flush(s, &mut line, &mut sm, last_u);
    // A dash of no length that falls on the very end.
    let next = style.dash[(i + 1) % count];
    if !closed && !i.is_multiple_of(2) && next == 0.0 && left <= period * 1e-6 {
        line.push(pts[n - 1]);
        flush(s, &mut line, &mut sm, last_u);
    }
}
