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

use std::collections::HashSet;
use std::ops::Range;

use pdfc_core::{Document, ObjectId};

use crate::copy::OutputBuilder;
use crate::merge::{
    MergeError, NamedDestinations, load_supported_document, materialize_inherited_attributes,
};
use crate::structure::{Selection, SourceStructure, is_tagged};
use crate::support::collect_ordered_pages;

/// A loaded source document from which any number of page selections can
/// be extracted without re-parsing (useful for size-bounded splitting that
/// tries many ranges). Stream bodies are borrowed from the input bytes, so
/// the extractor borrows them for `'a`.
#[derive(Debug)]
pub struct PageExtractor<'a> {
    document: Document<'a>,
    pages: Vec<ObjectId>,
    version: String,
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
        Ok(Self {
            document,
            pages,
            version,
        })
    }

    /// Number of pages in the source.
    #[must_use]
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// A new PDF containing the pages at `indices` (0-based) in that order.
    /// An index may repeat; each repetition is a separate page object.
    ///
    /// # Errors
    /// [`MergeError::Invalid`] for an empty selection or an index out of
    /// range; [`MergeError::Unsupported`] if a copied object holds a named
    /// destination, or if a page of a tagged source is repeated.
    pub fn extract(&self, indices: &[u32]) -> Result<Vec<u8>, MergeError> {
        if indices.is_empty() {
            return Err(MergeError::Invalid("no pages selected".to_string()));
        }
        let selected = indices
            .iter()
            .map(|&index| self.pages.get(index as usize).copied())
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| MergeError::Invalid("page index out of range".to_string()))?;
        if is_tagged(&self.document) {
            let pages: HashSet<ObjectId> = selected.iter().copied().collect();
            let structure = SourceStructure::read(&self.document, &Selection::Some(&pages))?;
            let mut output = OutputBuilder::tagged(&[structure.language()])?;
            output.append_tagged(&self.document, &self.pages, &selected, structure)?;
            return Ok(output.finish(self.version.clone()));
        }
        let mut output = OutputBuilder::new();
        let named = NamedDestinations::Refused;
        output.append_pages(&self.document, &self.pages, &selected, named)?;
        Ok(output.finish(self.version.clone()))
    }

    /// A new PDF containing the pages in `range` (0-based, end exclusive).
    ///
    /// # Errors
    /// As for [`PageExtractor::extract`]; an empty range is invalid.
    pub fn extract_range(&self, range: Range<u32>) -> Result<Vec<u8>, MergeError> {
        // Check the bound before materialising the indices, so a huge
        // range cannot force a huge allocation.
        if range.end as usize > self.pages.len() {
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
