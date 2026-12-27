//! Font catalog, styled run measurement, word wrapping, and deferred PDF drawing.
use crate::color::{BLACK, Rgb};
use crate::image::{CropRect, FillShape, GraphicPlacement, ImageTransform};
use pdfc_build::{Builder, Error, Font, Graphic, Result, StandardFont, TextLayout};
use pdfc_font::{Font as ParsedFace, Limits as FontLimits};
use pdfc_shape::{ParagraphOptions, shape_paragraph};
use std::collections::BTreeMap;

const MAX_REGISTERED_FONTS: usize = 32;
const MAX_FONT_BYTES: usize = 16 << 20;
const MAX_LINES_PER_PARA: usize = 4096;
const MAX_PARA_BYTES: usize = 65_535;
const MAX_SUBSET_GLYPHS: usize = 8192;
const MAX_DRAW_COMMANDS: usize = 500_000;

/// One registered font face in a [`Fonts`] catalog.
#[derive(Clone, Copy, Debug)]
pub struct FontEntry<'a> {
    /// Family name matched case-insensitively, or `""` for a default fallback face.
    pub family: &'a str,
    /// Whether this face represents bold weight.
    pub bold: bool,
    /// Whether this face represents italic/oblique style.
    pub italic: bool,
    /// Raw TrueType or OpenType font program bytes.
    pub data: &'a [u8],
}

/// Caller-supplied font faces used for styled or non-Latin OOXML text.
///
/// When empty (as in [`crate::convert`]), conversion uses the PDF standard 14
/// faces (Helvetica, Times, Courier and their bold/italic variants) restricted
/// to `WinAnsi`. Registering TrueType or OpenType faces enables accurate metrics,
/// complex script shaping via `pdfc-build`, and Unicode subsetting for scripts
/// outside `WinAnsi`.
#[derive(Clone, Debug, Default)]
pub struct Fonts<'a> {
    entries: Vec<FontEntry<'a>>,
}

impl<'a> Fonts<'a> {
    /// Creates an empty font catalog.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Registers a named font face and style variant.
    ///
    /// Family matching is ASCII case-insensitive. Pass `""` as `family` to
    /// register a fallback face for characters outside `WinAnsi`.
    #[must_use]
    pub fn add(mut self, family: &'a str, bold: bool, italic: bool, data: &'a [u8]) -> Self {
        self.entries.push(FontEntry {
            family,
            bold,
            italic,
            data,
        });
        self
    }

    /// Registers a regular fallback face for non-`WinAnsi` text.
    #[must_use]
    pub fn fallback(self, data: &'a [u8]) -> Self {
        self.add("", false, false, data)
    }

    /// Returns the registered font entries.
    #[must_use]
    pub fn entries(&self) -> &[FontEntry<'a>] {
        &self.entries
    }

    /// Returns `true` when no custom fonts are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Horizontal text alignment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Align {
    #[default]
    Left,
    Center,
    Right,
    Justify,
}

/// Resolved style of a single text run.
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RunStyle {
    pub family: Option<String>,
    pub size: f64,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub color: Rgb,
    pub highlight: Option<Rgb>,
}

impl Default for RunStyle {
    fn default() -> Self {
        Self {
            family: None,
            size: 11.0,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            color: BLACK,
            highlight: None,
        }
    }
}

/// Dynamic field kind attached to a run or wrapped segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FieldKind {
    Page,
}

/// One styled text run in a paragraph.
#[derive(Clone, Debug)]
pub(crate) struct StyledRun {
    pub text: String,
    pub style: RunStyle,
    pub field: Option<FieldKind>,
}

/// Font handle resolved by [`FontCatalog`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FontKey {
    Standard(StandardFont),
    Custom(usize),
}

struct ParsedEntry<'a> {
    family: &'a str,
    bold: bool,
    italic: bool,
    data: &'a [u8],
    face: ParsedFace<'a>,
}

/// Returns `true` if `text` contains a script handled by `pdfc_shape::shape_paragraph`
/// (Hebrew, Arabic, Devanagari, Bengali, Gujarati, Gurmukhi, or bidi isolates).
fn needs_complex_layout(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(
            c as u32,
            0x0590..=0x06FF
                | 0x0750..=0x077F
                | 0x08A0..=0x08FF
                | 0x0900..=0x0AFF
                | 0x2066..=0x2069
        )
    })
}

