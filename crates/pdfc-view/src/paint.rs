//! Paints the display list into one band of the page.
use crate::blend::{self, Source, blended, knocked};
use crate::color::Rgb;
use crate::edges::{Edge, FLATNESS, Kept, Lines, SHARED_VERBS_MIN, Sink, Speck, Traced, stroke};
use crate::glyphs;
use crate::list::{
    BAND_ROWS, Batch, Blend, Box4, Clip, ClipNode, ClipShape, Geom, Glyph, Group, Item, List, Look,
    Paint, Px, Shade, ShadeScratch, Shape, SoftMask, hollow, meet, outward,
};
use crate::path::{Matrix, Verb};
use crate::quick::QuickMap;
use crate::raster::{Piece, Raster, Row, overlap};
use crate::sync::Instant;
use std::collections::VecDeque;

use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};

/// Clip and mask planes kept for the band being painted.
const PLANES_MAX: usize = 32;
/// Shapes with a shorter side, in pixels, are not worth a closer look.
const MEETING_SIDE_MIN: i32 = 8;
/// Rows painted thinly in a band before what rounding takes is kept: up to
/// there it does not show.
const COATS_ROUNDED_MAX: u32 = 1024;
/// Spans of a row that wait, and how long what is left of one must be to
/// wait on.
const WAITING_MAX: usize = 8;
const WAITING_MIN: i32 = 64;
/// Boxes of a band remembered as painted.
const COVERED_MAX: usize = 1 << 12;
/// Entries of buffers kept from page to page.
const KEPT_PIXELS_MAX: usize = 1 << 17;
/// Glyph masks a thread remembers.
const MASKS_MAX: usize = 1 << 14;
/// Clear layer buffers a thread keeps.
const POOL_MAX: usize = 16;

/// Items whose small shapes are worked out together.
pub(crate) const SMALL_ITEMS: usize = 256;
/// Sides, in pixels, and operators of shapes that count as small.
const SMALL_SIDE_MAX: i32 = 3;
const SMALL_VERBS_MAX: usize = 32;

/// The pixels small shapes cover, for a run of items.
#[derive(Default)]
pub(crate) struct Small {
    specks: Vec<Speck>,
    /// For each item where its specks end, and whether they are all of it.
    ends: Vec<u32>,
    ready: Vec<bool>,
}

impl Small {
    fn of(&self, i: usize) -> Option<&[Speck]> {
        // A painter that looks at samples works nothing out.
        let to = *self.ends.get(i)? as usize;
        let from = i.checked_sub(1).map_or(0, |i| self.ends[i]) as usize;
        self.ready[i].then(|| &self.specks[from..to])
    }
}

/// One transparency layer of a band.
///
/// The page itself, as long as nothing on it needs its alpha, is painted
/// straight into the bytes of the result: `direct` holds them, and `buf`
/// nothing.
pub(crate) struct Layer<'o> {
    bounds: Box4,
    direct: Option<&'o mut [u8]>,
    buf: Vec<Px>,
    // What was under a group that is not isolated, and the group's own
    // alpha, which `buf` then does not hold.
    back: Option<Vec<Px>>,
    alpha: Vec<f32>,
    // The union of the shapes, for a group inside a knockout group.
    shape: Vec<f32>,
    knockout: bool,
    // How the group is painted when it ends; `None` for one that is not
    // worth a layer: its items went to the layer below.
    look: Option<(Look, Clip)>,
    // On paper: for each row, pixels that are to get one color. It waits
    // here, because what comes next often hides most of it.
    pending: Vec<Waiting>,
    // Rows painted so far.
    coats: u32,
    // The pixels are samples of larger ones.
    samples: bool,
    // It ends up in others by a blend mode that half a shape and half of its
    // color are not the same to.
    bent: bool,
    /// How many of them let much of what lies below through.
    thin: u32,
    // What rounding took from each byte of paper, in parts of 256. Where
    // coats lie on coats by the thousand, it adds up.
    lost: Vec<i8>,
    // On paper: what was painted and may be white.
    covered: Vec<Box4>,
    // Where the pixels of paper go that has an alpha now.
    under: Option<&'o mut [u8]>,
    // Outside of this box `buf` is as it was when the layer began: clear, or
    // for a group that is not isolated what was under it.
    touched: Box4,
}

// The box around two, either of which may be hollow.
fn around(a: Box4, b: Box4) -> Box4 {
    if hollow(a) {
        b
    } else if hollow(b) {
        a
    } else {
        [
            a[0].min(b[0]),
            a[1].min(b[1]),
            a[2].max(b[2]),
            a[3].max(b[3]),
        ]
    }
}

/// From one column to another, in one color.
type Span = (i32, i32, Rgb);

/// Spans of a row that do not meet and are not written yet, as others may
/// hide them.
#[derive(Clone, Copy, Default)]
struct Waiting {
    spans: [Span; WAITING_MAX],
    count: usize,
}

impl<'o> Layer<'o> {
    /// White paper to paint on.
    pub(crate) fn paper(bounds: Box4, out: &'o mut [u8], samples: bool) -> Self {
        out.fill(255);
        Self {
            direct: Some(out),
            samples,
            ..Self::over(bounds, Vec::new())
        }
    }

    const fn over(bounds: Box4, buf: Vec<Px>) -> Self {
        Self {
            bounds,
            direct: None,
            buf,
            back: None,
            alpha: Vec::new(),
            shape: Vec::new(),
            knockout: false,
            look: None,
            pending: Vec::new(),
            coats: 0,
            samples: false,
            bent: false,
            thin: 0,
            lost: Vec::new(),
            covered: Vec::new(),
            under: None,
            touched: [0; 4],
        }
    }

    /// Remembers that pixels of a box inside this layer may change.
    fn touch(&mut self, b: Box4) {
        self.touched = around(self.touched, b);
    }

    fn pixels(&self) -> usize {
        self.width() * (self.bounds[3] - self.bounds[1]).max(0) as usize
    }

    /// Turns paper into a layer with an alpha. What is still white counts
    /// as not painted.
    fn lift(&mut self) {
        self.settle();
        let Some(out) = self.direct.take() else {
            return;
        };
        self.touched = self.bounds;
        self.buf.extend(out.chunks_exact(3).map(|p| {
            if p == [255; 3] {
                [0.0; 4]
            } else {
                let v = |i: usize| f32::from(p[i]) * (1.0 / 255.0);
                [v(0), v(1), v(2), 1.0]
            }
        }));
        let (w, b) = (self.width(), self.bounds);
        for c in std::mem::take(&mut self.covered) {
            for y in c[1]..c[3] {
                let at = (y - b[1]) as usize * w;
                for p in &mut self.buf[at + (c[0] - b[0]) as usize..at + (c[2] - b[0]) as usize] {
                    if p[3] == 0.0 {
                        *p = [1.0; 4];
                    }
                }
            }
        }
        self.under = Some(out);
    }

    // Remembers that pixels which may be white were painted.
    fn painted(&mut self, y: i32, x0: i32, x1: i32) {
        if let Some(c) = self.covered.last_mut()
            && c[0] == x0
            && c[2] == x1
            && c[3] == y
        {
            c[3] += 1;
        } else if self.covered.len() < COVERED_MAX {
            self.covered.push([x0, y, x1, y + 1]);
        }
    }

    /// Writes the pixels out, unless they are there already.
    pub(crate) fn finish(&mut self) {
        self.settle();
        if let Some(out) = self.under.take() {
            finish(self, out);
        }
        if self.samples && !self.lost.is_empty() {
            let row = self.width() * 3;
            let lost = std::mem::take(&mut self.lost);
            if let Some(out) = self.direct.as_deref_mut() {
                let rows = out.chunks_exact_mut(row).zip(lost.chunks_exact(row));
                for (y, (d, l)) in rows.enumerate() {
                    blend::settle_samples(d, l, self.bounds[1] as u32 + y as u32);
                }
            }
        }
    }

    // Mixes one color into paper from pixel `at` on, by coverage.
    fn coat(&mut self, at: usize, cov: &[f32], color: Rgb, alpha: f32) {
        self.coats = self.coats.wrapping_add(1);
        let Some(out) = self.direct.as_deref_mut() else {
            return;
        };
        let bytes = at * 3..(at + cov.len()) * 3;
        if self.lost.is_empty() && self.thin > COATS_ROUNDED_MAX {
            self.lost.resize(out.len(), 0);
        }
        if let Some(lost) = self.lost.get_mut(bytes.clone()) {
            blend::exact_rgb(&mut out[bytes], lost, cov, color, alpha);
        } else {
            let thin = blend::solid_rgb(
                &mut out[bytes],
                cov,
                color,
                alpha,
                (self.coats, self.samples),
            );
            self.thin += u32::from(thin);
        }
    }

