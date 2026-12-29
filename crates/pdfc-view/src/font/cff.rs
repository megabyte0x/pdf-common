//! Compact Font Format programs (Technotes 5176 and 5177).
use super::pen::Pen;
use super::read::{Blob, u8_at, u16_at, uint_at};
use super::tables::CFF_STRINGS;
use crate::path::{Matrix, Path};
use pdfc_encoding::pdf::BuiltinEncoding;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// Operands a DICT operator may have.
const DICT_OPERANDS_MAX: usize = 48;
/// Font DICTs of a CID-keyed font.
const FONT_DICTS_MAX: usize = 256;
/// Operands on the stack of a charstring (CFF2 allows as many).
const STACK_MAX: usize = 513;
/// Nested subroutine calls.
const SUBR_DEPTH_MAX: u32 = 16;
/// Operators and operands run for one glyph.
const GLYPH_STEPS_MAX: u32 = 1 << 19;
/// Operators and operands run for all the glyphs of a font.
const FONT_STEPS_MAX: u64 = 1 << 28;
const MILLI: Matrix = Matrix([0.001, 0.0, 0.0, 0.001, 0.0, 0.0]);

/// Where the entries of an INDEX are.
#[derive(Clone, Copy, Debug, Default)]
struct Index {
    count: usize,
    offset_size: usize,
    offsets: usize,
    /// Offsets count from here (one byte before the data).
    base: usize,
}

impl Index {
    /// Reads an INDEX and tells where it ends.
    fn read(d: &[u8], at: usize) -> Option<(Self, usize)> {
        let count = usize::from(u16_at(d, at)?);
        if count == 0 {
            return Some((Self::default(), at + 2));
        }
        let offset_size = usize::from(u8_at(d, at + 2)?);
        if !(1..=4).contains(&offset_size) {
            return None;
        }
        let offsets = at + 3;
        let base = offsets + (count + 1) * offset_size - 1;
        if base >= d.len() {
            return None;
        }
        let last = uint_at(d, offsets + count * offset_size, offset_size)? as usize;
        let index = Self {
            count,
            offset_size,
            offsets,
            base,
        };
        Some((index, base.saturating_add(last).min(d.len())))
    }
    fn get<'a>(&self, d: &'a [u8], i: usize) -> Option<&'a [u8]> {
        if i >= self.count {
            return None;
        }
        let at = self.offsets + i * self.offset_size;
        let a = uint_at(d, at, self.offset_size)? as usize;
        let b = uint_at(d, at + self.offset_size, self.offset_size)? as usize;
        if a == 0 || b < a {
            return None;
        }
        d.get(self.base.checked_add(a)?..self.base.checked_add(b)?)
    }
}

/// Calls `f` with every operator of a DICT (12 x is `0x0c00 | x`).
fn dict(d: &[u8], mut f: impl FnMut(u16, &[f64])) {
    let mut args = [0.0; DICT_OPERANDS_MAX];
    let mut n = 0;
    let mut i = 0;
    while let Some(&b) = d.get(i) {
        i += 1;
        let v = match b {
            0..=21 => {
                let mut op = u16::from(b);
                if b == 12 {
                    let Some(&x) = d.get(i) else { return };
                    i += 1;
                    op = 0x0c00 | u16::from(x);
                }
                f(op, &args[..n]);
                n = 0;
                continue;
            }
            28 => {
                let v = u16_at(d, i).unwrap_or(0) as i16;
                i += 2;
                f64::from(v)
            }
            29 => {
                let v = uint_at(d, i, 4).unwrap_or(0) as i32;
                i += 4;
                f64::from(v)
            }
            30 => real(d, &mut i),
            32..=246 => f64::from(b) - 139.0,
            247..=250 => {
                let w = f64::from(d.get(i).copied().unwrap_or(0));
                i += 1;
                (f64::from(b) - 247.0) * 256.0 + w + 108.0
            }
            251..=254 => {
                let w = f64::from(d.get(i).copied().unwrap_or(0));
                i += 1;
                -(f64::from(b) - 251.0) * 256.0 - w - 108.0
            }
            _ => continue,
        };
        if n < args.len() {
            args[n] = v;
            n += 1;
        }
    }
}

/// A real number: two decimal digits, points or signs per byte.
fn real(d: &[u8], i: &mut usize) -> f64 {
    let mut text = String::new();
    'bytes: while let Some(&b) = d.get(*i) {
        *i += 1;
        for nibble in [b >> 4, b & 15] {
            match nibble {
                0..=9 => text.push(char::from(b'0' + nibble)),
                10 => text.push('.'),
                11 => text.push('E'),
                12 => text.push_str("E-"),
                14 => text.push('-'),
                _ => break 'bytes,
            }
        }
        if text.len() > 64 {
            break;
        }
    }
    text.parse()
        .ok()
        .filter(|v: &f64| v.is_finite())
        .unwrap_or(0.0)
}

