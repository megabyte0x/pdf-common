//! Encryption for the holders of certificates (ISO 32000-2 §7.6.5): the
//! security handler `Adobe.PubSec`.
//!
//! The file key comes from a random seed, which stands in one or more CMS
//! `EnvelopedData` containers (RFC 5652 section 6), each with what its
//! recipients may do. The key of a container is encrypted with the RSA key
//! of every recipient's certificate. Opening one takes a private key,
//! which this crate never sees: the caller decrypts that short key.

use pdfc_crypto::hash::HashAlgorithm;
use pdfc_crypto::random::HashDrbg;
use pdfc_crypto::rsa::RsaPublicKey;
use pdfc_crypto::{aes, legacy, rc4};

use super::der::{INTEGER, NULL, OCTET_STRING, OID, Reader, SEQUENCE, SET, element, join};
use super::integrity::{IntegrityState, SALT_LEN, WrappingKey};
use super::write::{EncryptionAlgorithm, P_INTEGRITY_OPTIONAL, Permissions};
use super::{CryptMethod, PasswordKind, SecurityHandler, crypt_filters, find_method};
use crate::dictionary::Dictionary;
use crate::error::{Error, Result};
use crate::object::{Object, StringFormat};

/// Length of the seed that the file key is made from.
const SEED_LEN: usize = 20;
/// The permission that stands for all others and for changing the
/// encryption itself.
const P_OWNER: u32 = 1 << 1;
/// The bit of `/KeyUsage` that lets a key encrypt other keys, in the first
/// byte of the bit string.
const KEY_ENCIPHERMENT: u8 = 0x20;

const OID_ENVELOPED_DATA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x03];
const OID_DATA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x01];
const OID_RSA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01];
const OID_RSA_OAEP: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x07];
const OID_MGF1: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x08];
const OID_SHA1: &[u8] = &[0x2B, 0x0E, 0x03, 0x02, 0x1A];
const OID_AES128_CBC: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x02];
const OID_AES192_CBC: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x16];
const OID_AES256_CBC: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x2A];
const OID_RC2_CBC: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x03, 0x02];
const OID_RC4: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x03, 0x04];
const OID_DES3_CBC: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x03, 0x07];
const OID_DES_CBC: &[u8] = &[0x2B, 0x0E, 0x03, 0x02, 0x07];
const OID_KEY_USAGE: &[u8] = &[0x55, 0x1D, 0x0F];
const OID_SUBJECT_KEY_ID: &[u8] = &[0x55, 0x1D, 0x0E];

/// How a container's key is encrypted with an RSA key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum KeyTransport {
    /// PKCS #1 v1.5 (`RSAES-PKCS1-v1_5`), which every reader has.
    #[default]
    Pkcs1v15,
    /// OAEP (`RSAES-OAEP`) with an empty label, which fewer readers have.
    Oaep {
        /// The hash of the label.
        hash: HashAlgorithm,
        /// The hash of the mask generation (MGF1).
        mask: HashAlgorithm,
    },
}

/// The key of a container, encrypted for one certificate. The holder of
/// its private key decrypts it for
/// [`Document::decrypt_with_certificate`](crate::Document::decrypt_with_certificate).
#[derive(Clone, Copy, Debug)]
pub struct EnvelopeKey<'e> {
    /// What to decrypt.
    pub encrypted: &'e [u8],
    /// The padding to decrypt it with.
    pub transport: KeyTransport,
}

/// The caller's private key: gets an encrypted key and returns it
/// decrypted, or `None` when that fails.
pub type KeyDecrypter<'c> = dyn FnMut(&EnvelopeKey<'_>) -> Option<Vec<u8>> + 'c;

/// Certificates whose holders may do the same with a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recipients {
    /// The certificates, in DER. Each needs an RSA key that may encrypt
    /// keys.
    pub certificates: Vec<Vec<u8>>,
    /// What the holders may do. `None` allows everything, the encryption
    /// itself changed included, as an owner password does.
    pub permissions: Option<Permissions>,
}

