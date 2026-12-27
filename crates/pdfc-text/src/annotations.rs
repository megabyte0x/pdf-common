//! Page annotations and link targets.
use crate::navigation::{Destination, Index};
use pdfc_content::invalid;
use pdfc_core::{Dictionary, Document, Error, Object, Result};
use pdfc_encoding::pdf::decode_text_string;

/// Most annotations read from one page.
pub const ANNOTATIONS_MAX: usize = 2_048;
/// Most bytes in one annotation string (`Contents`, `URI`, `OverlayText`, `T`, `NM`).
pub const ANNOTATION_STRING_BYTES_MAX: usize = 64 << 10;
/// Most `QuadPoints` numbers per annotation (256 quads).
pub const QUAD_POINTS_MAX: usize = 2_048;

/// Resolved link action or destination for an [`Annotation`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum LinkTarget {
    /// `/A << /S /URI /URI (...) >>`, bytes decoded as Latin-1 (7-bit ASCII per spec).
    Uri(String),
    /// `/Dest` or `/A << /S /GoTo /D ... >>`, resolved.
    Destination(Destination),
    /// A destination that could not be resolved (unknown name, missing page).
    Unresolved,
    /// `/A << /S /Named /N /NextPage >>`.
    Named(String),
    /// `/A << /S /GoToR /F ... >>` file specification string (no destination resolution).
    Remote(String),
    /// Any other action type, by its `/S` name.
    Other(String),
}

/// A parsed page annotation.
#[derive(Clone, Debug, PartialEq)]
pub struct Annotation {
    /// `/Subtype`, e.g. `Link`, `Redact`, `Highlight`, `Widget`.
    pub subtype: String,
    /// `/Rect` normalised so `x0 <= x1`, `y0 <= y1`, in default user space.
    pub rect: [f32; 4],
    /// `/F` flags (0 when absent).
    pub flags: u32,
    /// `/Contents`, decoded text string.
    pub contents: Option<String>,
    /// `/NM`.
    pub name: Option<String>,
    /// Link target for `Link` annotations (and widgets with `/A`).
    pub link: Option<LinkTarget>,
    /// `/QuadPoints` as groups of eight numbers.
    pub quad_points: Vec<[f32; 8]>,
    /// Redact `/OverlayText`.
    pub overlay_text: Option<String>,
    /// `/IC` interior colour (Redact fill), 0–4 components.
    pub interior_color: Vec<f32>,
}

/// Annotations extracted from one page.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AnnotationList {
    /// Valid annotations in `/Annots` order.
    pub items: Vec<Annotation>,
    /// Malformed entries skipped.
    pub skipped: u32,
}

/// Lists a one-based page's annotations in `/Annots` order.
/// # Errors
/// Unknown pages, a non-array `/Annots`, more than [`ANNOTATIONS_MAX`] entries, or an
/// over-long string or `QuadPoints` array.
pub fn annotations(doc: &Document<'_>, page: u32) -> Result<AnnotationList> {
    let page_id = *doc.get_pages().get(&page).ok_or(invalid("page"))?;
    let page_dict = doc.get_dictionary(page_id)?;
    if !page_dict.has(b"Annots") {
        return Ok(AnnotationList::default());
    }
    let annots = page_dict.get_deref(b"Annots", doc)?.as_array()?;
    if annots.len() > ANNOTATIONS_MAX {
        return Err(Error::Limit("annotations"));
    }

    let mut index: Option<Index<'_>> = None;
    let mut items = Vec::with_capacity(annots.len().min(64));
    let mut skipped = 0u32;

    for entry in annots {
        let Ok(d) = doc.dereference(entry).as_dict() else {
            skipped = skipped.saturating_add(1);
            continue;
        };
        let Ok(subtype_bytes) = d.get_deref(b"Subtype", doc).and_then(Object::as_name) else {
            skipped = skipped.saturating_add(1);
            continue;
        };
        let Some(rect) = parse_rect(d, doc) else {
            skipped = skipped.saturating_add(1);
            continue;
        };
        let subtype = String::from_utf8_lossy(subtype_bytes).into_owned();
        let flags = d
            .get_deref(b"F", doc)
            .ok()
            .and_then(|o| o.as_i64().ok())
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0);
        let contents = text(d, b"Contents", doc)?;
        let name = text(d, b"NM", doc)?;
        let overlay_text = text(d, b"OverlayText", doc)?;
        let quad_points = parse_quad_points(d, doc)?;
        let interior_color = parse_interior_color(d, doc);
        let link = parse_link(d, doc, &mut index)?;

        items.push(Annotation {
            subtype,
            rect,
            flags,
            contents,
            name,
            link,
            quad_points,
            overlay_text,
            interior_color,
        });
    }

    Ok(AnnotationList { items, skipped })
}

fn parse_rect(d: &Dictionary<'_>, doc: &Document<'_>) -> Option<[f32; 4]> {
    let arr = d.get_deref(b"Rect", doc).ok()?.as_array().ok()?;
    let [a, b, c, e] = arr.as_slice() else {
        return None;
    };
    let x0 = doc.dereference(a).as_f64().ok()? as f32;
    let y0 = doc.dereference(b).as_f64().ok()? as f32;
    let x1 = doc.dereference(c).as_f64().ok()? as f32;
    let y1 = doc.dereference(e).as_f64().ok()? as f32;
    if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
        return None;
    }
    Some([x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)])
}