    // Gives pixels of paper from `at` on one color.
    fn fill(&mut self, at: usize, n: usize, color: Rgb) {
        let bytes = at * 3..(at + n) * 3;
        if let Some(lost) = self.lost.get_mut(bytes.clone()) {
            lost.fill(0);
        }
        if let Some(out) = self.direct.as_deref_mut() {
            blend::fill_rgb(
                &mut out[bytes],
                color.map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8),
            );
        }
    }

    // Gives pixels of a row one color.
    fn cover(&mut self, y: i32, x0: i32, x1: i32, color: Rgb) {
        if x0 >= x1 {
            return;
        }
        if self.direct.is_some() && is_white(color) {
            self.painted(y, x0, x1);
        }
        let row = (y - self.bounds[1]) as usize;
        if self.pending.len() <= row {
            self.pending.resize(row + 1, Waiting::default());
        }
        let mut waiting = self.pending[row];
        let mut i = 0;
        while i < waiting.count {
            let (a, b, c) = waiting.spans[i];
            if b <= x0 || a >= x1 {
                i += 1;
                continue;
            }
            // What the new color does not hide.
            waiting.count -= 1;
            waiting.spans[i] = waiting.spans[waiting.count];
            for (a, b) in [(a, b.min(x0)), (a.max(x1), b)] {
                if b - a < WAITING_MIN {
                    self.write(y, a, b, c);
                } else {
                    // Outside of the new one, so it may be looked at again.
                    self.wait(y, &mut waiting, (a, b, c));
                }
            }
        }
        self.wait(y, &mut waiting, (x0, x1, color));
        self.pending[row] = waiting;
    }

    // Puts a span with the others of its row that wait. When there are too
    // many the narrowest is written.
    fn wait(&mut self, y: i32, waiting: &mut Waiting, mut span: Span) {
        if let Some(s) = waiting.spans.get_mut(waiting.count) {
            *s = span;
            waiting.count += 1;
            return;
        }
        for s in &mut waiting.spans {
            if s.1 - s.0 < span.1 - span.0 {
                std::mem::swap(s, &mut span);
            }
        }
        self.write(y, span.0, span.1, span.2);
    }

    fn write(&mut self, y: i32, x0: i32, x1: i32, color: Rgb) {
        if x0 >= x1 {
            return;
        }
        let at = self.at(x0, y);
        if self.direct.is_some() {
            self.fill(at, (x1 - x0) as usize, color);
        } else {
            self.buf[at..at + (x1 - x0) as usize].fill([color[0], color[1], color[2], 1.0]);
        }
    }

    fn settle_row(&mut self, y: i32) {
        let row = (y - self.bounds[1]) as usize;
        if let Some(waiting) = self.pending.get_mut(row).map(std::mem::take) {
            for (a, b, c) in &waiting.spans[..waiting.count] {
                self.write(y, *a, *b, *c);
            }
        }
    }

    fn settle(&mut self) {
        if !self.pending.is_empty() {
            for y in self.bounds[1]..self.bounds[1] + self.pending.len() as i32 {
                self.settle_row(y);
            }
            self.pending.clear();
        }
    }

    const fn is_paper(&self) -> bool {
        self.direct.is_some()
    }

    fn width(&self) -> usize {
        (self.bounds[2] - self.bounds[0]) as usize
    }
    // The start of a row's pixels from column `x` on.
    fn at(&self, x: i32, y: i32) -> usize {
        (y - self.bounds[1]) as usize * self.width() + (x - self.bounds[0]) as usize
    }
    fn simple(&self) -> bool {
        self.back.is_none() && !self.knockout && self.shape.is_empty()
    }
}

/// Coverage of a band's pixels by a clip or a soft mask.
struct Plane {
    bounds: Box4,
    cover: Cover,
    outside: f32,
}

enum Cover {
    /// A share of every pixel.
    Shares(Vec<f32>),
    /// Rows of pixels that are wholly inside, and where each row of them
    /// ends.
    Spans(Vec<[i32; 2]>, Vec<u32>),
}

impl Plane {
    // The spans of a row, if there are spans at all.
    fn spans(&self, y: i32) -> &[[i32; 2]] {
        let Cover::Spans(spans, ends) = &self.cover else {
            return &[];
        };
        let Ok(i) = usize::try_from(y - self.bounds[1]) else {
            return &[];
        };
        let from = if i == 0 {
            0
        } else {
            ends.get(i - 1).copied().unwrap_or(0)
        };
        let to = ends.get(i).copied().unwrap_or(from);
        &spans[from as usize..to as usize]
    }

    fn apply(&self, y: i32, x0: i32, cov: &mut [f32]) {
        let b = self.bounds;
        if y < b[1] || y >= b[3] || b[0] >= b[2] {
            scale(cov, self.outside);
            return;
        }
        let end = x0 + cov.len() as i32;
        let data = match &self.cover {
            Cover::Shares(data) => data,
            Cover::Spans(..) => {
                let mut at = x0;
                for s in self.spans(y) {
                    let (a, z) = (s[0].clamp(at, end), s[1].clamp(at, end));
                    cov[(at - x0) as usize..(a - x0) as usize].fill(0.0);
                    at = z.max(at);
                }
                cov[(at - x0) as usize..].fill(0.0);
                return;
            }
        };
        let w = (b[2] - b[0]) as usize;
        let row = &data[(y - b[1]) as usize * w..][..w];
        let left = (b[0] - x0).clamp(0, cov.len() as i32) as usize;
        let right = (b[2].min(end) - x0).clamp(left as i32, cov.len() as i32) as usize;
        scale(&mut cov[..left], self.outside);
        scale(&mut cov[right..], self.outside);
        if right > left {
            let from = (x0 + left as i32 - b[0]) as usize;
            for (c, p) in cov[left..right].iter_mut().zip(&row[from..]) {
                *c *= p;
            }
        }
    }
}

// What two rows of spans have in common, both from left to right.
fn common(a: &[[i32; 2]], b: &[[i32; 2]], out: &mut Vec<[i32; 2]>) {
    let (mut i, mut j) = (0, 0);
    while let (Some(p), Some(q)) = (a.get(i), b.get(j)) {
        let r = [p[0].max(q[0]), p[1].min(q[1])];
        if r[0] < r[1] {
            out.push(r);
        }
        if p[1] < q[1] {
            i += 1;
        } else {
            j += 1;
        }
    }
}

// A rectangle on whole pixels, unless it is too thin for that.
fn firm(r: [f64; 4]) -> [f64; 4] {
    if (r[2] - r[0]).abs() < 2.0 || (r[3] - r[1]).abs() < 2.0 {
        r
    } else {
        r.map(|v| (v - 1e-9).round())
    }
}

fn scale(v: &mut [f32], k: f32) {
    if k == 0.0 {
        v.fill(0.0);
    } else if k != 1.0 {
        for v in v {
            *v *= k;
        }
    }
}

/// What limits the coverage of an item, for one band.
struct Limits {
    rect: [f64; 4],
    planes: [Option<Arc<Plane>>; 2],
}

impl Limits {
    /// Whether nothing in a box is cut.
    fn none(&self, b: Box4) -> bool {
        let r = &self.rect;
        self.planes.iter().all(Option::is_none)
            && r[0] <= f64::from(b[0])
            && r[1] <= f64::from(b[1])
            && r[2] >= f64::from(b[2])
            && r[3] >= f64::from(b[3])
    }

    /// What stays whole of the only run of a row that is.
    fn inside(&self, r: &Row<'_>) -> Option<[u32; 2]> {
        let [[a, b]] = *r.full else {
            return None;
        };
        let c = &self.rect;
        if self.planes.iter().any(Option::is_some) || overlap(r.y, c[1], c[3]) < 1.0 {
            return None;
        }
        let [a, b] = [a, b].map(|v| i64::from(v) + i64::from(r.x0));
        let (a, b) = (a.max(c[0].ceil() as i64), b.min(c[2].floor() as i64));
        let from = i64::from(r.x0);
        (a < b).then(|| [(a - from) as u32, (b - from) as u32])
    }

    #[inline]
    fn apply(&self, y: i32, x0: i32, cov: &mut [f32]) {
        let r = &self.rect;
        let ky = overlap(y, r[1], r[3]);
        if ky < 1.0 {
            scale(cov, ky);
        }
        let x1 = x0 + cov.len() as i32;
        if r[0] > f64::from(x0) {
            let n = (r[0].floor().min(f64::from(x1)) as i32 - x0) as usize;
            cov[..n].fill(0.0);
            if let Some(c) = cov.get_mut(n) {
                *c *= overlap(x0 + n as i32, r[0], r[2]);
            }
        }
        if r[2] < f64::from(x1) {
            let n = (r[2].ceil().max(f64::from(x0)) as i32 - x0) as usize;
            cov[n..].fill(0.0);
            if n > 0 && r[2].floor() >= r[0] {
                cov[n - 1] *= overlap(x0 + n as i32 - 1, r[0].min(r[2].floor()), r[2]);
            }
        }
        for p in self.planes.iter().flatten() {
            p.apply(y, x0, cov);
        }
    }
}

/// The state of one painting thread.
pub(crate) struct Painter {
    raster: Raster,
    edges: Vec<Edge>,
    specks: Vec<Speck>,
    lines: Lines,
    // The pieces of the stroke these belong to.
    pieces: u32,
    cov: Vec<f32>,
    bytes: Vec<f32>,
    common: Vec<[i32; 2]>,
    met: Meetings,
    marks: Marks,
    // Samples along each side of the pixels that are mended.
    mended: i32,
    // Shapes so far whose samples were covered or not by turns.
    turn: u32,
    // When to stop, and what was done since the last look at the clock.
    limit: Option<Instant>,
    work: usize,
    // With more pixels at edges than this, a band is given up.
    enough: u64,
    row: Vec<Px>,
    pool: Vec<Vec<Px>>,
    planes: QuickMap<(u64, [u64; 2]), Arc<Plane>>,
    plane_order: VecDeque<(u64, [u64; 2])>,
    // The document's masks, and those this thread has used.
    book: Arc<glyphs::Book>,
    masks: QuickMap<glyphs::Key, Arc<glyphs::Mask>>,
    pen: glyphs::Pen,
    scratch: ShadeScratch,
    shift: [f64; 2],
    region: Box4,
}

