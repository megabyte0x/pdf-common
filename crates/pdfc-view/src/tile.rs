//! Tiling patterns: copies of a cell, a texture of it, or its mean color.
use crate::color::Rgb;
use crate::doc::Document;
use crate::list::{
    Blend, Box4, Copies, List, Paint, Px, Shade, ShadeScratch, fresh_id, hollow, meet, outward,
};
use crate::obj::Stream;
use crate::paint::Painter;
use crate::path::Matrix;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

/// Cells no longer than this, in pixels, are painted as their mean color.
const AVERAGE_CELL_MAX: f64 = 0.3;
/// Cells up to this side go through a texture: painted one by one, pixels
/// that several of them share would let the background through.
const SMALL_CELL_MAX: f64 = 16.0;
/// With more cells than this in view, a texture is made.
const COPIES_MAX: f64 = 300.0;
/// Texels per pixel, and samples of a pixel along each side.
const SAMPLES: usize = 4;
/// Textures with fewer texels along a side are averaged from larger ones:
/// painted that small, shapes that only touch would seem to overlap.
const PAINTED_SIDE_MIN: i32 = 48;
/// Cells that may reach into one.
const NEIGHBOURS_MAX: usize = 4096;
/// Texels along a side.
const TEXTURE_SIDE_MAX: f64 = 2048.0;
/// Rows of pixels of copies painted at once.
const STRIP_ROWS: i32 = 32;
/// Side of the texture a mean color is taken from.
const AVERAGE_SIDE: i32 = 64;
/// The same for a mean that many samples are to have.
const FINE_AVERAGE_SIDE: i32 = 256;
/// Where samples are taken, cells up to this many of them wide, and not
/// longer than that, are looked up in a texture.
const SAMPLED_CELL_MAX: f64 = 48.0;
const SAMPLED_LENGTH_MAX: f64 = 256.0;
/// Texels of it from one sample to the next, and the fewest and most along a
/// side.
const CLOSER: f64 = 64.0;
const LOOKED_UP_SIDES: [f64; 2] = [256.0, 1024.0];
/// Texels of all such textures of a page. When there are no more, others are
/// as coarse as where nothing is sampled.
pub(crate) const LOOKED_UP_MAX: usize = 1 << 24;
/// Copies over more pixels than this are not kept whole.
const KEPT_PIXELS_MAX: i64 = 1 << 24;
/// Strips a painter keeps to itself.
const STRIPS_MAX: usize = 4;
/// Cells painted straight onto a page they cover.
const DIRECT_CELLS_MAX: i64 = 1024;
/// Items painted straight onto it, where patterns are filled with patterns.
const NESTED_ITEMS_MAX: u64 = 1 << 12;
/// Cells painted for one strip.
const STRIP_CELLS_MAX: i64 = 4_000_000;

pub(crate) type Key = (usize, [u64; 6], u64, [u32; 4], Box4);
type AverageKey = (usize, [u32; 4]);

/// Patterns already made ready.
#[derive(Default)]
pub(crate) struct Memo {
    paints: HashMap<Key, Option<Paint>>,
    averages: HashMap<AverageKey, Px>,
}

impl Memo {
    pub(crate) fn get(&self, k: &Key) -> Option<Option<Paint>> {
        self.paints.get(k).cloned()
    }
    pub(crate) fn put(&mut self, k: Key, p: Option<Paint>) {
        self.paints.insert(k, p);
    }
    pub(crate) fn average(&self, k: &AverageKey) -> Option<Px> {
        self.averages.get(k).copied()
    }
    pub(crate) fn put_average(&mut self, k: AverageKey, c: Px) {
        self.averages.insert(k, c);
    }
}

pub(crate) struct Tile {
    pub(crate) stream: Arc<Stream>,
    /// From the pattern's space to pixels.
    pub(crate) matrix: Matrix,
    pub(crate) bbox: [f64; 4],
    step: [f64; 2],
    pub(crate) uncolored: bool,
    /// Samples along each side of a pixel of the page, where pixels are asked
    /// whether they are inside, not how much; 0 where they are not.
    pub(crate) fine: u32,
    /// Pixels here to one of those samples, within what is sampled itself.
    pub(crate) dense: f64,
}

