//! The JPEG decoder: marker walk, scan decoding and output.
//!
//! A sequential frame whose first scan carries every component is decoded
//! as a stream: each MCU row is entropy-decoded, transformed into a small
//! ring of sample strips and converted to output pixels, so memory stays
//! proportional to one MCU row besides the output. Progressive frames and
//! sequential frames split over several scans keep every block's
//! coefficients until the last scan and are then rendered the same way.

mod bands;
mod bits;
mod convert;
mod decode12;
mod frame;
mod huffman;
mod idct;
mod metadata;
mod parser;
mod progressive;
mod render;
mod restart;
mod scan_group;
mod sequential;
mod split;
mod types;
mod upsample;

pub(crate) use decode12::decode12;
pub use types::{
    Coding, ColorSpace, DecodeOptions, DecodedImage, Density, DensityUnit, Image16, Limits,
    Metadata, OutputFormat, Scale, THREADS_MAX, Upsampling,
};

use crate::DecodeError;
use frame::{Frame, Scan};
use idct::Support;
use parser::{Event, Parser};
use progressive::Coefficients;
use render::{Layout, Renderer};
use restart::Entropy;
use sequential::BlockSink;
use split::Split;

impl BlockSink for Renderer<'_> {
    #[inline(always)]
    fn block(
        &mut self,
        index: usize,
        bx: usize,
        by: usize,
        coefficients: &[i16; 64],
        support: Support,
    ) {
        Renderer::block(self, index, bx, by, coefficients, support);
    }

    #[inline(always)]
    fn row_done(&mut self, row: usize) {
        self.mcu_row_done(row);
    }

    fn dc_only(&self) -> bool {
        self.layout.dc_only()
    }
}

/// Everything known once the first scan header has been read.
pub(super) struct Header<'a> {
    pub(super) parser: Parser<'a>,
    pub(super) frame: Frame,
    pub(super) first_scan: Scan,
    pub(super) metadata: Metadata,
}

/// Walks the header segments up to the first scan.
pub(super) fn read_header<'a>(data: &'a [u8], limits: &Limits) -> Result<Header<'a>, DecodeError> {
    let mut parser = Parser::new(data, limits)?;
    let first_scan = match parser.next_event()? {
        Event::Scan(scan) => scan,
        Event::End if parser.frame.is_none() => return Err(DecodeError::Truncated),
        Event::End => return Err(DecodeError::Malformed("no scan")),
    };
    let mut frame = parser
        .frame
        .clone()
        .ok_or(DecodeError::Malformed("scan before the frame header"))?;
    if frame.height == 0 {
        let height = parser.dnl_height(first_scan.data_start)?;
        if frame.width as u64 * height as u64 > limits.max_pixels {
            return Err(DecodeError::LimitExceeded("pixel count"));
        }
        frame.set_height(height);
    }
    let restart_interval = parser.first_restart_interval.unwrap_or(0);
    let metadata = parser.metadata.finish(&frame, restart_interval);
    Ok(Header {
        parser,
        frame,
        first_scan,
        metadata,
    })
}

/// See [`crate::read_metadata`].
pub(crate) fn read_metadata(data: &[u8], limits: &Limits) -> Result<Metadata, DecodeError> {
    read_header(data, limits).map(|header| header.metadata)
}

/// Bytes of working memory and output a decode needs, roughly: the
/// output, each thread's strips and, when they are kept, the coefficients.
fn memory_needed(frame: &Frame, layout: &Layout, threads: usize, stored: bool) -> u64 {
    let output = layout.size().1 as u64 * layout.line_bytes() as u64;
    let renderers = layout.renderer_bytes() * threads as u64;
    let bytes_per_block = if frame.coding == Coding::Progressive {
        136
    } else {
        130
    };
    let coefficients = if stored {
        frame.block_count() * bytes_per_block
    } else {
        0
    };
    output + renderers + coefficients
}

/// Whether the AVX2 build of the hot loops can run on this CPU.
#[cfg(target_arch = "x86_64")]
fn has_avx2() -> bool {
    std::is_x86_feature_detected!("avx2")
        && std::is_x86_feature_detected!("bmi1")
        && std::is_x86_feature_detected!("bmi2")
}

