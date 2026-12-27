//! Bounded image embedding, affine placement with clipping, and antialiased shape fills.
use crate::color::Rgb;
use pdfc_build::{Builder, Error, Graphic, Result};

const MAX_SHAPE_SIDE: u32 = 1024;

/// Fractional crop insets in `[0.0, 1.0)` matching OOXML `a:srcRect`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct CropRect {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl CropRect {
    pub(crate) fn is_empty(self) -> bool {
        self.left == 0.0 && self.top == 0.0 && self.right == 0.0 && self.bottom == 0.0
    }
}

/// Image crop/flip/rotation parameters.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct ImageTransform {
    pub crop: CropRect,
    /// Clockwise rotation in degrees in slide (Y-down) space.
    pub rot_deg: f64,
    pub flip_h: bool,
    pub flip_v: bool,
}

impl ImageTransform {
    pub(crate) fn is_identity(self) -> bool {
        self.crop.is_empty()
            && !self.flip_h
            && !self.flip_v
            && normalize_deg(self.rot_deg).abs() < 1e-4
    }
}

pub(crate) fn normalize_deg(deg: f64) -> f64 {
    let mut d = deg % 360.0;
    if d < 0.0 {
        d += 360.0;
    }
    if (d - 360.0).abs() < 1e-4 { 0.0 } else { d }
}

/// How a graphic should be drawn onto a PDF page.
#[derive(Clone, Copy, Debug)]
pub(crate) enum GraphicPlacement {
    Plain([f64; 4]),
    Transformed {
        matrix: [f64; 6],
        clip: Option<[f64; 4]>,
    },
}

/// Checks image header dimensions against `max_pixels` and `pixel_budget` before embedding.
fn check_image_budget(data: &[u8], max_pixels: u64, pixel_budget: &mut u64) -> Result<()> {
    let pixels = if data.starts_with(b"\x89PNG") {
        let options = pdfc_png::DecodeOptions::default();
        let info =
            pdfc_png::read_info(data, &options).map_err(|_| Error::Unsupported("PNG header"))?;
        if info.animation.is_some() {
            return Err(Error::Unsupported("animated PNG"));
        }
        u64::from(info.header.width_px) * u64::from(info.header.height_px)
    } else {
        let info = pdfc_jpeg::read_info(data).map_err(|_| Error::Unsupported("JPEG header"))?;
        u64::from(info.width) * u64::from(info.height)
    };
    if pixels == 0 || pixels > max_pixels {
        return Err(Error::Limit("image pixels"));
    }
    *pixel_budget = pixel_budget
        .checked_sub(pixels)
        .ok_or(Error::Limit("image pixels"))?;
    Ok(())
}

/// Embeds a PNG or JPEG into `pdf` and computes its PDF placement (either plain
/// `[x, y, w, h]` or an affine matrix + normalized clip rect for `Builder::graphic_transformed`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn embed_transformed_image(
    pdf: &mut Builder,
    data: &[u8],
    slide_rect: [f64; 4], // [x, y_top_down, w, h] in slide Y-down pt
    slide_height: f64,
    transform: ImageTransform,
    max_pixels: u64,
    pixel_budget: &mut u64,
) -> Result<(Graphic, GraphicPlacement)> {
    check_image_budget(data, max_pixels, pixel_budget)?;
    let graphic = if data.starts_with(b"\x89PNG") {
        pdf.embed_png(data)?
    } else {
        pdf.embed_jpeg(data)?
    };
    let [sx, sy, sw, sh] = slide_rect;
    if transform.is_identity() {
        return Ok((
            graphic,
            GraphicPlacement::Plain([sx, slide_height - sy - sh, sw, sh]),
        ));
    }

    let c = transform.crop;
    let vis_w = 1.0 - c.left - c.right;
    let vis_h = 1.0 - c.top - c.bottom;
    if vis_w <= 1e-6 || vis_h <= 1e-6 {
        return Err(Error::Invalid("image crop leaves empty area".into()));
    }

    // Map normalized image space (u, v) where u=0..1 left-to-right, v=0..1 bottom-to-top
    // so that [l, 1-r] x [b, 1-t] maps onto local [-sw/2, sw/2] x [-sh/2, sh/2],
    // then apply flips, rotate by -rot_deg (CW in Y-down == CCW by -rot_deg in Y-up),
    // and translate to PDF box center (cx_pdf, cy_pdf).
    let su = sw / vis_w;
    let sv = sh / vis_h;
    let ox = -0.5 * sw - c.left * su;
    let oy = -0.5 * sh - c.bottom * sv;
    let fx = if transform.flip_h { -1.0 } else { 1.0 };
    let fy = if transform.flip_v { -1.0 } else { 1.0 };

    // Linear coefficients before rotation: lx = (fx*su)*u + (fx*ox), ly = (fy*sv)*v + (fy*oy).
    let rad = (-normalize_deg(transform.rot_deg)).to_radians();
    let (sin, cos) = rad.sin_cos();

    let cx_pdf = sx + 0.5 * sw;
    let cy_pdf = slide_height - (sy + 0.5 * sh);

    let a = cos * (fx * su);
    let b = sin * (fx * su);
    let mc = -sin * (fy * sv);
    let d = cos * (fy * sv);
    let e = cos * (fx * ox) - sin * (fy * oy) + cx_pdf;
    let f = sin * (fx * ox) + cos * (fy * oy) + cy_pdf;

    let clip = (!c.is_empty()).then_some([c.left, c.bottom, vis_w, vis_h]);
    Ok((
        graphic,
        GraphicPlacement::Transformed {
            matrix: [a, b, mc, d, e, f],
            clip,
        },
    ))
}

