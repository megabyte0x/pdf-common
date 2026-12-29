//! Tagged output for PDF/UA: a structure tree built next to the drawing.
//!
//! [`Builder::start_tagging`] turns it on. From then on every drawing call
//! belongs to the tag chosen with [`Builder::select_tag`] or to an artifact
//! chosen with [`Builder::select_artifact`]; drawing with neither is an
//! error, so no content can end up without a tag. Without that call the
//! builder writes the same bytes as before.
//!
//! The builder refuses what software can tell is wrong: skipped heading
//! levels, misplaced table and list parts, figures and formulas without
//! alternative text, fonts that are not embedded, and copied pages, whose
//! content it cannot tag. It cannot tell whether a description, a reading
//! order or the choice of a tag is right. Those need a person.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::atomic::{AtomicU64, Ordering};

use pdfc_core::{Dictionary, Object, ObjectId};
use pdfc_ops::{structure, text::text_object};

use super::forms::Forms;
use super::{Builder, Error, Result, valid};

/// Most tags in one document.
pub const TAGS_MAX: usize = 1 << 20;
/// Deepest tag nesting.
pub const TAG_DEPTH_MAX: usize = 256;
/// Most marked-content sequences on one page.
pub const PAGE_MARKS_MAX: usize = 100_000;
/// Longest title, description or link address, in UTF-8 bytes.
pub const TAG_TEXT_BYTES_MAX: usize = 65_535;
/// Most rows or columns one table cell may span.
pub const CELL_SPAN_MAX: u16 = 1_024;
/// Bytes charged to the document budget per tag.
const TAG_COST_BYTES: usize = 512;

/// The accessibility standard a tagged document is written for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UaPart {
    /// ISO 14289-1, on PDF 1.7.
    Ua1,
    /// ISO 14289-2, on PDF 2.0.
    Ua2,
}

/// A tag of the builder that made it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tag {
    owner: u64,
    index: u32,
}

/// Which cells a table header describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// The rest of its row.
    Row,
    /// The rest of its column.
    Column,
    /// Both.
    Both,
}

/// How the items of a list are numbered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListNumbering {
    /// Bullets.
    Disc,
    /// 1, 2, 3.
    Decimal,
    /// i, ii, iii.
    LowerRoman,
    /// a, b, c.
    LowerAlpha,
    /// No visible labels.
    None,
}

/// What a tag stands for (ISO 32000-1 §14.8.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Role<'t> {
    /// A part of the document.
    Part,
    /// A section.
    Section,
    /// A block without other meaning.
    Division,
    /// A paragraph.
    Paragraph,
    /// A heading of level 1 to 6. `title` names it in the bookmarks.
    Heading {
        /// 1 for the highest level.
        level: u8,
        /// The heading's text, for the bookmarks. Empty: no bookmark.
        title: &'t str,
    },
    /// Quoted text set as a block.
    BlockQuote,
    /// A list. Its kids are items, nested lists and a leading caption.
    List(ListNumbering),
    /// A list item, holding a label and a body.
    ListItem,
    /// The label of a list item or note.
    Label,
    /// The body of a list item.
    ListBody,
    /// A table. Its kids are rows, or row groups, and a caption.
    Table,
    /// The header rows of a table.
    TableHead,
    /// The body rows of a table.
    TableBody,
    /// The footer rows of a table.
    TableFoot,
    /// A table row.
    Row,
    /// A header cell.
    HeaderCell {
        /// The cells it describes.
        scope: Scope,
        /// Columns covered.
        columns: u16,
        /// Rows covered.
        rows: u16,
    },
    /// A data cell.
    Cell {
        /// Columns covered.
        columns: u16,
        /// Rows covered.
        rows: u16,
    },
    /// A caption, inside the table, list or figure it describes.
    Caption,
    /// A run of text, for example in another language.
    Span,
    /// Computer code.
    Code,
    /// A link. Draw its text, then call [`Builder::link`].
    Link,
    /// A form field. Call [`Builder::field`] for it, and draw its label into
    /// another tag.
    Form,
    /// A comment, marked text or attached file. Draw the text it is about,
    /// if any, then call [`Builder::annotate`].
    Annotation,
    /// A footnote or endnote.
    Note,
    /// A picture, with a description for people who cannot see it.
    Figure {
        /// The description.
        alt: &'t str,
    },
    /// A formula, with a spoken form.
    Formula {
        /// The spoken form.
        alt: &'t str,
    },
}

/// Content that is not part of the document's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Artifact {
    /// Rules, boxes and other decoration.
    Layout,
    /// A running header.
    Header,
    /// A running footer, such as a page number.
    Footer,
    /// A background.
    Background,
}

