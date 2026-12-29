//! Fonts and the characters shown with them (Matterhorn checkpoints 10 and
//! 31).

use std::collections::{BTreeMap, HashMap, HashSet};

use pdfc_core::{Dictionary, Document, Object, Stream};
use pdfc_encoding::pdf::{BuiltinEncoding, GlyphList, glyph_name_to_unicode};
use pdfc_font::{CffProgram, Font, GlyphId, Limits, Tag};

use crate::Checker;
use crate::cmap::{CMap, Code, Collection, Predefined, predefined};
use crate::content::{Codes, FontUse, Splitting};
use crate::report::Place;
use crate::rules::Rule;
use crate::type1::Type1;

/// Largest font program, in decoded bytes.
pub const FONT_BYTES_MAX: usize = 32 << 20;
/// Most entries of a `/W` array.
const WIDTHS_MAX: usize = 1 << 17;
/// Most glyph names of a `/CharSet`; each is looked up in the program.
const CHAR_SET_MAX: usize = 4_096;
/// Largest difference between two widths that counts as equal, in 1/1000 em.
const WIDTH_TOLERANCE: f32 = 1.0;
/// Font descriptor flag of fonts with characters outside the standard Latin
/// set.
const SYMBOLIC: i64 = 1 << 2;

/// The standard fonts with the standard encoding.
const STANDARD_LATIN: [&[u8]; 12] = [
    b"Courier",
    b"Courier-Bold",
    b"Courier-BoldOblique",
    b"Courier-Oblique",
    b"Helvetica",
    b"Helvetica-Bold",
    b"Helvetica-BoldOblique",
    b"Helvetica-Oblique",
    b"Times-Bold",
    b"Times-BoldItalic",
    b"Times-Italic",
    b"Times-Roman",
];

enum Program {
    Sfnt(Box<Font<'static>>),
    Cff(Box<CffProgram>),
    Type1(Box<Type1>),
}

/// The `cmap` subtables of a TrueType program.
struct CharacterMaps<'f> {
    table: &'f [u8],
    /// Platform, encoding and offset.
    list: Vec<(u16, u16, usize)>,
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(*bytes.get(at..)?.first_chunk()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(*bytes.get(at..)?.first_chunk()?))
}

impl<'f> CharacterMaps<'f> {
    fn read(font: &'f Font<'_>) -> Self {
        let table = font.table(Tag::new(b"cmap")).unwrap_or_default();
        let count = usize::from(u16_at(table, 2).unwrap_or(0));
        let list = (0..count)
            .map_while(|index| {
                let at = 4 + 8 * index;
                Some((
                    u16_at(table, at)?,
                    u16_at(table, at + 2)?,
                    u32_at(table, at + 4)? as usize,
                ))
            })
            .collect();
        Self { table, list }
    }

    fn has(&self, platform: u16, encoding: u16) -> bool {
        self.list
            .iter()
            .any(|entry| (entry.0, entry.1) == (platform, encoding))
    }

    /// The glyph of `code` in the given subtable; 0 when there is none.
    fn glyph(&self, platform: u16, encoding: u16, code: u16) -> u16 {
        self.list
            .iter()
            .find(|entry| (entry.0, entry.1) == (platform, encoding))
            .and_then(|entry| lookup(self.table.get(entry.2..)?, code))
            .unwrap_or(0)
    }
}

/// Looks `code` up in a `cmap` subtable of format 0, 4 or 6.
fn lookup(table: &[u8], code: u16) -> Option<u16> {
    match u16_at(table, 0)? {
        0 => (code < 256)
            .then(|| table.get(6 + usize::from(code)))
            .flatten()
            .map(|&glyph| u16::from(glyph)),
        4 => {
            let doubled = usize::from(u16_at(table, 6)?);
            let (ends, starts) = (14, 16 + doubled);
            let segment = (0..doubled / 2)
                .find(|index| u16_at(table, ends + 2 * index).is_none_or(|end| end >= code))?;
            let start = u16_at(table, starts + 2 * segment)?;
            if start > code {
                return None;
            }
            let delta = u16_at(table, starts + doubled + 2 * segment)?;
            let at = starts + 2 * doubled + 2 * segment;
            match u16_at(table, at)? {
                0 => Some(code.wrapping_add(delta)),
                offset => {
                    let glyph = u16_at(
                        table,
                        at + usize::from(offset) + 2 * usize::from(code - start),
                    )?;
                    (glyph != 0).then(|| glyph.wrapping_add(delta))
                }
            }
        }
        6 => {
            let index = code.checked_sub(u16_at(table, 6)?)?;
            (index < u16_at(table, 8)?)
                .then(|| u16_at(table, 10 + 2 * usize::from(index)))
                .flatten()
        }
        _ => None,
    }
}

