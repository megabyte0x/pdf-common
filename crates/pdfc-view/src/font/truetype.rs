//! TrueType and OpenType containers: tables, character maps and `glyf`
//! outlines (ISO/IEC 14496-22).
use super::hint::Hinter;
use super::read::{Blob, i16_at, u8_at, u16_at, u32_at};
use super::tables::MAC_GLYPHS;
use crate::path::Path;
use std::collections::HashMap;
use std::sync::OnceLock;

/// What every `head` table holds at byte 12.
const HEAD_MAGIC: u32 = 0x5f0f_3cf5;
/// Entries of a table directory.
const TABLES_MAX: usize = 256;
/// Subtables of a `cmap`.
const CHARACTER_MAPS_MAX: usize = 64;
/// Nested composite glyphs.
const COMPOSITE_DEPTH_MAX: u32 = 8;
/// Components of a glyph, counting those of its components.
const COMPONENTS_MAX: u32 = 4096;
/// Points of a glyph, counting those of its components.
const POINTS_MAX: usize = 1 << 17;
/// Glyphs a font may have.
const GLYPHS_MAX: usize = 1 << 16;

/// Bytes of a font program that may put glyphs together.
const ASSEMBLER_BYTES_MIN: usize = 4096;
/// Glyphs of a font that may be put together by shorter programs.
const ASSEMBLED_GLYPHS_MIN: usize = 5000;
/// Glyphs looked at for the number of their strokes.
const LOOKED_AT_MAX: usize = 256;
/// Contours of a glyph that may be put together from strokes.
const STROKES_MIN: usize = 6;
/// Less than one in so many such glyphs do not make a font of characters.
const FEW: usize = 8;
/// Glyphs tried with instructions and without them.
const SAMPLES: usize = 9;
/// How far instructions move points when a font depends on them, in ems.
/// Those that only fit a glyph to the grid move them a tenth of this.
const MOVED_MIN: f64 = 0.03;

/// A point in font units.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Point {
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) on: bool,
    /// Last point of its contour.
    pub(super) end: bool,
}

/// One subtable of `cmap`.
#[derive(Clone, Copy, Debug)]
pub(super) struct CharMap {
    pub(super) platform: u16,
    pub(super) encoding: u16,
    format: u16,
    at: usize,
}

/// A font in an sfnt container.
#[derive(Debug)]
pub(super) struct TrueType {
    pub(super) cff: Blob,
    glyf: Blob,
    loca: Blob,
    hmtx: Blob,
    post: Blob,
    cmap: Blob,
    pub(super) maps: Vec<CharMap>,
    long_loca: bool,
    pub(super) glyphs: usize,
    /// Glyphs with an advance of their own in `hmtx`.
    metrics: usize,
    pub(super) units: f64,
    names: OnceLock<HashMap<Box<[u8]>, u16>>,
    /// `fpgm`, `prep`, `cvt ` and `maxp`.
    programs: [Blob; 4],
    hinter: OnceLock<Option<Hinter>>,
}

/// Whether the data look like an sfnt container.
pub(super) fn is_sfnt(d: &[u8]) -> bool {
    matches!(
        d.first_chunk::<4>(),
        Some(b"\0\x01\0\0" | b"true" | b"OTTO" | b"ttcf" | b"typ1" | b"\0\x02\0\0")
    )
}

