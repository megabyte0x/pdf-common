//! DCT token decoding (RFC 6386 section 13): the coefficients of one
//! macroblock row, dequantised and packed for the pixel stage.

use super::bool_decoder::{BoolDecoder, Prob};
use super::dsp::iwht;
use super::filter::MbFilter;
use super::header::{BlockProbs, PositionProbs};
use super::modes::{Luma, MbHeader};
use super::{
    CAT3_PROBS, CAT4_PROBS, CAT5_PROBS, CAT6_PROBS, Dequant, MbMode, NUM_CTX, NUM_PROBAS,
    TYPE_CHROMA, TYPE_Y_AFTER_Y2, TYPE_Y_WITH_DC, TYPE_Y2, ZIGZAG,
};

/// Blocks of a macroblock: 16 luma, then 4 U and 4 V.
pub(crate) const MB_BLOCKS: usize = 24;

/// What a block adds to its prediction, in two bits.
pub(crate) const KIND_EMPTY: u64 = 0;
pub(crate) const KIND_DC: u64 = 1;
pub(crate) const KIND_FULL: u64 = 2;

/// Everything the pixel stage needs about one macroblock.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MbPlan {
    pub luma: Luma,
    pub chroma: MbMode,
    pub filter: MbFilter,
    /// Two bits per block, block 0 lowest: the `KIND_*` values. Each block
    /// that is not empty owns the next entry of [`RowPlan::blocks`].
    pub kinds: u64,
}

impl Default for MbPlan {
    fn default() -> Self {
        Self {
            luma: Luma::Whole(MbMode::Dc),
            chroma: MbMode::Dc,
            filter: MbFilter::default(),
            kinds: KIND_EMPTY,
        }
    }
}

/// One parsed macroblock row. Buffers are sized once for the frame width
/// and reused, so the parser never allocates per row.
#[derive(Debug)]
pub(crate) struct RowPlan {
    pub mbs: Vec<MbPlan>,
    /// Coefficients in raster order of the blocks that are not empty, in
    /// decoding order.
    pub blocks: Vec<[i16; 16]>,
    /// Entries of `blocks` in use.
    pub used: usize,
}

impl RowPlan {
    pub(crate) fn new(mb_width: usize) -> Self {
        assert!(mb_width > 0);
        assert!(mb_width <= super::header::MB_PER_SIDE_MAX);
        Self {
            mbs: vec![MbPlan::default(); mb_width],
            blocks: vec![[0; 16]; mb_width * MB_BLOCKS],
            used: 0,
        }
    }
}

/// Non-zero flags of the neighbouring blocks: one bit per 4x4 block
/// column (above) or row (left).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct NzContext {
    y: u8,
    u: u8,
    v: u8,
    dc: bool,
}

/// Contexts after a macroblock without coefficients. The Y2 context
/// survives a macroblock that has no Y2 block.
pub(crate) fn skip_residual(above: &mut NzContext, left: &mut NzContext, luma: &Luma) {
    let keep_dc = matches!(luma, Luma::SubBlocks(_));
    for context in [above, left] {
        *context = NzContext {
            dc: keep_dc && context.dc,
            ..NzContext::default()
        };
    }
}

/// Reads all coefficients of a macroblock into `blocks`, which has room
/// for every block; returns the block kinds and the entries used.
#[inline(never)]
pub(crate) fn read_residual(
    tokens: &mut BoolDecoder<'_>,
    probs: &PositionProbs,
    mb: &MbHeader,
    dq: &Dequant,
    above: &mut NzContext,
    left: &mut NzContext,
    blocks: &mut [[i16; 16]; MB_BLOCKS],
) -> (u64, usize) {
    read_residual_body(tokens, probs, mb, dq, above, left, blocks)
}

