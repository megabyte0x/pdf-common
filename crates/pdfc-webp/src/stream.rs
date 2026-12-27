//! Incremental RIFF/WebP streaming decoder for still images and animations.
//!
//! [`StreamDecoder`] parses padded RIFF chunks as bytes arrive, buffering at
//! most one bounded encoded frame (plus an optional `ALPH` chunk for an
//! extended lossy still), reusable decode scratch and a single reusable
//! canvas. Unknown and metadata chunks are skipped without buffering.

use crate::anim::Compositor;
use crate::error::DecodeError;
use crate::riff::{
    ANIM_PAYLOAD_BYTES, ANMF_HEADER_BYTES, AnimParams, Bitstream, CHUNK_HEADER_BYTES,
    FLAG_ANIMATION, FrameRef, RIFF_HEADER_BYTES, VP8X_PAYLOAD_BYTES, bitstream_dimensions,
    parse_anmf, parse_anmf_header, read_u24, read_u32,
};
use crate::{DecodeOptions, PixelLayout, decode_frame_into, frame_has_alpha};

/// Base overhead slack added to pixel-derived encoded frame buffer caps.
const DEFAULT_FRAME_SLACK_BYTES: u64 = 65_536;
/// Hard ceiling for the default single-frame encoded buffer cap (256 MiB).
const DEFAULT_FRAME_CEILING_BYTES: u64 = 256 << 20;

/// A single displayed frame emitted by [`StreamDecoder::push`], borrowing
/// the decoder's reusable canvas buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamFrame<'a> {
    /// Zero-based frame index (`0` for a still image).
    pub index: u32,
    /// Canvas width in pixels.
    pub width: u32,
    /// Canvas height in pixels.
    pub height: u32,
    /// Pixel layout of [`Self::pixels`].
    pub layout: PixelLayout,
    /// Display duration in milliseconds (`0` for a still image).
    pub duration_ms: u32,
    /// Full-canvas pixels in [`Self::layout`], rows top to bottom, no padding.
    pub pixels: &'a [u8],
}