pub(crate) struct Plan {
    pub(crate) average: bool,
    pub(crate) texture: bool,
    pub(crate) cell_view: Box4,
}

/// Where a texture is laid out.
pub(crate) struct Sheet {
    pub(crate) matrix: Matrix,
    pub(crate) view: Box4,
    size: [i32; 2],
}

const fn color_bits(c: Option<Rgb>) -> [u32; 4] {
    match c {
        Some(c) => [c[0].to_bits(), c[1].to_bits(), c[2].to_bits(), 1],
        None => [0; 4],
    }
}

impl Tile {
    pub(crate) fn read(
        doc: &Document,
        s: &Arc<Stream>,
        matrix: Matrix,
        fine: u32,
        dense: f64,
    ) -> Option<Self> {
        let d = &s.dict;
        let b = doc.nums(&doc.get(d, b"BBox"), 4).filter(|b| b.len() == 4)?;
        let bbox = [
            b[0].min(b[2]),
            b[1].min(b[3]),
            b[0].max(b[2]),
            b[1].max(b[3]),
        ];
        let step = |k: &[u8], size: f64| {
            let v = doc.num(d, k).unwrap_or(size).abs();
            if v > 0.0 && v.is_finite() { v } else { size }
        };
        let step = [
            step(b"XStep", bbox[2] - bbox[0]),
            step(b"YStep", bbox[3] - bbox[1]),
        ];
        if !(step[0] > 0.0 && step[1] > 0.0 && bbox[2] > bbox[0] && bbox[3] > bbox[1]) {
            return None;
        }
        matrix.invert()?;
        Some(Self {
            stream: s.clone(),
            matrix,
            bbox,
            step,
            uncolored: doc.int(d, b"PaintType") == Some(2),
            fine,
            dense,
        })
    }

    pub(crate) fn key(&self, color: Option<Rgb>, view: Box4) -> Key {
        (
            Arc::as_ptr(&self.stream) as usize,
            self.matrix.0.map(f64::to_bits),
            self.dense.to_bits(),
            color_bits(color),
            view,
        )
    }
    pub(crate) fn average_key(&self, color: Option<Rgb>) -> AverageKey {
        (Arc::as_ptr(&self.stream) as usize, color_bits(color))
    }

    // Lengths of the sides of a cell in pixels.
    fn sides(&self) -> [f64; 2] {
        let m = &self.matrix.0;
        [
            m[0].hypot(m[1]) * self.step[0],
            m[2].hypot(m[3]) * self.step[1],
        ]
    }

    pub(crate) fn plan(&self, view: Box4) -> Plan {
        let [a, b] = self.sides();
        let area = self.matrix.det().abs() * self.step[0] * self.step[1];
        let seen = f64::from(view[2] - view[0]) * f64::from(view[3] - view[1]);
        let limit = [-(1 << 24), -(1 << 24), 1 << 24, 1 << 24];
        let mut cell_view = outward(self.matrix.bounds(self.bbox), limit);
        // Of a cell larger than the page, only what shows somewhere counts.
        let whole = [
            view[2] - view[0] + cell_view[2] - cell_view[0],
            view[3] - view[1] + cell_view[3] - cell_view[1],
        ];
        if whole[0] > 1 << 14 || whole[1] > 1 << 14 {
            let mut u = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
            for [i, j] in self.cells(view.map(f64::from), 4096) {
                let o = self.offset(i, j);
                let r = outward(
                    [
                        f64::from(view[0]) - o[0],
                        f64::from(view[1]) - o[1],
                        f64::from(view[2]) - o[0],
                        f64::from(view[3]) - o[1],
                    ],
                    limit,
                );
                u = [
                    u[0].min(r[0]),
                    u[1].min(r[1]),
                    u[2].max(r[2]),
                    u[3].max(r[3]),
                ];
            }
            cell_view = meet(cell_view, u);
        }
        if self.fine > 0 {
            // Samples are not shared by cells that meet in them, so any
            // number of copies may be painted.
            let (short, long) = (a.min(b) / self.dense, a.max(b) / self.dense);
            return Plan {
                average: long <= AVERAGE_CELL_MAX * f64::from(self.fine),
                texture: short <= SAMPLED_CELL_MAX && long <= SAMPLED_LENGTH_MAX,
                cell_view,
            };
        }
        Plan {
            average: a.max(b) <= AVERAGE_CELL_MAX,
            texture: a.min(b) <= SMALL_CELL_MAX || seen > COPIES_MAX * area,
            cell_view,
        }
    }

