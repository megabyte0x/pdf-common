//! Lengths and positions. `DrawingML` measures in English Metric Units
//! (ECMA-376 Part 1, 20.1.2.1): 914 400 EMU per inch, 12 700 per point and
//! 360 000 per centimetre.

/// EMU in one inch.
pub const EMU_PER_INCH: i64 = 914_400;
/// EMU in one typographic point (1/72 inch).
pub const EMU_PER_POINT: i64 = 12_700;
/// EMU in one centimetre.
pub const EMU_PER_CM: i64 = 360_000;

const _: () = assert!(EMU_PER_POINT * 72 == EMU_PER_INCH);
const _: () = assert!(EMU_PER_CM * 254 == EMU_PER_INCH * 100);

/// Largest magnitude written for a coordinate. Real slides are at most
/// 56 inches; anything beyond the 32-bit range is clamped so that every
/// consumer can store it.
pub(crate) const COORD_MAX: i64 = i32::MAX as i64;

/// Converts a floating-point EMU value to an integer, rounding and clamping
/// to the coordinate range; NaN becomes 0.
pub(crate) fn emu_from_f64(value: f64) -> i64 {
    if value.is_nan() {
        return 0;
    }
    let clamped = value.round().clamp(-(COORD_MAX as f64), COORD_MAX as f64);
    clamped as i64
}

/// A length on the slide: an absolute size, or a percentage of the slide's
/// width (for x and widths) or height (for y and heights).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Length {
    /// English Metric Units.
    Emu(i64),
    /// Percent of the slide dimension along the same axis.
    Percent(f64),
}

impl Default for Length {
    fn default() -> Self {
        Self::Emu(0)
    }
}

impl Length {
    /// Inches.
    #[must_use]
    pub fn inches(value: f64) -> Self {
        Self::Emu(emu_from_f64(value * EMU_PER_INCH as f64))
    }

    /// Typographic points.
    #[must_use]
    pub fn points(value: f64) -> Self {
        Self::Emu(emu_from_f64(value * EMU_PER_POINT as f64))
    }

    /// Centimetres.
    #[must_use]
    pub fn cm(value: f64) -> Self {
        Self::Emu(emu_from_f64(value * EMU_PER_CM as f64))
    }

    /// EMU.
    #[must_use]
    pub fn emu(value: i64) -> Self {
        Self::Emu(value.clamp(-COORD_MAX, COORD_MAX))
    }

    /// Percent of the slide's width or height.
    #[must_use]
    pub fn percent(value: f64) -> Self {
        Self::Percent(value)
    }

    /// The length in EMU, with percentages taken of `axis_emu`.
    #[must_use]
    pub fn to_emu(self, axis_emu: i64) -> i64 {
        match self {
            Self::Emu(v) => v.clamp(-COORD_MAX, COORD_MAX),
            Self::Percent(p) => emu_from_f64(p / 100.0 * axis_emu as f64),
        }
    }
}

/// A rectangle on the slide: top-left corner and size.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    /// Distance from the slide's left edge.
    pub x: Length,
    /// Distance from the slide's top edge.
    pub y: Length,
    /// Width.
    pub w: Length,
    /// Height.
    pub h: Length,
}

impl Rect {
    /// A rectangle from four lengths.
    #[must_use]
    pub fn new(x: Length, y: Length, w: Length, h: Length) -> Self {
        Self { x, y, w, h }
    }

    /// A rectangle in inches.
    #[must_use]
    pub fn inches(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self::new(
            Length::inches(x),
            Length::inches(y),
            Length::inches(w),
            Length::inches(h),
        )
    }

    /// A rectangle in EMU.
    #[must_use]
    pub fn emu(x: i64, y: i64, w: i64, h: i64) -> Self {
        Self::new(
            Length::emu(x),
            Length::emu(y),
            Length::emu(w),
            Length::emu(h),
        )
    }

    /// A rectangle in percent of the slide's size.
    #[must_use]
    pub fn percent(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self::new(
            Length::percent(x),
            Length::percent(y),
            Length::percent(w),
            Length::percent(h),
        )
    }

    /// Resolves against a slide of the given size; negative sizes become 0.
    pub(crate) fn resolve(&self, width_emu: i64, height_emu: i64) -> Frame {
        Frame {
            x: self.x.to_emu(width_emu),
            y: self.y.to_emu(height_emu),
            w: self.w.to_emu(width_emu).max(0),
            h: self.h.to_emu(height_emu).max(0),
        }
    }
}

/// A resolved rectangle in EMU, with non-negative width and height.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Frame {
    pub(crate) x: i64,
    pub(crate) y: i64,
    pub(crate) w: i64,
    pub(crate) h: i64,
}

/// Converts points to hundredths of a point (font sizes, spacing), clamped
/// to `min..=max`.
pub(crate) fn centipoints(points: f64, min: i64, max: i64) -> i64 {
    debug_assert!(min <= max);
    emu_from_f64(points * 100.0).clamp(min, max)
}

/// Converts degrees to `DrawingML`'s 60 000ths of a degree, normalised to
/// `0..360` degrees.
pub(crate) fn angle_60k(degrees: f64) -> i64 {
    if !degrees.is_finite() {
        return 0;
    }
    let normalised = degrees.rem_euclid(360.0);
    let value = emu_from_f64(normalised * 60_000.0);
    // Rounding can land exactly on 360°.
    if value >= 21_600_000 { 0 } else { value }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversions() {
        assert_eq!(Length::inches(1.0), Length::Emu(914_400));
        assert_eq!(Length::points(1.0), Length::Emu(12_700));
        assert_eq!(Length::cm(2.54), Length::Emu(914_400));
        assert_eq!(Length::percent(50.0).to_emu(1000), 500);
        assert_eq!(Length::inches(f64::NAN).to_emu(10), 0);
        assert_eq!(Length::inches(f64::INFINITY).to_emu(10), COORD_MAX);
        assert_eq!(Length::emu(i64::MIN).to_emu(10), -COORD_MAX);
    }

    #[test]
    fn rect_resolution_clamps_negative_sizes() {
        let f = Rect::inches(1.0, 2.0, -3.0, 4.0).resolve(100, 100);
        assert_eq!(f.w, 0);
        assert_eq!(f.h, 4 * 914_400);
        let p = Rect::percent(10.0, 20.0, 50.0, 50.0).resolve(1000, 2000);
        assert_eq!((p.x, p.y, p.w, p.h), (100, 400, 500, 1000));
    }

    #[test]
    fn angles_normalise() {
        assert_eq!(angle_60k(90.0), 5_400_000);
        assert_eq!(angle_60k(-90.0), 16_200_000);
        assert_eq!(angle_60k(360.0), 0);
        assert_eq!(angle_60k(f64::NAN), 0);
        assert_eq!(angle_60k(359.999_999_9), 0);
    }
}
