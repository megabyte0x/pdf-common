//! Blend modes and row compositing (ISO 32000-2 §11.3.5 and §11.3.7).
//!
//! Pixels are premultiplied. With source `s` (alpha `as`) and backdrop `d`
//! (alpha `ad`), every mode composites as
//!
//! `result = s·(1 − ad) + d·(1 − as) + as·ad·B(d/ad, s/as)`,
//! `alpha  = as + ad − as·ad`,
//!
//! where `B` is the blend function of the mode on straight colours. Shape
//! and opacity (coverage, constant alpha, masks) scale the source before
//! compositing. For several modes `as·ad·B` has a closed premultiplied
//! form (Multiply is `s·d`), which avoids divisions.

use crate::composite;

/// A PDF blend mode (ISO 32000-2 Tables 134 and 135).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BlendMode {
    /// Source over (PDF `Normal` and `Compatible`).
    #[default]
    Normal,
    /// `B = cb·cs`.
    Multiply,
    /// `B = cb + cs − cb·cs`.
    Screen,
    /// Hard light with source and backdrop swapped.
    Overlay,
    /// `B = min(cb, cs)`.
    Darken,
    /// `B = max(cb, cs)`.
    Lighten,
    /// Brightens the backdrop towards the source.
    ColorDodge,
    /// Darkens the backdrop towards the source.
    ColorBurn,
    /// Multiply or screen depending on the source.
    HardLight,
    /// Darken or lighten depending on the source.
    SoftLight,
    /// `B = |cb − cs|`.
    Difference,
    /// `B = cb + cs − 2·cb·cs`.
    Exclusion,
    /// Hue of the source, saturation and luminosity of the backdrop.
    Hue,
    /// Saturation of the source, hue and luminosity of the backdrop.
    Saturation,
    /// Hue and saturation of the source, luminosity of the backdrop.
    Color,
    /// Luminosity of the source, hue and saturation of the backdrop.
    Luminosity,
}

impl BlendMode {
    /// Every mode, separable ones first.
    pub const ALL: [BlendMode; 16] = [
        BlendMode::Normal,
        BlendMode::Multiply,
        BlendMode::Screen,
        BlendMode::Overlay,
        BlendMode::Darken,
        BlendMode::Lighten,
        BlendMode::ColorDodge,
        BlendMode::ColorBurn,
        BlendMode::HardLight,
        BlendMode::SoftLight,
        BlendMode::Difference,
        BlendMode::Exclusion,
        BlendMode::Hue,
        BlendMode::Saturation,
        BlendMode::Color,
        BlendMode::Luminosity,
    ];

    /// True for the modes that blend each colour component on its own.
    #[must_use]
    pub fn is_separable(self) -> bool {
        !matches!(
            self,
            BlendMode::Hue | BlendMode::Saturation | BlendMode::Color | BlendMode::Luminosity
        )
    }

    /// The mode for a PDF name such as `Multiply` (without the slash);
    /// `Compatible` maps to Normal, unknown names to `None`.
    #[must_use]
    pub fn from_pdf_name(name: &[u8]) -> Option<BlendMode> {
        Some(match name {
            b"Normal" | b"Compatible" => BlendMode::Normal,
            b"Multiply" => BlendMode::Multiply,
            b"Screen" => BlendMode::Screen,
            b"Overlay" => BlendMode::Overlay,
            b"Darken" => BlendMode::Darken,
            b"Lighten" => BlendMode::Lighten,
            b"ColorDodge" => BlendMode::ColorDodge,
            b"ColorBurn" => BlendMode::ColorBurn,
            b"HardLight" => BlendMode::HardLight,
            b"SoftLight" => BlendMode::SoftLight,
            b"Difference" => BlendMode::Difference,
            b"Exclusion" => BlendMode::Exclusion,
            b"Hue" => BlendMode::Hue,
            b"Saturation" => BlendMode::Saturation,
            b"Color" => BlendMode::Color,
            b"Luminosity" => BlendMode::Luminosity,
            _ => return None,
        })
    }
}

