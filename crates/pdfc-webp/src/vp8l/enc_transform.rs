//! Forward transforms for the VP8L encoder (section 4 of the lossless
//! bitstream specification): subtract green, predictor with a per-tile
//! mode search, cross colour with a per-tile multiplier search, and
//! colour indexing.

use super::huffman_enc::entropy_bits;
use super::subsample_size;
use super::transform::{
    ARGB_BLACK, average2, clamp_add_subtract_full, clamp_add_subtract_half, color_delta, select,
    sub_pixels,
};

/// Subtracts green from red and blue.
pub(crate) fn subtract_green(argb: &mut [u32]) {
    for p in argb {
        let g = (*p >> 8) & 0xff;
        let rb = (*p & 0x00ff_00ff) | 0xff00_ff00;
        let rb = rb.wrapping_sub(g << 16 | g) & 0x00ff_00ff;
        *p = (*p & 0xff00_ff00) | rb;
    }
}

/// Residuals of row `y`, pixels `x0..x1`, against the predictions of
/// `mode` from the original pixels (which the decoder will have
/// reconstructed exactly), written to `out`.
fn residual_span(
    argb: &[u32],
    width: usize,
    y: usize,
    x0: usize,
    x1: usize,
    mode: u32,
    out: &mut [u32],
) {
    debug_assert!(x0 < x1 && x1 <= width && out.len() == x1 - x0);
    let row = &argb[y * width..(y + 1) * width];
    if y == 0 {
        for (x, o) in (x0..x1).zip(out.iter_mut()) {
            let pred = if x == 0 { ARGB_BLACK } else { row[x - 1] };
            *o = sub_pixels(row[x], pred);
        }
        return;
    }
    let (out, start) = if x0 == 0 {
        out[0] = sub_pixels(row[0], argb[(y - 1) * width]);
        (&mut out[1..], 1)
    } else {
        (out, x0)
    };
    if start >= x1 {
        return;
    }
    // Top row with one pixel either side; the top-right of the last pixel
    // is the first pixel of the current row.
    let above = &argb[(y - 1) * width..y * width];
    let top_right_last = if x1 == width { row[0] } else { above[x1] };
    let span = Span {
        row: &row[start - 1..x1],
        top: &above[start - 1..x1],
        top_right_last,
    };
    match mode {
        1 => span.residuals(out, |l, _, _, _| l),
        2 => span.residuals(out, |_, t, _, _| t),
        3 => span.residuals(out, |_, _, _, tr| tr),
        4 => span.residuals(out, |_, _, tl, _| tl),
        5 => span.residuals(out, |l, t, _, tr| average2(average2(l, tr), t)),
        6 => span.residuals(out, |l, _, tl, _| average2(l, tl)),
        7 => span.residuals(out, |l, t, _, _| average2(l, t)),
        8 => span.residuals(out, |_, t, tl, _| average2(tl, t)),
        9 => span.residuals(out, |_, t, _, tr| average2(t, tr)),
        10 => span.residuals(out, |l, t, tl, tr| {
            average2(average2(l, tl), average2(t, tr))
        }),
        11 => span.residuals(out, |l, t, tl, _| select(l, t, tl)),
        12 => span.residuals(out, |l, t, tl, _| clamp_add_subtract_full(l, t, tl)),
        13 => span.residuals(out, |l, t, tl, _| clamp_add_subtract_half(l, t, tl)),
        _ => span.residuals(out, |_, _, _, _| ARGB_BLACK),
    }
}

/// A run of interior pixels with their neighbours: `row[0]` and `top[0]`
/// are the left and top-left of the first pixel.
struct Span<'a> {
    row: &'a [u32],
    top: &'a [u32],
    top_right_last: u32,
}

impl Span<'_> {
    #[allow(clippy::inline_always)]
    #[inline(always)]
    fn residuals(&self, out: &mut [u32], pred: impl Fn(u32, u32, u32, u32) -> u32) {
        let n = self.row.len() - 1;
        debug_assert_eq!(out.len(), n);
        for (i, o) in out[..n - 1].iter_mut().enumerate() {
            let p = pred(self.row[i], self.top[i + 1], self.top[i], self.top[i + 2]);
            *o = sub_pixels(self.row[i + 1], p);
        }
        let i = n - 1;
        let p = pred(
            self.row[i],
            self.top[i + 1],
            self.top[i],
            self.top_right_last,
        );
        out[i] = sub_pixels(self.row[i + 1], p);
    }
}

