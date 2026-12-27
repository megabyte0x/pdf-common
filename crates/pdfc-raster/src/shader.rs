//! What fills the covered pixels: solid colours, PDF axial and radial
//! shadings (ISO 32000-2 §8.7.4.5.3 and §8.7.4.5.4) and image patterns.

use crate::color::Color;
use crate::geom::{Point, Transform};
use crate::pixmap::Pixmap;
use crate::sample::{FilterQuality, Sampler, SpreadMode};
use core::ops::{Add as _, Sub as _};

/// Number of entries in a [`ColorRamp`].
pub const RAMP_SIZE: usize = 1024;

/// A colour function sampled at [`RAMP_SIZE`] evenly spaced parameters
/// `s` in `0..=1`, stored premultiplied.
///
/// For a PDF shading, build it with [`ColorRamp::from_fn`]: map `s` to the
/// shading's `Domain` (`t = t0 + s·(t1 − t0)`), evaluate its `Function`
/// and convert to RGB.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColorRamp {
    lut: Vec<[u8; 4]>,
}

impl ColorRamp {
    /// Samples a colour function.
    #[must_use]
    pub fn from_fn(mut f: impl FnMut(f32) -> Color) -> Self {
        let lut = (0..RAMP_SIZE)
            .map(|i| f(i as f32 / (RAMP_SIZE - 1) as f32).to_premultiplied_rgba8())
            .collect();
        Self { lut }
    }

    /// Piecewise-linear interpolation (of straight colours) between stops
    /// `(offset, colour)`. Offsets are clamped to `0..=1` and sorted; before
    /// the first stop and after the last the end colours hold. No stop
    /// gives transparent.
    #[must_use]
    pub fn from_stops(stops: &[(f32, Color)]) -> Self {
        let mut sorted: Vec<(f32, Color)> = stops
            .iter()
            .map(|&(o, c)| (crate::color::unit(o), c))
            .collect();
        sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
        Self::from_fn(|s| stop_color(&sorted, s))
    }

    pub(crate) fn lut(&self) -> &[[u8; 4]] {
        &self.lut
    }
}

fn stop_color(stops: &[(f32, Color)], s: f32) -> Color {
    let Some(first) = stops.first() else {
        return Color::TRANSPARENT;
    };
    if s <= first.0 {
        return first.1;
    }
    for pair in stops.windows(2) {
        let ((o0, c0), (o1, c1)) = (pair[0], pair[1]);
        if s <= o1 {
            let t = if o1 > o0 { (s - o0) / (o1 - o0) } else { 1.0 };
            let mix = |a: f32, b: f32| a + (b - a) * t;
            return Color::from_rgba(
                mix(c0.r, c1.r),
                mix(c0.g, c1.g),
                mix(c0.b, c1.b),
                mix(c0.a, c1.a),
            );
        }
    }
    stops[stops.len() - 1].1
}

/// A PDF axial shading (type 2): colour varies along the line from
/// `start` (s = 0) to `end` (s = 1) and is constant across it.
#[derive(Clone, Debug, PartialEq)]
pub struct AxialGradient {
    /// Point where `s = 0`, in shading space.
    pub start: Point,
    /// Point where `s = 1`, in shading space.
    pub end: Point,
    /// Colours along `s`.
    pub ramp: ColorRamp,
    /// PDF `Extend`: whether to continue beyond the start and the end.
    pub extend: [bool; 2],
    /// Shading space to device space.
    pub transform: Transform,
}

/// A PDF radial shading (type 3): colour varies over the circles that
/// blend from the start circle (s = 0) to the end circle (s = 1); where
/// circles overlap, the one with the larger `s` wins.
#[derive(Clone, Debug, PartialEq)]
pub struct RadialGradient {
    /// Centre of the start circle.
    pub start: Point,
    /// Radius of the start circle.
    pub start_radius: f32,
    /// Centre of the end circle.
    pub end: Point,
    /// Radius of the end circle.
    pub end_radius: f32,
    /// Colours along `s`.
    pub ramp: ColorRamp,
    /// PDF `Extend`: whether to continue beyond the start and end circles.
    pub extend: [bool; 2],
    /// Shading space to device space.
    pub transform: Transform,
}

