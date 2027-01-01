//! SHA-3 and SHAKE (FIPS 202): SHA3-256, SHA3-384, SHA3-512, SHAKE128 and
//! SHAKE256.
//!
//! ISO/TS 32001 adds these to PDF 2.0 as message digests for digital
//! signatures; Ed448 signatures hash with SHAKE256.

#[cfg(all(target_arch = "x86_64", pdfc_avx512))]
#[clippy::msrv = "1.89"]
mod avx512;
mod keccak;
#[cfg(test)]
mod tests;

use crate::util::wipe;

/// The sponge: absorbs input in blocks of `RATE` bytes, then squeezes.
#[derive(Clone)]
struct Sponge<const RATE: usize> {
    state: [u64; 25],
    /// Bytes of the current block already absorbed or squeezed.
    position: usize,
    squeezing: bool,
    /// The domain separation bits and the first padding bit.
    suffix: u8,
}

impl<const RATE: usize> Sponge<RATE> {
    const fn new(suffix: u8) -> Self {
        // The rates of the five functions here, all a multiple of 8.
        const { assert!(RATE == 72 || RATE == 104 || RATE == 136 || RATE == 168) };
        Self {
            state: [0; 25],
            position: 0,
            squeezing: false,
            suffix,
        }
    }

    fn xor_byte(&mut self, index: usize, byte: u8) {
        self.state[index / 8] ^= u64::from(byte) << (8 * (index % 8));
    }

    fn absorb(&mut self, mut data: &[u8]) {
        assert!(!self.squeezing, "input after output was read");
        assert!(self.position < RATE);
        // Finish a partly filled block byte by byte.
        while !self.position.is_multiple_of(8) || (self.position > 0 && data.len() < 8) {
            let Some((&byte, rest)) = data.split_first() else {
                return;
            };
            self.xor_byte(self.position, byte);
            self.position += 1;
            data = rest;
            if self.position == RATE {
                keccak::permute(&mut self.state);
                self.position = 0;
            }
        }
        // Then whole blocks, and whole 64-bit lanes.
        if self.position == 0 {
            let (blocks, rest) = data.as_chunks::<RATE>();
            keccak::absorb_blocks(&mut self.state, blocks);
            data = rest;
        }
        let (lanes, tail) = data.as_chunks::<8>();
        for lane in lanes {
            self.state[self.position / 8] ^= u64::from_le_bytes(*lane);
            self.position += 8;
            if self.position == RATE {
                keccak::permute(&mut self.state);
                self.position = 0;
            }
        }
        for &byte in tail {
            self.xor_byte(self.position, byte);
            self.position += 1;
        }
        assert!(self.position < RATE);
    }

    fn pad(&mut self) {
        assert!(!self.squeezing);
        self.xor_byte(self.position, self.suffix);
        self.xor_byte(RATE - 1, 0x80);
        keccak::permute(&mut self.state);
        self.position = 0;
        self.squeezing = true;
    }

    fn squeeze(&mut self, out: &mut [u8]) {
        if !self.squeezing {
            self.pad();
        }
        for byte in out {
            if self.position == RATE {
                keccak::permute(&mut self.state);
                self.position = 0;
            }
            *byte = (self.state[self.position / 8] >> (8 * (self.position % 8))) as u8;
            self.position += 1;
        }
    }
}

impl<const RATE: usize> Drop for Sponge<RATE> {
    fn drop(&mut self) {
        wipe(&mut self.state);
    }
}

macro_rules! fixed_hash {
    ($name:ident, $one_shot:ident, $rate:literal, $bytes:literal, $title:literal) => {
        #[doc = concat!("Streaming ", $title, " hasher.")]
        #[derive(Clone)]
        pub struct $name(Sponge<$rate>);

        impl $name {
            /// A hasher that has seen no input.
            #[must_use]
            pub const fn new() -> Self {
                Self(Sponge::new(0x06))
            }

            /// Appends `data` to the message.
            pub fn update(&mut self, data: &[u8]) {
                self.0.absorb(data);
            }

            /// Completes the computation and returns the digest.
            #[must_use]
            pub fn finalize(mut self) -> [u8; $bytes] {
                let mut out = [0u8; $bytes];
                self.0.squeeze(&mut out);
                out
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        #[doc = concat!("The ", $title, " digest of `data` in one call.")]
        #[must_use]
        pub fn $one_shot(data: &[u8]) -> [u8; $bytes] {
            let mut hasher = $name::new();
            hasher.update(data);
            hasher.finalize()
        }
    };
}

fixed_hash!(Sha3_256, sha3_256, 136, 32, "SHA3-256");
fixed_hash!(Sha3_384, sha3_384, 104, 48, "SHA3-384");
fixed_hash!(Sha3_512, sha3_512, 72, 64, "SHA3-512");

macro_rules! extendable {
    ($name:ident, $one_shot:ident, $rate:literal, $title:literal) => {
        #[doc = concat!("Streaming ", $title, ": a hash whose output can be any length.")]
        ///
        /// Input is absorbed with `update`; the first `read` ends the input,
        /// and further reads continue the same output stream.
        #[derive(Clone)]
        pub struct $name(Sponge<$rate>);

        impl $name {
            /// A hasher that has seen no input.
            #[must_use]
            pub const fn new() -> Self {
                Self(Sponge::new(0x1f))
            }

            /// Appends `data` to the message.
            ///
            /// # Panics
            /// If output was already read.
            pub fn update(&mut self, data: &[u8]) {
                self.0.absorb(data);
            }

            /// Fills `out` with the next output bytes.
            pub fn read(&mut self, out: &mut [u8]) {
                self.0.squeeze(out);
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        #[doc = concat!("`out.len()` bytes of ", $title, " output for `data`.")]
        pub fn $one_shot(data: &[u8], out: &mut [u8]) {
            let mut hasher = $name::new();
            hasher.update(data);
            hasher.read(out);
        }
    };
}

extendable!(Shake128, shake128, 168, "SHAKE128");
extendable!(Shake256, shake256, 136, "SHAKE256");
