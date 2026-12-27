//! Structures shared by GSUB and GPOS (OpenType 1.9, "OpenType Layout
//! Common Table Formats"): script, feature and lookup lists, coverage and
//! class definition tables.
//!
//! Offsets are relative to the containing layout table.

use crate::error::{FontError, Result};
use crate::reader::{u16_at, u32_at};
use crate::tag::Tag;

/// Lookup flag bits.
pub(crate) mod flag {
    /// Cursive attachment runs right to left.
    pub(crate) const RIGHT_TO_LEFT: u16 = 0x0001;
    /// Skip marks.
    pub(crate) const IGNORE_MARKS: u16 = 0x0008;
    /// The three skip bits.
    pub(crate) const IGNORE_FLAGS: u16 = 0x000E;
    /// A mark filtering set index follows the subtables.
    pub(crate) const USE_MARK_FILTERING_SET: u16 = 0x0010;
    /// Only marks of this attachment class are considered.
    pub(crate) const MARK_ATTACHMENT_TYPE: u16 = 0xFF00;
}

/// Index of `glyph` in the coverage table at `at`, if covered.
#[inline]
pub(crate) fn coverage(data: &[u8], at: usize, glyph: u16) -> Option<u16> {
    let format = u16_at(data, at).ok()?;
    let count = usize::from(u16_at(data, at + 2).ok()?);
    match format {
        1 => {
            let (mut lo, mut hi) = (0usize, count);
            while lo < hi {
                let mid = usize::midpoint(lo, hi);
                let g = u16_at(data, at + 4 + 2 * mid).ok()?;
                match g.cmp(&glyph) {
                    std::cmp::Ordering::Less => lo = mid + 1,
                    std::cmp::Ordering::Greater => hi = mid,
                    std::cmp::Ordering::Equal => return Some(mid as u16),
                }
            }
            None
        }
        2 => {
            let (mut lo, mut hi) = (0usize, count);
            while lo < hi {
                let mid = usize::midpoint(lo, hi);
                let p = at + 4 + 6 * mid;
                let start = u16_at(data, p).ok()?;
                let end = u16_at(data, p + 2).ok()?;
                if glyph < start {
                    hi = mid;
                } else if glyph > end {
                    lo = mid + 1;
                } else {
                    let base = u16_at(data, p + 4).ok()?;
                    return Some(base.wrapping_add(glyph - start));
                }
            }
            None
        }
        _ => None,
    }
}

/// Calls `f(start, end)` (inclusive) for each glyph (format 1) or range
/// (format 2) of the coverage table at `at`.
pub(crate) fn coverage_ranges(
    data: &[u8],
    at: usize,
    mut f: impl FnMut(u16, u16) -> Result<()>,
) -> Result<()> {
    let format = u16_at(data, at)?;
    let count = usize::from(u16_at(data, at + 2)?);
    match format {
        1 => {
            for i in 0..count {
                let g = u16_at(data, at + 4 + 2 * i)?;
                f(g, g)?;
            }
        }
        2 => {
            for i in 0..count {
                let p = at + 4 + 6 * i;
                let start = u16_at(data, p)?;
                f(start, u16_at(data, p + 2)?.max(start))?;
            }
        }
        _ => return Err(FontError::Invalid("coverage format")),
    }
    Ok(())
}

/// The class of `glyph` in the class definition table at `at` (0 if not
/// listed or if `at` is 0).
#[inline]
pub(crate) fn class_of(data: &[u8], at: usize, glyph: u16) -> u16 {
    if at == 0 {
        return 0;
    }
    let Ok(format) = u16_at(data, at) else {
        return 0;
    };
    match format {
        1 => {
            let start = u16_at(data, at + 2).unwrap_or(0);
            let count = u16_at(data, at + 4).unwrap_or(0);
            let i = glyph.wrapping_sub(start);
            if glyph >= start && i < count {
                u16_at(data, at + 6 + 2 * usize::from(i)).unwrap_or(0)
            } else {
                0
            }
        }
        2 => {
            let count = usize::from(u16_at(data, at + 2).unwrap_or(0));
            let (mut lo, mut hi) = (0usize, count);
            while lo < hi {
                let mid = usize::midpoint(lo, hi);
                let p = at + 4 + 6 * mid;
                let (Ok(start), Ok(end)) = (u16_at(data, p), u16_at(data, p + 2)) else {
                    return 0;
                };
                if glyph < start {
                    hi = mid;
                } else if glyph > end {
                    lo = mid + 1;
                } else {
                    return u16_at(data, p + 4).unwrap_or(0);
                }
            }
            0
        }
        _ => 0,
    }
}

/// Decodes a class definition into one class per glyph.
pub(crate) fn class_array(data: &[u8], at: usize, num_glyphs: u16) -> Vec<u16> {
    let mut out = vec![0u16; usize::from(num_glyphs)];
    let Ok(format) = u16_at(data, at) else {
        return out;
    };
    match format {
        1 => {
            let start = usize::from(u16_at(data, at + 2).unwrap_or(0));
            let count = usize::from(u16_at(data, at + 4).unwrap_or(0));
            for i in 0..count {
                if let (Some(slot), Ok(c)) = (out.get_mut(start + i), u16_at(data, at + 6 + 2 * i))
                {
                    *slot = c;
                }
            }
        }
        2 => {
            let count = usize::from(u16_at(data, at + 2).unwrap_or(0));
            let mut next = 0;
            for i in 0..count {
                let p = at + 4 + 6 * i;
                let (Ok(start), Ok(end), Ok(c)) =
                    (u16_at(data, p), u16_at(data, p + 2), u16_at(data, p + 4))
                else {
                    break;
                };
                // Class ranges are ordered and disjoint. Overlapping
                // ranges must not repeatedly rewrite the glyph array.
                if start > end || usize::from(start) < next {
                    continue;
                }
                next = usize::from(end) + 1;
                let end = usize::from(end).min(out.len().saturating_sub(1));
                for slot in out.iter_mut().take(end + 1).skip(usize::from(start)) {
                    *slot = c;
                }
            }
        }
        _ => {}
    }
    out
}

