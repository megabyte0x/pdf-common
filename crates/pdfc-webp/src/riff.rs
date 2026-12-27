//! The RIFF container of RFC 9649 section 2: chunk parsing and writing.
//!
//! Parsing produces a [`Container`]: the canvas size, the animation
//! parameters and a list of [`FrameRef`]s that borrow the compressed
//! bitstreams. Nothing is decoded here.

use crate::error::DecodeError;
use crate::limits::Limits;

/// Largest frame offset or size a 24-bit field can express.
pub(crate) const FIELD24_MAX: u32 = (1 << 24) - 1;
/// Size of a chunk header: `FourCC` plus 32-bit length.
pub(crate) const CHUNK_HEADER_BYTES: usize = 8;
/// Size of the RIFF header: `RIFF`, length, `WEBP`.
pub(crate) const RIFF_HEADER_BYTES: usize = 12;
/// Payload size of the `VP8X` chunk.
pub(crate) const VP8X_PAYLOAD_BYTES: usize = 10;
/// Payload size of the `ANIM` chunk.
pub(crate) const ANIM_PAYLOAD_BYTES: usize = 6;
/// Header size of an `ANMF` payload before its sub-chunks.
pub(crate) const ANMF_HEADER_BYTES: usize = 16;

/// VP8X feature flag: the file has an alpha channel somewhere.
pub(crate) const FLAG_ALPHA: u8 = 0x10;
/// VP8X feature flag: the file is animated.
pub(crate) const FLAG_ANIMATION: u8 = 0x02;

/// A compressed frame bitstream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Bitstream<'a> {
    /// A `VP8 ` chunk payload (lossy).
    Lossy(&'a [u8]),
    /// A `VP8L` chunk payload (lossless).
    Lossless(&'a [u8]),
}

/// One frame of a still or animated image, still compressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FrameRef<'a> {
    /// Left edge on the canvas, in pixels.
    pub x_px: u32,
    /// Top edge on the canvas, in pixels.
    pub y_px: u32,
    /// Frame width in pixels (from `ANMF`, or the canvas for stills).
    pub width_px: u32,
    /// Frame height in pixels.
    pub height_px: u32,
    /// Display duration in milliseconds (0 for stills).
    pub duration_ms: u32,
    /// Alpha-blend onto the previous canvas (otherwise overwrite).
    pub blend: bool,
    /// Clear the frame rectangle after display.
    pub dispose_to_background: bool,
    /// The `ALPH` payload of a lossy frame, if any.
    pub alpha: Option<&'a [u8]>,
    /// The image bitstream.
    pub bitstream: Bitstream<'a>,
}

/// Global animation parameters from the `ANIM` chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) struct AnimParams {
    /// Background colour as stored: blue, green, red, alpha.
    pub background_bgra: [u8; 4],
    /// Loop count; 0 means forever.
    pub loop_count: u16,
}

/// A parsed WebP file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Container<'a> {
    /// Canvas width in pixels.
    pub canvas_width_px: u32,
    /// Canvas height in pixels.
    pub canvas_height_px: u32,
    /// `VP8X` flags (0 for the simple formats).
    pub flags: u8,
    /// Present for animated files.
    pub anim: Option<AnimParams>,
    /// Frames in display order (exactly one for still images).
    pub frames: Vec<FrameRef<'a>>,
    /// `ICCP` payload.
    pub icc_profile: Option<&'a [u8]>,
    /// `EXIF` payload.
    pub exif: Option<&'a [u8]>,
    /// `XMP ` payload.
    pub xmp: Option<&'a [u8]>,
}

/// One chunk: its `FourCC` and payload (padding excluded).
#[derive(Clone, Copy, Debug)]
struct Chunk<'a> {
    fourcc: [u8; 4],
    payload: &'a [u8],
}

pub(crate) fn read_u24(b: &[u8]) -> u32 {
    debug_assert!(b.len() >= 3);
    u32::from(b[0]) | u32::from(b[1]) << 8 | u32::from(b[2]) << 16
}

