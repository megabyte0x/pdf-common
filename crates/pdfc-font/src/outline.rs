//! The glyph outline interface shared by TrueType and CFF outlines.

/// Receives the segments of a glyph outline, in font units with the y axis
/// pointing up.
///
/// Every contour starts with [`move_to`](Self::move_to) and ends with
/// [`close`](Self::close). TrueType outlines produce lines and quadratic
/// curves; CFF outlines produce lines and cubic curves. A renderer can
/// implement this trait directly; [`OutlineBuilder`] records the segments.
pub trait OutlineSink {
    /// Starts a new contour at `(x, y)`.
    fn move_to(&mut self, x: f32, y: f32);
    /// Straight line to `(x, y)`.
    fn line_to(&mut self, x: f32, y: f32);
    /// Quadratic Bézier curve with control point `(x1, y1)` to `(x, y)`.
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32);
    /// Cubic Bézier curve with control points `(x1, y1)`, `(x2, y2)` to
    /// `(x, y)`.
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32);
    /// Closes the current contour.
    fn close(&mut self);
}

/// One recorded outline segment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Segment {
    /// Start of a contour.
    MoveTo(f32, f32),
    /// Straight line.
    LineTo(f32, f32),
    /// Quadratic curve: control point, end point.
    QuadTo(f32, f32, f32, f32),
    /// Cubic curve: two control points, end point.
    CurveTo(f32, f32, f32, f32, f32, f32),
    /// End of a contour.
    Close,
}

/// An [`OutlineSink`] that records every segment.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OutlineBuilder {
    /// The segments in drawing order.
    pub segments: Vec<Segment>,
}

impl OutlineSink for OutlineBuilder {
    fn move_to(&mut self, x: f32, y: f32) {
        self.segments.push(Segment::MoveTo(x, y));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.segments.push(Segment::LineTo(x, y));
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.segments.push(Segment::QuadTo(x1, y1, x, y));
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.segments.push(Segment::CurveTo(x1, y1, x2, y2, x, y));
    }
    fn close(&mut self) {
        self.segments.push(Segment::Close);
    }
}

/// An axis-aligned rectangle in font units.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rect {
    /// Left edge.
    pub x_min: i16,
    /// Bottom edge.
    pub y_min: i16,
    /// Right edge.
    pub x_max: i16,
    /// Top edge.
    pub y_max: i16,
}

impl Rect {
    /// Width (`x_max - x_min`).
    #[must_use]
    pub fn width(&self) -> i32 {
        i32::from(self.x_max) - i32::from(self.x_min)
    }

    /// Height (`y_max - y_min`).
    #[must_use]
    pub fn height(&self) -> i32 {
        i32::from(self.y_max) - i32::from(self.y_min)
    }
}

/// A 2-D affine transform: `x' = a*x + c*y + e`, `y' = b*x + d*y + f`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Transform {
    pub(crate) a: f32,
    pub(crate) b: f32,
    pub(crate) c: f32,
    pub(crate) d: f32,
    pub(crate) e: f32,
    pub(crate) f: f32,
}

impl Transform {
    /// The identity transform.
    pub(crate) const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    /// `self` applied after `inner`: the transform of a component whose
    /// own transform is `inner`, placed by a parent transformed by `self`.
    pub(crate) fn then_inner(&self, inner: &Self) -> Self {
        Self {
            a: self.a * inner.a + self.c * inner.b,
            b: self.b * inner.a + self.d * inner.b,
            c: self.a * inner.c + self.c * inner.d,
            d: self.b * inner.c + self.d * inner.d,
            e: self.a * inner.e + self.c * inner.f + self.e,
            f: self.b * inner.e + self.d * inner.f + self.f,
        }
    }

    /// Maps a point.
    #[inline]
    pub(crate) fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        (
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        )
    }
}
