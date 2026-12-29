//! Checking RSA signatures (RFC 8017): PKCS #1 v1.5 and PSS.
//!
//! Verification only. It works on public values (the key, the signature
//! and the digest of the signed data), so it does not need to run in
//! constant time, and it does not. There is no signing and no decryption
//! here: both need a private key, and with it arithmetic that leaks
//! nothing through timing, which this crate does not have.

use crate::CryptoError;
use crate::bigint::{self, Modulus};
use crate::hash::{HashAlgorithm, Hasher};
use crate::sha3::Shake256;

/// Smallest modulus accepted, in bits. 1024-bit keys are too weak to trust
/// today, but signatures made with them exist and can still be checked;
/// [`RsaPublicKey::bits`] lets the caller judge.
pub const RSA_BITS_MIN: usize = 1024;
/// Largest modulus accepted, in bits.
pub const RSA_BITS_MAX: usize = 8192;

/// How the mask of a PSS signature is generated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaskGeneration {
    /// MGF1 (RFC 8017 appendix B.2.1) over the given hash, usually the
    /// one that hashed the message.
    Mgf1(HashAlgorithm),
    /// SHAKE256 used directly (RFC 8702), for `id-RSASSA-PSS-SHAKE256`.
    Shake256,
}

/// An RSA public key.
#[derive(Clone, Debug)]
pub struct RsaPublicKey {
    modulus: Modulus,
    exponent: Vec<u64>,
    bits: usize,
}

impl RsaPublicKey {
    /// A key from its modulus and public exponent, both big-endian (leading
    /// zero bytes are ignored).
    ///
    /// # Errors
    /// [`CryptoError::InvalidKeyLength`] for a modulus outside
    /// [`RSA_BITS_MIN`]..=[`RSA_BITS_MAX`] bits; [`CryptoError::InvalidKey`]
    /// for an even modulus, or an exponent that is even, below 3 or longer
    /// than 64 bits.
    pub fn new(modulus: &[u8], exponent: &[u8]) -> Result<Self, CryptoError> {
        let significant = modulus
            .iter()
            .position(|&b| b != 0)
            .unwrap_or(modulus.len());
        let modulus = &modulus[significant..];
        let bits = modulus
            .first()
            .map_or(0, |&top| modulus.len() * 8 - top.leading_zeros() as usize);
        if !(RSA_BITS_MIN..=RSA_BITS_MAX).contains(&bits) {
            return Err(CryptoError::InvalidKeyLength);
        }
        let limbs = bigint::limbs_for_bits(bits);
        let n = bigint::from_be_bytes(modulus, limbs).ok_or(CryptoError::InvalidKeyLength)?;
        let modulus = Modulus::new(&n).ok_or(CryptoError::InvalidKey)?;
        // A 64-bit bound keeps the work of one verification small whatever
        // the key says; real exponents are 65537 or 3.
        let exponent = bigint::from_be_bytes(exponent, 1).ok_or(CryptoError::InvalidKey)?;
        if exponent[0] < 3 || exponent[0] & 1 == 0 {
            return Err(CryptoError::InvalidKey);
        }
        Ok(Self {
            modulus,
            exponent,
            bits,
        })
    }

    /// Length of the modulus in bits.
    #[must_use]
    pub const fn bits(&self) -> usize {
        self.bits
    }

    /// Length of the modulus, and of every signature, in bytes.
    #[must_use]
    pub const fn byte_len(&self) -> usize {
        self.bits.div_ceil(8)
    }

    /// The RSA public operation: `signature^e mod n` as `byte_len()` bytes.
    /// `None` when the signature has the wrong length or is not below the
    /// modulus.
    fn open(&self, signature: &[u8]) -> Option<Vec<u8>> {
        if signature.len() != self.byte_len() {
            return None;
        }
        let limbs = self.modulus.limbs();
        let s = bigint::from_be_bytes(signature, limbs)?;
        if bigint::compare(&s, self.modulus.value()) != std::cmp::Ordering::Less {
            return None;
        }
        let mut base = vec![0u64; limbs];
        self.modulus.to_montgomery(&s, &mut base);
        let mut power = vec![0u64; limbs];
        self.modulus.pow(&base, &self.exponent, &mut power);
        let mut plain = vec![0u64; limbs];
        self.modulus.from_montgomery(&power, &mut plain);
        bigint::to_be_bytes(&plain, self.byte_len())
    }

