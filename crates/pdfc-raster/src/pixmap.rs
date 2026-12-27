//! Pixel buffers: premultiplied RGBA8 pixmaps and 8-bit alpha masks.

use crate::color::Color;
use crate::geom::IntRect;

/// Largest width or height accepted for a pixmap or mask.
pub const SIDE_MAX: u32 = 1 << 20;
/// Largest number of pixels accepted for a pixmap or mask (2²⁸, which is
/// 1 GiB of RGBA data).
pub const PIXELS_MAX: u64 = 1 << 28;

/// Why a buffer could not be created.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Width or height is zero or above [`SIDE_MAX`].
    InvalidSize {
        /// Requested width.
        width: u32,
        /// Requested height.
        height: u32,
    },
    /// More than [`PIXELS_MAX`] pixels.
    TooLarge,
    /// Path expansion exceeded the available work or vertex limit.
    WorkLimit,
    /// Too many nested transparency groups (see `GROUP_DEPTH_MAX`).
    GroupDepth,
    /// The data does not have the length the size requires.
    DataLength {
        /// Bytes required.
        expected: usize,
        /// Bytes given.
        actual: usize,
    },
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidSize { width, height } => {
                write!(f, "invalid buffer size {width}x{height}")
            }
            Self::TooLarge => write!(f, "buffer exceeds {PIXELS_MAX} pixels"),
            Self::WorkLimit => write!(f, "path expansion limit"),
            Self::GroupDepth => write!(f, "too many nested transparency groups"),
            Self::DataLength { expected, actual } => {
                write!(f, "expected {expected} bytes of pixel data, got {actual}")
            }
        }
    }
}

impl std::error::Error for Error {}

/// Checks a buffer size and returns its pixel count.
fn checked_pixels(width: u32, height: u32) -> Result<usize, Error> {
    if width == 0 || height == 0 || width > SIDE_MAX || height > SIDE_MAX {
        return Err(Error::InvalidSize { width, height });
    }
    let pixels = u64::from(width) * u64::from(height);
    if pixels > PIXELS_MAX {
        return Err(Error::TooLarge);
    }
    Ok(pixels as usize)
}

fn check_length(expected: usize, actual: usize) -> Result<(), Error> {
    if expected == actual {
        Ok(())
    } else {
        Err(Error::DataLength { expected, actual })
    }
}

/// Exact `round(v / 255)` for `v <= 255 * 255`.
#[inline]
pub(crate) fn div255(v: u32) -> u32 {
    let t = v + 128;
    (t + (t >> 8)) >> 8
}

/// Premultiplies one straight RGBA pixel.
#[inline]
pub(crate) fn premultiply(p: [u8; 4]) -> [u8; 4] {
    let a = u32::from(p[3]);
    let m = |v: u8| div255(u32::from(v) * a) as u8;
    [m(p[0]), m(p[1]), m(p[2]), p[3]]
}

/// Un-premultiplies one pixel (rounded to nearest).
#[inline]
pub(crate) fn unpremultiply(p: [u8; 4]) -> [u8; 4] {
    let a = u32::from(p[3]);
    if a == 0 {
        return [0; 4];
    }
    let m = |v: u8| ((u32::from(v) * 255 + a / 2) / a).min(255) as u8;
    [m(p[0]), m(p[1]), m(p[2]), p[3]]
}

/// An image of premultiplied RGBA pixels, 8 bits per component, rows top
/// to bottom with no padding. Every component is at most the alpha.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pixmap {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

impl Pixmap {
    /// A transparent pixmap.
    ///
    /// # Errors
    /// [`Error::InvalidSize`] or [`Error::TooLarge`].
    pub fn new(width: u32, height: u32) -> Result<Self, Error> {
        let pixels = checked_pixels(width, height)?;
        Ok(Self {
            width,
            height,
            data: vec![0; pixels * 4],
        })
    }

    /// Wraps premultiplied RGBA data; components above the alpha are
    /// clamped to it.
    ///
    /// # Errors
    /// Size errors or [`Error::DataLength`].
    pub fn from_rgba8_premultiplied(
        width: u32,
        height: u32,
        mut data: Vec<u8>,
    ) -> Result<Self, Error> {
        let pixels = checked_pixels(width, height)?;
        check_length(pixels * 4, data.len())?;
        for p in data.as_chunks_mut::<4>().0 {
            let a = p[3];
            p[0] = p[0].min(a);
            p[1] = p[1].min(a);
            p[2] = p[2].min(a);
        }
        Ok(Self {
            width,
            height,
            data,
        })
    }

