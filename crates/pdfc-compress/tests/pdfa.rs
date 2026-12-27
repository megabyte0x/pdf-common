//! Positive, one-rule-negative, preservation and archival tests for the
//! closed PDF/A-2b subset.
#![allow(clippy::unwrap_used)]
#[path = "../../pdfc-font/tests/common/mod.rs"]
mod common;

use pdfc_build::{Builder, StandardFont};
use pdfc_compress::{
    ATTACHMENT_BYTES_MAX, ATTACHMENTS_MAX, AfRelationship, Attachment, PdfAProfile, PdfARule,
    archive_pages, archive_pages_as, convert_pdfa, convert_pdfa_2b, pdfa_2b_xmp, pdfa_xmp,
    preflight_pdfa,
};
use pdfc_core::{Dictionary, Document, Object};
use pdfc_ops::{doc, metadata};

const ICC_V2: &[u8] = include_bytes!("../../pdfc-color/tests/data/v2.icc");
const ICC_V4: &[u8] = include_bytes!("../../pdfc-color/tests/data/v4.icc");

fn rgb_png(w: u32, h: u32) -> Vec<u8> {
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            rgb.extend_from_slice(&[(x * 4) as u8, (y * 8) as u8, 180]);
        }
    }
    pdfc_png::encode(
        &rgb,
        w,
        h,
        &pdfc_png::EncodeOptions::new(pdfc_png::ColorType::Rgb),
    )
    .unwrap()
}

fn rgba_png(w: u32, h: u32) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            rgba.extend_from_slice(&[220, (x * 6) as u8, (y * 6) as u8, 128]);
        }
    }
    pdfc_png::encode(
        &rgba,
        w,
        h,
        &pdfc_png::EncodeOptions::new(pdfc_png::ColorType::Rgba),
    )
    .unwrap()
}

fn rgb_jpeg(w: u32, h: u32) -> Vec<u8> {
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            rgb.extend_from_slice(&[40, (x * 8) as u8, (y * 8) as u8]);
        }
    }
    pdfc_jpeg::encode(
        &rgb,
        w,
        h,
        pdfc_jpeg::PixelFormat::Rgb8,
        &pdfc_jpeg::EncodeOptions {
            quality: 90,
            ..Default::default()
        },
    )
    .unwrap()
}

fn embedded_rgb_source(use_cff: bool) -> Vec<u8> {
    let font_bytes = if use_cff {
        common::sample_cff()
    } else {
        common::sample_truetype().build()
    };
    let mut b = Builder::new();
    let p = b.add_page(200.0, 200.0).unwrap();
    let font = b.embed_font(&font_bytes, "AVÅ").unwrap();
    b.rectangle(p, [10.0, 10.0, 180.0, 180.0], [0.95, 0.96, 0.98], true)
        .unwrap();
    b.line(p, [10.0, 10.0], [190.0, 190.0], 2.0, [0.1, 0.2, 0.8])
        .unwrap();
    b.text(p, &font, 24.0, [24.0, 140.0], [0.1, 0.1, 0.1], "AVÅ")
        .unwrap();
    let png = b.embed_png(&rgb_png(16, 16)).unwrap();
    b.graphic(p, &png, [24.0, 24.0, 48.0, 48.0]).unwrap();
    let jpg = b.embed_jpeg(&rgb_jpeg(16, 16)).unwrap();
    b.graphic(p, &jpg, [96.0, 24.0, 48.0, 48.0]).unwrap();
    b.save().unwrap()
}

fn valid_pdfa_2b() -> Vec<u8> {
    let src = embedded_rgb_source(false);
    let xmp = pdfa_2b_xmp(Some("Archive Sample"), Some("pdfc-compress"));
    convert_pdfa_2b(&src, ICC_V2, &xmp).unwrap()
}

fn mutate_compliant(edit: impl FnOnce(&mut Document<'_>)) -> Vec<u8> {
    let base = valid_pdfa_2b();
    let mut pdf = Document::load(&base).unwrap();
    edit(&mut pdf);
    pdf.save()
}

#[test]
fn convert_pdfa_2b_truetype_and_cff_preserve_text_and_pixels() {
    for (use_cff, icc) in [(false, ICC_V2), (true, ICC_V4)] {
        let src = embedded_rgb_source(use_cff);
        // Also test plain XMP without pdfaid (auto-injected by convert_pdfa_2b).
        let xmp = if use_cff {
            let mut info_doc = Document::with_version("1.7");
            metadata::set_info(&mut info_doc, "Title", Some("CFF Sample"));
            metadata::xmp_from_info(&info_doc)
        } else {
            pdfa_2b_xmp(Some("TrueType Sample"), Some("pdfc-compress"))
        };

        let before_report = preflight_pdfa(&src, PdfAProfile::PdfA2b).unwrap();
        assert!(!before_report.is_compliant());
        assert!(
            before_report
                .findings
                .iter()
                .any(|f| f.rule == PdfARule::FileId)
        );
        assert!(
            before_report
                .findings
                .iter()
                .any(|f| f.rule == PdfARule::Metadata)
        );
        assert!(
            before_report
                .findings
                .iter()
                .any(|f| f.rule == PdfARule::OutputIntent)
        );

        let out = convert_pdfa_2b(&src, icc, &xmp).unwrap();
        // Conversion never falls back to a smaller non-compliant original.
        assert!(out.len() > src.len());

        let report = preflight_pdfa(&out, PdfAProfile::PdfA2b).unwrap();
        assert!(
            report.is_compliant(),
            "unexpected findings for use_cff={use_cff}: {:?}",
            report.findings
        );

        let before_doc = doc::open_bounded(&src).unwrap();
        let after_doc = doc::open_bounded(&out).unwrap();
        assert_eq!(after_doc.version, "1.7");
        assert!(after_doc.trailer.has(b"ID"));
        assert!(!after_doc.trailer.has(b"Info"));

        // Exact text and glyph-origin preservation.
        assert_eq!(
            pdfc_text::extract_text(&before_doc, 1).unwrap(),
            pdfc_text::extract_text(&after_doc, 1).unwrap()
        );
        let g_before = pdfc_text::extract_page(&before_doc, 1).unwrap();
        let g_after = pdfc_text::extract_page(&after_doc, 1).unwrap();
        assert_eq!(g_before.len(), g_after.len());
        for (a, b) in g_before.iter().zip(&g_after) {
            assert_eq!(a.text, b.text);
            assert_eq!(a.matrix, b.matrix);
        }

        // Exact pixel preservation.
        let px_before = pdfc_render::render_page(&before_doc, 1, 1.0).unwrap();
        let px_after = pdfc_render::render_page(&after_doc, 1, 1.0).unwrap();
        assert_eq!(px_before.width(), px_after.width());
        assert_eq!(px_before.height(), px_after.height());
        assert_eq!(px_before.data(), px_after.data());

        // Re-converting an already compliant file stays compliant cleanly.
        let reconverted =
            convert_pdfa_2b(&out, ICC_V2, &pdfa_2b_xmp(Some("Reconverted"), None)).unwrap();
        assert!(
            preflight_pdfa(&reconverted, PdfAProfile::PdfA2b)
                .unwrap()
                .is_compliant()
        );
    }
}

#[test]
fn one_rule_negative_header_and_file_id_and_encryption() {
    // 1. Unsupported header version %PDF-1.3.
    let bad_version = mutate_compliant(|pdf| {
        pdf.version = "1.3".to_owned();
    });
    let report = preflight_pdfa(&bad_version, PdfAProfile::PdfA2b).unwrap();
    assert!(report.findings.iter().any(|f| f.rule == PdfARule::Header));

    // 2. Missing 4-byte binary marker comment.
    let mut no_binary = valid_pdfa_2b();
    let nl = no_binary.iter().position(|&b| b == b'\n').unwrap();
    no_binary[nl + 2..nl + 6].copy_from_slice(b"ABCD");
    let report = preflight_pdfa(&no_binary, PdfAProfile::PdfA2b).unwrap();
    assert!(report.findings.iter().any(|f| f.rule == PdfARule::Header));

    // 3. Missing trailer /ID.
    let no_id = mutate_compliant(|pdf| {
        pdf.trailer.remove(b"ID");
    });
    let report = preflight_pdfa(&no_id, PdfAProfile::PdfA2b).unwrap();
    assert!(report.findings.iter().any(|f| f.rule == PdfARule::FileId));

    // 4. Protected (encrypted) file rejected by both preflight and convert.
    let mut settings = pdfc_core::EncryptionSettings::aes256(b"", b"owner");
    settings.permissions = pdfc_core::Permissions::NONE;
    let encrypted = Document::load(&valid_pdfa_2b())
        .unwrap()
        .save_encrypted(&settings)
        .unwrap();
    let report = preflight_pdfa(&encrypted, PdfAProfile::PdfA2b).unwrap();
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.rule == PdfARule::Encryption)
    );
    assert!(matches!(
        convert_pdfa_2b(&encrypted, ICC_V2, &pdfa_2b_xmp(None, None)),
        Err(pdfc_ops::OpsError::Unsupported(_))
    ));
}

#[test]
fn one_rule_negative_metadata_and_info_consistency() {
    // 1. Compressed /Metadata stream is forbidden by ISO 19005-2 §6.6.2.2.
    let compressed_meta = mutate_compliant(|pdf| {
        let meta_id = pdf
            .catalog()
            .unwrap()
            .get(b"Metadata")
            .unwrap()
            .as_reference()
            .unwrap();
        let s = pdf
            .get_object_mut(meta_id)
            .unwrap()
            .as_stream_mut()
            .unwrap();
        s.compress(6);
    });
    let report = preflight_pdfa(&compressed_meta, PdfAProfile::PdfA2b).unwrap();
    assert!(report.findings.iter().any(|f| f.rule == PdfARule::Metadata));

    // 2. Wrong pdfaid:part (1 instead of 2).
    let wrong_part = mutate_compliant(|pdf| {
        let meta_id = pdf
            .catalog()
            .unwrap()
            .get(b"Metadata")
            .unwrap()
            .as_reference()
            .unwrap();
        let s = pdf
            .get_object_mut(meta_id)
            .unwrap()
            .as_stream_mut()
            .unwrap();
        let xml = String::from_utf8(s.content.to_vec()).unwrap().replace(
            "<pdfaid:part>2</pdfaid:part>",
            "<pdfaid:part>1</pdfaid:part>",
        );
        s.set_content(xml.into_bytes());
    });
    let report = preflight_pdfa(&wrong_part, PdfAProfile::PdfA2b).unwrap();
    assert!(report.findings.iter().any(|f| f.rule == PdfARule::Metadata));

    // 3. Mismatched /Info Title vs XMP dc:title.
    let mismatch_info = mutate_compliant(|pdf| {
        metadata::set_info(pdf, "Title", Some("Different Title"));
    });
    let report = preflight_pdfa(&mismatch_info, PdfAProfile::PdfA2b).unwrap();
    assert!(report.findings.iter().any(|f| f.rule == PdfARule::Metadata));

    // 4. Custom /Info key without XMP extension schema.
    let custom_info = mutate_compliant(|pdf| {
        metadata::set_info(pdf, "CustomField", Some("Secret"));
    });
    let report = preflight_pdfa(&custom_info, PdfAProfile::PdfA2b).unwrap();
    assert!(report.findings.iter().any(|f| f.rule == PdfARule::Metadata));

    // 5. Matching /Info Title IS accepted.
    let matching_info = mutate_compliant(|pdf| {
        metadata::set_info(pdf, "Title", Some("Archive Sample"));
    });
    let report = preflight_pdfa(&matching_info, PdfAProfile::PdfA2b).unwrap();
    assert!(report.is_compliant(), "{:?}", report.findings);
}

#[test]
fn one_rule_negative_output_intent_and_icc() {
    // 1. Missing OutputIntents.
    let no_intent = mutate_compliant(|pdf| {
        let root = pdf.trailer.get(b"Root").unwrap().as_reference().unwrap();
        pdf.get_dictionary_mut(root)
            .unwrap()
            .remove(b"OutputIntents");
        doc::remove_unused_objects(pdf);
    });
    let report = preflight_pdfa(&no_intent, PdfAProfile::PdfA2b).unwrap();
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.rule == PdfARule::OutputIntent)
    );

    // 2. Wrong OutputIntent subtype (/GTS_PDFX instead of /GTS_PDFA1).
    let wrong_subtype = mutate_compliant(|pdf| {
        let intent_id = pdf
            .catalog()
            .unwrap()
            .get(b"OutputIntents")
            .unwrap()
            .as_array()
            .unwrap()[0]
            .as_reference()
            .unwrap();
        pdf.get_dictionary_mut(intent_id)
            .unwrap()
            .set("S", Object::name("GTS_PDFX"));
    });
    let report = preflight_pdfa(&wrong_subtype, PdfAProfile::PdfA2b).unwrap();
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.rule == PdfARule::OutputIntent)
    );

    // 3. Corrupt ICC profile bytes inside DestOutputProfile.
    let corrupt_icc = mutate_compliant(|pdf| {
        let intent_id = pdf
            .catalog()
            .unwrap()
            .get(b"OutputIntents")
            .unwrap()
            .as_array()
            .unwrap()[0]
            .as_reference()
            .unwrap();
        let icc_id = pdf
            .get_dictionary(intent_id)
            .unwrap()
            .get(b"DestOutputProfile")
            .unwrap()
            .as_reference()
            .unwrap();
        let s = pdf.get_object_mut(icc_id).unwrap().as_stream_mut().unwrap();
        s.dict.remove(b"Filter");
        s.set_content(b"not an ICC profile".to_vec());
    });
    let report = preflight_pdfa(&corrupt_icc, PdfAProfile::PdfA2b).unwrap();
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.rule == PdfARule::OutputIntent)
    );
}

