//! Image sampling: nearest, bilinear, and box-filtered mipmaps for
//! downscaling. Works on RGBA pixels and on single-channel masks.

use crate::geom::Transform;

/// How an image is sampled when it is drawn transformed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FilterQuality {
    /// The nearest pixel (PDF images without `/Interpolate`).
    Nearest,
    /// Bilinear interpolation of the four nearest pixels.
    Bilinear,
    /// Bilinear, plus a box-filtered mipmap when the image is shrunk by
    /// more than half, so downscaled images do not alias.
    #[default]
    Smooth,
}

/// What a pattern shows outside the image.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SpreadMode {
    /// Repeats the edge pixels.
    #[default]
    Pad,
    /// Tiles the image.
    Repeat,
    /// Transparent outside the image.
    Transparent,
}

/// A pixel type that can be sampled.
pub(crate) trait Texel: Copy + Default {
    /// Bilinear blend with 8-bit fixed-point weights `wx`, `wy` in `0..256`.
    fn bilerp(p00: Self, p10: Self, p01: Self, p11: Self, wx: u32, wy: u32) -> Self;
    /// Rounded average of four texels.
    fn average4(a: Self, b: Self, c: Self, d: Self) -> Self;
    /// Vector version of the inside-the-image loop of
    /// [`Sampler::bilinear_row`]; returns how many leading pixels it wrote
    /// (0 where there is none).
    #[inline]
    fn bilinear_prefix(
        _texels: &[Self],
        _size: (usize, usize),
        _start: (i64, i64),
        _step: (i64, i64),
        _out: &mut [Self],
    ) -> usize {
        0
    }
}

#[inline]
fn bilerp1(p00: u8, p10: u8, p01: u8, p11: u8, wx: u32, wy: u32) -> u8 {
    let top = u32::from(p00) * (256 - wx) + u32::from(p10) * wx;
    let bottom = u32::from(p01) * (256 - wx) + u32::from(p11) * wx;
    ((top * (256 - wy) + bottom * wy + 32768) >> 16) as u8
}

impl Texel for u8 {
    #[inline]
    fn bilerp(p00: u8, p10: u8, p01: u8, p11: u8, wx: u32, wy: u32) -> u8 {
        bilerp1(p00, p10, p01, p11, wx, wy)
    }

    #[inline]
    fn average4(a: u8, b: u8, c: u8, d: u8) -> u8 {
        ((u32::from(a) + u32::from(b) + u32::from(c) + u32::from(d) + 2) >> 2) as u8
    }
}

impl Texel for [u8; 4] {
    #[inline]
    fn bilerp(p00: Self, p10: Self, p01: Self, p11: Self, wx: u32, wy: u32) -> Self {
        // Four weights summing to exactly 256. Each pixel is spread to four
        // 16-bit lanes of a u64, where 255·256 + 128 < 2¹⁶ cannot carry.
        const M: u64 = 0x00ff_00ff_00ff_00ff;
        let w11 = (wx * wy + 128) >> 8;
        let (w10, w01) = (wx - w11, wy - w11);
        let w00 = 256 + w11 - wx - wy;
        // Lanes hold r, b, g, a at bits 0, 16, 32, 48.
        let spread = |p: Self| {
            let x = u64::from(u32::from_le_bytes(p));
            (x | x << 24) & M
        };
        let sum = spread(p00) * u64::from(w00)
            + spread(p10) * u64::from(w10)
            + spread(p01) * u64::from(w01)
            + spread(p11) * u64::from(w11)
            + 0x0080_0080_0080_0080;
        let y = (sum >> 8) & M;
        ((y | y >> 24) as u32).to_le_bytes()
    }

    #[cfg(target_arch = "x86_64")]
    #[inline]
    fn bilinear_prefix(
        texels: &[Self],
        (width, height): (usize, usize),
        start: (i64, i64),
        step: (i64, i64),
        out: &mut [Self],
    ) -> usize {
        if !std::is_x86_feature_detected!("avx2") {
            return 0;
        }
        #[allow(unsafe_code)]
        // SAFETY: the kernel only needs AVX2, checked just above.
        unsafe {
            crate::x86::bilinear_row(texels, width, height, start, step, out)
        }
    }

