//! Stroking: turns a path into the outline of its stroke (ISO 32000-2
//! §8.5.3.2 and §8.4.3.3 to §8.4.3.6).
//!
//! The path is flattened in user space and offset by half the line width
//! there, then the outline is mapped to device space, so non-uniform and
//! skewed transforms give the elliptical pen PDF requires.
//!
//! Each polyline becomes one closed outline: the left offset forward, the
//! end cap, the right offset backward and the start cap (or two loops for
//! a closed subpath). Joins are built on the outer side of each turn; on
//! the inner side the outline passes through the vertex itself. With that
//! construction the outline's winding number at any point equals the
//! number of segment rectangles, join wedges and caps covering it, so a
//! non-zero fill gives exactly their union, however wide the line or
//! tight the curve, and the outer boundary stays a single edge chain (no
//! overlapping anti-aliased fringes).

use crate::Error;
use crate::flatten::{Expansion, LineSink, Polylines, flatten, vertex_count};
use crate::geom::{Point, Transform};
use crate::path::Path;
use core::ops::{Add as _, Sub as _};

/// Shape at the open ends of a stroke (PDF `J`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineCap {
    /// Squared off at the end point.
    #[default]
    Butt,
    /// A half disc around the end point.
    Round,
    /// Squared off half a line width beyond the end point.
    Square,
}

/// Shape at the corners of a stroke (PDF `j`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineJoin {
    /// Outer edges extended to meet, unless the miter limit is exceeded.
    #[default]
    Miter,
    /// A circular arc around the corner.
    Round,
    /// The outer corners joined by a straight line.
    Bevel,
}

/// A dash pattern (PDF `d`): alternating on and off lengths in user
/// space, and the distance into the pattern at which each subpath starts.
#[derive(Clone, Debug, PartialEq)]
pub struct StrokeDash {
    array: Vec<f32>,
    phase: f32,
}

impl StrokeDash {
    /// A dash pattern; an odd-length array repeats (so `[3]` is 3 on,
    /// 3 off). Returns `None` (draw solid) when the array is empty, has a
    /// negative or non-finite entry, or sums to zero, as PDF requires.
    #[must_use]
    pub fn new(array: &[f32], phase: f32) -> Option<Self> {
        if array.is_empty() || array.iter().any(|v| !v.is_finite() || *v < 0.0) {
            return None;
        }
        let mut array = array.to_vec();
        if array.len() % 2 == 1 {
            array.extend_from_within(..);
        }
        let total: f32 = array.iter().sum();
        if !(total > 0.0 && total.is_finite()) {
            return None;
        }
        let phase = if phase.is_finite() {
            phase.rem_euclid(total)
        } else {
            0.0
        };
        Some(Self { array, phase })
    }
}

/// Stroke parameters, in user space.
#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    /// Line width (PDF `w`); 0 draws the thinnest visible line (one device
    /// pixel wide).
    pub width: f32,
    /// End caps.
    pub cap: LineCap,
    /// Corner joins.
    pub join: LineJoin,
    /// Miter limit (PDF `M`): the largest ratio of miter length to line
    /// width before a miter join becomes a bevel.
    pub miter_limit: f32,
    /// Optional dash pattern.
    pub dash: Option<StrokeDash>,
}

impl Default for Stroke {
    fn default() -> Self {
        Self {
            width: 1.0,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter_limit: 10.0,
            dash: None,
        }
    }
}

/// Upper bound on the lines of one arc (round join, cap or dot).
const ARC_STEPS_MAX: u32 = 1024;
/// Width of the line drawn for PDF line width 0, in device pixels.
const HAIRLINE_WIDTH_PX: f32 = 1.0;

/// Maps points through a transform on their way to another sink.
struct MapSink<'a, S> {
    inner: &'a mut S,
    transform: Transform,
}

impl<S: LineSink> LineSink for MapSink<'_, S> {
    fn begin(&mut self, p: Point) {
        self.inner.begin(self.transform.apply(p));
    }
    fn line(&mut self, p: Point, smooth: bool) {
        self.inner.line(self.transform.apply(p), smooth);
    }
    fn end(&mut self, closed: bool) {
        self.inner.end(closed);
    }
}

