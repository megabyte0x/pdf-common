//! CFF subsetting (CFF, Adobe Technical Note #5176): writes a new `CFF `
//! table holding chosen glyphs.
//!
//! Charstrings are copied unchanged, so subroutine numbers stay valid:
//! subroutines no glyph of the subset calls are emptied instead of
//! removed. The String INDEX is kept whole so every SID stays valid.
//! Name-keyed fonts stay name-keyed (with their glyph names and the
//! Standard Encoding) unless conversion to CID-keyed is asked for;
//! CID-keyed output uses CID = glyph id.

use super::charstring::{self, Visitor};
use super::dict::{self, op};
use super::{Cff, FdSelect, Index, Private, write_index, write_int5, write_op, write_real};
use crate::error::{FontError, Result};
use crate::font::NullSink;
use crate::limits::Limits;

/// The `endchar` charstring of an emptied glyph.
const EMPTY_GLYPH: &[u8] = &[14];

/// Records which subroutines (and `seac` components) glyphs use.
struct Usage<'u> {
    global: &'u mut [bool],
    local: &'u mut [bool],
    seac: &'u mut [bool],
}

impl Visitor for Usage<'_> {
    fn subr(&mut self, global: bool, index: u32) {
        let set = if global {
            &mut *self.global
        } else {
            &mut *self.local
        };
        if let Some(u) = set.get_mut(index as usize) {
            *u = true;
        }
    }

    fn seac(&mut self, base: u16, accent: u16) {
        for gid in [base, accent] {
            if let Some(used) = self.seac.get_mut(usize::from(gid)) {
                *used = true;
            }
        }
    }
}

/// What to write: `order[new_gid]` is the source glyph, or `None` for an
/// emptied glyph that keeps its place.
pub(crate) struct Plan<'p> {
    pub(crate) order: &'p [Option<u16>],
    /// Write a CID-keyed font even when the source is name-keyed.
    pub(crate) to_cid: bool,
}

/// Subroutine usage per INDEX.
pub(crate) struct SubrUsage {
    global: Vec<bool>,
    /// Per Font DICT (one entry for name-keyed fonts).
    local: Vec<Vec<bool>>,
}

/// Collects subroutine calls and seac components in the same walk.
/// A glyph that fails to interpret retains all its subroutines.
pub(crate) fn dependencies(
    cff: &Cff,
    data: &[u8],
    set: &mut [bool],
    limits: &Limits,
) -> Result<SubrUsage> {
    let mut usage = SubrUsage {
        global: vec![false; cff.global_subrs.count as usize],
        local: if cff.is_cid() {
            cff.fd_privates
                .iter()
                .map(|p| vec![false; p.subrs.count as usize])
                .collect()
        } else {
            vec![vec![false; cff.private.subrs.count as usize]]
        },
    };
    let mut scan = |old: u16, seac: &mut [bool]| -> Result<()> {
        let fd = if cff.is_cid() {
            cff.fd_index(data, old)?
        } else {
            0
        };
        let local = usage
            .local
            .get_mut(fd)
            .ok_or(FontError::Invalid("FDSelect index out of range"))?;
        let mut v = Usage {
            global: &mut usage.global,
            local,
            seac,
        };
        if charstring::outline(cff, data, old, &mut NullSink, &mut v, limits).is_err() {
            usage.global.fill(true);
            usage.local[fd].fill(true);
        }
        Ok(())
    };
    let mut components = if cff.is_cid() {
        Vec::new()
    } else {
        vec![false; set.len()]
    };
    for (gid, &keep) in set.iter().enumerate() {
        if keep {
            scan(gid as u16, &mut components)?;
        }
    }
    // Components must also work as independent glyphs, with fresh
    // operand stacks and limits. Each additional glyph runs at most once.
    for (gid, component) in components.into_iter().enumerate() {
        if component && !set[gid] {
            set[gid] = true;
            scan(gid as u16, &mut [])?;
        }
    }
    Ok(usage)
}

