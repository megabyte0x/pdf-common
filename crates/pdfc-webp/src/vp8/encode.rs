//! VP8 key-frame encoder (RFC 6386, inverted): RGB to YUV 4:2:0, per
//! macroblock intra mode choice (16x16 and 4x4 luma, 8x8 chroma) with a
//! rate-distortion comparison, forward DCT/WHT, quantisation, token
//! probability adaptation and boolean coding.

use super::bool_encoder::{BoolEncoder, bit_cost, init_costs};
use super::enc_mb::{Analyser, MbCoded};
use super::enc_tokens::{PROBS_LEN, TokenSink, TokenStats, put_block};
use super::tables::{AC_QUANT, COEFF_PROBS_DEFAULT, COEFF_UPDATE_PROBS, KF_BMODE_PROBS};
use super::yuv::{rgb_to_y, rgb4_to_uv};
use super::{
    B_DC, BMODE_TREE, KF_UVMODE_PROBS, KF_YMODE_PROBS, MbMode, NUM_BMODES, TYPE_CHROMA,
    TYPE_Y_AFTER_Y2, TYPE_Y_WITH_DC, TYPE_Y2,
};
use crate::PixelLayout;

/// Source planes, padded to whole macroblocks by edge replication.
pub(crate) struct SourcePlanes {
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
    pub mb_w: usize,
    pub mb_h: usize,
}

impl SourcePlanes {
    pub(crate) fn y_stride(&self) -> usize {
        self.mb_w * 16
    }
    pub(crate) fn uv_stride(&self) -> usize {
        self.mb_w * 8
    }
}

/// Converts RGB(A) pixels to padded YUV 4:2:0 planes.
pub(crate) fn to_yuv(pixels: &[u8], width: usize, height: usize, bpp: usize) -> SourcePlanes {
    let (mb_w, mb_h) = (width.div_ceil(16), height.div_ceil(16));
    let (ys, cs) = (mb_w * 16, mb_w * 8);
    let mut y = vec![0u8; ys * mb_h * 16];
    let mut u = vec![0u8; cs * mb_h * 8];
    let mut v = vec![0u8; cs * mb_h * 8];
    let px = |x: usize, yy: usize| {
        let i = (yy.min(height - 1) * width + x.min(width - 1)) * bpp;
        (pixels[i], pixels[i + 1], pixels[i + 2])
    };
    for row in 0..mb_h * 16 {
        for col in 0..ys {
            let (r, g, b) = px(col, row);
            y[row * ys + col] = rgb_to_y(r, g, b);
        }
    }
    for row in 0..mb_h * 8 {
        for col in 0..cs {
            let (mut r, mut g, mut b) = (0i32, 0i32, 0i32);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let (pr, pg, pb) = px(2 * col + dx, 2 * row + dy);
                r += i32::from(pr);
                g += i32::from(pg);
                b += i32::from(pb);
            }
            let (pu, pv) = rgb4_to_uv(r, g, b);
            u[row * cs + col] = pu;
            v[row * cs + col] = pv;
        }
    }
    SourcePlanes {
        y,
        u,
        v,
        mb_w,
        mb_h,
    }
}

/// Quantiser index at a few qualities; other qualities interpolate
/// linearly. Steps shrink fastest at the high end, where they matter.
const QUALITY_ANCHORS: [(u8, i32); 7] = [
    (0, 127),
    (20, 64),
    (50, 40),
    (75, 22),
    (90, 9),
    (98, 2),
    (100, 0),
];

/// Maps quality 0..=100 to a quantiser index 127..=0.
pub(crate) fn quality_to_q(quality: u8) -> i32 {
    let quality = quality.min(100);
    for pair in QUALITY_ANCHORS.windows(2) {
        let ((q0, i0), (q1, i1)) = (pair[0], pair[1]);
        if quality <= q1 {
            let (span, t) = (i32::from(q1 - q0), i32::from(quality - q0));
            return i0 + ((i1 - i0) * t + span / 2 * (i1 - i0).signum()) / span;
        }
    }
    0
}

/// Loop filter level for a quantiser index: stronger as quantisation
/// gets coarser.
pub(crate) fn filter_level(q: i32) -> u32 {
    let step = u32::from(AC_QUANT[q.clamp(0, 127) as usize]);
    (step * 3 / 8).min(63)
}

