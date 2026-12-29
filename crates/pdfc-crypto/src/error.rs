//! The crate's error type.

use std::fmt;

/// Errors returned by the cipher and public-key constructors and the
/// block-mode helpers.
///
/// The hash functions cannot fail and never return this type.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CryptoError {
    /// The key has a length the algorithm does not accept: 16, 24 or 32
    /// bytes for AES, 1 to 256 bytes for RC4.
    InvalidKeyLength,
    /// The data is not a whole number of 16-byte blocks where the mode
    /// requires one, or is empty where at least one block is required.
    InvalidDataLength,
    /// The PKCS#7 padding at the end of decrypted data is malformed, which
    /// usually means a wrong key or corrupted ciphertext.
    InvalidPadding,
    /// A public key is malformed: an even RSA modulus or a bad exponent, a
    /// point that is not on its curve, or an encoding that cannot be read.
    InvalidKey,
    /// The authentication tag of AES-GCM data, or the check value of a
    /// wrapped key, does not match: a wrong key or nonce, or data that was
    /// changed.
    AuthenticationFailed,
}

impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidKeyLength => "invalid key length",
            Self::InvalidDataLength => "data length is not a valid number of cipher blocks",
            Self::InvalidPadding => "invalid PKCS#7 padding",
            Self::InvalidKey => "malformed public key",
            Self::AuthenticationFailed => "authentication check does not match",
        })
    }
}

impl std::error::Error for CryptoError {}
