//! WOFF 2.0 (W3C Recommendation, "WOFF File Format 2.0"): a compact table
//! directory, one Brotli stream holding every table, and the `glyf`/`loca`
//! and `hmtx` transforms. Decoding rebuilds an ordinary sfnt for one font.

use crate::brotli;
use crate::container::sfnt;
use crate::error::{FontError, Result};
use crate::limits::Limits;
use crate::reader::{Cursor, u16_at};
use crate::tables::glyf::{
    ARG_WORDS, HAVE_INSTRUCTIONS, HAVE_SCALE, HAVE_TWO_BY_TWO, HAVE_XY_SCALE, MORE_COMPONENTS,
    ON_CURVE, REPEAT, X_SAME_OR_POSITIVE, X_SHORT, Y_SAME_OR_POSITIVE, Y_SHORT,
};
use crate::tag::Tag;

/// `wOF2`.
pub(crate) const SIGNATURE: u32 = u32::from_be_bytes(*b"wOF2");
/// Size of the WOFF2 header.
const HEADER_SIZE: usize = 48;
/// Simple glyph flag: contours may overlap.
const OVERLAP_SIMPLE: u8 = 0x40;

/// Tags of the known-table index in directory flags (section 4.1).
const KNOWN_TAGS: [&[u8; 4]; 63] = [
    b"cmap", b"head", b"hhea", b"hmtx", b"maxp", b"name", b"OS/2", b"post", b"cvt ", b"fpgm",
    b"glyf", b"loca", b"prep", b"CFF ", b"VORG", b"EBDT", b"EBLC", b"gasp", b"hdmx", b"kern",
    b"LTSH", b"PCLT", b"VDMX", b"vhea", b"vmtx", b"BASE", b"GDEF", b"GPOS", b"GSUB", b"EBSC",
    b"JSTF", b"MATH", b"CBDT", b"CBLC", b"COLR", b"CPAL", b"SVG ", b"sbix", b"acnt", b"avar",
    b"bdat", b"bloc", b"bsln", b"cvar", b"fdsc", b"feat", b"fmtx", b"fvar", b"gvar", b"hsty",
    b"just", b"lcar", b"mort", b"morx", b"opbd", b"prop", b"trak", b"Zapf", b"Silf", b"Glat",
    b"Gloc", b"Feat", b"Sill",
];

/// One table directory entry.
#[derive(Clone, Copy, Debug)]
struct Entry {
    tag: Tag,
    /// The table is stored transformed (`glyf`/`loca` version 0, `hmtx`
    /// version 1).
    transformed: bool,
    orig_length: usize,
    /// Offset and length within the decompressed stream.
    offset: usize,
    length: usize,
}

/// One font of the file: its sfnt version and table entry indices.
struct FontEntry {
    flavor: u32,
    tables: Vec<usize>,
}

/// The parsed directory of a WOFF2 file.
struct Directory {
    entries: Vec<Entry>,
    fonts: Vec<FontEntry>,
    /// Range of the Brotli stream in the file.
    compressed: std::ops::Range<usize>,
    /// Length of the decompressed stream.
    stream_length: usize,
}

