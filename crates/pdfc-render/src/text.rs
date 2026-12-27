//! Text state machine and font metric/CMap/Type 3 decoder for rendering.
//!
//! Mirrors `pdfc-text`'s exact horizontal placement for Type 1, TrueType and
//! Type 0 fonts, and adds Type 3 (`CharProcs`) support plus explicit `ET`
//! notification for text clipping modes 4–7.

use pdfc_content::{Context, data, invalid, matrix, numbers};
use pdfc_core::{
    Dictionary, Document, Error, Object, Result, Stream,
    content::{ContentLimits, Operation, parse_program},
};
use pdfc_encoding::pdf::{BuiltinEncoding as Encoding, GlyphList, glyph_name_to_unicode};
use pdfc_ops::std14::StandardFont;
use pdfc_raster::{Point, Transform};
use pdfc_text::{Glyph, Source};
use std::collections::BTreeMap;
use std::sync::OnceLock;

type Code = (u8, u32);

#[derive(Default)]
struct CMap {
    spaces: Vec<(Code, u32)>,
    unicode: BTreeMap<Code, String>,
    cid: BTreeMap<Code, u16>,
}

fn code(bytes: &[u8]) -> Result<Code> {
    if !(1..=4).contains(&bytes.len()) {
        return Err(invalid("CMap code width"));
    }
    Ok((
        bytes.len() as u8,
        bytes.iter().fold(0, |v, &b| v << 8 | u32::from(b)),
    ))
}

fn utf16(bytes: &[u8], offset: u32) -> Result<String> {
    if bytes.is_empty() || bytes.len() > 128 || !bytes.len().is_multiple_of(2) {
        return Err(invalid("CMap UTF-16"));
    }
    let mut words = [0u16; 64];
    for (word, pair) in words.iter_mut().zip(bytes.as_chunks::<2>().0) {
        *word = u16::from_be_bytes([pair[0], pair[1]]);
    }
    let end = bytes.len() / 2;
    let last = &mut words[end - 1];
    *last = last
        .checked_add(u16::try_from(offset).map_err(|_| invalid("Unicode range"))?)
        .ok_or(invalid("Unicode range"))?;
    String::from_utf16(&words[..end]).map_err(|_| invalid("invalid Unicode"))
}

impl CMap {
    fn next(&self, bytes: &[u8], default: u8) -> Result<Code> {
        if self.spaces.is_empty() {
            return code(bytes.get(..default as usize).ok_or(invalid("short code"))?);
        }
        for &(start, end) in &self.spaces {
            if let Some(prefix) = bytes.get(..start.0 as usize) {
                let key = code(prefix)?;
                if (start.1..=end).contains(&key.1) {
                    return Ok(key);
                }
            }
        }
        Err(invalid("outside CMap code space"))
    }

    fn read(stream: &Stream<'_>, entries: &mut u32) -> Result<Self> {
        if stream.dict.has(b"UseCMap") {
            return Err(invalid("unsupported inherited CMap"));
        }
        let mut map = Self::default();
        let limits = ContentLimits {
            max_operations: 8192,
            max_operands: 65536,
            max_nesting: 8,
        };
        if stream.content.len() > 2 << 20 {
            return Err(Error::Limit("encoded CMap"));
        }
        let mut operands = 200_000;
        for op in parse_program(&data(stream, 1 << 20)?, &limits, &mut operands)? {
            let kind = op.operator.as_slice();
            let stride = match kind {
                b"endcodespacerange" | b"endbfchar" | b"endcidchar" => 2,
                b"endbfrange" | b"endcidrange" => 3,
                b"usecmap" | b"endnotdefrange" | b"endnotdefchar" => {
                    return Err(invalid("unsupported CMap operator"));
                }
                b"def"
                    if op.operands.first().and_then(|o| o.as_name().ok()) == Some(b"WMode")
                        && op.operands.get(1).and_then(|o| o.as_i64().ok()) != Some(0) =>
                {
                    return Err(invalid("vertical CMap"));
                }
                _ => continue,
            };
            if op.operands.len() % stride != 0 {
                return Err(invalid("CMap arity"));
            }
            for row in op.operands.chunks_exact(stride) {
                map.row(kind, row, entries)?;
            }
        }
        Ok(map)
    }