/// Coverage for a run of pixels.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Cov<'a> {
    /// The same coverage for every pixel.
    Const(u8),
    /// One coverage per pixel.
    Row(&'a [u8]),
}

impl Cov<'_> {
    /// The coverage of the pixels after the first `n`.
    #[inline]
    pub(crate) fn skip(self, n: usize) -> Self {
        match self {
            Self::Const(c) => Self::Const(c),
            Self::Row(row) => Self::Row(&row[n..]),
        }
    }
}

const INV255: f32 = 1.0 / 255.0;

/// Blends a row with any mode. `src` is `None` for a solid colour given in
/// `solid`.
pub(crate) fn blend_row(
    dst: &mut [[u8; 4]],
    src: Option<&[[u8; 4]]>,
    solid: [u8; 4],
    cov: Cov<'_>,
    mode: BlendMode,
) {
    match (mode, src) {
        (BlendMode::Normal, Some(s)) => composite::over_row(dst, s, cov),
        (BlendMode::Normal, None) => composite::over_solid(dst, solid, cov),
        _ => composite::blend_row_soa(dst, src, solid, cov, mode),
    }
}

/// `as·ad·HardLight(cb, cs)` in premultiplied form.
#[inline]
fn hard_light_premul(s: f32, sa: f32, d: f32, da: f32) -> f32 {
    if 2.0 * s <= sa {
        2.0 * s * d
    } else {
        sa * da - 2.0 * (da - d) * (sa - s)
    }
}

/// `as·ad·B(cb, cs)` for a blend function on straight colours.
#[inline]
fn straight(s: f32, sa: f32, d: f32, da: f32, f: fn(f32, f32) -> f32) -> f32 {
    if sa <= 0.0 || da <= 0.0 {
        return 0.0;
    }
    sa * da * f(d / da, s / sa)
}

fn color_dodge(cb: f32, cs: f32) -> f32 {
    if cb <= 0.0 {
        0.0
    } else if cs >= 1.0 {
        1.0
    } else {
        (cb / (1.0 - cs)).min(1.0)
    }
}

fn color_burn(cb: f32, cs: f32) -> f32 {
    if cb >= 1.0 {
        1.0
    } else if cs <= 0.0 {
        0.0
    } else {
        1.0 - ((1.0 - cb) / cs).min(1.0)
    }
}

fn soft_light(cb: f32, cs: f32) -> f32 {
    if cs <= 0.5 {
        cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb)
    } else {
        let d = if cb <= 0.25 {
            ((16.0 * cb - 12.0) * cb + 4.0) * cb
        } else {
            cb.sqrt()
        };
        cb + (2.0 * cs - 1.0) * (d - cb)
    }
}

#[inline]
fn to_f32(p: [u8; 4], scale: f32) -> [f32; 4] {
    [
        f32::from(p[0]) * scale,
        f32::from(p[1]) * scale,
        f32::from(p[2]) * scale,
        f32::from(p[3]) * scale,
    ]
}

#[inline]
fn store(out: [f32; 4]) -> [u8; 4] {
    let a = (out[3] * 255.0 + 0.5).clamp(0.0, 255.0);
    let q = |v: f32| (v * 255.0 + 0.5).max(0.0).min(a) as u8;
    [q(out[0]), q(out[1]), q(out[2]), a as u8]
}

#[inline]
fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

fn clip_color(c: [f32; 3]) -> [f32; 3] {
    let l = lum(c);
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    let mut out = c;
    if n < 0.0 && l - n > 1e-9 {
        out = out.map(|v| l + (v - l) * l / (l - n));
    }
    if x > 1.0 && x - l > 1e-9 {
        out = out.map(|v| l + (v - l) * (1.0 - l) / (x - l));
    }
    out
}

fn set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - lum(c);
    clip_color([c[0] + d, c[1] + d, c[2] + d])
}

fn sat(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

fn set_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    let max = c[0].max(c[1]).max(c[2]);
    let min = c[0].min(c[1]).min(c[2]);
    if max - min <= 0.0 {
        return [0.0; 3];
    }
    c.map(|v| (v - min) * s / (max - min))
}

