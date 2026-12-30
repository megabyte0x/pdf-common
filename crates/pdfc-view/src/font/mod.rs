//! Fonts: from a font dictionary to character codes, advances and outlines.
//!
//! [`FontCache::get`] reads the dictionary and inflates the font program;
//! glyphs are looked up and traced when they are first asked for. A font
//! that cannot be read is replaced by one of the bundled ones, and nothing
//! here fails: a glyph without an outline is blank.
mod builtin;
mod cff;
mod cmap;
mod composite;
#[cfg(test)]
mod dump;
#[cfg(test)]
mod fixtures;
mod hint;
mod pen;
mod program;
mod read;
mod simple;
mod substitute;
mod system;
mod tables;
#[cfg(test)]
mod tests;
mod truetype;
mod type1;

use crate::doc::Document;
use crate::filter::decode_plain;
use crate::obj::{Dict, Obj, Stream};
use crate::path::Dot;
use crate::path::{Matrix, Path};
use crate::sync::lock;
use composite::Composite;
use program::Program;
use simple::{Encoding, Simple};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use substitute::{NONSYMBOLIC, Wanted};
pub use system::allow_system_fonts;

/// Decoded bytes of a font program.
const PROGRAM_BYTES_MAX: usize = 64 << 20;
/// Decoded bytes of all the font programs of a document; the fonts after
/// that are replaced.
const PROGRAMS_BYTES_MAX: u64 = 1 << 30;
/// Fonts kept at a time.
const FONTS_KEPT_MAX: usize = 1 << 14;
/// Points of the outlines kept.
const OUTLINE_POINTS_MAX: u64 = 1 << 25;
/// Largest advance, in ems.
const ADVANCE_MAX: f64 = 1e6;

/// One shown character.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Char {
    /// The character code.
    pub(crate) code: u32,
    /// Bytes the code took; word spacing applies to a one-byte 32.
    pub(crate) len: u8,
    /// What [`Font::outline`] takes. For Type 3, the character code.
    pub(crate) glyph: u32,
    /// Horizontal advance in text space units (thousandths already divided).
    pub(crate) width: f64,
    /// Vertical writing: advance (usually -1) and the position vector.
    pub(crate) vertical: f64,
    pub(crate) origin: [f64; 2],
}

/// A Type 3 font: its glyphs are content streams.
#[derive(Debug)]
pub(crate) struct Type3 {
    pub(crate) matrix: Matrix,
    pub(crate) resources: Obj,
    /// The procedure of each character code.
    pub(crate) procs: Vec<Option<Arc<Stream>>>,
    widths: Vec<f64>,
}

/// A glyph's path, or `None` when it is blank.
type Outline = Option<Arc<Path>>;

#[derive(Debug, Default)]
enum Kind {
    /// Type 3, or nothing that could be read.
    #[default]
    None,
    Simple(Simple),
    Composite(Composite),
}

/// A loaded font.
#[derive(Debug, Default)]
pub(crate) struct Font {
    pub(crate) vertical: bool,
    pub(crate) type3: Option<Type3>,
    kind: Kind,
    /// Points kept by all the fonts of the document.
    points: Arc<AtomicU64>,
    /// For text too small to have a shape, by one-byte character code.
    grains: OnceLock<Box<[OnceLock<Grain>; 256]>>,
}

/// A character as a point and its advance, in units of the em.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Grain {
    pub(crate) width: f64,
    pub(crate) dot: Dot,
}

/// Something loaded once; `K` is kept so that its address stays its own.
#[derive(Debug)]
struct Slot<K, V> {
    _key: Arc<K>,
    value: OnceLock<V>,
}
type Slots<K, V> = Mutex<HashMap<usize, Arc<Slot<K, V>>>>;

fn slot<K, V>(slots: &Slots<K, V>, key: &Arc<K>, max: usize) -> Arc<Slot<K, V>> {
    let mut map = lock(slots);
    if map.len() >= max {
        // Fonts in use live on in those who use them.
        map.clear();
    }
    map.entry(Arc::as_ptr(key) as usize)
        .or_insert_with(|| {
            Arc::new(Slot {
                _key: key.clone(),
                value: OnceLock::new(),
            })
        })
        .clone()
}

/// Fonts already loaded, shared by all the pages of a document.
#[derive(Debug, Default)]
pub(crate) struct FontCache {
    fonts: Slots<Dict, Arc<Font>>,
    programs: Slots<Stream, Option<Arc<Program>>>,
    program_bytes: AtomicU64,
    points: Arc<AtomicU64>,
}

/// What a font descriptor says.
#[derive(Debug)]
struct Descriptor {
    name: Vec<u8>,
    flags: u32,
    weight: f64,
    angle: f64,
    missing_width: f64,
    file: Option<Arc<Stream>>,
}

