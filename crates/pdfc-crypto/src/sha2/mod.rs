//! The SHA-2 hash functions SHA-256, SHA-384 and SHA-512 (FIPS 180-4).
//!
//! PDF 2.0 (ISO 32000-2 §7.6.4.3.4, revision 6 of the standard security
//! handler) derives file keys with an iterated mix of all three.

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
mod arm;
mod sha256;
#[cfg(target_arch = "x86_64")]
mod sha256_ni;
mod sha512;
#[cfg(all(target_arch = "x86_64", pdfc_avx512))]
#[clippy::msrv = "1.89"]
mod sha512_avx512;
#[cfg(test)]
mod tests;

pub use sha256::Sha256;
pub use sha512::{Sha384, Sha512};

/// The SHA-256 digest of `data` in one call.
///
/// # Examples
///
/// ```
/// let digest = pdfc_crypto::sha2::sha256(b"abc");
/// assert_eq!(
///     pdfc_crypto::to_hex(&digest),
///     "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
/// );
/// ```
#[must_use]
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize()
}

/// The SHA-384 digest of `data` in one call.
#[must_use]
pub fn sha384(data: &[u8]) -> [u8; 48] {
    let mut hasher = Sha384::new();
    hasher.update(data);
    hasher.finalize()
}

/// The SHA-512 digest of `data` in one call.
#[must_use]
pub fn sha512(data: &[u8]) -> [u8; 64] {
    let mut hasher = Sha512::new();
    hasher.update(data);
    hasher.finalize()
}
