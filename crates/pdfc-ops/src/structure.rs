//! Carrying tags (ISO 32000-2 §14.7, §14.8) through merges and page
//! extraction.
//!
//! `SourceStructure` holds the structure tree, parent tree, role and class
//! maps and namespaces of one input. It is read here for whole documents;
//! `crate::tag_index` makes one for some of the pages, with the bookmarks
//! and named destinations that lead there. `StructureOutput` combines them:
//! parent-tree keys are renumbered, clashing element IDs, roles and classes
//! are renamed, and equal namespaces are shared. Inputs without tags never
//! reach this module.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;

use pdfc_core::{Dictionary, Document, IdMap, IdSet, IdState, Object, ObjectId, StringFormat};

use crate::merge::MergeError;
use crate::metadata::xml_escape;
use crate::nametree::read_number_tree;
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
pub(crate) const DC_NAMESPACE: &str = "http://purl.org/dc/elements/1.1/";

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

/// Document facts that the combined catalog and metadata depend on.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Facts {
    language: Option<Vec<u8>>,
    suspects: bool,
    /// `pdfuaid:part` and `pdfuaid:rev`, for whole documents only.
    identifier: Option<(String, Option<String>)>,
}

/// Bookmarks of one input.
#[derive(Clone, Debug, Default)]
pub(crate) struct SourceOutline {
    pub(crate) root: Option<ObjectId>,
    pub(crate) first: Option<ObjectId>,
    pub(crate) last: Option<ObjectId>,
    /// Bookmarks shown when the document opens.
    pub(crate) visible: i64,
}

