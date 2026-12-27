//! Redaction: removes what lies under given rectangles of a page from the
//! content stream itself, then paints the rectangles.
//!
//! The page content is parsed (ISO 32000-2 §7.8.2) and replayed with the
//! graphics and text state (§8.4, §9.3): the transformation matrix, the
//! text matrices, font, size, spacing, scaling and rise. Each glyph's box
//! is computed from the font's widths and ascent/descent (simple fonts'
//! `/Widths` or standard 14 metrics, composite fonts' `/W`, Type 3
//! `/FontMatrix`); glyphs whose box overlaps an area, or whose centre
//! lies in one, are dropped from `Tj`, `TJ`, `'` and `"`, and a `TJ`
//! adjustment keeps the remaining glyphs where they were. Images (`Do` of
//! an image `XObject`, inline images) that overlap an area are removed
//! whole. Form `XObjects` that overlap are redacted recursively into copies
//! used by this page only. Annotations that overlap are removed. The old
//! content streams are then dropped from the document.
//!
//! Vector paths and shadings are not removed; the painted box covers them.
//! Text in a font with an unknown multi-byte encoding is removed per
//! string rather than per glyph.

use std::collections::HashMap;

use pdfc_core::content::{Operation, encode_content, parse_content};
use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream};

use crate::boxes::push_rect;
use crate::doc::{self, add_content_stream, page_list};
use crate::error::{OpsError, OpsResult, invalid};
use crate::geom::{Matrix, Rect, push_number};
use crate::glyphs::GlyphMetrics;
use crate::inventory::MAX_FORM_DEPTH;

/// Deepest `q` nesting followed.
const MAX_STATE_DEPTH: usize = 1024;
/// Most areas per call.
pub const MAX_AREAS: usize = 4096;

/// What to remove and how to mark it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RedactOptions {
    /// Colour of the painted boxes (RGB 0 to 1); `None` paints nothing.
    pub fill_rgb: Option<[f64; 3]>,
    /// Remove glyphs.
    pub text: bool,
    /// Remove images.
    pub images: bool,
    /// Remove annotations whose rectangle overlaps an area.
    pub annotations: bool,
}

impl Default for RedactOptions {
    fn default() -> Self {
        Self {
            fill_rgb: Some([0.0; 3]),
            text: true,
            images: true,
            annotations: true,
        }
    }
}

/// What a redaction removed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RedactionReport {
    /// Glyphs (or whole strings, see the module docs) removed.
    pub glyphs_removed: usize,
    /// Images removed.
    pub images_removed: usize,
    /// Form `XObjects` replaced by redacted copies.
    pub forms_rewritten: usize,
    /// Annotations removed.
    pub annotations_removed: usize,
}

/// Redacts `areas` (in the page's user space, the coordinates of its
/// media box before `/Rotate`) of page `page_index` (0-based).
///
/// # Errors
/// [`OpsError::Invalid`] for a page out of range or an unusable area,
/// [`OpsError::Limit`] for too many areas or too deep nesting, and a parse
/// error for content that cannot be read (nothing is changed then).
pub fn redact_page(
    document: &mut Document<'_>,
    page_index: usize,
    areas: &[Rect],
    options: &RedactOptions,
) -> OpsResult<RedactionReport> {
    if areas.len() > MAX_AREAS {
        return Err(OpsError::Limit("redaction areas"));
    }
    if areas.is_empty() || !areas.iter().all(Rect::is_usable) {
        return Err(invalid("redaction areas must have a positive, finite size"));
    }
    if let Some(rgb) = options.fill_rgb
        && !rgb.iter().all(|c| (0.0..=1.0).contains(c))
    {
        return Err(invalid("fill colour components must be 0 to 1"));
    }
    let page = *page_list(document)?
        .get(page_index)
        .ok_or_else(|| invalid(format!("page index {page_index} is out of range")))?;
    doc::materialize_inherited(document, page);
    let operations = parse_content(&doc::page_content(document, page))?;
    let mut resources = owned_dict(
        document,
        document.get_dictionary(page)?.get(b"Resources").ok(),
    );
    let mut redactor = Redactor {
        areas,
        options: *options,
        report: RedactionReport::default(),
        fonts: HashMap::new(),
    };
    let (operations, _) =
        redactor.run(document, operations, &mut resources, Matrix::IDENTITY, 0)?;
    let mut content = b"q\n".to_vec();
    content.extend_from_slice(&encode_content(&operations));
    content.extend_from_slice(b"\nQ\n");
    paint_areas(&mut content, areas, options.fill_rgb);
    let contents = add_content_stream(document, content);
    let dict = document.get_dictionary_mut(page)?;
    dict.set("Contents", Object::Reference(contents));
    dict.set("Resources", resources);
    let mut report = redactor.report;
    if options.annotations {
        report.annotations_removed = remove_overlapping_annotations(document, page, areas);
    }
    doc::remove_unused_objects(document);
    Ok(report)
}

