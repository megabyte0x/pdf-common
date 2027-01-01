//! ARM AES rounds consume the key before substitution. The final XOR
//! therefore uses a separate key, after the round without `MixColumns`.
use super::key::{ROUND_KEYS_MAX, expand};
use crate::error::CryptoError;
use crate::util::wipe;
use core::arch::aarch64::{uint8x16_t, vaesdq_u8, vaeseq_u8, vaesimcq_u8, vaesmcq_u8, veorq_u8};
use std::mem::MaybeUninit;

type Block = [u8; 16];
const LANES: usize = 8;

#[inline]
#[allow(unsafe_code)]
fn load(block: Block) -> uint8x16_t {
    // SAFETY: Both types contain sixteen initialized bytes with no padding.
    unsafe { std::mem::transmute(block) }
}

#[inline]
#[allow(unsafe_code)]
fn store(state: uint8x16_t) -> Block {
    // SAFETY: Every bit pattern of a sixteen-byte vector is a valid byte array.
    unsafe { std::mem::transmute(state) }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Backend(());

impl Backend {
    pub(super) fn detect() -> Option<Self> {
        (cfg!(target_endian = "little") && std::arch::is_aarch64_feature_detected!("aes"))
            .then_some(Self(()))
    }

    /// `SubWord` of the key expansion: the S-box applied to four bytes.
    #[inline]
    #[allow(clippy::unused_self)] // That there is a backend is the point.
    fn sub_word(self, word: u32) -> u32 {
        // SAFETY: Only Backend::detect constructs a Backend after testing AES.
        #[allow(unsafe_code)]
        unsafe {
            sub_word(word)
        }
    }

    #[cfg(test)]
    pub(super) fn all() -> impl Iterator<Item = Self> {
        Self::detect().into_iter()
    }
}

/// A round with a key of zeros: `ShiftRows`, which changes nothing when all
/// four columns are the same, and `SubBytes`.
#[inline]
#[target_feature(enable = "aes")]
fn sub_word(word: u32) -> u32 {
    let [a, b, c, d] = word.to_le_bytes();
    let columns = [a, b, c, d, a, b, c, d, a, b, c, d, a, b, c, d];
    let out = store(vaeseq_u8(load(columns), load([0; 16])));
    u32::from_le_bytes([out[0], out[1], out[2], out[3]])
}

pub(super) struct HwKeys {
    enc: [Block; ROUND_KEYS_MAX],
    dec: [Block; ROUND_KEYS_MAX],
    count: usize,
}

impl Drop for HwKeys {
    fn drop(&mut self) {
        wipe(&mut self.enc);
        wipe(&mut self.dec);
    }
}

impl HwKeys {
    /// Expands a 16-, 24- or 32-byte key for `backend`.
    pub(super) fn new(backend: Backend, key: &[u8]) -> Result<Self, CryptoError> {
        let (enc, count) = expand(key, |word| backend.sub_word(word))?;
        assert!(matches!(count, 11 | 13 | 15));
        let mut result = Self {
            enc,
            dec: [[0; 16]; ROUND_KEYS_MAX],
            count,
        };
        // SAFETY: Only Backend::detect constructs a Backend after testing AES.
        #[allow(unsafe_code)]
        unsafe {
            result.prepare_decryption();
        }
        Ok(result)
    }

    /// Number of round keys.
    pub(super) const fn count(&self) -> usize {
        self.count
    }

    #[target_feature(enable = "aes")]
    fn prepare_decryption(&mut self) {
        let last = self.count - 1;
        self.dec[0] = self.enc[last];
        for i in 1..last {
            self.dec[i] = store(vaesimcq_u8(load(self.enc[last - i])));
        }
        self.dec[last] = self.enc[0];
    }

    pub(super) fn encrypt_block(&self, block: &mut Block) {
        let input = *block;
        self.cbc_encrypt(&mut [0; 16], &input, block);
    }

    pub(super) fn decrypt_block(&self, block: &mut Block) {
        let input = *block;
        self.decrypt(None, &input, block);
    }

    pub(super) fn cbc_encrypt(&self, chain: &mut Block, data: &[u8], out: &mut [u8]) {
        assert_eq!(data.len(), out.len());
        assert!(data.len().is_multiple_of(16));
        // SAFETY: The private constructor requires the detected AES backend.
        #[allow(unsafe_code)]
        unsafe {
            self.encrypt_chain(chain, data, out);
        }
    }

    #[target_feature(enable = "aes")]
    fn encrypt_chain(&self, chain: &mut Block, data: &[u8], out: &mut [u8]) {
        let mut state = load(*chain);
        let last = self.count - 1;
        for (src, dst) in data
            .as_chunks::<16>()
            .0
            .iter()
            .zip(out.as_chunks_mut::<16>().0)
        {
            state = veorq_u8(state, load(*src));
            for key in &self.enc[..last - 1] {
                state = vaesmcq_u8(vaeseq_u8(state, load(*key)));
            }
            state = veorq_u8(
                vaeseq_u8(state, load(self.enc[last - 1])),
                load(self.enc[last]),
            );
            *dst = store(state);
        }
        *chain = store(state);
    }

    pub(super) fn decrypt(&self, iv: Option<&Block>, data: &[u8], out: &mut [u8]) {
        assert_eq!(data.len(), out.len());
        assert!(data.len().is_multiple_of(16));
        let blocks = out.len() / 16;
        // SAFETY: `MaybeUninit<Block>` has the size and alignment of
        // sixteen `u8`, the slice covers exactly the `out.len()` bytes of
        // `out`, and the chain writes only initialized blocks through this
        // view, so `out` stays initialized.
        #[allow(unsafe_code)]
        let out: &mut [MaybeUninit<Block>] = unsafe {
            std::slice::from_raw_parts_mut(out.as_mut_ptr().cast::<MaybeUninit<Block>>(), blocks)
        };
        // SAFETY: The private constructor requires the detected AES backend.
        #[allow(unsafe_code)]
        unsafe {
            self.decrypt_chain(iv, data.as_chunks::<16>().0, out);
        }
    }

    /// [`Self::decrypt`] into a new vector, filled directly rather than
    /// zeroed first (zeroing costs about 6 µs per MiB, a sixteenth of the
    /// decryption itself).
    pub(super) fn decrypt_to_vec(&self, iv: Option<&Block>, data: &[u8]) -> Vec<u8> {
        assert!(data.len().is_multiple_of(16));
        let blocks = data.len() / 16;
        let mut out: Vec<u8> = Vec::with_capacity(data.len());
        let spare = &mut out.spare_capacity_mut()[..data.len()];
        // SAFETY: `MaybeUninit<Block>` has the size and alignment of
        // sixteen `MaybeUninit<u8>`, and the slice covers exactly the
        // `data.len()` reserved bytes of `spare`.
        #[allow(unsafe_code)]
        let spare: &mut [MaybeUninit<Block>] = unsafe {
            std::slice::from_raw_parts_mut(spare.as_mut_ptr().cast::<MaybeUninit<Block>>(), blocks)
        };
        // SAFETY: The private constructor requires the detected AES backend.
        #[allow(unsafe_code)]
        unsafe {
            self.decrypt_chain(iv, data.as_chunks::<16>().0, spare);
        }
        // SAFETY: `decrypt_chain` asserts that its output has as many
        // blocks as its input and writes every one of them, so the first
        // `data.len()` bytes of the capacity are initialized.
        #[allow(unsafe_code)]
        unsafe {
            out.set_len(data.len());
        }
        out
    }

    #[target_feature(enable = "aes")]
    fn decrypt_chain(&self, iv: Option<&Block>, data: &[Block], out: &mut [MaybeUninit<Block>]) {
        assert_eq!(data.len(), out.len());
        // The constructor accepts only the three AES key sizes.
        assert!(matches!(self.count, 11 | 13 | 15));
        match self.count {
            11 => self.decrypt_rounds::<11>(iv, data, out),
            13 => self.decrypt_rounds::<13>(iv, data, out),
            _ => self.decrypt_rounds::<15>(iv, data, out),
        }
    }

    /// Decryption with the round count fixed at compile time, so that the
    /// round loop unrolls and the `KEYS` round keys stay in registers.
    #[target_feature(enable = "aes")]
    fn decrypt_rounds<const KEYS: usize>(
        &self,
        iv: Option<&Block>,
        data: &[Block],
        out: &mut [MaybeUninit<Block>],
    ) {
        assert_eq!(KEYS, self.count);
        let keys: [uint8x16_t; KEYS] = std::array::from_fn(|i| load(self.dec[i]));
        let mut prev = load(iv.copied().unwrap_or_default());
        let (groups, tail) = data.as_chunks::<LANES>();
        let (dest, rest) = out.as_chunks_mut::<LANES>();
        for (src, dst) in groups.iter().zip(dest) {
            decrypt_batch(&keys, src, dst, &mut prev, iv.is_some());
        }
        for (src, dst) in tail.iter().zip(rest) {
            decrypt_batch(
                &keys,
                std::array::from_ref(src),
                std::array::from_mut(dst),
                &mut prev,
                iv.is_some(),
            );
        }
    }
}

/// Decrypts `N` independent blocks with the prepared round `keys`, then
/// for CBC XORs each with the ciphertext block before it (`prev` carries
/// it across batches). Every block of `dst` is written. The hot loop
/// takes only primitive arguments.
#[target_feature(enable = "aes")]
fn decrypt_batch<const KEYS: usize, const N: usize>(
    keys: &[uint8x16_t; KEYS],
    src: &[Block; N],
    dst: &mut [MaybeUninit<Block>; N],
    prev: &mut uint8x16_t,
    cbc: bool,
) {
    const { assert!(KEYS >= 3) };
    let mut states = src.map(load);
    for key in &keys[..KEYS - 2] {
        for state in &mut states {
            *state = vaesimcq_u8(vaesdq_u8(*state, *key));
        }
    }
    for i in 0..N {
        let mut plain = veorq_u8(vaesdq_u8(states[i], keys[KEYS - 2]), keys[KEYS - 1]);
        if cbc {
            plain = veorq_u8(plain, *prev);
            *prev = load(src[i]);
        }
        dst[i].write(store(plain));
    }
}