/// Settings shared by every contour of one stroke.
#[derive(Clone, Copy, Debug)]
struct Pen {
    half_width: f32,
    cap: LineCap,
    join: LineJoin,
    miter_limit: f32,
    /// Flattening tolerance in the pen's space.
    tolerance: f32,
    /// Largest arc step (radians) that keeps an arc within `tolerance`.
    arc_step: f32,
    /// Cosine of `arc_step`: turns flatter than this need no arc points.
    arc_step_cos: f32,
}

impl Pen {
    fn new(half_width: f32, stroke: &Stroke, tolerance: f32) -> Self {
        let tolerance = tolerance.max(1e-9);
        let ratio = (1.0 - tolerance / half_width).clamp(-1.0, 1.0);
        let arc_step = 2.0 * ratio.acos();
        Self {
            half_width,
            cap: stroke.cap,
            join: stroke.join,
            miter_limit: if stroke.miter_limit.is_finite() {
                stroke.miter_limit.max(1.0)
            } else {
                10.0
            },
            tolerance,
            arc_step,
            arc_step_cos: if arc_step > 1e-6 { arc_step.cos() } else { 1.0 },
        }
    }
}

/// Reusable buffers for stroking.
#[derive(Debug, Default)]
pub(crate) struct Stroker {
    lines: Polylines,
    dashed: Polylines,
    pts: Vec<Point>,
    smooth: Vec<bool>,
    dirs: Vec<Point>,
    lens: Vec<f32>,
    head: Vec<(Point, bool)>,
    rev_pts: Vec<Point>,
    rev_smooth: Vec<bool>,
}

impl Stroker {
    /// Emits the outline of `path` stroked with `stroke` under `transform`
    /// into `sink`, in device space. `tolerance` is in device pixels.
    pub(crate) fn stroke(
        &mut self,
        path: &Path,
        stroke: &Stroke,
        transform: Transform,
        tolerance: f32,
        sink: &mut impl LineSink,
        work: &mut Expansion<'_>,
    ) -> Result<(), Error> {
        if !transform.is_finite() || !stroke.width.is_finite() {
            return Ok(());
        }
        let width = stroke.width.abs();
        let (scale_max, _) = transform.scale_factors();
        if !(scale_max > 0.0 && scale_max.is_finite()) {
            return Ok(());
        }
        let hairline = width == 0.0;
        let (pen_space, to_device, half_width, tol) = if hairline {
            (
                transform,
                Transform::IDENTITY,
                HAIRLINE_WIDTH_PX / 2.0,
                tolerance,
            )
        } else {
            (
                Transform::IDENTITY,
                transform,
                width / 2.0,
                tolerance / scale_max,
            )
        };
        let pen = Pen::new(half_width, stroke, tol);
        let vertices = vertex_count(path, pen_space, pen.tolerance, true)?;
        work.reserve(vertices)?;
        let mut lines = core::mem::take(&mut self.lines);
        lines.clear();
        lines.tangent_ends = true;
        flatten(path, pen_space, pen.tolerance, None, &mut lines);
        let mut dashed = core::mem::take(&mut self.dashed);
        dashed.clear();
        debug_assert!(lines.points.len() as u64 <= vertices);
        let source = match &stroke.dash {
            Some(dash) => {
                work.reserve(dash.array.len() as u64)?;
                let dash = if hairline {
                    scale_dash(dash, scale_max).ok_or(Error::WorkLimit)?
                } else {
                    dash.clone()
                };
                apply_dash(
                    &lines,
                    &dash,
                    pen.tolerance * 1e-2,
                    &mut self.head,
                    &mut dashed,
                    work,
                )?;
                &dashed
            }
            None => &lines,
        };
        let mut out = MapSink {
            inner: sink,
            transform: to_device,
        };
        for &(start, end, closed) in &source.contours {
            reserve_outline(work, &pen, &source.smooth[start..end], closed)?;
            self.contour(
                &source.points[start..end],
                &source.smooth[start..end],
                closed,
                &pen,
                &mut out,
            );
        }
        self.lines = lines;
        self.dashed = dashed;
        Ok(())
    }

