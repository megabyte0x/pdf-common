//! Signatures that show on a page: where the signature stands and what is
//! drawn there (ISO 32000-2 §12.7.5.5 and §12.5.5).
//!
//! What a signature shows is decoration. It is covered by the signature
//! like the rest of the file, but it proves nothing: a reader has to
//! check the signature itself.
//!
//! ```
//! use pdfc_sign::signing::SigningOptions;
//! use pdfc_sign::visible::{Look, Place, Visible, description};
//!
//! let options = SigningOptions {
//!     signer_name: Some("Ada Lovelace"),
//!     reason: Some("I approve this document"),
//!     time: Some(1_767_225_600),
//!     ..SigningOptions::default()
//! };
//! let lines = description(&options);
//! assert_eq!(lines[0], "Digitally signed by Ada Lovelace");
//! let visible = Visible {
//!     place: Some(Place { page: 0, rect: [72.0, 72.0, 252.0, 122.0] }),
//!     look: Look::Text(&lines),
//!     tooltip: None,
//! };
//! assert!(visible.place.is_some());
//! ```

use std::borrow::Cow;

use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};
use pdfc_ops::nametree::read_number_tree;
use pdfc_ops::std14::StandardFont;
use pdfc_ops::xobject::{import_page, page_to_form_bounded};

use crate::SignError;
use crate::signing::{SigningOptions, civil_time};

/// Most bytes of page content drawn for a signature.
pub const LOOK_CONTENT_MAX: usize = 32 << 20;
/// Largest text size used, in points.
const TEXT_SIZE_MAX: f64 = 12.0;
/// Smallest text size used, in points.
const TEXT_SIZE_MIN: f64 = 4.0;
/// Steps between them.
const TEXT_SIZE_STEP: f64 = 0.5;
/// Distance of the text from the edge, in points.
const TEXT_MARGIN: f64 = 2.0;
/// Distance between lines, as a multiple of the text size.
const LINE_HEIGHT: f64 = 1.2;

/// A signature that is shown on a page.
#[derive(Debug, Clone, Copy)]
pub struct Visible<'a> {
    /// Where it stands. `None` uses the rectangle of the signature field
    /// that is being signed, which must have one.
    pub place: Option<Place>,
    /// What is drawn there.
    pub look: Look<'a>,
    /// What assistive technology says for the field (`/TU`). Without one,
    /// a new field gets "Signature of" and the signer's name.
    pub tooltip: Option<&'a str>,
}

/// A rectangle on a page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    /// The page, counted from 0.
    pub page: usize,
    /// Left, bottom, right and top in the page's own coordinates: points
    /// from the lower left corner of a page that is not rotated. The
    /// drawing stands upright on a rotated page too.
    pub rect: [f64; 4],
}

/// What a visible signature draws.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum Look<'a> {
    /// Lines of text in Helvetica, as large as fits (4 to 12 points), with
    /// long lines broken between words. The font is not embedded, and has
    /// the characters of Windows-1252 only. See [`description`] for the
    /// usual lines.
    Text(&'a [String]),
    /// A page of another PDF, scaled to fit and centred: a drawn
    /// signature, a stamp, or text in any script with its own embedded
    /// font.
    Page {
        /// The PDF. It must open without a password.
        pdf: &'a [u8],
        /// The page, counted from 0.
        page: usize,
    },
}

/// The lines that a visible signature usually shows: who signed, when,
/// why and where, as far as `options` say so.
#[must_use]
pub fn description(options: &SigningOptions<'_>) -> Vec<String> {
    let mut lines = vec![match options.signer_name {
        Some(name) => format!("Digitally signed by {name}"),
        None => "Digitally signed".to_owned(),
    }];
    if let Some(time) = options.time {
        let [year, month, day, hour, minute, second] = civil_time(time);
        lines.push(format!(
            "Date: {year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} UTC"
        ));
    }
    for (label, entry) in [("Reason", options.reason), ("Location", options.location)] {
        if let Some(entry) = entry {
            lines.push(format!("{label}: {entry}"));
        }
    }
    lines
}

