//! Cross-reference tables and streams (ISO 32000-1 §7.5.4, §7.5.8).

use std::collections::BTreeMap;

use crate::dictionary::Dictionary;
use crate::error::{Error, Result};
use crate::lexer::{has_keyword, read_unsigned, skip_whitespace};
use crate::object::Object;
use crate::parser::Parser;

/// One cross-reference entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum XrefEntry {
    /// A free entry that may be reused.
    Free,
    /// A free entry with generation 65535, which can never be reused.
    UnusableFree,
    /// An uncompressed object stored at a byte offset.
    Normal {
        /// Byte offset of `N G obj` in the file.
        offset: u64,
        /// Generation number.
        generation: u16,
    },
    /// An object stored inside an object stream (generation is always 0).
    Compressed {
        /// Object number of the containing `/ObjStm` stream.
        container: u32,
        /// Index of the object within that stream.
        index: u32,
    },
}

impl XrefEntry {
    /// `true` for [`XrefEntry::Normal`] and [`XrefEntry::Compressed`].
    #[must_use]
    pub const fn is_in_use(&self) -> bool {
        matches!(self, Self::Normal { .. } | Self::Compressed { .. })
    }
}

/// The syntax the newest cross-reference section used.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum XrefType {
    /// A classic `xref` table.
    #[default]
    Table,
    /// A cross-reference stream (`/Type /XRef`).
    Stream,
}

/// The merged cross-reference table of a document: for every object number
/// the entry from the newest section that mentions it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Xref {
    /// Entries keyed by object number.
    pub entries: BTreeMap<u32, XrefEntry>,
    /// The trailer's `/Size` (one more than the highest object number).
    pub size: u32,
    /// Syntax of the newest section.
    pub kind: XrefType,
}

impl Xref {
    /// An empty table.
    #[must_use]
    pub const fn new(size: u32, kind: XrefType) -> Self {
        Self {
            entries: BTreeMap::new(),
            size,
            kind,
        }
    }

    /// Inserts or replaces the entry for `number`.
    pub fn insert(&mut self, number: u32, entry: XrefEntry) {
        self.entries.insert(number, entry);
    }

    /// The entry for `number`.
    #[must_use]
    pub fn get(&self, number: u32) -> Option<&XrefEntry> {
        self.entries.get(&number)
    }

    /// Number of entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` when there are no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Why and how the cross-reference data was rebuilt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum XrefRecovery {
    /// The cross-reference chain was unusable, so every object was located
    /// by scanning the file for `N G obj`.
    Rebuilt {
        /// Number of indirect objects found by the scan.
        objects_found: usize,
    },
    /// The chain was readable but some in-use entries pointed at the wrong
    /// place; those objects were located by scanning.
    RepairedEntries {
        /// Number of entries that had to be relocated.
        repaired: usize,
    },
}

/// A parsed cross-reference section: entries in file order plus its trailer.
pub(crate) struct Section<'a> {
    pub(crate) entries: Vec<(u32, XrefEntry)>,
    pub(crate) trailer: Dictionary<'a>,
}

/// Bytes in one classic table entry (`nnnnnnnnnn ggggg n` plus a two-byte
/// end of line); every entry needs at least this many.
const TABLE_ENTRY_LENGTH: u64 = 18;
/// Largest byte width of one field of a cross-reference stream row.
const STREAM_FIELD_WIDTH_MAX: usize = 8;

const _: () = assert!(STREAM_FIELD_WIDTH_MAX == size_of::<u64>());