impl Descriptor {
    fn read(doc: &Document, font: &Dict) -> Self {
        let mut out = Self {
            name: doc.get(font, b"BaseFont").name().unwrap_or(b"").to_vec(),
            flags: NONSYMBOLIC,
            weight: 0.0,
            angle: 0.0,
            missing_width: 0.0,
            file: None,
        };
        let descriptor = doc.get(font, b"FontDescriptor");
        let Some(d) = descriptor.dict() else {
            return out;
        };
        if let Some(f) = doc.int(d, b"Flags") {
            out.flags = f as u32;
        }
        let number = |key| doc.num(d, key).unwrap_or(0.0);
        out.weight = number(b"FontWeight");
        out.angle = number(b"ItalicAngle");
        out.missing_width = number(b"MissingWidth");
        if out.name.is_empty() {
            out.name = doc.get(d, b"FontName").name().unwrap_or(b"").to_vec();
        }
        out.file = [&b"FontFile"[..], b"FontFile2", b"FontFile3"]
            .iter()
            .find_map(|k| doc.get(d, k).stream().cloned());
        out
    }

    fn wanted(&self) -> Wanted<'_> {
        Wanted {
            name: &self.name,
            flags: self.flags,
            weight: self.weight,
            angle: self.angle,
            collection: None,
        }
    }
}

impl FontCache {
    /// The font of a dictionary, loaded once.
    pub(crate) fn get(&self, doc: &Document, dict: &Arc<Dict>) -> Arc<Font> {
        let slot = slot(&self.fonts, dict, FONTS_KEPT_MAX);
        slot.value
            .get_or_init(|| Arc::new(self.load(doc, dict)))
            .clone()
    }

    fn load(&self, doc: &Document, dict: &Dict) -> Font {
        let mut font = Font {
            points: self.points.clone(),
            ..Font::default()
        };
        let subtype = doc.get(dict, b"Subtype");
        let subtype = subtype.name().unwrap_or(b"");
        if subtype == b"Type3" || (subtype.is_empty() && dict.raw(b"CharProcs").is_some()) {
            font.type3 = Some(read_type3(doc, dict));
            return font;
        }
        let mut child = match doc.get(dict, b"DescendantFonts") {
            Obj::Arr(a) => a.first().map_or(Obj::Null, |o| doc.resolve(o)),
            o => o,
        };
        if child.dict().is_none() && subtype.starts_with(b"CIDFont") {
            // A descendant used as if it were the whole font.
            child = Obj::Dict(Arc::new(Dict::new(dict.entries().to_vec())));
        }
        if let Some(child) = child.dict() {
            let mut descriptor = Descriptor::read(doc, child);
            if descriptor.name.is_empty() {
                descriptor.name = doc.get(dict, b"BaseFont").name().unwrap_or(b"").to_vec();
            }
            let program = self.program(doc, &descriptor);
            if let Some(c) = Composite::load(doc, dict, child, &descriptor, program) {
                font.vertical = c.cmap.vertical;
                font.kind = Kind::Composite(c);
            }
            return font;
        }
        let descriptor = Descriptor::read(doc, dict);
        let program = self.program(doc, &descriptor);
        if let Some(s) = Simple::load(doc, dict, &descriptor, program) {
            font.kind = Kind::Simple(s);
        }
        font
    }

    /// The embedded program, if there is one that can be read.
    fn program(&self, doc: &Document, descriptor: &Descriptor) -> Option<Arc<Program>> {
        let file = descriptor.file.as_ref()?;
        let slot = slot(&self.programs, file, FONTS_KEPT_MAX);
        slot.value
            .get_or_init(|| {
                if self.program_bytes.load(Ordering::Relaxed) > PROGRAMS_BYTES_MAX {
                    return None;
                }
                let data = decode_plain(doc, file, PROGRAM_BYTES_MAX);
                self.program_bytes
                    .fetch_add(data.len() as u64, Ordering::Relaxed);
                Program::parse(Arc::new(data), 0).map(Arc::new)
            })
            .clone()
    }
}

