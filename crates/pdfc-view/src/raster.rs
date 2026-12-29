//! Exact area coverage of polygons, one row of pixels at a time.
//!
//! Each row is cut at every vertex in it. Between two cuts the edges are
//! straight and, almost always, do not cross: sorted by x, they tell where
//! the winding number is not zero, and each border adds the exact area it
//! covers. Rows with hundreds of vertices are cut evenly instead, and rows
//! with thousands of edges are counted on a fine grid.
use crate::edges::Edge;

/// Rows with more distinct vertices than this are cut evenly.
const CUTS_MAX: usize = 24;
/// Even cuts of a busy row.
const EVEN_CUTS: usize = 16;
/// Rows with more edges than this are counted on a grid.
const GRID_EDGES_MIN: usize = 1500;
/// Grid columns per pixel.
const GRID: usize = 64;
/// Slices are halved at crossings down to this height.
const SLICE_MIN: f32 = 1.0 / 16.0;

/// Scratch space, reused between shapes.
#[derive(Default)]
pub(crate) struct Raster {
    acc: Vec<f32>,
    cov: Vec<f32>,
    order: Vec<u32>,
    starts: Vec<u32>,
    active: Vec<u32>,
    cuts: Vec<f32>,
    slice: Vec<Cross>,
    grid: Vec<i32>,
}

#[derive(Clone, Copy)]
struct Cross {
    mid: f32,
    top: f32,
    bottom: f32,
    dir: i32,
}

/// One row of coverage: `cov[i]` belongs to pixel `x0 + i`.
pub(crate) struct Row<'a> {
    pub(crate) y: i32,
    pub(crate) x0: i32,
    pub(crate) cov: &'a mut [f32],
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

impl Raster {
    /// Gives the coverage of every row of `y0..y1` the edges touch, within
    /// the columns `x0..x1`.
    pub(crate) fn fill(
        &mut self,
        edges: &[Edge],
        even_odd: bool,
        [x0, y0, x1, y1]: [i32; 4],
        mut emit: impl FnMut(Row<'_>),
    ) {
        if x1 <= x0 || y1 <= y0 || edges.is_empty() {
            return;
        }
        let w = (x1 - x0) as usize;
        let rows = (y1 - y0) as usize;
        self.acc.clear();
        self.acc.resize(w + 2, 0.0);
        self.cov.clear();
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
        if total == 0 {
            return;
        }
        self.order.clear();
        self.order.resize(total, 0);
        {
            let mut at: Vec<u32> = Vec::new();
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
                at.extend_from_slice(&self.starts[..rows]);
                for (i, e) in edges.iter().enumerate() {
                    if let Some(r) = first_row(e) {
                        self.order[at[r] as usize] = i as u32;
                        at[r] += 1;
                    }
                }
            }
        }
        self.active.clear();
        let fx = x0 as f32;
        for r in 0..rows {
            let top = (y0 + r as i32) as f32;
            let bottom = top + 1.0;
            self.active.extend_from_slice(
                &self.order[self.starts[r] as usize..self.starts[r + 1] as usize],
            );
            if self.active.is_empty() {
                continue;
            }
            if self.active.len() >= GRID_EDGES_MIN {
                self.grid_row(edges, even_odd, top, fx);
            } else {
                self.row(edges, even_odd, top, fx);
            }
            // From border areas to coverage.
            let mut sum = 0.0;
            let mut any = false;
            for (c, a) in self.cov.iter_mut().zip(&mut self.acc) {
                sum += *a;
                *a = 0.0;
                *c = sum.clamp(0.0, 1.0);
                any |= *c > 0.000_5;
            }
            self.acc[w] = 0.0;
            self.acc[w + 1] = 0.0;
            if any {
                emit(Row {
                    y: y0 + r as i32,
                    x0,
                    cov: &mut self.cov,
                });
            }
            self.active
                .retain(|&i| edges[i as usize].y0.max(edges[i as usize].y1) > bottom);
        }
    }

