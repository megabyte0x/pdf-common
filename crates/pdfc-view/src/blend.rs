//! Compositing rows of pixels.
use crate::color::Rgb;
use crate::glyphs;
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

/// The whole part of a number from 0 to 255 and a half, read from the bits of
/// a sum whose fraction starts at the ninth bit from below.
#[inline]
pub(crate) fn floor_byte(v: f32) -> u8 {
    ((v + 32768.0).to_bits() >> 8) as u8
}

/// Pixels looked at together for being all covered or all bare.
const RUN: usize = 16;

/// Gives every pixel one color.
pub(crate) fn fill_rgb(dst: &mut [u8], color: [u8; 3]) {
    if color[0] == color[1] && color[1] == color[2] {
        dst.fill(color[0]);
        return;
    }
    let mut full = [0u8; RUN * 3];
    for p in full.chunks_exact_mut(3) {
        p.copy_from_slice(&color);
    }
    for d in dst.chunks_mut(RUN * 3) {
        d.copy_from_slice(&full[..d.len()]);
    }
}

/// Where the rounding of a coat starts, below 1: multiples of a fraction that
/// spreads them evenly.
#[inline]
fn start_of(coat: u32) -> f32 {
    const STEP: u32 = 3_242_174_889;
    const PART: f32 = 1.0 / (1u32 << 24) as f32;
    (coat.wrapping_mul(STEP) >> 8) as f32 * PART
}

/// One color over a row of bytes, by coverage. Coats that hardly change a
/// byte are rounded up or down by `coat`, which goes on from one to the next:
/// always rounded alike, any number of them would change nothing. Returns
/// whether more than the ends of a long row let through what lies below.
pub(crate) fn solid_rgb(dst: &mut [u8], cov: &[f32], c: Rgb, alpha: f32, coat: u32) -> bool {
    /// The ends of a row, in runs of pixels.
    const ENDS: u32 = 2;
    const PIXEL: f32 = 0.618_034;
    /// What a run adds to where the row starts.
    const NOISES: [f32; RUN * 3] = {
        let mut v = [0.0; RUN * 3];
        let mut i = 1;
        while i < RUN {
            let next = v[i * 3 - 1] + PIXEL;
            let next = if next >= 1.0 { next - 1.0 } else { next };
            (v[i * 3], v[i * 3 + 1], v[i * 3 + 2]) = (next, next, next);
            i += 1;
        }
        v
    };
    let c = c.map(|v| v.clamp(0.0, 1.0) * 255.0);
    let bytes = c.map(|v| (v + 0.5) as u8);
    let start = start_of(coat);
    #[inline]
    fn mix(d: u8, c: f32, k: f32, noise: f32) -> u8 {
        let v = f32::from(d);
        let by = (c - v) * k;
        let round = if by.abs() < 3.0 { noise } else { 0.5 };
        floor_byte((v + by + round).min(255.0))
    }
    let noise = |i: usize| (start + i as f32 * PIXEL).fract();
    let mut thin = 0;
    if cov.len() < RUN {
        for (i, (d, a)) in dst.chunks_exact_mut(3).zip(cov).enumerate() {
            let k = a * alpha;
            if k >= 1.0 {
                d.copy_from_slice(&bytes);
            } else if k > 0.0 {
                thin += 1;
                let n = noise(i);
                for (d, c) in d.iter_mut().zip(c) {
                    *d = mix(*d, c, k, n);
                }
            }
        }
        return thin > 0;
    }
    let mut full = [0u8; RUN * 3];
    for p in full.chunks_exact_mut(3) {
        p.copy_from_slice(&bytes);
    }
    let mut each = [0f32; RUN * 3];
    for p in each.chunks_exact_mut(3) {
        p.copy_from_slice(&c);
    }
    let mut noises = None;
    for (d, a) in dst.chunks_mut(RUN * 3).zip(cov.chunks(RUN)) {
        let (lo, hi) = a
            .iter()
            .fold((1.0f32, 0.0f32), |(lo, hi), &v| (lo.min(v), hi.max(v)));
        if hi <= 0.0 {
            continue;
        }
        if lo * alpha >= 1.0 {
            d.copy_from_slice(&full[..d.len()]);
            continue;
        }
        thin += 1;
        let noises = noises.get_or_insert_with(|| {
            NOISES.map(|v| {
                let v = v + start;
                if v >= 1.0 { v - 1.0 } else { v }
            })
        });
        let mut k = [0f32; RUN * 3];
        for (k, a) in k.chunks_exact_mut(3).zip(a) {
            k.fill(a * alpha);
        }
        if let Ok(d) = <&mut [u8; RUN * 3]>::try_from(&mut *d) {
            for i in 0..RUN * 3 {
                d[i] = mix(d[i], each[i], k[i], noises[i]);
            }
        } else {
            for i in 0..d.len() {
                d[i] = mix(d[i], each[i], k[i], noises[i]);
            }
        }
    }
    thin > ENDS
}

