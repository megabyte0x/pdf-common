//! Fonts with one-byte codes: Type 1, TrueType and their variants
//! (ISO 32000-2, 9.6).
use super::builtin::Family;
use super::cmap::{CMAP_BYTES_MAX, Ranges, to_unicode};
use super::program::{Program, name_number, name_unicode, same_glyph};
use super::substitute::{NONSYMBOLIC, SYMBOLIC, Substitute, wingdings};
use super::truetype::{CharMap, TrueType};
use super::{Char, Descriptor, Outline, fit};
use crate::doc::Document;
use crate::filter::decode_plain;
use crate::obj::{Dict, Name, Obj};
use crate::path::Dot;
use pdfc_encoding::pdf::BuiltinEncoding;
use std::sync::{Arc, OnceLock};

/// Entries read of a `/Differences` array.
const DIFFERENCES_MAX: usize = 4096;

type Names = [Option<Name>; 256];

/// The glyph names of `/Encoding`.
#[derive(Debug)]
pub(super) struct Encoding {
    /// Whether the dictionary has an encoding at all.
    present: bool,
    base: Option<BuiltinEncoding>,
    differences: Option<Box<Names>>,
}

impl Encoding {
    pub(super) fn read(doc: &Document, font: &Dict) -> Self {
        let mut out = Self {
            present: true,
            base: None,
            differences: None,
        };
        match doc.get(font, b"Encoding") {
            Obj::Name(n) => out.base = BuiltinEncoding::for_pdf_name(n.bytes()),
            Obj::Dict(d) => {
                out.base = doc
                    .get(&d, b"BaseEncoding")
                    .name()
                    .and_then(BuiltinEncoding::for_pdf_name);
                let Some(list) = doc.get(&d, b"Differences").arr().cloned() else {
                    return out;
                };
                let mut names: Box<Names> = Box::new([const { None }; 256]);
                let mut code = 0i64;
                for o in list.iter().take(DIFFERENCES_MAX) {
                    match doc.resolve(o) {
                        Obj::Name(n) => {
                            if let Some(slot) =
                                usize::try_from(code).ok().and_then(|c| names.get_mut(c))
                            {
                                *slot = Some(n);
                            }
                            code = code.saturating_add(1);
                        }
                        o => code = o.int().unwrap_or(code),
                    }
                }
                out.differences = Some(names);
            }
            _ => out.present = false,
        }
        out
    }

    pub(super) fn difference(&self, code: u8) -> Option<&[u8]> {
        let names = self.differences.as_ref()?;
        names[usize::from(code)].as_ref().map(Name::bytes)
    }

    /// The name of a code, in the differences or in the base encoding.
    pub(super) fn name(&self, code: u8) -> Option<&[u8]> {
        self.difference(code)
            .or_else(|| self.base?.glyph_name(code).map(str::as_bytes))
    }
}

#[derive(Debug)]
enum Source {
    Embedded(Arc<Program>),
    Substitute(Box<Substitute>),
}

/// The character map an embedded TrueType font is read through.
#[derive(Clone, Copy, Debug)]
enum Route {
    /// Names to Unicode to the (3, 1) subtable.
    Unicode(CharMap),
    /// Names to Mac OS Roman to the (1, 0) subtable.
    Roman(CharMap),
    /// Codes to a (3, 0) subtable, then names in `post`.
    Symbol,
    /// Names in `post` only.
    Post,
    /// Codes to the subtables, whatever they are.
    Codes,
}

#[derive(Debug)]
pub(super) struct Simple {
    /// NaN where the font's own advance counts.
    widths: Box<[f64; 256]>,
    natural: OnceLock<Box<[OnceLock<f64>; 256]>>,
    encoding: Encoding,
    source: Source,
    route: Route,
    /// The font's own encoding, for CFF.
    codes: OnceLock<Box<[u16; 256]>>,
    unicode: Ranges,
    outlines: Box<[OnceLock<Outline>; 256]>,
    dots: Box<[OnceLock<Option<Dot>>; 256]>,
}