/// How to encrypt a document for the holders of certificates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CertificateEncryption {
    /// The cipher: AES-128, AES-256 or AES-GCM.
    pub algorithm: EncryptionAlgorithm,
    /// Who can open the document, in groups with the same permissions.
    pub recipients: Vec<Recipients>,
    /// How the keys are encrypted.
    pub transport: KeyTransport,
    /// Whether XMP metadata streams are encrypted too.
    pub encrypt_metadata: bool,
    /// Adds an integrity code over the whole file, as
    /// [`EncryptionSettings::integrity_check`](crate::EncryptionSettings::integrity_check).
    pub integrity_check: bool,
    /// Seed for keys, initialisation vectors and padding; `None` seeds from
    /// the system. A fixed seed is for tests: whoever knows it can open
    /// the file.
    pub seed: Option<Vec<u8>>,
}

impl CertificateEncryption {
    /// AES-256 for the holders of `certificates`, with everything allowed.
    #[must_use]
    pub fn aes256(certificates: &[&[u8]]) -> Self {
        Self {
            algorithm: EncryptionAlgorithm::Aes256,
            recipients: vec![Recipients {
                certificates: certificates.iter().map(|der| der.to_vec()).collect(),
                permissions: None,
            }],
            transport: KeyTransport::Pkcs1v15,
            encrypt_metadata: true,
            integrity_check: false,
            seed: None,
        }
    }
}

// ----- certificates -----------------------------------------------------------

/// What encryption needs of an X.509 certificate.
struct Certificate<'a> {
    /// The issuer's name, as encoded.
    issuer: &'a [u8],
    serial: &'a [u8],
    key_id: Option<&'a [u8]>,
    /// The subject's key, when it is an RSA key.
    modulus: Option<(&'a [u8], &'a [u8])>,
    /// Whether the key may encrypt other keys.
    enciphers: bool,
}

impl<'a> Certificate<'a> {
    fn parse(der: &'a [u8]) -> Option<Self> {
        let mut outer = Reader(Reader(der).expect(SEQUENCE)?);
        let mut body = Reader(outer.expect(SEQUENCE)?);
        if body.peek_tag() == Some(0xA0) {
            body.next()?;
        }
        let serial = body.expect(INTEGER)?;
        body.expect(SEQUENCE)?;
        let (_, _, issuer) = body.next()?;
        // Validity and subject.
        body.expect(SEQUENCE)?;
        body.expect(SEQUENCE)?;
        let mut key = Reader(body.expect(SEQUENCE)?);
        let mut algorithm = Reader(key.expect(SEQUENCE)?);
        let modulus = if algorithm.expect(OID)? == OID_RSA {
            // The bit string starts with the number of unused bits.
            let bits = key.expect(0x03)?.split_first()?.1;
            let mut numbers = Reader(Reader(bits).expect(SEQUENCE)?);
            Some((numbers.expect(INTEGER)?, numbers.expect(INTEGER)?))
        } else {
            None
        };
        let mut certificate = Self {
            issuer,
            serial,
            key_id: None,
            modulus,
            enciphers: true,
        };
        while let Some((tag, contents, _)) = body.next() {
            if tag != 0xA3 {
                continue;
            }
            let mut extensions = Reader(Reader(contents).expect(SEQUENCE)?);
            while !extensions.is_empty() {
                let mut extension = Reader(extensions.expect(SEQUENCE)?);
                let name = extension.expect(OID)?;
                // Whether it is critical may stand between.
                let mut value = extension.next()?;
                if value.0 != OCTET_STRING {
                    value = extension.next()?;
                }
                match name {
                    OID_SUBJECT_KEY_ID => {
                        certificate.key_id = Reader(value.1).expect(OCTET_STRING);
                    }
                    OID_KEY_USAGE => {
                        let bits = Reader(value.1).expect(0x03)?;
                        certificate.enciphers =
                            bits.get(1).is_some_and(|bits| bits & KEY_ENCIPHERMENT != 0);
                    }
                    _ => {}
                }
            }
        }
        Some(certificate)
    }
}

// ----- opening ----------------------------------------------------------------

/// The key as encrypted for `certificate` in one container, and the
/// container's own cipher with its data.
struct Envelope<'a> {
    key: Option<EnvelopeKey<'a>>,
    cipher: Reader<'a>,
    data: Vec<u8>,
}

fn hash_named(algorithm: &[u8]) -> Option<HashAlgorithm> {
    match Reader(algorithm).expect(OID)? {
        OID_SHA1 => Some(HashAlgorithm::Sha1),
        oid => super::integrity::digest_of(oid),
    }
}