    /// Checks a PKCS #1 v1.5 signature (`RSASSA-PKCS1-v1_5`) over a message
    /// whose `hash` digest is `digest`.
    ///
    /// The expected encoding is built and compared whole, which leaves no
    /// room for the forgeries that lenient parsing of the padding allows.
    /// Both forms of the algorithm parameters are accepted, an explicit
    /// NULL and none, as RFC 8017 asks of verifiers.
    #[must_use]
    pub fn verify_pkcs1_v15(&self, hash: HashAlgorithm, digest: &[u8], signature: &[u8]) -> bool {
        if digest.len() != hash.output_len() {
            return false;
        }
        let Some(opened) = self.open(signature) else {
            return false;
        };
        let Some(prefix) = digest_info_prefix(hash) else {
            return false;
        };
        [true, false].into_iter().any(|with_null| {
            pkcs1_v15_encoding(prefix, with_null, digest, opened.len())
                .is_some_and(|expected| expected == opened)
        })
    }

    /// Checks a PSS signature (`RSASSA-PSS`) over a message whose `hash`
    /// digest is `digest`, with the given mask generation and salt length
    /// in bytes (both come from the signature's algorithm parameters).
    #[must_use]
    pub fn verify_pss(
        &self,
        hash: HashAlgorithm,
        mask: MaskGeneration,
        salt_len: usize,
        digest: &[u8],
        signature: &[u8],
    ) -> bool {
        let digest_len = hash.output_len();
        if digest.len() != digest_len {
            return false;
        }
        let Some(opened) = self.open(signature) else {
            return false;
        };
        // The encoded message has one bit less than the modulus.
        let em_bits = self.bits - 1;
        let em_len = em_bits.div_ceil(8);
        let em = match opened.len() - em_len {
            0 => &opened[..],
            1 if opened[0] == 0 => &opened[1..],
            _ => return false,
        };
        let Some(db_len) = em_len.checked_sub(digest_len + 1) else {
            return false;
        };
        if db_len < salt_len + 1 || em[em_len - 1] != 0xbc {
            return false;
        }
        let (masked_db, rest) = em.split_at(db_len);
        let h = &rest[..digest_len];
        let unused_bits = 8 * em_len - em_bits;
        let top_mask = 0xffu8.checked_shr(unused_bits as u32).unwrap_or(0);
        if masked_db[0] & !top_mask != 0 {
            return false;
        }
        let mut db = vec![0u8; db_len];
        match mask {
            MaskGeneration::Mgf1(mask_hash) => mgf1(mask_hash, h, &mut db),
            MaskGeneration::Shake256 => {
                let mut xof = Shake256::new();
                xof.update(h);
                xof.read(&mut db);
            }
        }
        for (byte, &masked) in db.iter_mut().zip(masked_db) {
            *byte ^= masked;
        }
        db[0] &= top_mask;
        let (padding, salt) = db.split_at(db_len - salt_len);
        let Some((&one, zeros)) = padding.split_last() else {
            return false;
        };
        if one != 1 || zeros.iter().any(|&b| b != 0) {
            return false;
        }
        let mut hasher = Hasher::new(hash);
        hasher.update(&[0u8; 8]);
        hasher.update(digest);
        hasher.update(salt);
        hasher.finalize() == h
    }
}

/// MGF1: fills `out` with `Hash(seed || counter)` for counter 0, 1, ...
fn mgf1(hash: HashAlgorithm, seed: &[u8], out: &mut [u8]) {
    for (counter, chunk) in out.chunks_mut(hash.output_len()).enumerate() {
        let mut hasher = Hasher::new(hash);
        hasher.update(seed);
        hasher.update(&(counter as u32).to_be_bytes());
        chunk.copy_from_slice(&hasher.finalize()[..chunk.len()]);
    }
}