#[derive(Clone, Copy, Debug, Default)]
struct Private {
    subrs: Index,
    default_width: f64,
    nominal_width: f64,
}

fn read_private(d: &[u8], size: f64, offset: f64) -> Private {
    let mut p = Private::default();
    let (size, offset) = (size.max(0.0) as usize, offset.max(0.0) as usize);
    let end = offset.saturating_add(size).min(d.len());
    let Some(bytes) = d.get(offset..end) else {
        return p;
    };
    dict(bytes, |op, args| {
        let v = args.last().copied().unwrap_or(0.0);
        match op {
            19 if v > 0.0 => {
                if let Some((i, _)) = Index::read(d, offset.saturating_add(v as usize)) {
                    p.subrs = i;
                }
            }
            20 => p.default_width = v,
            21 => p.nominal_width = v,
            _ => {}
        }
    });
    p
}

#[derive(Clone, Copy, Debug)]
struct FontDict {
    matrix: Matrix,
    private: Private,
}

/// A parsed CFF font.
#[derive(Debug)]
pub(super) struct Cff {
    data: Blob,
    strings: Index,
    global: Index,
    glyphs: Index,
    charset: usize,
    encoding: usize,
    /// Glyphs are chosen by CID and not by name.
    pub(super) by_cid: bool,
    fonts: Vec<FontDict>,
    select: usize,
    sids: OnceLock<Vec<u16>>,
    names: OnceLock<HashMap<Box<[u8]>, u16>>,
    cids: OnceLock<Vec<u16>>,
    steps: AtomicU64,
}

impl Cff {
    pub(super) fn parse(data: &Blob) -> Option<Self> {
        // Some fonts have a few stray bytes before the header.
        let skip = data.bytes().iter().take(16).position(|&b| b == 1)?;
        let data = data.slice(skip, usize::MAX);
        let d = data.bytes();
        let (_, at) = Index::read(d, usize::from(u8_at(d, 2)?))?;
        let (tops, at) = Index::read(d, at)?;
        let (strings, at) = Index::read(d, at)?;
        let global = Index::read(d, at).map_or(Index::default(), |(i, _)| i);

        let (mut glyphs, mut charset, mut encoding) = (0, 0, 0);
        let (mut matrix, mut private) = (None, None);
        let (mut by_cid, mut array, mut select) = (false, 0, 0);
        dict(tops.get(d, 0)?, |op, args| {
            let v = args.last().copied().unwrap_or(0.0).max(0.0) as usize;
            match op {
                15 => charset = v,
                16 => encoding = v,
                17 => glyphs = v,
                18 if args.len() >= 2 => private = Some((args[0], args[1])),
                0x0c07 => matrix = Matrix::from_slice(args),
                0x0c1e => by_cid = true,
                0x0c24 => array = v,
                0x0c25 => select = v,
                _ => {}
            }
        });
        let (glyphs, _) = Index::read(d, glyphs)?;
        if glyphs.count == 0 {
            return None;
        }
        let usable = |m: &Matrix| m.is_finite() && m.det().abs() > 1e-14;
        let matrix = matrix.filter(usable);
        let mut fonts = Vec::new();
        if array > 0
            && let Some((list, _)) = Index::read(d, array)
        {
            for i in 0..list.count.min(FONT_DICTS_MAX) {
                let (mut own, mut private) = (None, Private::default());
                dict(list.get(d, i).unwrap_or(&[]), |op, args| match op {
                    18 if args.len() >= 2 => private = read_private(d, args[0], args[1]),
                    0x0c07 => own = Matrix::from_slice(args),
                    _ => {}
                });
                let matrix = match (own.filter(usable), matrix) {
                    (Some(a), Some(b)) => Some(a.then(&b))
                        .filter(|m| m.mean_scale() > 1e-5)
                        .unwrap_or(a),
                    (a, b) => a.or(b).unwrap_or(MILLI),
                };
                fonts.push(FontDict { matrix, private });
            }
        }
        if fonts.is_empty() {
            fonts.push(FontDict {
                matrix: matrix.unwrap_or(MILLI),
                private: private.map_or(Private::default(), |(size, at)| read_private(d, size, at)),
            });
        }
        Some(Self {
            strings,
            global,
            glyphs,
            charset,
            encoding,
            by_cid,
            fonts,
            select,
            sids: OnceLock::new(),
            names: OnceLock::new(),
            cids: OnceLock::new(),
            steps: AtomicU64::new(0),
            data,
        })
    }

