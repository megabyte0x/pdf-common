//! Gouraud-shaded triangle rasterization for PDF mesh shadings (types 4–7).
//!
//! Uses pixel-centre sampling with a top-left fill rule and canonical edge
//! evaluation so abutting triangles sharing an edge paint every pixel along
//! the seam exactly once with no cracks or double writes.

use crate::color::Color;
use crate::geom::{IntRect, Point};
use crate::pixmap::Pixmap;
use crate::shader::{ColorRamp, RAMP_SIZE};

/// Canonicalized edge of a positively oriented (`area > 0`) triangle in
/// device coordinates (`+x` right, `+y` down).
struct Edge {
    /// Canonical start endpoint (`(a.y, a.x) < (b.y, b.x)`).
    ax: f64,
    ay: f64,
    /// Canonical vector `b - a`.
    dx: f64,
    dy: f64,
    /// `+1.0` when the triangle's edge runs `a -> b`, `-1.0` when reversed.
    sign: f64,
    /// Whether this edge satisfies the top-left fill rule (inclusive on `== 0`).
    top_left: bool,
}

impl Edge {
    fn new(p0: [f64; 2], p1: [f64; 2]) -> Self {
        let orig_dx = p1[0] - p0[0];
        let orig_dy = p1[1] - p0[1];
        // For a positively oriented triangle in +y-down coordinates, interior
        // is to the right of p0 -> p1: a top edge has dy == 0 && dx > 0, and a
        // left edge goes upward (dy < 0).
        let top_left = orig_dy < 0.0 || (orig_dy == 0.0 && orig_dx > 0.0);
        // Canonical endpoint ordering guarantees bit-exact antisymmetry across
        // shared edges traversed in opposite directions.
        let forward = p0[1]
            .total_cmp(&p1[1])
            .then_with(|| p0[0].total_cmp(&p1[0]))
            .is_lt();
        if forward {
            Self {
                ax: p0[0],
                ay: p0[1],
                dx: orig_dx,
                dy: orig_dy,
                sign: 1.0,
                top_left,
            }
        } else {
            Self {
                ax: p1[0],
                ay: p1[1],
                dx: p0[0] - p1[0],
                dy: p0[1] - p1[1],
                sign: -1.0,
                top_left,
            }
        }
    }

    #[inline]
    fn row_term(&self, py: f64) -> f64 {
        self.dx * (py - self.ay)
    }

    #[inline]
    fn eval(&self, row_term: f64, px: f64) -> f64 {
        self.sign * (row_term - self.dy * (px - self.ax))
    }

    #[inline]
    fn inside(&self, val: f64) -> bool {
        val > 0.0 || (val == 0.0 && self.top_left)
    }
}

struct PreparedTriangle {
    edges: [Edge; 3],
    inv_area: f64,
    x0: u32,
    x1: u32,
    y0: u32,
    y1: u32,
    swapped: bool,
}

fn prepare_triangle(
    points: [Point; 3],
    target_bounds: IntRect,
    clip: IntRect,
) -> Option<PreparedTriangle> {
    if !points[0].is_finite() || !points[1].is_finite() || !points[2].is_finite() {
        return None;
    }
    let bounds = clip.intersect(target_bounds);
    if bounds.is_empty() {
        return None;
    }
    let p0 = [f64::from(points[0].x), f64::from(points[0].y)];
    let mut p1 = [f64::from(points[1].x), f64::from(points[1].y)];
    let mut p2 = [f64::from(points[2].x), f64::from(points[2].y)];

    let mut area = (p1[0] - p0[0]) * (p2[1] - p0[1]) - (p1[1] - p0[1]) * (p2[0] - p0[0]);
    if !area.is_finite() || area == 0.0 {
        return None;
    }
    let swapped = area < 0.0;
    if swapped {
        core::mem::swap(&mut p1, &mut p2);
        area = -area;
    }
    let inv_area = 1.0 / area;
    if !inv_area.is_finite() {
        return None;
    }

    let min_x = p0[0].min(p1[0]).min(p2[0]).floor();
    let max_x = p0[0].max(p1[0]).max(p2[0]).ceil();
    let min_y = p0[1].min(p1[1]).min(p2[1]).floor();
    let max_y = p0[1].max(p1[1]).max(p2[1]).ceil();
    let bx0 = f64::from(bounds.x0);
    let bx1 = f64::from(bounds.x1);
    let by0 = f64::from(bounds.y0);
    let by1 = f64::from(bounds.y1);
    if max_x <= bx0 || min_x >= bx1 || max_y <= by0 || min_y >= by1 {
        return None;
    }
    let x0 = min_x.clamp(bx0, bx1) as u32;
    let x1 = max_x.clamp(bx0, bx1) as u32;
    let y0 = min_y.clamp(by0, by1) as u32;
    let y1 = max_y.clamp(by0, by1) as u32;
    if x0 >= x1 || y0 >= y1 {
        return None;
    }

    // edges[0] is opposite p0 (p1 -> p2), edges[1] opposite p1 (p2 -> p0),
    // edges[2] opposite p2 (p0 -> p1), so edges[i].eval / area == weight of vertex i.
    let edges = [Edge::new(p1, p2), Edge::new(p2, p0), Edge::new(p0, p1)];
    Some(PreparedTriangle {
        edges,
        inv_area,
        x0,
        x1,
        y0,
        y1,
        swapped,
    })
}

