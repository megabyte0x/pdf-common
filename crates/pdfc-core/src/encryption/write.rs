//! Encryption on save with the standard security handler
//! (ISO 32000-2 §7.6.4): RC4 40-bit (revision 2), RC4 128-bit (revision 3),
//! AES-128 (revision 4, `/AESV2`), AES-256 (revision 6, `/AESV3`) and
//! AES-256 in Galois/Counter Mode (revision 7, `/AESV4`, ISO/TS 32003).

use pdfc_crypto::random::HashDrbg;

use crate::dictionary::Dictionary;
use crate::error::Result;
use crate::object::{Object, ObjectId, StringFormat};

use super::integrity::{IntegrityState, SALT_LEN, WrappingKey};
use super::recipients::{self, CertificateEncryption};
use super::standard::{self, ModernRequest, ModernSalts, ModernValues};
use super::{CryptMethod, PasswordKind, SecurityHandler};

/// The cipher and security-handler revision to encrypt with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncryptionAlgorithm {
    /// RC4 with a 40-bit key (`/V 1`, `/R 2`). Broken; for legacy readers only.
    Rc4_40,
    /// RC4 with a 128-bit key (`/V 2`, `/R 3`). Broken; for legacy readers only.
    Rc4_128,
    /// AES-128 in CBC mode (`/V 4`, `/R 4`, crypt filter `/AESV2`).
    Aes128,
    /// AES-256 in CBC mode (`/V 5`, `/R 6`, crypt filter `/AESV3`, PDF 2.0).
    Aes256,
    /// AES-256 in Galois/Counter Mode (`/V 6`, `/R 7`, crypt filter
    /// `/AESV4`), the extension to PDF 2.0 of ISO/TS 32003. Every string
    /// and stream carries a tag, so a reader notices changed data; readers
    /// without the extension cannot open the file. The document should be
    /// PDF 2.0 and declare the extension, which `pdfc-ops` does.
    Aes256Gcm,
}

impl EncryptionAlgorithm {
    /// `true` for the two AES-256 algorithms, which share their key
    /// derivation (ISO 32000-2 Algorithms 2.A, 2.B and 8 to 10).
    #[must_use]
    pub const fn is_aes256(self) -> bool {
        matches!(self, Self::Aes256 | Self::Aes256Gcm)
    }

    pub(super) const fn revision(self) -> i64 {
        match self {
            Self::Rc4_40 => 2,
            Self::Rc4_128 => 3,
            Self::Aes128 => 4,
            Self::Aes256 => 6,
            Self::Aes256Gcm => 7,
        }
    }
}

/// User access permissions (ISO 32000-2 Table 22). A reader that opens the
/// document with the user password is expected to honour them; the owner
/// password grants everything.
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Permissions {
    /// Bit 3: print (at low quality when `print_high_quality` is false).
    pub print: bool,
    /// Bit 4: modify contents other than by the operations below.
    pub modify: bool,
    /// Bit 5: copy or extract text and graphics.
    pub copy: bool,
    /// Bit 6: add or modify annotations and fill forms.
    pub annotate: bool,
    /// Bit 9: fill existing form fields (revision 3 and later).
    pub fill_forms: bool,
    /// Bit 10: extract text and graphics for accessibility (revisions 3 and
    /// 4). PDF 2.0 retires the restriction, so revision 6 always allows it.
    pub accessibility: bool,
    /// Bit 11: assemble the document: insert, rotate, delete pages, bookmarks
    /// (revision 3 and later).
    pub assemble: bool,
    /// Bit 12: print at full quality (revision 3 and later).
    pub print_high_quality: bool,
}

/// Bits that are always set in `/P`: 7, 8 and 13 to 32.
const P_RESERVED_ONES: u32 = 0xFFFF_F0C0;
/// Bit 13, which ISO/TS 32004 takes from the reserved ones: set, a file
/// without an integrity code is acceptable; clear, the code is required.
pub(crate) const P_INTEGRITY_OPTIONAL: u32 = 1 << 12;

