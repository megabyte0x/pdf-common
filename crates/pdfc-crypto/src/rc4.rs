//! The RC4 stream cipher.
//!
//! RC4 is cryptographically broken: its keystream is biased and it offers
//! no integrity. It is implemented only because PDF encryption revisions 2
//! to 4 (ISO 32000-1 §7.6.2, Algorithm 1, `/V 1`, `/V 2` and the `/V2`
//! crypt filter) use it, and existing documents must stay readable.
//!
//! RC4 is also inherently not constant time: every keystream byte is read
//! from a table at secret-dependent positions, so a process sharing the
//! CPU cache could in principle learn about the key. That risk is accepted
//! for reading legacy PDFs; new documents should use AES-256 (revision 6).

use crate::error::CryptoError;
use crate::util::wipe;

/// An RC4 keystream generator.
///
/// Encryption and decryption are the same operation: XOR with the
/// keystream. A fresh instance is needed for every independently keyed
/// message, which in PDF means every string and stream.
///
/// # Examples
///
/// ```
/// use pdfc_crypto::rc4::Rc4;
/// let mut cipher = Rc4::new(b"Key")?;
/// let mut data = *b"Plaintext";
/// cipher.apply_keystream(&mut data);
/// assert_eq!(pdfc_crypto::to_hex(&data), "bbf316e8d940af0ad3");
/// # Ok::<(), pdfc_crypto::CryptoError>(())
/// ```
#[derive(Clone)]
pub struct Rc4 {
    s: [u8; 256],
    i: u8,
    j: u8,
}

impl Rc4 {
    /// Runs the key-scheduling algorithm for `key`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::InvalidKeyLength`] unless `key` is 1 to 256 bytes long.
    pub fn new(key: &[u8]) -> Result<Self, CryptoError> {
        if key.is_empty() || key.len() > 256 {
            return Err(CryptoError::InvalidKeyLength);
        }
        let mut s = [0u8; 256];
        for (slot, value) in s.iter_mut().zip(0u8..=255) {
            *slot = value;
        }
        let mut j = 0u8;
        for (i, &k) in (0..256).zip(key.iter().cycle()) {
            j = j.wrapping_add(s[i]).wrapping_add(k);
            s.swap(i, usize::from(j));
        }
        Ok(Self { s, i: 0, j: 0 })
    }

    /// XORs the next `data.len()` keystream bytes into `data` in place,
    /// encrypting plaintext or decrypting ciphertext.
    pub fn apply_keystream(&mut self, data: &mut [u8]) {
        let s = &mut self.s;
        let (mut i, mut j) = (self.i, self.j);
        for byte in data {
            i = i.wrapping_add(1);
            let si = s[usize::from(i)];
            j = j.wrapping_add(si);
            let sj = s[usize::from(j)];
            s[usize::from(i)] = sj;
            s[usize::from(j)] = si;
            *byte ^= s[usize::from(si.wrapping_add(sj))];
        }
        self.i = i;
        self.j = j;
    }
}

impl Drop for Rc4 {
    fn drop(&mut self) {
        wipe(&mut self.s);
        self.i = 0;
        self.j = 0;
        std::hint::black_box(&mut self.i);
        std::hint::black_box(&mut self.j);
    }
}

/// Encrypts or decrypts `data` with a fresh RC4 keystream for `key`.
///
/// # Errors
///
/// [`CryptoError::InvalidKeyLength`] unless `key` is 1 to 256 bytes long.
///
/// # Examples
///
/// ```
/// let ciphertext = pdfc_crypto::rc4::rc4(b"Key", b"Plaintext")?;
/// assert_eq!(pdfc_crypto::rc4::rc4(b"Key", &ciphertext)?, b"Plaintext");
/// # Ok::<(), pdfc_crypto::CryptoError>(())
/// ```
pub fn rc4(key: &[u8], data: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let mut cipher = Rc4::new(key)?;
    let mut out = data.to_vec();
    cipher.apply_keystream(&mut out);
    Ok(out)
}
