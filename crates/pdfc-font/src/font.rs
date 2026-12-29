//! The [`Font`] type: one parsed face and its accessors.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::OnceLock;

use crate::cff::{self, Cff};
use crate::container::{self, Container, sfnt};
use crate::error::{FontError, Result};
use crate::limits::Limits;
use crate::outline::{OutlineSink, Rect};
use crate::reader::{i16_at, u8_at, u16_at};
use crate::tables::basic::{self, Head, MetricsHeader, Os2, PostHeader, VariationAxis};
use crate::tables::cmap::Cmap;
use crate::tables::glyf::Glyf;
use crate::tables::{mac, name};
use crate::tag::Tag;

/// A glyph index into a font.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GlyphId(pub u16);

/// The outline technology of a font.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutlineFormat {
    /// Quadratic TrueType outlines (`glyf`).
    TrueType,
    /// Cubic CFF outlines (`CFF `).
    Cff,
    /// Cubic CFF2 outlines (`CFF2`), drawn at the default instance.
    Cff2,
    /// No outlines this crate can draw (bitmap-only or missing tables).
    None,
}

/// Where the outlines come from.
#[derive(Clone, Debug)]
pub(crate) enum Outlines {
    Glyf(Glyf),
    /// A CFF or CFF2 table: parsed metadata and the table's range.
    Cff(Box<Cff>, Range<usize>),
    None,
}

/// A parsed font face.
///
/// `Font` borrows the bytes it was parsed from when they are an sfnt or a
/// collection, and owns a decoded copy for WOFF and WOFF2. Every accessor
/// re-reads the table data on demand with bounds checks, so a font that
/// parses may still return errors for individual glyphs.
#[derive(Debug)]
pub struct Font<'a> {
    pub(crate) data: Cow<'a, [u8]>,
    pub(crate) tables: Vec<sfnt::TableRecord>,
    pub(crate) container: Container,
    pub(crate) limits: Limits,
    pub(crate) head: Head,
    pub(crate) hhea: MetricsHeader,
    pub(crate) vhea: Option<MetricsHeader>,
    pub(crate) num_glyphs: u16,
    pub(crate) hmtx: Range<usize>,
    pub(crate) vmtx: Option<Range<usize>>,
    pub(crate) cmap: Cmap,
    pub(crate) outlines: Outlines,
    pub(crate) os2: Option<Os2>,
    pub(crate) post: Option<PostHeader>,
    /// Offsets of the Pascal strings of a version 2.0 `post` table.
    post_names: OnceLock<Vec<usize>>,
    /// Decoded layout tables, loaded on first use.
    pub(crate) layout: OnceLock<crate::shape::LayoutData>,
    /// The validated strict Arabic layout, recorded on first use.
    pub(crate) arabic: OnceLock<crate::shape::ArabicPlan>,
}

impl<'a> Font<'a> {
    /// Parses the first font in `data` (sfnt, TTC, WOFF or WOFF2).
    ///
    /// # Errors
    ///
    /// Fails when the container or a required table (`head`, `hhea`,
    /// `maxp`, `hmtx`) is missing, truncated or inconsistent, or when a
    /// [`Limits`] bound is exceeded.
    pub fn parse(data: &'a [u8], limits: Limits) -> Result<Self> {
        Self::parse_index(data, 0, limits)
    }

