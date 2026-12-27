//! WOFF 1.0 (W3C Recommendation, 13 December 2012): a header and table
//! directory around zlib-compressed sfnt tables.

use crate::container::sfnt;
use crate::error::{FontError, Result};
use crate::limits::Limits;
use crate::reader::{slice_at, u16_at, u32_at};
use crate::tag::Tag;

/// `wOFF`.
pub(crate) const SIGNATURE: u32 = u32::from_be_bytes(*b"wOFF");
/// Size of the WOFF header.
const HEADER_SIZE: usize = 44;
/// Size of one WOFF table directory entry.
const ENTRY_SIZE: usize = 20;

const _: () = assert!(HEADER_SIZE == 4 * 3 + 2 * 2 + 4 + 2 * 2 + 4 * 5);
const _: () = assert!(ENTRY_SIZE == 4 * 5);

/// Decodes a WOFF file into an equivalent sfnt.
pub(crate) fn decode(data: &[u8], limits: &Limits) -> Result<Vec<u8>> {
    if u32_at(data, 0)? != SIGNATURE {
        return Err(FontError::UnknownFormat);
    }
    let flavor = u32_at(data, 4)?;
    if !sfnt::is_sfnt_version(flavor) {
        return Err(FontError::Unsupported("WOFF flavor"));
    }
    let num_tables = usize::from(u16_at(data, 12)?);
    if num_tables > limits.max_tables {
        return Err(FontError::LimitExceeded("table count"));
    }
    let total_sfnt_size = u32_at(data, 16)? as usize;
    if total_sfnt_size > limits.max_decompressed_bytes {
        return Err(FontError::LimitExceeded("decompressed size"));
    }
    let mut budget = limits.max_decompressed_bytes;
    let mut tables = Vec::with_capacity(num_tables);
    for i in 0..num_tables {
        let at = HEADER_SIZE + i * ENTRY_SIZE;
        let tag = Tag::from_u32(u32_at(data, at)?);
        let offset = u32_at(data, at + 4)? as usize;
        let comp_length = u32_at(data, at + 8)? as usize;
        let orig_length = u32_at(data, at + 12)? as usize;
        if orig_length > budget {
            return Err(FontError::LimitExceeded("decompressed size"));
        }
        budget -= orig_length;
        let stored = slice_at(data, offset, comp_length)?;
        let bytes = decode_table(stored, orig_length)?;
        tables.push((tag, bytes));
    }
    sfnt::write_sfnt(flavor, &mut tables)
}

/// Inflates one table, or copies it when it is stored uncompressed.
fn decode_table(stored: &[u8], orig_length: usize) -> Result<Vec<u8>> {
    if stored.len() > orig_length {
        return Err(FontError::Invalid("WOFF table larger compressed than raw"));
    }
    if stored.len() == orig_length {
        return Ok(stored.to_vec());
    }
    let options = pdfc_flate::InflateOptions {
        max_output: orig_length,
        ..pdfc_flate::InflateOptions::default()
    };
    let bytes = pdfc_flate::zlib_decompress_with(stored, &options)?;
    if bytes.len() != orig_length {
        return Err(FontError::Invalid("WOFF table length mismatch"));
    }
    Ok(bytes)
}
