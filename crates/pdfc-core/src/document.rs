//! The in-memory document.

use std::collections::BTreeMap;

use crate::dictionary::Dictionary;
use crate::encryption::integrity::{self, Integrity, IntegrityState};
use crate::encryption::recipients::{self, KeyDecrypter};
use crate::encryption::{DecryptionInfo, SecurityHandler};
use crate::error::{Error, Result};
use crate::ids::{IdSet, IdState};
use crate::object::{Object, ObjectId};
use crate::reader::{LoadOptions, Loader};
use crate::xref::{Xref, XrefRecovery};

/// Maximum depth of the page tree walked by [`Document::get_pages`].
pub const MAX_PAGE_TREE_DEPTH: usize = 1024;

/// A compressed object that still has to be read from its object stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PendingCompressed {
    pub(crate) number: u32,
    pub(crate) container: u32,
    pub(crate) index: u32,
}

/// What is needed to finish loading an encrypted document later.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct EncryptionState<'a> {
    pub(crate) dict: Dictionary<'a>,
    pub(crate) object_id: Option<ObjectId>,
    pub(crate) first_id: Vec<u8>,
    /// Compressed objects not yet loaded (`None`: extract every object stream).
    pub(crate) pending: Option<Vec<PendingCompressed>>,
}

/// A PDF document: every indirect object plus the trailer.
///
/// The lifetime `'a` is that of the buffer the document was loaded from:
/// stream bodies are borrowed from it rather than copied (see [`Stream`]).
/// A document built in memory can use any lifetime (usually `'static`);
/// [`Document::into_owned`] detaches a loaded document from its input.
///
/// [`Stream`]: crate::Stream
#[derive(Clone, Debug, PartialEq)]
pub struct Document<'a> {
    /// The version from the `%PDF-x.y` header, e.g. `"1.7"`.
    pub version: String,
    /// Every indirect object, including object streams and cross-reference
    /// streams themselves.
    pub objects: BTreeMap<ObjectId, Object<'a>>,
    /// The trailer dictionary (for cross-reference streams: the
    /// document-level keys of the stream dictionary).
    pub trailer: Dictionary<'a>,
    /// The merged cross-reference table.
    pub reference_table: Xref,
    /// Number of cross-reference sections followed through `/Prev`
    /// (a hybrid file's `/XRefStm` belongs to its section). `0` when the
    /// cross-reference data had to be rebuilt.
    pub xref_section_count: usize,
    /// `Some` when the cross-reference data was damaged and rebuilt or
    /// repaired by scanning the file.
    pub xref_recovery: Option<XrefRecovery>,
    /// The highest object number in use.
    pub max_id: u32,
    pub(crate) was_encrypted: bool,
    pub(crate) decryption: Option<DecryptionInfo>,
    pub(crate) permissions_verified: Option<bool>,
    /// What the integrity check needs, kept from decryption.
    pub(crate) integrity: Option<IntegrityState>,
    pub(crate) encryption: Option<EncryptionState<'a>>,
}

/// `major.minor` with exactly one digit each, as in a header or a catalog
/// `/Version` name.
pub(crate) fn parse_version(version: &str) -> Option<(u8, u8)> {
    match version.as_bytes() {
        [major @ b'0'..=b'9', b'.', minor @ b'0'..=b'9'] => Some((major - b'0', minor - b'0')),
        _ => None,
    }
}

/// The header version as a pair; an unreadable header counts as 1.4, the
/// version the loader assumes for an empty one.
pub(crate) fn header_version_pair(version: &str) -> (u8, u8) {
    parse_version(version).unwrap_or((1, 4))
}

impl Default for Document<'_> {
    fn default() -> Self {
        Self::with_version("1.7")
    }
}

impl<'a> Document<'a> {
    /// An empty document with PDF version 1.7.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// An empty document with the given header version.
    #[must_use]
    pub fn with_version(version: impl Into<String>) -> Self {
        Self {
            version: version.into(),
            objects: BTreeMap::new(),
            trailer: Dictionary::new(),
            reference_table: Xref::default(),
            xref_section_count: 0,
            xref_recovery: None,
            max_id: 0,
            was_encrypted: false,
            decryption: None,
            permissions_verified: None,
            integrity: None,
            encryption: None,
        }
    }

