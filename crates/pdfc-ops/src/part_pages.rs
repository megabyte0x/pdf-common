//! Keeping document parts right when the pages of a document change:
//! when pages are selected, reordered, removed or repeated, when a
//! selection is copied into a new document, and when documents are merged.
//!
//! A part tree names its pages twice: each leaf names its first and last
//! page, and each page names its leaf (`/DPart`). Three steps keep the two
//! in step across a page operation:
//!
//! 1. [`mark_pages`] reads the tree of the source and writes the leaf of
//!    every page onto the page, so that the mark travels with the page.
//! 2. While pages are copied, a [`PartFilter`] keeps out the parts none of
//!    whose pages are copied.
//! 3. [`rebuild`] writes the tree again from the marks the pages of the
//!    result carry: every leaf gets the run of pages that still name it,
//!    parts left without pages go, and the trees of several merged
//!    documents become one.
//!
//! A tree that cannot be kept is removed whole, never left half right: a
//! leaf whose pages no longer stand together (a page moved away from the
//! rest of its part, or repeated elsewhere), parts whose order no longer
//! fits a tree, or merged documents whose trees name their levels
//! differently.

use std::collections::{HashMap, HashSet};

use pdfc_core::{Dictionary, Document, Object, ObjectId};

use crate::doc::catalog_id;
use crate::parts::{PART_DEPTH_MAX, PARTS_MAX, child_ids};

/// A leaf with its first and last page, as positions in the page list.
type Leaf = (ObjectId, usize, usize);

/// The parts of a source document, by object.
#[derive(Debug, Default)]
pub(crate) struct PartNodes {
    /// Every part of the tree.
    nodes: HashSet<ObjectId>,
    /// The part above each part; the root part has none.
    parent: HashMap<ObjectId, ObjectId>,
}

/// What [`mark_pages`] found.
#[derive(Debug)]
pub(crate) enum Marked {
    /// The document has no part tree.
    Absent,
    /// The tree was malformed and has been removed.
    Removed,
    /// Every page now names its leaf.
    Kept(PartNodes),
}

impl Marked {
    /// The parts, when the document has a sound tree.
    pub(crate) fn into_nodes(self) -> Option<PartNodes> {
        match self {
            Self::Kept(nodes) => Some(nodes),
            Self::Absent | Self::Removed => None,
        }
    }

    /// `true` when a malformed tree was removed.
    pub(crate) const fn was_removed(&self) -> bool {
        matches!(self, Self::Removed)
    }
}

/// Keeps parts without copied pages out of a copy.
#[derive(Debug)]
pub(crate) struct PartFilter<'p> {
    nodes: &'p HashSet<ObjectId>,
    alive: HashSet<ObjectId>,
}

impl PartFilter<'_> {
    /// `true` for a part none of whose pages is copied.
    pub(crate) fn drops(&self, id: ObjectId) -> bool {
        self.nodes.contains(&id) && !self.alive.contains(&id)
    }
}

