//! Carrying tags (ISO 32000-2 §14.7, §14.8) through merges and page
//! extraction.
//!
//! `SourceStructure` reads the structure tree, parent tree, role and class
//! maps, namespaces and bookmarks of one input and decides which elements
//! survive a page selection. `StructureOutput` combines several of them:
//! parent-tree keys are renumbered, clashing element IDs, roles and classes
//! are renamed, and equal namespaces are shared. Inputs without tags never
//! reach this module.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;

use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};

use crate::merge::MergeError;
use crate::metadata::xml_escape;
use crate::nametree::{read_name_tree, read_number_tree};
use crate::xmp::read_properties;

/// Most structure elements read from one input.
pub const STRUCTURE_ELEMENTS_MAX: usize = 1 << 20;
/// Deepest structure element nesting read.
pub const STRUCTURE_DEPTH_MAX: usize = 512;
/// Most kids (elements, content and object references) over all elements.
pub const STRUCTURE_KIDS_MAX: usize = 1 << 22;
/// Most bookmarks carried from one tagged input.
pub const TAGGED_OUTLINE_ITEMS_MAX: usize = 1 << 18;
/// Parent-tree entries stored in one leaf node.
const PARENT_TREE_LEAF_ENTRIES: usize = 256;

/// Namespace name of the PDF 2.0 standard structure types.
pub const PDF2_NAMESPACE: &str = "http://iso.org/pdf2/ssn";
/// Namespace of the PDF/UA identification schema.
pub const PDFUA_ID_NAMESPACE: &str = "http://www.aiim.org/pdfua/ns/id/";
const DC_NAMESPACE: &str = "http://purl.org/dc/elements/1.1/";

/// Standard structure types of PDF 1.7 (ISO 32000-1 §14.8.4), sorted.
#[rustfmt::skip]
const STANDARD_TYPES: [&[u8]; 49] = [
    b"Annot",
    b"Art",
    b"BibEntry",
    b"BlockQuote",
    b"Caption",
    b"Code",
    b"Div",
    b"Document",
    b"Figure",
    b"Form",
    b"Formula",
    b"H",
    b"H1",
    b"H2",
    b"H3",
    b"H4",
    b"H5",
    b"H6",
    b"Index",
    b"L",
    b"LBody",
    b"LI",
    b"Lbl",
    b"Link",
    b"NonStruct",
    b"Note",
    b"P",
    b"Part",
    b"Private",
    b"Quote",
    b"RB",
    b"RP",
    b"RT",
    b"Reference",
    b"Ruby",
    b"Sect",
    b"Span",
    b"TBody",
    b"TD",
    b"TFoot",
    b"TH",
    b"THead",
    b"TOC",
    b"TOCI",
    b"TR",
    b"Table",
    b"WP",
    b"WT",
    b"Warichu",
];

/// `true` for a standard structure type of PDF 1.7.
#[must_use]
pub fn is_standard_type(name: &[u8]) -> bool {
    STANDARD_TYPES.binary_search(&name).is_ok()
}

fn unsupported(message: &'static str) -> MergeError {
    MergeError::Unsupported(message)
}

/// Which pages of an input are copied.
pub(crate) enum Selection<'s> {
    /// Every page.
    All,
    /// Only these.
    Some(&'s HashSet<ObjectId>),
}

impl Selection<'_> {
    fn has(&self, page: Option<ObjectId>) -> bool {
        match self {
            Self::All => true,
            Self::Some(pages) => page.is_some_and(|id| pages.contains(&id)),
        }
    }
}

/// Document facts that the combined catalog and metadata depend on.
#[derive(Clone, Debug, Default, PartialEq)]
struct Facts {
    language: Option<Vec<u8>>,
    display_title: bool,
    suspects: bool,
    title: Option<String>,
    /// `pdfuaid:part` and `pdfuaid:rev`, for whole documents only.
    identifier: Option<(String, Option<String>)>,
}

/// Bookmarks of one input.
#[derive(Debug, Default)]
struct SourceOutline {
    root: Option<ObjectId>,
    first: Option<ObjectId>,
    last: Option<ObjectId>,
    visible: i64,
}

/// The tags and bookmarks of one input, reduced to a page selection.
#[derive(Debug)]
pub(crate) struct SourceStructure<'a> {
    root: ObjectId,
    top: Vec<ObjectId>,
    /// Kept structure elements in document order.
    pub(crate) kept: Vec<ObjectId>,
    /// Elements and bookmarks that must not be copied.
    pub(crate) dropped: Vec<ObjectId>,
    /// Replacements for objects whose kids or links changed.
    overrides: HashMap<ObjectId, Object<'a>>,
    ids: Vec<(Vec<u8>, ObjectId)>,
    parents: BTreeMap<i64, Object<'a>>,
    roles: Vec<(Vec<u8>, Object<'a>)>,
    classes: Vec<(Vec<u8>, Object<'a>)>,
    namespaces: Vec<ObjectId>,
    outline: SourceOutline,
    /// Named destinations that land on kept pages.
    destinations: Vec<(Vec<u8>, Object<'a>)>,
    facts: Facts,
}

/// `true` when the catalog declares a structure tree.
pub(crate) fn is_tagged(document: &Document<'_>) -> bool {
    document
        .catalog()
        .is_ok_and(|catalog| catalog.has(b"StructTreeRoot"))
}

/// One element of the walk; parents always precede their kids.
struct Node {
    id: ObjectId,
    parent: Option<usize>,
    /// Page used by kids that name none.
    page: Option<ObjectId>,
    depth: usize,
    has_content: bool,
    keep: bool,
}

/// What one entry of `/K` is.
enum Kid {
    Element(ObjectId),
    /// Marked content or an object, on this page.
    Content(Option<ObjectId>),
    Nothing,
}

fn classify_kid(
    document: &Document<'_>,
    kid: &Object<'_>,
    page: Option<ObjectId>,
) -> Result<Kid, MergeError> {
    let own_page =
        |dict: &Dictionary<'_>| dict.get(b"Pg").and_then(Object::as_reference).ok().or(page);
    Ok(match (kid, document.dereference(kid)) {
        (_, Object::Integer(_)) => Kid::Content(page),
        (Object::Reference(id), Object::Dictionary(dict)) if dict.has(b"S") => Kid::Element(*id),
        (_, Object::Dictionary(dict)) if dict.has(b"S") => {
            return Err(unsupported(
                "structure elements that are not indirect objects are not supported by the Rust PDF merger",
            ));
        }
        (_, Object::Dictionary(dict)) if dict.has(b"MCID") || dict.has(b"Obj") => {
            Kid::Content(own_page(dict))
        }
        _ => Kid::Nothing,
    })
}

/// The entries of `/K`, whether one value or an array.
fn kids_of<'s, 'a>(document: &'s Document<'a>, dict: &'s Dictionary<'a>) -> &'s [Object<'a>] {
    match dict.get(b"K") {
        Ok(value) => match document.dereference(value) {
            Object::Array(items) => items,
            _ => std::slice::from_ref(value),
        },
        Err(_) => &[],
    }
}

fn read_entries<'a>(
    document: &Document<'a>,
    root: &Dictionary<'a>,
    key: &[u8],
) -> Vec<(Vec<u8>, Object<'a>)> {
    root.get_deref(key, document)
        .and_then(Object::as_dict)
        .map(|dict| {
            dict.iter()
                .map(|(name, value)| (name.to_vec(), value.clone()))
                .collect()
        })
        .unwrap_or_default()
}