impl TrueType {
    /// Reads the font with a number in a collection, or the only one.
    pub(super) fn parse(data: &Blob, number: u32) -> Option<Self> {
        let d = data.bytes();
        let mut at = 0;
        if d.first_chunk() == Some(b"ttcf") {
            let count = u32_at(d, 8)?;
            let k = if number < count { number } else { 0 };
            at = u32_at(d, 12 + 4 * k as usize)? as usize;
        }
        let count = usize::from(u16_at(d, at.checked_add(4)?)?).min(TABLES_MAX);
        let find = |tag: &[u8; 4], early: usize| {
            let records = (0..count).map_while(|i| d.get(at + 12 + i * 16..at + 28 + i * 16));
            let mut best = data.slice(0, 0);
            for r in records {
                if r[..4] == tag[..] {
                    let start = u32_at(r, 8).unwrap_or(0) as usize;
                    let len = u32_at(r, 12).unwrap_or(0) as usize;
                    // A table beyond the end counts as missing.
                    if best.is_empty() && start < d.len() {
                        best = data.slice(start.saturating_sub(early), len);
                    }
                }
            }
            best
        };
        let (head, hhea, maxp) = (find(b"head", 0), find(b"hhea", 0), find(b"maxp", 0));
        let (glyf, loca, cff, mut cmap) = (
            find(b"glyf", 0),
            find(b"loca", 0),
            find(b"CFF ", 0),
            find(b"cmap", 0),
        );
        // Where a byte was lost on the way, the tables behind it are not where
        // the file says, and the outlines can be cut anywhere.
        let magic = |head: &Blob| u32_at(head.bytes(), 12) == Some(HEAD_MAGIC);
        if !magic(&head) && magic(&find(b"head", 1)) {
            return None;
        }
        // Without `glyf` every glyph is blank, as some invisible fonts are.
        let blank = glyf.is_empty() && !(head.is_empty() && maxp.is_empty());
        if cff.is_empty() && loca.is_empty() && !blank {
            return None;
        }
        let units = f64::from(u16_at(head.bytes(), 18).unwrap_or(0));
        let units = if units < 16.0 { 1000.0 } else { units };
        let entries = loca.bytes().len();
        let mut long_loca = u16_at(head.bytes(), 50).unwrap_or(0) != 0;
        let mut glyphs = usize::from(u16_at(maxp.bytes(), 4).unwrap_or(0));
        if glyphs > 0 && cff.is_empty() && !blank {
            // Trust the size of `loca` over a flag that contradicts it.
            let (short, long) = ((glyphs + 1) * 2, (glyphs + 1) * 4);
            let contradicts = if long_loca {
                (short..long).contains(&entries)
            } else {
                entries >= long
            };
            if contradicts {
                long_loca = !loca_ascends(loca.bytes());
            }
        }
        if cff.is_empty() && !blank {
            let listed = (entries / if long_loca { 4 } else { 2 }).saturating_sub(1);
            if glyphs == 0 || listed < glyphs {
                glyphs = listed;
            }
        }
        let mut maps = read_maps(cmap.bytes());
        if maps.is_empty() && !cmap.is_empty() {
            // Seen in the wild: a table that starts a byte earlier.
            cmap = find(b"cmap", 1);
            maps = read_maps(cmap.bytes());
        }
        Some(Self {
            cff,
            glyf,
            loca,
            hmtx: find(b"hmtx", 0),
            post: find(b"post", 0),
            cmap,
            maps,
            long_loca,
            glyphs: glyphs.min(GLYPHS_MAX),
            metrics: usize::from(u16_at(hhea.bytes(), 34).unwrap_or(0)),
            units,
            names: OnceLock::new(),
            programs: [
                find(b"fpgm", 0),
                find(b"prep", 0),
                find(b"cvt ", 0),
                maxp.clone(),
            ],
            hinter: OnceLock::new(),
        })
    }

    /// The advance and the left side bearing of a glyph, in font units.
    pub(super) fn metrics(&self, glyph: u32) -> Option<(f64, Option<f64>)> {
        let d = self.hmtx.bytes();
        let glyph = glyph as usize;
        // The last advance is good for all the glyphs after it.
        let k = glyph.min(self.metrics.checked_sub(1)?);
        let advance = u16_at(d, k * 4)?;
        let bearing = if glyph < self.metrics {
            i16_at(d, glyph * 4 + 2)
        } else {
            i16_at(d, self.metrics * 4 + (glyph - self.metrics) * 2)
        };
        Some((f64::from(advance), bearing.map(f64::from)))
    }

    fn glyph_data(&self, glyph: u32) -> Option<&[u8]> {
        let (d, g) = (self.loca.bytes(), glyph as usize);
        let glyf = self.glyf.bytes();
        let (a, b) = if self.long_loca {
            (
                u32_at(d, g * 4)? as usize,
                u32_at(d, g * 4 + 4).map(|v| v as usize),
            )
        } else {
            let at = |k| u16_at(d, k).map(|v| usize::from(v) * 2);
            (at(g * 2)?, at(g * 2 + 2))
        };
        // Without a usable end the glyph may go on to the end of the table.
        let b = b.filter(|&b| b >= a).unwrap_or(glyf.len()).min(glyf.len());
        glyf.get(a..b).filter(|g| g.len() >= 10)
    }

    /// The points of a glyph in font units, moved so that its origin is at
    /// its left side bearing point, as rasterizers place it.
    fn load(&self, glyph: u32, hinter: Option<&Hinter>) -> Vec<Point> {
        let mut load = Load {
            font: self,
            points: Vec::new(),
            components: 0,
            origin: 0.0,
            hinter,
        };
        load.glyph(glyph, 0);
        let mut points = load.points;
        if load.origin != 0.0 {
            for p in &mut points {
                p.x -= load.origin;
            }
        }
        points
    }

