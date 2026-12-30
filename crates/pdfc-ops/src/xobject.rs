//! Turning pages into form `XObjects` (ISO 32000-2 §8.10), the building
//! block of n-up, booklets and PDF watermarks, and importing a page from
//! another document.

use std::collections::{HashMap, HashSet, VecDeque};

use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream};

use crate::doc::{self, inherited, rotation};
use crate::error::{OpsError, OpsResult, invalid};
use crate::geom::{Matrix, Rect};
use crate::subset::remap_references;

/// A page captured as a form `XObject`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageForm {
    /// The form `XObject`.
    pub id: ObjectId,
    /// Width as displayed (after the page's `/Rotate`), in points.
    pub width_pt: f64,
    /// Height as displayed, in points.
    pub height_pt: f64,
}

/// The matrix that maps the visible area `crop` of a page rotated by
/// `rotate` degrees clockwise onto `[0, w] x [0, h]` as displayed.
#[must_use]
pub fn display_matrix(crop: &Rect, rotate: i64) -> Matrix {
    let (x0, y0, x1, y1) = (crop.x0, crop.y0, crop.x1, crop.y1);
    let (a, b, c, d, e, f) = match rotate.rem_euclid(360) {
        90 => (0.0, -1.0, 1.0, 0.0, -y0, x1),
        180 => (-1.0, 0.0, 0.0, -1.0, x1, y1),
        270 => (0.0, 1.0, -1.0, 0.0, y1, -x0),
        _ => (1.0, 0.0, 0.0, 1.0, -x0, -y0),
    };
    Matrix { a, b, c, d, e, f }
}

const STREAMS_MAX: usize = 1024;
const ENCODED_BYTES_MAX: usize = 64 << 20;
const DECODED_BYTES_MAX: usize = 32 << 20;

fn form_streams<'s, 'a>(document: &'s Document<'a>, page: ObjectId) -> OpsResult<&'s [Object<'a>]> {
    let dict = document.get_dictionary(page)?;
    let Ok(contents) = dict.get(b"Contents") else {
        return Ok(&[]);
    };
    match document.dereference(contents) {
        Object::Array(items) if items.len() > STREAMS_MAX => Err(OpsError::Limit("form streams")),
        Object::Array(items) => Ok(items),
        Object::Stream(_) => Ok(std::slice::from_ref(contents)),
        _ => Err(invalid("invalid form contents")),
    }
}

/// Decodes one of several content streams. `strict` admits plain and
/// single-Flate streams only; otherwise every filter this workspace has a
/// decoder for will do.
fn decode_part(source: &Stream<'_>, limit: usize, strict: bool) -> OpsResult<Vec<u8>> {
    match doc::decode_strict(source, limit) {
        Err(OpsError::Unsupported(_)) if !strict && !source.dict.has(b"F") => {
            let options = pdfc_core::DecodeOptions { max_output: limit };
            source
                .decode(&options)?
                .into_data()
                .ok_or_else(|| invalid("page content is a picture"))
        }
        decoded => decoded,
    }
}

fn form_stream<'a>(
    document: &Document<'a>,
    page: ObjectId,
    mut dict: Dictionary<'a>,
    budget: Option<&mut usize>,
) -> OpsResult<Stream<'a>> {
    let streams = form_streams(document, page)?;
    let mut local = ENCODED_BYTES_MAX + DECODED_BYTES_MAX;
    let validate_single = budget.is_some();
    let remaining = budget.unwrap_or(&mut local);
    let mut encoded_left = ENCODED_BYTES_MAX;
    let mut decoded = Vec::new();
    for item in streams {
        let source = document.dereference(item).as_stream()?;
        let length = source.content.len();
        encoded_left = encoded_left
            .checked_sub(length)
            .ok_or(OpsError::Limit("encoded form streams"))?;
        *remaining = remaining
            .checked_sub(length)
            .ok_or(OpsError::Limit("document budget"))?;
        if streams.len() == 1 {
            // The builder validates even a single stream. Other callers can reuse
            // encoded bytes without needing a decoder for their filter chain.
            if validate_single {
                let part = doc::decode_strict(source, (*remaining).min(DECODED_BYTES_MAX))?;
                *remaining -= part.len();
            }
            for key in [b"Filter".as_slice(), b"DecodeParms"] {
                if let Ok(value) = source.dict.get(key) {
                    dict.set(key, value.clone());
                }
            }
            return Ok(Stream {
                content: source.content.clone(),
                dict,
            });
        }
        let limit = (*remaining).min(DECODED_BYTES_MAX.saturating_sub(decoded.len()));
        let part = decode_part(source, limit, validate_single)?;
        debug_assert!(part.len() <= limit);
        *remaining -= part.len();
        // The parts are read with white space between them (ISO 32000-2
        // §7.8.2), so `Q` ending one and `q` starting the next are two
        // operators. Other boundaries need no help and get none: a string or
        // an inline image that runs on keeps its bytes.
        let apart = pdfc_core::content::needs_space(&decoded, &part);
        decoded
            .try_reserve(part.len() + 1)
            .map_err(|_| OpsError::Limit("form content"))?;
        if apart {
            decoded.push(b'\n');
        }
        decoded.extend_from_slice(&part);
    }
    let mut stream = Stream::new(dict, decoded);
    stream.compress(6);
    Ok(stream)
}

