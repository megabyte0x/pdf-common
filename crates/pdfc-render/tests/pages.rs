//! Page rasterization through the same interpreter used for extraction.
#![allow(clippy::unwrap_used)]
#[path = "../../pdfc-content/tests/common/mod.rs"]
mod common;
#[path = "../../pdfc-font/tests/common/mod.rs"]
mod fonts;
use common::{array, fixture};
use pdfc_core::{Dictionary, Document, Error, Object, ObjectId, Stream};
use pdfc_raster::Color;
use pdfc_render::{
    Annotations, FallbackFonts, MissingFonts, OptionalContent, RenderOptions, RenderReport,
    render_page, render_with_fonts, render_with_options, render_with_report,
};

fn resource(
    doc: &mut Document<'static>,
    res: ObjectId,
    category: &str,
    name: &str,
    value: impl Into<Object<'static>>,
) {
    let id = doc.add_object(value);
    doc.get_dictionary_mut(res)
        .unwrap()
        .set(category, Dictionary::from_iter([(name, Object::from(id))]));
}
#[test]
fn path_fill_rule_stroke_and_clip() {
    let (doc,_,_)=fixture(b"q 0 0 50 100 re W n 1 0 0 rg 0 0 100 100 re 20 20 20 20 re f* Q 0 0 1 RG 4 w 55 50 m 60 50 70 50 80 50 c 90 50 95 50 v S");
    let image = render_page(&doc, 1, 1.).unwrap();
    assert_eq!(image.pixel(10, 10), Some([255, 0, 0, 255]));
    assert_eq!(image.pixel(30, 70), Some([255; 4]));
    assert_eq!(image.pixel(70, 50), Some([0, 0, 255, 255]));
    assert_eq!(image.pixel(70, 40), Some([255; 4]));
}
#[test]
fn rotation_crop_and_scale() {
    let (mut doc, page, _) = fixture(b"10 20 5 5 re f");
    let p = doc.get_dictionary_mut(page).unwrap();
    p.set("CropBox", array(&[10, 20, 90, 70]));
    p.set("Rotate", 90);
    let image = render_page(&doc, 1, 2.).unwrap();
    assert_eq!((image.width(), image.height()), (100, 160));
    assert_eq!(image.pixel(2, 2), Some([0, 0, 0, 255]));
    assert_eq!(image.pixel(20, 20), Some([255; 4]));
}
#[test]
fn transparency_group_and_form_isolation() {
    let (mut doc, _, res) = fixture(b"0 0 10 10 re q /A gs /X Do Q f");
    resource(
        &mut doc,
        res,
        "ExtGState",
        "A",
        Dictionary::from_iter([("ca", Object::from(0.5)), ("BM", Object::name("Multiply"))]),
    );
    let group = Dictionary::from_iter([("S", Object::name("Transparency")), ("I", true.into())]);
    let d = Dictionary::from_iter([
        ("Subtype", Object::name("Form")),
        ("Matrix", array(&[1, 0, 0, 1, 50, 50])),
        ("BBox", array(&[0, 0, 20, 20])),
        ("Group", group.into()),
    ]);
    resource(
        &mut doc,
        res,
        "XObject",
        "X",
        Stream::new(d, b"1 0 0 rg 0 0 50 50 re f 0 0 10 10 re f".to_vec()),
    );
    let image = render_page(&doc, 1, 1.).unwrap();
    assert_eq!(image.pixel(2, 98), Some([0, 0, 0, 255]));
    assert_eq!(image.pixel(75, 25), Some([255; 4]));
    assert_eq!(image.pixel(55, 45), image.pixel(65, 35));
    assert!(matches!(
        image.pixel(55, 45),
        Some([255, 126..=129, 126..=129, 255])
    ));
}
#[test]
fn form_local_font_overrides_page_font() {
    let (mut doc, _, res) = fixture(b"/X Do");
    let font = Dictionary::from_iter([
        ("Subtype", Object::name("Type1")),
        ("BaseFont", Object::name("Helvetica")),
    ]);
    resource(&mut doc, res, "Font", "F", font);
    let local = Dictionary::from_iter([
        ("Subtype", Object::name("Type1")),
        ("BaseFont", Object::name("Courier")),
    ]);
    let fonts = Dictionary::from_iter([("F", Object::from(local))]);
    let resources = Dictionary::from_iter([("Font", Object::from(fonts))]);
    let form = Dictionary::from_iter([
        ("Subtype", Object::name("Form")),
        ("Resources", resources.into()),
        ("BBox", array(&[0, 0, 40, 40])),
        ("Matrix", array(&[2, 0, 0, 2, 10, 5])),
    ]);
    resource(
        &mut doc,
        res,
        "XObject",
        "X",
        Stream::new(form, b"BT /F 10 Tf 2 3 Td (AA) Tj ET".to_vec()),
    );
    let glyphs = pdfc_text::extract_page(&doc, 1).unwrap();
    assert!((glyphs[1].matrix.e - 26.).abs() < 0.01);
    assert!(render_page(&doc, 1, 1.).is_err());
    let font = fonts::sample_truetype().build();
    let image = render_with_fonts(&doc, 1, 1., &[(b"Courier", &font)], Color::TRANSPARENT).unwrap();
    assert!(image.pixels().iter().any(|p| p[3] > 128));
}
fn image_dict(w: i32, h: i32, space: &str) -> Dictionary<'static> {
    Dictionary::from_iter([
        ("Subtype", Object::name("Image")),
        ("Width", w.into()),
        ("Height", h.into()),
        ("ColorSpace", Object::name(space)),
        ("BitsPerComponent", 8.into()),
    ])
}
#[test]
fn compressed_samples_with_soft_mask() {
    let (mut doc, _, res) = fixture(b"100 0 0 100 0 0 cm /Im Do");
    let mask = doc.add_object(Stream::new(image_dict(1, 2, "DeviceGray"), vec![255, 128]));
    let mut d = image_dict(1, 2, "DeviceRGB");
    d.set("SMask", mask);
    d.set("Filter", Object::name("FlateDecode"));
    resource(
        &mut doc,
        res,
        "XObject",
        "Im",
        Stream::new(d, pdfc_flate::zlib_compress(&[255, 0, 0, 0, 0, 255], 6)),
    );
    let image = render_page(&doc, 1, 1.).unwrap();
    assert_eq!(image.pixel(10, 20), Some([255, 0, 0, 255]));
    assert_eq!(image.pixel(10, 80), Some([127, 127, 255, 255]));
}
#[test]
fn inline_stencil_and_jpeg() {
    let (mut doc,_,res)=fixture(b"q 0 1 0 rg 100 0 0 50 0 50 cm BI /W 2 /H 1 /IM true /BPC 1 ID \x40 EI Q 100 0 0 50 0 0 cm /Im Do");
    let mut d = image_dict(2, 2, "DeviceRGB");
    d.set("Filter", Object::name("DCTDecode"));
    let bytes = pdfc_jpeg::encode(
        &[255, 0, 0].repeat(4),
        2,
        2,
        pdfc_jpeg::PixelFormat::Rgb8,
        &pdfc_jpeg::EncodeOptions::default(),
    )
    .unwrap();
    resource(&mut doc, res, "XObject", "Im", Stream::new(d, bytes));
    let image = render_page(&doc, 1, 1.).unwrap();
    assert_eq!(image.pixel(25, 20), Some([0, 255, 0, 255]));
    assert_eq!(image.pixel(75, 20), Some([255; 4]));
    assert!(matches!(
        image.pixel(20, 75),
        Some([245..=255, 0..=10, 0..=10, 255])
    ));
}
fn type1_font(glyphs: &[(&str, &[u8])], subrs: &[&[u8]]) -> Vec<u8> {
    let mut bytes = b"%!PS-AdobeFont-1.0\ncurrentfile eexec\n".to_vec();
    let mut plain = b"abcd /lenIV -1 def ".to_vec();
    if !subrs.is_empty() {
        plain.extend(format!("/Subrs {} array ", subrs.len()).as_bytes());
        for (i, subr) in subrs.iter().enumerate() {
            plain.extend(format!("dup {i} {} RD ", subr.len()).as_bytes());
            plain.extend(*subr);
            plain.extend(b" NP ");
        }
        plain.extend(b"ND ");
    }
    plain.extend(format!("/CharStrings {} dict dup begin ", glyphs.len()).as_bytes());
    for (name, prog) in glyphs {
        plain.extend(format!("/{name} {} RD ", prog.len()).as_bytes());
        plain.extend(*prog);
        plain.extend(b" ND ");
    }
    plain.extend(b"end ");
    let mut seed = 55665u16;
    for b in plain {
        let cipher = b ^ (seed >> 8) as u8;
        bytes.push(cipher);
        seed = seed
            .wrapping_add(u16::from(cipher))
            .wrapping_mul(52845)
            .wrapping_add(22719);
    }
    bytes
}
fn type1() -> Vec<u8> {
    type1_font(
        &[(
            "A",
            &[
                139, 248, 136, 13, 139, 139, 21, 248, 136, 6, 248, 236, 7, 252, 136, 6, 9, 14,
            ],
        )],
        &[],
    )
}
#[test]
fn embedded_programs_paint_visible_glyphs() {
    let bare = fonts::cff_table(
        &fonts::sample_charstrings(),
        &fonts::SAMPLE_SIDS,
        &fonts::sample_local_subrs(),
        &fonts::sample_global_subrs(),
    );
    for (key, bytes) in [
        ("FontFile2", fonts::sample_truetype().build()),
        ("FontFile3", fonts::sample_cff()),
        ("FontFile3", bare),
        ("FontFile", type1()),
    ] {
        let (mut doc, _, res) = fixture(b"BT /F 60 Tf 10 20 Td (A) Tj ET");
        let stream = doc.add_object(Stream::new(Dictionary::new(), bytes));
        let descriptor = Dictionary::from_iter([(key, Object::from(stream))]);
        let d = Dictionary::from_iter([
            (
                "Subtype",
                Object::name(if key == "FontFile2" {
                    "TrueType"
                } else {
                    "Type1"
                }),
            ),
            ("FirstChar", 65.into()),
            ("Widths", array(&[600])),
            ("FontDescriptor", descriptor.into()),
        ]);
        resource(&mut doc, res, "Font", "F", d);
        let pdf = doc.save_modern();
        let loaded = Document::load(&pdf).unwrap();
        let image = render_page(&loaded, 1, 1.).unwrap();
        assert!(
            image.pixels().iter().filter(|p| p[0] < 128).count() > 100,
            "{key}"
        );
        assert_eq!(image.pixel(5, 5), Some([255; 4]));
    }
}
#[test]
fn reject_unsupported_paint_and_excessive_output() {
    for program in [
        "/Missing Do",
        "/Pattern cs /Missing scn",
        "/Unknown cs",
        "/Shade sh",
        "0 0 m 1 0 0 0 0 0 cm S",
        "BI /W 16385 /H 1 /CS /G /BPC 8 ID a EI",
    ] {
        let (doc, _, _) = fixture(program.as_bytes());
        assert!(render_page(&doc, 1, 1.).is_err(), "{program}");
    }
    let (doc, _, _) = fixture(b"");
    for scale in [f32::NAN, f32::INFINITY, -1., 0., 100.] {
        assert!(render_page(&doc, 1, scale).is_err());
    }
}

#[test]
fn page_rejects_million_toggle_dashes_including_hairlines() {
    for prefix in ["1 w", "0 w", "10 0 0 1 0 0 cm 0 w"] {
        let program = format!("{prefix} 1 J [0.00001 0.00001] 0 d 0 50 m 10000 50 l S");
        let (doc, _, _) = fixture(program.as_bytes());
        assert!(matches!(
            render_page(&doc, 1, 1.),
            Err(Error::Limit("stroke expansion"))
        ));
    }
}

#[test]
fn dash_budget_survives_restore_and_form_calls() {
    let program = b"q 1 J 4 w [1 1] 0 d 0 150 m 1000 150 l S Q";
    let (single, _, _) = fixture(program);
    render_page(&single, 1, 1.).unwrap();
    let (mut doc, _, res) = fixture(&b"/X Do ".repeat(16));
    let form = Dictionary::from_iter([
        ("Subtype", Object::name("Form")),
        ("BBox", array(&[0, 0, 100, 100])),
    ]);
    resource(
        &mut doc,
        res,
        "XObject",
        "X",
        Stream::new(form, program.to_vec()),
    );
    assert!(matches!(
        render_page(&doc, 1, 1.),
        Err(Error::Limit("stroke expansion"))
    ));
}

#[test]
fn expanded_curves_are_bounded_for_fill_clip_and_stroke() {
    let curves = "1000000 0 -1000000 1 0 0 c ".repeat(40);
    for op in ["f", "W n", "S"] {
        let program = format!("0 0 m {curves}{op}");
        let (doc, _, _) = fixture(program.as_bytes());
        assert!(
            matches!(render_page(&doc, 1, 1.), Err(Error::Limit(_))),
            "{op}"
        );
    }
}

#[test]
fn png_predictor_tags_and_intermediate_filters_fit() {
    for chained in [false, true] {
        let (mut doc, _, res) = fixture(b"100 0 0 100 0 0 cm /Im Do");
        let mut d = image_dict(32, 64, "DeviceGray");
        let params =
            Dictionary::from_iter([("Predictor", Object::from(15)), ("Columns", 1.into())]);
        let mut rows = Vec::with_capacity(4096);
        for i in 0..2048 {
            rows.extend([0, if i < 1024 { 32 } else { 160 }]);
        }
        let flate = Object::name("FlateDecode");
        let data = if chained {
            d.set("Filter", Object::Array(vec![flate.clone(), flate]));
            d.set(
                "DecodeParms",
                Object::Array(vec![Object::Null, params.into()]),
            );
            let stored = pdfc_flate::zlib_compress(&rows, 0);
            assert!(stored.len() > rows.len());
            pdfc_flate::zlib_compress(&stored, 6)
        } else {
            d.set("Filter", flate);
            d.set("DecodeParms", params);
            pdfc_flate::zlib_compress(&rows, 6)
        };
        assert!(data.len() < 2048);
        resource(&mut doc, res, "XObject", "Im", Stream::new(d, data));
        let image = render_page(&doc, 1, 1.).unwrap();
        assert_eq!(image.pixel(10, 20), Some([32, 32, 32, 255]));
        assert_eq!(image.pixel(10, 80), Some([160, 160, 160, 255]));
    }
}

#[test]
fn excessive_intermediate_image_bytes_fail() {
    let (mut doc, _, res) = fixture(b"100 0 0 100 0 0 cm /Im Do");
    let mut d = image_dict(1, 1, "DeviceGray");
    d.set(
        "Filter",
        Object::Array(vec![
            Object::name("FlateDecode"),
            Object::name("ASCIIHexDecode"),
        ]),
    );
    let data = pdfc_flate::zlib_compress(&vec![b'0'; 65536], 6);
    resource(&mut doc, res, "XObject", "Im", Stream::new(d, data));
    assert!(matches!(render_page(&doc, 1, 1.), Err(Error::Limit(_))));
}

#[test]
fn repeated_glyphs_match_path_painting_across_rows_and_colors() {
    let font = fonts::sample_truetype().build();
    let draw = |prefix: &str| {
        let program = format!(
            "{prefix} BT /F 9 Tf 10 145 Td (AOVH) Tj 1 0 0 rg 0 -12 Td (AOVH) Tj 0 -12 Td (AOVH) Tj 0.25 -12.5 Td (AOVH) Tj ET"
        );
        let (mut doc, page, res) = fixture(program.as_bytes());
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("MediaBox", array(&[0, 0, 100, 320]));
        resource(
            &mut doc,
            res,
            "Font",
            "F",
            Dictionary::from_iter([
                ("Subtype", Object::name("Type1")),
                ("BaseFont", Object::name("Helvetica")),
            ]),
        );
        render_with_fonts(&doc, 1, 1., &[(b"Helvetica", &font)], Color::TRANSPARENT).unwrap()
    };
    // Clipping the unused last column forces the ordinary path painter.
    let expected = draw("0 0 99 320 re W n");
    let actual = draw("");
    assert!(actual.pixels().iter().any(|p| p[0] > 0));
    assert_eq!(actual.data(), expected.data());
}

#[test]
fn negative_fractional_rectangles_match_explicit_paths() {
    let (rect, _, _) = fixture(b"1 0 0 rg 30.5 40.25 -17 -15 re f*");
    let (path, _, _) =
        fixture(b"1 0 0 rg 30.5 40.25 m 13.5 40.25 l 13.5 25.25 l 30.5 25.25 l h f*");
    assert_eq!(
        render_page(&rect, 1, 1.25).unwrap().data(),
        render_page(&path, 1, 1.25).unwrap().data()
    );
}

fn reals(values: &[f64]) -> Object<'static> {
    Object::Array(values.iter().copied().map(Object::Real).collect())
}

#[test]
fn user_unit_scales_viewport_and_preserves_glyph_coordinates() {
    let font_bytes = fonts::sample_truetype().build();
    let (mut doc, page, res) = fixture(b"1 0 0 rg 10 20 15 10 re f BT /F 12 Tf 20 30 Td (A) Tj ET");
    let p = doc.get_dictionary_mut(page).unwrap();
    p.set("CropBox", array(&[10, 20, 90, 70]));
    p.set("Rotate", 90);
    p.set("UserUnit", Object::Real(2.0));
    resource(
        &mut doc,
        res,
        "Font",
        "F",
        Dictionary::from_iter([
            ("Subtype", Object::name("Type1")),
            ("BaseFont", Object::name("Helvetica")),
        ]),
    );
    // Extraction keeps unrotated default user space coordinates (unscaled by UserUnit).
    let glyphs = pdfc_text::extract_page(&doc, 1).unwrap();
    assert_eq!(glyphs.len(), 1);
    assert!((glyphs[0].matrix.e - 20.0).abs() < 0.01);
    assert!((glyphs[0].matrix.f - 30.0).abs() < 0.01);

    // Viewport applies UserUnit once: CropBox 80x50 * UserUnit 2.0 * scale 1.0, rotated 90 -> 100x160.
    let image = render_with_options(
        &doc,
        1,
        RenderOptions {
            scale: 1.0,
            fonts: &[(b"Helvetica", &font_bytes)],
            background: Color::WHITE,
            ..RenderOptions::default()
        },
    )
    .unwrap();
    assert_eq!((image.width(), image.height()), (100, 160));
    assert_eq!(image.pixel(5, 5), Some([255, 0, 0, 255]));
    assert_eq!(image.pixel(50, 50), Some([255, 255, 255, 255]));
}

#[test]
fn text_clipping_modes_4_through_7_accumulate_until_et() {
    let font_bytes = fonts::sample_truetype().build();
    let make_doc = |program: &[u8]| {
        let (mut doc, _, res) = fixture(program);
        let stream = doc.add_object(Stream::new(Dictionary::new(), font_bytes.clone()));
        let descriptor = Dictionary::from_iter([("FontFile2", Object::from(stream))]);
        resource(
            &mut doc,
            res,
            "Font",
            "F",
            Dictionary::from_iter([
                ("Subtype", Object::name("TrueType")),
                ("FirstChar", 65.into()),
                ("Widths", array(&[600])),
                ("FontDescriptor", descriptor.into()),
            ]),
        );
        doc
    };

    // Mode 7 (clip only): red rect is clipped to the glyph outline, then Q restores unclipped state.
    let doc7 = make_doc(
        b"q BT /F 60 Tf 7 Tr 10 20 Td (A) Tj ET 1 0 0 rg 0 0 100 100 re f Q 0 0 1 rg 80 0 20 20 re f",
    );
    let img7 = render_page(&doc7, 1, 1.0).unwrap();
    let red_pixels = img7
        .pixels()
        .iter()
        .filter(|p| p[0] > 200 && p[1] < 50 && p[2] < 50)
        .count();
    assert!(red_pixels > 100 && red_pixels < 4000, "red={red_pixels}");
    // Outside glyph remains white; after Q, bottom-right blue rect paints unclipped.
    assert_eq!(img7.pixel(5, 5), Some([255, 255, 255, 255]));
    assert_eq!(img7.pixel(90, 90), Some([0, 0, 255, 255]));

    // Mode 7 accumulates across multiple glyphs until ET (second glyph is NOT clipped by first).
    let doc_two = make_doc(
        b"q BT /F 50 Tf 7 Tr 5 20 Td (A) Tj 45 0 Td (A) Tj ET 0 1 0 rg 0 0 100 100 re f Q",
    );
    let img_two = render_page(&doc_two, 1, 1.0).unwrap();
    let img_ref = &img_two;
    let left_green = (0..50)
        .flat_map(|x| (0..100).map(move |y| img_ref.pixel(x, y).unwrap()))
        .filter(|p| p[1] > 200 && p[0] < 50)
        .count();
    let right_green = (50..100)
        .flat_map(|x| (0..100).map(move |y| img_ref.pixel(x, y).unwrap()))
        .filter(|p| p[1] > 200 && p[0] < 50)
        .count();
    assert!(
        left_green > 80 && right_green > 80,
        "{left_green} {right_green}"
    );

    // Mode 7 followed immediately by a second BT...ET block clips the second text object.
    let doc_bt_bt = make_doc(
        b"BT /F 60 Tf 7 Tr 10 20 Td (A) Tj ET BT /F 60 Tf 0 Tr 1 0 0 rg 10 20 Td (A) Tj ET",
    );
    let img_bt = render_page(&doc_bt_bt, 1, 1.0).unwrap();
    assert!(
        img_bt
            .pixels()
            .iter()
            .filter(|p| p[0] > 200 && p[1] < 50)
            .count()
            > 100
    );

    // Modes 4, 5, 6 paint and clip; mode 3 is invisible and does not clip.
    for mode in [4, 5, 6] {
        let prog = format!(
            "q 0 0 1 rg 0 1 0 RG 2 w BT /F 60 Tf {mode} Tr 10 20 Td (A) Tj ET 1 0 0 rg 0 0 100 100 re f Q"
        );
        let img = render_page(&make_doc(prog.as_bytes()), 1, 1.0).unwrap();
        assert_eq!(img.pixel(5, 5), Some([255, 255, 255, 255]), "mode {mode}");
        assert!(
            img.pixels().iter().filter(|p| p[0] > 180).count() > 80,
            "mode {mode}"
        );
    }
    let doc3 = make_doc(b"BT /F 60 Tf 3 Tr 10 20 Td (A) Tj ET");
    let img3 = render_page(&doc3, 1, 1.0).unwrap();
    assert!(img3.pixels().iter().all(|&p| p == [255, 255, 255, 255]));
}

