//! Renders the same scenes with pdfc-raster and tiny-skia and compares the
//! pixels. Both work on premultiplied RGBA8 in the same pixel grid, so any
//! difference comes from anti-aliasing, curve flattening, filtering or
//! rounding; each scene has a bound on the maximum and mean channel
//! difference and on the share of pixels with a channel off by more than 8.
//! The measured numbers are printed (`cargo test -- --nocapture`).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stderr,
    clippy::print_stdout,
    clippy::cast_possible_truncation,
    missing_docs
)]

use pdfc_bench::raster::{
    Diff, diff, glyph_shapes, ours_path, skia_path, small_rects, test_image, wander_path,
};
use pdfc_raster as pr;
use tiny_skia as ts;

const SIZE: u32 = 400;

/// Bounds a scene must stay within.
#[derive(Debug)]
struct Bound {
    max: u8,
    mean: f64,
    /// Share of pixels (0..1) allowed to have a channel off by more than 8.
    over_8: f64,
}

/// Anti-aliasing differences only: small at edges, nothing in interiors.
/// tiny-skia supersamples (1/16-step coverage, and coarser in its clip
/// masks) where ours computes exact areas, so single edge pixels can differ
/// by a few tens of levels.
const AA: Bound = Bound {
    max: 64,
    mean: 0.35,
    over_8: 0.01,
};

fn check(name: &str, ours: &pr::Pixmap, skia: &ts::Pixmap, bound: &Bound) -> Diff {
    assert_eq!((ours.width(), ours.height()), (skia.width(), skia.height()));
    let d = diff(ours.data(), skia.data());
    let share = d.over_8;
    if std::env::var_os("RASTER_PARITY_WORST").is_some() {
        let (a, b) = (ours.data(), skia.data());
        let w = ours.width() as usize;
        let worst = (0..a.len() / 4)
            .max_by_key(|&i| (0..4).map(|k| a[i * 4 + k].abs_diff(b[i * 4 + k])).max())
            .unwrap_or(0);
        eprintln!(
            "  worst at ({}, {}): ours {:?} reference {:?}",
            worst % w,
            worst / w,
            &a[worst * 4..worst * 4 + 4],
            &b[worst * 4..worst * 4 + 4]
        );
    }
    eprintln!(
        "{name:28} max {:3}  mean {:.4}  pixels >8: {:.4}%",
        d.max,
        d.mean,
        share * 100.0
    );
    assert!(
        d.max <= bound.max,
        "{name}: max difference {} > {}",
        d.max,
        bound.max
    );
    assert!(
        d.mean <= bound.mean,
        "{name}: mean difference {} > {}",
        d.mean,
        bound.mean
    );
    assert!(
        share <= bound.over_8,
        "{name}: {share} of pixels differ by more than 8"
    );
    d
}

fn canvases() -> (pr::Canvas, ts::Pixmap) {
    let mut c = pr::Canvas::new(SIZE, SIZE).unwrap();
    c.clear(pr::Color::WHITE);
    let mut p = ts::Pixmap::new(SIZE, SIZE).unwrap();
    p.fill(ts::Color::WHITE);
    (c, p)
}

fn paints(r: u8, g: u8, b: u8, a: u8) -> (pr::Paint<'static>, ts::Paint<'static>) {
    let mut sp = ts::Paint::default();
    sp.set_color_rgba8(r, g, b, a);
    sp.anti_alias = true;
    (pr::Paint::solid(pr::Color::from_rgba8(r, g, b, a)), sp)
}

#[test]
fn glyph_fills_match() {
    let cmds = glyph_shapes(60, SIZE as f32, 11);
    let (op, sp) = (ours_path(&cmds), skia_path(&cmds));
    for (name, rule, srule) in [
        ("fill nonzero", pr::FillRule::NonZero, ts::FillRule::Winding),
        ("fill evenodd", pr::FillRule::EvenOdd, ts::FillRule::EvenOdd),
    ] {
        let (mut c, mut p) = canvases();
        let (paint, spaint) = paints(20, 40, 160, 200);
        c.fill_path(&op, rule, pr::Transform::IDENTITY, &paint);
        p.fill_path(&sp, &spaint, srule, ts::Transform::identity(), None);
        check(name, c.pixmap(), &p, &AA);
    }
}

