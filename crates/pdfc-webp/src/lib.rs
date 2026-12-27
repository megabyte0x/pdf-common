//! WebP decoding and encoding, written from scratch with no dependencies.
//!
//! # Scope
//!
//! This crate replaces libwebp (as used through a browser WebAssembly
//! wrapper) for still and animated WebP images. It works from the
//! published specifications: RFC 9649 (the RIFF container and the VP8L
//! lossless format) and RFC 6386 (the VP8 lossy format; WebP uses key
//! frames only).
//!
//! Decoding ([`decode`], [`decode_animation`], [`probe`], [`StreamDecoder`]):
//! * simple lossy (`VP8 `) and lossless (`VP8L`) files, and the extended
//!   format (`VP8X`) with an `ALPH` alpha plane (raw or lossless
//!   compressed, with any of the four prediction filters);
//! * lossless images with every transform (predictor, cross-colour,
//!   subtract-green, colour indexing with pixel packing), the colour
//!   cache and meta prefix codes;
//! * lossy images with segments, all intra modes, both loop filters and
//!   multiple token partitions, converted to RGB with the 9-3-3-1 chroma
//!   upsampling that reference decoders use by default, so outputs match
//!   them pixel for pixel;
//! * animations (`ANIM` / `ANMF`), composed onto full canvases with the
//!   reference compositor's keyframe, blending and disposal rules;
//! * incremental streaming decoding ([`StreamDecoder`]) for stills and
//!   animations with bounded single-frame buffering and borrowed canvases;
//! * output as RGBA8 or RGB8 ([`PixelLayout`]);
//! * frames of 2^19 pixels or more decoded on two threads by default: the
//!   calling thread reads the entropy-coded data while a helper predicts,
//!   filters and converts lossy rows or applies the lossless transforms
//!   ([`DecodeOptions::threads`]; the output is the same on one thread).
//!
//! Encoding:
//! * [`encode_lossless`]: VP8L with subtract-green, predictor (all 14
//!   modes, chosen per block), cross-colour and colour-indexing
//!   transforms, LZ77 with a hash-chain match finder, a colour cache and
//!   length-limited Huffman codes; [`LosslessOptions::effort`] trades
//!   speed for size.
//! * [`encode_lossy`]: VP8 with quality 0..=100 mapped to the quantiser,
//!   per-macroblock choice between 16x16 and 4x4 intra prediction and of
//!   every mode by rate-distortion cost, forward DCT / WHT, token
//!   probabilities adapted to the image, a loop filter level derived from
//!   the quantiser, and an optional lossless `ALPH` alpha plane.
//! * [`encode_animation`]: wraps lossless (`VP8L`) or lossy (`VP8 ` +
//!   optional `ALPH`) frame rectangles into `VP8X`/`ANIM`/`ANMF` with
//!   per-frame position, duration, blend and disposal.
//!
//! Not implemented: cropping or scaling during decode, and writing ICC /
//! Exif / XMP metadata (they are parsed and ignored when decoding).
//!
//! # Examples
//!
//! ```
//! let (width, height) = (64u32, 48u32);
//! let pixels: Vec<u8> = (0..width * height)
//!     .flat_map(|i| [(i % 256) as u8, (i / 64) as u8, 128, 255])
//!     .collect();
//! let webp = pdfc_webp::encode_lossless(
//!     &pixels,
//!     width,
//!     height,
//!     pdfc_webp::PixelLayout::Rgba8,
//!     &pdfc_webp::LosslessOptions::default(),
//! )?;
//! let image = pdfc_webp::decode(&webp, &pdfc_webp::DecodeOptions::default())?;
//! assert_eq!((image.width, image.height), (width, height));
//! assert_eq!(image.pixels, pixels);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Security
//!
//! * `unsafe` code only for the SIMD kernels (NEON on aarch64; SSE2, and
//!   SSSE3 or `lzcnt` builds after a runtime check, on x86-64): loads
//!   and stores through fixed-size arrays, and the calls into the
//!   kernels. Tests compare each kernel with its portable counterpart.
//! * Decoding never panics on malformed input; every defect is reported
//!   as a [`DecodeError`].
//! * Every allocation is bounded by [`Limits`], checked before the
//!   allocation is made: canvas size, frame count and total animation
//!   output. Prefix-code tables of one lossless image are capped at
//!   2^24 entries and 65 536 groups.
//! * All loops are bounded by the image size or by the input length;
//!   nothing recurses on input data (lossless sub-images nest at most two
//!   levels deep, by construction).