/// The padding that a recipient's `AlgorithmIdentifier` names.
fn transport(algorithm: &[u8]) -> Option<KeyTransport> {
    let mut algorithm = Reader(algorithm);
    match algorithm.expect(OID)? {
        OID_RSA => Some(KeyTransport::Pkcs1v15),
        OID_RSA_OAEP => {
            let (mut hash, mut mask) = (HashAlgorithm::Sha1, HashAlgorithm::Sha1);
            let mut parameters = Reader(algorithm.expect(SEQUENCE).unwrap_or_default());
            while let Some((tag, value, _)) = parameters.next() {
                let mut value = Reader(Reader(value).expect(SEQUENCE)?);
                match tag {
                    0xA0 => hash = hash_named(value.0)?,
                    0xA1 => {
                        (value.expect(OID)? == OID_MGF1).then_some(())?;
                        mask = hash_named(value.expect(SEQUENCE)?)?;
                    }
                    // A label, which nothing here would know.
                    _ => return None,
                }
            }
            Some(KeyTransport::Oaep { hash, mask })
        }
        _ => None,
    }
}

impl<'a> Envelope<'a> {
    fn parse(container: &'a [u8], certificate: &Certificate<'_>) -> Option<Self> {
        let mut info = Reader(Reader(container).expect(SEQUENCE)?);
        (info.expect(OID)? == OID_ENVELOPED_DATA).then_some(())?;
        let mut enveloped = Reader(Reader(info.expect(0xA0)?).expect(SEQUENCE)?);
        enveloped.expect(INTEGER)?;
        if enveloped.peek_tag() == Some(0xA0) {
            enveloped.next()?;
        }
        let mut recipients = Reader(enveloped.expect(SET)?);
        let mut key = None;
        while let Some((tag, recipient, _)) = recipients.next() {
            // Other kinds than key transport have tags of their own.
            if tag != SEQUENCE || key.is_some() {
                continue;
            }
            let mut recipient = Reader(recipient);
            recipient.expect(INTEGER)?;
            let is_it = match recipient.next()? {
                (SEQUENCE, name, _) => {
                    let mut name = Reader(name);
                    let (_, _, issuer) = name.next()?;
                    issuer == certificate.issuer && name.expect(INTEGER)? == certificate.serial
                }
                (0x80, id, _) => certificate.key_id == Some(id),
                _ => false,
            };
            let algorithm = recipient.expect(SEQUENCE)?;
            let encrypted = recipient.expect(OCTET_STRING)?;
            if is_it && let Some(transport) = transport(algorithm) {
                key = Some(EnvelopeKey {
                    encrypted,
                    transport,
                });
            }
        }
        let mut content = Reader(enveloped.expect(SEQUENCE)?);
        content.expect(OID)?;
        let cipher = Reader(content.expect(SEQUENCE)?);
        let data = match content.next()? {
            (0x80, data, _) => data.to_vec(),
            // In pieces.
            (0xA0, pieces, _) => {
                let mut pieces = Reader(pieces);
                let mut data = Vec::new();
                while !pieces.is_empty() {
                    data.extend_from_slice(pieces.expect(OCTET_STRING)?);
                }
                data
            }
            _ => return None,
        };
        Some(Self { key, cipher, data })
    }

    /// Decrypts the contents with the container's key.
    fn open(mut self, key: &[u8]) -> Result<Vec<u8>> {
        let malformed = || Error::Decryption("malformed recipient container");
        let oid = self.cipher.expect(OID).ok_or_else(malformed)?;
        let vector = |reader: &mut Reader<'a>| reader.expect(OCTET_STRING).ok_or_else(malformed);
        let short = |vector: &[u8]| <[u8; 8]>::try_from(vector).map_err(|_| malformed());
        let data = &self.data;
        let opened = match oid {
            OID_AES128_CBC | OID_AES192_CBC | OID_AES256_CBC => {
                let vector = vector(&mut self.cipher)?;
                let vector = vector.try_into().map_err(|_| malformed())?;
                aes::cbc_decrypt_pkcs7(key, vector, data)
            }
            OID_DES3_CBC => {
                let vector = short(vector(&mut self.cipher)?)?;
                legacy::triple_des_cbc_decrypt(key, vector, data)
            }
            OID_DES_CBC => {
                // Three times the same key is one time DES.
                let vector = short(vector(&mut self.cipher)?)?;
                legacy::triple_des_cbc_decrypt(&key.repeat(3), vector, data)
            }
            OID_RC2_CBC => {
                let (bits, vector) = match self.cipher.next().ok_or_else(malformed)? {
                    (SEQUENCE, parameters, _) => {
                        let mut parameters = Reader(parameters);
                        let version = parameters.expect(INTEGER).ok_or_else(malformed)?;
                        let version = version
                            .iter()
                            .fold(0usize, |sum, &byte| sum << 8 | usize::from(byte));
                        // RFC 2268 section 6 numbers the short keys oddly.
                        let bits = match version {
                            160 => 40,
                            120 => 64,
                            58 => 128,
                            bits => bits,
                        };
                        (bits, vector(&mut parameters)?)
                    }
                    (OCTET_STRING, vector, _) => (32, vector),
                    _ => return Err(malformed()),
                };
                legacy::rc2_cbc_decrypt(key, bits, short(vector)?, data)
            }
            OID_RC4 => rc4::rc4(key, data),
            _ => return Err(Error::Unsupported("cipher of a recipient container")),
        };
        opened.map_err(|_| Error::Decryption("the key does not open the recipient container"))
    }
}

