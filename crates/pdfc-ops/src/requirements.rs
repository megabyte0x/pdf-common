//! Requirements (ISO 32000-2 §12.11): what a reader has to support to
//! show the document as intended, such as 3D content, attachments or
//! signature validation. Each requirement carries a penalty; a reader
//! adds up the penalties of the requirements it cannot meet and, at 100
//! or more, should tell the user that the document will not work fully.
//!
//! PDF 1.7 has one requirement, `EnableJavaScripts`. PDF 2.0 adds the
//! others, the penalty and the version.

use pdfc_core::{Dictionary, Document, Object};

use crate::doc::catalog_id;
use crate::error::{OpsError, OpsResult, invalid};
use crate::pdf20::require_pdf20;
use crate::text::{decode_text, text_object_for};

/// Most requirements read or stored.
pub const REQUIREMENTS_MAX: usize = 1_024;
/// The penalty of a requirement that states none.
pub const PENALTY_DEFAULT: u8 = 100;

/// What a requirement asks of the reader (`/S`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RequirementKind {
    /// Scripts must be allowed to run (the one PDF 1.7 requirement).
    EnableJavaScripts,
    /// Running actions.
    Action,
    /// Filling in forms.
    AcroFormInteract,
    /// Going to destinations and following links.
    Navigation,
    /// Showing markup annotations.
    Markup,
    /// Showing 3D markup.
    Markup3D,
    /// Playing multimedia.
    Multimedia,
    /// 3D content in U3D form.
    U3D,
    /// 3D content in PRC form.
    Prc,
    /// 3D content in STEP form (ISO/TS 24064).
    Step,
    /// 3D content in glTF form (ISO/TS 32007).
    GlTf,
    /// Rich media annotations.
    RichMedia,
    /// Showing attachments.
    Attachment,
    /// Editing attachments.
    AttachmentEditing,
    /// Showing the document as a collection.
    Collection,
    /// Editing a collection.
    CollectionEditing,
    /// Validating signatures.
    DigSigValidation,
    /// Signing.
    DigSig,
    /// Honouring the permissions of a certifying signature.
    DigSigMdp,
    /// Opening the document needs decryption.
    Encryption,
    /// Two-dimensional geospatial data.
    Geospatial2D,
    /// Three-dimensional geospatial data.
    Geospatial3D,
    /// Working with document parts.
    DPartInteract,
    /// Simulating separations.
    SeparationSimulation,
    /// Page transitions.
    Transitions,
    /// Switching layers on and off.
    OcInteract,
    /// Layer states that follow zoom, language or use.
    OcAutoStates,
    /// A name that is not in ISO 32000-2.
    Other(String),
}

/// The PDF names of the requirement kinds.
const KINDS: [(&str, RequirementKind); 27] = [
    ("EnableJavaScripts", RequirementKind::EnableJavaScripts),
    ("Action", RequirementKind::Action),
    ("AcroFormInteract", RequirementKind::AcroFormInteract),
    ("Navigation", RequirementKind::Navigation),
    ("Markup", RequirementKind::Markup),
    ("3DMarkup", RequirementKind::Markup3D),
    ("Multimedia", RequirementKind::Multimedia),
    ("U3D", RequirementKind::U3D),
    ("PRC", RequirementKind::Prc),
    ("STEP", RequirementKind::Step),
    ("glTF", RequirementKind::GlTf),
    ("RichMedia", RequirementKind::RichMedia),
    ("Attachment", RequirementKind::Attachment),
    ("AttachmentEditing", RequirementKind::AttachmentEditing),
    ("Collection", RequirementKind::Collection),
    ("CollectionEditing", RequirementKind::CollectionEditing),
    ("DigSigValidation", RequirementKind::DigSigValidation),
    ("DigSig", RequirementKind::DigSig),
    ("DigSigMDP", RequirementKind::DigSigMdp),
    ("Encryption", RequirementKind::Encryption),
    ("Geospatial2D", RequirementKind::Geospatial2D),
    ("Geospatial3D", RequirementKind::Geospatial3D),
    ("DPartInteract", RequirementKind::DPartInteract),
    (
        "SeparationSimulation",
        RequirementKind::SeparationSimulation,
    ),
    ("Transitions", RequirementKind::Transitions),
    ("OCInteract", RequirementKind::OcInteract),
    ("OCAutoStates", RequirementKind::OcAutoStates),
];