#![cfg_attr(test, allow(clippy::panic, clippy::unwrap_used, clippy::expect_used))]

mod alpha;
mod anim;
mod error;
mod limits;
#[cfg(target_arch = "aarch64")]
mod neon;
mod pipeline;
mod riff;
mod stream;
mod vp8;
mod vp8l;
#[cfg(target_arch = "x86_64")]
mod x86;

pub use error::{DecodeError, EncodeError};
pub use limits::Limits;
pub use stream::{StreamDecoder, StreamFrame, StreamHeader};

use riff::{Bitstream, Container, FrameRef};

/// Largest width or height of a VP8 or VP8L bitstream.
pub const DIMENSION_MAX: u32 = 16_384;

/// Byte layout of decoded or source pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PixelLayout {
    /// Red, green, blue, alpha; one byte each.
    #[default]
    Rgba8,
    /// Red, green, blue; one byte each.
    Rgb8,
}

impl PixelLayout {
    /// Bytes per pixel.
    #[must_use]
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Rgba8 => 4,
            Self::Rgb8 => 3,
        }
    }
}

/// Settings for [`decode`] and [`decode_animation`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct DecodeOptions {
    /// Layout of the output pixels. RGB output drops alpha.
    pub layout: PixelLayout,
    /// Resource limits.
    pub limits: Limits,
    /// Threads to decode one frame with. 0 (the default) picks: two
    /// threads, the calling one and one helper, for frames of 2^19 pixels
    /// or more on machines with more than one core, otherwise one. 1 keeps
    /// all work on the calling thread. At most two are used. The output is
    /// the same either way.
    pub threads: usize,
}

/// A decoded image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Layout of [`Image::pixels`].
    pub layout: PixelLayout,
    /// Rows top to bottom, no padding.
    pub pixels: Vec<u8>,
}

/// One displayed frame of an animation: the whole canvas.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnimationFrame {
    /// The canvas after this frame was drawn.
    pub image: Image,
    /// Display time in milliseconds.
    pub duration_ms: u32,
}

/// A decoded animation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Animation {
    /// Canvas width in pixels.
    pub width: u32,
    /// Canvas height in pixels.
    pub height: u32,
    /// Number of loops; 0 means forever.
    pub loop_count: u16,
    /// Background colour hint from the file, as RGBA. Not painted: the
    /// canvas starts, and is disposed to, transparent black.
    pub background_rgba: [u8; 4],
    /// Frames in display order.
    pub frames: Vec<AnimationFrame>,
}

/// How the (first) frame is compressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compression {
    /// VP8 (lossy), possibly with an alpha plane.
    Lossy,
    /// VP8L (lossless).
    Lossless,
}

/// Facts read from the headers, without decoding pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    /// Canvas width in pixels.
    pub width: u32,
    /// Canvas height in pixels.
    pub height: u32,
    /// Whether the image declares an alpha channel.
    pub has_alpha: bool,
    /// Whether the file is an animation.
    pub is_animated: bool,
    /// Number of frames (1 for still images).
    pub frame_count: u32,
    /// Compression of the first frame.
    pub compression: Compression,
}