#[test]
fn axial_and_radial_shadings_and_patterns() {
    // 1. Axial shading with Type 3 stitching function (red -> green -> blue) and Extend.
    let (mut doc, _, res) = fixture(b"/S1 sh");
    let f1 = Dictionary::from_iter([
        ("FunctionType", Object::from(2)),
        ("Domain", reals(&[0.0, 1.0])),
        ("C0", reals(&[1.0, 0.0, 0.0])),
        ("C1", reals(&[0.0, 1.0, 0.0])),
        ("N", Object::Real(1.0)),
    ]);
    let f2 = Dictionary::from_iter([
        ("FunctionType", Object::from(2)),
        ("Domain", reals(&[0.0, 1.0])),
        ("C0", reals(&[0.0, 1.0, 0.0])),
        ("C1", reals(&[0.0, 0.0, 1.0])),
        ("N", Object::Real(1.0)),
    ]);
    let stitch = Dictionary::from_iter([
        ("FunctionType", Object::from(3)),
        ("Domain", reals(&[0.0, 1.0])),
        ("Functions", Object::Array(vec![f1.into(), f2.into()])),
        ("Bounds", reals(&[0.5])),
        ("Encode", reals(&[0.0, 1.0, 0.0, 1.0])),
    ]);
    let axial = Dictionary::from_iter([
        ("ShadingType", Object::from(2)),
        ("ColorSpace", Object::name("DeviceRGB")),
        ("Coords", reals(&[20.0, 0.0, 80.0, 0.0])),
        ("Extend", Object::Array(vec![true.into(), false.into()])),
        ("Function", stitch.into()),
    ]);
    resource(&mut doc, res, "Shading", "S1", axial);
    let img = render_page(&doc, 1, 1.0).unwrap();
    // Left of 20 extends red; midpoint 50 is green; right of 80 is not extended (white bg).
    assert_eq!(img.pixel(5, 50), Some([255, 0, 0, 255]));
    let mid = img.pixel(50, 50).unwrap();
    assert!(mid[1] >= 250 && mid[0] <= 5 && mid[2] <= 5, "{mid:?}");
    assert_eq!(img.pixel(95, 50), Some([255, 255, 255, 255]));

    // 2. Radial shading with Type 0 sampled function used inside a PatternType 2 with Background.
    let (mut doc, _, res) = fixture(b"/Pattern cs /P1 scn 0 0 100 100 re f");
    let sampled_fn = doc.add_object(Stream::new(
        Dictionary::from_iter([
            ("FunctionType", Object::from(0)),
            ("Domain", reals(&[0.0, 1.0])),
            ("Range", reals(&[0.0, 1.0, 0.0, 1.0, 0.0, 1.0])),
            ("Size", array(&[2])),
            ("BitsPerSample", 8.into()),
        ]),
        vec![255, 0, 0, 0, 0, 255],
    ));
    let radial = Dictionary::from_iter([
        ("ShadingType", Object::from(3)),
        ("ColorSpace", Object::name("DeviceRGB")),
        ("Coords", reals(&[50.0, 50.0, 0.0, 50.0, 50.0, 25.0])),
        ("Background", reals(&[0.0, 1.0, 0.0])),
        ("Extend", Object::Array(vec![false.into(), false.into()])),
        ("Function", sampled_fn.into()),
    ]);
    let pat = Dictionary::from_iter([("PatternType", Object::from(2)), ("Shading", radial.into())]);
    resource(&mut doc, res, "Pattern", "P1", pat);
    let img = render_page(&doc, 1, 1.0).unwrap();
    // Center is red; corner outside r=25 shows green Background.
    let center = img.pixel(50, 50).unwrap();
    assert!(center[0] > 230 && center[2] < 25, "{center:?}");
    assert_eq!(img.pixel(5, 5), Some([0, 255, 0, 255]));

    // 3. Unsupported ShadingType (type 8) fails explicitly.
    let (mut doc, _, res) = fixture(b"/Bad sh");
    resource(
        &mut doc,
        res,
        "Shading",
        "Bad",
        Dictionary::from_iter([("ShadingType", Object::from(8))]),
    );
    assert!(matches!(
        render_page(&doc, 1, 1.0),
        Err(Error::Unsupported(_))
    ));
}

#[test]
fn bounded_tiling_patterns_colored_uncolored_and_limits() {
    // 1. Colored tiling pattern (PaintType 1): 20x20 step with red 10x10 square in bottom-left.
    let (mut doc, _, res) = fixture(b"/Pattern cs /P1 scn 0 0 100 100 re f");
    let pat_dict = Dictionary::from_iter([
        ("PatternType", Object::from(1)),
        ("PaintType", 1.into()),
        ("TilingType", 1.into()),
        ("BBox", array(&[0, 0, 20, 20])),
        ("XStep", 20.into()),
        ("YStep", 20.into()),
        ("Resources", Dictionary::new().into()),
    ]);
    resource(
        &mut doc,
        res,
        "Pattern",
        "P1",
        Stream::new(pat_dict, b"1 0 0 rg 0 0 10 10 re f".to_vec()),
    );
    let img = render_page(&doc, 1, 1.0).unwrap();
    // PDF (5, 5) -> device (5, 95): red; PDF (15, 5) -> device (15, 95): white; PDF (25, 25) -> device (25, 75): red.
    assert_eq!(img.pixel(5, 95), Some([255, 0, 0, 255]));
    assert_eq!(img.pixel(15, 95), Some([255, 255, 255, 255]));
    assert_eq!(img.pixel(25, 75), Some([255, 0, 0, 255]));

    // 2. Uncolored tiling pattern (PaintType 2) tinted blue on left half and green on right half.
    let (mut doc, _, res) =
        fixture(b"/CsPat cs 0 0 1 /P2 scn 0 0 50 100 re f 0 1 0 /P2 scn 50 0 50 100 re f");
    let cs = Object::Array(vec![Object::name("Pattern"), Object::name("DeviceRGB")]);
    let cs_id = doc.add_object(cs);
    let uncolored_dict = Dictionary::from_iter([
        ("PatternType", Object::from(1)),
        ("PaintType", 2.into()),
        ("TilingType", 1.into()),
        ("BBox", array(&[0, 0, 20, 20])),
        ("XStep", 20.into()),
        ("YStep", 20.into()),
        ("Resources", Dictionary::new().into()),
    ]);
    let pat_id = doc.add_object(Stream::new(uncolored_dict, b"0 0 10 10 re f".to_vec()));
    let r = doc.get_dictionary_mut(res).unwrap();
    r.set(
        "ColorSpace",
        Dictionary::from_iter([("CsPat", Object::from(cs_id))]),
    );
    r.set(
        "Pattern",
        Dictionary::from_iter([("P2", Object::from(pat_id))]),
    );
    let img = render_page(&doc, 1, 1.0).unwrap();
    assert_eq!(img.pixel(5, 95), Some([0, 0, 255, 255]));
    assert_eq!(img.pixel(65, 95), Some([0, 255, 0, 255]));
    assert_eq!(img.pixel(15, 95), Some([255, 255, 255, 255]));

    // 3. Excessive repeated cells rejected cleanly with Error::Limit.
    let (mut doc, _, res) = fixture(b"/Pattern cs /Tiny scn 0 0 100 100 re f");
    let tiny_dict = Dictionary::from_iter([
        ("PatternType", Object::from(1)),
        ("PaintType", 1.into()),
        ("TilingType", 1.into()),
        ("BBox", reals(&[0.0, 0.0, 0.05, 0.05])),
        ("XStep", Object::Real(0.05)),
        ("YStep", Object::Real(0.05)),
        ("Resources", Dictionary::new().into()),
    ]);
    resource(
        &mut doc,
        res,
        "Pattern",
        "Tiny",
        Stream::new(tiny_dict, b"0 0 0.05 0.05 re f".to_vec()),
    );
    assert!(matches!(
        render_page(&doc, 1, 1.0),
        Err(Error::Limit("pattern cells"))
    ));

    // 4. Self-recursive tiling pattern hits nesting limit.
    let (mut doc, _, res) = fixture(b"/Pattern cs /Loop scn 0 0 40 40 re f");
    let loop_id = doc.new_object_id();
    let pat_res = Dictionary::from_iter([(
        "Pattern",
        Object::Dictionary(Dictionary::from_iter([("Loop", Object::from(loop_id))])),
    )]);
    let loop_dict = Dictionary::from_iter([
        ("PatternType", Object::from(1)),
        ("PaintType", 1.into()),
        ("TilingType", 1.into()),
        ("BBox", array(&[0, 0, 20, 20])),
        ("XStep", 20.into()),
        ("YStep", 20.into()),
        ("Resources", pat_res.into()),
    ]);
    doc.objects.insert(
        loop_id,
        Stream::new(loop_dict, b"/Pattern cs /Loop scn 0 0 20 20 re f".to_vec()).into(),
    );
    doc.get_dictionary_mut(res).unwrap().set(
        "Pattern",
        Dictionary::from_iter([("Loop", Object::from(loop_id))]),
    );
    assert!(matches!(render_page(&doc, 1, 1.0), Err(Error::Limit(_))));
}

#[test]
fn graphics_state_soft_masks_alpha_luminosity_and_transfer() {
    // 1. Alpha soft mask on left half + /SMask /None clearing it for bottom-right blue rect.
    let (mut doc, _, res) =
        fixture(b"q /GS1 gs 1 0 0 rg 0 0 100 100 re f /GSNone gs 0 0 1 rg 80 0 20 20 re f Q");
    let alpha_gs = doc.add_object(Dictionary::from_iter([("ca", Object::Real(0.5))]));
    let mask_res = Dictionary::from_iter([(
        "ExtGState",
        Object::Dictionary(Dictionary::from_iter([("Half", Object::from(alpha_gs))])),
    )]);
    let mask_form = doc.add_object(Stream::new(
        Dictionary::from_iter([
            ("Subtype", Object::name("Form")),
            ("BBox", array(&[0, 0, 50, 100])),
            (
                "Group",
                Dictionary::from_iter([("S", Object::name("Transparency"))]).into(),
            ),
            ("Resources", mask_res.into()),
        ]),
        b"/Half gs 0 g 0 0 50 100 re f".to_vec(),
    ));
    let smask = Dictionary::from_iter([("S", Object::name("Alpha")), ("G", mask_form.into())]);
    let gs1 = doc.add_object(Dictionary::from_iter([("SMask", Object::from(smask))]));
    let gs_none = doc.add_object(Dictionary::from_iter([("SMask", Object::name("None"))]));
    doc.get_dictionary_mut(res).unwrap().set(
        "ExtGState",
        Dictionary::from_iter([
            ("GS1", Object::from(gs1)),
            ("GSNone", Object::from(gs_none)),
        ]),
    );
    let img = render_page(&doc, 1, 1.0).unwrap();
    // Left half has alpha 0.5 red over white -> ~[255, 128, 128].
    assert!(matches!(
        img.pixel(25, 50),
        Some([255, 126..=129, 126..=129, 255])
    ));
    // Right half outside mask BBox has alpha 0 -> white.
    assert_eq!(img.pixel(75, 50), Some([255, 255, 255, 255]));
    // After /SMask /None, blue rect is opaque.
    assert_eq!(img.pixel(90, 90), Some([0, 0, 255, 255]));

    // 2. Luminosity soft mask with /BC [0.0] and inverting /TR function.
    let (mut doc, _, res) = fixture(b"/GSLum gs 0 1 0 rg 0 0 100 100 re f");
    let mask_form = doc.add_object(Stream::new(
        Dictionary::from_iter([
            ("Subtype", Object::name("Form")),
            ("BBox", array(&[0, 0, 50, 100])),
            (
                "Group",
                Dictionary::from_iter([
                    ("S", Object::name("Transparency")),
                    ("CS", Object::name("DeviceGray")),
                ])
                .into(),
            ),
        ]),
        b"1 g 0 0 50 100 re f".to_vec(),
    ));
    let invert_tr = Dictionary::from_iter([
        ("FunctionType", Object::from(2)),
        ("Domain", reals(&[0.0, 1.0])),
        ("C0", reals(&[1.0])),
        ("C1", reals(&[0.0])),
        ("N", Object::Real(1.0)),
    ]);
    let smask = Dictionary::from_iter([
        ("S", Object::name("Luminosity")),
        ("G", mask_form.into()),
        ("BC", reals(&[0.0])),
        ("TR", invert_tr.into()),
    ]);
    resource(
        &mut doc,
        res,
        "ExtGState",
        "GSLum",
        Dictionary::from_iter([("SMask", Object::from(smask))]),
    );
    let img = render_page(&doc, 1, 1.0).unwrap();
    // White in mask (lum=1) inverted by TR -> 0 (hides green -> white bg).
    // Outside mask BBox (BC=0) inverted by TR -> 1 (shows full green).
    assert_eq!(img.pixel(25, 50), Some([255, 255, 255, 255]));
    assert_eq!(img.pixel(75, 50), Some([0, 255, 0, 255]));

    // 3. Recursive soft mask hits nesting limit.
    let (mut doc, _, res) = fixture(b"/Loop gs");
    let gs_id = doc.new_object_id();
    let form_res = Dictionary::from_iter([(
        "ExtGState",
        Object::Dictionary(Dictionary::from_iter([("Loop", Object::from(gs_id))])),
    )]);
    let loop_form = doc.add_object(Stream::new(
        Dictionary::from_iter([
            ("Subtype", Object::name("Form")),
            ("BBox", array(&[0, 0, 100, 100])),
            (
                "Group",
                Dictionary::from_iter([("S", Object::name("Transparency"))]).into(),
            ),
            ("Resources", form_res.into()),
        ]),
        b"/Loop gs 0 0 10 10 re f".to_vec(),
    ));
    doc.objects.insert(
        gs_id,
        Dictionary::from_iter([(
            "SMask",
            Object::from(Dictionary::from_iter([
                ("S", Object::name("Alpha")),
                ("G", loop_form.into()),
            ])),
        )])
        .into(),
    );
    doc.get_dictionary_mut(res).unwrap().set(
        "ExtGState",
        Dictionary::from_iter([("Loop", Object::from(gs_id))]),
    );
    assert!(matches!(render_page(&doc, 1, 1.0), Err(Error::Limit(_))));
}

#[test]
fn optional_content_visibility_ocg_ocmd_ve_and_policies() {
    let (mut doc, _, res) = fixture(
        b"/OC /LOn BDC 1 0 0 rg 0 0 25 100 re f EMC \
          /OC /LOff BDC 0 1 0 rg 25 0 25 100 re f EMC \
          /OC /LVe BDC 50 0 25 100 re f EMC \
          /XOff Do /XOn Do",
    );
    let ocg_on = doc.add_object(Dictionary::from_iter([
        ("Type", Object::name("OCG")),
        ("Name", Object::string_literal("OnLayer")),
    ]));
    let ocg_off = doc.add_object(Dictionary::from_iter([
        ("Type", Object::name("OCG")),
        ("Name", Object::string_literal("OffLayer")),
    ]));
    // OCMD with Visibility Expression: And(ocg_on, Not(ocg_off)) -> true!
    let ocmd_ve = doc.add_object(Dictionary::from_iter([
        ("Type", Object::name("OCMD")),
        (
            "VE",
            Object::Array(vec![
                Object::name("And"),
                ocg_on.into(),
                Object::Array(vec![Object::name("Not"), ocg_off.into()]),
            ]),
        ),
    ]));
    let form_off = doc.add_object(Stream::new(
        Dictionary::from_iter([
            ("Subtype", Object::name("Form")),
            ("BBox", array(&[75, 0, 100, 50])),
            ("OC", ocg_off.into()),
        ]),
        b"0 0 1 rg 75 0 25 50 re f".to_vec(),
    ));
    let form_on = doc.add_object(Stream::new(
        Dictionary::from_iter([
            ("Subtype", Object::name("Form")),
            ("BBox", array(&[75, 50, 100, 100])),
            ("OC", ocg_on.into()),
        ]),
        b"0 0 1 rg 75 50 25 50 re f".to_vec(),
    ));
    let r = doc.get_dictionary_mut(res).unwrap();
    r.set(
        "Properties",
        Dictionary::from_iter([
            ("LOn", Object::from(ocg_on)),
            ("LOff", Object::from(ocg_off)),
            ("LVe", Object::from(ocmd_ve)),
        ]),
    );
    r.set(
        "XObject",
        Dictionary::from_iter([
            ("XOff", Object::from(form_off)),
            ("XOn", Object::from(form_on)),
        ]),
    );
    let root = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
    let d_cfg = Dictionary::from_iter([
        ("BaseState", Object::name("ON")),
        ("OFF", Object::Array(vec![ocg_off.into()])),
    ]);
    doc.get_dictionary_mut(root).unwrap().set(
        "OCProperties",
        Dictionary::from_iter([
            ("OCGs", Object::Array(vec![ocg_on.into(), ocg_off.into()])),
            ("D", d_cfg.into()),
        ]),
    );

    // Default render_page rejects OC.
    assert!(matches!(
        render_page(&doc, 1, 1.0),
        Err(Error::Unsupported("optional content"))
    ));

    // DefaultView hides LOff and XOff, shows LOn, LVe (using green set inside hidden LOff!), and XOn.
    let img = render_with_options(
        &doc,
        1,
        RenderOptions {
            optional_content: OptionalContent::DefaultView,
            ..RenderOptions::default()
        },
    )
    .unwrap();
    assert_eq!(img.pixel(12, 50), Some([255, 0, 0, 255]));
    assert_eq!(img.pixel(37, 50), Some([255, 255, 255, 255]));
    // Green color state change inside hidden BDC persisted to LVe!
    assert_eq!(img.pixel(62, 50), Some([0, 255, 0, 255]));
    assert_eq!(img.pixel(87, 75), Some([255, 255, 255, 255]));
    assert_eq!(img.pixel(87, 25), Some([0, 0, 255, 255]));

    // ShowAll renders even OFF layers.
    let all = render_with_options(
        &doc,
        1,
        RenderOptions {
            optional_content: OptionalContent::ShowAll,
            ..RenderOptions::default()
        },
    )
    .unwrap();
    assert_eq!(all.pixel(37, 50), Some([0, 255, 0, 255]));
    assert_eq!(all.pixel(87, 75), Some([0, 0, 255, 255]));
}

#[test]
fn static_annotation_normal_appearances_and_flags() {
    let (mut doc, page, _) = fixture(b"");
    // 1. Direct /AP /N stream with BBox [0 0 10 10] mapped to Rect [10 10 50 50].
    let ap_direct = doc.add_object(Stream::new(
        Dictionary::from_iter([
            ("Subtype", Object::name("Form")),
            ("BBox", array(&[0, 0, 10, 10])),
        ]),
        b"1 0 0 rg 0 0 10 10 re f".to_vec(),
    ));
    let annot1 = doc.add_object(Dictionary::from_iter([
        ("Type", Object::name("Annot")),
        ("Subtype", Object::name("Stamp")),
        ("Rect", array(&[10, 10, 50, 50])),
        (
            "AP",
            Dictionary::from_iter([("N", Object::from(ap_direct))]).into(),
        ),
        // Static action must never be executed or fail rendering.
        (
            "A",
            Dictionary::from_iter([
                ("S", Object::name("JavaScript")),
                ("JS", Object::string_literal("app.alert(1)")),
            ])
            .into(),
        ),
    ]));
    // 2. Widget with state subdictionary (/Yes selected by /AS) mapped to Rect [60 10 90 40].
    let ap_yes = doc.add_object(Stream::new(
        Dictionary::from_iter([
            ("Subtype", Object::name("Form")),
            ("BBox", array(&[0, 0, 20, 20])),
        ]),
        b"0 1 0 rg 0 0 20 20 re f".to_vec(),
    ));
    let ap_off = doc.add_object(Stream::new(
        Dictionary::from_iter([
            ("Subtype", Object::name("Form")),
            ("BBox", array(&[0, 0, 20, 20])),
        ]),
        b"0 0 1 rg 0 0 20 20 re f".to_vec(),
    ));
    let annot2 = doc.add_object(Dictionary::from_iter([
        ("Type", Object::name("Annot")),
        ("Subtype", Object::name("Widget")),
        ("Rect", array(&[60, 10, 90, 40])),
        ("AS", Object::name("Yes")),
        (
            "AP",
            Dictionary::from_iter([(
                "N",
                Object::from(Dictionary::from_iter([
                    ("Yes", Object::from(ap_yes)),
                    ("Off", Object::from(ap_off)),
                ])),
            )])
            .into(),
        ),
    ]));
    // 3. Hidden annotation (F = 2) must be skipped.
    let annot_hidden = doc.add_object(Dictionary::from_iter([
        ("Type", Object::name("Annot")),
        ("Rect", array(&[10, 60, 50, 90])),
        ("F", Object::from(2)),
        (
            "AP",
            Dictionary::from_iter([("N", Object::from(ap_direct))]).into(),
        ),
    ]));
    doc.get_dictionary_mut(page).unwrap().set(
        "Annots",
        Object::Array(vec![annot1.into(), annot2.into(), annot_hidden.into()]),
    );

    // Default render_page ignores annotations.
    let ignored = render_page(&doc, 1, 1.0).unwrap();
    assert_eq!(ignored.pixel(30, 70), Some([255, 255, 255, 255]));

    // NormalAppearance renders annot1 (red) and annot2 (green), skips annot_hidden.
    let rendered = render_with_options(
        &doc,
        1,
        RenderOptions {
            annotations: Annotations::NormalAppearance,
            ..RenderOptions::default()
        },
    )
    .unwrap();
    assert_eq!(rendered.pixel(30, 70), Some([255, 0, 0, 255]));
    assert_eq!(rendered.pixel(75, 75), Some([0, 255, 0, 255]));
    assert_eq!(rendered.pixel(30, 25), Some([255, 255, 255, 255]));
}

#[test]
fn type3_glyphs_colored_d0_and_uncolored_d1() {
    let (mut doc, _, res) = fixture(b"1 0 0 rg BT /F3 20 Tf 10 40 Td (AB) Tj ET");
    // Glyph A: d0 (colored) paints green box 0..80 x 0..80 in glyph space.
    let glyph_a = doc.add_object(Stream::new(
        Dictionary::new(),
        b"100 0 d0 0 1 0 rg 0 0 80 80 re f".to_vec(),
    ));
    // Glyph B: d1 (uncolored) tries to set gray 0, but stays locked to enclosing red fill!
    let glyph_b = doc.add_object(Stream::new(
        Dictionary::new(),
        b"100 0 0 0 80 80 d1 0 g 0 0 80 80 re f".to_vec(),
    ));
    let char_procs =
        Dictionary::from_iter([("ga", Object::from(glyph_a)), ("gb", Object::from(glyph_b))]);
    let encoding = Dictionary::from_iter([(
        "Differences",
        Object::Array(vec![65.into(), Object::name("ga"), Object::name("gb")]),
    )]);
    // FontMatrix 0.01: glyph width 100 -> 1.0 em -> 20 pt advance!
    // Box 80x80 -> 0.8 em -> 16x16 pt!
    let font = Dictionary::from_iter([
        ("Subtype", Object::name("Type3")),
        ("FontBBox", array(&[0, 0, 100, 100])),
        ("FontMatrix", reals(&[0.01, 0.0, 0.0, 0.01, 0.0, 0.0])),
        ("CharProcs", char_procs.into()),
        ("Encoding", encoding.into()),
        ("FirstChar", 65.into()),
        ("LastChar", 66.into()),
        ("Widths", array(&[100, 100])),
    ]);
    resource(&mut doc, res, "Font", "F3", font);
    let img = render_page(&doc, 1, 1.0).unwrap();
    // Glyph A at PDF x=[10..26], y=[40..56] -> device x=18, y=52 is green.
    assert_eq!(img.pixel(18, 52), Some([0, 255, 0, 255]));
    // Gap between A and B at x=28 is white.
    assert_eq!(img.pixel(28, 52), Some([255, 255, 255, 255]));
    // Glyph B at PDF x=[30..46], y=[40..56] -> device x=38, y=52 is red (not black!).
    assert_eq!(img.pixel(38, 52), Some([255, 0, 0, 255]));

    // Self-recursive Type 3 CharProc hits nesting limit.
    let (mut doc, _, res) = fixture(b"BT /F3 20 Tf 10 40 Td (A) Tj ET");
    let rec = doc.add_object(Stream::new(
        Dictionary::new(),
        b"100 0 d0 BT /F3 20 Tf (A) Tj ET".to_vec(),
    ));
    let font = Dictionary::from_iter([
        ("Subtype", Object::name("Type3")),
        ("FontBBox", array(&[0, 0, 100, 100])),
        ("FontMatrix", reals(&[0.01, 0.0, 0.0, 0.01, 0.0, 0.0])),
        (
            "CharProcs",
            Dictionary::from_iter([("ga", Object::from(rec))]).into(),
        ),
        (
            "Encoding",
            Dictionary::from_iter([(
                "Differences",
                Object::Array(vec![65.into(), Object::name("ga")]),
            )])
            .into(),
        ),
        ("FirstChar", 65.into()),
        ("LastChar", 65.into()),
        ("Widths", array(&[100])),
    ]);
    resource(&mut doc, res, "Font", "F3", font);
    assert!(matches!(render_page(&doc, 1, 1.0), Err(Error::Limit(_))));
}