impl Artifact {
    const fn operator(self) -> &'static str {
        match self {
            Self::Layout => "/Artifact <</Type /Layout>> BDC\n",
            Self::Header => "/Artifact <</Type /Pagination /Subtype /Header>> BDC\n",
            Self::Footer => "/Artifact <</Type /Pagination /Subtype /Footer>> BDC\n",
            Self::Background => "/Artifact <</Type /Background>> BDC\n",
        }
    }
}

/// Where a link leads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkTarget<'t> {
    /// A web address or other URI.
    Uri(&'t str),
    /// The content of a tag of this document.
    Tag(Tag),
}

/// Structure type and what the builder checks about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Block(&'static str),
    Heading(u8),
    List,
    Item,
    Label,
    ListBody,
    Table,
    Group(&'static str),
    Row,
    Cell(&'static str),
    Caption,
    Link,
    Form,
    Annotation,
    Note,
    Figure(&'static str),
}

impl Kind {
    /// The structure type name.
    const fn name(self) -> &'static str {
        match self {
            Self::Block(name) | Self::Group(name) | Self::Cell(name) | Self::Figure(name) => name,
            Self::Heading(1) => "H1",
            Self::Heading(2) => "H2",
            Self::Heading(3) => "H3",
            Self::Heading(4) => "H4",
            Self::Heading(5) => "H5",
            Self::Heading(_) => "H6",
            Self::List => "L",
            Self::Item => "LI",
            Self::Label => "Lbl",
            Self::ListBody => "LBody",
            Self::Table => "Table",
            Self::Row => "TR",
            Self::Caption => "Caption",
            Self::Link => "Link",
            Self::Form => "Form",
            Self::Annotation => "Annot",
            Self::Note => "Note",
        }
    }

    /// Kinds that only hold particular kids, and never content of their own.
    const fn is_container(self) -> bool {
        matches!(
            self,
            Self::List | Self::Item | Self::Table | Self::Group(_) | Self::Row | Self::Form
        )
    }

    /// `true` when `self` may stand directly under `parent`.
    const fn fits(self, parent: Self) -> bool {
        match self {
            Self::Item => matches!(parent, Self::List),
            Self::ListBody => matches!(parent, Self::Item),
            Self::Label => matches!(parent, Self::Item) || !parent.is_container(),
            Self::Group(_) => matches!(parent, Self::Table),
            Self::Row => matches!(parent, Self::Table | Self::Group(_)),
            Self::Cell(_) => matches!(parent, Self::Row),
            Self::Caption => matches!(parent, Self::Table | Self::List | Self::Figure(_)),
            Self::List => matches!(parent, Self::List) || !parent.is_container(),
            _ => !parent.is_container(),
        }
    }
}

enum Kid {
    Tag(u32),
    Mark { page: u32, id: u32 },
    Object { page: u32, id: ObjectId },
}

struct Node {
    kind: Kind,
    parent: u32,
    depth: u16,
    kids: Vec<Kid>,
    /// `/A`, `/Alt`, `/T` and other entries besides the links of the tree.
    entries: Vec<(&'static str, Object<'static>)>,
}

/// What drawing calls belong to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Selected {
    Nothing,
    Tag(u32),
    Artifact(Artifact),
}

/// The marked-content sequence open at the end of a page's commands.
#[derive(Default)]
pub(super) struct Marks {
    open: Option<Selected>,
    /// The tag of each sequence, by its identifier.
    owners: Vec<u32>,
}

pub(super) struct Tags {
    owner: u64,
    part: UaPart,
    selected: Selected,
    nodes: Vec<Node>,
    heading: u8,
    /// Annotations and the tags that hold them.
    links: Vec<(ObjectId, u32)>,
    /// Link annotations and the tags they lead to.
    jumps: Vec<(ObjectId, u32)>,
    /// Pairs of tags whose `/Ref` entries name each other.
    references: Vec<(u32, u32)>,
    pub(super) forms: Forms,
}

pub(super) fn check_text(text: &str, what: &str) -> Result<()> {
    if text.len() > TAG_TEXT_BYTES_MAX {
        return Err(Error::Limit("tag text"));
    }
    if text.trim().is_empty() {
        return Err(Error::Invalid(format!("empty {what}")));
    }
    Ok(())
}

/// `true` for a well-formed language tag such as `en-US` (RFC 3066 form).
fn is_language(text: &str) -> bool {
    text.len() <= 64
        && text.split('-').enumerate().all(|(index, part)| {
            (1..=8).contains(&part.len())
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphabetic() || (index > 0 && b.is_ascii_digit()))
        })
}

impl Tags {
    fn node(&self, tag: Tag) -> Result<u32> {
        if tag.owner == self.owner && (tag.index as usize) < self.nodes.len() {
            Ok(tag.index)
        } else {
            Err(Error::Invalid("tag of another builder".into()))
        }
    }
}

