//! Helpers for embedding PNG images in PDF (ISO 32000-2, clause 7.4.4.4:
//! `FlateDecode` with PNG predictors; clause 8.9.6: soft masks).
//!
//! A PDF image stream can hold a PNG's zlib-compressed, filtered scanlines
//! unchanged when its `DecodeParms` name predictor 15 with the right
//! colours, bits per component and columns. That covers non-interlaced
//! grey, RGB and indexed images. Images with an alpha channel need the
//! alpha in a separate soft-mask image, so they are decoded, split and
//! recompressed; so are interlaced images, whose data layout PDF lacks.

use crate::DecodeError;
use crate::decode::{Budget, DecodeOptions, Geometry, ImageInfo, decode_pixels, join, parse};
use crate::encode::{FilterStrategy, compress_image};
use crate::types::{BitDepth, ColorType, Header, Transparency};

/// `DecodeParms` of a `FlateDecode` stream with PNG predictors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PredictorParams {
    /// `/Predictor`: always 15 (PNG, filter chosen per row).
    pub predictor: u8,
    /// `/Colors`: samples per pixel (1 or 3 in a PDF image; 2 or 4 for
    /// [`raw_image_data`] of an image with alpha).
    pub colors: u8,
    /// `/BitsPerComponent`: 1, 2, 4, 8 or 16.
    pub bits_per_component: u8,
    /// `/Columns`: pixels per row.
    pub columns: u32,
}

impl PredictorParams {
    fn new(colors: u8, depth: BitDepth, width_px: u32) -> Self {
        assert!((1..=4).contains(&colors));
        Self {
            predictor: 15,
            colors,
            bits_per_component: depth.bits(),
            columns: width_px,
        }
    }
}

/// A zlib stream of PNG-filtered rows and the parameters that decode it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfStream {
    /// The stream data, for `/Filter /FlateDecode`.
    pub data: Vec<u8>,
    /// Its `/DecodeParms`.
    pub params: PredictorParams,
}

/// The PDF colour space of an image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PdfColorSpace {
    /// `/DeviceGray` (or an ICC-based space with one component).
    Gray,
    /// `/DeviceRGB` (or an ICC-based space with three components).
    Rgb,
    /// `[/Indexed /DeviceRGB hival lookup]` with this palette.
    Indexed(Vec<[u8; 3]>),
}

/// Everything needed to write a PNG as a PDF image `XObject`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfImage {
    /// Header, palette, transparency and metadata (the ICC profile, if any,
    /// suits an `/ICCBased` colour space).
    pub info: ImageInfo,
    /// `/ColorSpace`.
    pub color_space: PdfColorSpace,
    /// The image stream; its `params` give `/BitsPerComponent`.
    pub image: PdfStream,
    /// `/SMask`: alpha as a grey image of the same size, from an alpha
    /// channel (same bit depth) or from palette transparency (8 bits).
    pub soft_mask: Option<PdfStream>,
    /// `/Mask` colour-key ranges `[min0 max0 ...]` from grey or RGB `tRNS`.
    pub color_key: Option<Vec<u16>>,
    /// Whether `image.data` is the file's own `IDAT` data, copied without
    /// recompression.
    pub passthrough: bool,
}

/// The raw image data of a non-interlaced PNG: its `IDAT` chunks joined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawImageData {
    /// Header, palette, transparency and metadata.
    pub info: ImageInfo,
    /// The zlib stream of filtered scanlines, exactly as stored.
    pub data: Vec<u8>,
    /// Parameters that unfilter it. `colors` counts every sample, alpha
    /// included.
    pub params: PredictorParams,
}

/// Returns a non-interlaced PNG's compressed image data unchanged, with
/// the predictor parameters that describe it.
///
/// # Errors
///
/// [`DecodeError::Unsupported`] for interlaced images, or any error in the
/// chunk structure.
pub fn raw_image_data(png: &[u8], options: &DecodeOptions) -> Result<RawImageData, DecodeError> {
    let parsed = parse(png, options, false)?;
    let header = parsed.info.header;
    if header.interlaced {
        return Err(DecodeError::Unsupported(
            "interlaced image data has no PDF predictor",
        ));
    }
    Ok(RawImageData {
        data: join(&parsed.idat).into_owned(),
        params: PredictorParams::new(
            header.color_type.channels(),
            header.bit_depth,
            header.width_px,
        ),
        info: parsed.info,
    })
}

/// Splits interleaved colour-and-alpha pixels (`GrayAlpha` or `Rgba`, 8 or
/// 16 bits) into a colour plane and an alpha plane of the same depth.
/// Returns `None` for formats without alpha.
#[must_use]
pub fn split_alpha(
    pixels: &[u8],
    color_type: ColorType,
    bit_depth: BitDepth,
) -> Option<(Vec<u8>, Vec<u8>)> {
    if !color_type.has_alpha() || bit_depth < BitDepth::Eight {
        return None;
    }
    let sample = usize::from(bit_depth.bits() / 8);
    let pixel = sample * usize::from(color_type.channels());
    let color_bytes = pixel - sample;
    let count = pixels.len() / pixel;
    let mut color = Vec::with_capacity(count * color_bytes);
    let mut alpha = Vec::with_capacity(count * sample);
    match (color_type, sample) {
        (ColorType::Rgba, 1) => {
            for p in pixels.as_chunks::<4>().0 {
                color.extend_from_slice(&p[..3]);
                alpha.push(p[3]);
            }
        }
        (ColorType::GrayAlpha, 1) => {
            for p in pixels.as_chunks::<2>().0 {
                color.push(p[0]);
                alpha.push(p[1]);
            }
        }
        _ => {
            for p in pixels.chunks_exact(pixel) {
                color.extend_from_slice(&p[..color_bytes]);
                alpha.extend_from_slice(&p[color_bytes..]);
            }
        }
    }
    debug_assert_eq!(alpha.len() * color_bytes, color.len() * sample);
    Some((color, alpha))
}

