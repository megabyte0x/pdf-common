//! Page selection and order: select, reorder, reverse, delete, duplicate
//! and insert blank pages, in place on a loaded [`Document`].
//!
//! Every operation rebuilds the page tree as one flat `/Pages` node (the
//! catalog's): attributes (`/MediaBox`, `/CropBox`, `/Rotate`,
//! `/Resources`) inherited from intermediate nodes are first copied onto
//! each page, those nodes are dropped, and the kept pages point at the
//! root. The root keeps its own attributes; a page new to the tree gets its
//! own value for each of them instead of inheriting it. A page selected more
//! than once is duplicated: the copy shares content and resources by
//! reference but gets its own annotations. Pages left out are removed and
//! references to them elsewhere (outline destinations, links) become
//! `null`; call [`crate::doc::remove_unused_objects`] afterwards to drop
//! what only they used (the byte-level wrappers do).
//!
//! Document parts follow their pages: every part is written again for the
//! pages it still has, in their new order, and a part left without pages
//! goes. A copy that stands next to its page, and a blank page put between
//! two pages of one part, belong to that part. When the new order takes a
//! part apart (a page moved away from the others of its part), the part
//! tree is removed whole.

use std::collections::HashSet;

use pdfc_core::{Dictionary, Document, IdSet, IdState, Object, ObjectId, Stream};

use crate::about;
use crate::doc::{
    self, materialize_pages, null_references, page_list, remove_unused_objects, root_pages_id,
};
use crate::error::{OpsResult, invalid};
use crate::geom::Rect;
use crate::part_pages;
use crate::range::{MAX_SELECTED_PAGES, parse_page_range};

/// One page of a rebuilt page tree.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PageSource {
    /// The page at this 0-based index of the current order.
    Existing(usize),
    /// A new blank page with this media box.
    Blank(Rect),
    /// A page dictionary already in the document but not in its page tree
    /// (made by [`crate::impose`] or [`crate::xobject::import_page`]).
    Object(ObjectId),
}

/// Rebuilds the page tree so that it holds `pages`, in that order.
///
/// # Errors
/// [`crate::OpsError::Invalid`] for an empty list, an index out of range,
/// an unusable blank-page box or a document without a page tree.
pub fn rebuild_pages(document: &mut Document<'_>, pages: &[PageSource]) -> OpsResult<()> {
    if pages.is_empty() {
        return Err(invalid("the result would have no pages"));
    }
    if pages.len() > MAX_SELECTED_PAGES {
        return Err(crate::OpsError::Limit("pages in the result"));
    }
    let current = page_list(document)?;
    for source in pages {
        match *source {
            PageSource::Existing(index) if index >= current.len() => {
                return Err(invalid(format!(
                    "page index {index} is out of range ({} pages)",
                    current.len()
                )));
            }
            PageSource::Blank(rect) if !rect.is_usable() => {
                return Err(invalid("blank page box must have a positive size"));
            }
            PageSource::Object(id)
                if !document
                    .get_dictionary(id)
                    .is_ok_and(|d| d.has_type(b"Page")) =>
            {
                return Err(invalid("a new page must be a /Page dictionary"));
            }
            _ => {}
        }
    }
    let root = root_pages_id(document)?;
    // Every page names its document part before the pages move, so that
    // the parts can be written again for the new order.
    let parts = part_pages::mark_pages(document, &current).into_nodes();
    // The root keeps its attributes; those of the nodes below it move
    // onto the pages.
    materialize_pages(document, &current, Some(root));
    remove_intermediate_nodes(document, root, &current);
    let kids = place_pages(document, root, &current, pages)?;
    if parts.is_some() {
        part_pages::rebuild(document, &kids);
    }
    let sources = pages.iter().map(|source| match source {
        PageSource::Existing(index) => Some(*index),
        PageSource::Blank(_) | PageSource::Object(_) => None,
    });
    about::move_print_range(document, current.len(), sources);
    let root_dict = document
        .get_dictionary_mut(root)
        .map_err(|_| invalid("the /Pages root is not a dictionary"))?;
    root_dict.set("Count", kids.len());
    root_dict.set(
        "Kids",
        Object::Array(kids.into_iter().map(Object::Reference).collect()),
    );
    root_dict.remove(b"Parent");
    root_dict.set("Type", Object::name("Pages"));
    Ok(())
}

