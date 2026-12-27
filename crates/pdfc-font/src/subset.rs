//! Font subsetting for embedding: TrueType (`glyf`) fonts become a small
//! sfnt suitable for a PDF `FontFile2` stream, CFF fonts become a bare
//! `CFF ` table (`FontFile3`, `Type1C` or `CIDFontType0C`) or an OpenType
//! font wrapping it.

use crate::cff;
use crate::container::sfnt;
use crate::error::{FontError, Result};
use crate::font::{Font, GlyphId, OutlineFormat};
use crate::tables::glyf::Glyf;
use crate::tag::Tag;

/// Choices for [`Font::subset`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SubsetOptions {
    /// Keep every glyph at its original id, emptying the glyphs not in the
    /// subset (glyphs past the highest kept id are dropped). By default
    /// the kept glyphs are renumbered densely in original order, with
    /// `.notdef` staying glyph 0.
    pub keep_glyph_ids: bool,
    /// Write a CID-keyed CFF (CID = new glyph id, ordering
    /// `Adobe-Identity-0`) even when the source CFF is name-keyed. CID-keyed
    /// sources are always written CID-keyed with CID = glyph id.
    pub cff_to_cid: bool,
    /// Wrap a CFF subset in an OpenType font (`OTTO`) instead of returning
    /// the bare `CFF ` table.
    pub cff_in_opentype: bool,
}

/// The kind of data in a [`Subset`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubsetFormat {
    /// A TrueType sfnt (`glyf` outlines): PDF `FontFile2`.
    TrueType,
    /// A bare CFF table: PDF `FontFile3` with subtype `Type1C` (name-keyed)
    /// or `CIDFontType0C` (CID-keyed).
    Cff,
    /// An OpenType font holding a CFF table: PDF `FontFile3` with subtype
    /// `OpenType`.
    OpenTypeCff,
}

/// The result of [`Font::subset`].
#[derive(Clone, Debug)]
pub struct Subset {
    /// The font program.
    pub data: Vec<u8>,
    /// What `data` holds.
    pub format: SubsetFormat,
    /// Whether a CFF subset is CID-keyed (CID = glyph id).
    pub cid_keyed: bool,
    /// The source glyph of each new glyph id (`None` for glyphs emptied
    /// under [`SubsetOptions::keep_glyph_ids`]).
    pub old_glyphs: Vec<Option<GlyphId>>,
    /// For each new glyph that the source `cmap` maps characters to, the
    /// lowest such character, sorted by glyph: the entries of a PDF
    /// `ToUnicode` `CMap`.
    pub to_unicode: Vec<(GlyphId, char)>,
    /// (source glyph, new glyph) pairs sorted by source glyph.
    map: Vec<(u16, u16)>,
}

impl Subset {
    /// The new id of source glyph `old`, if it is in the subset.
    #[must_use]
    pub fn new_glyph(&self, old: GlyphId) -> Option<GlyphId> {
        let i = self.map.binary_search_by_key(&old.0, |m| m.0).ok()?;
        Some(GlyphId(self.map[i].1))
    }

    /// Number of glyphs in the subset font.
    #[must_use]
    pub fn num_glyphs(&self) -> usize {
        self.old_glyphs.len()
    }
}

/// Subset `cmap` entries and `ToUnicode` entries, see `Font::char_maps`.
type CharMaps = (Vec<(u32, u16)>, Vec<(GlyphId, char)>);