    fn row(&mut self, kind: &[u8], row: &[Object<'_>], entries: &mut u32) -> Result<()> {
        let start = code(row[0].as_str()?)?;
        let end = if row.len() == 3 || kind == b"endcodespacerange" {
            code(row[1].as_str()?)?
        } else {
            start
        };
        if start.0 != end.0 || start > end {
            return Err(invalid("CMap range"));
        }
        if kind == b"endcodespacerange" {
            if self.spaces.len() >= 64 {
                return Err(Error::Limit("code spaces"));
            }
            for &(other, limit) in &self.spaces {
                let bits = 8 * (start.0.saturating_sub(other.0));
                let shift = 8 * (other.0.saturating_sub(start.0));
                if start.1 >> bits <= limit >> shift && other.1 >> shift <= end.1 >> bits {
                    return Err(invalid("ambiguous code space"));
                }
            }
            self.spaces.push((start, end.1));
            return Ok(());
        }
        let count = (end.1 - start.1)
            .checked_add(1)
            .ok_or(Error::Limit("CMap range"))?;
        *entries = entries
            .checked_sub(count)
            .ok_or(Error::Limit("font entries"))?;
        let dest = &row[row.len() - 1];
        if let Object::Array(items) = dest
            && items.len() != count as usize
        {
            return Err(invalid("bfrange cardinality"));
        }
        for i in 0..count {
            let key = (start.0, start.1 + i);
            if kind.starts_with(b"endcid") {
                let cid = dest
                    .as_i64()?
                    .checked_add(i64::from(i))
                    .and_then(|n| u16::try_from(n).ok())
                    .ok_or(invalid("CID"))?;
                self.cid.insert(key, cid);
            } else {
                let value = match dest {
                    Object::Array(a) => utf16(
                        a.get(i as usize)
                            .ok_or(invalid("short bfrange"))?
                            .as_str()?,
                        0,
                    )?,
                    _ => utf16(dest.as_str()?, i)?,
                };
                self.unicode.insert(key, value);
            }
        }
        Ok(())
    }
}

struct Builtin {
    text: String,
    name: Option<&'static str>,
    win_ansi: u8,
}

fn builtin(encoding: Encoding) -> &'static [Builtin; 256] {
    static TABLES: [OnceLock<[Builtin; 256]>; 8] = [const { OnceLock::new() }; 8];
    TABLES[encoding as usize].get_or_init(|| {
        std::array::from_fn(|index| {
            let b = index as u8;
            let c = encoding.to_char(b);
            Builtin {
                text: c.map_or_else(String::new, |c| c.to_string()),
                name: encoding.glyph_name(b),
                win_ansi: c
                    .and_then(|c| Encoding::WinAnsi.code_for_char(c))
                    .unwrap_or(b),
            }
        })
    })
}

pub(super) struct Type3Face<'a> {
    pub font_matrix: Transform,
    pub char_procs: &'a Dictionary<'a>,
    pub resources: Option<&'a Dictionary<'a>>,
    pub names: BTreeMap<u8, String>,
    pub widths: BTreeMap<u8, f32>,
}

enum FaceKind<'a> {
    Outline(OutlineFace<'a>),
    Type3(Type3Face<'a>),
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct FaceInfo {
    pub flags: u32,
    pub weight: Option<f32>,
    pub std14: Option<StandardFont>,
}

#[derive(Default)]
struct OutlineFace<'a> {
    builtin: Option<(&'static [f32; 256], &'static [Builtin; 256])>,
    unicode: CMap,
    codes: Option<CMap>,
    composite: bool,
    symbolic: bool,
    names: BTreeMap<u8, String>,
    widths: BTreeMap<u16, f32>,
    default: f32,
    gids: Option<Vec<u8>>,
    file: Option<&'a Stream<'a>>,
    base: &'a [u8],
    info: FaceInfo,
}

struct Symbol<'a> {
    len: u8,
    code: u32,
    text: &'a str,
    width: f32,
    gid: Option<u16>,
    name: Option<&'a str>,
}

