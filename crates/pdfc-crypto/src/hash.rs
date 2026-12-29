//! One name for every hash function in this crate, chosen at run time.
//!
//! Signatures and certificates say which hash they use with an object
//! identifier, so the code that checks them cannot pick a type at compile
//! time. [`HashAlgorithm`] is that choice, and [`Hasher`] the streaming
//! state for it.

use crate::md5::Md5;
use crate::sha1::Sha1;
use crate::sha2::{Sha256, Sha384, Sha512};
use crate::sha3::{Sha3_256, Sha3_384, Sha3_512, Shake256};

/// A hash function of this crate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum HashAlgorithm {
    /// MD5: broken, for reading very old signatures only.
    Md5,
    /// SHA-1: broken, for reading old signatures only.
    Sha1,
    /// SHA-256.
    Sha256,
    /// SHA-384.
    Sha384,
    /// SHA-512.
    Sha512,
    /// SHA3-256 (ISO/TS 32001).
    Sha3_256,
    /// SHA3-384 (ISO/TS 32001).
    Sha3_384,
    /// SHA3-512 (ISO/TS 32001).
    Sha3_512,
    /// SHAKE256 with 64 bytes of output, as signatures use it
    /// (ISO/TS 32001, RFC 8702).
    Shake256,
}

impl HashAlgorithm {
    /// Length of the digest in bytes.
    #[must_use]
    pub const fn output_len(self) -> usize {
        match self {
            Self::Md5 => 16,
            Self::Sha1 => 20,
            Self::Sha256 | Self::Sha3_256 => 32,
            Self::Sha384 | Self::Sha3_384 => 48,
            Self::Sha512 | Self::Sha3_512 | Self::Shake256 => 64,
        }
    }

    /// Length in bytes of the block the function works on, which is what
    /// HMAC pads its key to.
    #[must_use]
    pub const fn block_len(self) -> usize {
        match self {
            Self::Md5 | Self::Sha1 | Self::Sha256 => 64,
            Self::Sha384 | Self::Sha512 => 128,
            Self::Sha3_256 | Self::Shake256 => 136,
            Self::Sha3_384 => 104,
            Self::Sha3_512 => 72,
        }
    }

    /// `true` for the functions with known collisions (MD5 and SHA-1). A
    /// signature that rests on one proves less than it claims.
    #[must_use]
    pub const fn is_broken(self) -> bool {
        matches!(self, Self::Md5 | Self::Sha1)
    }

    /// The digest of `data` in one call.
    ///
    /// # Examples
    ///
    /// ```
    /// use pdfc_crypto::hash::HashAlgorithm;
    /// let digest = HashAlgorithm::Sha256.digest(b"abc");
    /// assert_eq!(digest, pdfc_crypto::sha2::sha256(b"abc"));
    /// ```
    #[must_use]
    pub fn digest(self, data: &[u8]) -> Vec<u8> {
        let mut hasher = Hasher::new(self);
        hasher.update(data);
        hasher.finalize()
    }
}

/// Streaming state for a [`HashAlgorithm`].
#[derive(Clone)]
pub struct Hasher(State);

#[derive(Clone)]
enum State {
    Md5(Md5),
    Sha1(Sha1),
    Sha256(Sha256),
    Sha384(Sha384),
    Sha512(Sha512),
    Sha3_256(Sha3_256),
    Sha3_384(Sha3_384),
    Sha3_512(Sha3_512),
    Shake256(Shake256),
}

impl Hasher {
    /// A hasher for `algorithm` that has seen no input.
    #[must_use]
    pub fn new(algorithm: HashAlgorithm) -> Self {
        Self(match algorithm {
            HashAlgorithm::Md5 => State::Md5(Md5::new()),
            HashAlgorithm::Sha1 => State::Sha1(Sha1::new()),
            HashAlgorithm::Sha256 => State::Sha256(Sha256::new()),
            HashAlgorithm::Sha384 => State::Sha384(Sha384::new()),
            HashAlgorithm::Sha512 => State::Sha512(Sha512::new()),
            HashAlgorithm::Sha3_256 => State::Sha3_256(Sha3_256::new()),
            HashAlgorithm::Sha3_384 => State::Sha3_384(Sha3_384::new()),
            HashAlgorithm::Sha3_512 => State::Sha3_512(Sha3_512::new()),
            HashAlgorithm::Shake256 => State::Shake256(Shake256::new()),
        })
    }

