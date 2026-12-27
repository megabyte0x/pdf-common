//! Points, affine transforms and rectangles.

/// A point or vector in a 2D coordinate space.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    /// Horizontal coordinate.
    pub x: f32,
    /// Vertical coordinate (down in device space).
    pub y: f32,
}

impl core::ops::Add for Point {
    type Output = Point;

    /// Vector sum.
    fn add(self, other: Point) -> Point {
        Point::new(self.x + other.x, self.y + other.y)
    }
}

impl core::ops::Sub for Point {
    type Output = Point;

    /// Vector difference.
    fn sub(self, other: Point) -> Point {
        Point::new(self.x - other.x, self.y - other.y)
    }
}

impl Point {
    /// A point from its coordinates.
    #[must_use]
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    /// True when both coordinates are finite.
    #[must_use]
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }

    /// Euclidean length of the vector.
    #[must_use]
    pub fn length(self) -> f32 {
        self.x.hypot(self.y)
    }

    /// Dot product.
    #[must_use]
    pub fn dot(self, other: Point) -> f32 {
        self.x * other.x + self.y * other.y
    }

    /// Z component of the cross product.
    #[must_use]
    pub fn cross(self, other: Point) -> f32 {
        self.x * other.y - self.y * other.x
    }

    /// Scales the vector.
    #[must_use]
    pub fn scale(self, factor: f32) -> Point {
        Point::new(self.x * factor, self.y * factor)
    }

    /// Linear interpolation from `self` (t = 0) to `other` (t = 1).
    #[must_use]
    pub fn lerp(self, other: Point, t: f32) -> Point {
        Point::new(
            self.x + (other.x - self.x) * t,
            self.y + (other.y - self.y) * t,
        )
    }

    /// The vector rotated by 90 degrees (towards +y from +x).
    #[must_use]
    pub fn perp(self) -> Point {
        Point::new(-self.y, self.x)
    }

    /// The vector scaled to unit length, or `None` when it is (nearly) zero
    /// or not finite.
    #[must_use]
    pub fn normalized(self) -> Option<Point> {
        let length = self.length();
        if length > 1e-12 && length.is_finite() {
            Some(self.scale(1.0 / length))
        } else {
            None
        }
    }
}

/// An affine transform in PDF matrix form `[a b c d e f]`:
/// `x' = a·x + c·y + e`, `y' = b·x + d·y + f` (ISO 32000-2 §8.3.4).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    /// Row 1, column 1.
    pub a: f32,
    /// Row 1, column 2.
    pub b: f32,
    /// Row 2, column 1.
    pub c: f32,
    /// Row 2, column 2.
    pub d: f32,
    /// Horizontal translation.
    pub e: f32,
    /// Vertical translation.
    pub f: f32,
}

impl Default for Transform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Transform {
    /// The identity transform.
    pub const IDENTITY: Transform = Transform::new(1.0, 0.0, 0.0, 1.0, 0.0, 0.0);

    /// A transform from the six PDF matrix entries.
    #[must_use]
    pub const fn new(a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) -> Self {
        Self { a, b, c, d, e, f }
    }

    /// A translation.
    #[must_use]
    pub const fn translate(tx: f32, ty: f32) -> Self {
        Self::new(1.0, 0.0, 0.0, 1.0, tx, ty)
    }

    /// A scale about the origin.
    #[must_use]
    pub const fn scale(sx: f32, sy: f32) -> Self {
        Self::new(sx, 0.0, 0.0, sy, 0.0, 0.0)
    }

    /// A rotation by `radians` (from +x towards +y).
    #[must_use]
    pub fn rotate(radians: f32) -> Self {
        let (sin, cos) = radians.sin_cos();
        Self::new(cos, sin, -sin, cos, 0.0, 0.0)
    }

    /// The transform that applies `self` first and then `next`
    /// (PDF `cm` with `self` as the new matrix and `next` as the CTM).
    #[must_use]
    pub fn then(self, next: Transform) -> Transform {
        Transform::new(
            self.a * next.a + self.b * next.c,
            self.a * next.b + self.b * next.d,
            self.c * next.a + self.d * next.c,
            self.c * next.b + self.d * next.d,
            self.e * next.a + self.f * next.c + next.e,
            self.e * next.b + self.f * next.d + next.f,
        )
    }

    /// Maps a point.
    #[must_use]
    pub fn apply(self, p: Point) -> Point {
        Point::new(
            self.a * p.x + self.c * p.y + self.e,
            self.b * p.x + self.d * p.y + self.f,
        )
    }

