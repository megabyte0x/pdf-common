//! Baseline sequential encoder: validation, frame layout and the MCU loop.

use crate::bitwriter::BitWriter;
use crate::color::{convert_row, downsample, load_block};
use crate::dct::forward_dct_quantize;
use crate::entropy::{
    AC_CHROMA, AC_LUMA, DC_CHROMA, DC_LUMA, DirectSink, GatherSink, Sink, encode_block,
};
use crate::huffman::{HuffmanCodes, optimal_spec};
use crate::markers::{self, Component};
use crate::quant::{QuantTable, quality_scale};
use crate::tables::{
    CHROMA_QUANT, HuffmanSpec, LUMA_QUANT, STD_AC_CHROMA, STD_AC_LUMA, STD_DC_CHROMA, STD_DC_LUMA,
};
use crate::{ChromaSubsampling, EncodeError, EncodeOptions, MAX_PIXELS, PixelFormat};

/// Largest frame side T.81 can describe: the frame header stores each side
/// in 16 bits.
const SIDE_MAX: u32 = 65_535;

// The pixel limit is reachable with sides the frame header can store.
const _: () = assert!(MAX_PIXELS <= SIDE_MAX as u64 * SIDE_MAX as u64);

/// Geometry of the frame in MCUs.
pub(crate) struct Layout {
    /// 1 (greyscale) or 3 (YCbCr).
    pub(crate) component_count: usize,
    /// Luma sampling factors, T.81's `H` and `V` (chroma is always 1×1).
    pub(crate) sampling_h: usize,
    pub(crate) sampling_v: usize,
    pub(crate) mcu_width: usize,
    pub(crate) mcu_height: usize,
    pub(crate) mcu_columns: usize,
    pub(crate) mcu_rows: usize,
    /// Plane width: image width rounded up to a whole number of MCUs.
    pub(crate) padded_width: usize,
}

impl Layout {
    pub(crate) fn new(
        width: usize,
        height: usize,
        format: PixelFormat,
        sub: ChromaSubsampling,
    ) -> Self {
        assert!(width > 0 && height > 0);
        let component_count = if format == PixelFormat::Gray8 { 1 } else { 3 };
        let (sampling_h, sampling_v) = match (component_count, sub) {
            (1, _) | (_, ChromaSubsampling::Yuv444) => (1, 1),
            (_, ChromaSubsampling::Yuv422) => (2, 1),
            (_, ChromaSubsampling::Yuv420) => (2, 2),
        };
        let (mcu_width, mcu_height) = (8 * sampling_h, 8 * sampling_v);
        let mcu_columns = width.div_ceil(mcu_width);
        let mcu_rows = height.div_ceil(mcu_height);
        let layout = Self {
            component_count,
            sampling_h,
            sampling_v,
            mcu_width,
            mcu_height,
            mcu_columns,
            mcu_rows,
            padded_width: mcu_columns * mcu_width,
        };
        assert!(layout.padded_width >= width && layout.padded_width < width + mcu_width);
        assert!(layout.mcu_rows * mcu_height >= height);
        layout
    }

    fn blocks_per_mcu(&self) -> usize {
        self.sampling_h * self.sampling_v + (self.component_count - 1)
    }

    pub(crate) fn components(&self) -> Vec<Component> {
        let luma = Component {
            id: 1,
            h: self.sampling_h as u8,
            v: self.sampling_v as u8,
            quant: 0,
            dc_table: 0,
            ac_table: 0,
        };
        if self.component_count == 1 {
            return vec![luma];
        }
        let chroma = |id| Component {
            id,
            h: 1,
            v: 1,
            quant: 1,
            dc_table: 1,
            ac_table: 1,
        };
        vec![luma, chroma(2), chroma(3)]
    }
}

/// Reusable per-MCU-row working memory.
pub(crate) struct Planes {
    pub(crate) y: Vec<f32>,
    pub(crate) cb: Vec<f32>,
    pub(crate) cr: Vec<f32>,
    pub(crate) cb_downsampled: Vec<f32>,
    pub(crate) cr_downsampled: Vec<f32>,
}

