//! Maps and sets keyed by object ids.
//!
//! Copying, merging and splitting look up an id for every reference in a file.
//! The standard hash of such a key costs more than the look-up itself. An id
//! has 48 bits, so here one multiplication by a random odd number does:
//! ids that differ stay different, and which ones share a slot can't be known
//! without the number, so a file can't be made to have many that do.

use std::collections::{HashMap, HashSet, hash_map::RandomState};
use std::hash::{BuildHasher, Hasher};
use std::sync::OnceLock;

use crate::ObjectId;

/// A hash map with object ids as keys.
pub type IdMap<V> = HashMap<ObjectId, V, IdState>;
/// A hash set of object ids.
pub type IdSet = HashSet<ObjectId, IdState>;

/// Makes the hashers of [`IdMap`] and [`IdSet`].
#[derive(Clone, Copy, Debug)]
pub struct IdState {
    /// Random, and the same for the whole process.
    factor: u64,
}

impl Default for IdState {
    fn default() -> Self {
        static FACTOR: OnceLock<u64> = OnceLock::new();
        let factor = *FACTOR.get_or_init(|| RandomState::new().hash_one(0u64) | 1);
        Self { factor }
    }
}

impl BuildHasher for IdState {
    type Hasher = IdHasher;

    #[inline]
    fn build_hasher(&self) -> IdHasher {
        IdHasher {
            id: 0,
            factor: self.factor,
        }
    }
}

/// Hashes an object id: its number and its generation.
#[derive(Clone, Copy, Debug)]
pub struct IdHasher {
    id: u64,
    factor: u64,
}

impl Hasher for IdHasher {
    #[inline]
    fn write_u32(&mut self, number: u32) {
        self.id = self.id.rotate_left(32) ^ u64::from(number);
    }

    #[inline]
    fn write_u16(&mut self, generation: u16) {
        self.id = self.id.rotate_left(16) ^ u64::from(generation);
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.id = (self.id.rotate_left(8) ^ u64::from(byte)).wrapping_mul(self.factor);
        }
    }

    #[inline]
    fn finish(&self) -> u64 {
        // The high bits of the product depend on all bits of the id; the maps
        // look at the low ones too.
        let product = self.id.wrapping_mul(self.factor);
        product ^ (product >> 32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_that_differ_hash_differently_and_spread() {
        let state = IdState::default();
        let mut hashes = HashSet::new();
        // The fullest of 1,024 slots, with ids as files have them and ids that
        // are far apart.
        for step in [1u32, 2, 1024, 65_536] {
            let mut slots = [0u32; 1024];
            for i in 0..16_384u32 {
                let id = (i.wrapping_mul(step), (i % 3) as u16);
                let hash = state.hash_one(id);
                slots[(hash % 1024) as usize] += 1;
                hashes.insert((id, hash));
            }
            let fullest = slots.iter().max().copied().unwrap_or_default();
            assert!(fullest < 1024, "{fullest} ids in one slot at step {step}");
        }
        let distinct: HashSet<u64> = hashes.iter().map(|&(_, hash)| hash).collect();
        assert_eq!(distinct.len(), hashes.len());
    }

    #[test]
    fn maps_and_sets_work_with_ids() {
        let mut map = IdMap::default();
        let mut set = IdSet::default();
        for number in 0..1000 {
            map.insert((number, 0), number);
            assert!(set.insert((number, 1)));
            assert!(!set.insert((number, 1)));
        }
        assert_eq!(map.get(&(7, 0)), Some(&7));
        assert_eq!(map.get(&(7, 1)), None);
        assert!(!set.contains(&(7, 0)));
    }
}