/// [`read_residual`] compiled with `lzcnt` and BMI: the normalising shift
/// of every boolean is one instruction instead of a bit scan and a fix-up,
/// which shortens the chain from one boolean to the next.
///
/// # Safety
///
/// The CPU must support `lzcnt`, `bmi1` and `bmi2`.
#[cfg(target_arch = "x86_64")]
#[inline(never)]
#[target_feature(enable = "lzcnt,bmi1,bmi2")]
pub(crate) fn read_residual_lzcnt(
    tokens: &mut BoolDecoder<'_>,
    probs: &PositionProbs,
    mb: &MbHeader,
    dq: &Dequant,
    above: &mut NzContext,
    left: &mut NzContext,
    blocks: &mut [[i16; 16]; MB_BLOCKS],
) -> (u64, usize) {
    read_residual_body(tokens, probs, mb, dq, above, left, blocks)
}

/// Whether [`read_residual_lzcnt`] can run on this CPU.
#[cfg(target_arch = "x86_64")]
pub(crate) fn has_lzcnt() -> bool {
    std::is_x86_feature_detected!("lzcnt")
        && std::is_x86_feature_detected!("bmi1")
        && std::is_x86_feature_detected!("bmi2")
}

#[inline(always)]
fn read_residual_body(
    tokens: &mut BoolDecoder<'_>,
    probs: &PositionProbs,
    mb: &MbHeader,
    dq: &Dequant,
    above: &mut NzContext,
    left: &mut NzContext,
    blocks: &mut [[i16; 16]; MB_BLOCKS],
) -> (u64, usize) {
    // A local copy keeps the decoder in registers.
    let mut bd = tokens.clone();
    let mut packer = Packer {
        blocks,
        used: 0,
        kinds: 0,
    };
    if let Luma::Whole(_) = mb.luma {
        let mut y2 = [0i16; 16];
        let ctx = usize::from(above.dc) + usize::from(left.dc);
        let nz = read_coeffs(&mut bd, &probs[TYPE_Y2], ctx, 0, dq.y2, &mut y2);
        above.dc = nz > 0;
        left.dc = nz > 0;
        let dcs = if nz > 1 {
            iwht(&y2)
        } else {
            [((i32::from(y2[0]) + 3) >> 3) as i16; 16]
        };
        let probs = &probs[TYPE_Y_AFTER_Y2];
        packer.plane::<4, 1>(&mut bd, probs, dq.y1, &dcs, 0, (&mut above.y, &mut left.y));
    } else {
        let probs = &probs[TYPE_Y_WITH_DC];
        let dcs = [0; 16];
        packer.plane::<4, 0>(&mut bd, probs, dq.y1, &dcs, 0, (&mut above.y, &mut left.y));
    }
    let probs = &probs[TYPE_CHROMA];
    let dcs = [0; 16];
    packer.plane::<2, 0>(&mut bd, probs, dq.uv, &dcs, 16, (&mut above.u, &mut left.u));
    packer.plane::<2, 0>(&mut bd, probs, dq.uv, &dcs, 20, (&mut above.v, &mut left.v));
    let (kinds, used) = (packer.kinds, packer.used);
    *tokens = bd;
    debug_assert!(used <= MB_BLOCKS);
    debug_assert_eq!(kinds == 0, used == 0);
    (kinds, used)
}

/// Appends blocks to a macroblock's share of the row buffer.
struct Packer<'b> {
    blocks: &'b mut [[i16; 16]; MB_BLOCKS],
    used: usize,
    kinds: u64,
}