    /// Maps a vector (ignores the translation).
    #[must_use]
    pub fn apply_vector(self, v: Point) -> Point {
        Point::new(self.a * v.x + self.c * v.y, self.b * v.x + self.d * v.y)
    }

    /// True when all six entries are finite.
    #[must_use]
    pub fn is_finite(self) -> bool {
        [self.a, self.b, self.c, self.d, self.e, self.f]
            .iter()
            .all(|v| v.is_finite())
    }

    /// True for the identity transform.
    #[must_use]
    pub fn is_identity(self) -> bool {
        self == Self::IDENTITY
    }

    /// True when the transform maps axis-aligned rectangles to axis-aligned
    /// rectangles without swapping axes (no rotation or skew).
    #[must_use]
    pub fn is_scale_translate(self) -> bool {
        self.b == 0.0 && self.c == 0.0
    }

    /// Determinant of the linear part.
    #[must_use]
    pub fn determinant(self) -> f64 {
        f64::from(self.a) * f64::from(self.d) - f64::from(self.b) * f64::from(self.c)
    }

    /// The inverse transform, or `None` when the matrix is singular or not
    /// finite.
    #[must_use]
    pub fn invert(self) -> Option<Transform> {
        let det = self.determinant();
        if !det.is_finite() || det.abs() < 1e-24 {
            return None;
        }
        let (a, b, c, d) = (
            f64::from(self.a),
            f64::from(self.b),
            f64::from(self.c),
            f64::from(self.d),
        );
        let (e, f) = (f64::from(self.e), f64::from(self.f));
        let inv = 1.0 / det;
        let out = Transform::new(
            (d * inv) as f32,
            (-b * inv) as f32,
            (-c * inv) as f32,
            (a * inv) as f32,
            ((c * f - d * e) * inv) as f32,
            ((b * e - a * f) * inv) as f32,
        );
        out.is_finite().then_some(out)
    }

    /// The largest and smallest factor by which the transform stretches a
    /// unit vector (the singular values of the linear part).
    #[must_use]
    pub fn scale_factors(self) -> (f32, f32) {
        let (a, b, c, d) = (
            f64::from(self.a),
            f64::from(self.b),
            f64::from(self.c),
            f64::from(self.d),
        );
        let sum = a * a + b * b + c * c + d * d;
        let det = a * d - b * c;
        let root = (sum * sum - 4.0 * det * det).max(0.0).sqrt();
        let max = f64::midpoint(sum, root).max(0.0).sqrt();
        let min = ((sum - root) / 2.0).max(0.0).sqrt();
        (max as f32, min as f32)
    }
}

/// A rectangle with floating-point edges; `x0 <= x1` and `y0 <= y1` for a
/// valid rectangle.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    /// Left edge.
    pub x0: f32,
    /// Top edge.
    pub y0: f32,
    /// Right edge.
    pub x1: f32,
    /// Bottom edge.
    pub y1: f32,
}

impl Rect {
    /// A rectangle from its edges, normalised so that `x0 <= x1` and
    /// `y0 <= y1`.
    #[must_use]
    pub fn from_ltrb(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self {
            x0: x0.min(x1),
            y0: y0.min(y1),
            x1: x0.max(x1),
            y1: y0.max(y1),
        }
    }

    /// A rectangle from its origin and size (PDF `re`).
    #[must_use]
    pub fn from_xywh(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self::from_ltrb(x, y, x + width, y + height)
    }

    /// Width of the rectangle.
    #[must_use]
    pub fn width(self) -> f32 {
        self.x1 - self.x0
    }

    /// Height of the rectangle.
    #[must_use]
    pub fn height(self) -> f32 {
        self.y1 - self.y0
    }

    /// True when all four edges are finite.
    #[must_use]
    pub fn is_finite(self) -> bool {
        self.x0.is_finite() && self.y0.is_finite() && self.x1.is_finite() && self.y1.is_finite()
    }

    /// The smallest integer rectangle that contains this one, clamped to
    /// the `i32` range.
    #[must_use]
    pub fn round_out(self) -> IntRect {
        IntRect::new(
            clamp_to_i32(self.x0.floor()),
            clamp_to_i32(self.y0.floor()),
            clamp_to_i32(self.x1.ceil()),
            clamp_to_i32(self.y1.ceil()),
        )
    }

    /// The bounding box of this rectangle mapped through `transform`.
    #[must_use]
    pub fn transform(self, transform: Transform) -> Rect {
        let corners = [
            transform.apply(Point::new(self.x0, self.y0)),
            transform.apply(Point::new(self.x1, self.y0)),
            transform.apply(Point::new(self.x1, self.y1)),
            transform.apply(Point::new(self.x0, self.y1)),
        ];
        let mut out = Rect::from_ltrb(corners[0].x, corners[0].y, corners[0].x, corners[0].y);
        for p in &corners[1..] {
            out.x0 = out.x0.min(p.x);
            out.y0 = out.y0.min(p.y);
            out.x1 = out.x1.max(p.x);
            out.y1 = out.y1.max(p.y);
        }
        out
    }
}