#[test]
#[ignore = "requires /tmp/pdfc-ref-codecs/bin/python with PyMuPDF and pypdfium2"]
fn pymupdf_and_pdfium_pixel_parity() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let py_script = r#"
import sys, json, fitz, pypdfium2 as pdfium
pdf_bytes = sys.stdin.buffer.read()
cfg = json.loads(sys.argv[1])
annots = cfg["annots"]

# PyMuPDF
mdoc = fitz.open(stream=pdf_bytes, filetype="pdf")
mpage = mdoc[0]
mpix = mpage.get_pixmap(alpha=False, annots=annots)
m_w, m_h = mpix.width, mpix.height
m_rgb = mpix.samples

# PDFium
pdoc = pdfium.PdfDocument(pdf_bytes)
ppage = pdoc[0]
flags = pdfium.raw.FPDF_ANNOT if annots else 0
pbmp = ppage.render(scale=1.0, no_smoothtext=False, no_smoothimage=False, no_smoothpath=False, rev_byteorder=False, draw_annots=annots)
pil = pbmp.to_pil().convert("RGB")
p_w, p_h = pil.size
p_rgb = pil.tobytes()

out = {
    "mupdf": [m_w, m_h, list(m_rgb)],
    "pdfium": [p_w, p_h, list(p_rgb)],
}
sys.stdout.write(json.dumps(out))
"#;

    let compare = |name: &str,
                   doc: &Document<'_>,
                   opts: RenderOptions<'_>,
                   tol: u8,
                   check_pdfium: bool,
                   check_mupdf: bool| {
        let pdf = doc.save_modern();
        let loaded = Document::load(&pdf).unwrap();
        let actual = render_with_options(&loaded, 1, opts).unwrap();
        let actual_rgb = actual.to_rgb8([255, 255, 255]);
        let cfg = format!(
            "{{\"annots\":{}}}",
            opts.annotations == Annotations::NormalAppearance
        );
        let mut child = Command::new("/tmp/pdfc-ref-codecs/bin/python")
            .args(["-c", py_script, &cfg])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.as_mut().unwrap().write_all(&pdf).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "{name} python failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = String::from_utf8(out.stdout).unwrap();
        // Parse minimal JSON {"mupdf": [w, h, [...]], "pdfium": [w, h, [...]]}
        let parse_engine = |key: &str| -> (u32, u32, Vec<u8>) {
            let pat = format!("\"{key}\": [");
            let start = text.find(&pat).unwrap() + pat.len();
            let rest = &text[start..];
            let c1 = rest.find(',').unwrap();
            let w: u32 = rest[..c1].trim().parse().unwrap();
            let rest = &rest[c1 + 1..];
            let c2 = rest.find(',').unwrap();
            let h: u32 = rest[..c2].trim().parse().unwrap();
            let b_start = rest.find('[').unwrap() + 1;
            let b_end = rest[b_start..].find(']').unwrap() + b_start;
            let bytes: Vec<u8> = rest[b_start..b_end]
                .split(',')
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.trim().parse::<u8>().unwrap())
                .collect();
            (w, h, bytes)
        };
        for (engine, enabled) in [("mupdf", check_mupdf), ("pdfium", check_pdfium)] {
            if !enabled {
                continue;
            }
            let (rw, rh, ref_rgb) = parse_engine(engine);
            assert_eq!(
                (actual.width(), actual.height()),
                (rw, rh),
                "{name} vs {engine} dimensions"
            );
            assert_eq!(actual_rgb.len(), ref_rgb.len());
            let mut max_diff = 0u8;
            let mut bad_pixels = 0usize;
            for (a, b) in actual_rgb
                .as_chunks::<3>()
                .0
                .iter()
                .zip(ref_rgb.as_chunks::<3>().0)
            {
                let d = a[0]
                    .abs_diff(b[0])
                    .max(a[1].abs_diff(b[1]))
                    .max(a[2].abs_diff(b[2]));
                max_diff = max_diff.max(d);
                if d > tol {
                    bad_pixels += 1;
                }
            }
            let total = (rw * rh) as usize;
            eprintln!(
                "{name:20} vs {engine:6}: {rw}x{rh} bad_pixels={bad_pixels}/{total} max_diff={max_diff} (tol={tol})"
            );
            // Allow at most 2% edge/cutoff pixels to exceed channel tolerance (e.g., non-extended shading edge).
            assert!(
                bad_pixels * 100 <= total * 2,
                "{name} vs {engine}: bad_pixels={bad_pixels}/{total} max_diff={max_diff} (tol={tol})"
            );
        }
    };

    // 1. Axial shading (Type 3 stitching) — tol 10 accounts for 0.5px pixel-center vs pixel-corner
    // sampling difference on a 30px full-scale ramp (0.5/30 * 255 ≈ 4.25 + LUT quantization).
    {
        let (mut doc, _, res) = fixture(b"/S1 sh");
        let f1 = Dictionary::from_iter([
            ("FunctionType", Object::from(2)),
            ("Domain", reals(&[0.0, 1.0])),
            ("C0", reals(&[1.0, 0.0, 0.0])),
            ("C1", reals(&[0.0, 1.0, 0.0])),
            ("N", Object::Real(1.0)),
        ]);
        let f2 = Dictionary::from_iter([
            ("FunctionType", Object::from(2)),
            ("Domain", reals(&[0.0, 1.0])),
            ("C0", reals(&[0.0, 1.0, 0.0])),
            ("C1", reals(&[0.0, 0.0, 1.0])),
            ("N", Object::Real(1.0)),
        ]);
        let stitch = Dictionary::from_iter([
            ("FunctionType", Object::from(3)),
            ("Domain", reals(&[0.0, 1.0])),
            ("Functions", Object::Array(vec![f1.into(), f2.into()])),
            ("Bounds", reals(&[0.5])),
            ("Encode", reals(&[0.0, 1.0, 0.0, 1.0])),
        ]);
        let axial = Dictionary::from_iter([
            ("ShadingType", Object::from(2)),
            ("ColorSpace", Object::name("DeviceRGB")),
            ("Coords", reals(&[20.0, 0.0, 80.0, 0.0])),
            ("Extend", Object::Array(vec![true.into(), false.into()])),
            ("Function", stitch.into()),
        ]);
        resource(&mut doc, res, "Shading", "S1", axial);
        compare(
            "axial_stitch",
            &doc,
            RenderOptions::default(),
            10,
            true,
            true,
        );
    }

    // 2. Radial shading pattern with Background
    {
        let (mut doc, _, res) = fixture(b"/Pattern cs /P1 scn 0 0 100 100 re f");
        let f = Dictionary::from_iter([
            ("FunctionType", Object::from(2)),
            ("Domain", reals(&[0.0, 1.0])),
            ("C0", reals(&[1.0, 0.0, 0.0])),
            ("C1", reals(&[0.0, 0.0, 1.0])),
            ("N", Object::Real(1.0)),
        ]);
        let radial = Dictionary::from_iter([
            ("ShadingType", Object::from(3)),
            ("ColorSpace", Object::name("DeviceRGB")),
            ("Coords", reals(&[50.0, 50.0, 0.0, 50.0, 50.0, 30.0])),
            ("Background", reals(&[0.0, 1.0, 0.0])),
            ("Extend", Object::Array(vec![false.into(), false.into()])),
            ("Function", f.into()),
        ]);
        let pat =
            Dictionary::from_iter([("PatternType", Object::from(2)), ("Shading", radial.into())]);
        resource(&mut doc, res, "Pattern", "P1", pat);
        compare(
            "radial_pattern",
            &doc,
            RenderOptions::default(),
            10,
            true,
            true,
        );
    }

    // 3. Colored & uncolored tiling patterns
    {
        let (mut doc, _, res) = fixture(
            b"/Pattern cs /P1 scn 0 0 50 100 re f /CsPat cs 0 0 1 /P2 scn 50 0 50 100 re f",
        );
        let cs = doc.add_object(Object::Array(vec![
            Object::name("Pattern"),
            Object::name("DeviceRGB"),
        ]));
        let p1 = doc.add_object(Stream::new(
            Dictionary::from_iter([
                ("PatternType", Object::from(1)),
                ("PaintType", 1.into()),
                ("TilingType", 1.into()),
                ("BBox", array(&[0, 0, 20, 20])),
                ("XStep", 20.into()),
                ("YStep", 20.into()),
                ("Resources", Dictionary::new().into()),
            ]),
            b"1 0 0 rg 0 0 10 10 re f".to_vec(),
        ));
        let p2 = doc.add_object(Stream::new(
            Dictionary::from_iter([
                ("PatternType", Object::from(1)),
                ("PaintType", 2.into()),
                ("TilingType", 1.into()),
                ("BBox", array(&[0, 0, 20, 20])),
                ("XStep", 20.into()),
                ("YStep", 20.into()),
                ("Resources", Dictionary::new().into()),
            ]),
            b"0 0 10 10 re f".to_vec(),
        ));
        let r = doc.get_dictionary_mut(res).unwrap();
        r.set(
            "ColorSpace",
            Dictionary::from_iter([("CsPat", Object::from(cs))]),
        );
        r.set(
            "Pattern",
            Dictionary::from_iter([("P1", Object::from(p1)), ("P2", Object::from(p2))]),
        );
        compare(
            "tiling_patterns",
            &doc,
            RenderOptions::default(),
            4,
            true,
            true,
        );
    }

    // 4. Luminosity soft mask with BC and TR
    {
        let (mut doc, _, res) = fixture(b"/GSLum gs 0 1 0 rg 0 0 100 100 re f");
        let mask_form = doc.add_object(Stream::new(
            Dictionary::from_iter([
                ("Subtype", Object::name("Form")),
                ("BBox", array(&[0, 0, 50, 100])),
                (
                    "Group",
                    Dictionary::from_iter([
                        ("S", Object::name("Transparency")),
                        ("CS", Object::name("DeviceGray")),
                    ])
                    .into(),
                ),
            ]),
            b"1 g 0 0 50 100 re f".to_vec(),
        ));
        let invert_tr = Dictionary::from_iter([
            ("FunctionType", Object::from(2)),
            ("Domain", reals(&[0.0, 1.0])),
            ("C0", reals(&[1.0])),
            ("C1", reals(&[0.0])),
            ("N", Object::Real(1.0)),
        ]);
        let smask = Dictionary::from_iter([
            ("S", Object::name("Luminosity")),
            ("G", mask_form.into()),
            ("BC", reals(&[0.0])),
            ("TR", invert_tr.into()),
        ]);
        resource(
            &mut doc,
            res,
            "ExtGState",
            "GSLum",
            Dictionary::from_iter([("SMask", Object::from(smask))]),
        );
        compare(
            "soft_mask_lum_tr",
            &doc,
            RenderOptions::default(),
            4,
            true,
            true,
        );
    }

    // 5. Optional content layers (OCG + OCMD VE)
    {
        let (mut doc, _, res) = fixture(
            b"/OC /LOn BDC 1 0 0 rg 0 0 30 100 re f EMC \
              /OC /LOff BDC 0 1 0 rg 30 0 30 100 re f EMC \
              /OC /LVe BDC 60 0 40 100 re f EMC",
        );
        let ocg_on = doc.add_object(Dictionary::from_iter([
            ("Type", Object::name("OCG")),
            ("Name", Object::string_literal("On")),
        ]));
        let ocg_off = doc.add_object(Dictionary::from_iter([
            ("Type", Object::name("OCG")),
            ("Name", Object::string_literal("Off")),
        ]));
        let ocmd_ve = doc.add_object(Dictionary::from_iter([
            ("Type", Object::name("OCMD")),
            (
                "VE",
                Object::Array(vec![
                    Object::name("And"),
                    ocg_on.into(),
                    Object::Array(vec![Object::name("Not"), ocg_off.into()]),
                ]),
            ),
        ]));
        doc.get_dictionary_mut(res).unwrap().set(
            "Properties",
            Dictionary::from_iter([
                ("LOn", Object::from(ocg_on)),
                ("LOff", Object::from(ocg_off)),
                ("LVe", Object::from(ocmd_ve)),
            ]),
        );
        let root = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
        let d_cfg = Dictionary::from_iter([
            ("BaseState", Object::name("ON")),
            ("OFF", Object::Array(vec![ocg_off.into()])),
        ]);
        doc.get_dictionary_mut(root).unwrap().set(
            "OCProperties",
            Dictionary::from_iter([
                ("OCGs", Object::Array(vec![ocg_on.into(), ocg_off.into()])),
                ("D", d_cfg.into()),
            ]),
        );
        compare(
            "optional_content",
            &doc,
            RenderOptions {
                optional_content: OptionalContent::DefaultView,
                ..RenderOptions::default()
            },
            4,
            true,
            true,
        );
    }

    // 6. Static annotation normal appearances
    {
        let (mut doc, page, _) = fixture(b"");
        let ap = doc.add_object(Stream::new(
            Dictionary::from_iter([
                ("Subtype", Object::name("Form")),
                ("BBox", array(&[0, 0, 10, 10])),
            ]),
            b"1 0 0 rg 0 0 10 10 re f".to_vec(),
        ));
        let annot = doc.add_object(Dictionary::from_iter([
            ("Type", Object::name("Annot")),
            ("Subtype", Object::name("Stamp")),
            ("Rect", array(&[10, 10, 50, 50])),
            (
                "AP",
                Dictionary::from_iter([("N", Object::from(ap))]).into(),
            ),
        ]));
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("Annots", Object::Array(vec![annot.into()]));
        compare(
            "annotation_normal",
            &doc,
            RenderOptions {
                annotations: Annotations::NormalAppearance,
                ..RenderOptions::default()
            },
            4,
            true,
            true,
        );
    }

    // 7. Type 3 glyphs (d0 colored & d1 uncolored)
    {
        let (mut doc, _, res) = fixture(b"1 0 0 rg BT /F3 20 Tf 10 40 Td (AB) Tj ET");
        let ga = doc.add_object(Stream::new(
            Dictionary::new(),
            b"100 0 d0 0 1 0 rg 0 0 80 80 re f".to_vec(),
        ));
        let gb = doc.add_object(Stream::new(
            Dictionary::new(),
            b"100 0 0 0 80 80 d1 0 0 80 80 re f".to_vec(),
        ));
        let font = Dictionary::from_iter([
            ("Subtype", Object::name("Type3")),
            ("FontBBox", array(&[0, 0, 100, 100])),
            ("FontMatrix", reals(&[0.01, 0.0, 0.0, 0.01, 0.0, 0.0])),
            (
                "CharProcs",
                Dictionary::from_iter([("ga", Object::from(ga)), ("gb", Object::from(gb))]).into(),
            ),
            (
                "Encoding",
                Dictionary::from_iter([(
                    "Differences",
                    Object::Array(vec![65.into(), Object::name("ga"), Object::name("gb")]),
                )])
                .into(),
            ),
            ("FirstChar", 65.into()),
            ("LastChar", 66.into()),
            ("Widths", array(&[100, 100])),
        ]);
        resource(&mut doc, res, "Font", "F3", font);
        compare(
            "type3_glyphs",
            &doc,
            RenderOptions::default(),
            4,
            true,
            true,
        );
    }

    // 8. Text clipping mode 7
    {
        let font_bytes = fonts::sample_truetype().build();
        let (mut doc, _, res) =
            fixture(b"q BT /F 60 Tf 7 Tr 10 20 Td (A) Tj ET 1 0 0 rg 0 0 100 100 re f Q");
        let stream = doc.add_object(Stream::new(Dictionary::new(), font_bytes));
        let descriptor = Dictionary::from_iter([("FontFile2", Object::from(stream))]);
        resource(
            &mut doc,
            res,
            "Font",
            "F",
            Dictionary::from_iter([
                ("Subtype", Object::name("TrueType")),
                ("FirstChar", 65.into()),
                ("Widths", array(&[600])),
                ("FontDescriptor", descriptor.into()),
            ]),
        );
        compare(
            "text_clip_mode7",
            &doc,
            RenderOptions::default(),
            16,
            true,
            true,
        );
    }

    // 9. UserUnit = 2.0 + Rotate = 90 + CropBox
    {
        let (mut doc, page, _) = fixture(b"1 0 0 rg 10 20 15 10 re f");
        let p = doc.get_dictionary_mut(page).unwrap();
        p.set("CropBox", array(&[10, 20, 90, 70]));
        p.set("Rotate", 90);
        p.set("UserUnit", Object::Real(2.0));
        // Note: PyMuPDF applies UserUnit to page.rect; PDFium requires multiplying scale by UserUnit or handles it natively depending on version.
        compare(
            "user_unit_rotated",
            &doc,
            RenderOptions::default(),
            4,
            false,
            true,
        );
    }

    // 10. Alpha soft mask with /SMask /None reset
    {
        let (mut doc, _, res) =
            fixture(b"q /GS1 gs 1 0 0 rg 0 0 100 100 re f /GSNone gs 0 0 1 rg 80 0 20 20 re f Q");
        let alpha_gs = doc.add_object(Dictionary::from_iter([("ca", Object::Real(0.5))]));
        let mask_res = Dictionary::from_iter([(
            "ExtGState",
            Object::Dictionary(Dictionary::from_iter([("Half", Object::from(alpha_gs))])),
        )]);
        let mask_form = doc.add_object(Stream::new(
            Dictionary::from_iter([
                ("Subtype", Object::name("Form")),
                ("BBox", array(&[0, 0, 50, 100])),
                (
                    "Group",
                    Dictionary::from_iter([("S", Object::name("Transparency"))]).into(),
                ),
                ("Resources", mask_res.into()),
            ]),
            b"/Half gs 0 g 0 0 50 100 re f".to_vec(),
        ));
        let smask = Dictionary::from_iter([("S", Object::name("Alpha")), ("G", mask_form.into())]);
        let gs1 = doc.add_object(Dictionary::from_iter([("SMask", Object::from(smask))]));
        let gs_none = doc.add_object(Dictionary::from_iter([("SMask", Object::name("None"))]));
        doc.get_dictionary_mut(res).unwrap().set(
            "ExtGState",
            Dictionary::from_iter([
                ("GS1", Object::from(gs1)),
                ("GSNone", Object::from(gs_none)),
            ]),
        );
        compare(
            "soft_mask_alpha",
            &doc,
            RenderOptions::default(),
            2,
            true,
            true,
        );
    }

    // 11. RGB JP2 (inferred) rendered image
    {
        let color_jp2 = include_bytes!("../../pdfc-jpx/tests/color.jp2");
        let (mut doc, page, res) = fixture(b"73 0 0 39 0 0 cm /I Do");
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("MediaBox", array(&[0, 0, 73, 39]));
        let d = Dictionary::from_iter([
            ("Subtype", Object::name("Image")),
            ("Width", 73.into()),
            ("Height", 39.into()),
            ("Filter", Object::name("JPXDecode")),
        ]);
        let id = doc.add_object(Stream::new(d, color_jp2.to_vec()));
        doc.get_dictionary_mut(res)
            .unwrap()
            .set("XObject", Dictionary::from_iter([("I", Object::from(id))]));
        compare("jpx_rgb_jp2", &doc, RenderOptions::default(), 2, true, true);
    }

    // 12. Lab D50 vector fills + 8-bit Lab image (Range [-128, 127, -128, 127] matches both engines)
    {
        let (mut doc, _, res) =
            fixture(b"/L cs 50 60 0 sc 0 0 50 100 re f 50 0 0 100 50 0 cm /I Do");
        let lab_id = doc.add_object(Object::Array(vec![
            Object::name("Lab"),
            Dictionary::from_iter([
                ("WhitePoint", reals(&[0.96422, 1.0, 0.82521])),
                ("Range", array(&[-128, 127, -128, 127])),
            ])
            .into(),
        ]));
        let img = doc.add_object(Stream::new(
            Dictionary::from_iter([
                ("Subtype", Object::name("Image")),
                ("Width", 1.into()),
                ("Height", 1.into()),
                ("BitsPerComponent", 8.into()),
                ("ColorSpace", lab_id.into()),
            ]),
            vec![128, 188, 128],
        ));
        let r = doc.get_dictionary_mut(res).unwrap();
        r.set(
            "ColorSpace",
            Dictionary::from_iter([("L", Object::from(lab_id))]),
        );
        r.set("XObject", Dictionary::from_iter([("I", Object::from(img))]));
        compare(
            "lab_fill_and_image",
            &doc,
            RenderOptions::default(),
            4,
            true,
            true,
        );
    }

    // 13. ICC Gray (N=1), RGB v4 (N=3), and CMYK LUT8 (N=4) fills + images
    {
        let gray_icc = include_bytes!("../../pdfc-color/tests/data/gray_v2.icc");
        let rgb_icc = include_bytes!("../../pdfc-color/tests/data/v4.icc");
        let cmyk_icc = include_bytes!("../../pdfc-color/tests/data/cmyk_lut8_lab.icc");
        let (mut doc, _, res) = fixture(
            b"/G cs 0.5 sc 0 0 34 50 re f \
              /R cs 0.25 0.5 0.75 sc 34 0 33 50 re f \
              /C cs 0.333333 0.666667 0.333333 0 sc 67 0 33 50 re f \
              q 34 0 0 50 0 50 cm /IG Do Q \
              q 33 0 0 50 34 50 cm /IR Do Q \
              q 33 0 0 50 67 50 cm /IC Do Q",
        );
        let mk_icc = |doc: &mut Document<'static>, n: i32, bytes: &[u8]| -> ObjectId {
            let id = doc.add_object(Stream::new(
                Dictionary::from_iter([("N", Object::from(n))]),
                bytes.to_vec(),
            ));
            doc.add_object(Object::Array(vec![Object::name("ICCBased"), id.into()]))
        };
        let cs_g = mk_icc(&mut doc, 1, gray_icc);
        let cs_r = mk_icc(&mut doc, 3, rgb_icc);
        let cs_c = mk_icc(&mut doc, 4, cmyk_icc);
        let mk_img = |doc: &mut Document<'static>, cs_id: ObjectId, data: Vec<u8>| {
            doc.add_object(Stream::new(
                Dictionary::from_iter([
                    ("Subtype", Object::name("Image")),
                    ("Width", 1.into()),
                    ("Height", 1.into()),
                    ("BitsPerComponent", 8.into()),
                    ("ColorSpace", cs_id.into()),
                ]),
                data,
            ))
        };
        let ig = mk_img(&mut doc, cs_g, vec![128]);
        let ir = mk_img(&mut doc, cs_r, vec![64, 128, 191]);
        let ic = mk_img(&mut doc, cs_c, vec![85, 170, 85, 0]);
        let r = doc.get_dictionary_mut(res).unwrap();
        r.set(
            "ColorSpace",
            Dictionary::from_iter([
                ("G", Object::from(cs_g)),
                ("R", Object::from(cs_r)),
                ("C", Object::from(cs_c)),
            ]),
        );
        r.set(
            "XObject",
            Dictionary::from_iter([
                ("IG", Object::from(ig)),
                ("IR", Object::from(ir)),
                ("IC", Object::from(ic)),
            ]),
        );
        compare(
            "icc_gray_rgb_cmyk",
            &doc,
            RenderOptions::default(),
            8,
            true,
            true,
        );
    }

    // 14. Separation fill + image
    {
        let (mut doc, _, res) = fixture(b"/S cs 0.6 sc 0 0 50 100 re f 50 0 0 100 50 0 cm /I Do");
        let tint = Dictionary::from_iter([
            ("FunctionType", Object::from(2)),
            ("Domain", reals(&[0.0, 1.0])),
            ("C0", reals(&[1.0, 1.0, 1.0])),
            ("C1", reals(&[0.8, 0.1, 0.2])),
            ("N", Object::Real(1.0)),
        ]);
        let sep_id = doc.add_object(Object::Array(vec![
            Object::name("Separation"),
            Object::name("SpotCrimson"),
            Object::name("DeviceRGB"),
            tint.into(),
        ]));
        let img = doc.add_object(Stream::new(
            Dictionary::from_iter([
                ("Subtype", Object::name("Image")),
                ("Width", 1.into()),
                ("Height", 1.into()),
                ("BitsPerComponent", 8.into()),
                ("ColorSpace", sep_id.into()),
            ]),
            vec![153],
        ));
        let r = doc.get_dictionary_mut(res).unwrap();
        r.set(
            "ColorSpace",
            Dictionary::from_iter([("S", Object::from(sep_id))]),
        );
        r.set("XObject", Dictionary::from_iter([("I", Object::from(img))]));
        compare(
            "separation_fill_img",
            &doc,
            RenderOptions::default(),
            3,
            true,
            true,
        );
    }

    // 15. DeviceN (2-component with Type 4 PostScript tint transform) fill + image
    {
        let (mut doc, _, res) =
            fixture(b"/D cs 0.8 0.4 scn 0 0 50 100 re f 50 0 0 100 50 0 cm /I Do");
        let ps = doc.add_object(Stream::new(
            Dictionary::from_iter([
                ("FunctionType", Object::from(4)),
                ("Domain", array(&[0, 1, 0, 1])),
                ("Range", array(&[0, 1, 0, 1, 0, 1])),
            ]),
            b"{ 0.2 }".to_vec(),
        ));
        let devicen_id = doc.add_object(Object::Array(vec![
            Object::name("DeviceN"),
            Object::Array(vec![Object::name("InkA"), Object::name("InkB")]),
            Object::name("DeviceRGB"),
            ps.into(),
        ]));
        let img = doc.add_object(Stream::new(
            Dictionary::from_iter([
                ("Subtype", Object::name("Image")),
                ("Width", 1.into()),
                ("Height", 1.into()),
                ("BitsPerComponent", 8.into()),
                ("ColorSpace", devicen_id.into()),
            ]),
            vec![204, 102],
        ));
        let r = doc.get_dictionary_mut(res).unwrap();
        r.set(
            "ColorSpace",
            Dictionary::from_iter([("D", Object::from(devicen_id))]),
        );
        r.set("XObject", Dictionary::from_iter([("I", Object::from(img))]));
        compare(
            "devicen_fill_img",
            &doc,
            RenderOptions::default(),
            3,
            true,
            true,
        );
    }

    // Type 4 free-form Gouraud triangle mesh parity.
    {
        let (mut doc, _, res) = fixture(b"/S1 sh");
        let mut data = Vec::new();
        let push_v = |buf: &mut Vec<u8>, flag: u8, x: f64, y: f64, r: u8, g: u8, b: u8| {
            buf.push(flag);
            let ux = ((x / 100.0) * 65535.0).round() as u16;
            let uy = ((y / 100.0) * 65535.0).round() as u16;
            buf.extend_from_slice(&ux.to_be_bytes());
            buf.extend_from_slice(&uy.to_be_bytes());
            buf.extend_from_slice(&[r, g, b]);
        };
        push_v(&mut data, 0, 10.0, 10.0, 255, 0, 0);
        push_v(&mut data, 0, 90.0, 10.0, 0, 255, 0);
        push_v(&mut data, 0, 50.0, 90.0, 0, 0, 255);
        let sh = Stream::new(
            Dictionary::from_iter([
                ("ShadingType", Object::from(4)),
                ("ColorSpace", Object::name("DeviceRGB")),
                ("BitsPerCoordinate", Object::from(16)),
                ("BitsPerComponent", Object::from(8)),
                ("BitsPerFlag", Object::from(8)),
                (
                    "Decode",
                    reals(&[0.0, 100.0, 0.0, 100.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0]),
                ),
            ]),
            data,
        );
        resource(&mut doc, res, "Shading", "S1", sh);
        compare("mesh_type4", &doc, RenderOptions::default(), 10, true, true);
    }

    // Type 6 Coons patch mesh parity.
    {
        let (mut doc, _, res) = fixture(b"/S1 sh");
        let mut data = Vec::new();
        let push_pt = |buf: &mut Vec<u8>, x: f64, y: f64| {
            let ux = ((x / 100.0) * 65535.0).round() as u16;
            let uy = ((y / 100.0) * 65535.0).round() as u16;
            buf.extend_from_slice(&ux.to_be_bytes());
            buf.extend_from_slice(&uy.to_be_bytes());
        };
        data.push(0); // flag 0
        let pts = [
            (10.0, 10.0),
            (10.0, 36.67),
            (10.0, 63.33),
            (10.0, 90.0),
            (36.67, 90.0),
            (63.33, 90.0),
            (90.0, 90.0),
            (90.0, 63.33),
            (90.0, 36.67),
            (90.0, 10.0),
            (63.33, 10.0),
            (36.67, 10.0),
        ];
        for (x, y) in pts {
            push_pt(&mut data, x, y);
        }
        data.extend_from_slice(&[255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255]);
        let sh = Stream::new(
            Dictionary::from_iter([
                ("ShadingType", Object::from(6)),
                ("ColorSpace", Object::name("DeviceRGB")),
                ("BitsPerCoordinate", Object::from(16)),
                ("BitsPerComponent", Object::from(8)),
                ("BitsPerFlag", Object::from(8)),
                (
                    "Decode",
                    reals(&[0.0, 100.0, 0.0, 100.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0]),
                ),
            ]),
            data,
        );
        resource(&mut doc, res, "Shading", "S1", sh);
        compare("mesh_type6", &doc, RenderOptions::default(), 10, true, true);
    }

    // Type 1 function-based shading parity.
    {
        let (mut doc, _, res) = fixture(b"/S1 sh");
        let ps = Stream::new(
            Dictionary::from_iter([
                ("FunctionType", Object::from(4)),
                ("Domain", reals(&[0.0, 1.0, 0.0, 1.0])),
                ("Range", reals(&[0.0, 1.0, 0.0, 1.0, 0.0, 1.0])),
            ]),
            b"{ pop 0 0 }".to_vec(),
        );
        let ps_id = doc.add_object(ps);
        let sh = Dictionary::from_iter([
            ("ShadingType", Object::from(1)),
            ("ColorSpace", Object::name("DeviceRGB")),
            ("Domain", reals(&[0.0, 1.0, 0.0, 1.0])),
            ("Matrix", reals(&[100.0, 0.0, 0.0, 100.0, 0.0, 0.0])),
            ("Function", ps_id.into()),
        ]);
        resource(&mut doc, res, "Shading", "S1", sh);
        compare(
            "shading_type1",
            &doc,
            RenderOptions::default(),
            10,
            true,
            true,
        );
    }
}

