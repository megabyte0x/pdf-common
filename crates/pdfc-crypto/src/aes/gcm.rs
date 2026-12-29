//! AES in Galois/Counter Mode (NIST SP 800-38D) with a 96-bit nonce and a
//! 128-bit tag, which is what PDF uses (ISO/TS 32003, crypt filter method
//! `/AESV4`).
//!
//! The authentication half, GHASH, multiplies in GF(2^128) without tables
//! and without branches on data, so its running time does not depend on
//! the key or the data. On x86-64 with the carry-less multiply instruction
//! (PCLMULQDQ) each 64-bit product is one instruction, and with AES-NI the
//! counter mode keystream is made eight blocks at a time. Everywhere else
//! each product is built from integer multiplications of operands whose
//! set bits sit three zero bits apart, so that carries cannot reach the
//! next kept bit, and the keystream comes from [`Aes::encrypt_block`].
//! That portable multiplier follows the method of `BearSSL`'s
//! `ghash_ctmul64`.

use super::Aes;
use crate::error::CryptoError;
use crate::util::constant_time_eq;

/// Bytes of nonce in front of the counter.
pub const GCM_NONCE_LEN: usize = 12;
/// Bytes of authentication tag after the ciphertext.
pub const GCM_TAG_LEN: usize = 16;

/// The low 64 bits of the carry-less product of `x` and `y`.
#[inline]
fn carryless_low(x: u64, y: u64) -> u64 {
    const M0: u64 = 0x1111_1111_1111_1111;
    const M1: u64 = 0x2222_2222_2222_2222;
    const M2: u64 = 0x4444_4444_4444_4444;
    const M3: u64 = 0x8888_8888_8888_8888;
    let (x0, x1, x2, x3) = (x & M0, x & M1, x & M2, x & M3);
    let (y0, y1, y2, y3) = (y & M0, y & M1, y & M2, y & M3);
    let mul = u64::wrapping_mul;
    let z0 = mul(x0, y0) ^ mul(x1, y3) ^ mul(x2, y2) ^ mul(x3, y1);
    let z1 = mul(x0, y1) ^ mul(x1, y0) ^ mul(x2, y3) ^ mul(x3, y2);
    let z2 = mul(x0, y2) ^ mul(x1, y1) ^ mul(x2, y0) ^ mul(x3, y3);
    let z3 = mul(x0, y3) ^ mul(x1, y2) ^ mul(x2, y1) ^ mul(x3, y0);
    (z0 & M0) | (z1 & M1) | (z2 & M2) | (z3 & M3)
}

/// The low and high halves of the carry-less product of two 64-bit
/// values (bits 0 to 63 and 64 to 126), portable. The high half comes from
/// the product of the bit-reversed operands.
#[inline]
fn product_portable(x: u64, y: u64) -> (u64, u64) {
    let high = carryless_low(x.reverse_bits(), y.reverse_bits()).reverse_bits() >> 1;
    (carryless_low(x, y), high)
}

/// The same product with the carry-less multiply instruction.
#[cfg(target_arch = "x86_64")]
#[inline]
#[target_feature(enable = "pclmulqdq")]
fn product_clmul(x: u64, y: u64) -> (u64, u64) {
    use core::arch::x86_64::{
        _mm_clmulepi64_si128, _mm_cvtsi64_si128, _mm_cvtsi128_si64, _mm_unpackhi_epi64,
    };
    let product = _mm_clmulepi64_si128(_mm_cvtsi64_si128(x as i64), _mm_cvtsi64_si128(y as i64), 0);
    (
        _mm_cvtsi128_si64(product) as u64,
        _mm_cvtsi128_si64(_mm_unpackhi_epi64(product, product)) as u64,
    )
}

/// A block as two big-endian words: (first eight bytes, last eight).
fn halves(block: &[u8; 16]) -> (u64, u64) {
    let value = u128::from_be_bytes(*block);
    ((value >> 64) as u64, value as u64)
}