fn moved(b: Box4, shift: [f64; 2]) -> Box4 {
    if shift == [0.0; 2] {
        return b;
    }
    let f = |v: i32, d: f64| (f64::from(v) + d).clamp(-1e9, 1e9);
    [
        f(b[0], shift[0]).floor() as i32,
        f(b[1], shift[1]).floor() as i32,
        f(b[2], shift[0]).ceil() as i32,
        f(b[3], shift[1]).ceil() as i32,
    ]
}

/// Coverage of a row of a glyph.
enum Inked<'a> {
    /// From 0 to 255, each pixel three times over. There may be more pixels
    /// than fit in the row, but nothing is covered of those.
    Bytes {
        y: i32,
        x0: i32,
        cov: &'a [u8],
    },
    Row(Row<'a>),
}

/// Pixels of a band where the edges of several shapes meet: the shares they
/// cover do not tell how much of it is hidden.
#[derive(Default)]
struct Meetings {
    region: Box4,
    // Pixels at the edge of a shape so far.
    edge: Vec<bool>,
    count: u64,
}

impl Meetings {
    fn enter(&mut self, region: Box4) {
        self.region = region;
        self.edge.clear();
    }

    fn row(&mut self, r: &Row<'_>) {
        let b = self.region;
        let w = (b[2] - b[0]).max(0) as usize;
        if self.edge.is_empty() {
            self.edge.resize(w * (b[3] - b[1]).max(0) as usize, false);
        }
        let at = (r.y - b[1]) as usize * w + (r.x0 - b[0]) as usize;
        let mut count = 0u32;
        let mut from = 0;
        let end = [r.cov.len() as u32; 2];
        for f in r.full.iter().chain([&end]) {
            for (c, m) in r.cov[from..f[0] as usize]
                .iter()
                .zip(&mut self.edge[at + from..])
            {
                let part = *c > 0.15 && *c < 0.85;
                count += u32::from(part && *m);
                *m |= part;
            }
            from = f[1] as usize;
        }
        self.count += u64::from(count);
    }
}

/// Which pixels of a band a shape covers only in part (1), and which of them
/// more than one shape does (2).
#[derive(Default)]
struct Marks {
    region: Box4,
    // Empty as long as there is none.
    shapes: Vec<u8>,
}

impl Marks {
    fn at(&mut self, x: i32, y: i32) -> usize {
        let b = self.region;
        let w = (b[2] - b[0]).max(0) as usize;
        if self.shapes.is_empty() {
            self.shapes.resize(w * (b[3] - b[1]).max(0) as usize, 0);
        }
        (y - b[1]) as usize * w + (x - b[0]) as usize
    }

    fn row(&mut self, r: &Row<'_>) {
        if r.full == [[0, r.cov.len() as u32]] {
            return;
        }
        let at = self.at(r.x0, r.y);
        let mut from = 0;
        let end = [r.cov.len() as u32; 2];
        for f in r.full.iter().chain([&end]) {
            let cov = &r.cov[from..f[0] as usize];
            for (c, m) in cov.iter().zip(&mut self.shapes[at + from..]) {
                let part = u8::from(*c > 0.02) & u8::from(*c < 0.98);
                *m |= part | (*m & part) << 1;
            }
            from = f[1] as usize;
        }
    }

    // What many shapes that are hardly there leave in a pixel together.
    fn drop(&mut self, x: i32, y: i32, share: f32) {
        if share > 0.02 {
            let at = self.at(x, y);
            self.shapes[at] |= 2;
        }
    }
}

impl Default for Painter {
    fn default() -> Self {
        Self {
            enough: u64::MAX,
            limit: None,
            work: 0,
            met: Meetings::default(),
            marks: Marks::default(),
            mended: 0,
            turn: 0,
            raster: Raster::default(),
            edges: Vec::new(),
            specks: Vec::new(),
            lines: Lines::default(),
            pieces: 0,
            cov: Vec::new(),
            bytes: Vec::new(),
            common: Vec::new(),
            row: Vec::new(),
            pool: Vec::new(),
            planes: QuickMap::default(),
            plane_order: VecDeque::new(),
            book: Arc::default(),
            masks: QuickMap::default(),
            pen: glyphs::Pen::default(),
            scratch: ShadeScratch::default(),
            shift: [0.0; 2],
            region: [0; 4],
        }
    }
}

impl Painter {
    /// A painter that shares a document's glyphs.
    pub(crate) fn with(book: Arc<glyphs::Book>) -> Self {
        Self {
            book,
            ..Self::default()
        }
    }

    /// Makes it one for the cells of patterns. When it asks only whether the middle of
    /// a pixel is inside a shape, it asks that of thin ones too: they go on
    /// in the next cell, and parts of a pixel do not add up.
    pub(crate) const fn sampling(&mut self, on: bool) {
        self.raster.sampled = on;
        self.raster.always = on;
    }

    /// Gets it ready for another page: it gives up after `enough` pixels at
    /// edges or when the time is up. `sampled` asks only whether the middle
    /// of a pixel is inside a shape.
    pub(crate) fn begin(&mut self, enough: u64, limit: Option<Instant>, sampled: bool) {
        self.enough = enough.max(1);
        self.limit = limit;
        self.raster.limit = limit;
        self.raster.sampled = sampled;
        self.raster.always = false;
        self.mended = 0;
        self.work = 0;
        self.met.count = 0;
        self.shift = [0.0; 2];
    }

    // Whether anyone asks how often edges meet.
    const fn counts_meetings(&self) -> bool {
        self.enough < u64::MAX / 4
    }

    /// It is to draw only some pixels again, with `fine` by `fine` samples.
    pub(crate) const fn mend(&mut self, fine: u32) {
        self.mended = fine as i32;
    }

    /// Whether it asks only what the middle of each pixel is in.
    pub(crate) const fn is_sampling(&self) -> bool {
        self.raster.sampled
    }

    /// Whether it stopped because its time was up.
    pub(crate) const fn is_late(&self) -> bool {
        self.limit.is_some() && self.enough == 0
    }

    /// Lets go of what belongs to a page, and of large buffers.
    pub(crate) fn rest(&mut self) {
        self.planes.clear();
        self.plane_order.clear();
        self.pool.retain(|b| b.capacity() <= KEPT_PIXELS_MAX);
        self.edges.clear();
        self.edges.shrink_to(KEPT_PIXELS_MAX);
        self.specks.clear();
        self.specks.shrink_to(KEPT_PIXELS_MAX);
        self.lines.rest(KEPT_PIXELS_MAX);
        self.raster.rest(KEPT_PIXELS_MAX);
    }

    pub(crate) const fn sample(&mut self, on: bool) {
        self.raster.sampled = on;
    }

    /// Which pixels several shapes cover in part, for the band that is
    /// painted: those that have the second bit.
    pub(crate) const fn marks(&mut self) -> &mut Vec<u8> {
        &mut self.marks.shapes
    }

    /// Pixels at the edges of several shapes since the last question.
    pub(crate) fn partly(&mut self) -> u64 {
        std::mem::take(&mut self.met.count)
    }

    /// A transparent layer. Its buffer may be longer than it needs.
    pub(crate) fn layer<'o>(&mut self, bounds: Box4) -> Layer<'o> {
        let n = if hollow(bounds) {
            0
        } else {
            (bounds[2] - bounds[0]) as usize * (bounds[3] - bounds[1]) as usize
        };
        // Buffers in the pool are clear from end to end.
        let mut buf = self.pool.pop().unwrap_or_default();
        if buf.len() < n {
            buf.resize(n, [0.0; 4]);
        }
        Layer::over(bounds, buf)
    }

    pub(crate) fn recycle(&mut self, mut l: Layer<'_>) {
        // Paper has no buffer of its own.
        if self.pool.len() < POOL_MAX && !l.buf.is_empty() {
            let t = meet(l.touched, l.bounds);
            if !hollow(t) {
                for y in t[1]..t[3] {
                    let at = l.at(t[0], y);
                    l.buf[at..at + (t[2] - t[0]) as usize].fill([0.0; 4]);
                }
            }
            debug_assert!(
                l.buf.iter().all(|p| *p == [0.0; 4]),
                "a layer was painted outside of its box"
            );
            self.pool.push(l.buf);
        }
    }

    /// Starts painting another band: what was kept for the last one goes.
    pub(crate) fn enter(&mut self, region: Box4) {
        self.planes.clear();
        self.plane_order.clear();
        self.region = region;
        self.met.enter(region);
        self.marks.region = region;
        self.marks.shapes.clear();
    }

    // Whether the time is up. What is small is not worth a look at the clock
    // each time.
    fn late(&mut self, item: &Item) -> bool {
        let Some(limit) = self.limit else {
            return false;
        };
        let b = item.bounds;
        let parts = match &item.shape {
            Shape::Push(_) | Shape::Pop => 64,
            Shape::Glyphs { range, .. } | Shape::Dots(range) => (range[1] - range[0]) as usize >> 4,
            _ => 0,
        };
        self.work += 1 + ((b[2] - b[0]).max(0) as usize >> 6) + parts;
        if self.work > 256 {
            self.work = 0;
            if Instant::now() > limit {
                self.enough = 0;
                self.met.count = 1;
                return true;
            }
        }
        false
    }

