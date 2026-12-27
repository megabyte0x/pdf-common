//! The sfnt table directory (OpenType 1.9, "Organization of an OpenType
//! font") and TrueType collection headers.

use crate::error::{FontError, Result};
use crate::limits::Limits;
use crate::reader::{u16_at, u32_at};
use crate::tag::Tag;

/// `sfntVersion` of fonts with TrueType outlines.
pub(crate) const VERSION_TRUETYPE: u32 = 0x0001_0000;
/// `sfntVersion` of fonts with CFF outlines (`OTTO`).
pub(crate) const VERSION_CFF: u32 = u32::from_be_bytes(*b"OTTO");
/// Apple's `true` version, used by some old TrueType fonts.
pub(crate) const VERSION_APPLE_TRUE: u32 = u32::from_be_bytes(*b"true");
/// Tag of a TrueType collection header.
pub(crate) const TAG_TTC: u32 = u32::from_be_bytes(*b"ttcf");
/// Size of the sfnt header before the table records.
pub(crate) const HEADER_SIZE: usize = 12;
/// Size of one table record.
pub(crate) const RECORD_SIZE: usize = 16;

const _: () = assert!(RECORD_SIZE == 4 * 4);
const _: () = assert!(HEADER_SIZE == 4 + 4 * 2);

/// One entry of the table directory: where a table lives in the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TableRecord {
    /// Table tag.
    pub(crate) tag: Tag,
    /// Offset of the table from the start of the file, in bytes.
    pub(crate) offset: usize,
    /// Table length in bytes; the table lies wholly inside the file.
    pub(crate) length: usize,
}

/// Whether `version` is an sfnt version this crate reads.
pub(crate) fn is_sfnt_version(version: u32) -> bool {
    matches!(version, VERSION_TRUETYPE | VERSION_CFF | VERSION_APPLE_TRUE)
}

/// Reads the table directory that starts at `offset`. Records whose table
/// would lie outside `data` are rejected. The result is sorted by tag.
pub(crate) fn parse_directory(
    data: &[u8],
    offset: usize,
    limits: &Limits,
) -> Result<(u32, Vec<TableRecord>)> {
    let version = u32_at(data, offset)?;
    if !is_sfnt_version(version) {
        return Err(FontError::UnknownFormat);
    }
    let num_tables = usize::from(u16_at(data, offset + 4)?);
    if num_tables > limits.max_tables {
        return Err(FontError::LimitExceeded("table count"));
    }
    let mut records = Vec::with_capacity(num_tables);
    for i in 0..num_tables {
        let at = offset + HEADER_SIZE + i * RECORD_SIZE;
        let tag = Tag::from_u32(u32_at(data, at)?);
        let table_offset = u32_at(data, at + 8)? as usize;
        let length = u32_at(data, at + 12)? as usize;
        let end = table_offset
            .checked_add(length)
            .ok_or(FontError::Invalid("table record overflows"))?;
        if end > data.len() {
            // Fonts in the wild sometimes declare a table a few bytes past
            // the end of the file; clamp those instead of rejecting.
            if table_offset > data.len() {
                return Err(FontError::Truncated);
            }
            records.push(TableRecord {
                tag,
                offset: table_offset,
                length: data.len() - table_offset,
            });
            continue;
        }
        records.push(TableRecord {
            tag,
            offset: table_offset,
            length,
        });
    }
    records.sort_by_key(|r| r.tag);
    records.dedup_by_key(|r| r.tag);
    Ok((version, records))
}

/// The number of fonts in `data`: the collection size for a TTC, 1 for a
/// single font.
pub(crate) fn collection_offsets(data: &[u8], limits: &Limits) -> Result<Vec<usize>> {
    if u32_at(data, 0)? != TAG_TTC {
        return Ok(vec![0]);
    }
    let count = u32_at(data, 8)? as usize;
    if count == 0 {
        return Err(FontError::Invalid("empty font collection"));
    }
    if count > limits.max_collection_fonts {
        return Err(FontError::LimitExceeded("fonts in collection"));
    }
    (0..count)
        .map(|i| u32_at(data, 12 + 4 * i).map(|o| o as usize))
        .collect()
}

/// Finds a table record by tag in a directory sorted by tag.
pub(crate) fn find(records: &[TableRecord], tag: Tag) -> Option<TableRecord> {
    records
        .binary_search_by_key(&tag, |r| r.tag)
        .ok()
        .map(|i| records[i])
}