#[test]
fn ocmd_ve_dag_amplification_and_memoization() {
    // H6: DAG VE with 1022 shared leaf arrays of 1023 OCGs must hit MAX_VE_OPS immediately.
    {
        let (mut doc, _, res) = fixture("/F1 Do ".repeat(50).as_bytes());
        let ocg_on = doc.add_object(Dictionary::from_iter([
            ("Type", Object::name("OCG")),
            ("Name", Object::string_literal("On")),
        ]));
        let ocg_off = doc.add_object(Dictionary::from_iter([
            ("Type", Object::name("OCG")),
            ("Name", Object::string_literal("Off")),
        ]));
        let mut leaf = vec![Object::name("And")];
        for _ in 0..1023 {
            leaf.push(Object::from(ocg_on));
        }
        let leaf_id = doc.add_object(Object::Array(leaf));
        let mut root = vec![Object::name("And")];
        for _ in 0..1022 {
            root.push(Object::from(leaf_id));
        }
        root.push(Object::from(ocg_off));
        let root_ve_id = doc.add_object(Object::Array(root));
        let ocmd_id = doc.add_object(Dictionary::from_iter([
            ("Type", Object::name("OCMD")),
            ("VE", Object::from(root_ve_id)),
        ]));
        let form_id = doc.add_object(Stream::new(
            Dictionary::from_iter([
                ("Type", Object::name("XObject")),
                ("Subtype", Object::name("Form")),
                ("BBox", array(&[0, 0, 10, 10])),
                ("OC", Object::from(ocmd_id)),
            ]),
            Vec::new(),
        ));
        doc.get_dictionary_mut(res).unwrap().set(
            "XObject",
            Dictionary::from_iter([("F1", Object::from(form_id))]),
        );
        let ocprops = Dictionary::from_iter([
            (
                "OCGs",
                Object::Array(vec![Object::from(ocg_on), Object::from(ocg_off)]),
            ),
            (
                "D",
                Object::from(Dictionary::from_iter([
                    ("BaseState", Object::name("ON")),
                    ("OFF", Object::Array(vec![Object::from(ocg_off)])),
                ])),
            ),
        ]);
        let cat_ref = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
        doc.get_dictionary_mut(cat_ref)
            .unwrap()
            .set("OCProperties", Object::from(ocprops));
        let opts = RenderOptions {
            optional_content: OptionalContent::DefaultView,
            ..Default::default()
        };
        let err = render_with_options(&doc, 1, opts).unwrap_err();
        assert!(matches!(err, Error::Limit("OCMD VE work")), "got {err:?}");
    }

    // H6 memoization: indirect OCMD VE evaluated 500 times stays within OC work budget.
    {
        let (mut doc, _, res) = fixture("/F1 Do ".repeat(500).as_bytes());
        let ocg_on = doc.add_object(Dictionary::from_iter([
            ("Type", Object::name("OCG")),
            ("Name", Object::string_literal("On")),
        ]));
        let ocg_off = doc.add_object(Dictionary::from_iter([
            ("Type", Object::name("OCG")),
            ("Name", Object::string_literal("Off")),
        ]));
        let mut ve = vec![Object::name("And")];
        for _ in 0..900 {
            ve.push(Object::from(ocg_on));
        }
        ve.push(Object::from(ocg_off));
        let ocmd_id = doc.add_object(Dictionary::from_iter([
            ("Type", Object::name("OCMD")),
            ("VE", Object::Array(ve)),
        ]));
        let form_id = doc.add_object(Stream::new(
            Dictionary::from_iter([
                ("Type", Object::name("XObject")),
                ("Subtype", Object::name("Form")),
                ("BBox", array(&[0, 0, 10, 10])),
                ("OC", Object::from(ocmd_id)),
            ]),
            Vec::new(),
        ));
        doc.get_dictionary_mut(res).unwrap().set(
            "XObject",
            Dictionary::from_iter([("F1", Object::from(form_id))]),
        );
        let ocprops = Dictionary::from_iter([
            (
                "OCGs",
                Object::Array(vec![Object::from(ocg_on), Object::from(ocg_off)]),
            ),
            (
                "D",
                Object::from(Dictionary::from_iter([
                    ("BaseState", Object::name("ON")),
                    ("OFF", Object::Array(vec![Object::from(ocg_off)])),
                ])),
            ),
        ]);
        let cat_ref = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
        doc.get_dictionary_mut(cat_ref)
            .unwrap()
            .set("OCProperties", Object::from(ocprops));
        let opts = RenderOptions {
            optional_content: OptionalContent::DefaultView,
            ..Default::default()
        };
        assert!(render_with_options(&doc, 1, opts).is_ok());
    }

    // H6 uncached inline OCMD VE repeated enough times hits cumulative OC work limit.
    {
        let (mut doc, _, res) = fixture("/F1 Do ".repeat(600).as_bytes());
        let ocg_on = doc.add_object(Dictionary::from_iter([
            ("Type", Object::name("OCG")),
            ("Name", Object::string_literal("On")),
        ]));
        let ocg_off = doc.add_object(Dictionary::from_iter([
            ("Type", Object::name("OCG")),
            ("Name", Object::string_literal("Off")),
        ]));
        let mut ve = vec![Object::name("And")];
        for _ in 0..600 {
            ve.push(Object::from(ocg_on));
        }
        ve.push(Object::from(ocg_off));
        let inline_ocmd =
            Dictionary::from_iter([("Type", Object::name("OCMD")), ("VE", Object::Array(ve))]);
        let form_id = doc.add_object(Stream::new(
            Dictionary::from_iter([
                ("Type", Object::name("XObject")),
                ("Subtype", Object::name("Form")),
                ("BBox", array(&[0, 0, 10, 10])),
                ("OC", Object::Dictionary(inline_ocmd)),
            ]),
            Vec::new(),
        ));
        doc.get_dictionary_mut(res).unwrap().set(
            "XObject",
            Dictionary::from_iter([("F1", Object::from(form_id))]),
        );
        let ocprops = Dictionary::from_iter([
            (
                "OCGs",
                Object::Array(vec![Object::from(ocg_on), Object::from(ocg_off)]),
            ),
            (
                "D",
                Object::from(Dictionary::from_iter([
                    ("BaseState", Object::name("ON")),
                    ("OFF", Object::Array(vec![Object::from(ocg_off)])),
                ])),
            ),
        ]);
        let cat_ref = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
        doc.get_dictionary_mut(cat_ref)
            .unwrap()
            .set("OCProperties", Object::from(ocprops));
        let opts = RenderOptions {
            optional_content: OptionalContent::DefaultView,
            ..Default::default()
        };
        let err = render_with_options(&doc, 1, opts).unwrap_err();
        assert!(matches!(err, Error::Limit("OC work")), "got {err:?}");
    }
}

#[test]
fn overlapping_tiling_pattern_stamp_loop_charges_work_budget() {
    // H7: 512x512 canvas with overlapping 512x512 tile (XStep=17, YStep=17 -> 63x63 = 3969 <= 4096 cells)
    // requires 3969 * 262,144 = 1,040,449,536 > 1,000,000,000 work units and must hit raster work limit.
    let (mut doc, page, res) = fixture(b"/Pattern cs /P1 scn 0 0 512 512 re f");
    doc.get_dictionary_mut(page)
        .unwrap()
        .set("MediaBox", array(&[0, 0, 512, 512]));
    let pat = Stream::new(
        Dictionary::from_iter([
            ("Type", Object::name("Pattern")),
            ("PatternType", 1.into()),
            ("PaintType", 1.into()),
            ("TilingType", 1.into()),
            ("BBox", array(&[0, 0, 512, 512])),
            ("XStep", 17.into()),
            ("YStep", 17.into()),
        ]),
        b"1 0 0 rg 0 0 1 1 re f".to_vec(),
    );
    resource(&mut doc, res, "Pattern", "P1", pat);
    let err = render_page(&doc, 1, 1.0).unwrap_err();
    assert!(matches!(err, Error::Limit("raster work")), "got {err:?}");
}

#[test]
fn devicen_16_component_image_respects_image_byte_budget() {
    // H8: 4096x4096 16-component DeviceN image (256 MiB raw) must not bypass 128 MiB budget.
    let (mut doc, _, res) = fixture(b"10 0 0 10 0 0 cm /I Do");
    let mut names = Vec::with_capacity(16);
    let mut domain = Vec::with_capacity(32);
    for i in 0..16 {
        names.push(Object::name(format!("C{i}")));
        domain.push(0.into());
        domain.push(1.into());
    }
    let ps = doc.add_object(Stream::new(
        Dictionary::from_iter([
            ("FunctionType", 4.into()),
            ("Domain", Object::Array(domain)),
            ("Range", array(&[0, 1, 0, 1, 0, 1])),
        ]),
        b"{ pop pop pop pop pop pop pop pop pop pop pop pop pop pop pop pop 0 0 0 }".to_vec(),
    ));
    let devicen_id = doc.add_object(Object::Array(vec![
        Object::name("DeviceN"),
        Object::Array(names),
        Object::name("DeviceRGB"),
        ps.into(),
    ]));
    // Minimal Flate stream; budget check must reject before decompression.
    let compressed = pdfc_flate::zlib_compress(&[0u8; 64], 6);
    let img = Stream::new(
        Dictionary::from_iter([
            ("Subtype", Object::name("Image")),
            ("Width", 4096.into()),
            ("Height", 4096.into()),
            ("BitsPerComponent", 8.into()),
            ("ColorSpace", devicen_id.into()),
            ("Filter", Object::name("FlateDecode")),
        ]),
        compressed,
    );
    resource(&mut doc, res, "XObject", "I", img);
    let err = render_page(&doc, 1, 1.0).unwrap_err();
    assert!(matches!(err, Error::Limit("image work")), "got {err:?}");
}

#[test]
fn unmatched_emc_in_form_and_type3_preserves_outer_oc_state() {
    // H11 (Form XObject): unmatched EMC inside Form must not pop outer /OC /H BDC.
    {
        let (mut doc, page, res) = fixture(b"/OC /H BDC /F1 Do EMC 0 0 1 rg 10 0 10 20 re f");
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("MediaBox", array(&[0, 0, 20, 20]));
        let ocg_id = doc.add_object(Dictionary::from_iter([
            ("Type", Object::name("OCG")),
            ("Name", Object::string_literal("Hidden")),
        ]));
        let form_id = doc.add_object(Stream::new(
            Dictionary::from_iter([
                ("Type", Object::name("XObject")),
                ("Subtype", Object::name("Form")),
                ("BBox", array(&[0, 0, 20, 20])),
            ]),
            b"EMC 1 0 0 rg 0 0 10 20 re f".to_vec(),
        ));
        let r = doc.get_dictionary_mut(res).unwrap();
        r.set(
            "Properties",
            Dictionary::from_iter([("H", Object::from(ocg_id))]),
        );
        r.set(
            "XObject",
            Dictionary::from_iter([("F1", Object::from(form_id))]),
        );
        let ocprops = Dictionary::from_iter([
            ("OCGs", Object::Array(vec![Object::from(ocg_id)])),
            (
                "D",
                Object::from(Dictionary::from_iter([
                    ("BaseState", Object::name("ON")),
                    ("OFF", Object::Array(vec![Object::from(ocg_id)])),
                ])),
            ),
        ]);
        let cat_ref = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
        doc.get_dictionary_mut(cat_ref)
            .unwrap()
            .set("OCProperties", Object::from(ocprops));
        let opts = RenderOptions {
            optional_content: OptionalContent::DefaultView,
            ..Default::default()
        };
        let img = render_with_options(&doc, 1, opts).unwrap();
        assert_eq!(img.pixel(5, 10), Some([255, 255, 255, 255]));
        assert_eq!(img.pixel(15, 10), Some([0, 0, 255, 255]));
    }

    // H11 (Type 3 glyph): unmatched EMC inside CharProc must not corrupt outer /OC state.
    {
        let (mut doc, page, res) =
            fixture(b"/OC /Vis BDC BT /F3 20 Tf 0 0 Td (a) Tj ET EMC 0 0 1 rg 10 0 10 20 re f");
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("MediaBox", array(&[0, 0, 20, 20]));
        let ocg_vis = doc.add_object(Dictionary::from_iter([
            ("Type", Object::name("OCG")),
            ("Name", Object::string_literal("Visible")),
        ]));
        let glyph = doc.add_object(Stream::new(
            Dictionary::new(),
            b"10 0 d0 EMC 1 0 0 rg 0 0 10 10 re f".to_vec(),
        ));
        let enc = Dictionary::from_iter([(
            "Differences",
            Object::Array(vec![97.into(), Object::name("a")]),
        )]);
        let font = doc.add_object(Dictionary::from_iter([
            ("Subtype", Object::name("Type3")),
            ("FontBBox", array(&[0, 0, 10, 10])),
            (
                "FontMatrix",
                Object::Array(vec![
                    Object::Real(0.05),
                    0.into(),
                    0.into(),
                    Object::Real(0.05),
                    0.into(),
                    0.into(),
                ]),
            ),
            (
                "CharProcs",
                Object::from(Dictionary::from_iter([("a", Object::from(glyph))])),
            ),
            ("Encoding", enc.into()),
            ("FirstChar", 97.into()),
            ("LastChar", 97.into()),
            ("Widths", array(&[10])),
        ]));
        let r = doc.get_dictionary_mut(res).unwrap();
        r.set(
            "Properties",
            Dictionary::from_iter([("Vis", Object::from(ocg_vis))]),
        );
        r.set("Font", Dictionary::from_iter([("F3", Object::from(font))]));
        let ocprops = Dictionary::from_iter([
            ("OCGs", Object::Array(vec![Object::from(ocg_vis)])),
            (
                "D",
                Object::from(Dictionary::from_iter([("BaseState", Object::name("ON"))])),
            ),
        ]);
        let cat_ref = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
        doc.get_dictionary_mut(cat_ref)
            .unwrap()
            .set("OCProperties", Object::from(ocprops));
        let opts = RenderOptions {
            optional_content: OptionalContent::DefaultView,
            ..Default::default()
        };
        let img = render_with_options(&doc, 1, opts).unwrap();
        assert_eq!(img.pixel(15, 10), Some([0, 0, 255, 255]));
    }
}

#[test]
fn outline_text_with_tiling_pattern_containing_text_succeeds() {
    // H12: outline text painted with a tiling pattern whose stream also draws text.
    let font_bytes = fonts::sample_truetype().build();
    let (mut doc, _, res) = fixture(b"/Pattern cs /P1 scn BT /F 80 Tf 10 10 Td (A) Tj ET");
    let stream = doc.add_object(Stream::new(Dictionary::new(), font_bytes));
    let descriptor = Dictionary::from_iter([("FontFile2", Object::from(stream))]);
    let font_id = doc.add_object(Dictionary::from_iter([
        ("Subtype", Object::name("TrueType")),
        ("FirstChar", 65.into()),
        ("Widths", array(&[600])),
        ("FontDescriptor", descriptor.into()),
    ]));
    let pat_res = Dictionary::from_iter([(
        "Font",
        Object::from(Dictionary::from_iter([("F", Object::from(font_id))])),
    )]);
    let pat = doc.add_object(Stream::new(
        Dictionary::from_iter([
            ("Type", Object::name("Pattern")),
            ("PatternType", 1.into()),
            ("PaintType", 1.into()),
            ("TilingType", 1.into()),
            ("BBox", array(&[0, 0, 20, 20])),
            ("XStep", 20.into()),
            ("YStep", 20.into()),
            ("Resources", pat_res.into()),
        ]),
        b"1 0 0 rg BT /F 20 Tf 0 0 Td (A) Tj ET".to_vec(),
    ));
    let r = doc.get_dictionary_mut(res).unwrap();
    r.set(
        "Font",
        Dictionary::from_iter([("F", Object::from(font_id))]),
    );
    r.set(
        "Pattern",
        Dictionary::from_iter([("P1", Object::from(pat))]),
    );
    let img = render_page(&doc, 1, 1.0).unwrap();
    let red_pixels = img
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[0] > 200 && px[1] < 100 && px[2] < 100)
        .count();
    assert!(
        red_pixels > 0,
        "expected red pattern text inside outer glyph"
    );
}

#[test]
fn tiling_geometry_rejects_saturating_indices_and_non_finite_transform() {
    // M4: tiny BBox/XStep over x=10..100 must not saturate f64->i64 to nx=1.
    for step in [1e-40_f64, 1e-30_f64] {
        let (mut doc, _, res) = fixture(b"/Pattern cs /P1 scn 10 0 90 10 re f");
        let pat = Stream::new(
            Dictionary::from_iter([
                ("Type", Object::name("Pattern")),
                ("PatternType", 1.into()),
                ("PaintType", 1.into()),
                ("TilingType", 1.into()),
                (
                    "BBox",
                    Object::Array(vec![0.into(), 0.into(), Object::Real(step), 10.into()]),
                ),
                ("XStep", Object::Real(step)),
                ("YStep", 10.into()),
            ]),
            b"1 0 0 rg 0 0 1 1 re f".to_vec(),
        );
        resource(&mut doc, res, "Pattern", "P1", pat);
        assert!(render_page(&doc, 1, 1.0).is_err());
    }
}

