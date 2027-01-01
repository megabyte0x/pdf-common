use super::{Builder, Dictionary, Error, Object, ObjectId, Result, StandardFont, Stream};
use pdfc_font::{Font as Face, GlyphId, OutlineFormat, SubsetFormat, SubsetOptions, Tag};
use std::{borrow::Cow, collections::BTreeMap, fmt::Write, ops::Range};

/// Standard face or a document-specific subset.
pub struct Font(FaceKind);
enum FaceKind {
    Standard(StandardFont),
    Embedded(std::sync::Arc<()>, ObjectId, Box<Repertoire>),
}

/// The glyph and the advance of each character of an embedded font.
struct Repertoire {
    /// ASCII characters, which most text is made of.
    ascii: [Option<(u16, f32)>; 128],
    /// All other characters.
    rest: BTreeMap<char, (u16, f32)>,
}

impl Repertoire {
    fn new(mut all: BTreeMap<char, (u16, f32)>) -> Self {
        let rest = all.split_off(&'\u{80}');
        let mut ascii = [None; 128];
        for (c, glyph) in all {
            ascii[c as usize] = Some(glyph);
        }
        Self { ascii, rest }
    }

    fn get(&self, c: char) -> Result<(u16, f32)> {
        match self.ascii.get(c as usize) {
            Some(glyph) => *glyph,
            None => self.rest.get(&c).copied(),
        }
        .ok_or(Error::Unsupported("missing glyph"))
    }
}

impl From<StandardFont> for Font {
    fn from(value: StandardFont) -> Self {
        Self(FaceKind::Standard(value))
    }
}

pub(super) fn standard_bytes(face: StandardFont, text: &str) -> Result<Cow<'_, [u8]>> {
    face.encode_checked(text)
        .ok_or(Error::Unsupported("standard font character"))
}
impl Font {
    /// Measures a single unshaped line in points.
    /// # Errors
    /// Rejects oversized lines and characters outside the font.
    pub fn width(&self, text: &str, size: f64) -> Result<f64> {
        super::valid(&[size])?;
        if size <= 0. || text.len() > 65535 {
            return Err(Error::Limit("text size"));
        }
        match &self.0 {
            FaceKind::Standard(face) => Ok(face.text_width(&standard_bytes(*face, text)?, size)),
            FaceKind::Embedded(_, _, map) => {
                let mut units = 0.;
                for c in text.chars() {
                    units += f64::from(map.get(c)?.1);
                }
                Ok(units * size / 1000.)
            }
        }
    }
    pub(super) fn encode<'a>(
        &self,
        b: &mut Builder,
        text: &'a str,
    ) -> Result<(ObjectId, Cow<'a, [u8]>)> {
        match &self.0 {
            FaceKind::Standard(face) => {
                b.refuse_when_tagging("fonts that are not embedded in a tagged document")?;
                let bytes = standard_bytes(*face, text)?;
                let id = *b.standard[*face as usize].get_or_insert_with(|| face.add_to(&mut b.pdf));
                Ok((id, bytes))
            }
            FaceKind::Embedded(owner, id, map) => {
                if !std::sync::Arc::ptr_eq(owner, &b.owner) {
                    return Err(Error::Invalid("foreign font".into()));
                }
                b.pdf.get_dictionary(*id)?;
                let mut bytes = Vec::with_capacity(2 * text.len());
                for c in text.chars() {
                    bytes.extend_from_slice(&map.get(c)?.0.to_be_bytes());
                }
                Ok((*id, Cow::Owned(bytes)))
            }
        }
    }
}

fn unicode_map(entries: &[(u16, &str)]) -> Vec<u8> {
    let mut out = String::with_capacity(512 + entries.len() * 24);
    out.push_str("/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /Adobe-Identity-UCS def /CMapType 2 def\n1 begincodespacerange <0000> <FFFF> endcodespacerange\n");
    for chunk in entries.chunks(100) {
        let _ = writeln!(out, "{} beginbfchar", chunk.len());
        for &(cid, ch) in chunk {
            let _ = write!(out, "<{cid:04X}> <");
            for unit in ch.encode_utf16() {
                let _ = write!(out, "{unit:04X}");
            }
            out.push_str(">\n");
        }
        out.push_str("endbfchar\n");
    }
    out.push_str("endcmap CMapName currentdict /CMap defineresource pop end end");
    out.into_bytes()
}