/// The object identifier of `hash`, DER-encoded without tag and length, as
/// `DigestInfo` names it. `None` for functions PKCS #1 v1.5 has no
/// identifier for.
fn digest_info_prefix(hash: HashAlgorithm) -> Option<&'static [u8]> {
    Some(match hash {
        HashAlgorithm::Md5 => &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x02, 0x05],
        HashAlgorithm::Sha1 => &[0x2b, 0x0e, 0x03, 0x02, 0x1a],
        HashAlgorithm::Sha256 => &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01],
        HashAlgorithm::Sha384 => &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02],
        HashAlgorithm::Sha512 => &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03],
        HashAlgorithm::Sha3_256 => &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x08],
        HashAlgorithm::Sha3_384 => &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x09],
        HashAlgorithm::Sha3_512 => &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x0a],
        HashAlgorithm::Shake256 => return None,
    })
}

/// `0x00 0x01 FF..FF 0x00 DigestInfo` of exactly `len` bytes, or `None`
/// when the modulus is too short for it (at least eight `FF` bytes).
fn pkcs1_v15_encoding(oid: &[u8], with_null: bool, digest: &[u8], len: usize) -> Option<Vec<u8>> {
    // DigestInfo ::= SEQUENCE { SEQUENCE { OID, NULL? }, OCTET STRING }.
    // Every length here is below 128, so each takes one byte.
    let parameters: &[u8] = if with_null { &[0x05, 0x00] } else { &[] };
    let algorithm_len = 2 + oid.len() + parameters.len();
    let info_len = 2 + algorithm_len + 2 + digest.len();
    debug_assert!(info_len < 128);
    let total = 2 + info_len;
    let padding = len.checked_sub(total + 3)?;
    if padding < 8 {
        return None;
    }
    let mut out = Vec::with_capacity(len);
    out.extend_from_slice(&[0x00, 0x01]);
    out.resize(2 + padding, 0xff);
    out.push(0x00);
    out.extend_from_slice(&[0x30, info_len as u8, 0x30, algorithm_len as u8]);
    out.extend_from_slice(&[0x06, oid.len() as u8]);
    out.extend_from_slice(oid);
    out.extend_from_slice(parameters);
    out.extend_from_slice(&[0x04, digest.len() as u8]);
    out.extend_from_slice(digest);
    debug_assert_eq!(out.len(), len);
    Some(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn key_limits() {
        let odd = |bytes: usize| {
            let mut n = vec![0xff; bytes];
            n[bytes - 1] = 0x01;
            n
        };
        assert_eq!(
            RsaPublicKey::new(&odd(64), &[1, 0, 1]).err(),
            Some(CryptoError::InvalidKeyLength)
        );
        assert_eq!(
            RsaPublicKey::new(&odd(1025), &[1, 0, 1]).err(),
            Some(CryptoError::InvalidKeyLength)
        );
        let mut even = odd(256);
        even[255] = 0x02;
        assert_eq!(
            RsaPublicKey::new(&even, &[1, 0, 1]).err(),
            Some(CryptoError::InvalidKey)
        );
        for exponent in [&[1u8][..], &[4], &[0], &[1, 0, 0, 0, 0, 0, 0, 0, 1]] {
            assert_eq!(
                RsaPublicKey::new(&odd(256), exponent).err(),
                Some(CryptoError::InvalidKey)
            );
        }
        let key = RsaPublicKey::new(&odd(256), &[0, 0, 1, 0, 1]).unwrap();
        assert_eq!((key.bits(), key.byte_len()), (2048, 256));
        // Wrong lengths and out-of-range signatures are simply not valid.
        assert!(!key.verify_pkcs1_v15(HashAlgorithm::Sha256, &[0; 32], &[0; 255]));
        assert!(!key.verify_pkcs1_v15(HashAlgorithm::Sha256, &[0; 32], &[0xff; 256]));
        assert!(!key.verify_pkcs1_v15(HashAlgorithm::Sha256, &[0; 31], &[1; 256]));
    }
}
