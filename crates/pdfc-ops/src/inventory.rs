//! Listing fonts and images, and removing annotations.

use std::collections::HashSet;

use pdfc_core::{Document, Object, ObjectId};

use crate::attach::page_annotations;
use crate::doc::inherited;

/// Maximum nesting of form `XObjects` followed when listing resources.
pub const MAX_FORM_DEPTH: usize = 16;

/// A font used by a page (directly or inside a form `XObject`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontInfo {
    /// 0-based page.
    pub page: usize,
    /// The resource name (`F1`).
    pub resource_name: String,
    /// `/BaseFont` (empty for Type 3 fonts).
    pub base_font: String,
    /// `/Subtype` (`Type1`, `TrueType`, `Type0`, `Type3`, ...).
    pub subtype: String,
    /// `/Encoding` when it is a name.
    pub encoding: Option<String>,
    /// Whether a font program is embedded (in the font or its descendant).
    pub embedded: bool,
    /// The font object, when indirect.
    pub object: Option<ObjectId>,
}

/// An image `XObject` used by a page (directly or inside a form `XObject`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageInfo {
    /// 0-based page.
    pub page: usize,
    /// The resource name (`Im0`).
    pub resource_name: String,
    /// Width in samples.
    pub width: i64,
    /// Height in samples.
    pub height: i64,
    /// Bits per component (absent for masks given as JPX).
    pub bits_per_component: Option<i64>,
    /// The colour space when it is a name, `"Indexed"`, `"ICCBased"`, ...
    pub color_space: Option<String>,
    /// The filters, in order.
    pub filters: Vec<String>,
    /// Stored (encoded) size in bytes.
    pub stored_bytes: usize,
    /// The image object, when indirect.
    pub object: Option<ObjectId>,
}

fn name_of(object: &Object<'_>) -> Option<String> {
    object
        .as_name()
        .ok()
        .map(|n| String::from_utf8_lossy(n).into_owned())
}

/// Every resource dictionary a page reaches: its own, then those of the
/// form `XObjects` it uses (each visited once, at most [`MAX_FORM_DEPTH`] deep).
fn resource_dicts<'s, 'a>(
    document: &'s Document<'a>,
    page: ObjectId,
) -> Vec<&'s pdfc_core::Dictionary<'a>> {
    let mut out = Vec::new();
    let mut seen_forms: HashSet<ObjectId> = HashSet::new();
    let Some(root) = inherited(document, page, b"Resources")
        .and_then(|r| document.dereference(r).as_dict().ok())
    else {
        return out;
    };
    let mut stack = vec![(root, 0_usize)];
    // Each form is expanded once.
    while let Some((resources, depth)) = stack.pop() {
        out.push(resources);
        if depth >= MAX_FORM_DEPTH {
            continue;
        }
        let Some(xobjects) = resources
            .get(b"XObject")
            .ok()
            .and_then(|x| document.dereference(x).as_dict().ok())
        else {
            continue;
        };
        for (_, value) in xobjects.iter() {
            let Ok(id) = value.as_reference() else {
                continue;
            };
            let Ok(stream) = document.get_object(id).and_then(Object::as_stream) else {
                continue;
            };
            let is_form = stream.dict.get(b"Subtype").and_then(Object::as_name).ok()
                == Some(b"Form".as_slice());
            if is_form
                && seen_forms.insert(id)
                && let Some(inner) = stream
                    .dict
                    .get(b"Resources")
                    .ok()
                    .and_then(|r| document.dereference(r).as_dict().ok())
            {
                stack.push((inner, depth + 1));
            }
        }
    }
    out
}

/// Lists the fonts of every page (each font once per page).
#[must_use]
pub fn list_fonts(document: &Document<'_>) -> Vec<FontInfo> {
    let mut out = Vec::new();
    for (index, page) in document.page_ids().into_iter().enumerate() {
        let mut seen = HashSet::new();
        for resources in resource_dicts(document, page) {
            let Some(fonts) = resources
                .get(b"Font")
                .ok()
                .and_then(|f| document.dereference(f).as_dict().ok())
            else {
                continue;
            };
            for (name, value) in fonts.iter() {
                let object = value.as_reference().ok();
                if !seen.insert((object, name.to_vec())) {
                    continue;
                }
                let Ok(font) = document.dereference(value).as_dict() else {
                    continue;
                };
                out.push(FontInfo {
                    page: index,
                    resource_name: String::from_utf8_lossy(name).into_owned(),
                    base_font: font
                        .get(b"BaseFont")
                        .ok()
                        .and_then(name_of)
                        .unwrap_or_default(),
                    subtype: font
                        .get(b"Subtype")
                        .ok()
                        .and_then(name_of)
                        .unwrap_or_default(),
                    encoding: font.get(b"Encoding").ok().and_then(name_of),
                    embedded: font_is_embedded(document, font),
                    object,
                });
            }
        }
    }
    out
}

