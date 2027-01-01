use crate::cmap::{Codes, Map};
use crate::cmaps::{self, CjkOrdering, UnicodeTable};
use crate::table::{Span, Table, Texts};
use pdfc_content::{data, invalid};
use pdfc_core::{Dictionary, Document, Error, Object, Result, Stream};
use pdfc_encoding::pdf::{BuiltinEncoding as Encoding, GlyphList, glyph_name_to_unicode};
use pdfc_ops::std14::StandardFont;
use std::sync::OnceLock;

struct Builtin {
    text: String,
    name: Option<&'static str>,
    win_ansi: u8,
    identity: bool,
}

// These tables depend only on Annex D. Never store document data in them.
fn builtin(encoding: Encoding) -> &'static [Builtin; 256] {
    static TABLES: [OnceLock<[Builtin; 256]>; 8] = [const { OnceLock::new() }; 8];
    TABLES[encoding as usize].get_or_init(|| {
        std::array::from_fn(|index| {
            let b = index as u8;
            let c = encoding.to_char(b);
            Builtin {
                text: c.map_or_else(String::new, |c| c.to_string()),
                name: encoding.glyph_name(b),
                identity: (32..127).contains(&b) && c == Some(char::from(b)),
                win_ansi: c
                    .and_then(|c| Encoding::WinAnsi.code_for_char(c))
                    .unwrap_or(b),
            }
        })
    })
}

/// What a one-byte font says of each code.
struct Simple<'a> {
    texts: Texts,
    glyphs: [SimpleGlyph<'a>; 256],
}

#[derive(Clone, Copy, Default)]
struct SimpleGlyph<'a> {
    text: Span,
    name: Option<&'a str>,
    /// Thousandths of an em. The font's missing width stands in for none.
    width: Option<f32>,
}

#[derive(Default)]
pub(super) struct Face<'a> {
    builtin: Option<(&'static [f32; 256], &'static [Builtin; 256])>,
    simple: Option<Box<Simple<'a>>>,
    unicode: Map,
    codes: Option<Codes>,
    utf16_codes: bool,
    cid_unicode: Option<&'static UnicodeTable>,
    composite: bool,
    symbolic: bool,
    widths: Table<u16, f32>,
    default: f32,
    gids: Option<Vec<u8>>,
    pub file: Option<&'a Stream<'a>>,
    pub base: &'a [u8],
}

impl<'a> Simple<'a> {
    /// `names` are the glyph names that differ from the encoding's.
    fn new(
        encoding: Encoding,
        standard: Option<StandardFont>,
        names: &[Option<&'a str>; 256],
    ) -> Result<Self> {
        let mut simple = Self {
            texts: Texts::default(),
            glyphs: [SimpleGlyph::default(); 256],
        };
        for b in 0..=255u8 {
            let differs = names[usize::from(b)];
            let add = |out: &mut String| {
                if let Some(name) = differs {
                    glyph_name_to_unicode(name, GlyphList::Agl, out);
                } else if let Some(c) = encoding.to_char(b) {
                    out.push(c);
                }
                true
            };
            let text = simple.texts.add(add).ok_or(Error::Limit("font text"))?;
            let width = standard.map(|f| {
                let first = simple.texts.get(text).chars().next();
                let byte = if f.is_symbolic() {
                    b
                } else {
                    first
                        .and_then(|c| Encoding::WinAnsi.code_for_char(c))
                        .unwrap_or(b)
                };
                f32::from(f.width(byte))
            });
            simple.glyphs[usize::from(b)] = SimpleGlyph {
                text,
                name: differs.or_else(|| encoding.glyph_name(b)),
                width,
            };
        }
        Ok(simple)
    }

    /// Takes the texts a `/ToUnicode` map gives for one-byte codes.
    fn map_texts(&mut self, map: &Map) -> Result<()> {
        for ((len, code), text) in map.mappings() {
            if len != 1 {
                break;
            }
            let add = |out: &mut String| {
                out.push_str(text);
                true
            };
            let text = self.texts.add(add).ok_or(Error::Limit("font text"))?;
            self.glyphs[code as usize].text = text;
        }
        Ok(())
    }
}

pub(super) enum SymbolText<'a> {
    Borrowed(&'a str),
    Inline([u8; 32], u8),
}

impl SymbolText<'_> {
    pub(super) fn as_str(&self) -> &str {
        match self {
            Self::Borrowed(s) => s,
            Self::Inline(buf, len) => std::str::from_utf8(&buf[..usize::from(*len)]).unwrap_or(""),
        }
    }
}