impl<'a> SourceStructure<'a> {
    /// The catalog language of the input.
    pub(crate) fn language(&self) -> Option<Vec<u8>> {
        self.facts.language.clone()
    }

    /// Reads the tags of `document` for the pages in `selection`.
    pub(crate) fn read(
        document: &Document<'a>,
        selection: &Selection<'_>,
    ) -> Result<Self, MergeError> {
        let catalog = document.catalog().map_err(MergeError::from)?;
        let root = catalog
            .get(b"StructTreeRoot")
            .and_then(Object::as_reference)
            .map_err(|_| {
                unsupported(
                    "a structure tree that is not an indirect object is not supported by the Rust PDF merger",
                )
            })?;
        let tree = document
            .get_dictionary(root)
            .map_err(|_| MergeError::Invalid("structure tree root is missing".to_string()))?;
        let mut nodes = walk_elements(document, tree, selection)?;
        settle_kept(&mut nodes);
        let mut source = Self {
            root,
            top: Vec::new(),
            kept: Vec::with_capacity(nodes.len()),
            dropped: Vec::new(),
            overrides: HashMap::new(),
            ids: Vec::new(),
            parents: BTreeMap::new(),
            roles: read_entries(document, tree, b"RoleMap"),
            classes: read_entries(document, tree, b"ClassMap"),
            namespaces: Vec::new(),
            outline: SourceOutline::default(),
            destinations: Vec::new(),
            facts: read_facts(document, catalog, matches!(selection, Selection::All)),
        };
        for node in &nodes {
            if !node.keep {
                source.dropped.push(node.id);
                continue;
            }
            source.kept.push(node.id);
            if node.parent.is_none() {
                source.top.push(node.id);
            }
            let id = document
                .get_dictionary(node.id)
                .and_then(|dict| dict.get_deref(b"ID", document)?.as_str());
            if let Ok(id) = id {
                source.ids.push((id.to_vec(), node.id));
            }
        }
        if let Selection::Some(pages) = selection {
            source.prune_kids(document, &nodes, pages)?;
        }
        source.read_parents(document, tree, selection);
        if let Ok(items) = tree
            .get_deref(b"Namespaces", document)
            .and_then(Object::as_array)
        {
            source
                .namespaces
                .extend(items.iter().filter_map(|item| item.as_reference().ok()));
        }
        // Whole documents are merged, and their bookmarks and named
        // destinations are carried by `crate::level` for tagged and untagged
        // inputs alike. Only a page selection prunes them here.
        if matches!(selection, Selection::Some(_)) {
            source.read_outline(document, catalog, selection)?;
            source.read_destinations(document, catalog, selection);
        }
        Ok(source)
    }

    /// Rewrites `/K` and `/Pg` of kept elements that lose kids.
    fn prune_kids(
        &mut self,
        document: &Document<'a>,
        nodes: &[Node],
        pages: &HashSet<ObjectId>,
    ) -> Result<(), MergeError> {
        let kept: HashSet<ObjectId> = self.kept.iter().copied().collect();
        for node in nodes.iter().filter(|node| node.keep) {
            let Ok(dict) = document.get_dictionary(node.id) else {
                continue;
            };
            let kids = kids_of(document, dict);
            let mut left = Vec::with_capacity(kids.len());
            for kid in kids {
                let stays = match classify_kid(document, kid, node.page)? {
                    Kid::Element(id) => kept.contains(&id),
                    Kid::Content(page) => page.is_some_and(|id| pages.contains(&id)),
                    Kid::Nothing => false,
                };
                if stays {
                    left.push(kid.clone());
                }
            }
            let page_leaves = dict
                .get(b"Pg")
                .and_then(Object::as_reference)
                .is_ok_and(|id| !pages.contains(&id));
            if left.len() == kids.len() && !page_leaves {
                continue;
            }
            let mut edited = dict.clone();
            if page_leaves {
                edited.remove(b"Pg");
            }
            if left.is_empty() {
                edited.remove(b"K");
            } else {
                edited.set("K", Object::Array(left));
            }
            self.overrides.insert(node.id, Object::Dictionary(edited));
        }
        Ok(())
    }

    fn read_parents(
        &mut self,
        document: &Document<'a>,
        tree: &Dictionary<'a>,
        selection: &Selection<'_>,
    ) {
        let Ok(root) = tree.get(b"ParentTree") else {
            return;
        };
        for (key, value) in read_number_tree(document, root) {
            // Part of a document: keep arrays inline so that those of pages
            // left behind are never copied.
            let value = match (selection, document.dereference(&value)) {
                (Selection::Some(_), Object::Array(items)) => Object::Array(items.clone()),
                _ => value,
            };
            self.parents.entry(key).or_insert(value);
        }
    }

