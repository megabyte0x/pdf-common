//! Extracting pages into new documents (the equivalent of pdf-lib's
//! `copyPages` into a fresh document, as split tools use it).
//!
//! Page indices are **0-based**, like pdf-lib's. Pages are copied with the
//! merge machinery, so the same input rejections apply (see
//! [`crate::merge`]); references from copied objects to pages that were not
//! selected become `null`.
//!
//! A tagged source keeps the structure elements and bookmarks that belong
//! to the selected pages. Its PDF/UA identifier is dropped, since part of a
//! conforming document need not conform (a table can lose its header row).
//!
//! An output without some of the pages also leaves out the pictures, fonts
//! and other resources that only those pages use, as [`crate::subset`]
//! describes.
//!
//! Every output declares the developer extensions and requirements of the
//! source (all but the two extensions about how a file is encrypted), and
//! keeps the document parts of its pages: each part gets the pages that
//! are still there, parts without a page go, and a part can come out
//! shorter or in another place. Where the selection takes a part apart
//! (its pages no longer stand together, or parts of one group are
//! separated by others), the output has no parts at all.
//!
//! Every output also keeps what the source says about itself: document
//! information and XMP metadata (without claims of conformance and
//! without the identity of the source, which is another document), viewer
//! preferences, page mode and layout, and language. The page range offered
//! for printing and an opening destination follow their pages. Scripts and
//! other actions that run when the source opens are left out, as are
//! attachments and with them the settings of a collection.

use std::ops::Range;

use pdfc_core::{Document, ObjectId};

use crate::about::About;
use crate::copy::OutputBuilder;
use crate::merge::{MergeError, load_supported_document, materialize_inherited_attributes};
use crate::part_pages::{self, PartNodes};
use crate::structure::is_tagged;
use crate::subset::PageSubsetter;
use crate::support::collect_ordered_pages;
use crate::tag_index::TagIndex;
use crate::usage::NameCache;

/// A loaded source document from which any number of page selections can
/// be extracted without re-parsing (useful for size-bounded splitting that
/// tries many ranges). Stream bodies are borrowed from the input bytes, so
/// the extractor borrows them for `'a`.
#[derive(Debug)]
pub struct PageExtractor<'a> {
    source: Source<'a>,
    version: String,
    /// The resources that the content of an untagged source names.
    names: NameCache,
}

#[derive(Debug)]
enum Source<'a> {
    /// The document, its pages in order, and its document parts when it
    /// has them (every page then names its part), and what it says about
    /// itself.
    Plain(
        Box<Document<'a>>,
        Vec<ObjectId>,
        Option<PartNodes>,
        Box<About<'a>>,
    ),
    Tagged(Box<PageSubsetter<'a>>),
}

impl<'a> PageExtractor<'a> {
    /// Loads and validates `bytes`.
    ///
    /// # Errors
    /// As for [`crate::merge::merge_pdfs`].
    pub fn new(bytes: &'a [u8]) -> Result<Self, MergeError> {
        let mut document = load_supported_document(bytes)?;
        let pages = collect_ordered_pages(&document)?;
        for &page_id in &pages {
            materialize_inherited_attributes(&mut document, page_id)?;
        }
        let version = document.effective_version();
        let version = if crate::merge::compare_versions(version, "1.5").is_gt() {
            version.to_string()
        } else {
            "1.5".to_string()
        };
        let source = if is_tagged(&document) {
            let tags = TagIndex::new(&document)?;
            let subsetter = PageSubsetter::from_parts(document, pages, Some(tags));
            Source::Tagged(Box::new(subsetter))
        } else {
            let parts = part_pages::mark_pages(&mut document, &pages).into_nodes();
            let about = Box::new(About::read(&document, pages.len()).settled());
            Source::Plain(Box::new(document), pages, parts, about)
        };
        Ok(Self {
            source,
            version,
            names: NameCache::default(),
        })
    }

    /// Number of pages in the source.
    #[must_use]
    pub fn page_count(&self) -> usize {
        match &self.source {
            Source::Plain(_, pages, ..) => pages.len(),
            Source::Tagged(subsetter) => subsetter.page_count(),
        }
    }

    /// A new PDF containing the pages at `indices` (0-based) in that order.
    /// An index may repeat; each repetition is a separate page object. In a
    /// tagged source it has no annotations and no tags, and the output is
    /// not marked as tagged throughout.
    ///
    /// # Errors
    /// [`MergeError::Invalid`] for an empty selection or an index out of
    /// range; [`MergeError::Unsupported`] if a copied object of an untagged
    /// source holds a named destination.
    pub fn extract(&self, indices: &[u32]) -> Result<Vec<u8>, MergeError> {
        if indices.is_empty() {
            return Err(MergeError::Invalid("no pages selected".to_string()));
        }
        let count = self.page_count();
        if indices.iter().any(|&index| index as usize >= count) {
            return Err(MergeError::Invalid("page index out of range".to_string()));
        }
        match &self.source {
            Source::Plain(document, pages, parts, about) => {
                let selected: Vec<ObjectId> =
                    indices.iter().map(|&index| pages[index as usize]).collect();
                let mut output = OutputBuilder::new();
                output.about = about.of_pages(indices.iter().map(|&index| index as usize));
                let copied =
                    output.append_used(document, pages, &selected, parts.as_ref(), &self.names)?;
                output.finish(copied, self.version.clone())
            }
            Source::Tagged(subsetter) => {
                let indices: Vec<usize> = indices.iter().map(|&index| index as usize).collect();
                let mut output = subsetter
                    .subset_document(&indices)
                    .map_err(|error| MergeError::Invalid(error.to_string()))?;
                output.version.clone_from(&self.version);
                Ok(output.save_modern())
            }
        }
    }

    /// A new PDF containing the pages in `range` (0-based, end exclusive).
    ///
    /// # Errors
    /// As for [`PageExtractor::extract`]; an empty range is invalid.
    pub fn extract_range(&self, range: Range<u32>) -> Result<Vec<u8>, MergeError> {
        // Check the bound before materialising the indices, so a huge
        // range cannot force a huge allocation.
        if range.end as usize > self.page_count() {
            return Err(MergeError::Invalid("page index out of range".to_string()));
        }
        let indices: Vec<u32> = range.collect();
        self.extract(&indices)
    }
}

/// A new PDF containing the pages at `pages` (0-based indices, in order).
///
/// # Errors
/// See [`PageExtractor::new`] and [`PageExtractor::extract`].
pub fn extract_pages(bytes: &[u8], pages: &[u32]) -> Result<Vec<u8>, MergeError> {
    PageExtractor::new(bytes)?.extract(pages)
}

/// One new PDF per range (0-based, end exclusive), parsing the input once.
///
/// # Errors
/// See [`PageExtractor::new`] and [`PageExtractor::extract_range`].
pub fn split_ranges(bytes: &[u8], ranges: &[Range<u32>]) -> Result<Vec<Vec<u8>>, MergeError> {
    let extractor = PageExtractor::new(bytes)?;
    ranges
        .iter()
        .map(|range| extractor.extract_range(range.clone()))
        .collect()
}