impl Builder {
    /// Embeds the characters in a supplied repertoire from a TrueType or CFF face.
    /// # Errors
    /// Rejects missing glyphs, ambiguous mappings and unsupported font programs.
    pub fn embed_font(&mut self, data: &[u8], repertoire: &str) -> Result<Font> {
        if data.len() > 16 << 20 || repertoire.is_empty() || repertoire.len() > 32768 {
            return Err(Error::Limit("font input"));
        }
        self.charge(data.len() + repertoire.len() * 32 + 65536)?;
        let face = Face::parse(
            data,
            pdfc_font::Limits {
                max_input_bytes: 16 << 20,
                max_decompressed_bytes: 32 << 20,
                ..Default::default()
            },
        )
        .map_err(|_| Error::Unsupported("font format"))?;
        let mut glyphs = BTreeMap::new();
        for (start, ch) in repertoire.char_indices() {
            let gid = face
                .glyph_for_char(ch)
                .filter(|g| g.0 != 0)
                .ok_or(Error::Unsupported("missing glyph"))?;
            if glyphs
                .insert(gid.0, (ch, start))
                .is_some_and(|old| old.0 != ch)
            {
                return Err(Error::Unsupported("aliased glyphs"));
            }
        }
        if glyphs.len() > 8192 {
            return Err(Error::Limit("font repertoire"));
        }
        self.charge(glyphs.len() * 256)?;
        let ids: Vec<_> = glyphs.keys().copied().map(GlyphId).collect();
        let subset = face
            .subset_static(
                &ids,
                &SubsetOptions {
                    cff_to_cid: true,
                    ..SubsetOptions::default()
                },
            )
            .map_err(|_| Error::Unsupported("font subset"))?;
        self.charge(subset.data.len())?;
        let mut widths = Vec::with_capacity(2 * ids.len());
        let mut entries = Vec::with_capacity(ids.len());
        let mut map = BTreeMap::new();
        for (old, (ch, start)) in glyphs {
            let cid = subset
                .new_glyph(GlyphId(old))
                .ok_or(Error::Unsupported("subset mapping"))?
                .0;
            let width = face.pdf_width(GlyphId(old));
            widths.extend([u32::from(cid).into(), Object::Array(vec![width.into()])]);
            entries.push((cid, &repertoire[start..start + ch.len_utf8()]));
            map.insert(ch, (cid, width));
        }
        let id = self.install_subset(&face, subset, widths, &entries);
        let map = Box::new(Repertoire::new(map));
        Ok(Font(FaceKind::Embedded(self.owner.clone(), id, map)))
    }

    fn install_subset(
        &mut self,
        face: &Face<'_>,
        subset: pdfc_font::Subset,
        widths: Vec<Object<'static>>,
        entries: &[(u16, &str)],
    ) -> ObjectId {
        let ttf = subset.format == SubsetFormat::TrueType;
        let name = self.subset_name(face);
        let descriptor = self.descriptor(face, &name, subset.data, ttf);
        let mut child = Dictionary::with_capacity(8);
        child.set("Type", Object::name("Font"));
        child.set(
            "Subtype",
            Object::name(if ttf { "CIDFontType2" } else { "CIDFontType0" }),
        );
        if ttf {
            child.set("CIDToGIDMap", Object::name("Identity"));
        }
        child.set("BaseFont", name.clone());
        child.set("FontDescriptor", descriptor);
        child.set("W", widths);
        child.set(
            "CIDSystemInfo",
            Dictionary::from_iter([
                ("Registry", Object::string_literal("Adobe")),
                ("Ordering", Object::string_literal("Identity")),
                ("Supplement", 0.into()),
            ]),
        );
        let child = self.pdf.add_object(child);
        let cmap = pdfc_ops::doc::add_content_stream(&mut self.pdf, unicode_map(entries));
        self.pdf.add_object(Dictionary::from_iter([
            ("Type", Object::name("Font")),
            ("Subtype", Object::name("Type0")),
            ("BaseFont", name),
            ("Encoding", Object::name("Identity-H")),
            ("DescendantFonts", Object::Array(vec![child.into()])),
            ("ToUnicode", cmap.into()),
        ]))
    }