/// Fills a triangle into `target` (premultiplied RGBA8) inside `clip`,
/// interpolating straight RGBA colours at pixel centres with a top-left fill
/// rule (no seams, no anti-aliasing). Returns the number of pixels written.
///
/// Non-finite points or degenerate triangles are ignored and return `0`.
pub fn fill_triangle(
    target: &mut Pixmap,
    points: [Point; 3],
    mut colors: [[f32; 4]; 3],
    clip: IntRect,
) -> u64 {
    let Some(tri) = prepare_triangle(points, target.bounds(), clip) else {
        return 0;
    };
    if tri.swapped {
        colors.swap(1, 2);
    }
    let width = target.width() as usize;
    let pixels = target.data_mut().as_chunks_mut::<4>().0;
    let mut touched = 0u64;

    for y in tri.y0..tri.y1 {
        let py = f64::from(y) + 0.5;
        let r0 = tri.edges[0].row_term(py);
        let r1 = tri.edges[1].row_term(py);
        let r2 = tri.edges[2].row_term(py);
        let row_offset = y as usize * width;
        for x in tri.x0..tri.x1 {
            let px = f64::from(x) + 0.5;
            let e0 = tri.edges[0].eval(r0, px);
            if !tri.edges[0].inside(e0) {
                continue;
            }
            let e1 = tri.edges[1].eval(r1, px);
            if !tri.edges[1].inside(e1) {
                continue;
            }
            let e2 = tri.edges[2].eval(r2, px);
            if !tri.edges[2].inside(e2) {
                continue;
            }
            let w0 = (e0 * tri.inv_area) as f32;
            let w1 = (e1 * tri.inv_area) as f32;
            let w2 = (e2 * tri.inv_area) as f32;
            let r = w0 * colors[0][0] + w1 * colors[1][0] + w2 * colors[2][0];
            let g = w0 * colors[0][1] + w1 * colors[1][1] + w2 * colors[2][1];
            let b = w0 * colors[0][2] + w1 * colors[1][2] + w2 * colors[2][2];
            let a = w0 * colors[0][3] + w1 * colors[1][3] + w2 * colors[2][3];
            pixels[row_offset + x as usize] = Color::from_rgba(r, g, b, a).to_premultiplied_rgba8();
            touched += 1;
        }
    }
    touched
}

