//! PDF shadings: function-based (type 1), axial (type 2), radial (type 3),
//! and mesh (types 4–7) mapped to `pdfc_raster` gradients or offscreen pixmaps.

use crate::function::PdfFunction;
use crate::mesh;
use crate::space::{MAX_COMPONENTS, Profiles, Space};
use crate::style::Intent;
use pdfc_content::{Context, invalid, numbers};
use pdfc_core::{Dictionary, Document, Error, Object, Result, Stream};
use pdfc_raster::{
    AxialGradient, Color, ColorRamp, FilterQuality, ImagePattern, IntRect, Pixmap, Point,
    RAMP_SIZE, RadialGradient, Rect, Shader, SpreadMode, Transform,
};
use std::rc::Rc;

/// Resolved shading object, preserving the stream for mesh shadings (types 4–7).
#[derive(Clone, Copy)]
pub(super) enum ShadingSource<'a> {
    Dict(&'a Dictionary<'a>),
    Stream(&'a Stream<'a>),
}

impl<'a> ShadingSource<'a> {
    pub(super) fn dict(self) -> &'a Dictionary<'a> {
        match self {
            Self::Dict(d) => d,
            Self::Stream(s) => &s.dict,
        }
    }

    pub(super) fn stream(self) -> Option<&'a Stream<'a>> {
        match self {
            Self::Dict(_) => None,
            Self::Stream(s) => Some(s),
        }
    }
}

#[derive(Clone)]
pub(super) enum Geometry {
    Axial {
        start: Point,
        end: Point,
    },
    Radial {
        start: Point,
        start_radius: f32,
        end: Point,
        end_radius: f32,
    },
}

/// Validated axial or radial shading with its pre-sampled color ramp.
#[derive(Clone)]
pub(super) struct PreparedShading {
    pub geometry: Geometry,
    pub ramp: ColorRamp,
    pub extend: [bool; 2],
    pub bbox: Option<Rect>,
    pub background: Option<Color>,
    pub anti_alias: bool,
}

/// A prepared PDF shading: either a parametric gradient (types 2–3) or a
/// pre-rasterized offscreen pixmap (types 1 and 4–7).
#[derive(Clone)]
pub(super) enum Prepared {
    Gradient(PreparedShading),
    Raster {
        image: Option<Rc<Pixmap>>,
        device_bounds: IntRect,
        background: Option<Color>,
        bbox: Option<Rect>,
        anti_alias: bool,
    },
}

impl Prepared {
    pub(super) fn background(&self) -> Option<Color> {
        match self {
            Self::Gradient(g) => g.background,
            Self::Raster { background, .. } => *background,
        }
    }

    pub(super) fn bbox(&self) -> Option<Rect> {
        match self {
            Self::Gradient(g) => g.bbox,
            Self::Raster { bbox, .. } => *bbox,
        }
    }

    pub(super) fn anti_alias(&self) -> bool {
        match self {
            Self::Gradient(g) => g.anti_alias,
            Self::Raster { anti_alias, .. } => *anti_alias,
        }
    }