    /// The font's programs, if they are what puts its glyphs together.
    ///
    /// A few old Chinese fonts keep the strokes of a character apart until
    /// instructions move them. Such a font is known by what they do to some
    /// of its glyphs. Only fonts with a long font program or thousands of
    /// glyphs are tried, since it takes a while and no other needs it.
    fn hinter(&self) -> Option<&Hinter> {
        let make = || {
            let [font, control, values, maxp] = &self.programs;
            if font.bytes().len() < ASSEMBLER_BYTES_MIN && self.glyphs < ASSEMBLED_GLYPHS_MIN {
                return None;
            }
            if font.is_empty() && control.is_empty() {
                return None;
            }
            let hinter = Hinter::new(
                font.clone(),
                control.clone(),
                values.bytes(),
                maxp.bytes(),
                self.units,
            )?;
            let moved = |glyph: usize| {
                let (was, now) = (
                    self.load(glyph as u32, None),
                    self.load(glyph as u32, Some(&hinter)),
                );
                let far = |(a, b): (&Point, &Point)| (a.x - b.x).abs().max((a.y - b.y).abs());
                was.iter().zip(&now).map(far).fold(0.0, f64::max)
            };
            // Taken from all over the font, and only characters of several
            // strokes: its letters are ordinary, and those of other fonts can
            // go astray when a part of the font was left out.
            let drawn: Vec<usize> = (3..self.glyphs)
                .filter(|&g| self.glyph_data(g as u32).is_some())
                .collect();
            let step = drawn.len().div_ceil(LOOKED_AT_MAX).max(1);
            let strokes = |g: usize| self.load(g as u32, None).iter().filter(|p| p.end).count();
            let looked_at = drawn.len().div_ceil(step);
            let built: Vec<usize> = drawn
                .into_iter()
                .step_by(step)
                .filter(|&g| strokes(g) >= STROKES_MIN)
                .collect();
            if built.len() * FEW < looked_at {
                return None;
            }
            let step = built.len().div_ceil(SAMPLES).max(1);
            let mut moves: Vec<f64> = built.iter().step_by(step).map(|&g| moved(g)).collect();
            moves.sort_by(|a, b| b.total_cmp(a));
            let middle = moves.get(moves.len() / 2)?;
            (*middle > MOVED_MIN * self.units).then_some(hinter)
        };
        self.hinter.get_or_init(make).as_ref()
    }

    /// A glyph's outline in units of the em.
    pub(super) fn outline(&self, glyph: u32) -> Path {
        let mut path = Path::default();
        trace(
            &self.load(glyph, self.hinter()),
            1.0 / self.units,
            &mut path,
        );
        path
    }

    pub(super) fn map(&self, platform: u16, encoding: u16) -> Option<&CharMap> {
        self.maps
            .iter()
            .find(|m| m.platform == platform && m.encoding == encoding)
    }

    /// The best subtable for Unicode characters.
    pub(super) fn unicode_map(&self) -> Option<&CharMap> {
        self.map(3, 10)
            .or_else(|| self.map(0, 4))
            .or_else(|| self.map(0, 6))
            .or_else(|| self.map(3, 1))
            .or_else(|| self.maps.iter().find(|m| m.platform == 0 && m.format != 14))
    }

    /// The glyph of a character in a subtable; `None` instead of glyph 0.
    pub(super) fn lookup(&self, map: &CharMap, code: u32) -> Option<u32> {
        let g = lookup(self.cmap.bytes().get(map.at..)?, map.format, code)?;
        (g != 0 && (g as usize) < self.glyphs).then_some(g)
    }

    /// The glyph with a name in `post`.
    pub(super) fn by_name(&self, name: &[u8]) -> Option<u32> {
        let names = self
            .names
            .get_or_init(|| read_names(self.post.bytes(), self.glyphs));
        names.get(name).map(|&g| u32::from(g))
    }
    /// Whether `post` names the glyphs.
    pub(super) fn has_names(&self) -> bool {
        matches!(
            u32_at(self.post.bytes(), 0),
            Some(0x1_0000 | 0x2_0000 | 0x2_8000)
        )
    }
}

/// Whether the offsets of `loca`, read as short ones, never go down.
fn loca_ascends(d: &[u8]) -> bool {
    let offsets = d.as_chunks::<2>().0;
    offsets.iter().map(|c| u16::from_be_bytes(*c)).is_sorted()
}