/// A Subrs INDEX with unused entries emptied.
fn subset_subrs(data: &[u8], index: &Index, used: &[bool]) -> Result<Vec<u8>> {
    let mut items: Vec<&[u8]> = Vec::with_capacity(index.count as usize);
    for i in 0..index.count {
        items.push(if used.get(i as usize).copied().unwrap_or(false) {
            index.get(data, i)?
        } else {
            &[]
        });
    }
    let mut out = Vec::new();
    write_index(&mut out, &items, false);
    Ok(out)
}

/// One DICT entry: operator and operands.
type Entry = (u16, Vec<f64>);

/// Reads the entries of the DICT at `range`.
fn read_dict(data: &[u8], range: std::ops::Range<usize>) -> Result<Vec<Entry>> {
    let bytes = data.get(range).ok_or(FontError::Truncated)?;
    let mut entries = Vec::new();
    dict::parse(bytes, |op, args| {
        entries.push((op, args.to_vec()));
        Ok(())
    })?;
    Ok(entries)
}

/// Writes DICT entries (operands in their shortest form).
fn write_entries(out: &mut Vec<u8>, entries: &[Entry]) {
    for (op, args) in entries {
        for &a in args {
            write_real(out, a);
        }
        write_op(out, *op);
    }
}

/// Offsets patched into the Top DICT.
#[derive(Clone, Copy, Default)]
struct Offsets {
    charset: usize,
    fd_select: usize,
    char_strings: usize,
    fd_array: usize,
    /// Name-keyed: the Private DICT offset.
    private: usize,
}

/// A Private DICT with its local subroutines, ready to place.
struct PrivatePart {
    /// The DICT bytes, Subrs (if any) pointing just past the DICT.
    dict: Vec<u8>,
    /// The local Subrs INDEX, if any.
    subrs: Option<Vec<u8>>,
}

impl PrivatePart {
    fn new(data: &[u8], private: &Private, used: &[bool]) -> Result<Self> {
        let mut dict = Vec::new();
        if !private.range.is_empty() {
            let entries: Vec<Entry> = read_dict(data, private.range.clone())?
                .into_iter()
                .filter(|(o, _)| *o != op::SUBRS)
                .collect();
            write_entries(&mut dict, &entries);
        }
        let subrs = if private.subrs.count > 0 {
            // Subrs is relative to the DICT start: just past the DICT,
            // whose length includes this 6-byte entry.
            let len = dict.len() + 6;
            write_int5(&mut dict, len as i32);
            write_op(&mut dict, op::SUBRS);
            Some(subset_subrs(data, &private.subrs, used)?)
        } else {
            None
        };
        Ok(Self { dict, subrs })
    }

    fn len(&self) -> usize {
        self.dict.len() + self.subrs.as_ref().map_or(0, Vec::len)
    }
}

/// The parts of the output that do not depend on offsets.
struct Parts {
    cid_out: bool,
    name_index: Vec<u8>,
    string_index: Vec<u8>,
    global_index: Vec<u8>,
    char_string_index: Vec<u8>,
    charset: Vec<u8>,
    fd_select: Option<Vec<u8>>,
    top_entries: Vec<Entry>,
    font_dicts: Vec<Vec<Entry>>,
    privates: Vec<PrivatePart>,
}

/// Writes the subset CFF table.
pub(crate) fn write(cff: &Cff, data: &[u8], plan: &Plan<'_>, usage: &SubrUsage) -> Result<Vec<u8>> {
    if cff.version != 1 {
        return Err(FontError::Unsupported("CFF2 subsetting"));
    }
    let n = plan.order.len();
    if n == 0 || n > usize::from(u16::MAX) {
        return Err(FontError::Invalid("subset glyph count"));
    }
    let parts = build_parts(cff, data, plan, usage)?;
    Ok(assemble(&parts))
}