#[test]
fn type3_glyph_with_bt_et_preserves_outer_text_clip() {
    // M6.1: Type 3 CharProc executing BT..ET must not erase outer Tr 7 text clip.
    let font_bytes = fonts::sample_truetype().build();
    let (mut doc, _, res) = fixture(
        b"q BT /F 60 Tf 7 Tr 10 20 Td (A) Tj /F3 10 Tf (a) Tj ET 1 0 0 rg 0 0 100 100 re f Q",
    );
    let stream = doc.add_object(Stream::new(Dictionary::new(), font_bytes));
    let descriptor = Dictionary::from_iter([("FontFile2", Object::from(stream))]);
    let tt_font = doc.add_object(Dictionary::from_iter([
        ("Subtype", Object::name("TrueType")),
        ("FirstChar", 65.into()),
        ("Widths", array(&[600])),
        ("FontDescriptor", descriptor.into()),
    ]));
    let glyph = doc.add_object(Stream::new(Dictionary::new(), b"10 0 d0 BT ET".to_vec()));
    let enc = Dictionary::from_iter([(
        "Differences",
        Object::Array(vec![97.into(), Object::name("a")]),
    )]);
    let t3_font = doc.add_object(Dictionary::from_iter([
        ("Subtype", Object::name("Type3")),
        ("FontBBox", array(&[0, 0, 10, 10])),
        (
            "FontMatrix",
            Object::Array(vec![
                Object::Real(0.05),
                0.into(),
                0.into(),
                Object::Real(0.05),
                0.into(),
                0.into(),
            ]),
        ),
        (
            "CharProcs",
            Object::from(Dictionary::from_iter([("a", Object::from(glyph))])),
        ),
        ("Encoding", enc.into()),
        ("FirstChar", 97.into()),
        ("LastChar", 97.into()),
        ("Widths", array(&[10])),
    ]));
    doc.get_dictionary_mut(res).unwrap().set(
        "Font",
        Dictionary::from_iter([("F", Object::from(tt_font)), ("F3", Object::from(t3_font))]),
    );
    let img = render_page(&doc, 1, 1.0).unwrap();
    // Outside 'A' triangle must remain white (clipped), inside 'A' must be red.
    assert_eq!(img.pixel(2, 2), Some([255, 255, 255, 255]));
    assert_eq!(img.pixel(28, 60), Some([255, 0, 0, 255]));
}

#[test]
fn shading_pattern_stroke_paints_background_and_charges_bbox_clip() {
    // M6.2: PatternType 2 stroke must paint /Background outside /BBox and shade inside /BBox.
    let (mut doc, _, res) = fixture(b"/Pattern CS /P1 SCN 20 w 0 50 m 100 50 l S");
    let func = doc.add_object(Dictionary::from_iter([
        ("FunctionType", 2.into()),
        ("Domain", array(&[0, 1])),
        ("C0", array(&[1, 0, 0])),
        ("C1", array(&[0, 0, 1])),
        ("N", 1.into()),
    ]));
    let shading = doc.add_object(Dictionary::from_iter([
        ("ShadingType", 2.into()),
        ("ColorSpace", Object::name("DeviceRGB")),
        ("Coords", array(&[50, 0, 100, 0])),
        ("BBox", array(&[50, 0, 100, 100])),
        ("Background", array(&[0, 1, 0])),
        ("Extend", Object::Array(vec![true.into(), true.into()])),
        ("Function", func.into()),
    ]));
    let pattern = Dictionary::from_iter([
        ("Type", Object::name("Pattern")),
        ("PatternType", 2.into()),
        ("Shading", shading.into()),
    ]);
    resource(&mut doc, res, "Pattern", "P1", pattern);
    let img = render_page(&doc, 1, 1.0).unwrap();
    // Left half of stroke is outside shading /BBox -> /Background green.
    assert_eq!(img.pixel(25, 50), Some([0, 255, 0, 255]));
    // Right half of stroke is inside shading /BBox -> red-to-blue gradient (mid ~ purple, no green).
    let right = img.pixel(75, 50).unwrap();
    assert!(
        right[0] > 100 && right[2] > 100 && right[1] < 10,
        "got {right:?}"
    );
}

#[test]
fn shading_ramp_caching_and_ps_work_budget() {
    // M6.3: Repeated same PS shading hits cache and succeeds; many distinct PS shadings hit work limit.
    {
        let (mut doc, page, res) = fixture("/S1 sh ".repeat(500).as_bytes());
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("MediaBox", array(&[0, 0, 1, 1]));
        let ps = doc.add_object(Stream::new(
            Dictionary::from_iter([
                ("FunctionType", 4.into()),
                ("Domain", array(&[0, 1])),
                ("Range", array(&[0, 1, 0, 1, 0, 1])),
            ]),
            b"{ dup dup }".to_vec(),
        ));
        let shading = Dictionary::from_iter([
            ("ShadingType", 2.into()),
            ("ColorSpace", Object::name("DeviceRGB")),
            ("Coords", array(&[0, 0, 1, 0])),
            ("Function", ps.into()),
        ]);
        resource(&mut doc, res, "Shading", "S1", shading);
        assert!(render_page(&doc, 1, 1.0).is_ok());
    }

    {
        let mut content = String::new();
        let mut shading_map = Dictionary::new();
        let (mut doc, page, res) = fixture(b"");
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("MediaBox", array(&[0, 0, 1, 1]));
        let ps = doc.add_object(Stream::new(
            Dictionary::from_iter([
                ("FunctionType", 4.into()),
                ("Domain", array(&[0, 1])),
                ("Range", array(&[0, 1, 0, 1, 0, 1])),
            ]),
            b"{ dup dup }".to_vec(),
        ));
        for i in 0..250 {
            let name = format!("S{i}");
            let sh = doc.add_object(Dictionary::from_iter([
                ("ShadingType", 2.into()),
                ("ColorSpace", Object::name("DeviceRGB")),
                ("Coords", array(&[0, 0, 1, 0])),
                ("Function", ps.into()),
            ]));
            shading_map.set(name.as_bytes(), Object::from(sh));
            content.push('/');
            content.push_str(&name);
            content.push_str(" sh ");
        }
        let stream_id = doc.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("Contents", Object::from(stream_id));
        doc.get_dictionary_mut(res)
            .unwrap()
            .set("Shading", Object::Dictionary(shading_map));
        let err = render_page(&doc, 1, 1.0).unwrap_err();
        assert!(matches!(err, Error::Limit("raster work")), "got {err:?}");
    }
}

#[test]
fn scaled_up_overlapping_tiling_pattern_uses_relative_epsilon() {
    // M6.4: BBox [0,0,0.0002,0.0002], XStep=0.00015 scaled by 1e5 must be classified as overlapping.
    let (mut doc, page, res) = fixture(b"/Pattern cs /P1 scn 0 0 20 20 re f");
    doc.get_dictionary_mut(page)
        .unwrap()
        .set("MediaBox", array(&[0, 0, 20, 20]));
    let pat = Stream::new(
        Dictionary::from_iter([
            ("Type", Object::name("Pattern")),
            ("PatternType", 1.into()),
            ("PaintType", 1.into()),
            ("TilingType", 1.into()),
            (
                "BBox",
                Object::Array(vec![
                    0.into(),
                    0.into(),
                    Object::Real(0.0002),
                    Object::Real(0.0002),
                ]),
            ),
            ("XStep", Object::Real(0.00015)),
            ("YStep", Object::Real(0.00015)),
            (
                "Matrix",
                Object::Array(vec![
                    Object::Real(1e5),
                    0.into(),
                    0.into(),
                    Object::Real(1e5),
                    0.into(),
                    0.into(),
                ]),
            ),
        ]),
        b"1 0 0 rg 0.00016 0 0.00004 0.0002 re f".to_vec(),
    );
    resource(&mut doc, res, "Pattern", "P1", pat);
    let img = render_page(&doc, 1, 1.0).unwrap();
    // Red strip lives in [0.00016..0.0002] -> device x in [16..20]; clipped out if overlap==false.
    assert_eq!(img.pixel(18, 10), Some([255, 0, 0, 255]));
}

#[test]
fn boundary_exact_cap_and_cap_plus_one_limits() {
    // L1: TEXT_CLIP_SEGMENTS_MAX = 65_536.
    // Triangle 'A' has 5 segments (MoveTo + 3 LineTo + Close); 4-corner rect 'f' (code 102) has 6 segments.
    // 13_106 * 5 + 1 * 6 = 65_536 (exact cap); 13_105 * 5 + 2 * 6 = 65_537 (cap + 1).
    {
        let run_text_clip = |a_count: usize, f_count: usize| {
            let font_bytes = fonts::sample_truetype().build();
            let mut program = String::from("BT /F 0.1 Tf 7 Tr 0 -10 Td ");
            let chunk = "A".repeat(256);
            let mut rem = a_count;
            while rem > 0 {
                let take = rem.min(256);
                program.push('(');
                program.push_str(&chunk[..take]);
                program.push_str(") Tj ");
                rem -= take;
            }
            if f_count > 0 {
                program.push('(');
                for _ in 0..f_count {
                    program.push('f');
                }
                program.push_str(") Tj ");
            }
            program.push_str("ET");
            let (mut doc, _, res) = fixture(program.as_bytes());
            let stream = doc.add_object(Stream::new(Dictionary::new(), font_bytes));
            let descriptor = Dictionary::from_iter([("FontFile2", Object::from(stream))]);
            resource(
                &mut doc,
                res,
                "Font",
                "F",
                Dictionary::from_iter([
                    ("Subtype", Object::name("TrueType")),
                    ("FirstChar", 65.into()),
                    ("Widths", array(&vec![1; 64])),
                    ("FontDescriptor", descriptor.into()),
                ]),
            );
            render_page(&doc, 1, 1.0)
        };
        // Exact 65_536 segments pass append_text_clip (reaching ET's raster clip expansion check);
        // 65_537 segments are rejected immediately by TEXT_CLIP_SEGMENTS_MAX.
        assert!(matches!(
            run_text_clip(13_106, 1),
            Err(Error::Limit("clip expansion"))
        ));
        assert!(matches!(
            run_text_clip(13_105, 2),
            Err(Error::Limit("text clip segments"))
        ));
    }

    // L1: MAX_SUB_DEPTH = 8 (nested Type 3 glyphs).
    {
        let run_sub_depth = |depth: usize| {
            let (mut doc, _, res) = fixture(b"BT /F0 10 Tf (a) Tj ET");
            let mut next_font: Option<ObjectId> = None;
            for level in (0..depth).rev() {
                let mut d = Dictionary::new();
                let body = if let Some(child) = next_font {
                    d.set(
                        "Font",
                        Dictionary::from_iter([(format!("F{}", level + 1), Object::from(child))]),
                    );
                    format!("10 0 d0 BT /F{} 10 Tf (a) Tj ET", level + 1).into_bytes()
                } else {
                    b"10 0 d0 0 0 1 1 re f".to_vec()
                };
                let glyph = doc.add_object(Stream::new(Dictionary::new(), body));
                let enc = Dictionary::from_iter([(
                    "Differences",
                    Object::Array(vec![97.into(), Object::name("a")]),
                )]);
                let mut font_dict = Dictionary::from_iter([
                    ("Subtype", Object::name("Type3")),
                    ("FontBBox", array(&[0, 0, 10, 10])),
                    (
                        "FontMatrix",
                        Object::Array(vec![
                            Object::Real(0.1),
                            0.into(),
                            0.into(),
                            Object::Real(0.1),
                            0.into(),
                            0.into(),
                        ]),
                    ),
                    (
                        "CharProcs",
                        Object::from(Dictionary::from_iter([("a", Object::from(glyph))])),
                    ),
                    ("Encoding", enc.into()),
                    ("FirstChar", 97.into()),
                    ("LastChar", 97.into()),
                    ("Widths", array(&[10])),
                ]);
                if !d.is_empty() {
                    font_dict.set("Resources", Object::Dictionary(d));
                }
                next_font = Some(doc.add_object(font_dict));
            }
            doc.get_dictionary_mut(res).unwrap().set(
                "Font",
                Dictionary::from_iter([("F0", Object::from(next_font.unwrap()))]),
            );
            render_page(&doc, 1, 1.0)
        };
        assert!(run_sub_depth(8).is_ok());
        assert!(matches!(
            run_sub_depth(9),
            Err(Error::Limit("nested glyph or pattern depth"))
        ));
    }

    // L1: MAX_TILE_SIDE = 2048 & MAX_TILE_PIXELS = 4_194_304 (2048x2048 passes; 2049x1 fails).
    {
        let run_tile_size = |tw: i32, th: i32| {
            let (mut doc, _, res) = fixture(b"/Pattern cs /P1 scn 0 0 10 10 re f");
            let pat = Stream::new(
                Dictionary::from_iter([
                    ("Type", Object::name("Pattern")),
                    ("PatternType", 1.into()),
                    ("PaintType", 1.into()),
                    ("TilingType", 1.into()),
                    ("BBox", array(&[0, 0, tw, th])),
                    ("XStep", tw.into()),
                    ("YStep", th.into()),
                ]),
                b"1 0 0 rg 0 0 1 1 re f".to_vec(),
            );
            resource(&mut doc, res, "Pattern", "P1", pat);
            render_page(&doc, 1, 1.0)
        };
        assert!(run_tile_size(2048, 2048).is_ok());
        assert!(matches!(
            run_tile_size(2049, 1),
            Err(Error::Limit("pattern tile size"))
        ));
    }

    // L1: MAX_REPEAT_CELLS = 1_000_000 (998x998 -> 1000*1000 = 1_000_000 passes; 99x9899 -> 101*9901 = 1_000_001 fails).
    {
        let run_repeat = |w: i32, h: i32| {
            let (mut doc, page, res) =
                fixture(format!("/Pattern cs /P1 scn 0 0 {w} {h} re f").as_bytes());
            doc.get_dictionary_mut(page)
                .unwrap()
                .set("MediaBox", array(&[0, 0, w, h]));
            let pat = Stream::new(
                Dictionary::from_iter([
                    ("Type", Object::name("Pattern")),
                    ("PatternType", 1.into()),
                    ("PaintType", 1.into()),
                    ("TilingType", 1.into()),
                    ("BBox", array(&[0, 0, 1, 1])),
                    ("XStep", 1.into()),
                    ("YStep", 1.into()),
                ]),
                b"1 0 0 rg 0 0 1 1 re f".to_vec(),
            );
            resource(&mut doc, res, "Pattern", "P1", pat);
            render_page(&doc, 1, 1.0)
        };
        assert!(run_repeat(998, 998).is_ok());
        assert!(matches!(
            run_repeat(99, 9899),
            Err(Error::Limit("pattern cells"))
        ));
    }

    // L1: MAX_OVERLAP_CELLS = 4096 (61x61 -> 64*64 = 4096 passes; 14x238 -> 17*241 = 4097 fails).
    {
        let run_overlap = |w: i32, h: i32| {
            let (mut doc, page, res) =
                fixture(format!("/Pattern cs /P1 scn 0 0 {w} {h} re f").as_bytes());
            doc.get_dictionary_mut(page)
                .unwrap()
                .set("MediaBox", array(&[0, 0, w, h]));
            let pat = Stream::new(
                Dictionary::from_iter([
                    ("Type", Object::name("Pattern")),
                    ("PatternType", 1.into()),
                    ("PaintType", 1.into()),
                    ("TilingType", 1.into()),
                    ("BBox", array(&[0, 0, 2, 2])),
                    ("XStep", 1.into()),
                    ("YStep", 1.into()),
                ]),
                b"1 0 0 rg 0 0 1 1 re f".to_vec(),
            );
            resource(&mut doc, res, "Pattern", "P1", pat);
            render_page(&doc, 1, 1.0)
        };
        assert!(run_overlap(61, 61).is_ok());
        assert!(matches!(
            run_overlap(14, 238),
            Err(Error::Limit("pattern cells"))
        ));
    }

    // L1: MAX_ANNOTATIONS = 2048.
    {
        let run_annots = |n: usize| {
            let (mut doc, page, _) = fixture(b"");
            doc.get_dictionary_mut(page)
                .unwrap()
                .set("Annots", Object::Array(vec![Object::Null; n]));
            render_with_options(
                &doc,
                1,
                RenderOptions {
                    annotations: Annotations::NormalAppearance,
                    ..Default::default()
                },
            )
        };
        assert!(run_annots(2048).is_ok());
        assert!(matches!(run_annots(2049), Err(Error::Limit("annotations"))));
    }

    // L1: MAX_MC_DEPTH = 128.
    {
        let run_mc = |depth: usize| {
            let mut program = "/A BMC ".repeat(depth);
            program.push_str(&"EMC ".repeat(depth));
            let (doc, _, _) = fixture(program.as_bytes());
            render_page(&doc, 1, 1.0)
        };
        assert!(run_mc(128).is_ok());
        assert!(matches!(
            run_mc(129),
            Err(Error::Limit("marked content depth"))
        ));
    }

    // L1: MAX_OCGS = 4096.
    {
        let run_ocgs = |n: usize| {
            let (mut doc, _, _) = fixture(b"");
            let ocg = doc.add_object(Dictionary::from_iter([
                ("Type", Object::name("OCG")),
                ("Name", Object::string_literal("L")),
            ]));
            let ocprops = Dictionary::from_iter([(
                "D",
                Object::from(Dictionary::from_iter([(
                    "ON",
                    Object::Array(vec![Object::from(ocg); n]),
                )])),
            )]);
            let cat_ref = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
            doc.get_dictionary_mut(cat_ref)
                .unwrap()
                .set("OCProperties", Object::from(ocprops));
            render_with_options(
                &doc,
                1,
                RenderOptions {
                    optional_content: OptionalContent::DefaultView,
                    ..Default::default()
                },
            )
        };
        assert!(run_ocgs(4096).is_ok());
        assert!(matches!(run_ocgs(4097), Err(Error::Limit("OCG list"))));
    }

    // L1: MAX_AS_ENTRIES = 256.
    {
        let run_as = |n: usize| {
            let (mut doc, _, _) = fixture(b"");
            let entry =
                Object::Dictionary(Dictionary::from_iter([("Event", Object::name("Print"))]));
            let ocprops = Dictionary::from_iter([(
                "D",
                Object::from(Dictionary::from_iter([(
                    "AS",
                    Object::Array(vec![entry; n]),
                )])),
            )]);
            let cat_ref = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
            doc.get_dictionary_mut(cat_ref)
                .unwrap()
                .set("OCProperties", Object::from(ocprops));
            render_with_options(
                &doc,
                1,
                RenderOptions {
                    optional_content: OptionalContent::DefaultView,
                    ..Default::default()
                },
            )
        };
        assert!(run_as(256).is_ok());
        assert!(matches!(run_as(257), Err(Error::Limit("OC usage entries"))));
    }

    // L1: MAX_OCMD_ENTRIES = 1024.
    {
        let run_ocmd = |n: usize| {
            let (mut doc, _, res) = fixture(b"/OC /M BDC EMC");
            let ocg = doc.add_object(Dictionary::from_iter([
                ("Type", Object::name("OCG")),
                ("Name", Object::string_literal("L")),
            ]));
            let ocmd = doc.add_object(Dictionary::from_iter([
                ("Type", Object::name("OCMD")),
                ("OCGs", Object::Array(vec![Object::from(ocg); n])),
            ]));
            doc.get_dictionary_mut(res).unwrap().set(
                "Properties",
                Dictionary::from_iter([("M", Object::from(ocmd))]),
            );
            render_with_options(
                &doc,
                1,
                RenderOptions {
                    optional_content: OptionalContent::DefaultView,
                    ..Default::default()
                },
            )
        };
        assert!(run_ocmd(1024).is_ok());
        assert!(matches!(run_ocmd(1025), Err(Error::Limit("OCMD OCGs"))));
    }

    // L1: MAX_VE_DEPTH = 16 (depth 0..=16 passes; depth 17 fails).
    {
        let run_ve_depth = |depth: usize| {
            let (mut doc, _, res) = fixture(b"/OC /M BDC EMC");
            let ocg = doc.add_object(Dictionary::from_iter([
                ("Type", Object::name("OCG")),
                ("Name", Object::string_literal("L")),
            ]));
            let mut expr = Object::Array(vec![Object::name("Not"), Object::from(ocg)]);
            for _ in 0..depth {
                expr = Object::Array(vec![Object::name("Not"), expr]);
            }
            let ocmd = doc.add_object(Dictionary::from_iter([
                ("Type", Object::name("OCMD")),
                ("VE", expr),
            ]));
            doc.get_dictionary_mut(res).unwrap().set(
                "Properties",
                Dictionary::from_iter([("M", Object::from(ocmd))]),
            );
            render_with_options(
                &doc,
                1,
                RenderOptions {
                    optional_content: OptionalContent::DefaultView,
                    ..Default::default()
                },
            )
        };
        assert!(run_ve_depth(16).is_ok());
        assert!(matches!(
            run_ve_depth(17),
            Err(Error::Limit("OCMD VE depth"))
        ));
    }

    // L1: MAX_VE_OPS = 1024 (1 array + 1023 OCGs = 1024 passes; 2 arrays + 1023 OCGs = 1025 fails).
    {
        let run_ve_ops = |exceed: bool| {
            let (mut doc, _, res) = fixture(b"/OC /M BDC EMC");
            let ocg = doc.add_object(Dictionary::from_iter([
                ("Type", Object::name("OCG")),
                ("Name", Object::string_literal("L")),
            ]));
            let ve = if exceed {
                let mut inner = vec![Object::name("And")];
                for _ in 0..1022 {
                    inner.push(Object::from(ocg));
                }
                Object::Array(vec![
                    Object::name("And"),
                    Object::Array(inner),
                    Object::from(ocg),
                ])
            } else {
                let mut v = vec![Object::name("And")];
                for _ in 0..1023 {
                    v.push(Object::from(ocg));
                }
                Object::Array(v)
            };
            let ocmd = doc.add_object(Dictionary::from_iter([
                ("Type", Object::name("OCMD")),
                ("VE", ve),
            ]));
            doc.get_dictionary_mut(res).unwrap().set(
                "Properties",
                Dictionary::from_iter([("M", Object::from(ocmd))]),
            );
            render_with_options(
                &doc,
                1,
                RenderOptions {
                    optional_content: OptionalContent::DefaultView,
                    ..Default::default()
                },
            )
        };
        assert!(run_ve_ops(false).is_ok());
        assert!(matches!(
            run_ve_ops(true),
            Err(Error::Limit("OCMD VE work"))
        ));
    }

    // MAX_OC_WORK = 262_144 (256 * 1024 = 262_144 passes; +1 = 262_145 fails).
    {
        let run_oc_work = |extra_one: bool| {
            let mut content = "/F1 Do ".repeat(256);
            if extra_one {
                content.push_str("/OC /L BDC EMC");
            }
            let (mut doc, _, res) = fixture(content.as_bytes());
            let ocg_on = doc.add_object(Dictionary::from_iter([
                ("Type", Object::name("OCG")),
                ("Name", Object::string_literal("On")),
            ]));
            let ocg_off = doc.add_object(Dictionary::from_iter([
                ("Type", Object::name("OCG")),
                ("Name", Object::string_literal("Off")),
            ]));
            // 1 (is_visible) + 1 (/And) + 1021 (ocg_on) + 1 (ocg_off) = 1024 work per /F1 Do.
            let mut ve = vec![Object::name("And")];
            for _ in 0..1021 {
                ve.push(Object::from(ocg_on));
            }
            ve.push(Object::from(ocg_off));
            let inline_ocmd =
                Dictionary::from_iter([("Type", Object::name("OCMD")), ("VE", Object::Array(ve))]);
            let form_id = doc.add_object(Stream::new(
                Dictionary::from_iter([
                    ("Type", Object::name("XObject")),
                    ("Subtype", Object::name("Form")),
                    ("BBox", array(&[0, 0, 10, 10])),
                    ("OC", Object::Dictionary(inline_ocmd)),
                ]),
                Vec::new(),
            ));
            let res_dict = doc.get_dictionary_mut(res).unwrap();
            res_dict.set(
                "XObject",
                Dictionary::from_iter([("F1", Object::from(form_id))]),
            );
            res_dict.set(
                "Properties",
                Dictionary::from_iter([("L", Object::from(ocg_on))]),
            );
            let ocprops = Dictionary::from_iter([
                (
                    "OCGs",
                    Object::Array(vec![Object::from(ocg_on), Object::from(ocg_off)]),
                ),
                (
                    "D",
                    Object::from(Dictionary::from_iter([
                        ("BaseState", Object::name("ON")),
                        ("OFF", Object::Array(vec![Object::from(ocg_off)])),
                    ])),
                ),
            ]);
            let cat_ref = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
            doc.get_dictionary_mut(cat_ref)
                .unwrap()
                .set("OCProperties", Object::from(ocprops));
            render_with_options(
                &doc,
                1,
                RenderOptions {
                    optional_content: OptionalContent::DefaultView,
                    ..Default::default()
                },
            )
        };
        assert!(run_oc_work(false).is_ok());
        assert!(matches!(run_oc_work(true), Err(Error::Limit("OC work"))));
    }
}