#[test]
fn one_rule_negative_fonts_and_missing_glyphs() {
    let xmp = pdfa_2b_xmp(None, None);

    // 1. Unembedded Standard 14 font rejected by preflight and convert.
    let mut b = Builder::new();
    let p = b.add_page(100.0, 100.0).unwrap();
    b.text(
        p,
        &StandardFont::Helvetica.into(),
        12.0,
        [10.0, 50.0],
        [0.0; 3],
        "Hello",
    )
    .unwrap();
    let unembedded = b.save().unwrap();
    let report = preflight_pdfa(&unembedded, PdfAProfile::PdfA2b).unwrap();
    assert!(report.findings.iter().any(|f| f.rule == PdfARule::Font));
    assert!(convert_pdfa_2b(&unembedded, ICC_V2, &xmp).is_err());

    // 2. Embedded font stripped of /FontFile2 rejected.
    let missing_program = mutate_compliant(|pdf| {
        let desc_id = pdf
            .objects
            .iter()
            .find_map(|(&id, o)| {
                o.as_dict()
                    .ok()
                    .filter(|d| d.has_type(b"FontDescriptor"))
                    .map(|_| id)
            })
            .unwrap();
        pdf.get_dictionary_mut(desc_id)
            .unwrap()
            .remove(b"FontFile2");
        doc::remove_unused_objects(pdf);
    });
    let report = preflight_pdfa(&missing_program, PdfAProfile::PdfA2b).unwrap();
    assert!(report.findings.iter().any(|f| f.rule == PdfARule::Font));

    // 3. Content stream referencing glyph ID out of range of embedded TrueType font.
    let missing_glyph = mutate_compliant(|pdf| {
        let page = pdf.page_ids()[0];
        let content_id = doc::content_ids(pdf, page)[0];
        let s = pdf
            .get_object_mut(content_id)
            .unwrap()
            .as_stream_mut()
            .unwrap();
        let mut raw = doc::decode_strict(s, 65536).unwrap();
        raw.extend_from_slice(b"\nq BT /F1 12 Tf 10 10 Td <FFFF> Tj ET Q\n");
        s.dict.remove(b"Filter");
        s.set_content(raw);
    });
    let report = preflight_pdfa(&missing_glyph, PdfAProfile::PdfA2b).unwrap();
    assert!(report.findings.iter().any(|f| f.rule == PdfARule::Font));
}

#[test]
fn one_rule_negative_actions_annotations_cmyk_transparency_and_filters() {
    let xmp = pdfa_2b_xmp(None, None);

    // 1. Catalog /OpenAction.
    let with_action = mutate_compliant(|pdf| {
        let action = pdf.add_object(Dictionary::from_iter([
            ("Type", Object::name("Action")),
            ("S", Object::name("URI")),
            ("URI", Object::string_literal("https://example.invalid")),
        ]));
        let root = pdf.trailer.get(b"Root").unwrap().as_reference().unwrap();
        pdf.get_dictionary_mut(root)
            .unwrap()
            .set("OpenAction", Object::Reference(action));
    });
    let report = preflight_pdfa(&with_action, PdfAProfile::PdfA2b).unwrap();
    assert!(report.findings.iter().any(|f| f.rule == PdfARule::Action));
    assert!(convert_pdfa_2b(&with_action, ICC_V2, &xmp).is_err());

    // 2. Page annotation (/Annots).
    let with_annot = mutate_compliant(|pdf| {
        let annot = pdf.add_object(Dictionary::from_iter([
            ("Type", Object::name("Annot")),
            ("Subtype", Object::name("Text")),
            (
                "Rect",
                Object::Array(vec![0.into(), 0.into(), 20.into(), 20.into()]),
            ),
        ]));
        let page = pdf.page_ids()[0];
        pdf.get_dictionary_mut(page)
            .unwrap()
            .set("Annots", Object::Array(vec![Object::Reference(annot)]));
    });
    let report = preflight_pdfa(&with_annot, PdfAProfile::PdfA2b).unwrap();
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.rule == PdfARule::Annotation)
    );
    assert!(convert_pdfa_2b(&with_annot, ICC_V2, &xmp).is_err());

    // 3. DeviceCMYK operator in content stream (k).
    let with_cmyk = mutate_compliant(|pdf| {
        let page = pdf.page_ids()[0];
        let content_id = doc::content_ids(pdf, page)[0];
        let s = pdf
            .get_object_mut(content_id)
            .unwrap()
            .as_stream_mut()
            .unwrap();
        let mut raw = doc::decode_strict(s, 65536).unwrap();
        raw.extend_from_slice(b"\nq 0 0 0 1 k 0 0 10 10 re f Q\n");
        s.dict.remove(b"Filter");
        s.set_content(raw);
    });
    let report = preflight_pdfa(&with_cmyk, PdfAProfile::PdfA2b).unwrap();
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.rule == PdfARule::ColorSpace)
    );
    assert!(convert_pdfa_2b(&with_cmyk, ICC_V2, &xmp).is_err());

    // 4. Image transparency (/SMask) via RGBA PNG.
    let mut b = Builder::new();
    let p = b.add_page(100.0, 100.0).unwrap();
    let alpha_img = b.embed_png(&rgba_png(16, 16)).unwrap();
    b.graphic(p, &alpha_img, [0.0, 0.0, 100.0, 100.0]).unwrap();
    let with_alpha = b.save().unwrap();
    let report = preflight_pdfa(&with_alpha, PdfAProfile::PdfA2b).unwrap();
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.rule == PdfARule::Transparency)
    );
    assert!(convert_pdfa_2b(&with_alpha, ICC_V2, &xmp).is_err());

    // 5. ExtGState non-opaque alpha (/ca 0.5).
    let with_ext_alpha = mutate_compliant(|pdf| {
        let gs = pdf.add_object(Dictionary::from_iter([
            ("Type", Object::name("ExtGState")),
            ("ca", Object::Real(0.5)),
        ]));
        let page = pdf.page_ids()[0];
        let res = pdf
            .get_dictionary_mut(page)
            .unwrap()
            .get_mut(b"Resources")
            .unwrap()
            .as_dict_mut()
            .unwrap();
        res.set(
            "ExtGState",
            Dictionary::from_iter([("GS1", Object::Reference(gs))]),
        );
    });
    let report = preflight_pdfa(&with_ext_alpha, PdfAProfile::PdfA2b).unwrap();
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.rule == PdfARule::Transparency)
    );

    // 6. Disallowed LZWDecode filter.
    let with_lzw = mutate_compliant(|pdf| {
        let page = pdf.page_ids()[0];
        let content_id = doc::content_ids(pdf, page)[0];
        let s = pdf
            .get_object_mut(content_id)
            .unwrap()
            .as_stream_mut()
            .unwrap();
        s.dict.set("Filter", Object::name("LZWDecode"));
    });
    let report = preflight_pdfa(&with_lzw, PdfAProfile::PdfA2b).unwrap();
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.rule == PdfARule::StreamFilter)
    );

    // 7. Image /Interpolate true is disallowed in PDF/A-2b.
    let with_interpolate = mutate_compliant(|pdf| {
        let img_id = pdf
            .objects
            .iter()
            .find_map(|(&id, o)| {
                o.as_stream()
                    .ok()
                    .filter(|s| {
                        s.dict.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Image")
                    })
                    .map(|_| id)
            })
            .unwrap();
        pdf.get_object_mut(img_id)
            .unwrap()
            .as_stream_mut()
            .unwrap()
            .dict
            .set("Interpolate", Object::Boolean(true));
    });
    let report = preflight_pdfa(&with_interpolate, PdfAProfile::PdfA2b).unwrap();
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.rule == PdfARule::DisallowedConstruct)
    );

    // 8. External stream /F is forbidden.
    let with_external = mutate_compliant(|pdf| {
        let page = pdf.page_ids()[0];
        let content_id = doc::content_ids(pdf, page)[0];
        let s = pdf
            .get_object_mut(content_id)
            .unwrap()
            .as_stream_mut()
            .unwrap();
        s.dict.set("F", Object::string_literal("external.bin"));
    });
    let report = preflight_pdfa(&with_external, PdfAProfile::PdfA2b).unwrap();
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.rule == PdfARule::ExternalOrEmbeddedFile)
    );
}

#[test]
fn convert_and_archive_reject_invalid_icc_and_xmp_inputs() {
    let src = embedded_rgb_source(false);
    let good_xmp = pdfa_2b_xmp(None, None);

    assert!(convert_pdfa_2b(&src, b"", &good_xmp).is_err());
    assert!(convert_pdfa_2b(&src, b"bad icc", &good_xmp).is_err());
    assert!(convert_pdfa_2b(&src, ICC_V2, b"").is_err());
    assert!(convert_pdfa_2b(&src, ICC_V2, b"<not-xpacket/>").is_err());
    let wrong_part = String::from_utf8(good_xmp.clone()).unwrap().replace(
        "<pdfaid:part>2</pdfaid:part>",
        "<pdfaid:part>1</pdfaid:part>",
    );
    assert!(convert_pdfa_2b(&src, ICC_V2, wrong_part.as_bytes()).is_err());

    assert!(archive_pages(&src, 0, ICC_V2, &good_xmp).is_err());
    assert!(archive_pages(&src, 601, ICC_V2, &good_xmp).is_err());
    assert!(archive_pages(&src, 72, b"bad icc", &good_xmp).is_err());
    assert!(archive_pages(&src, 72, ICC_V2, b"").is_err());
}

#[test]
fn archive_pages_rasterizes_multipage_rotated_and_transparent_pdfs_to_pdfa_2b() {
    // Build a 2-page PDF with transparency (alpha PNG) and 90-degree rotation.
    // Direct convert_pdfa_2b rejects it due to transparency, whereas
    // archive_pages flattens and emits a verified PDF/A-2b document.
    let mut b = Builder::new();
    let p0 = b.add_page(100.0, 120.0).unwrap();
    let font = b
        .embed_font(&common::sample_truetype().build(), "AV")
        .unwrap();
    b.rectangle(p0, [0.0, 0.0, 100.0, 120.0], [0.9, 0.95, 1.0], true)
        .unwrap();
    let alpha = b.embed_png(&rgba_png(16, 16)).unwrap();
    b.graphic(p0, &alpha, [20.0, 20.0, 60.0, 60.0]).unwrap();
    b.text(p0, &font, 18.0, [16.0, 90.0], [0.1, 0.1, 0.1], "AV")
        .unwrap();

    let p1 = b.add_page(80.0, 160.0).unwrap();
    b.rotate(p1, 90).unwrap();
    b.rectangle(p1, [10.0, 10.0, 60.0, 140.0], [0.8, 0.2, 0.2], true)
        .unwrap();

    let src = b.save().unwrap();
    let xmp = pdfa_2b_xmp(Some("Raster Archive"), Some("pdfc-compress"));
    assert!(convert_pdfa_2b(&src, ICC_V2, &xmp).is_err());

    let archived = archive_pages(&src, 72, ICC_V2, &xmp).unwrap();
    let report = preflight_pdfa(&archived, PdfAProfile::PdfA2b).unwrap();
    assert!(report.is_compliant(), "{:?}", report.findings);

    let src_doc = doc::open_bounded(&src).unwrap();
    let arch_doc = doc::open_bounded(&archived).unwrap();
    assert_eq!(arch_doc.page_ids().len(), 2);

    // Visual page 2 was 80x160 rotated 90 degrees -> upright 160x80 MediaBox.
    let p2_media = arch_doc
        .get_dictionary(arch_doc.page_ids()[1])
        .unwrap()
        .get(b"MediaBox")
        .unwrap()
        .as_array()
        .unwrap();
    assert_eq!(p2_media[2].as_f64().unwrap() as i64, 160);
    assert_eq!(p2_media[3].as_f64().unwrap() as i64, 80);

    // Pixels of both archived pages match the rendered source pages.
    for page_num in [1u32, 2u32] {
        let expected = pdfc_render::render_page(&src_doc, page_num, 1.0).unwrap();
        let actual = pdfc_render::render_page(&arch_doc, page_num, 1.0).unwrap();
        assert_eq!(
            (actual.width(), actual.height()),
            (expected.width(), expected.height())
        );
        assert_eq!(actual.data(), expected.data());
    }
}

