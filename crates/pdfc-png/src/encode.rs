//! Encoding: validation, filtering, compression and chunk layout.

use std::collections::{HashMap, HashSet};

use crate::adam7;
use crate::apng::{self, Animation, AnimationControl};
use crate::chunk::{self, CHUNK_DATA_MAX_BYTES, CHUNK_OVERHEAD_BYTES, SIGNATURE, write_chunk};
use crate::filter::{FilterType, filter_row, filter_row_adaptive};
use crate::metadata::{self, Metadata};
use crate::types::{
    BitDepth, ColorType, DIMENSION_MAX_PX, Header, Transparency, filtered_bytes, row_bytes,
};
use crate::{EncodeError, Limits, WriteError};

/// Largest `IDAT` chunk the fallback splitter writes when a stream exceeds 2 GiB.
const IDAT_CHUNK_MAX_BYTES: usize = 1 << 20;

/// Payload size of each streamed `IDAT` chunk written by [`encode_to_writer`].
const STREAM_IDAT_CHUNK_BYTES: usize = 65_536;

/// Target filtered-row batch size for streaming filtering (levels 0 and 2–9).
const FILTER_BATCH_BYTES: usize = 65_536;

/// Maximum payload of one RFC 1951 uncompressed DEFLATE stored block.
const STORED_BLOCK_MAX_BYTES: usize = 65_535;

/// Fixed 12-byte `IEND` chunk (zero length, `b"IEND"`, IEEE CRC-32 `0xAE426082`).
const IEND_CHUNK_BYTES: [u8; 12] = [0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82];

/// How scanline filters are chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FilterStrategy {
    /// The same filter on every row.
    Fixed(FilterType),
    /// Per row, the filter whose output has the minimum sum of absolute
    /// differences (bytes read as signed). Indexed images and bit depths
    /// below 8 use no filter, as the specification recommends.
    #[default]
    Adaptive,
}

/// Settings for [`encode`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodeOptions {
    /// Colour type of the input pixels and of the file.
    pub color_type: ColorType,
    /// Bit depth of the input pixels and of the file.
    pub bit_depth: BitDepth,
    /// Filter selection. Default: adaptive.
    pub filter: FilterStrategy,
    /// zlib level, 0 (stored) to 9 (smallest); 6 by default.
    pub level: u8,
    /// Write Adam7-interlaced image data. Default: `false`.
    pub interlaced: bool,
    /// Palette for indexed colour (required there; at most 2^depth
    /// entries), or a suggested palette for RGB and RGBA.
    pub palette: Option<Vec<[u8; 3]>>,
    /// Transparency without an alpha channel (`tRNS`).
    pub transparency: Option<Transparency>,
    /// Metadata chunks to write.
    pub metadata: Metadata,
    /// For 8-bit RGB or RGBA input with at most 256 distinct colours,
    /// write an indexed image with the smallest bit depth instead (alpha
    /// goes to `tRNS`). Ignored when a palette is given. Default: `false`.
    pub auto_palette: bool,
}

impl Default for EncodeOptions {
    fn default() -> Self {
        Self {
            color_type: ColorType::Rgba,
            bit_depth: BitDepth::Eight,
            filter: FilterStrategy::Adaptive,
            level: 6,
            interlaced: false,
            palette: None,
            transparency: None,
            metadata: Metadata::default(),
            auto_palette: false,
        }
    }
}

impl EncodeOptions {
    /// Options for 8-bit pixels of `color_type`, everything else default.
    #[must_use]
    pub fn new(color_type: ColorType) -> Self {
        Self {
            color_type,
            ..Self::default()
        }
    }
}

/// Encodes `pixels` (rows top to bottom in the PNG layout of
/// `options.color_type` and `options.bit_depth`: packed rows below 8 bits,
/// big-endian 16-bit samples, palette indices for indexed colour) as a PNG
/// file.
///
/// # Errors
///
/// [`EncodeError`] when the dimensions, buffer length, format, palette,
/// transparency or metadata are inconsistent.
pub fn encode(
    pixels: &[u8],
    width_px: u32,
    height_px: u32,
    options: &EncodeOptions,
) -> Result<Vec<u8>, EncodeError> {
    let header = Header {
        width_px,
        height_px,
        bit_depth: options.bit_depth,
        color_type: options.color_type,
        interlaced: options.interlaced,
    };
    check_pixels(&header, pixels)?;
    if options.auto_palette
        && options.palette.is_none()
        && options.transparency.is_none()
        && options.bit_depth == BitDepth::Eight
        && matches!(options.color_type, ColorType::Rgb | ColorType::Rgba)
        && let Some(indexed) = palettize(pixels, width_px, options.color_type)
    {
        let indexed_options = EncodeOptions {
            color_type: ColorType::Indexed,
            bit_depth: indexed.bit_depth,
            palette: Some(indexed.palette),
            transparency: indexed.alpha.map(Transparency::Palette),
            auto_palette: false,
            ..options.clone()
        };
        return encode(&indexed.indices, width_px, height_px, &indexed_options);
    }
    check_palette(&header, options.palette.as_deref())?;
    check_transparency(
        &header,
        options.palette.as_deref(),
        options.transparency.as_ref(),
    )?;
    write_file_direct(&header, pixels, options)
}

/// Encodes `pixels` as a PNG file directly into `writer` with bounded
/// working memory.
///
/// Scanlines are filtered and compressed incrementally rather than
/// materializing a full filtered raster, and `IDAT` chunks of at most 64 KiB
/// are written as segments complete rather than buffering the whole output
/// file in memory. All arguments and metadata are validated before any bytes
/// are written to `writer`.
///
/// # Errors
///
/// Returns [`WriteError::Encode`] when the dimensions, buffer length, format,
/// palette, transparency or metadata are inconsistent, or [`WriteError::Io`]
/// if writing to `writer` fails.
pub fn encode_to_writer<W: std::io::Write>(
    pixels: &[u8],
    width_px: u32,
    height_px: u32,
    options: &EncodeOptions,
    writer: W,
) -> Result<(), WriteError> {
    let header = Header {
        width_px,
        height_px,
        bit_depth: options.bit_depth,
        color_type: options.color_type,
        interlaced: options.interlaced,
    };
    check_pixels(&header, pixels)?;
    if options.auto_palette
        && options.palette.is_none()
        && options.transparency.is_none()
        && options.bit_depth == BitDepth::Eight
        && matches!(options.color_type, ColorType::Rgb | ColorType::Rgba)
        && let Some(indexed) = palettize(pixels, width_px, options.color_type)
    {
        let indexed_options = EncodeOptions {
            color_type: ColorType::Indexed,
            bit_depth: indexed.bit_depth,
            palette: Some(indexed.palette),
            transparency: indexed.alpha.map(Transparency::Palette),
            auto_palette: false,
            ..options.clone()
        };
        return encode_to_writer(
            &indexed.indices,
            width_px,
            height_px,
            &indexed_options,
            writer,
        );
    }
    check_palette(&header, options.palette.as_deref())?;
    check_transparency(
        &header,
        options.palette.as_deref(),
        options.transparency.as_ref(),
    )?;
    write_file_streaming(&header, pixels, options, writer)
}

