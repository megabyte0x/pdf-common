//! Document parts (ISO 32000-2 §14.12): a tree that divides the pages of
//! a document into parts, such as the records of a print run or the
//! chapters of a book, with metadata on every part, and the `GoToDp`
//! action that jumps to a part.
//!
//! The leaves of the tree each cover a run of consecutive pages. Runs do
//! not overlap and follow page order. Document parts exist in PDF 2.0
//! (and, as an extension, in PDF/VT files of version 1.6).

use std::collections::{HashMap, HashSet};

use pdfc_core::{Dictionary, Document, Object, ObjectId};

use crate::doc::catalog_id;
use crate::error::{OpsError, OpsResult, invalid};
use crate::pdf20::require_pdf20;

/// Most parts read or written, over the whole tree.
pub const PARTS_MAX: usize = 1 << 16;
/// Deepest part tree read or written. The root is at depth 1.
pub const PART_DEPTH_MAX: usize = 64;
/// Longest name in the list of level names.
pub const PART_NAME_BYTES_MAX: usize = 127;

/// One node of the part tree.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DocumentPart {
    /// For a leaf: its first and last page, 0-based and inclusive. `None`
    /// for a part that is made of sub-parts.
    pub pages: Option<(usize, usize)>,
    /// The sub-parts, in order. Empty for a leaf.
    pub children: Vec<DocumentPart>,
    /// The part's metadata (`/DPM`), if any. Values that are references
    /// point into the document the part was read from.
    pub metadata: Option<Dictionary<'static>>,
}

impl DocumentPart {
    /// A leaf covering pages `first..=last` (0-based).
    #[must_use]
    pub fn leaf(first: usize, last: usize) -> Self {
        Self {
            pages: Some((first, last)),
            ..Self::default()
        }
    }

    /// A part made of `children`.
    #[must_use]
    pub fn node(children: Vec<DocumentPart>) -> Self {
        Self {
            children,
            ..Self::default()
        }
    }

    /// The part reached from this one by following `path`, a list of
    /// 0-based child indices. An empty path is this part.
    #[must_use]
    pub fn descendant(&self, path: &[usize]) -> Option<&DocumentPart> {
        let mut part = self;
        for &index in path {
            part = part.children.get(index)?;
        }
        Some(part)
    }
}

/// The part tree of a document.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DocumentParts {
    /// The root part. It stands for the whole document.
    pub root: DocumentPart,
    /// Names of the levels of the tree, root level first
    /// (`/NodeNameList`), e.g. `["Run", "Record"]`. May be empty.
    pub level_names: Vec<String>,
    /// The level whose parts are records (`/RecordLevel`), counted from 0
    /// at the root.
    pub record_level: Option<u32>,
}

fn pages_by_id(document: &Document<'_>) -> HashMap<ObjectId, usize> {
    document
        .page_ids()
        .into_iter()
        .enumerate()
        .map(|(index, id)| (id, index))
        .collect()
}

fn root_dictionary<'s, 'a>(document: &'s Document<'a>) -> Option<&'s Dictionary<'a>> {
    let catalog = document.catalog().ok()?;
    document
        .dereference(catalog.get(b"DPartRoot").ok()?)
        .as_dict()
        .ok()
}

/// The children of a part: `/DParts` is an array of arrays of references.
/// A flat array of references is read too.
pub(crate) fn child_ids(document: &Document<'_>, part: &Dictionary<'_>) -> Vec<ObjectId> {
    let Ok(outer) = part
        .get(b"DParts")
        .map(|value| document.dereference(value))
        .and_then(Object::as_array)
    else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for entry in outer {
        match entry {
            Object::Reference(id) => match document.get_object(*id) {
                Ok(Object::Array(inner)) => {
                    ids.extend(inner.iter().filter_map(|e| e.as_reference().ok()));
                }
                _ => ids.push(*id),
            },
            Object::Array(inner) => {
                ids.extend(inner.iter().filter_map(|e| e.as_reference().ok()));
            }
            _ => {}
        }
    }
    ids
}

