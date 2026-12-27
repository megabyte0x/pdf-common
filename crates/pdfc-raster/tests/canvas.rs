//! Canvas behaviour: clipping, groups, masks, images, strokes, gradients,
//! buffer errors, and random or hostile input.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::float_cmp
)]

use pdfc_raster::{
    AxialGradient, BlendMode, Canvas, Color, ColorRamp, Error, FillRule, FilterQuality,
    GROUP_DEPTH_MAX, Group, LineCap, LineJoin, Mask, Paint, Path, PathBuilder, Pixmap, Point,
    RadialGradient, Rect, SIDE_MAX, Shader, Stroke, StrokeDash, Transform,
};

fn red() -> Paint<'static> {
    Paint::solid(Color::from_rgb(1.0, 0.0, 0.0))
}

fn circle(cx: f32, cy: f32, r: f32) -> Path {
    let mut b = PathBuilder::new();
    b.circle(cx, cy, r);
    b.finish()
}

fn px(c: &Canvas, x: u32, y: u32) -> [u8; 4] {
    c.pixmap().pixel(x, y).unwrap()
}

#[test]
fn buffer_errors() {
    assert!(matches!(Pixmap::new(0, 5), Err(Error::InvalidSize { .. })));
    assert!(matches!(
        Pixmap::new(SIDE_MAX + 1, 1),
        Err(Error::InvalidSize { .. })
    ));
    assert_eq!(Pixmap::new(1 << 15, 1 << 15).unwrap_err(), Error::TooLarge);
    assert!(matches!(
        Pixmap::from_rgba8(2, 2, &[0; 15]),
        Err(Error::DataLength {
            expected: 16,
            actual: 15
        })
    ));
    assert!(Pixmap::from_rgb8(2, 2, &[0; 11]).is_err());
    assert!(Pixmap::from_gray8(2, 2, &[0; 3]).is_err());
    assert!(Mask::from_gray8(3, 3, vec![0; 8]).is_err());
    assert!(Canvas::new(0, 0).is_err());
    // Straight to premultiplied and back.
    let p = Pixmap::from_rgba8(1, 1, &[200, 100, 50, 128]).unwrap();
    assert_eq!(p.pixel(0, 0), Some([100, 50, 25, 128]));
    let back = p.to_rgba8();
    assert!(back[0].abs_diff(200) <= 1 && back[1].abs_diff(100) <= 1 && back[3] == 128);
    assert_eq!(p.to_rgb8([255, 255, 255]).len(), 3);
    assert_eq!(p.pixel(1, 0), None);
}

#[test]
fn clip_stack_nests_and_restores() {
    let mut c = Canvas::new(64, 64).unwrap();
    c.save();
    c.clip_path(
        &circle(32.0, 32.0, 20.0),
        FillRule::NonZero,
        Transform::IDENTITY,
        true,
    );
    c.save();
    c.clip_rect(
        Rect::from_xywh(32.0, 0.0, 32.0, 64.0),
        Transform::IDENTITY,
        true,
    );
    c.paint(&red());
    c.restore();
    c.restore();
    assert_eq!(c.save_depth(), 0);
    // Right half of the circle only.
    assert_eq!(px(&c, 40, 32)[3], 255);
    assert_eq!(px(&c, 24, 32)[3], 0);
    assert_eq!(px(&c, 60, 32)[3], 0);
    // After restore, painting is unclipped.
    c.paint(&Paint::solid(Color::WHITE));
    assert_eq!(px(&c, 0, 0), [255; 4]);
    // Restore without save is ignored.
    c.restore();
    assert_eq!(c.save_depth(), 0);
}

/// A rectangle wholly above or left of an anti-aliased clip used to be
/// intersected into the gap between the two, painting outside the clip and
/// panicking in the clip-mask row lookup (found by random scenes).
#[test]
fn rect_outside_an_anti_aliased_clip_paints_nothing() {
    let mut mask = Mask::new(33, 14).unwrap();
    mask.data_mut().fill(255);
    for (dx, dy) in [
        (0.0, -40.0),
        (-40.0, 0.0),
        (-40.0, -40.0),
        (0.0, 40.0),
        (40.0, 0.0),
    ] {
        let mut c = Canvas::new(96, 96).unwrap();
        c.clip_rect(
            Rect::from_ltrb(13.5, 51.5, 23.9, 80.6),
            Transform::IDENTITY,
            true,
        );
        let at = Transform::translate(dx, dy);
        c.fill_rect(Rect::from_ltrb(12.0, 50.0, 26.0, 82.0), at, &red());
        let image = Pixmap::from_rgba8(33, 14, &[255; 33 * 14 * 4]).unwrap();
        let flip = Transform::new(0.4, 0.0, 0.0, -0.79, 14.0 + dx, 80.0 + dy);
        c.draw_image(&image, flip, FilterQuality::Bilinear, &Paint::default());
        c.draw_image_mask(&mask, flip, FilterQuality::Bilinear, &red());
        assert!(
            c.pixmap().pixels().iter().all(|p| *p == [0; 4]),
            "painted outside the clip at offset {dx} {dy}"
        );
    }
}

