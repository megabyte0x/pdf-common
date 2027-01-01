//! Document-level helpers shared by the editing operations: opening and
//! saving, page lookup, inherited page attributes, page boxes, content
//! wrapping, resource names and unused-object removal.

use std::borrow::Cow;
use std::collections::HashSet;

use pdfc_core::{
    Dictionary, Document, IdMap, IdSet, IdState, MAX_PAGE_TREE_DEPTH, Object, ObjectId, Stream,
};

use crate::error::{OpsError, OpsResult, invalid};
use crate::geom::Rect;

/// Page attributes inherited from ancestor page-tree nodes
/// (ISO 32000-2 §7.7.3.4).
pub(crate) const INHERITABLE: [&[u8]; 4] = [b"MediaBox", b"CropBox", b"Rotate", b"Resources"];

/// Default media box when none is given anywhere: US Letter.
pub(crate) const DEFAULT_MEDIA_BOX: Rect = Rect {
    x0: 0.0,
    y0: 0.0,
    x1: 612.0,
    y1: 792.0,
};

/// The message of the refusal that every rewriting path gives a signed
/// document.
pub(crate) const SIGNED_REFUSAL: &str = "signed PDF";

/// Loads unencrypted, unsigned input for editing. Even an empty user
/// password can protect a document against changes; use
/// [`open_with_password`] to explicitly open encrypted input.
///
/// A signed document is refused: every save in this crate rewrites the
/// whole file, which breaks the signature while the signature dictionary
/// stays in place and still looks valid to a casual reader. Use
/// [`open_with_signatures`] to remove the signatures on purpose.
///
/// # Errors
/// [`OpsError::Invalid`] for unreadable input and
/// [`OpsError::Unsupported`] for a password-protected or signed document.
pub fn open(bytes: &[u8]) -> OpsResult<Document<'_>> {
    open_with_signatures(bytes, SignaturePolicy::Reject)
}

/// As [`open`], with a choice of what happens to a signed document:
/// refuse it, or remove its signatures (see [`SignaturePolicy`]).
///
/// # Errors
/// As [`open`]; `Limit("signatures")` for more than [`SIGNATURES_MAX`].
pub fn open_with_signatures(bytes: &[u8], signatures: SignaturePolicy) -> OpsResult<Document<'_>> {
    let mut document = Document::load(bytes)?;
    if document.is_encrypted() || document.was_encrypted() {
        return Err(OpsError::Unsupported(
            "the document is encrypted; open it with its password",
        ));
    }
    apply_signature_policy(&mut document, signatures)?;
    Ok(document)
}

/// Loads `bytes` and decrypts it with `password` (user or owner password)
/// when it is encrypted. A signed document is refused, as in [`open`].
///
/// # Errors
/// As for [`open`]; a wrong password is [`OpsError::Unsupported`].
pub fn open_with_password<'a>(bytes: &'a [u8], password: &[u8]) -> OpsResult<Document<'a>> {
    let mut document = Document::load(bytes)?;
    if document.is_encrypted() {
        decrypt_as_typed(&mut document, password, &pdfc_core::LoadOptions::default())
            .map_err(|_| OpsError::Unsupported("wrong password"))?;
    }
    require_integrity(&document, bytes)?;
    drop_integrity_code(&mut document);
    apply_signature_policy(&mut document, SignaturePolicy::Reject)?;
    Ok(document)
}

/// Refuses a decrypted file whose integrity code (ISO/TS 32004) says that
/// it is not the file its writer encrypted: the code does not match, or
/// the file calls for a code and has none, which is how a stripped code
/// looks. A file without the extension passes.
///
/// # Errors
/// [`OpsError::Unsupported`] with the reason. `pdfc_core::Document::load`
/// and `integrity` open and judge such a file without refusing it.
pub fn require_integrity(document: &Document<'_>, bytes: &[u8]) -> OpsResult<pdfc_core::Integrity> {
    match document.integrity(bytes) {
        pdfc_core::Integrity::Invalid(_) => Err(OpsError::Unsupported(
            "the file was changed after it was encrypted: its integrity code does not match",
        )),
        pdfc_core::Integrity::Missing => Err(OpsError::Unsupported(
            "the file calls for an integrity code and has none; it may have been changed",
        )),
        other => Ok(other),
    }
}

/// Takes the integrity code out of a document once it has been checked.
/// The code fits only the bytes it was read from, and its byte range must
/// not pass for a signature's in the checks that follow. It sits in the
/// trailer and, for a file with a cross-reference stream, in that stream's
/// dictionary, which the loader keeps as an object.
fn drop_integrity_code(document: &mut Document<'_>) {
    document.trailer.remove(b"AuthCode");
    for object in document.objects.values_mut() {
        if let Object::Stream(stream) = object
            && stream.dict.has_type(b"XRef")
        {
            stream.dict.remove(b"AuthCode");
        }
    }
}

/// Decrypts `document` with a password as a person typed it.
///
/// AES-256 files (PDF 2.0) expect the password prepared with `SASLprep`
/// (ISO 32000-2 §7.6.4.3.2), which makes look-alike spellings of the same
/// password equal. For such a file the prepared form is tried first and
/// the bytes as given second, because not every writer prepares. Older
/// files take the bytes as given.
pub(crate) fn decrypt_as_typed(
    document: &mut Document<'_>,
    password: &[u8],
    options: &pdfc_core::LoadOptions,
) -> Result<(), pdfc_core::Error> {
    let modern = document
        .trailer
        .get_optional(b"Encrypt")
        .map(|encrypt| document.dereference(encrypt))
        .and_then(|encrypt| encrypt.as_dict().ok())
        .and_then(|encrypt| encrypt.get_optional(b"R"))
        .and_then(|revision| revision.as_i64().ok())
        .is_some_and(|revision| revision >= 5);
    if modern
        && let Ok(text) = std::str::from_utf8(password)
        && let Ok(prepared) = pdfc_encoding::saslprep_query(text)
        && prepared.as_bytes() != password
        && document.decrypt_with(prepared.as_bytes(), options).is_ok()
    {
        return Ok(());
    }
    document.decrypt_with(password, options)
}

/// The one rule for signed input on every path that rewrites a file:
/// refuse it, or remove the signatures when the caller asked for that.
/// Returns the number of signatures removed.
pub(crate) fn apply_signature_policy(
    document: &mut Document<'_>,
    signatures: SignaturePolicy,
) -> OpsResult<usize> {
    if !is_signed(document) {
        return Ok(0);
    }
    match signatures {
        SignaturePolicy::Reject => Err(OpsError::Unsupported(SIGNED_REFUSAL)),
        SignaturePolicy::Remove => remove_signatures(document),
    }
}