/// Clamps a float to the `i32` range; NaN becomes 0.
fn clamp_to_i32(v: f32) -> i32 {
    if v.is_nan() {
        0
    } else {
        // Saturating float-to-int conversion.
        v as i32
    }
}

/// A rectangle of whole pixels: `x0..x1` by `y0..y1` (end exclusive).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct IntRect {
    /// First column.
    pub x0: i32,
    /// First row.
    pub y0: i32,
    /// One past the last column.
    pub x1: i32,
    /// One past the last row.
    pub y1: i32,
}

impl IntRect {
    /// A rectangle from its edges; an inverted rectangle becomes empty.
    #[must_use]
    pub fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self {
            x0,
            y0,
            x1: x1.max(x0),
            y1: y1.max(y0),
        }
    }

    /// A rectangle at the origin with the given size.
    #[must_use]
    pub fn from_size(width: u32, height: u32) -> Self {
        Self::new(
            0,
            0,
            i32::try_from(width).unwrap_or(i32::MAX),
            i32::try_from(height).unwrap_or(i32::MAX),
        )
    }

    /// Width in pixels.
    #[must_use]
    pub fn width(self) -> u32 {
        (i64::from(self.x1) - i64::from(self.x0)) as u32
    }

    /// Height in pixels.
    #[must_use]
    pub fn height(self) -> u32 {
        (i64::from(self.y1) - i64::from(self.y0)) as u32
    }

    /// True when the rectangle holds no pixel.
    #[must_use]
    pub fn is_empty(self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    /// The intersection of two rectangles (empty when they do not overlap).
    #[must_use]
    pub fn intersect(self, other: IntRect) -> IntRect {
        IntRect::new(
            self.x0.max(other.x0),
            self.y0.max(other.y0),
            self.x1.min(other.x1),
            self.y1.min(other.y1),
        )
    }

    /// The smallest rectangle containing both (an empty input is ignored).
    #[must_use]
    pub fn union(self, other: IntRect) -> IntRect {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        IntRect::new(
            self.x0.min(other.x0),
            self.y0.min(other.y0),
            self.x1.max(other.x1),
            self.y1.max(other.y1),
        )
    }

    /// True when `other` lies inside `self`.
    #[must_use]
    pub fn contains(self, other: IntRect) -> bool {
        other.is_empty()
            || (other.x0 >= self.x0
                && other.y0 >= self.y0
                && other.x1 <= self.x1
                && other.y1 <= self.y1)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::float_cmp)]
mod tests {
    use super::*;

    #[test]
    fn transform_compose_and_invert() {
        let m = Transform::scale(2.0, 3.0).then(Transform::translate(10.0, 20.0));
        let p = m.apply(Point::new(1.0, 1.0));
        assert_eq!(p, Point::new(12.0, 23.0));
        let inv = m.invert().unwrap();
        let q = inv.apply(p);
        assert!((q.x - 1.0).abs() < 1e-6 && (q.y - 1.0).abs() < 1e-6);
        assert!(Transform::scale(0.0, 1.0).invert().is_none());
        assert!(
            Transform::new(f32::NAN, 0.0, 0.0, 1.0, 0.0, 0.0)
                .invert()
                .is_none()
        );
    }

    #[test]
    fn scale_factors_of_rotation_and_skew() {
        let (max, min) = Transform::rotate(0.7).scale_factors();
        assert!((max - 1.0).abs() < 1e-5 && (min - 1.0).abs() < 1e-5);
        let (max, min) = Transform::scale(4.0, 0.5).scale_factors();
        assert!((max - 4.0).abs() < 1e-5 && (min - 0.5).abs() < 1e-5);
    }

    #[test]
    fn rects_round_out_and_intersect() {
        let r = Rect::from_ltrb(1.5, 2.2, -3.0, 9.0).round_out();
        assert_eq!(r, IntRect::new(-3, 2, 2, 9));
        assert!(
            IntRect::new(0, 0, 5, 5)
                .intersect(IntRect::new(6, 6, 9, 9))
                .is_empty()
        );
        let huge = Rect::from_ltrb(-1e30, f32::NAN, 1e30, 5.0).round_out();
        assert_eq!(huge.x0, i32::MIN);
        assert_eq!(huge.x1, i32::MAX);
    }
}
