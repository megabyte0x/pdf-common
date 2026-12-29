//! Compositing rows of pixels.
use crate::color::Rgb;
use crate::list::{Blend, Px};

fn soft(cb: f32, cs: f32) -> f32 {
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
fn lum(c: Rgb) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}
fn sat(c: Rgb) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}
fn set_lum(c: Rgb, l: f32) -> Rgb {
    let d = l - lum(c);
    let c = c.map(|v| v + d);
    let l = lum(c);
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    let mut c = c;
    if n < 0.0 && l > n {
        c = c.map(|v| l + (v - l) * l / (l - n));
    }
    if x > 1.0 && x > l {
        c = c.map(|v| l + (v - l) * (1.0 - l) / (x - l));
    }
    c
}
fn set_sat(c: Rgb, s: f32) -> Rgb {
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    if x > n {
        c.map(|v| (v - n) * s / (x - n))
    } else {
        [0.0; 3]
    }
}

/// The blend function on plain (not premultiplied) colors.
pub(crate) fn mix(mode: Blend, b: Rgb, s: Rgb) -> Rgb {
    let each = |f: fn(f32, f32) -> f32| [f(b[0], s[0]), f(b[1], s[1]), f(b[2], s[2])];
    match mode {
        Blend::Normal => s,
        Blend::Multiply => each(|b, s| b * s),
        Blend::Screen => each(|b, s| b + s - b * s),
        Blend::Overlay => each(|b, s| {
            if b <= 0.5 {
                2.0 * b * s
            } else {
                1.0 - 2.0 * (1.0 - b) * (1.0 - s)
            }
        }),
        Blend::Darken => each(f32::min),
        Blend::Lighten => each(f32::max),
        Blend::ColorDodge => each(|b, s| {
            if b <= 0.0 {
                0.0
            } else if s >= 1.0 {
                1.0
            } else {
                (b / (1.0 - s)).min(1.0)
            }
        }),
        Blend::ColorBurn => each(|b, s| {
            if b >= 1.0 {
                1.0
            } else if s <= 0.0 {
                0.0
            } else {
                1.0 - ((1.0 - b) / s).min(1.0)
            }
        }),
        Blend::HardLight => each(|b, s| {
            if s <= 0.5 {
                2.0 * b * s
            } else {
                1.0 - 2.0 * (1.0 - b) * (1.0 - s)
            }
        }),
        Blend::SoftLight => each(soft),
        Blend::Difference => each(|b, s| (b - s).abs()),
        Blend::Exclusion => each(|b, s| b + s - 2.0 * b * s),
        Blend::Hue => set_lum(set_sat(s, sat(b)), lum(b)),
        Blend::Saturation => set_lum(set_sat(b, sat(s)), lum(b)),
        Blend::Color => set_lum(s, lum(b)),
        Blend::Luminosity => set_lum(b, lum(s)),
    }
}

#[inline]
fn plain(p: Px) -> Rgb {
    if p[3] <= 0.0 {
        return [0.0; 3];
    }
    let k = 1.0 / p[3];
    [
        (p[0] * k).min(1.0),
        (p[1] * k).min(1.0),
        (p[2] * k).min(1.0),
    ]
}

/// One color over a row, by coverage.
#[inline]
pub(crate) fn solid(dst: &mut [Px], cov: &[f32], c: Rgb, alpha: f32) {
    let s = [c[0], c[1], c[2], 1.0];
    for (d, &a) in dst.iter_mut().zip(cov) {
        let a = a * alpha;
        for k in 0..4 {
            d[k] += (s[k] - d[k]) * a;
        }
    }
}

/// Premultiplied colors over a row, by coverage.
#[inline]
pub(crate) fn over(dst: &mut [Px], cov: &[f32], src: &[Px], alpha: f32) {
    for ((d, &a), s) in dst.iter_mut().zip(cov).zip(src) {
        let a = a * alpha;
        let keep = 1.0 - s[3] * a;
        for k in 0..4 {
            d[k] = d[k] * keep + s[k] * a;
        }
    }
}

/// The source of the general case below, for one pixel.
#[derive(Clone, Copy)]
pub(crate) struct Source {
    /// Premultiplied by its own alpha, which includes the coverage.
    pub(crate) px: Px,
    /// The part of the pixel the shape covers.
    pub(crate) shape: f32,
}

/// Blends one pixel with what is under it.
#[inline]
pub(crate) fn blended(d: Px, s: Px, mode: Blend) -> Px {
    if s[3] <= 0.0 {
        return d;
    }
    let (ab, a) = (d[3], s[3]);
    let cs = plain(s);
    let m = mix(mode, plain(d), cs);
    let mut out = [0.0; 4];
    for k in 0..3 {
        out[k] = d[k] * (1.0 - a) + a * ((1.0 - ab) * cs[k] + ab * m[k]);
    }
    out[3] = ab + a - ab * a;
    out
}

/// Replaces, within a knockout group, what earlier elements left.
#[inline]
pub(crate) fn knocked(d: Px, back: Px, s: Source, mode: Blend) -> Px {
    let f = s.shape;
    if f <= 0.0 {
        return d;
    }
    // The element over the group's first backdrop, at full shape.
    let q = [0, 1, 2, 3].map(|k| s.px[k] / f);
    let over = blended(back, q, mode);
    [0, 1, 2, 3].map(|k| d[k] + (over[k] - d[k]) * f)
}