/// The non-separable blend function on straight colours.
pub(crate) fn non_separable(mode: BlendMode, cb: [f32; 3], cs: [f32; 3]) -> [f32; 3] {
    match mode {
        BlendMode::Hue => set_lum(set_sat(cs, sat(cb)), lum(cb)),
        BlendMode::Saturation => set_lum(set_sat(cb, sat(cs)), lum(cb)),
        BlendMode::Color => set_lum(cs, lum(cb)),
        _ => set_lum(cb, lum(cs)),
    }
}

/// Composites premultiplied float pixels with a non-separable mode.
pub(crate) fn composite_non_separable(s: [f32; 4], b: [f32; 4], mode: BlendMode) -> [f32; 4] {
    let (sa, da) = (s[3], b[3]);
    let mut out = [0.0f32; 4];
    let blended = if sa > 0.0 && da > 0.0 {
        let cs = [s[0] / sa, s[1] / sa, s[2] / sa];
        let cb = [b[0] / da, b[1] / da, b[2] / da];
        non_separable(mode, cb, cs)
    } else {
        [0.0; 3]
    };
    for k in 0..3 {
        out[k] = s[k] * (1.0 - da) + b[k] * (1.0 - sa) + sa * da * blended[k];
    }
    out[3] = sa + da - sa * da;
    out
}

/// Composites premultiplied float pixels with any mode (slow path used by
/// groups and knockout).
pub(crate) fn composite_f32(s: [f32; 4], b: [f32; 4], mode: BlendMode) -> [f32; 4] {
    if !mode.is_separable() {
        return composite_non_separable(s, b, mode);
    }
    let (sa, da) = (s[3], b[3]);
    let term = |sk: f32, dk: f32| -> f32 {
        match mode {
            BlendMode::Normal => sk * da,
            BlendMode::Multiply => sk * dk,
            BlendMode::Screen => sk * da + dk * sa - sk * dk,
            BlendMode::Overlay => hard_light_premul(dk, da, sk, sa),
            BlendMode::HardLight => hard_light_premul(sk, sa, dk, da),
            BlendMode::Darken => (sk * da).min(dk * sa),
            BlendMode::Lighten => (sk * da).max(dk * sa),
            BlendMode::Difference => (sk * da - dk * sa).abs(),
            BlendMode::Exclusion => sk * da + dk * sa - 2.0 * sk * dk,
            BlendMode::ColorDodge => straight(sk, sa, dk, da, color_dodge),
            BlendMode::ColorBurn => straight(sk, sa, dk, da, color_burn),
            _ => straight(sk, sa, dk, da, soft_light),
        }
    };
    let mut out = [0.0f32; 4];
    for k in 0..3 {
        out[k] = s[k] * (1.0 - da) + b[k] * (1.0 - sa) + term(s[k], b[k]);
    }
    out[3] = sa + da - sa * da;
    out
}

/// Converts a premultiplied 8-bit pixel to floats in `0..=1`.
#[inline]
pub(crate) fn px_to_f32(p: [u8; 4]) -> [f32; 4] {
    to_f32(p, INV255)
}

/// Converts premultiplied floats back to 8 bits (clamped to the alpha).
#[inline]
pub(crate) fn px_from_f32(p: [f32; 4]) -> [u8; 4] {
    store(p)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::float_cmp)]
mod tests {
    use super::*;

    fn one(mode: BlendMode, s: [u8; 4], d: [u8; 4]) -> [u8; 4] {
        let mut dst = [d];
        blend_row(&mut dst, None, s, Cov::Const(255), mode);
        dst[0]
    }

    #[test]
    fn normal_over() {
        assert_eq!(
            one(BlendMode::Normal, [255, 0, 0, 255], [0, 0, 255, 255]),
            [255, 0, 0, 255]
        );
        assert_eq!(
            one(BlendMode::Normal, [128, 0, 0, 128], [0, 0, 255, 255]),
            [128, 0, 127, 255]
        );
        let mut dst = [[0, 0, 255, 255]];
        blend_row(
            &mut dst,
            None,
            [255, 0, 0, 255],
            Cov::Row(&[128]),
            BlendMode::Normal,
        );
        assert_eq!(dst[0], [128, 0, 127, 255]);
    }

