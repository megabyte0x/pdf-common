//! Standard security handler key derivation (ISO 32000-1 §7.6.3,
//! ISO 32000-2 §7.6.4): revisions 2–4 (MD5/RC4) and 5–6 (SHA-2/AES-256).

use pdfc_crypto::{aes, constant_time_eq, md5, rc4, sha2};

use crate::encryption::PasswordKind;
use crate::error::{Error, Result};

/// The 32-byte padding string of Algorithm 2, step (a).
const PAD: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08,
    0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

/// Values from the encryption dictionary needed to derive the file key.
pub(crate) struct StandardParams<'a> {
    pub(crate) revision: i64,
    /// Key length in bytes (5..=16 for revisions 2–4, 32 for 5–6).
    pub(crate) key_length: usize,
    pub(crate) owner: &'a [u8],
    pub(crate) user: &'a [u8],
    pub(crate) owner_encrypted: &'a [u8],
    pub(crate) user_encrypted: &'a [u8],
    pub(crate) permissions: i64,
    pub(crate) first_id: &'a [u8],
    pub(crate) encrypt_metadata: bool,
}

fn crypto_error(_: pdfc_crypto::CryptoError) -> Error {
    Error::Decryption("invalid key or data length")
}

/// Derives the file encryption key, trying `password` first as the user
/// password and then as the owner password.
pub(crate) fn file_key(
    params: &StandardParams<'_>,
    password: &[u8],
) -> Result<(Vec<u8>, PasswordKind)> {
    match params.revision {
        2..=4 => {
            if let Some(key) = user_key_r4(params, password)? {
                return Ok((key, PasswordKind::User));
            }
            let user_password = owner_to_user_password_r4(params, password)?;
            user_key_r4(params, &user_password)?
                .map(|key| (key, PasswordKind::Owner))
                .ok_or(Error::Decryption("incorrect password"))
        }
        5..=7 => {
            // Revision 7 (AES-GCM, ISO/TS 32003) derives its key as
            // revision 6 does.
            // SASLprep normalisation is not applied; passwords are used as
            // given (UTF-8), truncated to 127 bytes.
            let password = &password[..password.len().min(127)];
            if let Some(key) = user_key_r6(params, password)? {
                return Ok((key, PasswordKind::User));
            }
            owner_key_r6(params, password)?
                .map(|key| (key, PasswordKind::Owner))
                .ok_or(Error::Decryption("incorrect password"))
        }
        _ => Err(Error::Unsupported("standard security handler revision")),
    }
}

fn padded(password: &[u8]) -> [u8; 32] {
    let mut out = PAD;
    let used = password.len().min(32);
    out[..used].copy_from_slice(&password[..used]);
    out[used..].copy_from_slice(&PAD[..32 - used]);
    out
}

/// Algorithm 2: the file key computed from a (user) password.
fn key_from_password_r4(params: &StandardParams<'_>, password: &[u8]) -> Vec<u8> {
    let mut hasher = md5::Md5::new();
    hasher.update(&padded(password));
    hasher.update(&params.owner[..params.owner.len().min(32)]);
    hasher.update(&(params.permissions as u32).to_le_bytes());
    hasher.update(params.first_id);
    if params.revision >= 4 && !params.encrypt_metadata {
        hasher.update(&[0xFF; 4]);
    }
    let mut digest = hasher.finalize();
    let length = params.key_length;
    // Revisions 2 to 4 use RC4 or AES-128 keys of 5 to 16 bytes.
    assert!(length >= 5 && length <= digest.len());
    if params.revision >= 3 {
        for _ in 0..50 {
            digest = md5::digest(&digest[..length]);
        }
    }
    digest[..length].to_vec()
}

/// Algorithms 4/5/6: returns the key if `password` is the user password.
fn user_key_r4(params: &StandardParams<'_>, password: &[u8]) -> Result<Option<Vec<u8>>> {
    let key = key_from_password_r4(params, password);
    let matches = if params.revision == 2 {
        let computed = rc4::rc4(&key, &PAD).map_err(crypto_error)?;
        params.user.len() >= 32 && constant_time_eq(&computed, &params.user[..32])
    } else {
        let mut hasher = md5::Md5::new();
        hasher.update(&PAD);
        hasher.update(params.first_id);
        let value = rc4_rounds(&key, &hasher.finalize())?;
        params.user.len() >= 16 && constant_time_eq(&value[..16], &params.user[..16])
    };
    Ok(matches.then_some(key))
}

/// Algorithm 7: recovers the user password from the owner password.
fn owner_to_user_password_r4(params: &StandardParams<'_>, password: &[u8]) -> Result<Vec<u8>> {
    let mut digest = md5::digest(&padded(password));
    if params.revision >= 3 {
        for _ in 0..50 {
            digest = md5::digest(&digest);
        }
    }
    assert!(params.key_length >= 5 && params.key_length <= digest.len());
    let key = &digest[..params.key_length];
    let owner = &params.owner[..params.owner.len().min(32)];
    if params.revision == 2 {
        return rc4::rc4(key, owner).map_err(crypto_error);
    }
    rc4_rounds(key, owner)
}

