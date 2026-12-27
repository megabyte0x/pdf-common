//! Builds encrypted PDFs for the tests, written from the standard security
//! handler algorithms of ISO 32000-1 §7.6.3 (revisions 2–4: Algorithms 1,
//! 2, 3, 4 and 5) and ISO 32000-2 §7.6.4 (revision 6: Algorithms 2.B, 8, 9
//! and 10), using pdfc-crypto's primitives.

use pdfc_core::{Dictionary, Document, Object, ObjectId, StringFormat};
use pdfc_crypto::{aes, md5, rc4, sha2};

use super::Rng;

/// The 32-byte padding string (ISO 32000-1 §7.6.3.3, Algorithm 2 step a).
pub const PAD: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08,
    0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

/// The first file identifier used by every test document.
pub const FILE_ID: [u8; 16] = *b"pdfc-test-id-016";

/// Permissions value written to `/P`.
pub const PERMISSIONS: i32 = -3904;

/// Which standard-handler configuration to produce.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheme {
    /// V 1, R 2: RC4 with a 40-bit key.
    Rc4_40,
    /// V 2, R 3: RC4 with a 128-bit key.
    Rc4_128,
    /// V 4, R 4: AES-128 (`/AESV2`) crypt filters.
    Aes128,
    /// V 5, R 6: AES-256 (`/AESV3`) crypt filters.
    Aes256,
}

impl Scheme {
    fn revision(self) -> i64 {
        match self {
            Self::Rc4_40 => 2,
            Self::Rc4_128 => 3,
            Self::Aes128 => 4,
            Self::Aes256 => 6,
        }
    }

    fn key_length(self) -> usize {
        match self {
            Self::Rc4_40 => 5,
            Self::Rc4_128 | Self::Aes128 => 16,
            Self::Aes256 => 32,
        }
    }
}

fn padded(password: &[u8]) -> Vec<u8> {
    let mut out = password[..password.len().min(32)].to_vec();
    out.extend_from_slice(&PAD[..32 - out.len()]);
    out
}

fn rc4(key: &[u8], data: &[u8]) -> Vec<u8> {
    rc4::rc4(key, data).expect("valid RC4 key")
}

/// Algorithm 3: the `/O` value for revisions 2–4.
fn owner_value(scheme: Scheme, owner: &[u8], user: &[u8]) -> Vec<u8> {
    let owner = if owner.is_empty() { user } else { owner };
    let n = scheme.key_length();
    let mut hash = md5::digest(&padded(owner));
    if scheme.revision() >= 3 {
        for _ in 0..50 {
            hash = md5::digest(&hash);
        }
    }
    let key = &hash[..n];
    let mut value = rc4(key, &padded(user));
    if scheme.revision() >= 3 {
        for round in 1..=19_u8 {
            let round_key: Vec<u8> = key.iter().map(|b| b ^ round).collect();
            value = rc4(&round_key, &value);
        }
    }
    value
}

/// Algorithm 2: the file key for revisions 2–4.
fn file_key_r4(scheme: Scheme, user: &[u8], owner_value: &[u8], encrypt_metadata: bool) -> Vec<u8> {
    let n = scheme.key_length();
    let mut input = padded(user);
    input.extend_from_slice(owner_value);
    input.extend_from_slice(&PERMISSIONS.to_le_bytes());
    input.extend_from_slice(&FILE_ID);
    if scheme.revision() >= 4 && !encrypt_metadata {
        input.extend_from_slice(&[0xFF; 4]);
    }
    let mut hash = md5::digest(&input);
    if scheme.revision() >= 3 {
        for _ in 0..50 {
            hash = md5::digest(&hash[..n]);
        }
    }
    hash[..n].to_vec()
}

/// Algorithms 4 (revision 2) and 5 (revisions 3–4): the `/U` value.
fn user_value_r4(scheme: Scheme, key: &[u8]) -> Vec<u8> {
    if scheme.revision() == 2 {
        return rc4(key, &PAD);
    }
    let mut input = PAD.to_vec();
    input.extend_from_slice(&FILE_ID);
    let mut value = rc4(key, &md5::digest(&input));
    for round in 1..=19_u8 {
        let round_key: Vec<u8> = key.iter().map(|b| b ^ round).collect();
        value = rc4(&round_key, &value);
    }
    // Arbitrary padding to 32 bytes.
    value.extend_from_slice(&[0xA5; 16]);
    value
}

