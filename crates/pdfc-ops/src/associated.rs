//! Associated files (ISO 32000-2 §14.13): embedded files tied to the
//! document, a page or another object, each with a stated relationship to
//! what it is attached to (its source, its data, an alternative form ...).
//!
//! An associated file is an ordinary file specification that the `/AF`
//! array of its target points at. It does not have to appear in the
//! document's list of attachments; [`AssociateOptions::list_as_attachment`]
//! adds it there too, which is what PDF/A-3 asks for.
//!
//! Associated files belong to PDF 2.0 and, through PDF/A-3, to PDF 1.7.
//! Nothing here checks the version: an older reader ignores the entry.

use std::collections::HashSet;

use pdfc_core::{Dictionary, Document, Object, ObjectId};

use crate::attach::{
    AttachmentInfo, AttachmentOptions, describe, list_specification, new_file_specification,
};
use crate::doc::catalog_id;
use crate::error::{OpsError, OpsResult, invalid};

/// Most associated files read from, or stored on, one target.
pub const ASSOCIATED_FILES_MAX: usize = 4_096;

/// How an associated file relates to its target (`/AFRelationship`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Relationship {
    /// The file is the original source the target was made from.
    Source,
    /// The file holds the data behind the target (a table behind a chart).
    Data,
    /// The file is another form of the target (audio for a text).
    Alternative,
    /// The file adds to the target.
    Supplement,
    /// The file is the encrypted document of an unencrypted wrapper.
    EncryptedPayload,
    /// The file holds data of the document's form.
    FormData,
    /// The file is a schema (for example an XML schema).
    Schema,
    /// No relationship is stated, or none of the others fits.
    #[default]
    Unspecified,
    /// A second-class name defined outside ISO 32000-2.
    Other(String),
}

impl Relationship {
    /// The PDF name of the relationship.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Source => "Source",
            Self::Data => "Data",
            Self::Alternative => "Alternative",
            Self::Supplement => "Supplement",
            Self::EncryptedPayload => "EncryptedPayload",
            Self::FormData => "FormData",
            Self::Schema => "Schema",
            Self::Unspecified => "Unspecified",
            Self::Other(name) => name,
        }
    }

    /// The relationship a PDF name stands for.
    #[must_use]
    pub fn from_name(name: &[u8]) -> Self {
        match name {
            b"Source" => Self::Source,
            b"Data" => Self::Data,
            b"Alternative" => Self::Alternative,
            b"Supplement" => Self::Supplement,
            b"EncryptedPayload" => Self::EncryptedPayload,
            b"FormData" => Self::FormData,
            b"Schema" => Self::Schema,
            b"Unspecified" => Self::Unspecified,
            other => Self::Other(String::from_utf8_lossy(other).into_owned()),
        }
    }
}

/// What an associated file is attached to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    /// The whole document (the catalog's `/AF`).
    Document,
    /// A page, by 0-based index.
    Page(usize),
    /// Any other dictionary or stream of the document: an annotation, a
    /// structure element, an image or form `XObject`, a document part.
    Object(ObjectId),
}

/// One associated file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssociatedFile {
    /// What the file is attached to.
    pub target: Target,
    /// How it relates to the target.
    pub relationship: Relationship,
    /// Name, description, MIME type and size of the file. `info.name` is
    /// the file name, and `info.page` is set for a page target.
    pub info: AttachmentInfo,
    /// The file specification, when it is an indirect object.
    pub specification: Option<ObjectId>,
}

/// Options for [`associate_file`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssociateOptions {
    /// How the file relates to the target.
    pub relationship: Relationship,
    /// `/Desc` of the file specification.
    pub description: Option<String>,
    /// MIME type, e.g. `text/csv`. The model of PDF 2.0 and PDF/A-3 both
    /// require one for an associated file, so `None` is written as
    /// `application/octet-stream`, the type for data of no known kind.
    pub mime_type: Option<String>,
    /// When the file was last changed, as a PDF date
    /// (`D:20261230101500+05'30'`). The model of PDF 2.0 and PDF/A-3 both
    /// require it for an associated file; this crate has no clock, so the
    /// caller supplies it. `None` leaves it out.
    pub modified: Option<String>,
    /// Also list the file among the document's attachments (the
    /// `/EmbeddedFiles` name tree), so that every reader shows it.
    pub list_as_attachment: bool,
}