/// Threads to decode with.
fn thread_count(options: &DecodeOptions, layout: &Layout, frame: &Frame, bytes: usize) -> usize {
    if cfg!(target_family = "wasm") || frame.mcus_y < 2 {
        return 1;
    }
    // The output size decides: with little to transform and convert, as
    // in a scaled decode, handing blocks to helpers costs more than it
    // saves. That is different when all threads take part in the decoding.
    let split =
        frame.coding != Coding::Progressive && !layout.dc_only() && bytes >= split::SPLIT_BYTES_MIN;
    let (width, height) = layout.size();
    let pixels = width.saturating_mul(height);
    let wanted = match options.threads {
        0 if pixels < bands::PARALLEL_PIXELS_MIN && !split => 1,
        0 => std::thread::available_parallelism().map_or(1, std::num::NonZero::get),
        n => n,
    };
    wanted.clamp(1, THREADS_MAX)
}

/// The output buffer, zero-filled.
fn output_buffer(bytes: usize) -> Result<Vec<u8>, DecodeError> {
    // Reserving first turns an impossible size into an error; the buffer
    // itself then comes from a zeroed allocation, which needs no separate
    // pass to clear it.
    let mut probe: Vec<u8> = Vec::new();
    probe
        .try_reserve_exact(bytes)
        .map_err(|_| DecodeError::OutOfMemory)?;
    drop(probe);
    Ok(vec![0; bytes])
}

/// See [`crate::decode`].
pub(crate) fn decode(data: &[u8], options: &DecodeOptions) -> Result<DecodedImage, DecodeError> {
    decode_with(data, options, true)
}

/// [`decode`], using the CPU-specific build of the hot loops only when
/// `simd` is set (tests compare both).
pub(crate) fn decode_with(
    data: &[u8],
    options: &DecodeOptions,
    simd: bool,
) -> Result<DecodedImage, DecodeError> {
    let Header {
        parser,
        frame,
        first_scan,
        metadata,
    } = read_header(data, &options.limits)?;
    Parser::ensure_supported(&frame)?;
    let space = metadata.color_space;
    let cmyk_source = matches!(space, ColorSpace::Cmyk | ColorSpace::Ycck);
    if options.format == OutputFormat::Cmyk8 && !cmyk_source {
        return Err(DecodeError::InvalidOutputFormat);
    }
    let streaming = frame.coding != Coding::Progressive
        && first_scan.components.len() == frame.components.len();
    let adobe = metadata.adobe_transform.is_some();
    let mut layout = Layout::new(&frame, space, adobe, options);
    let threads = thread_count(options, &layout, &frame, data.len());
    let stored = !streaming || threads > 1;
    let needed = memory_needed(&frame, &layout, threads, stored);
    if needed > options.limits.max_memory_bytes {
        return Err(DecodeError::LimitExceeded("memory"));
    }
    // Scans of different components on several threads, when the budget
    // also covers the table copies that takes.
    let grouped = frame.coding == Coding::Progressive
        && threads > 1
        && frame.components.len() > 1
        && needed.saturating_add(scan_group::TABLE_COPY_BYTES) <= options.limits.max_memory_bytes;
    // The scan on several threads, when the budget also covers its
    // coefficients.
    let split = streaming
        && !layout.dc_only()
        && needed.saturating_add(data.len() as u64 * split::BYTES_PER_BYTE)
            <= options.limits.max_memory_bytes;
    let (width, height) = layout.size();
    let mut pixels = output_buffer(height * layout.line_bytes())?;
    let job = Job {
        parser,
        frame,
        first_scan,
        strict: options.strict,
        threads,
        simd,
        grouped: grouped || split,
    };
    let warnings = if streaming {
        decode_streaming(&job, &mut layout, &mut pixels)?
    } else {
        decode_stored(job, &mut layout, &mut pixels)?
    };
    Ok(DecodedImage {
        width: width as u32,
        height: height as u32,
        format: options.format,
        pixels,
        metadata,
        warnings,
    })
}

/// What the scan decoders need besides the output.
struct Job<'a> {
    parser: Parser<'a>,
    frame: Frame,
    first_scan: Scan,
    strict: bool,
    threads: usize,
    simd: bool,
    /// Decode the entropy-coded data on several threads: the scans of
    /// different components of a progressive frame (see [`scan_group`]), or
    /// the parts of the one scan of a sequential frame (see [`split`]).
    grouped: bool,
}

/// Runs `body`, compiled for AVX2, BMI1 and BMI2 when `simd` is set and
/// the CPU has them. The transforms, upsampling and colour conversion are
/// written as lane loops that the compiler turns into 256-bit vector code,
/// and the bit reader benefits from the BMI2 shifts. Everything `body`
/// calls in a loop is `#[inline(always)]` so that it is compiled into the
/// AVX2 build too.
macro_rules! dispatch {
    ($simd:expr, $generic:ident, $avx2:ident ( $($arg:expr),* $(,)? )) => {{
        #[cfg(target_arch = "x86_64")]
        if $simd && has_avx2() {
            #[allow(unsafe_code)]
            // SAFETY: the AVX2 build only requires `avx2`, `bmi1` and
            // `bmi2`, which `has_avx2` has just confirmed.
            return unsafe { $avx2($($arg),*) };
        }
        #[cfg(not(target_arch = "x86_64"))]
        let _ = $simd;
        $generic($($arg),*)
    }};
}

