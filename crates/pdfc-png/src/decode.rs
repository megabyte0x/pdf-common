//! Decoding: chunk sequence, image data, unfiltering, deinterlacing.

use std::borrow::Cow;

use pdfc_flate::InflateError;

use crate::DecodeError;
use crate::adam7;
use crate::apng::{self, Animation, AnimationControl, Frame, FrameControl};
use crate::chunk::{self, Chunk, ChunkReader, be_u16, be_u32};
use crate::convert::{Converter, OutputFormat};
use crate::filter::unfilter_row;
use crate::inflate;
use crate::metadata::{Metadata, MetadataReader};
use crate::types::{BitDepth, ColorType, DIMENSION_MAX_PX, Header, Transparency, filtered_bytes};
use crate::wave::{self, WAVE_ROW_BYTES_MIN, WAVE_ROWS};

/// Hard limits on what a decode may allocate. Every limit is checked
/// before the corresponding allocation, from the declared sizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Limits {
    /// Largest image (canvas) width. Default: 2^20.
    pub max_width_px: u32,
    /// Largest image (canvas) height. Default: 2^20.
    pub max_height_px: u32,
    /// Largest width times height. Default: 2^28.
    pub max_pixels: u64,
    /// Largest total of decompressed image data (filter bytes included),
    /// summed over the static image and every animation frame.
    /// Default: 1 GiB.
    pub max_image_data_bytes: usize,
    /// Largest total of output pixel bytes, over all frames. Default: 1 GiB.
    pub max_output_bytes: usize,
    /// Largest total of decoded metadata: text, profile names and
    /// decompressed ICC profiles. Default: 16 MiB.
    pub max_metadata_bytes: usize,
    /// Most animation frames decoded. Default: 4096.
    pub max_frames: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_width_px: 1 << 20,
            max_height_px: 1 << 20,
            max_pixels: 1 << 28,
            max_image_data_bytes: 1 << 30,
            max_output_bytes: 1 << 30,
            max_metadata_bytes: 16 << 20,
            max_frames: 4096,
        }
    }
}

/// Settings for [`decode_with`], [`decode_animation`] and [`read_info`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DecodeOptions {
    /// Allocation limits.
    pub limits: Limits,
    /// Check every chunk's CRC-32. A bad CRC on a critical or animation
    /// chunk is an error; ancillary chunks with a bad CRC are skipped.
    /// Default: `true`.
    pub check_crc: bool,
    /// Check the Adler-32 at the end of each zlib stream of image data.
    /// Default: `false` (chunk CRCs already cover the same bytes).
    pub check_adler32: bool,
    /// Decode text and ICC metadata. When `false`, those chunks are
    /// skipped unread. Default: `true`.
    pub read_metadata: bool,
    /// Pixel layout of the output. Default: [`OutputFormat::Native`].
    pub output: OutputFormat,
}

impl Default for DecodeOptions {
    fn default() -> Self {
        Self {
            limits: Limits::default(),
            check_crc: true,
            check_adler32: false,
            read_metadata: true,
            output: OutputFormat::Native,
        }
    }
}

/// Everything about a PNG file except its pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageInfo {
    /// The `IHDR` values.
    pub header: Header,
    /// The palette (`PLTE`) of an indexed-colour image.
    pub palette: Option<Vec<[u8; 3]>>,
    /// Transparency without an alpha channel (`tRNS`).
    pub transparency: Option<Transparency>,
    /// Ancillary metadata.
    pub metadata: Metadata,
    /// Animation control, for an animated PNG.
    pub animation: Option<AnimationControl>,
}

/// A decoded still image (the static image of an animated PNG).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// Header, palette, transparency and metadata of the file.
    pub info: ImageInfo,
    /// Colour type of `pixels` (the file's for [`OutputFormat::Native`]).
    pub color_type: ColorType,
    /// Bit depth of `pixels`.
    pub bit_depth: BitDepth,
    /// Rows of pixels, top to bottom, with no padding between rows (rows
    /// below 8 bits per pixel end on a byte boundary).
    pub pixels: Vec<u8>,
}

