//! Rectangles and affine matrices in PDF user space (ISO 32000-2 §8.3).

use pdfc_core::{Document, Object};

/// An axis-aligned rectangle with `x0 <= x1` and `y0 <= y1`, in points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    /// Left edge.
    pub x0: f64,
    /// Bottom edge.
    pub y0: f64,
    /// Right edge.
    pub x1: f64,
    /// Top edge.
    pub y1: f64,
}

impl Rect {
    /// A rectangle from two opposite corners in any order.
    #[must_use]
    pub fn new(xa: f64, ya: f64, xb: f64, yb: f64) -> Self {
        Self {
            x0: xa.min(xb),
            y0: ya.min(yb),
            x1: xa.max(xb),
            y1: ya.max(yb),
        }
    }

    /// A rectangle from its lower-left corner and size.
    #[must_use]
    pub fn from_size(x: f64, y: f64, width_pt: f64, height_pt: f64) -> Self {
        Self::new(x, y, x + width_pt, y + height_pt)
    }

    /// Width in points.
    #[must_use]
    pub fn width(&self) -> f64 {
        self.x1 - self.x0
    }

    /// Height in points.
    #[must_use]
    pub fn height(&self) -> f64 {
        self.y1 - self.y0
    }

    /// `true` when every coordinate is finite and the area is positive.
    #[must_use]
    pub fn is_usable(&self) -> bool {
        [self.x0, self.y0, self.x1, self.y1]
            .iter()
            .all(|v| v.is_finite())
            && self.width() > 0.0
            && self.height() > 0.0
    }

    /// `true` when the interiors overlap.
    #[must_use]
    pub fn intersects(&self, other: &Self) -> bool {
        self.x0 < other.x1 && other.x0 < self.x1 && self.y0 < other.y1 && other.y0 < self.y1
    }

    /// The overlap of two rectangles, if any.
    #[must_use]
    pub fn intersection(&self, other: &Self) -> Option<Self> {
        self.intersects(other).then(|| Self {
            x0: self.x0.max(other.x0),
            y0: self.y0.max(other.y0),
            x1: self.x1.min(other.x1),
            y1: self.y1.min(other.y1),
        })
    }

    /// The bounding box of this rectangle mapped through `matrix`.
    #[must_use]
    pub fn transform(&self, matrix: &Matrix) -> Self {
        let corners = [
            matrix.apply(self.x0, self.y0),
            matrix.apply(self.x1, self.y0),
            matrix.apply(self.x0, self.y1),
            matrix.apply(self.x1, self.y1),
        ];
        let (mut x0, mut y0) = corners[0];
        let (mut x1, mut y1) = corners[0];
        for &(x, y) in &corners[1..] {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        Self { x0, y0, x1, y1 }
    }

    /// Reads a rectangle array (following one reference), normalising the
    /// corners. `None` unless it is four finite numbers.
    #[must_use]
    pub fn from_object(document: &Document<'_>, object: &Object<'_>) -> Option<Self> {
        let items = document.dereference(object).as_array().ok()?;
        if items.len() != 4 {
            return None;
        }
        let mut values = [0.0_f64; 4];
        for (slot, item) in values.iter_mut().zip(items) {
            *slot = document.dereference(item).as_f64().ok()?;
            if !slot.is_finite() {
                return None;
            }
        }
        Some(Self::new(values[0], values[1], values[2], values[3]))
    }

    /// This rectangle as a PDF array.
    #[must_use]
    pub fn to_object(&self) -> Object<'static> {
        Object::Array(
            [self.x0, self.y0, self.x1, self.y1]
                .iter()
                .map(|&v| number(v))
                .collect(),
        )
    }
}

/// A number object: an integer when `value` is integral, else a real
/// rounded to 1/10000.
#[must_use]
pub fn number(value: f64) -> Object<'static> {
    let rounded = (value * 10_000.0).round() / 10_000.0;
    if rounded.fract() == 0.0 && rounded.abs() < 1e15 {
        Object::Integer(rounded as i64)
    } else {
        Object::Real(rounded)
    }
}