    pub(super) const fn glyph_count(&self) -> usize {
        self.glyphs.count
    }

    /// The string number (or CID) of every glyph.
    fn sids(&self) -> &[u16] {
        self.sids.get_or_init(|| {
            let n = self.glyphs.count;
            match (self.charset, self.by_cid) {
                (0..=2, true) => return (0..n).map(|g| g as u16).collect(),
                (0, _) => return (0..n.min(229)).map(|g| g as u16).collect(),
                (1, _) => return EXPERT.iter().flat_map(|&(a, b)| a..=b).take(n).collect(),
                (2, _) => {
                    return EXPERT_SUBSET
                        .iter()
                        .flat_map(|&(a, b)| a..=b)
                        .take(n)
                        .collect();
                }
                _ => {}
            }
            let d = self.data.bytes();
            let mut out = Vec::with_capacity(n);
            out.push(0);
            let format = u8_at(d, self.charset).unwrap_or(255);
            let mut at = self.charset + 1;
            while out.len() < n {
                let Some(first) = u16_at(d, at) else { break };
                let left = match format {
                    0 => {
                        at += 2;
                        0
                    }
                    1 => {
                        at += 3;
                        u16::from(u8_at(d, at - 1).unwrap_or(0))
                    }
                    2 => {
                        at += 4;
                        u16_at(d, at - 2).unwrap_or(0)
                    }
                    _ => break,
                };
                let room = n - out.len();
                out.extend((0..=left).take(room).map(|k| first.wrapping_add(k)));
            }
            out
        })
    }

    fn string(&self, sid: u16) -> Option<&[u8]> {
        match CFF_STRINGS.get(usize::from(sid)) {
            Some(s) => Some(s.as_bytes()),
            None => self
                .strings
                .get(self.data.bytes(), usize::from(sid) - CFF_STRINGS.len()),
        }
    }

    /// The glyph with a name.
    pub(super) fn by_name(&self, name: &[u8]) -> Option<u32> {
        if self.by_cid {
            return None;
        }
        let names = self.names.get_or_init(|| {
            let mut map = HashMap::with_capacity(self.sids().len());
            for (g, &sid) in self.sids().iter().enumerate() {
                if let Some(s) = self.string(sid) {
                    map.entry(Box::from(s)).or_insert(g as u16);
                }
            }
            map
        });
        names.get(name).map(|&g| u32::from(g))
    }

    /// The glyph of a CID. A name-keyed font has its glyphs in CID order.
    pub(super) fn cid_glyph(&self, cid: u32) -> Option<u32> {
        if !self.by_cid {
            return ((cid as usize) < self.glyphs.count).then_some(cid);
        }
        let cids = self.cids.get_or_init(|| {
            let sids = self.sids();
            let size = sids.iter().max().map_or(0, |&m| usize::from(m) + 1);
            let mut map = vec![0u16; size];
            for (g, &cid) in sids.iter().enumerate().rev() {
                map[usize::from(cid)] = g as u16;
            }
            map
        });
        let g = cids.get(cid as usize).copied().unwrap_or(0);
        (g != 0 || cid == 0).then_some(u32::from(g))
    }

    /// The glyph of each code in the font's own encoding; 0 when there is none.
    pub(super) fn encoding(&self) -> [u16; 256] {
        let mut out = [0u16; 256];
        if self.by_cid {
            return out;
        }
        if self.encoding <= 1 {
            for code in 0..=255u8 {
                let sid = if self.encoding == 0 {
                    let name = BuiltinEncoding::Standard.glyph_name(code);
                    name.and_then(|n| self.by_name(n.as_bytes()))
                } else {
                    expert_code(code).and_then(|sid| self.sid_glyph(sid))
                };
                out[usize::from(code)] = sid.unwrap_or(0) as u16;
            }
            return out;
        }
        let d = self.data.bytes();
        let format = u8_at(d, self.encoding).unwrap_or(0);
        let count = usize::from(u8_at(d, self.encoding + 1).unwrap_or(0));
        let mut at = self.encoding + 2;
        let last = self.glyphs.count.min(usize::from(u16::MAX));
        let mut glyph = 1;
        for _ in 0..count {
            let Some(first) = u8_at(d, at) else { break };
            let left = if format.trailing_zeros() >= 7 {
                at += 1;
                0
            } else {
                at += 2;
                u8_at(d, at - 1).unwrap_or(0)
            };
            for k in 0..=usize::from(left) {
                if glyph < last
                    && let Some(o) = out.get_mut(usize::from(first) + k)
                {
                    *o = glyph as u16;
                }
                glyph += 1;
            }
        }
        if format & 128 != 0 {
            let count = usize::from(u8_at(d, at).unwrap_or(0));
            for k in 0..count {
                let at = at + 1 + 3 * k;
                let (Some(code), Some(sid)) = (u8_at(d, at), u16_at(d, at + 1)) else {
                    break;
                };
                if let Some(g) = self.sid_glyph(sid) {
                    out[usize::from(code)] = g as u16;
                }
            }
        }
        out
    }

