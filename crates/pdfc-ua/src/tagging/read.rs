//! Reads pages into pieces: each shown text, picture and drawing with its
//! place on the page and the operations that make it.

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use pdfc_content::Page;
use pdfc_core::content::{ContentLimits, Operation, parse_content_positions};
use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream};
use pdfc_ops::std14::StandardFont;
use pdfc_raster::{Point, Transform};

use super::TagError;
use crate::cmap::{CMap, Code};
use crate::content::{Splitting, splitting};
use crate::fonts::{CidWidths, SimpleEncoding, unicode_of_name};

/// Most pieces of content in one document.
pub const TAG_PIECES_MAX: usize = 1 << 21;
/// Largest content of one page or form, in decoded bytes.
pub const TAG_CONTENT_BYTES_MAX: usize = 64 << 20;
/// Most decoded bytes read for one document, counting repeated forms.
const READ_BYTES_MAX: usize = 512 << 20;
/// Deepest nesting of forms looked into.
const FORM_DEPTH_MAX: usize = 16;
/// Deepest nesting of saved graphics states.
const STATES_MAX: usize = 1_024;
/// Most forms looked into while pages are read, counting repeated ones.
const FORM_CALLS_MAX: usize = 1 << 18;
/// Most characters kept of one piece.
const PIECE_CHARS_MAX: usize = 1 << 16;

/// How far a straight edge may lean, in points.
const STRAIGHT: f32 = 0.5;
/// Least gap in a string that divides words, in 1/1000 em.
const WORD_GAP: f32 = 160.0;
/// Most straight edges kept of one path.
const EDGES_MAX: usize = 1 << 16;

const FORCE_BOLD: i64 = 1 << 18;

/// Left, bottom, right and top.
pub(super) type Area = [f32; 4];

pub(super) const NOWHERE: Area = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];