impl PartNodes {
    /// The filter for a copy of `selected` pages of `document`, whose
    /// pages [`mark_pages`] has marked.
    pub(crate) fn filter(&self, document: &Document<'_>, selected: &[ObjectId]) -> PartFilter<'_> {
        let mut alive = HashSet::new();
        for &page in selected {
            let mut next = mark_of(document, page);
            // At most `PART_DEPTH_MAX` steps: the tree was read to that depth.
            while let Some(part) = next {
                if !self.nodes.contains(&part) || !alive.insert(part) {
                    break;
                }
                next = self.parent.get(&part).copied();
            }
        }
        PartFilter {
            nodes: &self.nodes,
            alive,
        }
    }
}

/// The leaf a page names, when it names one by reference.
fn mark_of(document: &Document<'_>, page: ObjectId) -> Option<ObjectId> {
    document
        .get_dictionary(page)
        .ok()?
        .get_optional(b"DPart")?
        .as_reference()
        .ok()
}

/// Removes the catalog entry of the tree and the mark of every page.
fn strip(document: &mut Document<'_>, pages: &[ObjectId]) {
    for &page in pages {
        if let Ok(page) = document.get_dictionary_mut(page) {
            page.remove(b"DPart");
        }
    }
    if let Ok(catalog) = catalog_id(document)
        && let Ok(catalog) = document.get_dictionary_mut(catalog)
    {
        catalog.remove(b"DPartRoot");
    }
}

/// The leaves of the tree in order, each with its first and last page as
/// positions in `pages`, and the parts by object. `None` for a tree that
/// is malformed.
fn read_tree(
    document: &Document<'_>,
    root: ObjectId,
    pages: &[ObjectId],
) -> Option<(Vec<Leaf>, PartNodes)> {
    let root_node = document
        .get_dictionary(root)
        .ok()?
        .get_optional(b"DPartRootNode")?
        .as_reference()
        .ok()?;
    let position: HashMap<ObjectId, usize> = pages
        .iter()
        .enumerate()
        .map(|(index, &id)| (id, index))
        .collect();
    let mut found = PartNodes::default();
    let mut leaves = Vec::new();
    let mut next_free = 0_usize;
    // Depth-first with children pushed in reverse, so that leaves are met
    // in page order. Each part is visited once.
    let mut stack = vec![(root_node, 1_usize)];
    while let Some((id, depth)) = stack.pop() {
        if depth > PART_DEPTH_MAX || !found.nodes.insert(id) || found.nodes.len() > PARTS_MAX {
            return None;
        }
        let part = document.get_dictionary(id).ok()?;
        let children = child_ids(document, part);
        if !children.is_empty() {
            for &child in children.iter().rev() {
                // A part under two parents is not a tree.
                if found.parent.insert(child, id).is_some() {
                    return None;
                }
                stack.push((child, depth + 1));
            }
            continue;
        }
        let page_of = |key: &[u8]| -> Option<Option<usize>> {
            match part.get_optional(key).map(Object::as_reference) {
                Some(Ok(page)) => position.get(&page).copied().map(Some),
                _ => Some(None),
            }
        };
        let first = page_of(b"Start")??;
        let last = page_of(b"End")?.unwrap_or(first);
        if last < first || first < next_free {
            return None;
        }
        next_free = last + 1;
        leaves.push((id, first, last));
    }
    Some((leaves, found))
}

/// `true` when the catalog of `document` names a part tree, sound or not:
/// [`mark_pages`] then marks its pages, and [`rebuild`] reads the marks.
pub(crate) fn declares_parts(document: &Document<'_>) -> bool {
    document.catalog().is_ok_and(|catalog| {
        catalog
            .get_optional(b"DPartRoot")
            .is_some_and(|root| !root.is_null())
    })
}

/// Reads the part tree of `document`, whose pages in order are `pages`,
/// and makes every page name the leaf it belongs to. A page outside every
/// leaf loses a mark it should not have. A malformed tree is removed.
pub(crate) fn mark_pages(document: &mut Document<'_>, pages: &[ObjectId]) -> Marked {
    let Ok(catalog) = catalog_id(document) else {
        return Marked::Absent;
    };
    let root = match document
        .get_dictionary(catalog)
        .ok()
        .and_then(|catalog| catalog.get_optional(b"DPartRoot"))
    {
        None | Some(Object::Null) => return Marked::Absent,
        Some(Object::Reference(id)) => Some(*id),
        // The tree is rebuilt around the object of its root dictionary.
        Some(Object::Dictionary(root)) => {
            let root = root.clone();
            let id = document.add_object(root);
            if let Ok(catalog) = document.get_dictionary_mut(catalog) {
                catalog.set("DPartRoot", id);
            }
            Some(id)
        }
        Some(_) => None,
    };
    let Some((leaves, nodes)) = root.and_then(|root| read_tree(document, root, pages)) else {
        strip(document, pages);
        return Marked::Removed;
    };
    let mut marks: Vec<Option<ObjectId>> = vec![None; pages.len()];
    for &(leaf, first, last) in &leaves {
        marks[first..=last].fill(Some(leaf));
    }
    for (&page, mark) in pages.iter().zip(marks) {
        let Ok(page) = document.get_dictionary_mut(page) else {
            continue;
        };
        match mark {
            Some(leaf) => page.set("DPart", leaf),
            None => {
                page.remove(b"DPart");
            }
        }
    }
    Marked::Kept(nodes)
}

/// What [`rebuild`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rebuilt {
    /// No page names a part; the document has no part tree.
    Absent,
    /// The tree was written again for the pages as they stand.
    Kept,
    /// The parts could not be kept as a tree and were removed.
    Removed,
}

