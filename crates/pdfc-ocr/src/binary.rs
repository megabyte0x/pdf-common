//! Bilevel images: one byte per pixel, 1 for ink and 0 for background.

use crate::image::GrayImage;

/// A bilevel image, row-major: 1 marks ink (text), 0 background.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BinaryImage {
    width: u32,
    height: u32,
    ink: Vec<u8>,
}

impl BinaryImage {
    /// Wraps a buffer of 0/1 values (`width * height` bytes).
    ///
    /// # Panics
    /// When the length does not match or a value is above 1.
    #[must_use]
    pub fn from_ink(width: u32, height: u32, ink: Vec<u8>) -> Self {
        assert_eq!(ink.len(), width as usize * height as usize);
        assert!(ink.iter().all(|&v| v <= 1));
        Self { width, height, ink }
    }

    /// Marks as ink every pixel darker than or equal to `threshold`.
    #[must_use]
    pub fn threshold(gray: &GrayImage, threshold: u8) -> Self {
        let ink = gray
            .pixels()
            .iter()
            .map(|&p| u8::from(p <= threshold))
            .collect();
        Self::from_ink(gray.width(), gray.height(), ink)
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

    /// The 0/1 values, row-major.
    #[must_use]
    pub fn ink(&self) -> &[u8] {
        &self.ink
    }

    /// One row.
    ///
    /// # Panics
    /// When `y >= height`.
    #[must_use]
    pub fn row(&self, y: u32) -> &[u8] {
        assert!(y < self.height);
        let start = y as usize * self.width as usize;
        &self.ink[start..start + self.width as usize]
    }

    /// Whether (`x`, `y`) is ink.
    ///
    /// # Panics
    /// When the point is outside the image.
    #[must_use]
    pub fn is_ink(&self, x: u32, y: u32) -> bool {
        assert!(x < self.width && y < self.height);
        self.ink[y as usize * self.width as usize + x as usize] != 0
    }

    /// Number of ink pixels.
    #[must_use]
    pub fn ink_count(&self) -> usize {
        self.ink.iter().map(|&v| v as usize).sum()
    }

    /// Clears the pixel at (`x`, `y`).
    pub(crate) fn clear(&mut self, x: u32, y: u32) {
        assert!(x < self.width && y < self.height);
        self.ink[y as usize * self.width as usize + x as usize] = 0;
    }
}
