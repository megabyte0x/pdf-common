//! Helpers shared by the unit tests that compare the hardware paths with
//! the portable ones.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

/// Deterministic xorshift64 generator.
pub(crate) struct Rng(pub(crate) u64);

impl Rng {
    /// The next 64 random bits.
    pub(crate) fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// A random number in `0..n`.
    pub(crate) fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// `len` random bytes.
    pub(crate) fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next() as u8).collect()
    }

    /// An array of random bytes.
    pub(crate) fn array<const N: usize>(&mut self) -> [u8; N] {
        std::array::from_fn(|_| self.next() as u8)
    }
}

/// Decodes a hexadecimal string.
pub(crate) fn hex(s: &str) -> Vec<u8> {
    assert_eq!(s.len() % 2, 0);
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

/// Merkle–Damgård padding (RFC 1321 §3.1–3.2, FIPS 180-4 §5.1): `0x80`,
/// zeros, then the message length in bits in a `len_bytes`-byte field,
/// big- or little-endian, cut into `N`-byte blocks.
pub(crate) fn pad<const N: usize>(msg: &[u8], len_bytes: usize, big_endian: bool) -> Vec<[u8; N]> {
    let mut data = msg.to_vec();
    data.push(0x80);
    while data.len() % N != N - len_bytes {
        data.push(0);
    }
    let bits = (msg.len() as u128) * 8;
    if big_endian {
        data.extend_from_slice(&bits.to_be_bytes()[16 - len_bytes..]);
    } else {
        data.extend_from_slice(&bits.to_le_bytes()[..len_bytes]);
    }
    data.as_chunks::<N>().0.to_vec()
}
