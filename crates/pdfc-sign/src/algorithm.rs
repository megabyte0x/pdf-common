//! Algorithm identifiers and public keys: what a certificate or a
//! signature container says about how something was signed, turned into a
//! check that `pdfc-crypto` can run.

use pdfc_crypto::ec::{Curve, EcPublicKey};
use pdfc_crypto::eddsa::{Ed448PublicKey, Ed25519PublicKey};
use pdfc_crypto::hash::HashAlgorithm;
use pdfc_crypto::rsa::{MaskGeneration, RsaPublicKey};

use crate::der::{Reader, Value, tag};
use crate::{SignError, oid};

/// An `AlgorithmIdentifier`: an object identifier and its parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlgorithmIdentifier<'a> {
    /// The algorithm, encoded.
    pub oid: &'a [u8],
    /// The parameters, when present.
    pub parameters: Option<Value<'a>>,
}

impl<'a> AlgorithmIdentifier<'a> {
    /// Reads one from `reader`.
    ///
    /// # Errors
    /// [`SignError::Der`] when the next value is not an algorithm
    /// identifier.
    pub fn read(reader: &mut Reader<'a>) -> Result<Self, SignError> {
        let mut sequence = reader.sequence()?;
        let oid = sequence.expect(tag::OID)?.oid()?;
        let parameters = if sequence.is_empty() {
            None
        } else {
            Some(sequence.next()?)
        };
        Ok(Self { oid, parameters })
    }

    /// The hash function this identifier names.
    ///
    /// # Errors
    /// [`SignError::Unsupported`] for any other algorithm.
    pub fn digest(&self) -> Result<HashAlgorithm, SignError> {
        if self.oid == oid::SHAKE256_LEN {
            // SHAKE256 with its output length in bits as the parameter
            // (RFC 8419, for Ed448): only the 64 bytes that signatures use.
            let bits = self.parameters.ok_or(SignError::Der)?.small()?;
            return if bits == 512 {
                Ok(HashAlgorithm::Shake256)
            } else {
                Err(SignError::Unsupported("SHAKE256 output length"))
            };
        }
        digest_for(self.oid).ok_or(SignError::Unsupported("digest algorithm"))
    }
}

fn digest_for(oid: &[u8]) -> Option<HashAlgorithm> {
    Some(match oid {
        oid::MD5 => HashAlgorithm::Md5,
        oid::SHA1 => HashAlgorithm::Sha1,
        oid::SHA256 => HashAlgorithm::Sha256,
        oid::SHA384 => HashAlgorithm::Sha384,
        oid::SHA512 => HashAlgorithm::Sha512,
        oid::SHA3_256 => HashAlgorithm::Sha3_256,
        oid::SHA3_384 => HashAlgorithm::Sha3_384,
        oid::SHA3_512 => HashAlgorithm::Sha3_512,
        oid::SHAKE256 => HashAlgorithm::Shake256,
        _ => return None,
    })
}

/// How a signature was made, with everything needed to check it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SignatureScheme {
    /// RSA with PKCS #1 v1.5 padding over the given hash.
    RsaPkcs1(HashAlgorithm),
    /// RSA with PSS padding.
    RsaPss {
        /// Hash of the message.
        hash: HashAlgorithm,
        /// How the mask is generated.
        mask: MaskGeneration,
        /// Length of the salt in bytes.
        salt_len: usize,
    },
    /// ECDSA over the given hash.
    Ecdsa(HashAlgorithm),
    /// Ed25519 (the message is not hashed first).
    Ed25519,
    /// Ed448 (the message is not hashed first).
    Ed448,
}

