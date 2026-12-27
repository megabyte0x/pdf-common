//! Creation, embedding and rejection paths.
#![allow(clippy::unwrap_used)]
#[path = "../../pdfc-font/tests/common/mod.rs"]
mod common;
use pdfc_build::{Builder, Font, StandardFont, html_to_pdf, metadata, wrap};
use pdfc_core::{Document, Object, content::parse_content};
use pdfc_ops::doc;

fn base() -> Vec<u8> {
    let mut b = Builder::new();
    let p = b.add_page(300., 500.).unwrap();
    b.rotate(p, -90).unwrap();
    b.info("Title", "Résumé").unwrap();
    b.xmp(b"<packet/>").unwrap();
    b.text(
        p,
        &StandardFont::TimesRoman.into(),
        12.,
        [24., 20.],
        [0.; 3],
        "A (B) \\",
    )
    .unwrap();
    b.line(p, [0., 0.], [30., 40.], 2., [0.; 3]).unwrap();
    b.rectangle(p, [0., 0., 2., 2.], [1.; 3], true).unwrap();
    b.save().unwrap()
}

#[test]
fn protected_pages_cannot_be_loaded_copied_or_embedded() {
    let mut settings = pdfc_core::EncryptionSettings::aes256(b"", b"owner");
    settings.permissions = pdfc_core::Permissions::NONE;
    let bytes = Document::load(&base())
        .unwrap()
        .save_encrypted(&settings)
        .unwrap();
    let opened = Document::load(&bytes).unwrap();
    assert!(opened.was_encrypted() && !opened.is_encrypted());
    assert!(opened.xref_recovery.is_none());

    assert!(matches!(
        Builder::load(&bytes),
        Err(pdfc_build::Error::Unsupported(_))
    ));
    let mut target = Builder::new();
    assert!(matches!(
        target.copy_page(&bytes, 0),
        Err(pdfc_build::Error::Unsupported(_))
    ));
    assert!(matches!(
        target.embed_page(&bytes, 0),
        Err(pdfc_build::Error::Unsupported(_))
    ));
}

#[test]
fn create_load_copy_embed_and_flip() {
    let bytes = base();
    assert_eq!(bytes, base());
    let mut b = Builder::load(&bytes).unwrap();
    b.rectangle(0, [3., 5., 6., 10.], [0.; 3], false).unwrap();
    let page = b.copy_page(&bytes, 0).unwrap();
    let form = b.embed_page(&bytes, 0).unwrap();
    b.graphic(page, &form, [150., 0., -150., 200.]).unwrap();
    let out = b.save().unwrap();
    let pdf = doc::open_bounded(&out).unwrap();
    assert_eq!(pdf.page_ids().len(), 2);
    assert_eq!(metadata::read_info(&pdf)["Title"], "Résumé");
    assert_eq!(metadata::read_xmp(&pdf).unwrap(), b"<packet/>");
    let page = pdf.page_ids()[1];
    assert_eq!(
        pdf.get_dictionary(page)
            .unwrap()
            .get(b"Rotate")
            .unwrap()
            .as_i64()
            .unwrap(),
        270
    );
    let ids = doc::content_ids(&pdf, page);
    assert_eq!(ids.len(), 3);
    let overlay =
        doc::decode_strict(pdf.get_object(ids[2]).unwrap().as_stream().unwrap(), 2048).unwrap();
    let operations = parse_content(&overlay).unwrap();
    assert!(operations.iter().any(|op| op.operator == b"Do"));
    assert!(
        operations
            .iter()
            .any(|op| op.operator == b"cm" && op.operands[0].as_f64().unwrap() < 0.)
    );
    assert!(pdf.objects.values().any(|o| o.as_stream().is_ok_and(|s| {
        s.dict
            .get(b"Subtype")
            .and_then(Object::as_name)
            .is_ok_and(|v| v == b"Form")
    })));
}