impl Image {
    /// Width in pixels.
    #[must_use]
    pub const fn width_px(&self) -> u32 {
        self.info.header.width_px
    }

    /// Height in pixels.
    #[must_use]
    pub const fn height_px(&self) -> u32 {
        self.info.header.height_px
    }

    /// Bytes per row of `pixels`.
    #[must_use]
    pub fn row_bytes(&self) -> usize {
        let bits = u32::from(self.color_type.channels()) * u32::from(self.bit_depth.bits());
        crate::types::row_bytes(bits, self.width_px()).unwrap_or(0)
    }
}

/// The chunk-level structure of a file, borrowing chunk data.
#[derive(Debug)]
pub(crate) struct Parsed<'a> {
    pub(crate) info: ImageInfo,
    /// Data of the `IDAT` chunks, in order.
    pub(crate) idat: Vec<&'a [u8]>,
    /// The `fcTL` before `IDAT`, when the static image is the first frame.
    pub(crate) first_frame: Option<FrameControl>,
    /// The later frames: control and `fdAT` data (sequence numbers removed).
    pub(crate) frames: Vec<(FrameControl, Vec<&'a [u8]>)>,
}

/// Where the parser is in the chunk sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Header,
    ImageData,
    Trailer,
}

/// Walks the chunks of `input` and collects what decoding needs.
pub(crate) fn parse<'a>(
    input: &'a [u8],
    options: &DecodeOptions,
    want_frames: bool,
) -> Result<Parsed<'a>, DecodeError> {
    let mut reader = ChunkReader::new(input, options.check_crc)?;
    let header = read_header(&mut reader, &options.limits)?;
    let mut state = ParseState {
        options,
        want_frames,
        stage: Stage::Header,
        next_sequence: 0,
        metadata_reader: MetadataReader::new(options.limits.max_metadata_bytes),
        parsed: Parsed {
            info: ImageInfo {
                header,
                palette: None,
                transparency: None,
                metadata: Metadata::default(),
                animation: None,
            },
            idat: Vec::new(),
            first_frame: None,
            frames: Vec::new(),
        },
    };
    // Each pass consumes at least 12 input bytes, so this ends.
    while let Some(chunk) = reader.next_chunk()? {
        if chunk.kind == chunk::IEND {
            break;
        }
        state.take(chunk)?;
    }
    state.finish()
}

fn read_header(reader: &mut ChunkReader<'_>, limits: &Limits) -> Result<Header, DecodeError> {
    let Some(chunk) = reader.next_chunk()? else {
        return Err(DecodeError::UnexpectedEof);
    };
    if chunk.kind != chunk::IHDR {
        return Err(DecodeError::InvalidHeader("first chunk is not IHDR"));
    }
    let data = chunk.data;
    if data.len() != 13 {
        return Err(DecodeError::InvalidHeader("length is not 13"));
    }
    let width_px = be_u32(data, 0).unwrap_or(0);
    let height_px = be_u32(data, 4).unwrap_or(0);
    if width_px == 0
        || height_px == 0
        || width_px > DIMENSION_MAX_PX
        || height_px > DIMENSION_MAX_PX
    {
        return Err(DecodeError::InvalidHeader("dimensions out of range"));
    }
    let bit_depth = BitDepth::from_bits(data[8]).ok_or(DecodeError::InvalidHeader("bit depth"))?;
    let color_type =
        ColorType::from_code(data[9]).ok_or(DecodeError::InvalidHeader("colour type"))?;
    if !color_type.allows(bit_depth) {
        return Err(DecodeError::InvalidHeader(
            "bit depth not allowed for colour type",
        ));
    }
    if data[10] != 0 || data[11] != 0 || data[12] > 1 {
        return Err(DecodeError::InvalidHeader(
            "unknown compression, filter or interlace method",
        ));
    }
    if width_px > limits.max_width_px || height_px > limits.max_height_px {
        return Err(DecodeError::LimitExceeded("image dimensions"));
    }
    if u64::from(width_px) * u64::from(height_px) > limits.max_pixels {
        return Err(DecodeError::LimitExceeded("image pixels"));
    }
    Ok(Header {
        width_px,
        height_px,
        bit_depth,
        color_type,
        interlaced: data[12] == 1,
    })
}