    // How far the cell (i, j) is from the first, in pixels.
    fn offset(&self, i: i64, j: i64) -> [f64; 2] {
        let m = &self.matrix.0;
        let (x, y) = (i as f64 * self.step[0], j as f64 * self.step[1]);
        [x * m[0] + y * m[2], x * m[1] + y * m[3]]
    }

    // The cells that reach into a box of pixels, in painting order.
    fn cells(&self, b: [f64; 4], max: i64) -> Vec<[i64; 2]> {
        let Some(inv) = self.matrix.invert() else {
            return Vec::new();
        };
        let r = inv.bounds(b);
        let range = |k: usize| {
            let lo = ((r[k] - self.bbox[k + 2]) / self.step[k]).floor();
            let hi = ((r[k + 2] - self.bbox[k]) / self.step[k]).ceil();
            (lo.max(-1e15) as i64, hi.min(1e15) as i64)
        };
        let ((x0, x1), (y0, y1)) = (range(0), range(1));
        // Apart along an axis of the cells, or below along one of the page.
        let near = |i: i64, k: usize| {
            let o = i as f64 * self.step[k];
            self.bbox[k] + o < r[k + 2] && self.bbox[k + 2] + o > r[k]
        };
        let mut out = Vec::new();
        // Cells looked at: hostile steps put any number of them in view.
        let mut left = max.saturating_mul(4);
        for j in (y0..=y1).filter(|j| near(*j, 1)) {
            for i in (x0..=x1).filter(|i| near(*i, 0)) {
                left -= 1;
                if left < 0 {
                    return out;
                }
                let o = self.offset(i, j);
                let c = self.matrix.bounds(self.bbox);
                if c[0] + o[0] < b[2]
                    && c[2] + o[0] > b[0]
                    && c[1] + o[1] < b[3]
                    && c[3] + o[1] > b[1]
                {
                    out.push([i, j]);
                    if out.len() as i64 >= max {
                        return out;
                    }
                }
            }
        }
        out
    }

    fn sheet(&self, size: [i32; 2]) -> Sheet {
        let matrix = Matrix::scale(
            f64::from(size[0]) / self.step[0],
            f64::from(size[1]) / self.step[1],
        );
        let limit = [-(1 << 20), -(1 << 20), 1 << 20, 1 << 20];
        Sheet {
            matrix,
            view: outward(matrix.bounds(self.bbox), limit),
            size,
        }
    }

    pub(crate) fn square(&self) -> Sheet {
        let side = if self.fine > 0 {
            FINE_AVERAGE_SIDE
        } else {
            AVERAGE_SIDE
        };
        self.sheet([side; 2])
    }

    /// Takes texels of its own from `left`, unless there are too few.
    pub(crate) fn texture(&self, left: &mut usize) -> Sheet {
        if self.fine > 0 {
            // Samples are looked up in it, so its own are much closer.
            let size = self.sides().map(|s| {
                let n = s.max(s / self.dense * CLOSER);
                (n.clamp(LOOKED_UP_SIDES[0], LOOKED_UP_SIDES[1]) as u32).next_power_of_two()
            });
            let texels = size[0] as usize * size[1] as usize;
            if let Some(rest) = left.checked_sub(texels) {
                *left = rest;
                return self.sheet(size.map(|n| n as i32));
            }
        }
        let size = self.sides().map(|s| {
            // An even number, since many cells have an edge at their half.
            let n = (s * SAMPLES as f64 * 0.5).ceil() * 2.0;
            let mut n = n.clamp(2.0, TEXTURE_SIDE_MAX) as i32;
            while n < PAINTED_SIDE_MIN {
                n *= 2;
            }
            n
        });
        self.sheet(size)
    }

