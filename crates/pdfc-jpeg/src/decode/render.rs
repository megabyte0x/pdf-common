//! From coefficients to output pixels, one MCU row at a time: inverse DCT
//! into a ring of three sample strips per component, then upsampling and
//! colour conversion of the previous MCU row, whose neighbours above and
//! below are then both available for fancy upsampling.

use super::convert;
use super::frame::Frame;
use super::idct::{self, Support};
use super::types::{ColorSpace, DecodeOptions, OutputFormat, Upsampling};
use super::upsample;
use crate::DecodeError;

/// Strips kept per component: the previous, current and next MCU rows.
const RING_STRIPS: usize = 3;

/// How one component maps onto output pixels.
#[derive(Clone, Debug)]
struct PlaneLayout {
    /// Bytes per strip row: blocks across times the block size.
    stride: usize,
    /// Rows per strip: `v` blocks of `block_size` rows.
    strip_rows: usize,
    /// Size in samples at the output scale.
    width: usize,
    height: usize,
    h: usize,
    v: usize,
    /// Whether the output needs this component at all.
    needed: bool,
    /// Whether output rows read samples of neighbouring MCU rows (fancy
    /// vertical upsampling).
    context: bool,
    /// Copied straight from the strip (no upsampling).
    direct: bool,
    quant: [u16; 64],
}

/// Everything about the output that every band shares.
#[derive(Clone, Debug)]
pub(crate) struct Layout {
    planes: Vec<PlaneLayout>,
    format: OutputFormat,
    color_space: ColorSpace,
    /// Adobe CMYK stores inverted samples.
    cmyk_inverted: bool,
    upsampling: Upsampling,
    block_size: usize,
    h_max: usize,
    v_max: usize,
    /// Output rows per MCU row.
    mcu_rows_px: usize,
    mcus_y: usize,
    width: usize,
    height: usize,
}

/// Output size for a frame at `block_size` samples per block side.
pub(crate) fn output_size(frame: &Frame, block_size: usize) -> (usize, usize) {
    (
        (frame.width * block_size).div_ceil(8),
        (frame.height * block_size).div_ceil(8),
    )
}

/// A vector of `count` default values, or an error if it cannot be
/// allocated.
pub(crate) fn zeroed<T: Copy + Default>(count: usize) -> Result<Vec<T>, DecodeError> {
    let mut v = Vec::new();
    v.try_reserve_exact(count)
        .map_err(|_| DecodeError::OutOfMemory)?;
    v.resize(count, T::default());
    Ok(v)
}

impl Layout {
    pub(crate) fn new(
        frame: &Frame,
        color_space: ColorSpace,
        adobe: bool,
        options: &DecodeOptions,
    ) -> Self {
        let block_size = options.scale.block_size();
        let (width, height) = output_size(frame, block_size);
        assert!(width > 0 && height > 0);
        let luma_only = options.format == OutputFormat::Gray8 && color_space == ColorSpace::YCbCr;
        let fancy = options.upsampling == Upsampling::Fancy;
        let planes = frame
            .components
            .iter()
            .enumerate()
            .map(|(index, c)| {
                let integral = frame.h_max.is_multiple_of(c.h) && frame.v_max.is_multiple_of(c.v);
                let v_ratio = frame.v_max / c.v;
                PlaneLayout {
                    stride: c.blocks_w * block_size,
                    strip_rows: c.v * block_size,
                    width: (frame.width * c.h * block_size).div_ceil(frame.h_max * 8),
                    height: (frame.height * c.v * block_size).div_ceil(frame.v_max * 8),
                    h: c.h,
                    v: c.v,
                    needed: !luma_only || index == 0,
                    context: fancy && integral && v_ratio == 2,
                    direct: c.h == frame.h_max && c.v == frame.v_max,
                    quant: [0; 64],
                }
            })
            .collect();
        Self {
            planes,
            format: options.format,
            color_space,
            cmyk_inverted: adobe,
            upsampling: options.upsampling,
            block_size,
            h_max: frame.h_max,
            v_max: frame.v_max,
            mcu_rows_px: frame.v_max * block_size,
            mcus_y: frame.mcus_y,
            width,
            height,
        }
    }

    /// Output width and height in pixels.
    pub(crate) fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    /// Whether only DC coefficients are used (one sample per block).
    pub(crate) fn dc_only(&self) -> bool {
        self.block_size == 1
    }