    /// Paints the items of a batch, given by index, onto the layers.
    pub(crate) fn batch(
        &mut self,
        batch: &Batch,
        which: &[u32],
        small: &[OnceLock<Small>],
        layers: &mut Vec<Layer<'_>>,
    ) {
        for &i in which {
            let i = i as usize;
            let item = &batch.items[i];
            if self.met.count > self.enough || self.late(item) {
                if self.raster.sampled || self.enough > 0 {
                    // Nobody will look at it.
                    break;
                }
                if !matches!(item.shape, Shape::Push(_) | Shape::Pop) {
                    continue;
                }
            }
            let specks = small.get(i / SMALL_ITEMS).and_then(|s| {
                let s = s.get_or_init(|| self.small(batch, i / SMALL_ITEMS));
                s.of(i % SMALL_ITEMS)
            });
            self.item(batch, item, specks, layers);
        }
        if let Some(l) = layers.last_mut() {
            l.settle();
        }
    }

    /// Paints copies of a list onto a transparent canvas.
    pub(crate) fn canvas(&mut self, b: Box4, list: &List, at: &[[f64; 2]]) -> Vec<Px> {
        self.enter(b);
        let shift = std::mem::take(&mut self.shift);
        let mut layers = vec![self.layer(b)];
        for s in at {
            self.shift = *s;
            self.list(list, &mut layers);
            while layers.len() > 1 {
                self.pop(&mut layers);
            }
        }
        self.shift = shift;
        layers.pop().map_or_else(Vec::new, |mut l| {
            l.settle();
            l.buf.truncate(l.pixels());
            l.buf
        })
    }

    fn list(&mut self, list: &List, layers: &mut Vec<Layer<'_>>) {
        for b in &list.batches {
            for item in &b.items {
                // Groups still end where they should.
                if (self.enough == 0 || self.late(item))
                    && !matches!(item.shape, Shape::Push(_) | Shape::Pop)
                {
                    continue;
                }
                self.item(b, item, None, layers);
            }
        }
    }

    /// Works out which pixels small shapes cover, for a run of items. This
    /// takes longer than painting them, and unlike that it can be done in
    /// any order.
    pub(crate) fn small(&mut self, batch: &Batch, run: usize) -> Small {
        let mut small = Small::default();
        if self.raster.sampled {
            return small;
        }
        let mut sink = Sink::new([0.0; 4]);
        sink.edges = std::mem::take(&mut self.edges);
        sink.small = true;
        sink.flatness = self.flatness();
        let items = batch.items.iter().skip(run * SMALL_ITEMS).take(SMALL_ITEMS);
        for item in items {
            let from = sink.specks.len();
            let b = item.bounds;
            let mut ready = false;
            if b[2] - b[0] <= SMALL_SIDE_MAX
                && b[3] - b[1] <= SMALL_SIDE_MAX
                && let Shape::Fill { geom, even_odd, .. } = &item.shape
            {
                let verbs = batch.verbs_of(geom);
                let parts = verbs.iter().filter(|v| **v == Verb::Move).count();
                if verbs.len() <= SMALL_VERBS_MAX && parts == 1 {
                    let m = &batch.matrices[geom.matrix as usize];
                    sink.start(margin(b));
                    sink.fill(verbs, batch.pts_of(geom), m, *even_odd);
                    ready = sink.edges.is_empty();
                }
            }
            if !ready {
                sink.edges.clear();
                sink.specks.truncate(from);
            }
            small.ready.push(ready);
            small.ends.push(sink.specks.len() as u32);
        }
        small.specks = std::mem::take(&mut sink.specks);
        self.edges = sink.edges;
        small
    }

    // Paints single pixels onto paper.
    fn drops(&mut self, layer: &mut Layer<'_>, specks: &[Speck], b: Box4, c: Rgb, limits: &Limits) {
        let free = limits.none(b);
        let shift = self.shift.map(|v| v.round() as i32);
        let drops = blend::Drops::new(c);
        let counts = self.counts_meetings();
        for d in specks {
            let (x, y) = (d.x + shift[0], d.y + shift[1]);
            if x >= b[0] && x < b[2] && y >= b[1] && y < b[3] {
                let mut cov = [d.share.clamp(0.0, 1.0)];
                if !free {
                    limits.apply(y, x, &mut cov);
                    if cov[0] <= 0.0 {
                        continue;
                    }
                }
                if counts {
                    self.marks.drop(x, y, cov[0]);
                }
                let at = layer.at(x, y);
                layer.coats = layer.coats.wrapping_add(1);
                layer.thin += 1;
                let coat = layer.coats;
                let bytes = at * 3..at * 3 + 3;
                if let Some(lost) = layer.lost.get_mut(bytes.clone())
                    && let Some(out) = layer.direct.as_deref_mut()
                {
                    drops.exact(&mut out[bytes], lost, cov[0]);
                } else if let Some(out) = layer.direct.as_deref_mut() {
                    drops.on(&mut out[bytes], cov[0], coat);
                }
            }
        }
    }

