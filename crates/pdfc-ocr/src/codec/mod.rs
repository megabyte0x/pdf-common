//! Image file decoding to grayscale.

mod jpeg;
mod png;
mod pnm;

use crate::{GrayImage, Limits, OcrError};

/// Decodes a PNG, JPEG or PGM/PPM/PBM (binary or ASCII) file to grayscale.
/// Colour is converted with the Rec. 601 luma weights and transparency is
/// composited over white. EXIF orientation tags in JPEG files are ignored so
/// that decoded pixel coordinates match PDF `/DCTDecode` image embedding.
///
/// # Errors
/// [`OcrError::Unsupported`] for other formats, and the usual errors for
/// damaged or oversized files.
pub fn decode_image(data: &[u8], limits: &Limits) -> Result<GrayImage, OcrError> {
    if data.starts_with(png::SIGNATURE) {
        png::decode(data, limits)
    } else if jpeg::is_jpeg(data) {
        jpeg::decode(data, limits)
    } else if data.len() >= 2 && data[0] == b'P' && (b'1'..=b'6').contains(&data[1]) {
        pnm::decode(data, limits)
    } else {
        Err(OcrError::Unsupported(
            "image format (PNG, JPEG and PNM are supported)",
        ))
    }
}