impl Font<'_> {
    /// Freeze CFF2 default outlines as unhinted CID CFF1, optionally in
    /// OpenType. Other outline formats use [`Self::subset`].
    ///
    /// # Errors
    /// As for [`Self::subset`]. Rejects unrepresentable Type 2 values,
    /// malformed charstrings, over 8192 operators per glyph, 8 Mi operators
    /// total or 64 MiB of subset charstrings.
    pub fn subset_static(&self, glyphs: &[GlyphId], options: &SubsetOptions) -> Result<Subset> {
        if self.outline_format() != OutlineFormat::Cff2 {
            return self.subset(glyphs, options);
        }
        self.subset_inner(glyphs, *options, false)
    }

    /// Subset native CFF2 into OpenType with axes, subroutines and remapped
    /// variable metrics. Drops layout data. Remaps explicit font dictionary indices.
    ///
    /// # Errors
    /// As for [`Self::subset_static`]. Rejects other outlines, invalid
    /// font dictionary indices and malformed metric index maps.
    pub fn subset_cff2(&self, glyphs: &[GlyphId], options: &SubsetOptions) -> Result<Subset> {
        if self.outline_format() != OutlineFormat::Cff2 {
            return Err(FontError::Unsupported("native CFF2 required"));
        }
        self.subset_inner(glyphs, *options, true)
    }

    /// Builds a font holding `glyphs` (plus `.notdef` and every glyph they
    /// depend on: composite components and `seac` accents).
    ///
    /// TrueType output keeps hinting (`cvt `, `fpgm`, `prep`, glyph
    /// instructions), rebuilds `cmap` (Unicode, formats 4 and 12) for the
    /// kept glyphs, writes `post` version 3 and drops layout, kerning,
    /// variation and bitmap tables. CFF output copies charstrings
    /// unchanged and empties unused subroutines.
    ///
    /// # Errors
    ///
    /// [`FontError::GlyphOutOfRange`] for a glyph past the font,
    /// [`FontError::Unsupported`] for fonts without TrueType or CFF
    /// outlines (CFF2 included), and parse errors from the source tables.
    pub fn subset(&self, glyphs: &[GlyphId], options: &SubsetOptions) -> Result<Subset> {
        if self.outline_format() == OutlineFormat::Cff2 {
            return Err(FontError::Unsupported("use subset_static or subset_cff2"));
        }
        self.subset_inner(glyphs, *options, false)
    }

    fn subset_inner(
        &self,
        glyphs: &[GlyphId],
        options: SubsetOptions,
        native: bool,
    ) -> Result<Subset> {
        let mut set = vec![false; usize::from(self.num_glyphs)];
        set[0] = true;
        for g in glyphs {
            *set.get_mut(usize::from(g.0))
                .ok_or(FontError::GlyphOutOfRange(g.0))? = true;
        }
        let usage = match self.outline_format() {
            OutlineFormat::Cff2 => None,
            OutlineFormat::TrueType => {
                self.composite_closure(&mut set)?;
                None
            }
            OutlineFormat::Cff => {
                let (cff, data) = self.cff().ok_or(FontError::MissingTable(*b"CFF "))?;
                Some(cff::subset::dependencies(
                    cff,
                    data,
                    &mut set,
                    &self.limits,
                )?)
            }
            OutlineFormat::None => {
                return Err(FontError::Unsupported(
                    "subsetting fonts without glyf or CFF outlines",
                ));
            }
        };
        let order = glyph_order(&set, options.keep_glyph_ids);
        let mut map: Vec<(u16, u16)> = order
            .iter()
            .enumerate()
            .filter_map(|(new, g)| g.map(|old| (old, new as u16)))
            .collect();
        map.sort_unstable();
        let (cmap, to_unicode) = self.char_maps(&order);
        let (data, format, cid_keyed) = match usage {
            None if self.outline_format() == OutlineFormat::Cff2 => {
                let table = cff::subset::instance(self, &order, native)?;
                if native || options.cff_in_opentype {
                    self.wrap_cff(&order, &cmap, table, !native, native)?
                } else {
                    (table, SubsetFormat::Cff, true)
                }
            }
            None => (
                self.write_truetype(&order, &map, &cmap)?,
                SubsetFormat::TrueType,
                false,
            ),
            Some(ref usage) => self.write_cff(&order, &cmap, options, usage)?,
        };
        Ok(Subset {
            data,
            format,
            cid_keyed,
            old_glyphs: order.iter().map(|g| g.map(GlyphId)).collect(),
            to_unicode,
            map,
        })
    }

    /// Adds composite glyph components to `set`.
    fn composite_closure(&self, set: &mut [bool]) -> Result<()> {
        let glyf = self.glyf().ok_or(FontError::MissingTable(*b"glyf"))?;
        let mut work: Vec<u16> = (0..set.len() as u16)
            .filter(|&g| set[usize::from(g)])
            .collect();
        // Every glyph enters the work list at most once.
        while let Some(g) = work.pop() {
            let data = glyf.glyph_data(&self.data, g)?;
            Glyf::components(data, |c| {
                if let Some(s) = set.get_mut(usize::from(c.glyph))
                    && !*s
                {
                    *s = true;
                    work.push(c.glyph);
                }
            })?;
        }
        Ok(())
    }

    /// The characters of the kept glyphs, in one pass over `cmap`: the
    /// subset `cmap` entries (character, new glyph; sorted) and the
    /// `ToUnicode` entries (lowest character per new glyph).
    fn char_maps(&self, order: &[Option<u16>]) -> CharMaps {
        // Dense old-to-new map (`u16::MAX`: not kept).
        let mut new_of = vec![u16::MAX; usize::from(self.num_glyphs)];
        for (new, g) in order.iter().enumerate() {
            if let Some(old) = g {
                new_of[usize::from(*old)] = new as u16;
            }
        }
        let mut lowest = vec![u32::MAX; order.len()];
        let mut entries = Vec::new();
        self.for_each_char(|c, g| {
            let new = new_of[usize::from(g.0)];
            if new != u16::MAX && g.0 != 0 {
                entries.push((u32::from(c), new));
                let l = &mut lowest[usize::from(new)];
                *l = (*l).min(u32::from(c));
            }
        });
        entries.sort_unstable();
        entries.dedup_by_key(|e| e.0);
        let to_unicode = lowest
            .iter()
            .enumerate()
            .filter_map(|(g, &c)| char::from_u32(c).map(|c| (GlyphId(g as u16), c)))
            .collect();
        (entries, to_unicode)
    }

    /// A copy of table `tag`, if present.
    fn table_copy(&self, tag: [u8; 4]) -> Option<Vec<u8>> {
        self.table(Tag::new(&tag)).map(<[u8]>::to_vec)
    }

    /// `hmtx` (and `vmtx`) with one full metric per new glyph.
    fn metrics_tables(
        &self,
        order: &[Option<u16>],
        tables: &mut Vec<(Tag, Vec<u8>)>,
    ) -> Result<()> {
        let n = order.len() as u16;
        let mut hmtx = Vec::with_capacity(4 * order.len());
        for g in order {
            let (aw, lsb) = g.map_or((0, 0), |g| {
                let g = GlyphId(g);
                (
                    self.advance_width(g).unwrap_or(0),
                    self.left_side_bearing(g).unwrap_or(0),
                )
            });
            hmtx.extend_from_slice(&aw.to_be_bytes());
            hmtx.extend_from_slice(&lsb.to_be_bytes());
        }
        let mut hhea = self
            .table_copy(*b"hhea")
            .ok_or(FontError::MissingTable(*b"hhea"))?;
        patch_u16(&mut hhea, 34, n)?;
        tables.push((Tag::new(b"hmtx"), hmtx));
        tables.push((Tag::new(b"hhea"), hhea));
        if let (Some(mut vhea), true) = (self.table_copy(*b"vhea"), self.vhea.is_some()) {
            let mut vmtx = Vec::with_capacity(4 * order.len());
            for g in order {
                let (ah, tsb) = g.map_or((0, 0), |g| {
                    let g = GlyphId(g);
                    (
                        self.advance_height(g).unwrap_or(0),
                        self.top_side_bearing(g).unwrap_or(0),
                    )
                });
                vmtx.extend_from_slice(&ah.to_be_bytes());
                vmtx.extend_from_slice(&tsb.to_be_bytes());
            }
            patch_u16(&mut vhea, 34, n)?;
            tables.push((Tag::new(b"vmtx"), vmtx));
            tables.push((Tag::new(b"vhea"), vhea));
        }
        Ok(())
    }

    /// Tables shared by TrueType and OpenType CFF output.
    fn common_tables(
        &self,
        order: &[Option<u16>],
        cmap: &[(u32, u16)],
    ) -> Result<Vec<(Tag, Vec<u8>)>> {
        let mut tables = Vec::new();
        self.metrics_tables(order, &mut tables)?;
        tables.push((Tag::new(b"cmap"), write_cmap(cmap)));
        tables.push((Tag::new(b"post"), self.post_v3()));
        for tag in [b"OS/2", b"name"] {
            if let Some(t) = self.table_copy(*tag) {
                tables.push((Tag::new(tag), t));
            }
        }
        Ok(tables)
    }

    /// A `post` table of version 3 (no glyph names).
    fn post_v3(&self) -> Vec<u8> {
        let mut post = vec![0u8; 32];
        if let Some(t) = self.table(Tag::new(b"post")) {
            let n = t.len().min(32);
            post[..n].copy_from_slice(&t[..n]);
        }
        post[..4].copy_from_slice(&0x0003_0000u32.to_be_bytes());
        post
    }

    /// The TrueType subset sfnt.
    fn write_truetype(
        &self,
        order: &[Option<u16>],
        map: &[(u16, u16)],
        cmap: &[(u32, u16)],
    ) -> Result<Vec<u8>> {
        let glyf = self.glyf().ok_or(FontError::MissingTable(*b"glyf"))?;
        let n = order.len();
        let mut glyf_out = Vec::new();
        let mut loca = Vec::with_capacity(4 * (n + 1));
        for g in order {
            loca.extend_from_slice(&(glyf_out.len() as u32).to_be_bytes());
            let Some(old) = *g else { continue };
            let data = glyf.glyph_data(&self.data, old)?;
            let start = glyf_out.len();
            glyf_out.extend_from_slice(data);
            Glyf::components(data, |c| {
                let new = map
                    .binary_search_by_key(&c.glyph, |m| m.0)
                    .map_or(n as u16, |i| map[i].1);
                let at = start + c.glyph_field;
                glyf_out[at..at + 2].copy_from_slice(&new.to_be_bytes());
            })?;
            glyf_out.resize(glyf_out.len().next_multiple_of(4), 0);
            if glyf_out.len() > u32::MAX as usize {
                return Err(FontError::LimitExceeded("subset glyf size"));
            }
        }
        loca.extend_from_slice(&(glyf_out.len() as u32).to_be_bytes());
        let mut head = self
            .table_copy(*b"head")
            .ok_or(FontError::MissingTable(*b"head"))?;
        patch_u16(&mut head, 50, 1)?;
        let mut maxp = self
            .table_copy(*b"maxp")
            .ok_or(FontError::MissingTable(*b"maxp"))?;
        patch_u16(&mut maxp, 4, n as u16)?;
        let mut tables = self.common_tables(order, cmap)?;
        tables.push((Tag::new(b"glyf"), glyf_out));
        tables.push((Tag::new(b"loca"), loca));
        tables.push((Tag::new(b"head"), head));
        tables.push((Tag::new(b"maxp"), maxp));
        for tag in [b"cvt ", b"fpgm", b"prep", b"gasp"] {
            if let Some(t) = self.table_copy(*tag) {
                tables.push((Tag::new(tag), t));
            }
        }
        sfnt::write_sfnt(0x0001_0000, &mut tables)
    }

    /// The CFF subset, bare or wrapped: (bytes, format, CID-keyed).
    fn write_cff(
        &self,
        order: &[Option<u16>],
        cmap: &[(u32, u16)],
        options: SubsetOptions,
        usage: &cff::subset::SubrUsage,
    ) -> Result<(Vec<u8>, SubsetFormat, bool)> {
        let (cff, data) = self.cff().ok_or(FontError::MissingTable(*b"CFF "))?;
        let plan = cff::subset::Plan {
            order,
            to_cid: options.cff_to_cid,
        };
        let table = cff::subset::write(cff, data, &plan, usage)?;
        let cid = cff.is_cid() || options.cff_to_cid;
        if !options.cff_in_opentype {
            return Ok((table, SubsetFormat::Cff, cid));
        }
        self.wrap_cff(order, cmap, table, cid, false)
    }

    fn wrap_cff(
        &self,
        order: &[Option<u16>],
        cmap: &[(u32, u16)],
        table: Vec<u8>,
        cid: bool,
        native: bool,
    ) -> Result<(Vec<u8>, SubsetFormat, bool)> {
        let mut head = self
            .table_copy(*b"head")
            .ok_or(FontError::MissingTable(*b"head"))?;
        patch_u16(&mut head, 50, 0)?;
        let mut maxp = vec![0, 0, 0x50, 0];
        maxp.extend_from_slice(&(order.len() as u16).to_be_bytes());
        let mut tables = self.common_tables(order, cmap)?;
        if native {
            for (tag, count) in [(Tag(*b"HVAR"), 3), (Tag(*b"VVAR"), 4)] {
                if let Some(data) = self.table(tag) {
                    tables.push((tag, metric_variations(data, order, count)?));
                }
            }
            for tag in [*b"fvar", *b"avar", *b"STAT", *b"MVAR"] {
                if let Some(bytes) = self.table_copy(tag) {
                    tables.push((Tag(tag), bytes));
                }
            }
        }
        tables.push((Tag::new(if native { b"CFF2" } else { b"CFF " }), table));
        tables.push((Tag::new(b"head"), head));
        tables.push((Tag::new(b"maxp"), maxp));
        Ok((
            sfnt::write_sfnt(u32::from_be_bytes(*b"OTTO"), &mut tables)?,
            SubsetFormat::OpenTypeCff,
            cid,
        ))
    }
}