    fn read_destinations(
        &mut self,
        document: &Document<'a>,
        catalog: &Dictionary<'a>,
        selection: &Selection<'_>,
    ) {
        let Ok(tree) = catalog
            .get_deref(b"Names", document)
            .and_then(Object::as_dict)
            .and_then(|names| names.get(b"Dests"))
        else {
            return;
        };
        self.destinations = read_name_tree(document, tree);
        if let Selection::Some(pages) = selection {
            self.destinations.retain(|(_, value)| {
                destination_target(document, value).is_some_and(|id| pages.contains(&id))
            });
        }
    }

    /// Values outside the kept elements whose references must be copied.
    pub(crate) fn extra_values(&self) -> impl Iterator<Item = &Object<'a>> {
        self.parents
            .values()
            .chain(self.classes.iter().map(|(_, value)| value))
            .chain(self.destinations.iter().map(|(_, value)| value))
    }

    /// Objects reachable only from the structure tree root or the catalog.
    pub(crate) fn extra_roots(&self) -> impl Iterator<Item = ObjectId> {
        self.kept
            .iter()
            .chain(&self.namespaces)
            .chain(&self.outline.first)
            .copied()
    }

    /// The replacement for a copied object, as [`Self::take_override`].
    pub(crate) fn peek_override(&self, id: ObjectId) -> Option<&Object<'a>> {
        self.overrides.get(&id)
    }

    /// The replacement for a copied object, if this module changed it.
    pub(crate) fn take_override(&mut self, id: ObjectId) -> Option<Object<'a>> {
        self.overrides.remove(&id)
    }

    fn read_outline(
        &mut self,
        document: &Document<'a>,
        catalog: &Dictionary<'a>,
        selection: &Selection<'_>,
    ) -> Result<(), MergeError> {
        let Ok(value) = catalog.get(b"Outlines") else {
            return Ok(());
        };
        let root = value.as_reference().map_err(|_| {
            unsupported("bookmarks that are not an indirect object are not supported by the Rust PDF merger")
        })?;
        let Ok(dict) = document.get_dictionary(root) else {
            return Ok(());
        };
        let mut items = walk_outline(document, dict)?;
        if let Selection::Some(pages) = selection {
            let kept: HashSet<ObjectId> = self.kept.iter().copied().collect();
            for item in &mut items {
                item.keep = item
                    .target
                    .is_some_and(|id| pages.contains(&id) || kept.contains(&id));
                item.lands = item.keep;
            }
            for index in (0..items.len()).rev() {
                if let (true, Some(parent)) = (items[index].keep, items[index].parent) {
                    debug_assert!(parent < index);
                    items[parent].keep = true;
                }
            }
            self.dropped
                .extend(items.iter().filter(|item| !item.keep).map(|item| item.id));
            self.relink_outline(document, root, &items);
        }
        let top: Vec<ObjectId> = items
            .iter()
            .filter(|item| item.keep && item.parent.is_none())
            .map(|item| item.id)
            .collect();
        self.outline = SourceOutline {
            root: Some(root),
            first: top.first().copied(),
            last: top.last().copied(),
            visible: visible_items(&items),
        };
        Ok(())
    }

    /// Rebuilds the sibling and parent links of the bookmarks that stay.
    fn relink_outline(&mut self, document: &Document<'a>, root: ObjectId, items: &[OutlineItem]) {
        let mut kids: HashMap<ObjectId, Vec<usize>> = HashMap::new();
        for (index, item) in items.iter().enumerate().filter(|(_, item)| item.keep) {
            let parent = item.parent.map_or(root, |parent| items[parent].id);
            kids.entry(parent).or_default().push(index);
        }
        for siblings in kids.values() {
            for (position, &index) in siblings.iter().enumerate() {
                let item = &items[index];
                let Ok(dict) = document.get_dictionary(item.id) else {
                    continue;
                };
                let mut edited = dict.clone();
                for key in [b"First".as_slice(), b"Last", b"Next", b"Prev", b"Count"] {
                    edited.remove(key);
                }
                if !item.lands {
                    for key in [b"Dest".as_slice(), b"A", b"SE"] {
                        edited.remove(key);
                    }
                }
                if position > 0 {
                    edited.set("Prev", items[siblings[position - 1]].id);
                }
                if let Some(&next) = siblings.get(position + 1) {
                    edited.set("Next", items[next].id);
                }
                if let Some(own) = kids.get(&item.id) {
                    edited.set("First", items[own[0]].id);
                    edited.set("Last", items[own[own.len() - 1]].id);
                    let count = own.len() as i64;
                    edited.set("Count", if item.open { count } else { -count });
                }
                self.overrides.insert(item.id, Object::Dictionary(edited));
            }
        }
    }
}

/// Lists the elements under the root, parents before kids.
fn walk_elements(
    document: &Document<'_>,
    tree: &Dictionary<'_>,
    selection: &Selection<'_>,
) -> Result<Vec<Node>, MergeError> {
    let mut nodes: Vec<Node> = Vec::new();
    let mut visited: HashSet<ObjectId> = HashSet::with_capacity(document.objects.len());
    let mut stack: Vec<(ObjectId, Option<usize>)> = Vec::new();
    for kid in kids_of(document, tree).iter().rev() {
        if let Kid::Element(id) = classify_kid(document, kid, None)? {
            stack.push((id, None));
        }
    }
    let mut kids_left = STRUCTURE_KIDS_MAX;
    // Every pass visits a new element or fails, so there are at most as many
    // passes as objects.
    while let Some((id, parent)) = stack.pop() {
        if !visited.insert(id) {
            // An element that contains itself is a loop. One that is merely
            // listed again (twice under one parent, or under a second one)
            // is copied where it was first found when the whole document
            // is kept; the listings themselves are copied as they are.
            let mut ancestor = parent;
            let mut is_loop = false;
            // The chain of parents is at most `STRUCTURE_DEPTH_MAX` long.
            while let Some(index) = ancestor {
                is_loop |= nodes[index].id == id;
                ancestor = nodes[index].parent;
            }
            if is_loop || !matches!(selection, Selection::All) {
                return Err(MergeError::Invalid(
                    "a structure element has two parents".to_string(),
                ));
            }
            continue;
        }
        let depth = parent.map_or(1, |index| nodes[index].depth + 1);
        if nodes.len() >= STRUCTURE_ELEMENTS_MAX || depth > STRUCTURE_DEPTH_MAX {
            return Err(unsupported(
                "the structure tree exceeds the merger's limits",
            ));
        }
        let dict = document.get_dictionary(id).map_err(MergeError::from)?;
        let page = dict
            .get(b"Pg")
            .and_then(Object::as_reference)
            .ok()
            .or(parent.and_then(|index| nodes[index].page));
        let mut node = Node {
            id,
            parent,
            page,
            depth,
            has_content: false,
            keep: matches!(selection, Selection::All),
        };
        let kids = kids_of(document, dict);
        kids_left = kids_left
            .checked_sub(kids.len())
            .ok_or_else(|| unsupported("the structure tree exceeds the merger's limits"))?;
        let index = nodes.len();
        for kid in kids.iter().rev() {
            match classify_kid(document, kid, page)? {
                Kid::Element(child) => stack.push((child, Some(index))),
                Kid::Content(on) => {
                    node.has_content = true;
                    node.keep |= selection.has(on);
                }
                Kid::Nothing => {}
            }
        }
        nodes.push(node);
    }
    debug_assert!(nodes.len() <= document.objects.len());
    Ok(nodes)
}