fn paint_areas(content: &mut Vec<u8>, areas: &[Rect], fill_rgb: Option<[f64; 3]>) {
    let Some(rgb) = fill_rgb else {
        return;
    };
    content.extend_from_slice(b"q ");
    for c in rgb {
        push_number(content, c);
    }
    content.extend_from_slice(b"rg\n");
    for area in areas {
        push_rect(content, area);
        content.extend_from_slice(b"f\n");
    }
    content.extend_from_slice(b"Q\n");
}

/// A dictionary value (following one reference) as an owned copy.
fn owned_dict(document: &Document<'_>, value: Option<&Object<'_>>) -> Dictionary<'static> {
    value
        .map(|v| document.dereference(v))
        .and_then(|v| v.as_dict().ok())
        .map(|d| d.clone().into_owned())
        .unwrap_or_default()
}

fn remove_overlapping_annotations(
    document: &mut Document<'_>,
    page: ObjectId,
    areas: &[Rect],
) -> usize {
    let annots: Vec<Object<'static>> = document
        .get_dictionary(page)
        .ok()
        .and_then(|d| d.get(b"Annots").ok())
        .and_then(|a| document.dereference(a).as_array().ok())
        .map(|items| items.iter().map(|i| i.clone().into_owned()).collect())
        .unwrap_or_default();
    let before = annots.len();
    let kept: Vec<Object<'static>> = annots
        .into_iter()
        .filter(|annot| {
            let rect = document
                .dereference(annot)
                .as_dict()
                .ok()
                .and_then(|d| d.get(b"Rect").ok())
                .and_then(|r| Rect::from_object(document, r));
            !rect.is_some_and(|rect| areas.iter().any(|area| overlaps(&rect, area)))
        })
        .collect();
    let removed = before - kept.len();
    if removed > 0
        && let Ok(dict) = document.get_dictionary_mut(page)
    {
        dict.set("Annots", Object::Array(kept));
    }
    removed
}

/// Positive-area overlap, or the centre of `item` inside `area`.
fn overlaps(item: &Rect, area: &Rect) -> bool {
    let (cx, cy) = (
        f64::midpoint(item.x0, item.x1),
        f64::midpoint(item.y0, item.y1),
    );
    item.intersects(area) || (area.x0 <= cx && cx <= area.x1 && area.y0 <= cy && cy <= area.y1)
}

#[derive(Clone, Debug)]
struct TextState {
    font: Option<Vec<u8>>,
    size: f64,
    char_spacing: f64,
    word_spacing: f64,
    scaling: f64,
    leading: f64,
    rise: f64,
}

#[derive(Clone, Debug)]
struct State {
    ctm: Matrix,
    text: TextState,
}

/// Text matrices, valid between `BT` and `ET`.
#[derive(Clone, Copy, Debug)]
struct TextPosition {
    matrix: Matrix,
    line: Matrix,
}

impl TextPosition {
    const START: Self = Self {
        matrix: Matrix::IDENTITY,
        line: Matrix::IDENTITY,
    };

    fn move_line(&mut self, tx: f64, ty: f64) {
        self.line = Matrix::translate(tx, ty).then(&self.line);
        self.matrix = self.line;
    }
}

struct Redactor<'r> {
    areas: &'r [Rect],
    options: RedactOptions,
    report: RedactionReport,
    fonts: HashMap<ObjectId, GlyphMetrics>,
}

fn numbers(operation: &Operation) -> Vec<f64> {
    operation
        .operands
        .iter()
        .filter_map(|o| o.as_f64().ok())
        .filter(|v| v.is_finite())
        .collect()
}