/// Reads the dimensions and features of a WebP file.
///
/// # Errors
///
/// Returns a [`DecodeError`] when the container is malformed or exceeds
/// the default [`Limits`].
pub fn probe(data: &[u8]) -> Result<Info, DecodeError> {
    let container = riff::parse(data, &Limits::default())?;
    let first = container.frames[0];
    let has_alpha = if container.flags == 0 {
        frame_has_alpha(&first)
    } else {
        container.flags & riff::FLAG_ALPHA != 0
    };
    Ok(Info {
        width: container.canvas_width_px,
        height: container.canvas_height_px,
        has_alpha,
        is_animated: container.anim.is_some(),
        frame_count: container.frames.len() as u32,
        compression: match first.bitstream {
            Bitstream::Lossy(_) => Compression::Lossy,
            Bitstream::Lossless(_) => Compression::Lossless,
        },
    })
}

/// Decodes a still image, or the first frame of an animation.
///
/// # Errors
///
/// Returns a [`DecodeError`] when the data is not a valid WebP file, uses
/// an unsupported feature, or exceeds `options.limits`.
pub fn decode(data: &[u8], options: &DecodeOptions) -> Result<Image, DecodeError> {
    let container = riff::parse(data, &options.limits)?;
    if container.anim.is_some() {
        let mut compositor = anim::Compositor::new(&container);
        let frame = container.frames[0];
        let rgba = decode_frame(&frame, PixelLayout::Rgba8, options)?;
        let canvas = compositor.render(&frame, frame_has_alpha(&frame), &rgba);
        return Ok(canvas_image(&container, canvas, options.layout));
    }
    let frame = container.frames[0];
    let pixels = decode_frame(&frame, options.layout, options)?;
    Ok(Image {
        width: frame.width_px,
        height: frame.height_px,
        layout: options.layout,
        pixels,
    })
}

/// Decodes every frame of an animation, composed onto full canvases. A
/// still image decodes as a one-frame animation.
///
/// # Errors
///
/// As [`decode`]; also [`DecodeError::LimitExceeded`] when the frames
/// together would exceed [`Limits::max_animation_pixels`].
pub fn decode_animation(data: &[u8], options: &DecodeOptions) -> Result<Animation, DecodeError> {
    let container = riff::parse(data, &options.limits)?;
    let canvas_pixels =
        u64::from(container.canvas_width_px) * u64::from(container.canvas_height_px);
    if canvas_pixels.saturating_mul(container.frames.len() as u64)
        > options.limits.max_animation_pixels
    {
        return Err(DecodeError::LimitExceeded("total animation size"));
    }
    let params = container.anim.unwrap_or_default();
    let [b, g, r, a] = params.background_bgra;
    let mut compositor = anim::Compositor::new(&container);
    let mut frames = Vec::with_capacity(container.frames.len());
    for frame in &container.frames {
        let rgba = decode_frame(frame, PixelLayout::Rgba8, options)?;
        let canvas = compositor.render(frame, frame_has_alpha(frame), &rgba);
        frames.push(AnimationFrame {
            image: canvas_image(&container, canvas, options.layout),
            duration_ms: frame.duration_ms,
        });
    }
    Ok(Animation {
        width: container.canvas_width_px,
        height: container.canvas_height_px,
        loop_count: params.loop_count,
        background_rgba: [r, g, b, a],
        frames,
    })
}

fn canvas_image(container: &Container<'_>, rgba: Vec<u8>, layout: PixelLayout) -> Image {
    let pixels = match layout {
        PixelLayout::Rgba8 => rgba,
        PixelLayout::Rgb8 => rgba
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect(),
    };
    Image {
        width: container.canvas_width_px,
        height: container.canvas_height_px,
        layout,
        pixels,
    }
}

/// Whether a frame carries alpha: an `ALPH` chunk for lossy frames, the
/// header's alpha hint for lossless ones.
pub(crate) fn frame_has_alpha(frame: &FrameRef<'_>) -> bool {
    match frame.bitstream {
        Bitstream::Lossy(_) => frame.alpha.is_some(),
        Bitstream::Lossless(d) => vp8l::decode::read_header(d).is_ok_and(|h| h.alpha_is_used),
    }
}