/// Keeps every ancestor of kept content, and empty elements (such as blank
/// table cells) whose parent stays.
fn settle_kept(nodes: &mut [Node]) {
    for index in (0..nodes.len()).rev() {
        let (has_content, keep) = (nodes[index].has_content, nodes[index].keep);
        if let Some(parent) = nodes[index].parent {
            debug_assert!(parent < index);
            nodes[parent].has_content |= has_content;
            nodes[parent].keep |= keep;
        }
    }
    for index in 0..nodes.len() {
        if !nodes[index].has_content {
            nodes[index].keep = nodes[index].parent.is_none_or(|parent| nodes[parent].keep);
        }
    }
}

/// One bookmark of the walk; parents always precede their kids.
struct OutlineItem {
    id: ObjectId,
    parent: Option<usize>,
    /// Page or structure element the bookmark points to.
    target: Option<ObjectId>,
    open: bool,
    keep: bool,
    lands: bool,
}

fn walk_outline(
    document: &Document<'_>,
    root: &Dictionary<'_>,
) -> Result<Vec<OutlineItem>, MergeError> {
    let mut items: Vec<OutlineItem> = Vec::new();
    let mut visited: HashSet<ObjectId> = HashSet::new();
    let link =
        |dict: &Dictionary<'_>, key: &[u8]| dict.get(key).and_then(Object::as_reference).ok();
    let mut stack: Vec<(ObjectId, Option<usize>)> = Vec::new();
    stack.extend(link(root, b"First").map(|id| (id, None)));
    // Every pass visits a new bookmark or fails.
    while let Some((id, parent)) = stack.pop() {
        if !visited.insert(id) {
            return Err(MergeError::Invalid(
                "the bookmarks contain a cycle".to_string(),
            ));
        }
        if items.len() >= TAGGED_OUTLINE_ITEMS_MAX {
            return Err(unsupported("the bookmarks exceed the merger's limits"));
        }
        let dict = document.get_dictionary(id).map_err(MergeError::from)?;
        stack.extend(link(dict, b"Next").map(|next| (next, parent)));
        let index = items.len();
        stack.extend(link(dict, b"First").map(|first| (first, Some(index))));
        items.push(OutlineItem {
            id,
            parent,
            target: outline_target(document, dict),
            open: dict.get(b"Count").and_then(Object::as_i64).unwrap_or(0) > 0,
            keep: true,
            lands: true,
        });
    }
    Ok(items)
}

