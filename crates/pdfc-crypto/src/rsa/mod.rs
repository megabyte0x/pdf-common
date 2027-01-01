//! RSA with a public key (RFC 8017): checking signatures, PKCS #1 v1.5 and
//! PSS, and encrypting a short key for its holder, PKCS #1 v1.5 and OAEP.
//!
//! The arithmetic does not run in constant time. Checking works on public
//! values only (the key, the signature and the digest of the signed data).
//! Encrypting works on a secret, with a public exponent; each call pads it
//! with fresh random bytes, so no two calls compute the same power. There
//! is no signing and no decryption here: both need a private key, and with
//! it arithmetic that leaks nothing through timing, which this crate does
//! not have.

#[cfg(all(target_arch = "x86_64", pdfc_avx512))]
#[clippy::msrv = "1.89"]
mod ifma;

use crate::CryptoError;
use crate::bigint::{self, Modulus};
use crate::hash::{HashAlgorithm, Hasher};
use crate::random::HashDrbg;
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
    exponent: u64,
    bits: usize,
    /// The faster code for the power, where the CPU has it.
    #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
    ifma: Option<ifma::Power>,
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
        let exponent = bigint::from_be_bytes(exponent, 1).ok_or(CryptoError::InvalidKey)?[0];
        if exponent < 3 || exponent & 1 == 0 {
            return Err(CryptoError::InvalidKey);
        }
        Ok(Self {
            #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
            ifma: ifma::Power::new(&modulus),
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
        let plain = self.power(&s);
        bigint::to_be_bytes(&plain, self.byte_len())
    }

    /// `base^e mod n` for a `base` below the modulus.
    fn power(&self, base: &[u64]) -> Vec<u64> {
        #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
        if let Some(ifma) = &self.ifma {
            return ifma.compute(base, self.exponent, &self.modulus);
        }
        self.power_portable(base)
    }

    fn power_portable(&self, base: &[u64]) -> Vec<u64> {
        let limbs = self.modulus.limbs();
        let mut montgomery = vec![0u64; limbs];
        self.modulus.to_montgomery(base, &mut montgomery);
        let mut power = vec![0u64; limbs];
        // The last factor is the plain base, which takes the result out of
        // Montgomery form.
        self.modulus
            .pow(&montgomery, &[self.exponent - 1], &mut power);
        let mut plain = vec![0u64; limbs];
        self.modulus.mul(&power, base, &mut plain);
        plain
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

impl RsaPublicKey {
    /// Encrypts `message`, such as a content key, with PKCS #1 v1.5 padding
    /// (`RSAES-PKCS1-v1_5`).
    ///
    /// # Errors
    /// [`CryptoError::InvalidDataLength`] when `message` is longer than the
    /// modulus less 11 bytes.
    pub fn encrypt_pkcs1_v15(
        &self,
        message: &[u8],
        rng: &mut HashDrbg,
    ) -> Result<Vec<u8>, CryptoError> {
        let len = self.byte_len();
        if message.len() + 11 > len {
            return Err(CryptoError::InvalidDataLength);
        }
        let mut block = vec![0; len];
        block[1] = 2;
        let (padding, rest) = block[2..].split_at_mut(len - message.len() - 3);
        for byte in padding {
            // A zero would end the padding early.
            while *byte == 0 {
                [*byte] = rng.bytes();
            }
        }
        rest[1..].copy_from_slice(message);
        self.open(&block).ok_or(CryptoError::InvalidDataLength)
    }

    /// Encrypts `message` with OAEP padding (`RSAES-OAEP`), `hash` for both
    /// the label and the mask, and an empty label.
    ///
    /// # Errors
    /// [`CryptoError::InvalidDataLength`] when `message` is longer than the
    /// modulus less twice the hash and 2 bytes.
    pub fn encrypt_oaep(
        &self,
        hash: HashAlgorithm,
        message: &[u8],
        rng: &mut HashDrbg,
    ) -> Result<Vec<u8>, CryptoError> {
        let (len, digest_len) = (self.byte_len(), hash.output_len());
        if message.len() + 2 * digest_len + 2 > len {
            return Err(CryptoError::InvalidDataLength);
        }
        let mut block = vec![0; len];
        let (seed, data) = block[1..].split_at_mut(digest_len);
        rng.fill(seed);
        data[..digest_len].copy_from_slice(&hash.digest(&[]));
        let start = data.len() - message.len();
        data[start - 1] = 1;
        data[start..].copy_from_slice(message);
        let mut mask = vec![0; data.len()];
        mgf1(hash, seed, &mut mask);
        for (byte, mask) in data.iter_mut().zip(&mask) {
            *byte ^= mask;
        }
        let mut mask = vec![0; digest_len];
        mgf1(hash, data, &mut mask);
        for (byte, mask) in seed.iter_mut().zip(&mask) {
            *byte ^= mask;
        }
        self.open(&block).ok_or(CryptoError::InvalidDataLength)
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

    /// The two ciphertexts were decrypted with the private key by the
    /// `cryptography` package for Python; the seed makes them repeat.
    /// The faster code against the portable one, for moduli and bases that
    /// are random, made of limbs that are all ones or zeros, or next to a
    /// limit.
    #[test]
    fn both_powers_agree() {
        let mut rng = crate::test_util::Rng(7);
        // 1088 and 1920 bits leave no room in 64-bit limbs and little in
        // limbs of 52 bits.
        for bits in [
            1024usize, 1025, 1039, 1088, 1663, 1920, 2047, 2048, 2049, 2078, 2079, 3072, 3073,
            3326, 3327, 4095, 4096, 4097,
        ] {
            for pattern in 0..3 {
                let len = bits.div_ceil(8);
                let mut bytes: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
                match pattern {
                    0 => bytes.fill(0xff),
                    1 => bytes.fill(0),
                    _ => {}
                }
                let top = (bits - 1) % 8;
                bytes[0] = bytes[0] & (0xff >> (7 - top)) | 1 << top;
                bytes[len - 1] |= 1;
                let exponent = [&[3][..], &[1, 0, 1], &[0xff; 8]][pattern];
                let key = RsaPublicKey::new(&bytes, exponent).unwrap();
                assert_eq!(key.bits(), bits);
                let n = key.modulus.value();
                let mut largest = n.to_vec();
                largest[0] -= 1;
                let mut bases = vec![vec![0; n.len()], largest.clone()];
                largest[0] ^= 2;
                bases.push(largest);
                for round in 0..24 {
                    let limb = |_| match rng.next() {
                        bits if round >= 12 && bits % 4 == 0 => 0,
                        bits if round >= 12 && bits % 4 == 1 => u64::MAX,
                        bits => bits,
                    };
                    let base: Vec<u64> = (0..n.len()).map(limb).collect();
                    bases.push(key.modulus.reduce(&base));
                }
                for base in bases {
                    assert_eq!(
                        key.power(&base),
                        key.power_portable(&base),
                        "{bits} bits, pattern {pattern}, base {base:x?}"
                    );
                }
            }
        }
    }

    /// Before its last subtraction this result has one bit more than the
    /// modulus, which fills its 64-bit limbs.
    #[test]
    fn a_result_may_be_longer_than_the_modulus_at_first() {
        const ONES: u64 = u64::MAX;
        let key = RsaPublicKey::new(&[0xff; 128], &[3]).unwrap();
        let mut base = vec![ONES; 16];
        (base[6], base[8], base[9], base[10]) = (0, 0xb05a_62e1_fe31_19c7, 0, 0);
        let power = key.power(&base);
        assert_eq!(power[..3], [0, ONES, 0]);
        assert_eq!(power, key.power_portable(&base));
    }

    #[test]
    fn encryption() {
        let modulus = crate::test_util::hex(concat!(
            "cd172189869fe018ee037176109a7ec21bf1e0e8570a3e0c624c6263112173fe",
            "77e827e66af7e1338f0760066cce322632d0330ef70f0519bab8ad8d39ccdb32",
            "017bdcb01abddde85fddac14cada79dbb849daa903c4c6a667f62bc7e943264a",
            "8039c47b78e028f41bb85b1b07014d648e65de575268859b6a75d2376fa6ef49",
        ));
        let key = RsaPublicKey::new(&modulus, &[1, 0, 1]).unwrap();
        let rng = || HashDrbg::from_seed(b"rsa encryption");
        let message = b"0123456789abcdef0123456789abcdef";
        let first = key.encrypt_pkcs1_v15(message, &mut rng()).unwrap();
        let second = key.encrypt_oaep(HashAlgorithm::Sha256, message, &mut rng());
        let second = second.unwrap();
        assert_eq!(crate::to_hex(&first[..12]), "2bed604cea50d1ca7538c173");
        assert_eq!(crate::to_hex(&second[..12]), "5f4114e4a9331713b09c32cb");

        // The longest messages that fit, and one byte more.
        let too_long = Err(CryptoError::InvalidDataLength);
        assert!(key.encrypt_pkcs1_v15(&[7; 117], &mut rng()).is_ok());
        assert_eq!(key.encrypt_pkcs1_v15(&[7; 118], &mut rng()), too_long);
        let sha256 = HashAlgorithm::Sha256;
        assert!(key.encrypt_oaep(sha256, &[7; 62], &mut rng()).is_ok());
        assert_eq!(key.encrypt_oaep(sha256, &[7; 63], &mut rng()), too_long);
        let sha512 = HashAlgorithm::Sha512;
        assert_eq!(key.encrypt_oaep(sha512, &[], &mut rng()), too_long);
    }
}