/// Encodes an RGBA8 animated PNG (`acTL`, `fcTL`, `IDAT`, `fdAT`) with
/// independent zlib streams per frame and optional hidden default image.
///
/// * Both `animation` and `options` must specify 8-bit RGBA
///   ([`ColorType::Rgba`] and [`BitDepth::Eight`]).
/// * When `animation.hidden_image` is `None`, `animation.frames[0]` is
///   written as the default image (`fcTL` before `IDAT`) and must cover
///   the full canvas (`0, 0, width_px, height_px`).
/// * When `animation.hidden_image` is `Some(pixels)`, `pixels` is written
///   to `IDAT` with no preceding `fcTL`, and every frame in
///   `animation.frames` is written after `IDAT` as `fcTL` + `fdAT` (and
///   frame 0 may cover any sub-rectangle of the canvas).
/// * Sequence numbers are assigned fresh starting from `0` across all
///   `fcTL` and `fdAT` chunks; stored `sequence_number` values in
///   `animation.frames` are ignored.
/// * All dimensions, frame rectangles, buffer lengths, metadata and
///   cumulative byte budgets in `limits` are checked before encoding.
///
/// # Errors
///
/// Returns [`EncodeError`] on unsupported format/options, invalid canvas
/// or frame geometry, mismatched buffer lengths, invalid metadata, or
/// exceeded [`Limits`].
pub fn encode_animation(
    animation: &Animation,
    options: &EncodeOptions,
    limits: &Limits,
) -> Result<Vec<u8>, EncodeError> {
    if animation.color_type != ColorType::Rgba || animation.bit_depth != BitDepth::Eight {
        return Err(EncodeError::Unsupported(
            "encode_animation requires RGBA8 animation pixels",
        ));
    }
    if options.color_type != ColorType::Rgba || options.bit_depth != BitDepth::Eight {
        return Err(EncodeError::Unsupported(
            "encode_animation requires RGBA8 encode options",
        ));
    }
    if options.auto_palette {
        return Err(EncodeError::Unsupported(
            "auto_palette is not supported for animation",
        ));
    }

    let canvas_w = animation.info.header.width_px;
    let canvas_h = animation.info.header.height_px;
    let in_range = |v: u32| (1..=DIMENSION_MAX_PX).contains(&v);
    if !in_range(canvas_w) || !in_range(canvas_h) {
        return Err(EncodeError::InvalidDimensions);
    }
    if canvas_w > limits.max_width_px || canvas_h > limits.max_height_px {
        return Err(EncodeError::LimitExceeded("image dimensions"));
    }
    if u64::from(canvas_w) * u64::from(canvas_h) > limits.max_pixels {
        return Err(EncodeError::LimitExceeded("image pixels"));
    }

    let canvas_header = Header {
        width_px: canvas_w,
        height_px: canvas_h,
        bit_depth: BitDepth::Eight,
        color_type: ColorType::Rgba,
        interlaced: options.interlaced,
    };
    check_palette(&canvas_header, options.palette.as_deref())?;
    check_transparency(
        &canvas_header,
        options.palette.as_deref(),
        options.transparency.as_ref(),
    )?;

    if animation.frames.is_empty() {
        return Err(EncodeError::InvalidAnimation(
            "animation must contain at least one frame",
        ));
    }
    let frame_count = u32::try_from(animation.frames.len())
        .map_err(|_| EncodeError::LimitExceeded("animation frames"))?;
    if frame_count > limits.max_frames {
        return Err(EncodeError::LimitExceeded("animation frames"));
    }
    let play_count = match animation.info.animation {
        Some(actl) => {
            if actl.frame_count != frame_count {
                return Err(EncodeError::InvalidAnimation(
                    "acTL frame_count does not match frames length",
                ));
            }
            actl.play_count
        }
        None => 0,
    };

    check_metadata_budget(&options.metadata, limits.max_metadata_bytes)?;

    let mut total_filtered_bytes = 0usize;
    let mut max_frame_filtered_bytes = 0usize;
    let mut image_data_budget = limits.max_image_data_bytes;
    let mut charge_filtered = |w: u32, h: u32| -> Result<(), EncodeError> {
        let bytes = frame_filtered_bytes(w, h, options.interlaced)?;
        image_data_budget = image_data_budget
            .checked_sub(bytes)
            .ok_or(EncodeError::LimitExceeded("image data bytes"))?;
        total_filtered_bytes = total_filtered_bytes.saturating_add(bytes);
        max_frame_filtered_bytes = max_frame_filtered_bytes.max(bytes);
        Ok(())
    };

    if let Some(hidden) = &animation.hidden_image {
        check_pixels(&canvas_header, hidden)?;
        charge_filtered(canvas_w, canvas_h)?;
    } else {
        let fc0 = animation.frames[0].control;
        if fc0.x_offset_px != 0
            || fc0.y_offset_px != 0
            || fc0.width_px != canvas_w
            || fc0.height_px != canvas_h
        {
            return Err(EncodeError::InvalidAnimation(
                "first frame must cover the full canvas when hidden_image is None",
            ));
        }
    }

    for frame in &animation.frames {
        let fc = frame.control;
        if !in_range(fc.width_px)
            || !in_range(fc.height_px)
            || u64::from(fc.x_offset_px) + u64::from(fc.width_px) > u64::from(canvas_w)
            || u64::from(fc.y_offset_px) + u64::from(fc.height_px) > u64::from(canvas_h)
        {
            return Err(EncodeError::InvalidAnimation(
                "frame region outside the canvas",
            ));
        }
        let frame_header = Header {
            width_px: fc.width_px,
            height_px: fc.height_px,
            bit_depth: BitDepth::Eight,
            color_type: ColorType::Rgba,
            interlaced: options.interlaced,
        };
        check_pixels(&frame_header, &frame.pixels)?;
        charge_filtered(fc.width_px, fc.height_px)?;
    }

    let mut color_meta = Vec::new();
    metadata::write_color_chunks(&mut color_meta, &options.metadata, options.level)?;
    let mut other_meta = Vec::new();
    metadata::write_other_chunks(&mut other_meta, &options.metadata, options.level)?;

    let max_out = limits.max_output_bytes;
    // Bounded initial hint from the already-validated caller pixel buffers so
    // multi-frame APNG output does not repeatedly reallocate and copy itself.
    let initial_out = (total_filtered_bytes / 2 + 1024).min(max_out).min(32 << 20);
    let mut out = Vec::with_capacity(initial_out);
    let push_bytes = |out: &mut Vec<u8>, bytes: &[u8]| -> Result<(), EncodeError> {
        let next = out
            .len()
            .checked_add(bytes.len())
            .ok_or(EncodeError::TooLarge)?;
        if next > max_out {
            return Err(EncodeError::LimitExceeded("output bytes"));
        }
        out.extend_from_slice(bytes);
        Ok(())
    };
    let push_chunk = |out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]| -> Result<(), EncodeError> {
        let chunk_total = data
            .len()
            .checked_add(CHUNK_OVERHEAD_BYTES)
            .ok_or(EncodeError::TooLarge)?;
        let next = out
            .len()
            .checked_add(chunk_total)
            .ok_or(EncodeError::TooLarge)?;
        if next > max_out {
            return Err(EncodeError::LimitExceeded("output bytes"));
        }
        write_chunk(out, kind, data);
        Ok(())
    };

    push_bytes(&mut out, &SIGNATURE)?;
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&canvas_w.to_be_bytes());
    ihdr[4..8].copy_from_slice(&canvas_h.to_be_bytes());
    ihdr[8] = BitDepth::Eight.bits();
    ihdr[9] = ColorType::Rgba.code();
    ihdr[10] = 0;
    ihdr[11] = 0;
    ihdr[12] = u8::from(options.interlaced);
    push_chunk(&mut out, chunk::IHDR, &ihdr)?;
    push_bytes(&mut out, &color_meta)?;
    if let Some(palette) = &options.palette {
        let bytes: Vec<u8> = palette.iter().flatten().copied().collect();
        push_chunk(&mut out, chunk::PLTE, &bytes)?;
    }
    let actl = apng::encode_actl(AnimationControl {
        frame_count,
        play_count,
    });
    push_chunk(&mut out, chunk::ACTL, &actl)?;
    push_bytes(&mut out, &other_meta)?;

    let mut next_sequence = 0u32;
    let take_seq = |seq: &mut u32| -> Result<u32, EncodeError> {
        let current = *seq;
        *seq = current.checked_add(1).ok_or(EncodeError::TooLarge)?;
        Ok(current)
    };

    let mut scratch = EncodeScratch::new(max_frame_filtered_bytes, options.level);

    let fdat_start_index = if let Some(hidden) = &animation.hidden_image {
        out = append_idat_in_place(
            out,
            &canvas_header,
            hidden,
            options.filter,
            options.level,
            &mut scratch,
        )?;
        if out.len() > max_out {
            return Err(EncodeError::LimitExceeded("output bytes"));
        }
        0
    } else {
        let first = &animation.frames[0];
        let seq = take_seq(&mut next_sequence)?;
        let fctl = apng::encode_fctl(&first.control, seq);
        push_chunk(&mut out, chunk::FCTL, &fctl)?;
        out = append_idat_in_place(
            out,
            &canvas_header,
            &first.pixels,
            options.filter,
            options.level,
            &mut scratch,
        )?;
        if out.len() > max_out {
            return Err(EncodeError::LimitExceeded("output bytes"));
        }
        1
    };

    for frame in &animation.frames[fdat_start_index..] {
        let seq = take_seq(&mut next_sequence)?;
        let fctl = apng::encode_fctl(&frame.control, seq);
        push_chunk(&mut out, chunk::FCTL, &fctl)?;
        let frame_header = Header {
            width_px: frame.control.width_px,
            height_px: frame.control.height_px,
            bit_depth: BitDepth::Eight,
            color_type: ColorType::Rgba,
            interlaced: options.interlaced,
        };
        let data_seq = take_seq(&mut next_sequence)?;
        out = append_fdat_in_place(
            out,
            data_seq,
            &frame_header,
            &frame.pixels,
            options.filter,
            options.level,
            &mut scratch,
        )?;
        if out.len() > max_out {
            return Err(EncodeError::LimitExceeded("output bytes"));
        }
    }

    push_chunk(&mut out, chunk::IEND, &[])?;
    Ok(out)
}