/// Encodes a key frame; returns the `VP8 ` chunk payload.
pub(crate) fn encode_frame(
    pixels: &[u8],
    width: u32,
    height: u32,
    layout: PixelLayout,
    quality: u8,
) -> Option<Vec<u8>> {
    assert!((1..1 << 14).contains(&width) && (1..1 << 14).contains(&height));
    init_costs();
    let (w, h) = (width as usize, height as usize);
    let src = to_yuv(pixels, w, h, layout.bytes_per_pixel());
    let q = quality_to_q(quality);
    let mut analyser = Analyser::new(&src, q);
    let mbs = analyser.run();
    let probs = adapt_probs(&mbs, src.mb_w);
    let skip_prob = skip_probability(&mbs);
    let tokens = write_tokens(&mbs, src.mb_w, &probs.0, skip_prob.is_some());
    let first = write_modes(&mbs, src.mb_w, q, &probs, skip_prob);
    assemble(width, height, &first, &tokens)
}

fn assemble(width: u32, height: u32, first: &[u8], tokens: &[u8]) -> Option<Vec<u8>> {
    // VP8 reserves five of the frame tag's 24 bits for flags.
    if first.len() >= 1 << 19 {
        return None;
    }
    let size = 10usize
        .checked_add(first.len())?
        .checked_add(tokens.len())?;
    let mut out = Vec::new();
    out.try_reserve_exact(size).ok()?;
    let tag = (1u32 << 4) | (u32::try_from(first.len()).ok()? << 5);
    out.extend_from_slice(&tag.to_le_bytes()[..3]);
    out.extend_from_slice(&[0x9d, 0x01, 0x2a]);
    out.extend_from_slice(&(width as u16).to_le_bytes());
    out.extend_from_slice(&(height as u16).to_le_bytes());
    out.extend_from_slice(first);
    out.extend_from_slice(tokens);
    assert_eq!(out.len(), size);
    Some(out)
}

#[test]
fn frame_tag_rejects_partition_length_overflow() {
    let partition = vec![0; 1 << 19];
    assert!(assemble(1, 1, &partition[..partition.len() - 1], &[]).is_some());
    assert!(assemble(1, 1, &partition, &[]).is_none());
}

/// Non-zero context bits of the blocks around a macroblock.
#[derive(Clone, Copy, Default)]
pub(crate) struct Nz {
    pub y: u8,
    pub u: u8,
    pub v: u8,
    pub dc: bool,
}

/// Walks every block of a macroblock into `sink`, updating contexts as
/// the decoder will.
pub(crate) fn put_mb<S: TokenSink>(
    sink: &mut S,
    probs: &[u8; PROBS_LEN],
    mb: &MbCoded,
    above: &mut Nz,
    left: &mut Nz,
) {
    let (first, y_type) = if mb.is_i4 {
        (0, TYPE_Y_WITH_DC)
    } else {
        let ctx = usize::from(above.dc) + usize::from(left.dc);
        let nz = put_block(sink, probs, TYPE_Y2, ctx, 0, &mb.levels[24]);
        above.dc = nz;
        left.dc = nz;
        (1, TYPE_Y_AFTER_Y2)
    };
    for (block, levels) in mb.levels[..16].iter().enumerate() {
        let (bx, by) = (block % 4, block / 4);
        let ctx = usize::from((above.y >> bx) & 1) + usize::from((left.y >> by) & 1);
        let nz = u8::from(put_block(sink, probs, y_type, ctx, first, levels));
        above.y = (above.y & !(1 << bx)) | nz << bx;
        left.y = (left.y & !(1 << by)) | nz << by;
    }
    for (plane, base) in [(0usize, 16usize), (1, 20)] {
        for k in 0..4 {
            let (bx, by) = (k % 2, k / 2);
            let (a, l) = if plane == 0 {
                (&mut above.u, &mut left.u)
            } else {
                (&mut above.v, &mut left.v)
            };
            let ctx = usize::from((*a >> bx) & 1) + usize::from((*l >> by) & 1);
            let nz = u8::from(put_block(
                sink,
                probs,
                TYPE_CHROMA,
                ctx,
                0,
                &mb.levels[base + k],
            ));
            *a = (*a & !(1 << bx)) | nz << bx;
            *l = (*l & !(1 << by)) | nz << by;
        }
    }
}

