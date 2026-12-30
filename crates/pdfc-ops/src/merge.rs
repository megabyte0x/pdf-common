//! Merging whole PDFs in input order.
//!
//! Each input's pages are copied in page-tree order with every object they
//! reach; inherited page attributes (`/MediaBox`, `/CropBox`, `/Rotate`,
//! `/Resources`) are materialised on each page; references between copied
//! objects (annotation `/P`, `/A`, `/D`, `/Popup`, `/AP`, ...) are remapped
//! and references to objects that were not copied become `null`. The
//! result uses the highest input version (at least 1.5) and is written
//! compactly with object streams.
//!
//! ## What is carried from each input
//! - **Bookmarks** are chained in input order under one outline.
//! - **Named destinations**, from the `/Names /Dests` tree and from the
//!   PDF 1.1 `/Dests` dictionary. A name that two inputs define is renamed
//!   in the later one, together with every link, bookmark and `GoTo`
//!   action of that input that uses it. A name that an input uses without
//!   defining it stays undefined.
//! - **Interactive forms**: the fields of all inputs form one `/AcroForm`.
//!   A top-level field whose name an earlier input uses is renamed (two
//!   fields with one name would share their value), the default resources
//!   are combined (a clashing font name is renamed, with the default
//!   appearance strings that select it), and the form-wide defaults of a
//!   later input are written onto its own fields. XFA data is removed: it
//!   describes one form and cannot describe several.
//! - **Name trees**: attachments, document scripts and the other trees of
//!   `/Names`, with clashing keys renamed in the later input.
//! - **Layers** (optional content): groups, order, initial states, usage
//!   rules, locks and radio groups of every input in one default
//!   configuration, and the alternate configurations.
//! - **Output intents** (the first of each subtype), **associated files**,
//!   and **page labels**. A base address for relative links (`/URI`) is
//!   kept when every input declares the same one; otherwise the relative
//!   links of an input are resolved against its base.
//! - **Developer extensions** (`/Extensions`) of every input, each once,
//!   except the two that say how a file is encrypted and protected: the
//!   result is not encrypted. **Requirements** (`/Requirements`), each
//!   once.
//! - **Document parts** (`/DPartRoot`). The part trees of the inputs
//!   become one tree: the parts under each root follow one another under
//!   the root of the first input that has parts, and every page names its
//!   part. That root keeps its metadata only when the roots of all inputs
//!   carry equal metadata. Pages of an input without parts belong to no
//!   part. The trees are joined only when they name their levels alike
//!   (`/NodeNameList`, `/RecordLevel`); when they do not, or when a tree
//!   is malformed, the parts concerned are left out and
//!   [`MergeNoteKind::DocumentPartsRemoved`] names the input.
//!
//! - **Document information and XMP metadata** of one input, so that the
//!   author of one document never stands beside the title of another: the
//!   first input with a title, or else the first that says anything. What
//!   its metadata claims about its own file is left out: that it conforms
//!   to a standard, and which document and version it is; with several
//!   inputs also whether it is trapped. In a PDF 2.0 result, information
//!   that PDF 2.0 states as metadata moves there.
//! - **Viewer preferences, page mode, page layout and language**, each
//!   where every input states the same. The page range offered for
//!   printing is put together from all inputs: one that names none prints
//!   whole.
//! - **The open action and the document's own events** (`/OpenAction`,
//!   `/AA`) of the first input: the result opens as that one does.
//! - **Article threads** of every input.
//! - **Collections** (portfolios). The only one is kept as it is; several
//!   become one, with the columns and folders of all and the look of the
//!   first. When the first input is not a collection, the list of files is
//!   hidden at first, so that the result opens with its pages. When the
//!   collections cannot be made into one, the files are kept without them
//!   and [`MergeNoteKind::CollectionRemoved`] names the inputs.
//!
//! ## Tagged PDF
//! The tags of tagged inputs are merged too. The structure trees become
//! kids of one new `/Document` element, parent-tree keys are renumbered,
//! and element IDs, role names and class names that clash between inputs
//! are renamed. When every input is tagged, the catalog gets `/MarkInfo`,
//! a `/Lang` when every input declares one (inputs in another language
//! carry theirs on their top element), and the title also as metadata,
//! where PDF/UA looks for it. A PDF/UA identifier is kept only when all
//! inputs carry the same one: it repeats their claim, and nothing here
//! checks it. Every other claim, such as a PDF/A identifier, is left out.
//!
//! When tagged and untagged inputs are merged together, the tags are kept
//! but the result does not claim to be a Tagged PDF: `/Marked` is `false`
//! and there is no PDF/UA identifier, because the pages of the untagged
//! inputs have no tags ([`MergeNoteKind::Untagged`] names those inputs).
//!
//! ## Damaged and signed inputs
//! By default ([`MergeOptions`]) an input whose cross-reference data had
//! to be repaired is merged as the repair read it, and a page tree with a
//! wrong count or a loop is walked the way viewers walk it.
//! [`merge_pdfs_with`] reports each of these as a [`MergeNote`] and can
//! refuse such inputs instead.
//!
//! A signed input is refused by default, like on every other path of this
//! crate that rewrites a file: no signature of an input can cover the
//! merged document. With [`SignaturePolicy::Remove`] the signatures are
//! removed and the input is merged; the signature fields stay, unsigned.
//!
//! ## Refused inputs
//! [`MergeError::Unsupported`]: encrypted inputs, signed inputs unless the
//! caller lets their signatures go, a tagged input whose page tree lists a
//! page twice, structure trees beyond the limits of [`crate::structure`],
//! and structure elements that are not indirect objects.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::fmt;

