//! Embedded files (ISO 32000-2 §7.11.4): the document-level
//! `/Names /EmbeddedFiles` name tree, plus file attachment annotations
//! when listing.

use pdfc_core::{Decoded, Dictionary, Document, Object, ObjectId, Stream};

use crate::doc::catalog_id;
use crate::error::{OpsError, OpsResult, invalid};
use crate::nametree::{build_name_tree, read_name_tree};
use crate::text::{decode_text, encode_text, text_object};

/// Largest attachment that is extracted (decoded).
pub const MAX_ATTACHMENT_BYTES: usize = 1 << 30;

/// What is known about one embedded file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentInfo {
    /// The key in the name tree (or the annotation's file name).
    pub name: String,
    /// The file name from the file specification (`/UF`, else `/F`).
    pub file_name: String,
    /// `/Desc`, if any.
    pub description: Option<String>,
    /// The MIME type (`/Subtype` of the embedded file stream), if any.
    pub mime_type: Option<String>,
    /// `/Params /Size`, if given.
    pub size: Option<u64>,
    /// `None` for document-level files; the 0-based page for files attached
    /// with a `FileAttachment` annotation.
    pub page: Option<usize>,
}

/// Options for [`add_attachment`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AttachmentOptions {
    /// `/Desc` of the file specification.
    pub description: Option<String>,
    /// MIME type, e.g. `text/plain`.
    pub mime_type: Option<String>,
}

fn embedded_files_tree<'s, 'a>(document: &'s Document<'a>) -> Option<&'s Object<'a>> {
    let catalog = document.catalog().ok()?;
    let names = document
        .dereference(catalog.get(b"Names").ok()?)
        .as_dict()
        .ok()?;
    names.get(b"EmbeddedFiles").ok()
}

pub(crate) fn describe(
    document: &Document<'_>,
    name: String,
    spec: &Object<'_>,
    page: Option<usize>,
) -> Option<AttachmentInfo> {
    let spec = document.dereference(spec).as_dict().ok()?;
    let text = |key: &[u8]| {
        spec.get(key)
            .map(|o| document.dereference(o))
            .and_then(Object::as_str)
            .ok()
            .map(decode_text)
    };
    let file_name = text(b"UF")
        .or_else(|| text(b"F"))
        .unwrap_or_else(|| name.clone());
    let stream = embedded_stream(document, spec);
    let mime_type = stream
        .and_then(|s| s.dict.get(b"Subtype").and_then(Object::as_name).ok())
        .map(|n| String::from_utf8_lossy(n).into_owned());
    let size = stream
        .and_then(|s| s.dict.get(b"Params").ok())
        .map(|p| document.dereference(p))
        .and_then(|p| p.as_dict().ok())
        .and_then(|p| p.get(b"Size").and_then(Object::as_i64).ok())
        .and_then(|n| u64::try_from(n).ok());
    Some(AttachmentInfo {
        name,
        file_name,
        description: text(b"Desc"),
        mime_type,
        size,
        page,
    })
}

fn embedded_stream<'s, 'a>(
    document: &'s Document<'a>,
    spec: &'s Dictionary<'a>,
) -> Option<&'s Stream<'a>> {
    let ef = document.dereference(spec.get(b"EF").ok()?).as_dict().ok()?;
    let file = ef.get(b"UF").or_else(|_| ef.get(b"F")).ok()?;
    document.dereference(file).as_stream().ok()
}

/// Lists document-level embedded files, then files attached to pages with
/// `FileAttachment` annotations.
#[must_use]
pub fn list_attachments(document: &Document<'_>) -> Vec<AttachmentInfo> {
    let mut out: Vec<AttachmentInfo> = embedded_files_tree(document)
        .map(|tree| read_name_tree(document, tree))
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(key, spec)| describe(document, decode_text(&key), &spec, None))
        .collect();
    for (index, page) in document.page_ids().into_iter().enumerate() {
        for annot in page_annotations(document, page) {
            let Ok(dict) = document.dereference(&annot).as_dict() else {
                continue;
            };
            if dict.get(b"Subtype").and_then(Object::as_name).ok()
                != Some(b"FileAttachment".as_slice())
            {
                continue;
            }
            if let Ok(spec) = dict.get(b"FS")
                && let Some(info) = describe(document, String::new(), spec, Some(index))
            {
                let name = info.file_name.clone();
                out.push(AttachmentInfo { name, ..info });
            }
        }
    }
    out
}