/// Decodes one frame at its own size into `out` (reusing its allocation),
/// with the limits and thread count of `options`.
pub(crate) fn decode_frame_into(
    frame: &FrameRef<'_>,
    layout: PixelLayout,
    options: &DecodeOptions,
    out: &mut Vec<u8>,
) -> Result<(), DecodeError> {
    let (w, h) = (frame.width_px as usize, frame.height_px as usize);
    let limits = &options.limits;
    limits.check_canvas(frame.width_px, frame.height_px)?;
    let threads = pipeline::threads_for_frame(options.threads, w * h);
    let byte_len = w * h * layout.bytes_per_pixel();
    // The decoders append every row; nothing needs zeroing first.
    out.clear();
    out.reserve_exact(byte_len);
    match frame.bitstream {
        Bitstream::Lossless(data) => {
            let sink = match layout {
                PixelLayout::Rgba8 => vp8l::transform::Sink::Rgba(out),
                PixelLayout::Rgb8 => vp8l::transform::Sink::Rgb(out),
            };
            vp8l::decode::decode(data, threads, sink)?;
        }
        Bitstream::Lossy(data) => {
            let alpha_plane = match (frame.alpha, layout) {
                (Some(payload), PixelLayout::Rgba8) => Some(alpha::decode(payload, w, h)),
                _ => None,
            };
            let output = vp8::decode::Output {
                pixels: out,
                bytes_per_px: layout.bytes_per_pixel(),
                alpha: alpha_plane.as_ref().and_then(|a| a.as_deref().ok()),
            };
            // A defect of the image itself is reported before one of its
            // alpha plane.
            vp8::decode::decode_frame(data, limits, threads, output)?;
            if let Some(Err(error)) = alpha_plane {
                return Err(error);
            }
        }
    }
    assert_eq!(out.len(), byte_len, "every row was written");
    Ok(())
}

/// Decodes one frame at its own size.
fn decode_frame(
    frame: &FrameRef<'_>,
    layout: PixelLayout,
    options: &DecodeOptions,
) -> Result<Vec<u8>, DecodeError> {
    let mut out = Vec::new();
    decode_frame_into(frame, layout, options, &mut out)?;
    Ok(out)
}

/// Settings for [`encode_lossless`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LosslessOptions {
    /// 0 (fastest) to 9 (smallest output). Default: 4.
    pub effort: u8,
    /// Keep the RGB values of fully transparent pixels. When `false`
    /// (default) they may be changed to compress better.
    pub exact: bool,
}

impl Default for LosslessOptions {
    fn default() -> Self {
        Self {
            effort: 4,
            exact: false,
        }
    }
}

/// Settings for [`encode_lossy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LossyOptions {
    /// 0 (smallest) to 100 (best quality). Default: 75.
    pub quality: u8,
    /// Encode the alpha channel (RGBA input only) as a lossless `ALPH`
    /// plane. When `false`, alpha is dropped. Default: `true`.
    pub keep_alpha: bool,
}

impl Default for LossyOptions {
    fn default() -> Self {
        Self {
            quality: 75,
            keep_alpha: true,
        }
    }
}

fn check_input(
    pixels: &[u8],
    width: u32,
    height: u32,
    layout: PixelLayout,
) -> Result<(), EncodeError> {
    if width == 0 || height == 0 || width > DIMENSION_MAX || height > DIMENSION_MAX {
        return Err(EncodeError::InvalidDimensions { width, height });
    }
    let expected = width as usize * height as usize * layout.bytes_per_pixel();
    if pixels.len() != expected {
        return Err(EncodeError::BufferSizeMismatch {
            expected,
            actual: pixels.len(),
        });
    }
    Ok(())
}

/// Encodes an image as a lossless WebP file.
///
/// # Errors
///
/// [`EncodeError::InvalidDimensions`] or
/// [`EncodeError::BufferSizeMismatch`] for bad input.
pub fn encode_lossless(
    pixels: &[u8],
    width: u32,
    height: u32,
    layout: PixelLayout,
    options: &LosslessOptions,
) -> Result<Vec<u8>, EncodeError> {
    check_input(pixels, width, height, layout)?;
    let stream = vp8l::encode::encode_image(pixels, width, height, layout, *options);
    let mut chunks = Vec::with_capacity(stream.len() + 8);
    riff::write_chunk(&mut chunks, *b"VP8L", &stream);
    riff::wrap_riff(&chunks).ok_or(EncodeError::TooLarge)
}

