//! Flattening of curves into polylines with a bounded error.

use crate::geom::{Point, Rect, Transform};
use crate::path::{Path, Segment};
use core::ops::{Add as _, Sub as _};

/// Upper bound on the lines one curve is split into, so that enormous
/// curves cannot cause unbounded work.
pub(crate) const CURVE_SEGMENTS_MAX: u32 = 1024;
/// Smallest tolerance accepted, in output units.
pub(crate) const TOLERANCE_MIN: f32 = 1e-4;

/// Receives a flattened path, one subpath at a time.
pub(crate) trait LineSink {
    /// Starts a subpath at `p`.
    fn begin(&mut self, p: Point);
    /// Adds a line to `p`. `smooth` is true when `p` lies inside a curve,
    /// where no corner exists.
    fn line(&mut self, p: Point, smooth: bool);
    /// Ends the current subpath; `closed` for PDF `h`.
    fn end(&mut self, closed: bool);
    /// Whether curves should start and end with a very short line, so the
    /// first and last line directions are the curve's end tangents (joins
    /// and caps of a stroke depend on them).
    fn tangent_ends(&self) -> bool {
        false
    }
}

/// Parameter of the extra point near each curve end, as a fraction of one
/// uniform step: the chord to it deviates from the tangent by about this
/// fraction of the step's turning angle.
const END_STEP_FRACTION: f32 = 1.0 / 64.0;

/// The parameters of a curve's interior points: `n − 1` uniform steps, and
/// with `ends` one point very near each end.
fn params(n: u32, ends: bool) -> impl Iterator<Item = f32> {
    let step = 1.0 / n as f32;
    let near = step * END_STEP_FRACTION;
    let first = ends.then_some(near);
    let last = ends.then_some(1.0 - near);
    first
        .into_iter()
        .chain((1..n).map(move |i| i as f32 * step))
        .chain(last)
}

/// Lines needed to approximate a quadratic within `tolerance`. The chord
/// error of `n` uniform steps is at most |p0 − 2p1 + p2| / (4n²).
fn quad_segments(p0: Point, p1: Point, p2: Point, tolerance: f32) -> u32 {
    let dd = p0.sub(p1.scale(2.0)).add(p2).length();
    segments_for(f64::from(dd) / (4.0 * f64::from(tolerance)))
}

/// Lines needed to approximate a cubic within `tolerance`: the chord error
/// of `n` uniform steps is at most 3/4 · max|second difference| / n².
fn cubic_segments(p0: Point, p1: Point, p2: Point, p3: Point, tolerance: f32) -> u32 {
    let d1 = p0.sub(p1.scale(2.0)).add(p2).length();
    let d2 = p1.sub(p2.scale(2.0)).add(p3).length();
    segments_for(0.75 * f64::from(d1.max(d2)) / f64::from(tolerance))
}

fn segments_for(squared: f64) -> u32 {
    if squared.is_nan() || squared <= 1.0 {
        return 1;
    }
    let n = squared.sqrt().ceil();
    if n >= f64::from(CURVE_SEGMENTS_MAX) {
        CURVE_SEGMENTS_MAX
    } else {
        n as u32
    }
}

/// True when every point lies on one outer side of `cull` (above, below or
/// to the right), or entirely to its left. Such a curve can be replaced by
/// its chord: the curve's crossings of any horizontal line sum to the
/// chord's, and it covers no visible pixel.
fn outside(points: &[Point], cull: Option<Rect>) -> bool {
    let Some(r) = cull else {
        return false;
    };
    points.iter().all(|p| p.y <= r.y0)
        || points.iter().all(|p| p.y >= r.y1)
        || points.iter().all(|p| p.x >= r.x1)
        || points.iter().all(|p| p.x <= r.x0)
}

/// Emits the quadratic's interior points and its end point.
fn emit_quad(sink: &mut impl LineSink, p0: Point, p1: Point, p2: Point, tolerance: f32) {
    let n = quad_segments(p0, p1, p2, tolerance);
    for t in params(n, sink.tangent_ends()) {
        let a = p0.lerp(p1, t);
        let b = p1.lerp(p2, t);
        sink.line(a.lerp(b, t), true);
    }
    sink.line(p2, false);
}

