//! Compact Font Format: CFF (Adobe TN5176) and CFF2 (OpenType 1.9 "CFF2 —
//! Compact Font Format (CFF) Version 2"), with Type 2 charstrings
//! (Adobe TN5177).
//!
//! Positions stored here are relative to the start of the `CFF ` / `CFF2`
//! table, whose bytes are passed back in on every call.

pub(crate) mod charstring;
mod dict;
mod index;
pub(crate) mod strings;
pub(crate) mod subset;

use std::ops::Range;

use crate::error::{FontError, Result};
use crate::reader::{slice_at, u8_at, u16_at, u32_at};
pub(crate) use dict::{op, write_int5, write_op, write_real};
pub(crate) use index::{Index, write_index};

/// Most Font DICTs in an `FDArray` (`FDSelect` indices are one byte in CFF).
const FD_COUNT_MAX: u32 = 256;

/// The Private DICT of a font (or of one Font DICT of a CID font).
#[derive(Clone, Debug, Default)]
pub(crate) struct Private {
    /// Range of the Private DICT bytes; empty if there is none.
    pub(crate) range: Range<usize>,
    /// Local subroutines (empty INDEX if none).
    pub(crate) subrs: Index,
    /// Dominant vertical stem width.
    pub(crate) std_vw: Option<f64>,
    /// Default `vsindex` (CFF2).
    pub(crate) vsindex: u16,
    /// Advance width of glyphs whose charstring gives none (CFF only).
    pub(crate) default_width: f64,
    /// Added to the widths that charstrings give (CFF only).
    pub(crate) nominal_width: f64,
}

/// How glyphs map to Font DICTs in a CID-keyed font or CFF2.
#[derive(Clone, Copy, Debug)]
pub(crate) enum FdSelect {
    /// Every glyph uses Font DICT 0.
    Single,
    /// Format 0: one byte per glyph at the given position.
    Format0(usize),
    /// Format 3: `count` ranges with 16-bit firsts at the given position.
    Format3 { at: usize, count: usize },
    /// Format 4 (CFF2): `count` ranges with 32-bit firsts.
    Format4 { at: usize, count: usize },
}

/// The charset: glyph id to SID (or CID).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Charset {
    /// Predefined `ISOAdobe` charset: glyph `i` has SID `i` (up to 228).
    IsoAdobe,
    /// A predefined Expert charset (not decoded).
    Expert,
    /// A custom charset in format 0, 1 or 2 at the given position.
    Custom { format: u8, at: usize },
}

/// Top DICT values used for PDF descriptors.
#[derive(Clone, Debug, Default)]
pub(crate) struct TopInfo {
    /// `FontBBox`.
    pub(crate) font_bbox: Option<[f64; 4]>,
    /// `ItalicAngle`.
    pub(crate) italic_angle: f64,
    /// isFixedPitch.
    pub(crate) is_fixed_pitch: bool,
    /// `FontMatrix`, if not the default.
    pub(crate) font_matrix: Option<[f64; 6]>,
    /// Registry, Ordering, Supplement of a CID-keyed font.
    pub(crate) ros: Option<(u16, u16, f64)>,
}

/// Parsed CFF or CFF2 table.
#[derive(Clone, Debug)]
pub(crate) struct Cff {
    /// 1 for CFF, 2 for CFF2.
    pub(crate) version: u8,
    /// Name INDEX (CFF only).
    pub(crate) names: Index,
    /// Top DICT bytes.
    pub(crate) top_dict: Range<usize>,
    /// String INDEX (CFF only).
    pub(crate) strings: Index,
    /// Global subroutines.
    pub(crate) global_subrs: Index,
    /// One charstring per glyph.
    pub(crate) char_strings: Index,
    /// Charset (CFF only).
    pub(crate) charset: Charset,
    /// Private DICT of a name-keyed font; unused for CID fonts.
    pub(crate) private: Private,
    /// Font DICT Private DICTs of a CID-keyed font or CFF2 (empty otherwise).
    pub(crate) fd_privates: Vec<Private>,
    /// Font DICT bytes of a CID-keyed font (for subsetting).
    pub(crate) fd_dicts: Vec<Range<usize>>,
    /// Glyph to Font DICT map.
    pub(crate) fd_select: FdSelect,
    /// Byte range of `FDArray` INDEX (empty if none).
    pub(crate) fd_array_range: Range<usize>,
    /// Byte range of CFF2 `VariationStore` including its 2-byte length prefix.
    pub(crate) vstore_range: Option<Range<usize>>,
    /// Number of regions of each `ItemVariationData` (CFF2 `blend`).
    pub(crate) region_counts: Vec<u16>,
    /// Top DICT values.
    pub(crate) top: TopInfo,
}

