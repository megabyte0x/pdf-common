//! Hardware AES on x86-64.
//!
//! Two backends, picked at run time from what the CPU reports:
//!
//! * **VAES + AVX-512** (`Vaes512`): one instruction runs an AES round on
//!   four blocks held in a 512-bit register. CBC and ECB decryption have no
//!   dependency between blocks, so the bulk loop keeps 32 blocks (eight
//!   registers) in flight to cover the instruction latency. Built only when
//!   the compiler supports these target features (`cfg(pdfc_avx512)`, set
//!   by `build.rs` on Rust 1.89 and later).
//! * **AES-NI** (`AesNi`): one block per instruction, eight blocks in
//!   flight for bulk decryption; also used for single blocks and for CBC
//!   encryption, which is sequential by nature.
//!
//! Like the bit-sliced fallback, the AES instructions run in constant
//! time: no table is indexed by key or data and no branch depends on
//! them.
//!
//! Decryption uses the "equivalent inverse cipher" of FIPS 197 §5.3.5,
//! which is what the `AESDEC` instruction implements: the middle round
//! keys are passed through `InvMixColumns` (the `AESIMC` instruction) and
//! applied in reverse order.
//!
//! Every function here that uses the instructions is a safe
//! `#[target_feature]` function. The public entry points re-check the CPU
//! features immediately before each call, so the only `unsafe` is that
//! call.

use core::arch::x86_64::{
    __m128i, _mm_aesdec_si128, _mm_aesdeclast_si128, _mm_aesenc_si128, _mm_aesenclast_si128,
    _mm_aesimc_si128, _mm_cvtsi128_si32, _mm_or_si128, _mm_set1_epi32, _mm_setzero_si128,
    _mm_shuffle_epi32, _mm_slli_epi32, _mm_slli_si128, _mm_srli_epi32, _mm_xor_si128,
};
#[cfg(pdfc_avx512)]
#[clippy::msrv = "1.89"]
use core::arch::x86_64::{
    __m512i, _mm512_aesdec_epi128, _mm512_aesdeclast_epi128, _mm512_alignr_epi64,
    _mm512_broadcast_i32x4, _mm512_extracti32x4_epi32, _mm512_xor_si512,
};

use std::mem::MaybeUninit;

use crate::x86::{load128, store128, store128_uninit};
#[cfg(pdfc_avx512)]
#[clippy::msrv = "1.89"]
use crate::x86::{load512, store512_uninit};

use super::key::{KeyBytes, RCON, ROUND_KEYS_MAX, expand, round_key_count_valid};
use crate::error::CryptoError;
use crate::util::wipe;

/// Which instruction set the keys were prepared for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Backend {
    /// AES-NI, one block per instruction.
    AesNi,
    /// VAES with AVX-512, four blocks per instruction.
    #[cfg(pdfc_avx512)]
    #[clippy::msrv = "1.89"]
    Vaes512,
}

/// Whether the CPU has AES-NI.
#[inline]
fn has_aes_ni() -> bool {
    std::arch::is_x86_feature_detected!("aes")
}

/// Whether the CPU has VAES with AVX-512F (and AES-NI for the tails).
#[cfg(pdfc_avx512)]
#[clippy::msrv = "1.89"]
#[inline]
fn has_vaes512() -> bool {
    std::arch::is_x86_feature_detected!("vaes")
        && std::arch::is_x86_feature_detected!("avx512f")
        && std::arch::is_x86_feature_detected!("aes")
}

impl Backend {
    /// The fastest backend this CPU supports, if any.
    pub(super) fn detect() -> Option<Self> {
        #[cfg(pdfc_avx512)]
        if has_vaes512() {
            return Some(Self::Vaes512);
        }
        has_aes_ni().then_some(Self::AesNi)
    }

    /// `SubWord` of the key expansion: the S-box applied to four bytes.
    #[inline]
    #[allow(clippy::unused_self)] // That there is a backend is the point.
    fn sub_word(self, word: u32) -> u32 {
        // A `Backend` exists only on a CPU with AES-NI.
        assert!(has_aes_ni());
        // SAFETY: `has_aes_ni()` returned true just above.
        #[allow(unsafe_code)]
        unsafe {
            sub_word_ni(word)
        }
    }

    /// Every backend this CPU supports, for tests that compare them.
    #[cfg(test)]
    pub(super) fn all() -> Vec<Self> {
        let mut all = Vec::new();
        if has_aes_ni() {
            all.push(Self::AesNi);
        }
        #[cfg(pdfc_avx512)]
        if has_vaes512() {
            all.push(Self::Vaes512);
        }
        all
    }
}

