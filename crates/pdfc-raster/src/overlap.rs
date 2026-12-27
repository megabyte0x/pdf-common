//! Exact coverage where the signed-area method is not exact.
//!
//! The area accumulation in [`crate::raster`] yields the *mean* winding
//! number of each pixel and maps it through the fill rule. That equals the
//! true coverage (the mean of the fill rule applied to the winding) exactly
//! when the winding inside the pixel takes at most two values, because any
//! function is affine on two points. Three or more values (windings 0, 1
//! and 2 where contours overlap, or −1, 0 and +1 where edges cross) need
//! the rule applied point by point.
//!
//! Inside a pixel the winding changes only across the edge pieces that
//! touch it, horizontal ones included. One piece, a chain of pieces that
//! continue one another, or two opposite pieces side by side give at most
//! two values; any other pair, and any third piece, *flags* the pixel
//! ([`Flagger`], fed while the pieces are accumulated).
//!
//! Flagged pixels are recomputed exactly ([`Refiner::refine_row`]): the
//! row is cut into horizontal bands at every piece end, every crossing of
//! two pieces and every crossing of the span's sides. Within a band no
//! piece starts, ends or changes order, so the covered set is bounded by
//! the pieces where the fill rule's verdict flips; their exact signed
//! areas (entering +1, leaving −1) are the exact coverage.

use crate::path::FillRule;
use crate::raster::{BAND_ROWS, accumulate_piece};

/// Pieces in one span beyond which crossings are not searched and the span
/// is cut into [`FALLBACK_BANDS`] uniform bands instead.
const SPAN_PIECES_MAX: usize = 32;
/// Band boundaries beyond which the uniform bands are used.
const BREAKS_MAX: usize = 512;
/// Uniform bands of the fallback (approximate, but bounded work).
const FALLBACK_BANDS: usize = 16;

/// One edge piece inside a pixel row, `y0 <= y1`, coordinates relative to
/// the clip origin; `y0 == y1` for horizontal edges (with `dir` 0).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Piece {
    pub(crate) x0: f32,
    pub(crate) y0: f32,
    pub(crate) x1: f32,
    pub(crate) y1: f32,
    pub(crate) dir: f32,
}

impl Piece {
    fn sloped(&self) -> bool {
        self.y1 > self.y0
    }

    /// x at height `y` (clamped to the piece's height).
    fn x_at(&self, y: f32) -> f32 {
        if y <= self.y0 {
            self.x0
        } else if y >= self.y1 {
            self.x1
        } else {
            self.x0 + (self.x1 - self.x0) * ((y - self.y0) / (self.y1 - self.y0))
        }
    }

    /// Whether the two meet at an end without overlapping: the end of one
    /// is the start of the other, or a horizontal piece ends where the
    /// other ends or starts.
    fn chained(&self, other: &Self) -> bool {
        let ends = |p: &Self| [(p.x0, p.y0), (p.x1, p.y1)];
        if self.sloped() && other.sloped() {
            ends(self)[1] == ends(other)[0] || ends(other)[1] == ends(self)[0]
        } else {
            ends(self).iter().any(|e| ends(other).contains(e))
        }
    }

    fn cells(&self, last: usize) -> (usize, usize) {
        let (l, r) = if self.x0 <= self.x1 {
            (self.x0, self.x1)
        } else {
            (self.x1, self.x0)
        };
        ((l as usize).min(last), (r as usize).min(last))
    }
}

/// Where in `[lo, hi]` two pieces that overlap in height cross, if they
/// do (strictly, not at an end).
fn crossing(a: &Piece, b: &Piece, lo: f32, hi: f32) -> Option<f32> {
    let d0 = a.x_at(lo) - b.x_at(lo);
    let d1 = a.x_at(hi) - b.x_at(hi);
    (d0 * d1 < 0.0).then_some(lo + (hi - lo) * (d0 / (d0 - d1)))
}

/// Whether a pixel shared by `a` and `b` may hold three windings.
#[allow(clippy::float_cmp, reason = "directions are exactly ±1")]
fn mixes(a: &Piece, b: &Piece) -> bool {
    let (lo, hi) = (a.y0.max(b.y0), a.y1.min(b.y1));
    if a.sloped() && b.sloped() && hi > lo {
        // Side by side: w, w + da, w + da + db. Opposite directions give
        // two values unless the pieces cross and swap order.
        return a.dir == b.dir || crossing(a, b, lo, hi).is_some();
    }
    !a.chained(b)
}

