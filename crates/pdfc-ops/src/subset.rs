//! Splitting and page extraction: new documents made of some pages of a
//! source, each with only the objects those pages use.
//!
//! The source is parsed once ([`PageSubsetter`]); every output gets a fresh
//! catalog and a flat page tree, objects renumbered from 1, inherited page
//! attributes materialised, and references to pages that are not part of
//! the output (links, `/P` back-pointers) set to `null`. Document-level
//! structures (outlines, forms, names) are not carried over, except from a
//! tagged document: its outputs keep the structure elements, bookmarks and
//! named destinations that belong to their pages. They drop the PDF/UA identifier, since part of a conforming
//! document need not conform. A document whose structure tree is damaged is
//! split as if it had no tags. Unlike
//! [`crate::split`], which mirrors a stricter copier and refuses such
//! documents, this accepts any readable, unencrypted PDF.
//!
//! Pages often share one list of pictures, fonts and other resources. When
//! pages are left out, an output keeps those that its own content names,
//! and leaves the others out. Content that cannot be read keeps them all,
//! and so does an output with every page.
//!
//! Developer extensions, requirements, document parts, and what the source
//! says about itself (information, metadata, viewer preferences) are kept
//! as [`crate::split`] describes.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, VecDeque};

use pdfc_core::{Dictionary, Document, IdMap, IdSet, IdState, Object, ObjectId};

use crate::about::{About, opening_destination};
use crate::doc::{self, page_list};
use crate::error::{OpsError, OpsResult, invalid};
use crate::merge::settle_structure_root;
use crate::outline::{Bookmark, read_bookmarks};
use crate::part_pages::{self, PartFilter, PartNodes};
use crate::pdf20::{add_extension, carried_extensions};
use crate::range::{MAX_SELECTED_PAGES, parse_page_range};
use crate::requirements::{add_requirement, read_requirements};
use crate::structure::{SourceEdits, StructureOutput, is_tagged};
use crate::tag_index::{TagIndex, TagSelection};
use crate::usage::{NameCache, UsedResources};

const CATALOG_ID: ObjectId = (1, 0);
const PAGES_ID: ObjectId = (2, 0);

/// Which references a copy does not follow, besides pages and the
/// objects that are never copied.
struct Follow<'s, 'a> {
    /// Tags are chosen by the pages they belong to.
    tags: Option<&'s TagIndex<'a>>,
    /// Document parts without a chosen page.
    parts: Option<&'s PartFilter<'s>>,
}