    /// Texels of a sheet to a sample.
    pub(crate) fn density(&self, at: &Sheet) -> f64 {
        let sides = self.sides();
        let n = |k: usize| f64::from(at.size[k]) / sides[k];
        self.dense * n(0).max(n(1))
    }

    /// The cell painted wherever it shows.
    pub(crate) fn copies(&self, list: Arc<List>, view: Box4) -> Copied {
        let n = ((view[3] - view[1]).max(0) + STRIP_ROWS - 1) / STRIP_ROWS;
        // Look only for the cells whose marks show.
        let ink = inked(&list, [i32::MIN, i32::MIN, i32::MAX, i32::MAX]);
        let mut bbox = self.bbox;
        if let Some(inv) = self.matrix.invert()
            && !hollow(ink)
        {
            let r = inv.bounds(ink.map(f64::from));
            bbox = [
                bbox[0].max(r[0]),
                bbox[1].max(r[1]),
                bbox[2].min(r[2]),
                bbox[3].min(r[3]),
            ];
        }
        Copied {
            tile: Self {
                stream: self.stream.clone(),
                bbox,
                ..*self
            },
            list,
            view,
            id: fresh_id(),
            kept: i64::from(view[2] - view[0]) * i64::from(view[3] - view[1]) <= KEPT_PIXELS_MAX,
            strips: (0..n).map(|_| OnceLock::new()).collect(),
        }
    }
}

/// The box a list leaves marks in.
fn inked(list: &List, within: Box4) -> Box4 {
    let mut b = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
    for i in list.batches.iter().flat_map(|b| &b.items) {
        let r = i.bounds;
        if !hollow(r) {
            b = [
                b[0].min(r[0]),
                b[1].min(r[1]),
                b[2].max(r[2]),
                b[3].max(r[3]),
            ];
        }
    }
    meet(b, within)
}

impl Sheet {
    fn paint(&self, list: &List, painter: &mut Painter) -> Vec<Px> {
        let v = inked(list, self.view);
        let [w, h] = self.size;
        let mut at = Vec::new();
        if hollow(v) {
            return painter.canvas([0, 0, w, h], list, &at);
        }
        // Neighbours that reach into this cell.
        for j in (0 - v[3]).div_euclid(h)..=(h - v[1]).div_euclid(h) {
            for i in (0 - v[2]).div_euclid(w)..=(w - v[0]).div_euclid(w) {
                let (x, y) = (i * w, j * h);
                if at.len() >= NEIGHBOURS_MAX {
                    break;
                }
                if v[0] + x < w && v[2] + x > 0 && v[1] + y < h && v[3] + y > 0 {
                    at.push([f64::from(x), f64::from(y)]);
                }
            }
        }
        painter.canvas([0, 0, w, h], list, &at)
    }

    pub(crate) fn average(&self, list: &List) -> Px {
        let px = self.paint(list, &mut Painter::default());
        let mut sum = [0.0f64; 4];
        for p in &px {
            for (s, v) in sum.iter_mut().zip(p) {
                *s += f64::from(*v);
            }
        }
        // Where shapes only touch, a little of what lies below seems to show.
        // It does not when they leave no sample open.
        let mut painter = Painter::default();
        painter.sampling(true);
        let leaks = sum[3] < px.len() as f64
            && sum[3] > 0.0
            && self.paint(list, &mut painter).iter().all(|p| p[3] >= 1.0);
        let all = if leaks {
            sum[3]
        } else {
            px.len().max(1) as f64
        };
        sum.map(|v| (v / all) as f32)
    }

