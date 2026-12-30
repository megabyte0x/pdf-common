//! Rasterize PDF page content into premultiplied RGBA pixels.
mod fonts;
mod function;
mod hash;
mod image;
mod mesh;
mod oc;
mod path;
mod shading;
mod space;
mod style;
mod text;
mod type1;

pub use oc::OptionalContent;

use function::PdfFunction;
use path::Current;
use pdfc_content::{Context, Event, Page, WalkBudget, WalkOptions, invalid, numbers, walk_stream};
use pdfc_core::{Dictionary, Document, Error, Object, Result, Stream, content::Operation};
use pdfc_raster::{
    BlendMode, Canvas, Color, FillRule, FilterQuality, Group, ImagePattern, Mask, Paint, Path,
    PathBuilder, Pixmap, Point, Rect, Segment, Shader, SpreadMode, Transform,
};
use pdfc_text::{Glyph, Source};
use std::{collections::HashMap, mem, rc::Rc};
use style::{ActivePattern, PaintSource, Style};
use text::{FaceInfo, TextAction, TextFonts, TextState};

/// Explicit substitutions for unembedded fonts, keyed by `BaseFont`.
pub type Fonts<'a> = &'a [(&'a [u8], &'a [u8])];

/// What to do with text in unembedded fonts that no substitute covers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MissingFonts {
    /// Fail with [`Error::Unsupported`].
    #[default]
    Error,
    /// Skip those glyphs and count them in [`RenderReport::skipped_glyphs`].
    Skip,
}

/// Caller-supplied substitutes chosen by font class. Any slot may be empty.
/// Programs are TrueType/OpenType/CFF bytes, like [`Fonts`] values.
#[derive(Clone, Copy, Debug, Default)]
pub struct FallbackFonts<'a> {
    /// Sans-serif faces: regular, bold, italic, bold italic.
    pub sans: [Option<&'a [u8]>; 4],
    /// Serif faces: regular, bold, italic, bold italic.
    pub serif: [Option<&'a [u8]>; 4],
    /// Monospace faces: regular, bold, italic, bold italic.
    pub mono: [Option<&'a [u8]>; 4],
    /// Symbol face.
    pub symbol: Option<&'a [u8]>,
}

/// Counts from [`render_with_report`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderReport {
    /// Number of glyphs rendered using a substitute or fallback font.
    pub substituted_glyphs: u32,
    /// Number of glyphs skipped under [`MissingFonts::Skip`].
    pub skipped_glyphs: u32,
}

/// Policy for static page annotations and form widget appearances.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Annotations {
    /// Exclude annotations (matches [`render_page`] and [`render_with_fonts`]).
    #[default]
    Ignore,
    /// Render static normal (`/AP /N`) appearances without executing actions.
    NormalAppearance,
}

/// What to do with the output intents of the page or the document, which
/// say what printing condition it is prepared for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OutputIntents {
    /// Convert device colours without them.
    #[default]
    Ignore,
    /// Convert `DeviceGray`, `DeviceRGB` and `DeviceCMYK` with the embedded
    /// profile that has as many components, as PDF/A and PDF/X expect. The
    /// intents of a page (PDF 2.0) take the place of the document's.
    /// Palettes, and black that was never set, keep the plain conversion.
    Convert,
}

/// Configuration for [`render_with_options`] and [`render_with_report`].
#[derive(Clone, Copy, Debug)]
pub struct RenderOptions<'a> {
    /// Pixels per 1/72 inch, multiplied by [`pdfc_content::Page::user_unit`].
    pub scale: f32,
    /// Explicit substitutes for unembedded fonts, keyed by `BaseFont`.
    pub fonts: Fonts<'a>,
    /// Class-based fallback substitutes for unembedded fonts.
    pub fallback: FallbackFonts<'a>,
    /// Policy for unembedded fonts with no matching substitute or fallback.
    pub missing_fonts: MissingFonts,
    /// Initial canvas background color.
    pub background: Color,
    /// Static annotation normal appearance policy.
    pub annotations: Annotations,
    /// Optional-content visibility policy.
    pub optional_content: OptionalContent,
    /// Output intent policy.
    pub output_intents: OutputIntents,
}

impl Default for RenderOptions<'_> {
    fn default() -> Self {
        Self {
            scale: 1.0,
            fonts: &[],
            fallback: FallbackFonts::default(),
            missing_fonts: MissingFonts::Error,
            background: Color::WHITE,
            annotations: Annotations::Ignore,
            optional_content: OptionalContent::Reject,
            output_intents: OutputIntents::Ignore,
        }
    }
}

/// Renders a one-based page on white at the given pixels per 1/72 inch.
/// # Errors
/// Requires embedded fonts for visible text. See [`render_with_fonts`].
pub fn render_page(doc: &Document<'_>, number: u32, scale: f32) -> Result<Pixmap> {
    render_with_fonts(doc, number, scale, &[], Color::WHITE)
}

/// Renders page content with caller-provided substitute fonts and background.
/// # Errors
/// Rejects unsupported features, missing fonts, invalid geometry and budget exhaustion.
pub fn render_with_fonts(
    doc: &Document<'_>,
    number: u32,
    scale: f32,
    fonts: Fonts<'_>,
    background: Color,
) -> Result<Pixmap> {
    render_with_options(
        doc,
        number,
        RenderOptions {
            scale,
            fonts,
            background,
            ..RenderOptions::default()
        },
    )
}

/// Renders a one-based page with explicit scale, substitute fonts, background,
/// static annotation appearance policy, and optional-content policy.
///
/// Applies [`pdfc_content::Page::user_unit`] once in the page-to-device viewport.
///
/// # Errors
/// Rejects unsupported features, missing fonts, invalid geometry and budget exhaustion.
pub fn render_with_options(
    doc: &Document<'_>,
    number: u32,
    options: RenderOptions<'_>,
) -> Result<Pixmap> {
    render_with_report(doc, number, options).map(|(p, _)| p)
}

/// As [`render_with_options`], also returning what was substituted or skipped.
///
/// # Errors
/// Rejects unsupported features, missing fonts, invalid geometry and budget exhaustion.
pub fn render_with_report(
    doc: &Document<'_>,
    number: u32,
    options: RenderOptions<'_>,
) -> Result<(Pixmap, RenderReport)> {
    let page = Page::new(doc, number)?;
    let [l, b, r, t] = page.bounds;
    let effective_scale = options.scale * page.user_unit();
    let w = (r - l) * effective_scale;
    let h = (t - b) * effective_scale;
    if options.fonts.len() > 64
        || !options.scale.is_finite()
        || options.scale <= 0.
        || !effective_scale.is_finite()
        || effective_scale <= 0.
        || !(0. ..=16384.).contains(&w)
        || !(0. ..=16384.).contains(&h)
        || w * h <= 0.
    {
        return Err(Error::Limit("viewport"));
    }
    let (w, h) = (w.ceil() as u32, h.ceil() as u32);
    if u64::from(w) * u64::from(h) > 16_777_216 {
        return Err(Error::Limit("page pixels"));
    }
    let (width, height, device) = match page.rotation {
        0 => (
            w,
            h,
            Transform::new(
                effective_scale,
                0.,
                0.,
                -effective_scale,
                -l * effective_scale,
                t * effective_scale,
            ),
        ),
        90 => (
            h,
            w,
            Transform::new(
                0.,
                effective_scale,
                effective_scale,
                0.,
                -b * effective_scale,
                -l * effective_scale,
            ),
        ),
        180 => (
            w,
            h,
            Transform::new(
                -effective_scale,
                0.,
                0.,
                effective_scale,
                r * effective_scale,
                -b * effective_scale,
            ),
        ),
        270 => (
            h,
            w,
            Transform::new(
                0.,
                -effective_scale,
                -effective_scale,
                0.,
                t * effective_scale,
                r * effective_scale,
            ),
        ),
        _ => return Err(invalid("page rotation")),
    };
    if !device.is_finite() {
        return Err(invalid("viewport transform"));
    }
    let walk = WalkBudget::default();
    let oc = oc::OcState::new(doc, options.optional_content)?;
    let mut shared = Shared {
        doc,
        walk: &walk,
        oc: &oc,
        fonts: fonts::Cache::new(options.fonts, options.fallback, options.missing_fonts),
        text_fonts: TextFonts::new(),
        profiles: space::Profiles::default(),
        image_bytes: 128 << 20,
        work: 1_000_000_000,
        segments: 1_500_000,
        clip_pixels: 128 << 20,
        offscreen_pixels: 32_000_000,
        tile_cache: HashMap::new(),
        shading_cache: HashMap::new(),
        sub_depth: 0,
        report: RenderReport::default(),
    };
    if options.output_intents == OutputIntents::Convert {
        let budget = &mut shared.image_bytes;
        shared
            .profiles
            .use_output_intents(doc, page.dict(), budget)?;
    }
    let mut canvas = Canvas::new(width, height).map_err(|_| Error::Limit("page allocation"))?;
    canvas.clear(options.background);
    let mut surface = Surface::new(canvas, device, Transform::IDENTITY);
    let mut text_state = TextState::new();
    let walk_options = WalkOptions {
        allow_type3_metrics: false,
        allow_optional_content: oc.allows_oc(),
    };
    let mut xobject_visible = |obj: &Object<'_>| oc.is_visible(doc, obj);
    page.walk_with(
        &walk,
        walk_options,
        &mut xobject_visible,
        &mut |ctx, event| surface.handle_event(&mut shared, &mut text_state, ctx, event, 0),
    )?;
    shared.drain_oc_work()?;
    text_state.finish()?;
    debug_assert_eq!(surface.canvas.save_depth(), 0);
    if options.annotations == Annotations::NormalAppearance {
        surface.render_annotations(&mut shared, &page)?;
    }
    debug_assert_eq!(surface.canvas.save_depth(), 0);
    Ok((surface.canvas.into_pixmap(), shared.report))
}