/// The page or element in an item's `/Dest`, or its action's `/SD` or `/D`.
fn outline_target(document: &Document<'_>, item: &Dictionary<'_>) -> Option<ObjectId> {
    if let Ok(dest) = item.get(b"Dest") {
        return destination_target(document, dest);
    }
    let action = item.get_deref(b"A", document).ok()?.as_dict().ok()?;
    [b"SD".as_slice(), b"D"]
        .iter()
        .find_map(|key| destination_target(document, action.get(key).ok()?))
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

/// Bookmarks shown when the document opens.
fn visible_items(items: &[OutlineItem]) -> i64 {
    let mut shown = vec![false; items.len()];
    let mut count = 0;
    for (index, item) in items.iter().enumerate() {
        shown[index] = item.keep
            && item
                .parent
                .is_none_or(|parent| shown[parent] && items[parent].open);
        count += i64::from(shown[index]);
    }
    count
}

fn read_facts(document: &Document<'_>, catalog: &Dictionary<'_>, whole: bool) -> Facts {
    let flag = |holder: &[u8], key: &[u8]| {
        catalog
            .get_deref(holder, document)
            .and_then(Object::as_dict)
            .and_then(|dict| dict.get_deref(key, document)?.as_bool())
            .unwrap_or(false)
    };
    let mut facts = Facts {
        language: catalog
            .get_deref(b"Lang", document)
            .and_then(Object::as_str)
            .ok()
            .filter(|language| !language.is_empty())
            .map(<[u8]>::to_vec),
        display_title: flag(b"ViewerPreferences", b"DisplayDocTitle"),
        suspects: flag(b"MarkInfo", b"Suspects"),
        ..Facts::default()
    };
    let Some(properties) =
        crate::metadata::read_xmp(document).and_then(|packet| read_properties(&packet).ok())
    else {
        return facts;
    };
    let find = |namespace: &str, name: &str| {
        properties
            .iter()
            .find(|p| p.namespace == namespace && p.name == name && !p.value.is_empty())
            .map(|p| p.value.clone())
    };
    facts.title = find(DC_NAMESPACE, "title");
    if whole {
        facts.identifier =
            find(PDFUA_ID_NAMESPACE, "part").map(|part| (part, find(PDFUA_ID_NAMESPACE, "rev")));
    }
    facts
}

/// Names of one input that change because another input uses them already.
#[derive(Debug, Default)]
struct Renames {
    roles: HashMap<Vec<u8>, Vec<u8>>,
    classes: HashMap<Vec<u8>, Vec<u8>>,
    ids: HashMap<Vec<u8>, Vec<u8>>,
    destinations: HashMap<Vec<u8>, Vec<u8>>,
}

/// How the objects of one input are changed while they are copied.
#[derive(Debug)]
pub(crate) struct SourceEdits {
    elements: HashSet<ObjectId>,
    top: HashSet<ObjectId>,
    /// Language set on top elements that declare none.
    top_language: Option<Vec<u8>>,
    renames: Renames,
    /// New parent-tree keys by old key.
    keys: HashMap<i64, i64>,
    /// Old keys that a copied object uses.
    used: HashSet<i64>,
}

/// The combined structure of the output document.
#[derive(Debug)]
pub(crate) struct StructureOutput<'a> {
    root: ObjectId,
    /// Element wrapping the inputs when there is more than one.
    wrapper: Option<ObjectId>,
    outline: ObjectId,
    several: bool,
    top: Vec<ObjectId>,
    nums: Vec<(i64, Object<'a>)>,
    next_key: i64,
    ids: BTreeMap<Vec<u8>, ObjectId>,
    roles: BTreeMap<Vec<u8>, Object<'a>>,
    classes: BTreeMap<Vec<u8>, Object<'a>>,
    /// Class attributes free of references, for comparing across inputs.
    plain_classes: HashMap<Vec<u8>, Object<'a>>,
    namespaces: Vec<ObjectId>,
    shared_namespaces: HashMap<Vec<u8>, ObjectId>,
    pdf2_namespace: Option<ObjectId>,
    /// First and last bookmark of each input, as output ids.
    chains: Vec<(ObjectId, ObjectId)>,
    visible: i64,
    destinations: BTreeMap<Vec<u8>, Object<'a>>,
    facts: Vec<Facts>,
    common_language: Option<Vec<u8>>,
    /// Set when untagged inputs are merged in as well: the result has
    /// tags but is not a Tagged PDF.
    partial: bool,
}

fn has_reference(object: &Object<'_>) -> bool {
    let mut pending = vec![object];
    // Every node is pushed once.
    while let Some(node) = pending.pop() {
        match node {
            Object::Reference(_) => return true,
            Object::Array(items) => pending.extend(items),
            Object::Dictionary(dict) => pending.extend(dict.iter().map(|(_, value)| value)),
            Object::Stream(stream) => pending.extend(stream.dict.iter().map(|(_, value)| value)),
            _ => {}
        }
    }
    false
}

/// `name` followed by the first number from `first` that makes it unused.
fn unused_name(name: &[u8], first: usize, used: impl Fn(&[u8]) -> bool) -> Vec<u8> {
    let mut number = first as u64;
    // Each pass tries a new name, and only finitely many are in use.
    loop {
        let mut candidate = name.to_vec();
        candidate.extend_from_slice(format!("-{number}").as_bytes());
        if !used(&candidate) {
            return candidate;
        }
        number += 1;
    }
}

impl<'a> StructureOutput<'a> {
    /// Starts the structure of a document made from `inputs` files. `ids`
    /// are three fresh object ids.
    pub(crate) fn new(inputs: usize, ids: [ObjectId; 3], languages: &[Option<Vec<u8>>]) -> Self {
        assert!(inputs > 0);
        // A catalog language would be false for an input that declares none.
        let common_language = if languages.iter().all(Option::is_some) {
            languages.first().cloned().flatten()
        } else {
            None
        };
        let several = inputs > 1;
        Self {
            root: ids[0],
            wrapper: several.then_some(ids[1]),
            outline: ids[2],
            several,
            top: Vec::new(),
            nums: Vec::new(),
            next_key: 0,
            ids: BTreeMap::new(),
            roles: BTreeMap::new(),
            classes: BTreeMap::new(),
            plain_classes: HashMap::new(),
            namespaces: Vec::new(),
            shared_namespaces: HashMap::new(),
            pdf2_namespace: None,
            chains: Vec::new(),
            visible: 0,
            destinations: BTreeMap::new(),
            facts: Vec::new(),
            common_language,
            partial: false,
        }
    }

    /// Declares that untagged inputs are merged in as well. The catalog
    /// then makes no claim for the whole document: `/Marked` is `false`,
    /// there is no catalog language and no PDF/UA identifier, and every
    /// tagged input keeps its language on its own top elements.
    pub(crate) fn set_partial(&mut self) {
        self.partial = true;
        self.common_language = None;
    }

    /// Source objects that stand for an object the output already has.
    pub(crate) fn shared_ids(
        &self,
        document: &Document<'a>,
        source: &SourceStructure<'a>,
    ) -> Vec<(ObjectId, ObjectId)> {
        let mut shared = vec![(source.root, self.wrapper.unwrap_or(self.root))];
        shared.extend(source.outline.root.map(|id| (id, self.outline)));
        for &id in &source.namespaces {
            if let Some(name) = plain_namespace(document, id)
                && let Some(&existing) = self.shared_namespaces.get(name)
            {
                shared.push((id, existing));
            }
        }
        shared
    }

    /// Adds one input's tree-level data and returns the edits its objects
    /// need. `new_id` gives the output id of a copied source object.
    pub(crate) fn begin_source(
        &mut self,
        document: &Document<'a>,
        source: &SourceStructure<'a>,
        new_id: impl Fn(ObjectId) -> Option<ObjectId>,
    ) -> SourceEdits {
        let mut renames = Renames::default();
        // Names of the second input end in 2, and so on, which keeps the
        // search short when many inputs share a template.
        let position = self.facts.len() + 1;
        let classes: HashSet<&[u8]> = source.classes.iter().map(|(name, _)| &name[..]).collect();
        let destinations: HashSet<&[u8]> = source
            .destinations
            .iter()
            .map(|(name, _)| &name[..])
            .collect();
        self.rename_roles(source, &mut renames);
        for (name, value) in &source.classes {
            let same = self.plain_classes.get(name) == Some(value) && !has_reference(value);
            if self.classes.contains_key(name) && !same {
                let fresh = unused_name(name, position, |candidate| {
                    self.classes.contains_key(candidate) || classes.contains(candidate)
                });
                renames.classes.insert(name.clone(), fresh);
            }
        }
        for (name, target) in &source.roles {
            let mut target = target.clone();
            if let Object::Name(value) = &mut target
                && let Some(fresh) = renames.roles.get(value)
            {
                value.clone_from(fresh);
            }
            let name = renames.roles.get(name).unwrap_or(name);
            self.roles.entry(name.clone()).or_insert(target);
        }
        for (name, _) in &source.destinations {
            if self.destinations.contains_key(name) {
                let fresh = unused_name(name, position, |candidate| {
                    self.destinations.contains_key(candidate) || destinations.contains(candidate)
                });
                renames.destinations.insert(name.clone(), fresh);
            }
        }
        self.add_ids(source, &new_id, &mut renames);
        for &id in &source.namespaces {
            let Some(new) = new_id(id) else { continue };
            if self.namespaces.contains(&new) {
                continue;
            }
            self.namespaces.push(new);
            if let Some(name) = plain_namespace(document, id) {
                self.shared_namespaces.insert(name.to_vec(), new);
                if name == PDF2_NAMESPACE.as_bytes() {
                    self.pdf2_namespace = Some(new);
                }
            }
        }
        self.top
            .extend(source.top.iter().filter_map(|&id| new_id(id)));
        if let (Some(first), Some(last)) = (source.outline.first, source.outline.last)
            && let (Some(first), Some(last)) = (new_id(first), new_id(last))
        {
            self.chains.push((first, last));
            self.visible += source.outline.visible;
        }
        let top_language = source
            .facts
            .language
            .clone()
            .filter(|language| self.common_language.as_ref() != Some(language));
        self.facts.push(source.facts.clone());
        let keys: HashMap<i64, i64> = source
            .parents
            .keys()
            .copied()
            .zip(self.next_key..)
            .collect();
        self.next_key += keys.len() as i64;
        SourceEdits {
            elements: source.kept.iter().copied().collect(),
            top: source.top.iter().copied().collect(),
            top_language,
            renames,
            keys,
            used: HashSet::new(),
        }
    }

    /// Renames the roles of `source` that would change the meaning of an
    /// element in another input: names mapped differently there, standard
    /// types given another meaning, and names mapped to a renamed one.
    fn rename_roles(&self, source: &SourceStructure<'a>, renames: &mut Renames) {
        let position = self.facts.len() + 1;
        let own: HashSet<&[u8]> = source
            .roles
            .iter()
            .map(|(name, _)| name.as_slice())
            .collect();
        let mut sources_of: HashMap<&[u8], Vec<&[u8]>> = HashMap::new();
        let mut pending: Vec<&[u8]> = Vec::new();
        for (name, target) in &source.roles {
            if let Object::Name(target) = target {
                sources_of.entry(target).or_default().push(name);
            }
            let clash = self.roles.get(name).is_some_and(|known| known != target)
                || (self.several && is_standard_type(name));
            if clash {
                pending.push(name);
            }
        }
        // Each name is renamed once, so the passes are bounded by the number
        // of mappings.
        while let Some(name) = pending.pop() {
            if renames.roles.contains_key(name) {
                continue;
            }
            let fresh = unused_name(name, position, |candidate| {
                self.roles.contains_key(candidate) || own.contains(candidate)
            });
            renames.roles.insert(name.to_vec(), fresh);
            for &user in sources_of.get(name).into_iter().flatten() {
                if self.roles.contains_key(user) {
                    pending.push(user);
                }
            }
        }
    }

    fn add_ids(
        &mut self,
        source: &SourceStructure<'a>,
        new_id: &impl Fn(ObjectId) -> Option<ObjectId>,
        renames: &mut Renames,
    ) {
        let position = self.facts.len() + 1;
        let own: HashSet<&[u8]> = source.ids.iter().map(|(id, _)| id.as_slice()).collect();
        let mut added = Vec::with_capacity(source.ids.len());
        for (id, element) in &source.ids {
            let Some(element) = new_id(*element) else {
                continue;
            };
            if let Some(fresh) = renames.ids.get(id) {
                added.push((fresh.clone(), element));
            } else if self.ids.contains_key(id) {
                let fresh = unused_name(id, position, |candidate| {
                    self.ids.contains_key(candidate) || own.contains(candidate)
                });
                added.push((fresh.clone(), element));
                renames.ids.insert(id.clone(), fresh);
            } else {
                added.push((id.clone(), element));
            }
        }
        for (id, element) in added {
            self.ids.entry(id).or_insert(element);
        }
    }

    /// Applies `edits` to a copy whose references are already remapped.
    pub(crate) fn edit(edits: &mut SourceEdits, old_id: ObjectId, copy: &mut Object<'a>) {
        Self::renumber(edits, copy);
        if edits.elements.contains(&old_id)
            && let Object::Dictionary(element) = copy
        {
            edit_element(edits, old_id, element);
        }
        rename_uses(&edits.renames, copy);
    }

    /// Moves `/StructParent` and `/StructParents` to unused keys.
    fn renumber(edits: &mut SourceEdits, copy: &mut Object<'a>) {
        let mut shift = |dict: &mut Dictionary<'a>| {
            for name in [b"StructParents".as_slice(), b"StructParent"] {
                let Ok(old) = dict.get(name).and_then(Object::as_i64) else {
                    continue;
                };
                if let Some(&key) = edits.keys.get(&old) {
                    edits.used.insert(old);
                    dict.set(name, key);
                } else {
                    dict.remove(name);
                }
            }
        };
        let mut shift_items = |items: &mut Vec<Object<'a>>| {
            for item in items {
                if let Object::Dictionary(dict) = item {
                    shift(dict);
                }
            }
        };
        match copy {
            Object::Array(items) => shift_items(items),
            Object::Dictionary(dict) => {
                if let Ok(Object::Array(items)) = dict.get_mut(b"Annots") {
                    shift_items(items);
                }
                shift(dict);
            }
            Object::Stream(stream) => shift(&mut stream.dict),
            _ => {}
        }
    }

    /// Adds the parent-tree entries and classes of an input once its objects
    /// are copied. `remap` rewrites references to output ids.
    pub(crate) fn finish_source(
        &mut self,
        source: SourceStructure<'a>,
        edits: &SourceEdits,
        remap: impl Fn(&mut Object<'a>),
    ) {
        let mut parents = source.parents;
        for old in &edits.used {
            if let (Some(&key), Some(mut value)) = (edits.keys.get(old), parents.remove(old)) {
                remap(&mut value);
                self.nums.push((key, value));
            }
        }
        for (name, mut value) in source.classes {
            let name = edits.renames.classes.get(&name).cloned().unwrap_or(name);
            if !has_reference(&value) {
                self.plain_classes.insert(name.clone(), value.clone());
            }
            remap(&mut value);
            rename_uses(&edits.renames, &mut value);
            self.classes.insert(name, value);
        }
        for (name, mut value) in source.destinations {
            let renamed = edits.renames.destinations.get(&name).cloned();
            remap(&mut value);
            rename_uses(&edits.renames, &mut value);
            self.destinations
                .entry(renamed.unwrap_or(name))
                .or_insert(value);
        }
    }

    /// Writes the tree root, bookmarks and metadata into `document` and
    /// their entries into `catalog`.
    pub(crate) fn write(mut self, document: &mut Document<'a>, catalog: &mut Dictionary<'a>) {
        let mut root = Dictionary::with_capacity(8);
        root.set("Type", Object::name("StructTreeRoot"));
        let references =
            |ids: &[ObjectId]| Object::Array(ids.iter().copied().map(Object::Reference).collect());
        if let Some(wrapper) = self.wrapper {
            let mut element = Dictionary::with_capacity(5);
            element.set("Type", Object::name("StructElem"));
            element.set("S", Object::name("Document"));
            element.set("P", self.root);
            element.set("K", references(&self.top));
            if let Some(namespace) = self.pdf2_namespace {
                element.set("NS", namespace);
            }
            document
                .objects
                .insert(wrapper, Object::Dictionary(element));
            root.set("K", references(&[wrapper]));
        } else {
            root.set("K", references(&self.top));
        }
        self.nums.sort_unstable_by_key(|(key, _)| *key);
        let parents = write_parent_tree(document, std::mem::take(&mut self.nums));
        root.set("ParentTree", parents);
        root.set("ParentTreeNextKey", self.next_key);
        if !self.roles.is_empty() {
            let roles = std::mem::take(&mut self.roles);
            root.set("RoleMap", Dictionary::from_iter(roles));
        }
        if !self.classes.is_empty() {
            let classes = std::mem::take(&mut self.classes);
            root.set("ClassMap", Dictionary::from_iter(classes));
        }
        if !self.ids.is_empty() {
            let names = std::mem::take(&mut self.ids)
                .into_iter()
                .flat_map(|(id, element)| {
                    [
                        Object::String(id, StringFormat::Hexadecimal),
                        element.into(),
                    ]
                })
                .collect();
            let tree = Dictionary::from_iter([("Names", Object::Array(names))]);
            root.set("IDTree", document.add_object(tree));
        }
        if !self.namespaces.is_empty() {
            root.set("Namespaces", references(&self.namespaces));
        }
        document.objects.insert(self.root, Object::Dictionary(root));
        catalog.set("StructTreeRoot", self.root);
        if !self.destinations.is_empty() {
            let names = std::mem::take(&mut self.destinations)
                .into_iter()
                .flat_map(|(name, value)| [Object::string_literal(name), value])
                .collect();
            let tree = Dictionary::from_iter([("Names", Object::Array(names))]);
            let tree = document.add_object(tree);
            catalog.set("Names", Dictionary::from_iter([("Dests", tree)]));
        }
        self.write_outline(document, catalog);
        self.write_facts(document, catalog);
    }

    fn write_outline(&self, document: &mut Document<'a>, catalog: &mut Dictionary<'a>) {
        let (Some((first, _)), Some((_, last))) = (self.chains.first(), self.chains.last()) else {
            return;
        };
        for pair in self.chains.windows(2) {
            let ((_, before), (after, _)) = (pair[0], pair[1]);
            if let Ok(item) = document.get_dictionary_mut(before) {
                item.set("Next", after);
            }
            if let Ok(item) = document.get_dictionary_mut(after) {
                item.set("Prev", before);
            }
        }
        let outline = Dictionary::from_iter([
            ("Type", Object::name("Outlines")),
            ("First", Object::Reference(*first)),
            ("Last", Object::Reference(*last)),
            ("Count", Object::Integer(self.visible)),
        ]);
        document
            .objects
            .insert(self.outline, Object::Dictionary(outline));
        catalog.set("Outlines", self.outline);
    }

    fn write_facts(&self, document: &mut Document<'a>, catalog: &mut Dictionary<'a>) {
        let mut marked = Dictionary::from_iter([("Marked", Object::Boolean(!self.partial))]);
        if self.facts.iter().any(|facts| facts.suspects) {
            marked.set("Suspects", true);
        }
        catalog.set("MarkInfo", marked);
        if let Some(language) = &self.common_language {
            catalog.set("Lang", Object::string_literal(language.clone()));
        }
        if !self.partial && self.facts.iter().all(|facts| facts.display_title) {
            let shown = Dictionary::from_iter([("DisplayDocTitle", Object::Boolean(true))]);
            catalog.set("ViewerPreferences", shown);
        }
        let title = self.facts.iter().find_map(|facts| facts.title.as_deref());
        let identifier = self.facts.first().and_then(|facts| {
            let same = |other: &Facts| other.identifier == facts.identifier;
            (!self.partial && self.facts.iter().all(same))
                .then_some(&facts.identifier)?
                .as_ref()
        });
        if title.is_none() && identifier.is_none() {
            return;
        }
        let packet = accessibility_xmp(
            title,
            identifier.map(|(part, rev)| (part.as_str(), rev.as_deref())),
        );
        let header = Dictionary::from_iter([
            ("Type", Object::name("Metadata")),
            ("Subtype", Object::name("XML")),
        ]);
        let stream = document.add_object(Stream::new(header, packet));
        catalog.set("Metadata", stream);
    }
}

