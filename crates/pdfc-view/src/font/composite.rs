//! Fonts with codes of several bytes: Type 0 (ISO 32000-2, 9.7).
use super::cmap::{CMAP_BYTES_MAX, CMap, Collection, Ranges, to_unicode};
use super::program::Program;
use super::substitute::Substitute;
use super::tables::MAC_GLYPHS;
use super::{Char, Descriptor, Outline, fit, thousandth};
use crate::doc::Document;
use crate::filter::decode_plain;
use crate::obj::{Dict, Obj};
use crate::sync::lock;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// CIDs with metrics of their own.
const CIDS_MAX: usize = 1 << 16;
/// Metrics written while reading `/W` or `/W2`, which may repeat CIDs.
const METRIC_WRITES_MAX: usize = 1 << 22;
/// Bytes of a `/CIDToGIDMap`: two for each CID.
const GLYPH_MAP_BYTES_MAX: usize = 2 * CIDS_MAX;
/// `CMaps` based on others.
const BASE_DEPTH_MAX: u32 = 8;

#[derive(Debug)]
enum Source {
    Embedded(Arc<Program>),
    Substitute(Box<Substitute>),
}

#[derive(Debug)]
pub(super) struct Composite {
    pub(super) cmap: Arc<CMap>,
    /// Advances by CID; NaN where the default counts.
    widths: Vec<[f32; 1]>,
    default_width: f64,
    /// Vertical advance and position vector by CID.
    vertical: Vec<[f32; 3]>,
    default_vertical: [f64; 2],
    glyph_map: Option<Vec<u8>>,
    source: Source,
    collection: Option<Collection>,
    /// For a font that is not embedded: the characters of its codes.
    unicode: Ranges,
    outlines: Mutex<HashMap<u32, Outline>>,
}

/// The `CMap` of an `/Encoding` or `/UseCMap` value.
fn read_cmap(doc: &Document, o: &Obj, depth: u32) -> Arc<CMap> {
    match o {
        Obj::Name(n) => {
            let name = n.bytes();
            CMap::predefined(name).unwrap_or_else(|| Arc::new(CMap::identity(name.ends_with(b"V"))))
        }
        Obj::Stream(s) if depth < BASE_DEPTH_MAX => {
            let base = match doc.get(&s.dict, b"UseCMap") {
                Obj::Null => None,
                o => Some(read_cmap(doc, &o, depth + 1)),
            };
            let mut map = CMap::parse(
                &decode_plain(doc, s, CMAP_BYTES_MAX),
                base,
                CMap::predefined,
            );
            if let Some(v) = doc.int(&s.dict, b"WMode") {
                map.vertical = v == 1;
            }
            Arc::new(map)
        }
        _ => Arc::new(CMap::identity(false)),
    }
}

/// Reads `/W` (one number for each CID) or `/W2` (three).
fn read_metrics<const N: usize>(doc: &Document, o: &Obj) -> Vec<[f32; N]> {
    let mut out: Vec<[f32; N]> = Vec::new();
    let Some(list) = o.arr() else { return out };
    let mut writes = 0;
    let mut set = |first: i64, count: i64, value: &mut dyn FnMut(usize) -> [f32; N]| {
        for i in 0..count {
            let Some(cid) = first.checked_add(i).filter(|&c| c < CIDS_MAX as i64) else {
                return;
            };
            writes += 1;
            if writes > METRIC_WRITES_MAX {
                return;
            }
            if let Ok(cid) = usize::try_from(cid) {
                if out.len() <= cid {
                    out.resize(cid + 1, [f32::NAN; N]);
                }
                out[cid] = value(i as usize);
            }
        }
    };
    let number = |o: &Obj| match o {
        Obj::Ref(_) => doc.resolve(o).num(),
        _ => o.num(),
    };
    let mut items = list.iter();
    while let Some(first) = items.next() {
        let Some(first) = number(first).map(|v| v as i64) else {
            continue;
        };
        let Some(second) = items.next().map(|o| doc.resolve(o)) else {
            break;
        };
        if let Some(values) = second.arr() {
            let value = |i: usize| {
                let mut v = [0.0; N];
                for (k, v) in v.iter_mut().enumerate() {
                    *v = values.get(i * N + k).and_then(number).unwrap_or(0.0) as f32;
                }
                v
            };
            set(first, (values.len() / N) as i64, &mut { value });
        } else if let Some(last) = second.num() {
            let mut v = [0.0; N];
            for v in &mut v {
                *v = items.next().and_then(number).unwrap_or(0.0) as f32;
            }
            // Codes before zero are not written, nor stepped through.
            let from = first.max(0);
            let count = (last as i64).saturating_sub(from).saturating_add(1);
            set(from, count, &mut |_| v);
        }
    }
    out
}

