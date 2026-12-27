//! HTML fragment serialisation (HTML Living Standard, section 13.3),
//! iterative so that deep trees cannot exhaust the call stack.
//!
//! Two deliberate choices, both of which make the output reparse to the
//! same tree: `<` and `>` in attribute values are escaped (as the
//! standard now requires), and a `pre`, `textarea` or `listing` whose text
//! starts with a newline gets an extra newline, because the parser drops
//! the first one.

use crate::atoms::Name;
use crate::dom::{AttrNamespace, Dom, Element, Namespace, NodeId, NodeKind};

/// HTML elements that have no end tag and whose children are not
/// serialised.
pub(crate) fn is_void(element: &Element) -> bool {
    element.ns == Namespace::Html
        && matches!(
            element.name,
            Name::AREA
                | Name::BASE
                | Name::BASEFONT
                | Name::BGSOUND
                | Name::BR
                | Name::COL
                | Name::EMBED
                | Name::FRAME
                | Name::HR
                | Name::IMG
                | Name::INPUT
                | Name::KEYGEN
                | Name::LINK
                | Name::META
                | Name::PARAM
                | Name::SOURCE
                | Name::TRACK
                | Name::WBR
        )
}

/// HTML elements whose text children are written without escaping
/// (scripting disabled, so `noscript` is not one of them).
pub(crate) fn is_raw_text_parent(element: &Element) -> bool {
    element.ns == Namespace::Html
        && matches!(
            element.name,
            Name::STYLE
                | Name::SCRIPT
                | Name::XMP
                | Name::IFRAME
                | Name::NOEMBED
                | Name::NOFRAMES
                | Name::PLAINTEXT
        )
}

/// Appends `text` with `&`, U+00A0, `<` and `>` escaped, plus `"` when
/// `attribute` is set.
pub(crate) fn escape_into(out: &mut String, text: &str, attribute: bool) {
    // Bytes that may need escaping: `&`, `<`, `>`, `"` (attributes only)
    // and 0xC2, the lead byte of U+00A0.
    const TEXT: [bool; 256] = special_bytes(false);
    const ATTRIBUTE: [bool; 256] = special_bytes(true);
    let table = if attribute { &ATTRIBUTE } else { &TEXT };
    let bytes = text.as_bytes();
    let mut start = 0;
    let mut index = 0;
    while index < bytes.len() {
        if !table[usize::from(bytes[index])] {
            index += 1;
            continue;
        }
        let (replacement, width) = match bytes[index] {
            b'&' => ("&amp;", 1),
            b'<' => ("&lt;", 1),
            b'>' => ("&gt;", 1),
            b'"' => ("&quot;", 1),
            _ if bytes.get(index + 1) == Some(&0xA0) => ("&nbsp;", 2),
            _ => {
                index += 1;
                continue;
            }
        };
        out.push_str(&text[start..index]);
        out.push_str(replacement);
        index += width;
        start = index;
    }
    out.push_str(&text[start..]);
}

const fn special_bytes(attribute: bool) -> [bool; 256] {
    let mut table = [false; 256];
    table[b'&' as usize] = true;
    table[b'<' as usize] = true;
    table[b'>' as usize] = true;
    table[0xC2] = true;
    if attribute {
        table[b'"' as usize] = true;
    }
    table
}

/// Serialises the children of `root` (the "inner HTML" of `root`).
#[must_use]
pub fn serialize_children(dom: &Dom, root: NodeId) -> String {
    let mut out = String::new();
    serialize_children_into(dom, root, &mut out);
    out
}

/// Serialises `node` itself and its subtree (the "outer HTML").
#[must_use]
pub fn serialize_node(dom: &Dom, node: NodeId) -> String {
    let mut out = String::new();
    match &dom.node(node).kind {
        NodeKind::Element(_) => {
            // Serialise the element via a parent-less walk of just it.
            write_open(dom, node, &mut out);
            write_close_and_children(dom, node, &mut out);
        }
        _ => write_leaf(dom, node, &mut out),
    }
    out
}