impl RequirementKind {
    /// The PDF name of the requirement.
    #[must_use]
    pub fn name(&self) -> &str {
        if let Self::Other(name) = self {
            return name;
        }
        KINDS
            .iter()
            .find(|(_, kind)| kind == self)
            .map_or("", |(name, _)| name)
    }

    /// The requirement a PDF name stands for.
    #[must_use]
    pub fn from_name(name: &[u8]) -> Self {
        KINDS
            .iter()
            .find(|(known, _)| known.as_bytes() == name)
            .map_or_else(
                || Self::Other(String::from_utf8_lossy(name).into_owned()),
                |(_, kind)| kind.clone(),
            )
    }
}

/// A handler that a reader runs to check a requirement itself (`/RH`).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RequirementHandler {
    /// A document-level script, by its name in the document's script
    /// name tree. This crate never runs scripts.
    JavaScript {
        /// The script's name, if given.
        script: Option<String>,
    },
    /// The reader is to skip its own check.
    NoOp,
}

/// One requirement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Requirement {
    /// What is required.
    pub kind: RequirementKind,
    /// How badly the document is affected when the requirement is not
    /// met, 0 to 100. `None` stands for [`PENALTY_DEFAULT`].
    pub penalty: Option<u8>,
    /// The PDF version the feature must be supported at, e.g. `"2.0"`.
    /// A version given as an extension dictionary is not read.
    pub version: Option<String>,
    /// Handlers, in order.
    pub handlers: Vec<RequirementHandler>,
}

impl Requirement {
    /// A requirement with the default penalty and nothing else.
    #[must_use]
    pub fn new(kind: RequirementKind) -> Self {
        Self {
            kind,
            penalty: None,
            version: None,
            handlers: Vec::new(),
        }
    }

    /// The penalty that applies, with the default filled in.
    #[must_use]
    pub fn effective_penalty(&self) -> u8 {
        self.penalty.unwrap_or(PENALTY_DEFAULT)
    }
}

fn entries<'s, 'a>(document: &'s Document<'a>) -> &'s [Object<'a>] {
    document
        .catalog()
        .ok()
        .and_then(|catalog| catalog.get(b"Requirements").ok())
        .map(|value| document.dereference(value))
        .and_then(|value| value.as_array().ok())
        .map_or(&[], Vec::as_slice)
}

fn read_handler(document: &Document<'_>, value: &Object<'_>) -> Option<RequirementHandler> {
    let dict = document.dereference(value).as_dict().ok()?;
    match dict.get(b"S").and_then(Object::as_name).ok()? {
        b"JS" => Some(RequirementHandler::JavaScript {
            script: dict
                .get(b"Script")
                .map(|script| document.dereference(script))
                .and_then(Object::as_str)
                .ok()
                .map(decode_text),
        }),
        b"NoOp" => Some(RequirementHandler::NoOp),
        _ => None,
    }
}

/// The document's requirements, in order. Entries that are not
/// requirement dictionaries are skipped.
#[must_use]
pub fn read_requirements(document: &Document<'_>) -> Vec<Requirement> {
    let mut out = Vec::new();
    for entry in entries(document).iter().take(REQUIREMENTS_MAX) {
        let Ok(dict) = document.dereference(entry).as_dict() else {
            continue;
        };
        let Ok(kind) = dict.get(b"S").and_then(Object::as_name) else {
            continue;
        };
        let handlers = match dict.get(b"RH").map(|value| document.dereference(value)) {
            Ok(Object::Array(list)) => list
                .iter()
                .take(REQUIREMENTS_MAX)
                .filter_map(|handler| read_handler(document, handler))
                .collect(),
            Ok(single @ Object::Dictionary(_)) => {
                read_handler(document, single).into_iter().collect()
            }
            _ => Vec::new(),
        };
        out.push(Requirement {
            kind: RequirementKind::from_name(kind),
            penalty: dict
                .get(b"Penalty")
                .and_then(Object::as_i64)
                .ok()
                .and_then(|penalty| u8::try_from(penalty.clamp(0, 100)).ok()),
            version: dict
                .get(b"V")
                .and_then(Object::as_name)
                .ok()
                .map(|version| String::from_utf8_lossy(version).into_owned()),
            handlers,
        });
    }
    out
}

