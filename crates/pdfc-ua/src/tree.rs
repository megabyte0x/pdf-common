//! Reading the structure tree (ISO 32000-2 §14.7).

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use pdfc_core::{Dictionary, Document, Object, ObjectId};
use pdfc_ops::structure::{
    PDF2_NAMESPACE, STRUCTURE_DEPTH_MAX, STRUCTURE_ELEMENTS_MAX, STRUCTURE_KIDS_MAX,
};

use crate::kind::Kind;

/// Longest chain of role mappings that is followed.
pub const ROLE_CHAIN_MAX: usize = 64;
/// Most attribute objects and classes read for one element.
pub const ELEMENT_ATTRIBUTES_MAX: usize = 256;
/// Most nodes read from the parent tree.
pub const PARENT_TREE_NODES_MAX: usize = 1 << 20;
/// Deepest parent tree nesting read.
const PARENT_TREE_DEPTH_MAX: usize = 64;

/// Namespace name of the PDF 1.7 standard structure types.
const PDF_17_NAMESPACE: &[u8] = b"http://iso.org/pdf/ssn";
const MATHML_NAMESPACE: &[u8] = b"http://www.w3.org/1998/Math/MathML";

/// Why a structure tree could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeError {
    /// The document has no structure tree.
    Untagged,
    /// A resource limit was exceeded.
    Limit(&'static str),
    /// An element is reached twice, so the structure is not a tree.
    NotATree,
}

impl std::fmt::Display for TreeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Untagged => f.write_str("the document has no structure tree"),
            Self::Limit(what) => write!(f, "limit exceeded: {what}"),
            Self::NotATree => f.write_str("a structure element is reached twice"),
        }
    }
}

impl std::error::Error for TreeError {}

/// One entry of an element's `/K`, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kid {
    /// Another element, by its position in [`StructureTree::elements`].
    Element(u32),
    /// Marked content of a page or form.
    Content {
        /// The marked-content identifier.
        mcid: i64,
        /// The page object, when one is given.
        page: Option<ObjectId>,
        /// The form or appearance stream, when the content is not in the
        /// page's own stream.
        stream: Option<ObjectId>,
    },
    /// An annotation or `XObject` as a whole.
    Object {
        /// The annotation or `XObject`.
        object: ObjectId,
        /// The page object, when one is given.
        page: Option<ObjectId>,
    },
}

/// What following the role maps gave.
#[derive(Clone, Copy, Debug, Default)]
#[allow(clippy::struct_excessive_bools)] // independent facts
pub(crate) struct Role {
    pub(crate) kind: Option<Kind>,
    pub(crate) level: u32,
    /// The type ends in the PDF 2.0 namespace.
    pub(crate) pdf_2: bool,
    pub(crate) circular: bool,
    pub(crate) remapped: bool,
    /// A standard type that is mapped to one that is not.
    pub(crate) mapped_away: bool,
    pub(crate) same_namespace: bool,
}

/// A role, and where a role map leads from the standard type it ends in.
struct Followed<'a> {
    of: Role,
    next: Option<(Option<ObjectId>, &'a [u8])>,
}

impl From<Role> for Followed<'_> {
    fn from(of: Role) -> Self {
        Self { of, next: None }
    }
}

/// One structure element.
#[derive(Clone, Debug)]
pub struct Element<'a> {
    /// The object, unless the element is written inside its parent.
    pub id: Option<ObjectId>,
    /// The element's dictionary, for entries this type has no field for.
    pub dict: &'a Dictionary<'a>,
    /// Position of the parent element; `None` directly under the root.
    pub parent: Option<u32>,
    /// The type as written, before role mapping.
    pub name: &'a [u8],
    /// The page of the element or of its closest ancestor that names one.
    pub page: Option<ObjectId>,
    pub(crate) role: Role,
    kids: Range<u32>,
}

impl Element<'_> {
    /// The standard type after role mapping, or `None` when the type maps
    /// to none.
    #[must_use]
    pub fn kind(&self) -> Option<Kind> {
        self.role.kind
    }

    /// The level of an `H1`, `H2` ... element.
    #[must_use]
    pub fn heading_level(&self) -> Option<u32> {
        (self.role.kind == Some(Kind::Heading)).then_some(self.role.level)
    }
}

