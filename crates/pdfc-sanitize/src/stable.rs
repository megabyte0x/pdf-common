//! A proof, for a common subset of markup, that reparsing the serialised
//! output rebuilds the same tree, so the sanitiser can skip the reparse
//! round of its mutation-XSS check.
//!
//! The argument has two halves.
//!
//! * Tokens. With no foreign content, no comments and no raw-text or
//!   escapable-raw-text elements other than `pre`, every text node and
//!   attribute value is written escaped, so the tokenizer gives back
//!   exactly the start tags, end tags and text that were written. No
//!   element or attribute can appear that the tree did not already hold.
//! * Tree. The nesting rules below rule out every tree-construction step
//!   that would move, close, reopen or foster a node: no block inside `p`
//!   or a heading, no `a` inside `a`, list items directly in their lists,
//!   table parts directly in their parents and only whitespace text where
//!   a table would foster it, void elements empty, and no CR or NUL, which
//!   the tokenizer would rewrite.
//!
//! Anything outside the subset returns `false` and goes through the full
//! serialise-reparse loop. The unit test at the bottom checks the claim
//! against that loop on random tag soup.

use crate::atoms::Name;
use crate::dom::{AttrNamespace, Dom, Element, Namespace, NodeId, NodeKind};

/// Elements that may sit inside `p` or a heading.
fn is_phrasing(name: Name) -> bool {
    matches!(
        name,
        Name::A
            | Name::ABBR
            | Name::B
            | Name::BDI
            | Name::BDO
            | Name::BR
            | Name::CITE
            | Name::CODE
            | Name::DATA
            | Name::DEL
            | Name::DFN
            | Name::EM
            | Name::I
            | Name::IMG
            | Name::INS
            | Name::KBD
            | Name::MARK
            | Name::Q
            | Name::S
            | Name::SAMP
            | Name::SMALL
            | Name::SPAN
            | Name::STRONG
            | Name::SUB
            | Name::SUP
            | Name::TIME
            | Name::U
            | Name::VAR
            | Name::WBR
    )
}

fn is_heading_or_p(name: Name) -> bool {
    matches!(
        name,
        Name::P | Name::H1 | Name::H2 | Name::H3 | Name::H4 | Name::H5 | Name::H6
    )
}

/// Flow elements with no special parsing beyond closing an open `p`.
fn is_block(name: Name) -> bool {
    is_heading_or_p(name)
        || matches!(
            name,
            Name::DIV
                | Name::UL
                | Name::OL
                | Name::LI
                | Name::DL
                | Name::DT
                | Name::DD
                | Name::BLOCKQUOTE
                | Name::FIGURE
                | Name::FIGCAPTION
                | Name::SECTION
                | Name::ARTICLE
                | Name::ASIDE
                | Name::HEADER
                | Name::FOOTER
                | Name::NAV
                | Name::MAIN
                | Name::ADDRESS
                | Name::HR
                | Name::PRE
        )
}

fn is_table_part(name: Name) -> bool {
    matches!(
        name,
        Name::TABLE
            | Name::CAPTION
            | Name::COLGROUP
            | Name::COL
            | Name::THEAD
            | Name::TBODY
            | Name::TFOOT
            | Name::TR
            | Name::TD
            | Name::TH
    )
}

fn is_void_name(name: Name) -> bool {
    matches!(
        name,
        Name::BR | Name::IMG | Name::WBR | Name::HR | Name::COL
    )
}

/// Parents in which the parser fosters non-whitespace text.
fn fosters_text(name: Name) -> bool {
    matches!(
        name,
        Name::TABLE | Name::THEAD | Name::TBODY | Name::TFOOT | Name::TR | Name::COLGROUP
    )
}

/// Whether `child` may be a child of `parent` (`None`: the output root).
fn placement_ok(parent: Option<Name>, child: Name) -> bool {
    let required = match child {
        Name::LI => Some(&[Name::UL, Name::OL][..]),
        Name::DT | Name::DD => Some(&[Name::DL][..]),
        Name::CAPTION | Name::COLGROUP | Name::THEAD | Name::TBODY | Name::TFOOT => {
            Some(&[Name::TABLE][..])
        }
        Name::TR => Some(&[Name::THEAD, Name::TBODY, Name::TFOOT][..]),
        Name::TD | Name::TH => Some(&[Name::TR][..]),
        Name::COL => Some(&[Name::COLGROUP][..]),
        _ => None,
    };
    if let Some(parents) = required {
        return parent.is_some_and(|p| parents.contains(&p));
    }
    // Every other element may not sit directly in a table-structure
    // parent, where it would be fostered out.
    !parent.is_some_and(|p| fosters_text(p) || p == Name::TABLE)
}

fn attributes_ok(dom: &Dom, element: &Element) -> bool {
    element.attrs.iter().all(|attr| {
        let plain_name = attr.name.is_static()
            || dom.name_text(attr.name).bytes().all(|b| {
                b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || matches!(b, b'-' | b'_' | b'.' | b':')
            });
        attr.ns == AttrNamespace::None && plain_name && !attr.value.contains(['\r', '\0'])
    })
}

/// Where the walk stands inside an element.
#[derive(Clone, Copy)]
struct Frame {
    name: Option<Name>,
    next: Option<NodeId>,
    phrasing_only: bool,
    in_a: bool,
}