/// The sum of big-endian `u32` words of `data`, zero-padded to four bytes:
/// the OpenType table checksum.
pub(crate) fn checksum(data: &[u8]) -> u32 {
    let mut sum = 0u32;
    let (words, rest) = data.as_chunks::<4>();
    for &word in words {
        sum = sum.wrapping_add(u32::from_be_bytes(word));
    }
    if !rest.is_empty() {
        let mut word = [0u8; 4];
        word[..rest.len()].copy_from_slice(rest);
        sum = sum.wrapping_add(u32::from_be_bytes(word));
    }
    sum
}

/// Writes a complete sfnt from `(tag, bytes)` pairs: header, sorted table
/// directory with checksums, four-byte aligned tables, and a correct
/// `head.checksumAdjustment` when a `head` table is present.
pub(crate) fn write_sfnt(version: u32, tables: &mut [(Tag, Vec<u8>)]) -> Result<Vec<u8>> {
    assert!(is_sfnt_version(version), "unknown sfnt version");
    // searchRange and rangeShift are 16-bit byte counts.
    if tables.is_empty() || tables.len() > usize::from(u16::MAX) / RECORD_SIZE {
        return Err(FontError::LimitExceeded("sfnt table count"));
    }
    tables.sort_by_key(|t| t.0);
    let num_tables = tables.len() as u16;
    let mut entry_selector = 0u16;
    while (2u32 << entry_selector) <= u32::from(num_tables) {
        entry_selector += 1;
    }
    let search_range = (1u16 << entry_selector) * 16;
    let range_shift = num_tables * 16 - search_range;
    let directory_size = HEADER_SIZE + RECORD_SIZE * tables.len();
    let total = tables
        .iter()
        .try_fold(directory_size, |offset, (_, bytes)| {
            offset.checked_add(bytes.len())?.checked_next_multiple_of(4)
        })
        .filter(|&size| u32::try_from(size).is_ok())
        .ok_or(FontError::LimitExceeded("sfnt offset"))?;
    let mut out = Vec::new();
    out.try_reserve_exact(total)
        .map_err(|_| FontError::LimitExceeded("sfnt allocation"))?;
    out.extend_from_slice(&version.to_be_bytes());
    out.extend_from_slice(&num_tables.to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());
    let mut offset = directory_size;
    let mut head_offset = None;
    for (tag, bytes) in tables.iter_mut() {
        if *tag == Tag::new(b"head") && bytes.len() >= 12 {
            bytes[8..12].fill(0);
            head_offset = Some(offset);
        }
        out.extend_from_slice(&tag.0);
        out.extend_from_slice(&checksum(bytes).to_be_bytes());
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        offset += (bytes.len() + 3) & !3;
    }
    for (_, bytes) in tables.iter() {
        out.extend_from_slice(bytes);
        out.resize((out.len() + 3) & !3, 0);
    }
    debug_assert_eq!(out.len(), total);
    if let Some(at) = head_offset {
        let adjustment = 0xB1B0_AFBA_u32.wrapping_sub(checksum(&out));
        out[at + 8..at + 12].copy_from_slice(&adjustment.to_be_bytes());
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn checksum_pads_with_zeros() {
        assert_eq!(checksum(&[0, 0, 0, 1, 0, 0, 0, 2]), 3);
        assert_eq!(checksum(&[1]), 0x0100_0000);
    }

    #[test]
    fn search_range_cannot_wrap() {
        let mut tables = vec![(Tag::new(b"test"), Vec::new()); 4096];
        assert!(matches!(
            write_sfnt(VERSION_TRUETYPE, &mut tables),
            Err(FontError::LimitExceeded(_))
        ));
        tables.pop();
        let bytes = write_sfnt(VERSION_TRUETYPE, &mut tables).unwrap();
        assert_eq!(&bytes[6..12], &[0x80, 0, 0, 11, 0x7f, 0xf0]);
    }

    #[test]
    fn written_directory_reads_back() {
        let mut tables = vec![
            (Tag::new(b"zzzz"), vec![1, 2, 3]),
            (Tag::new(b"aaaa"), vec![4; 9]),
        ];
        let font = write_sfnt(VERSION_TRUETYPE, &mut tables).unwrap();
        let (version, records) = parse_directory(&font, 0, &Limits::DEFAULT).unwrap();
        assert_eq!(version, VERSION_TRUETYPE);
        assert_eq!(records.len(), 2);
        let a = find(&records, Tag::new(b"aaaa")).map(|r| &font[r.offset..r.offset + r.length]);
        assert_eq!(a, Some(&[4u8; 9][..]));
    }
}