impl SignatureScheme {
    /// The scheme an algorithm identifier names. Where the identifier
    /// names only the key type (`rsaEncryption`, `id-ecPublicKey`), as
    /// signature containers do, `digest` supplies the hash.
    ///
    /// # Errors
    /// [`SignError::Unsupported`] for an unknown algorithm, or one that
    /// needs a hash when none is given; [`SignError::Der`] for malformed
    /// parameters.
    pub fn from_identifier(
        algorithm: &AlgorithmIdentifier<'_>,
        digest: Option<HashAlgorithm>,
    ) -> Result<Self, SignError> {
        use HashAlgorithm as H;
        let needs_digest =
            || digest.ok_or(SignError::Unsupported("signature algorithm without a hash"));
        Ok(match algorithm.oid {
            oid::RSA_ENCRYPTION => Self::RsaPkcs1(needs_digest()?),
            oid::MD5_WITH_RSA => Self::RsaPkcs1(H::Md5),
            oid::SHA1_WITH_RSA | oid::SHA1_WITH_RSA_OIW => Self::RsaPkcs1(H::Sha1),
            oid::SHA256_WITH_RSA => Self::RsaPkcs1(H::Sha256),
            oid::SHA384_WITH_RSA => Self::RsaPkcs1(H::Sha384),
            oid::SHA512_WITH_RSA => Self::RsaPkcs1(H::Sha512),
            oid::SHA3_256_WITH_RSA => Self::RsaPkcs1(H::Sha3_256),
            oid::SHA3_384_WITH_RSA => Self::RsaPkcs1(H::Sha3_384),
            oid::SHA3_512_WITH_RSA => Self::RsaPkcs1(H::Sha3_512),
            oid::RSASSA_PSS => pss_parameters(algorithm.parameters.as_ref())?,
            oid::RSASSA_PSS_SHAKE256 => Self::RsaPss {
                hash: H::Shake256,
                mask: MaskGeneration::Shake256,
                salt_len: 64,
            },
            oid::EC_PUBLIC_KEY => Self::Ecdsa(needs_digest()?),
            oid::ECDSA_WITH_SHA1 => Self::Ecdsa(H::Sha1),
            oid::ECDSA_WITH_SHA256 => Self::Ecdsa(H::Sha256),
            oid::ECDSA_WITH_SHA384 => Self::Ecdsa(H::Sha384),
            oid::ECDSA_WITH_SHA512 => Self::Ecdsa(H::Sha512),
            oid::ECDSA_WITH_SHA3_256 => Self::Ecdsa(H::Sha3_256),
            oid::ECDSA_WITH_SHA3_384 => Self::Ecdsa(H::Sha3_384),
            oid::ECDSA_WITH_SHA3_512 => Self::Ecdsa(H::Sha3_512),
            oid::ECDSA_WITH_SHAKE256 => Self::Ecdsa(H::Shake256),
            oid::ED25519 => Self::Ed25519,
            oid::ED448 => Self::Ed448,
            _ => return Err(SignError::Unsupported("signature algorithm")),
        })
    }

    /// The hash that the scheme applies to the message; `None` for the
    /// schemes that sign the message itself.
    #[must_use]
    pub const fn hash(&self) -> Option<HashAlgorithm> {
        match self {
            Self::RsaPkcs1(hash) | Self::Ecdsa(hash) | Self::RsaPss { hash, .. } => Some(*hash),
            Self::Ed25519 | Self::Ed448 => None,
        }
    }
}

/// `RSASSA-PSS-params` (RFC 4055): every field has a SHA-1 era default.
fn pss_parameters(parameters: Option<&Value<'_>>) -> Result<SignatureScheme, SignError> {
    let mut hash = HashAlgorithm::Sha1;
    let mut mask = MaskGeneration::Mgf1(HashAlgorithm::Sha1);
    let mut salt_len = 20usize;
    if let Some(parameters) = parameters {
        if !parameters.is(tag::SEQUENCE) {
            return Err(SignError::Der);
        }
        let mut fields = parameters.reader()?;
        if let Some(field) = fields.optional_context(0) {
            hash = AlgorithmIdentifier::read(&mut fields.enter(&field)?)?.digest()?;
        }
        if let Some(field) = fields.optional_context(1) {
            let generator = AlgorithmIdentifier::read(&mut fields.enter(&field)?)?;
            if generator.oid != oid::MGF1 {
                return Err(SignError::Unsupported("mask generation function"));
            }
            let inner = generator.parameters.ok_or(SignError::Der)?;
            let inner = AlgorithmIdentifier::read(&mut Reader::new(inner.raw))?;
            mask = MaskGeneration::Mgf1(inner.digest()?);
        }
        if let Some(field) = fields.optional_context(2) {
            let length = fields.enter(&field)?.expect(tag::INTEGER)?.small()?;
            salt_len = usize::try_from(length).map_err(|_| SignError::Der)?;
        }
        if let Some(field) = fields.optional_context(3) {
            // Only trailer field 1 (the byte 0xbc) exists.
            if fields.enter(&field)?.expect(tag::INTEGER)?.small()? != 1 {
                return Err(SignError::Unsupported("PSS trailer field"));
            }
        }
    }
    Ok(SignatureScheme::RsaPss {
        hash,
        mask,
        salt_len,
    })
}

/// A public key of one of the supported kinds.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum PublicKey {
    /// An RSA key.
    Rsa(RsaPublicKey),
    /// A key on one of the supported elliptic curves.
    Ec(EcPublicKey),
    /// An Ed25519 key.
    Ed25519(Ed25519PublicKey),
    /// An Ed448 key.
    Ed448(Ed448PublicKey),
}