/// Appends `value` to content-stream bytes in plain decimal notation with
/// at most four decimals, followed by a space.
pub(crate) fn push_number(out: &mut Vec<u8>, value: f64) {
    /// Beyond this, values are written through `Display` (still without
    /// an exponent).
    const FAST_LIMIT: f64 = 1e14;
    let value = if value.is_finite() { value } else { 0.0 };
    let scaled = (value * 10_000.0).round();
    if scaled.abs() >= FAST_LIMIT {
        let text = format!("{}", scaled / 10_000.0);
        debug_assert!(!text.contains('e'));
        out.extend_from_slice(text.as_bytes());
        out.push(b' ');
        return;
    }
    // |scaled| < 1e14, so the conversion is exact.
    let scaled = scaled as i64;
    if scaled < 0 {
        out.push(b'-');
    }
    let magnitude = scaled.unsigned_abs();
    push_digits(out, magnitude / 10_000);
    let mut fraction = magnitude % 10_000;
    if fraction != 0 {
        out.push(b'.');
        let mut divisor = 1_000;
        while fraction != 0 {
            out.push(b'0' + (fraction / divisor) as u8);
            fraction %= divisor;
            divisor /= 10;
        }
    }
    out.push(b' ');
}

fn push_digits(out: &mut Vec<u8>, mut value: u64) {
    let mut digits = [0_u8; 20];
    let mut start = digits.len();
    loop {
        start -= 1;
        digits[start] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    out.extend_from_slice(&digits[start..]);
}

/// An affine transformation `[a b c d e f]`: a point `(x, y)` maps to
/// `(a x + c y + e, b x + d y + f)`, as in PDF's `cm` operator.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matrix {
    /// Row 1, column 1.
    pub a: f64,
    /// Row 1, column 2.
    pub b: f64,
    /// Row 2, column 1.
    pub c: f64,
    /// Row 2, column 2.
    pub d: f64,
    /// Translation in x.
    pub e: f64,
    /// Translation in y.
    pub f: f64,
}

impl Matrix {
    /// The identity.
    pub const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    /// A translation.
    #[must_use]
    pub const fn translate(x: f64, y: f64) -> Self {
        Self {
            e: x,
            f: y,
            ..Self::IDENTITY
        }
    }

    /// A scaling about the origin.
    #[must_use]
    pub const fn scale(sx: f64, sy: f64) -> Self {
        Self {
            a: sx,
            d: sy,
            ..Self::IDENTITY
        }
    }

    /// A counter-clockwise rotation about the origin.
    #[must_use]
    pub fn rotate_degrees(degrees: f64) -> Self {
        let (sin, cos) = degrees.to_radians().sin_cos();
        Self {
            a: cos,
            b: sin,
            c: -sin,
            d: cos,
            e: 0.0,
            f: 0.0,
        }
    }

    /// `self` followed by `next` (the product `self × next`).
    #[must_use]
    pub fn then(&self, next: &Self) -> Self {
        Self {
            a: self.a * next.a + self.b * next.c,
            b: self.a * next.b + self.b * next.d,
            c: self.c * next.a + self.d * next.c,
            d: self.c * next.b + self.d * next.d,
            e: self.e * next.a + self.f * next.c + next.e,
            f: self.e * next.b + self.f * next.d + next.f,
        }
    }

    /// The inverse transformation, or `None` when it is singular.
    #[must_use]
    pub fn inverse(&self) -> Option<Self> {
        let det = self.a * self.d - self.b * self.c;
        if det.abs() < 1e-12 || !det.is_finite() {
            return None;
        }
        Some(Self {
            a: self.d / det,
            b: -self.b / det,
            c: -self.c / det,
            d: self.a / det,
            e: (self.c * self.f - self.d * self.e) / det,
            f: (self.b * self.e - self.a * self.f) / det,
        })
    }