fn frame_filtered_bytes(
    width_px: u32,
    height_px: u32,
    interlaced: bool,
) -> Result<usize, EncodeError> {
    let total = if interlaced {
        adam7::filtered_bytes(32, width_px, height_px)
    } else {
        filtered_bytes(32, width_px, height_px)
    };
    total.ok_or(EncodeError::TooLarge)
}

fn check_metadata_budget(metadata: &Metadata, max_bytes: usize) -> Result<(), EncodeError> {
    let mut total = 0usize;
    let mut add = |n: usize| -> Result<(), EncodeError> {
        total = total
            .checked_add(n)
            .filter(|&sum| sum <= max_bytes)
            .ok_or(EncodeError::LimitExceeded("metadata bytes"))?;
        Ok(())
    };
    if let Some(icc) = &metadata.icc_profile {
        add(icc.name.len())?;
        add(icc.data.len())?;
    }
    for entry in &metadata.texts {
        add(entry.keyword.len())?;
        add(entry.text.len())?;
        add(entry.language_tag.len())?;
        add(entry.translated_keyword.len())?;
    }
    Ok(())
}

/// Checks dimensions, format and buffer length.
fn check_pixels(header: &Header, pixels: &[u8]) -> Result<(), EncodeError> {
    let in_range = |v: u32| (1..=DIMENSION_MAX_PX).contains(&v);
    if !in_range(header.width_px) || !in_range(header.height_px) {
        return Err(EncodeError::InvalidDimensions);
    }
    if !header.color_type.allows(header.bit_depth) {
        return Err(EncodeError::InvalidColorDepth);
    }
    let expected_bytes = header
        .row_bytes(header.width_px)
        .and_then(|row| row.checked_mul(header.height_px as usize))
        .ok_or(EncodeError::TooLarge)?;
    if pixels.len() != expected_bytes {
        return Err(EncodeError::BufferSize {
            expected_bytes,
            actual_bytes: pixels.len(),
        });
    }
    Ok(())
}