pub(super) fn union(a: Area, b: Area) -> Area {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

/// A content stream that marks go into: the content of a page, or a form
/// that is drawn once.
#[derive(Clone, Debug)]
pub(super) struct Source {
    pub(super) page: u32,
    pub(super) form: Option<ObjectId>,
    /// Decoded length, to notice a document that has changed since.
    pub(super) len: usize,
}

#[derive(Clone, Debug)]
pub(super) struct Words {
    pub(super) text: String,
    /// Height of the letters' em box on the page.
    pub(super) size: f32,
    pub(super) bold: bool,
    pub(super) baseline: f32,
    /// Reads from left to right on the page as it is shown.
    pub(super) upright: bool,
}

#[derive(Clone, Debug)]
pub(super) enum Ink {
    Text(Words),
    /// An image, or a form with one. Images keep their object, which tells
    /// repeated ones apart from others.
    Picture(Option<ObjectId>),
    /// Lines and areas. `edges` are the horizontal and vertical ones;
    /// `plain` says that there are no others.
    Drawing {
        edges: Vec<Area>,
        plain: bool,
    },
}

#[derive(Clone, Debug)]
pub(super) struct Piece {
    pub(super) source: u32,
    /// Operations from the first that belongs to the piece to the last.
    pub(super) operations: Range<u32>,
    /// In the page as it is shown, from its lower left corner.
    pub(super) bounds: Area,
    /// Already marked as an artifact.
    pub(super) artifact: bool,
    pub(super) ink: Ink,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Sheet {
    pub(super) pieces: Vec<Piece>,
    pub(super) width: f32,
    pub(super) height: f32,
    /// From default user space to the page as it is shown.
    pub(super) view: Transform,
}

#[derive(Debug)]
struct TextFont<'a> {
    splitting: Splitting,
    unicode: Option<CMap>,
    simple: Option<SimpleEncoding<'a>>,
    /// Widths of simple fonts, in ems.
    widths: Vec<f32>,
    cid: Option<CidWidths>,
    bold: bool,
    vertical: bool,
}

impl<'a> TextFont<'a> {
    fn read(document: &'a Document<'a>, dict: &'a Dictionary<'a>) -> Self {
        let get = |dict: &'a Dictionary<'a>, key: &[u8]| dict.get_deref(key, document).ok();
        let kind = get(dict, b"Subtype")
            .and_then(|kind| kind.as_name().ok())
            .unwrap_or_default();
        let base = get(dict, b"BaseFont")
            .and_then(|name| name.as_name().ok())
            .unwrap_or_default();
        let descendant = get(dict, b"DescendantFonts").and_then(|list| {
            document
                .dereference(list.as_array().ok()?.first()?)
                .as_dict()
                .ok()
        });
        let descriptor = get(descendant.unwrap_or(dict), b"FontDescriptor")
            .and_then(|descriptor| descriptor.as_dict().ok());
        let number = |key: &[u8]| {
            descriptor
                .and_then(|descriptor| get(descriptor, key)?.as_f64().ok())
                .unwrap_or(0.0)
        };
        let lower = base.to_ascii_lowercase();
        let named = |part: &[u8]| lower.windows(part.len()).any(|window| window == part);
        let bold = [b"bold".as_slice(), b"black", b"heavy", b"demi"]
            .iter()
            .any(|part| named(part))
            || number(b"FontWeight") >= 600.0
            || number(b"Flags") as i64 & FORCE_BOLD != 0;
        let unicode = match get(dict, b"ToUnicode") {
            Some(Object::Stream(stream)) => CMap::read(stream).ok(),
            _ => None,
        };
        let mut font = Self {
            splitting: splitting(document, dict),
            unicode,
            simple: None,
            widths: Vec::new(),
            cid: descendant.map(|font| CidWidths::read(document, font)),
            bold,
            vertical: get(dict, b"Encoding")
                .and_then(|name| name.as_name().ok())
                .is_some_and(|name| name.ends_with(b"V")),
        };
        if descendant.is_some() {
            return font;
        }
        let (mut encoding, _) = SimpleEncoding::read(document, dict);
        encoding.default_to_standard();
        font.simple = Some(encoding);
        // Glyph space of Type 3 fonts has a scale of its own.
        let scale = if kind == b"Type3" {
            get(dict, b"FontMatrix")
                .and_then(|matrix| {
                    document
                        .dereference(matrix.as_array().ok()?.first()?)
                        .as_f64()
                        .ok()
                })
                .unwrap_or(0.001) as f32
        } else {
            0.001
        };
        let missing = number(b"MissingWidth") as f32 * 0.001;
        font.widths =
            if let Some(widths) = get(dict, b"Widths").and_then(|widths| widths.as_array().ok()) {
                let first = get(dict, b"FirstChar")
                    .and_then(|first| first.as_i64().ok())
                    .unwrap_or(0);
                (0..256)
                    .map(|code| {
                        usize::try_from(code - first)
                            .ok()
                            .and_then(|at| document.dereference(widths.get(at)?).as_f64().ok())
                            .map_or(missing, |width| width as f32 * scale)
                    })
                    .collect()
            } else {
                let standard = StandardFont::from_name(base).unwrap_or(StandardFont::Helvetica);
                (0..=255)
                    .map(|code| f32::from(standard.width(code)) * 0.001)
                    .collect()
            };
        font
    }

    fn next(&self, bytes: &[u8]) -> Option<(Code, usize)> {
        let whole = |len: usize| {
            let code = bytes.get(..len)?;
            let value = code
                .iter()
                .fold(0, |value, &byte| value << 8 | u32::from(byte));
            Some(((len as u8, value), len))
        };
        match &self.splitting {
            Splitting::One => whole(1),
            Splitting::Two | Splitting::Unknown => whole(2),
            Splitting::Mapped(map) => map.next(bytes).map(|code| (code, usize::from(code.0))),
            Splitting::Predefined(map) => match map.next(bytes) {
                Some(code) => Some((code, usize::from(code.0))),
                None => whole(usize::from(map.shortest()).min(bytes.len()).max(1)),
            },
        }
    }

    fn width(&self, code: Code) -> f32 {
        let Some(widths) = &self.cid else {
            return self.widths.get(code.1 as usize).copied().unwrap_or(0.0);
        };
        let cid = match &self.splitting {
            Splitting::Mapped(map) => map.cid(code).unwrap_or(0),
            Splitting::Predefined(map) => map.cid(code).map_or(0, u32::from),
            _ => code.1,
        };
        widths.of(cid) * 0.001
    }

    fn push_text(&self, code: Code, out: &mut String) {
        let units = self
            .unicode
            .as_ref()
            .and_then(|map| map.text(code))
            .or_else(|| unicode_of_name(self.simple.as_ref()?.name(code.1 as u8)?));
        match units {
            Some(units) => {
                out.extend(
                    char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)),
                );
            }
            None => out.push(char::REPLACEMENT_CHARACTER),
        }
    }
}