impl Planes {
    /// Bytes held by [`Planes::new`] for `layout`.
    pub(crate) fn bytes_needed(layout: &Layout) -> u64 {
        let full = layout.padded_width as u64 * layout.mcu_height as u64;
        let (chroma, downsampled) = if layout.component_count == 3 {
            (full, (layout.padded_width / layout.sampling_h) as u64 * 8)
        } else {
            (0, 0)
        };
        let floats = full + 2 * chroma + 2 * downsampled;
        floats.saturating_mul(size_of::<f32>() as u64)
    }

    pub(crate) fn new(layout: &Layout) -> Result<Self, EncodeError> {
        let full = layout.padded_width * layout.mcu_height;
        let (chroma, downsampled) = if layout.component_count == 3 {
            (full, (layout.padded_width / layout.sampling_h) * 8)
        } else {
            (0, 0)
        };
        Ok(Self {
            y: zeroed(full)?,
            cb: zeroed(chroma)?,
            cr: zeroed(chroma)?,
            cb_downsampled: zeroed(downsampled)?,
            cr_downsampled: zeroed(downsampled)?,
        })
    }
}

fn zeroed(n: usize) -> Result<Vec<f32>, EncodeError> {
    let mut v = Vec::new();
    v.try_reserve_exact(n)
        .map_err(|_| EncodeError::OutOfMemory)?;
    v.resize(n, 0.0);
    Ok(v)
}

/// Checks dimensions and buffer length; returns (width, height) as usize.
pub(crate) fn validate(
    pixels: &[u8],
    width: u32,
    height: u32,
    format: PixelFormat,
) -> Result<(usize, usize), EncodeError> {
    if width == 0 || height == 0 || width > SIDE_MAX || height > SIDE_MAX {
        return Err(EncodeError::InvalidDimensions { width, height });
    }
    let count = u64::from(width) * u64::from(height);
    if count > MAX_PIXELS {
        return Err(EncodeError::TooManyPixels { pixels: count });
    }
    let expected = usize::try_from(count)
        .ok()
        .and_then(|c| c.checked_mul(format.bytes_per_pixel()))
        .ok_or(EncodeError::TooManyPixels { pixels: count })?;
    if pixels.len() != expected {
        return Err(EncodeError::BufferSizeMismatch {
            expected,
            actual: pixels.len(),
        });
    }
    Ok((width as usize, height as usize))
}

/// Everything the scan loop needs besides the symbol sink.
pub(crate) struct Scan<'a> {
    pub(crate) pixels: &'a [u8],
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) format: PixelFormat,
    pub(crate) layout: &'a Layout,
    pub(crate) quant: [&'a QuantTable; 2],
    pub(crate) restart_interval: u16,
}

/// Restart-marker state carried from one MCU to the next.
struct Restarts {
    /// MCUs between markers; 0 disables them.
    interval: u64,
    /// MCUs coded so far.
    mcu_index: u64,
    /// Number of the next marker, `RST0` to `RST7`.
    next_marker: u8,
}

impl Restarts {
    /// Emits a restart marker if one is due before the next MCU, resetting
    /// the DC predictors after it.
    #[inline]
    fn before_mcu<S: Sink>(&mut self, sink: &mut S, predictors: &mut [i16; 3]) {
        if self.interval != 0 && self.mcu_index != 0 && self.mcu_index.is_multiple_of(self.interval)
        {
            debug_assert!(self.next_marker < 8);
            sink.restart(self.next_marker);
            self.next_marker = (self.next_marker + 1) & 7;
            *predictors = [0; 3];
        }
        self.mcu_index += 1;
    }
}

/// Runs the whole scan, feeding every block's symbols to `sink`.
fn run_scan<S: Sink>(scan: &Scan<'_>, sink: &mut S) -> Result<(), EncodeError> {
    let layout = scan.layout;
    let mut planes = Planes::new(layout)?;
    let mut predictors = [0i16; 3];
    let mut restarts = Restarts {
        interval: u64::from(scan.restart_interval),
        mcu_index: 0,
        next_marker: 0,
    };
    for mcu_row in 0..layout.mcu_rows {
        fill_planes(scan, mcu_row, &mut planes);
        sink.reserve_blocks(layout.mcu_columns * layout.blocks_per_mcu())?;
        encode_mcu_row(scan, &planes, sink, &mut predictors, &mut restarts);
    }
    assert_eq!(
        restarts.mcu_index,
        (layout.mcu_rows * layout.mcu_columns) as u64
    );
    Ok(())
}

