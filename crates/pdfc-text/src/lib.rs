//! Positioned horizontal text and document navigation.
mod annotations;
mod cmap;
mod cmaps;
mod content;
mod font;
mod navigation;
mod reader;
mod table;
pub use annotations::{
    ANNOTATION_STRING_BYTES_MAX, ANNOTATIONS_MAX, Annotation, AnnotationList, LinkTarget,
    QUAD_POINTS_MAX, annotations,
};
pub use cmaps::PredefinedCMap;
pub use content::{
    ExtractReport, ReadingOrder, TextContent, TextItem, TextOptions, UNMAPPED_CODES_MAX, Unmapped,
    text_content,
};
pub use navigation::{Destination, Outline, destination, outlines};
use pdfc_content::{Context, Event, Page, invalid, matrix, numbers};
use pdfc_core::{Dictionary, Document, Error, Object, Result, Stream, content::Operation};
use pdfc_encoding::pdf::decode_text_string;
use pdfc_raster::{Point, Transform};
pub use reader::TextReader;
use reader::{FONT_ENTRIES_MAX, Faces};

const MAX_MARK_DEPTH: usize = 64;
const MAX_MARK_SPANS: u32 = 250_000;
const MAX_MARK_PROPERTIES: usize = 64;
const MAX_ACTUAL_TEXT_BYTES: usize = 128 << 10;