/// Parses a classic table starting at the `xref` keyword at `pos`.
pub(crate) fn parse_table<'o>(
    data: &[u8],
    pos: usize,
    max_entries: usize,
    depth_max: usize,
) -> Result<Section<'o>> {
    let error = |offset, reason| Error::Parse { offset, reason };
    let mut pos = skip_whitespace(data, pos);
    if !has_keyword(data, pos, b"xref") {
        return Err(error(pos, "expected 'xref'"));
    }
    pos += 4;
    let mut entries = Vec::new();
    // A subsection header is at least two digits, so there are fewer
    // subsections than bytes left; running out of bytes is an error below.
    let subsections_max = data.len().saturating_sub(pos) + 1;
    let mut trailer_found = false;
    for _ in 0..subsections_max {
        pos = skip_whitespace(data, pos);
        if has_keyword(data, pos, b"trailer") {
            pos += b"trailer".len();
            trailer_found = true;
            break;
        }
        pos = parse_subsection(data, pos, max_entries, &mut entries)?;
    }
    assert!(trailer_found);
    assert!(entries.len() <= max_entries);
    let mut parser = Parser::new(data, pos, depth_max);
    let Object::Dictionary(trailer) = parser.object()? else {
        return Err(error(pos, "trailer is not a dictionary"));
    };
    Ok(Section { entries, trailer })
}

/// Parses one `start count` subsection header and its entries at `pos`,
/// appending to `entries`. Returns the position after the last entry.
fn parse_subsection(
    data: &[u8],
    mut pos: usize,
    max_entries: usize,
    entries: &mut Vec<(u32, XrefEntry)>,
) -> Result<usize> {
    let error = |offset, reason| Error::Parse { offset, reason };
    let (start, after_start) =
        read_unsigned(data, pos).ok_or_else(|| error(pos, "xref subsection start"))?;
    pos = skip_whitespace(data, after_start);
    let (count, after_count) =
        read_unsigned(data, pos).ok_or_else(|| error(pos, "xref subsection count"))?;
    pos = after_count;
    // Every entry needs at least 18 bytes, which bounds `count`.
    let remaining = data.len().saturating_sub(pos) as u64 / TABLE_ENTRY_LENGTH + 1;
    if count > remaining {
        // Damaged data rather than a resource limit: the caller may rebuild.
        return Err(error(pos, "xref subsection count exceeds the file"));
    }
    if entries.len() as u64 + count > max_entries as u64 {
        return Err(Error::Limit("cross-reference entry count"));
    }
    for i in 0..count {
        pos = skip_whitespace(data, pos);
        let (offset, after_offset) =
            read_unsigned(data, pos).ok_or_else(|| error(pos, "xref entry offset"))?;
        pos = skip_whitespace(data, after_offset);
        let (generation, after_generation) =
            read_unsigned(data, pos).ok_or_else(|| error(pos, "xref entry generation"))?;
        pos = skip_whitespace(data, after_generation);
        let kind = data.get(pos).copied();
        pos += 1;
        let number = start
            .checked_add(i)
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| error(pos, "object number"))?;
        let entry = match kind {
            Some(b'n') => XrefEntry::Normal {
                offset,
                generation: u16::try_from(generation)
                    .map_err(|_| error(pos, "xref entry generation"))?,
            },
            Some(b'f') if generation >= 65535 => XrefEntry::UnusableFree,
            Some(b'f') => XrefEntry::Free,
            _ => return Err(error(pos, "xref entry type")),
        };
        entries.push((number, entry));
    }
    debug_assert!(entries.len() <= max_entries);
    Ok(pos)
}

/// Decodes the rows of a cross-reference stream whose (already unfiltered)
/// data is `data` and whose dictionary is `dict`.
pub(crate) fn parse_stream_entries(
    dict: &Dictionary<'_>,
    data: &[u8],
    max_entries: usize,
) -> Result<Vec<(u32, XrefEntry)>> {
    let invalid = |reason| Error::Parse { offset: 0, reason };
    let widths = stream_field_widths(dict)?;
    let row = widths.iter().sum();
    assert!(row > 0 && row <= 3 * STREAM_FIELD_WIDTH_MAX);
    let ranges = stream_ranges(dict)?;
    let mut entries = Vec::new();
    let mut rows = data.chunks_exact(row);
    for (start, count) in ranges {
        let (Ok(start), Ok(count)) = (u32::try_from(start), u32::try_from(count)) else {
            return Err(invalid("xref stream /Index"));
        };
        if count as usize > max_entries.saturating_sub(entries.len()) {
            return Err(Error::Limit("cross-reference entry count"));
        }
        for i in 0..count {
            let Some(bytes) = rows.next() else {
                // Fewer rows than declared: keep what is present.
                return Ok(entries);
            };
            let Some(number) = start.checked_add(i) else {
                return Ok(entries);
            };
            if let Some(entry) = stream_row_entry(bytes, widths) {
                entries.push((number, entry));
            }
        }
    }
    debug_assert!(entries.len() <= max_entries);
    Ok(entries)
}