impl Builder {
    /// Turns on tagging for a new document and returns its root tag.
    ///
    /// `title` is shown in the window's title bar and `language` is the
    /// main language, such as `en-US`. The output carries the PDF/UA
    /// identifier of `part`. That is a claim about the whole document, so
    /// check it with a validator and a person before relying on it.
    ///
    /// # Errors
    /// Rejects a builder that already has pages or tags, an empty title and
    /// a malformed language.
    ///
    /// # Examples
    /// ```no_run
    /// use pdfc_build::{Builder, Role, UaPart};
    /// # fn main() -> pdfc_build::Result<()> {
    /// let mut pdf = Builder::new();
    /// let font = pdf.embed_font(&std::fs::read("font.ttf").unwrap(), "Hello")?;
    /// let root = pdf.start_tagging(UaPart::Ua1, "Greeting", "en")?;
    /// let page = pdf.add_page(595., 842.)?;
    /// let heading = pdf.tag(root, Role::Heading { level: 1, title: "Hello" })?;
    /// pdf.select_tag(heading)?;
    /// pdf.text(page, &font, 24., [72., 760.], [0.; 3], "Hello")?;
    /// let bytes = pdf.save()?;
    /// # Ok(()) }
    /// ```
    pub fn start_tagging(&mut self, part: UaPart, title: &str, language: &str) -> Result<Tag> {
        static OWNERS: AtomicU64 = AtomicU64::new(0);
        if self.tags.is_some() || !self.pages.is_empty() {
            return Err(Error::Invalid(
                "tagging starts before the first page".into(),
            ));
        }
        check_text(title, "title")?;
        if !is_language(language) {
            return Err(Error::Invalid("language tag".into()));
        }
        self.charge(title.len() * 8 + 8192)?;
        self.info("Title", title)?;
        let identifier = match part {
            UaPart::Ua1 => ("1", None),
            UaPart::Ua2 => ("2", Some("2024")),
        };
        self.xmp(&structure::accessibility_xmp(Some(title), Some(identifier)))?;
        if part == UaPart::Ua2 {
            self.pdf.set_version("2.0")?;
        }
        let catalog = self.pdf.trailer.get(b"Root")?.as_reference()?;
        let catalog = self.pdf.get_dictionary_mut(catalog)?;
        catalog.set("Lang", Object::string_literal(language));
        catalog.set(
            "MarkInfo",
            Dictionary::from_iter([("Marked", Object::Boolean(true))]),
        );
        catalog.set(
            "ViewerPreferences",
            Dictionary::from_iter([("DisplayDocTitle", Object::Boolean(true))]),
        );
        let owner = OWNERS.fetch_add(1, Ordering::Relaxed);
        self.tags = Some(Box::new(Tags {
            owner,
            part,
            selected: Selected::Nothing,
            nodes: vec![Node {
                kind: Kind::Block("Document"),
                parent: 0,
                depth: 1,
                kids: Vec::new(),
                entries: Vec::new(),
            }],
            heading: 0,
            links: Vec::new(),
            jumps: Vec::new(),
            references: Vec::new(),
            forms: Forms::default(),
        }));
        Ok(Tag { owner, index: 0 })
    }

    pub(super) fn tags(&mut self) -> Result<&mut Tags> {
        self.tags
            .as_deref_mut()
            .ok_or_else(|| Error::Invalid("tagging is off".into()))
    }

    /// Adds a tag as the last kid of `parent`. Tags are read in the order in
    /// which they, and the content drawn in them, are added.
    ///
    /// # Errors
    /// Rejects a tag that may not stand under `parent`, a heading that skips
    /// a level, empty alternative text, zero or oversized cell spans, tags
    /// of another builder and exhausted limits.
    pub fn tag(&mut self, parent: Tag, role: Role<'_>) -> Result<Tag> {
        let tags = self.tags()?;
        let owner = tags.owner;
        let above = tags.node(parent)?;
        let (kind, entries, cost) = describe(role, tags.part)?;
        let holder = &tags.nodes[above as usize];
        if !kind.fits(holder.kind) {
            return Err(Error::Invalid(format!(
                "{} may not stand under {}",
                kind.name(),
                holder.kind.name()
            )));
        }
        if matches!(kind, Kind::Caption) && !holder.kids.is_empty() {
            return Err(Error::Invalid("a caption comes first".into()));
        }
        if tags.nodes.len() >= TAGS_MAX || usize::from(holder.depth) >= TAG_DEPTH_MAX {
            return Err(Error::Limit("tags"));
        }
        let depth = holder.depth + 1;
        if matches!(kind, Kind::Heading(level) if level > tags.heading + 1) {
            return Err(Error::Invalid("skipped heading level".into()));
        }
        self.charge(TAG_COST_BYTES + cost)?;
        let tags = self.tags()?;
        if let Kind::Heading(level) = kind {
            tags.heading = level;
        }
        let index = tags.nodes.len() as u32;
        tags.nodes.push(Node {
            kind,
            parent: above,
            depth,
            kids: Vec::new(),
            entries,
        });
        tags.nodes[above as usize].kids.push(Kid::Tag(index));
        Ok(Tag { owner, index })
    }

