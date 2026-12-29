//! Tags for some of the pages of a document (ISO 32000-2 §14.7, §14.8).
//!
//! `TagIndex` reads the structure tree, bookmarks and named destinations of
//! a document once and files them by the pages they belong to. Every
//! selection of pages then only costs work for what those pages hold, so
//! splitting a long document page by page stays linear.
//!
//! A selection keeps the elements with content on its pages and all their
//! ancestors. Elements without any content, such as blank table cells, stay
//! with the content before them under the same parent, or with the first
//! content after them. When nothing is left, the first element stays without
//! kids. Bookmarks and destinations stay when they lead to a chosen page,
//! and so do the parents of such bookmarks.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use pdfc_core::{Dictionary, Document, Object, ObjectId};

use crate::merge::MergeError;
use crate::nametree::{read_name_tree, read_number_tree};
use crate::structure::{
    Kid, Node, SourceOutline, SourceStructure, TAGGED_OUTLINE_ITEMS_MAX, classify_kid, element_id,
    kids_of, tree_root, walk_elements,
};

/// Stands for the structure tree root where an element index is expected.
const ROOT: usize = usize::MAX;

/// The tags of a document, filed by page.
#[derive(Debug)]
pub(crate) struct TagIndex<'a> {
    /// What every selection starts from.
    base: SourceStructure<'a>,
    /// Elements, each followed by all it contains.
    nodes: Vec<Node>,
    /// Index of the first element after everything inside this one.
    ends: Vec<usize>,
    index_of: HashMap<ObjectId, usize>,
    /// Content on each page: the index of its element and its place there.
    content: HashMap<ObjectId, Vec<(usize, usize)>>,
    /// Elements without content, by the parent and the place of the kid
    /// that they stay with.
    blanks: HashMap<(usize, usize), Vec<usize>>,
    parents: HashMap<i64, Object<'a>>,
    outline: Outline,
    destinations: Vec<Destination<'a>>,
    /// Indices into `destinations` by the page they lead to.
    destinations_on: HashMap<ObjectId, Vec<usize>>,
}

/// One named destination.
#[derive(Debug)]
struct Destination<'a> {
    name: Vec<u8>,
    value: Object<'a>,
    /// Listed in the catalog's `/Dests`, as in PDF 1.1.
    in_catalog: bool,
}

#[derive(Debug, Default)]
struct Outline {
    root: Option<ObjectId>,
    /// Bookmarks, parents before kids and siblings in order.
    items: Vec<OutlineItem>,
    index_of: HashMap<ObjectId, usize>,
    /// Bookmarks by the page or element they lead to.
    leading_to: HashMap<ObjectId, Vec<usize>>,
}

#[derive(Debug)]
struct OutlineItem {
    id: ObjectId,
    parent: Option<usize>,
    open: bool,
}

/// The tags that go with a choice of pages.
#[derive(Debug)]
pub(crate) struct TagSelection<'a> {
    pub(crate) structure: SourceStructure<'a>,
    /// Replacements for elements and bookmarks whose links changed.
    pub(crate) overrides: HashMap<ObjectId, Object<'a>>,
    /// Destinations for the catalog's `/Dests`.
    pub(crate) catalog_destinations: Vec<(Vec<u8>, Object<'a>)>,
    /// Bookmarks that are copied.
    pub(crate) bookmarks: Vec<ObjectId>,
}

impl<'a> TagIndex<'a> {
    /// `true` for a structure element or a bookmark, chosen or not.
    pub(crate) fn has(&self, id: ObjectId) -> bool {
        self.index_of.contains_key(&id) || self.outline.index_of.contains_key(&id)
    }