#[test]
fn one_rule_negative_additional_subset_checks_and_iccbased_extgstate_pass() {
    // 1. Valid ICCBased RGB color space and opaque Normal ExtGState PASS.
    let with_icc_and_gs = mutate_compliant(|pdf| {
        let icc = pdf.add_object(pdfc_core::Stream::new(
            Dictionary::from_iter([
                ("N", Object::Integer(3)),
                ("Filter", Object::name("FlateDecode")),
            ]),
            pdfc_flate::zlib_compress(ICC_V2, 6),
        ));
        let gs = pdf.add_object(Dictionary::from_iter([
            ("Type", Object::name("ExtGState")),
            ("ca", Object::Real(1.0)),
            ("CA", Object::Real(1.0)),
            ("BM", Object::name("Normal")),
            ("SMask", Object::name("None")),
        ]));
        let page = pdf.page_ids()[0];
        let res = pdf
            .get_dictionary_mut(page)
            .unwrap()
            .get_mut(b"Resources")
            .unwrap()
            .as_dict_mut()
            .unwrap();
        res.set(
            "ColorSpace",
            Dictionary::from_iter([(
                "CS1",
                Object::Array(vec![Object::name("ICCBased"), Object::Reference(icc)]),
            )]),
        );
        res.set(
            "ExtGState",
            Dictionary::from_iter([("GS1", Object::Reference(gs))]),
        );
        let content_id = doc::content_ids(pdf, page)[0];
        let s = pdf
            .get_object_mut(content_id)
            .unwrap()
            .as_stream_mut()
            .unwrap();
        let mut raw = doc::decode_strict(s, 65536).unwrap();
        raw.extend_from_slice(b"\nq /GS1 gs /CS1 cs 0.2 0.4 0.6 scn 5 5 10 10 re f Q\n");
        s.dict.remove(b"Filter");
        s.set_content(raw);
    });
    let report = preflight_pdfa(&with_icc_and_gs, PdfAProfile::PdfA2b).unwrap();
    assert!(report.is_compliant(), "{:?}", report.findings);

    // 2. Attribute-form pdfaid:part="2" pdfaid:conformance="B" PASSES.
    let attr_xmp = br#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/" pdfaid:part="2" pdfaid:conformance="B"/>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#;
    let attr_pdf = convert_pdfa_2b(&embedded_rgb_source(false), ICC_V2, attr_xmp).unwrap();
    assert!(
        preflight_pdfa(&attr_pdf, PdfAProfile::PdfA2b)
            .unwrap()
            .is_compliant()
    );

    // 3. ExtGState /BM /Multiply -> Transparency.
    let bad_bm = mutate_compliant(|pdf| {
        let gs = pdf.add_object(Dictionary::from_iter([
            ("Type", Object::name("ExtGState")),
            ("BM", Object::name("Multiply")),
        ]));
        let page = pdf.page_ids()[0];
        pdf.get_dictionary_mut(page)
            .unwrap()
            .get_mut(b"Resources")
            .unwrap()
            .as_dict_mut()
            .unwrap()
            .set(
                "ExtGState",
                Dictionary::from_iter([("GS1", Object::Reference(gs))]),
            );
    });
    assert!(
        preflight_pdfa(&bad_bm, PdfAProfile::PdfA2b)
            .unwrap()
            .findings
            .iter()
            .any(|f| f.rule == PdfARule::Transparency)
    );

    // 4. Page transparency /Group -> Transparency.
    let bad_group = mutate_compliant(|pdf| {
        let page = pdf.page_ids()[0];
        pdf.get_dictionary_mut(page).unwrap().set(
            "Group",
            Dictionary::from_iter([
                ("Type", Object::name("Group")),
                ("S", Object::name("Transparency")),
                ("CS", Object::name("DeviceRGB")),
            ]),
        );
    });
    assert!(
        preflight_pdfa(&bad_group, PdfAProfile::PdfA2b)
            .unwrap()
            .findings
            .iter()
            .any(|f| f.rule == PdfARule::Transparency)
    );

    // 5. Compatibility section BX/EX -> Content.
    let with_bx = mutate_compliant(|pdf| {
        let page = pdf.page_ids()[0];
        let content_id = doc::content_ids(pdf, page)[0];
        let s = pdf
            .get_object_mut(content_id)
            .unwrap()
            .as_stream_mut()
            .unwrap();
        let mut raw = doc::decode_strict(s, 65536).unwrap();
        raw.extend_from_slice(b"\nBX EX\n");
        s.dict.remove(b"Filter");
        s.set_content(raw);
    });
    assert!(
        preflight_pdfa(&with_bx, PdfAProfile::PdfA2b)
            .unwrap()
            .findings
            .iter()
            .any(|f| f.rule == PdfARule::Content)
    );

    // 6. Optional content BDC /OC -> DisallowedConstruct.
    let with_oc = mutate_compliant(|pdf| {
        let page = pdf.page_ids()[0];
        let content_id = doc::content_ids(pdf, page)[0];
        let s = pdf
            .get_object_mut(content_id)
            .unwrap()
            .as_stream_mut()
            .unwrap();
        let mut raw = doc::decode_strict(s, 65536).unwrap();
        raw.extend_from_slice(b"\n/OC /L1 BDC EMC\n");
        s.dict.remove(b"Filter");
        s.set_content(raw);
    });
    assert!(
        preflight_pdfa(&with_oc, PdfAProfile::PdfA2b)
            .unwrap()
            .findings
            .iter()
            .any(|f| f.rule == PdfARule::DisallowedConstruct)
    );

    // 7. Catalog /Names (EmbeddedFiles container) -> ExternalOrEmbeddedFile.
    let with_names = mutate_compliant(|pdf| {
        let names = pdf.add_object(Dictionary::new());
        let root = pdf.trailer.get(b"Root").unwrap().as_reference().unwrap();
        pdf.get_dictionary_mut(root)
            .unwrap()
            .set("Names", Object::Reference(names));
    });
    assert!(
        preflight_pdfa(&with_names, PdfAProfile::PdfA2b)
            .unwrap()
            .findings
            .iter()
            .any(|f| f.rule == PdfARule::ExternalOrEmbeddedFile)
    );

    // 8. XMP with forbidden xpacket bytes= attribute or DOCTYPE or >1 MiB rejected.
    let bad_pi = br#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d" bytes="128"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/"><pdfaid:part>2</pdfaid:part><pdfaid:conformance>B</pdfaid:conformance></rdf:Description></rdf:RDF></x:xmpmeta>
<?xpacket end="w"?>"#;
    assert!(convert_pdfa_2b(&embedded_rgb_source(false), ICC_V2, bad_pi).is_err());

    let doctype_xmp = br#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<!DOCTYPE x><x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about=""/></rdf:RDF></x:xmpmeta>
<?xpacket end="w"?>"#;
    assert!(convert_pdfa_2b(&embedded_rgb_source(false), ICC_V2, doctype_xmp).is_err());

    let mut huge_xmp = pdfa_2b_xmp(None, None);
    huge_xmp.resize((1 << 20) + 1, b' ');
    assert!(convert_pdfa_2b(&embedded_rgb_source(false), ICC_V2, &huge_xmp).is_err());
}

#[test]
fn reference_tools_verify_pdfa_archive_and_compress_at_dpi() {
    let python = std::path::Path::new("/tmp/pdfc-ref-codecs/bin/python");
    if !python.exists() {
        return;
    }

    let dir = std::env::temp_dir().join(format!("pdfc-compress-ref-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    // Fetch a real sRGB ICC profile from Pillow so PyMuPDF/PDFium color
    // management with /OutputIntents matches default sRGB rendering.
    let srgb_out = std::process::Command::new(python)
        .arg("-c")
        .arg("import sys; from PIL import ImageCms; sys.stdout.buffer.write(ImageCms.ImageCmsProfile(ImageCms.createProfile('sRGB')).tobytes())")
        .output()
        .unwrap();
    assert!(
        srgb_out.status.success(),
        "failed to export sRGB ICC profile"
    );
    let srgb_icc = srgb_out.stdout;

    let src = embedded_rgb_source(false);
    let xmp = pdfa_2b_xmp(Some("Reference Check"), Some("pdfc-compress"));
    let pdfa = convert_pdfa_2b(&src, &srgb_icc, &xmp).unwrap();

    // Multi-page rotated + transparent archive input.
    let mut b = Builder::new();
    let p0 = b.add_page(100.0, 120.0).unwrap();
    b.rectangle(p0, [0.0, 0.0, 100.0, 120.0], [0.9, 0.95, 1.0], true)
        .unwrap();
    let alpha = b.embed_png(&rgba_png(16, 16)).unwrap();
    b.graphic(p0, &alpha, [20.0, 20.0, 60.0, 60.0]).unwrap();
    let p1 = b.add_page(80.0, 160.0).unwrap();
    b.rotate(p1, 90).unwrap();
    b.rectangle(p1, [10.0, 10.0, 60.0, 140.0], [0.8, 0.2, 0.2], true)
        .unwrap();
    let arch_src = b.save().unwrap();
    let archived = archive_pages(&arch_src, 72, &srgb_icc, &xmp).unwrap();

    // Downsampled PDF via compress_at_dpi.
    let mut big_rgb = Vec::with_capacity(256 * 256 * 3);
    for y in 0..256u32 {
        for x in 0..256u32 {
            big_rgb.extend_from_slice(&[x as u8, y as u8, u32::midpoint(x, y) as u8]);
        }
    }
    let big_png = pdfc_png::encode(
        &big_rgb,
        256,
        256,
        &pdfc_png::EncodeOptions::new(pdfc_png::ColorType::Rgb),
    )
    .unwrap();
    let mut cb = Builder::new();
    let cp = cb.add_page(200.0, 200.0).unwrap();
    let g = cb.embed_png(&big_png).unwrap();
    cb.graphic(cp, &g, [10.0, 10.0, 64.0, 48.0]).unwrap();
    let dpi_src = cb.save().unwrap();
    let dpi_out = pdfc_compress::compress_at_dpi(&dpi_src, 72, 85).unwrap();

    let src_path = dir.join("src.pdf");
    let pdfa_path = dir.join("pdfa.pdf");
    let arch_src_path = dir.join("arch_src.pdf");
    let arch_path = dir.join("arch.pdf");
    let dpi_path = dir.join("dpi.pdf");

    std::fs::write(&src_path, &src).unwrap();
    std::fs::write(&pdfa_path, &pdfa).unwrap();
    std::fs::write(&arch_src_path, &arch_src).unwrap();
    std::fs::write(&arch_path, &archived).unwrap();
    std::fs::write(&dpi_path, &dpi_out).unwrap();

    let script = r#"
import sys
import fitz
import pypdfium2 as pdfium
from PIL import Image

src_path, pdfa_path, arch_src_path, arch_path, dpi_path = sys.argv[1:6]

def max_diff(img_a, img_b):
    assert img_a.size == img_b.size, f"size mismatch {img_a.size} vs {img_b.size}"
    a = img_a.convert("RGB").tobytes()
    b = img_b.convert("RGB").tobytes()
    return max(abs(x - y) for x, y in zip(a, b))

def mean_diff(img_a, img_b):
    assert img_a.size == img_b.size, f"size mismatch {img_a.size} vs {img_b.size}"
    a = img_a.convert("RGB").tobytes()
    b = img_b.convert("RGB").tobytes()
    return sum(abs(x - y) for x, y in zip(a, b)) / len(a)

# 1. Verify convert_pdfa_2b output in PyMuPDF and PDFium.
d_src = fitz.open(src_path)
d_pdfa = fitz.open(pdfa_path)
assert d_pdfa.page_count == 1
assert d_pdfa[0].get_text().strip() == d_src[0].get_text().strip() == "AVÅ"
xml = d_pdfa.get_xml_metadata()
assert "http://www.aiim.org/pdfa/ns/id/" in xml
assert "<pdfaid:part>2</pdfaid:part>" in xml
assert "<pdfaid:conformance>B</pdfaid:conformance>" in xml
cat = d_pdfa.xref_object(d_pdfa.pdf_catalog())
assert "/OutputIntents" in cat and "/Metadata" in cat
p_src = d_src[0].get_pixmap(alpha=False)
p_pdfa = d_pdfa[0].get_pixmap(alpha=False)
im_src = Image.frombytes("RGB", (p_src.width, p_src.height), p_src.samples)
im_pdfa = Image.frombytes("RGB", (p_pdfa.width, p_pdfa.height), p_pdfa.samples)
assert max_diff(im_src, im_pdfa) <= 2, f"PyMuPDF pixel diff: {max_diff(im_src, im_pdfa)}"

pf_src = pdfium.PdfDocument(src_path)
pf_pdfa = pdfium.PdfDocument(pdfa_path)
assert len(pf_pdfa) == 1
assert max_diff(pf_src[0].render(scale=1).to_pil(), pf_pdfa[0].render(scale=1).to_pil()) <= 2

# 2. Verify archive_pages output in PyMuPDF and PDFium.
da_src = fitz.open(arch_src_path)
da_out = fitz.open(arch_path)
assert da_out.page_count == 2
assert round(da_out[1].rect.width) == 160 and round(da_out[1].rect.height) == 80
for i in range(2):
    pa = da_src[i].get_pixmap(alpha=False)
    pb = da_out[i].get_pixmap(alpha=False)
    ia = Image.frombytes("RGB", (pa.width, pa.height), pa.samples)
    ib = Image.frombytes("RGB", (pb.width, pb.height), pb.samples)
    assert mean_diff(ia, ib) <= 2.0, f"archive page {i} mean diff too large: {mean_diff(ia, ib)}"
pfa = pdfium.PdfDocument(arch_path)
assert len(pfa) == 2
for i in range(2):
    _ = pfa[i].render(scale=1).to_pil()

# 3. Verify compress_at_dpi output in PyMuPDF and PDFium.
dd = fitz.open(dpi_path)
assert dd.page_count == 1
imgs = dd[0].get_images(full=True)
assert len(imgs) == 1
w, h = imgs[0][2], imgs[0][3]
assert (w, h) == (64, 48), f"expected 64x48, got {w}x{h}"
_ = dd[0].get_pixmap(alpha=False)
pfd = pdfium.PdfDocument(dpi_path)
_ = pfd[0].render(scale=1).to_pil()
"#;

    let status = std::process::Command::new(python)
        .arg("-c")
        .arg(script)
        .arg(&src_path)
        .arg(&pdfa_path)
        .arg(&arch_src_path)
        .arg(&arch_path)
        .arg(&dpi_path)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        status.status.success(),
        "reference check failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&status.stdout),
        String::from_utf8_lossy(&status.stderr)
    );
}

fn blank_pages_pdf(page_count: usize, w: i64, h: i64) -> Vec<u8> {
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let mut kids = Vec::with_capacity(page_count);
    for _ in 0..page_count {
        let page_id = doc.add_object(Dictionary::from_iter([
            ("Type", Object::name("Page")),
            ("Parent", Object::Reference(pages_id)),
            (
                "MediaBox",
                Object::Array(vec![0.into(), 0.into(), w.into(), h.into()]),
            ),
        ]));
        kids.push(Object::Reference(page_id));
    }
    doc.objects.insert(
        pages_id,
        Object::Dictionary(Dictionary::from_iter([
            ("Type", Object::name("Pages")),
            ("Count", Object::from(page_count)),
            ("Kids", Object::Array(kids)),
        ])),
    );
    let cat_id = doc.add_object(Dictionary::from_iter([
        ("Type", Object::name("Catalog")),
        ("Pages", Object::Reference(pages_id)),
    ]));
    doc.trailer.set("Root", Object::Reference(cat_id));
    doc.save()
}

fn js_action_dict() -> Dictionary<'static> {
    Dictionary::from_iter([
        ("Type", Object::name("Action")),
        ("S", Object::name("JavaScript")),
        ("JS", Object::string_literal("app.alert(1)")),
    ])
}

