//! Colours and the PDF device colour spaces (ISO 32000-2 §8.6.4 and
//! §10.4).

/// A colour with straight (not premultiplied) components in `0.0..=1.0`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    /// Red.
    pub r: f32,
    /// Green.
    pub g: f32,
    /// Blue.
    pub b: f32,
    /// Alpha (opacity).
    pub a: f32,
}

impl Color {
    /// Opaque black.
    pub const BLACK: Color = Color::new_unchecked(0.0, 0.0, 0.0, 1.0);
    /// Opaque white.
    pub const WHITE: Color = Color::new_unchecked(1.0, 1.0, 1.0, 1.0);
    /// Fully transparent black.
    pub const TRANSPARENT: Color = Color::new_unchecked(0.0, 0.0, 0.0, 0.0);

    const fn new_unchecked(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// A colour from straight components; each is clamped to `0..=1` and
    /// NaN becomes 0.
    #[must_use]
    pub fn from_rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self {
            r: unit(r),
            g: unit(g),
            b: unit(b),
            a: unit(a),
        }
    }

    /// An opaque colour from straight components.
    #[must_use]
    pub fn from_rgb(r: f32, g: f32, b: f32) -> Self {
        Self::from_rgba(r, g, b, 1.0)
    }

    /// A colour from 8-bit straight components.
    #[must_use]
    pub fn from_rgba8(r: u8, g: u8, b: u8, a: u8) -> Self {
        let f = |v: u8| f32::from(v) / 255.0;
        Self::new_unchecked(f(r), f(g), f(b), f(a))
    }

    /// `DeviceGray`: an opaque grey.
    #[must_use]
    pub fn from_gray(gray: f32) -> Self {
        let [r, g, b] = gray_to_rgb(gray);
        Self::from_rgb(r, g, b)
    }

    /// `DeviceCMYK` through [`cmyk_to_rgb`].
    #[must_use]
    pub fn from_cmyk(c: f32, m: f32, y: f32, k: f32) -> Self {
        let [r, g, b] = cmyk_to_rgb(c, m, y, k);
        Self::from_rgb(r, g, b)
    }

    /// The colour with its alpha multiplied by `factor` (clamped).
    #[must_use]
    pub fn with_alpha_scaled(self, factor: f32) -> Self {
        Self {
            a: unit(self.a * factor),
            ..self
        }
    }

    /// Premultiplied 8-bit RGBA.
    #[must_use]
    pub fn to_premultiplied_rgba8(self) -> [u8; 4] {
        let a = unit(self.a);
        let q = |v: f32| (unit(v) * a * 255.0 + 0.5) as u8;
        [q(self.r), q(self.g), q(self.b), (a * 255.0 + 0.5) as u8]
    }

    /// Straight 8-bit RGBA.
    #[must_use]
    pub fn to_rgba8(self) -> [u8; 4] {
        let q = |v: f32| (unit(v) * 255.0 + 0.5) as u8;
        [q(self.r), q(self.g), q(self.b), q(self.a)]
    }
}

/// Clamps to `0..=1`, mapping NaN to 0.
#[inline]
pub(crate) fn unit(v: f32) -> f32 {
    if v >= 1.0 {
        1.0
    } else if v > 0.0 {
        v
    } else {
        0.0
    }
}

/// `DeviceGray` to RGB (ISO 32000-2 §10.4.2.2): each component equals the
/// grey level.
#[must_use]
pub fn gray_to_rgb(gray: f32) -> [f32; 3] {
    let g = unit(gray);
    [g, g, g]
}

/// `DeviceCMYK` to RGB by the formula of ISO 32000-2 §10.4.2.4:
/// `red = 1 − min(1, C + K)` and likewise for green (M) and blue (Y).
/// Fast but harsh: mid tones come out too dark and saturated.
#[must_use]
pub fn cmyk_to_rgb_naive(c: f32, m: f32, y: f32, k: f32) -> [f32; 3] {
    let k = unit(k);
    [
        1.0 - (unit(c) + k).min(1.0),
        1.0 - (unit(m) + k).min(1.0),
        1.0 - (unit(y) + k).min(1.0),
    ]
}

/// Approximate sRGB colours of solid process inks on white coated paper,
/// as transmittances in linear light.
const INK_CYAN: [f32; 3] = [0.0, 0.423, 0.863];
const INK_MAGENTA: [f32; 3] = [0.838, 0.0, 0.262];
const INK_YELLOW: [f32; 3] = [1.0, 0.888, 0.0];
const INK_BLACK: [f32; 3] = [0.0168, 0.0137, 0.0144];
/// Mid-tone dot gain: a nominal 50% tint prints as 57.5%.
const DOT_GAIN: f32 = 0.3;