impl<'a> FaceKind<'a> {
    fn read(doc: &'a Document<'a>, font: &'a Dictionary<'a>, budget: &mut u32) -> Result<Self> {
        if font.len() > 128 {
            return Err(Error::Limit("font dictionary"));
        }
        let subtype = font.get(b"Subtype")?.as_name()?;
        if subtype == b"Type3" {
            return Self::read_type3(doc, font).map(Self::Type3);
        }
        let mut face = OutlineFace::default();
        let enc = if font.has(b"Encoding") {
            Some(font.get_deref(b"Encoding", doc)?)
        } else {
            None
        };
        face.base = font
            .get(b"BaseFont")
            .and_then(Object::as_name)
            .unwrap_or_default();
        if face.base.len() > 256 {
            return Err(Error::Limit("font name"));
        }
        face.info.std14 = StandardFont::from_name(face.base);
        match subtype {
            b"Type0" => {
                face.composite = true;
                match enc {
                    Some(Object::Name(n)) if n == b"Identity-H" => {}
                    Some(Object::Stream(s)) => face.codes = Some(CMap::read(s, budget)?),
                    _ => return Err(invalid("unsupported composite encoding")),
                }
                let [first] = font
                    .get_deref(b"DescendantFonts", doc)?
                    .as_array()?
                    .as_slice()
                else {
                    return Err(invalid("descendant font"));
                };
                let d = doc.dereference(first).as_dict()?;
                face.cid_widths(doc, d, budget)?;
                if let Ok(o) = d.get_deref(b"CIDToGIDMap", doc) {
                    if let Object::Stream(s) = o {
                        face.gids = Some(data(s, 131_072)?);
                    } else if o.as_name()? != b"Identity" {
                        return Err(invalid("CIDToGIDMap"));
                    }
                }
                face.read_descriptor(doc, d)?;
            }
            b"TrueType" | b"Type1" | b"MMType1" => {
                face.read_descriptor(doc, font)?;
                face.simple(doc, font, enc)?;
            }
            _ => return Err(invalid("unsupported font subtype")),
        }
        if font.has(b"ToUnicode") {
            let mut map = CMap::read(font.get_deref(b"ToUnicode", doc)?.as_stream()?, budget)?;
            if face.composite {
                face.unicode = map;
            } else {
                face.unicode.unicode.append(&mut map.unicode);
            }
        }
        Ok(Self::Outline(face))
    }

    fn read_type3(doc: &'a Document<'a>, font: &'a Dictionary<'a>) -> Result<Type3Face<'a>> {
        let font_matrix = matrix(font.get_deref(b"FontMatrix", doc)?.as_array()?)?;
        if !font_matrix.is_finite() {
            return Err(invalid("Type 3 FontMatrix"));
        }
        if font.has(b"FontBBox") {
            let _ = numbers::<4>(font.get_deref(b"FontBBox", doc)?.as_array()?)?;
        }
        let char_procs = font.get_deref(b"CharProcs", doc)?.as_dict()?;
        if char_procs.len() > 1024 {
            return Err(Error::Limit("Type 3 CharProcs"));
        }
        let resources = if font.has(b"Resources") {
            Some(font.get_deref(b"Resources", doc)?.as_dict()?)
        } else {
            None
        };
        let mut names = BTreeMap::new();
        let enc = font.get_deref(b"Encoding", doc)?;
        match enc {
            Object::Name(n) => {
                let encoding =
                    Encoding::for_pdf_name(n).ok_or(invalid("unsupported Type 3 encoding"))?;
                for b in 0..=255u8 {
                    if let Some(name) = encoding.glyph_name(b) {
                        names.insert(b, name.to_owned());
                    }
                }
            }
            Object::Dictionary(d) => {
                if let Ok(base) = d.get_deref(b"BaseEncoding", doc) {
                    let encoding = Encoding::for_pdf_name(base.as_name()?)
                        .ok_or(invalid("unsupported Type 3 encoding"))?;
                    for b in 0..=255u8 {
                        if let Some(name) = encoding.glyph_name(b) {
                            names.insert(b, name.to_owned());
                        }
                    }
                }
                if let Ok(diff) = d.get_deref(b"Differences", doc) {
                    let items = diff.as_array()?;
                    if items.len() > 512 {
                        return Err(Error::Limit("font differences"));
                    }
                    let mut index = 256i64;
                    for o in items {
                        if let Ok(n) = o.as_i64() {
                            index = n;
                            continue;
                        }
                        let name =
                            std::str::from_utf8(o.as_name()?).map_err(|_| invalid("glyph name"))?;
                        if name.len() > 128 {
                            return Err(Error::Limit("glyph name"));
                        }
                        names.insert(
                            u8::try_from(index).map_err(|_| invalid("difference index"))?,
                            name.to_owned(),
                        );
                        index += 1;
                    }
                }
            }
            _ => return Err(invalid("Type 3 encoding")),
        }
        let mut widths = BTreeMap::new();
        if font.has(b"Widths") {
            let first = font.get_deref(b"FirstChar", doc)?.as_i64()?;
            let arr = font.get_deref(b"Widths", doc)?.as_array()?;
            if !(0..=255).contains(&first) || arr.len() > 256 - first as usize {
                return Err(invalid("Type 3 widths"));
            }
            for (i, o) in arr.iter().enumerate() {
                let w = doc.dereference(o).as_f64()? as f32;
                if !w.is_finite() {
                    return Err(invalid("Type 3 width"));
                }
                widths.insert(first as u8 + i as u8, w);
            }
        }
        Ok(Type3Face {
            font_matrix,
            char_procs,
            resources,
            names,
            widths,
        })
    }
}