/// The tags of one input, of the whole document or of some of its pages.
#[derive(Clone, Debug)]
pub(crate) struct SourceStructure<'a> {
    pub(crate) root: ObjectId,
    /// Kept elements without a parent element.
    pub(crate) top: Vec<ObjectId>,
    /// Kept structure elements in document order.
    pub(crate) kept: Vec<ObjectId>,
    pub(crate) ids: Vec<(Vec<u8>, ObjectId)>,
    pub(crate) parents: BTreeMap<i64, Object<'a>>,
    pub(crate) roles: Vec<(Vec<u8>, Object<'a>)>,
    pub(crate) classes: Vec<(Vec<u8>, Object<'a>)>,
    pub(crate) namespaces: Vec<ObjectId>,
    /// Pronunciation lexicons and files associated with the whole tree, as
    /// file specifications (`ROOT_FILES`).
    pub(crate) files: [Vec<Object<'a>>; 2],
    /// Bookmarks and named destinations, only for a page selection: those
    /// of a whole document are carried by `crate::level`.
    pub(crate) outline: SourceOutline,
    pub(crate) destinations: Vec<(Vec<u8>, Object<'a>)>,
    pub(crate) facts: Facts,
}

/// `true` when the catalog declares a structure tree.
pub(crate) fn is_tagged(document: &Document<'_>) -> bool {
    document
        .catalog()
        .is_ok_and(|catalog| catalog.has(b"StructTreeRoot"))
}

/// One element of the walk; parents always precede their kids.
#[derive(Debug)]
pub(crate) struct Node {
    pub(crate) id: ObjectId,
    pub(crate) parent: Option<usize>,
    /// Place in the `/K` of the parent or of the tree root.
    pub(crate) position: usize,
    /// Page used by kids that name none.
    pub(crate) page: Option<ObjectId>,
    depth: usize,
}

/// What one entry of `/K` is.
pub(crate) enum Kid {
    Element(ObjectId),
    /// Marked content or an object, on this page.
    Content(Option<ObjectId>),
    Nothing,
}

pub(crate) fn classify_kid(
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
pub(crate) fn kids_of<'s, 'a>(
    document: &'s Document<'a>,
    dict: &'s Dictionary<'a>,
) -> &'s [Object<'a>] {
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

/// The lists of file specifications that a tree root can hold.
const ROOT_FILES: [&[u8]; 2] = [b"PronunciationLexicon", b"AF"];

fn read_list<'a>(document: &Document<'a>, root: &Dictionary<'a>, key: &[u8]) -> Vec<Object<'a>> {
    let items = root.get_deref(key, document).and_then(Object::as_array);
    items.cloned().unwrap_or_default()
}

/// The structure tree root of a tagged document, with its id.
pub(crate) fn tree_root<'s, 'a>(
    document: &'s Document<'a>,
) -> Result<(ObjectId, &'s Dictionary<'a>), MergeError> {
    let root = document
        .catalog()
        .map_err(MergeError::from)?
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
    Ok((root, tree))
}

/// The `/ID` of an element.
pub(crate) fn element_id(document: &Document<'_>, dict: &Dictionary<'_>) -> Option<Vec<u8>> {
    let id = dict.get_deref(b"ID", document).ok()?.as_str().ok()?;
    Some(id.to_vec())
}

impl<'a> SourceStructure<'a> {
    /// The catalog language of the input.
    pub(crate) fn language(&self) -> Option<Vec<u8>> {
        self.facts.language.clone()
    }

    /// The parts that don't depend on the choice of pages. `whole` says
    /// that all of the document is kept.
    pub(crate) fn base(
        document: &Document<'a>,
        root: ObjectId,
        tree: &Dictionary<'a>,
        whole: bool,
    ) -> Result<Self, MergeError> {
        let catalog = document.catalog().map_err(MergeError::from)?;
        let namespaces = tree
            .get_deref(b"Namespaces", document)
            .and_then(Object::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_reference().ok())
                    .collect()
            })
            .unwrap_or_default();
        Ok(Self {
            root,
            top: Vec::new(),
            kept: Vec::new(),
            ids: Vec::new(),
            parents: BTreeMap::new(),
            roles: read_entries(document, tree, b"RoleMap"),
            classes: read_entries(document, tree, b"ClassMap"),
            namespaces,
            files: ROOT_FILES.map(|key| read_list(document, tree, key)),
            outline: SourceOutline::default(),
            destinations: Vec::new(),
            facts: read_facts(document, catalog, whole),
        })
    }

    /// Reads all tags of `document`.
    pub(crate) fn read(document: &Document<'a>) -> Result<Self, MergeError> {
        let (root, tree) = tree_root(document)?;
        let (nodes, _) = walk_elements(document, tree, false, |_, _, _| {})?;
        let mut source = Self::base(document, root, tree, true)?;
        source.kept.reserve(nodes.len());
        for node in &nodes {
            source.kept.push(node.id);
            if node.parent.is_none() {
                source.top.push(node.id);
            }
            let dict = document.get_dictionary(node.id).ok();
            if let Some(id) = dict.and_then(|dict| element_id(document, dict)) {
                source.ids.push((id, node.id));
            }
        }
        if let Ok(parents) = tree.get(b"ParentTree") {
            for (key, value) in read_number_tree(document, parents) {
                source.parents.entry(key).or_insert(value);
            }
        }
        Ok(source)
    }

    /// Values outside the kept elements whose references must be copied.
    pub(crate) fn extra_values(&self) -> impl Iterator<Item = &Object<'a>> {
        self.parents
            .values()
            .chain(self.classes.iter().map(|(_, value)| value))
            .chain(self.destinations.iter().map(|(_, value)| value))
            .chain(self.files.iter().flatten())
    }

    /// Objects reachable only from the structure tree root or the catalog.
    pub(crate) fn extra_roots(&self) -> impl Iterator<Item = ObjectId> {
        self.kept
            .iter()
            .chain(&self.namespaces)
            .chain(&self.outline.first)
            .copied()
    }
}

/// Lists the elements under the root, parents before kids and each element
/// followed by all it contains. `on_content` gets each piece of content: the
/// index of its element, its place in `/K` and its page. Returns the
/// elements and their indices by id.
///
/// An element that is listed again (twice under one parent, or under a
/// second one) counts where it is found first. One inside itself is an error
/// unless `cut_loops` is set.
pub(crate) fn walk_elements(
    document: &Document<'_>,
    tree: &Dictionary<'_>,
    cut_loops: bool,
    mut on_content: impl FnMut(usize, usize, Option<ObjectId>),
) -> Result<(Vec<Node>, IdMap<usize>), MergeError> {
    let mut nodes: Vec<Node> = Vec::new();
    let mut index_of: IdMap<usize> =
        IdMap::with_capacity_and_hasher(document.objects.len(), IdState::default());
    let mut stack: Vec<(ObjectId, Option<usize>, usize)> = Vec::new();
    for (position, kid) in kids_of(document, tree).iter().enumerate().rev() {
        if let Kid::Element(id) = classify_kid(document, kid, None)? {
            stack.push((id, None, position));
        }
    }
    let mut kids_left = STRUCTURE_KIDS_MAX;
    // Every pass takes one entry of a `/K`, whose number is limited.
    while let Some((id, parent, position)) = stack.pop() {
        let index = nodes.len();
        let Entry::Vacant(slot) = index_of.entry(id) else {
            let mut ancestor = parent.filter(|_| !cut_loops);
            // The chain of parents is at most `STRUCTURE_DEPTH_MAX` long.
            while let Some(index) = ancestor {
                if nodes[index].id == id {
                    return Err(MergeError::Invalid(
                        "a structure element contains itself".to_string(),
                    ));
                }
                ancestor = nodes[index].parent;
            }
            continue;
        };
        slot.insert(index);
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
        let kids = kids_of(document, dict);
        kids_left = kids_left
            .checked_sub(kids.len())
            .ok_or_else(|| unsupported("the structure tree exceeds the merger's limits"))?;
        for (position, kid) in kids.iter().enumerate().rev() {
            match classify_kid(document, kid, page)? {
                Kid::Element(child) => stack.push((child, Some(index), position)),
                Kid::Content(on) => on_content(index, position, on),
                Kid::Nothing => {}
            }
        }
        nodes.push(Node {
            id,
            parent,
            position,
            page,
            depth,
        });
    }
    debug_assert_eq!(nodes.len(), index_of.len());
    Ok((nodes, index_of))
}

/// The language that `catalog` declares for `document`.
pub(crate) fn catalog_language(
    document: &Document<'_>,
    catalog: &Dictionary<'_>,
) -> Option<Vec<u8>> {
    catalog
        .get_deref(b"Lang", document)
        .and_then(Object::as_str)
        .ok()
        .filter(|language| !language.is_empty())
        .map(<[u8]>::to_vec)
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
        language: catalog_language(document, catalog),
        suspects: flag(b"MarkInfo", b"Suspects"),
        ..Facts::default()
    };
    if !whole {
        return facts;
    }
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
    facts.identifier =
        find(PDFUA_ID_NAMESPACE, "part").map(|part| (part, find(PDFUA_ID_NAMESPACE, "rev")));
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
    elements: IdSet,
    top: IdSet,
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
    /// The parent tree. A long tagged document has a list with every tag
    /// of every page here, which waits until all inputs are merged, so
    /// each value is held in PDF syntax: a fraction of the size of an
    /// array of [`Object`]s.
    nums: Vec<(i64, Box<[u8]>)>,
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
    /// The lists of `ROOT_FILES`, those of every input in turn.
    files: [Vec<Object<'a>>; 2],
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
            files: [Vec::new(), Vec::new()],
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
        document: &Document<'_>,
        source: &SourceStructure<'_>,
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
        document: &Document<'_>,
        source: &SourceStructure<'_>,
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
            let entry = self.roles.entry(name.clone());
            entry.or_insert_with(|| target.into_owned());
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
    fn rename_roles(&self, source: &SourceStructure<'_>, renames: &mut Renames) {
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
        source: &SourceStructure<'_>,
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
    pub(crate) fn edit(edits: &mut SourceEdits, old_id: ObjectId, copy: &mut Object<'_>) {
        Self::renumber(edits, copy);
        if edits.elements.contains(&old_id)
            && let Object::Dictionary(element) = copy
        {
            edit_element(edits, old_id, element);
        }
        rename_uses(&edits.renames, copy);
    }

    /// Moves `/StructParent` and `/StructParents` to unused keys.
    fn renumber<'s>(edits: &mut SourceEdits, copy: &mut Object<'s>) {
        let mut shift = |dict: &mut Dictionary<'s>| {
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
        let mut shift_items = |items: &mut Vec<Object<'s>>| {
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
        source: SourceStructure<'_>,
        edits: &SourceEdits,
        remap: impl Fn(&mut Object<'_>),
    ) {
        let mut parents = source.parents;
        for old in &edits.used {
            if let (Some(&key), Some(value)) = (edits.keys.get(old), parents.remove(old)) {
                let mut value = value.into_owned();
                remap(&mut value);
                self.nums.push((key, value.to_bytes().into()));
            }
        }
        for (name, value) in source.classes {
            let mut value = value.into_owned();
            let name = edits.renames.classes.get(&name).cloned().unwrap_or(name);
            if !has_reference(&value) {
                self.plain_classes.insert(name.clone(), value.clone());
            }
            remap(&mut value);
            rename_uses(&edits.renames, &mut value);
            self.classes.insert(name, value);
        }
        for (own, files) in self.files.iter_mut().zip(source.files) {
            for file in files {
                let mut file = file.into_owned();
                remap(&mut file);
                own.push(file);
            }
        }
        for (name, value) in source.destinations {
            let mut value = value.into_owned();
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
        // What `to_bytes` wrote always reads back.
        let entries = std::mem::take(&mut self.nums).into_iter();
        let entries = entries.map(|(key, value)| {
            let value = Object::parse(&value).unwrap_or(Object::Null);
            (key, value)
        });
        let parents = write_parent_entries(document, entries);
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
        for (key, files) in ROOT_FILES.into_iter().zip(std::mem::take(&mut self.files)) {
            if !files.is_empty() {
                root.set(key, Object::Array(files));
            }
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
        self.write_facts(catalog);
    }

    /// The first and last bookmark of the input added last, if it has any
    /// (else of an earlier one). They are chained by
    /// [`StructureOutput::write`], so they must still be in the output
    /// document then.
    pub(crate) fn last_chain_ends(&self) -> impl Iterator<Item = ObjectId> {
        let last = self.chains.last();
        last.into_iter().flat_map(|&(first, last)| [first, last])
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

    fn write_facts(&self, catalog: &mut Dictionary<'a>) {
        let mut marked = Dictionary::from_iter([("Marked", Object::Boolean(!self.partial))]);
        if self.facts.iter().any(|facts| facts.suspects) {
            marked.set("Suspects", true);
        }
        catalog.set("MarkInfo", marked);
        if let Some(language) = &self.common_language {
            catalog.set("Lang", Object::string_literal(language.clone()));
        }
    }

    /// The part and revision of PDF/UA that the output may claim: the one
    /// that every input states, when nothing in the output is untagged.
    pub(crate) fn identifier(&self) -> Option<(String, Option<String>)> {
        let first = self.facts.first()?;
        let same = |other: &Facts| other.identifier == first.identifier;
        let holds = !self.partial && self.facts.iter().all(same);
        holds.then(|| first.identifier.clone()).flatten()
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

/// Renames strings where they are used: element IDs in table `/Headers`, in
/// lists that go on (`/ContinuedFrom`) and in structure destinations (`/SD`), destination names in `/Dest` and in the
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
        if let Ok(before) = dict.get_mut(b"ContinuedFrom") {
            rename(&renames.ids, before);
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
    write_parent_entries(document, entries.into_iter())
}

/// As [`write_parent_tree`], for entries made one at a time.
fn write_parent_entries<'a>(
    document: &mut Document<'a>,
    entries: impl ExactSizeIterator<Item = (i64, Object<'a>)>,
) -> ObjectId {
    let split = entries.len() > PARENT_TREE_LEAF_ENTRIES;
    let mut kids = Vec::with_capacity(entries.len() / PARENT_TREE_LEAF_ENTRIES + 1);
    let mut entries = entries.peekable();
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