/// `UIntBase128` (section 3.1).
fn read_base128(c: &mut Cursor<'_>) -> Result<u32> {
    let mut value = 0u32;
    for i in 0..5 {
        let b = c.u8()?;
        if i == 0 && b == 0x80 {
            return Err(FontError::Invalid("WOFF2 UIntBase128 leading zero"));
        }
        if value & 0xFE00_0000 != 0 {
            return Err(FontError::Invalid("WOFF2 UIntBase128 overflow"));
        }
        value = (value << 7) | u32::from(b & 0x7F);
        if b & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(FontError::Invalid("WOFF2 UIntBase128 too long"))
}

/// `255UInt16` (section 3.2).
fn read_255_u16(c: &mut Cursor<'_>) -> Result<u16> {
    const LOWEST_U_CODE: u16 = 253;
    Ok(match c.u8()? {
        253 => c.u16()?,
        254 => 2 * LOWEST_U_CODE + u16::from(c.u8()?),
        255 => LOWEST_U_CODE + u16::from(c.u8()?),
        b => u16::from(b),
    })
}

/// Parses the header, table directory and collection directory.
fn parse_directory(data: &[u8], limits: &Limits) -> Result<Directory> {
    let mut c = Cursor::at(data, 0);
    if c.u32()? != SIGNATURE {
        return Err(FontError::UnknownFormat);
    }
    let flavor = c.u32()?;
    let _length = c.u32()?;
    let num_tables = usize::from(c.u16()?);
    if num_tables == 0 || num_tables > limits.max_tables {
        return Err(FontError::LimitExceeded("table count"));
    }
    let _reserved = c.u16()?;
    let total_sfnt_size = c.u32()? as usize;
    if total_sfnt_size > limits.max_decompressed_bytes {
        return Err(FontError::LimitExceeded("decompressed size"));
    }
    let total_compressed = c.u32()? as usize;
    let mut c = Cursor::at(data, HEADER_SIZE);
    let mut entries = Vec::with_capacity(num_tables);
    let mut stream_length = 0usize;
    for _ in 0..num_tables {
        let entry = read_entry(&mut c, stream_length)?;
        stream_length = stream_length
            .checked_add(entry.length)
            .filter(|&n| n <= limits.max_decompressed_bytes)
            .ok_or(FontError::LimitExceeded("decompressed size"))?;
        entries.push(entry);
    }
    let fonts = if flavor == sfnt::TAG_TTC {
        parse_collection(&mut c, num_tables, limits)?
    } else {
        vec![FontEntry {
            flavor,
            tables: (0..num_tables).collect(),
        }]
    };
    let start = c.position();
    let end = start
        .checked_add(total_compressed)
        .filter(|&e| e <= data.len())
        .ok_or(FontError::Truncated)?;
    Ok(Directory {
        entries,
        fonts,
        compressed: start..end,
        stream_length,
    })
}

/// One table directory entry, whose data starts at `offset` in the
/// decompressed stream.
fn read_entry(c: &mut Cursor<'_>, offset: usize) -> Result<Entry> {
    let flags = c.u8()?;
    let tag = match flags & 0x3F {
        63 => Tag::from_u32(c.u32()?),
        k => Tag::new(KNOWN_TAGS[usize::from(k)]),
    };
    let version = flags >> 6;
    let is_glyf_loca = tag == Tag::new(b"glyf") || tag == Tag::new(b"loca");
    let transformed = if is_glyf_loca {
        match version {
            0 => true,
            3 => false,
            _ => return Err(FontError::Unsupported("WOFF2 glyf transform")),
        }
    } else if version == 0 {
        false
    } else if tag == Tag::new(b"hmtx") && version == 1 {
        true
    } else {
        return Err(FontError::Unsupported("WOFF2 table transform"));
    };
    let orig_length = read_base128(c)? as usize;
    let length = if transformed {
        read_base128(c)? as usize
    } else {
        orig_length
    };
    if tag == Tag::new(b"loca") && transformed && length != 0 {
        return Err(FontError::Invalid("WOFF2 transformed loca has data"));
    }
    Ok(Entry {
        tag,
        transformed,
        orig_length,
        offset,
        length,
    })
}

/// The collection directory (section 4.2).
fn parse_collection(
    c: &mut Cursor<'_>,
    num_tables: usize,
    limits: &Limits,
) -> Result<Vec<FontEntry>> {
    let _version = c.u32()?;
    let num_fonts = usize::from(read_255_u16(c)?);
    if num_fonts == 0 || num_fonts > limits.max_collection_fonts {
        return Err(FontError::LimitExceeded("collection font count"));
    }
    let mut fonts = Vec::with_capacity(num_fonts);
    for _ in 0..num_fonts {
        let count = usize::from(read_255_u16(c)?);
        if count > limits.max_tables {
            return Err(FontError::LimitExceeded("table count"));
        }
        let flavor = c.u32()?;
        let mut tables = Vec::with_capacity(count);
        for _ in 0..count {
            let i = usize::from(read_255_u16(c)?);
            if i >= num_tables {
                return Err(FontError::Invalid("WOFF2 collection table index"));
            }
            tables.push(i);
        }
        fonts.push(FontEntry { flavor, tables });
    }
    Ok(fonts)
}

/// Number of fonts in a WOFF2 file.
pub(crate) fn font_count(data: &[u8], limits: &Limits) -> Result<usize> {
    Ok(parse_directory(data, limits)?.fonts.len())
}

/// Decodes font `index` of a WOFF2 file into a standalone sfnt.
pub(crate) fn decode(data: &[u8], index: usize, limits: &Limits) -> Result<Vec<u8>> {
    let dir = parse_directory(data, limits)?;
    let font = dir
        .fonts
        .get(index)
        .ok_or(FontError::Invalid("font index out of range"))?;
    if !sfnt::is_sfnt_version(font.flavor) {
        return Err(FontError::Unsupported("WOFF2 flavor"));
    }
    let stream = brotli::decompress(&data[dir.compressed.clone()], dir.stream_length)?;
    if stream.len() != dir.stream_length {
        return Err(FontError::Invalid("WOFF2 stream length"));
    }
    let entries: Vec<Entry> = font.tables.iter().map(|&i| dir.entries[i]).collect();
    let mut tables = rebuild_tables(&stream, &entries, limits)?;
    sfnt::write_sfnt(font.flavor, &mut tables)
}

/// The sfnt tables of one font, transforms reversed.
fn rebuild_tables(
    stream: &[u8],
    entries: &[Entry],
    limits: &Limits,
) -> Result<Vec<(Tag, Vec<u8>)>> {
    let raw = |e: &Entry| &stream[e.offset..e.offset + e.length];
    let find = |tag: &[u8; 4]| entries.iter().find(|e| e.tag == Tag::new(tag));
    let mut tables: Vec<(Tag, Vec<u8>)> = Vec::with_capacity(entries.len());
    let mut x_mins = None;
    if let Some(glyf) = find(b"glyf").filter(|e| e.transformed) {
        let loca = find(b"loca").ok_or(FontError::Invalid("WOFF2 glyf without loca"))?;
        if !loca.transformed {
            return Err(FontError::Invalid("WOFF2 glyf and loca transforms differ"));
        }
        let rebuilt = rebuild_glyf(raw(glyf), limits)?;
        if rebuilt.loca.len() != loca.orig_length {
            return Err(FontError::Invalid("WOFF2 loca length"));
        }
        tables.push((Tag::new(b"glyf"), rebuilt.glyf));
        tables.push((Tag::new(b"loca"), rebuilt.loca));
        x_mins = Some(rebuilt.x_mins);
    } else if find(b"loca").is_some_and(|e| e.transformed) {
        return Err(FontError::Invalid("WOFF2 glyf and loca transforms differ"));
    }
    for e in entries {
        if e.transformed && (e.tag == Tag::new(b"glyf") || e.tag == Tag::new(b"loca")) {
            continue;
        }
        if tables.iter().any(|t| t.0 == e.tag) {
            return Err(FontError::Invalid("WOFF2 duplicate table"));
        }
        let bytes = if e.transformed {
            // Only `hmtx` is transformed here.
            let x_mins = x_mins.as_deref().ok_or(FontError::Invalid(
                "WOFF2 hmtx transform without glyf transform",
            ))?;
            let hhea = find(b"hhea").ok_or(FontError::Invalid("WOFF2 hmtx without hhea"))?;
            let num_h_metrics = usize::from(u16_at(raw(hhea), 34)?);
            rebuild_hmtx(raw(e), num_h_metrics, x_mins)?
        } else {
            raw(e).to_vec()
        };
        tables.push((e.tag, bytes));
    }
    Ok(tables)
}

/// Output of the `glyf` transform reversal.
struct Rebuilt {
    glyf: Vec<u8>,
    loca: Vec<u8>,
    /// Each glyph's `xMin` (0 for empty glyphs), for the `hmtx` transform.
    x_mins: Vec<i16>,
}

/// The sub-streams of a transformed `glyf` table (section 5.1).
struct Streams<'a> {
    n_contours: Cursor<'a>,
    n_points: Cursor<'a>,
    flags: Cursor<'a>,
    glyphs: Cursor<'a>,
    composites: Cursor<'a>,
    bbox_bitmap: &'a [u8],
    bboxes: Cursor<'a>,
    instructions: Cursor<'a>,
    overlap_bitmap: Option<&'a [u8]>,
}