/// Makes a form `XObject` showing `page` as displayed: clipped to its crop
/// box, rotated by its `/Rotate`, with its lower-left corner at the origin.
/// A page with one content stream shares that stream's encoded bytes;
/// several streams are decoded and joined. Annotations are not included.
///
/// # Errors
/// Rejects invalid, unsupported or oversized content streams.
pub fn page_to_form(document: &mut Document<'_>, page: ObjectId) -> OpsResult<PageForm> {
    capture(document, page, None)
}

/// Captures a page while charging encoded and decoded bytes to the caller's budget.
///
/// # Errors
/// Rejects malformed content, unsupported filters or exhausted budgets.
pub fn page_to_form_bounded(
    document: &mut Document<'_>,
    page: ObjectId,
    remaining: &mut usize,
) -> OpsResult<PageForm> {
    capture(document, page, Some(remaining))
}

fn inherited_box(
    document: &Document<'_>,
    mut page: ObjectId,
    key: &[u8],
) -> OpsResult<Option<Rect>> {
    for _ in 0..=pdfc_core::MAX_PAGE_TREE_DEPTH {
        let node = document.get_dictionary(page)?;
        if let Ok(value) = node.get(key)
            && !document.dereference(value).is_null()
        {
            return Rect::from_object(document, value)
                .filter(|r| r.is_usable() && r.width().is_finite() && r.height().is_finite())
                .map(Some)
                .ok_or_else(|| invalid("invalid page rectangle"));
        }
        let Ok(parent) = node.get(b"Parent") else {
            return Ok(None);
        };
        page = parent.as_reference()?;
    }
    Err(OpsError::Limit("page box inheritance"))
}

fn visible_box(document: &Document<'_>, page: ObjectId) -> OpsResult<Rect> {
    let media = inherited_box(document, page, b"MediaBox")?.unwrap_or(doc::DEFAULT_MEDIA_BOX);
    let Some(crop) = inherited_box(document, page, b"CropBox")? else {
        return Ok(media);
    };
    crop.intersection(&media)
        .filter(Rect::is_usable)
        .ok_or_else(|| invalid("CropBox does not overlap MediaBox"))
}

fn capture(
    document: &mut Document<'_>,
    page: ObjectId,
    remaining: Option<&mut usize>,
) -> OpsResult<PageForm> {
    let crop = visible_box(document, page)?;
    let rotate = rotation(document, page);
    let matrix = display_matrix(&crop, rotate);
    let mut dict = Dictionary::with_capacity(8);
    dict.set("Type", Object::name("XObject"));
    dict.set("Subtype", Object::name("Form"));
    dict.set("BBox", crop.to_object());
    dict.set("Matrix", matrix.to_object());
    if let Some(resources) = inherited(document, page, b"Resources").cloned() {
        dict.set("Resources", resources);
    }
    // A page's group is its own even where the page says nothing of it
    // (§11.4.7), so that blending inside the page stays inside the form.
    let group = document
        .get_dictionary(page)?
        .get_deref(b"Group", document)
        .and_then(Object::as_dict)
        .is_ok_and(|group| group.get_deref(b"S", document).is_ok_and(is_transparency));
    if group {
        let group = document
            .get_dictionary(page)?
            .get_deref(b"Group", document)?
            .as_dict()?;
        let mut group = group.clone();
        group.set("I", true);
        dict.set("Group", group);
    }
    let mut form = form_stream(document, page, dict, remaining)?;
    form.dict.set("Length", form.content.len());
    let (width_pt, height_pt) = if rotate % 180 == 0 {
        (crop.width(), crop.height())
    } else {
        (crop.height(), crop.width())
    };
    let id = document.add_object(form);
    Ok(PageForm {
        id,
        width_pt,
        height_pt,
    })
}

fn is_transparency(value: &Object<'_>) -> bool {
    value.as_name().is_ok_and(|name| name == b"Transparency")
}

/// Makes the form `XObject` `form` a transparency group unless it is one, so
/// that an opacity set around it applies to the form as one picture and not
/// to each thing in it, which would let them show through one another.
pub(crate) fn draw_as_one(document: &mut Document<'_>, form: ObjectId) {
    if let Some(Object::Stream(stream)) = document.objects.get_mut(&form)
        && !stream.dict.has(b"Group")
    {
        let mut group = Dictionary::with_capacity(3);
        group.set("Type", Object::name("Group"));
        group.set("S", Object::name("Transparency"));
        group.set("I", true);
        stream.dict.set("Group", group);
    }
}

