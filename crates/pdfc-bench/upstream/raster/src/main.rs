//! Replays raster workloads of Skia's nanobench (m159) through skia-safe
//! 0.159.0 (Skia m159) and pdfc-raster, timed the way nanobench times its
//! CPU benches, with ours and Skia alternating sample by sample.
//!
//! Each workload ports the `onDraw` of one nanobench bench (file and class
//! named on each), including its `SkRandom` sequences, onto nanobench's
//! default 640 × 480 RGBA8888 premultiplied canvas. Skia draws exactly what
//! nanobench draws. pdfc-raster has no conic segments, so its ovals, circles
//! and rounded rectangles are cubic approximations of Skia's conics; every
//! other shape, colour and coordinate is the same.
//!
//! Usage: `cargo run --release -- [samples] [filter] [--resources DIR]`.

#![allow(clippy::print_stdout, missing_docs)]

use std::hint::black_box;
use std::time::Instant;

use pdfc_raster as pr;
use skia_safe as sk;

const W: i32 = 640;
const H: i32 = 480;

/// Skia's `SkRandom` (src/base/SkRandom.h): an LCG seeds two
/// multiply-with-carry generators.
#[derive(Clone)]
struct SkRandom {
    k: u32,
    j: u32,
}

impl SkRandom {
    fn new(seed: u32) -> Self {
        let lcg = |s: u32| s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let mut k = lcg(seed);
        if k == 0 {
            k = lcg(k);
        }
        let mut j = lcg(k);
        if j == 0 {
            j = lcg(j);
        }
        Self { k, j }
    }

    fn next_u(&mut self) -> u32 {
        self.k = 30_345u32
            .wrapping_mul(self.k & 0xffff)
            .wrapping_add(self.k >> 16);
        self.j = 18_000u32
            .wrapping_mul(self.j & 0xffff)
            .wrapping_add(self.j >> 16);
        self.k.rotate_right(16).wrapping_add(self.j)
    }

    /// `SkFixedToScalar(nextU() >> 16)`.
    fn next_u_scalar1(&mut self) -> f32 {
        (self.next_u() >> 16) as f32 * (1.0 / 65_536.0)
    }

    fn next_range_scalar(&mut self, min: f32, max: f32) -> f32 {
        self.next_u_scalar1() * (max - min) + min
    }
}

/// A straight ARGB `SkColor` as pdfc-raster colour.
fn our_color(argb: u32) -> pr::Color {
    let [b, g, r, a] = argb.to_le_bytes();
    pr::Color::from_rgba8(r, g, b, a)
}

fn our_mode(mode: sk::BlendMode) -> pr::BlendMode {
    match mode {
        sk::BlendMode::Multiply => pr::BlendMode::Multiply,
        sk::BlendMode::Screen => pr::BlendMode::Screen,
        sk::BlendMode::Overlay => pr::BlendMode::Overlay,
        sk::BlendMode::Darken => pr::BlendMode::Darken,
        sk::BlendMode::Lighten => pr::BlendMode::Lighten,
        sk::BlendMode::ColorDodge => pr::BlendMode::ColorDodge,
        sk::BlendMode::ColorBurn => pr::BlendMode::ColorBurn,
        sk::BlendMode::HardLight => pr::BlendMode::HardLight,
        sk::BlendMode::SoftLight => pr::BlendMode::SoftLight,
        sk::BlendMode::Difference => pr::BlendMode::Difference,
        sk::BlendMode::Exclusion => pr::BlendMode::Exclusion,
        sk::BlendMode::Hue => pr::BlendMode::Hue,
        sk::BlendMode::Saturation => pr::BlendMode::Saturation,
        sk::BlendMode::Color => pr::BlendMode::Color,
        sk::BlendMode::Luminosity => pr::BlendMode::Luminosity,
        _ => pr::BlendMode::Normal,
    }
}

/// Our rounded rectangle: four cubic corner arcs (Skia uses conics).
fn our_rrect(r: sk::Rect, radius: f32) -> pr::Path {
    const KAPPA: f32 = 0.552_284_8;
    let (l, t, rt, b) = (r.left, r.top, r.right, r.bottom);
    let k = radius * (1.0 - KAPPA);
    let mut p = pr::PathBuilder::new();
    p.move_to(l + radius, t);
    p.line_to(rt - radius, t);
    p.cubic_to(rt - k, t, rt, t + k, rt, t + radius);
    p.line_to(rt, b - radius);
    p.cubic_to(rt, b - k, rt - k, b, rt - radius, b);
    p.line_to(l + radius, b);
    p.cubic_to(l + k, b, l, b - k, l, b - radius);
    p.line_to(l, t + radius);
    p.cubic_to(l, t + k, l + k, t, l + radius, t);
    p.close();
    p.finish()
}