impl PublicKey {
    /// Reads a `SubjectPublicKeyInfo`.
    ///
    /// # Errors
    /// [`SignError::Unsupported`] for an unknown key type or curve;
    /// [`SignError::Der`] or [`SignError::Malformed`] for a key that
    /// cannot be read.
    pub fn from_spki(spki: &Value<'_>) -> Result<Self, SignError> {
        if !spki.is(tag::SEQUENCE) {
            return Err(SignError::Der);
        }
        let mut fields = spki.reader()?;
        let algorithm = AlgorithmIdentifier::read(&mut fields)?;
        let key = fields.expect(tag::BIT_STRING)?.bit_string()?;
        let bad_key = |_| SignError::Malformed("public key");
        match algorithm.oid {
            oid::RSA_ENCRYPTION | oid::RSASSA_PSS => {
                let mut numbers = Reader::new(key).sequence()?;
                let modulus = numbers.expect(tag::INTEGER)?.unsigned()?;
                let exponent = numbers.expect(tag::INTEGER)?.unsigned()?;
                RsaPublicKey::new(modulus, exponent)
                    .map(Self::Rsa)
                    .map_err(bad_key)
            }
            oid::EC_PUBLIC_KEY => {
                let curve = algorithm
                    .parameters
                    .ok_or(SignError::Der)?
                    .oid()
                    .map_err(|_| {
                        SignError::Unsupported("elliptic curve given by its parameters")
                    })?;
                let curve = match curve {
                    oid::PRIME256V1 => Curve::P256,
                    oid::SECP384R1 => Curve::P384,
                    oid::SECP521R1 => Curve::P521,
                    oid::BRAINPOOL_P256R1 => Curve::BrainpoolP256r1,
                    oid::BRAINPOOL_P384R1 => Curve::BrainpoolP384r1,
                    oid::BRAINPOOL_P512R1 => Curve::BrainpoolP512r1,
                    _ => return Err(SignError::Unsupported("elliptic curve")),
                };
                EcPublicKey::from_sec1(curve, key)
                    .map(Self::Ec)
                    .map_err(bad_key)
            }
            oid::ED25519 => Ed25519PublicKey::from_bytes(key)
                .map(Self::Ed25519)
                .map_err(bad_key),
            oid::ED448 => Ed448PublicKey::from_bytes(key)
                .map(Self::Ed448)
                .map_err(bad_key),
            _ => Err(SignError::Unsupported("public key type")),
        }
    }

    /// Checks `signature` over `message`.
    #[must_use]
    pub fn verify(&self, scheme: &SignatureScheme, message: &[u8], signature: &[u8]) -> bool {
        match (self, scheme) {
            (Self::Ed25519(key), SignatureScheme::Ed25519) => key.verify(message, signature),
            (Self::Ed448(key), SignatureScheme::Ed448) => key.verify(message, signature),
            _ => scheme
                .hash()
                .is_some_and(|hash| self.verify_digest(scheme, &hash.digest(message), signature)),
        }
    }

    /// Checks `signature` over a message of which only the digest is at
    /// hand. Always `false` for Ed25519 and Ed448, which sign the message
    /// itself.
    #[must_use]
    pub fn verify_digest(&self, scheme: &SignatureScheme, digest: &[u8], signature: &[u8]) -> bool {
        match (self, scheme) {
            (Self::Rsa(key), SignatureScheme::RsaPkcs1(hash)) => {
                key.verify_pkcs1_v15(*hash, digest, signature)
            }
            (
                Self::Rsa(key),
                SignatureScheme::RsaPss {
                    hash,
                    mask,
                    salt_len,
                },
            ) => key.verify_pss(*hash, *mask, *salt_len, digest, signature),
            (Self::Ec(key), SignatureScheme::Ecdsa(_)) => key.verify_der(digest, signature),
            _ => false,
        }
    }

    /// A short name of the key for reports: `RSA 2048`, `ECDSA P-256`,
    /// `Ed25519`.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Rsa(key) => format!("RSA {}", key.bits()),
            Self::Ec(key) => format!(
                "ECDSA {}",
                match key.curve() {
                    Curve::P256 => "P-256",
                    Curve::P384 => "P-384",
                    Curve::P521 => "P-521",
                    Curve::BrainpoolP256r1 => "brainpoolP256r1",
                    Curve::BrainpoolP384r1 => "brainpoolP384r1",
                    Curve::BrainpoolP512r1 => "brainpoolP512r1",
                    _ => "curve",
                }
            ),
            Self::Ed25519(_) => "Ed25519".to_owned(),
            Self::Ed448(_) => "Ed448".to_owned(),
        }
    }

    /// Size of an RSA key in bits; `None` for the other kinds.
    #[must_use]
    pub fn rsa_bits(&self) -> Option<usize> {
        match self {
            Self::Rsa(key) => Some(key.bits()),
            _ => None,
        }
    }
}