/// The new glyph order: `order[new] = Some(old)`.
fn glyph_order(set: &[bool], keep_ids: bool) -> Vec<Option<u16>> {
    if keep_ids {
        let last = set.iter().rposition(|&s| s).unwrap_or(0);
        (0..=last).map(|g| set[g].then_some(g as u16)).collect()
    } else {
        (0..set.len())
            .filter(|&g| set[g])
            .map(|g| Some(g as u16))
            .collect()
    }
}

/// Overwrites the big-endian `u16` at `at`.
fn patch_u16(table: &mut [u8], at: usize, v: u16) -> Result<()> {
    table
        .get_mut(at..at + 2)
        .ok_or(FontError::Truncated)?
        .copy_from_slice(&v.to_be_bytes());
    Ok(())
}

/// A `cmap` table with a format 4 subtable for the Basic Multilingual Plane
/// (platform 3 encoding 1) and, when needed, a format 12 subtable for all
/// characters (platform 3 encoding 10). `entries` is sorted by character.
fn write_cmap(entries: &[(u32, u16)]) -> Vec<u8> {
    let bmp: Vec<(u32, u16)> = entries.iter().copied().filter(|e| e.0 < 0xFFFF).collect();
    let format4 = write_format4(&bmp);
    let needs_12 = entries.len() != bmp.len() || format4.is_none();
    let mut subtables: Vec<(u16, Vec<u8>)> = Vec::new();
    if let Some(f4) = format4 {
        subtables.push((1, f4));
    }
    if needs_12 {
        subtables.push((10, write_format12(entries)));
    }
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&(subtables.len() as u16).to_be_bytes());
    let mut offset = 4 + 8 * subtables.len();
    for (encoding, t) in &subtables {
        out.extend_from_slice(&3u16.to_be_bytes());
        out.extend_from_slice(&encoding.to_be_bytes());
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        offset += t.len();
    }
    for (_, t) in &subtables {
        out.extend_from_slice(t);
    }
    out
}