fn read_maps(d: &[u8]) -> Vec<CharMap> {
    let count = usize::from(u16_at(d, 2).unwrap_or(0)).min(CHARACTER_MAPS_MAX);
    let read = |i: usize| {
        let at = 4 + i * 8;
        let start = u32_at(d, at + 4)? as usize;
        Some(CharMap {
            platform: u16_at(d, at)?,
            encoding: u16_at(d, at + 2)?,
            format: u16_at(d, start).filter(|f| *f <= 14)?,
            at: start,
        })
    };
    (0..count).filter_map(read).collect()
}

/// Finds a character in a `cmap` subtable that starts at `d`.
fn lookup(d: &[u8], format: u16, code: u32) -> Option<u32> {
    let c = code as usize;
    let glyph = match format {
        0 => u32::from(u8_at(d, 6 + c.min(256)).filter(|_| c < 256)?),
        2 => {
            let (high, low) = (c >> 8, c & 255);
            if high > 255 {
                return None;
            }
            // A one-byte code uses subheader 0, a two-byte code any other.
            let key = |b: usize| u16_at(d, 6 + b * 2).map(usize::from);
            let sub = if high == 0 { key(low)? } else { key(high)? };
            if (high == 0) != (sub == 0) {
                return None;
            }
            let at = 518 + sub;
            let first = usize::from(u16_at(d, at)?);
            let count = usize::from(u16_at(d, at + 2)?);
            let k = low.checked_sub(first).filter(|&k| k < count)?;
            let range = usize::from(u16_at(d, at + 6)?);
            match u16_at(d, at + 6 + range + k * 2)? {
                0 => 0,
                g => u32::from(g.wrapping_add(u16_at(d, at + 4)?)),
            }
        }
        4 => return lookup_segments(d, u16::try_from(code).ok()?),
        6 => {
            let k = c.checked_sub(usize::from(u16_at(d, 6)?))?;
            u32::from(u16_at(d, 10 + k * 2).filter(|_| k < usize::from(u16_at(d, 8).unwrap_or(0)))?)
        }
        10 => {
            let k = c.checked_sub(u32_at(d, 12)? as usize)?;
            u32::from(u16_at(d, 20 + k * 2).filter(|_| k < u32_at(d, 16).unwrap_or(0) as usize)?)
        }
        12 | 13 => {
            // Groups sorted by their last character.
            let count = (u32_at(d, 12)? as usize).min(d.len() / 12);
            let (mut low, mut high) = (0, count);
            while low < high {
                let mid = usize::midpoint(low, high);
                if u32_at(d, 16 + mid * 12 + 4)? < code {
                    low = mid + 1;
                } else {
                    high = mid;
                }
            }
            if low == count {
                return None;
            }
            let at = 16 + low * 12;
            let k = code.checked_sub(u32_at(d, at)?)?;
            u32_at(d, at + 8)?.checked_add(if format == 12 { k } else { 0 })?
        }
        _ => return None,
    };
    Some(glyph)
}

/// Format 4. Segments may be out of order in damaged fonts: try them all.
fn lookup_segments(d: &[u8], code: u16) -> Option<u32> {
    let size = usize::from(u16_at(d, 6)? & !1);
    for at in (14..14 + size).step_by(2) {
        let end = u16_at(d, at)?;
        if end < code {
            continue;
        }
        let start = u16_at(d, at + 2 + size)?;
        if start > code {
            continue;
        }
        let delta = u16_at(d, at + 2 + size * 2)?;
        let place = at + 2 + size * 3;
        let range = u16_at(d, place).unwrap_or(0);
        let glyph = if range == 0 || range == 0xffff {
            code.wrapping_add(delta)
        } else {
            match u16_at(
                d,
                place + usize::from(range) + usize::from(code - start) * 2,
            ) {
                None | Some(0) => 0,
                Some(g) => g.wrapping_add(delta),
            }
        };
        if glyph != 0 {
            return Some(u32::from(glyph));
        }
    }
    None
}