struct ParseState<'a, 'o> {
    options: &'o DecodeOptions,
    want_frames: bool,
    stage: Stage,
    next_sequence: u32,
    metadata_reader: MetadataReader,
    parsed: Parsed<'a>,
}

impl<'a> ParseState<'a, '_> {
    fn take(&mut self, chunk: Chunk<'a>) -> Result<(), DecodeError> {
        if chunk.kind != chunk::IDAT && self.stage == Stage::ImageData {
            self.stage = Stage::Trailer;
        }
        match chunk.kind {
            chunk::IDAT => self.take_idat(chunk.data),
            chunk::PLTE => self.take_palette(chunk.data),
            chunk::IHDR => Err(DecodeError::InvalidHeader("second IHDR")),
            chunk::TRNS => {
                if chunk.crc_ok && self.stage == Stage::Header {
                    self.parsed.info.transparency =
                        parse_transparency(&self.parsed.info, chunk.data);
                }
                Ok(())
            }
            chunk::ACTL | chunk::FCTL | chunk::FDAT => self.take_animation(chunk),
            kind if chunk::is_critical(kind) => Err(DecodeError::UnknownCriticalChunk(kind)),
            kind => {
                let text_or_icc =
                    matches!(kind, chunk::TEXT | chunk::ZTXT | chunk::ITXT | chunk::ICCP);
                if chunk.crc_ok && (self.options.read_metadata || !text_or_icc) {
                    self.metadata_reader
                        .read(kind, chunk.data, &mut self.parsed.info.metadata)?;
                }
                Ok(())
            }
        }
    }

    fn take_idat(&mut self, data: &'a [u8]) -> Result<(), DecodeError> {
        match self.stage {
            Stage::Trailer => Err(DecodeError::InvalidChunk {
                chunk: chunk::IDAT,
                reason: "IDAT chunks are not consecutive",
            }),
            Stage::Header | Stage::ImageData => {
                self.stage = Stage::ImageData;
                self.parsed.idat.push(data);
                Ok(())
            }
        }
    }

    fn take_palette(&mut self, data: &[u8]) -> Result<(), DecodeError> {
        let invalid = |reason| DecodeError::InvalidChunk {
            chunk: chunk::PLTE,
            reason,
        };
        if self.stage != Stage::Header {
            return Err(invalid("PLTE after IDAT"));
        }
        if self.parsed.info.palette.is_some() {
            return Err(invalid("second PLTE"));
        }
        if data.is_empty() || data.len() > 256 * 3 || !data.len().is_multiple_of(3) {
            return Err(invalid("length is not 3 to 768 in steps of 3"));
        }
        // A palette is only meaningful for indexed colour; elsewhere it is
        // a suggested quantisation, which this decoder does not use.
        if self.parsed.info.header.color_type == ColorType::Indexed {
            let entries = data
                .as_chunks::<3>()
                .0
                .iter()
                .map(|rgb| [rgb[0], rgb[1], rgb[2]]);
            self.parsed.info.palette = Some(entries.collect());
        }
        Ok(())
    }

    fn take_animation(&mut self, chunk: Chunk<'a>) -> Result<(), DecodeError> {
        chunk.require_crc()?;
        if chunk.kind == chunk::ACTL {
            if self.stage == Stage::Header && self.parsed.info.animation.is_none() {
                let parsed = apng::parse_actl(chunk.data);
                if self.want_frames
                    && let Some(actl) = parsed
                    && actl.frame_count > self.options.limits.max_frames
                {
                    return Err(DecodeError::LimitExceeded("animation frames"));
                }
                self.parsed.info.animation = parsed;
            }
            return Ok(());
        }
        // Frame chunks of a file without acTL are not an animation.
        if self.parsed.info.animation.is_none() {
            return Ok(());
        }
        let sequence = be_u32(chunk.data, 0).ok_or(DecodeError::InvalidChunk {
            chunk: chunk.kind,
            reason: "too short for a sequence number",
        })?;
        if sequence != self.next_sequence {
            return Err(DecodeError::InvalidChunk {
                chunk: chunk.kind,
                reason: "sequence number out of order",
            });
        }
        self.next_sequence = self.next_sequence.saturating_add(1);
        if chunk.kind == chunk::FCTL {
            self.take_frame_control(chunk.data)
        } else {
            self.take_frame_data(&chunk.data[4..])
        }
    }

    fn take_frame_control(&mut self, data: &[u8]) -> Result<(), DecodeError> {
        let header = &self.parsed.info.header;
        let control = apng::parse_fctl(data, header.width_px, header.height_px)?;
        match self.stage {
            Stage::Header => {
                let whole = control.x_offset_px == 0
                    && control.y_offset_px == 0
                    && control.width_px == header.width_px
                    && control.height_px == header.height_px;
                if !whole || self.parsed.first_frame.is_some() {
                    return Err(DecodeError::InvalidChunk {
                        chunk: chunk::FCTL,
                        reason: "first frame does not match the image",
                    });
                }
                self.parsed.first_frame = Some(control);
            }
            Stage::ImageData | Stage::Trailer => {
                let frame_count =
                    self.parsed.frames.len() + usize::from(self.parsed.first_frame.is_some());
                if frame_count >= self.options.limits.max_frames as usize {
                    return Err(DecodeError::LimitExceeded("animation frames"));
                }
                if self.want_frames {
                    self.parsed.frames.push((control, Vec::new()));
                }
            }
        }
        Ok(())
    }

    fn take_frame_data(&mut self, data: &'a [u8]) -> Result<(), DecodeError> {
        if self.stage == Stage::Header {
            return Err(DecodeError::InvalidChunk {
                chunk: chunk::FDAT,
                reason: "fdAT before IDAT",
            });
        }
        if !self.want_frames {
            return Ok(());
        }
        match self.parsed.frames.last_mut() {
            Some((_, parts)) => {
                parts.push(data);
                Ok(())
            }
            None => Err(DecodeError::InvalidChunk {
                chunk: chunk::FDAT,
                reason: "fdAT without fcTL",
            }),
        }
    }

    fn finish(self) -> Result<Parsed<'a>, DecodeError> {
        let parsed = self.parsed;
        if parsed.info.header.color_type == ColorType::Indexed && parsed.info.palette.is_none() {
            return Err(DecodeError::MissingPalette);
        }
        if parsed.idat.is_empty() {
            return Err(DecodeError::MissingImageData);
        }
        if parsed.frames.iter().any(|(_, parts)| parts.is_empty()) {
            return Err(DecodeError::InvalidChunk {
                chunk: chunk::FCTL,
                reason: "frame without fdAT data",
            });
        }
        if self.want_frames
            && let Some(actl) = parsed.info.animation
        {
            let actual = parsed.frames.len() + usize::from(parsed.first_frame.is_some());
            if actual as u64 != u64::from(actl.frame_count) {
                return Err(DecodeError::InvalidChunk {
                    chunk: chunk::ACTL,
                    reason: "frame count does not match acTL",
                });
            }
        }
        Ok(parsed)
    }
}

