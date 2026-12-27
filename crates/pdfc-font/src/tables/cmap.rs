//! The `cmap` table (OpenType 1.9, "cmap — Character to Glyph Index
//! Mapping Table"): formats 0, 4, 6, 10, 12, 13 and 14.
//!
//! At parse time the best Unicode subtable is chosen and its segment
//! arrays are decoded into native vectors, so lookups are a binary search
//! over plain integers.

use std::sync::OnceLock;

use crate::error::{FontError, Result};
use crate::reader::{u8_at, u16_at, u24_at, u32_at};
use crate::tables::mac;

/// Largest code point.
const CODE_POINT_MAX: u32 = 0x10_FFFF;
/// Upper bound on mappings visited by [`Cmap::for_each`], so that a
/// subtable of overlapping huge ranges cannot run for long.
const MAPPINGS_VISITED_MAX: usize = 4 << 20;
/// Code points per page of the direct glyph table.
const PAGE_CODES: usize = 256;
/// Pages of the direct glyph table: the Basic Multilingual Plane. A page is
/// filled on its first lookup, so a font uses 512 bytes per page touched,
/// at most 128 KiB.
const PAGES: usize = 0x1_0000 / PAGE_CODES;

/// One page of the direct glyph table, filled on first use.
type Page = OnceLock<Box<[u16; PAGE_CODES]>>;

/// One segment of a format 4 subtable.
#[derive(Clone, Copy, Debug)]
struct Segment4 {
    /// First code in the segment.
    start: u16,
    /// Last code in the segment.
    end: u16,
    /// `idDelta`.
    delta: u16,
    /// Absolute offset (in the font data) of the glyph id for `start` in
    /// `glyphIdArray`, or 0 when `idRangeOffset` is 0.
    glyph_base: u32,
}

/// One sequential (format 12) or constant (format 13) map group.
#[derive(Clone, Copy, Debug)]
struct Group {
    /// First code point.
    start: u32,
    /// Last code point.
    end: u32,
    /// Glyph of `start` (format 12) or of every code (format 13).
    glyph: u32,
}

/// How the chosen subtable interprets codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Encoding {
    /// Unicode code points.
    Unicode,
    /// Windows Symbol: codes are often in the U+F000 private-use page.
    Symbol,
    /// Mac OS Roman bytes.
    MacRoman,
}

/// The decoded subtable.
#[derive(Clone, Debug)]
enum Kind {
    /// No usable subtable.
    Empty,
    /// Format 0: 256 glyph ids (bytes) at `offset`.
    Bytes { offset: usize },
    /// Format 4 segments, sorted by end code.
    Segments(Vec<Segment4>),
    /// Formats 6 (`wide == false`) and 10: a dense array of `u16` glyph
    /// ids at `offset` for `count` codes from `first`.
    Trimmed {
        offset: usize,
        first: u32,
        count: u32,
    },
    /// Formats 12 (`constant == false`) and 13, groups sorted by start.
    Groups { groups: Vec<Group>, constant: bool },
}

/// A parsed character map.
#[derive(Clone, Debug)]
pub(crate) struct Cmap {
    kind: Kind,
    encoding: Encoding,
    /// Absolute offset of a format 14 subtable, if any.
    variations: Option<usize>,
    /// `map` of the BMP by 256-code page, each filled on its first lookup
    /// (and the page list on the first lookup at all) so parsing stays
    /// cheap. Empty when no subtable was chosen.
    pages: OnceLock<Box<[Page]>>,
}

/// A candidate subtable: preference rank (lower is better), encoding and
/// absolute offset.
type Candidate = (u8, Encoding, usize);

impl Cmap {
    /// Whether the chosen subtable is a Windows Symbol (3, 0) or Mac
    /// Roman one rather than Unicode, or there is none.
    pub(crate) fn is_symbolic(&self) -> bool {
        !matches!(self.encoding, Encoding::Unicode) || matches!(self.kind, Kind::Empty)
    }

    /// A map with no entries.
    pub(crate) fn empty() -> Self {
        Self {
            kind: Kind::Empty,
            encoding: Encoding::Unicode,
            variations: None,
            pages: OnceLock::new(),
        }
    }