/// Round keys prepared for the hardware backends, wiped on drop.
pub(super) struct HwKeys {
    #[cfg_attr(not(pdfc_avx512), allow(dead_code))]
    backend: Backend,
    /// Number of rounds, `Nr` (10, 12 or 14).
    rounds: usize,
    /// Encryption round keys, in the order they are applied.
    enc: [[u8; 16]; ROUND_KEYS_MAX],
    /// Decryption round keys of the equivalent inverse cipher, in the order
    /// they are applied.
    dec: [[u8; 16]; ROUND_KEYS_MAX],
}

impl HwKeys {
    /// Expands a 16-, 24- or 32-byte key for `backend`.
    pub(super) fn new(backend: Backend, key: &[u8]) -> Result<Self, CryptoError> {
        // A `Backend` exists only on a CPU with AES-NI.
        assert!(has_aes_ni());
        let (enc, count) = if let Ok(key) = key.try_into() {
            // SAFETY: `has_aes_ni()` returned true just above.
            #[allow(unsafe_code)]
            unsafe {
                expand_128(key)
            }
        } else {
            expand(key, |word| backend.sub_word(word))?
        };
        assert!(round_key_count_valid(count));
        let rounds = count - 1;
        let mut dec = [[0u8; 16]; ROUND_KEYS_MAX];
        // SAFETY: `has_aes_ni()` returned true above.
        #[allow(unsafe_code)]
        unsafe {
            inverse_keys(&enc, rounds, &mut dec);
        }
        // The equivalent inverse cipher applies the same outer keys in the
        // opposite order. Checked in debug builds only: the keys are secret
        // and a release build compares no secret data.
        debug_assert!(dec[0] == enc[rounds] && dec[rounds] == enc[0]);
        Ok(Self {
            backend,
            rounds,
            enc,
            dec,
        })
    }

    /// Number of round keys.
    pub(super) const fn count(&self) -> usize {
        self.rounds + 1
    }

    /// Encrypts one block in place.
    pub(super) fn encrypt_block(&self, block: &mut [u8; 16]) {
        // `HwKeys` exists only on a CPU with AES-NI.
        assert!(has_aes_ni());
        // SAFETY: `has_aes_ni()` returned true just above.
        #[allow(unsafe_code)]
        unsafe {
            encrypt_one(&self.enc, self.rounds, block);
        }
    }

    /// Decrypts one block in place.
    pub(super) fn decrypt_block(&self, block: &mut [u8; 16]) {
        // `HwKeys` exists only on a CPU with AES-NI.
        assert!(has_aes_ni());
        // SAFETY: `has_aes_ni()` returned true just above.
        #[allow(unsafe_code)]
        unsafe {
            decrypt_one(&self.dec, self.rounds, block);
        }
    }

    /// Counter mode: XORs `data` with the encryptions of the blocks `nonce`
    /// followed by a 32-bit big-endian counter that starts at `counter`
    /// and wraps, eight blocks in flight.
    pub(super) fn ctr_xor(&self, nonce: &[u8; 12], counter: u32, data: &mut [u8]) {
        // `HwKeys` exists only on a CPU with AES-NI.
        assert!(has_aes_ni());
        // SAFETY: `has_aes_ni()` returned true just above.
        #[allow(unsafe_code)]
        unsafe {
            match self.rounds {
                10 => ctr_ni::<10>(&self.enc, nonce, counter, data),
                12 => ctr_ni::<12>(&self.enc, nonce, counter, data),
                _ => ctr_ni::<14>(&self.enc, nonce, counter, data),
            }
        }
    }

    /// CBC-encrypts the whole blocks of `data` into `out` (same length),
    /// starting from the chaining value `chain` and leaving the last
    /// ciphertext block in it.
    pub(super) fn cbc_encrypt(&self, chain: &mut [u8; 16], data: &[u8], out: &mut [u8]) {
        assert_eq!(data.len(), out.len());
        assert!(data.len().is_multiple_of(16));
        // `HwKeys` exists only on a CPU with AES-NI.
        assert!(has_aes_ni());
        // SAFETY: `has_aes_ni()` returned true just above.
        #[allow(unsafe_code)]
        unsafe {
            cbc_encrypt_ni(&self.enc, self.rounds, chain, data, out);
        }
    }