/// Parses `tRNS` for the image's colour type; `None` (chunk ignored) when
/// it is malformed or not allowed.
fn parse_transparency(info: &ImageInfo, data: &[u8]) -> Option<Transparency> {
    let depth_max = if info.header.bit_depth == BitDepth::Sixteen {
        u16::MAX
    } else {
        (1u16 << info.header.bit_depth.bits()) - 1
    };
    match info.header.color_type {
        ColorType::Gray if data.len() == 2 => {
            Some(Transparency::Gray(be_u16(data, 0)? & depth_max))
        }
        ColorType::Rgb if data.len() == 6 => Some(Transparency::Rgb([
            be_u16(data, 0)? & depth_max,
            be_u16(data, 2)? & depth_max,
            be_u16(data, 4)? & depth_max,
        ])),
        ColorType::Indexed => {
            let entries = info.palette.as_ref()?.len();
            Some(Transparency::Palette(
                data[..data.len().min(entries)].to_vec(),
            ))
        }
        _ => None,
    }
}

/// The pixel format of one image-data stream (the static image or a frame).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Geometry {
    pub(crate) width_px: u32,
    pub(crate) height_px: u32,
    pub(crate) bits_per_pixel: u32,
    pub(crate) interlaced: bool,
}

impl Geometry {
    pub(crate) const fn of(header: &Header, width_px: u32, height_px: u32) -> Self {
        Self {
            width_px,
            height_px,
            bits_per_pixel: header.bits_per_pixel(),
            interlaced: header.interlaced,
        }
    }

