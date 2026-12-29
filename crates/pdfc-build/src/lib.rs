//! PDF creation and overlays. Coordinates are points from the lower left.
//! Page indices are zero based. Resources belong to the builder that created them.
mod fonts;
mod forms;
mod html;
pub use html::{HTML_BLOCK_LINKS_MAX, TaggedHtml, html_to_pdf, html_to_tagged_pdf, wrap};
mod images;
mod ocr;
mod tags;
pub use fonts::{Font, TextLayout};
pub use forms::{
    ATTACHMENT_BYTES_MAX, Annotation, FIELD_NAME_BYTES_MAX, FIELD_OPTIONS_MAX,
    FIELD_VALUE_BYTES_MAX, FIELDS_MAX, Field, FieldKind, MARKUP_AREAS_MAX,
};
pub use ocr::{OCR_WORD_BYTES_MAX, OCR_WORDS_MAX, OcrLayerReport};
use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream};
pub use pdfc_ops::{OpsError as Error, OpsResult as Result, metadata, std14::StandardFont};
use pdfc_ops::{doc, xobject};
use std::sync::Arc;
use std::{collections::HashMap, fmt::Write};
pub use tags::{
    Artifact, CELL_SPAN_MAX, LinkTarget, ListNumbering, PAGE_MARKS_MAX, Role, Scope, TAG_DEPTH_MAX,
    TAG_TEXT_BYTES_MAX, TAGS_MAX, Tag, UaPart,
};

/// Normalized red, green and blue.
pub type Color = [f64; 3];

/// PDF text rendering modes that paint or hide glyphs (clip modes are not offered).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RenderMode {
    /// Fill text (`0 Tr`).
    #[default]
    Fill = 0,
    /// Stroke text (`1 Tr`).
    Stroke = 1,
    /// Fill, then stroke text (`2 Tr`).
    FillStroke = 2,
    /// Neither fill nor stroke text (`3 Tr`); searchable and selectable without painting.
    Invisible = 3,
}

/// Per-call text state for [`Builder::text_with`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextOptions {
    /// Rendering mode (`Tr`).
    pub mode: RenderMode,
    /// Horizontal scaling in percent (`Tz`), `1.0..=1000.0`. Default `100.0`.
    pub horizontal_scale: f64,
}

impl Default for TextOptions {
    fn default() -> Self {
        Self {
            mode: RenderMode::Fill,
            horizontal_scale: 100.0,
        }
    }
}

/// Appends `bytes` as a PDF hexadecimal string (`<...>`).
fn push_hex(out: &mut String, bytes: &[u8]) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    out.push('<');
    for &byte in bytes {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 15)]));
    }
    out.push('>');
}
/// A reusable image or page form.
#[derive(Clone, Debug)]
pub struct Graphic {
    owner: Arc<()>,
    id: ObjectId,
    size: [f64; 2],
}
#[derive(Clone, Copy)]
struct TextRun {
    page: ObjectId,
    font: ObjectId,
    size: u64,
    color: [u64; 3],
    position: [i32; 2],
    header_cost: usize,
}

fn integer_len(value: i32) -> usize {
    usize::from(value < 0) + value.unsigned_abs().checked_ilog10().unwrap_or(0) as usize + 1
}

struct Page {
    id: ObjectId,
    pending: String,
    shaped: Vec<fonts::ShapedSubset>,
    operands_left: usize,
    marks: tags::Marks,
}

impl Page {
    fn new(id: ObjectId) -> Self {
        Self {
            id,
            pending: String::new(),
            shaped: Vec::new(),
            // Match pdfc-content's object budget for commands generated here.
            operands_left: 500_000,
            marks: tags::Marks::default(),
        }
    }

    fn after_operands(&self, count: usize) -> Result<usize> {
        self.operands_left
            .checked_sub(count)
            .ok_or(Error::Limit("operand objects"))
    }
}

/// A document with buffered page overlays.
pub struct Builder {
    owner: Arc<()>,
    pdf: Document<'static>,
    pages: Vec<Page>,
    standard: [Option<ObjectId>; 14],
    text_prefix: String,
    text_delta: Option<[i32; 2]>,
    last_text: Option<TextRun>,
    resources: HashMap<(ObjectId, ObjectId), String>,
    remaining: usize,
    /// Set while the document is being tagged.
    tags: Option<Box<tags::Tags>>,
}

