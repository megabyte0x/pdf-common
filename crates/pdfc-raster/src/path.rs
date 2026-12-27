//! Paths: sequences of subpaths built from lines and Bézier curves
//! (ISO 32000-2 §8.5.2).

use crate::geom::{Point, Rect, Transform};

/// The rule that decides which points a path encloses (ISO 32000-2
/// §8.5.3.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FillRule {
    /// Inside when the winding number is not zero (PDF `f`).
    #[default]
    NonZero,
    /// Inside when the number of crossings is odd (PDF `f*`).
    EvenOdd,
}

/// One drawing command of a path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Segment {
    /// Starts a new subpath at the point.
    MoveTo(Point),
    /// Straight line to the point.
    LineTo(Point),
    /// Quadratic Bézier curve with one control point.
    QuadTo(Point, Point),
    /// Cubic Bézier curve with two control points (PDF `c`, `v`, `y`).
    CubicTo(Point, Point, Point),
    /// Closes the current subpath with a line back to its start (PDF `h`).
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verb {
    Move,
    Line,
    Quad,
    Cubic,
    Close,
}

/// An immutable path. Build one with [`PathBuilder`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Path {
    verbs: Vec<Verb>,
    points: Vec<Point>,
}

impl Path {
    /// True when the path has no drawing command.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.verbs.is_empty()
    }

    /// Number of commands.
    #[must_use]
    pub fn len(&self) -> usize {
        self.verbs.len()
    }

    /// All points (end points and control points).
    #[must_use]
    pub fn points(&self) -> &[Point] {
        &self.points
    }

    /// True when every coordinate is finite.
    #[must_use]
    pub fn is_finite(&self) -> bool {
        self.points.iter().all(|p| p.is_finite())
    }

    /// The commands in order.
    pub fn segments(&self) -> impl Iterator<Item = Segment> + '_ {
        let mut index = 0usize;
        self.verbs.iter().map(move |verb| {
            let p = &self.points;
            match verb {
                Verb::Move => {
                    index += 1;
                    Segment::MoveTo(p[index - 1])
                }
                Verb::Line => {
                    index += 1;
                    Segment::LineTo(p[index - 1])
                }
                Verb::Quad => {
                    index += 2;
                    Segment::QuadTo(p[index - 2], p[index - 1])
                }
                Verb::Cubic => {
                    index += 3;
                    Segment::CubicTo(p[index - 3], p[index - 2], p[index - 1])
                }
                Verb::Close => Segment::Close,
            }
        })
    }

    /// Bounding box of all points, control points included; `None` for a
    /// path without points or with a non-finite coordinate.
    #[must_use]
    pub fn bounds(&self) -> Option<Rect> {
        let first = *self.points.first()?;
        let mut r = Rect::from_ltrb(first.x, first.y, first.x, first.y);
        for p in &self.points {
            if !p.is_finite() {
                return None;
            }
            r.x0 = r.x0.min(p.x);
            r.y0 = r.y0.min(p.y);
            r.x1 = r.x1.max(p.x);
            r.y1 = r.y1.max(p.y);
        }
        Some(r)
    }

    /// The path with every point mapped through `transform`.
    #[must_use]
    pub fn transform(&self, transform: Transform) -> Path {
        Path {
            verbs: self.verbs.clone(),
            points: self.points.iter().map(|p| transform.apply(*p)).collect(),
        }
    }

    /// If the path is a single axis-aligned rectangle (as PDF `re` makes
    /// it: move, three lines, optional fourth line back, close), returns it.
    #[must_use]
    #[allow(
        clippy::float_cmp,
        reason = "a rectangle's sides are exactly axis-aligned"
    )]
    pub fn as_rect(&self) -> Option<Rect> {
        let v = &self.verbs[..];
        let closing = matches!(
            v,
            [Verb::Move, Verb::Line, Verb::Line, Verb::Line]
                | [
                    Verb::Move,
                    Verb::Line,
                    Verb::Line,
                    Verb::Line,
                    Verb::Close | Verb::Line
                ]
                | [
                    Verb::Move,
                    Verb::Line,
                    Verb::Line,
                    Verb::Line,
                    Verb::Line,
                    Verb::Close
                ]
        );
        if !closing {
            return None;
        }
        let p = &self.points;
        if p.len() == 5 && p[4] != p[0] {
            return None;
        }
        let horizontal_first =
            p[0].y == p[1].y && p[1].x == p[2].x && p[2].y == p[3].y && p[3].x == p[0].x;
        let vertical_first =
            p[0].x == p[1].x && p[1].y == p[2].y && p[2].x == p[3].x && p[3].y == p[0].y;
        if !(horizontal_first || vertical_first) || !self.is_finite() {
            return None;
        }
        Some(Rect::from_ltrb(p[0].x, p[0].y, p[2].x, p[2].y))
    }
}

/// Builds a [`Path`] command by command, the way PDF path operators do.
///
/// A drawing command without a current point starts a subpath at its
/// first point. Commands that follow `close` continue from the subpath's
/// start point, as in PDF.
#[derive(Clone, Debug, Default)]
pub struct PathBuilder {
    path: Path,
    start: Point,
    has_current: bool,
}

/// Distance of the cubic control points from the end points that best
/// approximates a quarter circle of radius 1.
const KAPPA: f32 = 0.552_284_8;

impl PathBuilder {
    /// An empty builder.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts a new subpath (PDF `m`).
    pub fn move_to(&mut self, x: f32, y: f32) -> &mut Self {
        if self.path.verbs.last() == Some(&Verb::Move) {
            // Consecutive moves: only the last one matters.
            self.path.points.pop();
            self.path.verbs.pop();
        }
        self.path.verbs.push(Verb::Move);
        self.path.points.push(Point::new(x, y));
        self.start = Point::new(x, y);
        self.has_current = true;
        self
    }