/// GHASH (SP 800-38D section 6.4) over whole blocks.
struct Ghash {
    /// The hash key, as [`halves`] gives it: (high, low).
    key: (u64, u64),
    low: u64,
    high: u64,
    /// The CPU has the carry-less multiply instruction.
    clmul: bool,
}

/// The 255-bit carry-less product of two field elements, each given as
/// (high, low) words, before the shift and the reduction: four words, low
/// first. Products may be added, by exclusive or, before [`reduce`].
#[inline]
fn multiply(y: (u64, u64), h: (u64, u64), product: impl Fn(u64, u64) -> (u64, u64)) -> [u64; 4] {
    let ((y1, y0), (h1, h0)) = (y, h);
    // Karatsuba: three products of 64 by 64 bits.
    let (z0, z0h) = product(y0, h0);
    let (z1, z1h) = product(y1, h1);
    let (z2, z2h) = product(y0 ^ y1, h0 ^ h1);
    let (z2, z2h) = (z2 ^ z0 ^ z1, z2h ^ z0h ^ z1h);
    [z0, z0h ^ z2, z1 ^ z2h, z1h]
}

/// Brings a product from [`multiply`] back into the field: (high, low).
#[inline]
fn reduce([v0, v1, v2, v3]: [u64; 4]) -> (u64, u64) {
    // Shifted left by one, because GHASH numbers bits from the other end.
    let v3 = (v3 << 1) | (v2 >> 63);
    let v2 = (v2 << 1) | (v1 >> 63);
    let v1 = (v1 << 1) | (v0 >> 63);
    let v0 = v0 << 1;
    // Reduction modulo x^128 + x^7 + x^2 + x + 1.
    let v2 = v2 ^ v0 ^ (v0 >> 1) ^ (v0 >> 2) ^ (v0 >> 7);
    let v1 = v1 ^ (v0 << 63) ^ (v0 << 62) ^ (v0 << 57);
    let v3 = v3 ^ v1 ^ (v1 >> 1) ^ (v1 >> 2) ^ (v1 >> 7);
    let v2 = v2 ^ (v1 << 63) ^ (v1 << 62) ^ (v1 << 57);
    (v3, v2)
}

/// One GHASH step: adds `block` to the state and multiplies by the key.
#[inline]
fn step(
    state: (u64, u64),
    key: (u64, u64),
    block: &[u8; 16],
    product: impl Fn(u64, u64) -> (u64, u64),
) -> (u64, u64) {
    let (block_high, block_low) = halves(block);
    reduce(multiply(
        (state.0 ^ block_high, state.1 ^ block_low),
        key,
        product,
    ))
}

/// Blocks hashed per reduction with the carry-less multiply instruction.
#[cfg(target_arch = "x86_64")]
const GROUP: usize = 4;

/// GHASH over `blocks` with the carry-less multiply instruction. Four
/// blocks at a time are multiplied by the fourth to first powers of the
/// key, independently of each other, and reduced once:
/// `(X + B1) H^4 + B2 H^3 + B3 H^2 + B4 H`.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "pclmulqdq")]
fn blocks_clmul(mut state: (u64, u64), key: (u64, u64), blocks: &[[u8; 16]]) -> (u64, u64) {
    let product = |x, y| product_clmul(x, y);
    let (groups, rest) = blocks.as_chunks::<GROUP>();
    if !groups.is_empty() {
        // powers[i] is the key to the power GROUP - i.
        let mut powers = [key; GROUP];
        for index in (0..GROUP - 1).rev() {
            powers[index] = reduce(multiply(powers[index + 1], key, product));
        }
        for group in groups {
            let mut sum = [0u64; 4];
            for (index, (block, power)) in group.iter().zip(&powers).enumerate() {
                let (mut high, mut low) = halves(block);
                if index == 0 {
                    (high, low) = (high ^ state.0, low ^ state.1);
                }
                let term = multiply((high, low), *power, product);
                for (word, part) in sum.iter_mut().zip(term) {
                    *word ^= part;
                }
            }
            state = reduce(sum);
        }
    }
    for block in rest {
        state = step(state, key, block, product);
    }
    state
}