fn font_is_embedded(document: &Document<'_>, font: &pdfc_core::Dictionary<'_>) -> bool {
    let has_program = |descriptor: &pdfc_core::Dictionary<'_>| {
        [b"FontFile".as_slice(), b"FontFile2", b"FontFile3"]
            .iter()
            .any(|key| descriptor.has(key))
    };
    let descriptor_of = |dict: &pdfc_core::Dictionary<'_>| {
        dict.get(b"FontDescriptor")
            .ok()
            .and_then(|d| document.dereference(d).as_dict().ok())
            .is_some_and(has_program)
    };
    if descriptor_of(font) {
        return true;
    }
    font.get(b"DescendantFonts")
        .ok()
        .and_then(|d| document.dereference(d).as_array().ok())
        .and_then(|items| items.first())
        .and_then(|first| document.dereference(first).as_dict().ok())
        .is_some_and(descriptor_of)
}

/// Lists the image `XObjects` of every page (each image once per page).
/// Inline images are not listed.
#[must_use]
pub fn list_images(document: &Document<'_>) -> Vec<ImageInfo> {
    let mut out = Vec::new();
    for (index, page) in document.page_ids().into_iter().enumerate() {
        let mut seen = HashSet::new();
        for resources in resource_dicts(document, page) {
            let Some(xobjects) = resources
                .get(b"XObject")
                .ok()
                .and_then(|x| document.dereference(x).as_dict().ok())
            else {
                continue;
            };
            for (name, value) in xobjects.iter() {
                let object = value.as_reference().ok();
                let Ok(stream) = document.dereference(value).as_stream() else {
                    continue;
                };
                let dict = &stream.dict;
                if dict.get(b"Subtype").and_then(Object::as_name).ok() != Some(b"Image".as_slice())
                    || !seen.insert((object, name.to_vec()))
                {
                    continue;
                }
                let number = |key: &[u8]| {
                    dict.get(key)
                        .ok()
                        .map(|v| document.dereference(v))
                        .and_then(|v| v.as_i64().ok())
                };
                let color_space = dict
                    .get(b"ColorSpace")
                    .ok()
                    .map(|cs| document.dereference(cs))
                    .and_then(|cs| match cs {
                        Object::Name(n) => Some(String::from_utf8_lossy(n).into_owned()),
                        Object::Array(items) => items.first().and_then(name_of),
                        _ => None,
                    });
                out.push(ImageInfo {
                    page: index,
                    resource_name: String::from_utf8_lossy(name).into_owned(),
                    width: number(b"Width").unwrap_or(0),
                    height: number(b"Height").unwrap_or(0),
                    bits_per_component: number(b"BitsPerComponent"),
                    color_space,
                    filters: stream
                        .filters()
                        .iter()
                        .map(|f| String::from_utf8_lossy(f).into_owned())
                        .collect(),
                    stored_bytes: stream.content.len(),
                    object,
                });
            }
        }
    }
    out
}

/// Which annotations [`remove_annotations`] removes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AnnotationFilter {
    /// Keep form-field widgets (and the interactive form).
    pub keep_widgets: bool,
    /// When set, remove only annotations whose `/Subtype` is listed
    /// (e.g. `Link`, `Highlight`).
    pub only_subtypes: Option<Vec<String>>,
}

/// Removes annotations from every page and returns how many were removed.
/// Unless widgets are kept, the catalog's `/AcroForm` is removed too, since
/// its fields would be left without widgets.
pub fn remove_annotations(document: &mut Document<'_>, filter: &AnnotationFilter) -> usize {
    let mut removed = 0;
    let mut removed_widgets = false;
    for page in document.page_ids() {
        let annots = page_annotations(document, page);
        if annots.is_empty() {
            continue;
        }
        let mut kept = Vec::with_capacity(annots.len());
        for annot in annots {
            let subtype = document
                .dereference(&annot)
                .as_dict()
                .ok()
                .and_then(|d| d.get(b"Subtype").ok())
                .and_then(|s| s.as_name().ok())
                .map(<[u8]>::to_vec)
                .unwrap_or_default();
            let is_widget = subtype == b"Widget";
            let listed = filter
                .only_subtypes
                .as_ref()
                .is_none_or(|list| list.iter().any(|s| s.as_bytes() == subtype));
            if (is_widget && filter.keep_widgets) || !listed {
                kept.push(annot);
            } else {
                removed += 1;
                removed_widgets |= is_widget;
            }
        }
        if let Ok(dict) = document.get_dictionary_mut(page) {
            if kept.is_empty() {
                dict.remove(b"Annots");
            } else {
                dict.set("Annots", Object::Array(kept));
            }
        }
    }
    if removed_widgets
        && let Ok(catalog) = crate::doc::catalog_id(document)
        && let Ok(dict) = document.get_dictionary_mut(catalog)
    {
        dict.remove(b"AcroForm");
    }
    removed
}