    /// Sets the language of a tag that differs from the document's.
    ///
    /// # Errors
    /// Rejects malformed languages and tags of another builder.
    pub fn tag_language(&mut self, tag: Tag, language: &str) -> Result<()> {
        if !is_language(language) {
            return Err(Error::Invalid("language tag".into()));
        }
        self.charge(language.len() + 16)?;
        let tags = self.tags()?;
        let index = tags.node(tag)?;
        let entries = &mut tags.nodes[index as usize].entries;
        entries.retain(|(key, _)| *key != "Lang");
        entries.push(("Lang", Object::string_literal(language)));
        Ok(())
    }

    /// Ties a note to the tag that refers to it, usually a
    /// [`Role::Label`] or [`Role::Span`] around the note's number.
    ///
    /// # Errors
    /// Rejects targets that are not notes, tags of another builder and
    /// exhausted budgets.
    pub fn refer_to_note(&mut self, from: Tag, note: Tag) -> Result<()> {
        self.charge(64)?;
        let tags = self.tags()?;
        let (from, note) = (tags.node(from)?, tags.node(note)?);
        if tags.nodes[note as usize].kind != Kind::Note {
            return Err(Error::Invalid("the target is not a note".into()));
        }
        tags.references.push((from, note));
        Ok(())
    }

    /// Puts the content drawn from now on into `tag`, on any page.
    ///
    /// # Errors
    /// Rejects tags that hold only other tags, such as rows and lists, and
    /// tags of another builder.
    pub fn select_tag(&mut self, tag: Tag) -> Result<()> {
        let tags = self.tags()?;
        let index = tags.node(tag)?;
        let kind = tags.nodes[index as usize].kind;
        if kind.is_container() || index == 0 {
            return Err(Error::Invalid(format!("{} holds only tags", kind.name())));
        }
        tags.selected = Selected::Tag(index);
        Ok(())
    }

    /// Marks the content drawn from now on as decoration that assistive
    /// technology skips.
    ///
    /// # Errors
    /// Rejects a builder without tagging.
    pub fn select_artifact(&mut self, artifact: Artifact) -> Result<()> {
        self.tags()?.selected = Selected::Artifact(artifact);
        Ok(())
    }

    /// Opens the selected tag's marked content on page `i` unless it is
    /// open already. Does nothing without tagging.
    #[inline]
    pub(super) fn mark(&mut self, i: usize) -> Result<()> {
        if self.tags.is_none() {
            return Ok(());
        }
        self.mark_selected(i)
    }

    fn mark_selected(&mut self, i: usize) -> Result<()> {
        self.page(i)?;
        let Some(tags) = self.tags.as_deref_mut() else {
            return Ok(());
        };
        let selected = tags.selected;
        let page = &mut self.pages[i];
        if page.marks.open == Some(selected) {
            return Ok(());
        }
        if selected == Selected::Nothing {
            return Err(Error::Invalid("content outside a tag".into()));
        }
        if page.marks.owners.len() >= PAGE_MARKS_MAX {
            return Err(Error::Limit("marked content"));
        }
        let left = page.after_operands(4)?;
        self.remaining = self
            .remaining
            .checked_sub(128)
            .ok_or(Error::Limit("document budget"))?;
        page.operands_left = left;
        page.close_mark();
        match selected {
            Selected::Tag(index) => {
                let id = page.marks.owners.len() as u32;
                let node = &mut tags.nodes[index as usize];
                let _ = writeln!(page.pending, "/{} <</MCID {id}>> BDC", node.kind.name());
                node.kids.push(Kid::Mark { page: i as u32, id });
                page.marks.owners.push(index);
            }
            Selected::Artifact(artifact) => page.pending.push_str(artifact.operator()),
            Selected::Nothing => {}
        }
        page.marks.open = Some(selected);
        self.last_text = None;
        Ok(())
    }

