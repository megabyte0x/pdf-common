//! Bookmarks: the document outline (ISO 32000-2 §12.3.3).
//!
//! [`read_bookmarks`] turns the outline tree into [`Bookmark`] values whose
//! targets are 0-based page indices, resolving explicit destinations,
//! `GoTo` actions and named destinations (the catalog's `/Dests`
//! dictionary and the `/Names /Dests` name tree). [`write_bookmarks`]
//! replaces the outline with new items that point at pages with
//! `[page /XYZ null null null]` destinations.

use std::collections::{HashMap, HashSet};

use pdfc_core::{Dictionary, Document, Object, ObjectId};

use crate::doc::catalog_id;
use crate::error::{OpsError, OpsResult, invalid};
use crate::nametree::lookup_name;
use crate::text::{TextStringForm, decode_text, form_for, text_object_as};

/// Maximum outline depth read or written.
pub const MAX_OUTLINE_DEPTH: usize = 128;
/// Maximum number of outline items read or written.
pub const MAX_OUTLINE_ITEMS: usize = 1 << 18;

/// One outline item.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bookmark {
    /// The text shown.
    pub title: String,
    /// Target page (0-based), when the item points to a page of this document.
    pub page: Option<usize>,
    /// Whether the item's children are shown expanded.
    pub open: bool,
    /// Text colour (RGB, 0 to 1), if set.
    pub color: Option<[f64; 3]>,
    /// Bold text.
    pub bold: bool,
    /// Italic text.
    pub italic: bool,
    /// Sub-items.
    pub children: Vec<Bookmark>,
}

impl Bookmark {
    /// A closed bookmark pointing at `page` (0-based).
    #[must_use]
    pub fn new(title: impl Into<String>, page: usize) -> Self {
        Self {
            title: title.into(),
            page: Some(page),
            ..Self::default()
        }
    }

    /// The number of items in this subtree, itself included.
    #[must_use]
    pub fn total_items(&self) -> usize {
        let mut count = 0_usize;
        let mut stack = vec![self];
        while let Some(item) = stack.pop() {
            count += 1;
            stack.extend(item.children.iter());
        }
        count
    }
}

/// Reads the outline. A document without one yields an empty list.
///
/// # Errors
/// [`OpsError::Limit`] when the outline is deeper than
/// [`MAX_OUTLINE_DEPTH`] or longer than [`MAX_OUTLINE_ITEMS`]. Cycles are
/// cut silently.
pub fn read_bookmarks(document: &Document<'_>) -> OpsResult<Vec<Bookmark>> {
    let Ok(catalog) = document.catalog() else {
        return Ok(Vec::new());
    };
    let Ok(outlines) = catalog.get(b"Outlines").map(|o| document.dereference(o)) else {
        return Ok(Vec::new());
    };
    let Ok(root) = outlines.as_dict() else {
        return Ok(Vec::new());
    };
    let reader = Reader {
        document,
        page_index: document
            .page_ids()
            .into_iter()
            .enumerate()
            .map(|(index, id)| (id, index))
            .collect(),
    };
    let mut visited = HashSet::new();
    let mut budget = MAX_OUTLINE_ITEMS;
    reader.children(root, 0, &mut visited, &mut budget)
}

struct Reader<'d, 'a> {
    document: &'d Document<'a>,
    page_index: HashMap<ObjectId, usize>,
}

impl Reader<'_, '_> {
    /// Reads the children of `parent` (its `/First` chain). Recursion depth
    /// is bounded by [`MAX_OUTLINE_DEPTH`].
    fn children(
        &self,
        parent: &Dictionary<'_>,
        depth: usize,
        visited: &mut HashSet<ObjectId>,
        budget: &mut usize,
    ) -> OpsResult<Vec<Bookmark>> {
        if depth >= MAX_OUTLINE_DEPTH {
            return Err(OpsError::Limit("outline depth"));
        }
        let mut items = Vec::new();
        let mut next = parent
            .get(b"First")
            .ok()
            .and_then(|o| o.as_reference().ok());
        // Every pass consumes a fresh id (or stops), so the chain is
        // bounded by the object count.
        while let Some(id) = next {
            if !visited.insert(id) {
                break;
            }
            let Ok(dict) = self.document.get_dictionary(id) else {
                break;
            };
            *budget = budget
                .checked_sub(1)
                .ok_or(OpsError::Limit("outline items"))?;
            let mut item = self.item(dict);
            item.children = self.children(dict, depth + 1, visited, budget)?;
            items.push(item);
            next = dict.get(b"Next").ok().and_then(|o| o.as_reference().ok());
        }
        Ok(items)
    }