    /// Parses a document from memory with default [`LoadOptions`].
    ///
    /// # Errors
    /// [`Error::Header`] when there is no `%PDF-` header, [`Error::Xref`]
    /// when neither the cross-reference data nor a scan of the file yields
    /// any object, and [`Error::Limit`] when a resource limit is hit. A
    /// document without a usable catalog still loads; [`Document::catalog`]
    /// then returns an error and [`Document::get_pages`] an empty map.
    ///
    /// # Examples
    /// ```
    /// let mut doc = pdfc_core::Document::with_version("1.7");
    /// let pages = doc.add_object(pdfc_core::Dictionary::from_iter([
    ///     ("Type", pdfc_core::Object::name("Pages")),
    ///     ("Kids", pdfc_core::Object::Array(vec![])),
    ///     ("Count", pdfc_core::Object::Integer(0)),
    /// ]));
    /// let catalog = doc.add_object(pdfc_core::Dictionary::from_iter([
    ///     ("Type", pdfc_core::Object::name("Catalog")),
    ///     ("Pages", pdfc_core::Object::Reference(pages)),
    /// ]));
    /// doc.trailer.set("Root", catalog);
    /// let bytes = doc.save();
    /// let loaded = pdfc_core::Document::load(&bytes).unwrap();
    /// assert_eq!(loaded.objects.len(), 2);
    /// ```
    pub fn load(bytes: &'a [u8]) -> Result<Self> {
        Self::load_with(bytes, &LoadOptions::default())
    }

    /// Parses a document from memory with explicit limits.
    ///
    /// # Errors
    /// See [`Document::load`].
    pub fn load_with(bytes: &'a [u8], options: &LoadOptions) -> Result<Self> {
        Loader::load(bytes, options)
    }

    /// Reads the catalog of a file without the rest of it: a document that
    /// holds the trailer, the catalog, and the objects that `paths` lead
    /// to, all as [`Document::load`] would read them. A path is a list of
    /// keys, the first of the catalog, the next of the dictionary found
    /// there, and so on; it ends early where a key is missing.
    ///
    /// `None` when this takes the full loader: the file is encrypted, or
    /// damaged where it was read. Damage elsewhere goes unnoticed.
    ///
    /// # Examples
    /// ```
    /// use pdfc_core::{Dictionary, Document, Object};
    /// let mut doc = Document::with_version("1.7");
    /// let language = doc.add_object(Object::string_literal("en"));
    /// let other = doc.add_object(Object::Integer(1));
    /// let catalog = doc.add_object(Dictionary::from_iter([
    ///     ("Type", Object::name("Catalog")),
    ///     ("Lang", Object::Reference(language)),
    ///     ("Other", Object::Reference(other)),
    /// ]));
    /// doc.trailer.set("Root", catalog);
    /// let bytes = doc.save();
    /// let peeked = Document::load_catalog(&bytes, &[&[b"Lang"]]).unwrap();
    /// assert!(peeked.catalog().is_ok());
    /// assert!(peeked.get_object(language).is_ok());
    /// assert!(peeked.get_object(other).is_err());
    /// ```
    #[must_use]
    pub fn load_catalog(bytes: &'a [u8], paths: &[&[&[u8]]]) -> Option<Self> {
        Loader::peek(bytes, &LoadOptions::default(), paths)
    }

