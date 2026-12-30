//! Decryption of documents protected by the standard security handler
//! (ISO 32000-1 §7.6, ISO 32000-2 §7.6).
//!
//! Files encrypted for certificates are the business of [`recipients`].
//! Other handlers and unknown revisions are reported as
//! [`Error::Unsupported`]. Encryption on save lives in [`write`].

mod der;
pub(crate) mod integrity;
pub(crate) mod recipients;
mod standard;
pub(crate) mod write;

use pdfc_crypto::aes::GCM_NONCE_LEN;
use pdfc_crypto::{aes, md5, rc4};

use crate::dictionary::Dictionary;
use crate::error::{Error, Result};
use crate::object::{Object, ObjectId};

use standard::StandardParams;
use write::{EncryptionAlgorithm, Permissions};

/// Which password opened an encrypted document. The holder of a
/// certificate counts as the owner when allowed to change the encryption,
/// and as a user otherwise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordKind {
    /// The document's user password.
    User,
    /// The document's owner password.
    Owner,
}

/// How an encrypted document was opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecryptionInfo {
    /// The password that authenticated.
    pub password: PasswordKind,
    /// Standard security handler revision (`/R`, 2..=7; 7 is AES-GCM,
    /// ISO/TS 32003). For a file encrypted for certificates, the revision
    /// with the same cipher.
    pub revision: u8,
    /// The `/P` value as permissions (what the user password allows).
    pub permissions: Permissions,
    /// The matching algorithm for re-encryption, `None` for identity crypt filters.
    pub algorithm: Option<EncryptionAlgorithm>,
    /// `/EncryptMetadata`.
    pub encrypt_metadata: bool,
}

/// How one class of data (strings, streams, or a named crypt filter) is
/// encrypted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CryptMethod {
    Identity,
    Rc4,
    AesV2,
    AesV3,
    /// AES-256 in Galois/Counter Mode (ISO/TS 32003): a 12-byte nonce, the
    /// ciphertext, then a 16-byte tag.
    AesV4,
}

/// A ready-to-use decryptor holding the file key.
pub(crate) struct SecurityHandler {
    key: Vec<u8>,
    // AESV3 and AESV4 use the file key itself for every object, so its key
    // schedule is expanded once, here, and not once per string and stream.
    file_cipher: Option<Box<aes::Aes>>,
    strings: CryptMethod,
    streams: CryptMethod,
    /// `/EFF`: the method for embedded file streams that name no crypt
    /// filter of their own; `None` when they follow `/StmF`.
    embedded_files: Option<CryptMethod>,
    named: Vec<(Vec<u8>, CryptMethod)>,
    permissions_verified: Option<bool>,
    encrypt_metadata: bool,
    password: PasswordKind,
    revision: u8,
    permissions: i64,
    algorithm: Option<EncryptionAlgorithm>,
    integrity: integrity::IntegrityState,
}

fn bytes_of<'a>(dict: &'a Dictionary<'_>, key: &[u8]) -> &'a [u8] {
    dict.get(key).and_then(Object::as_str).unwrap_or(&[])
}