impl Permissions {
    /// Everything allowed.
    pub const ALL: Self = Self {
        print: true,
        modify: true,
        copy: true,
        annotate: true,
        fill_forms: true,
        accessibility: true,
        assemble: true,
        print_high_quality: true,
    };

    /// Nothing allowed.
    pub const NONE: Self = Self {
        print: false,
        modify: false,
        copy: false,
        annotate: false,
        fill_forms: false,
        accessibility: false,
        assemble: false,
        print_high_quality: false,
    };

    /// The `/P` value for `revision` (bits 9 to 12 are set for revision 2,
    /// which does not define them, and bit 10 for revisions 6 and 7, where
    /// it is always set).
    #[must_use]
    pub fn to_p(self, revision: i64) -> i32 {
        let flags = [
            (self.print, 3),
            (self.modify, 4),
            (self.copy, 5),
            (self.annotate, 6),
            (self.fill_forms || revision == 2, 9),
            // PDF 2.0 retires this restriction: bit 10 is always set.
            (self.accessibility || revision == 2 || revision >= 6, 10),
            (self.assemble || revision == 2, 11),
            (self.print_high_quality || revision == 2, 12),
        ];
        let mut value = P_RESERVED_ONES;
        for (allowed, bit) in flags {
            if allowed {
                value |= 1 << (bit - 1);
            }
        }
        debug_assert_eq!(value & 0b11, 0);
        value as i32
    }

    /// Decodes a `/P` value.
    #[must_use]
    pub fn from_p(value: i64) -> Self {
        let bit = |n: u32| (value >> (n - 1)) & 1 == 1;
        Self {
            print: bit(3),
            modify: bit(4),
            copy: bit(5),
            annotate: bit(6),
            fill_forms: bit(9),
            accessibility: bit(10),
            assemble: bit(11),
            print_high_quality: bit(12),
        }
    }
}

/// How to encrypt a document on save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncryptionSettings {
    /// Cipher and revision.
    pub algorithm: EncryptionAlgorithm,
    /// The password needed to open the document (may be empty). Revisions
    /// 2 to 4 use the first 32 bytes (`PDFDocEncoding`); revision 6 the first
    /// 127 bytes of UTF-8, which ISO 32000-2 expects to be prepared with
    /// `SASLprep` first. This crate uses the bytes as given;
    /// `pdfc_encoding::saslprep` prepares a password, and `pdfc-ops` does
    /// so in its own entry points.
    pub user_password: Vec<u8>,
    /// The password that grants every permission. When empty, the user
    /// password is used in its place: revisions 2 to 4 prescribe that, and
    /// for revision 6 an empty owner password would open the file for
    /// anyone, whatever the user password is.
    pub owner_password: Vec<u8>,
    /// What the user password allows.
    pub permissions: Permissions,
    /// Whether XMP metadata streams are encrypted too (revision 4 and 6).
    pub encrypt_metadata: bool,
    /// Seed for salts, initialisation vectors, the AES-256 file key and a
    /// missing file identifier. `None` seeds from the system (see
    /// `pdfc_crypto::random`); a fixed seed makes the output reproducible.
    pub seed: Option<Vec<u8>>,
    /// Adds an integrity code over the whole file (ISO/TS 32004, an
    /// extension to PDF 2.0), so that a reader with a password can tell
    /// whether the file was changed; [`Document::integrity`] checks it.
    /// Only with the AES-256 algorithms. Readers without the extension
    /// open the file as before and do not look at the code.
    ///
    /// [`Document::integrity`]: crate::Document::integrity
    pub integrity_check: bool,
}

impl EncryptionSettings {
    /// AES-256 with the given passwords and every permission granted.
    #[must_use]
    pub fn aes256(user_password: &[u8], owner_password: &[u8]) -> Self {
        Self {
            algorithm: EncryptionAlgorithm::Aes256,
            user_password: user_password.to_vec(),
            owner_password: owner_password.to_vec(),
            permissions: Permissions::ALL,
            encrypt_metadata: true,
            seed: None,
            integrity_check: false,
        }
    }
}