impl<'a> OutlineFace<'a> {
    fn read_descriptor(
        &mut self,
        doc: &'a Document<'a>,
        metrics: &'a Dictionary<'a>,
    ) -> Result<()> {
        if !metrics.has(b"FontDescriptor") {
            return Ok(());
        }
        let d = metrics.get_deref(b"FontDescriptor", doc)?.as_dict()?;
        for key in [b"FontFile2".as_slice(), b"FontFile3", b"FontFile"] {
            if d.has(key) {
                self.file = Some(d.get_deref(key, doc)?.as_stream()?);
                break;
            }
        }
        if d.has(b"Flags")
            && let Ok(v) = d.get_deref(b"Flags", doc).and_then(Object::as_i64)
        {
            self.info.flags = v as u32;
        }
        if d.has(b"FontWeight")
            && let Ok(w) = d.get_deref(b"FontWeight", doc).and_then(Object::as_f64)
        {
            let w = w as f32;
            if w.is_finite() {
                self.info.weight = Some(w);
            }
        }
        if !self.composite && d.has(b"MissingWidth") {
            self.default = d.get_deref(b"MissingWidth", doc)?.as_f64()? as f32;
        }
        Ok(())
    }

    fn simple(
        &mut self,
        doc: &Document<'_>,
        font: &Dictionary<'_>,
        enc: Option<&Object<'_>>,
    ) -> Result<()> {
        let standard = self.info.std14;
        let metric_std14 = if let Some(s) = standard {
            Some(s)
        } else if !font.has(b"Widths") {
            if self.file.is_some() {
                return Err(invalid("simple font widths"));
            }
            Some(crate::fonts::std14_for_class(self.base, &self.info))
        } else {
            None
        };
        if enc.is_some_and(|o| !matches!(o, Object::Name(_) | Object::Dictionary(_))) {
            return Err(invalid("simple font encoding"));
        }
        let dict = enc.and_then(|o| o.as_dict().ok());
        let base = dict
            .and_then(|d| d.get(b"BaseEncoding").ok())
            .or(enc.filter(|o| o.as_name().is_ok()));
        let encoding = match base {
            Some(n) => {
                Encoding::for_pdf_name(n.as_name()?).ok_or(invalid("unsupported encoding"))?
            }
            None => match standard {
                Some(StandardFont::Symbol) => Encoding::Symbol,
                Some(StandardFont::ZapfDingbats) => Encoding::ZapfDingbats,
                _ => Encoding::Standard,
            },
        };
        if let Some(diff) = dict.and_then(|d| d.get_deref(b"Differences", doc).ok()) {
            let items = diff.as_array()?;
            if items.len() > 512 {
                return Err(Error::Limit("font differences"));
            }
            let mut index = 256;
            for o in items {
                if let Ok(n) = o.as_i64() {
                    index = n;
                    continue;
                }
                let name = std::str::from_utf8(o.as_name()?).map_err(|_| invalid("glyph name"))?;
                if name.len() > 128 {
                    return Err(Error::Limit("glyph name"));
                }
                self.names.insert(
                    u8::try_from(index).map_err(|_| invalid("difference index"))?,
                    name.into(),
                );
                index += 1;
            }
        }
        if let Some(face) = metric_std14
            && self.names.is_empty()
            && !font.has(b"Widths")
            && !font.has(b"ToUnicode")
        {
            static WIDTHS: [OnceLock<[f32; 256]>; 14] = [const { OnceLock::new() }; 14];
            let widths = WIDTHS[face as usize]
                .get_or_init(|| std::array::from_fn(|i| f32::from(face.width(i as u8)) / 1000.));
            self.builtin = Some((widths, builtin(encoding)));
            self.symbolic = face.is_symbolic();
            return Ok(());
        }
        self.populate(encoding, metric_std14);
        if font.has(b"Widths") {
            let w = font.get_deref(b"Widths", doc)?;
            let first = font.get(b"FirstChar")?.as_i64()?;
            let widths = w.as_array()?;
            if !(0..=255).contains(&first) || widths.len() > 256 - first as usize {
                return Err(invalid("simple widths"));
            }
            for (i, o) in widths.iter().enumerate() {
                self.widths
                    .insert(first as u16 + i as u16, doc.dereference(o).as_f64()? as f32);
            }
        }
        Ok(())
    }