/// Most form fields visited when looking for a signature.
const SIGNATURE_SEARCH_FIELDS_MAX: usize = 1 << 20;

/// `true` when the document carries a signature: a signature field with a
/// value (an approval or certification signature, or a document
/// timestamp), or signed permissions in the catalog.
///
/// Signature values hang off the interactive form, so a document without
/// one is answered by a single catalog lookup.
#[must_use]
pub fn is_signed(document: &Document<'_>) -> bool {
    let Ok(catalog) = document.catalog() else {
        return false;
    };
    if catalog.has(b"Perms") {
        return true;
    }
    let Some(fields) = catalog
        .get_optional(b"AcroForm")
        .map(|form| document.dereference(form))
        .and_then(|form| form.as_dict().ok())
        .and_then(|form| form.get_optional(b"Fields"))
        .map(|fields| document.dereference(fields))
        .and_then(|fields| fields.as_array().ok())
    else {
        return false;
    };
    // Each stack entry: a field and whether an ancestor made it a
    // signature field (`/FT` is inheritable).
    let mut stack: Vec<(&Object<'_>, bool)> = fields.iter().map(|field| (field, false)).collect();
    let mut visited = HashSet::new();
    let mut steps = 0_usize;
    while let Some((field, inherited)) = stack.pop() {
        steps += 1;
        if steps > SIGNATURE_SEARCH_FIELDS_MAX {
            // Too many fields to rule a signature out: err on the side of
            // not rewriting.
            return true;
        }
        if let Object::Reference(id) = field
            && !visited.insert(*id)
        {
            continue;
        }
        let Ok(dict) = document.dereference(field).as_dict() else {
            continue;
        };
        let is_signature = match dict
            .get_optional(b"FT")
            .map(|ft| document.dereference(ft))
            .and_then(|ft| ft.as_name().ok())
        {
            Some(name) => name == b"Sig",
            None => inherited,
        };
        if is_signature
            && dict
                .get_optional(b"V")
                .is_some_and(|v| !document.dereference(v).is_null())
        {
            return true;
        }
        if let Some(kids) = dict
            .get_optional(b"Kids")
            .map(|kids| document.dereference(kids))
            .and_then(|kids| kids.as_array().ok())
        {
            stack.extend(kids.iter().map(|kid| (kid, is_signature)));
        }
    }
    false
}

/// Serialises an edited document compactly (object streams and a
/// cross-reference stream).
#[must_use]
pub fn save(document: &Document<'_>) -> Vec<u8> {
    document.save_modern()
}

/// Saves `document` encrypted (object streams and a cross-reference stream).
///
/// For AES-256 the passwords are prepared with `SASLprep` first, as
/// ISO 32000-2 §7.6.4.3.2 prescribes, so that the file opens with the same
/// password however a keyboard or system spells it. Characters newer than
/// the Unicode 3.2 tables of `SASLprep`, such as emoji, pass through as
/// they are, which is what a program opening the file does with them too.
/// Passwords that are not UTF-8 are used as given.
///
/// # Errors
/// Rejects a still-encrypted document, and an AES-256 password that holds
/// characters `SASLprep` prohibits (control characters, private-use code
/// points, mixed text directions).
pub fn save_encrypted(
    document: &Document<'_>,
    settings: &pdfc_core::EncryptionSettings,
) -> OpsResult<Vec<u8>> {
    if !settings.algorithm.is_aes256() {
        return Ok(document.save_modern_encrypted(settings)?);
    }
    let mut prepared = settings.clone();
    for password in [&mut prepared.user_password, &mut prepared.owner_password] {
        if let Ok(text) = std::str::from_utf8(password) {
            let text = pdfc_encoding::saslprep_query(text).map_err(|error| {
                invalid(format!("the password cannot be used with AES-256: {error}"))
            })?;
            *password = text.into_owned().into_bytes();
        }
    }
    let gcm = settings.algorithm == pdfc_core::EncryptionAlgorithm::Aes256Gcm;
    let declared = declaring(document, gcm, settings.integrity_check)?;
    Ok(declared.save_modern_encrypted(&prepared)?)
}

/// `document` with the extensions declared that its encryption needs:
/// AES-GCM (ISO/TS 32003) and the integrity code (ISO/TS 32004) are
/// extensions to PDF 2.0, so the file is 2.0 and names them in its catalog.
fn declaring<'d, 'a>(
    document: &'d Document<'a>,
    gcm: bool,
    integrity_check: bool,
) -> OpsResult<Cow<'d, Document<'a>>> {
    let mut extensions = Vec::new();
    if gcm {
        extensions.push(crate::pdf20::DeveloperExtension::aes_gcm());
    }
    if integrity_check {
        extensions.push(crate::pdf20::DeveloperExtension::integrity_protection());
    }
    if extensions.is_empty() {
        return Ok(Cow::Borrowed(document));
    }
    if !document.is_pdf20() {
        return Err(invalid(
            "AES-GCM encryption and the integrity code need a PDF 2.0 document; upgrade it first",
        ));
    }
    let declared = crate::pdf20::read_extensions(document);
    extensions.retain(|extension| !declared.contains(extension));
    if extensions.is_empty() {
        return Ok(Cow::Borrowed(document));
    }
    let mut copy = document.clone();
    for extension in &extensions {
        crate::pdf20::add_extension(&mut copy, extension)?;
    }
    Ok(Cow::Owned(copy))
}

/// Saves `document` encrypted for the holders of certificates (object
/// streams and a cross-reference stream). No password opens it; see
/// [`open_with_certificate`].
///
/// # Errors
/// Rejects a still-encrypted document, a list without recipients, a
/// certificate without an RSA key that may encrypt keys, and RC4.
pub fn save_encrypted_for(
    document: &Document<'_>,
    settings: &pdfc_core::CertificateEncryption,
) -> OpsResult<Vec<u8>> {
    let gcm = settings.algorithm == pdfc_core::EncryptionAlgorithm::Aes256Gcm;
    let declared = declaring(document, gcm, settings.integrity_check)?;
    Ok(declared.save_modern_encrypted_for(settings)?)
}

/// Loads `bytes`, a file encrypted for certificates, as the holder of
/// `certificate` (in DER). `decrypt_key` gets a short encrypted key and
/// returns it decrypted by the certificate's private key, wherever that
/// is; see [`Document::decrypt_with_certificate`]. A file that is not
/// encrypted opens as it is, and a signed one is refused, as in [`open`].
///
/// # Errors
/// As for [`open`]; [`OpsError::Unsupported`] when the certificate is not
/// among the recipients or its key does not open the file.
pub fn open_with_certificate<'a>(
    bytes: &'a [u8],
    certificate: &[u8],
    decrypt_key: &mut pdfc_core::KeyDecrypter<'_>,
) -> OpsResult<Document<'a>> {
    let mut document = Document::load(bytes)?;
    document
        .decrypt_with_certificate(certificate, decrypt_key)
        .map_err(|error| match error {
            pdfc_core::Error::Decryption(reason) => OpsError::Unsupported(reason),
            other => other.into(),
        })?;
    require_integrity(&document, bytes)?;
    drop_integrity_code(&mut document);
    apply_signature_policy(&mut document, SignaturePolicy::Reject)?;
    Ok(document)
}

