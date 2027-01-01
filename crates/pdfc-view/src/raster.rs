//! Exact area coverage of polygons, one row of pixels at a time.
//!
//! Each row is cut at every vertex in it. Between two cuts the edges are
//! straight and, almost always, do not cross: sorted by x, they tell where
//! the winding number is not zero, and each border adds the exact area it
//! covers. Rows with hundreds of vertices are cut evenly instead, and rows
//! with thousands of edges are counted on a fine grid.
use crate::edges::{Edge, Speck};
use crate::sync::Instant;

/// With more edges than this the clock is looked at in every row.
const EDGES_TIMED_MIN: usize = 1 << 16;
/// Rows with more distinct vertices than this are cut evenly.
const CUTS_MAX: usize = 24;
/// Even cuts of a busy row.
const EVEN_CUTS: usize = 16;
/// Lines a row is counted on.
const GRID_CUTS: usize = 128;
/// Rows with more edges than this are counted on a grid.
const GRID_EDGES_MIN: usize = 1500;
/// Grid columns per pixel.
const GRID: usize = 1024;
/// Parts of a pixel whose columns are added up at once.
const LANES: usize = 32;
/// With this many edges in a row fewer lines have to do.
const GRID_EDGES_MANY: usize = 1 << 20;
/// Rows with up to this many edges may be simple.
const PLAIN_EDGES_MAX: usize = 128;
/// Slices are halved at crossings down to this height.
const SLICE_MIN: f32 = 1.0 / 16.0;

/// Coverage that shows, and how far from all of a pixel is all of it.
const LEAST: f32 = 0.000_5;
const SLACK: f32 = 0.002;

/// Rows of shapes up to this many pixels wide are looked at as a whole.
const NARROW: usize = 24;

/// What is narrower than this many pixels cannot be sampled well.
const THIN: f32 = 1.5;

/// Scratch space, reused between shapes.
#[derive(Default)]
pub(crate) struct Raster {
    acc: Vec<f32>,
    cov: Vec<f32>,
    order: Vec<u32>,
    starts: Vec<u32>,
    // Where the next edge of each row goes, while they are put in order.
    next: Vec<u32>,
    // Edges that cross the last slice, from left to right, and edges of this
    // row that have not been in one yet.
    live: Vec<Active>,
    pending: Vec<Active>,
    cuts: Vec<f32>,
    ended: Vec<Active>,
    spans: Vec<[i32; 2]>,
    flat: Vec<f32>,
    // Where the edges of a row are, the columns that hold something, and
    // those of them that hold all: from the first column of the shape.
    parts: Vec<[u32; 2]>,
    segments: Vec<[u32; 2]>,
    full: Vec<[u32; 2]>,
    // The last ones within a segment, from its start.
    inner: Vec<[u32; 2]>,
    slice: Vec<Cross>,
    // How the winding number changes at each column. 16 bits are quicker, and
    // enough for most rows.
    grid: Vec<i16>,
    wide: Vec<i32>,
    whole: Whole,
    partial: Vec<Active>,
    // How many of the columns of each pixel are inside, on all lines.
    counts: Vec<i32>,
    /// The shape hardly ever overlaps itself: try the quick way first.
    pub(crate) plain: bool,
    /// Ask only whether the middle of a pixel is inside.
    pub(crate) sampled: bool,
    /// Even where shapes are thin.
    pub(crate) always: bool,
    /// When to stop, even within a shape that has very many edges.
    pub(crate) limit: Option<Instant>,
    // Specks of the rows being filled.
    specks: Vec<f32>,
}

/// An edge that reaches the current row.
#[derive(Clone, Copy)]
struct Active {
    top: f32,
    bottom: f32,
    // Its x at its top, and how that grows with y.
    x: f32,
    slope: f32,
    dir: i32,
    // Where it was in the last slice: slices follow each other closely, so
    // their order hardly changes.
    key: f32,
}

