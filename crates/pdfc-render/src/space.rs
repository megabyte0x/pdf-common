//! Resolve PDF color spaces once, then convert paint and image samples alike.
use crate::function;
use crate::style::{Conversion, Intent};
use pdfc_color::{
    AlternateSpace, CalGray, DeviceN, IccTransform, Indexed, Lab, MAX_DEVICEN_COMPONENTS,
    MAX_PROFILE_BYTES, RenderingIntent, Separation,
};
use pdfc_content::{Context, check_stream, invalid, numbers};
use pdfc_core::{Dictionary, Document, Error, Object, ObjectId, Result, Stream};
use pdfc_raster::{Color, Transform};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

pub(super) const MAX_COMPONENTS: usize = MAX_DEVICEN_COMPONENTS;
const MAX_COLOR_DEPTH: u8 = 4;

#[derive(Clone)]
pub(super) enum Space {
    Gray,
    Rgb,
    Cmyk,
    Indexed(Rc<Indexed>),
    CalGray(CalGray),
    Lab(Lab),
    Icc(Rc<IccSpace>),
    Separation(Rc<SeparationSpace>),
    DeviceN(Rc<DeviceNSpace>),
    Pattern(Option<Box<Space>>),
}

pub(super) struct IccSpace {
    components: usize,
    ranges: [[f64; 2]; 4],
    raw: Vec<u8>,
    cache_enabled: bool,
    /// What the tables for whole images may still take, shared by the page.
    table_bytes: Rc<Cell<usize>>,
    /// By intent; the second half with black point compensation.
    transforms: RefCell<[Option<IccTransform>; 8]>,
}

fn slot_of(conversion: Conversion) -> usize {
    let intent = match conversion.intent {
        RenderingIntent::Perceptual => 0,
        RenderingIntent::RelativeColorimetric => 1,
        RenderingIntent::Saturation => 2,
        // Never compensated.
        RenderingIntent::AbsoluteColorimetric => return 3,
    };
    intent + if conversion.compensate { 4 } else { 0 }
}

impl IccSpace {
    fn new(
        components: usize,
        ranges: [[f64; 2]; 4],
        raw: Vec<u8>,
        relative: IccTransform,
        cache_enabled: bool,
        table_bytes: Rc<Cell<usize>>,
    ) -> Self {
        let mut transforms = [const { None }; 8];
        transforms[1] = Some(relative);
        Self {
            components,
            ranges,
            raw,
            cache_enabled,
            table_bytes,
            transforms: RefCell::new(transforms),
        }
    }

    pub(super) fn components(&self) -> usize {
        self.components
    }

    pub(super) fn to_srgb(&self, conversion: Conversion, samples: &[f32]) -> Result<[u8; 3]> {
        if samples.len() != self.components || samples.iter().any(|v| !v.is_finite()) {
            return Err(invalid("ICC component count"));
        }
        let mut clamped = [0.0f32; 4];
        for (i, &v) in samples.iter().enumerate() {
            let [lo, hi] = self.ranges[i];
            clamped[i] = v.clamp(lo as f32, hi as f32);
        }
        self.with_transform(conversion, |transform| {
            transform
                .to_srgb(&clamped[..self.components])
                .map_err(color_error)
        })
    }

    /// Calls `f` with the transform for `conversion`, parsed on first use.
    fn with_transform<T>(
        &self,
        conversion: Conversion,
        f: impl FnOnce(&mut IccTransform) -> Result<T>,
    ) -> Result<T> {
        let slot = slot_of(conversion);
        let mut guard = self.transforms.borrow_mut();
        if guard[slot].is_none() {
            let parse = if conversion.compensate {
                IccTransform::parse_compensated
            } else {
                IccTransform::parse_with_limit
            };
            let mut transform =
                parse(&self.raw, conversion.intent, MAX_PROFILE_BYTES).map_err(color_error)?;
            if transform.components() != self.components {
                return Err(invalid("ICC component mismatch"));
            }
            if !self.cache_enabled {
                transform.disable_cache();
            }
            guard[slot] = Some(transform);
        }
        f(guard[slot].as_mut().ok_or(invalid("ICC transform"))?)
    }

    /// Converts pixels of one byte a component, 0 to 255 standing for 0 to 1,
    /// to opaque RGBA. Gives what [`Self::to_srgb`] gives for each, where a
    /// profile of tables can round one level the other way.
    fn convert_bytes(
        &self,
        conversion: Conversion,
        source: &[u8],
        out: &mut [[u8; 4]],
    ) -> Result<()> {
        /// Pixels converted at a time, between the source and the page.
        const BLOCK: usize = 1024;
        debug_assert_eq!(source.len(), out.len() * self.components);
        self.with_transform(conversion, |transform| {
            let before = transform.cache_bytes();
            let mut rgb = [[0u8; 3]; BLOCK];
            for (source, out) in source
                .chunks(BLOCK * self.components)
                .zip(out.chunks_mut(BLOCK))
            {
                let rgb = &mut rgb[..out.len()];
                transform
                    .convert_u8(source, rgb.as_flattened_mut())
                    .map_err(color_error)?;
                for (pixel, &[r, g, b]) in out.iter_mut().zip(rgb.iter()) {
                    *pixel = [r, g, b, 255];
                }
            }
            // The first block may have built a table; the page keeps it only
            // within its allowance.
            let added = transform.cache_bytes().saturating_sub(before);
            match self.table_bytes.get().checked_sub(added) {
                Some(left) => self.table_bytes.set(left),
                None => transform.disable_cache(),
            }
            Ok(())
        })
    }

