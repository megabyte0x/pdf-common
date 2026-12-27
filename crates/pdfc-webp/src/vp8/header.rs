//! The key-frame header of RFC 6386 sections 9 and 19.2.

use super::bool_decoder::{BoolDecoder, Prob};
use super::filter::MbFilter;
use super::tables::{COEFF_PROBS_DEFAULT, COEFF_UPDATE_PROBS};
use super::{BANDS, Dequant, NUM_BANDS, NUM_CTX, NUM_PROBAS, NUM_TYPES};
use crate::error::DecodeError;

/// Number of entries in a coefficient probability table.
pub(crate) const COEFF_PROBS_LEN: usize = NUM_TYPES * NUM_BANDS * NUM_CTX * NUM_PROBAS;
const _: () = assert!(COEFF_PROBS_LEN == COEFF_PROBS_DEFAULT.len());
const _: () = assert!(COEFF_PROBS_LEN == COEFF_UPDATE_PROBS.len());
/// Number of segments.
pub(crate) const NUM_SEGMENTS: usize = 4;
/// Bytes of the uncompressed key-frame header.
const UNCOMPRESSED_HEADER_BYTES: usize = 10;
/// Largest frame side in macroblocks: sides are 14-bit pixel counts.
pub(crate) const MB_PER_SIDE_MAX: usize = (1 << 14) / 16;
/// Largest number of DCT token partitions.
pub(crate) const PARTITIONS_MAX: usize = 8;

/// Token probabilities indexed by coefficient position rather than band:
/// `[type][position 0..=16][context][node]`.
pub(crate) type PositionProbs = [BlockProbs; NUM_TYPES];
/// The probabilities of one block type: `[position][context][node]`.
pub(crate) type BlockProbs = [[[Prob; NUM_PROBAS]; NUM_CTX]; 17];

/// Expands band-indexed probabilities to position-indexed ones.
// The array is 18 KB: fine for one shallow frame, and then it is boxed.
#[allow(clippy::large_stack_arrays)]
pub(crate) fn probs_by_position(probs: &[u8; COEFF_PROBS_LEN]) -> Box<PositionProbs> {
    let mut out = Box::new([[[[Prob::default(); NUM_PROBAS]; NUM_CTX]; 17]; NUM_TYPES]);
    for (t, per_type) in out.iter_mut().enumerate() {
        for (n, per_pos) in per_type.iter_mut().enumerate() {
            for (c, per_ctx) in per_pos.iter_mut().enumerate() {
                let base = ((t * NUM_BANDS + BANDS[n]) * NUM_CTX + c) * NUM_PROBAS;
                for (slot, &p) in per_ctx.iter_mut().zip(&probs[base..base + NUM_PROBAS]) {
                    *slot = Prob::new(p);
                }
            }
        }
    }
    out
}

/// Everything in the frame header needed to decode macroblocks.
#[derive(Clone, Debug)]
pub(crate) struct FrameHeader {
    pub width_px: u32,
    pub height_px: u32,
    pub mb_width: usize,
    pub mb_height: usize,
    /// Segment ids are coded per macroblock.
    pub update_segment_map: bool,
    pub segment_probs: [u8; 3],
    pub dequant: [Dequant; NUM_SEGMENTS],
    /// Simple (luma-only) loop filter instead of the normal one.
    pub simple_filter: bool,
    /// Filter strength per segment, `[segment][is_4x4]`.
    pub filters: [[MbFilter; 2]; NUM_SEGMENTS],
    pub coeff_probs: Box<[u8; COEFF_PROBS_LEN]>,
    /// Probability that a macroblock is not skipped, if skipping is on.
    pub skip_prob: Option<u8>,
}

/// Header plus the bool decoder of the first partition (positioned at the
/// first macroblock header) and the token partitions.
pub(crate) struct Parsed<'a> {
    pub header: FrameHeader,
    pub first: BoolDecoder<'a>,
    pub partitions: Vec<&'a [u8]>,
}

struct SegmentHeader {
    enabled: bool,
    update_map: bool,
    absolute: bool,
    quantizer: [i32; NUM_SEGMENTS],
    filter_level: [i32; NUM_SEGMENTS],
    probs: [u8; 3],
}

struct FilterHeader {
    simple: bool,
    level: i32,
    sharpness: u8,
    use_deltas: bool,
    ref_delta0: i32,
    mode_delta0: i32,
}