    #[inline]
    fn average4(a: Self, b: Self, c: Self, d: Self) -> Self {
        let mut out = [0u8; 4];
        for k in 0..4 {
            out[k] = u8::average4(a[k], b[k], c[k], d[k]);
        }
        out
    }
}

/// A borrowed or owned image level.
#[derive(Debug)]
pub(crate) struct Level<'a, T: Clone> {
    pub(crate) texels: std::borrow::Cow<'a, [T]>,
    pub(crate) width: usize,
    pub(crate) height: usize,
}

/// Halves an image with a 2×2 box filter (the last row or column of an odd
/// size is repeated).
fn downsample<T: Texel>(src: &[T], width: usize, height: usize) -> (Vec<T>, usize, usize) {
    let (w2, h2) = (width.div_ceil(2).max(1), height.div_ceil(2).max(1));
    let mut out = Vec::with_capacity(w2 * h2);
    for y in 0..h2 {
        let y0 = (2 * y).min(height - 1);
        let y1 = (2 * y + 1).min(height - 1);
        for x in 0..w2 {
            let x0 = (2 * x).min(width - 1);
            let x1 = (2 * x + 1).min(width - 1);
            out.push(T::average4(
                src[y0 * width + x0],
                src[y0 * width + x1],
                src[y1 * width + x0],
                src[y1 * width + x1],
            ));
        }
    }
    (out, w2, h2)
}

/// Largest texel coordinate kept exact (larger ones are clamped).
const COORD_MAX: f32 = (1u32 << 30) as f32;
/// Largest texel step per device pixel (larger ones are clamped); with at
/// most 2²⁰ pixels per row, fixed-point positions stay below 2⁵⁷.
const STEP_MAX: f32 = (1u32 << 20) as f32;

/// A float in 16.16 fixed point, clamped to `±limit`.
#[inline]
fn to_fixed(v: f32, limit: f32) -> i64 {
    let v = if v.is_nan() {
        0.0
    } else {
        v.clamp(-limit, limit)
    };
    (f64::from(v) * 65536.0) as i64
}

/// Upper bound on mipmap levels (2⁻²⁰ is below one pixel of any image).
const LEVELS_MAX: u32 = 20;

/// A prepared sampler: the image level to read and the device-to-texel
/// transform.
#[derive(Debug)]
pub(crate) struct Sampler<'a, T: Clone> {
    level: Level<'a, T>,
    /// Device pixel space to texel space of `level`.
    inv: Transform,
    quality: FilterQuality,
    spread: SpreadMode,
    /// Integer offset when the transform is a whole-pixel translation.
    offset: Option<(i64, i64)>,
}

impl<'a, T: Texel> Sampler<'a, T> {
    /// `to_device` maps image pixel space to device space. Returns `None`
    /// for a singular or non-finite transform.
    pub(crate) fn new(
        texels: &'a [T],
        width: usize,
        height: usize,
        to_device: Transform,
        quality: FilterQuality,
        spread: SpreadMode,
    ) -> Option<Self> {
        assert_eq!(texels.len(), width * height);
        assert!(width > 0 && height > 0);
        let mut inv = to_device.invert()?;
        let mut level = Level {
            texels: std::borrow::Cow::Borrowed(texels),
            width,
            height,
        };
        if quality == FilterQuality::Smooth {
            // Texels per device pixel along the most compressed direction.
            let (footprint, _) = inv.scale_factors();
            let mut f = footprint;
            let mut levels = 0;
            while f >= 2.0 && levels < LEVELS_MAX && (level.width > 1 || level.height > 1) {
                let (t, w, h) = downsample(&level.texels, level.width, level.height);
                let (sx, sy) = (
                    w as f32 / level.width as f32,
                    h as f32 / level.height as f32,
                );
                inv = inv.then(Transform::scale(sx, sy));
                level = Level {
                    texels: std::borrow::Cow::Owned(t),
                    width: w,
                    height: h,
                };
                f /= 2.0;
                levels += 1;
            }
        }
        let offset = integer_translation(inv);
        Some(Self {
            level,
            inv,
            quality,
            spread,
            offset,
        })
    }