fn detached_page(source: &Document<'_>, page: ObjectId) -> OpsResult<Dictionary<'static>> {
    let mut page_dict = source.get_dictionary(page)?.clone().into_owned();
    page_dict.remove(b"Parent");
    // A null entry is equivalent to an absent key, including on intermediate nodes.
    let mut current = page;
    for _ in 0..=pdfc_core::MAX_PAGE_TREE_DEPTH {
        let node = source.get_dictionary(current)?;
        for key in doc::INHERITABLE {
            if page_dict
                .get(key)
                .is_ok_and(|v| !source.dereference(v).is_null())
            {
                continue;
            }
            page_dict.remove(key);
            if let Ok(value) = node.get(key)
                && !source.dereference(value).is_null()
            {
                page_dict.set(key, value.clone().into_owned());
            }
        }
        if doc::INHERITABLE.iter().all(|key| page_dict.has(key)) {
            break;
        }
        let Ok(parent) = node.get(b"Parent") else {
            break;
        };
        current = parent.as_reference()?;
    }
    // Resolve defaults before the destination can supply a different ancestor.
    if !page_dict.has(b"MediaBox") {
        page_dict.set("MediaBox", doc::DEFAULT_MEDIA_BOX.to_object());
    }
    if !page_dict.has(b"CropBox") {
        page_dict.set("CropBox", page_dict.get(b"MediaBox")?.clone());
    }
    if !page_dict.has(b"Rotate") {
        page_dict.set("Rotate", 0);
    }
    if !page_dict.has(b"Resources") {
        page_dict.set("Resources", Dictionary::new());
    }
    Ok(page_dict)
}

/// Copies page `page_index` (0-based) of `source`, with everything it
/// reaches, into `target` and returns the new page dictionary's id. The
/// copy has no `/Parent` and carries its inherited attributes itself; it is
/// not added to `target`'s page tree.
///
/// # Errors
/// [`crate::OpsError::Invalid`] when the page does not exist.
pub fn import_page(
    target: &mut Document<'_>,
    source: &Document<'_>,
    page_index: usize,
) -> OpsResult<ObjectId> {
    let mut importer = PageImporter::new(source)?;
    let page = importer.page(page_index)?;
    // Remapping can turn a dangling box reference into null and lose the clip.
    visible_box(source, page)?;
    let page_dict = detached_page(source, page)?;
    let new_page = target.new_object_id();
    // What refers to the page, such as its annotations, finds the copy.
    importer.id_map.insert(page, new_page);
    importer.copy_onto(target, page_dict, new_page);
    Ok(new_page)
}

/// The entries of a page that decide how it is drawn.
const DRAWN: [&[u8]; 6] = [
    b"MediaBox",
    b"CropBox",
    b"Rotate",
    b"Resources",
    b"Contents",
    b"Group",
];

/// Copies pages of one document into another. An object that several of the
/// pages use, such as a font, is copied once.
pub(crate) struct PageImporter<'s, 'a> {
    source: &'s Document<'a>,
    pages: Vec<ObjectId>,
    /// The pages again, which are never copied as part of something else.
    excluded: HashSet<ObjectId>,
    /// Where each copied object went.
    id_map: HashMap<ObjectId, ObjectId>,
    /// Copies of page content, which only the page copies use.
    contents: HashSet<ObjectId>,
    /// The forms made.
    forms: Vec<ObjectId>,
}

impl<'s, 'a> PageImporter<'s, 'a> {
    /// # Errors
    /// [`crate::OpsError::Invalid`] for a document without pages.
    pub(crate) fn new(source: &'s Document<'a>) -> OpsResult<Self> {
        let pages = doc::page_list(source)?;
        let excluded = pages.iter().copied().collect();
        Ok(Self {
            source,
            pages,
            excluded,
            id_map: HashMap::new(),
            contents: HashSet::new(),
            forms: Vec::new(),
        })
    }

    pub(crate) fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Page `index` as a form `XObject` of `target`: what [`import_page`]
    /// followed by [`page_to_form`] makes, without copying what is not
    /// drawn (annotations, thumbnails, metadata). Call
    /// [`PageImporter::finish`] after the last page.
    ///
    /// # Errors
    /// [`crate::OpsError::Unsupported`] for a source that is still
    /// encrypted; otherwise as [`import_page`] and [`page_to_form`].
    pub(crate) fn form(&mut self, target: &mut Document<'_>, index: usize) -> OpsResult<PageForm> {
        if self.source.is_encrypted() {
            return Err(OpsError::Unsupported(
                "the page to draw is in an encrypted document; open it with its password",
            ));
        }
        let page = self.page(index)?;
        visible_box(self.source, page)?;
        let mut whole = detached_page(self.source, page)?;
        let mut page_dict = Dictionary::with_capacity(DRAWN.len());
        for key in DRAWN {
            if let Some(value) = whole.remove(key) {
                page_dict.set(key, value);
            }
        }
        let imported = target.new_object_id();
        self.copy_onto(target, page_dict, imported);
        self.contents.extend(doc::content_ids(target, imported));
        let form = page_to_form(target, imported);
        target.objects.remove(&imported);
        let form = form?;
        self.forms.push(form.id);
        Ok(form)
    }

    /// Takes the layers of the copied pages along, and removes the copies
    /// of page content that the forms have made superfluous.
    ///
    /// # Errors
    /// When the catalog of `target` cannot be updated.
    pub(crate) fn finish(self, target: &mut Document<'_>) -> OpsResult<()> {
        crate::layers::carry_layers(target, self.source, &self.id_map)?;
        let mut unused = self.contents;
        // A stream could be page content and something else as well.
        for copy in self.id_map.values().chain(&self.forms) {
            if unused.is_empty() {
                break;
            }
            if let Some(object) = target.objects.get(copy) {
                for_each_reference(object, |id| {
                    unused.remove(&id);
                });
            }
        }
        for id in unused {
            target.objects.remove(&id);
        }
        Ok(())
    }

    fn page(&self, index: usize) -> OpsResult<ObjectId> {
        let page = self.pages.get(index).copied();
        page.ok_or_else(|| invalid(format!("page {index} is out of range")))
    }

    /// Stores `page` as object `new_page` of `target`, with everything it
    /// reaches that is not there yet.
    fn copy_onto(
        &mut self,
        target: &mut Document<'_>,
        page: Dictionary<'static>,
        new_page: ObjectId,
    ) {
        let mut page = Object::Dictionary(page);
        let mut queue: VecDeque<ObjectId> = VecDeque::new();
        self.enqueue(&page, target, &mut queue);
        let mut copied = Vec::new();
        // Each id is queued once, on its first insertion into `id_map`.
        while let Some(old) = queue.pop_front() {
            let Ok(object) = self.source.get_object(old) else {
                continue;
            };
            self.enqueue(object, target, &mut queue);
            copied.push((old, object.clone().into_owned()));
        }
        for (old, mut object) in copied {
            remap_references(&mut object, &self.id_map);
            target.objects.insert(self.id_map[&old], object);
        }
        remap_references(&mut page, &self.id_map);
        target.objects.insert(new_page, page);
    }

    fn enqueue(
        &mut self,
        object: &Object<'_>,
        target: &mut Document<'_>,
        queue: &mut VecDeque<ObjectId>,
    ) {
        for_each_reference(object, |id| {
            let structural = self
                .source
                .get_dictionary(id)
                .is_ok_and(|d| d.has_type(b"Pages") || d.has_type(b"Catalog"));
            if !self.excluded.contains(&id)
                && !structural
                && !self.id_map.contains_key(&id)
                && self.source.objects.contains_key(&id)
            {
                self.id_map.insert(id, target.new_object_id());
                queue.push_back(id);
            }
        });
    }
}

/// Calls `visit` for every reference inside `object`.
fn for_each_reference(object: &Object<'_>, mut visit: impl FnMut(ObjectId)) {
    let mut pending = vec![object];
    // Every node is pushed once.
    while let Some(node) = pending.pop() {
        match node {
            Object::Reference(id) => visit(*id),
            Object::Array(items) => pending.extend(items.iter()),
            Object::Dictionary(dict) => pending.extend(dict.iter().map(|(_, v)| v)),
            Object::Stream(stream) => pending.extend(stream.dict.iter().map(|(_, v)| v)),
            _ => {}
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn display_matrices_map_the_box_to_the_origin() {
        let crop = Rect::new(10.0, 20.0, 110.0, 220.0);
        for (rotate, size) in [
            (0, (100.0, 200.0)),
            (90, (200.0, 100.0)),
            (180, (100.0, 200.0)),
            (270, (200.0, 100.0)),
        ] {
            let mapped = crop.transform(&display_matrix(&crop, rotate));
            assert!(
                (mapped.x0).abs() < 1e-9 && (mapped.y0).abs() < 1e-9,
                "{rotate}"
            );
            assert!((mapped.width() - size.0).abs() < 1e-9, "{rotate}");
            assert!((mapped.height() - size.1).abs() < 1e-9, "{rotate}");
        }
        // Rotate 90: the page's top-left corner is displayed top-right.
        let m = display_matrix(&crop, 90);
        assert_eq!(m.apply(10.0, 220.0), (200.0, 100.0));
    }
}