    /// Decrypts the whole blocks of `data` into `out` (same length): CBC
    /// with `iv`, or ECB without.
    pub(super) fn decrypt(&self, iv: Option<&[u8; 16]>, data: &[u8], out: &mut [u8]) {
        assert_eq!(data.len(), out.len());
        // SAFETY: `MaybeUninit<u8>` has the size and alignment of `u8`, the
        // slice covers exactly the `out.len()` bytes of `out`, and the
        // kernels only store whole initialized vectors through this view
        // (they never read it or write `MaybeUninit::uninit()`), so `out`
        // stays initialized.
        #[allow(unsafe_code)]
        let out: &mut [MaybeUninit<u8>] = unsafe {
            std::slice::from_raw_parts_mut(out.as_mut_ptr().cast::<MaybeUninit<u8>>(), out.len())
        };
        self.decrypt_uninit(iv, data, out);
    }

    /// [`Self::decrypt`] into a new vector, filled directly rather than
    /// zeroed first: zeroing 1 MiB took about 35 µs on a Xeon with VAES,
    /// a third of the time of the decryption it precedes.
    pub(super) fn decrypt_to_vec(&self, iv: Option<&[u8; 16]>, data: &[u8]) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::with_capacity(data.len());
        self.decrypt_uninit(iv, data, &mut out.spare_capacity_mut()[..data.len()]);
        // SAFETY: `decrypt_uninit` asserts that `out` is as long as `data`
        // and its kernels write every block of it (the loops below cover
        // the 32-, 8-, 4- and 1-block groups of `data` with no gap), so the
        // first `data.len()` bytes of the capacity are initialized.
        #[allow(unsafe_code)]
        unsafe {
            out.set_len(data.len());
        }
        out
    }

    /// Picks the kernel for the key size, mode and CPU.
    fn decrypt_uninit(&self, iv: Option<&[u8; 16]>, data: &[u8], out: &mut [MaybeUninit<u8>]) {
        assert_eq!(data.len(), out.len());
        assert!(data.len().is_multiple_of(16));
        assert!(matches!(self.rounds, 10 | 12 | 14));
        let zero = [0u8; 16];
        let chain = iv.unwrap_or(&zero);
        let cbc = iv.is_some();
        #[cfg(pdfc_avx512)]
        if self.backend == Backend::Vaes512 && has_vaes512() {
            // SAFETY: `has_vaes512()` returned true just above.
            #[allow(unsafe_code)]
            unsafe {
                match (self.rounds, cbc) {
                    (10, true) => decrypt_vaes512::<10, true>(&self.dec, chain, data, out),
                    (12, true) => decrypt_vaes512::<12, true>(&self.dec, chain, data, out),
                    (_, true) => decrypt_vaes512::<14, true>(&self.dec, chain, data, out),
                    (10, false) => decrypt_vaes512::<10, false>(&self.dec, chain, data, out),
                    (12, false) => decrypt_vaes512::<12, false>(&self.dec, chain, data, out),
                    (_, false) => decrypt_vaes512::<14, false>(&self.dec, chain, data, out),
                }
            }
            return;
        }
        // `HwKeys` exists only on a CPU with AES-NI.
        assert!(has_aes_ni());
        // SAFETY: `has_aes_ni()` returned true just above.
        #[allow(unsafe_code)]
        unsafe {
            match (self.rounds, cbc) {
                (10, true) => decrypt_ni::<10, true>(&self.dec, chain, data, out),
                (12, true) => decrypt_ni::<12, true>(&self.dec, chain, data, out),
                (_, true) => decrypt_ni::<14, true>(&self.dec, chain, data, out),
                (10, false) => decrypt_ni::<10, false>(&self.dec, chain, data, out),
                (12, false) => decrypt_ni::<12, false>(&self.dec, chain, data, out),
                (_, false) => decrypt_ni::<14, false>(&self.dec, chain, data, out),
            }
        }
    }
}

impl Drop for HwKeys {
    fn drop(&mut self) {
        wipe(&mut self.enc);
        wipe(&mut self.dec);
    }
}

/// The last round of AES with a round key of zeros: `ShiftRows`, which
/// changes nothing when all four columns are the same, and `SubBytes`.
#[inline]
#[target_feature(enable = "aes")]
fn sub_word_ni(word: u32) -> u32 {
    let columns = _mm_set1_epi32(word as i32);
    let out = _mm_aesenclast_si128(columns, _mm_setzero_si128());
    _mm_cvtsi128_si32(out) as u32
}