    /// Copies straight (non-premultiplied) RGBA data.
    ///
    /// # Errors
    /// Size errors or [`Error::DataLength`].
    pub fn from_rgba8(width: u32, height: u32, data: &[u8]) -> Result<Self, Error> {
        let pixels = checked_pixels(width, height)?;
        check_length(pixels * 4, data.len())?;
        let mut out = Vec::with_capacity(pixels * 4);
        for p in data.as_chunks::<4>().0 {
            out.extend_from_slice(&premultiply(*p));
        }
        Ok(Self {
            width,
            height,
            data: out,
        })
    }

    /// Copies opaque RGB data.
    ///
    /// # Errors
    /// Size errors or [`Error::DataLength`].
    pub fn from_rgb8(width: u32, height: u32, data: &[u8]) -> Result<Self, Error> {
        let pixels = checked_pixels(width, height)?;
        check_length(pixels * 3, data.len())?;
        let mut out = Vec::with_capacity(pixels * 4);
        for p in data.as_chunks::<3>().0 {
            out.extend_from_slice(&[p[0], p[1], p[2], 255]);
        }
        Ok(Self {
            width,
            height,
            data: out,
        })
    }

    /// Copies opaque 8-bit grey data.
    ///
    /// # Errors
    /// Size errors or [`Error::DataLength`].
    pub fn from_gray8(width: u32, height: u32, data: &[u8]) -> Result<Self, Error> {
        let pixels = checked_pixels(width, height)?;
        check_length(pixels, data.len())?;
        let mut out = Vec::with_capacity(pixels * 4);
        for &g in data {
            out.extend_from_slice(&[g, g, g, 255]);
        }
        Ok(Self {
            width,
            height,
            data: out,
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

    /// The whole pixmap as a rectangle at the origin.
    #[must_use]
    pub fn bounds(&self) -> IntRect {
        IntRect::from_size(self.width, self.height)
    }

    /// Premultiplied RGBA bytes.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Premultiplied RGBA bytes, writable. Callers must keep every component
    /// at most its pixel's alpha.
    #[must_use]
    pub fn data_mut(&mut self) -> &mut [u8] {
        &mut self.data
    }

    /// Consumes the pixmap and returns its premultiplied bytes.
    #[must_use]
    pub fn into_data(self) -> Vec<u8> {
        self.data
    }

    /// The premultiplied pixel at `(x, y)`, if inside.
    #[must_use]
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let i = (y as usize * self.width as usize + x as usize) * 4;
        Some([
            self.data[i],
            self.data[i + 1],
            self.data[i + 2],
            self.data[i + 3],
        ])
    }

    /// All pixels as premultiplied `[r, g, b, a]` arrays.
    #[must_use]
    pub fn pixels(&self) -> &[[u8; 4]] {
        self.data.as_chunks::<4>().0
    }

    pub(crate) fn pixels_mut(&mut self) -> &mut [[u8; 4]] {
        self.data.as_chunks_mut::<4>().0
    }

    /// One row of pixels.
    pub(crate) fn row(&self, y: u32) -> &[[u8; 4]] {
        let w = self.width as usize;
        &self.pixels()[y as usize * w..(y as usize + 1) * w]
    }

    /// One row of pixels, writable.
    pub(crate) fn row_mut(&mut self, y: u32) -> &mut [[u8; 4]] {
        let w = self.width as usize;
        &mut self.pixels_mut()[y as usize * w..(y as usize + 1) * w]
    }

    /// Fills the whole pixmap with a colour.
    pub fn fill(&mut self, color: Color) {
        let p = color.to_premultiplied_rgba8();
        self.pixels_mut().fill(p);
    }

    /// Straight (un-premultiplied) RGBA bytes.
    #[must_use]
    pub fn to_rgba8(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.data.len());
        for p in self.pixels() {
            out.extend_from_slice(&unpremultiply(*p));
        }
        out
    }

    /// Opaque RGB bytes: the pixmap composited over a background colour.
    #[must_use]
    pub fn to_rgb8(&self, background: [u8; 3]) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.data.len() / 4 * 3);
        for p in self.pixels() {
            let inv = 255 - u32::from(p[3]);
            for c in 0..3 {
                let v = u32::from(p[c]) + div255(u32::from(background[c]) * inv);
                out.push(v.min(255) as u8);
            }
        }
        out
    }
}

/// An 8-bit coverage or soft mask: 0 hides, 255 shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mask {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

