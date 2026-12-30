//! What a document states beside its signatures: usage rights, and the
//! legal attestation of what it holds that could change how it looks.
//!
//! **Usage rights** (ISO 32000-1 §12.8.2.3) switched on features of
//! Adobe's own reader, such as saving a filled form. PDF 2.0 retired them.
//! They are read here so that a caller can tell what a file once allowed,
//! and never written.
//!
//! A **legal attestation** (ISO 32000-2 §12.8.6) goes with a
//! certification: it counts the scripts, outside files, fonts left out and
//! the like, and says in the author's words why they are there.
//!
//! ```
//! # use pdfc_core::{Dictionary, Document, Object};
//! use pdfc_sign::attest::{LegalAttestation, legal_attestation, set_legal_attestation};
//! # let mut document = Document::with_version("2.0");
//! # let catalog = document.add_object(Dictionary::from_iter([("Type", Object::name("Catalog"))]));
//! # document.trailer.set("Root", catalog);
//! let stated = LegalAttestation {
//!     counts: [("JavaScriptActions".to_owned(), 2)].into_iter().collect(),
//!     attestation: Some("The scripts add up the invoice.".to_owned()),
//!     ..LegalAttestation::default()
//! };
//! set_legal_attestation(&mut document, &stated).unwrap();
//! assert_eq!(legal_attestation(&document), Some(stated));
//! ```

use std::collections::BTreeMap;

use pdfc_core::{Dictionary, Document, Object, ObjectId, StringFormat};

use crate::SignError;

/// Most names read of one kind of right.
const RIGHTS_MAX: usize = 256;
/// Counts that PDF 2.0 retired with the features they count.
const RETIRED_COUNTS: [&str; 3] = ["ExternalOPIdicts", "MovieActions", "SoundActions"];

/// What the signature of a reader's vendor switched on in a file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsageRights {
    /// For the document as a whole, such as `FullSave`.
    pub document: Vec<String>,
    /// For annotations, such as `Create` or `Import`.
    pub annotations: Vec<String>,
    /// For the form, such as `FillIn` or `SubmitStandalone`.
    pub form: Vec<String>,
    /// For signature fields: `Modify`.
    pub signature: Vec<String>,
    /// For embedded files, such as `Create`.
    pub embedded_files: Vec<String>,
    /// What a reader shows when it opens the file.
    pub message: Option<String>,
    /// The version of the rights, such as `2.2`.
    pub version: Option<String>,
    /// Whether the rights not listed are withheld in every program
    /// (`/P`).
    pub restricted: bool,
    /// The signature dictionary that grants them, when it is an indirect
    /// object.
    pub signature_object: Option<ObjectId>,
}

/// The usage rights of a document, `None` without any.
#[must_use]
pub fn usage_rights(document: &Document<'_>) -> Option<UsageRights> {
    let permissions = document
        .catalog()
        .ok()?
        .get_deref(b"Perms", document)
        .ok()?
        .as_dict()
        .ok()?;
    // `/UR` is the name the first version had.
    let value = [&b"UR3"[..], b"UR"]
        .into_iter()
        .find_map(|key| permissions.get_optional(key))?;
    let signature = document.dereference(value).as_dict().ok()?;
    let references = signature
        .get_deref(b"Reference", document)
        .ok()?
        .as_array()
        .ok()?;
    let parameters = references.iter().take(RIGHTS_MAX).find_map(|reference| {
        let reference = document.dereference(reference).as_dict().ok()?;
        let method = reference.get_deref(b"TransformMethod", document).ok()?;
        matches!(method.as_name().ok()?, b"UR3" | b"UR").then_some(())?;
        let parameters = reference.get_deref(b"TransformParams", document).ok()?;
        parameters.as_dict().ok()
    })?;
    let names = |key: &[u8]| {
        let items = parameters.get_deref(key, document).ok();
        let items = items.and_then(|items| items.as_array().ok());
        let items = items.into_iter().flatten().take(RIGHTS_MAX);
        items
            .filter_map(|item| document.dereference(item).as_name().ok())
            .map(|name| String::from_utf8_lossy(name).into_owned())
            .collect()
    };
    let version = parameters.get_deref(b"V", document);
    let restricted = parameters.get_deref(b"P", document);
    Some(UsageRights {
        document: names(b"Document"),
        annotations: names(b"Annots"),
        form: names(b"Form"),
        signature: names(b"Signature"),
        embedded_files: names(b"EF"),
        message: text(document, parameters, b"Msg"),
        version: version
            .and_then(Object::as_name)
            .ok()
            .map(|name| String::from_utf8_lossy(name).into_owned()),
        restricted: restricted.and_then(Object::as_bool).unwrap_or(false),
        signature_object: value.as_reference().ok(),
    })
}

fn text(document: &Document<'_>, dict: &Dictionary<'_>, key: &[u8]) -> Option<String> {
    let value = dict.get_deref(key, document).ok()?.as_str().ok()?;
    Some(pdfc_encoding::pdf::decode_text_string(value).text)
}

/// The legal attestation of a document (`/Legal`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LegalAttestation {
    /// How many there are of each thing that could change how the document
    /// looks, by the standard's names: `JavaScriptActions`,
    /// `NonEmbeddedFonts`, `ExternalStreams` and so on.
    pub counts: BTreeMap<String, u32>,
    /// Whether there is content that can be switched on and off.
    pub optional_content: Option<bool>,
    /// The author's explanation.
    pub attestation: Option<String>,
}

/// The legal attestation of a document, `None` without one.
#[must_use]
pub fn legal_attestation(document: &Document<'_>) -> Option<LegalAttestation> {
    let legal = document
        .catalog()
        .ok()?
        .get_deref(b"Legal", document)
        .ok()?
        .as_dict()
        .ok()?;
    let counts = legal.iter().filter_map(|(key, value)| {
        let count = document.dereference(value).as_i64().ok()?;
        let count = u32::try_from(count).ok()?;
        Some((String::from_utf8_lossy(key).into_owned(), count))
    });
    let optional = legal.get_deref(b"OptionalContent", document);
    Some(LegalAttestation {
        counts: counts.collect(),
        optional_content: optional.and_then(Object::as_bool).ok(),
        attestation: text(document, legal, b"Attestation"),
    })
}

/// Writes the legal attestation of a document, in place of the one it has.
/// Nothing is counted: the numbers are the caller's. In a PDF 2.0 document
/// the counts of movies, sounds and OPI dictionaries are left out, because
/// the standard retired them.
///
/// # Errors
/// [`SignError::Malformed`] when the document has no catalog.
pub fn set_legal_attestation(
    document: &mut Document<'_>,
    attestation: &LegalAttestation,
) -> Result<(), SignError> {
    let retired = |name: &str| document.is_pdf20() && RETIRED_COUNTS.contains(&name);
    let mut legal = Dictionary::with_capacity(attestation.counts.len() + 2);
    for (name, count) in &attestation.counts {
        if !retired(name) {
            legal.set(name.as_str(), i64::from(*count));
        }
    }
    if let Some(optional) = attestation.optional_content {
        legal.set("OptionalContent", optional);
    }
    if let Some(words) = &attestation.attestation {
        let words = pdfc_encoding::pdf::encode_text_string(words);
        legal.set("Attestation", Object::String(words, StringFormat::Literal));
    }
    let catalog = document
        .trailer
        .get(b"Root")
        .and_then(Object::as_reference)
        .and_then(|root| document.get_dictionary_mut(root))
        .map_err(|_| SignError::Malformed("document structure"))?;
    catalog.set("Legal", legal);
    Ok(())
}