#[test]
fn subsets_include_widths_and_unicode() {
    for data in [common::sample_truetype().build(), common::sample_cff()] {
        let mut b = Builder::new();
        let p = b.add_page(72., 72.).unwrap();
        let f = b.embed_font(&data, "AVÅ").unwrap();
        assert!((f.width("AV", 10.).unwrap() - 12.).abs() < 0.01);
        assert!(f.width("x", 12.).is_err());
        b.text(p, &f, 10., [0., 30.], [0.; 3], "AVÅ").unwrap();
        let out = b.save().unwrap();
        let pdf = Document::load(&out).unwrap();
        let parent = pdf
            .objects
            .values()
            .find_map(|o| o.as_dict().ok().filter(|d| d.has(b"ToUnicode")))
            .unwrap();
        let map = pdf
            .dereference(parent.get(b"ToUnicode").unwrap())
            .as_stream()
            .unwrap();
        let text = String::from_utf8(doc::decode_strict(map, 4096).unwrap()).unwrap();
        assert!(text.contains("<00C5>"));
        let child = pdf
            .dereference(&parent.get(b"DescendantFonts").unwrap().as_array().unwrap()[0])
            .as_dict()
            .unwrap();
        assert_eq!(child.get(b"W").unwrap().as_array().unwrap().len(), 6);
        let descriptor = pdf
            .dereference(child.get(b"FontDescriptor").unwrap())
            .as_dict()
            .unwrap();
        assert!(descriptor.has(b"FontFile2") || descriptor.has(b"FontFile3"));
    }
}

#[test]
fn transparent_pixels_and_foreign_resources() {
    let png = pdfc_png::encode(
        &[12, 34, 56, 70, 89, 1, 2, 255],
        2,
        1,
        &pdfc_png::EncodeOptions::new(pdfc_png::ColorType::Rgba),
    )
    .unwrap();
    let mut b = Builder::new();
    b.add_page(100., 100.).unwrap();
    let g = b.embed_png(&png).unwrap();
    let mut other = Builder::new();
    other.add_page(100., 100.).unwrap();
    other.embed_png(&png).unwrap();
    assert!(other.graphic(0, &g, [0., 0., 100., 100.]).is_err());
    b.graphic(0, &g, [0., 0., 100., 100.]).unwrap();
    let out = b.save().unwrap();
    let pdf = Document::load(&out).unwrap();
    let image = pdf
        .objects
        .values()
        .find_map(|o| o.as_stream().ok().filter(|s| s.dict.has(b"SMask")))
        .unwrap();
    let mask = pdf
        .dereference(image.dict.get(b"SMask").unwrap())
        .as_stream()
        .unwrap();
    assert_eq!(doc::decode_strict(mask, 2).unwrap(), [70, 255]);
    assert_eq!(
        doc::decode_strict(image, 6).unwrap(),
        [12, 34, 56, 89, 1, 2]
    );
}

#[test]
fn html_and_metrics() {
    let out =
        html_to_pdf("<h1>A &amp; B</h1><p>Hello<br>World</p><ul><li>Three</li></ul>").unwrap();
    let pdf = doc::open_bounded(&out).unwrap();
    let stream = doc::content_ids(&pdf, pdf.page_ids()[0])[0];
    let ops = parse_content(
        &doc::decode_strict(pdf.get_object(stream).unwrap().as_stream().unwrap(), 4096).unwrap(),
    )
    .unwrap();
    assert_eq!(ops.iter().filter(|op| op.operator == b"Tj").count(), 4);
    assert!(html_to_pdf("<img src='file:///x'>").is_err());
    let font = Font::from(StandardFont::Courier);
    assert!((font.width("ABC", 10.).unwrap() - 18.).abs() < 0.01);
    let lines = wrap(StandardFont::Courier, "abc defgh", 10., 24.).unwrap();
    assert_eq!(lines.concat(), "abc defgh");
    assert!(lines.iter().all(|s| font.width(s, 10.).unwrap() <= 24.));
}

#[test]
fn invalid_inputs() {
    let mut b = Builder::new();
    assert!(b.add_page(f64::NAN, 10.).is_err());
    b.add_page(100., 100.).unwrap();
    assert!(b.rotate(0, 45).is_err());
    assert!(b.embed_font(b"bad", "X").is_err());
    assert!(b.embed_png(b"bad").is_err());
    assert!(b.embed_jpeg(b"bad").is_err());
    assert!(b.copy_page(&base(), 1).is_err());
    assert!(
        b.text(
            0,
            &StandardFont::Helvetica.into(),
            10.,
            [0.; 2],
            [0.; 3],
            "汉"
        )
        .is_err()
    );
    assert!(b.line(0, [0.; 2], [1.; 2], -1., [0.; 3]).is_err());
    assert!(Builder::new().save().is_err());
}

#[test]
fn ancestry_and_line_limits_fail_closed() {
    let input = base();
    let mut pdf = Document::load(&input).unwrap();
    let id = pdf.page_ids()[0];
    pdf.get_dictionary_mut(id).unwrap().set("Parent", id);
    assert!(Builder::load(&pdf.save()).is_err());
    assert!(wrap(StandardFont::Courier, &"\n".repeat(4096), 11., 504.).is_err());
    let nested = format!("{}X{}", "<div>".repeat(60), "</div>".repeat(60));
    assert!(html_to_pdf(&nested).is_err());
    let mut a = Builder::new();
    let mut b = Builder::new();
    let face = a
        .embed_font(&common::sample_truetype().build(), "A")
        .unwrap();
    b.add_page(72., 72.).unwrap();
    assert!(b.text(0, &face, 10., [0., 0.], [0.; 3], "A").is_err());
}