/// An image used as a paint (PDF image or tiling pattern rendered to a
/// pixmap).
#[derive(Clone, Copy, Debug)]
pub struct ImagePattern<'a> {
    /// The image.
    pub image: &'a Pixmap,
    /// Image pixel space (`0..width` × `0..height`) to device space.
    pub transform: Transform,
    /// Sampling filter.
    pub quality: FilterQuality,
    /// What appears outside the image.
    pub spread: SpreadMode,
}

/// The colour source of a [`crate::Paint`].
#[derive(Clone, Debug)]
pub enum Shader<'a> {
    /// One colour.
    Solid(Color),
    /// An axial shading.
    Axial(AxialGradient),
    /// A radial shading.
    Radial(RadialGradient),
    /// An image.
    Image(ImagePattern<'a>),
}

/// A shader ready to produce rows of device pixels.
pub(crate) enum ShaderCtx<'a> {
    Solid([u8; 4]),
    Axial(AxialCtx<'a>),
    Radial(RadialCtx<'a>),
    Image(Sampler<'a, [u8; 4]>),
}

pub(crate) struct AxialCtx<'a> {
    lut: &'a [[u8; 4]],
    extend: [bool; 2],
    /// s at the centre of device pixel (0, 0) and its change per pixel.
    s_origin: f32,
    ds_dx: f32,
    ds_dy: f32,
}

pub(crate) struct RadialCtx<'a> {
    lut: &'a [[u8; 4]],
    extend: [bool; 2],
    inv: Transform,
    c0: Point,
    r0: f32,
    cd: Point,
    dr: f32,
    a: f32,
}

impl<'a> ShaderCtx<'a> {
    /// Prepares a shader; `None` when it paints nothing (for example a
    /// singular transform). Constant `alpha` is folded into solid colours
    /// only.
    pub(crate) fn new(shader: &'a Shader<'a>, alpha: f32) -> Option<Self> {
        match shader {
            Shader::Solid(c) => Some(Self::Solid(
                c.with_alpha_scaled(alpha).to_premultiplied_rgba8(),
            )),
            Shader::Axial(g) => axial(g).map(Self::Axial),
            Shader::Radial(g) => radial(g).map(Self::Radial),
            Shader::Image(p) => Sampler::new(
                p.image.pixels(),
                p.image.width() as usize,
                p.image.height() as usize,
                p.transform,
                p.quality,
                p.spread,
            )
            .map(Self::Image),
        }
    }

    /// The colour when the shader is solid.
    pub(crate) fn solid(&self) -> Option<[u8; 4]> {
        match self {
            Self::Solid(c) => Some(*c),
            _ => None,
        }
    }

    /// The colours of device pixels `x..x + len` of row `y` borrowed from
    /// an image, when [`Self::shade_row`] would only copy them.
    pub(crate) fn row_slice(&self, x: u32, y: u32, len: usize) -> Option<&[[u8; 4]]> {
        match self {
            Self::Image(s) => s.row_slice(x, y, len),
            _ => None,
        }
    }

    /// Fills `out` with the colours of device pixels `x..` of row `y`.
    pub(crate) fn shade_row(&self, x: u32, y: u32, out: &mut [[u8; 4]]) {
        match self {
            Self::Solid(c) => out.fill(*c),
            Self::Axial(g) => g.shade_row(x, y, out),
            Self::Radial(g) => g.shade_row(x, y, out),
            Self::Image(s) => s.sample_row(x, y, out),
        }
    }
}

#[inline]
fn lookup(lut: &[[u8; 4]], extend: [bool; 2], s: f32) -> [u8; 4] {
    if s < 0.0 {
        if !extend[0] {
            return [0; 4];
        }
        return lut[0];
    }
    if s > 1.0 {
        if !extend[1] {
            return [0; 4];
        }
        return lut[RAMP_SIZE - 1];
    }
    // NaN fails both comparisons above and maps to index 0.
    lut[((s * (RAMP_SIZE - 1) as f32 + 0.5) as usize).min(RAMP_SIZE - 1)]
}