/// The dictionary of a part or of the root of a tree.
fn dictionary<'s, 'a>(document: &'s Document<'a>, id: ObjectId) -> Option<&'s Dictionary<'a>> {
    document.get_dictionary(id).ok()
}

/// The way from the root dictionary of the tree down to `leaf`: the root
/// dictionary first, then the root part, and `leaf` last.
fn path_to(document: &Document<'_>, leaf: ObjectId) -> Option<Vec<ObjectId>> {
    let mut path = vec![leaf];
    let mut current = leaf;
    // One step up per level, and one more to the root dictionary.
    for _ in 0..=PART_DEPTH_MAX {
        let above = dictionary(document, current)?
            .get_optional(b"Parent")?
            .as_reference()
            .ok()?;
        path.push(above);
        if dictionary(document, above)?.has(b"DPartRootNode") {
            path.reverse();
            return Some(path);
        }
        current = above;
    }
    None
}

/// The trees found among the pages of a result.
#[derive(Debug, Default)]
struct Found {
    /// Root dictionary and root part of each tree, in page order.
    roots: Vec<(ObjectId, ObjectId)>,
    /// The parts kept under each part, in page order.
    children: HashMap<ObjectId, Vec<ObjectId>>,
    /// Each leaf with the pages that name it.
    leaves: Vec<Leaf>,
}

/// Reads the trees back from the marks of `pages`. `None` when the marks
/// no longer describe trees.
fn find_trees(document: &Document<'_>, marks: &[Option<ObjectId>]) -> Option<Found> {
    let mut found = Found::default();
    let mut opened: HashSet<ObjectId> = HashSet::new();
    let mut leaf_set: HashSet<ObjectId> = HashSet::new();
    // The way to the leaf of the page before.
    let mut current: Vec<ObjectId> = Vec::new();
    let mut index = 0;
    while index < marks.len() {
        let Some(leaf) = marks[index] else {
            index += 1;
            continue;
        };
        let first = index;
        while index < marks.len() && marks[index] == Some(leaf) {
            index += 1;
        }
        // A leaf met again after other pages has been split in two.
        if !leaf_set.insert(leaf) || found.children.contains_key(&leaf) {
            return None;
        }
        found.leaves.push((leaf, first, index - 1));
        let path = path_to(document, leaf)?;
        let shared = current
            .iter()
            .zip(&path)
            .take_while(|(a, b)| a == b)
            .count();
        for (depth, &part) in path.iter().enumerate().skip(shared) {
            // A part met again after it was left: its sub-parts no
            // longer stand together.
            if !opened.insert(part) {
                return None;
            }
            match depth {
                0 => {}
                1 => found.roots.push((path[0], part)),
                _ => {
                    let above = path[depth - 1];
                    if leaf_set.contains(&above) {
                        return None;
                    }
                    found.children.entry(above).or_default().push(part);
                }
            }
        }
        current = path;
    }
    Some(found)
}

/// The level names and the record level a root dictionary declares.
fn levels_of(document: &Document<'_>, root: ObjectId) -> (Vec<Vec<u8>>, Option<i64>) {
    let Some(root) = dictionary(document, root) else {
        return (Vec::new(), None);
    };
    let names = root
        .get_optional(b"NodeNameList")
        .map(|value| document.dereference(value))
        .and_then(|value| value.as_array().ok())
        .map(|names| {
            let names = names.iter().filter_map(|name| name.as_name().ok());
            names.map(<[u8]>::to_vec).collect()
        })
        .unwrap_or_default();
    let record = root
        .get_optional(b"RecordLevel")
        .and_then(|level| level.as_i64().ok());
    (names, record)
}

/// The metadata of a part, read through a reference.
fn metadata_of<'s, 'a>(document: &'s Document<'a>, part: ObjectId) -> Option<&'s Object<'a>> {
    let value = dictionary(document, part)?.get_optional(b"DPM")?;
    Some(document.dereference(value))
}