impl Ghash {
    fn new(cipher: &Aes) -> Self {
        let mut block = [0u8; 16];
        cipher.encrypt_block(&mut block);
        Self {
            key: halves(&block),
            low: 0,
            high: 0,
            #[cfg(target_arch = "x86_64")]
            clmul: std::is_x86_feature_detected!("pclmulqdq"),
            #[cfg(not(target_arch = "x86_64"))]
            clmul: false,
        }
    }

    /// Adds whole blocks.
    fn blocks(&mut self, blocks: &[[u8; 16]]) {
        let mut state = (self.high, self.low);
        #[cfg(target_arch = "x86_64")]
        if self.clmul && std::is_x86_feature_detected!("pclmulqdq") {
            // SAFETY: the CPU has PCLMULQDQ, checked on this line.
            #[allow(unsafe_code)]
            let state = unsafe { blocks_clmul(state, self.key, blocks) };
            (self.high, self.low) = state;
            return;
        }
        debug_assert!(!self.clmul);
        for block in blocks {
            state = step(state, self.key, block, product_portable);
        }
        (self.high, self.low) = state;
    }

    /// Adds `data`, padded with zeros to a whole block.
    fn update(&mut self, data: &[u8]) {
        let (blocks, rest) = data.as_chunks::<16>();
        self.blocks(blocks);
        if !rest.is_empty() {
            let mut last = [0u8; 16];
            last[..rest.len()].copy_from_slice(rest);
            self.blocks(&[last]);
        }
    }

    fn finish(mut self, associated_len: usize, data_len: usize) -> [u8; 16] {
        let mut lengths = [0u8; 16];
        lengths[..8].copy_from_slice(&((associated_len as u64) * 8).to_be_bytes());
        lengths[8..].copy_from_slice(&((data_len as u64) * 8).to_be_bytes());
        self.blocks(&[lengths]);
        ((u128::from(self.high) << 64) | u128::from(self.low)).to_be_bytes()
    }
}

/// The counter block for a 96-bit nonce.
fn counter_block(nonce: &[u8; GCM_NONCE_LEN], counter: u32) -> [u8; 16] {
    let mut block = [0u8; 16];
    block[..GCM_NONCE_LEN].copy_from_slice(nonce);
    block[GCM_NONCE_LEN..].copy_from_slice(&counter.to_be_bytes());
    block
}

/// Longest message of one nonce: the counter has 32 bits and two values are
/// taken (SP 800-38D section 5.2.1.1).
const GCM_DATA_MAX: u64 = ((1 << 32) - 2) * 16;

impl Aes {
    /// XORs `data` with the keystream that starts at counter 2.
    fn gcm_keystream(&self, nonce: &[u8; GCM_NONCE_LEN], data: &mut [u8]) {
        #[cfg(target_arch = "x86_64")]
        if let Some(hw) = self.hw() {
            hw.ctr_xor(nonce, 2, data);
            return;
        }
        let mut counter = 2u32;
        for chunk in data.chunks_mut(16) {
            let mut block = counter_block(nonce, counter);
            self.encrypt_block(&mut block);
            for (byte, key) in chunk.iter_mut().zip(block) {
                *byte ^= key;
            }
            counter = counter.wrapping_add(1);
        }
    }

    fn gcm_tag(
        &self,
        nonce: &[u8; GCM_NONCE_LEN],
        associated: &[u8],
        ciphertext: &[u8],
    ) -> [u8; GCM_TAG_LEN] {
        let mut hash = Ghash::new(self);
        hash.update(associated);
        hash.update(ciphertext);
        let mut tag = hash.finish(associated.len(), ciphertext.len());
        let mut mask = counter_block(nonce, 1);
        self.encrypt_block(&mut mask);
        for (byte, key) in tag.iter_mut().zip(mask) {
            *byte ^= key;
        }
        tag
    }