impl Active {
    fn new(e: &Edge, fx: f32) -> Self {
        let down = e.y0 < e.y1;
        let (x0, y0, x1, y1) = if down {
            (e.x0, e.y0, e.x1, e.y1)
        } else {
            (e.x1, e.y1, e.x0, e.y0)
        };
        Self {
            top: y0,
            bottom: y1,
            x: x0 - fx,
            slope: (x1 - x0) / (y1 - y0),
            dir: if down { 1 } else { -1 },
            key: x0 - fx,
        }
    }
    #[inline]
    fn at(&self, y: f32) -> f32 {
        self.x + (y - self.top) * self.slope
    }
}

/// Edges that go through all of a row that is counted on a grid: their
/// columns there on the first line, and how much further they are on the next.
#[derive(Default)]
struct Whole {
    x: Vec<f32>,
    step: Vec<f32>,
    dir: Vec<i32>,
}

#[derive(Clone, Copy)]
struct Cross {
    top: f32,
    bottom: f32,
    dir: i32,
}

/// One row of coverage: `cov[i]` belongs to pixel `x0 + i`.
pub(crate) struct Row<'a> {
    pub(crate) y: i32,
    pub(crate) x0: i32,
    pub(crate) cov: &'a mut [f32],
    /// Runs of `cov` known to be all of their pixels, if any are.
    pub(crate) full: &'a [[u32; 2]],
}

