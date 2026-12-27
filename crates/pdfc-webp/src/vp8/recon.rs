//! The pixel stage of the VP8 decoder: prediction, residuals, the loop
//! filter and colour conversion, one macroblock row at a time.
//!
//! Samples live in a strip of three macroblock rows that slides down the
//! frame, small enough to stay in the first-level cache. The loop filter
//! runs one macroblock row behind prediction: intra prediction reads the
//! *unfiltered* row above, which the delay leaves in place, so it needs
//! no separate copy.

use super::dsp::{idct_add, idct_dc_add};
use super::filter::{self, MbFilter, Plane};
use super::header::FrameHeader;
use super::modes::Luma;
use super::predict::{Edge4, Edges, predict_block, predict_sub_block};
use super::tokens::{KIND_DC, KIND_EMPTY, KIND_FULL, MB_BLOCKS, MbPlan, RowPlan};
use super::yuv::{ChromaRows, RowConverter};

/// Columns kept on either side of a plane: the constant left neighbours
/// of the first macroblock and the top-right pixels of the last.
const MARGIN_PX: usize = 16;
/// Prediction sees this value above the frame...
const ABOVE_FRAME: u8 = 127;
/// ...and this one to the left of it.
const LEFT_OF_FRAME: u8 = 129;
/// Luma rows at the bottom of a filtered macroblock row that cannot be
/// output yet: the filter of the next row changes three rows of each
/// plane, and upsampling blends in the next chroma row.
const PENDING_ROWS: usize = 9;

/// Three macroblock rows of one plane, with margins: finished samples
/// still needed, the row to filter, and the row being predicted.
struct Strip {
    data: Vec<u8>,
    stride: usize,
    /// Samples per macroblock side: 16 for luma, 8 for chroma.
    side: usize,
}

impl Strip {
    fn new(mb_width: usize, side: usize) -> Self {
        assert!(side == 8 || side == 16);
        assert!(mb_width <= super::header::MB_PER_SIDE_MAX);
        let stride = mb_width * side + 2 * MARGIN_PX;
        let mut data = vec![LEFT_OF_FRAME; stride * side * 3];
        // The row above the first predicted row, its corner included.
        data[(2 * side - 1) * stride..2 * side * stride].fill(ABOVE_FRAME);
        Self { data, stride, side }
    }

    /// Offset of the first sample of the row to filter.
    fn filter_origin(&self) -> usize {
        self.side * self.stride + MARGIN_PX
    }

    /// Offset of the first sample of the row being predicted.
    fn predict_origin(&self) -> usize {
        2 * self.side * self.stride + MARGIN_PX
    }

    /// Slides down by one macroblock row.
    fn advance(&mut self) {
        let row_bytes = self.side * self.stride;
        self.data.copy_within(row_bytes.., 0);
    }

    /// The samples of frame row `y`, given that macroblock row
    /// `filter_mb_y` is the one to filter.
    fn row(&self, y: usize, filter_mb_y: usize, len: usize) -> &[u8] {
        let strip_y = y + self.side - filter_mb_y * self.side;
        let start = strip_y * self.stride + MARGIN_PX;
        &self.data[start..start + len]
    }
}

/// Turns parsed macroblock rows into output pixels.
pub(crate) struct PixelStage<'o> {
    y: Strip,
    u: Strip,
    v: Strip,
    /// Filter strengths of the row to filter.
    filters: Vec<MbFilter>,
    simple_filter: bool,
    mb_height: usize,
    /// Macroblock rows predicted so far.
    rows_predicted: usize,
    /// Pixel rows written so far.
    rows_output: usize,
    width_px: usize,
    height_px: usize,
    converter: RowConverter,
    out: &'o mut Vec<u8>,
    alpha: Option<&'o [u8]>,
    bytes_per_px: usize,
}

impl<'o> PixelStage<'o> {
    /// `out` receives packed rows of 3 (RGB) or 4 (RGBA, with `alpha` or
    /// opaque) bytes per pixel.
    pub(crate) fn new(
        header: &FrameHeader,
        out: &'o mut Vec<u8>,
        alpha: Option<&'o [u8]>,
        bytes_per_px: usize,
    ) -> Self {
        let (width_px, height_px) = (header.width_px as usize, header.height_px as usize);
        assert!(bytes_per_px == 3 || bytes_per_px == 4);
        // Rows are appended, which saves zeroing the image first.
        assert_eq!(out.as_slice(), []);
        out.reserve_exact(width_px * height_px * bytes_per_px);
        assert!(alpha.is_none_or(|plane| plane.len() == width_px * height_px));
        Self {
            y: Strip::new(header.mb_width, 16),
            u: Strip::new(header.mb_width, 8),
            v: Strip::new(header.mb_width, 8),
            filters: vec![MbFilter::default(); header.mb_width],
            simple_filter: header.simple_filter,
            mb_height: header.mb_height,
            rows_predicted: 0,
            rows_output: 0,
            width_px,
            height_px,
            converter: RowConverter::new(width_px),
            out,
            alpha,
            bytes_per_px,
        }
    }