    /// Parses the `cmap` table found at `table_offset..table_offset+len`
    /// of `data` (offsets in the result are absolute).
    pub(crate) fn parse(data: &[u8], table_offset: usize, len: usize) -> Result<Self> {
        let table = data
            .get(table_offset..table_offset + len)
            .ok_or(FontError::Truncated)?;
        let count = usize::from(u16_at(table, 2)?);
        let mut best: Option<Candidate> = None;
        let mut variations = None;
        for i in 0..count {
            let at = 4 + i * 8;
            let platform = u16_at(table, at)?;
            let encoding = u16_at(table, at + 2)?;
            let offset = u32_at(table, at + 4)? as usize;
            let Ok(format) = u16_at(table, offset) else {
                continue;
            };
            if format == 14 {
                variations = Some(table_offset + offset);
                continue;
            }
            let Some((rank, enc)) = rank(platform, encoding, format) else {
                continue;
            };
            if best.is_none_or(|b| rank < b.0) {
                best = Some((rank, enc, table_offset + offset));
            }
        }
        let Some((_, encoding, offset)) = best else {
            return Ok(Self {
                variations,
                ..Self::empty()
            });
        };
        let kind = match decode(data, offset) {
            Ok(kind) => kind,
            Err(FontError::Unsupported(_)) => Kind::Empty,
            Err(e) => return Err(e),
        };
        Ok(Self {
            kind,
            encoding,
            variations,
            pages: OnceLock::new(),
        })
    }

    /// The glyph for code point `c`, or 0.
    #[inline]
    pub(crate) fn map(&self, data: &[u8], c: u32) -> u16 {
        let pages = self.pages.get_or_init(|| {
            if matches!(self.kind, Kind::Empty) {
                Box::default()
            } else {
                (0..PAGES).map(|_| OnceLock::new()).collect()
            }
        });
        let index = c as usize;
        match pages.get(index / PAGE_CODES) {
            Some(page) => {
                page.get_or_init(|| self.page(data, index / PAGE_CODES))[index % PAGE_CODES]
            }
            None => self.map_slow(data, c),
        }
    }

    /// [`Cmap::map`] of the codes of page `page`. Sorted format 4 segments
    /// and format 12/13 groups are walked with a cursor that starts where
    /// the binary search of `lookup` would for the first code, and stops
    /// where it would for each next one.
    fn page(&self, data: &[u8], page: usize) -> Box<[u16; PAGE_CODES]> {
        let first = (page * PAGE_CODES) as u32;
        let mut table = Box::new([0u16; PAGE_CODES]);
        match (&self.kind, self.encoding) {
            (Kind::Segments(segments), Encoding::Unicode) => {
                let mut next = segments.partition_point(|s| u32::from(s.end) < first);
                for (k, slot) in table.iter_mut().enumerate() {
                    let code = (first + k as u32) as u16;
                    while segments.get(next).is_some_and(|s| s.end < code) {
                        next += 1;
                    }
                    *slot = segments
                        .get(next)
                        .map_or(0, |s| segment_glyph(data, s, code));
                }
            }
            (Kind::Groups { groups, constant }, Encoding::Unicode) => {
                let mut after = groups.partition_point(|g| g.start < first);
                for (k, slot) in table.iter_mut().enumerate() {
                    let code = first + k as u32;
                    while groups.get(after).is_some_and(|g| g.start <= code) {
                        after += 1;
                    }
                    *slot = match after.checked_sub(1).map(|i| &groups[i]) {
                        Some(g) if code <= g.end => group_glyph(g, *constant, code),
                        _ => 0,
                    };
                }
            }
            _ => {
                for (k, slot) in table.iter_mut().enumerate() {
                    *slot = self.map_slow(data, first + k as u32);
                }
            }
        }
        debug_assert!(
            table
                .iter()
                .enumerate()
                .all(|(k, &g)| g == self.map_slow(data, first + k as u32))
        );
        table
    }