    /// Strokes one polyline.
    fn contour(
        &mut self,
        points: &[Point],
        smooth: &[bool],
        closed: bool,
        pen: &Pen,
        out: &mut impl LineSink,
    ) {
        let eps = pen.tolerance * 1e-4;
        self.pts.clear();
        self.smooth.clear();
        for (&p, &s) in points.iter().zip(smooth) {
            match self.pts.last() {
                Some(&last) if (p.x - last.x).abs() <= eps && (p.y - last.y).abs() <= eps => {}
                _ => {
                    self.pts.push(p);
                    self.smooth.push(s);
                }
            }
        }
        if closed && self.pts.len() > 1 {
            let (first, last) = (self.pts[0], self.pts[self.pts.len() - 1]);
            if (first.x - last.x).abs() <= eps && (first.y - last.y).abs() <= eps {
                self.pts.pop();
                self.smooth.pop();
            }
        }
        match self.pts.len() {
            // A subpath with a drawing command but no length: a dot.
            1 if points.len() > 1 => dot(self.pts[0], pen, out),
            0 | 1 => {}
            _ => {
                let pts = core::mem::take(&mut self.pts);
                let smooth = core::mem::take(&mut self.smooth);
                self.outline(&pts, &smooth, closed, pen, out);
                self.pts = pts;
                self.smooth = smooth;
            }
        }
    }

    fn outline(
        &mut self,
        pts: &[Point],
        smooth: &[bool],
        closed: bool,
        pen: &Pen,
        out: &mut impl LineSink,
    ) {
        let n = pts.len();
        self.directions(pts, closed);
        let side = Side {
            pts,
            smooth,
            dirs: &self.dirs,
            lens: &self.lens,
            closed,
            pen,
        };
        let h = pen.half_width;
        if closed {
            out.begin(pts[0].add(normal(self.dirs[0], h)));
            side.chain(false, out);
            out.end(true);
        } else {
            out.begin(pts[0].add(normal(self.dirs[0], h)));
            side.chain(false, out);
            cap(pts[n - 1], self.dirs[n - 2], pen, out);
        }
        // The other side is the left side of the reversed polyline.
        let mut rev_pts = core::mem::take(&mut self.rev_pts);
        let mut rev_smooth = core::mem::take(&mut self.rev_smooth);
        rev_pts.clear();
        rev_pts.extend(pts.iter().rev());
        rev_smooth.clear();
        rev_smooth.extend(smooth.iter().rev());
        self.directions(&rev_pts, closed);
        let side = Side {
            pts: &rev_pts,
            smooth: &rev_smooth,
            dirs: &self.dirs,
            lens: &self.lens,
            closed,
            pen,
        };
        if closed {
            out.begin(rev_pts[0].add(normal(self.dirs[0], h)));
            side.chain(true, out);
            out.end(true);
        } else {
            out.line(rev_pts[0].add(normal(self.dirs[0], h)), false);
            side.chain(true, out);
            cap(rev_pts[n - 1], self.dirs[n - 2], pen, out);
            out.end(true);
        }
        self.rev_pts = rev_pts;
        self.rev_smooth = rev_smooth;
    }

    /// Unit directions and lengths of the segments (plus the closing one).
    fn directions(&mut self, pts: &[Point], closed: bool) {
        self.dirs.clear();
        self.lens.clear();
        let n = pts.len();
        let count = if closed { n } else { n - 1 };
        for i in 0..count {
            let d = pts[(i + 1) % n].sub(pts[i]);
            let len = d.length();
            self.dirs
                .push(d.normalized().unwrap_or(Point::new(1.0, 0.0)));
            self.lens.push(len);
        }
    }
}

/// The left offset of a polyline, with joins.
struct Side<'a> {
    pts: &'a [Point],
    smooth: &'a [bool],
    dirs: &'a [Point],
    lens: &'a [f32],
    closed: bool,
    pen: &'a Pen,
}