    /// Encrypts `data` in Galois/Counter Mode and returns the ciphertext
    /// followed by the 16-byte tag. `associated` is authenticated and not
    /// encrypted; it may be empty.
    ///
    /// A nonce must never be used twice under one key: a repeat reveals
    /// the XOR of the two messages and lets tags be forged.
    ///
    /// # Errors
    ///
    /// [`CryptoError::InvalidDataLength`] when `data` is longer than the
    /// mode allows for one nonce (about 64 GiB).
    ///
    /// # Examples
    ///
    /// ```
    /// use pdfc_crypto::aes::Aes;
    /// let cipher = Aes::new(&[0u8; 16])?;
    /// // NIST's test case 2: one block of zeros under a zero key and nonce.
    /// let sealed = cipher.gcm_encrypt(&[0; 12], b"", &[0; 16])?;
    /// assert_eq!(
    ///     pdfc_crypto::to_hex(&sealed),
    ///     "0388dace60b6a392f328c2b971b2fe78ab6e47d42cec13bdf53a67b21257bddf"
    /// );
    /// assert_eq!(cipher.gcm_decrypt(&[0; 12], b"", &sealed)?, [0; 16]);
    /// # Ok::<(), pdfc_crypto::CryptoError>(())
    /// ```
    pub fn gcm_encrypt(
        &self,
        nonce: &[u8; GCM_NONCE_LEN],
        associated: &[u8],
        data: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        if data.len() as u64 > GCM_DATA_MAX {
            return Err(CryptoError::InvalidDataLength);
        }
        let mut out = Vec::with_capacity(data.len() + GCM_TAG_LEN);
        out.extend_from_slice(data);
        self.gcm_keystream(nonce, &mut out);
        let tag = self.gcm_tag(nonce, associated, &out);
        out.extend_from_slice(&tag);
        Ok(out)
    }