    #[cfg(test)]
    fn cache_bytes(&self) -> usize {
        self.transforms
            .borrow()
            .iter()
            .flatten()
            .map(IccTransform::cache_bytes)
            .sum()
    }
}

pub(super) struct SeparationSpace {
    sep: Separation,
    alt_icc: Option<Rc<IccSpace>>,
    alt_cmyk: bool,
    eval_cost: u64,
}

impl SeparationSpace {
    fn convert(&self, tint: f32, intent: Intent) -> Result<Color> {
        if !tint.is_finite() {
            return Err(invalid("Separation tint"));
        }
        if self.sep.is_none() {
            return Ok(Color::TRANSPARENT);
        }
        let mut alt = [0.0f32; 4];
        let n = self
            .sep
            .eval_alternate(tint, &mut alt)
            .map_err(color_error)?;
        convert_alternate(
            self.sep.alternate(),
            self.alt_icc.as_deref(),
            self.alt_cmyk,
            &alt[..n],
            intent,
        )
    }
}

pub(super) struct DeviceNSpace {
    devicen: DeviceN,
    alt_icc: Option<Rc<IccSpace>>,
    alt_cmyk: bool,
    eval_cost: u64,
}

impl DeviceNSpace {
    fn components(&self) -> usize {
        self.devicen.components()
    }

    fn convert(&self, tints: &[f32], intent: Intent) -> Result<Color> {
        if tints.len() != self.components() || tints.iter().any(|v| !v.is_finite()) {
            return Err(invalid("DeviceN tints"));
        }
        if self.devicen.all_none() {
            return Ok(Color::TRANSPARENT);
        }
        let mut alt = [0.0f32; 4];
        let n = self
            .devicen
            .eval_alternate(tints, &mut alt)
            .map_err(color_error)?;
        convert_alternate(
            self.devicen.alternate(),
            self.alt_icc.as_deref(),
            self.alt_cmyk,
            &alt[..n],
            intent,
        )
    }
}

fn convert_alternate(
    alt: &AlternateSpace,
    alt_icc: Option<&IccSpace>,
    alt_cmyk: bool,
    values: &[f32],
    intent: Intent,
) -> Result<Color> {
    if alt_cmyk {
        if values.len() != 4 {
            return Err(invalid("CMYK alternate components"));
        }
        return Ok(Color::from_cmyk(values[0], values[1], values[2], values[3]));
    }
    if let Some(icc) = alt_icc {
        let ri = intent.resolve_icc()?;
        let [r, g, b] = icc.to_srgb(ri, values)?;
        return Ok(Color::from_rgba8(r, g, b, 255));
    }
    let [r, g, b] = alt.to_srgb(values).map_err(color_error)?;
    Ok(Color::from_rgba8(r, g, b, 255))
}

#[derive(Clone, Copy)]
pub(super) struct Decode {
    ranges: [[f64; 2]; MAX_COMPONENTS],
    max: u8,
    divisor: f64,
}

// Recover a common decimal scale only when both endpoints round-trip.
// With eight bits of sample weights, 45-bit integers keep the weighted
// sum exact in binary64. Other ranges retain their original precision.
fn indexed_scale(range: &mut [f64; 2]) -> f64 {
    let mut scale = 1.;
    for _ in 0..=15 {
        let scaled = range.map(|v| (v * scale).round());
        if scaled.iter().any(|v| v.abs() >= (1_u64 << 45) as f64) {
            break;
        }
        if scaled
            .iter()
            .zip(range.iter())
            .all(|(n, v)| (n / scale).to_bits() == v.to_bits())
        {
            *range = scaled;
            return scale;
        }
        scale *= 10.;
    }
    1.
}

fn color_error(e: pdfc_color::Error) -> Error {
    match e {
        pdfc_color::Error::Malformed => invalid("color parameters"),
        pdfc_color::Error::Unsupported => Error::Unsupported("color parameters"),
        pdfc_color::Error::Limit => Error::Limit("color space"),
    }
}

fn charge(budget: &mut u64, bytes: u64) -> Result<()> {
    *budget = budget
        .checked_sub(bytes)
        .ok_or(Error::Limit("color space work"))?;
    Ok(())
}

fn data_stages(stream: &Stream<'_>) -> Result<usize> {
    check_stream(stream)?;
    let filters = stream.filters();
    // Reject pass-through and image filters before core copies their input.
    if filters.iter().any(|&filter| {
        matches!(
            filter,
            b"Crypt"
                | b"DCT"
                | b"DCTDecode"
                | b"JPXDecode"
                | b"JBIG2Decode"
                | b"CCF"
                | b"CCITTFaxDecode"
        )
    }) {
        return Err(Error::Unsupported("color space stream filter"));
    }
    Ok(filters.len().max(1))
}

