//! AES-128/192/256 (FIPS 197) and the block modes PDF needs.
//!
//! PDF uses AES in CBC mode with PKCS#7 padding for strings and streams
//! (ISO 32000-1 §7.6.2, crypt filter methods `/AESV2` and `/AESV3`; the
//! 16-byte IV is stored in front of the ciphertext), CBC without padding
//! inside the revision 6 key derivation (ISO 32000-2 §7.6.4.3.4,
//! Algorithm 2.B), and a single ECB block to check `/Perms`. The extension
//! ISO/TS 32003 adds Galois/Counter Mode (`/AESV4`): [`Aes::gcm_encrypt`]
//! and [`Aes::gcm_decrypt`]. ISO/TS 32004 wraps a key with [`Aes::key_wrap`].
//!
//! # Constant-time implementation
//!
//! The cipher is bit-sliced: the S-box is evaluated as a Boolean circuit
//! over whole machine words (`sbox.rs`) and the linear layers are shifts,
//! rotations and XORs. No table is indexed by key or data and no branch
//! depends on them, which removes the cache-timing side channel of
//! table-based ("T-table") AES.
//!
//! Two layouts are used: CBC and ECB decryption of more than a few blocks
//! process eight blocks per pass in `u128` bit planes (`wide.rs`); single
//! blocks, CBC encryption (which is inherently sequential) and short
//! inputs use a packed single-block layout (`narrow.rs`).
//!
//! # Hardware acceleration
//!
//! On x86-64 CPUs with AES-NI, every operation runs on the AES
//! instructions instead (`hw.rs`), and bulk CBC/ECB decryption uses VAES
//! with AVX-512 where available, four blocks per instruction. The
//! `ARMv8` AES instructions accelerate CBC, ECB and single blocks on `AArch64`.
//! The instructions are constant time too. The CPU is checked at run time;
//! the bit-sliced code is always built and is used everywhere else
//! (including `wasm32`).

mod bits;
mod gcm;
#[cfg(target_arch = "aarch64")]
#[path = "arm.rs"]
mod hw;
#[cfg(target_arch = "x86_64")]
mod hw;
mod key;
mod modes;
mod narrow;
mod sbox;
#[cfg(test)]
mod tests;
mod wide;
mod wrap;

use std::fmt;

pub use gcm::{GCM_NONCE_LEN, GCM_TAG_LEN};
pub use modes::{
    cbc_decrypt_no_padding, cbc_decrypt_pkcs7, cbc_encrypt_no_padding, cbc_encrypt_pkcs7,
    ecb_decrypt_no_padding,
};

use crate::error::CryptoError;
use key::RoundKeys;
use narrow::Narrow;
use wide::WIDE;

/// An expanded AES key, ready to encrypt or decrypt 16-byte blocks.
///
/// The key length selects the variant: 16 bytes for AES-128, 24 for
/// AES-192, 32 for AES-256. The expanded key is overwritten with zeros when
/// the value is dropped (best effort; see the crate documentation).
///
/// # Examples
///
/// ```
/// use pdfc_crypto::aes::Aes;
/// // FIPS 197 Appendix C.1.
/// let key: Vec<u8> = (0u8..16).collect();
/// let cipher = Aes::new(&key)?;
/// let mut block = [0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77,
///                  0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff];
/// cipher.encrypt_block(&mut block);
/// assert_eq!(pdfc_crypto::to_hex(&block), "69c4e0d86a7b0430d8cdb78070b4c55a");
/// cipher.decrypt_block(&mut block);
/// assert_eq!(block[15], 0xff);
/// # Ok::<(), pdfc_crypto::CryptoError>(())
/// ```
pub struct Aes {
    /// Number of round keys.
    count: usize,
    /// The key for the bit-sliced code, when the CPU has no AES
    /// instructions.
    soft: Option<Box<RoundKeys>>,
    /// The same key prepared for the AES instructions, when the CPU has
    /// them.
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    hw: Option<hw::HwKeys>,
}

impl Aes {
    /// Expands `key` for encryption and decryption.
    ///
    /// # Errors
    ///
    /// [`CryptoError::InvalidKeyLength`] unless `key` is 16, 24 or 32
    /// bytes long.
    pub fn new(key: &[u8]) -> Result<Self, CryptoError> {
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        if let Some(backend) = hw::Backend::detect() {
            return Self::new_with(key, backend);
        }
        Self::new_soft(key)
    }

    /// The bit-sliced implementation only.
    fn new_soft(key: &[u8]) -> Result<Self, CryptoError> {
        let keys = Box::new(RoundKeys::new(key)?);
        Ok(Self {
            count: keys.count(),
            soft: Some(keys),
            #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
            hw: None,
        })
    }