/// Context reset of a skipped macroblock (the Y2 context survives a
/// 4x4-predicted one).
pub(crate) fn skip_contexts(above: &mut Nz, left: &mut Nz, is_i4: bool) {
    for ctx in [above, left] {
        let dc = ctx.dc;
        *ctx = Nz::default();
        if is_i4 {
            ctx.dc = dc;
        }
    }
}

fn walk_tokens<S: TokenSink>(
    sink: &mut S,
    mbs: &[MbCoded],
    mb_w: usize,
    probs: &[u8; PROBS_LEN],
    use_skip: bool,
) {
    let mut above = vec![Nz::default(); mb_w];
    let mut left = Nz::default();
    for (i, mb) in mbs.iter().enumerate() {
        let x = i % mb_w;
        if x == 0 {
            left = Nz::default();
        }
        if use_skip && mb.skip {
            skip_contexts(&mut above[x], &mut left, mb.is_i4);
        } else {
            put_mb(sink, probs, mb, &mut above[x], &mut left);
        }
    }
}

/// Default probabilities, updated where the gathered statistics pay for
/// the update.
fn adapt_probs(mbs: &[MbCoded], mb_w: usize) -> ([u8; PROBS_LEN], [bool; PROBS_LEN]) {
    let mut stats = TokenStats::new();
    walk_tokens(
        &mut stats,
        mbs,
        mb_w,
        &COEFF_PROBS_DEFAULT,
        mbs.iter().any(|m| m.skip),
    );
    stats.optimise(&COEFF_PROBS_DEFAULT)
}

fn skip_probability(mbs: &[MbCoded]) -> Option<u8> {
    let skipped = mbs.iter().filter(|m| m.skip).count();
    if skipped == 0 {
        return None;
    }
    let coded = mbs.len() - skipped;
    Some(((coded * 256 + mbs.len() / 2) / mbs.len()).clamp(1, 255) as u8)
}

fn write_tokens(mbs: &[MbCoded], mb_w: usize, probs: &[u8; PROBS_LEN], use_skip: bool) -> Vec<u8> {
    let mut be = BoolEncoder::with_capacity(mbs.len() * 64);
    walk_tokens(&mut be, mbs, mb_w, probs, use_skip);
    be.finish()
}

/// The first partition: frame header, probability updates, modes.
fn write_modes(
    mbs: &[MbCoded],
    mb_w: usize,
    q: i32,
    probs: &([u8; PROBS_LEN], [bool; PROBS_LEN]),
    skip_prob: Option<u8>,
) -> Vec<u8> {
    let mut be = BoolEncoder::with_capacity(mbs.len() * 4 + 1200);
    be.write_flag(false); // colour space
    be.write_flag(false); // clamping required
    be.write_flag(false); // no segmentation
    be.write_flag(false); // normal loop filter
    be.write_literal(filter_level(q), 6);
    be.write_literal(0, 3); // sharpness
    be.write_flag(false); // no loop filter deltas
    be.write_literal(0, 2); // one token partition
    be.write_literal(q as u32, 7);
    for _ in 0..5 {
        be.write_flag(false); // no quantiser deltas
    }
    be.write_flag(false); // refresh entropy probabilities (ignored)
    for ((&update_prob, &update), &value) in COEFF_UPDATE_PROBS.iter().zip(&probs.1).zip(&probs.0) {
        be.write_bool(update_prob, update);
        if update {
            be.write_literal(u32::from(value), 8);
        }
    }
    be.write_flag(skip_prob.is_some());
    if let Some(p) = skip_prob {
        be.write_literal(u32::from(p), 8);
    }
    let mut above = vec![[B_DC; 4]; mb_w];
    let mut left = [B_DC; 4];
    for (i, mb) in mbs.iter().enumerate() {
        let x = i % mb_w;
        if x == 0 {
            left = [B_DC; 4];
        }
        if let Some(p) = skip_prob {
            be.write_bool(p, mb.skip);
        }
        write_mb_modes(&mut be, mb, &mut above[x], &mut left);
    }
    be.finish()
}