/// The part of the graphics state that places things.
#[derive(Clone)]
struct State<'a> {
    matrix: Transform,
    font: Option<Rc<TextFont<'a>>>,
    size: f32,
    spacing: f32,
    word: f32,
    scale: f32,
    leading: f32,
    rise: f32,
}

/// A path under construction.
struct Path {
    first: u32,
    /// The operation after the last one.
    end: u32,
    at: Point,
    start: Point,
    bounds: Area,
    edges: Vec<Area>,
    plain: bool,
}

pub(super) struct Reader<'a> {
    document: &'a Document<'a>,
    fonts: HashMap<*const Dictionary<'a>, Rc<TextFont<'a>>>,
    /// How often each form is drawn.
    drawn: HashMap<ObjectId, u32>,
    pub(super) sources: Vec<Source>,
    pieces: usize,
    calls: usize,
    read: usize,
}

fn numbers<const N: usize>(op: &Operation) -> Option<[f32; N]> {
    let mut out = [0.0; N];
    if op.operands.len() < N {
        return None;
    }
    for (value, operand) in out.iter_mut().zip(&op.operands) {
        *value = operand.as_f64().ok()? as f32;
    }
    out.iter().all(|value| value.is_finite()).then_some(out)
}

fn name_of(op: &Operation) -> Option<&[u8]> {
    op.operands.first()?.as_name().ok()
}

/// The box around the unit rectangle `area` after `matrix`.
fn placed(matrix: Transform, area: Area) -> Area {
    let mut out = NOWHERE;
    for (x, y) in [
        (area[0], area[1]),
        (area[2], area[1]),
        (area[0], area[3]),
        (area[2], area[3]),
    ] {
        let point = matrix.apply(Point { x, y });
        out = union(out, [point.x, point.y, point.x, point.y]);
    }
    out
}

fn resource<'a>(
    document: &'a Document<'a>,
    resources: Option<&'a Dictionary<'a>>,
    category: &[u8],
    name: &[u8],
) -> Option<&'a Object<'a>> {
    resources?
        .get_deref(category, document)
        .ok()?
        .as_dict()
        .ok()?
        .get(name)
        .ok()
}

/// The decoded content of a page. Its streams are read as one, with white
/// space between them.
pub(super) fn page_content(
    document: &Document<'_>,
    page: &Dictionary<'_>,
) -> Result<Vec<u8>, TagError> {
    let Ok(contents) = page.get_deref(b"Contents", document) else {
        return Ok(Vec::new());
    };
    let streams = match contents {
        Object::Array(streams) => streams.as_slice(),
        single => std::slice::from_ref(single),
    };
    let mut bytes = Vec::new();
    for stream in streams {
        let Ok(stream) = document.dereference(stream).as_stream() else {
            continue;
        };
        let left = TAG_CONTENT_BYTES_MAX - bytes.len();
        bytes.extend(stream_content(stream, left)?);
        if bytes.len() < TAG_CONTENT_BYTES_MAX {
            bytes.push(b'\n');
        }
    }
    Ok(bytes)
}