/// One drawing command, applied to both libraries.
#[derive(Clone)]
enum Shape {
    Polygon(Vec<(f32, f32)>, bool),
    Rect(sk::Rect),
    Oval(sk::Rect),
    Circle(f32, f32, f32),
    Quads(Vec<[f32; 4]>),
}

impl Shape {
    fn skia(&self, scale: f32) -> sk::Path {
        let m = sk::Matrix::scale((scale, scale));
        let path = match self {
            Shape::Polygon(pts, close) => {
                let pts: Vec<sk::Point> = pts.iter().map(|&(x, y)| sk::Point::new(x, y)).collect();
                sk::Path::polygon(&pts, *close, None, None)
            }
            Shape::Rect(r) => sk::Path::rect(*r, None),
            Shape::Oval(r) => sk::Path::oval(*r, None),
            Shape::Circle(x, y, r) => sk::Path::circle((*x, *y), *r, None),
            Shape::Quads(q) => {
                let mut b = sk::PathBuilder::new();
                for c in q {
                    b.quad_to((c[0], c[1]), (c[2], c[3]));
                }
                b.close();
                b.detach()
            }
        };
        path.make_transform(&m)
    }

    fn ours(&self, scale: f32) -> pr::Path {
        let mut b = pr::PathBuilder::new();
        let s = scale;
        match self {
            Shape::Polygon(pts, close) => {
                b.move_to(pts[0].0 * s, pts[0].1 * s);
                for &(x, y) in &pts[1..] {
                    b.line_to(x * s, y * s);
                }
                if *close {
                    b.close();
                }
            }
            Shape::Rect(r) => {
                b.rect(r.left * s, r.top * s, r.width() * s, r.height() * s);
            }
            Shape::Oval(r) => {
                b.ellipse(
                    r.center_x() * s,
                    r.center_y() * s,
                    r.width() * s / 2.0,
                    r.height() * s / 2.0,
                );
            }
            Shape::Circle(x, y, r) => {
                b.circle(x * s, y * s, r * s);
            }
            Shape::Quads(q) => {
                b.move_to(0.0, 0.0);
                for c in q {
                    b.quad_to(c[0] * s, c[1] * s, c[2] * s, c[3] * s);
                }
                b.close();
            }
        }
        b.finish()
    }
}

/// Draws `loops` iterations on our canvas.
type OursDraw = Box<dyn FnMut(&mut pr::Canvas, usize)>;
/// Draws `loops` iterations on Skia's canvas.
type SkiaDraw = Box<dyn FnMut(&sk::Canvas, usize)>;

/// A bench: draws `loops` iterations on each library's canvas.
struct Bench {
    name: String,
    ours: OursDraw,
    skia: SkiaDraw,
}

/// bench/BlendmodeBench.cpp, `XfermodeBench(mode, kRect)`.
fn blend_rect(mode: sk::BlendMode) -> Bench {
    let ops = |loops: usize| {
        let mut random = SkRandom::new(0);
        let mut out = Vec::new();
        let mut left = loops;
        while left > 0 {
            let color = random.next_u();
            let w = random.next_range_scalar(50.0, 100.0);
            let h = random.next_range_scalar(50.0, 100.0);
            let x = random.next_u_scalar1() * (W as f32 - w);
            let y = random.next_u_scalar1() * (H as f32 - h);
            let n = left.min(1000);
            out.push((color, sk::Rect::from_xywh(x, y, w, h), n));
            left -= n;
        }
        out
    };
    let m = our_mode(mode);
    Bench {
        name: format!("blendmicro_rect_{}", mode.name()),
        ours: Box::new(move |c, loops| {
            for (color, r, n) in ops(loops) {
                let paint = pr::Paint {
                    blend_mode: m,
                    anti_alias: false,
                    ..pr::Paint::solid(our_color(color))
                };
                let rect = pr::Rect::from_xywh(r.left, r.top, r.width(), r.height());
                for _ in 0..n {
                    c.fill_rect(black_box(rect), pr::Transform::IDENTITY, &paint);
                }
            }
        }),
        skia: Box::new(move |c, loops| {
            for (color, r, n) in ops(loops) {
                let mut paint = sk::Paint::default();
                paint.set_blend_mode(mode);
                paint.set_color(sk::Color::new(color));
                for _ in 0..n {
                    c.draw_rect(black_box(r), &paint);
                }
            }
        }),
    }
}

