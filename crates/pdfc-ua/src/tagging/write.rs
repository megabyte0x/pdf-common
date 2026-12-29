//! Writes a plan into the document: marks around the content, the structure
//! tree, and what the catalog says about it.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::ops::Range;

use pdfc_core::content::{Operation, encode_operation};
use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream};
use pdfc_encoding::pdf::decode_text_string;
use pdfc_ops::nametree::read_name_tree;
use pdfc_ops::outline::{Bookmark, MAX_OUTLINE_ITEMS, write_bookmarks};
use pdfc_ops::structure::{PDF2_NAMESPACE, write_parent_tree};
use pdfc_ops::text::text_object;

use super::layout::At;
use super::read::{Area, Ink, page_content, parse, stream_content};
use super::{AnnotationLabel, Block, BlockKind, TagError, TagPlan, bounds_of, placed};
use crate::Standard;
use crate::document::is_language_tag;

/// Deepest form field nesting followed.
const FIELD_DEPTH_MAX: usize = 64;
/// Most descriptions put together for a field with several places.
const SHARED_MAX: usize = 16;
/// Compression of rewritten content.
const COMPRESSION_LEVEL: u8 = 6;
/// How much further in the items of an inner list stand, in points.
const INDENT: f32 = 4.0;
/// Deepest nesting of lists.
const LISTS_MAX: usize = 32;
/// Most comparisons of annotations with the content under them.
const STEPS_MAX: usize = 1 << 30;
/// Part of a piece that a link covers to count as its text.
const LINK_COVER: f32 = 0.5;