/// Whether bit `i` (most significant first) of `bitmap` is set.
fn bit(bitmap: &[u8], i: usize) -> bool {
    bitmap
        .get(i >> 3)
        .is_some_and(|b| b & (0x80 >> (i & 7)) != 0)
}

/// Splits a transformed `glyf` table into its header values and streams:
/// (glyph count, long `loca`, streams).
fn split_streams(data: &[u8]) -> Result<(usize, bool, Streams<'_>)> {
    let mut c = Cursor::at(data, 0);
    let _reserved = c.u16()?;
    let options = c.u16()?;
    let num_glyphs = usize::from(c.u16()?);
    let long_loca = match c.u16()? {
        0 => false,
        1 => true,
        _ => return Err(FontError::Invalid("WOFF2 index format")),
    };
    let mut sizes = [0usize; 7];
    for s in &mut sizes {
        *s = c.u32()? as usize;
    }
    let mut at = c.position();
    let mut take = |len: usize| -> Result<&[u8]> {
        let end = at
            .checked_add(len)
            .filter(|&e| e <= data.len())
            .ok_or(FontError::Truncated)?;
        let s = &data[at..end];
        at = end;
        Ok(s)
    };
    let n_contours = take(sizes[0])?;
    let n_points = take(sizes[1])?;
    let flags = take(sizes[2])?;
    let glyphs = take(sizes[3])?;
    let composites = take(sizes[4])?;
    let bbox = take(sizes[5])?;
    let instructions = take(sizes[6])?;
    let overlap_bitmap = if options & 1 != 0 {
        Some(take(num_glyphs.div_ceil(8))?)
    } else {
        None
    };
    let bitmap_len = 4 * num_glyphs.div_ceil(32);
    if bbox.len() < bitmap_len {
        return Err(FontError::Truncated);
    }
    let streams = Streams {
        n_contours: Cursor::at(n_contours, 0),
        n_points: Cursor::at(n_points, 0),
        flags: Cursor::at(flags, 0),
        glyphs: Cursor::at(glyphs, 0),
        composites: Cursor::at(composites, 0),
        bbox_bitmap: &bbox[..bitmap_len],
        bboxes: Cursor::at(&bbox[bitmap_len..], 0),
        instructions: Cursor::at(instructions, 0),
        overlap_bitmap,
    };
    Ok((num_glyphs, long_loca, streams))
}