    /// Parses font number `index` of a collection (0 for single fonts).
    ///
    /// # Errors
    ///
    /// As [`Font::parse`], plus an index past the end of the collection.
    pub fn parse_index(data: &'a [u8], index: usize, limits: Limits) -> Result<Self> {
        let limits = Limits {
            max_composite_depth: limits.max_composite_depth.min(64),
            max_lookup_depth: limits.max_lookup_depth.min(64),
            max_subr_depth: limits.max_subr_depth.min(64),
            ..limits
        };
        let container = container::detect(data)?;
        let loaded = container::load(data, index, &limits)?;
        let (_, tables) = sfnt::parse_directory(&loaded.data, loaded.directory_offset, &limits)?;
        let bytes: &[u8] = &loaded.data;
        let get = |tag: &[u8; 4]| -> Option<&[u8]> {
            sfnt::find(&tables, Tag::new(tag)).map(|r| &bytes[r.offset..r.offset + r.length])
        };
        let range = |tag: &[u8; 4]| -> Option<Range<usize>> {
            sfnt::find(&tables, Tag::new(tag)).map(|r| r.offset..r.offset + r.length)
        };
        let head = Head::parse(get(b"head").ok_or(FontError::MissingTable(*b"head"))?)?;
        let hhea = MetricsHeader::parse(get(b"hhea").ok_or(FontError::MissingTable(*b"hhea"))?)?;
        let num_glyphs =
            basic::maxp_num_glyphs(get(b"maxp").ok_or(FontError::MissingTable(*b"maxp"))?)?;
        let hmtx = range(b"hmtx").ok_or(FontError::MissingTable(*b"hmtx"))?;
        let vhea = get(b"vhea")
            .map(MetricsHeader::parse)
            .transpose()
            .ok()
            .flatten();
        let vmtx = vhea.and(range(b"vmtx"));
        let cmap = match range(b"cmap") {
            Some(r) => Cmap::parse(bytes, r.start, r.len()).unwrap_or_else(|_| Cmap::empty()),
            None => Cmap::empty(),
        };
        let outlines = parse_outlines(bytes, &tables, &head, num_glyphs)?;
        let os2 = get(b"OS/2").and_then(|t| Os2::parse(t).ok());
        let post = get(b"post").and_then(|t| PostHeader::parse(t).ok());
        if let Some(t) = get(b"name") {
            name::validate(t)?;
        }
        Ok(Self {
            data: loaded.data,
            tables,
            container,
            limits,
            head,
            hhea,
            vhea,
            num_glyphs,
            hmtx,
            vmtx,
            cmap,
            outlines,
            os2,
            post,
            post_names: OnceLock::new(),
            layout: OnceLock::new(),
            arabic: OnceLock::new(),
        })
    }

    /// Number of fonts in `data`: the size of a collection, else 1.
    ///
    /// # Errors
    ///
    /// Fails when `data` is not a supported container.
    pub fn font_count(data: &[u8]) -> Result<usize> {
        container::font_count(data, &Limits::DEFAULT)
    }

    /// The bytes the tables are read from: the input for sfnt and TTC
    /// files, the decoded sfnt for WOFF and WOFF2.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// The container format of the input.
    #[must_use]
    pub fn container(&self) -> Container {
        self.container
    }

    /// The limits this font was parsed with.
    #[must_use]
    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    /// The raw bytes of table `tag`, if present.
    #[must_use]
    pub fn table(&self, tag: Tag) -> Option<&[u8]> {
        self.table_range(tag).map(|r| &self.data[r])
    }

    /// The range of table `tag` within [`Font::data`].
    pub(crate) fn table_range(&self, tag: Tag) -> Option<Range<usize>> {
        sfnt::find(&self.tables, tag).map(|r| r.offset..r.offset + r.length)
    }

    /// Tags of every table, sorted.
    #[must_use]
    pub fn table_tags(&self) -> Vec<Tag> {
        self.tables.iter().map(|r| r.tag).collect()
    }

    /// Number of glyphs.
    #[must_use]
    pub fn num_glyphs(&self) -> u16 {
        self.num_glyphs
    }

    /// Design units per em.
    #[must_use]
    pub fn units_per_em(&self) -> u16 {
        self.head.units_per_em
    }

    /// The `head` table fields.
    #[must_use]
    pub fn head(&self) -> &Head {
        &self.head
    }

    /// The `hhea` table fields.
    #[must_use]
    pub fn hhea(&self) -> &MetricsHeader {
        &self.hhea
    }

    /// The `vhea` table fields, if present.
    #[must_use]
    pub fn vhea(&self) -> Option<&MetricsHeader> {
        self.vhea.as_ref()
    }

    /// The `OS/2` table fields, if present and readable.
    #[must_use]
    pub fn os2(&self) -> Option<&Os2> {
        self.os2.as_ref()
    }

    /// The `post` table header, if present.
    #[must_use]
    pub fn post(&self) -> Option<&PostHeader> {
        self.post.as_ref()
    }

    /// Which outlines the font has.
    #[must_use]
    pub fn outline_format(&self) -> OutlineFormat {
        match &self.outlines {
            Outlines::Glyf(_) => OutlineFormat::TrueType,
            Outlines::Cff(c, _) if c.version == 2 => OutlineFormat::Cff2,
            Outlines::Cff(..) => OutlineFormat::Cff,
            Outlines::None => OutlineFormat::None,
        }
    }

    /// The nominal glyph of `c` from the best Unicode `cmap` subtable, or
    /// `None` when the font does not map it.
    #[inline]
    #[must_use]
    pub fn glyph_for_char(&self, c: char) -> Option<GlyphId> {
        let g = self.cmap.map(&self.data, u32::from(c));
        (g != 0 && g < self.num_glyphs).then_some(GlyphId(g))
    }