    #[test]
    fn separable_modes_on_opaque_colours() {
        let s = [204, 102, 51, 255]; // (0.8, 0.4, 0.2)
        let d = [51, 153, 255, 255]; // (0.2, 0.6, 1.0)
        assert_eq!(one(BlendMode::Multiply, s, d), [41, 61, 51, 255]);
        assert_eq!(one(BlendMode::Screen, s, d), [214, 194, 255, 255]);
        assert_eq!(one(BlendMode::Darken, s, d), [51, 102, 51, 255]);
        assert_eq!(one(BlendMode::Lighten, s, d), [204, 153, 255, 255]);
        assert_eq!(one(BlendMode::Difference, s, d), [153, 51, 204, 255]);
        assert_eq!(one(BlendMode::Exclusion, s, d), [173, 133, 204, 255]);
        // HardLight with cs = 0.8 > 0.5: screen(cb, 0.6) = 0.2 + 0.6 - 0.12 = 0.68.
        assert_eq!(one(BlendMode::HardLight, s, d)[0], 173);
        // Overlay(cb = 0.2, cs = 0.8) = multiply(0.8, 0.4) = 0.32.
        assert_eq!(one(BlendMode::Overlay, s, d)[0], 82);
        // ColorDodge(0.2, 0.8) = min(1, 0.2 / 0.2) = 1.
        assert_eq!(one(BlendMode::ColorDodge, s, d)[0], 255);
        // ColorBurn(1.0, 0.2) = 1.
        assert_eq!(one(BlendMode::ColorBurn, s, d)[2], 255);
        // SoftLight(cb = 1.0, cs = 0.2) = 1 − 0.6·1·0 = 1.
        assert_eq!(one(BlendMode::SoftLight, s, d)[2], 255);
    }

    #[test]
    fn modes_with_transparent_backdrop_return_source() {
        for mode in BlendMode::ALL {
            let out = one(mode, [100, 50, 25, 200], [0, 0, 0, 0]);
            assert_eq!(out, [100, 50, 25, 200], "{mode:?}");
            let out = one(mode, [0, 0, 0, 0], [10, 20, 30, 40]);
            assert_eq!(out, [10, 20, 30, 40], "{mode:?}");
        }
    }

    #[test]
    fn non_separable_modes() {
        let red = [255, 0, 0, 255];
        let gray = [128, 128, 128, 255];
        // Luminosity of grey on red: red hue with grey's luminosity.
        let out = one(BlendMode::Luminosity, gray, red);
        let l =
            (0.3 * f32::from(out[0]) + 0.59 * f32::from(out[1]) + 0.11 * f32::from(out[2])) / 255.0;
        assert!((l - 128.0 / 255.0).abs() < 0.01, "{out:?}");
        // Saturation of grey (zero) leaves a grey with red's luminosity.
        let out = one(BlendMode::Saturation, gray, red);
        assert!(
            out[0].abs_diff(out[1]) <= 1 && out[1].abs_diff(out[2]) <= 1,
            "{out:?}"
        );
        assert_eq!(one(BlendMode::Color, red, gray)[3], 255);
        assert_eq!(one(BlendMode::Hue, red, gray), [128, 128, 128, 255]);
        for m in BlendMode::ALL {
            assert_eq!(
                BlendMode::from_pdf_name(format!("{m:?}").as_bytes()),
                Some(m)
            );
            let f = composite_f32(px_to_f32([10, 20, 30, 40]), px_to_f32([90, 60, 30, 200]), m);
            let mut dst = [[90, 60, 30, 200]];
            blend_row(&mut dst, None, [10, 20, 30, 40], Cov::Const(255), m);
            let g = px_from_f32(f);
            for k in 0..4 {
                assert!((i32::from(g[k]) - i32::from(dst[0][k])).abs() <= 1, "{m:?}");
            }
        }
        assert_eq!(BlendMode::from_pdf_name(b"Bogus"), None);
    }
}
