//! Colour types, bit depths, the image header and scanline geometry.

/// Largest width or height the specification allows: 2^31 - 1.
pub const DIMENSION_MAX_PX: u32 = (1 << 31) - 1;

/// How a pixel's samples are laid out (`IHDR` colour type).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColorType {
    /// One grey sample (colour type 0); bit depths 1, 2, 4, 8, 16.
    Gray,
    /// Red, green, blue (colour type 2); bit depths 8, 16.
    Rgb,
    /// A palette index (colour type 3); bit depths 1, 2, 4, 8.
    Indexed,
    /// Grey and alpha (colour type 4); bit depths 8, 16.
    GrayAlpha,
    /// Red, green, blue and alpha (colour type 6); bit depths 8, 16.
    Rgba,
}

impl ColorType {
    /// The `IHDR` code of this colour type.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::Gray => 0,
            Self::Rgb => 2,
            Self::Indexed => 3,
            Self::GrayAlpha => 4,
            Self::Rgba => 6,
        }
    }

    /// The colour type with `IHDR` code `code`, if it is one.
    #[must_use]
    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Gray),
            2 => Some(Self::Rgb),
            3 => Some(Self::Indexed),
            4 => Some(Self::GrayAlpha),
            6 => Some(Self::Rgba),
            _ => None,
        }
    }

    /// Samples per pixel: 1 to 4.
    #[must_use]
    pub const fn channels(self) -> u8 {
        match self {
            Self::Gray | Self::Indexed => 1,
            Self::GrayAlpha => 2,
            Self::Rgb => 3,
            Self::Rgba => 4,
        }
    }

    /// Whether pixels carry an alpha sample.
    #[must_use]
    pub const fn has_alpha(self) -> bool {
        matches!(self, Self::GrayAlpha | Self::Rgba)
    }

    /// Whether the specification allows `depth` with this colour type.
    #[must_use]
    pub const fn allows(self, depth: BitDepth) -> bool {
        match self {
            Self::Gray => true,
            Self::Indexed => !matches!(depth, BitDepth::Sixteen),
            Self::Rgb | Self::GrayAlpha | Self::Rgba => {
                matches!(depth, BitDepth::Eight | BitDepth::Sixteen)
            }
        }
    }
}

/// Bits per sample (per palette index for indexed colour).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BitDepth {
    /// 1 bit.
    One,
    /// 2 bits.
    Two,
    /// 4 bits.
    Four,
    /// 8 bits.
    Eight,
    /// 16 bits, stored big-endian.
    Sixteen,
}

impl BitDepth {
    /// The number of bits.
    #[must_use]
    pub const fn bits(self) -> u8 {
        match self {
            Self::One => 1,
            Self::Two => 2,
            Self::Four => 4,
            Self::Eight => 8,
            Self::Sixteen => 16,
        }
    }

    /// The depth of `bits` bits, if it is one PNG allows.
    #[must_use]
    pub const fn from_bits(bits: u8) -> Option<Self> {
        match bits {
            1 => Some(Self::One),
            2 => Some(Self::Two),
            4 => Some(Self::Four),
            8 => Some(Self::Eight),
            16 => Some(Self::Sixteen),
            _ => None,
        }
    }
}

/// The image header (`IHDR`): dimensions and pixel format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Header {
    /// Width in pixels, 1 to 2^31 - 1.
    pub width_px: u32,
    /// Height in pixels, 1 to 2^31 - 1.
    pub height_px: u32,
    /// Bits per sample.
    pub bit_depth: BitDepth,
    /// Sample layout.
    pub color_type: ColorType,
    /// Whether the image data uses Adam7 interlacing.
    pub interlaced: bool,
}

impl Header {
    /// Bits per pixel: channels times bit depth (1 to 64).
    #[must_use]
    pub const fn bits_per_pixel(&self) -> u32 {
        self.color_type.channels() as u32 * self.bit_depth.bits() as u32
    }

    /// The byte distance the scanline filters look back: bytes per
    /// complete pixel, rounded up to 1 (1 to 8).
    #[must_use]
    pub const fn filter_stride_bytes(&self) -> usize {
        filter_stride_bytes(self.bits_per_pixel())
    }

    /// Bytes in one unfiltered scanline of `width_px` pixels (packed for
    /// bit depths below 8), or `None` if it does not fit in `usize`.
    #[must_use]
    pub const fn row_bytes(&self, width_px: u32) -> Option<usize> {
        row_bytes(self.bits_per_pixel(), width_px)
    }
}

/// See [`Header::filter_stride_bytes`].
pub(crate) const fn filter_stride_bytes(bits_per_pixel: u32) -> usize {
    debug_assert!(bits_per_pixel >= 1 && bits_per_pixel <= 64);
    if bits_per_pixel < 8 {
        1
    } else {
        (bits_per_pixel / 8) as usize
    }
}

/// See [`Header::row_bytes`].
pub(crate) const fn row_bytes(bits_per_pixel: u32, width_px: u32) -> Option<usize> {
    let bits = width_px as u64 * bits_per_pixel as u64;
    let bytes = bits.div_ceil(8);
    if bytes > usize::MAX as u64 {
        None
    } else {
        Some(bytes as usize)
    }
}

/// Bytes of filtered image data (one filter byte plus the row, per row)
/// for a non-interlaced `width_px` x `height_px` image, or `None` on
/// overflow. Zero when either dimension is zero.
pub(crate) fn filtered_bytes(bits_per_pixel: u32, width_px: u32, height_px: u32) -> Option<usize> {
    if width_px == 0 || height_px == 0 {
        return Some(0);
    }
    let row = row_bytes(bits_per_pixel, width_px)?;
    row.checked_add(1)?.checked_mul(height_px as usize)
}

/// Transparency without an alpha channel (`tRNS`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Transparency {
    /// The grey sample value (at the image's bit depth) that is fully
    /// transparent.
    Gray(u16),
    /// The red, green, blue sample values that are fully transparent.
    Rgb([u16; 3]),
    /// Alpha for the first palette entries; later entries are opaque.
    Palette(Vec<u8>),
}

// A row of the widest image at the deepest format is counted in `u64`
// without overflow.
const _: () = assert!((DIMENSION_MAX_PX as u64) * 64 < u64::MAX / 2);

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn codes_round_trip() {
        for code in 0..=255u8 {
            if let Some(color) = ColorType::from_code(code) {
                assert_eq!(color.code(), code);
            }
        }
        for bits in 0..=255u8 {
            if let Some(depth) = BitDepth::from_bits(bits) {
                assert_eq!(depth.bits(), bits);
            }
        }
    }

    #[test]
    fn geometry() {
        assert_eq!(row_bytes(1, 9), Some(2));
        assert_eq!(row_bytes(24, 3), Some(9));
        assert_eq!(filter_stride_bytes(2), 1);
        assert_eq!(filter_stride_bytes(48), 6);
        assert_eq!(filtered_bytes(8, 3, 2), Some(8));
        assert_eq!(filtered_bytes(8, 0, 2), Some(0));
        assert!(ColorType::Gray.allows(BitDepth::One));
        assert!(!ColorType::Rgb.allows(BitDepth::Four));
        assert!(!ColorType::Indexed.allows(BitDepth::Sixteen));
    }
}