    /// The glyph of `c` followed by variation selector `selector`
    /// (`cmap` format 14), falling back to the nominal glyph.
    #[must_use]
    pub fn glyph_variant(&self, c: char, selector: char) -> Option<GlyphId> {
        match self
            .cmap
            .map_variant(&self.data, u32::from(c), u32::from(selector))
        {
            Ok(Some(g)) if g < self.num_glyphs => Some(GlyphId(g)),
            _ => self.glyph_for_char(c),
        }
    }

    /// Calls `f(char, glyph)` for every character the `cmap` maps.
    pub fn for_each_char(&self, mut f: impl FnMut(char, GlyphId)) {
        let n = self.num_glyphs;
        self.cmap.for_each(&self.data, |code, g| {
            if let Some(c) = char::from_u32(code)
                && g < n
            {
                f(c, GlyphId(g));
            }
        });
    }

    /// Horizontal advance of `glyph` in font units.
    #[inline]
    #[must_use]
    pub fn advance_width(&self, glyph: GlyphId) -> Option<u16> {
        metric(
            &self.data,
            &self.hmtx,
            self.hhea.number_of_metrics,
            self.num_glyphs,
            glyph.0,
        )
        .map(|(a, _)| a)
    }

    /// [`Font::advance_width`] of every glyph, 0 where it is None.
    pub(crate) fn advance_widths(&self) -> Box<[u16]> {
        let n = usize::from(self.num_glyphs);
        let long = usize::from(self.hhea.number_of_metrics);
        let mut out = vec![0u16; n].into_boxed_slice();
        let Some(table) = self.data.get(self.hmtx.clone()) else {
            return out;
        };
        if long == 0 {
            return out;
        }
        // A long metric counts only when its side bearing is readable too.
        let (records, _) = table.as_chunks::<4>();
        for (slot, record) in out.iter_mut().zip(records.iter().take(long)) {
            *slot = u16::from_be_bytes([record[0], record[1]]);
        }
        if n > long {
            let last = u16_at(table, 4 * (long - 1)).unwrap_or(0);
            out[long..].fill(last);
        }
        out
    }

    /// Left side bearing of `glyph` from `hmtx`.
    #[must_use]
    pub fn left_side_bearing(&self, glyph: GlyphId) -> Option<i16> {
        metric(
            &self.data,
            &self.hmtx,
            self.hhea.number_of_metrics,
            self.num_glyphs,
            glyph.0,
        )
        .map(|(_, b)| b)
    }

    /// Vertical advance of `glyph` from `vmtx`, if the font has one.
    #[must_use]
    pub fn advance_height(&self, glyph: GlyphId) -> Option<u16> {
        let (vhea, vmtx) = (self.vhea.as_ref()?, self.vmtx.as_ref()?);
        metric(
            &self.data,
            vmtx,
            vhea.number_of_metrics,
            self.num_glyphs,
            glyph.0,
        )
        .map(|(a, _)| a)
    }

    /// Top side bearing of `glyph` from `vmtx`.
    #[must_use]
    pub fn top_side_bearing(&self, glyph: GlyphId) -> Option<i16> {
        let (vhea, vmtx) = (self.vhea.as_ref()?, self.vmtx.as_ref()?);
        metric(
            &self.data,
            vmtx,
            vhea.number_of_metrics,
            self.num_glyphs,
            glyph.0,
        )
        .map(|(_, b)| b)
    }

    /// Draws `glyph` into `sink` and returns the bounding box of every
    /// point drawn (control points included), or `None` for an empty glyph.
    ///
    /// TrueType glyphs produce lines and quadratic curves (composites are
    /// flattened with their transforms); CFF and CFF2 glyphs produce lines
    /// and cubic curves (CFF2 at the default instance).
    ///
    /// # Errors
    ///
    /// Fails for an out-of-range glyph, malformed glyph data, or when a
    /// [`Limits`] bound is hit; the sink may then have received part of the
    /// outline.
    pub fn outline<S: OutlineSink + ?Sized>(
        &self,
        glyph: GlyphId,
        sink: &mut S,
    ) -> Result<Option<Rect>> {
        if glyph.0 >= self.num_glyphs {
            return Err(FontError::GlyphOutOfRange(glyph.0));
        }
        match &self.outlines {
            Outlines::Glyf(g) => {
                let shift = self.glyf_x_shift(g, glyph)?;
                g.outline(&self.data, glyph.0, shift, sink, &self.limits)
            }
            Outlines::Cff(c, r) => cff::charstring::outline(
                c,
                &self.data[r.clone()],
                glyph.0,
                sink,
                &mut cff::charstring::NoVisitor,
                &self.limits,
            ),
            Outlines::None => Ok(None),
        }
    }

