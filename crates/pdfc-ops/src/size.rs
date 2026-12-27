//! Stream-size breakdown of a PDF, by category.
//!
//! It reports the *stored*
//! (still filtered) byte length of every stream object, assigned to the
//! first matching category in this order: images (`/Subtype /Image`),
//! metadata (`/Type /Metadata`), embedded fonts (targets of `/FontFile`,
//! `/FontFile2`, `/FontFile3`), page content (targets of a page's
//! `/Contents`), other. Object streams and cross-reference streams are
//! structural and excluded.
//!
//! Files whose stored bytes would not be trustworthy are rejected with
//! [`SizeError::Unsupported`]: encrypted files, incremental updates,
//! repaired cross-reference data, and files whose in-use cross-reference
//! entries do not match the loaded objects.

use std::collections::HashSet;
use std::fmt;

use pdfc_core::{Dictionary, Document, Object, ObjectId};

use crate::support::object_accounting_is_complete;

/// Page count and stored stream bytes per category.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SizeAnalysis {
    /// Number of pages in the page tree.
    pub pages: u64,
    /// Image `XObject` streams.
    pub images: u64,
    /// Embedded font programs.
    pub fonts: u64,
    /// Page content streams.
    pub page_content: u64,
    /// Metadata streams.
    pub metadata: u64,
    /// All other streams.
    pub other_streams: u64,
}

/// Why a size analysis failed.
#[derive(Debug)]
pub enum SizeError {
    /// The file parsed but is a variant the analyzer refuses to report on.
    Unsupported(&'static str),
    /// The file could not be parsed.
    Invalid(pdfc_core::Error),
}

impl fmt::Display for SizeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(message) => f.write_str(message),
            Self::Invalid(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for SizeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Unsupported(_) => None,
            Self::Invalid(error) => Some(error),
        }
    }
}

impl From<pdfc_core::Error> for SizeError {
    fn from(error: pdfc_core::Error) -> Self {
        match error {
            pdfc_core::Error::Unsupported(message) => Self::Unsupported(message),
            other => Self::Invalid(other),
        }
    }
}

/// Analyzes the stream sizes of the PDF in `bytes`.
///
/// # Errors
/// [`SizeError::Invalid`] when the bytes are not a readable PDF and
/// [`SizeError::Unsupported`] for the variants listed in the module docs.
///
/// # Examples
/// ```
/// assert!(pdfc_ops::size::analyze_pdf(b"not a PDF").is_err());
/// ```
pub fn analyze_pdf(bytes: &[u8]) -> Result<SizeAnalysis, SizeError> {
    let document = Document::load(bytes)?;
    analyze_document(&document)
}

/// Analyzes an already loaded document (same rules as [`analyze_pdf`]).
///
/// # Errors
/// [`SizeError::Unsupported`] for the variants listed in the module docs.
pub fn analyze_document(document: &Document<'_>) -> Result<SizeAnalysis, SizeError> {
    if document.is_encrypted() || document.was_encrypted() {
        return Err(SizeError::Unsupported(
            "encrypted PDFs are not supported because stored stream lengths may differ from decrypted lengths",
        ));
    }
    if document.xref_section_count > 1 || document.xref_recovery.is_some() {
        return Err(SizeError::Unsupported(
            "incremental updates and repaired cross-reference data are not supported by the Rust size analyzer",
        ));
    }
    if !object_accounting_is_complete(document) {
        return Err(SizeError::Unsupported(
            "cross-reference entries do not match the loaded objects",
        ));
    }

    let pages = document.page_ids();
    let page_streams = page_content_streams(document, &pages);
    let fonts = font_programs(document);
    debug_assert!(fonts.len() <= document.objects.len());

    let mut analysis = SizeAnalysis {
        pages: pages.len() as u64,
        ..SizeAnalysis::default()
    };
    for (reference, object) in &document.objects {
        let Object::Stream(stream) = object else {
            continue;
        };
        let object_type = name_value(&stream.dict, b"Type");
        if matches!(object_type, Some(b"ObjStm" | b"XRef")) {
            continue;
        }
        let total = if name_value(&stream.dict, b"Subtype") == Some(b"Image".as_slice()) {
            &mut analysis.images
        } else if object_type == Some(b"Metadata".as_slice()) {
            &mut analysis.metadata
        } else if fonts.contains(reference) {
            &mut analysis.fonts
        } else if page_streams.contains(reference) {
            &mut analysis.page_content
        } else {
            &mut analysis.other_streams
        };
        *total += stream.content.len() as u64;
    }
    debug_assert_eq!(analysis.pages, pages.len() as u64);
    Ok(analysis)
}

/// The streams named by the `/Contents` of `pages`.
fn page_content_streams(document: &Document<'_>, pages: &[ObjectId]) -> HashSet<ObjectId> {
    let mut page_streams = HashSet::with_capacity(pages.len());
    for page_id in pages {
        let Some(Object::Dictionary(page)) = document.objects.get(page_id) else {
            continue;
        };
        if let Some(contents) = page.get_optional(b"Contents") {
            collect_references(contents, &mut page_streams);
        }
    }
    page_streams
}

/// The targets of every `/FontFile`, `/FontFile2` and `/FontFile3` entry.
fn font_programs(document: &Document<'_>) -> HashSet<ObjectId> {
    let mut fonts = HashSet::new();
    for object in document.objects.values() {
        let Object::Dictionary(dictionary) = object else {
            continue;
        };
        // One pass over the entries rather than one lookup per key.
        for (key, value) in dictionary.iter() {
            if let (b"FontFile" | b"FontFile2" | b"FontFile3", Object::Reference(reference)) =
                (key, value)
            {
                fonts.insert(*reference);
            }
        }
    }
    fonts
}

fn name_value<'a>(dictionary: &'a Dictionary<'_>, key: &[u8]) -> Option<&'a [u8]> {
    dictionary.get_optional(key)?.as_name().ok()
}

/// Collects a direct reference or the references directly inside an array
/// (an indirect array of contents is deliberately not followed).
fn collect_references(object: &Object<'_>, references: &mut HashSet<ObjectId>) {
    match object {
        Object::Reference(reference) => {
            references.insert(*reference);
        }
        Object::Array(items) => {
            references.extend(items.iter().filter_map(|item| item.as_reference().ok()));
        }
        _ => {}
    }
}
