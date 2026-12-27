//! Shared scenes for the pdfc-raster benchmarks and parity tests: the same
//! geometry and paint built for pdfc-raster and for tiny-skia.

use crate::Rng;

/// One drawing command of a scene path, in device coordinates.
#[derive(Clone, Copy, Debug)]
pub enum Cmd {
    /// Start a subpath.
    Move(f32, f32),
    /// Straight line.
    Line(f32, f32),
    /// Cubic Bézier.
    Cubic(f32, f32, f32, f32, f32, f32),
    /// Close the subpath.
    Close,
}

impl Rng {
    /// A float in `lo..hi`.
    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        let unit = (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32;
        lo + (hi - lo) * unit
    }
}

/// Builds one closed blob of `n` cubic segments around a centre.
fn blob(rng: &mut Rng, cx: f32, cy: f32, radius: f32, n: usize, reverse: bool, out: &mut Vec<Cmd>) {
    let mut pts = Vec::with_capacity(n);
    for i in 0..n {
        let angle = i as f32 / n as f32 * core::f32::consts::TAU;
        let r = radius * rng.range(0.6, 1.0);
        pts.push((cx + r * angle.cos(), cy + r * angle.sin()));
    }
    if reverse {
        pts.reverse();
    }
    out.push(Cmd::Move(pts[0].0, pts[0].1));
    for i in 0..n {
        let (x0, y0) = pts[i];
        let (x3, y3) = pts[(i + 1) % n];
        let jitter = radius * 0.35;
        let c1 = (
            x0 + (x3 - x0) / 3.0 + rng.range(-jitter, jitter),
            y0 + (y3 - y0) / 3.0 + rng.range(-jitter, jitter),
        );
        let c2 = (
            x0 + (x3 - x0) * 2.0 / 3.0 + rng.range(-jitter, jitter),
            y0 + (y3 - y0) * 2.0 / 3.0 + rng.range(-jitter, jitter),
        );
        out.push(Cmd::Cubic(c1.0, c1.1, c2.0, c2.1, x3, y3));
    }
    out.push(Cmd::Close);
}

/// `count` glyph-like shapes (an outer blob with a counter) scattered over
/// a `size × size` canvas.
#[must_use]
pub fn glyph_shapes(count: usize, size: f32, seed: u64) -> Vec<Cmd> {
    let mut rng = Rng::new(seed);
    let mut out = Vec::new();
    for _ in 0..count {
        let r = rng.range(size * 0.02, size * 0.06);
        let cx = rng.range(r, size - r);
        let cy = rng.range(r, size - r);
        blob(&mut rng, cx, cy, r, 10, false, &mut out);
        blob(&mut rng, cx, cy, r * 0.4, 6, true, &mut out);
    }
    out
}

/// An open wandering path of cubics and lines for stroking.
#[must_use]
pub fn wander_path(segments: usize, size: f32, seed: u64) -> Vec<Cmd> {
    let mut rng = Rng::new(seed);
    let mut out = vec![Cmd::Move(size / 2.0, size / 2.0)];
    let mut p = (size / 2.0, size / 2.0);
    let step = size / 12.0;
    for i in 0..segments {
        let q = (
            (p.0 + rng.range(-step, step)).clamp(10.0, size - 10.0),
            (p.1 + rng.range(-step, step)).clamp(10.0, size - 10.0),
        );
        if i % 3 == 0 {
            out.push(Cmd::Line(q.0, q.1));
        } else {
            out.push(Cmd::Cubic(
                p.0 + rng.range(-step, step),
                p.1 + rng.range(-step, step),
                q.0 + rng.range(-step, step),
                q.1 + rng.range(-step, step),
                q.0,
                q.1,
            ));
        }
        p = q;
    }
    out
}

/// `count` small rectangles `(x, y, w, h)` at fractional positions.
#[must_use]
pub fn small_rects(count: usize, size: f32, seed: u64) -> Vec<(f32, f32, f32, f32)> {
    let mut rng = Rng::new(seed);
    (0..count)
        .map(|_| {
            let w = rng.range(2.0, 24.0);
            let h = rng.range(2.0, 24.0);
            (rng.range(0.0, size - w), rng.range(0.0, size - h), w, h)
        })
        .collect()
}