fn valid(values: &[f64]) -> Result<()> {
    if values.iter().all(|x| x.abs() <= 1e6) {
        Ok(())
    } else {
        Err(Error::Invalid("coordinate outside range".into()))
    }
}
fn validate_color([r, g, b]: Color) -> Result<()> {
    if ![r, g, b].iter().all(|x| (0.0..=1.).contains(x)) {
        return Err(Error::Invalid("invalid colour".into()));
    }
    Ok(())
}
fn paint([r, g, b]: Color, stroke: bool) -> Result<String> {
    validate_color([r, g, b])?;
    let op = if stroke { "RG" } else { "rg" };
    Ok(format!("{r:.5} {g:.5} {b:.5} {op}"))
}

impl Default for Builder {
    fn default() -> Self {
        Self::new()
    }
}
impl Builder {
    /// Starts an empty PDF.
    #[must_use]
    pub fn new() -> Self {
        let mut pdf = Document::with_version("1.7");
        let root = pdf.add_object(Dictionary::from_iter([
            ("Type", Object::name("Pages")),
            ("Kids", Object::Array(vec![])),
            ("Count", 0.into()),
        ]));
        let catalog = pdf.add_object(Dictionary::from_iter([
            ("Type", Object::name("Catalog")),
            ("Pages", root.into()),
        ]));
        pdf.trailer.set("Root", catalog);
        Self {
            pdf,
            pages: vec![],
            owner: Arc::new(()),
            standard: [None; 14],
            text_prefix: String::new(),
            text_delta: None,
            last_text: None,
            resources: HashMap::new(),
            remaining: 128 << 20,
            tags: None,
        }
    }
    /// Opens a PDF for editing.
    /// # Errors
    /// Rejects encrypted, oversized or invalid documents.
    pub fn load(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > 64 << 20 {
            return Err(Error::Limit("PDF input"));
        }
        let pdf = doc::open_bounded(bytes)?;
        let pages = pdf.page_ids();
        debug_assert!(!pages.is_empty() && pages.len() <= 10000);
        Ok(Self {
            pdf: pdf.into_owned(),
            pages: pages.into_iter().map(Page::new).collect(),
            ..Self::new()
        })
    }
    fn charge(&mut self, n: usize) -> Result<()> {
        self.remaining = self
            .remaining
            .checked_sub(n)
            .ok_or(Error::Limit("document budget"))?;
        Ok(())
    }
    fn page(&self, i: usize) -> Result<ObjectId> {
        self.pages
            .get(i)
            .map(|page| page.id)
            .ok_or_else(|| Error::Invalid("page index".into()))
    }
    fn append(&mut self, id: ObjectId) -> Result<usize> {
        let i = self.pages.len();
        if i >= 10000 {
            return Err(Error::Limit("pages"));
        }
        let root = self.pdf.catalog()?.get(b"Pages")?.as_reference()?;
        self.pdf.get_dictionary_mut(id)?.set("Parent", root);
        let tree = self.pdf.get_dictionary_mut(root)?;
        tree.get_mut(b"Kids")?.as_array_mut()?.push(id.into());
        tree.set("Count", i + 1);
        self.pages.push(Page::new(id));
        Ok(i)
    }
    /// Adds a blank page.
    /// # Errors
    /// Rejects invalid sizes or a full page tree.
    pub fn add_page(&mut self, w: f64, h: f64) -> Result<usize> {
        valid(&[w, h])?;
        if w <= 0. || h <= 0. {
            return Err(Error::Invalid("page dimensions".into()));
        }
        self.charge(2048)?;
        let media = Object::Array(vec![0.into(), 0.into(), w.into(), h.into()]);
        let id = self.pdf.add_object(Dictionary::from_iter([
            ("Type", Object::name("Page")),
            ("Resources", Dictionary::new().into()),
            ("Rotate", 0.into()),
            ("CropBox", media.clone()),
            ("MediaBox", media),
        ]));
        self.append(id)
    }
    fn import(&mut self, bytes: &[u8], index: usize) -> Result<ObjectId> {
        self.refuse_when_tagging("copied pages in a tagged document")?;
        self.charge(bytes.len().saturating_add(65536))?;
        let source = doc::open_bounded(bytes)?;
        if self.pdf.objects.len() + source.objects.len() > 150_000 {
            return Err(Error::Limit("import objects"));
        }
        self.charge(doc::rewrite_cost(&source)?)?;
        xobject::import_page(&mut self.pdf, &source, index)
    }
    /// Appends a copy of a source page.
    /// # Errors
    /// Rejects invalid sources, indices or exhausted limits.
    pub fn copy_page(&mut self, bytes: &[u8], index: usize) -> Result<usize> {
        let id = self.import(bytes, index)?;
        self.append(id)
    }
    /// Captures the visible page as a reusable form.
    /// # Errors
    /// Rejects invalid sources, indices or dimensions.
    pub fn embed_page(&mut self, bytes: &[u8], index: usize) -> Result<Graphic> {
        let id = self.import(bytes, index)?;
        let page = self.pdf.get_dictionary(id)?;
        if page.has(b"Group") || page.has(b"UserUnit") {
            return Err(Error::Unsupported("page group or nonstandard units"));
        }
        let form = xobject::page_to_form_bounded(&mut self.pdf, id, &mut self.remaining)?;
        let size = [form.width_pt, form.height_pt];
        valid(&size)?;
        if size.iter().any(|&v| v <= 0.) {
            return Err(Error::Invalid("empty page".into()));
        }
        Ok(Graphic {
            owner: self.owner.clone(),
            id: form.id,
            size,
        })
    }
    /// Sets clockwise rotation in degrees.
    /// # Errors
    /// Requires a known page and a multiple of 90.
    pub fn rotate(&mut self, i: usize, degrees: i32) -> Result<()> {
        if degrees % 90 != 0 {
            return Err(Error::Invalid("rotation".into()));
        }
        let id = self.page(i)?;
        self.pdf
            .get_dictionary_mut(id)?
            .set("Rotate", degrees.rem_euclid(360));
        Ok(())
    }
    /// Declares PDF 2.0 for the document, before its first page. The saved
    /// file then follows the 2.0 rules: a file identifier in the trailer,
    /// metadata as XMP with only the dates left in the Info dictionary,
    /// UTF-8 text strings, and standard fonts with widths and a descriptor.
    /// Tagging as PDF/UA-2 declares PDF 2.0 by itself.
    /// # Errors
    /// Rejects a document that already has pages.
    /// # Examples
    /// ```
    /// let mut builder = pdfc_build::Builder::new();
    /// builder.pdf20().unwrap();
    /// builder.add_page(200., 200.).unwrap();
    /// let bytes = builder.save().unwrap();
    /// assert!(bytes.starts_with(b"%PDF-2.0"));
    /// ```
    pub fn pdf20(&mut self) -> Result<()> {
        if !self.pages.is_empty() {
            return Err(Error::Invalid(
                "PDF 2.0 is declared before the first page".into(),
            ));
        }
        self.pdf.set_version("2.0")?;
        Ok(())
    }
    /// Sets an Info field. In a PDF 2.0 document the value is saved as XMP
    /// metadata, which replaces every Info entry but the two dates.
    /// # Errors
    /// Rejects oversized metadata.
    pub fn info(&mut self, key: &str, value: &str) -> Result<()> {
        if key.len() > 128 || value.len() > 65535 {
            return Err(Error::Limit("metadata"));
        }
        self.charge(key.len() + value.len() * 4 + 4096)?;
        metadata::set_info(&mut self.pdf, key, Some(value));
        Ok(())
    }
    /// Sets the XMP packet.
    /// # Errors
    /// Rejects invalid catalogs and oversized packets.
    pub fn xmp(&mut self, data: &[u8]) -> Result<()> {
        self.charge(data.len().saturating_add(4096))?;
        metadata::set_xmp(&mut self.pdf, data)
    }
    fn draw(&mut self, i: usize, operands: usize, ops: &str) -> Result<()> {
        self.mark(i)?;
        self.page(i)?;
        let left = self.pages[i].after_operands(operands)?;
        self.charge(ops.len() + 256)?;
        self.pages[i].operands_left = left;
        self.last_text = None;
        let out = &mut self.pages[i].pending;
        out.push_str("q ");
        out.push_str(ops);
        out.push_str(" Q\n");
        Ok(())
    }
    /// Draws a line between two points.
    /// # Errors
    /// Rejects invalid geometry, colours, pages or exhausted budgets.
    pub fn line(
        &mut self,
        i: usize,
        [x, y]: [f64; 2],
        [u, v]: [f64; 2],
        width: f64,
        color: Color,
    ) -> Result<()> {
        valid(&[x, y, u, v, width])?;
        if width < 0. {
            return Err(Error::Invalid("line width".into()));
        }
        self.draw(
            i,
            8,
            &format!("{} {width} w {x} {y} m {u} {v} l S", paint(color, true)?),
        )
    }
    /// Fills or outlines a rectangle given x, y, width and height.
    /// # Errors
    /// Rejects invalid arguments or exhausted budgets.
    pub fn rectangle(&mut self, i: usize, rect: [f64; 4], color: Color, fill: bool) -> Result<()> {
        valid(&rect)?;
        let [x, y, w, h] = rect;
        let op = if fill { "f" } else { "S" };
        self.draw(
            i,
            7,
            &format!("{} {x} {y} {w} {h} re {op}", paint(color, !fill)?),
        )
    }
    fn ensure_resource(
        &mut self,
        page: ObjectId,
        id: ObjectId,
        category: &[u8],
        prefix: &str,
    ) -> Result<()> {
        let key = (page, id);
        if !self.resources.contains_key(&key) {
            self.charge(4096)?;
            let name = doc::add_resource(&mut self.pdf, page, category, prefix, id.into())?;
            let encoded = String::from_utf8(Object::name(name).to_bytes())
                .map_err(|_| Error::Unsupported("resource name"))?;
            self.resources.insert(key, encoded);
        }
        Ok(())
    }
    /// Draws an image or embedded page. Negative dimensions flip about the origin.
    /// # Errors
    /// Rejects invalid geometry, pages or exhausted budgets.
    pub fn graphic(&mut self, i: usize, g: &Graphic, [x, y, w, h]: [f64; 4]) -> Result<()> {
        if !Arc::ptr_eq(&self.owner, &g.owner) || w == 0. || h == 0. {
            return Err(Error::Invalid("invalid graphic or size".into()));
        }
        let a = w / g.size[0];
        let d = h / g.size[1];
        valid(&[x, y, a, d])?;
        let page = self.page(i)?;
        self.pdf.get_object(g.id)?.as_stream()?;
        self.ensure_resource(page, g.id, b"XObject", "Im")?;
        let name = &self.resources[&(page, g.id)];
        let ops = format!("{a} 0 0 {d} {x} {y} cm {name} Do");
        self.draw(i, 7, &ops)
    }
    /// Draws an image or embedded page with an affine transform and optional clipping.
    ///
    /// `matrix` is `[a, b, c, d, e, f]` in PDF `cm` order, mapping the graphic's
    /// normalized `[0, 1] x [0, 1]` space into page coordinates (points from the
    /// lower left). The linear part must be invertible (`|a * d - b * c| >= 1e-24`).
    ///
    /// When `clip` is `Some([x, y, w, h])`, clipping is applied in the graphic's
    /// normalized space after `matrix`, so crops rotate, flip and scale with the
    /// graphic (for example, an OOXML `srcRect` crop passes
    /// `[l, b, 1.0 - l - r, 1.0 - t - b]`). `w` and `h` must be positive.
    ///
    /// # Errors
    /// Rejects foreign graphics, singular or out-of-range transforms, invalid
    /// clip rectangles, unknown pages or exhausted budgets.
    pub fn graphic_transformed(
        &mut self,
        i: usize,
        g: &Graphic,
        matrix: [f64; 6],
        clip: Option<[f64; 4]>,
    ) -> Result<()> {
        if !Arc::ptr_eq(&self.owner, &g.owner) {
            return Err(Error::Invalid("invalid graphic".into()));
        }
        valid(&matrix)?;
        let [a, b, c, d, e, f] = matrix;
        let det = a * d - b * c;
        if !det.is_finite() || det.abs() < 1e-24 {
            return Err(Error::Invalid("singular matrix".into()));
        }
        let [sx, sy] = g.size;
        debug_assert!(sx > 0. && sy > 0.);
        let scaled = [a / sx, b / sx, c / sy, d / sy, e, f];
        valid(&scaled)?;
        let scaled_det = scaled[0] * scaled[3] - scaled[1] * scaled[2];
        if !scaled_det.is_finite() || scaled_det.abs() < 1e-24 {
            return Err(Error::Invalid("singular matrix".into()));
        }
        let clip_scaled = if let Some([cx, cy, cw, ch]) = clip {
            valid(&[cx, cy, cw, ch])?;
            if cw <= 0. || ch <= 0. {
                return Err(Error::Invalid("clip dimensions".into()));
            }
            let rect = [cx * sx, cy * sy, cw * sx, ch * sy];
            valid(&rect)?;
            Some(rect)
        } else {
            None
        };
        let page = self.page(i)?;
        self.pdf.get_object(g.id)?.as_stream()?;
        let operands = if clip_scaled.is_some() { 11 } else { 7 };
        self.pages[i].after_operands(operands)?;
        self.ensure_resource(page, g.id, b"XObject", "Im")?;
        let name = &self.resources[&(page, g.id)];
        let [ma, mb, mc, md, me, mf] = scaled;
        let ops = if let Some([rx, ry, rw, rh]) = clip_scaled {
            format!("{ma} {mb} {mc} {md} {me} {mf} cm {rx} {ry} {rw} {rh} re W n {name} Do")
        } else {
            format!("{ma} {mb} {mc} {md} {me} {mf} cm {name} Do")
        };
        self.draw(i, operands, &ops)
    }
    /// Draws one baseline of text.
    /// # Errors
    /// Rejects unknown pages, missing subset characters and invalid sizes.
    pub fn text(
        &mut self,
        i: usize,
        font: &Font,
        size: f64,
        [x, y]: [f64; 2],
        color: Color,
        text: &str,
    ) -> Result<()> {
        const END: &str = " Tj ET Q\n";
        valid(&[size, x, y])?;
        if size <= 0. || text.len() > 65535 {
            return Err(Error::Invalid("text size or length".into()));
        }
        let page = self.page(i)?;
        let (id, bytes) = font.encode(self, text)?;
        validate_color(color)?;
        self.mark(i)?;
        let position = [x as i32, y as i32];
        let integral = position.map(|v| f64::from(v).to_bits()) == [x.to_bits(), y.to_bits()];
        let previous = self.last_text.filter(|run| {
            integral
                && run.page == page
                && run.font == id
                && run.size == size.to_bits()
                && run.color == color.map(f64::to_bits)
        });
        // A continued run only appends Td and Tj. A new run also sets rg and Tf.
        let left = self.pages[i].after_operands(if previous.is_some() { 3 } else { 8 })?;
        if previous.is_none() && !self.resources.contains_key(&(page, id)) {
            self.check_font_capacity(page)?;
            self.ensure_resource(page, id, b"Font", "F")?;
        }
        let prefix = &mut self.text_prefix;
        let header_cost;
        let prefix_cost;
        if let Some(run) = previous {
            // Td uses the previous line origin, independent of glyph advances.
            // Restrict relative moves to exact integers to avoid rounding drift.
            let dx = position[0] - run.position[0];
            let dy = position[1] - run.position[1];
            if self.text_delta != Some([dx, dy]) {
                prefix.clear();
                let _ = write!(prefix, " {dx} {dy} Td ");
                self.text_delta = Some([dx, dy]);
            }
            header_cost = run.header_cost;
            prefix_cost = header_cost + 6 + integer_len(position[0]) + integer_len(position[1]);
        } else {
            prefix.clear();
            self.text_delta = None;
            let name = &self.resources[&(page, id)];
            let [r, g, b] = color;
            let _ = write!(prefix, "q {r:.5} {g:.5} {b:.5} rg BT {name} {size} Tf");
            header_cost = prefix.len();
            let _ = write!(prefix, " {x} {y} Td ");
            prefix_cost = prefix.len();
        }

        // Borrowed standard-font bytes are the original ASCII text. Keep
        // delimiters, escapes and all other encodings in hexadecimal.
        let literal = matches!(bytes, std::borrow::Cow::Borrowed(_))
            && bytes
                .iter()
                .fold(true, |ok, b| ok & !matches!(b, b'(' | b')' | b'\\'));
        let payload = if literal {
            bytes.len()
        } else {
            2 * bytes.len()
        };
        let len = prefix.len() + 2 + payload + END.len();
        // Charge each command as a standalone hexadecimal operation before
        // growing the page buffer, even when sharing the preceding text state.
        let cost = prefix_cost + 2 + 2 * bytes.len() + END.len() - 5 + 256;
        self.remaining = self
            .remaining
            .checked_sub(cost)
            .ok_or(Error::Limit("document budget"))?;
        self.pages[i].operands_left = left;
        let out = &mut self.pages[i].pending;
        if previous.is_some() {
            const CLOSE: &str = " ET Q\n";
            debug_assert!(out.ends_with(CLOSE));
            out.truncate(out.len() - CLOSE.len());
        }
        self.last_text = integral.then_some(TextRun {
            page,
            font: id,
            size: size.to_bits(),
            color: color.map(f64::to_bits),
            position,
            header_cost,
        });
        let start = out.len();
        out.reserve(len);
        out.push_str(prefix);
        if literal {
            out.push('(');
            out.push_str(text);
            out.push(')');
        } else {
            push_hex(out, &bytes);
        }
        out.push_str(END);
        debug_assert_eq!(out.len() - start, len);
        Ok(())
    }
    /// Draws one baseline of text with an explicit rendering mode and horizontal scale.
    /// # Errors
    /// As [`Builder::text`]; also rejects a scale outside `1.0..=1000.0` percent.
    #[allow(clippy::too_many_arguments)]
    pub fn text_with(
        &mut self,
        i: usize,
        font: &Font,
        size: f64,
        [x, y]: [f64; 2],
        color: Color,
        text: &str,
        options: TextOptions,
    ) -> Result<()> {
        if options == TextOptions::default() {
            return self.text(i, font, size, [x, y], color, text);
        }
        let scale = options.horizontal_scale;
        valid(&[size, x, y, scale])?;
        if size <= 0. || text.len() > 65535 {
            return Err(Error::Invalid("text size or length".into()));
        }
        if !(1.0..=1000.0).contains(&scale) {
            return Err(Error::Invalid("horizontal scale".into()));
        }
        let page = self.page(i)?;
        validate_color(color)?;
        self.pages[i].after_operands(10)?;
        let (id, bytes) = font.encode(self, text)?;
        if !self.resources.contains_key(&(page, id)) {
            self.check_font_capacity(page)?;
            self.ensure_resource(page, id, b"Font", "F")?;
        }
        let name = &self.resources[&(page, id)];
        let [r, g, b] = color;
        let mode = options.mode as u8;
        let mut ops = String::with_capacity(64 + 2 * bytes.len());
        let _ = write!(
            ops,
            "{r:.5} {g:.5} {b:.5} rg BT {name} {size} Tf {mode} Tr {scale:.4} Tz {x} {y} Td "
        );
        push_hex(&mut ops, &bytes);
        ops.push_str(" Tj ET");
        self.draw(i, 10, &ops)
    }
    /// Finalizes overlays in page order and serializes the document.
    /// # Errors
    /// Rejects empty or malformed page trees.
    pub fn save(mut self) -> Result<Vec<u8>> {
        if self.pages.is_empty() {
            return Err(Error::Invalid("no pages".into()));
        }
        self.finish_tags()?;
        for Page {
            id: page,
            pending: mut ops,
            ..
        } in self.pages
        {
            if !ops.is_empty() {
                if doc::content_ids(&self.pdf, page).is_empty() {
                    let id = doc::add_content_stream(&mut self.pdf, ops.into_bytes());
                    self.pdf.get_dictionary_mut(page)?.set("Contents", id);
                } else {
                    let before = doc::add_content_stream(&mut self.pdf, b"q\n".to_vec());
                    ops.insert_str(0, "\nQ\n");
                    let after = doc::add_content_stream(&mut self.pdf, ops.into_bytes());
                    doc::wrap_contents(&mut self.pdf, page, &[before], &[after])?;
                }
            }
        }
        if self.pdf.is_pdf20() {
            // Info to XMP, and nothing retired left in the file.
            pdfc_ops::pdf20::upgrade(&mut self.pdf)?;
        }
        doc::remove_unused_objects(&mut self.pdf);
        doc::rewrite_cost(&self.pdf)?;
        let bytes = doc::save(&self.pdf);
        if bytes.len() > 192 << 20 {
            return Err(Error::Limit("output PDF"));
        }
        Ok(bytes)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use pdfc_core::content::parse_content;

    #[test]
    fn text_runs_keep_line_origins_and_escape_string_delimiters() {
        let mut builder = Builder::new();
        let page = builder.add_page(200., 300.).unwrap();
        let font = Font::from(StandardFont::Helvetica);
        for (x, y, text) in [
            (11., 200., "one"),
            (13., 185., "(two)"),
            (15., 170., "\\€"),
            (5.5, 100., "four"),
        ] {
            builder
                .text(page, &font, 12., [x, y], [0.; 3], text)
                .unwrap();
        }
        builder
            .text(page, &font, 12., [10., 80.], [0.; 3], "five")
            .unwrap();
        builder
            .line(page, [0., 0.], [10., 10.], 1., [0.; 3])
            .unwrap();
        builder
            .text(page, &font, 12., [10., 65.], [0.; 3], "six")
            .unwrap();
        builder
            .text(page, &font, 12., [10., 50.], [1.; 3], "seven")
            .unwrap();
        let bytes = builder.save().unwrap();
        let pdf = Document::load(&bytes).unwrap();
        let id = doc::content_ids(&pdf, pdf.page_ids()[page])[0];
        let data =
            doc::decode_strict(pdf.get_object(id).unwrap().as_stream().unwrap(), 4096).unwrap();
        let ops = parse_content(&data).unwrap();
        let moves: Vec<_> = ops
            .iter()
            .filter(|op| op.operator == b"Td")
            .map(|op| op.operands.clone())
            .collect();
        let expected: Vec<Vec<Object<'_>>> = vec![
            vec![11.into(), 200.into()],
            vec![2.into(), (-15).into()],
            vec![2.into(), (-15).into()],
            vec![5.5.into(), 100.into()],
            vec![10.into(), 80.into()],
            vec![10.into(), 65.into()],
            vec![10.into(), 50.into()],
        ];
        assert_eq!(moves, expected);
        let strings: Vec<_> = ops
            .iter()
            .filter(|op| op.operator == b"Tj")
            .map(|op| op.operands[0].as_str().unwrap())
            .collect();
        assert_eq!(
            strings,
            [
                &b"one"[..],
                b"(two)",
                b"\\\x80",
                b"four",
                b"five",
                b"six",
                b"seven"
            ]
        );
    }

