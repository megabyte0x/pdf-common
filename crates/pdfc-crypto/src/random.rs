//! A deterministic random bit generator for salts, initialisation vectors
//! and file keys when *writing* encrypted PDFs.
//!
//! [`HashDrbg`] is a hash-based generator in the spirit of NIST SP 800-90A
//! (`Hash_DRBG` with SHA-256): the state `V` is advanced by hashing, and each
//! output block is `SHA-256(V || counter)`. After every request the state is
//! re-hashed so that earlier outputs cannot be recomputed from a captured
//! state (backtracking resistance). It is not a validated SP 800-90A
//! implementation and has no reseed counter or health tests.
//!
//! Seeding is the caller's job:
//! * [`HashDrbg::from_seed`] gives reproducible output (tests, fixtures);
//! * [`HashDrbg::from_entropy`] mixes the standard library's per-process
//!   random hash keys (which `std` draws from the operating system's random
//!   source on mainstream platforms), the current time and a stack address.
//!   On targets where `std` has no random source (for example
//!   `wasm32-unknown-unknown`) that seed is weak: pass a seed from the
//!   host's cryptographic random source there instead.
//!
//! # Examples
//! ```
//! use pdfc_crypto::random::HashDrbg;
//! let mut a = HashDrbg::from_seed(b"fixture seed");
//! let mut b = HashDrbg::from_seed(b"fixture seed");
//! let (mut x, mut y) = ([0_u8; 40], [0_u8; 40]);
//! a.fill(&mut x);
//! b.fill(&mut y);
//! assert_eq!(x, y);
//! ```

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::sha2::{Sha256, sha256};

/// Size of the generator state and of one output block, in bytes.
const STATE_BYTES: usize = 32;
/// Upper bound on bytes produced by one [`HashDrbg::fill`] call (SP 800-90A
/// allows 2^19 bits per request for `Hash_DRBG`).
pub const MAX_REQUEST_BYTES: usize = 1 << 16;

/// A SHA-256 based deterministic random bit generator.
#[derive(Clone)]
pub struct HashDrbg {
    state: [u8; STATE_BYTES],
    requests: u64,
}

impl std::fmt::Debug for HashDrbg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the state.
        f.debug_struct("HashDrbg")
            .field("requests", &self.requests)
            .finish_non_exhaustive()
    }
}

impl HashDrbg {
    /// A generator whose whole output is determined by `seed`.
    #[must_use]
    pub fn from_seed(seed: &[u8]) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(b"pdfc-crypto HashDrbg seed\0");
        hasher.update(&(seed.len() as u64).to_le_bytes());
        hasher.update(seed);
        Self {
            state: hasher.finalize(),
            requests: 0,
        }
    }

    /// A generator seeded from the best entropy `std` offers (see the
    /// module documentation for its limits).
    #[must_use]
    pub fn from_entropy() -> Self {
        let mut seed = Vec::with_capacity(64);
        // Each `RandomState` carries keys that `std` seeds from the OS once
        // per thread; hashing distinct values exposes them only through
        // SipHash outputs.
        for round in 0_u64..4 {
            let mut hasher = RandomState::new().build_hasher();
            hasher.write_u64(round);
            seed.extend_from_slice(&hasher.finish().to_le_bytes());
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        seed.extend_from_slice(&nanos.to_le_bytes());
        let marker = 0_u8;
        seed.extend_from_slice(&(std::ptr::from_ref(&marker) as usize as u64).to_le_bytes());
        Self::from_seed(&seed)
    }

    /// Fills `out` with pseudo-random bytes.
    ///
    /// # Panics
    /// If `out` is longer than [`MAX_REQUEST_BYTES`].
    pub fn fill(&mut self, out: &mut [u8]) {
        assert!(out.len() <= MAX_REQUEST_BYTES, "request too large");
        for (counter, chunk) in (0_u64..).zip(out.chunks_mut(STATE_BYTES)) {
            let mut hasher = Sha256::new();
            hasher.update(&self.state);
            hasher.update(&counter.to_le_bytes());
            let block = hasher.finalize();
            chunk.copy_from_slice(&block[..chunk.len()]);
        }
        self.requests = self.requests.wrapping_add(1);
        // Backtracking resistance: the next state is a one-way function of
        // this one, and differs from every output block (different prefix).
        let mut hasher = Sha256::new();
        hasher.update(b"next\0");
        hasher.update(&self.state);
        hasher.update(&self.requests.to_le_bytes());
        self.state = hasher.finalize();
    }

    /// A fresh array of pseudo-random bytes.
    pub fn bytes<const N: usize>(&mut self) -> [u8; N] {
        const { assert!(N <= MAX_REQUEST_BYTES) };
        let mut out = [0_u8; N];
        self.fill(&mut out);
        out
    }
}

impl Drop for HashDrbg {
    fn drop(&mut self) {
        self.state = sha256(&[]);
        std::hint::black_box(&self.state);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn seeded_output_is_reproducible_and_seed_dependent() {
        let mut a = HashDrbg::from_seed(b"one");
        let mut b = HashDrbg::from_seed(b"one");
        let mut c = HashDrbg::from_seed(b"two");
        let (x, y, z): ([u8; 100], [u8; 100], [u8; 100]) = (a.bytes(), b.bytes(), c.bytes());
        assert_eq!(x, y);
        assert_ne!(x, z);
        // Consecutive requests differ.
        let next: [u8; 100] = a.bytes();
        assert_ne!(x, next);
    }

    #[test]
    fn entropy_seeded_generators_differ() {
        let mut a = HashDrbg::from_entropy();
        let mut b = HashDrbg::from_entropy();
        let (x, y): ([u8; 32], [u8; 32]) = (a.bytes(), b.bytes());
        assert_ne!(x, y);
    }

    #[test]
    fn partial_blocks_and_empty_requests() {
        let mut a = HashDrbg::from_seed(b"s");
        let mut empty = [];
        a.fill(&mut empty);
        let mut odd = [0_u8; 33];
        a.fill(&mut odd);
        assert!(odd.iter().any(|&b| b != 0));
        assert!(format!("{a:?}").contains("requests"));
    }
}
