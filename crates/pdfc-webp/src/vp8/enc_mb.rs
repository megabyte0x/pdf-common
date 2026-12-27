//! Macroblock analysis for the VP8 encoder: intra mode choice,
//! transforms, quantisation and the reconstruction every later
//! prediction is made from (unfiltered, exactly as the decoder sees it).

use super::bool_encoder::bit_cost;
use super::dsp::{fdct, fwht, idct_add, idct_dc_add, iwht};
use super::enc_tokens::{CostSink, LEVEL_MAX, put_block};
use super::encode::{Nz, SourcePlanes, bmode_cost, uvmode_path, ymode_path};
use super::predict::{Edge4, Edges, predict_block, sub_block_values};
use super::tables::COEFF_PROBS_DEFAULT;
use super::{
    B_DC, Dequant, KF_YMODE_PROBS, MbMode, NUM_BMODES, TYPE_CHROMA, TYPE_Y_AFTER_Y2,
    TYPE_Y_WITH_DC, TYPE_Y2, ZIGZAG,
};

const MB_MODES: [MbMode; 4] = [MbMode::Dc, MbMode::V, MbMode::H, MbMode::Tm];

/// Everything the bitstream needs about one macroblock.
#[derive(Clone)]
pub(crate) struct MbCoded {
    pub is_i4: bool,
    pub ymode: MbMode,
    pub bmodes: [u8; 16],
    pub uvmode: MbMode,
    /// Levels in zigzag order: 16 luma, 4 U, 4 V, then Y2.
    pub levels: [[i16; 16]; 25],
    /// All levels are zero.
    pub skip: bool,
}

/// Quantiser of one block kind: steps and rounding offsets (in 1/256 of
/// a step) for the DC and AC positions.
#[derive(Clone, Copy)]
struct Quant {
    step: [u32; 2],
    round: [u32; 2],
}

impl Quant {
    fn new(dq: [i32; 2], round: [u32; 2]) -> Self {
        Self {
            step: [dq[0].max(1) as u32, dq[1].max(1) as u32],
            round,
        }
    }

    /// Quantises `coeffs` (raster order) from zigzag position `first`
    /// into `levels` (zigzag) and their dequantised values into `deq`
    /// (raster). Returns the zigzag position after the last non-zero
    /// level (0 when there is none).
    fn apply(
        &self,
        coeffs: &[i16; 16],
        first: usize,
        levels: &mut [i16; 16],
        deq: &mut [i16; 16],
    ) -> usize {
        let mut end = 0;
        for n in first..16 {
            let pos = ZIGZAG[n];
            let k = usize::from(n > 0);
            let c = i32::from(coeffs[pos]);
            let magnitude =
                (c.unsigned_abs() * 256 + self.round[k] * self.step[k]) / (self.step[k] * 256);
            let level = (magnitude as i32).min(LEVEL_MAX);
            let signed = if c < 0 { -level } else { level };
            levels[n] = signed as i16;
            deq[pos] = (signed * self.step[k] as i32) as i16;
            if level != 0 {
                end = n + 1;
            }
        }
        end
    }
}