/// The sum of the penalties of the requirements a reader does not meet,
/// where `supported` says which kinds it does. At 100 or more, the reader
/// should tell the user that the document will not work as intended.
#[must_use]
pub fn unmet_penalty(
    requirements: &[Requirement],
    supported: impl Fn(&RequirementKind) -> bool,
) -> u32 {
    requirements
        .iter()
        .filter(|requirement| !supported(&requirement.kind))
        .map(|requirement| u32::from(requirement.effective_penalty()))
        .sum()
}

/// Adds a requirement to the document. An equal one is not added twice.
///
/// # Errors
/// [`OpsError::Unsupported`] when the document is not PDF 2.0 and the
/// requirement is anything but a bare `EnableJavaScripts`;
/// [`OpsError::Invalid`] for a penalty above 100, a version that is not
/// of the form `1.7` or `2.0`, or an empty name;
/// [`OpsError::Limit`] above [`REQUIREMENTS_MAX`].
pub fn add_requirement(document: &mut Document<'_>, requirement: &Requirement) -> OpsResult<()> {
    let plain_17 = requirement.kind == RequirementKind::EnableJavaScripts
        && requirement.penalty.is_none()
        && requirement.version.is_none();
    if !plain_17 {
        require_pdf20(document)?;
    }
    if requirement.kind.name().is_empty() {
        return Err(invalid("the requirement has no name"));
    }
    if requirement.penalty.is_some_and(|penalty| penalty > 100) {
        return Err(invalid("a penalty is at most 100"));
    }
    if let Some(version) = &requirement.version {
        let well_formed = matches!(version.as_bytes(), [major, b'.', minor]
            if major.is_ascii_digit() && minor.is_ascii_digit());
        if !well_formed {
            return Err(invalid("a version looks like 1.7 or 2.0"));
        }
    }
    if read_requirements(document).contains(requirement) {
        return Ok(());
    }
    let mut dict = Dictionary::with_capacity(5);
    dict.set("Type", Object::name("Requirement"));
    dict.set("S", Object::name(requirement.kind.name().as_bytes()));
    if let Some(penalty) = requirement.penalty {
        dict.set("Penalty", i64::from(penalty));
    }
    if let Some(version) = &requirement.version {
        dict.set("V", Object::name(version.as_bytes()));
    }
    if !requirement.handlers.is_empty() {
        let handlers = requirement
            .handlers
            .iter()
            .map(|handler| {
                let mut entry = Dictionary::with_capacity(3);
                entry.set("Type", Object::name("ReqHandler"));
                match handler {
                    RequirementHandler::JavaScript { script } => {
                        entry.set("S", Object::name("JS"));
                        if let Some(script) = script {
                            entry.set("Script", text_object_for(document, script));
                        }
                    }
                    RequirementHandler::NoOp => entry.set("S", Object::name("NoOp")),
                }
                Object::Dictionary(entry)
            })
            .collect::<Vec<_>>();
        dict.set("RH", Object::Array(handlers));
    }
    let mut list: Vec<Object<'static>> = entries(document)
        .iter()
        .map(|entry| entry.clone().into_owned())
        .collect();
    if list.len() >= REQUIREMENTS_MAX {
        return Err(OpsError::Limit("requirements"));
    }
    list.push(Object::Dictionary(dict));
    store(document, list)
}

/// Removes every requirement of `kind`; returns how many there were.
///
/// # Errors
/// [`OpsError::Invalid`] for a document without a catalog.
pub fn remove_requirements(
    document: &mut Document<'_>,
    kind: &RequirementKind,
) -> OpsResult<usize> {
    let before = entries(document);
    let kept: Vec<Object<'static>> = before
        .iter()
        .filter(|entry| {
            document
                .dereference(entry)
                .as_dict()
                .ok()
                .and_then(|dict| dict.get(b"S").and_then(Object::as_name).ok())
                .is_none_or(|name| name != kind.name().as_bytes())
        })
        .map(|entry| (*entry).clone().into_owned())
        .collect();
    let removed = before.len() - kept.len();
    if removed > 0 {
        store(document, kept)?;
    }
    Ok(removed)
}

fn store(document: &mut Document<'_>, list: Vec<Object<'static>>) -> OpsResult<()> {
    let catalog = catalog_id(document)?;
    let catalog = document
        .get_dictionary_mut(catalog)
        .map_err(|_| invalid("the catalog is not a dictionary"))?;
    if list.is_empty() {
        catalog.remove(b"Requirements");
    } else {
        catalog.set("Requirements", Object::Array(list));
    }
    Ok(())
}