pub(super) struct Symbol<'a> {
    pub len: u8,
    pub code: u32,
    pub text: SymbolText<'a>,
    pub width: f32,
    pub gid: Option<u16>,
    pub name: Option<&'a str>,
}
impl<'a> Face<'a> {
    pub(super) fn read(
        doc: &'a Document<'a>,
        font: &'a Dictionary<'a>,
        budget: &mut u32,
        lossy: bool,
    ) -> Result<Self> {
        if font.len() > 128 {
            return Err(Error::Limit("font dictionary"));
        }
        let mut face = Self::default();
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
        let metrics = match font.get(b"Subtype")?.as_name()? {
            b"Type0" => {
                face.composite = true;
                match enc {
                    Some(Object::Name(n)) if n == b"Identity-H" => {}
                    Some(Object::Stream(s)) => {
                        face.codes = Some(Codes::Embedded(Map::read(s, budget)?));
                    }
                    Some(Object::Name(n)) => {
                        if let Some(pre) = cmaps::encoding_cmap(n)? {
                            *budget = budget.checked_sub(1).ok_or(Error::Limit("font entries"))?;
                            face.codes = Some(Codes::Predefined(pre.table));
                            face.utf16_codes = pre.is_utf16;
                        } else if !lossy {
                            if n.ends_with(b"-V") || n == b"V" || n == b"Identity-V" {
                                return Err(invalid("vertical CMap"));
                            }
                            return Err(invalid("unsupported composite encoding"));
                        }
                    }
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
                let known_encoding = matches!(enc, Some(Object::Stream(_)))
                    || matches!(enc, Some(Object::Name(n)) if n == b"Identity-H")
                    || face.codes.is_some();
                if known_encoding
                    && !face.utf16_codes
                    && let Ok(csi) = d.get_deref(b"CIDSystemInfo", doc).and_then(Object::as_dict)
                    && let Ok(reg) = csi.get_deref(b"Registry", doc).and_then(Object::as_str)
                    && let Ok(ord) = csi.get_deref(b"Ordering", doc).and_then(Object::as_str)
                    && let Some(cjk) = CjkOrdering::from_system_info(reg, ord)
                {
                    face.cid_unicode = Some(cmaps::unicode_cmap(cjk)?);
                }
                d
            }
            b"TrueType" | b"Type1" | b"MMType1" => {
                face.simple(doc, font, enc)?;
                font
            }
            _ => return Err(invalid("unsupported font subtype")),
        };
        if metrics.has(b"FontDescriptor") {
            let d = metrics.get_deref(b"FontDescriptor", doc)?.as_dict()?;
            for key in [b"FontFile2".as_slice(), b"FontFile3", b"FontFile"] {
                if d.has(key) {
                    face.file = Some(d.get_deref(key, doc)?.as_stream()?);
                    break;
                }
            }
            if !face.composite && d.has(b"MissingWidth") {
                face.default = d.get_deref(b"MissingWidth", doc)?.as_f64()? as f32;
            }
        }
        if font.has(b"ToUnicode") {
            let map = Map::read(font.get_deref(b"ToUnicode", doc)?.as_stream()?, budget)?;
            if face.composite {
                face.unicode = map;
            } else if let Some(simple) = &mut face.simple {
                simple.map_texts(&map)?;
            }
        }
        Ok(face)
    }
    fn simple(
        &mut self,
        doc: &'a Document<'a>,
        font: &'a Dictionary<'a>,
        enc: Option<&'a Object<'a>>,
    ) -> Result<()> {
        let standard = StandardFont::from_name(self.base);
        if standard.is_none() && !font.has(b"Widths") {
            return Err(invalid("simple font widths"));
        }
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
        let mut names = [None; 256];
        let mut named = false;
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
                let code = u8::try_from(index).map_err(|_| invalid("difference index"))?;
                names[usize::from(code)] = Some(name);
                named = true;
                index += 1;
            }
        }
        if let Some(face) = standard
            && !named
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
        let mut simple = Box::new(Simple::new(encoding, standard, &names)?);
        if font.has(b"Widths") {
            let w = font.get_deref(b"Widths", doc)?;
            let first = font.get(b"FirstChar")?.as_i64()?;
            let widths = w.as_array()?;
            if !(0..=255).contains(&first) || widths.len() > 256 - first as usize {
                return Err(invalid("simple widths"));
            }
            for (i, o) in widths.iter().enumerate() {
                let width = doc.dereference(o).as_f64()? as f32;
                simple.glyphs[first as usize + i].width = Some(width);
            }
        }
        self.simple = Some(simple);
        Ok(())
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
                self.widths.finish();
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
                let width = doc.dereference(value).as_f64()? as f32;
                self.widths.push(first + i as u16, width);
            }
        }
        Err(Error::Limit("width runs"))
    }
    /// Returns the final origin and advance only if every mapping is
    /// identical to the input and no geometric separator can be inserted.
    pub(super) fn ascii_run(&self, bytes: &[u8], size: f32, mut x: f32) -> Option<(f32, f32)> {
        // Nonnegative widths make the endpoints bound every origin.
        // Within 2^16 em, the rounding errors in (next - x) - dx are
        // below 0.04 em, well inside the 0.2 em separator threshold.
        const ORIGIN_EM_MAX: f32 = 65536.;
        let (widths, table) = self.builtin?;
        if !(0.01..=65536.).contains(&size) || x.abs() > ORIGIN_EM_MAX * size {
            return None;
        }
        let mut last = (x, 0.);
        for &byte in bytes {
            if !table[usize::from(byte)].identity {
                return None;
            }
            // Printable ASCII has the same code in WinAnsi. Use the
            // original arithmetic order, including each rounded advance.
            let dx = widths[usize::from(byte)] * size;
            last = (x, dx);
            x += dx;
        }
        (x <= ORIGIN_EM_MAX * size).then_some(last)
    }
    /// A width in ems, from a width in thousandths when the font has one.
    fn em(&self, width: Option<f32>) -> Result<f32> {
        let em = width.unwrap_or(self.default) / 1000.;
        if !em.is_finite() {
            return Err(invalid("glyph width"));
        }
        Ok(em)
    }
    pub(super) fn symbol(&self, bytes: &[u8]) -> Result<Symbol<'_>> {
        if let Some((widths, table)) = self.builtin {
            let byte = bytes[0];
            let glyph = &table[usize::from(byte)];
            let metric = if self.symbolic { byte } else { glyph.win_ansi };
            return Ok(Symbol {
                len: 1,
                code: byte.into(),
                text: SymbolText::Borrowed(&glyph.text),
                width: widths[usize::from(metric)],
                gid: None,
                name: glyph.name,
            });
        }
        if let Some(simple) = &self.simple {
            let byte = bytes[0];
            let glyph = &simple.glyphs[usize::from(byte)];
            return Ok(Symbol {
                len: 1,
                code: byte.into(),
                text: SymbolText::Borrowed(simple.texts.get(glyph.text)),
                width: self.em(glyph.width)?,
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
            c.cid(key).ok_or(invalid("unmapped CID"))?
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
        let text = if let Some(s) = self.unicode.text(key) {
            SymbolText::Borrowed(s)
        } else if self.utf16_codes {
            decode_utf16_code(key)
        } else if let Some(table) = self.cid_unicode {
            match table.lookup(cid) {
                Some((buf, len)) => SymbolText::Inline(buf, len),
                None => SymbolText::Borrowed(""),
            }
        } else {
            SymbolText::Borrowed("")
        };
        let width = self.em(self.widths.get(cid))?;
        Ok(Symbol {
            len: key.0,
            code: key.1,
            text,
            width,
            gid,
            name: None,
        })
    }
    pub(super) fn symbol_lossy(&self, bytes: &[u8]) -> (Symbol<'_>, bool) {
        if let Ok(sym) = self.symbol(bytes) {
            return (sym, false);
        }
        let preferred = self
            .codes
            .as_ref()
            .and_then(Codes::min_code_len)
            .or_else(|| self.unicode.min_code_len())
            .unwrap_or(if self.composite { 2 } else { 1 });
        let len = usize::from(preferred).clamp(1, bytes.len()) as u8;
        let code = bytes[..usize::from(len)]
            .iter()
            .fold(0u32, |v, &b| (v << 8) | u32::from(b));
        let width = self.default / 1000.;
        let width = if width.is_finite() { width } else { 0. };
        (
            Symbol {
                len,
                code,
                text: SymbolText::Borrowed(""),
                width,
                gid: None,
                name: None,
            },
            true,
        )
    }
}

fn decode_utf16_code(key: (u8, u32)) -> SymbolText<'static> {
    match key.0 {
        2 => {
            let Some(ch) = char::from_u32(key.1) else {
                return SymbolText::Borrowed("");
            };
            let mut buf = [0u8; 32];
            let len = ch.encode_utf8(&mut buf).len() as u8;
            SymbolText::Inline(buf, len)
        }
        4 => {
            let units = [(key.1 >> 16) as u16, key.1 as u16];
            let mut buf = [0u8; 32];
            let mut used = 0usize;
            for res in char::decode_utf16(units) {
                let Ok(ch) = res else {
                    return SymbolText::Borrowed("");
                };
                used += ch.encode_utf8(&mut buf[used..]).len();
            }
            SymbolText::Inline(buf, used as u8)
        }
        _ => SymbolText::Borrowed(""),
    }
}