/// The pages in order, or an error when the document has none.
pub(crate) fn page_list(document: &Document<'_>) -> OpsResult<Vec<ObjectId>> {
    let pages = document.page_ids();
    if pages.is_empty() {
        return Err(invalid("the document has no pages"));
    }
    Ok(pages)
}

/// The id of the root `/Pages` node.
pub(crate) fn root_pages_id(document: &Document<'_>) -> OpsResult<ObjectId> {
    document
        .catalog()
        .and_then(|catalog| catalog.get(b"Pages"))
        .and_then(Object::as_reference)
        .map_err(|_| invalid("the catalog has no /Pages reference"))
}

/// The id of the catalog.
pub(crate) fn catalog_id(document: &Document<'_>) -> OpsResult<ObjectId> {
    document
        .trailer
        .get(b"Root")
        .and_then(Object::as_reference)
        .map_err(|_| invalid("the trailer has no /Root reference"))
}

/// The value of `key` on `page` or its nearest ancestor that has it.
pub(crate) fn inherited<'s, 'a>(
    document: &'s Document<'a>,
    page: ObjectId,
    key: &[u8],
) -> Option<&'s Object<'a>> {
    inherited_below(document, page, key, None)
}

/// As [`inherited`], but the walk stops before `stop` (when given).
fn inherited_below<'s, 'a>(
    document: &'s Document<'a>,
    page: ObjectId,
    key: &[u8],
    stop: Option<ObjectId>,
) -> Option<&'s Object<'a>> {
    let mut current = page;
    // A cycle in `/Parent` links ends at the depth bound.
    for _ in 0..=MAX_PAGE_TREE_DEPTH {
        if Some(current) == stop {
            return None;
        }
        let dict = document.get_dictionary(current).ok()?;
        if let Ok(value) = dict.get(key) {
            return Some(value);
        }
        current = dict.get(b"Parent").ok()?.as_reference().ok()?;
    }
    None
}

/// Copies inherited attributes onto `page` itself, so the page keeps them
/// when it is moved to another parent.
pub(crate) fn materialize_inherited(document: &mut Document<'_>, page: ObjectId) {
    materialize_inherited_below(document, page, None);
}

/// As [`materialize_inherited`], but only attributes found below `stop`
/// (an ancestor that keeps its attributes) are copied.
pub(crate) fn materialize_inherited_below(
    document: &mut Document<'_>,
    page: ObjectId,
    stop: Option<ObjectId>,
) {
    let Ok(dict) = document.get_dictionary(page) else {
        return;
    };
    let parent = dict.get(b"Parent").and_then(Object::as_reference).ok();
    if parent.is_none() || parent == stop {
        return;
    }
    let missing: Vec<&[u8]> = INHERITABLE
        .into_iter()
        .filter(|key| !dict.has(key))
        .collect();
    if missing.is_empty() {
        return;
    }
    let found: Vec<(&[u8], Object<'_>)> = missing
        .into_iter()
        .filter_map(|key| Some((key, inherited_below(document, page, key, stop)?.clone())))
        .collect();
    if let Ok(dict) = document.get_dictionary_mut(page) {
        for (key, value) in found {
            dict.set(key, value);
        }
    }
}

/// [`materialize_inherited_below`] for many pages; what a parent passes
/// down is resolved once and shared by its children.
pub(crate) fn materialize_pages<'a>(
    document: &mut Document<'a>,
    pages: &[ObjectId],
    stop: Option<ObjectId>,
) {
    type Passed<'a> = Vec<(&'static [u8], Object<'a>)>;
    let mut by_parent: IdMap<Passed<'a>> = IdMap::default();
    for &page in pages {
        let Ok(dict) = document.get_dictionary(page) else {
            continue;
        };
        let parent = dict.get(b"Parent").and_then(Object::as_reference).ok();
        let Some(parent) = parent.filter(|&parent| Some(parent) != stop) else {
            continue;
        };
        let missing = INHERITABLE.map(|key| !dict.has(key));
        if !missing.contains(&true) {
            continue;
        }
        let passed = by_parent.entry(parent).or_insert_with(|| {
            INHERITABLE
                .into_iter()
                .filter_map(|key| {
                    Some((key, inherited_below(document, parent, key, stop)?.clone()))
                })
                .collect()
        });
        let found: Passed<'a> = passed
            .iter()
            .filter(|(key, _)| INHERITABLE.iter().zip(missing).any(|(k, m)| m && k == key))
            .cloned()
            .collect();
        if let Ok(dict) = document.get_dictionary_mut(page) {
            for (key, value) in found {
                dict.set(key, value);
            }
        }
    }
}

/// The page's media box (inherited, default US Letter).
pub(crate) fn media_box(document: &Document<'_>, page: ObjectId) -> Rect {
    inherited(document, page, b"MediaBox")
        .and_then(|value| Rect::from_object(document, value))
        .filter(Rect::is_usable)
        .unwrap_or(DEFAULT_MEDIA_BOX)
}

/// The page's visible area: its crop box clipped to the media box.
pub(crate) fn crop_box(document: &Document<'_>, page: ObjectId) -> Rect {
    let media = media_box(document, page);
    inherited(document, page, b"CropBox")
        .and_then(|value| Rect::from_object(document, value))
        .and_then(|crop| crop.intersection(&media))
        .filter(Rect::is_usable)
        .unwrap_or(media)
}

/// The page's `/Rotate`, normalised to 0, 90, 180 or 270.
pub(crate) fn rotation(document: &Document<'_>, page: ObjectId) -> i64 {
    inherited(document, page, b"Rotate")
        .map(|value| document.dereference(value))
        .and_then(|value| value.as_i64().ok())
        .map_or(0, |angle| (angle.rem_euclid(360) / 90) * 90)
}