    /// Adds a clickable area `[x, y, width, height]` on page `i` to a
    /// [`Role::Link`] tag. `description` tells where the link leads.
    ///
    /// # Errors
    /// Rejects other tags, an empty description or address, invalid
    /// geometry, unknown pages and exhausted budgets.
    pub fn link(
        &mut self,
        i: usize,
        tag: Tag,
        [x, y, width, height]: [f64; 4],
        target: LinkTarget<'_>,
        description: &str,
    ) -> Result<()> {
        self.page(i)?;
        valid(&[x, y, width, height])?;
        if width <= 0. || height <= 0. {
            return Err(Error::Invalid("link area".into()));
        }
        check_text(description, "link description")?;
        let tags = self.tags()?;
        let index = tags.node(tag)?;
        if tags.nodes[index as usize].kind != Kind::Link {
            return Err(Error::Invalid("links need a link tag".into()));
        }
        let mut annotation = Dictionary::from_iter([
            ("Type", Object::name("Annot")),
            ("Subtype", Object::name("Link")),
            (
                "Rect",
                Object::Array(vec![
                    x.into(),
                    y.into(),
                    (x + width).into(),
                    (y + height).into(),
                ]),
            ),
            ("Border", Object::Array(vec![0.into(), 0.into(), 0.into()])),
            ("F", Object::Integer(4)),
            ("Contents", text_object(description)),
        ]);
        let mut jump = None;
        match target {
            LinkTarget::Uri(uri) => {
                check_text(uri, "link address")?;
                if !uri.is_ascii() || uri.bytes().any(|b| b <= b' ') {
                    return Err(Error::Invalid(
                        "link address must be ASCII without spaces".into(),
                    ));
                }
                annotation.set(
                    "A",
                    Dictionary::from_iter([
                        ("S", Object::name("URI")),
                        ("URI", Object::string_literal(uri)),
                    ]),
                );
            }
            LinkTarget::Tag(to) => jump = Some(tags.node(to)?),
        }
        self.charge(2048 + 2 * description.len())?;
        let id = self.attach(i, tag, annotation)?;
        self.tags()?.jumps.extend(jump.map(|to| (id, to)));
        Ok(())
    }

    /// Checks that `tag` is of `kind`. A form tag must be empty.
    pub(super) fn annotated(&mut self, tag: Tag, kind: Kind) -> Result<()> {
        let tags = self.tags()?;
        let node = &tags.nodes[tags.node(tag)? as usize];
        if node.kind != kind {
            return Err(Error::Invalid(format!("this needs a {} tag", kind.name())));
        }
        if kind == Kind::Form && !node.kids.is_empty() {
            return Err(Error::Invalid("a form tag holds one field".into()));
        }
        Ok(())
    }

    /// Sets an entry of a tag's element.
    pub(super) fn set_entry(
        &mut self,
        tag: Tag,
        key: &'static str,
        value: Object<'static>,
    ) -> Result<()> {
        let tags = self.tags()?;
        let index = tags.node(tag)?;
        tags.nodes[index as usize].entries.push((key, value));
        Ok(())
    }

    /// Puts an annotation on page `i` and into `tag`.
    pub(super) fn attach(
        &mut self,
        i: usize,
        tag: Tag,
        mut annotation: Dictionary<'static>,
    ) -> Result<ObjectId> {
        let page = self.page(i)?;
        annotation.set("P", page);
        let id = self.pdf.add_object(annotation);
        let dict = self.pdf.get_dictionary_mut(page)?;
        if let Ok(annotations) = dict.get_mut(b"Annots") {
            annotations.as_array_mut()?.push(id.into());
        } else {
            dict.set("Annots", Object::Array(vec![id.into()]));
            dict.set("Tabs", Object::name("S"));
        }
        let tags = self.tags()?;
        let index = tags.node(tag)?;
        let page = i as u32;
        tags.nodes[index as usize]
            .kids
            .push(Kid::Object { page, id });
        tags.links.push((id, index));
        Ok(id)
    }

    /// Refuses content whose tags the builder cannot know.
    pub(super) fn refuse_when_tagging(&self, what: &'static str) -> Result<()> {
        if self.tags.is_some() {
            Err(Error::Unsupported(what))
        } else {
            Ok(())
        }
    }

