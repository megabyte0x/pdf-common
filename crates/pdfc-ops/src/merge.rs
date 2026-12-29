//! Merging whole PDFs in input order.
//!
//! Each input's pages are copied in
//! page-tree order with every object they reach; inherited page attributes
//! (`/MediaBox`, `/CropBox`, `/Rotate`, `/Resources`) are materialised on
//! each page; references between copied objects (annotation `/P`, `/A`,
//! `/D`, `/Popup`, `/AP`, ...) are remapped and references to objects that
//! were not copied become `null`. The result uses the highest input
//! version (at least 1.5) and is written compactly with object streams.
//!
//! Inputs whose features would be silently lost or altered are refused
//! with [`MergeError::Unsupported`] so the caller can fall back to another
//! engine: encryption, incremental updates and multi-section (linearized)
//! cross-references, repaired cross-reference data, incomplete object
//! accounting, optional content, catalog `/URI`, document-level
//! outlines/forms/name trees/destinations/attachments/output intents, named
//! destinations on annotations or `GoTo` actions, and page trees whose
//! `/Count` disagrees with their pages.
//!
//! ## Tagged PDF
//! When every input is tagged, the tags are merged too. The structure trees
//! become kids of one new `/Document` element, parent-tree keys are
//! renumbered, and element IDs, role names and class names that clash
//! between inputs are renamed. Bookmarks are chained in input order, and the
//! name trees of destinations are combined, with clashing names renamed.
//! The catalog gets `/MarkInfo`, a `/Lang` when every input declares one
//! (inputs in another language carry theirs on their top element),
//! `/DisplayDocTitle` when every input sets it, and an XMP packet with the
//! first title. A PDF/UA identifier is kept only when all inputs carry the
//! same one: it repeats their claim, and nothing here checks it. Other
//! metadata, such as a PDF/A identifier, is not carried over.
//!
//! Tagged and untagged inputs together are refused: the result would claim
//! tags for pages that have none. So are documents marked as tagged without
//! a structure tree, and trees or bookmarks that are not indirect objects.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::fmt;

use pdfc_core::{Dictionary, Document, Object, ObjectId};

use crate::copy::{OutputBuilder, push_reversed};
use crate::structure::{Selection, SourceStructure, is_tagged};
use crate::support::{PageTreeError, StructuralProblem, collect_ordered_pages, resolve};

const INHERITABLE_PAGE_KEYS: [&[u8]; 4] = [b"MediaBox", b"CropBox", b"Rotate", b"Resources"];