    /// [`Cmap::map`] without the direct table.
    fn map_slow(&self, data: &[u8], c: u32) -> u16 {
        match self.encoding {
            Encoding::Unicode => self.lookup(data, c),
            Encoding::Symbol => {
                let g = self.lookup(data, c);
                if g == 0 && c <= 0xFF {
                    self.lookup(data, 0xF000 | c)
                } else {
                    g
                }
            }
            Encoding::MacRoman => char::from_u32(c)
                .and_then(mac::encode_mac_roman)
                .map_or(0, |b| self.lookup(data, u32::from(b))),
        }
    }

    /// Looks `code` up in the decoded subtable.
    #[inline]
    fn lookup(&self, data: &[u8], code: u32) -> u16 {
        match &self.kind {
            Kind::Empty => 0,
            Kind::Segments(segments) => lookup_format4(data, segments, code),
            Kind::Bytes { offset } => {
                if code < 256 {
                    u8_at(data, offset + 6 + code as usize).map_or(0, u16::from)
                } else {
                    0
                }
            }
            Kind::Trimmed {
                offset,
                first,
                count,
            } => {
                let index = code.wrapping_sub(*first);
                if index < *count {
                    u16_at(data, offset + 2 * index as usize).unwrap_or(0)
                } else {
                    0
                }
            }
            Kind::Groups { groups, constant } => lookup_groups(groups, *constant, code),
        }
    }

    /// The glyph for `c` followed by variation selector `selector`
    /// (format 14). `Ok(None)` means the sequence has no special glyph.
    pub(crate) fn map_variant(&self, data: &[u8], c: u32, selector: u32) -> Result<Option<u16>> {
        let Some(base) = self.variations else {
            return Ok(None);
        };
        let count = u32_at(data, base + 6)? as usize;
        for i in 0..count {
            let at = base + 10 + i * 11;
            if u24_at(data, at)? != selector {
                continue;
            }
            let default_offset = u32_at(data, at + 3)? as usize;
            let non_default_offset = u32_at(data, at + 7)? as usize;
            if default_offset != 0 && in_default_uvs(data, base + default_offset, c)? {
                let g = self.map(data, c);
                return Ok((g != 0).then_some(g));
            }
            if non_default_offset != 0 {
                return non_default_uvs(data, base + non_default_offset, c);
            }
            return Ok(None);
        }
        Ok(None)
    }

    /// Calls `f(code_point, glyph)` for every mapped code point (to a
    /// non-zero glyph) in ascending order where the format allows it.
    pub(crate) fn for_each(&self, data: &[u8], mut f: impl FnMut(u32, u16)) {
        let mut budget = MAPPINGS_VISITED_MAX;
        let mut emit = |code: u32, glyph: u16, budget: &mut usize| -> bool {
            if *budget == 0 {
                return false;
            }
            *budget -= 1;
            if glyph != 0 {
                let unicode = match self.encoding {
                    Encoding::MacRoman if (0x80..=0xFF).contains(&code) => {
                        u32::from(mac::MAC_ROMAN_HIGH[(code - 0x80) as usize])
                    }
                    _ => code,
                };
                f(unicode, glyph);
            }
            true
        };
        match &self.kind {
            Kind::Empty => {}
            Kind::Bytes { .. } => {
                for code in 0..256 {
                    if !emit(code, self.lookup(data, code), &mut budget) {
                        return;
                    }
                }
            }
            Kind::Segments(segments) => {
                for s in segments {
                    for code in u32::from(s.start)..=u32::from(s.end) {
                        let g = lookup_format4(data, std::slice::from_ref(s), code);
                        if !emit(code, g, &mut budget) {
                            return;
                        }
                    }
                }
            }
            Kind::Trimmed { first, count, .. } => {
                for code in *first..first.saturating_add(*count) {
                    if !emit(code, self.lookup(data, code), &mut budget) {
                        return;
                    }
                }
            }
            Kind::Groups { groups, constant } => {
                for g in groups {
                    for code in g.start..=g.end.min(CODE_POINT_MAX) {
                        let glyph = group_glyph(g, *constant, code);
                        if !emit(code, glyph, &mut budget) {
                            return;
                        }
                    }
                }
            }
        }
    }
}