impl Redactor<'_> {
    fn hits(&self, rect: &Rect) -> bool {
        self.areas.iter().any(|area| overlaps(rect, area))
    }

    /// Replays `operations`, returning the redacted list and whether
    /// anything changed.
    fn run(
        &mut self,
        document: &mut Document<'_>,
        operations: Vec<Operation>,
        resources: &mut Dictionary<'static>,
        ctm: Matrix,
        depth: usize,
    ) -> OpsResult<(Vec<Operation>, bool)> {
        let mut state = State {
            ctm,
            text: TextState {
                font: None,
                size: 0.0,
                char_spacing: 0.0,
                word_spacing: 0.0,
                scaling: 1.0,
                leading: 0.0,
                rise: 0.0,
            },
        };
        let mut stack: Vec<State> = Vec::new();
        let mut position = TextPosition::START;
        let mut out = Vec::with_capacity(operations.len());
        let mut changed = false;
        for operation in operations {
            match operation.operator.as_slice() {
                b"q" => {
                    if stack.len() >= MAX_STATE_DEPTH {
                        return Err(OpsError::Limit("graphics state nesting"));
                    }
                    stack.push(state.clone());
                }
                b"Q" => state = stack.pop().unwrap_or(state),
                b"BT" => position = TextPosition::START,
                b"Tj" | b"TJ" | b"'" | b"\"" if self.options.text => {
                    let replaced =
                        self.show(document, resources, &mut state, &mut position, &operation);
                    if let Some(replacement) = replaced {
                        changed = true;
                        out.extend(replacement);
                        continue;
                    }
                }
                b"Do" => {
                    match self.draw_xobject(document, resources, &state, &operation, depth)? {
                        Draw::Keep => {}
                        Draw::Remove => {
                            changed = true;
                            continue;
                        }
                        Draw::Replace(op) => {
                            changed = true;
                            out.push(op);
                            continue;
                        }
                    }
                }
                b"BI" if self.options.images => {
                    if self.hits(&Rect::new(0.0, 0.0, 1.0, 1.0).transform(&state.ctm)) {
                        self.report.images_removed += 1;
                        changed = true;
                        continue;
                    }
                }
                _ => update_state(&mut state, &mut position, &operation),
            }
            out.push(operation);
        }
        Ok((out, changed))
    }
}

/// Applies a state-changing operator (anything not handled in `run`).
fn update_state(state: &mut State, position: &mut TextPosition, operation: &Operation) {
    let n = numbers(operation);
    let text = &mut state.text;
    match (operation.operator.as_slice(), n.as_slice()) {
        (b"cm", [a, b, c, d, e, f]) => {
            let m = Matrix {
                a: *a,
                b: *b,
                c: *c,
                d: *d,
                e: *e,
                f: *f,
            };
            state.ctm = m.then(&state.ctm);
        }
        (b"Tf", [size]) => {
            text.font = operation
                .operands
                .first()
                .and_then(|o| o.as_name().ok())
                .map(<[u8]>::to_vec);
            text.size = *size;
        }
        (b"Tc", [v]) => text.char_spacing = *v,
        (b"Tw", [v]) => text.word_spacing = *v,
        (b"Tz", [v]) => text.scaling = v / 100.0,
        (b"TL", [v]) => text.leading = *v,
        (b"Ts", [v]) => text.rise = *v,
        (b"Td", [x, y]) => position.move_line(*x, *y),
        (b"TD", [x, y]) => {
            text.leading = -y;
            position.move_line(*x, *y);
        }
        (b"Tm", [a, b, c, d, e, f]) => {
            position.line = Matrix {
                a: *a,
                b: *b,
                c: *c,
                d: *d,
                e: *e,
                f: *f,
            };
            position.matrix = position.line;
        }
        (b"T*", []) => position.move_line(0.0, -text.leading),
        _ => {}
    }
}

enum Draw {
    Keep,
    Remove,
    Replace(Operation),
}

/// One piece of a `TJ` array.
enum Piece {
    Text(Vec<u8>),
    Adjust(f64),
}