    pub(crate) fn placed(self, list: Arc<List>, tile: &Tile) -> Textured {
        // From pixels to texels, once the texture has its final size.
        let sides = tile.sides();
        let mut halvings = [0; 2];
        for k in (0..2).filter(|_| tile.fine == 0) {
            let wanted = sides[k] * SAMPLES as f64;
            while f64::from(self.size[k] >> (halvings[k] + 1)) >= wanted
                && self.size[k] >> halvings[k] & 1 == 0
            {
                halvings[k] += 1;
            }
        }
        let to = tile
            .matrix
            .invert()
            .unwrap_or(Matrix::IDENTITY)
            .then(&self.matrix)
            .then(&Matrix::scale(
                0.5f64.powi(halvings[0]),
                0.5f64.powi(halvings[1]),
            ));
        Textured {
            size: [self.size[0] >> halvings[0], self.size[1] >> halvings[1]],
            halvings,
            sheet: self,
            list,
            to,
            sampled: tile.fine > 0,
            texels: OnceLock::new(),
            opaque: OnceLock::new(),
            id: fresh_id(),
        }
    }
}

/// One color everywhere.
pub(crate) struct Flat(pub(crate) Px);

impl Shade for Flat {
    fn row(&self, _: i32, _: i32, _: &[f32], out: &mut [Px], _: &mut ShadeScratch) {
        out.fill(self.0);
    }
}

pub(crate) struct Textured {
    sheet: Sheet,
    // How many times the texture is halved, and what is left of it.
    halvings: [i32; 2],
    size: [i32; 2],
    list: Arc<List>,
    to: Matrix,
    sampled: bool,
    texels: OnceLock<Vec<Px>>,
    opaque: OnceLock<bool>,
    id: u64,
}

impl Textured {
    fn paint(&self) -> Vec<Px> {
        let mut painter = Painter::default();
        painter.sampling(self.sampled);
        let mut px = self.sheet.paint(&self.list, &mut painter);
        let [mut w, mut h] = self.sheet.size.map(|v| v as usize);
        let mean = |a: Px, b: Px| {
            let mut m = a;
            for (m, b) in m.iter_mut().zip(b) {
                *m = f32::midpoint(*m, b);
            }
            m
        };
        for _ in 0..self.halvings[0] {
            px = px.chunks_exact(2).map(|p| mean(p[0], p[1])).collect();
            w /= 2;
        }
        for _ in 0..self.halvings[1] {
            px = (0..h / 2 * w)
                .map(|i| {
                    let at = i / w * 2 * w + i % w;
                    mean(px[at], px[at + w])
                })
                .collect();
            h /= 2;
        }
        px
    }
}

impl Textured {
    /// Whether the texture lies along the page.
    fn upright(&self) -> bool {
        self.to.0[1] == 0.0 && self.to.0[2] == 0.0
    }