fn read_names(d: &[u8], glyphs: usize) -> HashMap<Box<[u8]>, u16> {
    let mut map = HashMap::new();
    let mac = |i: usize| MAC_GLYPHS.get(i).map(|s| s.as_bytes());
    match u32_at(d, 0) {
        Some(0x1_0000) => {
            for g in 0..glyphs.min(MAC_GLYPHS.len()) {
                map.entry(Box::from(mac(g).unwrap_or(b"")))
                    .or_insert(g as u16);
            }
        }
        Some(0x2_0000) => {
            let count = usize::from(u16_at(d, 32).unwrap_or(0));
            let mut strings = Vec::new();
            let mut at = 34 + count * 2;
            while let Some(&n) = d.get(at) {
                let Some(s) = d.get(at + 1..at + 1 + usize::from(n)) else {
                    break;
                };
                strings.push(s);
                at += 1 + usize::from(n);
            }
            for g in 0..count {
                let Some(i) = u16_at(d, 34 + g * 2).map(usize::from) else {
                    break;
                };
                let name = match i.checked_sub(MAC_GLYPHS.len()) {
                    None => mac(i),
                    Some(k) => strings.get(k).copied(),
                };
                if let Some(name) = name {
                    map.entry(Box::from(name)).or_insert(g as u16);
                }
            }
        }
        Some(0x2_8000) => {
            let count = usize::from(u16_at(d, 32).unwrap_or(0));
            for g in 0..count {
                let Some(&o) = d.get(34 + g) else { break };
                let i = g as i64 + i64::from(o as i8);
                if let Some(name) = usize::try_from(i).ok().and_then(mac) {
                    map.entry(Box::from(name)).or_insert(g as u16);
                }
            }
        }
        _ => {}
    }
    map
}

struct Load<'a> {
    font: &'a TrueType,
    points: Vec<Point>,
    components: u32,
    /// Where the origin of the last glyph is, on its left side bearing.
    origin: f64,
    hinter: Option<&'a Hinter>,
}

impl Load<'_> {
    /// Appends the points of a glyph.
    fn glyph(&mut self, glyph: u32, depth: u32) -> Option<()> {
        self.origin = 0.0;
        let d = self.font.glyph_data(glyph)?;
        let contours = i16_at(d, 0)?;
        let start = self.points.len();
        let (advance, bearing) = self.font.metrics(glyph).unwrap_or_default();
        let left = f64::from(i16_at(d, 2)?);
        if self.font.metrics > 0 {
            self.origin = left - bearing.unwrap_or(0.0);
        }
        if contours >= 0 {
            simple(d, contours as usize, &mut self.points)?;
            let at = 10 + contours as usize * 2;
            let len = usize::from(u16_at(d, at)?);
            self.instruct(d.get(at + 2..at + 2 + len)?, start, advance);
            return Some(());
        }
        if depth >= COMPOSITE_DEPTH_MAX {
            return None;
        }
        let mut origin = self.origin;
        let mut at = 10;
        let mut instructions = false;
        while let Some(part) = Component::read(d, &mut at) {
            self.components += 1;
            if self.components > COMPONENTS_MAX || self.points.len() > POINTS_MAX {
                return None;
            }
            let first = self.points.len();
            self.glyph(part.glyph, depth + 1);
            // USE_MY_METRICS: the measures are those of this component.
            if part.flags & 0x200 != 0 {
                origin = self.origin;
            }
            let (own, new) = self.points.split_at_mut(first);
            part.place(own.get(start..).unwrap_or(&[]), new);
            instructions |= part.flags & 0x100 != 0;
            if !part.more {
                break;
            }
        }
        self.origin = origin;
        if instructions {
            let len = usize::from(u16_at(d, at)?);
            self.instruct(d.get(at + 2..at + 2 + len)?, start, advance);
        }
        Some(())
    }

    /// Runs the program of the glyph whose points begin at `start`.
    fn instruct(&mut self, program: &[u8], start: usize, advance: f64) {
        let Some(hinter) = self.hinter else { return };
        if program.is_empty() {
            return;
        }
        let end = self.points.len();
        let phantom = |x: f64| Point {
            x,
            on: true,
            ..Point::default()
        };
        let own = [self.origin, self.origin + advance, 0.0, 0.0].map(phantom);
        self.points.extend(own);
        hinter.apply(program, &mut self.points[start..]);
        self.origin = self.points[end].x;
        self.points.truncate(end);
    }
}

/// One component of a composite glyph.
#[derive(Clone, Copy, Debug)]
pub(super) struct Component {
    pub(super) flags: u16,
    pub(super) glyph: u32,
    pub(super) args: [i32; 2],
    pub(super) matrix: [f64; 4],
    pub(super) more: bool,
}