    fn row_bytes(&self) -> Result<usize, DecodeError> {
        crate::types::row_bytes(self.bits_per_pixel, self.width_px)
            .ok_or(DecodeError::LimitExceeded("row size"))
    }

    fn filtered_bytes(&self) -> Result<usize, DecodeError> {
        let total = if self.interlaced {
            adam7::filtered_bytes(self.bits_per_pixel, self.width_px, self.height_px)
        } else {
            filtered_bytes(self.bits_per_pixel, self.width_px, self.height_px)
        };
        total.ok_or(DecodeError::LimitExceeded("image data size"))
    }
}

/// Running totals charged against [`Limits`] over all frames.
#[derive(Debug)]
pub(crate) struct Budget {
    image_data_bytes: usize,
    output_bytes: usize,
}

impl Budget {
    pub(crate) const fn new(limits: &Limits) -> Self {
        Self {
            image_data_bytes: limits.max_image_data_bytes,
            output_bytes: limits.max_output_bytes,
        }
    }

    fn charge(slot: &mut usize, bytes: usize, what: &'static str) -> Result<(), DecodeError> {
        *slot = slot
            .checked_sub(bytes)
            .ok_or(DecodeError::LimitExceeded(what))?;
        Ok(())
    }
}

/// Joins the parts of a zlib stream, copying only when there are several.
pub(crate) fn join<'a>(parts: &[&'a [u8]]) -> Cow<'a, [u8]> {
    match parts {
        [single] => Cow::Borrowed(single),
        _ => Cow::Owned(parts.concat()),
    }
}

/// Inflates one image-data stream and reconstructs its native pixels.
pub(crate) fn decode_pixels(
    geometry: &Geometry,
    parts: &[&[u8]],
    options: &DecodeOptions,
    budget: &mut Budget,
) -> Result<Vec<u8>, DecodeError> {
    let expected_bytes = geometry.filtered_bytes()?;
    let row_bytes = geometry.row_bytes()?;
    let native_bytes = row_bytes
        .checked_mul(geometry.height_px as usize)
        .ok_or(DecodeError::LimitExceeded("image size"))?;
    Budget::charge(
        &mut budget.image_data_bytes,
        expected_bytes,
        "image data bytes",
    )?;
    let compressed = join(parts);
    let stride = crate::types::filter_stride_bytes(geometry.bits_per_pixel);
    let height = geometry.height_px as usize;
    // Non-interlaced rows are reconstructed while inflating, as soon as
    // the decoder no longer needs their filtered bytes; interlaced data is
    // reconstructed pass by pass afterwards.
    let rows_in_stream = if geometry.interlaced { 0 } else { height };
    let mut rows = RowUnfilter::new(row_bytes, rows_in_stream, stride);
    let inflated = inflate::zlib_decompress(
        &compressed,
        expected_bytes,
        options.check_adler32,
        &mut |settled| rows.advance(settled, false),
    );
    let mut data = match inflated {
        Ok(data) => data,
        Err(InflateError::OutputLimitExceeded) => {
            return Err(DecodeError::ImageDataSize {
                expected_bytes,
                actual_bytes: expected_bytes + 1,
            });
        }
        Err(error) => return Err(DecodeError::Inflate(error)),
    };
    if data.len() != expected_bytes {
        return Err(DecodeError::ImageDataSize {
            expected_bytes,
            actual_bytes: data.len(),
        });
    }
    if geometry.interlaced {
        return deinterlace(geometry, &mut data, row_bytes, native_bytes, stride);
    }
    rows.advance(&mut data, true);
    rows.finish()?;
    data.truncate(native_bytes);
    Ok(data)
}