/// The name of a namespace that has no role map or schema of its own.
fn plain_namespace<'d>(document: &'d Document<'_>, id: ObjectId) -> Option<&'d [u8]> {
    let dict = document.get_dictionary(id).ok()?;
    if dict.has(b"RoleMapNS") || dict.has(b"Schema") {
        return None;
    }
    dict.get_deref(b"NS", document).ok()?.as_str().ok()
}

fn edit_element(edits: &SourceEdits, old_id: ObjectId, element: &mut Dictionary<'_>) {
    // The role map applies to types of the default namespace only.
    if !element.has(b"NS")
        && let Ok(Object::Name(role)) = element.get_mut(b"S")
        && let Some(fresh) = edits.renames.roles.get(role)
    {
        role.clone_from(fresh);
    }
    let rename_class = |class: &mut Object<'_>| {
        if let Object::Name(name) = class
            && let Some(fresh) = edits.renames.classes.get(name)
        {
            name.clone_from(fresh);
        }
    };
    if !edits.renames.classes.is_empty() {
        match element.get_mut(b"C") {
            Ok(Object::Array(items)) => items.iter_mut().for_each(rename_class),
            Ok(class) => rename_class(class),
            Err(_) => {}
        }
    }
    if let Ok(Object::String(id, _)) = element.get_mut(b"ID")
        && let Some(fresh) = edits.renames.ids.get(id)
    {
        id.clone_from(fresh);
    }
    if let Some(language) = &edits.top_language
        && edits.top.contains(&old_id)
        && !element.has(b"Lang")
    {
        element.set("Lang", Object::string_literal(language.clone()));
    }
}