/// Creates or reuses the page object for each entry, sets its parent and
/// removes the pages that are not kept.
fn place_pages(
    document: &mut Document<'_>,
    root: ObjectId,
    current: &[ObjectId],
    pages: &[PageSource],
) -> OpsResult<Vec<ObjectId>> {
    let mut used: IdSet = IdSet::with_capacity_and_hasher(pages.len(), IdState::default());
    let mut kids = Vec::with_capacity(pages.len());
    let mut blank_content = None;
    for source in pages {
        let id = match *source {
            PageSource::Existing(index) => {
                let id = current[index];
                if used.insert(id) {
                    id
                } else {
                    duplicate_page(document, id)?
                }
            }
            PageSource::Blank(rect) => {
                let content = *blank_content.get_or_insert_with(|| {
                    document.add_object(Stream::new(Dictionary::new(), Vec::new()))
                });
                blank_page(document, rect, content)
            }
            PageSource::Object(id) => {
                if used.insert(id) {
                    id
                } else {
                    duplicate_page(document, id)?
                }
            }
        };
        if matches!(source, PageSource::Blank(_) | PageSource::Object(_)) {
            shield_from_root(document, root, id);
        }
        if let Ok(dict) = document.get_dictionary_mut(id) {
            dict.set("Parent", Object::Reference(root));
        }
        kids.push(id);
    }
    let removed: IdSet = current
        .iter()
        .copied()
        .filter(|id| !used.contains(id))
        .collect();
    for id in &removed {
        document.objects.remove(id);
    }
    null_references(document, &removed);
    debug_assert_eq!(kids.len(), pages.len());
    Ok(kids)
}

/// Gives a page that is new to the tree its own value for each attribute
/// the root would otherwise pass on to it.
fn shield_from_root(document: &mut Document<'_>, root: ObjectId, page: ObjectId) {
    let Ok(root_dict) = document.get_dictionary(root) else {
        return;
    };
    let Ok(page_dict) = document.get_dictionary(page) else {
        return;
    };
    let inherits: Vec<&[u8]> = doc::INHERITABLE
        .into_iter()
        .filter(|key| root_dict.has(key) && !page_dict.has(key))
        .collect();
    if inherits.is_empty() {
        return;
    }
    let media_box = page_dict
        .get(b"MediaBox")
        .ok()
        .and_then(|value| Rect::from_object(document, value))
        .unwrap_or(doc::DEFAULT_MEDIA_BOX);
    let Ok(page_dict) = document.get_dictionary_mut(page) else {
        return;
    };
    for key in inherits {
        let value = match key {
            b"Resources" => Object::Dictionary(Dictionary::new()),
            b"Rotate" => Object::Integer(0),
            // A missing crop box is the media box.
            _ => media_box.to_object(),
        };
        page_dict.set(key, value);
    }
}

/// Removes every `/Pages` node below `root` (the pages themselves stay).
fn remove_intermediate_nodes(document: &mut Document<'_>, root: ObjectId, pages: &[ObjectId]) {
    let page_set: IdSet = pages.iter().copied().collect();
    let mut nodes = Vec::new();
    let mut visited = HashSet::new();
    let mut stack = vec![root];
    // Each node is expanded once.
    while let Some(id) = stack.pop() {
        if !visited.insert(id) || page_set.contains(&id) {
            continue;
        }
        if id != root {
            nodes.push(id);
        }
        if let Ok(kids) = document
            .get_dictionary(id)
            .and_then(|dict| dict.get(b"Kids"))
            .map(|kids| document.dereference(kids))
            .and_then(Object::as_array)
        {
            stack.extend(kids.iter().filter_map(|kid| kid.as_reference().ok()));
        }
    }
    for id in nodes {
        document.objects.remove(&id);
    }
}

/// Copies a page dictionary; annotations are copied too (each belongs to
/// one page), everything else is shared by reference.
fn duplicate_page(document: &mut Document<'_>, page: ObjectId) -> OpsResult<ObjectId> {
    let mut copy = document
        .get_dictionary(page)
        .map_err(|_| invalid("page is not a dictionary"))?
        .clone();
    let new_id = document.new_object_id();
    if let Ok(annots) = copy.get(b"Annots") {
        let annots = document
            .dereference(annots)
            .as_array()
            .cloned()
            .unwrap_or_default();
        let mut copied = Vec::with_capacity(annots.len());
        for annot in annots {
            let Some(mut dict) = document.dereference(&annot).as_dict().ok().cloned() else {
                continue;
            };
            if dict.has(b"P") {
                dict.set("P", Object::Reference(new_id));
            }
            // A popup belongs to its parent annotation; drop the link.
            dict.remove(b"Popup");
            copied.push(Object::Reference(document.add_object(dict)));
        }
        copy.set("Annots", Object::Array(copied));
    }
    document.objects.insert(new_id, Object::Dictionary(copy));
    Ok(new_id)
}

