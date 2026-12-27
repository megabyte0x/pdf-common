//! pdfc-raster against Skia (target) and tiny-skia (Rust context) on the same scenes.
#![allow(missing_docs, clippy::expect_used)]

use std::hint::black_box;

use pdfc_bench::harness::{Harness, Throughput};
#[cfg(feature = "industry-refs")]
use pdfc_bench::raster::skia_safe_path;
use pdfc_bench::raster::{
    glyph_shapes, ours_path, skia_path, small_rects, test_image, wander_path,
};
use pdfc_raster as pr;
#[cfg(feature = "industry-refs")]
use skia_safe as sk;
use tiny_skia as ts;

const SIZE: u32 = 1000;

fn our_canvas(size: u32) -> pr::Canvas {
    let mut c = pr::Canvas::new(size, size).expect("canvas");
    c.clear(pr::Color::WHITE);
    c
}

fn ts_pixmap(size: u32) -> ts::Pixmap {
    let mut p = ts::Pixmap::new(size, size).expect("pixmap");
    p.fill(ts::Color::WHITE);
    p
}

#[cfg(feature = "industry-refs")]
fn sk_surface(size: u32) -> sk::Surface {
    let info = sk::ImageInfo::new(
        (size as i32, size as i32),
        sk::ColorType::RGBA8888,
        sk::AlphaType::Premul,
        None,
    );
    let mut surface = sk::surfaces::raster(&info, None, None).expect("skia surface");
    surface.canvas().clear(sk::Color::WHITE);
    surface
}

fn our_paint(r: u8, g: u8, b: u8, a: u8) -> pr::Paint<'static> {
    pr::Paint::solid(pr::Color::from_rgba8(r, g, b, a))
}

fn ts_paint(r: u8, g: u8, b: u8, a: u8) -> ts::Paint<'static> {
    let mut p = ts::Paint::default();
    p.set_color_rgba8(r, g, b, a);
    p.anti_alias = true;
    p
}

#[cfg(feature = "industry-refs")]
fn sk_paint(r: u8, g: u8, b: u8, a: u8) -> sk::Paint {
    let mut p = sk::Paint::default();
    p.set_color(sk::Color::from_argb(a, r, g, b));
    p.set_anti_alias(true);
    p
}

fn fills(h: &mut Harness) {
    let cmds = glyph_shapes(200, SIZE as f32, 11);
    let ours = ours_path(&cmds);
    let tiny = skia_path(&cmds);
    for (name, rule, ts_rule) in [
        (
            "fill-glyphs-nonzero",
            pr::FillRule::NonZero,
            ts::FillRule::Winding,
        ),
        (
            "fill-glyphs-evenodd",
            pr::FillRule::EvenOdd,
            ts::FillRule::EvenOdd,
        ),
    ] {
        #[cfg(feature = "industry-refs")]
        let sk_p = skia_safe_path(
            &cmds,
            if matches!(rule, pr::FillRule::EvenOdd) {
                sk::PathFillType::EvenOdd
            } else {
                sk::PathFillType::Winding
            },
        );
        let mut canvas = our_canvas(SIZE);
        #[cfg(feature = "industry-refs")]
        let mut surface = sk_surface(SIZE);
        let mut pixmap = ts_pixmap(SIZE);
        let paint = our_paint(20, 40, 160, 200);
        #[cfg(feature = "industry-refs")]
        let skp = sk_paint(20, 40, 160, 200);
        let tsp = ts_paint(20, 40, 160, 200);
        let mut group = h.group(name);
        group
            .throughput(Throughput::Elements(u64::from(SIZE * SIZE)))
            .ours("pdfc-raster", || {
                canvas.fill_path(black_box(&ours), rule, pr::Transform::IDENTITY, &paint);
            });
        #[cfg(feature = "industry-refs")]
        group.reference("skia", || {
            surface.canvas().draw_path(black_box(&sk_p), &skp);
        });
        group.context("tiny-skia", || {
            pixmap.fill_path(
                black_box(&tiny),
                &tsp,
                ts_rule,
                ts::Transform::identity(),
                None,
            );
        });
    }
}