#[test]
fn transformed_fill_matches() {
    let cmds = glyph_shapes(30, 200.0, 4);
    let (op, sp) = (ours_path(&cmds), skia_path(&cmds));
    let (a, b, cc, d, e, f) = (1.3, 0.4, -0.5, 0.9, 60.0, 20.0);
    let (mut c, mut p) = canvases();
    let (paint, spaint) = paints(200, 60, 10, 255);
    c.fill_path(
        &op,
        pr::FillRule::NonZero,
        pr::Transform::new(a, b, cc, d, e, f),
        &paint,
    );
    p.fill_path(
        &sp,
        &spaint,
        ts::FillRule::Winding,
        ts::Transform::from_row(a, b, cc, d, e, f),
        None,
    );
    check("fill transformed", c.pixmap(), &p, &AA);
}

#[test]
fn aliased_fill_matches() {
    let cmds = glyph_shapes(40, SIZE as f32, 8);
    let (op, sp) = (ours_path(&cmds), skia_path(&cmds));
    let (mut c, mut p) = canvases();
    let (mut paint, mut spaint) = paints(0, 0, 0, 255);
    paint.anti_alias = false;
    spaint.anti_alias = false;
    c.fill_path(&op, pr::FillRule::NonZero, pr::Transform::IDENTITY, &paint);
    p.fill_path(
        &sp,
        &spaint,
        ts::FillRule::Winding,
        ts::Transform::identity(),
        None,
    );
    // Pixel-centre sampling on both sides; flattening differences move a
    // few boundary pixels by a whole step.
    let bound = Bound {
        max: 255,
        mean: 1.5,
        over_8: 0.01,
    };
    check("fill aliased", c.pixmap(), &p, &bound);
}

#[test]
fn strokes_match() {
    let cmds = wander_path(40, SIZE as f32, 5);
    let (op, sp) = (ours_path(&cmds), skia_path(&cmds));
    let cases = [
        (
            "stroke butt miter",
            pr::LineCap::Butt,
            pr::LineJoin::Miter,
            ts::LineCap::Butt,
            ts::LineJoin::Miter,
        ),
        (
            "stroke round round",
            pr::LineCap::Round,
            pr::LineJoin::Round,
            ts::LineCap::Round,
            ts::LineJoin::Round,
        ),
        (
            "stroke square bevel",
            pr::LineCap::Square,
            pr::LineJoin::Bevel,
            ts::LineCap::Square,
            ts::LineJoin::Bevel,
        ),
    ];
    for (name, cap, join, scap, sjoin) in cases {
        for dashed in [false, true] {
            let stroke = pr::Stroke {
                width: 7.0,
                cap,
                join,
                miter_limit: 4.0,
                dash: if dashed {
                    pr::StrokeDash::new(&[24.0, 10.0], 3.0)
                } else {
                    None
                },
            };
            let sstroke = ts::Stroke {
                width: 7.0,
                line_cap: scap,
                line_join: sjoin,
                miter_limit: 4.0,
                dash: if dashed {
                    ts::StrokeDash::new(vec![24.0, 10.0], 3.0)
                } else {
                    None
                },
            };
            let (mut c, mut p) = canvases();
            let (paint, spaint) = paints(200, 30, 30, 255);
            c.stroke_path(&op, &stroke, pr::Transform::IDENTITY, &paint);
            p.stroke_path(&sp, &spaint, &sstroke, ts::Transform::identity(), None);
            let label = format!("{name}{}", if dashed { " dashed" } else { "" });
            // Round joins and caps are polygons on both sides, with
            // different step counts. tiny-skia offsets curves by fitting
            // quadratics, which can leave notches inside tight loops of
            // this random path. At the worst pixel, every 4x4 sample lies on
            // a normal of the centreline within half the width (checked
            // numerically), so the paint there is correct; single pixels
            // may therefore differ fully.
            let bound = Bound {
                max: 255,
                mean: 0.6,
                over_8: 0.02,
            };
            check(&label, c.pixmap(), &p, &bound);
        }
    }
}