    /// The bounding box of `glyph`: the `glyf` header box for TrueType
    /// outlines, the box of the drawn outline for CFF.
    ///
    /// # Errors
    ///
    /// As [`Font::outline`].
    pub fn glyph_bbox(&self, glyph: GlyphId) -> Result<Option<Rect>> {
        match &self.outlines {
            Outlines::Glyf(g) => {
                let shift = self.glyf_x_shift(g, glyph)?;
                Ok(g.header_bbox(&self.data, glyph.0)?.map(|b| Rect {
                    x_min: b.x_min.saturating_add(shift),
                    x_max: b.x_max.saturating_add(shift),
                    ..b
                }))
            }
            _ => self.outline(glyph, &mut NullSink),
        }
    }

    /// How far TrueType glyph `glyph` moves horizontally so that its left
    /// edge sits at its `hmtx` left side bearing, as `FreeType` and `skrifa`
    /// place it (the first phantom point is at `xMin - lsb`). Fonts normally
    /// store `lsb == xMin`, so this is usually 0.
    fn glyf_x_shift(&self, g: &Glyf, glyph: GlyphId) -> Result<i16> {
        let Some(b) = g.header_bbox(&self.data, glyph.0)? else {
            return Ok(0);
        };
        let lsb = self.left_side_bearing(glyph).unwrap_or(b.x_min);
        Ok(lsb.saturating_sub(b.x_min))
    }

    /// The PostScript name of `glyph` from `post` (version 1 or 2) or from
    /// the CFF charset.
    #[must_use]
    pub fn glyph_name(&self, glyph: GlyphId) -> Option<String> {
        if let Some(name) = self.post_glyph_name(glyph.0) {
            return Some(name);
        }
        if let Outlines::Cff(c, r) = &self.outlines
            && c.version == 1
            && !c.is_cid()
        {
            let data = &self.data[r.clone()];
            let sid = c.glyph_sid(data, glyph.0).ok()??;
            return c.string(data, sid).map(str::to_owned);
        }
        None
    }

    /// Name from the `post` table.
    fn post_glyph_name(&self, gid: u16) -> Option<String> {
        let post = self.post.as_ref()?;
        let table = self.table(Tag::new(b"post"))?;
        match post.version {
            0x0001_0000 => mac::STANDARD_NAMES
                .get(usize::from(gid))
                .map(|s| (*s).to_owned()),
            0x0002_0000 => {
                let count = u16_at(table, 32).ok()?;
                if gid >= count {
                    return None;
                }
                let index = usize::from(u16_at(table, 34 + 2 * usize::from(gid)).ok()?);
                if index < mac::STANDARD_NAMES.len() {
                    return Some(mac::STANDARD_NAMES[index].to_owned());
                }
                let offsets = self
                    .post_names
                    .get_or_init(|| post_string_offsets(table, count));
                let at = *offsets.get(index - mac::STANDARD_NAMES.len())?;
                let len = usize::from(u8_at(table, at).ok()?);
                let bytes = table.get(at + 1..at + 1 + len)?;
                Some(bytes.iter().map(|&b| char::from(b)).collect())
            }
            _ => None,
        }
    }

    /// A string from the `name` table (Windows English preferred).
    #[must_use]
    pub fn name(&self, name_id: u16) -> Option<String> {
        name::find(self.table(Tag::new(b"name"))?, name_id)
            .ok()
            .flatten()
    }

    /// The PostScript name: `name` id 6, else the CFF font name.
    #[must_use]
    pub fn postscript_name(&self) -> Option<String> {
        if let Some(n) = self.name(name::name_id::POSTSCRIPT_NAME) {
            return Some(n);
        }
        match &self.outlines {
            Outlines::Cff(c, r) => c.font_name(&self.data[r.clone()]).map(str::to_owned),
            _ => None,
        }
    }

    /// The family name: typographic family (id 16) or family (id 1).
    #[must_use]
    pub fn family_name(&self) -> Option<String> {
        self.name(name::name_id::TYPOGRAPHIC_FAMILY)
            .or_else(|| self.name(name::name_id::FAMILY))
    }