fn strokes(h: &mut Harness) {
    let cmds = wander_path(120, SIZE as f32, 5);
    let ours = ours_path(&cmds);
    #[cfg(feature = "industry-refs")]
    let sk_p = skia_safe_path(&cmds, sk::PathFillType::Winding);
    let tiny = skia_path(&cmds);
    let stroke = pr::Stroke {
        width: 6.0,
        cap: pr::LineCap::Round,
        join: pr::LineJoin::Round,
        dash: pr::StrokeDash::new(&[24.0, 10.0], 3.0),
        ..pr::Stroke::default()
    };
    let sstroke = ts::Stroke {
        width: 6.0,
        line_cap: ts::LineCap::Round,
        line_join: ts::LineJoin::Round,
        dash: ts::StrokeDash::new(vec![24.0, 10.0], 3.0),
        ..ts::Stroke::default()
    };
    let mut canvas = our_canvas(SIZE);
    #[cfg(feature = "industry-refs")]
    let mut surface = sk_surface(SIZE);
    let mut pixmap = ts_pixmap(SIZE);
    let paint = our_paint(200, 30, 30, 255);
    #[cfg(feature = "industry-refs")]
    let skp = {
        let mut skp = sk_paint(200, 30, 30, 255);
        skp.set_style(sk::PaintStyle::Stroke);
        skp.set_stroke_width(6.0);
        skp.set_stroke_cap(sk::PaintCap::Round);
        skp.set_stroke_join(sk::PaintJoin::Round);
        skp.set_path_effect(sk::PathEffect::dash(&[24.0, 10.0], 3.0));
        skp
    };
    let tsp = ts_paint(200, 30, 30, 255);
    let mut group = h.group("stroke-round-dashed");
    group.ours("pdfc-raster", || {
        canvas.stroke_path(black_box(&ours), &stroke, pr::Transform::IDENTITY, &paint);
    });
    #[cfg(feature = "industry-refs")]
    group.reference("skia", || {
        surface.canvas().draw_path(black_box(&sk_p), &skp);
    });
    group.context("tiny-skia", || {
        pixmap.stroke_path(
            black_box(&tiny),
            &tsp,
            &sstroke,
            ts::Transform::identity(),
            None,
        );
    });
}

fn rects(h: &mut Harness) {
    let rects = small_rects(5000, SIZE as f32, 3);
    let mut canvas = our_canvas(SIZE);
    #[cfg(feature = "industry-refs")]
    let mut surface = sk_surface(SIZE);
    let mut pixmap = ts_pixmap(SIZE);
    let paint = our_paint(30, 160, 60, 180);
    #[cfg(feature = "industry-refs")]
    let skp = sk_paint(30, 160, 60, 180);
    let tsp = ts_paint(30, 160, 60, 180);
    let mut group = h.group("many-small-rects");
    group
        .throughput(Throughput::Elements(rects.len() as u64))
        .ours("pdfc-raster", || {
            for &(x, y, w, hh) in black_box(&rects) {
                canvas.fill_rect(
                    pr::Rect::from_xywh(x, y, w, hh),
                    pr::Transform::IDENTITY,
                    &paint,
                );
            }
        });
    #[cfg(feature = "industry-refs")]
    group.reference("skia", || {
        let c = surface.canvas();
        for &(x, y, w, hh) in black_box(&rects) {
            c.draw_rect(sk::Rect::from_xywh(x, y, w, hh), &skp);
        }
    });
    group.context("tiny-skia", || {
        for &(x, y, w, hh) in black_box(&rects) {
            let r = ts::Rect::from_xywh(x, y, w, hh).expect("rect");
            pixmap.fill_rect(r, &tsp, ts::Transform::identity(), None);
        }
    });
}

