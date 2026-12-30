//! Checks a PDF against the object model of PDF 2.0.
//!
//! The model is the [Arlington PDF Model] of the PDF Association: every
//! object PDF defines, with its keys, their types, the version that
//! introduced or retired each, whether a key is required, the values it may
//! take and the objects it may point to. [`check`] walks a loaded document
//! from its trailer, decides for each object which definition it is, and
//! reports where the file and the model disagree.
//!
//! ```
//! use pdfc_check::{Options, check};
//! use pdfc_core::{Dictionary, Document, Object};
//!
//! let mut doc = Document::with_version("2.0");
//! let pages = doc.add_object(Dictionary::from_iter([
//!     ("Type", Object::name("Pages")),
//!     ("Kids", Object::Array(Vec::new())),
//!     ("Count", Object::Integer(0)),
//! ]));
//! // The catalog has no /Type, which the model requires.
//! let catalog = doc.add_object(Dictionary::from_iter([("Pages", Object::Reference(pages))]));
//! doc.trailer.set("Root", catalog);
//! doc.trailer.set("Size", 3);
//!
//! let report = check(&doc, &Options::default());
//! assert!(!report.conforms());
//! assert!(report.findings.iter().any(|finding| finding.key == "Type"));
//! ```
//!
//! # What a clean report means
//!
//! The model describes objects: dictionaries, arrays and the dictionaries of
//! streams. A clean report says every object reached from the trailer has
//! the keys, types and values the model asks for. It says nothing about the
//! bytes of the file (the cross-reference table, the syntax), about what is
//! inside a stream (page content, fonts, images, metadata), or about rules
//! the model states in words only. Objects nothing points to are not looked
//! at. A rule the checker cannot decide is counted in
//! [`Report::rules_undecided`] and never reported as broken.
//!
//! Decrypt an encrypted document before checking it. While it is still
//! encrypted its strings are not looked at and part of it may be out of
//! reach; [`Report::still_encrypted`] says so, and such a report never
//! [conforms](Report::conforms).
//!
//! [Arlington PDF Model]: https://github.com/pdf-association/arlington-pdf-model

mod check;
mod expr;
mod model;

use pdfc_core::{Document, ObjectId};

/// How serious a finding is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// The file breaks the model.
    Error,
    /// The file uses something its version does not have, or no longer has.
    Warning,
    /// Worth knowing, and allowed: a private key, a key from an extension.
    Note,
}

/// What a finding is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// A required key is missing.
    MissingKey,
    /// A value has a type the key does not allow.
    WrongType,
    /// A value is not one the key allows.
    ValueNotAllowed,
    /// A value that must be an indirect reference is written in place.
    MustBeIndirect,
    /// A value that must be written in place is an indirect reference.
    MustBeDirect,
    /// A rule the model states for the key does not hold.
    RuleBroken,
    /// An object fits none of the definitions its key allows.
    NoDefinitionFits,
    /// A key, a type or a value is deprecated in the version of the file.
    Deprecated,
    /// A key, a type or a value needs a later version than the file has.
    NewerThanFile,
    /// A key, a type or a value comes from an extension the file does not
    /// declare.
    FromExtension,
    /// A key the model does not list for the object.
    NotInModel,
}

impl Kind {
    /// Every kind, in the order of [`Report::counts`].
    pub const ALL: [Self; 11] = [
        Self::MissingKey,
        Self::WrongType,
        Self::ValueNotAllowed,
        Self::MustBeIndirect,
        Self::MustBeDirect,
        Self::RuleBroken,
        Self::NoDefinitionFits,
        Self::Deprecated,
        Self::NewerThanFile,
        Self::FromExtension,
        Self::NotInModel,
    ];

    /// How serious a finding of this kind is.
    #[must_use]
    pub const fn severity(self) -> Severity {
        match self {
            Self::MissingKey
            | Self::WrongType
            | Self::ValueNotAllowed
            | Self::MustBeIndirect
            | Self::MustBeDirect
            | Self::RuleBroken => Severity::Error,
            Self::NoDefinitionFits | Self::Deprecated | Self::NewerThanFile => Severity::Warning,
            Self::FromExtension | Self::NotInModel => Severity::Note,
        }
    }