    /// Variation axes from `fvar` (empty for static fonts). Outlines and
    /// metrics are always those of the default instance.
    #[must_use]
    pub fn variation_axes(&self) -> Vec<VariationAxis> {
        self.table(Tag::new(b"fvar"))
            .and_then(|t| basic::parse_fvar_axes(t).ok())
            .unwrap_or_default()
    }

    /// Parsed CFF metadata and the CFF table bytes, if any.
    pub(crate) fn cff(&self) -> Option<(&Cff, &[u8])> {
        match &self.outlines {
            Outlines::Cff(c, r) => Some((c, &self.data[r.clone()])),
            _ => None,
        }
    }

    /// The `glyf` description, if any.
    pub(crate) fn glyf(&self) -> Option<&Glyf> {
        match &self.outlines {
            Outlines::Glyf(g) => Some(g),
            _ => None,
        }
    }
}

/// A sink that discards everything (used for bounding boxes).
pub(crate) struct NullSink;

impl OutlineSink for NullSink {
    fn move_to(&mut self, _: f32, _: f32) {}
    fn line_to(&mut self, _: f32, _: f32) {}
    fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {}
    fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {}
    fn close(&mut self) {}
}

/// Reads an (advance, side bearing) pair from `hmtx` or `vmtx`.
#[inline]
fn metric(
    data: &[u8],
    table: &Range<usize>,
    long: u16,
    num_glyphs: u16,
    gid: u16,
) -> Option<(u16, i16)> {
    if gid >= num_glyphs || long == 0 {
        return None;
    }
    let t = data.get(table.clone())?;
    if gid < long {
        let at = 4 * usize::from(gid);
        return Some((u16_at(t, at).ok()?, i16_at(t, at + 2).ok()?));
    }
    let advance = u16_at(t, 4 * usize::from(long - 1)).ok()?;
    let at = 4 * usize::from(long) + 2 * usize::from(gid - long);
    Some((advance, i16_at(t, at).unwrap_or(0)))
}

/// Offsets of the Pascal strings after a `post` 2.0 glyph name index.
fn post_string_offsets(table: &[u8], count: u16) -> Vec<usize> {
    let mut at = 34 + 2 * usize::from(count);
    let mut out = Vec::new();
    // Each string takes at least one byte, which bounds the loop.
    while at < table.len() {
        out.push(at);
        at += 1 + usize::from(table[at]);
    }
    out
}

/// Finds and parses `glyf`/`loca` or `CFF `/`CFF2`.
fn parse_outlines(
    data: &[u8],
    tables: &[sfnt::TableRecord],
    head: &Head,
    num_glyphs: u16,
) -> Result<Outlines> {
    let find = |tag: &[u8; 4]| sfnt::find(tables, Tag::new(tag));
    if let (Some(loca), Some(glyf)) = (find(b"loca"), find(b"glyf")) {
        let long = match head.index_to_loc_format {
            0 => false,
            1 => true,
            _ => return Err(FontError::Invalid("head.indexToLocFormat")),
        };
        let g = Glyf::new(
            (loca.offset, loca.length),
            (glyf.offset, glyf.length),
            long,
            num_glyphs,
        )?;
        return Ok(Outlines::Glyf(g));
    }
    for (tag, cff2) in [(b"CFF ", false), (b"CFF2", true)] {
        if let Some(r) = find(tag) {
            let range = r.offset..r.offset + r.length;
            let c = Cff::parse(&data[range.clone()], cff2)?;
            return Ok(Outlines::Cff(Box::new(c), range));
        }
    }
    Ok(Outlines::None)
}

impl Font<'_> {
    /// Detaches parsed tables from a borrowed PDF font stream.
    #[must_use]
    pub fn into_owned(self) -> Font<'static> {
        Font {
            data: Cow::Owned(self.data.into_owned()),
            ..self
        }
    }
}

