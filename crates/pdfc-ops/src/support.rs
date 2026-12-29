//! Helpers shared by the operations: input validation and page-tree walking.

use std::collections::{BTreeMap, HashSet};

use pdfc_core::{Document, Object, ObjectId, XrefEntry};

/// `true` when every in-use cross-reference entry has a loaded object and
/// there are no loaded objects beyond those entries.
///
/// Both maps are ordered by object number, so they are compared in one
/// merge pass instead of one tree lookup per entry.
pub(crate) fn object_accounting_is_complete(document: &Document<'_>) -> bool {
    let entries = &document.reference_table.entries;
    let objects: &BTreeMap<ObjectId, Object<'_>> = &document.objects;
    let mut loaded = objects.keys();
    let mut live = 0_usize;
    for (&number, entry) in entries {
        let generation = match *entry {
            XrefEntry::Normal { generation, .. } => generation,
            XrefEntry::Compressed { .. } => 0,
            XrefEntry::Free | XrefEntry::UnusableFree => continue,
        };
        // Both maps are ordered and every loaded ID must match a live entry.
        if loaded.next() != Some(&(number, generation)) {
            return false;
        }
        live += 1;
    }
    debug_assert!(live <= objects.len());
    live == objects.len()
}

/// Follows one reference, returning the object itself when it dangles.
pub(crate) fn resolve<'s, 'a>(
    document: &'s Document<'a>,
    object: &'s Object<'a>,
) -> &'s Object<'a> {
    document.dereference(object)
}