    /// Writes the structure tree, parent tree and bookmarks.
    pub(super) fn finish_tags(&mut self) -> Result<()> {
        for page in &mut self.pages {
            page.close_mark();
        }
        let Some(mut tags) = self.tags.take() else {
            return Ok(());
        };
        let pages: Vec<ObjectId> = self.pages.iter().map(|page| page.id).collect();
        let root = self.pdf.new_object_id();
        let ids: Vec<ObjectId> = tags
            .nodes
            .iter()
            .map(|_| self.pdf.new_object_id())
            .collect();
        let namespace = (tags.part == UaPart::Ua2).then(|| {
            self.pdf.add_object(Dictionary::from_iter([
                ("Type", Object::name("Namespace")),
                ("NS", Object::string_literal(structure::PDF2_NAMESPACE)),
            ]))
        });
        let bookmarks = collect_bookmarks(&tags);
        self.resolve_jumps(&tags, &ids, &pages)?;
        self.write_bookmarks(&bookmarks, &tags, &ids, &pages)?;
        let mut references: BTreeMap<u32, Vec<Object<'static>>> = BTreeMap::new();
        for &(from, note) in &tags.references {
            references
                .entry(from)
                .or_default()
                .push(ids[note as usize].into());
            references
                .entry(note)
                .or_default()
                .push(ids[from as usize].into());
        }
        let mut names = Vec::new();
        for (index, node) in tags.nodes.iter_mut().enumerate() {
            let above = if index == 0 {
                root
            } else {
                ids[node.parent as usize]
            };
            let modern = namespace.filter(|_| index == 0 || node.kind == Kind::Note);
            let mut element = node_dictionary(node, above, modern, &ids, &pages);
            if node.kind == Kind::Note {
                let id = format!("note-{index:08}");
                element.set("ID", Object::string_literal(id.clone()));
                names.extend([Object::string_literal(id), ids[index].into()]);
            }
            if let Some(others) = references.remove(&(index as u32)) {
                element.set("Ref", Object::Array(others));
            }
            self.pdf.objects.insert(ids[index], element.into());
        }
        self.finish_forms(&tags.forms)?;
        let parents = self.write_parents(&tags, &ids)?;
        let mut tree = Dictionary::from_iter([
            ("Type", Object::name("StructTreeRoot")),
            ("K", Object::Array(vec![ids[0].into()])),
            ("ParentTree", parents.0.into()),
            ("ParentTreeNextKey", parents.1.into()),
        ]);
        if let Some(namespace) = namespace {
            tree.set("Namespaces", Object::Array(vec![namespace.into()]));
        }
        if !names.is_empty() {
            tree.set(
                "IDTree",
                Dictionary::from_iter([("Names", Object::Array(names))]),
            );
        }
        self.pdf.objects.insert(root, tree.into());
        let catalog = self.pdf.trailer.get(b"Root")?.as_reference()?;
        self.pdf
            .get_dictionary_mut(catalog)?
            .set("StructTreeRoot", root);
        Ok(())
    }

    /// Numbers the pages, then the links, and writes the parent tree.
    fn write_parents(&mut self, tags: &Tags, ids: &[ObjectId]) -> Result<(ObjectId, usize)> {
        let mut entries = Vec::with_capacity(self.pages.len() + tags.links.len());
        for page in &self.pages {
            if page.marks.owners.is_empty() {
                continue;
            }
            let key = entries.len() as i64;
            let owners = page.marks.owners.iter();
            let owners = owners.map(|&owner| ids[owner as usize].into()).collect();
            entries.push((key, Object::Array(owners)));
            self.pdf
                .get_dictionary_mut(page.id)?
                .set("StructParents", key);
        }
        for &(link, owner) in &tags.links {
            let key = entries.len() as i64;
            entries.push((key, ids[owner as usize].into()));
            self.pdf.get_dictionary_mut(link)?.set("StructParent", key);
        }
        let count = entries.len();
        Ok((structure::write_parent_tree(&mut self.pdf, entries), count))
    }

    fn resolve_jumps(&mut self, tags: &Tags, ids: &[ObjectId], pages: &[ObjectId]) -> Result<()> {
        for &(link, to) in &tags.jumps {
            let (key, value) = destination(tags, to, ids, pages)
                .ok_or_else(|| Error::Invalid("a link leads to an empty tag".into()))?;
            self.pdf.get_dictionary_mut(link)?.set(key, value);
        }
        Ok(())
    }

    fn write_bookmarks(
        &mut self,
        bookmarks: &[Bookmark],
        tags: &Tags,
        ids: &[ObjectId],
        pages: &[ObjectId],
    ) -> Result<()> {
        if bookmarks.is_empty() {
            return Ok(());
        }
        let root = self.pdf.new_object_id();
        let items: Vec<ObjectId> = bookmarks.iter().map(|_| self.pdf.new_object_id()).collect();
        let mut dicts: Vec<Dictionary<'static>> = Vec::with_capacity(items.len());
        // Last kid seen so far of each parent; slot 0 is the root.
        let mut last: Vec<Option<usize>> = vec![None; items.len() + 1];
        let mut first: Vec<Option<usize>> = vec![None; items.len() + 1];
        let mut counts = vec![0_i64; items.len() + 1];
        for (index, bookmark) in bookmarks.iter().enumerate() {
            let slot = bookmark.parent.map_or(0, |parent| parent + 1);
            let above = bookmark.parent.map_or(root, |parent| items[parent]);
            let mut item = Dictionary::from_iter([
                ("Title", bookmark.title.clone()),
                ("Parent", above.into()),
            ]);
            if let Some((key, value)) = destination(tags, bookmark.node, ids, pages) {
                item.set(key, value);
            }
            if let Some(before) = last[slot].replace(index) {
                item.set("Prev", items[before]);
                dicts[before].set("Next", items[index]);
            } else {
                first[slot] = Some(index);
            }
            counts[slot] += 1;
            dicts.push(item);
        }
        for (index, mut item) in dicts.into_iter().enumerate() {
            if let (Some(head), Some(tail)) = (first[index + 1], last[index + 1]) {
                item.set("First", items[head]);
                item.set("Last", items[tail]);
                // Negative: closed until the reader opens it.
                item.set("Count", -counts[index + 1]);
            }
            self.pdf.objects.insert(items[index], item.into());
        }
        let mut outline = Dictionary::from_iter([("Type", Object::name("Outlines"))]);
        if let (Some(head), Some(tail)) = (first[0], last[0]) {
            outline.set("First", items[head]);
            outline.set("Last", items[tail]);
        }
        outline.set("Count", counts[0]);
        self.pdf.objects.insert(root, outline.into());
        let catalog = self.pdf.trailer.get(b"Root")?.as_reference()?;
        self.pdf.get_dictionary_mut(catalog)?.set("Outlines", root);
        Ok(())
    }
}