impl Simple {
    pub(super) fn load(
        doc: &Document,
        font: &Dict,
        descriptor: &Descriptor,
        program: Option<Arc<Program>>,
    ) -> Option<Self> {
        let encoding = Encoding::read(doc, font);
        let widths = read_widths(doc, font, descriptor.missing_width);
        let mut route = Route::Codes;
        let source = match program {
            Some(p) => {
                if let Some(t) = p.sfnt() {
                    route = choose_route(t, &encoding, descriptor.flags);
                }
                Source::Embedded(p)
            }
            None => Source::Substitute(Box::new(Substitute::choose(&descriptor.wanted())?)),
        };
        // Names that say nothing may still have a Unicode value.
        let known = |c: u8| {
            encoding
                .difference(c)
                .is_none_or(|n| n == b".notdef" || name_unicode(n).is_some())
        };
        let mut unicode = Ranges::default();
        let substitute = matches!(source, Source::Substitute(_));
        if (substitute
            || (matches!(route, Route::Unicode(_) | Route::Roman(_)) && !(0..=255).all(known)))
            && let Some(s) = doc.get(font, b"ToUnicode").stream()
        {
            unicode = to_unicode(&decode_plain(doc, s, CMAP_BYTES_MAX));
        }
        Some(Self {
            widths,
            natural: OnceLock::new(),
            encoding,
            source,
            route,
            codes: OnceLock::new(),
            unicode,
            outlines: Box::new([const { OnceLock::new() }; 256]),
            dots: Box::new([const { OnceLock::new() }; 256]),
        })
    }

    pub(super) fn decode(&self, text: &[u8], out: &mut Vec<Char>) {
        out.extend(text.iter().map(|&b| {
            let w = self.widths[usize::from(b)];
            Char {
                code: u32::from(b),
                len: 1,
                glyph: u32::from(b),
                width: if w.is_nan() { self.natural(b) } else { w },
                ..Char::default()
            }
        }));
    }

    /// The advance the font program gives to a code.
    fn natural(&self, code: u8) -> f64 {
        let cells = self
            .natural
            .get_or_init(|| Box::new([const { OnceLock::new() }; 256]));
        *cells[usize::from(code)].get_or_init(|| {
            let w = self.glyph(code).and_then(|(p, g)| p.advance(g));
            let w = w.filter(|w| w.is_finite()).unwrap_or(0.0);
            match self.source {
                Source::Embedded(_) => w,
                // The standard fonts have advances of whole thousandths.
                Source::Substitute(ref s) => {
                    let name = self.name_of(s, code);
                    // Nothing is as wide in them as a space.
                    let nothing = name == Some(b".notdef");
                    let space = nothing.then(|| s.by_name(b"space")).flatten();
                    let w = space.and_then(|(p, g)| p.advance(g)).unwrap_or(w);
                    name.and_then(|n| s.standard_width(n))
                        .unwrap_or((w * 1000.0).round() / 1000.0)
                }
            }
        })
    }

    // Known once the outline is.
    pub(super) fn dot(&self, code: u32) -> Option<Option<Dot>> {
        let i = usize::from(u8::try_from(code).ok()?);
        if let Some(d) = self.dots[i].get() {
            return Some(*d);
        }
        let o = self.outlines[i].get()?;
        Some(*self.dots[i].get_or_init(|| o.as_ref().map(|o| o.dot())))
    }

    pub(super) fn outline(&self, code: u32, built: impl Fn(&Outline)) -> Outline {
        let code = u8::try_from(code).ok()?;
        self.outlines[usize::from(code)]
            .get_or_init(|| {
                let o = self.build(code);
                built(&o);
                o
            })
            .clone()
    }

    fn build(&self, code: u8) -> Outline {
        let (program, glyph) = self.glyph(code)?;
        let (mut path, natural) = program.outline(glyph)?;
        if let Source::Substitute(s) = &self.source {
            fit(&mut path, natural, self.widths[usize::from(code)], s.slant);
        }
        super::finished(path)
    }