    // `specks` are the pixels of an item that is small, if they are known.
    fn item(
        &mut self,
        batch: &Batch,
        item: &Item,
        specks: Option<&[Speck]>,
        layers: &mut Vec<Layer<'_>>,
    ) {
        if layers.len() == 1
            && layers[0].is_paper()
            && match &item.shape {
                Shape::Push(g) => {
                    !g.isolated && g.sees_backdrop
                        || batch.looks[item.look as usize].blend != Blend::Normal
                }
                Shape::Pop | Shape::Copies(_) => false,
                _ => !blend::keeps_on_white(batch.looks[item.look as usize].blend),
            }
        {
            layers[0].lift();
        }
        match &item.shape {
            Shape::Push(g) => {
                let look = &batch.looks[item.look as usize];
                let clip = &batch.clips[look.clip as usize];
                self.push(g, (look, clip), item.bounds, layers);
                return;
            }
            Shape::Pop => {
                self.pop(layers);
                return;
            }
            _ => {}
        }
        let Some(top) = layers.last() else {
            return;
        };
        let b = meet(moved(item.bounds, self.shift), top.bounds);
        if hollow(b) {
            return;
        }
        let look = &batch.looks[item.look as usize];
        if let Shape::Copies(c) = &item.shape {
            let keep = self.shift;
            for at in &c.at {
                let s = [keep[0] + at[0], keep[1] + at[1]];
                let r = [
                    c.bounds[0] + s[0],
                    c.bounds[1] + s[1],
                    c.bounds[2] + s[0],
                    c.bounds[3] + s[1],
                ];
                if !hollow(outward(r, b)) {
                    self.shift = s;
                    self.list(&c.list, layers);
                }
            }
            self.shift = keep;
            return;
        }
        let limits = self.limits(&batch.clips[look.clip as usize], look.mask.as_ref(), b);
        let Some(layer) = layers.last_mut() else {
            return;
        };
        layer.touch(b);
        if self.solid(batch, item, look, &limits, b, layer) {
            return;
        }
        layer.settle();
        let mut row = std::mem::take(&mut self.row);
        let mut scratch = std::mem::take(&mut self.scratch);
        scratch.shift = self.shift;
        scratch.wanted = b;
        scratch.mended = self.mended;
        scratch.middles.1.clear();
        let ink = match &item.shape {
            Shape::Stroke { style, .. } => batch.pens[*style as usize].ink,
            _ => 1.0,
        };
        // Most of what most pages hold: plain text on paper.
        if let (Shape::Glyphs { range, matrix }, Paint::Solid(c)) = (&item.shape, &look.paint)
            && look.alpha >= 1.0
            && look.blend == Blend::Normal
            && layer.is_paper()
            && limits.none(b)
        {
            let m = batch.matrices[*matrix as usize];
            let glyphs = &batch.glyphs[range[0] as usize..range[1] as usize];
            let ink = blend::Ink::new(*c);
            let bounds = layer.bounds;
            let w = layer.width();
            if let Some(out) = layer.direct.as_deref_mut() {
                self.text(glyphs, &m, b, &mut |r| {
                    let (y, x0) = match &r {
                        Inked::Bytes { y, x0, .. } => (*y, *x0),
                        Inked::Row(r) => (r.y, r.x0),
                    };
                    let at = (y - bounds[1]) as usize * w + (x0 - bounds[0]) as usize;
                    match r {
                        Inked::Bytes { cov, .. } => {
                            // What is beyond the last row stays as it is too.
                            let end = (at * 3 + cov.len()).min(out.len());
                            ink.triples(&mut out[at * 3..end], cov);
                        }
                        Inked::Row(r) => {
                            blend::solid_rgb(
                                &mut out[at * 3..(at + r.cov.len()) * 3],
                                r.cov,
                                *c,
                                1.0,
                                (0, false),
                            );
                        }
                    }
                });
            }
            self.row = row;
            self.scratch = scratch;
            return;
        }
        let specks = match &item.shape {
            Shape::Dots(r) => Some(&batch.dots[r[0] as usize..r[1] as usize]),
            _ => specks,
        };
        if let (Some(specks), Paint::Solid(c)) = (specks, &look.paint)
            && look.alpha >= 1.0
            && look.blend == Blend::Normal
            && layer.is_paper()
        {
            self.drops(layer, specks, b, *c, &limits);
            self.row = row;
            self.scratch = scratch;
            return;
        }
        let free = ink >= 1.0 && limits.none(b);
        // Letters hardly ever touch.
        let counts = !self.raster.sampled
            && self.counts_meetings()
            && !matches!(item.shape, Shape::Glyphs { .. });
        let mut marks = std::mem::take(&mut self.marks);
        // For some blend modes the mean of samples is only right when each of
        // them has a thin shape or not, as many as it covers. Not in the
        // cells of patterns, which would repeat what is had there.
        let bends = layer.bent || look.blend.bends();
        let choose = self.raster.sampled && !self.raster.always && bends;
        self.turn = self.turn.wrapping_add(u32::from(choose));
        let turn = self.turn;
        let mut chances = 0;
        let mut emit = |r: Row<'_>| {
            if !free {
                let run = limits.inside(&r).filter(|_| ink >= 1.0);
                limits.apply(r.y, r.x0, r.cov);
                scale(r.cov, ink);
                if choose {
                    chances += blend::all_or_none(r.cov, [r.x0, r.y], turn);
                }
                let r = Row {
                    y: r.y,
                    x0: r.x0,
                    cov: r.cov,
                    full: run.as_slice(),
                };
                if counts {
                    marks.row(&r);
                }
                lay(layer, r, look, &mut row, &mut scratch);
                return;
            }
            if counts {
                marks.row(&r);
            }
            if choose {
                chances += blend::all_or_none(r.cov, [r.x0, r.y], turn);
            }
            lay(layer, r, look, &mut row, &mut scratch);
        };
        match &item.shape {
            Shape::All => self.rows(b, limits_box(b), &mut emit),
            Shape::Rect(r) => {
                let s = self.shift;
                let r = [r[0] + s[0], r[1] + s[1], r[2] + s[0], r[3] + s[1]];
                let r = if self.raster.sampled { firm(r) } else { r };
                self.rows(b, r, &mut emit);
            }
            Shape::Fill { .. } | Shape::Stroke { .. } => {
                let even_odd = self.outline(batch, item, b);
                // Thin lines may lie on themselves without filling a pixel, which
                // only the slower way sees.
                self.raster.plain = matches!(item.shape, Shape::Fill { .. })
                    || self.pieces == 1 && !self.raster.sampled;
                let (edges, specks) = (
                    std::mem::take(&mut self.edges),
                    std::mem::take(&mut self.specks),
                );
                // The edges of what is hardly larger than a pixel do not
                // meet others to speak of.
                let size = item.bounds;
                if self.raster.sampled
                    || !self.counts_meetings()
                    || (size[2] - size[0]).min(size[3] - size[1]) < MEETING_SIDE_MIN
                {
                    self.raster.fill(&edges, &specks, even_odd, b, &mut emit);
                } else {
                    let mut met = std::mem::take(&mut self.met);
                    self.raster.fill(&edges, &specks, even_odd, b, |r| {
                        met.row(&r);
                        emit(r);
                    });
                    self.met = met;
                }
                self.raster.plain = false;
                self.edges = edges;
                self.specks = specks;
            }
            Shape::Glyphs { range, matrix } => {
                let m = batch.matrices[*matrix as usize];
                let glyphs = &batch.glyphs[range[0] as usize..range[1] as usize];
                let mut cov = std::mem::take(&mut self.bytes);
                self.text(glyphs, &m, b, &mut |r| match r {
                    Inked::Bytes { y, x0, cov: bytes } => {
                        cov.clear();
                        let n = (bytes.len() / 3).min((b[2] - x0) as usize);
                        let each = bytes.chunks_exact(3).take(n);
                        cov.extend(each.map(|b| f32::from(b[0]) * (1.0 / 255.0)));
                        emit(Row {
                            y,
                            x0,
                            cov: &mut cov,
                            full: &[],
                        });
                    }
                    Inked::Row(r) => emit(r),
                });
                self.bytes = cov;
            }
            Shape::Dots(range) => {
                let shift = self.shift.map(|v| v.round() as i32);
                for d in &batch.dots[range[0] as usize..range[1] as usize] {
                    let (x, y) = (d.x + shift[0], d.y + shift[1]);
                    if x >= b[0] && x < b[2] && y >= b[1] && y < b[3] {
                        emit(Row {
                            y,
                            x0: x,
                            cov: &mut [d.share.min(1.0)],
                            full: &[],
                        });
                    }
                }
            }
            Shape::Push(_) | Shape::Pop | Shape::Copies(_) => {}
        }
        self.marks = marks;
        self.met.count += chances;
        self.row = row;
        self.scratch = scratch;
    }

    // Rows of an upright rectangle.
    fn rows(&mut self, b: Box4, r: [f64; 4], emit: &mut impl FnMut(Row<'_>)) {
        let r = [
            r[0].min(r[2]),
            r[1].min(r[3]),
            r[0].max(r[2]),
            r[1].max(r[3]),
        ];
        let b = meet(b, outward(r, b));
        if hollow(b) {
            return;
        }
        let w = (b[2] - b[0]) as usize;
        let (first, last) = (overlap(b[0], r[0], r[2]), overlap(b[2] - 1, r[0], r[2]));
        for y in b[1]..b[3] {
            let ky = overlap(y, r[1], r[3]);
            if ky <= 0.0 {
                continue;
            }
            self.cov.clear();
            self.cov.resize(w, ky);
            self.cov[0] = ky * first;
            if w > 1 {
                self.cov[w - 1] = ky * last;
            }
            // All of the row, but for the ends where they are cut.
            let full = [
                u32::from(self.cov[0] < 1.0),
                w as u32 - u32::from(w > 1 && self.cov[w - 1] < 1.0),
            ];
            emit(Row {
                y,
                x0: b[0],
                cov: &mut self.cov,
                full: if ky >= 1.0 && full[1] > full[0] {
                    std::slice::from_ref(&full)
                } else {
                    &[]
                },
            });
        }
    }

    // Rows of a filled or stroked path. Its edges are kept when other bands
    // need them too.
    // Collects the edges of a shape that matter for the band, in `edges` and
    // `specks`. What several bands need is worked out once.
    fn gather(
        &mut self,
        kept: &OnceLock<Traced>,
        geom: &Geom,
        verbs: &[Verb],
        bounds: Box4,
        b: Box4,
        trace: impl Fn(&mut Sink, &Geom, [f64; 2]),
    ) {
        self.edges.clear();
        self.specks.clear();
        self.pieces = 0;
        let r = self.region;
        let one = r[1].div_euclid(BAND_ROWS) == (r[3] - 1).div_euclid(BAND_ROWS);
        if self.shift == [0.0; 2]
            && one
            && (bounds[1] < r[1] || bounds[3] > r[3])
            && verbs.len() > SHARED_VERBS_MIN
        {
            let all = kept.get_or_init(|| Traced::new(geom, verbs));
            let part = |(g, k): &'_ (Geom, OnceLock<Kept>)| {
                k.get_or_init(|| {
                    let mut s = Sink::new(margin(bounds));
                    trace(&mut s, g, [0.0; 2]);
                    let mut kept =
                        Kept::new(s.edges, s.specks, [bounds[1], bounds[3]], verbs.len());
                    kept.pieces = s.pieces;
                    kept
                });
            };
            // Those nobody works on first, then wait for the others.
            while let Some(p) = all.parts.get(all.next.fetch_add(1, Ordering::Relaxed)) {
                part(p);
            }
            for p in &all.parts {
                part(p);
                if let Some(k) = p.1.get() {
                    let (e, s) = k.of([r[1], r[3]]);
                    self.pieces = self.pieces.saturating_add(k.pieces);
                    self.edges.extend_from_slice(e);
                    self.specks.extend_from_slice(s);
                }
            }
            return;
        }
        let mut s = Sink::new(margin(b));
        s.edges = std::mem::take(&mut self.edges);
        s.specks = std::mem::take(&mut self.specks);
        s.lines = std::mem::take(&mut self.lines);
        trace(&mut s, geom, self.shift);
        self.edges = s.edges;
        self.specks = s.specks;
        self.lines = s.lines;
        self.pieces = s.pieces;
    }

    // Collects the edges of a filled or stroked item; whether what they
    // enclose counts by twos.
    fn outline(&mut self, batch: &Batch, item: &Item, b: Box4) -> bool {
        let flatness = self.flatness();
        match &item.shape {
            Shape::Fill {
                geom,
                even_odd,
                edges,
            } => {
                let m = batch.matrices[geom.matrix as usize];
                self.gather(
                    edges,
                    geom,
                    batch.verbs_of(geom),
                    item.bounds,
                    b,
                    |sink, geom, shift| {
                        let m = m.then(&Matrix::translate(shift[0], shift[1]));
                        sink.small = true;
                        sink.flatness = flatness;
                        sink.fill(batch.verbs_of(geom), batch.pts_of(geom), &m, *even_odd);
                    },
                );
                *even_odd
            }
            Shape::Stroke { geom, style, edges } => {
                let pen = &batch.pens[*style as usize];
                self.gather(
                    edges,
                    geom,
                    batch.verbs_of(geom),
                    item.bounds,
                    b,
                    |sink, geom, shift| {
                        sink.flatness = flatness;
                        pen_edges(batch, geom, &pen.style, sink, shift);
                    },
                );
                false
            }
            _ => false,
        }
    }

    /// Works out the edges of an item once for all bands.
    pub(crate) fn outline_whole(&mut self, batch: &Batch, i: u32) {
        let item = &batch.items[i as usize];
        let b = item.bounds;
        let y = b[1].div_euclid(BAND_ROWS) * BAND_ROWS;
        self.region = [b[0], y, b[2], y + BAND_ROWS];
        self.outline(batch, item, meet(b, self.region));
    }

    const fn flatness(&self) -> f64 {
        if self.raster.sampled {
            // What curves lose to their segments has the same sign wherever
            // they bend alike, so more samples would not make up for it.
            FLATNESS / 4.0
        } else {
            FLATNESS
        }
    }

    // Paints an item of one color that hides what is under it, where pixels
    // are wholly inside or not at all. `false` when it is not that simple.
    fn solid(
        &mut self,
        batch: &Batch,
        item: &Item,
        look: &Look,
        limits: &Limits,
        b: Box4,
        layer: &mut Layer<'_>,
    ) -> bool {
        let Paint::Solid(c) = &look.paint else {
            return false;
        };
        let ink = match &item.shape {
            Shape::Stroke { style, .. } => batch.pens[*style as usize].ink,
            _ => 1.0,
        };
        let plane = match &limits.planes {
            [None, None] => None,
            [Some(p), None] if matches!(p.cover, Cover::Spans(..)) => Some(p.clone()),
            _ => return false,
        };
        if !self.raster.sampled
            || !(layer.is_paper() || layer.simple())
            || look.alpha < 1.0
            || look.blend != Blend::Normal
            || ink < 1.0
        {
            return false;
        }
        let color = c.map(|v| v.clamp(0.0, 1.0));
        let whole = |r: [f64; 4]| r.iter().all(|v| *v == v.round() || v.abs() > 1e8);
        if !whole(limits.rect) {
            return false;
        }
        let mut b = meet(b, outward(limits.rect, b));
        let filled = match &item.shape {
            Shape::All => true,
            Shape::Rect(r) => {
                let s = self.shift;
                let r = firm([r[0] + s[0], r[1] + s[1], r[2] + s[0], r[3] + s[1]]);
                if !whole(r) {
                    return false;
                }
                let r = [
                    r[0].min(r[2]),
                    r[1].min(r[3]),
                    r[0].max(r[2]),
                    r[1].max(r[3]),
                ];
                b = meet(b, outward(r, b));
                true
            }
            Shape::Fill { .. } | Shape::Stroke { .. } => false,
            _ => return false,
        };
        if hollow(b) {
            return true;
        }
        if filled {
            for y in b[1]..b[3] {
                match &plane {
                    None => layer.cover(y, b[0], b[2], color),
                    Some(p) => {
                        for s in p.spans(y) {
                            layer.cover(y, s[0].max(b[0]), s[1].min(b[2]), color);
                        }
                    }
                }
            }
            return true;
        }
        let even_odd = self.outline(batch, item, b);
        let (edges, specks) = (
            std::mem::take(&mut self.edges),
            std::mem::take(&mut self.specks),
        );
        let mut both = std::mem::take(&mut self.common);
        self.raster
            .trace(&edges, &specks, even_odd, b, |p| match p {
                Piece::Spans(y, s) => {
                    let s = match &plane {
                        None => s,
                        Some(p) => {
                            both.clear();
                            common(s, p.spans(y), &mut both);
                            &both
                        }
                    };
                    for s in s {
                        layer.cover(y, s[0], s[1], color);
                    }
                }
                Piece::Row(r) => {
                    limits.apply(r.y, r.x0, r.cov);
                    layer.settle_row(r.y);
                    let at = layer.at(r.x0, r.y);
                    if layer.direct.is_some() {
                        layer.coat(at, r.cov, *c, 1.0);
                    } else {
                        blend::solid(&mut layer.buf[at..at + r.cov.len()], r.cov, *c, 1.0);
                    }
                }
            });
        self.common = both;
        self.edges = edges;
        self.specks = specks;
        true
    }

    fn text(&mut self, glyphs: &[Glyph], m: &Matrix, b: Box4, emit: &mut impl FnMut(Inked<'_>)) {
        let (size, _) = m.scales();
        let key = [0, 1, 2, 3].map(|i| (m.0[i] as f32).to_bits());
        let steps = glyphs::steps(size, m);
        for g in glyphs {
            let (x, y) = (g.x + self.shift[0], g.y + self.shift[1]);
            if !(x + y).is_finite() || x.abs() > 1e8 || y.abs() > 1e8 {
                continue;
            }
            if size > glyphs::SIZE_MAX {
                let m = Matrix([m.0[0], m.0[1], m.0[2], m.0[3], x, y]);
                let g_box = meet(outward(m.bounds(g.outline.bounds()), b), b);
                if hollow(g_box) {
                    continue;
                }
                let mut s = Sink::new(margin(g_box));
                s.edges = std::mem::take(&mut self.edges);
                s.edges.clear();
                s.fill(&g.outline.verbs, &g.outline.pts, &m, false);
                self.raster
                    .fill(&s.edges, &[], false, g_box, |r| emit(Inked::Row(r)));
                self.edges = s.edges;
                continue;
            }
            // Snap to the nearest step.
            let snap = |v: f64| {
                let v = (v * steps).round();
                let whole = (v / steps).floor();
                (whole as i32, (v - whole * steps) as u8)
            };
            let ((ix, sx), (iy, sy)) = (snap(x), snap(y));
            let k = (Arc::as_ptr(&g.outline) as usize, key, sx, sy);
            let mask = match self.masks.get(&k) {
                Some(g) => g,
                None => {
                    let m = Matrix([
                        m.0[0],
                        m.0[1],
                        m.0[2],
                        m.0[3],
                        f64::from(sx) / steps,
                        f64::from(sy) / steps,
                    ]);
                    let g = self.book.mask(k, &g.outline, &m, &mut self.pen);
                    if self.masks.len() >= MASKS_MAX {
                        self.masks.clear();
                    }
                    self.masks.entry(k).or_insert(g)
                }
            };
            if mask.w == 0 {
                continue;
            }
            let (x0, y0) = (mask.x0 + ix, mask.y0 + iy);
            let g_box = meet([x0, y0, x0 + mask.w as i32, y0 + mask.h as i32], b);
            if hollow(g_box) {
                continue;
            }
            let (from, to) = if g_box[0] == x0 && g_box[2] == x0 + mask.w as i32 {
                (0, mask.pitch)
            } else {
                ((g_box[0] - x0) as usize * 3, (g_box[2] - x0) as usize * 3)
            };
            let rows = (g_box[1] - y0) as usize..(g_box[3] - y0) as usize;
            for (y, row) in (g_box[1]..).zip(
                mask.cov
                    .chunks_exact(mask.pitch)
                    .take(rows.end)
                    .skip(rows.start),
            ) {
                emit(Inked::Bytes {
                    y,
                    x0: g_box[0],
                    cov: &row[from..to],
                });
            }
        }
    }

    // ------------------------------------------------- clips and masks

    fn limits(&mut self, clip: &Clip, mask: Option<&Arc<SoftMask>>, b: Box4) -> Limits {
        let s = self.shift;
        let r = clip.rect;
        Limits {
            rect: {
                let r = [r[0] + s[0], r[1] + s[1], r[2] + s[0], r[3] + s[1]];
                if self.raster.sampled { firm(r) } else { r }
            },
            planes: [
                clip.chain.as_ref().map(|c| self.clip_plane(c, b)),
                mask.map(|m| self.mask_plane(m, b)),
            ],
        }
    }

    fn key(&self, id: u64) -> (u64, [u64; 2]) {
        (id, [self.shift[0].to_bits(), self.shift[1].to_bits()])
    }

    fn keep(&mut self, key: (u64, [u64; 2]), p: Arc<Plane>) {
        if self.planes.insert(key, p).is_none() {
            self.plane_order.push_back(key);
        }
        while self.planes.len() > PLANES_MAX {
            let Some(old) = self.plane_order.pop_front() else {
                break;
            };
            self.planes.remove(&old);
        }
    }

    fn clip_plane(&mut self, node: &Arc<ClipNode>, _b: Box4) -> Arc<Plane> {
        let key = self.key(node.id);
        if let Some(p) = self.planes.get(&key) {
            return p.clone();
        }
        // Down to the nearest ancestor that is known, then back up.
        let mut todo: Vec<&Arc<ClipNode>> = vec![node];
        let mut plane: Option<Arc<Plane>> = None;
        let mut cur = node.parent.as_ref();
        while let Some(n) = cur {
            if let Some(p) = self.planes.get(&self.key(n.id)) {
                plane = Some(p.clone());
                break;
            }
            todo.push(n);
            cur = n.parent.as_ref();
        }
        for n in todo.into_iter().rev() {
            let p = Arc::new(self.clip_shape(n, plane.as_deref()));
            self.keep(self.key(n.id), p.clone());
            plane = Some(p);
        }
        plane.unwrap_or_else(|| {
            Arc::new(Plane {
                bounds: [0; 4],
                cover: Cover::Shares(Vec::new()),
                outside: 1.0,
            })
        })
    }

    fn clip_shape(&mut self, node: &ClipNode, parent: Option<&Plane>) -> Plane {
        let region = parent.map_or(self.region, |p| p.bounds);
        let s = self.shift;
        let to = Matrix::translate(s[0], s[1]);
        let bounds = match &node.shape.0 {
            ClipShape::Path { path, matrix, .. } => matrix.then(&to).bounds(path.bounds()),
            ClipShape::Glyphs(g) => {
                let mut b = crate::path::EMPTY;
                for (p, m) in g {
                    let r = m.then(&to).bounds(p.bounds());
                    b = [
                        b[0].min(r[0]),
                        b[1].min(r[1]),
                        b[2].max(r[2]),
                        b[3].max(r[3]),
                    ];
                }
                b
            }
        };
        let b = meet(outward(bounds, region), region);
        if hollow(b) {
            return Plane {
                bounds: [0; 4],
                cover: Cover::Shares(Vec::new()),
                outside: 0.0,
            };
        }
        let flatness = self.flatness();
        let even_odd = match &node.shape.0 {
            ClipShape::Path {
                path,
                matrix,
                even_odd,
            } => {
                let geom = Geom {
                    verbs: [0, path.verbs.len() as u32],
                    pts: [0, path.pts.len() as u32],
                    matrix: 0,
                };
                self.gather(
                    &node.shape.1,
                    &geom,
                    &path.verbs,
                    region_of(bounds),
                    b,
                    |sink, g, shift| {
                        sink.flatness = flatness;
                        let m = matrix.then(&Matrix::translate(shift[0], shift[1]));
                        let part = |r: [u32; 2]| r[0] as usize..r[1] as usize;
                        sink.fill(
                            &path.verbs[part(g.verbs)],
                            &path.pts[part(g.pts)],
                            &m,
                            *even_odd,
                        );
                    },
                );
                *even_odd
            }
            ClipShape::Glyphs(g) => {
                let mut sink = Sink::new(margin(b));
                sink.edges = std::mem::take(&mut self.edges);
                sink.edges.clear();
                self.specks.clear();
                for (p, m) in g {
                    sink.fill(&p.verbs, &p.pts, &m.then(&to), false);
                }
                self.edges = sink.edges;
                false
            }
        };
        let w = (b[2] - b[0]) as usize;
        let rows = (b[3] - b[1]) as usize;
        let edges = std::mem::take(&mut self.edges);
        // Spans as long as there is nothing else.
        let within = |p: &Plane| matches!(p.cover, Cover::Spans(..));
        if self.raster.sampled && parent.is_none_or(within) {
            let (mut spans, mut ends) = (Vec::with_capacity(rows), Vec::with_capacity(rows));
            let mut only = true;
            self.raster.trace(&edges, &[], even_odd, b, |p| match p {
                Piece::Spans(y, s) => {
                    ends.resize((y - b[1]) as usize, spans.len() as u32);
                    match parent {
                        Some(p) => common(s, p.spans(y), &mut spans),
                        None => spans.extend_from_slice(s),
                    }
                    ends.push(spans.len() as u32);
                }
                Piece::Row(_) => only = false,
            });
            if only {
                ends.resize(rows, spans.len() as u32);
                self.edges = edges;
                return Plane {
                    bounds: b,
                    cover: Cover::Spans(spans, ends),
                    outside: 0.0,
                };
            }
        }
        let mut data = vec![0.0; w * rows];
        let mut met = std::mem::take(&mut self.met);
        let sampled = self.raster.sampled || !self.counts_meetings();
        self.raster.fill(&edges, &[], even_odd, b, |r| {
            if !sampled {
                met.row(&r);
            }
            if let Some(p) = parent {
                p.apply(r.y, r.x0, r.cov);
            }
            let at = (r.y - b[1]) as usize * w + (r.x0 - b[0]) as usize;
            data[at..at + r.cov.len()].copy_from_slice(r.cov);
        });
        self.met = met;
        self.edges = edges;
        Plane {
            bounds: b,
            cover: Cover::Shares(data),
            outside: 0.0,
        }
    }

    fn mask_plane(&mut self, mask: &Arc<SoftMask>, b: Box4) -> Arc<Plane> {
        let key = self.key(mask.id);
        // Only as large as what asks for it. When something larger asks for
        // the same mask, more probably will.
        let mut bounds = meet(b, self.region);
        if let Some(p) = self.planes.get(&key) {
            if meet(p.bounds, bounds) == bounds {
                return p.clone();
            }
            bounds = self.region;
        }
        let mut layers = vec![self.layer(bounds)];
        self.list(&mask.list, &mut layers);
        while layers.len() > 1 {
            self.pop(&mut layers);
        }
        let look = |v: f32| match &mask.transfer {
            Some(t) => {
                let x = v.clamp(0.0, 1.0) * 256.0;
                let i = (x as usize).min(255);
                t[i] + (t[i + 1] - t[i]) * (x - i as f32)
            }
            None => v.clamp(0.0, 1.0),
        };
        let lum = |c: [f32; 3]| 0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2];
        let mut data = Vec::new();
        if let Some(mut l) = layers.pop() {
            l.settle();
            data.extend(l.buf[..l.pixels()].iter().map(|p| {
                look(if mask.luminosity {
                    let k = 1.0 - p[3];
                    lum([0, 1, 2].map(|i| p[i] + mask.backdrop[i] * k))
                } else {
                    p[3]
                })
            }));
            self.recycle(l);
        }
        let outside = look(if mask.luminosity {
            lum(mask.backdrop)
        } else {
            0.0
        });
        let p = Arc::new(Plane {
            bounds,
            cover: Cover::Shares(data),
            outside,
        });
        self.keep(key, p.clone());
        p
    }

    // ---------------------------------------------------------- groups

    fn push(
        &mut self,
        g: &Group,
        (look, clip): (&Look, &Clip),
        bounds: Box4,
        layers: &mut Vec<Layer<'_>>,
    ) {
        let Some(top) = layers.last_mut() else {
            return;
        };
        top.settle();
        let b = meet(moved(bounds, self.shift), top.bounds);
        let b = if hollow(b) { [0; 4] } else { b };
        let shape = top.knockout || !top.shape.is_empty();
        let bent = top.bent || look.blend.bends();
        let mut l = self.layer(b);
        l.look = Some((look.clone(), clip.clone()));
        l.knockout = g.knockout;
        l.bent = bent;
        if shape {
            l.shape.resize(l.pixels(), 0.0);
        }
        if !g.isolated
            && g.sees_backdrop
            && let Some(top) = layers.last()
            && !hollow(b)
        {
            let w = l.width();
            // Under an element of a knockout group lies what the group
            // started with.
            let under = match (&top.back, top.knockout) {
                (Some(back), true) => Some(back),
                (None, true) => None,
                _ => Some(&top.buf),
            };
            if let Some(under) = under {
                for y in b[1]..b[3] {
                    let from = top.at(b[0], y);
                    l.buf[(y - b[1]) as usize * w..][..w].copy_from_slice(&under[from..from + w]);
                }
            }
            l.back = Some(l.buf[..l.pixels()].to_vec());
            l.alpha.resize(l.pixels(), 0.0);
        }
        layers.push(l);
    }

    /// Ends the topmost group.
    pub(crate) fn pop(&mut self, layers: &mut Vec<Layer<'_>>) {
        if layers.len() < 2 {
            return;
        }
        let Some(mut l) = layers.pop() else {
            return;
        };
        l.settle();
        let (Some((look, clip)), Some(parent)) = (&l.look, layers.last_mut()) else {
            return;
        };
        // Where nothing was painted there is nothing to add.
        let b = meet(l.touched, l.bounds);
        if hollow(b) {
            self.close(l);
            return;
        }
        parent.settle();
        parent.touch(b);
        let limits = self.limits(clip, look.mask.as_ref(), b);
        let w = (b[2] - b[0]) as usize;
        let free = limits.none(b);
        let mut taken: Vec<Px> = std::mem::take(&mut self.row);
        self.cov.clear();
        self.cov.resize(w, 1.0);
        for y in b[1]..b[3] {
            let at = l.at(b[0], y);
            if !free {
                self.cov.fill(1.0);
                limits.apply(y, b[0], &mut self.cov);
            }
            let mut src = &l.buf[at..at + w];
            if let Some(back) = &l.back {
                taken.clear();
                taken.extend_from_slice(src);
                // Take out of the result what the backdrop put in.
                for ((s, k), a) in taken.iter_mut().zip(&back[at..]).zip(&l.alpha[at..]) {
                    let (n, a0) = (s[3], k[3]);
                    for i in 0..3 {
                        let cn = if n > 0.0 { s[i] / n } else { 0.0 };
                        let c0 = if a0 > 0.0 { k[i] / a0 } else { 0.0 };
                        s[i] = (cn * a + (cn - c0) * a0 * (1.0 - a)).clamp(0.0, *a);
                    }
                    s[3] = *a;
                }
                src = &taken;
            }
            let to = parent.at(b[0], y);
            if let Some(out) = parent.direct.as_deref_mut() {
                let out = &mut out[to * 3..(to + w) * 3];
                if parent.samples {
                    parent.coats = parent.coats.wrapping_add(1);
                    blend::over_samples(out, &self.cov, src, look.alpha, parent.coats);
                } else {
                    blend::over_rgb(out, &self.cov, src, look.alpha);
                }
                continue;
            }
            if parent.simple() && look.blend == Blend::Normal {
                blend::over(&mut parent.buf[to..to + w], &self.cov, src, look.alpha);
                continue;
            }
            if parent.simple() {
                let dst = &mut parent.buf[to..to + w];
                if blend::blend_row(dst, &self.cov, src, look.alpha, look.blend) {
                    continue;
                }
            }
            for x in 0..w {
                let c = self.cov[x];
                let k = c * look.alpha;
                let s = Source {
                    px: src[x].map(|v| v * k),
                    shape: c * l.shape.get(at + x).copied().unwrap_or(src[x][3]),
                };
                put(parent, to + x, s, look.blend);
            }
        }
        self.row = taken;
        self.close(l);
    }

    // Keeps the buffer of a group that has ended.
    fn close(&mut self, mut l: Layer<'_>) {
        if l.back.is_some() {
            l.touched = l.bounds;
        }
        self.recycle(l);
    }
}