    /// Bytes of one output row.
    pub(crate) fn line_bytes(&self) -> usize {
        self.width * self.format.bytes_per_pixel()
    }

    /// Output rows of one MCU row.
    pub(crate) fn mcu_rows_px(&self) -> usize {
        self.mcu_rows_px
    }

    /// Sets the quantization table of component `index`.
    pub(crate) fn set_quant(&mut self, index: usize, quant: &[u16; 64]) {
        self.planes[index].quant = *quant;
    }

    /// Whether component `index` contributes to the output.
    pub(crate) fn needed(&self, index: usize) -> bool {
        self.planes[index].needed
    }

    /// The MCU rows a band emitting MCU rows `first..end` must be fed:
    /// one more on each side when some component reads across rows.
    pub(crate) fn feed_rows(&self, first: usize, end: usize) -> std::ops::Range<usize> {
        if self.planes.iter().any(|p| p.needed && p.context) {
            first.saturating_sub(1)..(end + 1).min(self.mcus_y)
        } else {
            first..end
        }
    }

    fn direct_gray(&self) -> bool {
        self.format == OutputFormat::Gray8
            && matches!(self.color_space, ColorSpace::Gray | ColorSpace::YCbCr)
            && self.planes[0].direct
    }

    /// Bytes of working memory one band renderer holds.
    pub(crate) fn renderer_bytes(&self) -> u64 {
        let strips: usize = self
            .planes
            .iter()
            .map(|p| p.stride * p.strip_rows * RING_STRIPS)
            .sum();
        (strips + self.width * 6) as u64
    }
}

/// One component's ring of strips.
struct Plane {
    /// `RING_STRIPS` strips, row-major.
    samples: Vec<u8>,
    layout: PlaneLayout,
}

impl Plane {
    #[inline(always)]
    fn row(&self, sample_row: usize) -> &[u8] {
        let layout = &self.layout;
        let ring_row = sample_row.min(layout.height - 1) % (RING_STRIPS * layout.strip_rows);
        &self.samples[ring_row * layout.stride..(ring_row + 1) * layout.stride]
    }
}

/// Upsamples and converts decoded strips into the output rows of one band
/// of MCU rows (the whole image when decoding on one thread).
pub(crate) struct Renderer<'a> {
    pub(crate) layout: &'a Layout,
    planes: Vec<Plane>,
    /// MCU rows `first..end` are emitted, into `out`.
    first: usize,
    end: usize,
    /// The next MCU row to be fed, and the next to be emitted.
    next_fed: usize,
    next_emitted: usize,
    /// Upsampled rows, one per component, `width` long.
    rows: [Vec<u8>; 4],
    sums: Vec<u16>,
    out: &'a mut [u8],
}

impl<'a> Renderer<'a> {
    /// A renderer emitting MCU rows `first..end` into `out`, which holds
    /// exactly their output rows.
    pub(crate) fn new(
        layout: &'a Layout,
        first: usize,
        end: usize,
        out: &'a mut [u8],
    ) -> Result<Self, DecodeError> {
        assert!(first < end && end <= layout.mcus_y);
        let first_px = first * layout.mcu_rows_px;
        let end_px = (end * layout.mcu_rows_px).min(layout.height);
        assert_eq!(out.len(), (end_px - first_px) * layout.line_bytes());
        let mut planes = Vec::with_capacity(layout.planes.len());
        for p in &layout.planes {
            let size = if p.needed && !layout.direct_gray() {
                p.stride * p.strip_rows * RING_STRIPS
            } else {
                0
            };
            planes.push(Plane {
                samples: zeroed(size)?,
                layout: p.clone(),
            });
        }
        let width = if layout.planes.iter().any(|p| p.needed && !p.direct) {
            layout.width
        } else {
            0
        };
        Ok(Self {
            layout,
            planes,
            first,
            end,
            next_fed: layout.feed_rows(first, end).start,
            next_emitted: first,
            rows: [
                zeroed(width)?,
                zeroed(width)?,
                zeroed(width)?,
                zeroed(width)?,
            ],
            sums: zeroed(width)?,
            out,
        })
    }

