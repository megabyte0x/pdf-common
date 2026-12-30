//! The file a function of this crate works on, with the password that
//! opens it.

use pdfc_core::{Document, Error, Integrity, LoadOptions};

use crate::SignError;

/// The bytes of a PDF and the password that opens it. Functions that take
/// one also take the bytes alone, for a file that is not encrypted or that
/// opens without a password.
///
/// The password is the user's or the owner's. What the user password
/// allows (`Document::decryption`) is for the caller to respect.
///
/// ```no_run
/// use pdfc_sign::PdfFile;
/// use pdfc_sign::signing::{SigningOptions, prepare};
/// let bytes = std::fs::read("encrypted.pdf").unwrap();
/// let file = PdfFile { bytes: &bytes, password: b"open sesame" };
/// let prepared = prepare(file, &SigningOptions::default(), false).unwrap();
/// ```
#[derive(Clone, Copy)]
pub struct PdfFile<'a> {
    /// The file.
    pub bytes: &'a [u8],
    /// The user or the owner password; empty when none is needed.
    pub password: &'a [u8],
}

impl std::fmt::Debug for PdfFile<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the password.
        f.debug_struct("PdfFile")
            .field("bytes", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

impl<'a> From<&'a [u8]> for PdfFile<'a> {
    fn from(bytes: &'a [u8]) -> Self {
        let password = &[];
        Self { bytes, password }
    }
}

impl<'a> From<&'a Vec<u8>> for PdfFile<'a> {
    fn from(bytes: &'a Vec<u8>) -> Self {
        bytes.as_slice().into()
    }
}

impl<'a, const N: usize> From<&'a [u8; N]> for PdfFile<'a> {
    fn from(bytes: &'a [u8; N]) -> Self {
        bytes.as_slice().into()
    }
}

impl<'a> PdfFile<'a> {
    /// The same file as it was when it was `len` bytes long.
    pub(crate) fn revision(self, len: u64) -> Option<Self> {
        let bytes = self.bytes.get(..usize::try_from(len).ok()?)?;
        Some(Self { bytes, ..self })
    }

    /// The document, decrypted.
    pub(crate) fn load(self) -> Result<Document<'a>, SignError> {
        let malformed = SignError::Malformed("PDF that does not load");
        let options = LoadOptions {
            password: self.password.to_vec(),
            ..LoadOptions::default()
        };
        let mut document = Document::load_with(self.bytes, &options).map_err(|_| malformed)?;
        // Still encrypted: the password did not open it. This says why.
        document
            .decrypt(self.password)
            .map_err(|error| match error {
                Error::Decryption(_) => SignError::Password,
                Error::Unsupported(what) => SignError::Unsupported(what),
                _ => malformed,
            })?;
        Ok(document)
    }

    /// The file with the changes of `document` appended.
    pub(crate) fn append(self, document: &Document<'_>) -> Result<Vec<u8>, SignError> {
        document
            .save_incremental_with_password(self.bytes, self.password)
            .map_err(|error| match error {
                Error::Unsupported(what) => SignError::Unsupported(what),
                _ => SignError::Malformed("PDF that does not load"),
            })
    }

    /// Refuses a file whose integrity code (ISO/TS 32004) a signature
    /// would break: signature and code would each have to cover the other.
    pub(crate) fn refuse_code(self, document: &Document<'_>) -> Result<(), SignError> {
        if document.integrity(self.bytes) == Integrity::NotProtected {
            Ok(())
        } else {
            Err(SignError::Unsupported(
                "signature in a file with an integrity code",
            ))
        }
    }
}