#[test]
fn graphic_transformed_affine_clip_and_rejections() {
    // 2x2 RGBA image: top row red (left), green (right); bottom row blue (left), yellow (right).
    let pixels: [u8; 16] = [
        255, 0, 0, 255, 0, 255, 0, 255, // top row (y=1 in PDF)
        0, 0, 255, 255, 255, 255, 0, 255, // bottom row (y=0 in PDF)
    ];
    let png = pdfc_png::encode(
        &pixels,
        2,
        2,
        &pdfc_png::EncodeOptions::new(pdfc_png::ColorType::Rgba),
    )
    .unwrap();
    let form_src = base();

    let mut b = Builder::new();
    let p_rot = b.add_page(100., 100.).unwrap();
    let p_crop = b.add_page(100., 100.).unwrap();
    let p_rot_crop = b.add_page(100., 100.).unwrap();
    let p_form = b.add_page(200., 200.).unwrap();
    let img = b.embed_png(&png).unwrap();
    let form = b.embed_page(&form_src, 0).unwrap();

    // 90-degree CCW rotation into [20..60, 20..60]:
    // (0,0)->(60,20), (1,0)->(60,60), (0,1)->(20,20), (1,1)->(20,60).
    b.graphic_transformed(p_rot, &img, [0., 40., -40., 0., 60., 20.], None)
        .unwrap();
    // Unrotated crop to bottom-left quadrant [0..0.5, 0..0.5] (blue) in [10..50, 10..50].
    b.graphic_transformed(
        p_crop,
        &img,
        [40., 0., 0., 40., 10., 10.],
        Some([0., 0., 0.5, 0.5]),
    )
    .unwrap();
    // Rotated AND cropped to bottom-left quadrant [0..0.5, 0..0.5] (blue):
    // Maps to x in [40..60], y in [20..40] in PDF coordinates (y-down pixel y in [60..80]).
    b.graphic_transformed(
        p_rot_crop,
        &img,
        [0., 40., -40., 0., 60., 20.],
        Some([0., 0., 0.5, 0.5]),
    )
    .unwrap();
    // Embedded form with 90-degree rotation and crop.
    b.graphic_transformed(
        p_form,
        &form,
        [0., 100., -60., 0., 120., 40.],
        Some([0.1, 0.2, 0.6, 0.5]),
    )
    .unwrap();

    // Rejections on a fresh page leave no marks.
    let p_clean = b.add_page(100., 100.).unwrap();
    let mut other = Builder::new();
    other.add_page(100., 100.).unwrap();
    let foreign = other.embed_png(&png).unwrap();
    assert!(
        b.graphic_transformed(p_clean, &foreign, [10., 0., 0., 10., 0., 0.], None)
            .is_err()
    );
    for bad_matrix in [
        [0., 0., 0., 10., 0., 0.],
        [10., 20., 5., 10., 0., 0.],
        [f64::NAN, 0., 0., 10., 0., 0.],
        [2e6, 0., 0., 10., 0., 0.],
    ] {
        assert!(
            b.graphic_transformed(p_clean, &img, bad_matrix, None)
                .is_err()
        );
    }
    for bad_clip in [
        [0., 0., 0., 0.5],
        [0., 0., -0.5, 0.5],
        [0., 0., 0.5, -0.1],
        [0., 0., f64::NAN, 0.5],
    ] {
        assert!(
            b.graphic_transformed(p_clean, &img, [40., 0., 0., 40., 10., 10.], Some(bad_clip))
                .is_err()
        );
    }
    assert!(
        b.graphic_transformed(99, &img, [10., 0., 0., 10., 0., 0.], None)
            .is_err()
    );

    let out = b.save().unwrap();
    let pdf = Document::load(&out).unwrap();

    // Verify form content stream has cm, re, W, n, Do.
    let form_stream = doc::content_ids(&pdf, pdf.page_ids()[p_form])[0];
    let form_ops = parse_content(
        &doc::decode_strict(
            pdf.get_object(form_stream).unwrap().as_stream().unwrap(),
            4096,
        )
        .unwrap(),
    )
    .unwrap();
    let op_names: Vec<&[u8]> = form_ops.iter().map(|o| o.operator.as_slice()).collect();
    assert_eq!(
        op_names,
        [b"q".as_slice(), b"cm", b"re", b"W", b"n", b"Do", b"Q"]
    );

    // Verify rejected page has no content streams at all.
    assert_eq!(
        doc::content_ids(&pdf, pdf.page_ids()[p_clean]),
        [] as [(u32, u16); 0]
    );

    // Render and verify pixel colors for rotation, crop, and rotated crop.
    // Note: pdfc-render pixel y is top-down (pixel_y = 100 - pdf_y).
    let rot_img = pdfc_render::render_page(&pdf, (p_rot + 1) as u32, 1.).unwrap();
    assert_eq!(rot_img.pixel(50, 70), Some([0, 0, 255, 255])); // (0,0) blue -> pdf (50,30)
    assert_eq!(rot_img.pixel(50, 50), Some([255, 255, 0, 255])); // (1,0) yellow -> pdf (50,50)
    assert_eq!(rot_img.pixel(30, 70), Some([255, 0, 0, 255])); // (0,1) red -> pdf (30,30)
    assert_eq!(rot_img.pixel(30, 50), Some([0, 255, 0, 255])); // (1,1) green -> pdf (30,50)

    let crop_img = pdfc_render::render_page(&pdf, (p_crop + 1) as u32, 1.).unwrap();
    assert_eq!(crop_img.pixel(20, 80), Some([0, 0, 255, 255])); // bottom-left blue kept
    assert_eq!(crop_img.pixel(40, 80), Some([255, 255, 255, 255])); // bottom-right clipped
    assert_eq!(crop_img.pixel(20, 60), Some([255, 255, 255, 255])); // top-left clipped

    let rot_crop_img = pdfc_render::render_page(&pdf, (p_rot_crop + 1) as u32, 1.).unwrap();
    assert_eq!(rot_crop_img.pixel(50, 70), Some([0, 0, 255, 255])); // rotated blue quadrant kept
    assert_eq!(rot_crop_img.pixel(30, 70), Some([255, 255, 255, 255])); // red quadrant clipped
    assert_eq!(rot_crop_img.pixel(50, 50), Some([255, 255, 255, 255])); // yellow quadrant clipped
}

