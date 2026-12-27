//! Animated PNG control chunks (`acTL`, `fcTL`) and frame compositing,
//! from the APNG specification that the PNG Third Edition incorporates
//! (clause 11.3.6).

use crate::chunk::{self, be_u16, be_u32};
use crate::convert::Converter;
use crate::types::{BitDepth, ColorType, DIMENSION_MAX_PX, Header, row_bytes};
use crate::{DecodeError, ImageInfo, Limits};

/// Animation control (`acTL`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AnimationControl {
    /// Number of frames the file declares.
    pub frame_count: u32,
    /// Times to play the animation; 0 means forever.
    pub play_count: u32,
}

/// How a frame's region is treated after the frame is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DisposeOp {
    /// Leave the canvas as it is.
    None,
    /// Clear the region to transparent black.
    Background,
    /// Restore the region to what it was before the frame.
    Previous,
}

impl DisposeOp {
    /// The `fcTL` byte value for this disposal operation.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Background => 1,
            Self::Previous => 2,
        }
    }
}

/// How a frame is combined with the canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlendOp {
    /// Replace the region, alpha included.
    Source,
    /// Alpha-composite the frame over the region.
    Over,
}

impl BlendOp {
    /// The `fcTL` byte value for this blend operation.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::Source => 0,
            Self::Over => 1,
        }
    }
}

/// Frame control (`fcTL`): where and how long one frame is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FrameControl {
    /// Position in the shared `fcTL`/`fdAT` sequence.
    pub sequence_number: u32,
    /// Frame width in pixels.
    pub width_px: u32,
    /// Frame height in pixels.
    pub height_px: u32,
    /// Left edge of the frame on the canvas.
    pub x_offset_px: u32,
    /// Top edge of the frame on the canvas.
    pub y_offset_px: u32,
    /// Delay numerator, in seconds once divided by the denominator.
    pub delay_numerator: u16,
    /// Delay denominator; 0 means 100 (hundredths of a second).
    pub delay_denominator: u16,
    /// What happens to the region after the frame.
    pub dispose_op: DisposeOp,
    /// How the frame is drawn onto the canvas.
    pub blend_op: BlendOp,
}

impl FrameControl {
    /// Effective delay denominator: `100` when [`Self::delay_denominator`]
    /// is `0`, per the APNG specification.
    #[must_use]
    pub const fn effective_delay_denominator(&self) -> u16 {
        if self.delay_denominator == 0 {
            100
        } else {
            self.delay_denominator
        }
    }

    /// Frame delay in milliseconds, rounded to the nearest millisecond,
    /// treating a zero denominator as `100`.
    #[must_use]
    pub const fn delay_ms(&self) -> u32 {
        let den = self.effective_delay_denominator() as u64;
        let num = self.delay_numerator as u64;
        ((num * 1000 + den / 2) / den) as u32
    }
}

/// One decoded animation frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// Placement and timing.
    pub control: FrameControl,
    /// Pixels of the frame's region, in the decode's output format.
    pub pixels: Vec<u8>,
}

/// One composited displayed frame yielded by [`Animation::visit_rgba8_frames`],
/// borrowing the full RGBA8 canvas before disposal runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba8Frame<'a> {
    /// Zero-based index of this frame in the animation.
    pub index: usize,
    /// Canvas width in pixels.
    pub width_px: u32,
    /// Canvas height in pixels.
    pub height_px: u32,
    /// Delay numerator in seconds (once divided by `delay_denominator`).
    pub delay_numerator: u16,
    /// Effective delay denominator (`0` normalised to `100`).
    pub delay_denominator: u16,
    /// Original frame control metadata.
    pub control: FrameControl,
    /// Full-canvas RGBA8 pixels, top to bottom (`width_px * height_px * 4` bytes).
    pub pixels: &'a [u8],
}

impl Rgba8Frame<'_> {
    /// Frame delay in milliseconds, rounded to the nearest millisecond.
    #[must_use]
    pub const fn delay_ms(&self) -> u32 {
        self.control.delay_ms()
    }
}

