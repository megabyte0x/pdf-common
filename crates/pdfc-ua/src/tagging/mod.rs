//! Gives tags to a PDF that has none.
//!
//! Software can find what looks like a heading, a list or a table, but only
//! a person knows what a picture shows. So this goes in three steps:
//!
//! 1. [`TagPlan::propose`] reads the document and lists its parts in reading
//!    order, each with what it was taken for.
//! 2. You go over the list: describe the figures, correct what was taken for
//!    something else, move parts. [`TagPlan::open_questions`] names what
//!    cannot be left out.
//! 3. [`TagPlan::apply`] writes the tags. The pages look as before.
//!
//! ```no_run
//! use pdfc_ua::tagging::{BlockKind, TagPlan, claim};
//! use pdfc_ua::Standard;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let bytes = std::fs::read("report.pdf")?;
//! let mut document = pdfc_core::Document::load(&bytes)?;
//! let mut plan = TagPlan::propose(&document)?;
//! plan.language = "en".to_string();
//! for block in &mut plan.blocks {
//!     if let BlockKind::Figure { alt } = &mut block.kind {
//!         *alt = format!("What is shown on page {}", block.page);
//!     }
//! }
//! plan.apply(&mut document, Standard::Ua1)?;
//! let report = claim(&mut document, Standard::Ua1)?;
//! println!("{} rules are still broken", report.findings.len());
//! std::fs::write("tagged.pdf", document.save())?;
//! # Ok(())
//! # }
//! ```
//!
//! # What is found
//!
//! * **Headings** by their size, by bold type, and by the bookmarks of the
//!   document, whose levels count for more.
//! * **Paragraphs**, over several lines, and columns read one after the
//!   other.
//! * **Lists** by bullets and numbers, with lists inside lists.
//! * **Tables of contents** by the page numbers at the end of their lines.
//! * **Tables** by the lines between their cells, with merged cells. The
//!   first row is taken for the header. A table without lines comes out as
//!   paragraphs.
//! * **Figures**: images, and drawings with curves or slanted lines.
//! * **Artifacts**: straight lines and areas, page numbers, texts that stand
//!   at the top or bottom of many pages, pictures repeated on many pages and
//!   page backgrounds.
//! * **Links, form fields and other annotations** with the text they belong
//!   to.
//!
//! Text that is missing from a scan stays missing: recognize it first. Fonts
//! are not changed either, and a document whose fonts are not embedded
//! cannot follow PDF/UA.

mod layout;
mod read;
mod tables;
mod write;

use pdfc_core::{Document, Object, ObjectId};
use pdfc_ops::metadata::read_info;
use pdfc_ops::outline::{Bookmark, read_bookmarks};
use pdfc_ops::structure::PDFUA_ID_NAMESPACE;
use pdfc_ops::xmp::read_properties;
use pdfc_raster::{Point, Transform};

use crate::Standard;
use crate::report::Report;
use layout::{At, Finder, Found};
use read::{Area, Ink, NOWHERE, Reader, Sheet, Source, union};
use tables::Grid;

pub use read::{TAG_CONTENT_BYTES_MAX, TAG_PIECES_MAX};

const DC_NAMESPACE: &str = "http://purl.org/dc/elements/1.1/";
/// Deepest bookmark that gives a heading its level.
const HEADING_LEVEL_MAX: u32 = 6;

/// Why a document was not tagged.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TagError {
    /// The document has tags already.
    Tagged,
    /// The document is still encrypted; decrypt it first.
    Encrypted,
    /// The document is signed, and tagging would break the signature.
    Signed,
    /// Content of a page that cannot be read.
    Content(String),
    /// More than a limit allows.
    Limit(&'static str),
    /// Something in the plan that cannot be written.
    Plan(&'static str),
    /// The document is not the one the plan was made for.
    Changed,
}

impl std::fmt::Display for TagError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Tagged => f.write_str("the document has tags already"),
            Self::Encrypted => f.write_str("the document is still encrypted"),
            Self::Signed => f.write_str("the document is signed"),
            Self::Content(reason) => write!(f, "page content that cannot be read: {reason}"),
            Self::Limit(what) => write!(f, "too much to tag: {what}"),
            Self::Plan(what) => write!(f, "the plan cannot be written: {what}"),
            Self::Changed => f.write_str("the document has changed since the plan was made"),
        }
    }
}

impl std::error::Error for TagError {}