fn palette(high: i64, lookup: &Object<'_>, budget: &mut u64) -> Result<Space> {
    let high = usize::try_from(high).map_err(|_| invalid("negative palette index"))?;
    if high > 255 {
        return Err(Error::Limit("palette entries"));
    }
    charge(budget, 3 * (high as u64 + 1))?;
    let data;
    let bytes = if let Object::Stream(stream) = lookup {
        let stages = data_stages(stream)?;
        // Leave room for intermediate encodings. The final lookup is exact.
        let cap = if stages == 1 { 768 } else { 64 << 10 };
        charge(budget, stream.content.len() as u64 + (stages * cap) as u64)?;
        data = pdfc_content::data(stream, cap)?;
        &data[..]
    } else {
        lookup.as_str()?
    };
    let indexed = Indexed::new(high, bytes).map_err(color_error)?;
    Ok(Space::Indexed(Rc::new(indexed)))
}

const PAGE_PROFILE_BYTES: usize = 16 << 20;
// Independent of decoded bytes, 256 tables of 6 KiB retain at most 1.5 MiB.
const PAGE_CACHED_TRANSFORMS: usize = 256;
/// Tables of up to 2 MiB that convert whole images through a profile.
const PAGE_TABLE_BYTES: usize = 32 << 20;

/// Images smaller than this don't pay for a table.
const TABLE_PIXELS_MIN: usize = 4096;

pub(super) struct Profiles {
    parsed: HashMap<ObjectId, Rc<IccSpace>>,
    bytes: usize,
    /// What stands for the gray, RGB and CMYK device spaces, from the
    /// output intents.
    device: [Option<Rc<IccSpace>>; 3],
    table_bytes: Rc<Cell<usize>>,
}

impl Default for Profiles {
    fn default() -> Self {
        Self {
            parsed: HashMap::new(),
            bytes: 0,
            device: [const { None }; 3],
            table_bytes: Rc::new(Cell::new(PAGE_TABLE_BYTES)),
        }
    }
}

impl Profiles {
    /// Takes the profiles of the page's output intents, or without any of
    /// the document's, for the device spaces they describe. The first
    /// profile for a space counts.
    pub(super) fn use_output_intents(
        &mut self,
        doc: &Document<'_>,
        page: &Dictionary<'_>,
        budget: &mut u64,
    ) -> Result<()> {
        const INTENTS_MAX: usize = 64;
        let holder = if page.has(b"OutputIntents") {
            page
        } else {
            doc.catalog()?
        };
        if !holder.has(b"OutputIntents") {
            return Ok(());
        }
        let ctx = Context::new(doc, None, Transform::IDENTITY);
        let intents = holder.get_deref(b"OutputIntents", doc)?.as_array()?;
        for intent in intents.iter().take(INTENTS_MAX) {
            let intent = doc.dereference(intent).as_dict()?;
            let Ok(profile) = intent
                .get(b"DestOutputProfile")
                .and_then(Object::as_reference)
            else {
                continue;
            };
            let count = doc.get_object(profile)?.as_stream()?;
            let slot = match count.dict.get_deref(b"N", doc)?.as_i64()? {
                1 => 0,
                3 => 1,
                4 => 2,
                // A profile for more inks says nothing of a device space.
                _ => continue,
            };
            if self.device[slot].is_none()
                && let Space::Icc(space) = self.resolve(ctx, profile, budget)?
            {
                self.device[slot] = Some(space);
            }
        }
        Ok(())
    }

    /// `space`, or for a device space the profile that stands for it.
    pub(super) fn device(&self, space: Space) -> Space {
        let slot = match space {
            Space::Gray => 0,
            Space::Rgb => 1,
            Space::Cmyk => 2,
            _ => return space,
        };
        match &self.device[slot] {
            Some(profile) => Space::Icc(Rc::clone(profile)),
            None => space,
        }
    }

    fn resolve(&mut self, ctx: Context<'_>, id: ObjectId, budget: &mut u64) -> Result<Space> {
        if let Some(space) = self.parsed.get(&id) {
            return Ok(Space::Icc(Rc::clone(space)));
        }
        let stream = ctx.doc.get_object(id)?.as_stream()?;
        let stages = data_stages(stream)?;
        let n = match stream.dict.get_deref(b"N", ctx.doc)?.as_i64()? {
            1 => 1usize,
            3 => 3usize,
            4 => 4usize,
            _ => return Err(Error::Unsupported("ICC component count")),
        };
        let mut ranges = [[0.0, 1.0]; 4];
        if stream.dict.has(b"Range") {
            let range = stream.dict.get_deref(b"Range", ctx.doc)?.as_array()?;
            if range.len() != 2 * n {
                return Err(invalid("ICC Range length"));
            }
            for (slot, pair) in ranges[..n].iter_mut().zip(range.as_chunks::<2>().0) {
                let lo = ctx.doc.dereference(&pair[0]).as_f64()?;
                let hi = ctx.doc.dereference(&pair[1]).as_f64()?;
                if !(lo as f32).is_finite() || !(hi as f32).is_finite() || lo > hi {
                    return Err(invalid("ICC Range"));
                }
                *slot = [lo, hi];
            }
        }
        // The page allowance covers final decoded profiles. Charge encoded
        // input and each possible intermediate separately before inflation.
        let limit = MAX_PROFILE_BYTES.min(PAGE_PROFILE_BYTES - self.bytes);
        if limit == 0 {
            return Err(Error::Limit("page ICC bytes"));
        }
        let intermediate = (stages - 1) * limit;
        charge(budget, (stream.content.len() + intermediate) as u64)?;
        let bytes = pdfc_content::data(stream, limit)?;
        self.bytes += bytes.len();
        let transform = IccTransform::parse_with_limit(
            &bytes,
            RenderingIntent::RelativeColorimetric,
            MAX_PROFILE_BYTES,
        )
        .map_err(color_error)?;
        if transform.components() != n {
            return Err(invalid("ICC component mismatch"));
        }
        charge(budget, transform.memory_bytes() as u64)?;
        self.insert(id, n, ranges, bytes, transform)
    }