// At most four MiB of coverage per page, with a 4096-pixel cap per mask.
const GLYPH_MASKS_MAX: usize = 1024;
const TEXT_CLIP_SEGMENTS_MAX: u32 = 65_536;
const MAX_SUB_DEPTH: u8 = 8;
const MAX_TILE_SIDE: u32 = 2048;
const MAX_TILE_PIXELS: u64 = 4_194_304;
const MAX_TILE_CACHE: usize = 64;
const MAX_SHADING_CACHE: usize = 64;
const MAX_REPEAT_CELLS: u128 = 1_000_000;
const MAX_OVERLAP_CELLS: u128 = 4096;
const MAX_ANNOTATIONS: usize = 2048;
const MAX_MC_DEPTH: usize = 128;

#[derive(Eq, PartialEq, Hash)]
struct ShadingKey {
    dict: usize,
    resources: Option<usize>,
    intent: style::Intent,
    raster: Option<([u32; 6], [i32; 4])>,
}

fn transform_bits(t: Transform) -> [u32; 6] {
    let norm = |v: f32| if v == 0.0 { 0 } else { v.to_bits() };
    [
        norm(t.a),
        norm(t.b),
        norm(t.c),
        norm(t.d),
        norm(t.e),
        norm(t.f),
    ]
}

#[derive(Eq, PartialEq, Hash)]
struct TileKey {
    stream: usize,
    uncolored: Option<[u8; 4]>,
    width: u32,
    height: u32,
    overlap: bool,
    intent: style::Intent,
}

struct Shared<'a, 'b> {
    doc: &'a Document<'a>,
    walk: &'b WalkBudget,
    oc: &'b oc::OcState,
    fonts: fonts::Cache<'a>,
    text_fonts: TextFonts<'a>,
    profiles: space::Profiles,
    image_bytes: u64,
    work: u64,
    segments: u32,
    clip_pixels: u64,
    offscreen_pixels: u64,
    tile_cache: HashMap<TileKey, Rc<Pixmap>>,
    shading_cache: HashMap<ShadingKey, Rc<shading::Prepared>>,
    sub_depth: u8,
    report: RenderReport,
}

impl Shared<'_, '_> {
    fn charge(&mut self, area: u64) -> Result<()> {
        self.work = self
            .work
            .checked_sub(area.saturating_add(256))
            .ok_or(Error::Limit("raster work"))?;
        Ok(())
    }

    fn drain_oc_work(&mut self) -> Result<()> {
        let cost = self.oc.take_work();
        if cost > 0 {
            self.work = self
                .work
                .checked_sub(cost)
                .ok_or(Error::Limit("raster work"))?;
        }
        Ok(())
    }

    fn charge_offscreen(&mut self, pixels: u64) -> Result<()> {
        self.offscreen_pixels = self
            .offscreen_pixels
            .checked_sub(pixels)
            .ok_or(Error::Limit("offscreen pixels"))?;
        self.charge(pixels.saturating_mul(4))
    }
}

struct FormFrame {
    current: Current,
    group: bool,
    pattern_space: Transform,
    text_clip: PathBuilder,
    has_text_clip: bool,
    text_clip_segments: u32,
    mc_depth: usize,
    mc_base: usize,
    hidden_depth: u32,
}

struct Surface<'a> {
    canvas: Canvas,
    device: Transform,
    style: Style<'a>,
    current: Current,
    saved: Vec<Style<'a>>,
    forms: Vec<FormFrame>,
    pattern_space: Transform,
    text_clip: PathBuilder,
    has_text_clip: bool,
    text_clip_segments: u32,
    mc_stack: Vec<bool>,
    mc_base: usize,
    hidden_depth: u32,
    coverage: hash::KeyedMap<GlyphKey, CachedFill>,
}

struct CachedFill {
    mask: pdfc_raster::Coverage,
    baseline: i32,
    work: u64,
    segments: u32,
}

#[derive(Eq, PartialEq, Hash)]
struct GlyphKey {
    outline: usize,
    scale_x: u32,
    scale_y: u32,
    x: u32,
    page_exp: u32,
    device_exp: u32,
}

impl GlyphKey {
    // Integer shifts preserve binary32 rounding only within a common
    // exponent range. Keep both the page and device coordinates away
    // from its boundaries, including the quadratic second differences.
    fn new(outline: &fonts::Outline, m: Transform, device: Transform) -> Option<Self> {
        if !m.is_scale_translate()
            || !device.is_scale_translate()
            || device.d.to_bits() != (-1f32).to_bits()
            || m.f.fract() != 0.
            || !(1. ..=16384.).contains(&m.f)
            || m.d <= 0.
        {
            return None;
        }
        let bounds = outline.bounds?;
        let low = bounds.y0 * m.d + m.f;
        let high = bounds.y1 * m.d + m.f;
        let exponent = |lo: f32, hi: f32| {
            let e = lo.to_bits() >> 23;
            (lo >= 1. && hi <= 32768. && e == hi.to_bits() >> 23).then_some(e)
        };
        // For integral scales on a 1/4096 em grid, page coordinates
        // below 4096 are exact across exponent boundaries. The device
        // interpolation still needs a common rounding interval.
        let aligned = outline.grid_aligned
            && m.d.fract() == 0.
            && low >= 1.
            && high < 4096.
            && device.f.fract() == 0.
            && device.f <= 4096.
            && device.f - low + (high - low) < 4096.;
        let page_exp = if aligned {
            0
        } else {
            exponent(low - 1., high + 1.)?
        };
        let pad = if aligned { 1. } else { high - low + 2. };
        let device_exp = exponent(device.f - high - pad, device.f - low + pad)?;
        Some(Self {
            outline: outline.id,
            scale_x: m.a.to_bits(),
            scale_y: m.d.to_bits(),
            x: m.e.to_bits(),
            page_exp,
            device_exp,
        })
    }
}

impl<'a> Surface<'a> {
    fn new(canvas: Canvas, device: Transform, pattern_space: Transform) -> Self {
        Self {
            canvas,
            device,
            style: Style::default(),
            current: Current::default(),
            saved: Vec::with_capacity(32),
            forms: Vec::with_capacity(20),
            pattern_space,
            text_clip: PathBuilder::new(),
            has_text_clip: false,
            text_clip_segments: 0,
            mc_stack: Vec::with_capacity(8),
            mc_base: 0,
            hidden_depth: 0,
            coverage: hash::keyed_map(0),
        }
    }

    fn area(&self) -> u64 {
        u64::from(self.canvas.width()) * u64::from(self.canvas.height())
    }

    fn charge_clip(&self, shared: &mut Shared<'a, '_>) -> Result<()> {
        shared.clip_pixels = shared
            .clip_pixels
            .checked_sub(self.area())
            .ok_or(Error::Limit("clip pixels"))?;
        shared.charge(self.area())
    }

    fn charge_geometry(
        &self,
        shared: &mut Shared<'a, '_>,
        segments: u32,
        bounds: Rect,
        stroke: bool,
    ) -> Result<()> {
        shared.segments = shared
            .segments
            .checked_sub(segments)
            .ok_or(Error::Limit("path segments"))?;
        if !bounds.is_finite() || bounds.width() > 1e7 || bounds.height() > 1e7 {
            return Err(Error::Limit("path extent"));
        }
        let pixels = (bounds.width().ceil() + 2.) * (bounds.height().ceil() + 2.);
        shared.charge(if stroke {
            self.area()
        } else {
            self.area().min(pixels as u64)
        })?;
        Ok(())
    }

    fn charge_path(
        &self,
        shared: &mut Shared<'a, '_>,
        path: &Path,
        ctm: Transform,
        stroke: bool,
    ) -> Result<()> {
        if !path.is_finite() || !ctm.is_finite() {
            return Err(invalid("path overflow"));
        }
        let bounds = path
            .bounds()
            .unwrap_or(Rect::from_xywh(0., 0., 0., 0.))
            .transform(self.device);
        let segments = u32::try_from(path.len()).map_err(|_| Error::Limit("path segments"))?;
        self.charge_geometry(shared, segments, bounds, stroke)
    }