/// The content stream ids of `page` in order (direct streams and
/// non-stream entries are skipped).
#[must_use]
pub fn content_ids(document: &Document<'_>, page: ObjectId) -> Vec<ObjectId> {
    let Ok(dict) = document.get_dictionary(page) else {
        return Vec::new();
    };
    match dict.get(b"Contents").map(|c| (c, document.dereference(c))) {
        Ok((Object::Reference(id), Object::Stream(_))) => vec![*id],
        Ok((_, Object::Array(items))) => items
            .iter()
            .filter_map(|item| item.as_reference().ok())
            .filter(|id| {
                document
                    .get_object(*id)
                    .is_ok_and(|o| o.as_stream().is_ok())
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The page's content, decoded and concatenated with a newline between
/// streams. Streams that fail to decode are skipped.
pub(crate) fn page_content(document: &Document<'_>, page: ObjectId) -> Vec<u8> {
    let mut out = Vec::new();
    for id in content_ids(document, page) {
        let Ok(stream) = document.get_object(id).and_then(Object::as_stream) else {
            continue;
        };
        if let Ok(pdfc_core::Decoded::Data(data)) = stream.decoded_content() {
            out.extend_from_slice(&data);
            out.push(b'\n');
        }
    }
    out
}

/// Replaces the page's contents with `before`, the original streams, then
/// `after`.
///
/// # Errors
/// Returns an error when the page dictionary cannot be updated.
pub fn wrap_contents(
    document: &mut Document<'_>,
    page: ObjectId,
    before: &[ObjectId],
    after: &[ObjectId],
) -> OpsResult<()> {
    let original = content_ids(document, page);
    let mut items = Vec::with_capacity(before.len() + original.len() + after.len());
    items.extend(before.iter().copied().map(Object::Reference));
    items.extend(original.into_iter().map(Object::Reference));
    items.extend(after.iter().copied().map(Object::Reference));
    let dict = document
        .get_dictionary_mut(page)
        .map_err(|_| invalid("page is not a dictionary"))?;
    dict.set("Contents", Object::Array(items));
    Ok(())
}

/// Content streams shorter than this are stored uncompressed: the
/// compressed form would barely be smaller.
const MIN_COMPRESSED_BYTES: usize = 256;

/// Adds a content stream (compressed when long enough) and returns its id.
pub fn add_content_stream(document: &mut Document<'_>, content: Vec<u8>) -> ObjectId {
    let short = content.len() < MIN_COMPRESSED_BYTES;
    let mut stream = Stream::new(Dictionary::new(), content);
    if !short {
        stream.compress(6);
    }
    document.add_object(stream)
}

/// Registers `value` under a fresh name in the page's resource
/// `category` (`Font`, `XObject`, `ExtGState`, ...) and returns the name.
/// An existing entry with the same value is reused. Inherited resources
/// are first copied onto the page.
///
/// # Errors
/// Returns an error when the page dictionary cannot be updated.
pub fn add_resource(
    document: &mut Document<'_>,
    page: ObjectId,
    category: &[u8],
    prefix: &str,
    value: Object<'static>,
) -> OpsResult<Vec<u8>> {
    // Only `/Resources` matters here: an inherited one is copied onto the
    // page so that the addition stays with it.
    let inherits = document
        .get_dictionary(page)
        .is_ok_and(|dict| !dict.has(b"Resources"));
    let resources = if inherits {
        inherited(document, page, b"Resources").cloned()
    } else {
        None
    };
    if let Some(resources) = resources
        && let Ok(dict) = document.get_dictionary_mut(page)
    {
        dict.set("Resources", resources);
    }
    let resources_location = locate_dictionary(document, page, b"Resources")?;
    let category_location = locate_dictionary(document, resources_location, category)?;
    let dict = dictionary_at(document, &category_location)?;
    if let Some((name, _)) = dict.iter().find(|(_, existing)| **existing == value) {
        return Ok(name.to_vec());
    }
    if dict.len() >= 4096 || prefix.len() > 128 {
        return Err(OpsError::Limit("resource dictionary"));
    }
    let names: HashSet<_> = dict.iter().map(|(key, _)| key).collect();
    let name = (1..=dict.len() + 1)
        .map(|n| format!("{prefix}{n}").into_bytes())
        .find(|candidate| !names.contains(candidate.as_slice()))
        .ok_or(OpsError::Limit("resource names"))?;
    dict.set(name.clone(), value);
    Ok(name)
}

/// Gives `page` a resource dictionary of its own, with the entries it uses
/// now, when it inherits its resources or `shared` says that other pages
/// use the same one. What is then added for this page stays with it.
pub(crate) fn own_resources(
    document: &mut Document<'_>,
    page: ObjectId,
    shared: impl Fn(ObjectId) -> bool,
) -> OpsResult<()> {
    let own = document.get_dictionary(page)?.get(b"Resources").ok();
    let theirs = match own {
        Some(Object::Reference(id)) => shared(*id),
        Some(_) => false,
        None => true,
    };
    let resources = if theirs {
        inherited(document, page, b"Resources").map(|value| document.dereference(value))
    } else {
        own.map(|value| document.dereference(value))
    };
    let Some(resources) = resources.and_then(|value| value.as_dict().ok()) else {
        return Ok(());
    };
    let shared_forms = match resources.get(b"XObject") {
        Ok(Object::Reference(id)) if theirs || shared(*id) => {
            document.get_dictionary(*id).ok().cloned()
        }
        _ => None,
    };
    if !theirs && shared_forms.is_none() {
        return Ok(());
    }
    let mut resources = resources.clone();
    if let Some(forms) = shared_forms {
        resources.set("XObject", forms);
    }
    document
        .get_dictionary_mut(page)?
        .set("Resources", resources);
    Ok(())
}

/// Where a dictionary lives: an indirect object, or a key path inside one.
#[derive(Clone, Debug)]
pub(crate) struct DictLocation {
    object: ObjectId,
    path: Vec<Vec<u8>>,
}

/// Finds (creating it if needed) the dictionary stored under `key` of the
/// dictionary at `parent`, following a reference when the value is one.
pub(crate) fn locate_dictionary(
    document: &mut Document<'_>,
    parent: impl Into<DictLocation>,
    key: &[u8],
) -> OpsResult<DictLocation> {
    let parent = parent.into();
    let parent_dict = dictionary_at(document, &parent)?;
    match parent_dict.get(key) {
        Ok(Object::Reference(id)) => {
            let id = *id;
            if document.get_dictionary(id).is_ok() {
                return Ok(DictLocation::from(id));
            }
            parent_dict_reset(document, &parent, key)?;
        }
        Ok(Object::Dictionary(_)) => {}
        _ => parent_dict_reset(document, &parent, key)?,
    }
    let mut path = parent.path;
    path.push(key.to_vec());
    Ok(DictLocation {
        object: parent.object,
        path,
    })
}

fn parent_dict_reset(
    document: &mut Document<'_>,
    parent: &DictLocation,
    key: &[u8],
) -> OpsResult<()> {
    dictionary_at(document, parent)?.set(key, Dictionary::new());
    Ok(())
}

impl From<ObjectId> for DictLocation {
    fn from(object: ObjectId) -> Self {
        Self {
            object,
            path: Vec::new(),
        }
    }
}

pub(crate) fn dictionary_at<'s, 'a>(
    document: &'s mut Document<'a>,
    location: &DictLocation,
) -> OpsResult<&'s mut Dictionary<'a>> {
    let mut dict = document
        .get_dictionary_mut(location.object)
        .map_err(|_| invalid("resource holder is not a dictionary"))?;
    for key in &location.path {
        dict = match dict.get_mut(key) {
            Ok(Object::Dictionary(inner)) => inner,
            _ => return Err(invalid("resource dictionary vanished")),
        };
    }
    Ok(dict)
}

/// Removes every object that cannot be reached from the trailer and
/// returns how many were removed. Object and cross-reference streams of
/// the input are removed too (the writer regenerates them).
pub fn remove_unused_objects(document: &mut Document<'_>) -> usize {
    let reachable = reachable_objects(document);
    let before = document.objects.len();
    document.objects.retain(|id, _| reachable.contains(id));
    let removed = before - document.objects.len();
    debug_assert!(document.objects.len() <= reachable.len());
    removed
}

/// Ids reachable from the trailer (excluding cross-reference layout keys).
pub(crate) fn reachable_objects(document: &Document<'_>) -> IdSet {
    let mut reachable = IdSet::with_capacity_and_hasher(document.objects.len(), IdState::default());
    let mut pending: Vec<&Object<'_>> = Vec::new();
    for (key, value) in document.trailer.iter() {
        if !matches!(key, b"Prev" | b"XRefStm" | b"Size") {
            pending.push(value);
        }
    }
    // Each object is expanded once (on its first insertion into
    // `reachable`), so the loop is bounded by the total node count.
    while let Some(node) = pending.pop() {
        match node {
            Object::Reference(id) => {
                if reachable.insert(*id)
                    && let Some(target) = document.objects.get(id)
                {
                    pending.push(target);
                }
            }
            Object::Array(items) => pending.extend(items.iter().filter(|o| is_container(o))),
            Object::Dictionary(dict) => {
                pending.extend(dict.iter().map(|(_, v)| v).filter(|o| is_container(o)));
            }
            Object::Stream(stream) => {
                pending.extend(
                    stream
                        .dict
                        .iter()
                        .map(|(_, v)| v)
                        .filter(|o| is_container(o)),
                );
            }
            _ => {}
        }
    }
    reachable
}

const fn is_container(object: &Object<'_>) -> bool {
    matches!(
        object,
        Object::Reference(_) | Object::Array(_) | Object::Dictionary(_) | Object::Stream(_)
    )
}

/// Replaces every reference to an id in `removed` with `null`, in every
/// object and in the trailer.
pub(crate) fn null_references(document: &mut Document<'_>, removed: &IdSet) {
    if removed.is_empty() {
        return;
    }
    // A sorted list is searched faster than the set is hashed.
    let mut sorted: Vec<ObjectId> = removed.iter().copied().collect();
    sorted.sort_unstable();
    let mut pending: Vec<&mut Object<'_>> = Vec::new();
    for object in document.objects.values_mut() {
        pending.push(object);
        null_in(&mut pending, &sorted);
    }
    for (_, value) in document.trailer.iter_mut() {
        pending.push(value);
        null_in(&mut pending, &sorted);
    }
}

/// Replaces references to `removed` (sorted) in everything `pending`
/// holds, leaving `pending` empty.
fn null_in(pending: &mut Vec<&mut Object<'_>>, removed: &[ObjectId]) {
    // Every node is visited once.
    while let Some(node) = pending.pop() {
        match node {
            Object::Reference(id) if removed.binary_search(id).is_ok() => *node = Object::Null,
            Object::Array(items) => pending.extend(items.iter_mut()),
            Object::Dictionary(dict) => pending.extend(dict.iter_mut().map(|(_, v)| v)),
            Object::Stream(stream) => pending.extend(stream.dict.iter_mut().map(|(_, v)| v)),
            _ => {}
        }
    }
}

/// Decodes plain or single-Flate streams with checksum verification.
/// # Errors
/// Rejects unsupported filters, external streams and damaged or oversized data.
pub fn decode_strict(stream: &Stream<'_>, limit: usize) -> OpsResult<Vec<u8>> {
    if stream.dict.has(b"F") || stream.dict.has(b"DecodeParms") {
        return Err(OpsError::Unsupported(
            "external stream or filter parameters",
        ));
    }
    match stream.dict.get(b"Filter") {
        Err(_) if stream.content.len() <= limit => Ok(stream.content.to_vec()),
        Err(_) => Err(OpsError::Limit("plain stream")),
        Ok(Object::Name(name)) if name == b"FlateDecode" => pdfc_flate::zlib_decompress_with(
            &stream.content,
            &pdfc_flate::InflateOptions {
                max_output: limit,
                ..Default::default()
            },
        )
        .map_err(|e| match e {
            pdfc_flate::InflateError::OutputLimitExceeded => OpsError::Limit("decoded stream"),
            _ => invalid("damaged Flate stream"),
        }),
        _ => Err(OpsError::Unsupported("stream filter")),
    }
}

fn validate_pages(pdf: &Document<'_>) -> OpsResult<()> {
    let pages = pdf.page_ids();
    if pages.is_empty() {
        return Err(invalid("no pages"));
    }
    if pages.len() > 10000 {
        return Err(OpsError::Limit("page count"));
    }
    let root_id = root_pages_id(pdf)?;
    let root = pdf.get_dictionary(root_id)?;
    if root.get(b"Count")?.as_i64()? != pages.len() as i64 {
        return Err(invalid("page count mismatch"));
    }
    let mut remaining = 32usize << 20;
    let mut work = 8_000_000usize;
    for page in pages {
        let mut ancestor = page;
        for depth in 0..=64 {
            let branch = pdf.get_dictionary(ancestor)?;
            debit(&mut work, branch.len() + 1)?;
            if ancestor == root_id {
                break;
            }
            if depth == 64 {
                return Err(OpsError::Limit("page ancestry"));
            }
            ancestor = branch.get(b"Parent")?.as_reference()?;
        }
        let dict = pdf.get_dictionary(page)?;
        if let Ok(contents) = dict.get(b"Contents") {
            let expected = match pdf.dereference(contents) {
                Object::Stream(_) => 1,
                Object::Array(items) => items.len(),
                _ => return Err(invalid("page contents")),
            };
            if expected > 1024 {
                return Err(OpsError::Limit("page streams"));
            }
            debit(&mut remaining, expected * 64)?;
            if content_ids(pdf, page).len() != expected {
                return Err(invalid("invalid page stream"));
            }
        }
        if let Some(resources) = inherited(pdf, page, b"Resources") {
            let resolved = pdf.dereference(resources).as_dict()?;
            for key in [b"Font".as_slice(), b"XObject"] {
                if let Ok(category) = resolved.get(key) {
                    let entries = pdf.dereference(category).as_dict()?;
                    if entries.len() > 512 {
                        return Err(OpsError::Limit("page resources"));
                    }
                }
            }
            if !dict.has(b"Resources") {
                object_cost(resources, 0, &mut remaining)?;
            }
        }
    }
    Ok(())
}

/// Longest password accepted, in bytes (R6 uses 127; longer input is a caller error).
pub const PASSWORD_BYTES_MAX: usize = 1_024;
/// Most signature fields and signature dictionaries removed in one open.
pub const SIGNATURES_MAX: usize = 4_096;
/// Maximum size of a repaired PDF output, in bytes (192 MiB).
const REPAIR_OUTPUT_BYTES_MAX: usize = 192 << 20;

/// What to do with digital signatures when opening for a full rewrite.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SignaturePolicy {
    /// Reject signed documents (`Unsupported("signed PDF")`).
    #[default]
    Reject,
    /// Remove signature values, `DocMDP`/UR permissions and `SigFlags`; the caller accepts
    /// that the original signatures no longer apply.
    Remove,
}

/// Opt-ins for [`open_bounded_with`]. The default matches [`open_bounded`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OpenOptions<'p> {
    /// Password to try (user or owner). `None` rejects every encrypted file.
    pub password: Option<&'p [u8]>,
    /// Accept files whose cross-reference data was rebuilt or repaired.
    pub allow_recovered: bool,
    /// Signature handling.
    pub signatures: SignaturePolicy,
}

/// What [`open_bounded_with`] accepted or changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OpenReport {
    /// Set when the file was encrypted and the password opened it.
    pub encryption: Option<pdfc_core::DecryptionInfo>,
    /// For an encrypted file, what its integrity code (ISO/TS 32004) came
    /// to: `Valid` when the file is byte for byte what was encrypted,
    /// `NotProtected` when it has no code. A file whose code does not
    /// match, or is missing where the file calls for one, is refused.
    pub integrity: Option<pdfc_core::Integrity>,
    /// Set when the cross-reference data was recovered.
    pub recovery: Option<pdfc_core::XrefRecovery>,
    /// References to missing objects replaced with `null` (recovered files only).
    pub missing_objects: usize,
    /// Signature values and signature dictionaries removed: the count of removed
    /// indirect signature objects plus the count of direct signature dictionaries
    /// removed from signature fields' `/V` entries (a `/V` reference to a removed
    /// indirect signature object is not counted again).
    pub removed_signatures: usize,
}

/// A bounded document plus what was accepted to open it.
#[derive(Debug)]
pub struct Opened<'a> {
    /// The loaded and validated document.
    pub document: Document<'a>,
    /// What was accepted or changed while opening.
    pub report: OpenReport,
}