    fn subset_name(&self, face: &Face<'_>) -> Object<'static> {
        let mut tag = String::with_capacity(70);
        let mut index = self.pdf.max_id;
        for _ in 0..6 {
            tag.push(char::from(b'A' + (index % 26) as u8));
            index /= 26;
        }
        tag.push('+');
        tag.extend(
            face.postscript_name()
                .unwrap_or_else(|| "Embedded".into())
                .chars()
                .filter(char::is_ascii_graphic)
                .take(63),
        );
        Object::name(tag)
    }
    fn descriptor(
        &mut self,
        face: &Face<'_>,
        name: &Object<'static>,
        data: Vec<u8>,
        ttf: bool,
    ) -> ObjectId {
        let mut file = Dictionary::new();
        if ttf {
            file.set("Length1", data.len());
        } else {
            file.set("Subtype", Object::name("CIDFontType0C"));
        }
        let mut stream = Stream::new(file, data);
        stream.compress(6);
        let program = self.pdf.add_object(stream);
        let m = face.pdf_metrics();
        self.pdf.add_object(Dictionary::from_iter([
            ("Type", Object::name("FontDescriptor")),
            ("FontName", name.clone()),
            ("Flags", m.flags.into()),
            ("FontBBox", Object::Array(m.bbox.map(Object::from).to_vec())),
            ("Ascent", m.ascent.into()),
            ("Descent", m.descent.into()),
            ("CapHeight", m.cap_height.into()),
            ("ItalicAngle", m.italic_angle.into()),
            ("StemV", m.stem_v.into()),
            (if ttf { "FontFile2" } else { "FontFile3" }, program.into()),
        ]))
    }
}

fn font_error(error: pdfc_font::FontError) -> Error {
    match error {
        pdfc_font::FontError::LimitExceeded(reason) => Error::Limit(reason),
        pdfc_font::FontError::Unsupported(reason) => Error::Unsupported(reason),
        other => Error::Invalid(other.to_string()),
    }
}

fn shape_error(error: pdfc_shape::Error) -> Error {
    use pdfc_shape::Error as Shape;
    match error {
        Shape::Font(e) => font_error(e),
        Shape::Limit => Error::Limit("text layout"),
        Shape::MissingGlyph => Error::Unsupported("missing glyph"),
        Shape::InvalidCluster => Error::Invalid("invalid text cluster".into()),
        Shape::AmbiguousGlyph => Error::Unsupported("ambiguous glyph mapping"),
        Shape::Unsupported => Error::Unsupported("text layout"),
    }
}

const SUBSET_GLYPHS: usize = 8192;
const FONT_BYTES_MAX: usize = 16 << 20;
const LAYOUT_TEXT_BYTES_MAX: usize = 65_536;
const LAYOUT_LINES_MAX: usize = 256;
const LAYOUT_RUNS_MAX: usize = 256;
const LAYOUT_GLYPHS_MAX: usize = 65_536;
const MAX_UNICODE_UNITS: usize = 64;
const MAX_ACTUAL_TEXT_UNITS: usize = 65_535;

type FaceTables = Vec<(Tag, usize, usize)>;

fn face_tables(face: &Face<'_>) -> FaceTables {
    let base = face.data().as_ptr() as usize;
    let mut tags = face.table_tags();
    tags.sort_unstable();
    let mut out = Vec::with_capacity(tags.len());
    for tag in tags {
        if let Some(slice) = face.table(tag) {
            let offset = (slice.as_ptr() as usize).saturating_sub(base);
            out.push((tag, offset, slice.len()));
        }
    }
    out
}

pub(super) struct ShapedSubset {
    id: ObjectId,
    source: Vec<u8>,
    tables: FaceTables,
    program_bytes: usize,
    // Sorted by original glyph ID. Matching source bytes and table offsets also fixes widths.
    mappings: Vec<(u16, u16, Option<String>)>,
}

impl ShapedSubset {
    fn lookup(&self, gid: u16) -> Option<(u16, Option<&str>)> {
        let index = self
            .mappings
            .binary_search_by_key(&gid, |entry| entry.0)
            .ok()?;
        let (_, cid, text) = &self.mappings[index];
        Some((*cid, text.as_deref()))
    }

    fn covers(&self, source: &[u8], tables: &FaceTables, clusters: &[(u16, &str)]) -> bool {
        self.source == source
            && self.tables == *tables
            && clusters
                .iter()
                .all(|&(gid, text)| self.lookup(gid).is_some_and(|(_, old)| old == Some(text)))
    }

    fn covers_glyphs(&self, source: &[u8], tables: &FaceTables, gids: &[u16]) -> bool {
        self.source == source
            && self.tables == *tables
            && gids.iter().all(|&gid| self.lookup(gid).is_some())
    }
}

#[derive(Clone, Copy, Debug)]
enum LayoutKind<'a> {
    Runs(&'a [pdfc_shape::VisualRun]),
    Lines {
        lines: &'a [pdfc_shape::Line],
        line_height: f64,
    },
    Run {
        run: &'a pdfc_shape::Run,
        rtl: bool,
    },
}

/// Borrowed source text and shaped layout for [`Builder::draw_layout`].
///
/// Construct from [`pdfc_shape::shape_paragraph`] with [`Self::from_layout`],
/// from one [`pdfc_shape::Line`] with [`Self::from_line`], from
/// [`pdfc_shape::shape_bidi`] with [`Self::from_runs`], or from
/// [`pdfc_shape::shape_complex`] / [`pdfc_shape::shape`] with
/// [`Self::from_run`].
#[derive(Clone, Copy, Debug)]
pub struct TextLayout<'a> {
    text: &'a str,
    kind: LayoutKind<'a>,
}

impl<'a> TextLayout<'a> {
    /// Pairs source text with visual runs for one baseline from [`pdfc_shape::shape_bidi`].
    #[must_use]
    pub const fn from_runs(text: &'a str, runs: &'a [pdfc_shape::VisualRun]) -> Self {
        Self {
            text,
            kind: LayoutKind::Runs(runs),
        }
    }

    /// Pairs source text with one shaped line from [`pdfc_shape::shape_paragraph`].
    #[must_use]
    pub fn from_line(text: &'a str, line: &'a pdfc_shape::Line) -> Self {
        Self::from_runs(text, &line.runs)
    }

    /// Pairs source text with all lines from [`pdfc_shape::shape_paragraph`],
    /// stepping downward by `line_height` points between consecutive baselines.
    #[must_use]
    pub fn from_layout(text: &'a str, layout: &'a pdfc_shape::Layout, line_height: f64) -> Self {
        Self {
            text,
            kind: LayoutKind::Lines {
                lines: &layout.lines,
                line_height,
            },
        }
    }

    /// Pairs source text with a single shaped run from [`pdfc_shape::shape_complex`]
    /// or [`pdfc_shape::shape`]. When `rtl` is `true`, the run is shifted right
    /// by its total advance so `origin` remains the left edge of the baseline.
    #[must_use]
    pub const fn from_run(text: &'a str, run: &'a pdfc_shape::Run, rtl: bool) -> Self {
        Self {
            text,
            kind: LayoutKind::Run { run, rtl },
        }
    }
}

struct PlacedGlyph {
    gid: u16,
    px: f64,
    py: f64,
    adv_pt: f64,
}