/// The recipient containers of a crypt filter or encryption dictionary.
fn containers<'d>(dict: &'d Dictionary<'_>) -> Vec<&'d [u8]> {
    match dict.get(b"Recipients") {
        Ok(Object::String(bytes, _)) => vec![bytes],
        Ok(Object::Array(items)) => items.iter().filter_map(|item| item.as_str().ok()).collect(),
        _ => Vec::new(),
    }
}

fn is_certificate_handler(encrypt: &Dictionary<'_>) -> bool {
    let filter = encrypt.get(b"Filter").and_then(Object::as_name).ok();
    matches!(filter, Some(b"Adobe.PubSec" | b"AdobePPKLite"))
}

/// Why a password does not open the file, when it is one for certificates.
pub(super) fn refuse_password(encrypt: &Dictionary<'_>) -> Result<()> {
    if is_certificate_handler(encrypt) {
        return Err(Error::Unsupported(
            "a password for a file encrypted for certificates (see `decrypt_with_certificate`)",
        ));
    }
    Ok(())
}

/// Bits of a `/Length`, which some writers give in bytes.
fn key_bytes(dict: &Dictionary<'_>) -> Option<usize> {
    let length = dict.get(b"Length").and_then(Object::as_i64).ok()?;
    let length = usize::try_from(length).ok()?;
    Some(if length < 40 { length } else { length / 8 }.clamp(5, 16))
}