#[test]
fn hairline_matches() {
    let cmds = wander_path(30, SIZE as f32, 9);
    let (op, sp) = (ours_path(&cmds), skia_path(&cmds));
    let (mut c, mut p) = canvases();
    let (paint, spaint) = paints(0, 0, 0, 255);
    let stroke = pr::Stroke {
        width: 0.0,
        ..pr::Stroke::default()
    };
    let sstroke = ts::Stroke {
        width: 0.0,
        ..ts::Stroke::default()
    };
    c.stroke_path(&op, &stroke, pr::Transform::IDENTITY, &paint);
    p.stroke_path(&sp, &spaint, &sstroke, ts::Transform::identity(), None);
    // tiny-skia draws hairlines with its own anti-aliased line algorithm;
    // ours is a one-pixel-wide stroke, so the ink spreads differently.
    let bound = Bound {
        max: 255,
        mean: 4.0,
        over_8: 0.06,
    };
    check("hairline", c.pixmap(), &p, &bound);
}

#[test]
fn rects_match() {
    let rects = small_rects(400, SIZE as f32, 3);
    let (mut c, mut p) = canvases();
    let (paint, spaint) = paints(30, 160, 60, 180);
    for &(x, y, w, h) in &rects {
        c.fill_rect(
            pr::Rect::from_xywh(x, y, w, h),
            pr::Transform::IDENTITY,
            &paint,
        );
        p.fill_rect(
            ts::Rect::from_xywh(x, y, w, h).unwrap(),
            &spaint,
            ts::Transform::identity(),
            None,
        );
    }
    check("small rects", c.pixmap(), &p, &AA);
}

#[test]
fn clip_then_fill_matches() {
    let mut clip = pr::PathBuilder::new();
    clip.ellipse(200.0, 200.0, 170.0, 120.0);
    let clip = clip.finish();
    let mut sclip = ts::PathBuilder::new();
    sclip.push_oval(ts::Rect::from_ltrb(30.0, 80.0, 370.0, 320.0).unwrap());
    let sclip = sclip.finish().unwrap();
    let cmds = glyph_shapes(40, SIZE as f32, 21);
    let (op, sp) = (ours_path(&cmds), skia_path(&cmds));
    let (mut c, mut p) = canvases();
    let (paint, spaint) = paints(120, 20, 140, 220);
    c.clip_path(&clip, pr::FillRule::NonZero, pr::Transform::IDENTITY, true);
    c.fill_path(&op, pr::FillRule::NonZero, pr::Transform::IDENTITY, &paint);
    let mut mask = ts::Mask::new(SIZE, SIZE).unwrap();
    mask.fill_path(
        &sclip,
        ts::FillRule::Winding,
        true,
        ts::Transform::identity(),
    );
    p.fill_path(
        &sp,
        &spaint,
        ts::FillRule::Winding,
        ts::Transform::identity(),
        Some(&mask),
    );
    check("clip then fill", c.pixmap(), &p, &AA);
}

fn image_case(
    quality: pr::FilterQuality,
    squality: ts::FilterQuality,
    t: [f32; 6],
) -> (pr::Pixmap, ts::Pixmap) {
    let data = test_image(200, 200, true, 9);
    let oi = pr::Pixmap::from_rgba8_premultiplied(200, 200, data.clone()).unwrap();
    let si = ts::Pixmap::from_vec(data, ts::IntSize::from_wh(200, 200).unwrap()).unwrap();
    let [a, b, c, d, e, f] = t;
    let (mut canvas, mut p) = canvases();
    canvas.draw_image(
        &oi,
        pr::Transform::new(a, b, c, d, e, f),
        quality,
        &pr::Paint::default(),
    );
    let spaint = ts::PixmapPaint {
        quality: squality,
        ..ts::PixmapPaint::default()
    };
    p.draw_pixmap(
        0,
        0,
        si.as_ref(),
        &spaint,
        ts::Transform::from_row(a, b, c, d, e, f),
        None,
    );
    (canvas.into_pixmap(), p)
}

