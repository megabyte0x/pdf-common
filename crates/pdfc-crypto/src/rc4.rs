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

/// The state before the key is mixed in: every byte at its own place.
const UNSCHEDULED: [u8; 256] = {
    let mut s = [0; 256];
    let mut i = 0;
    while i < 256 {
        s[i] = i as u8;
        i += 1;
    }
    s
};

/// `key`, which is not empty, over and over up to the length of the state.
fn repeat(key: &[u8]) -> [u8; 256] {
    let mut out = [0; 256];
    for chunk in out.chunks_mut(key.len()) {
        chunk.copy_from_slice(&key[..chunk.len()]);
    }
    out
}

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
        let mut s = UNSCHEDULED;
        let mut repeated = repeat(key);
        let mut j = 0u8;
        for i in 0..s.len() {
            let value = s[i];
            j = j.wrapping_add(value).wrapping_add(repeated[i]);
            s[i] = s[usize::from(j)];
            s[usize::from(j)] = value;
        }
        wipe(&mut repeated);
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

/// Messages that [`rc4_each`] works on together.
const LANES: usize = 8;

/// [`Rc4::new`] for several keys at once.
fn new_each(keys: [&[u8]; LANES]) -> Result<[Rc4; LANES], CryptoError> {
    if keys.iter().any(|key| key.is_empty() || key.len() > 256) {
        return Err(CryptoError::InvalidKeyLength);
    }
    let mut ciphers = [const {
        Rc4 {
            s: UNSCHEDULED,
            i: 0,
            j: 0,
        }
    }; LANES];
    let mut repeated = keys.map(repeat);
    let mut j = [0u8; LANES];
    for i in 0..256 {
        for lane in 0..LANES {
            let s = &mut ciphers[lane].s;
            let value = s[i];
            j[lane] = j[lane].wrapping_add(value).wrapping_add(repeated[lane][i]);
            s[i] = s[usize::from(j[lane])];
            s[usize::from(j[lane])] = value;
        }
    }
    wipe(repeated.as_flattened_mut());
    Ok(ciphers)
}

/// Encrypts or decrypts several messages, each with its own key, and gives
/// the results in the same order.
///
/// Every step of RC4 waits for the one before it, and PDF has a key for
/// every string and stream. So several messages go through the processor
/// side by side here, in a third of the time of [`rc4`] for each.
///
/// # Errors
///
/// [`CryptoError::InvalidKeyLength`] unless every key is 1 to 256 bytes
/// long.
///
/// # Examples
///
/// ```
/// use pdfc_crypto::rc4::{rc4, rc4_each};
/// let sealed = rc4_each(&[(b"Key", b"Plaintext"), (b"Wiki", b"pedia")])?;
/// assert_eq!(sealed, [rc4(b"Key", b"Plaintext")?, rc4(b"Wiki", b"pedia")?]);
/// # Ok::<(), pdfc_crypto::CryptoError>(())
/// ```
pub fn rc4_each(messages: &[(&[u8], &[u8])]) -> Result<Vec<Vec<u8>>, CryptoError> {
    let mut out: Vec<Vec<u8>> = messages.iter().map(|(_, data)| data.to_vec()).collect();
    // Together as long as the shortest of a batch lasts, so messages of
    // about the same length belong into one.
    let mut order: Vec<usize> = (0..messages.len()).collect();
    order.sort_by_key(|&index| messages[index].1.len());
    let (batches, rest) = order.as_chunks::<LANES>();
    for batch in batches {
        let mut ciphers = new_each(batch.map(|index| messages[index].0))?;
        let mut buffers = batch.map(|index| std::mem::take(&mut out[index]));
        let together = buffers[0].len();
        apply_each(&mut ciphers, &mut buffers, together);
        for ((&index, mut buffer), cipher) in batch.iter().zip(buffers).zip(&mut ciphers) {
            cipher.apply_keystream(&mut buffer[together..]);
            out[index] = buffer;
        }
    }
    for &index in rest {
        Rc4::new(messages[index].0)?.apply_keystream(&mut out[index]);
    }
    Ok(out)
}

/// [`Rc4::apply_keystream`] on the first `len` bytes of each buffer, with
/// fresh ciphers.
#[allow(clippy::needless_range_loop)] // One position of every buffer.
fn apply_each(ciphers: &mut [Rc4; LANES], buffers: &mut [Vec<u8>; LANES], len: usize) {
    let mut j = [0u8; LANES];
    let slices = buffers.each_mut().map(|buffer| &mut buffer[..len]);
    for position in 0..len {
        // All ciphers are fresh, so `i` is the same for all.
        let i = (position as u8).wrapping_add(1);
        for lane in 0..LANES {
            let s = &mut ciphers[lane].s;
            let si = s[usize::from(i)];
            j[lane] = j[lane].wrapping_add(si);
            let sj = s[usize::from(j[lane])];
            s[usize::from(i)] = sj;
            s[usize::from(j[lane])] = si;
            slices[lane][position] ^= s[usize::from(si.wrapping_add(sj))];
        }
    }
    for (cipher, j) in ciphers.iter_mut().zip(j) {
        (cipher.i, cipher.j) = (len as u8, j);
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::test_util::Rng;

    #[test]
    fn many_messages_match_one_at_a_time() {
        let mut rng = Rng(0x5eed_0003);
        for count in (0..=17).chain([40]) {
            let messages: Vec<(Vec<u8>, Vec<u8>)> = (0..count)
                .map(|_| {
                    let (key, data) = (1 + rng.below(40), rng.below(700));
                    (rng.bytes(key), rng.bytes(data))
                })
                .collect();
            let pairs: Vec<_> = messages.iter().map(|(k, d)| (&k[..], &d[..])).collect();
            let want: Vec<_> = pairs.iter().map(|(k, d)| rc4(k, d).unwrap()).collect();
            assert_eq!(rc4_each(&pairs).unwrap(), want, "{count} messages");
        }
        let mut pairs = [(&b"key"[..], &b"data"[..]); LANES + 1];
        for bad in 0..pairs.len() {
            let good = std::mem::replace(&mut pairs[bad].0, b"");
            assert_eq!(rc4_each(&pairs), Err(CryptoError::InvalidKeyLength));
            pairs[bad].0 = good;
        }
    }
}