/// Parsed caller-supplied fonts plus standard-14 fallback resolution.
pub(crate) struct FontCatalog<'a> {
    entries: Vec<ParsedEntry<'a>>,
}

impl<'a> FontCatalog<'a> {
    pub(crate) fn parse(fonts: &'a Fonts<'a>) -> Result<Self> {
        if fonts.entries.len() > MAX_REGISTERED_FONTS {
            return Err(Error::Limit("registered fonts"));
        }
        let mut entries = Vec::with_capacity(fonts.entries.len());
        for entry in &fonts.entries {
            if entry.data.len() > MAX_FONT_BYTES {
                return Err(Error::Limit("font input"));
            }
            let face = ParsedFace::parse(
                entry.data,
                FontLimits {
                    max_input_bytes: MAX_FONT_BYTES,
                    max_decompressed_bytes: 32 << 20,
                    ..Default::default()
                },
            )
            .map_err(|_| Error::Unsupported("font format"))?;
            entries.push(ParsedEntry {
                family: entry.family,
                bold: entry.bold,
                italic: entry.italic,
                data: entry.data,
                face,
            });
        }
        Ok(Self { entries })
    }

    pub(crate) fn map_standard(family: Option<&str>, bold: bool, italic: bool) -> StandardFont {
        let fam = family.unwrap_or("").to_ascii_lowercase();
        if fam.contains("courier")
            || fam.contains("consolas")
            || fam.contains("mono")
            || fam.contains("menlo")
            || fam.contains("monaco")
        {
            match (bold, italic) {
                (false, false) => StandardFont::Courier,
                (true, false) => StandardFont::CourierBold,
                (false, true) => StandardFont::CourierOblique,
                (true, true) => StandardFont::CourierBoldOblique,
            }
        } else if fam.contains("times")
            || fam.contains("serif")
            || fam.contains("georgia")
            || fam.contains("cambria")
            || fam.contains("garamond")
            || fam.contains("palatino")
        {
            match (bold, italic) {
                (false, false) => StandardFont::TimesRoman,
                (true, false) => StandardFont::TimesBold,
                (false, true) => StandardFont::TimesItalic,
                (true, true) => StandardFont::TimesBoldItalic,
            }
        } else {
            match (bold, italic) {
                (false, false) => StandardFont::Helvetica,
                (true, false) => StandardFont::HelveticaBold,
                (false, true) => StandardFont::HelveticaOblique,
                (true, true) => StandardFont::HelveticaBoldOblique,
            }
        }
    }

    fn covers(&self, idx: usize, text: &str) -> bool {
        let face = &self.entries[idx].face;
        if needs_complex_layout(text) {
            return shape_paragraph(face, text, ParagraphOptions::default()).is_ok();
        }
        text.chars()
            .all(|ch| face.glyph_for_char(ch).is_some_and(|g| g.0 != 0))
    }

    /// Resolves a font for `text` with requested `family`, `bold`, and `italic`.
    pub(crate) fn resolve(
        &self,
        family: Option<&str>,
        bold: bool,
        italic: bool,
        text: &str,
    ) -> Result<FontKey> {
        // 1. Named custom font match (exact style first, then closest variant in family).
        // Default unspecified family maps to "Helvetica" so callers can override the default face.
        let req = family.filter(|s| !s.is_empty()).unwrap_or("Helvetica");
        {
            let mut best: Option<(u8, usize)> = None;
            for (idx, entry) in self.entries.iter().enumerate() {
                if !entry.family.is_empty() && entry.family.eq_ignore_ascii_case(req) {
                    if !self.covers(idx, text) {
                        continue;
                    }
                    let score = u8::from(entry.bold == bold) * 2 + u8::from(entry.italic == italic);
                    if best.is_none_or(|(s, _)| score > s) {
                        best = Some((score, idx));
                    }
                }
            }
            if let Some((_, idx)) = best {
                return Ok(FontKey::Custom(idx));
            }
        }

        // 2. Standard 14 font if every character fits WinAnsi.
        let std_face = Self::map_standard(family, bold, italic);
        if std_face.encode_checked(text).is_some() {
            return Ok(FontKey::Standard(std_face));
        }

        // 3. Fallback custom font (preferring explicit "" fallback, then any covering face).
        let mut best: Option<(u8, usize)> = None;
        for (idx, entry) in self.entries.iter().enumerate() {
            if !self.covers(idx, text) {
                continue;
            }
            let score = u8::from(entry.family.is_empty()) * 4
                + u8::from(entry.bold == bold) * 2
                + u8::from(entry.italic == italic);
            if best.is_none_or(|(s, _)| score > s) {
                best = Some((score, idx));
            }
        }
        if let Some((_, idx)) = best {
            return Ok(FontKey::Custom(idx));
        }

        Err(Error::Unsupported("standard font character"))
    }