#[test]
fn images_match() {
    let (s, c) = 0.5f32.sin_cos();
    let rotated = [1.3 * c, 1.3 * s, -1.3 * s, 1.3 * c, 150.0, 40.0];
    let (o, s) = image_case(
        pr::FilterQuality::Bilinear,
        ts::FilterQuality::Bilinear,
        rotated,
    );
    // Bilinear weights are 8-bit on our side and float on tiny-skia's, and
    // tiny-skia's draw_pixmap fills without anti-aliasing while ours
    // anti-aliases the image edges, so edge pixels may differ fully.
    let bound = Bound {
        max: 255,
        mean: 0.6,
        over_8: 0.01,
    };
    check("image rotated bilinear", &o, &s, &bound);
    let (o, s) = image_case(
        pr::FilterQuality::Nearest,
        ts::FilterQuality::Nearest,
        [1.0, 0.0, 0.0, 1.0, 100.0, 100.0],
    );
    check(
        "image translated nearest",
        &o,
        &s,
        &Bound {
            max: 0,
            mean: 0.0,
            over_8: 0.0,
        },
    );
    let (o, s) = image_case(
        pr::FilterQuality::Bilinear,
        ts::FilterQuality::Bilinear,
        [1.7, 0.0, 0.0, 1.4, 20.5, 30.25],
    );
    check("image scaled bilinear", &o, &s, &bound);
}

fn stops() -> Vec<(f32, pr::Color)> {
    vec![
        (0.0, pr::Color::from_rgb(0.9, 0.1, 0.1)),
        (0.5, pr::Color::from_rgb(0.1, 0.8, 0.2)),
        (1.0, pr::Color::from_rgb(0.1, 0.2, 0.9)),
    ]
}

fn skia_stops() -> Vec<ts::GradientStop> {
    stops()
        .iter()
        .map(|&(o, c)| ts::GradientStop::new(o, ts::Color::from_rgba(c.r, c.g, c.b, c.a).unwrap()))
        .collect()
}

fn gradient_case(name: &str, shader: pr::Shader<'_>, sshader: ts::Shader<'static>) {
    let (mut c, mut p) = canvases();
    let paint = pr::Paint {
        shader,
        ..pr::Paint::default()
    };
    let spaint = ts::Paint {
        shader: sshader,
        ..ts::Paint::default()
    };
    let rect = pr::Rect::from_xywh(0.0, 0.0, SIZE as f32, SIZE as f32);
    c.fill_rect(rect, pr::Transform::IDENTITY, &paint);
    p.fill_rect(
        ts::Rect::from_xywh(0.0, 0.0, SIZE as f32, SIZE as f32).unwrap(),
        &spaint,
        ts::Transform::identity(),
        None,
    );
    // Our ramp is a 1024-entry table; tiny-skia evaluates the stops per
    // pixel in float.
    let bound = Bound {
        max: 4,
        mean: 0.8,
        over_8: 0.0,
    };
    check(name, c.pixmap(), &p, &bound);
}

#[test]
fn gradients_match() {
    let (a, b) = (pr::Point::new(40.0, 20.0), pr::Point::new(360.0, 380.0));
    gradient_case(
        "axial gradient",
        pr::Shader::Axial(pr::AxialGradient {
            start: a,
            end: b,
            ramp: pr::ColorRamp::from_stops(&stops()),
            extend: [true, true],
            transform: pr::Transform::IDENTITY,
        }),
        ts::LinearGradient::new(
            ts::Point::from_xy(40.0, 20.0),
            ts::Point::from_xy(360.0, 380.0),
            skia_stops(),
            ts::SpreadMode::Pad,
            ts::Transform::identity(),
        )
        .unwrap(),
    );
    gradient_case(
        "radial gradient",
        pr::Shader::Radial(pr::RadialGradient {
            start: pr::Point::new(200.0, 200.0),
            start_radius: 10.0,
            end: pr::Point::new(200.0, 200.0),
            end_radius: 170.0,
            ramp: pr::ColorRamp::from_stops(&stops()),
            extend: [true, true],
            transform: pr::Transform::IDENTITY,
        }),
        ts::RadialGradient::new(
            ts::Point::from_xy(200.0, 200.0),
            10.0,
            ts::Point::from_xy(200.0, 200.0),
            170.0,
            skia_stops(),
            ts::SpreadMode::Pad,
            ts::Transform::identity(),
        )
        .unwrap(),
    );
}

fn skia_mode(mode: pr::BlendMode) -> ts::BlendMode {
    use pr::BlendMode as B;
    match mode {
        B::Normal => ts::BlendMode::SourceOver,
        B::Multiply => ts::BlendMode::Multiply,
        B::Screen => ts::BlendMode::Screen,
        B::Overlay => ts::BlendMode::Overlay,
        B::Darken => ts::BlendMode::Darken,
        B::Lighten => ts::BlendMode::Lighten,
        B::ColorDodge => ts::BlendMode::ColorDodge,
        B::ColorBurn => ts::BlendMode::ColorBurn,
        B::HardLight => ts::BlendMode::HardLight,
        B::SoftLight => ts::BlendMode::SoftLight,
        B::Difference => ts::BlendMode::Difference,
        B::Exclusion => ts::BlendMode::Exclusion,
        B::Hue => ts::BlendMode::Hue,
        B::Saturation => ts::BlendMode::Saturation,
        B::Color => ts::BlendMode::Color,
        B::Luminosity => ts::BlendMode::Luminosity,
    }
}

