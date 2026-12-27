//! Public option, limit and result types of the decoder.

use crate::MAX_PIXELS;

/// Pixel layout of the decoded image: rows top to bottom, no padding, one
/// byte per channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum OutputFormat {
    /// Red, green, blue.
    #[default]
    Rgb8,
    /// Red, green, blue and an opaque alpha of 255.
    Rgba8,
    /// One grey channel (the luma of colour images).
    Gray8,
    /// The four stored channels of a CMYK or YCCK image, unconverted except
    /// for YCCK's YCC-to-CMY step. Adobe CMYK files store inverted values
    /// (0 = full ink), and these are passed through as they are.
    Cmyk8,
}

impl OutputFormat {
    /// Number of channels per pixel in this format (1, 3 or 4).
    #[must_use]
    pub const fn channels(self) -> usize {
        match self {
            Self::Rgb8 => 3,
            Self::Rgba8 | Self::Cmyk8 => 4,
            Self::Gray8 => 1,
        }
    }

    /// Number of bytes per pixel in this format for 8-bit images.
    #[must_use]
    pub const fn bytes_per_pixel(self) -> usize {
        self.channels()
    }
}

/// How subsampled chroma is brought back to full resolution.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Upsampling {
    /// Triangle ("fancy") interpolation for 2:1 ratios, the usual choice of
    /// libjpeg-style decoders; other ratios replicate samples.
    #[default]
    Fancy,
    /// Sample replication (nearest neighbour) for every ratio.
    Simple,
}

/// Size reduction applied while decoding, by a reduced inverse DCT that
/// produces 8, 4, 2 or 1 samples per block side.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Scale {
    /// Full size.
    #[default]
    Full,
    /// Half width and height (rounded up).
    Half,
    /// Quarter width and height (rounded up).
    Quarter,
    /// One eighth width and height (rounded up); only DC coefficients are
    /// used, which is the fastest way to make a thumbnail.
    Eighth,
}

impl Scale {
    /// Samples the inverse DCT produces per block side: 8, 4, 2 or 1.
    #[must_use]
    pub const fn block_size(self) -> usize {
        match self {
            Self::Full => 8,
            Self::Half => 4,
            Self::Quarter => 2,
            Self::Eighth => 1,
        }
    }
}

/// Resource limits for untrusted input. Exceeding one returns
/// [`DecodeError::LimitExceeded`](crate::DecodeError::LimitExceeded).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Limits {
    /// Largest frame, in pixels (width × height before scaling).
    pub max_pixels: u64,
    /// Largest total of working memory and output, in bytes.
    pub max_memory_bytes: u64,
    /// Largest number of scans (progressive files usually have about 10).
    pub max_scans: u32,
    /// Largest ICC profile or EXIF block kept in [`Metadata`], in bytes.
    pub max_metadata_bytes: usize,
}

impl Default for Limits {
    /// [`MAX_PIXELS`] pixels, 2 GiB of memory, 1000 scans and 16 MiB of
    /// metadata.
    fn default() -> Self {
        Self {
            max_pixels: MAX_PIXELS,
            max_memory_bytes: 2 << 30,
            max_scans: 1000,
            max_metadata_bytes: 16 << 20,
        }
    }
}

/// The most threads [`DecodeOptions::threads`] uses.
pub const THREADS_MAX: usize = 16;

/// Decoder settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct DecodeOptions {
    /// Layout of [`DecodedImage::pixels`].
    pub format: OutputFormat,
    /// Chroma upsampling method.
    pub upsampling: Upsampling,
    /// Size reduction.
    pub scale: Scale,
    /// Return [`DecodeError::Corrupt`](crate::DecodeError::Corrupt) for
    /// damaged entropy-coded data instead of concealing it.
    pub strict: bool,
    /// Resource limits.
    pub limits: Limits,
    /// Threads to use: 0 picks one per available CPU (up to
    /// [`THREADS_MAX`](crate::THREADS_MAX)) for images of half a megapixel
    /// or more and one otherwise, 1 decodes on the calling thread only. Large images are split into bands of MCU rows that
    /// helper threads transform and convert while the calling thread
    /// decodes the entropy-coded data. Targets without threads (such as
    /// `wasm32-unknown-unknown`) always use one.
    pub threads: usize,
}