/// A cell's state in the [`Flagger`]: the first and the latest piece
/// noted in it (index + 1, 0 for none); the first marked with [`CHAIN`]
/// once a third piece continued the latest, or [`FLAGGED`].
type CellState = [u32; 2];
const FLAGGED: u32 = u32::MAX;
/// Marks a cell whose pieces (three or more) continue one another; they
/// are all listed in [`Flagger::touching`].
const CHAIN: u32 = 1 << 31;

/// Flags the cells of each band row that need refinement, as pieces are
/// added: a cell's second piece is checked against its first ([`mixes`]);
/// a later one must continue the latest and not mix with the first (a
/// curve crossing the pixel splits it in two), or it flags the cell. It
/// keeps the pieces of two-piece cells, and lists every piece of the
/// others.
#[derive(Debug, Default)]
pub(crate) struct Flagger {
    cells: Vec<CellState>,
    stride: usize,
    flags: [Vec<(usize, usize)>; BAND_ROWS],
    /// `(cell, piece + 1)` for the pieces of flagged and chain cells.
    touching: [Vec<(u32, u32)>; BAND_ROWS],
    /// The range of cells noted in each row, to clear them afterwards.
    noted: [(usize, usize); BAND_ROWS],
}

impl Flagger {
    /// Prepares for rows of `width` cells (cell `width` takes pieces on
    /// the right side).
    pub(crate) fn reset(&mut self, width: usize) {
        let stride = width + 1;
        if self.stride != stride || self.cells.len() != stride * BAND_ROWS {
            self.stride = stride;
            self.cells.clear();
            self.cells.resize(stride * BAND_ROWS, [0, 0]);
        }
        for row in 0..BAND_ROWS {
            self.clear_row(row);
        }
    }

    /// Notes piece `k` of `pieces`, the pieces of band row `row`.
    #[inline]
    pub(crate) fn note(&mut self, row: usize, pieces: &[Piece], k: usize) {
        let p = &pieces[k];
        let (l, r) = p.cells(self.stride - 1);
        let noted = &mut self.noted[row];
        *noted = (noted.0.min(l), noted.1.max(r));
        // A row cannot hold 2³¹ pieces (they would take 40 GB).
        let id = u32::try_from(k + 1).map_or(CHAIN - 1, |i| i.min(CHAIN - 1));
        let base = row * self.stride;
        let cells = &mut self.cells[base + l..=base + r];
        if cells[0][0] == 0 && l == r {
            cells[0] = [id, 0];
            return;
        }
        for (offset, cell) in cells.iter_mut().enumerate() {
            let c = l + offset;
            let touching = &mut self.touching[row];
            let c32 = c as u32;
            let piece = |id: u32| pieces.get((id & !CHAIN) as usize - 1);
            let flag = match *cell {
                [0, _] => {
                    *cell = [id, 0];
                    false
                }
                [FLAGGED, _] => {
                    touching.push((c32, id));
                    false
                }
                [first, 0] => match piece(first) {
                    Some(o) if !mixes(o, p) => {
                        cell[1] = id;
                        false
                    }
                    _ => {
                        touching.extend([(c32, first), (c32, id)]);
                        true
                    }
                },
                [first, latest] => {
                    if first & CHAIN == 0 {
                        touching.extend([(c32, first), (c32, latest)]);
                    }
                    touching.push((c32, id));
                    // The cell keeps the tails of (at most) two runs; the
                    // piece must extend one and not mix with the other.
                    let extends = |run: &Piece, other: &Piece| {
                        run.sloped() && p.sloped() && run.chained(p) && !mixes(other, p)
                    };
                    match (piece(first), piece(latest)) {
                        (Some(f), Some(l)) if extends(l, f) => {
                            *cell = [first | CHAIN, id];
                            false
                        }
                        (Some(f), Some(l)) if extends(f, l) => {
                            *cell = [id | CHAIN, latest];
                            false
                        }
                        _ => true,
                    }
                }
            };
            if flag {
                *cell = [FLAGGED, 0];
                let flags = &mut self.flags[row];
                match flags.last_mut() {
                    Some(last) if last.1 + 1 == c => last.1 = c,
                    _ => flags.push((c, c)),
                }
            }
        }
    }

    /// Whether row `row` has flagged cells.
    pub(crate) fn any(&self, row: usize) -> bool {
        !self.flags[row].is_empty()
    }

    /// Forgets row `row`.
    pub(crate) fn clear_row(&mut self, row: usize) {
        self.clear_row_of(row, &[]);
    }