/// The security handler for the file that `encrypt` describes, opened by
/// the holder of `certificate`.
pub(crate) fn open(
    encrypt: &Dictionary<'_>,
    certificate: &[u8],
    decrypt_key: &mut KeyDecrypter<'_>,
) -> Result<SecurityHandler> {
    if !is_certificate_handler(encrypt) {
        return Err(Error::Unsupported(
            "a certificate for a file that is encrypted another way",
        ));
    }
    let certificate =
        Certificate::parse(certificate).ok_or(Error::Decryption("malformed certificate"))?;
    let version = encrypt.get(b"V").and_then(Object::as_i64).unwrap_or(0);
    let named_by = |key: &[u8]| encrypt.get(key).and_then(Object::as_name).ok();
    let mut named = Vec::new();
    let mut embedded_files = None;
    // The dictionary that lists the recipients.
    let mut source = encrypt;
    let (strings, streams, key_length) = match version {
        1 | 2 => {
            let length = key_bytes(encrypt).filter(|_| version == 2);
            (CryptMethod::Rc4, CryptMethod::Rc4, length.unwrap_or(5))
        }
        4..=6 => {
            let uses = [b"StmF".as_slice(), b"StrF", b"EFF"].map(named_by);
            let filter = |name: &[u8]| {
                let filters = encrypt.get(b"CF").and_then(Object::as_dict).ok()?;
                filters.get(name).and_then(Object::as_dict).ok()
            };
            let active = uses.iter().flatten().find(|name| **name != b"Identity");
            source = active
                .and_then(|name| filter(name))
                .ok_or(Error::Decryption("undefined crypt filter"))?;
            // One seed makes one key: filters for other recipients would
            // need a key of their own.
            let same = |name: &[u8]| {
                filter(name).is_some_and(|other| containers(other) == containers(source))
            };
            named = crypt_filters(encrypt)?;
            named.retain(|(name, _)| same(name));
            let method = |name: Option<&[u8]>| {
                find_method(&named, name.unwrap_or(b"Identity"))
                    .map_err(|_| Error::Unsupported("crypt filters with different recipients"))
            };
            if uses[2].is_some() {
                embedded_files = Some(method(uses[2])?);
            }
            let key_length = match version {
                4 if method(active.copied())? == CryptMethod::Rc4 => key_bytes(source)
                    .or_else(|| key_bytes(encrypt))
                    .unwrap_or(16),
                4 => 16,
                _ => 32,
            };
            (method(uses[1])?, method(uses[0])?, key_length)
        }
        _ => return Err(Error::Unsupported("encryption algorithm version")),
    };
    let encrypt_metadata = [source, encrypt]
        .into_iter()
        .find_map(|dict| dict.get(b"EncryptMetadata").and_then(Object::as_bool).ok())
        .unwrap_or(true);

    let containers = containers(source);
    let mut contents = None;
    for container in &containers {
        let Some(envelope) = Envelope::parse(container, &certificate) else {
            continue;
        };
        if let Some(key) = envelope.key {
            let key = decrypt_key(&key).ok_or(Error::Decryption(
                "the private key does not open the recipient container",
            ))?;
            contents = Some(envelope.open(&key)?);
            break;
        }
    }
    let contents = contents.ok_or(Error::Decryption(
        "the certificate is not among the recipients",
    ))?;
    let Some((seed, rest)) = contents.split_first_chunk::<SEED_LEN>() else {
        return Err(Error::Decryption("malformed recipient container"));
    };
    let key = file_key(seed, &containers, encrypt_metadata, version, key_length);
    // Without a word on permissions, everything is allowed.
    let flags = rest
        .first_chunk()
        .map_or(u32::MAX, |bytes| u32::from_be_bytes(*bytes));
    let owner = flags & P_OWNER != 0;
    let salt = encrypt.get(b"KDFSalt").and_then(Object::as_str);
    let salt = salt.unwrap_or_default();
    let modern = version >= 5;
    let algorithm = [streams, strings, embedded_files.unwrap_or(streams)]
        .into_iter()
        .find_map(|method| match method {
            CryptMethod::Identity => None,
            CryptMethod::Rc4 if key.len() == 5 => Some(EncryptionAlgorithm::Rc4_40),
            CryptMethod::Rc4 => Some(EncryptionAlgorithm::Rc4_128),
            CryptMethod::AesV2 => Some(EncryptionAlgorithm::Aes128),
            CryptMethod::AesV3 => Some(EncryptionAlgorithm::Aes256),
            CryptMethod::AesV4 => Some(EncryptionAlgorithm::Aes256Gcm),
        });
    Ok(SecurityHandler {
        file_cipher: if modern {
            aes::Aes::new(&key).ok().map(Box::new)
        } else {
            None
        },
        strings,
        streams,
        embedded_files,
        named,
        permissions_verified: None,
        encrypt_metadata,
        password: if owner {
            PasswordKind::Owner
        } else {
            PasswordKind::User
        },
        revision: match version {
            1 => 2,
            2 => 3,
            4 => 4,
            5 => 6,
            _ => 7,
        },
        permissions: i64::from(if owner { u32::MAX } else { flags } as i32),
        algorithm,
        integrity: IntegrityState {
            key: (modern && !salt.is_empty())
                .then(|| WrappingKey::derive(&key, salt))
                .flatten(),
            required: modern && (!salt.is_empty() || flags & P_INTEGRITY_OPTIONAL == 0),
        },
        key,
    })
}

/// The file key: a hash of the seed, of every container and of whether
/// metadata is left readable.
fn file_key(
    seed: &[u8; SEED_LEN],
    containers: &[&[u8]],
    encrypt_metadata: bool,
    version: i64,
    length: usize,
) -> Vec<u8> {
    let hash = if version >= 5 {
        HashAlgorithm::Sha256
    } else {
        HashAlgorithm::Sha1
    };
    let mut hasher = pdfc_crypto::hash::Hasher::new(hash);
    hasher.update(seed);
    for container in containers {
        hasher.update(container);
    }
    if version >= 4 && !encrypt_metadata {
        hasher.update(&[0xFF; 4]);
    }
    let mut key = hasher.finalize();
    key.truncate(length);
    key
}