/// Reverses the `glyf`/`loca` transform.
fn rebuild_glyf(data: &[u8], limits: &Limits) -> Result<Rebuilt> {
    let (num_glyphs, long_loca, mut s) = split_streams(data)?;
    let mut out = Rebuilt {
        glyf: Vec::new(),
        loca: Vec::with_capacity((num_glyphs + 1) * if long_loca { 4 } else { 2 }),
        x_mins: Vec::with_capacity(num_glyphs),
    };
    let mut scratch = Scratch::default();
    for g in 0..num_glyphs {
        push_offset(&mut out.loca, out.glyf.len(), long_loca)?;
        let x_min = rebuild_glyph(&mut s, g, &mut out.glyf, &mut scratch)?;
        out.x_mins.push(x_min);
        out.glyf.resize(out.glyf.len().next_multiple_of(4), 0);
        if out.glyf.len() > limits.max_decompressed_bytes {
            return Err(FontError::LimitExceeded("decompressed size"));
        }
    }
    push_offset(&mut out.loca, out.glyf.len(), long_loca)?;
    Ok(out)
}

/// Appends one `loca` entry.
fn push_offset(loca: &mut Vec<u8>, offset: usize, long: bool) -> Result<()> {
    if long {
        let v = u32::try_from(offset).map_err(|_| FontError::Invalid("WOFF2 glyf too large"))?;
        loca.extend_from_slice(&v.to_be_bytes());
    } else {
        let v = u16::try_from(offset / 2)
            .map_err(|_| FontError::Invalid("WOFF2 glyf too large for short loca"))?;
        loca.extend_from_slice(&v.to_be_bytes());
    }
    Ok(())
}

/// Reusable buffers for simple glyphs.
#[derive(Default)]
struct Scratch {
    end_points: Vec<u16>,
    points: Vec<(i32, i32, bool)>,
    flags: Vec<u8>,
    xs: Vec<u8>,
    ys: Vec<u8>,
}