    /// Builds a `pdfc_raster` shader mapped from shading space to device space.
    /// Returns `None` when a raster shading has an empty clipped extent.
    pub(super) fn shader(&self, transform: Transform) -> Option<Shader<'_>> {
        match self {
            Self::Gradient(g) => Some(g.shader(transform)),
            Self::Raster {
                image,
                device_bounds,
                ..
            } => image.as_deref().map(|img| {
                Shader::Image(ImagePattern {
                    image: img,
                    transform: Transform::translate(
                        device_bounds.x0 as f32,
                        device_bounds.y0 as f32,
                    ),
                    quality: FilterQuality::Nearest,
                    spread: SpreadMode::Transparent,
                })
            }),
        }
    }

    /// Parses (and for types 1 and 4–7, rasterizes) a PDF shading.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn parse(
        ctx: Context<'_>,
        source: ShadingSource<'_>,
        intent: Intent,
        transform: Transform,
        clip_bounds: IntRect,
        budget: &mut u64,
        work: &mut u64,
        offscreen_pixels: &mut u64,
        profiles: &mut Profiles,
    ) -> Result<Self> {
        let dict = source.dict();
        if dict.len() > 64 {
            return Err(Error::Limit("shading dictionary"));
        }
        let doc = ctx.doc;
        let kind = dict.get_deref(b"ShadingType", doc)?.as_i64()?;
        if !matches!(kind, 1..=7) {
            return Err(Error::Unsupported("shading type"));
        }

        let space = Space::resolve(ctx, dict.get_deref(b"ColorSpace", doc)?, budget, profiles)?;
        if matches!(space, Space::Pattern(_)) {
            return Err(invalid("pattern shading color space"));
        }
        intent.check(&space)?;
        let components = space.components();

        let background = if dict.has(b"Background") {
            let arr = dict.get_deref(b"Background", doc)?.as_array()?;
            if arr.len() != components {
                return Err(invalid("shading Background"));
            }
            let mut vals = [0.0f32; MAX_COMPONENTS];
            for (slot, obj) in vals[..components].iter_mut().zip(arr) {
                let v = doc.dereference(obj).as_f64()? as f32;
                if !v.is_finite() {
                    return Err(invalid("shading Background value"));
                }
                *slot = v;
            }
            Some(space.convert_slice(&vals[..components], intent)?)
        } else {
            None
        };

        let bbox = if dict.has(b"BBox") {
            let [x0, y0, x1, y1] = numbers(dict.get_deref(b"BBox", doc)?.as_array()?)?;
            if x0 > x1 || y0 > y1 {
                return Err(invalid("shading BBox"));
            }
            Some(Rect::from_ltrb(x0, y0, x1, y1))
        } else {
            None
        };

        let anti_alias = if dict.has(b"AntiAlias") {
            dict.get_deref(b"AntiAlias", doc)?.as_bool()?
        } else {
            true
        };

        match kind {
            2 | 3 => {
                let gradient = parse_gradient(
                    doc, dict, kind, &space, intent, background, bbox, anti_alias, budget, work,
                )?;
                Ok(Self::Gradient(gradient))
            }
            1 => parse_function_based(
                ctx,
                dict,
                &space,
                intent,
                transform,
                clip_bounds,
                background,
                bbox,
                anti_alias,
                budget,
                work,
                offscreen_pixels,
            ),
            4..=7 => {
                let stream = source.stream().ok_or(invalid("mesh shading stream"))?;
                let device_bounds = match bbox {
                    Some(b) => b.transform(transform).round_out().intersect(clip_bounds),
                    None => clip_bounds,
                };
                if device_bounds.is_empty() {
                    return Ok(Self::Raster {
                        image: None,
                        device_bounds,
                        background,
                        bbox,
                        anti_alias,
                    });
                }
                let (w, h) = (device_bounds.width(), device_bounds.height());
                let pixels = u64::from(w) * u64::from(h);
                charge_offscreen(offscreen_pixels, work, pixels)?;
                let mut pixmap =
                    Pixmap::new(w, h).map_err(|_| Error::Limit("shading allocation"))?;
                let local_transform = transform.then(Transform::translate(
                    -(device_bounds.x0 as f32),
                    -(device_bounds.y0 as f32),
                ));
                mesh::rasterize_mesh(
                    doc,
                    stream,
                    kind,
                    &space,
                    intent,
                    local_transform,
                    &mut pixmap,
                    budget,
                    work,
                )?;
                Ok(Self::Raster {
                    image: Some(Rc::new(pixmap)),
                    device_bounds,
                    background,
                    bbox,
                    anti_alias,
                })
            }
            _ => Err(Error::Unsupported("shading type")),
        }
    }
}

