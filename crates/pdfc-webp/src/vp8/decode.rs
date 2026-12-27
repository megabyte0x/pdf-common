//! VP8 key-frame decoding (RFC 6386): drives the parser, which turns the
//! bitstream into one [`RowPlan`] per macroblock row, and the pixel stage
//! that turns those into output rows.

use super::B_DC;
use super::bool_decoder::BoolDecoder;
use super::header::{self, FrameHeader, PARTITIONS_MAX, PositionProbs, probs_by_position};
use super::modes::{Luma, read_mb_header};
use super::recon::PixelStage;
use super::tokens::{MB_BLOCKS, MbPlan, NzContext, RowPlan, read_residual, skip_residual};
use crate::error::DecodeError;
use crate::limits::Limits;
use crate::pipeline;

/// Where a frame's pixels go.
pub(crate) struct Output<'o> {
    /// Receives packed rows of `bytes_per_px` (3 or 4) bytes per pixel;
    /// empty on entry.
    pub pixels: &'o mut Vec<u8>,
    pub bytes_per_px: usize,
    /// Alpha plane of the frame's size; opaque when absent.
    pub alpha: Option<&'o [u8]>,
}

/// Reads macroblock rows from the bitstream.
struct Parser<'a> {
    header: &'a FrameHeader,
    /// The first partition: macroblock headers.
    first: BoolDecoder<'a>,
    /// The token partitions, which take macroblock rows in turn.
    tokens: Vec<BoolDecoder<'a>>,
    probs: Box<PositionProbs>,
    above_nz: Vec<NzContext>,
    above_bmodes: Vec<[u8; 4]>,
    rows_read: usize,
    /// Whether the CPU has `lzcnt` and BMI, for [`read_residual_fast`].
    lzcnt: bool,
}

/// [`read_residual`] built for `lzcnt` and BMI; only called when
/// [`Parser::lzcnt`] is set.
#[allow(clippy::inline_always)]
#[inline(always)]
fn read_residual_fast(
    tokens: &mut BoolDecoder<'_>,
    probs: &PositionProbs,
    mb: &super::modes::MbHeader,
    dq: &super::Dequant,
    above: &mut NzContext,
    left: &mut NzContext,
    blocks: &mut [[i16; 16]; MB_BLOCKS],
) -> (u64, usize) {
    #[cfg(target_arch = "x86_64")]
    {
        #[allow(unsafe_code)]
        // SAFETY: called only when `Parser::lzcnt` is set, which
        // `has_lzcnt` confirmed: the CPU supports every feature the
        // function is compiled for.
        unsafe {
            super::tokens::read_residual_lzcnt(tokens, probs, mb, dq, above, left, blocks)
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    read_residual(tokens, probs, mb, dq, above, left, blocks)
}

impl<'a> Parser<'a> {
    fn new(header: &'a FrameHeader, first: BoolDecoder<'a>, partitions: &[&'a [u8]]) -> Self {
        assert!(!partitions.is_empty() && partitions.len() <= PARTITIONS_MAX);
        Self {
            header,
            first,
            tokens: partitions.iter().map(|p| BoolDecoder::new(p)).collect(),
            probs: probs_by_position(&header.coeff_probs),
            above_nz: vec![NzContext::default(); header.mb_width],
            above_bmodes: vec![[B_DC; 4]; header.mb_width],
            rows_read: 0,
            #[cfg(target_arch = "x86_64")]
            lzcnt: super::tokens::has_lzcnt(),
            #[cfg(not(target_arch = "x86_64"))]
            lzcnt: false,
        }
    }

    /// Reads the next macroblock row into `plan`.
    fn read_row(&mut self, plan: &mut RowPlan) -> Result<(), DecodeError> {
        assert!(self.rows_read < self.header.mb_height);
        assert_eq!(plan.mbs.len(), self.header.mb_width);
        let partition = self.rows_read % self.tokens.len();
        let tokens = &mut self.tokens[partition];
        let mut left_nz = NzContext::default();
        let mut left_bmodes = [B_DC; 4];
        let mut used = 0;
        let above = self.above_nz.iter_mut().zip(&mut self.above_bmodes);
        for (slot, (above_nz, above_bmodes)) in plan.mbs.iter_mut().zip(above) {
            let mb = read_mb_header(&mut self.first, self.header, above_bmodes, &mut left_bmodes);
            let mut kinds = 0;
            if mb.skip {
                skip_residual(above_nz, &mut left_nz, &mb.luma);
            } else if let Some(room) = plan.blocks[used..].first_chunk_mut::<MB_BLOCKS>() {
                let dq = &self.header.dequant[mb.segment];
                let blocks;
                let (nz, left) = (above_nz, &mut left_nz);
                (kinds, blocks) = if self.lzcnt {
                    read_residual_fast(tokens, &self.probs, &mb, dq, nz, left, room)
                } else {
                    read_residual(tokens, &self.probs, &mb, dq, nz, left, room)
                };
                used += blocks;
            } else {
                debug_assert!(false, "a row plan has room for every block");
            }
            let is_4x4 = matches!(mb.luma, Luma::SubBlocks(_));
            let mut filter = self.header.filters[mb.segment][usize::from(is_4x4)];
            filter.inner = is_4x4 || kinds != 0;
            *slot = MbPlan {
                luma: mb.luma,
                chroma: mb.chroma,
                filter,
                kinds,
            };
        }
        plan.used = used;
        self.rows_read += 1;
        if self.first.is_overrun() || tokens.is_overrun() {
            return Err(DecodeError::Truncated);
        }
        Ok(())
    }
}

/// Checks the size of a `VP8 ` chunk payload against the frame it should
/// hold, then decodes it, on `threads` (1 or 2) threads.
pub(crate) fn decode_frame(
    data: &[u8],
    limits: &Limits,
    threads: usize,
    output: Output<'_>,
) -> Result<(), DecodeError> {
    assert!((1..=pipeline::THREADS_MAX).contains(&threads));
    let Output {
        pixels,
        bytes_per_px,
        alpha,
    } = output;
    let parsed = header::parse(data)?;
    let header = &parsed.header;
    limits.check_canvas(header.width_px, header.height_px)?;
    let mut parser = Parser::new(header, parsed.first, &parsed.partitions);
    let mut stage = PixelStage::new(header, pixels, alpha, bytes_per_px);
    if threads > 1 && header.mb_height > 1 {
        // The parser stays on this thread; prediction, the loop filter and
        // colour conversion move to a helper, one macroblock row behind.
        let plans = (0..pipeline::BUFFERS_IN_FLIGHT)
            .map(|_| RowPlan::new(header.mb_width))
            .collect();
        let outcome = pipeline::run(
            plans,
            stage,
            |stage: &mut PixelStage<'_>, plan: &RowPlan| stage.push_row(plan),
            |feeder| {
                for _ in 0..header.mb_height {
                    feeder.send_with(|plan| parser.read_row(plan))?;
                }
                Ok(())
            },
        );
        match outcome {
            pipeline::Outcome::Done(result) => return result,
            pipeline::Outcome::NotStarted(returned) => stage = returned,
        }
    }
    let mut plan = RowPlan::new(header.mb_width);
    for _ in 0..header.mb_height {
        parser.read_row(&mut plan)?;
        stage.push_row(&plan);
    }
    Ok(())
}