/// Emits the cubic's interior points and its end point.
fn emit_cubic(
    sink: &mut impl LineSink,
    p0: Point,
    p1: Point,
    p2: Point,
    p3: Point,
    tolerance: f32,
) {
    let n = cubic_segments(p0, p1, p2, p3, tolerance);
    // Power basis: B(t) = ((a·t + b)·t + c)·t + p0.
    let c = p1.sub(p0).scale(3.0);
    let b = p2.sub(p1.scale(2.0)).add(p0).scale(3.0);
    let a = p3.sub(p0).sub(p2.sub(p1).scale(3.0));
    for t in params(n, sink.tangent_ends()) {
        let x = ((a.x * t + b.x) * t + c.x) * t + p0.x;
        let y = ((a.y * t + b.y) * t + c.y) * t + p0.y;
        sink.line(Point::new(x, y), true);
    }
    sink.line(p3, false);
}

/// Flattens `path` mapped through `transform`. Curves become polylines
/// that stay within `tolerance` of the curve (in output units). With
/// `cull`, curves lying wholly outside it become their chords.
pub(crate) fn flatten(
    path: &Path,
    transform: Transform,
    tolerance: f32,
    cull: Option<Rect>,
    sink: &mut impl LineSink,
) {
    let tolerance = if tolerance.is_finite() {
        tolerance.max(TOLERANCE_MIN)
    } else {
        TOLERANCE_MIN
    };
    let identity = transform.is_identity();
    let map = |p: Point| if identity { p } else { transform.apply(p) };
    let mut open = false;
    let mut current = Point::default();
    for segment in path.segments() {
        match segment {
            Segment::MoveTo(p) => {
                if open {
                    sink.end(false);
                }
                current = map(p);
                sink.begin(current);
                open = true;
            }
            Segment::LineTo(p) => {
                current = map(p);
                sink.line(current, false);
            }
            Segment::QuadTo(p1, p2) => {
                let (q1, q2) = (map(p1), map(p2));
                if outside(&[current, q1, q2], cull) {
                    sink.line(q2, false);
                } else {
                    emit_quad(sink, current, q1, q2, tolerance);
                }
                current = q2;
            }
            Segment::CubicTo(p1, p2, p3) => {
                let (q1, q2, q3) = (map(p1), map(p2), map(p3));
                if outside(&[current, q1, q2, q3], cull) {
                    sink.line(q3, false);
                } else {
                    emit_cubic(sink, current, q1, q2, q3, tolerance);
                }
                current = q3;
            }
            Segment::Close => {
                if open {
                    sink.end(true);
                    open = false;
                }
            }
        }
    }
    if open {
        sink.end(false);
    }
}

/// A flattened path kept in memory: one polyline per subpath, with a flag
/// per vertex telling whether it lies inside a curve.
#[derive(Clone, Debug, Default)]
pub(crate) struct Polylines {
    /// See [`LineSink::tangent_ends`].
    pub(crate) tangent_ends: bool,
    pub(crate) points: Vec<Point>,
    pub(crate) smooth: Vec<bool>,
    /// `(start, end, closed)` index ranges into `points`.
    pub(crate) contours: Vec<(usize, usize, bool)>,
    start: usize,
}

impl Polylines {
    pub(crate) fn clear(&mut self) {
        self.points.clear();
        self.smooth.clear();
        self.contours.clear();
        self.start = 0;
    }
}

impl LineSink for Polylines {
    fn tangent_ends(&self) -> bool {
        self.tangent_ends
    }

    fn begin(&mut self, p: Point) {
        self.start = self.points.len();
        self.points.push(p);
        self.smooth.push(false);
    }

    fn line(&mut self, p: Point, smooth: bool) {
        self.points.push(p);
        self.smooth.push(smooth);
    }

    fn end(&mut self, closed: bool) {
        self.contours.push((self.start, self.points.len(), closed));
        self.start = self.points.len();
    }
}