/// Raw offsets collected from a Top DICT.
#[derive(Default)]
struct TopOffsets {
    char_strings: Option<usize>,
    charset: Option<usize>,
    private: Option<(usize, usize)>,
    fd_array: Option<usize>,
    fd_select: Option<usize>,
    vstore: Option<usize>,
    charstring_type: Option<f64>,
}

/// Converts a DICT operand to an offset or size.
fn to_offset(v: f64) -> Result<usize> {
    if v.fract() != 0.0 || !(0.0..=f64::from(u32::MAX)).contains(&v) {
        return Err(FontError::Invalid("CFF offset operand"));
    }
    Ok(v as usize)
}

impl Cff {
    /// Parses a `CFF ` (`cff2 == false`) or `CFF2` table.
    pub(crate) fn parse(data: &[u8], cff2: bool) -> Result<Self> {
        let major = u8_at(data, 0)?;
        let header_size = usize::from(u8_at(data, 2)?);
        if cff2 {
            if major != 2 {
                return Err(FontError::Unsupported("CFF2 major version"));
            }
            let top_len = usize::from(u16_at(data, 3)?);
            let top_dict = header_size..header_size + top_len;
            if top_dict.end > data.len() {
                return Err(FontError::Truncated);
            }
            let global_subrs = Index::parse(data, top_dict.end, true)?;
            return Self::finish(
                data,
                2,
                Index::default(),
                top_dict,
                Index::default(),
                global_subrs,
            );
        }
        if major != 1 {
            return Err(FontError::Unsupported("CFF major version"));
        }
        let names = Index::parse(data, header_size, false)?;
        let tops = Index::parse(data, names.end, false)?;
        if tops.count == 0 {
            return Err(FontError::Invalid("CFF has no Top DICT"));
        }
        let top_dict = tops.range(data, 0)?;
        let strings = Index::parse(data, tops.end, false)?;
        let global_subrs = Index::parse(data, strings.end, false)?;
        Self::finish(data, 1, names, top_dict, strings, global_subrs)
    }