/// Algorithm 2.B (ISO 32000-2 §7.6.4.3.4): the revision 6 password hash.
pub fn hash_2b(password: &[u8], salt: &[u8], user_data: &[u8]) -> [u8; 32] {
    let mut first = password.to_vec();
    first.extend_from_slice(salt);
    first.extend_from_slice(user_data);
    let mut k: Vec<u8> = sha2::sha256(&first).to_vec();
    let mut round: u32 = 0;
    loop {
        let mut sequence = password.to_vec();
        sequence.extend_from_slice(&k);
        sequence.extend_from_slice(user_data);
        let k1 = sequence.repeat(64);
        let mut iv = [0_u8; 16];
        iv.copy_from_slice(&k[16..32]);
        let e = aes::cbc_encrypt_no_padding(&k[..16], &iv, &k1).expect("AES-128-CBC");
        let modulo: u32 = e[..16].iter().map(|&b| u32::from(b)).sum::<u32>() % 3;
        k = match modulo {
            0 => sha2::sha256(&e).to_vec(),
            1 => sha2::sha384(&e).to_vec(),
            _ => sha2::sha512(&e).to_vec(),
        };
        round += 1;
        let last = u32::from(*e.last().expect("non-empty"));
        // Rounds 0..=63 always run; afterwards stop once the last byte of
        // E is at most (round number - 32).
        if round >= 64 && last + 32 <= round {
            break;
        }
    }
    let mut out = [0_u8; 32];
    out.copy_from_slice(&k[..32]);
    out
}

/// What the encryption dictionary and object encryption need.
pub struct Security {
    scheme: Scheme,
    key: Vec<u8>,
    dict: Dictionary<'static>,
    encrypt_metadata: bool,
    rng: Rng,
}

impl Security {
    /// Derives keys and the encryption dictionary for the given passwords.
    pub fn new(scheme: Scheme, user: &[u8], owner: &[u8], encrypt_metadata: bool) -> Self {
        let mut rng = Rng::new(0x00C0_FFEE ^ scheme.revision() as u64);
        let mut dict = Dictionary::new();
        dict.set("Filter", Object::name("Standard"));
        dict.set("P", Object::Integer(i64::from(PERMISSIONS)));
        let hex = |bytes: Vec<u8>| Object::String(bytes, StringFormat::Hexadecimal);
        let key = match scheme {
            Scheme::Rc4_40 | Scheme::Rc4_128 | Scheme::Aes128 => {
                let o = owner_value(scheme, owner, user);
                let key = file_key_r4(scheme, user, &o, encrypt_metadata);
                let u = user_value_r4(scheme, &key);
                let (v, length) = match scheme {
                    Scheme::Rc4_40 => (1, 40),
                    Scheme::Rc4_128 => (2, 128),
                    _ => (4, 128),
                };
                dict.set("V", Object::Integer(v));
                dict.set("R", Object::Integer(scheme.revision()));
                dict.set("Length", Object::Integer(length));
                dict.set("O", hex(o));
                dict.set("U", hex(u));
                if scheme == Scheme::Aes128 {
                    dict.set("CF", crypt_filters("AESV2", 16));
                    dict.set("StmF", Object::name("StdCF"));
                    dict.set("StrF", Object::name("StdCF"));
                    dict.set("EncryptMetadata", Object::Boolean(encrypt_metadata));
                }
                key
            }
            Scheme::Aes256 => {
                let key = rng.bytes(32);
                let (user_validation, user_key_salt) = (rng.bytes(8), rng.bytes(8));
                let mut u = hash_2b(user, &user_validation, &[]).to_vec();
                u.extend_from_slice(&user_validation);
                u.extend_from_slice(&user_key_salt);
                let ue = aes::cbc_encrypt_no_padding(
                    &hash_2b(user, &user_key_salt, &[]),
                    &[0; 16],
                    &key,
                )
                .expect("AES-256");
                let owner = if owner.is_empty() { user } else { owner };
                let (owner_validation, owner_key_salt) = (rng.bytes(8), rng.bytes(8));
                let mut o = hash_2b(owner, &owner_validation, &u).to_vec();
                o.extend_from_slice(&owner_validation);
                o.extend_from_slice(&owner_key_salt);
                let oe = aes::cbc_encrypt_no_padding(
                    &hash_2b(owner, &owner_key_salt, &u),
                    &[0; 16],
                    &key,
                )
                .expect("AES-256");
                // Algorithm 10: /Perms.
                let mut perms = [0_u8; 16];
                perms[..4].copy_from_slice(&PERMISSIONS.to_le_bytes());
                perms[4..8].copy_from_slice(&[0xFF; 4]);
                perms[8] = if encrypt_metadata { b'T' } else { b'F' };
                perms[9..12].copy_from_slice(b"adb");
                aes::Aes::new(&key)
                    .expect("AES-256")
                    .encrypt_block(&mut perms);
                dict.set("V", Object::Integer(5));
                dict.set("R", Object::Integer(6));
                dict.set("Length", Object::Integer(256));
                dict.set("O", hex(o));
                dict.set("U", hex(u));
                dict.set("OE", hex(oe));
                dict.set("UE", hex(ue));
                dict.set("Perms", hex(perms.to_vec()));
                dict.set("CF", crypt_filters("AESV3", 32));
                dict.set("StmF", Object::name("StdCF"));
                dict.set("StrF", Object::name("StdCF"));
                dict.set("EncryptMetadata", Object::Boolean(encrypt_metadata));
                key
            }
        };
        Self {
            scheme,
            key,
            dict,
            encrypt_metadata,
            rng,
        }
    }

