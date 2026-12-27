//! Scan conversion: turns line segments into per-pixel coverage.
//!
//! Anti-aliased mode computes the exact area of each pixel covered by the
//! polygon. Every edge deposits, for each pixel row it crosses, the signed
//! area it sweeps into an accumulation row; a running sum across the row
//! then yields the signed covered area of each pixel (the integral of the
//! winding number over the pixel). The fill rule maps that value to a
//! coverage: `min(1, |w|)` for non-zero, the distance to the nearest even
//! integer for even-odd. That mapping of the mean is exact unless the
//! winding inside one pixel straddles the rule's kink, which needs two edge
//! pieces overlapping in the same pixel; such pixels are recomputed by
//! [`crate::overlap`]. Rows are processed in bands of [`BAND_ROWS`] so the
//! accumulation memory is `BAND_ROWS × width` floats whatever the path
//! size.
//!
//! Aliased mode samples the winding number at each pixel centre.
//!
//! Lines are clipped in `f64` against the clip rectangle before they are
//! stored, so huge coordinates cannot lose precision or overflow: parts to
//! the right of the clip are dropped (they add nothing to visible pixels)
//! and parts to the left are moved onto the left edge (they still carry
//! their winding).

use crate::flatten::LineSink;
use crate::geom::{IntRect, Point, Rect};
use crate::overlap::{self, Piece};
use crate::path::FillRule;

/// Pixel rows accumulated together.
pub(crate) const BAND_ROWS: usize = 16;
/// Shortest run of fully covered pixels reported as a span.
const SPAN_RUN_MIN: usize = 8;
/// Cells per block of the touched-cell bitmap.
const BLOCK_CELLS: usize = 32;
/// Rows whose edge pieces span fewer cells, or fewer than this many cells
/// per piece, are resolved as one stretch (skipping pays only for long
/// empty or solid stretches).
const SPARSE_CELLS_MIN: usize = 256;

/// Receives coverage, row by row, in device pixels.
pub(crate) trait Blitter {
    /// Coverage of `coverage.len()` pixels starting at `(x, y)`.
    fn blit_row(&mut self, y: u32, x: u32, coverage: &[u8]);
    /// Constant coverage of `len` pixels starting at `(x, y)`.
    fn blit_span(&mut self, y: u32, x: u32, len: u32, coverage: u8);
}

/// One clipped, non-horizontal edge relative to the clip origin, with
/// `y0 < y1`.
#[derive(Clone, Copy, Debug, Default)]
struct Edge {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    dxdy: f32,
    /// +1 for an edge going down in the original path, −1 for up.
    dir: f32,
}

/// Collects the edges of one path and scan-converts them.
#[derive(Debug, Default)]
pub(crate) struct Rasterizer {
    clip: IntRect,
    edges: Vec<Edge>,
    first: Point,
    last: Point,
    open: bool,
    acc: Vec<f32>,
    coverage: Vec<u8>,
    row_lo: [usize; BAND_ROWS],
    row_hi: [usize; BAND_ROWS],
    /// One bit per [`BLOCK_CELLS`] cells of the row being resolved, set
    /// where the row may hold anything but its running winding: the cells
    /// of its edge pieces (horizontal ones included), the cell after each
    /// (where an accumulated area ends) and the cell before each (where the
    /// overlap refinement reads the winding). Resolving skips the other
    /// blocks, whose cells hold 0 and whose prefix sum is therefore
    /// constant.
    touched: Vec<u64>,
    /// The marked stretches of the row being resolved: first cell, end
    /// cell, and the prefix sum at the end.
    runs: Vec<(usize, usize, f32)>,
    active: Vec<usize>,
    crossings: Vec<(f32, f32)>,
    sorted: Vec<Edge>,
    band_starts: Vec<u32>,
    /// The edge pieces of each row of the current band.
    row_pieces: [Vec<Piece>; BAND_ROWS],
    /// Horizontal edges inside rows, `(y, x_left, x_right)` relative to the
    /// clip origin; they bound no area but matter to the refinement.
    horizontals: Vec<(f32, f32, f32)>,
    next_horizontal: usize,
    flagger: overlap::Flagger,
    refiner: overlap::Refiner,
}

impl Rasterizer {
    /// Clears the edges and sets the clip rectangle (in device pixels, with
    /// non-negative coordinates).
    pub(crate) fn reset(&mut self, clip: IntRect) {
        assert!(
            clip.x0 >= 0 && clip.y0 >= 0,
            "clip must be inside the device"
        );
        self.clip = clip;
        self.edges.clear();
        self.horizontals.clear();
        self.open = false;
    }

    /// The clip rectangle as floats, for culling.
    pub(crate) fn clip_rect(&self) -> Rect {
        Rect::from_ltrb(
            self.clip.x0 as f32,
            self.clip.y0 as f32,
            self.clip.x1 as f32,
            self.clip.y1 as f32,
        )
    }