/// The annotations of a page as its list gives them.
pub(super) fn annotations(document: &Document<'_>, page: ObjectId) -> Vec<Object<'static>> {
    document
        .get_dictionary(page)
        .and_then(|page| page.get_deref(b"Annots", document)?.as_array())
        .map(|list| {
            list.iter()
                .map(|annotation| annotation.clone().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn rectangle(document: &Document<'_>, dict: &Dictionary<'_>) -> Option<Area> {
    let corners = dict.get_deref(b"Rect", document).ok()?.as_array().ok()?;
    let mut out = [0.0; 4];
    if corners.len() != 4 {
        return None;
    }
    for (value, corner) in out.iter_mut().zip(corners) {
        *value = document.dereference(corner).as_f64().ok()? as f32;
    }
    Some([
        out[0].min(out[2]),
        out[1].min(out[3]),
        out[0].max(out[2]),
        out[1].max(out[3]),
    ])
}

/// A text of a dictionary, unless it is empty.
pub(super) fn text_at(
    document: &Document<'_>,
    dict: &Dictionary<'_>,
    key: &[u8],
) -> Option<String> {
    let text = dict.get_deref(key, document).ok()?.as_str().ok()?;
    Some(decode_text_string(text).text).filter(|text| !text.trim().is_empty())
}

/// The field a widget shows.
pub(super) struct FieldOf {
    /// Its full name.
    pub(super) name: String,
    pub(super) description: Option<String>,
    /// Whether the widget is one of the places of a field, and not the field
    /// itself.
    pub(super) shared: bool,
    /// How many steps up from the widget the field is.
    steps: usize,
}

pub(super) fn field_of(document: &Document<'_>, widget: &Dictionary<'_>) -> FieldOf {
    let mut names = Vec::new();
    let mut out = FieldOf {
        name: String::new(),
        description: None,
        shared: false,
        steps: 0,
    };
    let mut dict = widget;
    let mut found = false;
    for steps in 0..FIELD_DEPTH_MAX {
        let parent = dict
            .get_deref(b"Parent", document)
            .and_then(Object::as_dict)
            .ok();
        names.extend(text_at(document, dict, b"T"));
        if dict.has(b"T") || parent.is_none() {
            if !found {
                found = true;
                out.steps = steps;
                out.shared = steps > 0;
            }
            out.description = out.description.or_else(|| text_at(document, dict, b"TU"));
        }
        let Some(parent) = parent else {
            break;
        };
        dict = parent;
    }
    names.reverse();
    out.name = names.join(".");
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kid {
    Piece(At),
    Node(u32),
    /// An annotation, by page and place in its list.
    Annotation(u32, u32),
}

#[derive(Debug)]
struct Node {
    kind: &'static str,
    parent: u32,
    page: u32,
    kids: Vec<Kid>,
    attributes: Option<Dictionary<'static>>,
    alt: Option<String>,
    /// What to read in place of the content.
    actual: Option<&'static str>,
}

/// Where a piece of content went: its element and its place there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Owner {
    node: u32,
    place: u32,
}

struct Tree {
    nodes: Vec<Node>,
}

impl Tree {
    fn add(&mut self, kind: &'static str, parent: u32, page: u32) -> u32 {
        let id = self.nodes.len() as u32;
        self.nodes.push(Node {
            kind,
            parent,
            page,
            kids: Vec::new(),
            attributes: None,
            alt: None,
            actual: None,
        });
        if id != 0 {
            self.nodes[parent as usize].kids.push(Kid::Node(id));
        }
        id
    }

    fn fill(&mut self, node: u32, pieces: &[At]) {
        let kids = &mut self.nodes[node as usize].kids;
        kids.extend(pieces.iter().map(|&at| Kid::Piece(at)));
    }

    /// The element of every piece.
    fn owners(&self) -> HashMap<At, Owner> {
        let mut owners = HashMap::new();
        for (node, element) in self.nodes.iter().enumerate() {
            for (place, kid) in element.kids.iter().enumerate() {
                if let Kid::Piece(at) = kid {
                    owners.insert(
                        *at,
                        Owner {
                            node: node as u32,
                            place: place as u32,
                        },
                    );
                }
            }
        }
        owners
    }
}

fn attributes<const N: usize>(
    owner: &str,
    entries: [(&'static str, Object<'static>); N],
) -> Dictionary<'static> {
    let mut dict = Dictionary::from_iter([("O", Object::name(owner))]);
    for (key, value) in entries {
        dict.set(key, value);
    }
    dict
}

const HEADINGS: [&str; 6] = ["H1", "H2", "H3", "H4", "H5", "H6"];

fn table(
    tree: &mut Tree,
    block: &Block,
    header_rows: u32,
    header_columns: u32,
) -> Result<u32, TagError> {
    let grid = block
        .grid
        .as_ref()
        .ok_or(TagError::Plan("a table that was not found as one"))?;
    let page = block.page - 1;
    let table = tree.add("Table", 0, page);
    // Columns that cells above still fill, by how many rows.
    let mut filled: Vec<u32> = Vec::new();
    for (row, cells) in (0..).zip(&grid.rows) {
        let line = tree.add("TR", table, page);
        let mut column = 0;
        for cell in cells {
            while filled.get(column).is_some_and(|&rows| rows > 0) {
                column += 1;
            }
            let scope = if row < header_rows {
                Some("Column")
            } else if (column as u32) < header_columns {
                Some("Row")
            } else {
                None
            };
            let node = tree.add(if scope.is_some() { "TH" } else { "TD" }, line, page);
            let mut dict = attributes("Table", []);
            if let Some(scope) = scope {
                dict.set("Scope", Object::name(scope));
            }
            for (key, span) in [("ColSpan", cell.columns), ("RowSpan", cell.rows)] {
                if span > 1 {
                    dict.set(key, Object::Integer(i64::from(span)));
                }
            }
            if dict.len() > 1 {
                tree.nodes[node as usize].attributes = Some(dict);
            }
            let pieces: Vec<At> = cell.pieces.iter().map(|&piece| (page, piece)).collect();
            tree.fill(node, &pieces);
            for _ in 0..cell.columns {
                if filled.len() <= column {
                    filled.resize(column + 1, 0);
                }
                filled[column] = cell.rows;
                column += 1;
            }
        }
        for rows in &mut filled {
            *rows = rows.saturating_sub(1);
        }
    }
    Ok(table)
}

/// A list that the next item may belong to.
struct OpenList {
    node: u32,
    ordered: bool,
    indent: f32,
    /// The body of its last item, where a list inside it goes.
    body: u32,
}

fn open_list(
    tree: &mut Tree,
    lists: &mut Vec<OpenList>,
    parent: u32,
    ordered: bool,
    indent: f32,
    page: u32,
) -> u32 {
    let node = tree.add("L", parent, page);
    let numbering = if ordered { "Decimal" } else { "Disc" };
    tree.nodes[node as usize].attributes = Some(attributes(
        "List",
        [("ListNumbering", Object::name(numbering))],
    ));
    lists.push(OpenList {
        node,
        ordered,
        indent,
        body: parent,
    });
    node
}

/// The elements of all blocks. Pieces of no block stay artifacts.
fn elements(plan: &TagPlan, standard: Standard) -> Result<Tree, TagError> {
    let mut tree = Tree { nodes: Vec::new() };
    let root = tree.add("Document", 0, 0);
    let mut lists: Vec<OpenList> = Vec::new();
    let real: Vec<&Block> = plan
        .blocks
        .iter()
        .filter(|block| block.kind != BlockKind::Artifact)
        .collect();
    // Captions go into the table or figure beside them.
    let holds_caption = |block: Option<&&Block>, page: u32| {
        block.is_some_and(|block| {
            block.page == page
                && matches!(
                    block.kind,
                    BlockKind::Table { .. } | BlockKind::Figure { .. }
                )
        })
    };
    let mut waiting: Option<&Block> = None;
    let mut last_holder: Option<u32> = None;
    let mut contents: Option<u32> = None;
    for (at, block) in real.iter().enumerate() {
        let page = block.page - 1;
        if !matches!(block.kind, BlockKind::ListItem { .. }) {
            lists.clear();
        }
        if block.kind != BlockKind::ContentsEntry {
            contents = None;
        }
        let simple = |tree: &mut Tree, kind| {
            let node = tree.add(kind, root, page);
            tree.fill(node, &block.pieces);
            node
        };
        let mut holder = None;
        match &block.kind {
            BlockKind::Artifact => {}
            BlockKind::Heading { level } => {
                let kind = HEADINGS
                    .get((*level as usize).wrapping_sub(1))
                    .ok_or(TagError::Plan("a heading level that is not 1 to 6"))?;
                simple(&mut tree, kind);
            }
            BlockKind::Paragraph => {
                simple(&mut tree, "P");
            }
            BlockKind::ContentsEntry => {
                // PDF/UA-2 wants each entry of a TOC to name its target,
                // which is not always known. A list asks for nothing.
                let kinds = match standard {
                    Standard::Ua1 => ["TOC", "TOCI", "P"],
                    Standard::Ua2 => ["L", "LI", "LBody"],
                };
                let list = *contents.get_or_insert_with(|| tree.add(kinds[0], root, page));
                let entry = tree.add(kinds[1], list, page);
                let node = tree.add(kinds[2], entry, page);
                tree.fill(node, &block.pieces);
            }
            BlockKind::Quote => {
                let node = tree.add("BlockQuote", root, page);
                let inner = tree.add("P", node, page);
                tree.fill(inner, &block.pieces);
            }
            BlockKind::Code => {
                let node = tree.add("P", root, page);
                let inner = tree.add("Code", node, page);
                tree.fill(inner, &block.pieces);
            }
            BlockKind::ListItem { ordered } => {
                let indent = block.bounds[0];
                // Back out to the list this item stands in.
                while let [.., outer, inner] = lists.as_slice()
                    && (indent < inner.indent - INDENT
                        && (indent - outer.indent).abs() <= (indent - inner.indent).abs())
                {
                    lists.pop();
                }
                let parent = match lists.last() {
                    Some(open) if indent > open.indent + INDENT && lists.len() < LISTS_MAX => {
                        let body = open.body;
                        open_list(&mut tree, &mut lists, body, *ordered, indent, page)
                    }
                    Some(open) if open.ordered == *ordered => open.node,
                    // Another kind of list at the same place.
                    Some(_) => {
                        lists.pop();
                        let above = lists.last().map_or(root, |open| open.body);
                        open_list(&mut tree, &mut lists, above, *ordered, indent, page)
                    }
                    None => open_list(&mut tree, &mut lists, root, *ordered, indent, page),
                };
                let item = tree.add("LI", parent, page);
                let (label, body) = block.pieces.split_at(block.label.min(block.pieces.len()));
                if !label.is_empty() && !body.is_empty() {
                    let node = tree.add("Lbl", item, page);
                    tree.fill(node, label);
                    // Symbol fonts mostly give bullets no usable character.
                    let text = super::layout::text_at(&plan.sheets, label);
                    if text
                        .trim()
                        .chars()
                        .any(|c| matches!(c, '\u{E000}'..='\u{F8FF}'))
                    {
                        tree.nodes[node as usize].actual = Some("•");
                    }
                }
                let node = tree.add("LBody", item, page);
                tree.fill(node, if body.is_empty() { label } else { body });
                if let Some(open) = lists.last_mut() {
                    open.body = node;
                }
            }
            BlockKind::Caption => {
                if let (Some(holder), true) = (
                    last_holder,
                    at > 0 && holds_caption(real.get(at - 1), block.page),
                ) {
                    let node = tree.add("Caption", holder, page);
                    tree.fill(node, &block.pieces);
                } else if holds_caption(real.get(at + 1), block.page) {
                    waiting = Some(block);
                } else {
                    simple(&mut tree, "P");
                }
            }
            BlockKind::Figure { alt } => {
                let node = tree.add("Figure", root, page);
                if let Some(caption) = waiting.take() {
                    let inner = tree.add("Caption", node, page);
                    tree.fill(inner, &caption.pieces);
                }
                tree.fill(node, &block.pieces);
                let corners = block.bounds.map(|edge| Object::Real(f64::from(edge)));
                let element = &mut tree.nodes[node as usize];
                element.attributes = Some(attributes(
                    "Layout",
                    [("BBox", Object::Array(corners.to_vec()))],
                ));
                element.alt = Some(alt.trim().to_string()).filter(|alt| !alt.is_empty());
                holder = Some(node);
            }
            BlockKind::Table {
                header_rows,
                header_columns,
            } => {
                let node = table(&mut tree, block, *header_rows, *header_columns)?;
                if let Some(caption) = waiting.take() {
                    let inner = tree.add("Caption", node, page);
                    tree.fill(inner, &caption.pieces);
                    // The caption comes first.
                    tree.nodes[node as usize].kids.rotate_right(1);
                }
                holder = Some(node);
            }
        }
        last_holder = holder;
    }
    Ok(tree)
}

/// Whether an element is a link, or a picture in one.
fn in_link(tree: &Tree, node: u32) -> bool {
    let node = &tree.nodes[node as usize];
    node.kind == "Link" || tree.nodes[node.parent as usize].kind == "Link"
}

struct Placing {
    tops: Tops,
    /// Elements to put into the document later, and behind which one.
    late: Vec<(Option<u32>, u32)>,
    /// What may still be spent on comparing annotations with content.
    steps: usize,
    standard: Standard,
}

/// Puts the links, fields and other annotations of a page into the tree.
fn place_annotations(
    plan: &TagPlan,
    document: &Document<'_>,
    tree: &mut Tree,
    page: u32,
    list: &[Object<'static>],
    owners: &mut HashMap<At, Owner>,
    placing: &mut Placing,
) -> Result<(), TagError> {
    let steps = &mut placing.steps;
    let mut spend = |cost: usize| match steps.checked_sub(cost) {
        Some(left) => {
            *steps = left;
            Ok(())
        }
        None => Err(TagError::Limit("annotations on full pages")),
    };
    let sheet = &plan.sheets[page as usize];
    for (index, annotation) in (0..).zip(list) {
        let Ok(dict) = document.dereference(annotation).as_dict() else {
            continue;
        };
        let kind = dict
            .get_deref(b"Subtype", document)
            .and_then(Object::as_name)
            .unwrap_or_default();
        let element = match kind {
            b"PrinterMark" | b"TrapNet" => continue,
            b"Popup" if placing.standard == Standard::Ua2 => continue,
            b"Link" => "Link",
            b"Widget" => "Form",
            _ => "Annot",
        };
        let area = rectangle(document, dict).map(|area| placed(sheet.view, area));
        let kid = Kid::Annotation(page, index);
        spend(sheet.pieces.len())?;
        let (covered, touched) =
            area.map_or_else(Default::default, |area| covered(plan, page, area));
        if element == "Link"
            && let Some((first, owner)) = covered
                .iter()
                .chain(&touched)
                .find_map(|&at| owners.get(&at).map(|&owner| (at, owner)))
                .filter(|(_, owner)| !in_link(tree, owner.node))
        {
            let node = &tree.nodes[owner.node as usize];
            if node.kind == "Figure" {
                // The picture is what is clicked: it goes into the link.
                let above = node.parent;
                spend(tree.nodes[above as usize].kids.len())?;
                let link = tree.nodes.len() as u32;
                tree.add("Link", above, page);
                tree.nodes[above as usize].kids.pop();
                for kid in &mut tree.nodes[above as usize].kids {
                    if *kid == Kid::Node(owner.node) {
                        *kid = Kid::Node(link);
                    }
                }
                tree.nodes[owner.node as usize].parent = link;
                tree.nodes[link as usize].kids = vec![Kid::Node(owner.node), kid];
                continue;
            }
            spend(node.kids.len())?;
            let link = tree.add("Link", owner.node, page);
            let own: Vec<At> = covered
                .iter()
                .copied()
                .filter(|at| owners.get(at).is_some_and(|other| other.node == owner.node))
                .collect();
            let taken: HashSet<At> = own.iter().copied().collect();
            let kids = &mut tree.nodes[owner.node as usize].kids;
            kids.pop();
            let place = kids.iter().position(|kid| *kid == Kid::Piece(first));
            let place = place.unwrap_or(kids.len());
            if taken.is_empty() {
                // A link on some words of a longer piece comes behind it.
                kids.insert((place + 1).min(kids.len()), Kid::Node(link));
            } else {
                if let Some(kid) = kids.get_mut(place) {
                    *kid = Kid::Node(link);
                }
                kids.retain(|kid| !matches!(kid, Kid::Piece(at) if taken.contains(at)));
            }
            let kids: Vec<(At, u32)> = kids
                .iter()
                .zip(0..)
                .filter_map(|(kid, place)| match kid {
                    Kid::Piece(at) => Some((*at, place)),
                    _ => None,
                })
                .collect();
            for (at, place) in kids {
                owners.insert(
                    at,
                    Owner {
                        node: owner.node,
                        place,
                    },
                );
            }
            tree.fill(link, &own);
            for (at, place) in own.into_iter().zip(0..) {
                owners.insert(at, Owner { node: link, place });
            }
            tree.nodes[link as usize].kids.push(kid);
            continue;
        }
        // On its own, after what stands closest above or beside it.
        spend(placing.tops.of(page).len())?;
        let after = match area {
            Some(area) => placing.tops.closest(page, area),
            None => placing.tops.last[page as usize],
        };
        let node = tree.add(element, 0, page);
        tree.nodes[0].kids.pop();
        tree.nodes[node as usize].kids.push(kid);
        placing.late.push((after, node));
    }
    Ok(())
}

/// The pieces an area covers for the larger part, and the text it covers a
/// smaller part of when there are none.
fn covered(plan: &TagPlan, page: u32, area: Area) -> (Vec<At>, Option<At>) {
    let sheet = &plan.sheets[page as usize];
    let mut out = Vec::new();
    let mut best: Option<(f32, At)> = None;
    for (index, piece) in (0..).zip(&sheet.pieces) {
        let own = piece.bounds;
        if matches!(piece.ink, Ink::Drawing { .. }) || piece.artifact {
            continue;
        }
        let wide = own[2].min(area[2]) - own[0].max(area[0]);
        let high = own[3].min(area[3]) - own[1].max(area[1]);
        let size = (own[2] - own[0]) * (own[3] - own[1]);
        if wide <= 0.0 || high <= 0.0 || size <= 0.0 {
            continue;
        }
        let part = wide * high / size;
        // The line above reaches into many links; its middle does not.
        let middle = f32::midpoint(own[1], own[3]);
        if middle < area[1] || middle > area[3] {
            continue;
        }
        if part >= LINK_COVER {
            out.push((page, index));
        } else if matches!(piece.ink, Ink::Text(_)) && best.is_none_or(|(most, _)| part > most) {
            best = Some((part, (page, index)));
        }
    }
    let best = best.filter(|_| out.is_empty()).map(|(_, at)| at);
    (out, best)
}

/// The elements right under the document, by page, for annotations that
/// cover nothing.
struct Tops {
    /// Place of each page in `elements`, and the last element up to there.
    pages: Vec<Range<usize>>,
    elements: Vec<(u32, Area)>,
    last: Vec<Option<u32>>,
}

impl Tops {
    fn new(plan: &TagPlan, tree: &Tree) -> Self {
        let mut by_page: Vec<Vec<u32>> = vec![Vec::new(); plan.pages.len()];
        for kid in &tree.nodes[0].kids {
            if let Kid::Node(node) = *kid {
                by_page[tree.nodes[node as usize].page as usize].push(node);
            }
        }
        let mut out = Self {
            pages: Vec::with_capacity(by_page.len()),
            elements: Vec::new(),
            last: Vec::with_capacity(by_page.len()),
        };
        let mut last = None;
        for ((page, nodes), sheet) in (0..).zip(by_page).zip(&plan.sheets) {
            let start = out.elements.len();
            last = nodes.last().copied().or(last);
            for node in nodes {
                let mut pieces = Vec::new();
                pieces_of(tree, node, page, &mut pieces);
                if !pieces.is_empty() {
                    out.elements
                        .push((node, bounds_of(sheet, pieces.into_iter())));
                }
            }
            out.pages.push(start..out.elements.len());
            out.last.push(last);
        }
        out
    }

    fn of(&self, page: u32) -> &[(u32, Area)] {
        &self.elements[self.pages[page as usize].clone()]
    }

    /// The element that an area belongs behind.
    fn closest(&self, page: u32, area: Area) -> Option<u32> {
        let mut best: Option<(f32, u32)> = None;
        for &(node, own) in self.of(page) {
            let gap =
                |low: f32, high: f32, from: f32, to: f32| (from - high).max(low - to).max(0.0);
            let beside = gap(own[0], own[2], area[0], area[2]);
            let above = gap(own[1], own[3], area[1], area[3]);
            // What comes before is above, or on the left on the same line.
            let before = own[1] >= area[3] - 4.0 || own[0] <= area[0];
            let distance = beside + 2.0 * above + if before { 0.0 } else { 500.0 };
            if best.is_none_or(|(least, _)| distance <= least) {
                best = Some((distance, node));
            }
        }
        best.map(|(_, node)| node).or(self.last[page as usize])
    }
}

/// Puts elements made for annotations behind the elements they were found
/// to belong to. `None` stands for the start of the document.
fn insert_behind(tree: &mut Tree, late: Vec<(Option<u32>, u32)>) {
    let mut behind: HashMap<Option<u32>, Vec<u32>> = HashMap::new();
    for (anchor, node) in late {
        // A picture may have gone into a link since.
        let anchor = anchor.map(|mut anchor| {
            while tree.nodes[anchor as usize].parent != 0 {
                anchor = tree.nodes[anchor as usize].parent;
            }
            anchor
        });
        behind.entry(anchor).or_default().push(node);
    }
    let mut kids: Vec<Kid> = Vec::with_capacity(tree.nodes[0].kids.len() + behind.len());
    let mut add = |anchor: Option<u32>, kids: &mut Vec<Kid>| {
        let nodes = behind.remove(&anchor).unwrap_or_default();
        kids.extend(nodes.into_iter().map(Kid::Node));
    };
    add(None, &mut kids);
    for kid in std::mem::take(&mut tree.nodes[0].kids) {
        kids.push(kid);
        if let Kid::Node(node) = kid {
            add(Some(node), &mut kids);
        }
    }
    tree.nodes[0].kids = kids;
}

/// The pieces an element holds on a page. Lists go on over pages.
fn pieces_of(tree: &Tree, node: u32, page: u32, out: &mut Vec<u32>) {
    let mut pending = vec![node];
    while let Some(node) = pending.pop() {
        for kid in &tree.nodes[node as usize].kids {
            match *kid {
                Kid::Piece((of, piece)) if of == page => out.push(piece),
                Kid::Node(node) => pending.push(node),
                Kid::Piece(_) | Kid::Annotation(..) => {}
            }
        }
    }
}

/// Content of one source with its marks, and the element of each mark.
struct Marked {
    content: Vec<u8>,
    /// By marked-content identifier.
    owners: Vec<u32>,
}

/// Operations that a mark may not reach across.
fn breaks(op: &Operation) -> bool {
    matches!(
        op.operator.as_slice(),
        b"BT" | b"ET" | b"BMC" | b"BDC" | b"EMC" | b"q" | b"Q"
    )
}

/// `op` without a marked-content identifier, when it has one. Documents that
/// lost their tags often keep those.
fn without_identifier(
    document: &Document<'_>,
    resources: Option<&Dictionary<'_>>,
    op: &Operation,
) -> Option<Operation> {
    if op.operator != b"BDC" {
        return None;
    }
    let [tag, properties] = op.operands.as_slice() else {
        return None;
    };
    let dict = match properties {
        Object::Dictionary(dict) => dict.clone(),
        Object::Name(name) => resources?
            .get_deref(b"Properties", document)
            .ok()?
            .as_dict()
            .ok()?
            .get_deref(name, document)
            .ok()?
            .as_dict()
            .ok()?
            .clone()
            .into_owned(),
        _ => return None,
    };
    if !dict.has(b"MCID") {
        return None;
    }
    let mut kept = Dictionary::new();
    for (key, value) in dict.iter() {
        if key != b"MCID" && !matches!(value, Object::Reference(_)) {
            kept.set(key.to_vec(), value.clone());
        }
    }
    Some(Operation {
        operator: b"BDC".to_vec(),
        operands: vec![tag.clone(), Object::Dictionary(kept)],
    })
}

/// One mark to write: over which operations, and for which element.
struct Mark {
    operations: Range<usize>,
    /// Element, and place there of the last piece.
    owner: Option<Owner>,
}

fn mark(
    plan: &TagPlan,
    document: &Document<'_>,
    source: usize,
    tree: &Tree,
    owners: &HashMap<At, Owner>,
    starts: &mut HashMap<At, (u32, u32)>,
) -> Result<Marked, TagError> {
    let from = &plan.sources[source];
    let (bytes, resources) = source_content(plan, document, source)?;
    if bytes.len() != from.len {
        return Err(TagError::Changed);
    }
    let (operations, ends) = parse(&bytes)?;
    let mut marks: Vec<Mark> = Vec::new();
    let mut identifiers = Vec::new();
    let sheet = &plan.sheets[from.page as usize];
    for (index, piece) in (0..).zip(&sheet.pieces) {
        if piece.source as usize != source || piece.artifact {
            continue;
        }
        let at = (from.page, index);
        let range = piece.operations.start as usize..piece.operations.end as usize;
        if range.end > operations.len() {
            return Err(TagError::Changed);
        }
        let owner = owners.get(&at).copied();
        if let Some(last) = marks.last_mut() {
            let follows = match (last.owner, owner) {
                (Some(one), Some(two)) => one.node == two.node && one.place + 1 == two.place,
                (None, None) => true,
                _ => false,
            };
            let between = operations.get(last.operations.end..range.start);
            if follows && between.is_some_and(|between| !between.iter().any(breaks)) {
                last.operations.end = range.end;
                last.owner = owner;
                continue;
            }
        }
        if let Some(owner) = owner {
            starts.insert(at, (source as u32, identifiers.len() as u32));
            identifiers.push(owner.node);
        }
        marks.push(Mark {
            operations: range,
            owner,
        });
    }
    let mut content = Vec::with_capacity(bytes.len() + 40 * marks.len());
    let start = |operation: usize| operation.checked_sub(1).map_or(0, |before| ends[before]);
    let mut marks = marks.into_iter().peekable();
    let mut open_until = None;
    let mut identifier = 0;
    for (index, op) in operations.iter().enumerate() {
        if let Some(mark) = marks.next_if(|mark| mark.operations.start == index) {
            content.push(b'\n');
            match mark.owner {
                Some(owner) => {
                    let kind = tree.nodes[owner.node as usize].kind;
                    let mut text = String::new();
                    let _ = write!(text, "/{kind} <</MCID {identifier}>> BDC");
                    content.extend(text.bytes());
                    identifier += 1;
                }
                None => content.extend(b"/Artifact BMC"),
            }
            content.push(b'\n');
            open_until = Some(mark.operations.end);
        }
        match without_identifier(document, resources, op) {
            Some(changed) => {
                content.push(b'\n');
                encode_operation(&mut content, &changed);
            }
            None => content.extend(&bytes[start(index)..ends[index]]),
        }
        if open_until == Some(index + 1) {
            content.extend(b"\nEMC\n");
            open_until = None;
        }
    }
    if marks.next().is_some() || open_until.is_some() {
        return Err(TagError::Content("operations that overlap".into()));
    }
    content.extend(&bytes[start(operations.len())..]);
    Ok(Marked {
        content,
        owners: identifiers,
    })
}

type Content<'d> = (Vec<u8>, Option<&'d Dictionary<'d>>);

fn source_content<'d>(
    plan: &TagPlan,
    document: &'d Document<'_>,
    source: usize,
) -> Result<Content<'d>, TagError> {
    let from = &plan.sources[source];
    if let Some(form) = from.form {
        let stream = document
            .get_object(form)
            .and_then(Object::as_stream)
            .map_err(|_| TagError::Changed)?;
        let resources = stream
            .dict
            .get_deref(b"Resources", document)
            .and_then(Object::as_dict)
            .ok();
        return Ok((stream_content(stream, from.len)?, resources));
    }
    let id = plan.pages[from.page as usize];
    let page = pdfc_content::Page::from_id(document, id).map_err(|_| TagError::Changed)?;
    Ok((page_content(document, page.dict())?, page.resources()))
}

fn check_plan(plan: &TagPlan, document: &Document<'_>) -> Result<(), TagError> {
    if plan.title.trim().is_empty() {
        return Err(TagError::Plan("no title"));
    }
    if !is_language_tag(plan.language.trim().as_bytes()) {
        return Err(TagError::Plan(
            "the language is no language tag, such as `en`",
        ));
    }
    if document.page_ids() != plan.pages {
        return Err(TagError::Changed);
    }
    Ok(())
}

pub(super) fn apply(
    plan: &TagPlan,
    document: &mut Document<'_>,
    standard: Standard,
) -> Result<(), TagError> {
    check_plan(plan, document)?;
    let mut tree = elements(plan, standard)?;
    let mut owners = tree.owners();
    let mut lists: Vec<Vec<Object<'static>>> = Vec::with_capacity(plan.pages.len());
    let mut placing = Placing {
        tops: Tops::new(plan, &tree),
        late: Vec::new(),
        steps: STEPS_MAX,
        standard,
    };
    for (page, &id) in (0..).zip(&plan.pages) {
        let list = annotations(document, id);
        place_annotations(
            plan,
            document,
            &mut tree,
            page,
            &list,
            &mut owners,
            &mut placing,
        )?;
        lists.push(list);
    }
    insert_behind(&mut tree, placing.late);
    // The first piece of each mark, with its source and identifier.
    let mut starts = HashMap::new();
    let marked = (0..plan.sources.len())
        .map(|source| mark(plan, document, source, &tree, &owners, &mut starts))
        .collect::<Result<Vec<Marked>, TagError>>()?;
    // Nothing can fail from here on.
    let mut writer = Writer {
        document,
        plan,
        labels: plan
            .annotations
            .iter()
            .map(|label| ((label.page, label.place), label))
            .collect(),
        shared: HashMap::new(),
        ids: Vec::new(),
        parents: Vec::new(),
    };
    if plan.add_bookmarks {
        writer.add_bookmarks();
    }
    writer.write_elements(&tree, &marked, &starts, lists, standard);
    writer.write_content(marked);
    let root = writer.write_root(&tree, standard);
    writer.write_catalog(root, standard);
    Ok(())
}

/// Takes bookmarks from the front of `headings` while they are deeper than
/// `above`.
fn outline(headings: &mut &[(u32, &Block)], above: u32) -> Vec<Bookmark> {
    let mut out = Vec::new();
    while let Some(((level, block), rest)) = headings.split_first()
        && *level > above
    {
        *headings = rest;
        let mut bookmark = Bookmark::new(block.text.trim(), block.page as usize - 1);
        // Levels go from 1 to 6, so this does not go deep.
        bookmark.children = outline(headings, *level);
        out.push(bookmark);
    }
    out
}

struct Writer<'w, 'a> {
    document: &'w mut Document<'a>,
    plan: &'w TagPlan,
    /// By page and place in the list of its annotations.
    labels: HashMap<(u32, usize), &'w AnnotationLabel>,
    /// What the places of a field without a description say.
    shared: HashMap<ObjectId, Vec<&'w str>>,
    /// Objects of the elements.
    ids: Vec<ObjectId>,
    /// Entries of the parent tree.
    parents: Vec<(i64, Object<'static>)>,
}

impl Writer<'_, '_> {
    /// Bookmarks to the headings, for a document that has none.
    fn add_bookmarks(&mut self) {
        let has_some = self
            .document
            .catalog()
            .is_ok_and(|catalog| catalog.has(b"Outlines"));
        let headings: Vec<(u32, &Block)> = self
            .plan
            .blocks
            .iter()
            .filter_map(|block| match block.kind {
                BlockKind::Heading { level } if !block.text.trim().is_empty() => {
                    Some((level, block))
                }
                _ => None,
            })
            .take(MAX_OUTLINE_ITEMS)
            .collect();
        if has_some || headings.is_empty() {
            return;
        }
        let bookmarks = outline(&mut headings.as_slice(), 0);
        // Only fails without a catalog, or past the limit above.
        if write_bookmarks(self.document, &bookmarks).is_err() {
            return;
        }
        let Some(first) = self.outline_link(None, b"First") else {
            return;
        };
        // In the order of the headings: down first, then on.
        let mut pending = vec![first];
        let mut headings = headings.iter();
        while let Some(id) = pending.pop()
            && let Some((_, block)) = headings.next()
        {
            pending.extend(self.outline_link(Some(id), b"Next"));
            pending.extend(self.outline_link(Some(id), b"First"));
            let [left, _, _, top] = block.bounds.map(|edge| Object::Real(f64::from(edge)));
            let target = vec![
                self.plan.pages[block.page as usize - 1].into(),
                Object::name("XYZ"),
                left,
                top,
                Object::Null,
            ];
            if let Ok(item) = self.document.get_dictionary_mut(id) {
                item.set("Dest", Object::Array(target));
            }
        }
    }

    /// What an outline item, or the outline itself, points to by `key`.
    fn outline_link(&self, item: Option<ObjectId>, key: &[u8]) -> Option<ObjectId> {
        let dict = if let Some(id) = item {
            self.document.get_dictionary(id).ok()?
        } else {
            let catalog = self.document.catalog().ok()?;
            let outline = catalog.get_deref(b"Outlines", self.document).ok()?;
            outline.as_dict().ok()?
        };
        dict.get(key).ok()?.as_reference().ok()
    }

    fn next_key(&self) -> i64 {
        self.parents.len() as i64
    }

    fn write_elements(
        &mut self,
        tree: &Tree,
        marked: &[Marked],
        starts: &HashMap<At, (u32, u32)>,
        mut lists: Vec<Vec<Object<'static>>>,
        standard: Standard,
    ) {
        debug_assert_eq!(
            starts.len(),
            marked
                .iter()
                .map(|marked| marked.owners.len())
                .sum::<usize>()
        );
        self.ids = tree
            .nodes
            .iter()
            .map(|_| self.document.new_object_id())
            .collect();
        // Annotations written into the list itself get an object of their
        // own, since the tree points to them.
        for list in &mut lists {
            for annotation in list {
                if !matches!(annotation, Object::Reference(_)) {
                    let id = self
                        .document
                        .add_object(std::mem::replace(annotation, Object::Null));
                    *annotation = id.into();
                }
            }
        }
        for (index, node) in tree.nodes.iter().enumerate() {
            let mut kids: Vec<Object<'static>> = Vec::with_capacity(node.kids.len());
            for kid in &node.kids {
                match *kid {
                    Kid::Node(node) => kids.push(self.ids[node as usize].into()),
                    Kid::Piece(at) => {
                        if let Some(&(source, identifier)) = starts.get(&at) {
                            kids.push(self.content_item(at.0, source, identifier));
                        }
                    }
                    Kid::Annotation(page, place) => {
                        let object = lists[page as usize][place as usize].clone();
                        if let Ok(id) = object.as_reference() {
                            let key = self.next_key();
                            self.parents.push((key, self.ids[index].into()));
                            self.describe(id, page, place, node, tree);
                            if let Ok(dict) = self.document.get_dictionary_mut(id) {
                                dict.set("StructParent", key);
                            }
                        }
                        kids.push(Object::Dictionary(Dictionary::from_iter([
                            ("Type", Object::name("OBJR")),
                            ("Obj", object),
                            ("Pg", self.plan.pages[page as usize].into()),
                        ])));
                    }
                }
            }
            let mut dict = Dictionary::from_iter([
                ("Type", Object::name("StructElem")),
                ("S", Object::name(node.kind)),
            ]);
            // Written after the root is known for the first element.
            if index > 0 {
                dict.set("P", self.ids[node.parent as usize]);
                dict.set("Pg", self.plan.pages[node.page as usize]);
            }
            if let Some(attributes) = &node.attributes {
                dict.set("A", attributes.clone());
            }
            if let Some(alt) = &node.alt {
                dict.set("Alt", text_object(alt));
            }
            if let Some(actual) = node.actual {
                dict.set("ActualText", text_object(actual));
            }
            match kids.len() {
                0 => {}
                1 => dict.set("K", kids.remove(0)),
                _ => dict.set("K", Object::Array(kids)),
            }
            self.document.objects.insert(self.ids[index], dict.into());
        }
        self.describe_shared();
        for (list, &page) in lists.into_iter().zip(&self.plan.pages) {
            if !list.is_empty()
                && let Ok(page) = self.document.get_dictionary_mut(page)
            {
                page.set("Annots", Object::Array(list));
                page.set("Tabs", Object::name("S"));
            }
        }
        if standard == Standard::Ua2 {
            self.relate_attachments();
            self.point_to_elements(tree);
        }
    }

    fn content_item(&self, page: u32, source: u32, identifier: u32) -> Object<'static> {
        match self.plan.sources[source as usize].form {
            None => Object::Integer(i64::from(identifier)),
            Some(form) => Object::Dictionary(Dictionary::from_iter([
                ("Type", Object::name("MCR")),
                ("Pg", self.plan.pages[page as usize].into()),
                ("Stm", form.into()),
                ("MCID", Object::Integer(i64::from(identifier))),
            ])),
        }
    }

    /// Gives annotations the description they lack.
    fn describe(&mut self, id: ObjectId, page: u32, place: u32, node: &Node, tree: &Tree) {
        let Ok(dict) = self.document.get_dictionary(id) else {
            return;
        };
        let has = |key: &[u8]| {
            dict.get_deref(key, self.document)
                .and_then(Object::as_str)
                .is_ok_and(|text| !text.is_empty())
        };
        match node.kind {
            "Form" => {
                let Some(&label) = self.labels.get(&(page + 1, place as usize)) else {
                    return;
                };
                let description = label.description.trim();
                if description.is_empty() {
                    return;
                }
                let bare = !has(b"Contents");
                let field = field_of(self.document, dict);
                if field.shared
                    && field.description.is_none()
                    && let Some(field) = self.parent_of(id, field.steps)
                {
                    let said = self.shared.entry(field).or_default();
                    if said.len() < SHARED_MAX && !said.contains(&description) {
                        said.push(description);
                    }
                }
                if let Ok(dict) = self.document.get_dictionary_mut(id) {
                    if bare || field.shared {
                        dict.set("Contents", text_object(description));
                    }
                    if !field.shared {
                        dict.set("TU", text_object(description));
                    }
                }
            }
            "Annot" if !has(b"Contents") => {
                let own = self
                    .labels
                    .get(&(page + 1, place as usize))
                    .map(|label| label.description.trim().to_string());
                // A popup shows what the annotation it belongs to says.
                let text = own.or_else(|| {
                    let parent = dict.get_deref(b"Parent", self.document).ok()?;
                    text_at(self.document, parent.as_dict().ok()?, b"Contents")
                });
                if let Some(text) = text.filter(|text| !text.is_empty())
                    && let Ok(dict) = self.document.get_dictionary_mut(id)
                {
                    dict.set("Contents", text_object(&text));
                }
            }
            "Link" if !has(b"Contents") => {
                let mut pieces = Vec::new();
                for kid in &node.kids {
                    match *kid {
                        Kid::Piece((_, piece)) => pieces.push(piece),
                        Kid::Node(node) => pieces_of(tree, node, page, &mut pieces),
                        Kid::Annotation(..) => {}
                    }
                }
                pieces.sort_unstable();
                let shown = super::layout::text_of(&self.plan.sheets[page as usize], &pieces);
                let address = dict
                    .get_deref(b"A", self.document)
                    .and_then(|action| action.as_dict()?.get_deref(b"URI", self.document)?.as_str())
                    .map(|address| String::from_utf8_lossy(address).into_owned());
                let text = Some(shown.trim().to_string())
                    .filter(|text| !text.is_empty())
                    .or(address.ok())
                    .unwrap_or_else(|| "Link".to_string());
                if let Ok(dict) = self.document.get_dictionary_mut(id) {
                    dict.set("Contents", text_object(&text));
                }
            }
            _ => {}
        }
    }

    /// The object `steps` up from a widget.
    fn parent_of(&self, widget: ObjectId, steps: usize) -> Option<ObjectId> {
        let mut id = widget;
        for _ in 0..steps {
            let dict = self.document.get_dictionary(id).ok()?;
            id = dict.get(b"Parent").ok()?.as_reference().ok()?;
        }
        Some(id)
    }

    /// Fields with several places are described by what those say.
    fn describe_shared(&mut self) {
        for (id, said) in std::mem::take(&mut self.shared) {
            if let Ok(field) = self.document.get_dictionary_mut(id) {
                field.set("TU", text_object(&said.join(", ")));
            }
        }
    }

    fn write_content(&mut self, marked: Vec<Marked>) {
        for (source, marked) in self.plan.sources.iter().zip(marked) {
            let key = self.next_key();
            if !marked.owners.is_empty() {
                let owners = marked
                    .owners
                    .iter()
                    .map(|&node| self.ids[node as usize].into())
                    .collect();
                self.parents.push((key, Object::Array(owners)));
            }
            let has_marks = !marked.owners.is_empty();
            let Some(form) = source.form else {
                let mut stream = Stream::new(Dictionary::new(), marked.content);
                stream.compress(COMPRESSION_LEVEL);
                let content = self.document.add_object(Object::Stream(stream));
                let id = self.plan.pages[source.page as usize];
                if let Ok(page) = self.document.get_dictionary_mut(id) {
                    page.set("Contents", content);
                    page.remove(b"StructParents");
                    if has_marks {
                        page.set("StructParents", key);
                    }
                }
                continue;
            };
            if let Ok(Object::Stream(stream)) = self.document.get_object_mut(form) {
                let mut dict = stream.dict.clone();
                for key in [
                    b"Filter".as_slice(),
                    b"DecodeParms",
                    b"StructParents",
                    b"StructParent",
                ] {
                    dict.remove(key);
                }
                if has_marks {
                    dict.set("StructParents", key);
                }
                *stream = Stream::new(dict, marked.content);
                stream.compress(COMPRESSION_LEVEL);
            }
        }
    }

    fn write_root(&mut self, tree: &Tree, standard: Standard) -> ObjectId {
        let next = self.next_key();
        let parents = write_parent_tree(self.document, std::mem::take(&mut self.parents));
        let mut root = Dictionary::from_iter([
            ("Type", Object::name("StructTreeRoot")),
            ("K", Object::Array(vec![self.ids[0].into()])),
            ("ParentTree", parents.into()),
            ("ParentTreeNextKey", Object::Integer(next)),
        ]);
        let namespace = (standard == Standard::Ua2).then(|| {
            self.document.add_object(Dictionary::from_iter([
                ("Type", Object::name("Namespace")),
                ("NS", Object::string_literal(PDF2_NAMESPACE)),
            ]))
        });
        if let Some(namespace) = namespace {
            root.set("Namespaces", Object::Array(vec![namespace.into()]));
        }
        let root = self.document.add_object(root);
        debug_assert_eq!(tree.nodes[0].kind, "Document");
        if let Ok(top) = self.document.get_dictionary_mut(self.ids[0]) {
            top.set("P", root);
            if let Some(namespace) = namespace {
                top.set("NS", namespace);
            }
        }
        root
    }

    fn write_catalog(&mut self, root: ObjectId, standard: Standard) {
        let title = self.plan.title.trim();
        pdfc_ops::metadata::set_info(self.document, "Title", Some(title));
        let packet = pdfc_ops::metadata::read_xmp(self.document)
            .and_then(|packet| super::with_title(&packet, title))
            .unwrap_or_else(|| pdfc_ops::metadata::xmp_from_info(self.document));
        // Only fails without a catalog, which was looked at before.
        let _ = pdfc_ops::metadata::set_xmp(self.document, &packet);
        let preferences = self
            .document
            .catalog()
            .and_then(|catalog| {
                catalog
                    .get_deref(b"ViewerPreferences", self.document)?
                    .as_dict()
            })
            .map(|preferences| preferences.clone().into_owned());
        let mut preferences = preferences.unwrap_or_default();
        preferences.set("DisplayDocTitle", Object::Boolean(true));
        if let Ok(id) = self
            .document
            .trailer
            .get(b"Root")
            .and_then(Object::as_reference)
            && let Ok(catalog) = self.document.get_dictionary_mut(id)
        {
            catalog.set("StructTreeRoot", root);
            catalog.set(
                "MarkInfo",
                Dictionary::from_iter([("Marked", Object::Boolean(true))]),
            );
            catalog.set("Lang", text_object(self.plan.language.trim()));
            catalog.set("ViewerPreferences", preferences);
        }
        if standard == Standard::Ua2 {
            let _ = pdfc_ops::pdf20::upgrade(self.document);
        }
    }

    /// PDF/UA-2: attached files say how they relate to the document, even if
    /// it is not known.
    fn relate_attachments(&mut self) {
        let attached: Vec<(ObjectId, Option<ObjectId>)> = self
            .document
            .objects
            .iter()
            .filter_map(|(&id, object)| {
                let dict = object.as_dict().ok()?;
                let kind = dict.get_deref(b"Subtype", self.document).ok()?;
                let file = dict.get(b"FS").ok()?;
                (kind.as_name().ok()? == b"FileAttachment").then(|| (id, file.as_reference().ok()))
            })
            .collect();
        for (annotation, file) in attached {
            let file = match file {
                Some(file) => self.document.get_dictionary_mut(file).ok(),
                None => match self.document.get_dictionary_mut(annotation) {
                    Ok(dict) => dict.get_mut(b"FS").and_then(Object::as_dict_mut).ok(),
                    Err(_) => None,
                },
            };
            if let Some(file) = file
                && !file.has(b"AFRelationship")
            {
                file.set("AFRelationship", Object::name("Unspecified"));
            }
        }
    }

    /// PDF/UA-2: jumps inside the document lead to elements.
    fn point_to_elements(&mut self, tree: &Tree) {
        let targets = Targets::new(self.document, self.plan, tree, &self.ids);
        let mut changes: Vec<(ObjectId, &'static str, Object<'static>)> = Vec::new();
        for (&id, object) in &self.document.objects {
            let Ok(dict) = object.as_dict() else {
                continue;
            };
            let is_bookmark = dict.has(b"Title") && dict.has(b"Parent");
            // Buttons jump as well.
            let is_annotation = dict.has(b"Subtype") && dict.has(b"Rect");
            if !is_bookmark && !is_annotation {
                continue;
            }
            if let Ok(target) = dict.get(b"Dest") {
                if let Some(element) = targets.find(self.document, target) {
                    changes.push((id, "Dest", element));
                }
            } else if let Some(action) = dict
                .get_deref(b"A", self.document)
                .ok()
                .and_then(|action| self.jump(action, &targets))
            {
                changes.push((id, "A", action));
            }
        }
        if let Ok(id) = self
            .document
            .trailer
            .get(b"Root")
            .and_then(Object::as_reference)
            && let Ok(catalog) = self.document.get_dictionary(id)
            && let Ok(open) = catalog.get_deref(b"OpenAction", self.document)
        {
            let changed = match open {
                Object::Dictionary(_) => self.jump(open, &targets),
                _ => targets.find(self.document, open),
            };
            changes.extend(changed.map(|changed| (id, "OpenAction", changed)));
        }
        for (id, key, value) in changes {
            if let Ok(dict) = self.document.get_dictionary_mut(id) {
                dict.set(key, value);
            }
        }
    }

    /// A `GoTo` action with the element it leads to.
    fn jump(&self, action: &Object<'_>, targets: &Targets<'_>) -> Option<Object<'static>> {
        let action = action.as_dict().ok()?;
        let kind = action.get_deref(b"S", self.document).ok()?.as_name().ok()?;
        if kind != b"GoTo" || action.has(b"SD") {
            return None;
        }
        let element = targets.find(self.document, action.get(b"D").ok()?)?;
        let mut action = action.clone().into_owned();
        action.set("SD", element);
        Some(Object::Dictionary(action))
    }
}

/// Finds the element at a place of a page.
struct Targets<'p> {
    plan: &'p TagPlan,
    pages: HashMap<ObjectId, u32>,
    /// Named destinations.
    named: HashMap<Vec<u8>, Object<'static>>,
    /// For each page the elements with their upper edge, as shown.
    elements: Vec<Vec<(f32, ObjectId)>>,
    root: ObjectId,
}

impl<'p> Targets<'p> {
    fn new(document: &Document<'_>, plan: &'p TagPlan, tree: &Tree, ids: &[ObjectId]) -> Self {
        let mut named = HashMap::new();
        if let Ok(catalog) = document.catalog() {
            if let Ok(tree) = catalog
                .get_deref(b"Names", document)
                .and_then(|names| names.as_dict()?.get(b"Dests"))
            {
                let entries = read_name_tree(document, tree).into_iter();
                named.extend(entries.map(|(name, target)| (name, target.into_owned())));
            }
            if let Ok(old) = catalog
                .get_deref(b"Dests", document)
                .and_then(Object::as_dict)
            {
                let entries = old.iter();
                named.extend(
                    entries.map(|(name, target)| (name.to_vec(), target.clone().into_owned())),
                );
            }
        }
        let mut elements = vec![Vec::new(); plan.pages.len()];
        for kid in &tree.nodes[0].kids {
            let Kid::Node(node) = *kid else {
                continue;
            };
            let page = tree.nodes[node as usize].page;
            let mut pieces = Vec::new();
            pieces_of(tree, node, page, &mut pieces);
            if !pieces.is_empty() {
                let area = bounds_of(&plan.sheets[page as usize], pieces.into_iter());
                elements[page as usize].push((area[3], ids[node as usize]));
            }
        }
        Self {
            plan,
            pages: plan.pages.iter().copied().zip(0..).collect(),
            named,
            elements,
            root: ids[0],
        }
    }

    /// `target` with the element at its place in place of its page. `None`
    /// when it does not lead to a page of this document.
    fn find(&self, document: &Document<'_>, target: &Object<'_>) -> Option<Object<'static>> {
        let destination = self.resolve(document, target)?;
        let page = *self.pages.get(&destination.first()?.as_reference().ok()?)?;
        let kind = destination
            .get(1)
            .and_then(|kind| kind.as_name().ok())
            .unwrap_or_default();
        let top = match kind {
            b"XYZ" => destination.get(3),
            b"FitH" | b"FitBH" => destination.get(2),
            b"FitR" => destination.get(5),
            _ => None,
        }
        .and_then(|top| document.dereference(top).as_f64().ok());
        let view = self.plan.sheets[page as usize].view;
        let elements = &self.elements[page as usize];
        let element = top
            .and_then(|top| {
                let top = placed(view, [0.0, top as f32, 0.0, top as f32])[3];
                elements
                    .iter()
                    .filter(|(upper, _)| *upper <= top + 6.0)
                    .max_by(|a, b| a.0.total_cmp(&b.0))
            })
            .or(elements.first())
            .map_or(self.root, |(_, element)| *element);
        let mut destination = destination;
        destination[0] = element.into();
        Some(Object::Array(destination))
    }

    /// The array a destination stands for, looking up its name.
    fn resolve(
        &self,
        document: &Document<'_>,
        target: &Object<'_>,
    ) -> Option<Vec<Object<'static>>> {
        let target = document.dereference(target);
        let target = match target {
            Object::String(..) | Object::Name(_) => {
                let name = target.as_str().or_else(|_| target.as_name()).ok()?;
                document.dereference(self.named.get(name)?)
            }
            other => other,
        };
        let items = match target {
            Object::Dictionary(dict) => dict.get_deref(b"D", document).ok()?.as_array().ok()?,
            other => other.as_array().ok()?,
        };
        Some(items.iter().map(|item| item.clone().into_owned()).collect())
    }
}
