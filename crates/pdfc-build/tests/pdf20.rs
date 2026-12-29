//! The builder's PDF 2.0 mode.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use pdfc_build::{Builder, Font, StandardFont};
use pdfc_core::Document;

fn build(pdf20: bool) -> Vec<u8> {
    let mut builder = Builder::new();
    if pdf20 {
        builder.pdf20().unwrap();
    }
    builder.info("Title", "Übersicht 2026").unwrap();
    builder.info("Author", "Ada").unwrap();
    let page = builder.add_page(300., 200.).unwrap();
    let font = Font::from(StandardFont::Helvetica);
    builder
        .text(page, &font, 12., [20., 150.], [0., 0., 0.], "Hello")
        .unwrap();
    builder.save().unwrap()
}

#[test]
fn a_20_document_follows_the_20_rules() {
    let bytes = build(true);
    assert!(bytes.starts_with(b"%PDF-2.0\n"));
    let doc = Document::load(&bytes).unwrap();
    // A file identifier is required.
    let id = doc.trailer.get(b"ID").unwrap().as_array().unwrap();
    assert_eq!(id.len(), 2);
    // Metadata is XMP; Info held nothing but deprecated keys and is gone.
    assert!(!doc.trailer.has(b"Info"));
    let xmp = String::from_utf8(pdfc_ops::metadata::read_xmp(&doc).unwrap()).unwrap();
    assert!(xmp.contains("Übersicht 2026") && xmp.contains("Ada"));
    // The standard font carries widths and a descriptor.
    let fonts: Vec<_> = doc
        .objects
        .values()
        .filter_map(|o| o.as_dict().ok())
        .filter(|d| d.has_type(b"Font"))
        .collect();
    assert_eq!(fonts.len(), 1);
    for key in [b"FirstChar".as_slice(), b"LastChar", b"Widths"] {
        assert!(fonts[0].has(key));
    }
    let descriptor = fonts[0]
        .get(b"FontDescriptor")
        .unwrap()
        .as_reference()
        .unwrap();
    assert!(
        doc.get_dictionary(descriptor)
            .unwrap()
            .has_type(b"FontDescriptor")
    );
    // Nothing retired is in the file.
    for object in doc.objects.values() {
        if let Ok(dict) = object.as_dict() {
            assert!(!dict.has(b"ProcSet"));
        }
    }
    assert_eq!(pdfc_text::extract_text(&doc, 1).unwrap().trim(), "Hello");
}

#[test]
fn the_default_document_is_unchanged() {
    let bytes = build(false);
    assert!(bytes.starts_with(b"%PDF-1.7\n"));
    let doc = Document::load(&bytes).unwrap();
    assert!(!doc.trailer.has(b"ID"));
    let info = pdfc_ops::metadata::read_info(&doc);
    assert_eq!(info["Title"], "Übersicht 2026");
    assert!(doc.catalog().unwrap().get(b"Metadata").is_err());
    let font = doc
        .objects
        .values()
        .filter_map(|o| o.as_dict().ok())
        .find(|d| d.has_type(b"Font"))
        .unwrap();
    assert!(!font.has(b"Widths") && !font.has(b"FontDescriptor"));
    // Saving the same input twice gives the same bytes.
    assert_eq!(bytes, build(false));
    assert_eq!(build(true), build(true));
}

#[test]
fn the_version_is_declared_before_the_first_page() {
    let mut builder = Builder::new();
    builder.add_page(100., 100.).unwrap();
    assert!(builder.pdf20().is_err());
    // PDF/UA-2 output is PDF 2.0, so it follows the same rules: the title
    // is XMP, and the Info dictionary that used to repeat it is gone.
    let mut builder = Builder::new();
    builder
        .start_tagging(pdfc_build::UaPart::Ua2, "Tagged title", "en")
        .unwrap();
    builder.add_page(100., 100.).unwrap();
    let bytes = builder.save().unwrap();
    let doc = Document::load(&bytes).unwrap();
    assert_eq!(doc.effective_version(), "2.0");
    assert!(doc.trailer.has(b"ID") && !doc.trailer.has(b"Info"));
    let xmp = String::from_utf8(pdfc_ops::metadata::read_xmp(&doc).unwrap()).unwrap();
    assert!(xmp.contains("Tagged title"));
}