pub(super) fn stream_content(stream: &Stream<'_>, limit: usize) -> Result<Vec<u8>, TagError> {
    pdfc_content::data(stream, limit).map_err(|error| TagError::Content(error.to_string()))
}

pub(super) fn parse(bytes: &[u8]) -> Result<(Vec<Operation>, Vec<usize>), TagError> {
    parse_content_positions(bytes, &ContentLimits::default())
        .map_err(|error| TagError::Content(error.to_string()))
}

/// Whether a `BMC` or `BDC` operation starts an artifact.
fn starts_artifact(op: &Operation) -> bool {
    name_of(op) == Some(b"Artifact")
}

fn matrix_of(document: &Document<'_>, form: &Stream<'_>) -> Option<Transform> {
    let numbers = form
        .dict
        .get_deref(b"Matrix", document)
        .and_then(Object::as_array)
        .ok()?;
    let mut out = [0.0; 6];
    for (value, number) in out.iter_mut().zip(numbers) {
        *value = document.dereference(number).as_f64().ok()? as f32;
    }
    let [a, b, c, d, e, f] = out;
    (numbers.len() == 6).then_some(Transform::new(a, b, c, d, e, f))
}

/// A form that marks cannot go into, as one piece.
fn whole(id: Option<ObjectId>, part: &Sheet) -> Option<(Area, Ink)> {
    let bounds = part
        .pieces
        .iter()
        .fold(NOWHERE, |bounds, piece| union(bounds, piece.bounds));
    let mut shown: Option<Words> = None;
    let mut picture = false;
    for piece in &part.pieces {
        match &piece.ink {
            Ink::Text(text) => match &mut shown {
                Some(all) => {
                    if all.text.len() < PIECE_CHARS_MAX {
                        all.text.push(' ');
                        all.text.push_str(&text.text);
                    }
                    all.bold &= text.bold;
                    all.size = all.size.min(text.size);
                }
                None => shown = Some(text.clone()),
            },
            Ink::Picture(_) => picture = true,
            Ink::Drawing { plain, .. } => picture |= !plain,
        }
    }
    part.pieces.first()?;
    let ink = match shown {
        Some(text) => Ink::Text(text),
        None if picture => Ink::Picture(id),
        None => Ink::Drawing {
            edges: Vec::new(),
            plain: true,
        },
    };
    Some((bounds, ink))
}

impl Path {
    fn new(first: u32) -> Self {
        Self {
            first,
            end: first,
            at: Point { x: 0.0, y: 0.0 },
            start: Point { x: 0.0, y: 0.0 },
            bounds: NOWHERE,
            edges: Vec::new(),
            plain: true,
        }
    }

    fn reach(&mut self, point: Point) {
        self.bounds = union(self.bounds, [point.x, point.y, point.x, point.y]);
        self.at = point;
    }

    fn line_to(&mut self, point: Point) {
        let from = self.at;
        self.reach(from);
        self.reach(point);
        let edge = [
            from.x.min(point.x),
            from.y.min(point.y),
            from.x.max(point.x),
            from.y.max(point.y),
        ];
        if (edge[2] - edge[0]).min(edge[3] - edge[1]) <= STRAIGHT {
            if self.edges.len() < EDGES_MAX {
                self.edges.push(edge);
            }
        } else {
            self.plain = false;
        }
    }