    /// Appends `data` to the message.
    pub fn update(&mut self, data: &[u8]) {
        match &mut self.0 {
            State::Md5(h) => h.update(data),
            State::Sha1(h) => h.update(data),
            State::Sha256(h) => h.update(data),
            State::Sha384(h) => h.update(data),
            State::Sha512(h) => h.update(data),
            State::Sha3_256(h) => h.update(data),
            State::Sha3_384(h) => h.update(data),
            State::Sha3_512(h) => h.update(data),
            State::Shake256(h) => h.update(data),
        }
    }

    /// Completes the computation and returns the digest.
    #[must_use]
    pub fn finalize(self) -> Vec<u8> {
        match self.0 {
            State::Md5(h) => h.finalize().to_vec(),
            State::Sha1(h) => h.finalize().to_vec(),
            State::Sha256(h) => h.finalize().to_vec(),
            State::Sha384(h) => h.finalize().to_vec(),
            State::Sha512(h) => h.finalize().to_vec(),
            State::Sha3_256(h) => h.finalize().to_vec(),
            State::Sha3_384(h) => h.finalize().to_vec(),
            State::Sha3_512(h) => h.finalize().to_vec(),
            State::Shake256(mut h) => {
                let mut out = vec![0u8; 64];
                h.read(&mut out);
                out
            }
        }
    }
}

/// HMAC (RFC 2104) of `data` under `key`, with any hash of this crate.
///
/// # Examples
///
/// ```
/// use pdfc_crypto::hash::{HashAlgorithm, hmac};
/// // RFC 4231, test case 2.
/// let mac = hmac(HashAlgorithm::Sha256, b"Jefe", b"what do ya want for nothing?");
/// assert_eq!(
///     pdfc_crypto::to_hex(&mac),
///     "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
/// );
/// ```
#[must_use]
pub fn hmac(algorithm: HashAlgorithm, key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = Hmac::new(algorithm, key);
    mac.update(data);
    mac.finalize()
}

/// Streaming HMAC.
#[derive(Clone)]
pub struct Hmac {
    algorithm: HashAlgorithm,
    inner: Hasher,
    outer: Hasher,
}

impl Hmac {
    /// A MAC under `key` that has seen no input.
    #[must_use]
    pub fn new(algorithm: HashAlgorithm, key: &[u8]) -> Self {
        let block = algorithm.block_len();
        // A key longer than a block is replaced by its digest.
        let mut padded = if key.len() > block {
            algorithm.digest(key)
        } else {
            key.to_vec()
        };
        padded.resize(block, 0);
        let mut inner = Hasher::new(algorithm);
        let mut outer = Hasher::new(algorithm);
        let mut pad = vec![0u8; block];
        for (slot, &byte) in pad.iter_mut().zip(&padded) {
            *slot = byte ^ 0x36;
        }
        inner.update(&pad);
        for (slot, &byte) in pad.iter_mut().zip(&padded) {
            *slot = byte ^ 0x5c;
        }
        outer.update(&pad);
        crate::util::wipe(&mut padded);
        crate::util::wipe(&mut pad);
        Self {
            algorithm,
            inner,
            outer,
        }
    }

    /// Appends `data` to the message.
    pub fn update(&mut self, data: &[u8]) {
        self.inner.update(data);
    }

    /// Completes the computation and returns the MAC, as long as the
    /// hash's digest.
    #[must_use]
    pub fn finalize(mut self) -> Vec<u8> {
        let inner = self.inner.finalize();
        debug_assert_eq!(inner.len(), self.algorithm.output_len());
        self.outer.update(&inner);
        self.outer.finalize()
    }
}

/// HKDF (RFC 5869): derives `length` bytes of key material from `secret`.
///
/// Returns `None` when `length` is more than 255 digests, the most the
/// construction gives.
#[must_use]
pub fn hkdf(
    algorithm: HashAlgorithm,
    secret: &[u8],
    salt: &[u8],
    info: &[u8],
    length: usize,
) -> Option<Vec<u8>> {
    let digest_len = algorithm.output_len();
    if length > 255 * digest_len {
        return None;
    }
    let key = hmac(algorithm, salt, secret);
    let mut out = Vec::with_capacity(length);
    let mut previous: Vec<u8> = Vec::new();
    let mut counter = 1u8;
    while out.len() < length {
        let mut mac = Hmac::new(algorithm, &key);
        mac.update(&previous);
        mac.update(info);
        mac.update(&[counter]);
        previous = mac.finalize();
        let take = (length - out.len()).min(digest_len);
        out.extend_from_slice(&previous[..take]);
        counter = counter.wrapping_add(1);
    }
    Some(out)
}