/// bench/BlendmodeBench.cpp, `XfermodeBench(mode, kSprite)`: ten draws of
/// resources/images/color_wheel.png at the origin per loop.
fn blend_sprite(mode: sk::BlendMode, png: &[u8]) -> Bench {
    let image = sk::Image::from_encoded(sk::Data::new_copy(png)).expect("color_wheel.png");
    let info = sk::ImageInfo::new(
        image.dimensions(),
        sk::ColorType::RGBA8888,
        sk::AlphaType::Premul,
        None,
    );
    let mut pixels = vec![0u8; info.compute_min_byte_size()];
    let row = info.min_row_bytes();
    assert!(image.read_pixels(
        &info,
        &mut pixels,
        row,
        (0, 0),
        sk::image::CachingHint::Allow
    ));
    let (w, h) = (image.width() as u32, image.height() as u32);
    let ours_image = pr::Pixmap::from_rgba8_premultiplied(w, h, pixels).expect("image");
    let m = our_mode(mode);
    Bench {
        name: format!("blendmicro_sprite_{}", mode.name()),
        ours: Box::new(move |c, loops| {
            let paint = pr::Paint {
                blend_mode: m,
                ..pr::Paint::default()
            };
            for _ in 0..loops {
                for _ in 0..10 {
                    c.draw_image(
                        black_box(&ours_image),
                        pr::Transform::IDENTITY,
                        pr::FilterQuality::Nearest,
                        &paint,
                    );
                }
            }
        }),
        skia: Box::new(move |c, loops| {
            let mut random = SkRandom::new(0);
            for _ in 0..loops {
                let mut paint = sk::Paint::default();
                paint.set_blend_mode(mode);
                paint.set_color(sk::Color::new(random.next_u()));
                paint.set_alpha_f(1.0);
                for _ in 0..10 {
                    c.draw_image(black_box(&image), (0, 0), Some(&paint));
                }
            }
        }),
    }
}

/// bench/RectBench.cpp, `RectBench(shift, 0, true)`: `rects_<shift>_aa`.
fn rects(shift: u32) -> Bench {
    const N: usize = 300;
    let mut rand = SkRandom::new(0);
    let mut rects = Vec::with_capacity(N);
    for _ in 0..N {
        let mut x = (rand.next_u() % W as u32) as i32;
        let mut y = (rand.next_u() % H as u32) as i32;
        let mut w = (rand.next_u() % W as u32) as i32;
        let mut h = (rand.next_u() % H as u32) as i32;
        w >>= shift;
        h >>= shift;
        x -= w / 2;
        y -= h / 2;
        let third = 1.0 / 3.0;
        let r = sk::Rect::from_xywh(x as f32 + third, y as f32 + third, w as f32, h as f32);
        rects.push((r, rand.next_u() | 0xFF80_8080));
    }
    let theirs = rects.clone();
    Bench {
        name: format!("rects_{shift}_aa"),
        ours: Box::new(move |c, loops| {
            for i in 0..loops {
                let (r, color) = rects[i % N];
                let paint = pr::Paint::solid(our_color(color));
                let rect = pr::Rect::from_xywh(r.left, r.top, r.width(), r.height());
                c.fill_rect(black_box(rect), pr::Transform::IDENTITY, &paint);
            }
        }),
        skia: Box::new(move |c, loops| {
            let mut paint = sk::Paint::default();
            for i in 0..loops {
                let (r, color) = theirs[i % N];
                paint.set_color(sk::Color::new(color));
                paint.set_anti_alias(true);
                c.draw_rect(black_box(r), &paint);
            }
        }),
    }
}

