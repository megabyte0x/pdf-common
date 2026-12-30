use crate::shading;
use crate::space::{MAX_COMPONENTS, Profiles, Space};
use pdfc_color::RenderingIntent;
use pdfc_content::{Context, invalid, numbers};
use pdfc_core::{Dictionary, Document, Error, Object, Result, Stream};
use pdfc_raster::{
    BlendMode, Color, LineCap, LineJoin, Mask, Paint, Stroke, StrokeDash, Transform,
};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Intent {
    /// `None` for an intent of an unknown name.
    kind: Option<RenderingIntent>,
    /// Whether the graphics state asks for black point compensation.
    compensate: bool,
}

impl Default for Intent {
    fn default() -> Self {
        Self {
            kind: Some(RenderingIntent::RelativeColorimetric),
            compensate: false,
        }
    }
}

/// How an ICC profile's colours are converted.
#[derive(Clone, Copy)]
pub(super) struct Conversion {
    pub intent: RenderingIntent,
    pub compensate: bool,
}

impl Intent {
    /// This intent with the kind that `value` names.
    pub(super) fn named(self, value: &Object<'_>) -> Result<Self> {
        let kind = match value.as_name()? {
            b"Perceptual" => Some(RenderingIntent::Perceptual),
            b"RelativeColorimetric" => Some(RenderingIntent::RelativeColorimetric),
            b"Saturation" => Some(RenderingIntent::Saturation),
            b"AbsoluteColorimetric" => Some(RenderingIntent::AbsoluteColorimetric),
            _ => None,
        };
        Ok(Self { kind, ..self })
    }

    pub(super) fn resolve_icc(self) -> Result<Conversion> {
        let intent = self
            .kind
            .ok_or(Error::Unsupported("ICC rendering intent"))?;
        Ok(Conversion {
            intent,
            compensate: self.compensate,
        })
    }

    pub(super) fn check(self, space: &Space) -> Result<()> {
        if self.kind.is_none() && space.uses_icc() {
            return Err(Error::Unsupported("ICC rendering intent"));
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(super) enum ActivePattern<'a> {
    Tiling {
        stream: &'a Stream<'a>,
        uncolored: Option<Color>,
        pattern_space: Transform,
    },
    Shading {
        dict: &'a Dictionary<'a>,
        pattern_space: Transform,
    },
}

#[derive(Clone)]
pub(super) enum PaintSource<'a> {
    Solid(Color),
    /// Deferred color conversion for ICC-dependent spaces so rendering intent
    /// changes between color selection and painting take effect accurately.
    Deferred([f32; MAX_COMPONENTS], usize),
    Pattern(ActivePattern<'a>),
    None,
}

#[derive(Clone)]
pub(super) struct Style<'a> {
    pub intent: Intent,
    pub source: [PaintSource<'a>; 2],
    pub alpha: [f32; 2],
    pub blend: BlendMode,
    pub pen: Stroke,
    pub space: [Space; 2],
    pub soft_mask: Option<Rc<Mask>>,
    pub color_locked: bool,
}

impl Default for Style<'_> {
    fn default() -> Self {
        Self {
            intent: Intent::default(),
            source: [
                PaintSource::Solid(Color::BLACK),
                PaintSource::Solid(Color::BLACK),
            ],
            alpha: [1.; 2],
            blend: BlendMode::Normal,
            pen: Stroke::default(),
            space: [Space::Gray, Space::Gray],
            soft_mask: None,
            color_locked: false,
        }
    }
}

fn blend(name: &[u8]) -> Result<BlendMode> {
    Ok(match name {
        b"Normal" | b"Compatible" => BlendMode::Normal,
        b"Multiply" => BlendMode::Multiply,
        b"Screen" => BlendMode::Screen,
        b"Overlay" => BlendMode::Overlay,
        b"Darken" => BlendMode::Darken,
        b"Lighten" => BlendMode::Lighten,
        b"ColorDodge" => BlendMode::ColorDodge,
        b"ColorBurn" => BlendMode::ColorBurn,
        b"HardLight" => BlendMode::HardLight,
        b"SoftLight" => BlendMode::SoftLight,
        b"Difference" => BlendMode::Difference,
        b"Exclusion" => BlendMode::Exclusion,
        b"Hue" => BlendMode::Hue,
        b"Saturation" => BlendMode::Saturation,
        b"Color" => BlendMode::Color,
        b"Luminosity" => BlendMode::Luminosity,
        _ => return Err(Error::Unsupported("blend mode")),
    })
}

pub(super) fn blend_value(obj: &Object<'_>, doc: &Document<'_>) -> Result<BlendMode> {
    let obj = doc.dereference(obj);
    if let Ok(name) = obj.as_name() {
        return blend(name);
    }
    let items = obj.as_array()?;
    if items.is_empty() || items.len() > 16 {
        return Err(invalid("blend mode array"));
    }
    for item in items {
        if let Ok(mode) = doc.dereference(item).as_name().and_then(blend) {
            return Ok(mode);
        }
    }
    Err(Error::Unsupported("blend mode"))
}

impl<'a> Style<'a> {
    pub(super) fn stencil_ink(&self, intent: Intent) -> Result<Color> {
        intent.check(&self.space[0])?;
        match &self.source[0] {
            PaintSource::Solid(color) => Ok(*color),
            PaintSource::Deferred(vals, count) => {
                self.space[0].convert_slice(&vals[..*count], intent)
            }
            PaintSource::None => Ok(Color::TRANSPARENT),
            PaintSource::Pattern(_) => Err(Error::Unsupported("pattern stencil mask")),
        }
    }

