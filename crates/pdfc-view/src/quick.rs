//! A quick hash for small keys of our own making, like the address of an
//! outline: the standard one resists chosen keys, which costs more than the
//! rest of a look-up. Only for maps of a limited size.
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

pub(crate) type QuickMap<K, V> = HashMap<K, V, BuildHasherDefault<Quick>>;

/// An odd number with bits all over.
const MIX: u64 = 0xf135_7aea_2e62_a9c5;

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Quick(u64);

impl Quick {
    #[inline]
    const fn add(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(23) ^ v).wrapping_mul(MIX);
    }
}

impl Hasher for Quick {
    #[inline]
    fn finish(&self) -> u64 {
        // The map takes its bits from both ends; the upper ones are better.
        self.0.rotate_left(26)
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for c in bytes.chunks(8) {
            let mut b = [0; 8];
            b[..c.len()].copy_from_slice(c);
            self.add(u64::from_le_bytes(b));
        }
    }
    #[inline]
    fn write_u8(&mut self, v: u8) {
        self.add(u64::from(v));
    }
    #[inline]
    fn write_u32(&mut self, v: u32) {
        self.add(u64::from(v));
    }
    #[inline]
    fn write_u64(&mut self, v: u64) {
        self.add(v);
    }
    #[inline]
    fn write_usize(&mut self, v: usize) {
        self.add(v as u64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neighbours_spread() {
        // Addresses sixteen apart, as outlines have them: hardly two may
        // share the bits a map of 4,096 places looks at.
        let mut seen = vec![0u32; 4096];
        for i in 0..4096usize {
            let mut h = Quick::default();
            h.write_usize(0x7f12_3456_0000 + i * 16);
            h.write_u8((i % 4) as u8);
            seen[(h.finish() & 4095) as usize] += 1;
        }
        assert!(seen.iter().all(|n| *n < 12));
    }
}