    pub(crate) fn width(&self, key: FontKey, text: &str, size: f64) -> Result<f64> {
        if !size.is_finite() || size <= 0.0 || size > 14400.0 || text.len() > MAX_PARA_BYTES {
            return Err(Error::Limit("text size"));
        }
        match key {
            FontKey::Standard(face) => {
                let bytes = face
                    .encode_checked(text)
                    .ok_or(Error::Unsupported("standard font character"))?;
                Ok(face.text_width(&bytes, size))
            }
            FontKey::Custom(idx) => {
                let face = &self.entries[idx].face;
                if needs_complex_layout(text)
                    && let Ok(layout) = shape_paragraph(face, text, ParagraphOptions::default())
                {
                    let adv: i64 = layout.lines.iter().map(|l| l.advance).sum();
                    let upm = f64::from(face.units_per_em().max(1));
                    return Ok((adv as f64) * size / upm);
                }
                let mut units = 0.0_f64;
                for ch in text.chars() {
                    let gid = face
                        .glyph_for_char(ch)
                        .filter(|g| g.0 != 0)
                        .ok_or(Error::Unsupported("missing glyph"))?;
                    units += f64::from(face.pdf_width(gid));
                }
                Ok(units * size / 1000.0)
            }
        }
    }

    pub(crate) fn char_width(&self, key: FontKey, ch: char, size: f64) -> Result<f64> {
        let mut buf = [0u8; 4];
        self.width(key, ch.encode_utf8(&mut buf), size)
    }
}

/// One laid-out segment on a wrapped line.
#[derive(Clone, Debug)]
pub(crate) struct LineSegment {
    pub font: FontKey,
    pub size: f64,
    pub color: Rgb,
    pub underline: bool,
    pub strike: bool,
    pub highlight: Option<Rgb>,
    pub text: String,
    pub width: f64,
    pub field: Option<FieldKind>,
}

/// One wrapped visual line of mixed-style segments.
#[derive(Clone, Debug)]
pub(crate) struct WrappedLine {
    pub segments: Vec<LineSegment>,
    pub width: f64,
    pub max_size: f64,
}

enum WrapPiece {
    Newline {
        size: f64,
    },
    Token {
        font: FontKey,
        style: RunStyle,
        text: String,
        width: f64,
        is_space: bool,
        field: Option<FieldKind>,
    },
}

fn rgb_eq(a: Rgb, b: Rgb) -> bool {
    (a[0] - b[0]).abs() < 1e-6 && (a[1] - b[1]).abs() < 1e-6 && (a[2] - b[2]).abs() < 1e-6
}

fn opt_rgb_eq(a: Option<Rgb>, b: Option<Rgb>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => rgb_eq(x, y),
        _ => false,
    }
}