/// Reads the part tree. A document without one yields `None`.
///
/// # Errors
/// [`OpsError::Invalid`] when the tree is malformed: a part that is not a
/// dictionary, that loops back on itself, or whose `/Start` or `/End` is
/// not a page of the document. [`OpsError::Limit`] above [`PARTS_MAX`]
/// parts or [`PART_DEPTH_MAX`] levels.
pub fn read_document_parts(document: &Document<'_>) -> OpsResult<Option<DocumentParts>> {
    let Some(root) = root_dictionary(document) else {
        return Ok(None);
    };
    let Ok(root_node) = root.get(b"DPartRootNode").and_then(Object::as_reference) else {
        return Err(invalid("the part tree has no root node"));
    };
    let pages = pages_by_id(document);
    let mut seen = HashSet::new();
    let root_part = read_part(document, root_node, &pages, &mut seen, 1)?;
    let level_names = root
        .get(b"NodeNameList")
        .map(|value| document.dereference(value))
        .and_then(Object::as_array)
        .map(|names| {
            names
                .iter()
                .filter_map(|name| name.as_name().ok())
                .map(|name| String::from_utf8_lossy(name).into_owned())
                .collect()
        })
        .unwrap_or_default();
    let record_level = root
        .get(b"RecordLevel")
        .and_then(Object::as_i64)
        .ok()
        .and_then(|level| u32::try_from(level).ok());
    Ok(Some(DocumentParts {
        root: root_part,
        level_names,
        record_level,
    }))
}

fn read_part(
    document: &Document<'_>,
    id: ObjectId,
    pages: &HashMap<ObjectId, usize>,
    seen: &mut HashSet<ObjectId>,
    depth: usize,
) -> OpsResult<DocumentPart> {
    if depth > PART_DEPTH_MAX {
        return Err(OpsError::Limit("document part depth"));
    }
    if !seen.insert(id) {
        return Err(invalid("the part tree loops back on itself"));
    }
    if seen.len() > PARTS_MAX {
        return Err(OpsError::Limit("document parts"));
    }
    let dict = document
        .get_dictionary(id)
        .map_err(|_| invalid("a document part is not a dictionary"))?;
    let metadata = dict
        .get(b"DPM")
        .map(|value| document.dereference(value))
        .and_then(Object::as_dict)
        .ok()
        .map(|dpm| dpm.clone().into_owned());
    let children = child_ids(document, dict);
    if !children.is_empty() {
        let children = children
            .into_iter()
            .map(|child| read_part(document, child, pages, seen, depth + 1))
            .collect::<OpsResult<Vec<_>>>()?;
        return Ok(DocumentPart {
            pages: None,
            children,
            metadata,
        });
    }
    let page_of =
        |key: &[u8]| -> OpsResult<Option<usize>> {
            match dict.get(key).and_then(Object::as_reference) {
                Ok(page) => pages.get(&page).copied().map(Some).ok_or_else(|| {
                    invalid("a document part points at something that is not a page")
                }),
                Err(_) => Ok(None),
            }
        };
    let Some(first) = page_of(b"Start")? else {
        return Err(invalid("a document part has neither pages nor sub-parts"));
    };
    let last = page_of(b"End")?.unwrap_or(first);
    if last < first {
        return Err(invalid("a document part ends before it starts"));
    }
    Ok(DocumentPart {
        pages: Some((first, last)),
        children: Vec::new(),
        metadata,
    })
}

/// Checks a tree before it is written; returns its number of parts.
fn validate(parts: &DocumentParts, page_count: usize) -> OpsResult<usize> {
    for name in &parts.level_names {
        if name.is_empty() || name.len() > PART_NAME_BYTES_MAX {
            return Err(invalid("a level name is empty or too long"));
        }
    }
    let mut count = 0_usize;
    let mut next_free_page = 0_usize;
    let mut deepest = 0_usize;
    // Depth-first, children in order, so that leaves come in page order.
    let mut stack = vec![(&parts.root, 1_usize)];
    while let Some((part, depth)) = stack.pop() {
        count += 1;
        deepest = deepest.max(depth);
        if count > PARTS_MAX {
            return Err(OpsError::Limit("document parts"));
        }
        if depth > PART_DEPTH_MAX {
            return Err(OpsError::Limit("document part depth"));
        }
        match (part.pages, part.children.is_empty()) {
            (Some(_), false) => {
                return Err(invalid("a part has both pages and sub-parts"));
            }
            (None, true) => {
                return Err(invalid("a part has neither pages nor sub-parts"));
            }
            (Some((first, last)), true) => {
                if last < first || last >= page_count {
                    return Err(invalid("a part's pages are out of range"));
                }
                if first < next_free_page {
                    return Err(invalid("parts overlap or are not in page order"));
                }
                next_free_page = last + 1;
            }
            (None, false) => {
                stack.extend(part.children.iter().rev().map(|child| (child, depth + 1)));
            }
        }
    }
    if let Some(level) = parts.record_level
        && usize::try_from(level).map_or(true, |level| level >= deepest)
    {
        return Err(invalid("the record level is deeper than the tree"));
    }
    if !parts.level_names.is_empty() && parts.level_names.len() != deepest {
        return Err(invalid(
            "there must be one level name per level of the tree",
        ));
    }
    Ok(count)
}