fn check_palette(header: &Header, palette: Option<&[[u8; 3]]>) -> Result<(), EncodeError> {
    match (header.color_type, palette) {
        (ColorType::Indexed, None) => Err(EncodeError::InvalidPalette("indexed colour needs one")),
        (ColorType::Gray | ColorType::GrayAlpha, Some(_)) => {
            Err(EncodeError::InvalidPalette("grey images cannot have one"))
        }
        (_, Some(entries)) if entries.is_empty() || entries.len() > 256 => {
            Err(EncodeError::InvalidPalette("must have 1 to 256 entries"))
        }
        (ColorType::Indexed, Some(entries))
            if entries.len() > 1usize << header.bit_depth.bits() =>
        {
            Err(EncodeError::InvalidPalette(
                "more entries than the bit depth can index",
            ))
        }
        _ => Ok(()),
    }
}

fn check_transparency(
    header: &Header,
    palette: Option<&[[u8; 3]]>,
    transparency: Option<&Transparency>,
) -> Result<(), EncodeError> {
    let sample_max = if header.bit_depth == BitDepth::Sixteen {
        u16::MAX
    } else {
        (1u16 << header.bit_depth.bits()) - 1
    };
    let ok = match (header.color_type, transparency) {
        (_, None) => true,
        (ColorType::Gray, Some(Transparency::Gray(g))) => *g <= sample_max,
        (ColorType::Rgb, Some(Transparency::Rgb(rgb))) => rgb.iter().all(|&v| v <= sample_max),
        (ColorType::Indexed, Some(Transparency::Palette(alpha))) => {
            !alpha.is_empty() && alpha.len() <= palette.map_or(0, <[_]>::len)
        }
        _ => false,
    };
    if ok {
        Ok(())
    } else {
        Err(EncodeError::InvalidTransparency(
            "must match the colour type, bit depth and palette length",
        ))
    }
}

/// Reusable buffers across frames when encoding multi-frame animations.
struct EncodeScratch {
    zeros: Vec<u8>,
    piece: Vec<u8>,
    deflate: Option<crate::deflate::Scratch>,
}

impl EncodeScratch {
    fn new(max_filtered_bytes: usize, level: u8) -> Self {
        Self {
            zeros: Vec::new(),
            piece: Vec::new(),
            deflate: (level >= 2).then(|| crate::deflate::Scratch::new(max_filtered_bytes, level)),
        }
    }
}

/// Streaming RFC 1950 zlib encoder using uncompressed DEFLATE stored blocks
/// (level 0), bounded to one 65,535-byte staging buffer.
struct StoredZlib {
    adler: pdfc_flate::Adler32,
    buf: Vec<u8>,
    budget_bytes: usize,
    header_emitted: bool,
}

impl StoredZlib {
    fn new(total_bytes: usize) -> Self {
        Self {
            adler: pdfc_flate::Adler32::new(),
            buf: Vec::with_capacity(total_bytes.min(STORED_BLOCK_MAX_BYTES)),
            budget_bytes: total_bytes,
            header_emitted: false,
        }
    }

    fn emit_header<E>(&mut self, emit: &mut impl FnMut(&[u8]) -> Result<(), E>) -> Result<(), E> {
        if !self.header_emitted {
            self.header_emitted = true;
            // CMF = 0x78 (deflate, 32 KiB window), FLG = 0x01 (fastest, check bits).
            emit(&[0x78, 0x01])?;
        }
        Ok(())
    }

    fn emit_block<E>(
        &mut self,
        is_final: bool,
        emit: &mut impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        self.emit_header(emit)?;
        let len = self.buf.len() as u16;
        let nlen = !len;
        let header = [
            u8::from(is_final),
            len as u8,
            (len >> 8) as u8,
            nlen as u8,
            (nlen >> 8) as u8,
        ];
        emit(&header)?;
        if !self.buf.is_empty() {
            emit(&self.buf)?;
            self.buf.clear();
        }
        Ok(())
    }

    fn push<E>(
        &mut self,
        mut data: &[u8],
        emit: &mut impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        assert!(data.len() <= self.budget_bytes, "more input than announced");
        self.budget_bytes -= data.len();
        self.adler.update(data);
        while !data.is_empty() {
            let space = STORED_BLOCK_MAX_BYTES - self.buf.len();
            if space == 0 {
                self.emit_block(false, emit)?;
                continue;
            }
            let take = data.len().min(space);
            self.buf.extend_from_slice(&data[..take]);
            data = &data[take..];
        }
        Ok(())
    }

    fn finish<E>(mut self, emit: &mut impl FnMut(&[u8]) -> Result<(), E>) -> Result<(), E> {
        self.emit_block(true, emit)?;
        emit(&self.adler.finalize().to_be_bytes())
    }
}

/// Batches compressed zlib bytes into complete `IDAT` chunks of at most
/// [`STREAM_IDAT_CHUNK_BYTES`] bytes and writes each chunk in one `write_all`
/// call so peak output buffering stays bounded even on unbuffered writers.
struct IdatWriter<W> {
    writer: W,
    /// Layout: `[len(4) | b"IDAT"(4) | payload(0..=STREAM_IDAT_CHUNK_BYTES) | crc(4)]`.
    buf: Vec<u8>,
    payload_len: usize,
}

impl<W: std::io::Write> IdatWriter<W> {
    fn new(writer: W, expected_hint_bytes: usize) -> Self {
        let cap = expected_hint_bytes.clamp(256, STREAM_IDAT_CHUNK_BYTES) + CHUNK_OVERHEAD_BYTES;
        let mut buf = Vec::with_capacity(cap);
        buf.extend_from_slice(&[0, 0, 0, 0]);
        buf.extend_from_slice(&chunk::IDAT);
        Self {
            writer,
            buf,
            payload_len: 0,
        }
    }

    fn write(&mut self, mut data: &[u8]) -> std::io::Result<()> {
        while !data.is_empty() {
            let space = STREAM_IDAT_CHUNK_BYTES - self.payload_len;
            let take = data.len().min(space);
            self.buf.extend_from_slice(&data[..take]);
            self.payload_len += take;
            data = &data[take..];
            if self.payload_len == STREAM_IDAT_CHUNK_BYTES {
                self.flush_chunk()?;
            }
        }
        Ok(())
    }

    fn flush_chunk(&mut self) -> std::io::Result<()> {
        if self.payload_len == 0 {
            return Ok(());
        }
        debug_assert_eq!(self.buf.len(), 8 + self.payload_len);
        self.buf[0..4].copy_from_slice(&(self.payload_len as u32).to_be_bytes());
        let crc = pdfc_flate::crc32(&self.buf[4..8 + self.payload_len]);
        self.buf.extend_from_slice(&crc.to_be_bytes());
        self.writer.write_all(&self.buf)?;
        self.buf.truncate(8);
        self.payload_len = 0;
        Ok(())
    }