    /// Reads the Top DICT and everything it points to.
    fn finish(
        data: &[u8],
        version: u8,
        names: Index,
        top_dict: Range<usize>,
        strings: Index,
        global_subrs: Index,
    ) -> Result<Self> {
        let cff2 = version == 2;
        let mut offsets = TopOffsets::default();
        let mut top = TopInfo::default();
        dict::parse(&data[top_dict.clone()], |op, args| {
            read_top_entry(op, args, &mut offsets, &mut top)
        })?;
        if offsets
            .charstring_type
            .is_some_and(|t| (t - 2.0).abs() > 0.5)
        {
            return Err(FontError::Unsupported("CFF charstring type"));
        }
        let char_strings_at = offsets
            .char_strings
            .ok_or(FontError::Invalid("CFF has no CharStrings"))?;
        let char_strings = Index::parse(data, char_strings_at, cff2)?;
        if char_strings.count == 0 || char_strings.count > u32::from(u16::MAX) + 1 {
            return Err(FontError::Invalid("CFF glyph count"));
        }
        let is_cid = top.ros.is_some() || cff2;
        let private = match (offsets.private, is_cid) {
            (Some((size, at)), false) => parse_private(data, at, size, cff2)?,
            _ => Private::default(),
        };
        let (fd_privates, fd_dicts, fd_array_range) = match offsets.fd_array {
            Some(at) if is_cid => {
                let fd = parse_fd_array(data, at, cff2)?;
                (fd.privates, fd.dicts, fd.range)
            }
            _ if cff2 => return Err(FontError::Invalid("CFF2 has no FDArray")),
            _ if is_cid => return Err(FontError::Invalid("CID font has no FDArray")),
            _ => (Vec::new(), Vec::new(), 0..0),
        };
        let fd_select = match offsets.fd_select {
            Some(at) if is_cid => parse_fd_select(data, at)?,
            _ => FdSelect::Single,
        };
        let charset = match offsets.charset {
            _ if cff2 => Charset::IsoAdobe,
            None | Some(0) => Charset::IsoAdobe,
            Some(1 | 2) => Charset::Expert,
            Some(at) => Charset::Custom {
                format: u8_at(data, at)?,
                at,
            },
        };
        let (region_counts, vstore_range) = match offsets.vstore {
            Some(0) if cff2 => return Err(FontError::Invalid("CFF2 VariationStore offset")),
            Some(at) if cff2 => {
                let len = usize::from(u16_at(data, at)?);
                let store_at = at.checked_add(2).ok_or(FontError::Truncated)?;
                let store = slice_at(data, store_at, len)?;
                (parse_region_counts(store)?, Some(at..store_at + len))
            }
            _ => (Vec::new(), None),
        };
        Ok(Self {
            version,
            names,
            top_dict,
            strings,
            global_subrs,
            char_strings,
            charset,
            private,
            fd_privates,
            fd_dicts,
            fd_select,
            fd_array_range,
            vstore_range,
            region_counts,
            top,
        })
    }

    /// Number of glyphs.
    pub(crate) fn num_glyphs(&self) -> u32 {
        self.char_strings.count
    }

    /// Whether this is a CID-keyed CFF font.
    pub(crate) fn is_cid(&self) -> bool {
        self.version == 1 && self.top.ros.is_some()
    }

    /// The Font DICT index of `gid` (0 for name-keyed fonts).
    pub(crate) fn fd_index(&self, data: &[u8], gid: u16) -> Result<usize> {
        let g = u32::from(gid);
        match self.fd_select {
            FdSelect::Single => Ok(0),
            FdSelect::Format0(at) => u8_at(data, at + 1 + usize::from(gid)).map(usize::from),
            FdSelect::Format3 { at, count } => fd_lookup(
                count,
                g,
                |i| {
                    let p = at + 3 + 3 * i;
                    Ok((
                        u32::from(u16_at(data, p)?),
                        usize::from(u8_at(data, p + 2)?),
                    ))
                },
                || u16_at(data, at + 3 + 3 * count).map(u32::from),
            ),
            FdSelect::Format4 { at, count } => fd_lookup(
                count,
                g,
                |i| {
                    let p = at + 5 + 6 * i;
                    Ok((u32_at(data, p)?, usize::from(u16_at(data, p + 4)?)))
                },
                || u32_at(data, at + 5 + 6 * count),
            ),
        }
    }

    /// The Private DICT that applies to `gid`.
    pub(crate) fn private_for(&self, data: &[u8], gid: u16) -> Result<&Private> {
        if self.fd_privates.is_empty() {
            return Ok(&self.private);
        }
        let fd = self.fd_index(data, gid)?;
        self.fd_privates
            .get(fd)
            .ok_or(FontError::Invalid("FDSelect index out of range"))
    }

    /// The SID (name-keyed) or CID (CID-keyed) of glyph `gid`.
    pub(crate) fn glyph_sid(&self, data: &[u8], gid: u16) -> Result<Option<u16>> {
        if gid == 0 {
            return Ok(Some(0));
        }
        match self.charset {
            Charset::IsoAdobe => Ok((gid <= 228).then_some(gid)),
            Charset::Expert => Ok(None),
            Charset::Custom { format, at } => charset_sid(data, format, at, gid, self.num_glyphs()),
        }
    }