/// Options for [`repair`]. Recovered cross-reference data is always accepted.
#[derive(Clone, Debug, Default)]
pub struct RepairOptions<'p> {
    /// Password for encrypted input.
    pub password: Option<&'p [u8]>,
    /// Signature handling (default: reject signed input).
    pub signatures: SignaturePolicy,
    /// Re-encrypt the output; `None` saves it unencrypted.
    pub encrypt: Option<pdfc_core::EncryptionSettings>,
}

/// A clean rewrite plus what was repaired.
#[derive(Debug)]
pub struct Repaired {
    /// The rewritten PDF bytes.
    pub bytes: Vec<u8>,
    /// What was accepted or changed while opening.
    pub report: OpenReport,
}

fn bounded_load_options(password: &[u8]) -> pdfc_core::LoadOptions {
    pdfc_core::LoadOptions {
        max_objects: 100_000,
        max_nesting: 48,
        max_stream_decode: 16 << 20,
        max_total_decode: 64 << 20,
        max_xref_sections: 64,
        password: password.to_vec(),
    }
}

/// Opens a bounded document for full rewriting, with explicit opt-ins for passwords,
/// recovered cross-reference data and signatures.
///
/// # Errors
/// As [`open_bounded`] for anything not opted into; [`OpsError::Password`] when
/// `password` is given and opens neither as user nor owner password; `Limit` for a
/// password over [`PASSWORD_BYTES_MAX`] bytes or more than [`SIGNATURES_MAX`] signatures.
pub fn open_bounded_with<'a>(bytes: &'a [u8], options: &OpenOptions<'_>) -> OpsResult<Opened<'a>> {
    if bytes.len() > 64 << 20 {
        return Err(OpsError::Limit("PDF input"));
    }
    if let Some(password) = options.password
        && password.len() > PASSWORD_BYTES_MAX
    {
        return Err(OpsError::Limit("password"));
    }
    let mut pdf = Document::load_with(
        bytes,
        &bounded_load_options(options.password.unwrap_or(&[])),
    )?;
    let mut report = OpenReport::default();
    match options.password {
        None => {
            if pdf.is_encrypted() || pdf.was_encrypted() {
                return Err(OpsError::Unsupported("encrypted or recovered PDF"));
            }
        }
        Some(password) => {
            if pdf.is_encrypted() {
                decrypt_as_typed(&mut pdf, password, &bounded_load_options(password)).map_err(
                    |err| match err {
                        pdfc_core::Error::Decryption(_) => OpsError::Password,
                        other => OpsError::from(other),
                    },
                )?;
            }
            if pdf.was_encrypted() {
                report.encryption = pdf.decryption();
                debug_assert!(report.encryption.is_some());
                report.integrity = Some(require_integrity(&pdf, bytes)?);
                drop_integrity_code(&mut pdf);
            }
        }
    }
    if pdf.xref_recovery.is_some() {
        if !options.allow_recovered {
            return Err(OpsError::Unsupported("encrypted or recovered PDF"));
        }
        report.recovery = pdf.xref_recovery;
    }
    if !crate::support::object_accounting_is_complete(&pdf) {
        if !options.allow_recovered || pdf.xref_recovery.is_none() {
            return Err(OpsError::Unsupported("incomplete PDF object table"));
        }
        report.missing_objects = repair_accounting(&mut pdf)?;
        debug_assert!(crate::support::object_accounting_is_complete(&pdf));
    }
    if pdf.max_id > 500_000 {
        return Err(OpsError::Limit("PDF objects or pages"));
    }
    if options.signatures == SignaturePolicy::Remove {
        report.removed_signatures = remove_signatures(&mut pdf)?;
    }
    rewrite_cost(&pdf)?;
    validate_pages(&pdf)?;
    Ok(Opened {
        document: pdf,
        report,
    })
}