struct Bookmark {
    node: u32,
    title: Object<'static>,
    parent: Option<usize>,
}

/// The titled headings, nested by level.
fn collect_bookmarks(tags: &Tags) -> Vec<Bookmark> {
    let mut found: Vec<Bookmark> = Vec::new();
    // Index of the latest bookmark of each level.
    let mut open: [Option<usize>; 7] = [None; 7];
    for index in reading_order(tags) {
        let node = &tags.nodes[index as usize];
        let Kind::Heading(level) = node.kind else {
            continue;
        };
        let level = usize::from(level);
        open[level..].fill(None);
        let Some((_, title)) = node.entries.iter().find(|(key, _)| *key == "T") else {
            continue;
        };
        let parent = open[..level].iter().rev().find_map(|&above| above);
        open[level] = Some(found.len());
        found.push(Bookmark {
            node: index,
            title: title.clone(),
            parent,
        });
    }
    found
}

/// Tags in reading order, parents before kids.
fn reading_order(tags: &Tags) -> Vec<u32> {
    let mut order = Vec::with_capacity(tags.nodes.len());
    let mut stack = vec![0_u32];
    // Every tag has one parent, so each is pushed once.
    while let Some(index) = stack.pop() {
        order.push(index);
        let kids = tags.nodes[index as usize].kids.iter().rev();
        stack.extend(kids.filter_map(|kid| match kid {
            Kid::Tag(kid) => Some(*kid),
            _ => None,
        }));
    }
    debug_assert_eq!(order.len(), tags.nodes.len());
    order
}

/// The entry that points a link or bookmark at a tag: its element in PDF
/// 2.0, or the page of its first content in PDF 1.7.
fn destination(
    tags: &Tags,
    to: u32,
    ids: &[ObjectId],
    pages: &[ObjectId],
) -> Option<(&'static str, Object<'static>)> {
    let mut stack = vec![to];
    let mut found = None;
    // Every tag has one parent, so each is pushed at most once.
    while let Some(index) = stack.pop() {
        let mut inner = Vec::new();
        for kid in &tags.nodes[index as usize].kids {
            match kid {
                Kid::Mark { page, .. } | Kid::Object { page, .. } => {
                    found = pages.get(*page as usize).copied();
                    break;
                }
                Kid::Tag(kid) => inner.push(*kid),
            }
        }
        if found.is_some() {
            break;
        }
        stack.extend(inner.into_iter().rev());
    }
    let holder = |target: ObjectId| Object::Array(vec![target.into(), Object::name("Fit")]);
    let page = holder(found?);
    Some(match tags.part {
        UaPart::Ua1 => ("Dest", page),
        UaPart::Ua2 => (
            "A",
            Dictionary::from_iter([
                ("S", Object::name("GoTo")),
                ("D", page),
                ("SD", holder(ids[to as usize])),
            ])
            .into(),
        ),
    })
}

fn node_dictionary(
    node: &mut Node,
    above: ObjectId,
    namespace: Option<ObjectId>,
    ids: &[ObjectId],
    pages: &[ObjectId],
) -> Dictionary<'static> {
    let modern_note = namespace.is_some() && node.kind == Kind::Note;
    let name = if modern_note {
        "FENote"
    } else {
        node.kind.name()
    };
    let mut element = Dictionary::with_capacity(5 + node.entries.len());
    element.set("S", Object::name(name));
    element.set("P", above);
    if let Some(namespace) = namespace {
        element.set("NS", namespace);
    }
    // Content on the first page is written as plain numbers.
    let own_page = node.kids.iter().find_map(|kid| match kid {
        Kid::Mark { page, .. } => Some(*page),
        _ => None,
    });
    if let Some(page) = own_page {
        element.set("Pg", pages[page as usize]);
    }
    let mut kids: Vec<Object<'static>> = node
        .kids
        .drain(..)
        .map(|kid| match kid {
            Kid::Tag(index) => ids[index as usize].into(),
            Kid::Mark { page, id } if Some(page) == own_page => id.into(),
            Kid::Mark { page, id } => Dictionary::from_iter([
                ("Type", Object::name("MCR")),
                ("Pg", pages[page as usize].into()),
                ("MCID", id.into()),
            ])
            .into(),
            Kid::Object { page, id } => Dictionary::from_iter([
                ("Type", Object::name("OBJR")),
                ("Pg", pages[page as usize].into()),
                ("Obj", id.into()),
            ])
            .into(),
        })
        .collect();
    match kids.len() {
        0 => {}
        1 => element.set("K", kids.remove(0)),
        _ => element.set("K", Object::Array(kids)),
    }
    for (key, value) in node.entries.drain(..) {
        element.set(key, value);
    }
    element
}