#[test]
fn tiling_pattern_overlap_f32_overflow_rejected() {
    // BBox width (3.4e38 - -1e38) and XStep * (1 + 1e-4) both overflow f32 to inf,
    // making inf > inf evaluate to false and bypassing overlap classification.
    let (mut doc, page, res) = fixture(b"/Pattern cs /P1 scn 0 0 10 10 re f");
    doc.get_dictionary_mut(page)
        .unwrap()
        .set("MediaBox", array(&[0, 0, 10, 10]));
    let pat = Stream::new(
        Dictionary::from_iter([
            ("Type", Object::name("Pattern")),
            ("PatternType", 1.into()),
            ("PaintType", 1.into()),
            ("TilingType", 1.into()),
            (
                "BBox",
                Object::Array(vec![
                    Object::Real(-1e37),
                    0.into(),
                    Object::Real(3.4e38),
                    Object::Real(1e-15),
                ]),
            ),
            ("XStep", Object::Real(3.4027e38)),
            ("YStep", Object::Real(1e-15)),
            (
                "Matrix",
                Object::Array(vec![
                    Object::Real(3e-38),
                    0.into(),
                    0.into(),
                    Object::Real(1e15),
                    0.into(),
                    0.into(),
                ]),
            ),
        ]),
        b"".to_vec(),
    );
    resource(&mut doc, res, "Pattern", "P1", pat);
    // Must reject non-finite BBox width rather than silently treating inf > inf as non-overlapping.
    assert!(matches!(
        render_page(&doc, 1, 1.0),
        Err(Error::Parse {
            reason: "degenerate pattern geometry",
            ..
        })
    ));
}

#[test]
fn overlapping_tiling_pattern_charges_per_stamp_base_cost() {
    // A 1x1 overlapping tile with 64x64 = 4096 cells must charge
    // cell_count * (stamp_area + 256) = 4096 * 257 = 1,052,672 per fill,
    // not 4096 * 1 = 4096. 950 fills => 1,000,038,400 > 1,000,000,000 must hit raster work limit.
    let mut content = String::from("/Pattern cs /P1 scn ");
    for _ in 0..950 {
        content.push_str("0 0 1 1 re f ");
    }
    let (mut doc, page, res) = fixture(content.as_bytes());
    doc.get_dictionary_mut(page)
        .unwrap()
        .set("MediaBox", array(&[0, 0, 1, 1]));
    // BBox [0,0,0.03,0.03], XStep=YStep=0.0165 -> ix_min=-2, ix_max=61 -> 64x64 = 4096 cells,
    // tw=th=1 (stamp_area=1).
    let pat = Stream::new(
        Dictionary::from_iter([
            ("Type", Object::name("Pattern")),
            ("PatternType", 1.into()),
            ("PaintType", 1.into()),
            ("TilingType", 1.into()),
            (
                "BBox",
                Object::Array(vec![
                    0.into(),
                    0.into(),
                    Object::Real(0.03),
                    Object::Real(0.03),
                ]),
            ),
            ("XStep", Object::Real(0.0165)),
            ("YStep", Object::Real(0.0165)),
        ]),
        b"1 0 0 rg 0 0 0.03 0.03 re f".to_vec(),
    );
    resource(&mut doc, res, "Pattern", "P1", pat);
    let err = render_page(&doc, 1, 1.0).unwrap_err();
    assert!(matches!(err, Error::Limit("raster work")), "got {err:?}");
}

#[test]
fn shading_ramp_charges_separation_and_devicen_tint_transform_cost() {
    // After filling the 64-entry shading cache, painting an uncached shading with
    // a Type 2 function (cost 64) + Separation or DeviceN Type 4 tint transform (cost 4096)
    // must charge RAMP_SIZE * (64 + 4096) = 4,259,840 per paint. 250 paints => ~1.065B > 1B.
    for use_devicen in [false, true] {
        use std::fmt::Write as _;
        let mut content = String::new();
        for i in 0..64 {
            let _ = write!(content, "/S{i} sh ");
        }
        for _ in 0..250 {
            content.push_str("/S64 sh ");
        }
        let (mut doc, page, res) = fixture(content.as_bytes());
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("MediaBox", array(&[0, 0, 1, 1]));

        let exp_fn = doc.add_object(Dictionary::from_iter([
            ("FunctionType", 2.into()),
            ("Domain", array(&[0, 1])),
            ("C0", Object::Array(vec![Object::Real(0.0)])),
            ("C1", Object::Array(vec![Object::Real(1.0)])),
            ("N", 1.into()),
        ]));

        let mut shadings = Dictionary::new();
        for i in 0..64 {
            let s = doc.add_object(Dictionary::from_iter([
                ("ShadingType", 2.into()),
                ("ColorSpace", Object::name("DeviceGray")),
                ("Coords", array(&[0, 0, 1, 0])),
                ("Function", Object::from(exp_fn)),
            ]));
            shadings.set(format!("S{i}"), Object::from(s));
        }

        let ps_tint = doc.add_object(Stream::new(
            Dictionary::from_iter([
                ("FunctionType", 4.into()),
                ("Domain", array(&[0, 1])),
                ("Range", array(&[0, 1])),
            ]),
            b"{ }".to_vec(),
        ));
        let cs = if use_devicen {
            Object::Array(vec![
                Object::name("DeviceN"),
                Object::Array(vec![Object::name("Spot")]),
                Object::name("DeviceGray"),
                Object::from(ps_tint),
            ])
        } else {
            Object::Array(vec![
                Object::name("Separation"),
                Object::name("Spot"),
                Object::name("DeviceGray"),
                Object::from(ps_tint),
            ])
        };
        let s64 = doc.add_object(Dictionary::from_iter([
            ("ShadingType", 2.into()),
            ("ColorSpace", cs),
            ("Coords", array(&[0, 0, 1, 0])),
            ("Function", Object::from(exp_fn)),
        ]));
        shadings.set("S64", Object::from(s64));
        doc.get_dictionary_mut(res)
            .unwrap()
            .set("Shading", shadings);

        let err = render_page(&doc, 1, 1.0).unwrap_err();
        assert!(
            matches!(err, Error::Limit("raster work")),
            "use_devicen={use_devicen}: got {err:?}"
        );
    }
}

fn t1_push(out: &mut Vec<u8>, v: i32) {
    match v {
        -107..=107 => out.push((v + 139) as u8),
        108..=1131 => {
            let d = v - 108;
            out.push((d / 256 + 247) as u8);
            out.push((d % 256) as u8);
        }
        -1131..=-108 => {
            let d = -v - 108;
            out.push((d / 256 + 251) as u8);
            out.push((d % 256) as u8);
        }
        _ => {
            out.push(255);
            out.extend_from_slice(&v.to_be_bytes());
        }
    }
}

fn render_t1_glyph(
    glyphs: &[(&str, &[u8])],
    subrs: &[&[u8]],
    content: &[u8],
    encoding: Option<Object<'static>>,
) -> pdfc_core::Result<pdfc_raster::Pixmap> {
    let (mut doc, _, res) = fixture(content);
    let stream = doc.add_object(Stream::new(Dictionary::new(), type1_font(glyphs, subrs)));
    let descriptor = Dictionary::from_iter([("FontFile", Object::from(stream))]);
    let mut font = Dictionary::from_iter([
        ("Subtype", Object::name("Type1")),
        ("FirstChar", 0.into()),
        ("LastChar", 255.into()),
        ("Widths", Object::Array(vec![600.into(); 256])),
        ("FontDescriptor", descriptor.into()),
    ]);
    if let Some(enc) = encoding {
        font.set("Encoding", enc);
    }
    resource(&mut doc, res, "Font", "F", font);
    let pdf = doc.save_modern();
    let loaded = Document::load(&pdf).unwrap();
    render_page(&loaded, 1, 1.0)
}

#[test]
fn type1_seac_flex_hint_replacement_and_limits() {
    // 1. seac: /A is a filled triangle, /acute is a small square (using sbw).
    let mut base_a = Vec::new();
    t1_push(&mut base_a, 0);
    t1_push(&mut base_a, 500);
    base_a.push(13); // hsbw
    t1_push(&mut base_a, 0);
    t1_push(&mut base_a, 0);
    base_a.push(21); // rmoveto
    t1_push(&mut base_a, 400);
    base_a.push(6); // hlineto
    t1_push(&mut base_a, -200);
    t1_push(&mut base_a, 300);
    base_a.push(5); // rlineto
    base_a.push(9); // closepath
    base_a.push(14); // endchar

    let mut acute = Vec::new();
    t1_push(&mut acute, 0);
    t1_push(&mut acute, 0);
    t1_push(&mut acute, 200);
    t1_push(&mut acute, 0);
    acute.extend([12, 7]); // sbw
    t1_push(&mut acute, 0);
    t1_push(&mut acute, 0);
    acute.push(21); // rmoveto
    t1_push(&mut acute, 200);
    acute.push(6); // hlineto
    t1_push(&mut acute, 200);
    acute.push(7); // vlineto
    t1_push(&mut acute, -200);
    acute.push(6); // hlineto
    acute.push(9); // closepath
    acute.push(14); // endchar

    let mut aacute = Vec::new();
    t1_push(&mut aacute, 0);
    t1_push(&mut aacute, 500);
    aacute.push(13); // hsbw
    t1_push(&mut aacute, 0); // asb
    t1_push(&mut aacute, 100); // adx
    t1_push(&mut aacute, 400); // ady
    t1_push(&mut aacute, 65); // bchar = 'A'
    t1_push(&mut aacute, 194); // achar = 0xC2 ('acute' in StandardEncoding)
    aacute.extend([12, 6]); // seac

    let enc = Dictionary::from_iter([
        ("Type", Object::name("Encoding")),
        (
            "Differences",
            Object::Array(vec![193.into(), Object::name("Aacute")]),
        ),
    ]);
    let img = render_t1_glyph(
        &[("A", &base_a), ("acute", &acute), ("Aacute", &aacute)],
        &[],
        b"BT /F 24 Tf 10 20 Td <C1> Tj ET",
        Some(enc.into()),
    )
    .unwrap();
    // Base triangle at x=10..19.6, y_pdf=20..27.2 => y_px=73..80.
    assert!(img.pixel(15, 78).unwrap()[0] < 128, "inside base triangle");
    // Gap between base and accent: y_pdf=27.2..29.6 => y_px=71.
    assert_eq!(img.pixel(15, 71), Some([255; 4]), "white gap");
    // Accent square at x=12.4..17.2, y_pdf=29.6..34.4 => y_px=66..70.
    assert!(img.pixel(15, 68).unwrap()[0] < 128, "inside accent square");

    // 2. Flex vs explicit rrcurveto: must render pixel-identically.
    // Standard Type 1 Subrs 0..=3 for flex:
    let mut subr0 = Vec::new();
    t1_push(&mut subr0, 3);
    t1_push(&mut subr0, 0);
    subr0.extend([12, 16, 12, 17, 12, 17, 12, 33, 11]); // 3 0 callothersubr pop pop setcurrentpoint return
    let mut subr1 = Vec::new();
    t1_push(&mut subr1, 0);
    t1_push(&mut subr1, 1);
    subr1.extend([12, 16, 11]); // 0 1 callothersubr return
    let mut subr2 = Vec::new();
    t1_push(&mut subr2, 0);
    t1_push(&mut subr2, 2);
    subr2.extend([12, 16, 11]); // 0 2 callothersubr return
    let subr3 = vec![11]; // return

    // Shape: start at (100, 100), flex curve to (700, 100) via mid (400, 140), then line to (700, 600), (100, 600), close.
    let mut flex_glyph = Vec::new();
    t1_push(&mut flex_glyph, 0);
    t1_push(&mut flex_glyph, 800);
    flex_glyph.push(13); // hsbw
    t1_push(&mut flex_glyph, 100);
    t1_push(&mut flex_glyph, 100);
    flex_glyph.push(21); // rmoveto (100, 100)
    // Start flex
    t1_push(&mut flex_glyph, 1);
    flex_glyph.push(10); // 1 callsubr
    // 7 flex points (relative moves):
    // p0 (ref): (400, 100) -> dx=300, dy=0
    t1_push(&mut flex_glyph, 300);
    flex_glyph.push(22); // hmoveto
    t1_push(&mut flex_glyph, 2);
    flex_glyph.push(10);
    // p1 (cp1): (200, 100) -> dx=-200, dy=0
    t1_push(&mut flex_glyph, -200);
    flex_glyph.push(22);
    t1_push(&mut flex_glyph, 2);
    flex_glyph.push(10);
    // p2 (cp2): (300, 140) -> dx=100, dy=40
    t1_push(&mut flex_glyph, 100);
    t1_push(&mut flex_glyph, 40);
    flex_glyph.push(21);
    t1_push(&mut flex_glyph, 2);
    flex_glyph.push(10);
    // p3 (mid): (400, 140) -> dx=100, dy=0
    t1_push(&mut flex_glyph, 100);
    flex_glyph.push(22);
    t1_push(&mut flex_glyph, 2);
    flex_glyph.push(10);
    // p4 (cp3): (500, 140) -> dx=100, dy=0
    t1_push(&mut flex_glyph, 100);
    flex_glyph.push(22);
    t1_push(&mut flex_glyph, 2);
    flex_glyph.push(10);
    // p5 (cp4): (600, 100) -> dx=100, dy=-40
    t1_push(&mut flex_glyph, 100);
    t1_push(&mut flex_glyph, -40);
    flex_glyph.push(21);
    t1_push(&mut flex_glyph, 2);
    flex_glyph.push(10);
    // p6 (end): (700, 100) -> dx=100, dy=0
    t1_push(&mut flex_glyph, 100);
    flex_glyph.push(22);
    t1_push(&mut flex_glyph, 2);
    flex_glyph.push(10);
    // End flex: flex_depth=50, x=700, y=100, 0 callsubr
    t1_push(&mut flex_glyph, 50);
    t1_push(&mut flex_glyph, 700);
    t1_push(&mut flex_glyph, 100);
    t1_push(&mut flex_glyph, 0);
    flex_glyph.push(10);
    // Continue polygon
    t1_push(&mut flex_glyph, 500);
    flex_glyph.push(7); // vlineto (700, 600)
    t1_push(&mut flex_glyph, -600);
    flex_glyph.push(6); // hlineto (100, 600)
    flex_glyph.push(9); // closepath
    flex_glyph.push(14); // endchar

    let mut curve_glyph = Vec::new();
    t1_push(&mut curve_glyph, 0);
    t1_push(&mut curve_glyph, 800);
    curve_glyph.push(13);
    t1_push(&mut curve_glyph, 100);
    t1_push(&mut curve_glyph, 100);
    curve_glyph.push(21);
    // Curve 1: (100,100) -> cp1(200,100) cp2(300,140) end(400,140)
    for v in [100, 0, 100, 40, 100, 0] {
        t1_push(&mut curve_glyph, v);
    }
    curve_glyph.push(8); // rrcurveto
    // Curve 2: (400,140) -> cp1(500,140) cp2(600,100) end(700,100)
    for v in [100, 0, 100, -40, 100, 0] {
        t1_push(&mut curve_glyph, v);
    }
    curve_glyph.push(8); // rrcurveto
    t1_push(&mut curve_glyph, 500);
    curve_glyph.push(7);
    t1_push(&mut curve_glyph, -600);
    curve_glyph.push(6);
    curve_glyph.push(9);
    curve_glyph.push(14);

    let subrs: Vec<&[u8]> = vec![&subr0, &subr1, &subr2, &subr3];
    let img_flex = render_t1_glyph(
        &[("A", &flex_glyph)],
        &subrs,
        b"BT /F 60 Tf 10 20 Td (A) Tj ET",
        None,
    )
    .unwrap();
    let img_curve = render_t1_glyph(
        &[("A", &curve_glyph)],
        &[],
        b"BT /F 60 Tf 10 20 Td (A) Tj ET",
        None,
    )
    .unwrap();
    assert_eq!(img_flex.data(), img_curve.data(), "flex matches rrcurveto");
    assert!(img_flex.pixels().iter().filter(|p| p[0] < 128).count() > 200);

    // 3. Hint replacement: `5 1 3 callothersubr pop callsubr` calls subr 5 (hints only).
    let mut subr5 = Vec::new();
    t1_push(&mut subr5, 0);
    t1_push(&mut subr5, 50);
    subr5.push(1); // hstem
    subr5.push(11); // return
    let mut hinted = Vec::new();
    t1_push(&mut hinted, 0);
    t1_push(&mut hinted, 500);
    hinted.push(13);
    t1_push(&mut hinted, 5);
    t1_push(&mut hinted, 1);
    t1_push(&mut hinted, 3);
    hinted.extend([12, 16, 12, 17, 10]); // 5 1 3 callothersubr pop callsubr
    hinted.extend_from_slice(&base_a[4..]); // same triangle after hsbw
    let subrs_hint: Vec<&[u8]> = vec![&subr0, &subr1, &subr2, &subr3, &subr3, &subr5];
    let img_hinted = render_t1_glyph(
        &[("A", &hinted)],
        &subrs_hint,
        b"BT /F 60 Tf 10 20 Td (A) Tj ET",
        None,
    )
    .unwrap();
    let img_plain = render_t1_glyph(
        &[("A", &base_a)],
        &[],
        b"BT /F 60 Tf 10 20 Td (A) Tj ET",
        None,
    )
    .unwrap();
    assert_eq!(img_hinted.data(), img_plain.data(), "hint replacement");

    // 4. Limits:
    // 4a. 8 flex points -> Err.
    let mut flex8 = Vec::new();
    t1_push(&mut flex8, 0);
    t1_push(&mut flex8, 500);
    flex8.push(13);
    t1_push(&mut flex8, 1);
    flex8.push(10);
    for _ in 0..8 {
        t1_push(&mut flex8, 10);
        flex8.push(22);
        t1_push(&mut flex8, 2);
        flex8.push(10);
    }
    flex8.push(14);
    assert!(
        render_t1_glyph(
            &[("A", &flex8)],
            &subrs,
            b"BT /F 60 Tf 10 20 Td (A) Tj ET",
            None,
        )
        .is_err()
    );

    // 4b. callothersubr with n=24 accepted, n=25 rejected.
    let make_othersubr_n = |n: i32| {
        let mut g = Vec::new();
        t1_push(&mut g, 0);
        t1_push(&mut g, 500);
        g.push(13);
        for i in 0..n {
            t1_push(&mut g, i);
        }
        t1_push(&mut g, n);
        t1_push(&mut g, 99);
        g.extend([12, 16]); // callothersubr
        for _ in 0..n {
            g.extend([12, 17]); // pop
        }
        g.push(14);
        g
    };
    assert!(
        render_t1_glyph(
            &[("A", &make_othersubr_n(24))],
            &[],
            b"BT /F 60 Tf 10 20 Td (A) Tj ET",
            None,
        )
        .is_ok()
    );
    assert!(
        render_t1_glyph(
            &[("A", &make_othersubr_n(25))],
            &[],
            b"BT /F 60 Tf 10 20 Td (A) Tj ET",
            None,
        )
        .is_err()
    );

    // 4c. Nested seac -> Err.
    assert!(
        render_t1_glyph(
            &[("A", &aacute), ("acute", &acute), ("Aacute", &aacute)],
            &[],
            b"BT /F 24 Tf 10 20 Td (A) Tj ET",
            None,
        )
        .is_err()
    );

    // 4d. Unknown escape (12 99) -> Err(Unsupported).
    let mut bad_esc = Vec::new();
    t1_push(&mut bad_esc, 0);
    t1_push(&mut bad_esc, 500);
    bad_esc.push(13);
    bad_esc.extend([12, 99, 14]);
    let err = render_t1_glyph(
        &[("A", &bad_esc)],
        &[],
        b"BT /F 60 Tf 10 20 Td (A) Tj ET",
        None,
    )
    .unwrap_err();
    assert!(
        matches!(err, Error::Unsupported("Type 1 escape")),
        "got {err:?}"
    );
}

fn tt_with_a_box(x0: i16, y0: i16, x1: i16, y1: i16) -> Vec<u8> {
    let contour = vec![
        (x0, y0, true),
        (x0, y1, true),
        (x1, y1, true),
        (x1, y0, true),
    ];
    let mut tt = fonts::sample_truetype();
    tt.glyphs[2] = fonts::Glyph::Simple(vec![contour.clone()]);
    tt.glyphs[3] = fonts::Glyph::Simple(vec![contour]);
    tt.build()
}