    fn add(&mut self, matrix: Transform, op: &Operation) {
        let place = |x, y| matrix.apply(Point { x, y });
        match op.operator.as_slice() {
            b"m" => {
                if let Some([x, y]) = numbers(op) {
                    self.at = place(x, y);
                    self.start = self.at;
                }
            }
            b"l" => {
                if let Some([x, y]) = numbers(op) {
                    self.line_to(place(x, y));
                }
            }
            b"h" => self.line_to(self.start),
            b"re" => {
                if let Some([x, y, width, height]) = numbers(op) {
                    self.at = place(x, y);
                    self.start = self.at;
                    for (x, y) in [
                        (x + width, y),
                        (x + width, y + height),
                        (x, y + height),
                        (x, y),
                    ] {
                        self.line_to(place(x, y));
                    }
                }
            }
            // Curves: the control points bound them.
            _ => {
                self.plain = false;
                self.reach(self.at);
                let points = op.operands.as_chunks::<2>().0;
                for [x, y] in points {
                    if let (Ok(x), Ok(y)) = (x.as_f64(), y.as_f64()) {
                        self.reach(place(x as f32, y as f32));
                    }
                }
            }
        }
    }
}

/// Moves `text` over the strings of a text-showing operation and says what
/// they are and where they stand. `None` without a font.
fn show(state: &State<'_>, text: &mut Transform, op: &Operation) -> Option<(Area, Words)> {
    let font = state.font.as_ref()?;
    let mut shown = String::new();
    let start = Transform::new(state.size * state.scale, 0., 0., state.size, 0., state.rise)
        .then(*text)
        .then(state.matrix);
    let mut bounds = NOWHERE;
    let parts = match op.operands.last()? {
        Object::Array(parts) => parts.as_slice(),
        single => std::slice::from_ref(single),
    };
    let shift = |amount: f32| {
        if font.vertical {
            Transform::translate(0.0, amount)
        } else {
            Transform::translate(amount * state.scale, 0.0)
        }
    };
    for part in parts {
        let Ok(mut bytes) = part.as_str() else {
            if let Ok(back) = part.as_f64() {
                *text = shift(-back as f32 / 1000.0 * state.size).then(*text);
                // Many programs leave a gap in place of a space.
                if -back as f32 >= WORD_GAP && !shown.is_empty() && !shown.ends_with(' ') {
                    shown.push(' ');
                }
            }
            continue;
        };
        while let Some((code, len)) = font.next(bytes) {
            bytes = bytes.get(len.max(1)..).unwrap_or_default();
            let glyph =
                Transform::new(state.size * state.scale, 0., 0., state.size, 0., state.rise)
                    .then(*text)
                    .then(state.matrix);
            let width = font.width(code);
            let (area, advance) = if font.vertical {
                ([-0.5, -1.0, 0.5, 0.0], -state.size + state.spacing)
            } else {
                ([0.0, -0.2, width, 0.8], width * state.size + state.spacing)
            };
            let space = if code == (1, 32) { state.word } else { 0.0 };
            bounds = union(bounds, placed(glyph, area));
            *text = shift(advance + space).then(*text);
            if shown.len() < PIECE_CHARS_MAX {
                font.push_text(code, &mut shown);
            }
        }
    }
    if bounds[0] > bounds[2] {
        let origin = start.apply(Point { x: 0.0, y: 0.0 });
        bounds = [origin.x, origin.y, origin.x, origin.y];
    }
    let along = start.apply_vector(Point { x: 1.0, y: 0.0 });
    let up = start.apply_vector(Point { x: 0.0, y: 1.0 });
    let baseline = start.apply(Point { x: 0.0, y: 0.0 }).y;
    if !bounds.iter().all(|edge| edge.is_finite()) || !baseline.is_finite() {
        return None;
    }
    Some((
        bounds,
        Words {
            text: shown,
            size: up.x.hypot(up.y),
            bold: font.bold,
            baseline,
            upright: !font.vertical && along.x > 0.0 && along.y.abs() <= 0.1 * along.x,
        },
    ))
}

impl<'a> Reader<'a> {
    pub(super) fn new(document: &'a Document<'a>) -> Self {
        Self {
            document,
            fonts: HashMap::new(),
            drawn: HashMap::new(),
            sources: Vec::new(),
            pieces: 0,
            calls: 0,
            read: 0,
        }
    }

