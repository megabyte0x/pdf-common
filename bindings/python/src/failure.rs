//! How a failed Rust call becomes a Python exception.
//!
//! Every operation runs through [`run`]: it lets other Python threads work
//! meanwhile and stops a panic, so that nothing unwinds into Python.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use pdfc_ocr::OcrError;
use pdfc_ops::OpsError;
use pdfc_ops::merge::MergeError;
use pyo3::create_exception;
use pyo3::exceptions::{PyException, PyIndexError, PyOSError, PyValueError};
use pyo3::prelude::*;

create_exception!(
    pdfc,
    PdfcError,
    PyException,
    "Base class of everything that can go wrong with a file."
);
create_exception!(
    pdfc,
    InvalidFileError,
    PdfcError,
    "The input is damaged, or is not the kind of file it should be."
);
create_exception!(
    pdfc,
    PasswordError,
    PdfcError,
    "The PDF needs a password, or the password is wrong."
);
create_exception!(
    pdfc,
    UnsupportedError,
    PdfcError,
    "The input is fine, but uses something pdfc can't handle here."
);
create_exception!(
    pdfc,
    SignedError,
    UnsupportedError,
    "The PDF is digitally signed, and the operation would break the signature."
);
create_exception!(
    pdfc,
    LimitError,
    PdfcError,
    "The input needs more memory or work than pdfc allows."
);
create_exception!(
    pdfc,
    InternalError,
    PdfcError,
    "A bug in pdfc. Please report it, with the file if you can share it."
);

/// What the crates say about a signed input they refuse.
const SIGNED_OPS: &str = "signed PDF";
const SIGNED_MERGE: &str = "signed PDFs are merged only when their signatures may be removed";

/// Why an operation failed. Made without the GIL, turned into an exception
/// with it.
#[derive(Debug)]
pub(crate) enum Failure {
    /// `InvalidFileError`.
    Invalid(String),
    /// `PasswordError`.
    Password(&'static str),
    /// `UnsupportedError`.
    Unsupported(String),
    /// `SignedError`.
    Signed(String),
    /// `LimitError`.
    Limit(String),
    /// `ValueError`: the caller's arguments.
    Value(String),
    /// `IndexError`: a page that isn't there.
    Index(String),
    /// `OSError`, or the subclass that fits.
    Io {
        /// What the system said.
        error: std::io::Error,
        /// The file it was about.
        path: Option<String>,
    },
    /// `InternalError`.
    Internal(String),
}

/// The result of an operation.
pub(crate) type Outcome<T> = Result<T, Failure>;

impl Failure {
    /// An error of the file system at `path`.
    pub(crate) fn io(error: std::io::Error, path: &Path) -> Self {
        Self::Io {
            error,
            path: Some(path.display().to_string()),
        }
    }

    /// The refusal of a signed document.
    pub(crate) fn signed() -> Self {
        Self::Signed(
            "the PDF is signed, and this would break the signature; call \
             remove_signatures() first if that is what you want"
                .to_owned(),
        )
    }

    /// Names the way out for a page that can't become PDF/A as it is.
    pub(crate) fn or_rasterize(self) -> Self {
        match self {
            Self::Unsupported(what) => Self::Unsupported(format!(
                "{what}; rasterize_dpi=150 makes pictures of the pages instead"
            )),
            other => other,
        }
    }

    /// Names the input of a merge that the failure is about, from 0 as in
    /// Python.
    pub(crate) fn at_input(self, input: usize) -> Self {
        match self {
            Self::Invalid(what) => Self::Invalid(format!("input {input}: {what}")),
            Self::Unsupported(what) => Self::Unsupported(format!("input {input}: {what}")),
            Self::Signed(_) => Self::Signed(format!(
                "input {input} is signed, and merging breaks the signature; pass \
                 remove_signatures=True to merge it without"
            )),
            other => other,
        }
    }
}

impl From<Failure> for PyErr {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Invalid(what) => InvalidFileError::new_err(what),
            Failure::Password(what) => PasswordError::new_err(what),
            Failure::Unsupported(what) => UnsupportedError::new_err(what),
            Failure::Signed(what) => SignedError::new_err(what),
            Failure::Limit(what) => LimitError::new_err(format!("limit exceeded: {what}")),
            Failure::Value(what) => PyValueError::new_err(what),
            Failure::Index(what) => PyIndexError::new_err(what),
            Failure::Io { error, path } => io_error(error, path),
            Failure::Internal(what) => InternalError::new_err(what),
        }
    }
}

