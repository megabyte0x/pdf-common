//! Grayscale images and pixel rectangles.

use crate::{Limits, OcrError};

/// An axis-aligned rectangle in pixel coordinates: `x0..x1` by `y0..y1`
/// (exclusive ends), with the origin at the top left of the image.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rect {
    /// Left edge, inclusive.
    pub x0: u32,
    /// Top edge, inclusive.
    pub y0: u32,
    /// Right edge, exclusive.
    pub x1: u32,
    /// Bottom edge, exclusive.
    pub y1: u32,
}

impl Rect {
    /// A rectangle from its edges.
    ///
    /// # Panics
    /// When `x1 < x0` or `y1 < y0`.
    #[must_use]
    pub fn new(x0: u32, y0: u32, x1: u32, y1: u32) -> Self {
        assert!(x1 >= x0 && y1 >= y0, "rectangle edges out of order");
        Self { x0, y0, x1, y1 }
    }

    /// Width in pixels.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.x1 - self.x0
    }

    /// Height in pixels.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.y1 - self.y0
    }

    /// Whether the rectangle covers no pixel.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }

    /// The smallest rectangle covering both (an empty side is ignored).
    #[must_use]
    pub fn union(&self, other: &Self) -> Self {
        if self.is_empty() {
            return *other;
        }
        if other.is_empty() {
            return *self;
        }
        Self {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }

    /// Pixels shared by both ranges on the x axis (0 when disjoint).
    #[must_use]
    pub fn overlap_x(&self, other: &Self) -> u32 {
        self.x1.min(other.x1).saturating_sub(self.x0.max(other.x0))
    }

    /// Pixels shared by both ranges on the y axis (0 when disjoint).
    #[must_use]
    pub fn overlap_y(&self, other: &Self) -> u32 {
        self.y1.min(other.y1).saturating_sub(self.y0.max(other.y0))
    }
}