    /// Colors along row `y` of the page, for textures that lie along it.
    fn along(
        &self,
        [x, y]: [i32; 2],
        n: usize,
        scratch: &mut ShadeScratch,
        mut put: impl FnMut(usize, Px),
    ) {
        let [w, h] = self.size.map(|v| v as usize);
        let [fw, fh] = self.size.map(f64::from);
        let s = SAMPLES as f64;
        let [sx, sy] = scratch.shift;
        let m = self.to.0;
        let v = m[3] * (f64::from(y) - sy + 0.5 / s) + m[5];
        let v = wrap(v, fh);
        let id = (self.id, v.to_bits());
        if scratch.line.0 != id || scratch.line.1.len() != w + 1 {
            let texels = self.texels();
            let line = &mut scratch.line.1;
            line.clear();
            line.resize(w + 1, [0.0; 4]);
            let mut add = |row: usize, k: f32| {
                for (o, t) in line.iter_mut().zip(&texels[row * w..][..w]) {
                    for (o, t) in o.iter_mut().zip(t) {
                        *o += t * k;
                    }
                }
            };
            for j in 0..SAMPLES {
                let v = wrap(v + j as f64 * m[3] / s - 0.5, fh);
                let f = (v - v.floor()) as f32;
                let v = (v as usize).min(h - 1);
                add(v, (1.0 - f) / SAMPLES as f32);
                add(if v + 1 == h { 0 } else { v + 1 }, f / SAMPLES as f32);
            }
            line[w] = line[0];
            scratch.line.0 = id;
        }
        let line = &scratch.line.1[..];
        let step = m[0] / s;
        for i in 0..n {
            let u = m[0] * (f64::from(x) + i as f64 - sx + 0.5 / s) + m[4];
            let u = wrap(u - 0.5, fw);
            let mut sum = [0.0f32; 4];
            for i in 0..SAMPLES {
                let mut u = u + i as f64 * step;
                if !(0.0..fw).contains(&u) {
                    u = wrap(u, fw);
                }
                let at = (u as usize).min(w - 1);
                let f = (u - at as f64) as f32;
                let (a, b) = (&line[at], &line[at + 1]);
                for c in 0..4 {
                    sum[c] += a[c] + (b[c] - a[c]) * f;
                }
            }
            put(i, sum.map(|v| v * (1.0 / SAMPLES as f32)));
        }
    }

    // The texel that the middle of each pixel is in.
    fn look_up(&self, [x, y]: [i32; 2], cov: &[f32], out: &mut [Px], shift: [f64; 2]) {
        const ONE: f64 = (1u64 << 32) as f64;
        let texels = self.texels();
        let p = self
            .to
            .apply([f64::from(x) + 0.5 - shift[0], f64::from(y) + 0.5 - shift[1]]);
        // Where in the cell, in parts of its sides: these wrap by themselves.
        let part = |v: f64, n: i32| (wrap(v / f64::from(n), 1.0) * ONE * ONE) as u128 as u64;
        let mut u = part(p[0], self.size[0]);
        let mut v = part(p[1], self.size[1]);
        let du = part(self.to.0[0], self.size[0]);
        let dv = part(self.to.0[1], self.size[1]);
        let [w, h] = self.size.map(|v| v as u64);
        for (o, c) in out.iter_mut().zip(cov) {
            if *c > 0.0 {
                let (i, j) = (((u >> 32) * w) >> 32, ((v >> 32) * h) >> 32);
                *o = texels[(j * w + i) as usize];
            }
            u = u.wrapping_add(du);
            v = v.wrapping_add(dv);
        }
    }

    fn texels(&self) -> &[Px] {
        self.texels.get_or_init(|| self.paint())
    }

    fn opaque(&self) -> bool {
        *self
            .opaque
            .get_or_init(|| self.texels().iter().all(|p| p[3] >= 1.0))
    }
}

/// `v` moved by whole times `n` to 0 to `n`.
fn wrap(v: f64, n: f64) -> f64 {
    let r = v - (v / n).floor() * n;
    if r >= n { 0.0 } else { r }
}

impl Shade for Textured {
    fn prepare(&self) {
        self.opaque();
    }

    fn bytes(&self, x: i32, y: i32, out: &mut [u8], scratch: &mut ShadeScratch) -> bool {
        if self.sampled || !self.upright() || !self.opaque() {
            return false;
        }
        let n = out.len() / 3;
        self.along([x, y], n, scratch, |i, p| {
            for (o, v) in out[i * 3..i * 3 + 3].iter_mut().zip(p) {
                *o = (v * 255.0 + 0.5) as i32 as u8;
            }
        });
        true
    }