    fn handle_event(
        &mut self,
        shared: &mut Shared<'a, '_>,
        text_state: &mut TextState,
        ctx: Context<'a>,
        event: Event<'a, '_>,
        depth: u8,
    ) -> Result<()> {
        shared.drain_oc_work()?;
        match event {
            Event::Save | Event::Begin(_) => {
                let is_form = matches!(event, Event::Begin(_));
                text_state.save(is_form)?;
                self.saved.push(self.style.clone());
                self.canvas.save();
                if let Event::Begin(d) = event {
                    self.begin_form(shared, ctx, d, false)?;
                }
            }
            Event::Restore | Event::End => {
                let is_form = matches!(event, Event::End);
                text_state.restore(is_form)?;
                if is_form {
                    let frame = self.forms.pop().ok_or(invalid("form stack"))?;
                    if frame.group {
                        self.canvas.pop_group();
                    }
                    self.current = frame.current;
                    self.pattern_space = frame.pattern_space;
                    self.text_clip = frame.text_clip;
                    self.has_text_clip = frame.has_text_clip;
                    self.text_clip_segments = frame.text_clip_segments;
                    self.mc_stack.truncate(frame.mc_depth);
                    self.mc_base = frame.mc_base;
                    self.hidden_depth = frame.hidden_depth;
                }
                self.canvas.restore();
                self.style = self.saved.pop().ok_or(invalid("graphics stack"))?;
            }
            Event::Image(s) => {
                if self.hidden_depth == 0 {
                    self.image(shared, ctx, s)?;
                }
            }
            Event::Op(op) => {
                let mut pending_type3: Vec<(
                    &'a Stream<'a>,
                    Option<&'a Dictionary<'a>>,
                    Transform,
                )> = Vec::new();
                let mut pending_pattern_draws: Vec<(Path, Transform, Option<FillRule>, bool)> =
                    Vec::new();
                let mut text_fonts = mem::take(&mut shared.text_fonts);
                let result = text_state.handle(ctx, op, &mut text_fonts, |action| {
                    match action {
                        TextAction::BeginText => {
                            self.text_clip = PathBuilder::new();
                            self.has_text_clip = false;
                            self.text_clip_segments = 0;
                        }
                        TextAction::EndText => {
                            self.commit_text_clip(shared)?;
                        }
                        TextAction::OutlineGlyph(g, source, info) => {
                            if self.hidden_depth == 0 {
                                self.outline_glyph(
                                    shared,
                                    ctx,
                                    &g,
                                    &source,
                                    info,
                                    &mut pending_pattern_draws,
                                )?;
                            }
                        }
                        TextAction::Type3Glyph {
                            stream,
                            resources,
                            matrix,
                            mode,
                        } => {
                            if self.hidden_depth == 0 && !matches!(mode, 3 | 7) {
                                pending_type3.push((stream, resources, matrix));
                            }
                        }
                    }
                    Ok(())
                });
                shared.text_fonts = text_fonts;
                let handled = result?;
                for (path, ctm, fill, stroke) in pending_pattern_draws {
                    self.draw_charged(shared, ctx, &path, ctm, fill, stroke)?;
                }
                for (stream, resources, matrix) in pending_type3 {
                    self.render_type3_glyph(shared, stream, resources, matrix, depth)?;
                }
                if !handled {
                    self.op(shared, ctx, op, depth)?;
                }
            }
        }
        Ok(())
    }

    fn run_stream(
        &mut self,
        shared: &mut Shared<'a, '_>,
        ctx: Context<'a>,
        stream: &'a Stream<'a>,
        depth: u8,
        allow_type3_metrics: bool,
    ) -> Result<()> {
        let mut text_state = TextState::new();
        let walk_options = WalkOptions {
            allow_type3_metrics,
            allow_optional_content: shared.oc.allows_oc(),
        };
        let doc = shared.doc;
        let oc = shared.oc;
        let walk = shared.walk;
        let mut xobject_visible = |obj: &Object<'_>| oc.is_visible(doc, obj);
        walk_stream(
            ctx,
            stream,
            depth,
            walk,
            walk_options,
            &mut xobject_visible,
            &mut |c, ev| self.handle_event(shared, &mut text_state, c, ev, depth),
        )?;
        text_state.finish()
    }

    fn render_type3_glyph(
        &mut self,
        shared: &mut Shared<'a, '_>,
        stream: &'a Stream<'a>,
        resources: Option<&'a Dictionary<'a>>,
        glyph_ctm: Transform,
        depth: u8,
    ) -> Result<()> {
        if shared.sub_depth >= MAX_SUB_DEPTH {
            return Err(Error::Limit("nested glyph or pattern depth"));
        }
        shared.sub_depth += 1;
        let saved_style = self.style.clone();
        let saved_current = mem::take(&mut self.current);
        let saved_pattern_space = self.pattern_space;
        let saved_text_clip = mem::take(&mut self.text_clip);
        let saved_has_text_clip = mem::replace(&mut self.has_text_clip, false);
        let saved_text_clip_segments = mem::replace(&mut self.text_clip_segments, 0);
        let saved_mc_len = self.mc_stack.len();
        let saved_mc_base = mem::replace(&mut self.mc_base, saved_mc_len);
        let saved_hidden = self.hidden_depth;
        self.canvas.save();
        self.pattern_space = glyph_ctm;
        let result = self.run_stream(
            shared,
            Context::new(shared.doc, resources, glyph_ctm),
            stream,
            depth + 1,
            true,
        );
        self.canvas.restore();
        self.style = saved_style;
        self.current = saved_current;
        self.pattern_space = saved_pattern_space;
        self.text_clip = saved_text_clip;
        self.has_text_clip = saved_has_text_clip;
        self.text_clip_segments = saved_text_clip_segments;
        self.mc_stack.truncate(saved_mc_len);
        self.mc_base = saved_mc_base;
        self.hidden_depth = saved_hidden;
        shared.sub_depth -= 1;
        result
    }

    fn commit_text_clip(&mut self, shared: &mut Shared<'a, '_>) -> Result<()> {
        if !self.has_text_clip {
            return Ok(());
        }
        self.has_text_clip = false;
        self.text_clip_segments = 0;
        let clip_path = mem::take(&mut self.text_clip).finish();
        self.charge_clip(shared)?;
        self.charge_path(shared, &clip_path, Transform::IDENTITY, false)?;
        self.canvas
            .charge_path(&clip_path, self.device, &mut shared.work)
            .map_err(|_| Error::Limit("clip expansion"))?;
        self.canvas
            .clip_path(&clip_path, FillRule::NonZero, self.device, true);
        Ok(())
    }

    fn append_text_clip(&mut self, shared: &mut Shared<'a, '_>, path: &Path) -> Result<()> {
        let count = u32::try_from(path.len()).map_err(|_| Error::Limit("text clip segments"))?;
        self.text_clip_segments = self
            .text_clip_segments
            .checked_add(count)
            .filter(|&n| n <= TEXT_CLIP_SEGMENTS_MAX)
            .ok_or(Error::Limit("text clip segments"))?;
        shared.segments = shared
            .segments
            .checked_sub(count)
            .ok_or(Error::Limit("path segments"))?;
        for seg in path.segments() {
            match seg {
                Segment::MoveTo(p) => {
                    self.text_clip.move_to(p.x, p.y);
                }
                Segment::LineTo(p) => {
                    self.text_clip.line_to(p.x, p.y);
                }
                Segment::QuadTo(a, b) => {
                    self.text_clip.quad_to(a.x, a.y, b.x, b.y);
                }
                Segment::CubicTo(a, b, c) => {
                    self.text_clip.cubic_to(a.x, a.y, b.x, b.y, c.x, c.y);
                }
                Segment::Close => {
                    self.text_clip.close();
                }
            }
        }
        Ok(())
    }

    fn outline_glyph(
        &mut self,
        shared: &mut Shared<'a, '_>,
        ctx: Context<'a>,
        g: &Glyph<&str>,
        source: &Source<'_>,
        info: &FaceInfo,
        pending_pattern_draws: &mut Vec<(Path, Transform, Option<FillRule>, bool)>,
    ) -> Result<()> {
        if g.mode == 3 {
            return Ok(());
        }
        let Some(outline) = shared.fonts.path(g, source, info)? else {
            shared.report.skipped_glyphs = shared.report.skipped_glyphs.saturating_add(1);
            return Ok(());
        };
        let is_substitute = source.file.is_none();
        if is_substitute {
            shared.report.substituted_glyphs = shared.report.substituted_glyphs.saturating_add(1);
        }
        let sx = if is_substitute && g.width > 0.0 {
            outline
                .advance
                .filter(|&a| a > 0.0)
                .map_or(1.0, |a| (g.width / a).clamp(0.25, 4.0))
        } else {
            1.0
        };
        let glyph_matrix = if (sx - 1.0).abs() > f32::EPSILON {
            Transform::scale(sx, 1.0).then(g.matrix)
        } else {
            g.matrix
        };
        let solid_fill = self.style.is_solid_like(0);
        let key = if g.mode == 0
            && solid_fill
            && self.style.blend == BlendMode::Normal
            && self.style.soft_mask.is_none()
        {
            GlyphKey::new(outline, glyph_matrix, self.device)
        } else {
            None
        };
        let baseline = glyph_matrix.f as i32;
        if let Some(key) = &key
            && let Some(fill) = self.coverage.get(key)
            && shared.work >= fill.work
            && shared.segments >= fill.segments
            && let Some(paint) = self.style.solid_paint(0)?
            && self
                .canvas
                .paint_coverage(&fill.mask, fill.baseline - baseline, &paint)
        {
            shared.work -= fill.work;
            shared.segments -= fill.segments;
            return Ok(());
        }
        let path = outline.path.transform(glyph_matrix);
        if g.mode >= 4 {
            self.has_text_clip = true;
            self.append_text_clip(shared, &path)?;
        }
        if g.mode == 7 {
            return Ok(());
        }
        if let Some(key) = key
            && self.coverage.len() < GLYPH_MASKS_MAX
            && !self.coverage.contains_key(&key)
            && let Some(paint) = self.style.solid_paint(0)?
        {
            let work = shared.work;
            self.charge_path(shared, &path, g.ctm, false)?;
            self.canvas
                .charge_path(&path, self.device, &mut shared.work)
                .map_err(|_| Error::Limit("fill expansion"))?;
            if let Some(mask) = self.canvas.capture_coverage(&path, self.device)
                && self.canvas.paint_coverage(&mask, 0, &paint)
            {
                let segments =
                    u32::try_from(path.len()).map_err(|_| Error::Limit("path segments"))?;
                self.coverage.insert(
                    key,
                    CachedFill {
                        mask,
                        baseline,
                        work: work - shared.work,
                        segments,
                    },
                );
            } else {
                self.canvas
                    .fill_path(&path, FillRule::NonZero, self.device, &paint);
            }
            return Ok(());
        }
        let fill = matches!(g.mode, 0 | 2 | 4 | 6).then_some(FillRule::NonZero);
        let stroke = matches!(g.mode, 1 | 2 | 5 | 6);
        let uses_pattern = (fill.is_some()
            && matches!(self.style.source[0], PaintSource::Pattern(_)))
            || (stroke && matches!(self.style.source[1], PaintSource::Pattern(_)));
        if uses_pattern {
            // Defer pattern-painted outline glyphs until shared.text_fonts is restored so
            // nested tiling patterns or shading soft masks can render text with live budgets.
            self.charge_path(shared, &path, g.ctm, stroke)?;
            pending_pattern_draws.push((path, g.ctm, fill, stroke));
            Ok(())
        } else {
            self.draw(shared, ctx, &path, g.ctm, fill, stroke)
        }
    }

