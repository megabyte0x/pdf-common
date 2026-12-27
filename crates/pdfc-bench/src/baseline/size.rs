//! PDF size analysis, written the usual way with lopdf. Used only as the benchmark
//! and parity baseline; never shipped.
#![allow(missing_docs, clippy::all, clippy::pedantic)]

use std::collections::{BTreeMap, HashSet};

use lopdf::xref::XrefEntry;
use lopdf::{Document, Object, ObjectId};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SizeAnalysis {
    pub pages: u64,
    pub images: u64,
    pub fonts: u64,
    pub page_content: u64,
    pub metadata: u64,
    pub other_streams: u64,
}

pub fn analyze_pdf(bytes: &[u8]) -> Result<SizeAnalysis, lopdf::Error> {
    let document = Document::load_mem(bytes)?;
    if document.is_encrypted() || document.was_encrypted() {
        return Err(lopdf::Error::Unimplemented(
            "encrypted PDFs are not supported because stored stream lengths may differ from decrypted lengths",
        ));
    }
    if document.xref_section_count > 1 || document.xref_recovery.is_some() {
        return Err(lopdf::Error::Unimplemented(
            "incremental updates and repaired cross-reference data are not supported by the Rust size analyzer",
        ));
    }
    if !object_accounting_is_complete(&document.reference_table, &document.objects) {
        return Err(lopdf::Error::Unimplemented(
            "cross-reference entries do not match the loaded objects",
        ));
    }
    let pages = document.get_pages();
    let mut page_streams = HashSet::new();
    let mut fonts = HashSet::new();

    for page_id in pages.values() {
        let Some(Object::Dictionary(page)) = document.get_object(*page_id).ok() else {
            continue;
        };
        if let Ok(content) = page.get(b"Contents") {
            collect_references(content, &mut page_streams);
        }
    }

    for object in document.objects.values() {
        let Object::Dictionary(dictionary) = object else {
            continue;
        };
        for key in [b"FontFile".as_slice(), b"FontFile2", b"FontFile3"] {
            if let Ok(Object::Reference(reference)) = dictionary.get(key) {
                fonts.insert(*reference);
            }
        }
    }

    let mut analysis = SizeAnalysis {
        pages: pages.len() as u64,
        ..SizeAnalysis::default()
    };
    for (reference, object) in &document.objects {
        let Object::Stream(stream) = object else {
            continue;
        };
        let object_type = name_value(&stream.dict, b"Type");
        let subtype = name_value(&stream.dict, b"Subtype");
        if object_type == Some(b"ObjStm".as_slice()) || object_type == Some(b"XRef".as_slice()) {
            continue;
        }
        let total = if subtype == Some(b"Image".as_slice()) {
            &mut analysis.images
        } else if object_type == Some(b"Metadata".as_slice()) {
            &mut analysis.metadata
        } else if fonts.contains(reference) {
            &mut analysis.fonts
        } else if page_streams.contains(reference) {
            &mut analysis.page_content
        } else {
            &mut analysis.other_streams
        };
        *total += stream.content.len() as u64;
    }

    Ok(analysis)
}

fn object_accounting_is_complete(
    xref: &lopdf::xref::Xref,
    objects: &BTreeMap<ObjectId, Object>,
) -> bool {
    let entries = &xref.entries;
    let live_entry_count = entries
        .values()
        .filter(|entry| {
            matches!(
                entry,
                XrefEntry::Normal { .. } | XrefEntry::Compressed { .. }
            )
        })
        .count();

    live_entry_count == objects.len()
        && entries.iter().all(|(&number, entry)| match entry {
            XrefEntry::Normal { generation, .. } => objects.contains_key(&(number, *generation)),
            XrefEntry::Compressed { .. } => objects.contains_key(&(number, 0)),
            XrefEntry::Free | XrefEntry::UnusableFree => true,
        })
}

fn name_value<'a>(dictionary: &'a lopdf::Dictionary, key: &[u8]) -> Option<&'a [u8]> {
    match dictionary.get(key).ok()? {
        Object::Name(value) => Some(value),
        _ => None,
    }
}

fn collect_references(object: &Object, references: &mut HashSet<ObjectId>) {
    match object {
        Object::Reference(reference) => {
            references.insert(*reference);
        }
        Object::Array(items) => {
            for item in items {
                if let Object::Reference(reference) = item {
                    references.insert(*reference);
                }
            }
        }
        _ => {}
    }
}