/// Why a merge (or page extraction) failed.
#[derive(Debug)]
pub enum MergeError {
    /// The input is valid but uses a feature this merger refuses to handle.
    Unsupported(&'static str),
    /// The input is not a usable PDF (or the request itself is invalid).
    Invalid(String),
}

impl fmt::Display for MergeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(message) => f.write_str(message),
            Self::Invalid(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for MergeError {}

impl From<pdfc_core::Error> for MergeError {
    fn from(error: pdfc_core::Error) -> Self {
        match error {
            pdfc_core::Error::Unsupported(_) | pdfc_core::Error::Decryption(_) => {
                Self::Unsupported("this PDF variant is not supported by the Rust PDF merger")
            }
            other => Self::Invalid(other.to_string()),
        }
    }
}

impl From<PageTreeError> for MergeError {
    fn from(error: PageTreeError) -> Self {
        match error {
            PageTreeError::Invalid(message) => Self::Invalid(message.to_string()),
            PageTreeError::CountMismatch => {
                Self::Unsupported("input PDF page tree count does not match traversed pages")
            }
        }
    }
}

/// Maximum number of PDFs in one merge, including a packed WASM request.
/// The merger retains all parsed documents until validation completes.
pub const MAX_MERGE_INPUTS: usize = 1024;

/// Merges up to [`MAX_MERGE_INPUTS`] files from `inputs` (each a complete PDF file) into one PDF.
///
/// # Errors
/// [`MergeError::Invalid`] for an empty or oversized input list or unreadable input;
/// [`MergeError::Unsupported`] for the variants listed in the module docs.
///
/// # Examples
/// ```
/// use pdfc_ops::merge::{MergeError, merge_pdfs};
/// assert!(matches!(merge_pdfs(&[]), Err(MergeError::Invalid(_))));
/// ```
pub fn merge_pdfs(inputs: &[&[u8]]) -> Result<Vec<u8>, MergeError> {
    if inputs.is_empty() {
        return Err(MergeError::Invalid(
            "at least one input PDF is required".to_string(),
        ));
    }
    if inputs.len() > MAX_MERGE_INPUTS {
        return Err(MergeError::Invalid("too many merge inputs".to_string()));
    }
    let mut documents = Vec::with_capacity(inputs.len());
    let mut max_version = "1.5".to_string();
    let mut tagged = 0_usize;
    for bytes in inputs {
        let document = load_supported_document(bytes)?;
        let version = effective_version(&document);
        if compare_versions(version, &max_version) == Ordering::Greater {
            max_version = version.to_string();
        }
        tagged += usize::from(is_tagged(&document));
        documents.push(document);
    }
    debug_assert_eq!(documents.len(), inputs.len());
    if tagged > 0 {
        if tagged < documents.len() {
            return Err(MergeError::Unsupported(
                "tagged and untagged PDFs cannot be merged by the Rust PDF merger without losing accessibility tags",
            ));
        }
        return merge_tagged(documents, max_version);
    }

    let mut output = OutputBuilder::new();
    for mut document in documents {
        let pages = collect_ordered_pages(&document)?;
        for &page_id in &pages {
            materialize_inherited_attributes(&mut document, page_id)?;
        }
        output.append_pages_owned(document, &pages, &pages)?;
    }
    Ok(output.finish(max_version))
}

/// Merges documents that are all tagged.
fn merge_tagged(documents: Vec<Document<'_>>, version: String) -> Result<Vec<u8>, MergeError> {
    let structures = documents
        .iter()
        .map(|document| SourceStructure::read(document, &Selection::All))
        .collect::<Result<Vec<_>, _>>()?;
    let languages: Vec<_> = structures.iter().map(SourceStructure::language).collect();
    let mut output = OutputBuilder::tagged(&languages)?;
    for (mut document, structure) in documents.into_iter().zip(structures) {
        let pages = collect_ordered_pages(&document)?;
        for &page_id in &pages {
            materialize_inherited_attributes(&mut document, page_id)?;
        }
        output.append_tagged_owned(document, &pages, structure)?;
    }
    Ok(output.finish(version))
}

/// The document's PDF version: the header's, or a later one in the catalog
/// (ISO 32000-2 §7.2.2).
pub(crate) fn effective_version<'d>(document: &'d Document<'_>) -> &'d str {
    let catalog = document
        .catalog()
        .and_then(|catalog| catalog.get_deref(b"Version", document)?.as_name())
        .ok()
        .and_then(|name| std::str::from_utf8(name).ok())
        .filter(|name| matches!(name.as_bytes(), [b'1'..=b'2', b'.', b'0'..=b'9']));
    match catalog {
        Some(version) if compare_versions(version, &document.version).is_gt() => version,
        _ => &document.version,
    }
}

/// Loads `bytes` and applies every rejection rule of the merger.
pub(crate) fn load_supported_document(bytes: &[u8]) -> Result<Document<'_>, MergeError> {
    let document = Document::load(bytes)?;
    match crate::support::structural_rejection(&document) {
        Some(StructuralProblem::Encrypted) => {
            return Err(MergeError::Unsupported(
                "encrypted PDFs are not supported by the Rust PDF merger",
            ));
        }
        Some(StructuralProblem::IncrementalOrRepaired) => {
            return Err(MergeError::Unsupported(
                "incremental updates, multi-xref linearized PDFs, and repaired cross-reference data are not supported by the Rust PDF merger",
            ));
        }
        Some(StructuralProblem::Accounting) => {
            return Err(MergeError::Unsupported(
                "cross-reference entries do not match the loaded objects",
            ));
        }
        None => {}
    }
    if let Ok(catalog) = document.catalog() {
        if catalog.has(b"OCProperties") {
            return Err(MergeError::Unsupported(
                "optional-content configurations (/OCProperties) are not supported by the Rust PDF merger",
            ));
        }
        let marked = catalog
            .get_deref(b"MarkInfo", &document)
            .and_then(Object::as_dict)
            .and_then(|info| info.get_deref(b"Marked", &document));
        let tree = catalog.get(b"StructTreeRoot").ok();
        let indirect = matches!(tree, Some(Object::Reference(_)));
        if !indirect && (tree.is_some() || matches!(marked, Ok(Object::Boolean(true)))) {
            return Err(MergeError::Unsupported(
                "PDFs marked as tagged without an indirect structure tree are not supported by the Rust PDF merger",
            ));
        }
        if catalog.has(b"URI") {
            return Err(MergeError::Unsupported(
                "catalog URI settings are not supported by the Rust PDF merger",
            ));
        }
        // Tagged documents are merged with their bookmarks and with a name
        // tree that holds destinations only.
        let outlines = !indirect && catalog.has(b"Outlines");
        let names = catalog.has(b"Names") && !(indirect && names_only_destinations(&document));
        let document_level = [b"AcroForm".as_slice(), b"Dests", b"AF", b"OutputIntents"];
        if outlines || names || document_level.iter().any(|key| catalog.has(key)) {
            return Err(MergeError::Unsupported(
                "document-level bookmarks, forms, named resources, attachments, and output intents are not supported by the Rust PDF merger",
            ));
        }
    }
    Ok(document)
}

/// `true` when `/Names` holds a `/Dests` tree and nothing else.
fn names_only_destinations(document: &Document<'_>) -> bool {
    document
        .catalog()
        .and_then(|catalog| catalog.get_deref(b"Names", document)?.as_dict())
        .is_ok_and(|names| names.iter().all(|(key, _)| key == b"Dests"))
}

/// Whether destinations given as strings are allowed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NamedDestinations {
    /// The output has no name tree to look them up in.
    Refused,
    /// The name tree is copied along (tagged documents).
    Carried,
}