fn read_type3(doc: &Document, dict: &Dict) -> Type3 {
    let matrix = doc
        .nums(&doc.get(dict, b"FontMatrix"), 6)
        .and_then(|v| Matrix::from_slice(&v))
        .unwrap_or(Matrix([0.001, 0.0, 0.0, 0.001, 0.0, 0.0]));
    let encoding = Encoding::read(doc, dict);
    let procs = doc.get(dict, b"CharProcs");
    let procs = (0..=255u8)
        .map(|code| {
            let proc = doc.get(procs.dict()?, encoding.name(code)?);
            proc.stream().cloned()
        })
        .collect();
    let mut widths = vec![0.0; 256];
    let first = doc.int(dict, b"FirstChar").unwrap_or(0);
    if let Some(list) = doc.get(dict, b"Widths").arr() {
        for (i, w) in list.iter().take(512).enumerate() {
            let code = usize::try_from(first.saturating_add(i as i64));
            if let Some(slot) = code.ok().and_then(|c| widths.get_mut(c)) {
                let w = doc.resolve(w).num().unwrap_or(0.0) * matrix.0[0];
                *slot = if w.is_finite() {
                    w.clamp(-ADVANCE_MAX, ADVANCE_MAX)
                } else {
                    0.0
                };
            }
        }
    }
    Type3 {
        matrix,
        resources: doc.get(dict, b"Resources"),
        procs,
        widths,
    }
}

/// Thousandths of an em as ems, within reason.
fn thousandth(v: f64) -> f64 {
    let v = v / 1000.0;
    if v.is_finite() {
        v.clamp(-ADVANCE_MAX, ADVANCE_MAX)
    } else {
        0.0
    }
}

/// Makes a substitute's glyph as narrow as the document says it is. One that
/// is to be wider keeps its form, and the letters stand apart.
fn fit(path: &mut Path, natural: Option<f64>, width: f64, slant: f64) {
    let mut m = Matrix([1.0, 0.0, slant, 1.0, 0.0, 0.0]);
    if let Some(natural) = natural
        && natural > 0.0
        && width > 0.0
        && natural - width > 0.002
    {
        m.0[0] = (width / natural).max(0.1);
    }
    if m != Matrix::IDENTITY {
        path.transform(&m);
    }
}

/// A path ready to be kept: `None` when there is nothing to paint.
fn finished(path: Path) -> Outline {
    let fine = path.pts.iter().flatten().all(|v| v.is_finite());
    (!path.is_empty() && fine).then(|| Arc::new(path))
}

impl Font {
    /// Into how long parts a string can be cut without cutting a character.
    pub(crate) fn part_of(&self, text: &[u8]) -> usize {
        /// Bytes shown at once.
        const PART_BYTES: usize = 1 << 16;
        match &self.kind {
            Kind::Composite(c) if !c.takes_two() => text.len().max(1),
            _ => PART_BYTES,
        }
    }

    /// Splits a string into characters.
    pub(crate) fn decode(&self, text: &[u8], out: &mut Vec<Char>) {
        out.clear();
        match (&self.kind, &self.type3) {
            (Kind::Simple(s), _) => s.decode(text, out),
            (Kind::Composite(c), _) => c.decode(text, out),
            (Kind::None, Some(t)) => out.extend(text.iter().map(|&b| Char {
                code: u32::from(b),
                len: 1,
                glyph: u32::from(b),
                width: t.widths[usize::from(b)],
                ..Char::default()
            })),
            (Kind::None, None) => {}
        }
    }

    /// The characters of a text as points, for fonts with one byte for each
    /// that are written from left to right.
    pub(crate) fn grains<'a>(
        &'a self,
        text: &'a [u8],
    ) -> Option<impl Iterator<Item = (u8, &'a Grain)>> {
        if !matches!(self.kind, Kind::Simple(_)) || self.vertical || self.type3.is_some() {
            return None;
        }
        let all = self
            .grains
            .get_or_init(|| Box::new([const { OnceLock::new() }; 256]));
        Some(text.iter().map(move |b| {
            let grain = all[usize::from(*b)].get_or_init(|| {
                let mut c = Vec::new();
                self.decode(&[*b], &mut c);
                let c = c.first().copied().unwrap_or_default();
                Grain {
                    width: c.width,
                    dot: self.dot(c.glyph).unwrap_or_default(),
                }
            });
            (*b, grain)
        }))
    }

    /// A glyph as a point, in units of the em.
    pub(crate) fn dot(&self, glyph: u32) -> Option<Dot> {
        if let Kind::Simple(s) = &self.kind
            && let Some(d) = s.dot(glyph)
        {
            return d;
        }
        self.outline(glyph).map(|o| o.dot())
    }

    /// A glyph's outline in units of the em, y up; `None` when it is blank.
    pub(crate) fn outline(&self, glyph: u32) -> Option<Arc<Path>> {
        let count = |o: &Outline| {
            let n = o.as_ref().map_or(0, |p| p.pts.len());
            self.points.fetch_add(n as u64, Ordering::Relaxed);
        };
        match &self.kind {
            Kind::Simple(s) => s.outline(glyph, count),
            Kind::Composite(c) => {
                let room = self.points.load(Ordering::Relaxed) < OUTLINE_POINTS_MAX;
                c.outline(glyph, room, count)
            }
            Kind::None => None,
        }
    }
}