/// The structure elements of a document, parents before their kids.
#[derive(Debug)]
pub struct StructureTree<'a> {
    document: &'a Document<'a>,
    root: Option<&'a Dictionary<'a>>,
    elements: Vec<Element<'a>>,
    kids: Vec<Kid>,
    top: Range<u32>,
    by_id: HashMap<ObjectId, u32>,
}

/// An element waiting to be visited.
struct Pending<'a> {
    id: Option<ObjectId>,
    dict: &'a Dictionary<'a>,
    parent: Option<u32>,
    page: Option<ObjectId>,
    /// Entry of the kid list that points here.
    slot: usize,
    depth: usize,
}

struct Roles<'a> {
    document: &'a Document<'a>,
    map: Option<&'a Dictionary<'a>>,
    seen: HashMap<(Option<ObjectId>, &'a [u8]), Role>,
}

/// The namespaces that matter for role mapping.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Space {
    Pdf17,
    Pdf2,
    MathMl,
    Other,
}

impl<'a> Roles<'a> {
    fn namespace(&self, id: Option<ObjectId>) -> (Space, Option<&'a Dictionary<'a>>) {
        let Some(id) = id else {
            return (Space::Pdf17, None);
        };
        let Ok(dict) = self.document.get_dictionary(id) else {
            return (Space::Other, None);
        };
        let name = dict
            .get_deref(b"NS", self.document)
            .and_then(Object::as_str)
            .unwrap_or_default();
        let space = if name == PDF2_NAMESPACE.as_bytes() {
            Space::Pdf2
        } else if name == PDF_17_NAMESPACE {
            Space::Pdf17
        } else if name == MATHML_NAMESPACE {
            Space::MathMl
        } else {
            Space::Other
        };
        (space, Some(dict))
    }

    fn resolve(&mut self, namespace: Option<ObjectId>, name: &'a [u8]) -> Role {
        if let Some(&role) = self.seen.get(&(namespace, name)) {
            return role;
        }
        let role = self.follow(namespace, name);
        self.seen.insert((namespace, name), role);
        role
    }

    fn follow(&self, namespace: Option<ObjectId>, name: &'a [u8]) -> Role {
        let role = self.follow_from(namespace, name);
        let Some((space, target)) = role.next else {
            return role.of;
        };
        Role {
            circular: self.goes_in_a_circle(namespace, name),
            mapped_away: self.follow_from(space, target).of.kind.is_none(),
            ..role.of
        }
    }

    /// Whether the mappings from a type come back to one of them, also
    /// behind a standard type.
    fn goes_in_a_circle(&self, namespace: Option<ObjectId>, name: &'a [u8]) -> bool {
        let mut chain = vec![(namespace, name)];
        for _ in 0..ROLE_CHAIN_MAX {
            let (namespace, name) = chain[chain.len() - 1];
            let (_, dict) = self.namespace(namespace);
            let Some(target) = self
                .mapping(namespace, dict, name)
                .and_then(|next| self.target(next))
            else {
                return false;
            };
            if chain.contains(&target) {
                return true;
            }
            chain.push(target);
        }
        false
    }

    /// What the role map in force maps a type to.
    fn mapping(
        &self,
        namespace: Option<ObjectId>,
        dict: Option<&'a Dictionary<'a>>,
        name: &[u8],
    ) -> Option<&'a Object<'a>> {
        match dict {
            None if namespace.is_none() => self.map?.get_deref(name, self.document).ok(),
            None => None,
            Some(dict) => dict
                .get_deref(b"RoleMapNS", self.document)
                .and_then(Object::as_dict)
                .and_then(|map| map.get_deref(name, self.document))
                .ok(),
        }
    }