/// Whether serialising the children of `root` and parsing the result in
/// the body of a no-quirks document is guaranteed to rebuild the same
/// children (adjacent text nodes merged).
pub(crate) fn is_reparse_stable(dom: &Dom, root: NodeId) -> bool {
    let mut stack = vec![Frame {
        name: None,
        next: dom.first_child(root),
        phrasing_only: false,
        in_a: false,
    }];
    // Each node is visited once and each frame popped once; the bound
    // guards against a malformed arena.
    for _ in 0..=dom.node_count().saturating_mul(2) {
        let Some(frame) = stack.last_mut() else {
            return true;
        };
        let Some(node) = frame.next else {
            stack.pop();
            continue;
        };
        frame.next = dom.next_sibling(node);
        let parent = *frame;
        match &dom.node(node).kind {
            NodeKind::Text(text) => {
                if !text_ok(parent.name, text) {
                    return false;
                }
            }
            NodeKind::Element(element) => match child_frame(dom, node, element, &parent) {
                Some(child) => stack.push(child),
                None => return false,
            },
            _ => return false,
        }
    }
    false
}

fn text_ok(parent: Option<Name>, text: &str) -> bool {
    if text.contains(['\r', '\0']) {
        return false;
    }
    !parent.is_some_and(fosters_text)
        || text
            .bytes()
            .all(|b| matches!(b, b' ' | b'\t' | b'\n' | 0x0C))
}

fn child_frame(dom: &Dom, node: NodeId, element: &Element, parent: &Frame) -> Option<Frame> {
    let name = element.name;
    let known = is_phrasing(name) || is_block(name) || is_table_part(name);
    if element.ns != Namespace::Html || !known || element.template_contents.is_some() {
        return None;
    }
    if parent.phrasing_only && !is_phrasing(name) {
        return None;
    }
    if (parent.in_a && name == Name::A)
        || !placement_ok(parent.name, name)
        || !attributes_ok(dom, element)
    {
        return None;
    }
    let first = dom.first_child(node);
    if is_void_name(name) && first.is_some() {
        return None;
    }
    Some(Frame {
        name: Some(name),
        next: first,
        phrasing_only: parent.phrasing_only || is_heading_or_p(name),
        in_a: parent.in_a || name == Name::A,
    })
}

#[cfg(test)]
#[allow(clippy::panic)]
mod tests {
    use super::*;
    use crate::{Limits, builder, serialize::serialize_children};

    fn stable(input: &str) -> bool {
        let dom = builder::parse_in_body(input, &Limits::default(), false)
            .unwrap_or_else(|_| panic!("parse"));
        let body = dom.body().unwrap_or(NodeId::DOCUMENT);
        is_reparse_stable(&dom, body)
    }

    #[test]
    fn accepts_plain_articles() {
        assert!(stable(
            "<h1>T</h1><p>a <a href=x>b</a> <em>c</em></p><ul><li>x</li></ul>"
        ));
        assert!(stable(
            "<table><thead><tr><th>a</th></tr></thead><tbody><tr><td><p>x</p></td></tr></tbody></table>"
        ));
        assert!(stable(
            "<pre>\n\nx</pre><figure><img src=a><figcaption>c</figcaption></figure>"
        ));
    }

    #[test]
    fn rejects_unproven_shapes() {
        assert!(!stable("<svg></svg>"));
        assert!(!stable("<form></form>"));
        assert!(!stable("<p>a<!--c--></p>"));
        assert!(!stable("<textarea>x</textarea>"));
        assert!(!stable("<p>&#13;</p>"));
    }

    /// The claim itself: whenever the check passes, a reparse of the
    /// serialisation serialises to the same string.
    #[test]
    fn claim_holds_on_random_soup() {
        const PARTS: [&str; 30] = [
            "<p>",
            "</p>",
            "<b>",
            "</b>",
            "<a href=x>",
            "</a>",
            "<table>",
            "</table>",
            "<tr>",
            "<td>",
            "</td>",
            "<div>",
            "</div>",
            "<li>",
            "<ul>",
            "</ul>",
            "<h1>",
            "</h1>",
            "<em>",
            "<img>",
            "<pre>\n",
            "</pre>",
            "x",
            " ",
            "<caption>",
            "<dl>",
            "<dd>",
            "<span>",
            "<hr>",
            "<br>",
        ];
        let mut seed = 0x1234_5678_u64;
        let mut accepted = 0;
        for _ in 0..3000 {
            let mut input = String::new();
            for _ in 0..12 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                input.push_str(PARTS[(seed % PARTS.len() as u64) as usize]);
            }
            let dom = builder::parse_in_body(&input, &Limits::default(), false)
                .unwrap_or_else(|_| panic!("parse"));
            let body = dom.body().unwrap_or(NodeId::DOCUMENT);
            if !is_reparse_stable(&dom, body) {
                continue;
            }
            accepted += 1;
            let once = serialize_children(&dom, body);
            let again = builder::parse_in_body(&once, &Limits::default(), false)
                .unwrap_or_else(|_| panic!("parse"));
            let twice = serialize_children(&again, again.body().unwrap_or(NodeId::DOCUMENT));
            assert_eq!(once, twice, "input {input:?}");
        }
        assert!(accepted > 300, "only {accepted} accepted");
    }
}