/// Converts the source rows of MCU row `mcu_row` into the Y, Cb and Cr
/// planes, repeating the last row below the image, and downsamples chroma.
#[inline]
pub(crate) fn fill_planes(scan: &Scan<'_>, mcu_row: usize, planes: &mut Planes) {
    let layout = scan.layout;
    let stride = scan.width * scan.format.bytes_per_pixel();
    let padded_width = layout.padded_width;
    let y0 = mcu_row * layout.mcu_height;
    assert!(y0 < scan.height);
    for r in 0..layout.mcu_height {
        let source_row = (y0 + r).min(scan.height - 1);
        let source = &scan.pixels[source_row * stride..(source_row + 1) * stride];
        let span = r * padded_width..(r + 1) * padded_width;
        let (cb, cr) = if layout.component_count == 3 {
            (&mut planes.cb[span.clone()], &mut planes.cr[span.clone()])
        } else {
            (&mut [][..], &mut [][..])
        };
        convert_row(source, scan.format, &mut planes.y[span], cb, cr);
    }
    if layout.component_count == 3 && layout.sampling_h * layout.sampling_v > 1 {
        let (h, v) = (layout.sampling_h, layout.sampling_v);
        let rows = layout.mcu_height;
        downsample(
            &planes.cb,
            padded_width,
            rows,
            h,
            v,
            &mut planes.cb_downsampled,
        );
        downsample(
            &planes.cr,
            padded_width,
            rows,
            h,
            v,
            &mut planes.cr_downsampled,
        );
    }
}

/// Transforms, quantizes and codes every MCU of one MCU row.
#[inline]
fn encode_mcu_row<S: Sink>(
    scan: &Scan<'_>,
    planes: &Planes,
    sink: &mut S,
    predictors: &mut [i16; 3],
    restarts: &mut Restarts,
) {
    let layout = scan.layout;
    let quant = scan.quant;
    let padded_width = layout.padded_width;
    let (cb_plane, cr_plane, chroma_stride) =
        if layout.component_count == 3 && layout.sampling_h * layout.sampling_v > 1 {
            let downsampled_width = padded_width / layout.sampling_h;
            (
                &planes.cb_downsampled,
                &planes.cr_downsampled,
                downsampled_width,
            )
        } else {
            (&planes.cb, &planes.cr, padded_width)
        };
    let mut block = [[0f32; 8]; 8];
    let mut coeffs = [0i16; 64];
    for mcu_column in 0..layout.mcu_columns {
        restarts.before_mcu(sink, predictors);
        for by in 0..layout.sampling_v {
            for bx in 0..layout.sampling_h {
                let x0 = mcu_column * layout.mcu_width + bx * 8;
                load_block(&planes.y, padded_width, x0, by * 8, &mut block);
                let mask = forward_dct_quantize(&mut block, &quant[0].recip, &mut coeffs);
                encode_block(sink, &coeffs, mask, &mut predictors[0], DC_LUMA, AC_LUMA);
            }
        }
        if layout.component_count == 3 {
            for (plane, predictor) in [(cb_plane, 1), (cr_plane, 2)] {
                load_block(plane, chroma_stride, mcu_column * 8, 0, &mut block);
                let mask = forward_dct_quantize(&mut block, &quant[1].recip, &mut coeffs);
                let predictor = &mut predictors[predictor];
                encode_block(sink, &coeffs, mask, predictor, DC_CHROMA, AC_CHROMA);
            }
        }
    }
}

