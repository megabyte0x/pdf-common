//! Coverage correctness: seams, overlaps, thin, large and huge paths, and
//! non-finite input, checked against exact areas and a supersampled
//! reference.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pdfc_raster::{
    Canvas, Color, FillRule, Paint, Path, PathBuilder, Pixmap, Rect, Stroke, StrokeDash, Transform,
};

fn alpha(p: &Pixmap) -> Vec<u8> {
    p.pixels().iter().map(|px| px[3]).collect()
}

fn fill(w: u32, h: u32, path: &Path, rule: FillRule, t: Transform) -> Vec<u8> {
    let mut c = Canvas::new(w, h).unwrap();
    c.fill_path(path, rule, t, &Paint::default());
    alpha(c.pixmap())
}

fn polygon(points: &[(f32, f32)]) -> Path {
    let mut b = PathBuilder::new();
    b.move_to(points[0].0, points[0].1);
    for &(x, y) in &points[1..] {
        b.line_to(x, y);
    }
    b.close();
    b.finish()
}

/// Exact winding number of a closed polygon at `p`.
fn winding(points: &[(f64, f64)], p: (f64, f64)) -> i32 {
    let mut w = 0;
    for i in 0..points.len() {
        let (a, b) = (points[i], points[(i + 1) % points.len()]);
        if (a.1 <= p.1) != (b.1 <= p.1) {
            let x = a.0 + (p.1 - a.1) / (b.1 - a.1) * (b.0 - a.0);
            if x > p.0 {
                w += if b.1 > a.1 { 1 } else { -1 };
            }
        }
    }
    w
}

/// Coverage of each pixel by 32×32 supersampling of polygon contours.
fn reference(w: u32, h: u32, contours: &[Vec<(f64, f64)>], rule: FillRule) -> Vec<f64> {
    const N: u32 = 32;
    let mut out = vec![0.0; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let mut hits = 0u32;
            for sy in 0..N {
                for sx in 0..N {
                    let p = (
                        f64::from(x) + (f64::from(sx) + 0.5) / f64::from(N),
                        f64::from(y) + (f64::from(sy) + 0.5) / f64::from(N),
                    );
                    let wn: i32 = contours.iter().map(|c| winding(c, p)).sum();
                    let inside = match rule {
                        FillRule::NonZero => wn != 0,
                        FillRule::EvenOdd => wn % 2 != 0,
                    };
                    hits += u32::from(inside);
                }
            }
            out[(y * w + x) as usize] = f64::from(hits) * 255.0 / f64::from(N * N);
        }
    }
    out
}

fn contours_path(contours: &[Vec<(f64, f64)>]) -> Path {
    let mut b = PathBuilder::new();
    for c in contours {
        b.move_to(c[0].0 as f32, c[0].1 as f32);
        for p in &c[1..] {
            b.line_to(p.0 as f32, p.1 as f32);
        }
        b.close();
    }
    b.finish()
}

fn assert_close(name: &str, ours: &[u8], want: &[f64], tolerance: f64) {
    let mut worst = (0.0, 0);
    for (i, (&o, &r)) in ours.iter().zip(want).enumerate() {
        let d = (f64::from(o) - r).abs();
        if d > worst.0 {
            worst = (d, i);
        }
    }
    assert!(
        worst.0 <= tolerance,
        "{name}: pixel {} ours {} reference {:.1}",
        worst.1,
        ours[worst.1],
        want[worst.1]
    );
}

#[test]
fn overlapping_contours_match_supersampling() {
    // Overlapping squares in both directions, a figure-eight and a star:
    // the cases where signed area accumulation alone mixes windings.
    let cases: Vec<Vec<Vec<(f64, f64)>>> = vec![
        vec![
            vec![(2.3, 2.7), (20.6, 3.1), (20.2, 21.4), (2.9, 20.8)],
            vec![(10.1, 10.4), (28.7, 10.9), (28.2, 29.3), (10.6, 28.6)],
        ],
        vec![
            vec![(2.3, 2.7), (20.6, 3.1), (20.2, 21.4), (2.9, 20.8)],
            vec![(10.6, 28.6), (28.2, 29.3), (28.7, 10.9), (10.1, 10.4)],
        ],
        vec![vec![(3.2, 3.3), (28.1, 27.7), (28.4, 3.9), (3.6, 28.2)]],
        // Same-direction rectangles whose horizontal tops share pixel rows.
        vec![
            vec![(2.0, 2.3), (20.0, 2.3), (20.0, 20.0), (2.0, 20.0)],
            vec![(8.4, 2.6), (28.0, 2.6), (28.0, 25.7), (8.4, 25.7)],
            vec![(5.5, 20.2), (25.0, 20.2), (25.0, 20.9), (5.5, 20.9)],
        ],
        vec![vec![
            (16.0, 1.5),
            (24.8, 28.7),
            (1.6, 11.6),
            (30.3, 11.4),
            (7.4, 28.9),
        ]],
    ];
    for (i, contours) in cases.iter().enumerate() {
        let path = contours_path(contours);
        for rule in [FillRule::NonZero, FillRule::EvenOdd] {
            let ours = fill(32, 32, &path, rule, Transform::IDENTITY);
            let want = reference(32, 32, contours, rule);
            // 32×32 supersampling is accurate to about 255/64 per edge.
            assert_close(&format!("case {i} {rule:?}"), &ours, &want, 6.0);
        }
    }
}