/// Prepares a PNG for a PDF image `XObject`: passes the compressed data
/// through when PDF can decode it as is, and otherwise decodes, splits
/// off alpha and recompresses at zlib `level`.
///
/// # Errors
///
/// Any [`DecodeError`] from decoding the file.
pub fn to_pdf_image(
    png: &[u8],
    options: &DecodeOptions,
    level: u8,
) -> Result<PdfImage, DecodeError> {
    let parsed = parse(png, options, false)?;
    let info = parsed.info.clone();
    let header = info.header;
    let mut budget = Budget::new(&options.limits);
    let color_space = match header.color_type {
        ColorType::Indexed => PdfColorSpace::Indexed(info.palette.clone().unwrap_or_default()),
        ColorType::Gray | ColorType::GrayAlpha => PdfColorSpace::Gray,
        ColorType::Rgb | ColorType::Rgba => PdfColorSpace::Rgb,
    };
    let colors = if matches!(color_space, PdfColorSpace::Rgb) {
        3
    } else {
        1
    };
    let color_key = match &info.transparency {
        Some(Transparency::Gray(g)) => Some(vec![*g, *g]),
        Some(Transparency::Rgb([r, g, b])) => Some(vec![*r, *r, *g, *g, *b, *b]),
        _ => None,
    };
    let passthrough = !header.interlaced && !header.color_type.has_alpha();
    let needs_native = !passthrough || matches!(info.transparency, Some(Transparency::Palette(_)));
    let native = if needs_native {
        let geometry = Geometry::of(&header, header.width_px, header.height_px);
        Some(decode_pixels(
            &geometry,
            &parsed.idat,
            options,
            &mut budget,
        )?)
    } else {
        None
    };
    let params = PredictorParams::new(colors, header.bit_depth, header.width_px);
    let (image, soft_mask) = match native {
        None => (
            PdfStream {
                data: join(&parsed.idat).into_owned(),
                params,
            },
            None,
        ),
        Some(pixels) => {
            let image = if passthrough {
                PdfStream {
                    data: join(&parsed.idat).into_owned(),
                    params,
                }
            } else {
                let color_type = match header.color_type {
                    ColorType::Rgba => ColorType::Rgb,
                    ColorType::GrayAlpha => ColorType::Gray,
                    other => other,
                };
                match split_alpha(&pixels, header.color_type, header.bit_depth) {
                    Some((plane, _)) => {
                        compress_plane(&plane, header, color_type, header.bit_depth, level)
                    }
                    None => compress_plane(&pixels, header, color_type, header.bit_depth, level),
                }
            };
            (image, soft_mask(&pixels, &info, level))
        }
    };
    Ok(PdfImage {
        info,
        color_space,
        image,
        soft_mask,
        color_key,
        passthrough,
    })
}

/// The soft mask of decoded native pixels: the alpha channel, or palette
/// transparency expanded to 8-bit alpha.
fn soft_mask(pixels: &[u8], info: &ImageInfo, level: u8) -> Option<PdfStream> {
    let header = info.header;
    if let Some((_, alpha)) = split_alpha(pixels, header.color_type, header.bit_depth) {
        return Some(compress_plane(
            &alpha,
            header,
            ColorType::Gray,
            header.bit_depth,
            level,
        ));
    }
    let Some(Transparency::Palette(table)) = &info.transparency else {
        return None;
    };
    let converter = crate::convert::Converter::new(
        &header,
        info.palette.as_deref(),
        info.transparency.as_ref(),
    );
    let row = header.row_bytes(header.width_px)?;
    let rgba = converter.convert(
        pixels.to_vec(),
        header.width_px,
        row,
        crate::OutputFormat::Rgba8,
    );
    debug_assert_ne!(table.as_slice(), []);
    let alpha: Vec<u8> = rgba.as_chunks::<4>().0.iter().map(|p| p[3]).collect();
    Some(compress_plane(
        &alpha,
        header,
        ColorType::Gray,
        BitDepth::Eight,
        level,
    ))
}

/// Filters (adaptively) and compresses one non-interlaced plane.
fn compress_plane(
    plane: &[u8],
    header: Header,
    color_type: ColorType,
    depth: BitDepth,
    level: u8,
) -> PdfStream {
    let plane_header = Header {
        color_type,
        bit_depth: depth,
        interlaced: false,
        ..header
    };
    PdfStream {
        data: compress_image(&plane_header, plane, FilterStrategy::Adaptive, level),
        params: PredictorParams::new(color_type.channels(), depth, header.width_px),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn split_alpha_handles_every_layout() {
        let (c, a) = split_alpha(&[1, 2, 3, 4, 5, 6, 7, 8], ColorType::Rgba, BitDepth::Eight)
            .expect("alpha");
        assert_eq!((c, a), (vec![1, 2, 3, 5, 6, 7], vec![4, 8]));
        let (c, a) =
            split_alpha(&[1, 2, 3, 4], ColorType::GrayAlpha, BitDepth::Sixteen).expect("alpha");
        assert_eq!((c, a), (vec![1, 2], vec![3, 4]));
        let (c, a) = split_alpha(
            &(0..8).collect::<Vec<u8>>(),
            ColorType::Rgba,
            BitDepth::Sixteen,
        )
        .expect("alpha");
        assert_eq!((c, a), (vec![0, 1, 2, 3, 4, 5], vec![6, 7]));
        assert!(split_alpha(&[0; 3], ColorType::Rgb, BitDepth::Eight).is_none());
    }
}