/// `OSError` picks the right subclass (`FileNotFoundError`, ...) from the
/// error number, and keeps the file name.
fn io_error(error: std::io::Error, path: Option<String>) -> PyErr {
    let Some(code) = error.raw_os_error() else {
        return error.into();
    };
    let text = error.to_string();
    // "No such file or directory (os error 2)": Python prints the number.
    let text = text
        .rsplit_once(" (os error")
        .map_or(text.as_str(), |(before, _)| before)
        .to_owned();
    if cfg!(windows) {
        // The fourth argument is the Windows error, from which Python works
        // out the first.
        return PyOSError::new_err((0, text, path, code));
    }
    match path {
        Some(path) => PyOSError::new_err((code, text, path)),
        None => PyOSError::new_err((code, text)),
    }
}

impl From<pdfc_core::Error> for Failure {
    fn from(error: pdfc_core::Error) -> Self {
        use pdfc_core::Error;
        match error {
            Error::Unsupported(what) => Self::Unsupported(what.to_owned()),
            Error::Limit(what) => Self::Limit(what.to_owned()),
            Error::Decryption(what) => Self::Invalid(format!("damaged encryption: {what}")),
            other => Self::Invalid(other.to_string()),
        }
    }
}

impl From<OpsError> for Failure {
    fn from(error: OpsError) -> Self {
        match error {
            OpsError::Unsupported(SIGNED_OPS) => Self::signed(),
            OpsError::Unsupported(what) => Self::Unsupported(what.to_owned()),
            OpsError::Limit(what) => Self::Limit(what.to_owned()),
            OpsError::Password => Self::Password("incorrect password"),
            OpsError::Invalid(what) => Self::Invalid(what),
            other => Self::Invalid(other.to_string()),
        }
    }
}

impl From<MergeError> for Failure {
    fn from(error: MergeError) -> Self {
        match error {
            MergeError::Unsupported(SIGNED_MERGE | SIGNED_OPS) => Self::signed(),
            MergeError::Unsupported(what) => Self::Unsupported(what.to_owned()),
            MergeError::Invalid(what) => Self::Invalid(what),
        }
    }
}

impl From<pdfc_view::Error> for Failure {
    fn from(error: pdfc_view::Error) -> Self {
        use pdfc_view::Error;
        match error {
            Error::Password => Self::Password("the PDF needs a password"),
            Error::Limit(what) => Self::Limit(what.to_owned()),
            other => Self::Invalid(other.to_string()),
        }
    }
}

impl From<OcrError> for Failure {
    fn from(error: OcrError) -> Self {
        match error {
            OcrError::Unsupported(_) => Self::Unsupported(error.to_string()),
            OcrError::LimitExceeded { .. } => Self::Limit(error.to_string()),
            other => Self::Invalid(other.to_string()),
        }
    }
}

/// Runs `work` without the GIL. A panic in it becomes `InternalError`.
pub(crate) fn run<T: Send>(
    py: Python<'_>,
    work: impl FnOnce() -> Outcome<T> + Send,
) -> PyResult<T> {
    // What a panic leaves behind is never looked at again: results are
    // dropped, and a document that was being changed has a poisoned lock.
    let outcome = py.detach(|| catch_unwind(AssertUnwindSafe(work)));
    match outcome {
        Ok(result) => result.map_err(PyErr::from),
        Err(panic) => Err(Failure::Internal(panic_text(&*panic)).into()),
    }
}

fn panic_text(panic: &(dyn Any + Send)) -> String {
    let what = panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown panic");
    format!("internal error in pdfc: {what}")
}

/// The failure for a document whose lock a panic poisoned.
pub(crate) fn poisoned() -> Failure {
    Failure::Internal("an earlier internal error left this document unusable".to_owned())
}

/// Adds the exceptions to the module.
pub(crate) fn register(module: &Bound<'_, PyModule>) -> PyResult<()> {
    let py = module.py();
    module.add("PdfcError", py.get_type::<PdfcError>())?;
    module.add("InvalidFileError", py.get_type::<InvalidFileError>())?;
    module.add("PasswordError", py.get_type::<PasswordError>())?;
    module.add("UnsupportedError", py.get_type::<UnsupportedError>())?;
    module.add("SignedError", py.get_type::<SignedError>())?;
    module.add("LimitError", py.get_type::<LimitError>())?;
    module.add("InternalError", py.get_type::<InternalError>())
}