    /// Copies every stream body still borrowed from the input buffer, so
    /// the document can outlive that buffer.
    #[must_use]
    pub fn into_owned(self) -> Document<'static> {
        Document {
            version: self.version,
            objects: self
                .objects
                .into_iter()
                .map(|(id, object)| (id, object.into_owned()))
                .collect(),
            trailer: self.trailer.into_owned(),
            reference_table: self.reference_table,
            xref_section_count: self.xref_section_count,
            xref_recovery: self.xref_recovery,
            max_id: self.max_id,
            was_encrypted: self.was_encrypted,
            decryption: self.decryption,
            permissions_verified: self.permissions_verified,
            integrity: self.integrity,
            encryption: self.encryption.map(|state| EncryptionState {
                dict: state.dict.into_owned(),
                object_id: state.object_id,
                first_id: state.first_id,
                pending: state.pending,
            }),
        }
    }

    /// The document's PDF version: the header's, or a later one named by the
    /// catalog's `/Version` (ISO 32000-2 §7.2.2). A catalog version that is
    /// malformed or not later than the header is ignored.
    ///
    /// # Examples
    /// ```
    /// use pdfc_core::{Dictionary, Document, Object};
    /// let mut doc = Document::with_version("1.4");
    /// let catalog = doc.add_object(Dictionary::from_iter([
    ///     ("Type", Object::name("Catalog")),
    ///     ("Version", Object::name("2.0")),
    /// ]));
    /// doc.trailer.set("Root", catalog);
    /// assert_eq!(doc.effective_version(), "2.0");
    /// assert!(doc.is_pdf20());
    /// ```
    #[must_use]
    pub fn effective_version(&self) -> &str {
        let declared = self
            .catalog()
            .ok()
            .and_then(|catalog| catalog.get_optional(b"Version"))
            .map(|version| self.dereference(version))
            .and_then(|version| version.as_name().ok())
            .and_then(|name| std::str::from_utf8(name).ok());
        match declared {
            Some(version)
                if parse_version(version)
                    .is_some_and(|declared| declared > header_version_pair(&self.version)) =>
            {
                version
            }
            _ => &self.version,
        }
    }

    /// `true` when the [effective version](Self::effective_version) is 2.0
    /// or later.
    #[must_use]
    pub fn is_pdf20(&self) -> bool {
        // The header test comes first: it is the common case and needs no
        // catalog lookup.
        header_version_pair(&self.version) >= (2, 0)
            || parse_version(self.effective_version()).is_some_and(|pair| pair >= (2, 0))
    }

    /// Sets the document's version: the header is written as `version`,
    /// and a catalog `/Version` is removed, because the header now says it.
    ///
    /// # Errors
    /// [`Error::Unsupported`] when `version` is not `major.minor` with one
    /// digit each, as the header syntax requires.
    pub fn set_version(&mut self, version: &str) -> Result<()> {
        if parse_version(version).is_none() {
            return Err(Error::Unsupported(
                "a PDF version must be one digit, a dot, one digit",
            ));
        }
        version.clone_into(&mut self.version);
        if let Ok(root) = self.trailer.get(b"Root").and_then(Object::as_reference)
            && let Ok(catalog) = self.get_dictionary_mut(root)
        {
            catalog.remove(b"Version");
        }
        Ok(())
    }

    /// `true` while the document is still encrypted, i.e. the trailer has
    /// `/Encrypt` and no working password has been supplied.
    #[must_use]
    pub fn is_encrypted(&self) -> bool {
        self.trailer.has(b"Encrypt")
    }

    /// `true` when the document was encrypted in the file and has been
    /// decrypted (on load with the empty password, or by [`Document::decrypt`]).
    #[must_use]
    pub const fn was_encrypted(&self) -> bool {
        self.was_encrypted
    }

    /// How the document was decrypted, `None` if it was never encrypted or is
    /// still encrypted.
    #[must_use]
    pub const fn decryption(&self) -> Option<DecryptionInfo> {
        self.decryption
    }

    /// Whether the permissions of a decrypted AES-256 document are the ones
    /// it was encrypted with: its encrypted copy of them (`/Perms`) agrees
    /// with the readable `/P` and `/EncryptMetadata`
    /// (ISO 32000-2 §7.6.4.4.12).
    ///
    /// `Some(false)` means the readable permissions were changed after the
    /// file was encrypted, or the copy is damaged. The document still
    /// opens; the caller decides what that means. `None` for a document
    /// that was not encrypted, is still encrypted, or uses an older
    /// algorithm, which has no such copy.
    #[must_use]
    pub const fn permissions_verified(&self) -> Option<bool> {
        self.permissions_verified
    }

    /// Checks the integrity code of an encrypted file (ISO/TS 32004, an
    /// extension to PDF 2.0): a message authentication code over the whole
    /// file that only someone with a password can make. `file` is the
    /// buffer this document was loaded from.
    ///
    /// Call it after the document is decrypted, since the check needs the
    /// file's key. PDF encryption alone does not show whether a file was
    /// changed; with AES in CBC mode an attacker can alter data without
    /// the password. [`Integrity::Valid`] says that this file is byte for
    /// byte what a holder of a password wrote.
    ///
    /// A file calls for a code when its encryption dictionary has a
    /// `/KDFSalt` or its permission bit 13 is clear; without a code it is
    /// then [`Integrity::Missing`]. The document is loaded either way: the
    /// caller decides what to do with the answer.
    ///
    /// A document that was never encrypted is [`Integrity::NotProtected`];
    /// one that is still encrypted, and has a code, cannot be checked yet
    /// and reports [`Integrity::Invalid`].
    #[must_use]
    pub fn integrity(&self, file: &[u8]) -> Integrity {
        let auth_code = self.trailer.get_optional(b"AuthCode").map(Object::as_dict);
        let Some(state) = self.integrity else {
            return match auth_code {
                Some(_) if self.is_encrypted() => {
                    Integrity::Invalid("the document is still encrypted")
                }
                // A code needs encryption; without it there is no key.
                Some(_) => Integrity::Invalid("a code on a file that is not encrypted"),
                None => Integrity::NotProtected,
            };
        };
        match (auth_code, state.key) {
            (None, _) if state.required => Integrity::Missing,
            (None, _) => Integrity::NotProtected,
            (Some(Ok(auth_code)), Some(key)) => integrity::check(auth_code, &key, file),
            (Some(Ok(_)), None) => Integrity::Invalid("the encryption dictionary has no salt"),
            (Some(Err(_)), _) => Integrity::Invalid("the code is malformed"),
        }
    }

    /// Decrypts a still-encrypted document with `password` (tried as the
    /// user password, then as the owner password) and loads the objects
    /// held in its object streams. Does nothing if it is not encrypted.
    ///
    /// # Errors
    /// [`Error::Decryption`] for a wrong password and
    /// [`Error::Unsupported`] for a security handler this crate does not
    /// implement.
    pub fn decrypt(&mut self, password: &[u8]) -> Result<()> {
        self.decrypt_with(password, &LoadOptions::default())
    }

    /// As [`Document::decrypt`], with explicit limits for loading compressed
    /// objects.
    ///
    /// # Errors
    /// As [`Document::decrypt`]; [`Error::Limit`] when `options` are exceeded.
    pub fn decrypt_with(&mut self, password: &[u8], options: &LoadOptions) -> Result<()> {
        if self.encryption.is_none() {
            return Ok(());
        }
        let unlock = |state: &EncryptionState<'_>| {
            SecurityHandler::new(&state.dict, &state.first_id, password)
        };
        Loader::resume(self, unlock, options)
    }

    /// Decrypts a still-encrypted document as one of the recipients it was
    /// encrypted for (`Adobe.PubSec`), and loads the objects held in its
    /// object streams. Does nothing if it is not encrypted.
    ///
    /// `certificate` is the recipient's certificate in DER. `decrypt_key`
    /// gets a short key that is encrypted with it and returns that key
    /// decrypted, by whatever holds the private key: software, a hardware
    /// token or a remote service. It is called at most once.
    ///
    /// Read are RSA recipients (PKCS #1 v1.5 and OAEP) in containers whose
    /// own cipher is AES, triple DES, DES, RC2 or RC4. Recipients with
    /// other kinds of key are passed over.
    ///
    /// # Errors
    /// [`Error::Decryption`] when the certificate is not among the
    /// recipients, when `decrypt_key` returns `None` or another key, or
    /// when the recipient list is malformed; [`Error::Unsupported`] for a
    /// file that is encrypted another way.
    pub fn decrypt_with_certificate(
        &mut self,
        certificate: &[u8],
        decrypt_key: &mut KeyDecrypter<'_>,
    ) -> Result<()> {
        if self.encryption.is_none() {
            return Ok(());
        }
        let unlock =
            |state: &EncryptionState<'_>| recipients::open(&state.dict, certificate, decrypt_key);
        Loader::resume(self, unlock, &LoadOptions::default())
    }

    pub(crate) fn recompute_max_id(&mut self) {
        let from_objects = self.objects.keys().next_back().map_or(0, |id| id.0);
        let from_xref = self
            .reference_table
            .entries
            .keys()
            .next_back()
            .copied()
            .unwrap_or(0);
        self.max_id = from_objects.max(from_xref);
    }

    /// The object `id`.
    ///
    /// # Errors
    /// [`Error::ObjectNotFound`] if it does not exist.
    pub fn get_object(&self, id: ObjectId) -> Result<&Object<'a>> {
        self.objects.get(&id).ok_or(Error::ObjectNotFound(id))
    }

    /// The object `id`, mutably.
    ///
    /// # Errors
    /// [`Error::ObjectNotFound`] if it does not exist.
    pub fn get_object_mut(&mut self, id: ObjectId) -> Result<&mut Object<'a>> {
        self.objects.get_mut(&id).ok_or(Error::ObjectNotFound(id))
    }

    /// Follows `object` if it is a reference (one level); otherwise returns it.
    #[must_use]
    pub fn dereference<'s>(&'s self, object: &'s Object<'a>) -> &'s Object<'a> {
        match object {
            Object::Reference(id) => self.objects.get(id).unwrap_or(object),
            _ => object,
        }
    }

    /// The dictionary of object `id` (a stream's dictionary for a stream).
    ///
    /// # Errors
    /// [`Error::ObjectNotFound`] or [`Error::ObjectType`].
    pub fn get_dictionary(&self, id: ObjectId) -> Result<&Dictionary<'a>> {
        self.get_object(id)?.as_dict()
    }

    /// The dictionary of object `id`, mutably.
    ///
    /// # Errors
    /// [`Error::ObjectNotFound`] or [`Error::ObjectType`].
    pub fn get_dictionary_mut(&mut self, id: ObjectId) -> Result<&mut Dictionary<'a>> {
        self.get_object_mut(id)?.as_dict_mut()
    }

    /// The document catalog (`/Root`).
    ///
    /// # Errors
    /// [`Error::DictKey`] if the trailer has no `/Root`, or the lookup errors
    /// of [`Document::get_dictionary`].
    pub fn catalog(&self) -> Result<&Dictionary<'a>> {
        let root = self.trailer.get(b"Root")?.as_reference()?;
        self.get_dictionary(root)
    }

    /// Allocates the next unused object id (generation 0).
    pub fn new_object_id(&mut self) -> ObjectId {
        self.max_id = self.max_id.saturating_add(1);
        (self.max_id, 0)
    }

    /// Stores `object` under a fresh id and returns that id.
    pub fn add_object(&mut self, object: impl Into<Object<'a>>) -> ObjectId {
        let id = self.new_object_id();
        self.objects.insert(id, object.into());
        id
    }

    /// Every page, numbered from 1 in depth-first page-tree order.
    ///
    /// Intermediate nodes are those with `/Type /Pages` (or, without
    /// `/Type`, with a `/Kids` array); other dictionaries are pages.
    /// Cycles, dangling references and trees deeper than
    /// [`MAX_PAGE_TREE_DEPTH`] are skipped rather than followed.
    #[must_use]
    pub fn get_pages(&self) -> BTreeMap<u32, ObjectId> {
        self.page_ids()
            .into_iter()
            .zip(1_u32..)
            .map(|(id, number)| (number, id))
            .collect()
    }

    /// The page object ids in page order.
    #[must_use]
    pub fn page_ids(&self) -> Vec<ObjectId> {
        let mut pages = Vec::new();
        let Ok(root) = self
            .catalog()
            .and_then(|catalog| catalog.get(b"Pages"))
            .and_then(Object::as_reference)
        else {
            return pages;
        };
        // Sized up front: rehashing dominated the walk of large trees.
        let mut visited = IdSet::with_capacity_and_hasher(self.objects.len(), IdState::default());
        // Each stack frame: (kids of a node, next index, depth of the kids).
        let mut stack: Vec<(&[Object<'a>], usize, usize)> = Vec::new();
        self.visit_page_node(root, 0, &mut visited, &mut stack, &mut pages);
        // Every pass consumes one kid or pops one frame, and a node's kids
        // are pushed only on its first visit, so the passes are bounded by
        // the kids of the objects in the document.
        while let Some(frame) = stack.last_mut() {
            let (kids, index, depth) = *frame;
            debug_assert!(depth <= MAX_PAGE_TREE_DEPTH + 1);
            let Some(kid) = kids.get(index) else {
                stack.pop();
                continue;
            };
            frame.1 += 1;
            if let Object::Reference(id) = kid {
                self.visit_page_node(*id, depth, &mut visited, &mut stack, &mut pages);
            }
        }
        debug_assert!(pages.len() <= visited.len());
        pages
    }

    fn visit_page_node<'s>(
        &'s self,
        id: ObjectId,
        depth: usize,
        visited: &mut IdSet,
        stack: &mut Vec<(&'s [Object<'a>], usize, usize)>,
        pages: &mut Vec<ObjectId>,
    ) {
        if depth > MAX_PAGE_TREE_DEPTH || !visited.insert(id) {
            return;
        }
        let Ok(dict) = self.get_dictionary(id) else {
            return;
        };
        let kids = dict
            .get_optional(b"Kids")
            .map(|kids| self.dereference(kids))
            .and_then(|kids| kids.as_array().ok());
        let is_node = match dict.type_name() {
            Some(b"Pages") => true,
            Some(b"Page") => false,
            _ => kids.is_some(),
        };
        if is_node {
            if let Some(kids) = kids {
                stack.push((kids.as_slice(), 0, depth + 1));
                // Frames nest one level each, so the stack is never deeper
                // than the depth limit.
                debug_assert!(stack.len() <= MAX_PAGE_TREE_DEPTH + 1);
            }
        } else {
            pages.push(id);
        }
    }
}