/// How the predictor mode of each tile is chosen.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PredictorSearch {
    pub bits: u32,
    /// Candidate modes.
    pub modes: &'static [u32],
    /// Score modes by an entropy model of the residuals rather than by
    /// their magnitude.
    pub entropy: bool,
}

pub(crate) const MODES_ALL: [u32; 14] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13];
pub(crate) const MODES_FEW: [u32; 4] = [1, 2, 11, 12];

/// Per-channel bit cost of each residual value, refreshed from the
/// residuals chosen so far.
struct CostModel {
    counts: [[u32; 256]; 4],
    bits: [[f32; 256]; 4],
}

impl CostModel {
    fn new() -> Self {
        let mut bits = [[0f32; 256]; 4];
        for table in &mut bits {
            for (v, slot) in table.iter_mut().enumerate() {
                let magnitude = f32::from((v as u8 as i8).unsigned_abs());
                *slot = 1.0 + 2.0 * (1.0 + magnitude).log2();
            }
        }
        Self {
            counts: [[0; 256]; 4],
            bits,
        }
    }

    fn refresh(&mut self) {
        for (table, counts) in self.bits.iter_mut().zip(&self.counts) {
            let total: u32 = counts.iter().sum();
            let log_total = ((total + 256) as f32).log2();
            for (slot, &c) in table.iter_mut().zip(counts) {
                *slot = log_total - ((c + 1) as f32).log2();
            }
        }
    }

    #[inline]
    fn cost(&self, residual: u32) -> f32 {
        self.bits[0][(residual >> 24) as usize]
            + self.bits[1][((residual >> 16) & 0xff) as usize]
            + self.bits[2][((residual >> 8) & 0xff) as usize]
            + self.bits[3][(residual & 0xff) as usize]
    }

    #[inline]
    fn add(&mut self, residual: u32) {
        self.counts[0][(residual >> 24) as usize] += 1;
        self.counts[1][((residual >> 16) & 0xff) as usize] += 1;
        self.counts[2][((residual >> 8) & 0xff) as usize] += 1;
        self.counts[3][(residual & 0xff) as usize] += 1;
    }
}

#[inline]
fn magnitude_cost(residual: u32) -> f32 {
    let m = |v: u32| u32::from((v as u8 as i8).unsigned_abs());
    (m(residual >> 24) + m(residual >> 16) + m(residual >> 8) + m(residual)) as f32
}

/// Chooses a mode per tile and replaces `argb` by the residuals.
/// Returns the mode image (mode in the green channel).
pub(crate) fn apply_predictor(
    argb: &mut Vec<u32>,
    width: usize,
    height: usize,
    search: PredictorSearch,
) -> Vec<u32> {
    let bits = search.bits;
    let (tiles_x, tiles_y) = (subsample_size(width, bits), subsample_size(height, bits));
    let mut modes = vec![ARGB_BLACK; tiles_x * tiles_y];
    let mut residual = vec![0u32; argb.len()];
    let mut model = CostModel::new();
    let mut scratch = vec![0u32; 1 << bits];
    for ty in 0..tiles_y {
        let (y0, y1) = (ty << bits, ((ty + 1) << bits).min(height));
        for tx in 0..tiles_x {
            let (x0, x1) = (tx << bits, ((tx + 1) << bits).min(width));
            let tile_w = x1 - x0;
            let mut best = (f32::MAX, 0u32);
            for &mode in search.modes {
                let mut cost = 0f32;
                for y in y0..y1 {
                    residual_span(argb, width, y, x0, x1, mode, &mut scratch[..tile_w]);
                    cost += if search.entropy {
                        scratch[..tile_w]
                            .iter()
                            .map(|&r| model.cost(r))
                            .sum::<f32>()
                    } else {
                        scratch[..tile_w]
                            .iter()
                            .map(|&r| magnitude_cost(r))
                            .sum::<f32>()
                    };
                    // Every remaining row has nonnegative cost. Ties keep the first mode.
                    if cost >= best.0 {
                        break;
                    }
                }
                if cost < best.0 {
                    best = (cost, mode);
                }
            }
            let mode = best.1;
            modes[ty * tiles_x + tx] = ARGB_BLACK | mode << 8;
            for y in y0..y1 {
                let out = &mut residual[y * width + x0..y * width + x1];
                residual_span(argb, width, y, x0, x1, mode, out);
                for &r in out.iter() {
                    model.add(r);
                }
            }
        }
        if search.entropy {
            model.refresh();
        }
    }
    *argb = residual;
    modes
}