    /// Reads the tags of a tagged document.
    ///
    /// # Errors
    /// [`MergeError`] when the structure tree is damaged, or when it or the
    /// bookmarks exceed the limits in [`crate::structure`].
    pub(crate) fn new(document: &Document<'a>) -> Result<Self, MergeError> {
        let (root, tree) = tree_root(document)?;
        let mut content: HashMap<ObjectId, Vec<(usize, usize)>> = HashMap::new();
        let mut with_content: Vec<usize> = Vec::new();
        let (nodes, index_of) = walk_elements(document, tree, true, |element, position, page| {
            if with_content.last() != Some(&element) {
                with_content.push(element);
            }
            if let Some(page) = page {
                content.entry(page).or_default().push((element, position));
            }
        })?;
        let mut has_content = vec![false; nodes.len()];
        for element in with_content {
            has_content[element] = true;
        }
        let mut ends: Vec<usize> = (1..=nodes.len()).collect();
        for index in (0..nodes.len()).rev() {
            if let Some(parent) = nodes[index].parent {
                debug_assert!(parent < index);
                has_content[parent] |= has_content[index];
                ends[parent] = ends[parent].max(ends[index]);
            }
        }
        let mut parents = HashMap::new();
        if let Ok(tree) = tree.get(b"ParentTree") {
            for (key, value) in read_number_tree(document, tree) {
                parents.entry(key).or_insert(value);
            }
        }
        let destinations = read_destinations(document);
        let targets: Vec<Option<ObjectId>> = destinations
            .iter()
            .map(|destination| destination_target(document, &destination.value))
            .collect();
        let mut destinations_on: HashMap<ObjectId, Vec<usize>> = HashMap::new();
        for (position, target) in targets.iter().enumerate() {
            if let &Some(page) = target {
                destinations_on.entry(page).or_default().push(position);
            }
        }
        let named: HashMap<&[u8], ObjectId> = destinations
            .iter()
            .zip(&targets)
            .filter_map(|(destination, target)| Some((&destination.name[..], (*target)?)))
            .collect();
        let outline = Outline::read(document, &named)?;
        let mut index = Self {
            base: SourceStructure::base(document, root, tree, false)?,
            nodes,
            ends,
            index_of,
            content,
            blanks: HashMap::new(),
            parents,
            outline,
            destinations,
            destinations_on,
        };
        index.place_blanks(document, tree, &has_content)?;
        Ok(index)
    }

    /// Finds the kid that each element without content stays with.
    fn place_blanks(
        &mut self,
        document: &Document<'a>,
        tree: &Dictionary<'a>,
        has_content: &[bool],
    ) -> Result<(), MergeError> {
        let blank = |index: usize| !has_content[index];
        let parents: BTreeSet<usize> = (0..self.nodes.len())
            .filter(|&index| blank(index))
            .map(|index| self.nodes[index].parent.unwrap_or(ROOT))
            .filter(|&parent| parent == ROOT || has_content[parent])
            .collect();
        for parent in parents {
            let (dict, page) = if parent == ROOT {
                (tree, None)
            } else {
                let node = &self.nodes[parent];
                let dict = document.get_dictionary(node.id).map_err(MergeError::from)?;
                (dict, node.page)
            };
            let mut anchor = None;
            let mut waiting = Vec::new();
            for (position, kid) in kids_of(document, dict).iter().enumerate() {
                match classify_kid(document, kid, page)? {
                    Kid::Nothing => continue,
                    Kid::Content(_) => {}
                    Kid::Element(id) => {
                        let Some(&index) = self.index_of.get(&id) else {
                            continue;
                        };
                        let node = &self.nodes[index];
                        if (node.parent.unwrap_or(ROOT), node.position) != (parent, position) {
                            continue;
                        }
                        if blank(index) {
                            waiting.push(index);
                            if let Some(anchor) = anchor {
                                let kids = self.blanks.entry((parent, anchor)).or_default();
                                kids.append(&mut waiting);
                            }
                            continue;
                        }
                    }
                }
                anchor = Some(position);
                if !waiting.is_empty() {
                    self.blanks
                        .insert((parent, position), std::mem::take(&mut waiting));
                }
            }
        }
        Ok(())
    }