/// The encryption dictionary, or the revision 6 key derivation still
/// running on its own thread while the objects are encrypted (the file
/// key is random, so object encryption does not wait for it).
enum DictState {
    Ready(Dictionary<'static>),
    Deriving {
        handle: std::thread::JoinHandle<Result<ModernValues>>,
        request: ModernRequest,
    },
}

/// Everything the writer needs to encrypt one output file.
pub(crate) struct Encryptor {
    handler: SecurityHandler,
    rng: HashDrbg,
    dict: DictState,
    /// The two file identifiers for the trailer's `/ID`.
    pub(crate) file_id: [Vec<u8>; 2],
    /// The key for the integrity code and the code's own MAC key, when the
    /// settings ask for one.
    pub(crate) integrity: Option<(WrappingKey, [u8; 32])>,
}

impl Encryptor {
    /// Encrypts as the file that `dict` is the encryption dictionary of,
    /// with the key that `password` gives.
    ///
    /// # Errors
    /// As for [`SecurityHandler::new`].
    pub(crate) fn of_file(dict: &Dictionary<'_>, first_id: &[u8], password: &[u8]) -> Result<Self> {
        let handler = SecurityHandler::new(dict, first_id, password)?;
        let mut rng = HashDrbg::from_entropy();
        let integrity = handler.integrity.key;
        Ok(Self {
            integrity: integrity.map(|wrapping| (wrapping, rng.bytes())),
            handler,
            rng,
            dict: DictState::Ready(dict.clone().into_owned()),
            file_id: [first_id.to_vec(), first_id.to_vec()],
        })
    }

    /// Makes the keys for the holders of certificates.
    pub(crate) fn for_certificates(
        settings: &CertificateEncryption,
        existing_id: Option<&Object<'_>>,
    ) -> Result<Self> {
        let mut rng = settings
            .seed
            .as_deref()
            .map_or_else(HashDrbg::from_entropy, HashDrbg::from_seed);
        let file_id = file_identifiers(existing_id, &mut rng);
        let (handler, dict, integrity) = recipients::create(settings, &mut rng)?;
        Ok(Self {
            handler,
            rng,
            dict: DictState::Ready(dict),
            file_id,
            integrity,
        })
    }

    /// Derives the keys and builds the encryption dictionary. `existing_id`
    /// is the document's current `/ID` array, if any.
    pub(crate) fn new(settings: &EncryptionSettings, existing_id: Option<&Object<'_>>) -> Self {
        let mut rng = settings
            .seed
            .as_deref()
            .map_or_else(HashDrbg::from_entropy, HashDrbg::from_seed);
        let file_id = file_identifiers(existing_id, &mut rng);
        let revision = settings.algorithm.revision();
        let mut p = settings.permissions.to_p(revision);
        let with_code = settings.integrity_check && settings.algorithm.is_aes256();
        if with_code {
            p &= !(P_INTEGRITY_OPTIONAL as i32);
        }
        let p = i64::from(p);
        let mut integrity = None;
        let (dict, key) = if settings.algorithm.is_aes256() {
            let mut request = modern_request(settings, p, &mut rng);
            let key = request.file_key.to_vec();
            if with_code {
                let salt: [u8; SALT_LEN] = rng.bytes();
                request.integrity_salt = Some(salt);
                integrity =
                    WrappingKey::derive(&key, &salt).map(|wrapping| (wrapping, rng.bytes()));
            }
            (start_derivation(request), key)
        } else {
            let (dict, key) = legacy_dictionary(settings, p, &file_id[0], &mut rng);
            (DictState::Ready(dict), key)
        };
        let method = match settings.algorithm {
            EncryptionAlgorithm::Rc4_40 | EncryptionAlgorithm::Rc4_128 => CryptMethod::Rc4,
            EncryptionAlgorithm::Aes128 => CryptMethod::AesV2,
            EncryptionAlgorithm::Aes256 => CryptMethod::AesV3,
            EncryptionAlgorithm::Aes256Gcm => CryptMethod::AesV4,
        };
        let file_cipher = if settings.algorithm.is_aes256() {
            assert_eq!(key.len(), 32);
            pdfc_crypto::aes::Aes::new(&key).ok().map(Box::new)
        } else {
            None
        };
        let handler = SecurityHandler {
            file_cipher,
            key,
            strings: method,
            streams: method,
            embedded_files: None,
            named: Vec::new(),
            permissions_verified: None,
            encrypt_metadata: settings.encrypt_metadata,
            password: PasswordKind::Owner,
            revision: u8::try_from(revision).unwrap_or(6),
            permissions: p,
            algorithm: Some(settings.algorithm),
            integrity: IntegrityState {
                key: integrity.map(|(wrapping, _)| wrapping),
                required: with_code,
            },
        };
        Self {
            handler,
            rng,
            dict,
            file_id,
            integrity,
        }
    }