use pdfc_core::{Dictionary, Document, Object, ObjectId};

use crate::about::About;
use crate::copy::{OutputBuilder, push_reversed};
use crate::doc::{SignaturePolicy, catalog_id, is_signed, remove_signatures};
pub use crate::level::{MERGE_FORM_FIELDS_MAX, MERGE_LAYERS_MAX, MERGE_OUTLINE_ITEMS_MAX};
use crate::level::{SourceLevel, has_document_level};
use crate::part_pages::{self, PartNodes};
use crate::portfolio::Portfolio;
use crate::structure::{SourceStructure, is_tagged};
use crate::support::{
    PageTreeError, StructuralProblem, collect_ordered_pages, collect_pages_leniently,
    object_accounting_is_complete, resolve,
};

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

/// What a merge does with inputs that cannot be carried over unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MergeOptions {
    /// Signed inputs: refuse them (the default), or remove their
    /// signatures and merge what is left.
    pub signatures: SignaturePolicy,
    /// Accept inputs whose cross-reference data had to be rebuilt or
    /// repaired, or lists objects that cannot be read (default `true`).
    pub allow_recovered: bool,
}

impl Default for MergeOptions {
    fn default() -> Self {
        Self {
            signatures: SignaturePolicy::Reject,
            allow_recovered: true,
        }
    }
}

/// Something a merge changed or repaired in one input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MergeNote {
    /// Position of the input (0-based).
    pub input: usize,
    /// What happened.
    pub kind: MergeNoteKind,
}

/// The kinds of [`MergeNote`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum MergeNoteKind {
    /// The cross-reference data was rebuilt or repaired while loading.
    Recovered,
    /// The cross-reference data lists objects that could not be read;
    /// references to them are `null` in the result.
    MissingObjects,
    /// The page tree had a wrong count, a loop or untyped nodes, and was
    /// walked leniently.
    PageTreeRepaired,
    /// This many signature values were removed.
    SignaturesRemoved(usize),
    /// XFA form data was removed; the fields themselves are kept.
    XfaRemoved,
    /// This many top-level form fields were renamed, because an earlier
    /// input uses their names.
    FieldsRenamed(usize),
    /// The input has no tags while another input has: the result keeps
    /// the tags but is not marked as a Tagged PDF.
    Untagged,
    /// The document parts of this input are not in the result: its part
    /// tree is malformed, or the trees of the inputs do not fit together.
    DocumentPartsRemoved,
    /// This input is a collection (a portfolio), and its folders, columns
    /// and view are not in the result, because the collections of the
    /// inputs could not be made into one. The files are kept.
    CollectionRemoved,
}