impl SecurityHandler {
    /// Validates `password` (user first, then owner) against the
    /// encryption dictionary and derives the file key.
    pub(crate) fn new(encrypt: &Dictionary<'_>, first_id: &[u8], password: &[u8]) -> Result<Self> {
        recipients::refuse_password(encrypt)?;
        if encrypt.get(b"Filter").and_then(Object::as_name).ok() != Some(b"Standard".as_slice()) {
            return Err(Error::Unsupported("non-standard security handler"));
        }
        let version = encrypt.get(b"V").and_then(Object::as_i64).unwrap_or(0);
        let revision = encrypt
            .get(b"R")
            .and_then(Object::as_i64)
            .map_err(|_| Error::Decryption("missing /R"))?;
        let encrypt_metadata = encrypt
            .get(b"EncryptMetadata")
            .and_then(Object::as_bool)
            .unwrap_or(true);
        let length_bits = encrypt
            .get(b"Length")
            .and_then(Object::as_i64)
            .unwrap_or(40);

        let mut embedded_files = None;
        let (strings, streams, named, key_length) = match version {
            1 => (CryptMethod::Rc4, CryptMethod::Rc4, Vec::new(), 5),
            2 => {
                let bytes = usize::try_from(length_bits / 8).unwrap_or(5).clamp(5, 16);
                (CryptMethod::Rc4, CryptMethod::Rc4, Vec::new(), bytes)
            }
            4..=6 => {
                let named = crypt_filters(encrypt)?;
                let lookup = |key: &[u8]| -> Result<CryptMethod> {
                    let name = encrypt
                        .get(key)
                        .and_then(Object::as_name)
                        .unwrap_or(b"Identity");
                    find_method(&named, name)
                };
                let key_length = if version == 4 { 16 } else { 32 };
                if encrypt.has(b"EFF") {
                    embedded_files = Some(lookup(b"EFF")?);
                }
                (lookup(b"StrF")?, lookup(b"StmF")?, named, key_length)
            }
            _ => return Err(Error::Unsupported("encryption algorithm version")),
        };
        let params = StandardParams {
            revision,
            key_length,
            owner: bytes_of(encrypt, b"O"),
            user: bytes_of(encrypt, b"U"),
            owner_encrypted: bytes_of(encrypt, b"OE"),
            user_encrypted: bytes_of(encrypt, b"UE"),
            permissions: encrypt.get(b"P").and_then(Object::as_i64).unwrap_or(0),
            first_id,
            encrypt_metadata,
        };
        // `/V 5` goes with revisions 5 and 6, `/V 6` (AES-GCM, ISO/TS 32003)
        // with revision 7.
        if (version == 5) != matches!(revision, 5 | 6) || (version == 6) != (revision == 7) {
            return Err(Error::Unsupported("inconsistent /V and /R"));
        }
        let (key, password_kind) = standard::file_key(&params, password)?;
        let revision = u8::try_from(revision)
            .map_err(|_| Error::Unsupported("standard security handler revision"))?;
        debug_assert!((2..=7).contains(&revision));
        let algorithm = match (version, streams) {
            (_, CryptMethod::Identity) => None,
            (1, _) => Some(EncryptionAlgorithm::Rc4_40),
            (2, _) => Some(if key_length == 5 {
                EncryptionAlgorithm::Rc4_40
            } else {
                EncryptionAlgorithm::Rc4_128
            }),
            (4, CryptMethod::AesV2) => Some(EncryptionAlgorithm::Aes128),
            (4, CryptMethod::Rc4) => Some(EncryptionAlgorithm::Rc4_128),
            (5, _) => Some(EncryptionAlgorithm::Aes256),
            (6, _) => Some(EncryptionAlgorithm::Aes256Gcm),
            _ => None,
        };
        // `/V` fixes the key length.
        assert_eq!(key.len(), key_length);
        let file_cipher = if version >= 5 {
            aes::Aes::new(&key).ok().map(Box::new)
        } else {
            None
        };
        let permissions_verified = file_cipher.as_deref().map(|cipher| {
            permissions_match(
                cipher,
                bytes_of(encrypt, b"Perms"),
                params.permissions,
                encrypt_metadata,
            )
        });
        // ISO/TS 32004: a salt in the encryption dictionary, or permission
        // bit 13 clear, says that the file carries an integrity code.
        let salt = bytes_of(encrypt, b"KDFSalt");
        let integrity = integrity::IntegrityState {
            key: (version >= 5 && !salt.is_empty())
                .then(|| integrity::WrappingKey::derive(&key, salt))
                .flatten(),
            required: version >= 5
                && (!salt.is_empty()
                    || params.permissions & i64::from(write::P_INTEGRITY_OPTIONAL) == 0),
        };
        Ok(Self {
            key,
            file_cipher,
            strings,
            streams,
            embedded_files,
            named,
            permissions_verified,
            encrypt_metadata,
            password: password_kind,
            revision,
            permissions: params.permissions,
            algorithm,
            integrity,
        })
    }

    pub(crate) const fn integrity(&self) -> integrity::IntegrityState {
        self.integrity
    }

    pub(crate) fn info(&self) -> DecryptionInfo {
        DecryptionInfo {
            password: self.password,
            revision: self.revision,
            permissions: Permissions::from_p(self.permissions),
            algorithm: self.algorithm,
            encrypt_metadata: self.encrypt_metadata,
        }
    }