    /// Adds one line in device coordinates; non-finite lines are ignored.
    #[allow(
        clippy::float_cmp,
        reason = "only an exactly horizontal line adds no area"
    )]
    pub(crate) fn add_line(&mut self, p0: Point, p1: Point) {
        if self.clip.is_empty() || !(p0.is_finite() && p1.is_finite()) {
            return;
        }
        if p0.y == p1.y {
            self.add_horizontal(p0, p1);
            return;
        }
        if self.inside_clip(p0) && self.inside_clip(p1) {
            // The common case needs no clipping and no f64.
            let (a, b, dir) = if p0.y < p1.y {
                (p0, p1, 1.0)
            } else {
                (p1, p0, -1.0)
            };
            let (left, top) = (self.clip.x0 as f32, self.clip.y0 as f32);
            let (x0, y0, x1, y1) = (a.x - left, a.y - top, b.x - left, b.y - top);
            if y1 > y0 {
                let dxdy = (x1 - x0) / (y1 - y0);
                let dxdy = if dxdy.is_finite() { dxdy } else { 0.0 };
                self.edges.push(Edge {
                    x0,
                    y0,
                    x1,
                    y1,
                    dxdy,
                    dir,
                });
            }
            return;
        }
        let (mut x0, mut y0, mut x1, mut y1) = (
            f64::from(p0.x),
            f64::from(p0.y),
            f64::from(p1.x),
            f64::from(p1.y),
        );
        let mut dir = 1.0f32;
        if y0 > y1 {
            core::mem::swap(&mut x0, &mut x1);
            core::mem::swap(&mut y0, &mut y1);
            dir = -1.0;
        }
        let top = f64::from(self.clip.y0);
        let bottom = f64::from(self.clip.y1);
        if y1 <= top || y0 >= bottom {
            return;
        }
        let (ox0, oy0, ox1, oy1) = (x0, y0, x1, y1);
        let x_at = |y: f64| ox0 + (ox1 - ox0) * ((y - oy0) / (oy1 - oy0));
        if y0 < top {
            x0 = x_at(top);
            y0 = top;
        }
        if y1 > bottom {
            x1 = x_at(bottom);
            y1 = bottom;
        }
        self.add_y_clipped(x0, y0, x1, y1, dir);
    }

    /// Records a horizontal edge strictly inside a row of the clip.
    fn add_horizontal(&mut self, p0: Point, p1: Point) {
        let y = p0.y - self.clip.y0 as f32;
        if !(y > 0.0 && y < self.clip.height() as f32) || y.fract() == 0.0 {
            return;
        }
        let (left, w) = (self.clip.x0 as f32, self.clip.width() as f32);
        let (a, b) = (p0.x.min(p1.x) - left, p0.x.max(p1.x) - left);
        if b > 0.0 && a < w {
            self.horizontals.push((y, a.clamp(0.0, w), b.clamp(0.0, w)));
        }
    }

    #[inline]
    fn inside_clip(&self, p: Point) -> bool {
        p.x >= self.clip.x0 as f32
            && p.x <= self.clip.x1 as f32
            && p.y >= self.clip.y0 as f32
            && p.y <= self.clip.y1 as f32
    }

    /// Splits a line already inside the clip's rows at the clip's left and
    /// right edges and stores the pieces.
    fn add_y_clipped(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, dir: f32) {
        let left = f64::from(self.clip.x0);
        let right = f64::from(self.clip.x1);
        let y_at = |x: f64| y0 + (y1 - y0) * ((x - x0) / (x1 - x0));
        let mut cuts = [y0, y1, y1, y1];
        let mut count = 1;
        for edge in [left, right] {
            if (x0 < edge && x1 > edge) || (x0 > edge && x1 < edge) {
                cuts[count] = y_at(edge).clamp(y0, y1);
                count += 1;
            }
        }
        cuts[count] = y1;
        cuts[1..count].sort_by(f64::total_cmp);
        for i in 0..count {
            let (ya, yb) = (cuts[i], cuts[i + 1]);
            if yb <= ya {
                continue;
            }
            let mid_t = (f64::midpoint(ya, yb) - y0) / (y1 - y0);
            let mid_x = x0 + (x1 - x0) * mid_t;
            if mid_x >= right {
                continue;
            }
            let (xa, xb) = if mid_x <= left {
                (left, left)
            } else {
                let xa = x0 + (x1 - x0) * ((ya - y0) / (y1 - y0));
                let xb = x0 + (x1 - x0) * ((yb - y0) / (y1 - y0));
                (xa.clamp(left, right), xb.clamp(left, right))
            };
            self.push_edge(xa - left, ya, xb - left, yb, dir);
        }
    }

    fn push_edge(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, dir: f32) {
        let top = f64::from(self.clip.y0);
        let (y0, y1) = ((y0 - top) as f32, (y1 - top) as f32);
        if y1 <= y0 {
            return;
        }
        let (x0, x1) = (x0 as f32, x1 as f32);
        let dxdy = (x1 - x0) / (y1 - y0);
        let dxdy = if dxdy.is_finite() { dxdy } else { 0.0 };
        debug_assert!(x0 >= 0.0 && x1 >= 0.0);
        self.edges.push(Edge {
            x0,
            y0,
            x1,
            y1,
            dxdy,
            dir,
        });
    }

    /// Scan-converts the collected edges.
    pub(crate) fn rasterize(
        &mut self,
        rule: FillRule,
        anti_alias: bool,
        blitter: &mut impl Blitter,
    ) {
        if self.edges.is_empty() || self.clip.is_empty() {
            return;
        }
        let height = self.clip.height() as usize;
        let width = self.clip.width() as usize;
        let (mut top, mut bottom) = (f32::INFINITY, 0.0f32);
        for e in &self.edges {
            top = top.min(e.y0);
            bottom = bottom.max(e.y1);
        }
        let first_row = (top.floor().max(0.0) as usize).min(height);
        let last_row = (bottom.ceil() as usize).min(height);
        if last_row.saturating_sub(first_row) > BAND_ROWS {
            self.sort_into_bands(first_row, last_row);
        }
        self.horizontals
            .sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        self.next_horizontal = 0;
        if anti_alias {
            // Resolving a row zeroes every cell accumulated into, so the
            // buffer is all zero between calls and only a new size clears.
            let acc_len = (width + 2) * BAND_ROWS;
            if self.acc.len() != acc_len {
                self.acc.clear();
                self.acc.resize(acc_len, 0.0);
            }
            debug_assert!(self.acc.iter().all(|v| *v == 0.0));
            self.coverage.resize(width + 1, 0);
            self.touched.clear();
            self.touched
                .resize((width + 2).div_ceil(BLOCK_CELLS).div_ceil(64), 0);
            self.flagger.reset(width);
        }
        self.active.clear();
        let mut next = 0usize;
        let mut band_top = first_row;
        while band_top < last_row {
            let band_bottom = (band_top + BAND_ROWS).min(last_row);
            while next < self.edges.len() && self.edges[next].y0 < band_bottom as f32 {
                self.active.push(next);
                next += 1;
            }
            if anti_alias {
                self.accumulate_band(band_top, band_bottom, width);
                self.resolve_band(band_top, band_bottom, width, rule, blitter);
            } else {
                self.sample_band(band_top, band_bottom, width, rule, blitter);
            }
            let edges = &self.edges;
            self.active.retain(|&i| edges[i].y1 > band_bottom as f32);
            band_top = band_bottom;
        }
    }

    /// Orders the edges by the band their top falls in (a counting sort:
    /// edges only need to be activated band by band, not in exact order).
    fn sort_into_bands(&mut self, first_row: usize, last_row: usize) {
        let bands = (last_row.saturating_sub(first_row))
            .div_ceil(BAND_ROWS)
            .max(1);
        let band_of = |e: &Edge| {
            ((e.y0.max(0.0) as usize).saturating_sub(first_row) / BAND_ROWS).min(bands - 1)
        };
        self.band_starts.clear();
        self.band_starts.resize(bands + 1, 0);
        for e in &self.edges {
            self.band_starts[band_of(e) + 1] += 1;
        }
        for b in 0..bands {
            self.band_starts[b + 1] += self.band_starts[b];
        }
        self.sorted.clear();
        self.sorted.resize(self.edges.len(), Edge::default());
        for e in &self.edges {
            let slot = &mut self.band_starts[band_of(e)];
            self.sorted[*slot as usize] = *e;
            *slot += 1;
        }
        core::mem::swap(&mut self.edges, &mut self.sorted);
    }

    fn accumulate_band(&mut self, band_top: usize, band_bottom: usize, width: usize) {
        self.row_lo = [usize::MAX; BAND_ROWS];
        self.row_hi = [0; BAND_ROWS];
        for pieces in &mut self.row_pieces {
            pieces.clear();
        }
        while let Some(&(y, x0, x1)) = self.horizontals.get(self.next_horizontal) {
            if y >= band_bottom as f32 {
                break;
            }
            if y >= band_top as f32 {
                let r = y as usize - band_top;
                self.row_pieces[r].push(Piece {
                    x0,
                    y0: y,
                    x1,
                    y1: y,
                    dir: 0.0,
                });
                let pieces = &self.row_pieces[r];
                self.flagger.note(r, pieces, pieces.len() - 1);
            }
            self.next_horizontal += 1;
        }
        let stride = width + 2;
        let (top, bottom) = (band_top as f32, band_bottom as f32);
        let w = width as f32;
        for &i in &self.active {
            let e = self.edges[i];
            let ya = e.y0.max(top);
            let yb = e.y1.min(bottom);
            if ya >= yb {
                continue;
            }
            let mut y = ya;
            let mut x = (e.x0 + (ya - e.y0) * e.dxdy).clamp(0.0, w);
            // At most BAND_ROWS iterations: each one advances to the next row.
            for _ in 0..=BAND_ROWS {
                let row = (y as usize).min(band_bottom - 1);
                let y_next = ((row + 1) as f32).min(yb);
                let x_next = if y_next >= e.y1 {
                    e.x1
                } else {
                    (e.x0 + (y_next - e.y0) * e.dxdy).clamp(0.0, w)
                };
                let r = row - band_top;
                let buf = &mut self.acc[r * stride..(r + 1) * stride];
                let (lo, hi) = accumulate_piece(buf, x, x_next, (y_next - y) * e.dir);
                if y_next > y {
                    let pieces = &mut self.row_pieces[r];
                    pieces.push(Piece {
                        x0: x,
                        y0: y,
                        x1: x_next,
                        y1: y_next,
                        dir: e.dir,
                    });
                    self.flagger.note(r, pieces, pieces.len() - 1);
                }
                self.row_lo[r] = self.row_lo[r].min(lo);
                self.row_hi[r] = self.row_hi[r].max(hi);
                y = y_next;
                x = x_next;
                if y >= yb {
                    break;
                }
            }
        }
    }

    fn resolve_band(
        &mut self,
        band_top: usize,
        band_bottom: usize,
        width: usize,
        rule: FillRule,
        blitter: &mut impl Blitter,
    ) {
        let stride = width + 2;
        for r in 0..band_bottom - band_top {
            let (lo, hi) = (self.row_lo[r], self.row_hi[r]);
            if lo > hi {
                self.flagger.clear_row(r);
                continue;
            }
            let pieces = self.row_pieces[r].len();
            if hi - lo >= SPARSE_CELLS_MIN && hi - lo >= pieces.saturating_mul(2 * BLOCK_CELLS) {
                self.resolve_sparse_row(band_top, r, width, rule, blitter);
                continue;
            }
            let buf = &mut self.acc[r * stride..(r + 1) * stride];
            let visible_end = (hi + 1).min(width);
            let cov = &mut self.coverage[..visible_end.saturating_sub(lo)];
            let sum = prefix_from(buf, lo, lo + cov.len(), 0.0);
            let refine = self.flagger.any(r);
            if refine {
                self.refiner.plan(&self.flagger, r, buf, lo, visible_end);
            }
            map_row(&mut buf[lo..lo + cov.len()], cov, rule);
            for v in &mut buf[visible_end.max(lo)..=hi] {
                *v = 0.0;
            }
            if refine {
                let row = overlap::Row {
                    pieces: &self.row_pieces[r],
                    top: (band_top + r) as f32,
                    rule,
                };
                self.refiner.refine(row, cov, lo);
            }
            self.flagger.clear_row(r);
            let y = (self.clip.y0 as usize + band_top + r) as u32;
            let x0 = self.clip.x0 as u32;
            emit_runs(blitter, y, x0 + lo as u32, cov);
            let tail = match rule {
                FillRule::NonZero => coverage_non_zero(sum),
                FillRule::EvenOdd => coverage_even_odd(sum),
            };
            if tail > 0 && visible_end < width {
                let len = (width - visible_end) as u32;
                blitter.blit_span(y, x0 + visible_end as u32, len, tail);
            }
        }
    }

    /// Resolves band row `r` whose edge pieces are few for the width they
    /// span: as [`Self::resolve_band`], but prefix sums, coverage mapping
    /// and zeroing visit only the blocks of [`BLOCK_CELLS`] cells around
    /// the pieces. The cells between hold 0, so every prefix sum is
    /// unchanged, and the blitter sees exactly the calls the whole row
    /// would give ([`emit_stretches`]).
    fn resolve_sparse_row(
        &mut self,
        band_top: usize,
        r: usize,
        width: usize,
        rule: FillRule,
        blitter: &mut impl Blitter,
    ) {
        let stride = width + 2;
        let hi = self.row_hi[r];
        let buf = &mut self.acc[r * stride..(r + 1) * stride];
        let visible_end = (hi + 1).min(width);
        self.runs.clear();
        let marks = &mut self.touched;
        for p in &self.row_pieces[r] {
            let (l, h) = (p.x0.min(p.x1) as usize, p.x0.max(p.x1) as usize);
            mark(marks, l.min(width), h.min(width) + 1);
        }
        let mut sum = 0.0f32;
        let mut block = 0usize;
        while let Some((first, end)) = next_run(marks, block) {
            block = end;
            let (a, e) = (first * BLOCK_CELLS, (end * BLOCK_CELLS).min(width));
            if a >= width {
                break;
            }
            sum = prefix_from(buf, a, e, sum);
            self.runs.push((a, e, sum));
        }
        marks.fill(0);
        // Cells right of the clip carry no visible area.
        if hi >= width {
            buf[width..=hi].fill(0.0);
        }
        let refine = self.flagger.any(r);
        if refine {
            // Every cell the refinement reads lies in a marked block.
            self.refiner.plan(&self.flagger, r, buf, 0, visible_end);
        }
        let cov = &mut self.coverage[..width];
        for &(a, e, _) in &self.runs {
            map_row(&mut buf[a..e], &mut cov[a..e], rule);
        }
        if refine {
            let row = overlap::Row {
                pieces: &self.row_pieces[r],
                top: (band_top + r) as f32,
                rule,
            };
            self.refiner.refine(row, cov, 0);
        }
        self.flagger.clear_row_of(r, &self.row_pieces[r]);
        let y = (self.clip.y0 as usize + band_top + r) as u32;
        let x0 = self.clip.x0 as u32;
        let constant = |sum: f32| match rule {
            FillRule::NonZero => coverage_non_zero(sum),
            FillRule::EvenOdd => coverage_even_odd(sum),
        };
        emit_stretches(blitter, (y, x0), cov, &self.runs, visible_end, constant);
        let tail = constant(sum);
        if tail > 0 && visible_end < width {
            let len = (width - visible_end) as u32;
            blitter.blit_span(y, x0 + visible_end as u32, len, tail);
        }
    }

    fn sample_band(
        &mut self,
        band_top: usize,
        band_bottom: usize,
        width: usize,
        rule: FillRule,
        blitter: &mut impl Blitter,
    ) {
        for row in band_top..band_bottom {
            let yc = row as f32 + 0.5;
            self.crossings.clear();
            for &i in &self.active {
                let e = self.edges[i];
                if e.y0 <= yc && yc < e.y1 {
                    self.crossings.push((e.x0 + (yc - e.y0) * e.dxdy, e.dir));
                }
            }
            self.crossings.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            let y = (self.clip.y0 as usize + row) as u32;
            let mut winding = 0.0f32;
            for k in 0..self.crossings.len() {
                winding += self.crossings[k].1;
                let inside = match rule {
                    FillRule::NonZero => winding != 0.0,
                    FillRule::EvenOdd => (winding as i64) % 2 != 0,
                };
                if !inside {
                    continue;
                }
                let xa = self.crossings[k].0;
                let xb = self.crossings.get(k + 1).map_or(width as f32, |c| c.0);
                let start = ((xa - 0.5).ceil().max(0.0) as usize).min(width);
                let end = ((xb - 0.5).ceil().max(0.0) as usize).min(width);
                if end > start {
                    let x = self.clip.x0 as u32 + start as u32;
                    blitter.blit_span(y, x, (end - start) as u32, 255);
                }
            }
        }
    }

    /// Fills an axis-aligned device rectangle directly, without edges.
    pub(crate) fn fill_rect(&mut self, rect: Rect, anti_alias: bool, blitter: &mut impl Blitter) {
        let clip = self.clip_rect();
        if !rect.is_finite() || self.clip.is_empty() {
            return;
        }
        // Intersect edge by edge before building a `Rect`: `Rect::from_ltrb`
        // orders its edges, so a rectangle entirely above or left of the
        // clip would turn into the gap between the two and paint outside
        // the clip (and index outside the clip mask).
        let (x0, y0) = (rect.x0.max(clip.x0), rect.y0.max(clip.y0));
        let (x1, y1) = (rect.x1.min(clip.x1), rect.y1.min(clip.y1));
        if !(x0 < x1 && y0 < y1) {
            return;
        }
        let r = Rect::from_ltrb(x0, y0, x1, y1);
        debug_assert!(r.x0 >= clip.x0 && r.y0 >= clip.y0 && r.x1 <= clip.x1 && r.y1 <= clip.y1);
        if anti_alias {
            fill_rect_aa(r, blitter);
        } else {
            fill_rect_aliased(r, blitter);
        }
    }
}