/// RC4 twenty times over, with `key` and then with 1, 2, … 19 added to each
/// of its bytes by XOR (Algorithms 3, 5 and 7).
///
/// RC4 only XORs a keystream into its input, so the rounds can run side by
/// side and in any order, which makes this its own inverse.
fn rc4_rounds(key: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    let keys: Vec<Vec<u8>> = (0..20_u8)
        .map(|round| key.iter().map(|b| b ^ round).collect())
        .collect();
    let zeros = vec![0; data.len()];
    let messages: Vec<(&[u8], &[u8])> = keys.iter().map(|key| (&key[..], &zeros[..])).collect();
    let mut out = data.to_vec();
    for keystream in rc4::rc4_each(&messages).map_err(crypto_error)? {
        for (byte, mask) in out.iter_mut().zip(keystream) {
            *byte ^= mask;
        }
    }
    Ok(out)
}

/// Algorithm 2.A for the user password (revisions 5 and 6).
fn user_key_r6(params: &StandardParams<'_>, password: &[u8]) -> Result<Option<Vec<u8>>> {
    let user = params.user;
    if user.len() < 48 || params.user_encrypted.len() < 32 {
        return Err(Error::Decryption("malformed /U or /UE"));
    }
    let hash = hash_r6(params.revision, password, &user[32..40], &[])?;
    if !constant_time_eq(&hash, &user[..32]) {
        return Ok(None);
    }
    let intermediate = hash_r6(params.revision, password, &user[40..48], &[])?;
    let key = aes::cbc_decrypt_no_padding(&intermediate, &[0; 16], &params.user_encrypted[..32])
        .map_err(crypto_error)?;
    Ok(Some(key))
}

/// Algorithm 2.A for the owner password (revisions 5 and 6).
fn owner_key_r6(params: &StandardParams<'_>, password: &[u8]) -> Result<Option<Vec<u8>>> {
    let (owner, user) = (params.owner, params.user);
    if owner.len() < 48 || user.len() < 48 || params.owner_encrypted.len() < 32 {
        return Err(Error::Decryption("malformed /O or /OE"));
    }
    let hash = hash_r6(params.revision, password, &owner[32..40], &user[..48])?;
    if !constant_time_eq(&hash, &owner[..32]) {
        return Ok(None);
    }
    let intermediate = hash_r6(params.revision, password, &owner[40..48], &user[..48])?;
    let key = aes::cbc_decrypt_no_padding(&intermediate, &[0; 16], &params.owner_encrypted[..32])
        .map_err(crypto_error)?;
    Ok(Some(key))
}

/// Algorithm 2.B runs at least this many rounds.
const HASH_ROUNDS_MIN: usize = 64;
/// Algorithm 2.B stops once the last byte of a round's output plus 32 is at
/// most the round number; a byte is at most 255, so it stops by this round.
const HASH_ROUNDS_MAX: usize = 255 + 32;

const _: () = assert!(HASH_ROUNDS_MAX >= HASH_ROUNDS_MIN);

/// The password hash: SHA-256 for revision 5, Algorithm 2.B for revision 6.
fn hash_r6(revision: i64, password: &[u8], salt: &[u8], user_data: &[u8]) -> Result<[u8; 32]> {
    let mut hasher = sha2::Sha256::new();
    hasher.update(password);
    hasher.update(salt);
    hasher.update(user_data);
    let mut k = Vec::with_capacity(64);
    k.extend_from_slice(&hasher.finalize());
    if revision == 5 {
        return Ok(first_32(&k));
    }
    // Names follow Algorithm 2.B (K, K1, E). The buffers are reused across
    // rounds.
    let mut block = Vec::with_capacity(password.len() + 64 + user_data.len());
    let mut k1 = Vec::with_capacity(block.capacity() * 64);
    let mut finished = false;
    for round in 1..=HASH_ROUNDS_MAX {
        block.clear();
        block.extend_from_slice(password);
        block.extend_from_slice(&k);
        block.extend_from_slice(user_data);
        k1.clear();
        for _ in 0..64 {
            k1.extend_from_slice(&block);
        }
        let mut iv = [0_u8; 16];
        iv.copy_from_slice(&k[16..32]);
        let e = aes::cbc_encrypt_no_padding(&k[..16], &iv, &k1).map_err(crypto_error)?;
        let selector = e[..16].iter().map(|&b| u32::from(b)).sum::<u32>() % 3;
        k.clear();
        match selector {
            0 => k.extend_from_slice(&sha2::sha256(&e)),
            1 => k.extend_from_slice(&sha2::sha384(&e)),
            _ => k.extend_from_slice(&sha2::sha512(&e)),
        }
        debug_assert!(k.len() >= 32);
        let last = usize::from(e.last().copied().unwrap_or(0));
        if round >= HASH_ROUNDS_MIN && last + 32 <= round {
            finished = true;
            break;
        }
    }
    assert!(finished);
    Ok(first_32(&k))
}