/// Replaces references to missing xref entries with `null` and rebuilds the
/// cross-reference table from the loaded objects.
fn repair_accounting(pdf: &mut Document<'_>) -> OpsResult<usize> {
    let mut missing = IdSet::default();
    for (&number, entry) in &pdf.reference_table.entries {
        let generation = match *entry {
            pdfc_core::XrefEntry::Normal { generation, .. } => generation,
            pdfc_core::XrefEntry::Compressed { .. } => 0,
            pdfc_core::XrefEntry::Free | pdfc_core::XrefEntry::UnusableFree => continue,
        };
        let id = (number, generation);
        if !pdf.objects.contains_key(&id) {
            missing.insert(id);
        }
    }
    null_references(pdf, &missing);
    pdf.reference_table.entries.clear();
    for &(number, generation) in pdf.objects.keys() {
        if pdf
            .reference_table
            .entries
            .insert(
                number,
                pdfc_core::XrefEntry::Normal {
                    offset: 0,
                    generation,
                },
            )
            .is_some()
        {
            return Err(invalid("duplicate object number"));
        }
    }
    Ok(missing.len())
}

/// Removes signature values, signature dictionaries, catalog `/Perms` and
/// `/AcroForm` `/SigFlags`, so that a rewrite does not leave signatures in
/// the file that it has just broken. Returns the number of signature
/// objects and direct signature values removed.
///
/// # Errors
/// `Limit("signatures")` for more than [`SIGNATURES_MAX`].
pub fn remove_signatures(pdf: &mut Document<'_>) -> OpsResult<usize> {
    let mut sig_objects = IdSet::default();
    let mut fields = Vec::new();
    for (&id, object) in &pdf.objects {
        let Ok(dict) = object.as_dict() else {
            continue;
        };
        let is_sig_obj =
            dict.has_type(b"Sig") || dict.has_type(b"DocTimeStamp") || dict.has(b"ByteRange");
        let is_sig_field = matches!(object, Object::Dictionary(_))
            && dict
                .get(b"FT")
                .ok()
                .and_then(|ft| pdf.dereference(ft).as_name().ok())
                == Some(b"Sig".as_slice());
        if is_sig_obj {
            sig_objects.insert(id);
        }
        if is_sig_field {
            fields.push(id);
        }
        if sig_objects.len() + fields.len() > SIGNATURES_MAX {
            return Err(OpsError::Limit("signatures"));
        }
    }
    if sig_objects.is_empty() && fields.is_empty() {
        return Ok(0);
    }
    let mut direct_sig_values = 0_usize;
    for id in fields {
        if let Ok(dict) = pdf.get_dictionary_mut(id) {
            if let Some(Object::Dictionary(_)) = dict.remove(b"V") {
                direct_sig_values += 1;
            }
            dict.remove(b"Lock");
        }
    }
    if let Ok(root_id) = catalog_id(pdf) {
        let acro_ref = if let Ok(catalog) = pdf.get_dictionary_mut(root_id) {
            catalog.remove(b"Perms");
            match catalog.get_mut(b"AcroForm") {
                Ok(Object::Dictionary(acro)) => {
                    acro.remove(b"SigFlags");
                    None
                }
                Ok(Object::Reference(id)) => Some(*id),
                _ => None,
            }
        } else {
            None
        };
        if let Some(acro_id) = acro_ref
            && let Ok(acro) = pdf.get_dictionary_mut(acro_id)
        {
            acro.remove(b"SigFlags");
        }
    }
    for &id in &sig_objects {
        pdf.objects.remove(&id);
        pdf.reference_table
            .entries
            .insert(id.0, pdfc_core::XrefEntry::Free);
    }
    null_references(pdf, &sig_objects);
    Ok(sig_objects.len() + direct_sig_values)
}