/// Runs of consecutive characters with consecutive glyphs:
/// (first char, last char, first glyph).
fn runs(entries: &[(u32, u16)]) -> Vec<(u32, u32, u16)> {
    let mut runs: Vec<(u32, u32, u16)> = Vec::new();
    for &(c, g) in entries {
        match runs.last_mut() {
            Some(r) if r.1 + 1 == c && u32::from(r.2) + (c - r.0) == u32::from(g) => r.1 = c,
            _ => runs.push((c, c, g)),
        }
    }
    runs
}

/// A format 4 subtable using `idDelta` segments only, or `None` when it
/// would not fit its 16-bit length.
fn write_format4(entries: &[(u32, u16)]) -> Option<Vec<u8>> {
    let mut segments = runs(entries);
    segments.push((0xFFFF, 0xFFFF, 0));
    let seg_count = segments.len();
    let len = 16 + 8 * seg_count;
    if len > usize::from(u16::MAX) {
        return None;
    }
    let mut out = Vec::with_capacity(len);
    let mut entry_selector = 0u16;
    while (2usize << entry_selector) <= seg_count {
        entry_selector += 1;
    }
    let search_range = 2u16 << entry_selector;
    let push = |out: &mut Vec<u8>, v: u16| out.extend_from_slice(&v.to_be_bytes());
    push(&mut out, 4);
    push(&mut out, len as u16);
    push(&mut out, 0);
    push(&mut out, (2 * seg_count) as u16);
    push(&mut out, search_range);
    push(&mut out, entry_selector);
    push(&mut out, (2 * seg_count as u16).wrapping_sub(search_range));
    for s in &segments {
        push(&mut out, s.1 as u16);
    }
    push(&mut out, 0);
    for s in &segments {
        push(&mut out, s.0 as u16);
    }
    for s in &segments {
        // The last segment maps 0xFFFF to glyph 0 (delta 1).
        let delta = if s.0 == 0xFFFF && s.2 == 0 {
            1
        } else {
            s.2.wrapping_sub(s.0 as u16)
        };
        push(&mut out, delta);
    }
    for _ in &segments {
        push(&mut out, 0);
    }
    Some(out)
}

