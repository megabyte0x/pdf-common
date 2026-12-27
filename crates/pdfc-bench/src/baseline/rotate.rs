//! Right-angle page rotation, written the usual way with lopdf. Used only as the benchmark
//! and parity baseline; never shipped.
#![allow(missing_docs, clippy::all, clippy::pedantic)]

use std::collections::{BTreeMap, HashSet};

use lopdf::xref::XrefEntry;
use lopdf::{Document, Object, ObjectId};

#[derive(Debug)]
pub enum RotateError {
    Unsupported(&'static str),
    Invalid(String),
}

pub fn rotate_pdf_right_angle(input: &[u8], degrees: i32) -> Result<Vec<u8>, RotateError> {
    if degrees.rem_euclid(90) != 0 {
        return Err(RotateError::Unsupported(
            "only right-angle rotations (multiples of 90 degrees) are supported",
        ));
    }
    let delta = degrees.rem_euclid(360);
    let mut document = load_supported_document(input)?;
    let page_ids = collect_ordered_pages(&document)?;

    for page_id in page_ids {
        let current = effective_page_rotation(&document, page_id);
        let next = (current + delta).rem_euclid(360);
        let page_dict = document
            .get_dictionary_mut(page_id)
            .map_err(|_| RotateError::Invalid("page object is not a dictionary".to_string()))?;
        page_dict.set("Rotate", Object::Integer(next as i64));
    }

    let mut output = Vec::new();
    document
        .save_modern(&mut output)
        .map_err(|error| RotateError::Invalid(error.to_string()))?;
    Ok(output)
}

fn load_supported_document(input: &[u8]) -> Result<Document, RotateError> {
    if input.is_empty() {
        return Err(RotateError::Invalid("input PDF is empty".to_string()));
    }
    let document =
        Document::load_mem(input).map_err(|error| RotateError::Invalid(error.to_string()))?;
    if document.is_encrypted() || document.was_encrypted() || document.trailer.has(b"Encrypt") {
        return Err(RotateError::Unsupported(
            "encrypted PDFs are not supported by the Rust PDF rotator",
        ));
    }
    if document.xref_section_count != 1 || document.xref_recovery.is_some() {
        return Err(RotateError::Unsupported(
            "incremental updates, multi-xref linearized PDFs, and repaired cross-reference data are not supported by the Rust PDF rotator",
        ));
    }
    if !object_accounting_is_complete(&document.reference_table, &document.objects) {
        return Err(RotateError::Unsupported(
            "cross-reference entries do not match the loaded objects",
        ));
    }
    Ok(document)
}

fn resolve_object<'a>(document: &'a Document, object: &'a Object) -> &'a Object {
    match object {
        Object::Reference(id) => document.objects.get(id).unwrap_or(object),
        _ => object,
    }
}

fn effective_page_rotation(document: &Document, page_id: ObjectId) -> i32 {
    let mut visited = HashSet::new();
    let mut current_id = Some(page_id);
    while let Some(id) = current_id {
        if !visited.insert(id) {
            break;
        }
        let Some(Object::Dictionary(dict)) = document.objects.get(&id) else {
            break;
        };
        if let Ok(value) = dict.get(b"Rotate") {
            let resolved = resolve_object(document, value);
            if !matches!(resolved, Object::Null)
                && let Ok(angle) = resolved.as_i64()
            {
                return (angle as i32).rem_euclid(360);
            }
        }
        current_id = dict.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
    }
    0
}

fn collect_ordered_pages(document: &Document) -> Result<Vec<ObjectId>, RotateError> {
    let catalog = document
        .catalog()
        .map_err(|_| RotateError::Invalid("input PDF is missing a valid catalog".to_string()))?;
    let root_pages_id = catalog
        .get(b"Pages")
        .and_then(|o| o.as_reference())
        .map_err(|_| RotateError::Invalid("input PDF catalog is missing /Pages".to_string()))?;
    let root_pages_dict = document
        .objects
        .get(&root_pages_id)
        .and_then(|o| o.as_dict().ok())
        .ok_or_else(|| RotateError::Invalid("input PDF /Pages root is invalid".to_string()))?;
    let declared_count = root_pages_dict
        .get(b"Count")
        .ok()
        .and_then(|o| resolve_object(document, o).as_i64().ok())
        .filter(|&count| count > 0)
        .ok_or_else(|| {
            RotateError::Invalid("input PDF /Pages root has missing or zero /Count".to_string())
        })? as usize;

    let mut ordered_pages = Vec::with_capacity(declared_count);
    let mut visited = HashSet::new();
    let mut stack = vec![root_pages_id];

    while let Some(node_id) = stack.pop() {
        if !visited.insert(node_id) {
            return Err(RotateError::Invalid(
                "input PDF page tree contains a cycle".to_string(),
            ));
        }
        let dict = document
            .objects
            .get(&node_id)
            .and_then(|o| o.as_dict().ok())
            .ok_or_else(|| {
                RotateError::Invalid("page tree node is missing or not a dictionary".to_string())
            })?;
        let node_type = dict
            .get(b"Type")
            .ok()
            .and_then(|o| resolve_object(document, o).as_name().ok());
        match node_type {
            Some(b"Page") => ordered_pages.push(node_id),
            Some(b"Pages") => {
                let kids = dict
                    .get(b"Kids")
                    .ok()
                    .and_then(|o| resolve_object(document, o).as_array().ok())
                    .ok_or_else(|| {
                        RotateError::Invalid("Pages node is missing /Kids array".to_string())
                    })?;
                for kid in kids.iter().rev() {
                    let kid_id = kid.as_reference().map_err(|_| {
                        RotateError::Invalid("Pages /Kids entry is not a reference".to_string())
                    })?;
                    stack.push(kid_id);
                }
            }
            _ => {
                return Err(RotateError::Invalid(
                    "page tree node has unexpected /Type".to_string(),
                ));
            }
        }
    }

    if ordered_pages.is_empty() || ordered_pages.len() != declared_count {
        return Err(RotateError::Unsupported(
            "input PDF page tree count does not match traversed pages",
        ));
    }
    Ok(ordered_pages)
}

fn object_accounting_is_complete(
    xref: &lopdf::xref::Xref,
    objects: &BTreeMap<ObjectId, Object>,
) -> bool {
    let mut expected_active = 0usize;
    for (&object_number, entry) in &xref.entries {
        match entry {
            XrefEntry::Free => {}
            XrefEntry::Normal { generation, .. } => {
                if !objects.contains_key(&(object_number, *generation)) {
                    return false;
                }
                expected_active += 1;
            }
            XrefEntry::Compressed { .. } => {
                if !objects.contains_key(&(object_number, 0)) {
                    return false;
                }
                expected_active += 1;
            }
            XrefEntry::UnusableFree => {}
        }
    }
    expected_active == objects.len()
}
