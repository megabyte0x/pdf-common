//! Checks for PDF/UA, the standard for accessible PDF, a reader for the
//! structure tree they rest on, and [`tagging`] for documents without one.
//!
//! [`check`] holds a tagged document against PDF/UA-1 (ISO 14289-1) or
//! PDF/UA-2 (ISO 14289-2) and lists the broken rules with their places:
//!
//! ```
//! use pdfc_ua::{Rule, Standard, check};
//!
//! let document = pdfc_core::Document::with_version("1.7");
//! let report = check(&document, Standard::Ua1);
//! assert!(!report.passed());
//! assert!(report.finding(Rule::StructureMissing).is_some());
//! assert_eq!(Rule::StructureMissing.code(Standard::Ua1), Some("7.1-11"));
//! ```
//!
//! # What a report means
//!
//! PDF/UA has requirements that only a person can judge, such as whether a
//! description fits its figure. They are listed in [`HUMAN_CHECKS`]. A
//! report without findings therefore never means "this document is
//! accessible"; it means that software found nothing wrong.
//!
//! What could not be read, such as a page beyond a resource limit, is listed
//! in [`Report::skipped`], and [`Report::passed`] is `false` then.
//!
//! # What is checked
//!
//! Every rule is a variant of [`Rule`]. Not covered, and not reported either:
//! private-use characters in text strings other than those of the structure,
//! bookmarks and page content, and, in the appearance of a signature, whether
//! a picture has a description.
//!
//! The structure can also be read without a check:
//!
//! ```no_run
//! # let document = pdfc_core::Document::new();
//! let tree = pdfc_ua::StructureTree::read(&document).unwrap();
//! for element in tree.elements() {
//!     println!("{:?} on {:?}", element.kind(), element.page);
//! }
//! ```

mod annotations;
mod cmap;
mod content;
mod document;
mod fonts;
mod kind;
mod report;
mod rules;
mod structure;
mod table;
pub mod tagging;
mod tree;
mod type1;

use std::collections::HashMap;
use std::rc::Rc;

pub use annotations::RICH_TEXT_BYTES_MAX;
pub use cmap::{CMAP_BYTES_MAX, CMAP_ENTRIES_MAX};
pub use content::{FONTS_MAX, INNER_STREAMS_MAX, MARKS_OPEN_MAX};
pub use document::BOOKMARKS_MAX;
pub use fonts::FONT_BYTES_MAX;
pub use kind::Kind;
pub use report::{FINDING_PLACES_MAX, Finding, HUMAN_CHECKS, Place, Report, Skipped};
pub use rules::{Rule, Standard};
pub use table::{TABLE_COLUMNS_MAX, TABLE_GRID_MAX, TABLE_ROWS_MAX};
pub use tree::{
    ELEMENT_ATTRIBUTES_MAX, Element, Kid, PARENT_TREE_NODES_MAX, ROLE_CHAIN_MAX, StructureTree,
    TreeError,
};
pub use type1::TYPE_1_GLYPHS_MAX;

use pdfc_core::{Document, Object, ObjectId};
use pdfc_ops::nametree::read_name_tree;
use pdfc_ops::structure::STRUCTURE_DEPTH_MAX;
use tree::ParentTree;

/// What an element or one of its ancestors says about its content.
#[derive(Clone, Copy, Debug, Default)]
struct Inherited {
    language: bool,
    /// An alternate description or replacement text stands for the content.
    replaced: bool,
}

/// One check in progress.
struct Checker<'a> {
    document: &'a Document<'a>,
    standard: Standard,
    tree: Rc<StructureTree<'a>>,
    parent_tree: ParentTree<'a>,
    /// By position in the tree.
    inherited: Vec<Inherited>,
    /// Page numbers, from 1, by page object.
    pages: HashMap<ObjectId, u32>,
    /// Named destinations (PDF/UA-2 only).
    destinations: HashMap<Vec<u8>, Object<'a>>,
    /// Where the first link of each element leads (PDF/UA-2 only).
    link_targets: HashMap<ObjectId, annotations::Target>,
    /// Elements that no `/K` leads to, and whether their parents do lead to
    /// the root.
    strays: HashMap<ObjectId, bool>,
    has_catalog_language: bool,
    report: Report,
}