impl LineSink for Rasterizer {
    fn begin(&mut self, p: Point) {
        if self.open {
            self.add_line(self.last, self.first);
        }
        self.first = p;
        self.last = p;
        self.open = true;
    }

    fn line(&mut self, p: Point, _smooth: bool) {
        self.add_line(self.last, p);
        self.last = p;
    }

    fn end(&mut self, _closed: bool) {
        // Filling closes every subpath.
        if self.open {
            self.add_line(self.last, self.first);
        }
        self.open = false;
    }
}

/// Deposits the signed area of one edge piece that stays within a pixel
/// row (`d` is its signed height) into the accumulation row. Returns the
/// first and last cells touched.
#[inline]
#[allow(
    clippy::manual_midpoint,
    reason = "coordinates are bounded, and this is a hot loop"
)]
pub(crate) fn accumulate_piece(buf: &mut [f32], xa: f32, xb: f32, d: f32) -> (usize, usize) {
    let (l, r) = if xa <= xb { (xa, xb) } else { (xb, xa) };
    let last = buf.len() - 2;
    let il = (l as usize).min(last);
    let ir = (r as usize).min(last);
    if il == ir || r <= (il + 1) as f32 {
        let mid = (l + r) * 0.5 - il as f32;
        buf[il] += d * (1.0 - mid);
        buf[il + 1] += d * mid;
        return (il, il + 1);
    }
    // The piece crosses cell boundaries: split it per cell. Area to the
    // right of the edge inside cell c is height × (1 − mean x offset).
    let k = d / (r - l);
    let mut s = l;
    for c in il..=ir {
        let e = ((c + 1) as f32).min(r);
        if e <= s {
            continue;
        }
        let dy = k * (e - s);
        let mid = (s + e) * 0.5 - c as f32;
        buf[c] += dy * (1.0 - mid);
        buf[c + 1] += dy * mid;
        s = e;
    }
    (il, ir + 1)
}