    fn insert(
        &mut self,
        id: ObjectId,
        components: usize,
        ranges: [[f64; 2]; 4],
        raw: Vec<u8>,
        mut transform: IccTransform,
    ) -> Result<Space> {
        debug_assert!(!self.parsed.contains_key(&id));
        let cache_enabled = self.parsed.len() < PAGE_CACHED_TRANSFORMS;
        if !cache_enabled {
            transform.disable_cache();
        }
        let space = Rc::new(IccSpace::new(
            components,
            ranges,
            raw,
            transform,
            cache_enabled,
            Rc::clone(&self.table_bytes),
        ));
        self.parsed
            .try_reserve(1)
            .map_err(|_| Error::Limit("ICC cache"))?;
        self.parsed.insert(id, Rc::clone(&space));
        Ok(Space::Icc(space))
    }
}

pub(super) fn expand_inline(obj: &mut Object<'_>) {
    fn expand(name: &mut Object<'_>) {
        let full = match name.as_name() {
            Ok(b"G") => "DeviceGray",
            Ok(b"RGB") => "DeviceRGB",
            Ok(b"CMYK") => "DeviceCMYK",
            _ => return,
        };
        *name = Object::name(full);
    }
    if let Object::Array(items) = obj {
        match items.as_mut_slice() {
            [kind, base, _, _] if matches!(kind.as_name(), Ok(b"I" | b"Indexed")) => {
                *kind = Object::name("Indexed");
                expand(base);
            }
            [kind] => expand(kind),
            _ => {}
        }
    } else {
        expand(obj);
    }
}

fn to_alternate(space: Space) -> Result<(AlternateSpace, Option<Rc<IccSpace>>, bool)> {
    match space {
        Space::Gray => Ok((AlternateSpace::DeviceGray, None, false)),
        Space::Rgb => Ok((AlternateSpace::DeviceRgb, None, false)),
        Space::Cmyk => Ok((AlternateSpace::DeviceCmyk, None, true)),
        Space::CalGray(c) => Ok((AlternateSpace::CalGray(c), None, false)),
        Space::Lab(l) => Ok((AlternateSpace::Lab(l), None, false)),
        Space::Icc(icc) => {
            // Avoid cloning CLUT buffers inside AlternateSpace; SeparationSpace/DeviceNSpace
            // dispatch directly to `alt_icc` with the effective rendering intent.
            let placeholder = match icc.components() {
                1 => AlternateSpace::DeviceGray,
                3 => AlternateSpace::DeviceRgb,
                4 => AlternateSpace::DeviceCmyk,
                _ => return Err(invalid("ICC alternate components")),
            };
            Ok((placeholder, Some(icc), false))
        }
        Space::Indexed(_) | Space::Separation(_) | Space::DeviceN(_) | Space::Pattern(_) => {
            Err(invalid("recursive or unsupported alternate color space"))
        }
    }
}

impl Space {
    pub(super) fn uses_icc(&self) -> bool {
        match self {
            Self::Icc(_) => true,
            Self::Separation(s) => s.alt_icc.is_some(),
            Self::DeviceN(d) => d.alt_icc.is_some(),
            Self::Pattern(Some(base)) => base.uses_icc(),
            _ => false,
        }
    }

    pub(super) fn named(
        ctx: Context<'_>,
        name: &[u8],
        budget: &mut u64,
        profiles: &mut Profiles,
    ) -> Result<Self> {
        Self::named_depth(ctx, name, budget, profiles, 0)
    }

    fn named_depth(
        ctx: Context<'_>,
        name: &[u8],
        budget: &mut u64,
        profiles: &mut Profiles,
        depth: u8,
    ) -> Result<Self> {
        match name {
            b"DeviceGray" => Ok(profiles.device(Self::Gray)),
            b"DeviceRGB" => Ok(profiles.device(Self::Rgb)),
            b"DeviceCMYK" => Ok(profiles.device(Self::Cmyk)),
            b"Pattern" => Ok(Self::Pattern(None)),
            _ => {
                let resource = ctx
                    .resource(b"ColorSpace", name)
                    .ok_or(invalid("color space resource"))?;
                Self::definition(ctx, resource, budget, profiles, depth)
            }
        }
    }