/// Widths of a CID font: `/W` and `/DW`.
#[derive(Debug)]
pub(crate) struct CidWidths {
    /// First CID, last CID, width; sorted.
    runs: Vec<(u32, u32, f32)>,
    default: f32,
}

impl CidWidths {
    pub(crate) fn read(document: &Document<'_>, font: &Dictionary<'_>) -> Self {
        let number = |object: &Object<'_>| document.dereference(object).as_f64().ok();
        let mut widths = Self {
            runs: Vec::new(),
            default: font
                .get_deref(b"DW", document)
                .and_then(Object::as_f64)
                .unwrap_or(1000.0) as f32,
        };
        let Ok(entries) = font.get_deref(b"W", document).and_then(Object::as_array) else {
            return widths;
        };
        let mut entries = entries.iter();
        while let Some(first) = entries.next() {
            let (Some(first), Some(next)) = (number(first), entries.next()) else {
                break;
            };
            let first = first as u32;
            if let Ok(list) = document.dereference(next).as_array() {
                for (cid, width) in (first..).zip(list) {
                    if widths.runs.len() == WIDTHS_MAX {
                        break;
                    }
                    if let Some(width) = number(width) {
                        widths.runs.push((cid, cid, width as f32));
                    }
                }
            } else {
                let (Some(last), Some(width)) = (number(next), entries.next().and_then(number))
                else {
                    break;
                };
                if widths.runs.len() == WIDTHS_MAX {
                    break;
                }
                widths.runs.push((first, last as u32, width as f32));
            }
        }
        widths.runs.sort_by_key(|run| run.0);
        widths
    }

    pub(crate) fn of(&self, cid: u32) -> f32 {
        let after = self.runs.partition_point(|run| run.0 <= cid);
        self.runs[..after]
            .last()
            .filter(|run| cid <= run.1)
            .map_or(self.default, |run| run.2)
    }
}

/// Encoding of a simple font.
#[derive(Debug)]
pub(crate) struct SimpleEncoding<'a> {
    base: Option<BuiltinEncoding>,
    differences: BTreeMap<u8, &'a [u8]>,
}