/// A merged document with what happened on the way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Merged {
    /// The merged PDF.
    pub bytes: Vec<u8>,
    /// What was changed or repaired, ordered by input.
    pub notes: Vec<MergeNote>,
}

/// Merges up to [`MAX_MERGE_INPUTS`] files from `inputs` (each a complete PDF file) into one PDF,
/// with the default [`MergeOptions`].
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
    merge_pdfs_with(inputs, &MergeOptions::default()).map(|merged| merged.bytes)
}

/// As [`merge_pdfs`], with a choice of what happens to signed and damaged
/// inputs, and with notes on what was changed.
///
/// # Errors
/// As [`merge_pdfs`]; [`MergeError::Unsupported`] also for a signed or
/// damaged input that `options` refuses.
///
/// # Examples
/// ```
/// use pdfc_ops::merge::{MergeError, MergeOptions, merge_pdfs_with};
/// let options = MergeOptions { allow_recovered: false, ..MergeOptions::default() };
/// assert!(matches!(merge_pdfs_with(&[], &options), Err(MergeError::Invalid(_))));
/// ```
pub fn merge_pdfs_with(inputs: &[&[u8]], options: &MergeOptions) -> Result<Merged, MergeError> {
    if inputs.is_empty() {
        return Err(MergeError::Invalid(
            "at least one input PDF is required".to_string(),
        ));
    }
    if inputs.len() > MAX_MERGE_INPUTS {
        return Err(MergeError::Invalid("too many merge inputs".to_string()));
    }
    let mut notes = Vec::new();
    let mut documents = Vec::with_capacity(inputs.len());
    let mut max_version = "1.5".to_string();
    for (input, bytes) in inputs.iter().enumerate() {
        let document = load_for_merge(bytes, input, *options, &mut notes)?;
        let version = document.effective_version();
        if compare_versions(version, &max_version) == Ordering::Greater {
            max_version = version.to_string();
        }
        documents.push(document);
    }
    debug_assert_eq!(documents.len(), inputs.len());
    if documents.iter().any(has_document_level) {
        return merge_documents(documents, max_version, notes);
    }

    // Pages only: nothing in any catalog needs carrying.
    let inputs = documents.len();
    let mut output = OutputBuilder::new();
    for (input, mut document) in documents.into_iter().enumerate() {
        let (pages, parts) = pages_for_merge(&mut document, input, &mut notes)?;
        output.about.add(About::read(&document, pages.len()));
        let named = NamedDestinations::Ignored;
        output.append_pages_owned(document, &pages, &pages, named, parts.as_ref())?;
    }
    let finished = output.finish_with_notes(max_version);
    let found = finished.notes.into_iter();
    notes.extend(found.map(|(input, kind)| MergeNote { input, kind }));
    let notes = by_input(&notes, inputs);
    Ok(Merged {
        bytes: finished.bytes,
        notes,
    })
}