#[test]
fn unembedded_font_fallbacks_classification_width_fit_and_limits() {
    // Distinct shapes for each slot so pixel probes verify which face was chosen:
    // sans[0]: full height y=0..800
    // sans[1]: top half y=400..800
    // serif[2]: bottom half y=0..300
    // mono[0]: middle band y=250..550
    let sans_reg = tt_with_a_box(0, 0, 500, 800);
    let sans_bold = tt_with_a_box(0, 400, 500, 800);
    let serif_italic = tt_with_a_box(0, 0, 500, 300);
    let mono_reg = tt_with_a_box(0, 250, 500, 550);

    // 1. Std14 without fallback: Error vs Skip.
    {
        let (mut doc, _, res) = fixture(b"BT /F 12 Tf 10 20 Td (AV) Tj ET");
        resource(
            &mut doc,
            res,
            "Font",
            "F",
            Dictionary::from_iter([
                ("Subtype", Object::name("Type1")),
                ("BaseFont", Object::name("Helvetica")),
            ]),
        );
        let err = render_with_report(&doc, 1, RenderOptions::default()).unwrap_err();
        assert!(matches!(err, Error::Unsupported("missing substitute font")));

        let (img, report) = render_with_report(
            &doc,
            1,
            RenderOptions {
                missing_fonts: MissingFonts::Skip,
                ..RenderOptions::default()
            },
        )
        .unwrap();
        assert_eq!(
            report,
            RenderReport {
                substituted_glyphs: 0,
                skipped_glyphs: 2,
            }
        );
        assert!(img.pixels().iter().all(|&p| p == [255; 4]));

        // 2. Std14 with fallback.sans[0]: substituted_glyphs == 2, glyph 2 starts at x0 + 12 * 0.667.
        // Use a box at x=100..400 so there's a clear white gap between glyph 1 and glyph 2.
        let sans_gap = tt_with_a_box(100, 0, 400, 800);
        let (img, report) = render_with_report(
            &doc,
            1,
            RenderOptions {
                fallback: FallbackFonts {
                    sans: [Some(&sans_gap), None, None, None],
                    ..FallbackFonts::default()
                },
                ..RenderOptions::default()
            },
        )
        .unwrap();
        assert_eq!(
            report,
            RenderReport {
                substituted_glyphs: 2,
                skipped_glyphs: 0,
            }
        );
        // Baseline y_pdf=20 => y_px=80; mid-glyph at y_px=75.
        // Glyph 1 (A): x0=10, width_pdf=0.667, adv=0.6 => sx=1.1117.
        // Glyph 1 box x = 10 + 12 * 1.1117 * [0.1..0.4] = [11.3..15.3].
        // Glyph 2 (V): starts at x1 = 10 + 12 * 0.667 = 18.0.
        // Glyph 2 box x = 18.0 + 12 * 1.1117 * [0.1..0.4] = [19.3..23.3].
        let first_g2_col = (16..30u32)
            .find(|&x| img.pixel(x, 75).unwrap()[0] < 128)
            .unwrap();
        let expected_g2_start = (10.0 + 12.0 * 0.667 + 12.0 * (0.667 / 0.6) * 0.1) as u32;
        assert!(
            first_g2_col.abs_diff(expected_g2_start) <= 1,
            "first_g2_col={first_g2_col}, expected={expected_g2_start}"
        );
    }

    // 3. Class selection: Arial,Bold -> sans[1], TimesNewRomanPS-ItalicMT -> serif[2],
    // CourierNew -> mono[0], missing bold slot falls back to regular sans[0].
    let fb = FallbackFonts {
        sans: [Some(&sans_reg), Some(&sans_bold), None, None],
        serif: [None, None, Some(&serif_italic), None],
        mono: [Some(&mono_reg), None, None, None],
        symbol: None,
    };
    let render_class = |base: &str, flags: i64, widths: Option<&[i32]>, fb: FallbackFonts<'_>| {
        let (mut doc, _, res) = fixture(b"BT /F 50 Tf 10 20 Td (A) Tj ET");
        let fd = Dictionary::from_iter([("Flags", Object::Integer(flags))]);
        let mut f = Dictionary::from_iter([
            ("Subtype", Object::name("TrueType")),
            ("BaseFont", Object::name(base)),
            ("FontDescriptor", fd.into()),
        ]);
        if let Some(w) = widths {
            f.set("FirstChar", Object::Integer(65));
            f.set("Widths", array(w));
        }
        resource(&mut doc, res, "Font", "F", f);
        render_with_report(
            &doc,
            1,
            RenderOptions {
                fallback: fb,
                ..RenderOptions::default()
            },
        )
        .unwrap()
    };

    // At 50 pt from y_pdf=20: y_pdf = 20 + 50*(y/1000) => y_px = 80 - 50*(y/1000).
    // Low probe: y=150 => y_px=72. Mid probe: y=400 => y_px=60. High probe: y=650 => y_px=47.
    let (img_bold, r) = render_class("Arial,Bold", 32, Some(&[722, 667]), fb);
    assert_eq!(r.substituted_glyphs, 1);
    assert_eq!(
        img_bold.pixel(20, 72),
        Some([255; 4]),
        "sans[1] has no bottom"
    );
    assert!(img_bold.pixel(20, 47).unwrap()[0] < 128, "sans[1] has top");

    let (img_serif_it, _) = render_class("TimesNewRomanPS-ItalicMT", 34 + 64, Some(&[722]), fb);
    assert!(
        img_serif_it.pixel(20, 72).unwrap()[0] < 128,
        "serif[2] has bottom"
    );
    assert_eq!(
        img_serif_it.pixel(20, 47),
        Some([255; 4]),
        "serif[2] has no top"
    );

    let (img_mono, _) = render_class("CourierNew", 1, Some(&[600]), fb);
    assert_eq!(
        img_mono.pixel(20, 72),
        Some([255; 4]),
        "mono[0] has no bottom"
    );
    assert!(
        img_mono.pixel(20, 60).unwrap()[0] < 128,
        "mono[0] has middle"
    );
    assert_eq!(img_mono.pixel(20, 47), Some([255; 4]), "mono[0] has no top");

    // Missing bold slot falls back to regular sans[0] (full height: both bottom and top dark).
    let fb_no_bold = FallbackFonts {
        sans: [Some(&sans_reg), None, None, None],
        ..FallbackFonts::default()
    };
    let (img_fb_reg, _) = render_class("Arial,Bold", 32, Some(&[722]), fb_no_bold);
    assert!(
        img_fb_reg.pixel(20, 72).unwrap()[0] < 128,
        "fallback to sans[0] bottom"
    );
    assert!(
        img_fb_reg.pixel(20, 47).unwrap()[0] < 128,
        "fallback to sans[0] top"
    );

    // 4. Width fit: Widths [1000] vs substitute advance 600 => extent ~ 1000/600 of unscaled (±1 px).
    let measure_width = |pdf_w: i32| {
        let (img, _) = render_class("CustomSans", 32, Some(&[pdf_w]), fb_no_bold);
        let dark_cols: Vec<u32> = (0..100u32)
            .filter(|&x| img.pixel(x, 60).unwrap()[0] < 128)
            .collect();
        dark_cols.last().unwrap() - dark_cols.first().unwrap() + 1
    };
    let w_600 = measure_width(600);
    let w_1000 = measure_width(1000);
    let expected = (f32::from(w_600 as u16) * (1000.0 / 600.0)).round() as u32;
    assert!(
        w_1000.abs_diff(expected) <= 1,
        "w_600={w_600}, w_1000={w_1000}, expected={expected}"
    );

    // 5. Missing widths on non-std14 unembedded simple font (class sans) uses Helvetica advance.
    {
        let sans_gap = tt_with_a_box(100, 0, 400, 800);
        let (mut doc, _, res) = fixture(b"BT /F 12 Tf 10 20 Td (AV) Tj ET");
        resource(
            &mut doc,
            res,
            "Font",
            "F",
            Dictionary::from_iter([
                ("Subtype", Object::name("TrueType")),
                ("BaseFont", Object::name("CustomSansNoWidths")),
            ]),
        );
        let (img, report) = render_with_report(
            &doc,
            1,
            RenderOptions {
                fallback: FallbackFonts {
                    sans: [Some(&sans_gap), None, None, None],
                    ..FallbackFonts::default()
                },
                ..RenderOptions::default()
            },
        )
        .unwrap();
        assert_eq!(report.substituted_glyphs, 2);
        let first_g2_col = (16..30u32)
            .find(|&x| img.pixel(x, 75).unwrap()[0] < 128)
            .unwrap();
        let expected_g2_start = (10.0 + 12.0 * 0.667 + 12.0 * (0.667 / 0.6) * 0.1) as u32;
        assert!(
            first_g2_col.abs_diff(expected_g2_start) <= 1,
            "first_g2_col={first_g2_col}, expected={expected_g2_start}"
        );
    }

    // 6. Limits: 64 entries in `fonts` accepted, 65 -> Err(Limit("viewport")).
    {
        let (doc, _, _) = fixture(b"");
        let f64: Vec<(&[u8], &[u8])> = vec![(b"Helvetica", &sans_reg); 64];
        assert!(
            render_with_report(
                &doc,
                1,
                RenderOptions {
                    fonts: &f64,
                    ..RenderOptions::default()
                },
            )
            .is_ok()
        );
        let f65: Vec<(&[u8], &[u8])> = vec![(b"Helvetica", &sans_reg); 65];
        let err = render_with_report(
            &doc,
            1,
            RenderOptions {
                fonts: &f65,
                ..RenderOptions::default()
            },
        )
        .unwrap_err();
        assert!(matches!(err, Error::Limit("viewport")), "got {err:?}");
    }

    // 32 distinct substitute programs accepted, 33rd -> Err(Limit("font programs")).
    {
        let distinct: Vec<Vec<u8>> = (0..33).map(|_| tt_with_a_box(0, 0, 500, 800)).collect();
        let names: Vec<String> = (0..33).map(|i| format!("F{i}")).collect();
        let make_doc = |count: usize| {
            use std::fmt::Write as _;
            let mut content = String::from("BT ");
            for i in 0..count {
                let _ = write!(content, "/F{i} 10 Tf 10 20 Td (A) Tj ");
            }
            content.push_str("ET");
            let (mut doc, _, res) = fixture(content.as_bytes());
            let mut font_dict = Dictionary::new();
            for name in &names[..count] {
                let id = doc.add_object(Dictionary::from_iter([
                    ("Subtype", Object::name("TrueType")),
                    ("BaseFont", Object::name(name.as_str())),
                    ("FirstChar", 65.into()),
                    ("Widths", array(&[600])),
                ]));
                font_dict.set(name.as_str(), Object::from(id));
            }
            doc.get_dictionary_mut(res).unwrap().set("Font", font_dict);
            doc
        };
        let table: Vec<(&[u8], &[u8])> = names
            .iter()
            .zip(distinct.iter())
            .map(|(n, b)| (n.as_bytes(), b.as_slice()))
            .collect();
        assert!(
            render_with_report(
                &make_doc(32),
                1,
                RenderOptions {
                    fonts: &table[..32],
                    ..RenderOptions::default()
                },
            )
            .is_ok()
        );
        let err = render_with_report(
            &make_doc(33),
            1,
            RenderOptions {
                fonts: &table[..33],
                ..RenderOptions::default()
            },
        )
        .unwrap_err();
        assert!(matches!(err, Error::Limit("font programs")), "got {err:?}");
    }
}

#[test]
fn transparency_extgstate_matte_group_cs_and_pattern_stencil() {
    // 1. Device-dependent ExtGState entries accepted and ignored; /Font still rejected.
    {
        let (mut doc_gs, _, res) = fixture(b"/GS gs 1 0 0 rg 10 10 40 40 re f");
        resource(
            &mut doc_gs,
            res,
            "ExtGState",
            "GS",
            Dictionary::from_iter([
                ("Type", Object::name("ExtGState")),
                ("OP", Object::Boolean(true)),
                ("op", Object::Boolean(true)),
                ("OPM", Object::Integer(1)),
                ("UseBlackPtComp", Object::name("ON")),
                ("SA", Object::Boolean(true)),
                ("SM", Object::Real(0.02)),
                ("TK", Object::Boolean(true)),
                ("AIS", Object::Boolean(false)),
                ("BG", Object::name("Default")),
                ("UCR", Object::name("Default")),
                ("HT", Object::name("Default")),
                ("TR", Object::name("Identity")),
            ]),
        );
        let (doc_plain, _, _) = fixture(b"1 0 0 rg 10 10 40 40 re f");
        assert_eq!(
            render_page(&doc_gs, 1, 1.0).unwrap().data(),
            render_page(&doc_plain, 1, 1.0).unwrap().data(),
        );

        let (mut doc_font, _, res) = fixture(b"/GS gs");
        resource(
            &mut doc_font,
            res,
            "ExtGState",
            "GS",
            Dictionary::from_iter([("Font", Object::Array(vec![Object::name("F"), 12.into()]))]),
        );
        assert!(render_page(&doc_font, 1, 1.0).is_err());
    }

    // 2. Knockout group (/K true /I true) vs non-knockout (/K false /I true).
    {
        let render_ko = |knockout: bool| {
            let (mut doc, _, res) = fixture(b"/X Do");
            let gs_id = doc.add_object(Dictionary::from_iter([("ca", Object::Real(0.5))]));
            let form_res = Dictionary::from_iter([(
                "ExtGState",
                Object::Dictionary(Dictionary::from_iter([("G", Object::from(gs_id))])),
            )]);
            let group = Dictionary::from_iter([
                ("S", Object::name("Transparency")),
                ("I", Object::Boolean(true)),
                ("K", Object::Boolean(knockout)),
            ]);
            let form = Dictionary::from_iter([
                ("Subtype", Object::name("Form")),
                ("BBox", array(&[0, 0, 100, 100])),
                ("Resources", form_res.into()),
                ("Group", group.into()),
            ]);
            resource(
                &mut doc,
                res,
                "XObject",
                "X",
                Stream::new(
                    form,
                    b"/G gs 1 0 0 rg 10 10 60 60 re f 0 0 1 rg 30 10 60 60 re f".to_vec(),
                ),
            );
            render_page(&doc, 1, 1.0).unwrap()
        };
        let img_ko = render_ko(true);
        let img_noko = render_ko(false);
        // Overlap at x=50, y=50: knockout shows 50% blue over white (~127, 127, 255).
        let p_ko = img_ko.pixel(50, 50).unwrap();
        assert!(p_ko[0].abs_diff(127) <= 2, "ko r={}", p_ko[0]);
        assert!(p_ko[1].abs_diff(127) <= 2, "ko g={}", p_ko[1]);
        assert!(p_ko[2].abs_diff(255) <= 2, "ko b={}", p_ko[2]);
        // Non-knockout mixes 50% red and 50% blue (more red, less green).
        let p_noko = img_noko.pixel(50, 50).unwrap();
        assert!(p_noko[0] > p_noko[1] + 40, "noko mix={p_noko:?}");
    }

    // 3. Isolated vs non-isolated group with Multiply blend over grey backdrop.
    {
        let render_iso = |isolated: bool| {
            let (mut doc, _, res) = fixture(b"0.5 g 0 0 100 100 re f /X Do");
            let gs_id = doc.add_object(Dictionary::from_iter([
                ("BM", Object::name("Multiply")),
                ("ca", Object::Real(1.0)),
            ]));
            let form_res = Dictionary::from_iter([(
                "ExtGState",
                Object::Dictionary(Dictionary::from_iter([("M", Object::from(gs_id))])),
            )]);
            let group = Dictionary::from_iter([
                ("S", Object::name("Transparency")),
                ("I", Object::Boolean(isolated)),
            ]);
            let form = Dictionary::from_iter([
                ("Subtype", Object::name("Form")),
                ("BBox", array(&[0, 0, 100, 100])),
                ("Resources", form_res.into()),
                ("Group", group.into()),
            ]);
            resource(
                &mut doc,
                res,
                "XObject",
                "X",
                Stream::new(form, b"/M gs 0.5 g 20 20 60 60 re f".to_vec()),
            );
            render_page(&doc, 1, 1.0).unwrap()
        };
        let p_iso = render_iso(true).pixel(50, 50).unwrap();
        let p_non_iso = render_iso(false).pixel(50, 50).unwrap();
        // Isolated: 0.5 grey on empty group -> 0.5 opaque -> over 0.5 backdrop = ~128.
        assert!(p_iso[0].abs_diff(128) <= 3, "iso={p_iso:?}");
        // Non-isolated: Multiply(0.5, 0.5) = 0.25 -> ~64.
        assert!(p_non_iso[0].abs_diff(64) <= 3, "non_iso={p_non_iso:?}");
    }

    // 4. Group with /CS /DeviceCMYK and opaque 1 0 0 0 k fill matches direct fill (±1).
    {
        let (doc_direct, _, _) = fixture(b"1 0 0 0 k 10 10 80 80 re f");
        let (mut doc_grp, _, res) = fixture(b"/X Do");
        let group = Dictionary::from_iter([
            ("S", Object::name("Transparency")),
            ("CS", Object::name("DeviceCMYK")),
            ("I", Object::Boolean(true)),
        ]);
        let form = Dictionary::from_iter([
            ("Subtype", Object::name("Form")),
            ("BBox", array(&[0, 0, 100, 100])),
            ("Group", group.into()),
        ]);
        resource(
            &mut doc_grp,
            res,
            "XObject",
            "X",
            Stream::new(form, b"1 0 0 0 k 10 10 80 80 re f".to_vec()),
        );
        let p1 = render_page(&doc_direct, 1, 1.0)
            .unwrap()
            .pixel(50, 50)
            .unwrap();
        let p2 = render_page(&doc_grp, 1, 1.0)
            .unwrap()
            .pixel(50, 50)
            .unwrap();
        for c in 0..4 {
            assert!(
                p1[c].abs_diff(p2[c]) <= 1,
                "cmyk group c={c}: {p1:?} vs {p2:?}"
            );
        }
    }

    // 5. Image with /SMask + /Matte [1 1 1]: 50% mask, stored 0.75 => straight 0.5 => ~191 over white.
    {
        let (mut doc, _, res) = fixture(b"100 0 0 100 0 0 cm /Im Do");
        let mut sm_dict = image_dict(1, 1, "DeviceGray");
        sm_dict.set("Matte", array(&[1, 1, 1]));
        let mask = doc.add_object(Stream::new(sm_dict, vec![128]));
        let mut d = image_dict(1, 1, "DeviceRGB");
        d.set("SMask", mask);
        resource(
            &mut doc,
            res,
            "XObject",
            "Im",
            Stream::new(d, vec![191, 191, 191]),
        );
        let img = render_page(&doc, 1, 1.0).unwrap();
        let p = img.pixel(50, 50).unwrap();
        for c in 0..3 {
            assert!(p[c].abs_diff(191) <= 2, "matte channel {c}: {p:?}");
        }

        // Wrong Matte length -> Err.
        let (mut doc_bad, _, res_bad) = fixture(b"100 0 0 100 0 0 cm /Im Do");
        let mut sm_bad = image_dict(1, 1, "DeviceGray");
        sm_bad.set("Matte", array(&[1, 1]));
        let mask_bad = doc_bad.add_object(Stream::new(sm_bad, vec![128]));
        let mut d_bad = image_dict(1, 1, "DeviceRGB");
        d_bad.set("SMask", mask_bad);
        resource(
            &mut doc_bad,
            res_bad,
            "XObject",
            "Im",
            Stream::new(d_bad, vec![191, 191, 191]),
        );
        assert!(render_page(&doc_bad, 1, 1.0).is_err());
    }

    // 6. Image mask painted with a two-colour tiling pattern.
    {
        let (mut doc, _, res) = fixture(b"/Pattern cs /P scn 80 0 0 80 10 10 cm /M Do");
        // Two-colour 20x20 tiling pattern: left half red, right half blue.
        let pat_dict = Dictionary::from_iter([
            ("Type", Object::name("Pattern")),
            ("PatternType", Object::Integer(1)),
            ("PaintType", Object::Integer(1)),
            ("TilingType", Object::Integer(1)),
            ("BBox", array(&[0, 0, 20, 20])),
            ("XStep", Object::Integer(20)),
            ("YStep", Object::Integer(20)),
        ]);
        let pat_id = doc.add_object(Stream::new(
            pat_dict,
            b"1 0 0 rg 0 0 10 20 re f 0 0 1 rg 10 0 10 20 re f".to_vec(),
        ));
        // 2x1 stencil mask: left half painted (bit 0 = 0), right half transparent (bit 1 = 1).
        let mask_dict = Dictionary::from_iter([
            ("Subtype", Object::name("Image")),
            ("Width", Object::Integer(2)),
            ("Height", Object::Integer(1)),
            ("BitsPerComponent", Object::Integer(1)),
            ("ImageMask", Object::Boolean(true)),
        ]);
        let mask_id = doc.add_object(Stream::new(mask_dict, vec![0b0100_0000]));
        let r = doc.get_dictionary_mut(res).unwrap();
        r.set(
            "Pattern",
            Dictionary::from_iter([("P", Object::from(pat_id))]),
        );
        r.set(
            "XObject",
            Dictionary::from_iter([("M", Object::from(mask_id))]),
        );

        let img = render_page(&doc, 1, 1.0).unwrap();
        // Mask covers x=10..90, y_pdf=10..90 (y_px=10..90).
        // Left half of mask (x=10..50) is painted: x=15 is in red stripe (10..20? pattern at 0..10, 20..30..):
        // Pattern tile 0..10 red, 10..20 blue, 20..30 red, 30..40 blue.
        assert_eq!(img.pixel(25, 50), Some([255, 0, 0, 255]), "inside mask red");
        assert_eq!(
            img.pixel(35, 50),
            Some([0, 0, 255, 255]),
            "inside mask blue"
        );
        // Right half of mask (x=50..90) is masked out -> white.
        assert_eq!(img.pixel(70, 50), Some([255; 4]), "outside mask white");
    }

    // 7. Soft-mask /S rules: SMask /S /Weird stays Err(Unsupported); group /S /Weird renders Ok.
    {
        let make_smask_doc = |smask_s: &str, group_s: &str| {
            let (mut doc, _, res) = fixture(b"/GS gs 1 0 0 rg 0 0 100 100 re f");
            let grp = Dictionary::from_iter([("S", Object::name(group_s))]);
            let form = doc.add_object(Stream::new(
                Dictionary::from_iter([
                    ("Subtype", Object::name("Form")),
                    ("BBox", array(&[0, 0, 100, 100])),
                    ("Group", grp.into()),
                ]),
                b"0.5 g 0 0 100 100 re f".to_vec(),
            ));
            let sm =
                Dictionary::from_iter([("S", Object::name(smask_s)), ("G", Object::from(form))]);
            resource(
                &mut doc,
                res,
                "ExtGState",
                "GS",
                Dictionary::from_iter([("SMask", Object::Dictionary(sm))]),
            );
            doc
        };
        let err = render_page(&make_smask_doc("Weird", "Transparency"), 1, 1.0).unwrap_err();
        assert!(matches!(err, Error::Unsupported("soft mask subtype")));

        let img_ok = render_page(&make_smask_doc("Luminosity", "Transparency"), 1, 1.0).unwrap();
        let img_weird_grp = render_page(&make_smask_doc("Luminosity", "Weird"), 1, 1.0).unwrap();
        assert_eq!(img_ok.data(), img_weird_grp.data());
    }
}

#[test]
fn overlapping_tiling_pattern_stroke_matches_fill_and_charges_work_budget() {
    // Overlapping pattern: BBox 20x20, XStep=10 (overlap in X), YStep=20.
    // Left half red, right half blue; overlapping cells stamp later cells on top.
    let make_overlap_pat = || {
        Stream::new(
            Dictionary::from_iter([
                ("Type", Object::name("Pattern")),
                ("PatternType", Object::Integer(1)),
                ("PaintType", Object::Integer(1)),
                ("TilingType", Object::Integer(1)),
                ("BBox", array(&[0, 0, 20, 20])),
                ("XStep", Object::Integer(10)),
                ("YStep", Object::Integer(20)),
            ]),
            b"1 0 0 rg 0 0 8 20 re f 0 0 1 rg 12 0 8 20 re f".to_vec(),
        )
    };

    // Stroke horizontal line from (10, 50) to (90, 50) with width 20 -> band y_pdf=40..60, x=10..90.
    let (mut doc_stroke, _, res_s) = fixture(b"/Pattern CS /P1 SCN 20 w 10 50 m 90 50 l S");
    resource(&mut doc_stroke, res_s, "Pattern", "P1", make_overlap_pat());
    let img_stroke = render_page(&doc_stroke, 1, 1.0).unwrap();

    // Fill the exact same rectangle [10, 40, 80, 20] with the same pattern.
    let (mut doc_fill, _, res_f) = fixture(b"/Pattern cs /P1 scn 10 40 80 20 re f");
    resource(&mut doc_fill, res_f, "Pattern", "P1", make_overlap_pat());
    let img_fill = render_page(&doc_fill, 1, 1.0).unwrap();

    for (x, y) in [(15, 50), (25, 45), (55, 55), (84, 50)] {
        assert_eq!(
            img_stroke.pixel(x, y),
            img_fill.pixel(x, y),
            "inside stroke at ({x}, {y})"
        );
    }
    // Outside stroke stays white.
    assert_eq!(img_stroke.pixel(50, 20), Some([255; 4]));
    assert_eq!(img_stroke.pixel(50, 80), Some([255; 4]));
    assert_eq!(img_stroke.pixel(5, 50), Some([255; 4]));
    assert_eq!(img_stroke.pixel(95, 50), Some([255; 4]));

    // Stroke variant of overlapping_tiling_pattern_charges_per_stamp_base_cost:
    let mut content = String::from("/Pattern CS /P1 SCN 1 w ");
    for _ in 0..950 {
        content.push_str("0 0 m 1 1 l S ");
    }
    let (mut doc_lim, page, res_lim) = fixture(content.as_bytes());
    doc_lim
        .get_dictionary_mut(page)
        .unwrap()
        .set("MediaBox", array(&[0, 0, 1, 1]));
    let pat_lim = Stream::new(
        Dictionary::from_iter([
            ("Type", Object::name("Pattern")),
            ("PatternType", Object::Integer(1)),
            ("PaintType", Object::Integer(1)),
            ("TilingType", Object::Integer(1)),
            (
                "BBox",
                Object::Array(vec![
                    Object::Integer(0),
                    Object::Integer(0),
                    Object::Real(0.03),
                    Object::Real(0.03),
                ]),
            ),
            ("XStep", Object::Real(0.0165)),
            ("YStep", Object::Real(0.0165)),
        ]),
        b"1 0 0 rg 0 0 0.03 0.03 re f".to_vec(),
    );
    resource(&mut doc_lim, res_lim, "Pattern", "P1", pat_lim);
    let err = render_page(&doc_lim, 1, 1.0).unwrap_err();
    assert!(matches!(err, Error::Limit("raster work")), "got {err:?}");
}