/// Rebuilds glyph `g` into `glyf`; returns its `xMin`.
fn rebuild_glyph(
    s: &mut Streams<'_>,
    g: usize,
    glyf: &mut Vec<u8>,
    scratch: &mut Scratch,
) -> Result<i16> {
    let contours = s.n_contours.i16()?;
    let has_bbox = bit(s.bbox_bitmap, g);
    if contours == 0 {
        if has_bbox {
            return Err(FontError::Invalid("WOFF2 bbox for empty glyph"));
        }
        return Ok(0);
    }
    if contours > 0 {
        return rebuild_simple(s, g, contours as u16, has_bbox, glyf, scratch);
    }
    if contours != -1 || !has_bbox {
        return Err(FontError::Invalid("WOFF2 composite glyph"));
    }
    let bbox = read_bbox(&mut s.bboxes)?;
    glyf.extend_from_slice(&contours.to_be_bytes());
    for v in bbox {
        glyf.extend_from_slice(&v.to_be_bytes());
    }
    if copy_components(&mut s.composites, glyf)? {
        let len = read_255_u16(&mut s.glyphs)?;
        glyf.extend_from_slice(&len.to_be_bytes());
        glyf.extend_from_slice(s.instructions.bytes(usize::from(len))?);
    }
    Ok(bbox[0])
}

/// Reads an explicit bounding box.
fn read_bbox(c: &mut Cursor<'_>) -> Result<[i16; 4]> {
    Ok([c.i16()?, c.i16()?, c.i16()?, c.i16()?])
}

/// Copies the components of a composite glyph; returns whether
/// instructions follow.
fn copy_components(c: &mut Cursor<'_>, glyf: &mut Vec<u8>) -> Result<bool> {
    let data = c.data();
    let mut instructions = false;
    // Each component consumes at least six bytes, so the loop ends with
    // the stream.
    loop {
        let start = c.position();
        let flags = c.u16()?;
        let _glyph = c.u16()?;
        let mut len = if flags & ARG_WORDS != 0 { 4 } else { 2 };
        if flags & HAVE_SCALE != 0 {
            len += 2;
        } else if flags & HAVE_XY_SCALE != 0 {
            len += 4;
        } else if flags & HAVE_TWO_BY_TWO != 0 {
            len += 8;
        }
        c.bytes(len)?;
        instructions |= flags & HAVE_INSTRUCTIONS != 0;
        glyf.extend_from_slice(&data[start..c.position()]);
        if flags & MORE_COMPONENTS == 0 {
            return Ok(instructions);
        }
    }
}

/// Decodes one point's triplet-encoded deltas (section 5.2) from the low
/// seven bits of its flag byte, reading data bytes from `c`.
fn triplet(flag: u8, c: &mut Cursor<'_>) -> Result<(i32, i32)> {
    let sign = |bit: u8, v: i32| if bit & 1 != 0 { v } else { -v };
    let f = i32::from(flag);
    Ok(match flag {
        0..=9 => (0, sign(flag, ((f & 0xE) << 7) + i32::from(c.u8()?))),
        10..=19 => (sign(flag, (((f - 10) & 0xE) << 7) + i32::from(c.u8()?)), 0),
        20..=83 => {
            let b0 = f - 20;
            let b1 = i32::from(c.u8()?);
            (
                sign(flag, 1 + (b0 & 0x30) + (b1 >> 4)),
                sign(flag >> 1, 1 + ((b0 & 0x0C) << 2) + (b1 & 0x0F)),
            )
        }
        84..=119 => {
            let b0 = f - 84;
            let x = i32::from(c.u8()?);
            let y = i32::from(c.u8()?);
            (
                sign(flag, 1 + ((b0 / 12) << 8) + x),
                sign(flag >> 1, 1 + (((b0 % 12) >> 2) << 8) + y),
            )
        }
        120..=123 => {
            let b = c.bytes(3)?;
            let (b0, b1, b2) = (i32::from(b[0]), i32::from(b[1]), i32::from(b[2]));
            (
                sign(flag, (b0 << 4) + (b1 >> 4)),
                sign(flag >> 1, ((b1 & 0x0F) << 8) + b2),
            )
        }
        _ => {
            let b = c.bytes(4)?;
            (
                sign(flag, (i32::from(b[0]) << 8) + i32::from(b[1])),
                sign(flag >> 1, (i32::from(b[2]) << 8) + i32::from(b[3])),
            )
        }
    })
}