/// Encodes an image as a lossy WebP file with sides up to 16,383 pixels.
///
/// # Errors
///
/// [`EncodeError::InvalidDimensions`] or
/// [`EncodeError::BufferSizeMismatch`] for bad input, or [`EncodeError::TooLarge`]
/// if a frame partition or the container cannot represent the output.
pub fn encode_lossy(
    pixels: &[u8],
    width: u32,
    height: u32,
    layout: PixelLayout,
    options: &LossyOptions,
) -> Result<Vec<u8>, EncodeError> {
    check_input(pixels, width, height, layout)?;
    // VP8 stores the actual side lengths in 14 bits. VP8L stores each length minus one.
    if width >= DIMENSION_MAX || height >= DIMENSION_MAX {
        return Err(EncodeError::InvalidDimensions { width, height });
    }
    let quality = options.quality.min(100);
    let frame = vp8::encode::encode_frame(pixels, width, height, layout, quality)
        .ok_or(EncodeError::TooLarge)?;
    let alpha = if layout == PixelLayout::Rgba8 && options.keep_alpha {
        alpha::encode(pixels, width as usize, height as usize)
    } else {
        None
    };
    let mut chunks = Vec::with_capacity(frame.len() + 64);
    match alpha {
        Some(alph) => {
            riff::write_chunk(
                &mut chunks,
                *b"VP8X",
                &riff::vp8x_payload(riff::FLAG_ALPHA, width, height),
            );
            riff::write_chunk(&mut chunks, *b"ALPH", &alph);
            riff::write_chunk(&mut chunks, *b"VP8 ", &frame);
        }
        None => riff::write_chunk(&mut chunks, *b"VP8 ", &frame),
    }
    riff::wrap_riff(&chunks).ok_or(EncodeError::TooLarge)
}

/// Canvas dimensions for [`encode_animation`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnimationCanvas {
    /// Canvas width in pixels (`1..=16_777_216`, bounded by [`Limits::max_width_px`]).
    pub width: u32,
    /// Canvas height in pixels (`1..=16_777_216`, bounded by [`Limits::max_height_px`]).
    pub height: u32,
}

/// How an animation frame is combined with the canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BlendMethod {
    /// Alpha-composite the frame over the canvas (`ANMF` blending bit = 0).
    #[default]
    AlphaBlend,
    /// Overwrite the frame rectangle, alpha included (`ANMF` blending bit = 1).
    Overwrite,
}

/// How an animation frame's rectangle is treated after display.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum DisposeMethod {
    /// Leave the canvas unchanged (`ANMF` disposal bit = 0).
    #[default]
    None,
    /// Clear the frame rectangle to transparent black (`ANMF` disposal bit = 1).
    Background,
}

/// Per-frame compression profile for [`encode_animation`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameEncoding {
    /// Lossless `VP8L` bitstream.
    Lossless(LosslessOptions),
    /// Lossy `VP8 ` bitstream with optional lossless `ALPH` plane.
    Lossy(LossyOptions),
}

impl Default for FrameEncoding {
    fn default() -> Self {
        Self::Lossless(LosslessOptions::default())
    }
}

/// One source frame passed to [`encode_animation`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnimationFrameInput<'a> {
    /// Source pixels of the frame's rectangle, top to bottom, no row padding.
    pub pixels: &'a [u8],
    /// Pixel layout of [`Self::pixels`].
    pub layout: PixelLayout,
    /// Left edge on the canvas in pixels; must be even per RFC 9649.
    pub x: u32,
    /// Top edge on the canvas in pixels; must be even per RFC 9649.
    pub y: u32,
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
    /// Display duration in milliseconds (`0..=16_777_215`, 24-bit unsigned).
    pub duration_ms: u32,
    /// How this frame is combined with the canvas.
    pub blend: BlendMethod,
    /// What happens to this frame's rectangle after display.
    pub dispose: DisposeMethod,
    /// Optional per-frame encoding override; when `None`, uses
    /// [`AnimationOptions::encoding`].
    pub encoding: Option<FrameEncoding>,
}