fn axial(g: &AxialGradient) -> Option<AxialCtx<'_>> {
    let inv = g.transform.invert()?;
    let d = g.end.sub(g.start);
    let len2 = f64::from(d.x) * f64::from(d.x) + f64::from(d.y) * f64::from(d.y);
    if len2 <= 1e-20 || !len2.is_finite() || !g.start.is_finite() {
        return None;
    }
    // s(p) = (p − start)·d / |d|², with p = inv(device point).
    let k = |v: Point| (f64::from(v.x) * f64::from(d.x) + f64::from(v.y) * f64::from(d.y)) / len2;
    let origin = inv.apply(Point::new(0.5, 0.5)).sub(g.start);
    let ctx = AxialCtx {
        lut: g.ramp.lut(),
        extend: g.extend,
        s_origin: k(origin) as f32,
        ds_dx: k(Point::new(inv.a, inv.b)) as f32,
        ds_dy: k(Point::new(inv.c, inv.d)) as f32,
    };
    (ctx.s_origin.is_finite() && ctx.ds_dx.is_finite() && ctx.ds_dy.is_finite()).then_some(ctx)
}

impl AxialCtx<'_> {
    fn shade_row(&self, x: u32, y: u32, out: &mut [[u8; 4]]) {
        let s0 = self.s_origin + self.ds_dx * x as f32 + self.ds_dy * y as f32;
        if self.ds_dx == 0.0 {
            out.fill(lookup(self.lut, self.extend, s0));
            return;
        }
        let scale = (RAMP_SIZE - 1) as f32;
        let all_inside = {
            let s1 = s0 + self.ds_dx * out.len() as f32;
            s0.min(s1) >= 0.0 && s0.max(s1) <= 1.0
        };
        if all_inside {
            for (i, o) in out.iter_mut().enumerate() {
                let s = s0 + self.ds_dx * i as f32;
                *o = self.lut[((s * scale + 0.5) as usize).min(RAMP_SIZE - 1)];
            }
        } else {
            for (i, o) in out.iter_mut().enumerate() {
                *o = lookup(self.lut, self.extend, s0 + self.ds_dx * i as f32);
            }
        }
    }
}

fn radial(g: &RadialGradient) -> Option<RadialCtx<'_>> {
    let inv = g.transform.invert()?;
    let cd = g.end.sub(g.start);
    let dr = g.end_radius - g.start_radius;
    let a = cd.dot(cd) - dr * dr;
    let finite =
        g.start.is_finite() && cd.is_finite() && g.start_radius.is_finite() && a.is_finite();
    if !finite || g.start_radius < 0.0 || g.end_radius < 0.0 {
        return None;
    }
    Some(RadialCtx {
        lut: g.ramp.lut(),
        extend: g.extend,
        inv,
        c0: g.start,
        r0: g.start_radius,
        cd,
        dr,
        a,
    })
}

impl RadialCtx<'_> {
    /// The largest valid `s` whose circle passes through `p`.
    #[inline]
    fn solve(&self, p: Point) -> Option<f32> {
        let pd = p.sub(self.c0);
        let b = pd.dot(self.cd) + self.r0 * self.dr;
        let c = pd.dot(pd) - self.r0 * self.r0;
        let (hi, lo) =
            if self.a.abs() < 1e-6 * (self.cd.dot(self.cd) + self.dr * self.dr).max(1e-12) {
                if b == 0.0 {
                    return None;
                }
                let s = c / (2.0 * b);
                (s, s)
            } else {
                let disc = b * b - self.a * c;
                if disc < 0.0 {
                    return None;
                }
                let root = disc.sqrt();
                let (s1, s2) = ((b + root) / self.a, (b - root) / self.a);
                (s1.max(s2), s1.min(s2))
            };
        for s in [hi, lo] {
            let in_range = (0.0..=1.0).contains(&s)
                || (s < 0.0 && self.extend[0])
                || (s > 1.0 && self.extend[1]);
            if in_range && self.r0 + s * self.dr >= 0.0 {
                return Some(s.clamp(0.0, 1.0));
            }
        }
        None
    }

    fn shade_row(&self, x: u32, y: u32, out: &mut [[u8; 4]]) {
        let p0 = self.inv.apply(Point::new(x as f32 + 0.5, y as f32 + 0.5));
        let step = Point::new(self.inv.a, self.inv.b);
        for (i, o) in out.iter_mut().enumerate() {
            let p = p0.add(step.scale(i as f32));
            *o = match self.solve(p) {
                Some(s) => {
                    self.lut[((s * (RAMP_SIZE - 1) as f32 + 0.5) as usize).min(RAMP_SIZE - 1)]
                }
                None => [0; 4],
            };
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::float_cmp)]
mod tests {
    use super::*;

