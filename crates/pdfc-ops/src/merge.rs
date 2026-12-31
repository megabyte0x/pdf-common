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
//!   fields with one name would share their value), and the actions and
//!   scripts of its input follow (see below). The default resources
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
//! ## Scripts of forms
//! Scripts find a field by its name, so those of an input whose fields are
//! renamed are changed to use the new names, and so are the actions that
//! submit, reset or hide fields by name.
//!
//! - A name that is written out, as in `getField("Total")`, is replaced. A
//!   name that a script puts together while it runs, as in
//!   `getField("Row" + i)`, is turned into the new one by a small function
//!   that is added to the scripts of the document.
//! - Where a script reads the name of a field, it gets the old name, so
//!   that `event.target.name == "Total"` is still true.
//! - Functions and variables that scripts of an earlier input define too
//!   are renamed: all scripts of a document share them, and the last
//!   definition would replace the others.
//! - [`MergeNoteKind::ScriptsNotFollowed`] counts scripts that may still use
//!   an old name.
//!
//! What acts on every field of a document acts on those of all inputs
//! after a merge, such as `resetForm()` without names. The scripts of an
//! input whose fields keep their names are not changed at all.
//!
//! ## Memory
//! Inputs are loaded, copied and written out one after another, so a merge
//! holds the parsed objects of one input at a time (and of the first few
//! small ones, to save time), however many there are.
//! What it keeps to the end is small: names, form fields, tags of page
//! content, and the position of every object in the result.
//!
//! [`merge_pdfs`] and [`merge_pdfs_with`] take and return whole files, which
//! are in memory on top of that. [`merge_pdfs_to`] writes the result as it
//! is made, and [`merge_files`] and [`merge_fetched`] also read the inputs
//! one at a time: use them for many or large files. A merge of inputs with
//! document parts is the exception: it keeps all objects but streams until
//! the end.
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
use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::io::Write;
use std::path::Path;

use pdfc_core::{Dictionary, Document, Object, ObjectId, ObjectWriter};

use crate::about::About;
use crate::copy::{OutputBuilder, push_reversed};
use crate::doc::{SignaturePolicy, catalog_id, is_signed, remove_signatures};
pub use crate::level::{MERGE_FORM_FIELDS_MAX, MERGE_LAYERS_MAX, MERGE_OUTLINE_ITEMS_MAX};
use crate::level::{SourceLevel, base_of, has_document_level};
use crate::part_pages::{self, PartNodes, declares_parts};
use crate::portfolio::{CollectionOf, Portfolio};
use crate::structure::{SourceStructure, catalog_language, is_tagged};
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
    /// Form fields of this input were renamed, and this many of its
    /// scripts may still use an old name: they cannot be read, pass the
    /// functions that look up fields around under other names, or run code
    /// that they put together themselves.
    ScriptsNotFollowed(usize),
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
    // The result is about as long as the inputs together. Reserved once,
    // the buffer is not copied while it grows.
    let total = inputs.iter().map(|input| input.len()).sum();
    let mut bytes = Vec::new();
    bytes
        .try_reserve(total)
        .map_err(|_| MergeError::Invalid("cannot allocate the merged PDF".to_string()))?;
    let notes = merge_pdfs_to(inputs, options, &mut bytes)?;
    Ok(Merged { bytes, notes })
}

/// As [`merge_pdfs_with`], but writes the merged PDF to `target` piece by
/// piece instead of returning it, so that the result is never held in
/// memory. Returns the notes.
///
/// `target` receives many small writes: wrap a file in a
/// [`std::io::BufWriter`]. Inputs are checked when their turn comes, so
/// after an error `target` may have received the beginning of a file that
/// is not a complete PDF: discard it.
///
/// # Errors
/// As [`merge_pdfs_with`]; [`MergeError::Invalid`] also when `target`
/// fails.
///
/// # Examples
/// ```
/// use pdfc_ops::merge::{MergeError, MergeOptions, merge_pdfs_to};
/// let mut merged = Vec::new();
/// let result = merge_pdfs_to(&[], &MergeOptions::default(), &mut merged);
/// assert!(matches!(result, Err(MergeError::Invalid(_))));
/// assert!(merged.is_empty());
/// ```
pub fn merge_pdfs_to<W: Write>(
    inputs: &[&[u8]],
    options: &MergeOptions,
    target: W,
) -> Result<Vec<MergeNote>, MergeError> {
    let source = InMemory {
        inputs,
        options: *options,
        parsed: Kept::up_to(PARSED_BYTES_KEPT_MAX),
    };
    merge_loaded(inputs.len(), source, target)
}