/// Rebuilds a simple glyph with `contours` contours; returns its `xMin`.
fn rebuild_simple(
    s: &mut Streams<'_>,
    g: usize,
    contours: u16,
    has_bbox: bool,
    glyf: &mut Vec<u8>,
    t: &mut Scratch,
) -> Result<i16> {
    t.end_points.clear();
    t.points.clear();
    let mut total = 0u32;
    for _ in 0..contours {
        total += u32::from(read_255_u16(&mut s.n_points)?);
        if total == 0 || total > 0x1_0000 {
            return Err(FontError::Invalid("WOFF2 point count"));
        }
        t.end_points.push((total - 1) as u16);
    }
    let (mut x, mut y) = (0i32, 0i32);
    for _ in 0..total {
        let flag = s.flags.u8()?;
        let (dx, dy) = triplet(flag & 0x7F, &mut s.glyphs)?;
        x += dx;
        y += dy;
        t.points.push((x, y, flag & 0x80 == 0));
    }
    let instruction_len = read_255_u16(&mut s.glyphs)?;
    let bbox = if has_bbox {
        read_bbox(&mut s.bboxes)?
    } else {
        computed_bbox(&t.points)?
    };
    glyf.extend_from_slice(&(contours as i16).to_be_bytes());
    for v in bbox {
        glyf.extend_from_slice(&v.to_be_bytes());
    }
    for e in &t.end_points {
        glyf.extend_from_slice(&e.to_be_bytes());
    }
    glyf.extend_from_slice(&instruction_len.to_be_bytes());
    glyf.extend_from_slice(s.instructions.bytes(usize::from(instruction_len))?);
    let overlap = s.overlap_bitmap.is_some_and(|b| bit(b, g));
    encode_points(t, overlap)?;
    glyf.extend_from_slice(&t.flags);
    glyf.extend_from_slice(&t.xs);
    glyf.extend_from_slice(&t.ys);
    Ok(bbox[0])
}

/// The box of `points`, which must fit `i16`.
fn computed_bbox(points: &[(i32, i32, bool)]) -> Result<[i16; 4]> {
    let mut b = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
    for &(x, y, _) in points {
        b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
    }
    let to = |v: i32| i16::try_from(v).map_err(|_| FontError::Invalid("WOFF2 coordinate range"));
    Ok([to(b[0])?, to(b[1])?, to(b[2])?, to(b[3])?])
}

/// Encodes the absolute points in `t.points` as `glyf` flags and
/// coordinate deltas.
fn encode_points(t: &mut Scratch, overlap: bool) -> Result<()> {
    t.flags.clear();
    t.xs.clear();
    t.ys.clear();
    let (mut px, mut py) = (0i32, 0i32);
    let mut last_flag = None;
    // Index of the flag byte that the current run repeats.
    let mut run_at = 0usize;
    for (i, &(x, y, on)) in t.points.iter().enumerate() {
        let mut flag = if on { ON_CURVE } else { 0 };
        if i == 0 && overlap {
            flag |= OVERLAP_SIMPLE;
        }
        flag |= encode_delta(x - px, X_SHORT, X_SAME_OR_POSITIVE, &mut t.xs)?;
        flag |= encode_delta(y - py, Y_SHORT, Y_SAME_OR_POSITIVE, &mut t.ys)?;
        (px, py) = (x, y);
        let single = t.flags.len() == run_at + 1;
        if last_flag == Some(flag) && single {
            t.flags[run_at] |= REPEAT;
            t.flags.push(1);
        } else if last_flag == Some(flag) && t.flags[run_at + 1] < 255 {
            t.flags[run_at + 1] += 1;
        } else {
            run_at = t.flags.len();
            t.flags.push(flag);
        }
        last_flag = Some(flag);
    }
    Ok(())
}

/// Appends one coordinate delta in the shortest form; returns its flags.
fn encode_delta(d: i32, short: u8, same_or_positive: u8, out: &mut Vec<u8>) -> Result<u8> {
    if d == 0 {
        return Ok(same_or_positive);
    }
    if (-255..=255).contains(&d) {
        out.push(d.unsigned_abs() as u8);
        return Ok(short | if d > 0 { same_or_positive } else { 0 });
    }
    let v = i16::try_from(d).map_err(|_| FontError::Invalid("WOFF2 coordinate range"))?;
    out.extend_from_slice(&v.to_be_bytes());
    Ok(0)
}