    /// The program and the glyph a code is drawn with.
    pub(super) fn glyph(&self, code: u8) -> Option<(Arc<Program>, u32)> {
        let p = match &self.source {
            Source::Embedded(p) => p,
            Source::Substitute(s) => return self.substitute_glyph(s, code),
        };
        let glyph = match &**p {
            Program::TrueType(t) => self.truetype_glyph(t, code),
            Program::OpenType(t, c) if c.by_cid => self.truetype_glyph(t, code),
            Program::Type1(t) => self
                .encoding
                .name(code)
                .and_then(|n| named(p, n))
                .or_else(|| {
                    // A name that is not there is not looked up elsewhere.
                    let own = t
                        .code_name(code)
                        .filter(|_| self.encoding.name(code).is_none());
                    own.and_then(|n| named(p, n))
                })
                .or_else(|| t.by_name(b".notdef"))?,
            Program::Cff(c) if c.by_cid => c.cid_glyph(u32::from(code)).unwrap_or(0),
            Program::Cff(c) | Program::OpenType(_, c) => match self.encoding.name(code) {
                Some(n) => named(p, n).unwrap_or(0),
                None => {
                    u32::from(self.codes.get_or_init(|| Box::new(c.encoding()))[usize::from(code)])
                }
            },
        };
        Some((p.clone(), glyph))
    }

    /// The name of a code in a font that is not embedded.
    fn name_of(&self, s: &Substitute, code: u8) -> Option<&[u8]> {
        let built_in = match s.family {
            Family::Symbol => BuiltinEncoding::Symbol,
            Family::Dingbats => BuiltinEncoding::ZapfDingbats,
            _ => BuiltinEncoding::Standard,
        };
        // Symbol fonts keep their encoding whatever the dictionary says.
        let named = match built_in {
            BuiltinEncoding::Standard => self.encoding.name(code),
            _ => self.encoding.difference(code),
        };
        named.or_else(|| built_in.glyph_name(code).map(str::as_bytes))
    }

    fn substitute_glyph(&self, s: &Substitute, code: u8) -> Option<(Arc<Program>, u32)> {
        if s.wingdings && self.encoding.difference(code).is_none() {
            return s.by_unicode(wingdings(code)?);
        }
        let name = self.name_of(s, code);
        if name == Some(b".notdef") {
            return None;
        }
        name.and_then(|n| s.by_name(n))
            .or_else(|| {
                let c = self.unicode.get(u32::from(code)).filter(|&c| c != 0)?;
                s.by_unicode(c)
            })
            .or_else(|| {
                let n = BuiltinEncoding::WinAnsi.glyph_name(code)?;
                s.by_name(n.as_bytes()).filter(|_| name.is_none())
            })
    }

    /// ISO 32000-2, 9.6.5.4, with what readers do beyond it.
    fn truetype_glyph(&self, t: &TrueType, code: u8) -> u32 {
        let c = u32::from(code);
        let name = self.encoding.name(code);
        let by_code = || {
            // Symbol subtables keep their codes in a private area.
            let private = |m: &CharMap| {
                [0, 0xf000, 0xf100, 0xf200]
                    .iter()
                    .find_map(|p| t.lookup(m, p + c))
            };
            t.map(3, 0)
                .and_then(private)
                .or_else(|| t.lookup(t.map(1, 0)?, c))
                .or_else(|| t.lookup(t.unicode_map()?, c))
                .or_else(|| t.maps.iter().find_map(private))
        };
        let post = |n: &[u8]| t.by_name(n).filter(|&g| g != 0);
        let by_name = |n: &[u8]| {
            post(n)
                .or_else(|| same_glyph(n).iter().find_map(|n| post(n)))
                .or_else(|| {
                    let c = self.unicode.get(c).filter(|&c| c != 0)?;
                    t.lookup(t.unicode_map()?, c)
                })
        };
        let numbered = |n: &[u8]| name_number(n).filter(|&g| (g as usize) < t.glyphs);
        let found = match (self.route, name) {
            (Route::Unicode(m), Some(n)) => name_unicode(n)
                .and_then(|u| t.lookup(&m, u).or_else(|| t.lookup(&m, same_character(u)?)))
                .or_else(|| t.lookup(t.map(1, 0)?, roman(n)?))
                .or_else(|| by_name(n))
                .or_else(|| numbered(n)),
            (Route::Roman(m), Some(n)) => roman(n)
                .and_then(|r| t.lookup(&m, r))
                .or_else(|| by_name(n))
                .or_else(|| numbered(n))
                // Some subtables called Roman hold the codes themselves.
                .or_else(|| t.lookup(&m, c)),
            (Route::Unicode(m) | Route::Roman(m), None) => t.lookup(&m, c),
            (Route::Symbol, Some(n)) => by_code().or_else(|| by_name(n)),
            (Route::Post, Some(n)) => by_name(n).or_else(|| numbered(n)).or_else(by_code),
            (Route::Codes, _) if t.maps.is_empty() => Some(c),
            (Route::Codes, Some(n)) if self.encoding.difference(code).is_some() => by_code()
                .or_else(|| by_name(n))
                .or_else(|| t.lookup(t.unicode_map()?, name_unicode(n)?)),
            _ => by_code(),
        };
        found.unwrap_or(0)
    }
}