/// One color over a row of bytes, by coverage. What rounding takes from a
/// byte is kept in `lost`, in parts of 256, for the next coat.
pub(crate) fn exact_rgb(dst: &mut [u8], lost: &mut [i8], cov: &[f32], c: Rgb, alpha: f32) {
    let parts = parts_of(c);
    // Long runs of pixels are often all bare or all covered.
    let (mut full, mut rest) = ([0u8; RUN * 3], [0i8; RUN * 3]);
    let mut each = [0f32; RUN * 3];
    if cov.len() >= RUN {
        for ((d, l), e) in full
            .chunks_exact_mut(3)
            .zip(rest.chunks_exact_mut(3))
            .zip(each.chunks_exact_mut(3))
        {
            exact(d, l, 1.0, parts);
            e.copy_from_slice(&parts[..3]);
        }
    }
    let runs = dst.chunks_mut(RUN * 3).zip(lost.chunks_mut(RUN * 3));
    for ((d, l), a) in runs.zip(cov.chunks(RUN)) {
        let (Ok(d), Ok(l), Ok(a)) = (
            <&mut [u8; RUN * 3]>::try_from(&mut *d),
            <&mut [i8; RUN * 3]>::try_from(&mut *l),
            <&[f32; RUN]>::try_from(a),
        ) else {
            for ((d, l), a) in d.chunks_exact_mut(3).zip(l.chunks_exact_mut(3)).zip(a) {
                let k = (a * alpha).min(1.0);
                if k > 0.0 {
                    exact(d, l, k, parts);
                }
            }
            continue;
        };
        let (mut lo, mut hi) = (1.0f32, 0.0f32);
        for &v in a {
            lo = lo.min(v);
            hi = hi.max(v);
        }
        if hi <= 0.0 {
            continue;
        }
        if lo * alpha >= 1.0 {
            (*d, *l) = (full, rest);
            continue;
        }
        let mut k = [0f32; RUN * 3];
        for (k, a) in k.chunks_exact_mut(3).zip(a) {
            k.fill((a * alpha).min(1.0));
        }
        for i in 0..RUN * 3 {
            let old = ((i32::from(d[i]) << 8) + i32::from(l[i])) as f32;
            let v = (old + (each[i] - old) * k[i] + 0.5) as i32;
            d[i] = ((v + 128) >> 8) as u8;
            l[i] = v as u8 as i8;
        }
    }
}

/// A color in parts of a 256th of a byte.
fn parts_of(c: Rgb) -> [f32; 4] {
    let [r, g, b] = c.map(|v| v.clamp(0.0, 1.0) * (255.0 * 256.0));
    [r, g, b, 0.0]
}

#[inline(always)]
fn exact(d: &mut [u8], l: &mut [i8], k: f32, c: [f32; 4]) {
    let ([r, g, b], [lr, lg, lb]) = (&mut *d, &mut *l) else {
        return;
    };
    let whole = [*r, *g, *b, 0].map(|v| i32::from(v) << 8);
    let rest = [*lr, *lg, *lb, 0].map(i32::from);
    let mut v = [0i32; 4];
    for i in 0..4 {
        let old = (whole[i] + rest[i]) as f32;
        v[i] = (old + (c[i] - old) * k + 0.5) as i32;
    }
    // What is over half a byte belongs to the next one.
    [*r, *g, *b, _] = v.map(|v| ((v + 128) >> 8) as u8);
    [*lr, *lg, *lb, _] = v.map(|v| v as u8 as i8);
}

/// A color to paint bytes with.
pub(crate) struct Ink {
    bytes: [u8; RUN * 3],
}

impl Ink {
    pub(crate) fn new(c: Rgb) -> Self {
        let c = c.map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
        let mut bytes = [0; RUN * 3];
        for p in bytes.chunks_exact_mut(3) {
            p.copy_from_slice(&c);
        }
        Self { bytes }
    }

    /// Paints a row by coverage from 0 to 255.
    #[inline]
    pub(crate) fn bytes(&self, dst: &mut [u8], cov: &[u8]) {
        let mut d = dst.chunks_exact_mut(RUN * 3);
        let mut c = cov.chunks_exact(RUN);
        for (d, c) in (&mut d).zip(&mut c) {
            let (Ok(d), Ok(c)) = (<&mut [u8; RUN * 3]>::try_from(d), <&[u8; RUN]>::try_from(c))
            else {
                continue;
            };
            match u128::from_ne_bytes(*c) {
                0 => {}
                u128::MAX => *d = self.bytes,
                _ => self.mix(d, c),
            }
        }
        let (d, c) = (d.into_remainder(), c.remainder());
        for ((d, s), c) in d.chunks_exact_mut(3).zip(self.bytes.chunks_exact(3)).zip(c) {
            for (d, s) in d.iter_mut().zip(s) {
                *d = part(*d, *s, *c);
            }
        }
    }