fn clip_fill(h: &mut Harness) {
    let mut clip = pr::PathBuilder::new();
    clip.ellipse(500.0, 500.0, 420.0, 300.0);
    let clip = clip.finish();
    #[cfg(feature = "industry-refs")]
    let sk_clip = sk::Path::oval(sk::Rect::from_ltrb(80.0, 200.0, 920.0, 800.0), None);
    let mut sclip = ts::PathBuilder::new();
    sclip.push_oval(ts::Rect::from_ltrb(80.0, 200.0, 920.0, 800.0).expect("oval"));
    let sclip = sclip.finish().expect("clip");
    let cmds = glyph_shapes(60, SIZE as f32, 21);
    let ours = ours_path(&cmds);
    #[cfg(feature = "industry-refs")]
    let sk_p = skia_safe_path(&cmds, sk::PathFillType::Winding);
    let tiny = skia_path(&cmds);
    let mut canvas = our_canvas(SIZE);
    #[cfg(feature = "industry-refs")]
    let mut surface = sk_surface(SIZE);
    let mut pixmap = ts_pixmap(SIZE);
    let paint = our_paint(120, 20, 140, 220);
    #[cfg(feature = "industry-refs")]
    let skp = sk_paint(120, 20, 140, 220);
    let tsp = ts_paint(120, 20, 140, 220);
    let mut group = h.group("clip-then-fill");
    group.ours("pdfc-raster", || {
        canvas.save();
        canvas.clip_path(
            black_box(&clip),
            pr::FillRule::NonZero,
            pr::Transform::IDENTITY,
            true,
        );
        canvas.fill_path(
            &ours,
            pr::FillRule::NonZero,
            pr::Transform::IDENTITY,
            &paint,
        );
        canvas.restore();
    });
    #[cfg(feature = "industry-refs")]
    group.reference("skia", || {
        let c = surface.canvas();
        c.save();
        c.clip_path(black_box(&sk_clip), sk::ClipOp::Intersect, true);
        c.draw_path(&sk_p, &skp);
        c.restore();
    });
    group.context("tiny-skia", || {
        let mut mask = ts::Mask::new(SIZE, SIZE).expect("mask");
        mask.fill_path(
            black_box(&sclip),
            ts::FillRule::Winding,
            true,
            ts::Transform::identity(),
        );
        pixmap.fill_path(
            &tiny,
            &tsp,
            ts::FillRule::Winding,
            ts::Transform::identity(),
            Some(&mask),
        );
    });
}

/// Rotation by 0.5 rad and scale 0.8 about the centre of a 1000 square.
fn image_transform() -> [f32; 6] {
    let (s, c) = 0.5f32.sin_cos();
    let k = 0.8f32;
    let (a, b, cc, d) = (k * c, k * s, -k * s, k * c);
    [
        a,
        b,
        cc,
        d,
        500.0 - (a * 500.0 + cc * 500.0),
        500.0 - (b * 500.0 + d * 500.0),
    ]
}

fn images(h: &mut Harness) {
    let data = test_image(1000, 1000, true, 9);
    let ours_img = pr::Pixmap::from_rgba8_premultiplied(1000, 1000, data.clone()).expect("image");
    #[cfg(feature = "industry-refs")]
    let sk_img = {
        let img_info = sk::ImageInfo::new(
            (1000, 1000),
            sk::ColorType::RGBA8888,
            sk::AlphaType::Premul,
            None,
        );
        sk::images::raster_from_data(&img_info, sk::Data::new_copy(&data), 1000 * 4)
            .expect("skia image")
    };
    let ts_img =
        ts::Pixmap::from_vec(data, ts::IntSize::from_wh(1000, 1000).expect("size")).expect("image");
    let [a, b, c, d, e, f] = image_transform();
    let ours_t = pr::Transform::new(a, b, c, d, e, f);
    #[cfg(feature = "industry-refs")]
    let sk_m = sk::Matrix::new_all(a, c, e, b, d, f, 0.0, 0.0, 1.0);
    let ts_t = ts::Transform::from_row(a, b, c, d, e, f);
    let mut canvas = our_canvas(SIZE);
    #[cfg(feature = "industry-refs")]
    let mut surface = sk_surface(SIZE);
    let mut pixmap = ts_pixmap(SIZE);
    let paint = pr::Paint::default();
    #[cfg(feature = "industry-refs")]
    let sk_sampling = sk::SamplingOptions::new(sk::FilterMode::Linear, sk::MipmapMode::None);
    let tsp = ts::PixmapPaint {
        quality: ts::FilterQuality::Bilinear,
        ..ts::PixmapPaint::default()
    };
    let mut group = h.group("image-rotated-bilinear-1000");
    group
        .throughput(Throughput::Elements(1_000_000))
        .ours("pdfc-raster", || {
            canvas.draw_image(
                black_box(&ours_img),
                ours_t,
                pr::FilterQuality::Bilinear,
                &paint,
            );
        });
    #[cfg(feature = "industry-refs")]
    group.reference("skia", || {
        let cv = surface.canvas();
        cv.save();
        cv.concat(&sk_m);
        cv.draw_image_with_sampling_options(black_box(&sk_img), (0, 0), sk_sampling, None);
        cv.restore();
    });
    group.context("tiny-skia", || {
        pixmap.draw_pixmap(0, 0, black_box(ts_img.as_ref()), &tsp, ts_t, None);
    });
}

