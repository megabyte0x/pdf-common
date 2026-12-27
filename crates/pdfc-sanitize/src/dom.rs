//! An arena DOM: nodes live in one vector and refer to each other by
//! index, so building, moving and walking never recurse and never touch
//! reference counts. Detached nodes stay in the arena until the document is
//! dropped.

use crate::atoms::{Interner, Name};

/// Index of a node in its [`Dom`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub(crate) u32);

impl NodeId {
    /// The document node, the root of every [`Dom`].
    pub const DOCUMENT: NodeId = NodeId(0);

    fn index(self) -> usize {
        self.0 as usize
    }
}

/// Element namespaces the HTML parser produces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Namespace {
    /// `http://www.w3.org/1999/xhtml`
    Html,
    /// `http://www.w3.org/2000/svg`
    Svg,
    /// `http://www.w3.org/1998/Math/MathML`
    MathMl,
}

/// Attribute namespaces the HTML parser produces (section 13.2.6.1,
/// "adjust foreign attributes").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AttrNamespace {
    /// No namespace: the usual case.
    None,
    /// XLink (`xlink:href` and friends).
    XLink,
    /// XML (`xml:lang`, `xml:space`).
    Xml,
    /// XMLNS (`xmlns`, `xmlns:xlink`).
    Xmlns,
}

/// One attribute of an element.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attribute {
    /// Namespace of the attribute.
    pub ns: AttrNamespace,
    /// Local name (for `xlink:href`, `href`).
    pub name: Name,
    /// Value, with character references decoded.
    pub value: String,
}

/// Element data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Element {
    /// Namespace.
    pub ns: Namespace,
    /// Local name, case-adjusted for SVG.
    pub name: Name,
    /// Attributes in source order.
    pub attrs: Vec<Attribute>,
    /// For `<template>`: the fragment that holds its contents.
    pub template_contents: Option<NodeId>,
    /// Whether this element is an HTML integration point (section
    /// 13.2.6.5): SVG `foreignObject`, `desc`, `title`, and MathML
    /// `annotation-xml` with an HTML `encoding`.
    pub html_integration_point: bool,
}

impl Element {
    /// Whether this is the HTML element `name`.
    #[must_use]
    pub fn is_html(&self, name: Name) -> bool {
        self.ns == Namespace::Html && self.name == name
    }

    /// The value of the no-namespace attribute `name`.
    #[must_use]
    pub fn attr(&self, name: Name) -> Option<&str> {
        self.attrs
            .iter()
            .find(|a| a.ns == AttrNamespace::None && a.name == name)
            .map(|a| a.value.as_str())
    }
}

/// What a node is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeKind {
    /// The document root.
    Document,
    /// A document fragment (template contents).
    Fragment,
    /// `<!DOCTYPE name>`.
    Doctype(String),
    /// Character data.
    Text(String),
    /// A comment.
    Comment(String),
    /// An element.
    Element(Element),
}

/// A node and its links.
#[derive(Clone, Debug)]
pub struct Node {
    parent: Option<NodeId>,
    first_child: Option<NodeId>,
    last_child: Option<NodeId>,
    prev: Option<NodeId>,
    next: Option<NodeId>,
    /// The node's data.
    pub kind: NodeKind,
}

/// A parsed document.
#[derive(Clone, Debug)]
pub struct Dom {
    nodes: Vec<Node>,
    pub(crate) interner: Interner,
    /// Whether the document is in quirks mode.
    pub quirks: bool,
}

impl Dom {
    pub(crate) fn new(interner: Interner, capacity: usize) -> Self {
        let mut nodes = Vec::with_capacity(capacity.max(1));
        nodes.push(Node {
            parent: None,
            first_child: None,
            last_child: None,
            prev: None,
            next: None,
            kind: NodeKind::Document,
        });
        Self {
            nodes,
            interner,
            quirks: false,
        }
    }

    /// Number of nodes ever created, detached ones included.
    #[must_use]
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub(crate) fn create(&mut self, kind: NodeKind) -> NodeId {
        let id = NodeId(self.nodes.len() as u32);
        self.nodes.push(Node {
            parent: None,
            first_child: None,
            last_child: None,
            prev: None,
            next: None,
            kind,
        });
        id
    }