impl Component {
    pub(super) fn read(d: &[u8], at: &mut usize) -> Option<Self> {
        let flags = u16_at(d, *at)?;
        let glyph = u32::from(u16_at(d, *at + 2)?);
        *at += 4;
        let args = match (flags & 1 != 0, flags & 2 != 0) {
            (true, true) => [i32::from(i16_at(d, *at)?), i32::from(i16_at(d, *at + 2)?)],
            (true, false) => [i32::from(u16_at(d, *at)?), i32::from(u16_at(d, *at + 2)?)],
            (false, true) => [0, 1].map(|k| i32::from(d.get(*at + k).copied().unwrap_or(0) as i8)),
            (false, false) => [0, 1].map(|k| i32::from(d.get(*at + k).copied().unwrap_or(0))),
        };
        *at += if flags & 1 != 0 { 4 } else { 2 };
        let mut matrix = [1.0, 0.0, 0.0, 1.0];
        let mut next = || {
            let v = i16_at(d, *at).unwrap_or(0);
            *at += 2;
            f64::from(v) / 16384.0
        };
        if flags & 0x08 != 0 {
            matrix[0] = next();
            matrix[3] = matrix[0];
        } else if flags & 0x40 != 0 {
            matrix[0] = next();
            matrix[3] = next();
        } else if flags & 0x80 != 0 {
            matrix = [next(), next(), next(), next()];
        }
        Some(Self {
            flags,
            glyph,
            args,
            matrix,
            more: flags & 0x20 != 0,
        })
    }

    /// The offset of the component, unless it is given by two points.
    pub(super) fn offset(&self) -> Option<[f64; 2]> {
        if self.flags & 2 == 0 {
            return None;
        }
        let mut o = self.args.map(f64::from);
        // SCALED_COMPONENT_OFFSET: the offset is scaled like the points.
        if self.flags & 0x800 != 0 {
            let m = &self.matrix;
            o[0] *= m[0].hypot(m[1]);
            o[1] *= m[2].hypot(m[3]);
        }
        Some(o)
    }

    /// Scales and moves the component's points; `own` are those before it.
    pub(super) fn place(&self, own: &[Point], new: &mut [Point]) {
        let m = &self.matrix;
        if self.flags & 0xc8 != 0 {
            for p in new.iter_mut() {
                (p.x, p.y) = (p.x * m[0] + p.y * m[2], p.x * m[1] + p.y * m[3]);
            }
        }
        let [dx, dy] = self.offset().unwrap_or_else(|| {
            let (a, b) = (
                own.get(self.args[0] as usize),
                new.get(self.args[1] as usize),
            );
            match (a, b) {
                (Some(a), Some(b)) => [a.x - b.x, a.y - b.y],
                _ => [0.0; 2],
            }
        });
        for p in new {
            p.x += dx;
            p.y += dy;
        }
    }
}

/// Reads a simple glyph, whose program follows the contour ends. A glyph
/// that is cut short has no points.
pub(super) fn simple(d: &[u8], contours: usize, out: &mut Vec<Point>) -> Option<()> {
    if contours == 0 {
        return Some(());
    }
    let ends = |k: usize| u16_at(d, 10 + k * 2).map(usize::from);
    let count = ends(contours - 1)? + 1;
    let skip = usize::from(u16_at(d, 10 + contours * 2)?);
    let mut at = 12 + contours * 2 + skip;
    if count > d.len() * 256 || out.len() + count > POINTS_MAX {
        return None;
    }
    let first = out.len();
    let mut flags = Vec::with_capacity(count);
    while flags.len() < count {
        let f = *d.get(at)?;
        at += 1;
        let mut n = 1;
        if f & 8 != 0 {
            n += usize::from(*d.get(at)?);
            at += 1;
        }
        flags.extend(std::iter::repeat_n(f, n.min(count - flags.len())));
    }
    out.extend(flags.iter().map(|f| Point {
        on: f & 1 != 0,
        ..Point::default()
    }));
    let new = &mut out[first..];
    axis(d, &mut at, &flags, [2, 16], |i, v| new[i].x = v);
    axis(d, &mut at, &flags, [4, 32], |i, v| new[i].y = v);
    let mut before = None;
    for k in 0..contours {
        let e = ends(k)?;
        if before.is_none_or(|b| e > b)
            && let Some(p) = new.get_mut(e)
        {
            p.end = true;
        }
        before = Some(e);
    }
    Some(())
}

/// Reads the coordinates of one axis; `bits` are its flags for a short step
/// and for its sign (or, in a long step, for none).
fn axis(d: &[u8], at: &mut usize, flags: &[u8], bits: [u8; 2], mut set: impl FnMut(usize, f64)) {
    let mut v = 0i32;
    for (i, &f) in flags.iter().enumerate() {
        if f & bits[0] != 0 {
            // A glyph cut in its coordinates keeps the points it has.
            let b = i32::from(d.get(*at).copied().unwrap_or(0));
            *at += 1;
            v += if f & bits[1] != 0 { b } else { -b };
        } else if f & bits[1] == 0 {
            v += i32::from(i16_at(d, *at).unwrap_or(0));
            *at += 2;
        }
        set(i, f64::from(v));
    }
}

