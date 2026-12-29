//! A tiny font builder for tests: writes sfnt, WOFF and WOFF2 files with
//! hand-made `glyf` or `CFF` outlines and small GSUB/GPOS tables, following
//! the OpenType 1.9, CFF (TN 5176), Type 2 (TN 5177), WOFF 1.0, WOFF 2.0
//! and RFC 7932 layouts. Nothing here reads system fonts.
#![allow(
    dead_code,
    unreachable_pub,
    clippy::unwrap_used,
    clippy::expect_used,
    missing_docs
)]

/// Deterministic xorshift64 generator.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// Big-endian byte writer.
#[derive(Default)]
pub struct W(pub Vec<u8>);

impl W {
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.0.push(v);
        self
    }
    pub fn u16(&mut self, v: u16) -> &mut Self {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    pub fn i16(&mut self, v: i16) -> &mut Self {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    pub fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.0.extend_from_slice(v);
        self
    }
    pub fn zeros(&mut self, n: usize) -> &mut Self {
        self.0.resize(self.0.len() + n, 0);
        self
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
}

fn checksum(data: &[u8]) -> u32 {
    data.chunks(4).fold(0u32, |sum, c| {
        let mut b = [0u8; 4];
        b[..c.len()].copy_from_slice(c);
        sum.wrapping_add(u32::from_be_bytes(b))
    })
}

/// An sfnt with `tables` (any order; sorted here), each 4-byte aligned.
pub fn sfnt(version: u32, tables: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut tables = tables.to_vec();
    tables.sort_by_key(|t| t.0);
    let n = tables.len() as u16;
    let mut w = W::default();
    let entry_selector = 15 - n.max(1).leading_zeros() as u16;
    let search_range = 16u16 << entry_selector;
    w.u32(version)
        .u16(n)
        .u16(search_range)
        .u16(entry_selector)
        .u16(n * 16 - search_range.min(n * 16));
    let mut offset = 12 + 16 * tables.len();
    for (tag, data) in &tables {
        w.bytes(tag)
            .u32(checksum(data))
            .u32(offset as u32)
            .u32(data.len() as u32);
        offset += data.len().next_multiple_of(4);
    }
    for (_, data) in &tables {
        w.bytes(data);
        w.zeros(data.len().next_multiple_of(4) - data.len());
    }
    w.0
}

/// A TrueType collection of `fonts`, each a complete sfnt (their table
/// data is copied whole; directory offsets are rebased).
pub fn ttc(fonts: &[Vec<u8>]) -> Vec<u8> {
    let header = 12 + 4 * fonts.len();
    let mut out = W::default();
    out.bytes(b"ttcf").u32(0x0001_0000).u32(fonts.len() as u32);
    let mut at = header;
    for f in fonts {
        out.u32(at as u32);
        at += f.len().next_multiple_of(4);
    }
    let mut base = header;
    for f in fonts {
        let mut f = f.clone();
        let n = u16::from_be_bytes([f[4], f[5]]) as usize;
        for i in 0..n {
            let p = 12 + 16 * i + 8;
            let off = u32::from_be_bytes(f[p..p + 4].try_into().unwrap()) + base as u32;
            f[p..p + 4].copy_from_slice(&off.to_be_bytes());
        }
        out.bytes(&f).zeros(f.len().next_multiple_of(4) - f.len());
        base += f.len().next_multiple_of(4);
    }
    out.0
}

/// The tables of an sfnt, in directory order.
pub fn tables_of(font: &[u8]) -> Vec<([u8; 4], Vec<u8>)> {
    let n = u16::from_be_bytes([font[4], font[5]]) as usize;
    (0..n)
        .map(|i| {
            let p = 12 + 16 * i;
            let tag: [u8; 4] = font[p..p + 4].try_into().unwrap();
            let off = u32::from_be_bytes(font[p + 8..p + 12].try_into().unwrap()) as usize;
            let len = u32::from_be_bytes(font[p + 12..p + 16].try_into().unwrap()) as usize;
            (tag, font[off..off + len].to_vec())
        })
        .collect()
}

/// A glyph for [`TrueType`].
#[derive(Clone)]
pub enum Glyph {
    Empty,
    /// Contours of `(x, y, on_curve)` points.
    Simple(Vec<Vec<(i16, i16, bool)>>),
    /// Components: (glyph, dx, dy).
    Composite(Vec<(u16, i16, i16)>),
}

/// Inputs shared by the TrueType and CFF builders.
#[derive(Clone)]
pub struct Common {
    pub units_per_em: u16,
    pub advances: Vec<u16>,
    pub cmap: Vec<(char, u16)>,
    pub names: Vec<(u16, String)>,
    pub os2: Option<Os2>,
    pub post_italic_angle: i32,
    pub post_fixed_pitch: bool,
    pub ascender: i16,
    pub descender: i16,
    pub extra: Vec<([u8; 4], Vec<u8>)>,
}

#[derive(Clone, Copy)]
pub struct Os2 {
    pub weight: u16,
    pub fs_selection: u16,
    pub family_class: i16,
    pub panose: [u8; 10],
    pub typo_ascender: i16,
    pub typo_descender: i16,
    pub x_height: i16,
    pub cap_height: i16,
}

impl Default for Os2 {
    fn default() -> Self {
        Self {
            weight: 400,
            fs_selection: 0x40,
            family_class: 0,
            panose: [0; 10],
            typo_ascender: 750,
            typo_descender: -250,
            x_height: 500,
            cap_height: 700,
        }
    }
}

pub fn head(units_per_em: u16, bbox: [i16; 4], long_loca: bool, mac_style: u16) -> Vec<u8> {
    let mut w = W::default();
    w.u32(0x0001_0000)
        .u32(0x0001_0000)
        .u32(0)
        .u32(0x5F0F_3CF5)
        .u16(3)
        .u16(units_per_em)
        .zeros(16);
    for v in bbox {
        w.i16(v);
    }
    w.u16(mac_style)
        .u16(8)
        .i16(2)
        .i16(i16::from(long_loca))
        .i16(0);
    assert_eq!(w.len(), 54);
    w.0
}

pub fn hhea(ascender: i16, descender: i16, num_h_metrics: u16, advance_max: u16) -> Vec<u8> {
    let mut w = W::default();
    w.u32(0x0001_0000)
        .i16(ascender)
        .i16(descender)
        .i16(0)
        .u16(advance_max)
        .zeros(6)
        .i16(1)
        .i16(0)
        .zeros(10)
        .i16(0)
        .u16(num_h_metrics);
    assert_eq!(w.len(), 36);
    w.0
}

pub fn maxp_truetype(num_glyphs: u16) -> Vec<u8> {
    let mut w = W::default();
    w.u32(0x0001_0000).u16(num_glyphs).zeros(26);
    w.0
}

pub fn maxp_cff(num_glyphs: u16) -> Vec<u8> {
    let mut w = W::default();
    w.u32(0x0000_5000).u16(num_glyphs);
    w.0
}

pub fn hmtx(advances: &[u16], lsbs: &[i16]) -> Vec<u8> {
    let mut w = W::default();
    for (a, l) in advances.iter().zip(lsbs) {
        w.u16(*a).i16(*l);
    }
    w.0
}

/// `cmap` with one (3, 1) format 4 subtable (one segment per character,
/// all below U+FFFF) or, when `symbol`, a (3, 0) subtable.
pub fn cmap(map: &[(char, u16)], symbol: bool) -> Vec<u8> {
    let mut map: Vec<(u16, u16)> = map.iter().map(|&(c, g)| (c as u16, g)).collect();
    map.sort_unstable();
    let seg_count = map.len() as u16 + 1;
    let mut sub = W::default();
    let len = 16 + 8 * seg_count;
    sub.u16(4).u16(len).u16(0).u16(seg_count * 2).zeros(6);
    for &(c, _) in &map {
        sub.u16(c);
    }
    sub.u16(0xFFFF).u16(0);
    for &(c, _) in &map {
        sub.u16(c);
    }
    sub.u16(0xFFFF);
    for &(c, g) in &map {
        sub.u16(g.wrapping_sub(c));
    }
    sub.u16(1);
    sub.zeros(2 * usize::from(seg_count));
    assert_eq!(sub.len(), usize::from(len));
    let mut w = W::default();
    w.u16(0)
        .u16(1)
        .u16(3)
        .u16(u16::from(!symbol))
        .u32(12)
        .bytes(&sub.0);
    w.0
}

/// `cmap` with a (3, 10) format 12 subtable, one group per character.
pub fn cmap12(map: &[(char, u16)]) -> Vec<u8> {
    let mut map = map.to_vec();
    map.sort_unstable();
    let mut w = W::default();
    w.u16(0).u16(1).u16(3).u16(10).u32(12);
    w.u16(12)
        .u16(0)
        .u32(16 + 12 * map.len() as u32)
        .u32(0)
        .u32(map.len() as u32);
    for (c, g) in map {
        w.u32(c as u32).u32(c as u32).u32(u32::from(g));
    }
    w.0
}

pub fn post(italic_angle: i32, fixed_pitch: bool) -> Vec<u8> {
    let mut w = W::default();
    w.u32(0x0003_0000)
        .u32(italic_angle as u32)
        .i16(-100)
        .i16(50)
        .u32(u32::from(fixed_pitch))
        .zeros(16);
    w.0
}

pub fn os2(o: &Os2) -> Vec<u8> {
    let mut w = W::default();
    w.u16(4).i16(500).u16(o.weight).u16(5).u16(0).zeros(20);
    w.i16(o.family_class)
        .bytes(&o.panose)
        .zeros(16)
        .bytes(b"TEST");
    w.u16(o.fs_selection).u16(0x20).u16(0xFFFF);
    w.i16(o.typo_ascender).i16(o.typo_descender).i16(0);
    w.u16(900).u16(300).zeros(8);
    w.i16(o.x_height).i16(o.cap_height).u16(0).u16(32).u16(2);
    assert_eq!(w.len(), 96);
    w.0
}

pub fn name(names: &[(u16, String)]) -> Vec<u8> {
    let mut strings = W::default();
    let mut w = W::default();
    w.u16(0)
        .u16(names.len() as u16)
        .u16(6 + 12 * names.len() as u16);
    for (id, s) in names {
        let utf16: Vec<u8> = s.encode_utf16().flat_map(u16::to_be_bytes).collect();
        w.u16(3)
            .u16(1)
            .u16(0x409)
            .u16(*id)
            .u16(utf16.len() as u16)
            .u16(strings.len() as u16);
        strings.bytes(&utf16);
    }
    w.bytes(&strings.0);
    w.0
}

fn glyph_bbox(g: &Glyph, glyphs: &[Glyph]) -> [i16; 4] {
    let mut pts = Vec::new();
    collect_points(g, glyphs, 0, 0, &mut pts, 0);
    if pts.is_empty() {
        return [0; 4];
    }
    let xs = pts.iter().map(|p| p.0);
    let ys = pts.iter().map(|p| p.1);
    [
        xs.clone().min().unwrap(),
        ys.clone().min().unwrap(),
        xs.max().unwrap(),
        ys.max().unwrap(),
    ]
}

fn collect_points(
    g: &Glyph,
    glyphs: &[Glyph],
    dx: i16,
    dy: i16,
    out: &mut Vec<(i16, i16)>,
    depth: u32,
) {
    if depth > 4 {
        return;
    }
    match g {
        Glyph::Empty => {}
        Glyph::Simple(cs) => {
            out.extend(cs.iter().flatten().map(|&(x, y, _)| (x + dx, y + dy)));
        }
        Glyph::Composite(parts) => {
            for &(gid, x, y) in parts {
                if let Some(c) = glyphs.get(usize::from(gid)) {
                    collect_points(c, glyphs, dx + x, dy + y, out, depth + 1);
                }
            }
        }
    }
}

/// Encodes one glyph (word coordinates, no flag repeats, no hinting).
pub fn encode_glyph(g: &Glyph, glyphs: &[Glyph]) -> Vec<u8> {
    let mut w = W::default();
    let bbox = glyph_bbox(g, glyphs);
    match g {
        Glyph::Empty => {}
        Glyph::Simple(contours) => {
            w.i16(contours.len() as i16);
            for v in bbox {
                w.i16(v);
            }
            let mut end = -1i32;
            for c in contours {
                end += c.len() as i32;
                w.u16(end as u16);
            }
            w.u16(0);
            let points: Vec<_> = contours.iter().flatten().copied().collect();
            for p in &points {
                w.u8(u8::from(p.2));
            }
            let (mut px, mut py) = (0i16, 0i16);
            for p in &points {
                w.i16(p.0 - px);
                px = p.0;
            }
            for p in &points {
                w.i16(p.1 - py);
                py = p.1;
            }
        }
        Glyph::Composite(parts) => {
            w.i16(-1);
            for v in bbox {
                w.i16(v);
            }
            for (i, &(gid, dx, dy)) in parts.iter().enumerate() {
                let more = if i + 1 < parts.len() { 0x20 } else { 0 };
                w.u16(0x0001 | 0x0002 | more).u16(gid).i16(dx).i16(dy);
            }
        }
    }
    w.zeros(w.len().next_multiple_of(4) - w.len());
    w.0
}

/// Builder for a TrueType-flavoured font.
#[derive(Clone)]
pub struct TrueType {
    pub glyphs: Vec<Glyph>,
    pub common: Common,
    pub cmap_symbol: bool,
    pub mac_style: u16,
}

impl TrueType {
    pub fn tables(&self) -> Vec<([u8; 4], Vec<u8>)> {
        let mut glyf = Vec::new();
        let mut loca = W::default();
        let mut lsbs = Vec::new();
        let mut font_bbox = [i16::MAX, i16::MAX, i16::MIN, i16::MIN];
        for g in &self.glyphs {
            loca.u32(glyf.len() as u32);
            glyf.extend(encode_glyph(g, &self.glyphs));
            let b = glyph_bbox(g, &self.glyphs);
            lsbs.push(b[0]);
            if !matches!(g, Glyph::Empty) {
                font_bbox = [
                    font_bbox[0].min(b[0]),
                    font_bbox[1].min(b[1]),
                    font_bbox[2].max(b[2]),
                    font_bbox[3].max(b[3]),
                ];
            }
        }
        loca.u32(glyf.len() as u32);
        let mut t = common_tables(&self.common, font_bbox, self.cmap_symbol, self.mac_style);
        t.push((*b"maxp", maxp_truetype(self.glyphs.len() as u16)));
        t.push((*b"hmtx", hmtx(&self.common.advances, &lsbs)));
        t.push((*b"glyf", glyf));
        t.push((*b"loca", loca.0));
        t
    }

    pub fn build(&self) -> Vec<u8> {
        sfnt(0x0001_0000, &self.tables())
    }
}

fn common_tables(
    c: &Common,
    bbox: [i16; 4],
    symbol: bool,
    mac_style: u16,
) -> Vec<([u8; 4], Vec<u8>)> {
    let max_adv = c.advances.iter().copied().max().unwrap_or(0);
    let mut t = vec![
        (*b"head", head(c.units_per_em, bbox, true, mac_style)),
        (
            *b"hhea",
            hhea(c.ascender, c.descender, c.advances.len() as u16, max_adv),
        ),
        (*b"cmap", cmap(&c.cmap, symbol)),
        (*b"name", name(&c.names)),
        (*b"post", post(c.post_italic_angle, c.post_fixed_pitch)),
    ];
    if let Some(o) = &c.os2 {
        t.push((*b"OS/2", os2(o)));
    }
    t.extend(c.extra.iter().cloned());
    t
}

/// Glyph ids of the sample fonts.
pub mod gid {
    pub const NOTDEF: u16 = 0;
    pub const SPACE: u16 = 1;
    pub const A: u16 = 2;
    pub const V: u16 = 3;
    pub const O: u16 = 4;
    pub const H: u16 = 5;
    pub const F: u16 = 6;
    pub const I: u16 = 7;
    pub const FI: u16 = 8;
    /// TrueType only: composite of `A` and `O`.
    pub const AO: u16 = 9;
    pub const X: u16 = 10;
}

pub fn sample_common() -> Common {
    Common {
        units_per_em: 1000,
        advances: vec![500, 250, 600, 600, 700, 700, 300, 280, 560, 1300, 520],
        cmap: vec![
            (' ', gid::SPACE),
            ('A', gid::A),
            ('V', gid::V),
            ('O', gid::O),
            ('H', gid::H),
            ('f', gid::F),
            ('i', gid::I),
            ('x', gid::X),
            ('\u{C5}', gid::AO),
        ],
        names: vec![
            (1, "Synthetic Sans".into()),
            (2, "Regular".into()),
            (4, "Synthetic Sans Regular".into()),
            (6, "SyntheticSans-Regular".into()),
        ],
        os2: Some(Os2::default()),
        post_italic_angle: 0,
        post_fixed_pitch: false,
        ascender: 800,
        descender: -200,
        extra: vec![
            (*b"GSUB", gsub_liga(gid::F, gid::I, gid::FI)),
            (*b"GPOS", gpos_kern(gid::A, gid::V, -80)),
        ],
    }
}

fn rect(x0: i16, y0: i16, x1: i16, y1: i16) -> Vec<(i16, i16, bool)> {
    vec![
        (x0, y0, true),
        (x0, y1, true),
        (x1, y1, true),
        (x1, y0, true),
    ]
}

/// The sample TrueType font: simple glyphs with lines and quadratic curves
/// (including implied on-curve points), a composite, GSUB `liga` and GPOS
/// `kern`.
pub fn sample_truetype() -> TrueType {
    let glyphs = vec![
        Glyph::Simple(vec![rect(50, 0, 450, 700), rect(100, 50, 400, 650)]),
        Glyph::Empty,
        // A: a triangle.
        Glyph::Simple(vec![vec![(0, 0, true), (300, 700, true), (600, 0, true)]]),
        // V: an inverted triangle.
        Glyph::Simple(vec![vec![(0, 700, true), (600, 700, true), (300, 0, true)]]),
        // O: four off-curve points only (all on-curve points implied).
        Glyph::Simple(vec![vec![
            (50, 350, false),
            (350, 700, false),
            (650, 350, false),
            (350, 0, false),
        ]]),
        // H: on, off, off, on.
        Glyph::Simple(vec![vec![
            (0, 0, true),
            (0, 700, false),
            (700, 700, false),
            (700, 0, true),
        ]]),
        Glyph::Simple(vec![rect(20, 0, 280, 720)]),
        Glyph::Simple(vec![rect(40, 0, 240, 500)]),
        Glyph::Simple(vec![rect(20, 0, 540, 720)]),
        Glyph::Composite(vec![(gid::A, 0, 0), (gid::O, 600, 10)]),
        Glyph::Simple(vec![rect(10, 0, 510, 480)]),
    ];
    TrueType {
        glyphs,
        common: sample_common(),
        cmap_symbol: false,
        mac_style: 0,
    }
}

// --- OpenType layout tables -------------------------------------------------

/// A GSUB/GPOS table with one DFLT script, one feature and one lookup
/// holding `subtable`.
pub fn layout_table(feature: [u8; 4], lookup_type: u16, subtable: &[u8]) -> Vec<u8> {
    let mut w = W::default();
    w.u16(1).u16(0).u16(10).u16(30).u16(44);
    // ScriptList: one record, Script at +8, LangSys at Script+4.
    w.u16(1).bytes(b"DFLT").u16(8);
    w.u16(4).u16(0);
    w.u16(0).u16(0xFFFF).u16(1).u16(0);
    assert_eq!(w.len(), 30);
    // FeatureList.
    w.u16(1).bytes(&feature).u16(8);
    w.u16(0).u16(1).u16(0);
    assert_eq!(w.len(), 44);
    // LookupList: one Lookup at +4, its subtable at Lookup+8.
    w.u16(1).u16(4);
    w.u16(lookup_type).u16(0).u16(1).u16(8);
    w.bytes(subtable);
    w.0
}

/// GSUB `liga`: `first second` -> `ligature`.
pub fn gsub_liga(first: u16, second: u16, ligature: u16) -> Vec<u8> {
    let mut s = W::default();
    s.u16(1).u16(18).u16(1).u16(8);
    s.u16(1).u16(4);
    s.u16(ligature).u16(2).u16(second);
    s.u16(1).u16(1).u16(first);
    layout_table(*b"liga", 4, &s.0)
}

/// GPOS `kern`: pair adjustment of the first glyph's advance.
pub fn gpos_kern(first: u16, second: u16, x_advance: i16) -> Vec<u8> {
    let mut s = W::default();
    s.u16(1).u16(18).u16(0x0004).u16(0).u16(1).u16(12);
    s.u16(1).u16(second).i16(x_advance);
    s.u16(1).u16(1).u16(first);
    layout_table(*b"kern", 2, &s.0)
}

// --- CFF ----------------------------------------------------------------------

/// Type 2 charstring writer.
#[derive(Default)]
pub struct Cs(pub Vec<u8>);

impl Cs {
    pub fn n(&mut self, v: i32) -> &mut Self {
        if (-107..=107).contains(&v) {
            self.0.push((v + 139) as u8);
        } else {
            self.0.push(28);
            self.0.extend_from_slice(&(v as i16).to_be_bytes());
        }
        self
    }
    pub fn op(&mut self, op: u8) -> &mut Self {
        self.0.push(op);
        self
    }
    pub fn args(&mut self, args: &[i32], op: u8) -> &mut Self {
        for &a in args {
            self.n(a);
        }
        self.op(op)
    }
}

pub mod cs {
    pub const RLINETO: u8 = 5;
    pub const RRCURVETO: u8 = 8;
    pub const CALLSUBR: u8 = 10;
    pub const RETURN: u8 = 11;
    pub const ENDCHAR: u8 = 14;
    pub const RMOVETO: u8 = 21;
    pub const CALLGSUBR: u8 = 29;
}

/// A CFF INDEX.
pub fn index(items: &[Vec<u8>]) -> Vec<u8> {
    let mut w = W::default();
    w.u16(items.len() as u16);
    if items.is_empty() {
        return w.0;
    }
    w.u8(4);
    let mut off = 1u32;
    w.u32(off);
    for i in items {
        off += i.len() as u32;
        w.u32(off);
    }
    for i in items {
        w.bytes(i);
    }
    w.0
}

fn dict_int5(w: &mut W, v: i32) {
    w.u8(29).u32(v as u32);
}

/// A name-keyed CFF table: `charstrings[g]` per glyph, standard-string
/// SIDs `sids` for glyphs 1.., one local and one global subroutine.
pub fn cff_table(
    charstrings: &[Vec<u8>],
    sids: &[u16],
    local: &[Vec<u8>],
    global: &[Vec<u8>],
) -> Vec<u8> {
    cff_table_with_strings(charstrings, sids, local, global, &[])
}

/// As [`cff_table`], with a String INDEX, whose first string has SID 391.
pub fn cff_table_with_strings(
    charstrings: &[Vec<u8>],
    sids: &[u16],
    local: &[Vec<u8>],
    global: &[Vec<u8>],
    strings: &[Vec<u8>],
) -> Vec<u8> {
    let header = [1u8, 0, 4, 4];
    let names = index(&[b"SyntheticSans-Regular".to_vec()]);
    // Top DICT: charset, CharStrings, Private (fixed size: 23 bytes).
    let top_len = 6 + 6 + 11;
    let top_index_len = 2 + 1 + 8 + top_len;
    let strings = index(strings);
    let gsubrs = index(global);
    let charset_at = header.len() + names.len() + top_index_len + strings.len() + gsubrs.len();
    let mut charset = W::default();
    charset.u8(0);
    for &s in sids {
        charset.u16(s);
    }
    let charstrings_at = charset_at + charset.len();
    let cs_index = index(charstrings);
    let private_at = charstrings_at + cs_index.len();
    let mut private = W::default();
    dict_int5(&mut private, 6);
    private.u8(19);
    let mut top = W::default();
    dict_int5(&mut top, charset_at as i32);
    top.u8(15);
    dict_int5(&mut top, charstrings_at as i32);
    top.u8(17);
    dict_int5(&mut top, private.len() as i32);
    dict_int5(&mut top, private_at as i32);
    top.u8(18);
    assert_eq!(top.len(), top_len);
    let mut out = W::default();
    out.bytes(&header)
        .bytes(&names)
        .bytes(&index(&[top.0]))
        .bytes(&strings)
        .bytes(&gsubrs);
    assert_eq!(out.len(), charset_at);
    out.bytes(&charset.0).bytes(&cs_index).bytes(&private.0);
    out.bytes(&index(local));
    out.0
}

/// The sample CFF charstrings, by glyph id (same glyph set as
/// [`sample_truetype`] minus the composite, which becomes a plain box).
pub fn sample_charstrings() -> Vec<Vec<u8>> {
    use cs::*;
    let boxed = |x0: i32, y0: i32, x1: i32, y1: i32| {
        let mut c = Cs::default();
        c.args(&[x0, y0], RMOVETO)
            .args(&[0, y1 - y0], RLINETO)
            .args(&[x1 - x0, 0], RLINETO)
            .args(&[0, y0 - y1], RLINETO)
            .op(ENDCHAR);
        c.0
    };
    let mut a = Cs::default();
    a.args(&[0, 0], RMOVETO)
        .args(&[300, 700, 300, -700], RLINETO)
        .op(ENDCHAR);
    // V: the first line through a local subroutine, the second through a
    // global one (bias 107 for fewer than 1240 subroutines).
    let mut v = Cs::default();
    v.args(&[0, 700], RMOVETO)
        .args(&[-107], CALLSUBR)
        .args(&[-107], CALLGSUBR)
        .op(ENDCHAR);
    let mut o = Cs::default();
    o.args(&[50, 350], RMOVETO)
        .args(&[0, 200, 100, 150, 200, 0], RRCURVETO)
        .args(&[200, 0, 100, -150, 0, -200], RRCURVETO)
        .op(ENDCHAR);
    let mut space = Cs::default();
    space.op(ENDCHAR);
    vec![
        boxed(50, 0, 450, 700),
        space.0,
        a.0,
        v.0,
        o.0,
        boxed(0, 0, 700, 700),
        boxed(20, 0, 280, 720),
        boxed(40, 0, 240, 500),
        boxed(20, 0, 540, 720),
        boxed(0, 0, 1300, 700),
        boxed(10, 0, 510, 480),
    ]
}

pub fn sample_local_subrs() -> Vec<Vec<u8>> {
    let mut s = Cs::default();
    s.args(&[600, 0], cs::RLINETO).op(cs::RETURN);
    vec![s.0]
}

pub fn sample_global_subrs() -> Vec<Vec<u8>> {
    let mut s = Cs::default();
    s.args(&[-300, -700], cs::RLINETO).op(cs::RETURN);
    vec![s.0]
}

/// Standard strings: space 1, A 34, V 55, O 48, H 41, f 71, i 74, fi 109
/// (CFF spec appendix A); the box glyph is `Aring` (175), x is 89.
pub const SAMPLE_SIDS: [u16; 10] = [1, 34, 55, 48, 41, 71, 74, 109, 175, 89];

/// The sample CFF font with glyph 9 (`Aring`) drawn by `seac` from `A`
/// (standard code 65) and glyph 10 renamed `ring` (SID 132, code 202).
pub fn sample_cff_seac() -> Vec<u8> {
    let mut charstrings = sample_charstrings();
    let mut seac = Cs::default();
    seac.args(&[50, 710, 65, 202], cs::ENDCHAR);
    charstrings[9] = seac.0;
    let mut sids = SAMPLE_SIDS;
    sids[9] = 132;
    sample_cff_with(&charstrings, &sids, &sample_local_subrs())
}

/// The sample font with CFF outlines (`OTTO`).
pub fn sample_cff() -> Vec<u8> {
    sample_cff_with(&sample_charstrings(), &SAMPLE_SIDS, &sample_local_subrs())
}

pub fn sample_cff_with(charstrings: &[Vec<u8>], sids: &[u16], local: &[Vec<u8>]) -> Vec<u8> {
    let common = sample_common();
    let cff = cff_table(charstrings, sids, local, &sample_global_subrs());
    let mut t = common_tables(&common, [0, 0, 1300, 720], false, 0);
    t.push((*b"maxp", maxp_cff(charstrings.len() as u16)));
    let lsbs = vec![0i16; common.advances.len()];
    t.push((*b"hmtx", hmtx(&common.advances, &lsbs)));
    t.push((*b"CFF ", cff));
    sfnt(u32::from_be_bytes(*b"OTTO"), &t)
}

// --- WOFF and WOFF2 -----------------------------------------------------------

/// WOFF 1.0 with every table zlib-compressed (or stored when that is not
/// smaller).
pub fn woff(font: &[u8]) -> Vec<u8> {
    let tables = tables_of(font);
    let flavor = u32::from_be_bytes(font[0..4].try_into().unwrap());
    let mut data = W::default();
    let mut dir = W::default();
    let base = 44 + 20 * tables.len();
    for (tag, t) in &tables {
        let z = pdfc_flate::zlib_compress(t, 6);
        let stored = if z.len() < t.len() { &z } else { t };
        dir.bytes(tag)
            .u32((base + data.len()) as u32)
            .u32(stored.len() as u32)
            .u32(t.len() as u32)
            .u32(checksum(t));
        data.bytes(stored);
        data.zeros(data.len().next_multiple_of(4) - data.len());
    }
    let mut w = W::default();
    w.bytes(b"wOFF")
        .u32(flavor)
        .u32((base + data.len()) as u32)
        .u16(tables.len() as u16)
        .u16(0)
        .u32(font.len() as u32)
        .u16(1)
        .u16(0)
        .zeros(20);
    w.bytes(&dir.0).bytes(&data.0);
    w.0
}

/// Brotli stream of `data` in uncompressed meta-blocks (RFC 7932, 9.2).
pub fn brotli_stored(data: &[u8]) -> Vec<u8> {
    let mut bits = BitWriter::default();
    bits.put(0, 1); // WBITS = 16
    for chunk in data.chunks(65536) {
        bits.put(0, 1); // ISLAST
        bits.put(0, 2); // MNIBBLES = 4
        bits.put(chunk.len() as u32 - 1, 16);
        bits.put(1, 1); // ISUNCOMPRESSED
        bits.align();
        bits.out.extend_from_slice(chunk);
    }
    bits.put(1, 1); // ISLAST
    bits.put(1, 1); // ISLASTEMPTY
    bits.align();
    bits.out
}

#[derive(Default)]
struct BitWriter {
    out: Vec<u8>,
    acc: u32,
    n: u32,
}

impl BitWriter {
    fn put(&mut self, v: u32, bits: u32) {
        for i in 0..bits {
            self.acc |= ((v >> i) & 1) << self.n;
            self.n += 1;
            if self.n == 8 {
                self.out.push(self.acc as u8);
                self.acc = 0;
                self.n = 0;
            }
        }
    }
    fn align(&mut self) {
        if self.n > 0 {
            self.out.push(self.acc as u8);
            self.acc = 0;
            self.n = 0;
        }
    }
}

fn base128(w: &mut W, mut v: u32) {
    let mut groups = vec![(v & 0x7F) as u8];
    v >>= 7;
    while v > 0 {
        groups.push((v & 0x7F) as u8 | 0x80);
        v >>= 7;
    }
    groups.reverse();
    w.bytes(&groups);
}

/// WOFF2 with null transforms (glyf/loca version 3) and a stored Brotli
/// stream.
pub fn woff2(font: &[u8]) -> Vec<u8> {
    let mut tables = tables_of(font);
    // `loca` must follow `glyf`.
    tables.sort_by_key(|t| match &t.0 {
        b"glyf" => (1, *b"glyf"),
        b"loca" => (2, *b"loca"),
        tag => (0, *tag),
    });
    let flavor = u32::from_be_bytes(font[0..4].try_into().unwrap());
    let mut dir = W::default();
    let mut stream = Vec::new();
    for (tag, t) in &tables {
        match tag {
            b"glyf" => dir.u8(0x0A | 0xC0),
            b"loca" => dir.u8(0x0B | 0xC0),
            _ => dir.u8(63).bytes(tag),
        };
        base128(&mut dir, t.len() as u32);
        stream.extend_from_slice(t);
    }
    let compressed = brotli_stored(&stream);
    let mut w = W::default();
    let total = 48 + dir.len() + compressed.len();
    w.bytes(b"wOF2")
        .u32(flavor)
        .u32(total.next_multiple_of(4) as u32)
        .u16(tables.len() as u16)
        .u16(0)
        .u32(font.len() as u32)
        .u32(compressed.len() as u32)
        .u16(1)
        .u16(0)
        .zeros(20);
    w.bytes(&dir.0).bytes(&compressed);
    w.zeros(w.len().next_multiple_of(4) - w.len());
    w.0
}