    fn populate(&mut self, encoding: Encoding, standard: Option<StandardFont>) {
        for b in 0..=255u8 {
            let mut text = String::new();
            if let Some(name) = self.names.get(&b) {
                glyph_name_to_unicode(name, GlyphList::Agl, &mut text);
            } else {
                if let Some(c) = encoding.to_char(b) {
                    text.push(c);
                }
                if let Some(name) = encoding.glyph_name(b) {
                    self.names.insert(b, name.into());
                }
            }
            if let Some(f) = standard {
                let byte = if f.is_symbolic() {
                    b
                } else {
                    text.chars()
                        .next()
                        .and_then(|c| Encoding::WinAnsi.code_for_char(c))
                        .unwrap_or(b)
                };
                self.widths.insert(b.into(), f32::from(f.width(byte)));
            }
            if !text.is_empty() {
                self.unicode.unicode.insert((1, b.into()), text);
            }
        }
    }

    fn cid_widths(
        &mut self,
        doc: &Document<'_>,
        d: &Dictionary<'_>,
        budget: &mut u32,
    ) -> Result<()> {
        self.default = d
            .get_deref(b"DW", doc)
            .and_then(Object::as_f64)
            .unwrap_or(1000.) as f32;
        let Ok(w) = d.get_deref(b"W", doc) else {
            return Ok(());
        };
        let mut iter = w.as_array()?.iter();
        for _ in 0..=65536 {
            let Some(first) = iter.next() else {
                return Ok(());
            };
            let first = u16::try_from(first.as_i64()?).map_err(|_| invalid("first CID"))?;
            let next = doc.dereference(iter.next().ok_or(invalid("CID widths"))?);
            let (count, constant) = if let Ok(list) = next.as_array() {
                (list.len(), None)
            } else {
                let last = u16::try_from(next.as_i64()?).map_err(|_| invalid("last CID"))?;
                (
                    usize::from(last.checked_sub(first).ok_or(invalid("CID order"))?) + 1,
                    Some(iter.next().ok_or(invalid("CID width"))?),
                )
            };
            if count == 0 || count > 65536 - usize::from(first) {
                return Err(invalid("CID range"));
            }
            *budget = budget
                .checked_sub(count as u32)
                .ok_or(Error::Limit("widths"))?;
            for i in 0..count {
                let value = if let Some(o) = constant {
                    o
                } else {
                    &next.as_array()?[i]
                };
                self.widths
                    .insert(first + i as u16, doc.dereference(value).as_f64()? as f32);
            }
        }
        Err(Error::Limit("width runs"))
    }