/// Supported preset shape fills rasterized as antialiased RGBA masks when non-rectangular or rotated.
#[derive(Clone, Copy, Debug)]
pub(crate) enum FillShape<'a> {
    Polygon(&'a [[f64; 2]]),
    Ellipse,
    RoundRect { radius_x: f64, radius_y: f64 },
}

/// Rasterizes a filled shape inside its axis-aligned PDF bounding box `[min_x, min_y, w, h]`
/// (using 2x supersampling for clean edges) and embeds it via `Builder::embed_png`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn embed_filled_shape(
    pdf: &mut Builder,
    bounds_pdf: [f64; 4], // [x, y, w, h] in PDF Y-up coordinates
    center_pdf: [f64; 2],
    local_size: [f64; 2],
    rot_ccw_rad: f64,
    shape: FillShape<'_>,
    fill: Rgb,
    max_pixels: u64,
    pixel_budget: &mut u64,
) -> Result<Graphic> {
    let [bx, by, bw, bh] = bounds_pdf;
    let scale = 2.0_f64.min(f64::from(MAX_SHAPE_SIDE) / bw.max(bh).max(1.0));
    let pw = (bw * scale).ceil().clamp(2.0, f64::from(MAX_SHAPE_SIDE)) as u32;
    let ph = (bh * scale).ceil().clamp(2.0, f64::from(MAX_SHAPE_SIDE)) as u32;
    let pixels = u64::from(pw) * u64::from(ph);
    if pixels > max_pixels.min(*pixel_budget) {
        return Err(Error::Limit("shape fill pixels"));
    }
    *pixel_budget = pixel_budget
        .checked_sub(pixels)
        .ok_or(Error::Limit("shape fill pixels"))?;
    let r = (fill[0] * 255.0).round().clamp(0.0, 255.0) as u8;
    let g = (fill[1] * 255.0).round().clamp(0.0, 255.0) as u8;
    let b = (fill[2] * 255.0).round().clamp(0.0, 255.0) as u8;
    let (sin, cos) = (-rot_ccw_rad).sin_cos();
    let [cx, cy] = center_pdf;
    let [lw, lh] = local_size;
    let mut rgba = vec![0u8; pw as usize * ph as usize * 4];
    for row in 0..ph {
        for col in 0..pw {
            let mut hits = 0u32;
            for sy in [0.25, 0.75] {
                let y = by + bh - (f64::from(row) + sy) / f64::from(ph) * bh;
                for sx in [0.25, 0.75] {
                    let x = bx + (f64::from(col) + sx) / f64::from(pw) * bw;
                    let inside = match shape {
                        FillShape::Polygon(pts) => point_in_polygon([x, y], pts),
                        FillShape::Ellipse => {
                            let dx = x - cx;
                            let dy = y - cy;
                            let lx = dx * cos - dy * sin;
                            let ly = dx * sin + dy * cos;
                            let nx = lx / (lw * 0.5).max(1e-6);
                            let ny = ly / (lh * 0.5).max(1e-6);
                            nx * nx + ny * ny <= 1.0
                        }
                        FillShape::RoundRect { radius_x, radius_y } => {
                            let dx = x - cx;
                            let dy = y - cy;
                            let lx = (dx * cos - dy * sin).abs();
                            let ly = (dx * sin + dy * cos).abs();
                            let hx = lw * 0.5;
                            let hy = lh * 0.5;
                            if lx > hx || ly > hy {
                                false
                            } else {
                                let ix = (hx - radius_x).max(0.0);
                                let iy = (hy - radius_y).max(0.0);
                                if lx <= ix || ly <= iy {
                                    true
                                } else {
                                    let ux = (lx - ix) / radius_x.max(1e-6);
                                    let uy = (ly - iy) / radius_y.max(1e-6);
                                    ux * ux + uy * uy <= 1.0
                                }
                            }
                        }
                    };
                    if inside {
                        hits += 1;
                    }
                }
            }
            if hits > 0 {
                let idx = (row as usize * pw as usize + col as usize) * 4;
                rgba[idx] = r;
                rgba[idx + 1] = g;
                rgba[idx + 2] = b;
                rgba[idx + 3] = ((hits * 255 + 2) / 4) as u8;
            }
        }
    }
    let png = pdfc_png::encode(
        &rgba,
        pw,
        ph,
        &pdfc_png::EncodeOptions::new(pdfc_png::ColorType::Rgba),
    )
    .map_err(|_| Error::Unsupported("shape fill encode"))?;
    pdf.embed_png(&png)
}

fn point_in_polygon([px, py]: [f64; 2], pts: &[[f64; 2]]) -> bool {
    if pts.len() < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = pts.len() - 1;
    for i in 0..pts.len() {
        let [xi, yi] = pts[i];
        let [xj, yj] = pts[j];
        if ((yi > py) != (yj > py)) && (px < (xj - xi) * (py - yi) / (yj - yi) + xi) {
            inside = !inside;
        }
        j = i;
    }
    inside
}
