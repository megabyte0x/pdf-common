//! CBC and ECB over [`Aes`], with and without PKCS#7 padding.

use std::hint::black_box;

use super::Aes;
use super::wide::WIDE;
use crate::error::CryptoError;

/// AES block size in bytes.
const BLOCK_SIZE: usize = 16;

/// Up to this many blocks, decrypting one block at a time is cheaper than
/// a (partly empty) eight-block bit-sliced pass plus its key broadcast.
const NARROW_BLOCKS_MAX: usize = 3;

const _: () = assert!(NARROW_BLOCKS_MAX < WIDE);
// PKCS#7 stores the padding length, 1 to 16, in one byte.
const _: () = assert!(BLOCK_SIZE <= u8::MAX as usize);

/// Encrypts `data` in CBC mode after appending PKCS#7 padding (1 to 16
/// bytes), as PDF does for `/AESV2` and `/AESV3` strings and streams.
///
/// The output is `data.len()` rounded up to the next multiple of 16 (a
/// full block of padding is added when `data` is already aligned). The IV
/// is not included; PDF stores it in front of the ciphertext.
///
/// # Errors
///
/// [`CryptoError::InvalidKeyLength`] unless `key` is 16, 24 or 32 bytes.
///
/// # Examples
///
/// ```
/// use pdfc_crypto::aes;
/// let key = [7u8; 32];
/// let iv = [9u8; 16];
/// let sealed = aes::cbc_encrypt_pkcs7(&key, &iv, b"hello")?;
/// assert_eq!(sealed.len(), 16);
/// assert_eq!(aes::cbc_decrypt_pkcs7(&key, &iv, &sealed)?, b"hello");
/// # Ok::<(), pdfc_crypto::CryptoError>(())
/// ```
pub fn cbc_encrypt_pkcs7(key: &[u8], iv: &[u8; 16], data: &[u8]) -> Result<Vec<u8>, CryptoError> {
    Ok(cbc_encrypt_pkcs7_with(&Aes::new(key)?, iv, data))
}

/// [`cbc_encrypt_pkcs7`] with an expanded key.
pub(super) fn cbc_encrypt_pkcs7_with(cipher: &Aes, iv: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let pad = BLOCK_SIZE - data.len() % BLOCK_SIZE;
    assert!((1..=BLOCK_SIZE).contains(&pad));
    let whole = data.len() - data.len() % BLOCK_SIZE;
    let mut out = vec![0u8; whole + BLOCK_SIZE];
    let mut chain = *iv;
    let (body, last_out) = out.split_at_mut(whole);
    encrypt_chain(cipher, &mut chain, &data[..whole], body);
    let mut last = [pad as u8; BLOCK_SIZE];
    last[..data.len() - whole].copy_from_slice(&data[whole..]);
    encrypt_chain(cipher, &mut chain, &last, last_out);
    assert_eq!(out.len(), data.len() + pad);
    out
}

/// Encrypts `data`, a whole number of blocks, in CBC mode without padding
/// (ISO 32000-2 Algorithm 2.B uses AES-128-CBC this way).
///
/// # Errors
///
/// [`CryptoError::InvalidKeyLength`] for a bad key;
/// [`CryptoError::InvalidDataLength`] if `data.len()` is not a multiple
/// of 16. Empty input gives empty output.
pub fn cbc_encrypt_no_padding(
    key: &[u8],
    iv: &[u8; 16],
    data: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let cipher = Aes::new(key)?;
    if !data.len().is_multiple_of(BLOCK_SIZE) {
        return Err(CryptoError::InvalidDataLength);
    }
    let mut out = vec![0u8; data.len()];
    let mut chain = *iv;
    encrypt_chain(&cipher, &mut chain, data, &mut out);
    Ok(out)
}

/// Decrypts CBC ciphertext and removes PKCS#7 padding.
///
/// The padding is checked in full (every padding byte must equal the
/// padding length, which must be 1 to 16) without data-dependent branches.
///
/// # Errors
///
/// [`CryptoError::InvalidKeyLength`] for a bad key;
/// [`CryptoError::InvalidDataLength`] if `data` is empty or not a multiple
/// of 16; [`CryptoError::InvalidPadding`] if the padding is malformed,
/// which usually means a wrong key.
pub fn cbc_decrypt_pkcs7(key: &[u8], iv: &[u8; 16], data: &[u8]) -> Result<Vec<u8>, CryptoError> {
    cbc_decrypt_pkcs7_with(&Aes::new(key)?, iv, data)
}