    fn symbol(&self, bytes: &[u8]) -> Result<Symbol<'_>> {
        if let Some((widths, table)) = self.builtin {
            let byte = bytes[0];
            let glyph = &table[usize::from(byte)];
            let metric = if self.symbolic { byte } else { glyph.win_ansi };
            return Ok(Symbol {
                len: 1,
                code: byte.into(),
                text: &glyph.text,
                width: widths[usize::from(metric)],
                gid: None,
                name: glyph.name,
            });
        }
        let key = if let Some(c) = &self.codes {
            c.next(bytes, 2)?
        } else {
            self.unicode
                .next(bytes, if self.composite { 2 } else { 1 })?
        };
        let cid = if let Some(c) = &self.codes {
            *c.cid.get(&key).ok_or(invalid("unmapped CID"))?
        } else {
            u16::try_from(key.1).map_err(|_| invalid("character code"))?
        };
        let gid = if let Some(g) = &self.gids {
            let pos = usize::from(cid) * 2;
            let pair = g.get(pos..pos + 2).ok_or(invalid("short glyph map"))?;
            Some(u16::from_be_bytes([pair[0], pair[1]]))
        } else {
            self.composite.then_some(cid)
        };
        let text = self.unicode.unicode.get(&key).map_or("", String::as_str);
        let width = self.widths.get(&cid).copied().unwrap_or(self.default) / 1000.;
        if !width.is_finite() {
            return Err(invalid("glyph width"));
        }
        Ok(Symbol {
            len: key.0,
            code: key.1,
            text,
            width,
            gid,
            name: self.names.get(&(cid as u8)).map(String::as_str),
        })
    }
}

#[derive(Clone, Copy)]
pub(super) struct TextStyle {
    font: Option<usize>,
    size: f32,
    scale: f32,
    word: f32,
    spacing: f32,
    rise: f32,
    leading: f32,
    mode: u8,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            font: None,
            size: 0.0,
            scale: 1.0,
            word: 0.0,
            spacing: 0.0,
            rise: 0.0,
            leading: 0.0,
            mode: 0,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Position {
    line: Transform,
    text: Transform,
    pub active: bool,
}

impl Position {
    pub(super) fn reset(active: bool) -> Self {
        Self {
            line: Transform::IDENTITY,
            text: Transform::IDENTITY,
            active,
        }
    }

    fn shift(&mut self, x: f32, y: f32) {
        self.line = Transform::translate(x, y).then(self.line);
        self.text = self.line;
    }

    fn advance(&mut self, x: f32) {
        self.text = Transform::translate(x, 0.0).then(self.text);
    }
}

/// Callback target for decoded glyphs, Type 3 `CharProcs`, and `BT`/`ET` boundaries.
pub(super) enum TextAction<'doc, 'tmp> {
    BeginText,
    EndText,
    OutlineGlyph(Glyph<&'tmp str>, Source<'tmp>, &'tmp FaceInfo),
    Type3Glyph {
        stream: &'doc Stream<'doc>,
        resources: Option<&'doc Dictionary<'doc>>,
        matrix: Transform,
        mode: u8,
    },
}

/// Shared font table and per-page text budgets across streams, forms, annotations and patterns.
#[derive(Default)]
pub(super) struct TextFonts<'a> {
    faces: Vec<(&'a Dictionary<'a>, FaceKind<'a>)>,
    entries: u32,
    glyphs: u32,
    bytes: usize,
}

impl<'a> TextFonts<'a> {
    pub(super) fn new() -> Self {
        Self {
            faces: Vec::with_capacity(8),
            entries: 131_072,
            glyphs: 250_000,
            bytes: 4 << 20,
        }
    }

    fn select(&mut self, ctx: Context<'a>, name: &[u8]) -> Result<usize> {
        let d = ctx
            .resource(b"Font", name)
            .ok_or(invalid("unresolved font"))?
            .as_dict()?;
        if let Some(i) = self.faces.iter().position(|(key, _)| std::ptr::eq(*key, d)) {
            return Ok(i);
        }
        if self.faces.len() >= 64 {
            return Err(Error::Limit("fonts"));
        }
        let face = FaceKind::read(ctx.doc, d, &mut self.entries)?;
        self.faces.push((d, face));
        Ok(self.faces.len() - 1)
    }
}

/// Text state for one stream execution (saved/restored across `q`/`Q` and forms).
pub(super) struct TextState {
    pub style: TextStyle,
    pub pos: Position,
    stack: Vec<(TextStyle, Position)>,
}

impl TextState {
    pub(super) fn new() -> Self {
        Self {
            style: TextStyle::default(),
            pos: Position::reset(false),
            stack: Vec::with_capacity(32),
        }
    }

    pub(super) fn save(&mut self, is_form: bool) -> Result<()> {
        if self.stack.len() >= 256 {
            return Err(Error::Limit("total stack depth"));
        }
        self.stack.push((self.style, self.pos));
        if is_form {
            self.pos = Position::reset(false);
        }
        Ok(())
    }