/// The key expansion for AES-128. Each round key depends on the one before
/// it, so this runs on whole round keys rather than words.
#[target_feature(enable = "aes")]
fn expand_128(key: &[u8; 16]) -> KeyBytes {
    let mut keys = [[0u8; 16]; ROUND_KEYS_MAX];
    keys[0] = *key;
    let mut previous = load128(key);
    for (slot, rcon) in keys[1..].iter_mut().zip(RCON) {
        // `SubWord` of the last word, with the round constant added one
        // byte higher than it belongs, and then `RotWord`, which is a
        // rotation by one byte toward the lower end.
        let last = _mm_shuffle_epi32::<0xff>(previous);
        let word = _mm_aesenclast_si128(last, _mm_set1_epi32(i32::from(rcon) << 8));
        let word = _mm_or_si128(_mm_srli_epi32::<8>(word), _mm_slli_epi32::<24>(word));
        // Word i of the new key is the sum of words 0..=i of the old one
        // and that word.
        let sums = _mm_xor_si128(previous, _mm_slli_si128::<4>(previous));
        let sums = _mm_xor_si128(sums, _mm_slli_si128::<8>(sums));
        previous = _mm_xor_si128(sums, word);
        store128(slot, previous);
    }
    (keys, 1 + RCON.len())
}

/// Loads the round keys into registers.
#[inline]
#[target_feature(enable = "aes")]
fn load_keys(keys: &[[u8; 16]; ROUND_KEYS_MAX]) -> [__m128i; ROUND_KEYS_MAX] {
    let mut out = [_mm_setzero_si128(); ROUND_KEYS_MAX];
    for (dst, key) in out.iter_mut().zip(keys) {
        *dst = load128(key);
    }
    out
}

/// Derives the decryption keys of the equivalent inverse cipher.
#[target_feature(enable = "aes")]
fn inverse_keys(
    enc: &[[u8; 16]; ROUND_KEYS_MAX],
    rounds: usize,
    dec: &mut [[u8; 16]; ROUND_KEYS_MAX],
) {
    assert!(matches!(rounds, 10 | 12 | 14));
    dec[0] = enc[rounds];
    for i in 1..rounds {
        store128(&mut dec[i], _mm_aesimc_si128(load128(&enc[rounds - i])));
    }
    dec[rounds] = enc[0];
}

/// Encrypts one block with `rounds` rounds.
#[target_feature(enable = "aes")]
fn encrypt_one(enc: &[[u8; 16]; ROUND_KEYS_MAX], rounds: usize, block: &mut [u8; 16]) {
    debug_assert!(matches!(rounds, 10 | 12 | 14));
    let k = load_keys(enc);
    let mut s = _mm_xor_si128(load128(block), k[0]);
    for key in &k[1..rounds] {
        s = _mm_aesenc_si128(s, *key);
    }
    store128(block, _mm_aesenclast_si128(s, k[rounds]));
}

/// Decrypts one block with `rounds` rounds.
#[target_feature(enable = "aes")]
fn decrypt_one(dec: &[[u8; 16]; ROUND_KEYS_MAX], rounds: usize, block: &mut [u8; 16]) {
    debug_assert!(matches!(rounds, 10 | 12 | 14));
    let k = load_keys(dec);
    let mut s = _mm_xor_si128(load128(block), k[0]);
    for key in &k[1..rounds] {
        s = _mm_aesdec_si128(s, *key);
    }
    store128(block, _mm_aesdeclast_si128(s, k[rounds]));
}

/// CBC encryption, one block at a time (each block depends on the last).
#[target_feature(enable = "aes")]
fn cbc_encrypt_ni(
    enc: &[[u8; 16]; ROUND_KEYS_MAX],
    rounds: usize,
    chain: &mut [u8; 16],
    data: &[u8],
    out: &mut [u8],
) {
    debug_assert!(matches!(rounds, 10 | 12 | 14));
    debug_assert_eq!(data.len(), out.len());
    let k = load_keys(enc);
    let mut c = load128(chain);
    for (src, dst) in data
        .as_chunks::<16>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<16>().0)
    {
        // Fold the first round key into the plaintext before it meets the
        // chaining value, so only the XOR with `c` is on the serial path.
        let p = _mm_xor_si128(load128(src), k[0]);
        let mut s = _mm_xor_si128(p, c);
        for key in &k[1..rounds] {
            s = _mm_aesenc_si128(s, *key);
        }
        c = _mm_aesenclast_si128(s, k[rounds]);
        store128(dst, c);
    }
    store128(chain, c);
}