    /// Whether `/Perms` agrees with `/P` and `/EncryptMetadata`; `None`
    /// before revision 5, which has no such value.
    pub(crate) const fn permissions_verified(&self) -> Option<bool> {
        self.permissions_verified
    }

    /// Per-object key (Algorithm 1) for RC4 and AESV2; the file key itself
    /// for AESV3 and AESV4.
    fn object_key(&self, (number, generation): ObjectId, method: CryptMethod) -> Vec<u8> {
        debug_assert!(matches!(self.key.len(), 5..=16 | 32));
        if matches!(method, CryptMethod::AesV3 | CryptMethod::AesV4) {
            return self.key.clone();
        }
        let mut hasher = md5::Md5::new();
        hasher.update(&self.key);
        hasher.update(&number.to_le_bytes()[..3]);
        hasher.update(&generation.to_le_bytes());
        if method == CryptMethod::AesV2 {
            hasher.update(b"sAlT");
        }
        let digest = hasher.finalize();
        digest[..(self.key.len() + 5).min(16)].to_vec()
    }

    fn decrypt_bytes(&self, id: ObjectId, method: CryptMethod, data: &[u8]) -> Result<Vec<u8>> {
        match method {
            CryptMethod::Identity => Ok(data.to_vec()),
            CryptMethod::Rc4 => {
                rc4::rc4(&self.object_key(id, method), data).map_err(|_| Error::Decryption("RC4"))
            }
            CryptMethod::AesV4 => {
                // An empty string may be stored as nothing at all.
                if data.is_empty() {
                    return Ok(Vec::new());
                }
                let (Some((nonce, sealed)), Some(cipher)) =
                    (data.split_first_chunk::<GCM_NONCE_LEN>(), &self.file_cipher)
                else {
                    return Err(Error::Decryption("AES-GCM data is too short"));
                };
                // Unlike the CBC methods, this one can tell changed or
                // damaged data from good data, and says so.
                cipher
                    .gcm_decrypt(nonce, &[], sealed)
                    .map_err(|error| match error {
                        pdfc_crypto::CryptoError::AuthenticationFailed => {
                            Error::Decryption("AES-GCM authentication tag does not match")
                        }
                        _ => Error::Decryption("AES-GCM data is too short"),
                    })
            }
            CryptMethod::AesV2 | CryptMethod::AesV3 => {
                let Some((iv, body)) = data.split_first_chunk::<16>() else {
                    // Too short to hold an IV: treat as empty.
                    return Ok(Vec::new());
                };
                if body.is_empty() {
                    return Ok(Vec::new());
                }
                // Bad padding or a damaged length: keep the whole blocks
                // without removing padding rather than failing the load.
                let whole = body.len() - body.len() % 16;
                if let (CryptMethod::AesV3, Some(cipher)) = (method, &self.file_cipher) {
                    if let Ok(plain) = cipher.cbc_decrypt_pkcs7(iv, body) {
                        return Ok(plain);
                    }
                    if whole == 0 {
                        return Ok(Vec::new());
                    }
                    let mut plain = vec![0; whole];
                    cipher
                        .cbc_decrypt_no_padding_into(iv, &body[..whole], &mut plain)
                        .map_err(|_| Error::Decryption("AES"))?;
                    return Ok(plain);
                }
                let key = self.object_key(id, method);
                if let Ok(plain) = aes::cbc_decrypt_pkcs7(&key, iv, body) {
                    return Ok(plain);
                }
                if whole == 0 {
                    return Ok(Vec::new());
                }
                aes::cbc_decrypt_no_padding(&key, iv, &body[..whole])
                    .map_err(|_| Error::Decryption("AES"))
            }
        }
    }