    fn item(&self, dict: &Dictionary<'_>) -> Bookmark {
        let title = dict
            .get(b"Title")
            .map(|o| self.document.dereference(o))
            .and_then(Object::as_str)
            .map(decode_text)
            .unwrap_or_default();
        let count = dict.get(b"Count").and_then(Object::as_i64).unwrap_or(0);
        let color = dict
            .get(b"C")
            .and_then(Object::as_array)
            .ok()
            .and_then(|c| parse_color(c));
        let flags = dict.get(b"F").and_then(Object::as_i64).unwrap_or(0);
        Bookmark {
            title,
            page: self.target(dict),
            open: count > 0,
            color,
            italic: flags & 1 != 0,
            bold: flags & 2 != 0,
            children: Vec::new(),
        }
    }

    /// The target page of an item's `/Dest` or `GoTo` action.
    fn target(&self, dict: &Dictionary<'_>) -> Option<usize> {
        let destination = if let Ok(dest) = dict.get(b"Dest") {
            dest.clone()
        } else {
            let action = self
                .document
                .dereference(dict.get(b"A").ok()?)
                .as_dict()
                .ok()?;
            if action.get(b"S").and_then(Object::as_name).ok() != Some(b"GoTo".as_slice()) {
                return None;
            }
            action.get(b"D").ok()?.clone()
        };
        self.resolve_destination(&destination, 0)
    }

    fn resolve_destination(&self, destination: &Object<'_>, hops: usize) -> Option<usize> {
        if hops > 4 {
            return None;
        }
        match self.document.dereference(destination) {
            Object::Array(items) => match items.first()? {
                Object::Reference(page) => self.page_index.get(page).copied(),
                Object::Integer(index) => usize::try_from(*index)
                    .ok()
                    .filter(|&i| i < self.page_index.len()),
                _ => None,
            },
            Object::Dictionary(dict) => self.resolve_destination(dict.get(b"D").ok()?, hops + 1),
            Object::Name(name) | Object::String(name, _) => {
                let target = self.named_destination(name)?;
                self.resolve_destination(&target, hops + 1)
            }
            _ => None,
        }
    }

    fn named_destination(&self, name: &[u8]) -> Option<Object<'static>> {
        let catalog = self.document.catalog().ok()?;
        if let Ok(dests) = catalog.get(b"Dests").map(|o| self.document.dereference(o))
            && let Ok(dict) = dests.as_dict()
            && let Ok(value) = dict.get(name)
        {
            return Some(value.clone().into_owned());
        }
        let names = self
            .document
            .dereference(catalog.get(b"Names").ok()?)
            .as_dict()
            .ok()?;
        let tree = names.get(b"Dests").ok()?;
        lookup_name(self.document, tree, name).map(Object::into_owned)
    }
}