/// Counter mode with AES-NI; see [`HwKeys::ctr_xor`].
#[target_feature(enable = "aes")]
fn ctr_ni<const NR: usize>(
    enc: &[[u8; 16]; ROUND_KEYS_MAX],
    nonce: &[u8; 12],
    mut counter: u32,
    data: &mut [u8],
) {
    const LANES: usize = 8;
    const { assert!(NR == 10 || NR == 12 || NR == 14) };
    let k = load_keys(enc);
    let mut block = [0u8; 16];
    block[..12].copy_from_slice(nonce);
    let (groups, tail) = data.as_chunks_mut::<{ 16 * LANES }>();
    for group in groups {
        let blocks = group.as_chunks_mut::<16>().0;
        let mut s = [_mm_setzero_si128(); LANES];
        for lane in &mut s {
            block[12..].copy_from_slice(&counter.to_be_bytes());
            counter = counter.wrapping_add(1);
            *lane = _mm_xor_si128(load128(&block), k[0]);
        }
        for key in &k[1..NR] {
            for lane in &mut s {
                *lane = _mm_aesenc_si128(*lane, *key);
            }
        }
        for (lane, bytes) in s.iter().zip(blocks) {
            let stream = _mm_aesenclast_si128(*lane, k[NR]);
            store128(bytes, _mm_xor_si128(load128(bytes), stream));
        }
    }
    for chunk in tail.chunks_mut(16) {
        block[12..].copy_from_slice(&counter.to_be_bytes());
        counter = counter.wrapping_add(1);
        let mut s = _mm_xor_si128(load128(&block), k[0]);
        for key in &k[1..NR] {
            s = _mm_aesenc_si128(s, *key);
        }
        let mut stream = [0u8; 16];
        store128(&mut stream, _mm_aesenclast_si128(s, k[NR]));
        for (byte, key) in chunk.iter_mut().zip(stream) {
            *byte ^= key;
        }
    }
}

/// Decrypts one block (after the round keys are in registers).
#[inline]
#[target_feature(enable = "aes")]
fn decrypt_block_ni<const NR: usize>(k: &[__m128i; ROUND_KEYS_MAX], c: __m128i) -> __m128i {
    let mut s = _mm_xor_si128(c, k[0]);
    for key in &k[1..NR] {
        s = _mm_aesdec_si128(s, *key);
    }
    _mm_aesdeclast_si128(s, k[NR])
}

/// Bulk decryption with AES-NI, eight blocks in flight. `CBC` selects CBC
/// (XOR with the previous ciphertext block, `iv` first) or ECB.
#[target_feature(enable = "aes")]
fn decrypt_ni<const NR: usize, const CBC: bool>(
    dec: &[[u8; 16]; ROUND_KEYS_MAX],
    iv: &[u8; 16],
    data: &[u8],
    out: &mut [MaybeUninit<u8>],
) {
    const LANES: usize = 8;
    const { assert!(NR == 10 || NR == 12 || NR == 14) };
    debug_assert_eq!(data.len(), out.len());
    let k = load_keys(dec);
    let mut prev = load128(iv);
    let (groups, tail) = data.as_chunks::<{ 16 * LANES }>();
    let (out_groups, out_tail) = out.as_chunks_mut::<{ 16 * LANES }>();
    for (src, dst) in groups.iter().zip(out_groups) {
        let src = src.as_chunks::<16>().0;
        let dst = dst.as_chunks_mut::<16>().0;
        let mut c = [_mm_setzero_si128(); LANES];
        let mut s = [_mm_setzero_si128(); LANES];
        for j in 0..LANES {
            c[j] = load128(&src[j]);
            s[j] = _mm_xor_si128(c[j], k[0]);
        }
        for key in &k[1..NR] {
            for lane in &mut s {
                *lane = _mm_aesdec_si128(*lane, *key);
            }
        }
        for j in 0..LANES {
            let mut p = _mm_aesdeclast_si128(s[j], k[NR]);
            if CBC {
                p = _mm_xor_si128(p, if j == 0 { prev } else { c[j - 1] });
            }
            store128_uninit(&mut dst[j], p);
        }
        prev = c[LANES - 1];
    }
    decrypt_tail_ni::<NR, CBC>(&k, prev, tail, out_tail);
}

