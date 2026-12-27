//! The lossy format, VP8 key frames (RFC 6386): decoder and encoder.

pub(crate) mod bool_decoder;
pub(crate) mod bool_encoder;
pub(crate) mod decode;
pub(crate) mod dsp;
#[cfg(target_arch = "x86_64")]
mod dsp_sse2;
pub(crate) mod enc_mb;
#[cfg(target_arch = "x86_64")]
mod enc_sse2;
pub(crate) mod enc_tokens;
pub(crate) mod encode;
pub(crate) mod filter;
#[cfg(target_arch = "aarch64")]
mod filter_neon;
#[cfg(any(test, not(any(target_arch = "aarch64", target_arch = "x86_64"))))]
mod filter_portable;
#[cfg(target_arch = "x86_64")]
mod filter_sse2;
pub(crate) mod header;
pub(crate) mod modes;
pub(crate) mod predict;
pub(crate) mod recon;
pub(crate) mod tables;
pub(crate) mod tokens;
pub(crate) mod yuv;
#[cfg(target_arch = "aarch64")]
mod yuv_neon;
#[cfg(target_arch = "x86_64")]
mod yuv_ssse3;

/// Number of coefficient planes (block types) of section 13.3.
pub(crate) const NUM_TYPES: usize = 4;
/// Number of coefficient bands.
pub(crate) const NUM_BANDS: usize = 8;
/// Number of token contexts.
pub(crate) const NUM_CTX: usize = 3;
/// Number of token tree probabilities per context.
pub(crate) const NUM_PROBAS: usize = 11;

/// Block types (section 13.3).
pub(crate) const TYPE_Y_AFTER_Y2: usize = 0;
pub(crate) const TYPE_Y2: usize = 1;
pub(crate) const TYPE_CHROMA: usize = 2;
pub(crate) const TYPE_Y_WITH_DC: usize = 3;

/// Zigzag scan order: coefficient position of the `n`-th token.
pub(crate) const ZIGZAG: [usize; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];
/// Band of the `n`-th token (section 13.3); entry 16 is a sentinel.
pub(crate) const BANDS: [usize; 17] = [0, 1, 2, 3, 6, 4, 5, 6, 6, 6, 6, 6, 6, 6, 6, 7, 0];

/// Extra-bit probabilities of the large-value categories 3 to 6.
pub(crate) const CAT3_PROBS: [u8; 3] = [173, 148, 140];
pub(crate) const CAT4_PROBS: [u8; 4] = [176, 155, 140, 135];
pub(crate) const CAT5_PROBS: [u8; 5] = [180, 157, 141, 134, 130];
pub(crate) const CAT6_PROBS: [u8; 11] = [254, 254, 243, 230, 196, 177, 153, 140, 133, 130, 129];

/// 16x16 luma and 8x8 chroma prediction modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum MbMode {
    #[default]
    Dc,
    V,
    H,
    Tm,
}

/// 4x4 sub-block prediction modes, in the bitstream's numbering.
pub(crate) const B_DC: u8 = 0;
pub(crate) const B_TM: u8 = 1;
pub(crate) const B_VE: u8 = 2;
pub(crate) const B_HE: u8 = 3;
pub(crate) const B_LD: u8 = 4;
pub(crate) const B_RD: u8 = 5;
pub(crate) const B_VR: u8 = 6;
pub(crate) const B_VL: u8 = 7;
pub(crate) const B_HD: u8 = 8;
pub(crate) const B_HU: u8 = 9;
/// Number of 4x4 modes.
pub(crate) const NUM_BMODES: usize = 10;

/// Sub-block mode tree (section 11.2), in the usual tree-array form:
/// positive entries index the array, others are negated leaves.
pub(crate) const BMODE_TREE: [i8; 18] = [
    -(B_DC as i8),
    2,
    -(B_TM as i8),
    4,
    -(B_VE as i8),
    6,
    8,
    12,
    -(B_HE as i8),
    10,
    -(B_RD as i8),
    -(B_VR as i8),
    -(B_LD as i8),
    14,
    -(B_VL as i8),
    16,
    -(B_HD as i8),
    -(B_HU as i8),
];

/// Probabilities of the key-frame 16x16 mode tree.
pub(crate) const KF_YMODE_PROBS: [u8; 4] = [145, 156, 163, 128];
/// Probabilities of the key-frame chroma mode tree.
pub(crate) const KF_UVMODE_PROBS: [u8; 3] = [142, 114, 183];

impl MbMode {
    /// The sub-block mode implied for context purposes (section 11.3).
    pub(crate) fn implied_bmode(self) -> u8 {
        match self {
            Self::Dc => B_DC,
            Self::V => B_VE,
            Self::H => B_HE,
            Self::Tm => B_TM,
        }
    }
}

/// Clamps a quantiser index to 0..=127.
#[inline]
pub(crate) fn clamp_q(q: i32) -> usize {
    q.clamp(0, 127) as usize
}

/// Dequantisation factors of one segment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Dequant {
    /// `[dc, ac]` for luma blocks.
    pub y1: [i32; 2],
    /// `[dc, ac]` for the Y2 (WHT) block.
    pub y2: [i32; 2],
    /// `[dc, ac]` for chroma blocks.
    pub uv: [i32; 2],
}

impl Dequant {
    /// Factors for base index `q` and the five deltas of section 9.6
    /// (`y1dc, y2dc, y2ac, uvdc, uvac`), following section 14.1.
    pub(crate) fn new(q: i32, deltas: [i32; 5]) -> Self {
        let dc = |d: i32| i32::from(tables::DC_QUANT[clamp_q(q + d)]);
        let ac = |d: i32| i32::from(tables::AC_QUANT[clamp_q(q + d)]);
        Self {
            y1: [dc(deltas[0]), ac(0)],
            y2: [dc(deltas[1]) * 2, (ac(deltas[2]) * 155 / 100).max(8)],
            uv: [dc(deltas[3]).min(132), ac(deltas[4])],
        }
    }
}