#[test]
fn shared_edges_have_no_seams() {
    // A fan of triangles around one centre, each filled separately with
    // `plus`-like accumulation: complementary coverage must add up.
    let (w, h) = (64u32, 64u32);
    let centre = (31.37f32, 30.81f32);
    let mut sum = vec![0u32; (w * h) as usize];
    let n = 13;
    for i in 0..n {
        let a0 = i as f32 / n as f32 * core::f32::consts::TAU;
        let a1 = (i + 1) as f32 / n as f32 * core::f32::consts::TAU;
        let tri = polygon(&[
            centre,
            (centre.0 + 40.0 * a0.cos(), centre.1 + 40.0 * a0.sin()),
            (centre.0 + 40.0 * a1.cos(), centre.1 + 40.0 * a1.sin()),
        ]);
        for (s, a) in sum
            .iter_mut()
            .zip(fill(w, h, &tri, FillRule::NonZero, Transform::IDENTITY))
        {
            *s += u32::from(a);
        }
    }
    // Pixels well inside the fan are fully covered; each piece rounds
    // once.
    for (i, &s) in sum.iter().enumerate() {
        let (x, y) = ((i as u32 % w) as f32 + 0.5, (i as u32 / w) as f32 + 0.5);
        if (x - centre.0).hypot(y - centre.1) > 37.0 {
            continue;
        }
        assert!(
            (255 - n as u32..=255 + n as u32).contains(&s),
            "pixel {i} sums to {s}"
        );
    }
    // In a single path the same fan is exactly opaque.
    let mut b = PathBuilder::new();
    for i in 0..n {
        let a0 = i as f32 / n as f32 * core::f32::consts::TAU;
        let a1 = (i + 1) as f32 / n as f32 * core::f32::consts::TAU;
        b.move_to(centre.0, centre.1);
        b.line_to(centre.0 + 40.0 * a0.cos(), centre.1 + 40.0 * a0.sin());
        b.line_to(centre.0 + 40.0 * a1.cos(), centre.1 + 40.0 * a1.sin());
        b.close();
    }
    let all = fill(w, h, &b.finish(), FillRule::NonZero, Transform::IDENTITY);
    for (i, &a) in all.iter().enumerate() {
        let (x, y) = ((i as u32 % w) as f32 + 0.5, (i as u32 / w) as f32 + 0.5);
        if (x - centre.0).hypot(y - centre.1) <= 37.0 {
            assert_eq!(a, 255, "pixel {i}");
        }
    }
}

#[test]
fn abutting_rects_in_one_path_are_opaque() {
    let mut b = PathBuilder::new();
    let mut x = 0.0f32;
    while x < 64.0 {
        b.rect(x, 0.0, 0.37, 16.0);
        x += 0.37;
    }
    let a = fill(64, 16, &b.finish(), FillRule::NonZero, Transform::IDENTITY);
    assert!(a.iter().all(|&v| v == 255), "{:?}", &a[..64]);
}

#[test]
fn thin_shapes_have_proportional_coverage() {
    // A rectangle 0.01 px wide, at sub-pixel offsets, covers 1% of a column.
    for k in 0..10 {
        let x = 5.0 + k as f32 * 0.099;
        let path = PathBuilder::from_rect(Rect::from_xywh(x, 0.0, 0.01, 8.0));
        let a = fill(16, 8, &path, FillRule::NonZero, Transform::IDENTITY);
        let total: u32 = a.iter().map(|&v| u32::from(v)).sum();
        // 8 rows × 2.55 levels, rounded per pixel.
        assert!((8..=40).contains(&total), "offset {x}: total {total}");
    }
    // A sliver triangle never produces coverage outside its bounds.
    let sliver = polygon(&[(1.0, 1.0), (60.0, 1.001), (60.0, 1.002)]);
    let a = fill(64, 8, &sliver, FillRule::NonZero, Transform::IDENTITY);
    for (i, &v) in a.iter().enumerate() {
        if i / 64 != 1 {
            assert_eq!(v, 0, "pixel {i}");
        }
    }
}