    /// Follows the role maps up to the first standard type.
    fn follow_from(&self, namespace: Option<ObjectId>, name: &'a [u8]) -> Followed<'a> {
        let mut role = Role::default();
        let (mut namespace, mut name) = (namespace, name);
        let mut chain: Vec<(Option<ObjectId>, &[u8])> = Vec::new();
        for _ in 0..ROLE_CHAIN_MAX {
            let (space, dict) = self.namespace(namespace);
            let standard = match space {
                Space::Pdf17 => Kind::pdf_17(name),
                Space::Pdf2 => Kind::pdf_2(name),
                Space::MathMl => Some((Kind::Math, 0)),
                Space::Other => None,
            };
            let next = self.mapping(namespace, dict, name);
            if let Some((kind, level)) = standard {
                role.kind = Some(kind);
                role.level = level;
                role.pdf_2 = space == Space::Pdf2;
                let next = next.filter(|_| space != Space::MathMl);
                let target = next.and_then(|next| self.target(next));
                role.remapped = next.is_some() && target != Some((namespace, name));
                return Followed {
                    of: role,
                    next: target,
                };
            }
            let Some(next) = next else {
                return role.into();
            };
            chain.push((namespace, name));
            let Some(target) = self.target(next) else {
                return role.into();
            };
            role.same_namespace |= namespace.is_some() && target.0 == namespace;
            if chain.contains(&target) {
                role.circular = true;
                return role.into();
            }
            (namespace, name) = target;
        }
        role.into()
    }

    /// The type an entry of a role map names, with its namespace.
    fn target(&self, entry: &'a Object<'a>) -> Option<(Option<ObjectId>, &'a [u8])> {
        match entry {
            Object::Name(target) => Some((None, target.as_slice())),
            Object::Array(pair) => {
                let target = self.document.dereference(pair.first()?).as_name().ok()?;
                Some((Some(pair.get(1)?.as_reference().ok()?), target))
            }
            _ => None,
        }
    }
}

impl<'a> StructureTree<'a> {
    /// Reads the tree of `document`.
    ///
    /// # Errors
    /// [`TreeError::Untagged`] without a structure tree,
    /// [`TreeError::NotATree`] when an element is reached twice, and
    /// [`TreeError::Limit`] when a limit of this module or of
    /// [`pdfc_ops::structure`] is exceeded.
    pub fn read(document: &'a Document<'a>) -> Result<Self, TreeError> {
        Self::read_with(document, true)
    }

    /// As [`StructureTree::read`]; without `namespaces`, types are read as
    /// PDF 1.7 does, which has none.
    pub(crate) fn read_with(
        document: &'a Document<'a>,
        namespaces: bool,
    ) -> Result<Self, TreeError> {
        let root = document
            .catalog()
            .and_then(|catalog| catalog.get_deref(b"StructTreeRoot", document))
            .and_then(Object::as_dict)
            .map_err(|_| TreeError::Untagged)?;
        let mut tree = Self::empty(document);
        tree.root = Some(root);
        let mut roles = Roles {
            document,
            map: root
                .get_deref(b"RoleMap", document)
                .and_then(Object::as_dict)
                .ok(),
            seen: HashMap::new(),
        };
        let mut pending = Vec::new();
        tree.top = tree.list_kids(root, None, None, 0, &mut pending)?;
        while let Some(next) = pending.pop() {
            let index = tree.elements.len() as u32;
            if tree.elements.len() == STRUCTURE_ELEMENTS_MAX {
                return Err(TreeError::Limit("structure elements"));
            }
            if next.depth > STRUCTURE_DEPTH_MAX {
                return Err(TreeError::Limit("structure element depth"));
            }
            if let Some(id) = next.id
                && tree.by_id.insert(id, index).is_some()
            {
                return Err(TreeError::NotATree);
            }
            tree.kids[next.slot] = Kid::Element(index);
            let name = next
                .dict
                .get_deref(b"S", document)
                .and_then(Object::as_name)
                .unwrap_or_default();
            let page = next
                .dict
                .get(b"Pg")
                .and_then(Object::as_reference)
                .ok()
                .or(next.page);
            let namespace = next
                .dict
                .get(b"NS")
                .and_then(Object::as_reference)
                .ok()
                .filter(|_| namespaces);
            let kids = tree.list_kids(next.dict, Some(index), page, next.depth, &mut pending)?;
            tree.elements.push(Element {
                id: next.id,
                dict: next.dict,
                parent: next.parent,
                name,
                page,
                role: roles.resolve(namespace, name),
                kids,
            });
        }
        Ok(tree)
    }