/// Makes one tree of several: the root part of the first becomes the root
/// of all, and the parts under the other roots move under it. `false`
/// when the trees do not fit together.
fn join_trees(document: &mut Document<'_>, found: &mut Found) -> bool {
    let Some(&(first_dict, first_root)) = found.roots.first() else {
        return false;
    };
    let levels = levels_of(document, first_dict);
    let mut same_metadata = true;
    for &(dict, root) in &found.roots {
        // A root that is a leaf has no parts to hand over.
        if !found.children.contains_key(&root) || levels_of(document, dict) != levels {
            return false;
        }
        same_metadata &= metadata_of(document, root) == metadata_of(document, first_root);
    }
    let others: Vec<(ObjectId, ObjectId)> = found.roots.drain(1..).collect();
    let mut moved = Vec::new();
    for &(_, root) in &others {
        moved.extend(found.children.remove(&root).unwrap_or_default());
    }
    for &part in &moved {
        if let Ok(part) = document.get_dictionary_mut(part) {
            part.set("Parent", first_root);
        }
    }
    found.children.entry(first_root).or_default().extend(moved);
    // The metadata of one document does not describe the others.
    if !same_metadata && let Ok(root) = document.get_dictionary_mut(first_root) {
        root.remove(b"DPM");
    }
    for (dict, root) in others {
        document.objects.remove(&root);
        if dict != first_dict {
            document.objects.remove(&dict);
        }
    }
    true
}

/// Writes the part tree of `document` again after its pages changed.
/// `pages` are the pages as they now stand, each still naming the leaf it
/// belonged to (see [`mark_pages`]).
///
/// A page without a mark that stands between two pages of one leaf joins
/// that leaf, as a blank page inserted into a part does.
pub(crate) fn rebuild(document: &mut Document<'_>, pages: &[ObjectId]) -> Rebuilt {
    let mut marks: Vec<Option<ObjectId>> = pages
        .iter()
        .map(|&page| mark_of(document, page).filter(|&leaf| dictionary(document, leaf).is_some()))
        .collect();
    if marks.iter().all(Option::is_none) {
        strip(document, pages);
        return Rebuilt::Absent;
    }
    // Pages without a mark between two pages of the same leaf.
    let mut before: Option<(usize, ObjectId)> = None;
    let mut joined = Vec::new();
    for index in 0..marks.len() {
        let Some(leaf) = marks[index] else {
            continue;
        };
        if let Some((last, same)) = before
            && same == leaf
        {
            for gap in last + 1..index {
                marks[gap] = Some(leaf);
                joined.push((pages[gap], leaf));
            }
        }
        before = Some((index, leaf));
    }
    let found = find_trees(document, &marks).and_then(|mut found| {
        let joined = found.roots.len() == 1 || join_trees(document, &mut found);
        joined.then_some(found)
    });
    let Some(found) = found else {
        strip(document, pages);
        return Rebuilt::Removed;
    };
    let Some(&(root_dict, root)) = found.roots.first() else {
        strip(document, pages);
        return Rebuilt::Removed;
    };
    for (page, leaf) in joined {
        if let Ok(page) = document.get_dictionary_mut(page) {
            page.set("DPart", leaf);
        }
    }
    for (part, children) in found.children {
        if let Ok(part) = document.get_dictionary_mut(part) {
            let children = children.into_iter().map(Object::Reference).collect();
            part.set("DParts", Object::Array(vec![Object::Array(children)]));
            part.remove(b"Start");
            part.remove(b"End");
        }
    }
    for (leaf, first, last) in found.leaves {
        if let Ok(leaf) = document.get_dictionary_mut(leaf) {
            leaf.remove(b"DParts");
            leaf.set("Start", pages[first]);
            if last > first {
                leaf.set("End", pages[last]);
            } else {
                leaf.remove(b"End");
            }
        }
    }
    if let Ok(root_part) = document.get_dictionary_mut(root) {
        root_part.set("Parent", root_dict);
    }
    if let Ok(dict) = document.get_dictionary_mut(root_dict) {
        dict.set("DPartRootNode", root);
    }
    if let Ok(catalog) = catalog_id(document)
        && let Ok(catalog) = document.get_dictionary_mut(catalog)
    {
        catalog.set("DPartRoot", root_dict);
    }
    Rebuilt::Kept
}