    /// The same for coverage that has each pixel three times over. `dst` may
    /// end before `cov` does.
    #[inline]
    pub(crate) fn triples(&self, dst: &mut [u8], cov: &[u8]) {
        const PART: usize = glyphs::STEP * 3;
        let whole = dst.len() / PART * PART;
        let mut d = dst.chunks_exact_mut(PART);
        let mut c = cov.chunks_exact(PART);
        for (d, c) in (&mut d).zip(&mut c) {
            for ((d, c), s) in d.iter_mut().zip(c).zip(&self.bytes) {
                *d = part(*d, *s, *c);
            }
        }
        let d = d.into_remainder();
        if !d.is_empty() {
            let c = &cov[whole.min(cov.len())..];
            for ((d, c), s) in d.iter_mut().zip(c).zip(&self.bytes) {
                *d = part(*d, *s, *c);
            }
        }
    }

    #[inline]
    fn mix(&self, d: &mut [u8; RUN * 3], c: &[u8; RUN]) {
        let mut k = [0u8; RUN * 3];
        for (i, k) in k.iter_mut().enumerate() {
            *k = c[i / 3];
        }
        for i in 0..RUN * 3 {
            d[i] = part(d[i], self.bytes[i], k[i]);
        }
    }
}

// From one byte towards another by a part of 255.
#[inline(always)]
const fn part(d: u8, s: u8, k: u8) -> u8 {
    let t = d as u16 * (255 - k as u16) + s as u16 * k as u16 + 128;
    ((t + (t >> 8)) >> 8) as u8
}

/// Premultiplied colors over a row of bytes, by coverage.
pub(crate) fn over_rgb(dst: &mut [u8], cov: &[f32], src: &[Px], alpha: f32) {
    for ((d, &a), s) in dst.chunks_exact_mut(3).zip(cov).zip(src) {
        let a = a * alpha;
        let keep = 1.0 - s[3] * a;
        let k = a * 255.0;
        for i in 0..3 {
            d[i] = floor_byte((f32::from(d[i]) * keep + s[i] * k + 0.5).min(255.0));
        }
    }
}

/// One color over single pixels, as [`solid_rgb`] would.
pub(crate) struct Drops {
    c: Rgb,
    parts: [f32; 4],
}

impl Drops {
    pub(crate) fn new(c: Rgb) -> Self {
        Self {
            c: c.map(|v| v.clamp(0.0, 1.0) * 255.0),
            parts: parts_of(c),
        }
    }

    /// As [`exact_rgb`] would.
    #[inline]
    pub(crate) fn exact(&self, d: &mut [u8], lost: &mut [i8], k: f32) {
        exact(d, lost, k.min(1.0), self.parts);
    }

    pub(crate) fn on(&self, d: &mut [u8], k: f32, coat: u32) {
        let k = k.min(1.0);
        let noise = start_of(coat);
        for (d, c) in d.iter_mut().zip(self.c) {
            let v = f32::from(*d);
            let by = (c - v) * k;
            let round = if by.abs() < 3.0 && k < 1.0 {
                noise
            } else {
                0.5
            };
            *d = floor_byte((v + by + round).min(255.0));
        }
    }
}

/// Whether a mode shows its source unchanged on white: then it makes no
/// difference whether white was painted or is the paper.
pub(crate) const fn keeps_on_white(mode: Blend) -> bool {
    matches!(mode, Blend::Normal | Blend::Multiply | Blend::Darken)
}

/// Blends opaque pixels with one color in one of the modes above.
pub(crate) fn tint_rgb(dst: &mut [u8], cov: &[f32], c: Rgb, alpha: f32, mode: Blend) {
    let c = c.map(|v| v.clamp(0.0, 1.0));
    let k = c.map(|c| alpha * (1.0 - c));
    let c = c.map(|v| v * 255.0);
    let darken = mode == Blend::Darken;
    for (d, &a) in dst.chunks_exact_mut(3).zip(cov) {
        for i in 0..3 {
            let v = f32::from(d[i]);
            let v = if darken {
                v + (v.min(c[i]) - v) * (a * alpha)
            } else {
                v - v * (a * k[i])
            };
            d[i] = floor_byte((v + 0.5).clamp(0.0, 255.0));
        }
    }
}

/// Blends opaque pixels with premultiplied ones in one of the modes above.
pub(crate) fn tint_with(dst: &mut [u8], cov: &[f32], src: &[Px], alpha: f32, mode: Blend) {
    let darken = mode == Blend::Darken;
    for ((d, &a), s) in dst.chunks_exact_mut(3).zip(cov).zip(src) {
        let a = a * alpha;
        for i in 0..3 {
            let v = f32::from(d[i]);
            let v = if darken {
                v + ((v * s[3]).min(s[i] * 255.0) - v * s[3]) * a
            } else {
                v - v * (a * (s[3] - s[i]))
            };
            d[i] = floor_byte((v + 0.5).clamp(0.0, 255.0));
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