const STRUCTURE: SignError = SignError::Malformed("document structure");

impl Place {
    /// The rectangle with its corners in order, when it has an area.
    fn corners(rect: [f64; 4]) -> Result<[f64; 4], SignError> {
        let [xa, ya, xb, yb] = rect;
        let sorted = [xa.min(xb), ya.min(yb), xa.max(xb), ya.max(yb)];
        let usable = rect
            .iter()
            .all(|value| value.is_finite() && value.abs() < 1e7)
            && sorted[2] - sorted[0] >= 1.0
            && sorted[3] - sorted[1] >= 1.0;
        usable
            .then_some(sorted)
            .ok_or(SignError::Malformed("rectangle for the signature"))
    }
}

/// The rotation of `page` in degrees clockwise: 0, 90, 180 or 270.
fn rotation(document: &Document<'_>, page: ObjectId) -> i64 {
    let mut node = page;
    // Bounded: a page tree this deep is not read elsewhere either.
    for _ in 0..64 {
        let Ok(dict) = document.get_dictionary(node) else {
            break;
        };
        if let Ok(rotate) = dict.get_deref(b"Rotate", document).and_then(Object::as_i64) {
            return rotate.rem_euclid(360) / 90 * 90;
        }
        match dict.get(b"Parent").and_then(Object::as_reference) {
            Ok(parent) => node = parent,
            Err(_) => break,
        }
    }
    0
}

/// Where a visible signature is drawn: its rectangle and the rotation of
/// the page there.
pub(crate) struct Spot {
    rect: [f64; 4],
    rotate: i64,
}

impl Spot {
    /// A place on a page of `document`, with the page's id.
    pub(crate) fn at(document: &Document<'_>, place: Place) -> Result<(ObjectId, Self), SignError> {
        let page = *document
            .page_ids()
            .get(place.page)
            .ok_or(SignError::Malformed("page for the signature"))?;
        let rect = Place::corners(place.rect)?;
        let rotate = rotation(document, page);
        Ok((page, Self { rect, rotate }))
    }

    /// The rectangle of the widget `widget`.
    pub(crate) fn of_widget(document: &Document<'_>, widget: ObjectId) -> Result<Self, SignError> {
        let dict = document.get_dictionary(widget).map_err(|_| STRUCTURE)?;
        let numbers: Vec<f64> = dict
            .get_deref(b"Rect", document)
            .and_then(Object::as_array)
            .map(|items| {
                let numbers = items.iter().map(|item| document.dereference(item).as_f64());
                numbers.filter_map(Result::ok).collect()
            })
            .unwrap_or_default();
        let rect = <[f64; 4]>::try_from(numbers)
            .map_err(|_| SignError::Malformed("rectangle for the signature"))?;
        let page = dict.get(b"P").and_then(Object::as_reference);
        let page = page.ok().or_else(|| page_of(document, widget));
        Ok(Self {
            rect: Place::corners(rect)?,
            rotate: page.map_or(0, |page| rotation(document, page)),
        })
    }

    pub(crate) fn rect_object(&self) -> Object<'static> {
        Object::Array(self.rect.iter().map(|&value| number(value)).collect())
    }

    /// Width and height as the reader sees them.
    fn size(&self) -> (f64, f64) {
        let (width, height) = (self.rect[2] - self.rect[0], self.rect[3] - self.rect[1]);
        if self.rotate == 90 || self.rotate == 270 {
            (height, width)
        } else {
            (width, height)
        }
    }
}

/// The page whose annotations list `widget`.
fn page_of(document: &Document<'_>, widget: ObjectId) -> Option<ObjectId> {
    document.page_ids().into_iter().find(|&page| {
        document
            .get_dictionary(page)
            .and_then(|page| page.get_deref(b"Annots", document)?.as_array())
            .is_ok_and(|annotations| annotations.contains(&Object::Reference(widget)))
    })
}