/// Adding this rounds a float in `[0, 2²²)` to an integer held in the low
/// mantissa bits: a branch-free, vectorisable conversion.
const ROUND_MAGIC: f32 = 12_582_912.0;

/// Prefix-sums cells `start..end` of an accumulation row in place, from
/// the running sum `sum` (giving each cell's mean winding), and returns the
/// last sum.
#[inline]
fn prefix_from(buf: &mut [f32], start: usize, end: usize, mut sum: f32) -> f32 {
    // The running sum is serial; the coverage mapping vectorises.
    for cell in &mut buf[start..end] {
        sum += *cell;
        *cell = sum;
    }
    sum
}

/// Marks the blocks of cells `lo - 1..=hi` in `touched`.
#[inline]
fn mark(touched: &mut [u64], lo: usize, hi: usize) {
    let (first, last) = (lo.saturating_sub(1) / BLOCK_CELLS, hi / BLOCK_CELLS);
    debug_assert!(first <= last && last / 64 < touched.len());
    for block in first..=last {
        touched[block / 64] |= 1 << (block % 64);
    }
}

/// The first run of set bits at or after bit `from`, as `(first, end)`
/// bit indices.
#[inline]
fn next_run(words: &[u64], from: usize) -> Option<(usize, usize)> {
    let bits = words.len() * 64;
    let find = |from: usize, set: bool| {
        let mut i = from;
        while i < bits {
            let w = if set { words[i / 64] } else { !words[i / 64] };
            let w = w & (u64::MAX << (i % 64));
            if w != 0 {
                return (i / 64) * 64 + w.trailing_zeros() as usize;
            }
            i = (i / 64 + 1) * 64;
        }
        bits
    };
    let first = find(from, true);
    (first < bits).then(|| (first, find(first, false)))
}