/// Merges documents of which at least one has tags or document-level data.
fn merge_documents(
    mut documents: Vec<Document<'_>>,
    version: String,
    mut notes: Vec<MergeNote>,
) -> Result<Merged, MergeError> {
    let mut portfolio = Portfolio::combine(&mut documents);
    let mut structures = Vec::with_capacity(documents.len());
    for document in &documents {
        let tagged = is_tagged(document);
        let structure = tagged.then(|| SourceStructure::read(document));
        structures.push(structure.transpose()?);
    }
    let languages: Vec<_> = structures
        .iter()
        .flatten()
        .map(SourceStructure::language)
        .collect();
    let untagged = languages.len() < documents.len();
    if !languages.is_empty() {
        let untagged = structures
            .iter()
            .enumerate()
            .filter(|(_, tags)| tags.is_none());
        notes.extend(untagged.map(|(input, _)| MergeNote {
            input,
            kind: MergeNoteKind::Untagged,
        }));
    }
    let inputs = documents.len();
    let mut levels: Vec<SourceLevel<'_>> = documents.iter().map(SourceLevel::read).collect();
    if let (Some(level), Some(document)) = (levels.first_mut(), documents.first()) {
        level.read_events(document);
    }
    if let Some(portfolio) = &mut portfolio {
        portfolio.move_files(&mut levels);
    }
    // One base address for the result only when all inputs agree on it.
    let common_base = levels
        .first()
        .and_then(SourceLevel::base)
        .filter(|&base| levels.iter().all(|level| level.base() == Some(base)));
    let common_base = common_base.map(<[u8]>::to_vec);
    let mut output = OutputBuilder::documents(&languages, untagged, common_base)?;
    output.start_portfolio(portfolio);
    let sources = documents.into_iter().zip(structures).zip(levels);
    for (input, ((mut document, structure), level)) in sources.enumerate() {
        let (pages, parts) = pages_for_merge(&mut document, input, &mut notes)?;
        output.about.add(About::read(&document, pages.len()));
        output.append_document(document, &pages, &pages, structure, level, parts.as_ref())?;
    }
    let finished = output.finish_with_notes(version);
    let found = finished.notes.into_iter();
    notes.extend(found.map(|(input, kind)| MergeNote { input, kind }));
    let notes = by_input(&notes, inputs);
    Ok(Merged {
        bytes: finished.bytes,
        notes,
    })
}

/// The notes ordered by input, keeping the order they were made in for
/// each input. There are few notes, so no sort is needed.
fn by_input(notes: &[MergeNote], inputs: usize) -> Vec<MergeNote> {
    if notes.is_sorted_by_key(|note| note.input) {
        return notes.to_vec();
    }
    let mut ordered = Vec::with_capacity(notes.len());
    // At most `MAX_MERGE_INPUTS` passes over the notes.
    for input in 0..inputs {
        ordered.extend(notes.iter().filter(|note| note.input == input));
    }
    debug_assert_eq!(ordered.len(), notes.len());
    ordered
}

/// The pages of a merge input in order, with inherited attributes written
/// onto each, and its document parts when it has them (every page then
/// names its part). A page tree that the strict walk refuses is walked
/// leniently.
fn pages_for_merge(
    document: &mut Document<'_>,
    input: usize,
    notes: &mut Vec<MergeNote>,
) -> Result<(Vec<ObjectId>, Option<PartNodes>), MergeError> {
    let pages = if let Ok(pages) = collect_ordered_pages(document) {
        pages
    } else {
        let pages = collect_pages_leniently(document)?;
        notes.push(MergeNote {
            input,
            kind: MergeNoteKind::PageTreeRepaired,
        });
        pages
    };
    for &page_id in &pages {
        materialize_inherited_attributes(document, page_id)?;
    }
    let parts = part_pages::mark_pages(document, &pages);
    if parts.was_removed() {
        notes.push(MergeNote {
            input,
            kind: MergeNoteKind::DocumentPartsRemoved,
        });
    }
    Ok((pages, parts.into_nodes()))
}

