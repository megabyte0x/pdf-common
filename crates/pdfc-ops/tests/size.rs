//! Size analysis: exact per-category stored-byte totals, category
//! precedence, structural-stream exclusion and every rejection rule.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::{
    PageSpec, add_dangling_entry, append_incremental_update, break_startxref, corrupt_entry_offset,
    dict, encrypt_with_empty_password, encrypt_with_unknown_password, flat_document, flat_pdf, md5,
    mismatch_entry_generation, name, rich_pdf,
};
use pdfc_core::{Dictionary, Document, Object, Stream, XrefRecovery};
use pdfc_ops::size::{SizeAnalysis, SizeError, analyze_document, analyze_pdf};

fn expect_unsupported(bytes: &[u8]) {
    match analyze_pdf(bytes) {
        Err(SizeError::Unsupported(message)) => assert_ne!(message, ""),
        other => panic!("expected Unsupported, got {other:?}"),
    }
}

#[test]
fn md5_helper_matches_rfc_1321_vectors() {
    // RFC 1321, appendix A.5 test suite.
    let hex = |bytes: [u8; 16]| {
        use std::fmt::Write;
        bytes.iter().fold(String::new(), |mut out, b| {
            write!(out, "{b:02x}").unwrap();
            out
        })
    };
    assert_eq!(hex(md5(b"")), "d41d8cd98f00b204e9800998ecf8427e");
    assert_eq!(hex(md5(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
    assert_eq!(
        hex(md5(
            b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"
        )),
        "57edf4a22be3c955ac49da2e2107b67a"
    );
}

#[test]
fn rich_document_has_exact_category_totals() {
    let rich = rich_pdf("size", "1.7", false);
    let analysis = analyze_pdf(&rich.bytes).unwrap();
    assert_eq!(
        analysis,
        SizeAnalysis {
            pages: 3,
            images: rich.sizes.images,
            fonts: rich.sizes.fonts,
            page_content: rich.sizes.page_content,
            metadata: rich.sizes.metadata,
            other_streams: rich.sizes.other,
        }
    );
}

#[test]
fn object_and_xref_streams_are_excluded() {
    let classic = rich_pdf("size", "1.7", false);
    let modern = rich_pdf("size", "1.7", true);
    // The compact file really does contain structural streams...
    let doc = Document::load(&modern.bytes).unwrap();
    let structural: Vec<&[u8]> = doc
        .objects
        .values()
        .filter_map(|o| o.as_stream().ok())
        .filter_map(|s| s.dict.type_name())
        .filter(|t| matches!(*t, b"ObjStm" | b"XRef"))
        .collect();
    assert!(structural.contains(&b"ObjStm".as_slice()));
    assert!(structural.contains(&b"XRef".as_slice()));
    // ...and they are not counted anywhere.
    assert_eq!(
        analyze_pdf(&modern.bytes).unwrap(),
        analyze_pdf(&classic.bytes).unwrap()
    );
}

#[test]
fn stored_not_decoded_lengths_are_counted() {
    let mut doc = flat_document("1.7", &[PageSpec::new("", [0, 0, 10, 10], None)]);
    let page = doc.page_ids()[0];
    let mut stream = Stream::new(Dictionary::new(), vec![b'A'; 10_000]);
    stream.compress(9);
    let stored = stream.content.len() as u64;
    assert!(stored < 10_000);
    let content = doc.add_object(stream);
    doc.get_dictionary_mut(page)
        .unwrap()
        .set("Contents", Object::Reference(content));
    let analysis = analyze_pdf(&doc.save()).unwrap();
    assert_eq!(analysis.page_content, stored);
    // The original empty content stream is now orphaned: "other", 0 bytes.
    assert_eq!(analysis.other_streams, 0);
}

/// One stream per precedence level, each claimed by every later category
/// too: images > metadata > fonts > page content > other.
#[test]
fn category_precedence_is_images_metadata_fonts_content_other() {
    let mut doc = flat_document("1.7", &[PageSpec::new("", [0, 0, 10, 10], None)]);
    let page = doc.page_ids()[0];
    let image_meta = doc.add_object(Stream::new(
        dict([("Subtype", name("Image")), ("Type", name("Metadata"))]),
        vec![1; 11],
    ));
    let meta_font = doc.add_object(Stream::new(dict([("Type", name("Metadata"))]), vec![2; 22]));
    let font_content = doc.add_object(Stream::new(Dictionary::new(), vec![3; 33]));
    let content_only = doc.add_object(Stream::new(Dictionary::new(), vec![4; 44]));
    let _orphan = doc.add_object(Stream::new(Dictionary::new(), vec![5; 55]));
    doc.add_object(dict([
        ("Type", name("FontDescriptor")),
        ("FontFile2", Object::Reference(image_meta)),
        ("FontFile3", Object::Reference(meta_font)),
    ]));
    doc.add_object(dict([
        ("Type", name("FontDescriptor")),
        ("FontFile", Object::Reference(font_content)),
    ]));
    doc.get_dictionary_mut(page).unwrap().set(
        "Contents",
        Object::Array(
            [image_meta, meta_font, font_content, content_only]
                .into_iter()
                .map(Object::Reference)
                .collect(),
        ),
    );
    let analysis = analyze_pdf(&doc.save()).unwrap();
    assert_eq!(
        analysis,
        SizeAnalysis {
            pages: 1,
            images: 11,
            metadata: 22,
            fonts: 33,
            page_content: 44,
            // The flat page's original (now unreferenced) content stream is empty.
            other_streams: 55,
        }
    );
}

/// Behaviour kept from the original analyzer: an indirect `/Contents`
/// array is not followed, and only top-level dictionaries are searched for
/// `/FontFile*` keys.
#[test]
fn indirect_contents_arrays_and_nested_descriptors_count_as_other() {
    let mut doc = flat_document("1.7", &[PageSpec::new("", [0, 0, 10, 10], None)]);
    let page = doc.page_ids()[0];
    let first = doc.add_object(Stream::new(Dictionary::new(), vec![b'q'; 7]));
    let second = doc.add_object(Stream::new(Dictionary::new(), vec![b'Q'; 9]));
    let array = doc.add_object(Object::Array(vec![
        Object::Reference(first),
        Object::Reference(second),
    ]));
    let font_file = doc.add_object(Stream::new(Dictionary::new(), vec![0; 13]));
    doc.add_object(dict([
        ("Type", name("Font")),
        (
            "FontDescriptor",
            Object::Dictionary(dict([("FontFile2", Object::Reference(font_file))])),
        ),
    ]));
    doc.get_dictionary_mut(page)
        .unwrap()
        .set("Contents", Object::Reference(array));
    let analysis = analyze_pdf(&doc.save()).unwrap();
    assert_eq!(analysis.page_content, 0);
    assert_eq!(analysis.fonts, 0);
    assert_eq!(analysis.other_streams, 7 + 9 + 13);
}

#[test]
fn page_count_follows_the_page_tree() {
    for count in [1, 2, 17, 64] {
        let analysis = analyze_pdf(&flat_pdf("n", "1.4", count)).unwrap();
        assert_eq!(analysis.pages, count as u64);
        let text_len: u64 = (1..=count)
            .map(|n| common::content_text("n", n).len() as u64)
            .sum();
        assert_eq!(analysis.page_content, text_len);
        assert_eq!(analysis.images + analysis.fonts + analysis.metadata, 0);
        assert_eq!(analysis.other_streams, 0);
    }
}

#[test]
fn a_document_without_a_catalog_has_zero_pages() {
    let mut doc = Document::with_version("1.7");
    doc.add_object(Stream::new(Dictionary::new(), vec![0; 5]));
    doc.add_object(dict([("Type", name("Pages"))]));
    let analysis = analyze_pdf(&doc.save()).unwrap();
    assert_eq!(analysis.pages, 0);
    assert_eq!(analysis.other_streams, 5);
}

#[test]
fn analyze_document_matches_analyze_pdf() {
    let rich = rich_pdf("doc", "1.6", true);
    let doc = Document::load(&rich.bytes).unwrap();
    assert_eq!(
        analyze_document(&doc).unwrap(),
        analyze_pdf(&rich.bytes).unwrap()
    );
}

#[test]
fn an_unsaved_in_memory_document_fails_accounting() {
    // No cross-reference entries describe its objects.
    let doc = flat_document("1.7", &[PageSpec::new("x", [0, 0, 1, 1], None)]);
    assert!(matches!(
        analyze_document(&doc),
        Err(SizeError::Unsupported(_))
    ));
}

#[test]
fn rejects_documents_decrypted_with_the_empty_password() {
    let mut doc = rich_pdf("enc", "1.7", false).bytes;
    let mut loaded = Document::load(&doc).unwrap();
    encrypt_with_empty_password(&mut loaded);
    doc = loaded.save();
    let reloaded = Document::load(&doc).unwrap();
    assert!(!reloaded.is_encrypted());
    assert!(reloaded.was_encrypted());
    expect_unsupported(&doc);
}

#[test]
fn rejects_incremental_updates() {
    for modern in [false, true] {
        let bytes = append_incremental_update(&rich_pdf("inc", "1.7", modern).bytes);
        let doc = Document::load(&bytes).unwrap();
        assert_eq!(doc.xref_section_count, 2);
        assert!(doc.xref_recovery.is_none());
        expect_unsupported(&bytes);
    }
}

#[test]
fn rejects_rebuilt_cross_reference_data() {
    let bytes = break_startxref(&rich_pdf("rebuilt", "1.7", false).bytes);
    let doc = Document::load(&bytes).unwrap();
    assert!(matches!(
        doc.xref_recovery,
        Some(XrefRecovery::Rebuilt { .. })
    ));
    expect_unsupported(&bytes);
}

#[test]
fn rejects_repaired_cross_reference_entries() {
    let bytes = corrupt_entry_offset(&flat_pdf("repair", "1.7", 2), 2);
    let doc = Document::load(&bytes).unwrap();
    assert!(matches!(
        doc.xref_recovery,
        Some(XrefRecovery::RepairedEntries { repaired: 1 })
    ));
    expect_unsupported(&bytes);
}

#[test]
fn rejects_entries_without_a_loaded_object() {
    let bytes = add_dangling_entry(&flat_pdf("dangling", "1.7", 2));
    let doc = Document::load(&bytes).unwrap();
    assert!(doc.xref_recovery.is_none());
    assert_eq!(doc.xref_section_count, 1);
    match analyze_pdf(&bytes) {
        Err(SizeError::Unsupported(message)) => {
            assert!(message.contains("cross-reference entries"), "{message}");
        }
        other => panic!("expected accounting rejection, got {other:?}"),
    }
}

#[test]
fn rejects_entries_with_the_wrong_generation() {
    let bytes = mismatch_entry_generation(&flat_pdf("gen", "1.7", 2), 2);
    assert!(Document::load(&bytes).unwrap().xref_recovery.is_none());
    expect_unsupported(&bytes);
}

#[test]
fn invalid_input_is_reported_as_invalid() {
    for bytes in [
        &b""[..],
        b"not a PDF",
        b"%PDF-1.7",
        b"%PDF-1.7\n%%EOF\n",
        &[0xFF; 64],
    ] {
        match analyze_pdf(bytes) {
            Err(error @ SizeError::Invalid(_)) => {
                assert_ne!(error.to_string(), "");
                assert!(std::error::Error::source(&error).is_some());
            }
            other => panic!("expected Invalid for {bytes:?}, got {other:?}"),
        }
    }
}

#[test]
fn unsupported_error_displays_its_message_and_has_no_source() {
    let mut doc = flat_document("1.7", &[PageSpec::new("x", [0, 0, 1, 1], None)]);
    encrypt_with_unknown_password(&mut doc);
    let bytes = doc.save();
    assert!(Document::load(&bytes).unwrap().is_encrypted());
    let error = analyze_pdf(&bytes).unwrap_err();
    assert!(matches!(error, SizeError::Unsupported(_)));
    assert!(error.to_string().contains("encrypted"));
    assert!(std::error::Error::source(&error).is_none());
}