/// As [`fill_triangle`], interpolating a scalar parameter `t` at pixel centres
/// and looking up premultiplied RGBA8 colours in `ramp` over `t_range`.
/// Returns the number of pixels written.
///
/// Non-finite points or degenerate triangles are ignored and return `0`.
pub fn fill_triangle_ramp(
    target: &mut Pixmap,
    points: [Point; 3],
    mut t: [f32; 3],
    ramp: &ColorRamp,
    t_range: [f32; 2],
    clip: IntRect,
) -> u64 {
    if !t_range[0].is_finite() || !t_range[1].is_finite() {
        return 0;
    }
    let Some(tri) = prepare_triangle(points, target.bounds(), clip) else {
        return 0;
    };
    if tri.swapped {
        t.swap(1, 2);
    }
    let lut = ramp.lut();
    let t0 = t_range[0];
    let span = t_range[1] - t0;
    let inv_span = if span.abs() > 0.0 && span.is_finite() {
        1.0 / span
    } else {
        0.0
    };
    let scale = (RAMP_SIZE - 1) as f32;
    let width = target.width() as usize;
    let pixels = target.data_mut().as_chunks_mut::<4>().0;
    let mut touched = 0u64;

    for y in tri.y0..tri.y1 {
        let py = f64::from(y) + 0.5;
        let r0 = tri.edges[0].row_term(py);
        let r1 = tri.edges[1].row_term(py);
        let r2 = tri.edges[2].row_term(py);
        let row_offset = y as usize * width;
        for x in tri.x0..tri.x1 {
            let px = f64::from(x) + 0.5;
            let e0 = tri.edges[0].eval(r0, px);
            if !tri.edges[0].inside(e0) {
                continue;
            }
            let e1 = tri.edges[1].eval(r1, px);
            if !tri.edges[1].inside(e1) {
                continue;
            }
            let e2 = tri.edges[2].eval(r2, px);
            if !tri.edges[2].inside(e2) {
                continue;
            }
            let w0 = (e0 * tri.inv_area) as f32;
            let w1 = (e1 * tri.inv_area) as f32;
            let w2 = (e2 * tri.inv_area) as f32;
            let tv = w0 * t[0] + w1 * t[1] + w2 * t[2];
            let s = if inv_span == 0.0 {
                0.0
            } else {
                ((tv - t0) * inv_span).clamp(0.0, 1.0)
            };
            let idx = if s.is_finite() {
                ((s * scale + 0.5) as usize).min(RAMP_SIZE - 1)
            } else {
                0
            };
            pixels[row_offset + x as usize] = lut[idx];
            touched += 1;
        }
    }
    touched
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn vertex_and_centroid_colors() {
        let mut pm = Pixmap::new(100, 100).unwrap();
        let pts = [
            Point::new(10.0, 10.0),
            Point::new(90.0, 10.0),
            Point::new(50.0, 90.0),
        ];
        let cols = [
            [1.0, 0.0, 0.0, 1.0],
            [0.0, 1.0, 0.0, 1.0],
            [0.0, 0.0, 1.0, 1.0],
        ];
        let bounds = pm.bounds();
        let touched = fill_triangle(&mut pm, pts, cols, bounds);
        assert!(touched > 0);
        // Near vertices.
        let near_v0 = pm.pixel(14, 12).unwrap();
        assert!(near_v0[0] > 220 && near_v0[1] < 30 && near_v0[2] < 30 && near_v0[3] == 255);
        let near_v1 = pm.pixel(86, 12).unwrap();
        assert!(near_v1[1] > 220 && near_v1[0] < 30 && near_v1[2] < 30 && near_v1[3] == 255);
        let near_v2 = pm.pixel(50, 86).unwrap();
        assert!(near_v2[2] > 220 && near_v2[0] < 30 && near_v2[1] < 30 && near_v2[3] == 255);
        // Centroid at (50, 36.67).
        let c = pm.pixel(50, 36).unwrap();
        assert!((i32::from(c[0]) - 85).abs() <= 4, "{c:?}");
        assert!((i32::from(c[1]) - 85).abs() <= 4, "{c:?}");
        assert!((i32::from(c[2]) - 85).abs() <= 4, "{c:?}");
        assert_eq!(c[3], 255);
        // Outside stays transparent.
        assert_eq!(pm.pixel(0, 0).unwrap(), [0, 0, 0, 0]);
    }

    #[test]
    fn shared_edge_paints_every_pixel_exactly_once() {
        let mut pm = Pixmap::new(64, 64).unwrap();
        let a = Point::new(8.0, 8.0);
        let b = Point::new(56.0, 8.0);
        let c = Point::new(56.0, 56.0);
        let d = Point::new(8.0, 56.0);
        let white = [[1.0, 1.0, 1.0, 1.0]; 3];
        // Diagonal shared edge a-c (and also test opposite winding on second triangle).
        let bounds = pm.bounds();
        let t1 = fill_triangle(&mut pm, [a, b, c], white, bounds);
        let t2 = fill_triangle(&mut pm, [a, d, c], white, bounds);
        assert_eq!(t1 + t2, 48 * 48);
        for y in 8..56 {
            for x in 8..56 {
                assert_eq!(
                    pm.pixel(x, y).unwrap(),
                    [255, 255, 255, 255],
                    "at ({x},{y})"
                );
            }
        }
    }

    #[test]
    fn degenerate_and_non_finite_paint_nothing() {
        let mut pm = Pixmap::new(32, 32).unwrap();
        let white = [[1.0; 4]; 3];
        let bounds = pm.bounds();
        // Collinear points.
        assert_eq!(
            fill_triangle(
                &mut pm,
                [
                    Point::new(0.0, 0.0),
                    Point::new(10.0, 10.0),
                    Point::new(20.0, 20.0),
                ],
                white,
                bounds,
            ),
            0
        );
        // NaN point.
        assert_eq!(
            fill_triangle(
                &mut pm,
                [
                    Point::new(f32::NAN, 0.0),
                    Point::new(10.0, 0.0),
                    Point::new(0.0, 10.0),
                ],
                white,
                bounds,
            ),
            0
        );
        assert!(pm.pixels().iter().all(|p| *p == [0; 4]));
    }

    #[test]
    fn ramp_triangle_interpolates_parameter() {
        let mut pm = Pixmap::new(40, 40).unwrap();
        let ramp = ColorRamp::from_stops(&[
            (0.0, Color::from_rgb(1.0, 0.0, 0.0)),
            (1.0, Color::from_rgb(0.0, 0.0, 1.0)),
        ]);
        let pts = [
            Point::new(0.0, 0.0),
            Point::new(40.0, 0.0),
            Point::new(0.0, 40.0),
        ];
        let bounds = pm.bounds();
        let touched = fill_triangle_ramp(&mut pm, pts, [0.0, 1.0, 0.5], &ramp, [0.0, 1.0], bounds);
        assert!(touched > 0);
        let near_v0 = pm.pixel(1, 1).unwrap();
        assert!(near_v0[0] > 230 && near_v0[2] < 25, "{near_v0:?}");
        let near_v1 = pm.pixel(37, 1).unwrap();
        assert!(near_v1[2] > 230 && near_v1[0] < 25, "{near_v1:?}");
        let near_v2 = pm.pixel(1, 37).unwrap();
        assert!((i32::from(near_v2[0]) - 128).abs() <= 15, "{near_v2:?}");
        assert!((i32::from(near_v2[2]) - 128).abs() <= 15, "{near_v2:?}");
    }
}