/// Reconstructs filtered rows in place, front to back, as their bytes
/// become available. Row `y` (a filter byte and `row_bytes` bytes at
/// `y * (row_bytes + 1)`) is reconstructed to `y * row_bytes`: before or
/// at its own filtered bytes and right after row `y - 1`, so the buffer
/// ends up holding just the pixels.
struct RowUnfilter {
    row_bytes: usize,
    height: usize,
    stride: usize,
    next_row: usize,
    zeros: Vec<u8>,
    error: Option<DecodeError>,
}

/// What [`RowUnfilter::advance_together`] did with the next rows.
enum Together {
    /// Reconstructed them.
    Done,
    /// Nothing yet: they may form a group once more rows have arrived.
    Wait,
    /// Nothing: they are to be reconstructed one at a time.
    No,
}

impl RowUnfilter {
    fn new(row_bytes: usize, height: usize, stride: usize) -> Self {
        assert!(row_bytes > 0);
        let scratch_bytes = if height == 0 { 0 } else { row_bytes };
        Self {
            row_bytes,
            height,
            stride,
            next_row: 0,
            zeros: vec![0; scratch_bytes],
            error: None,
        }
    }

    /// Reconstructs every pending row whose filtered bytes lie within
    /// `data` (the start of the stream). Stops at the first bad filter.
    ///
    /// Unless `data` is `complete` (the whole stream), a row that could be
    /// reconstructed together with rows that have yet to arrive is left
    /// for a later call.
    fn advance(&mut self, data: &mut [u8], complete: bool) {
        let row = self.row_bytes;
        // Bounded by `height`.
        while self.error.is_none()
            && self.next_row < self.height
            && (self.next_row + 1) * (row + 1) <= data.len()
        {
            let y = self.next_row;
            match self.advance_together(data, complete) {
                Together::Done => continue,
                Together::Wait => break,
                Together::No => {}
            }
            let source = y * (row + 1);
            let filter = data[source];
            let target = y * row;
            let (done, rest) = data.split_at_mut(target);
            let prev = if y == 0 {
                &self.zeros[..]
            } else {
                &done[target - row..]
            };
            match unfilter_row(filter, self.stride, prev, y + 1, &mut rest[..=row + y]) {
                Ok(()) => self.next_row += 1,
                Err(error) => self.error = Some(error),
            }
        }
    }