    /// A short label, such as `missing key`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::MissingKey => "missing key",
            Self::WrongType => "wrong type",
            Self::ValueNotAllowed => "value not allowed",
            Self::MustBeIndirect => "must be indirect",
            Self::MustBeDirect => "must be direct",
            Self::RuleBroken => "rule broken",
            Self::NoDefinitionFits => "no definition fits",
            Self::Deprecated => "deprecated",
            Self::NewerThanFile => "newer than the file",
            Self::FromExtension => "from an extension",
            Self::NotInModel => "not in the model",
        }
    }

    const fn index(self) -> usize {
        self as usize
    }
}

/// One place where the file and the model disagree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    /// What it is about.
    pub kind: Kind,
    /// The indirect object the place is in, when it is in one.
    pub object: Option<ObjectId>,
    /// The way from the trailer to the object, such as
    /// `trailer/Root/Pages/Kids/0`. A long way keeps its last steps.
    pub path: String,
    /// The definition of the model the object was checked as, such as
    /// `PageObject`.
    pub definition: &'static str,
    /// The key, or the position in an array.
    pub key: String,
    /// What is wrong, in a sentence.
    pub message: String,
}

impl std::fmt::Display for Finding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}: {}/{} ({}",
            self.kind.label(),
            self.path,
            self.key,
            self.definition
        )?;
        if let Some((number, generation)) = self.object {
            write!(f, ", object {number} {generation}")?;
        }
        write!(f, "): {}", self.message)
    }
}

/// Limits and choices for [`check`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// The version to check the file as, `(major, minor)`. `None` takes the
    /// version the file declares. [`Options::pdf20`] sets `(2, 0)`.
    pub version: Option<(u8, u8)>,
    /// How many findings to keep. More are counted and not kept.
    pub findings_max: usize,
    /// How many objects to look at before stopping.
    pub objects_max: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            version: None,
            findings_max: 1000,
            objects_max: 4 << 20,
        }
    }
}

impl Options {
    /// Checks the file as PDF 2.0, whatever it declares.
    #[must_use]
    pub fn pdf20() -> Self {
        Self {
            version: Some((2, 0)),
            ..Self::default()
        }
    }
}

/// What [`check`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// The version the file was checked as.
    pub version: (u8, u8),
    /// Dictionaries, arrays and stream dictionaries looked at.
    pub objects_checked: usize,
    /// Keys and array positions compared with the model.
    pub keys_checked: usize,
    /// Rules of the model the checker could not decide for this file. They
    /// are never reported as broken.
    pub rules_undecided: usize,
    /// The findings, in the order they were met, at most
    /// [`Options::findings_max`].
    pub findings: Vec<Finding>,
    /// How many findings there are of each kind, in the order of
    /// [`Kind::ALL`], including the ones not kept.
    pub counts: [usize; 11],
    /// `true` when [`Options::objects_max`] stopped the walk early.
    pub stopped_early: bool,
    /// `true` when the document was still encrypted. Its strings were not
    /// looked at, and objects kept in encrypted object streams could not be
    /// reached, so keys may be reported missing that are there.
    pub still_encrypted: bool,
}

impl Report {
    /// How many findings of `kind` there are.
    #[must_use]
    pub const fn count(&self, kind: Kind) -> usize {
        self.counts[kind.index()]
    }

    /// How many findings of `severity` there are.
    #[must_use]
    pub fn count_of(&self, severity: Severity) -> usize {
        Kind::ALL
            .iter()
            .filter(|kind| kind.severity() == severity)
            .map(|kind| self.count(*kind))
            .sum()
    }

    /// `true` when the whole document was looked at and no error was found.
    /// Warnings and notes do not count. Always `false` for a walk that was
    /// stopped early and for a document that was still encrypted.
    #[must_use]
    pub fn conforms(&self) -> bool {
        !self.stopped_early && !self.still_encrypted && self.count_of(Severity::Error) == 0
    }
}

/// How many objects and keys the model holds.
#[must_use]
pub fn model_size() -> (usize, usize) {
    let model = model::model();
    (
        model.objects.len(),
        model.objects.iter().map(|object| object.keys.len()).sum(),
    )
}

/// Checks `document` against the model.
///
/// The document is only read. Checking the same document twice gives the
/// same report.
#[must_use]
pub fn check(document: &Document<'_>, options: &Options) -> Report {
    check::run(document, options)
}