    /// Transforms block (`bx`, `by`) of component `index` into its strip.
    #[inline(always)]
    pub(crate) fn block(
        &mut self,
        index: usize,
        bx: usize,
        by: usize,
        coefficients: &[i16; 64],
        support: Support,
    ) {
        let size = self.layout.block_size;
        let plane = &mut self.planes[index];
        let layout = &plane.layout;
        if !layout.needed {
            return;
        }
        // Sampling factors are 1 to 4: dividing by a constant avoids a
        // division instruction per block.
        let mcu_row = match layout.v {
            1 => by,
            2 => by / 2,
            3 => by / 3,
            _ => by / 4,
        };
        if !layout.context && (mcu_row < self.first || mcu_row >= self.end) {
            return;
        }
        if self.layout.direct_gray() {
            debug_assert_eq!(index, 0);
            let stride = self.layout.width;
            let (x, y) = (bx * size, by * size);
            if x >= stride || y >= self.layout.height {
                return;
            }
            let start = (y - self.first * self.layout.mcu_rows_px) * stride + x;
            let target = &mut self.out[start..];
            if x + size <= stride && y + size <= self.layout.height {
                idct::idct(coefficients, &layout.quant, size, support, target, stride);
            } else {
                let mut edge = [0u8; 64];
                idct::idct(coefficients, &layout.quant, size, support, &mut edge, 8);
                let width = size.min(stride - x);
                for r in 0..size.min(self.layout.height - y) {
                    target[r * stride..r * stride + width]
                        .copy_from_slice(&edge[r * 8..r * 8 + width]);
                }
            }
            return;
        }
        let within = by - mcu_row * layout.v;
        let ring_row = ((mcu_row % RING_STRIPS) * layout.v + within) * size;
        debug_assert_eq!(ring_row, (by * size) % (RING_STRIPS * layout.strip_rows));
        let start = ring_row * layout.stride + bx * size;
        let stride = layout.stride;
        let target = &mut plane.samples[start..];
        idct::idct(coefficients, &layout.quant, size, support, target, stride);
    }

    /// Called once every block of MCU row `mcu_row` is in the strips:
    /// emits the MCU row before it if it belongs to this band.
    #[inline(always)]
    pub(crate) fn mcu_row_done(&mut self, mcu_row: usize) {
        assert_eq!(mcu_row, self.next_fed);
        self.next_fed += 1;
        // Emission lags by one MCU row, so that the rows below are there.
        if let Some(previous) = mcu_row.checked_sub(1)
            && previous >= self.first
            && previous < self.end
        {
            assert_eq!(previous, self.next_emitted);
            self.emit(previous);
        }
    }

    /// Emits the band's last MCU row if no later row did.
    #[inline(always)]
    pub(crate) fn finish(mut self) {
        assert_eq!(
            self.next_fed,
            self.layout.feed_rows(self.first, self.end).end
        );
        if self.next_emitted < self.end {
            assert_eq!(self.next_emitted + 1, self.end);
            self.emit(self.end - 1);
        }
        assert_eq!(self.next_emitted, self.end);
    }

    #[inline(always)]
    fn emit(&mut self, mcu_row: usize) {
        let rows_px = self.layout.mcu_rows_px;
        let first = mcu_row * rows_px;
        let end = (first + rows_px).min(self.layout.height);
        if !self.layout.direct_gray() {
            for y in first..end {
                self.emit_row(y);
            }
        }
        self.next_emitted = mcu_row + 1;
    }

    #[inline(always)]
    fn emit_row(&mut self, y: usize) {
        let line = self.layout.line_bytes();
        let band_y = y - self.first * self.layout.mcu_rows_px;
        let count = self.planes.len();
        for index in 0..count {
            let layout = &self.planes[index].layout;
            if layout.needed && !layout.direct {
                self.upsample_into_row(index, y);
            }
        }
        let (layout, planes, rows) = (self.layout, &self.planes, &self.rows);
        let width = layout.width;
        let pick = |i: usize| -> &[u8] {
            let i = if i < count && planes[i].layout.needed {
                i
            } else {
                0
            };
            let plane = &planes[i];
            if plane.layout.direct {
                &plane.row(y)[..width]
            } else {
                &rows[i][..width]
            }
        };
        let rows = [pick(0), pick(1), pick(2), pick(3)];
        let target = &mut self.out[band_y * line..(band_y + 1) * line];
        convert_row(layout, rows, target);
    }

