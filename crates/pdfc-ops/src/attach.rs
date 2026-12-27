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

fn describe(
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
    let spec = document.add_object(spec);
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