    /// Counts how often forms are drawn, so that marks only go into those
    /// drawn once.
    pub(super) fn count_forms(&mut self, pages: &[ObjectId]) -> Result<(), TagError> {
        for &id in pages {
            let Ok(page) = Page::from_id(self.document, id) else {
                continue;
            };
            let has_forms = |resources: Option<&'a Dictionary<'a>>| {
                resources
                    .and_then(|all| {
                        all.get_deref(b"XObject", self.document)
                            .ok()?
                            .as_dict()
                            .ok()
                    })
                    .is_some_and(|list| list.iter().any(|(_, object)| self.form(object).is_some()))
            };
            if has_forms(page.resources()) {
                let bytes = page_content(self.document, page.dict())?;
                self.count_in(&bytes, page.resources(), 0)?;
            }
        }
        Ok(())
    }

    /// Counts decoded bytes, each time they are read.
    fn charge(&mut self, bytes: usize) -> Result<(), TagError> {
        self.read = self.read.saturating_add(bytes);
        if self.read > READ_BYTES_MAX {
            return Err(TagError::Limit("decoded content"));
        }
        Ok(())
    }

    fn form(&self, object: &'a Object<'a>) -> Option<&'a Stream<'a>> {
        let stream = self.document.dereference(object).as_stream().ok()?;
        stream
            .dict
            .get_deref(b"Subtype", self.document)
            .and_then(Object::as_name)
            .is_ok_and(|kind| kind == b"Form")
            .then_some(stream)
    }

    fn count_in(
        &mut self,
        bytes: &[u8],
        resources: Option<&'a Dictionary<'a>>,
        depth: usize,
    ) -> Result<(), TagError> {
        self.charge(bytes.len())?;
        for op in &parse(bytes)?.0 {
            if op.operator != b"Do" {
                continue;
            }
            let Some(object) =
                name_of(op).and_then(|name| resource(self.document, resources, b"XObject", name))
            else {
                continue;
            };
            let Some(form) = self.form(object) else {
                continue;
            };
            let count = object
                .as_reference()
                .map(|id| self.drawn.entry(id).or_default());
            if let Ok(count) = count {
                *count += 1;
                // What a repeated form holds is repeated as well.
                if *count > 2 {
                    continue;
                }
            }
            self.calls += 1;
            if self.calls > FORM_CALLS_MAX {
                return Err(TagError::Limit("forms"));
            }
            if depth < FORM_DEPTH_MAX {
                let bytes = stream_content(form, TAG_CONTENT_BYTES_MAX)?;
                self.count_in(&bytes, self.resources_of(form).or(resources), depth + 1)?;
            }
        }
        Ok(())
    }

    fn resources_of(&self, form: &'a Stream<'a>) -> Option<&'a Dictionary<'a>> {
        form.dict
            .get_deref(b"Resources", self.document)
            .and_then(Object::as_dict)
            .ok()
    }

    pub(super) fn page(&mut self, number: u32, id: ObjectId) -> Result<Sheet, TagError> {
        let page = Page::from_id(self.document, id)
            .map_err(|error| TagError::Content(error.to_string()))?;
        let [left, bottom, right, top] = page.bounds;
        let (width, height) = (right - left, top - bottom);
        let (view, width, height) = match page.rotation {
            90 => (
                Transform::new(0., -1., 1., 0., -bottom, right),
                height,
                width,
            ),
            180 => (Transform::new(-1., 0., 0., -1., right, top), width, height),
            270 => (Transform::new(0., 1., -1., 0., top, -left), height, width),
            _ => (Transform::translate(-left, -bottom), width, height),
        };
        let mut sheet = Sheet {
            pieces: Vec::new(),
            width,
            height,
            view,
        };
        let bytes = page_content(self.document, page.dict())?;
        let source = self.sources.len() as u32;
        self.sources.push(Source {
            page: number,
            form: None,
            len: bytes.len(),
        });
        let state = State {
            matrix: view,
            font: None,
            size: 0.0,
            spacing: 0.0,
            word: 0.0,
            scale: 1.0,
            leading: 0.0,
            rise: 0.0,
        };
        self.stream(
            &bytes,
            page.resources(),
            state,
            source,
            0,
            false,
            &mut sheet,
        )?;
        Ok(sheet)
    }