/// Counts vertices before allocating flattened paths. Ignoring culling is
/// conservative. Tangent-preserving curves add two endpoint samples.
pub(crate) fn vertex_count(
    path: &Path,
    transform: Transform,
    tolerance: f32,
    tangents: bool,
) -> Result<u64, crate::Error> {
    let tolerance = tolerance.max(TOLERANCE_MIN);
    let extra = if tangents { 2 } else { 0 };
    let mut current = Point::default();
    let mut total = 0_u64;
    for segment in path.segments() {
        let (end, count) = match segment {
            Segment::MoveTo(p) | Segment::LineTo(p) => (transform.apply(p), 1),
            Segment::QuadTo(a, b) => {
                let end = transform.apply(b);
                let steps = quad_segments(current, transform.apply(a), end, tolerance);
                (end, steps + extra)
            }
            Segment::CubicTo(a, b, c) => {
                let end = transform.apply(c);
                let steps = cubic_segments(
                    current,
                    transform.apply(a),
                    transform.apply(b),
                    end,
                    tolerance,
                );
                (end, steps + extra)
            }
            Segment::Close => (current, 1),
        };
        total = total
            .checked_add(u64::from(count))
            .ok_or(crate::Error::WorkLimit)?;
        current = end;
    }
    Ok(total)
}

/// The incremental cost of adding k vertices to n already reserved is
/// k*(2*n+k). Splitting a path into many dashes cannot reset this cost.
pub(crate) struct Expansion<'a> {
    remaining: &'a mut u64,
    vertices: u64,
    per_vertex: u64,
}

impl<'a> Expansion<'a> {
    pub(crate) fn new(remaining: &'a mut u64, rows: u32) -> Self {
        Self {
            remaining,
            vertices: 0,
            per_vertex: u64::from(rows) + 64,
        }
    }

    pub(crate) fn reserve(&mut self, count: u64) -> Result<(), crate::Error> {
        const VERTICES_MAX: u64 = 1 << 20;
        let next = self
            .vertices
            .checked_add(count)
            .filter(|&n| n <= VERTICES_MAX)
            .ok_or(crate::Error::WorkLimit)?;
        // Both vertex counts fit 21 bits and the row count fits 32.
        let cost = count * (self.vertices + next + self.per_vertex);
        *self.remaining = self
            .remaining
            .checked_sub(cost)
            .ok_or(crate::Error::WorkLimit)?;
        self.vertices = next;
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::float_cmp)]
mod tests {
    use super::*;
    use crate::path::PathBuilder;

    #[test]
    fn flattened_circle_stays_within_tolerance() {
        let mut b = PathBuilder::new();
        b.circle(0.0, 0.0, 100.0);
        let path = b.finish();
        let mut lines = Polylines::default();
        flatten(&path, Transform::IDENTITY, 0.1, None, &mut lines);
        assert_eq!(lines.contours.len(), 1);
        assert!(lines.contours[0].2);
        let pts = &lines.points;
        assert!(pts.len() > 40 && pts.len() < 400, "{}", pts.len());
        for w in pts.windows(2) {
            let mid = w[0].lerp(w[1], 0.5);
            // Chord midpoints are inside the circle by at most ~tolerance
            // (plus the cubic's own approximation error of ~0.03%).
            assert!((100.0 - mid.length()) < 0.1 + 0.03, "{}", mid.length());
        }
    }

    #[test]
    fn huge_curves_are_bounded() {
        let mut b = PathBuilder::new();
        b.move_to(0.0, 0.0)
            .cubic_to(1e30, 0.0, 0.0, 1e30, -1e30, 5.0);
        let mut lines = Polylines::default();
        flatten(&b.finish(), Transform::IDENTITY, 0.25, None, &mut lines);
        assert!(lines.points.len() <= CURVE_SEGMENTS_MAX as usize + 1);
        let mut b = PathBuilder::new();
        b.move_to(0.0, 0.0).quad_to(f32::NAN, 1.0, 2.0, 2.0);
        lines.clear();
        flatten(&b.finish(), Transform::IDENTITY, f32::NAN, None, &mut lines);
        assert_eq!(lines.points.len(), 2);
    }

    #[test]
    fn culled_curves_become_chords() {
        let mut b = PathBuilder::new();
        b.move_to(-50.0, 0.0)
            .cubic_to(-80.0, 30.0, -90.0, 60.0, -40.0, 90.0);
        let mut lines = Polylines::default();
        let cull = Rect::from_ltrb(0.0, 0.0, 100.0, 100.0);
        flatten(
            &b.finish(),
            Transform::IDENTITY,
            0.1,
            Some(cull),
            &mut lines,
        );
        assert_eq!(lines.points.len(), 2);
    }
}