/// Opens `bytes` with recovery allowed, drops unreachable objects and writes a single
/// cross-reference stream. Unencrypted output opens with [`open_bounded`].
///
/// # Errors
/// As [`open_bounded_with`]; `Limit("output PDF")` when the rewrite exceeds 192 MiB.
pub fn repair(bytes: &[u8], options: &RepairOptions<'_>) -> OpsResult<Repaired> {
    let Opened {
        mut document,
        report,
    } = open_bounded_with(
        bytes,
        &OpenOptions {
            password: options.password,
            allow_recovered: true,
            signatures: options.signatures,
        },
    )?;
    remove_unused_objects(&mut document);
    let output = match &options.encrypt {
        Some(settings) => save_encrypted(&document, settings)?,
        None => save(&document),
    };
    if output.len() > REPAIR_OUTPUT_BYTES_MAX {
        return Err(OpsError::Limit("output PDF"));
    }
    Ok(Repaired {
        bytes: output,
        report,
    })
}

/// Opens a bounded, unencrypted document for full rewriting.
///
/// # Errors
/// Rejects encrypted input (including automatic decryption on load), recovered
/// files, missing live objects, excessive object graphs and invalid page trees.
pub fn open_bounded(bytes: &[u8]) -> OpsResult<Document<'_>> {
    open_bounded_with(bytes, &OpenOptions::default()).map(|opened| opened.document)
}

/// Conservative allocation charge for rewriting a graph. Indirect edges are
/// counted as references, so cycles do not trigger recursive traversal.
///
/// # Errors
/// Rejects excessive serialization costs, signatures and deeply nested objects.
pub fn rewrite_cost(pdf: &Document<'_>) -> OpsResult<usize> {
    const LIMIT: usize = 160 << 20;
    if pdf.max_id > 750_000 || pdf.objects.len() > 200_000 {
        return Err(OpsError::Limit("object table"));
    }
    let mut remaining = LIMIT;
    debit(&mut remaining, pdf.max_id as usize * 16)?;
    dictionary_cost(&pdf.trailer, 0, &mut remaining)?;
    for object in pdf.objects.values() {
        debit(&mut remaining, 128)?;
        object_cost(object, 0, &mut remaining)?;
    }
    Ok(LIMIT - remaining)
}