    fn row(&mut self, edges: &[Edge], even_odd: bool, top: f32, fx: f32) {
        let bottom = top + 1.0;
        // Two whole borders: the inside of nearly every simple shape.
        if let [i, j] = self.active[..] {
            let (a, b) = (&edges[i as usize], &edges[j as usize]);
            let whole = |e: &Edge| e.y0.min(e.y1) <= top && e.y0.max(e.y1) >= bottom;
            if whole(a) && whole(b) && (a.y0 < a.y1) != (b.y0 < b.y1) {
                let (at, ab) = (at_y(a, top) - fx, at_y(a, bottom) - fx);
                let (bt, bb) = (at_y(b, top) - fx, at_y(b, bottom) - fx);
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
        for &i in &self.active {
            let e = &edges[i as usize];
            for y in [e.y0, e.y1] {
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
            let h = 1.0 / EVEN_CUTS as f32;
            for k in 0..EVEN_CUTS {
                let a = top + k as f32 * h;
                self.slice(edges, even_odd, a, a + h, fx, false);
            }
        } else {
            for k in 1..self.cuts.len() {
                let (a, b) = (self.cuts[k - 1], self.cuts[k]);
                if b > a {
                    self.slice(edges, even_odd, a, b, fx, true);
                }
            }
        }
    }

    // One slice of a row. With `split`, it is halved where edges cross.
    fn slice(&mut self, edges: &[Edge], even_odd: bool, a: f32, b: f32, fx: f32, split: bool) {
        let mid = f32::midpoint(a, b);
        self.slice.clear();
        for &i in &self.active {
            let e = &edges[i as usize];
            let (lo, hi) = (e.y0.min(e.y1), e.y0.max(e.y1));
            if lo <= mid && hi > mid {
                self.slice.push(Cross {
                    mid: at_y(e, mid) - fx,
                    top: at_y(e, a.max(lo)) - fx,
                    bottom: at_y(e, b.min(hi)) - fx,
                    dir: if e.y0 < e.y1 { 1 } else { -1 },
                });
            }
        }
        let s = &mut self.slice;
        // One border alone is the left one of a shape cut on the right.
        if s.is_empty() {
            return;
        }
        if s.len() <= 12 {
            // Insertion sort: short and often nearly sorted.
            for i in 1..s.len() {
                let v = s[i];
                let mut j = i;
                while j > 0 && s[j - 1].mid > v.mid {
                    s[j] = s[j - 1];
                    j -= 1;
                }
                s[j] = v;
            }
        } else {
            s.sort_unstable_by(|p, q| p.mid.total_cmp(&q.mid));
        }
        if split && b - a > SLICE_MIN {
            let crosses = s
                .windows(2)
                .any(|w| w[0].top > w[1].top + 0.02 || w[0].bottom > w[1].bottom + 0.02);
            if crosses {
                self.slice(edges, even_odd, a, mid, fx, true);
                self.slice(edges, even_odd, mid, b, fx, true);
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
                border(
                    &mut self.acc,
                    c.top,
                    c.bottom,
                    if after { h } else { -h },
                );
            }
        }
    }

    fn grid_row(&mut self, edges: &[Edge], even_odd: bool, top: f32, fx: f32) {
        let w = self.cov.len();
        let cols = w * GRID;
        self.grid.clear();
        self.grid.resize(cols + 1, 0);
        let h = 1.0 / EVEN_CUTS as f32;
        let unit = h / GRID as f32;
        for k in 0..EVEN_CUTS {
            let y = top + (k as f32 + 0.5) * h;
            for &i in &self.active {
                let e = &edges[i as usize];
                let (lo, hi) = (e.y0.min(e.y1), e.y0.max(e.y1));
                if lo <= y && hi > y {
                    let x = (at_y(e, y) - fx) * GRID as f32 + 0.5;
                    let x = (x.max(0.0) as usize).min(cols);
                    self.grid[x] += if e.y0 < e.y1 { 1 } else { -1 };
                }
            }
            let mut wind = 0i32;
            let mut prev = 0u32;
            for (x, cell) in self.grid[..cols].chunks_exact_mut(GRID).enumerate() {
                let mut n = 0u32;
                for c in cell {
                    wind += *c;
                    *c = 0;
                    n += u32::from(if even_odd { wind & 1 != 0 } else { wind != 0 });
                }
                self.acc[x] += (n as f32 - prev as f32) * unit;
                prev = n;
            }
            self.grid[cols] = 0;
        }
    }
}

#[inline]
const fn inside(wind: i32, even_odd: bool) -> bool {
    if even_odd { wind & 1 != 0 } else { wind != 0 }
}

#[inline]
fn at_y(e: &Edge, y: f32) -> f32 {
    e.x0 + (e.x1 - e.x0) * ((y - e.y0) / (e.y1 - e.y0))
}

/// The coverage of a pixel column or row by an interval.
#[inline]
pub(crate) fn overlap(i: i32, a: f64, b: f64) -> f32 {
    let lo = a.max(f64::from(i));
    let hi = b.min(f64::from(i) + 1.0);
    (hi - lo).max(0.0) as f32
}