/// A format 12 subtable.
fn write_format12(entries: &[(u32, u16)]) -> Vec<u8> {
    let groups = runs(entries);
    let len = 16 + 12 * groups.len();
    let mut out = Vec::with_capacity(len);
    out.extend_from_slice(&12u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&(len as u32).to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&(groups.len() as u32).to_be_bytes());
    for (first, last, glyph) in groups {
        out.extend_from_slice(&first.to_be_bytes());
        out.extend_from_slice(&last.to_be_bytes());
        out.extend_from_slice(&u32::from(glyph).to_be_bytes());
    }
    out
}

/// Keep the variation store at its original offset. Replace each glyph
/// map by an explicit array of packed outer and inner indices.
fn metric_variations(data: &[u8], order: &[Option<u16>], count: usize) -> Result<Vec<u8>> {
    use crate::reader::{slice_at, u16_at, u32_at};
    if u32_at(data, 0)? != 0x10000 {
        return Err(FontError::Unsupported("metric variation version"));
    }
    let store = data
        .get(u32_at(data, 4)? as usize..)
        .ok_or(FontError::Truncated)?;
    if u16_at(store, 0)? != 1 {
        return Err(FontError::Invalid("metric variation store"));
    }
    let mut out = data.to_vec();
    for slot in 0..count {
        let field = 8 + slot * 4;
        let offset = u32_at(data, field)? as usize;
        if slot != 0 && offset == 0 {
            continue;
        }
        let at = u32::try_from(out.len())
            .map_err(|_| FontError::LimitExceeded("metric variation size"))?;
        out[field..field + 4].copy_from_slice(&at.to_be_bytes());
        out.extend([0, 0x3f]);
        out.extend((order.len() as u16).to_be_bytes());
        let map = if offset == 0 {
            None
        } else {
            Some(data.get(offset..).ok_or(FontError::Truncated)?)
        };
        for &old in order {
            let id = old.unwrap_or(0);
            let index = if let Some(m) = map {
                delta_index(m, id)?
            } else {
                u32::from(id)
            };
            let outer = (index >> 16) as usize;
            if outer >= usize::from(u16_at(store, 6)?) {
                return Err(FontError::Invalid("variation outer index"));
            }
            let item = u32_at(store, 8 + 4 * outer)? as usize;
            if item == 0 {
                return Err(FontError::Invalid("variation data offset"));
            }
            let header = slice_at(store, item, 6)?;
            if index as u16 >= u16_at(header, 0)? {
                return Err(FontError::Invalid("variation inner index"));
            }
            out.extend(index.to_be_bytes());
        }
    }
    Ok(out)
}

fn delta_index(map: &[u8], id: u16) -> Result<u32> {
    use crate::reader::{slice_at, u8_at, u16_at, u32_at};
    let (header, count) = match u8_at(map, 0)? {
        0 => (4, usize::from(u16_at(map, 2)?)),
        1 => (6, u32_at(map, 2)? as usize),
        _ => return Err(FontError::Invalid("delta map format")),
    };
    let format = u8_at(map, 1)?;
    let width = usize::from(format >> 4) + 1;
    let bits = (format & 15) + 1;
    if width > 4 || usize::from(bits) > 8 * width || count == 0 {
        return Err(FontError::Invalid("delta map dimensions"));
    }
    let at = header + usize::from(id).min(count - 1) * width;
    let raw = slice_at(map, at, width)?
        .iter()
        .fold(0u32, |n, &b| (n << 8) | u32::from(b));
    let outer = raw >> bits;
    if outer > 65535 {
        return Err(FontError::Invalid("delta map outer index"));
    }
    Ok((outer << 16) | (raw & ((1 << bits) - 1)))
}