/// [`cbc_decrypt_pkcs7`] with an expanded key.
pub(super) fn cbc_decrypt_pkcs7_with(
    cipher: &Aes,
    iv: &[u8; 16],
    data: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    if data.is_empty() {
        return Err(CryptoError::InvalidDataLength);
    }
    let mut out = decrypt_blocks_with(cipher, data, Some(iv))?;
    let pad = padding_length(&out).ok_or(CryptoError::InvalidPadding)?;
    // The padding length is derived from decrypted data, so it is checked
    // in debug builds only, keeping release builds free of branches on it.
    debug_assert!((1..=BLOCK_SIZE).contains(&pad));
    out.truncate(out.len() - pad);
    Ok(out)
}

/// Decrypts CBC ciphertext that carries no padding.
///
/// # Errors
///
/// [`CryptoError::InvalidKeyLength`] for a bad key;
/// [`CryptoError::InvalidDataLength`] if `data.len()` is not a multiple
/// of 16. Empty input gives empty output.
pub fn cbc_decrypt_no_padding(
    key: &[u8],
    iv: &[u8; 16],
    data: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    decrypt_blocks(key, data, Some(iv))
}

/// Decrypts ECB ciphertext that carries no padding, such as the 16-byte
/// `/Perms` entry of a revision 6 encryption dictionary.
///
/// # Errors
///
/// [`CryptoError::InvalidKeyLength`] for a bad key;
/// [`CryptoError::InvalidDataLength`] if `data.len()` is not a multiple
/// of 16. Empty input gives empty output.
pub fn ecb_decrypt_no_padding(key: &[u8], data: &[u8]) -> Result<Vec<u8>, CryptoError> {
    decrypt_blocks(key, data, None)
}

/// CBC-encrypts the whole blocks of `data` into `out` (the same length),
/// updating `chain` to the last ciphertext block.
fn encrypt_chain(cipher: &Aes, chain: &mut [u8; 16], data: &[u8], out: &mut [u8]) {
    assert_eq!(data.len(), out.len());
    assert!(data.len().is_multiple_of(BLOCK_SIZE));
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    if let Some(hw) = cipher.hw() {
        hw.cbc_encrypt(chain, data, out);
        return;
    }
    for (src, dst) in data
        .as_chunks::<BLOCK_SIZE>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<BLOCK_SIZE>().0)
    {
        for (c, p) in chain.iter_mut().zip(src) {
            *c ^= p;
        }
        cipher.encrypt_block(chain);
        *dst = *chain;
    }
}

/// Shared CBC (`iv` given) and ECB (`iv` absent) decryption.
fn decrypt_blocks(key: &[u8], data: &[u8], iv: Option<&[u8; 16]>) -> Result<Vec<u8>, CryptoError> {
    decrypt_blocks_with(&Aes::new(key)?, data, iv)
}

/// [`decrypt_blocks`] with an expanded key.
pub(super) fn decrypt_blocks_with(
    cipher: &Aes,
    data: &[u8],
    iv: Option<&[u8; 16]>,
) -> Result<Vec<u8>, CryptoError> {
    if !data.len().is_multiple_of(BLOCK_SIZE) {
        return Err(CryptoError::InvalidDataLength);
    }
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    if let Some(hw) = cipher.hw() {
        return Ok(hw.decrypt_to_vec(iv, data));
    }
    let mut out = vec![0u8; data.len()];
    decrypt_soft(cipher, data, iv, &mut out);
    Ok(out)
}

/// [`cbc_decrypt_no_padding`] with an expanded key, decrypting into
/// `out`, which must be as long as `data`.
pub(super) fn cbc_decrypt_no_padding_into(
    cipher: &Aes,
    iv: &[u8; 16],
    data: &[u8],
    out: &mut [u8],
) -> Result<(), CryptoError> {
    if !data.len().is_multiple_of(BLOCK_SIZE) || out.len() != data.len() {
        return Err(CryptoError::InvalidDataLength);
    }
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    if let Some(hw) = cipher.hw() {
        hw.decrypt(Some(iv), data, out);
        return Ok(());
    }
    decrypt_soft(cipher, data, Some(iv), out);
    Ok(())
}