    fn draw(
        &mut self,
        shared: &mut Shared<'a, '_>,
        ctx: Context<'a>,
        path: &Path,
        ctm: Transform,
        fill: Option<FillRule>,
        stroke: bool,
    ) -> Result<()> {
        self.charge_path(shared, path, ctm, stroke)?;
        self.draw_charged(shared, ctx, path, ctm, fill, stroke)
    }

    fn draw_charged(
        &mut self,
        shared: &mut Shared<'a, '_>,
        ctx: Context<'a>,
        path: &Path,
        ctm: Transform,
        fill: Option<FillRule>,
        stroke: bool,
    ) -> Result<()> {
        if let Some(rule) = fill {
            self.canvas
                .charge_path(path, self.device, &mut shared.work)
                .map_err(|_| Error::Limit("fill expansion"))?;
            match self.style.source[0].clone() {
                PaintSource::Solid(_) | PaintSource::Deferred(_, _) => {
                    // A path without segments covers no pixels (blank glyphs such as spaces).
                    if let Some(paint) = self.style.solid_paint(0)?
                        && !path.is_empty()
                    {
                        self.canvas.fill_path(path, rule, self.device, &paint);
                    }
                }
                PaintSource::None => {}
                PaintSource::Pattern(pattern) => {
                    self.paint_pattern_fill(shared, ctx, path, rule, &pattern)?;
                }
            }
        }
        if stroke {
            let inverse = ctm.invert().ok_or(invalid("singular stroke"))?;
            let user = path.transform(inverse);
            let transform = ctm.then(self.device);
            if !user.is_finite() || !transform.is_finite() {
                return Err(invalid("stroke overflow"));
            }
            match self.style.source[1].clone() {
                PaintSource::Solid(_) | PaintSource::Deferred(_, _) => {
                    if let Some(paint) = self.style.solid_paint(1)? {
                        self.canvas
                            .stroke_path_with_budget(
                                &user,
                                &self.style.pen,
                                transform,
                                &paint,
                                &mut shared.work,
                            )
                            .map_err(|_| Error::Limit("stroke expansion"))?;
                    }
                }
                PaintSource::None => {}
                PaintSource::Pattern(pattern) => {
                    self.paint_pattern_stroke(shared, ctx, &user, transform, &pattern)?;
                }
            }
        }
        Ok(())
    }

    fn prepare_shading(
        &self,
        shared: &mut Shared<'a, '_>,
        ctx: Context<'a>,
        source: shading::ShadingSource<'a>,
        transform: Transform,
    ) -> Result<Rc<shading::Prepared>> {
        let dict = source.dict();
        let clip_bounds = self.canvas.clip_bounds();
        let raster = shading::is_raster_type(dict, shared.doc).then(|| {
            (
                transform_bits(transform),
                [
                    clip_bounds.x0,
                    clip_bounds.y0,
                    clip_bounds.x1,
                    clip_bounds.y1,
                ],
            )
        });
        let key = ShadingKey {
            dict: std::ptr::from_ref(dict) as usize,
            resources: ctx.resources().map(|r| std::ptr::from_ref(r) as usize),
            intent: self.style.intent,
            raster,
        };
        if let Some(cached) = shared.shading_cache.get(&key) {
            return Ok(Rc::clone(cached));
        }
        let prepared = Rc::new(shading::Prepared::parse(
            ctx,
            source,
            self.style.intent,
            transform,
            clip_bounds,
            &mut shared.image_bytes,
            &mut shared.work,
            &mut shared.offscreen_pixels,
            &mut shared.profiles,
        )?);
        if shared.shading_cache.len() < MAX_SHADING_CACHE {
            shared.shading_cache.insert(key, Rc::clone(&prepared));
        }
        Ok(prepared)
    }

    fn paint_pattern_fill(
        &mut self,
        shared: &mut Shared<'a, '_>,
        ctx: Context<'a>,
        path: &Path,
        rule: FillRule,
        pattern: &ActivePattern<'a>,
    ) -> Result<()> {
        self.style.intent.check(&self.style.space[0])?;
        match pattern {
            ActivePattern::Shading {
                dict,
                pattern_space,
            } => {
                let pat_matrix = shading::optional_matrix(dict, ctx)?;
                let transform = pat_matrix.then(*pattern_space).then(self.device);
                if !transform.is_finite() {
                    return Err(invalid("shading pattern transform"));
                }
                let shading_source =
                    shading::resolve_source(dict.get_deref(b"Shading", shared.doc)?, ctx)?;
                let prepared = self.prepare_shading(shared, ctx, shading_source, transform)?;
                let mut local_style = self.style.clone();
                if dict.has(b"ExtGState") {
                    let gs = dict.get_deref(b"ExtGState", shared.doc)?.as_dict()?;
                    if let Some(sm) = local_style.extended(gs, shared.doc)? {
                        let mask = self.build_soft_mask(shared, ctx, sm, *pattern_space)?;
                        local_style.soft_mask = Some(Rc::new(mask));
                    }
                }
                if prepared.background().is_none() && prepared.bbox().is_none() {
                    if let Some(shader) = prepared.shader(transform) {
                        let paint = Paint {
                            shader,
                            alpha: local_style.alpha[0],
                            blend_mode: local_style.blend,
                            anti_alias: prepared.anti_alias(),
                            soft_mask: local_style.soft_mask.as_deref(),
                        };
                        self.canvas.fill_path(path, rule, self.device, &paint);
                    }
                    return Ok(());
                }
                self.charge_clip(shared)?;
                self.canvas.save();
                self.canvas.clip_path(path, rule, self.device, true);
                let need_group = prepared.background().is_some()
                    && (local_style.alpha[0] < 1.0
                        || local_style.blend != BlendMode::Normal
                        || local_style.soft_mask.is_some());
                if need_group {
                    shared.charge_offscreen(self.area())?;
                    self.canvas
                        .push_group(Group {
                            isolated: true,
                            knockout: false,
                            blend_mode: local_style.blend,
                            alpha: local_style.alpha[0],
                            soft_mask: local_style.soft_mask.as_deref().cloned(),
                        })
                        .map_err(|_| Error::Limit("group"))?;
                }
                let (alpha, blend_mode, soft_mask) = if need_group {
                    (1.0, BlendMode::Normal, None)
                } else {
                    (
                        local_style.alpha[0],
                        local_style.blend,
                        local_style.soft_mask.as_deref(),
                    )
                };
                if let Some(bg) = prepared.background() {
                    let bg_paint = Paint {
                        shader: Shader::Solid(bg),
                        alpha,
                        blend_mode,
                        anti_alias: true,
                        soft_mask,
                    };
                    self.canvas.paint(&bg_paint);
                }
                if let Some(bbox) = prepared.bbox() {
                    self.canvas.clip_rect(bbox, transform, true);
                }
                if let Some(shader) = prepared.shader(transform) {
                    let paint = Paint {
                        shader,
                        alpha,
                        blend_mode,
                        anti_alias: prepared.anti_alias(),
                        soft_mask,
                    };
                    self.canvas.paint(&paint);
                }
                if need_group {
                    self.canvas.pop_group();
                }
                self.canvas.restore();
                Ok(())
            }
            ActivePattern::Tiling {
                stream,
                uncolored,
                pattern_space,
            } => {
                self.paint_tiling_fill(shared, ctx, path, rule, stream, *uncolored, *pattern_space)
            }
        }
    }