/// Preference of a subtable, lower is better; `None` for subtables that
/// cannot map Unicode text.
fn rank(platform: u16, encoding: u16, format: u16) -> Option<(u8, Encoding)> {
    let wide = matches!(format, 12 | 13);
    let supported = matches!(format, 0 | 4 | 6 | 10 | 12 | 13);
    if !supported {
        return None;
    }
    match (platform, encoding) {
        (3, 10) if wide => Some((0, Encoding::Unicode)),
        (0, _) if wide => Some((1, Encoding::Unicode)),
        (3, 1) => Some((2, Encoding::Unicode)),
        (0, _) => Some((3, Encoding::Unicode)),
        (3, 10) => Some((4, Encoding::Unicode)),
        (3, 0) => Some((5, Encoding::Symbol)),
        (1, 0) => Some((6, Encoding::MacRoman)),
        _ => None,
    }
}

/// Decodes the subtable at `offset`.
fn decode(data: &[u8], offset: usize) -> Result<Kind> {
    match u16_at(data, offset)? {
        0 => {
            u8_at(data, offset + 6 + 255)?;
            Ok(Kind::Bytes { offset })
        }
        4 => decode_format4(data, offset).map(Kind::Segments),
        6 => {
            let first = u32::from(u16_at(data, offset + 6)?);
            let count = u32::from(u16_at(data, offset + 8)?);
            Ok(Kind::Trimmed {
                offset: offset + 10,
                first,
                count,
            })
        }
        10 => {
            let first = u32_at(data, offset + 12)?;
            let count = u32_at(data, offset + 16)?;
            Ok(Kind::Trimmed {
                offset: offset + 20,
                first,
                count,
            })
        }
        f @ (12 | 13) => decode_groups(data, offset).map(|groups| Kind::Groups {
            groups,
            constant: f == 13,
        }),
        _ => Err(FontError::Unsupported("cmap subtable format")),
    }
}

/// Reads the four parallel arrays of a format 4 subtable.
fn decode_format4(data: &[u8], offset: usize) -> Result<Vec<Segment4>> {
    let seg_count = usize::from(u16_at(data, offset + 6)? / 2);
    let ends = offset + 14;
    let starts = ends + 2 * seg_count + 2;
    let deltas = starts + 2 * seg_count;
    let range_offsets = deltas + 2 * seg_count;
    let mut segments = Vec::with_capacity(seg_count);
    for i in 0..seg_count {
        let end = u16_at(data, ends + 2 * i)?;
        let start = u16_at(data, starts + 2 * i)?;
        let delta = u16_at(data, deltas + 2 * i)?;
        let range_at = range_offsets + 2 * i;
        let range_offset = u16_at(data, range_at)?;
        if start > end {
            continue;
        }
        let glyph_base = if range_offset == 0 {
            0
        } else {
            (range_at + usize::from(range_offset)) as u32
        };
        segments.push(Segment4 {
            start,
            end,
            delta,
            glyph_base,
        });
    }
    segments.sort_by_key(|s| s.end);
    Ok(segments)
}

/// Looks a code up in format 4 segments.
#[inline]
fn lookup_format4(data: &[u8], segments: &[Segment4], code: u32) -> u16 {
    if code > 0xFFFF {
        return 0;
    }
    let code = code as u16;
    let index = segments.partition_point(|s| s.end < code);
    segments
        .get(index)
        .map_or(0, |s| segment_glyph(data, s, code))
}

/// The glyph of `code` in the first segment whose end is not below it.
#[inline]
fn segment_glyph(data: &[u8], s: &Segment4, code: u16) -> u16 {
    if code < s.start {
        return 0;
    }
    if s.glyph_base == 0 {
        return code.wrapping_add(s.delta);
    }
    let at = s.glyph_base as usize + 2 * usize::from(code - s.start);
    match u16_at(data, at) {
        Ok(0) | Err(_) => 0,
        Ok(g) => g.wrapping_add(s.delta),
    }
}