    /// The glyph the Encoding of a name-keyed font gives `code`
    /// (TN5176 section 12).
    pub(crate) fn encoded_glyph(&self, data: &[u8], code: u8) -> Result<Option<u16>> {
        if self.version != 1 || self.is_cid() {
            return Ok(None);
        }
        let mut offset = 0;
        dict::parse(&data[self.top_dict.clone()], |op, args| {
            if op == op::ENCODING {
                offset = args.first().copied().map_or(Ok(0), to_offset)?;
            }
            Ok(())
        })?;
        match offset {
            0 => match strings::STANDARD_ENCODING[usize::from(code)] {
                0 => return Ok(None),
                sid => return self.sid_glyph(data, u16::from(sid)),
            },
            1 => return Ok(None),
            _ => {}
        }
        let format = u8_at(data, offset)?;
        let count = usize::from(u8_at(data, offset + 1)?);
        let mut at = offset + 2;
        let mut found = None;
        match format & 0x7F {
            0 => {
                let codes = slice_at(data, at, count)?;
                at += count;
                found = codes.iter().position(|&c| c == code).map(|i| i + 1);
            }
            1 => {
                let mut glyph = 1;
                for _ in 0..count {
                    let first = u8_at(data, at)?;
                    let left = u8_at(data, at + 1)?;
                    at += 2;
                    if let Some(index) = code.checked_sub(first)
                        && index <= left
                        && found.is_none()
                    {
                        found = Some(glyph + usize::from(index));
                    }
                    glyph += usize::from(left) + 1;
                }
            }
            _ => return Err(FontError::Invalid("CFF encoding format")),
        }
        if format & 0x80 != 0 {
            let supplements = usize::from(u8_at(data, at)?);
            for i in 0..supplements {
                if u8_at(data, at + 1 + 3 * i)? == code {
                    return self.sid_glyph(data, u16_at(data, at + 2 + 3 * i)?);
                }
            }
        }
        Ok(found
            .and_then(|glyph| u16::try_from(glyph).ok())
            .filter(|&glyph| u32::from(glyph) < self.num_glyphs()))
    }

    /// The glyph whose SID is `sid`.
    pub(crate) fn sid_glyph(&self, data: &[u8], sid: u16) -> Result<Option<u16>> {
        if sid == 0 {
            return Ok(Some(0));
        }
        match self.charset {
            Charset::IsoAdobe => {
                Ok((sid <= 228 && u32::from(sid) < self.num_glyphs()).then_some(sid))
            }
            Charset::Expert => Ok(None),
            Charset::Custom { format, at } => {
                charset_glyph(data, format, at, sid, self.num_glyphs())
            }
        }
    }

    /// The SID of a string. Strings that are no UTF-8 are passed over.
    pub(crate) fn sid(&self, data: &[u8], name: &str) -> Option<u16> {
        let own = u16::try_from(self.strings.count).unwrap_or(u16::MAX);
        (0..strings::STANDARD_STRING_COUNT.saturating_add(own))
            .find(|&sid| self.string(data, sid) == Some(name))
    }

    /// The string of SID `sid`.
    pub(crate) fn string<'d>(&self, data: &'d [u8], sid: u16) -> Option<&'d str> {
        if sid < strings::STANDARD_STRING_COUNT {
            return Some(strings::STANDARD_STRINGS[usize::from(sid)]);
        }
        let bytes = self
            .strings
            .get(data, u32::from(sid - strings::STANDARD_STRING_COUNT))
            .ok()?;
        std::str::from_utf8(bytes).ok()
    }

    /// The PostScript font name from the Name INDEX.
    pub(crate) fn font_name<'d>(&self, data: &'d [u8]) -> Option<&'d str> {
        if self.names.count == 0 {
            return None;
        }
        std::str::from_utf8(self.names.get(data, 0).ok()?).ok()
    }
}