/// Wraps styled runs into measured lines.
///
/// Adjacent segments with identical styling on the same line are merged so
/// plain runs like `"A & "` + `"B"` emit a single `Tj` command.
pub(crate) fn wrap_runs(
    catalog: &FontCatalog<'_>,
    runs: &[StyledRun],
    default_size: f64,
    first_width: f64,
    cont_width: f64,
) -> Result<Vec<WrappedLine>> {
    if !(1.0..=14400.0).contains(&first_width) || !(1.0..=14400.0).contains(&cont_width) {
        return Err(Error::Limit("layout box"));
    }
    let total_bytes: usize = runs.iter().map(|r| r.text.len()).sum();
    if total_bytes > MAX_PARA_BYTES {
        return Err(Error::Limit("paragraph"));
    }

    let mut pieces = Vec::new();
    for run in runs {
        if !(0.5..=400.0).contains(&run.style.size) {
            return Err(Error::Limit("font size"));
        }
        for (line_idx, part) in run.text.split('\n').enumerate() {
            if line_idx > 0 {
                pieces.push(WrapPiece::Newline {
                    size: run.style.size,
                });
            }
            if part.is_empty() {
                continue;
            }
            let mut rest = part;
            while !rest.is_empty() {
                let first_is_space = rest.starts_with(' ');
                let split = if first_is_space {
                    1
                } else {
                    rest.find(' ').unwrap_or(rest.len())
                };
                let chunk = &rest[..split];
                rest = &rest[split..];
                let font = catalog.resolve(
                    run.style.family.as_deref(),
                    run.style.bold,
                    run.style.italic,
                    chunk,
                )?;
                let width = catalog.width(font, chunk, run.style.size)?;
                pieces.push(WrapPiece::Token {
                    font,
                    style: run.style.clone(),
                    text: chunk.to_owned(),
                    width,
                    is_space: first_is_space,
                    field: run.field,
                });
            }
        }
    }

    let mut lines: Vec<WrappedLine> = Vec::new();
    let mut cur_segs: Vec<LineSegment> = Vec::new();
    let mut cur_width = 0.0_f64;
    let mut cur_max_size = default_size;

    let push_seg = |segs: &mut Vec<LineSegment>,
                    font: FontKey,
                    style: &RunStyle,
                    text: &str,
                    width: f64,
                    field: Option<FieldKind>| {
        if field.is_none()
            && let Some(last) = segs.last_mut()
            && last.field.is_none()
            && last.font == font
            && (last.size - style.size).abs() < 1e-6
            && rgb_eq(last.color, style.color)
            && last.underline == style.underline
            && last.strike == style.strike
            && opt_rgb_eq(last.highlight, style.highlight)
        {
            last.text.push_str(text);
            last.width += width;
            return;
        }
        segs.push(LineSegment {
            font,
            size: style.size,
            color: style.color,
            underline: style.underline,
            strike: style.strike,
            highlight: style.highlight,
            text: text.to_owned(),
            width,
            field,
        });
    };

    let flush_line = |lines: &mut Vec<WrappedLine>,
                      segs: &mut Vec<LineSegment>,
                      width: &mut f64,
                      max_size: &mut f64|
     -> Result<()> {
        if lines.len() >= MAX_LINES_PER_PARA {
            return Err(Error::Limit("wrapped lines"));
        }
        lines.push(WrappedLine {
            segments: std::mem::take(segs),
            width: *width,
            max_size: *max_size,
        });
        *width = 0.0;
        *max_size = default_size;
        Ok(())
    };

    for piece in pieces {
        match piece {
            WrapPiece::Newline { size } => {
                cur_max_size = cur_max_size.max(size);
                flush_line(&mut lines, &mut cur_segs, &mut cur_width, &mut cur_max_size)?;
            }
            WrapPiece::Token {
                font,
                style,
                text,
                width,
                is_space,
                field,
            } => {
                let avail = if lines.is_empty() {
                    first_width
                } else {
                    cont_width
                };
                if is_space {
                    if cur_width + width > avail && !cur_segs.is_empty() {
                        flush_line(&mut lines, &mut cur_segs, &mut cur_width, &mut cur_max_size)?;
                    } else {
                        push_seg(&mut cur_segs, font, &style, &text, width, field);
                        cur_width += width;
                        cur_max_size = cur_max_size.max(style.size);
                    }
                    continue;
                }

                if cur_width + width <= avail {
                    push_seg(&mut cur_segs, font, &style, &text, width, field);
                    cur_width += width;
                    cur_max_size = cur_max_size.max(style.size);
                    continue;
                }

                if !cur_segs.is_empty() {
                    trim_trailing_space(&mut cur_segs, &mut cur_width, catalog)?;
                    flush_line(&mut lines, &mut cur_segs, &mut cur_width, &mut cur_max_size)?;
                }

                let fresh_avail = if lines.is_empty() {
                    first_width
                } else {
                    cont_width
                };
                if width <= fresh_avail {
                    push_seg(&mut cur_segs, font, &style, &text, width, field);
                    cur_width += width;
                    cur_max_size = cur_max_size.max(style.size);
                } else {
                    let mut buf = String::new();
                    let mut buf_w = 0.0_f64;
                    for ch in text.chars() {
                        let cw = catalog.char_width(font, ch, style.size)?;
                        let cur_avail = if lines.is_empty() {
                            first_width
                        } else {
                            cont_width
                        };
                        if cw > cur_avail {
                            return Err(Error::Unsupported("narrow text box"));
                        }
                        if cur_width + buf_w + cw > cur_avail
                            && (!buf.is_empty() || !cur_segs.is_empty())
                        {
                            if !buf.is_empty() {
                                push_seg(&mut cur_segs, font, &style, &buf, buf_w, field);
                                cur_width += buf_w;
                                cur_max_size = cur_max_size.max(style.size);
                                buf.clear();
                                buf_w = 0.0;
                            }
                            flush_line(
                                &mut lines,
                                &mut cur_segs,
                                &mut cur_width,
                                &mut cur_max_size,
                            )?;
                        }
                        buf.push(ch);
                        buf_w += cw;
                    }
                    if !buf.is_empty() {
                        push_seg(&mut cur_segs, font, &style, &buf, buf_w, field);
                        cur_width += buf_w;
                        cur_max_size = cur_max_size.max(style.size);
                    }
                }
            }
        }
    }

    flush_line(&mut lines, &mut cur_segs, &mut cur_width, &mut cur_max_size)?;
    Ok(lines)
}