pub(crate) fn read_u32(b: &[u8]) -> u32 {
    debug_assert!(b.len() >= 4);
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

/// Iterates over the chunks of `data`, returning each payload.
struct ChunkReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ChunkReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    /// The next chunk, `Ok(None)` at the end. A chunk whose payload runs
    /// past the end of the data is an error.
    fn next_chunk(&mut self) -> Result<Option<Chunk<'a>>, DecodeError> {
        let rest = &self.data[self.pos..];
        if rest.is_empty() {
            return Ok(None);
        }
        if rest.len() < CHUNK_HEADER_BYTES {
            return Err(DecodeError::Truncated);
        }
        let fourcc = [rest[0], rest[1], rest[2], rest[3]];
        let size_bytes = read_u32(&rest[4..8]) as usize;
        let body = &rest[CHUNK_HEADER_BYTES..];
        if size_bytes > body.len() {
            return Err(DecodeError::Truncated);
        }
        let padded = size_bytes + (size_bytes & 1);
        self.pos += CHUNK_HEADER_BYTES + padded.min(body.len());
        debug_assert!(self.pos <= self.data.len());
        Ok(Some(Chunk {
            fourcc,
            payload: &body[..size_bytes],
        }))
    }
}

/// Splits off the RIFF header and returns the chunk area.
fn riff_body(data: &[u8]) -> Result<&[u8], DecodeError> {
    if data.len() < RIFF_HEADER_BYTES {
        return if b"RIFF".starts_with(&data[..data.len().min(4)]) {
            Err(DecodeError::Truncated)
        } else {
            Err(DecodeError::NotWebp)
        };
    }
    if &data[0..4] != b"RIFF" || &data[8..12] != b"WEBP" {
        return Err(DecodeError::NotWebp);
    }
    let riff_size = read_u32(&data[4..8]) as usize;
    if riff_size < RIFF_HEADER_BYTES - 4 + CHUNK_HEADER_BYTES {
        return Err(DecodeError::Malformed("RIFF size too small"));
    }
    let end = riff_size.checked_add(8).ok_or(DecodeError::Truncated)?;
    if end > data.len() {
        return Err(DecodeError::Truncated);
    }
    // Bytes after the RIFF chunk are ignored, as other readers do.
    Ok(&data[RIFF_HEADER_BYTES..end])
}

/// Parses the container of a WebP file.
pub(crate) fn parse<'a>(data: &'a [u8], limits: &Limits) -> Result<Container<'a>, DecodeError> {
    let body = riff_body(data)?;
    let mut reader = ChunkReader::new(body);
    let first = reader.next_chunk()?.ok_or(DecodeError::Truncated)?;
    match &first.fourcc {
        b"VP8 " | b"VP8L" => parse_simple(first, limits),
        b"VP8X" => parse_extended(first.payload, &mut reader, limits),
        _ => Err(DecodeError::Malformed(
            "first chunk is not VP8, VP8L or VP8X",
        )),
    }
}

fn parse_simple<'a>(chunk: Chunk<'a>, limits: &Limits) -> Result<Container<'a>, DecodeError> {
    let bitstream = if &chunk.fourcc == b"VP8 " {
        Bitstream::Lossy(chunk.payload)
    } else {
        Bitstream::Lossless(chunk.payload)
    };
    let (width_px, height_px) = bitstream_dimensions(bitstream)?;
    limits.check_canvas(width_px, height_px)?;
    Ok(Container {
        canvas_width_px: width_px,
        canvas_height_px: height_px,
        flags: 0,
        anim: None,
        frames: vec![FrameRef {
            x_px: 0,
            y_px: 0,
            width_px,
            height_px,
            duration_ms: 0,
            blend: false,
            dispose_to_background: false,
            alpha: None,
            bitstream,
        }],
        icc_profile: None,
        exif: None,
        xmp: None,
    })
}

/// Reads the width and height stored in a VP8 or VP8L bitstream header.
pub(crate) fn bitstream_dimensions(bitstream: Bitstream<'_>) -> Result<(u32, u32), DecodeError> {
    match bitstream {
        Bitstream::Lossy(d) => {
            if d.len() < 10 {
                return Err(DecodeError::Truncated);
            }
            if d[3..6] != [0x9d, 0x01, 0x2a] {
                return Err(DecodeError::Malformed("bad VP8 start code"));
            }
            let w = u32::from(u16::from_le_bytes([d[6], d[7]]) & 0x3fff);
            let h = u32::from(u16::from_le_bytes([d[8], d[9]]) & 0x3fff);
            if w == 0 || h == 0 {
                return Err(DecodeError::Malformed("VP8 frame has zero size"));
            }
            Ok((w, h))
        }
        Bitstream::Lossless(d) => {
            if d.len() < 5 {
                return Err(DecodeError::Truncated);
            }
            if d[0] != 0x2f {
                return Err(DecodeError::Malformed("bad VP8L signature"));
            }
            let bits = read_u32(&d[1..5]);
            Ok(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
        }
    }
}

/// Chunks gathered while scanning an extended file.
#[derive(Default)]
struct ExtendedParts<'a> {
    anim: Option<AnimParams>,
    alpha: Option<&'a [u8]>,
    still: Option<Bitstream<'a>>,
    frames: Vec<FrameRef<'a>>,
    icc_profile: Option<&'a [u8]>,
    exif: Option<&'a [u8]>,
    xmp: Option<&'a [u8]>,
}

