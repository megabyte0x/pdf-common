//! Keyed multiply-fold hashing for the renderer's bounded per-page caches.
//!
//! The glyph coverage, glyph outline and font program caches look up keys
//! for every glyph. The standard `SipHash` costs more than the cache saves
//! on short keys. These maps are capped (see the limits on each cache) and
//! seeded per render from [`RandomState`], so crafted keys cannot be chosen
//! to collide without the seed.

use std::collections::{HashMap, hash_map::RandomState};
use std::hash::{BuildHasher, Hasher};

/// Odd constant from the fractional digits of pi.
const MULTIPLIER: u64 = 0x243f_6a88_85a3_08d3;

/// Multiplies to 128 bits and folds the halves together.
fn fold(a: u64, b: u64) -> u64 {
    let product = u128::from(a) * u128::from(b);
    (product as u64) ^ ((product >> 64) as u64)
}

/// Builds [`Keyed`] hashers that share one random seed.
#[derive(Clone)]
pub(super) struct KeyedState {
    seed: u64,
}

impl KeyedState {
    /// A state with a fresh seed from the standard library's random keys.
    pub(super) fn new() -> Self {
        Self {
            seed: RandomState::new().hash_one(MULTIPLIER) | 1,
        }
    }
}

impl BuildHasher for KeyedState {
    type Hasher = Keyed;

    fn build_hasher(&self) -> Keyed {
        Keyed {
            state: self.seed,
            seed: self.seed,
        }
    }
}

/// Hasher over 64-bit words: each word is mixed in by one folded multiply.
pub(super) struct Keyed {
    state: u64,
    seed: u64,
}

impl Hasher for Keyed {
    fn finish(&self) -> u64 {
        fold(self.state, self.seed ^ MULTIPLIER)
    }

    fn write(&mut self, bytes: &[u8]) {
        let (words, tail) = bytes.as_chunks::<8>();
        for word in words {
            self.write_u64(u64::from_le_bytes(*word));
        }
        let mut last = [0u8; 8];
        last[..tail.len()].copy_from_slice(tail);
        // The length separates "a" from "a\0" and from the empty tail.
        self.write_u64(u64::from_le_bytes(last) ^ ((tail.len() as u64) << 59));
    }

    fn write_u8(&mut self, i: u8) {
        self.write_u64(u64::from(i));
    }

    fn write_u16(&mut self, i: u16) {
        self.write_u64(u64::from(i));
    }

    fn write_u32(&mut self, i: u32) {
        self.write_u64(u64::from(i));
    }

    fn write_u64(&mut self, i: u64) {
        self.state = fold(self.state ^ i, MULTIPLIER);
    }

    fn write_usize(&mut self, i: usize) {
        self.write_u64(i as u64);
    }
}

/// A map with [`Keyed`] hashing.
pub(super) type KeyedMap<K, V> = HashMap<K, V, KeyedState>;

/// An empty keyed map with room for `capacity` entries.
pub(super) fn keyed_map<K, V>(capacity: usize) -> KeyedMap<K, V> {
    HashMap::with_capacity_and_hasher(capacity, KeyedState::new())
}

#[cfg(test)]
mod tests {
    use super::{KeyedState, keyed_map};
    use std::hash::BuildHasher;

    #[test]
    fn equal_keys_hash_equally_and_maps_behave() {
        let state = KeyedState::new();
        assert_eq!(
            state.hash_one((1usize, 2u32, Some(3u16))),
            state.hash_one((1usize, 2u32, Some(3u16)))
        );
        assert_ne!(state.hash_one("a"), state.hash_one("a\0"));
        assert_ne!(state.hash_one(1u64), state.hash_one(2u64));
        let mut map = keyed_map(4);
        for i in 0..1000u32 {
            map.insert((i, i.to_string()), i);
        }
        for i in 0..1000u32 {
            assert_eq!(map.get(&(i, i.to_string())), Some(&i));
        }
        assert_eq!(map.len(), 1000);
    }
}