fn trim_trailing_space(
    segs: &mut Vec<LineSegment>,
    width: &mut f64,
    catalog: &FontCatalog<'_>,
) -> Result<()> {
    while let Some(last) = segs.last_mut() {
        if last.text.ends_with(' ') {
            last.text.pop();
            let sw = catalog.char_width(last.font, ' ', last.size)?;
            last.width = (last.width - sw).max(0.0);
            *width = (*width - sw).max(0.0);
            if last.text.is_empty() {
                segs.pop();
            }
        } else {
            break;
        }
    }
    Ok(())
}

enum DrawCmd {
    Line {
        p1: [f64; 2],
        p2: [f64; 2],
        width: f64,
        color: Rgb,
    },
    Rect {
        rect: [f64; 4],
        color: Rgb,
        fill: bool,
    },
    Graphic {
        idx: usize,
        placement: GraphicPlacement,
    },
    Text {
        font: FontKey,
        size: f64,
        pos: [f64; 2],
        color: Rgb,
        text: String,
    },
    ShapedText {
        font_idx: usize,
        size: f64,
        pos: [f64; 2],
        color: Rgb,
        text: String,
    },
}

fn inline_image_placement([x, y, w, h]: [f64; 4], crop: CropRect) -> GraphicPlacement {
    if crop.is_empty() {
        return GraphicPlacement::Plain([x, y, w, h]);
    }
    let vis_w = 1.0 - crop.left - crop.right;
    let vis_h = 1.0 - crop.top - crop.bottom;
    let su = w / vis_w;
    let sv = h / vis_h;
    let matrix = [su, 0.0, 0.0, sv, x - crop.left * su, y - crop.bottom * sv];
    GraphicPlacement::Transformed {
        matrix,
        clip: Some([crop.left, crop.bottom, vis_w, vis_h]),
    }
}

struct PageBuf {
    width: f64,
    height: f64,
    bg_cmds: Vec<DrawCmd>,
    cmds: Vec<DrawCmd>,
}

/// Deferred multi-page PDF canvas that collects custom-font repertoires and flushes
/// all pages cleanly into [`pdfc_build::Builder`].
pub(crate) struct Canvas<'a> {
    pub catalog: FontCatalog<'a>,
    pdf: Builder,
    pages: Vec<PageBuf>,
    graphics: Vec<Graphic>,
    /// Per-custom-font map from `gid -> canonical char` to avoid aliased-glyph errors.
    repertoires: Vec<BTreeMap<u16, char>>,
    /// Per-custom-font char remapping when a duplicate char aliases an existing GID (e.g. NBSP -> ' ').
    char_aliases: Vec<BTreeMap<char, char>>,
    max_pages: usize,
    max_image_pixels: u64,
    pixel_budget: u64,
    cmd_count: usize,
}

impl<'a> Canvas<'a> {
    pub(crate) fn new(
        fonts: &'a Fonts<'a>,
        max_pages: usize,
        max_image_pixels: u64,
    ) -> Result<Self> {
        let catalog = FontCatalog::parse(fonts)?;
        let n = catalog.entries.len();
        let pixel_budget = max_image_pixels.saturating_mul(8).min(128_000_000);
        Ok(Self {
            catalog,
            pdf: Builder::new(),
            pages: Vec::new(),
            graphics: Vec::new(),
            repertoires: vec![BTreeMap::new(); n],
            char_aliases: vec![BTreeMap::new(); n],
            max_pages: max_pages.min(10_000),
            max_image_pixels,
            pixel_budget,
            cmd_count: 0,
        })
    }

