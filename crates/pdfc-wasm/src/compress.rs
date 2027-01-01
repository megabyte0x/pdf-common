//! Making files smaller.

use pdfc_compress::{CompressOptions, FontPolicy, ImagePolicy, compress_with};
use pdfc_core::Document;

use crate::failure::Failure;
use crate::wire::Reader;

pub(crate) fn compress(request: &[u8]) -> Result<Vec<u8>, Failure> {
    let mut request = Reader::new(request);
    let (images, most, quality) = (request.u8()?, request.u32()?, request.u8()?);
    let fonts = request.flag()?;
    let pdf = request.rest();
    let images = match images {
        0 => ImagePolicy::Lossless,
        1 => ImagePolicy::Jpeg {
            max_edge: most,
            quality,
        },
        2 => ImagePolicy::Dpi {
            dpi: u16::try_from(most).unwrap_or(u16::MAX),
            quality,
        },
        _ => return Err(Failure::invalid("the request holds an unknown choice")),
    };
    let options = CompressOptions {
        images,
        fonts: FontPolicy {
            dedupe: fonts,
            subset: fonts,
        },
    };
    compress_with(pdf, &options)
        .map(|compressed| compressed.bytes)
        .map_err(|error| match Document::load(pdf) {
            Ok(pdf) if pdf.is_encrypted() || pdf.was_encrypted() => Failure::encrypted(),
            _ => error.into(),
        })
}