/// What a part of the document is.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum BlockKind {
    /// A heading, with its level from 1 to 6.
    Heading {
        /// 1 for the outermost.
        level: u32,
    },
    /// Running text.
    Paragraph,
    /// One item of a list. Items that follow each other make one list.
    ListItem {
        /// Numbered, as opposed to marked with a bullet.
        ordered: bool,
    },
    /// One entry of a table of contents. Entries that follow each other make
    /// one table.
    ContentsEntry,
    /// The caption of the table or figure before or after it.
    Caption,
    /// Quoted text.
    Quote,
    /// Program code.
    Code,
    /// A picture.
    Figure {
        /// What it shows, for those who cannot see it.
        alt: String,
    },
    /// A table that was found by its lines. No other block can be made one.
    Table {
        /// Rows at the top that head the columns.
        header_rows: u32,
        /// Columns at the left that head the rows.
        header_columns: u32,
    },
    /// Decoration, page numbers and the like, which are not read out.
    Artifact,
}

/// A part of the document, with everything that is drawn for it.
#[derive(Clone, Debug)]
pub struct Block {
    /// What it is. Change it where it was taken for something else.
    pub kind: BlockKind,
    /// The text, for you to recognize it by. Changing it has no effect.
    pub text: String,
    /// The page, from 1.
    pub page: u32,
    /// Left, bottom, right and top in the units of the page.
    pub bounds: [f32; 4],
    pieces: Vec<At>,
    /// Pieces of the bullet or number of a list item.
    label: usize,
    grid: Option<Grid>,
}

impl Block {
    /// The texts of the cells of a table, row by row; empty for other
    /// blocks.
    pub fn cells(&self) -> impl Iterator<Item = Vec<&str>> {
        self.grid.iter().flat_map(|grid| {
            grid.rows
                .iter()
                .map(|row| row.iter().map(|cell| cell.text.as_str()).collect())
        })
    }
}

/// What a form field, a comment or another annotation needs said about it.
/// Links describe themselves and are not listed.
#[derive(Clone, Debug, PartialEq)]
pub struct AnnotationLabel {
    /// The kind of annotation, such as `Widget` for a form field, or
    /// `Highlight`.
    pub kind: String,
    /// The name in the form, for a field.
    pub name: String,
    /// The page, from 1.
    pub page: u32,
    /// What the field is for, or what the annotation says. Taken from the
    /// document, or else from the text next to a field and under a
    /// highlight. An annotation that says something already keeps that.
    pub description: String,
    /// Place in the list of the page.
    place: usize,
}

/// Something a person has to answer before the document can follow PDF/UA.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Question {
    /// The document has no title.
    Title,
    /// The language of the document is not known.
    Language,
    /// The figure at this place in [`TagPlan::blocks`] has no description.
    Figure(usize),
    /// The annotation at this place in [`TagPlan::annotations`] has no
    /// description.
    Annotation(usize),
    /// This page, from 1, shows pictures and no text: probably a scan.
    PageWithoutText(u32),
}

/// The parts of a document and what they will be tagged as.
#[derive(Clone, Debug)]
pub struct TagPlan {
    /// The title of the document.
    pub title: String,
    /// The language of the document, such as `en` or `pt-BR`.
    pub language: String,
    /// All parts in reading order. Reorder them, change their kind, or join
    /// two of the same page with [`TagPlan::join`]. A block that is removed
    /// is tagged as an artifact.
    pub blocks: Vec<Block>,
    /// The form fields, comments and other annotations.
    pub annotations: Vec<AnnotationLabel>,
    /// Whether to make bookmarks from the headings when the document has
    /// none. Not done unless you ask for it.
    pub add_bookmarks: bool,
    pages: Vec<ObjectId>,
    sheets: Vec<Sheet>,
    sources: Vec<Source>,
}

fn collect(bookmarks: &[Bookmark], level: u32, out: &mut Vec<(u32, String, u32)>) {
    for bookmark in bookmarks {
        if let Some(page) = bookmark.page {
            out.push((
                page as u32,
                bookmark.title.clone(),
                level.min(HEADING_LEVEL_MAX),
            ));
        }
        if level < HEADING_LEVEL_MAX {
            collect(&bookmark.children, level + 1, out);
        }
    }
}

/// `area` after undoing `view`, which only turns and moves.
fn unplaced(view: Transform, area: Area) -> Area {
    let back = |x: f32, y: f32| {
        let (x, y) = (x - view.e, y - view.f);
        Point {
            x: view.a * x + view.b * y,
            y: view.c * x + view.d * y,
        }
    };
    let (one, two) = (back(area[0], area[1]), back(area[2], area[3]));
    [
        one.x.min(two.x),
        one.y.min(two.y),
        one.x.max(two.x),
        one.y.max(two.y),
    ]
}