// The whole of a box as a rectangle.
// A box of pixels around one of numbers.
fn region_of(b: [f64; 4]) -> Box4 {
    let limit = [-(1 << 24), -(1 << 24), 1 << 24, 1 << 24];
    outward(b, limit)
}

fn limits_box(b: Box4) -> [f64; 4] {
    b.map(f64::from)
}

// A box for clipping edges: a pixel wider on every side.
fn margin(b: Box4) -> [f64; 4] {
    [
        f64::from(b[0]) - 1.0,
        f64::from(b[1]) - 1.0,
        f64::from(b[2]) + 1.0,
        f64::from(b[3]) + 1.0,
    ]
}

fn pen_edges(
    batch: &Batch,
    geom: &Geom,
    style: &crate::edges::StrokeStyle,
    sink: &mut Sink,
    shift: [f64; 2],
) {
    let m = batch.matrices[geom.matrix as usize].then(&Matrix::translate(shift[0], shift[1]));
    sink.small = true;
    stroke(sink, batch.verbs_of(geom), batch.pts_of(geom), &m, style);
}

/// The general way to put one pixel on a layer.
fn put(l: &mut Layer<'_>, i: usize, s: Source, mode: Blend) {
    if s.shape <= 0.0 && s.px[3] <= 0.0 {
        return;
    }
    if l.knockout {
        let back = l.back.as_ref().map_or([0.0; 4], |b| b[i]);
        l.buf[i] = knocked(l.buf[i], back, s, mode);
        if let Some(a) = l.alpha.get_mut(i) {
            *a = *a * (1.0 - s.shape) + s.px[3];
        }
    } else {
        l.buf[i] = blended(l.buf[i], s.px, mode);
        if let Some(a) = l.alpha.get_mut(i) {
            *a += s.px[3] - *a * s.px[3];
        }
    }
    if let Some(f) = l.shape.get_mut(i) {
        *f += s.shape - *f * s.shape;
    }
}