/// Stores one Top DICT entry.
fn read_top_entry(op: u16, args: &[f64], o: &mut TopOffsets, top: &mut TopInfo) -> Result<()> {
    let first = args.first().copied();
    match op {
        op::CHAR_STRINGS => o.char_strings = first.map(to_offset).transpose()?,
        op::CHARSET => o.charset = first.map(to_offset).transpose()?,
        op::PRIVATE if args.len() >= 2 => {
            o.private = Some((to_offset(args[0])?, to_offset(args[1])?));
        }
        op::FD_ARRAY => o.fd_array = first.map(to_offset).transpose()?,
        op::FD_SELECT => o.fd_select = first.map(to_offset).transpose()?,
        op::VSTORE => o.vstore = first.map(to_offset).transpose()?,
        op::CHARSTRING_TYPE => o.charstring_type = first,
        op::FONT_BBOX if args.len() >= 4 => {
            top.font_bbox = Some([args[0], args[1], args[2], args[3]]);
        }
        op::ITALIC_ANGLE => top.italic_angle = first.unwrap_or(0.0),
        op::IS_FIXED_PITCH => top.is_fixed_pitch = first.is_some_and(|v| v != 0.0),
        op::FONT_MATRIX if args.len() >= 6 => {
            top.font_matrix = Some([args[0], args[1], args[2], args[3], args[4], args[5]]);
        }
        op::ROS if args.len() >= 3 => {
            top.ros = Some((args[0] as u16, args[1] as u16, args[2]));
        }
        _ => {}
    }
    Ok(())
}

/// Parses a Private DICT of `size` bytes at `at`.
fn parse_private(data: &[u8], at: usize, size: usize, cff2: bool) -> Result<Private> {
    let end = at.checked_add(size).ok_or(FontError::Truncated)?;
    let bytes = data.get(at..end).ok_or(FontError::Truncated)?;
    let mut subrs_offset = None;
    let mut std_vw = None;
    let mut vsindex = 0u16;
    let (mut default_width, mut nominal_width) = (0.0, 0.0);
    dict::parse(bytes, |op, args| {
        match op {
            op::SUBRS => subrs_offset = args.first().copied().map(to_offset).transpose()?,
            op::STD_VW => std_vw = args.first().copied(),
            op::VSINDEX => vsindex = args.first().map_or(0, |&v| v as u16),
            op::DEFAULT_WIDTH => default_width = args.first().copied().unwrap_or(0.0),
            op::NOMINAL_WIDTH => nominal_width = args.first().copied().unwrap_or(0.0),
            _ => {}
        }
        Ok(())
    })?;
    let subrs = match subrs_offset {
        Some(off) => {
            let p = at.checked_add(off).ok_or(FontError::Truncated)?;
            Index::parse(data, p, cff2)?
        }
        None => Index::default(),
    };
    Ok(Private {
        range: at..end,
        subrs,
        std_vw,
        vsindex,
        default_width,
        nominal_width,
    })
}

struct FdArray {
    privates: Vec<Private>,
    dicts: Vec<Range<usize>>,
    range: Range<usize>,
}

/// Parses the `FDArray`: each Font DICT's Private DICT, the DICT bytes, and
/// the full `FDArray` INDEX byte range.
fn parse_fd_array(data: &[u8], at: usize, cff2: bool) -> Result<FdArray> {
    let fds = Index::parse(data, at, cff2)?;
    if fds.count == 0 || fds.count > FD_COUNT_MAX {
        return Err(FontError::Invalid("CFF FDArray size"));
    }
    let mut privates = Vec::with_capacity(fds.count as usize);
    let mut dicts = Vec::with_capacity(fds.count as usize);
    for i in 0..fds.count {
        let range = fds.range(data, i)?;
        let mut private = None;
        dict::parse(&data[range.clone()], |op, args| {
            if op == op::PRIVATE && args.len() >= 2 {
                private = Some((to_offset(args[0])?, to_offset(args[1])?));
            }
            Ok(())
        })?;
        privates.push(match private {
            Some((size, p)) => parse_private(data, p, size, cff2)?,
            None => Private::default(),
        });
        dicts.push(range);
    }
    Ok(FdArray {
        privates,
        dicts,
        range: at..fds.end,
    })
}