    pub(super) fn restore(&mut self, is_form: bool) -> Result<()> {
        let (style, pos) = self
            .stack
            .pop()
            .ok_or(invalid("unbalanced graphics state"))?;
        self.style = style;
        if is_form {
            if self.pos.active {
                return Err(invalid("unterminated form text"));
            }
            self.pos = pos;
        }
        Ok(())
    }

    pub(super) fn finish(&self) -> Result<()> {
        if self.pos.active {
            return Err(invalid("unterminated text"));
        }
        debug_assert!(self.stack.is_empty());
        Ok(())
    }

    /// Attempts to handle `op` as a text operator; returns `Ok(true)` if handled.
    pub(super) fn handle<'a>(
        &mut self,
        ctx: Context<'a>,
        op: &Operation,
        fonts: &mut TextFonts<'a>,
        mut on_action: impl FnMut(TextAction<'a, '_>) -> Result<()>,
    ) -> Result<bool> {
        let a = op.operands.as_slice();
        let kind = op.operator.as_slice();
        let one = || numbers::<1>(a).map(|[v]| v);
        if !self.pos.active
            && matches!(
                kind,
                b"Tm" | b"T*" | b"Td" | b"TD" | b"TJ" | b"Tj" | b"'" | b"\""
            )
        {
            return Err(invalid("text outside BT"));
        }
        match kind {
            b"BT" => {
                if self.pos.active {
                    return Err(invalid("nested BT"));
                }
                self.pos = Position::reset(true);
                on_action(TextAction::BeginText)?;
            }
            b"ET" => {
                if !self.pos.active {
                    return Err(invalid("unmatched ET"));
                }
                self.pos.active = false;
                on_action(TextAction::EndText)?;
            }
            b"Tf" => {
                let [name, size] = a else {
                    return Err(invalid("Tf"));
                };
                let size = size.as_f64()? as f32;
                if !size.is_finite() {
                    return Err(invalid("Tf size"));
                }
                let id = fonts.select(ctx, name.as_name()?)?;
                self.style.font = Some(id);
                self.style.size = size;
            }
            b"Tm" => {
                self.pos.line = matrix(a)?;
                self.pos.text = self.pos.line;
            }
            b"Td" | b"TD" => {
                let [x, y] = numbers(a)?;
                if kind == b"TD" {
                    self.style.leading = -y;
                }
                self.pos.shift(x, y);
            }
            b"T*" => self.pos.shift(0.0, -self.style.leading),
            b"TL" => self.style.leading = one()?,
            b"Tz" => self.style.scale = one()? / 100.0,
            b"Ts" => self.style.rise = one()?,
            b"Tw" => self.style.word = one()?,
            b"Tc" => self.style.spacing = one()?,
            b"Tr" => {
                let n = one()?;
                if !(0.0..=7.0).contains(&n) || n.fract() != 0.0 {
                    return Err(invalid("Tr"));
                }
                self.style.mode = n as u8;
            }
            b"TJ" => {
                let [array] = a else {
                    return Err(invalid("TJ"));
                };
                for o in array.as_array()? {
                    if let Ok(v) = o.as_f64() {
                        self.pos
                            .advance(-v as f32 * self.style.size * self.style.scale / 1000.0);
                    } else {
                        self.show(ctx, o.as_str()?, fonts, &mut on_action)?;
                    }
                }
            }
            b"Tj" | b"'" | b"\"" => {
                let text = if kind == b"\"" {
                    let [w, c, t] = a else {
                        return Err(invalid("quote"));
                    };
                    self.style.word = w.as_f64()? as f32;
                    self.style.spacing = c.as_f64()? as f32;
                    t
                } else {
                    let [t] = a else {
                        return Err(invalid("text operand"));
                    };
                    t
                };
                if kind != b"Tj" {
                    self.pos.shift(0.0, -self.style.leading);
                }
                self.show(ctx, text.as_str()?, fonts, &mut on_action)?;
            }
            _ => return Ok(false),
        }
        if !self.pos.text.is_finite() {
            return Err(invalid("text position overflow"));
        }
        Ok(true)
    }