    /// A cipher that uses one particular hardware backend.
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    fn new_with(key: &[u8], backend: hw::Backend) -> Result<Self, CryptoError> {
        let hw = hw::HwKeys::new(backend, key)?;
        Ok(Self {
            count: hw.count(),
            soft: None,
            hw: Some(hw),
        })
    }

    /// The key for the bit-sliced code.
    fn soft(&self) -> &RoundKeys {
        match &self.soft {
            Some(keys) => keys,
            None => unreachable!("a hardware backend does the work"),
        }
    }

    /// The hardware key schedule, if this CPU has AES instructions.
    #[inline]
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    fn hw(&self) -> Option<&hw::HwKeys> {
        self.hw.as_ref()
    }

    /// Encrypts with PKCS#7 padding using the expanded key. Supply a fresh,
    /// unpredictable IV for every message. The result omits the IV.
    #[must_use]
    pub fn cbc_encrypt_pkcs7(&self, iv: &[u8; 16], data: &[u8]) -> Vec<u8> {
        modes::cbc_encrypt_pkcs7_with(self, iv, data)
    }

    /// Decrypts CBC ciphertext and removes PKCS#7 padding using the
    /// expanded key; see [`cbc_decrypt_pkcs7`] for the errors.
    ///
    /// # Errors
    ///
    /// [`CryptoError::InvalidDataLength`] if `data` is empty or not a
    /// multiple of 16; [`CryptoError::InvalidPadding`] if the padding is
    /// malformed.
    pub fn cbc_decrypt_pkcs7(&self, iv: &[u8; 16], data: &[u8]) -> Result<Vec<u8>, CryptoError> {
        modes::cbc_decrypt_pkcs7_with(self, iv, data)
    }

    /// Decrypts CBC ciphertext that carries no padding using the expanded
    /// key, into `out`, without allocating. For a stream of records under
    /// one key this skips both the key expansion and the allocation that
    /// [`cbc_decrypt_no_padding`] performs on every call.
    ///
    /// # Errors
    ///
    /// [`CryptoError::InvalidDataLength`] if `data.len()` is not a
    /// multiple of 16 or `out.len()` differs from `data.len()`. Empty
    /// input with empty output is accepted.
    ///
    /// # Examples
    ///
    /// ```
    /// use pdfc_crypto::aes::{self, Aes};
    /// let key = [7u8; 32];
    /// let iv = [9u8; 16];
    /// let cipher = Aes::new(&key)?;
    /// let sealed = aes::cbc_encrypt_no_padding(&key, &iv, b"sixteen byte msg")?;
    /// let mut plain = [0u8; 16];
    /// cipher.cbc_decrypt_no_padding_into(&iv, &sealed, &mut plain)?;
    /// assert_eq!(&plain, b"sixteen byte msg");
    /// # Ok::<(), pdfc_crypto::CryptoError>(())
    /// ```
    pub fn cbc_decrypt_no_padding_into(
        &self,
        iv: &[u8; 16],
        data: &[u8],
        out: &mut [u8],
    ) -> Result<(), CryptoError> {
        modes::cbc_decrypt_no_padding_into(self, iv, data, out)
    }

    /// Encrypts one block in place.
    pub fn encrypt_block(&self, block: &mut [u8; 16]) {
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        if let Some(hw) = self.hw() {
            hw.encrypt_block(block);
            return;
        }
        narrow::encrypt(Narrow::pack(block), self.soft().narrow()).unpack(block);
    }

    /// Decrypts one block in place.
    pub fn decrypt_block(&self, block: &mut [u8; 16]) {
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        if let Some(hw) = self.hw() {
            hw.decrypt_block(block);
            return;
        }
        narrow::decrypt(Narrow::pack(block), self.soft().narrow()).unpack(block);
    }

    /// The round keys in the eight-block layout used by
    /// [`Aes::decrypt_wide`]; computed on demand because short inputs
    /// never need them.
    fn wide_keys(&self) -> key::WideKeys {
        self.soft().wide()
    }

    /// Decrypts eight independent blocks in place in one bit-sliced pass.
    fn decrypt_wide(keys: &key::WideKeys, blocks: &mut [[u8; 16]; WIDE]) {
        let mut state = wide::pack(blocks);
        wide::decrypt(&mut state, keys.get());
        wide::unpack(&state, blocks);
    }
}

impl fmt::Debug for Aes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.count;
        assert!(key::round_key_count_valid(count));
        // `Nr + 1 = Nk + 7` round keys, for a key of `Nk` 32-bit words.
        let bits = (count - 7) * 32;
        f.debug_struct("Aes")
            .field("key_bits", &bits)
            .finish_non_exhaustive()
    }
}