    /// Reconstructs the next [`WAVE_ROWS`] rows together when all of them
    /// are Average or Paeth rows whose filtered bytes lie within `data`.
    /// Each is reconstructed where it lies and then moved to its place.
    fn advance_together(&mut self, data: &mut [u8], complete: bool) -> Together {
        let row = self.row_bytes;
        let step = row + 1;
        let y = self.next_row;
        if row < WAVE_ROW_BYTES_MIN || y + WAVE_ROWS > self.height || !wave::is_supported() {
            return Together::No;
        }
        // The rows of the group that have arrived, at least the first.
        let arrived = (data.len() / step).min(y + WAVE_ROWS);
        if !(y..arrived).all(|r| wave::is_grouped(data[r * step])) {
            return Together::No;
        }
        if arrived < y + WAVE_ROWS {
            return if complete {
                Together::No
            } else {
                Together::Wait
            };
        }
        let (done, rest) = data.split_at_mut(y * step);
        let prev = if y == 0 {
            &self.zeros[..]
        } else {
            &done[y * row - row..y * row]
        };
        wave::unfilter_rows(self.stride, prev, &mut rest[..WAVE_ROWS * step]);
        for r in y..y + WAVE_ROWS {
            data.copy_within(r * step + 1..(r + 1) * step, r * row);
        }
        self.next_row += WAVE_ROWS;
        Together::Done
    }

    /// The first error, or a check that every row was reconstructed.
    fn finish(self) -> Result<(), DecodeError> {
        if let Some(error) = self.error {
            return Err(error);
        }
        assert_eq!(self.next_row, self.height);
        Ok(())
    }
}

/// Reconstructs the seven passes and assembles the image from them, row
/// by row: each row is put together in a scratch row and appended, so the
/// image is written once, in order, and never zero-filled first.
fn deinterlace(
    geometry: &Geometry,
    data: &mut [u8],
    row_bytes: usize,
    native_bytes: usize,
    stride: usize,
) -> Result<Vec<u8>, DecodeError> {
    let passes = adam7::passes(geometry.width_px, geometry.height_px);
    let mut pass_ranges = [(0, 0); adam7::PASS_COUNT];
    let mut offset = 0;
    for (pass, range) in passes.iter().zip(pass_ranges.iter_mut()) {
        if pass.width_px == 0 {
            continue;
        }
        let pass_geometry = Geometry {
            width_px: pass.width_px,
            height_px: pass.height_px,
            interlaced: false,
            ..*geometry
        };
        let pass_bytes = pass_geometry.filtered_bytes()?;
        // Each pass is reconstructed in place, at the start of its bytes.
        let pass_data = &mut data[offset..offset + pass_bytes];
        let pass_row_bytes = pass_geometry.row_bytes()?;
        let mut rows = RowUnfilter::new(pass_row_bytes, pass.height_px as usize, stride);
        rows.advance(pass_data, true);
        rows.finish()?;
        *range = (offset, offset + pass_row_bytes * pass.height_px as usize);
        offset += pass_bytes;
    }
    assert_eq!(offset, data.len());
    let data = &*data;
    let pass_pixels = pass_ranges.map(|(start, end)| &data[start..end]);
    let height = geometry.height_px as usize;
    assert_eq!(row_bytes * height, native_bytes);
    let mut image = Vec::with_capacity(native_bytes);
    let mut assembler = adam7::RowAssembler::new(
        geometry.width_px,
        geometry.height_px,
        geometry.bits_per_pixel,
        row_bytes,
    );
    for y in 0..height {
        image.extend_from_slice(assembler.row(&pass_pixels, y));
    }
    assert_eq!(image.len(), native_bytes);
    Ok(image)
}

/// Decodes the pixels of one stream and converts them to the output format.
fn decode_converted(
    info: &ImageInfo,
    width_px: u32,
    height_px: u32,
    parts: &[&[u8]],
    options: &DecodeOptions,
    budget: &mut Budget,
) -> Result<Vec<u8>, DecodeError> {
    let header = &info.header;
    let (color_type, bit_depth) = options.output.layout(header);
    let output_bits = u32::from(color_type.channels()) * u32::from(bit_depth.bits());
    let output_bytes = crate::types::row_bytes(output_bits, width_px)
        .and_then(|row| row.checked_mul(height_px as usize))
        .ok_or(DecodeError::LimitExceeded("output bytes"))?;
    Budget::charge(&mut budget.output_bytes, output_bytes, "output bytes")?;
    let geometry = Geometry::of(header, width_px, height_px);
    let native = decode_pixels(&geometry, parts, options, budget)?;
    let converter = Converter::new(header, info.palette.as_deref(), info.transparency.as_ref());
    let row_bytes = geometry.row_bytes()?;
    let pixels = converter.convert(native, width_px, row_bytes, options.output);
    assert_eq!(pixels.len(), output_bytes);
    Ok(pixels)
}

