//! Composition of animation frames onto full canvases (RFC 9649,
//! "Animation"), with the same keyframe, blending and disposal rules as
//! the reference animation decoder: the canvas starts transparent black,
//! disposal clears to transparent black, and the background colour of
//! the `ANIM` chunk is reported but not painted.

use crate::riff::{Container, FrameRef};

/// Placement of a frame on the canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

impl Rect {
    pub(crate) fn of(frame: &FrameRef<'_>) -> Self {
        Self {
            x: frame.x_px as usize,
            y: frame.y_px as usize,
            w: frame.width_px as usize,
            h: frame.height_px as usize,
        }
    }

    fn is_full(self, canvas_w: usize, canvas_h: usize) -> bool {
        self.w == canvas_w && self.h == canvas_h
    }
}

/// What the compositor remembers of the previous frame.
#[derive(Clone, Copy, Debug)]
struct Previous {
    rect: Rect,
    dispose_to_background: bool,
    was_keyframe: bool,
}

/// Composites frames one at a time onto a single reusable RGBA canvas.
pub(crate) struct Compositor {
    canvas_w: usize,
    canvas_h: usize,
    /// The canvas holding the most recently displayed frame (RGBA).
    /// Before rendering the next frame, the previous frame's disposal is
    /// applied to this buffer in place.
    canvas: Vec<u8>,
    previous: Option<Previous>,
}

impl Compositor {
    pub(crate) fn new(container: &Container<'_>) -> Self {
        Self::from_dimensions(container.canvas_width_px, container.canvas_height_px)
    }

    pub(crate) fn from_dimensions(canvas_width_px: u32, canvas_height_px: u32) -> Self {
        let canvas_w = canvas_width_px as usize;
        let canvas_h = canvas_height_px as usize;
        Self {
            canvas_w,
            canvas_h,
            canvas: vec![0; canvas_w * canvas_h * 4],
            previous: None,
        }
    }

    /// Renders `pixels` (RGBA, the frame's own size) into the reusable canvas
    /// and returns a borrowed slice of the full displayed canvas.
    pub(crate) fn render_borrowed(
        &mut self,
        frame: &FrameRef<'_>,
        frame_has_alpha: bool,
        pixels: &[u8],
    ) -> &[u8] {
        let rect = Rect::of(frame);
        assert_eq!(pixels.len(), rect.w * rect.h * 4);
        assert!(rect.x + rect.w <= self.canvas_w && rect.y + rect.h <= self.canvas_h);
        let cw = self.canvas_w;

        // Apply disposal of the previous frame in place before drawing the new one.
        let disposed_rect = if let Some(prev) = self.previous
            && prev.dispose_to_background
        {
            for row in 0..prev.rect.h {
                let start = ((prev.rect.y + row) * cw + prev.rect.x) * 4;
                self.canvas[start..start + prev.rect.w * 4].fill(0);
            }
            Some(prev.rect)
        } else {
            None
        };

        let keyframe = self.is_keyframe(rect, frame, frame_has_alpha);
        // A keyframe covering the canvas is copied over all of it below.
        if keyframe && !rect.is_full(self.canvas_w, self.canvas_h) {
            self.canvas.fill(0);
        }

        if frame.blend && !keyframe {
            for y in rect.y..rect.y + rect.h {
                let src_row_start = (y - rect.y) * rect.w * 4;
                for x in rect.x..rect.x + rect.w {
                    let src_i = src_row_start + (x - rect.x) * 4;
                    let dst_i = (y * cw + x) * 4;
                    let src = [
                        pixels[src_i],
                        pixels[src_i + 1],
                        pixels[src_i + 2],
                        pixels[src_i + 3],
                    ];
                    let in_disposed = disposed_rect.is_some_and(|d| {
                        (d.x..d.x + d.w).contains(&x) && (d.y..d.y + d.h).contains(&y)
                    });
                    if in_disposed {
                        self.canvas[dst_i..dst_i + 4].copy_from_slice(&src);
                    } else {
                        let dst = [
                            self.canvas[dst_i],
                            self.canvas[dst_i + 1],
                            self.canvas[dst_i + 2],
                            self.canvas[dst_i + 3],
                        ];
                        self.canvas[dst_i..dst_i + 4].copy_from_slice(&blend_pixel(src, dst));
                    }
                }
            }
        } else {
            for row in 0..rect.h {
                let start = ((rect.y + row) * cw + rect.x) * 4;
                self.canvas[start..start + rect.w * 4]
                    .copy_from_slice(&pixels[row * rect.w * 4..(row + 1) * rect.w * 4]);
            }
        }

        self.previous = Some(Previous {
            rect,
            dispose_to_background: frame.dispose_to_background,
            was_keyframe: keyframe,
        });
        &self.canvas
    }