    fn show<'a>(
        &mut self,
        ctx: Context<'a>,
        mut bytes: &[u8],
        fonts: &mut TextFonts<'a>,
        on_action: &mut impl FnMut(TextAction<'a, '_>) -> Result<()>,
    ) -> Result<()> {
        let s = self.style;
        let font_id = s.font.ok_or(invalid("no font selected"))?;
        match &fonts.faces[font_id].1 {
            FaceKind::Outline(_) => {
                for _ in 0..bytes.len() {
                    if bytes.is_empty() {
                        break;
                    }
                    fonts.glyphs = fonts.glyphs.checked_sub(1).ok_or(Error::Limit("glyphs"))?;
                    let FaceKind::Outline(face) = &fonts.faces[font_id].1 else {
                        unreachable!();
                    };
                    let symbol = face.symbol(bytes)?;
                    fonts.bytes = fonts
                        .bytes
                        .checked_sub(symbol.text.len())
                        .ok_or(Error::Limit("text bytes"))?;
                    let word = if symbol.len == 1 && symbol.code == 32 {
                        s.word
                    } else {
                        0.0
                    };
                    let dx = (symbol.width * s.size + s.spacing + word) * s.scale;
                    let baseline = self.pos.text.then(ctx.matrix);
                    let m = Transform::new(s.size * s.scale, 0.0, 0.0, s.size, 0.0, s.rise)
                        .then(baseline);
                    let advance = baseline.apply_vector(Point::new(dx, 0.0));
                    if !m.is_finite() || !advance.is_finite() {
                        return Err(invalid("text overflow"));
                    }
                    let glyph = Glyph {
                        ctm: ctx.matrix,
                        text: symbol.text,
                        matrix: m,
                        advance,
                        code: symbol.code,
                        mode: s.mode,
                        width: symbol.width,
                    };
                    let source = Source {
                        base: face.base,
                        file: face.file,
                        gid: symbol.gid,
                        name: symbol.name,
                    };
                    on_action(TextAction::OutlineGlyph(glyph, source, &face.info))?;
                    self.pos.advance(dx);
                    debug_assert!((1..=4).contains(&symbol.len));
                    bytes = &bytes[symbol.len as usize..];
                }
            }
            FaceKind::Type3(_) => {
                if bytes.len() > fonts.glyphs as usize {
                    return Err(Error::Limit("glyphs"));
                }
                // Collect glyph descriptors before invoking CharProcs so fonts can be borrowed mutably during CharProc execution.
                let mut items = Vec::with_capacity(bytes.len());
                {
                    let FaceKind::Type3(t3) = &fonts.faces[font_id].1 else {
                        unreachable!();
                    };
                    for &byte in bytes {
                        fonts.glyphs = fonts.glyphs.checked_sub(1).ok_or(Error::Limit("glyphs"))?;
                        let raw_width = t3.widths.get(&byte).copied().unwrap_or(0.0);
                        let em_width = t3.font_matrix.apply_vector(Point::new(raw_width, 0.0)).x;
                        let stream = match t3.names.get(&byte) {
                            Some(name) if t3.char_procs.has(name.as_bytes()) => Some(
                                t3.char_procs
                                    .get_deref(name.as_bytes(), ctx.doc)?
                                    .as_stream()?,
                            ),
                            _ => None,
                        };
                        items.push((byte, em_width, stream, t3.font_matrix, t3.resources));
                    }
                }
                for (byte, em_width, stream, font_matrix, resources) in items {
                    let word = if byte == 32 { s.word } else { 0.0 };
                    let dx = (em_width * s.size + s.spacing + word) * s.scale;
                    let baseline = self.pos.text.then(ctx.matrix);
                    let trm = Transform::new(s.size * s.scale, 0.0, 0.0, s.size, 0.0, s.rise)
                        .then(baseline);
                    let glyph_ctm = font_matrix.then(trm);
                    if !glyph_ctm.is_finite() {
                        return Err(invalid("Type 3 text overflow"));
                    }
                    if let Some(stream) = stream {
                        on_action(TextAction::Type3Glyph {
                            stream,
                            resources: resources.or_else(|| ctx.resources()),
                            matrix: glyph_ctm,
                            mode: s.mode,
                        })?;
                    }
                    self.pos.advance(dx);
                }
            }
        }
        Ok(())
    }
}