/// Stores `parts` as the document's part tree, replacing an earlier one,
/// and marks every page of a leaf with the part it belongs to.
///
/// The objects of a replaced tree stay in the file until
/// [`crate::doc::remove_unused_objects`] runs.
///
/// # Errors
/// [`OpsError::Unsupported`] when the document is not PDF 2.0;
/// [`OpsError::Invalid`] when a part has both pages and sub-parts or
/// neither, when page runs are out of range, overlap or are out of page
/// order, when the level names do not match the depth of the tree, or
/// when the record level is not a level of the tree; [`OpsError::Limit`]
/// above [`PARTS_MAX`] parts or [`PART_DEPTH_MAX`] levels.
pub fn write_document_parts(document: &mut Document<'_>, parts: &DocumentParts) -> OpsResult<()> {
    require_pdf20(document)?;
    let catalog = catalog_id(document)?;
    let page_ids = document.page_ids();
    validate(parts, page_ids.len())?;
    remove_document_parts(document)?;

    let root_id = document.new_object_id();
    let mut root = Dictionary::with_capacity(4);
    root.set("Type", Object::name("DPartRoot"));
    if !parts.level_names.is_empty() {
        let names = parts
            .level_names
            .iter()
            .map(|name| Object::name(name.as_bytes()))
            .collect::<Vec<_>>();
        root.set("NodeNameList", Object::Array(names));
    }
    if let Some(level) = parts.record_level {
        root.set("RecordLevel", level);
    }
    let root_node = document.new_object_id();
    root.set("DPartRootNode", Object::Reference(root_node));
    document.objects.insert(root_id, Object::Dictionary(root));

    // (part, its object id, its parent's object id)
    let mut stack = vec![(&parts.root, root_node, root_id)];
    while let Some((part, id, parent)) = stack.pop() {
        let mut dict = Dictionary::with_capacity(5);
        dict.set("Type", Object::name("DPart"));
        dict.set("Parent", Object::Reference(parent));
        if let Some(metadata) = &part.metadata {
            dict.set("DPM", Object::Dictionary(metadata.clone()));
        }
        if let Some((first, last)) = part.pages {
            dict.set("Start", Object::Reference(page_ids[first]));
            if last > first {
                dict.set("End", Object::Reference(page_ids[last]));
            }
            for &page in &page_ids[first..=last] {
                if let Ok(page) = document.get_dictionary_mut(page) {
                    page.set("DPart", Object::Reference(id));
                }
            }
        } else {
            let mut children = Vec::with_capacity(part.children.len());
            for child in &part.children {
                let child_id = document.new_object_id();
                children.push(Object::Reference(child_id));
                stack.push((child, child_id, id));
            }
            dict.set("DParts", Object::Array(vec![Object::Array(children)]));
        }
        document.objects.insert(id, Object::Dictionary(dict));
    }
    document
        .get_dictionary_mut(catalog)
        .map_err(|_| invalid("the catalog is not a dictionary"))?
        .set("DPartRoot", Object::Reference(root_id));
    Ok(())
}

/// Removes the part tree: the catalog entry and the `/DPart` entry of
/// every page. Returns whether there was one.
///
/// # Errors
/// [`OpsError::Invalid`] for a document without a catalog.
pub fn remove_document_parts(document: &mut Document<'_>) -> OpsResult<bool> {
    let catalog = catalog_id(document)?;
    let mut found = false;
    for page in document.page_ids() {
        if let Ok(page) = document.get_dictionary_mut(page) {
            found |= page.remove(b"DPart").is_some();
        }
    }
    let catalog = document
        .get_dictionary_mut(catalog)
        .map_err(|_| invalid("the catalog is not a dictionary"))?;
    found |= catalog.remove(b"DPartRoot").is_some();
    Ok(found)
}