/// A parsed source document from which page subsets are written.
#[derive(Debug)]
pub struct PageSubsetter<'a> {
    document: Document<'a>,
    pages: Vec<ObjectId>,
    page_set: IdSet,
    /// Objects never copied: the catalog and the page-tree nodes.
    excluded: IdSet,
    /// The tags, when the document has them.
    tags: Option<TagIndex<'a>>,
    /// The document parts, when the document has them. Every page then
    /// names its part.
    parts: Option<PartNodes>,
    /// What the document says about itself as a whole.
    about: About<'a>,
    /// The resources that its content names.
    names: NameCache,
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
        settle_structure_root(&mut document);
        let tags = if is_tagged(&document) {
            TagIndex::new(&document).ok()
        } else {
            None
        };
        Ok(Self::from_parts(document, pages, tags))
    }

    /// Wraps a checked document whose pages have no inherited attributes.
    pub(crate) fn from_parts(
        mut document: Document<'a>,
        pages: Vec<ObjectId>,
        tags: Option<TagIndex<'a>>,
    ) -> Self {
        let parts = part_pages::mark_pages(&mut document, &pages).into_nodes();
        let page_set: IdSet = pages.iter().copied().collect();
        let mut excluded = IdSet::default();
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
        Self {
            about: About::read(&document, pages.len()).settled(),
            document,
            pages,
            page_set,
            excluded,
            tags,
            parts,
            names: NameCache::default(),
        }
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
    /// annotations and, in a tagged document, without tags: `/Marked` is
    /// then `false`).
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
        let Some(tags) = &self.tags else {
            let (plan, used) = self.plan(indices, None);
            return Ok(self.build(plan, used.as_ref(), None, indices));
        };
        let chosen: IdSet = indices.iter().map(|&index| self.pages[index]).collect();
        let selection = tags.select(&self.document, &chosen);
        let (plan, used) = self.plan(indices, Some((tags, &selection)));
        Ok(self.build(plan, used.as_ref(), Some(selection), indices))
    }

    /// [`PageSubsetter::subset_document`], saved compactly.
    ///
    /// # Errors
    /// As for [`PageSubsetter::subset_document`].
    pub fn extract(&self, indices: &[usize]) -> OpsResult<Vec<u8>> {
        Ok(doc::save(&self.subset_document(indices)?))
    }

    /// Allocates output ids for the chosen pages and everything they reach.
    fn plan(
        &self,
        indices: &[usize],
        tags: Option<(&TagIndex<'a>, &TagSelection<'a>)>,
    ) -> (Plan<'a>, Option<UsedResources<'_, 'a>>) {
        let chosen: IdSet = indices.iter().map(|&index| self.pages[index]).collect();
        let mut used = (chosen.len() < self.page_set.len())
            .then(|| UsedResources::new(&self.document, &self.names));
        let mut next = PAGES_ID.0 + 1;
        let mut plan = Plan {
            id_map: IdMap::with_capacity_and_hasher(indices.len() * 4, IdState::default()),
            kids: Vec::with_capacity(indices.len()),
            repeats: Vec::new(),
            order: Vec::new(),
            tag_roots: [(0, 0); 2],
            parents: BTreeMap::new(),
        };
        // Document parts without a chosen page stay behind.
        let filter = self.parts.as_ref().map(|parts| {
            let chosen: Vec<ObjectId> = indices.iter().map(|&index| self.pages[index]).collect();
            parts.filter(&self.document, &chosen)
        });
        let follow = |tags| Follow {
            tags,
            parts: filter.as_ref(),
        };
        let mut queue = VecDeque::new();
        for &index in indices {
            let page = self.pages[index];
            let new_id = (next, 0);
            next += 1;
            plan.kids.push(new_id);
            if let Entry::Vacant(slot) = plan.id_map.entry(page) {
                slot.insert(new_id);
                plan.order.push(page);
                queue.push_back(page);
            } else {
                plan.repeats.push((page, new_id));
            }
        }
        let mut references = Vec::new();
        let index = tags.map(|(index, _)| index);
        if let Some((_, selection)) = tags {
            let source = &selection.structure;
            for (slot, old) in [Some(source.root), source.outline.root]
                .into_iter()
                .enumerate()
            {
                plan.tag_roots[slot] = (next, 0);
                next += 1;
                if let Some(old) = old {
                    plan.id_map.insert(old, plan.tag_roots[slot]);
                }
            }
            let kept = &source.kept;
            plan.id_map.reserve(kept.len());
            for &id in kept.iter().chain(&selection.bookmarks) {
                if !self.page_set.contains(&id)
                    && !self.excluded.contains(&id)
                    && let Entry::Vacant(slot) = plan.id_map.entry(id)
                {
                    slot.insert((next, 0));
                    next += 1;
                    plan.order.push(id);
                    queue.push_back(id);
                }
            }
            references.extend(&source.namespaces);
            let values = selection
                .catalog_destinations
                .iter()
                .map(|(_, value)| value);
            for value in source.extra_values().chain(values) {
                collect_references(value, false, &mut references);
            }
            self.enqueue(
                &references,
                &follow(index),
                &mut plan,
                &mut next,
                &mut queue,
            );
        }
        // Each id is queued once, on its first insertion into `id_map`.
        loop {
            references.clear();
            if let Some(old) = queue.pop_front() {
                let changed = tags.and_then(|(_, selection)| selection.overrides.get(&old));
                let original = self.document.objects.get(&old);
                let Some(object) = changed.or(original) else {
                    continue;
                };
                if let Some(index) = index {
                    index.add_parents(&self.document, object, &mut plan.parents);
                }
                let is_page = self.page_set.contains(&old);
                match (&mut used, original) {
                    (Some(used), Some(object)) if changed.is_none() => {
                        used.collect(old, object, is_page, &plan.id_map, &mut references);
                    }
                    (used, _) => {
                        collect_references(object, is_page, &mut references);
                        if let Some(used) = used {
                            // A tag or a bookmark.
                            used.collected(&plan.id_map, &mut references);
                        }
                    }
                }
            } else {
                let Some(used) = &mut used else {
                    break;
                };
                // What is planned so far is complete but for the resources
                // that its content names.
                used.release(&plan.id_map, &mut references);
                if references.is_empty() {
                    break;
                }
            }
            self.enqueue(
                &references,
                &follow(index),
                &mut plan,
                &mut next,
                &mut queue,
            );
        }
        (plan, used)
    }

    /// Plans to copy the targets in `references` that aren't planned yet.
    /// Tags and bookmarks that aren't planned by now belong to other pages.
    fn enqueue(
        &self,
        references: &[ObjectId],
        follow: &Follow<'_, 'a>,
        plan: &mut Plan<'a>,
        next: &mut u32,
        queue: &mut VecDeque<ObjectId>,
    ) {
        for &target in references {
            if plan.id_map.contains_key(&target)
                || self.page_set.contains(&target)
                || self.excluded.contains(&target)
                || !self.document.objects.contains_key(&target)
                || follow.tags.is_some_and(|index| index.has(target))
                || follow.parts.is_some_and(|parts| parts.drops(target))
            {
                continue;
            }
            plan.id_map.insert(target, (*next, 0));
            *next += 1;
            plan.order.push(target);
            queue.push_back(target);
        }
    }

    fn build(
        &self,
        mut plan: Plan<'a>,
        used: Option<&UsedResources<'_, 'a>>,
        tags: Option<TagSelection<'a>>,
        indices: &[usize],
    ) -> Document<'a> {
        // The header alone can understate the version: the catalog may
        // raise it, and the output has a new catalog.
        let mut output = Document::with_version(self.document.effective_version());
        let mut tags = tags.map(|selection| self.begin_tags(&mut plan, selection));
        for &old in &plan.order {
            let changed = tags
                .as_mut()
                .and_then(|tags| tags.selection.overrides.remove(&old));
            let Some(mut copy) = changed.or_else(|| self.document.objects.get(&old).cloned())
            else {
                continue;
            };
            if let Some(used) = used {
                used.trim(old, &mut copy, &plan.id_map);
            }
            remap_references(&mut copy, &plan.id_map);
            if let Some(tags) = &mut tags {
                StructureOutput::edit(&mut tags.edits, old, &mut copy);
            }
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
                if tags.is_some() {
                    page.remove(b"StructParents");
                }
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
        output.max_id = output.objects.keys().next_back().map_or(0, |id| id.0);
        if let Some(tags) = tags {
            output.max_id = output.max_id.max(plan.tag_roots[1].0);
            tags.write(&plan, &mut output, &mut catalog);
        }
        let new_page = |page: ObjectId| {
            let copied = self.page_set.contains(&page);
            copied.then(|| plan.id_map.get(&page).copied()).flatten()
        };
        if let Some(opening) = opening_destination(&self.document, new_page) {
            catalog.set("OpenAction", opening);
        }
        output
            .objects
            .insert(CATALOG_ID, Object::Dictionary(catalog));
        output.trailer.set("Root", Object::Reference(CATALOG_ID));
        // What the source declares about itself holds for its pages. A
        // declaration the version cannot hold is left out.
        for extension in carried_extensions(&self.document) {
            let _ = add_extension(&mut output, &extension);
        }
        for requirement in read_requirements(&self.document) {
            let _ = add_requirement(&mut output, &requirement);
        }
        if self.parts.is_some() {
            part_pages::rebuild(&mut output, &plan.kids);
        }
        let about = self.about.of_pages(indices.iter().copied());
        about.write(&mut output, None);
        output
    }

    fn begin_tags(&self, plan: &mut Plan<'a>, mut selection: TagSelection<'a>) -> Tags<'a> {
        let source = &mut selection.structure;
        source.parents = std::mem::take(&mut plan.parents);
        let [root, outline] = plan.tag_roots;
        let mut structure = StructureOutput::new(1, [root, root, outline], &[source.language()]);
        if !plan.repeats.is_empty() {
            structure.set_partial();
        }
        let new_id = |id: ObjectId| plan.id_map.get(&id).copied();
        let edits = structure.begin_source(&self.document, source, new_id);
        Tags {
            structure,
            edits,
            selection,
        }
    }
}