    /// Forgets row `row`, whose noted pieces are `pieces` (or unknown when
    /// empty): where they are few for the width they span, only their
    /// cells are cleared instead of the whole span.
    pub(crate) fn clear_row_of(&mut self, row: usize, pieces: &[Piece]) {
        /// Span cells per piece above which clearing goes piece by piece.
        const CELLS_PER_PIECE_MAX: usize = 16;
        /// Spans shorter than this are cleared whole (a short fill is
        /// cheaper than visiting the pieces).
        const SPAN_CELLS_MIN: usize = 512;
        let (l, r) = self.noted[row];
        if l <= r {
            let base = row * self.stride;
            let last = self.stride - 1;
            let sparse =
                r - l > SPAN_CELLS_MIN.max(pieces.len().saturating_mul(CELLS_PER_PIECE_MAX));
            if !pieces.is_empty() && sparse {
                for p in pieces {
                    let (pl, pr) = p.cells(last);
                    self.cells[base + pl..=base + pr].fill([0, 0]);
                }
                debug_assert!(self.cells[base + l..=base + r].iter().all(|c| *c == [0, 0]));
            } else {
                self.cells[base + l..=base + r].fill([0, 0]);
            }
        }
        self.noted[row] = (usize::MAX, 0);
        self.flags[row].clear();
        self.touching[row].clear();
    }

    fn cell(&self, row: usize, c: usize) -> CellState {
        self.cells[row * self.stride + c]
    }
}

/// Sorts and merges overlapping or adjacent ranges in place.
fn merge(ranges: &mut Vec<(usize, usize)>) {
    ranges.sort_unstable();
    let mut w = 0usize;
    for i in 0..ranges.len() {
        let (l, r) = ranges[i];
        if w > 0 && l <= ranges[w - 1].1 + 1 {
            ranges[w - 1].1 = ranges[w - 1].1.max(r);
        } else {
            ranges[w] = (l, r);
            w += 1;
        }
    }
    ranges.truncate(w);
}

#[inline]
fn inside(winding: f32, rule: FillRule) -> bool {
    match rule {
        FillRule::NonZero => winding != 0.0,
        FillRule::EvenOdd => (winding.abs() as i64) % 2 == 1,
    }
}

/// One row and its fill rule, as seen by the refinement.
#[derive(Clone, Copy)]
pub(crate) struct Row<'a> {
    pub(crate) pieces: &'a [Piece],
    pub(crate) top: f32,
    pub(crate) rule: FillRule,
}

/// Scratch buffers for exact recomputation of flagged cells.
#[derive(Debug, Default)]
pub(crate) struct Refiner {
    /// Spans to recompute: first and last cell, and the winding left of
    /// the first cell (constant over the row's height).
    spans: Vec<(usize, usize, f32)>,
    /// Pieces of each span: `members[starts[k]..starts[k + 1]]`.
    members: Vec<u32>,
    starts: Vec<usize>,
    touching: Vec<u64>,
    /// Scratch for the row's merged flagged ranges.
    ranges: Vec<(usize, usize)>,
    /// Winding along the current span's left side.
    base: f32,
    lines: Vec<Line>,
    breaks: Vec<f32>,
    cross: Vec<(f32, usize)>,
    acc: Vec<f32>,
}

impl Refiner {
    /// Plans the recomputation of row `row`'s flagged cells below `end`.
    /// `sums` holds the row's prefix sums (mean windings) for cells
    /// `sum_lo..end`; cells before `sum_lo` have winding 0.
    pub(crate) fn plan(
        &mut self,
        flagger: &Flagger,
        row: usize,
        sums: &[f32],
        sum_lo: usize,
        end: usize,
    ) {
        self.spans.clear();
        self.members.clear();
        self.starts.clear();
        let mut flags = core::mem::take(&mut self.ranges);
        flags.clear();
        flags.extend_from_slice(&flagger.flags[row]);
        merge(&mut flags);
        for &(lo, hi) in &flags {
            let hi = hi.min(end.saturating_sub(1));
            if lo > hi {
                break;
            }
            // Walk left to an empty cell: the winding there is constant,
            // so it is exactly the cell's mean winding.
            let mut first = lo;
            loop {
                if first == 0 {
                    self.spans.push((first, hi, 0.0));
                    break;
                }
                match flagger.cell(row, first - 1) {
                    [0, _] => {
                        let e = first - 1;
                        let w = if e >= sum_lo { sums[e].round() } else { 0.0 };
                        self.spans.push((first, hi, w));
                        break;
                    }
                    [FLAGGED, _] => {
                        // Reached the previous span: join it.
                        if let Some(prev) = self.spans.pop() {
                            self.spans.push((prev.0, hi, prev.2));
                        }
                        break;
                    }
                    _ => first -= 1,
                }
            }
        }
        self.ranges = flags;
        self.gather(flagger, row);
    }

