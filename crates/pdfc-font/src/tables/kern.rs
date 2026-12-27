//! The `kern` table (OpenType 1.9, "kern — Kerning"): format 0 horizontal
//! pair subtables, used when GPOS has no kerning.

use crate::reader::{i16_at, u16_at, u32_at};

/// Horizontal format 0 subtables: absolute offsets of their pair arrays
/// and pair counts.
#[derive(Clone, Debug, Default)]
pub(crate) struct Kern {
    subtables: Vec<(usize, usize)>,
}

impl Kern {
    /// Parses the Microsoft (version 0) and Apple (version 1) headers.
    pub(crate) fn parse(data: &[u8], base: usize) -> Self {
        let mut kern = Self::default();
        let Ok(version) = u16_at(data, base) else {
            return kern;
        };
        let (count, mut at, apple) = if version == 0 {
            (
                u32::from(u16_at(data, base + 2).unwrap_or(0)),
                base + 4,
                false,
            )
        } else {
            (u32_at(data, base + 4).unwrap_or(0), base + 8, true)
        };
        for _ in 0..count.min(256) {
            let (length, coverage, format, header) = if apple {
                let Ok(len) = u32_at(data, at) else { break };
                let cov = u16_at(data, at + 4).unwrap_or(0);
                (len as usize, cov, cov & 0xFF, 8)
            } else {
                let len = usize::from(u16_at(data, at + 2).unwrap_or(0));
                let cov = u16_at(data, at + 4).unwrap_or(0);
                (len, cov, cov >> 8, 6)
            };
            // Microsoft: bit 0 horizontal, bit 2 cross-stream (bit 1, minimum
            // values, is treated as ordinary kerning).
            // Apple: 0x8000 vertical, 0x4000 cross-stream, 0x2000 variation.
            let horizontal = if apple {
                coverage & 0xE000 == 0
            } else {
                coverage & 0x0005 == 0x0001
            };
            if format == 0
                && horizontal
                && let Ok(pairs) = u16_at(data, at + header)
            {
                kern.subtables.push((at + header + 8, usize::from(pairs)));
            }
            if length == 0 {
                break;
            }
            at += length;
        }
        kern
    }

    /// Whether any usable subtable exists.
    pub(crate) fn is_empty(&self) -> bool {
        self.subtables.is_empty()
    }

    /// Sum of the kerning values for the pair `(left, right)`.
    pub(crate) fn value(&self, data: &[u8], left: u16, right: u16) -> i32 {
        let key = (u32::from(left) << 16) | u32::from(right);
        let mut total = 0i32;
        for &(at, count) in &self.subtables {
            let (mut lo, mut hi) = (0usize, count);
            while lo < hi {
                let mid = usize::midpoint(lo, hi);
                let p = at + 6 * mid;
                let Ok(k) = u32_at(data, p) else { break };
                match k.cmp(&key) {
                    std::cmp::Ordering::Less => lo = mid + 1,
                    std::cmp::Ordering::Greater => hi = mid,
                    std::cmp::Ordering::Equal => {
                        total += i32::from(i16_at(data, p + 4).unwrap_or(0));
                        break;
                    }
                }
            }
        }
        total
    }
}