    /// Maps a point.
    #[must_use]
    pub fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        (
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        )
    }

    /// Reads six numbers (a `cm` operand list or a `/Matrix` array).
    #[must_use]
    pub fn from_numbers(items: &[Object<'_>]) -> Option<Self> {
        if items.len() != 6 {
            return None;
        }
        let mut v = [0.0_f64; 6];
        for (slot, item) in v.iter_mut().zip(items) {
            *slot = item.as_f64().ok().filter(|n| n.is_finite())?;
        }
        Some(Self {
            a: v[0],
            b: v[1],
            c: v[2],
            d: v[3],
            e: v[4],
            f: v[5],
        })
    }

    /// Appends `a b c d e f cm` to content-stream bytes.
    pub(crate) fn push_cm(&self, out: &mut Vec<u8>) {
        for value in [self.a, self.b, self.c, self.d, self.e, self.f] {
            push_number(out, value);
        }
        out.extend_from_slice(b"cm\n");
    }

    /// The six numbers as a PDF array.
    #[must_use]
    pub fn to_object(&self) -> Object<'static> {
        Object::Array(
            [self.a, self.b, self.c, self.d, self.e, self.f]
                .iter()
                .map(|&v| number(v))
                .collect(),
        )
    }
}

/// Common paper sizes in points (width, height), portrait.
pub mod paper {
    /// ISO A3: 297 x 420 mm.
    pub const A3: (f64, f64) = (841.89, 1190.55);
    /// ISO A4: 210 x 297 mm.
    pub const A4: (f64, f64) = (595.28, 841.89);
    /// ISO A5: 148 x 210 mm.
    pub const A5: (f64, f64) = (419.53, 595.28);
    /// US Letter: 8.5 x 11 in.
    pub const LETTER: (f64, f64) = (612.0, 792.0);
    /// US Legal: 8.5 x 14 in.
    pub const LEGAL: (f64, f64) = (612.0, 1008.0);
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn matrix_composition() {
        let m = Matrix::scale(2.0, 3.0).then(&Matrix::translate(10.0, 20.0));
        assert_eq!(m.apply(1.0, 1.0), (12.0, 23.0));
        let r = Matrix::rotate_degrees(90.0);
        let (x, y) = r.apply(1.0, 0.0);
        assert!(x.abs() < 1e-12 && (y - 1.0).abs() < 1e-12);
        let rect = Rect::new(0.0, 0.0, 10.0, 20.0).transform(&r);
        assert!((rect.x0 + 20.0).abs() < 1e-9 && (rect.y1 - 10.0).abs() < 1e-9);
    }

    #[test]
    fn rect_ops_and_numbers() {
        let a = Rect::new(10.0, 10.0, 0.0, 0.0);
        assert_eq!(a, Rect::new(0.0, 0.0, 10.0, 10.0));
        let b = Rect::new(5.0, 5.0, 15.0, 15.0);
        assert_eq!(a.intersection(&b), Some(Rect::new(5.0, 5.0, 10.0, 10.0)));
        assert!(!a.intersects(&Rect::new(10.0, 0.0, 20.0, 10.0)));
        assert_eq!(number(3.0), Object::Integer(3));
        assert_eq!(number(0.123_456), Object::Real(0.1235));
        let mut out = Vec::new();
        push_number(&mut out, -0.000_01);
        push_number(&mut out, 1e300);
        push_number(&mut out, f64::NAN);
        assert!(!out.contains(&b'e'));
        let mut out = Vec::new();
        for value in [
            0.0, -0.0, 12.0, -3.5, 0.123_456, 1.000_04, 1.000_06, -0.000_01, 595.276,
        ] {
            push_number(&mut out, value);
        }
        assert_eq!(out, b"0 0 12 -3.5 0.1235 1 1.0001 0 595.276 ");
        assert!(!Rect::new(0.0, 0.0, 0.0, 5.0).is_usable());
    }
}