/// The blocks left over after the wide loop, one at a time.
#[inline]
#[target_feature(enable = "aes")]
fn decrypt_tail_ni<const NR: usize, const CBC: bool>(
    k: &[__m128i; ROUND_KEYS_MAX],
    mut prev: __m128i,
    data: &[u8],
    out: &mut [MaybeUninit<u8>],
) {
    debug_assert_eq!(data.len(), out.len());
    for (src, dst) in data
        .as_chunks::<16>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<16>().0)
    {
        let c = load128(src);
        let mut p = decrypt_block_ni::<NR>(k, c);
        if CBC {
            p = _mm_xor_si128(p, prev);
            prev = c;
        }
        store128_uninit(dst, p);
    }
}

/// Bulk decryption with VAES on 512-bit registers: four blocks per
/// register, eight registers (32 blocks) in flight.
#[cfg(pdfc_avx512)]
#[clippy::msrv = "1.89"]
#[target_feature(enable = "avx512f,vaes,aes")]
fn decrypt_vaes512<const NR: usize, const CBC: bool>(
    dec: &[[u8; 16]; ROUND_KEYS_MAX],
    iv: &[u8; 16],
    data: &[u8],
    out: &mut [MaybeUninit<u8>],
) {
    const REGS: usize = 8;
    const { assert!(NR == 10 || NR == 12 || NR == 14) };
    debug_assert_eq!(data.len(), out.len());
    let k128 = load_keys(dec);
    let mut k = [_mm512_broadcast_i32x4(k128[0]); ROUND_KEYS_MAX];
    for (wide, key) in k.iter_mut().zip(&k128) {
        *wide = _mm512_broadcast_i32x4(*key);
    }
    // Lane 3 (the top 128 bits) of `prev` is the ciphertext block before
    // the next one to decrypt; the IV is broadcast so lane 3 holds it.
    let mut prev = _mm512_broadcast_i32x4(load128(iv));

    let (groups, rest) = data.as_chunks::<{ 64 * REGS }>();
    let (out_groups, out_rest) = out.as_chunks_mut::<{ 64 * REGS }>();
    for (src, dst) in groups.iter().zip(out_groups) {
        let src = src.as_chunks::<64>().0;
        let dst = dst.as_chunks_mut::<64>().0;
        let mut c = [k[0]; REGS];
        let mut s = [k[0]; REGS];
        for j in 0..REGS {
            c[j] = load512(&src[j]);
            s[j] = _mm512_xor_si512(c[j], k[0]);
        }
        for key in &k[1..NR] {
            for reg in &mut s {
                *reg = _mm512_aesdec_epi128(*reg, *key);
            }
        }
        for j in 0..REGS {
            let mut p = _mm512_aesdeclast_epi128(s[j], k[NR]);
            if CBC {
                // The previous blocks of [c0 c1 c2 c3] are [x c0 c1 c2],
                // where x is lane 3 of the register before.
                let before = if j == 0 { prev } else { c[j - 1] };
                p = _mm512_xor_si512(p, _mm512_alignr_epi64::<6>(c[j], before));
            }
            store512_uninit(&mut dst[j], p);
        }
        prev = c[REGS - 1];
    }

    let (quads, tail) = rest.as_chunks::<64>();
    let (out_quads, out_tail) = out_rest.as_chunks_mut::<64>();
    debug_assert!(quads.len() < REGS && tail.len() < 64);
    prev = decrypt_quads_vaes512::<NR, CBC>(&k, prev, quads, out_quads);
    decrypt_tail_ni::<NR, CBC>(&k128, _mm512_extracti32x4_epi32::<3>(prev), tail, out_tail);
}

/// The groups of four blocks left over after the 32-block loop, one
/// register at a time. Returns the last ciphertext register, whose lane 3
/// chains into the blocks after.
#[cfg(pdfc_avx512)]
#[clippy::msrv = "1.89"]
#[inline]
#[target_feature(enable = "avx512f,vaes,aes")]
fn decrypt_quads_vaes512<const NR: usize, const CBC: bool>(
    k: &[__m512i; ROUND_KEYS_MAX],
    mut prev: __m512i,
    data: &[[u8; 64]],
    out: &mut [[MaybeUninit<u8>; 64]],
) -> __m512i {
    debug_assert_eq!(data.len(), out.len());
    for (src, dst) in data.iter().zip(out) {
        let c = load512(src);
        let mut s = _mm512_xor_si512(c, k[0]);
        for key in &k[1..NR] {
            s = _mm512_aesdec_epi128(s, *key);
        }
        let mut p = _mm512_aesdeclast_epi128(s, k[NR]);
        if CBC {
            p = _mm512_xor_si512(p, _mm512_alignr_epi64::<6>(c, prev));
        }
        store512_uninit(dst, p);
        prev = c;
    }
    prev
}