    fn sid_glyph(&self, sid: u16) -> Option<u32> {
        self.sids().iter().position(|&s| s == sid).map(|g| g as u32)
    }

    fn font_of(&self, glyph: u32) -> &FontDict {
        let mut i = 0;
        if self.fonts.len() > 1 && self.select > 0 {
            i = self.select_font(glyph).unwrap_or(0);
        }
        self.fonts.get(i).unwrap_or(&self.fonts[0])
    }

    fn select_font(&self, glyph: u32) -> Option<usize> {
        let d = self.data.bytes();
        let at = self.select;
        if u8_at(d, at)? == 0 {
            return u8_at(d, at + 1 + glyph as usize).map(usize::from);
        }
        // Format 3: ranges sorted by their first glyph.
        let count = usize::from(u16_at(d, at + 1)?);
        let (mut low, mut high) = (0, count);
        while low < high {
            let mid = usize::midpoint(low, high);
            if u32::from(u16_at(d, at + 3 + mid * 3)?) <= glyph {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        u8_at(d, at + 3 + low.checked_sub(1)? * 3 + 2).map(usize::from)
    }

    /// A glyph's outline and advance in units of the em.
    pub(super) fn outline(&self, glyph: u32) -> Option<(Path, f64)> {
        let font = self.font_of(glyph);
        let code = self.glyphs.get(self.data.bytes(), glyph as usize)?;
        let mut run = Type2::new(self, font.private.subrs);
        run.call(code, 0);
        run.pen.close();
        self.steps
            .fetch_add(u64::from(run.steps), Ordering::Relaxed);
        let width = run.width.map_or(font.private.default_width, |w| {
            w + font.private.nominal_width
        });
        let mut path = run.pen.path;
        path.transform(&font.matrix);
        Some((path, width * font.matrix.0[0]))
    }
}

/// Predefined charsets, as ranges of string numbers.
const EXPERT: [(u16, u16); 17] = [
    (0, 1),
    (229, 238),
    (13, 15),
    (99, 99),
    (239, 248),
    (27, 28),
    (249, 266),
    (109, 110),
    (267, 318),
    (158, 158),
    (155, 155),
    (163, 163),
    (319, 326),
    (150, 150),
    (164, 164),
    (169, 169),
    (327, 378),
];
const EXPERT_SUBSET: [(u16, u16); 23] = [
    (0, 1),
    (231, 232),
    (235, 238),
    (13, 15),
    (99, 99),
    (239, 248),
    (27, 28),
    (249, 251),
    (253, 266),
    (109, 110),
    (267, 270),
    (272, 272),
    (300, 302),
    (305, 305),
    (314, 315),
    (158, 158),
    (155, 155),
    (163, 163),
    (320, 326),
    (150, 150),
    (164, 164),
    (169, 169),
    (327, 346),
];

/// The Expert encoding: a code's string number.
fn expert_code(code: u8) -> Option<u16> {
    let c = u16::from(code);
    let small = |first: u16, sid: u16| Some(sid + c - first);
    match c {
        32 => Some(1),
        33 | 34 => small(33, 229),
        36..=43 => small(36, 231),
        44..=46 => small(44, 13),
        47 => Some(99),
        48..=57 => small(48, 239),
        58 | 59 => small(58, 27),
        60..=63 => small(60, 249),
        65..=69 => small(65, 253),
        73 => Some(258),
        76..=79 => small(76, 259),
        82..=84 => small(82, 263),
        86 => Some(266),
        87 | 88 => small(87, 109),
        89..=91 => small(89, 267),
        93..=126 => small(93, 270),
        161..=163 => small(161, 304),
        166..=170 => small(166, 307),
        172 => Some(312),
        175 => Some(313),
        178 | 179 => small(178, 314),
        182..=184 => small(182, 316),
        188 => Some(158),
        189 => Some(155),
        190 => Some(163),
        191..=197 => small(191, 319),
        200 => Some(326),
        201 => Some(150),
        202 => Some(164),
        203 => Some(169),
        204..=255 => small(204, 327),
        _ => None,
    }
}

/// Runs one Type 2 charstring. Damage ends the glyph with what it has.
struct Type2<'a> {
    font: &'a Cff,
    subrs: Index,
    pen: Pen,
    stack: [f64; STACK_MAX],
    n: usize,
    hints: usize,
    width: Option<f64>,
    steps: u32,
    memory: [f64; 32],
    /// Drawing a part of an accented glyph.
    accent: bool,
}

/// Whether the program goes on after a subroutine.
#[derive(PartialEq, Eq)]
enum Flow {
    Go,
    End,
}

impl<'a> Type2<'a> {
    const fn new(font: &'a Cff, subrs: Index) -> Self {
        Self {
            font,
            subrs,
            pen: Pen::new(),
            stack: [0.0; STACK_MAX],
            n: 0,
            hints: 0,
            width: None,
            steps: 0,
            memory: [0.0; 32],
            accent: false,
        }
    }
    fn push(&mut self, v: f64) {
        if self.n < STACK_MAX {
            self.stack[self.n] = v;
            self.n += 1;
        }
    }
    fn pop(&mut self) -> f64 {
        if self.n == 0 {
            return 0.0;
        }
        self.n -= 1;
        self.stack[self.n]
    }
    /// The first operand of the first stack-clearing operator may be the
    /// width; `extra` tells whether there is one operand too many.
    fn take_width(&mut self, extra: bool) {
        if self.width.is_none() {
            self.width = Some(f64::NAN);
            if extra && self.n > 0 {
                self.width = Some(self.stack[0]);
                self.stack.copy_within(1..self.n, 0);
                self.n -= 1;
            }
        }
    }
    fn stems(&mut self) {
        self.take_width(self.n % 2 == 1);
        self.hints += self.n / 2;
        self.n = 0;
    }