    #[inline]
    fn fetch(&self, x: i64, y: i64) -> T {
        let (w, h) = (self.level.width as i64, self.level.height as i64);
        let (x, y) = match self.spread {
            SpreadMode::Pad => (x.clamp(0, w - 1), y.clamp(0, h - 1)),
            SpreadMode::Repeat => (x.rem_euclid(w), y.rem_euclid(h)),
            SpreadMode::Transparent => {
                if x < 0 || y < 0 || x >= w || y >= h {
                    return T::default();
                }
                (x, y)
            }
        };
        self.level.texels[y as usize * self.level.width + x as usize]
    }

    /// Samples the pixels `x..x + out.len()` of device row `y`.
    pub(crate) fn sample_row(&self, x: u32, y: u32, out: &mut [T]) {
        if let Some((dx, dy)) = self.offset
            && self.copy_row(i64::from(x) + dx, i64::from(y) + dy, out)
        {
            return;
        }
        let start = self
            .inv
            .apply(crate::geom::Point::new(x as f32 + 0.5, y as f32 + 0.5));
        let half = match self.quality {
            FilterQuality::Nearest => 0.0,
            FilterQuality::Bilinear | FilterQuality::Smooth => 0.5,
        };
        let u0 = to_fixed(start.x - half, COORD_MAX);
        let v0 = to_fixed(start.y - half, COORD_MAX);
        let du = to_fixed(self.inv.a, STEP_MAX);
        let dv = to_fixed(self.inv.b, STEP_MAX);
        match self.quality {
            FilterQuality::Nearest => {
                for (i, o) in out.iter_mut().enumerate() {
                    let i = i as i64;
                    *o = self.fetch((u0 + du * i) >> 16, (v0 + dv * i) >> 16);
                }
            }
            FilterQuality::Bilinear | FilterQuality::Smooth => {
                self.bilinear_row(u0, v0, du, dv, out);
            }
        }
    }

    /// Bilinear samples along a row, in 16.16 fixed point.
    fn bilinear_row(&self, u0: i64, v0: i64, du: i64, dv: i64, out: &mut [T]) {
        let (w, h) = (self.level.width as i64, self.level.height as i64);
        let last = out.len().saturating_sub(1) as i64;
        let inside = |u: i64, v: i64| {
            let (x, y) = (u >> 16, v >> 16);
            x >= 0 && y >= 0 && x + 1 < w && y + 1 < h
        };
        if inside(u0, v0) && inside(u0 + du * last, v0 + dv * last) {
            // Every tap is inside: the row is a straight line between two
            // inside points of a convex region.
            let t = &self.level.texels[..];
            let stride = self.level.width;
            let size = (self.level.width, self.level.height);
            let done = T::bilinear_prefix(t, size, (u0, v0), (du, dv), out);
            for (i, o) in out.iter_mut().enumerate().skip(done) {
                let (u, v) = (u0 + du * i as i64, v0 + dv * i as i64);
                let idx = (v >> 16) as usize * stride + (u >> 16) as usize;
                let (wx, wy) = (((u >> 8) & 0xff) as u32, ((v >> 8) & 0xff) as u32);
                *o = T::bilerp(
                    t[idx],
                    t[idx + 1],
                    t[idx + stride],
                    t[idx + stride + 1],
                    wx,
                    wy,
                );
            }
            return;
        }
        for (i, o) in out.iter_mut().enumerate() {
            let (u, v) = (u0 + du * i as i64, v0 + dv * i as i64);
            let (wx, wy) = (((u >> 8) & 0xff) as u32, ((v >> 8) & 0xff) as u32);
            *o = self.bilerp_at(u >> 16, v >> 16, wx, wy);
        }
    }

    #[inline]
    fn bilerp_at(&self, x0: i64, y0: i64, wx: u32, wy: u32) -> T {
        let (w, h) = (self.level.width as i64, self.level.height as i64);
        if self.spread == SpreadMode::Pad || (x0 >= 0 && y0 >= 0 && x0 + 1 < w && y0 + 1 < h) {
            let xa = x0.clamp(0, w - 1) as usize;
            let xb = (x0 + 1).clamp(0, w - 1) as usize;
            let ya = y0.clamp(0, h - 1) as usize * self.level.width;
            let yb = (y0 + 1).clamp(0, h - 1) as usize * self.level.width;
            let t = &self.level.texels;
            return T::bilerp(t[ya + xa], t[ya + xb], t[yb + xa], t[yb + xb], wx, wy);
        }
        T::bilerp(
            self.fetch(x0, y0),
            self.fetch(x0 + 1, y0),
            self.fetch(x0, y0 + 1),
            self.fetch(x0 + 1, y0 + 1),
            wx,
            wy,
        )
    }