/// Writes everything from SOI up to and including the SOS header.
fn write_headers(
    out: &mut Vec<u8>,
    scan: &Scan<'_>,
    options: &EncodeOptions,
    huff: [&HuffmanSpec; 4],
) {
    let layout = scan.layout;
    let quant = scan.quant;
    // `validate` bounded both sides by `SIDE_MAX`.
    let frame_width = u16::try_from(scan.width).unwrap_or(u16::MAX);
    let frame_height = u16::try_from(scan.height).unwrap_or(u16::MAX);
    assert_eq!(
        (usize::from(frame_width), usize::from(frame_height)),
        (scan.width, scan.height)
    );
    let components = layout.components();
    markers::marker(out, markers::SOI);
    markers::jfif_app0(out, options.density_dpi);
    if layout.component_count == 1 {
        markers::dqt(out, &[&quant[0].zigzag]);
    } else {
        markers::dqt(out, &[&quant[0].zigzag, &quant[1].zigzag]);
    }
    markers::sof0(out, frame_width, frame_height, &components);
    if layout.component_count == 1 {
        markers::dht(out, &[(0, 0, huff[DC_LUMA]), (1, 0, huff[AC_LUMA])]);
    } else {
        markers::dht(
            out,
            &[
                (0, 0, huff[DC_LUMA]),
                (1, 0, huff[AC_LUMA]),
                (0, 1, huff[DC_CHROMA]),
                (1, 1, huff[AC_CHROMA]),
            ],
        );
    }
    if options.restart_interval != 0 {
        markers::dri(out, options.restart_interval);
    }
    markers::sos(out, &components);
}

/// Codes the scan with tables built for this image (T.81 Annex K.2): one
/// pass gathers the symbols and their statistics, then the headers and the
/// symbols are written to `out`.
fn encode_optimized(
    scan: &Scan<'_>,
    options: &EncodeOptions,
    mut out: Vec<u8>,
) -> Result<Vec<u8>, EncodeError> {
    let mut gather = GatherSink::new();
    run_scan(scan, &mut gather)?;
    let specs = gather.freq.each_ref().map(optimal_spec);
    let codes = specs.each_ref().map(HuffmanCodes::from_spec);
    write_headers(&mut out, scan, options, specs.each_ref());
    let mut writer = BitWriter::new(out);
    let token_count = gather.tokens.len();
    writer
        .buffer_mut()
        .try_reserve(token_count)
        .map_err(|_| EncodeError::OutOfMemory)?;
    Ok(gather.replay(writer, codes.each_ref()).finish())
}

/// Codes the scan in one pass with the typical tables of Annex K.3.
fn encode_standard(
    scan: &Scan<'_>,
    options: &EncodeOptions,
    mut out: Vec<u8>,
) -> Result<Vec<u8>, EncodeError> {
    let specs = [&STD_DC_LUMA, &STD_AC_LUMA, &STD_DC_CHROMA, &STD_AC_CHROMA];
    let codes = specs.map(HuffmanCodes::from_spec);
    write_headers(&mut out, scan, options, specs);
    let mut sink = DirectSink {
        writer: BitWriter::new(out),
        codes: codes.each_ref(),
    };
    run_scan(scan, &mut sink)?;
    Ok(sink.writer.finish())
}

/// See [`crate::encode`].
pub(crate) fn encode(
    pixels: &[u8],
    width: u32,
    height: u32,
    format: PixelFormat,
    options: &EncodeOptions,
) -> Result<Vec<u8>, EncodeError> {
    let (width_pixels, height_pixels) = validate(pixels, width, height, format)?;
    if options.density_dpi == Some(0) {
        return Err(EncodeError::InvalidDensity);
    }
    let layout = Layout::new(width_pixels, height_pixels, format, options.subsampling);
    let scale = quality_scale(options.quality);
    let luma_quant = QuantTable::new(&LUMA_QUANT, scale);
    let chroma_quant = QuantTable::new(&CHROMA_QUANT, scale);
    let quant = [&luma_quant, &chroma_quant];

    let mut out = Vec::new();
    // A rough first guess; the entropy coder grows the buffer as needed.
    let capacity_guess =
        (width_pixels * height_pixels * layout.component_count / 8).clamp(1024, 1 << 26);
    out.try_reserve(capacity_guess)
        .map_err(|_| EncodeError::OutOfMemory)?;

    let scan = Scan {
        pixels,
        width: width_pixels,
        height: height_pixels,
        format,
        layout: &layout,
        quant,
        restart_interval: options.restart_interval,
    };
    let mut out = if options.optimize_huffman {
        encode_optimized(&scan, options, out)?
    } else {
        encode_standard(&scan, options, out)?
    };
    markers::marker(&mut out, markers::EOI);
    assert!(out.starts_with(&[0xFF, markers::SOI]) && out.ends_with(&[0xFF, markers::EOI]));
    Ok(out)
}