    fn paint_pattern_stroke(
        &mut self,
        shared: &mut Shared<'a, '_>,
        ctx: Context<'a>,
        user_path: &Path,
        transform: Transform,
        pattern: &ActivePattern<'a>,
    ) -> Result<()> {
        self.style.intent.check(&self.style.space[1])?;
        match pattern {
            ActivePattern::Shading {
                dict,
                pattern_space,
            } => {
                let pat_matrix = shading::optional_matrix(dict, ctx)?;
                let shade_transform = pat_matrix.then(*pattern_space).then(self.device);
                if !shade_transform.is_finite() {
                    return Err(invalid("shading pattern transform"));
                }
                let shading_source =
                    shading::resolve_source(dict.get_deref(b"Shading", shared.doc)?, ctx)?;
                let prepared =
                    self.prepare_shading(shared, ctx, shading_source, shade_transform)?;
                let mut local_style = self.style.clone();
                if dict.has(b"ExtGState") {
                    let gs = dict.get_deref(b"ExtGState", shared.doc)?.as_dict()?;
                    if let Some(sm) = local_style.extended(gs, shared.doc)? {
                        let mask = self.build_soft_mask(shared, ctx, sm, *pattern_space)?;
                        local_style.soft_mask = Some(Rc::new(mask));
                    }
                }
                if prepared.bbox().is_some() {
                    self.charge_clip(shared)?;
                }
                let need_group = prepared.background().is_some()
                    && (local_style.alpha[1] < 1.0
                        || local_style.blend != BlendMode::Normal
                        || local_style.soft_mask.is_some());
                if need_group {
                    shared.charge_offscreen(self.area())?;
                    self.canvas
                        .push_group(Group {
                            isolated: true,
                            knockout: false,
                            blend_mode: local_style.blend,
                            alpha: local_style.alpha[1],
                            soft_mask: local_style.soft_mask.as_deref().cloned(),
                        })
                        .map_err(|_| Error::Limit("group"))?;
                }
                let (alpha, blend_mode, soft_mask) = if need_group {
                    (1.0, BlendMode::Normal, None)
                } else {
                    (
                        local_style.alpha[1],
                        local_style.blend,
                        local_style.soft_mask.as_deref(),
                    )
                };
                let mut res = Ok(());
                if let Some(bg) = prepared.background() {
                    let bg_paint = Paint {
                        shader: Shader::Solid(bg),
                        alpha,
                        blend_mode,
                        anti_alias: true,
                        soft_mask,
                    };
                    res = self
                        .canvas
                        .stroke_path_with_budget(
                            user_path,
                            &self.style.pen,
                            transform,
                            &bg_paint,
                            &mut shared.work,
                        )
                        .map_err(|_| Error::Limit("stroke expansion"));
                }
                if res.is_ok()
                    && let Some(shader) = prepared.shader(shade_transform)
                {
                    if let Some(bbox) = prepared.bbox() {
                        self.canvas.save();
                        self.canvas.clip_rect(bbox, shade_transform, true);
                    }
                    let paint = Paint {
                        shader,
                        alpha,
                        blend_mode,
                        anti_alias: true,
                        soft_mask,
                    };
                    res = self
                        .canvas
                        .stroke_path_with_budget(
                            user_path,
                            &self.style.pen,
                            transform,
                            &paint,
                            &mut shared.work,
                        )
                        .map_err(|_| Error::Limit("stroke expansion"));
                    if prepared.bbox().is_some() {
                        self.canvas.restore();
                    }
                }
                if need_group {
                    self.canvas.pop_group();
                }
                res
            }
            ActivePattern::Tiling {
                stream,
                uncolored,
                pattern_space,
            } => self.paint_tiling_stroke(
                shared,
                ctx,
                user_path,
                transform,
                stream,
                *uncolored,
                *pattern_space,
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_tiling_fill(
        &mut self,
        shared: &mut Shared<'a, '_>,
        ctx: Context<'a>,
        path: &Path,
        rule: FillRule,
        stream: &'a Stream<'a>,
        uncolored: Option<Color>,
        pattern_space: Transform,
    ) -> Result<()> {
        let Some(path_bounds) = path.bounds() else {
            return Ok(());
        };
        let target_rect = path_bounds
            .transform(self.device)
            .round_out()
            .intersect(self.canvas.clip_bounds());
        if target_rect.is_empty() {
            return Ok(());
        }
        let geom = TilingGeometry::compute(
            shared.doc,
            ctx,
            stream,
            pattern_space,
            self.device,
            target_rect,
        )?;
        if !geom.overlap {
            let tile = self.rasterize_tiling_cell(shared, stream, uncolored, &geom)?;
            let paint = Paint {
                shader: Shader::Image(ImagePattern {
                    image: &tile,
                    transform: geom.tile_to_device,
                    quality: geom.quality,
                    spread: SpreadMode::Repeat,
                }),
                alpha: self.style.alpha[0],
                blend_mode: self.style.blend,
                anti_alias: true,
                soft_mask: self.style.soft_mask.as_deref(),
            };
            self.canvas.fill_path(path, rule, self.device, &paint);
            return Ok(());
        }
        let cell = self.rasterize_tiling_cell(shared, stream, uncolored, &geom)?;
        let cell_count =
            u64::try_from(geom.cell_count).map_err(|_| Error::Limit("pattern cells"))?;
        let stamp_area = self.area().min(u64::from(geom.tw) * u64::from(geom.th));
        let stamp_work = cell_count
            .checked_mul(stamp_area.saturating_add(256))
            .ok_or(Error::Limit("raster work"))?;
        shared.charge(stamp_work)?;
        self.charge_clip(shared)?;
        self.canvas.save();
        self.canvas.clip_path(path, rule, self.device, true);
        let need_group = self.style.alpha[0] < 1.0
            || self.style.blend != BlendMode::Normal
            || self.style.soft_mask.is_some();
        if need_group {
            shared.charge_offscreen(self.area())?;
            self.canvas
                .push_group(Group {
                    isolated: true,
                    knockout: false,
                    blend_mode: self.style.blend,
                    alpha: self.style.alpha[0],
                    soft_mask: self.style.soft_mask.as_deref().cloned(),
                })
                .map_err(|_| Error::Limit("group"))?;
        }
        let stamp_paint = Paint::solid(Color::BLACK);
        for iy in geom.iy_min..=geom.iy_max {
            for ix in geom.ix_min..=geom.ix_max {
                let shift = Transform::translate(ix as f32 * geom.sx, iy as f32 * geom.sy);
                let m = geom
                    .tile_to_pattern
                    .then(shift)
                    .then(geom.pattern_to_device);
                self.canvas.draw_image(&cell, m, geom.quality, &stamp_paint);
            }
        }
        if need_group {
            self.canvas.pop_group();
        }
        self.canvas.restore();
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_tiling_stroke(
        &mut self,
        shared: &mut Shared<'a, '_>,
        ctx: Context<'a>,
        user_path: &Path,
        transform: Transform,
        stream: &'a Stream<'a>,
        uncolored: Option<Color>,
        pattern_space: Transform,
    ) -> Result<()> {
        let target_rect = self.canvas.clip_bounds();
        if target_rect.is_empty() {
            return Ok(());
        }
        let geom = TilingGeometry::compute(
            shared.doc,
            ctx,
            stream,
            pattern_space,
            self.device,
            target_rect,
        )?;
        if geom.overlap {
            let cell = self.rasterize_tiling_cell(shared, stream, uncolored, &geom)?;
            let cell_count =
                u64::try_from(geom.cell_count).map_err(|_| Error::Limit("pattern cells"))?;
            let stamp_area = self.area().min(u64::from(geom.tw) * u64::from(geom.th));
            let stamp_work = cell_count
                .checked_mul(stamp_area.saturating_add(256))
                .ok_or(Error::Limit("raster work"))?;
            shared.charge(stamp_work)?;
            self.charge_clip(shared)?;
            self.canvas.save();
            if self
                .canvas
                .clip_stroke(
                    user_path,
                    &self.style.pen,
                    transform,
                    true,
                    &mut shared.work,
                )
                .is_err()
            {
                self.canvas.restore();
                return Err(Error::Limit("stroke expansion"));
            }
            let need_group = self.style.alpha[1] < 1.0
                || self.style.blend != BlendMode::Normal
                || self.style.soft_mask.is_some();
            if need_group {
                if let Err(err) = shared.charge_offscreen(self.area()) {
                    self.canvas.restore();
                    return Err(err);
                }
                if self
                    .canvas
                    .push_group(Group {
                        isolated: true,
                        knockout: false,
                        blend_mode: self.style.blend,
                        alpha: self.style.alpha[1],
                        soft_mask: self.style.soft_mask.as_deref().cloned(),
                    })
                    .is_err()
                {
                    self.canvas.restore();
                    return Err(Error::Limit("group"));
                }
            }
            let stamp_paint = Paint::solid(Color::BLACK);
            for iy in geom.iy_min..=geom.iy_max {
                for ix in geom.ix_min..=geom.ix_max {
                    let shift = Transform::translate(ix as f32 * geom.sx, iy as f32 * geom.sy);
                    let m = geom
                        .tile_to_pattern
                        .then(shift)
                        .then(geom.pattern_to_device);
                    self.canvas.draw_image(&cell, m, geom.quality, &stamp_paint);
                }
            }
            if need_group {
                self.canvas.pop_group();
            }
            self.canvas.restore();
            return Ok(());
        }
        let tile = self.rasterize_tiling_cell(shared, stream, uncolored, &geom)?;
        let paint = Paint {
            shader: Shader::Image(ImagePattern {
                image: &tile,
                transform: geom.tile_to_device,
                quality: geom.quality,
                spread: SpreadMode::Repeat,
            }),
            alpha: self.style.alpha[1],
            blend_mode: self.style.blend,
            anti_alias: true,
            soft_mask: self.style.soft_mask.as_deref(),
        };
        self.canvas
            .stroke_path_with_budget(
                user_path,
                &self.style.pen,
                transform,
                &paint,
                &mut shared.work,
            )
            .map_err(|_| Error::Limit("stroke expansion"))
    }

    fn rasterize_tiling_cell(
        &self,
        shared: &mut Shared<'a, '_>,
        stream: &'a Stream<'a>,
        uncolored: Option<Color>,
        geom: &TilingGeometry,
    ) -> Result<Rc<Pixmap>> {
        let key = TileKey {
            stream: std::ptr::from_ref(stream) as usize,
            uncolored: uncolored.map(Color::to_rgba8),
            width: geom.tw,
            height: geom.th,
            overlap: geom.overlap,
            intent: self.style.intent,
        };
        if let Some(cached) = shared.tile_cache.get(&key) {
            return Ok(Rc::clone(cached));
        }
        if shared.sub_depth >= MAX_SUB_DEPTH {
            return Err(Error::Limit("pattern nesting"));
        }
        shared.charge_offscreen(u64::from(geom.tw) * u64::from(geom.th))?;
        let canvas =
            Canvas::new(geom.tw, geom.th).map_err(|_| Error::Limit("pattern tile allocation"))?;
        let mut tile_surface = Surface::new(canvas, geom.tile_device, Transform::IDENTITY);
        if let Some(color) = uncolored {
            tile_surface.style.source = [PaintSource::Solid(color), PaintSource::Solid(color)];
            tile_surface.style.space = [space::Space::Rgb, space::Space::Rgb];
            tile_surface.style.color_locked = true;
        }
        tile_surface
            .canvas
            .clip_rect(geom.bbox, geom.tile_device, true);
        let pat_resources = if stream.dict.has(b"Resources") {
            Some(stream.dict.get_deref(b"Resources", shared.doc)?.as_dict()?)
        } else {
            None
        };
        shared.sub_depth += 1;
        let run_res = tile_surface.run_stream(
            shared,
            Context::new(shared.doc, pat_resources, Transform::IDENTITY),
            stream,
            shared.sub_depth,
            false,
        );
        shared.sub_depth -= 1;
        run_res?;
        let pixmap = Rc::new(tile_surface.canvas.into_pixmap());
        if shared.tile_cache.len() < MAX_TILE_CACHE {
            shared.tile_cache.insert(key, Rc::clone(&pixmap));
        }
        Ok(pixmap)
    }

    fn build_soft_mask(
        &self,
        shared: &mut Shared<'a, '_>,
        ctx: Context<'a>,
        smask_dict: &'a Dictionary<'a>,
        ctm: Transform,
    ) -> Result<Mask> {
        if smask_dict.len() > 32 {
            return Err(Error::Limit("soft mask dictionary"));
        }
        if shared.sub_depth >= MAX_SUB_DEPTH {
            return Err(Error::Limit("soft mask nesting"));
        }
        let doc = shared.doc;
        let subtype = smask_dict.get_deref(b"S", doc)?.as_name()?;
        let luminosity = match subtype {
            b"Alpha" => false,
            b"Luminosity" => true,
            _ => return Err(Error::Unsupported("soft mask subtype")),
        };
        let group_stream = smask_dict.get_deref(b"G", doc)?.as_stream()?;
        let gd = &group_stream.dict;
        if gd.len() > 256 || gd.get(b"Subtype")?.as_name()? != b"Form" {
            return Err(invalid("soft mask Form"));
        }
        let [bx0, by0, bx1, by1] = numbers(gd.get_deref(b"BBox", doc)?.as_array()?)?;
        if bx0 > bx1 || by0 > by1 {
            return Err(invalid("soft mask BBox"));
        }
        let group_space = if gd.has(b"Group") {
            let g = gd.get_deref(b"Group", doc)?.as_dict()?;
            let is_transparency =
                g.get(b"S").and_then(Object::as_name).ok() == Some(b"Transparency");
            if is_transparency && g.has(b"CS") {
                let cs = space::Space::resolve(
                    ctx,
                    g.get_deref(b"CS", doc)?,
                    &mut shared.image_bytes,
                    &mut shared.profiles,
                )?;
                if matches!(cs, space::Space::Pattern(_)) {
                    return Err(invalid("soft mask group color space"));
                }
                Some(cs)
            } else {
                None
            }
        } else {
            None
        };
        let backdrop = if luminosity && smask_dict.has(b"BC") {
            let arr = smask_dict.get_deref(b"BC", doc)?.as_array()?;
            if let Some(cs) = &group_space {
                cs.paint(arr, self.style.intent)?
            } else {
                match arr.len() {
                    1 => Color::from_gray(numbers::<1>(arr)?[0]),
                    3 => {
                        let [r, g, b] = numbers::<3>(arr)?;
                        Color::from_rgb(r, g, b)
                    }
                    4 => {
                        let [c, m, y, k] = numbers::<4>(arr)?;
                        Color::from_cmyk(c, m, y, k)
                    }
                    _ => return Err(invalid("soft mask BC")),
                }
            }
        } else {
            Color::BLACK
        };
        let transfer = if smask_dict.has(b"TR") {
            let tr = smask_dict.get_deref(b"TR", doc)?;
            if tr.as_name().ok() == Some(b"Identity") {
                None
            } else {
                let func = PdfFunction::parse(doc, tr, 1, &mut shared.image_bytes)?;
                let mut table = [0u8; 256];
                for (i, slot) in table.iter_mut().enumerate() {
                    let y = func.eval_scalar(i as f64 / 255.0)?.clamp(0.0, 1.0);
                    *slot = (y * 255.0 + 0.5) as u8;
                }
                Some(table)
            }
        } else {
            None
        };
        let g_matrix = if gd.has(b"Matrix") {
            pdfc_content::matrix(gd.get_deref(b"Matrix", doc)?.as_array()?)?
        } else {
            Transform::IDENTITY
        };
        let form_ctm = g_matrix.then(ctm);
        let bbox_matrix = form_ctm.then(self.device);
        if !bbox_matrix.is_finite() {
            return Err(invalid("soft mask matrix"));
        }
        shared.charge_offscreen(self.area())?;
        let off_canvas = Canvas::new(self.canvas.width(), self.canvas.height())
            .map_err(|_| Error::Limit("soft mask allocation"))?;
        let mut off = Surface::new(off_canvas, self.device, form_ctm);
        off.canvas
            .clip_rect(Rect::from_ltrb(bx0, by0, bx1, by1), bbox_matrix, true);
        let form_resources = if gd.has(b"Resources") {
            Some(gd.get_deref(b"Resources", doc)?.as_dict()?)
        } else {
            ctx.resources()
        };
        shared.sub_depth += 1;
        let run_res = off.run_stream(
            shared,
            Context::new(doc, form_resources, form_ctm),
            group_stream,
            shared.sub_depth,
            false,
        );
        shared.sub_depth -= 1;
        run_res?;
        let pixmap = off.canvas.into_pixmap();
        let mut mask = if luminosity {
            Mask::from_luminosity(&pixmap, backdrop)
        } else {
            Mask::from_alpha(&pixmap)
        };
        if let Some(table) = &transfer {
            mask.apply_transfer(table);
        }
        Ok(mask)
    }

    fn finish(&mut self, shared: &mut Shared<'a, '_>, ctx: Context<'a>, k: &[u8]) -> Result<()> {
        let mut current = mem::take(&mut self.current);
        let visible = self.hidden_depth == 0;
        if visible
            && let Some(points) = current.rect
            && current.clip.is_none()
            && self.device.is_scale_translate()
            && matches!(k, b"f" | b"F" | b"f*")
            && self.style.is_solid_like(0)
        {
            if !points.iter().all(|p| p.is_finite()) || !ctx.matrix.is_finite() {
                return Err(invalid("path overflow"));
            }
            let [a, _, c, _] = points;
            let rect = Rect::from_ltrb(a.x, a.y, c.x, c.y);
            let bounds = rect.transform(self.device);
            self.charge_geometry(shared, 5, bounds, false)?;
            self.canvas
                .charge_rect(bounds, &mut shared.work)
                .map_err(|_| Error::Limit("fill expansion"))?;
            if let Some(paint) = self.style.solid_paint(0)? {
                self.canvas.fill_rect(bounds, Transform::IDENTITY, &paint);
            }
            return Ok(());
        }
        current.materialize();
        if matches!(k, b"s" | b"b" | b"b*") {
            current.path.close();
        }
        let path = current.path.finish();
        if visible {
            let fill = match k {
                b"f" | b"F" | b"B" | b"b" => Some(FillRule::NonZero),
                b"f*" | b"B*" | b"b*" => Some(FillRule::EvenOdd),
                _ => None,
            };
            self.draw(
                shared,
                ctx,
                &path,
                ctx.matrix,
                fill,
                matches!(k, b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*"),
            )?;
        }
        if let Some(rule) = current.clip {
            self.charge_clip(shared)?;
            self.canvas
                .charge_path(&path, self.device, &mut shared.work)
                .map_err(|_| Error::Limit("clip expansion"))?;
            self.canvas.clip_path(&path, rule, self.device, true);
        }
        Ok(())
    }

    fn begin_form(
        &mut self,
        shared: &mut Shared<'a, '_>,
        ctx: Context<'a>,
        d: &Dictionary<'_>,
        whole: bool,
    ) -> Result<()> {
        let [x, y, r, t] = numbers(d.get_deref(b"BBox", ctx.doc)?.as_array()?)?;
        let matrix = ctx.matrix.then(self.device);
        if !matrix.is_finite() || x > r || y > t {
            return Err(invalid("form bounds"));
        }
        let group = if d.has(b"Group") {
            Some(d.get_deref(b"Group", ctx.doc)?)
        } else {
            None
        };
        self.forms.push(FormFrame {
            current: mem::take(&mut self.current),
            group: group.is_some() || whole,
            pattern_space: self.pattern_space,
            text_clip: mem::take(&mut self.text_clip),
            has_text_clip: mem::replace(&mut self.has_text_clip, false),
            text_clip_segments: mem::replace(&mut self.text_clip_segments, 0),
            mc_depth: self.mc_stack.len(),
            mc_base: mem::replace(&mut self.mc_base, self.mc_stack.len()),
            hidden_depth: self.hidden_depth,
        });
        self.pattern_space = ctx.matrix;
        let mut flags = [false; 2];
        if let Some(obj) = group {
            let g = obj.as_dict()?;
            if g.get(b"S")?.as_name()? != b"Transparency" {
                return Err(Error::Unsupported("form group"));
            }
            if g.has(b"CS") {
                let cs = space::Space::resolve(
                    ctx,
                    g.get_deref(b"CS", ctx.doc)?,
                    &mut shared.image_bytes,
                    &mut shared.profiles,
                )?;
                if matches!(cs, space::Space::Pattern(_)) {
                    return Err(invalid("group color space"));
                }
            }
            flags = [b"I".as_slice(), b"K"]
                .map(|key| g.get(key).and_then(Object::as_bool).unwrap_or(false));
        }
        if group.is_some() || whole {
            shared.charge_offscreen(self.area())?;
            if self.area() * (self.canvas.group_depth() as u64 + 1) > 32_000_000 {
                return Err(Error::Limit("group pixels"));
            }
            self.canvas
                .push_group(Group {
                    isolated: flags[0],
                    knockout: flags[1],
                    alpha: self.style.alpha[0],
                    blend_mode: self.style.blend,
                    soft_mask: self.style.soft_mask.as_deref().cloned(),
                })
                .map_err(|_| Error::Limit("group"))?;
            self.style.alpha = [1.; 2];
            self.style.blend = BlendMode::Normal;
            self.style.soft_mask = None;
        }
        self.charge_clip(shared)?;
        self.canvas
            .clip_rect(Rect::from_ltrb(x, y, r, t), matrix, true);
        Ok(())
    }

    fn image(
        &mut self,
        shared: &mut Shared<'a, '_>,
        ctx: Context<'a>,
        s: &Stream<'_>,
    ) -> Result<()> {
        shared.charge(self.area())?;
        let img = image::decode(
            ctx,
            s,
            &self.style,
            &mut shared.image_bytes,
            &mut shared.profiles,
        )?;
        let matrix = img.matrix.then(ctx.matrix).then(self.device);
        if !matrix.is_finite() {
            return Err(invalid("image matrix"));
        }
        match img.content {
            image::ImageContent::Pixels(pixels) => {
                self.canvas
                    .draw_image(&pixels, matrix, img.quality, &self.style.composite(0));
            }
            image::ImageContent::PatternMask(mask) => {
                let PaintSource::Pattern(pattern) = self.style.source[0].clone() else {
                    return Err(invalid("pattern stencil mask"));
                };
                let bounds = Rect::from_xywh(0.0, 0.0, mask.width() as f32, mask.height() as f32)
                    .transform(matrix)
                    .round_out()
                    .intersect(self.canvas.clip_bounds());
                if bounds.is_empty() {
                    return Ok(());
                }
                let (ox, oy) = (bounds.x0, bounds.y0);
                let (ow, oh) = (bounds.width(), bounds.height());
                shared.charge_offscreen(u64::from(ow) * u64::from(oh))?;
                let off_canvas =
                    Canvas::new(ow, oh).map_err(|_| Error::Limit("pattern stencil allocation"))?;
                let off_device = self
                    .device
                    .then(Transform::translate(-(ox as f32), -(oy as f32)));
                let mut off_surface = Surface::new(off_canvas, off_device, self.pattern_space);
                off_surface.style.intent = self.style.intent;
                off_surface.style.space[0] = self.style.space[0].clone();
                let image_quad = PathBuilder::from_rect(Rect::from_xywh(0.0, 0.0, 1.0, 1.0))
                    .transform(ctx.matrix);
                off_surface.paint_pattern_fill(
                    shared,
                    ctx,
                    &image_quad,
                    FillRule::NonZero,
                    &pattern,
                )?;
                let offscreen = off_surface.canvas.into_pixmap();
                let paint = Paint {
                    shader: Shader::Image(ImagePattern {
                        image: &offscreen,
                        transform: Transform::translate(ox as f32, oy as f32),
                        quality: FilterQuality::Nearest,
                        spread: SpreadMode::Pad,
                    }),
                    alpha: self.style.alpha[0],
                    blend_mode: self.style.blend,
                    anti_alias: true,
                    soft_mask: self.style.soft_mask.as_deref(),
                };
                self.canvas
                    .draw_image_mask(&mask, matrix, img.quality, &paint);
            }
        }
        Ok(())
    }

    fn shading_op(
        &mut self,
        shared: &mut Shared<'a, '_>,
        ctx: Context<'a>,
        name: &[u8],
    ) -> Result<()> {
        if self.hidden_depth > 0 {
            return Ok(());
        }
        let obj = ctx
            .resource(b"Shading", name)
            .ok_or(invalid("missing Shading"))?;
        let source = shading::resolve_source(obj, ctx)?;
        let transform = ctx.matrix.then(self.device);
        if !transform.is_finite() {
            return Err(invalid("shading transform"));
        }
        let prepared = self.prepare_shading(shared, ctx, source, transform)?;
        shared.charge(self.area())?;
        if let Some(shader) = prepared.shader(transform) {
            if let Some(bbox) = prepared.bbox() {
                self.charge_clip(shared)?;
                self.canvas.save();
                self.canvas.clip_rect(bbox, transform, true);
            }
            let paint = Paint {
                shader,
                alpha: self.style.alpha[0],
                blend_mode: self.style.blend,
                anti_alias: prepared.anti_alias(),
                soft_mask: self.style.soft_mask.as_deref(),
            };
            self.canvas.paint(&paint);
            if prepared.bbox().is_some() {
                self.canvas.restore();
            }
        }
        Ok(())
    }

    fn op(
        &mut self,
        shared: &mut Shared<'a, '_>,
        ctx: Context<'a>,
        op: &Operation,
        _depth: u8,
    ) -> Result<()> {
        let a = op.operands.as_slice();
        let k = op.operator.as_slice();
        match k {
            b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re" => {
                self.current.add(k, a, ctx.matrix)?;
            }
            b"W" | b"W*" => {
                self.current.clip = Some(if k == b"W" {
                    FillRule::NonZero
                } else {
                    FillRule::EvenOdd
                });
            }
            b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n" => {
                self.finish(shared, ctx, k)?;
            }
            b"sh" => {
                let [name] = a else {
                    return Err(invalid("shading operand"));
                };
                self.shading_op(shared, ctx, name.as_name()?)?;
            }
            b"cs" | b"CS" => {
                let [name] = a else {
                    return Err(invalid("color space"));
                };
                let space = space::Space::named(
                    ctx,
                    name.as_name()?,
                    &mut shared.image_bytes,
                    &mut shared.profiles,
                )?;
                self.style.select(usize::from(k == b"CS"), space)?;
            }
            b"gs" => {
                let [name] = a else {
                    return Err(invalid("graphics state"));
                };
                let d = ctx
                    .resource(b"ExtGState", name.as_name()?)
                    .ok_or(invalid("ExtGState"))?
                    .as_dict()?;
                if let Some(smask_dict) = self.style.extended(d, shared.doc)? {
                    let mask = self.build_soft_mask(shared, ctx, smask_dict, ctx.matrix)?;
                    self.style.soft_mask = Some(Rc::new(mask));
                }
            }
            b"BI" => {
                let [dict, bytes] = a else {
                    return Err(invalid("inline image"));
                };
                if self.hidden_depth > 0 {
                    return Ok(());
                }
                let mut d = dict.as_dict()?.clone();
                if let Some(f) = d.remove(b"F") {
                    d.set("Filter", f);
                }
                for key in [b"ColorSpace".as_slice(), b"CS"] {
                    if let Ok(space) = d.get_mut(key) {
                        space::expand_inline(space);
                    }
                }
                self.image(shared, ctx, &Stream::borrowed(d, bytes.as_str()?))?;
            }
            b"d0" => {
                let _ = numbers::<2>(a)?;
            }
            b"d1" => {
                let _ = numbers::<6>(a)?;
                self.style.color_locked = true;
                self.style.source[1] = self.style.source[0].clone();
                self.style.space[1] = self.style.space[0].clone();
            }
            b"BMC" => {
                if self.mc_stack.len() >= MAX_MC_DEPTH {
                    return Err(Error::Limit("marked content depth"));
                }
                self.mc_stack.push(true);
            }
            b"BDC" => {
                if self.mc_stack.len() >= MAX_MC_DEPTH {
                    return Err(Error::Limit("marked content depth"));
                }
                let [tag, props] = a else {
                    return Err(invalid("BDC operands"));
                };
                if tag.as_name()? == b"OC" {
                    let visible = match props {
                        Object::Name(prop_name) => {
                            if !shared.oc.allows_oc() {
                                return Err(Error::Unsupported("optional content"));
                            }
                            let entry = ctx
                                .resource_entry(b"Properties", prop_name)
                                .ok_or(invalid("missing OC property"))?;
                            shared.oc.is_visible(shared.doc, entry)?
                        }
                        other => shared.oc.is_visible(shared.doc, other)?,
                    };
                    shared.drain_oc_work()?;
                    self.mc_stack.push(visible);
                    if !visible {
                        self.hidden_depth += 1;
                    }
                } else {
                    self.mc_stack.push(true);
                }
            }
            b"EMC" => {
                if self.mc_stack.len() > self.mc_base
                    && let Some(visible) = self.mc_stack.pop()
                    && !visible
                {
                    self.hidden_depth = self.hidden_depth.saturating_sub(1);
                }
            }
            b"MP" | b"DP" | b"i" | b"BX" | b"EX" => {}
            _ => self
                .style
                .set(ctx, k, a, self.pattern_space, &shared.profiles)?,
        }
        Ok(())
    }

    fn render_annotations(&mut self, shared: &mut Shared<'a, '_>, page: &Page<'a>) -> Result<()> {
        let doc = shared.doc;
        if !page.dict().has(b"Annots") {
            return Ok(());
        }
        let annots = page.dict().get_deref(b"Annots", doc)?.as_array()?;
        if annots.len() > MAX_ANNOTATIONS {
            return Err(Error::Limit("annotations"));
        }
        for entry in annots {
            let obj = doc.dereference(entry);
            if matches!(obj, Object::Null) {
                continue;
            }
            let annot = obj.as_dict()?;
            if annot.len() > 128 {
                return Err(Error::Limit("annotation dictionary"));
            }
            // ISO 32000-1 Table 165: skip Hidden (bit 2 = 2) and NoView (bit 6 = 32).
            let flags = if annot.has(b"F") {
                annot.get_deref(b"F", doc)?.as_i64()?
            } else {
                0
            };
            if (flags & (2 | 32)) != 0 {
                continue;
            }
            if annot.has(b"OC") {
                let visible = shared.oc.is_visible(doc, annot.get(b"OC")?)?;
                shared.drain_oc_work()?;
                if !visible {
                    continue;
                }
            }
            if !annot.has(b"AP") || !annot.has(b"Rect") {
                continue;
            }
            let [rx0, ry0, rx1, ry1] = numbers(annot.get_deref(b"Rect", doc)?.as_array()?)?;
            let (xmin, xmax) = (rx0.min(rx1), rx0.max(rx1));
            let (ymin, ymax) = (ry0.min(ry1), ry0.max(ry1));
            if xmax <= xmin || ymax <= ymin {
                continue;
            }
            let ap = annot.get_deref(b"AP", doc)?.as_dict()?;
            if !ap.has(b"N") {
                continue;
            }
            let normal = ap.get_deref(b"N", doc)?;
            let stream = match normal {
                Object::Stream(s) => s,
                Object::Dictionary(states) => {
                    if !annot.has(b"AS") {
                        continue;
                    }
                    let state_name = annot.get_deref(b"AS", doc)?.as_name()?;
                    if !states.has(state_name) {
                        continue;
                    }
                    states.get_deref(state_name, doc)?.as_stream()?
                }
                _ => return Err(invalid("annotation normal appearance")),
            };
            let sd = &stream.dict;
            if sd.len() > 256 {
                return Err(Error::Limit("appearance dictionary"));
            }
            let [bx0, by0, bx1, by1] = numbers(sd.get_deref(b"BBox", doc)?.as_array()?)?;
            if bx1 <= bx0 || by1 <= by0 {
                continue;
            }
            let m = if sd.has(b"Matrix") {
                pdfc_content::matrix(sd.get_deref(b"Matrix", doc)?.as_array()?)?
            } else {
                Transform::IDENTITY
            };
            let corners = [
                m.apply(Point::new(bx0, by0)),
                m.apply(Point::new(bx1, by0)),
                m.apply(Point::new(bx1, by1)),
                m.apply(Point::new(bx0, by1)),
            ];
            let (mut ax0, mut ay0) = (f32::INFINITY, f32::INFINITY);
            let (mut ax1, mut ay1) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
            for p in corners {
                ax0 = ax0.min(p.x);
                ay0 = ay0.min(p.y);
                ax1 = ax1.max(p.x);
                ay1 = ay1.max(p.y);
            }
            if !ax0.is_finite() || !ax1.is_finite() || ax1 <= ax0 || ay1 <= ay0 {
                continue;
            }
            let sx = (xmax - xmin) / (ax1 - ax0);
            let sy = (ymax - ymin) / (ay1 - ay0);
            let fit = Transform::new(sx, 0.0, 0.0, sy, xmin - ax0 * sx, ymin - ay0 * sy);
            let annot_matrix = m.then(fit);
            if !annot_matrix.is_finite() {
                return Err(invalid("annotation matrix"));
            }
            let resources = if sd.has(b"Resources") {
                Some(sd.get_deref(b"Resources", doc)?.as_dict()?)
            } else {
                None
            };
            // PDF 2.0: the appearance is painted as a group with this mode.
            let blend = if annot.has(b"BM") {
                let mode = style::blend_value(annot.get(b"BM")?, doc)?;
                (mode != BlendMode::Normal).then_some(mode)
            } else {
                None
            };
            let ctx = Context::new(doc, resources, annot_matrix);
            self.saved.push(self.style.clone());
            self.style = Style::default();
            self.style.blend = blend.unwrap_or(BlendMode::Normal);
            self.canvas.save();
            self.begin_form(shared, ctx, sd, blend.is_some())?;
            let run_res = self.run_stream(shared, ctx, stream, 1, false);
            let frame = self.forms.pop().ok_or(invalid("form stack"))?;
            if frame.group {
                self.canvas.pop_group();
            }
            self.current = frame.current;
            self.pattern_space = frame.pattern_space;
            self.text_clip = frame.text_clip;
            self.has_text_clip = frame.has_text_clip;
            self.text_clip_segments = frame.text_clip_segments;
            self.mc_stack.truncate(frame.mc_depth);
            self.mc_base = frame.mc_base;
            self.hidden_depth = frame.hidden_depth;
            self.canvas.restore();
            self.style = self.saved.pop().ok_or(invalid("graphics stack"))?;
            run_res?;
        }
        Ok(())
    }
}

struct TilingGeometry {
    bbox: Rect,
    sx: f32,
    sy: f32,
    tw: u32,
    th: u32,
    overlap: bool,
    cell_count: u128,
    ix_min: i64,
    ix_max: i64,
    iy_min: i64,
    iy_max: i64,
    pattern_to_device: Transform,
    tile_device: Transform,
    tile_to_pattern: Transform,
    tile_to_device: Transform,
    quality: FilterQuality,
}

impl TilingGeometry {
    fn compute(
        doc: &Document<'_>,
        ctx: Context<'_>,
        stream: &Stream<'_>,
        pattern_space: Transform,
        device: Transform,
        target_rect: pdfc_raster::IntRect,
    ) -> Result<Self> {
        let d = &stream.dict;
        let [bx0, by0, bx1, by1] = numbers(d.get_deref(b"BBox", doc)?.as_array()?)?;
        let sx = (d.get_deref(b"XStep", doc)?.as_f64()? as f32).abs();
        let sy = (d.get_deref(b"YStep", doc)?.as_f64()? as f32).abs();
        let bw = bx1 - bx0;
        let bh = by1 - by0;
        if !sx.is_finite()
            || !sy.is_finite()
            || !bw.is_finite()
            || !bh.is_finite()
            || sx <= 0.0
            || sy <= 0.0
            || bx0 >= bx1
            || by0 >= by1
        {
            return Err(invalid("degenerate pattern geometry"));
        }
        let pat_matrix = shading::optional_matrix(d, ctx)?;
        let pattern_to_device = pat_matrix.then(pattern_space).then(device);
        let inv = pattern_to_device
            .invert()
            .ok_or(invalid("singular pattern transform"))?;
        let corners = [
            inv.apply(Point::new(target_rect.x0 as f32, target_rect.y0 as f32)),
            inv.apply(Point::new(target_rect.x1 as f32, target_rect.y0 as f32)),
            inv.apply(Point::new(target_rect.x1 as f32, target_rect.y1 as f32)),
            inv.apply(Point::new(target_rect.x0 as f32, target_rect.y1 as f32)),
        ];
        let (mut u0, mut v0) = (f32::INFINITY, f32::INFINITY);
        let (mut u1, mut v1) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
        for p in corners {
            if !p.is_finite() {
                return Err(invalid("pattern bounds overflow"));
            }
            u0 = u0.min(p.x);
            v0 = v0.min(p.y);
            u1 = u1.max(p.x);
            v1 = v1.max(p.y);
        }
        let to_index = |v: f64| -> Result<i64> {
            // Keep tile indices within exact f64 integer range well inside i64 so casts never saturate.
            const MAX_TILE_INDEX: f64 = 4_503_599_627_370_496.0;
            if !v.is_finite() || v.abs() > MAX_TILE_INDEX {
                return Err(Error::Limit("pattern cells"));
            }
            Ok(v as i64)
        };
        let ix_min = to_index(((f64::from(u0) - f64::from(bx1)) / f64::from(sx)).floor())?;
        let ix_max = to_index(((f64::from(u1) - f64::from(bx0)) / f64::from(sx)).ceil())?;
        let iy_min = to_index(((f64::from(v0) - f64::from(by1)) / f64::from(sy)).floor())?;
        let iy_max = to_index(((f64::from(v1) - f64::from(by0)) / f64::from(sy)).ceil())?;
        let nx = ix_max.saturating_sub(ix_min).saturating_add(1).max(0) as u128;
        let ny = iy_max.saturating_sub(iy_min).saturating_add(1).max(0) as u128;
        let cell_count = nx.saturating_mul(ny);

        let overlap = f64::from(bw) > f64::from(sx) * (1.0 + 1e-4)
            || f64::from(bh) > f64::from(sy) * (1.0 + 1e-4);
        let max_cells = if overlap {
            MAX_OVERLAP_CELLS
        } else {
            MAX_REPEAT_CELLS
        };
        if cell_count > max_cells {
            return Err(Error::Limit("pattern cells"));
        }

        let (cell_w, cell_h) = if overlap { (bw, bh) } else { (sx, sy) };
        let dx_px = (pattern_to_device.a * cell_w).hypot(pattern_to_device.b * cell_w);
        let dy_px = (pattern_to_device.c * cell_h).hypot(pattern_to_device.d * cell_h);
        if !dx_px.is_finite() || !dy_px.is_finite() || dx_px <= 0.0 || dy_px <= 0.0 {
            return Err(invalid("degenerate pattern cell"));
        }
        if dx_px > MAX_TILE_SIDE as f32 || dy_px > MAX_TILE_SIDE as f32 {
            return Err(Error::Limit("pattern tile size"));
        }
        let tw = dx_px.ceil().max(1.0) as u32;
        let th = dy_px.ceil().max(1.0) as u32;
        if u64::from(tw) * u64::from(th) > MAX_TILE_PIXELS {
            return Err(Error::Limit("pattern tile pixels"));
        }
        let tile_device = Transform::new(
            tw as f32 / cell_w,
            0.0,
            0.0,
            th as f32 / cell_h,
            -bx0 * tw as f32 / cell_w,
            -by0 * th as f32 / cell_h,
        );
        let tile_to_pattern =
            Transform::new(cell_w / tw as f32, 0.0, 0.0, cell_h / th as f32, bx0, by0);
        let tile_to_device = tile_to_pattern.then(pattern_to_device);
        if !tile_device.is_finite() || !tile_to_pattern.is_finite() || !tile_to_device.is_finite() {
            return Err(invalid("degenerate pattern transform"));
        }
        let quality = if pattern_to_device.is_scale_translate()
            && (dx_px - tw as f32).abs() < 1e-3
            && (dy_px - th as f32).abs() < 1e-3
        {
            FilterQuality::Nearest
        } else {
            FilterQuality::Bilinear
        };
        Ok(Self {
            bbox: Rect::from_ltrb(bx0, by0, bx1, by1),
            sx,
            sy,
            tw,
            th,
            overlap,
            cell_count,
            ix_min,
            ix_max,
            iy_min,
            iy_max,
            pattern_to_device,
            tile_device,
            tile_to_pattern,
            tile_to_device,
            quality,
        })
    }
}