#[test]
fn anti_aliased_clip_scales_coverage() {
    // A clip rect covering half a pixel column, then a full fill.
    let mut c = Canvas::new(8, 8).unwrap();
    c.clip_rect(
        Rect::from_ltrb(0.0, 0.0, 4.5, 8.0),
        Transform::IDENTITY,
        true,
    );
    c.fill_rect(
        Rect::from_xywh(0.0, 0.0, 8.0, 8.0),
        Transform::IDENTITY,
        &Paint::default(),
    );
    assert_eq!(px(&c, 3, 3)[3], 255);
    assert!(px(&c, 4, 3)[3].abs_diff(128) <= 1);
    assert_eq!(px(&c, 5, 3)[3], 0);
    // A rotated clip: total coverage equals the clipped area.
    let mut c = Canvas::new(64, 64).unwrap();
    let t = Transform::rotate(0.3).then(Transform::translate(32.0, 10.0));
    c.clip_rect(Rect::from_xywh(0.0, 0.0, 20.0, 30.0), t, true);
    c.paint(&Paint::default());
    let area: f64 = c
        .pixmap()
        .pixels()
        .iter()
        .map(|p| f64::from(p[3]) / 255.0)
        .sum();
    assert!((area - 600.0).abs() < 1.0, "area {area}");
}

#[test]
fn constant_alpha_and_blend_modes() {
    let mut c = Canvas::new(4, 4).unwrap();
    c.clear(Color::from_rgb(0.5, 0.5, 0.5));
    let mut p = Paint::solid(Color::from_rgb(1.0, 0.0, 0.0));
    p.alpha = 0.5;
    c.paint(&p);
    let v = px(&c, 0, 0);
    assert!(
        v[0].abs_diff(191) <= 1 && v[1].abs_diff(64) <= 1 && v[3] == 255,
        "{v:?}"
    );
    // Multiply of white is identity; Difference with itself is black.
    for mode in BlendMode::ALL {
        let mut c = Canvas::new(2, 2).unwrap();
        c.clear(Color::from_rgb(0.2, 0.4, 0.6));
        let mut p = Paint::solid(Color::from_rgba(0.3, 0.6, 0.9, 0.0));
        p.blend_mode = mode;
        c.paint(&p);
        // A fully transparent source changes nothing in any mode.
        let v = px(&c, 0, 0);
        assert!(
            v[0].abs_diff(51) <= 1 && v[1].abs_diff(102) <= 1 && v[3] == 255,
            "{mode:?} {v:?}"
        );
    }
    let mut c = Canvas::new(2, 2).unwrap();
    c.clear(Color::from_rgb(0.2, 0.4, 0.6));
    let mut p = Paint::solid(Color::from_rgb(0.2, 0.4, 0.6));
    p.blend_mode = BlendMode::Difference;
    c.paint(&p);
    assert_eq!(px(&c, 0, 0), [0, 0, 0, 255]);
}