    /// The node `id`.
    #[must_use]
    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.index()]
    }

    pub(crate) fn node_mut(&mut self, id: NodeId) -> &mut Node {
        &mut self.nodes[id.index()]
    }

    /// The text of an element or attribute name.
    #[must_use]
    pub fn name_text(&self, name: Name) -> &str {
        self.interner.text(name)
    }

    /// The element data of `id`, if it is an element.
    #[must_use]
    pub fn element(&self, id: NodeId) -> Option<&Element> {
        match &self.node(id).kind {
            NodeKind::Element(element) => Some(element),
            _ => None,
        }
    }

    pub(crate) fn element_mut(&mut self, id: NodeId) -> Option<&mut Element> {
        match &mut self.node_mut(id).kind {
            NodeKind::Element(element) => Some(element),
            _ => None,
        }
    }

    /// Parent of `id`.
    #[must_use]
    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).parent
    }

    /// First child of `id`.
    #[must_use]
    pub fn first_child(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).first_child
    }

    /// Last child of `id`.
    #[must_use]
    pub fn last_child(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).last_child
    }

    /// Next sibling of `id`.
    #[must_use]
    pub fn next_sibling(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).next
    }

    /// Previous sibling of `id`.
    #[must_use]
    pub fn prev_sibling(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).prev
    }

    /// The children of `id`, in order.
    pub fn children(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let mut next = self.first_child(id);
        std::iter::from_fn(move || {
            let current = next?;
            next = self.next_sibling(current);
            Some(current)
        })
    }

    /// Unlinks `id` from its parent; its own subtree stays attached to it.
    pub(crate) fn detach(&mut self, id: NodeId) {
        let Some(parent) = self.node(id).parent else {
            return;
        };
        let prev = self.node(id).prev;
        let next = self.node(id).next;
        match prev {
            Some(p) => self.node_mut(p).next = next,
            None => self.node_mut(parent).first_child = next,
        }
        match next {
            Some(n) => self.node_mut(n).prev = prev,
            None => self.node_mut(parent).last_child = prev,
        }
        let node = self.node_mut(id);
        node.parent = None;
        node.prev = None;
        node.next = None;
    }

    /// Appends `child` (detaching it first) as the last child of `parent`.
    pub(crate) fn append(&mut self, parent: NodeId, child: NodeId) {
        debug_assert_ne!(parent, child);
        self.detach(child);
        let last = self.node(parent).last_child;
        {
            let node = self.node_mut(child);
            node.parent = Some(parent);
            node.prev = last;
        }
        match last {
            Some(l) => self.node_mut(l).next = Some(child),
            None => self.node_mut(parent).first_child = Some(child),
        }
        self.node_mut(parent).last_child = Some(child);
    }

    /// Inserts `child` (detaching it first) before `reference`, a child of
    /// `parent`.
    pub(crate) fn insert_before(&mut self, parent: NodeId, child: NodeId, reference: NodeId) {
        debug_assert_eq!(self.parent(reference), Some(parent));
        self.detach(child);
        let prev = self.node(reference).prev;
        {
            let node = self.node_mut(child);
            node.parent = Some(parent);
            node.prev = prev;
            node.next = Some(reference);
        }
        self.node_mut(reference).prev = Some(child);
        match prev {
            Some(p) => self.node_mut(p).next = Some(child),
            None => self.node_mut(parent).first_child = Some(child),
        }
    }

    /// Moves every child of `from` to the end of `to`, in order.
    pub(crate) fn move_children(&mut self, from: NodeId, to: NodeId) {
        while let Some(child) = self.first_child(from) {
            self.append(to, child);
        }
    }

    /// Replaces `node` by its children, in place.
    pub(crate) fn unwrap_node(&mut self, node: NodeId) {
        let Some(parent) = self.parent(node) else {
            return;
        };
        while let Some(child) = self.first_child(node) {
            self.insert_before(parent, child, node);
        }
        self.detach(node);
    }

    /// The next node in document order within the subtree of `root`,
    /// descending into children unless `skip_children`.
    #[must_use]
    pub fn next_in_subtree(
        &self,
        root: NodeId,
        node: NodeId,
        skip_children: bool,
    ) -> Option<NodeId> {
        if !skip_children && let Some(child) = self.first_child(node) {
            return Some(child);
        }
        let mut current = node;
        // Climbs at most the depth of the tree.
        while current != root {
            if let Some(next) = self.next_sibling(current) {
                return Some(next);
            }
            current = self.parent(current)?;
        }
        None
    }

    /// The tree in the format of the html5lib tree-construction tests:
    /// one node per line, `| ` and two spaces per level, attributes
    /// sorted, foreign elements prefixed with `svg ` or `math `, and
    /// template contents under a `content` line. Meant for tests and
    /// debugging.
    #[must_use]
    pub fn dump_tree(&self) -> String {
        let mut out = String::new();
        // (node, depth, is a `content` marker for this template)
        let mut stack: Vec<(NodeId, usize, bool)> = Vec::new();
        self.push_children_reversed(NodeId::DOCUMENT, 0, &mut stack);
        // Every node is pushed once, plus one marker per template.
        while let Some((node, depth, content_marker)) = stack.pop() {
            if content_marker {
                dump_line(&mut out, depth, "content");
                if let Some(fragment) = self.element(node).and_then(|e| e.template_contents) {
                    self.push_children_reversed(fragment, depth + 1, &mut stack);
                }
                continue;
            }
            self.dump_node(node, depth, &mut out);
            self.push_children_reversed(node, depth + 1, &mut stack);
            if self
                .element(node)
                .is_some_and(|e| e.template_contents.is_some())
            {
                stack.push((node, depth + 1, true));
            }
        }
        out
    }

    fn push_children_reversed(
        &self,
        parent: NodeId,
        depth: usize,
        stack: &mut Vec<(NodeId, usize, bool)>,
    ) {
        let mut child = self.last_child(parent);
        while let Some(node) = child {
            stack.push((node, depth, false));
            child = self.prev_sibling(node);
        }
    }

    fn dump_node(&self, node: NodeId, depth: usize, out: &mut String) {
        match &self.node(node).kind {
            NodeKind::Document | NodeKind::Fragment => {}
            NodeKind::Doctype(name) => dump_line(out, depth, &format!("<!DOCTYPE {name}>")),
            NodeKind::Text(text) => dump_line(out, depth, &format!("\"{text}\"")),
            NodeKind::Comment(text) => dump_line(out, depth, &format!("<!-- {text} -->")),
            NodeKind::Element(element) => {
                let prefix = match element.ns {
                    Namespace::Html => "",
                    Namespace::Svg => "svg ",
                    Namespace::MathMl => "math ",
                };
                dump_line(
                    out,
                    depth,
                    &format!("<{prefix}{}>", self.name_text(element.name)),
                );
                let mut attrs: Vec<String> = element
                    .attrs
                    .iter()
                    .map(|attr| {
                        let ns = match attr.ns {
                            AttrNamespace::None => "",
                            AttrNamespace::XLink => "xlink ",
                            AttrNamespace::Xml => "xml ",
                            AttrNamespace::Xmlns => "xmlns ",
                        };
                        format!("{ns}{}=\"{}\"", self.name_text(attr.name), attr.value)
                    })
                    .collect();
                attrs.sort();
                for attr in attrs {
                    dump_line(out, depth + 1, &attr);
                }
            }
        }
    }

    /// Concatenated text of all text nodes under `id`.
    #[must_use]
    pub fn text_content(&self, id: NodeId) -> String {
        let mut out = String::new();
        let mut cursor = self.first_child(id);
        while let Some(node) = cursor {
            if let NodeKind::Text(text) = &self.node(node).kind {
                out.push_str(text);
            }
            cursor = self.next_in_subtree(id, node, false);
        }
        out
    }

    /// The first element child of `id` whose local name is `name`.
    #[must_use]
    pub fn child_element(&self, id: NodeId, name: Name) -> Option<NodeId> {
        self.children(id)
            .find(|&child| self.element(child).is_some_and(|e| e.name == name))
    }

    /// The root `html` element.
    #[must_use]
    pub fn html_element(&self) -> Option<NodeId> {
        self.child_element(NodeId::DOCUMENT, Name::HTML)
    }

    /// The `body` element, if the document has one.
    #[must_use]
    pub fn body(&self) -> Option<NodeId> {
        let html = self.html_element()?;
        self.children(html)
            .find(|&child| self.element(child).is_some_and(|e| e.is_html(Name::BODY)))
    }
}

fn dump_line(out: &mut String, depth: usize, text: &str) {
    out.push_str("| ");
    for _ in 0..depth {
        out.push_str("  ");
    }
    out.push_str(text);
    out.push('\n');
}