/// Colour space of the stored components, determined from the component
/// count, the JFIF and Adobe APP14 markers and the component identifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColorSpace {
    /// One component.
    Gray,
    /// Three components, JFIF YCbCr (ITU-T T.871).
    YCbCr,
    /// Three components stored as RGB.
    Rgb,
    /// Four components stored as CMYK.
    Cmyk,
    /// Four components stored as YCbCr plus K (Adobe transform 2).
    Ycck,
}

/// The coding process named by the frame marker.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Coding {
    /// Baseline sequential DCT (SOF0).
    Baseline,
    /// Extended sequential DCT (SOF1, or SOF9 with arithmetic coding).
    Extended,
    /// Progressive DCT (SOF2, or SOF10 with arithmetic coding).
    Progressive,
    /// Lossless or hierarchical processes, which are not decoded.
    Other,
}

/// Unit of a JFIF pixel density.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DensityUnit {
    /// No unit: the values only give the pixel aspect ratio.
    AspectRatio,
    /// Dots per inch.
    PerInch,
    /// Dots per centimetre.
    PerCentimeter,
}

/// The pixel density of a JFIF APP0 segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Density {
    /// Unit of `x` and `y`.
    pub unit: DensityUnit,
    /// Horizontal density.
    pub x: u16,
    /// Vertical density.
    pub y: u16,
}

/// Header information and metadata of a JPEG file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Metadata {
    /// Frame width in pixels.
    pub width: u16,
    /// Frame height in pixels (taken from a DNL marker when the frame
    /// header leaves it as 0).
    pub height: u16,
    /// Number of components (1, 3 or 4).
    pub components: u8,
    /// Sample precision in bits.
    pub precision: u8,
    /// Colour space of the stored components.
    pub color_space: ColorSpace,
    /// Coding process.
    pub coding: Coding,
    /// Whether the entropy coding is arithmetic rather than Huffman.
    pub arithmetic: bool,
    /// Horizontal and vertical sampling factors of each component.
    pub sampling: Vec<(u8, u8)>,
    /// Restart interval in MCUs in effect at the first scan (0 = none).
    pub restart_interval: u16,
    /// EXIF orientation tag value (1–8), if present.
    pub orientation: Option<u8>,
    /// The ICC profile assembled from APP2 `ICC_PROFILE` chunks, if any.
    pub icc_profile: Option<Vec<u8>>,
    /// The raw EXIF block (TIFF header onwards) of APP1, if any.
    pub exif: Option<Vec<u8>>,
    /// JFIF pixel density, if a JFIF APP0 segment is present.
    pub density: Option<Density>,
    /// The colour transform flag of an Adobe APP14 segment, if present.
    pub adobe_transform: Option<u8>,
}

/// A decoded image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedImage {
    /// Width of `pixels` in pixels (after scaling).
    pub width: u32,
    /// Height of `pixels` in pixels (after scaling).
    pub height: u32,
    /// Layout of `pixels`.
    pub format: OutputFormat,
    /// `width * height * format.bytes_per_pixel()` bytes.
    pub pixels: Vec<u8>,
    /// Header information and metadata.
    pub metadata: Metadata,
    /// Number of problems concealed in the entropy-coded data (truncation,
    /// invalid codes, missing or out-of-order restart markers). Always 0 for
    /// a well-formed file.
    pub warnings: u32,
}

/// A decoded 12-bit image with sample values in `0..=4095`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image16 {
    /// Width of `pixels` in pixels (after scaling).
    pub width: u32,
    /// Height of `pixels` in pixels (after scaling).
    pub height: u32,
    /// Channel layout of `pixels` (1, 3 or 4 `u16` samples per pixel).
    pub format: OutputFormat,
    /// Sample precision in bits (`12`).
    pub precision: u8,
    /// `width * height * format.channels()` samples, each in `0..=4095`.
    pub pixels: Vec<u16>,
    /// Header information and metadata.
    pub metadata: Metadata,
    /// Number of problems concealed in the entropy-coded data (truncation,
    /// invalid codes, missing or out-of-order restart markers). Always 0 for
    /// a well-formed file.
    pub warnings: u32,
}