impl Redactor<'_> {
    /// Handles a text-showing operator; `Some` holds its replacement when
    /// glyphs were removed.
    fn show(
        &mut self,
        document: &Document<'_>,
        resources: &Dictionary<'static>,
        state: &mut State,
        position: &mut TextPosition,
        operation: &Operation,
    ) -> Option<Vec<Operation>> {
        let mut prefix = Vec::new();
        let operands = &operation.operands;
        let items: Vec<Object<'static>> = match operation.operator.as_slice() {
            b"TJ" => operands.first()?.as_array().ok()?.clone(),
            b"\"" => {
                let n = numbers(operation);
                let [aw, ac] = n.get(..2)?.try_into().ok()?;
                state.text.word_spacing = aw;
                state.text.char_spacing = ac;
                position.move_line(0.0, -state.text.leading);
                prefix.push(Operation::new("Tw", vec![aw.into()]));
                prefix.push(Operation::new("Tc", vec![ac.into()]));
                prefix.push(Operation::new("T*", Vec::new()));
                vec![operands.get(2)?.clone()]
            }
            b"'" => {
                position.move_line(0.0, -state.text.leading);
                prefix.push(Operation::new("T*", Vec::new()));
                vec![operands.first()?.clone()]
            }
            _ => vec![operands.first()?.clone()],
        };
        let metrics = self.font_metrics(document, resources, state.text.font.as_deref());
        let (pieces, removed) = self.walk_text(&metrics, state, position, &items);
        if removed == 0 {
            return None;
        }
        self.report.glyphs_removed += removed;
        let array = pieces
            .into_iter()
            .map(|piece| match piece {
                Piece::Text(bytes) => Object::String(bytes, pdfc_core::StringFormat::Hexadecimal),
                Piece::Adjust(n) => adjustment(n),
            })
            .collect();
        prefix.push(Operation::new("TJ", vec![Object::Array(array)]));
        Some(prefix)
    }

    /// Advances through the glyphs of `items`, returning the kept pieces
    /// and how many glyphs were removed.
    fn walk_text(
        &self,
        metrics: &GlyphMetrics,
        state: &State,
        position: &mut TextPosition,
        items: &[Object<'static>],
    ) -> (Vec<Piece>, usize) {
        let text = &state.text;
        let horizontal = text.size * text.scaling;
        let glyph_space = Matrix {
            a: horizontal,
            b: 0.0,
            c: 0.0,
            d: text.size,
            e: 0.0,
            f: text.rise,
        };
        let mut pieces: Vec<Piece> = Vec::new();
        let mut removed = 0;
        for item in items {
            if let Ok(adjust) = item.as_f64() {
                let tx = -adjust / 1000.0 * horizontal;
                position.matrix = Matrix::translate(tx, 0.0).then(&position.matrix);
                push_adjust(&mut pieces, adjust);
                continue;
            }
            let Ok(bytes) = item.as_str() else { continue };
            for unit in metrics.units(bytes) {
                let width = unit.width / 1000.0;
                let to_user = glyph_space.then(&position.matrix).then(&state.ctm);
                let glyph = Rect::new(
                    0.0,
                    metrics.descent / 1000.0,
                    width,
                    metrics.ascent / 1000.0,
                )
                .transform(&to_user);
                let spacing = text.char_spacing + if unit.space { text.word_spacing } else { 0.0 };
                let tx = (width * text.size + spacing) * text.scaling;
                position.matrix = Matrix::translate(tx, 0.0).then(&position.matrix);
                if self.hits(&glyph) {
                    removed += 1;
                    if horizontal != 0.0 {
                        push_adjust(&mut pieces, -tx * 1000.0 / horizontal);
                    }
                } else if let Some(Piece::Text(current)) = pieces.last_mut() {
                    current.extend_from_slice(&bytes[unit.start..unit.end]);
                } else {
                    pieces.push(Piece::Text(bytes[unit.start..unit.end].to_vec()));
                }
            }
        }
        (pieces, removed)
    }

    fn font_metrics(
        &mut self,
        document: &Document<'_>,
        resources: &Dictionary<'static>,
        name: Option<&[u8]>,
    ) -> GlyphMetrics {
        let Some(name) = name else {
            return GlyphMetrics::fallback();
        };
        let Some(entry) = resources
            .get_deref(b"Font", document)
            .ok()
            .and_then(|fonts| fonts.as_dict().ok())
            .and_then(|fonts| fonts.get(name).ok())
        else {
            return GlyphMetrics::fallback();
        };
        let read = |object: &Object<'_>| {
            document.dereference(object).as_dict().map_or_else(
                |_| GlyphMetrics::fallback(),
                |font| GlyphMetrics::read(document, font),
            )
        };
        match entry.as_reference() {
            Ok(id) => self.fonts.entry(id).or_insert_with(|| read(entry)).clone(),
            Err(_) => read(entry),
        }
    }
}

