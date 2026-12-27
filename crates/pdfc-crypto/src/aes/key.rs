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
const RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];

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

/// The expanded key in the single-block layout. The eight-block layout is
/// derived on demand with [`RoundKeys::wide`], because short inputs (most
/// PDF strings, each with its own key) never need it.
pub(super) struct RoundKeys {
    /// Number of round keys in use: `Nr + 1` (11, 13 or 15).
    count: usize,
    narrow: [Narrow; ROUND_KEYS_MAX],
    /// The same round keys as FIPS 197 byte strings, for the hardware
    /// backends.
    bytes: [[u8; 16]; ROUND_KEYS_MAX],
}

impl RoundKeys {
    /// Expands a 16-, 24- or 32-byte key.
    pub(super) fn new(key: &[u8]) -> Result<Self, CryptoError> {
        // FIPS 197's `Nk`: the key length in 32-bit words.
        let nk = match key.len() {
            16 => 4,
            24 => 6,
            32 => 8,
            _ => return Err(CryptoError::InvalidKeyLength),
        };
        let count = nk + 7;
        assert!(round_key_count_valid(count));

        let mut words = [[0u8; 4]; 4 * ROUND_KEYS_MAX];
        for (word, chunk) in words.iter_mut().zip(key.as_chunks::<4>().0) {
            word.copy_from_slice(chunk);
        }
        for i in nk..4 * count {
            let mut temp = words[i - 1];
            if i % nk == 0 {
                temp.rotate_left(1);
                temp = sub_word(temp);
                temp[0] ^= RCON[i / nk - 1];
            } else if nk > 6 && i % nk == 4 {
                temp = sub_word(temp);
            }
            for (t, prev) in temp.iter_mut().zip(words[i - nk]) {
                *t ^= prev;
            }
            words[i] = temp;
        }

        let mut narrow = [Narrow::default(); ROUND_KEYS_MAX];
        let mut bytes = [[0u8; 16]; ROUND_KEYS_MAX];
        for ((slot, block), round) in narrow
            .iter_mut()
            .zip(&mut bytes)
            .zip(words.as_chunks::<4>().0)
            .take(count)
        {
            for (dst, word) in block.as_chunks_mut::<4>().0.iter_mut().zip(round) {
                dst.copy_from_slice(word);
            }
            *slot = Narrow::pack(block);
        }
        wipe(&mut words);
        let keys = Self {
            count,
            narrow,
            bytes,
        };
        assert!(keys.narrow().len() == count && keys.bytes().len() == count);
        Ok(keys)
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

    /// The `Nr + 1` round keys as byte strings, in encryption order.
    #[cfg_attr(
        not(any(target_arch = "x86_64", target_arch = "aarch64")),
        allow(dead_code)
    )]
    pub(super) fn bytes(&self) -> &[[u8; 16]] {
        &self.bytes[..self.count]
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
        wipe(&mut self.bytes);
    }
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
fn sub_word(word: [u8; 4]) -> [u8; 4] {
    let [a, b, c, d] = word;
    // Byte k of the input holds input byte k; after the transpose, byte b
    // holds bit b of the four input bytes.
    let mut planes = transpose8(u64::from_le_bytes([a, b, c, d, 0, 0, 0, 0])).to_le_bytes();
    sub_bytes(&mut planes);
    let out = transpose8(u64::from_le_bytes(planes)).to_le_bytes();
    [out[0], out[1], out[2], out[3]]
}