/// Characters that look the same and share a glyph in many fonts.
const fn same_character(c: u32) -> Option<u32> {
    Some(match c {
        0xa0 => 0x20,
        0x2d => 0xad,
        0x2206 => 0x394,
        0x394 => 0x2206,
        0x2126 => 0x3a9,
        0x3a9 => 0x2126,
        0xb5 => 0x3bc,
        0x3bc => 0xb5,
        0x2215 => 0x2044,
        0x2044 => 0x2215,
        0x2219 => 0xb7,
        0xb7 => 0x2219,
        0xad | 0x2212 => 0x2d,
        0x21a | 0x21b => c - 0x21a + 0x162,
        0x162 | 0x163 => c - 0x162 + 0x21a,
        _ => return None,
    })
}

/// The Mac OS Roman code of a glyph name.
fn roman(name: &[u8]) -> Option<u32> {
    let name = std::str::from_utf8(name).ok()?;
    let code = BuiltinEncoding::MacOsRoman.code_for_glyph(name);
    code.or_else(|| {
        let c = char::from_u32(name_unicode(name.as_bytes())?)?;
        BuiltinEncoding::MacOsRoman.code_for_char(c)
    })
    .map(u32::from)
}

/// A glyph by its name or by another name for it.
fn named(p: &Program, name: &[u8]) -> Option<u32> {
    p.by_name(name)
        .or_else(|| same_glyph(name).iter().find_map(|n| p.by_name(n)))
}

fn choose_route(t: &TrueType, encoding: &Encoding, flags: u32) -> Route {
    use BuiltinEncoding as E;
    let mut base = encoding.base;
    if flags & SYMBOLIC != 0 && !t.maps.is_empty() {
        // A symbolic font may name an encoding its subtables cannot serve.
        let known = |m: &CharMap| matches!(m.platform, 0 | 1 | 3);
        if matches!(base, Some(E::WinAnsi | E::MacRoman)) && !t.maps.iter().any(known) {
            base = None;
        }
    }
    let plain = matches!(base, Some(E::WinAnsi | E::MacRoman)) && encoding.differences.is_none();
    if !(plain || flags & NONSYMBOLIC != 0) || !encoding.present {
        return Route::Codes;
    }
    if t.maps.is_empty() {
        return if t.has_names() {
            Route::Post
        } else {
            Route::Codes
        };
    }
    if let Some(m) = t.map(3, 1).or_else(|| t.map(3, 10)) {
        return Route::Unicode(*m);
    }
    let (roman, symbol) = (
        t.map(1, 0).map(|m| Route::Roman(*m)),
        t.map(3, 0).map(|_| Route::Symbol),
    );
    let chosen = if flags & NONSYMBOLIC != 0 {
        roman.or(symbol)
    } else {
        symbol.or(roman)
    };
    chosen
        .or_else(|| t.unicode_map().map(|m| Route::Unicode(*m)))
        .unwrap_or(Route::Post)
}

/// `/Widths` in text space, or NaN everywhere without it.
fn read_widths(doc: &Document, font: &Dict, missing: f64) -> Box<[f64; 256]> {
    let Some(list) = doc.get(font, b"Widths").arr().cloned() else {
        return Box::new([f64::NAN; 256]);
    };
    let mut out = Box::new([super::thousandth(missing); 256]);
    let first = doc.int(font, b"FirstChar").unwrap_or(0);
    for (i, w) in list.iter().take(512).enumerate() {
        let Some(slot) = usize::try_from(first.saturating_add(i as i64))
            .ok()
            .and_then(|c| out.get_mut(c))
        else {
            continue;
        };
        *slot = super::thousandth(doc.resolve(w).num().unwrap_or(0.0));
    }
    out
}