    #[test]
    fn rejected_text_cannot_expand_or_reopen_the_page_buffer() {
        let mut builder = Builder::new();
        let page = builder.add_page(200., 300.).unwrap();
        let font = Font::from(StandardFont::Helvetica);
        builder
            .text(page, &font, 12., [10., 90.], [0.; 3], "one")
            .unwrap();
        let prior = builder.pages[page].pending.clone();
        let capacity = builder.pages[page].pending.capacity();
        builder.remaining = 600;
        assert!(
            builder
                .text(page, &font, 12., [10., 70.], [0.; 3], &"x".repeat(65535))
                .is_err()
        );
        assert_eq!(builder.remaining, 600);
        assert_eq!(builder.pages[page].pending, prior);
        assert_eq!(builder.pages[page].pending.capacity(), capacity);
        builder
            .text(page, &font, 12., [10., 60.], [0.; 3], "two")
            .unwrap();
        assert!(
            builder.pages[page]
                .pending
                .ends_with(" 0 -30 Td (two) Tj ET Q\n")
        );
    }

    #[test]
    fn text_with_emits_render_mode_and_horizontal_scale() {
        let mut builder = Builder::new();
        let page = builder.add_page(200., 300.).unwrap();
        let font = Font::from(StandardFont::Helvetica);
        builder
            .text_with(
                page,
                &font,
                12.,
                [10., 100.],
                [0.; 3],
                "hidden",
                TextOptions {
                    mode: RenderMode::Invisible,
                    horizontal_scale: 100.0,
                },
            )
            .unwrap();
        let bytes = builder.save().unwrap();
        let pdf = Document::load(&bytes).unwrap();
        let id = doc::content_ids(&pdf, pdf.page_ids()[page])[0];
        let data =
            doc::decode_strict(pdf.get_object(id).unwrap().as_stream().unwrap(), 4096).unwrap();
        let ops = parse_content(&data).unwrap();
        let tr = ops.iter().find(|op| op.operator == b"Tr").unwrap();
        assert_eq!(tr.operands, vec![Object::Integer(3)]);
        let tz = ops.iter().find(|op| op.operator == b"Tz").unwrap();
        assert_eq!(tz.operands.len(), 1);
        assert!((tz.operands[0].as_f64().unwrap() - 100.0).abs() < 1e-6);
    }

