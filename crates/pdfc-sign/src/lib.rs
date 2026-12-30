//! Digital signatures of PDFs: checking the certificates (X.509),
//! signature containers (CMS, as PKCS #7 and `CAdES` use it) and
//! timestamps (RFC 3161) that a signed PDF carries, and signing through a
//! signer the caller supplies. Written from the public specifications on
//! top of `pdfc-crypto`.
//!
//! The crate holds no private keys and makes no signature itself: to sign
//! it prepares the file and the bytes to be signed, and wraps the
//! signature the caller's signer returns. It ships no list of trusted
//! roots: the caller says which certificates it trusts. It opens no
//! network connection.
//!
//! ```
//! use pdfc_sign::SignError;
//! use pdfc_sign::cms::SignedData;
//!
//! // Not a signature container at all.
//! assert_eq!(SignedData::parse(b"not DER").unwrap_err(), SignError::Der);
//! ```
//!
//! # Modules
//!
//! | Module | What it reads | Specification |
//! |---|---|---|
//! | [`der`] | ASN.1 in DER, with BER's indefinite lengths | X.690 |
//! | [`x509`] | Certificates | RFC 5280 |
//! | [`cms`] | `SignedData` containers and their signers | RFC 5652, RFC 5035 |
//! | [`tsp`] | Timestamp tokens | RFC 3161 |
//! | [`chain`] | The path from a signer to a trusted certificate | RFC 5280 §6 |
//! | [`revocation`] | Revocation lists and OCSP responses | RFC 5280 §5, RFC 6960 |
//! | [`algorithm`] | Algorithm identifiers and public keys | RFC 4055, 5480, 8410, 8702 |
//! | [`pdf`] | The signatures of a PDF and what each covers | ISO 32000-2 §12.8, `PAdES` |
//! | [`changes`] | What was changed in a file after a signature | ISO 32000-2 §12.8.2.2 |
//! | [`encode`] | Writes DER, the signature container and timestamp requests | X.690, RFC 5652, RFC 3161 |
//! | [`signing`] | Signs a PDF, timestamps it, adds validation data | ISO 32000-2 §12.8, `PAdES` |
//! | [`field`] | Signature fields: what they lock and ask of the signer | ISO 32000-2 §12.7.5.5 |
//! | [`attest`] | Usage rights and legal attestations | ISO 32000-2 §12.8.6 |
//! | [`visible`] | What a signature shows on a page | ISO 32000-2 §12.7.5.5 |
//!
//! # What is not checked
//!
//! Name constraints, policy constraints and policy mappings are not
//! processed: a path through a certificate that marks one of them critical
//! is refused ([`chain::ChainError::UnhandledCriticalExtension`]).
//! Nothing is fetched from a network: revocation information comes from
//! the file or from the caller.
//!
//! # Limits
//!
//! Input is untrusted. Nesting, certificates per container, signers,
//! attributes, path length and the number of paths tried are bounded by the
//! `*_MAX` constants of the modules; nothing here panics on malformed
//! input.

pub mod algorithm;
pub mod attest;
pub mod chain;
pub mod changes;
pub mod cms;
pub mod der;
pub mod encode;
pub mod field;
mod file;
pub mod oid;
pub mod pdf;
pub mod revocation;
pub mod signing;
pub mod tsp;
pub mod visible;
pub mod x509;

pub use file::PdfFile;

/// Why something could not be read, or what a check found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SignError {
    /// The bytes are not well-formed ASN.1, or not the structure expected.
    Der,
    /// Well-formed, but against a rule of the format; the text says which.
    Malformed(&'static str),
    /// An algorithm or a feature that this crate does not support.
    Unsupported(&'static str),
    /// More of something than this crate reads.
    TooLarge(&'static str),
    /// The content is not what was signed: its hash differs from the one
    /// the signer signed.
    DigestMismatch,
    /// The signature does not hold for the signer's key.
    SignatureInvalid,
    /// The container does not hold the certificate its signer names.
    SignerCertificateMissing,
    /// The signer's certificate is not the one the signature commits to
    /// (the ESS signing certificate attribute).
    SigningCertificateMismatch,
    /// The signature field asks for something that the signature would not
    /// keep to; the text says what (see [`field::SeedValues`]).
    SeedValue(&'static str),
    /// The file is encrypted and the password given does not open it.
    Password,
}

impl std::fmt::Display for SignError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Der => f.write_str("malformed ASN.1"),
            Self::Malformed(what) => write!(f, "malformed: {what}"),
            Self::Unsupported(what) => write!(f, "unsupported: {what}"),
            Self::TooLarge(what) => write!(f, "too many {what}"),
            Self::DigestMismatch => f.write_str("the content is not what was signed"),
            Self::SignatureInvalid => f.write_str("the signature does not hold"),
            Self::SignerCertificateMissing => f.write_str("the signer's certificate is missing"),
            Self::SigningCertificateMismatch => {
                f.write_str("the signer's certificate is not the one the signature names")
            }
            Self::Password => f.write_str("the password does not open the file"),
            Self::SeedValue(what) => write!(f, "the signature field restricts {what}"),
        }
    }
}

impl std::error::Error for SignError {}
