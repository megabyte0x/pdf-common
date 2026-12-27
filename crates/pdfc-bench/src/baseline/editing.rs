//! Page editing written the usual way with lopdf: split, extract and
//! delete by deleting pages and pruning, AES-256 encryption with
//! `Document::encrypt`, a text stamp appended with `add_page_contents`,
//! and 4-up imposition with form XObjects. Used only as the benchmark and
//! parity baseline; never shipped.
#![allow(missing_docs, clippy::all, clippy::pedantic)]

use std::collections::BTreeMap;
use std::sync::Arc;

use lopdf::encryption::crypt_filters::{Aes256CryptFilter, CryptFilter};
use lopdf::{
    Dictionary, Document, EncryptionState, EncryptionVersion, Object, ObjectId, Permissions,
    Stream, dictionary,
};

pub type Result<T> = std::result::Result<T, lopdf::Error>;

fn save_modern(doc: &mut Document) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    doc.save_modern(&mut out)?;
    Ok(out)
}

/// Keeps the 1-based `keep` pages (in document order) and saves.
fn keep_pages(doc: &Document, keep: &[u32]) -> Result<Vec<u8>> {
    let mut doc = doc.clone();
    let total = doc.get_pages().len() as u32;
    let drop: Vec<u32> = (1..=total).filter(|p| !keep.contains(p)).collect();
    doc.delete_pages(&drop);
    doc.prune_objects();
    save_modern(&mut doc)
}

/// One document per page.
pub fn split_single_pages(input: &[u8]) -> Result<Vec<Vec<u8>>> {
    let doc = Document::load_mem(input)?;
    let total = doc.get_pages().len() as u32;
    (1..=total).map(|page| keep_pages(&doc, &[page])).collect()
}

/// The 1-based `pages` (ascending) as a new document.
pub fn extract_pages(input: &[u8], pages: &[u32]) -> Result<Vec<u8>> {
    let doc = Document::load_mem(input)?;
    keep_pages(&doc, pages)
}

/// Deletes the 1-based `pages`.
pub fn delete_pages(input: &[u8], pages: &[u32]) -> Result<Vec<u8>> {
    let mut doc = Document::load_mem(input)?;
    doc.delete_pages(pages);
    doc.prune_objects();
    save_modern(&mut doc)
}

/// AES-256 (revision 6) with user and owner passwords; copying is denied.
pub fn encrypt_aes256(input: &[u8], user: &str, owner: &str, key: &[u8; 32]) -> Result<Vec<u8>> {
    let mut doc = Document::load_mem(input)?;
    let filter: Arc<dyn CryptFilter> = Arc::new(Aes256CryptFilter);
    let version = EncryptionVersion::V5 {
        encrypt_metadata: true,
        crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), filter)]),
        file_encryption_key: key,
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password: owner,
        user_password: user,
        permissions: Permissions::all() - Permissions::COPYABLE,
    };
    let state = EncryptionState::try_from(version)?;
    doc.encrypt(&state)?;
    let mut out = Vec::new();
    doc.save_to(&mut out)?;
    Ok(out)
}

/// The page's effective `/Resources` dictionary (walking `/Parent`).
fn effective_resources(doc: &Document, page: ObjectId) -> Dictionary {
    let mut current = page;
    for _ in 0..64 {
        let Ok(dict) = doc.get_dictionary(current) else {
            break;
        };
        if let Ok(resources) = dict.get(b"Resources") {
            let resolved = match resources {
                Object::Reference(id) => doc.get_dictionary(*id).ok().cloned(),
                Object::Dictionary(d) => Some(d.clone()),
                _ => None,
            };
            return resolved.unwrap_or_default();
        }
        match dict.get(b"Parent").and_then(Object::as_reference) {
            Ok(parent) => current = parent,
            Err(_) => break,
        }
    }
    Dictionary::new()
}

/// Adds `text` in 24-point Helvetica at (`x`, `y`) on every page.
pub fn stamp_text(input: &[u8], text: &str, x: f64, y: f64) -> Result<Vec<u8>> {
    let mut doc = Document::load_mem(input)?;
    let font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
        "Encoding" => "WinAnsiEncoding",
    });
    let content = format!("q BT /StampF 24 Tf 1 0 0 1 {x} {y} Tm ({text}) Tj ET Q\n").into_bytes();
    let pages: Vec<ObjectId> = doc.get_pages().into_values().collect();
    for page in pages {
        let mut resources = effective_resources(&doc, page);
        let mut fonts = match resources.get(b"Font") {
            Ok(Object::Reference(id)) => doc.get_dictionary(*id).cloned().unwrap_or_default(),
            Ok(Object::Dictionary(d)) => d.clone(),
            _ => Dictionary::new(),
        };
        fonts.set("StampF", font);
        resources.set("Font", fonts);
        doc.get_dictionary_mut(page)?.set("Resources", resources);
        doc.add_page_contents(page, content.clone())?;
    }
    save_modern(&mut doc)
}