/// The colors of a row. Where pixels are only mended they keep the ones they
/// had, or beside others they would stand out.
fn shade(s: &dyn Shade, [x, y]: [i32; 2], cov: &[f32], out: &mut [Px], scratch: &mut ShadeScratch) {
    let k = scratch.mended;
    if k == 0 || !s.by_middles() {
        s.row(x, y, cov, out, scratch);
        return;
    }
    let y = y.div_euclid(k) * k + k / 2;
    // The rows of a pixel come one after another.
    let mut middles = std::mem::take(&mut scratch.middles);
    if middles.0 != y {
        middles.0 = y;
        middles.1.clear();
    }
    let mut i = 0;
    while i < out.len() {
        let pixel = (x + i as i32).div_euclid(k) * k;
        let end = ((pixel + k - x) as usize).min(out.len());
        if cov[i..end].iter().any(|c| *c > 0.0) {
            let n = (pixel / k).max(0) as usize;
            if middles.1.len() <= n {
                middles.1.resize(n + 1, None);
            }
            let color = middles.1[n].get_or_insert_with(|| {
                let mut color = [[0.0; 4]];
                s.row(pixel + k / 2, y, &[1.0], &mut color, scratch);
                color[0]
            });
            out[i..end].fill(*color);
        }
        i = end;
    }
    scratch.middles = middles;
}