/// A `TJ` adjustment rounded to 1/1000 unit, as an integer when whole.
fn adjustment(value: f64) -> Object<'static> {
    let rounded = (value * 1000.0).round() / 1000.0;
    if rounded.fract() == 0.0 && rounded.abs() < 1e15 {
        Object::Integer(rounded as i64)
    } else {
        Object::Real(rounded)
    }
}

fn push_adjust(pieces: &mut Vec<Piece>, adjust: f64) {
    if let Some(Piece::Adjust(current)) = pieces.last_mut() {
        *current += adjust;
    } else {
        pieces.push(Piece::Adjust(adjust));
    }
}

impl Redactor<'_> {
    fn draw_xobject(
        &mut self,
        document: &mut Document<'_>,
        resources: &mut Dictionary<'static>,
        state: &State,
        operation: &Operation,
        depth: usize,
    ) -> OpsResult<Draw> {
        let Some(name) = operation.operands.first().and_then(|o| o.as_name().ok()) else {
            return Ok(Draw::Keep);
        };
        let Some(id) = resources
            .get_deref(b"XObject", document)
            .ok()
            .and_then(|x| x.as_dict().ok())
            .and_then(|x| x.get(name).ok())
            .and_then(|x| x.as_reference().ok())
        else {
            return Ok(Draw::Keep);
        };
        let Ok(stream) = document.get_object(id).and_then(Object::as_stream) else {
            return Ok(Draw::Keep);
        };
        let subtype = stream
            .dict
            .get_deref(b"Subtype", document)
            .ok()
            .and_then(|s| s.as_name().ok());
        match subtype {
            Some(b"Image") if self.options.images => {
                if self.hits(&Rect::new(0.0, 0.0, 1.0, 1.0).transform(&state.ctm)) {
                    self.report.images_removed += 1;
                    return Ok(Draw::Remove);
                }
                Ok(Draw::Keep)
            }
            Some(b"Form") => self.redact_form(document, resources, state, id, depth),
            _ => Ok(Draw::Keep),
        }
    }

    fn redact_form(
        &mut self,
        document: &mut Document<'_>,
        resources: &mut Dictionary<'static>,
        state: &State,
        id: ObjectId,
        depth: usize,
    ) -> OpsResult<Draw> {
        if depth >= MAX_FORM_DEPTH {
            return Err(OpsError::Limit("form XObject nesting"));
        }
        let stream = document.get_object(id).and_then(Object::as_stream)?;
        let matrix = stream
            .dict
            .get_deref(b"Matrix", document)
            .ok()
            .and_then(|m| m.as_array().ok())
            .and_then(|m| Matrix::from_numbers(m))
            .unwrap_or(Matrix::IDENTITY);
        let ctm = matrix.then(&state.ctm);
        let bbox = stream
            .dict
            .get(b"BBox")
            .ok()
            .and_then(|b| Rect::from_object(document, b));
        if bbox.is_some_and(|bbox| !self.hits(&bbox.transform(&ctm))) {
            return Ok(Draw::Keep);
        }
        let data = match stream.decoded_content()? {
            pdfc_core::Decoded::Data(data) => data,
            pdfc_core::Decoded::Image { .. } => return Ok(Draw::Keep),
        };
        let mut form_resources = match stream.dict.get(b"Resources") {
            Ok(value) => owned_dict(document, Some(value)),
            Err(_) => resources.clone(),
        };
        let mut dict = stream.dict.clone().into_owned();
        let operations = parse_content(&data)?;
        let (operations, changed) =
            self.run(document, operations, &mut form_resources, ctm, depth + 1)?;
        if !changed {
            return Ok(Draw::Keep);
        }
        dict.remove(b"Filter");
        dict.remove(b"DecodeParms");
        dict.set("Resources", form_resources);
        let mut copy = Stream::new(dict, encode_content(&operations));
        copy.compress(6);
        let new_id = document.add_object(copy);
        self.report.forms_rewritten += 1;
        let name = register_xobject(document, resources, new_id);
        Ok(Draw::Replace(Operation::new(
            "Do",
            vec![Object::Name(name)],
        )))
    }
}