/// The three field widths `/W` of a cross-reference stream.
fn stream_field_widths(dict: &Dictionary<'_>) -> Result<[usize; 3]> {
    let invalid = |reason| Error::Parse { offset: 0, reason };
    let widths: Vec<usize> = dict
        .get(b"W")
        .and_then(Object::as_array)
        .map_err(|_| invalid("xref stream /W missing"))?
        .iter()
        .map(|w| w.as_i64().ok().and_then(|v| usize::try_from(v).ok()))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| invalid("xref stream /W entry"))?;
    let [width0, width1, width2] = widths[..] else {
        return Err(invalid("xref stream /W must have three entries"));
    };
    let widths = [width0, width1, width2];
    if widths.iter().any(|&width| width > STREAM_FIELD_WIDTH_MAX) {
        return Err(invalid("xref stream field width"));
    }
    if widths.iter().sum::<usize>() == 0 {
        return Err(invalid("xref stream row width"));
    }
    Ok(widths)
}

/// The `(start, count)` object ranges `/Index` of a cross-reference stream;
/// all of `/Size` when absent.
fn stream_ranges(dict: &Dictionary<'_>) -> Result<Vec<(i64, i64)>> {
    let size = dict
        .get(b"Size")
        .and_then(Object::as_i64)
        .map_err(|_| Error::Parse {
            offset: 0,
            reason: "xref stream /Size",
        })?;
    Ok(match dict.get(b"Index") {
        Ok(Object::Array(items)) => items
            .chunks(2)
            .filter_map(|pair| match pair {
                [start, count] => Some((start.as_i64().ok()?, count.as_i64().ok()?)),
                _ => None,
            })
            .collect(),
        _ => vec![(0, size)],
    })
}

/// The entry of one cross-reference stream row, or `None` for a row that
/// is skipped (an unknown type, or a field out of range).
#[inline]
fn stream_row_entry(bytes: &[u8], [width0, width1, width2]: [usize; 3]) -> Option<XrefEntry> {
    debug_assert_eq!(bytes.len(), width0 + width1 + width2);
    let (kind_bytes, rest) = bytes.split_at(width0);
    let (field2, field3) = rest.split_at(width1);
    let kind = if width0 == 0 { 1 } else { be(kind_bytes) };
    let (field2, field3) = (be(field2), be(field3));
    match kind {
        0 if field3 >= 65535 => Some(XrefEntry::UnusableFree),
        0 => Some(XrefEntry::Free),
        1 => u16::try_from(field3)
            .ok()
            .map(|generation| XrefEntry::Normal {
                offset: field2,
                generation,
            }),
        2 => match (u32::try_from(field2), u32::try_from(field3)) {
            (Ok(container), Ok(index)) => Some(XrefEntry::Compressed { container, index }),
            _ => None,
        },
        // Unknown types are references to the null object.
        _ => None,
    }
}

/// A big-endian unsigned integer of at most eight bytes.
fn be(bytes: &[u8]) -> u64 {
    debug_assert!(bytes.len() <= STREAM_FIELD_WIDTH_MAX);
    bytes
        .iter()
        .fold(0_u64, |acc, &b| (acc << 8) | u64::from(b))
}