struct ClusterSpan<'a> {
    range: Range<usize>,
    text: &'a str,
    glyphs: Range<usize>,
    first_pos: [f64; 2],
    baseline_y: Option<f64>,
    last_end: [f64; 2],
    force_actual: bool,
    use_actual: bool,
}

#[derive(Clone, Copy)]
enum UnicodeCandidate<'a> {
    Single(&'a str),
    Conflict,
}

fn write_actual_text(out: &mut String, text: &str) {
    out.push_str(" /Span << /ActualText <FEFF");
    for unit in text.encode_utf16() {
        let _ = write!(out, "{unit:04X}");
    }
    out.push_str("> >> BDC");
}

fn update_span_end(
    baseline_y: &mut Option<f64>,
    last_end: &mut [f64; 2],
    g: &PlacedGlyph,
    size: f64,
) {
    if g.adv_pt != 0. {
        match *baseline_y {
            None => {
                *baseline_y = Some(g.py);
                *last_end = [g.px + g.adv_pt, g.py];
            }
            Some(base_y) if (g.py - base_y).abs() <= 0.25 * size => {
                *last_end = [g.px + g.adv_pt, g.py];
            }
            Some(_) => {}
        }
    }
}

#[derive(Clone, Copy)]
enum Layout<'a> {
    Latin(&'a [pdfc_font::Feature]),
    Arabic,
}

impl Builder {
    /// Shapes a horizontal Latin line at a baseline origin in points.
    /// Compatible runs share a TrueType subset on the page. Pass an empty feature
    /// slice for defaults, or disable a feature with e.g. `Feature::new(b"liga", 0)`.
    /// # Errors
    /// Rejects invalid geometry, malformed fonts, missing or ambiguous glyphs,
    /// unsupported layouts and runs exceeding the font or document budget.
    #[allow(clippy::too_many_arguments)]
    pub fn shaped_text(
        &mut self,
        i: usize,
        data: &[u8],
        size: f64,
        [x, y]: [f64; 2],
        color: super::Color,
        text: &str,
        features: &[pdfc_font::Feature],
    ) -> Result<()> {
        self.draw_shaped(i, data, size, [x, y], color, text, Layout::Latin(features))
    }