fn blends(h: &mut Harness) {
    const BIG: u32 = 2000;
    let layer = test_image(BIG as usize, BIG as usize, true, 13);
    let back = test_image(BIG as usize, BIG as usize, false, 17);
    let ours_layer = pr::Pixmap::from_rgba8_premultiplied(BIG, BIG, layer.clone()).expect("layer");
    #[cfg(feature = "industry-refs")]
    let big_info = sk::ImageInfo::new(
        (BIG as i32, BIG as i32),
        sk::ColorType::RGBA8888,
        sk::AlphaType::Premul,
        None,
    );
    #[cfg(feature = "industry-refs")]
    let sk_layer =
        sk::images::raster_from_data(&big_info, sk::Data::new_copy(&layer), BIG as usize * 4)
            .expect("skia layer");
    let ts_layer =
        ts::Pixmap::from_vec(layer, ts::IntSize::from_wh(BIG, BIG).expect("size")).expect("layer");
    let ours_back = pr::Pixmap::from_rgba8_premultiplied(BIG, BIG, back.clone()).expect("back");
    let ts_back = ts::Pixmap::from_vec(back.clone(), ts::IntSize::from_wh(BIG, BIG).expect("size"))
        .expect("back");
    for (name, mode, ts_mode) in [
        (
            "blend-normal-2000",
            pr::BlendMode::Normal,
            ts::BlendMode::SourceOver,
        ),
        (
            "blend-multiply-2000",
            pr::BlendMode::Multiply,
            ts::BlendMode::Multiply,
        ),
        (
            "blend-overlay-2000",
            pr::BlendMode::Overlay,
            ts::BlendMode::Overlay,
        ),
        (
            "blend-softlight-2000",
            pr::BlendMode::SoftLight,
            ts::BlendMode::SoftLight,
        ),
        (
            "blend-luminosity-2000",
            pr::BlendMode::Luminosity,
            ts::BlendMode::Luminosity,
        ),
    ] {
        let mut canvas = pr::Canvas::from_pixmap(ours_back.clone());
        #[cfg(feature = "industry-refs")]
        let mut surface = {
            let mut s = sk::surfaces::raster(&big_info, None, None).expect("skia back");
            assert!(
                s.canvas()
                    .write_pixels(&big_info, &back, BIG as usize * 4, (0, 0))
            );
            s
        };
        let mut pixmap = ts_back.clone();
        let paint = pr::Paint {
            blend_mode: mode,
            ..pr::Paint::default()
        };
        #[cfg(feature = "industry-refs")]
        let skp = {
            let sk_mode = match mode {
                pr::BlendMode::Multiply => sk::BlendMode::Multiply,
                pr::BlendMode::Overlay => sk::BlendMode::Overlay,
                pr::BlendMode::SoftLight => sk::BlendMode::SoftLight,
                pr::BlendMode::Luminosity => sk::BlendMode::Luminosity,
                _ => sk::BlendMode::SrcOver,
            };
            let mut skp = sk::Paint::default();
            skp.set_blend_mode(sk_mode);
            skp
        };
        let tsp = ts::PixmapPaint {
            blend_mode: ts_mode,
            ..ts::PixmapPaint::default()
        };
        let mut group = h.group(name);
        group
            .throughput(Throughput::Elements(u64::from(BIG * BIG)))
            .sample_size(10)
            .ours("pdfc-raster", || {
                canvas.draw_image(
                    black_box(&ours_layer),
                    pr::Transform::IDENTITY,
                    pr::FilterQuality::Nearest,
                    &paint,
                );
            });
        #[cfg(feature = "industry-refs")]
        group.reference("skia", || {
            surface
                .canvas()
                .draw_image(black_box(&sk_layer), (0, 0), Some(&skp));
        });
        group.context("tiny-skia", || {
            pixmap.draw_pixmap(
                0,
                0,
                black_box(ts_layer.as_ref()),
                &tsp,
                ts::Transform::identity(),
                None,
            );
        });
    }
}

