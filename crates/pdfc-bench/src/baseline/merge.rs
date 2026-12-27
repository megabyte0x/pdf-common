//! PDF merge, written the usual way with lopdf. Used only as the benchmark
//! and parity baseline; never shipped.
#![allow(missing_docs, clippy::all, clippy::pedantic)]

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use lopdf::xref::XrefEntry;
use lopdf::{Dictionary, Document, Object, ObjectId};

const INHERITABLE_PAGE_KEYS: [&[u8]; 4] = [b"MediaBox", b"CropBox", b"Rotate", b"Resources"];

#[derive(Debug)]
pub enum MergeError {
    Unsupported(&'static str),
    Invalid(String),
}

impl std::fmt::Display for MergeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MergeError::Unsupported(message) => f.write_str(message),
            MergeError::Invalid(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for MergeError {}

impl From<lopdf::Error> for MergeError {
    fn from(error: lopdf::Error) -> Self {
        match error {
            lopdf::Error::Unimplemented(_) | lopdf::Error::Decryption(_) => {
                MergeError::Unsupported("this PDF variant is not supported by the Rust PDF merger")
            }
            other => MergeError::Invalid(other.to_string()),
        }
    }
}

pub fn merge_pdfs(inputs: &[&[u8]]) -> Result<Vec<u8>, MergeError> {
    if inputs.is_empty() {
        return Err(MergeError::Invalid(
            "at least one input PDF is required".to_string(),
        ));
    }

    let mut documents = Vec::with_capacity(inputs.len());
    let mut max_version = "1.5".to_string();

    for bytes in inputs {
        let document = load_supported_document(bytes)?;
        if compare_versions(&document.version, &max_version) == std::cmp::Ordering::Greater {
            max_version = document.version.clone();
        }
        documents.push(document);
    }

    let mut merged = Document::with_version(max_version);
    let catalog_id: ObjectId = (1, 0);
    let pages_id: ObjectId = (2, 0);
    let mut next_object_number: u32 = 3;
    let mut merged_page_ids: Vec<ObjectId> = Vec::new();

    for mut document in documents {
        let ordered_page_ids = collect_ordered_pages(&document)?;
        for &page_id in &ordered_page_ids {
            materialize_inherited_attributes(&mut document, page_id)?;
        }

        let excluded_ids = collect_excluded_ids(&document, &ordered_page_ids);
        let page_id_set: HashSet<ObjectId> = ordered_page_ids.iter().copied().collect();

        let mut id_map: HashMap<ObjectId, ObjectId> = HashMap::new();
        let mut queue: VecDeque<ObjectId> = VecDeque::new();

        for &page_id in &ordered_page_ids {
            let new_id = alloc_id(&mut next_object_number)?;
            id_map.insert(page_id, new_id);
            merged_page_ids.push(new_id);
            queue.push_back(page_id);
        }

        while let Some(old_id) = queue.pop_front() {
            let Some(object) = document.objects.get(&old_id) else {
                continue;
            };
            validate_supported_object(&document, object, 0)?;
            let is_page = page_id_set.contains(&old_id);
            let mut referenced = Vec::new();
            collect_object_references(object, is_page, &mut referenced);
            for target_id in referenced {
                if excluded_ids.contains(&target_id) || !document.objects.contains_key(&target_id) {
                    continue;
                }
                if !id_map.contains_key(&target_id) {
                    let new_id = alloc_id(&mut next_object_number)?;
                    id_map.insert(target_id, new_id);
                    queue.push_back(target_id);
                }
            }
        }

        for (old_id, new_id) in &id_map {
            let Some(original) = document.objects.get(old_id) else {
                continue;
            };
            let mut cloned = original.clone();
            remap_object_references(&mut cloned, &id_map);
            if page_id_set.contains(old_id) {
                if let Object::Dictionary(ref mut page_dict) = cloned {
                    page_dict.set("Parent", Object::Reference(pages_id));
                }
            } else if let Object::Stream(ref mut stream) = cloned {
                stream.dict.set("Length", stream.content.len() as i64);
            }
            merged.objects.insert(*new_id, cloned);
        }
    }

    let mut pages_dict = Dictionary::new();
    pages_dict.set("Type", Object::Name(b"Pages".to_vec()));
    pages_dict.set(
        "Kids",
        Object::Array(
            merged_page_ids
                .iter()
                .copied()
                .map(Object::Reference)
                .collect(),
        ),
    );
    pages_dict.set("Count", merged_page_ids.len() as i64);
    merged
        .objects
        .insert(pages_id, Object::Dictionary(pages_dict));

    let mut catalog_dict = Dictionary::new();
    catalog_dict.set("Type", Object::Name(b"Catalog".to_vec()));
    catalog_dict.set("Pages", Object::Reference(pages_id));
    merged
        .objects
        .insert(catalog_id, Object::Dictionary(catalog_dict));

    merged.trailer.set("Root", Object::Reference(catalog_id));
    merged.max_id = next_object_number.saturating_sub(1);

    let mut output = Vec::new();
    merged
        .save_modern(&mut output)
        .map_err(|error| MergeError::Invalid(error.to_string()))?;
    Ok(output)
}

fn load_supported_document(bytes: &[u8]) -> Result<Document, MergeError> {
    let document = Document::load_mem(bytes)?;
    if document.is_encrypted() || document.was_encrypted() || document.trailer.has(b"Encrypt") {
        return Err(MergeError::Unsupported(
            "encrypted PDFs are not supported by the Rust PDF merger",
        ));
    }
    if document.xref_section_count != 1 || document.xref_recovery.is_some() {
        return Err(MergeError::Unsupported(
            "incremental updates, multi-xref linearized PDFs, and repaired cross-reference data are not supported by the Rust PDF merger",
        ));
    }
    if !object_accounting_is_complete(&document.reference_table, &document.objects) {
        return Err(MergeError::Unsupported(
            "cross-reference entries do not match the loaded objects",
        ));
    }
    if let Ok(catalog) = document.catalog() {
        if catalog.has(b"OCProperties") {
            return Err(MergeError::Unsupported(
                "optional-content configurations (/OCProperties) are not supported by the Rust PDF merger",
            ));
        }
        let marked = catalog
            .get_deref(b"MarkInfo", &document)
            .and_then(Object::as_dict)
            .and_then(|info| info.get_deref(b"Marked", &document));
        if catalog.has(b"StructTreeRoot") || matches!(marked, Ok(Object::Boolean(true))) {
            return Err(MergeError::Unsupported(
                "tagged PDFs are not supported by the Rust PDF merger",
            ));
        }
        if catalog.has(b"URI") {
            return Err(MergeError::Unsupported(
                "catalog URI settings are not supported by the Rust PDF merger",
            ));
        }
        if [
            b"Outlines".as_slice(),
            b"AcroForm",
            b"Names",
            b"Dests",
            b"AF",
            b"OutputIntents",
        ]
        .iter()
        .any(|key| catalog.has(key))
        {
            return Err(MergeError::Unsupported(
                "document-level bookmarks, forms, named resources, attachments, and output intents are not supported by the Rust PDF merger",
            ));
        }
    }
    Ok(document)
}

fn validate_supported_object(
    document: &Document,
    object: &Object,
    depth: usize,
) -> Result<(), MergeError> {
    // Later reference collection and remapping walk this same direct tree.
    if depth > 256 {
        return Err(MergeError::Invalid(
            "object nesting exceeds 256".to_string(),
        ));
    }
    match object {
        Object::Array(items) => {
            for item in items {
                validate_supported_object(document, item, depth + 1)?;
            }
        }
        Object::Dictionary(dict) => {
            if let Ok(dest) = dict.get(b"Dest") {
                let resolved = resolve_object(document, dest);
                if matches!(resolved, Object::Name(_) | Object::String(_, _)) {
                    return Err(MergeError::Unsupported(
                        "named annotation destinations are not supported by the Rust PDF merger",
                    ));
                }
            }
            let is_goto = dict
                .get(b"S")
                .ok()
                .and_then(|o| resolve_object(document, o).as_name().ok())
                == Some(b"GoTo".as_slice());
            if is_goto {
                if let Ok(dest) = dict.get(b"D") {
                    let resolved = resolve_object(document, dest);
                    if matches!(resolved, Object::Name(_) | Object::String(_, _)) {
                        return Err(MergeError::Unsupported(
                            "named GoTo destinations are not supported by the Rust PDF merger",
                        ));
                    }
                }
            }
            for (_, value) in dict.iter() {
                validate_supported_object(document, value, depth + 1)?;
            }
        }
        Object::Stream(stream) => {
            for (_, value) in stream.dict.iter() {
                validate_supported_object(document, value, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn resolve_object<'a>(document: &'a Document, object: &'a Object) -> &'a Object {
    match object {
        Object::Reference(id) => document.objects.get(id).unwrap_or(object),
        _ => object,
    }
}

fn collect_ordered_pages(document: &Document) -> Result<Vec<ObjectId>, MergeError> {
    let catalog = document
        .catalog()
        .map_err(|_| MergeError::Invalid("input PDF is missing a valid catalog".to_string()))?;
    let root_pages_id = catalog
        .get(b"Pages")
        .and_then(|o| o.as_reference())
        .map_err(|_| MergeError::Invalid("input PDF catalog is missing /Pages".to_string()))?;

    let root_pages_dict = document
        .objects
        .get(&root_pages_id)
        .and_then(|o| o.as_dict().ok())
        .ok_or_else(|| MergeError::Invalid("input PDF /Pages root is invalid".to_string()))?;
    let declared_count = root_pages_dict
        .get(b"Count")
        .ok()
        .and_then(|o| resolve_object(document, o).as_i64().ok())
        .filter(|&count| count > 0)
        .ok_or_else(|| {
            MergeError::Invalid("input PDF /Pages root has missing or zero /Count".to_string())
        })? as usize;

    let mut ordered_pages = Vec::with_capacity(declared_count);
    let mut visited = HashSet::new();
    let mut stack = vec![root_pages_id];

    while let Some(node_id) = stack.pop() {
        if !visited.insert(node_id) {
            return Err(MergeError::Invalid(
                "input PDF page tree contains a cycle".to_string(),
            ));
        }
        let dict = document
            .objects
            .get(&node_id)
            .and_then(|o| o.as_dict().ok())
            .ok_or_else(|| {
                MergeError::Invalid("page tree node is missing or not a dictionary".to_string())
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
                        MergeError::Invalid("Pages node is missing /Kids array".to_string())
                    })?;
                for kid in kids.iter().rev() {
                    let kid_id = kid.as_reference().map_err(|_| {
                        MergeError::Invalid("Pages /Kids entry is not a reference".to_string())
                    })?;
                    stack.push(kid_id);
                }
            }
            _ => {
                return Err(MergeError::Invalid(
                    "page tree node has unexpected /Type".to_string(),
                ));
            }
        }
    }

    if ordered_pages.is_empty() || ordered_pages.len() != declared_count {
        return Err(MergeError::Unsupported(
            "input PDF page tree count does not match traversed pages",
        ));
    }
    Ok(ordered_pages)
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

fn materialize_inherited_attributes(
    document: &mut Document,
    page_id: ObjectId,
) -> Result<(), MergeError> {
    let mut inherited: Vec<(&[u8], Object)> = Vec::new();
    {
        let page_dict = match document.objects.get(&page_id) {
            Some(Object::Dictionary(dict)) => dict,
            _ => {
                return Err(MergeError::Invalid(
                    "page tree references a non-dictionary page object".to_string(),
                ));
            }
        };

        let missing: Vec<&[u8]> = INHERITABLE_PAGE_KEYS
            .iter()
            .copied()
            .filter(|key| {
                page_dict
                    .get(key)
                    .ok()
                    .map(|value| matches!(resolve_object(document, value), Object::Null))
                    .unwrap_or(true)
            })
            .collect();

        if !missing.is_empty() {
            let mut visited = HashSet::new();
            visited.insert(page_id);
            let mut parent = page_dict
                .get(b"Parent")
                .ok()
                .and_then(|o| o.as_reference().ok());
            let mut remaining = missing;

            while let Some(parent_id) = parent {
                if !visited.insert(parent_id) {
                    break;
                }
                let Some(Object::Dictionary(parent_dict)) = document.objects.get(&parent_id) else {
                    break;
                };
                remaining.retain(|&key| {
                    if let Ok(value) = parent_dict.get(key)
                        && !matches!(resolve_object(document, value), Object::Null)
                    {
                        inherited.push((key, value.clone()));
                        false
                    } else {
                        true
                    }
                });
                if remaining.is_empty() {
                    break;
                }
                parent = parent_dict
                    .get(b"Parent")
                    .ok()
                    .and_then(|o| o.as_reference().ok());
            }
        }
    }

    if !inherited.is_empty() {
        if let Some(Object::Dictionary(page_dict)) = document.objects.get_mut(&page_id) {
            for (key, value) in inherited {
                page_dict.set(key, value);
            }
        }
    }

    Ok(())
}

fn collect_excluded_ids(document: &Document, page_ids: &[ObjectId]) -> HashSet<ObjectId> {
    let mut excluded = HashSet::new();
    if let Ok(root_id) = document.trailer.get(b"Root").and_then(|o| o.as_reference()) {
        excluded.insert(root_id);
    }

    for &page_id in page_ids {
        let mut parent = document
            .objects
            .get(&page_id)
            .and_then(|o| o.as_dict().ok())
            .and_then(|d| d.get(b"Parent").ok())
            .and_then(|o| o.as_reference().ok());
        while let Some(parent_id) = parent {
            if !excluded.insert(parent_id) {
                break;
            }
            parent = document
                .objects
                .get(&parent_id)
                .and_then(|o| o.as_dict().ok())
                .and_then(|d| d.get(b"Parent").ok())
                .and_then(|o| o.as_reference().ok());
        }
    }

    for (&object_id, object) in &document.objects {
        let is_structural = match object {
            Object::Stream(stream) => matches!(
                stream.dict.get(b"Type").ok().and_then(|o| o.as_name().ok()),
                Some(b"ObjStm" | b"XRef")
            ),
            Object::Dictionary(dict) => {
                dict.has(b"Linearized")
                    || matches!(
                        dict.get(b"Type").ok().and_then(|o| o.as_name().ok()),
                        Some(b"Pages" | b"Catalog")
                    )
            }
            _ => false,
        };
        if is_structural {
            excluded.insert(object_id);
        }
    }

    excluded
}

fn collect_object_references(object: &Object, skip_parent: bool, out: &mut Vec<ObjectId>) {
    match object {
        Object::Reference(id) => out.push(*id),
        Object::Array(items) => {
            for item in items {
                collect_object_references(item, false, out);
            }
        }
        Object::Dictionary(dict) => {
            for (key, value) in dict.iter() {
                if skip_parent && key == b"Parent" {
                    continue;
                }
                collect_object_references(value, false, out);
            }
        }
        Object::Stream(stream) => {
            for (key, value) in stream.dict.iter() {
                if key == b"Length" {
                    continue;
                }
                collect_object_references(value, false, out);
            }
        }
        _ => {}
    }
}

fn remap_object_references(object: &mut Object, id_map: &HashMap<ObjectId, ObjectId>) {
    match object {
        Object::Reference(id) => {
            if let Some(&new_id) = id_map.get(id) {
                *id = new_id;
            } else {
                *object = Object::Null;
            }
        }
        Object::Array(items) => {
            for item in items.iter_mut() {
                remap_object_references(item, id_map);
            }
        }
        Object::Dictionary(dict) => {
            for (_, value) in dict.iter_mut() {
                remap_object_references(value, id_map);
            }
        }
        Object::Stream(stream) => {
            for (_, value) in stream.dict.iter_mut() {
                remap_object_references(value, id_map);
            }
        }
        _ => {}
    }
}

fn alloc_id(next_object_number: &mut u32) -> Result<ObjectId, MergeError> {
    let number = *next_object_number;
    *next_object_number = number
        .checked_add(1)
        .ok_or_else(|| MergeError::Invalid("merged PDF object ID overflow".to_string()))?;
    Ok((number, 0))
}

fn compare_versions(left: &str, right: &str) -> std::cmp::Ordering {
    let parse = |version: &str| -> (u32, u32) {
        let mut parts = version.split('.');
        let major = parts.next().and_then(|p| p.parse().ok()).unwrap_or(1);
        let minor = parts.next().and_then(|p| p.parse().ok()).unwrap_or(4);
        (major, minor)
    };
    parse(left).cmp(&parse(right))
}