/// Container-level metadata parsed by [`StreamDecoder`] as headers arrive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamHeader {
    /// Canvas width in pixels.
    pub width: u32,
    /// Canvas height in pixels.
    pub height: u32,
    /// Whether the file is an animation (`VP8X` with animation flag).
    pub is_animated: bool,
    /// Loop count from `ANIM` (`0` for stills or infinite looping).
    pub loop_count: u16,
    /// Background colour hint from `ANIM`, as RGBA (`[0, 0, 0, 0]` for stills).
    pub background_rgba: [u8; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FixedKind {
    Vp8x,
    Anim,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PadAction {
    FinalizeFrame([u8; 4]),
    FinalizeAnmf,
}

enum ContainerMode {
    Unknown,
    SimpleDone,
    ExtendedStill {
        canvas_w: u32,
        canvas_h: u32,
        decoded: bool,
        alpha_buf: Option<Vec<u8>>,
    },
    ExtendedAnimation {
        canvas_w: u32,
        canvas_h: u32,
        anim: Option<AnimParams>,
        compositor: Option<Compositor>,
    },
}

enum ParseState {
    RiffHeader {
        buf: [u8; RIFF_HEADER_BYTES],
        len: usize,
    },
    ChunkHeader {
        buf: [u8; CHUNK_HEADER_BYTES],
        len: usize,
    },
    Skip {
        remaining: u64,
    },
    FixedHeaderChunk {
        kind: FixedKind,
        buf: [u8; VP8X_PAYLOAD_BYTES],
        len: usize,
        keep: usize,
        skip_after: u64,
    },
    BufferFrameChunk {
        fourcc: [u8; 4],
        total_payload: usize,
        pad: bool,
        header_checked: bool,
    },
    AnmfHeader {
        buf: [u8; ANMF_HEADER_BYTES],
        len: usize,
        total_payload: u64,
        pad: bool,
    },
    AnmfBody {
        total_payload: usize,
        pad: bool,
    },
    AwaitPad {
        action: PadAction,
    },
    Done,
    Failed(DecodeError),
}

/// Incremental RIFF/WebP decoder for still images and animations.
///
/// Feed arbitrary byte slices via [`Self::push`] and finalize with
/// [`Self::finish`]. Complete frames are emitted to the visitor as soon as
/// their RIFF chunks (and any odd-length pad byte) arrive.
pub struct StreamDecoder {
    options: DecodeOptions,
    max_frame_bytes_override: Option<usize>,
    state: ParseState,
    mode: ContainerMode,
    riff_remaining: u64,
    header: Option<StreamHeader>,
    frames_emitted: u32,
    chunk_buf: Vec<u8>,
    frame_scratch: Vec<u8>,
    rgb_scratch: Vec<u8>,
}

impl StreamDecoder {
    /// Creates a new incremental WebP decoder enforcing `options`.
    #[must_use]
    pub fn new(options: DecodeOptions) -> Self {
        Self::create(options, None)
    }

    /// Creates a new incremental WebP decoder with an explicit cap on the
    /// encoded bytes buffered for a single frame chunk (`VP8 `, `VP8L`,
    /// `ALPH`, or `ANMF`).
    #[must_use]
    pub fn with_max_frame_bytes(options: DecodeOptions, max_frame_bytes: usize) -> Self {
        Self::create(options, Some(max_frame_bytes))
    }

    fn create(options: DecodeOptions, max_frame_bytes_override: Option<usize>) -> Self {
        Self {
            options,
            max_frame_bytes_override,
            state: ParseState::RiffHeader {
                buf: [0; RIFF_HEADER_BYTES],
                len: 0,
            },
            mode: ContainerMode::Unknown,
            riff_remaining: 0,
            header: None,
            frames_emitted: 0,
            chunk_buf: Vec::new(),
            frame_scratch: Vec::new(),
            rgb_scratch: Vec::new(),
        }
    }

    /// Returns container metadata once parsed from the stream headers.
    #[must_use]
    pub const fn header(&self) -> Option<StreamHeader> {
        self.header
    }

    /// Number of complete frames emitted so far.
    #[must_use]
    pub const fn frames_emitted(&self) -> u32 {
        self.frames_emitted
    }

    /// Feeds the next slice of WebP bytes into the decoder, invoking `visitor`
    /// with each complete displayed frame as soon as its chunk finishes.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeError`] on malformed data, unsupported features, or
    /// exceeded [`Limits`](crate::Limits). After an error, the decoder enters
    /// a failed state and discards buffered state.
    pub fn push<F>(&mut self, mut bytes: &[u8], mut visitor: F) -> Result<(), DecodeError>
    where
        F: FnMut(StreamFrame<'_>),
    {
        if let ParseState::Failed(err) = &self.state {
            return Err(err.clone());
        }
        loop {
            match &mut self.state {
                ParseState::Failed(err) => return Err(err.clone()),
                ParseState::Done => return Ok(()),
                ParseState::RiffHeader { buf, len } => {
                    if bytes.is_empty() {
                        return Ok(());
                    }
                    let take = (RIFF_HEADER_BYTES - *len).min(bytes.len());
                    buf[*len..*len + take].copy_from_slice(&bytes[..take]);
                    *len += take;
                    bytes = &bytes[take..];
                    // Fail fast if the first bytes cannot match "RIFF".
                    let sig_len = (*len).min(4);
                    if !b"RIFF".starts_with(&buf[..sig_len]) {
                        return Err(self.fail(DecodeError::NotWebp));
                    }
                    if *len == RIFF_HEADER_BYTES {
                        let hdr = *buf;
                        if let Err(err) = self.handle_riff_header(hdr) {
                            return Err(self.fail(err));
                        }
                    }
                }
                ParseState::ChunkHeader { buf, len } => {
                    if bytes.is_empty() {
                        return Ok(());
                    }
                    let take = (CHUNK_HEADER_BYTES - *len).min(bytes.len());
                    buf[*len..*len + take].copy_from_slice(&bytes[..take]);
                    *len += take;
                    bytes = &bytes[take..];
                    self.riff_remaining -= take as u64;
                    if *len == CHUNK_HEADER_BYTES {
                        let hdr = *buf;
                        if let Err(err) = self.handle_chunk_header(hdr) {
                            return Err(self.fail(err));
                        }
                    }
                }
                ParseState::Skip { remaining } => {
                    if *remaining == 0 {
                        if let Err(err) = self.advance_to_next_chunk() {
                            return Err(self.fail(err));
                        }
                        continue;
                    }
                    if bytes.is_empty() {
                        return Ok(());
                    }
                    let take = (*remaining).min(bytes.len() as u64) as usize;
                    *remaining -= take as u64;
                    self.riff_remaining -= take as u64;
                    bytes = &bytes[take..];
                    if *remaining == 0
                        && let Err(err) = self.advance_to_next_chunk()
                    {
                        return Err(self.fail(err));
                    }
                }
                ParseState::FixedHeaderChunk {
                    kind,
                    buf,
                    len,
                    keep,
                    skip_after,
                } => {
                    if *len < *keep {
                        if bytes.is_empty() {
                            return Ok(());
                        }
                        let take = (*keep - *len).min(bytes.len());
                        buf[*len..*len + take].copy_from_slice(&bytes[..take]);
                        *len += take;
                        self.riff_remaining -= take as u64;
                        bytes = &bytes[take..];
                    }
                    if *len == *keep {
                        let kind = *kind;
                        let data = *buf;
                        let skip_after = *skip_after;
                        if let Err(err) = self.handle_fixed_header(kind, &data, skip_after) {
                            return Err(self.fail(err));
                        }
                    }
                }
                ParseState::BufferFrameChunk {
                    fourcc,
                    total_payload,
                    pad,
                    header_checked,
                } => {
                    let min_hdr: usize = if *fourcc == *b"VP8 " { 10 } else { 5 };
                    let need = *total_payload - self.chunk_buf.len();
                    if need > 0 {
                        if bytes.is_empty() {
                            return Ok(());
                        }
                        let limit = if *header_checked {
                            need
                        } else {
                            min_hdr.saturating_sub(self.chunk_buf.len()).min(need)
                        };
                        let take = limit.min(bytes.len());
                        self.chunk_buf.extend_from_slice(&bytes[..take]);
                        self.riff_remaining -= take as u64;
                        bytes = &bytes[take..];
                    }
                    let fourcc = *fourcc;
                    let total_payload = *total_payload;
                    let pad = *pad;
                    if !*header_checked && self.chunk_buf.len() >= min_hdr {
                        *header_checked = true;
                        if let Err(err) = self.check_early_bitstream(fourcc, total_payload) {
                            return Err(self.fail(err));
                        }
                    }
                    if self.chunk_buf.len() == total_payload {
                        if pad {
                            self.state = ParseState::AwaitPad {
                                action: PadAction::FinalizeFrame(fourcc),
                            };
                        } else if let Err(err) = self.finalize_frame_chunk(fourcc, &mut visitor) {
                            return Err(self.fail(err));
                        }
                    }
                }
                ParseState::AnmfHeader {
                    buf,
                    len,
                    total_payload,
                    pad,
                } => {
                    if bytes.is_empty() {
                        return Ok(());
                    }
                    let take = (ANMF_HEADER_BYTES - *len).min(bytes.len());
                    buf[*len..*len + take].copy_from_slice(&bytes[..take]);
                    *len += take;
                    self.riff_remaining -= take as u64;
                    bytes = &bytes[take..];
                    if *len == ANMF_HEADER_BYTES {
                        let hdr = *buf;
                        let total_payload = *total_payload;
                        let pad = *pad;
                        if let Err(err) = self.handle_anmf_header(hdr, total_payload, pad) {
                            return Err(self.fail(err));
                        }
                    }
                }
                ParseState::AnmfBody { total_payload, pad } => {
                    let need = *total_payload - self.chunk_buf.len();
                    if need > 0 {
                        if bytes.is_empty() {
                            return Ok(());
                        }
                        let take = need.min(bytes.len());
                        self.chunk_buf.extend_from_slice(&bytes[..take]);
                        self.riff_remaining -= take as u64;
                        bytes = &bytes[take..];
                    }
                    let total_payload = *total_payload;
                    let pad = *pad;
                    if self.chunk_buf.len() == total_payload {
                        if pad {
                            self.state = ParseState::AwaitPad {
                                action: PadAction::FinalizeAnmf,
                            };
                        } else if let Err(err) = self.finalize_anmf(&mut visitor) {
                            return Err(self.fail(err));
                        }
                    }
                }
                ParseState::AwaitPad { action } => {
                    if bytes.is_empty() {
                        return Ok(());
                    }
                    let action = *action;
                    bytes = &bytes[1..];
                    self.riff_remaining -= 1;
                    let res = match action {
                        PadAction::FinalizeFrame(fourcc) => {
                            self.finalize_frame_chunk(fourcc, &mut visitor)
                        }
                        PadAction::FinalizeAnmf => self.finalize_anmf(&mut visitor),
                    };
                    if let Err(err) = res {
                        return Err(self.fail(err));
                    }
                }
            }
        }
    }

    /// Verifies that the WebP stream reached a complete, valid end.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeError::Truncated`] on premature EOF, or
    /// [`DecodeError::Malformed`] if required container chunks are missing.
    pub fn finish(self) -> Result<(), DecodeError> {
        match self.state {
            ParseState::Failed(err) => Err(err),
            ParseState::Done => match self.mode {
                ContainerMode::SimpleDone | ContainerMode::ExtendedStill { decoded: true, .. } => {
                    Ok(())
                }
                ContainerMode::ExtendedStill { decoded: false, .. } => {
                    Err(DecodeError::Malformed("extended file without image data"))
                }
                ContainerMode::ExtendedAnimation { anim: None, .. } => {
                    Err(DecodeError::Malformed("animated file without ANIM chunk"))
                }
                ContainerMode::ExtendedAnimation { anim: Some(_), .. } => {
                    if self.frames_emitted == 0 {
                        Err(DecodeError::Malformed("animated file without frames"))
                    } else {
                        Ok(())
                    }
                }
                ContainerMode::Unknown => Err(DecodeError::Truncated),
            },
            _ => Err(DecodeError::Truncated),
        }
    }

    fn fail(&mut self, err: DecodeError) -> DecodeError {
        self.chunk_buf.clear();
        self.frame_scratch.clear();
        self.rgb_scratch.clear();
        if let ContainerMode::ExtendedStill { alpha_buf, .. } = &mut self.mode {
            *alpha_buf = None;
        }
        self.state = ParseState::Failed(err.clone());
        err
    }

    fn effective_frame_cap(&self, pixels: u64) -> usize {
        if let Some(cap) = self.max_frame_bytes_override {
            return cap;
        }
        pixels
            .saturating_mul(8)
            .saturating_add(DEFAULT_FRAME_SLACK_BYTES)
            .min(DEFAULT_FRAME_CEILING_BYTES) as usize
    }

    fn effective_alpha_cap(&self, pixels: u64) -> usize {
        if let Some(cap) = self.max_frame_bytes_override {
            return cap;
        }
        pixels
            .saturating_mul(4)
            .saturating_add(DEFAULT_FRAME_SLACK_BYTES)
            .min(DEFAULT_FRAME_CEILING_BYTES) as usize
    }

    fn handle_riff_header(&mut self, hdr: [u8; RIFF_HEADER_BYTES]) -> Result<(), DecodeError> {
        if &hdr[0..4] != b"RIFF" || &hdr[8..12] != b"WEBP" {
            return Err(DecodeError::NotWebp);
        }
        let riff_size = u64::from(read_u32(&hdr[4..8]));
        if riff_size < (RIFF_HEADER_BYTES - 4 + CHUNK_HEADER_BYTES) as u64 {
            return Err(DecodeError::Malformed("RIFF size too small"));
        }
        self.riff_remaining = riff_size - 4;
        self.state = ParseState::ChunkHeader {
            buf: [0; CHUNK_HEADER_BYTES],
            len: 0,
        };
        Ok(())
    }

    fn advance_to_next_chunk(&mut self) -> Result<(), DecodeError> {
        if self.riff_remaining == 0 {
            self.state = ParseState::Done;
            return Ok(());
        }
        if matches!(self.mode, ContainerMode::SimpleDone) {
            self.state = ParseState::Skip {
                remaining: self.riff_remaining,
            };
            return Ok(());
        }
        if self.riff_remaining < CHUNK_HEADER_BYTES as u64 {
            return Err(DecodeError::Truncated);
        }
        self.state = ParseState::ChunkHeader {
            buf: [0; CHUNK_HEADER_BYTES],
            len: 0,
        };
        Ok(())
    }

    fn handle_chunk_header(&mut self, hdr: [u8; CHUNK_HEADER_BYTES]) -> Result<(), DecodeError> {
        let fourcc = [hdr[0], hdr[1], hdr[2], hdr[3]];
        let chunk_size = u64::from(read_u32(&hdr[4..8]));
        if chunk_size > self.riff_remaining {
            return Err(DecodeError::Truncated);
        }
        let pad = (chunk_size & 1) == 1 && self.riff_remaining > chunk_size;

        match &mut self.mode {
            ContainerMode::Unknown => match &fourcc {
                b"VP8 " | b"VP8L" => {
                    let cap = self.effective_frame_cap(self.options.limits.max_pixels);
                    if chunk_size > cap as u64 {
                        return Err(DecodeError::LimitExceeded("encoded frame buffer"));
                    }
                    self.chunk_buf.clear();
                    self.state = ParseState::BufferFrameChunk {
                        fourcc,
                        total_payload: chunk_size as usize,
                        pad,
                        header_checked: false,
                    };
                    Ok(())
                }
                b"VP8X" => {
                    if chunk_size < VP8X_PAYLOAD_BYTES as u64 {
                        return Err(DecodeError::Malformed("VP8X chunk too short"));
                    }
                    self.state = ParseState::FixedHeaderChunk {
                        kind: FixedKind::Vp8x,
                        buf: [0; VP8X_PAYLOAD_BYTES],
                        len: 0,
                        keep: VP8X_PAYLOAD_BYTES,
                        skip_after: chunk_size - VP8X_PAYLOAD_BYTES as u64 + u64::from(pad),
                    };
                    Ok(())
                }
                _ => Err(DecodeError::Malformed(
                    "first chunk is not VP8, VP8L or VP8X",
                )),
            },
            ContainerMode::SimpleDone => {
                self.state = ParseState::Skip {
                    remaining: chunk_size + u64::from(pad),
                };
                Ok(())
            }
            ContainerMode::ExtendedStill {
                canvas_w,
                canvas_h,
                decoded,
                alpha_buf,
            } => {
                let pixels = u64::from(*canvas_w) * u64::from(*canvas_h);
                if *decoded {
                    self.state = ParseState::Skip {
                        remaining: chunk_size + u64::from(pad),
                    };
                    return Ok(());
                }
                match &fourcc {
                    b"ALPH" if alpha_buf.is_none() => {
                        let cap = self.effective_alpha_cap(pixels);
                        if chunk_size > cap as u64 {
                            return Err(DecodeError::LimitExceeded("encoded frame buffer"));
                        }
                        self.chunk_buf.clear();
                        self.state = ParseState::BufferFrameChunk {
                            fourcc,
                            total_payload: chunk_size as usize,
                            pad,
                            header_checked: true,
                        };
                        Ok(())
                    }
                    b"VP8 " | b"VP8L" => {
                        if fourcc == *b"VP8L" {
                            *alpha_buf = None;
                        }
                        let cap = self.effective_frame_cap(pixels);
                        if chunk_size > cap as u64 {
                            return Err(DecodeError::LimitExceeded("encoded frame buffer"));
                        }
                        self.chunk_buf.clear();
                        self.state = ParseState::BufferFrameChunk {
                            fourcc,
                            total_payload: chunk_size as usize,
                            pad,
                            header_checked: false,
                        };
                        Ok(())
                    }
                    _ => {
                        self.state = ParseState::Skip {
                            remaining: chunk_size + u64::from(pad),
                        };
                        Ok(())
                    }
                }
            }
            ContainerMode::ExtendedAnimation {
                canvas_w,
                canvas_h,
                anim,
                ..
            } => {
                let (cw, ch) = (*canvas_w, *canvas_h);
                let has_anim = anim.is_some();
                match &fourcc {
                    b"ANIM" => {
                        if chunk_size < ANIM_PAYLOAD_BYTES as u64 {
                            return Err(DecodeError::Malformed("ANIM chunk too short"));
                        }
                        self.state = ParseState::FixedHeaderChunk {
                            kind: FixedKind::Anim,
                            buf: [0; VP8X_PAYLOAD_BYTES],
                            len: 0,
                            keep: ANIM_PAYLOAD_BYTES,
                            skip_after: chunk_size - ANIM_PAYLOAD_BYTES as u64 + u64::from(pad),
                        };
                        Ok(())
                    }
                    b"ANMF" => {
                        if !has_anim {
                            return Err(DecodeError::Malformed("animated file without ANIM chunk"));
                        }
                        if self.frames_emitted >= self.options.limits.max_frames {
                            return Err(DecodeError::LimitExceeded("too many animation frames"));
                        }
                        let canvas_pixels = u64::from(cw) * u64::from(ch);
                        if canvas_pixels.saturating_mul(u64::from(self.frames_emitted) + 1)
                            > self.options.limits.max_animation_pixels
                        {
                            return Err(DecodeError::LimitExceeded("total animation size"));
                        }
                        if chunk_size < ANMF_HEADER_BYTES as u64 {
                            return Err(DecodeError::Malformed("ANMF chunk too short"));
                        }
                        self.state = ParseState::AnmfHeader {
                            buf: [0; ANMF_HEADER_BYTES],
                            len: 0,
                            total_payload: chunk_size,
                            pad,
                        };
                        Ok(())
                    }
                    _ => {
                        self.state = ParseState::Skip {
                            remaining: chunk_size + u64::from(pad),
                        };
                        Ok(())
                    }
                }
            }
        }
    }

    fn handle_fixed_header(
        &mut self,
        kind: FixedKind,
        data: &[u8; VP8X_PAYLOAD_BYTES],
        skip_after: u64,
    ) -> Result<(), DecodeError> {
        match kind {
            FixedKind::Vp8x => {
                let flags = data[0];
                let canvas_w = read_u24(&data[4..7]) + 1;
                let canvas_h = read_u24(&data[7..10]) + 1;
                if u64::from(canvas_w) * u64::from(canvas_h) > u64::from(u32::MAX) {
                    return Err(DecodeError::Malformed("canvas larger than 2^32 - 1 pixels"));
                }
                self.options.limits.check_canvas(canvas_w, canvas_h)?;
                let animated = flags & FLAG_ANIMATION != 0;
                if animated {
                    self.mode = ContainerMode::ExtendedAnimation {
                        canvas_w,
                        canvas_h,
                        anim: None,
                        compositor: None,
                    };
                } else {
                    self.header = Some(StreamHeader {
                        width: canvas_w,
                        height: canvas_h,
                        is_animated: false,
                        loop_count: 0,
                        background_rgba: [0; 4],
                    });
                    self.mode = ContainerMode::ExtendedStill {
                        canvas_w,
                        canvas_h,
                        decoded: false,
                        alpha_buf: None,
                    };
                }
            }
            FixedKind::Anim => {
                let params = AnimParams {
                    background_bgra: [data[0], data[1], data[2], data[3]],
                    loop_count: u16::from_le_bytes([data[4], data[5]]),
                };
                if let ContainerMode::ExtendedAnimation {
                    canvas_w,
                    canvas_h,
                    anim,
                    ..
                } = &mut self.mode
                {
                    *anim = Some(params);
                    let [b, g, r, a] = params.background_bgra;
                    self.header = Some(StreamHeader {
                        width: *canvas_w,
                        height: *canvas_h,
                        is_animated: true,
                        loop_count: params.loop_count,
                        background_rgba: [r, g, b, a],
                    });
                }
            }
        }
        if skip_after > 0 {
            self.state = ParseState::Skip {
                remaining: skip_after,
            };
            Ok(())
        } else {
            self.advance_to_next_chunk()
        }
    }

    fn check_early_bitstream(
        &self,
        fourcc: [u8; 4],
        total_payload: usize,
    ) -> Result<(), DecodeError> {
        let bitstream = if fourcc == *b"VP8 " {
            Bitstream::Lossy(&self.chunk_buf)
        } else {
            Bitstream::Lossless(&self.chunk_buf)
        };
        let (w, h) = bitstream_dimensions(bitstream)?;
        self.options.limits.check_canvas(w, h)?;
        if let ContainerMode::ExtendedStill {
            canvas_w, canvas_h, ..
        } = self.mode
            && (w, h) != (canvas_w, canvas_h)
        {
            return Err(DecodeError::Malformed(
                "image size differs from canvas size",
            ));
        }
        let cap = self.effective_frame_cap(u64::from(w) * u64::from(h));
        if total_payload > cap {
            return Err(DecodeError::LimitExceeded("encoded frame buffer"));
        }
        Ok(())
    }

    fn handle_anmf_header(
        &mut self,
        hdr_bytes: [u8; ANMF_HEADER_BYTES],
        total_payload: u64,
        pad: bool,
    ) -> Result<(), DecodeError> {
        let ContainerMode::ExtendedAnimation {
            canvas_w, canvas_h, ..
        } = self.mode
        else {
            return Err(DecodeError::Malformed("unexpected ANMF chunk"));
        };
        let hdr = parse_anmf_header(&hdr_bytes, (canvas_w, canvas_h))?;
        self.options
            .limits
            .check_canvas(hdr.width_px, hdr.height_px)?;
        let cap = self.effective_frame_cap(u64::from(hdr.width_px) * u64::from(hdr.height_px));
        if total_payload > cap as u64 {
            return Err(DecodeError::LimitExceeded("encoded frame buffer"));
        }
        self.chunk_buf.clear();
        self.chunk_buf.extend_from_slice(&hdr_bytes);
        self.state = ParseState::AnmfBody {
            total_payload: total_payload as usize,
            pad,
        };
        Ok(())
    }

    fn finalize_frame_chunk<F>(
        &mut self,
        fourcc: [u8; 4],
        visitor: &mut F,
    ) -> Result<(), DecodeError>
    where
        F: FnMut(StreamFrame<'_>),
    {
        if fourcc == *b"ALPH" {
            let alpha_bytes = core::mem::take(&mut self.chunk_buf);
            if let ContainerMode::ExtendedStill { alpha_buf, .. } = &mut self.mode {
                *alpha_buf = Some(alpha_bytes);
            }
            return self.advance_to_next_chunk();
        }

        let bitstream = if fourcc == *b"VP8 " {
            Bitstream::Lossy(&self.chunk_buf)
        } else {
            Bitstream::Lossless(&self.chunk_buf)
        };
        let (w, h) = bitstream_dimensions(bitstream)?;
        self.options.limits.check_canvas(w, h)?;

        let alpha_owned = match &mut self.mode {
            ContainerMode::Unknown => {
                self.header = Some(StreamHeader {
                    width: w,
                    height: h,
                    is_animated: false,
                    loop_count: 0,
                    background_rgba: [0; 4],
                });
                None
            }
            ContainerMode::ExtendedStill {
                canvas_w,
                canvas_h,
                decoded,
                alpha_buf,
            } => {
                if (w, h) != (*canvas_w, *canvas_h) {
                    return Err(DecodeError::Malformed(
                        "image size differs from canvas size",
                    ));
                }
                *decoded = true;
                alpha_buf.take()
            }
            _ => return Err(DecodeError::Malformed("unexpected still frame chunk")),
        };

        let frame_ref = FrameRef {
            x_px: 0,
            y_px: 0,
            width_px: w,
            height_px: h,
            duration_ms: 0,
            blend: false,
            dispose_to_background: false,
            alpha: alpha_owned.as_deref(),
            bitstream,
        };
        decode_frame_into(
            &frame_ref,
            self.options.layout,
            &self.options,
            &mut self.frame_scratch,
        )?;
        self.chunk_buf.clear();

        let index = self.frames_emitted;
        self.frames_emitted += 1;
        visitor(StreamFrame {
            index,
            width: w,
            height: h,
            layout: self.options.layout,
            duration_ms: 0,
            pixels: &self.frame_scratch,
        });

        if matches!(self.mode, ContainerMode::Unknown) {
            self.mode = ContainerMode::SimpleDone;
        }
        self.advance_to_next_chunk()
    }

    fn finalize_anmf<F>(&mut self, visitor: &mut F) -> Result<(), DecodeError>
    where
        F: FnMut(StreamFrame<'_>),
    {
        let ContainerMode::ExtendedAnimation {
            canvas_w, canvas_h, ..
        } = self.mode
        else {
            return Err(DecodeError::Malformed("unexpected ANMF chunk"));
        };
        let frame_ref = parse_anmf(&self.chunk_buf, (canvas_w, canvas_h))?;
        let has_alpha = frame_has_alpha(&frame_ref);
        decode_frame_into(
            &frame_ref,
            PixelLayout::Rgba8,
            &self.options,
            &mut self.frame_scratch,
        )?;

        let duration_ms = frame_ref.duration_ms;
        let canvas_rgba = match &mut self.mode {
            ContainerMode::ExtendedAnimation { compositor, .. } => {
                let comp = compositor
                    .get_or_insert_with(|| Compositor::from_dimensions(canvas_w, canvas_h));
                comp.render_swapping(&frame_ref, has_alpha, &mut self.frame_scratch)
            }
            _ => return Err(DecodeError::Malformed("unexpected ANMF chunk")),
        };

        let pixels: &[u8] = match self.options.layout {
            PixelLayout::Rgba8 => canvas_rgba,
            PixelLayout::Rgb8 => {
                let rgb_len = (canvas_rgba.len() / 4) * 3;
                self.rgb_scratch.clear();
                self.rgb_scratch
                    .reserve(rgb_len.saturating_sub(self.rgb_scratch.capacity()));
                for px in canvas_rgba.as_chunks::<4>().0 {
                    self.rgb_scratch.extend_from_slice(&[px[0], px[1], px[2]]);
                }
                &self.rgb_scratch
            }
        };

        let index = self.frames_emitted;
        self.frames_emitted += 1;
        visitor(StreamFrame {
            index,
            width: canvas_w,
            height: canvas_h,
            layout: self.options.layout,
            duration_ms,
            pixels,
        });

        self.chunk_buf.clear();
        self.advance_to_next_chunk()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::riff;

    #[test]
    fn empty_and_not_webp_fail_fast() {
        let mut dec = StreamDecoder::new(DecodeOptions::default());
        assert_eq!(dec.push(b"G", |_| {}), Err(DecodeError::NotWebp));
        // Failed state persists.
        assert_eq!(dec.push(b"RIFF", |_| {}), Err(DecodeError::NotWebp));
        assert_eq!(dec.finish(), Err(DecodeError::NotWebp));

        let dec = StreamDecoder::new(DecodeOptions::default());
        assert_eq!(dec.finish(), Err(DecodeError::Truncated));
    }

    #[test]
    fn skips_large_unknown_chunk_without_buffering() {
        // Build a valid VP8X still with a 128 KiB JUNK chunk before VP8L,
        // and enforce a tiny 1 KiB frame buffer cap.
        let mut body = Vec::new();
        riff::write_chunk(&mut body, *b"VP8X", &riff::vp8x_payload(0, 2, 2));
        riff::write_chunk(&mut body, *b"JUNK", &vec![0xab; 128 * 1024]);
        let still = crate::encode_lossless(
            &[255u8; 2 * 2 * 4],
            2,
            2,
            PixelLayout::Rgba8,
            &crate::LosslessOptions::default(),
        )
        .unwrap();
        // Copy the VP8L chunk from `still` (starts at byte 12).
        body.extend_from_slice(&still[12..]);
        let file = riff::wrap_riff(&body).unwrap();

        let mut dec = StreamDecoder::with_max_frame_bytes(DecodeOptions::default(), 1024);
        let mut frames = Vec::new();
        for piece in file.chunks(513) {
            dec.push(piece, |f| frames.push(f.pixels.to_vec())).unwrap();
        }
        dec.finish().unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0], vec![255u8; 2 * 2 * 4]);
    }

    #[test]
    fn early_bitstream_check_runs_before_buffering_large_slice() {
        // Default Limits allow up to 256 MiB before early header check.
        // Build a 1 MiB single slice declaring a 1x1 VP8L (cap = 65,544 B):
        // StreamDecoder must reject after buffering only 5 payload bytes.
        let payload_len = 1024 * 1024u32;
        let mut data = Vec::with_capacity(20 + payload_len as usize);
        data.extend_from_slice(b"RIFF");
        data.extend_from_slice(&(4 + 8 + payload_len).to_le_bytes());
        data.extend_from_slice(b"WEBP");
        data.extend_from_slice(b"VP8L");
        data.extend_from_slice(&payload_len.to_le_bytes());
        data.push(0x2f); // valid VP8L signature
        data.extend_from_slice(&0u32.to_le_bytes()); // 1x1 dimensions
        data.resize(20 + payload_len as usize, 0);

        let mut dec = StreamDecoder::new(DecodeOptions::default());
        assert!(matches!(
            dec.push(&data, |_| {}),
            Err(DecodeError::LimitExceeded("encoded frame buffer"))
        ));
        assert!(
            dec.chunk_buf.capacity() <= 64,
            "buffered {} bytes (cap {}) before early VP8L header check",
            dec.chunk_buf.len(),
            dec.chunk_buf.capacity()
        );

        // Same for a 1 MiB VP8 chunk with invalid magic: rejected after 10 bytes.
        let mut vp8 = Vec::with_capacity(20 + payload_len as usize);
        vp8.extend_from_slice(b"RIFF");
        vp8.extend_from_slice(&(4 + 8 + payload_len).to_le_bytes());
        vp8.extend_from_slice(b"WEBP");
        vp8.extend_from_slice(b"VP8 ");
        vp8.extend_from_slice(&payload_len.to_le_bytes());
        vp8.resize(20 + payload_len as usize, 0);

        let mut dec = StreamDecoder::new(DecodeOptions::default());
        assert!(matches!(
            dec.push(&vp8, |_| {}),
            Err(DecodeError::Malformed(_))
        ));
        assert!(
            dec.chunk_buf.capacity() <= 64,
            "buffered {} bytes (cap {}) before early VP8 header check",
            dec.chunk_buf.len(),
            dec.chunk_buf.capacity()
        );
    }
}