/// Renames strings where they are used: element IDs in table `/Headers` and
/// structure destinations (`/SD`), destination names in `/Dest` and in the
/// `/D` of `GoTo` actions.
fn rename_uses(renames: &Renames, object: &mut Object<'_>) {
    if renames.ids.is_empty() && renames.destinations.is_empty() {
        return;
    }
    let rename = |names: &HashMap<Vec<u8>, Vec<u8>>, value: &mut Object<'_>| {
        if let Object::String(name, _) = value
            && let Some(fresh) = names.get(name)
        {
            name.clone_from(fresh);
        }
    };
    let mut pending = vec![object];
    // Every node is pushed once.
    while let Some(node) = pending.pop() {
        let dict = match node {
            Object::Array(items) => {
                pending.extend(items.iter_mut());
                continue;
            }
            Object::Dictionary(dict) => dict,
            Object::Stream(stream) => &mut stream.dict,
            _ => continue,
        };
        if let Ok(Object::Array(headers)) = dict.get_mut(b"Headers") {
            for header in headers {
                rename(&renames.ids, header);
            }
        }
        if let Ok(Object::Array(destination)) = dict.get_mut(b"SD")
            && let Some(target) = destination.first_mut()
        {
            rename(&renames.ids, target);
        }
        if let Ok(destination) = dict.get_mut(b"Dest") {
            rename(&renames.destinations, destination);
        }
        if matches!(dict.get(b"S"), Ok(Object::Name(action)) if action == b"GoTo")
            && let Ok(destination) = dict.get_mut(b"D")
        {
            rename(&renames.destinations, destination);
        }
        pending.extend(dict.iter_mut().map(|(_, value)| value));
    }
}