/// Merges `count` inputs that `fetch` reads one at a time (it gets the
/// position of the input, 0-based, and returns the complete file), and
/// writes the merged PDF to `target` piece by piece. Neither the inputs
/// nor the result are held in memory together: the merge holds one input
/// at a time, and a few small ones.
///
/// Every input is fetched once to see what the merge has to carry, and
/// most are fetched a second time when their turn comes to be copied, so
/// `fetch` must return the same bytes each time. The result is the one
/// [`merge_pdfs_with`] gives for the same inputs.
///
/// `target` is written to as by [`merge_pdfs_to`].
///
/// # Errors
/// As [`merge_pdfs_to`]; [`MergeError::Invalid`] also when `fetch` fails.
///
/// # Examples
/// ```
/// use pdfc_ops::merge::{MergeError, MergeOptions, merge_fetched};
/// let fetch = |_input: usize| -> std::io::Result<Vec<u8>> { unreachable!() };
/// let result = merge_fetched(0, fetch, &MergeOptions::default(), Vec::new());
/// assert!(matches!(result, Err(MergeError::Invalid(_))));
/// ```
pub fn merge_fetched<W: Write>(
    count: usize,
    fetch: impl FnMut(usize) -> std::io::Result<Vec<u8>>,
    options: &MergeOptions,
    target: W,
) -> Result<Vec<MergeNote>, MergeError> {
    let source = Fetched {
        fetch,
        options: *options,
        read: Kept::up_to(FETCHED_BYTES_KEPT_MAX),
    };
    merge_loaded(count, source, target)
}

/// Merges the files at `paths` into `target`: [`merge_fetched`] with
/// inputs read from the file system.
///
/// # Errors
/// As [`merge_fetched`].
///
/// # Examples
/// ```
/// use pdfc_ops::merge::{MergeError, MergeOptions, merge_files};
/// let paths: [&str; 0] = [];
/// let result = merge_files(&paths, &MergeOptions::default(), Vec::new());
/// assert!(matches!(result, Err(MergeError::Invalid(_))));
/// ```
pub fn merge_files<P: AsRef<Path>, W: Write>(
    paths: &[P],
    options: &MergeOptions,
    target: W,
) -> Result<Vec<MergeNote>, MergeError> {
    merge_fetched(
        paths.len(),
        |input| std::fs::read(&paths[input]),
        options,
        target,
    )
}

/// Raw inputs of [`merge_fetched`] stay in memory between the look at all
/// inputs and their copy while they are together at most this long, which
/// saves reading small inputs twice.
const FETCHED_BYTES_KEPT_MAX: usize = 4 << 20;

/// Inputs in memory are parsed once and stay so until their copy while
/// they are together at most this long. Small merges save the look at each
/// input before it is loaded; larger ones hold one parsed input at a time.
const PARSED_BYTES_KEPT_MAX: usize = 16 << 20;

/// What the facts of an input are read from (see [`InputFacts`]).
const FACT_PATHS: [&[&[u8]]; 4] = [
    &[b"Version"],
    &[b"Lang"],
    &[b"URI", b"Base"],
    &[b"StructTreeRoot"],
];

/// What a merge has to know of every input before it copies the first.
#[derive(Debug, PartialEq)]
struct InputFacts {
    version: String,
    /// The catalog holds data that only the document-level path carries.
    document_level: bool,
    tagged: bool,
    /// The catalog language, for a tagged input only.
    language: Option<Vec<u8>>,
    /// The base address of relative links.
    base: Option<Vec<u8>>,
    /// The catalog names a tree of document parts.
    parts: bool,
    collection: CollectionOf,
}

impl InputFacts {
    /// The facts of a loaded input. Everything here but the collection
    /// comes from the catalog and [`FACT_PATHS`], so that it can be read
    /// without loading the whole input.
    fn read(document: &Document<'_>) -> Self {
        let tagged = is_tagged(document);
        let catalog = document.catalog().ok().filter(|_| tagged);
        Self {
            version: document.effective_version().to_string(),
            document_level: has_document_level(document),
            tagged,
            language: catalog.and_then(|catalog| catalog_language(document, catalog)),
            base: base_of(document),
            parts: declares_parts(document),
            collection: CollectionOf::read(document),
        }
    }

    /// The facts of the input `bytes`, without loading all of it; `None`
    /// for an input that needs repair, is encrypted or is a collection.
    fn peek(bytes: &[u8]) -> Option<Self> {
        let mut document = Document::load_catalog(bytes, &FACT_PATHS)?;
        if document.catalog().ok()?.has(b"Collection") {
            return None;
        }
        settle_structure_root(&mut document);
        Some(Self::read(&document))
    }
}

/// The notes on one input while it is loaded.
type LoadNotes = Vec<MergeNoteKind>;