/// The tags of an output while its objects are copied.
struct Tags<'a> {
    structure: StructureOutput<'a>,
    edits: SourceEdits,
    selection: TagSelection<'a>,
}

impl<'a> Tags<'a> {
    fn write(mut self, plan: &Plan<'a>, output: &mut Document<'a>, catalog: &mut Dictionary<'a>) {
        let remap = |value: &mut Object<'_>| remap_references(value, &plan.id_map);
        self.structure
            .finish_source(self.selection.structure, &self.edits, remap);
        self.structure.write(output, catalog);
        let mut destinations = self.selection.catalog_destinations;
        if !destinations.is_empty() {
            for (_, value) in &mut destinations {
                remap(value);
            }
            catalog.set("Dests", Dictionary::from_iter(destinations));
        }
    }
}

/// Which source objects go into one output, and their new ids.
struct Plan<'a> {
    id_map: IdMap<ObjectId>,
    /// Output page ids in order.
    kids: Vec<ObjectId>,
    /// Extra output ids for pages selected more than once.
    repeats: Vec<(ObjectId, ObjectId)>,
    /// Source ids in the order they were reached.
    order: Vec<ObjectId>,
    /// Output ids for the structure tree root and the bookmarks.
    tag_roots: [ObjectId; 2],
    /// Parent-tree entries that the copied objects use.
    parents: BTreeMap<i64, Object<'a>>,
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
pub(crate) fn remap_references(object: &mut Object<'_>, id_map: &IdMap<ObjectId>) {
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