impl<'a> Checker<'a> {
    /// Whether an element is in the structure tree, or at least names
    /// parents that lead to its root.
    fn belongs_to_tree(&mut self, id: ObjectId) -> bool {
        if self.tree.position(id).is_some() {
            return true;
        }
        if let Some(&known) = self.strays.get(&id) {
            return known;
        }
        let root = self.document.catalog().ok().and_then(|catalog| {
            let root = catalog.get(b"StructTreeRoot").ok()?;
            root.as_reference().ok()
        });
        let mut next = id;
        let mut belongs = false;
        for _ in 0..STRUCTURE_DEPTH_MAX {
            let parent = self.document.get_dictionary(next).ok().and_then(|element| {
                let parent = element.get(b"P").ok()?;
                parent.as_reference().ok()
            });
            let Some(parent) = parent else {
                break;
            };
            if Some(parent) == root || self.tree.position(parent).is_some() {
                belongs = true;
                break;
            }
            next = parent;
        }
        self.strays.insert(id, belongs);
        belongs
    }

    fn new(document: &'a Document<'a>, standard: Standard, pages: &[ObjectId]) -> Self {
        let mut report = Report::new(standard);
        let whole = Place::default();
        let tree = match StructureTree::read_with(document, standard == Standard::Ua2) {
            Ok(tree) => tree,
            Err(error) => {
                match error {
                    TreeError::Untagged => report.add(Rule::StructureMissing, whole),
                    other => report.skip(format!("the structure tree ({other})"), whole),
                }
                StructureTree::empty(document)
            }
        };
        let parent_tree = match tree.root() {
            Some(root) => ParentTree::read(document, root).unwrap_or_else(|error| {
                report.skip(format!("the parent tree ({error})"), whole);
                ParentTree::default()
            }),
            None => ParentTree::default(),
        };
        let mut inherited: Vec<Inherited> = Vec::with_capacity(tree.elements().len());
        for element in tree.elements() {
            // Parents come before their kids.
            let from = element
                .parent
                .and_then(|parent| inherited.get(parent as usize))
                .copied()
                .unwrap_or_default();
            inherited.push(Inherited {
                language: from.language || element.dict.has(b"Lang"),
                replaced: from.replaced
                    || element.dict.has(b"Alt")
                    || element.dict.has(b"ActualText"),
            });
        }
        let catalog = document.catalog().ok();
        let destinations = match catalog {
            Some(catalog) if standard == Standard::Ua2 => {
                let mut named = HashMap::new();
                if let Ok(names) = catalog
                    .get_deref(b"Names", document)
                    .and_then(|names| names.as_dict()?.get_deref(b"Dests", document))
                {
                    named.extend(read_name_tree(document, names));
                }
                if let Ok(old) = catalog
                    .get_deref(b"Dests", document)
                    .and_then(Object::as_dict)
                {
                    named.extend(
                        old.iter()
                            .map(|(name, value)| (name.to_vec(), value.clone())),
                    );
                }
                named
            }
            _ => HashMap::new(),
        };
        Self {
            document,
            standard,
            tree: Rc::new(tree),
            parent_tree,
            inherited,
            pages: pages
                .iter()
                .zip(1..)
                .map(|(&page, number)| (page, number))
                .collect(),
            destinations,
            link_targets: HashMap::new(),
            strays: HashMap::new(),
            has_catalog_language: catalog
                .and_then(|catalog| catalog.get_deref(b"Lang", document).ok()?.as_str().ok())
                .is_some_and(|language| !language.is_empty()),
            report,
        }
    }

    fn is_ua2(&self) -> bool {
        self.standard == Standard::Ua2
    }
}

/// Checks `document` against `standard`.
///
/// The document is only read. A document that is still encrypted cannot be
/// checked: decrypt it first with [`Document::decrypt`]. Checking never
/// fails; what cannot be read is listed in [`Report::skipped`].
#[must_use]
pub fn check(document: &Document<'_>, standard: Standard) -> Report {
    let whole = Place::default();
    if document.is_encrypted() {
        let mut report = Report::new(standard);
        report.skip("an encrypted document", whole);
        return report;
    }
    let pages = document.page_ids();
    let mut checker = Checker::new(document, standard, &pages);
    match document.catalog() {
        Ok(catalog) => checker.check_document(catalog),
        Err(_) => checker.report.skip("a document without a catalog", whole),
    }
    checker.check_structure();
    checker.check_annotations(&pages);
    let usage = checker.check_content(&pages);
    checker.check_fonts(&usage.fonts);
    checker.report
}