    pub(crate) fn add_page(&mut self, w: f64, h: f64) -> Result<usize> {
        if self.pages.len() >= self.max_pages {
            return Err(Error::Limit("pages"));
        }
        if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 || w > 14400.0 || h > 14400.0 {
            return Err(Error::Invalid("page dimensions".into()));
        }
        let idx = self.pages.len();
        self.pages.push(PageBuf {
            width: w,
            height: h,
            bg_cmds: Vec::new(),
            cmds: Vec::new(),
        });
        Ok(idx)
    }

    fn push_cmd(&mut self, page: usize, cmd: DrawCmd) -> Result<()> {
        if self.cmd_count >= MAX_DRAW_COMMANDS {
            return Err(Error::Limit("drawing commands"));
        }
        let p = self
            .pages
            .get_mut(page)
            .ok_or_else(|| Error::Invalid("page index".into()))?;
        p.cmds.push(cmd);
        self.cmd_count += 1;
        Ok(())
    }

    fn push_bg_cmd(&mut self, page: usize, cmd: DrawCmd) -> Result<()> {
        if self.cmd_count >= MAX_DRAW_COMMANDS {
            return Err(Error::Limit("drawing commands"));
        }
        let p = self
            .pages
            .get_mut(page)
            .ok_or_else(|| Error::Invalid("page index".into()))?;
        p.bg_cmds.push(cmd);
        self.cmd_count += 1;
        Ok(())
    }

    pub(crate) fn line(
        &mut self,
        page: usize,
        p1: [f64; 2],
        p2: [f64; 2],
        width: f64,
        color: Rgb,
    ) -> Result<()> {
        self.push_cmd(
            page,
            DrawCmd::Line {
                p1,
                p2,
                width,
                color,
            },
        )
    }

    pub(crate) fn rect(
        &mut self,
        page: usize,
        rect: [f64; 4],
        color: Rgb,
        fill: bool,
    ) -> Result<()> {
        self.push_cmd(page, DrawCmd::Rect { rect, color, fill })
    }

    /// Strokes a rectangle with an explicit border thickness using four lines.
    pub(crate) fn stroke_rect(
        &mut self,
        page: usize,
        [x, y, w, h]: [f64; 4],
        width: f64,
        color: Rgb,
    ) -> Result<()> {
        if width <= 0.0 {
            return Ok(());
        }
        self.line(page, [x, y], [x + w, y], width, color)?;
        self.line(page, [x + w, y], [x + w, y + h], width, color)?;
        self.line(page, [x + w, y + h], [x, y + h], width, color)?;
        self.line(page, [x, y + h], [x, y], width, color)
    }

    pub(crate) fn embed_transformed_image(
        &mut self,
        data: &[u8],
        slide_rect: [f64; 4],
        slide_height: f64,
        transform: ImageTransform,
    ) -> Result<(usize, GraphicPlacement)> {
        let (graphic, placement) = crate::image::embed_transformed_image(
            &mut self.pdf,
            data,
            slide_rect,
            slide_height,
            transform,
            self.max_image_pixels,
            &mut self.pixel_budget,
        )?;
        let idx = self.graphics.len();
        self.graphics.push(graphic);
        Ok((idx, placement))
    }