/// Parses a `VP8 ` chunk payload up to the first macroblock.
pub(crate) fn parse(data: &[u8]) -> Result<Parsed<'_>, DecodeError> {
    if data.len() < UNCOMPRESSED_HEADER_BYTES {
        return Err(DecodeError::Truncated);
    }
    let tag = u32::from(data[0]) | u32::from(data[1]) << 8 | u32::from(data[2]) << 16;
    if tag & 1 != 0 {
        return Err(DecodeError::Unsupported("VP8 interframe"));
    }
    if (tag >> 1) & 7 > 3 {
        return Err(DecodeError::Unsupported("VP8 profile above 3"));
    }
    if (tag >> 4) & 1 == 0 {
        return Err(DecodeError::Unsupported("VP8 frame not marked for display"));
    }
    let first_size = (tag >> 5) as usize;
    if data[3..6] != [0x9d, 0x01, 0x2a] {
        return Err(DecodeError::Malformed("bad VP8 start code"));
    }
    let width_px = u32::from(u16::from_le_bytes([data[6], data[7]]) & 0x3fff);
    let height_px = u32::from(u16::from_le_bytes([data[8], data[9]]) & 0x3fff);
    if width_px == 0 || height_px == 0 {
        return Err(DecodeError::Malformed("VP8 frame has zero size"));
    }
    let rest = &data[UNCOMPRESSED_HEADER_BYTES..];
    if first_size > rest.len() {
        return Err(DecodeError::Truncated);
    }
    let (first_data, after) = rest.split_at(first_size);
    let mut bd = BoolDecoder::new(first_data);
    let _color_space = bd.read_flag();
    let _clamping = bd.read_flag();
    let seg = read_segment_header(&mut bd);
    let filter = read_filter_header(&mut bd);
    let num_partitions = 1usize << bd.read_literal(2);
    let partitions = split_partitions(after, num_partitions)?;
    let base_q = bd.read_literal(7) as i32;
    let deltas: [i32; 5] = core::array::from_fn(|_| bd.read_optional_signed(4));
    let _refresh_entropy = bd.read_flag();
    let coeff_probs = read_coeff_probs(&mut bd);
    let skip_prob = bd.read_flag().then(|| bd.read_literal(8) as u8);
    if bd.is_overrun() {
        return Err(DecodeError::Truncated);
    }
    let mut dequant = [Dequant::default(); NUM_SEGMENTS];
    let mut filters = [[MbFilter::default(); 2]; NUM_SEGMENTS];
    for s in 0..NUM_SEGMENTS {
        let (q, level) = if seg.enabled {
            if seg.absolute {
                (seg.quantizer[s], seg.filter_level[s])
            } else {
                (
                    base_q + seg.quantizer[s],
                    filter.level + seg.filter_level[s],
                )
            }
        } else {
            (base_q, filter.level)
        };
        dequant[s] = Dequant::new(q, deltas);
        for (i4, f) in filters[s].iter_mut().enumerate() {
            // Deltas apply before clamping, as in the reference decoders.
            let mut lvl = level;
            if filter.level == 0 {
                // A frame level of zero turns the filter off whatever the
                // segments and deltas say (RFC 6386 section 9.6).
                lvl = 0;
            } else if filter.use_deltas {
                lvl += filter.ref_delta0;
                if i4 == 1 {
                    lvl += filter.mode_delta0;
                }
            }
            *f = MbFilter::new(lvl, filter.sharpness, false);
        }
    }
    let header = FrameHeader {
        width_px,
        height_px,
        mb_width: (width_px as usize).div_ceil(16),
        mb_height: (height_px as usize).div_ceil(16),
        update_segment_map: seg.enabled && seg.update_map,
        segment_probs: seg.probs,
        dequant,
        simple_filter: filter.simple,
        filters,
        coeff_probs,
        skip_prob,
    };
    Ok(Parsed {
        header,
        first: bd,
        partitions,
    })
}

