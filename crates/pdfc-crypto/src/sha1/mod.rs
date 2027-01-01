//! SHA-1 (FIPS 180-4).
//!
//! SHA-1 is broken as a collision-resistant hash: two different documents
//! with the same digest can be made. It is here because PDF files signed
//! before about 2015 use it (the `adbe.pkcs7.sha1` subfilter, SHA-1
//! message digests, SHA-1 certificate signatures), and reading those
//! signatures means computing it. Nothing in this workspace signs with it.

#[cfg(target_arch = "x86_64")]
mod ni;

use crate::buffer::BlockBuffer;
use crate::util::wipe;

const H0: [u32; 5] = [
    0x6745_2301,
    0xefcd_ab89,
    0x98ba_dcfe,
    0x1032_5476,
    0xc3d2_e1f0,
];

/// Streaming SHA-1 hasher.
///
/// # Examples
///
/// ```
/// use pdfc_crypto::sha1::{self, Sha1};
/// let mut hasher = Sha1::new();
/// hasher.update(b"ab");
/// hasher.update(b"c");
/// assert_eq!(hasher.finalize(), sha1::digest(b"abc"));
/// ```
#[derive(Clone)]
pub struct Sha1 {
    state: [u32; 5],
    buffer: BlockBuffer<64>,
    length: u64,
}

impl Sha1 {
    /// A hasher that has seen no input.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: H0,
            buffer: BlockBuffer::new(),
            length: 0,
        }
    }

    /// Appends `data` to the message.
    pub fn update(&mut self, data: &[u8]) {
        self.length = self.length.wrapping_add(data.len() as u64);
        let state = &mut self.state;
        self.buffer
            .update(data, |blocks| compress_blocks(state, blocks));
    }

    /// Completes the computation and returns the 20-byte digest.
    #[must_use]
    pub fn finalize(mut self) -> [u8; 20] {
        let bits = self.length.wrapping_mul(8).to_be_bytes();
        let state = &mut self.state;
        self.buffer
            .finish(&bits, |blocks| compress_blocks(state, blocks));
        let mut out = [0u8; 20];
        for (chunk, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(self.state) {
            chunk.copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

impl Default for Sha1 {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Sha1 {
    fn drop(&mut self) {
        wipe(&mut self.state);
    }
}

/// The SHA-1 digest of `data` in one call.
///
/// # Examples
///
/// ```
/// let digest = pdfc_crypto::sha1::digest(b"abc");
/// assert_eq!(
///     pdfc_crypto::to_hex(&digest),
///     "a9993e364706816aba3e25717850c26c9cd0d89d"
/// );
/// ```
#[must_use]
pub fn digest(data: &[u8]) -> [u8; 20] {
    let mut hasher = Sha1::new();
    hasher.update(data);
    hasher.finalize()
}

/// Twenty rounds with one mixing function and one constant.
#[inline]
fn rounds(v: &mut [u32; 5], words: &[u32], k: u32, f: impl Fn(u32, u32, u32) -> u32) {
    let [mut a, mut b, mut c, mut d, mut e] = *v;
    for &word in words {
        let next = a
            .rotate_left(5)
            .wrapping_add(f(b, c, d))
            .wrapping_add(e)
            .wrapping_add(k)
            .wrapping_add(word);
        e = d;
        d = c;
        c = b.rotate_left(30);
        b = a;
        a = next;
    }
    *v = [a, b, c, d, e];
}

/// Runs the compression function over each block in turn, on SHA-NI when
/// the CPU has it.
fn compress_blocks(state: &mut [u32; 5], blocks: &[[u8; 64]]) {
    #[cfg(target_arch = "x86_64")]
    if ni::compress_blocks(state, blocks) {
        return;
    }
    compress_portable(state, blocks);
}

fn compress_portable(state: &mut [u32; 5], blocks: &[[u8; 64]]) {
    let mut w = [0u32; 80];
    for block in blocks {
        for (word, bytes) in w.iter_mut().zip(block.as_chunks::<4>().0) {
            *word = u32::from_be_bytes(*bytes);
        }
        for index in 16..80 {
            w[index] = (w[index - 3] ^ w[index - 8] ^ w[index - 14] ^ w[index - 16]).rotate_left(1);
        }
        let mut v = *state;
        rounds(&mut v, &w[..20], 0x5a82_7999, |b, c, d| d ^ (b & (c ^ d)));
        rounds(&mut v, &w[20..40], 0x6ed9_eba1, |b, c, d| b ^ c ^ d);
        rounds(&mut v, &w[40..60], 0x8f1b_bcdc, |b, c, d| {
            (b & c) | (d & (b | c))
        });
        rounds(&mut v, &w[60..], 0xca62_c1d6, |b, c, d| b ^ c ^ d);
        for (slot, value) in state.iter_mut().zip(v) {
            *slot = slot.wrapping_add(value);
        }
    }
    wipe(&mut w);
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::to_hex;

    #[test]
    fn fips_180_examples() {
        assert_eq!(
            to_hex(&digest(b"")),
            "da39a3ee5e6b4b0d3255bfef95601890afd80709"
        );
        assert_eq!(
            to_hex(&digest(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            to_hex(&digest(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
        let million = vec![b'a'; 1_000_000];
        assert_eq!(
            to_hex(&digest(&million)),
            "34aa973cd4c4daa4f61eeb2bdbad27316534016f"
        );
    }

    /// Every backend gives the portable code's result, from any state.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn sha_instructions_match_the_portable_code() {
        let data: Vec<u8> = (0..64 * 33_u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
            .collect();
        let blocks = data.as_chunks::<64>().0;
        for count in [0, 1, 2, 3, 33] {
            let start = H0.map(|word| word.rotate_left(count as u32));
            let (mut expected, mut actual) = (start, start);
            compress_portable(&mut expected, &blocks[..count]);
            if !ni::compress_blocks(&mut actual, &blocks[..count]) {
                eprintln!("skipped: no SHA instructions");
                return;
            }
            assert_eq!(actual, expected, "{count} blocks");
            // The code for a CPU without AVX-512 as well.
            actual = start;
            ni::compress_blocks_sse(&mut actual, &blocks[..count]);
            assert_eq!(actual, expected, "{count} blocks");
        }
    }

    #[test]
    fn streaming_matches_one_shot_at_every_split() {
        let data: Vec<u8> = (0..300_u32).map(|i| (i * 7 + 3) as u8).collect();
        let whole = digest(&data);
        for split in 0..data.len() {
            let mut hasher = Sha1::new();
            hasher.update(&data[..split]);
            hasher.update(&data[split..]);
            assert_eq!(hasher.finalize(), whole, "split at {split}");
        }
    }
}