fn number(value: f64) -> Object<'static> {
    // Five decimals are finer than any device; a whole number stays one.
    let rounded = (value * 1e5).round() / 1e5;
    if rounded.fract() == 0.0 {
        Object::Integer(rounded as i64)
    } else {
        Object::Real(rounded)
    }
}

/// `value` as a content stream spells it.
fn spelled(value: f64) -> String {
    match number(value) {
        Object::Integer(value) => value.to_string(),
        Object::Real(value) => value.to_string(),
        _ => unreachable!("a number"),
    }
}

/// Makes the appearance dictionary (`/AP`) of a signature at `spot`.
pub(crate) fn appearance(
    document: &mut Document<'_>,
    spot: &Spot,
    look: Look<'_>,
) -> Result<Dictionary<'static>, SignError> {
    let (width, height) = spot.size();
    let (content, resources) = match look {
        Look::Text(lines) => text_look(document, lines, width, height)?,
        Look::Page { pdf, page } => page_look(document, pdf, page, width, height)?,
    };
    let mut form = Dictionary::with_capacity(8);
    form.set("Type", Object::name("XObject"));
    form.set("Subtype", Object::name("Form"));
    let corner = [0.0, 0.0, width, height];
    form.set("BBox", Object::Array(corner.map(number).to_vec()));
    // Turned against the rotation of the page. Where the turned box lies
    // does not matter: a reader moves it into the rectangle.
    let turned: Option<[i64; 6]> = match spot.rotate {
        90 => Some([0, 1, -1, 0, 0, 0]),
        180 => Some([-1, 0, 0, -1, 0, 0]),
        270 => Some([0, -1, 1, 0, 0, 0]),
        _ => None,
    };
    if let Some(matrix) = turned {
        let matrix = matrix.map(Object::Integer).to_vec();
        form.set("Matrix", Object::Array(matrix));
    }
    form.set("Resources", resources);
    let mut stream = Stream::new(form, content);
    stream.compress(6);
    let form = document.add_object(stream);
    Ok(Dictionary::from_iter([("N", Object::Reference(form))]))
}

/// Breaks `line` between words so that every part is at most `width`
/// points wide, or `None` when a word is wider.
fn wrap(font: StandardFont, line: &[u8], size: f64, width: f64) -> Option<Vec<Vec<u8>>> {
    let mut parts: Vec<Vec<u8>> = Vec::new();
    let mut current: Vec<u8> = Vec::new();
    for word in line.split(|&byte| byte == b' ').filter(|w| !w.is_empty()) {
        if font.text_width(word, size) > width {
            return None;
        }
        let mut longer = current.clone();
        if !longer.is_empty() {
            longer.push(b' ');
        }
        longer.extend_from_slice(word);
        if font.text_width(&longer, size) > width {
            parts.push(std::mem::replace(&mut current, word.to_vec()));
        } else {
            current = longer;
        }
    }
    parts.push(current);
    Some(parts)
}