pub(crate) fn page_annotations<'a>(document: &Document<'a>, page: ObjectId) -> Vec<Object<'a>> {
    document
        .get_dictionary(page)
        .ok()
        .and_then(|dict| dict.get(b"Annots").ok())
        .map(|annots| document.dereference(annots))
        .and_then(|annots| annots.as_array().ok())
        .cloned()
        .unwrap_or_default()
}

/// The decoded bytes of the document-level embedded file `name`.
///
/// # Errors
/// [`OpsError::Invalid`] when there is no such file or its data cannot be
/// decoded; [`OpsError::Limit`] above [`MAX_ATTACHMENT_BYTES`].
pub fn extract_attachment(document: &Document<'_>, name: &str) -> OpsResult<Vec<u8>> {
    let tree =
        embedded_files_tree(document).ok_or_else(|| invalid("the document has no attachments"))?;
    let key = encode_text(name);
    let spec = read_name_tree(document, tree)
        .into_iter()
        .find(|(k, _)| *k == key || decode_text(k) == name)
        .map(|(_, spec)| spec)
        .ok_or_else(|| invalid(format!("no attachment named {name:?}")))?;
    let spec = document
        .dereference(&spec)
        .as_dict()
        .map_err(|_| invalid("bad file specification"))?;
    let stream = embedded_stream(document, spec)
        .ok_or_else(|| invalid("attachment has no embedded data"))?;
    let options = pdfc_core::DecodeOptions {
        max_output: MAX_ATTACHMENT_BYTES,
    };
    match stream.decode(&options)? {
        Decoded::Data(data) => Ok(data),
        Decoded::Image { .. } => Err(OpsError::Unsupported(
            "attachment stored with an image filter",
        )),
    }
}

/// Embeds `data` as a document-level file under `name`, replacing a file
/// with the same name. The data is Flate-compressed when that helps.
///
/// # Errors
/// [`OpsError::Invalid`] for an empty name or a document without a catalog.
pub fn add_attachment(
    document: &mut Document<'_>,
    name: &str,
    data: &[u8],
    options: &AttachmentOptions,
) -> OpsResult<()> {
    add_file_specification(document, name, data, options).map(|_| ())
}

/// [`add_attachment`], returning the new file specification.
fn add_file_specification(
    document: &mut Document<'_>,
    name: &str,
    data: &[u8],
    options: &AttachmentOptions,
) -> OpsResult<ObjectId> {
    let spec = new_file_specification(document, name, data, options)?;
    let key = encode_text(name);
    let mut entries = owned_entries(document);
    entries.retain(|(k, _)| *k != key);
    entries.push((key, Object::Reference(spec)));
    store_tree(document, entries)?;
    Ok(spec)
}

/// Adds an embedded file stream and its file specification to `document`
/// without listing it anywhere, and returns the specification.
pub(crate) fn new_file_specification(
    document: &mut Document<'_>,
    name: &str,
    data: &[u8],
    options: &AttachmentOptions,
) -> OpsResult<ObjectId> {
    if name.is_empty() {
        return Err(invalid("attachment name must not be empty"));
    }
    let mut stream_dict = Dictionary::with_capacity(4);
    stream_dict.set("Type", Object::name("EmbeddedFile"));
    if let Some(mime) = &options.mime_type {
        stream_dict.set("Subtype", Object::name(mime.as_bytes()));
    }
    let mut params = Dictionary::with_capacity(1);
    params.set("Size", data.len());
    stream_dict.set("Params", params);
    let mut stream = Stream::new(stream_dict, data.to_vec());
    stream.compress(6);
    let file = document.add_object(stream);
    let mut spec = Dictionary::with_capacity(6);
    spec.set("Type", Object::name("Filespec"));
    spec.set("F", text_object(name));
    spec.set("UF", text_object(name));
    let mut ef = Dictionary::with_capacity(2);
    ef.set("F", Object::Reference(file));
    ef.set("UF", Object::Reference(file));
    spec.set("EF", ef);
    if let Some(description) = &options.description {
        spec.set("Desc", text_object(description));
    }
    Ok(document.add_object(spec))
}

/// Lists the file specification `spec` in the `/EmbeddedFiles` tree under
/// `name`, replacing an entry with the same name.
pub(crate) fn list_specification(
    document: &mut Document<'_>,
    name: &str,
    spec: ObjectId,
) -> OpsResult<()> {
    let key = encode_text(name);
    let mut entries = owned_entries(document);
    entries.retain(|(k, _)| *k != key);
    entries.push((key, Object::Reference(spec)));
    store_tree(document, entries)
}

