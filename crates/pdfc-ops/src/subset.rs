//! Splitting and page extraction: new documents made of some pages of a
//! source, each with only the objects those pages reach.
//!
//! The source is parsed once ([`PageSubsetter`]); every output gets a fresh
//! catalog and a flat page tree, objects renumbered from 1, inherited page
//! attributes materialised, and references to pages that are not part of
//! the output (links, `/P` back-pointers) set to `null`. Document-level
//! structures (outlines, forms, names) are not carried over. Unlike
//! [`crate::split`], which mirrors a stricter copier and refuses such
//! documents, this accepts any readable, unencrypted PDF.

use std::collections::{HashMap, HashSet, VecDeque};

use pdfc_core::{Dictionary, Document, Object, ObjectId};

use crate::doc::{self, page_list};
use crate::error::{OpsError, OpsResult, invalid};
use crate::outline::{Bookmark, read_bookmarks};
use crate::range::{MAX_SELECTED_PAGES, parse_page_range};

const CATALOG_ID: ObjectId = (1, 0);
const PAGES_ID: ObjectId = (2, 0);

/// A parsed source document from which page subsets are written.
#[derive(Debug)]
pub struct PageSubsetter<'a> {
    document: Document<'a>,
    pages: Vec<ObjectId>,
    page_set: HashSet<ObjectId>,
    /// Objects never copied: the catalog and the page-tree nodes.
    excluded: HashSet<ObjectId>,
}

impl<'a> PageSubsetter<'a> {
    /// Parses `bytes`.
    ///
    /// # Errors
    /// [`OpsError::Invalid`] for unreadable input or a document without
    /// pages; [`OpsError::Unsupported`] when it is password protected or
    /// signed.
    pub fn new(bytes: &'a [u8]) -> OpsResult<Self> {
        Self::from_document(doc::open(bytes)?)
    }

    /// Wraps an already loaded (and decrypted) document.
    ///
    /// # Errors
    /// As for [`PageSubsetter::new`], which includes a signed document.
    pub fn from_document(mut document: Document<'a>) -> OpsResult<Self> {
        if document.is_encrypted() {
            return Err(OpsError::Unsupported("the document is still encrypted"));
        }
        doc::apply_signature_policy(&mut document, doc::SignaturePolicy::Reject)?;
        let pages = page_list(&document)?;
        doc::materialize_pages(&mut document, &pages, None);
        let page_set: HashSet<ObjectId> = pages.iter().copied().collect();
        let mut excluded = HashSet::new();
        if let Ok(root) = doc::catalog_id(&document) {
            excluded.insert(root);
        }
        for (&id, object) in &document.objects {
            if let Object::Dictionary(dict) = object
                && !page_set.contains(&id)
                && (dict.has_type(b"Pages") || dict.has_type(b"Catalog"))
            {
                excluded.insert(id);
            }
        }
        Ok(Self {
            document,
            pages,
            page_set,
            excluded,
        })
    }