/// Adds a parent tree holding `entries`, which must be sorted by key, and
/// returns its id. Long trees are split into leaves.
pub fn write_parent_tree<'a>(
    document: &mut Document<'a>,
    entries: Vec<(i64, Object<'a>)>,
) -> ObjectId {
    debug_assert!(entries.is_sorted_by(|a, b| a.0 < b.0));
    let split = entries.len() > PARENT_TREE_LEAF_ENTRIES;
    let mut kids = Vec::with_capacity(entries.len() / PARENT_TREE_LEAF_ENTRIES + 1);
    let mut entries = entries.into_iter().peekable();
    // Every pass takes at least one entry, except the only pass of an empty tree.
    loop {
        let first = entries.peek().map_or(0, |(key, _)| *key);
        let mut last = first;
        let mut nums = Vec::new();
        for (key, value) in entries.by_ref().take(PARENT_TREE_LEAF_ENTRIES) {
            last = key;
            nums.push(Object::Integer(key));
            nums.push(value);
        }
        let mut leaf = Dictionary::from_iter([("Nums", Object::Array(nums))]);
        if !split {
            return document.add_object(leaf);
        }
        leaf.set("Limits", Object::Array(vec![first.into(), last.into()]));
        kids.push(Object::Reference(document.add_object(leaf)));
        if entries.peek().is_none() {
            break;
        }
    }
    document.add_object(Dictionary::from_iter([("Kids", Object::Array(kids))]))
}

/// An XMP packet with a title and a PDF/UA identifier (`part`, `rev`).
#[must_use]
pub fn accessibility_xmp(title: Option<&str>, identifier: Option<(&str, Option<&str>)>) -> Vec<u8> {
    let mut body = String::new();
    if let Some(title) = title {
        body.push_str("   <dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">");
        body.push_str(&xml_escape(title));
        body.push_str("</rdf:li></rdf:Alt></dc:title>\n");
    }
    if let Some((part, revision)) = identifier {
        for (tag, value) in [("part", Some(part)), ("rev", revision)] {
            if let Some(value) = value {
                let value = xml_escape(value);
                let _ = writeln!(body, "   <pdfuaid:{tag}>{value}</pdfuaid:{tag}>");
            }
        }
    }
    format!(
        "<?xpacket begin=\"\u{FEFF}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
 <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n\
  <rdf:Description rdf:about=\"\"\n\
    xmlns:dc=\"{DC_NAMESPACE}\"\n\
    xmlns:pdfuaid=\"{PDFUA_ID_NAMESPACE}\">\n\
{body}  </rdf:Description>\n\
 </rdf:RDF>\n\
</x:xmpmeta>\n\
<?xpacket end=\"w\"?>"
    )
    .into_bytes()
}
