//! The predefined `CMaps` for callers outside the crate.

use super::{EncodingTable, encoding_cmap};

/// A predefined `CMap` for a Chinese, Japanese or Korean character
/// collection (ISO 32000-2 §9.7.5.2): how strings split into codes, and which
/// CID each code stands for.
///
/// ```
/// use pdfc_text::PredefinedCMap;
///
/// let map = PredefinedCMap::named(b"90ms-RKSJ-H").unwrap();
/// assert_eq!(map.next(b"\x88\x9F"), Some((2, 0x889F)));
/// assert_eq!(map.cid((2, 0x889F)), Some(1125));
/// assert!(PredefinedCMap::named(b"Nope-H").is_none());
/// ```
#[derive(Clone, Copy)]
pub struct PredefinedCMap {
    table: &'static EncodingTable,
}

impl std::fmt::Debug for PredefinedCMap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PredefinedCMap").finish_non_exhaustive()
    }
}

impl PredefinedCMap {
    /// The `CMap` with this name, or `None` for a name this crate has no
    /// table for.
    ///
    /// Vertical writing (`-V`) is read with the table for horizontal
    /// writing. The codes are the same; some punctuation has CIDs of its own
    /// in vertical writing that [`Self::cid`] does not give.
    #[must_use]
    pub fn named(name: &[u8]) -> Option<Self> {
        let horizontal;
        let name = match name.strip_suffix(b"V") {
            Some(stem) if stem.is_empty() || stem.ends_with(b"-") => {
                horizontal = [stem, b"H"].concat();
                horizontal.as_slice()
            }
            _ => name,
        };
        let table = encoding_cmap(name).ok()??.table;
        Some(Self { table })
    }

    /// The number of bytes of the first code in `bytes` and its value;
    /// `None` when the bytes start with no valid code.
    #[must_use]
    pub fn next(&self, bytes: &[u8]) -> Option<(u8, u32)> {
        self.table.next(bytes)
    }

    /// The fewest bytes a code has.
    #[must_use]
    pub const fn shortest(&self) -> u8 {
        self.table.min_len
    }

    /// The CID of a code that [`Self::next`] gave.
    #[must_use]
    pub fn cid(&self, (len, code): (u8, u32)) -> Option<u16> {
        self.table.cid(len, code)
    }
}