    /// A tree without elements.
    pub(crate) fn empty(document: &'a Document<'a>) -> Self {
        Self {
            document,
            root: None,
            elements: Vec::new(),
            kids: Vec::new(),
            top: 0..0,
            by_id: HashMap::new(),
        }
    }

    /// Appends the entries of `/K` to the kid list and queues the elements
    /// among them so that they are visited in order.
    fn list_kids(
        &mut self,
        dict: &'a Dictionary<'a>,
        parent: Option<u32>,
        page: Option<ObjectId>,
        depth: usize,
        pending: &mut Vec<Pending<'a>>,
    ) -> Result<Range<u32>, TreeError> {
        let start = self.kids.len();
        let queued = pending.len();
        let entries: &'a [Object<'a>] = match dict.get(b"K") {
            Ok(value) => match self.document.dereference(value) {
                Object::Array(items) => items,
                _ => std::slice::from_ref(value),
            },
            Err(_) => &[],
        };
        for entry in entries {
            if self.kids.len() == STRUCTURE_KIDS_MAX {
                return Err(TreeError::Limit("structure element kids"));
            }
            let kid = match self.document.dereference(entry) {
                Object::Integer(mcid) => Kid::Content {
                    mcid: *mcid,
                    page,
                    stream: None,
                },
                Object::Dictionary(kid) => {
                    let page = kid.get(b"Pg").and_then(Object::as_reference).ok().or(page);
                    let is_content = kid.has(b"MCID") || kid.has(b"Obj");
                    if kid.has(b"S") || kid.has(b"K") && !is_content {
                        pending.push(Pending {
                            id: entry.as_reference().ok(),
                            dict: kid,
                            parent,
                            page,
                            slot: self.kids.len(),
                            depth: depth + 1,
                        });
                        Kid::Element(u32::MAX)
                    } else if let Ok(mcid) = kid.get(b"MCID").and_then(Object::as_i64) {
                        Kid::Content {
                            mcid,
                            page,
                            stream: kid.get(b"Stm").and_then(Object::as_reference).ok(),
                        }
                    } else if let Ok(object) = kid.get(b"Obj").and_then(Object::as_reference) {
                        Kid::Object { object, page }
                    } else {
                        continue;
                    }
                }
                _ => continue,
            };
            self.kids.push(kid);
        }
        pending[queued..].reverse();
        Ok(start as u32..self.kids.len() as u32)
    }

    /// The elements in document order.
    #[must_use]
    pub fn elements(&self) -> &[Element<'a>] {
        &self.elements
    }

    /// The kids of `element`, which must come from this tree.
    #[must_use]
    pub fn kids(&self, element: &Element<'_>) -> &[Kid] {
        self.kids
            .get(element.kids.start as usize..element.kids.end as usize)
            .unwrap_or_default()
    }

    /// The kids of the structure tree root.
    #[must_use]
    pub fn top(&self) -> &[Kid] {
        &self.kids[self.top.start as usize..self.top.end as usize]
    }