/// Global settings for [`encode_animation`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AnimationOptions {
    /// Number of loops; `0` means forever. Default: `0`.
    pub loop_count: u16,
    /// Background colour hint stored in `ANIM`, as RGBA (written as BGRA).
    /// Default: `[0, 0, 0, 0]`.
    pub background_rgba: [u8; 4],
    /// Default frame encoding when [`AnimationFrameInput::encoding`] is `None`.
    /// Default: lossless with [`LosslessOptions::default`].
    pub encoding: FrameEncoding,
}

/// Encodes a sequence of frames into an animated WebP (`VP8X` + `ANIM` +
/// `ANMF`) wrapping lossless (`VP8L`) or lossy (`VP8 ` + optional `ALPH`)
/// frame payloads.
///
/// All canvas dimensions, frame rectangles, even-offset requirements,
/// 24-bit field bounds, pixel buffer sizes and `limits` are validated
/// before encoding any frame.
///
/// # Errors
///
/// Returns [`EncodeError`] when dimensions, offsets, durations, buffer
/// sizes, `limits` or RIFF container bounds are violated.
pub fn encode_animation(
    canvas: AnimationCanvas,
    frames: &[AnimationFrameInput<'_>],
    options: &AnimationOptions,
    limits: &Limits,
) -> Result<Vec<u8>, EncodeError> {
    if canvas.width == 0 || canvas.height == 0 {
        return Err(EncodeError::InvalidDimensions {
            width: canvas.width,
            height: canvas.height,
        });
    }
    if canvas.width - 1 > riff::FIELD24_MAX || canvas.height - 1 > riff::FIELD24_MAX {
        return Err(EncodeError::InvalidAnimation(
            "canvas dimension exceeds 24-bit VP8X field",
        ));
    }
    let canvas_pixels = u64::from(canvas.width) * u64::from(canvas.height);
    if canvas_pixels > u64::from(u32::MAX) {
        return Err(EncodeError::InvalidAnimation(
            "canvas area exceeds 2^32 - 1 pixels",
        ));
    }
    if canvas.width > limits.max_width_px || canvas.height > limits.max_height_px {
        return Err(EncodeError::LimitExceeded("image dimension"));
    }
    if canvas_pixels > limits.max_pixels {
        return Err(EncodeError::LimitExceeded("image area"));
    }
    if frames.is_empty() {
        return Err(EncodeError::InvalidAnimation(
            "animation must contain at least one frame",
        ));
    }
    if frames.len() > limits.max_frames as usize {
        return Err(EncodeError::LimitExceeded("too many animation frames"));
    }
    if canvas_pixels.saturating_mul(frames.len() as u64) > limits.max_animation_pixels {
        return Err(EncodeError::LimitExceeded("total animation size"));
    }

    for frame in frames {
        if frame.x % 2 != 0 || frame.y % 2 != 0 {
            return Err(EncodeError::InvalidAnimation(
                "frame x and y offsets must be even",
            ));
        }
        if frame.x / 2 > riff::FIELD24_MAX || frame.y / 2 > riff::FIELD24_MAX {
            return Err(EncodeError::InvalidAnimation(
                "frame offset exceeds 24-bit ANMF field",
            ));
        }
        if frame.duration_ms > riff::FIELD24_MAX {
            return Err(EncodeError::InvalidAnimation(
                "frame duration exceeds 24-bit ANMF field",
            ));
        }
        check_input(frame.pixels, frame.width, frame.height, frame.layout)?;
        let encoding = frame.encoding.unwrap_or(options.encoding);
        if matches!(encoding, FrameEncoding::Lossy(_))
            && (frame.width >= DIMENSION_MAX || frame.height >= DIMENSION_MAX)
        {
            return Err(EncodeError::InvalidDimensions {
                width: frame.width,
                height: frame.height,
            });
        }
        if u64::from(frame.x) + u64::from(frame.width) > u64::from(canvas.width)
            || u64::from(frame.y) + u64::from(frame.height) > u64::from(canvas.height)
        {
            return Err(EncodeError::InvalidAnimation(
                "frame lies outside the canvas",
            ));
        }
    }

    let mut has_alpha = frames[0].x != 0
        || frames[0].y != 0
        || frames[0].width != canvas.width
        || frames[0].height != canvas.height
        || frames
            .iter()
            .any(|f| f.dispose == DisposeMethod::Background);

    // Reserve space for VP8X (18 bytes) and ANIM (14 bytes); patch VP8X flags after encoding frames.
    let mut chunks = Vec::with_capacity(64);
    riff::write_chunk(
        &mut chunks,
        *b"VP8X",
        &riff::vp8x_payload(riff::FLAG_ANIMATION, canvas.width, canvas.height),
    );
    riff::write_chunk(
        &mut chunks,
        *b"ANIM",
        &riff::anim_payload(options.background_rgba, options.loop_count),
    );

    let mut anmf_payload = Vec::new();
    for frame in frames {
        anmf_payload.clear();
        let hdr = riff::anmf_header(
            frame.x,
            frame.y,
            frame.width,
            frame.height,
            frame.duration_ms,
            frame.blend == BlendMethod::AlphaBlend,
            frame.dispose == DisposeMethod::Background,
        );
        anmf_payload.extend_from_slice(&hdr);

        match frame.encoding.unwrap_or(options.encoding) {
            FrameEncoding::Lossless(ll) => {
                let stream = vp8l::encode::encode_image(
                    frame.pixels,
                    frame.width,
                    frame.height,
                    frame.layout,
                    ll,
                );
                if vp8l::decode::read_header(&stream).is_ok_and(|h| h.alpha_is_used) {
                    has_alpha = true;
                }
                riff::try_write_chunk(&mut anmf_payload, *b"VP8L", &stream)
                    .ok_or(EncodeError::TooLarge)?;
            }
            FrameEncoding::Lossy(ly) => {
                let quality = ly.quality.min(100);
                let vp8 = vp8::encode::encode_frame(
                    frame.pixels,
                    frame.width,
                    frame.height,
                    frame.layout,
                    quality,
                )
                .ok_or(EncodeError::TooLarge)?;
                if frame.layout == PixelLayout::Rgba8
                    && ly.keep_alpha
                    && let Some(alph) =
                        alpha::encode(frame.pixels, frame.width as usize, frame.height as usize)
                {
                    has_alpha = true;
                    riff::try_write_chunk(&mut anmf_payload, *b"ALPH", &alph)
                        .ok_or(EncodeError::TooLarge)?;
                }
                riff::try_write_chunk(&mut anmf_payload, *b"VP8 ", &vp8)
                    .ok_or(EncodeError::TooLarge)?;
            }
        }

        riff::try_write_chunk(&mut chunks, *b"ANMF", &anmf_payload).ok_or(EncodeError::TooLarge)?;
    }

    if has_alpha {
        chunks[8] |= riff::FLAG_ALPHA;
    }
    riff::wrap_riff(&chunks).ok_or(EncodeError::TooLarge)
}

#[test]
fn vp8_rejects_a_side_that_would_wrap_to_zero() {
    let pixels = vec![0; DIMENSION_MAX as usize * 3];
    for (width, height) in [(DIMENSION_MAX, 1), (1, DIMENSION_MAX)] {
        assert!(matches!(
            encode_lossy(
                &pixels,
                width,
                height,
                PixelLayout::Rgb8,
                &LossyOptions::default()
            ),
            Err(EncodeError::InvalidDimensions { .. })
        ));
    }
}