    fn bw() -> ColorRamp {
        ColorRamp::from_stops(&[(0.0, Color::BLACK), (1.0, Color::WHITE)])
    }

    #[test]
    fn ramp_from_stops() {
        let r = ColorRamp::from_stops(&[(1.0, Color::WHITE), (0.0, Color::BLACK)]);
        assert_eq!(r.lut()[0], [0, 0, 0, 255]);
        assert_eq!(r.lut()[RAMP_SIZE - 1], [255, 255, 255, 255]);
        assert_eq!(r.lut()[RAMP_SIZE / 2][0], 128);
        assert_eq!(ColorRamp::from_stops(&[]).lut()[3], [0; 4]);
    }

    #[test]
    fn axial_extend() {
        let g = Shader::Axial(AxialGradient {
            start: Point::new(2.0, 0.0),
            end: Point::new(6.0, 0.0),
            ramp: bw(),
            extend: [false, true],
            transform: Transform::IDENTITY,
        });
        let ctx = ShaderCtx::new(&g, 1.0).unwrap();
        let mut row = [[0u8; 4]; 8];
        ctx.shade_row(0, 0, &mut row);
        assert_eq!(row[0], [0; 4]);
        assert_eq!(row[1], [0; 4]);
        assert_eq!(row[2][0], (0.125f32 * 255.0).round() as u8);
        assert_eq!(row[7], [255; 4]);
    }

    #[test]
    fn radial_concentric_and_degenerate() {
        let g = Shader::Radial(RadialGradient {
            start: Point::new(5.0, 5.0),
            start_radius: 0.0,
            end: Point::new(5.0, 5.0),
            end_radius: 4.0,
            ramp: bw(),
            extend: [false, false],
            transform: Transform::IDENTITY,
        });
        let ctx = ShaderCtx::new(&g, 1.0).unwrap();
        let mut row = [[0u8; 4]; 10];
        ctx.shade_row(0, 5, &mut row);
        // Pixel centre (5.5, 5.5) is 0.707 from the centre: s = 0.177.
        assert!((i32::from(row[5][0]) - 45).abs() <= 1, "{:?}", row[5]);
        assert_eq!(row[0], [0; 4]); // outside the end circle
        // Focal gradient: start circle inside the end circle, off-centre.
        let f = Shader::Radial(RadialGradient {
            start: Point::new(3.0, 5.0),
            start_radius: 0.0,
            end: Point::new(5.0, 5.0),
            end_radius: 4.0,
            ramp: bw(),
            extend: [true, true],
            transform: Transform::IDENTITY,
        });
        let ctx = ShaderCtx::new(&f, 1.0).unwrap();
        ctx.shade_row(0, 5, &mut row);
        assert!(row[1][0] > row[2][0] && row[2][0] > 0);
        assert!(row[4][0] < row[8][0]);
        // A cone (circles not nested), with nothing painted outside it.
        let cone = Shader::Radial(RadialGradient {
            start: Point::new(2.0, 5.0),
            start_radius: 1.0,
            end: Point::new(8.0, 5.0),
            end_radius: 2.0,
            ramp: bw(),
            extend: [false, false],
            transform: Transform::IDENTITY,
        });
        let ctx = ShaderCtx::new(&cone, 1.0).unwrap();
        ctx.shade_row(0, 0, &mut row);
        assert!(row.iter().all(|p| *p == [0; 4]));
    }
}