/// Maps mean windings to coverage through the fill rule, clearing them.
#[inline]
fn map_row(cells: &mut [f32], cov: &mut [u8], rule: FillRule) {
    match rule {
        FillRule::NonZero => map_with(cells, cov, coverage_non_zero),
        FillRule::EvenOdd => map_with(cells, cov, coverage_even_odd),
    }
}

#[inline]
fn map_with(cells: &mut [f32], cov: &mut [u8], map: impl Fn(f32) -> u8) {
    for (cell, out) in cells.iter_mut().zip(cov.iter_mut()) {
        *out = map(*cell);
        *cell = 0.0;
    }
}

#[inline]
fn coverage_non_zero(w: f32) -> u8 {
    // NaN fails `min` and becomes 1: a NaN winding cannot occur, but must
    // not produce garbage outside 0..=255 either.
    ((w.abs().min(1.0) * 255.0) + ROUND_MAGIC).to_bits() as u8
}

#[inline]
fn coverage_even_odd(w: f32) -> u8 {
    // Fold |w| into [0, 1] as the distance to the nearest even number,
    // rounding with the magic constant instead of a `floor` call.
    let a = w.abs().min(1_048_576.0);
    let even = ((a * 0.5 + ROUND_MAGIC) - ROUND_MAGIC) * 2.0;
    let v = (a - even).abs().min(1.0);
    (v * 255.0 + ROUND_MAGIC).to_bits() as u8
}