/// Sum of absolute Hadamard-transformed differences of a 4x4 block.
#[inline]
fn satd4(src: &[u8], ss: usize, pred: &[u8], ps: usize) -> u32 {
    #[cfg(target_arch = "x86_64")]
    {
        #[allow(unsafe_code)]
        // SAFETY: SSE2 is part of the baseline of every `x86_64` target,
        // and the kernel has no other precondition.
        unsafe {
            super::enc_sse2::satd4(src, ss, pred, ps)
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    satd4_portable(src, ss, pred, ps)
}

/// The portable [`satd4`].
#[cfg_attr(target_arch = "x86_64", allow(dead_code))]
pub(super) fn satd4_portable(src: &[u8], ss: usize, pred: &[u8], ps: usize) -> u32 {
    let mut d = [0i32; 16];
    for r in 0..4 {
        for c in 0..4 {
            d[r * 4 + c] = i32::from(src[r * ss + c]) - i32::from(pred[r * ps + c]);
        }
    }
    for r in 0..4 {
        let (a, b, c, e) = (d[r * 4], d[r * 4 + 1], d[r * 4 + 2], d[r * 4 + 3]);
        let (s0, s1, t0, t1) = (a + b, c + e, a - b, c - e);
        d[r * 4] = s0 + s1;
        d[r * 4 + 1] = s0 - s1;
        d[r * 4 + 2] = t0 + t1;
        d[r * 4 + 3] = t0 - t1;
    }
    let mut sum = 0u32;
    for c in 0..4 {
        let (a, b, x, e) = (d[c], d[4 + c], d[8 + c], d[12 + c]);
        let (s0, s1, t0, t1) = (a + b, x + e, a - b, x - e);
        // |a+b| + |a-b| = 2 max(|a|, |b|). The factor two cancels
        // the final Hadamard normalization exactly.
        sum += s0.unsigned_abs().max(s1.unsigned_abs()) + t0.unsigned_abs().max(t1.unsigned_abs());
    }
    sum
}

fn sse(src: &[u8], ss: usize, rec: &[u8], rs: usize, size: usize) -> u64 {
    let mut total = 0u64;
    for r in 0..size {
        for c in 0..size {
            let d = i32::from(src[r * ss + c]) - i32::from(rec[r * rs + c]);
            total += (d * d) as u64;
        }
    }
    total
}

/// Adds a dequantised block to `dst` the way the decoder does.
fn add_block(deq: &[i16; 16], has_ac: bool, dst: &mut [u8], stride: usize) {
    if has_ac {
        idct_add(deq, dst, stride);
    } else if deq[0] != 0 {
        idct_dc_add(deq[0], dst, stride);
    }
}

struct Luma16 {
    mode: MbMode,
    levels: [[i16; 16]; 17],
    recon: [u8; 256],
    sse: u64,
    rate: u32,
}

struct Luma4 {
    modes: [u8; 16],
    levels: [[i16; 16]; 16],
    sse: u64,
    rate: u32,
}

/// Walks the macroblocks in order, deciding and reconstructing each.
pub(crate) struct Analyser<'s> {
    src: &'s SourcePlanes,
    rec_y: Vec<u8>,
    rec_u: Vec<u8>,
    rec_v: Vec<u8>,
    y1: Quant,
    y2: Quant,
    uv: Quant,
    /// Weight of rate against squared error (both scaled by 256).
    lambda_rd: u64,
    /// Weight of mode bits against SATD.
    lambda_mode: u32,
    bmode_costs: Vec<u32>,
    above_nz: Vec<Nz>,
    left_nz: Nz,
    above_bmodes: Vec<[u8; 4]>,
    left_bmodes: [u8; 4],
    /// The 127s used above the first macroblock row.
    top_dummy: Vec<u8>,
}

impl<'s> Analyser<'s> {
    pub(crate) fn new(src: &'s SourcePlanes, q: i32) -> Self {
        let dq = Dequant::new(q, [0; 5]);
        let ac = dq.y1[1] as u64;
        let mut bmode_costs = vec![0u32; NUM_BMODES * NUM_BMODES * NUM_BMODES];
        for a in 0..NUM_BMODES as u8 {
            for l in 0..NUM_BMODES as u8 {
                for m in 0..NUM_BMODES as u8 {
                    bmode_costs[(usize::from(a) * NUM_BMODES + usize::from(l)) * NUM_BMODES
                        + usize::from(m)] = bmode_cost(a, l, m);
                }
            }
        }
        Self {
            src,
            rec_y: vec![0; src.y.len()],
            rec_u: vec![0; src.u.len()],
            rec_v: vec![0; src.v.len()],
            y1: Quant::new(dq.y1, [110, 85]),
            y2: Quant::new(dq.y2, [110, 100]),
            uv: Quant::new(dq.uv, [110, 85]),
            lambda_rd: (ac * ac * 9 / 256).max(1),
            lambda_mode: (ac as u32 / 2).max(1),
            bmode_costs,
            above_nz: vec![Nz::default(); src.mb_w],
            left_nz: Nz::default(),
            above_bmodes: vec![[B_DC; 4]; src.mb_w],
            left_bmodes: [B_DC; 4],
            top_dummy: vec![127; src.y_stride()],
        }
    }

    pub(crate) fn run(&mut self) -> Vec<MbCoded> {
        let mut out = Vec::with_capacity(self.src.mb_w * self.src.mb_h);
        for mb_y in 0..self.src.mb_h {
            self.left_nz = Nz::default();
            self.left_bmodes = [B_DC; 4];
            for mb_x in 0..self.src.mb_w {
                let mb = self.macroblock(mb_x, mb_y);
                // Only the bottom and right luma blocks reach the next
                // mode decision. Chroma search uses prediction error alone.
                let above = &mut self.above_nz[mb_x];
                let left = &mut self.left_nz;
                if !mb.is_i4 {
                    let dc = mb.levels[24] != [0; 16];
                    above.dc = dc;
                    left.dc = dc;
                }
                // For whole-block prediction DC lives in Y2, leaving
                // position zero of every luma block zero.
                above.y = 0;
                left.y = 0;
                for i in 0..4 {
                    above.y |= u8::from(mb.levels[12 + i] != [0; 16]) << i;
                    left.y |= u8::from(mb.levels[4 * i + 3] != [0; 16]) << i;
                }
                out.push(mb);
            }
        }
        out
    }

    fn macroblock(&mut self, mb_x: usize, mb_y: usize) -> MbCoded {
        let i16 = self.luma16(mb_x, mb_y);
        let j16 = i16.sse * 256 + self.lambda_rd * u64::from(i16.rate);
        let i4 = self.luma4(mb_x, mb_y, j16);
        let j4 = i4.sse * 256 + self.lambda_rd * u64::from(i4.rate);
        let mut levels = [[0i16; 16]; 25];
        let ys = self.src.y_stride();
        let (x0, y0) = (mb_x * 16, mb_y * 16);
        let (is_i4, ymode, bmodes) = if j4 < j16 {
            levels[..16].copy_from_slice(&i4.levels);
            (true, MbMode::Dc, i4.modes)
        } else {
            for r in 0..16 {
                let o = (y0 + r) * ys + x0;
                self.rec_y[o..o + 16].copy_from_slice(&i16.recon[r * 16..r * 16 + 16]);
            }
            levels[..16].copy_from_slice(&i16.levels[..16]);
            levels[24] = i16.levels[16];
            (false, i16.mode, [i16.mode.implied_bmode(); 16])
        };
        let x = mb_x;
        self.above_bmodes[x] = [bmodes[12], bmodes[13], bmodes[14], bmodes[15]];
        self.left_bmodes = [bmodes[3], bmodes[7], bmodes[11], bmodes[15]];
        let uvmode = self.chroma(mb_x, mb_y, &mut levels);
        let skip = levels.iter().all(|b| b.iter().all(|&v| v == 0));
        MbCoded {
            is_i4,
            ymode,
            bmodes,
            uvmode,
            levels,
            skip,
        }
    }

    /// The reconstructed row above `y0` of a plane, or 127s.
    fn top_row<'a>(plane: &'a [u8], stride: usize, y0: usize, dummy: &'a [u8]) -> &'a [u8] {
        if y0 == 0 {
            &dummy[..stride]
        } else {
            &plane[(y0 - 1) * stride..y0 * stride]
        }
    }

    fn luma16(&self, mb_x: usize, mb_y: usize) -> Luma16 {
        let ys = self.src.y_stride();
        let (x0, y0) = (mb_x * 16, mb_y * 16);
        let top = Self::top_row(&self.rec_y, ys, y0, &self.top_dummy);
        let e = block_edges::<16>(&self.rec_y, ys, top, x0, y0);
        let src = &self.src.y[y0 * ys + x0..];
        let mut best = (u64::MAX, MbMode::Dc, [0u8; 256]);
        for mode in MB_MODES {
            let mut pred = [0u8; 256];
            predict_block(mode, &e, &mut pred, 16);
            let mut cost = 0u64;
            for b in 0..16 {
                let (bx, by) = (b % 4 * 4, b / 4 * 4);
                cost += u64::from(satd4(&src[by * ys + bx..], ys, &pred[by * 16 + bx..], 16));
            }
            let bits: u32 = ymode_path(mode)
                .iter()
                .map(|&(p, bit)| bit_cost(p, bit))
                .sum();
            cost = cost * 256 + u64::from(self.lambda_mode * bits);
            if cost < best.0 {
                best = (cost, mode, pred);
            }
        }
        let (_, mode, pred) = best;
        let mut coeffs = [[0i16; 16]; 16];
        let mut dc = [0i16; 16];
        for (b, c) in coeffs.iter_mut().enumerate() {
            let (bx, by) = (b % 4 * 4, b / 4 * 4);
            *c = fdct(&src[by * ys + bx..], ys, &pred[by * 16 + bx..], 16);
            dc[b] = c[0];
        }
        let mut levels = [[0i16; 16]; 17];
        let mut y2_deq = [0i16; 16];
        let y2_end = self.y2.apply(&fwht(&dc), 0, &mut levels[16], &mut y2_deq);
        let dcs = if y2_end > 1 {
            iwht(&y2_deq)
        } else {
            [((i32::from(y2_deq[0]) + 3) >> 3) as i16; 16]
        };
        let mut recon = pred;
        for b in 0..16 {
            let mut deq = [0i16; 16];
            let end = self.y1.apply(&coeffs[b], 1, &mut levels[b], &mut deq);
            deq[0] = dcs[b];
            let (bx, by) = (b % 4 * 4, b / 4 * 4);
            add_block(&deq, end > 1, &mut recon[by * 16 + bx..], 16);
        }
        let sse = sse(src, ys, &recon, 16, 16);
        let rate = self.luma16_rate(mb_x, &levels)
            + ymode_path(mode)
                .iter()
                .map(|&(p, bit)| bit_cost(p, bit))
                .sum::<u32>();
        Luma16 {
            mode,
            levels,
            recon,
            sse,
            rate,
        }
    }

    fn luma16_rate(&self, mb_x: usize, levels: &[[i16; 16]; 17]) -> u32 {
        let (mut above, mut left) = (self.above_nz[mb_x], self.left_nz);
        let mut sink = CostSink::default();
        let ctx = usize::from(above.dc) + usize::from(left.dc);
        put_block(
            &mut sink,
            &COEFF_PROBS_DEFAULT,
            TYPE_Y2,
            ctx,
            0,
            &levels[16],
        );
        for (b, block) in levels[..16].iter().enumerate() {
            let (bx, by) = (b % 4, b / 4);
            let ctx = usize::from((above.y >> bx) & 1) + usize::from((left.y >> by) & 1);
            let nz = u8::from(put_block(
                &mut sink,
                &COEFF_PROBS_DEFAULT,
                TYPE_Y_AFTER_Y2,
                ctx,
                1,
                block,
            ));
            above.y = (above.y & !(1 << bx)) | nz << bx;
            left.y = (left.y & !(1 << by)) | nz << by;
        }
        sink.0
    }

    fn mb_top_right(&self, mb_x: usize, mb_y: usize) -> [u8; 4] {
        if mb_y == 0 {
            return [127; 4];
        }
        let ys = self.src.y_stride();
        let row = (mb_y * 16 - 1) * ys;
        let x = mb_x * 16 + 16;
        if mb_x + 1 < self.src.mb_w {
            [
                self.rec_y[row + x],
                self.rec_y[row + x + 1],
                self.rec_y[row + x + 2],
                self.rec_y[row + x + 3],
            ]
        } else {
            [self.rec_y[row + x - 1]; 4]
        }
    }

    /// 4x4 luma prediction; reconstructs into the frame as it goes.
    fn luma4(&mut self, mb_x: usize, mb_y: usize, limit: u64) -> Luma4 {
        let ys = self.src.y_stride();
        let (x0, y0) = (mb_x * 16, mb_y * 16);

        let top_right = self.mb_top_right(mb_x, mb_y);
        let (mut above_nz, mut left_nz) = (self.above_nz[mb_x], self.left_nz);
        let mut out = Luma4 {
            modes: [B_DC; 16],
            levels: [[0; 16]; 16],
            sse: 0,
            rate: bit_cost(KF_YMODE_PROBS[0], false),
        };
        for b in 0..16 {
            let (j, i) = (b % 4, b / 4);
            let (px, py) = (x0 + 4 * j, y0 + 4 * i);
            let top = Self::top_row(&self.rec_y, ys, y0, &self.top_dummy);
            let e = sub_block_edges(&self.rec_y, ys, top, (px, py), y0, j, top_right);
            let a = if i == 0 {
                self.above_bmodes[mb_x][j]
            } else {
                out.modes[b - 4]
            };
            let l = if j == 0 {
                self.left_bmodes[i]
            } else {
                out.modes[b - 1]
            };
            let costs = &self.bmode_costs
                [(usize::from(a) * NUM_BMODES + usize::from(l)) * NUM_BMODES..][..NUM_BMODES];
            let src = &self.src.y[py * ys + px..];
            let mut best = (u64::MAX, 0u8, [0u8; 16]);
            for mode in 0..NUM_BMODES as u8 {
                let v = sub_block_values(mode, &e);
                let pred: [u8; 16] = core::array::from_fn(|k| v[k / 4][k % 4]);
                let cost = u64::from(satd4(src, ys, &pred, 4)) * 256
                    + u64::from(self.lambda_mode * costs[usize::from(mode)]);
                if cost < best.0 {
                    best = (cost, mode, pred);
                }
            }
            let (_, mode, pred) = best;
            out.modes[b] = mode;
            out.rate += costs[usize::from(mode)];
            let coeffs = fdct(src, ys, &pred, 4);
            let mut deq = [0i16; 16];
            let end = self.y1.apply(&coeffs, 0, &mut out.levels[b], &mut deq);
            let mut rec = pred;
            add_block(&deq, end > 1, &mut rec, 4);
            for r in 0..4 {
                let o = (py + r) * ys + px;
                self.rec_y[o..o + 4].copy_from_slice(&rec[r * 4..r * 4 + 4]);
            }
            out.sse += sse(src, ys, &rec, 4, 4);
            let ctx = usize::from((above_nz.y >> j) & 1) + usize::from((left_nz.y >> i) & 1);
            let mut sink = CostSink::default();
            let nz = u8::from(put_block(
                &mut sink,
                &COEFF_PROBS_DEFAULT,
                TYPE_Y_WITH_DC,
                ctx,
                0,
                &out.levels[b],
            ));
            above_nz.y = (above_nz.y & !(1 << j)) | nz << j;
            left_nz.y = (left_nz.y & !(1 << i)) | nz << i;
            out.rate += sink.0;
            // Every remaining block can only increase this cost. On a tie
            // the caller overwrites the full macroblock with the 16x16 mode.
            if out.sse * 256 + self.lambda_rd * u64::from(out.rate) >= limit {
                break;
            }
        }
        out
    }

    /// Chooses the chroma mode by SATD, then codes both planes.
    fn chroma(&mut self, mb_x: usize, mb_y: usize, levels: &mut [[i16; 16]; 25]) -> MbMode {
        let cs = self.src.uv_stride();
        let (x0, y0) = (mb_x * 8, mb_y * 8);
        let top_u = Self::top_row(&self.rec_u, cs, y0, &self.top_dummy);
        let top_v = Self::top_row(&self.rec_v, cs, y0, &self.top_dummy);
        let eu = block_edges::<8>(&self.rec_u, cs, top_u, x0, y0);
        let ev = block_edges::<8>(&self.rec_v, cs, top_v, x0, y0);
        let origin = y0 * cs + x0;
        let mut best = (u64::MAX, MbMode::Dc, [0u8; 64], [0u8; 64]);
        for mode in MB_MODES {
            let (mut pu, mut pv) = ([0u8; 64], [0u8; 64]);
            predict_block(mode, &eu, &mut pu, 8);
            predict_block(mode, &ev, &mut pv, 8);
            let mut cost = 0u64;
            for k in 0..4 {
                let (bx, by) = (k % 2 * 4, k / 2 * 4);
                cost += u64::from(satd4(
                    &self.src.u[origin + by * cs + bx..],
                    cs,
                    &pu[by * 8 + bx..],
                    8,
                ));
                cost += u64::from(satd4(
                    &self.src.v[origin + by * cs + bx..],
                    cs,
                    &pv[by * 8 + bx..],
                    8,
                ));
            }
            let bits: u32 = uvmode_path(mode)
                .iter()
                .map(|&(p, bit)| bit_cost(p, bit))
                .sum();
            cost = cost * 256 + u64::from(self.lambda_mode * bits);
            if cost < best.0 {
                best = (cost, mode, pu, pv);
            }
        }
        let (_, mode, pu, pv) = best;
        for (plane, pred, base) in [(0usize, pu, 16usize), (1, pv, 20)] {
            let mut rec = pred;
            for k in 0..4 {
                let (bx, by) = (k % 2 * 4, k / 2 * 4);
                let src = if plane == 0 { &self.src.u } else { &self.src.v };
                let coeffs = fdct(&src[origin + by * cs + bx..], cs, &pred[by * 8 + bx..], 8);
                let mut deq = [0i16; 16];
                let end = self.uv.apply(&coeffs, 0, &mut levels[base + k], &mut deq);
                add_block(&deq, end > 1, &mut rec[by * 8 + bx..], 8);
            }
            let dst = if plane == 0 {
                &mut self.rec_u
            } else {
                &mut self.rec_v
            };
            for r in 0..8 {
                dst[origin + r * cs..origin + r * cs + 8].copy_from_slice(&rec[r * 8..r * 8 + 8]);
            }
        }
        let _ = TYPE_CHROMA;
        mode
    }
}

/// Edges of a `N`x`N` block at `(x0, y0)` of `plane`, with the saved
/// unfiltered row above in `top`.
fn block_edges<const N: usize>(
    plane: &[u8],
    stride: usize,
    top: &[u8],
    x0: usize,
    y0: usize,
) -> Edges<N> {
    let has_top = y0 > 0;
    let has_left = x0 > 0;
    let top_row: [u8; N] = if has_top {
        core::array::from_fn(|i| top[x0 + i])
    } else {
        [127; N]
    };
    let left: [u8; N] = if has_left {
        core::array::from_fn(|i| plane[(y0 + i) * stride + x0 - 1])
    } else {
        [129; N]
    };
    let top_left = if !has_top {
        127
    } else if !has_left {
        129
    } else {
        top[x0 - 1]
    };
    Edges {
        top: top_row,
        left,
        top_left,
        has_top,
        has_left,
    }
}

/// Neighbours of the 4x4 luma block at `(px, py)`, in column `j` of the
/// macroblock starting at row `y0`.
fn sub_block_edges(
    plane: &[u8],
    stride: usize,
    top: &[u8],
    (px, py): (usize, usize),
    y0: usize,
    j: usize,
    top_right: [u8; 4],
) -> Edge4 {
    let mut e: Edge4 = [0; 13];
    let first_row = py == y0;
    // Above: A0..A3, then A4..A7.
    for k in 0..8 {
        e[5 + k] = if k >= 4 && j == 3 {
            top_right[k - 4]
        } else if first_row {
            if y0 == 0 { 127 } else { top[px + k] }
        } else {
            plane[(py - 1) * stride + px + k]
        };
    }
    for k in 0..4 {
        e[3 - k] = if px == 0 {
            129
        } else {
            plane[(py + k) * stride + px - 1]
        };
    }
    e[4] = if first_row {
        if y0 == 0 {
            127
        } else if px == 0 {
            129
        } else {
            top[px - 1]
        }
    } else if px == 0 {
        129
    } else {
        plane[(py - 1) * stride + px - 1]
    };
    e
}