    /// The element stored as object `id`.
    #[must_use]
    pub fn find(&self, id: ObjectId) -> Option<&Element<'a>> {
        self.position(id).map(|index| &self.elements[index])
    }

    pub(crate) fn position(&self, id: ObjectId) -> Option<usize> {
        self.by_id.get(&id).map(|&index| index as usize)
    }

    pub(crate) fn root(&self) -> Option<&'a Dictionary<'a>> {
        self.root
    }

    /// The elements among `kids`.
    pub(crate) fn elements_of<'s>(
        &'s self,
        kids: &'s [Kid],
    ) -> impl DoubleEndedIterator<Item = &'s Element<'a>> + use<'s, 'a> {
        kids.iter().filter_map(|kid| match kid {
            Kid::Element(index) => self.elements.get(*index as usize),
            _ => None,
        })
    }

    pub(crate) fn parent(&self, element: &Element<'_>) -> Option<&Element<'a>> {
        self.elements.get(element.parent? as usize)
    }

    /// The value of attribute `key` with owner `owner`: from `/A`, where
    /// later objects win, then from the classes of `/C`.
    #[must_use]
    pub fn attribute(
        &self,
        element: &Element<'a>,
        owner: &[u8],
        key: &[u8],
    ) -> Option<&'a Object<'a>> {
        if let Ok(value) = element.dict.get_deref(b"A", self.document)
            && let Some(found) = self.attribute_in(value, owner, key)
        {
            return Some(found);
        }
        let classes = element.dict.get_deref(b"C", self.document).ok()?;
        let map = self
            .root?
            .get_deref(b"ClassMap", self.document)
            .and_then(Object::as_dict)
            .ok()?;
        let in_class = |name: &Object<'_>| {
            let value = map.get_deref(name.as_name().ok()?, self.document).ok()?;
            self.attribute_in(value, owner, key)
        };
        match classes {
            Object::Array(names) => names
                .iter()
                .take(ELEMENT_ATTRIBUTES_MAX)
                .filter_map(in_class)
                .next_back(),
            name => in_class(name),
        }
    }

    fn attribute_in(
        &self,
        value: &'a Object<'a>,
        owner: &[u8],
        key: &[u8],
    ) -> Option<&'a Object<'a>> {
        let one = |object: &'a Object<'a>| {
            let dict = match self.document.dereference(object) {
                Object::Dictionary(dict) => dict,
                Object::Stream(stream) => &stream.dict,
                _ => return None,
            };
            let owned = dict
                .get_deref(b"O", self.document)
                .and_then(Object::as_name)
                .is_ok_and(|name| name == owner);
            if !owned {
                return None;
            }
            dict.get_deref(key, self.document).ok()
        };
        match value {
            Object::Array(items) => items
                .iter()
                .take(ELEMENT_ATTRIBUTES_MAX)
                .filter_map(one)
                .next_back(),
            single => one(single),
        }
    }
}

/// The parent tree: from `/StructParents` and `/StructParent` numbers to
/// elements.
#[derive(Debug, Default)]
pub(crate) struct ParentTree<'a> {
    entries: Vec<(i64, &'a Object<'a>)>,
}

impl<'a> ParentTree<'a> {
    pub(crate) fn read(
        document: &'a Document<'a>,
        root: &'a Dictionary<'a>,
    ) -> Result<Self, TreeError> {
        let mut tree = Self::default();
        let Ok(top) = root
            .get_deref(b"ParentTree", document)
            .and_then(Object::as_dict)
        else {
            return Ok(tree);
        };
        let mut pending = vec![(top, 0)];
        let mut nodes = 0usize;
        let mut seen = HashSet::new();
        while let Some((node, depth)) = pending.pop() {
            nodes += 1;
            if nodes > PARENT_TREE_NODES_MAX || depth > PARENT_TREE_DEPTH_MAX {
                return Err(TreeError::Limit("parent tree nodes"));
            }
            if let Ok(numbers) = node.get_deref(b"Nums", document).and_then(Object::as_array) {
                for pair in numbers.as_chunks::<2>().0 {
                    if tree.entries.len() == STRUCTURE_KIDS_MAX {
                        return Err(TreeError::Limit("parent tree entries"));
                    }
                    if let Ok(key) = document.dereference(&pair[0]).as_i64() {
                        tree.entries.push((key, &pair[1]));
                    }
                }
            }
            if let Ok(kids) = node.get_deref(b"Kids", document).and_then(Object::as_array) {
                for kid in kids {
                    // Some writers put the nodes in place, where only a
                    // reference is allowed. Those can't form a loop.
                    let is_new = kid.as_reference().map_or(true, |id| seen.insert(id));
                    if is_new && let Ok(dict) = document.dereference(kid).as_dict() {
                        pending.push((dict, depth + 1));
                    }
                }
            }
        }
        tree.entries.sort_by_key(|entry| entry.0);
        Ok(tree)
    }

    pub(crate) fn get(&self, key: i64) -> Option<&'a Object<'a>> {
        let at = self
            .entries
            .binary_search_by_key(&key, |entry| entry.0)
            .ok()?;
        Some(self.entries[at].1)
    }
}