impl<'a> SimpleEncoding<'a> {
    /// The encoding of a simple font, and the name of its base encoding.
    pub(crate) fn read(
        document: &'a Document<'a>,
        font: &'a Dictionary<'a>,
    ) -> (Self, Option<&'a [u8]>) {
        let mut encoding = Self {
            base: None,
            differences: BTreeMap::new(),
        };
        let mut named = None;
        match font.get_deref(b"Encoding", document) {
            Ok(Object::Name(name)) => named = Some(name.as_slice()),
            Ok(Object::Dictionary(dict)) => {
                named = dict
                    .get_deref(b"BaseEncoding", document)
                    .and_then(Object::as_name)
                    .ok();
                let mut code = 0i64;
                if let Ok(items) = dict
                    .get_deref(b"Differences", document)
                    .and_then(Object::as_array)
                {
                    for item in items {
                        match document.dereference(item) {
                            Object::Integer(next) => code = *next,
                            Object::Name(name) => {
                                if let Ok(code) = u8::try_from(code) {
                                    encoding.differences.insert(code, name);
                                }
                                code = code.saturating_add(1);
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
        encoding.base = named.and_then(BuiltinEncoding::for_pdf_name);
        (encoding, named)
    }

    /// The name of a code as shown. A code that a known encoding leaves out
    /// shows `.notdef`.
    fn shown_name(&self, code: u8) -> Option<&str> {
        self.name(code).or(self.base.map(|_| ".notdef"))
    }

    /// Names codes as the standard encoding does where the font says nothing.
    pub(crate) fn default_to_standard(&mut self) {
        self.base = self.base.or(Some(BuiltinEncoding::Standard));
    }

    pub(crate) fn name(&self, code: u8) -> Option<&str> {
        match self.differences.get(&code) {
            Some(name) => std::str::from_utf8(name).ok(),
            None => self.base?.glyph_name(code),
        }
    }
}

/// How one shown code comes out.
#[derive(Clone, Copy, Debug, Default)]
struct Shown {
    /// `None` when the font could not say.
    present: Option<bool>,
    notdef: bool,
    /// Widths in the document and in the font program.
    widths: Option<(f32, f32)>,
}

fn is_private_use(units: &[u16]) -> bool {
    units
        .iter()
        .any(|unit| matches!(unit, 0xE000..=0xF8FF | 0xDB80..=0xDBFF))
}

/// `true` for a name such as `ABCDEF+Font`.
fn is_subset(name: &[u8]) -> bool {
    name.get(6) == Some(&b'+') && name[..6].iter().all(u8::is_ascii_uppercase)
}

/// The value of a glyph name that the Adobe Glyph List has. Names that only
/// follow its rules, such as `uni4E00` or `a.alt`, do not count: many readers
/// know the list alone.
fn listed_name(name: &str) -> Option<Vec<u16>> {
    let digits = name.strip_prefix("uni").or(name.strip_prefix('u'));
    let is_rule = name.contains(['.', '_'])
        || digits.is_some_and(|digits| {
            digits.len() >= 4
                && digits
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'A'..=b'F'))
        });
    if is_rule {
        return None;
    }
    unicode_of_name(name).or_else(|| {
        // The names of dingbats, `a1` to `a206`.
        let mut text = String::new();
        glyph_name_to_unicode(name, GlyphList::ZapfDingbats, &mut text);
        (!text.is_empty()).then(|| text.encode_utf16().collect())
    })
}

pub(crate) fn unicode_of_name(name: &str) -> Option<Vec<u16>> {
    let mut text = String::new();
    glyph_name_to_unicode(name, GlyphList::Agl, &mut text);
    (!text.is_empty()).then(|| text.encode_utf16().collect())
}

/// A font program as embedded, shared by the fonts that use it.
type Programs<'a> = HashMap<*const Stream<'a>, Option<Program>>;

impl<'a> Checker<'a> {
    pub(crate) fn check_fonts(&mut self, fonts: &[FontUse<'a>]) {
        let mut programs = Programs::new();
        for font in fonts {
            if font.painted.is_empty() && font.invisible.is_empty() {
                continue;
            }
            self.check_font(font, &mut programs);
        }
    }

    fn check_font(&mut self, font: &FontUse<'a>, programs: &mut Programs<'a>) {
        let place = Place {
            page: font.page,
            object: font.id,
        };
        let document = self.document;
        let kind = font
            .dict
            .get_deref(b"Subtype", document)
            .and_then(Object::as_name)
            .unwrap_or_default();
        let to_unicode = match font.dict.get_deref(b"ToUnicode", document) {
            Ok(Object::Stream(stream)) => match CMap::read(stream) {
                Ok(map) => Some(map),
                Err(reason) => {
                    self.report.skip(reason, place);
                    return;
                }
            },
            _ => None,
        };
        match kind {
            b"Type0" => self.check_composite(font, to_unicode.as_ref(), place, programs),
            b"Type3" | b"Type1" | b"MMType1" | b"TrueType" => {
                self.check_simple(font, kind, to_unicode.as_ref(), place, programs);
            }
            _ => self.report.skip("a font of an unknown type", place),
        }
    }

    /// The embedded program of a font descriptor: `Ok(None)` when the font
    /// is not embedded. `compact` are the subtypes that a `FontFile3` may
    /// have.
    fn program<'p>(
        &mut self,
        descriptor: Option<&'a Dictionary<'a>>,
        compact: &[&[u8]],
        place: Place,
        programs: &'p mut Programs<'a>,
    ) -> Result<Option<&'p Program>, ()> {
        let document = self.document;
        let Some(stream) = descriptor.and_then(|descriptor| {
            [b"FontFile".as_slice(), b"FontFile2", b"FontFile3"]
                .iter()
                .find_map(|key| descriptor.get_deref(key, document).ok()?.as_stream().ok())
                .filter(|stream| {
                    descriptor.has(b"FontFile")
                        || descriptor.has(b"FontFile2")
                        || stream
                            .dict
                            .get_deref(b"Subtype", document)
                            .and_then(Object::as_name)
                            .is_ok_and(|kind| compact.contains(&kind))
                })
        }) else {
            return Ok(None);
        };
        let program = programs
            .entry(std::ptr::from_ref(stream))
            .or_insert_with(|| read_program(stream));
        if program.is_none() {
            self.report
                .skip("a font program that cannot be read", place);
        }
        program.as_ref().map(Some).ok_or(())
    }

    fn check_composite(
        &mut self,
        font: &FontUse<'a>,
        to_unicode: Option<&CMap>,
        place: Place,
        programs: &mut Programs<'a>,
    ) {
        let document = self.document;
        let Ok(descendant) = font
            .dict
            .get_deref(b"DescendantFonts", document)
            .and_then(Object::as_array)
            .and_then(|fonts| fonts.first().ok_or(pdfc_content::invalid("no CID font")))
            .and_then(|first| document.dereference(first).as_dict())
        else {
            return self
                .report
                .skip("a composite font without a CID font", place);
        };
        let collection = Collection::read(document, descendant);
        let fits = self.check_encoding(font, collection.as_ref(), place);
        let true_type = descendant
            .get_deref(b"Subtype", document)
            .and_then(Object::as_name)
            .is_ok_and(|kind| kind == b"CIDFontType2");
        let descriptor = descendant
            .get_deref(b"FontDescriptor", document)
            .and_then(Object::as_dict)
            .ok();
        let program = self.program(
            descriptor,
            &[b"CIDFontType0C", b"OpenType"],
            place,
            programs,
        );
        if matches!(program, Ok(None)) && !font.painted.is_empty() {
            self.report.add(Rule::FontNotEmbedded, place);
        }
        let glyph_map = match descendant.get_deref(b"CIDToGIDMap", document) {
            Ok(Object::Stream(stream)) => match pdfc_content::data(stream, 1 << 17) {
                Ok(bytes) => Some(bytes),
                Err(_) => {
                    return self
                        .report
                        .skip("a CIDToGIDMap that cannot be decoded", place);
                }
            },
            Ok(Object::Name(_)) => None,
            _ => {
                if true_type && matches!(program, Ok(Some(_)) | Err(())) {
                    self.report.add(Rule::GlyphMapMissing, place);
                }
                None
            }
        };
        let base = font
            .dict
            .get_deref(b"BaseFont", document)
            .and_then(Object::as_name)
            .unwrap_or_default();
        if let (Ok(Some(program)), Some(descriptor)) = (&program, descriptor)
            && is_subset(base)
            && let Ok(Object::Stream(listed)) = descriptor.get_deref(b"CIDSet", document)
        {
            match cid_set_matches(listed, program, glyph_map.as_deref()) {
                Some(true) => {}
                Some(false) => self.report.add(Rule::CidSetWrong, place),
                None => self.report.skip("a CIDSet", place),
            }
        }
        if matches!(font.splitting, Splitting::Unknown) {
            return self
                .report
                .skip("the characters of a font whose CMap is not at hand", place);
        }
        if !fits && matches!(font.splitting, Splitting::Predefined(_)) {
            // The CIDs of one collection say nothing in a font for another.
            return;
        }
        let widths = CidWidths::read(document, descendant);
        let cid_of = |code: Code| match &font.splitting {
            Splitting::Mapped(map) => map.cid(code).unwrap_or(0),
            Splitting::Predefined(map) => map.cid(code).map_or(0, u32::from),
            _ => code.1,
        };
        let look = |code: Code| {
            // Without a program, nothing is known to be missing.
            let Ok(Some(program)) = &program else {
                return Shown::default();
            };
            if let Splitting::Predefined(map) = &font.splitting
                && map.cid(code).is_none()
            {
                return Shown {
                    present: Some(false),
                    notdef: true,
                    widths: None,
                };
            }
            let cid = cid_of(code);
            let mut shown = Shown {
                notdef: cid == 0,
                ..Shown::default()
            };
            let glyph = match (&glyph_map, true_type) {
                (Some(map), true) => {
                    let glyph = u16_at(map, 2 * cid as usize);
                    glyph.map(GlyphId)
                }
                _ => u16::try_from(cid).ok().map(GlyphId),
            };
            let (present, width) = match program {
                Program::Sfnt(program) => {
                    let glyph = glyph.filter(|glyph| glyph.0 < program.num_glyphs());
                    (glyph.is_some(), glyph.map(|glyph| program.pdf_width(glyph)))
                }
                Program::Cff(program) => {
                    let glyph = if program.is_cid_keyed() {
                        glyph.and_then(|cid| program.glyph(Some(cid.0), None).ok())
                    } else {
                        glyph.filter(|glyph| u32::from(glyph.0) < program.num_glyphs())
                    };
                    (
                        glyph.is_some(),
                        program.pdf_width(glyph.unwrap_or(GlyphId(0))).ok(),
                    )
                }
                Program::Type1(_) => return shown,
            };
            shown.present = Some(present);
            // Without a glyph of its own, a code shows the first one.
            shown.notdef |= !present || glyph.is_some_and(|glyph| glyph.0 == 0);
            shown.widths = width.map(|width| (widths.of(cid), width));
            shown
        };
        let has_unicode = collection.is_some_and(|collection| collection.has_unicode());
        let mut found = Vec::new();
        judge(
            font,
            look,
            |code| to_unicode.and_then(|map| map.text(code)),
            has_unicode,
            &mut found,
        );
        for rule in found {
            self.report.add(rule, place);
        }
    }

    /// Checks the `/Encoding` of a composite font. `false` when it is made
    /// for another character collection.
    fn check_encoding(
        &mut self,
        font: &FontUse<'a>,
        collection: Option<&Collection>,
        place: Place,
    ) -> bool {
        let document = self.document;
        let mut fits = true;
        match font.dict.get_deref(b"Encoding", document) {
            Ok(Object::Name(name)) => match predefined(name) {
                None => self.report.add(Rule::CMapNotEmbedded, place),
                Some(Predefined::Identity) => {}
                Some(Predefined::Collection(ordering)) => {
                    if !collection.is_some_and(|collection| {
                        collection.registry == b"Adobe" && collection.ordering == ordering
                    }) {
                        fits = false;
                    }
                }
            },
            Ok(Object::Stream(stream)) => {
                let own = Collection::read(document, &stream.dict);
                let matches = match (collection, &own) {
                    (Some(font), Some(map)) => {
                        font.registry == map.registry
                            && font.ordering == map.ordering
                            && font.supplement <= map.supplement
                    }
                    _ => false,
                };
                if !matches {
                    fits = false;
                }
                let map = match &font.splitting {
                    Splitting::Mapped(map) => Some(map),
                    _ => None,
                };
                let read;
                let map = if let Some(map) = map {
                    map
                } else {
                    match CMap::read(stream) {
                        Ok(map) => {
                            read = map;
                            &read
                        }
                        Err(reason) => {
                            self.report.skip(reason, place);
                            return fits;
                        }
                    }
                };
                let declared = stream
                    .dict
                    .get_deref(b"WMode", document)
                    .and_then(Object::as_i64)
                    .unwrap_or(0);
                if map.writing_mode.unwrap_or(0) != declared {
                    self.report.add(Rule::CMapWritingMode, place);
                }
                let uses = match stream.dict.get_deref(b"UseCMap", document) {
                    Ok(Object::Name(name)) => Some(name.as_slice()),
                    Ok(Object::Stream(other)) => other
                        .dict
                        .get_deref(b"CMapName", document)
                        .and_then(Object::as_name)
                        .ok(),
                    _ => map.uses.as_deref(),
                };
                if uses.is_some_and(|name| predefined(name).is_none()) {
                    self.report.add(Rule::CMapReference, place);
                }
            }
            _ => self.report.add(Rule::CMapNotEmbedded, place),
        }
        if !fits {
            self.report.add(Rule::CollectionMismatch, place);
        }
        fits
    }

    fn check_simple(
        &mut self,
        font: &FontUse<'a>,
        kind: &[u8],
        to_unicode: Option<&CMap>,
        place: Place,
        programs: &mut Programs<'a>,
    ) {
        let document = self.document;
        let descriptor = font
            .dict
            .get_deref(b"FontDescriptor", document)
            .and_then(Object::as_dict)
            .ok();
        let type_3 = kind == b"Type3";
        let program = if type_3 {
            Ok(None)
        } else {
            self.program(descriptor, &[b"Type1C", b"OpenType"], place, programs)
        };
        if !type_3 && matches!(program, Ok(None)) && !font.painted.is_empty() {
            self.report.add(Rule::FontNotEmbedded, place);
        }
        let (mut encoding, base_named) = SimpleEncoding::read(document, font.dict);
        let symbolic = descriptor
            .and_then(|descriptor| descriptor.get_deref(b"Flags", document).ok()?.as_i64().ok())
            .is_some_and(|flags| flags & SYMBOLIC != 0);
        if kind == b"TrueType" && !symbolic && font.dict.has(b"Encoding") {
            encoding.default_to_standard();
        }
        let base_font = font
            .dict
            .get_deref(b"BaseFont", document)
            .and_then(Object::as_name)
            .unwrap_or_default();
        // Of fonts that are not embedded, these are known.
        if kind == b"Type1"
            && !symbolic
            && matches!(program, Ok(None))
            && STANDARD_LATIN.contains(&base_font)
        {
            encoding.default_to_standard();
        }
        let maps = match &program {
            Ok(Some(Program::Sfnt(program))) => Some(CharacterMaps::read(program)),
            _ => None,
        };
        if kind == b"TrueType" {
            self.check_true_type(
                font.dict,
                &encoding,
                base_named,
                symbolic,
                maps.as_ref(),
                place,
            );
        }
        if let (Ok(Some(program)), Some(descriptor)) = (&program, descriptor)
            && kind != b"TrueType"
            && is_subset(base_font)
            && let Ok(listed) = descriptor
                .get_deref(b"CharSet", document)
                .and_then(Object::as_str)
        {
            match char_set_matches(listed, program) {
                Some(true) => {}
                Some(false) => self.report.add(Rule::CharSetWrong, place),
                None => self.report.skip("the CharSet of a Type 1 font", place),
            }
        }
        let first = font
            .dict
            .get_deref(b"FirstChar", document)
            .and_then(Object::as_i64)
            .unwrap_or(0);
        let listed = font
            .dict
            .get_deref(b"Widths", document)
            .and_then(Object::as_array)
            .ok();
        let unlisted = descriptor
            .and_then(|descriptor| {
                descriptor
                    .get_deref(b"MissingWidth", document)
                    .ok()?
                    .as_f64()
                    .ok()
            })
            .unwrap_or(0.0);
        let width_of = |code: u8| {
            let width = usize::try_from(i64::from(code) - first)
                .ok()
                .and_then(|index| document.dereference(listed?.get(index)?).as_f64().ok());
            width.unwrap_or(unlisted) as f32
        };
        // Names of the glyphs of a program without a usable `cmap`.
        let mut names: Option<HashMap<String, u16>> = None;
        let mut glyphs = [None; 256];
        if let Ok(Some(program)) = &program {
            for code in 0..=255u8 {
                let key = (1, u32::from(code));
                if !font.painted.contains(key) && !font.invisible.contains(key) {
                    continue;
                }
                glyphs[usize::from(code)] = match (program, &maps) {
                    (Program::Sfnt(program), Some(maps)) => true_type_glyph(
                        program,
                        maps,
                        &encoding,
                        symbolic || !font.dict.has(b"Encoding"),
                        code,
                        &mut names,
                    ),
                    (Program::Cff(program), _) => match encoding.name(code) {
                        Some(name) => program.glyph(None, Some(name)).ok(),
                        None => program.encoded_glyph(code).ok().flatten(),
                    },
                    _ => None,
                };
            }
        }
        // The glyphs of a Type 3 font are in the document.
        let drawn = font
            .dict
            .get_deref(b"CharProcs", document)
            .and_then(Object::as_dict)
            .ok();
        let look = |code: Code| {
            let byte = code.1 as u8;
            let mut shown = Shown {
                notdef: encoding.shown_name(byte) == Some(".notdef"),
                ..Shown::default()
            };
            if type_3 && !shown.notdef {
                let name = encoding.name(byte).unwrap_or_default();
                if !drawn.is_some_and(|drawn| drawn.has(name.as_bytes())) {
                    shown.present = Some(false);
                    shown.widths = Some((width_of(byte), 0.0));
                }
            }
            let Ok(Some(program)) = &program else {
                return shown;
            };
            if let Program::Type1(program) = program {
                let name = encoding.name(byte).unwrap_or_else(|| program.encoded(byte));
                let name = Some(name).filter(|name| *name != ".notdef" && program.has(name));
                shown.present = Some(name.is_some() || shown.notdef);
                shown.widths = name
                    .and_then(|name| program.width(name))
                    .map(|own| (width_of(byte), own));
                return shown;
            }
            let glyph = glyphs[usize::from(byte)];
            let width = match program {
                Program::Sfnt(program) => Some(program.pdf_width(glyph.unwrap_or(GlyphId(0)))),
                Program::Cff(program) => program.pdf_width(glyph.unwrap_or(GlyphId(0))).ok(),
                Program::Type1(_) => None,
            };
            shown.present = Some(shown.notdef || glyph.is_some_and(|glyph| glyph.0 != 0));
            shown.widths = width.map(|width| (width_of(byte), width));
            shown
        };
        // Without an encoding in the document, the program names its glyphs.
        let name_of = |code: u8| {
            encoding.shown_name(code).or_else(|| match &program {
                Ok(Some(Program::Cff(program))) => program.glyph_name(glyphs[usize::from(code)]?),
                Ok(Some(Program::Type1(program))) => Some(program.encoded(code)),
                _ => None,
            })
        };
        let mut found = Vec::new();
        judge(
            font,
            look,
            |code| {
                to_unicode
                    .and_then(|map| map.text(code))
                    .or_else(|| match name_of(code.1 as u8)? {
                        ".notdef" => Some(vec![0]),
                        name => listed_name(name),
                    })
            },
            false,
            &mut found,
        );
        for rule in found {
            self.report.add(rule, place);
        }
    }

    fn check_true_type(
        &mut self,
        font: &Dictionary<'_>,
        encoding: &SimpleEncoding<'_>,
        base: Option<&[u8]>,
        symbolic: bool,
        maps: Option<&CharacterMaps<'_>>,
        place: Place,
    ) {
        if symbolic {
            if font.has(b"Encoding") {
                self.report.add(Rule::SymbolicEncoding, place);
            }
            if let Some(maps) = maps {
                let usable = maps.has(3, 0)
                    || if self.is_ua2() {
                        maps.has(1, 0)
                    } else {
                        maps.list.len() == 1
                    };
                if !usable {
                    self.report.add(Rule::SymbolicCmap, place);
                }
            }
            return;
        }
        let differences_fit = encoding.differences.is_empty()
            || maps.is_none_or(|maps| maps.has(3, 1))
                && encoding.differences.values().all(|name| {
                    std::str::from_utf8(name).is_ok_and(|name| unicode_of_name(name).is_some())
                });
        if !matches!(base, Some(b"MacRomanEncoding" | b"WinAnsiEncoding")) || !differences_fit {
            self.report.add(Rule::TrueTypeEncoding, place);
        }
        if let Some(maps) = maps {
            let usable = if self.is_ua2() {
                maps.has(3, 1) || maps.has(1, 0)
            } else {
                maps.list.len() > usize::from(maps.has(3, 0))
            };
            if !usable {
                self.report.add(Rule::TrueTypeCmap, place);
            }
        }
    }
}

fn read_program(stream: &Stream<'_>) -> Option<Program> {
    let bytes = pdfc_content::data(stream, FONT_BYTES_MAX).ok()?;
    let limits = Limits {
        max_input_bytes: FONT_BYTES_MAX,
        max_decompressed_bytes: FONT_BYTES_MAX,
        ..Limits::default()
    };
    if bytes.starts_with(b"%!") || bytes.first() == Some(&0x80) {
        return Type1::read(&bytes).map(|program| Program::Type1(Box::new(program)));
    }
    if bytes.first() == Some(&1) && bytes.get(1) == Some(&0) && bytes.get(2) != Some(&0) {
        return CffProgram::parse(bytes, limits)
            .ok()
            .map(|program| Program::Cff(Box::new(program)));
    }
    let font = Font::parse(&bytes, limits).ok()?;
    // Glyphs of an OpenType program with CFF outlines are found by CID or
    // name, as in a bare CFF program.
    if let Some(table) = font.table(Tag::new(b"CFF ")) {
        return CffProgram::parse(table.to_vec(), limits)
            .ok()
            .map(|program| Program::Cff(Box::new(program)));
    }
    Some(Program::Sfnt(Box::new(font.into_owned())))
}

/// The glyph of `code` in a TrueType program (ISO 32000-2 §9.6.5.4).
fn true_type_glyph(
    font: &Font<'_>,
    maps: &CharacterMaps<'_>,
    encoding: &SimpleEncoding<'_>,
    symbolic: bool,
    code: u8,
    names: &mut Option<HashMap<String, u16>>,
) -> Option<GlyphId> {
    let by_code = || {
        let wide = u16::from(code);
        [
            maps.glyph(3, 0, wide),
            maps.glyph(3, 0, 0xF000 | wide),
            maps.glyph(1, 0, wide),
        ]
        .into_iter()
        .find(|&glyph| glyph != 0)
    };
    let glyph = if symbolic {
        by_code().unwrap_or(0)
    } else {
        let name = encoding.name(code)?;
        let by_unicode = unicode_of_name(name)
            .and_then(|units| units.first().copied())
            .map_or(0, |unit| maps.glyph(3, 1, unit));
        let by_mac = || {
            BuiltinEncoding::MacRoman
                .code_for_glyph(name)
                .map_or(0, |code| maps.glyph(1, 0, u16::from(code)))
        };
        let mut by_name = || {
            let names = names.get_or_insert_with(|| {
                (0..font.num_glyphs())
                    .filter_map(|glyph| Some((font.glyph_name(GlyphId(glyph))?, glyph)))
                    .collect()
            });
            names.get(name).copied()
        };
        Some(by_unicode)
            .filter(|&glyph| glyph != 0)
            .or_else(|| Some(by_mac()).filter(|&glyph| glyph != 0))
            .or_else(&mut by_name)
            .unwrap_or(0)
    };
    (glyph < font.num_glyphs()).then_some(GlyphId(glyph))
}

/// Applies the rules on single characters to every code in use.
fn judge(
    font: &FontUse<'_>,
    look: impl Fn(Code) -> Shown,
    text: impl Fn(Code) -> Option<Vec<u16>>,
    has_unicode: bool,
    found: &mut Vec<Rule>,
) {
    let one = |code: Code, painted: bool, found: &mut Vec<Rule>| {
        let shown = look(code);
        if shown.notdef {
            found.push(Rule::NotdefShown);
        }
        if painted {
            if shown.present == Some(false) {
                found.push(Rule::GlyphMissing);
            }
            if let Some((listed, own)) = shown.widths
                && (listed - own).abs() > WIDTH_TOLERANCE
            {
                found.push(Rule::GlyphWidth);
            }
        }
        match text(code) {
            None if has_unicode => {}
            None => found.push(Rule::UnicodeMissing),
            Some(units) => {
                if units.iter().any(|unit| matches!(unit, 0 | 0xFEFF | 0xFFFE)) {
                    found.push(Rule::UnicodeInvalid);
                }
                if is_private_use(&units) && font.unreplaced.contains(code) {
                    found.push(Rule::UnicodePrivateUse);
                }
            }
        }
    };
    for code in font.painted.iter() {
        one(code, true, found);
    }
    let only_invisible = |painted: &Codes, code: Code| !painted.contains(code);
    for code in font.invisible.iter() {
        if only_invisible(&font.painted, code) {
            one(code, false, found);
        }
    }
}

/// Whether `/CIDSet` names the CIDs the program has and no others; `None`
/// when that cannot be told.
fn cid_set_matches(
    listed: &Stream<'_>,
    program: &Program,
    glyph_map: Option<&[u8]>,
) -> Option<bool> {
    let bits = pdfc_content::data(listed, 1 << 14).ok()?;
    let has = |cid: u32| {
        bits.get(cid as usize / 8)
            .is_some_and(|byte| byte >> (7 - cid % 8) & 1 == 1)
    };
    // A bit for a CID that the program does not have.
    let extra = (0..bits.len() as u32 * 8).any(|cid| {
        has(cid)
            && u16::try_from(cid).is_ok_and(|cid| match program {
                Program::Cff(program) if program.is_cid_keyed() => {
                    program.glyph(Some(cid), None).is_err()
                }
                Program::Cff(program) => u32::from(cid) >= program.num_glyphs(),
                Program::Sfnt(font) => match glyph_map {
                    Some(map) => u16_at(map, 2 * usize::from(cid))
                        .is_none_or(|glyph| glyph >= font.num_glyphs()),
                    None => cid >= font.num_glyphs(),
                },
                Program::Type1(_) => false,
            })
    });
    if extra {
        return Some(false);
    }
    match program {
        Program::Cff(program) if program.is_cid_keyed() => {
            for glyph in 1..u16::try_from(program.num_glyphs()).ok()? {
                let cid = program.cid(GlyphId(glyph)).ok()?;
                if cid.is_some_and(|cid| !has(u32::from(cid))) {
                    return Some(false);
                }
            }
            Some(true)
        }
        Program::Cff(program) => Some((1..program.num_glyphs()).all(has)),
        Program::Sfnt(font) => Some(match glyph_map {
            Some(map) => map
                .as_chunks::<2>()
                .0
                .iter()
                .enumerate()
                .all(|(cid, &glyph)| glyph == [0, 0] || has(cid as u32)),
            None => (1..u32::from(font.num_glyphs())).all(has),
        }),
        Program::Type1(_) => None,
    }
}

/// Whether `/CharSet` names the glyphs the program has and no others; `None`
/// when that cannot be told.
fn char_set_matches(listed: &[u8], program: &Program) -> Option<bool> {
    let names: HashSet<&[u8]> = listed
        .split(|&byte| byte == b'/')
        .map(<[u8]>::trim_ascii)
        .filter(|name| !name.is_empty() && *name != b".notdef")
        .take(CHAR_SET_MAX + 1)
        .collect();
    if names.len() > CHAR_SET_MAX {
        return None;
    }
    let program = match program {
        Program::Cff(program) if !program.is_cid_keyed() => program,
        Program::Type1(program) => {
            let mut count = 0;
            let listed = program.names().all(|name| {
                count += 1;
                names.contains(name)
            });
            return Some(listed && count == names.len());
        }
        _ => return None,
    };
    let known = names
        .iter()
        .filter(|name| {
            std::str::from_utf8(name).is_ok_and(|name| program.glyph(None, Some(name)).is_ok())
        })
        .count();
    Some(known == names.len() && known as u32 + 1 == program.num_glyphs())
}