    fn row(&self, x: i32, y: i32, cov: &[f32], out: &mut [Px], scratch: &mut ShadeScratch) {
        if self.sampled {
            self.look_up([x, y], cov, out, scratch.shift);
            return;
        }
        if self.upright() {
            self.along([x, y], out.len(), scratch, |i, p| out[i] = p);
            return;
        }
        let texels = self.texels();
        let [w, h] = self.size;
        let (fw, fh) = (f64::from(w), f64::from(h));
        let (w, h) = (w as usize, h as usize);
        let (sx, sy) = (scratch.shift[0], scratch.shift[1]);
        let s = SAMPLES as f64;
        // Steps between samples, in texels.
        let dx = [self.to.0[0] / s, self.to.0[1] / s];
        let dy = [self.to.0[2] / s, self.to.0[3] / s];
        for (i, (o, c)) in out.iter_mut().zip(cov).enumerate() {
            if *c <= 0.0 {
                continue;
            }
            let p = self.to.apply([
                f64::from(x) + i as f64 - sx + 0.5 / s,
                f64::from(y) - sy + 0.5 / s,
            ]);
            // Close to zero, so that adding steps stays exact.
            let p = [wrap(p[0], fw), wrap(p[1], fh)];
            let mut sum = [0.0f32; 4];
            for j in 0..SAMPLES {
                for i in 0..SAMPLES {
                    let (a, b) = (i as f64, j as f64);
                    let u = wrap(p[0] + a * dx[0] + b * dy[0] - 0.5, fw);
                    let v = wrap(p[1] + a * dx[1] + b * dy[1] - 0.5, fh);
                    let (fu, fv) = ((u - u.floor()) as f32, (v - v.floor()) as f32);
                    let (u, v) = ((u as usize).min(w - 1), (v as usize).min(h - 1));
                    let u1 = if u + 1 == w { 0 } else { u + 1 };
                    let v1 = if v + 1 == h { 0 } else { v + 1 };
                    let (r0, r1) = (&texels[v * w..][..w], &texels[v1 * w..][..w]);
                    let k = [
                        (1.0 - fu) * (1.0 - fv),
                        fu * (1.0 - fv),
                        (1.0 - fu) * fv,
                        fu * fv,
                    ];
                    let t = [&r0[u], &r0[u1], &r1[u], &r1[u1]];
                    for (c, s) in sum.iter_mut().enumerate() {
                        *s += t[0][c] * k[0] + t[1][c] * k[1] + t[2][c] * k[2] + t[3][c] * k[3];
                    }
                }
            }
            const K: f32 = 1.0 / (SAMPLES * SAMPLES) as f32;
            *o = sum.map(|v| v * K);
        }
    }
}

pub(crate) struct Copied {
    tile: Tile,
    list: Arc<List>,
    view: Box4,
    id: u64,
    // Whether strips are kept for all, or only the last by each painter.
    kept: bool,
    strips: Vec<OnceLock<Vec<Px>>>,
}

impl Copied {
    fn strip(&self, k: usize, painter: &mut Painter) -> Vec<Px> {
        let y0 = self.view[1] + k as i32 * STRIP_ROWS;
        let y1 = (y0 + STRIP_ROWS).min(self.view[3]);
        self.part([self.view[0], y0, self.view[2], y1], [0.0; 2], painter)
    }

    // What the cells leave in a box, all of them moved by `by`.
    fn part(&self, b: Box4, by: [f64; 2], painter: &mut Painter) -> Vec<Px> {
        let within = [
            f64::from(b[0]) - by[0],
            f64::from(b[1]) - by[1],
            f64::from(b[2]) - by[0],
            f64::from(b[3]) - by[1],
        ];
        let at: Vec<[f64; 2]> = self
            .tile
            .cells(within, STRIP_CELLS_MAX)
            .into_iter()
            .map(|[i, j]| {
                let o = self.tile.offset(i, j);
                [o[0] + by[0], o[1] + by[1]]
            })
            .collect();
        painter.canvas(b, &self.list, &at)
    }

    // One for the cells: the last one, if there is one, whatever that was for.
    fn painter(&self, kept: &mut Option<Box<Painter>>) -> Box<Painter> {
        let mut painter = kept.take().unwrap_or_default();
        painter.sampling(self.tile.fine > 0);
        painter
    }