    /// The texels of device pixels `x..x + len` of row `y`, borrowed from
    /// the image, when the transform is a whole-pixel translation and the
    /// run lies wholly inside the image (what [`Self::sample_row`] would
    /// copy).
    pub(crate) fn row_slice(&self, x: u32, y: u32, len: usize) -> Option<&[T]> {
        let (dx, dy) = self.offset?;
        let (tx, ty) = (i64::from(x) + dx, i64::from(y) + dy);
        let (w, h) = (self.level.width as i64, self.level.height as i64);
        let n = i64::try_from(len).ok()?;
        if ty < 0 || ty >= h || tx < 0 || tx + n > w {
            return None;
        }
        let start = ty as usize * self.level.width + tx as usize;
        self.level.texels.get(start..start + len)
    }

    /// Copies texels for an exact whole-pixel translation; returns false
    /// when the row is not wholly inside the image.
    fn copy_row(&self, tx: i64, ty: i64, out: &mut [T]) -> bool {
        let (w, h) = (self.level.width as i64, self.level.height as i64);
        let n = out.len() as i64;
        if ty < 0 || ty >= h || tx < 0 || tx + n > w {
            return false;
        }
        let start = ty as usize * self.level.width + tx as usize;
        out.copy_from_slice(&self.level.texels[start..start + out.len()]);
        true
    }
}

/// The integer offset if `inv` is a translation by whole pixels.
#[allow(
    clippy::float_cmp,
    reason = "only an exact identity matrix part qualifies"
)]
fn integer_translation(inv: Transform) -> Option<(i64, i64)> {
    let whole = |v: f32| v.fract() == 0.0 && v.abs() < 1e9;
    (inv.a == 1.0 && inv.b == 0.0 && inv.c == 0.0 && inv.d == 1.0 && whole(inv.e) && whole(inv.f))
        .then_some((inv.e as i64, inv.f as i64))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::float_cmp)]
mod tests {
    use super::*;

    fn checker(n: usize) -> Vec<u8> {
        (0..n * n)
            .map(|i| {
                if (i / n + i % n).is_multiple_of(2) {
                    255
                } else {
                    0
                }
            })
            .collect()
    }

    #[test]
    fn identity_copies_and_nearest_scales() {
        let img: Vec<u8> = (0..16).collect();
        let s = Sampler::new(
            &img,
            4,
            4,
            Transform::IDENTITY,
            FilterQuality::Bilinear,
            SpreadMode::Pad,
        )
        .unwrap();
        let mut out = [0u8; 4];
        s.sample_row(0, 2, &mut out);
        assert_eq!(out, [8, 9, 10, 11]);
        let s = Sampler::new(
            &img,
            4,
            4,
            Transform::scale(2.0, 2.0),
            FilterQuality::Nearest,
            SpreadMode::Pad,
        )
        .unwrap();
        let mut out = [0u8; 8];
        s.sample_row(0, 3, &mut out);
        assert_eq!(out, [4, 4, 5, 5, 6, 6, 7, 7]);
    }