fn write_mb_modes(be: &mut BoolEncoder, mb: &MbCoded, above: &mut [u8; 4], left: &mut [u8; 4]) {
    if mb.is_i4 {
        be.write_bool(KF_YMODE_PROBS[0], false);
        for b in 0..16 {
            let (bx, by) = (b % 4, b / 4);
            let a = if by == 0 { above[bx] } else { mb.bmodes[b - 4] };
            let l = if bx == 0 { left[by] } else { mb.bmodes[b - 1] };
            for &(node, bit) in bmode_path(mb.bmodes[b]) {
                be.write_bool(bmode_prob(a, l, node), bit);
            }
        }
        *above = [mb.bmodes[12], mb.bmodes[13], mb.bmodes[14], mb.bmodes[15]];
        *left = [mb.bmodes[3], mb.bmodes[7], mb.bmodes[11], mb.bmodes[15]];
    } else {
        for (p, bit) in ymode_path(mb.ymode) {
            be.write_bool(p, bit);
        }
        *above = [mb.ymode.implied_bmode(); 4];
        *left = [mb.ymode.implied_bmode(); 4];
    }
    for &(p, bit) in uvmode_path(mb.uvmode) {
        be.write_bool(p, bit);
    }
}

/// Decisions coding a 16x16 mode (after the "not 4x4" decision).
pub(crate) fn ymode_path(mode: MbMode) -> [(u8, bool); 3] {
    let p = KF_YMODE_PROBS;
    match mode {
        MbMode::Dc => [(p[0], true), (p[1], false), (p[2], false)],
        MbMode::V => [(p[0], true), (p[1], false), (p[2], true)],
        MbMode::H => [(p[0], true), (p[1], true), (p[3], false)],
        MbMode::Tm => [(p[0], true), (p[1], true), (p[3], true)],
    }
}

pub(crate) fn uvmode_path(mode: MbMode) -> &'static [(u8, bool)] {
    const P: [u8; 3] = KF_UVMODE_PROBS;
    match mode {
        MbMode::Dc => &[(P[0], false)],
        MbMode::V => &[(P[0], true), (P[1], false)],
        MbMode::H => &[(P[0], true), (P[1], true), (P[2], false)],
        MbMode::Tm => &[(P[0], true), (P[1], true), (P[2], true)],
    }
}

/// Probability at tree node `node` for context modes `a` (above) and
/// `l` (left).
#[inline]
pub(crate) fn bmode_prob(a: u8, l: u8, node: usize) -> u8 {
    KF_BMODE_PROBS[(usize::from(a) * NUM_BMODES + usize::from(l)) * (NUM_BMODES - 1) + node]
}

/// The (probability index, bit) decisions leading to `mode` in
/// [`BMODE_TREE`].
fn bmode_path(mode: u8) -> &'static [(usize, bool)] {
    const DEPTH: usize = NUM_BMODES - 1;
    type Path = ([(usize, bool); DEPTH], usize);
    const fn walk(tree: &mut [Path; NUM_BMODES], node: usize, mut path: Path) {
        let mut branch = 0;
        while branch < 2 {
            path.0[path.1] = (node / 2, branch != 0);
            let next = BMODE_TREE[node + branch];
            let child = (path.0, path.1 + 1);
            if next <= 0 {
                tree[(-next) as usize] = child;
            } else {
                walk(tree, next as usize, child);
            }
            branch += 1;
        }
    }
    static PATHS: [Path; NUM_BMODES] = {
        let empty = ([(0, false); DEPTH], 0);
        let mut paths = [empty; NUM_BMODES];
        walk(&mut paths, 0, empty);
        paths
    };
    let (steps, len) = &PATHS[usize::from(mode)];
    &steps[..*len]
}

/// Cost in 1/256 bit of coding sub-block `mode` in context `(a, l)`.
pub(crate) fn bmode_cost(a: u8, l: u8, mode: u8) -> u32 {
    bmode_path(mode)
        .iter()
        .map(|&(node, bit)| bit_cost(bmode_prob(a, l, node), bit))
        .sum()
}