impl Mask {
    /// A mask of zeros.
    ///
    /// # Errors
    /// [`Error::InvalidSize`] or [`Error::TooLarge`].
    pub fn new(width: u32, height: u32) -> Result<Self, Error> {
        let pixels = checked_pixels(width, height)?;
        Ok(Self {
            width,
            height,
            data: vec![0; pixels],
        })
    }

    /// Wraps 8-bit values, one per pixel.
    ///
    /// # Errors
    /// Size errors or [`Error::DataLength`].
    pub fn from_gray8(width: u32, height: u32, data: Vec<u8>) -> Result<Self, Error> {
        let pixels = checked_pixels(width, height)?;
        check_length(pixels, data.len())?;
        Ok(Self {
            width,
            height,
            data,
        })
    }

    /// The alpha channel of a pixmap (PDF soft mask of subtype Alpha).
    #[must_use]
    pub fn from_alpha(pixmap: &Pixmap) -> Self {
        Self {
            width: pixmap.width,
            height: pixmap.height,
            data: pixmap.pixels().iter().map(|p| p[3]).collect(),
        }
    }

    /// The luminosity of a pixmap composited over an opaque backdrop colour
    /// (PDF soft mask of subtype Luminosity, ISO 32000-2 §11.5.3), using
    /// `Y = 0.30·R + 0.59·G + 0.11·B` as for the non-separable blend modes.
    #[must_use]
    pub fn from_luminosity(pixmap: &Pixmap, backdrop: Color) -> Self {
        let bd = Color { a: 1.0, ..backdrop }.to_premultiplied_rgba8();
        let data = pixmap
            .pixels()
            .iter()
            .map(|p| {
                let inv = 255 - u32::from(p[3]);
                let c = |i: usize| u32::from(p[i]) + div255(u32::from(bd[i]) * inv);
                let y = 30 * c(0) + 59 * c(1) + 11 * c(2);
                ((y + 50) / 100).min(255) as u8
            })
            .collect();
        Self {
            width: pixmap.width,
            height: pixmap.height,
            data,
        }
    }

    /// Maps every value through a 256-entry table (a sampled PDF transfer
    /// function `TR`).
    pub fn apply_transfer(&mut self, table: &[u8; 256]) {
        for v in &mut self.data {
            *v = table[usize::from(*v)];
        }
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

    /// The values, row by row.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// The values, writable.
    #[must_use]
    pub fn data_mut(&mut self) -> &mut [u8] {
        &mut self.data
    }

    /// One row of values.
    pub(crate) fn row(&self, y: u32) -> &[u8] {
        let w = self.width as usize;
        &self.data[y as usize * w..(y as usize + 1) * w]
    }

    /// The value at `(x, y)`, if inside.
    #[must_use]
    pub fn value(&self, x: u32, y: u32) -> Option<u8> {
        (x < self.width && y < self.height)
            .then(|| self.data[y as usize * self.width as usize + x as usize])
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::float_cmp)]
mod tests {
    use super::*;

    #[test]
    fn div255_is_exact() {
        for v in 0..=255 * 255u32 {
            assert_eq!(div255(v), (f64::from(v) / 255.0).round() as u32, "{v}");
        }
    }

    #[test]
    fn premultiply_round_trip() {
        for a in [0u8, 1, 17, 128, 254, 255] {
            for c in [0u8, 1, 100, 200, 255] {
                let p = premultiply([c, c, c, a]);
                let s = unpremultiply(p);
                if a == 255 {
                    assert_eq!(s[0], c);
                }
                assert!(p[0] <= a);
            }
        }
    }

    #[test]
    fn conversions() {
        let clamped = Pixmap::from_rgba8_premultiplied(1, 1, vec![200, 10, 10, 100]).unwrap();
        assert_eq!(clamped.pixel(0, 0), Some([100, 10, 10, 100]));
        let p = Pixmap::from_rgba8(1, 1, &[255, 0, 0, 128]).unwrap();
        assert_eq!(p.pixel(0, 0), Some([128, 0, 0, 128]));
        assert_eq!(p.to_rgba8(), vec![255, 0, 0, 128]);
        assert_eq!(p.to_rgb8([255, 255, 255]), vec![255, 127, 127]);
        let m = Mask::from_luminosity(&Pixmap::new(1, 1).unwrap(), Color::WHITE);
        assert_eq!(m.data(), &[255]);
        let mut m = Mask::from_alpha(&p);
        let mut table = [0u8; 256];
        for (i, t) in table.iter_mut().enumerate() {
            *t = 255 - i as u8;
        }
        m.apply_transfer(&table);
        assert_eq!(m.value(0, 0), Some(127));
    }
}