/// A decoded animated PNG.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Animation {
    /// Header, palette, transparency and metadata of the file.
    pub info: ImageInfo,
    /// Colour type of every frame's pixels.
    pub color_type: ColorType,
    /// Bit depth of every frame's pixels.
    pub bit_depth: BitDepth,
    /// The frames in display order. When the static image is part of the
    /// animation it is the first frame.
    pub frames: Vec<Frame>,
    /// The static image, when it is not part of the animation (shown only
    /// by decoders without APNG support).
    pub hidden_image: Option<Vec<u8>>,
}

impl Animation {
    /// Composites every frame onto a full-canvas RGBA8 buffer in display
    /// order and passes each displayed canvas to `visitor` before applying
    /// the frame's [`DisposeOp`].
    ///
    /// Frames may be stored in RGBA8 or in any other format produced by
    /// [`crate::decode_animation`]; non-RGBA8 frames are expanded to RGBA8
    /// row by row using `self.info`'s palette and transparency.
    ///
    /// * The canvas starts fully transparent (`[0, 0, 0, 0]`).
    /// * [`BlendOp::Source`] overwrites the frame rectangle; [`BlendOp::Over`]
    ///   alpha-composites using Porter-Duff Source-Over.
    /// * [`DisposeOp::Previous`] saves and restores only the frame's rectangle
    ///   (and on frame 0 acts as [`DisposeOp::Background`], per the APNG
    ///   specification).
    /// * All dimensions, frame rectangles, pixel buffer lengths and `limits`
    ///   (canvas dimensions, pixel count, frame count and cumulative output
    ///   bytes) are validated before allocating or visiting frame 0.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeError`] if the canvas header, colour/bit-depth
    /// combination, frame rectangle, or frame pixel buffer length is invalid,
    /// or if `limits` would be exceeded.
    pub fn visit_rgba8_frames<F>(&self, mut visitor: F, limits: &Limits) -> Result<(), DecodeError>
    where
        F: FnMut(Rgba8Frame<'_>),
    {
        let canvas_w = self.info.header.width_px;
        let canvas_h = self.info.header.height_px;
        if canvas_w == 0
            || canvas_h == 0
            || canvas_w > DIMENSION_MAX_PX
            || canvas_h > DIMENSION_MAX_PX
        {
            return Err(DecodeError::InvalidHeader("dimensions out of range"));
        }
        if !self.color_type.allows(self.bit_depth) {
            return Err(DecodeError::InvalidHeader(
                "bit depth not allowed for colour type",
            ));
        }
        if canvas_w > limits.max_width_px || canvas_h > limits.max_height_px {
            return Err(DecodeError::LimitExceeded("image dimensions"));
        }
        if u64::from(canvas_w) * u64::from(canvas_h) > limits.max_pixels {
            return Err(DecodeError::LimitExceeded("image pixels"));
        }
        if self.frames.len() > limits.max_frames as usize {
            return Err(DecodeError::LimitExceeded("animation frames"));
        }
        let canvas_bytes = (canvas_w as usize)
            .checked_mul(canvas_h as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or(DecodeError::LimitExceeded("output bytes"))?;
        let cumulative_output_bytes = canvas_bytes
            .checked_mul(self.frames.len())
            .ok_or(DecodeError::LimitExceeded("output bytes"))?;
        if cumulative_output_bytes > limits.max_output_bytes {
            return Err(DecodeError::LimitExceeded("output bytes"));
        }

        let frame_bpp = u32::from(self.color_type.channels()) * u32::from(self.bit_depth.bits());
        let mut max_frame_width_px = 0u32;
        for frame in &self.frames {
            let fc = frame.control;
            if fc.width_px == 0
                || fc.height_px == 0
                || fc.width_px > DIMENSION_MAX_PX
                || fc.height_px > DIMENSION_MAX_PX
                || u64::from(fc.x_offset_px) + u64::from(fc.width_px) > u64::from(canvas_w)
                || u64::from(fc.y_offset_px) + u64::from(fc.height_px) > u64::from(canvas_h)
            {
                return Err(invalid("frame region outside the canvas"));
            }
            let row =
                row_bytes(frame_bpp, fc.width_px).ok_or(DecodeError::LimitExceeded("row size"))?;
            let expected_bytes = row
                .checked_mul(fc.height_px as usize)
                .ok_or(DecodeError::LimitExceeded("image size"))?;
            if frame.pixels.len() != expected_bytes {
                return Err(DecodeError::ImageDataSize {
                    expected_bytes,
                    actual_bytes: frame.pixels.len(),
                });
            }
            max_frame_width_px = max_frame_width_px.max(fc.width_px);
        }

        if self.frames.is_empty() {
            return Ok(());
        }

        let is_rgba8 = self.color_type == ColorType::Rgba && self.bit_depth == BitDepth::Eight;
        let converter = if is_rgba8 {
            None
        } else {
            let frame_header = Header {
                width_px: canvas_w,
                height_px: canvas_h,
                bit_depth: self.bit_depth,
                color_type: self.color_type,
                interlaced: false,
            };
            // tRNS values belong to the file's original colour type and bit depth;
            // if decode_animation converted to Rgb8/Gray8, transparency was already dropped.
            let native_format = self.color_type == self.info.header.color_type
                && self.bit_depth == self.info.header.bit_depth;
            let transparency = native_format
                .then_some(self.info.transparency.as_ref())
                .flatten();
            Some(Converter::new(
                &frame_header,
                self.info.palette.as_deref(),
                transparency,
            ))
        };

        let mut canvas = vec![0u8; canvas_bytes];
        let mut previous_rect: Vec<u8> = Vec::new();
        let mut rgba_row = if is_rgba8 {
            Vec::new()
        } else {
            vec![[0u8; 4]; max_frame_width_px as usize]
        };
        let canvas_stride = canvas_w as usize * 4;

        for (index, frame) in self.frames.iter().enumerate() {
            let fc = frame.control;
            let fx = fc.x_offset_px as usize;
            let fy = fc.y_offset_px as usize;
            let fw = fc.width_px as usize;
            let fh = fc.height_px as usize;
            let rect_row_bytes = fw * 4;

            // Per APNG spec, DisposeOp::Previous on frame 0 acts as Background.
            let effective_dispose = if index == 0 && fc.dispose_op == DisposeOp::Previous {
                DisposeOp::Background
            } else {
                fc.dispose_op
            };

            if effective_dispose == DisposeOp::Previous {
                let rect_bytes = rect_row_bytes * fh;
                previous_rect.clear();
                previous_rect.reserve(rect_bytes.saturating_sub(previous_rect.capacity()));
                for y in 0..fh {
                    let start = (fy + y) * canvas_stride + fx * 4;
                    previous_rect.extend_from_slice(&canvas[start..start + rect_row_bytes]);
                }
                debug_assert_eq!(previous_rect.len(), rect_bytes);
            }

            if let Some(conv) = &converter {
                let src_row_bytes = row_bytes(frame_bpp, fc.width_px).unwrap_or(0);
                let row_rgba = &mut rgba_row[..fw];
                for y in 0..fh {
                    let src_row = &frame.pixels[y * src_row_bytes..(y + 1) * src_row_bytes];
                    conv.row_to_rgba(src_row, row_rgba);
                    let dst_start = (fy + y) * canvas_stride + fx * 4;
                    let dst_row = &mut canvas[dst_start..dst_start + rect_row_bytes];
                    match fc.blend_op {
                        BlendOp::Source => {
                            for (dst_px, &src_px) in dst_row
                                .as_chunks_mut::<4>()
                                .0
                                .iter_mut()
                                .zip(row_rgba.iter())
                            {
                                *dst_px = src_px;
                            }
                        }
                        BlendOp::Over => {
                            for (dst_px, &src_px) in dst_row
                                .as_chunks_mut::<4>()
                                .0
                                .iter_mut()
                                .zip(row_rgba.iter())
                            {
                                *dst_px = blend_over_pixel(src_px, *dst_px);
                            }
                        }
                    }
                }
            } else {
                for y in 0..fh {
                    let src_row = &frame.pixels[y * rect_row_bytes..(y + 1) * rect_row_bytes];
                    let dst_start = (fy + y) * canvas_stride + fx * 4;
                    let dst_row = &mut canvas[dst_start..dst_start + rect_row_bytes];
                    match fc.blend_op {
                        BlendOp::Source => dst_row.copy_from_slice(src_row),
                        BlendOp::Over => {
                            for (dst_px, &src_px) in dst_row
                                .as_chunks_mut::<4>()
                                .0
                                .iter_mut()
                                .zip(src_row.as_chunks::<4>().0.iter())
                            {
                                *dst_px = blend_over_pixel(src_px, *dst_px);
                            }
                        }
                    }
                }
            }

            visitor(Rgba8Frame {
                index,
                width_px: canvas_w,
                height_px: canvas_h,
                delay_numerator: fc.delay_numerator,
                delay_denominator: fc.effective_delay_denominator(),
                control: fc,
                pixels: &canvas,
            });

            match effective_dispose {
                DisposeOp::None => {}
                DisposeOp::Background => {
                    for y in 0..fh {
                        let start = (fy + y) * canvas_stride + fx * 4;
                        canvas[start..start + rect_row_bytes].fill(0);
                    }
                }
                DisposeOp::Previous => {
                    for y in 0..fh {
                        let dst_start = (fy + y) * canvas_stride + fx * 4;
                        let src_start = y * rect_row_bytes;
                        canvas[dst_start..dst_start + rect_row_bytes]
                            .copy_from_slice(&previous_rect[src_start..src_start + rect_row_bytes]);
                    }
                }
            }
        }
        Ok(())
    }
}

/// Non-premultiplied Porter-Duff Source-Over in exact rounded integer
/// arithmetic, matching PNG Third Edition alpha compositing.
#[inline]
pub(crate) fn blend_over_pixel(src: [u8; 4], dst: [u8; 4]) -> [u8; 4] {
    let sa = u32::from(src[3]);
    if sa == 255 {
        return src;
    }
    if sa == 0 {
        return dst;
    }
    let da = u32::from(dst[3]);
    if da == 0 {
        return src;
    }
    let src_weight = sa * 255;
    let dst_weight = da * (255 - sa);
    let out_a_scaled = src_weight + dst_weight;
    debug_assert!(out_a_scaled > 0 && out_a_scaled <= 255 * 255);
    let out_a = (out_a_scaled + 127) / 255;
    let blend = |s: u8, d: u8| -> u8 {
        let num = u32::from(s) * src_weight + u32::from(d) * dst_weight;
        ((num + out_a_scaled / 2) / out_a_scaled) as u8
    };
    [
        blend(src[0], dst[0]),
        blend(src[1], dst[1]),
        blend(src[2], dst[2]),
        out_a as u8,
    ]
}

/// Serialises an `acTL` chunk payload (8 bytes).
pub(crate) fn encode_actl(control: AnimationControl) -> [u8; 8] {
    let mut out = [0u8; 8];
    out[0..4].copy_from_slice(&control.frame_count.to_be_bytes());
    out[4..8].copy_from_slice(&control.play_count.to_be_bytes());
    out
}

/// Serialises an `fcTL` chunk payload (26 bytes) with the given sequence number.
pub(crate) fn encode_fctl(control: &FrameControl, sequence_number: u32) -> [u8; 26] {
    let mut out = [0u8; 26];
    out[0..4].copy_from_slice(&sequence_number.to_be_bytes());
    out[4..8].copy_from_slice(&control.width_px.to_be_bytes());
    out[8..12].copy_from_slice(&control.height_px.to_be_bytes());
    out[12..16].copy_from_slice(&control.x_offset_px.to_be_bytes());
    out[16..20].copy_from_slice(&control.y_offset_px.to_be_bytes());
    out[20..22].copy_from_slice(&control.delay_numerator.to_be_bytes());
    out[22..24].copy_from_slice(&control.delay_denominator.to_be_bytes());
    out[24] = control.dispose_op.code();
    out[25] = control.blend_op.code();
    out
}

pub(crate) fn parse_actl(data: &[u8]) -> Option<AnimationControl> {
    if data.len() != 8 {
        return None;
    }
    let frame_count = be_u32(data, 0)?;
    if frame_count == 0 {
        return None;
    }
    Some(AnimationControl {
        frame_count,
        play_count: be_u32(data, 4)?,
    })
}

const fn invalid(reason: &'static str) -> DecodeError {
    DecodeError::InvalidChunk {
        chunk: chunk::FCTL,
        reason,
    }
}

/// Parses and checks an `fcTL` chunk against the canvas size.
pub(crate) fn parse_fctl(
    data: &[u8],
    canvas_width_px: u32,
    canvas_height_px: u32,
) -> Result<FrameControl, DecodeError> {
    if data.len() != 26 {
        return Err(invalid("length is not 26"));
    }
    let word = |offset| be_u32(data, offset).unwrap_or(u32::MAX);
    let half = |offset| be_u16(data, offset).unwrap_or(0);
    let dispose_op = match data[24] {
        0 => DisposeOp::None,
        1 => DisposeOp::Background,
        2 => DisposeOp::Previous,
        _ => return Err(invalid("unknown dispose operation")),
    };
    let blend_op = match data[25] {
        0 => BlendOp::Source,
        1 => BlendOp::Over,
        _ => return Err(invalid("unknown blend operation")),
    };
    let control = FrameControl {
        sequence_number: word(0),
        width_px: word(4),
        height_px: word(8),
        x_offset_px: word(12),
        y_offset_px: word(16),
        delay_numerator: half(20),
        delay_denominator: half(22),
        dispose_op,
        blend_op,
    };
    let fits = |offset: u32, size: u32, canvas: u32| {
        size > 0
            && size <= DIMENSION_MAX_PX
            && u64::from(offset) + u64::from(size) <= u64::from(canvas)
    };
    if !fits(control.x_offset_px, control.width_px, canvas_width_px)
        || !fits(control.y_offset_px, control.height_px, canvas_height_px)
    {
        return Err(invalid("frame region outside the canvas"));
    }
    Ok(control)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn fctl(w: u32, h: u32, x: u32, y: u32, dispose: u8, blend: u8) -> Vec<u8> {
        let mut data = Vec::new();
        for v in [0, w, h, x, y] {
            data.extend_from_slice(&v.to_be_bytes());
        }
        data.extend_from_slice(&[0, 1, 0, 10, dispose, blend]);
        data
    }

    #[test]
    fn frame_controls_are_checked() {
        let good = parse_fctl(&fctl(4, 4, 6, 6, 2, 1), 10, 10).expect("valid");
        assert_eq!(good.dispose_op, DisposeOp::Previous);
        assert_eq!(good.blend_op, BlendOp::Over);
        assert_eq!((good.delay_numerator, good.delay_denominator), (1, 10));
        assert!(parse_fctl(&fctl(5, 4, 6, 6, 0, 0), 10, 10).is_err());
        assert!(parse_fctl(&fctl(0, 4, 0, 0, 0, 0), 10, 10).is_err());
        assert!(parse_fctl(&fctl(4, 4, u32::MAX, 0, 0, 0), 10, 10).is_err());
        assert!(parse_fctl(&fctl(4, 4, 0, 0, 3, 0), 10, 10).is_err());
        assert!(parse_fctl(&fctl(4, 4, 0, 0, 0, 2), 10, 10).is_err());
        assert!(parse_fctl(&[0; 25], 10, 10).is_err());
        assert_eq!(parse_actl(&[0, 0, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(
            parse_actl(&[0, 0, 0, 2, 0, 0, 0, 0]),
            Some(AnimationControl {
                frame_count: 2,
                play_count: 0
            })
        );
    }
}