/// `DeviceCMYK` to sRGB with a simple subtractive printing model, which
/// looks much closer to a press proof than [`cmyk_to_rgb_naive`].
///
/// Each ink is a filter with an approximate linear-light transmittance per
/// channel (solid cyan ≈ sRGB (0, 0.68, 0.94), magenta ≈ (0.93, 0, 0.55),
/// yellow ≈ (1, 0.95, 0), black ≈ (0.14, 0.12, 0.13)). A tint `t` covers a
/// fraction `t·(1 + g·(1 − t))` of the area (dot gain `g`), the
/// transmittance of the inks is multiplied, and the result is encoded with
/// the sRGB transfer curve. It is not an ICC transform.
#[must_use]
pub fn cmyk_to_rgb(c: f32, m: f32, y: f32, k: f32) -> [f32; 3] {
    let gain = |t: f32| {
        let t = unit(t);
        t * (1.0 + DOT_GAIN * (1.0 - t))
    };
    let inks = [
        (gain(c), INK_CYAN),
        (gain(m), INK_MAGENTA),
        (gain(y), INK_YELLOW),
        (gain(k), INK_BLACK),
    ];
    let mut out = [1.0f32; 3];
    for (tint, ink) in inks {
        for (channel, transmittance) in out.iter_mut().zip(ink) {
            *channel *= 1.0 - tint * (1.0 - transmittance);
        }
    }
    out.map(linear_to_srgb)
}

/// The sRGB transfer function (IEC 61966-2-1), linear light to encoded.
#[must_use]
pub fn linear_to_srgb(v: f32) -> f32 {
    let v = unit(v);
    if v <= 0.003_130_8 {
        v * 12.92
    } else if v >= 1.0 {
        1.0
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

/// The inverse sRGB transfer function, encoded to linear light.
#[must_use]
pub fn srgb_to_linear(v: f32) -> f32 {
    let v = unit(v);
    if v <= 0.040_45 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::float_cmp)]
mod tests {
    use super::*;

    #[test]
    fn device_spaces() {
        assert_eq!(gray_to_rgb(0.25), [0.25; 3]);
        assert_eq!(cmyk_to_rgb_naive(0.0, 0.0, 0.0, 0.0), [1.0; 3]);
        let naive = cmyk_to_rgb_naive(0.5, 0.2, 0.9, 0.3);
        for (v, want) in naive.iter().zip([0.2, 0.5, 0.0]) {
            assert!((v - want).abs() < 1e-6, "{naive:?}");
        }
        assert_eq!(cmyk_to_rgb(0.0, 0.0, 0.0, 0.0), [1.0; 3]);
        let black = cmyk_to_rgb(0.0, 0.0, 0.0, 1.0);
        assert!(black.iter().all(|&v| v > 0.08 && v < 0.2), "{black:?}");
        let cyan = cmyk_to_rgb(1.0, 0.0, 0.0, 0.0);
        assert!(cyan[0] < 0.05 && cyan[1] > 0.6 && cyan[2] > 0.9, "{cyan:?}");
        let mid = cmyk_to_rgb(0.5, 0.0, 0.0, 0.0)[0];
        assert!(mid > 0.5 && mid < 0.75, "{mid}");
        assert_eq!(cmyk_to_rgb(f32::NAN, 0.0, 0.0, 0.0), [1.0; 3]);
        for v in [f32::NAN, -1.0, 2.0, f32::INFINITY] {
            for c in [cmyk_to_rgb(v, v, v, v), cmyk_to_rgb_naive(v, v, v, v)] {
                assert!(c.iter().all(|x| (0.0..=1.0).contains(x)), "{c:?}");
            }
        }
    }

    #[test]
    fn colour_conversions() {
        let c = Color::from_rgba(1.0, 0.5, f32::NAN, 0.5);
        assert_eq!(c.to_premultiplied_rgba8(), [128, 64, 0, 128]);
        assert_eq!(c.to_rgba8(), [255, 128, 0, 128]);
        assert_eq!(
            Color::from_rgba8(255, 0, 0, 255),
            Color::from_rgb(1.0, 0.0, 0.0)
        );
        for i in 0..=255u8 {
            let v = f32::from(i) / 255.0;
            assert!((srgb_to_linear(linear_to_srgb(v)) - v).abs() < 1e-5);
        }
    }
}