#[test]
fn h3_allowlist_bypasses_rejected() {
    let xmp = pdfa_2b_xmp(Some("Test"), None);

    // 1. Catalog /MarkInfo pointing to /Action /JavaScript (PoC-6) must fail.
    let mark_info_js = mutate_compliant(|pdf| {
        let js_id = pdf.add_object(js_action_dict());
        let root = pdf.trailer.get(b"Root").unwrap().as_reference().unwrap();
        pdf.get_dictionary_mut(root)
            .unwrap()
            .set("MarkInfo", Object::Reference(js_id));
    });
    let report = preflight_pdfa(&mark_info_js, PdfAProfile::PdfA2b).unwrap();
    assert!(!report.is_compliant());
    assert!(convert_pdfa_2b(&mark_info_js, ICC_V2, &xmp).is_err());

    // Valid /MarkInfo passes.
    let mark_info_ok = mutate_compliant(|pdf| {
        let mi = pdf.add_object(Dictionary::from_iter([("Marked", Object::Boolean(true))]));
        let root = pdf.trailer.get(b"Root").unwrap().as_reference().unwrap();
        pdf.get_dictionary_mut(root)
            .unwrap()
            .set("MarkInfo", Object::Reference(mi));
    });
    assert!(
        preflight_pdfa(&mark_info_ok, PdfAProfile::PdfA2b)
            .unwrap()
            .is_compliant()
    );

    // 2. Catalog /ViewerPreferences pointing to an LZW stream must fail.
    let vp_stream = mutate_compliant(|pdf| {
        let bad = pdf.add_object(pdfc_core::Stream::new(
            Dictionary::from_iter([("Filter", Object::name("LZWDecode"))]),
            vec![0x80],
        ));
        let root = pdf.trailer.get(b"Root").unwrap().as_reference().unwrap();
        pdf.get_dictionary_mut(root)
            .unwrap()
            .set("ViewerPreferences", Object::Reference(bad));
    });
    assert!(
        !preflight_pdfa(&vp_stream, PdfAProfile::PdfA2b)
            .unwrap()
            .is_compliant()
    );

    // 3. FontDescriptor /CIDSet pointing to /Action /JavaScript must fail.
    let cidset_js = mutate_compliant(|pdf| {
        let js_id = pdf.add_object(js_action_dict());
        let desc_id = pdf
            .objects
            .iter()
            .find_map(|(&id, o)| {
                o.as_dict()
                    .ok()
                    .filter(|d| d.has_type(b"FontDescriptor"))
                    .map(|_| id)
            })
            .unwrap();
        pdf.get_dictionary_mut(desc_id)
            .unwrap()
            .set("CIDSet", Object::Reference(js_id));
    });
    assert!(
        !preflight_pdfa(&cidset_js, PdfAProfile::PdfA2b)
            .unwrap()
            .is_compliant()
    );

    // 4. CIDFont /W pointing to /Action /JavaScript must fail.
    let cid_w_js = mutate_compliant(|pdf| {
        let js_id = pdf.add_object(js_action_dict());
        let cid_id = pdf
            .objects
            .iter()
            .find_map(|(&id, o)| {
                o.as_dict()
                    .ok()
                    .filter(|d| {
                        d.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"CIDFontType2")
                    })
                    .map(|_| id)
            })
            .unwrap();
        pdf.get_dictionary_mut(cid_id)
            .unwrap()
            .set("W", Object::Reference(js_id));
    });
    assert!(
        !preflight_pdfa(&cid_w_js, PdfAProfile::PdfA2b)
            .unwrap()
            .is_compliant()
    );

    // 5. Form /Resources /ProcSet pointing to /Action /JavaScript must fail.
    let form_procset_js = mutate_compliant(|pdf| {
        let js_id = pdf.add_object(js_action_dict());
        let form_id = pdf.add_object(pdfc_core::Stream::new(
            Dictionary::from_iter([
                ("Type", Object::name("XObject")),
                ("Subtype", Object::name("Form")),
                ("FormType", Object::Integer(1)),
                (
                    "BBox",
                    Object::Array(vec![0.into(), 0.into(), 10.into(), 10.into()]),
                ),
                (
                    "Resources",
                    Object::Dictionary(Dictionary::from_iter([(
                        "ProcSet",
                        Object::Reference(js_id),
                    )])),
                ),
            ]),
            Vec::new(),
        ));
        let page = pdf.page_ids()[0];
        let res = pdf
            .get_dictionary_mut(page)
            .unwrap()
            .get_mut(b"Resources")
            .unwrap()
            .as_dict_mut()
            .unwrap();
        res.get_mut(b"XObject")
            .unwrap()
            .as_dict_mut()
            .unwrap()
            .set("FmBad", Object::Reference(form_id));
    });
    assert!(
        !preflight_pdfa(&form_procset_js, PdfAProfile::PdfA2b)
            .unwrap()
            .is_compliant()
    );

    // 6. ICC stream /Alternate /DeviceCMYK and invalid /Range must fail.
    let icc_alt_cmyk = mutate_compliant(|pdf| {
        let intent_id = pdf
            .catalog()
            .unwrap()
            .get(b"OutputIntents")
            .unwrap()
            .as_array()
            .unwrap()[0]
            .as_reference()
            .unwrap();
        let icc_id = pdf
            .get_dictionary(intent_id)
            .unwrap()
            .get(b"DestOutputProfile")
            .unwrap()
            .as_reference()
            .unwrap();
        pdf.get_object_mut(icc_id)
            .unwrap()
            .as_stream_mut()
            .unwrap()
            .dict
            .set("Alternate", Object::name("DeviceCMYK"));
    });
    assert!(
        !preflight_pdfa(&icc_alt_cmyk, PdfAProfile::PdfA2b)
            .unwrap()
            .is_compliant()
    );

    let icc_bad_range = mutate_compliant(|pdf| {
        let intent_id = pdf
            .catalog()
            .unwrap()
            .get(b"OutputIntents")
            .unwrap()
            .as_array()
            .unwrap()[0]
            .as_reference()
            .unwrap();
        let icc_id = pdf
            .get_dictionary(intent_id)
            .unwrap()
            .get(b"DestOutputProfile")
            .unwrap()
            .as_reference()
            .unwrap();
        pdf.get_object_mut(icc_id)
            .unwrap()
            .as_stream_mut()
            .unwrap()
            .dict
            .set("Range", Object::Array(vec![0.into(), 1.into()]));
    });
    assert!(
        !preflight_pdfa(&icc_bad_range, PdfAProfile::PdfA2b)
            .unwrap()
            .is_compliant()
    );
}

#[test]
fn h4_preflight_cumulative_content_stream_budget_across_pages() {
    // 5 pages each invoking a shared 4 MiB Flate-compressed Form XObject:
    // total expanded stream bytes = 20 MiB > 16 MiB WalkBudget, while each
    // page alone is 4 MiB and check_form_xobject deduplicates the form.
    let base = valid_pdfa_2b();
    let mut pdf = Document::load(&base).unwrap();
    let big_spaces = pdfc_flate::zlib_compress(&vec![b' '; 4 << 20], 1);
    let form_id = pdf.add_object(pdfc_core::Stream::new(
        Dictionary::from_iter([
            ("Type", Object::name("XObject")),
            ("Subtype", Object::name("Form")),
            ("FormType", Object::Integer(1)),
            (
                "BBox",
                Object::Array(vec![0.into(), 0.into(), 10.into(), 10.into()]),
            ),
            ("Filter", Object::name("FlateDecode")),
        ]),
        big_spaces,
    ));
    let content_id = pdf.add_object(pdfc_core::Stream::new(
        Dictionary::new(),
        b"/Fm1 Do\n".to_vec(),
    ));
    let pages_id = pdf
        .catalog()
        .unwrap()
        .get(b"Pages")
        .unwrap()
        .as_reference()
        .unwrap();
    let mut kids = Vec::new();
    for _ in 0..5 {
        let p = pdf.add_object(Dictionary::from_iter([
            ("Type", Object::name("Page")),
            ("Parent", Object::Reference(pages_id)),
            (
                "MediaBox",
                Object::Array(vec![0.into(), 0.into(), 100.into(), 100.into()]),
            ),
            (
                "Resources",
                Object::Dictionary(Dictionary::from_iter([(
                    "XObject",
                    Object::Dictionary(Dictionary::from_iter([(
                        "Fm1",
                        Object::Reference(form_id),
                    )])),
                )])),
            ),
            ("Contents", Object::Reference(content_id)),
        ]));
        kids.push(Object::Reference(p));
    }
    let pages = pdf.get_dictionary_mut(pages_id).unwrap();
    pages.set("Count", Object::Integer(5));
    pages.set("Kids", Object::Array(kids));

    let bytes = pdf.save();
    assert!(matches!(
        preflight_pdfa(&bytes, PdfAProfile::PdfA2b),
        Err(pdfc_ops::OpsError::Limit(_))
    ));
}