    /// Lists the pieces touching each span, from the flagger's records.
    fn gather(&mut self, flagger: &Flagger, row: usize) {
        self.touching.clear();
        self.touching.extend(
            flagger.touching[row]
                .iter()
                .map(|&(c, id)| u64::from(c) << 32 | u64::from(id)),
        );
        self.touching.sort_unstable();
        let mut t = 0usize;
        for k in 0..self.spans.len() {
            let (lo, hi, _) = self.spans[k];
            let start = self.members.len();
            self.starts.push(start);
            for c in lo..=hi {
                match flagger.cell(row, c) {
                    [first, _] if first & CHAIN != 0 => {
                        while let Some(&e) = self.touching.get(t) {
                            let cell = (e >> 32) as usize;
                            if cell > c {
                                break;
                            }
                            if cell == c {
                                self.members.push(e as u32);
                            }
                            t += 1;
                        }
                    }
                    [first, latest] => {
                        self.members
                            .extend([first, latest].iter().filter(|&&i| i != 0));
                    }
                }
            }
            self.members[start..].sort_unstable();
            let mut w = start;
            for i in start..self.members.len() {
                if i == start || self.members[i] != self.members[w - 1] {
                    self.members[w] = self.members[i];
                    w += 1;
                }
            }
            self.members.truncate(w);
        }
        self.starts.push(self.members.len());
    }

    /// Rewrites the coverage of the planned spans in `cov` (indexed from
    /// `cov_start`).
    pub(crate) fn refine(&mut self, row: Row<'_>, cov: &mut [u8], cov_start: usize) {
        for k in 0..self.spans.len() {
            let (lo, hi, base) = self.spans[k];
            self.base = base;
            self.refine_span(row, k, lo, hi);
            let Some(out) = hi
                .checked_sub(cov_start)
                .and_then(|h| cov.get_mut(lo.saturating_sub(cov_start)..=h))
            else {
                continue;
            };
            let skip = cov_start.saturating_sub(lo);
            let mut sum = 0.0f32;
            for (i, a) in self.acc[..=hi - lo].iter().enumerate() {
                sum += *a;
                if i >= skip {
                    out[i - skip] = (sum.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                }
            }
        }
    }

    /// Computes the exact coverage of cells `lo..=hi`, touched by the
    /// members of span `k`, into `self.acc` (signed areas to prefix-sum).
    fn refine_span(&mut self, row: Row<'_>, k: usize, lo: usize, hi: usize) {
        let (left, right) = (lo as f32, (hi + 1) as f32);
        self.lines.clear();
        for &id in &self.members[self.starts[k]..self.starts[k + 1]] {
            let Some(p) = row.pieces.get(id as usize - 1).filter(|p| p.sloped()) else {
                continue;
            };
            self.lines.push(Line {
                x0: p.x0 - left,
                y0: p.y0,
                y1: p.y1,
                dxdy: (p.x1 - p.x0) / (p.y1 - p.y0),
                dir: p.dir,
            });
        }
        self.collect_breaks(row.top, right - left);
        self.acc.clear();
        self.acc.resize(hi - lo + 3, 0.0);
        for b in 1..self.breaks.len() {
            let (ya, yb) = (self.breaks[b - 1], self.breaks[b]);
            if yb > ya {
                self.band(row.rule, ya, yb, right - left);
            }
        }
    }

    /// Band boundaries: the row's top and bottom, and where span pieces
    /// end, cross each other or cross a side (at 0 and `width`).
    fn collect_breaks(&mut self, top: f32, width: f32) {
        let bottom = top + 1.0;
        let breaks = &mut self.breaks;
        breaks.clear();
        breaks.extend([top, bottom]);
        let mut add = |y: f32| {
            if y > top && y < bottom {
                breaks.push(y);
            }
        };
        for l in &self.lines {
            add(l.y0);
            add(l.y1);
            if l.dxdy != 0.0 {
                for side in [0.0, width] {
                    let y = l.y0 + (side - l.x0) / l.dxdy;
                    if y > l.y0 && y < l.y1 {
                        add(y);
                    }
                }
            }
        }
        if self.lines.len() <= SPAN_PIECES_MAX {
            for (n, a) in self.lines.iter().enumerate() {
                for b in &self.lines[n + 1..] {
                    let (lo, hi) = (a.y0.max(b.y0), a.y1.min(b.y1));
                    if hi > lo {
                        let d0 = a.x_at(lo) - b.x_at(lo);
                        let d1 = a.x_at(hi) - b.x_at(hi);
                        if d0 * d1 < 0.0 {
                            add(lo + (hi - lo) * (d0 / (d0 - d1)));
                        }
                    }
                }
            }
        }
        if self.lines.len() > SPAN_PIECES_MAX || breaks.len() > BREAKS_MAX {
            breaks.clear();
            let step = 1.0 / FALLBACK_BANDS as f32;
            breaks.extend((0..=FALLBACK_BANDS).map(|k| top + k as f32 * step));
            return;
        }
        if breaks.len() > 2 {
            insertion_sort(breaks, |a, b| a < b);
            breaks.dedup();
        }
    }

    /// Adds the covered area of band `[ya, yb]` to `self.acc`; pieces are
    /// clamped to the span `[0, width]`.
    #[allow(
        clippy::manual_midpoint,
        reason = "coordinates are bounded, and this is a hot loop"
    )]
    fn band(&mut self, rule: FillRule, ya: f32, yb: f32, width: f32) {
        let ym = (ya + yb) * 0.5;
        self.cross.clear();
        for (i, l) in self.lines.iter().enumerate() {
            if l.y0 <= ym && ym < l.y1 {
                self.cross.push((l.x_at(ym).clamp(0.0, width), i));
            }
        }
        insertion_sort(&mut self.cross, |a, b| a.0 < b.0);
        let h = yb - ya;
        let mut winding = self.base;
        let mut state = inside(winding, rule);
        if state {
            accumulate_piece(&mut self.acc, 0.0, 0.0, h);
        }
        for &(_, i) in &self.cross {
            let l = &self.lines[i];
            winding += l.dir;
            let now = inside(winding, rule);
            if now != state {
                let xa = l.x_at(ya).clamp(0.0, width);
                let xb = l.x_at(yb).clamp(0.0, width);
                accumulate_piece(&mut self.acc, xa, xb, if now { h } else { -h });
                state = now;
            }
        }
    }
}