/// bench/AAClipBench.cpp, `AAClipBench(true, true)`: `aaclip_path_AA`. The
/// clip rectangle is the bench's member state, moved on every loop.
fn aaclip_path() -> Bench {
    let start = sk::Rect::from_ltrb(10.5, 10.5, 50.5, 50.5);
    let (mut ours_clip, mut skia_clip) = (start, start);
    let draw = sk::Rect::from_wh(100.0, 100.0);
    Bench {
        name: "aaclip_path_AA".into(),
        ours: Box::new(move |c, loops| {
            let paint = pr::Paint::solid(pr::Color::BLACK);
            let rect = pr::Rect::from_xywh(0.0, 0.0, draw.width(), draw.height());
            for i in 0..loops {
                ours_clip.offset((if i % 2 == 0 { 10.0 } else { -10.0 }, 0.0));
                let path = our_rrect(ours_clip, 5.0);
                c.save();
                c.clip_path(&path, pr::FillRule::NonZero, pr::Transform::IDENTITY, true);
                c.fill_rect(rect, pr::Transform::IDENTITY, &paint);
                c.restore();
            }
        }),
        skia: Box::new(move |c, loops| {
            let mut paint = sk::Paint::default();
            paint.set_anti_alias(true);
            for i in 0..loops {
                skia_clip.offset((if i % 2 == 0 { 10.0 } else { -10.0 }, 0.0));
                let path = sk::Path::rrect(sk::RRect::new_rect_xy(skia_clip, 5.0, 5.0), None);
                c.save();
                c.clip_path(&path, sk::ClipOp::Intersect, true);
                c.draw_rect(draw, &paint);
                c.restore();
            }
        }),
    }
}

/// bench/AAClipBench.cpp, `NestedAAClipBench(true)`: `nested_aaclip_AA`.
fn nested_aaclip() -> Bench {
    const DEPTH: usize = 3;
    const SIZE: f32 = 400.0;
    let mut sizes = [(SIZE, SIZE); DEPTH + 1];
    for i in 1..=DEPTH {
        sizes[i] = (sizes[i - 1].0 / 2.0, sizes[i - 1].1 / 2.0);
    }
    /// The clip rectangles and fill colour of each leaf, in drawing order,
    /// for one loop (the colour comes from the bench's member SkRandom).
    fn walk(
        sizes: &[(f32, f32)],
        depth: usize,
        offset: (f32, f32),
        random: &mut SkRandom,
        stack: &mut Vec<sk::Rect>,
        out: &mut Vec<(Vec<sk::Rect>, u32)>,
    ) {
        let (w, h) = sizes[depth];
        stack.push(sk::Rect::from_xywh(offset.0, offset.1, w, h));
        if depth == DEPTH {
            out.push((stack.clone(), 0xff00_0000 | random.next_u()));
        } else {
            let (cw, ch) = sizes[depth + 1];
            for child in [
                offset,
                (offset.0 + cw, offset.1 + ch),
                (offset.0 + cw, offset.1),
                (offset.0, offset.1 + ch),
            ] {
                walk(sizes, depth + 1, child, random, stack, out);
            }
        }
        stack.pop();
    }
    let (mut ours_random, mut skia_random) = (SkRandom::new(0), SkRandom::new(0));
    let draw = sk::Rect::from_wh(SIZE, SIZE);
    Bench {
        name: "nested_aaclip_AA".into(),
        ours: Box::new(move |c, loops| {
            let rect = pr::Rect::from_xywh(0.0, 0.0, SIZE, SIZE);
            for _ in 0..loops {
                let mut leaves = Vec::new();
                walk(
                    &sizes,
                    0,
                    (0.0, 0.0),
                    &mut ours_random,
                    &mut Vec::new(),
                    &mut leaves,
                );
                // Replay the recursion: a clip per level, saved and restored.
                let mut open: Vec<sk::Rect> = Vec::new();
                for (stack, color) in leaves {
                    let keep = open.iter().zip(&stack).take_while(|(a, b)| a == b).count();
                    while open.len() > keep {
                        c.restore();
                        open.pop();
                    }
                    for r in &stack[keep..] {
                        c.save();
                        c.clip_path(
                            &our_rrect(*r, 3.0),
                            pr::FillRule::NonZero,
                            pr::Transform::IDENTITY,
                            true,
                        );
                        open.push(*r);
                    }
                    c.fill_rect(
                        rect,
                        pr::Transform::IDENTITY,
                        &pr::Paint::solid(our_color(color)),
                    );
                }
                while open.pop().is_some() {
                    c.restore();
                }
            }
        }),
        skia: Box::new(move |c, loops| {
            fn recurse(
                c: &sk::Canvas,
                sizes: &[(f32, f32)],
                depth: usize,
                offset: (f32, f32),
                random: &mut SkRandom,
                draw: sk::Rect,
            ) {
                c.save();
                let (w, h) = sizes[depth];
                let r = sk::Rect::from_xywh(offset.0, offset.1, w, h);
                let path = sk::Path::rrect(sk::RRect::new_rect_xy(r, 3.0, 3.0), None);
                c.clip_path(&path, sk::ClipOp::Intersect, true);
                if depth == DEPTH {
                    let mut paint = sk::Paint::default();
                    paint.set_color(sk::Color::new(0xff00_0000 | random.next_u()));
                    paint.set_anti_alias(true);
                    c.draw_rect(draw, &paint);
                } else {
                    let (cw, ch) = sizes[depth + 1];
                    for child in [
                        offset,
                        (offset.0 + cw, offset.1 + ch),
                        (offset.0 + cw, offset.1),
                        (offset.0, offset.1 + ch),
                    ] {
                        recurse(c, sizes, depth + 1, child, random, draw);
                    }
                }
                c.restore();
            }
            for _ in 0..loops {
                recurse(c, &sizes, 0, (0.0, 0.0), &mut skia_random, draw);
            }
        }),
    }
}