/// Bit-sliced CBC (`iv` given) or ECB decryption of the whole blocks of
/// `data` into `out` (the same length), up to [`WIDE`] blocks per pass.
fn decrypt_soft(cipher: &Aes, data: &[u8], iv: Option<&[u8; 16]>, out: &mut [u8]) {
    assert_eq!(data.len(), out.len());
    assert!(data.len().is_multiple_of(BLOCK_SIZE));
    let wide_keys = (data.len() > NARROW_BLOCKS_MAX * BLOCK_SIZE).then(|| cipher.wide_keys());
    let mut batch = [[0u8; BLOCK_SIZE]; WIDE];
    let mut offset = 0;
    // Every pass but the last decrypts `WIDE` blocks; the bound makes the
    // loop's trip count evident.
    let passes_max = data.len().div_ceil(WIDE * BLOCK_SIZE);
    for _ in 0..passes_max {
        let count = ((data.len() - offset) / BLOCK_SIZE).min(WIDE);
        debug_assert!(count > 0);
        let input = &data[offset..offset + count * BLOCK_SIZE];
        for (slot, chunk) in batch.iter_mut().zip(input.as_chunks::<BLOCK_SIZE>().0) {
            slot.copy_from_slice(chunk);
        }
        match &wide_keys {
            Some(keys) if count > NARROW_BLOCKS_MAX => Aes::decrypt_wide(keys, &mut batch),
            _ => {
                for slot in &mut batch[..count] {
                    cipher.decrypt_block(slot);
                }
            }
        }
        let output = &mut out[offset..offset + count * BLOCK_SIZE];
        for (i, (dst, plain)) in output
            .as_chunks_mut::<BLOCK_SIZE>()
            .0
            .iter_mut()
            .zip(&batch)
            .enumerate()
        {
            dst.copy_from_slice(plain);
            if let Some(iv) = iv {
                xor_previous_block(dst, data, iv, offset + i * BLOCK_SIZE);
            }
        }
        offset += count * BLOCK_SIZE;
    }
    assert_eq!(offset, data.len());
    crate::util::wipe(&mut batch);
}

/// CBC's final step for the block at byte `offset` of `ciphertext`: XORs
/// the ciphertext block before it, or `iv` for the first block, into
/// `block`.
#[inline]
fn xor_previous_block(
    block: &mut [u8; BLOCK_SIZE],
    ciphertext: &[u8],
    iv: &[u8; 16],
    offset: usize,
) {
    debug_assert!(offset.is_multiple_of(BLOCK_SIZE) && offset < ciphertext.len());
    let previous = match offset.checked_sub(BLOCK_SIZE) {
        None => &iv[..],
        Some(start) => &ciphertext[start..offset],
    };
    for (d, p) in block.iter_mut().zip(previous) {
        *d ^= p;
    }
}

/// The PKCS#7 padding length of `plaintext`, or `None` if the padding is
/// malformed. Inspects the whole last block with no data-dependent branch.
fn padding_length(plaintext: &[u8]) -> Option<usize> {
    let start = plaintext.len().checked_sub(BLOCK_SIZE)?;
    let last = &plaintext[start..];
    let n = u16::from(last[BLOCK_SIZE - 1]);
    // Bit 15 of `x - y` (as u16, for x, y <= 256) is set exactly when y > x.
    let mut bad = ((n.wrapping_sub(1) >> 15) & 1) | ((16u16.wrapping_sub(n) >> 15) & 1);
    for (from_end, &byte) in (1u16..=16).rev().zip(last) {
        let in_padding = 0u16.wrapping_sub((n.wrapping_sub(from_end) >> 15) ^ 1);
        bad |= in_padding & u16::from(byte ^ last[BLOCK_SIZE - 1]);
    }
    if black_box(bad) == 0 {
        Some(usize::from(n))
    } else {
        None
    }
}