type Described = (Kind, Vec<(&'static str, Object<'static>)>, usize);

/// Checks a role and turns it into a structure type and its entries.
fn describe(role: Role<'_>, part: UaPart) -> Result<Described> {
    let mut entries = Vec::new();
    let mut cost = 0;
    let attributes = |owner: &str, values: Vec<(&'static str, Object<'static>)>| {
        let mut dict = Dictionary::from_iter([("O", Object::name(owner))]);
        for (key, value) in values {
            dict.set(key, value);
        }
        ("A", Object::Dictionary(dict))
    };
    let mut described = |alt: &str, name| {
        check_text(alt, "alternative text")?;
        cost = alt.len() * 4;
        entries.push(("Alt", text_object(alt)));
        Ok::<_, Error>(Kind::Figure(name))
    };
    let kind = match role {
        Role::Part => Kind::Block("Part"),
        Role::Section => Kind::Block("Sect"),
        Role::Division => Kind::Block("Div"),
        Role::Paragraph => Kind::Block("P"),
        Role::BlockQuote => Kind::Block("BlockQuote"),
        Role::Span => Kind::Block("Span"),
        Role::Code => Kind::Block("Code"),
        Role::Heading { level, title } => {
            if !(1..=6).contains(&level) {
                return Err(Error::Invalid("heading level".into()));
            }
            if title.len() > TAG_TEXT_BYTES_MAX {
                return Err(Error::Limit("tag text"));
            }
            if !title.trim().is_empty() {
                cost = title.len() * 8;
                entries.push(("T", text_object(title)));
            }
            Kind::Heading(level)
        }
        Role::List(numbering) => {
            let name = match numbering {
                ListNumbering::Disc => "Disc",
                ListNumbering::Decimal => "Decimal",
                ListNumbering::LowerRoman => "LowerRoman",
                ListNumbering::LowerAlpha => "LowerAlpha",
                ListNumbering::None => "None",
            };
            entries.push(attributes(
                "List",
                vec![("ListNumbering", Object::name(name))],
            ));
            Kind::List
        }
        Role::ListItem => Kind::Item,
        Role::Label => Kind::Label,
        Role::ListBody => Kind::ListBody,
        Role::Table => Kind::Table,
        Role::TableHead => Kind::Group("THead"),
        Role::TableBody => Kind::Group("TBody"),
        Role::TableFoot => Kind::Group("TFoot"),
        Role::Row => Kind::Row,
        Role::HeaderCell { columns, rows, .. } | Role::Cell { columns, rows } => {
            if ![columns, rows]
                .iter()
                .all(|n| (1..=CELL_SPAN_MAX).contains(n))
            {
                return Err(Error::Invalid("cell span".into()));
            }
            let mut values = Vec::new();
            let mut name = "TD";
            if let Role::HeaderCell { scope, .. } = role {
                name = "TH";
                let scope = match scope {
                    Scope::Row => "Row",
                    Scope::Column => "Column",
                    Scope::Both => "Both",
                };
                values.push(("Scope", Object::name(scope)));
            }
            for (key, span) in [("ColSpan", columns), ("RowSpan", rows)] {
                if span > 1 {
                    values.push((key, i64::from(span).into()));
                }
            }
            if !values.is_empty() {
                entries.push(attributes("Table", values));
            }
            Kind::Cell(name)
        }
        Role::Caption => Kind::Caption,
        Role::Link => Kind::Link,
        Role::Form => Kind::Form,
        Role::Annotation => Kind::Annotation,
        Role::Note => {
            if part == UaPart::Ua2 {
                entries.push(attributes(
                    "FENote",
                    vec![("NoteType", Object::name("Footnote"))],
                ));
            }
            Kind::Note
        }
        Role::Figure { alt } => described(alt, "Figure")?,
        Role::Formula { alt } => described(alt, "Formula")?,
    };
    Ok((kind, entries, cost))
}

impl super::Page {
    /// Ends the open marked-content sequence, if any.
    fn close_mark(&mut self) {
        if self.marks.open.take().is_some() {
            self.pending.push_str("EMC\n");
        }
    }
}