    /// The tags for `pages`, which holds each page once.
    pub(crate) fn select(
        &self,
        document: &Document<'a>,
        pages: &HashSet<ObjectId>,
    ) -> TagSelection<'a> {
        let (elements, kids) = self.choose(pages);
        let mut kids = &kids[..];
        let mut structure = self.base.clone();
        let mut overrides = HashMap::new();
        structure.kept.reserve(elements.len());
        for &index in &elements {
            let node = &self.nodes[index];
            structure.kept.push(node.id);
            if node.parent.is_none() {
                structure.top.push(node.id);
            }
            let count = kids.iter().take_while(|entry| entry.0 == index).count();
            let own;
            (own, kids) = kids.split_at(count);
            let Ok(dict) = document.get_dictionary(node.id) else {
                continue;
            };
            if let Some(id) = element_id(document, dict) {
                structure.ids.push((id, node.id));
            }
            let parent = node
                .parent
                .map_or(structure.root, |index| self.nodes[index].id);
            if let Some(edited) = prune(document, dict, parent, own, pages) {
                overrides.insert(node.id, edited);
            }
        }
        let mut bookmarks = Vec::new();
        structure.outline = self.outline.select(
            document,
            pages,
            &structure.kept,
            &mut bookmarks,
            &mut overrides,
        );
        let mut chosen: Vec<usize> = pages
            .iter()
            .filter_map(|page| self.destinations_on.get(page))
            .flatten()
            .copied()
            .collect();
        chosen.sort_unstable();
        let mut catalog_destinations = Vec::new();
        for destination in chosen.into_iter().map(|index| &self.destinations[index]) {
            let entry = (destination.name.clone(), destination.value.clone());
            if destination.in_catalog {
                catalog_destinations.push(entry);
            } else {
                structure.destinations.push(entry);
            }
        }
        TagSelection {
            structure,
            overrides,
            catalog_destinations,
            bookmarks,
        }
    }

    /// The elements to keep in document order, and the places of the kids
    /// that stay, each with the index of its parent, in the same order.
    fn choose(&self, pages: &HashSet<ObjectId>) -> (Vec<usize>, Vec<(usize, usize)>) {
        let mut kids: Vec<(usize, usize)> = Vec::new();
        let mut elements: Vec<usize> = Vec::new();
        let mut seen: HashSet<usize> = HashSet::new();
        for &(element, position) in pages
            .iter()
            .filter_map(|page| self.content.get(page))
            .flatten()
        {
            let (mut parent, mut position) = (element, position);
            // Each pass goes one level up; the depth is limited.
            loop {
                kids.push((parent, position));
                if !self.blanks.is_empty()
                    && let Some(blanks) = self.blanks.get(&(parent, position))
                {
                    for &blank in blanks {
                        // Everything in it goes along. None of it is reached
                        // in another way, as it holds no content.
                        let inside = blank..self.ends[blank];
                        elements.extend(inside.clone());
                        for node in &self.nodes[inside] {
                            kids.push((node.parent.unwrap_or(ROOT), node.position));
                        }
                    }
                }
                if parent == ROOT || !seen.insert(parent) {
                    break;
                }
                elements.push(parent);
                position = self.nodes[parent].position;
                parent = self.nodes[parent].parent.unwrap_or(ROOT);
            }
        }
        if elements.is_empty() && !self.nodes.is_empty() {
            // Pages without content still make a document with a top element.
            elements.push(0);
        }
        elements.sort_unstable();
        debug_assert!(elements.is_sorted_by(|a, b| a < b));
        kids.sort_unstable();
        (elements, kids)
    }

    /// Adds the parent-tree entries that `object` uses to `found`.
    pub(crate) fn add_parents(
        &self,
        document: &Document<'a>,
        object: &Object<'a>,
        found: &mut BTreeMap<i64, Object<'a>>,
    ) {
        let mut look = |dict: &Dictionary<'a>| {
            for name in [b"StructParents".as_slice(), b"StructParent"] {
                if let Ok(key) = dict.get(name).and_then(Object::as_i64)
                    && let Some(value) = self.parents.get(&key)
                {
                    // Arrays are kept inline, so that those of other pages
                    // are never reached.
                    let value = match document.dereference(value) {
                        array @ Object::Array(_) => array,
                        _ => value,
                    };
                    found.entry(key).or_insert_with(|| value.clone());
                }
            }
        };
        let mut look_in = |items: &[Object<'a>]| {
            for dict in items.iter().filter_map(|item| item.as_dict().ok()) {
                look(dict);
            }
        };
        match object {
            Object::Array(items) => look_in(items),
            Object::Dictionary(dict) => {
                if let Ok(Object::Array(items)) = dict.get(b"Annots") {
                    look_in(items);
                }
                look(dict);
            }
            Object::Stream(stream) => look(&stream.dict),
            _ => {}
        }
    }
}