    fn call(&mut self, code: &[u8], depth: u32) -> Flow {
        let flow = self.run(code, depth);
        if depth == 0 && self.width.is_some_and(f64::is_nan) {
            self.width = None;
        }
        flow
    }

    fn run(&mut self, code: &[u8], depth: u32) -> Flow {
        let mut i = 0;
        while let Some(&b) = code.get(i) {
            i += 1;
            self.steps += 1;
            if self.steps > GLYPH_STEPS_MAX
                || self.pen.is_full()
                || (self.steps.is_multiple_of(1024)
                    && self.font.steps.load(Ordering::Relaxed) > FONT_STEPS_MAX)
            {
                return Flow::End;
            }
            match b {
                32..=246 => self.push(f64::from(b) - 139.0),
                247..=254 => {
                    let Some(&w) = code.get(i) else {
                        return Flow::End;
                    };
                    i += 1;
                    let (b, w) = (f64::from(b), f64::from(w));
                    self.push(if b < 251.0 {
                        (b - 247.0) * 256.0 + w + 108.0
                    } else {
                        -(b - 251.0) * 256.0 - w - 108.0
                    });
                }
                255 => {
                    let Some(v) = uint_at(code, i, 4) else {
                        return Flow::End;
                    };
                    i += 4;
                    self.push(f64::from(v as i32) / 65536.0);
                }
                28 => {
                    let Some(v) = u16_at(code, i) else {
                        return Flow::End;
                    };
                    i += 2;
                    self.push(f64::from(v as i16));
                }
                10 | 29 => {
                    let index = if b == 10 {
                        self.subrs
                    } else {
                        self.font.global
                    };
                    let bias = match index.count {
                        0..1240 => 107,
                        1240..33900 => 1131,
                        _ => 32768,
                    };
                    let k = self.pop() as i64 + bias;
                    if depth >= SUBR_DEPTH_MAX {
                        return Flow::End;
                    }
                    let font = self.font;
                    let Some(sub) = usize::try_from(k)
                        .ok()
                        .and_then(|k| index.get(font.data.bytes(), k))
                    else {
                        return Flow::End;
                    };
                    if self.run(sub, depth + 1) == Flow::End {
                        return Flow::End;
                    }
                }
                11 => return Flow::Go,
                14 => {
                    self.end();
                    return Flow::End;
                }
                1 | 3 | 18 | 23 => self.stems(),
                19 | 20 => {
                    self.stems();
                    i += self.hints.div_ceil(8);
                }
                12 => {
                    let Some(&x) = code.get(i) else {
                        return Flow::End;
                    };
                    i += 1;
                    self.escape(x);
                }
                _ => {
                    self.draw(b);
                    self.n = 0;
                }
            }
        }
        Flow::Go
    }