    /// The encryption dictionary to write (never itself encrypted); waits
    /// for the key derivation when it is still running.
    pub(crate) fn dictionary(&mut self) -> Dictionary<'static> {
        let state = std::mem::replace(&mut self.dict, DictState::Ready(Dictionary::new()));
        let dict = match state {
            DictState::Ready(dict) => dict,
            DictState::Deriving { handle, request } => {
                let values = handle
                    .join()
                    .ok()
                    .and_then(Result::ok)
                    .map_or_else(|| derive(&request), Ok);
                modern_dictionary(&request, values)
            }
        };
        self.dict = DictState::Ready(dict.clone());
        dict
    }

    /// Encrypts every string and stream of the indirect object `id`.
    pub(crate) fn encrypt_object(&mut self, id: ObjectId, object: &mut Object<'_>) {
        self.handler.encrypt_object(id, object, &mut self.rng);
    }

    /// Encrypts raw stream bytes for object `id` (used for generated object
    /// streams).
    pub(crate) fn encrypt_stream_bytes(&mut self, id: ObjectId, data: &[u8]) -> Vec<u8> {
        let method = self.handler.streams;
        self.handler.encrypt_bytes(id, method, data, &mut self.rng)
    }
}

fn file_identifiers(existing: Option<&Object<'_>>, rng: &mut HashDrbg) -> [Vec<u8>; 2] {
    let ids: Vec<Vec<u8>> = existing
        .and_then(|o| o.as_array().ok())
        .map(|items| {
            items
                .iter()
                .filter_map(|o| o.as_str().ok().map(<[u8]>::to_vec))
                .collect()
        })
        .unwrap_or_default();
    match ids.as_slice() {
        [first, second, ..] if !first.is_empty() => [first.clone(), second.clone()],
        [first] if !first.is_empty() => [first.clone(), first.clone()],
        _ => {
            let fresh: [u8; 16] = rng.bytes();
            [fresh.to_vec(), fresh.to_vec()]
        }
    }
}

fn hex(bytes: &[u8]) -> Object<'static> {
    Object::String(bytes.to_vec(), StringFormat::Hexadecimal)
}

fn legacy_dictionary(
    settings: &EncryptionSettings,
    p: i64,
    first_id: &[u8],
    rng: &mut HashDrbg,
) -> (Dictionary<'static>, Vec<u8>) {
    let revision = settings.algorithm.revision();
    let key_length = if revision == 2 { 5 } else { 16 };
    // `encrypt_metadata` only enters the key for revision 4.
    let encrypt_metadata = revision < 4 || settings.encrypt_metadata;
    let values = standard::legacy_values(&standard::LegacyRequest {
        revision,
        key_length,
        user_password: &settings.user_password,
        owner_password: &settings.owner_password,
        permissions: p,
        first_id,
        encrypt_metadata,
        user_padding: rng.bytes(),
    });
    // Lengths are fixed above, so the RC4 calls inside cannot fail.
    let values = values.unwrap_or_else(|_| unreachable!("valid RC4 key lengths"));
    let mut dict = Dictionary::with_capacity(10);
    dict.set("Filter", Object::name("Standard"));
    let version: i64 = match revision {
        2 => 1,
        3 => 2,
        _ => 4,
    };
    dict.set("V", version);
    dict.set("R", revision);
    dict.set("Length", (key_length * 8) as i64);
    if revision == 4 {
        dict.set("CF", crypt_filters(b"AESV2", 16));
        dict.set("StmF", Object::name("StdCF"));
        dict.set("StrF", Object::name("StdCF"));
        if !settings.encrypt_metadata {
            dict.set("EncryptMetadata", false);
        }
    }
    dict.set("O", hex(&values.owner));
    dict.set("U", hex(&values.user));
    dict.set("P", p);
    (dict, values.key)
}