    /// Predicts the next macroblock row, then filters and outputs what
    /// that completes.
    pub(crate) fn push_row(&mut self, plan: &RowPlan) {
        assert!(self.rows_predicted < self.mb_height);
        assert_eq!(plan.mbs.len(), self.filters.len());
        let mut used = 0;
        for (mb_x, mb) in plan.mbs.iter().enumerate() {
            used += self.predict_mb(mb_x, mb, &plan.blocks[used..]);
        }
        debug_assert_eq!(used, plan.used);
        if self.rows_predicted > 0 {
            self.finish_row(self.rows_predicted - 1);
        }
        for (filter, mb) in self.filters.iter_mut().zip(&plan.mbs) {
            *filter = mb.filter;
        }
        self.rows_predicted += 1;
        for strip in [&mut self.y, &mut self.u, &mut self.v] {
            strip.advance();
        }
        if self.rows_predicted == self.mb_height {
            self.finish_row(self.mb_height - 1);
            assert_eq!(self.rows_output, self.height_px);
        }
    }

    /// Predicts one macroblock and adds its residual; returns the number
    /// of `blocks` consumed.
    fn predict_mb(&mut self, mb_x: usize, mb: &MbPlan, blocks: &[[i16; 16]]) -> usize {
        let (has_top, has_left) = (self.rows_predicted > 0, mb_x > 0);
        let mut residual = Residual {
            kinds: mb.kinds,
            blocks: blocks.iter(),
        };
        let stride = self.y.stride;
        let at = self.y.predict_origin() + mb_x * 16;
        let plane = &mut self.y.data[..];
        match mb.luma {
            Luma::Whole(mode) => {
                let e = edges::<16>(plane, at, stride, has_top, has_left);
                predict_block(mode, &e, &mut plane[at..], stride);
                residual.add_plane::<4>(plane, at, stride);
            }
            Luma::SubBlocks(modes) => {
                if has_top && mb_x + 1 == self.filters.len() {
                    // Nothing lies above-right of the last macroblock.
                    let last = plane[at - stride + 15];
                    plane[at - stride + 16..][..4].fill(last);
                }
                predict_sub_blocks(plane, at, stride, &modes, &mut residual);
            }
        }
        let stride = self.u.stride;
        let at = self.u.predict_origin() + mb_x * 8;
        for strip in [&mut self.u, &mut self.v] {
            let e = edges::<8>(&strip.data, at, stride, has_top, has_left);
            predict_block(mb.chroma, &e, &mut strip.data[at..], stride);
            residual.add_plane::<2>(&mut strip.data, at, stride);
        }
        debug_assert_eq!(residual.kinds, 0);
        blocks.len() - residual.blocks.len()
    }

    /// Filters macroblock row `mb_y` and outputs the rows it completes.
    fn finish_row(&mut self, mb_y: usize) {
        assert!(mb_y < self.mb_height);
        let (y_at, uv_at) = (self.y.filter_origin(), self.u.filter_origin());
        let mut y = Plane {
            data: &mut self.y.data,
            stride: self.y.stride,
        };
        if self.simple_filter {
            filter::simple_row(&mut y, y_at, mb_y > 0, &self.filters);
        } else {
            let mut u = Plane {
                data: &mut self.u.data,
                stride: self.u.stride,
            };
            let mut v = Plane {
                data: &mut self.v.data,
                stride: self.v.stride,
            };
            let planes = [&mut y, &mut u, &mut v];
            filter::normal_row(planes, [y_at, uv_at], mb_y > 0, &self.filters);
        }
        let end = if mb_y + 1 == self.mb_height {
            self.height_px
        } else {
            (mb_y + 1) * 16 - PENDING_ROWS
        };
        for row in self.rows_output..end {
            self.output_row(row, mb_y);
        }
        self.rows_output = end;
    }