/// Refuses named destinations (`/Dest` names or strings, and `/GoTo`
/// actions whose `/D` is a name or string) anywhere inside `object`. The
/// walk is in pre-order, so the first offending dictionary is reported.
/// `pending` is scratch space for the walk and is left empty.
pub(crate) fn validate_supported_object<'o, 'a: 'o>(
    document: &Document<'_>,
    object: &'o Object<'a>,
    named: NamedDestinations,
    pending: &mut Vec<&'o Object<'a>>,
) -> Result<(), MergeError> {
    assert_eq!(pending.len(), 0);
    let is_container = |value: &&Object<'_>| {
        matches!(
            value,
            Object::Array(_) | Object::Dictionary(_) | Object::Stream(_)
        )
    };
    pending.push(object);
    // Every node is pushed at most once, so the loop runs at most once per
    // node of `object`.
    while let Some(node) = pending.pop() {
        match node {
            Object::Array(items) => push_reversed(pending, items.iter().filter(is_container)),
            Object::Dictionary(dict) => {
                if let Err(error) = validate_destination(document, dict, named) {
                    pending.clear();
                    return Err(error);
                }
                push_reversed(
                    pending,
                    dict.iter().map(|(_, value)| value).filter(is_container),
                );
            }
            Object::Stream(stream) => {
                let values = stream.dict.iter().map(|(_, value)| value);
                push_reversed(pending, values.filter(is_container));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Refuses one dictionary that is a named destination or a named `/GoTo`.
fn validate_destination(
    document: &Document<'_>,
    dict: &Dictionary<'_>,
    named: NamedDestinations,
) -> Result<(), MergeError> {
    let refused = |dest: &Object<'_>| match resolve(document, dest) {
        Object::Name(_) => true,
        Object::String(..) => named == NamedDestinations::Refused,
        _ => false,
    };
    if let Ok(dest) = dict.get(b"Dest")
        && refused(dest)
    {
        return Err(MergeError::Unsupported(
            "named annotation destinations are not supported by the Rust PDF merger",
        ));
    }
    let is_goto = dict
        .get(b"S")
        .ok()
        .and_then(|o| resolve(document, o).as_name().ok())
        == Some(b"GoTo".as_slice());
    if is_goto
        && let Ok(dest) = dict.get(b"D")
        && refused(dest)
    {
        return Err(MergeError::Unsupported(
            "named GoTo destinations are not supported by the Rust PDF merger",
        ));
    }
    Ok(())
}

/// Copies inheritable attributes missing (or `null`) on the page from the
/// nearest ancestor that has them.
pub(crate) fn materialize_inherited_attributes(
    document: &mut Document<'_>,
    page_id: ObjectId,
) -> Result<(), MergeError> {
    let mut inherited: Vec<(&[u8], Object<'_>)> = Vec::new();
    {
        let Some(Object::Dictionary(page)) = document.objects.get(&page_id) else {
            return Err(MergeError::Invalid(
                "page tree references a non-dictionary page object".to_string(),
            ));
        };
        let mut remaining: Vec<&[u8]> = INHERITABLE_PAGE_KEYS
            .iter()
            .copied()
            .filter(|key| {
                page.get(key).map_or(true, |value| {
                    matches!(resolve(document, value), Object::Null)
                })
            })
            .collect();
        let mut visited = HashSet::new();
        visited.insert(page_id);
        let mut parent = page.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
        // Every pass visits a new ancestor or stops, so there are at most as
        // many passes as objects.
        while let Some(parent_id) = parent {
            if remaining.is_empty() || !visited.insert(parent_id) {
                break;
            }
            let Some(Object::Dictionary(parent_dict)) = document.objects.get(&parent_id) else {
                break;
            };
            remaining.retain(|&key| match parent_dict.get(key) {
                Ok(value) if !matches!(resolve(document, value), Object::Null) => {
                    inherited.push((key, value.clone()));
                    false
                }
                _ => true,
            });
            parent = parent_dict
                .get(b"Parent")
                .ok()
                .and_then(|o| o.as_reference().ok());
        }
    }
    if !inherited.is_empty()
        && let Some(Object::Dictionary(page)) = document.objects.get_mut(&page_id)
    {
        for (key, value) in inherited {
            page.set(key, value);
        }
    }
    Ok(())
}

/// Compares `major.minor` version strings (missing parts default to 1.4).
pub(crate) fn compare_versions(left: &str, right: &str) -> Ordering {
    let parse = |version: &str| -> (u32, u32) {
        let mut parts = version.split('.');
        let major = parts.next().and_then(|p| p.parse().ok()).unwrap_or(1);
        let minor = parts.next().and_then(|p| p.parse().ok()).unwrap_or(4);
        (major, minor)
    };
    parse(left).cmp(&parse(right))
}

/// Splits the WASM merge payload: `u32 count`, then per input `u32 length`
/// and the bytes, all little-endian, with no trailing bytes.
/// The count must be in `1..=MAX_MERGE_INPUTS` (see [`MAX_MERGE_INPUTS`]).
///
/// # Errors
/// [`MergeError::Invalid`] for a truncated, empty or over-long payload.
pub fn unpack_inputs(packed: &[u8]) -> Result<Vec<&[u8]>, MergeError> {
    let invalid = |message: &str| MergeError::Invalid(message.to_string());
    let (count, mut rest) = read_u32(packed).ok_or_else(|| invalid("truncated merge payload"))?;
    if count == 0 {
        return Err(invalid("at least one input PDF is required"));
    }
    let count = count as usize;
    if count > MAX_MERGE_INPUTS {
        return Err(invalid("too many merge inputs"));
    }
    if count > rest.len() / size_of::<u32>() {
        return Err(invalid("truncated input length in merge payload"));
    }
    let mut inputs = Vec::new();
    inputs
        .try_reserve_exact(count)
        .map_err(|_| invalid("cannot allocate merge inputs"))?;
    for _ in 0..count {
        let (length, after) =
            read_u32(rest).ok_or_else(|| invalid("truncated input length in merge payload"))?;
        let length = length as usize;
        if length > after.len() {
            return Err(invalid("truncated input bytes in merge payload"));
        }
        let (input, after_input) = after.split_at(length);
        inputs.push(input);
        debug_assert!(after_input.len() < rest.len());
        rest = after_input;
    }
    debug_assert_eq!(inputs.len(), count);
    if !rest.is_empty() {
        return Err(invalid("trailing bytes in merge payload"));
    }
    Ok(inputs)
}

fn read_u32(bytes: &[u8]) -> Option<(u32, &[u8])> {
    let (head, rest) = bytes.split_first_chunk::<4>()?;
    Some((u32::from_le_bytes(*head), rest))
}
