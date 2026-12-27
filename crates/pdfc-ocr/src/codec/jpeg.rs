//! JPEG decoding to grayscale (ITU-T T.81) via `pdfc-jpeg`.
//!
//! EXIF orientation tags are ignored, matching `pdfc-build::Builder::embed_jpeg`,
//! so OCR bounding boxes and embedded PDF images share the same coordinate space.

use crate::image::check_dimensions;
use crate::{GrayImage, Limits, OcrError};

/// Most scans accepted while decoding a JPEG (progressive files usually have ~10).
const MAX_SCANS: u32 = 64;
/// Upper bound on decoder working memory in bytes (2 GiB).
const MAX_MEMORY_CAP: u64 = 2 << 30;

pub(super) fn is_jpeg(data: &[u8]) -> bool {
    data.starts_with(&[0xFF, 0xD8, 0xFF])
}

pub(super) fn decode(data: &[u8], limits: &Limits) -> Result<GrayImage, OcrError> {
    let info = pdfc_jpeg::read_info(data).map_err(|_| OcrError::Invalid("JPEG header"))?;
    let w = u32::from(info.width);
    let h = u32::from(info.height);
    check_dimensions(w, h, limits)?;

    if info.bits_per_component != 8 {
        return Err(OcrError::Unsupported("12-bit JPEG"));
    }
    if !matches!(info.components, 1 | 3) {
        return Err(OcrError::Unsupported("CMYK JPEG"));
    }

    let options = pdfc_jpeg::DecodeOptions {
        format: pdfc_jpeg::OutputFormat::Gray8,
        strict: false,
        limits: pdfc_jpeg::Limits {
            max_pixels: limits.image_pixels_max,
            max_scans: MAX_SCANS,
            max_memory_bytes: limits
                .image_pixels_max
                .saturating_mul(8)
                .min(MAX_MEMORY_CAP),
            ..pdfc_jpeg::Limits::default()
        },
        ..pdfc_jpeg::DecodeOptions::default()
    };

    let decoded = pdfc_jpeg::decode(data, &options).map_err(OcrError::Jpeg)?;
    if decoded.width != w || decoded.height != h {
        return Err(OcrError::Invalid("JPEG dimensions"));
    }
    GrayImage::from_luma(w, h, decoded.pixels, limits)
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests {
    use crate::{Limits, OcrError, decode_image};
    use pdfc_jpeg::{EncodeOptions, PixelFormat, encode};

    #[test]
    fn gray_half_black_half_white() {
        let mut pixels = vec![0u8; 16 * 8];
        for y in 0..8 {
            for x in 8..16 {
                pixels[y * 16 + x] = 255;
            }
        }
        let jpeg = encode(
            &pixels,
            16,
            8,
            PixelFormat::Gray8,
            &EncodeOptions::default(),
        )
        .unwrap();
        let img = decode_image(&jpeg, &Limits::default()).unwrap();
        assert_eq!((img.width(), img.height()), (16, 8));

        let mut left_sum: u32 = 0;
        let mut right_sum: u32 = 0;
        for y in 0..8 {
            for x in 0..8 {
                left_sum += u32::from(img.get(x, y));
            }
            for x in 8..16 {
                right_sum += u32::from(img.get(x, y));
            }
        }
        assert!(left_sum / 64 < 64, "left mean {}", left_sum / 64);
        assert!(right_sum / 64 > 192, "right mean {}", right_sum / 64);
    }

    #[test]
    fn rgb_white_decodes_bright() {
        let pixels = vec![255u8; 8 * 8 * 3];
        let jpeg = encode(&pixels, 8, 8, PixelFormat::Rgb8, &EncodeOptions::default()).unwrap();
        let img = decode_image(&jpeg, &Limits::default()).unwrap();
        assert_eq!((img.width(), img.height()), (8, 8));
        assert!(img.pixels().iter().all(|&p| p >= 250));
    }

    #[test]
    fn dimension_and_pixel_limits() {
        let side_limits = Limits {
            image_side_max: 16,
            ..Limits::default()
        };
        let ok_side = encode(
            &[128u8; 16],
            16,
            1,
            PixelFormat::Gray8,
            &EncodeOptions::default(),
        )
        .unwrap();
        assert!(decode_image(&ok_side, &side_limits).is_ok());

        let bad_side = encode(
            &[128u8; 17],
            17,
            1,
            PixelFormat::Gray8,
            &EncodeOptions::default(),
        )
        .unwrap();
        assert_eq!(
            decode_image(&bad_side, &side_limits),
            Err(OcrError::LimitExceeded {
                what: "image width",
                value: 17,
                limit: 16,
            })
        );

        let pixel_limits = Limits {
            image_pixels_max: 64,
            ..Limits::default()
        };
        let ok_px = encode(
            &[128u8; 64],
            8,
            8,
            PixelFormat::Gray8,
            &EncodeOptions::default(),
        )
        .unwrap();
        assert!(decode_image(&ok_px, &pixel_limits).is_ok());

        let bad_px = encode(
            &[128u8; 72],
            8,
            9,
            PixelFormat::Gray8,
            &EncodeOptions::default(),
        )
        .unwrap();
        assert_eq!(
            decode_image(&bad_px, &pixel_limits),
            Err(OcrError::LimitExceeded {
                what: "image pixel count",
                value: 72,
                limit: 64,
            })
        );
    }

    #[test]
    fn truncated_and_bad_signatures() {
        let pixels = vec![200u8; 16 * 16];
        let jpeg = encode(
            &pixels,
            16,
            16,
            PixelFormat::Gray8,
            &EncodeOptions::default(),
        )
        .unwrap();
        assert!(decode_image(&jpeg[..20], &Limits::default()).is_err());
        assert!(decode_image(b"\xFF\xD8\xFF", &Limits::default()).is_err());
        assert!(matches!(
            decode_image(b"GIF89a", &Limits::default()),
            Err(OcrError::Unsupported(_))
        ));
    }
}