    fn end(&mut self) {
        self.take_width(self.n == 1 || self.n >= 5);
        self.pen.close();
        if self.n >= 4 && !self.accent {
            // An accented letter: two glyphs of the standard encoding.
            let a = self.n - 4;
            let [dx, dy, base, mark] = [0, 1, 2, 3].map(|k| self.stack[a + k]);
            self.accent = true;
            for (code, dx, dy) in [(base, 0.0, 0.0), (mark, dx, dy)] {
                let name = BuiltinEncoding::Standard.glyph_name(code as u8);
                let font = self.font;
                let glyph = name.and_then(|n| font.by_name(n.as_bytes()));
                if let Some(part) =
                    glyph.and_then(|g| font.glyphs.get(font.data.bytes(), g as usize))
                {
                    (self.n, self.hints) = (0, 0);
                    self.pen.at = [dx, dy];
                    let width = self.width.replace(f64::NAN);
                    // The part has a width of its own: let it be read.
                    self.width = None;
                    self.run(part, 1);
                    self.width = width;
                    self.pen.close();
                }
            }
        }
        self.n = 0;
    }

    /// Path operators; they all clear the stack.
    fn draw(&mut self, op: u8) {
        if matches!(op, 4 | 21 | 22) {
            self.take_width(self.n > if op == 21 { 2 } else { 1 });
            let [mut dx, mut dy] = [0.0, 0.0];
            match (op, self.n) {
                (_, 0) => {}
                (4, n) => dy = self.stack[n - 1],
                (22, n) => dx = self.stack[n - 1],
                (_, 1) => dx = self.stack[0],
                (_, n) => [dx, dy] = [self.stack[n - 2], self.stack[n - 1]],
            }
            self.pen.move_by(dx, dy);
            return;
        }
        self.take_width(false);
        let a = &self.stack[..self.n];
        let pen = &mut self.pen;
        match op {
            5 => lines(pen, a),
            6 | 7 => {
                for (k, &v) in a.iter().enumerate() {
                    if (k % 2 == 0) == (op == 6) {
                        pen.line_by(v, 0.0);
                    } else {
                        pen.line_by(0.0, v);
                    }
                }
            }
            8 => curves(pen, a),
            24 if a.len() >= 2 => {
                let (c, l) = a.split_at((a.len() - 2) / 6 * 6);
                curves(pen, c);
                pen.line_by(l[0], l[1]);
            }
            25 if a.len() >= 6 => {
                let (l, c) = a.split_at(a.len() - 6);
                lines(pen, l);
                curves(pen, c);
            }
            26 | 27 => {
                let odd = a.len() % 4 % 2;
                let mut first = if odd == 1 { a[0] } else { 0.0 };
                for c in a[odd..].as_chunks::<4>().0 {
                    pen.curve_by(if op == 26 {
                        [first, c[0], c[1], c[2], 0.0, c[3]]
                    } else {
                        [c[0], first, c[1], c[2], c[3], 0.0]
                    });
                    first = 0.0;
                }
            }
            30 | 31 => {
                let mut horizontal = op == 31;
                let curves = a.len() / 4;
                for (k, c) in a.as_chunks::<4>().0.iter().enumerate() {
                    let last = if k + 1 == curves && a.len() % 4 == 1 {
                        a[a.len() - 1]
                    } else {
                        0.0
                    };
                    pen.curve_by(if horizontal {
                        [c[0], 0.0, c[1], c[2], last, c[3]]
                    } else {
                        [0.0, c[0], c[1], c[2], c[3], last]
                    });
                    horizontal = !horizontal;
                }
            }
            _ => {}
        }
    }