    pub(super) fn resolve(
        ctx: Context<'_>,
        obj: &Object<'_>,
        budget: &mut u64,
        profiles: &mut Profiles,
    ) -> Result<Self> {
        Self::resolve_depth(ctx, obj, budget, profiles, 0)
    }

    fn resolve_depth(
        ctx: Context<'_>,
        obj: &Object<'_>,
        budget: &mut u64,
        profiles: &mut Profiles,
        depth: u8,
    ) -> Result<Self> {
        if depth > MAX_COLOR_DEPTH {
            return Err(Error::Limit("color space nesting"));
        }
        let obj = ctx.doc.dereference(obj);
        if let Ok(name) = obj.as_name() {
            Self::named_depth(ctx, name, budget, profiles, depth)
        } else {
            Self::definition(ctx, obj, budget, profiles, depth)
        }
    }

    fn definition(
        ctx: Context<'_>,
        obj: &Object<'_>,
        budget: &mut u64,
        profiles: &mut Profiles,
        depth: u8,
    ) -> Result<Self> {
        if depth > MAX_COLOR_DEPTH {
            return Err(Error::Limit("color space nesting"));
        }
        let doc = ctx.doc;
        let (kind, args) = if let Object::Array(items) = obj {
            let (first, rest) = items.split_first().ok_or(invalid("empty color space"))?;
            (doc.dereference(first).as_name()?, rest)
        } else {
            (obj.as_name()?, &[][..])
        };
        match (kind, args) {
            (b"DeviceGray", []) => Ok(profiles.device(Self::Gray)),
            (b"DeviceRGB", []) => Ok(profiles.device(Self::Rgb)),
            (b"DeviceCMYK", []) => Ok(profiles.device(Self::Cmyk)),
            (b"Pattern", []) => Ok(Self::Pattern(None)),
            (b"Pattern", [underlying]) => {
                let base = Self::resolve_depth(ctx, underlying, budget, profiles, depth + 1)?;
                if matches!(base, Self::Pattern(_)) {
                    return Err(invalid("nested pattern color space"));
                }
                Ok(Self::Pattern(Some(Box::new(base))))
            }
            (b"Indexed", [base, high, lookup]) => {
                let base = doc.dereference(base);
                let base = match base {
                    Object::Array(items) if items.len() == 1 => doc.dereference(&items[0]),
                    _ => base,
                };
                if !matches!(base.as_name(), Ok(b"DeviceRGB")) {
                    return Err(Error::Unsupported("Indexed base"));
                }
                palette(
                    doc.dereference(high).as_i64()?,
                    doc.dereference(lookup),
                    budget,
                )
            }
            (b"ICCBased", [profile]) => profiles.resolve(ctx, profile.as_reference()?, budget),
            (b"CalGray", [params]) => {
                let d = doc.dereference(params).as_dict()?;
                if d.len() > 256 {
                    return Err(Error::Limit("CalGray parameters"));
                }
                let point = |key: &[u8]| numbers::<3>(d.get_deref(key, doc)?.as_array()?);
                let white = point(b"WhitePoint")?;
                let black = if d.has(b"BlackPoint") {
                    point(b"BlackPoint")?
                } else {
                    [0.; 3]
                };
                let gamma = if d.has(b"Gamma") {
                    d.get_deref(b"Gamma", doc)?.as_f64()? as f32
                } else {
                    1.
                };
                CalGray::new(white, black, gamma)
                    .map(Self::CalGray)
                    .map_err(color_error)
            }
            (b"Lab", [params]) => {
                let d = doc.dereference(params).as_dict()?;
                if d.len() > 256 {
                    return Err(Error::Limit("Lab parameters"));
                }
                let point = |key: &[u8]| numbers::<3>(d.get_deref(key, doc)?.as_array()?);
                let white = point(b"WhitePoint")?;
                let black = if d.has(b"BlackPoint") {
                    point(b"BlackPoint")?
                } else {
                    [0.; 3]
                };
                let range = if d.has(b"Range") {
                    numbers::<4>(d.get_deref(b"Range", doc)?.as_array()?)?
                } else {
                    [-100., 100., -100., 100.]
                };
                Lab::new(white, black, range)
                    .map(Self::Lab)
                    .map_err(color_error)
            }
            (b"Separation", [name_obj, alt_obj, tint_obj]) => {
                let name = doc.dereference(name_obj).as_name()?;
                let alt_resolved = Self::resolve_depth(ctx, alt_obj, budget, profiles, depth + 1)?;
                let (alt_space, alt_icc, alt_cmyk) = to_alternate(alt_resolved)?;
                let (tint, eval_cost) =
                    function::parse_single(doc, tint_obj, 1, alt_space.components(), budget)?;
                let sep = Separation::new(name, alt_space, tint).map_err(color_error)?;
                Ok(Self::Separation(Rc::new(SeparationSpace {
                    sep,
                    alt_icc,
                    alt_cmyk,
                    eval_cost,
                })))
            }
            (b"DeviceN", [names_obj, alt_obj, tint_obj] | [names_obj, alt_obj, tint_obj, _]) => {
                if let Some(attrs) = args.get(3) {
                    let dict = doc.dereference(attrs).as_dict()?;
                    if dict.len() > 64 {
                        return Err(Error::Limit("DeviceN attributes"));
                    }
                }
                let names_arr = doc.dereference(names_obj).as_array()?;
                if names_arr.is_empty() || names_arr.len() > MAX_DEVICEN_COMPONENTS {
                    return Err(invalid("DeviceN colorants"));
                }
                let mut names = Vec::with_capacity(names_arr.len());
                for item in names_arr {
                    names.push(doc.dereference(item).as_name()?);
                }
                let alt_resolved = Self::resolve_depth(ctx, alt_obj, budget, profiles, depth + 1)?;
                let (alt_space, alt_icc, alt_cmyk) = to_alternate(alt_resolved)?;
                let (tint, eval_cost) = function::parse_single(
                    doc,
                    tint_obj,
                    names.len(),
                    alt_space.components(),
                    budget,
                )?;
                let devicen = DeviceN::new(&names, alt_space, tint).map_err(color_error)?;
                Ok(Self::DeviceN(Rc::new(DeviceNSpace {
                    devicen,
                    alt_icc,
                    alt_cmyk,
                    eval_cost,
                })))
            }
            (
                b"Indexed" | b"CalGray" | b"Lab" | b"ICCBased" | b"Separation" | b"DeviceN"
                | b"Pattern",
                _,
            ) => Err(invalid("color space arguments")),
            _ => Err(Error::Unsupported("color space")),
        }
    }