    /// Decrypts every string and stream inside the indirect object `id`.
    ///
    /// This recurses once per nesting level. Loaded objects nest at most
    /// `LoadOptions::max_nesting` deep, as the parser enforces. It stays
    /// recursive because a stream nested in a value (possible in a document
    /// edited before [`crate::Document::decrypt`]) must have its dictionary
    /// decrypted before its content, and that post-order step would need to
    /// hold the dictionary while its values sit on an explicit stack.
    pub(crate) fn decrypt_object(&self, id: ObjectId, object: &mut Object<'_>) -> Result<()> {
        match object {
            Object::String(bytes, _) => {
                *bytes = self.decrypt_bytes(id, self.strings, bytes)?;
            }
            Object::Array(items) => {
                for item in items {
                    self.decrypt_object(id, item)?;
                }
            }
            Object::Dictionary(dict) => {
                let signature = is_signature_dictionary(dict);
                for (key, value) in dict.iter_mut() {
                    if signature && key == b"Contents" {
                        continue;
                    }
                    self.decrypt_object(id, value)?;
                }
            }
            Object::Stream(stream) => {
                for (_, value) in stream.dict.iter_mut() {
                    self.decrypt_object(id, value)?;
                }
                let is_metadata = stream.dict.has_type(b"Metadata");
                if is_metadata && !self.encrypt_metadata {
                    return Ok(());
                }
                let method = self.stream_method(&stream.dict)?;
                // `set_content` keeps `/Length` equal to the decrypted size
                // (AES adds an IV and padding, so the stored length is stale).
                let plain = self.decrypt_bytes(id, method, &stream.content)?;
                stream.set_content(plain);
            }
            _ => {}
        }
        Ok(())
    }

    /// Encrypts `data` for object `id`; AES output starts with a fresh IV.
    fn encrypt_bytes(
        &self,
        id: ObjectId,
        method: CryptMethod,
        data: &[u8],
        rng: &mut pdfc_crypto::random::HashDrbg,
    ) -> Vec<u8> {
        match method {
            CryptMethod::Identity => data.to_vec(),
            // Key lengths are 5 to 16 bytes, which RC4 accepts.
            CryptMethod::Rc4 => rc4::rc4(&self.object_key(id, method), data).unwrap_or_default(),
            CryptMethod::AesV4 => {
                // A fresh random nonce per string and stream. Random
                // 96-bit nonces are sound for up to 2^32 messages under one
                // key (NIST SP 800-38D section 8.3); a file key encrypts one
                // saved file, which holds far fewer.
                let nonce: [u8; GCM_NONCE_LEN] = rng.bytes();
                let sealed = self
                    .file_cipher
                    .as_ref()
                    .and_then(|cipher| cipher.gcm_encrypt(&nonce, &[], data).ok())
                    .unwrap_or_default();
                debug_assert!(sealed.len() >= aes::GCM_TAG_LEN);
                let mut out = Vec::with_capacity(GCM_NONCE_LEN + sealed.len());
                out.extend_from_slice(&nonce);
                out.extend_from_slice(&sealed);
                out
            }
            CryptMethod::AesV2 | CryptMethod::AesV3 => {
                let iv: [u8; 16] = rng.bytes();
                // Keys are 16 or 32 bytes, which AES accepts.
                let sealed = if let (CryptMethod::AesV3, Some(cipher)) = (method, &self.file_cipher)
                {
                    cipher.cbc_encrypt_pkcs7(&iv, data)
                } else {
                    let key = self.object_key(id, method);
                    aes::cbc_encrypt_pkcs7(&key, &iv, data).unwrap_or_default()
                };
                debug_assert!(sealed.len() >= 16);
                let mut out = Vec::with_capacity(16 + sealed.len());
                out.extend_from_slice(&iv);
                out.extend_from_slice(&sealed);
                out
            }
        }
    }

    /// Encrypts every string and stream inside the indirect object `id`
    /// (recursing once per nesting level, as [`Self::decrypt_object`]).
    fn encrypt_object(
        &self,
        id: ObjectId,
        object: &mut Object<'_>,
        rng: &mut pdfc_crypto::random::HashDrbg,
    ) {
        match object {
            Object::String(bytes, _) => {
                *bytes = self.encrypt_bytes(id, self.strings, bytes, rng);
            }
            Object::Array(items) => {
                for item in items {
                    self.encrypt_object(id, item, rng);
                }
            }
            Object::Dictionary(dict) => {
                let signature = is_signature_dictionary(dict);
                for (key, value) in dict.iter_mut() {
                    if signature && key == b"Contents" {
                        continue;
                    }
                    self.encrypt_object(id, value, rng);
                }
            }
            Object::Stream(stream) => {
                for (_, value) in stream.dict.iter_mut() {
                    self.encrypt_object(id, value, rng);
                }
                if stream.dict.has_type(b"XRef")
                    || (stream.dict.has_type(b"Metadata") && !self.encrypt_metadata)
                {
                    return;
                }
                let method = self.stream_method(&stream.dict).unwrap_or_else(|_| {
                    // It names a crypt filter of the file it came from.
                    drop_crypt_filter(&mut stream.dict);
                    self.streams
                });
                let sealed = self.encrypt_bytes(id, method, &stream.content, rng);
                stream.set_content(sealed);
            }
            _ => {}
        }
    }