fn parse_extended<'a>(
    vp8x: &'a [u8],
    reader: &mut ChunkReader<'a>,
    limits: &Limits,
) -> Result<Container<'a>, DecodeError> {
    if vp8x.len() < VP8X_PAYLOAD_BYTES {
        return Err(DecodeError::Malformed("VP8X chunk too short"));
    }
    let flags = vp8x[0];
    let canvas_width_px = read_u24(&vp8x[4..7]) + 1;
    let canvas_height_px = read_u24(&vp8x[7..10]) + 1;
    if u64::from(canvas_width_px) * u64::from(canvas_height_px) > u64::from(u32::MAX) {
        return Err(DecodeError::Malformed("canvas larger than 2^32 - 1 pixels"));
    }
    limits.check_canvas(canvas_width_px, canvas_height_px)?;
    let animated = flags & FLAG_ANIMATION != 0;
    let mut parts = ExtendedParts::default();
    while let Some(chunk) = reader.next_chunk()? {
        collect_chunk(
            chunk,
            animated,
            &mut parts,
            (canvas_width_px, canvas_height_px),
            limits,
        )?;
    }
    let frames = if animated {
        if parts.anim.is_none() {
            return Err(DecodeError::Malformed("animated file without ANIM chunk"));
        }
        if parts.frames.is_empty() {
            return Err(DecodeError::Malformed("animated file without frames"));
        }
        parts.frames
    } else {
        let bitstream = parts
            .still
            .ok_or(DecodeError::Malformed("extended file without image data"))?;
        let (w, h) = bitstream_dimensions(bitstream)?;
        if (w, h) != (canvas_width_px, canvas_height_px) {
            return Err(DecodeError::Malformed(
                "image size differs from canvas size",
            ));
        }
        vec![FrameRef {
            x_px: 0,
            y_px: 0,
            width_px: w,
            height_px: h,
            duration_ms: 0,
            blend: false,
            dispose_to_background: false,
            alpha: parts.alpha,
            bitstream,
        }]
    };
    Ok(Container {
        canvas_width_px,
        canvas_height_px,
        flags,
        anim: if animated { parts.anim } else { None },
        frames,
        icc_profile: parts.icc_profile,
        exif: parts.exif,
        xmp: parts.xmp,
    })
}

fn collect_chunk<'a>(
    chunk: Chunk<'a>,
    animated: bool,
    parts: &mut ExtendedParts<'a>,
    canvas: (u32, u32),
    limits: &Limits,
) -> Result<(), DecodeError> {
    match &chunk.fourcc {
        b"ICCP" => parts.icc_profile = parts.icc_profile.or(Some(chunk.payload)),
        b"EXIF" => parts.exif = parts.exif.or(Some(chunk.payload)),
        b"XMP " => parts.xmp = parts.xmp.or(Some(chunk.payload)),
        b"ANIM" if animated => {
            let p = chunk.payload;
            if p.len() < ANIM_PAYLOAD_BYTES {
                return Err(DecodeError::Malformed("ANIM chunk too short"));
            }
            parts.anim = Some(AnimParams {
                background_bgra: [p[0], p[1], p[2], p[3]],
                loop_count: u16::from_le_bytes([p[4], p[5]]),
            });
        }
        b"ANMF" if animated => {
            if parts.frames.len() >= limits.max_frames as usize {
                return Err(DecodeError::LimitExceeded("too many animation frames"));
            }
            parts.frames.push(parse_anmf(chunk.payload, canvas)?);
        }
        b"ALPH" if !animated && parts.still.is_none() => {
            parts.alpha = parts.alpha.or(Some(chunk.payload));
        }
        b"VP8 " if !animated && parts.still.is_none() => {
            parts.still = Some(Bitstream::Lossy(chunk.payload));
        }
        b"VP8L" if !animated && parts.still.is_none() => {
            parts.alpha = None;
            parts.still = Some(Bitstream::Lossless(chunk.payload));
        }
        // Unknown and out-of-place chunks are skipped.
        _ => {}
    }
    Ok(())
}

