//! CFF INDEX structures (TN5176 section 5; CFF2 uses 32-bit counts).

use crate::error::{FontError, Result};
use crate::reader::{u8_at, u16_at, u32_at};

/// A parsed INDEX: an array of variable-length objects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Index {
    /// Number of objects.
    pub(crate) count: u32,
    /// Size of one offset, 1 to 4 bytes.
    off_size: u8,
    /// Absolute position of the INDEX header.
    pub(crate) start: usize,
    /// Absolute position of the offset array.
    offsets_at: usize,
    /// Absolute position of the byte before the object data (offsets are
    /// 1-based).
    data_base: usize,
    /// Absolute position just past the INDEX.
    pub(crate) end: usize,
}

impl Index {
    pub(super) fn wide_start(self) -> Result<usize> {
        self.offsets_at
            .checked_sub(5)
            .ok_or(FontError::Invalid("empty CharStrings"))
    }
    /// Parses an INDEX at `at`; `wide_count` selects the CFF2 32-bit count.
    pub(crate) fn parse(data: &[u8], at: usize, wide_count: bool) -> Result<Self> {
        let (count, header) = if wide_count {
            (u32_at(data, at)?, 4)
        } else {
            (u32::from(u16_at(data, at)?), 2)
        };
        if count == 0 {
            return Ok(Self {
                start: at,
                end: at + header,
                ..Self::default()
            });
        }
        let off_size = u8_at(data, at + header)?;
        if !(1..=4).contains(&off_size) {
            return Err(FontError::Invalid("CFF INDEX offSize"));
        }
        let offsets_at = at + header + 1;
        let offsets_len = (count as usize + 1)
            .checked_mul(usize::from(off_size))
            .ok_or(FontError::Truncated)?;
        if offsets_at.saturating_add(offsets_len) > data.len() {
            return Err(FontError::Truncated);
        }
        let data_base = offsets_at + offsets_len - 1;
        let mut index = Self {
            count,
            off_size,
            start: at,
            offsets_at,
            data_base,
            end: 0,
        };
        let last = index.offset(data, count)?;
        index.end = data_base
            .checked_add(last)
            .filter(|&e| e <= data.len())
            .ok_or(FontError::Truncated)?;
        Ok(index)
    }

    /// Offset number `i` (1-based data offset).
    #[inline]
    fn offset(&self, data: &[u8], i: u32) -> Result<usize> {
        let at = self.offsets_at + i as usize * usize::from(self.off_size);
        let v = match self.off_size {
            1 => u32::from(u8_at(data, at)?),
            2 => u32::from(u16_at(data, at)?),
            3 => crate::reader::u24_at(data, at)?,
            _ => u32_at(data, at)?,
        };
        Ok(v as usize)
    }

    /// The absolute byte range of object `i`.
    #[inline]
    pub(crate) fn range(&self, data: &[u8], i: u32) -> Result<std::ops::Range<usize>> {
        if i >= self.count {
            return Err(FontError::Invalid("CFF INDEX element out of range"));
        }
        let start = self.offset(data, i)?;
        let end = self.offset(data, i + 1)?;
        if start == 0 || start > end || self.data_base + end > self.end {
            return Err(FontError::Invalid("CFF INDEX offsets"));
        }
        Ok(self.data_base + start..self.data_base + end)
    }

    /// The bytes of object `i`.
    #[inline]
    pub(crate) fn get<'d>(&self, data: &'d [u8], i: u32) -> Result<&'d [u8]> {
        let r = self.range(data, i)?;
        Ok(&data[r])
    }
}

/// Writes an INDEX holding `items` with 16-bit (`wide == false`) or 32-bit
/// count.
pub(crate) fn write_index(out: &mut Vec<u8>, items: &[&[u8]], wide: bool) {
    let count = items.len();
    if wide {
        out.extend_from_slice(&(count as u32).to_be_bytes());
    } else {
        assert!(u16::try_from(count).is_ok(), "INDEX too large");
        out.extend_from_slice(&(count as u16).to_be_bytes());
    }
    if count == 0 {
        return;
    }
    let total: usize = items.iter().map(|i| i.len()).sum::<usize>() + 1;
    let off_size: u8 = match total {
        0..=0xFF => 1,
        0x100..=0xFFFF => 2,
        0x1_0000..=0xFF_FFFF => 3,
        _ => 4,
    };
    out.push(off_size);
    let mut offset = 1usize;
    let push = |v: usize, out: &mut Vec<u8>| {
        let bytes = (v as u32).to_be_bytes();
        out.extend_from_slice(&bytes[4 - usize::from(off_size)..]);
    };
    push(offset, out);
    for item in items {
        offset += item.len();
        push(offset, out);
    }
    for item in items {
        out.extend_from_slice(item);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn index_round_trip() {
        let items: Vec<&[u8]> = vec![b"abc", b"", &[7u8; 300]];
        let mut out = vec![0xEE];
        write_index(&mut out, &items, false);
        let index = Index::parse(&out, 1, false).unwrap();
        assert_eq!(index.count, 3);
        assert_eq!(index.get(&out, 0).unwrap(), b"abc");
        assert_eq!(index.get(&out, 1).unwrap(), b"");
        assert_eq!(index.get(&out, 2).unwrap(), &[7u8; 300][..]);
        assert_eq!(index.end, out.len());
        assert!(index.get(&out, 3).is_err());
        assert!(Index::parse(&out[..10], 1, false).is_err());
    }
}