/// A span piece with its slope, x relative to the span's left side.
#[derive(Clone, Copy, Debug)]
struct Line {
    x0: f32,
    y0: f32,
    y1: f32,
    dxdy: f32,
    dir: f32,
}

impl Line {
    #[inline]
    fn x_at(&self, y: f32) -> f32 {
        self.x0 + (y - self.y0) * self.dxdy
    }
}

/// Sorts a short slice (the lists here hold a handful of items, where an
/// insertion sort beats the general one); `less` must be a strict order.
fn insertion_sort<T: Copy>(v: &mut [T], less: impl Fn(&T, &T) -> bool) {
    for i in 1..v.len() {
        let x = v[i];
        let mut j = i;
        while j > 0 && less(&x, &v[j - 1]) {
            v[j] = v[j - 1];
            j -= 1;
        }
        v[j] = x;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::float_cmp)]
mod tests {
    use super::*;

    fn piece(x0: f32, y0: f32, x1: f32, y1: f32, dir: f32) -> Piece {
        Piece {
            x0,
            y0,
            x1,
            y1,
            dir,
        }
    }

    fn flags_in(pieces: &[Piece], width: usize) -> Vec<(usize, usize)> {
        let mut f = Flagger::default();
        f.reset(width);
        for k in 0..pieces.len() {
            f.note(0, pieces, k);
        }
        let mut out = f.flags[0].clone();
        merge(&mut out);
        f.clear_row(0);
        assert!(f.cells.iter().all(|c| *c == [0, 0]));
        out
    }

    fn flags(pieces: &[Piece]) -> Vec<(usize, usize)> {
        flags_in(pieces, 100)
    }

    /// Refines a row whose cells left of the pieces have winding 0.
    fn refine(pieces: &[Piece], cells: usize, rule: FillRule) -> Vec<u8> {
        let mut f = Flagger::default();
        f.reset(cells);
        for k in 0..pieces.len() {
            f.note(0, pieces, k);
        }
        let mut cov = vec![0u8; cells];
        let row = Row {
            pieces,
            top: 0.0,
            rule,
        };
        let mut r = Refiner::default();
        r.plan(&f, 0, &vec![0.0; cells], cells, cells);
        r.refine(row, &mut cov, 0);
        cov
    }