#[test]
fn large_and_huge_coordinates() {
    // Far larger than the canvas: the visible part is exactly covered.
    let big = PathBuilder::from_rect(Rect::from_ltrb(-1e6, -1e6, 1e6, 1e6));
    assert!(
        fill(32, 32, &big, FillRule::NonZero, Transform::IDENTITY)
            .iter()
            .all(|&a| a == 255)
    );
    // A triangle with vertices at 1e7 whose edge crosses the canvas along
    // the diagonal y = x: pixels below it are full, above it empty, and
    // diagonal pixels half covered.
    let huge = polygon(&[(-1e7, -1e7), (1e7, 1e7), (-1e7, 1e7)]);
    let a = fill(32, 32, &huge, FillRule::NonZero, Transform::IDENTITY);
    for y in 0..32usize {
        for x in 0..32usize {
            let want = match x.cmp(&y) {
                core::cmp::Ordering::Less => 255,
                core::cmp::Ordering::Equal => 128,
                core::cmp::Ordering::Greater => 0,
            };
            assert!(
                a[y * 32 + x].abs_diff(want) <= 1,
                "pixel {x},{y}: {}",
                a[y * 32 + x]
            );
        }
    }
    // At 1e30 the diagonal cannot be placed to within a pixel in any
    // float format; it must still not panic.
    let huge = polygon(&[(-1e30, -1e30), (1e30, 1e30), (-1e30, 1e30)]);
    let _ = fill(32, 32, &huge, FillRule::NonZero, Transform::IDENTITY);
    // f32::MAX coordinates and transforms that overflow to infinity.
    let max = polygon(&[(f32::MAX, 0.0), (-f32::MAX, 10.0), (0.0, f32::MAX)]);
    let _ = fill(32, 32, &max, FillRule::EvenOdd, Transform::IDENTITY);
    let _ = fill(
        32,
        32,
        &big,
        FillRule::NonZero,
        Transform::scale(1e35, 1e35),
    );
    // A path far off the canvas draws nothing.
    let away = PathBuilder::from_rect(Rect::from_xywh(1e7, 1e7, 10.0, 10.0));
    assert!(
        fill(32, 32, &away, FillRule::NonZero, Transform::IDENTITY)
            .iter()
            .all(|&a| a == 0)
    );
}

#[test]
fn non_finite_input_never_panics() {
    let bad = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::MAX,
        -0.0,
        1e-40,
    ];
    let mut c = Canvas::new(24, 24).unwrap();
    for &v in &bad {
        let mut b = PathBuilder::new();
        b.move_to(v, 3.0)
            .line_to(20.0, v)
            .quad_to(v, v, 5.0, 20.0)
            .cubic_to(1.0, v, v, 2.0, 12.0, 12.0)
            .close();
        b.rect(v, 1.0, 5.0, v);
        b.ellipse(10.0, 10.0, v, 4.0);
        let path = b.finish();
        let t = Transform::new(v, 0.0, 0.0, 1.0, v, 0.0);
        for transform in [Transform::IDENTITY, t] {
            let mut paint = Paint::solid(Color::from_rgba(v, 0.5, v, v));
            paint.alpha = v;
            c.fill_path(&path, FillRule::NonZero, transform, &paint);
            c.fill_rect(Rect::from_xywh(v, v, 3.0, 3.0), transform, &paint);
            let stroke = Stroke {
                width: v,
                miter_limit: v,
                dash: StrokeDash::new(&[v, 1.0], v),
                ..Stroke::default()
            };
            c.stroke_path(&path, &stroke, transform, &paint);
            c.save();
            c.clip_path(&path, FillRule::EvenOdd, transform, true);
            c.clip_rect(Rect::from_xywh(1.0, v, 5.0, 5.0), transform, true);
            c.paint(&paint);
            c.restore();
        }
    }
    // Finite input still draws after all of that.
    c.fill_rect(
        Rect::from_xywh(0.0, 0.0, 24.0, 24.0),
        Transform::IDENTITY,
        &Paint::default(),
    );
    assert_eq!(c.pixmap().pixel(12, 12), Some([0, 0, 0, 255]));
}

#[test]
fn ellipse_coverage_matches_area() {
    let mut b = PathBuilder::new();
    b.ellipse(32.3, 31.7, 25.2, 17.9);
    let a = fill(64, 64, &b.finish(), FillRule::NonZero, Transform::IDENTITY);
    let area: f64 = a.iter().map(|&v| f64::from(v) / 255.0).sum();
    let exact = core::f64::consts::PI * 25.2 * 17.9;
    // Flattening within 0.1 px loses at most perimeter × 0.1.
    assert!((area - exact).abs() < 0.1 * 140.0, "area {area} vs {exact}");
}

#[test]
fn aliased_fill_samples_pixel_centres() {
    let path = polygon(&[(2.4, 2.6), (9.6, 2.6), (9.6, 9.4), (2.4, 9.4)]);
    let mut c = Canvas::new(12, 12).unwrap();
    let paint = Paint {
        anti_alias: false,
        ..Paint::default()
    };
    c.fill_path(&path, FillRule::NonZero, Transform::IDENTITY, &paint);
    for y in 0..12u32 {
        for x in 0..12u32 {
            let inside = (2..10).contains(&x) && (3..9).contains(&y);
            let a = c.pixmap().pixel(x, y).unwrap()[3];
            assert_eq!(a, if inside { 255 } else { 0 }, "pixel {x},{y}");
        }
    }
}