/// A glyph in unrotated page coordinates. One code may expand to several characters.
#[derive(Clone, Debug)]
pub struct Glyph<T = String> {
    /// Decoded text.
    pub text: T,
    /// Maps em coordinates to the page, including rise and horizontal scaling.
    pub matrix: Transform,
    /// Graphics transform used for the stroke pen.
    pub ctm: Transform,
    /// Baseline displacement including spacing.
    pub advance: Point,
    /// Raw character code.
    pub code: u32,
    /// Text rendering mode.
    pub mode: u8,
    /// Horizontal width in ems.
    pub width: f32,
}
impl<T> Glyph<T> {
    /// Borrows the text without duplicating the mapping.
    pub fn as_ref(&self) -> Glyph<&str>
    where
        T: AsRef<str>,
    {
        Glyph {
            text: self.text.as_ref(),
            matrix: self.matrix,
            ctm: self.ctm,
            advance: self.advance,
            code: self.code,
            mode: self.mode,
            width: self.width,
        }
    }
    /// Replaces only the text, preserving placement and rendering state.
    pub fn map_text<U>(self, f: impl FnOnce(T) -> U) -> Glyph<U> {
        Glyph {
            text: f(self.text),
            matrix: self.matrix,
            ctm: self.ctm,
            advance: self.advance,
            code: self.code,
            mode: self.mode,
            width: self.width,
        }
    }
}
/// Font information valid during a glyph callback.
pub struct Source<'a> {
    /// Embedded font stream, when present.
    pub file: Option<&'a Stream<'a>>,
    /// Base font name.
    pub base: &'a [u8],
    /// Composite font index after CID mapping.
    pub gid: Option<u16>,
    /// Simple font glyph name.
    pub name: Option<&'a str>,
}
/// Receives graphics operations and positioned text in painting order.
pub trait Sink {
    /// Processes a non-text event.
    /// # Errors
    /// May abort interpretation.
    fn graphics(&mut self, _ctx: Context<'_>, _event: Event<'_, '_>) -> Result<()> {
        Ok(())
    }
    /// Processes a glyph.
    /// # Errors
    /// May abort interpretation.
    fn glyph(&mut self, glyph: Glyph, source: Source<'_>) -> Result<()>;

    /// Borrows the decoded mapping for sinks that consume it immediately.
    /// # Errors
    /// May abort interpretation.
    fn glyph_ref(&mut self, glyph: Glyph<&str>, source: Source<'_>) -> Result<()> {
        self.glyph(glyph.map_text(str::to_owned), source)
    }
}
#[derive(Clone, Copy, Default)]
struct Style {
    font: Option<usize>,
    size: f32,
    scale: f32,
    word: f32,
    spacing: f32,
    rise: f32,
    leading: f32,
    mode: u8,
}
#[derive(Clone, Copy)]
struct Position {
    line: Transform,
    text: Transform,
    active: bool,
}
impl Position {
    fn reset(active: bool) -> Self {
        Self {
            line: Transform::IDENTITY,
            text: Transform::IDENTITY,
            active,
        }
    }
    fn shift(&mut self, x: f32, y: f32) {
        self.line = Transform::translate(x, y).then(self.line);
        self.text = self.line;
    }
    fn advance(&mut self, x: f32) {
        self.text = Transform::translate(x, 0.).then(self.text);
    }
}
struct Interpreter<'a, 'f, S> {
    lines: fn(&mut S) -> Option<&mut Lines>,
    lossy: bool,
    style: Style,
    pos: Position,
    faces: &'f mut Faces<'a>,
    /// The page's fonts and their positions in `faces`.
    fonts: Vec<(&'a Dictionary<'a>, usize)>,
    entries: u32,
    glyphs: u32,
    bytes: usize,
}
impl<'a, S: Sink> Interpreter<'a, '_, S> {
    fn select(&mut self, ctx: Context<'a>, name: &[u8], size: f32) -> Result<()> {
        let d = ctx
            .resource(b"Font", name)
            .ok_or(invalid("unresolved font"))?
            .as_dict()?;
        let known = self.fonts.iter().find(|(key, _)| std::ptr::eq(*key, d));
        let position = if let Some(&(_, position)) = known {
            position
        } else {
            if self.fonts.len() >= 64 {
                return Err(Error::Limit("fonts"));
            }
            let position = self
                .faces
                .select(ctx.doc, d, &mut self.entries, self.lossy)?;
            self.fonts.push((d, position));
            position
        };
        self.style.font = Some(position);
        self.style.size = size;
        Ok(())
    }
    fn show(&mut self, ctx: Context<'a>, mut bytes: &[u8], sink: &mut S) -> Result<()> {
        let s = self.style;
        if !self.pos.active {
            return Err(invalid("text outside BT"));
        }
        let font = self.faces.get(s.font.ok_or(invalid("no font selected"))?);
        let t = self.pos.text;
        if let Some(lines) = (self.lines)(sink) {
            lines.set_font(font.base, s.size);
        }
        if let Some(lines) = (self.lines)(sink)
            && lines.active_actual.is_none()
            && !bytes.is_empty()
            && bytes.len() <= self.glyphs as usize
            && bytes.len() <= self.bytes
            && ctx.matrix.is_identity()
            && t.f.is_finite()
            && t == Transform::translate(t.e, t.f)
            && s.scale.to_bits() == 1f32.to_bits()
            && s.size.is_finite()
            && s.size > 0.
            && s.spacing == 0.
            && s.word == 0.
            && s.rise == 0.
            && let Some((last, advance)) = font.ascii_run(bytes, s.size, t.e)
            && let Ok(text) = std::str::from_utf8(bytes)
        {
            let mut matrix = Transform::new(s.size, 0., 0., s.size, t.e, t.f);
            lines.append(text, matrix, Point::new(last + advance, t.f));
            matrix.e = last;
            lines.previous = Some((matrix, Point::new(advance, 0.)));
            self.glyphs -= bytes.len() as u32;
            self.bytes -= bytes.len();
            self.pos.text.e = last + advance;
            return Ok(());
        }
        for _ in 0..bytes.len() {
            if bytes.is_empty() {
                break;
            }
            self.glyphs = self.glyphs.checked_sub(1).ok_or(Error::Limit("glyphs"))?;
            let symbol = if self.lossy {
                let (sym, fallback) = font.symbol_lossy(bytes);
                if fallback && let Some(lines) = (self.lines)(sink) {
                    lines.report.invalid_codes = lines.report.invalid_codes.saturating_add(1);
                }
                sym
            } else {
                font.symbol(bytes)?
            };
            let sym_text = symbol.text.as_str();
            let text_bytes = if sym_text.is_empty() && self.lossy {
                '\u{FFFD}'.len_utf8()
            } else {
                sym_text.len()
            };
            self.bytes = self
                .bytes
                .checked_sub(text_bytes)
                .ok_or(Error::Limit("text bytes"))?;
            let word = if symbol.len == 1 && symbol.code == 32 {
                s.word
            } else {
                0.
            };
            let dx = (symbol.width * s.size + s.spacing + word) * s.scale;
            let baseline = self.pos.text.then(ctx.matrix);
            let matrix =
                Transform::new(s.size * s.scale, 0., 0., s.size, 0., s.rise).then(baseline);
            let advance = baseline.apply_vector(Point::new(dx, 0.));
            if !matrix.is_finite() || !advance.is_finite() {
                return Err(invalid("text overflow"));
            }
            let glyph = Glyph {
                ctm: ctx.matrix,
                text: sym_text,
                matrix,
                advance,
                code: symbol.code,
                mode: s.mode,
                width: symbol.width,
            };
            sink.glyph_ref(
                glyph,
                Source {
                    base: font.base,
                    file: font.file,
                    gid: symbol.gid,
                    name: symbol.name,
                },
            )?;
            self.pos.advance(dx);
            debug_assert!((1..=4).contains(&symbol.len));
            bytes = &bytes[symbol.len as usize..];
        }
        Ok(())
    }
    fn show_operator(&mut self, ctx: Context<'a>, op: &Operation, sink: &mut S) -> Result<()> {
        let a = op.operands.as_slice();
        let kind = op.operator.as_slice();
        match kind {
            b"TJ" => {
                let [array] = a else {
                    return Err(invalid("TJ"));
                };
                for o in array.as_array()? {
                    if let Ok(v) = o.as_f64() {
                        self.pos
                            .advance(-v as f32 * self.style.size * self.style.scale / 1000.);
                    } else {
                        self.show(ctx, o.as_str()?, sink)?;
                    }
                }
            }
            b"Tj" | b"'" | b"\"" => {
                let text = if kind == b"\"" {
                    let [w, c, t] = a else {
                        return Err(invalid("quote"));
                    };
                    self.style.word = w.as_f64()? as f32;
                    self.style.spacing = c.as_f64()? as f32;
                    t
                } else {
                    let [t] = a else {
                        return Err(invalid("text operand"));
                    };
                    t
                };
                if kind != b"Tj" {
                    self.pos.shift(0., -self.style.leading);
                }
                self.show(ctx, text.as_str()?, sink)?;
            }
            _ => return Err(invalid("text operator")),
        }
        Ok(())
    }
    fn operator(&mut self, ctx: Context<'a>, op: &Operation, sink: &mut S) -> Result<()> {
        let a = op.operands.as_slice();
        let kind = op.operator.as_slice();
        let one = || numbers::<1>(a).map(|[v]| v);
        if !self.pos.active
            && matches!(
                kind,
                b"Tm" | b"T*" | b"Td" | b"TD" | b"TJ" | b"Tj" | b"'" | b"\""
            )
        {
            return Err(invalid("text outside BT"));
        }
        match kind {
            b"BT" => {
                if self.pos.active {
                    return Err(invalid("nested BT"));
                }
                self.pos = Position::reset(true);
            }
            b"ET" => {
                if !self.pos.active {
                    return Err(invalid("unmatched ET"));
                }
                self.pos.active = false;
            }
            b"Tf" => {
                let [name, size] = a else {
                    return Err(invalid("Tf"));
                };
                self.select(ctx, name.as_name()?, size.as_f64()? as f32)?;
            }
            b"Tm" => {
                self.pos.line = matrix(a)?;
                self.pos.text = self.pos.line;
            }
            b"Td" | b"TD" => {
                let [x, y] = numbers(a)?;
                if kind == b"TD" {
                    self.style.leading = -y;
                }
                self.pos.shift(x, y);
            }
            b"T*" => self.pos.shift(0., -self.style.leading),
            b"TL" => self.style.leading = one()?,
            b"Tz" => self.style.scale = one()? / 100.,
            b"Ts" => self.style.rise = one()?,
            b"Tw" => self.style.word = one()?,
            b"Tc" => self.style.spacing = one()?,
            b"Tr" => {
                let n = one()?;
                if !(0. ..=7.).contains(&n) || n.fract() != 0. {
                    return Err(invalid("Tr"));
                }
                self.style.mode = n as u8;
            }
            b"TJ" | b"Tj" | b"'" | b"\"" => self.show_operator(ctx, op, sink)?,
            b"gs" => {
                let name = a.first().ok_or(invalid("graphics state"))?.as_name()?;
                let d = ctx
                    .resource(b"ExtGState", name)
                    .ok_or(invalid("ExtGState"))?
                    .as_dict()?;
                if d.len() > 32 || d.has(b"Font") {
                    return Err(Error::Unsupported("graphics state font"));
                }
                sink.graphics(ctx, Event::Op(op))?;
            }
            b"BDC" if a.first().is_some_and(|o| o.as_name().ok() == Some(b"OC")) => {
                return Err(Error::Unsupported("optional content"));
            }
            b"BMC" => {
                if let Some(lines) = (self.lines)(sink)
                    && lines.actual_text
                {
                    let [tag] = a else {
                        return Err(invalid("BMC"));
                    };
                    tag.as_name()?;
                    lines.push_mark(None)?;
                } else {
                    sink.graphics(ctx, Event::Op(op))?;
                }
            }
            b"BDC" => {
                if let Some(lines) = (self.lines)(sink)
                    && lines.actual_text
                {
                    let [tag, props] = a else {
                        return Err(invalid("BDC"));
                    };
                    tag.as_name()?;
                    let dict = match props {
                        Object::Dictionary(d) => d,
                        Object::Name(name) => ctx
                            .resource(b"Properties", name)
                            .ok_or(invalid("marked content properties"))?
                            .as_dict()?,
                        _ => return Err(invalid("marked content properties")),
                    };
                    if dict.len() > MAX_MARK_PROPERTIES {
                        return Err(Error::Limit("marked content properties"));
                    }
                    let actual = if dict.has(b"ActualText") {
                        let raw = dict.get_deref(b"ActualText", ctx.doc)?.as_str()?;
                        if raw.len() > MAX_ACTUAL_TEXT_BYTES {
                            return Err(Error::Limit("ActualText"));
                        }
                        let decoded = decode_text_string(raw);
                        if decoded.had_errors {
                            return Err(invalid("ActualText"));
                        }
                        self.bytes = self
                            .bytes
                            .checked_sub(decoded.text.len())
                            .ok_or(Error::Limit("text bytes"))?;
                        Some(decoded.text)
                    } else {
                        None
                    };
                    lines.push_mark(actual)?;
                } else {
                    sink.graphics(ctx, Event::Op(op))?;
                }
            }
            b"EMC" => {
                if let Some(lines) = (self.lines)(sink)
                    && lines.actual_text
                {
                    lines.pop_mark()?;
                } else {
                    sink.graphics(ctx, Event::Op(op))?;
                }
            }
            _ => sink.graphics(ctx, Event::Op(op))?,
        }
        if !self.pos.text.is_finite() {
            return Err(invalid("text position overflow"));
        }
        Ok(())
    }
}
/// Runs the shared graphics and text interpreter.
/// # Errors
/// Rejects invalid state, unsupported fonts and excessive work.
pub fn interpret(page: &Page<'_>, sink: &mut impl Sink) -> Result<()> {
    run(page, &mut Faces::default(), sink, |_| None)
}
pub(crate) fn run<'a, S: Sink>(
    page: &Page<'a>,
    faces: &mut Faces<'a>,
    sink: &mut S,
    lines: fn(&mut S) -> Option<&mut Lines>,
) -> Result<()> {
    let lossy = (lines)(sink).is_some_and(|l| l.lossy);
    faces.start_page();
    let mut state = Interpreter {
        lines,
        lossy,
        style: Style {
            scale: 1.,
            ..Style::default()
        },
        pos: Position::reset(false),
        faces,
        fonts: Vec::with_capacity(8),
        entries: FONT_ENTRIES_MAX,
        glyphs: 250_000,
        bytes: 4 << 20,
    };
    let mut stack = Vec::with_capacity(32);
    page.walk(|ctx, event| {
        match event {
            Event::Save | Event::Begin(_) => {
                if stack.len() >= 256 {
                    return Err(Error::Limit("total stack depth"));
                }
                stack.push((state.style, state.pos));
                if matches!(event, Event::Begin(_)) {
                    state.pos = Position::reset(false);
                    if let Some(lines) = (state.lines)(sink)
                        && lines.actual_text
                    {
                        lines.enter_form();
                    }
                }
            }
            Event::Restore | Event::End => {
                let (style, pos) = stack.pop().ok_or(invalid("unbalanced graphics state"))?;
                state.style = style;
                if matches!(event, Event::End) {
                    if state.pos.active {
                        return Err(invalid("unterminated form text"));
                    }
                    if let Some(lines) = (state.lines)(sink)
                        && lines.actual_text
                    {
                        lines.leave_form()?;
                    }
                    state.pos = pos;
                }
            }
            Event::Op(op) => return state.operator(ctx, op, sink),
            Event::Image(_) => {}
        }
        sink.graphics(ctx, event)
    })?;
    if state.pos.active {
        return Err(invalid("unterminated text"));
    }
    if let Some(lines) = (state.lines)(sink)
        && lines.actual_text
    {
        lines.finish_marks()?;
    }
    debug_assert!(stack.is_empty());
    Ok(())
}
impl Sink for Vec<Glyph> {
    fn glyph(&mut self, glyph: Glyph, _: Source<'_>) -> Result<()> {
        if glyph.text.is_empty() {
            return Err(invalid("unmapped Unicode"));
        }
        self.push(glyph);
        Ok(())
    }
}
/// Returns glyphs in content order for a one-based page.
/// # Errors
/// Rejects unresolved character mappings and invalid content.
pub fn extract_page(doc: &Document<'_>, page: u32) -> Result<Vec<Glyph>> {
    let mut out = Vec::with_capacity(256);
    interpret(&Page::new(doc, page)?, &mut out)?;
    Ok(out)
}
/// Options for [`extract_text_with`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExtractOptions {
    /// Honour marked-content `/ActualText` replacement strings once per span.
    pub actual_text: bool,
}
/// Joins glyphs, inserting newlines for baseline changes and spaces for gaps.
/// # Errors
/// See [`extract_page`].
pub fn extract_text(doc: &Document<'_>, page: u32) -> Result<String> {
    extract_text_with(doc, page, ExtractOptions::default())
}
/// Joins glyphs using caller-selected extraction options.
///
/// When [`ExtractOptions::actual_text`] is `true`, marked-content sequences
/// (`BMC`, `BDC`, `EMC`) are bounded and balanced per content stream and form,
/// and `/ActualText` entries (from inline property dictionaries or `/Properties`
/// resources) replace the glyphs inside each span once per span. Unmapped glyphs
/// inside an active `/ActualText` span are permitted; glyphs outside remain
/// strict.
///
/// # Errors
/// Rejects unbalanced or over-nested marked content, malformed `/ActualText`
/// strings, unresolved character mappings outside `/ActualText` spans, invalid
/// content and exceeded limits.
pub fn extract_text_with(doc: &Document<'_>, page: u32, options: ExtractOptions) -> Result<String> {
    lines_text(&Page::new(doc, page)?, &mut Faces::default(), options)
}
pub(crate) fn lines_text<'a>(
    page: &Page<'a>,
    faces: &mut Faces<'a>,
    options: ExtractOptions,
) -> Result<String> {
    let mut lines = Lines {
        text: String::with_capacity(1024),
        previous: None,
        actual_text: options.actual_text,
        marks: Vec::new(),
        form_bases: Vec::new(),
        active_actual: None,
        spans_left: MAX_MARK_SPANS,
        items: None,
        lossy: false,
        report: ExtractReport::default(),
        current_font: None,
        current_font_name: String::new(),
        item_font: None,
    };
    run(page, faces, &mut lines, |l| Some(l))?;
    Ok(lines.text)
}
pub(crate) struct ActualSpan {
    text: String,
    emitted: bool,
    baseline: Option<Transform>,
}
pub(crate) struct Lines {
    pub(crate) text: String,
    pub(crate) previous: Option<(Transform, Point)>,
    pub(crate) actual_text: bool,
    pub(crate) marks: Vec<Option<ActualSpan>>,
    pub(crate) form_bases: Vec<usize>,
    pub(crate) active_actual: Option<usize>,
    pub(crate) spans_left: u32,
    pub(crate) items: Option<Vec<TextItem>>,
    pub(crate) lossy: bool,
    pub(crate) report: ExtractReport,
    pub(crate) current_font: Option<(usize, usize, u32)>,
    pub(crate) current_font_name: String,
    pub(crate) item_font: Option<(usize, usize, u32)>,
}
impl Sink for Lines {
    fn glyph(&mut self, g: Glyph, source: Source<'_>) -> Result<()> {
        self.glyph_ref(g.as_ref(), source)
    }
    fn glyph_ref(&mut self, g: Glyph<&str>, _: Source<'_>) -> Result<()> {
        let end = Point::new(g.matrix.e + g.advance.x, g.matrix.f + g.advance.y);
        if let Some(index) = self.active_actual {
            let advancing = g.advance.x != 0. || g.advance.y != 0.;
            let emitted_text = {
                let span = self
                    .marks
                    .get_mut(index)
                    .and_then(Option::as_mut)
                    .ok_or(invalid("marked content"))?;
                if span.emitted {
                    if advancing {
                        match span.baseline {
                            None => {
                                span.baseline = Some(g.matrix);
                                self.previous = Some((g.matrix, g.advance));
                                if let Some(items) = &mut self.items
                                    && let Some(item) = items.last_mut()
                                {
                                    update_item_width(item, end);
                                }
                            }
                            Some(base) if same_baseline(base, g.matrix) => {
                                self.previous = Some((g.matrix, g.advance));
                                if let Some(items) = &mut self.items
                                    && let Some(item) = items.last_mut()
                                {
                                    update_item_width(item, end);
                                }
                            }
                            Some(_) => {}
                        }
                    }
                    return Ok(());
                }
                span.emitted = true;
                self.report.actual_text_spans = self.report.actual_text_spans.saturating_add(1);
                let replacement = std::mem::take(&mut span.text);
                if replacement.is_empty() {
                    None
                } else {
                    if advancing {
                        span.baseline = Some(g.matrix);
                    }
                    Some(replacement)
                }
            };
            if let Some(replacement) = emitted_text {
                self.append(&replacement, g.matrix, end);
                self.previous = Some((g.matrix, g.advance));
            }
            return Ok(());
        }
        if g.text.is_empty() {
            if !self.lossy {
                return Err(invalid("unmapped Unicode"));
            }
            self.report.unmapped_glyphs = self.report.unmapped_glyphs.saturating_add(1);
            if self.report.unmapped_codes.len() < UNMAPPED_CODES_MAX
                && let Err(pos) = self.report.unmapped_codes.binary_search(&g.code)
            {
                self.report.unmapped_codes.insert(pos, g.code);
            }
            self.append("\u{FFFD}", g.matrix, end);
            self.previous = Some((g.matrix, g.advance));
            return Ok(());
        }
        self.append(g.text, g.matrix, end);
        self.previous = Some((g.matrix, g.advance));
        Ok(())
    }
}
fn same_baseline(base: Transform, matrix: Transform) -> bool {
    let dx = matrix.e - base.e;
    let dy = matrix.f - base.f;
    let em = if base.b == 0. {
        base.a.abs()
    } else {
        base.a.hypot(base.b)
    };
    let height = if base.c == 0. {
        base.d.abs()
    } else {
        base.c.hypot(base.d)
    };
    (dx * base.b - dy * base.a).abs() <= 0.25 * em * height
}
fn update_item_width(item: &mut TextItem, end: Point) {
    let t = item.transform;
    let dx = end.x - t.e;
    let dy = end.y - t.f;
    let em = if t.b == 0. { t.a.abs() } else { t.a.hypot(t.b) };
    if em > 0. {
        let proj = (dx * t.a + dy * t.b) / em;
        if proj.is_finite() {
            item.width = proj;
        }
    }
}
impl Lines {
    fn set_font(&mut self, base: &[u8], size: f32) {
        let key = (base.as_ptr() as usize, base.len(), size.to_bits());
        if self.current_font != Some(key) {
            self.current_font = Some(key);
            if self.items.is_some() {
                let mut name = String::from_utf8_lossy(base).into_owned();
                if name.len() > 256 {
                    let mut end = 256;
                    while !name.is_char_boundary(end) {
                        end -= 1;
                    }
                    name.truncate(end);
                }
                self.current_font_name = name;
            }
        }
    }
    fn enter_form(&mut self) {
        self.form_bases.push(self.marks.len());
    }
    fn leave_form(&mut self) -> Result<()> {
        let base = self.form_bases.pop().ok_or(invalid("unbalanced form"))?;
        if self.marks.len() != base {
            return Err(invalid("unterminated marked content"));
        }
        Ok(())
    }
    fn finish_marks(&self) -> Result<()> {
        if !self.marks.is_empty() {
            return Err(invalid("unterminated marked content"));
        }
        debug_assert_eq!(self.form_bases, [] as [usize; 0]);
        debug_assert!(self.active_actual.is_none());
        Ok(())
    }
    fn push_mark(&mut self, actual: Option<String>) -> Result<()> {
        self.spans_left = self
            .spans_left
            .checked_sub(1)
            .ok_or(Error::Limit("marked content"))?;
        if self.marks.len() >= MAX_MARK_DEPTH {
            return Err(Error::Limit("marked content depth"));
        }
        let frame = match actual {
            Some(text) if self.active_actual.is_none() => {
                self.active_actual = Some(self.marks.len());
                Some(ActualSpan {
                    text,
                    emitted: false,
                    baseline: None,
                })
            }
            _ => None,
        };
        self.marks.push(frame);
        Ok(())
    }
    fn pop_mark(&mut self) -> Result<()> {
        let base = self.form_bases.last().copied().unwrap_or(0);
        if self.marks.len() <= base {
            return Err(invalid("unmatched EMC"));
        }
        let popped = self.marks.pop().ok_or(invalid("unmatched EMC"))?;
        if let Some(span) = popped {
            debug_assert_eq!(self.active_actual, Some(self.marks.len()));
            self.active_actual = None;
            if !span.emitted && !span.text.is_empty() {
                self.report.actual_text_spans = self.report.actual_text_spans.saturating_add(1);
                self.text.push_str(&span.text);
                if let Some(items) = &mut self.items {
                    if let Some(last) = items.last_mut() {
                        last.text.push_str(&span.text);
                    } else {
                        items.push(TextItem {
                            text: span.text,
                            transform: Transform::IDENTITY,
                            width: 0.,
                            height: 0.,
                            has_eol: false,
                            font: self.current_font_name.clone(),
                        });
                        self.item_font = None;
                    }
                }
            }
        }
        Ok(())
    }
    fn append(&mut self, text: &str, matrix: Transform, end: Point) {
        let out = &mut self.text;
        let mut new_line = false;
        let mut added_space = false;
        let mut backward = false;
        if let Some((m, advance)) = self.previous {
            let dx = matrix.e - m.e - advance.x;
            let dy = matrix.f - m.f - advance.y;
            let em = if m.b == 0. { m.a.abs() } else { m.a.hypot(m.b) };
            let height = if m.c == 0. { m.d.abs() } else { m.c.hypot(m.d) };
            if (dx * m.b - dy * m.a).abs() > 0.5 * em * height {
                out.push('\n');
                new_line = true;
            } else {
                let along = dx * m.a + dy * m.b;
                if along > 0.2 * em * em && !out.ends_with(' ') && !text.starts_with(' ') {
                    out.push(' ');
                    added_space = true;
                } else if along < -0.2 * em * em {
                    backward = true;
                }
            }
        }
        out.push_str(text);
        if let Some(items) = &mut self.items {
            if new_line {
                if let Some(last) = items.last_mut() {
                    last.has_eol = true;
                }
            } else if added_space && let Some(last) = items.last_mut() {
                last.text.push(' ');
            }
            let transform_changed = items.last().is_some_and(|last| {
                let t = last.transform;
                t.a.to_bits() != matrix.a.to_bits()
                    || t.b.to_bits() != matrix.b.to_bits()
                    || t.c.to_bits() != matrix.c.to_bits()
                    || t.d.to_bits() != matrix.d.to_bits()
            });
            let need_new = new_line
                || backward
                || transform_changed
                || items.is_empty()
                || self.item_font != self.current_font;
            if need_new {
                let height = if matrix.c == 0. {
                    matrix.d.abs()
                } else {
                    matrix.c.hypot(matrix.d)
                };
                items.push(TextItem {
                    text: String::new(),
                    transform: matrix,
                    width: 0.,
                    height,
                    has_eol: false,
                    font: self.current_font_name.clone(),
                });
                self.item_font = self.current_font;
            }
            if let Some(item) = items.last_mut() {
                item.text.push_str(text);
                update_item_width(item, end);
            }
        }
    }
}