/// Builds every offset-independent part.
fn build_parts(cff: &Cff, data: &[u8], plan: &Plan<'_>, usage: &SubrUsage) -> Result<Parts> {
    let cid_in = cff.is_cid();
    let cid_out = cid_in || plan.to_cid;
    // Strings: kept whole, plus the ROS strings when converting.
    let mut strings: Vec<&[u8]> = Vec::with_capacity(cff.strings.count as usize + 2);
    for i in 0..cff.strings.count {
        strings.push(cff.strings.get(data, i)?);
    }
    let ros_sids = (cid_out && !cid_in).then(|| {
        let first = usize::from(super::strings::STANDARD_STRING_COUNT) + strings.len();
        strings.push(b"Adobe");
        strings.push(b"Identity");
        (first, first + 1)
    });
    let mut char_strings: Vec<&[u8]> = Vec::with_capacity(plan.order.len());
    for g in plan.order {
        char_strings.push(match g {
            Some(old) => cff.char_strings.get(data, u32::from(*old))?,
            None => EMPTY_GLYPH,
        });
    }
    let privates: Vec<PrivatePart> = if cid_in {
        cff.fd_privates
            .iter()
            .zip(&usage.local)
            .map(|(p, used)| PrivatePart::new(data, p, used))
            .collect::<Result<_>>()?
    } else {
        vec![PrivatePart::new(data, &cff.private, &usage.local[0])?]
    };
    let font_dicts: Vec<Vec<Entry>> = if cid_in {
        let mut dicts = Vec::with_capacity(cff.fd_dicts.len());
        for r in &cff.fd_dicts {
            let entries = read_dict(data, r.clone())?;
            dicts.push(
                entries
                    .into_iter()
                    .filter(|(o, _)| *o != op::PRIVATE)
                    .collect(),
            );
        }
        dicts
    } else if cid_out {
        vec![Vec::new()]
    } else {
        Vec::new()
    };
    let mut name_index = Vec::new();
    let name: &[u8] = if cff.names.count > 0 {
        cff.names.get(data, 0)?
    } else {
        b"Subset"
    };
    write_index(&mut name_index, &[name], false);
    let mut string_index = Vec::new();
    write_index(&mut string_index, &strings, false);
    let mut char_string_index = Vec::new();
    write_index(&mut char_string_index, &char_strings, false);
    Ok(Parts {
        cid_out,
        name_index,
        string_index,
        global_index: subset_subrs(data, &cff.global_subrs, &usage.global)?,
        char_string_index,
        charset: write_charset(cff, data, plan, cid_out)?,
        fd_select: if cid_out {
            Some(write_fd_select(cff, data, plan)?)
        } else {
            None
        },
        top_entries: top_entries(cff, data, plan.order.len(), ros_sids)?,
        font_dicts,
        privates,
    })
}

/// Lays the parts out: header, Name, Top DICT, String and Global Subr
/// INDEXes, charset, `FDSelect`, `CharStrings`, `FDArray`, Private DICTs.
fn assemble(p: &Parts) -> Vec<u8> {
    let top_len = top_dict(p, &Offsets::default()).len();
    let mut top_probe = Vec::new();
    write_index(&mut top_probe, &[&vec![0u8; top_len][..]], false);
    let mut at =
        4 + p.name_index.len() + top_probe.len() + p.string_index.len() + p.global_index.len();
    let mut offsets = Offsets {
        charset: at,
        ..Offsets::default()
    };
    at += p.charset.len();
    if let Some(s) = &p.fd_select {
        offsets.fd_select = at;
        at += s.len();
    }
    offsets.char_strings = at;
    at += p.char_string_index.len();
    let fd_array = if p.cid_out {
        offsets.fd_array = at;
        let probe_len = write_fd_array(p, 0).len();
        Some(write_fd_array(p, at + probe_len))
    } else {
        offsets.private = at;
        None
    };
    let top = top_dict(p, &offsets);
    debug_assert_eq!(top.len(), top_len);
    let mut out = vec![1, 0, 4, 4];
    out.extend_from_slice(&p.name_index);
    write_index(&mut out, &[&top[..]], false);
    out.extend_from_slice(&p.string_index);
    out.extend_from_slice(&p.global_index);
    debug_assert_eq!(out.len(), offsets.charset);
    out.extend_from_slice(&p.charset);
    if let Some(s) = &p.fd_select {
        out.extend_from_slice(s);
    }
    out.extend_from_slice(&p.char_string_index);
    if let Some(f) = &fd_array {
        out.extend_from_slice(f);
    }
    for part in &p.privates {
        out.extend_from_slice(&part.dict);
        if let Some(s) = &part.subrs {
            out.extend_from_slice(s);
        }
    }
    out
}

