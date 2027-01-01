//! AES key expansion (FIPS 197 §5.2), computed without secret-indexed
//! table lookups.

use super::bits::transpose8;
use super::narrow::Narrow;
use super::sbox::sub_bytes;
use super::wide::Wide;
use crate::error::CryptoError;
use crate::util::wipe;

/// The largest number of round keys (AES-256: 14 rounds + 1).
pub(super) const ROUND_KEYS_MAX: usize = 15;

/// Round constants `x^(i-1)` in GF(2^8) for `i = 1..=10`.
pub(super) const RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];

// FIPS 197 §5.2: the expansion of a key of `nk` words reads `RCON[i / nk - 1]`
// for every multiple `i` of `nk` below `4 * (nk + 7)`. AES-128 (`nk = 4`)
// reaches the highest index, `43 / 4 - 1 = 9`, and AES-256 the most round
// keys.
const _: () = assert!((4 * (4 + 7) - 1) / 4 - 1 < RCON.len());
const _: () = assert!((4 * (6 + 7) - 1) / 6 - 1 < RCON.len());
const _: () = assert!((4 * (8 + 7) - 1) / 8 - 1 < RCON.len());
const _: () = assert!(8 + 7 == ROUND_KEYS_MAX);

/// Whether `count` round keys is a valid AES variant: 11 for AES-128, 13
/// for AES-192, 15 for AES-256.
pub(super) const fn round_key_count_valid(count: usize) -> bool {
    matches!(count, 11 | 13 | 15)
}

/// The round keys as FIPS 197 byte strings, in the order of encryption,
/// and their number.
pub(super) type KeyBytes = ([[u8; 16]; ROUND_KEYS_MAX], usize);

/// The expanded key for the bit-sliced code, in its single-block layout.
/// The eight-block layout is derived on demand with [`RoundKeys::wide`], because short inputs (most
/// PDF strings, each with its own key) never need it.
pub(super) struct RoundKeys {
    /// Number of round keys in use: `Nr + 1` (11, 13 or 15).
    count: usize,
    narrow: [Narrow; ROUND_KEYS_MAX],
}

impl RoundKeys {
    /// Expands a 16-, 24- or 32-byte key.
    pub(super) fn new(key: &[u8]) -> Result<Self, CryptoError> {
        let (mut bytes, count) = expand(key, sub_word)?;
        let mut narrow = [Narrow::default(); ROUND_KEYS_MAX];
        for (slot, block) in narrow.iter_mut().zip(&bytes[..count]) {
            *slot = Narrow::pack(block);
        }
        wipe(&mut bytes);
        Ok(Self { count, narrow })
    }

    /// Number of rounds plus one.
    pub(super) const fn count(&self) -> usize {
        self.count
    }

    /// The round keys in the single-block layout.
    pub(super) fn narrow(&self) -> &[Narrow] {
        debug_assert!(round_key_count_valid(self.count));
        &self.narrow[..self.count]
    }

    /// The round keys broadcast to the eight-block layout.
    pub(super) fn wide(&self) -> WideKeys {
        assert!(round_key_count_valid(self.count));
        let mut keys = WideKeys {
            count: self.count,
            keys: [[0; 8]; ROUND_KEYS_MAX],
        };
        for (wide, narrow) in keys.keys.iter_mut().zip(self.narrow()) {
            *wide = narrow.broadcast();
        }
        keys
    }
}

impl Drop for RoundKeys {
    fn drop(&mut self) {
        wipe(&mut self.narrow);
    }
}

/// Expands a 16-, 24- or 32-byte key with the given `SubWord`.
pub(super) fn expand(key: &[u8], sub_word: impl Fn(u32) -> u32) -> Result<KeyBytes, CryptoError> {
    // FIPS 197's `Nk`: the key length in 32-bit words.
    let nk = match key.len() {
        16 => 4,
        24 => 6,
        32 => 8,
        _ => return Err(CryptoError::InvalidKeyLength),
    };
    let count = nk + 7;
    assert!(round_key_count_valid(count));

    // Byte 0 of a word is its lowest, so `RotWord` turns toward the lower
    // end and the round constant goes there.
    let mut words = [0u32; 4 * ROUND_KEYS_MAX];
    for (word, chunk) in words.iter_mut().zip(key.as_chunks::<4>().0) {
        *word = u32::from_le_bytes(*chunk);
    }
    for i in nk..4 * count {
        let mut temp = words[i - 1];
        if i % nk == 0 {
            temp = sub_word(temp.rotate_right(8)) ^ u32::from(RCON[i / nk - 1]);
        } else if nk > 6 && i % nk == 4 {
            temp = sub_word(temp);
        }
        words[i] = temp ^ words[i - nk];
    }

    let mut bytes = [[0u8; 16]; ROUND_KEYS_MAX];
    for (block, round) in bytes.iter_mut().zip(words.as_chunks::<4>().0) {
        for (slot, word) in block.as_chunks_mut::<4>().0.iter_mut().zip(round) {
            *slot = word.to_le_bytes();
        }
    }
    wipe(&mut words);
    Ok((bytes, count))
}

/// Round keys in the eight-block layout, wiped on drop.
pub(super) struct WideKeys {
    count: usize,
    keys: [Wide; ROUND_KEYS_MAX],
}

impl WideKeys {
    /// The `Nr + 1` round keys.
    pub(super) fn get(&self) -> &[Wide] {
        debug_assert!(round_key_count_valid(self.count));
        &self.keys[..self.count]
    }
}

impl Drop for WideKeys {
    fn drop(&mut self) {
        wipe(&mut self.keys);
    }
}

/// `SubWord`: the S-box applied to four bytes, bit-sliced into `u8` lanes.
fn sub_word(word: u32) -> u32 {
    // Byte k of the input holds input byte k; after the transpose, byte b
    // holds bit b of the four input bytes.
    let mut planes = transpose8(u64::from(word)).to_le_bytes();
    sub_bytes(&mut planes);
    transpose8(u64::from_le_bytes(planes)) as u32
}
