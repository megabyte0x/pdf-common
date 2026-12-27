//! Macroblock headers of the first partition (RFC 6386 section 11):
//! segment, skip flag and intra prediction modes.

use super::bool_decoder::{BoolDecoder, Prob};
use super::header::{FrameHeader, NUM_SEGMENTS};
use super::tables::KF_BMODE_PROBS;
use super::{
    B_DC, B_HD, B_HE, B_HU, B_LD, B_RD, B_TM, B_VE, B_VL, B_VR, KF_UVMODE_PROBS, KF_YMODE_PROBS,
    MbMode, NUM_BMODES,
};

/// Probabilities along one sub-block mode tree.
const BMODE_PROBS: usize = NUM_BMODES - 1;
/// Sub-block mode probabilities by the mode above, then the mode to the
/// left.
type BmodeProbs = [[[Prob; BMODE_PROBS]; NUM_BMODES]; NUM_BMODES];

/// [`KF_BMODE_PROBS`] with its context dimensions restored.
static BMODE_PROBS_BY_CONTEXT: BmodeProbs = {
    let mut out = [[[Prob::new(0); BMODE_PROBS]; NUM_BMODES]; NUM_BMODES];
    let mut i = 0;
    while i < KF_BMODE_PROBS.len() {
        let context = i / BMODE_PROBS;
        out[context / NUM_BMODES][context % NUM_BMODES][i % BMODE_PROBS] =
            Prob::new(KF_BMODE_PROBS[i]);
        i += 1;
    }
    out
};

/// Luma prediction of one macroblock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Luma {
    Whole(MbMode),
    SubBlocks([u8; 16]),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct MbHeader {
    pub segment: usize,
    pub skip: bool,
    pub luma: Luma,
    pub chroma: MbMode,
}

/// Reads the header of one macroblock; `above` and `left` are the modes
/// of the adjoining sub-blocks and are updated for the next macroblocks.
pub(crate) fn read_mb_header(
    first: &mut BoolDecoder<'_>,
    header: &FrameHeader,
    above: &mut [u8; 4],
    left: &mut [u8; 4],
) -> MbHeader {
    // A local copy keeps the decoder in registers.
    let mut bd = first.clone();
    let segment = if header.update_segment_map {
        let p = header.segment_probs;
        if bd.read_bool(p[0]) {
            2 + bd.read_bit(Prob::new(p[2])) as usize
        } else {
            bd.read_bit(Prob::new(p[1])) as usize
        }
    } else {
        0
    };
    assert!(segment < NUM_SEGMENTS);
    let skip = header.skip_prob.is_some_and(|p| bd.read_bool(p));
    let luma = if bd.read_bool(KF_YMODE_PROBS[0]) {
        let mode = read_whole_mode(&mut bd);
        *above = [mode.implied_bmode(); 4];
        *left = [mode.implied_bmode(); 4];
        Luma::Whole(mode)
    } else {
        Luma::SubBlocks(read_sub_modes(&mut bd, above, left))
    };
    let chroma = read_chroma_mode(&mut bd);
    *first = bd;
    MbHeader {
        segment,
        skip,
        luma,
        chroma,
    }
}

#[inline(always)]
fn read_whole_mode(bd: &mut BoolDecoder<'_>) -> MbMode {
    if bd.read_bool(KF_YMODE_PROBS[1]) {
        if bd.read_bool(KF_YMODE_PROBS[3]) {
            MbMode::Tm
        } else {
            MbMode::H
        }
    } else if bd.read_bool(KF_YMODE_PROBS[2]) {
        MbMode::V
    } else {
        MbMode::Dc
    }
}

#[inline(always)]
fn read_chroma_mode(bd: &mut BoolDecoder<'_>) -> MbMode {
    if !bd.read_bool(KF_UVMODE_PROBS[0]) {
        MbMode::Dc
    } else if !bd.read_bool(KF_UVMODE_PROBS[1]) {
        MbMode::V
    } else if bd.read_bool(KF_UVMODE_PROBS[2]) {
        MbMode::Tm
    } else {
        MbMode::H
    }
}

#[inline(always)]
fn read_sub_modes(bd: &mut BoolDecoder<'_>, above: &mut [u8; 4], left: &mut [u8; 4]) -> [u8; 16] {
    let mut modes = [0u8; 16];
    for (row, left) in modes.as_chunks_mut::<4>().0.iter_mut().zip(left) {
        for (mode, above) in row.iter_mut().zip(above.iter_mut()) {
            let probs = &BMODE_PROBS_BY_CONTEXT[usize::from(*above)][usize::from(*left)];
            *mode = read_bmode(bd, probs);
            *above = *mode;
            *left = *mode;
        }
    }
    modes
}

/// Walks the sub-block mode tree of section 11.2 (at most seven
/// decisions), as branches rather than table steps: each step through a
/// table would add a load to the decoder's dependency chain.
#[inline(always)]
fn read_bmode(bd: &mut BoolDecoder<'_>, p: &[Prob; BMODE_PROBS]) -> u8 {
    if !bd.read(p[0]) {
        return B_DC;
    }
    if !bd.read(p[1]) {
        return B_TM;
    }
    if !bd.read(p[2]) {
        return B_VE;
    }
    if !bd.read(p[3]) {
        if !bd.read(p[4]) {
            return B_HE;
        }
        return if bd.read(p[5]) { B_VR } else { B_RD };
    }
    if !bd.read(p[6]) {
        return B_LD;
    }
    if !bd.read(p[7]) {
        return B_VL;
    }
    if bd.read(p[8]) { B_HU } else { B_HD }
}

#[cfg(test)]
mod tests {
    use super::super::BMODE_TREE;
    use super::*;

    /// The generic tree walk of section 8.1.
    fn walk_tree(bd: &mut BoolDecoder<'_>, probs: &[u8]) -> u8 {
        let mut i = 0usize;
        for _ in 0..NUM_BMODES {
            let next = BMODE_TREE[i + usize::from(bd.read_bool(probs[i >> 1]))];
            if next <= 0 {
                return (-next) as u8;
            }
            i = next as usize;
        }
        unreachable!("the tree has nine inner nodes");
    }

    #[test]
    fn unrolled_tree_matches_the_tree_array() {
        let mut seed = 0x1234_5678_9abc_def1u64;
        let data: Vec<u8> = (0..4096)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed as u8
            })
            .collect();
        let (mut a, mut b) = (BoolDecoder::new(&data), BoolDecoder::new(&data));
        let mut seen = [false; NUM_BMODES];
        for i in 0..8192usize {
            let (above, left) = (i % NUM_BMODES, i / NUM_BMODES % NUM_BMODES);
            let base = (above * NUM_BMODES + left) * BMODE_PROBS;
            let mode = read_bmode(&mut a, &BMODE_PROBS_BY_CONTEXT[above][left]);
            assert_eq!(
                mode,
                walk_tree(&mut b, &KF_BMODE_PROBS[base..][..BMODE_PROBS])
            );
            seen[usize::from(mode)] = true;
        }
        assert_eq!(seen, [true; NUM_BMODES]);
    }
}