#[test]
#[ignore = "requires /tmp/pdfc-ref-codecs/bin/python with PyMuPDF"]
fn graphic_transformed_pymupdf_reference() {
    let pixels: [u8; 16] = [
        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
    ];
    let png = pdfc_png::encode(
        &pixels,
        2,
        2,
        &pdfc_png::EncodeOptions::new(pdfc_png::ColorType::Rgba),
    )
    .unwrap();
    let mut b = Builder::new();
    let p_rot = b.add_page(100., 100.).unwrap();
    let p_rot_crop = b.add_page(100., 100.).unwrap();
    let img = b.embed_png(&png).unwrap();
    b.graphic_transformed(p_rot, &img, [0., 40., -40., 0., 60., 20.], None)
        .unwrap();
    b.graphic_transformed(
        p_rot_crop,
        &img,
        [0., 40., -40., 0., 60., 20.],
        Some([0., 0., 0.5, 0.5]),
    )
    .unwrap();
    let bytes = b.save().unwrap();
    let pdf_path = std::env::temp_dir().join("pdfc-typeint-graphic-pymupdf.pdf");
    std::fs::write(&pdf_path, &bytes).unwrap();
    let script = r"
import sys, fitz
doc = fitz.open(sys.argv[1])
def px(page, x, y):
    pix = page.get_pixmap()
    return pix.pixel(x, y)
assert px(doc[0], 50, 70) == (0, 0, 255), px(doc[0], 50, 70)
assert px(doc[0], 50, 50) == (255, 255, 0), px(doc[0], 50, 50)
assert px(doc[0], 30, 70) == (255, 0, 0), px(doc[0], 30, 70)
assert px(doc[0], 30, 50) == (0, 255, 0), px(doc[0], 30, 50)
assert px(doc[1], 50, 70) == (0, 0, 255), px(doc[1], 50, 70)
assert px(doc[1], 30, 70) == (255, 255, 255), px(doc[1], 30, 70)
assert px(doc[1], 50, 50) == (255, 255, 255), px(doc[1], 50, 50)
";
    let out = std::process::Command::new("/tmp/pdfc-ref-codecs/bin/python")
        .args(["-c", script, pdf_path.to_str().unwrap()])
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&pdf_path);
    assert!(
        out.status.success(),
        "PyMuPDF graphic_transformed failed: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