/// Reports a coverage row, splitting out long runs of empty and full
/// pixels so blitters can skip or fill them quickly.
fn emit_runs(blitter: &mut impl Blitter, y: u32, x: u32, cov: &[u8]) {
    let n = cov.len();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < n {
        let v = cov[i];
        if v != 0 && v != 255 {
            i += 1;
            continue;
        }
        let j = run_end(cov, i + 1, v);
        if j - i >= SPAN_RUN_MIN || v == 0 {
            if i > start {
                blitter.blit_row(y, x + start as u32, &cov[start..i]);
            }
            if v == 255 {
                blitter.blit_span(y, x + i as u32, (j - i) as u32, 255);
            }
            start = j;
        }
        i = j;
    }
    if start < n {
        blitter.blit_row(y, x + start as u32, &cov[start..n]);
    }
}

/// Reports cells `..end` of a row as [`emit_runs`] would report the whole
/// row, when only the stretches in `runs` (first cell, end cell, prefix
/// sum at the end) hold coverage in `cov` and the cells between them have
/// the coverage `constant` gives for the running sum. A gap with coverage
/// is written into `cov`; a gap without only separates two calls, which
/// changes nothing because `emit_runs` reports no empty pixel and ends a
/// pending row at every one.
fn emit_stretches(
    blitter: &mut impl Blitter,
    (y, x0): (u32, u32),
    cov: &mut [u8],
    runs: &[(usize, usize, f32)],
    end: usize,
    constant: impl Fn(f32) -> u8,
) {
    let mut stretch = 0usize;
    let (mut done, mut before) = (0usize, 0.0f32);
    for &(a, e, after) in runs {
        let (gap_start, gap_end) = (done.min(end), a.min(end));
        match constant(before) {
            0 => {
                if gap_end > gap_start {
                    if gap_start > stretch {
                        emit_runs(blitter, y, x0 + stretch as u32, &cov[stretch..gap_start]);
                    }
                    stretch = gap_end;
                }
            }
            c => cov[gap_start..gap_end].fill(c),
        }
        (done, before) = (e, after);
    }
    let gap_start = done.min(end);
    match constant(before) {
        0 => emit_runs(blitter, y, x0 + stretch as u32, &cov[stretch..gap_start]),
        c => {
            cov[gap_start..end].fill(c);
            emit_runs(blitter, y, x0 + stretch as u32, &cov[stretch..end]);
        }
    }
}