fn read_segment_header(bd: &mut BoolDecoder<'_>) -> SegmentHeader {
    let mut seg = SegmentHeader {
        enabled: bd.read_flag(),
        update_map: false,
        absolute: true,
        quantizer: [0; NUM_SEGMENTS],
        filter_level: [0; NUM_SEGMENTS],
        probs: [255; 3],
    };
    if seg.enabled {
        seg.update_map = bd.read_flag();
        let update_data = bd.read_flag();
        if update_data {
            seg.absolute = bd.read_flag();
            for q in &mut seg.quantizer {
                *q = bd.read_optional_signed(7);
            }
            for l in &mut seg.filter_level {
                *l = bd.read_optional_signed(6);
            }
        }
        if seg.update_map {
            for p in &mut seg.probs {
                *p = if bd.read_flag() {
                    bd.read_literal(8) as u8
                } else {
                    255
                };
            }
        }
    }
    seg
}

fn read_filter_header(bd: &mut BoolDecoder<'_>) -> FilterHeader {
    let simple = bd.read_flag();
    let level = bd.read_literal(6) as i32;
    let sharpness = bd.read_literal(3) as u8;
    let use_deltas = bd.read_flag();
    let mut ref_delta0 = 0;
    let mut mode_delta0 = 0;
    if use_deltas && bd.read_flag() {
        let mut ref_deltas = [0i32; 4];
        let mut mode_deltas = [0i32; 4];
        for d in &mut ref_deltas {
            *d = bd.read_optional_signed(6);
        }
        for d in &mut mode_deltas {
            *d = bd.read_optional_signed(6);
        }
        ref_delta0 = ref_deltas[0];
        mode_delta0 = mode_deltas[0];
    }
    FilterHeader {
        simple,
        level,
        sharpness,
        use_deltas,
        ref_delta0,
        mode_delta0,
    }
}

fn split_partitions(data: &[u8], count: usize) -> Result<Vec<&[u8]>, DecodeError> {
    debug_assert!(count.is_power_of_two() && count <= PARTITIONS_MAX);
    let table_bytes = 3 * (count - 1);
    if data.len() < table_bytes {
        return Err(DecodeError::Truncated);
    }
    let (table, mut rest) = data.split_at(table_bytes);
    let mut parts = Vec::with_capacity(count);
    for size in table.as_chunks::<3>().0 {
        let size = usize::from(size[0]) | usize::from(size[1]) << 8 | usize::from(size[2]) << 16;
        let (part, tail) = rest.split_at(size.min(rest.len()));
        parts.push(part);
        rest = tail;
    }
    parts.push(rest);
    Ok(parts)
}

fn read_coeff_probs(bd: &mut BoolDecoder<'_>) -> Box<[u8; COEFF_PROBS_LEN]> {
    let mut probs = Box::new(COEFF_PROBS_DEFAULT);
    for (p, &update) in probs.iter_mut().zip(COEFF_UPDATE_PROBS.iter()) {
        if bd.read_bool(update) {
            *p = bd.read_literal(8) as u8;
        }
    }
    probs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vp8::bool_encoder::BoolEncoder;

    /// A 16x16 key-frame header with this filter level, and loop filter
    /// deltas that alone would raise the level.
    fn header_with_level(level: u32) -> FrameHeader {
        let mut bits = BoolEncoder::with_capacity(1024);
        bits.write_literal(0, 2); // Colour space and clamping.
        bits.write_flag(false); // No segments.
        bits.write_flag(false); // Normal filter.
        bits.write_literal(level, 6);
        bits.write_literal(0, 3); // Sharpness.
        bits.write_literal(3, 2); // Deltas, updated.
        for delta in [2, 0, 0, 0, 4, 0, 0, 0] {
            bits.write_flag(delta != 0);
            if delta != 0 {
                bits.write_literal(delta, 6);
                bits.write_flag(false);
            }
        }
        bits.write_literal(0, 2); // One token partition.
        bits.write_literal(4, 7); // Quantizer.
        bits.write_literal(0, 6); // No quantizer deltas, no refresh.
        for &update in &COEFF_UPDATE_PROBS {
            bits.write_bool(update, false);
        }
        bits.write_flag(false); // No skipping.
        let first = bits.finish();
        let tag = (first.len() as u32) << 5 | 1 << 4;
        let mut data = tag.to_le_bytes()[..3].to_vec();
        data.extend_from_slice(&[0x9d, 0x01, 0x2a, 16, 0, 16, 0]);
        data.extend_from_slice(&first);
        parse(&data).expect("a valid header").header
    }

    #[test]
    fn filter_level_zero_overrides_the_deltas() {
        let levels = |level| header_with_level(level).filters[0].map(|f| f.level);
        assert_eq!(levels(0), [0, 0]);
        assert_eq!(levels(1), [3, 7]);
    }
}