    fn finish(mut self) -> std::io::Result<W> {
        self.flush_chunk()?;
        Ok(self.writer)
    }
}

/// Filters and zlib-compresses the image data at `level` into a new `Vec<u8>`.
pub(crate) fn compress_image(
    header: &Header,
    pixels: &[u8],
    strategy: FilterStrategy,
    level: u8,
) -> Vec<u8> {
    let mut scratch = EncodeScratch::new(filtered_len(header), level);
    compress_image_into(header, pixels, strategy, level, Vec::new(), &mut scratch)
}

/// Feeds filtered scanlines in bounded batches to `on_piece`, reusing
/// `scratch.zeros` and `scratch.piece` for non-interlaced images.
fn stream_filtered_pieces<E>(
    header: &Header,
    pixels: &[u8],
    strategy: FilterStrategy,
    quick: Quick,
    target_piece_bytes: usize,
    scratch: &mut EncodeScratch,
    on_piece: &mut impl FnMut(&[u8]) -> Result<(), E>,
) -> Result<(), E> {
    if !header.interlaced {
        let row = row_bytes(header.bits_per_pixel(), header.width_px).unwrap_or(0);
        let stride = header.filter_stride_bytes();
        let eff = effective_strategy(header, strategy);
        scratch.zeros.resize(row, 0);
        scratch.zeros.fill(0);
        let rows_per_piece = (target_piece_bytes / (row + 1)).max(1);
        let row_count = pixels.len() / row;
        let piece_max = rows_per_piece.min(row_count) * (row + 1);
        scratch.piece.resize(piece_max, 0);
        let mut first_row = 0;
        while first_row < row_count {
            let rows = rows_per_piece.min(row_count - first_row);
            let slice = &mut scratch.piece[..rows * (row + 1)];
            filter_piece(pixels, &scratch.zeros, stride, eff, quick, first_row, slice);
            on_piece(slice)?;
            first_row += rows;
        }
        return Ok(());
    }
    filter_stream(header, pixels, strategy, quick, on_piece)
}

/// Streams filtered scanlines directly into a level 2–9 [`crate::deflate::ZlibStream`].
fn feed_deflate_stream<E>(
    header: &Header,
    pixels: &[u8],
    strategy: FilterStrategy,
    zeros: &mut Vec<u8>,
    stream: &mut crate::deflate::ZlibStream<'_>,
    emit: &mut impl FnMut(&[u8]) -> Result<(), E>,
) -> Result<(), E> {
    if !header.interlaced {
        let row = row_bytes(header.bits_per_pixel(), header.width_px).unwrap_or(0);
        let stride = header.filter_stride_bytes();
        let eff = effective_strategy(header, strategy);
        zeros.resize(row, 0);
        zeros.fill(0);
        let filtered_row = row + 1;
        let rows_per_batch = (FILTER_BATCH_BYTES / filtered_row).max(1);
        let row_count = pixels.len() / row;
        let mut first_row = 0;
        while first_row < row_count {
            let rows = rows_per_batch.min(row_count - first_row);
            let batch_len = rows * filtered_row;
            let slot = stream.append_slot(batch_len);
            filter_piece(pixels, zeros, stride, eff, Quick(false), first_row, slot);
            stream.commit_appended(batch_len, emit)?;
            first_row += rows;
        }
        return Ok(());
    }
    filter_stream(header, pixels, strategy, Quick(false), &mut |piece| {
        stream.push(piece, emit)
    })
}

/// Filters and appends the zlib-compressed image data directly onto `out`.
fn compress_image_into(
    header: &Header,
    pixels: &[u8],
    strategy: FilterStrategy,
    level: u8,
    mut out: Vec<u8>,
    scratch: &mut EncodeScratch,
) -> Vec<u8> {
    let total = filtered_len(header);
    if level == 0 {
        let mut stored = StoredZlib::new(total);
        let mut append = |bytes: &[u8]| -> Result<(), core::convert::Infallible> {
            out.extend_from_slice(bytes);
            Ok(())
        };
        let Ok(()) = stream_filtered_pieces(
            header,
            pixels,
            strategy,
            Quick(false),
            FILTER_BATCH_BYTES,
            scratch,
            &mut |piece| stored.push(piece, &mut append),
        );
        let Ok(()) = stored.finish(&mut append);
        return out;
    }
    if level >= 2 {
        let deflate_scratch = scratch
            .deflate
            .get_or_insert_with(|| crate::deflate::Scratch::new(total, level));
        let mut stream = crate::deflate::ZlibStream::append_to(out, total, level, deflate_scratch);
        let mut noop = |_: &[u8]| Ok::<(), core::convert::Infallible>(());
        let Ok(()) = feed_deflate_stream(
            header,
            pixels,
            strategy,
            &mut scratch.zeros,
            &mut stream,
            &mut noop,
        );
        return stream.finish_into_vec();
    }
    let mut zlib = crate::fast::Zlib::append_to(out, total);
    let Ok(()) = stream_filtered_pieces(
        header,
        pixels,
        strategy,
        Quick(true),
        crate::fast::SEGMENT_BYTES,
        scratch,
        &mut |piece| -> Result<(), core::convert::Infallible> {
            zlib.push(piece);
            Ok(())
        },
    );
    zlib.finish()
}

/// Filters and compresses image data, streaming zlib bytes into `emit` with
/// bounded input and output buffers at every compression level.
fn compress_image_to_sink<E>(
    header: &Header,
    pixels: &[u8],
    strategy: FilterStrategy,
    level: u8,
    scratch: &mut EncodeScratch,
    emit: &mut impl FnMut(&[u8]) -> Result<(), E>,
) -> Result<(), E> {
    let total = filtered_len(header);
    if level == 0 {
        let mut stored = StoredZlib::new(total);
        stream_filtered_pieces(
            header,
            pixels,
            strategy,
            Quick(false),
            FILTER_BATCH_BYTES,
            scratch,
            &mut |piece| stored.push(piece, emit),
        )?;
        return stored.finish(emit);
    }
    if level >= 2 {
        let deflate_scratch = scratch
            .deflate
            .get_or_insert_with(|| crate::deflate::Scratch::new(total, level));
        let mut stream = crate::deflate::ZlibStream::new_streaming(total, level, deflate_scratch);
        feed_deflate_stream(
            header,
            pixels,
            strategy,
            &mut scratch.zeros,
            &mut stream,
            emit,
        )?;
        return stream.finish_to_sink(emit);
    }
    let mut zlib = crate::fast::Zlib::new_streaming(total);
    stream_filtered_pieces(
        header,
        pixels,
        strategy,
        Quick(true),
        crate::fast::SEGMENT_BYTES,
        scratch,
        &mut |piece| zlib.push_to(piece, emit),
    )?;
    zlib.finish_to(emit)
}