    /// Number of pages of the source.
    #[must_use]
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// The source document (after inherited attributes were materialised).
    #[must_use]
    pub fn document(&self) -> &Document<'a> {
        &self.document
    }

    /// A new document holding the pages at `indices` (0-based) in that
    /// order. A repeated index yields a separate page object (without
    /// annotations).
    ///
    /// # Errors
    /// [`OpsError::Invalid`] for an empty selection or an index out of range.
    pub fn subset_document(&self, indices: &[usize]) -> OpsResult<Document<'a>> {
        if indices.is_empty() {
            return Err(invalid("no pages selected"));
        }
        if indices.len() > MAX_SELECTED_PAGES {
            return Err(OpsError::Limit("pages selected"));
        }
        if let Some(&bad) = indices.iter().find(|&&i| i >= self.pages.len()) {
            return Err(invalid(format!(
                "page index {bad} is out of range ({} pages)",
                self.pages.len()
            )));
        }
        let plan = self.plan(indices);
        Ok(self.build(&plan))
    }

    /// [`PageSubsetter::subset_document`], saved compactly.
    ///
    /// # Errors
    /// As for [`PageSubsetter::subset_document`].
    pub fn extract(&self, indices: &[usize]) -> OpsResult<Vec<u8>> {
        Ok(doc::save(&self.subset_document(indices)?))
    }

    /// Allocates output ids for the chosen pages and everything they reach.
    fn plan(&self, indices: &[usize]) -> Plan {
        let mut next = PAGES_ID.0 + 1;
        let mut plan = Plan {
            id_map: HashMap::with_capacity(indices.len() * 4),
            kids: Vec::with_capacity(indices.len()),
            repeats: Vec::new(),
            order: Vec::new(),
        };
        let mut queue = VecDeque::new();
        for &index in indices {
            let page = self.pages[index];
            let new_id = (next, 0);
            next += 1;
            plan.kids.push(new_id);
            if let std::collections::hash_map::Entry::Vacant(slot) = plan.id_map.entry(page) {
                slot.insert(new_id);
                plan.order.push(page);
                queue.push_back(page);
            } else {
                plan.repeats.push((page, new_id));
            }
        }
        let mut references = Vec::new();
        // Each id is queued once, on its first insertion into `id_map`.
        while let Some(old) = queue.pop_front() {
            let Some(object) = self.document.objects.get(&old) else {
                continue;
            };
            references.clear();
            collect_references(object, self.page_set.contains(&old), &mut references);
            for &target in &references {
                if self.page_set.contains(&target)
                    || self.excluded.contains(&target)
                    || plan.id_map.contains_key(&target)
                    || !self.document.objects.contains_key(&target)
                {
                    continue;
                }
                plan.id_map.insert(target, (next, 0));
                next += 1;
                plan.order.push(target);
                queue.push_back(target);
            }
        }
        plan
    }

    fn build(&self, plan: &Plan) -> Document<'a> {
        // The header alone can understate the version: the catalog may
        // raise it, and the output has a new catalog.
        let mut output = Document::with_version(self.document.effective_version());
        for &old in &plan.order {
            let Some(object) = self.document.objects.get(&old) else {
                continue;
            };
            let mut copy = object.clone();
            remap_references(&mut copy, &plan.id_map);
            if self.page_set.contains(&old)
                && let Object::Dictionary(page) = &mut copy
            {
                page.set("Parent", Object::Reference(PAGES_ID));
            }
            output.objects.insert(plan.id_map[&old], copy);
        }
        for &(old, new_id) in &plan.repeats {
            if let Some(Object::Dictionary(page)) = output.objects.get(&plan.id_map[&old]) {
                let mut page = page.clone();
                page.remove(b"Annots");
                output.objects.insert(new_id, Object::Dictionary(page));
            }
        }
        let mut pages = Dictionary::with_capacity(3);
        pages.set("Type", Object::name("Pages"));
        pages.set("Count", plan.kids.len());
        pages.set(
            "Kids",
            Object::Array(plan.kids.iter().copied().map(Object::Reference).collect()),
        );
        output.objects.insert(PAGES_ID, Object::Dictionary(pages));
        let mut catalog = Dictionary::with_capacity(2);
        catalog.set("Type", Object::name("Catalog"));
        catalog.set("Pages", Object::Reference(PAGES_ID));
        output
            .objects
            .insert(CATALOG_ID, Object::Dictionary(catalog));
        output.trailer.set("Root", Object::Reference(CATALOG_ID));
        output.max_id = output.objects.keys().next_back().map_or(0, |id| id.0);
        output
    }
}

/// Which source objects go into one output, and their new ids.
struct Plan {
    id_map: HashMap<ObjectId, ObjectId>,
    /// Output page ids in order.
    kids: Vec<ObjectId>,
    /// Extra output ids for pages selected more than once.
    repeats: Vec<(ObjectId, ObjectId)>,
    /// Source ids in the order they were reached.
    order: Vec<ObjectId>,
}

/// Collects outgoing references; a page's `/Parent` is skipped.
fn collect_references(object: &Object<'_>, is_page: bool, out: &mut Vec<ObjectId>) {
    let mut pending: Vec<&Object<'_>> = Vec::new();
    match object {
        Object::Dictionary(dict) if is_page => {
            pending.extend(dict.iter().filter(|(k, _)| *k != b"Parent").map(|(_, v)| v));
        }
        _ => pending.push(object),
    }
    // Every node is pushed once.
    while let Some(node) = pending.pop() {
        match node {
            Object::Reference(id) => out.push(*id),
            Object::Array(items) => pending.extend(items.iter()),
            Object::Dictionary(dict) => pending.extend(dict.iter().map(|(_, v)| v)),
            Object::Stream(stream) => pending.extend(stream.dict.iter().map(|(_, v)| v)),
            _ => {}
        }
    }
}