impl Side<'_> {
    /// Emits the chain from the start's offset (already the current point)
    /// to the end's offset; closed polylines also join at the start.
    fn chain(&self, reversed: bool, out: &mut impl LineSink) {
        let n = self.pts.len();
        let h = self.pen.half_width;
        let segs = self.dirs.len();
        for i in 1..segs {
            self.join(i, i - 1, i, reversed, out);
        }
        if self.closed {
            self.join(0, segs - 1, 0, reversed, out);
        } else {
            out.line(self.pts[n - 1].add(normal(self.dirs[segs - 1], h)), false);
        }
    }

    /// Join at vertex `v` from segment `a` into segment `b`.
    fn join(&self, v: usize, a: usize, b: usize, reversed: bool, out: &mut impl LineSink) {
        const COLLINEAR: f32 = 1e-6;
        let pen = self.pen;
        let h = pen.half_width;
        let p = self.pts[v];
        let (d_in, d_out) = (self.dirs[a], self.dirs[b]);
        let (n_in, n_out) = (normal(d_in, h), normal(d_out, h));
        let end = p.add(n_out);
        let cross = d_in.cross(d_out);
        let dot = d_in.dot(d_out);
        if cross.abs() <= COLLINEAR && dot > 0.0 {
            out.line(end, true);
            return;
        }
        let outer = cross < -COLLINEAR || (cross.abs() <= COLLINEAR && !reversed);
        let smooth = self.smooth[v];
        out.line(p.add(n_in), false);
        if !outer {
            let room = self.lens[a].min(self.lens[b]) * 0.5;
            if !(smooth && h * cross.abs() <= room) {
                out.line(p, false);
            }
            out.line(end, false);
            return;
        }
        let join = if smooth { LineJoin::Round } else { pen.join };
        match join {
            LineJoin::Miter => {
                let ratio_ok =
                    dot > -1.0 + 1e-6 && 1.0 / f32::midpoint(1.0, dot).sqrt() <= pen.miter_limit;
                if ratio_ok {
                    out.line(p.add(n_in.add(n_out).scale(1.0 / (1.0 + dot))), false);
                }
            }
            // A turn smaller than one arc step adds no arc points.
            LineJoin::Round if dot < pen.arc_step_cos => {
                let sweep = -cross.atan2(dot).abs();
                arc(p, n_in, sweep, pen, out);
            }
            LineJoin::Round | LineJoin::Bevel => {}
        }
        out.line(end, smooth);
    }
}

/// The left normal of a unit direction, scaled to `h`.
#[inline]
fn normal(d: Point, h: f32) -> Point {
    Point::new(-d.y * h, d.x * h)
}

/// Lines needed for an arc of `sweep` radians to stay within the pen's
/// tolerance, given its largest step `step`.
fn arc_steps(step: f32, sweep: f32) -> u32 {
    if step.is_nan() || step <= 1e-6 {
        return ARC_STEPS_MAX;
    }
    let steps = (sweep.abs() / step).ceil();
    if steps.is_finite() {
        (steps as u32).clamp(1, ARC_STEPS_MAX)
    } else {
        ARC_STEPS_MAX
    }
}

/// Emits the interior points of an arc around `c` starting at offset
/// `from` and turning by `sweep`.
fn arc(c: Point, from: Point, sweep: f32, pen: &Pen, out: &mut impl LineSink) {
    let steps = arc_steps(pen.arc_step, sweep);
    let step = sweep / steps as f32;
    let (sin, cos) = step.sin_cos();
    // Interior points sit slightly outside the circle, at the radius where
    // the polygon has the circle's area: chords then cut inside as much as
    // the vertices stick out, which keeps the deviation below the
    // tolerance (2/3 of an inscribed polygon's) and the area exact.
    let area_scale = if step.abs() > 1e-4 && step.abs() < 1.5 {
        (step / step.sin()).sqrt()
    } else {
        1.0
    };
    // Rotating incrementally drifts by about one ulp per step, far below
    // the tolerance for the at most `ARC_STEPS_MAX` steps.
    let mut v = from.scale(area_scale);
    for _ in 1..steps {
        v = Point::new(v.x * cos - v.y * sin, v.x * sin + v.y * cos);
        out.line(c.add(v), false);
    }
}

/// Emits a cap at end point `p` of a segment heading `d`, from the left
/// offset (the current point) to the right offset.
fn cap(p: Point, d: Point, pen: &Pen, out: &mut impl LineSink) {
    let h = pen.half_width;
    let n = normal(d, h);
    match pen.cap {
        LineCap::Butt => {}
        LineCap::Square => {
            let ext = d.scale(h);
            out.line(p.add(n).add(ext), false);
            out.line(p.sub(n).add(ext), false);
        }
        LineCap::Round => arc(p, n, -core::f32::consts::PI, pen, out),
    }
    out.line(p.sub(n), false);
}

/// A dot for a zero-length subpath: a disc for round caps, a square for
/// square caps, nothing for butt caps.
fn dot(p: Point, pen: &Pen, out: &mut impl LineSink) {
    let h = pen.half_width;
    match pen.cap {
        LineCap::Butt => {}
        LineCap::Round => {
            let from = Point::new(h, 0.0);
            out.begin(p.add(from));
            arc(p, from, -2.0 * core::f32::consts::PI, pen, out);
            out.end(true);
        }
        LineCap::Square => {
            out.begin(Point::new(p.x - h, p.y + h));
            out.line(Point::new(p.x + h, p.y + h), false);
            out.line(Point::new(p.x + h, p.y - h), false);
            out.line(Point::new(p.x - h, p.y - h), false);
            out.end(true);
        }
    }
}