#[test]
fn function_based_and_mesh_shadings_types_1_4_5_6_7() {
    let encode_u16 = |v: f64, max: f64| ((v / max) * 65535.0).round().clamp(0.0, 65535.0) as u16;
    let push_pt16 = |buf: &mut Vec<u8>, x: f64, y: f64| {
        buf.extend_from_slice(&encode_u16(x, 100.0).to_be_bytes());
        buf.extend_from_slice(&encode_u16(y, 100.0).to_be_bytes());
    };
    let approx = |actual: [u8; 4], expected: [u8; 4], tol: i32, label: &str| {
        for c in 0..4 {
            assert!(
                (i32::from(actual[c]) - i32::from(expected[c])).abs() <= tol,
                "{label}: channel {c} actual={actual:?} expected={expected:?} (tol {tol})"
            );
        }
    };

    // 1. Type 4: RGB triangle (10,10) red, (90,10) green, (50,90) blue.
    let make_type4_rgb = || {
        let mut data = Vec::new();
        data.push(0);
        push_pt16(&mut data, 10.0, 10.0);
        data.extend_from_slice(&[255, 0, 0]);
        data.push(0);
        push_pt16(&mut data, 90.0, 10.0);
        data.extend_from_slice(&[0, 255, 0]);
        data.push(0);
        push_pt16(&mut data, 50.0, 90.0);
        data.extend_from_slice(&[0, 0, 255]);
        Stream::new(
            Dictionary::from_iter([
                ("ShadingType", Object::from(4)),
                ("ColorSpace", Object::name("DeviceRGB")),
                ("BitsPerCoordinate", Object::from(16)),
                ("BitsPerComponent", Object::from(8)),
                ("BitsPerFlag", Object::from(8)),
                (
                    "Decode",
                    reals(&[0.0, 100.0, 0.0, 100.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0]),
                ),
            ]),
            data,
        )
    };
    {
        let (mut doc, _, res) = fixture(b"/S1 sh");
        resource(&mut doc, res, "Shading", "S1", make_type4_rgb());
        let img = render_page(&doc, 1, 1.0).unwrap();
        // Device y = 100 - pdf_y: (10,10)->(10,90), (90,10)->(90,90), (50,90)->(50,10).
        // 3 px inside each vertex:
        let v_red = img.pixel(14, 88).unwrap();
        assert!(
            v_red[0] > 220 && v_red[1] < 30 && v_red[2] < 30,
            "v_red={v_red:?}"
        );
        let v_green = img.pixel(86, 88).unwrap();
        assert!(
            v_green[1] > 220 && v_green[0] < 30 && v_green[2] < 30,
            "v_green={v_green:?}"
        );
        let v_blue = img.pixel(50, 14).unwrap();
        assert!(
            v_blue[2] > 220 && v_blue[0] < 30 && v_blue[1] < 30,
            "v_blue={v_blue:?}"
        );
        // Centroid (50, 36.67) -> device (50, 63).
        approx(
            img.pixel(50, 63).unwrap(),
            [85, 85, 85, 255],
            8,
            "type4 centroid",
        );
        // Outside stays white.
        assert_eq!(img.pixel(2, 2), Some([255, 255, 255, 255]));
    }

    // 2. Type 4 with /Function (t = 0, 0.5, 1) and exponential RGB function.
    {
        let (mut doc, _, res) = fixture(b"/S1 sh");
        let f = Dictionary::from_iter([
            ("FunctionType", Object::from(2)),
            ("Domain", reals(&[0.0, 1.0])),
            ("C0", reals(&[1.0, 0.0, 0.0])),
            ("C1", reals(&[0.0, 0.0, 1.0])),
            ("N", Object::Real(1.0)),
        ]);
        let mut data = Vec::new();
        data.push(0);
        push_pt16(&mut data, 10.0, 10.0);
        data.push(0); // t = 0 -> red
        data.push(0);
        push_pt16(&mut data, 90.0, 10.0);
        data.push(128); // t ~ 0.5 -> (128, 0, 128)
        data.push(0);
        push_pt16(&mut data, 50.0, 90.0);
        data.push(255); // t = 1 -> blue
        let sh = Stream::new(
            Dictionary::from_iter([
                ("ShadingType", Object::from(4)),
                ("ColorSpace", Object::name("DeviceRGB")),
                ("BitsPerCoordinate", Object::from(16)),
                ("BitsPerComponent", Object::from(8)),
                ("BitsPerFlag", Object::from(8)),
                ("Decode", reals(&[0.0, 100.0, 0.0, 100.0, 0.0, 1.0])),
                ("Function", f.into()),
            ]),
            data,
        );
        resource(&mut doc, res, "Shading", "S1", sh);
        let img = render_page(&doc, 1, 1.0).unwrap();
        let near_t0 = img.pixel(14, 88).unwrap();
        assert!(near_t0[0] > 220 && near_t0[2] < 35, "near_t0={near_t0:?}");
        let near_t05 = img.pixel(86, 88).unwrap();
        approx(near_t05, [128, 0, 128, 255], 16, "type4 func t=0.5");
        let near_t1 = img.pixel(50, 14).unwrap();
        assert!(near_t1[2] > 220 && near_t1[0] < 35, "near_t1={near_t1:?}");
    }

    // 3. Type 5: 2x2 lattice square with four corner colors, no seam along diagonal.
    {
        let (mut doc, _, res) = fixture(b"/S1 sh");
        let mut data = Vec::new();
        // Row 0: (10,10) red, (90,10) green. Row 1: (10,90) blue, (90,90) white.
        for (x, y, rgb) in [
            (10.0, 10.0, [255u8, 0, 0]),
            (90.0, 10.0, [0, 255, 0]),
            (10.0, 90.0, [0, 0, 255]),
            (90.0, 90.0, [255, 255, 255]),
        ] {
            push_pt16(&mut data, x, y);
            data.extend_from_slice(&rgb);
        }
        let sh = Stream::new(
            Dictionary::from_iter([
                ("ShadingType", Object::from(5)),
                ("ColorSpace", Object::name("DeviceRGB")),
                ("BitsPerCoordinate", Object::from(16)),
                ("BitsPerComponent", Object::from(8)),
                ("VerticesPerRow", Object::from(2)),
                (
                    "Decode",
                    reals(&[0.0, 100.0, 0.0, 100.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0]),
                ),
            ]),
            data,
        );
        resource(&mut doc, res, "Shading", "S1", sh);
        let img = render_page(&doc, 1, 1.0).unwrap();
        // Diagonal runs between (90,10) green and (10,90) blue -> midpoint (50,50) is (0, 128, 128).
        let diag = img.pixel(50, 50).unwrap();
        approx(diag, [0, 128, 128, 255], 8, "type5 center");
        let nb_l = img.pixel(49, 50).unwrap();
        let nb_r = img.pixel(51, 50).unwrap();
        approx(diag, nb_l, 8, "type5 diagonal vs left");
        approx(diag, nb_r, 8, "type5 diagonal vs right");
        assert_eq!(img.pixel(2, 2), Some([255, 255, 255, 255]));
    }

    // 4 & 5. Type 6 (Coons) vs Type 7 (Tensor-product with Coons-equivalent interior points).
    let square_boundary = [
        (10.0, 10.0),
        (10.0, 10.0 + 80.0 / 3.0),
        (10.0, 10.0 + 160.0 / 3.0),
        (10.0, 90.0),
        (10.0 + 80.0 / 3.0, 90.0),
        (10.0 + 160.0 / 3.0, 90.0),
        (90.0, 90.0),
        (90.0, 10.0 + 160.0 / 3.0),
        (90.0, 10.0 + 80.0 / 3.0),
        (90.0, 10.0),
        (10.0 + 160.0 / 3.0, 10.0),
        (10.0 + 80.0 / 3.0, 10.0),
    ];
    let corner_colors: [u8; 12] = [255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255];

    let img_coons = {
        let (mut doc, _, res) = fixture(b"/S1 sh");
        let mut data = Vec::new();
        data.push(0);
        for (x, y) in square_boundary {
            push_pt16(&mut data, x, y);
        }
        data.extend_from_slice(&corner_colors);
        let sh = Stream::new(
            Dictionary::from_iter([
                ("ShadingType", Object::from(6)),
                ("ColorSpace", Object::name("DeviceRGB")),
                ("BitsPerCoordinate", Object::from(16)),
                ("BitsPerComponent", Object::from(8)),
                ("BitsPerFlag", Object::from(8)),
                (
                    "Decode",
                    reals(&[0.0, 100.0, 0.0, 100.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0]),
                ),
            ]),
            data,
        );
        resource(&mut doc, res, "Shading", "S1", sh);
        render_page(&doc, 1, 1.0).unwrap()
    };
    // Bilinear center of R, G, B, W is (128, 128, 128).
    approx(
        img_coons.pixel(50, 50).unwrap(),
        [128, 128, 128, 255],
        8,
        "type6 center",
    );

    let img_tensor = {
        let (mut doc, _, res) = fixture(b"/S1 sh");
        let mut data = Vec::new();
        data.push(0);
        for (x, y) in square_boundary {
            push_pt16(&mut data, x, y);
        }
        // Coons-equivalent internal points for a straight-edged square: P11, P12, P22, P21.
        for (x, y) in [
            (10.0 + 80.0 / 3.0, 10.0 + 80.0 / 3.0),
            (10.0 + 80.0 / 3.0, 10.0 + 160.0 / 3.0),
            (10.0 + 160.0 / 3.0, 10.0 + 160.0 / 3.0),
            (10.0 + 160.0 / 3.0, 10.0 + 80.0 / 3.0),
        ] {
            push_pt16(&mut data, x, y);
        }
        data.extend_from_slice(&corner_colors);
        let sh = Stream::new(
            Dictionary::from_iter([
                ("ShadingType", Object::from(7)),
                ("ColorSpace", Object::name("DeviceRGB")),
                ("BitsPerCoordinate", Object::from(16)),
                ("BitsPerComponent", Object::from(8)),
                ("BitsPerFlag", Object::from(8)),
                (
                    "Decode",
                    reals(&[0.0, 100.0, 0.0, 100.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0]),
                ),
            ]),
            data,
        );
        resource(&mut doc, res, "Shading", "S1", sh);
        render_page(&doc, 1, 1.0).unwrap()
    };
    for y in 0..100 {
        for x in 0..100 {
            approx(
                img_tensor.pixel(x, y).unwrap(),
                img_coons.pixel(x, y).unwrap(),
                2,
                &format!("type7 vs type6 at ({x},{y})"),
            );
        }
    }

    // 6. Type 1 function-based shading: Domain [0 1 0 1], { pop 0 0 } -> (x, 0, 0), Matrix [100 0 0 100 0 0].
    {
        let (mut doc, _, res) = fixture(b"/S1 sh");
        let ps = Stream::new(
            Dictionary::from_iter([
                ("FunctionType", Object::from(4)),
                ("Domain", reals(&[0.0, 1.0, 0.0, 1.0])),
                ("Range", reals(&[0.0, 1.0, 0.0, 1.0, 0.0, 1.0])),
            ]),
            b"{ pop 0 0 }".to_vec(),
        );
        let ps_id = doc.add_object(ps);
        let sh = Dictionary::from_iter([
            ("ShadingType", Object::from(1)),
            ("ColorSpace", Object::name("DeviceRGB")),
            ("Domain", reals(&[0.0, 1.0, 0.0, 1.0])),
            ("Matrix", reals(&[100.0, 0.0, 0.0, 100.0, 0.0, 0.0])),
            ("Function", ps_id.into()),
        ]);
        resource(&mut doc, res, "Shading", "S1", sh);
        let img = render_page(&doc, 1, 1.0).unwrap();
        let p20 = img.pixel(20, 50).unwrap();
        let p50 = img.pixel(50, 50).unwrap();
        let p80 = img.pixel(80, 50).unwrap();
        approx(p20, [52, 0, 0, 255], 4, "type1 x=20");
        approx(p50, [129, 0, 0, 255], 4, "type1 x=50");
        approx(p80, [205, 0, 0, 255], 4, "type1 x=80");
        assert!(p20[0] < p50[0] && p50[0] < p80[0]);
    }

    // 7. Type 4 mesh used as a shading pattern for rectangle fill and stroke (with Background).
    {
        let (mut doc, _, res) = fixture(b"/Pattern cs /P1 scn 0 0 100 100 re f");
        let mut sh = make_type4_rgb();
        sh.dict.set("Background", reals(&[0.0, 1.0, 1.0]));
        let sh_id = doc.add_object(sh);
        let pat =
            Dictionary::from_iter([("PatternType", Object::from(2)), ("Shading", sh_id.into())]);
        resource(&mut doc, res, "Pattern", "P1", pat);
        let img = render_page(&doc, 1, 1.0).unwrap();
        // Inside triangle: centroid ~ (85, 85, 85). Outside triangle: cyan Background.
        approx(
            img.pixel(50, 63).unwrap(),
            [85, 85, 85, 255],
            8,
            "pattern fill mesh",
        );
        assert_eq!(img.pixel(2, 2), Some([0, 255, 255, 255]));
    }
    {
        let (mut doc, _, res) = fixture(b"/Pattern CS /P1 SCN 20 w 10 37 m 90 37 l S");
        let sh_id = doc.add_object(make_type4_rgb());
        let pat =
            Dictionary::from_iter([("PatternType", Object::from(2)), ("Shading", sh_id.into())]);
        resource(&mut doc, res, "Pattern", "P1", pat);
        let img = render_page(&doc, 1, 1.0).unwrap();
        approx(
            img.pixel(50, 63).unwrap(),
            [85, 85, 85, 255],
            8,
            "pattern stroke mesh",
        );
        assert_eq!(img.pixel(50, 10), Some([255, 255, 255, 255]));
    }
}

#[test]
fn mesh_shading_limits_and_malformed_inputs() {
    // 1. MESH_VERTICES_MAX (262_144) via 512x512 type 5 lattice renders Ok.
    {
        let (mut doc, page, res) = fixture(b"/S1 sh");
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("MediaBox", array(&[0, 0, 8, 8]));
        // 512 * 512 = 262_144 vertices, 3 bytes each (8-bit x, y, gray) = 786 KiB.
        let data = vec![128u8; 512 * 512 * 3];
        let sh = Stream::new(
            Dictionary::from_iter([
                ("ShadingType", Object::from(5)),
                ("ColorSpace", Object::name("DeviceGray")),
                ("BitsPerCoordinate", Object::from(8)),
                ("BitsPerComponent", Object::from(8)),
                ("VerticesPerRow", Object::from(512)),
                ("Decode", reals(&[0.0, 8.0, 0.0, 8.0, 0.0, 1.0])),
            ]),
            data,
        );
        resource(&mut doc, res, "Shading", "S1", sh);
        assert!(render_page(&doc, 1, 1.0).is_ok());
    }

    // 2. MESH_VERTICES_MAX + 1 (262_145) via type 4 gives Err(Limit).
    {
        let (mut doc, page, res) = fixture(b"/S1 sh");
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("MediaBox", array(&[0, 0, 8, 8]));
        // Each vertex: 1 byte flag + 2 bytes coords + 1 byte gray = 4 bytes.
        // First 3 vertices have flag 0, remaining 262_142 have flag 1.
        let mut data = Vec::with_capacity(262_145 * 4);
        for i in 0..262_145usize {
            let flag = u8::from(i >= 3);
            data.extend_from_slice(&[flag, 0, 0, 128]);
        }
        let sh = Stream::new(
            Dictionary::from_iter([
                ("ShadingType", Object::from(4)),
                ("ColorSpace", Object::name("DeviceGray")),
                ("BitsPerCoordinate", Object::from(8)),
                ("BitsPerComponent", Object::from(8)),
                ("BitsPerFlag", Object::from(8)),
                ("Decode", reals(&[0.0, 8.0, 0.0, 8.0, 0.0, 1.0])),
            ]),
            data,
        );
        resource(&mut doc, res, "Shading", "S1", sh);
        assert!(matches!(
            render_page(&doc, 1, 1.0),
            Err(Error::Limit("mesh vertices"))
        ));
    }

    // 3. MESH_PATCHES_MAX (16_384) renders Ok, and MESH_PATCHES_MAX + 1 (16_385) gives Err(Limit).
    let make_patches = |count: usize| {
        // Patch 0 (flag 0): 1 flag + 24 coords + 4 gray = 29 bytes.
        // Subsequent patches (flag 1): 1 flag + 16 coords + 2 gray = 19 bytes.
        let mut data = Vec::with_capacity(29 + count.saturating_sub(1) * 19);
        if count > 0 {
            data.push(0);
            data.extend_from_slice(&[0u8; 24]);
            data.extend_from_slice(&[128u8; 4]);
            for _ in 1..count {
                data.push(1);
                data.extend_from_slice(&[0u8; 16]);
                data.extend_from_slice(&[128u8; 2]);
            }
        }
        Stream::new(
            Dictionary::from_iter([
                ("ShadingType", Object::from(6)),
                ("ColorSpace", Object::name("DeviceGray")),
                ("BitsPerCoordinate", Object::from(8)),
                ("BitsPerComponent", Object::from(8)),
                ("BitsPerFlag", Object::from(8)),
                ("Decode", reals(&[0.0, 4.0, 0.0, 4.0, 0.0, 1.0])),
            ]),
            data,
        )
    };
    {
        let (mut doc, page, res) = fixture(b"/S1 sh");
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("MediaBox", array(&[0, 0, 4, 4]));
        resource(&mut doc, res, "Shading", "S1", make_patches(16_384));
        assert!(render_page(&doc, 1, 1.0).is_ok());
    }
    {
        let (mut doc, page, res) = fixture(b"/S1 sh");
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("MediaBox", array(&[0, 0, 4, 4]));
        resource(&mut doc, res, "Shading", "S1", make_patches(16_385));
        assert!(matches!(
            render_page(&doc, 1, 1.0),
            Err(Error::Limit("mesh patches"))
        ));
    }

    // 4. 17 MiB mesh stream gives Err(Limit).
    {
        let (mut doc, page, res) = fixture(b"/S1 sh");
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("MediaBox", array(&[0, 0, 4, 4]));
        let sh = Stream::new(
            Dictionary::from_iter([
                ("ShadingType", Object::from(4)),
                ("ColorSpace", Object::name("DeviceGray")),
                ("BitsPerCoordinate", Object::from(8)),
                ("BitsPerComponent", Object::from(8)),
                ("BitsPerFlag", Object::from(8)),
                ("Decode", reals(&[0.0, 4.0, 0.0, 4.0, 0.0, 1.0])),
            ]),
            vec![0u8; 17 * 1024 * 1024],
        );
        resource(&mut doc, res, "Shading", "S1", sh);
        assert!(matches!(render_page(&doc, 1, 1.0), Err(Error::Limit(_))));
    }

    // 5. Invalid BitsPerCoordinate (3) gives Err(Invalid).
    {
        let (mut doc, _, res) = fixture(b"/S1 sh");
        let sh = Stream::new(
            Dictionary::from_iter([
                ("ShadingType", Object::from(4)),
                ("ColorSpace", Object::name("DeviceGray")),
                ("BitsPerCoordinate", Object::from(3)),
                ("BitsPerComponent", Object::from(8)),
                ("BitsPerFlag", Object::from(8)),
                ("Decode", reals(&[0.0, 100.0, 0.0, 100.0, 0.0, 1.0])),
            ]),
            vec![0u8; 16],
        );
        resource(&mut doc, res, "Shading", "S1", sh);
        assert!(matches!(
            render_page(&doc, 1, 1.0),
            Err(Error::Parse { .. })
        ));
    }

    // 6. Truncated data with one complete triangle renders Ok; with 0 complete triangles gives Err(Invalid).
    {
        let (mut doc, _, res) = fixture(b"/S1 sh");
        // 3 complete vertices (4 bytes each = 12 bytes) + 2 trailing truncated bytes.
        let data = vec![
            0, 0, 0, 0, // v0: (0,0) black
            0, 255, 0, 0, // v1: (100,0) black
            0, 0, 255, 0, // v2: (0,100) black
            1, 128, // truncated 4th vertex
        ];
        let sh = Stream::new(
            Dictionary::from_iter([
                ("ShadingType", Object::from(4)),
                ("ColorSpace", Object::name("DeviceGray")),
                ("BitsPerCoordinate", Object::from(8)),
                ("BitsPerComponent", Object::from(8)),
                ("BitsPerFlag", Object::from(8)),
                ("Decode", reals(&[0.0, 100.0, 0.0, 100.0, 0.0, 1.0])),
            ]),
            data,
        );
        resource(&mut doc, res, "Shading", "S1", sh);
        let img = render_page(&doc, 1, 1.0).unwrap();
        assert_eq!(img.pixel(10, 90), Some([0, 0, 0, 255]));
    }
    {
        let (mut doc, _, res) = fixture(b"/S1 sh");
        let sh = Stream::new(
            Dictionary::from_iter([
                ("ShadingType", Object::from(4)),
                ("ColorSpace", Object::name("DeviceGray")),
                ("BitsPerCoordinate", Object::from(8)),
                ("BitsPerComponent", Object::from(8)),
                ("BitsPerFlag", Object::from(8)),
                ("Decode", reals(&[0.0, 100.0, 0.0, 100.0, 0.0, 1.0])),
            ]),
            vec![0, 0, 0, 0, 0, 255], // incomplete first triangle
        );
        resource(&mut doc, res, "Shading", "S1", sh);
        assert!(matches!(
            render_page(&doc, 1, 1.0),
            Err(Error::Parse { .. })
        ));
    }

    // 7. Type 4 flag 1 before any triangle gives Err(Parse).
    {
        let (mut doc, _, res) = fixture(b"/S1 sh");
        let sh = Stream::new(
            Dictionary::from_iter([
                ("ShadingType", Object::from(4)),
                ("ColorSpace", Object::name("DeviceGray")),
                ("BitsPerCoordinate", Object::from(8)),
                ("BitsPerComponent", Object::from(8)),
                ("BitsPerFlag", Object::from(8)),
                ("Decode", reals(&[0.0, 100.0, 0.0, 100.0, 0.0, 1.0])),
            ]),
            vec![1, 0, 0, 0, 0, 255, 0, 0, 0, 0, 255, 0],
        );
        resource(&mut doc, res, "Shading", "S1", sh);
        assert!(matches!(
            render_page(&doc, 1, 1.0),
            Err(Error::Parse { .. })
        ));
    }
}