/// Rewrites references through `id_map`; others become `null`.
pub(crate) fn remap_references(object: &mut Object<'_>, id_map: &HashMap<ObjectId, ObjectId>) {
    let mut pending: Vec<&mut Object<'_>> = vec![object];
    // Every node is pushed once.
    while let Some(node) = pending.pop() {
        match node {
            Object::Reference(id) => match id_map.get(id) {
                Some(&new_id) => *id = new_id,
                None => *node = Object::Null,
            },
            Object::Array(items) => pending.extend(items.iter_mut()),
            Object::Dictionary(dict) => pending.extend(dict.iter_mut().map(|(_, v)| v)),
            Object::Stream(stream) => pending.extend(stream.dict.iter_mut().map(|(_, v)| v)),
            _ => {}
        }
    }
}

/// One PDF per page.
///
/// # Errors
/// As for [`PageSubsetter::new`].
pub fn split_single_pages(bytes: &[u8]) -> OpsResult<Vec<Vec<u8>>> {
    split_every(bytes, 1)
}

/// One PDF per `chunk_pages` consecutive pages (the last may be shorter).
///
/// # Errors
/// [`OpsError::Invalid`] when `chunk_pages` is zero; otherwise as for
/// [`PageSubsetter::new`].
pub fn split_every(bytes: &[u8], chunk_pages: usize) -> OpsResult<Vec<Vec<u8>>> {
    if chunk_pages == 0 {
        return Err(invalid("chunk size must be at least one page"));
    }
    let subsetter = PageSubsetter::new(bytes)?;
    let indices: Vec<usize> = (0..subsetter.page_count()).collect();
    indices
        .chunks(chunk_pages)
        .map(|chunk| subsetter.extract(chunk))
        .collect()
}

/// One PDF per range expression (see [`crate::range`]).
///
/// # Errors
/// As for [`parse_page_range`] and [`PageSubsetter::new`].
pub fn split_by_ranges(bytes: &[u8], expressions: &[&str]) -> OpsResult<Vec<Vec<u8>>> {
    let subsetter = PageSubsetter::new(bytes)?;
    expressions
        .iter()
        .map(|expression| {
            let indices = parse_page_range(expression, subsetter.page_count())?;
            subsetter.extract(&indices)
        })
        .collect()
}

/// One PDF holding the pages a range expression selects.
///
/// # Errors
/// As for [`split_by_ranges`].
pub fn extract_range(bytes: &[u8], expression: &str) -> OpsResult<Vec<u8>> {
    let subsetter = PageSubsetter::new(bytes)?;
    let indices = parse_page_range(expression, subsetter.page_count())?;
    subsetter.extract(&indices)
}

/// Splits before every page that a bookmark at `level` (0: top level)
/// points to. Pages before the first such bookmark form the first part.
/// Returns `(title of the bookmark that starts the part, PDF)` pairs; the
/// leading part's title is empty.
///
/// # Errors
/// [`OpsError::Invalid`] when the document has no bookmark at that level
/// with a page target; otherwise as for [`PageSubsetter::new`].
pub fn split_by_bookmarks(bytes: &[u8], level: usize) -> OpsResult<Vec<(String, Vec<u8>)>> {
    let subsetter = PageSubsetter::new(bytes)?;
    let bookmarks = read_bookmarks(subsetter.document())?;
    let mut starts: Vec<(usize, String)> = Vec::new();
    collect_level(&bookmarks, level, &mut starts);
    starts.sort_by_key(|(page, _)| *page);
    starts.dedup_by_key(|(page, _)| *page);
    if starts.is_empty() {
        return Err(invalid(format!(
            "no bookmark at level {level} points to a page"
        )));
    }
    if starts[0].0 != 0 {
        starts.insert(0, (0, String::new()));
    }
    let count = subsetter.page_count();
    let mut parts = Vec::with_capacity(starts.len());
    for (position, (first, title)) in starts.iter().enumerate() {
        let end = starts.get(position + 1).map_or(count, |(next, _)| *next);
        let indices: Vec<usize> = (*first..end).collect();
        parts.push((title.clone(), subsetter.extract(&indices)?));
    }
    Ok(parts)
}

/// Pushes `(target page, title)` of every bookmark at `level`.
fn collect_level(bookmarks: &[Bookmark], level: usize, out: &mut Vec<(usize, String)>) {
    let mut stack: Vec<(&Bookmark, usize)> = bookmarks.iter().map(|b| (b, 0)).collect();
    stack.reverse();
    // Each bookmark is pushed once; read_bookmarks bounds the tree size.
    while let Some((bookmark, depth)) = stack.pop() {
        if depth == level {
            if let Some(page) = bookmark.page {
                out.push((page, bookmark.title.clone()));
            }
            continue;
        }
        stack.extend(
            bookmark
                .children
                .iter()
                .rev()
                .map(|child| (child, depth + 1)),
        );
    }
}