/// Paints a row of coverage onto a layer.
const fn is_white(c: Rgb) -> bool {
    c[0] >= 1.0 && c[1] >= 1.0 && c[2] >= 1.0
}

#[allow(clippy::needless_pass_by_value)]
fn lay(l: &mut Layer<'_>, r: Row<'_>, look: &Look, row: &mut Vec<Px>, scratch: &mut ShadeScratch) {
    if look.blend != Blend::Normal && l.is_paper() {
        let at = l.at(r.x0, r.y);
        let n = r.cov.len();
        if let Paint::Shader(s) = &look.paint {
            row.clear();
            row.resize(n, [0.0; 4]);
            shade(s.as_ref(), [r.x0, r.y], r.cov, row, scratch);
        }
        if let Some(out) = l.direct.as_deref_mut() {
            let dst = &mut out[at * 3..(at + n) * 3];
            match &look.paint {
                Paint::Solid(c) => blend::tint_rgb(dst, r.cov, *c, look.alpha, look.blend),
                Paint::Shader(_) => blend::tint_with(dst, r.cov, row, look.alpha, look.blend),
            }
        }
        return;
    }
    if !r.full.is_empty()
        && look.alpha >= 1.0
        && let (Paint::Solid(c), true) = (&look.paint, l.is_paper())
    {
        let at = l.at(r.x0, r.y);
        let mut from = 0;
        let end = [r.cov.len() as u32; 2];
        for f in r.full.iter().chain([&end]) {
            let (a, b) = (f[0] as usize, f[1] as usize);
            if from < a {
                // Beside what is covered whole there are only ends.
                let thin = l.thin;
                l.coat(at + from, &r.cov[from..a], *c, 1.0);
                l.thin = thin;
            }
            l.fill(at + a, b - a, *c);
            from = b;
        }
        if is_white(*c) {
            l.painted(r.y, r.x0, r.x0 + r.cov.len() as i32);
        }
        return;
    }
    let all = r.full == [[0, r.cov.len() as u32]];
    if let [[a, b]] = *r.full
        && !all
        && look.alpha >= 1.0
        && matches!(look.paint, Paint::Shader(_))
        && l.direct.is_some()
    {
        // What is covered whole is often copied; only the ends are mixed.
        let (left, rest) = r.cov.split_at_mut(a as usize);
        let (inside, right) = rest.split_at_mut((b - a) as usize);
        let whole = [[0, b - a]];
        for (from, cov, full) in [
            (0, left, &[][..]),
            (a, inside, &whole[..]),
            (b, right, &[][..]),
        ] {
            if !cov.is_empty() {
                let part = Row {
                    y: r.y,
                    x0: r.x0 + from as i32,
                    cov,
                    full,
                };
                lay(l, part, look, row, scratch);
            }
        }
        return;
    }
    // Trim what is not covered.
    let (first, last) = if all {
        (0, r.cov.len() - 1)
    } else {
        let Some(first) = r.cov.iter().position(|c| *c > 0.0) else {
            return;
        };
        (first, r.cov.iter().rposition(|c| *c > 0.0).unwrap_or(first))
    };
    let cov = &r.cov[first..=last];
    let x0 = r.x0 + first as i32;
    let at = l.at(x0, r.y);
    let n = cov.len();
    if let (Paint::Shader(s), Some(out)) = (&look.paint, l.direct.as_deref_mut())
        && look.alpha >= 1.0
        && !(scratch.mended > 0 && s.by_middles())
    {
        let dst = &mut out[at * 3..(at + n) * 3];
        let whole = all || cov.iter().all(|c| *c >= 1.0);
        if whole && s.bytes(x0, r.y, dst, scratch) {
            l.painted(r.y, x0, x0 + n as i32);
            return;
        }
        let mut mask = std::mem::take(&mut scratch.mask);
        mask.clear();
        mask.resize(n, 0);
        let color = s.mask(x0, r.y, &mut mask, scratch);
        if let Some(c) = color {
            if !whole {
                for (m, c) in mask.iter_mut().zip(cov) {
                    *m = (f32::from(*m) * c + 0.5) as u8;
                }
            }
            blend::Ink::new(c).bytes(dst, &mask);
        }
        scratch.mask = mask;
        if color.is_some() {
            return;
        }
    }
    if let Paint::Shader(s) = &look.paint {
        row.clear();
        row.resize(n, [0.0; 4]);
        shade(s.as_ref(), [x0, r.y], cov, row, scratch);
    }
    if l.direct.is_some()
        && let Paint::Solid(c) = &look.paint
    {
        l.coat(at, cov, *c, look.alpha);
        if is_white(*c) && look.alpha >= 1.0 {
            l.painted(r.y, x0, x0 + n as i32);
        }
        return;
    }
    if let Some(out) = l.direct.as_deref_mut() {
        let out = &mut out[at * 3..(at + n) * 3];
        if l.samples {
            l.coats = l.coats.wrapping_add(1);
            blend::over_samples(out, cov, row, look.alpha, l.coats);
        } else {
            blend::over_rgb(out, cov, row, look.alpha);
        }
        return;
    }
    if l.simple() && look.blend == Blend::Normal {
        let dst = &mut l.buf[at..at + n];
        match &look.paint {
            Paint::Solid(c) => blend::solid(dst, cov, *c, look.alpha),
            Paint::Shader(_) => blend::over(dst, cov, row, look.alpha),
        }
        return;
    }
    if l.simple()
        && matches!(look.paint, Paint::Shader(_))
        && blend::blend_row(&mut l.buf[at..at + n], cov, row, look.alpha, look.blend)
    {
        return;
    }
    for (i, &c) in cov.iter().enumerate() {
        let k = c * look.alpha;
        let px = match &look.paint {
            Paint::Solid(s) => [s[0] * k, s[1] * k, s[2] * k, k],
            Paint::Shader(_) => row[i].map(|v| v * k),
        };
        put(l, at + i, Source { px, shape: c }, look.blend);
    }
}

/// Writes a finished layer as opaque pixels on white paper.
fn finish(l: &Layer<'_>, out: &mut [u8]) {
    for (p, o) in l.buf.iter().zip(out.chunks_exact_mut(3)) {
        let k = 1.0 - p[3];
        for i in 0..3 {
            o[i] = ((p[i] + k) * 255.0 + 0.5) as u8;
        }
    }
}