    pub(super) fn is_solid_like(&self, i: usize) -> bool {
        matches!(
            self.source[i],
            PaintSource::Solid(_) | PaintSource::Deferred(_, _)
        )
    }

    /// Resolves solid or deferred ICC-dependent paint under the current intent.
    /// Returns `None` if the active color paints nothing (e.g. unset pattern or `/None` separation).
    pub(super) fn solid_paint(&self, i: usize) -> Result<Option<Paint<'_>>> {
        self.intent.check(&self.space[i])?;
        let color = match &self.source[i] {
            PaintSource::Solid(color) => *color,
            PaintSource::Deferred(vals, count) => {
                self.space[i].convert_slice(&vals[..*count], self.intent)?
            }
            PaintSource::None => return Ok(None),
            PaintSource::Pattern(_) => return Err(invalid("expected solid paint")),
        };
        if color.a == 0.0 {
            return Ok(None);
        }
        Ok(Some(Paint {
            alpha: self.alpha[i],
            blend_mode: self.blend,
            soft_mask: self.soft_mask.as_deref(),
            ..Paint::solid(color)
        }))
    }

    pub(super) fn composite(&self, i: usize) -> Paint<'_> {
        let color = match self.source[i] {
            PaintSource::Solid(c) => c,
            _ => Color::BLACK,
        };
        Paint {
            alpha: self.alpha[i],
            blend_mode: self.blend,
            soft_mask: self.soft_mask.as_deref(),
            ..Paint::solid(color)
        }
    }

    /// Applies an `ExtGState` dictionary, returning any soft-mask dictionary entry
    /// that must be rasterized by the renderer in the current coordinate space.
    pub(super) fn extended(
        &mut self,
        d: &'a Dictionary<'a>,
        doc: &'a Document<'a>,
    ) -> Result<Option<&'a Dictionary<'a>>> {
        if d.len() > 32 {
            return Err(Error::Limit("graphics parameters"));
        }
        let mut smask_dict = None;
        for (key, value) in d.iter() {
            let a = std::slice::from_ref(value);
            match key {
                b"Type" | b"FL" | b"BG" | b"BG2" | b"UCR" | b"UCR2" | b"HT" | b"HTO" | b"TR"
                | b"TR2" => {}
                b"RI" => self.intent = self.intent.named(doc.dereference(value))?,
                b"ca" | b"CA" => {
                    self.alpha[usize::from(key == b"CA")] = numbers::<1>(a)?[0].clamp(0., 1.);
                }
                b"BM" => self.blend = blend_value(value, doc)?,
                b"SMask" => {
                    let resolved = doc.dereference(value);
                    if resolved.as_name().ok() == Some(b"None") {
                        self.soft_mask = None;
                    } else {
                        smask_dict = Some(resolved.as_dict()?);
                    }
                }
                b"LW" => self.set_line_or_state(b"w", a)?,
                b"LC" => self.set_line_or_state(b"J", a)?,
                b"LJ" => self.set_line_or_state(b"j", a)?,
                b"ML" => self.set_line_or_state(b"M", a)?,
                b"D" => self.set_line_or_state(b"d", doc.dereference(value).as_array()?)?,
                // Device-dependent flags are validated and ignored; when AIS is true,
                // alpha and soft masks are approximated as opacity.
                b"OP" | b"op" | b"SA" | b"TK" | b"AIS" => {
                    let _ = doc.dereference(value).as_bool()?;
                }
                // PDF 2.0. `Default` leaves the choice to the renderer,
                // which does not compensate.
                b"UseBlackPtComp" => {
                    self.intent.compensate = match doc.dereference(value).as_name()? {
                        b"ON" => true,
                        b"OFF" | b"Default" => false,
                        _ => return Err(invalid("UseBlackPtComp")),
                    };
                }
                b"OPM" => {
                    if !matches!(doc.dereference(value).as_i64()?, 0 | 1) {
                        return Err(invalid("OPM"));
                    }
                }
                b"SM" => {
                    if !doc.dereference(value).as_f64()?.is_finite() {
                        return Err(invalid("SM"));
                    }
                }
                _ => return Err(Error::Unsupported("graphics state parameter")),
            }
        }
        Ok(smask_dict)
    }

    fn set_line_or_state(&mut self, k: &[u8], a: &[Object<'_>]) -> Result<()> {
        let one = || numbers::<1>(a).map(|[v]| v);
        match k {
            b"ri" => {
                let [value] = a else {
                    return Err(invalid("rendering intent"));
                };
                self.intent = self.intent.named(value)?;
            }
            b"w" => {
                let w = one()?;
                if w < 0. {
                    return Err(invalid("line width"));
                }
                self.pen.width = w;
            }
            b"M" => {
                let m = one()?;
                if m < 1. {
                    return Err(invalid("miter limit"));
                }
                self.pen.miter_limit = m;
            }
            b"J" => {
                self.pen.cap = match one()? {
                    0. => LineCap::Butt,
                    1. => LineCap::Round,
                    2. => LineCap::Square,
                    _ => return Err(invalid("line cap")),
                }
            }
            b"j" => {
                self.pen.join = match one()? {
                    0. => LineJoin::Miter,
                    1. => LineJoin::Round,
                    2. => LineJoin::Bevel,
                    _ => return Err(invalid("line join")),
                }
            }
            b"d" => {
                let [list, phase] = a else {
                    return Err(invalid("dash"));
                };
                let list = list.as_array()?;
                if list.len() > 128 {
                    return Err(Error::Limit("dash length"));
                }
                let values = list
                    .iter()
                    .map(|o| o.as_f64().map(|n| n as f32))
                    .collect::<Result<Vec<_>>>()?;
                self.pen.dash = if values.is_empty() {
                    None
                } else {
                    Some(
                        StrokeDash::new(&values, phase.as_f64()? as f32)
                            .ok_or(invalid("dash pattern"))?,
                    )
                };
            }
            _ => return Err(Error::Unsupported("painting operator")),
        }
        Ok(())
    }

    pub(super) fn set(
        &mut self,
        ctx: Context<'a>,
        k: &[u8],
        a: &[Object<'_>],
        pattern_space: Transform,
        profiles: &Profiles,
    ) -> Result<()> {
        match k {
            b"ri" | b"w" | b"M" | b"J" | b"j" | b"d" => self.set_line_or_state(k, a),
            _ => self.color(ctx, k, a, pattern_space, profiles),
        }
    }

    pub(super) fn select(&mut self, i: usize, space: Space) -> Result<()> {
        if self.color_locked {
            return Ok(());
        }
        self.source[i] = if matches!(space, Space::Pattern(_)) {
            PaintSource::None
        } else if space.uses_icc() {
            let (vals, count) = space.initial_components();
            PaintSource::Deferred(vals, count)
        } else {
            PaintSource::Solid(space.initial(self.intent)?)
        };
        self.space[i] = space;
        Ok(())
    }

    fn color(
        &mut self,
        ctx: Context<'a>,
        k: &[u8],
        a: &[Object<'_>],
        pattern_space: Transform,
        profiles: &Profiles,
    ) -> Result<()> {
        let i = usize::from(k.first().is_some_and(u8::is_ascii_uppercase));
        match k {
            b"sc" | b"SC" | b"scn" | b"SCN" => {}
            b"g" | b"G" => {
                if !self.color_locked {
                    self.space[i] = profiles.device(Space::Gray);
                }
            }
            b"rg" | b"RG" => {
                if !self.color_locked {
                    self.space[i] = profiles.device(Space::Rgb);
                }
            }
            b"k" | b"K" => {
                if !self.color_locked {
                    self.space[i] = profiles.device(Space::Cmyk);
                }
            }
            _ => return Err(Error::Unsupported("painting operator")),
        }
        if self.color_locked {
            return Ok(());
        }
        if let Space::Pattern(underlying) = &self.space[i] {
            if !matches!(k, b"scn" | b"SCN") {
                return Err(invalid("pattern requires scn/SCN"));
            }
            let (last, comps) = a.split_last().ok_or(invalid("pattern operand"))?;
            let name = last.as_name()?;
            let pat_obj = ctx
                .resource(b"Pattern", name)
                .ok_or(invalid("missing Pattern"))?;
            let pattern = resolve_pattern(
                ctx,
                pat_obj,
                underlying.as_deref(),
                comps,
                pattern_space,
                self.intent,
            )?;
            self.source[i] = PaintSource::Pattern(pattern);
            return Ok(());
        }
        if self.space[i].uses_icc() {
            let (vals, count) = self.space[i].parse_operands(a)?;
            self.source[i] = PaintSource::Deferred(vals, count);
        } else {
            self.source[i] = PaintSource::Solid(self.space[i].paint(a, self.intent)?);
        }
        Ok(())
    }
}

fn resolve_pattern<'a>(
    ctx: Context<'a>,
    pat_obj: &'a Object<'a>,
    underlying: Option<&Space>,
    comps: &[Object<'_>],
    pattern_space: Transform,
    intent: Intent,
) -> Result<ActivePattern<'a>> {
    let doc = ctx.doc;
    match pat_obj {
        Object::Stream(stream) => {
            let d = &stream.dict;
            if d.len() > 64 {
                return Err(Error::Limit("pattern dictionary"));
            }
            if d.get_deref(b"PatternType", doc)?.as_i64()? != 1 {
                return Err(Error::Unsupported("pattern type"));
            }
            let paint_type = d.get_deref(b"PaintType", doc)?.as_i64()?;
            let uncolored = match paint_type {
                1 => {
                    if underlying.is_some() || !comps.is_empty() {
                        return Err(invalid("colored pattern operands"));
                    }
                    None
                }
                2 => {
                    let base = underlying.ok_or(invalid("uncolored pattern base space"))?;
                    Some(base.paint(comps, intent)?)
                }
                _ => return Err(invalid("pattern PaintType")),
            };
            let tiling_type = d.get_deref(b"TilingType", doc)?.as_i64()?;
            if !matches!(tiling_type, 1..=3) {
                return Err(invalid("pattern TilingType"));
            }
            let [bx0, by0, bx1, by1] = numbers(d.get_deref(b"BBox", doc)?.as_array()?)?;
            if bx1 <= bx0 || by1 <= by0 {
                return Err(invalid("pattern BBox"));
            }
            let xstep = d.get_deref(b"XStep", doc)?.as_f64()? as f32;
            let ystep = d.get_deref(b"YStep", doc)?.as_f64()? as f32;
            if !xstep.is_finite() || !ystep.is_finite() || xstep == 0.0 || ystep == 0.0 {
                return Err(invalid("pattern step"));
            }
            let m = shading::optional_matrix(d, ctx)?;
            if m.invert().is_none() {
                return Err(invalid("singular pattern matrix"));
            }
            Ok(ActivePattern::Tiling {
                stream,
                uncolored,
                pattern_space,
            })
        }
        Object::Dictionary(dict) => {
            if dict.len() > 64 {
                return Err(Error::Limit("pattern dictionary"));
            }
            if dict.get_deref(b"PatternType", doc)?.as_i64()? != 2 {
                return Err(Error::Unsupported("pattern type"));
            }
            if underlying.is_some() || !comps.is_empty() {
                return Err(invalid("shading pattern operands"));
            }
            if !dict.has(b"Shading") {
                return Err(invalid("missing pattern Shading"));
            }
            let _ = shading::optional_matrix(dict, ctx)?;
            Ok(ActivePattern::Shading {
                dict,
                pattern_space,
            })
        }
        _ => Err(invalid("pattern object")),
    }
}