    pub(super) fn eval_cost(&self) -> u64 {
        match self {
            Self::Separation(s) => s.eval_cost,
            Self::DeviceN(d) => d.eval_cost,
            _ => 0,
        }
    }

    pub(super) fn components(&self) -> usize {
        match self {
            Self::Rgb | Self::Lab(_) => 3,
            Self::Cmyk => 4,
            Self::Icc(p) => p.components(),
            Self::DeviceN(d) => d.components(),
            Self::Pattern(Some(base)) => base.components(),
            Self::Pattern(None) => 0,
            Self::Gray | Self::Indexed(_) | Self::CalGray(_) | Self::Separation(_) => 1,
        }
    }

    pub(super) fn initial_components(&self) -> ([f32; MAX_COMPONENTS], usize) {
        let mut vals = [0.0f32; MAX_COMPONENTS];
        let count = self.components();
        match self {
            Self::Cmyk => vals[3] = 1.0,
            Self::Separation(_) | Self::DeviceN(_) => {
                vals[..count].fill(1.0);
            }
            Self::Icc(icc) => {
                for (slot, &[lo, hi]) in vals[..count].iter_mut().zip(&icc.ranges[..count]) {
                    *slot = 0.0f32.clamp(lo as f32, hi as f32);
                }
            }
            _ => {}
        }
        (vals, count)
    }

    pub(super) fn initial(&self, intent: Intent) -> Result<Color> {
        if matches!(self, Self::Pattern(_)) {
            return Ok(Color::TRANSPARENT);
        }
        let (vals, count) = self.initial_components();
        self.convert_slice(&vals[..count], intent)
    }

