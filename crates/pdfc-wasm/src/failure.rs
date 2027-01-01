//! Why a job failed, as JavaScript gets to hear it.

use std::borrow::Cow;

use crate::{STATUS_INVALID, STATUS_LIMIT, STATUS_PASSWORD, STATUS_UNSUPPORTED};

/// A status other than success, and what to tell the developer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Failure {
    status: i32,
    message: Cow<'static, str>,
}

impl Failure {
    pub(crate) fn invalid(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(STATUS_INVALID, message)
    }

    pub(crate) fn unsupported(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(STATUS_UNSUPPORTED, message)
    }

    pub(crate) fn password(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(STATUS_PASSWORD, message)
    }

    pub(crate) fn limit(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(STATUS_LIMIT, message)
    }

    /// For a PDF that is encrypted where that is of no use.
    pub(crate) fn encrypted() -> Self {
        Self::password("the PDF is encrypted: decrypt it first")
    }

    fn new(status: i32, message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    pub(crate) fn status(&self) -> i32 {
        self.status
    }

    pub(crate) fn into_message(self) -> Vec<u8> {
        self.message.into_owned().into_bytes()
    }

    /// The same failure, with the part of the request it belongs to.
    pub(crate) fn at(self, place: impl std::fmt::Display) -> Self {
        Self {
            status: self.status,
            message: format!("{place}: {}", self.message).into(),
        }
    }
}

#[cfg(any(feature = "pages", feature = "text", feature = "compress"))]
impl From<pdfc_ops::OpsError> for Failure {
    fn from(error: pdfc_ops::OpsError) -> Self {
        use pdfc_ops::OpsError as E;
        match error {
            E::Invalid(message) => Self::invalid(message),
            E::Password => Self::password("the password is wrong"),
            E::Limit(what) => Self::limit(what),
            E::Unsupported(what) => Self::unsupported(what),
            other => Self::invalid(other.to_string()),
        }
    }
}

#[cfg(any(
    feature = "pages",
    feature = "compress",
    feature = "text",
    feature = "sign"
))]
impl From<pdfc_core::Error> for Failure {
    fn from(error: pdfc_core::Error) -> Self {
        use pdfc_core::Error as E;
        match error {
            E::Unsupported(what) => Self::unsupported(what),
            E::Limit(what) => Self::limit(what),
            E::Decryption(_) => Self::encrypted(),
            other => Self::invalid(other.to_string()),
        }
    }
}