fn charge_offscreen(offscreen_pixels: &mut u64, work: &mut u64, pixels: u64) -> Result<()> {
    *offscreen_pixels = offscreen_pixels
        .checked_sub(pixels)
        .ok_or(Error::Limit("offscreen pixels"))?;
    *work = work
        .checked_sub(pixels.saturating_mul(4).saturating_add(256))
        .ok_or(Error::Limit("raster work"))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn parse_gradient(
    doc: &Document<'_>,
    dict: &Dictionary<'_>,
    kind: i64,
    space: &Space,
    intent: Intent,
    background: Option<Color>,
    bbox: Option<Rect>,
    anti_alias: bool,
    budget: &mut u64,
    work: &mut u64,
) -> Result<PreparedShading> {
    let geometry = match kind {
        2 => {
            let [x0, y0, x1, y1] = numbers(dict.get_deref(b"Coords", doc)?.as_array()?)?;
            Geometry::Axial {
                start: Point::new(x0, y0),
                end: Point::new(x1, y1),
            }
        }
        3 => {
            let [x0, y0, r0, x1, y1, r1] = numbers(dict.get_deref(b"Coords", doc)?.as_array()?)?;
            if r0 < 0.0 || r1 < 0.0 {
                return Err(invalid("negative radial shading radius"));
            }
            Geometry::Radial {
                start: Point::new(x0, y0),
                start_radius: r0,
                end: Point::new(x1, y1),
                end_radius: r1,
            }
        }
        _ => return Err(Error::Unsupported("shading type")),
    };

    let domain = if dict.has(b"Domain") {
        let arr = dict.get_deref(b"Domain", doc)?.as_array()?;
        if arr.len() != 2 {
            return Err(invalid("shading Domain"));
        }
        let t0 = doc.dereference(&arr[0]).as_f64()?;
        let t1 = doc.dereference(&arr[1]).as_f64()?;
        if !t0.is_finite() || !t1.is_finite() {
            return Err(invalid("shading Domain value"));
        }
        [t0, t1]
    } else {
        [0.0, 1.0]
    };

    let extend = if dict.has(b"Extend") {
        let arr = dict.get_deref(b"Extend", doc)?.as_array()?;
        if arr.len() != 2 {
            return Err(invalid("shading Extend"));
        }
        [
            doc.dereference(&arr[0]).as_bool()?,
            doc.dereference(&arr[1]).as_bool()?,
        ]
    } else {
        [false, false]
    };

    let components = space.components();
    let func = PdfFunction::parse(doc, dict.get_deref(b"Function", doc)?, components, budget)?;
    let per_sample_cost = func.eval_cost().saturating_add(space.eval_cost());
    let ramp_work = (RAMP_SIZE as u64)
        .checked_mul(per_sample_cost)
        .ok_or(Error::Limit("raster work"))?;
    *work = work
        .checked_sub(ramp_work)
        .ok_or(Error::Limit("raster work"))?;
    let mut colors = Vec::with_capacity(RAMP_SIZE);
    let mut scratch = [0.0f32; MAX_COMPONENTS];
    for i in 0..RAMP_SIZE {
        let s = i as f64 / (RAMP_SIZE - 1) as f64;
        let t = domain[0] + s * (domain[1] - domain[0]);
        func.eval(t, &mut scratch[..components])?;
        colors.push(space.convert_slice(&scratch[..components], intent)?);
    }
    let mut iter = colors.into_iter();
    let ramp = ColorRamp::from_fn(|_| iter.next().unwrap_or(Color::TRANSPARENT));

    Ok(PreparedShading {
        geometry,
        ramp,
        extend,
        bbox,
        background,
        anti_alias,
    })
}

#[allow(clippy::too_many_arguments)]
fn parse_function_based(
    ctx: Context<'_>,
    dict: &Dictionary<'_>,
    space: &Space,
    intent: Intent,
    transform: Transform,
    clip_bounds: IntRect,
    background: Option<Color>,
    bbox: Option<Rect>,
    anti_alias: bool,
    budget: &mut u64,
    work: &mut u64,
    offscreen_pixels: &mut u64,
) -> Result<Prepared> {
    let doc = ctx.doc;
    let [xmin, xmax, ymin, ymax] = if dict.has(b"Domain") {
        let [x0, x1, y0, y1] = numbers(dict.get_deref(b"Domain", doc)?.as_array()?)?;
        if x0 > x1 || y0 > y1 {
            return Err(invalid("shading Domain"));
        }
        [x0, x1, y0, y1]
    } else {
        [0.0, 1.0, 0.0, 1.0]
    };
    let matrix = optional_matrix(dict, ctx)?;
    let components = space.components();
    let func = PdfFunction::parse_n(
        doc,
        dict.get_deref(b"Function", doc)?,
        2,
        components,
        budget,
    )?;

    let domain_to_device = matrix.then(transform);
    let Some(device_to_domain) = domain_to_device.invert() else {
        return Ok(Prepared::Raster {
            image: None,
            device_bounds: IntRect::default(),
            background,
            bbox,
            anti_alias,
        });
    };

    let domain_rect = Rect::from_ltrb(xmin, ymin, xmax, ymax)
        .transform(domain_to_device)
        .round_out();
    let mut device_bounds = domain_rect.intersect(clip_bounds);
    if let Some(b) = bbox {
        device_bounds = device_bounds.intersect(b.transform(transform).round_out());
    }
    if device_bounds.is_empty() {
        return Ok(Prepared::Raster {
            image: None,
            device_bounds,
            background,
            bbox,
            anti_alias,
        });
    }

    let (w, h) = (device_bounds.width(), device_bounds.height());
    let pixels = u64::from(w) * u64::from(h);
    charge_offscreen(offscreen_pixels, work, pixels)?;
    let per_pixel_cost = func.eval_cost().saturating_add(space.eval_cost());
    let eval_work = pixels
        .checked_mul(per_pixel_cost)
        .ok_or(Error::Limit("raster work"))?;
    *work = work
        .checked_sub(eval_work)
        .ok_or(Error::Limit("raster work"))?;

    let mut pixmap = Pixmap::new(w, h).map_err(|_| Error::Limit("shading allocation"))?;
    let out_pixels = pixmap.data_mut().as_chunks_mut::<4>().0;
    let mut scratch = [0.0f32; MAX_COMPONENTS];
    let width = w as usize;
    for ly in 0..h {
        let py = (device_bounds.y0 + ly as i32) as f32 + 0.5;
        let row_offset = ly as usize * width;
        for lx in 0..w {
            let px = (device_bounds.x0 + lx as i32) as f32 + 0.5;
            let dom = device_to_domain.apply(Point::new(px, py));
            if dom.x >= xmin && dom.x <= xmax && dom.y >= ymin && dom.y <= ymax {
                func.eval_n(&[dom.x, dom.y], &mut scratch[..components])?;
                let c = space.convert_slice(&scratch[..components], intent)?;
                out_pixels[row_offset + lx as usize] = c.to_premultiplied_rgba8();
            }
        }
    }

    Ok(Prepared::Raster {
        image: Some(Rc::new(pixmap)),
        device_bounds,
        background,
        bbox,
        anti_alias,
    })
}

impl PreparedShading {
    /// Builds a `pdfc_raster` shader mapped from shading space to device space.
    pub(super) fn shader(&self, transform: Transform) -> Shader<'static> {
        match self.geometry {
            Geometry::Axial { start, end } => Shader::Axial(AxialGradient {
                start,
                end,
                ramp: self.ramp.clone(),
                extend: self.extend,
                transform,
            }),
            Geometry::Radial {
                start,
                start_radius,
                end,
                end_radius,
            } => Shader::Radial(RadialGradient {
                start,
                start_radius,
                end,
                end_radius,
                ramp: self.ramp.clone(),
                extend: self.extend,
                transform,
            }),
        }
    }
}