/// The page as a form XObject sharing its (single) encoded content stream.
fn page_form(doc: &mut Document, page: ObjectId) -> Result<(ObjectId, f64, f64)> {
    let media = find_inherited(doc, page, b"MediaBox")
        .and_then(|m| m.as_array().ok().cloned())
        .unwrap_or_else(|| vec![0.into(), 0.into(), 612.into(), 792.into()]);
    let numbers: Vec<f64> = media
        .iter()
        .filter_map(|n| n.as_float().ok())
        .map(f64::from)
        .collect();
    let (width, height) = match numbers.as_slice() {
        [x0, y0, x1, y1] => (x1 - x0, y1 - y0),
        _ => (612.0, 792.0),
    };
    let resources = effective_resources(doc, page);
    let mut dict = dictionary! {
        "Type" => "XObject", "Subtype" => "Form", "BBox" => media, "Resources" => resources,
    };
    let contents = doc.get_page_contents(page);
    let stream = if let [single] = contents.as_slice() {
        let source = doc.get_object(*single)?.as_stream()?;
        for key in [b"Filter".as_slice(), b"DecodeParms"] {
            if let Ok(value) = source.dict.get(key) {
                dict.set(key, value.clone());
            }
        }
        Stream::new(dict, source.content.clone())
    } else {
        let mut stream = Stream::new(dict, doc.get_page_content(page));
        let _ = stream.compress();
        stream
    };
    Ok((doc.add_object(stream), width, height))
}

fn find_inherited(doc: &Document, page: ObjectId, key: &[u8]) -> Option<Object> {
    let mut current = page;
    for _ in 0..64 {
        let dict = doc.get_dictionary(current).ok()?;
        if let Ok(value) = dict.get(key) {
            return Some(value.clone());
        }
        current = dict.get(b"Parent").and_then(Object::as_reference).ok()?;
    }
    None
}

/// Four pages per sheet (2 x 2, same sheet size as the first page).
pub fn n_up_4(input: &[u8]) -> Result<Vec<u8>> {
    let mut doc = Document::load_mem(input)?;
    let pages: Vec<ObjectId> = doc.get_pages().into_values().collect();
    let root_pages = doc.catalog()?.get(b"Pages")?.as_reference()?;
    let mut forms = Vec::with_capacity(pages.len());
    for &page in &pages {
        forms.push(page_form(&mut doc, page)?);
    }
    let (sheet_w, sheet_h) = forms.first().map(|f| (f.1, f.2)).unwrap_or((612.0, 792.0));
    let mut kids = Vec::new();
    for group in forms.chunks(4) {
        let mut content = String::new();
        let mut xobjects = Dictionary::new();
        for (slot, (form, w, h)) in group.iter().enumerate() {
            let (cell_w, cell_h) = (sheet_w / 2.0, sheet_h / 2.0);
            let scale = (cell_w / w).min(cell_h / h);
            let x = (slot % 2) as f64 * cell_w + (cell_w - w * scale) / 2.0;
            let y = sheet_h - (slot / 2 + 1) as f64 * cell_h + (cell_h - h * scale) / 2.0;
            content.push_str(&format!(
                "q {scale} 0 0 {scale} {x} {y} cm /P{} Do Q\n",
                slot + 1
            ));
            xobjects.set(format!("P{}", slot + 1), *form);
        }
        let mut stream = Stream::new(Dictionary::new(), content.into_bytes());
        let _ = stream.compress();
        let contents = doc.add_object(stream);
        kids.push(Object::Reference(doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => root_pages,
            "MediaBox" => vec![0.into(), 0.into(), sheet_w.into(), sheet_h.into()],
            "Resources" => dictionary! { "XObject" => xobjects },
            "Contents" => contents,
        })));
    }
    for page in pages {
        doc.objects.remove(&page);
    }
    let root = doc.get_dictionary_mut(root_pages)?;
    root.set("Count", kids.len() as i64);
    root.set("Kids", kids);
    doc.prune_objects();
    save_modern(&mut doc)
}