/// Decodes a PNG file with [`DecodeOptions::default`]: native pixels.
///
/// # Errors
///
/// Any [`DecodeError`]: malformed data, a bad CRC, or a default limit.
pub fn decode(png: &[u8]) -> Result<Image, DecodeError> {
    decode_with(png, &DecodeOptions::default())
}

/// Decodes the static image of a PNG file.
///
/// # Errors
///
/// Any [`DecodeError`]: malformed data, a bad CRC, or a limit.
pub fn decode_with(png: &[u8], options: &DecodeOptions) -> Result<Image, DecodeError> {
    let parsed = parse(png, options, false)?;
    let mut budget = Budget::new(&options.limits);
    let header = parsed.info.header;
    let pixels = decode_converted(
        &parsed.info,
        header.width_px,
        header.height_px,
        &parsed.idat,
        options,
        &mut budget,
    )?;
    let (color_type, bit_depth) = options.output.layout(&header);
    Ok(Image {
        info: parsed.info,
        color_type,
        bit_depth,
        pixels,
    })
}

/// Reads the header, palette, transparency and metadata without decoding
/// pixels.
///
/// # Errors
///
/// Any [`DecodeError`] found in the chunk structure.
pub fn read_info(png: &[u8], options: &DecodeOptions) -> Result<ImageInfo, DecodeError> {
    Ok(parse(png, options, false)?.info)
}

/// Decodes every frame of an animated PNG (APNG). The frames are returned
/// as stored, each covering its own region; compositing them onto a
/// canvas (dispose and blend operations) is left to the caller. A file
/// without `acTL` decodes as one frame covering the image.
///
/// # Errors
///
/// Any [`DecodeError`]; frames count toward [`Limits::max_frames`] and
/// the byte limits.
pub fn decode_animation(png: &[u8], options: &DecodeOptions) -> Result<Animation, DecodeError> {
    let parsed = parse(png, options, true)?;
    let mut budget = Budget::new(&options.limits);
    let info = &parsed.info;
    let header = info.header;
    let still = decode_converted(
        info,
        header.width_px,
        header.height_px,
        &parsed.idat,
        options,
        &mut budget,
    )?;
    let mut frames = Vec::with_capacity(parsed.frames.len() + 1);
    let animated = info.animation.is_some();
    let first_control = match (animated, parsed.first_frame) {
        (true, first) => first,
        (false, _) => Some(still_frame_control(&header)),
    };
    let hidden_image = match first_control {
        Some(control) => {
            frames.push(Frame {
                control,
                pixels: still,
            });
            None
        }
        None => Some(still),
    };
    for (control, parts) in &parsed.frames {
        let pixels = decode_converted(
            info,
            control.width_px,
            control.height_px,
            parts,
            options,
            &mut budget,
        )?;
        frames.push(Frame {
            control: *control,
            pixels,
        });
    }
    let (color_type, bit_depth) = options.output.layout(&header);
    Ok(Animation {
        info: parsed.info,
        color_type,
        bit_depth,
        frames,
        hidden_image,
    })
}

/// The frame control of a still image shown as a one-frame animation.
const fn still_frame_control(header: &Header) -> FrameControl {
    FrameControl {
        sequence_number: 0,
        width_px: header.width_px,
        height_px: header.height_px,
        x_offset_px: 0,
        y_offset_px: 0,
        delay_numerator: 0,
        delay_denominator: 0,
        dispose_op: apng::DisposeOp::None,
        blend_op: apng::BlendOp::Source,
    }
}