fn placed(view: Transform, area: Area) -> Area {
    let (one, two) = (
        view.apply(Point {
            x: area[0],
            y: area[1],
        }),
        view.apply(Point {
            x: area[2],
            y: area[3],
        }),
    );
    [
        one.x.min(two.x),
        one.y.min(two.y),
        one.x.max(two.x),
        one.y.max(two.y),
    ]
}

fn check_untagged(document: &Document<'_>) -> Result<(), TagError> {
    if document.is_encrypted() {
        return Err(TagError::Encrypted);
    }
    let catalog = document
        .catalog()
        .map_err(|_| TagError::Plan("a document without a catalog"))?;
    if catalog
        .get_deref(b"StructTreeRoot", document)
        .is_ok_and(|root| root.as_dict().is_ok())
    {
        return Err(TagError::Tagged);
    }
    if pdfc_ops::doc::is_signed(document) {
        return Err(TagError::Signed);
    }
    Ok(())
}

fn title_of(document: &Document<'_>) -> String {
    let in_metadata = pdfc_ops::metadata::read_xmp(document)
        .and_then(|packet| read_properties(&packet).ok())
        .and_then(|properties| {
            properties
                .into_iter()
                .find(|property| property.name == "title" && property.namespace == DC_NAMESPACE)
        })
        .map(|property| property.value);
    in_metadata
        .filter(|title| !title.trim().is_empty())
        .or_else(|| read_info(document).remove("Title"))
        .map(|title| title.trim().to_string())
        .unwrap_or_default()
}

impl TagPlan {
    /// Reads an untagged document and proposes its tags.
    ///
    /// # Errors
    /// [`TagError::Tagged`], [`TagError::Encrypted`] and
    /// [`TagError::Signed`] for documents that cannot be tagged,
    /// [`TagError::Content`] when a page cannot be read, and
    /// [`TagError::Limit`].
    pub fn propose(document: &Document<'_>) -> Result<Self, TagError> {
        check_untagged(document)?;
        let pages = document.page_ids();
        let mut reader = Reader::new(document);
        reader.count_forms(&pages)?;
        let mut sheets = Vec::with_capacity(pages.len());
        for (number, &id) in pages.iter().enumerate() {
            sheets.push(reader.page(number as u32, id)?);
        }
        let mut bookmarks = Vec::new();
        collect(
            &read_bookmarks(document).unwrap_or_default(),
            1,
            &mut bookmarks,
        );
        let blocks = Finder::new(&sheets, &bookmarks)
            .parts()
            .into_iter()
            .map(|part| {
                let (kind, label, grid) = match part.found {
                    Found::Heading(level) => (BlockKind::Heading { level }, 0, None),
                    Found::Paragraph => (BlockKind::Paragraph, 0, None),
                    Found::ListItem { label, ordered } => {
                        (BlockKind::ListItem { ordered }, label, None)
                    }
                    Found::Entry => (BlockKind::ContentsEntry, 0, None),
                    Found::Figure => (BlockKind::Figure { alt: String::new() }, 0, None),
                    Found::Table(grid) => (
                        BlockKind::Table {
                            header_rows: 1,
                            header_columns: 0,
                        },
                        0,
                        Some(grid),
                    ),
                    Found::Artifact => (BlockKind::Artifact, 0, None),
                };
                Block {
                    kind,
                    text: part.text,
                    page: part.page + 1,
                    bounds: unplaced(sheets[part.page as usize].view, part.bounds),
                    pieces: part.pieces,
                    label,
                    grid,
                }
            })
            .collect();
        let mut plan = Self {
            title: title_of(document),
            language: document
                .catalog()
                .and_then(|catalog| catalog.get_deref(b"Lang", document)?.as_str())
                .map(|language| pdfc_encoding::pdf::decode_text_string(language).text)
                .unwrap_or_default(),
            blocks,
            annotations: Vec::new(),
            add_bookmarks: false,
            pages,
            sheets,
            sources: reader.sources,
        };
        plan.find_annotations(document);
        if plan.title.is_empty() {
            // The first heading of the first page mostly is the title.
            let first = plan.blocks.iter().find(|block| {
                block.page == 1 && matches!(block.kind, BlockKind::Heading { level: 1 })
            });
            plan.title = first.map(|block| block.text.clone()).unwrap_or_default();
        }
        Ok(plan)
    }