/// What covers a row: some pixels wholly, or a share of each.
pub(crate) enum Piece<'a> {
    Spans(i32, &'a [[i32; 2]]),
    Row(Row<'a>),
}

// Adds to `acc` a border that goes from `a` to `b` over a height `h`:
// pixels to its right gain `h`, those it crosses their share.
#[inline]
pub(crate) fn border(acc: &mut [f32], a: f32, b: f32, h: f32) {
    let max = (acc.len() - 2) as f32;
    let l = a.min(b).clamp(0.0, max);
    let r = a.max(b).clamp(0.0, max);
    let li = l as usize;
    let ri = r as usize;
    if li == ri {
        let part = f32::midpoint(l, r) - li as f32;
        acc[li] += h * (1.0 - part);
        acc[li + 1] += h * part;
        return;
    }
    let d = h / (r - l);
    let t = (li + 1) as f32 - l;
    let mut prev = 0.5 * t * t * d;
    acc[li] += prev;
    let mut x = t + 0.5;
    for v in &mut acc[li + 1..ri] {
        let c = d * x;
        *v += c - prev;
        prev = c;
        x += 1.0;
    }
    let t = r - ri as f32;
    let c = h - 0.5 * t * t * d;
    acc[ri] += c - prev;
    acc[ri + 1] += h - c;
}

// Keeps coverage between nothing and all; whether there is any.
fn clamp(row: &mut [f32]) -> bool {
    let mut most = 0.0f32;
    for c in row {
        *c = c.max(0.0).min(1.0);
        most = most.max(*c);
    }
    most > LEAST
}

impl Raster {
    /// Lets go of buffers with more entries than `most`.
    pub(crate) fn rest(&mut self, most: usize) {
        self.live.clear();
        self.pending.clear();
        self.ended.clear();
        for v in [
            &mut self.acc,
            &mut self.cov,
            &mut self.cuts,
            &mut self.flat,
            &mut self.specks,
        ] {
            if v.capacity() > most {
                *v = Vec::new();
            }
        }
        for v in [&mut self.order, &mut self.starts, &mut self.next] {
            if v.capacity() > most {
                *v = Vec::new();
            }
        }
    }

    /// Gives the coverage of every row of `y0..y1` the edges touch, within
    /// the columns `x0..x1`.
    pub(crate) fn fill(
        &mut self,
        edges: &[Edge],
        specks: &[Speck],
        even_odd: bool,
        b: [i32; 4],
        mut emit: impl FnMut(Row<'_>),
    ) {
        let mut flat = std::mem::take(&mut self.flat);
        let w = (b[2] - b[0]).max(0) as usize;
        self.trace(edges, specks, even_odd, b, |p| match p {
            Piece::Row(r) => emit(r),
            Piece::Spans(y, spans) => {
                flat.clear();
                flat.resize(w, 0.0);
                for s in spans {
                    flat[(s[0] - b[0]) as usize..(s[1] - b[0]) as usize].fill(1.0);
                }
                emit(Row {
                    y,
                    x0: b[0],
                    cov: &mut flat,
                    full: &[],
                });
            }
        });
        self.flat = flat;
    }

    /// Like [`Self::fill`], but tells of what is wholly covered as spans.
    pub(crate) fn trace(
        &mut self,
        edges: &[Edge],
        specks: &[Speck],
        even_odd: bool,
        [x0, y0, x1, y1]: [i32; 4],
        mut emit: impl FnMut(Piece<'_>),
    ) {
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let w = (x1 - x0) as usize;
        let rows = (y1 - y0) as usize;
        if !specks.is_empty() {
            self.specks.clear();
            self.specks.resize(w * rows, 0.0);
            for s in specks {
                if s.x >= x0 && s.x < x1 && s.y >= y0 && s.y < y1 {
                    self.specks[(s.y - y0) as usize * w + (s.x - x0) as usize] += s.share;
                }
            }
        }
        if edges.is_empty() {
            if !specks.is_empty() {
                for (y, row) in (y0..).zip(self.specks.chunks_exact_mut(w)) {
                    if clamp(row) {
                        emit(Piece::Row(Row {
                            y,
                            x0,
                            cov: row,
                            full: &[],
                        }));
                    }
                }
            }
            return;
        }
        // Every row leaves nothing but zeros in `acc`.
        self.acc.resize(w + 2, 0.0);
        self.cov.resize(w, 0.0);
        // Edges ordered by the row they start in.
        let first_row = |e: &Edge| {
            let top = e.y0.min(e.y1) - y0 as f32;
            let bottom = e.y0.max(e.y1) - y0 as f32;
            if bottom <= 0.0 || top >= rows as f32 {
                None
            } else {
                Some((top.max(0.0) as usize).min(rows - 1))
            }
        };
        self.starts.clear();
        self.starts.resize(rows + 1, 0);
        for e in edges {
            if let Some(r) = first_row(e) {
                self.starts[r + 1] += 1;
            }
        }
        for r in 0..rows {
            self.starts[r + 1] += self.starts[r];
        }
        let total = self.starts[rows] as usize;
        if total == 0 && specks.is_empty() {
            return;
        }
        self.order.clear();
        self.order.resize(total, 0);
        {
            // Small shapes: a plain push in order, found by row again.
            if rows == 1 {
                let mut k = 0;
                for (i, e) in edges.iter().enumerate() {
                    if first_row(e).is_some() {
                        self.order[k] = i as u32;
                        k += 1;
                    }
                }
            } else {
                let at = &mut self.next;
                at.clear();
                at.extend_from_slice(&self.starts[..rows]);
                for (i, e) in edges.iter().enumerate() {
                    if let Some(r) = first_row(e) {
                        self.order[at[r] as usize] = i as u32;
                        at[r] += 1;
                    }
                }
            }
        }
        self.live.clear();
        self.pending.clear();
        let fx = x0 as f32;
        let limit = self.limit.filter(|_| total > EDGES_TIMED_MIN);
        let mut begun = limit.map(|_| Instant::now());
        for r in 0..rows {
            if let (Some(limit), Some(last)) = (limit, &mut begun) {
                // The next row will take as long as this one.
                let now = Instant::now();
                if now + (now - *last) > limit {
                    return;
                }
                *last = now;
            }
            let top = (y0 + r as i32) as f32;
            let bottom = top + 1.0;
            self.pending.extend(
                self.order[self.starts[r] as usize..self.starts[r + 1] as usize]
                    .iter()
                    .map(|i| Active::new(&edges[*i as usize], fx)),
            );
            if self.sampled && self.sample_row(even_odd, top + 0.5, x0) {
                let y = y0 + r as i32;
                if specks.is_empty() {
                    if !self.spans.is_empty() {
                        emit(Piece::Spans(y, &self.spans));
                    }
                } else {
                    self.cov.copy_from_slice(&self.specks[r * w..][..w]);
                    for s in &self.spans {
                        self.cov[(s[0] - x0) as usize..(s[1] - x0) as usize].fill(1.0);
                    }
                    if clamp(&mut self.cov) {
                        emit(Piece::Row(Row {
                            y,
                            x0,
                            cov: &mut self.cov,
                            full: &[],
                        }));
                    }
                }
                self.pending.retain(|e| e.bottom > bottom);
                continue;
            }
            let count = self.live.len() + self.pending.len();
            if count == 0 && specks.is_empty() {
                continue;
            }
            if self.plain && specks.is_empty() && count <= PLAIN_EDGES_MAX && self.plain_row(top) {
                self.show(y0 + r as i32, x0, &mut emit);
                self.pending.retain(|e| e.bottom > bottom);
                continue;
            }
            let grid = count >= GRID_EDGES_MIN;
            if w <= NARROW {
                self.parts.clear();
                self.parts.push([0, w as u32]);
            } else if specks.is_empty() {
                // Counted on a grid an edge may round into the next column.
                self.find_parts(top, if grid { 3 } else { 2 });
            }
            if grid {
                self.grid_row(even_odd, top);
            } else {
                self.row(even_odd, top);
            }
            if specks.is_empty() {
                self.add_up();
                self.show(y0 + r as i32, x0, &mut emit);
                self.live.retain(|e| e.bottom > bottom);
                self.pending.retain(|e| e.bottom > bottom);
                continue;
            }
            // From border areas to coverage.
            let mut sum = 0.0;
            for (c, a) in self.cov.iter_mut().zip(&mut self.acc) {
                sum += *a;
                *a = 0.0;
                *c = sum.clamp(0.0, 1.0);
            }
            self.acc[w] = 0.0;
            self.acc[w + 1] = 0.0;
            for (c, s) in self.cov.iter_mut().zip(&self.specks[r * w..]) {
                *c += s;
            }
            if clamp(&mut self.cov) {
                emit(Piece::Row(Row {
                    y: y0 + r as i32,
                    x0,
                    cov: &mut self.cov,
                    full: &[],
                }));
            }
            self.live.retain(|e| e.bottom > bottom);
            self.pending.retain(|e| e.bottom > bottom);
        }
    }

    // Finds the pixels of a row whose middle is inside. `false` when most of
    // what is inside is too thin for that.
    fn sample_row(&mut self, even_odd: bool, y: f32, x0: i32) -> bool {
        self.spans.clear();
        self.ended.clear();
        for e in self.live.iter().chain(&self.pending) {
            if e.bottom <= y {
                self.ended.push(*e);
            }
        }
        self.order(y);
        let (mut wind, mut from) = (0i32, 0usize);
        let (mut left, mut thin, mut thick) = (0.0, 0u32, 0u32);
        let w = self.cov.len();
        for e in &self.live {
            let before = inside(wind, even_odd);
            wind += e.dir;
            let after = inside(wind, even_odd);
            if before != after {
                // The first pixel whose middle is not to the left.
                let x = ((e.key + 0.5).max(0.0) as usize).min(w);
                if after {
                    from = x;
                    left = e.key;
                    continue;
                }
                if e.key - left < THIN {
                    thin += 1;
                } else {
                    thick += 1;
                }
                if x > from {
                    self.spans.push([x0 + from as i32, x0 + x as i32]);
                }
            }
        }
        if inside(wind, even_odd) && from < w {
            self.spans.push([x0 + from as i32, x0 + w as i32]);
        }
        if thin > thick && !self.always {
            // As it was: those that begin in this row wait again.
            let (ended, pending) = (&mut self.ended, &mut self.pending);
            pending.append(ended);
            self.live.retain(|e| {
                if e.top > y - 0.5 {
                    pending.push(*e);
                }
                e.top <= y - 0.5
            });
            return false;
        }
        true
    }

    // Finds the columns in which edges change the coverage of a row, from
    // left to right: from the leftmost of each to `beyond` the rightmost.
    fn find_parts(&mut self, top: f32, beyond: u32) {
        let bottom = top + 1.0;
        let max = self.cov.len() as f32;
        self.parts.clear();
        for e in self.live.iter().chain(&self.pending) {
            let (a, b) = (e.top.max(top), e.bottom.min(bottom));
            if b > a {
                let (p, q) = (e.at(a), e.at(b));
                let from = p.min(q).clamp(0.0, max) as u32;
                let to = p.max(q).clamp(0.0, max) as u32 + beyond;
                self.parts.push([from, to]);
            }
        }
        if !self.parts.is_sorted() {
            self.parts.sort_unstable();
        }
    }

    // From border areas to coverage, only where there are edges and what
    // they enclose.
    fn add_up(&mut self) {
        let w = self.cov.len();
        self.segments.clear();
        self.full.clear();
        let Some(mut at) = self.parts.first().map(|p| (p[0] as usize).min(w)) else {
            return;
        };
        let (mut sum, mut most, mut start) = (0.0f32, 0.0f32, at);
        let end = [w as u32; 2];
        for &[a, b] in self.parts.iter().chain([&end]) {
            let (a, b) = ((a as usize).min(w), (b as usize).min(w));
            if a > at {
                // Nothing changes between two edges.
                let c = sum.clamp(0.0, 1.0);
                if c > LEAST {
                    self.cov[at..a].fill(c);
                    most = most.max(c);
                    if c > 1.0 - SLACK {
                        self.full.push([at as u32, a as u32]);
                    }
                } else {
                    if most > LEAST {
                        self.segments.push([start as u32, at as u32]);
                    }
                    start = a;
                    most = 0.0;
                }
                at = a;
            }
            if b > at {
                for (c, a) in self.cov[at..b].iter_mut().zip(&mut self.acc[at..b]) {
                    sum += *a;
                    *a = 0.0;
                    *c = sum.clamp(0.0, 1.0);
                    most = most.max(*c);
                }
                at = b;
            }
        }
        if most > LEAST {
            self.segments.push([start as u32, at as u32]);
        }
        self.acc[w] = 0.0;
        self.acc[w + 1] = 0.0;
    }

    // Tells of the segments of a row.
    fn show(&mut self, y: i32, x0: i32, emit: &mut impl FnMut(Piece<'_>)) {
        if let [[a, b]] = self.segments[..]
            && self.full.is_empty()
        {
            emit(Piece::Row(Row {
                y,
                x0: x0 + a as i32,
                cov: &mut self.cov[a as usize..b as usize],
                full: &[],
            }));
            return;
        }
        let mut full = self.full.iter().peekable();
        for &[a, b] in &self.segments {
            self.inner.clear();
            while let Some(f) = full.next_if(|f| f[0] < b) {
                if f[0] >= a {
                    self.inner.push([f[0] - a, f[1] - a]);
                }
            }
            emit(Piece::Row(Row {
                y,
                x0: x0 + a as i32,
                cov: &mut self.cov[a as usize..b as usize],
                full: &self.inner,
            }));
        }
    }

    // Adds up what each edge gives to a row, whatever their order. That is
    // the coverage as long as nothing is inside twice or inside out; `false`
    // when something is.
    fn plain_row(&mut self, top: f32) -> bool {
        let bottom = top + 1.0;
        let w = self.cov.len();
        let max = w as f32;
        self.parts.clear();
        for e in self.live.iter().chain(&self.pending) {
            let (a, b) = (e.top.max(top), e.bottom.min(bottom));
            if b > a {
                let (p, q) = (e.at(a), e.at(b));
                border(&mut self.acc, p, q, (b - a) * e.dir as f32);
                // `border` leaves nothing beyond the column after its end.
                let from = p.min(q).clamp(0.0, max) as u32;
                let to = p.max(q).clamp(0.0, max) as u32 + 2;
                // Kept in order: few edges, nearly sorted already.
                let mut i = self.parts.len();
                self.parts.push([from, to]);
                while i > 0 && self.parts[i - 1][0] > from {
                    self.parts[i] = self.parts[i - 1];
                    i -= 1;
                }
                self.parts[i] = [from, to];
            }
        }
        self.full.clear();
        self.segments.clear();
        let Some(mut at) = self.parts.first().map(|p| (p[0] as usize).min(w)) else {
            return true;
        };
        let (mut sum, mut lo, mut hi) = (0.0f32, 0.0f32, 0.0f32);
        let mut start = at;
        // What is left at the end belongs to a shape cut at the right.
        let end = [w as u32; 2];
        for &[a, b] in self.parts.iter().chain([&end]) {
            let (a, b) = ((a as usize).min(w), (b as usize).min(w));
            if a > at {
                // Nothing changes between two edges.
                let c = sum.abs();
                if c > SLACK {
                    self.cov[at..a].fill(c);
                    if c > 1.0 - SLACK {
                        self.full.push([at as u32, a as u32]);
                    }
                } else {
                    self.segments.push([start as u32, at as u32]);
                    start = a;
                }
                at = a;
            }
            if b > at {
                for (c, a) in self.cov[at..b].iter_mut().zip(&mut self.acc[at..b]) {
                    sum += *a;
                    *a = 0.0;
                    lo = lo.min(sum);
                    hi = hi.max(sum);
                    *c = sum.abs();
                }
                at = b;
            }
        }
        if at > start {
            self.segments.push([start as u32, at as u32]);
        }
        self.acc[w] = 0.0;
        self.acc[w + 1] = 0.0;
        (lo > -SLACK && hi < 1.0 + SLACK) || (hi < SLACK && lo > -1.0 - SLACK)
    }

    // Pixels that are to be averaged can do with fewer.
    const fn cuts(&self, cuts: usize) -> usize {
        if self.sampled { cuts / 4 } else { cuts }
    }

    fn row(&mut self, even_odd: bool, top: f32) {
        let bottom = top + 1.0;
        // Two whole borders: the inside of nearly every simple shape.
        if let ([a, b], []) = (&self.live[..], &self.pending[..]) {
            let whole = |e: &Active| e.top <= top && e.bottom >= bottom;
            if whole(a) && whole(b) && a.dir != b.dir {
                let (at, ab) = (a.at(top), a.at(bottom));
                let (bt, bb) = (b.at(top), b.at(bottom));
                if (at <= bt && ab <= bb) || (at >= bt && ab >= bb) {
                    let s = if at + ab <= bt + bb { 1.0 } else { -1.0 };
                    border(&mut self.acc, at, ab, s);
                    border(&mut self.acc, bt, bb, -s);
                    return;
                }
            }
        }
        self.cuts.clear();
        self.cuts.push(top);
        self.cuts.push(bottom);
        let mut busy = false;
        for e in self.live.iter().chain(&self.pending) {
            for y in [e.top, e.bottom] {
                if y > top && y < bottom {
                    self.cuts.push(y);
                }
            }
            if self.cuts.len() > 4 * CUTS_MAX {
                busy = true;
                break;
            }
        }
        if !busy {
            self.cuts.sort_unstable_by(f32::total_cmp);
            self.cuts.dedup_by(|a, b| *a - *b < 1.0 / 4096.0);
            // The last cut must stay at the bottom.
            if let Some(l) = self.cuts.last_mut() {
                *l = bottom;
            }
            busy = self.cuts.len() > CUTS_MAX;
        }
        if busy {
            let cuts = self.cuts(EVEN_CUTS);
            let h = 1.0 / cuts as f32;
            for k in 0..cuts {
                let a = top + k as f32 * h;
                self.slice(even_odd, a, a + h, false);
            }
        } else {
            for k in 1..self.cuts.len() {
                let (a, b) = (self.cuts[k - 1], self.cuts[k]);
                if b > a {
                    self.slice(even_odd, a, b, true);
                }
            }
        }
    }

    // Takes in the edges that cross a height, lets go of those that end
    // above it, and puts the rest in order.
    fn order(&mut self, y: f32) {
        self.live.retain(|e| e.bottom > y);
        let live = &mut self.live;
        self.pending.retain(|e| {
            if e.top > y {
                return true;
            }
            if e.bottom > y {
                live.push(*e);
            }
            false
        });
        let v = &mut live[..];
        let mut moved = 0usize;
        for i in 0..v.len() {
            let mut e = v[i];
            e.key = e.at(y);
            let mut j = i;
            while j > 0 && v[j - 1].key > e.key {
                v[j] = v[j - 1];
                j -= 1;
            }
            v[j] = e;
            moved += i - j;
            // Far from sorted: many edges have just come in.
            if moved > 4 * v.len() + 32 {
                for e in &mut v[i + 1..] {
                    e.key = e.at(y);
                }
                v.sort_unstable_by(|a, b| a.key.total_cmp(&b.key));
                return;
            }
        }
    }

    // One slice of a row. With `split`, it is halved where edges cross.
    fn slice(&mut self, even_odd: bool, a: f32, b: f32, split: bool) {
        let mid = f32::midpoint(a, b);
        self.order(mid);
        self.slice.clear();
        self.slice.extend(self.live.iter().map(|e| Cross {
            top: e.at(a.max(e.top)),
            bottom: e.at(b.min(e.bottom)),
            dir: e.dir,
        }));
        let s = &mut self.slice;
        // One border alone is the left one of a shape cut on the right.
        if s.is_empty() {
            return;
        }
        if split && b - a > SLICE_MIN {
            let crosses = s
                .windows(2)
                .any(|w| w[0].top > w[1].top + 0.02 || w[0].bottom > w[1].bottom + 0.02);
            if crosses {
                self.slice(even_odd, a, mid, true);
                self.slice(even_odd, mid, b, true);
                return;
            }
        }
        let h = b - a;
        let mut wind = 0i32;
        for c in &self.slice {
            let before = inside(wind, even_odd);
            wind += c.dir;
            let after = inside(wind, even_odd);
            if before != after {
                border(&mut self.acc, c.top, c.bottom, if after { h } else { -h });
            }
        }
    }

    // Puts the edges that go through all of a row next to those that begin
    // near them, so that lines are counted from left to right.
    fn lay_out(&mut self, top: f32, h: f32) {
        let w = self.cov.len();
        self.partial.clear();
        self.next.clear();
        self.next.resize(w + 1, 0);
        let whole = |e: &Active| e.top <= top && e.bottom >= top + 1.0;
        let column = |e: &Active| (e.at(top).max(0.0) as usize).min(w - 1);
        let mut n = 0;
        for e in self.live.iter().chain(&self.pending) {
            if whole(e) {
                self.next[column(e) + 1] += 1;
                n += 1;
            } else {
                self.partial.push(*e);
            }
        }
        for i in 1..=w {
            self.next[i] += self.next[i - 1];
        }
        self.whole.x.resize(n, 0.0);
        self.whole.step.resize(n, 0.0);
        self.whole.dir.resize(n, 0);
        let step = h * GRID as f32;
        for e in self.live.iter().chain(&self.pending).filter(|e| whole(e)) {
            let at = &mut self.next[column(e)];
            let i = *at as usize;
            self.whole.x[i] = e.at(top + 0.5 * h) * GRID as f32 + 0.5;
            self.whole.step[i] = e.slope * step;
            self.whole.dir[i] = e.dir;
            *at += 1;
        }
    }

    // Counts a row with a great many edges on a fine grid: which of its
    // columns are inside, on lines through the row.
    fn grid_row(&mut self, even_odd: bool, top: f32) {
        let edges = self.live.iter().chain(&self.pending);
        // As far from 0 as the winding number may get.
        let most: u64 = edges.map(|e| u64::from(e.dir.unsigned_abs())).sum();
        if most < 1 << 15 {
            let mut grid = std::mem::take(&mut self.grid);
            self.grid_row_with(&mut grid, even_odd, top);
            self.grid = grid;
        } else {
            let mut grid = std::mem::take(&mut self.wide);
            self.grid_row_with(&mut grid, even_odd, top);
            self.wide = grid;
        }
    }

    fn grid_row_with<W: Wind>(&mut self, grid: &mut Vec<W>, even_odd: bool, top: f32) {
        let w = self.cov.len();
        let cols = w * GRID;
        grid.clear();
        grid.resize(cols + GRID, W::default());
        self.counts.clear();
        self.counts.resize(w, 0);
        let edges = self.live.len() + self.pending.len();
        let mut all = self.live.iter().chain(&self.pending);
        let cuts = if all.all(|e| e.slope == 0.0 && e.top <= top && e.bottom >= top + 1.0) {
            1 // every line through the row is the same
        } else if edges < GRID_EDGES_MANY {
            self.cuts(GRID_CUTS)
        } else {
            self.cuts(GRID_CUTS / 8)
        };
        let h = 1.0 / cuts as f32;
        self.lay_out(top, h);
        for k in 0..cuts {
            let y = top + (k as f32 + 0.5) * h;
            for e in &self.partial {
                if e.top <= y && e.bottom > y {
                    let x = e.at(y) * GRID as f32 + 0.5;
                    let x = (x.max(0.0) as usize).min(cols);
                    let g = &mut grid[place(x as i32) as usize];
                    *g = g.and(W::of(e.dir));
                }
            }
            // Several lines of code for a short way: this is where the time goes.
            let mut columns = [0i32; 256];
            let line = k as f32;
            let whole = &self.whole;
            let parts = whole.x.chunks(256).zip(whole.step.chunks(256));
            for ((x, step), dir) in parts.zip(whole.dir.chunks(256)) {
                for ((c, x), step) in columns.iter_mut().zip(x).zip(step) {
                    *c = (line * step + x).max(0.0).min(cols as f32) as i32;
                    *c = place(*c);
                }
                for (c, dir) in columns.iter().zip(dir) {
                    let g = &mut grid[*c as usize];
                    *g = g.and(W::of(*dir));
                }
            }
            if even_odd {
                count(grid, &mut self.counts, W::is_odd);
            } else {
                count(grid, &mut self.counts, |wind| wind != W::default());
            }
        }
        let unit = h / GRID as f32;
        let mut before = 0;
        for (a, n) in self.acc.iter_mut().zip(self.counts.iter().chain(&[0])) {
            *a += (*n - before) as f32 * unit;
            before = *n;
        }
    }
}

/// A winding number.
trait Wind: Copy + Default + PartialEq {
    fn of(dir: i32) -> Self;
    fn and(self, more: Self) -> Self;
    fn is_odd(self) -> bool;
}

impl Wind for i16 {
    #[inline]
    fn of(dir: i32) -> Self {
        dir as Self
    }

    #[inline]
    fn and(self, more: Self) -> Self {
        self.wrapping_add(more)
    }

    #[inline]
    fn is_odd(self) -> bool {
        self & 1 != 0
    }
}

impl Wind for i32 {
    #[inline]
    fn of(dir: i32) -> Self {
        dir
    }

    #[inline]
    fn and(self, more: Self) -> Self {
        self.wrapping_add(more)
    }

    #[inline]
    fn is_odd(self) -> bool {
        self & 1 != 0
    }
}

/// Where a column of the grid is kept: those of a pixel are cut in `LANES`
/// parts, whose first ones stand side by side, then their second ones, and so
/// on. All parts can be added up at the same time.
#[inline]
const fn place(column: i32) -> i32 {
    const LANES: i32 = self::LANES as i32;
    const PART: i32 = GRID as i32 / LANES;
    let (pixel, column) = (column & -(GRID as i32), column & (GRID as i32 - 1));
    pixel | (column % PART * LANES + column / PART)
}

/// Adds to each pixel how many of its columns are inside, and clears the grid.
#[inline]
fn count<W: Wind>(grid: &mut [W], counts: &mut [i32], inside: impl Fn(W) -> bool) {
    let mut wind = W::default();
    let (pixels, beyond) = grid.as_chunks_mut::<GRID>();
    for (pixel, n) in pixels.iter_mut().zip(counts) {
        let (columns, _) = pixel.as_chunks_mut::<LANES>();
        let mut winds = [W::default(); LANES];
        for column in &*columns {
            for (w, c) in winds.iter_mut().zip(column) {
                *w = w.and(*c);
            }
        }
        // What each part begins with.
        for w in &mut winds {
            let part = *w;
            *w = wind;
            wind = wind.and(part);
        }
        let mut sums = [0i16; LANES];
        for column in columns {
            for ((w, c), s) in winds.iter_mut().zip(column).zip(&mut sums) {
                *w = w.and(*c);
                *c = W::default();
                *s += i16::from(inside(*w));
            }
        }
        *n += sums.iter().map(|s| i32::from(*s)).sum::<i32>();
    }
    beyond.fill(W::default());
}

#[inline]
const fn inside(wind: i32, even_odd: bool) -> bool {
    if even_odd { wind & 1 != 0 } else { wind != 0 }
}

/// The coverage of a pixel column or row by an interval.
#[inline]
pub(crate) fn overlap(i: i32, a: f64, b: f64) -> f32 {
    let lo = a.max(f64::from(i));
    let hi = b.min(f64::from(i) + 1.0);
    (hi - lo).max(0.0) as f32
}