/// The Top DICT entries to keep, ROS and `CIDCount` first for CID output.
fn top_entries(
    cff: &Cff,
    data: &[u8],
    n: usize,
    ros_sids: Option<(usize, usize)>,
) -> Result<Vec<Entry>> {
    const DROPPED: [u16; 8] = [
        op::CHARSET,
        op::ENCODING,
        op::CHAR_STRINGS,
        op::PRIVATE,
        op::FD_ARRAY,
        op::FD_SELECT,
        op::CID_COUNT,
        op::CHARSTRING_TYPE,
    ];
    let mut entries = Vec::new();
    if let Some((registry, ordering)) = ros_sids {
        entries.push((op::ROS, vec![registry as f64, ordering as f64, 0.0]));
    }
    for (o, args) in read_dict(data, cff.top_dict.clone())? {
        if !DROPPED.contains(&o) {
            entries.push((o, args));
        }
    }
    if let Some(ros_at) = entries.iter().position(|(o, _)| *o == op::ROS) {
        // ROS must come first; CIDCount follows it.
        let ros = entries.remove(ros_at);
        entries.insert(0, ros);
        entries.insert(1, (op::CID_COUNT, vec![n as f64]));
    }
    Ok(entries)
}

/// The Top DICT bytes with `offsets` (all offsets in fixed 5-byte form).
fn top_dict(p: &Parts, offsets: &Offsets) -> Vec<u8> {
    let mut out = Vec::new();
    write_entries(&mut out, &p.top_entries);
    write_int5(&mut out, offsets.charset as i32);
    write_op(&mut out, op::CHARSET);
    write_int5(&mut out, offsets.char_strings as i32);
    write_op(&mut out, op::CHAR_STRINGS);
    if p.cid_out {
        write_int5(&mut out, offsets.fd_array as i32);
        write_op(&mut out, op::FD_ARRAY);
        write_int5(&mut out, offsets.fd_select as i32);
        write_op(&mut out, op::FD_SELECT);
    } else {
        let len = p.privates.first().map_or(0, |part| part.dict.len());
        write_int5(&mut out, len as i32);
        write_int5(&mut out, offsets.private as i32);
        write_op(&mut out, op::PRIVATE);
    }
    out
}

/// The `FDArray` INDEX; Private DICTs are laid out from `first_private`.
fn write_fd_array(p: &Parts, first_private: usize) -> Vec<u8> {
    let mut at = first_private;
    let mut dicts = Vec::with_capacity(p.font_dicts.len());
    for (i, entries) in p.font_dicts.iter().enumerate() {
        let mut d = Vec::new();
        write_entries(&mut d, entries);
        let part = p.privates.get(i);
        write_int5(&mut d, part.map_or(0, |x| x.dict.len()) as i32);
        write_int5(&mut d, at as i32);
        write_op(&mut d, op::PRIVATE);
        at += part.map_or(0, PrivatePart::len);
        dicts.push(d);
    }
    let items: Vec<&[u8]> = dicts.iter().map(Vec::as_slice).collect();
    let mut out = Vec::new();
    write_index(&mut out, &items, false);
    out
}