/// Decoded header of an `ANMF` chunk (first 16 bytes), validated against the canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AnmfHeader {
    pub x_px: u32,
    pub y_px: u32,
    pub width_px: u32,
    pub height_px: u32,
    pub duration_ms: u32,
    pub blend: bool,
    pub dispose_to_background: bool,
}

pub(crate) fn parse_anmf_header(
    header: &[u8],
    canvas: (u32, u32),
) -> Result<AnmfHeader, DecodeError> {
    if header.len() < ANMF_HEADER_BYTES {
        return Err(DecodeError::Malformed("ANMF chunk too short"));
    }
    let x_px = read_u24(&header[0..3]) * 2;
    let y_px = read_u24(&header[3..6]) * 2;
    let width_px = read_u24(&header[6..9]) + 1;
    let height_px = read_u24(&header[9..12]) + 1;
    let duration_ms = read_u24(&header[12..15]);
    let bits = header[15];
    debug_assert!(width_px <= FIELD24_MAX + 1 && height_px <= FIELD24_MAX + 1);
    if u64::from(x_px) + u64::from(width_px) > u64::from(canvas.0)
        || u64::from(y_px) + u64::from(height_px) > u64::from(canvas.1)
    {
        return Err(DecodeError::Malformed("frame lies outside the canvas"));
    }
    Ok(AnmfHeader {
        x_px,
        y_px,
        width_px,
        height_px,
        duration_ms,
        blend: bits & 0x02 == 0,
        dispose_to_background: bits & 0x01 != 0,
    })
}

pub(crate) fn parse_anmf(payload: &[u8], canvas: (u32, u32)) -> Result<FrameRef<'_>, DecodeError> {
    let hdr = parse_anmf_header(payload, canvas)?;
    let mut reader = ChunkReader::new(&payload[ANMF_HEADER_BYTES..]);
    let mut alpha = None;
    let mut bitstream = None;
    while let Some(chunk) = reader.next_chunk()? {
        match &chunk.fourcc {
            b"ALPH" if bitstream.is_none() => alpha = alpha.or(Some(chunk.payload)),
            b"VP8 " if bitstream.is_none() => bitstream = Some(Bitstream::Lossy(chunk.payload)),
            b"VP8L" if bitstream.is_none() => {
                alpha = None;
                bitstream = Some(Bitstream::Lossless(chunk.payload));
            }
            _ => {}
        }
    }
    let bitstream = bitstream.ok_or(DecodeError::Malformed("ANMF without image data"))?;
    let (w, h) = bitstream_dimensions(bitstream)?;
    if (w, h) != (hdr.width_px, hdr.height_px) {
        return Err(DecodeError::Malformed(
            "frame bitstream size differs from ANMF size",
        ));
    }
    Ok(FrameRef {
        x_px: hdr.x_px,
        y_px: hdr.y_px,
        width_px: hdr.width_px,
        height_px: hdr.height_px,
        duration_ms: hdr.duration_ms,
        blend: hdr.blend,
        dispose_to_background: hdr.dispose_to_background,
        alpha,
        bitstream,
    })
}

// ---------------------------------------------------------------------------
// Writing
// ---------------------------------------------------------------------------

/// Appends one chunk (header, payload and padding byte) to `out`.
pub(crate) fn write_chunk(out: &mut Vec<u8>, fourcc: [u8; 4], payload: &[u8]) {
    let size = u32::try_from(payload.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&fourcc);
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        out.push(0);
    }
}

/// Wraps chunk data (already serialised) in a `RIFF....WEBP` header.
/// Returns `None` when the file would exceed the 32-bit RIFF size.
pub(crate) fn wrap_riff(chunks: &[u8]) -> Option<Vec<u8>> {
    let size = u32::try_from(chunks.len().checked_add(4)?).ok()?;
    let mut out = Vec::with_capacity(chunks.len() + RIFF_HEADER_BYTES);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(b"WEBP");
    out.extend_from_slice(chunks);
    Some(out)
}

/// Serialises a `VP8X` chunk payload.
pub(crate) fn vp8x_payload(flags: u8, width_px: u32, height_px: u32) -> [u8; VP8X_PAYLOAD_BYTES] {
    assert!(width_px >= 1 && width_px - 1 <= FIELD24_MAX);
    assert!(height_px >= 1 && height_px - 1 <= FIELD24_MAX);
    let w = (width_px - 1).to_le_bytes();
    let h = (height_px - 1).to_le_bytes();
    [flags, 0, 0, 0, w[0], w[1], w[2], h[0], h[1], h[2]]
}