/// A bare CFF1 program from a PDF `FontFile3` stream.
pub struct CffProgram {
    data: Vec<u8>,
    font: Cff,
    limits: Limits,
}
impl CffProgram {
    /// Parses a `Type1C` or `CIDFontType0C` stream.
    /// # Errors
    /// Rejects oversized and malformed programs.
    pub fn parse(data: Vec<u8>, limits: Limits) -> Result<Self> {
        if data.len() > limits.max_input_bytes {
            return Err(FontError::LimitExceeded("CFF bytes"));
        }
        let font = Cff::parse(&data, false)?;
        Ok(Self { data, font, limits })
    }
    /// Resolves a CID or a simple font glyph name.
    /// # Errors
    /// Rejects malformed charsets and missing glyphs.
    pub fn glyph(&self, cid: Option<u16>, name: Option<&str>) -> Result<GlyphId> {
        let sid = if self.font.is_cid() {
            cid
        } else {
            let target = name.ok_or(FontError::Invalid("missing glyph name"))?;
            (0..=u16::MAX)
                .take_while(|&i| self.font.string(&self.data, i).is_some())
                .find(|&i| self.font.string(&self.data, i) == Some(target))
        }
        .ok_or(FontError::Invalid("missing SID"))?;
        self.font
            .sid_glyph(&self.data, sid)?
            .map(GlyphId)
            .ok_or(FontError::Invalid("missing CFF glyph"))
    }
    /// Streams a glyph in font units.
    /// # Errors
    /// Rejects invalid indices, malformed charstrings and exhausted limits.
    pub fn outline(&self, glyph: GlyphId, sink: &mut impl OutlineSink) -> Result<Option<Rect>> {
        if u32::from(glyph.0) >= self.font.num_glyphs() {
            return Err(FontError::GlyphOutOfRange(glyph.0));
        }
        cff::charstring::outline(
            &self.font,
            &self.data,
            glyph.0,
            sink,
            &mut cff::charstring::NoVisitor,
            &self.limits,
        )
    }
    /// Number of glyphs, including `.notdef`.
    #[must_use]
    pub fn num_glyphs(&self) -> u32 {
        self.font.num_glyphs()
    }
    /// Whether glyphs are found by CID rather than by name.
    #[must_use]
    pub fn is_cid_keyed(&self) -> bool {
        self.font.is_cid()
    }
    /// The CID of `glyph`, or its string identifier in a font that is not
    /// CID-keyed.
    /// # Errors
    /// Rejects malformed charsets.
    pub fn cid(&self, glyph: GlyphId) -> Result<Option<u16>> {
        self.font.glyph_sid(&self.data, glyph.0)
    }
    /// The name of `glyph`; `None` in a CID-keyed font.
    #[must_use]
    pub fn glyph_name(&self, glyph: GlyphId) -> Option<&str> {
        if self.font.is_cid() || u32::from(glyph.0) >= self.font.num_glyphs() {
            return None;
        }
        self.font
            .string(&self.data, self.cid(glyph).ok().flatten()?)
    }
    /// The glyph that the font's own encoding gives `code`. `None` for
    /// CID-keyed fonts, for codes without a glyph and for the predefined
    /// Expert encoding.
    /// # Errors
    /// Rejects malformed encodings.
    pub fn encoded_glyph(&self, code: u8) -> Result<Option<GlyphId>> {
        self.font
            .encoded_glyph(&self.data, code)
            .map(|glyph| glyph.map(GlyphId))
    }
    /// The advance width of `glyph` in PDF glyph space (1/1000 em).
    ///
    /// The width is an argument of the glyph program, so this interprets it.
    /// # Errors
    /// As [`CffProgram::outline`].
    pub fn pdf_width(&self, glyph: GlyphId) -> Result<f32> {
        struct Width(Option<f32>);
        impl cff::charstring::Visitor for Width {
            fn subr(&mut self, _global: bool, _index: u32) {}
            fn width(&mut self, value: f32) {
                // An accented character composed with `endchar` runs two
                // more charstrings; its own width comes first.
                self.0.get_or_insert(value);
            }
        }
        struct Ignore;
        impl OutlineSink for Ignore {
            fn move_to(&mut self, _x: f32, _y: f32) {}
            fn line_to(&mut self, _x: f32, _y: f32) {}
            fn quad_to(&mut self, _cx: f32, _cy: f32, _x: f32, _y: f32) {}
            fn curve_to(&mut self, _x1: f32, _y1: f32, _x2: f32, _y2: f32, _x: f32, _y: f32) {}
            fn close(&mut self) {}
        }
        if u32::from(glyph.0) >= self.font.num_glyphs() {
            return Err(FontError::GlyphOutOfRange(glyph.0));
        }
        let mut width = Width(None);
        cff::charstring::outline(
            &self.font,
            &self.data,
            glyph.0,
            &mut Ignore,
            &mut width,
            &self.limits,
        )?;
        let private = self.font.private_for(&self.data, glyph.0)?;
        let units = match width.0 {
            Some(value) => f64::from(value) + private.nominal_width,
            None => private.default_width,
        };
        let scale = self.font.top.font_matrix.map_or(0.001, |matrix| matrix[0]);
        Ok((units * scale * 1000.0) as f32)
    }
}