    /// The vector prefix of the inside-the-image loop (where the CPU has
    /// one) gives the scalar loop's texels, for every row of many
    /// transforms, including rows that start or end near the image edge.
    #[test]
    fn bilinear_rows_match_per_pixel_sampling() {
        let (w, h) = (53usize, 41usize);
        let mut seed = 0x2545_f491u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        let img: Vec<[u8; 4]> = (0..w * h)
            .map(|_| {
                let a = (next() % 256) as u8;
                let mut c = || (next() % (u32::from(a) + 1)) as u8;
                [c(), c(), c(), a]
            })
            .collect();
        for k in 0..40 {
            let angle = k as f32 * 0.157;
            let scale = 0.3 + (k % 7) as f32 * 0.45;
            let t = Transform::scale(scale, scale * 1.1)
                .then(Transform::rotate(angle))
                .then(Transform::translate(40.0 + k as f32 * 0.37, 30.0));
            let s = Sampler::new(&img, w, h, t, FilterQuality::Bilinear, SpreadMode::Pad).unwrap();
            for y in 0..120u32 {
                for (x, len) in [(0u32, 120usize), (13, 37), (50, 9), (61, 64)] {
                    let mut fast = vec![[0u8; 4]; len];
                    s.sample_row(x, y, &mut fast);
                    let start = s
                        .inv
                        .apply(crate::geom::Point::new(x as f32 + 0.5, y as f32 + 0.5));
                    let u0 = to_fixed(start.x - 0.5, COORD_MAX);
                    let v0 = to_fixed(start.y - 0.5, COORD_MAX);
                    let du = to_fixed(s.inv.a, STEP_MAX);
                    let dv = to_fixed(s.inv.b, STEP_MAX);
                    for (i, got) in fast.iter().enumerate() {
                        let (u, v) = (u0 + du * i as i64, v0 + dv * i as i64);
                        let (wx, wy) = (((u >> 8) & 0xff) as u32, ((v >> 8) & 0xff) as u32);
                        let want = s.bilerp_at(u >> 16, v >> 16, wx, wy);
                        assert_eq!(*got, want, "transform {k} row {y} x {x} pixel {i}");
                    }
                }
            }
        }
    }

    #[test]
    fn bilinear_interpolates_half_way() {
        let img = [0u8, 200];
        let s = Sampler::new(
            &img,
            2,
            1,
            Transform::scale(2.0, 1.0),
            FilterQuality::Bilinear,
            SpreadMode::Pad,
        )
        .unwrap();
        let mut out = [0u8; 4];
        s.sample_row(0, 0, &mut out);
        assert_eq!(out, [0, 50, 150, 200]);
    }

    #[test]
    fn smooth_downscale_averages_a_checkerboard() {
        let img = checker(64);
        let t = Transform::scale(1.0 / 8.0, 1.0 / 8.0)
            .then(Transform::translate(1.0 / 32.0, 1.0 / 32.0));
        let mut out = [0u8; 8];
        let s = Sampler::new(&img, 64, 64, t, FilterQuality::Smooth, SpreadMode::Pad).unwrap();
        s.sample_row(0, 3, &mut out);
        assert!(out.iter().all(|&v| (120..=136).contains(&v)), "{out:?}");
        let s = Sampler::new(&img, 64, 64, t, FilterQuality::Bilinear, SpreadMode::Pad).unwrap();
        s.sample_row(0, 3, &mut out);
        assert!(out.iter().any(|&v| !(100..=156).contains(&v)), "{out:?}");
    }

    #[test]
    fn spread_modes_and_hostile_transforms() {
        let img = [10u8, 20, 30, 40];
        let t = Transform::translate(1.0, 0.0);
        let mut out = [0u8; 4];
        for (spread, want) in [
            (SpreadMode::Pad, [10, 10, 20, 20]),
            (SpreadMode::Repeat, [20, 10, 20, 10]),
            (SpreadMode::Transparent, [0, 10, 20, 0]),
        ] {
            let s = Sampler::new(&img, 2, 2, t, FilterQuality::Nearest, spread).unwrap();
            s.sample_row(0, 0, &mut out);
            assert_eq!(out, want, "{spread:?}");
        }
        assert!(
            Sampler::new(
                &img,
                2,
                2,
                Transform::scale(0.0, 1.0),
                FilterQuality::Smooth,
                SpreadMode::Pad
            )
            .is_none()
        );
        let s = Sampler::new(
            &img,
            2,
            2,
            Transform::scale(1e-30, 1e-30),
            FilterQuality::Smooth,
            SpreadMode::Repeat,
        );
        if let Some(s) = s {
            s.sample_row(0, 0, &mut out);
        }
        let s = Sampler::new(
            &img,
            2,
            2,
            Transform::new(1e30, 0.0, 0.0, 1e30, -1e38, 3e38),
            FilterQuality::Bilinear,
            SpreadMode::Repeat,
        );
        if let Some(s) = s {
            s.sample_row(0, 0, &mut out);
        }
    }
}