    #[test]
    fn text_with_breaks_run_merging() {
        let mut builder = Builder::new();
        let page = builder.add_page(200., 300.).unwrap();
        let font = Font::from(StandardFont::Helvetica);
        builder
            .text(page, &font, 12., [10., 100.], [0.; 3], "one")
            .unwrap();
        builder
            .text_with(
                page,
                &font,
                12.,
                [10., 80.],
                [0.; 3],
                "two",
                TextOptions {
                    mode: RenderMode::Invisible,
                    horizontal_scale: 120.0,
                },
            )
            .unwrap();
        builder
            .text(page, &font, 12., [10., 60.], [0.; 3], "three")
            .unwrap();
        let bytes = builder.save().unwrap();
        let pdf = Document::load(&bytes).unwrap();
        let id = doc::content_ids(&pdf, pdf.page_ids()[page])[0];
        let data =
            doc::decode_strict(pdf.get_object(id).unwrap().as_stream().unwrap(), 4096).unwrap();
        let ops = parse_content(&data).unwrap();
        let bt_count = ops.iter().filter(|op| op.operator == b"BT").count();
        assert_eq!(bt_count, 3);
    }

    #[test]
    fn text_with_scale_bounds_and_default_equivalence() {
        let font = Font::from(StandardFont::Helvetica);
        let mut builder = Builder::new();
        let page = builder.add_page(200., 300.).unwrap();
        for ok_scale in [1.0, 1000.0] {
            builder
                .text_with(
                    page,
                    &font,
                    12.,
                    [10., 100.],
                    [0.; 3],
                    "ok",
                    TextOptions {
                        mode: RenderMode::Stroke,
                        horizontal_scale: ok_scale,
                    },
                )
                .unwrap();
        }
        for bad_scale in [0.999, 1000.001, f64::NAN, 0.0] {
            let err = builder.text_with(
                page,
                &font,
                12.,
                [10., 100.],
                [0.; 3],
                "bad",
                TextOptions {
                    mode: RenderMode::Stroke,
                    horizontal_scale: bad_scale,
                },
            );
            assert!(
                matches!(err, Err(Error::Invalid(_))),
                "scale {bad_scale:?} should be Invalid, got {err:?}"
            );
        }

        let mut a = Builder::new();
        let pa = a.add_page(200., 300.).unwrap();
        a.text(pa, &font, 12., [10., 100.], [0.; 3], "same")
            .unwrap();

        let mut b = Builder::new();
        let pb = b.add_page(200., 300.).unwrap();
        b.text_with(
            pb,
            &font,
            12.,
            [10., 100.],
            [0.; 3],
            "same",
            TextOptions::default(),
        )
        .unwrap();

        assert_eq!(a.save().unwrap(), b.save().unwrap());
    }
}