fn target_id(document: &Document<'_>, target: Target) -> OpsResult<ObjectId> {
    match target {
        Target::Document => catalog_id(document),
        Target::Page(index) => document
            .page_ids()
            .get(index)
            .copied()
            .ok_or_else(|| invalid(format!("page {} is out of range", index + 1))),
        Target::Object(id) => Ok(id),
    }
}

fn dictionary_of<'s, 'a>(document: &'s Document<'a>, id: ObjectId) -> Option<&'s Dictionary<'a>> {
    match document.get_object(id).ok()? {
        Object::Dictionary(dict) => Some(dict),
        Object::Stream(stream) => Some(&stream.dict),
        _ => None,
    }
}

fn dictionary_of_mut<'s, 'a>(
    document: &'s mut Document<'a>,
    id: ObjectId,
) -> OpsResult<&'s mut Dictionary<'a>> {
    match document.get_object_mut(id) {
        Ok(Object::Dictionary(dict)) => Ok(dict),
        Ok(Object::Stream(stream)) => Ok(&mut stream.dict),
        _ => Err(invalid("the target is not a dictionary or a stream")),
    }
}

/// The entries of the `/AF` array of `dict`.
fn entries<'s, 'a>(document: &'s Document<'a>, dict: &'s Dictionary<'a>) -> &'s [Object<'a>] {
    dict.get(b"AF")
        .map(|value| document.dereference(value))
        .and_then(Object::as_array)
        .map_or(&[], Vec::as_slice)
}

fn read_target(
    document: &Document<'_>,
    target: Target,
    dict: &Dictionary<'_>,
    out: &mut Vec<AssociatedFile>,
) {
    let page = match target {
        Target::Page(index) => Some(index),
        Target::Document | Target::Object(_) => None,
    };
    for entry in entries(document, dict).iter().take(ASSOCIATED_FILES_MAX) {
        let Ok(spec) = document.dereference(entry).as_dict() else {
            continue;
        };
        let Some(mut info) = describe(document, String::new(), entry, page) else {
            continue;
        };
        info.name.clone_from(&info.file_name);
        let relationship = spec
            .get(b"AFRelationship")
            .and_then(Object::as_name)
            .map_or(Relationship::Unspecified, Relationship::from_name);
        out.push(AssociatedFile {
            target,
            relationship,
            info,
            specification: entry.as_reference().ok(),
        });
    }
}

/// The files associated with `target`, in the order of its `/AF` array.
///
/// # Errors
/// [`OpsError::Invalid`] when the target does not exist.
pub fn associated_files_of(
    document: &Document<'_>,
    target: Target,
) -> OpsResult<Vec<AssociatedFile>> {
    let id = target_id(document, target)?;
    let dict = dictionary_of(document, id)
        .ok_or_else(|| invalid("the target is not a dictionary or a stream"))?;
    let mut out = Vec::new();
    read_target(document, target, dict, &mut out);
    Ok(out)
}

/// Every associated file of the document: those of the document itself,
/// then of each page, then of every other indirect object that has an
/// `/AF` array, in object order.
///
/// Objects written directly inside another object (an annotation that is
/// not an indirect object, say) are not visited.
#[must_use]
pub fn list_associated_files(document: &Document<'_>) -> Vec<AssociatedFile> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    if let Ok(catalog) = catalog_id(document) {
        seen.insert(catalog);
        if let Some(dict) = dictionary_of(document, catalog) {
            read_target(document, Target::Document, dict, &mut out);
        }
    }
    for (index, page) in document.page_ids().into_iter().enumerate() {
        seen.insert(page);
        if let Some(dict) = dictionary_of(document, page) {
            read_target(document, Target::Page(index), dict, &mut out);
        }
    }
    for (&id, object) in &document.objects {
        if seen.contains(&id) {
            continue;
        }
        let dict = match object {
            Object::Dictionary(dict) => dict,
            Object::Stream(stream) => &stream.dict,
            _ => continue,
        };
        if dict.has(b"AF") {
            read_target(document, Target::Object(id), dict, &mut out);
        }
    }
    out
}