/// A copy of an element without the kids and the page that are left out and
/// with `parent` for its parent, or `None` when nothing changes. `places`
/// ends each entry with the place of a kid that stays.
fn prune<'a>(
    document: &Document<'a>,
    dict: &Dictionary<'a>,
    parent: ObjectId,
    places: &[(usize, usize)],
    pages: &HashSet<ObjectId>,
) -> Option<Object<'a>> {
    let kids = kids_of(document, dict);
    let page_leaves = dict
        .get(b"Pg")
        .and_then(Object::as_reference)
        .is_ok_and(|id| !pages.contains(&id));
    let has_parent = matches!(dict.get(b"P"), Ok(Object::Reference(id)) if *id == parent);
    if places.len() == kids.len() && !page_leaves && has_parent {
        return None;
    }
    let mut edited = dict.clone();
    if !has_parent {
        edited.set("P", parent);
    }
    if page_leaves {
        edited.remove(b"Pg");
    }
    if places.is_empty() {
        edited.remove(b"K");
    } else if places.len() != kids.len() {
        let kids = places
            .iter()
            .map(|&(_, place)| kids[place].clone())
            .collect();
        edited.set("K", Object::Array(kids));
    }
    Some(Object::Dictionary(edited))
}

impl Outline {
    /// `named` gives the page that each named destination leads to.
    fn read(document: &Document<'_>, named: &HashMap<&[u8], ObjectId>) -> Result<Self, MergeError> {
        let catalog = document.catalog().map_err(MergeError::from)?;
        let Ok(value) = catalog.get(b"Outlines") else {
            return Ok(Self::default());
        };
        let Ok(dict) = document.dereference(value).as_dict() else {
            return Ok(Self::default());
        };
        let mut outline = Self {
            root: value.as_reference().ok(),
            ..Self::default()
        };
        let link =
            |dict: &Dictionary<'_>, key: &[u8]| dict.get(key).and_then(Object::as_reference).ok();
        let mut stack: Vec<(ObjectId, Option<usize>)> = Vec::new();
        stack.extend(link(dict, b"First").map(|id| (id, None)));
        // Every pass visits a new bookmark or ends a chain: one that comes
        // back to a known bookmark or breaks off is cut there.
        while let Some((id, parent)) = stack.pop() {
            let index = outline.items.len();
            let Ok(dict) = document.get_dictionary(id) else {
                continue;
            };
            let Entry::Vacant(slot) = outline.index_of.entry(id) else {
                continue;
            };
            if index >= TAGGED_OUTLINE_ITEMS_MAX {
                return Err(MergeError::Unsupported(
                    "the bookmarks exceed the merger's limits",
                ));
            }
            slot.insert(index);
            stack.extend(link(dict, b"Next").map(|next| (next, parent)));
            stack.extend(link(dict, b"First").map(|first| (first, Some(index))));
            if let Some(target) = outline_target(document, dict, named) {
                outline.leading_to.entry(target).or_default().push(index);
            }
            outline.items.push(OutlineItem {
                id,
                parent,
                open: dict.get(b"Count").and_then(Object::as_i64).unwrap_or(0) > 0,
            });
        }
        Ok(outline)
    }