/// Why a page-tree walk failed.
pub(crate) enum PageTreeError {
    /// The tree is malformed (maps to an "invalid input" error).
    Invalid(&'static str),
    /// The tree is well formed but its `/Count` disagrees with the pages
    /// found (maps to an "unsupported" error).
    CountMismatch,
}

/// Walks the page tree from the catalog in document order, strictly:
/// every node must be a dictionary typed `/Pages` or `/Page`, every kid a
/// reference, no node may be visited twice, and the root `/Count` must
/// equal the number of pages found.
pub(crate) fn collect_ordered_pages(
    document: &Document<'_>,
) -> Result<Vec<ObjectId>, PageTreeError> {
    let (root_pages_id, declared_count) = root_pages(document)?;
    let mut ordered = Vec::with_capacity(declared_count.min(document.objects.len()));
    let mut visited = HashSet::with_capacity(document.objects.len());
    let mut stack = vec![root_pages_id];
    // Every pop visits a new node or fails on the cycle, so there are at
    // most one more pops than objects.
    while let Some(node_id) = stack.pop() {
        if !visited.insert(node_id) {
            return Err(PageTreeError::Invalid(
                "input PDF page tree contains a cycle",
            ));
        }
        debug_assert!(visited.len() <= document.objects.len());
        let dict = document
            .objects
            .get(&node_id)
            .and_then(|o| o.as_dict().ok())
            .ok_or(PageTreeError::Invalid(
                "page tree node is missing or not a dictionary",
            ))?;
        let node_type = dict
            .get(b"Type")
            .ok()
            .and_then(|o| resolve(document, o).as_name().ok());
        match node_type {
            Some(b"Page") => ordered.push(node_id),
            Some(b"Pages") => {
                let kids = dict
                    .get(b"Kids")
                    .ok()
                    .and_then(|o| resolve(document, o).as_array().ok())
                    .ok_or(PageTreeError::Invalid("Pages node is missing /Kids array"))?;
                for kid in kids.iter().rev() {
                    let kid_id = kid.as_reference().map_err(|_| {
                        PageTreeError::Invalid("Pages /Kids entry is not a reference")
                    })?;
                    stack.push(kid_id);
                }
            }
            _ => {
                return Err(PageTreeError::Invalid(
                    "page tree node has unexpected /Type",
                ));
            }
        }
    }
    debug_assert!(ordered.len() <= visited.len());
    if ordered.is_empty() || ordered.len() != declared_count {
        return Err(PageTreeError::CountMismatch);
    }
    Ok(ordered)
}

/// Walks the page tree the way viewers do when it is not well formed: a
/// node without a usable `/Type` is a page unless it has `/Kids`, a
/// `/Pages` node met a second time is skipped (which ends a loop), kids
/// that are not references are skipped, and `/Count` is ignored. A page
/// listed twice is returned twice.
pub(crate) fn collect_pages_leniently(
    document: &Document<'_>,
) -> Result<Vec<ObjectId>, PageTreeError> {
    let root = document
        .catalog()
        .map_err(|_| PageTreeError::Invalid("input PDF is missing a valid catalog"))?
        .get(b"Pages")
        .and_then(Object::as_reference)
        .map_err(|_| PageTreeError::Invalid("input PDF catalog is missing /Pages"))?;
    let mut ordered = Vec::new();
    let mut expanded = HashSet::new();
    let mut stack = vec![root];
    // Each `/Pages` node is expanded once, so the passes are bounded by the
    // number of `/Kids` entries in the document.
    while let Some(node_id) = stack.pop() {
        let Some(dict) = document
            .objects
            .get(&node_id)
            .and_then(|o| o.as_dict().ok())
        else {
            continue;
        };
        let kids = dict
            .get(b"Kids")
            .ok()
            .and_then(|o| resolve(document, o).as_array().ok());
        let node_type = dict
            .get(b"Type")
            .ok()
            .and_then(|o| resolve(document, o).as_name().ok());
        let is_page = match node_type {
            Some(b"Page") => true,
            Some(b"Pages") => false,
            _ => kids.is_none(),
        };
        if is_page {
            ordered.push(node_id);
        } else if expanded.insert(node_id) {
            let kids = kids.into_iter().flatten();
            stack.extend(kids.rev().filter_map(|kid| kid.as_reference().ok()));
        }
    }
    if ordered.is_empty() {
        return Err(PageTreeError::Invalid("input PDF has no pages"));
    }
    Ok(ordered)
}

/// The root `/Pages` node of the catalog and its positive `/Count`.
fn root_pages(document: &Document<'_>) -> Result<(ObjectId, usize), PageTreeError> {
    let catalog = document
        .catalog()
        .map_err(|_| PageTreeError::Invalid("input PDF is missing a valid catalog"))?;
    let root_pages_id = catalog
        .get(b"Pages")
        .and_then(Object::as_reference)
        .map_err(|_| PageTreeError::Invalid("input PDF catalog is missing /Pages"))?;
    let root_pages = document
        .objects
        .get(&root_pages_id)
        .and_then(|o| o.as_dict().ok())
        .ok_or(PageTreeError::Invalid("input PDF /Pages root is invalid"))?;
    let declared_count = root_pages
        .get(b"Count")
        .ok()
        .and_then(|o| resolve(document, o).as_i64().ok())
        .filter(|&count| count > 0)
        .and_then(|count| usize::try_from(count).ok())
        .ok_or(PageTreeError::Invalid(
            "input PDF /Pages root has missing or zero /Count",
        ))?;
    assert!(declared_count > 0);
    Ok((root_pages_id, declared_count))
}

/// The common rejections of merge, rotate and split: encryption, repaired
/// cross-reference data, and incomplete object accounting.
///
/// A file with more than one cross-reference section (an incremental
/// update, or a linearized file) is accepted: the loader has already
/// applied the sections in order, newest definition last, so the objects
/// in memory are the document as its last save left it.
pub(crate) fn structural_rejection(document: &Document<'_>) -> Option<StructuralProblem> {
    if document.is_encrypted() || document.was_encrypted() || document.trailer.has(b"Encrypt") {
        return Some(StructuralProblem::Encrypted);
    }
    if document.xref_section_count == 0 || document.xref_recovery.is_some() {
        return Some(StructuralProblem::Repaired);
    }
    if !object_accounting_is_complete(document) {
        return Some(StructuralProblem::Accounting);
    }
    None
}

/// Removes what describes the layout of the input file and would be wrong
/// in a rewrite: the linearization parameter dictionary of a linearized
/// file. Only files with more than one cross-reference section can be
/// linearized, so a file saved in one piece is not scanned.
pub(crate) fn drop_input_layout(document: &mut Document<'_>) {
    if document.xref_section_count <= 1 {
        return;
    }
    let linearization: Vec<ObjectId> = document
        .objects
        .iter()
        .filter(|(_, object)| matches!(object, Object::Dictionary(dict) if dict.has(b"Linearized")))
        .map(|(&id, _)| id)
        .collect();
    for id in linearization {
        document.objects.remove(&id);
        document
            .reference_table
            .entries
            .insert(id.0, XrefEntry::Free);
    }
}

/// A reason an operation refuses an otherwise parseable document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StructuralProblem {
    Encrypted,
    Repaired,
    Accounting,
}