#[test]
fn m5_info_dates_inline_i_simple_truetype_notdef_and_indirect_objects() {
    let xmp = pdfa_2b_xmp(Some("Test"), None);

    // M5.1: Malformed /Info /CreationDate with XMP omitting xmp:CreateDate (PoC-7).
    let bad_date = mutate_compliant(|pdf| {
        let info_id = pdf.add_object(Dictionary::from_iter([(
            "CreationDate",
            Object::string_literal("not-a-valid-date"),
        )]));
        pdf.trailer.set("Info", Object::Reference(info_id));
    });
    let report = preflight_pdfa(&bad_date, PdfAProfile::PdfA2b).unwrap();
    assert!(
        report.findings.iter().any(|f| f.rule == PdfARule::Metadata),
        "{:?}",
        report.findings
    );

    // M5.2: Inline image /I true abbreviation rejected.
    let inline_interp = mutate_compliant(|pdf| {
        let page = pdf.page_ids()[0];
        let content_id = doc::content_ids(pdf, page)[0];
        let s = pdf
            .get_object_mut(content_id)
            .unwrap()
            .as_stream_mut()
            .unwrap();
        let mut raw = doc::decode_strict(s, 65536).unwrap();
        raw.extend_from_slice(b"\nBI /W 1 /H 1 /BPC 8 /CS /G /I true ID \x00 EI\n");
        s.dict.remove(b"Filter");
        s.set_content(raw);
    });
    let report = preflight_pdfa(&inline_interp, PdfAProfile::PdfA2b).unwrap();
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.rule == PdfARule::DisallowedConstruct),
        "{:?}",
        report.findings
    );
    assert!(convert_pdfa_2b(&inline_interp, ICC_V2, &xmp).is_err());

    // M5.4a: Type0 CIDFontType2 referencing .notdef (GID 0) rejected.
    let notdef_tt = mutate_compliant(|pdf| {
        let page = pdf.page_ids()[0];
        let content_id = doc::content_ids(pdf, page)[0];
        let s = pdf
            .get_object_mut(content_id)
            .unwrap()
            .as_stream_mut()
            .unwrap();
        let mut raw = doc::decode_strict(s, 65536).unwrap();
        raw.extend_from_slice(b"\nBT /F1 12 Tf <0000> Tj ET\n");
        s.dict.remove(b"Filter");
        s.set_content(raw);
    });
    assert!(
        preflight_pdfa(&notdef_tt, PdfAProfile::PdfA2b)
            .unwrap()
            .findings
            .iter()
            .any(|f| f.rule == PdfARule::Font)
    );

    // M5.4b: Type0 CIDFontType0 (CFF) referencing .notdef (GID 0) rejected.
    let cff_pdfa = convert_pdfa_2b(&embedded_rgb_source(true), ICC_V4, &xmp).unwrap();
    let mut cff_doc = Document::load(&cff_pdfa).unwrap();
    let page = cff_doc.page_ids()[0];
    let cid = doc::content_ids(&cff_doc, page)[0];
    let s = cff_doc
        .get_object_mut(cid)
        .unwrap()
        .as_stream_mut()
        .unwrap();
    let mut raw = doc::decode_strict(s, 65536).unwrap();
    raw.extend_from_slice(b"\nBT /F1 12 Tf <0000> Tj ET\n");
    s.dict.remove(b"Filter");
    s.set_content(raw);
    assert!(
        preflight_pdfa(&cff_doc.save(), PdfAProfile::PdfA2b)
            .unwrap()
            .findings
            .iter()
            .any(|f| f.rule == PdfARule::Font)
    );

    // M5.4c: /FontFile2 containing OpenType CFF font rejected.
    let cff_in_ff2 = mutate_compliant(|pdf| {
        let desc_id = pdf
            .objects
            .iter()
            .find_map(|(&id, o)| {
                o.as_dict()
                    .ok()
                    .filter(|d| d.has_type(b"FontDescriptor"))
                    .map(|_| id)
            })
            .unwrap();
        let ff2_id = pdf
            .get_dictionary(desc_id)
            .unwrap()
            .get(b"FontFile2")
            .unwrap()
            .as_reference()
            .unwrap();
        let s = pdf.get_object_mut(ff2_id).unwrap().as_stream_mut().unwrap();
        s.dict.remove(b"Filter");
        s.set_content(common::sample_cff());
    });
    assert!(
        preflight_pdfa(&cff_in_ff2, PdfAProfile::PdfA2b)
            .unwrap()
            .findings
            .iter()
            .any(|f| f.rule == PdfARule::Font)
    );

    // M5.3a: SimpleTrueType with MacRomanEncoding + custom BaseEncoding/Differences
    // + indirect /Differences, /Widths, /Pages /Kids, /Pages /MediaBox, /Info string,
    // /OutputConditionIdentifier.
    let build_simple_tt = |text_hex: &str, bad_widths: bool, bad_tounicode: bool| -> Vec<u8> {
        let base = valid_pdfa_2b();
        let mut pdf = Document::load(&base).unwrap();
        let tt_bytes = common::sample_truetype().build();
        let ff2_id = pdf.add_object(pdfc_core::Stream::new(
            Dictionary::from_iter([
                ("Length1", Object::from(tt_bytes.len())),
                ("Filter", Object::name("FlateDecode")),
            ]),
            pdfc_flate::zlib_compress(&tt_bytes, 6),
        ));
        let fd_id = pdf.add_object(Dictionary::from_iter([
            ("Type", Object::name("FontDescriptor")),
            ("FontName", Object::name("SampleTT")),
            ("Flags", Object::Integer(32)),
            (
                "FontBBox",
                Object::Array(vec![0.into(), 0.into(), 1000.into(), 1000.into()]),
            ),
            ("ItalicAngle", Object::Integer(0)),
            ("Ascent", Object::Integer(800)),
            ("Descent", Object::Integer(-200)),
            ("CapHeight", Object::Integer(700)),
            ("StemV", Object::Integer(80)),
            ("FontFile2", Object::Reference(ff2_id)),
        ]));
        let diffs_id = pdf.add_object(Object::Array(vec![
            Object::Integer(65),
            Object::name(".notdef"),
        ]));
        let enc_id = pdf.add_object(Dictionary::from_iter([
            ("Type", Object::name("Encoding")),
            ("BaseEncoding", Object::name("MacRomanEncoding")),
            ("Differences", Object::Reference(diffs_id)),
        ]));
        let widths_id = if bad_widths {
            pdf.add_object(js_action_dict())
        } else {
            pdf.add_object(Object::Array(vec![Object::Integer(600); 256]))
        };
        let mut font_dict = Dictionary::from_iter([
            ("Type", Object::name("Font")),
            ("Subtype", Object::name("TrueType")),
            ("BaseFont", Object::name("SampleTT")),
            ("FirstChar", Object::Integer(0)),
            ("LastChar", Object::Integer(255)),
            ("Widths", Object::Reference(widths_id)),
            ("FontDescriptor", Object::Reference(fd_id)),
            ("Encoding", Object::Reference(enc_id)),
        ]);
        if bad_tounicode {
            let tu_id = pdf.add_object(js_action_dict());
            font_dict.set("ToUnicode", Object::Reference(tu_id));
        }
        let font_id = pdf.add_object(font_dict);

        // Indirect /Info string + indirect /OutputConditionIdentifier + indirect /Pages /Kids & /MediaBox.
        let title_str = pdf.add_object(Object::string_literal("Archive Sample"));
        let info_id = pdf.add_object(Dictionary::from_iter([(
            "Title",
            Object::Reference(title_str),
        )]));
        pdf.trailer.set("Info", Object::Reference(info_id));

        let intent_id = pdf
            .catalog()
            .unwrap()
            .get(b"OutputIntents")
            .unwrap()
            .as_array()
            .unwrap()[0]
            .as_reference()
            .unwrap();
        let oci_id = pdf.add_object(Object::string_literal("sRGB"));
        pdf.get_dictionary_mut(intent_id)
            .unwrap()
            .set("OutputConditionIdentifier", Object::Reference(oci_id));

        let page_id = pdf.page_ids()[0];
        let pages_id = pdf
            .catalog()
            .unwrap()
            .get(b"Pages")
            .unwrap()
            .as_reference()
            .unwrap();
        let kids_id = pdf.add_object(Object::Array(vec![Object::Reference(page_id)]));
        let mbox_id = pdf.add_object(Object::Array(vec![
            0.into(),
            0.into(),
            200.into(),
            200.into(),
        ]));
        let pages_dict = pdf.get_dictionary_mut(pages_id).unwrap();
        pages_dict.set("Kids", Object::Reference(kids_id));
        pages_dict.set("MediaBox", Object::Reference(mbox_id));

        let res = pdf
            .get_dictionary_mut(page_id)
            .unwrap()
            .get_mut(b"Resources")
            .unwrap()
            .as_dict_mut()
            .unwrap();
        res.get_mut(b"Font")
            .unwrap()
            .as_dict_mut()
            .unwrap()
            .set("FSimple", Object::Reference(font_id));
        let content_id = doc::content_ids(&pdf, page_id)[0];
        let s = pdf
            .get_object_mut(content_id)
            .unwrap()
            .as_stream_mut()
            .unwrap();
        s.dict.remove(b"Filter");
        s.set_content(format!("BT /FSimple 12 Tf <{text_hex}> Tj ET\n").into_bytes());
        pdf.save()
    };

    // Byte 0x81 in MacRomanEncoding is 'Å' (present in sample_truetype); passes!
    let macroman_ok = build_simple_tt("81", false, false);
    let report = preflight_pdfa(&macroman_ok, PdfAProfile::PdfA2b).unwrap();
    assert!(report.is_compliant(), "{:?}", report.findings);

    // Byte 0x41 (65) is overridden to /.notdef in /Differences; must NOT fall back to WinAnsi!
    let diff_notdef = build_simple_tt("41", false, false);
    assert!(
        preflight_pdfa(&diff_notdef, PdfAProfile::PdfA2b)
            .unwrap()
            .findings
            .iter()
            .any(|f| f.rule == PdfARule::Font)
    );

    // H3: TrueType /Widths and /ToUnicode pointing to Action dicts rejected.
    assert!(
        !preflight_pdfa(&build_simple_tt("81", true, false), PdfAProfile::PdfA2b)
            .unwrap()
            .is_compliant()
    );
    assert!(
        !preflight_pdfa(&build_simple_tt("81", false, true), PdfAProfile::PdfA2b)
            .unwrap()
            .is_compliant()
    );
}

#[test]
fn l1_pdfa_and_archive_exact_cap_boundaries() {
    let xmp = pdfa_2b_xmp(Some("Boundary"), None);

    // 1. archive_pages exact dpi = 600 (pass) vs 601 (fail).
    let tiny = blank_pages_pdf(1, 10, 10);
    assert!(archive_pages(&tiny, 600, ICC_V2, &xmp).is_ok());
    assert!(archive_pages(&tiny, 601, ICC_V2, &xmp).is_err());

    // 2. XMP exact 1 MiB (pass) vs 1 MiB + 1 (fail).
    let src = embedded_rgb_source(false);
    let base_xmp = String::from_utf8(pdfa_2b_xmp(None, None)).unwrap();
    let end_tag = "<?xpacket end=\"w\"?>\n";
    let pad_len = (1 << 20) - base_xmp.len();
    let mut exact_xmp = base_xmp.strip_suffix(end_tag).unwrap().to_owned();
    exact_xmp.extend(std::iter::repeat_n(' ', pad_len));
    exact_xmp.push_str(end_tag);
    assert_eq!(exact_xmp.len(), 1 << 20);
    assert!(convert_pdfa_2b(&src, ICC_V2, exact_xmp.as_bytes()).is_ok());
    let mut over_xmp = exact_xmp.into_bytes();
    over_xmp.push(b' ');
    assert_eq!(over_xmp.len(), (1 << 20) + 1);
    assert!(convert_pdfa_2b(&src, ICC_V2, &over_xmp).is_err());

    // 3. MAX_ARCHIVE_PAGES exact 256 (pass) vs 257 (fail).
    let pages_256 = blank_pages_pdf(256, 2, 2);
    assert!(archive_pages(&pages_256, 72, ICC_V2, &xmp).is_ok());
    let pages_257 = blank_pages_pdf(257, 2, 2);
    assert!(matches!(
        archive_pages(&pages_257, 72, ICC_V2, &xmp),
        Err(pdfc_ops::OpsError::Limit("archive pages"))
    ));

    // 4. MAX_FINDINGS exact 256 vs capped at 256 on > 256 violations.
    let make_many_findings = |n: usize| -> Vec<u8> {
        mutate_compliant(|pdf| {
            let root = pdf.trailer.get(b"Root").unwrap().as_reference().unwrap();
            let cat = pdf.get_dictionary_mut(root).unwrap();
            for i in 0..n {
                cat.set(format!("BadKey{i}"), Object::Integer(i as i64));
            }
        })
    };
    assert_eq!(
        preflight_pdfa(&make_many_findings(256), PdfAProfile::PdfA2b)
            .unwrap()
            .findings
            .len(),
        256
    );
    assert_eq!(
        preflight_pdfa(&make_many_findings(260), PdfAProfile::PdfA2b)
            .unwrap()
            .findings
            .len(),
        256
    );
}

#[test]
fn meg_130_convert_accepts_indirect_info_strings() {
    let xmp = pdfa_2b_xmp(Some("Archive Sample"), Some("pdfc-compress"));
    let input = mutate_compliant(|pdf| {
        let title_id = pdf.add_object(Object::string_literal("Archive Sample"));
        let info_id = pdf.add_object(Dictionary::from_iter([(
            "Title",
            Object::Reference(title_id),
        )]));
        pdf.trailer.set("Info", Object::Reference(info_id));
    });

    // Preflight accepts indirect /Info strings.
    let report = preflight_pdfa(&input, PdfAProfile::PdfA2b).unwrap();
    assert!(report.is_compliant(), "{:?}", report.findings);

    // convert_pdfa_2b must also accept them rather than returning Unsupported.
    let out = convert_pdfa_2b(&input, ICC_V2, &xmp).unwrap();
    let out_report = preflight_pdfa(&out, PdfAProfile::PdfA2b).unwrap();
    assert!(out_report.is_compliant(), "{:?}", out_report.findings);
}

#[test]
fn meg_131_inline_image_intent_validated() {
    let with_inline = |inline_op: &[u8]| -> Vec<u8> {
        mutate_compliant(|pdf| {
            let page = pdf.page_ids()[0];
            let content_id = doc::content_ids(pdf, page)[0];
            let s = pdf
                .get_object_mut(content_id)
                .unwrap()
                .as_stream_mut()
                .unwrap();
            let mut raw = doc::decode_strict(s, 65536).unwrap();
            raw.push(b'\n');
            raw.extend_from_slice(inline_op);
            raw.push(b'\n');
            s.dict.remove(b"Filter");
            s.set_content(raw);
        })
    };

    let bogus = with_inline(b"BI /W 1 /H 1 /BPC 8 /CS /G /Intent /BogusIntent ID \x00 EI");
    let report = preflight_pdfa(&bogus, PdfAProfile::PdfA2b).unwrap();
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.rule == PdfARule::ColorSpace),
        "expected ColorSpace finding for bogus inline image /Intent, got {:?}",
        report.findings
    );

    let valid = with_inline(b"BI /W 1 /H 1 /BPC 8 /CS /G /Intent /RelativeColorimetric ID \x00 EI");
    let report = preflight_pdfa(&valid, PdfAProfile::PdfA2b).unwrap();
    assert!(report.is_compliant(), "{:?}", report.findings);
}

fn blank_sized_pages_pdf(sizes: &[(i64, i64)]) -> Vec<u8> {
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let mut kids = Vec::with_capacity(sizes.len());
    for &(w, h) in sizes {
        let page_id = doc.add_object(Dictionary::from_iter([
            ("Type", Object::name("Page")),
            ("Parent", Object::Reference(pages_id)),
            (
                "MediaBox",
                Object::Array(vec![0.into(), 0.into(), w.into(), h.into()]),
            ),
        ]));
        kids.push(Object::Reference(page_id));
    }
    doc.objects.insert(
        pages_id,
        Object::Dictionary(Dictionary::from_iter([
            ("Type", Object::name("Pages")),
            ("Count", Object::from(sizes.len())),
            ("Kids", Object::Array(kids)),
        ])),
    );
    let cat_id = doc.add_object(Dictionary::from_iter([
        ("Type", Object::name("Catalog")),
        ("Pages", Object::Reference(pages_id)),
    ]));
    doc.trailer.set("Root", Object::Reference(cat_id));
    doc.save()
}

#[test]
fn meg_138_exact_cap_and_cap_plus_one_for_glyphs_and_archive_pixels() {
    // 1. MAX_GLYPH_CHECKS = 2_000_000 (exact cap passes) vs 2_000_001 (cap + 1 fails).
    let make_glyph_pdf = |total_glyphs: usize| -> Vec<u8> {
        mutate_compliant(|pdf| {
            let page = pdf.page_ids()[0];
            let content_id = doc::content_ids(pdf, page)[0];
            let s = pdf
                .get_object_mut(content_id)
                .unwrap()
                .as_stream_mut()
                .unwrap();
            let mut raw = b"BT /F1 12 Tf ".to_vec();
            let full_chunks = total_glyphs / 50_000;
            let rem = total_glyphs % 50_000;
            let mut chunk = Vec::with_capacity(100_010);
            chunk.push(b'(');
            for _ in 0..50_000 {
                chunk.extend_from_slice(&[0x00, 0x01]);
            }
            chunk.extend_from_slice(b") Tj ");
            for _ in 0..full_chunks {
                raw.extend_from_slice(&chunk);
            }
            if rem > 0 {
                raw.push(b'(');
                for _ in 0..rem {
                    raw.extend_from_slice(&[0x00, 0x01]);
                }
                raw.extend_from_slice(b") Tj ");
            }
            raw.extend_from_slice(b"ET\n");
            s.dict.set("Filter", Object::name("FlateDecode"));
            s.set_content(pdfc_flate::zlib_compress(&raw, 1));
        })
    };
    let report = preflight_pdfa(&make_glyph_pdf(2_000_000), PdfAProfile::PdfA2b).unwrap();
    assert!(report.is_compliant(), "{:?}", report.findings);
    assert!(matches!(
        preflight_pdfa(&make_glyph_pdf(2_000_001), PdfAProfile::PdfA2b),
        Err(pdfc_ops::OpsError::Limit("preflight glyph checks"))
    ));

    let xmp = pdfa_2b_xmp(Some("Limits"), None);

    // 2. MAX_IMAGE_PIXELS = 16_000_000 (4000 x 4000 passes) vs first achievable
    // integer product > 16_000_000 within 16_384/side (1206 x 13267 = 16_000_002 fails;
    // 16_000_001 has no factor pair within 1..=16_384).
    let exact_page = blank_pages_pdf(1, 4000, 4000);
    assert!(archive_pages(&exact_page, 72, ICC_V2, &xmp).is_ok());
    let over_page = blank_pages_pdf(1, 1206, 13267);
    assert!(matches!(
        archive_pages(&over_page, 72, ICC_V2, &xmp),
        Err(pdfc_ops::OpsError::Limit("archive page pixels"))
    ));

    // 3. MAX_ARCHIVE_PIXELS = 40_000_000 (exact cap passes) vs 40_000_001 (cap + 1 fails).
    let exact_archive = blank_sized_pages_pdf(&[(4000, 4000), (4000, 4000), (4000, 2000)]);
    assert!(archive_pages(&exact_archive, 72, ICC_V2, &xmp).is_ok());
    let over_archive = blank_sized_pages_pdf(&[(1, 1), (4000, 4000), (4000, 4000), (4000, 2000)]);
    assert!(matches!(
        archive_pages(&over_archive, 72, ICC_V2, &xmp),
        Err(pdfc_ops::OpsError::Limit("archive pixels"))
    ));
}