    fn ensure_current(&mut self, fallback: Point) {
        if !self.has_current {
            self.move_to(fallback.x, fallback.y);
        } else if self.path.verbs.last() == Some(&Verb::Close) {
            let start = self.start;
            self.path.verbs.push(Verb::Move);
            self.path.points.push(start);
        }
    }

    /// Straight line to a point (PDF `l`).
    pub fn line_to(&mut self, x: f32, y: f32) -> &mut Self {
        self.ensure_current(Point::new(x, y));
        self.path.verbs.push(Verb::Line);
        self.path.points.push(Point::new(x, y));
        self
    }

    /// Quadratic Bézier curve.
    pub fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) -> &mut Self {
        self.ensure_current(Point::new(x1, y1));
        self.path.verbs.push(Verb::Quad);
        self.path.points.push(Point::new(x1, y1));
        self.path.points.push(Point::new(x, y));
        self
    }

    /// Cubic Bézier curve (PDF `c`).
    pub fn cubic_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) -> &mut Self {
        self.ensure_current(Point::new(x1, y1));
        self.path.verbs.push(Verb::Cubic);
        self.path.points.push(Point::new(x1, y1));
        self.path.points.push(Point::new(x2, y2));
        self.path.points.push(Point::new(x, y));
        self
    }

    /// The current point, if any.
    #[must_use]
    pub fn current_point(&self) -> Option<Point> {
        if !self.has_current {
            return None;
        }
        if self.path.verbs.last() == Some(&Verb::Close) {
            return Some(self.start);
        }
        self.path.points.last().copied()
    }

    /// Closes the current subpath (PDF `h`). Does nothing without one.
    pub fn close(&mut self) -> &mut Self {
        if self.has_current && self.path.verbs.last() != Some(&Verb::Close) {
            self.path.verbs.push(Verb::Close);
        }
        self
    }

    /// Adds a closed rectangle (PDF `re`).
    pub fn rect(&mut self, x: f32, y: f32, width: f32, height: f32) -> &mut Self {
        self.move_to(x, y)
            .line_to(x + width, y)
            .line_to(x + width, y + height)
            .line_to(x, y + height)
            .close()
    }

    /// Adds a closed ellipse inscribed in the rectangle, as four cubics.
    pub fn ellipse(&mut self, cx: f32, cy: f32, rx: f32, ry: f32) -> &mut Self {
        let (kx, ky) = (rx * KAPPA, ry * KAPPA);
        self.move_to(cx + rx, cy)
            .cubic_to(cx + rx, cy + ky, cx + kx, cy + ry, cx, cy + ry)
            .cubic_to(cx - kx, cy + ry, cx - rx, cy + ky, cx - rx, cy)
            .cubic_to(cx - rx, cy - ky, cx - kx, cy - ry, cx, cy - ry)
            .cubic_to(cx + kx, cy - ry, cx + rx, cy - ky, cx + rx, cy)
            .close()
    }

    /// Adds a closed circle.
    pub fn circle(&mut self, cx: f32, cy: f32, r: f32) -> &mut Self {
        self.ellipse(cx, cy, r, r)
    }

    /// Finishes the path. A trailing lone `move_to` is kept, because PDF
    /// strokes draw a dot for a degenerate subpath only when it has a
    /// drawing command, and a lone move has none.
    #[must_use]
    pub fn finish(self) -> Path {
        self.path
    }

    /// Builds a closed rectangle path.
    #[must_use]
    pub fn from_rect(rect: Rect) -> Path {
        let mut b = PathBuilder::new();
        b.rect(rect.x0, rect.y0, rect.width(), rect.height());
        b.finish()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::float_cmp)]
mod tests {
    use super::*;

    #[test]
    fn builder_tracks_subpaths() {
        let mut b = PathBuilder::new();
        b.line_to(1.0, 1.0); // implicit move
        b.line_to(2.0, 1.0).close().line_to(5.0, 5.0);
        assert_eq!(b.current_point(), Some(Point::new(5.0, 5.0)));
        let p = b.finish();
        let segs: Vec<Segment> = p.segments().collect();
        assert_eq!(segs[0], Segment::MoveTo(Point::new(1.0, 1.0)));
        assert_eq!(segs[3], Segment::Close);
        assert_eq!(segs[4], Segment::MoveTo(Point::new(1.0, 1.0)));
        assert_eq!(segs[5], Segment::LineTo(Point::new(5.0, 5.0)));
    }

    #[test]
    fn rect_detection() {
        let p = PathBuilder::from_rect(Rect::from_xywh(1.0, 2.0, 3.0, 4.0));
        assert_eq!(p.as_rect(), Some(Rect::from_ltrb(1.0, 2.0, 4.0, 6.0)));
        let mut b = PathBuilder::new();
        b.move_to(0.0, 0.0)
            .line_to(1.0, 0.0)
            .line_to(1.0, 1.0)
            .line_to(0.5, 1.0)
            .close();
        assert_eq!(b.finish().as_rect(), None);
    }

    #[test]
    fn bounds_and_transform() {
        let mut b = PathBuilder::new();
        b.circle(10.0, 10.0, 5.0);
        let p = b.finish();
        let r = p.bounds().unwrap();
        assert!((r.x0 - 5.0).abs() < 1e-5 && (r.y1 - 15.0).abs() < 1e-5);
        let t = p.transform(Transform::translate(1.0, 0.0));
        assert!((t.bounds().unwrap().x0 - 6.0).abs() < 1e-5);
        assert!(Path::default().bounds().is_none());
    }
}