fn text(d: &Dictionary<'_>, key: &[u8], doc: &Document<'_>) -> Result<Option<String>> {
    if !d.has(key) {
        return Ok(None);
    }
    let Ok(raw) = d.get_deref(key, doc).and_then(Object::as_str) else {
        return Ok(None);
    };
    if raw.len() > ANNOTATION_STRING_BYTES_MAX {
        return Err(Error::Limit("annotation string"));
    }
    Ok(Some(decode_text_string(raw).text))
}

fn parse_quad_points(d: &Dictionary<'_>, doc: &Document<'_>) -> Result<Vec<[f32; 8]>> {
    if !d.has(b"QuadPoints") {
        return Ok(Vec::new());
    }
    let Ok(arr) = d.get_deref(b"QuadPoints", doc).and_then(Object::as_array) else {
        return Ok(Vec::new());
    };
    if arr.len() > QUAD_POINTS_MAX {
        return Err(Error::Limit("quad points"));
    }
    if !arr.len().is_multiple_of(8) {
        return Ok(Vec::new());
    }
    let mut quads = Vec::with_capacity(arr.len() / 8);
    for chunk in arr.as_chunks::<8>().0 {
        let mut q = [0f32; 8];
        for (dst, obj) in q.iter_mut().zip(chunk) {
            let Ok(v) = doc.dereference(obj).as_f64() else {
                return Ok(Vec::new());
            };
            let v = v as f32;
            if !v.is_finite() {
                return Ok(Vec::new());
            }
            *dst = v;
        }
        quads.push(q);
    }
    Ok(quads)
}

fn parse_interior_color(d: &Dictionary<'_>, doc: &Document<'_>) -> Vec<f32> {
    let Ok(arr) = d.get_deref(b"IC", doc).and_then(Object::as_array) else {
        return Vec::new();
    };
    if arr.len() > 4 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(arr.len());
    for obj in arr {
        let Ok(v) = doc.dereference(obj).as_f64() else {
            return Vec::new();
        };
        let v = v as f32;
        if !v.is_finite() {
            return Vec::new();
        }
        out.push(v);
    }
    out
}

fn get_index<'a, 'b>(
    index: &'b mut Option<Index<'a>>,
    doc: &'a Document<'a>,
) -> Result<&'b Index<'a>> {
    if index.is_none() {
        *index = Some(Index::new(doc)?);
    }
    // Safety: we just populated `index` above when it was `None`.
    index.as_ref().ok_or(invalid("navigation index"))
}

fn parse_link<'a>(
    d: &'a Dictionary<'a>,
    doc: &'a Document<'a>,
    index: &mut Option<Index<'a>>,
) -> Result<Option<LinkTarget>> {
    if let Ok(action) = d.get_deref(b"A", doc).and_then(Object::as_dict)
        && let Ok(kind) = action.get_deref(b"S", doc).and_then(Object::as_name)
    {
        match kind {
            b"URI" => {
                if let Ok(raw) = action.get_deref(b"URI", doc).and_then(Object::as_str) {
                    if raw.len() > ANNOTATION_STRING_BYTES_MAX {
                        return Err(Error::Limit("annotation string"));
                    }
                    let uri = raw.iter().map(|&b| char::from(b)).collect();
                    return Ok(Some(LinkTarget::Uri(uri)));
                }
            }
            b"GoTo" => {
                let Ok(dest) = action.get(b"D") else {
                    return Ok(Some(LinkTarget::Unresolved));
                };
                let idx = get_index(index, doc)?;
                return Ok(Some(match idx.resolve(dest) {
                    Ok(d) => LinkTarget::Destination(d),
                    Err(_) => LinkTarget::Unresolved,
                }));
            }
            b"Named" => {
                if let Ok(n) = action.get_deref(b"N", doc).and_then(Object::as_name) {
                    return Ok(Some(LinkTarget::Named(
                        String::from_utf8_lossy(n).into_owned(),
                    )));
                }
            }
            b"GoToR" => {
                if let Ok(f_obj) = action.get_deref(b"F", doc) {
                    match f_obj {
                        Object::String(raw, _) => {
                            if raw.len() > ANNOTATION_STRING_BYTES_MAX {
                                return Err(Error::Limit("annotation string"));
                            }
                            return Ok(Some(LinkTarget::Remote(decode_text_string(raw).text)));
                        }
                        Object::Dictionary(f_dict) => {
                            if let Some(s) = text(f_dict, b"UF", doc)? {
                                return Ok(Some(LinkTarget::Remote(s)));
                            }
                            if let Some(s) = text(f_dict, b"F", doc)? {
                                return Ok(Some(LinkTarget::Remote(s)));
                            }
                        }
                        _ => {}
                    }
                }
            }
            other => {
                return Ok(Some(LinkTarget::Other(
                    String::from_utf8_lossy(other).into_owned(),
                )));
            }
        }
    }
    if let Ok(dest) = d.get(b"Dest") {
        let idx = get_index(index, doc)?;
        return Ok(Some(match idx.resolve(dest) {
            Ok(d) => LinkTarget::Destination(d),
            Err(_) => LinkTarget::Unresolved,
        }));
    }
    Ok(None)
}