    // A row where the cells are not a whole number of pixels from where they
    // were laid out.
    fn moved_row(&self, at: [i32; 2], out: &mut [Px], scratch: &mut ShadeScratch) {
        let [x, y] = at;
        let by = scratch.shift;
        let found = |p: &(u64, [f64; 2], Box4, Vec<Px>)| {
            p.0 == self.id
                && p.1 == by
                && (p.2[1]..p.2[3]).contains(&y)
                && p.2[0] <= x
                && x + out.len() as i32 <= p.2[2]
        };
        if !scratch.parts.iter().any(found) {
            let w = scratch.wanted;
            let b = [
                w[0].min(x),
                y,
                w[2].max(x + out.len() as i32),
                (y + STRIP_ROWS).min(w[3].max(y + 1)),
            ];
            let mut p = self.painter(&mut scratch.painter);
            let part = self.part(b, by, &mut p);
            scratch.painter = Some(p);
            if scratch.parts.len() >= STRIPS_MAX {
                scratch.parts.remove(0);
            }
            scratch.parts.push((self.id, by, b, part));
        }
        if let Some((_, _, b, part)) = scratch.parts.iter().find(|p| found(p)) {
            let w = (b[2] - b[0]) as usize;
            let from = (y - b[1]) as usize * w + (x - b[0]) as usize;
            out.copy_from_slice(&part[from..from + out.len()]);
        }
    }
}

impl Shade for Copied {
    fn copies(&self) -> Option<Copies> {
        let looks = self.list.batches.iter().flat_map(|b| &b.looks);
        if looks.into_iter().any(|l| l.blend != Blend::Normal) {
            return None;
        }
        let cells = self
            .tile
            .cells(self.view.map(f64::from), DIRECT_CELLS_MAX + 1);
        if cells.len() as i64 > DIRECT_CELLS_MAX {
            return None;
        }
        // Patterns filled with patterns multiply. Through the strips below
        // each of them is painted once.
        let (work, nested) = self.list.work();
        let work = work.saturating_mul(cells.len() as u64);
        if nested && work > NESTED_ITEMS_MAX {
            return None;
        }
        let ink = inked(&self.list, [i32::MIN, i32::MIN, i32::MAX, i32::MAX]);
        Some(Copies {
            list: self.list.clone(),
            work,
            at: cells
                .into_iter()
                .map(|[i, j]| self.tile.offset(i, j))
                .collect(),
            bounds: ink.map(f64::from),
        })
    }

    fn row(&self, x: i32, y: i32, _: &[f32], out: &mut [Px], scratch: &mut ShadeScratch) {
        let v = self.view;
        let whole = scratch.shift.map(f64::round);
        let near = |k: usize| (scratch.shift[k] - whole[k]).abs() < 1e-3;
        if self.tile.fine > 0 && !(near(0) && near(1)) {
            self.moved_row([x, y], out, scratch);
            return;
        }
        let x = x - whole[0] as i32;
        let y = y - whole[1] as i32;
        if hollow(v) || y < v[1] || y >= v[3] {
            return;
        }
        let k = ((y - v[1]) / STRIP_ROWS) as usize;
        let mut paint = || {
            let mut p = self.painter(&mut scratch.painter);
            let s = self.strip(k, &mut p);
            scratch.painter = Some(p);
            s
        };
        let strip = if self.kept {
            self.strips[k].get_or_init(paint)
        } else {
            let at = (self.id, k);
            if scratch.strips.iter().all(|s| s.0 != at) {
                let s = paint();
                if scratch.strips.len() >= STRIPS_MAX {
                    scratch.strips.remove(0);
                }
                scratch.strips.push((at, s));
            }
            let Some(s) = scratch.strips.iter().find(|s| s.0 == at) else {
                return;
            };
            &s.1
        };
        let w = (v[2] - v[0]) as usize;
        let row = &strip[((y - v[1]) % STRIP_ROWS) as usize * w..][..w];
        for (i, o) in out.iter_mut().enumerate() {
            let at = x + i as i32 - v[0];
            if at >= 0 && at < w as i32 {
                *o = row[at as usize];
            }
        }
    }
}