/// The inputs of a merge. The merge asks for the facts of each input in
/// order, and then for each document in order.
trait Inputs {
    fn facts(&mut self, input: usize) -> Result<InputFacts, MergeError>;
    /// Loads the document and hands it to `copy`, with the notes made
    /// while it was loaded.
    fn with_document<R>(
        &mut self,
        input: usize,
        copy: impl FnOnce(Document<'_>, LoadNotes) -> Result<R, MergeError>,
    ) -> Result<R, MergeError>;
}

/// Inputs that are in memory.
struct InMemory<'a, 'i> {
    inputs: &'i [&'a [u8]],
    options: MergeOptions,
    /// Inputs that are parsed already.
    parsed: Kept<(Document<'a>, LoadNotes)>,
}

impl Inputs for InMemory<'_, '_> {
    fn facts(&mut self, input: usize) -> Result<InputFacts, MergeError> {
        let bytes = self.inputs[input];
        if !self.parsed.has_room(bytes.len())
            && let Some(facts) = InputFacts::peek(bytes)
        {
            return Ok(facts);
        }
        let mut notes = LoadNotes::new();
        let document = load_for_merge(bytes, self.options, &mut notes)?;
        let facts = InputFacts::read(&document);
        self.parsed.keep(input, bytes.len(), (document, notes));
        Ok(facts)
    }

    fn with_document<R>(
        &mut self,
        input: usize,
        copy: impl FnOnce(Document<'_>, LoadNotes) -> Result<R, MergeError>,
    ) -> Result<R, MergeError> {
        if let Some((document, notes)) = self.parsed.take(input) {
            return copy(document, notes);
        }
        let mut notes = LoadNotes::new();
        let document = load_for_merge(self.inputs[input], self.options, &mut notes)?;
        copy(document, notes)
    }
}

/// Inputs that a function reads one at a time.
struct Fetched<F> {
    fetch: F,
    options: MergeOptions,
    /// Small inputs that are read already.
    read: Kept<Vec<u8>>,
}

impl<F: FnMut(usize) -> std::io::Result<Vec<u8>>> Fetched<F> {
    fn bytes(&mut self, input: usize) -> Result<Vec<u8>, MergeError> {
        if let Some(bytes) = self.read.take(input) {
            return Ok(bytes);
        }
        (self.fetch)(input).map_err(|error| {
            MergeError::Invalid(format!("input {input} could not be read: {error}"))
        })
    }
}

impl<F: FnMut(usize) -> std::io::Result<Vec<u8>>> Inputs for Fetched<F> {
    fn facts(&mut self, input: usize) -> Result<InputFacts, MergeError> {
        let bytes = self.bytes(input)?;
        let facts = if let Some(facts) = InputFacts::peek(&bytes) {
            facts
        } else {
            let document = load_for_merge(&bytes, self.options, &mut LoadNotes::new())?;
            InputFacts::read(&document)
        };
        self.read.keep(input, bytes.len(), bytes);
        Ok(facts)
    }

    fn with_document<R>(
        &mut self,
        input: usize,
        copy: impl FnOnce(Document<'_>, LoadNotes) -> Result<R, MergeError>,
    ) -> Result<R, MergeError> {
        let bytes = self.bytes(input)?;
        let mut notes = LoadNotes::new();
        let document = load_for_merge(&bytes, self.options, &mut notes)?;
        copy(document, notes)
    }
}

/// Values kept for inputs from the first pass over them to the second,
/// for as many inputs as fit a number of bytes.
struct Kept<T> {
    values: VecDeque<(usize, T)>,
    bytes_left: usize,
}

impl<T> Kept<T> {
    const fn up_to(bytes: usize) -> Self {
        Self {
            values: VecDeque::new(),
            bytes_left: bytes,
        }
    }

    const fn has_room(&self, bytes: usize) -> bool {
        bytes <= self.bytes_left
    }

    /// Keeps the value of `input`, which is `bytes` long, if there is room.
    /// Inputs come in ascending order.
    fn keep(&mut self, input: usize, bytes: usize, value: T) {
        if let Some(left) = self.bytes_left.checked_sub(bytes) {
            debug_assert!(self.values.back().is_none_or(|(last, _)| *last < input));
            self.bytes_left = left;
            self.values.push_back((input, value));
        }
    }