/// Reverses the `hmtx` transform (section 5.4).
fn rebuild_hmtx(data: &[u8], num_h_metrics: usize, x_mins: &[i16]) -> Result<Vec<u8>> {
    let num_glyphs = x_mins.len();
    if num_h_metrics == 0 || num_h_metrics > num_glyphs {
        return Err(FontError::Invalid("WOFF2 hmtx metrics count"));
    }
    let mut c = Cursor::at(data, 0);
    let flags = c.u8()?;
    if !(1..=3).contains(&flags) {
        return Err(FontError::Invalid("WOFF2 hmtx flags"));
    }
    let advances = c.bytes(2 * num_h_metrics)?;
    let mut out = Vec::with_capacity(4 * num_h_metrics + 2 * (num_glyphs - num_h_metrics));
    for (i, &x_min) in x_mins.iter().enumerate().take(num_h_metrics) {
        let lsb = if flags & 1 == 0 { c.i16()? } else { x_min };
        out.extend_from_slice(&advances[2 * i..2 * i + 2]);
        out.extend_from_slice(&lsb.to_be_bytes());
    }
    for &x_min in &x_mins[num_h_metrics..] {
        let lsb = if flags & 2 == 0 { c.i16()? } else { x_min };
        out.extend_from_slice(&lsb.to_be_bytes());
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn variable_length_integers() {
        let mut c = Cursor::at(&[0x3F, 0x81, 0x00, 0x8F, 0xFF, 0xFF, 0xFF, 0x7F], 0);
        assert_eq!(read_base128(&mut c), Ok(63));
        assert_eq!(read_base128(&mut c), Ok(128));
        assert_eq!(read_base128(&mut c), Ok(u32::MAX));
        assert!(read_base128(&mut Cursor::at(&[0x80, 0x01], 0)).is_err());
        assert!(read_base128(&mut Cursor::at(&[0x90, 0x80, 0x80, 0x80, 0x00], 0)).is_err());
        let mut c = Cursor::at(&[252, 255, 0, 254, 3, 253, 0x12, 0x34], 0);
        assert_eq!(read_255_u16(&mut c), Ok(252));
        assert_eq!(read_255_u16(&mut c), Ok(253));
        assert_eq!(read_255_u16(&mut c), Ok(509));
        assert_eq!(read_255_u16(&mut c), Ok(0x1234));
    }

    #[test]
    fn triplets_follow_the_table() {
        assert_eq!(triplet(0, &mut Cursor::at(&[5], 0)), Ok((0, -5)));
        assert_eq!(triplet(11, &mut Cursor::at(&[7], 0)), Ok((7, 0)));
        assert_eq!(triplet(21, &mut Cursor::at(&[0x23], 0)), Ok((3, -4)));
        assert_eq!(
            triplet(127, &mut Cursor::at(&[1, 0, 0, 2], 0)),
            Ok((256, 2))
        );
    }

    #[test]
    fn point_encoding_round_trips() {
        let mut t = Scratch {
            points: (0..600)
                .map(|i| (i % 7 * 300 - 900, i / 3, i % 5 != 0))
                .collect(),
            ..Scratch::default()
        };
        t.points.extend(std::iter::repeat_n((5, 5, true), 300));
        encode_points(&mut t, true).unwrap();
        // Decode with the glyf reader's rules.
        let (mut fi, mut xi, mut yi) = (0usize, 0usize, 0usize);
        let (mut x, mut y) = (0i32, 0i32);
        let mut repeat = 0u8;
        let mut flag = 0u8;
        for (n, &(ex, ey, on)) in t.points.iter().enumerate() {
            if repeat > 0 {
                repeat -= 1;
            } else {
                flag = t.flags[fi];
                fi += 1;
                if flag & REPEAT != 0 {
                    repeat = t.flags[fi];
                    fi += 1;
                }
            }
            assert_eq!(n == 0, flag & OVERLAP_SIMPLE != 0);
            let read = |short: u8, same: u8, data: &[u8], at: &mut usize| -> i32 {
                if flag & short != 0 {
                    let v = i32::from(data[*at]);
                    *at += 1;
                    if flag & same != 0 { v } else { -v }
                } else if flag & same != 0 {
                    0
                } else {
                    let v = i16::from_be_bytes([data[*at], data[*at + 1]]);
                    *at += 2;
                    i32::from(v)
                }
            };
            x += read(X_SHORT, X_SAME_OR_POSITIVE, &t.xs, &mut xi);
            y += read(Y_SHORT, Y_SAME_OR_POSITIVE, &t.ys, &mut yi);
            assert_eq!((x, y, flag & ON_CURVE != 0), (ex, ey, on));
        }
        assert_eq!((fi, xi, yi), (t.flags.len(), t.xs.len(), t.ys.len()));
    }

    #[test]
    fn known_tags_are_unique() {
        for (i, a) in KNOWN_TAGS.iter().enumerate() {
            assert!(!KNOWN_TAGS[i + 1..].contains(a));
        }
    }
}