impl Composite {
    pub(super) fn load(
        doc: &Document,
        font: &Dict,
        child: &Dict,
        descriptor: &Descriptor,
        program: Option<Arc<Program>>,
    ) -> Option<Self> {
        let cmap = read_cmap(doc, &doc.get(font, b"Encoding"), 0);
        let info = doc.get(child, b"CIDSystemInfo");
        let ordering = info.dict().map(|d| doc.get(d, b"Ordering"));
        let mut collection = match &ordering {
            Some(Obj::Str(s)) => Collection::from_ordering(s),
            Some(Obj::Name(n)) => Collection::from_ordering(n.bytes()),
            _ => None,
        };
        let mut unicode = Ranges::default();
        let source = if let Some(p) = program {
            Source::Embedded(p)
        } else {
            if collection.is_none()
                && let Some(n) = doc.get(font, b"Encoding").name()
            {
                collection = collection_of(n);
            }
            if collection.is_none()
                && let Some(s) = doc.get(font, b"ToUnicode").stream()
            {
                unicode = to_unicode(&decode_plain(doc, s, CMAP_BYTES_MAX));
            }
            let mut wanted = descriptor.wanted();
            wanted.collection = collection;
            Source::Substitute(Box::new(Substitute::choose(&wanted)?))
        };
        let glyph_map = doc
            .get(child, b"CIDToGIDMap")
            .stream()
            .map(|s| decode_plain(doc, s, GLYPH_MAP_BYTES_MAX))
            .filter(|m| !m.is_empty());
        let (vertical, default_vertical) = if cmap.vertical {
            let d = doc.nums(&doc.get(child, b"DW2"), 2).unwrap_or_default();
            let default = match d[..] {
                [y, w] => [y, w],
                _ => [880.0, -1000.0],
            };
            (read_metrics(doc, &doc.get(child, b"W2")), default)
        } else {
            (Vec::new(), [0.0; 2])
        };
        Some(Self {
            cmap,
            widths: read_metrics(doc, &doc.get(child, b"W")),
            default_width: doc.num(child, b"DW").unwrap_or(1000.0),
            vertical,
            default_vertical,
            glyph_map,
            source,
            collection,
            unicode,
            outlines: Mutex::default(),
        })
    }

    /// The advance of a CID in thousandths.
    fn width(&self, cid: u32) -> f64 {
        match self.widths.get(cid as usize) {
            Some([w]) if !w.is_nan() => f64::from(*w),
            _ => self.default_width,
        }
    }

    /// Whether every code has two bytes.
    pub(super) fn takes_two(&self) -> bool {
        self.cmap.identity
    }

    pub(super) fn decode(&self, mut text: &[u8], out: &mut Vec<Char>) {
        while !text.is_empty() {
            let c = self.cmap.next(text);
            text = text.get(usize::from(c.len).max(1)..).unwrap_or(&[]);
            let width = self.width(c.cid);
            let mut char = Char {
                code: c.value,
                len: c.len,
                glyph: if self.unicode.is_empty() {
                    c.cid
                } else {
                    c.value
                },
                width: thousandth(width),
                ..Char::default()
            };
            if self.cmap.vertical {
                let [w, x, y] = match self.vertical.get(c.cid as usize) {
                    Some(v) if !v[0].is_nan() => v.map(f64::from),
                    _ => [
                        self.default_vertical[1],
                        width / 2.0,
                        self.default_vertical[0],
                    ],
                };
                char.vertical = thousandth(w);
                char.origin = [thousandth(x), thousandth(y)];
            }
            out.push(char);
        }
    }

    pub(super) fn outline(&self, glyph: u32, room: bool, built: impl Fn(&Outline)) -> Outline {
        if let Some(o) = lock(&self.outlines).get(&glyph) {
            return o.clone();
        }
        let o = self.build(glyph);
        if room {
            built(&o);
            lock(&self.outlines).insert(glyph, o.clone());
        }
        o
    }

    fn mapped(&self, cid: u32) -> Option<u32> {
        let map = self.glyph_map.as_ref()?;
        let at = cid as usize * 2;
        Some(super::read::u16_at(map, at).map_or(0, u32::from))
    }

    /// The program and the glyph a CID is drawn with.
    pub(super) fn glyph(&self, glyph: u32) -> Option<(Arc<Program>, u32)> {
        let p = match &self.source {
            Source::Embedded(p) => p,
            Source::Substitute(s) => return self.substitute_glyph(s, glyph),
        };
        let glyph = match (self.mapped(glyph), &**p) {
            (Some(g), _) => g,
            (None, Program::Cff(c) | Program::OpenType(_, c)) => c.cid_glyph(glyph)?,
            (None, _) => glyph,
        };
        Some((p.clone(), glyph))
    }

    fn build(&self, glyph: u32) -> Outline {
        let (p, g) = self.glyph(glyph)?;
        let (mut path, natural) = p.outline(g)?;
        if let Source::Substitute(s) = &self.source {
            let cid = if self.unicode.is_empty() {
                glyph
            } else {
                self.cmap.cid(glyph, 2)
            };
            fit(&mut path, natural, thousandth(self.width(cid)), s.slant);
        }
        super::finished(path)
    }

    /// `glyph` is a CID, or a code when the font has a `ToUnicode` map.
    fn substitute_glyph(&self, s: &Substitute, glyph: u32) -> Option<(Arc<Program>, u32)> {
        if let Some(c) = self.collection {
            return s.by_unicode(c.unicode(glyph)?);
        }
        if let Some(c) = self.unicode.get(glyph).filter(|&c| c != 0) {
            return s.by_unicode(c);
        }
        // The CIDs are the glyphs of a font we do not have. Those of most
        // TrueType fonts start in the order of the Macintosh.
        let g = self.mapped(glyph).unwrap_or(glyph);
        if let Some(found) = s.by_number(g) {
            return Some(found);
        }
        s.by_name(
            MAC_GLYPHS
                .get(g as usize)
                .filter(|n| !n.starts_with('.'))?
                .as_bytes(),
        )
    }
}

/// The collection of a predefined `CMap`, when the font does not tell.
fn collection_of(name: &[u8]) -> Option<Collection> {
    let has = |list: &[&str]| {
        list.iter()
            .any(|p| name.windows(p.len()).any(|w| w == p.as_bytes()))
    };
    if has(&["Identity"]) {
        None
    } else if has(&["GB"]) {
        Some(Collection::Gb1)
    } else if has(&["CNS", "B5"]) {
        Some(Collection::Cns1)
    } else if has(&["KS"]) {
        Some(Collection::Korea1)
    } else if has(&["JIS", "RKSJ", "EUC-"]) || name == b"H" || name == b"V" {
        Some(Collection::Japan1)
    } else {
        None
    }
}