/// Decodes a single all-component sequential scan straight into pixels.
fn decode_streaming(
    job: &Job<'_>,
    layout: &mut Layout,
    pixels: &mut [u8],
) -> Result<u32, DecodeError> {
    let Job {
        parser,
        frame,
        first_scan: scan,
        ..
    } = job;
    let tables = &parser.tables;
    for c in &scan.components {
        let index = frame.components[c.index].quant_index;
        if !tables.quant_defined[index] {
            return Err(DecodeError::Malformed("undefined quantization table"));
        }
        layout.set_quant(c.index, &tables.quant[index]);
    }
    let layout = &*layout;
    if job.threads > 1 {
        if job.grouped
            && let Some(split) = Split::new(parser.data, frame, scan, tables, job.threads)
        {
            return bands::decode_split(
                frame,
                layout,
                pixels,
                job.threads,
                job.simd,
                (scan, &split),
                &|collector| scan_into(job, collector),
            );
        }
        return bands::decode_streaming(
            frame,
            layout,
            pixels,
            job.threads,
            job.simd,
            |collector| scan_into(job, collector),
        );
    }
    let mut renderer = Renderer::new(layout, 0, frame.mcus_y, pixels)?;
    let warnings = scan_into(job, &mut renderer)?;
    renderer.finish();
    Ok(warnings)
}