fn debit(left: &mut usize, amount: usize) -> OpsResult<()> {
    *left = left
        .checked_sub(amount)
        .ok_or(OpsError::Limit("PDF rewrite budget"))?;
    Ok(())
}

fn dictionary_cost(dict: &Dictionary<'_>, depth: u8, left: &mut usize) -> OpsResult<()> {
    if dict.has_type(b"Sig") || dict.has(b"ByteRange") {
        return Err(OpsError::Unsupported("signed PDF"));
    }
    if dict.len() > 4096 {
        return Err(OpsError::Limit("dictionary entries"));
    }
    for (key, value) in dict.iter() {
        if key.len() > 1024 {
            return Err(OpsError::Limit("PDF name"));
        }
        debit(left, 4 + key.len() * 3)?;
        object_cost(value, depth + 1, left)?;
    }
    Ok(())
}

fn object_cost(obj: &Object<'_>, depth: u8, left: &mut usize) -> OpsResult<()> {
    if depth > 56 {
        return Err(OpsError::Limit("object depth"));
    }
    debit(left, 64)?;
    match obj {
        Object::Array(items) => {
            for item in items {
                object_cost(item, depth + 1, left)?;
            }
        }
        Object::Dictionary(dict) => dictionary_cost(dict, depth, left)?,
        Object::Stream(stream) => {
            debit(left, stream.content.len())?;
            dictionary_cost(&stream.dict, depth, left)?;
        }
        Object::String(bytes, _) | Object::Name(bytes) => {
            debit(left, bytes.len().saturating_mul(4))?;
        }
        _ => (),
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests_support {
    use super::*;

    /// A one-page Letter document showing "Hello" in Helvetica, with a
    /// link annotation, the content uncompressed.
    pub(crate) fn one_page_document() -> Document<'static> {
        pages_document(1)
    }

    /// `count` such pages; page `n` shows "Page n" (1-based).
    pub(crate) fn pages_document(count: usize) -> Document<'static> {
        let mut doc = Document::with_version("1.7");
        let pages = doc.new_object_id();
        let font = doc.add_object(crate::std14::StandardFont::Helvetica.font_dictionary());
        let mut kids = Vec::with_capacity(count);
        for n in 1..=count {
            let text = format!("BT /F1 24 Tf 72 720 Td (Page {n}) Tj ET\n");
            let content = doc.add_object(Stream::new(Dictionary::new(), text.into_bytes()));
            let annot = doc.add_object(Dictionary::from_iter([
                ("Type", Object::name("Annot")),
                ("Subtype", Object::name("Link")),
                ("Rect", Rect::new(72.0, 700.0, 200.0, 750.0).to_object()),
            ]));
            let resources = Dictionary::from_iter([(
                "Font",
                Object::Dictionary(Dictionary::from_iter([("F1", Object::Reference(font))])),
            )]);
            kids.push(Object::Reference(doc.add_object(Dictionary::from_iter([
                ("Type", Object::name("Page")),
                ("Parent", Object::Reference(pages)),
                ("MediaBox", Rect::new(0.0, 0.0, 612.0, 792.0).to_object()),
                ("Resources", Object::Dictionary(resources)),
                ("Contents", Object::Reference(content)),
                ("Annots", Object::Array(vec![Object::Reference(annot)])),
            ]))));
        }
        doc.objects.insert(
            pages,
            Object::Dictionary(Dictionary::from_iter([
                ("Type", Object::name("Pages")),
                ("Count", Object::from(count)),
                ("Kids", Object::Array(kids)),
            ])),
        );
        let catalog = doc.add_object(Dictionary::from_iter([
            ("Type", Object::name("Catalog")),
            ("Pages", Object::Reference(pages)),
        ]));
        doc.trailer.set("Root", catalog);
        doc
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn bounded_rewrite_requires_every_live_object() {
        let mut doc = tests_support::one_page_document();
        let mut value = Object::Integer(1);
        for _ in 0..48 {
            value = Object::Array(vec![value]);
        }
        let id = doc.add_object(value);
        doc.trailer.set("Custom", id);
        for bytes in [doc.save(), doc.save_modern()] {
            assert!(open_bounded(&bytes).unwrap().objects.contains_key(&id));
        }

        let value = doc.objects.remove(&id).unwrap();
        doc.objects.insert(id, Object::Array(vec![value]));
        for bytes in [doc.save(), doc.save_modern()] {
            assert!(Document::load(&bytes).unwrap().objects.contains_key(&id));
            assert!(matches!(
                open_bounded(&bytes),
                Err(OpsError::Unsupported(_))
            ));
        }
    }

    fn doc_with_page() -> (Document<'static>, ObjectId) {
        let mut doc = Document::with_version("1.7");
        let pages = doc.new_object_id();
        let shared = doc.add_object(Dictionary::from_iter([(
            "Font",
            Object::Dictionary(Dictionary::new()),
        )]));
        let page = doc.add_object(Dictionary::from_iter([
            ("Type", Object::name("Page")),
            ("Parent", Object::Reference(pages)),
        ]));
        doc.objects.insert(
            pages,
            Object::Dictionary(Dictionary::from_iter([
                ("Type", Object::name("Pages")),
                ("Kids", Object::Array(vec![Object::Reference(page)])),
                ("Count", Object::Integer(1)),
                ("Resources", Object::Reference(shared)),
                ("Rotate", Object::Integer(-90)),
            ])),
        );
        let catalog = doc.add_object(Dictionary::from_iter([
            ("Type", Object::name("Catalog")),
            ("Pages", Object::Reference(pages)),
        ]));
        doc.trailer.set("Root", catalog);
        doc.add_object(Dictionary::new()); // unreachable
        (doc, page)
    }

    #[test]
    fn inheritance_and_resources() {
        let (mut doc, page) = doc_with_page();
        assert_eq!(rotation(&doc, page), 270);
        assert_eq!(media_box(&doc, page), DEFAULT_MEDIA_BOX);
        let font = Object::name("X");
        let name = add_resource(&mut doc, page, b"Font", "F", font.clone()).unwrap();
        assert_eq!(name, b"F1");
        let again = add_resource(&mut doc, page, b"Font", "F", font).unwrap();
        assert_eq!(again, b"F1");
        let other = add_resource(&mut doc, page, b"Font", "F", Object::name("Y")).unwrap();
        assert_eq!(other, b"F2");
        let gs = add_resource(&mut doc, page, b"ExtGState", "G", Object::Null).unwrap();
        assert_eq!(gs, b"G1");
        assert_eq!(remove_unused_objects(&mut doc), 1);
        assert_eq!(doc.objects.len(), 4);
    }
}