/// An 8-bit grayscale image, row-major with no padding: 0 is black and
/// 255 is white.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrayImage {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl GrayImage {
    /// Wraps `pixels` (`width * height` bytes, row-major).
    ///
    /// # Errors
    /// [`OcrError::Invalid`] when the length does not match, and
    /// [`OcrError::LimitExceeded`] when the image is larger than `limits`.
    pub fn from_luma(
        width: u32,
        height: u32,
        pixels: Vec<u8>,
        limits: &Limits,
    ) -> Result<Self, OcrError> {
        check_dimensions(width, height, limits)?;
        if pixels.len() as u64 != u64::from(width) * u64::from(height) {
            return Err(OcrError::Invalid(
                "pixel buffer length does not match the size",
            ));
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    /// Converts interleaved RGB (3 bytes per pixel) or RGBA (4 bytes per
    /// pixel, composited over white) to grayscale with the Rec. 601 luma
    /// weights.
    ///
    /// # Errors
    /// As [`GrayImage::from_luma`]; also when `channels` is not 3 or 4.
    pub fn from_interleaved(
        width: u32,
        height: u32,
        channels: u32,
        data: &[u8],
        limits: &Limits,
    ) -> Result<Self, OcrError> {
        check_dimensions(width, height, limits)?;
        if channels != 3 && channels != 4 {
            return Err(OcrError::Invalid("colour images have 3 or 4 channels"));
        }
        let pixel_count = u64::from(width) * u64::from(height);
        if data.len() as u64 != pixel_count * u64::from(channels) {
            return Err(OcrError::Invalid(
                "pixel buffer length does not match the size",
            ));
        }
        let pixels = data
            .chunks_exact(channels as usize)
            .map(|px| {
                let luma = luma_601(px[0], px[1], px[2]);
                if channels == 4 {
                    over_white(luma, px[3])
                } else {
                    luma
                }
            })
            .collect();
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    /// A blank image filled with `value`; used to build test pages.
    ///
    /// # Errors
    /// [`OcrError::LimitExceeded`] when the size is over `limits`.
    pub fn filled(width: u32, height: u32, value: u8, limits: &Limits) -> Result<Self, OcrError> {
        check_dimensions(width, height, limits)?;
        let pixels = vec![value; width as usize * height as usize];
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    /// Width in pixels.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The pixels, row-major.
    #[must_use]
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// The pixels, row-major and writable.
    #[must_use]
    pub fn pixels_mut(&mut self) -> &mut [u8] {
        &mut self.pixels
    }

    /// One row of pixels.
    ///
    /// # Panics
    /// When `y >= height`.
    #[must_use]
    pub fn row(&self, y: u32) -> &[u8] {
        assert!(y < self.height);
        let start = y as usize * self.width as usize;
        &self.pixels[start..start + self.width as usize]
    }

    /// The pixel at (`x`, `y`).
    ///
    /// # Panics
    /// When the point is outside the image.
    #[must_use]
    pub fn get(&self, x: u32, y: u32) -> u8 {
        assert!(x < self.width && y < self.height);
        self.pixels[y as usize * self.width as usize + x as usize]
    }

    /// The whole image as a rectangle.
    #[must_use]
    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }

    /// Copies `rect` (clipped to the image) into a new image.
    #[must_use]
    pub fn crop(&self, rect: &Rect) -> Self {
        let x0 = rect.x0.min(self.width);
        let x1 = rect.x1.min(self.width).max(x0);
        let y0 = rect.y0.min(self.height);
        let y1 = rect.y1.min(self.height).max(y0);
        let mut pixels = Vec::with_capacity((x1 - x0) as usize * (y1 - y0) as usize);
        for y in y0..y1 {
            pixels.extend_from_slice(&self.row(y)[x0 as usize..x1 as usize]);
        }
        Self {
            width: x1 - x0,
            height: y1 - y0,
            pixels,
        }
    }

    /// Builds an image from parts already checked by the caller.
    pub(crate) fn from_parts(width: u32, height: u32, pixels: Vec<u8>) -> Self {
        assert_eq!(pixels.len(), width as usize * height as usize);
        Self {
            width,
            height,
            pixels,
        }
    }
}

/// Rejects empty images and images over the limits.
pub(crate) fn check_dimensions(width: u32, height: u32, limits: &Limits) -> Result<(), OcrError> {
    if width == 0 || height == 0 {
        return Err(OcrError::Invalid("image has no pixels"));
    }
    OcrError::check_limit(
        "image width",
        u64::from(width),
        u64::from(limits.image_side_max),
    )?;
    OcrError::check_limit(
        "image height",
        u64::from(height),
        u64::from(limits.image_side_max),
    )?;
    let pixels = u64::from(width) * u64::from(height);
    OcrError::check_limit("image pixel count", pixels, limits.image_pixels_max)
}

/// Rec. 601 luma of an sRGB triple, rounded.
pub(crate) fn luma_601(r: u8, g: u8, b: u8) -> u8 {
    let sum = 299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b);
    ((sum + 500) / 1000) as u8
}

/// A gray value with coverage `alpha` composited over white.
pub(crate) fn over_white(value: u8, alpha: u8) -> u8 {
    let a = u32::from(alpha);
    ((u32::from(value) * a + 255 * (255 - a) + 127) / 255) as u8
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::panic
)]
mod tests {
    use super::*;

    #[test]
    fn rect_union_and_overlap() {
        let a = Rect::new(0, 0, 10, 10);
        let b = Rect::new(5, 8, 20, 30);
        assert_eq!(a.union(&b), Rect::new(0, 0, 20, 30));
        assert_eq!(a.overlap_x(&b), 5);
        assert_eq!(a.overlap_y(&b), 2);
        assert_eq!(Rect::default().union(&a), a);
        assert_eq!(a.overlap_x(&Rect::new(10, 0, 12, 1)), 0);
    }

    #[test]
    fn colour_conversion_and_alpha() {
        let limits = Limits::default();
        let img = GrayImage::from_interleaved(2, 1, 4, &[255, 0, 0, 255, 0, 0, 0, 0], &limits)
            .unwrap_or_else(|_| GrayImage::from_parts(1, 1, vec![0]));
        assert_eq!(img.pixels(), &[76, 255]);
        assert!(GrayImage::from_interleaved(1, 1, 2, &[0, 0], &limits).is_err());
        assert!(GrayImage::from_luma(2, 2, vec![0; 3], &limits).is_err());
        assert!(GrayImage::from_luma(0, 2, vec![], &limits).is_err());
    }

    #[test]
    fn crop_clips_to_the_image() {
        let img = GrayImage::from_parts(3, 2, vec![1, 2, 3, 4, 5, 6]);
        let c = img.crop(&Rect::new(1, 1, 9, 9));
        assert_eq!((c.width(), c.height(), c.pixels()), (2, 1, &[5u8, 6][..]));
    }
}