/// Loads one merge input and applies `options` to damage and signatures.
fn load_for_merge<'b>(
    bytes: &'b [u8],
    input: usize,
    options: MergeOptions,
    notes: &mut Vec<MergeNote>,
) -> Result<Document<'b>, MergeError> {
    let mut document = Document::load(bytes)?;
    let mut note = |kind: MergeNoteKind| notes.push(MergeNote { input, kind });
    if document.is_encrypted() || document.was_encrypted() || document.trailer.has(b"Encrypt") {
        return Err(MergeError::Unsupported(
            "encrypted PDFs are not supported by the Rust PDF merger",
        ));
    }
    if document.xref_section_count == 0 || document.xref_recovery.is_some() {
        if !options.allow_recovered {
            return Err(MergeError::Unsupported(
                "PDFs whose cross-reference data had to be repaired are not supported by the Rust PDF merger",
            ));
        }
        note(MergeNoteKind::Recovered);
    }
    if !object_accounting_is_complete(&document) {
        if !options.allow_recovered {
            return Err(MergeError::Unsupported(
                "cross-reference entries do not match the loaded objects",
            ));
        }
        note(MergeNoteKind::MissingObjects);
    }
    if is_signed(&document) {
        if options.signatures == SignaturePolicy::Reject {
            return Err(MergeError::Unsupported(
                "signed PDFs are merged only when their signatures may be removed",
            ));
        }
        let removed = remove_signatures(&mut document).map_err(|_| {
            MergeError::Unsupported("the PDF has more signatures than the Rust PDF merger removes")
        })?;
        note(MergeNoteKind::SignaturesRemoved(removed));
    }
    settle_structure_root(&mut document);
    Ok(document)
}

/// Makes the structure tree root an indirect object, which the tag merger
/// needs, and drops a root that is not a dictionary: such a document has
/// no tags to keep.
pub(crate) fn settle_structure_root(document: &mut Document<'_>) {
    let Ok(catalog) = document.catalog() else {
        return;
    };
    let root = match catalog.get_optional(b"StructTreeRoot") {
        None => return,
        Some(Object::Reference(id)) if document.get_dictionary(*id).is_ok() => return,
        Some(Object::Dictionary(root)) => Some(root.clone()),
        Some(_) => None,
    };
    let root = root.map(|root| document.add_object(root));
    if let Ok(catalog_id) = catalog_id(document)
        && let Ok(catalog) = document.get_dictionary_mut(catalog_id)
    {
        match root {
            Some(root) => catalog.set("StructTreeRoot", root),
            None => {
                catalog.remove(b"StructTreeRoot");
            }
        }
    }
}

/// Loads `bytes` and applies every rejection rule of the page extractor
/// ([`crate::split::PageExtractor`]), which copies pages only.
pub(crate) fn load_supported_document(bytes: &[u8]) -> Result<Document<'_>, MergeError> {
    let document = Document::load(bytes)?;
    match crate::support::structural_rejection(&document) {
        Some(StructuralProblem::Encrypted) => {
            return Err(MergeError::Unsupported(
                "encrypted PDFs are not supported by the Rust PDF merger",
            ));
        }
        Some(StructuralProblem::Repaired) => {
            return Err(MergeError::Unsupported(
                "PDFs whose cross-reference data had to be repaired are not supported by the Rust PDF merger",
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
    /// Nothing is checked: a merge carries the destinations, or no input
    /// defines any.
    Ignored,
}

/// Refuses named destinations (`/Dest` names or strings, and `/GoTo`
/// actions whose `/D` is a name or string) anywhere inside `object`. The
/// walk is in pre-order, so the first offending dictionary is reported.
/// `pending` is scratch space for the walk and is left empty.
pub(crate) fn validate_supported_object<'o, 'a: 'o>(
    document: &Document<'_>,
    object: &'o Object<'a>,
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
                if let Err(error) = validate_destination(document, dict) {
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
fn validate_destination(document: &Document<'_>, dict: &Dictionary<'_>) -> Result<(), MergeError> {
    let refused = |dest: &Object<'_>| {
        matches!(
            resolve(document, dest),
            Object::Name(_) | Object::String(..)
        )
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