/// Appends compressed image data directly into an `IDAT` chunk (or split
/// chunks if the stream exceeds `CHUNK_DATA_MAX_BYTES`) at the end of `out`.
fn append_idat_in_place(
    mut out: Vec<u8>,
    header: &Header,
    pixels: &[u8],
    strategy: FilterStrategy,
    level: u8,
    scratch: &mut EncodeScratch,
) -> Result<Vec<u8>, EncodeError> {
    let len_pos = out.len();
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&chunk::IDAT);
    let payload_start = out.len();
    out = compress_image_into(header, pixels, strategy, level, out, scratch);
    let payload_len = out.len() - payload_start;
    debug_assert!(payload_len > 0);
    if payload_len <= CHUNK_DATA_MAX_BYTES {
        out[len_pos..len_pos + 4].copy_from_slice(&(payload_len as u32).to_be_bytes());
        let crc = pdfc_flate::crc32(&out[len_pos + 4..]);
        out.extend_from_slice(&crc.to_be_bytes());
        return Ok(out);
    }
    let payload = out[payload_start..].to_vec();
    out.truncate(len_pos);
    for part in payload.chunks(IDAT_CHUNK_MAX_BYTES) {
        if out
            .len()
            .checked_add(part.len() + CHUNK_OVERHEAD_BYTES)
            .is_none()
        {
            return Err(EncodeError::TooLarge);
        }
        write_chunk(&mut out, chunk::IDAT, part);
    }
    Ok(out)
}

/// Appends compressed frame data directly into an `fdAT` chunk at the end of `out`.
fn append_fdat_in_place(
    mut out: Vec<u8>,
    sequence_number: u32,
    header: &Header,
    pixels: &[u8],
    strategy: FilterStrategy,
    level: u8,
    scratch: &mut EncodeScratch,
) -> Result<Vec<u8>, EncodeError> {
    let len_pos = out.len();
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&chunk::FDAT);
    out.extend_from_slice(&sequence_number.to_be_bytes());
    let payload_start = out.len();
    out = compress_image_into(header, pixels, strategy, level, out, scratch);
    let chunk_data_len = (out.len() - payload_start)
        .checked_add(4)
        .ok_or(EncodeError::TooLarge)?;
    if chunk_data_len > CHUNK_DATA_MAX_BYTES {
        return Err(EncodeError::TooLarge);
    }
    out[len_pos..len_pos + 4].copy_from_slice(&(chunk_data_len as u32).to_be_bytes());
    let crc = pdfc_flate::crc32(&out[len_pos + 4..]);
    out.extend_from_slice(&crc.to_be_bytes());
    Ok(out)
}

/// Length of the filtered image data stream.
fn filtered_len(header: &Header) -> usize {
    let bits = header.bits_per_pixel();
    if header.interlaced {
        adam7::filtered_bytes(bits, header.width_px, header.height_px).unwrap_or(0)
    } else {
        (row_bytes(bits, header.width_px).unwrap_or(0) + 1) * header.height_px as usize
    }
}

/// Whether adaptive filtering estimates each row's costs from a sample
/// of the row (level 1) rather than from all of it.
#[derive(Clone, Copy)]
struct Quick(bool);

/// Filters every row (of every Adam7 pass when interlaced), handing the
/// stream to `emit` in pieces of whole rows.
fn filter_stream<E>(
    header: &Header,
    pixels: &[u8],
    strategy: FilterStrategy,
    quick: Quick,
    emit: &mut impl FnMut(&[u8]) -> Result<(), E>,
) -> Result<(), E> {
    let bits = header.bits_per_pixel();
    let strategy = effective_strategy(header, strategy);
    let stride = header.filter_stride_bytes();
    let row = row_bytes(bits, header.width_px).unwrap_or(0);
    if !header.interlaced {
        return filter_rows(pixels, row, stride, strategy, quick, emit);
    }
    let mut pass_pixels = Vec::new();
    for pass in adam7::passes(header.width_px, header.height_px) {
        if pass.width_px == 0 {
            continue;
        }
        adam7::gather(&pass, bits, pixels, row, &mut pass_pixels);
        let pass_row = row_bytes(bits, pass.width_px).unwrap_or(0);
        filter_rows(&pass_pixels, pass_row, stride, strategy, quick, emit)?;
    }
    Ok(())
}

fn effective_strategy(header: &Header, strategy: FilterStrategy) -> FilterStrategy {
    let low_depth = header.color_type == ColorType::Indexed || header.bits_per_pixel() < 8;
    match strategy {
        FilterStrategy::Adaptive if low_depth => FilterStrategy::Fixed(FilterType::None),
        other => other,
    }
}

/// Filters the rows of one (pass) image, handing them to `emit` in pieces
/// of whole rows of about [`crate::fast::SEGMENT_BYTES`].
fn filter_rows<E>(
    pixels: &[u8],
    row_bytes: usize,
    stride: usize,
    strategy: FilterStrategy,
    quick: Quick,
    emit: &mut impl FnMut(&[u8]) -> Result<(), E>,
) -> Result<(), E> {
    assert!(row_bytes > 0 && pixels.len().is_multiple_of(row_bytes));
    let zeros = vec![0u8; row_bytes];
    let rows_per_piece = (crate::fast::SEGMENT_BYTES / (row_bytes + 1)).max(1);
    let row_count = pixels.len() / row_bytes;
    let mut piece = vec![0u8; rows_per_piece.min(row_count) * (row_bytes + 1)];
    let mut first_row = 0;
    while first_row < row_count {
        let rows = rows_per_piece.min(row_count - first_row);
        filter_piece(
            pixels,
            &zeros,
            stride,
            strategy,
            quick,
            first_row,
            &mut piece[..rows * (row_bytes + 1)],
        );
        emit(&piece[..rows * (row_bytes + 1)])?;
        first_row += rows;
    }
    Ok(())
}