/// Premultiplied RGBA test image: gradients, stripes and noise, partly
/// transparent when `alpha` is set.
#[must_use]
pub fn test_image(width: usize, height: usize, alpha: bool, seed: u64) -> Vec<u8> {
    let mut rng = Rng::new(seed);
    let mut out = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        for x in 0..width {
            let noise = (rng.next_u64() % 32) as u32;
            let stripe = if (x / 24 + y / 40) % 2 == 0 { 60 } else { 0 };
            let r = ((x * 200 / width) as u32 + noise).min(255);
            let g = ((y * 200 / height) as u32 + stripe).min(255);
            let b = (((x + y) * 160 / (width + height)) as u32 + noise + stripe).min(255);
            let a = if alpha {
                (90 + ((x * 3 + y * 5) % 166) as u32).min(255)
            } else {
                255
            };
            let m = |v: u32| ((v * a + 127) / 255) as u8;
            out.extend_from_slice(&[m(r), m(g), m(b), a as u8]);
        }
    }
    out
}

/// Builds a pdfc-raster path.
#[must_use]
pub fn ours_path(cmds: &[Cmd]) -> pdfc_raster::Path {
    let mut b = pdfc_raster::PathBuilder::new();
    for c in cmds {
        match *c {
            Cmd::Move(x, y) => {
                b.move_to(x, y);
            }
            Cmd::Line(x, y) => {
                b.line_to(x, y);
            }
            Cmd::Cubic(a, b1, c1, d, e, f) => {
                b.cubic_to(a, b1, c1, d, e, f);
            }
            Cmd::Close => {
                b.close();
            }
        }
    }
    b.finish()
}

/// Builds a tiny-skia path.
#[must_use]
pub fn skia_path(cmds: &[Cmd]) -> tiny_skia::Path {
    let mut b = tiny_skia::PathBuilder::new();
    for c in cmds {
        match *c {
            Cmd::Move(x, y) => b.move_to(x, y),
            Cmd::Line(x, y) => b.line_to(x, y),
            Cmd::Cubic(a, b1, c1, d, e, f) => b.cubic_to(a, b1, c1, d, e, f),
            Cmd::Close => b.close(),
        }
    }
    b.finish().expect("non-empty path")
}

/// Builds a `skia-safe` path with the given fill type.
#[cfg(feature = "industry-refs")]
#[must_use]
pub fn skia_safe_path(cmds: &[Cmd], fill_type: skia_safe::PathFillType) -> skia_safe::Path {
    let mut b = skia_safe::PathBuilder::new_path(&skia_safe::Path::new());
    b.set_fill_type(fill_type);
    for c in cmds {
        match *c {
            Cmd::Move(x, y) => {
                b.move_to((x, y));
            }
            Cmd::Line(x, y) => {
                b.line_to((x, y));
            }
            Cmd::Cubic(a, b1, c1, d, e, f) => {
                b.cubic_to((a, b1), (c1, d), (e, f));
            }
            Cmd::Close => {
                b.close();
            }
        }
    }
    b.detach()
}

/// Per-channel difference statistics between two premultiplied buffers.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Diff {
    /// Largest absolute difference of any channel.
    pub max: u8,
    /// Mean absolute difference over all channels.
    pub mean: f64,
    /// Fraction of pixels with a channel differing by more than 8.
    pub over_8: f64,
}

/// Compares two equally sized premultiplied RGBA buffers.
#[must_use]
pub fn diff(a: &[u8], b: &[u8]) -> Diff {
    assert_eq!(a.len(), b.len());
    let mut max = 0u8;
    let mut sum = 0u64;
    let mut over = 0usize;
    for (pa, pb) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0) {
        let mut worst = 0u8;
        for k in 0..4 {
            let d = pa[k].abs_diff(pb[k]);
            sum += u64::from(d);
            worst = worst.max(d);
        }
        max = max.max(worst);
        if worst > 8 {
            over += 1;
        }
    }
    Diff {
        max,
        mean: sum as f64 / a.len() as f64,
        over_8: over as f64 / (a.len() / 4) as f64,
    }
}