// ----- writing ----------------------------------------------------------------

/// The `AlgorithmIdentifier` of a hash for OAEP.
fn hash_identifier(hash: HashAlgorithm) -> Result<Vec<u8>> {
    let last = match hash {
        HashAlgorithm::Sha1 => return Ok(sequence(&[&element(OID, OID_SHA1), &null()])),
        HashAlgorithm::Sha256 => 1,
        HashAlgorithm::Sha384 => 2,
        HashAlgorithm::Sha512 => 3,
        HashAlgorithm::Sha3_256 => 8,
        HashAlgorithm::Sha3_384 => 9,
        HashAlgorithm::Sha3_512 => 10,
        _ => return Err(Error::Unsupported("hash for a recipient's key")),
    };
    let oid = [0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, last];
    Ok(sequence(&[&element(OID, &oid), &null()]))
}

fn null() -> Vec<u8> {
    element(NULL, &[])
}

fn sequence(parts: &[&[u8]]) -> Vec<u8> {
    element(SEQUENCE, &join(parts))
}

/// One recipient's entry in a container with the key `envelope_key`.
fn recipient(
    certificate: &[u8],
    transport: KeyTransport,
    envelope_key: &[u8; 32],
    rng: &mut HashDrbg,
) -> Result<Vec<u8>> {
    let certificate = Certificate::parse(certificate).ok_or(Error::Unsupported(
        "a recipient whose certificate is malformed",
    ))?;
    let (modulus, exponent) = certificate
        .modulus
        .ok_or(Error::Unsupported("a recipient without an RSA key"))?;
    if !certificate.enciphers {
        return Err(Error::Unsupported(
            "a recipient whose certificate is not for encrypting keys",
        ));
    }
    let key = RsaPublicKey::new(modulus, exponent)
        .map_err(|_| Error::Unsupported("a recipient with an unusable RSA key"))?;
    let (algorithm, encrypted) = match transport {
        KeyTransport::Pkcs1v15 => (
            sequence(&[&element(OID, OID_RSA), &null()]),
            key.encrypt_pkcs1_v15(envelope_key, rng),
        ),
        KeyTransport::Oaep { hash, mask } => {
            if hash != mask {
                return Err(Error::Unsupported("OAEP with two hashes"));
            }
            let hash_name = hash_identifier(hash)?;
            let mask_name = sequence(&[&element(OID, OID_MGF1), &hash_name]);
            let parameters = sequence(&[&element(0xA0, &hash_name), &element(0xA1, &mask_name)]);
            (
                sequence(&[&element(OID, OID_RSA_OAEP), &parameters]),
                key.encrypt_oaep(hash, envelope_key, rng),
            )
        }
    };
    let encrypted = encrypted
        .map_err(|_| Error::Unsupported("a recipient with an RSA key that is too short"))?;
    Ok(sequence(&[
        &element(INTEGER, &[0]),
        &sequence(&[certificate.issuer, &element(INTEGER, certificate.serial)]),
        &algorithm,
        &element(OCTET_STRING, &encrypted),
    ]))
}

/// The container that gives `contents` to the holders of `certificates`.
fn container(
    certificates: &[Vec<u8>],
    transport: KeyTransport,
    contents: &[u8],
    rng: &mut HashDrbg,
) -> Result<Vec<u8>> {
    let envelope_key: [u8; 32] = rng.bytes();
    let vector: [u8; 16] = rng.bytes();
    let mut recipients = certificates
        .iter()
        .map(|certificate| recipient(certificate, transport, &envelope_key, rng))
        .collect::<Result<Vec<_>>>()?;
    // The order of a SET in DER.
    recipients.sort_unstable();
    let sealed = aes::cbc_encrypt_pkcs7(&envelope_key, &vector, contents)
        .map_err(|_| Error::Unsupported("AES-256"))?;
    let enveloped = sequence(&[
        &element(INTEGER, &[0]),
        &element(SET, &recipients.concat()),
        &sequence(&[
            &element(OID, OID_DATA),
            &sequence(&[
                &element(OID, OID_AES256_CBC),
                &element(OCTET_STRING, &vector),
            ]),
            &element(0x80, &sealed),
        ]),
    ]);
    Ok(sequence(&[
        &element(OID, OID_ENVELOPED_DATA),
        &element(0xA0, &enveloped),
    ]))
}