type Drawing = (Vec<u8>, Dictionary<'static>);

fn text_look(
    document: &mut Document<'_>,
    lines: &[String],
    width: f64,
    height: f64,
) -> Result<Drawing, SignError> {
    let font = StandardFont::Helvetica;
    let encoded: Option<Vec<Vec<u8>>> = lines
        .iter()
        .map(|line| font.encode_checked(line).map(Cow::into_owned))
        .collect();
    let encoded = encoded.ok_or(SignError::Unsupported(
        "text outside Windows-1252 in a signature: draw it as a page",
    ))?;
    let (wide, high) = (width - 2.0 * TEXT_MARGIN, height - 2.0 * TEXT_MARGIN);
    let steps = ((TEXT_SIZE_MAX - TEXT_SIZE_MIN) / TEXT_SIZE_STEP) as u32;
    let fitted = (0..=steps).find_map(|step| {
        let size = TEXT_SIZE_MAX - f64::from(step) * TEXT_SIZE_STEP;
        let lines: Option<Vec<_>> = encoded
            .iter()
            .map(|line| wrap(font, line, size, wide))
            .collect();
        let lines = lines?.concat();
        (lines.len() as f64 * size * LINE_HEIGHT <= high).then_some((size, lines))
    });
    let (size, lines) =
        fitted.ok_or(SignError::TooLarge("text for the rectangle of a signature"))?;
    let leading = size * LINE_HEIGHT;
    // The block stands in the middle of the height.
    let used = lines.len() as f64 * leading;
    let first = f64::midpoint(height, used) - size;
    let mut content = format!(
        "q BT /Helv {} Tf {} TL {} {} Td 0 g\n",
        spelled(size),
        spelled(leading),
        spelled(TEXT_MARGIN),
        spelled(first)
    )
    .into_bytes();
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            content.extend_from_slice(b"T* ");
        }
        content.push(b'(');
        for &byte in line {
            if matches!(byte, b'(' | b')' | b'\\') {
                content.push(b'\\');
            }
            content.push(byte);
        }
        content.extend_from_slice(b") Tj\n");
    }
    content.extend_from_slice(b"ET Q");
    let font = font.add_to(document);
    let fonts = Dictionary::from_iter([("Helv", Object::Reference(font))]);
    let resources = Dictionary::from_iter([("Font", Object::Dictionary(fonts))]);
    Ok((content, resources))
}

fn page_look(
    document: &mut Document<'_>,
    pdf: &[u8],
    page: usize,
    width: f64,
    height: f64,
) -> Result<Drawing, SignError> {
    let unusable = SignError::Malformed("PDF with the look of a signature");
    let source = Document::load(pdf).map_err(|_| unusable)?;
    if source.is_encrypted() {
        return Err(unusable);
    }
    let copy = import_page(document, &source, page).map_err(|_| unusable)?;
    let mut remaining = LOOK_CONTENT_MAX;
    let form = page_to_form_bounded(document, copy, &mut remaining).map_err(|_| unusable)?;
    // The page itself is not part of the document.
    document.objects.remove(&copy);
    if form.width_pt <= 0.0 || form.height_pt <= 0.0 {
        return Err(unusable);
    }
    let scale = (width / form.width_pt).min(height / form.height_pt);
    let x = (width - form.width_pt * scale) / 2.0;
    let y = (height - form.height_pt * scale) / 2.0;
    let scale = spelled(scale);
    let content = format!(
        "q {scale} 0 0 {scale} {} {} cm /Look Do Q",
        spelled(x),
        spelled(y)
    );
    let forms = Dictionary::from_iter([("Look", Object::Reference(form.id))]);
    let resources = Dictionary::from_iter([("XObject", Object::Dictionary(forms))]);
    Ok((content.into_bytes(), resources))
}

/// Gives the new widget `widget` on `page` a tag, when the document is
/// tagged: a `/Form` element after everything else, in the reading order
/// and in the parent tree. A tree that cannot take it is left as it is.
pub(crate) fn tag_widget(document: &mut Document<'_>, page: ObjectId, widget: ObjectId) {
    let _ = try_tag(document, page, widget);
}