fn blank_page(document: &mut Document<'_>, media_box: Rect, content: ObjectId) -> ObjectId {
    let mut page = Dictionary::with_capacity(5);
    page.set("Type", Object::name("Page"));
    page.set("MediaBox", media_box.to_object());
    page.set("Resources", Dictionary::new());
    page.set("Contents", Object::Reference(content));
    document.add_object(page)
}

/// Number of pages.
#[must_use]
pub fn page_count(document: &Document<'_>) -> usize {
    document.page_ids().len()
}

/// Keeps the pages at `indices` (0-based) in that order; an index may
/// repeat, which duplicates the page.
///
/// # Errors
/// As for [`rebuild_pages`].
pub fn select_pages(document: &mut Document<'_>, indices: &[usize]) -> OpsResult<()> {
    let sources: Vec<PageSource> = indices.iter().copied().map(PageSource::Existing).collect();
    rebuild_pages(document, &sources)
}

/// Keeps the pages a range expression selects (see [`crate::range`]).
///
/// # Errors
/// As for [`parse_page_range`] and [`rebuild_pages`].
pub fn select_range(document: &mut Document<'_>, expression: &str) -> OpsResult<()> {
    let indices = parse_page_range(expression, page_count(document))?;
    select_pages(document, &indices)
}

/// Reverses the page order.
///
/// # Errors
/// As for [`rebuild_pages`].
pub fn reverse_pages(document: &mut Document<'_>) -> OpsResult<()> {
    let count = page_count(document);
    let indices: Vec<usize> = (0..count).rev().collect();
    select_pages(document, &indices)
}

/// Deletes the pages at `indices` (0-based; duplicates are ignored).
///
/// # Errors
/// [`crate::OpsError::Invalid`] when every page would be deleted or an
/// index is out of range.
pub fn delete_pages(document: &mut Document<'_>, indices: &[usize]) -> OpsResult<()> {
    let count = page_count(document);
    if let Some(&bad) = indices.iter().find(|&&i| i >= count) {
        return Err(invalid(format!(
            "page index {bad} is out of range ({count} pages)"
        )));
    }
    let doomed: HashSet<usize> = indices.iter().copied().collect();
    let kept: Vec<usize> = (0..count).filter(|i| !doomed.contains(i)).collect();
    select_pages(document, &kept)
}

/// Inserts `copies` duplicates right after each page at `indices`.
///
/// # Errors
/// As for [`rebuild_pages`].
pub fn duplicate_pages(
    document: &mut Document<'_>,
    indices: &[usize],
    copies: usize,
) -> OpsResult<()> {
    let count = page_count(document);
    let chosen: HashSet<usize> = indices.iter().copied().collect();
    if chosen.iter().any(|&i| i >= count) {
        return Err(invalid("page index out of range"));
    }
    let total = count.saturating_add(chosen.len().saturating_mul(copies));
    if total > MAX_SELECTED_PAGES {
        return Err(crate::OpsError::Limit("pages in the result"));
    }
    let mut order = Vec::with_capacity(total);
    for index in 0..count {
        let repeat = if chosen.contains(&index) {
            copies + 1
        } else {
            1
        };
        order.extend(std::iter::repeat_n(index, repeat));
    }
    select_pages(document, &order)
}

/// Inserts `count` blank pages before the page at `position` (0-based;
/// `position == page_count` appends). Without `size`, blank pages take the
/// media box of the page before them (or the first page).
///
/// # Errors
/// As for [`rebuild_pages`].
pub fn insert_blank_pages(
    document: &mut Document<'_>,
    position: usize,
    count: usize,
    size: Option<Rect>,
) -> OpsResult<()> {
    let pages = page_list(document)?;
    if position > pages.len() {
        return Err(invalid("insert position is out of range"));
    }
    if count > MAX_SELECTED_PAGES {
        return Err(crate::OpsError::Limit("blank pages"));
    }
    let neighbour = pages[position.saturating_sub(1).min(pages.len() - 1)];
    let rect = size.unwrap_or_else(|| doc::media_box(document, neighbour));
    let mut order: Vec<PageSource> = (0..pages.len()).map(PageSource::Existing).collect();
    order.splice(
        position..position,
        std::iter::repeat_n(PageSource::Blank(rect), count),
    );
    rebuild_pages(document, &order)
}

/// Applies `edit` to the document in `bytes`, removes unused objects and
/// saves compactly. The building block of the byte-level helpers.
///
/// # Errors
/// Whatever `edit` or loading returns.
pub fn edit_bytes(
    bytes: &[u8],
    edit: impl FnOnce(&mut Document<'_>) -> OpsResult<()>,
) -> OpsResult<Vec<u8>> {
    let mut document = doc::open(bytes)?;
    edit(&mut document)?;
    remove_unused_objects(&mut document);
    Ok(doc::save(&document))
}