/// Returns `true` when the shading dictionary represents a rasterized shading
/// (types 1 and 4–7) whose cache key must include transform and clip bounds.
pub(super) fn is_raster_type(dict: &Dictionary<'_>, doc: &Document<'_>) -> bool {
    dict.get_deref(b"ShadingType", doc)
        .and_then(Object::as_i64)
        .is_ok_and(|t| matches!(t, 1 | 4..=7))
}

/// Validates a `/Pattern` dictionary's optional `/Matrix` entry (default identity).
pub(super) fn optional_matrix(dict: &Dictionary<'_>, ctx: Context<'_>) -> Result<Transform> {
    if !dict.has(b"Matrix") {
        return Ok(Transform::IDENTITY);
    }
    let obj = dict.get_deref(b"Matrix", ctx.doc)?;
    let [a, b, c, d, e, f] = numbers(obj.as_array()?)?;
    let m = Transform::new(a, b, c, d, e, f);
    if !m.is_finite() {
        return Err(invalid("pattern matrix"));
    }
    Ok(m)
}

/// Resolves a shading dictionary or stream from a `/Shading` resource or `/Pattern` entry.
pub(super) fn resolve_source<'a>(
    obj: &'a Object<'a>,
    ctx: Context<'a>,
) -> Result<ShadingSource<'a>> {
    match ctx.doc.dereference(obj) {
        Object::Dictionary(d) => Ok(ShadingSource::Dict(d)),
        Object::Stream(s) => Ok(ShadingSource::Stream(s)),
        _ => Err(invalid("shading dictionary")),
    }
}