    fn find_annotations(&mut self, document: &Document<'_>) {
        for (page, &id) in self.pages.iter().enumerate() {
            let sheet = &self.sheets[page];
            for (place, annotation) in write::annotations(document, id).iter().enumerate() {
                let Ok(dict) = document.dereference(annotation).as_dict() else {
                    continue;
                };
                let kind = dict
                    .get_deref(b"Subtype", document)
                    .and_then(Object::as_name)
                    .unwrap_or_default();
                if matches!(kind, b"Link" | b"Popup" | b"PrinterMark" | b"TrapNet") {
                    continue;
                }
                let contents = write::text_at(document, dict, b"Contents");
                let area = write::rectangle(document, dict).map(|area| placed(sheet.view, area));
                let (name, description) = if kind == b"Widget" {
                    let field = write::field_of(document, dict);
                    // One of several places of a field speaks for itself.
                    let known = if field.shared {
                        contents.or(field.description)
                    } else {
                        field.description.or(contents)
                    };
                    (
                        field.name,
                        known
                            .or_else(|| label_near(sheet, area?))
                            .unwrap_or_default(),
                    )
                } else {
                    let on_text = matches!(
                        kind,
                        b"Highlight" | b"Underline" | b"Squiggly" | b"StrikeOut"
                    );
                    let under = area
                        .filter(|_| on_text && contents.is_none())
                        .map(|area| text_under(sheet, area));
                    (String::new(), contents.or(under).unwrap_or_default())
                };
                self.annotations.push(AnnotationLabel {
                    kind: String::from_utf8_lossy(kind).into_owned(),
                    name,
                    page: page as u32 + 1,
                    description,
                    place,
                });
            }
        }
    }

    /// Joins the block after `at` to it, such as two halves of a paragraph.
    /// Both must stand on the same page. Returns whether they were joined.
    pub fn join(&mut self, at: usize) -> bool {
        let fits = match (self.blocks.get(at), self.blocks.get(at + 1)) {
            (Some(one), Some(two)) => {
                one.page == two.page && one.grid.is_none() && two.grid.is_none()
            }
            _ => false,
        };
        if fits {
            let mut two = self.blocks.remove(at + 1);
            let one = &mut self.blocks[at];
            if !one.text.is_empty() && !two.text.is_empty() {
                one.text.push(' ');
            }
            one.text.push_str(&two.text);
            one.bounds = union(one.bounds, two.bounds);
            one.pieces.append(&mut two.pieces);
        }
        fits
    }

    /// What a person still has to answer.
    #[must_use]
    pub fn open_questions(&self) -> Vec<Question> {
        let mut questions = Vec::new();
        if self.title.trim().is_empty() {
            questions.push(Question::Title);
        }
        if self.language.trim().is_empty() {
            questions.push(Question::Language);
        }
        for (page, sheet) in self.sheets.iter().enumerate() {
            let mut picture = false;
            let mut text = false;
            for piece in &sheet.pieces {
                match &piece.ink {
                    Ink::Text(shown) => text |= !shown.text.trim().is_empty(),
                    Ink::Picture(_) => picture = true,
                    Ink::Drawing { .. } => {}
                }
            }
            if picture && !text {
                questions.push(Question::PageWithoutText(page as u32 + 1));
            }
        }
        for (index, block) in self.blocks.iter().enumerate() {
            if matches!(&block.kind, BlockKind::Figure { alt } if alt.trim().is_empty()) {
                questions.push(Question::Figure(index));
            }
        }
        for (index, annotation) in self.annotations.iter().enumerate() {
            if annotation.description.trim().is_empty() {
                questions.push(Question::Annotation(index));
            }
        }
        questions
    }

    /// Writes the tags into `document`, which must be the one the plan was
    /// made for. How its pages look does not change.
    ///
    /// The document does not say that it follows PDF/UA after this; see
    /// [`claim`]. For [`Standard::Ua2`] it becomes a PDF 2.0 file.
    ///
    /// # Errors
    /// [`TagError::Plan`] when the title or the language is missing or
    /// wrong, or a block has a kind it cannot have; [`TagError::Changed`]
    /// for another document. The document is unchanged then.
    pub fn apply(&self, document: &mut Document<'_>, standard: Standard) -> Result<(), TagError> {
        check_untagged(document)?;
        write::apply(self, document, standard)
    }
}