    fn paint(&mut self, sheet: &mut Sheet, piece: Piece) -> Result<(), TagError> {
        self.pieces += 1;
        if self.pieces > TAG_PIECES_MAX {
            return Err(TagError::Limit("pieces of content"));
        }
        sheet.pieces.push(piece);
        Ok(())
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)] // one operator after the other
    fn stream(
        &mut self,
        bytes: &[u8],
        resources: Option<&'a Dictionary<'a>>,
        mut state: State<'a>,
        source: u32,
        depth: usize,
        within_artifact: bool,
        sheet: &mut Sheet,
    ) -> Result<(), TagError> {
        self.charge(bytes.len())?;
        let (operations, _) = parse(bytes)?;
        let mut saved = Vec::new();
        let (mut line, mut text) = (Transform::IDENTITY, Transform::IDENTITY);
        let mut path: Option<Path> = None;
        let mut marks = vec![within_artifact];
        for (index, op) in operations.iter().enumerate() {
            let at = index as u32;
            let artifact = *marks.last().unwrap_or(&false);
            let piece = |bounds: Area, first: u32, ink: Ink| Piece {
                source,
                operations: first..at + 1,
                bounds,
                artifact,
                ink,
            };
            match op.operator.as_slice() {
                b"q" => {
                    if saved.len() == STATES_MAX {
                        return Err(TagError::Limit("saved graphics states"));
                    }
                    saved.push(state.clone());
                }
                b"Q" => {
                    if let Some(before) = saved.pop() {
                        state = before;
                    }
                }
                b"cm" => {
                    if let Some([a, b, c, d, e, f]) = numbers(op) {
                        state.matrix = Transform::new(a, b, c, d, e, f).then(state.matrix);
                    }
                }
                b"BMC" | b"BDC" => marks.push(artifact || starts_artifact(op)),
                b"EMC" => {
                    if marks.len() > 1 {
                        marks.pop();
                    }
                }
                b"BT" => (line, text) = (Transform::IDENTITY, Transform::IDENTITY),
                b"Tf" => {
                    if let [name, size] = op.operands.as_slice()
                        && let (Ok(name), Ok(size)) = (name.as_name(), size.as_f64())
                    {
                        state.size = size as f32;
                        state.font = resource(self.document, resources, b"Font", name)
                            .and_then(|font| self.document.dereference(font).as_dict().ok())
                            .map(|dict| {
                                let font =
                                    self.fonts.entry(std::ptr::from_ref(dict)).or_insert_with(
                                        || Rc::new(TextFont::read(self.document, dict)),
                                    );
                                Rc::clone(font)
                            });
                    }
                }
                b"Tc" => state.spacing = numbers(op).map_or(state.spacing, |[n]| n),
                b"Tw" => state.word = numbers(op).map_or(state.word, |[n]| n),
                b"Tz" => state.scale = numbers(op).map_or(state.scale, |[n]| n / 100.0),
                b"TL" => state.leading = numbers(op).map_or(state.leading, |[n]| n),
                b"Ts" => state.rise = numbers(op).map_or(state.rise, |[n]| n),
                b"Td" | b"TD" => {
                    if let Some([x, y]) = numbers(op) {
                        if op.operator == b"TD" {
                            state.leading = -y;
                        }
                        line = Transform::translate(x, y).then(line);
                        text = line;
                    }
                }
                b"Tm" => {
                    if let Some([a, b, c, d, e, f]) = numbers(op) {
                        line = Transform::new(a, b, c, d, e, f);
                        text = line;
                    }
                }
                b"T*" => {
                    line = Transform::translate(0.0, -state.leading).then(line);
                    text = line;
                }
                b"Tj" | b"TJ" | b"'" | b"\"" => {
                    if op.operator == b"\""
                        && let Some([word, spacing]) = numbers(op)
                    {
                        (state.word, state.spacing) = (word, spacing);
                    }
                    if matches!(op.operator.as_slice(), b"'" | b"\"") {
                        line = Transform::translate(0.0, -state.leading).then(line);
                        text = line;
                    }
                    if let Some((bounds, shown)) = show(&state, &mut text, op) {
                        self.paint(sheet, piece(bounds, at, Ink::Text(shown)))?;
                    }
                }
                b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re" => {
                    let path = path.get_or_insert_with(|| Path::new(at));
                    // Some programs start a path and draw something else
                    // before they go on: a mark must not reach over that.
                    if path.end != at {
                        path.first = at;
                    }
                    path.end = at + 1;
                    path.add(state.matrix, op);
                }
                b"n" => path = None,
                b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" => {
                    let mut path = path.take().unwrap_or_else(|| Path::new(at));
                    if path.bounds[0] > path.bounds[2] {
                        path.bounds = [0.0; 4];
                    }
                    if path.end != at {
                        path.first = at;
                    }
                    let ink = Ink::Drawing {
                        edges: path.edges,
                        plain: path.plain,
                    };
                    self.paint(sheet, piece(path.bounds, path.first, ink))?;
                }
                b"sh" => {
                    let whole = [0.0, 0.0, sheet.width, sheet.height];
                    let ink = Ink::Drawing {
                        edges: Vec::new(),
                        plain: true,
                    };
                    self.paint(sheet, piece(whole, at, ink))?;
                }
                b"BI" => {
                    let bounds = placed(state.matrix, [0.0, 0.0, 1.0, 1.0]);
                    self.paint(sheet, piece(bounds, at, Ink::Picture(None)))?;
                }
                b"Do" => {
                    let Some(object) = name_of(op)
                        .and_then(|name| resource(self.document, resources, b"XObject", name))
                    else {
                        continue;
                    };
                    let id = object.as_reference().ok();
                    let Some(form) = self.form(object) else {
                        let bounds = placed(state.matrix, [0.0, 0.0, 1.0, 1.0]);
                        self.paint(sheet, piece(bounds, at, Ink::Picture(id)))?;
                        continue;
                    };
                    self.calls += 1;
                    if self.calls > FORM_CALLS_MAX {
                        return Err(TagError::Limit("forms"));
                    }
                    if depth == FORM_DEPTH_MAX {
                        return Err(TagError::Limit("nested forms"));
                    }
                    let bytes = stream_content(form, TAG_CONTENT_BYTES_MAX)?;
                    let mut inner = state.clone();
                    if let Some(own) = matrix_of(self.document, form) {
                        inner.matrix = own.then(inner.matrix);
                    }
                    let own = self.resources_of(form).or(resources);
                    if let Some(id) = id.filter(|id| self.drawn.get(id) == Some(&1)) {
                        let within = self.sources.len() as u32;
                        let page = self.sources[source as usize].page;
                        self.sources.push(Source {
                            page,
                            form: Some(id),
                            len: bytes.len(),
                        });
                        self.stream(&bytes, own, inner, within, depth + 1, artifact, sheet)?;
                    } else {
                        let mut part = Sheet {
                            pieces: Vec::new(),
                            width: sheet.width,
                            height: sheet.height,
                            view: sheet.view,
                        };
                        self.stream(&bytes, own, inner, source, depth + 1, artifact, &mut part)?;
                        if let Some((bounds, ink)) = whole(id, &part) {
                            self.paint(sheet, piece(bounds, at, ink))?;
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}