    /// Embeds an inline image (for DOCX) with optional `srcRect` crop, returning its graphic handle.
    pub(crate) fn embed_inline_image(&mut self, data: &[u8]) -> Result<usize> {
        let (graphic, _) = crate::image::embed_transformed_image(
            &mut self.pdf,
            data,
            [0.0, 0.0, 1.0, 1.0],
            1.0,
            ImageTransform::default(),
            self.max_image_pixels,
            &mut self.pixel_budget,
        )?;
        let idx = self.graphics.len();
        self.graphics.push(graphic);
        Ok(idx)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn embed_filled_shape(
        &mut self,
        bounds_pdf: [f64; 4],
        center_pdf: [f64; 2],
        local_size: [f64; 2],
        rot_ccw_rad: f64,
        shape: FillShape<'_>,
        fill: Rgb,
    ) -> Result<usize> {
        let graphic = crate::image::embed_filled_shape(
            &mut self.pdf,
            bounds_pdf,
            center_pdf,
            local_size,
            rot_ccw_rad,
            shape,
            fill,
            self.max_image_pixels,
            &mut self.pixel_budget,
        )?;
        let idx = self.graphics.len();
        self.graphics.push(graphic);
        Ok(idx)
    }

    pub(crate) fn draw_graphic_placed(
        &mut self,
        page: usize,
        idx: usize,
        placement: GraphicPlacement,
    ) -> Result<()> {
        self.push_cmd(page, DrawCmd::Graphic { idx, placement })
    }

    pub(crate) fn draw_graphic(&mut self, page: usize, idx: usize, rect: [f64; 4]) -> Result<()> {
        self.draw_graphic_placed(page, idx, GraphicPlacement::Plain(rect))
    }

    /// Draws an inline image at PDF `[x, y, w, h]` with optional `CropRect`.
    pub(crate) fn draw_inline_image(
        &mut self,
        page: usize,
        idx: usize,
        rect: [f64; 4],
        crop: CropRect,
    ) -> Result<()> {
        let placement = inline_image_placement(rect, crop);
        self.draw_graphic_placed(page, idx, placement)
    }

    /// Draws an image behind all foreground content on `page`.
    pub(crate) fn draw_inline_image_behind(
        &mut self,
        page: usize,
        idx: usize,
        rect: [f64; 4],
        crop: CropRect,
    ) -> Result<()> {
        let placement = inline_image_placement(rect, crop);
        self.push_bg_cmd(page, DrawCmd::Graphic { idx, placement })
    }

    pub(crate) fn text(
        &mut self,
        page: usize,
        font: FontKey,
        size: f64,
        pos: [f64; 2],
        color: Rgb,
        text: &str,
    ) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        if let FontKey::Custom(idx) = font
            && needs_complex_layout(text)
        {
            return self.push_cmd(
                page,
                DrawCmd::ShapedText {
                    font_idx: idx,
                    size,
                    pos,
                    color,
                    text: text.to_owned(),
                },
            );
        }
        let emitted = match font {
            FontKey::Standard(_) => text.to_owned(),
            FontKey::Custom(idx) => {
                let face = &self.catalog.entries[idx].face;
                let rep = &mut self.repertoires[idx];
                let aliases = &mut self.char_aliases[idx];
                let mut out = String::with_capacity(text.len());
                for ch in text.chars() {
                    let gid = face
                        .glyph_for_char(ch)
                        .filter(|g| g.0 != 0)
                        .ok_or(Error::Unsupported("missing glyph"))?
                        .0;
                    if let Some(&existing) = rep.get(&gid) {
                        if existing == ch {
                            out.push(ch);
                        } else if ch.is_whitespace() && existing.is_whitespace() {
                            aliases.insert(ch, existing);
                            out.push(existing);
                        } else {
                            return Err(Error::Unsupported("aliased glyphs"));
                        }
                    } else {
                        if rep.len() >= MAX_SUBSET_GLYPHS {
                            return Err(Error::Limit("font repertoire"));
                        }
                        rep.insert(gid, ch);
                        out.push(ch);
                    }
                }
                out
            }
        };
        self.push_cmd(
            page,
            DrawCmd::Text {
                font,
                size,
                pos,
                color,
                text: emitted,
            },
        )
    }

    /// Draws one wrapped line at `(x, baseline_y)` within `avail_width` using `align`.
    pub(crate) fn draw_wrapped_line(
        &mut self,
        page: usize,
        line: &WrappedLine,
        x: f64,
        baseline_y: f64,
        avail_width: f64,
        align: Align,
    ) -> Result<()> {
        self.draw_wrapped_line_with_page(page, line, x, baseline_y, avail_width, align, None)
    }