/// The header of a GSUB or GPOS table.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LayoutTable {
    /// Absolute offset of the `ScriptList`.
    pub(crate) scripts: usize,
    /// Absolute offset of the `FeatureList`.
    pub(crate) features: usize,
    /// Absolute offset of the `LookupList`.
    pub(crate) lookups: usize,
}

impl LayoutTable {
    /// Reads a GSUB/GPOS header at `base`.
    pub(crate) fn parse(data: &[u8], base: usize) -> Result<Self> {
        if u16_at(data, base)? != 1 {
            return Err(FontError::Unsupported("layout table major version"));
        }
        Ok(Self {
            scripts: base + usize::from(u16_at(data, base + 4)?),
            features: base + usize::from(u16_at(data, base + 6)?),
            lookups: base + usize::from(u16_at(data, base + 8)?),
        })
    }

    /// Offset of the script with one of `tags` (first match wins).
    pub(crate) fn find_script(&self, data: &[u8], tags: &[Tag]) -> Option<usize> {
        let count = usize::from(u16_at(data, self.scripts).ok()?);
        for want in tags {
            for i in 0..count {
                let p = self.scripts + 2 + 6 * i;
                if Tag::from_u32(u32_at(data, p).ok()?) == *want {
                    return Some(self.scripts + usize::from(u16_at(data, p + 4).ok()?));
                }
            }
        }
        None
    }

    /// The default `LangSys` of a script, or the first `LangSys`.
    #[allow(clippy::unused_self)] // a method for symmetry with the other lookups
    pub(crate) fn default_lang_sys(&self, data: &[u8], script: usize) -> Option<usize> {
        let default = usize::from(u16_at(data, script).ok()?);
        if default != 0 {
            return Some(script + default);
        }
        None
    }

    /// Read only the tag and offset. An unselected feature can reference
    /// a large lookup list shared by many language-system entries.
    pub(crate) fn feature(&self, data: &[u8], index: u16) -> Option<(Tag, usize)> {
        if index >= u16_at(data, self.features).ok()? {
            return None;
        }
        let p = self.features + 2 + 6 * usize::from(index);
        let tag = Tag::from_u32(u32_at(data, p).ok()?);
        let feature = self.features + usize::from(u16_at(data, p + 4).ok()?);
        Some((tag, feature))
    }

    /// Number of lookups.
    pub(crate) fn lookup_count(&self, data: &[u8]) -> u16 {
        u16_at(data, self.lookups).unwrap_or(0)
    }

    /// Absolute offset of lookup `index`.
    pub(crate) fn lookup_offset(&self, data: &[u8], index: u16) -> Option<usize> {
        if index >= self.lookup_count(data) {
            return None;
        }
        let off = usize::from(u16_at(data, self.lookups + 2 + 2 * usize::from(index)).ok()?);
        Some(self.lookups + off)
    }
}

/// A fixed-size set of glyph ids.
#[derive(Clone, Debug, Default)]
pub(crate) struct GlyphSet {
    words: Vec<u64>,
}

impl GlyphSet {
    /// An empty set for glyphs below `num_glyphs`.
    pub(crate) fn new(num_glyphs: u16) -> Self {
        Self {
            words: vec![0; usize::from(num_glyphs).div_ceil(64)],
        }
    }

    /// Adds glyphs `start..=end` (clipped to the set); returns the number
    /// of words touched.
    pub(crate) fn insert_range(&mut self, start: u16, end: u16) -> usize {
        debug_assert!(start <= end);
        let first = usize::from(start) / 64;
        let last = (usize::from(end) / 64).min(self.words.len().saturating_sub(1));
        if first > last || first >= self.words.len() {
            return 0;
        }
        for (offset, word) in self.words[first..=last].iter_mut().enumerate() {
            let lo = if offset == 0 { start % 64 } else { 0 };
            let hi = if first + offset == usize::from(end) / 64 {
                end % 64
            } else {
                63
            };
            // Bits lo..=hi.
            let mask = (u64::MAX >> (63 - hi)) & (u64::MAX << lo);
            *word |= mask;
        }
        last - first + 1
    }

    /// Whether `g` is in the set.
    #[inline(always)]
    pub(crate) fn contains(&self, g: u16) -> bool {
        self.words
            .get(usize::from(g) / 64)
            .is_some_and(|w| w & (1u64 << (g % 64)) != 0)
    }

    /// Whether `g` is within the glyphs the set can hold.
    #[inline(always)]
    pub(crate) fn covers(&self, g: u16) -> bool {
        usize::from(g) / 64 < self.words.len()
    }

    /// Marks every glyph.
    pub(crate) fn fill(&mut self) {
        self.words.fill(u64::MAX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_range_matches_single_inserts() {
        let cases = [
            (0, 0),
            (0, 63),
            (5, 70),
            (63, 64),
            (100, 299),
            (290, 2000),
            (64, 127),
        ];
        for (start, end) in cases {
            let mut set = GlyphSet::new(300);
            let words = set.insert_range(start, end);
            assert!(words <= 5);
            for g in 0..330u16 {
                let expected = g >= start && g <= end && g < 320;
                assert_eq!(set.contains(g), expected, "{start}..={end} at {g}");
            }
        }
        let mut empty = GlyphSet::new(0);
        assert_eq!(empty.insert_range(0, 10), 0);
    }
}