/// Reads the groups of a format 12 or 13 subtable.
fn decode_groups(data: &[u8], offset: usize) -> Result<Vec<Group>> {
    let count = u32_at(data, offset + 12)? as usize;
    // Each group takes 12 bytes; refuse counts the data cannot hold
    // before allocating.
    if count > data.len() / 12 {
        return Err(FontError::Truncated);
    }
    let mut groups = Vec::with_capacity(count);
    for i in 0..count {
        let at = offset + 16 + 12 * i;
        let start = u32_at(data, at)?;
        let end = u32_at(data, at + 4)?;
        let glyph = u32_at(data, at + 8)?;
        if start <= end {
            groups.push(Group { start, end, glyph });
        }
    }
    groups.sort_by_key(|g| g.start);
    Ok(groups)
}

/// The glyph of `code` within group `g`.
#[inline]
fn group_glyph(g: &Group, constant: bool, code: u32) -> u16 {
    let glyph = if constant {
        g.glyph
    } else {
        g.glyph.wrapping_add(code - g.start)
    };
    u16::try_from(glyph).unwrap_or(0)
}

/// Looks a code up in format 12/13 groups.
#[inline]
fn lookup_groups(groups: &[Group], constant: bool, code: u32) -> u16 {
    let index = groups.partition_point(|g| g.start <= code);
    if index == 0 {
        return 0;
    }
    let g = &groups[index - 1];
    if code > g.end {
        return 0;
    }
    group_glyph(g, constant, code)
}

/// Whether `c` is listed in a Default UVS table.
fn in_default_uvs(data: &[u8], offset: usize, c: u32) -> Result<bool> {
    let count = u32_at(data, offset)? as usize;
    let (mut lo, mut hi) = (0usize, count);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let at = offset + 4 + 4 * mid;
        let start = u24_at(data, at)?;
        let extra = u32::from(u8_at(data, at + 3)?);
        if c < start {
            hi = mid;
        } else if c > start + extra {
            lo = mid + 1;
        } else {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The glyph a Non-Default UVS table gives `c`.
fn non_default_uvs(data: &[u8], offset: usize, c: u32) -> Result<Option<u16>> {
    let count = u32_at(data, offset)? as usize;
    let (mut lo, mut hi) = (0usize, count);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let at = offset + 4 + 5 * mid;
        let code = u24_at(data, at)?;
        match code.cmp(&c) {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
            std::cmp::Ordering::Equal => return Ok(Some(u16_at(data, at + 3)?)),
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A (3, 1) format 4 table whose segments are given as (start, end,
    /// delta), unsorted and overlapping as a hostile font may have them.
    fn format4(segments: &[(u16, u16, u16)]) -> Vec<u8> {
        let mut t = vec![0, 0, 0, 1, 0, 3, 0, 1, 0, 0, 0, 12];
        let n = segments.len() as u16;
        let words = |t: &mut Vec<u8>, v: &mut dyn Iterator<Item = u16>| {
            v.for_each(|w| t.extend_from_slice(&w.to_be_bytes()));
        };
        words(&mut t, &mut [4, 16 + 8 * n, 0, 2 * n, 0, 0, 0].into_iter());
        words(&mut t, &mut segments.iter().map(|s| s.1));
        words(&mut t, &mut std::iter::once(0));
        words(&mut t, &mut segments.iter().map(|s| s.0));
        words(&mut t, &mut segments.iter().map(|s| s.2));
        words(&mut t, &mut segments.iter().map(|_| 0));
        t
    }

    #[test]
    fn page_tables_match_the_search() {
        let cases: [&[(u16, u16, u16)]; 3] = [
            &[(0x20, 0x7e, 3), (0xa0, 0x17f, 100), (0x391, 0x3c9, 900)],
            &[
                (0x41, 0x5a, 1),
                (0x30, 0x60, 7),
                (0x3ff, 0x400, 2),
                (0xffff, 0xffff, 1),
            ],
            &[(0x100, 0x80, 5), (0x3fe, 0xffff, 9)],
        ];
        for segments in cases {
            let data = format4(segments);
            let cmap = Cmap::parse(&data, 0, data.len()).unwrap_or_else(|_| Cmap::empty());
            assert!((0..0x500).any(|code| cmap.map(&data, code) != 0));
            assert_eq!(cmap.pages.get().map(|p| p.len()), Some(PAGES));
            for code in 0..0x500u32 {
                assert_eq!(
                    cmap.map(&data, code),
                    cmap.map_slow(&data, code),
                    "{code:x}"
                );
            }
        }
    }
}