/// The text an area covers.
fn text_under(sheet: &Sheet, area: Area) -> String {
    let pieces: Vec<u32> = (0..)
        .zip(&sheet.pieces)
        .filter(|(_, piece)| {
            let [left, bottom, right, top] = piece.bounds;
            let middle = f32::midpoint(bottom, top);
            let wide = right.min(area[2]) - left.max(area[0]);
            area[1] <= middle && middle <= area[3] && wide >= 0.5 * (right - left)
        })
        .map(|(index, _)| index)
        .collect();
    layout::text_of(sheet, &pieces).trim().to_string()
}

/// The text a field seems to belong to: on its left on the same line, on the
/// right for small boxes, or right above it.
fn label_near(sheet: &Sheet, field: Area) -> Option<String> {
    let small = field[2] - field[0] <= 24.0 && field[3] - field[1] <= 24.0;
    let middle = f32::midpoint(field[1], field[3]);
    let mut best: Option<(f32, u32)> = None;
    for (index, piece) in sheet.pieces.iter().enumerate() {
        let Ink::Text(text) = &piece.ink else {
            continue;
        };
        if text.text.trim().is_empty() {
            continue;
        }
        let area = piece.bounds;
        let same_line = area[1] <= middle && middle <= area[3]
            || field[1] <= text.baseline && text.baseline <= field[3];
        let distance = if same_line && small && area[0] >= field[2] - 2.0 {
            area[0] - field[2]
        } else if same_line && !small && area[2] <= field[0] + 2.0 {
            field[0] - area[2]
        } else if area[1] >= field[3] - 2.0 && area[0] < field[2] && area[2] > field[0] {
            // Above counts for less.
            3.0 * (area[1] - field[3]).max(0.0) + 20.0
        } else {
            continue;
        };
        if distance <= 150.0 && best.is_none_or(|(least, _)| distance < least) {
            best = Some((distance, index as u32));
        }
    }
    // The rest of the line the closest piece is in.
    let (_, closest) = best?;
    let line = &sheet.pieces[closest as usize];
    let Ink::Text(text) = &line.ink else {
        return None;
    };
    let mut pieces: Vec<u32> = vec![closest];
    let mut reach = line.bounds;
    let ends = |index: u32| match &sheet.pieces.get(index as usize)?.ink {
        Ink::Text(other)
            if (other.baseline - text.baseline).abs() < 0.2 * text.size && other.upright =>
        {
            Some(sheet.pieces[index as usize].bounds)
        }
        _ => None,
    };
    while let Some(before) = pieces[0].checked_sub(1)
        && let Some(area) = ends(before)
        && reach[0] - area[2] < text.size
        && area[2] < field[0].max(reach[0] + 1.0)
    {
        pieces.insert(0, before);
        reach = union(reach, area);
    }
    while let Some(&last) = pieces.last()
        && let Some(area) = ends(last + 1)
        && area[0] - reach[2] < text.size
        && (area[2] <= field[0] + 2.0 || reach[0] >= field[2] - 2.0 || reach[1] >= field[3] - 2.0)
    {
        pieces.push(last + 1);
        reach = union(reach, area);
    }
    let text = layout::text_of(sheet, &pieces);
    let text = text.trim().trim_end_matches([':', '*']).trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// Checks a tagged document and, when nothing is wrong, makes it say that it
/// follows `standard`. Otherwise the document stays as it is, and the report
/// says why.
///
/// Read [`crate::HUMAN_CHECKS`] first: a document may only make this claim
/// when a person has answered those too.
///
/// # Errors
/// [`TagError::Encrypted`], and [`TagError::Plan`] when the metadata cannot
/// be written.
pub fn claim(document: &mut Document<'_>, standard: Standard) -> Result<Report, TagError> {
    if document.is_encrypted() {
        return Err(TagError::Encrypted);
    }
    let before = document
        .catalog()
        .ok()
        .and_then(|catalog| catalog.get(b"Metadata").ok())
        .and_then(|metadata| metadata.as_reference().ok());
    let packet = pdfc_ops::metadata::read_xmp(document)
        .unwrap_or_else(|| pdfc_ops::metadata::xmp_from_info(document));
    let packet = with_identifier(document, &packet, standard);
    pdfc_ops::metadata::set_xmp(document, &packet)
        .map_err(|_| TagError::Plan("metadata that cannot be written"))?;
    let written = document
        .catalog()
        .ok()
        .and_then(|catalog| catalog.get(b"Metadata").ok()?.as_reference().ok());
    let report = crate::check(document, standard);
    if !report.passed()
        && let Ok(id) = document.trailer.get(b"Root").and_then(Object::as_reference)
        && let Ok(catalog) = document.get_dictionary_mut(id)
    {
        match before {
            Some(before) => catalog.set("Metadata", before),
            None => {
                catalog.remove(b"Metadata");
            }
        }
        if let Some(written) = written {
            document.objects.remove(&written);
        }
    }
    Ok(report)
}

/// `packet` with another description of the document at its end.
fn with_description(packet: &str, namespaces: &str, properties: &str) -> Option<String> {
    let at = packet.rfind("</rdf:RDF>")?;
    let (before, after) = packet.split_at(at);
    Some(format!(
        "{before} <rdf:Description rdf:about=\"\" {namespaces}>{properties}</rdf:Description>\n {after}"
    ))
}

/// `packet` with the PDF/UA identifier for `standard` in place of any other.
fn with_identifier(document: &Document<'_>, packet: &[u8], standard: Standard) -> Vec<u8> {
    let identifier = match standard {
        Standard::Ua1 => "<pdfuaid:part>1</pdfuaid:part>",
        Standard::Ua2 => "<pdfuaid:part>2</pdfuaid:part><pdfuaid:rev>2024</pdfuaid:rev>",
    };
    let namespace = format!("xmlns:pdfuaid=\"{PDFUA_ID_NAMESPACE}\"");
    let own = |packet: &[u8]| {
        let text = without(std::str::from_utf8(packet).ok()?, PDFUA_ID_NAMESPACE, None)?;
        with_description(&text, &namespace, identifier)
    };
    own(packet)
        .or_else(|| own(&pdfc_ops::metadata::xmp_from_info(document)))
        .map_or_else(|| packet.to_vec(), String::into_bytes)
}

/// `packet` without its properties of these names, or any name, in a
/// namespace. `None` when they cannot be taken out.
fn without(packet: &str, namespace: &str, name: Option<&str>) -> Option<String> {
    let names = |packet: &str| {
        let known = read_properties(packet.as_bytes()).ok()?;
        let mut names: Vec<String> = known
            .into_iter()
            .filter(|property| {
                property.namespace == namespace && name.is_none_or(|name| name == property.name)
            })
            .map(|property| match property.prefix.as_str() {
                "" => property.name,
                prefix => format!("{prefix}:{}", property.name),
            })
            .collect();
        names.dedup();
        Some(names)
    };
    let mut text = packet.to_string();
    for name in names(packet)? {
        while let Some(start) = find_name(&text, &format!("<{name}")) {
            let tag = text[start..].find('>')? + start + 1;
            let end = if text[..tag].ends_with("/>") {
                tag
            } else {
                let close = format!("</{name}>");
                text[tag..].find(&close)? + tag + close.len()
            };
            text.replace_range(start..end, "");
        }
        while let Some(start) = text.find(&format!(" {name}=")) {
            let value = start + name.len() + 2;
            let quote = text[value..].chars().next()?;
            let end = text[value + 1..].find(quote)? + value + 2;
            text.replace_range(start..end, "");
        }
    }
    names(&text)?.is_empty().then_some(text)
}

/// Where `tag` stands with nothing more to its name.
fn find_name(text: &str, tag: &str) -> Option<usize> {
    text.match_indices(tag).map(|(at, _)| at).find(|at| {
        text[at + tag.len()..]
            .starts_with(|c: char| c.is_ascii_whitespace() || matches!(c, '>' | '/'))
    })
}

/// `packet` with this title. `None` when it cannot be added.
fn with_title(packet: &[u8], title: &str) -> Option<Vec<u8>> {
    let known = read_properties(packet).ok()?;
    let mut titles = known
        .iter()
        .filter(|property| property.name == "title" && property.namespace == DC_NAMESPACE);
    if titles.any(|property| property.value == title && property.language.is_some()) {
        return Some(packet.to_vec());
    }
    let packet = without(
        std::str::from_utf8(packet).ok()?,
        DC_NAMESPACE,
        Some("title"),
    )?;
    let title = title
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let property = format!(
        "<dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">{title}</rdf:li></rdf:Alt></dc:title>"
    );
    let namespace = format!("xmlns:dc=\"{DC_NAMESPACE}\"");
    with_description(&packet, &namespace, &property).map(String::into_bytes)
}

fn bounds_of(sheet: &Sheet, pieces: impl Iterator<Item = u32>) -> Area {
    pieces.fold(NOWHERE, |bounds, piece| {
        union(bounds, sheet.pieces[piece as usize].bounds)
    })
}