#[test]
fn isolated_and_knockout_groups() {
    // Two half-transparent overlapping squares in a knockout group: the
    // second replaces the first where they overlap.
    let mut c = Canvas::new(16, 8).unwrap();
    c.clear(Color::WHITE);
    c.push_group(Group {
        isolated: true,
        knockout: true,
        alpha: 1.0,
        ..Group::default()
    })
    .unwrap();
    assert_eq!(c.group_depth(), 1);
    let mut a = Paint::solid(Color::BLACK);
    a.alpha = 0.5;
    c.fill_rect(
        Rect::from_xywh(0.0, 0.0, 10.0, 8.0),
        Transform::IDENTITY,
        &a,
    );
    c.fill_rect(
        Rect::from_xywh(6.0, 0.0, 10.0, 8.0),
        Transform::IDENTITY,
        &a,
    );
    c.pop_group();
    assert_eq!(c.group_depth(), 0);
    let single = px(&c, 2, 2)[0];
    assert!(single.abs_diff(128) <= 1);
    assert_eq!(px(&c, 8, 2)[0], single, "knockout overlap");
    // Without knockout the overlap is darker.
    let mut c = Canvas::new(16, 8).unwrap();
    c.clear(Color::WHITE);
    c.push_group(Group {
        isolated: true,
        alpha: 1.0,
        ..Group::default()
    })
    .unwrap();
    c.fill_rect(
        Rect::from_xywh(0.0, 0.0, 10.0, 8.0),
        Transform::IDENTITY,
        &a,
    );
    c.fill_rect(
        Rect::from_xywh(6.0, 0.0, 10.0, 8.0),
        Transform::IDENTITY,
        &a,
    );
    c.pop_group();
    assert!(px(&c, 8, 2)[0].abs_diff(64) <= 1);
    // Group opacity applies once to the whole group.
    let mut c = Canvas::new(4, 4).unwrap();
    c.clear(Color::WHITE);
    c.push_group(Group {
        isolated: true,
        alpha: 0.5,
        ..Group::default()
    })
    .unwrap();
    c.paint(&Paint::default());
    c.paint(&Paint::default());
    c.pop_group();
    assert!(px(&c, 1, 1)[0].abs_diff(128) <= 1);
}

#[test]
fn non_isolated_group_removes_its_backdrop() {
    // A non-isolated Normal group with one opaque element must equal
    // drawing that element directly.
    let mut direct = Canvas::new(8, 8).unwrap();
    direct.clear(Color::from_rgb(0.1, 0.5, 0.9));
    let mut p = red();
    p.alpha = 0.6;
    p.blend_mode = BlendMode::Multiply;
    direct.fill_rect(Rect::from_xywh(2.0, 2.0, 4.0, 4.0), Transform::IDENTITY, &p);
    let mut grouped = Canvas::new(8, 8).unwrap();
    grouped.clear(Color::from_rgb(0.1, 0.5, 0.9));
    grouped
        .push_group(Group {
            alpha: 1.0,
            ..Group::default()
        })
        .unwrap();
    grouped.fill_rect(Rect::from_xywh(2.0, 2.0, 4.0, 4.0), Transform::IDENTITY, &p);
    grouped.pop_group();
    for (a, b) in direct.pixmap().data().iter().zip(grouped.pixmap().data()) {
        assert!(a.abs_diff(*b) <= 2, "{a} vs {b}");
    }
}

#[test]
fn group_depth_is_limited() {
    let mut c = Canvas::new(2, 2).unwrap();
    for _ in 0..GROUP_DEPTH_MAX {
        c.push_group(Group::default()).unwrap();
    }
    assert_eq!(c.push_group(Group::default()), Err(Error::GroupDepth));
    for _ in 0..GROUP_DEPTH_MAX + 5 {
        c.pop_group();
    }
    assert_eq!(c.group_depth(), 0);
}

#[test]
fn soft_masks() {
    let mut data = vec![0u8; 16];
    for (i, v) in data.iter_mut().enumerate() {
        *v = (i % 4 * 85) as u8;
    }
    let mask = Mask::from_gray8(4, 4, data).unwrap();
    let mut c = Canvas::new(4, 4).unwrap();
    let p = Paint {
        soft_mask: Some(&mask),
        ..Paint::default()
    };
    c.paint(&p);
    for x in 0..4u32 {
        assert_eq!(px(&c, x, 1)[3], (x * 85) as u8);
    }
    // A soft mask of the wrong size hides what it does not cover.
    let small = Mask::from_gray8(2, 2, vec![255; 4]).unwrap();
    let mut c = Canvas::new(4, 4).unwrap();
    let p = Paint {
        soft_mask: Some(&small),
        ..Paint::default()
    };
    c.paint(&p);
    assert_eq!(px(&c, 1, 1)[3], 255);
    assert_eq!(px(&c, 3, 3)[3], 0);
    // Luminosity masks: white is opaque, black transparent.
    let src = Pixmap::from_rgba8(2, 1, &[255, 255, 255, 255, 0, 0, 0, 255]).unwrap();
    let lm = Mask::from_luminosity(&src, Color::BLACK);
    assert_eq!(lm.data(), &[255, 0]);
    let am = Mask::from_alpha(&src);
    assert_eq!(am.data(), &[255, 255]);
}