/// A quadratic curve as the same cubic one.
fn quadratic(path: &mut Path, from: [f64; 2], q: [f64; 2], to: [f64; 2]) {
    let third = |a: f64, b: f64| a + (b - a) * 2.0 / 3.0;
    path.curve_to(
        [third(from[0], q[0]), third(from[1], q[1])],
        [third(to[0], q[0]), third(to[1], q[1])],
        to,
    );
}

/// Turns points into a path: quadratic curves become cubic ones.
pub(super) fn trace(points: &[Point], scale: f64, path: &mut Path) {
    for c in points.split_inclusive(|p| p.end) {
        if c.len() < 2 {
            continue;
        }
        let at = |i: usize| [c[i % c.len()].x * scale, c[i % c.len()].y * scale];
        let mid = |a: [f64; 2], b: [f64; 2]| [f64::midpoint(a[0], b[0]), f64::midpoint(a[1], b[1])];
        // Start on the curve: at a point, or between two controls.
        let (first, start) = match c.iter().position(|p| p.on) {
            Some(i) => (i, at(i)),
            None => (0, mid(at(c.len() - 1), at(0))),
        };
        path.move_to(start[0], start[1]);
        let mut from = start;
        let mut control: Option<[f64; 2]> = None;
        let skip = usize::from(c[first].on);
        for k in skip..c.len() {
            let (p, on) = (at(first + k), c[(first + k) % c.len()].on);
            match (control, on) {
                (None, true) => {
                    path.line_to(p[0], p[1]);
                    from = p;
                }
                (None, false) => control = Some(p),
                (Some(q), true) => {
                    quadratic(path, from, q, p);
                    from = p;
                    control = None;
                }
                (Some(q), false) => {
                    let m = mid(q, p);
                    quadratic(path, from, q, m);
                    from = m;
                    control = Some(p);
                }
            }
        }
        if let Some(q) = control {
            quadratic(path, from, q, start);
        }
        path.close();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]
    use super::super::fixtures::{glyf_composite, glyf_square, truetype, words};
    use super::*;
    use std::sync::Arc;

    fn parse(d: Vec<u8>) -> TrueType {
        TrueType::parse(&Blob::new(Arc::new(d)), 0).expect("font")
    }
    fn bounds(f: &TrueType, g: u32) -> [f64; 4] {
        f.outline(g).bounds().map(|v| (v * 1e6).round() / 1e3)
    }

    #[test]
    fn components_are_scaled_and_placed() {
        let half = 1 << 13;
        let glyphs = [
            glyf_square(0, 100, 200),
            // Offsets, unscaled and scaled; one scale and two.
            glyf_composite(&[(0x3 | 0x8, 0, &[10, 20, half])]),
            glyf_composite(&[(0x3 | 0x808, 0, &[10, 20, half])]),
            glyf_composite(&[(0x3 | 0x40, 0, &[0, 0, half, 2 * half])]),
            // A quarter turn.
            glyf_composite(&[(0x3 | 0x80, 0, &[0, 0, 0, 2 * half, -2 * half, 0])]),
            // Point 0 of the second on point 2 of the first.
            glyf_composite(&[(0x3, 0, &[0, 0]), (0x1, 0, &[2, 0])]),
        ];
        let f = parse(truetype(&glyphs, &[], &[]));
        assert_eq!(bounds(&f, 0), [0.0, 0.0, 100.0, 200.0]);
        assert_eq!(bounds(&f, 1), [10.0, 20.0, 60.0, 120.0]);
        assert_eq!(bounds(&f, 2), [5.0, 10.0, 55.0, 110.0]);
        assert_eq!(bounds(&f, 3), [0.0, 0.0, 50.0, 200.0]);
        assert_eq!(bounds(&f, 4), [-200.0, 0.0, 0.0, 100.0]);
        assert_eq!(bounds(&f, 5), [0.0, 0.0, 200.0, 400.0]);
    }

    #[test]
    fn composites_of_themselves_end() {
        let part: (u16, u16, &[i16]) = (0x3, 0, &[1, 1]);
        let f = parse(truetype(&[glyf_composite(&[part; 60])], &[], &[]));
        assert!(f.outline(0).is_empty());
        let boxes = |n: usize| {
            let part: (u16, u16, &[i16]) = (0x3, 0, &[1, 1]);
            let f = parse(truetype(
                &[glyf_square(0, 1, 1), glyf_composite(&vec![part; n])],
                &[],
                &[],
            ));
            f.load(1, None).len()
        };
        let max = COMPONENTS_MAX as usize;
        assert_eq!((boxes(max), boxes(max + 1)), (max * 4, max * 4));
    }

    #[test]
    fn every_format_of_character_map_is_read() {
        let mut zero = words(&[0, 262, 0]);
        zero.extend((0..=255).map(|c| u8::from(c == 65)));
        let mut two = vec![2, 0, 0];
        two.extend((0..256).map(|b| if b == 0x81 { 8 } else { 0 }));
        // Subheader 0 for one byte; subheader 1 for two bytes.
        two.extend([65, 1, 0, 10, 0x40, 2, 1, 4, 1, 1, 1]);
        let four = [
            4, 32, 0, 4, 0, 0, 0, 66, 0xffff, 0, 65, 0xffff, 0xffc0, 1, 0, 0,
        ];
        let long = |f: u16, v: &[u16]| words(&[&[f, 0, 0, 0, 0, 0], v].concat());
        let maps = [
            (1, 0, zero),
            (3, 2, words(&two)),
            (3, 1, words(&four)),
            (1, 9, words(&[6, 14, 0, 65, 2, 1, 2])),
            (3, 9, long(10, &[0, 65, 0, 2, 1, 2])),
            (3, 10, long(12, &[0, 1, 1, 0xf600, 1, 0xf601, 0, 1])),
            (3, 13, long(13, &[0, 1, 0, 65, 0, 80, 0, 2])),
        ];
        let glyphs = vec![glyf_square(0, 1, 1); 3];
        let f = parse(truetype(&glyphs, &maps, &[]));
        let get = |p, e, c| f.lookup(f.map(p, e).expect("map"), c);
        assert_eq!([65, 66, 300].map(|c| get(1, 0, c)), [Some(1), None, None]);
        assert_eq!(
            [65, 0x8140, 0x8141, 0x8142, 0x81].map(|c| get(3, 2, c)),
            [Some(1), Some(2), Some(2), None, None]
        );
        assert_eq!(
            [64, 65, 66, 67, 0x1_0041].map(|c| get(3, 1, c)),
            [None, Some(1), Some(2), None, None]
        );
        assert_eq!(
            [64, 65, 66, 67].map(|c| get(1, 9, c)),
            [None, Some(1), Some(2), None]
        );
        assert_eq!(
            [64, 65, 66, 67].map(|c| get(3, 9, c)),
            [None, Some(1), Some(2), None]
        );
        assert_eq!(
            [0x1f600, 0x1f601, 0x1f602].map(|c| get(3, 10, c)),
            [Some(1), Some(2), None]
        );
        assert_eq!(
            [64, 65, 80, 81].map(|c| get(3, 13, c)),
            [None, Some(2), Some(2), None]
        );
    }

    #[test]
    fn names_come_from_post() {
        let mut post = words(&[2, 0]);
        post.resize(32, 0);
        post.extend(words(&[3, 0, 36, 258]));
        post.extend(b"\x03box");
        let f = parse(truetype(
            &vec![glyf_square(0, 1, 1); 3],
            &[],
            &[(b"post", post)],
        ));
        assert!(f.has_names());
        assert_eq!(
            [&b"A"[..], b"box", b"B"].map(|n| f.by_name(n)),
            [Some(1), Some(2), None]
        );
    }

    #[test]
    fn cut_fonts_do_no_harm() {
        let four = words(&[
            4, 32, 0, 4, 0, 0, 0, 66, 0xffff, 0, 65, 0xffff, 0xffc0, 1, 0, 0,
        ]);
        let glyphs = [
            glyf_square(0, 9, 9),
            glyf_composite(&[(0x3, 0, &[1, 1]), (0x1, 0, &[2, 0])]),
        ];
        let whole = truetype(&glyphs, &[(3, 1, four)], &[]);
        for n in 0..whole.len() {
            let mut odd = whole.clone();
            odd[n] ^= 0xff;
            for d in [whole[..n].to_vec(), odd] {
                if let Some(f) = TrueType::parse(&Blob::new(Arc::new(d)), 0) {
                    let _ = (f.outline(0), f.outline(1), f.by_name(b"A"));
                    for m in &f.maps {
                        f.lookup(m, 65);
                    }
                }
            }
        }
    }

    #[test]
    fn a_font_without_outlines_is_blank() {
        let mut d = truetype(&[glyf_square(0, 9, 9)], &[], &[]);
        for tag in [b"glyf", b"loca"] {
            let at = d.windows(4).position(|w| w == tag).expect("table");
            d[at] = b'x';
        }
        assert!(parse(d).outline(0).is_empty());
    }
}