/// Embeds `data` under the file name `name` and associates it with
/// `target`. Returns the new file specification.
///
/// # Errors
/// [`OpsError::Invalid`] for an empty name, a relationship name that is
/// empty, a target that does not exist or is not a dictionary or stream;
/// [`OpsError::Limit`] when the target already has
/// [`ASSOCIATED_FILES_MAX`] files.
pub fn associate_file(
    document: &mut Document<'_>,
    target: Target,
    name: &str,
    data: &[u8],
    options: &AssociateOptions,
) -> OpsResult<ObjectId> {
    if options.relationship.name().is_empty() {
        return Err(invalid("the relationship name must not be empty"));
    }
    if let Some(modified) = &options.modified
        && crate::metadata::pdf_date_to_iso(modified).is_none()
    {
        return Err(invalid(
            "the modification date is not a PDF date (D:YYYYMMDDHHmmSS)",
        ));
    }
    let id = target_id(document, target)?;
    dictionary_of_mut(document, id)?;
    let mime_type = options
        .mime_type
        .clone()
        .unwrap_or_else(|| "application/octet-stream".to_owned());
    let spec = new_file_specification(
        document,
        name,
        data,
        &AttachmentOptions {
            description: options.description.clone(),
            mime_type: Some(mime_type),
        },
    )?;
    if let Some(modified) = &options.modified {
        let stream = document
            .get_dictionary(spec)
            .ok()
            .and_then(|spec| spec.get(b"EF").and_then(Object::as_dict).ok())
            .and_then(|files| files.get(b"F").and_then(Object::as_reference).ok());
        let params = stream
            .and_then(|stream| document.get_dictionary_mut(stream).ok())
            .and_then(|stream| stream.get_mut(b"Params").and_then(Object::as_dict_mut).ok());
        if let Some(params) = params {
            params.set("ModDate", Object::string_literal(modified.as_bytes()));
        }
    }
    document
        .get_dictionary_mut(spec)
        .map_err(|_| invalid("bad file specification"))?
        .set(
            "AFRelationship",
            Object::name(options.relationship.name().as_bytes()),
        );
    associate_specification(document, target, spec)?;
    if options.list_as_attachment {
        list_specification(document, name, spec)?;
    }
    Ok(spec)
}

/// Associates a file specification that is already in the document (an
/// attachment, say) with `target`. A specification without a relationship
/// is given `/AFRelationship /Unspecified`.
///
/// # Errors
/// As [`associate_file`]; also [`OpsError::Invalid`] when `specification`
/// is not a file specification dictionary.
pub fn associate_specification(
    document: &mut Document<'_>,
    target: Target,
    specification: ObjectId,
) -> OpsResult<()> {
    let spec = document
        .get_dictionary_mut(specification)
        .map_err(|_| invalid("the file specification is not a dictionary"))?;
    if !spec.has(b"EF") && !spec.has(b"F") && !spec.has(b"UF") {
        return Err(invalid("the object is not a file specification"));
    }
    spec.set("Type", Object::name("Filespec"));
    if !spec.has(b"AFRelationship") {
        spec.set("AFRelationship", Object::name("Unspecified"));
    }
    let id = target_id(document, target)?;
    let dict = dictionary_of(document, id)
        .ok_or_else(|| invalid("the target is not a dictionary or a stream"))?;
    let mut list: Vec<Object<'static>> = entries(document, dict)
        .iter()
        .map(|entry| entry.clone().into_owned())
        .collect();
    if list.contains(&Object::Reference(specification)) {
        return Ok(());
    }
    if list.len() >= ASSOCIATED_FILES_MAX {
        return Err(OpsError::Limit("associated files on one target"));
    }
    list.push(Object::Reference(specification));
    dictionary_of_mut(document, id)?.set("AF", Object::Array(list));
    Ok(())
}

/// Ends the association of the files named `name` with `target`; returns
/// how many were removed. The files themselves stay in the document: one
/// that is also listed as an attachment is still an attachment, and one
/// that nothing points at any more goes with
/// [`crate::doc::remove_unused_objects`].
///
/// # Errors
/// [`OpsError::Invalid`] when the target does not exist.
pub fn remove_association(
    document: &mut Document<'_>,
    target: Target,
    name: &str,
) -> OpsResult<usize> {
    let id = target_id(document, target)?;
    let dict = dictionary_of(document, id)
        .ok_or_else(|| invalid("the target is not a dictionary or a stream"))?;
    let before = entries(document, dict);
    let kept: Vec<Object<'static>> = before
        .iter()
        .filter(|entry| {
            describe(document, String::new(), entry, None).is_none_or(|info| info.file_name != name)
        })
        .map(|entry| (*entry).clone().into_owned())
        .collect();
    let removed = before.len() - kept.len();
    if removed == 0 {
        return Ok(0);
    }
    let dict = dictionary_of_mut(document, id)?;
    if kept.is_empty() {
        dict.remove(b"AF");
    } else {
        dict.set("AF", Object::Array(kept));
    }
    Ok(removed)
}