/// The end of the run of `v` starting at or before `from`, comparing eight
/// bytes at a time.
#[inline]
fn run_end(cov: &[u8], from: usize, v: u8) -> usize {
    let n = cov.len();
    let pattern = u64::from_ne_bytes([v; 8]);
    let mut j = from;
    while j + 8 <= n {
        let mut word = [0u8; 8];
        word.copy_from_slice(&cov[j..j + 8]);
        let different = u64::from_le_bytes(word) ^ pattern;
        if different != 0 {
            return j + (different.trailing_zeros() / 8) as usize;
        }
        j += 8;
    }
    while j < n && cov[j] == v {
        j += 1;
    }
    j
}

fn fill_rect_aa(r: Rect, blitter: &mut impl Blitter) {
    let row_start = r.y0.floor() as u32;
    let row_end = r.y1.ceil() as u32;
    let il = r.x0.floor() as u32;
    let ir = (r.x1.ceil() as u32).max(il + 1) - 1;
    let (left_cov, right_cov) = if il == ir {
        (r.x1 - r.x0, 0.0)
    } else {
        ((il + 1) as f32 - r.x0, r.x1 - ir as f32)
    };
    for y in row_start..row_end {
        let v = ((y + 1) as f32).min(r.y1) - (y as f32).max(r.y0);
        let to_u8 = |c: f32| (c * v * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        let left = to_u8(left_cov);
        if left > 0 {
            blitter.blit_span(y, il, 1, left);
        }
        if ir > il + 1 {
            let mid = to_u8(1.0);
            blitter.blit_span(y, il + 1, ir - il - 1, mid);
        }
        if ir > il {
            let right = to_u8(right_cov);
            if right > 0 {
                blitter.blit_span(y, ir, 1, right);
            }
        }
    }
}

fn fill_rect_aliased(r: Rect, blitter: &mut impl Blitter) {
    let x0 = (r.x0 - 0.5).ceil().max(0.0) as u32;
    let x1 = (r.x1 - 0.5).ceil().max(0.0) as u32;
    let y0 = (r.y0 - 0.5).ceil().max(0.0) as u32;
    let y1 = (r.y1 - 0.5).ceil().max(0.0) as u32;
    if x1 <= x0 {
        return;
    }
    for y in y0..y1 {
        blitter.blit_span(y, x0, x1 - x0, 255);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::flatten::flatten;
    use crate::geom::Transform;
    use crate::path::{Path, PathBuilder};

    /// Collects coverage into a dense grid.
    pub(crate) struct Grid {
        pub(crate) width: usize,
        pub(crate) cells: Vec<u8>,
    }

    impl Grid {
        pub(crate) fn new(width: usize, height: usize) -> Self {
            Self {
                width,
                cells: vec![0; width * height],
            }
        }

        pub(crate) fn at(&self, x: usize, y: usize) -> u8 {
            self.cells[y * self.width + x]
        }

        pub(crate) fn sum(&self) -> u64 {
            self.cells.iter().map(|&v| u64::from(v)).sum()
        }
    }

    impl Blitter for Grid {
        fn blit_row(&mut self, y: u32, x: u32, coverage: &[u8]) {
            let start = y as usize * self.width + x as usize;
            for (cell, &c) in self.cells[start..start + coverage.len()]
                .iter_mut()
                .zip(coverage)
            {
                assert_eq!(*cell, 0, "pixel reported twice");
                *cell = c;
            }
        }

        fn blit_span(&mut self, y: u32, x: u32, len: u32, coverage: u8) {
            let start = y as usize * self.width + x as usize;
            for cell in &mut self.cells[start..start + len as usize] {
                assert_eq!(*cell, 0, "pixel reported twice");
                *cell = coverage;
            }
        }
    }

    pub(crate) fn render(path: &Path, rule: FillRule, aa: bool, w: usize, h: usize) -> Grid {
        let mut r = Rasterizer::default();
        r.reset(IntRect::new(0, 0, w as i32, h as i32));
        let cull = r.clip_rect();
        flatten(path, Transform::IDENTITY, 0.1, Some(cull), &mut r);
        let mut g = Grid::new(w, h);
        r.rasterize(rule, aa, &mut g);
        g
    }

    fn rect_path(x0: f32, y0: f32, x1: f32, y1: f32) -> Path {
        PathBuilder::from_rect(Rect::from_ltrb(x0, y0, x1, y1))
    }

    #[test]
    fn exact_area_of_a_fractional_rectangle() {
        let g = render(
            &rect_path(1.25, 1.5, 3.75, 4.0),
            FillRule::NonZero,
            true,
            6,
            6,
        );
        assert_eq!(g.at(1, 1), (0.75f32 * 0.5 * 255.0 + 0.5) as u8);
        assert_eq!(g.at(2, 2), 255);
        assert_eq!(g.at(3, 3), (0.75f32 * 255.0 + 0.5) as u8);
        assert_eq!(g.at(4, 2), 0);
        assert_eq!(g.at(0, 0), 0);
    }

    #[test]
    fn triangle_area_matches_geometry() {
        let mut b = PathBuilder::new();
        b.move_to(0.0, 0.0)
            .line_to(10.0, 0.0)
            .line_to(0.0, 10.0)
            .close();
        let g = render(&b.finish(), FillRule::NonZero, true, 10, 10);
        let area = g.sum() as f64 / 255.0;
        assert!((area - 50.0).abs() < 0.1, "{area}");
        // A pixel cut through its diagonal is half covered.
        assert!((i32::from(g.at(4, 5)) - 128).abs() <= 1);
    }

    #[test]
    fn even_odd_and_non_zero_differ_on_overlap() {
        let mut b = PathBuilder::new();
        b.rect(0.0, 0.0, 6.0, 6.0).rect(2.0, 2.0, 2.0, 2.0);
        let p = b.finish();
        assert_eq!(render(&p, FillRule::NonZero, true, 8, 8).at(3, 3), 255);
        assert_eq!(render(&p, FillRule::EvenOdd, true, 8, 8).at(3, 3), 0);
        assert_eq!(render(&p, FillRule::EvenOdd, false, 8, 8).at(3, 3), 0);
        assert_eq!(render(&p, FillRule::EvenOdd, false, 8, 8).at(1, 1), 255);
    }

    #[test]
    fn shapes_outside_and_partially_outside() {
        // Mostly off to the left: winding is still carried in.
        let g = render(
            &rect_path(-1e6, 1.0, 2.5, 3.0),
            FillRule::NonZero,
            true,
            6,
            6,
        );
        assert_eq!(g.at(0, 1), 255);
        assert_eq!(g.at(2, 2), 128);
        assert_eq!(g.at(3, 2), 0);
        // Huge coordinates.
        let g = render(
            &rect_path(-1e30, -1e30, 1e30, 1e30),
            FillRule::NonZero,
            true,
            4,
            4,
        );
        assert_eq!(g.sum(), 16 * 255);
        let g = render(
            &rect_path(10.0, 10.0, 20.0, 20.0),
            FillRule::NonZero,
            true,
            4,
            4,
        );
        assert_eq!(g.sum(), 0);
    }

    #[test]
    fn rect_fast_path_matches_path_fill() {
        let rect = Rect::from_ltrb(1.3, 0.7, 7.6, 5.2);
        for aa in [true, false] {
            let mut r = Rasterizer::default();
            r.reset(IntRect::new(0, 0, 10, 8));
            let mut fast = Grid::new(10, 8);
            r.fill_rect(rect, aa, &mut fast);
            let slow = render(&PathBuilder::from_rect(rect), FillRule::NonZero, aa, 10, 8);
            for (a, b) in fast.cells.iter().zip(&slow.cells) {
                assert!((i32::from(*a) - i32::from(*b)).abs() <= 1, "{a} {b}");
            }
        }
    }
}