    /// Fills `rows[index]` with component `index` at output row `y`.
    #[inline(always)]
    fn upsample_into_row(&mut self, index: usize, y: usize) {
        let plane = &self.planes[index];
        let layout = self.layout;
        let p = &plane.layout;
        let (h_ratio, v_ratio) = (layout.h_max / p.h, layout.v_max / p.v);
        let integral = layout.h_max.is_multiple_of(p.h) && layout.v_max.is_multiple_of(p.v);
        let out = &mut self.rows[index][..layout.width];
        let fancy = layout.upsampling == Upsampling::Fancy && integral;
        if fancy && v_ratio == 2 && (h_ratio == 1 || h_ratio == 2) {
            let near = y / 2;
            let far_is_above = y.is_multiple_of(2);
            let far = if far_is_above {
                near.saturating_sub(1)
            } else {
                near + 1
            };
            let (near_row, far_row) = (plane.row(near), plane.row(far));
            if h_ratio == 2 {
                let sums = &mut self.sums[..p.width];
                upsample::h2v2_fancy(&near_row[..p.width], far_row, sums, out);
            } else {
                upsample::v2_fancy(near_row, far_row, far_is_above, out);
            }
            return;
        }
        let source_row = if integral {
            y / v_ratio
        } else {
            y * p.v / layout.v_max
        };
        let input = &plane.row(source_row)[..p.width];
        match (integral, h_ratio) {
            (true, 1) => out.copy_from_slice(&input[..layout.width]),
            (true, 2) if fancy => upsample::h2_fancy(input, out),
            (true, _) => upsample::replicate(input, h_ratio, out),
            (false, _) => upsample::nearest(input, p.h, layout.h_max, out),
        }
    }
}

/// Converts one row of component samples to output pixels.
#[inline(always)]
fn convert_row(layout: &Layout, rows: [&[u8]; 4], out: &mut [u8]) {
    let [a, b, c, k] = rows;
    let (format, space) = (layout.format, layout.color_space);
    match (space, format) {
        (ColorSpace::Gray | ColorSpace::YCbCr, OutputFormat::Gray8) => {
            out.copy_from_slice(&a[..out.len()]);
        }
        (ColorSpace::Gray, OutputFormat::Rgb8) => convert::gray_row::<3>(a, out),
        (ColorSpace::Gray, _) => convert::gray_row::<4>(a, out),
        (ColorSpace::YCbCr, OutputFormat::Rgb8) => convert::ycc_row::<3>(a, b, c, out),
        (ColorSpace::YCbCr, _) => convert::ycc_row::<4>(a, b, c, out),
        (ColorSpace::Rgb, OutputFormat::Rgb8) => convert::interleave_row::<3>(a, b, c, out),
        (ColorSpace::Rgb, OutputFormat::Rgba8) => convert::interleave_row::<4>(a, b, c, out),
        (ColorSpace::Rgb, _) => {
            for (((o, &r), &g), &bl) in out.iter_mut().zip(a).zip(b).zip(c) {
                *o = convert::luma(r, g, bl);
            }
        }
        (ColorSpace::Cmyk | ColorSpace::Ycck, _) => convert_cmyk(layout, [a, b, c, k], out),
    }
}

/// CMYK or YCCK samples to CMYK, RGB, RGBA or grey pixels.
#[inline(always)]
fn convert_cmyk(layout: &Layout, rows: [&[u8]; 4], out: &mut [u8]) {
    let ycck = layout.color_space == ColorSpace::Ycck;
    let inverted = layout.cmyk_inverted;
    let rgb = |p: [u8; 4]| {
        let cmyk = if ycck { convert::ycck_to_cmyk(p) } else { p };
        convert::cmyk_to_rgb(cmyk, inverted)
    };
    match (layout.format, ycck) {
        (OutputFormat::Cmyk8, false) => convert::four_rows::<4>(rows, out, |p| p),
        (OutputFormat::Cmyk8, true) => convert::four_rows::<4>(rows, out, convert::ycck_to_cmyk),
        (OutputFormat::Rgb8, _) => convert::four_rows::<3>(rows, out, rgb),
        (OutputFormat::Rgba8, _) => convert::four_rows::<4>(rows, out, |p| {
            let [r, g, b] = rgb(p);
            [r, g, b, 255]
        }),
        (OutputFormat::Gray8, _) => convert::four_rows::<1>(rows, out, |p| {
            let [r, g, b] = rgb(p);
            [convert::luma(r, g, b)]
        }),
    }
}