#[test]
fn stencil_masks_and_images() {
    // A 2×2 stencil scaled up 4×: the paint shows where the mask is set.
    let stencil = Mask::from_gray8(2, 2, vec![255, 0, 0, 255]).unwrap();
    let mut c = Canvas::new(8, 8).unwrap();
    c.draw_image_mask(
        &stencil,
        Transform::scale(4.0, 4.0),
        FilterQuality::Nearest,
        &red(),
    );
    assert_eq!(px(&c, 1, 1), [255, 0, 0, 255]);
    assert_eq!(px(&c, 6, 1), [0; 4]);
    assert_eq!(px(&c, 6, 6), [255, 0, 0, 255]);
    // An image under a flip transform, nearest: exact pixels.
    let img = Pixmap::from_rgba8(2, 1, &[255, 0, 0, 255, 0, 0, 255, 255]).unwrap();
    let mut c = Canvas::new(2, 1).unwrap();
    c.draw_image(
        &img,
        Transform::new(-1.0, 0.0, 0.0, 1.0, 2.0, 0.0),
        FilterQuality::Nearest,
        &Paint::default(),
    );
    assert_eq!(px(&c, 0, 0), [0, 0, 255, 255]);
    assert_eq!(px(&c, 1, 0), [255, 0, 0, 255]);
    // Downscaling a checkerboard 16× with Smooth gives flat grey.
    let mut cb = Vec::with_capacity(256 * 256 * 4);
    for i in 0..256 * 256 {
        let v = if (i % 256 + i / 256) % 2 == 0 { 255 } else { 0 };
        cb.extend_from_slice(&[v, v, v, 255]);
    }
    let cb = Pixmap::from_rgba8(256, 256, &cb).unwrap();
    let mut c = Canvas::new(16, 16).unwrap();
    c.draw_image(
        &cb,
        Transform::scale(1.0 / 16.0, 1.0 / 16.0),
        FilterQuality::Smooth,
        &Paint::default(),
    );
    for p in c.pixmap().pixels() {
        assert!(p[0].abs_diff(128) <= 3, "{p:?}");
    }
    // Singular and non-finite image transforms draw nothing.
    let mut c = Canvas::new(4, 4).unwrap();
    c.draw_image(
        &img,
        Transform::scale(0.0, 1.0),
        FilterQuality::Bilinear,
        &Paint::default(),
    );
    c.draw_image(
        &img,
        Transform::scale(f32::NAN, 1.0),
        FilterQuality::Smooth,
        &Paint::default(),
    );
    c.draw_image_mask(
        &stencil,
        Transform::scale(1e-30, 1e30),
        FilterQuality::Bilinear,
        &red(),
    );
    assert!(c.pixmap().pixels().iter().all(|p| *p == [0; 4]));
}