/// bench/PathBench.cpp, `PathBench` subclasses with `FLAGS00` (small) or
/// `FLAGS10` (big: scaled by 10): `path_fill_<size>_<name>`.
fn path_fill(name: &str, shape: Shape, big: bool) -> Bench {
    let scale = if big { 10.0 } else { 1.0 };
    let ours_path = shape.ours(scale);
    let skia_path = shape.skia(scale);
    Bench {
        name: format!("path_fill_{}_{name}", if big { "big" } else { "small" }),
        ours: Box::new(move |c, loops| {
            let paint = pr::Paint::solid(pr::Color::BLACK);
            for _ in 0..loops {
                c.fill_path(
                    black_box(&ours_path),
                    pr::FillRule::NonZero,
                    pr::Transform::IDENTITY,
                    &paint,
                );
            }
        }),
        skia: Box::new(move |c, loops| {
            let mut paint = sk::Paint::default();
            paint.set_anti_alias(true);
            for _ in 0..loops {
                c.draw_path(black_box(&skia_path), &paint);
            }
        }),
    }
}

fn path_benches() -> Vec<Bench> {
    let triangle = Shape::Polygon(vec![(10.0, 10.0), (15.0, 5.0), (20.0, 20.0)], true);
    let oval = Shape::Oval(sk::Rect::from_ltrb(10.0, 10.0, 23.0, 20.0));
    let circle = Shape::Circle(20.0, 20.0, 10.0);
    let concave = Shape::Polygon(
        vec![(10.0, 10.0), (15.0, 10.0), (15.0, 5.0), (40.0, 40.0)],
        true,
    );
    let convex = Shape::Polygon(vec![(10.0, 10.0), (15.0, 10.0), (40.0, 50.0)], true);
    let sawtooth = {
        let (mut x, y) = (20.0f32, 20.0f32);
        let (x0, dx, dy) = (x, 5.0, 10.0);
        let mut pts = vec![(x, y)];
        for _ in 0..32 {
            x += dx;
            pts.push((x, y - dy));
            x += dx;
            pts.push((x, y + dy));
        }
        pts.push((x, y + 2.0 * dy));
        pts.push((x0, y + 2.0 * dy));
        Shape::Polygon(pts, true)
    };
    let long_curved = {
        let mut rand = SkRandom::new(12);
        let quads = (0..100)
            .map(|_| {
                let mut v = [0.0f32; 4];
                for (k, c) in v.iter_mut().enumerate() {
                    *c = rand.next_u_scalar1() * if k % 2 == 0 { 640.0 } else { 480.0 };
                }
                v
            })
            .collect();
        Shape::Quads(quads)
    };
    let long_line = {
        let mut rand = SkRandom::new(0);
        let pts = (0..100)
            .map(|_| {
                let x = rand.next_u_scalar1() * 640.0;
                (x, rand.next_u_scalar1() * 480.0)
            })
            .collect();
        Shape::Polygon(pts, false)
    };
    vec![
        path_fill("triangle", triangle.clone(), false),
        path_fill("triangle", triangle, true),
        path_fill(
            "rect",
            Shape::Rect(sk::Rect::from_ltrb(10.0, 10.0, 20.0, 20.0)),
            false,
        ),
        path_fill("oval", oval.clone(), false),
        path_fill("oval", oval, true),
        path_fill("circle", circle.clone(), false),
        path_fill("circle", circle, true),
        path_fill("concave_aaa", concave.clone(), false),
        path_fill("concave_aaa", concave, true),
        path_fill("convex_aaa", convex.clone(), false),
        path_fill("convex_aaa", convex, true),
        path_fill("sawtooth", sawtooth, false),
        path_fill("long_curved", long_curved, false),
        path_fill("long_line", long_line, false),
    ]
}