/// How the cross-colour multipliers of each tile are chosen.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CrossColorSearch {
    pub bits: u32,
    /// Distance between coarse candidates.
    pub step: i32,
}

/// Bits of a tile channel after removing `multiplier * source`.
fn channel_cost(
    target: &[u8],
    source: &[u8],
    multiplier: i8,
    base: &[i32],
    histogram: &mut [u32; 256],
) -> f64 {
    histogram.fill(0);
    for ((&t, &s), &b) in target.iter().zip(source).zip(base) {
        let v = i32::from(t) - b - color_delta(multiplier as u8, s);
        histogram[(v & 0xff) as usize] += 1;
    }
    entropy_bits(histogram)
}

/// The multiplier minimising the channel cost, near `previous` or by a
/// coarse-then-fine search.
fn best_multiplier(target: &[u8], source: &[u8], base: &[i32], previous: i8, step: i32) -> i8 {
    // A constant source only rotates the residual histogram.
    if source.iter().all(|&s| s == source[0]) {
        return previous;
    }
    let mut histogram = [0u32; 256];
    // Keeping the previous tile's value makes the transform image cheaper.
    let bias = 2.0 + target.len() as f64 / 256.0;
    let score = |m: i8, h: &mut [u32; 256]| {
        let c = channel_cost(target, source, m, base, h);
        if m == previous { c - bias } else { c }
    };
    let mut best = (score(previous, &mut histogram), previous);
    let mut m = -128 + (128 % step);
    while m <= 127 {
        let s = score(m as i8, &mut histogram);
        if s < best.0 {
            best = (s, m as i8);
        }
        m += step;
    }
    // Refine around the best coarse candidate, halving the distance.
    let mut d = step / 2;
    while d >= 1 {
        let center = i32::from(best.1);
        for m in [center - d, center + d] {
            if (-128..=127).contains(&m) {
                let s = score(m as i8, &mut histogram);
                if s < best.0 {
                    best = (s, m as i8);
                }
            }
        }
        d /= 2;
    }
    best.1
}

/// Chooses multipliers per tile and applies the forward transform.
/// Returns the transform image.
pub(crate) fn apply_cross_color(
    argb: &mut [u32],
    width: usize,
    height: usize,
    search: CrossColorSearch,
) -> Vec<u32> {
    let bits = search.bits;
    let (tiles_x, tiles_y) = (subsample_size(width, bits), subsample_size(height, bits));
    let mut image = vec![ARGB_BLACK; tiles_x * tiles_y];
    let (mut red, mut green, mut blue) = (Vec::new(), Vec::new(), Vec::new());
    let mut base = Vec::new();
    let mut previous = (0i8, 0i8, 0i8);
    for ty in 0..tiles_y {
        let (y0, y1) = (ty << bits, ((ty + 1) << bits).min(height));
        for tx in 0..tiles_x {
            let (x0, x1) = (tx << bits, ((tx + 1) << bits).min(width));
            red.clear();
            green.clear();
            blue.clear();
            for y in y0..y1 {
                for &p in &argb[y * width + x0..y * width + x1] {
                    red.push((p >> 16) as u8);
                    green.push((p >> 8) as u8);
                    blue.push(p as u8);
                }
            }
            base.clear();
            base.resize(red.len(), 0);
            let g2r = best_multiplier(&red, &green, &base, previous.0, search.step);
            let g2b = best_multiplier(&blue, &green, &base, previous.1, search.step);
            for (slot, &g) in base.iter_mut().zip(&green) {
                *slot = color_delta(g2b as u8, g);
            }
            let r2b = best_multiplier(&blue, &red, &base, previous.2, search.step);
            previous = (g2r, g2b, r2b);
            image[ty * tiles_x + tx] = ARGB_BLACK
                | u32::from(r2b as u8) << 16
                | u32::from(g2b as u8) << 8
                | u32::from(g2r as u8);
            for y in y0..y1 {
                for p in &mut argb[y * width + x0..y * width + x1] {
                    let (r, g, b) = ((*p >> 16) as u8, (*p >> 8) as u8, *p as u8);
                    let new_r = (i32::from(r) - color_delta(g2r as u8, g)) as u8;
                    let new_b = (i32::from(b)
                        - color_delta(g2b as u8, g)
                        - color_delta(r2b as u8, r)) as u8;
                    *p = (*p & 0xff00_ff00) | u32::from(new_r) << 16 | u32::from(new_b);
                }
            }
        }
    }
    image
}