    pub(super) fn parse_operands(
        &self,
        operands: &[Object<'_>],
    ) -> Result<([f32; MAX_COMPONENTS], usize)> {
        let count = self.components();
        if count == 0 || operands.len() != count || count > MAX_COMPONENTS {
            return Err(invalid("color component count"));
        }
        let mut vals = [0.0f32; MAX_COMPONENTS];
        for (slot, obj) in vals[..count].iter_mut().zip(operands) {
            let v = obj.as_f64()? as f32;
            if !v.is_finite() {
                return Err(invalid("finite operand"));
            }
            *slot = v;
        }
        Ok((vals, count))
    }

    pub(super) fn paint(&self, operands: &[Object<'_>], intent: Intent) -> Result<Color> {
        let (vals, count) = self.parse_operands(operands)?;
        self.convert_slice(&vals[..count], intent)
    }

    pub(super) fn convert_slice(&self, values: &[f32], intent: Intent) -> Result<Color> {
        if values.len() != self.components() || values.iter().any(|v| !v.is_finite()) {
            return Err(invalid("color component count"));
        }
        match self {
            Self::Gray => Ok(Color::from_gray(values[0])),
            Self::Rgb => Ok(Color::from_rgb(values[0], values[1], values[2])),
            Self::Cmyk => Ok(Color::from_cmyk(values[0], values[1], values[2], values[3])),
            Self::Indexed(p) => {
                let [r, g, b] = p.rgb(values[0]).map_err(color_error)?;
                Ok(Color::from_rgba8(r, g, b, 255))
            }
            Self::CalGray(p) => {
                let [r, g, b] = p.rgb(values[0]).map_err(color_error)?;
                Ok(Color::from_rgba8(r, g, b, 255))
            }
            Self::Lab(p) => {
                let [r, g, b] = p
                    .to_srgb([values[0], values[1], values[2]])
                    .map_err(color_error)?;
                Ok(Color::from_rgba8(r, g, b, 255))
            }
            Self::Icc(p) => {
                let ri = intent.resolve_icc()?;
                let [r, g, b] = p.to_srgb(ri, values)?;
                Ok(Color::from_rgba8(r, g, b, 255))
            }
            Self::Separation(p) => p.convert(values[0], intent),
            Self::DeviceN(p) => p.convert(values, intent),
            Self::Pattern(_) => Err(invalid("pattern color conversion")),
        }
    }

    pub(super) fn decode(&self, bits: usize, decode: Option<&Object<'_>>) -> Result<Decode> {
        if !matches!(bits, 1 | 2 | 4 | 8) {
            return Err(invalid("image depth"));
        }
        let max = ((1u16 << bits) - 1) as u8;
        let components = self.components();
        let mut ranges = [[0.0, 1.0]; MAX_COMPONENTS];
        match self {
            Self::Indexed(_) => {
                ranges[0] = [0.0, f64::from(max)];
            }
            Self::Lab(lab) => {
                let [a0, a1, b0, b1] = lab.range();
                ranges[0] = [0.0, 100.0];
                ranges[1] = [f64::from(a0), f64::from(a1)];
                ranges[2] = [f64::from(b0), f64::from(b1)];
            }
            Self::Icc(icc) => {
                ranges[..components].copy_from_slice(&icc.ranges[..components]);
            }
            _ => {}
        }
        if let Some(obj) = decode {
            let values = obj.as_array()?;
            if values.len() != 2 * components {
                return Err(invalid("image decode"));
            }
            for (range, pair) in ranges[..components]
                .iter_mut()
                .zip(values.as_chunks::<2>().0)
            {
                *range = [pair[0].as_f64()?, pair[1].as_f64()?];
                if !range.iter().all(|x| (*x as f32).is_finite()) {
                    return Err(invalid("image decode range"));
                }
            }
        }
        let scale = if matches!(self, Self::Indexed(_)) {
            indexed_scale(&mut ranges[0])
        } else {
            1.
        };
        Ok(Decode {
            ranges,
            max,
            divisor: f64::from(max) * scale,
        })
    }

    /// Converts pixels of one byte a component to opaque RGBA at once where
    /// that stands for [`Self::sample`] on each. Answers whether it did.
    pub(super) fn convert_bytes(
        &self,
        source: &[u8],
        decode: &Decode,
        intent: Intent,
        out: &mut [[u8; 4]],
    ) -> Result<bool> {
        let components = self.components();
        debug_assert_eq!(source.len(), out.len() * components);
        let whole = |ranges: &[[f64; 2]]| ranges.iter().all(|range| matches!(range, [0., 1.]));
        if decode.max != u8::MAX || !whole(&decode.ranges[..components]) {
            return Ok(false);
        }
        match self {
            Self::Rgb => {
                for (pixel, &[r, g, b]) in out.iter_mut().zip(source.as_chunks::<3>().0) {
                    *pixel = [r, g, b, 255];
                }
                Ok(true)
            }
            Self::Icc(icc) if out.len() >= TABLE_PIXELS_MIN && whole(&icc.ranges[..components]) => {
                icc.convert_bytes(intent.resolve_icc()?, source, out)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    pub(super) fn sample(&self, raw: &[u8], decode: &Decode, intent: Intent) -> Result<Color> {
        let components = self.components();
        let channels = raw.get(..components).ok_or(invalid("short image sample"))?;
        let mut values = [0.0f32; MAX_COMPONENTS];
        for (i, &sample) in channels.iter().enumerate() {
            let [lo, hi] = decode.ranges[i];
            if sample > decode.max {
                return Err(invalid("image sample range"));
            }
            // Keep the weighted sum in binary64 through palette rounding.
            let value =
                (f64::from(decode.max - sample) * lo + f64::from(sample) * hi) / decode.divisor;
            values[i] = if matches!(self, Self::Indexed(_)) {
                value.round() as f32
            } else {
                value as f32
            };
        }
        self.convert_slice(&values[..components], intent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_bounds_warmed_tables_without_rejecting_profiles() -> Result<()> {
        let data = include_bytes!("../../pdfc-color/tests/data/v4.icc");
        let mut profiles = Profiles::default();
        let pixel = [1., 0., 1.];
        let expected = IccTransform::parse(data, RenderingIntent::RelativeColorimetric)
            .and_then(|transform| transform.to_srgb(&pixel))
            .map_err(color_error)?;
        for number in 1..=512 {
            let id = (number, 0);
            let transform = IccTransform::parse(data, RenderingIntent::RelativeColorimetric)
                .map_err(color_error)?;
            profiles.insert(id, 3, [[0., 1.]; 4], data.to_vec(), transform)?;
            let space = &profiles.parsed[&id];
            let relative = Intent::default().resolve_icc()?;
            for _ in 0..=256 {
                assert_eq!(space.to_srgb(relative, &pixel)?, expected);
            }
            assert_eq!(space.cache_bytes(), if number <= 256 { 6144 } else { 0 });
        }
        let bytes: usize = profiles.parsed.values().map(|t| t.cache_bytes()).sum();
        assert_eq!(bytes, 1536 * 1024);
        Ok(())
    }

    /// Pixels of all kinds, more than the images that stay without a table.
    fn pixels(components: usize) -> Vec<u8> {
        let mut state = 7u32;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        };
        let count = TABLE_PIXELS_MIN + 1027;
        let mut pixels: Vec<u8> = (0..count * components).map(|_| next()).collect();
        pixels[..components].fill(0);
        pixels[components..2 * components].fill(u8::MAX);
        pixels
    }

    #[test]
    fn whole_images_convert_as_their_pixels() -> Result<()> {
        let data: [(&[u8], usize, u8); 3] = [
            (include_bytes!("../../pdfc-color/tests/data/v2.icc"), 3, 0),
            (
                include_bytes!("../../pdfc-color/tests/data/rgb_lut16_lab.icc"),
                3,
                1,
            ),
            (
                include_bytes!("../../pdfc-color/tests/data/cmyk_lut8_lab.icc"),
                4,
                1,
            ),
        ];
        let mut profiles = Profiles::default();
        let mut spaces = vec![(Space::Rgb, 0)];
        for (number, (raw, components, tolerance)) in (1..).zip(data) {
            let transform = IccTransform::parse(raw, RenderingIntent::RelativeColorimetric)
                .map_err(color_error)?;
            let ranges = [[0., 1.]; 4];
            let space =
                profiles.insert((number, 0), components, ranges, raw.to_vec(), transform)?;
            spaces.push((space, tolerance));
        }
        let intent = Intent::default();
        for (space, tolerance) in spaces {
            let components = space.components();
            let source = pixels(components);
            let decode = space.decode(8, None)?;
            let mut out = vec![[0; 4]; source.len() / components];
            assert!(space.convert_bytes(&source, &decode, intent, &mut out)?);
            let mut off = 0;
            for (raw, got) in source.chunks_exact(components).zip(&out) {
                let expected = space.sample(raw, &decode, intent)?.to_rgba8();
                for (&got, expected) in got.iter().zip(expected) {
                    assert!(got.abs_diff(expected) <= tolerance);
                    off += usize::from(got != expected);
                }
            }
            assert!(off * 1000 < out.len(), "{off} levels differ");
        }
        Ok(())
    }

    #[test]
    fn whole_images_are_converted_at_once_only_where_bytes_mean_0_to_1() -> Result<()> {
        let raw = include_bytes!("../../pdfc-color/tests/data/v2.icc");
        let intent = Intent::default();
        let mut profiles = Profiles::default();
        let mut space = |number: u32, ranges| {
            let transform = IccTransform::parse(raw, RenderingIntent::RelativeColorimetric)
                .map_err(color_error)?;
            profiles.insert((number, 0), 3, ranges, raw.to_vec(), transform)
        };
        let converts = |space: &Space, bits, decode: Option<&Object<'_>>, count: usize| {
            let decode = space.decode(bits, decode)?;
            let source = vec![1; count * space.components()];
            space.convert_bytes(&source, &decode, intent, &mut vec![[0; 4]; count])
        };
        let full = space(1, [[0., 1.]; 4])?;
        let narrow = space(2, [[0., 0.5], [0., 1.], [0., 1.], [0., 1.]])?;
        let inverted = Object::Array([1, 0, 1, 0, 1, 0].map(Object::Integer).to_vec());
        assert!(converts(&full, 8, None, TABLE_PIXELS_MIN)?);
        assert!(!converts(&full, 8, None, TABLE_PIXELS_MIN - 1)?);
        assert!(!converts(&full, 4, None, TABLE_PIXELS_MIN)?);
        assert!(!converts(&full, 8, Some(&inverted), TABLE_PIXELS_MIN)?);
        assert!(!converts(&narrow, 8, None, TABLE_PIXELS_MIN)?);
        assert!(converts(&Space::Rgb, 8, None, 1)?);
        assert!(!converts(&Space::Rgb, 8, Some(&inverted), 1)?);
        assert!(!converts(&Space::Cmyk, 8, None, TABLE_PIXELS_MIN)?);
        Ok(())
    }

    #[test]
    fn a_page_keeps_tables_for_images_within_its_allowance() -> Result<()> {
        let raw = include_bytes!("../../pdfc-color/tests/data/cmyk_lut8_lab.icc");
        let mut profiles = Profiles::default();
        let source = pixels(4);
        let mut out = vec![[0; 4]; source.len() / 4];
        let mut first = None;
        let mut kept = 0;
        for left in [usize::MAX, 1, 0] {
            profiles.table_bytes.set(left);
            let id = (profiles.parsed.len() as u32 + 1, 0);
            let transform = IccTransform::parse(raw, RenderingIntent::RelativeColorimetric)
                .map_err(color_error)?;
            let space = profiles.insert(id, 4, [[0., 1.]; 4], raw.to_vec(), transform)?;
            let decode = space.decode(8, None)?;
            // The second time finds the table of the first, or none.
            for _ in 0..2 {
                assert!(space.convert_bytes(&source, &decode, Intent::default(), &mut out)?);
            }
            let bytes = profiles.parsed[&id].cache_bytes();
            assert_eq!(bytes > 0, left == usize::MAX);
            assert_eq!(profiles.table_bytes.get(), left - bytes);
            kept += bytes;
            let first = first.get_or_insert_with(|| out.clone());
            let alike = first
                .iter()
                .zip(&out)
                .all(|(a, b)| a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 1));
            assert!(alike);
        }
        assert!(kept > 0 && kept <= 2 << 20);
        Ok(())
    }
}