fn gradients(h: &mut Harness) {
    let stops = [
        (0.0, pr::Color::from_rgb(0.9, 0.1, 0.1)),
        (0.5, pr::Color::from_rgb(0.1, 0.8, 0.2)),
        (1.0, pr::Color::from_rgb(0.1, 0.2, 0.9)),
    ];
    let ours = pr::Paint {
        shader: pr::Shader::Axial(pr::AxialGradient {
            start: pr::Point::new(100.0, 50.0),
            end: pr::Point::new(900.0, 950.0),
            ramp: pr::ColorRamp::from_stops(&stops),
            extend: [true, true],
            transform: pr::Transform::IDENTITY,
        }),
        ..pr::Paint::default()
    };
    #[cfg(feature = "industry-refs")]
    let skp = {
        let sk_colors: Vec<sk::Color4f> = stops
            .iter()
            .map(|&(_, c)| sk::Color4f::new(c.r, c.g, c.b, c.a))
            .collect();
        let sk_pos: Vec<f32> = stops.iter().map(|&(o, _)| o).collect();
        let sk_grad = sk::gradient::Gradient::new(
            sk::gradient::Colors::new(&sk_colors, Some(&sk_pos), sk::TileMode::Clamp, None),
            sk::gradient::Interpolation::default(),
        );
        let sk_shader = sk::shaders::linear_gradient(
            (sk::Point::new(100.0, 50.0), sk::Point::new(900.0, 950.0)),
            &sk_grad,
            None,
        )
        .expect("skia gradient");
        let mut skp = sk::Paint::default();
        skp.set_shader(sk_shader);
        skp
    };
    let sstops = stops
        .iter()
        .map(|&(o, c)| {
            ts::GradientStop::new(o, ts::Color::from_rgba(c.r, c.g, c.b, c.a).expect("color"))
        })
        .collect();
    let shader = ts::LinearGradient::new(
        ts::Point::from_xy(100.0, 50.0),
        ts::Point::from_xy(900.0, 950.0),
        sstops,
        ts::SpreadMode::Pad,
        ts::Transform::identity(),
    )
    .expect("gradient");
    let tsp = ts::Paint {
        shader,
        ..ts::Paint::default()
    };
    let mut canvas = our_canvas(SIZE);
    #[cfg(feature = "industry-refs")]
    let mut surface = sk_surface(SIZE);
    let mut pixmap = ts_pixmap(SIZE);
    let rect = pr::Rect::from_xywh(0.0, 0.0, SIZE as f32, SIZE as f32);
    #[cfg(feature = "industry-refs")]
    let sk_rect = sk::Rect::from_xywh(0.0, 0.0, SIZE as f32, SIZE as f32);
    let srect = ts::Rect::from_xywh(0.0, 0.0, SIZE as f32, SIZE as f32).expect("rect");
    let mut group = h.group("linear-gradient-1000");
    group
        .throughput(Throughput::Elements(u64::from(SIZE * SIZE)))
        .ours("pdfc-raster", || {
            canvas.fill_rect(black_box(rect), pr::Transform::IDENTITY, &ours);
        });
    #[cfg(feature = "industry-refs")]
    group.reference("skia", || {
        surface.canvas().draw_rect(black_box(sk_rect), &skp);
    });
    group.context("tiny-skia", || {
        pixmap.fill_rect(black_box(srect), &tsp, ts::Transform::identity(), None);
    });
}

fn main() {
    pdfc_bench::check_industry_refs();
    let mut h = Harness::from_args();
    fills(&mut h);
    strokes(&mut h);
    rects(&mut h);
    clip_fill(&mut h);
    images(&mut h);
    blends(&mut h);
    gradients(&mut h);
    h.finish();
}