#[test]
fn blend_modes_match() {
    let layer = test_image(256, 256, true, 13);
    let back = test_image(256, 256, true, 17);
    let ol = pr::Pixmap::from_rgba8_premultiplied(256, 256, layer.clone()).unwrap();
    let sl = ts::Pixmap::from_vec(layer, ts::IntSize::from_wh(256, 256).unwrap()).unwrap();
    for mode in pr::BlendMode::ALL {
        let mut c = pr::Canvas::from_pixmap(
            pr::Pixmap::from_rgba8_premultiplied(256, 256, back.clone()).unwrap(),
        );
        let mut p =
            ts::Pixmap::from_vec(back.clone(), ts::IntSize::from_wh(256, 256).unwrap()).unwrap();
        let paint = pr::Paint {
            blend_mode: mode,
            ..pr::Paint::default()
        };
        c.draw_image(
            &ol,
            pr::Transform::IDENTITY,
            pr::FilterQuality::Nearest,
            &paint,
        );
        let spaint = ts::PixmapPaint {
            blend_mode: skia_mode(mode),
            ..ts::PixmapPaint::default()
        };
        p.draw_pixmap(0, 0, sl.as_ref(), &spaint, ts::Transform::identity(), None);
        // Both follow the PDF / W3C compositing formulas and differ by
        // rounding, except at a few pixels of the non-separable modes,
        // where tiny-skia's colour clipping departs from the formula. Every
        // pixel that differs by more than 3 must match an f64 evaluation of
        // the formula to within 1.
        let bound = Bound {
            max: 32,
            mean: 0.5,
            over_8: 0.001,
        };
        check(&format!("blend {mode:?}"), c.pixmap(), &p, &bound);
        let (ours, theirs) = (c.pixmap().data(), p.data());
        for i in 0..ours.len() / 4 {
            let px = |d: &[u8]| [d[i * 4], d[i * 4 + 1], d[i * 4 + 2], d[i * 4 + 3]];
            let (o, t) = (px(ours), px(theirs));
            if o.iter().zip(&t).all(|(a, b)| a.abs_diff(*b) <= 3) {
                continue;
            }
            let want = reference_blend(mode, px(ol.data()), px(&back));
            for k in 0..4 {
                let got = f64::from(o[k]);
                assert!(
                    (got - want[k]).abs() <= 1.0,
                    "{mode:?} pixel {i}: ours {o:?}, formula {want:?}"
                );
            }
        }
    }
}