fn try_tag(document: &mut Document<'_>, page: ObjectId, widget: ObjectId) -> Option<()> {
    let catalog = document.catalog().ok()?;
    let root_id = catalog.get(b"StructTreeRoot").ok()?.as_reference().ok()?;
    let root = document.get_dictionary(root_id).ok()?;
    // Inside the one element that holds the document, or beside several.
    let mut parent = root_id;
    let mut namespace = None;
    let only = match document.dereference(root.get(b"K").ok()?) {
        Object::Array(items) if items.len() == 1 => items.first(),
        Object::Array(_) => None,
        _ => root.get(b"K").ok(),
    };
    if let Some(Object::Reference(id)) = only
        && let Ok(element) = document.get_dictionary(*id)
        && element.get(b"S").and_then(Object::as_name).is_ok()
    {
        parent = *id;
        namespace = element.get(b"NS").ok().cloned().map(Object::into_owned);
    }
    // A key past every other one, so that the tree stays sorted.
    let tree = root.get(b"ParentTree").ok()?;
    let entries = read_number_tree(document, tree);
    let highest = entries.last().map_or(-1, |(key, _)| *key);
    let stated = root.get_deref(b"ParentTreeNextKey", document);
    let stated = stated.and_then(Object::as_i64).unwrap_or(0);
    let key = highest.checked_add(1)?.max(stated).max(0);
    let next = key.checked_add(1)?;
    let tree_id = tree.as_reference().ok();
    let has_kids = document.dereference(tree).as_dict().ok()?.has(b"Kids");

    let reference = Dictionary::from_iter([
        ("Type", Object::name("OBJR")),
        ("Obj", Object::Reference(widget)),
    ]);
    let mut element = Dictionary::from_iter([
        ("Type", Object::name("StructElem")),
        ("S", Object::name("Form")),
        ("P", Object::Reference(parent)),
        ("Pg", Object::Reference(page)),
        ("K", Object::Dictionary(reference)),
    ]);
    if let Some(namespace) = namespace {
        element.set("NS", namespace);
    }
    let element = Object::Reference(document.add_object(element));

    // The parent tree: one more entry, or one more leaf below the root.
    let pair = [Object::Integer(key), element.clone()];
    let place = tree_id.map_or((root_id, true), |id| (id, false));
    if has_kids {
        let limits = Object::Array(vec![Object::Integer(key); 2]);
        let leaf =
            Dictionary::from_iter([("Limits", limits), ("Nums", Object::Array(pair.to_vec()))]);
        let leaf = Object::Reference(document.add_object(leaf));
        append(document, place, b"Kids", [leaf])?;
    } else {
        append(document, place, b"Nums", pair)?;
    }
    append(document, (parent, false), b"K", [element])?;
    document
        .get_dictionary_mut(root_id)
        .ok()?
        .set("ParentTreeNextKey", next);
    document
        .get_dictionary_mut(widget)
        .ok()?
        .set("StructParent", key);
    Some(())
}

/// Appends `items` to the array under `key` of the object `id`, or of its
/// direct `/ParentTree` when `in_tree`. A single value becomes an array.
fn append<'a, const N: usize>(
    document: &mut Document<'a>,
    (id, in_tree): (ObjectId, bool),
    key: &[u8],
    items: [Object<'a>; N],
) -> Option<()> {
    let mut dict = document.get_dictionary_mut(id).ok()?;
    if in_tree {
        dict = dict.get_mut(b"ParentTree").ok()?.as_dict_mut().ok()?;
    }
    let shared = match dict.get_optional(key) {
        Some(Object::Reference(id)) => Some(*id),
        _ => None,
    };
    if let Some(shared) = shared
        && let Ok(Object::Array(array)) = document.get_object_mut(shared)
    {
        array.extend(items);
        return Some(());
    }
    let mut dict = document.get_dictionary_mut(id).ok()?;
    if in_tree {
        dict = dict.get_mut(b"ParentTree").ok()?.as_dict_mut().ok()?;
    }
    let mut array = match dict.remove(key) {
        Some(Object::Array(array)) => array,
        Some(Object::Null) | None => Vec::new(),
        Some(single) => vec![single],
    };
    array.extend(items);
    dict.set(key, Object::Array(array));
    Some(())
}

/// The tooltip of a new field.
pub(crate) fn tooltip(visible: &Visible<'_>, options: &SigningOptions<'_>) -> Object<'static> {
    let text = match (visible.tooltip, options.signer_name) {
        (Some(text), _) => text.to_owned(),
        (None, Some(name)) => format!("Signature of {name}"),
        (None, None) => "Signature".to_owned(),
    };
    Object::String(
        pdfc_encoding::pdf::encode_text_string(&text),
        StringFormat::Literal,
    )
}