    /// As [`Self::render_borrowed`], but takes the frame's buffer instead
    /// of copying it when the frame replaces the whole canvas; `pixels`
    /// then holds the previous canvas, to be reused.
    pub(crate) fn render_swapping(
        &mut self,
        frame: &FrameRef<'_>,
        frame_has_alpha: bool,
        pixels: &mut Vec<u8>,
    ) -> &[u8] {
        let rect = Rect::of(frame);
        if !rect.is_full(self.canvas_w, self.canvas_h) {
            return self.render_borrowed(frame, frame_has_alpha, pixels);
        }
        let keyframe = self.is_keyframe(rect, frame, frame_has_alpha);
        if frame.blend && !keyframe {
            return self.render_borrowed(frame, frame_has_alpha, pixels);
        }
        // Copied whole, whatever the disposal of the previous frame did.
        assert_eq!(pixels.len(), self.canvas.len());
        core::mem::swap(&mut self.canvas, pixels);
        self.previous = Some(Previous {
            rect,
            dispose_to_background: frame.dispose_to_background,
            was_keyframe: keyframe,
        });
        &self.canvas
    }

    /// Renders `pixels` (RGBA, the frame's own size) and returns an owned copy
    /// of the full canvas to display.
    pub(crate) fn render(
        &mut self,
        frame: &FrameRef<'_>,
        frame_has_alpha: bool,
        pixels: &[u8],
    ) -> Vec<u8> {
        self.render_borrowed(frame, frame_has_alpha, pixels)
            .to_vec()
    }

    fn is_keyframe(&self, rect: Rect, frame: &FrameRef<'_>, has_alpha: bool) -> bool {
        let Some(prev) = self.previous else {
            return true;
        };
        if (!has_alpha || !frame.blend) && rect.is_full(self.canvas_w, self.canvas_h) {
            return true;
        }
        prev.dispose_to_background
            && (prev.rect.is_full(self.canvas_w, self.canvas_h) || prev.was_keyframe)
    }
}

/// Non-premultiplied "source over" in integer arithmetic.
#[inline]
pub(crate) fn blend_pixel(src: [u8; 4], dst: [u8; 4]) -> [u8; 4] {
    let src_a = u32::from(src[3]);
    if src_a == 255 {
        return src;
    }
    if src_a == 0 {
        return dst;
    }
    // dst_a * (1 - src_a / 255), approximated as below.
    let dst_factor_a = (u32::from(dst[3]) * (256 - src_a)) >> 8;
    let blend_a = src_a + dst_factor_a;
    debug_assert!(blend_a > 0 && blend_a <= 255);
    let scale = (1u32 << 24) / blend_a;
    let channel = |s: u8, d: u8| {
        let unscaled = u32::from(s) * src_a + u32::from(d) * dst_factor_a;
        ((u64::from(unscaled) * u64::from(scale)) >> 24) as u8
    };
    [
        channel(src[0], dst[0]),
        channel(src[1], dst[1]),
        channel(src[2], dst[2]),
        blend_a as u8,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::riff::Bitstream;

    /// Taking the frame's buffer gives the same canvases as copying it,
    /// over every mix of full and partial, blended and disposed frames.
    #[test]
    fn swapping_matches_copying() {
        let (cw, ch) = (6u32, 4u32);
        let mut copying = Compositor::from_dimensions(cw, ch);
        let mut swapping = Compositor::from_dimensions(cw, ch);
        let mut seed = 7u32;
        for step in 0..64u32 {
            let full = step % 3 != 1;
            let (w, h) = if full { (cw, ch) } else { (3, 2) };
            let frame = FrameRef {
                x_px: if full { 0 } else { step % 4 },
                y_px: if full { 0 } else { step % 3 },
                width_px: w,
                height_px: h,
                duration_ms: 0,
                blend: step % 2 == 0,
                dispose_to_background: step % 5 == 0,
                alpha: None,
                bitstream: Bitstream::Lossless(&[]),
            };
            let pixels: Vec<u8> = (0..w * h * 4)
                .map(|_| {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    (seed >> 16) as u8
                })
                .collect();
            let has_alpha = step % 7 != 0;
            let expected = copying.render_borrowed(&frame, has_alpha, &pixels).to_vec();
            let mut owned = pixels.clone();
            let actual = swapping.render_swapping(&frame, has_alpha, &mut owned);
            assert_eq!(actual, &expected[..], "step {step}");
        }
    }

    #[test]
    fn blending_extremes() {
        assert_eq!(blend_pixel([1, 2, 3, 255], [9, 9, 9, 255]), [1, 2, 3, 255]);
        assert_eq!(blend_pixel([1, 2, 3, 0], [9, 9, 9, 200]), [9, 9, 9, 200]);
        let half = blend_pixel([200, 0, 0, 128], [0, 0, 200, 255]);
        assert_eq!(half[3], 255);
        assert!((95..=105).contains(&half[0]) && (95..=105).contains(&half[2]));
    }
}