    /// Draws one wrapped line, substituting `FieldKind::Page` segments with `page_num` when given.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_wrapped_line_with_page(
        &mut self,
        page: usize,
        line: &WrappedLine,
        x: f64,
        baseline_y: f64,
        avail_width: f64,
        align: Align,
        page_num: Option<u32>,
    ) -> Result<()> {
        if line.segments.is_empty() {
            return Ok(());
        }
        let page_str = page_num.map(|n| n.to_string());
        let has_page_field = page_str.is_some()
            && line
                .segments
                .iter()
                .any(|s| s.field == Some(FieldKind::Page));
        let eff_line_width = if has_page_field {
            let mut w = 0.0_f64;
            for seg in &line.segments {
                if seg.field == Some(FieldKind::Page)
                    && let Some(ps) = page_str.as_deref()
                {
                    w += self.catalog.width(seg.font, ps, seg.size)?;
                } else {
                    w += seg.width;
                }
            }
            w
        } else {
            line.width
        };
        let extra = (avail_width - eff_line_width).max(0.0);
        let mut cursor_x = match align {
            Align::Left | Align::Justify => x,
            Align::Center => x + extra * 0.5,
            Align::Right => x + extra,
        };
        for seg in &line.segments {
            let (seg_text, seg_width) = if seg.field == Some(FieldKind::Page)
                && let Some(ps) = page_str.as_deref()
            {
                (ps, self.catalog.width(seg.font, ps, seg.size)?)
            } else {
                (seg.text.as_str(), seg.width)
            };
            if let Some(bg) = seg.highlight {
                self.rect(
                    page,
                    [
                        cursor_x,
                        baseline_y - seg.size * 0.2,
                        seg_width,
                        seg.size * 1.1,
                    ],
                    bg,
                    true,
                )?;
            }
            if !seg_text.is_empty() {
                self.text(
                    page,
                    seg.font,
                    seg.size,
                    [cursor_x, baseline_y],
                    seg.color,
                    seg_text,
                )?;
            }
            let rule_w = (seg.size * 0.06).max(0.5);
            if seg.underline {
                let uy = baseline_y - seg.size * 0.12;
                self.line(
                    page,
                    [cursor_x, uy],
                    [cursor_x + seg_width, uy],
                    rule_w,
                    seg.color,
                )?;
            }
            if seg.strike {
                let sy = baseline_y + seg.size * 0.30;
                self.line(
                    page,
                    [cursor_x, sy],
                    [cursor_x + seg_width, sy],
                    rule_w,
                    seg.color,
                )?;
            }
            cursor_x += seg_width;
        }
        Ok(())
    }

    /// Embeds all used custom fonts once, replays all pages into `Builder`, and serializes the PDF.
    pub(crate) fn finish(mut self) -> Result<Vec<u8>> {
        if self.pages.is_empty() {
            return Err(Error::Invalid("no pages".into()));
        }
        let mut embedded: Vec<Option<Font>> = Vec::with_capacity(self.catalog.entries.len());
        for (idx, entry) in self.catalog.entries.iter().enumerate() {
            if self.repertoires[idx].is_empty() {
                embedded.push(None);
            } else {
                let rep: String = self.repertoires[idx].values().copied().collect();
                embedded.push(Some(self.pdf.embed_font(entry.data, &rep)?));
            }
        }
        for page_buf in self.pages {
            let page = self.pdf.add_page(page_buf.width, page_buf.height)?;
            for cmd in page_buf.bg_cmds.into_iter().chain(page_buf.cmds) {
                match cmd {
                    DrawCmd::Line {
                        p1,
                        p2,
                        width,
                        color,
                    } => self.pdf.line(page, p1, p2, width, color)?,
                    DrawCmd::Rect { rect, color, fill } => {
                        self.pdf.rectangle(page, rect, color, fill)?;
                    }
                    DrawCmd::Graphic { idx, placement } => {
                        let graphic = &self.graphics[idx];
                        match placement {
                            GraphicPlacement::Plain(rect) => {
                                self.pdf.graphic(page, graphic, rect)?;
                            }
                            GraphicPlacement::Transformed { matrix, clip } => {
                                self.pdf.graphic_transformed(page, graphic, matrix, clip)?;
                            }
                        }
                    }
                    DrawCmd::Text {
                        font,
                        size,
                        pos,
                        color,
                        text,
                    } => match font {
                        FontKey::Standard(face) => {
                            let f = Font::from(face);
                            self.pdf.text(page, &f, size, pos, color, &text)?;
                        }
                        FontKey::Custom(idx) => {
                            let f = embedded[idx]
                                .as_ref()
                                .ok_or_else(|| Error::Invalid("missing embedded font".into()))?;
                            self.pdf.text(page, f, size, pos, color, &text)?;
                        }
                    },
                    DrawCmd::ShapedText {
                        font_idx,
                        size,
                        pos,
                        color,
                        text,
                    } => {
                        let face = &self.catalog.entries[font_idx].face;
                        let layout = shape_paragraph(face, &text, ParagraphOptions::default())
                            .map_err(|_| Error::Unsupported("complex text layout"))?;
                        if let Some(line) = layout.lines.first() {
                            let tl = TextLayout::from_line(&text, line);
                            self.pdf.draw_layout(page, face, tl, pos, size, color)?;
                        }
                    }
                }
            }
        }
        self.pdf.save()
    }
}