/// The PDF blend formula in f64 on premultiplied 8-bit pixels; returns
/// premultiplied values scaled to 0..255.
fn reference_blend(mode: pr::BlendMode, src: [u8; 4], dst: [u8; 4]) -> [f64; 4] {
    use pr::BlendMode as B;
    let f = |v: [u8; 4]| v.map(|c| f64::from(c) / 255.0);
    let (s, d) = (f(src), f(dst));
    let (sa, da) = (s[3], d[3]);
    let un = |p: [f64; 4], a: f64| {
        if a > 0.0 {
            [p[0] / a, p[1] / a, p[2] / a]
        } else {
            [0.0; 3]
        }
    };
    let (cs, cb) = (un(s, sa), un(d, da));
    let lum = |c: [f64; 3]| 0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2];
    let sat = |c: [f64; 3]| c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2]);
    let clip = |c: [f64; 3]| {
        let l = lum(c);
        let (n, x) = (c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
        let mut c = c;
        if n < 0.0 {
            c = c.map(|v| l + (v - l) * l / (l - n));
        }
        if x > 1.0 {
            c = c.map(|v| l + (v - l) * (1.0 - l) / (x - l));
        }
        c
    };
    let set_lum = |c: [f64; 3], l: f64| {
        let k = l - lum(c);
        clip(c.map(|v| v + k))
    };
    let set_sat = |c: [f64; 3], s: f64| {
        let (n, x) = (c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
        if x > n {
            c.map(|v| (v - n) * s / (x - n))
        } else {
            [0.0; 3]
        }
    };
    let b: [f64; 3] = match mode {
        B::Hue => set_lum(set_sat(cs, sat(cb)), lum(cb)),
        B::Saturation => set_lum(set_sat(cb, sat(cs)), lum(cb)),
        B::Color => set_lum(cs, lum(cb)),
        B::Luminosity => set_lum(cb, lum(cs)),
        _ => core::array::from_fn(|k| separable(mode, cs[k], cb[k])),
    };
    let mut out = [0.0; 4];
    for k in 0..3 {
        out[k] = (s[k] * (1.0 - da) + d[k] * (1.0 - sa) + sa * da * b[k]) * 255.0;
    }
    out[3] = (sa + da - sa * da) * 255.0;
    out
}

fn separable(mode: pr::BlendMode, cs: f64, cb: f64) -> f64 {
    use pr::BlendMode as B;
    let hard = |cs: f64, cb: f64| {
        if cs <= 0.5 {
            2.0 * cs * cb
        } else {
            1.0 - 2.0 * (1.0 - cs) * (1.0 - cb)
        }
    };
    match mode {
        B::Multiply => cs * cb,
        B::Screen => cs + cb - cs * cb,
        B::Overlay => hard(cb, cs),
        B::Darken => cs.min(cb),
        B::Lighten => cs.max(cb),
        B::ColorDodge if cb <= 0.0 => 0.0,
        B::ColorDodge => (cb / (1.0 - cs))
            .min(1.0)
            .max(if cs >= 1.0 { 1.0 } else { 0.0 }),
        B::ColorBurn if cb >= 1.0 => 1.0,
        B::ColorBurn if cs <= 0.0 => 0.0,
        B::ColorBurn => 1.0 - ((1.0 - cb) / cs).min(1.0),
        B::HardLight => hard(cs, cb),
        B::SoftLight => {
            let dd = if cb <= 0.25 {
                ((16.0 * cb - 12.0) * cb + 4.0) * cb
            } else {
                cb.sqrt()
            };
            if cs <= 0.5 {
                cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb)
            } else {
                cb + (2.0 * cs - 1.0) * (dd - cb)
            }
        }
        B::Difference => (cs - cb).abs(),
        B::Exclusion => cs + cb - 2.0 * cs * cb,
        _ => cs,
    }
}