fn filter_piece(
    pixels: &[u8],
    zeros: &[u8],
    stride: usize,
    strategy: FilterStrategy,
    quick: Quick,
    first_row: usize,
    out: &mut [u8],
) {
    let row_bytes = zeros.len();
    let targets = out.chunks_exact_mut(row_bytes + 1);
    for (target, y) in targets.zip(first_row..) {
        let row = &pixels[y * row_bytes..(y + 1) * row_bytes];
        let prev = if y == 0 {
            zeros
        } else {
            &pixels[(y - 1) * row_bytes..y * row_bytes]
        };
        let (kind, body) = target.split_at_mut(1);
        let filter = match strategy {
            FilterStrategy::Fixed(filter) => {
                filter_row(filter, stride, prev, row, body);
                filter
            }
            FilterStrategy::Adaptive => filter_row_adaptive(stride, prev, row, body, quick.0),
        };
        kind[0] = filter.code();
    }
}

/// Writes the PNG signature and all pre-`IDAT` chunks (`IHDR`, colour
/// metadata, `PLTE`, `tRNS`, other metadata) into `out`.
fn write_header_chunks(
    out: &mut Vec<u8>,
    header: &Header,
    options: &EncodeOptions,
) -> Result<(), EncodeError> {
    out.extend_from_slice(&SIGNATURE);
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&header.width_px.to_be_bytes());
    ihdr[4..8].copy_from_slice(&header.height_px.to_be_bytes());
    ihdr[8] = header.bit_depth.bits();
    ihdr[9] = header.color_type.code();
    ihdr[12] = u8::from(header.interlaced);
    write_chunk(out, chunk::IHDR, &ihdr);
    metadata::write_color_chunks(out, &options.metadata, options.level)?;
    if let Some(palette) = &options.palette {
        let bytes: Vec<u8> = palette.iter().flatten().copied().collect();
        write_chunk(out, chunk::PLTE, &bytes);
    }
    if let Some(transparency) = &options.transparency {
        let bytes = match transparency {
            Transparency::Gray(g) => g.to_be_bytes().to_vec(),
            Transparency::Rgb(rgb) => rgb.iter().flat_map(|v| v.to_be_bytes()).collect(),
            Transparency::Palette(alpha) => alpha.clone(),
        };
        write_chunk(out, chunk::TRNS, &bytes);
    }
    metadata::write_other_chunks(out, &options.metadata, options.level)?;
    Ok(())
}

/// Assembles a PNG file by streaming compressed `IDAT` data directly into `out`.
fn write_file_direct(
    header: &Header,
    pixels: &[u8],
    options: &EncodeOptions,
) -> Result<Vec<u8>, EncodeError> {
    let raw_len = filtered_len(header);
    let initial_cap = if options.level == 0 {
        raw_len + raw_len / STORED_BLOCK_MAX_BYTES * 5 + 1024
    } else if options.level == 1 {
        raw_len / 2 + (crate::fast::SEGMENT_BYTES * 2) + 1024
    } else {
        raw_len / 2 + 32_768
    };
    let mut out = Vec::with_capacity(initial_cap);
    write_header_chunks(&mut out, header, options)?;
    let mut scratch = EncodeScratch::new(raw_len, options.level);
    out = append_idat_in_place(
        out,
        header,
        pixels,
        options.filter,
        options.level,
        &mut scratch,
    )?;
    out.extend_from_slice(&IEND_CHUNK_BYTES);
    Ok(out)
}

/// Streams a PNG file directly to `writer` using bounded working memory for
/// both filtering and compressed `IDAT` chunk emission.
fn write_file_streaming<W: std::io::Write>(
    header: &Header,
    pixels: &[u8],
    options: &EncodeOptions,
    mut writer: W,
) -> Result<(), WriteError> {
    let mut prefix = Vec::with_capacity(64);
    write_header_chunks(&mut prefix, header, options)?;
    writer.write_all(&prefix)?;
    drop(prefix);

    let raw_len = filtered_len(header);
    let mut scratch = EncodeScratch::new(raw_len, options.level);
    let mut idat = IdatWriter::new(writer, raw_len / 2);
    compress_image_to_sink(
        header,
        pixels,
        options.filter,
        options.level,
        &mut scratch,
        &mut |bytes| idat.write(bytes),
    )?;
    let mut writer = idat.finish()?;
    writer.write_all(&IEND_CHUNK_BYTES)?;
    Ok(())
}

/// An RGB(A) image reduced to palette indices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Palettized {
    pub(crate) palette: Vec<[u8; 3]>,
    /// Alpha per palette entry, translucent entries first; `None` when
    /// every pixel is opaque.
    pub(crate) alpha: Option<Vec<u8>>,
    pub(crate) bit_depth: BitDepth,
    /// Packed index rows at `bit_depth`.
    pub(crate) indices: Vec<u8>,
}

/// Builds a palette for 8-bit RGB or RGBA pixels with at most 256
/// colours; `None` when there are more.
pub(crate) fn palettize(pixels: &[u8], width_px: u32, color_type: ColorType) -> Option<Palettized> {
    let channels = usize::from(color_type.channels());
    assert!(channels == 3 || channels == 4);
    let colors = distinct_colors(pixels, channels)?;
    // Translucent colours first, so tRNS can stop at the last of them.
    let mut ordered: Vec<u32> = colors.iter().copied().collect();
    ordered.sort_unstable_by_key(|&rgba| (rgba & 0xff == 0xff, rgba));
    let lookup: HashMap<u32, u8> = ordered
        .iter()
        .enumerate()
        .map(|(i, &c)| (c, i as u8))
        .collect();
    let translucent = ordered.iter().take_while(|&&c| c & 0xff != 0xff).count();
    let bits: u8 = match ordered.len() {
        0..=2 => 1,
        3..=4 => 2,
        5..=16 => 4,
        _ => 8,
    };
    let width = width_px as usize;
    let index_row = row_bytes(u32::from(bits), width_px).unwrap_or(0);
    let height = pixels.len() / (width * channels);
    let mut indices = vec![0u8; index_row * height];
    for (source, target) in pixels
        .chunks_exact(width * channels)
        .zip(indices.chunks_exact_mut(index_row))
    {
        for (x, pixel) in source.chunks_exact(channels).enumerate() {
            let index = lookup[&pack_rgba(pixel)];
            let bit = x * usize::from(bits);
            target[bit / 8] |= index << (8 - usize::from(bits) - bit % 8);
        }
    }
    Some(Palettized {
        palette: ordered
            .iter()
            .map(|&c| [(c >> 24) as u8, (c >> 16) as u8, (c >> 8) as u8])
            .collect(),
        alpha: (translucent > 0).then(|| ordered[..translucent].iter().map(|&c| c as u8).collect()),
        bit_depth: BitDepth::from_bits(bits).unwrap_or(BitDepth::Eight),
        indices,
    })
}

fn pack_rgba(pixel: &[u8]) -> u32 {
    let alpha = pixel.get(3).copied().unwrap_or(0xff);
    u32::from_be_bytes([pixel[0], pixel[1], pixel[2], alpha])
}