/// Both sides emit at most three ordinary vertices per input point.
/// Only the outer side can emit an arc. Smooth curve vertices use a
/// round join even when the requested join is a bevel or miter.
fn reserve_outline(
    work: &mut Expansion<'_>,
    pen: &Pen,
    smooth: &[bool],
    closed: bool,
) -> Result<(), Error> {
    let half_turn = u64::from(arc_steps(pen.arc_step, core::f32::consts::PI));
    let points = smooth.len() as u64;
    let rounded = if pen.join == LineJoin::Round {
        points
    } else {
        smooth.iter().filter(|&&v| v).count() as u64
    };
    // A collapsed closed contour can still become a round dot.
    let caps = match pen.cap {
        LineCap::Round => 2 * half_turn,
        LineCap::Square if !closed => 6,
        _ => 0,
    };
    work.reserve(6 * points + rounded * half_turn + caps)
}

/// A dash pattern measured in device pixels for a hairline, whose
/// polyline is already in device space.
fn scale_dash(dash: &StrokeDash, factor: f32) -> Option<StrokeDash> {
    let array: Vec<f32> = dash.array.iter().map(|v| v * factor).collect();
    StrokeDash::new(&array, dash.phase * factor)
}

/// Dash walking state.
struct DashState<'a> {
    array: &'a [f32],
    index: usize,
    remaining: f32,
    on: bool,
}

impl<'a> DashState<'a> {
    fn new(dash: &'a StrokeDash) -> Self {
        let mut phase = dash.phase;
        let mut index = 0;
        // Bounded by the array length: the phase is below the total.
        for (i, &len) in dash.array.iter().enumerate() {
            index = i;
            if phase < len || phase <= 0.0 {
                break;
            }
            phase -= len;
        }
        Self {
            array: &dash.array,
            index,
            remaining: (dash.array[index] - phase).max(0.0),
            on: index % 2 == 0,
        }
    }

    fn advance(&mut self) {
        self.index = (self.index + 1) % self.array.len();
        self.remaining = self.array[self.index];
        self.on = !self.on;
    }
}

/// Where the points of the current dash go.
struct DashOut<'a> {
    out: &'a mut Polylines,
    head: &'a mut Vec<(Point, bool)>,
    in_head: bool,
    open: bool,
    piece_len: f32,
}

impl DashOut<'_> {
    fn begin(&mut self, p: Point) {
        self.piece_len = 0.0;
        self.open = true;
        if self.in_head {
            self.head.push((p, false));
        } else {
            self.out.begin(p);
        }
    }

    fn line(&mut self, p: Point, smooth: bool, len: f32) {
        self.piece_len += len;
        if self.in_head {
            self.head.push((p, smooth));
        } else {
            self.out.line(p, smooth);
        }
    }

    fn end(&mut self, p: Point, dir: Point, zero_len: f32) {
        if self.piece_len <= 0.0 {
            // A zero-length dash keeps its direction for square caps.
            self.line(p.add(dir.scale(zero_len)), false, 0.0);
        }
        if self.in_head {
            self.in_head = false;
        } else {
            self.out.end(false);
        }
        self.open = false;
    }
}