    #[test]
    fn ranges_merge() {
        let mut r = vec![(5, 6), (1, 2), (3, 3), (10, 12), (11, 11)];
        merge(&mut r);
        assert_eq!(r, vec![(1, 3), (5, 6), (10, 12)]);
    }

    #[test]
    fn flagging() {
        // Consecutive pieces of one edge: not flagged.
        let chain = [
            piece(3.2, 0.0, 3.5, 0.5, 1.0),
            piece(3.5, 0.5, 3.9, 1.0, 1.0),
        ];
        assert_eq!(flags(&chain), []);
        // Unconnected pieces at different heights: flagged.
        let gap = [
            piece(3.2, 0.0, 3.5, 0.5, 1.0),
            piece(3.6, 0.5, 3.9, 1.0, 1.0),
        ];
        assert_eq!(flags(&gap), vec![(3, 3)]);
        // Two pieces of one direction side by side: flagged.
        let same = [
            piece(3.2, 0.0, 3.5, 1.0, 1.0),
            piece(3.6, 0.2, 3.9, 0.8, 1.0),
        ];
        assert_eq!(flags(&same), vec![(3, 3)]);
        // Opposite directions side by side (a thin sliver): not flagged;
        // crossing each other: flagged.
        let sliver = [
            piece(3.2, 0.0, 3.3, 1.0, 1.0),
            piece(3.6, 0.0, 3.5, 1.0, -1.0),
        ];
        assert_eq!(flags(&sliver), []);
        let cross = [
            piece(3.2, 0.0, 3.8, 1.0, 1.0),
            piece(3.8, 0.0, 3.2, 1.0, -1.0),
        ];
        assert_eq!(flags(&cross), vec![(3, 3)]);
        // A horizontal edge through a piece: flagged; ending at it: not.
        let through = [
            piece(3.5, 0.0, 3.5, 1.0, 1.0),
            piece(1.0, 0.5, 8.0, 0.5, 0.0),
        ];
        assert_eq!(flags(&through), vec![(3, 3)]);
        let corner = [
            piece(3.5, 0.5, 3.5, 1.0, 1.0),
            piece(3.5, 0.5, 8.0, 0.5, 0.0),
        ];
        assert_eq!(flags(&corner), []);
    }

    #[test]
    fn overlapping_squares_are_exact() {
        // Two unit-height pieces of the same direction at x = 2.5 and 2.75
        // with their right sides far away: the winding is 1 on [2.5, 2.75)
        // and 2 after.
        let pieces = [
            piece(2.5, 0.0, 2.5, 1.0, 1.0),
            piece(2.75, 0.0, 2.75, 1.0, 1.0),
        ];
        assert_eq!(refine(&pieces, 4, FillRule::NonZero)[2], 128);
        assert_eq!(refine(&pieces, 4, FillRule::EvenOdd)[2], 64);
    }

    #[test]
    fn crossing_pieces_are_exact() {
        // A side at x = 0.5 and an X of two downward-running arms in cell 1:
        // the winding is 1 left of the arms, 0 between them and −1 right
        // of both. Non-zero leaves out only the region between the arms,
        // two triangles of 1/4 each.
        let pieces = [
            piece(0.5, 0.0, 0.5, 1.0, 1.0),
            piece(1.0, 0.0, 2.0, 1.0, -1.0),
            piece(2.0, 0.0, 1.0, 1.0, -1.0),
        ];
        assert_eq!(refine(&pieces, 4, FillRule::NonZero)[1], 128);
    }

    #[test]
    fn horizontal_steps_are_exact() {
        // Two left sides at x = 0, starting at y = 0.3 and 0.6 (rectangles
        // whose top edges cross cell 5 horizontally): windings 0, 1, 2.
        let pieces = [
            piece(0.0, 0.3, 0.0, 1.0, 1.0),
            piece(0.0, 0.6, 0.0, 1.0, 1.0),
            piece(0.0, 0.3, 10.0, 0.3, 0.0),
            piece(0.0, 0.6, 10.0, 0.6, 0.0),
        ];
        assert!(refine(&pieces, 10, FillRule::NonZero)[5].abs_diff(179) <= 1);
        assert!(refine(&pieces, 10, FillRule::EvenOdd)[5].abs_diff(77) <= 1);
    }
}