/// The image's colours, sorted, if there are at most 256.
pub(crate) fn find_palette(argb: &[u32]) -> Option<Vec<u32>> {
    const SLOTS: usize = 1024;
    let mut table = [0u32; SLOTS];
    let mut used = [false; SLOTS];
    let mut colours = Vec::with_capacity(256);
    let mut last = None;
    for &p in argb {
        if last == Some(p) {
            continue;
        }
        last = Some(p);
        let mut slot = (p.wrapping_mul(0x1e35_a7bd) >> 22) as usize;
        loop {
            if !used[slot] {
                used[slot] = true;
                table[slot] = p;
                colours.push(p);
                if colours.len() > 256 {
                    return None;
                }
                break;
            }
            if table[slot] == p {
                break;
            }
            slot = (slot + 1) % SLOTS;
        }
    }
    colours.sort_unstable();
    Some(colours)
}

/// Pixels per packed pixel exponent for a palette of `size` colours.
pub(crate) fn bundle_bits(size: usize) -> u32 {
    match size {
        0..=2 => 3,
        3..=4 => 2,
        5..=16 => 1,
        _ => 0,
    }
}

/// Replaces colours by palette indices, bundling several per pixel.
/// Returns the packed image and its width.
pub(crate) fn apply_palette(argb: &[u32], width: usize, palette: &[u32]) -> (Vec<u32>, usize) {
    assert!(!palette.is_empty() && palette.len() <= 256);
    let width_bits = bundle_bits(palette.len());
    let packed_width = subsample_size(width, width_bits);
    let height = argb.len() / width;
    let bits_per_index = 8 >> width_bits;
    let mut out = vec![0u32; packed_width * height];
    let index_of = |p: u32| palette.binary_search(&p).unwrap_or(0) as u32;
    let (mut last, mut last_index) = (palette[0], 0u32);
    for y in 0..height {
        let row = &argb[y * width..(y + 1) * width];
        let packed = &mut out[y * packed_width..(y + 1) * packed_width];
        for (x, &p) in row.iter().enumerate() {
            if p != last {
                last = p;
                last_index = index_of(p);
            }
            let shift = (x & ((1 << width_bits) - 1)) as u32 * bits_per_index;
            packed[x >> width_bits] |= last_index << shift;
        }
        for v in packed.iter_mut() {
            *v = ARGB_BLACK | *v << 8;
        }
    }
    (out, packed_width)
}

/// The palette as transmitted: each entry minus the previous one.
pub(crate) fn delta_palette(palette: &[u32]) -> Vec<u32> {
    let mut out = palette.to_vec();
    for i in (1..out.len()).rev() {
        out[i] = sub_pixels(palette[i], palette[i - 1]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vp8l::transform::add_pixels;

    #[test]
    fn subtract_green_inverts_add_green() {
        let mut v = vec![0x8040_c020u32, 0x00ff_00ff, 0x1234_5678];
        let orig = v.clone();
        subtract_green(&mut v);
        for (p, o) in v.iter().zip(&orig) {
            let g = (p >> 8) & 0xff;
            let r = (((p >> 16) & 0xff) + g) & 0xff;
            let b = ((p & 0xff) + g) & 0xff;
            assert_eq!((p & 0xff00_ff00) | r << 16 | b, *o);
        }
    }

    #[test]
    fn palette_delta_and_packing() {
        let pal = vec![0xff00_0000, 0xff10_2030, 0xffff_ffff];
        let d = delta_palette(&pal);
        let mut acc = d[0];
        for i in 1..3 {
            acc = add_pixels(acc, d[i]);
            assert_eq!(acc, pal[i]);
        }
        let img = vec![pal[2], pal[0], pal[1], pal[2], pal[1]];
        let (packed, w) = apply_palette(&img, 5, &pal);
        assert_eq!(w, 2);
        assert_eq!((packed[0] >> 8) & 0xff, 2 | 1 << 4 | 2 << 6);
        assert_eq!((packed[1] >> 8) & 0xff, 1);
    }
}