fn first_32(bytes: &[u8]) -> [u8; 32] {
    let mut out = [0_u8; 32];
    out.copy_from_slice(&bytes[..32]);
    out
}

// ----- writing ------------------------------------------------------------------

/// The `/O`, `/U` values and file key for revisions 2 to 4.
pub(crate) struct LegacyValues {
    pub(crate) owner: [u8; 32],
    pub(crate) user: [u8; 32],
    pub(crate) key: Vec<u8>,
}

/// Inputs of [`legacy_values`].
#[derive(Clone, Copy)]
pub(crate) struct LegacyRequest<'r> {
    pub(crate) revision: i64,
    pub(crate) key_length: usize,
    pub(crate) user_password: &'r [u8],
    pub(crate) owner_password: &'r [u8],
    pub(crate) permissions: i64,
    pub(crate) first_id: &'r [u8],
    pub(crate) encrypt_metadata: bool,
    pub(crate) user_padding: [u8; 16],
}

/// Algorithms 2, 3, 4 and 5: computes `/O`, `/U` and the file key for
/// revision 2, 3 or 4. `user_padding` fills the arbitrary second half of a
/// revision 3/4 `/U` value.
pub(crate) fn legacy_values(request: &LegacyRequest<'_>) -> Result<LegacyValues> {
    let LegacyRequest {
        revision,
        key_length,
        user_password,
        owner_password,
        permissions,
        first_id,
        encrypt_metadata,
        user_padding,
    } = *request;
    assert!(matches!(revision, 2..=4));
    assert!((5..=16).contains(&key_length));
    let owner_password = if owner_password.is_empty() {
        user_password
    } else {
        owner_password
    };
    let owner = owner_value_r4(revision, key_length, user_password, owner_password)?;
    let params = StandardParams {
        revision,
        key_length,
        owner: &owner,
        user: &[],
        owner_encrypted: &[],
        user_encrypted: &[],
        permissions,
        first_id,
        encrypt_metadata,
    };
    let key = key_from_password_r4(&params, user_password);
    let mut user = [0_u8; 32];
    if revision == 2 {
        user.copy_from_slice(&rc4::rc4(&key, &PAD).map_err(crypto_error)?);
    } else {
        let mut hasher = md5::Md5::new();
        hasher.update(&PAD);
        hasher.update(first_id);
        let value = rc4_rounds(&key, &hasher.finalize())?;
        user[..16].copy_from_slice(&value);
        user[16..].copy_from_slice(&user_padding);
    }
    Ok(LegacyValues { owner, user, key })
}

/// Algorithm 3: the `/O` value.
fn owner_value_r4(
    revision: i64,
    key_length: usize,
    user_password: &[u8],
    owner_password: &[u8],
) -> Result<[u8; 32]> {
    let mut digest = md5::digest(&padded(owner_password));
    if revision >= 3 {
        for _ in 0..50 {
            digest = md5::digest(&digest);
        }
    }
    let key = &digest[..key_length];
    let user_password = padded(user_password);
    let value = if revision >= 3 {
        rc4_rounds(key, &user_password)?
    } else {
        rc4::rc4(key, &user_password).map_err(crypto_error)?
    };
    let mut owner = [0_u8; 32];
    owner.copy_from_slice(&value);
    Ok(owner)
}

/// The `/O`, `/U`, `/OE`, `/UE` and `/Perms` values for revision 6.
pub(crate) struct ModernValues {
    pub(crate) owner: [u8; 48],
    pub(crate) user: [u8; 48],
    pub(crate) owner_encrypted: [u8; 32],
    pub(crate) user_encrypted: [u8; 32],
    pub(crate) perms: [u8; 16],
}

/// Random inputs of Algorithms 8, 9 and 10.
#[derive(Clone, Copy)]
pub(crate) struct ModernSalts {
    pub(crate) user_validation: [u8; 8],
    pub(crate) user_key: [u8; 8],
    pub(crate) owner_validation: [u8; 8],
    pub(crate) owner_key: [u8; 8],
    pub(crate) perms_tail: [u8; 4],
}