    /// Checks the tag at the end of `sealed` and returns the plaintext.
    /// Nothing is decrypted when the tag does not match.
    ///
    /// # Errors
    ///
    /// [`CryptoError::InvalidDataLength`] when `sealed` is shorter than a
    /// tag or longer than the mode allows;
    /// [`CryptoError::AuthenticationFailed`] when the tag does not match,
    /// which means a wrong key or nonce, or changed data.
    pub fn gcm_decrypt(
        &self,
        nonce: &[u8; GCM_NONCE_LEN],
        associated: &[u8],
        sealed: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        let Some(split) = sealed.len().checked_sub(GCM_TAG_LEN) else {
            return Err(CryptoError::InvalidDataLength);
        };
        if split as u64 > GCM_DATA_MAX {
            return Err(CryptoError::InvalidDataLength);
        }
        let (ciphertext, tag) = sealed.split_at(split);
        let expected = self.gcm_tag(nonce, associated, ciphertext);
        if !constant_time_eq(&expected, tag) {
            return Err(CryptoError::AuthenticationFailed);
        }
        let mut out = ciphertext.to_vec();
        self.gcm_keystream(nonce, &mut out);
        Ok(out)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::test_util::hex;

    /// (key, nonce, associated data, plaintext, ciphertext, tag), from "The
    /// Galois/Counter Mode of Operation" by D. A. `McGrew` and J. Viega,
    /// appendix B.
    const VECTORS: &[[&str; 6]] = &[
        // Test case 1.
        [
            "00000000000000000000000000000000",
            "000000000000000000000000",
            "",
            "",
            "",
            "58e2fccefa7e3061367f1d57a4e7455a",
        ],
        // Test case 2.
        [
            "00000000000000000000000000000000",
            "000000000000000000000000",
            "",
            "00000000000000000000000000000000",
            "0388dace60b6a392f328c2b971b2fe78",
            "ab6e47d42cec13bdf53a67b21257bddf",
        ],
        // Test case 4: associated data and a short last block.
        [
            "feffe9928665731c6d6a8f9467308308",
            "cafebabefacedbaddecaf888",
            "feedfacedeadbeeffeedfacedeadbeefabaddad2",
            "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a72\
             1c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39",
            "42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e\
             21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091",
            "5bc94fbc3221a5db94fae95ae7121a47",
        ],
        // Test case 13: AES-256.
        [
            "0000000000000000000000000000000000000000000000000000000000000000",
            "000000000000000000000000",
            "",
            "",
            "",
            "530f8afbc74536b9a963b4f1c4cb738b",
        ],
        // Test case 16: AES-256 with associated data.
        [
            "feffe9928665731c6d6a8f9467308308feffe9928665731c6d6a8f9467308308",
            "cafebabefacedbaddecaf888",
            "feedfacedeadbeeffeedfacedeadbeefabaddad2",
            "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a72\
             1c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39",
            "522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa\
             8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f662",
            "76fc6ece0f4e1768cddf8853bb2d551b",
        ],
    ];

    fn nonce_of(text: &str) -> [u8; GCM_NONCE_LEN] {
        hex(text).try_into().unwrap()
    }

    #[test]
    fn published_vectors() {
        for [key, nonce, associated, plain, cipher_text, tag] in VECTORS {
            let strip = |text: &str| text.replace(' ', "");
            let (plain, cipher_text) = (hex(&strip(plain)), hex(&strip(cipher_text)));
            let associated = hex(associated);
            let mut sealed = cipher_text.clone();
            sealed.extend(hex(tag));
            for cipher in [
                Aes::new(&hex(key)).unwrap(),
                Aes::new_soft(&hex(key)).unwrap(),
            ] {
                let nonce = nonce_of(nonce);
                assert_eq!(
                    cipher.gcm_encrypt(&nonce, &associated, &plain).unwrap(),
                    sealed
                );
                assert_eq!(
                    cipher.gcm_decrypt(&nonce, &associated, &sealed).unwrap(),
                    plain
                );
            }
        }
    }

    #[test]
    fn both_multipliers_agree() {
        // The portable product against the instruction, where the CPU has
        // it, over blocks of every byte pattern a simple generator gives.
        let cipher = Aes::new_soft(&[0x42; 16]).unwrap();
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let mut blocks = vec![[0u8; 16]; 300];
        for block in &mut blocks {
            for byte in block.iter_mut() {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                *byte = (seed >> 56) as u8;
            }
        }
        blocks[7] = [0xFF; 16];
        blocks[8] = [0; 16];
        let mut fast = Ghash::new(&cipher);
        let mut slow = Ghash::new(&cipher);
        slow.clmul = false;
        fast.blocks(&blocks);
        slow.blocks(&blocks);
        assert_eq!((fast.high, fast.low), (slow.high, slow.low));
        assert_ne!((slow.high, slow.low), (0, 0));
    }

    #[test]
    fn any_change_is_refused() {
        let cipher = Aes::new(&[7u8; 32]).unwrap();
        let nonce = [3u8; GCM_NONCE_LEN];
        let message: Vec<u8> = (0..100u8).collect();
        let sealed = cipher.gcm_encrypt(&nonce, b"header", &message).unwrap();
        assert_eq!(sealed.len(), message.len() + GCM_TAG_LEN);
        assert_eq!(
            cipher.gcm_decrypt(&nonce, b"header", &sealed).unwrap(),
            message
        );
        for index in 0..sealed.len() {
            let mut changed = sealed.clone();
            changed[index] ^= 0x10;
            assert_eq!(
                cipher.gcm_decrypt(&nonce, b"header", &changed),
                Err(CryptoError::AuthenticationFailed)
            );
        }
        assert_eq!(
            cipher.gcm_decrypt(&nonce, b"other", &sealed),
            Err(CryptoError::AuthenticationFailed)
        );
        assert_eq!(
            cipher.gcm_decrypt(&[4u8; GCM_NONCE_LEN], b"header", &sealed),
            Err(CryptoError::AuthenticationFailed)
        );
        assert_eq!(
            cipher.gcm_decrypt(&nonce, b"header", &sealed[..15]),
            Err(CryptoError::InvalidDataLength)
        );
        // Only a tag: the empty message.
        let empty = cipher.gcm_encrypt(&nonce, b"", b"").unwrap();
        assert_eq!(empty.len(), GCM_TAG_LEN);
        assert_eq!(cipher.gcm_decrypt(&nonce, b"", &empty).unwrap(), b"");
    }
}