    /// The value kept for `input`, which is the first still kept or none.
    fn take(&mut self, input: usize) -> Option<T> {
        if self.values.front()?.0 != input {
            return None;
        }
        self.values.pop_front().map(|(_, value)| value)
    }
}

/// The merge itself: a first pass over the inputs for what the result has
/// to hold, and a second that copies each input and writes it out before
/// the next is loaded.
fn merge_loaded<W: Write>(
    count: usize,
    mut inputs: impl Inputs,
    target: W,
) -> Result<Vec<MergeNote>, MergeError> {
    if count == 0 {
        return Err(MergeError::Invalid(
            "at least one input PDF is required".to_string(),
        ));
    }
    if count > MAX_MERGE_INPUTS {
        return Err(MergeError::Invalid("too many merge inputs".to_string()));
    }
    let mut facts = Vec::with_capacity(count);
    for input in 0..count {
        facts.push(inputs.facts(input)?);
    }
    let mut version = "1.5".to_string();
    for input in &facts {
        if compare_versions(&input.version, &version) == Ordering::Greater {
            version.clone_from(&input.version);
        }
    }
    let mut notes = Vec::new();
    let with_level = facts.iter().any(|input| input.document_level);
    let mut output = if with_level {
        let tagged = facts.iter().filter(|input| input.tagged);
        let languages: Vec<_> = tagged.map(|input| input.language.clone()).collect();
        let untagged = languages.len() < count;
        if !languages.is_empty() {
            let untagged = (0..count).filter(|&input| !facts[input].tagged);
            notes.extend(untagged.map(|input| MergeNote {
                input,
                kind: MergeNoteKind::Untagged,
            }));
        }
        // One base address for the result only when all inputs agree on it.
        let first = facts.first().and_then(|input| input.base.as_deref());
        let common = first.filter(|&base| facts.iter().all(|i| i.base.as_deref() == Some(base)));
        let mut output =
            OutputBuilder::documents(&languages, untagged, common.map(<[u8]>::to_vec))?;
        if let Some(portfolio) = Portfolio::combine(facts.iter().map(|input| &input.collection)) {
            output.start_portfolio(portfolio);
        }
        output
    } else {
        // Pages only: nothing in any catalog needs carrying.
        OutputBuilder::new()
    };
    // The document parts are written again at the end from the pages and
    // parts of all inputs, which therefore stay in memory.
    let keep_plain = facts.iter().any(|input| input.parts);

    let mut loading: Vec<LoadNotes> = Vec::with_capacity(count);
    let mut writer = ObjectWriter::new(target, &version).map_err(MergeError::from)?;
    for (input, facts) in facts.iter().enumerate() {
        let copy = |mut document: Document<'_>, found: LoadNotes| {
            loading.push(found);
            if InputFacts::read(&document) != *facts {
                // The result was laid out for something else. A file cannot
                // read differently the second time unless it changed.
                return Err(MergeError::Invalid(format!(
                    "input {input} changed while it was merged"
                )));
            }
            let copied = if with_level {
                if let Some(portfolio) = output.portfolio() {
                    portfolio.rename_items(input, &mut document);
                }
                let tagged = is_tagged(&document);
                let structure = tagged.then(|| SourceStructure::read(&document));
                let structure = structure.transpose()?;
                let mut level = SourceLevel::read(&document);
                if input == 0 {
                    level.read_events(&document);
                }
                if let Some(portfolio) = output.portfolio() {
                    portfolio.move_files(input, &mut level);
                }
                let (pages, parts) = pages_for_merge(&mut document, input, &mut notes)?;
                let about = About::read(&document, pages.len());
                output.about.add(about.into_owned());
                output.append_document(
                    document,
                    &pages,
                    &pages,
                    structure,
                    level,
                    parts.as_ref(),
                )?
            } else {
                let (pages, parts) = pages_for_merge(&mut document, input, &mut notes)?;
                let about = About::read(&document, pages.len());
                output.about.add(about.into_owned());
                let named = NamedDestinations::Ignored;
                output.append_pages_owned(document, &pages, &pages, named, parts.as_ref())?
            };
            output.write_copied(&mut writer, copied, keep_plain)
        };
        inputs.with_document(input, copy)?;
    }
    let found = output.finish_to(writer, version)?.into_iter();
    notes.extend(found.map(|(input, kind)| MergeNote { input, kind }));
    Ok(by_input(loading, &notes))
}

/// The notes ordered by input: for each input what loading it found, then
/// the `later` notes in the order they were made.
fn by_input(loading: Vec<Vec<MergeNoteKind>>, later: &[MergeNote]) -> Vec<MergeNote> {
    let mut ordered = Vec::with_capacity(later.len());
    // At most `MAX_MERGE_INPUTS` passes over the few later notes.
    for (input, found) in loading.into_iter().enumerate() {
        ordered.extend(found.into_iter().map(|kind| MergeNote { input, kind }));
        ordered.extend(later.iter().filter(|note| note.input == input));
    }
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
    options: MergeOptions,
    notes: &mut Vec<MergeNoteKind>,
) -> Result<Document<'b>, MergeError> {
    let mut document = Document::load(bytes)?;
    let mut note = |kind: MergeNoteKind| notes.push(kind);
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