fn surface() -> sk::Surface {
    let info = sk::ImageInfo::new((W, H), sk::ColorType::RGBA8888, sk::AlphaType::Premul, None);
    sk::surfaces::raster(&info, None, None).expect("surface")
}

fn stats(v: &mut [f64]) -> (f64, f64) {
    v.sort_by(f64::total_cmp);
    (v[0], v[v.len() / 2])
}

/// nanobench's CPU method: clear the canvas to white (untimed), then time
/// `loops` iterations of the bench; `loops` is tuned so one sample takes at
/// least `SAMPLE_MS`. Ours and Skia alternate sample by sample.
fn run(mut bench: Bench, samples: usize) {
    const SAMPLE_MS: f64 = 2.0;
    let mut ours = pr::Canvas::new(W as u32, H as u32).expect("canvas");
    let mut skia = surface();
    let mut time_ours = |loops: usize, b: &mut Bench| {
        ours.clear(pr::Color::WHITE);
        let t = Instant::now();
        (b.ours)(&mut ours, loops);
        t.elapsed().as_secs_f64() * 1e3
    };
    let mut time_skia = |loops: usize, b: &mut Bench| {
        skia.canvas().clear(sk::Color::WHITE);
        let t = Instant::now();
        (b.skia)(skia.canvas(), loops);
        t.elapsed().as_secs_f64() * 1e3
    };
    let mut loops = 1usize;
    while time_ours(loops, &mut bench).max(time_skia(loops, &mut bench)) < SAMPLE_MS
        && loops < 1 << 24
    {
        loops *= 2;
    }
    let (mut a, mut b) = (Vec::new(), Vec::new());
    for s in 0..samples {
        if s % 2 == 0 {
            a.push(time_ours(loops, &mut bench) / loops as f64);
            b.push(time_skia(loops, &mut bench) / loops as f64);
        } else {
            b.push(time_skia(loops, &mut bench) / loops as f64);
            a.push(time_ours(loops, &mut bench) / loops as f64);
        }
    }
    let ((oa, ma), (ob, mb)) = (stats(&mut a), stats(&mut b));
    println!(
        "| `{}` | {loops} | {:.4} | {:.4} | {:.4} | {:.4} | {:.2}x | {:.2}x |",
        bench.name,
        oa * 1e3,
        ma * 1e3,
        ob * 1e3,
        mb * 1e3,
        ob / oa,
        mb / ma
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let samples = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(20);
    let filter = args.get(2).cloned().unwrap_or_default();
    let resources = args
        .iter()
        .position(|a| a == "--resources")
        .and_then(|i| args.get(i + 1))
        .cloned()
        .unwrap_or_else(|| "resources".into());
    let png = std::fs::read(format!("{resources}/images/color_wheel.png"))
        .expect("color_wheel.png from Skia's resources (see README.md)");
    let modes = [
        sk::BlendMode::SrcOver,
        sk::BlendMode::Multiply,
        sk::BlendMode::Overlay,
        sk::BlendMode::SoftLight,
        sk::BlendMode::Luminosity,
    ];
    let mut benches: Vec<Bench> = Vec::new();
    for mode in modes {
        benches.push(blend_rect(mode));
        benches.push(blend_sprite(mode, &png));
    }
    benches.push(rects(1));
    benches.push(rects(3));
    benches.push(aaclip_path());
    benches.push(nested_aaclip());
    benches.extend(path_benches());
    println!(
        "| nanobench workload | loops | ours min µs | ours median µs | Skia min µs | Skia median µs | speedup (min) | speedup (median) |"
    );
    println!("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |");
    for bench in benches {
        if bench.name.contains(&filter) {
            run(bench, samples);
        }
    }
}