/// Splits contours under one budget, including zero-length dashes.
fn apply_dash(
    src: &Polylines,
    dash: &StrokeDash,
    zero_len: f32,
    head: &mut Vec<(Point, bool)>,
    out: &mut Polylines,
    work: &mut Expansion<'_>,
) -> Result<(), Error> {
    for &(start, end, closed) in &src.contours {
        let pts = &src.points[start..end];
        let smooth = &src.smooth[start..end];
        if pts.len() < 2 {
            // Dots are kept as they are.
            out.begin(pts[0]);
            if let Some(&p) = pts.get(1) {
                out.line(p, false);
            }
            out.end(false);
            continue;
        }
        let mut state = DashState::new(dash);
        work.reserve(state.index as u64 + 1)?;
        head.clear();
        let mut w = DashOut {
            out: &mut *out,
            head: &mut *head,
            in_head: closed && state.on,
            open: false,
            piece_len: 0.0,
        };
        if state.on {
            w.begin(pts[0]);
        }
        let n = pts.len();
        let segs = if closed { n } else { n - 1 };
        let mut last_dir = Point::new(1.0, 0.0);
        for i in 0..segs {
            let (a, b) = (pts[i], pts[(i + 1) % n]);
            let b_smooth = smooth[(i + 1) % n] && (i + 1) < n;
            let len = b.sub(a).length();
            if !(len > 0.0 && len.is_finite()) {
                continue;
            }
            let dir = b.sub(a).scale(1.0 / len);
            last_dir = dir;
            let mut t = 0.0f32;
            while len - t > state.remaining {
                // Charge before emitting a point, including when the phase
                // is zero or f32 addition cannot make progress.
                work.reserve(1)?;
                let next = t + state.remaining;
                if state.remaining > 0.0 && next <= t {
                    return Err(Error::WorkLimit);
                }
                t = next;
                let p = a.lerp(b, t / len);
                if state.on {
                    w.line(p, false, state.remaining);
                    w.end(p, dir, zero_len);
                } else {
                    w.begin(p);
                }
                state.advance();
            }
            state.remaining -= len - t;
            if state.on {
                w.line(b, b_smooth, len - t);
            }
        }
        finish_dashed_contour(&mut w, pts[n - 1], last_dir, zero_len, closed);
    }
    Ok(())
}

/// Ends the last dash of a contour; on a closed contour it continues into
/// the first dash so the corner at the start is joined.
fn finish_dashed_contour(w: &mut DashOut<'_>, end: Point, dir: Point, zero_len: f32, closed: bool) {
    if w.in_head {
        // The whole closed contour is one dash: keep it closed.
        let head = core::mem::take(w.head);
        if let Some(&(p0, _)) = head.first() {
            w.out.begin(p0);
            for &(p, s) in &head[1..] {
                w.out.line(p, s);
            }
            w.out.end(true);
        }
        *w.head = head;
        return;
    }
    if w.open {
        if closed {
            for &(p, s) in w.head.iter().skip(1) {
                w.out.line(p, s);
            }
            w.head.clear();
        }
        w.end(end, dir, zero_len);
    }
    if let Some(&(p0, _)) = w.head.first() {
        w.out.begin(p0);
        for &(p, s) in &w.head[1..] {
            w.out.line(p, s);
        }
        w.out.end(false);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::float_cmp)]
mod tests {
    use super::*;
    use crate::path::{FillRule, PathBuilder};
    use crate::raster::tests::render;

    /// Strokes into a path so the rasterizer test helper can fill it.
    struct Collect(PathBuilder);

    impl LineSink for Collect {
        fn begin(&mut self, p: Point) {
            self.0.move_to(p.x, p.y);
        }
        fn line(&mut self, p: Point, _smooth: bool) {
            self.0.line_to(p.x, p.y);
        }
        fn end(&mut self, _closed: bool) {
            self.0.close();
        }
    }

    fn stroked(path: &Path, stroke: &Stroke, t: Transform) -> Path {
        let mut c = Collect(PathBuilder::new());
        let mut left = 1_000_000_000;
        let _ = Stroker::default().stroke(
            path,
            stroke,
            t,
            0.05,
            &mut c,
            &mut Expansion::new(&mut left, 0),
        );
        c.0.finish()
    }

    fn area(path: &Path, size: usize) -> f64 {
        render(path, FillRule::NonZero, true, size, size).sum() as f64 / 255.0
    }

    fn line(x0: f32, y0: f32, x1: f32, y1: f32) -> Path {
        let mut b = PathBuilder::new();
        b.move_to(x0, y0).line_to(x1, y1);
        b.finish()
    }

    #[test]
    fn joins_on_a_right_angle() {
        let mut b = PathBuilder::new();
        b.move_to(10.0, 10.0)
            .line_to(30.0, 10.0)
            .line_to(30.0, 30.0);
        let p = b.finish();
        let mut s = Stroke {
            width: 4.0,
            ..Stroke::default()
        };
        // Two 20×4 rectangles overlapping in a 2×2 square, plus the corner.
        let base = 80.0 + 80.0 - 4.0;
        let miter = area(&stroked(&p, &s, Transform::IDENTITY), 40);
        assert!((miter - (base + 4.0)).abs() < 0.2, "{miter}");
        s.join = LineJoin::Bevel;
        let bevel = area(&stroked(&p, &s, Transform::IDENTITY), 40);
        assert!((bevel - (base + 2.0)).abs() < 0.2, "{bevel}");
        s.join = LineJoin::Round;
        let round = area(&stroked(&p, &s, Transform::IDENTITY), 40);
        assert!(
            (round - (base + core::f64::consts::PI)).abs() < 0.3,
            "{round}"
        );
        // A tight miter limit turns the miter into a bevel.
        s.join = LineJoin::Miter;
        s.miter_limit = 1.2;
        assert!((area(&stroked(&p, &s, Transform::IDENTITY), 40) - bevel).abs() < 0.01);
    }