fn output_intent_icc_id(pdf: &Document<'_>) -> pdfc_core::ObjectId {
    let intent_id = pdf
        .catalog()
        .unwrap()
        .get(b"OutputIntents")
        .unwrap()
        .as_array()
        .unwrap()[0]
        .as_reference()
        .unwrap();
    pdf.get_dictionary(intent_id)
        .unwrap()
        .get(b"DestOutputProfile")
        .unwrap()
        .as_reference()
        .unwrap()
}

/// Adds `len` ICC streams chained by `/Alternate [/ICCBased next]` and returns the head.
fn icc_alternate_chain(pdf: &mut Document<'_>, len: usize) -> pdfc_core::ObjectId {
    let mut next: Option<pdfc_core::ObjectId> = None;
    for _ in 0..len {
        let mut dict = Dictionary::from_iter([("N", Object::Integer(3))]);
        if let Some(n) = next {
            dict.set(
                "Alternate",
                Object::Array(vec![Object::name("ICCBased"), Object::Reference(n)]),
            );
        }
        next = Some(pdf.add_object(pdfc_core::Stream::new(dict, Vec::new())));
    }
    next.unwrap()
}

#[test]
fn meg120_icc_alternate_is_not_recursive_and_must_be_device_rgb() {
    // 1. 15,000-deep /Alternate [/ICCBased ...] chain under the OutputIntent profile:
    //    preflight must return a report (no stack overflow) with an OutputIntent finding.
    let chained = mutate_compliant(|pdf| {
        let head = icc_alternate_chain(pdf, 15_000);
        let icc = output_intent_icc_id(pdf);
        pdf.get_object_mut(icc)
            .unwrap()
            .as_stream_mut()
            .unwrap()
            .dict
            .set(
                "Alternate",
                Object::Array(vec![Object::name("ICCBased"), Object::Reference(head)]),
            );
    });
    let report = preflight_pdfa(&chained, PdfAProfile::PdfA2b).unwrap();
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.rule == PdfARule::OutputIntent && f.detail.contains("/Alternate"))
    );

    // 2. Same chain reached through a page /ColorSpace resource on the convert path:
    //    must return Err, not crash.
    let via_resource = mutate_compliant(|pdf| {
        let head = icc_alternate_chain(pdf, 15_000);
        let page = pdf.page_ids()[0];
        let res = pdf
            .get_dictionary_mut(page)
            .unwrap()
            .get_mut(b"Resources")
            .unwrap()
            .as_dict_mut()
            .unwrap();
        res.set(
            "ColorSpace",
            Object::Dictionary(Dictionary::from_iter([(
                "CS0",
                Object::Array(vec![Object::name("ICCBased"), Object::Reference(head)]),
            )])),
        );
    });
    let xmp = pdfa_2b_xmp(Some("Test"), None);
    assert!(convert_pdfa_2b(&via_resource, ICC_V2, &xmp).is_err());
    assert!(
        !preflight_pdfa(&via_resource, PdfAProfile::PdfA2b)
            .unwrap()
            .is_compliant()
    );

    // 3. /DeviceGray on a 3-component profile is rejected.
    let gray = mutate_compliant(|pdf| {
        let icc = output_intent_icc_id(pdf);
        pdf.get_object_mut(icc)
            .unwrap()
            .as_stream_mut()
            .unwrap()
            .dict
            .set("Alternate", Object::name("DeviceGray"));
    });
    assert!(
        !preflight_pdfa(&gray, PdfAProfile::PdfA2b)
            .unwrap()
            .is_compliant()
    );

    // 4. Direct /DeviceRGB is accepted.
    let rgb = mutate_compliant(|pdf| {
        let icc = output_intent_icc_id(pdf);
        pdf.get_object_mut(icc)
            .unwrap()
            .as_stream_mut()
            .unwrap()
            .dict
            .set("Alternate", Object::name("DeviceRGB"));
    });
    assert!(
        preflight_pdfa(&rgb, PdfAProfile::PdfA2b)
            .unwrap()
            .is_compliant()
    );

    // 5. Indirect /DeviceRGB is accepted, and the name object is accounted
    //    (otherwise the reachable audit would flag it).
    let rgb_indirect = mutate_compliant(|pdf| {
        let name_id = pdf.add_object(Object::name("DeviceRGB"));
        let icc = output_intent_icc_id(pdf);
        pdf.get_object_mut(icc)
            .unwrap()
            .as_stream_mut()
            .unwrap()
            .dict
            .set("Alternate", Object::Reference(name_id));
    });
    assert!(
        preflight_pdfa(&rgb_indirect, PdfAProfile::PdfA2b)
            .unwrap()
            .is_compliant()
    );
}

fn junk_stream(dict: Dictionary<'_>) -> pdfc_core::Stream<'_> {
    pdfc_core::Stream::new(dict, b"junk".to_vec())
}

#[test]
fn meg123_streams_rejected_where_plain_dictionaries_are_expected() {
    let root = |pdf: &Document<'_>| pdf.trailer.get(b"Root").unwrap().as_reference().unwrap();
    let xmp = pdfa_2b_xmp(Some("Test"), None);

    // 1. /MarkInfo as a stream whose dictionary is otherwise valid (the reported PoC).
    let mark_info = mutate_compliant(|pdf| {
        let s = pdf.add_object(junk_stream(Dictionary::from_iter([(
            "Marked",
            Object::Boolean(true),
        )])));
        let r = root(pdf);
        pdf.get_dictionary_mut(r)
            .unwrap()
            .set("MarkInfo", Object::Reference(s));
    });
    let report = preflight_pdfa(&mark_info, PdfAProfile::PdfA2b).unwrap();
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.detail.contains("/MarkInfo must be a dictionary"))
    );
    assert!(convert_pdfa_2b(&mark_info, ICC_V2, &xmp).is_err());

    // 2. /ViewerPreferences as a stream with valid keys.
    let vp = mutate_compliant(|pdf| {
        let s = pdf.add_object(junk_stream(Dictionary::from_iter([(
            "HideToolbar",
            Object::Boolean(true),
        )])));
        let r = root(pdf);
        pdf.get_dictionary_mut(r)
            .unwrap()
            .set("ViewerPreferences", Object::Reference(s));
    });
    assert!(
        !preflight_pdfa(&vp, PdfAProfile::PdfA2b)
            .unwrap()
            .is_compliant()
    );

    // 3. ExtGState entry as an indirect stream with a valid dictionary.
    let gs = mutate_compliant(|pdf| {
        let s = pdf.add_object(junk_stream(Dictionary::from_iter([(
            "Type",
            Object::name("ExtGState"),
        )])));
        let page = pdf.page_ids()[0];
        let res = pdf
            .get_dictionary_mut(page)
            .unwrap()
            .get_mut(b"Resources")
            .unwrap()
            .as_dict_mut()
            .unwrap();
        res.set(
            "ExtGState",
            Object::Dictionary(Dictionary::from_iter([("GS9", Object::Reference(s))])),
        );
    });
    assert!(
        !preflight_pdfa(&gs, PdfAProfile::PdfA2b)
            .unwrap()
            .is_compliant()
    );

    // 4. FontDescriptor object replaced by a stream that carries the same dictionary.
    let desc = mutate_compliant(|pdf| {
        let desc_id = pdf
            .objects
            .iter()
            .find_map(|(&id, o)| {
                o.as_dict()
                    .ok()
                    .filter(|d| d.has_type(b"FontDescriptor"))
                    .map(|_| id)
            })
            .unwrap();
        let dict = pdf.get_dictionary(desc_id).unwrap().clone();
        pdf.objects
            .insert(desc_id, Object::Stream(junk_stream(dict)));
    });
    assert!(
        !preflight_pdfa(&desc, PdfAProfile::PdfA2b)
            .unwrap()
            .is_compliant()
    );

    // Control: a plain indirect /MarkInfo dictionary stays compliant.
    let ok = mutate_compliant(|pdf| {
        let d = pdf.add_object(Dictionary::from_iter([("Marked", Object::Boolean(true))]));
        let r = root(pdf);
        pdf.get_dictionary_mut(r)
            .unwrap()
            .set("MarkInfo", Object::Reference(d));
    });
    assert!(
        preflight_pdfa(&ok, PdfAProfile::PdfA2b)
            .unwrap()
            .is_compliant()
    );
}

/// Appends one page per `contents` entry to the root /Pages node.
fn append_pages(pdf: &mut Document<'_>, contents: Vec<Object<'static>>) {
    let pages_id = pdf
        .catalog()
        .unwrap()
        .get(b"Pages")
        .unwrap()
        .as_reference()
        .unwrap();
    let mut kids = pdf
        .get_dictionary(pages_id)
        .unwrap()
        .get(b"Kids")
        .unwrap()
        .as_array()
        .unwrap()
        .clone();
    for c in contents {
        let p = pdf.add_object(Dictionary::from_iter([
            ("Type", Object::name("Page")),
            ("Parent", Object::Reference(pages_id)),
            (
                "MediaBox",
                Object::Array(vec![0.into(), 0.into(), 100.into(), 100.into()]),
            ),
            ("Contents", c),
        ]));
        kids.push(Object::Reference(p));
    }
    let pages = pdf.get_dictionary_mut(pages_id).unwrap();
    pages.set("Count", Object::Integer(kids.len() as i64));
    pages.set("Kids", Object::Array(kids));
}

fn flate_stream_bad_checksum(raw: &[u8]) -> pdfc_core::Stream<'static> {
    let mut z = pdfc_flate::zlib_compress(raw, 1);
    *z.last_mut().unwrap() ^= 0xFF;
    pdfc_core::Stream::new(
        Dictionary::from_iter([("Filter", Object::name("FlateDecode"))]),
        z,
    )
}

#[test]
fn meg124_failed_decodes_are_cached_and_charged() {
    // 1. One 1 MiB content stream with a bad Adler-32, shared by 64 pages: it is decoded
    //    once and reported once. Before the fix, every page re-inflated it, and the walk
    //    then hit the 16 MiB WalkBudget limit (Err).
    let shared = mutate_compliant(|pdf| {
        let s = pdf.add_object(flate_stream_bad_checksum(&vec![0u8; 1 << 20]));
        append_pages(pdf, vec![Object::Reference(s); 64]);
    });
    let report = preflight_pdfa(&shared, PdfAProfile::PdfA2b).unwrap();
    let count = |d: &str| report.findings.iter().filter(|f| f.detail == d).count();
    assert_eq!(count("failed to decode content stream"), 1);
    assert!(
        !report
            .findings
            .iter()
            .any(|f| f.detail.contains("content stream error"))
    );

    // 2. Failed decodes are charged. 9 pages, each with /Contents [corrupt_i, plain_i].
    //    corrupt_i is a valid zlib header (78 9C) followed by an invalid block type (07)
    //    and zeros to 16 KiB. It fails at once but is charged min(cap, 16 KiB * 1032) =
    //    the 16 MiB cap. After about 8 such streams the 128 MiB decode budget is empty,
    //    and the next plain stream fails with a limit. Before the fix this returned Ok.
    let charged = mutate_compliant(|pdf| {
        let mut contents = Vec::new();
        for _ in 0..9 {
            let mut bytes = vec![0x78, 0x9C, 0x07];
            bytes.resize(16 << 10, 0);
            let bad = pdf.add_object(pdfc_core::Stream::new(
                Dictionary::from_iter([("Filter", Object::name("FlateDecode"))]),
                bytes,
            ));
            let ok = pdf.add_object(pdfc_core::Stream::new(Dictionary::new(), b"0 0 m".to_vec()));
            contents.push(Object::Array(vec![
                Object::Reference(bad),
                Object::Reference(ok),
            ]));
        }
        append_pages(pdf, contents);
    });
    assert!(matches!(
        preflight_pdfa(&charged, PdfAProfile::PdfA2b),
        Err(pdfc_ops::OpsError::Limit(_))
    ));

    // 3. A corrupt /ToUnicode shared by two Type0 fonts is reported once.
    let tounicode = mutate_compliant(|pdf| {
        let cmap = pdf.add_object(flate_stream_bad_checksum(
            b"/CIDInit /ProcSet findresource begin",
        ));
        let font_id = pdf
            .objects
            .iter()
            .find_map(|(&id, o)| {
                o.as_dict()
                    .ok()
                    .filter(|d| d.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Type0"))
                    .map(|_| id)
            })
            .unwrap();
        pdf.get_dictionary_mut(font_id)
            .unwrap()
            .set("ToUnicode", Object::Reference(cmap));
        let twin = pdf.get_dictionary(font_id).unwrap().clone();
        let twin_id = pdf.add_object(twin);
        let page = pdf.page_ids()[0];
        let res = pdf
            .get_dictionary_mut(page)
            .unwrap()
            .get_mut(b"Resources")
            .unwrap()
            .as_dict_mut()
            .unwrap();
        res.get_mut(b"Font")
            .unwrap()
            .as_dict_mut()
            .unwrap()
            .set("FTwin", Object::Reference(twin_id));
    });
    let report = preflight_pdfa(&tounicode, PdfAProfile::PdfA2b).unwrap();
    assert_eq!(
        report
            .findings
            .iter()
            .filter(|f| f.detail == "failed to decode /ToUnicode stream")
            .count(),
        1
    );
}

fn compliant(bytes: &[u8]) -> bool {
    preflight_pdfa(bytes, PdfAProfile::PdfA2b)
        .unwrap()
        .is_compliant()
}

fn find_object(pdf: &Document<'_>, pred: impl Fn(&Dictionary<'_>) -> bool) -> pdfc_core::ObjectId {
    pdf.objects
        .iter()
        .find_map(|(&id, o)| o.as_dict().ok().filter(|d| pred(d)).map(|_| id))
        .unwrap()
}