/// The charset: glyph names for name-keyed output, CID = glyph id for
/// CID-keyed output.
fn write_charset(cff: &Cff, data: &[u8], plan: &Plan<'_>, cid_out: bool) -> Result<Vec<u8>> {
    let n = plan.order.len();
    if cid_out {
        // Format 2 with one range covering glyphs 1..n.
        let mut out = vec![2];
        if n > 1 {
            out.extend_from_slice(&1u16.to_be_bytes());
            out.extend_from_slice(&((n - 2) as u16).to_be_bytes());
        }
        return Ok(out);
    }
    let mut out = Vec::with_capacity(1 + 2 * n);
    out.push(0);
    for (new, g) in plan.order.iter().enumerate().skip(1) {
        // Emptied glyphs keep the name at their (unchanged) position.
        let old = g.unwrap_or(new as u16);
        let sid = cff.glyph_sid(data, old)?.unwrap_or(0);
        out.extend_from_slice(&sid.to_be_bytes());
    }
    Ok(out)
}

/// `FDSelect` format 3 for the new glyph order.
fn write_fd_select(cff: &Cff, data: &[u8], plan: &Plan<'_>) -> Result<Vec<u8>> {
    let mut ranges: Vec<(u16, u8)> = Vec::new();
    for (new, g) in plan.order.iter().enumerate() {
        let fd = if !cff.is_cid() || matches!(cff.fd_select, FdSelect::Single) {
            0
        } else {
            // Emptied glyphs keep the Font DICT of their position.
            cff.fd_index(data, g.unwrap_or(new as u16))?
        };
        let fd = u8::try_from(fd).map_err(|_| FontError::Invalid("FDSelect index out of range"))?;
        if ranges.last().is_none_or(|r| r.1 != fd) {
            ranges.push((new as u16, fd));
        }
    }
    let mut out = vec![3];
    out.extend_from_slice(&(ranges.len() as u16).to_be_bytes());
    for (first, fd) in &ranges {
        out.extend_from_slice(&first.to_be_bytes());
        out.push(*fd);
    }
    out.extend_from_slice(&(plan.order.len() as u16).to_be_bytes());
    Ok(out)
}

struct Budget(usize);
impl Visitor for Budget {
    fn subr(&mut self, _global: bool, _index: u32) {}
    fn operator(&mut self) -> Result<()> {
        self.0 = self
            .0
            .checked_sub(1)
            .ok_or(FontError::LimitExceeded("CFF2 subset operators"))?;
        Ok(())
    }
}

fn operand(out: &mut Vec<u8>, v: f32) -> Result<()> {
    if !(-32768.0..32768.0).contains(&v) {
        return Err(FontError::Unsupported("Type 2 operand range"));
    }
    if v.fract() == 0.0 {
        dict::write_int(out, v as i32);
    } else {
        out.push(255);
        out.extend_from_slice(&((v * 65536.0).round() as i32).to_be_bytes());
    }
    Ok(())
}

fn static_code(path: &crate::OutlineBuilder, width: u16) -> Result<Vec<u8>> {
    use crate::Segment::{Close, CurveTo, LineTo, MoveTo, QuadTo};
    let mut out = Vec::new();
    operand(&mut out, f32::from(width))?;
    let mut pen = (0.0, 0.0);
    for &segment in &path.segments {
        let mut point = |x, y| -> Result<()> {
            operand(&mut out, x - pen.0)?;
            operand(&mut out, y - pen.1)?;
            pen = (x, y);
            Ok(())
        };
        let op = match segment {
            MoveTo(x, y) => {
                point(x, y)?;
                21
            }
            LineTo(x, y) => {
                point(x, y)?;
                5
            }
            CurveTo(a, b, c, d, x, y) => {
                point(a, b)?;
                point(c, d)?;
                point(x, y)?;
                8
            }
            Close => continue,
            QuadTo(..) => return Err(FontError::Invalid("quadratic CFF2 outline")),
        };
        out.push(op);
    }
    out.push(14);
    Ok(out)
}

