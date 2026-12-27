//! The list of active formatting elements (section 13.2.4.3) and the
//! adoption agency algorithm (section 13.2.6.4.7).

use super::{Formatting, TreeBuilder};
use crate::atoms::Name;
use crate::dom::{Element, NodeId};

/// Outer and inner iteration limits fixed by the specification.
const ADOPTION_OUTER_MAX: usize = 8;
const ADOPTION_INNER_LIMIT: usize = 3;

/// Same tag name, namespace and attributes (for the Noah's Ark clause).
fn same_element(a: &Element, b: &Element) -> bool {
    a.ns == b.ns
        && a.name == b.name
        && a.attrs.len() == b.attrs.len()
        && a.attrs.iter().all(|x| {
            b.attrs
                .iter()
                .any(|y| y.ns == x.ns && y.name == x.name && y.value == x.value)
        })
}

impl TreeBuilder<'_> {
    /// Pushes `node`, keeping at most three identical entries after the
    /// last marker.
    pub(crate) fn push_formatting(&mut self, node: NodeId) {
        let mut identical = Vec::new();
        if let Some(element) = self.dom.element(node) {
            for (index, entry) in self.active.iter().enumerate().rev() {
                let Formatting::Element(other) = *entry else {
                    break;
                };
                if self
                    .dom
                    .element(other)
                    .is_some_and(|o| same_element(o, element))
                {
                    identical.push(index);
                }
            }
        }
        if identical.len() >= 3
            && let Some(&earliest) = identical.last()
        {
            self.active.remove(earliest);
        }
        self.active.push(Formatting::Element(node));
    }

    pub(crate) fn clear_formatting_to_marker(&mut self) {
        while let Some(entry) = self.active.pop() {
            if entry == Formatting::Marker {
                return;
            }
        }
    }

    /// The last element named `name` after the last marker.
    pub(crate) fn formatting_after_marker(&self, name: Name) -> Option<NodeId> {
        for entry in self.active.iter().rev() {
            match *entry {
                Formatting::Marker => return None,
                Formatting::Element(node) if self.is_html(node, name) => return Some(node),
                Formatting::Element(_) => {}
            }
        }
        None
    }

    fn formatting_index(&self, node: NodeId) -> Option<usize> {
        self.active
            .iter()
            .rposition(|e| *e == Formatting::Element(node))
    }

    pub(crate) fn remove_formatting(&mut self, node: NodeId) {
        if let Some(index) = self.formatting_index(node) {
            self.active.remove(index);
        }
    }

    /// A new element with the same name and attributes as `node`.
    fn clone_element(&mut self, node: NodeId) -> NodeId {
        let (name, attrs) = match self.dom.element(node) {
            Some(element) => (element.name, element.attrs.clone()),
            None => (Name::SPAN, Vec::new()),
        };
        self.create_html(name, attrs)
    }

    /// Reconstructs the active formatting elements.
    pub(crate) fn reconstruct_formatting(&mut self) {
        let Some(&last) = self.active.last() else {
            return;
        };
        let open = |builder: &Self, entry: Formatting| match entry {
            Formatting::Marker => true,
            Formatting::Element(node) => builder.open.contains(&node),
        };
        if open(self, last) {
            return;
        }
        let mut index = self.active.len() - 1;
        while index > 0 && !open(self, self.active[index - 1]) {
            index -= 1;
        }
        for entry_index in index..self.active.len() {
            let Formatting::Element(node) = self.active[entry_index] else {
                continue;
            };
            let copy = self.clone_element(node);
            self.insert_created(copy);
            self.active[entry_index] = Formatting::Element(copy);
        }
    }

    /// The adoption agency algorithm for an end tag (or a nested `a` /
    /// `nobr` start tag) named `subject`. Returns `false` when the caller
    /// must act as for "any other end tag".
    pub(crate) fn adoption_agency(&mut self, subject: Name) -> bool {
        if let Some(current) = self.current()
            && self.is_html(current, subject)
            && self.formatting_index(current).is_none()
        {
            self.pop();
            return true;
        }
        for _ in 0..ADOPTION_OUTER_MAX {
            let Some(formatting) = self.formatting_after_marker(subject) else {
                return false;
            };
            let Some(stack_index) = self.open.iter().rposition(|&n| n == formatting) else {
                self.remove_formatting(formatting);
                return true;
            };
            if !self.node_in_scope(formatting) {
                return true;
            }
            let furthest = self.open[stack_index + 1..]
                .iter()
                .position(|&n| self.dom.element(n).is_some_and(super::is_special))
                .map(|offset| stack_index + 1 + offset);
            let Some(furthest_index) = furthest else {
                self.open.truncate(stack_index);
                self.remove_formatting(formatting);
                return true;
            };
            self.adopt(formatting, stack_index, furthest_index);
        }
        true
    }

    /// Steps 4.9 to 4.20 of the adoption agency algorithm.
    fn adopt(&mut self, formatting: NodeId, stack_index: usize, furthest_index: usize) {
        debug_assert!(stack_index > 0 && furthest_index > stack_index);
        let furthest = self.open[furthest_index];
        let common_ancestor = self.open[stack_index - 1];
        let mut bookmark = self.formatting_index(formatting).unwrap_or(0);
        let mut node_index = furthest_index;
        let mut last_node = furthest;
        let mut inner = 0;
        loop {
            inner += 1;
            node_index -= 1;
            let node = self.open[node_index];
            if node == formatting {
                break;
            }
            let mut entry = self.formatting_index(node);
            if inner > ADOPTION_INNER_LIMIT
                && let Some(index) = entry
            {
                self.active.remove(index);
                if index < bookmark {
                    bookmark -= 1;
                }
                entry = None;
            }
            let Some(entry_index) = entry else {
                self.open.remove(node_index);
                continue;
            };
            let copy = self.clone_element(node);
            self.active[entry_index] = Formatting::Element(copy);
            self.open[node_index] = copy;
            if last_node == furthest {
                bookmark = entry_index + 1;
            }
            self.dom.append(copy, last_node);
            last_node = copy;
        }
        let place = self.insertion_place(Some(common_ancestor));
        if place.1 != Some(last_node) {
            self.dom.detach(last_node);
            self.insert_node_at(last_node, place);
        }
        let copy = self.clone_element(formatting);
        self.dom.move_children(furthest, copy);
        self.dom.append(furthest, copy);
        if let Some(index) = self.formatting_index(formatting) {
            self.active.remove(index);
            if index < bookmark {
                bookmark -= 1;
            }
        }
        let bookmark = bookmark.min(self.active.len());
        self.active.insert(bookmark, Formatting::Element(copy));
        self.remove_from_stack(formatting);
        if let Some(position) = self.open.iter().position(|&n| n == furthest) {
            self.open.insert(position + 1, copy);
        }
    }
}