fn parse_color(items: &[Object<'_>]) -> Option<[f64; 3]> {
    if items.len() != 3 {
        return None;
    }
    let mut out = [0.0; 3];
    for (slot, item) in out.iter_mut().zip(items) {
        *slot = item.as_f64().ok()?.clamp(0.0, 1.0);
    }
    Some(out)
}

/// Validate before allocating any document IDs. Charge siblings together
/// so an oversized level fails before walking its descendants.
fn validate_outline(items: &[Bookmark], depth: usize, remaining: &mut usize) -> OpsResult<()> {
    if depth >= MAX_OUTLINE_DEPTH {
        return Err(OpsError::Limit("outline depth"));
    }
    *remaining = remaining
        .checked_sub(items.len())
        .ok_or(OpsError::Limit("outline items"))?;
    for item in items {
        if !item.children.is_empty() {
            validate_outline(&item.children, depth + 1, remaining)?;
        }
    }
    Ok(())
}

/// Replaces the outline with `bookmarks` (an empty list removes it). Page
/// targets out of range are written without a destination.
///
/// # Errors
/// [`OpsError::Limit`] when the tree is too deep or too large;
/// [`OpsError::Invalid`] without a catalog.
pub fn write_bookmarks(document: &mut Document<'_>, bookmarks: &[Bookmark]) -> OpsResult<()> {
    let mut remaining = MAX_OUTLINE_ITEMS;
    validate_outline(bookmarks, 0, &mut remaining)?;
    let catalog = catalog_id(document)?;
    if bookmarks.is_empty() {
        remove_bookmarks(document)?;
        return Ok(());
    }
    let pages = document.page_ids();
    let root = document.new_object_id();
    let (first, last, visible) = write_level(document, &pages, bookmarks, root, 0)?;
    let mut outlines = Dictionary::with_capacity(4);
    outlines.set("Type", Object::name("Outlines"));
    outlines.set("First", Object::Reference(first));
    outlines.set("Last", Object::Reference(last));
    outlines.set("Count", visible);
    document.objects.insert(root, Object::Dictionary(outlines));
    let catalog = document
        .get_dictionary_mut(catalog)
        .map_err(|_| invalid("the catalog is not a dictionary"))?;
    catalog.set("Outlines", Object::Reference(root));
    Ok(())
}

/// Writes one sibling list under `parent`; returns the first and last ids
/// and the number of items visible when `parent` is open.
fn write_level(
    document: &mut Document<'_>,
    pages: &[ObjectId],
    items: &[Bookmark],
    parent: ObjectId,
    depth: usize,
) -> OpsResult<(ObjectId, ObjectId, usize)> {
    if depth >= MAX_OUTLINE_DEPTH {
        return Err(OpsError::Limit("outline depth"));
    }
    assert_ne!(items.len(), 0);
    let ids: Vec<ObjectId> = items.iter().map(|_| document.new_object_id()).collect();
    let form = form_for(document);
    let mut visible = 0_usize;
    for (position, item) in items.iter().enumerate() {
        let mut dict = item_dictionary(item, pages, parent, form);
        if position > 0 {
            dict.set("Prev", Object::Reference(ids[position - 1]));
        }
        if let Some(next) = ids.get(position + 1) {
            dict.set("Next", Object::Reference(*next));
        }
        visible += 1;
        if !item.children.is_empty() {
            let (first, last, below) =
                write_level(document, pages, &item.children, ids[position], depth + 1)?;
            dict.set("First", Object::Reference(first));
            dict.set("Last", Object::Reference(last));
            let below = i64::try_from(below).unwrap_or(i64::MAX);
            dict.set("Count", if item.open { below } else { -below });
            if item.open {
                visible += below as usize;
            }
        }
        document
            .objects
            .insert(ids[position], Object::Dictionary(dict));
    }
    Ok((ids[0], ids[ids.len() - 1], visible))
}

fn item_dictionary(
    item: &Bookmark,
    pages: &[ObjectId],
    parent: ObjectId,
    form: TextStringForm,
) -> Dictionary<'static> {
    let mut dict = Dictionary::with_capacity(8);
    dict.set("Title", text_object_as(&item.title, form));
    dict.set("Parent", Object::Reference(parent));
    if let Some(page) = item.page.and_then(|index| pages.get(index)) {
        dict.set(
            "Dest",
            Object::Array(vec![
                Object::Reference(*page),
                Object::name("XYZ"),
                Object::Null,
                Object::Null,
                Object::Null,
            ]),
        );
    }
    if let Some(color) = item.color {
        dict.set(
            "C",
            Object::Array(color.iter().map(|&c| Object::Real(c)).collect()),
        );
    }
    let flags = i64::from(item.italic) | (i64::from(item.bold) << 1);
    if flags != 0 {
        dict.set("F", flags);
    }
    dict
}

/// Removes the outline (its items become unused objects).
///
/// # Errors
/// [`OpsError::Invalid`] without a catalog.
pub fn remove_bookmarks(document: &mut Document<'_>) -> OpsResult<()> {
    let catalog = catalog_id(document)?;
    if let Ok(dict) = document.get_dictionary_mut(catalog) {
        dict.remove(b"Outlines");
        if dict.get(b"PageMode").and_then(Object::as_name).ok() == Some(b"UseOutlines".as_slice()) {
            dict.remove(b"PageMode");
        }
    }
    Ok(())
}

/// Adds `bookmark` as the last child of the item reached by following
/// `parent_path` (indices into successive child lists; empty for the top
/// level).
///
/// # Errors
/// [`OpsError::Invalid`] when the path does not exist; otherwise as for
/// [`write_bookmarks`].
pub fn add_bookmark(
    document: &mut Document<'_>,
    parent_path: &[usize],
    bookmark: Bookmark,
) -> OpsResult<()> {
    let mut bookmarks = read_bookmarks(document)?;
    let mut list = &mut bookmarks;
    for &index in parent_path {
        list = &mut list
            .get_mut(index)
            .ok_or_else(|| invalid("bookmark path does not exist"))?
            .children;
    }
    list.push(bookmark);
    write_bookmarks(document, &bookmarks)
}