fn modern_request(settings: &EncryptionSettings, p: i64, rng: &mut HashDrbg) -> ModernRequest {
    // An empty owner password would let anyone open the file as its owner
    // without typing anything, whatever the user password is. As in the
    // older revisions, the user password then stands in for it.
    let owner_password = if settings.owner_password.is_empty() {
        &settings.user_password
    } else {
        &settings.owner_password
    };
    ModernRequest {
        gcm: settings.algorithm == EncryptionAlgorithm::Aes256Gcm,
        integrity_salt: None,
        file_key: rng.bytes(),
        user_password: settings.user_password.clone(),
        owner_password: owner_password.clone(),
        permissions: p,
        encrypt_metadata: settings.encrypt_metadata,
        salts: ModernSalts {
            user_validation: rng.bytes(),
            user_key: rng.bytes(),
            owner_validation: rng.bytes(),
            owner_key: rng.bytes(),
            perms_tail: rng.bytes(),
        },
    }
}

/// Runs the key derivation on its own thread, or here when the platform
/// has no threads.
fn start_derivation(request: ModernRequest) -> DictState {
    let job = request.clone();
    if let Ok(handle) = std::thread::Builder::new().spawn(move || standard::modern_values(&job)) {
        DictState::Deriving { handle, request }
    } else {
        let values = derive(&request);
        DictState::Ready(modern_dictionary(&request, values))
    }
}

fn derive(request: &ModernRequest) -> Result<ModernValues> {
    standard::modern_values(request)
}

fn modern_dictionary(request: &ModernRequest, values: Result<ModernValues>) -> Dictionary<'static> {
    // Key and block sizes are fixed, so the AES calls inside cannot fail.
    let values = values.unwrap_or_else(|_| unreachable!("valid AES-256 parameters"));
    let mut dict = Dictionary::with_capacity(12);
    dict.set("Filter", Object::name("Standard"));
    // AES-GCM (ISO/TS 32003) differs only in these three values.
    dict.set("V", if request.gcm { 6 } else { 5 });
    dict.set("R", if request.gcm { 7 } else { 6 });
    dict.set("Length", 256);
    let method: &[u8] = if request.gcm { b"AESV4" } else { b"AESV3" };
    dict.set("CF", crypt_filters(method, 32));
    dict.set("StmF", Object::name("StdCF"));
    dict.set("StrF", Object::name("StdCF"));
    if !request.encrypt_metadata {
        dict.set("EncryptMetadata", false);
    }
    dict.set("O", hex(&values.owner));
    dict.set("U", hex(&values.user));
    dict.set("OE", hex(&values.owner_encrypted));
    dict.set("UE", hex(&values.user_encrypted));
    dict.set("Perms", hex(&values.perms));
    dict.set("P", request.permissions);
    if let Some(salt) = &request.integrity_salt {
        dict.set("KDFSalt", hex(salt));
    }
    dict
}

fn crypt_filters(method: &[u8], length_bytes: i64) -> Dictionary<'static> {
    let mut filter = Dictionary::with_capacity(3);
    filter.set("AuthEvent", Object::name("DocOpen"));
    filter.set("CFM", Object::name(method));
    filter.set("Length", length_bytes);
    let mut filters = Dictionary::with_capacity(1);
    filters.set("StdCF", filter);
    filters
}