/// Inputs of Algorithms 8, 9 and 10, owned so they can move to a thread.
#[derive(Clone)]
pub(crate) struct ModernRequest {
    /// AES-GCM (`/V 6`, `/R 7`, `/AESV4`) in place of AES-256 in CBC mode.
    pub(crate) gcm: bool,
    /// `/KDFSalt` for an integrity code (ISO/TS 32004).
    pub(crate) integrity_salt: Option<[u8; 32]>,
    pub(crate) file_key: [u8; 32],
    pub(crate) user_password: Vec<u8>,
    pub(crate) owner_password: Vec<u8>,
    pub(crate) permissions: i64,
    pub(crate) encrypt_metadata: bool,
    pub(crate) salts: ModernSalts,
}

/// Algorithms 8, 9 and 10 (ISO 32000-2 §7.6.4.4.7 to §7.6.4.4.9).
///
/// Four Algorithm 2.B hashes are needed: `/U` and `/UE` from the user
/// password, then `/O` and `/OE` from the owner password and `/U`. They
/// form two independent chains (`/U` then `/O`, `/UE` then `/OE`), which
/// run on two threads where the platform has them and one after the other
/// otherwise; the result is the same.
pub(crate) fn modern_values(request: &ModernRequest) -> Result<ModernValues> {
    let user_password = &request.user_password[..request.user_password.len().min(127)];
    let owner_password = &request.owner_password[..request.owner_password.len().min(127)];
    let salts = &request.salts;
    let (sender, receiver) = std::sync::mpsc::sync_channel::<[u8; 48]>(1);
    // The `/UE` then `/OE` chain; `/OE` needs `/U` from the other chain.
    let key_chain = move || -> Result<([u8; 32], [u8; 32])> {
        let user_key = hash_r6(6, user_password, &salts.user_key, &[])?;
        let user = receiver
            .recv()
            .map_err(|_| Error::Decryption("key derivation stopped"))?;
        let owner_key = hash_r6(6, owner_password, &salts.owner_key, &user)?;
        Ok((user_key, owner_key))
    };
    std::thread::scope(|scope| {
        let helper = std::thread::Builder::new().spawn_scoped(scope, key_chain);
        let user = user_value(user_password, salts)?;
        // The receiver is gone only if the helper already failed.
        let _ = sender.send(user);
        let owner = owner_value(owner_password, salts, &user)?;
        let (user_key, owner_key) = match helper {
            Ok(handle) => handle
                .join()
                .map_err(|_| Error::Decryption("key derivation failed"))??,
            Err(_) => (
                hash_r6(6, user_password, &salts.user_key, &[])?,
                hash_r6(6, owner_password, &salts.owner_key, &user)?,
            ),
        };
        finish_modern(request, user, owner, &user_key, &owner_key)
    })
}

fn user_value(user_password: &[u8], salts: &ModernSalts) -> Result<[u8; 48]> {
    let mut user = [0_u8; 48];
    user[..32].copy_from_slice(&hash_r6(6, user_password, &salts.user_validation, &[])?);
    user[32..40].copy_from_slice(&salts.user_validation);
    user[40..].copy_from_slice(&salts.user_key);
    Ok(user)
}

fn owner_value(owner_password: &[u8], salts: &ModernSalts, user: &[u8; 48]) -> Result<[u8; 48]> {
    let mut owner = [0_u8; 48];
    owner[..32].copy_from_slice(&hash_r6(6, owner_password, &salts.owner_validation, user)?);
    owner[32..40].copy_from_slice(&salts.owner_validation);
    owner[40..].copy_from_slice(&salts.owner_key);
    Ok(owner)
}

fn finish_modern(
    request: &ModernRequest,
    user: [u8; 48],
    owner: [u8; 48],
    user_key: &[u8; 32],
    owner_key: &[u8; 32],
) -> Result<ModernValues> {
    let user_encrypted = seal_key(user_key, &request.file_key)?;
    let owner_encrypted = seal_key(owner_key, &request.file_key)?;
    let mut block = [0_u8; 16];
    block[..4].copy_from_slice(&(request.permissions as u32).to_le_bytes());
    block[4..8].copy_from_slice(&[0xFF; 4]);
    block[8] = if request.encrypt_metadata { b'T' } else { b'F' };
    block[9..12].copy_from_slice(b"adb");
    block[12..].copy_from_slice(&request.salts.perms_tail);
    // One block of CBC with a zero IV is ECB.
    let sealed =
        aes::cbc_encrypt_no_padding(&request.file_key, &[0; 16], &block).map_err(crypto_error)?;
    let mut perms = [0_u8; 16];
    perms.copy_from_slice(&sealed);
    Ok(ModernValues {
        owner,
        user,
        owner_encrypted,
        user_encrypted,
        perms,
    })
}

fn seal_key(intermediate: &[u8; 32], file_key: &[u8; 32]) -> Result<[u8; 32]> {
    let sealed =
        aes::cbc_encrypt_no_padding(intermediate, &[0; 16], file_key).map_err(crypto_error)?;
    let mut out = [0_u8; 32];
    out.copy_from_slice(&sealed);
    Ok(out)
}