/// Serialises an `ANIM` chunk payload (background as BGRA + little-endian loop count).
pub(crate) fn anim_payload(background_rgba: [u8; 4], loop_count: u16) -> [u8; ANIM_PAYLOAD_BYTES] {
    let [r, g, b, a] = background_rgba;
    let loops = loop_count.to_le_bytes();
    [b, g, r, a, loops[0], loops[1]]
}

/// Serialises the 16-byte `ANMF` header before its frame sub-chunks.
pub(crate) fn anmf_header(
    x_px: u32,
    y_px: u32,
    width_px: u32,
    height_px: u32,
    duration_ms: u32,
    blend: bool,
    dispose_to_background: bool,
) -> [u8; ANMF_HEADER_BYTES] {
    debug_assert!(x_px.is_multiple_of(2) && x_px / 2 <= FIELD24_MAX);
    debug_assert!(y_px.is_multiple_of(2) && y_px / 2 <= FIELD24_MAX);
    debug_assert!(width_px >= 1 && width_px - 1 <= FIELD24_MAX);
    debug_assert!(height_px >= 1 && height_px - 1 <= FIELD24_MAX);
    debug_assert!(duration_ms <= FIELD24_MAX);
    let x = (x_px / 2).to_le_bytes();
    let y = (y_px / 2).to_le_bytes();
    let w = (width_px - 1).to_le_bytes();
    let h = (height_px - 1).to_le_bytes();
    let d = duration_ms.to_le_bytes();
    // RFC 9649: bit 1 = 0 means alpha-blend, bit 1 = 1 means overwrite;
    // bit 0 = 1 means dispose to background.
    let flags = (u8::from(!blend) << 1) | u8::from(dispose_to_background);
    [
        x[0], x[1], x[2], y[0], y[1], y[2], w[0], w[1], w[2], h[0], h[1], h[2], d[0], d[1], d[2],
        flags,
    ]
}

/// Appends one chunk, failing if `payload` does not fit in a 32-bit RIFF size.
pub(crate) fn try_write_chunk(out: &mut Vec<u8>, fourcc: [u8; 4], payload: &[u8]) -> Option<()> {
    let size = u32::try_from(payload.len()).ok()?;
    let padded = payload.len().checked_add(payload.len() & 1)?;
    let _ = out
        .len()
        .checked_add(CHUNK_HEADER_BYTES)?
        .checked_add(padded)?;
    out.extend_from_slice(&fourcc);
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        out.push(0);
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut body = Vec::new();
        for (fourcc, payload) in chunks {
            write_chunk(&mut body, **fourcc, payload);
        }
        wrap_riff(&body).unwrap_or_default()
    }

    #[test]
    fn rejects_non_webp() {
        let limits = Limits::default();
        assert_eq!(parse(b"", &limits), Err(DecodeError::Truncated));
        assert_eq!(parse(b"GIF89a", &limits), Err(DecodeError::NotWebp));
        assert_eq!(
            parse(b"RIFF\x04\0\0\0WEBQ", &limits),
            Err(DecodeError::NotWebp)
        );
    }

    #[test]
    fn reads_lossless_dimensions() {
        // 3x2 image header: width-1 = 2, height-1 = 1.
        let bits: u32 = 2 | (1 << 14);
        let mut payload = vec![0x2f];
        payload.extend_from_slice(&bits.to_le_bytes());
        let data = file(&[(b"VP8L", &payload)]);
        let c = parse(&data, &Limits::default()).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((c.canvas_width_px, c.canvas_height_px), (3, 2));
        assert_eq!(c.frames.len(), 1);
    }

    #[test]
    fn truncated_chunk_is_reported() {
        let mut data = file(&[(b"VP8L", &[0x2f, 0, 0, 0, 0, 1, 2, 3])]);
        data.truncate(data.len() - 3);
        // The RIFF size now overstates the data.
        assert_eq!(
            parse(&data, &Limits::default()),
            Err(DecodeError::Truncated)
        );
    }

    #[test]
    fn frame_outside_canvas_is_rejected() {
        let vp8x = vp8x_payload(FLAG_ANIMATION, 4, 4);
        let mut anmf = vec![0u8; 16];
        anmf[0] = 1; // x = 2
        anmf[6] = 3; // width = 4
        let data = file(&[(b"VP8X", &vp8x), (b"ANIM", &[0; 6]), (b"ANMF", &anmf)]);
        assert_eq!(
            parse(&data, &Limits::default()),
            Err(DecodeError::Malformed("frame lies outside the canvas"))
        );
    }
}