/// The security handler, encryption dictionary and integrity keys for a
/// new file.
pub(super) type NewHandler = (
    SecurityHandler,
    Dictionary<'static>,
    Option<(WrappingKey, [u8; 32])>,
);

pub(super) fn create(settings: &CertificateEncryption, rng: &mut HashDrbg) -> Result<NewHandler> {
    let (version, method, name, length) = match settings.algorithm {
        EncryptionAlgorithm::Aes128 => (4, CryptMethod::AesV2, "AESV2", 16),
        EncryptionAlgorithm::Aes256 => (5, CryptMethod::AesV3, "AESV3", 32),
        EncryptionAlgorithm::Aes256Gcm => (6, CryptMethod::AesV4, "AESV4", 32),
        EncryptionAlgorithm::Rc4_40 | EncryptionAlgorithm::Rc4_128 => {
            return Err(Error::Unsupported("RC4 encryption for certificates"));
        }
    };
    let modern = version >= 5;
    if settings.integrity_check && !modern {
        return Err(Error::Unsupported(
            "an integrity code with an algorithm older than AES-256",
        ));
    }
    if settings
        .recipients
        .iter()
        .all(|group| group.certificates.is_empty())
    {
        return Err(Error::Unsupported("encryption without recipients"));
    }
    let seed: [u8; SEED_LEN] = rng.bytes();
    let mut sealed = Vec::new();
    for group in &settings.recipients {
        if group.certificates.is_empty() {
            continue;
        }
        let mut flags = group.permissions.map_or(u32::MAX, |permissions| {
            // The first bit is one here, unlike in `/P`.
            permissions.to_p(settings.algorithm.revision()) as u32 | 1
        });
        if settings.integrity_check {
            flags &= !P_INTEGRITY_OPTIONAL;
        }
        let contents = [&seed[..], &flags.to_be_bytes()].concat();
        sealed.push(container(
            &group.certificates,
            settings.transport,
            &contents,
            rng,
        )?);
    }
    let list: Vec<&[u8]> = sealed.iter().map(Vec::as_slice).collect();
    let key = file_key(&seed, &list, settings.encrypt_metadata, version, length);

    let mut dict = Dictionary::with_capacity(8);
    dict.set("Filter", Object::name("Adobe.PubSec"));
    dict.set("SubFilter", Object::name("adbe.pkcs7.s5"));
    dict.set("V", version);
    let mut filter = Dictionary::with_capacity(6);
    filter.set("Type", Object::name("CryptFilter"));
    filter.set("CFM", Object::name(name));
    filter.set("AuthEvent", Object::name("DocOpen"));
    filter.set("Length", (length * 8) as i64);
    filter.set("EncryptMetadata", settings.encrypt_metadata);
    let strings = sealed
        .iter()
        .map(|container| Object::String(container.clone(), StringFormat::Hexadecimal));
    filter.set("Recipients", Object::Array(strings.collect()));
    let mut filters = Dictionary::with_capacity(1);
    filters.set("DefaultCryptFilter", filter);
    dict.set("CF", filters);
    dict.set("StmF", Object::name("DefaultCryptFilter"));
    dict.set("StrF", Object::name("DefaultCryptFilter"));

    let mut integrity = None;
    if settings.integrity_check {
        let salt: [u8; SALT_LEN] = rng.bytes();
        integrity = WrappingKey::derive(&key, &salt).map(|wrapping| (wrapping, rng.bytes()));
        let salt = Object::String(salt.to_vec(), StringFormat::Hexadecimal);
        dict.set("KDFSalt", salt);
    }
    let handler = SecurityHandler {
        file_cipher: if modern {
            aes::Aes::new(&key).ok().map(Box::new)
        } else {
            None
        },
        key,
        strings: method,
        streams: method,
        embedded_files: None,
        named: vec![(b"DefaultCryptFilter".to_vec(), method)],
        permissions_verified: None,
        encrypt_metadata: settings.encrypt_metadata,
        password: PasswordKind::Owner,
        revision: settings.algorithm.revision() as u8,
        permissions: -1,
        algorithm: Some(settings.algorithm),
        integrity: IntegrityState {
            key: integrity.map(|(wrapping, _)| wrapping),
            required: settings.integrity_check,
        },
    };
    Ok((handler, dict, integrity))
}