/// The object of the part at `path` (0-based child indices from the
/// root; an empty path is the root part).
fn part_id(document: &Document<'_>, path: &[usize]) -> OpsResult<ObjectId> {
    let root = root_dictionary(document).ok_or_else(|| invalid("the document has no parts"))?;
    let mut id = root
        .get(b"DPartRootNode")
        .and_then(Object::as_reference)
        .map_err(|_| invalid("the part tree has no root node"))?;
    if path.len() >= PART_DEPTH_MAX {
        return Err(OpsError::Limit("document part depth"));
    }
    for &index in path {
        let dict = document
            .get_dictionary(id)
            .map_err(|_| invalid("a document part is not a dictionary"))?;
        id = child_ids(document, dict)
            .get(index)
            .copied()
            .ok_or_else(|| invalid("there is no part at that path"))?;
    }
    Ok(id)
}

/// A `GoToDp` action that takes the reader to the first page of the part
/// at `path` (0-based child indices from the root; an empty path is the
/// root part). Use the result as the `/A` of a link or bookmark, or with
/// [`set_open_action`].
///
/// # Errors
/// [`OpsError::Invalid`] when the document has no part at `path`.
pub fn go_to_part_action(
    document: &Document<'_>,
    path: &[usize],
) -> OpsResult<Dictionary<'static>> {
    let id = part_id(document, path)?;
    let mut action = Dictionary::with_capacity(3);
    action.set("Type", Object::name("Action"));
    action.set("S", Object::name("GoToDp"));
    action.set("Dp", Object::Reference(id));
    Ok(action)
}

/// Makes the document open at the part at `path`.
///
/// # Errors
/// As [`go_to_part_action`]; [`OpsError::Unsupported`] when the document
/// is not PDF 2.0.
pub fn set_open_action(document: &mut Document<'_>, path: &[usize]) -> OpsResult<()> {
    require_pdf20(document)?;
    let action = go_to_part_action(document, path)?;
    let catalog = catalog_id(document)?;
    document
        .get_dictionary_mut(catalog)
        .map_err(|_| invalid("the catalog is not a dictionary"))?
        .set("OpenAction", Object::Dictionary(action));
    Ok(())
}

/// Where a `GoToDp` action leads: the path of its part (see
/// [`DocumentPart::descendant`]) and the 0-based page the reader shows,
/// which is the first page of the part. `None` when `action` is not a
/// `GoToDp` action or its part is not in the document's part tree.
#[must_use]
pub fn part_action_target(
    document: &Document<'_>,
    action: &Dictionary<'_>,
) -> Option<(Vec<usize>, usize)> {
    if action.get(b"S").and_then(Object::as_name).ok()? != b"GoToDp" {
        return None;
    }
    let wanted = action.get(b"Dp").and_then(Object::as_reference).ok()?;
    let root = root_dictionary(document)?;
    let root_node = root
        .get(b"DPartRootNode")
        .and_then(Object::as_reference)
        .ok()?;
    let pages = pages_by_id(document);
    // Walk the tree in order, looking for the part and remembering the path.
    let mut seen = HashSet::new();
    let mut stack = vec![(root_node, Vec::new())];
    let mut found: Option<(ObjectId, Vec<usize>)> = None;
    while let Some((id, path)) = stack.pop() {
        if !seen.insert(id) || seen.len() > PARTS_MAX || path.len() > PART_DEPTH_MAX {
            continue;
        }
        if id == wanted {
            found = Some((id, path));
            break;
        }
        let Ok(dict) = document.get_dictionary(id) else {
            continue;
        };
        for (index, child) in child_ids(document, dict).into_iter().enumerate().rev() {
            let mut child_path = path.clone();
            child_path.push(index);
            stack.push((child, child_path));
        }
    }
    let (mut id, path) = found?;
    // The first page of a part is the start of its first leaf.
    for _ in 0..=PART_DEPTH_MAX {
        let dict = document.get_dictionary(id).ok()?;
        if let Some(&child) = child_ids(document, dict).first() {
            id = child;
        } else {
            let page = dict.get(b"Start").and_then(Object::as_reference).ok()?;
            return Some((path, *pages.get(&page)?));
        }
    }
    None
}