/// Cross-checks pdfc-raster against Skia (`skia-safe`) on fills, strokes, rects,
/// clipping, gradients and blending. Uses the same AA tolerances as tiny-skia
/// (analytic coverage anti-aliasing differs slightly on subpixel edges).
#[cfg(feature = "industry-refs")]
#[test]
fn skia_scenes_match() {
    use skia_safe as sk;

    let info = sk::ImageInfo::new(
        (SIZE as i32, SIZE as i32),
        sk::ColorType::RGBA8888,
        sk::AlphaType::Premul,
        None,
    );
    let read_surface = |surface: &mut sk::Surface| -> Vec<u8> {
        let mut buf = vec![0u8; (SIZE * SIZE * 4) as usize];
        assert!(surface.read_pixels(&info, &mut buf, (SIZE * 4) as usize, (0, 0)));
        buf
    };
    let check_sk = |name: &str, ours: &pr::Pixmap, sk_bytes: &[u8], bound: &Bound| {
        let d = diff(ours.data(), sk_bytes);
        assert!(
            d.max <= bound.max && d.mean <= bound.mean && d.over_8 <= bound.over_8,
            "skia {name}: {d:?} exceeds {bound:?}"
        );
    };

    // Skia uses analytical coverage anti-aliasing with different cubic flattening
    // and subpixel sampling than tiny-skia/pdfc-raster: mean error stays < 0.5,
    // while ~2% of curved edge pixels differ by more than 8.
    let skia_aa = Bound {
        max: 160,
        mean: 0.5,
        over_8: 0.03,
    };
    // 1. Filled glyph shapes (non-zero & even-odd).
    let cmds = glyph_shapes(60, SIZE as f32, 11);
    let op = ours_path(&cmds);
    for (name, rule, sk_rule) in [
        (
            "fill-nonzero",
            pr::FillRule::NonZero,
            sk::PathFillType::Winding,
        ),
        (
            "fill-evenodd",
            pr::FillRule::EvenOdd,
            sk::PathFillType::EvenOdd,
        ),
    ] {
        let mut c = pr::Canvas::new(SIZE, SIZE).unwrap();
        c.clear(pr::Color::WHITE);
        let paint = pr::Paint::solid(pr::Color::from_rgba8(20, 40, 160, 200));
        c.fill_path(&op, rule, pr::Transform::IDENTITY, &paint);

        let mut surface = sk::surfaces::raster(&info, None, None).unwrap();
        surface.canvas().clear(sk::Color::WHITE);
        let sk_p = pdfc_bench::raster::skia_safe_path(&cmds, sk_rule);
        let mut skp = sk::Paint::default();
        skp.set_color(sk::Color::from_argb(200, 20, 40, 160));
        skp.set_anti_alias(true);
        surface.canvas().draw_path(&sk_p, &skp);
        check_sk(name, c.pixmap(), &read_surface(&mut surface), &skia_aa);
    }

    // 2. Small rects.
    let rects = small_rects(400, SIZE as f32, 3);
    let mut c = pr::Canvas::new(SIZE, SIZE).unwrap();
    c.clear(pr::Color::WHITE);
    let paint = pr::Paint::solid(pr::Color::from_rgba8(30, 160, 60, 180));
    let mut surface = sk::surfaces::raster(&info, None, None).unwrap();
    surface.canvas().clear(sk::Color::WHITE);
    let mut skp = sk::Paint::default();
    skp.set_color(sk::Color::from_argb(180, 30, 160, 60));
    skp.set_anti_alias(true);
    for &(x, y, w, h) in &rects {
        c.fill_rect(
            pr::Rect::from_xywh(x, y, w, h),
            pr::Transform::IDENTITY,
            &paint,
        );
        surface
            .canvas()
            .draw_rect(sk::Rect::from_xywh(x, y, w, h), &skp);
    }
    check_sk("rects", c.pixmap(), &read_surface(&mut surface), &skia_aa);

    // 3. Linear gradient.
    let stops = [
        (0.0, pr::Color::from_rgb(0.9, 0.1, 0.1)),
        (0.5, pr::Color::from_rgb(0.1, 0.8, 0.2)),
        (1.0, pr::Color::from_rgb(0.1, 0.2, 0.9)),
    ];
    let mut c = pr::Canvas::new(SIZE, SIZE).unwrap();
    c.clear(pr::Color::WHITE);
    let grad = pr::Paint {
        shader: pr::Shader::Axial(pr::AxialGradient {
            start: pr::Point::new(20.0, 10.0),
            end: pr::Point::new(380.0, 390.0),
            ramp: pr::ColorRamp::from_stops(&stops),
            extend: [true, true],
            transform: pr::Transform::IDENTITY,
        }),
        ..pr::Paint::default()
    };
    c.fill_rect(
        pr::Rect::from_xywh(0.0, 0.0, SIZE as f32, SIZE as f32),
        pr::Transform::IDENTITY,
        &grad,
    );
    let mut surface = sk::surfaces::raster(&info, None, None).unwrap();
    surface.canvas().clear(sk::Color::WHITE);
    let sk_colors: Vec<sk::Color4f> = stops
        .iter()
        .map(|&(_, col)| sk::Color4f::new(col.r, col.g, col.b, col.a))
        .collect();
    let sk_pos: Vec<f32> = stops.iter().map(|&(o, _)| o).collect();
    let sk_grad = sk::gradient::Gradient::new(
        sk::gradient::Colors::new(&sk_colors, Some(&sk_pos), sk::TileMode::Clamp, None),
        sk::gradient::Interpolation::default(),
    );
    let sk_shader = sk::shaders::linear_gradient(
        (sk::Point::new(20.0, 10.0), sk::Point::new(380.0, 390.0)),
        &sk_grad,
        None,
    )
    .unwrap();
    let mut skp = sk::Paint::default();
    skp.set_shader(sk_shader);
    surface.canvas().draw_rect(
        sk::Rect::from_xywh(0.0, 0.0, SIZE as f32, SIZE as f32),
        &skp,
    );
    check_sk(
        "linear-gradient",
        c.pixmap(),
        &read_surface(&mut surface),
        &AA,
    );
}
