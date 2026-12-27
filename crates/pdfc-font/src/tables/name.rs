//! The `name` table (OpenType 1.9, "name — Naming Table").

use crate::error::{FontError, Result};
use crate::reader::{slice_at, u16_at};
use crate::tables::mac;

/// Well-known name ids.
pub mod name_id {
    /// Copyright notice.
    pub const COPYRIGHT: u16 = 0;
    /// Font family name.
    pub const FAMILY: u16 = 1;
    /// Font subfamily (style) name.
    pub const SUBFAMILY: u16 = 2;
    /// Unique font identifier.
    pub const UNIQUE_ID: u16 = 3;
    /// Full font name.
    pub const FULL_NAME: u16 = 4;
    /// Version string.
    pub const VERSION: u16 = 5;
    /// PostScript name.
    pub const POSTSCRIPT_NAME: u16 = 6;
    /// Typographic family name.
    pub const TYPOGRAPHIC_FAMILY: u16 = 16;
    /// Typographic subfamily name.
    pub const TYPOGRAPHIC_SUBFAMILY: u16 = 17;
}

/// Platform ids used by `name` and `cmap` records.
const PLATFORM_UNICODE: u16 = 0;
const PLATFORM_MAC: u16 = 1;
const PLATFORM_WINDOWS: u16 = 3;
/// Windows language id of US English.
const LANGUAGE_EN_US: u16 = 0x0409;

/// Size of one name record.
const RECORD_SIZE: usize = 12;

/// Finds the best string for `id`: Windows US English first, then any
/// Unicode record, then Mac Roman English.
pub(crate) fn find(data: &[u8], id: u16) -> Result<Option<String>> {
    let count = usize::from(u16_at(data, 2)?);
    let storage = usize::from(u16_at(data, 4)?);
    let mut best: Option<(u8, String)> = None;
    for i in 0..count {
        let at = 6 + i * RECORD_SIZE;
        if u16_at(data, at + 6)? != id {
            continue;
        }
        let platform = u16_at(data, at)?;
        let encoding = u16_at(data, at + 2)?;
        let language = u16_at(data, at + 4)?;
        let length = usize::from(u16_at(data, at + 8)?);
        let offset = usize::from(u16_at(data, at + 10)?);
        let Ok(bytes) = slice_at(data, storage + offset, length) else {
            continue;
        };
        let (rank, text) = match platform {
            PLATFORM_WINDOWS if encoding == 1 || encoding == 10 || encoding == 0 => {
                let rank = u8::from(language != LANGUAGE_EN_US);
                (rank, decode_utf16_be(bytes))
            }
            PLATFORM_UNICODE => (1, decode_utf16_be(bytes)),
            PLATFORM_MAC if encoding == 0 => {
                let rank = if language == 0 { 2 } else { 3 };
                (rank, mac::decode_mac_roman(bytes))
            }
            _ => continue,
        };
        if best.as_ref().is_none_or(|(r, _)| rank < *r) {
            best = Some((rank, text));
        }
    }
    Ok(best.map(|(_, s)| s))
}

/// Decodes UTF-16BE, replacing unpaired surrogates.
pub(crate) fn decode_utf16_be(bytes: &[u8]) -> String {
    let units = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_be_bytes(c));
    char::decode_utf16(units)
        .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

/// Checks that a `name` table header is readable.
pub(crate) fn validate(data: &[u8]) -> Result<()> {
    let format = u16_at(data, 0)?;
    if format > 1 {
        return Err(FontError::Unsupported("name table format"));
    }
    Ok(())
}