fn with_catalog(key: &'static str, value: Object<'static>) -> Vec<u8> {
    mutate_compliant(|pdf| {
        let root = pdf.trailer.get(b"Root").unwrap().as_reference().unwrap();
        pdf.get_dictionary_mut(root).unwrap().set(key, value);
    })
}

fn with_page_resource(
    category: &'static str,
    name: &'static str,
    value: Object<'static>,
) -> Vec<u8> {
    mutate_compliant(|pdf| {
        let page = pdf.page_ids()[0];
        let res = pdf
            .get_dictionary_mut(page)
            .unwrap()
            .get_mut(b"Resources")
            .unwrap()
            .as_dict_mut()
            .unwrap();
        if res.get(category.as_bytes()).is_err() {
            res.set(category, Object::Dictionary(Dictionary::new()));
        }
        res.get_mut(category.as_bytes())
            .unwrap()
            .as_dict_mut()
            .unwrap()
            .set(name, value);
    })
}

fn form(bbox: Object<'static>, matrix: Object<'static>) -> pdfc_core::Stream<'static> {
    pdfc_core::Stream::new(
        Dictionary::from_iter([
            ("Type", Object::name("XObject")),
            ("Subtype", Object::name("Form")),
            ("BBox", bbox),
            ("Matrix", matrix),
        ]),
        Vec::new(),
    )
}

#[test]
fn meg129_allowed_keys_have_valid_value_types() {
    let js = || Object::Dictionary(js_action_dict());
    let xmp = pdfa_2b_xmp(Some("Test"), None);
    let nums = |v: &[i64]| Object::Array(v.iter().map(|&n| Object::Integer(n)).collect());

    // Catalog: the reported PoC (direct JS action as /Lang) fails preflight and convert.
    let lang_js = with_catalog("Lang", js());
    assert!(!compliant(&lang_js));
    assert!(convert_pdfa_2b(&lang_js, ICC_V2, &xmp).is_err());
    assert!(compliant(&with_catalog(
        "Lang",
        Object::string_literal("en-US")
    )));
    assert!(!compliant(&with_catalog("PageLayout", js())));
    assert!(!compliant(&with_catalog(
        "PageLayout",
        Object::name("Bogus")
    )));
    assert!(compliant(&with_catalog(
        "PageLayout",
        Object::name("SinglePage")
    )));
    assert!(!compliant(&with_catalog("PageMode", js())));

    // Page tree.
    let page_rotate = mutate_compliant(|pdf| {
        let page = pdf.page_ids()[0];
        pdf.get_dictionary_mut(page)
            .unwrap()
            .set("Rotate", Object::Integer(45));
    });
    assert!(!compliant(&page_rotate));
    let pages_count = mutate_compliant(|pdf| {
        let pages = pdf
            .catalog()
            .unwrap()
            .get(b"Pages")
            .unwrap()
            .as_reference()
            .unwrap();
        pdf.get_dictionary_mut(pages).unwrap().set("Count", js());
    });
    assert!(!compliant(&pages_count));

    // ExtGState numeric/boolean keys.
    let gs = |lw: Object<'static>| {
        with_page_resource(
            "ExtGState",
            "GS9",
            Object::Dictionary(Dictionary::from_iter([
                ("Type", Object::name("ExtGState")),
                ("LW", lw),
            ])),
        )
    };
    assert!(!compliant(&gs(js())));
    assert!(compliant(&gs(Object::Integer(1))));

    // Form /BBox and /Matrix.
    let add_form = |bbox, matrix| {
        mutate_compliant(|pdf| {
            let f = pdf.add_object(form(bbox, matrix));
            let page = pdf.page_ids()[0];
            let res = pdf
                .get_dictionary_mut(page)
                .unwrap()
                .get_mut(b"Resources")
                .unwrap()
                .as_dict_mut()
                .unwrap();
            res.get_mut(b"XObject")
                .unwrap()
                .as_dict_mut()
                .unwrap()
                .set("FmT", Object::Reference(f));
        })
    };
    assert!(!compliant(&add_form(js(), nums(&[1, 0, 0, 1, 0, 0]))));
    assert!(!compliant(&add_form(nums(&[0, 0, 10, 10]), js())));
    assert!(compliant(&add_form(
        nums(&[0, 0, 10, 10]),
        nums(&[1, 0, 0, 1, 0, 0])
    )));

    // Image /Decode (the Flate RGB image from the builder).
    let image_decode = |decode: Object<'static>| {
        mutate_compliant(|pdf| {
            let img = find_object(pdf, |d| {
                d.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Image")
                    && d.get(b"Filter").and_then(Object::as_name).ok() != Some(b"DCTDecode")
            });
            pdf.get_object_mut(img)
                .unwrap()
                .as_stream_mut()
                .unwrap()
                .dict
                .set("Decode", decode);
        })
    };
    assert!(!compliant(&image_decode(js())));
    assert!(compliant(&image_decode(nums(&[0, 1, 0, 1, 0, 1]))));

    // FontDescriptor and CIDFont values.
    let desc = |key: &'static str, value: Object<'static>| {
        mutate_compliant(|pdf| {
            let id = find_object(pdf, |d| d.has_type(b"FontDescriptor"));
            pdf.get_dictionary_mut(id).unwrap().set(key, value);
        })
    };
    assert!(!compliant(&desc("Flags", js())));
    assert!(!compliant(&desc("FontFile3", js())));
    assert!(!compliant(&desc(
        "ItalicAngle",
        Object::string_literal("x")
    )));
    let cid_dw = mutate_compliant(|pdf| {
        let id = find_object(pdf, |d| {
            d.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"CIDFontType2")
        });
        pdf.get_dictionary_mut(id).unwrap().set("DW", js());
    });
    assert!(!compliant(&cid_dw));
}

fn valid_pdfa_1b() -> Vec<u8> {
    let src = embedded_rgb_source(false);
    let xmp = pdfa_xmp(
        PdfAProfile::PdfA1b,
        Some("Archive 1b"),
        Some("pdfc-compress"),
    );
    convert_pdfa(&src, PdfAProfile::PdfA1b, ICC_V2, &xmp, &[]).unwrap()
}

fn mutate_compliant_1b(edit: impl FnOnce(&mut Document<'_>)) -> Vec<u8> {
    let base = valid_pdfa_1b();
    let mut pdf = Document::load(&base).unwrap();
    edit(&mut pdf);
    pdf.save()
}

#[test]
fn pdfa_1b_positive_truetype_and_cff() {
    for use_cff in [false, true] {
        let src = embedded_rgb_source(use_cff);
        let xmp = pdfa_xmp(
            PdfAProfile::PdfA1b,
            Some("PDF/A-1b Sample"),
            Some("pdfc-compress"),
        );
        let out = convert_pdfa(&src, PdfAProfile::PdfA1b, ICC_V2, &xmp, &[]).unwrap();

        assert!(out.starts_with(b"%PDF-1.4"));
        let after_doc = doc::open_bounded(&out).unwrap();
        assert_eq!(after_doc.version, "1.4");
        assert!(
            !after_doc.objects.values().any(|o| {
                o.as_stream()
                    .is_ok_and(|s| s.dict.has_type(b"ObjStm") || s.dict.has_type(b"XRef"))
            }),
            "1b output must not contain ObjStm or XRef streams"
        );

        let report_1b = preflight_pdfa(&out, PdfAProfile::PdfA1b).unwrap();
        assert!(
            report_1b.is_compliant(),
            "unexpected 1b findings for use_cff={use_cff}: {:?}",
            report_1b.findings
        );

        let report_2b = preflight_pdfa(&out, PdfAProfile::PdfA2b).unwrap();
        assert!(!report_2b.is_compliant());
        assert!(
            report_2b
                .findings
                .iter()
                .all(|f| f.rule == PdfARule::Metadata),
            "expected only Metadata finding under 2b, got {:?}",
            report_2b.findings
        );

        let before_doc = doc::open_bounded(&src).unwrap();
        assert_eq!(
            pdfc_text::extract_text(&before_doc, 1).unwrap(),
            pdfc_text::extract_text(&after_doc, 1).unwrap()
        );

        if !use_cff {
            let desc_id = find_object(&after_doc, |d| d.has_type(b"FontDescriptor"));
            assert!(
                after_doc.get_dictionary(desc_id).unwrap().has(b"CIDSet"),
                "expected CIDSet on subset TrueType CIDFont descriptor"
            );
        }
    }
}

#[test]
fn pdfa_1b_negative_rules_and_exact_limits() {
    // Version 1.5 gives Header.
    let v15 = mutate_compliant_1b(|pdf| {
        "1.5".clone_into(&mut pdf.version);
    });
    let r = preflight_pdfa(&v15, PdfAProfile::PdfA1b).unwrap();
    assert!(r.findings.iter().any(|f| f.rule == PdfARule::Header));

    // Saving with save_modern (object & xref streams) gives Header.
    let modern = {
        let base = valid_pdfa_1b();
        let pdf = Document::load(&base).unwrap();
        pdf.save_modern()
    };
    let r = preflight_pdfa(&modern, PdfAProfile::PdfA1b).unwrap();
    assert!(r.findings.iter().any(|f| f.rule == PdfARule::Header));

    // v4 ICC rejected by convert_pdfa and by preflight OutputIntent.
    let src = embedded_rgb_source(false);
    let xmp_1b = pdfa_xmp(PdfAProfile::PdfA1b, Some("T"), Some("C"));
    assert!(matches!(
        convert_pdfa(&src, PdfAProfile::PdfA1b, ICC_V4, &xmp_1b, &[]),
        Err(pdfc_ops::OpsError::Invalid(_))
    ));
    let v4_icc = mutate_compliant_1b(|pdf| {
        let icc_id = pdf
            .objects
            .iter()
            .find_map(|(&id, o)| {
                o.as_stream()
                    .ok()
                    .filter(|s| s.dict.get(b"N").ok() == Some(&Object::Integer(3)))
                    .map(|_| id)
            })
            .unwrap();
        let stream = pdf.get_object_mut(icc_id).unwrap().as_stream_mut().unwrap();
        stream.content = pdfc_flate::zlib_compress(ICC_V4, 6).into();
    });
    let r = preflight_pdfa(&v4_icc, PdfAProfile::PdfA1b).unwrap();
    assert!(r.findings.iter().any(|f| f.rule == PdfARule::OutputIntent));

    // Removing CIDSet gives Font.
    let no_cidset = mutate_compliant_1b(|pdf| {
        let desc_id = find_object(pdf, |d| d.has_type(b"FontDescriptor"));
        pdf.get_dictionary_mut(desc_id).unwrap().remove(b"CIDSet");
        doc::remove_unused_objects(pdf);
    });
    let r = preflight_pdfa(&no_cidset, PdfAProfile::PdfA1b).unwrap();
    assert!(r.findings.iter().any(|f| f.rule == PdfARule::Font));

    // String length: 65,535 passes, 65,536 gives DisallowedConstruct.
    let with_lang = |len: usize| {
        mutate_compliant_1b(|pdf| {
            let root = pdf.trailer.get(b"Root").unwrap().as_reference().unwrap();
            pdf.get_dictionary_mut(root)
                .unwrap()
                .set("Lang", Object::string_literal(vec![b'a'; len]));
        })
    };
    assert!(
        preflight_pdfa(&with_lang(65_535), PdfAProfile::PdfA1b)
            .unwrap()
            .is_compliant()
    );
    let r = preflight_pdfa(&with_lang(65_536), PdfAProfile::PdfA1b).unwrap();
    assert!(
        r.findings
            .iter()
            .any(|f| f.rule == PdfARule::DisallowedConstruct)
    );

    // Real in content operand: 32,767 passes, 32,768 gives Content.
    let with_content_prefix = |prefix: &[u8]| {
        mutate_compliant_1b(|pdf| {
            let page_id = pdf.page_ids()[0];
            let content_id = pdf
                .get_dictionary(page_id)
                .unwrap()
                .get(b"Contents")
                .unwrap()
                .as_reference()
                .unwrap();
            let stream = pdf
                .get_object_mut(content_id)
                .unwrap()
                .as_stream_mut()
                .unwrap();
            let decoded = doc::decode_strict(stream, 1 << 20).unwrap();
            let mut next = Vec::with_capacity(prefix.len() + decoded.len());
            next.extend_from_slice(prefix);
            next.extend_from_slice(&decoded);
            stream.content = pdfc_flate::zlib_compress(&next, 6).into();
            stream.dict.set("Filter", Object::name("FlateDecode"));
        })
    };
    assert!(
        preflight_pdfa(
            &with_content_prefix(b"q 32767.0 w Q\n"),
            PdfAProfile::PdfA1b
        )
        .unwrap()
        .is_compliant()
    );
    let r = preflight_pdfa(
        &with_content_prefix(b"q 32768.0 w Q\n"),
        PdfAProfile::PdfA1b,
    )
    .unwrap();
    assert!(r.findings.iter().any(|f| f.rule == PdfARule::Content));

    // Name length: 127 passes, 128 rejected.
    let with_font_name_len = |len: usize| {
        mutate_compliant_1b(|pdf| {
            let page_id = pdf.page_ids()[0];
            let font_id = pdf
                .get_dictionary(page_id)
                .unwrap()
                .get(b"Resources")
                .unwrap()
                .as_dict()
                .unwrap()
                .get(b"Font")
                .unwrap()
                .as_dict()
                .unwrap()
                .iter()
                .next()
                .unwrap()
                .1
                .as_reference()
                .unwrap();
            let res = pdf
                .get_dictionary_mut(page_id)
                .unwrap()
                .get_mut(b"Resources")
                .unwrap()
                .as_dict_mut()
                .unwrap();
            res.get_mut(b"Font")
                .unwrap()
                .as_dict_mut()
                .unwrap()
                .set(vec![b'F'; len], Object::Reference(font_id));
        })
    };
    assert!(
        preflight_pdfa(&with_font_name_len(127), PdfAProfile::PdfA1b)
            .unwrap()
            .is_compliant()
    );
    let r = preflight_pdfa(&with_font_name_len(128), PdfAProfile::PdfA1b).unwrap();
    assert!(
        r.findings
            .iter()
            .any(|f| f.rule == PdfARule::DisallowedConstruct)
    );

    // Array length: 8,191 passes, 8,192 rejected.
    let with_w_array_len = |len: usize| {
        mutate_compliant_1b(|pdf| {
            let cid_id = find_object(pdf, |d| {
                d.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"CIDFontType2")
            });
            let widths = vec![Object::Integer(500); len];
            pdf.get_dictionary_mut(cid_id).unwrap().set(
                "W",
                Object::Array(vec![Object::Integer(0), Object::Array(widths)]),
            );
        })
    };
    assert!(
        preflight_pdfa(&with_w_array_len(8_191), PdfAProfile::PdfA1b)
            .unwrap()
            .is_compliant()
    );
    let r = preflight_pdfa(&with_w_array_len(8_192), PdfAProfile::PdfA1b).unwrap();
    assert!(
        r.findings
            .iter()
            .any(|f| f.rule == PdfARule::DisallowedConstruct)
    );

    // Dictionary length: 4,095 passes, 4,096 rejected.
    let make_bdc_dict = |len: usize| {
        let mut s = String::from("/Span << ");
        for i in 0..len {
            let _ = std::fmt::Write::write_fmt(&mut s, format_args!("/K{i} 0 "));
        }
        s.push_str(">> BDC EMC\n");
        s.into_bytes()
    };
    assert!(
        preflight_pdfa(
            &with_content_prefix(&make_bdc_dict(4_095)),
            PdfAProfile::PdfA1b
        )
        .unwrap()
        .is_compliant()
    );
    let r = preflight_pdfa(
        &with_content_prefix(&make_bdc_dict(4_096)),
        PdfAProfile::PdfA1b,
    )
    .unwrap();
    assert!(
        r.findings
            .iter()
            .any(|f| { f.rule == PdfARule::Content && f.detail.contains("4095") })
    );

    // Integer range: i32::MAX passes, i32::MAX + 1 rejected.
    assert!(
        preflight_pdfa(
            &with_content_prefix(b"/Span << /N 2147483647 >> BDC EMC\n"),
            PdfAProfile::PdfA1b
        )
        .unwrap()
        .is_compliant()
    );
    let r = preflight_pdfa(
        &with_content_prefix(b"/Span << /N 2147483648 >> BDC EMC\n"),
        PdfAProfile::PdfA1b,
    )
    .unwrap();
    assert!(r.findings.iter().any(|f| f.rule == PdfARule::Content));

    // q nesting: 28 passes, 29 gives Content.
    let make_q_nest = |depth: usize| {
        let mut s = String::new();
        for _ in 0..depth {
            s.push_str("q ");
        }
        for _ in 0..depth {
            s.push_str("Q ");
        }
        s.push('\n');
        s.into_bytes()
    };
    assert!(
        preflight_pdfa(&with_content_prefix(&make_q_nest(28)), PdfAProfile::PdfA1b)
            .unwrap()
            .is_compliant()
    );
    let r = preflight_pdfa(&with_content_prefix(&make_q_nest(29)), PdfAProfile::PdfA1b).unwrap();
    assert!(r.findings.iter().any(|f| f.rule == PdfARule::Content));
}