pub(crate) fn instance(
    font: &crate::Font<'_>,
    order: &[Option<u16>],
    native: bool,
) -> Result<Vec<u8>> {
    let (cff, data) = font.cff().ok_or(FontError::MissingTable(*b"CFF2"))?;
    let mut budget = Budget(8 << 20);
    let mut codes = Vec::with_capacity(order.len());
    let mut path = crate::OutlineBuilder::default();
    let mut bytes = 0usize;
    let mut limits = *font.limits();
    limits.max_charstring_ops = limits.max_charstring_ops.min(8192);
    for &old in order {
        let code = if let Some(id) = old {
            path.segments.clear();
            charstring::outline(cff, data, id, &mut path, &mut budget, &limits)?;
            if native {
                cff.char_strings.get(data, u32::from(id))?.to_vec()
            } else {
                let width = font
                    .advance_width(crate::GlyphId(id))
                    .ok_or(FontError::Invalid("CFF2 advance"))?;
                static_code(&path, width)?
            }
        } else if native {
            Vec::new()
        } else {
            EMPTY_GLYPH.to_vec()
        };
        bytes = bytes
            .checked_add(code.len())
            .filter(|&n| n <= 64 << 20)
            .ok_or(FontError::LimitExceeded("CFF2 subset bytes"))?;
        codes.push(code);
    }
    let refs: Vec<_> = codes.iter().map(Vec::as_slice).collect();
    let mut char_string_index = Vec::new();
    write_index(&mut char_string_index, &refs, native);
    if native {
        let start = cff.char_strings.wide_start()?;
        let end = cff.char_strings.end;
        let mut out = data.to_vec();
        remap_fds(cff, data, order, &mut out, start..end)?;
        let range = out.get_mut(start..end).ok_or(FontError::Truncated)?;
        range.fill(0);
        range
            .get_mut(..char_string_index.len())
            .ok_or(FontError::Invalid("CFF2 INDEX size"))?
            .copy_from_slice(&char_string_index);
        if end == data.len() {
            out.truncate(start + char_string_index.len());
        }
        return Ok(out);
    }
    let mut name_index = Vec::new();
    write_index(&mut name_index, &[b"Subset"], false);
    let mut string_index = Vec::new();
    write_index(
        &mut string_index,
        &[b"Adobe", b"Identity", b"Subset-Regular"],
        false,
    );
    let mut charset = vec![0];
    for id in 1..order.len() {
        charset.extend_from_slice(&(id as u16).to_be_bytes());
    }
    let h = font.head();
    let scale = 1.0 / f64::from(h.units_per_em);
    Ok(assemble(&Parts {
        cid_out: true,
        name_index,
        string_index,
        global_index: vec![0, 0],
        char_string_index,
        charset,
        fd_select: Some(vec![0; order.len() + 1]),
        top_entries: vec![
            (op::ROS, vec![391., 392., 0.]),
            (op::CID_COUNT, vec![order.len() as f64]),
            (op::FONT_MATRIX, vec![scale, 0., 0., scale, 0., 0.]),
            (
                op::FONT_BBOX,
                vec![
                    h.x_min.into(),
                    h.y_min.into(),
                    h.x_max.into(),
                    h.y_max.into(),
                ],
            ),
        ],
        font_dicts: vec![vec![(1238, vec![393.])]],
        privates: vec![PrivatePart {
            dict: vec![139, 20],
            subrs: None,
        }],
    }))
}

fn ranges_overlap(a: &std::ops::Range<usize>, b: &std::ops::Range<usize>) -> bool {
    !a.is_empty() && !b.is_empty() && a.start < b.end && b.start < a.end
}