fn write_close_and_children(dom: &Dom, node: NodeId, out: &mut String) {
    let Some(element) = dom.element(node) else {
        return;
    };
    if is_void(element) {
        return;
    }
    let source = element.template_contents.unwrap_or(node);
    serialize_children_into(dom, source, out);
    write_end(dom, element, out);
}

/// Children of `root` in document order, descending into template
/// contents, with an explicit stack of open elements.
pub(crate) fn serialize_children_into(dom: &Dom, root: NodeId, out: &mut String) {
    // Each entry: (element whose end tag is pending, its next sibling).
    let mut stack: Vec<(NodeId, Option<NodeId>)> = Vec::new();
    let mut cursor = dom.first_child(root);
    loop {
        let Some(node) = cursor else {
            let Some((element, next)) = stack.pop() else {
                return;
            };
            if let Some(data) = dom.element(element) {
                write_end(dom, data, out);
            }
            cursor = next;
            continue;
        };
        let next = dom.next_sibling(node);
        let Some(element) = dom.element(node) else {
            write_leaf(dom, node, out);
            cursor = next;
            continue;
        };
        write_open(dom, node, out);
        if is_void(element) {
            cursor = next;
            continue;
        }
        let source = element.template_contents.unwrap_or(node);
        stack.push((node, next));
        cursor = dom.first_child(source);
    }
}

fn write_open(dom: &Dom, node: NodeId, out: &mut String) {
    let Some(element) = dom.element(node) else {
        return;
    };
    out.push('<');
    out.push_str(dom.name_text(element.name));
    for attr in &element.attrs {
        out.push(' ');
        match attr.ns {
            AttrNamespace::None => {}
            AttrNamespace::XLink => out.push_str("xlink:"),
            AttrNamespace::Xml => out.push_str("xml:"),
            AttrNamespace::Xmlns if attr.name == Name::XMLNS => {}
            AttrNamespace::Xmlns => out.push_str("xmlns:"),
        }
        out.push_str(dom.name_text(attr.name));
        out.push_str("=\"");
        escape_into(out, &attr.value, true);
        out.push('"');
    }
    out.push('>');
    let restores_newline = element.ns == Namespace::Html
        && matches!(element.name, Name::PRE | Name::TEXTAREA | Name::LISTING);
    if restores_newline
        && let Some(first) = dom.first_child(node)
        && let NodeKind::Text(text) = &dom.node(first).kind
        && text.starts_with('\n')
    {
        out.push('\n');
    }
}

fn write_end(dom: &Dom, element: &Element, out: &mut String) {
    out.push_str("</");
    out.push_str(dom.name_text(element.name));
    out.push('>');
}

fn write_leaf(dom: &Dom, node: NodeId, out: &mut String) {
    match &dom.node(node).kind {
        NodeKind::Text(text) => {
            let raw = dom
                .parent(node)
                .and_then(|p| dom.element(p))
                .is_some_and(is_raw_text_parent);
            if raw {
                out.push_str(text);
            } else {
                escape_into(out, text, false);
            }
        }
        NodeKind::Comment(text) => {
            out.push_str("<!--");
            out.push_str(text);
            out.push_str("-->");
        }
        NodeKind::Doctype(name) => {
            out.push_str("<!DOCTYPE ");
            out.push_str(name);
            out.push('>');
        }
        NodeKind::Document | NodeKind::Fragment | NodeKind::Element(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_text_and_attributes() {
        let mut out = String::new();
        escape_into(&mut out, "a<b>&\"c\u{A0}d", false);
        assert_eq!(out, "a&lt;b&gt;&amp;\"c&nbsp;d");
        out.clear();
        escape_into(&mut out, "x\"<y>", true);
        assert_eq!(out, "x&quot;&lt;y&gt;");
    }
}