#[test]
fn strokes() {
    // A horizontal line of width 4 with butt caps covers exactly its area.
    let mut b = PathBuilder::new();
    b.move_to(10.25, 16.0).line_to(50.25, 16.0);
    let line = b.finish();
    let area = |c: &Canvas| -> f64 {
        c.pixmap()
            .pixels()
            .iter()
            .map(|p| f64::from(p[3]) / 255.0)
            .sum()
    };
    let mut c = Canvas::new(64, 32).unwrap();
    c.stroke_path(
        &line,
        &Stroke {
            width: 4.0,
            ..Stroke::default()
        },
        Transform::IDENTITY,
        &Paint::default(),
    );
    assert!((area(&c) - 160.0).abs() < 0.5, "{}", area(&c));
    // Square caps add width/2 at both ends; round caps add a disc.
    for (cap, want) in [
        (LineCap::Square, 176.0),
        (LineCap::Round, 160.0 + core::f64::consts::PI * 4.0),
    ] {
        let mut c = Canvas::new(64, 32).unwrap();
        let s = Stroke {
            width: 4.0,
            cap,
            ..Stroke::default()
        };
        c.stroke_path(&line, &s, Transform::IDENTITY, &Paint::default());
        assert!((area(&c) - want).abs() < 0.5, "{cap:?} {}", area(&c));
    }
    // Dashes [10 10] with phase 5 cover half the line.
    let mut c = Canvas::new(64, 32).unwrap();
    let s = Stroke {
        width: 4.0,
        dash: StrokeDash::new(&[10.0], 5.0),
        ..Stroke::default()
    };
    c.stroke_path(&line, &s, Transform::IDENTITY, &Paint::default());
    assert!((area(&c) - 80.0).abs() < 0.5, "{}", area(&c));
    // A zero-width line is one device pixel wide even when scaled down.
    let mut c = Canvas::new(64, 32).unwrap();
    let hair = Stroke {
        width: 0.0,
        ..Stroke::default()
    };
    c.stroke_path(&line, &hair, Transform::IDENTITY, &Paint::default());
    assert!((area(&c) - 40.0).abs() < 1.0, "{}", area(&c));
    // Non-uniform scaling scales the pen: a vertical line under scale(1, 3)
    // has width 2, a horizontal one width 6.
    let mut c = Canvas::new(64, 64).unwrap();
    let mut b = PathBuilder::new();
    b.move_to(10.0, 2.0)
        .line_to(10.0, 12.0)
        .move_to(20.0, 2.0)
        .line_to(30.0, 2.0);
    c.stroke_path(
        &b.finish(),
        &Stroke {
            width: 2.0,
            ..Stroke::default()
        },
        Transform::scale(1.0, 3.0),
        &Paint::default(),
    );
    assert!(
        (area(&c) - (2.0 * 30.0 + 10.0 * 6.0)).abs() < 1.0,
        "{}",
        area(&c)
    );
    // Miter joins: a right angle with limit 10 has a square corner; with
    // limit 1 it is bevelled.
    let mut b = PathBuilder::new();
    b.move_to(10.0, 40.0)
        .line_to(10.0, 10.0)
        .line_to(40.0, 10.0);
    let corner = b.finish();
    for (limit, join, corner_px) in [
        (10.0, LineJoin::Miter, 255),
        (1.0, LineJoin::Miter, 0),
        (10.0, LineJoin::Bevel, 0),
    ] {
        let mut c = Canvas::new(64, 64).unwrap();
        let s = Stroke {
            width: 8.0,
            join,
            miter_limit: limit,
            ..Stroke::default()
        };
        c.stroke_path(&corner, &s, Transform::IDENTITY, &Paint::default());
        assert_eq!(px(&c, 6, 6)[3], corner_px, "{join:?} limit {limit}");
    }
}

#[test]
fn gradients_extend_and_degenerate() {
    let ramp = ColorRamp::from_stops(&[(0.0, Color::BLACK), (1.0, Color::WHITE)]);
    let axial = |extend: [bool; 2]| {
        Shader::Axial(AxialGradient {
            start: Point { x: 8.0, y: 0.0 },
            end: Point { x: 24.0, y: 0.0 },
            ramp: ramp.clone(),
            extend,
            transform: Transform::IDENTITY,
        })
    };
    let mut c = Canvas::new(32, 2).unwrap();
    c.paint(&Paint {
        shader: axial([true, true]),
        ..Paint::default()
    });
    assert_eq!(px(&c, 2, 0), [0, 0, 0, 255]);
    assert_eq!(px(&c, 30, 0), [255; 4]);
    // Pixel 16 is sampled at its centre, s = (16.5 - 8) / 16.
    assert!(px(&c, 16, 0)[0].abs_diff(135) <= 2);
    let mut c = Canvas::new(32, 2).unwrap();
    c.paint(&Paint {
        shader: axial([false, false]),
        ..Paint::default()
    });
    assert_eq!(px(&c, 2, 0), [0; 4]);
    assert_eq!(px(&c, 30, 0), [0; 4]);
    // Degenerate gradients (equal points, zero radii, NaN) do not panic.
    let mut c = Canvas::new(16, 16).unwrap();
    for v in [0.0, f32::NAN, f32::INFINITY] {
        let p = Point { x: v, y: v };
        c.paint(&Paint {
            shader: Shader::Axial(AxialGradient {
                start: p,
                end: p,
                ramp: ramp.clone(),
                extend: [true, true],
                transform: Transform::scale(v, v),
            }),
            ..Paint::default()
        });
        c.paint(&Paint {
            shader: Shader::Radial(RadialGradient {
                start: p,
                start_radius: v,
                end: Point { x: 8.0, y: 8.0 },
                end_radius: v,
                ramp: ramp.clone(),
                extend: [true, false],
                transform: Transform::IDENTITY,
            }),
            ..Paint::default()
        });
    }
    // A radial with the start circle inside the end circle, extended:
    // the centre is the start colour, beyond the end circle the end colour.
    let mut c = Canvas::new(32, 32).unwrap();
    c.paint(&Paint {
        shader: Shader::Radial(RadialGradient {
            start: Point { x: 16.0, y: 16.0 },
            start_radius: 0.0,
            end: Point { x: 16.0, y: 16.0 },
            end_radius: 10.0,
            ramp,
            extend: [true, true],
            transform: Transform::IDENTITY,
        }),
        ..Paint::default()
    });
    assert!(px(&c, 16, 16)[0] < 30);
    assert_eq!(px(&c, 1, 1), [255; 4]);
}