impl Packer<'_> {
    /// Reads the `SIDE`x`SIDE` blocks of a plane, the first being block
    /// `base`, from coefficient `FIRST` on; `dcs` supplies coefficient
    /// zero when `FIRST` is 1.
    #[inline(always)]
    fn plane<const SIDE: usize, const FIRST: usize>(
        &mut self,
        bd: &mut BoolDecoder<'_>,
        probs: &BlockProbs,
        dq: [i32; 2],
        dcs: &[i16; 16],
        base: usize,
        (above, left): (&mut u8, &mut u8),
    ) {
        let (mut above_bits, mut left_bits) = (u32::from(*above), u32::from(*left));
        for (b, &dc) in dcs.iter().enumerate().take(SIDE * SIDE) {
            let (bx, by) = (b % SIDE, b / SIDE);
            let ctx = ((above_bits >> bx) & 1) + ((left_bits >> by) & 1);
            let block = &mut self.blocks[self.used];
            *block = [0; 16];
            if FIRST == 1 {
                block[0] = dc;
            }
            let nz = read_coeffs(bd, probs, ctx as usize, FIRST, dq, block);
            let flag = u32::from(nz > FIRST);
            above_bits = (above_bits & !(1 << bx)) | flag << bx;
            left_bits = (left_bits & !(1 << by)) | flag << by;
            let kind = if nz > 1 {
                KIND_FULL
            } else {
                u64::from(block[0] != 0)
            };
            self.kinds |= kind << (2 * (base + b));
            self.used += usize::from(kind != KIND_EMPTY);
        }
        *above = above_bits as u8;
        *left = left_bits as u8;
    }
}

/// Reads the tokens of one block, dequantising into `out` in raster
/// order. Returns the position after the last token read (16 when the
/// block runs to the end).
#[inline(always)]
fn read_coeffs(
    bd: &mut BoolDecoder<'_>,
    probs: &BlockProbs,
    ctx: usize,
    first: usize,
    dq: [i32; 2],
    out: &mut [i16; 16],
) -> usize {
    debug_assert!(ctx < NUM_CTX);
    debug_assert!(first < 16);
    let mut n = first;
    let mut p = &probs[n][ctx];
    // Bounded: every pass ends the block or advances `n` towards 16.
    while bd.read(p[0]) {
        while !bd.read(p[1]) {
            n += 1;
            if n == 16 {
                return 16;
            }
            p = &probs[n][0];
        }
        let next = &probs[n + 1];
        let value = if bd.read(p[2]) {
            let value = read_large_value(bd, p);
            p = &next[2];
            value
        } else {
            p = &next[1];
            1
        };
        let q = dq[usize::from(n > 0)];
        // Stored as 16 bits, wrapping like the reference decoders.
        out[ZIGZAG[n]] = (bd.read_with_sign(value) * q) as i16;
        n += 1;
        if n == 16 {
            return 16;
        }
    }
    n
}

/// Values of two and more (token tree from node 6 on). The last decision
/// of each path carries no structure and is read without a branch.
#[inline(always)]
fn read_large_value(bd: &mut BoolDecoder<'_>, p: &[Prob; NUM_PROBAS]) -> i32 {
    if !bd.read(p[3]) {
        return if bd.read(p[4]) {
            3 + bd.read_bit(p[5]) as i32
        } else {
            2
        };
    }
    if !bd.read(p[6]) {
        return if bd.read(p[7]) {
            let high = bd.read_bit(const { Prob::new(165) });
            (7 + 2 * high + bd.read_bit(const { Prob::new(145) })) as i32
        } else {
            5 + bd.read_bit(const { Prob::new(159) }) as i32
        };
    }
    if bd.read(p[8]) {
        if bd.read(p[10]) {
            67 + read_extra(bd, &CAT6_PROBS)
        } else {
            35 + read_extra(bd, &CAT5_PROBS)
        }
    } else if bd.read(p[9]) {
        19 + read_extra(bd, &CAT4_PROBS)
    } else {
        11 + read_extra(bd, &CAT3_PROBS)
    }
}

/// Reads one extra bit per probability, most significant first.
#[inline(always)]
fn read_extra<const N: usize>(bd: &mut BoolDecoder<'_>, probs: &[u8; N]) -> i32 {
    let mut value = 0;
    for &prob in probs {
        value = 2 * value + bd.read_bit(Prob::new(prob));
    }
    value as i32
}