    /// The method for a stream: a leading `/Crypt` filter names its own
    /// crypt filter, otherwise `/StmF` applies.
    fn stream_method(&self, dict: &Dictionary<'_>) -> Result<CryptMethod> {
        let first_filter = match dict.get(b"Filter") {
            Ok(Object::Name(name)) => Some(name.as_slice()),
            Ok(Object::Array(items)) => items.first().and_then(|o| o.as_name().ok()),
            _ => None,
        };
        if first_filter != Some(b"Crypt".as_slice()) {
            // One lookup, and only in files that set `/EFF`.
            if let Some(method) = self.embedded_files
                && dict.has_type(b"EmbeddedFile")
            {
                return Ok(method);
            }
            return Ok(self.streams);
        }
        let params = match dict.get(b"DecodeParms") {
            Ok(Object::Dictionary(params)) => Some(params),
            Ok(Object::Array(items)) => items.first().and_then(|o| o.as_dict().ok()),
            _ => None,
        };
        let name = params
            .and_then(|p| p.get(b"Name").ok())
            .and_then(|o| o.as_name().ok())
            .unwrap_or(b"Identity");
        find_method(&self.named, name)
    }
}

/// Removes a leading `/Crypt` filter and its parameters.
fn drop_crypt_filter(dict: &mut Dictionary<'_>) {
    for key in [&b"Filter"[..], b"DecodeParms"] {
        match dict.get_mut(key) {
            Ok(Object::Array(items)) if items.len() > 1 => {
                items.remove(0);
            }
            _ => {
                dict.remove(key);
            }
        }
    }
}

/// `true` for a signature dictionary, whose `/Contents` holds the signature
/// itself and is the one string that is never encrypted
/// (ISO 32000-2 §7.6.2). The test is the `/ByteRange` that every signature
/// dictionary has; a signature field's value is always a dictionary of its
/// own, so the test costs one lookup per dictionary.
fn is_signature_dictionary(dict: &Dictionary<'_>) -> bool {
    dict.has(b"ByteRange") && dict.has(b"Contents")
}

/// Algorithm 13: decrypts `/Perms` with the file key and compares it with
/// the unencrypted `/P` and `/EncryptMetadata`.
fn permissions_match(cipher: &aes::Aes, perms: &[u8], p: i64, encrypt_metadata: bool) -> bool {
    let Some(block) = perms.first_chunk::<16>() else {
        return false;
    };
    let mut block = *block;
    cipher.decrypt_block(&mut block);
    let flag = if encrypt_metadata { b'T' } else { b'F' };
    block[9..12] == *b"adb" && block[..4] == (p as u32).to_le_bytes() && block[8] == flag
}

/// Reads the `/CF` dictionary of a version 4 or 5 encryption dictionary.
fn crypt_filters(encrypt: &Dictionary<'_>) -> Result<Vec<(Vec<u8>, CryptMethod)>> {
    let Ok(Object::Dictionary(filters)) = encrypt.get(b"CF") else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for (name, value) in filters.iter() {
        let Ok(filter) = value.as_dict() else {
            continue;
        };
        let method = match filter
            .get(b"CFM")
            .and_then(Object::as_name)
            .unwrap_or(b"None")
        {
            b"None" => CryptMethod::Identity,
            b"V2" => CryptMethod::Rc4,
            b"AESV2" => CryptMethod::AesV2,
            b"AESV3" => CryptMethod::AesV3,
            b"AESV4" => CryptMethod::AesV4,
            _ => return Err(Error::Unsupported("crypt filter method")),
        };
        out.push((name.to_vec(), method));
    }
    Ok(out)
}

fn find_method(named: &[(Vec<u8>, CryptMethod)], name: &[u8]) -> Result<CryptMethod> {
    if name == b"Identity" {
        return Ok(CryptMethod::Identity);
    }
    named
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, method)| *method)
        .ok_or(Error::Decryption("undefined crypt filter"))
}