/// The distinct colours of the image, or `None` past 256.
fn distinct_colors(pixels: &[u8], channels: usize) -> Option<HashSet<u32>> {
    let mut colors = HashSet::with_capacity(257);
    let mut last = None;
    for pixel in pixels.chunks_exact(channels) {
        let rgba = pack_rgba(pixel);
        if last == Some(rgba) {
            continue;
        }
        last = Some(rgba);
        colors.insert(rgba);
        if colors.len() > 256 {
            return None;
        }
    }
    Some(colors)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn options_are_validated() {
        let rgb = EncodeOptions::new(ColorType::Rgb);
        assert_eq!(
            encode(&[0; 3], 0, 1, &rgb),
            Err(EncodeError::InvalidDimensions)
        );
        assert_eq!(
            encode(&[0; 5], 1, 2, &rgb),
            Err(EncodeError::BufferSize {
                expected_bytes: 6,
                actual_bytes: 5
            })
        );
        let bad_depth = EncodeOptions {
            bit_depth: BitDepth::Four,
            ..rgb.clone()
        };
        assert_eq!(
            encode(&[0; 2], 1, 1, &bad_depth),
            Err(EncodeError::InvalidColorDepth)
        );
        let no_palette = EncodeOptions::new(ColorType::Indexed);
        assert!(matches!(
            encode(&[0], 1, 1, &no_palette),
            Err(EncodeError::InvalidPalette(_))
        ));
        let big_palette = EncodeOptions {
            bit_depth: BitDepth::One,
            palette: Some(vec![[0; 3]; 3]),
            ..no_palette
        };
        assert!(matches!(
            encode(&[0], 1, 1, &big_palette),
            Err(EncodeError::InvalidPalette(_))
        ));
        let bad_key = EncodeOptions {
            transparency: Some(Transparency::Gray(1)),
            ..rgb
        };
        assert!(matches!(
            encode(&[0; 3], 1, 1, &bad_key),
            Err(EncodeError::InvalidTransparency(_))
        ));
    }

    #[test]
    fn palettize_orders_translucent_first_and_packs() {
        let pixels = [1, 2, 3, 255, 9, 9, 9, 0, 1, 2, 3, 255];
        let reduced = palettize(&pixels, 3, ColorType::Rgba).expect("three colours");
        assert_eq!(reduced.palette, vec![[9, 9, 9], [1, 2, 3]]);
        assert_eq!(reduced.alpha, Some(vec![0]));
        assert_eq!(reduced.bit_depth, BitDepth::One);
        assert_eq!(reduced.indices, vec![0b1010_0000]);
        let many: Vec<u8> = (0..300u32)
            .flat_map(|i| [i as u8, (i >> 8) as u8, 0])
            .collect();
        assert!(palettize(&many, 300, ColorType::Rgb).is_none());
    }

    #[test]
    fn iend_constant_matches_write_chunk() {
        let mut buf = Vec::new();
        write_chunk(&mut buf, chunk::IEND, &[]);
        assert_eq!(buf.as_slice(), &IEND_CHUNK_BYTES);
    }

    #[test]
    fn stored_zlib_handles_exact_block_boundaries() {
        for len in [
            0usize,
            1,
            STORED_BLOCK_MAX_BYTES - 1,
            STORED_BLOCK_MAX_BYTES,
            STORED_BLOCK_MAX_BYTES + 1,
            2 * STORED_BLOCK_MAX_BYTES,
            2 * STORED_BLOCK_MAX_BYTES + 1,
        ] {
            let input: Vec<u8> = (0..len)
                .map(|i| (i.wrapping_mul(31) ^ (i >> 7)) as u8)
                .collect();
            let mut stored = StoredZlib::new(len);
            let mut out = Vec::new();
            let mut emit = |bytes: &[u8]| -> Result<(), core::convert::Infallible> {
                out.extend_from_slice(bytes);
                Ok(())
            };
            for piece in input.chunks(10_007) {
                let Ok(()) = stored.push(piece, &mut emit);
            }
            let Ok(()) = stored.finish(&mut emit);
            assert_eq!(
                pdfc_flate::zlib_decompress(&out).unwrap(),
                input,
                "StoredZlib failed for len {len}"
            );
        }
    }

    #[test]
    fn encode_to_writer_validates_before_writing_and_propagates_io_errors() {
        struct FailAfter {
            remaining: usize,
            written: usize,
        }
        impl std::io::Write for FailAfter {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                if self.remaining == 0 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::BrokenPipe,
                        "injected failure",
                    ));
                }
                let take = buf.len().min(self.remaining);
                self.remaining -= take;
                self.written += take;
                Ok(take)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        // Validation failures must not write a single byte.
        let mut sink = Vec::new();
        let bad = encode_to_writer(
            &[0; 3],
            0,
            1,
            &EncodeOptions::new(ColorType::Rgb),
            &mut sink,
        );
        assert!(matches!(
            bad,
            Err(WriteError::Encode(EncodeError::InvalidDimensions))
        ));
        assert_eq!(sink, []);

        let mut bad_meta = EncodeOptions::new(ColorType::Rgb);
        bad_meta
            .metadata
            .texts
            .push(crate::TextEntry::latin1("", "empty keyword is invalid"));
        let err = encode_to_writer(&[0; 3], 1, 1, &bad_meta, &mut sink);
        assert!(matches!(
            err,
            Err(WriteError::Encode(EncodeError::InvalidMetadata(_)))
        ));
        assert_eq!(sink, []);

        // I/O errors during header, IDAT (across multiple 64 KiB chunks), and
        // IEND all propagate cleanly.
        let mut seed = 0x1234_5678u32;
        let pixels: Vec<u8> = (0..400 * 300 * 3)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed as u8
            })
            .collect();
        let opts = EncodeOptions::new(ColorType::Rgb);
        let full_len = encode(&pixels, 400, 300, &opts).unwrap().len();
        assert!(full_len > STREAM_IDAT_CHUNK_BYTES * 2);
        for fail_at in [0usize, 10, 100, STREAM_IDAT_CHUNK_BYTES + 20, full_len - 4] {
            let mut writer = FailAfter {
                remaining: fail_at,
                written: 0,
            };
            let result = encode_to_writer(&pixels, 400, 300, &opts, &mut writer);
            match result {
                Err(WriteError::Io(io_err)) => {
                    assert_eq!(io_err.kind(), std::io::ErrorKind::BrokenPipe);
                }
                other => panic!("expected WriteError::Io at {fail_at}, got {other:?}"),
            }
        }
    }
}