/// Small deterministic generator for hostile paths.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn coord(&mut self) -> f32 {
        match self.next() % 16 {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => -1e20,
            3 => 1e20,
            4 => 0.0,
            5 => f32::from_bits(self.next() as u32),
            _ => (self.next() % 20_000) as f32 / 100.0 - 50.0,
        }
    }
}

#[test]
fn random_hostile_paths_never_panic() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut c = Canvas::new(97, 61).unwrap();
    for round in 0..300 {
        let mut b = PathBuilder::new();
        for _ in 0..rng.next() % 40 {
            match rng.next() % 6 {
                0 => {
                    b.move_to(rng.coord(), rng.coord());
                }
                1 | 2 => {
                    b.line_to(rng.coord(), rng.coord());
                }
                3 => {
                    b.quad_to(rng.coord(), rng.coord(), rng.coord(), rng.coord());
                }
                4 => {
                    b.cubic_to(
                        rng.coord(),
                        rng.coord(),
                        rng.coord(),
                        rng.coord(),
                        rng.coord(),
                        rng.coord(),
                    );
                }
                _ => {
                    b.close();
                }
            }
        }
        let path = b.finish();
        let _ = path.bounds();
        let t = if round % 3 == 0 {
            Transform::new(
                rng.coord(),
                rng.coord(),
                rng.coord(),
                rng.coord(),
                rng.coord(),
                rng.coord(),
            )
        } else {
            Transform::IDENTITY
        };
        let rule = if round % 2 == 0 {
            FillRule::NonZero
        } else {
            FillRule::EvenOdd
        };
        let paint = Paint {
            anti_alias: round % 5 != 0,
            ..Paint::default()
        };
        c.fill_path(&path, rule, t, &paint);
        let stroke = Stroke {
            width: rng.coord().abs() % 30.0,
            cap: [LineCap::Butt, LineCap::Round, LineCap::Square][round % 3],
            join: [LineJoin::Miter, LineJoin::Round, LineJoin::Bevel][round % 3],
            miter_limit: rng.coord(),
            dash: StrokeDash::new(&[rng.coord().abs(), rng.coord().abs()], rng.coord()),
        };
        c.stroke_path(&path, &stroke, t, &paint);
        c.save();
        c.clip_path(&path, rule, t, round % 2 == 0);
        c.paint(&paint);
        c.restore();
    }
}

#[test]
fn dense_dashes_fail_without_painting_solid_or_partial_outlines() {
    let mut canvas = Canvas::new(32, 16).unwrap();
    let mut builder = PathBuilder::new();
    builder.move_to(0., 8.).line_to(1_000_000., 8.);
    let path = builder.finish();
    for width in [0., 4.] {
        let pen = Stroke {
            width,
            cap: LineCap::Round,
            dash: StrokeDash::new(&[0.000_001, 0.000_001], 0.),
            ..Stroke::default()
        };
        let mut remaining = 1_000_000_000;
        assert_eq!(
            canvas.stroke_path_with_budget(
                &path,
                &pen,
                Transform::IDENTITY,
                &red(),
                &mut remaining
            ),
            Err(Error::WorkLimit)
        );
        assert!(remaining < 1_000_000);
        assert!(!canvas.stroke_path(&path, &pen, Transform::IDENTITY, &red()));
        assert!(canvas.pixmap().data().iter().all(|&v| v == 0));
    }
    assert!(canvas.stroke_path(&path, &Stroke::default(), Transform::IDENTITY, &red()));
    assert!(canvas.pixmap().data().iter().any(|&v| v != 0));
}