/// Parses an `FDSelect` header.
fn parse_fd_select(data: &[u8], at: usize) -> Result<FdSelect> {
    match u8_at(data, at)? {
        0 => Ok(FdSelect::Format0(at)),
        3 => Ok(FdSelect::Format3 {
            at,
            count: usize::from(u16_at(data, at + 1)?),
        }),
        4 => Ok(FdSelect::Format4 {
            at,
            count: usize::from(
                u16::try_from(u32_at(data, at + 1)?)
                    .map_err(|_| FontError::Invalid("FDSelect range count"))?,
            ),
        }),
        _ => Err(FontError::Invalid("FDSelect format")),
    }
}

/// Binary search over `FDSelect` ranges.
fn fd_lookup(
    count: usize,
    gid: u32,
    range: impl Fn(usize) -> Result<(u32, usize)>,
    sentinel: impl Fn() -> Result<u32>,
) -> Result<usize> {
    if count == 0 || gid >= sentinel()? {
        return Err(FontError::Invalid("FDSelect does not cover glyph"));
    }
    let (mut lo, mut hi) = (0usize, count);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if range(mid)?.0 <= gid {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let (first, fd) = range(lo)?;
    if first > gid {
        return Err(FontError::Invalid("FDSelect does not cover glyph"));
    }
    Ok(fd)
}

/// Reads the number of regions of each `ItemVariationData` in a CFF2
/// `ItemVariationStore`, given exactly the store's declared bytes.
fn parse_region_counts(store: &[u8]) -> Result<Vec<u16>> {
    let count = usize::from(u16_at(store, 6)?);
    let offsets = slice_at(store, 8, 4 * count)?;
    let mut counts = Vec::with_capacity(count);
    for i in 0..count {
        let offset = usize::try_from(u32_at(offsets, 4 * i)?).map_err(|_| FontError::Truncated)?;
        let region_index_count_at = offset.checked_add(4).ok_or(FontError::Truncated)?;
        counts.push(u16_at(store, region_index_count_at)?);
    }
    Ok(counts)
}

/// Calls `f(gid, sid)` for each glyph of a custom charset, stopping when
/// `f` returns `Some`.
fn walk_charset<T>(
    data: &[u8],
    format: u8,
    at: usize,
    num_glyphs: u32,
    mut f: impl FnMut(u32, u32) -> Option<T>,
) -> Result<Option<T>> {
    let mut gid = 1u32;
    let mut p = at + 1;
    match format {
        0 => {
            while gid < num_glyphs {
                if let Some(v) = f(gid, u32::from(u16_at(data, p)?)) {
                    return Ok(Some(v));
                }
                gid += 1;
                p += 2;
            }
        }
        1 | 2 => {
            while gid < num_glyphs {
                let first = u32::from(u16_at(data, p)?);
                let left = if format == 1 {
                    p += 3;
                    u32::from(u8_at(data, p - 1)?)
                } else {
                    p += 4;
                    u32::from(u16_at(data, p - 2)?)
                };
                for k in 0..=left {
                    if gid >= num_glyphs {
                        break;
                    }
                    if let Some(v) = f(gid, first + k) {
                        return Ok(Some(v));
                    }
                    gid += 1;
                }
            }
        }
        _ => return Err(FontError::Invalid("CFF charset format")),
    }
    Ok(None)
}

/// SID of `gid` in a custom charset.
fn charset_sid(data: &[u8], format: u8, at: usize, gid: u16, n: u32) -> Result<Option<u16>> {
    let target = u32::from(gid);
    walk_charset(data, format, at, n, |g, sid| {
        (g == target).then_some(sid as u16)
    })
}

/// Glyph of `sid` in a custom charset.
fn charset_glyph(data: &[u8], format: u8, at: usize, sid: u16, n: u32) -> Result<Option<u16>> {
    let target = u32::from(sid);
    walk_charset(data, format, at, n, |g, s| {
        (s == target).then_some(g as u16)
    })
}