#[test]
fn pdfa_3b_positive_attachment_roundtrip() {
    let src = embedded_rgb_source(false);
    let xmp = pdfa_xmp(
        PdfAProfile::PdfA3b,
        Some("PDF/A-3b Sample"),
        Some("pdfc-compress"),
    );
    let payload: Vec<u8> = (0..1024).map(|i| b'a' + (i % 26) as u8).collect();
    let att = Attachment {
        name: "data.xml",
        mime: "text/xml",
        data: &payload,
        relationship: AfRelationship::Data,
        mod_date: "D:20260410120000Z",
        description: Some("Sample XML data"),
    };
    let out = convert_pdfa(&src, PdfAProfile::PdfA3b, ICC_V2, &xmp, &[att]).unwrap();

    let report = preflight_pdfa(&out, PdfAProfile::PdfA3b).unwrap();
    assert!(
        report.is_compliant(),
        "unexpected 3b findings: {:?}",
        report.findings
    );

    let after = doc::open_bounded(&out).unwrap();
    let root_id = after.trailer.get(b"Root").unwrap().as_reference().unwrap();
    let af = after
        .get_dictionary(root_id)
        .unwrap()
        .get(b"AF")
        .unwrap()
        .as_array()
        .unwrap();
    assert_eq!(af.len(), 1);

    let listed = pdfc_ops::attach::list_attachments(&after);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, "data.xml");
    let extracted = pdfc_ops::attach::extract_attachment(&after, "data.xml").unwrap();
    assert_eq!(extracted, payload);
}

#[test]
fn pdfa_3b_negatives_and_limits() {
    let src = embedded_rgb_source(false);
    let xmp_3b = pdfa_xmp(PdfAProfile::PdfA3b, Some("3b"), Some("pdfc"));
    let xmp_2b = pdfa_xmp(PdfAProfile::PdfA2b, Some("2b"), Some("pdfc"));
    let xmp_1b = pdfa_xmp(PdfAProfile::PdfA1b, Some("1b"), Some("pdfc"));
    let att = Attachment {
        name: "data.xml",
        mime: "text/xml",
        data: b"<root/>",
        relationship: AfRelationship::Data,
        mod_date: "D:20260410120000Z",
        description: None,
    };

    // Attachments rejected for PdfA2b and PdfA1b.
    assert!(matches!(
        convert_pdfa(&src, PdfAProfile::PdfA2b, ICC_V2, &xmp_2b, &[att]),
        Err(pdfc_ops::OpsError::Invalid(_))
    ));
    assert!(matches!(
        convert_pdfa(&src, PdfAProfile::PdfA1b, ICC_V2, &xmp_1b, &[att]),
        Err(pdfc_ops::OpsError::Invalid(_))
    ));

    // Duplicate names rejected.
    assert!(matches!(
        convert_pdfa(&src, PdfAProfile::PdfA3b, ICC_V2, &xmp_3b, &[att, att]),
        Err(pdfc_ops::OpsError::Invalid(_))
    ));

    let valid_3b = convert_pdfa(&src, PdfAProfile::PdfA3b, ICC_V2, &xmp_3b, &[att]).unwrap();
    let mutate_3b = |edit: fn(&mut Document<'_>)| {
        let mut pdf = Document::load(&valid_3b).unwrap();
        edit(&mut pdf);
        pdf.save()
    };

    // Missing /AFRelationship gives ExternalOrEmbeddedFile.
    let no_rel = mutate_3b(|pdf| {
        let spec_id = find_object(pdf, |d| d.has_type(b"Filespec"));
        pdf.get_dictionary_mut(spec_id)
            .unwrap()
            .remove(b"AFRelationship");
    });
    let r = preflight_pdfa(&no_rel, PdfAProfile::PdfA3b).unwrap();
    assert!(
        r.findings
            .iter()
            .any(|f| f.rule == PdfARule::ExternalOrEmbeddedFile)
    );

    // Filespec not in catalog /AF gives a finding.
    let no_af = mutate_3b(|pdf| {
        let root_id = pdf.trailer.get(b"Root").unwrap().as_reference().unwrap();
        pdf.get_dictionary_mut(root_id).unwrap().remove(b"AF");
    });
    let r = preflight_pdfa(&no_af, PdfAProfile::PdfA3b).unwrap();
    assert!(
        r.findings
            .iter()
            .any(|f| f.rule == PdfARule::ExternalOrEmbeddedFile)
    );

    // Missing /Subtype on EmbeddedFile gives a finding.
    let no_subtype = mutate_3b(|pdf| {
        let ef_id = pdf
            .objects
            .iter()
            .find_map(|(&id, o)| {
                o.as_stream()
                    .ok()
                    .filter(|s| s.dict.has_type(b"EmbeddedFile"))
                    .map(|_| id)
            })
            .unwrap();
        pdf.get_object_mut(ef_id)
            .unwrap()
            .as_stream_mut()
            .unwrap()
            .dict
            .remove(b"Subtype");
    });
    let r = preflight_pdfa(&no_subtype, PdfAProfile::PdfA3b).unwrap();
    assert!(
        r.findings
            .iter()
            .any(|f| f.rule == PdfARule::ExternalOrEmbeddedFile)
    );

    // ATTACHMENTS_MAX is Ok; ATTACHMENTS_MAX + 1 is Err(Limit).
    let names: Vec<String> = (0..=ATTACHMENTS_MAX)
        .map(|i| format!("file_{i:02}.txt"))
        .collect();
    let all_atts: Vec<Attachment<'_>> = names
        .iter()
        .map(|name| Attachment {
            name: name.as_str(),
            mime: "text/plain",
            data: b"x",
            relationship: AfRelationship::Supplement,
            mod_date: "D:20260410120000Z",
            description: None,
        })
        .collect();
    let ok_max = convert_pdfa(
        &src,
        PdfAProfile::PdfA3b,
        ICC_V2,
        &xmp_3b,
        &all_atts[..ATTACHMENTS_MAX],
    )
    .unwrap();
    assert!(
        preflight_pdfa(&ok_max, PdfAProfile::PdfA3b)
            .unwrap()
            .is_compliant()
    );
    assert!(matches!(
        convert_pdfa(&src, PdfAProfile::PdfA3b, ICC_V2, &xmp_3b, &all_atts),
        Err(pdfc_ops::OpsError::Limit(_))
    ));

    // Exact ATTACHMENT_BYTES_MAX is Ok; +1 byte is Err(Limit).
    let max_payload = vec![0u8; ATTACHMENT_BYTES_MAX];
    let at_cap = Attachment {
        name: "cap.bin",
        mime: "application/octet-stream",
        data: &max_payload,
        relationship: AfRelationship::Data,
        mod_date: "D:20260410120000Z",
        description: None,
    };
    let ok_cap = convert_pdfa(&src, PdfAProfile::PdfA3b, ICC_V2, &xmp_3b, &[at_cap]).unwrap();
    assert!(
        preflight_pdfa(&ok_cap, PdfAProfile::PdfA3b)
            .unwrap()
            .is_compliant()
    );
    let extra = Attachment {
        name: "one_more.bin",
        mime: "application/octet-stream",
        data: b"x",
        relationship: AfRelationship::Data,
        mod_date: "D:20260410120000Z",
        description: None,
    };
    assert!(matches!(
        convert_pdfa(&src, PdfAProfile::PdfA3b, ICC_V2, &xmp_3b, &[at_cap, extra]),
        Err(pdfc_ops::OpsError::Limit(_))
    ));
}

#[test]
fn archive_pages_as_1b_and_3b_and_wrappers_match() {
    let src = embedded_rgb_source(false);

    let xmp_1b = pdfa_xmp(PdfAProfile::PdfA1b, Some("Arc 1b"), Some("pdfc"));
    let out_1b = archive_pages_as(&src, PdfAProfile::PdfA1b, 72, ICC_V2, &xmp_1b).unwrap();
    assert!(out_1b.starts_with(b"%PDF-1.4"));
    assert!(
        preflight_pdfa(&out_1b, PdfAProfile::PdfA1b)
            .unwrap()
            .is_compliant()
    );

    let xmp_3b = pdfa_xmp(PdfAProfile::PdfA3b, Some("Arc 3b"), Some("pdfc"));
    let out_3b = archive_pages_as(&src, PdfAProfile::PdfA3b, 72, ICC_V2, &xmp_3b).unwrap();
    assert!(
        preflight_pdfa(&out_3b, PdfAProfile::PdfA3b)
            .unwrap()
            .is_compliant()
    );

    // Wrappers produce byte-identical output to the generalized functions.
    let xmp_2b = pdfa_2b_xmp(Some("Wrap"), Some("pdfc"));
    assert_eq!(
        xmp_2b,
        pdfa_xmp(PdfAProfile::PdfA2b, Some("Wrap"), Some("pdfc"))
    );
    assert_eq!(
        convert_pdfa_2b(&src, ICC_V2, &xmp_2b).unwrap(),
        convert_pdfa(&src, PdfAProfile::PdfA2b, ICC_V2, &xmp_2b, &[]).unwrap()
    );
    assert_eq!(
        archive_pages(&src, 72, ICC_V2, &xmp_2b).unwrap(),
        archive_pages_as(&src, PdfAProfile::PdfA2b, 72, ICC_V2, &xmp_2b).unwrap()
    );
}