    /// The `/Encrypt` dictionary.
    pub fn dict(&self) -> &Dictionary<'static> {
        &self.dict
    }

    /// Algorithm 1: the per-object key (the file key itself for AES-256).
    fn object_key(&self, (number, generation): ObjectId) -> Vec<u8> {
        if self.scheme == Scheme::Aes256 {
            return self.key.clone();
        }
        let mut input = self.key.clone();
        input.extend_from_slice(&number.to_le_bytes()[..3]);
        input.extend_from_slice(&generation.to_le_bytes());
        if self.scheme == Scheme::Aes128 {
            input.extend_from_slice(b"sAlT");
        }
        let n = (self.key.len() + 5).min(16);
        md5::digest(&input)[..n].to_vec()
    }

    /// Encrypts `data` belonging to object `id`.
    pub fn encrypt_bytes(&mut self, id: ObjectId, data: &[u8]) -> Vec<u8> {
        let key = self.object_key(id);
        match self.scheme {
            Scheme::Rc4_40 | Scheme::Rc4_128 => rc4(&key, data),
            Scheme::Aes128 | Scheme::Aes256 => {
                let mut iv = [0_u8; 16];
                iv.copy_from_slice(&self.rng.bytes(16));
                let mut out = iv.to_vec();
                out.extend(aes::cbc_encrypt_pkcs7(&key, &iv, data).expect("AES-CBC"));
                out
            }
        }
    }

    /// Encrypts every string and stream inside the indirect object `id`.
    pub fn encrypt_object(&mut self, id: ObjectId, object: &mut Object<'_>) {
        match object {
            Object::String(bytes, format) => {
                *bytes = self.encrypt_bytes(id, bytes);
                // Ciphertext is binary: keep it readable in the file.
                *format = StringFormat::Hexadecimal;
            }
            Object::Array(items) => {
                for item in items {
                    self.encrypt_object(id, item);
                }
            }
            Object::Dictionary(dict) => {
                for (_, value) in dict.iter_mut() {
                    self.encrypt_object(id, value);
                }
            }
            Object::Stream(stream) => {
                for (_, value) in stream.dict.iter_mut() {
                    self.encrypt_object(id, value);
                }
                if stream.dict.has_type(b"Metadata") && !self.encrypt_metadata {
                    return;
                }
                let content = self.encrypt_bytes(id, &stream.content);
                stream.set_content(content);
            }
            _ => {}
        }
    }
}

fn crypt_filters(method: &str, length: i64) -> Object<'static> {
    Object::Dictionary(Dictionary::from_iter([(
        "StdCF",
        Object::Dictionary(Dictionary::from_iter([
            ("CFM", Object::name(method)),
            ("AuthEvent", Object::name("DocOpen")),
            ("Length", Object::Integer(length)),
        ])),
    )]))
}

/// Encrypts a copy of `doc` and serialises it with a classic table.
pub fn encrypt_document(
    doc: &Document<'_>,
    scheme: Scheme,
    user: &[u8],
    owner: &[u8],
    encrypt_metadata: bool,
) -> Vec<u8> {
    let mut security = Security::new(scheme, user, owner, encrypt_metadata);
    let mut encrypted = doc.clone();
    let ids: Vec<ObjectId> = encrypted.objects.keys().copied().collect();
    for id in ids {
        let object = encrypted.objects.get_mut(&id).expect("listed id");
        security.encrypt_object(id, object);
    }
    let encrypt_id = encrypted.add_object(security.dict().clone());
    encrypted.trailer.set("Encrypt", encrypt_id);
    encrypted.trailer.set(
        "ID",
        Object::Array(vec![
            Object::String(FILE_ID.to_vec(), StringFormat::Hexadecimal),
            Object::String(FILE_ID.to_vec(), StringFormat::Hexadecimal),
        ]),
    );
    encrypted.save()
}