/// Checks that `target` does not overlap any CFF2 structure outside itself.
fn check_cff2_non_overlap(
    cff: &Cff,
    target: &std::ops::Range<usize>,
    strings: Option<&std::ops::Range<usize>>,
    msg: &'static str,
) -> Result<()> {
    let fixed = 0..cff.global_subrs.end;
    if ranges_overlap(target, &fixed) || ranges_overlap(target, &cff.fd_array_range) {
        return Err(FontError::Invalid(msg));
    }
    if let Some(s) = strings
        && ranges_overlap(target, s)
    {
        return Err(FontError::Invalid(msg));
    }
    if let Some(vs) = &cff.vstore_range
        && ranges_overlap(target, vs)
    {
        return Err(FontError::Invalid(msg));
    }
    for p in &cff.fd_privates {
        if ranges_overlap(target, &p.range) || ranges_overlap(target, &(p.subrs.start..p.subrs.end))
        {
            return Err(FontError::Invalid(msg));
        }
    }
    Ok(())
}

/// Old IDs are monotonically increasing. Empty slots in a sparse subset
/// retain the corresponding original FD, so no new ranges are necessary.
fn remap_fds(
    cff: &Cff,
    data: &[u8],
    order: &[Option<u16>],
    out: &mut [u8],
    strings: std::ops::Range<usize>,
) -> Result<()> {
    check_cff2_non_overlap(cff, &strings, None, "overlapping CharStrings")?;
    let (at, capacity, wide) = match cff.fd_select {
        FdSelect::Single => return Ok(()),
        FdSelect::Format0(at) => (at, 1 + cff.char_strings.count as usize, false),
        FdSelect::Format3 { at, count } => (at, 5 + 3 * count, false),
        FdSelect::Format4 { at, count } => (at, 9 + 6 * count, true),
    };
    let end = at.checked_add(capacity).ok_or(FontError::Truncated)?;
    check_cff2_non_overlap(cff, &(at..end), Some(&strings), "overlapping FDSelect")?;
    let mut encoded = Vec::new();
    let validate_fd = |new: usize, old: Option<u16>| -> Result<usize> {
        let gid = match old {
            Some(g) => g,
            None => {
                u16::try_from(new).map_err(|_| FontError::Invalid("glyph index out of range"))?
            }
        };
        let fd = cff.fd_index(data, gid)?;
        if fd >= cff.fd_privates.len() {
            return Err(FontError::Invalid("FDSelect index out of range"));
        }
        Ok(fd)
    };
    if matches!(cff.fd_select, FdSelect::Format0(_)) {
        encoded.push(0);
        for (new, &old) in order.iter().enumerate() {
            let fd = validate_fd(new, old)?;
            encoded.push(
                u8::try_from(fd).map_err(|_| FontError::Invalid("FDSelect index out of range"))?,
            );
        }
    } else {
        let mut ranges = Vec::new();
        for (new, &old) in order.iter().enumerate() {
            let fd = validate_fd(new, old)?;
            if ranges.last().is_none_or(|&(_, prev)| prev != fd) {
                ranges.push((new, fd));
            }
        }
        let number = |out: &mut Vec<u8>, v: usize| -> Result<()> {
            if wide {
                let n =
                    u32::try_from(v).map_err(|_| FontError::Invalid("FDSelect range overflow"))?;
                out.extend(n.to_be_bytes());
            } else {
                let n =
                    u16::try_from(v).map_err(|_| FontError::Invalid("FDSelect range overflow"))?;
                out.extend(n.to_be_bytes());
            }
            Ok(())
        };
        encoded.push(if wide { 4 } else { 3 });
        number(&mut encoded, ranges.len())?;
        for (id, fd) in ranges {
            number(&mut encoded, id)?;
            if wide {
                let n = u16::try_from(fd)
                    .map_err(|_| FontError::Invalid("FDSelect index out of range"))?;
                encoded.extend(n.to_be_bytes());
            } else {
                let n = u8::try_from(fd)
                    .map_err(|_| FontError::Invalid("FDSelect index out of range"))?;
                encoded.push(n);
            }
        }
        number(&mut encoded, order.len())?;
    }
    let dst = out.get_mut(at..end).ok_or(FontError::Truncated)?;
    dst.fill(0);
    dst.get_mut(..encoded.len())
        .ok_or(FontError::Invalid("FDSelect size"))?
        .copy_from_slice(&encoded);
    Ok(())
}