/// Removes the document-level file `name`; returns whether it existed.
///
/// # Errors
/// [`OpsError::Invalid`] without a catalog.
pub fn remove_attachment(document: &mut Document<'_>, name: &str) -> OpsResult<bool> {
    let key = encode_text(name);
    let mut entries = owned_entries(document);
    let before = entries.len();
    entries.retain(|(k, _)| *k != key && decode_text(k) != name);
    if entries.len() == before {
        return Ok(false);
    }
    store_tree(document, entries)?;
    Ok(true)
}

fn owned_entries(document: &Document<'_>) -> Vec<(Vec<u8>, Object<'static>)> {
    embedded_files_tree(document)
        .map(|tree| read_name_tree(document, tree))
        .unwrap_or_default()
        .into_iter()
        .map(|(k, v)| (k, v.into_owned()))
        .collect()
}

/// Stores `entries` as the `/EmbeddedFiles` tree (removed when empty).
fn store_tree(
    document: &mut Document<'_>,
    entries: Vec<(Vec<u8>, Object<'static>)>,
) -> OpsResult<()> {
    let catalog = catalog_id(document)?;
    let names_value = document
        .get_dictionary(catalog)
        .ok()
        .and_then(|c| c.get(b"Names").ok())
        .cloned();
    let mut names = match names_value.as_ref().map(|v| document.dereference(v)) {
        Some(Object::Dictionary(dict)) => dict.clone(),
        _ => Dictionary::new(),
    };
    if entries.is_empty() {
        names.remove(b"EmbeddedFiles");
    } else {
        let tree = document.add_object(build_name_tree(entries));
        names.set("EmbeddedFiles", Object::Reference(tree));
    }
    let names_holder = match names_value {
        Some(Object::Reference(id)) if document.get_dictionary(id).is_ok() => Some(id),
        _ => None,
    };
    if let Some(id) = names_holder {
        document.objects.insert(id, Object::Dictionary(names));
        return Ok(());
    }
    let catalog = document
        .get_dictionary_mut(catalog)
        .map_err(|_| invalid("the catalog is not a dictionary"))?;
    if names.is_empty() {
        catalog.remove(b"Names");
    } else {
        catalog.set("Names", Object::Dictionary(names));
    }
    Ok(())
}

// ----- unencrypted wrapper documents (ISO 32000-2 §7.6.7) ------------------------

/// Longest file name, handler name and version accepted for a wrapper.
pub const WRAPPER_NAME_BYTES_MAX: usize = 255;

/// The encrypted document that an unencrypted wrapper carries.
///
/// A wrapper is an ordinary, unencrypted PDF 2.0 file whose pages tell the
/// reader what to do, and which holds the real, encrypted document as an
/// embedded file. A program that knows the security handler named here
/// opens the payload instead of showing the wrapper's pages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncryptedPayload {
    /// The file name of the payload.
    pub file_name: String,
    /// The security handler needed to open the payload (`/EP /Subtype`),
    /// `Standard` for password encryption.
    pub handler: String,
    /// The version of that handler (`/EP /Version`), if given.
    pub version: Option<String>,
    /// The payload: an encrypted PDF file, byte for byte.
    pub data: Vec<u8>,
}

/// How [`wrap_encrypted_payload`] labels the payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WrapperOptions {
    /// The payload's file name.
    pub file_name: String,
    /// The security handler that opens it.
    pub handler: String,
    /// The version of that handler, if it has one.
    pub version: Option<String>,
    /// A description of the file, shown by programs that list attachments.
    pub description: Option<String>,
}

impl Default for WrapperOptions {
    fn default() -> Self {
        Self {
            file_name: "encrypted.pdf".to_owned(),
            handler: "Standard".to_owned(),
            version: None,
            description: None,
        }
    }
}