    /// Converts pixel row `y` while macroblock row `mb_y` is the row
    /// just filtered.
    fn output_row(&mut self, y: usize, mb_y: usize) {
        let chroma_width = self.width_px.div_ceil(2);
        let chroma_height = self.height_px.div_ceil(2);
        let near = y / 2;
        let far = if y.is_multiple_of(2) {
            near.saturating_sub(1)
        } else {
            (near + 1).min(chroma_height - 1)
        };
        let chroma = ChromaRows {
            u_near: self.u.row(near, mb_y, chroma_width),
            u_far: self.u.row(far, mb_y, chroma_width),
            v_near: self.v.row(near, mb_y, chroma_width),
            v_far: self.v.row(far, mb_y, chroma_width),
        };
        let luma = self.y.row(y, mb_y, self.width_px);
        let row_bytes = self.width_px * self.bytes_per_px;
        let out = crate::vp8l::transform::append_row(self.out, y, row_bytes);
        let alpha = self
            .alpha
            .map(|plane| &plane[y * self.width_px..][..self.width_px]);
        if self.bytes_per_px == 4 {
            self.converter.convert::<4>(luma, &chroma, alpha, out);
        } else {
            self.converter.convert::<3>(luma, &chroma, None, out);
        }
    }
}

/// The blocks of a macroblock not yet added, in order.
struct Residual<'b> {
    /// Kinds of the remaining blocks, the next in the two lowest bits.
    kinds: u64,
    blocks: std::slice::Iter<'b, [i16; 16]>,
}

impl Residual<'_> {
    /// Adds the next block to the 4x4 pixels at `at`.
    #[inline]
    fn add_next(&mut self, plane: &mut [u8], at: usize, stride: usize) {
        let kind = self.kinds & 3;
        self.kinds >>= 2;
        if kind == KIND_EMPTY {
            return;
        }
        debug_assert!(kind == KIND_DC || kind == KIND_FULL);
        let Some(block) = self.blocks.next() else {
            debug_assert!(false, "every block that is not empty is stored");
            return;
        };
        if kind == KIND_DC {
            idct_dc_add(block[0], &mut plane[at..], stride);
        } else {
            idct_add(block, &mut plane[at..], stride);
        }
    }

    /// Adds the next `SIDE`x`SIDE` blocks to the plane at `at`.
    #[inline]
    fn add_plane<const SIDE: usize>(&mut self, plane: &mut [u8], at: usize, stride: usize) {
        const { assert!(SIDE * SIDE <= MB_BLOCKS) };
        let plane_bits = 2 * (SIDE * SIDE) as u32;
        if self.kinds & ((1 << plane_bits) - 1) == 0 {
            self.kinds >>= plane_bits;
            return;
        }
        for b in 0..SIDE * SIDE {
            let offset = (b / SIDE) * 4 * stride + (b % SIDE) * 4;
            self.add_next(plane, at + offset, stride);
        }
    }
}

/// Neighbours of the `N`x`N` block at `at`. The strip's margins hold the
/// values seen outside the frame.
fn edges<const N: usize>(
    plane: &[u8],
    at: usize,
    stride: usize,
    has_top: bool,
    has_left: bool,
) -> Edges<N> {
    let mut top = [0; N];
    top.copy_from_slice(&plane[at - stride..][..N]);
    Edges {
        top,
        left: core::array::from_fn(|i| plane[at + i * stride - 1]),
        top_left: plane[at - stride - 1],
        has_top,
        has_left,
    }
}

/// Predicts and completes the sixteen 4x4 luma blocks at `at` in order.
fn predict_sub_blocks(
    plane: &mut [u8],
    at: usize,
    stride: usize,
    modes: &[u8; 16],
    residual: &mut Residual<'_>,
) {
    // The rightmost blocks of every row use the pixels above-right of the
    // macroblock (section 12.3). Copies to the right of rows 3, 7 and 11
    // make that the ordinary case; the next macroblock overwrites them.
    let mut above_right = [0; 4];
    above_right.copy_from_slice(&plane[at - stride + 16..][..4]);
    for row in [3, 7, 11] {
        plane[at + row * stride + 16..][..4].copy_from_slice(&above_right);
    }
    for (b, &mode) in modes.iter().enumerate() {
        let block_at = at + (b / 4) * 4 * stride + (b % 4) * 4;
        let e = sub_block_edge(plane, block_at, stride);
        predict_sub_block(mode, &e, &mut plane[block_at..], stride);
        residual.add_next(plane, block_at, stride);
    }
}

/// Neighbours of the 4x4 block at `at`.
#[inline]
fn sub_block_edge(plane: &[u8], at: usize, stride: usize) -> Edge4 {
    let mut e: Edge4 = [0; 13];
    e[4..].copy_from_slice(&plane[at - stride - 1..][..9]);
    for row in 0..4 {
        e[3 - row] = plane[at + row * stride - 1];
    }
    e
}