    /// The bookmarks that lead to `pages` or `elements`, with their
    /// parents. Adds them to `kept`, and their new links to `overrides`.
    fn select<'a>(
        &self,
        document: &Document<'a>,
        pages: &HashSet<ObjectId>,
        elements: &[ObjectId],
        kept: &mut Vec<ObjectId>,
        overrides: &mut HashMap<ObjectId, Object<'a>>,
    ) -> SourceOutline {
        let mut selected = SourceOutline {
            root: self.root,
            ..SourceOutline::default()
        };
        if self.items.is_empty() {
            return selected;
        }
        let landing: HashSet<usize> = pages
            .iter()
            .chain(elements)
            .filter_map(|id| self.leading_to.get(id))
            .flatten()
            .copied()
            .collect();
        let mut chosen: BTreeSet<usize> = BTreeSet::new();
        for &index in &landing {
            let mut next = Some(index);
            // Goes up until a bookmark that was reached before.
            while let Some(index) = next {
                next = chosen
                    .insert(index)
                    .then(|| self.items[index].parent)
                    .flatten();
            }
        }
        let mut kids: HashMap<Option<usize>, Vec<usize>> = HashMap::new();
        for &index in &chosen {
            kids.entry(self.items[index].parent)
                .or_default()
                .push(index);
        }
        for siblings in kids.values() {
            for (position, &index) in siblings.iter().enumerate() {
                let id = self.items[index].id;
                let Ok(dict) = document.get_dictionary(id) else {
                    continue;
                };
                let mut edited = dict.clone();
                for key in [b"First".as_slice(), b"Last", b"Next", b"Prev", b"Count"] {
                    edited.remove(key);
                }
                if !landing.contains(&index) {
                    for key in [b"Dest".as_slice(), b"A", b"SE"] {
                        edited.remove(key);
                    }
                }
                if position > 0 {
                    edited.set("Prev", self.items[siblings[position - 1]].id);
                }
                if let Some(&next) = siblings.get(position + 1) {
                    edited.set("Next", self.items[next].id);
                }
                if let Some(own) = kids.get(&Some(index)) {
                    edited.set("First", self.items[own[0]].id);
                    edited.set("Last", self.items[own[own.len() - 1]].id);
                    let count = own.len() as i64;
                    let open = self.items[index].open;
                    edited.set("Count", if open { count } else { -count });
                }
                overrides.insert(id, Object::Dictionary(edited));
            }
        }
        let mut shown: HashSet<usize> = HashSet::new();
        for &index in &chosen {
            kept.push(self.items[index].id);
            let parent = self.items[index].parent;
            if parent.is_none_or(|parent| shown.contains(&parent) && self.items[parent].open) {
                shown.insert(index);
            }
        }
        let top = kids.get(&None).map_or(&[][..], Vec::as_slice);
        selected.first = top.first().map(|&index| self.items[index].id);
        selected.last = top.last().map(|&index| self.items[index].id);
        selected.visible = shown.len() as i64;
        selected
    }
}

/// Named destinations from the name tree and the catalog's `/Dests`.
fn read_destinations<'a>(document: &Document<'a>) -> Vec<Destination<'a>> {
    let Ok(catalog) = document.catalog() else {
        return Vec::new();
    };
    let names = catalog
        .get_deref(b"Names", document)
        .and_then(Object::as_dict)
        .and_then(|names| names.get(b"Dests"));
    let mut found: Vec<Destination<'a>> = names
        .map(|tree| read_name_tree(document, tree))
        .unwrap_or_default()
        .into_iter()
        .map(|(name, value)| Destination {
            name,
            value,
            in_catalog: false,
        })
        .collect();
    let old = catalog
        .get_deref(b"Dests", document)
        .and_then(Object::as_dict);
    for (name, value) in old.into_iter().flat_map(Dictionary::iter) {
        found.push(Destination {
            name: name.to_vec(),
            value: value.clone(),
            in_catalog: true,
        });
    }
    found
}

/// The page or element in an item's `/Dest`, or its action's `/SD` or `/D`.
fn outline_target(
    document: &Document<'_>,
    item: &Dictionary<'_>,
    named: &HashMap<&[u8], ObjectId>,
) -> Option<ObjectId> {
    let target = |value: &Object<'_>| match document.dereference(value) {
        Object::Name(name) | Object::String(name, _) => named.get(&name[..]).copied(),
        value => destination_target(document, value),
    };
    if let Ok(dest) = item.get(b"Dest") {
        return target(dest);
    }
    let action = item.get_deref(b"A", document).ok()?.as_dict().ok()?;
    [b"SD".as_slice(), b"D"]
        .iter()
        .find_map(|key| target(action.get(key).ok()?))
}

/// The first entry of an explicit destination, directly or as `/D` of a
/// name tree value.
fn destination_target(document: &Document<'_>, value: &Object<'_>) -> Option<ObjectId> {
    let mut value = document.dereference(value);
    if let Object::Dictionary(dict) = value {
        value = dict.get_deref(b"D", document).ok()?;
    }
    value.as_array().ok()?.first()?.as_reference().ok()
}