/// The encrypted payload of an unencrypted wrapper document, `None` when
/// `document` is not a wrapper.
///
/// The payload is the embedded file whose file specification is marked
/// `/AFRelationship /EncryptedPayload` or carries an `/EP` dictionary.
///
/// # Errors
/// [`OpsError::Invalid`] when the payload's data cannot be decoded;
/// [`OpsError::Limit`] above [`MAX_ATTACHMENT_BYTES`].
pub fn encrypted_payload(document: &Document<'_>) -> OpsResult<Option<EncryptedPayload>> {
    let Some(tree) = embedded_files_tree(document) else {
        return Ok(None);
    };
    for (key, spec) in read_name_tree(document, tree) {
        let Ok(spec) = document.dereference(&spec).as_dict() else {
            continue;
        };
        let payload = spec
            .get(b"EP")
            .map(|ep| document.dereference(ep))
            .and_then(Object::as_dict)
            .ok();
        let marked = spec.get(b"AFRelationship").and_then(Object::as_name).ok()
            == Some(b"EncryptedPayload".as_slice());
        if payload.is_none() && !marked {
            continue;
        }
        let name_of = |key: &[u8]| {
            payload
                .and_then(|ep| ep.get(key).and_then(Object::as_name).ok())
                .map(|name| String::from_utf8_lossy(name).into_owned())
        };
        let stream = embedded_stream(document, spec)
            .ok_or_else(|| invalid("the encrypted payload has no embedded data"))?;
        let options = pdfc_core::DecodeOptions {
            max_output: MAX_ATTACHMENT_BYTES,
        };
        let Decoded::Data(data) = stream.decode(&options)? else {
            return Err(OpsError::Unsupported(
                "encrypted payload stored with an image filter",
            ));
        };
        let text = |key: &[u8]| {
            spec.get(key)
                .map(|o| document.dereference(o))
                .and_then(Object::as_str)
                .ok()
                .map(decode_text)
        };
        return Ok(Some(EncryptedPayload {
            file_name: text(b"UF")
                .or_else(|| text(b"F"))
                .unwrap_or_else(|| decode_text(&key)),
            handler: name_of(b"Subtype").unwrap_or_default(),
            version: name_of(b"Version"),
            data,
        }));
    }
    Ok(None)
}

/// Turns `document` into an unencrypted wrapper around `payload`, an
/// encrypted PDF file.
///
/// `document` supplies the pages a reader sees when their program cannot
/// open the payload, typically one page that says so. It is declared
/// PDF 2.0 (as [`crate::pdf20::upgrade`] does), the payload is embedded and
/// marked as the encrypted payload, and the document is set to open on it.
/// A payload already in the document is replaced.
///
/// # Errors
/// [`OpsError::Invalid`] for an empty payload or an empty or over-long
/// name; [`OpsError::Unsupported`] when `document` is itself encrypted;
/// [`OpsError::Limit`] above [`MAX_ATTACHMENT_BYTES`].
pub fn wrap_encrypted_payload(
    document: &mut Document<'_>,
    payload: &[u8],
    options: &WrapperOptions,
) -> OpsResult<()> {
    if document.is_encrypted() {
        return Err(OpsError::Unsupported(
            "the wrapper itself must not be encrypted",
        ));
    }
    if payload.is_empty() {
        return Err(invalid("the encrypted payload is empty"));
    }
    if payload.len() > MAX_ATTACHMENT_BYTES {
        return Err(OpsError::Limit("encrypted payload size"));
    }
    let names = [
        Some(options.file_name.as_str()),
        Some(options.handler.as_str()),
        options.version.as_deref(),
    ];
    if names
        .iter()
        .flatten()
        .any(|name| name.is_empty() || name.len() > WRAPPER_NAME_BYTES_MAX)
    {
        return Err(invalid(
            "the payload's file name, handler and version must be 1 to 255 bytes long",
        ));
    }
    crate::pdf20::upgrade(document)?;
    // One payload per wrapper: an earlier one goes.
    let earlier: Vec<String> = embedded_files_tree(document)
        .map(|tree| read_name_tree(document, tree))
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, spec)| {
            document
                .dereference(spec)
                .as_dict()
                .is_ok_and(|spec| spec.has(b"EP"))
        })
        .map(|(key, _)| decode_text(&key))
        .collect();
    for name in earlier {
        remove_attachment(document, &name)?;
    }
    let attachment = AttachmentOptions {
        description: options.description.clone(),
        mime_type: Some("application/pdf".to_owned()),
    };
    let spec = add_file_specification(document, &options.file_name, payload, &attachment)?;
    let mut ep = Dictionary::with_capacity(3);
    ep.set("Type", Object::name("EncryptedPayload"));
    ep.set("Subtype", Object::name(options.handler.as_bytes()));
    if let Some(version) = &options.version {
        ep.set("Version", Object::name(version.as_bytes()));
    }
    let spec = document
        .get_dictionary_mut(spec)
        .map_err(|_| invalid("bad file specification"))?;
    spec.set("AFRelationship", Object::name("EncryptedPayload"));
    spec.set("EP", ep);
    // The collection is hidden and names the payload as the document to
    // open, which is what makes a file a wrapper.
    let mut collection = Dictionary::with_capacity(3);
    collection.set("Type", Object::name("Collection"));
    collection.set("View", Object::name("H"));
    collection.set(
        "D",
        Object::String(
            encode_text(&options.file_name),
            pdfc_core::StringFormat::Literal,
        ),
    );
    let catalog = catalog_id(document)?;
    document
        .get_dictionary_mut(catalog)
        .map_err(|_| invalid("the catalog is not a dictionary"))?
        .set("Collection", collection);
    Ok(())
}