/// Entropy-decodes the first scan of `job` into `sink`.
fn scan_into<S: BlockSink>(job: &Job<'_>, sink: &mut S) -> Result<u32, DecodeError> {
    dispatch!(job.simd, scan_into_generic, scan_into_avx2(job, sink))
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,bmi1,bmi2")]
fn scan_into_avx2<S: BlockSink>(job: &Job<'_>, sink: &mut S) -> Result<u32, DecodeError> {
    scan_into_generic(job, sink)
}

#[inline(always)]
fn scan_into_generic<S: BlockSink>(job: &Job<'_>, sink: &mut S) -> Result<u32, DecodeError> {
    let (parser, scan) = (&job.parser, &job.first_scan);
    let tables = &parser.tables;
    let interval = tables.restart_interval;
    let mut entropy = Entropy::new(parser.data, scan.data_start, interval, job.strict);
    sequential::decode_scan(&job.frame, scan, tables, &mut entropy, sink)?;
    Ok(entropy.warnings)
}

/// Decodes every scan into stored coefficients, then renders them.
fn decode_stored(job: Job<'_>, layout: &mut Layout, pixels: &mut [u8]) -> Result<u32, DecodeError> {
    let (threads, simd) = (job.threads, job.simd);
    let mut store = Coefficients::new(&job.frame)?;
    let frame = job.frame.clone();
    let warnings = decode_scans(job, layout, &mut store)?;
    if threads > 1 {
        bands::render_stored(&frame, layout, &store, pixels, threads, simd)?;
    } else {
        render_stored(&frame, layout, &store, pixels, simd)?;
    }
    Ok(warnings)
}

/// Decodes every scan into `store`, latching each component's
/// quantization table when the component first appears.
fn decode_scans(
    job: Job<'_>,
    layout: &mut Layout,
    store: &mut Coefficients,
) -> Result<u32, DecodeError> {
    if job.grouped {
        return scan_group::decode_scans(job, layout, store);
    }
    let simd = job.simd;
    dispatch!(
        simd,
        decode_scans_generic,
        decode_scans_avx2(job, layout, store)
    )
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,bmi1,bmi2")]
fn decode_scans_avx2(
    job: Job<'_>,
    layout: &mut Layout,
    store: &mut Coefficients,
) -> Result<u32, DecodeError> {
    decode_scans_generic(job, layout, store)
}

#[inline(always)]
fn decode_scans_generic(
    job: Job<'_>,
    layout: &mut Layout,
    store: &mut Coefficients,
) -> Result<u32, DecodeError> {
    let Job {
        mut parser,
        frame,
        first_scan,
        strict,
        ..
    } = job;
    let mut latched = [false; 4];
    let mut warnings = 0u32;
    let mut scan = first_scan;
    let scans_max = parser.data.len();
    for _ in 0..scans_max {
        for c in &scan.components {
            let index = frame.components[c.index].quant_index;
            if !latched[c.index] && parser.tables.quant_defined[index] {
                layout.set_quant(c.index, &parser.tables.quant[index]);
                latched[c.index] = true;
            }
        }
        let interval = parser.tables.restart_interval;
        let mut entropy = Entropy::new(parser.data, scan.data_start, interval, strict);
        if frame.coding == Coding::Progressive {
            progressive::decode_scan(&frame, &scan, &parser.tables, &mut entropy, store)?;
        } else {
            sequential::decode_scan(&frame, &scan, &parser.tables, &mut entropy, store)?;
        }
        warnings = warnings.saturating_add(entropy.warnings);
        parser.seek(entropy.reader.position());
        match parser.next_event() {
            Ok(Event::Scan(next)) => scan = next,
            Ok(Event::End) => break,
            Err(e) if strict || matches!(e, DecodeError::LimitExceeded(_)) => return Err(e),
            Err(_) => {
                warnings = warnings.saturating_add(1);
                break;
            }
        }
    }
    Ok(warnings)
}

/// Feeds stored coefficients through one renderer, one MCU row at a time.
fn render_stored(
    frame: &Frame,
    layout: &Layout,
    store: &Coefficients,
    pixels: &mut [u8],
    simd: bool,
) -> Result<(), DecodeError> {
    dispatch!(
        simd,
        render_stored_generic,
        render_stored_avx2(frame, layout, store, pixels)
    )
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,bmi1,bmi2")]
fn render_stored_avx2(
    frame: &Frame,
    layout: &Layout,
    store: &Coefficients,
    pixels: &mut [u8],
) -> Result<(), DecodeError> {
    render_stored_generic(frame, layout, store, pixels)
}

#[inline(always)]
fn render_stored_generic(
    frame: &Frame,
    layout: &Layout,
    store: &Coefficients,
    pixels: &mut [u8],
) -> Result<(), DecodeError> {
    let mut renderer = Renderer::new(layout, 0, frame.mcus_y, pixels)?;
    for my in 0..frame.mcus_y {
        for (index, c) in frame.components.iter().enumerate() {
            if !layout.needed(index) {
                continue;
            }
            for by in my * c.v..(my + 1) * c.v {
                for bx in 0..c.blocks_w {
                    let (block, support) = store.stored_block(index, bx, by);
                    renderer.block(index, bx, by, block, support);
                }
            }
        }
        renderer.mcu_row_done(my);
    }
    renderer.finish();
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::{
        ChromaSubsampling, EncodeLimits, EncodeOptions, PixelFormat, encode, encode_progressive,
    };

    /// The CPU-specific build of the hot loops, and decoding in bands on
    /// several threads, must match the portable single-thread decode
    /// exactly, for both baseline and progressive encoder output.
    #[test]
    fn simd_and_threaded_decodes_match_portable_decode() {
        let (width, height) = (61usize, 137usize);
        let mut rgb = vec![0u8; width * height * 3];
        let mut seed = 0x9E37_79B9_u32;
        for (i, v) in rgb.iter_mut().enumerate() {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *v = ((i % (width * 3)) as u32 * 2 + (seed >> 28)) as u8;
        }
        for subsampling in [
            ChromaSubsampling::Yuv444,
            ChromaSubsampling::Yuv422,
            ChromaSubsampling::Yuv420,
        ] {
            let encode_options = EncodeOptions {
                quality: 90,
                subsampling,
                ..EncodeOptions::default()
            };
            let baseline = encode(
                &rgb,
                width as u32,
                height as u32,
                PixelFormat::Rgb8,
                &encode_options,
            )
            .expect("encodes baseline");
            let progressive = encode_progressive(
                &rgb,
                width as u32,
                height as u32,
                PixelFormat::Rgb8,
                &encode_options,
                &EncodeLimits::default(),
            )
            .expect("encodes progressive");
            for (kind, jpeg) in [("baseline", baseline), ("progressive", progressive)] {
                for format in [OutputFormat::Rgb8, OutputFormat::Rgba8, OutputFormat::Gray8] {
                    for upsampling in [Upsampling::Fancy, Upsampling::Simple] {
                        for scale in [Scale::Full, Scale::Half, Scale::Quarter, Scale::Eighth] {
                            let options = DecodeOptions {
                                format,
                                upsampling,
                                scale,
                                ..DecodeOptions::default()
                            };
                            let fast = decode_with(&jpeg, &options, true).expect("decodes");
                            let portable = decode_with(&jpeg, &options, false).expect("decodes");
                            assert_eq!(
                                fast.pixels, portable.pixels,
                                "{kind} {subsampling:?} {format:?} {scale:?}"
                            );
                        }
                    }
                }
            }
        }
    }
}