/// Adds `id` to the `/XObject` entry of `resources` under a new name.
fn register_xobject(
    document: &Document<'_>,
    resources: &mut Dictionary<'static>,
    id: ObjectId,
) -> Vec<u8> {
    let mut xobjects = owned_dict(document, resources.get(b"XObject").ok());
    let name = (1..=xobjects.len() + 1)
        .map(|n| format!("Rx{n}").into_bytes())
        .find(|candidate| !xobjects.has(candidate))
        .unwrap_or_default();
    xobjects.set(name.clone(), Object::Reference(id));
    resources.set("XObject", xobjects);
    name
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::doc::tests_support::pages_document;

    fn content(document: &Document<'_>) -> String {
        let page = page_list(document).unwrap()[0];
        String::from_utf8_lossy(&doc::page_content(document, page)).into_owned()
    }

    #[test]
    fn removes_covered_glyphs_and_keeps_positions() {
        let mut document = pages_document(1);
        // "Page 1" at x = 72, 24 pt Helvetica: "P" is 16.008 wide, "a"
        // 13.344; the area covers the middle of "a" only.
        let area = Rect::new(92.0, 715.0, 96.0, 740.0);
        let report = redact_page(&mut document, 0, &[area], &RedactOptions::default()).unwrap();
        assert_eq!(report.glyphs_removed, 1);
        assert_eq!(report.annotations_removed, 1);
        let text = content(&document);
        assert!(text.contains("[<50>-556<67652031>]TJ"), "{text}");
        assert!(text.contains("92 715 4 25 re"), "{text}");
    }

    #[test]
    fn misses_leave_text_alone() {
        let mut document = pages_document(1);
        let options = RedactOptions {
            fill_rgb: None,
            annotations: false,
            ..RedactOptions::default()
        };
        let report = redact_page(
            &mut document,
            0,
            &[Rect::new(0.0, 0.0, 10.0, 10.0)],
            &options,
        )
        .unwrap();
        assert_eq!(report, RedactionReport::default());
        assert!(
            content(&document).contains("(Page 1)Tj"),
            "{}",
            content(&document)
        );
        assert!(redact_page(&mut document, 0, &[], &options).is_err());
        assert!(redact_page(&mut document, 4, &[Rect::new(0.0, 0.0, 1.0, 1.0)], &options).is_err());
    }

    #[test]
    fn redacts_inside_forms_and_images() {
        let mut document = pages_document(1);
        let page = page_list(&document).unwrap()[0];
        let form = crate::xobject::page_to_form(&mut document, page).unwrap();
        let image = document.add_object(Stream::new(
            Dictionary::from_iter([("Subtype", Object::name("Image"))]),
            vec![0; 3],
        ));
        let xobjects = Dictionary::from_iter([
            ("Fm", Object::Reference(form.id)),
            ("Im", Object::Reference(image)),
        ]);
        let dict = document.get_dictionary_mut(page).unwrap();
        let mut resources = dict.get(b"Resources").unwrap().as_dict().unwrap().clone();
        resources.set("XObject", xobjects);
        dict.set("Resources", resources);
        let body = b"q 0.5 0 0 0.5 0 0 cm /Fm Do Q q 100 0 0 100 0 0 cm /Im Do Q".to_vec();
        let contents = document.add_object(Stream::new(Dictionary::new(), body));
        document
            .get_dictionary_mut(page)
            .unwrap()
            .set("Contents", Object::Reference(contents));
        // Half size: "Page 1" now starts at (36, 360).
        let report = redact_page(
            &mut document,
            0,
            &[Rect::new(30.0, 350.0, 200.0, 380.0)],
            &RedactOptions::default(),
        )
        .unwrap();
        assert_eq!(report.forms_rewritten, 1);
        assert_eq!(report.glyphs_removed, 6);
        assert_eq!(report.images_removed, 0);
        let report = redact_page(
            &mut document,
            0,
            &[Rect::new(50.0, 50.0, 60.0, 60.0)],
            &RedactOptions::default(),
        )
        .unwrap();
        assert_eq!(report.images_removed, 1);
        assert!(!content(&document).contains("/Im Do"));
        assert!(content(&document).contains("/Rx1 Do"));
    }
}