    #[test]
    fn closed_wide_circle_is_a_full_disc() {
        let mut b = PathBuilder::new();
        b.circle(20.0, 20.0, 3.0);
        let s = Stroke {
            width: 20.0,
            ..Stroke::default()
        };
        let a = area(&stroked(&b.finish(), &s, Transform::IDENTITY), 40);
        let disc = core::f64::consts::PI * 13.0 * 13.0;
        // The offset of the flattened centre line is within tolerance of the
        // true circle: 0.05 over a perimeter of 82 is about 3 square units.
        assert!(a < disc && disc - a < 3.0, "{a} vs {disc}");
    }

    #[test]
    fn dashes_and_dots() {
        let l = line(0.0, 10.0, 40.0, 10.0);
        let dots = line(5.0, 10.0, 40.0, 10.0);
        let s = Stroke {
            width: 2.0,
            dash: StrokeDash::new(&[5.0], 0.0),
            ..Stroke::default()
        };
        assert!((area(&stroked(&l, &s, Transform::IDENTITY), 40) - 40.0).abs() < 0.2);
        let s = Stroke {
            width: 2.0,
            dash: StrokeDash::new(&[5.0, 5.0], 2.5),
            ..Stroke::default()
        };
        assert!((area(&stroked(&l, &s, Transform::IDENTITY), 40) - 40.0).abs() < 0.2);
        // Zero-length dashes with round caps become dots.
        let s = Stroke {
            width: 2.0,
            cap: LineCap::Round,
            dash: StrokeDash::new(&[0.0, 10.0], 0.0),
            ..Stroke::default()
        };
        let a = area(&stroked(&dots, &s, Transform::IDENTITY), 40);
        assert!((a - 4.0 * core::f64::consts::PI).abs() < 1.0, "{a}");
        assert!(StrokeDash::new(&[0.0, 0.0], 0.0).is_none());
        assert!(StrokeDash::new(&[1.0, -1.0], 0.0).is_none());
        // A degenerate subpath with round caps is a dot.
        let mut b = PathBuilder::new();
        b.move_to(20.0, 20.0).line_to(20.0, 20.0);
        let s = Stroke {
            width: 6.0,
            cap: LineCap::Round,
            ..Stroke::default()
        };
        let a = area(&stroked(&b.finish(), &s, Transform::IDENTITY), 40);
        assert!((a - 9.0 * core::f64::consts::PI).abs() < 0.6, "{a}");
    }

    #[test]
    fn dashed_closed_rectangle_keeps_its_corner() {
        let mut b = PathBuilder::new();
        b.rect(10.0, 10.0, 20.0, 20.0);
        let s = Stroke {
            width: 2.0,
            dash: StrokeDash::new(&[70.0, 10.0], 0.0),
            ..Stroke::default()
        };
        let a = area(&stroked(&b.finish(), &s, Transform::IDENTITY), 40);
        // 80 units of perimeter, 70 on: one open dash from the start corner
        // with butt caps and three mitered corners; each miter adds the 1×1
        // square the inner overlap removes, so the area is 70 × 2.
        assert!((a - 140.0).abs() < 0.3, "{a}");
    }

    #[test]
    fn hostile_strokes_do_not_panic() {
        let l = line(0.0, 0.0, 1e30, 1e30);
        for width in [f32::NAN, f32::INFINITY, -3.0, 1e30, 1e-30] {
            let s = Stroke {
                width,
                cap: LineCap::Round,
                join: LineJoin::Round,
                dash: StrokeDash::new(&[1e-20, 1e-20], 0.0),
                ..Stroke::default()
            };
            let _ = stroked(&l, &s, Transform::IDENTITY);
        }
        let s = Stroke {
            width: 1.0,
            dash: StrokeDash::new(&[0.001], 0.0),
            ..Stroke::default()
        };
        let big = line(0.0, 0.0, 1e7, 0.0);
        let _ = stroked(&big, &s, Transform::IDENTITY);
    }
}