    /// Draws one logical-order Arabic word from a right-hand baseline origin.
    /// Only beh, teh, alef and dal are supported, without marks or controls.
    /// Compatible runs share a page subset and retain logical reading order.
    /// # Errors
    /// Rejects invalid geometry, unsupported words, missing joining forms,
    /// malformed or unsupported fonts and runs over the document budget.
    pub fn arabic_text(
        &mut self,
        i: usize,
        data: &[u8],
        size: f64,
        right: [f64; 2],
        color: super::Color,
        word: &str,
    ) -> Result<()> {
        self.draw_shaped(i, data, size, right, color, word, Layout::Arabic)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_shaped(
        &mut self,
        i: usize,
        data: &[u8],
        size: f64,
        [x, y]: [f64; 2],
        color: super::Color,
        text: &str,
        layout: Layout<'_>,
    ) -> Result<()> {
        const FONT_BYTES: usize = 16 << 20;
        const RUN_BYTES: usize = 65536;

        const MAX_UNICODE_UNITS: usize = 128 / 2;
        let page = self.page(i)?;
        super::valid(&[size, x, y])?;
        let paint = super::paint(color, false)?;
        if size <= 0. {
            return Err(Error::Invalid("text size".into()));
        }
        if data.len() > FONT_BYTES
            || text.len() > RUN_BYTES
            || matches!(layout, Layout::Latin(features) if features.len() > 64)
        {
            return Err(Error::Limit("shaped text input"));
        }
        self.charge(data.len() + text.len() * 32 + 65536)?;
        let face = Face::parse(
            data,
            pdfc_font::Limits {
                max_input_bytes: FONT_BYTES,
                max_decompressed_bytes: FONT_BYTES,
                max_layout_chars: RUN_BYTES,
                ..Default::default()
            },
        )
        .map_err(font_error)?;
        if face.outline_format() != OutlineFormat::TrueType {
            return Err(Error::Unsupported("shaping requires TrueType outlines"));
        }
        let run = match layout {
            Layout::Latin(features) => pdfc_shape::shape(&face, text, features),
            Layout::Arabic => pdfc_shape::shape_arabic(&face, text),
        }
        .map_err(shape_error)?;
        if run.glyphs.is_empty() {
            return Ok(());
        }
        // rg and Tf take five operands, then each Tm/Tj pair takes seven.
        // Check before installing a subset. draw commits the charge on success.
        let operands = 5 + 7 * run.glyphs.len();
        self.pages[i].after_operands(operands)?;
        let scale = size / f64::from(face.units_per_em());
        let mut clusters = Vec::new();
        clusters
            .try_reserve_exact(run.glyphs.len())
            .map_err(|_| Error::Limit("text clusters"))?;
        for g in &run.glyphs {
            super::valid(&[x + g.x as f64 * scale, y + g.y as f64 * scale])?;
            let cluster = text
                .get(g.cluster.clone())
                .ok_or_else(|| Error::Invalid("invalid text cluster".into()))?;
            if cluster.encode_utf16().count() > MAX_UNICODE_UNITS {
                return Err(Error::Limit("ToUnicode destination"));
            }
            clusters.push((g.glyph.0, cluster));
        }
        // The planner guarantees one Unicode mapping per glyph within a run.
        clusters.sort_unstable_by_key(|entry| entry.0);
        clusters.dedup_by_key(|entry| entry.0);
        // The subset also includes glyph zero and any composite dependencies.
        if clusters.len() >= SUBSET_GLYPHS {
            return Err(Error::Limit("subset glyphs"));
        }
        self.charge(clusters.len() * 256 + run.glyphs.len() * 80)?;
        let face_data = face.data();
        let tables = face_tables(&face);
        let index = if let Some(index) = self.pages[i]
            .shaped
            .iter()
            .position(|cached| cached.covers(face_data, &tables, &clusters))
        {
            index
        } else {
            self.check_font_capacity(page)?;
            self.pages[i]
                .shaped
                .try_reserve(1)
                .map_err(|_| Error::Limit("page fonts"))?;
            let mappings: Vec<(u16, Option<&str>)> =
                clusters.iter().map(|&(gid, s)| (gid, Some(s))).collect();
            let cached = self.embed_shaped(i, face_data, tables, &face, &mappings, false)?;
            self.ensure_resource(page, cached.id, b"Font", "F")?;
            let index = self.pages[i].shaped.len();
            self.pages[i].shaped.push(cached);
            index
        };
        let cached = &self.pages[i].shaped[index];
        let id = cached.id;
        let mut ops = String::new();
        ops.try_reserve(run.glyphs.len() * 80)
            .map_err(|_| Error::Limit("text commands"))?;
        for g in run.glyphs {
            let px = x + g.x as f64 * scale;
            let py = y + g.y as f64 * scale;
            let (code, _) = cached
                .lookup(g.glyph.0)
                .ok_or(Error::Unsupported("subset mapping"))?;
            let _ = write!(ops, " 1 0 0 1 {px:.6} {py:.6} Tm <{code:04X}> Tj");
        }
        let name = &self.resources[&(page, id)];
        self.draw(i, operands, &format!("{paint} BT {name} {size} Tf{ops} ET"))
    }

    /// Draws a shaped layout from [`pdfc_shape`] at `origin` in points.
    ///
    /// Subsets `face` by glyph ID (supporting TrueType, CFF and static CFF2
    /// default outlines), positions every glyph from its visual run origin and
    /// glyph offset, and preserves logical source text using `ToUnicode` for
    /// simple single-glyph mappings and `/ActualText` marked-content spans for
    /// complex clusters (multi-glyph clusters, marks, ligatures, Arabic and
    /// Indic clusters, repeated glyphs with distinct text, or bidi jumps).
    ///
    /// Compatible calls on the same page reuse an existing subset font when it
    /// already covers every required glyph ID, emitting `/ActualText` wherever
    /// a glyph's text differs from the subset's `ToUnicode` mapping.
    ///
    /// # Errors
    /// Rejects invalid pages, coordinates, sizes, line heights or colours;
    /// unsupported font formats; missing or out-of-range glyphs; invalid or
    /// overlapping cluster/run ranges; or exceeded glyph, operand, font or
    /// document budgets.
    #[allow(clippy::too_many_lines)]
    pub fn draw_layout(
        &mut self,
        page: usize,
        face: &Face<'_>,
        layout: TextLayout<'_>,
        origin: [f64; 2],
        size: f64,
        color: super::Color,
    ) -> Result<()> {
        let page_id = self.page(page)?;
        let [x, y] = origin;
        super::valid(&[size, x, y])?;
        if size <= 0. {
            return Err(Error::Invalid("text size".into()));
        }
        let paint = super::paint(color, false)?;
        let font_data = face.data();
        if font_data.len() > FONT_BYTES_MAX || layout.text.len() > LAYOUT_TEXT_BYTES_MAX {
            return Err(Error::Limit("layout input"));
        }
        if face.outline_format() == OutlineFormat::None {
            return Err(Error::Unsupported("font outlines"));
        }
        let upm = face.units_per_em();
        if upm == 0 {
            return Err(Error::Invalid("units per em".into()));
        }
        let scale = size / f64::from(upm);
        let num_glyphs = face.num_glyphs();

        let mut all_glyphs: Vec<PlacedGlyph> = Vec::new();
        let mut clusters: Vec<ClusterSpan<'_>> = Vec::new();
        let mut total_runs = 0usize;

        let mut push_line = |line_y: f64,
                             line_range: Range<usize>,
                             runs: &[(Range<usize>, i64, &[pdfc_shape::Glyph])]|
         -> Result<()> {
            super::valid(&[line_y])?;
            if layout.text.get(line_range.clone()).is_none() {
                return Err(Error::Invalid("invalid line range".into()));
            }
            if total_runs.saturating_add(runs.len()) > LAYOUT_RUNS_MAX {
                return Err(Error::Limit("layout runs"));
            }
            let mut ordered: Vec<(Range<usize>, i64, &[pdfc_shape::Glyph])> = Vec::new();
            ordered
                .try_reserve_exact(runs.len())
                .map_err(|_| Error::Limit("layout runs"))?;
            for &(ref range, run_origin, glyphs) in runs {
                total_runs = total_runs.saturating_add(1);
                if total_runs > LAYOUT_RUNS_MAX {
                    return Err(Error::Limit("layout runs"));
                }
                if range.start < line_range.start
                    || range.end > line_range.end
                    || layout.text.get(range.clone()).is_none()
                {
                    return Err(Error::Invalid("invalid run range".into()));
                }
                if !glyphs.is_empty() {
                    ordered.push((range.clone(), run_origin, glyphs));
                }
            }
            // Emit runs in logical source order while keeping visual positions.
            ordered.sort_by_key(|entry| entry.0.start);
            for pair in ordered.windows(2) {
                if pair[0].0.end > pair[1].0.start {
                    return Err(Error::Invalid("overlapping runs".into()));
                }
            }

            let line_cluster_start = clusters.len();
            for (run_range, run_origin, glyphs) in ordered {
                if all_glyphs.len().saturating_add(glyphs.len()) > LAYOUT_GLYPHS_MAX {
                    return Err(Error::Limit("layout glyphs"));
                }
                all_glyphs
                    .try_reserve(glyphs.len())
                    .map_err(|_| Error::Limit("layout glyphs"))?;
                let mut current: Option<ClusterSpan<'_>> = None;
                for g in glyphs {
                    if g.glyph.0 == 0 {
                        return Err(Error::Unsupported("missing glyph"));
                    }
                    if g.glyph.0 >= num_glyphs {
                        return Err(Error::Invalid("glyph out of range".into()));
                    }
                    if g.cluster.start >= g.cluster.end
                        || g.cluster.start < run_range.start
                        || g.cluster.end > run_range.end
                    {
                        return Err(Error::Invalid("invalid text cluster".into()));
                    }
                    let text = layout
                        .text
                        .get(g.cluster.clone())
                        .ok_or_else(|| Error::Invalid("invalid text cluster".into()))?;
                    let gx = run_origin
                        .checked_add(g.x)
                        .ok_or_else(|| Error::Invalid("glyph coordinate".into()))?;
                    let px = x + gx as f64 * scale;
                    let py = line_y + g.y as f64 * scale;
                    super::valid(&[px, py])?;
                    let adv_pt = f64::from(face.pdf_width(g.glyph)) * size / 1000.;
                    let placed = PlacedGlyph {
                        gid: g.glyph.0,
                        px,
                        py,
                        adv_pt,
                    };
                    let glyph_idx = all_glyphs.len();
                    match &mut current {
                        Some(span) if span.range == g.cluster => {
                            all_glyphs.push(placed);
                            span.glyphs.end = glyph_idx + 1;
                            span.force_actual = true;
                            update_span_end(
                                &mut span.baseline_y,
                                &mut span.last_end,
                                &all_glyphs[glyph_idx],
                                size,
                            );
                        }
                        Some(span) if g.cluster.start < span.range.end => {
                            return Err(Error::Invalid("invalid text cluster".into()));
                        }
                        _ => {
                            if let Some(finished) = current.take() {
                                clusters
                                    .try_reserve(1)
                                    .map_err(|_| Error::Limit("text clusters"))?;
                                clusters.push(finished);
                            }
                            let baseline_y = (placed.adv_pt != 0.).then_some(placed.py);
                            let last_end = [placed.px + placed.adv_pt, placed.py];
                            let first_pos = [placed.px, placed.py];
                            all_glyphs.push(placed);
                            current = Some(ClusterSpan {
                                range: g.cluster.clone(),
                                text,
                                glyphs: glyph_idx..glyph_idx + 1,
                                first_pos,
                                baseline_y,
                                last_end,
                                force_actual: text.chars().count() > 1,
                                use_actual: false,
                            });
                        }
                    }
                }
                if let Some(finished) = current {
                    clusters
                        .try_reserve(1)
                        .map_err(|_| Error::Limit("text clusters"))?;
                    clusters.push(finished);
                }
            }

            // Coalesce contiguous same-line clusters across non-whitespace
            // bidi or vertical jumps so text extraction does not insert
            // spurious spaces or newlines.
            if clusters.len() > line_cluster_start + 1 {
                let mut write = line_cluster_start;
                for read in line_cluster_start + 1..clusters.len() {
                    let should_merge = {
                        let prev = &clusters[write];
                        let next = &clusters[read];
                        if prev.range.end == next.range.start {
                            let dx = next.first_pos[0] - prev.last_end[0];
                            let dy = next.first_pos[1] - prev.last_end[1];
                            let gap_space = dx > 0.15 * size
                                && !prev.text.ends_with(' ')
                                && !next.text.starts_with(' ');
                            let gap_line = dy.abs() > 0.45 * size;
                            if gap_space || gap_line {
                                let combined = &layout.text[prev.range.start..next.range.end];
                                combined.encode_utf16().count() <= MAX_ACTUAL_TEXT_UNITS
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    };
                    if should_merge {
                        let next_end = clusters[read].range.end;
                        let next_glyphs = clusters[read].glyphs.clone();
                        let prev = &mut clusters[write];
                        prev.range.end = next_end;
                        prev.text = &layout.text[prev.range.clone()];
                        prev.glyphs.end = next_glyphs.end;
                        prev.force_actual = true;
                        for g in &all_glyphs[next_glyphs] {
                            update_span_end(&mut prev.baseline_y, &mut prev.last_end, g, size);
                        }
                    } else {
                        write += 1;
                        if write != read {
                            clusters.swap(write, read);
                        }
                    }
                }
                clusters.truncate(write + 1);
            }
            Ok(())
        };

        match layout.kind {
            LayoutKind::Runs(runs) => {
                if runs.len() > LAYOUT_RUNS_MAX {
                    return Err(Error::Limit("layout runs"));
                }
                let mut adapted = Vec::new();
                adapted
                    .try_reserve_exact(runs.len())
                    .map_err(|_| Error::Limit("layout runs"))?;
                for r in runs {
                    adapted.push((r.range.clone(), r.origin, r.run.glyphs.as_slice()));
                }
                push_line(y, 0..layout.text.len(), &adapted)?;
            }
            LayoutKind::Lines { lines, line_height } => {
                if lines.len() > LAYOUT_LINES_MAX {
                    return Err(Error::Limit("layout lines"));
                }
                super::valid(&[line_height])?;
                if lines.len() > 1 && line_height <= 0. {
                    return Err(Error::Invalid("line height".into()));
                }
                let mut seen_runs = 0usize;
                for line in lines {
                    seen_runs = seen_runs.saturating_add(line.runs.len());
                    if seen_runs > LAYOUT_RUNS_MAX {
                        return Err(Error::Limit("layout runs"));
                    }
                }
                let mut adapted = Vec::new();
                for (line_idx, line) in lines.iter().enumerate() {
                    let line_y = y - line_idx as f64 * line_height;
                    adapted.clear();
                    adapted
                        .try_reserve(line.runs.len())
                        .map_err(|_| Error::Limit("layout runs"))?;
                    for r in &line.runs {
                        adapted.push((r.range.clone(), r.origin, r.run.glyphs.as_slice()));
                    }
                    push_line(line_y, line.range.clone(), &adapted)?;
                }
            }
            LayoutKind::Run { run, rtl } => {
                let run_origin = if rtl { run.advance } else { 0 };
                let single = [(0..layout.text.len(), run_origin, run.glyphs.as_slice())];
                push_line(y, 0..layout.text.len(), &single)?;
            }
        }

        if all_glyphs.is_empty() {
            return Ok(());
        }

        let mut gids = Vec::new();
        gids.try_reserve_exact(all_glyphs.len())
            .map_err(|_| Error::Limit("subset glyphs"))?;
        gids.extend(all_glyphs.iter().map(|g| g.gid));
        gids.sort_unstable();
        gids.dedup();
        if gids.len() >= SUBSET_GLYPHS {
            return Err(Error::Limit("subset glyphs"));
        }

        let mut candidates: BTreeMap<u16, UnicodeCandidate<'_>> = BTreeMap::new();
        for c in &clusters {
            if c.glyphs.len() == 1 && c.text.encode_utf16().count() <= MAX_UNICODE_UNITS {
                let gid = all_glyphs[c.glyphs.start].gid;
                candidates
                    .entry(gid)
                    .and_modify(|slot| {
                        if !matches!(*slot, UnicodeCandidate::Single(old) if old == c.text) {
                            *slot = UnicodeCandidate::Conflict;
                        }
                    })
                    .or_insert(UnicodeCandidate::Single(c.text));
            }
        }

        let tables = face_tables(face);
        let cached_index = self.pages[page]
            .shaped
            .iter()
            .position(|cached| cached.covers_glyphs(font_data, &tables, &gids));

        let mut actual_spans = 0usize;
        let mut actual_utf16_units = 0usize;
        for c in &mut clusters {
            let mapped_matches = if c.force_actual || c.glyphs.len() != 1 {
                false
            } else {
                let gid = all_glyphs[c.glyphs.start].gid;
                if let Some(idx) = cached_index {
                    self.pages[page].shaped[idx]
                        .lookup(gid)
                        .and_then(|(_, text)| text)
                        == Some(c.text)
                } else {
                    matches!(
                        candidates.get(&gid),
                        Some(UnicodeCandidate::Single(text)) if *text == c.text
                    )
                }
            };
            c.use_actual = !mapped_matches;
            if c.use_actual {
                let units = c.text.encode_utf16().count();
                if units > MAX_ACTUAL_TEXT_UNITS {
                    return Err(Error::Limit("ActualText"));
                }
                actual_spans += 1;
                actual_utf16_units = actual_utf16_units.saturating_add(units);
            }
        }

        // rg (3) + Tf (2), each Tm/Tj pair (7), each BDC (3).
        let operands = 5usize
            .checked_add(7 * all_glyphs.len())
            .and_then(|n| n.checked_add(3 * actual_spans))
            .ok_or(Error::Limit("operand objects"))?;
        self.pages[page].after_operands(operands)?;

        let ops_estimate = all_glyphs
            .len()
            .saturating_mul(80)
            .saturating_add(actual_spans.saturating_mul(48))
            .saturating_add(actual_utf16_units.saturating_mul(4));
        let upfront_cost = gids
            .len()
            .saturating_mul(256)
            .saturating_add(ops_estimate)
            .saturating_add(if cached_index.is_some() { 512 } else { 65_536 });
        if self.remaining
            < upfront_cost
                .saturating_add(ops_estimate)
                .saturating_add(512)
        {
            return Err(Error::Limit("document budget"));
        }

        let index = if let Some(idx) = cached_index {
            self.charge(gids.len().saturating_mul(32))?;
            idx
        } else {
            self.check_font_capacity(page_id)?;
            self.pages[page]
                .shaped
                .try_reserve(1)
                .map_err(|_| Error::Limit("page fonts"))?;
            self.charge(gids.len().saturating_mul(256).saturating_add(65_536))?;
            let mut mappings = Vec::new();
            mappings
                .try_reserve_exact(gids.len())
                .map_err(|_| Error::Limit("subset mappings"))?;
            for &gid in &gids {
                let unicode = match candidates.get(&gid) {
                    Some(UnicodeCandidate::Single(text)) => Some(*text),
                    _ => None,
                };
                mappings.push((gid, unicode));
            }
            let cached = self.embed_shaped(page, font_data, tables, face, &mappings, true)?;
            self.ensure_resource(page_id, cached.id, b"Font", "F")?;
            let idx = self.pages[page].shaped.len();
            self.pages[page].shaped.push(cached);
            idx
        };

        let cached = &self.pages[page].shaped[index];
        let id = cached.id;
        let mut ops = String::new();
        ops.try_reserve(ops_estimate)
            .map_err(|_| Error::Limit("text commands"))?;
        for c in &clusters {
            if c.use_actual {
                write_actual_text(&mut ops, c.text);
            }
            for g in &all_glyphs[c.glyphs.clone()] {
                let (code, _) = cached
                    .lookup(g.gid)
                    .ok_or(Error::Unsupported("subset mapping"))?;
                let _ = write!(ops, " 1 0 0 1 {:.6} {:.6} Tm <{code:04X}> Tj", g.px, g.py);
            }
            if c.use_actual {
                ops.push_str(" EMC");
            }
        }
        let name = &self.resources[&(page_id, id)];
        self.draw(
            page,
            operands,
            &format!("{paint} BT {name} {size} Tf{ops} ET"),
        )
    }

    // Count existing page resources too, including inherited and unshaped fonts.
    // The renderer permits 32 programs and the extractor permits 64 fonts.
    pub(super) fn check_font_capacity(&self, mut page: ObjectId) -> Result<()> {
        for _ in 0..=pdfc_core::MAX_PAGE_TREE_DEPTH {
            let dict = self.pdf.get_dictionary(page)?;
            if dict.has(b"Resources") {
                let resources = dict.get_deref(b"Resources", &self.pdf)?.as_dict()?;
                if resources.has(b"Font")
                    && resources.get_deref(b"Font", &self.pdf)?.as_dict()?.len() >= 32
                {
                    return Err(Error::Limit("font programs"));
                }
                return Ok(());
            }
            if !dict.has(b"Parent") {
                return Ok(());
            }
            page = dict.get(b"Parent")?.as_reference()?;
        }
        Err(Error::Limit("page tree depth"))
    }

    fn embed_shaped(
        &mut self,
        i: usize,
        data: &[u8],
        tables: FaceTables,
        face: &Face<'_>,
        clusters: &[(u16, Option<&str>)],
        allow_cff: bool,
    ) -> Result<ShapedSubset> {
        let mut ids = Vec::new();
        ids.try_reserve_exact(clusters.len())
            .map_err(|_| Error::Limit("subset glyphs"))?;
        ids.extend(clusters.iter().map(|&(gid, _)| GlyphId(gid)));
        let options = SubsetOptions {
            cff_to_cid: allow_cff,
            ..SubsetOptions::default()
        };
        let subset = if allow_cff {
            face.subset_static(&ids, &options)
        } else {
            face.subset(&ids, &options)
        }
        .map_err(font_error)?;
        if subset.num_glyphs() > SUBSET_GLYPHS {
            return Err(Error::Limit("subset glyphs"));
        }
        let program_bytes = subset.data.len();
        let used: usize = self.pages[i]
            .shaped
            .iter()
            .map(|cache| cache.program_bytes)
            .sum();
        if program_bytes > 16 << 20 || used + program_bytes > 32 << 20 {
            return Err(Error::Limit("font program bytes"));
        }
        self.charge(program_bytes)?;
        let cid = |gid| {
            subset
                .new_glyph(gid)
                .map(|g| g.0)
                .ok_or(Error::Unsupported("subset mapping"))
        };
        let mut widths = Vec::new();
        widths
            .try_reserve_exact(2 * ids.len())
            .map_err(|_| Error::Limit("subset widths"))?;
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(ids.len())
            .map_err(|_| Error::Limit("subset mappings"))?;
        let mut mappings = Vec::new();
        mappings
            .try_reserve_exact(ids.len())
            .map_err(|_| Error::Limit("subset mappings"))?;
        for &(old, cluster) in clusters {
            let code = cid(GlyphId(old))?;
            widths.extend([
                u32::from(code).into(),
                Object::Array(vec![face.pdf_width(GlyphId(old)).into()]),
            ]);
            if let Some(text) = cluster {
                entries.push((code, text));
            }
            mappings.push((old, code, cluster.map(str::to_owned)));
        }
        let mut source = Vec::new();
        source
            .try_reserve_exact(data.len())
            .map_err(|_| Error::Limit("font input"))?;
        source.extend_from_slice(data);
        let id = self.install_subset(face, subset, widths, &entries);
        Ok(ShapedSubset {
            id,
            source,
            tables,
            program_bytes,
            mappings,
        })
    }
}
