//! Independent reader checks for authored and compressed documents.
#![allow(clippy::unwrap_used)]
use pdfc_build::{Builder, StandardFont};
use pdfc_compress::{Policy, compress};

#[test]
fn lopdf_reads_text_after_copy_and_overlay() {
    let mut pdf = Builder::new();
    let p = pdf.add_page(595., 842.).unwrap();
    pdf.text(
        p,
        &StandardFont::Helvetica.into(),
        12.,
        [72., 760.],
        [0.; 3],
        "Original",
    )
    .unwrap();
    let bytes = pdf.save().unwrap();
    let mut loaded = Builder::load(&bytes).unwrap();
    let copy = loaded.copy_page(&bytes, 0).unwrap();
    loaded
        .text(
            copy,
            &StandardFont::Courier.into(),
            10.,
            [72., 700.],
            [0.; 3],
            "Overlay",
        )
        .unwrap();
    let bytes = loaded.save().unwrap();
    let parsed = lopdf::Document::load_mem(&bytes).unwrap();
    let first = parsed.extract_text(&[1]).unwrap();
    let second = parsed.extract_text(&[2]).unwrap();
    assert!(first.contains("Original") && !first.contains("Overlay"));
    assert!(second.contains("Original") && second.contains("Overlay"));
}

#[test]
fn independent_jpeg_decoder_reads_downsampled_image() {
    let bytes = pdfc_bench::image_pdf(512, 256);
    let out = compress(
        &bytes,
        Policy::Jpeg {
            max_edge: 128,
            quality: 75,
        },
    )
    .unwrap();
    let parsed = lopdf::Document::load_mem(&out).unwrap();
    let stream = parsed
        .objects
        .values()
        .find_map(|o| o.as_stream().ok().filter(|s| s.dict.has(b"ColorSpace")))
        .unwrap();
    let cursor = zune_core::bytestream::ZCursor::new(stream.content.as_slice());
    let mut decoder = zune_jpeg::JpegDecoder::new(cursor);
    assert_eq!(decoder.decode().unwrap().len(), 128 * 64 * 3);
    let info = decoder.info().unwrap();
    assert_eq!((info.width, info.height), (128, 64));
}

#[test]
fn lopdf_extracts_every_slide_title() {
    let bytes = pdfc_bench::pptx_decks::text_deck().write().unwrap();
    let out = pdfc_office::convert(&bytes).unwrap();
    let parsed = lopdf::Document::load_mem(&out).unwrap();
    assert_eq!(parsed.get_pages().len(), 50);
    for num in 1..=50 {
        assert!(
            parsed
                .extract_text(&[num])
                .unwrap()
                .contains(&format!("Slide {num}: Quarterly update"))
        );
    }
}