#[test]
fn round_geometry_is_charged_before_compositing() {
    let mut canvas = Canvas::new(32, 32).unwrap();
    let mut builder = PathBuilder::new();
    builder.move_to(0., 8.).line_to(16., 8.).line_to(16., 24.);
    let path = builder.finish();
    let mut left = 100_000;
    let plain = Stroke {
        width: 1000.,
        ..Stroke::default()
    };
    canvas
        .stroke_path_with_budget(&path, &plain, Transform::IDENTITY, &red(), &mut left)
        .unwrap();
    let cost = 100_000 - left;
    for (cap, join) in [
        (LineCap::Round, LineJoin::Miter),
        (LineCap::Butt, LineJoin::Round),
    ] {
        let pen = Stroke {
            cap,
            join,
            ..plain.clone()
        };
        canvas.clear(Color::TRANSPARENT);
        let mut budget = cost;
        assert_eq!(
            canvas.stroke_path_with_budget(&path, &pen, Transform::IDENTITY, &red(), &mut budget),
            Err(Error::WorkLimit)
        );
        assert!(canvas.pixmap().data().iter().all(|&v| v == 0));
    }
}

#[test]
fn coverage_preserves_translucent_compositing_and_limits() {
    let mut cached = Canvas::new(100, 100).unwrap();
    let mut direct = Canvas::new(100, 100).unwrap();
    let shape = circle(30.25, 45.5, 11.);
    let mask = cached
        .capture_coverage(&shape, Transform::IDENTITY)
        .unwrap();
    let paint = Paint::solid(Color::from_rgba8(120, 35, 93, 145));
    for _ in 0..2 {
        direct.fill_path(&shape, FillRule::NonZero, Transform::IDENTITY, &paint);
        assert!(cached.paint_coverage(&mask, 0, &paint));
    }
    assert!(!cached.paint_coverage(&mask, i32::MAX, &paint));
    assert_eq!(cached.pixmap().data(), direct.pixmap().data());
    let rect = Rect::from_xywh(0., 0., 99., 99.);
    let path = PathBuilder::from_rect(rect);
    assert!(
        cached
            .capture_coverage(&path, Transform::IDENTITY)
            .is_none()
    );
    let (mut a, mut b) = (100_000, 100_000);
    direct
        .charge_path(&path, Transform::IDENTITY, &mut a)
        .unwrap();
    cached.charge_rect(rect, &mut b).unwrap();
    assert_eq!(a, b);
}

#[test]
fn clip_stroke_clips_to_stroke_band_and_preserves_clip_on_budget_failure() {
    let mut canvas = Canvas::new(40, 40).unwrap();
    let mut b = PathBuilder::new();
    b.move_to(5., 20.).line_to(35., 20.);
    let line = b.finish();
    let stroke = Stroke {
        width: 10.,
        ..Stroke::default()
    };

    // Budget 0 fails with WorkLimit and leaves clip unchanged.
    let mut zero = 0;
    assert_eq!(
        canvas.clip_stroke(&line, &stroke, Transform::IDENTITY, true, &mut zero),
        Err(Error::WorkLimit)
    );
    canvas.paint(&Paint::solid(Color::from_rgba8(0, 255, 0, 255)));
    assert_eq!(canvas.pixmap().pixel(2, 2), Some([0, 255, 0, 255]));

    // Clipping to the 10 px horizontal stroke at y=20 (band y=15..25, x=5..35).
    canvas.clear(Color::TRANSPARENT);
    let mut budget = 100_000;
    canvas
        .clip_stroke(&line, &stroke, Transform::IDENTITY, true, &mut budget)
        .unwrap();
    canvas.paint(&red());
    assert_eq!(canvas.pixmap().pixel(20, 20), Some([255, 0, 0, 255]));
    assert_eq!(canvas.pixmap().pixel(20, 16), Some([255, 0, 0, 255]));
    assert_eq!(canvas.pixmap().pixel(20, 24), Some([255, 0, 0, 255]));
    assert_eq!(canvas.pixmap().pixel(20, 10), Some([0, 0, 0, 0]));
    assert_eq!(canvas.pixmap().pixel(20, 30), Some([0, 0, 0, 0]));
    assert_eq!(canvas.pixmap().pixel(2, 20), Some([0, 0, 0, 0]));
    assert_eq!(canvas.pixmap().pixel(38, 20), Some([0, 0, 0, 0]));
}