    /// Two-byte operators: flexes and arithmetic.
    fn escape(&mut self, op: u8) {
        let s = &self.stack;
        let flex = |pen: &mut Pen, a: [f64; 6], b: [f64; 6]| {
            pen.curve_by(a);
            pen.curve_by(b);
        };
        // Missing operands count as zero: the stack beyond `n` may hold old
        // values, but never anything outside it.
        match op {
            34 => {
                let (a, b) = (
                    [s[0], 0.0, s[1], s[2], s[3], 0.0],
                    [s[4], 0.0, s[5], -s[2], s[6], 0.0],
                );
                flex(&mut self.pen, a, b);
                self.n = 0;
            }
            35 => {
                let (a, b) = (
                    [s[0], s[1], s[2], s[3], s[4], s[5]],
                    [s[6], s[7], s[8], s[9], s[10], s[11]],
                );
                flex(&mut self.pen, a, b);
                self.n = 0;
            }
            36 => {
                let (a, b) = (
                    [s[0], s[1], s[2], s[3], s[4], 0.0],
                    [s[5], 0.0, s[6], s[7], s[8], -(s[1] + s[3] + s[7])],
                );
                flex(&mut self.pen, a, b);
                self.n = 0;
            }
            37 => {
                let dx = s[0] + s[2] + s[4] + s[6] + s[8];
                let dy = s[1] + s[3] + s[5] + s[7] + s[9];
                let (x, y) = if dx.abs() > dy.abs() {
                    (s[10], -dy)
                } else {
                    (-dx, s[10])
                };
                let (a, b) = (
                    [s[0], s[1], s[2], s[3], s[4], s[5]],
                    [s[6], s[7], s[8], s[9], x, y],
                );
                flex(&mut self.pen, a, b);
                self.n = 0;
            }
            3 | 4 | 10 | 11 | 12 | 15 | 24 => {
                let (b, a) = (self.pop(), self.pop());
                let truth = |t: bool| if t { 1.0 } else { 0.0 };
                self.push(match op {
                    3 => truth(a != 0.0 && b != 0.0),
                    4 => truth(a != 0.0 || b != 0.0),
                    10 => a + b,
                    11 => a - b,
                    12 if b == 0.0 => 0.0,
                    12 => a / b,
                    15 => truth(a.total_cmp(&b).is_eq()),
                    _ => a * b,
                });
            }
            5 | 9 | 14 | 26 => {
                let a = self.pop();
                self.push(match op {
                    5 if a == 0.0 => 1.0,
                    5 => 0.0,
                    9 => a.abs(),
                    14 => -a,
                    _ => a.max(0.0).sqrt(),
                });
            }
            18 => {
                self.pop();
            }
            20 => {
                let (i, v) = (self.pop(), self.pop());
                if let Some(m) = self.memory.get_mut(i.max(0.0) as usize) {
                    *m = v;
                }
            }
            21 => {
                let i = self.pop();
                self.push(self.memory.get(i.max(0.0) as usize).copied().unwrap_or(0.0));
            }
            22 => {
                let [d, c, b, a] = [0; 4].map(|_| self.pop());
                self.push(if c <= d { a } else { b });
            }
            23 => self.push(0.5),
            27 => {
                let a = self.pop();
                self.push(a);
                self.push(a);
            }
            28 => {
                let (b, a) = (self.pop(), self.pop());
                self.push(b);
                self.push(a);
            }
            29 => {
                let i = self.pop().max(0.0) as usize;
                let v = self
                    .n
                    .checked_sub(i.saturating_add(1))
                    .map_or(0.0, |k| self.stack[k]);
                self.push(v);
            }
            30 => {
                let (j, n) = (self.pop() as i64, self.pop() as i64);
                if let Ok(n) = usize::try_from(n)
                    && n > 0
                    && n <= self.n
                {
                    self.stack[self.n - n..self.n].rotate_right(j.rem_euclid(n as i64) as usize);
                }
            }
            _ => self.n = 0,
        }
    }
}

fn lines(pen: &mut Pen, a: &[f64]) {
    for [dx, dy] in a.as_chunks::<2>().0 {
        pen.line_by(*dx, *dy);
    }
}

fn curves(pen: &mut Pen, a: &[f64]) {
    for c in a.as_chunks::<6>().0 {
        pen.curve_by(*c);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]
    use super::super::fixtures::{cff, charstring, square};
    use super::*;
    use std::sync::Arc;

    fn parse(d: Vec<u8>) -> Cff {
        Cff::parse(&Blob::new(Arc::new(d))).expect("font")
    }
    fn bounds(f: &Cff, g: u32) -> [f64; 4] {
        let (p, _) = f.outline(g).expect("glyph");
        p.bounds().map(|v| (v * 1e6).round() / 1e3)
    }

    #[test]
    fn names_codes_and_widths_are_read() {
        let (a, b) = (
            format!("600 {} endchar", square(50, 100, 200)),
            format!("{} endchar", square(0, 7, 9)),
        );
        let f = parse(cff(
            &[(".notdef", "endchar"), ("box", &a), ("dot", &b)],
            &[],
            None,
        ));
        assert_eq!(
            (f.by_name(b"box"), f.by_name(b"dot"), f.by_name(b"no")),
            (Some(1), Some(2), None)
        );
        let codes = f.encoding();
        assert_eq!((codes[65], codes[66], codes[67]), (1, 2, 0));
        assert_eq!(bounds(&f, 1), [50.0, 0.0, 150.0, 200.0]);
        assert!((f.outline(1).expect("glyph").1 - 0.6).abs() < 1e-9);
        assert!(f.outline(3).is_none());
    }

    #[test]
    fn cids_choose_glyphs() {
        let a = format!("{} endchar", square(0, 10, 10));
        let f = parse(cff(
            &[("", "endchar"), ("", &a), ("", "endchar")],
            &[],
            Some(&[7, 900]),
        ));
        assert!(f.by_cid);
        assert_eq!(
            [0, 7, 900, 1, 901].map(|c| f.cid_glyph(c)),
            [Some(0), Some(1), Some(2), None, None]
        );
        assert_eq!(bounds(&f, 1), [0.0, 0.0, 10.0, 10.0]);
    }

    #[test]
    fn hints_flexes_and_subroutines_draw() {
        // One hint mask byte for three stems, the last two implied.
        let mut masked = charstring("1 2 hstemhm 3 4 5 6 hintmask");
        masked.push(0xe0);
        masked.extend(charstring("10 hmoveto 5 hlineto endchar"));
        let glyphs = [
            (".notdef", "endchar"),
            (
                "flex",
                "0 hmoveto 10 0 10 5 10 5 10 0 10 -5 10 flex1 endchar",
            ),
            ("call", "-107 callsubr endchar"),
            ("deep", "-106 callsubr endchar"),
        ];
        let f = parse(cff(
            &glyphs,
            &["20 hmoveto 30 vlineto return", "-106 callsubr"],
            None,
        ));
        assert_eq!(bounds(&f, 1), [0.0, 0.0, 60.0, 10.0]);
        assert_eq!(bounds(&f, 2), [20.0, 0.0, 20.0, 30.0]);
        // A subroutine that calls itself ends.
        assert!(f.outline(3).expect("glyph").0.is_empty());
        let mut run = Type2::new(&f, Index::default());
        run.call(&masked, 0);
        assert_eq!(run.pen.path.pts, [[10.0, 0.0], [15.0, 0.0]]);
        assert_eq!(run.hints, 3);
    }

    #[test]
    fn an_accented_glyph_of_itself_ends() {
        let f = parse(cff(
            &[(".notdef", "endchar"), ("A", "0 0 65 65 endchar")],
            &[],
            None,
        ));
        assert!(f.outline(1).expect("glyph").0.is_empty());
    }

    #[test]
    fn the_operand_stack_and_steps_have_limits() {
        let f = parse(cff(&[(".notdef", "endchar")], &[], None));
        let mut run = Type2::new(&f, Index::default());
        run.call(&vec![139; STACK_MAX + 1], 0);
        assert_eq!(run.n, STACK_MAX);
        let mut run = Type2::new(&f, Index::default());
        run.call(&vec![139; GLYPH_STEPS_MAX as usize + 9], 0);
        assert_eq!(run.steps, GLYPH_STEPS_MAX + 1);
    }

    #[test]
    fn cut_fonts_do_no_harm() {
        let a = format!("{} endchar", square(50, 100, 200));
        for cids in [None, Some(&[5u16][..])] {
            let whole = cff(&[(".notdef", "endchar"), ("box", &a)], &["return"], cids);
            for n in 0..whole.len() {
                if let Some(f) = Cff::parse(&Blob::new(Arc::new(whole[..n].to_vec()))) {
                    f.encoding();
                    let _ = (
                        f.by_name(b"box"),
                        f.cid_glyph(5),
                        f.outline(0),
                        f.outline(1),
                    );
                }
                // And with a byte of it changed.
                let mut odd = whole.clone();
                odd[n] = odd[n].wrapping_add(0x55);
                if let Some(f) = Cff::parse(&Blob::new(Arc::new(odd))) {
                    f.encoding();
                    let _ = (
                        f.by_name(b"box"),
                        f.cid_glyph(5),
                        f.outline(0),
                        f.outline(1),
                    );
                }
            }
        }
    }

    #[test]
    fn predefined_charsets_and_the_expert_encoding_agree() {
        assert_eq!(EXPERT.iter().map(|r| r.1 - r.0 + 1).sum::<u16>(), 166);
        assert_eq!(EXPERT_SUBSET.iter().map(|r| r.1 - r.0 + 1).sum::<u16>(), 87);
        let name = |c| expert_code(c).map(|s| CFF_STRINGS[usize::from(s)]);
        assert_eq!(name(33), Some("exclamsmall"));
        assert_eq!(name(97), Some("Asmall"));
        assert_eq!(name(188), Some("onequarter"));
        assert_eq!(name(255), Some("Ydieresissmall"));
        assert_eq!(name(35), None);
    }
}
