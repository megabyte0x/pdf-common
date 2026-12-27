//! Check the actual decoded samples, filters, geometry and content.
#![allow(clippy::unwrap_used)]
use pdfc_build::Builder;
use pdfc_compress::{Policy, compress, compress_at_dpi};
use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream};
use pdfc_ops::doc;

const SMALL: Policy = Policy::Jpeg {
    max_edge: 32,
    quality: 82,
};

fn source(jpeg: bool, alpha: bool) -> Vec<u8> {
    let mut b = Builder::new();
    let page = b.add_page(300., 300.).unwrap();
    let mut rgb = Vec::with_capacity(128 * 64 * 4);
    for y in 0..64u8 {
        for x in 0..128u8 {
            let color = if x < 64 { [240, y, 10] } else { [10, y, 240] };
            rgb.extend_from_slice(&color);
            if alpha {
                rgb.push(x);
            }
        }
    }
    let graphic = if jpeg {
        let data = pdfc_jpeg::encode(
            &rgb,
            128,
            64,
            pdfc_jpeg::PixelFormat::Rgb8,
            &pdfc_jpeg::EncodeOptions {
                quality: 98,
                ..Default::default()
            },
        )
        .unwrap();
        b.embed_jpeg(&data).unwrap()
    } else {
        let mode = if alpha {
            pdfc_png::ColorType::Rgba
        } else {
            pdfc_png::ColorType::Rgb
        };
        let data = pdfc_png::encode(&rgb, 128, 64, &pdfc_png::EncodeOptions::new(mode)).unwrap();
        b.embed_png(&data).unwrap()
    };
    b.graphic(page, &graphic, [0., 0., 300., 150.]).unwrap();
    b.save().unwrap()
}

fn image<'a>(pdf: &'a Document<'_>) -> &'a Stream<'a> {
    pdf.objects
        .values()
        .find_map(|o| {
            o.as_stream().ok().filter(|s| {
                s.dict
                    .get(b"ColorSpace")
                    .and_then(Object::as_name)
                    .is_ok_and(|c| c == b"DeviceRGB")
            })
        })
        .unwrap()
}

#[test]
fn protected_input_is_rejected_before_compression() {
    let mut settings = pdfc_core::EncryptionSettings::aes256(b"", b"owner");
    settings.permissions = pdfc_core::Permissions::NONE;
    let bytes = Document::load(&source(true, false))
        .unwrap()
        .save_modern_encrypted(&settings)
        .unwrap();
    let opened = Document::load(&bytes).unwrap();
    assert!(opened.was_encrypted() && !opened.is_encrypted());
    assert!(opened.xref_recovery.is_none());

    for policy in [Policy::Lossless, SMALL] {
        assert!(matches!(
            compress(&bytes, policy),
            Err(pdfc_ops::OpsError::Unsupported(_))
        ));
    }
}

#[test]
fn downsample_jpeg_and_raw() {
    for jpeg in [true, false] {
        let bytes = source(jpeg, false);
        let mut pdf = Document::load(&bytes).unwrap();
        if !jpeg {
            for obj in pdf.objects.values_mut() {
                if let Ok(s) = obj.as_stream_mut()
                    && s.dict.has(b"ColorSpace")
                {
                    let raw = doc::decode_strict(s, 128 * 64 * 3).unwrap();
                    s.dict.remove(b"Filter");
                    s.set_content(raw);
                }
            }
        }
        let input = pdf.save();
        let output = compress(&input, SMALL).unwrap();
        assert!(output.len() < input.len());
        let rewritten = doc::open_bounded(&output).unwrap();
        let stream = image(&rewritten);
        assert_eq!(stream.filters(), [b"DCTDecode".as_slice()]);
        let decoded =
            pdfc_jpeg::decode(&stream.content, &pdfc_jpeg::DecodeOptions::default()).unwrap();
        assert_eq!((decoded.width, decoded.height), (32, 16));
        assert!(decoded.pixels[0] > 200 && decoded.pixels[2] < 40);
        assert!(decoded.pixels[31 * 3 + 2] > 200);
    }
}

#[test]
fn mask_is_preserved() {
    let input = source(false, true);
    let out = compress(&input, SMALL).unwrap();
    let pdf = Document::load(&out).unwrap();
    let s = image(&pdf);
    assert_eq!(s.dict.get(b"Width").unwrap().as_i64().unwrap(), 128);
    let mask = pdf
        .dereference(s.dict.get(b"SMask").unwrap())
        .as_stream()
        .unwrap();
    assert_eq!(
        doc::decode_strict(mask, 8192).unwrap(),
        (0..128u8).cycle().take(8192).collect::<Vec<_>>()
    );
}

#[test]
fn lossless_and_corrupt_streams() {
    let input = source(false, false);
    let mut pdf = Document::load(&input).unwrap();
    let page = pdf.page_ids()[0];
    let id = doc::content_ids(&pdf, page)[0];
    let s = pdf.get_object_mut(id).unwrap().as_stream_mut().unwrap();
    let raw = b"q 0 0 m 10 10 l S Q\n".repeat(1000);
    s.set_content(raw.clone());
    s.dict.remove(b"Filter");
    let uncompressed = pdf.save();
    let out = compress(&uncompressed, Policy::Lossless).unwrap();
    assert!(out.len() < uncompressed.len());
    let parsed = Document::load(&out).unwrap();
    let stream = parsed.get_object(id).unwrap().as_stream().unwrap();
    assert_eq!(doc::decode_strict(stream, raw.len()).unwrap(), raw);
    let s = pdf.get_object_mut(id).unwrap().as_stream_mut().unwrap();
    s.dict.set("Filter", Object::name("FlateDecode"));
    s.set_content(vec![120, 156, 0]);
    assert!(compress(&pdf.save(), Policy::Lossless).is_err());
    assert!(
        compress(
            &input,
            Policy::Jpeg {
                max_edge: 0,
                quality: 95
            }
        )
        .is_err()
    );
    assert!(compress(b"not PDF", SMALL).is_err());
}

#[test]
fn flate_samples_are_averaged_and_shared() {
    let mut rgb = Vec::with_capacity(256 * 256 * 3);
    for i in 0..256 * 256u32 {
        let shade = if i % 2 == 0 { 0 } else { 255 };
        rgb.extend_from_slice(&[shade; 3]);
    }
    let data = pdfc_png::encode(
        &rgb,
        256,
        256,
        &pdfc_png::EncodeOptions::new(pdfc_png::ColorType::Rgb),
    )
    .unwrap();
    let mut b = Builder::new();
    b.add_page(512., 256.).unwrap();
    let g = b.embed_png(&data).unwrap();
    for x in [0., 256.] {
        b.graphic(0, &g, [x, 0., 256., 256.]).unwrap();
    }
    let input = b.save().unwrap();
    let mut pdf = Document::load(&input).unwrap();
    for object in pdf.objects.values_mut() {
        if let Ok(s) = object.as_stream_mut()
            && s.dict.has(b"ColorSpace")
        {
            s.dict.set("Filter", Object::name("FlateDecode"));
            s.set_content(pdfc_flate::zlib_compress(&rgb, 0));
        }
    }
    let output = compress(&pdf.save(), SMALL).unwrap();
    let pdf = Document::load(&output).unwrap();
    assert_eq!(
        pdf.objects
            .values()
            .filter(|o| o.as_stream().is_ok_and(|s| s.dict.has(b"ColorSpace")))
            .count(),
        1
    );
    let stream = image(&pdf);
    let decoded = pdfc_jpeg::decode(&stream.content, &pdfc_jpeg::DecodeOptions::default()).unwrap();
    assert_eq!(decoded.width, 32);
    assert!(decoded.pixels.iter().all(|&v| v.abs_diff(128) <= 2));
}

fn gradient_rgb(w: usize, h: usize) -> Vec<u8> {
    let mut rgb = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let r = ((x * 255) / w.max(1)) as u8;
            let g = ((y * 255) / h.max(1)) as u8;
            let b = (((x ^ y) * 3) & 0xFF) as u8;
            rgb.extend_from_slice(&[r, g, b]);
        }
    }
    rgb
}

fn add_raw_rgb_image(pdf: &mut Document<'static>, w: usize, h: usize) -> ObjectId {
    let raw = gradient_rgb(w, h);
    let stream = Stream::new(
        Dictionary::from_iter([
            ("Type", Object::name("XObject")),
            ("Subtype", Object::name("Image")),
            ("Width", Object::from(w)),
            ("Height", Object::from(h)),
            ("ColorSpace", Object::name("DeviceRGB")),
            ("BitsPerComponent", Object::Integer(8)),
        ]),
        raw,
    );
    pdf.add_object(stream)
}

fn make_single_page_doc(
    page_w: f64,
    page_h: f64,
    xobjects: Vec<(&str, ObjectId)>,
    ops: &str,
) -> (Document<'static>, ObjectId) {
    let mut pdf = Document::with_version("1.7");
    let pages_id = pdf.new_object_id();
    let content_id = pdf.add_object(Stream::new(Dictionary::new(), ops.as_bytes().to_vec()));
    let xobj_dict = Dictionary::from_iter(
        xobjects
            .into_iter()
            .map(|(name, id)| (name, Object::Reference(id))),
    );
    let resources = Dictionary::from_iter([("XObject", Object::Dictionary(xobj_dict))]);
    let page_id = pdf.add_object(Dictionary::from_iter([
        ("Type", Object::name("Page")),
        ("Parent", Object::Reference(pages_id)),
        (
            "MediaBox",
            Object::Array(vec![
                Object::Integer(0),
                Object::Integer(0),
                Object::Real(page_w),
                Object::Real(page_h),
            ]),
        ),
        ("Resources", Object::Dictionary(resources)),
        ("Contents", Object::Reference(content_id)),
    ]));
    pdf.objects.insert(
        pages_id,
        Object::Dictionary(Dictionary::from_iter([
            ("Type", Object::name("Pages")),
            ("Count", Object::Integer(1)),
            ("Kids", Object::Array(vec![Object::Reference(page_id)])),
        ])),
    );
    let catalog_id = pdf.add_object(Dictionary::from_iter([
        ("Type", Object::name("Catalog")),
        ("Pages", Object::Reference(pages_id)),
    ]));
    pdf.trailer.set("Root", Object::Reference(catalog_id));
    (pdf, page_id)
}

fn image_dims(pdf: &Document<'_>, id: ObjectId) -> (i64, i64) {
    let s = pdf.get_object(id).unwrap().as_stream().unwrap();
    (
        s.dict.get(b"Width").unwrap().as_i64().unwrap(),
        s.dict.get(b"Height").unwrap().as_i64().unwrap(),
    )
}

#[test]
fn compress_at_dpi_shared_thumbnail_and_poster_uses_per_axis_maxima() {
    let mut pdf = Document::with_version("1.7");
    let img_id = add_raw_rgb_image(&mut pdf, 400, 400);
    let pages_id = pdf.new_object_id();

    // Page 1 paints a wide-short placement: 144 x 36 pt (144 x 36 px at 72 DPI).
    let c1 = pdf.add_object(Stream::new(
        Dictionary::new(),
        b"q 144 0 0 36 0 0 cm /Im1 Do Q\n".to_vec(),
    ));
    let r1 = Dictionary::from_iter([(
        "XObject",
        Object::Dictionary(Dictionary::from_iter([("Im1", Object::Reference(img_id))])),
    )]);
    let p1 = pdf.add_object(Dictionary::from_iter([
        ("Type", Object::name("Page")),
        ("Parent", Object::Reference(pages_id)),
        (
            "MediaBox",
            Object::Array(vec![0.into(), 0.into(), 400.into(), 400.into()]),
        ),
        ("Resources", Object::Dictionary(r1)),
        ("Contents", Object::Reference(c1)),
    ]));

    // Page 2 paints a narrow-tall placement under a different resource alias:
    // 36 x 108 pt (36 x 108 px at 72 DPI).
    let c2 = pdf.add_object(Stream::new(
        Dictionary::new(),
        b"q 36 0 0 108 10 10 cm /Poster Do Q\n".to_vec(),
    ));
    let r2 = Dictionary::from_iter([(
        "XObject",
        Object::Dictionary(Dictionary::from_iter([(
            "Poster",
            Object::Reference(img_id),
        )])),
    )]);
    let p2 = pdf.add_object(Dictionary::from_iter([
        ("Type", Object::name("Page")),
        ("Parent", Object::Reference(pages_id)),
        (
            "MediaBox",
            Object::Array(vec![0.into(), 0.into(), 400.into(), 400.into()]),
        ),
        ("Resources", Object::Dictionary(r2)),
        ("Contents", Object::Reference(c2)),
    ]));

    pdf.objects.insert(
        pages_id,
        Object::Dictionary(Dictionary::from_iter([
            ("Type", Object::name("Pages")),
            ("Count", Object::Integer(2)),
            (
                "Kids",
                Object::Array(vec![Object::Reference(p1), Object::Reference(p2)]),
            ),
        ])),
    );
    let catalog = pdf.add_object(Dictionary::from_iter([
        ("Type", Object::name("Catalog")),
        ("Pages", Object::Reference(pages_id)),
    ]));
    pdf.trailer.set("Root", Object::Reference(catalog));

    let input = pdf.save();
    let out = compress_at_dpi(&input, 72, 85).unwrap();
    assert!(out.len() < input.len());
    let rewritten = doc::open_bounded(&out).unwrap();
    // Per-axis maxima: max(144, 36) = 144 width, max(36, 108) = 108 height.
    assert_eq!(image_dims(&rewritten, img_id), (144, 108));
    let s = rewritten.get_object(img_id).unwrap().as_stream().unwrap();
    assert_eq!(s.filters(), [b"DCTDecode".as_slice()]);
    let decoded = pdfc_jpeg::decode(&s.content, &pdfc_jpeg::DecodeOptions::default()).unwrap();
    assert_eq!((decoded.width, decoded.height), (144, 108));
}

#[test]
fn compress_at_dpi_nested_forms_with_rotation_and_shear() {
    let mut pdf = Document::with_version("1.7");
    let img_id = add_raw_rgb_image(&mut pdf, 400, 400);

    // Inner form paints image into a sheared box: [60 0 30 40 0 0 cm].
    // Unit vectors in inner form: x = (60, 0), y = (30, 40), |x| = 60, |y| = 50.
    let inner_res = Dictionary::from_iter([(
        "XObject",
        Object::Dictionary(Dictionary::from_iter([("Im1", Object::Reference(img_id))])),
    )]);
    let inner_form = pdf.add_object(Stream::new(
        Dictionary::from_iter([
            ("Type", Object::name("XObject")),
            ("Subtype", Object::name("Form")),
            ("FormType", Object::Integer(1)),
            (
                "BBox",
                Object::Array(vec![0.into(), 0.into(), 200.into(), 200.into()]),
            ),
            ("Resources", Object::Dictionary(inner_res)),
        ]),
        b"q 60 0 30 40 0 0 cm /Im1 Do Q\n".to_vec(),
    ));

    // Outer form scales by 2x and rotates 90 degrees via Form /Matrix [0 2 -2 0 0 0].
    // Effective unit vector lengths: |x| = 120 pt, |y| = 100 pt.
    let outer_res = Dictionary::from_iter([(
        "XObject",
        Object::Dictionary(Dictionary::from_iter([(
            "Inner",
            Object::Reference(inner_form),
        )])),
    )]);
    let outer_form = pdf.add_object(Stream::new(
        Dictionary::from_iter([
            ("Type", Object::name("XObject")),
            ("Subtype", Object::name("Form")),
            ("FormType", Object::Integer(1)),
            (
                "BBox",
                Object::Array(vec![0.into(), 0.into(), 400.into(), 400.into()]),
            ),
            (
                "Matrix",
                Object::Array(vec![
                    0.into(),
                    2.into(),
                    (-2).into(),
                    0.into(),
                    0.into(),
                    0.into(),
                ]),
            ),
            ("Resources", Object::Dictionary(outer_res)),
        ]),
        b"q /Inner Do Q\n".to_vec(),
    ));

    // Page rotates outer form by another 30 degrees (pure rotation preserves vector norms).
    let cos30 = (30.0_f64.to_radians()).cos();
    let sin30 = (30.0_f64.to_radians()).sin();
    let ops = format!(
        "q {cos30:.6} {sin30:.6} {:.6} {cos30:.6} 100 100 cm /Outer Do Q\n",
        -sin30
    );
    let pages_id = pdf.new_object_id();
    let content_id = pdf.add_object(Stream::new(Dictionary::new(), ops.into_bytes()));
    let page_res = Dictionary::from_iter([(
        "XObject",
        Object::Dictionary(Dictionary::from_iter([(
            "Outer",
            Object::Reference(outer_form),
        )])),
    )]);
    let page_id = pdf.add_object(Dictionary::from_iter([
        ("Type", Object::name("Page")),
        ("Parent", Object::Reference(pages_id)),
        (
            "MediaBox",
            Object::Array(vec![0.into(), 0.into(), 500.into(), 500.into()]),
        ),
        ("Resources", Object::Dictionary(page_res)),
        ("Contents", Object::Reference(content_id)),
    ]));
    pdf.objects.insert(
        pages_id,
        Object::Dictionary(Dictionary::from_iter([
            ("Type", Object::name("Pages")),
            ("Count", Object::Integer(1)),
            ("Kids", Object::Array(vec![Object::Reference(page_id)])),
        ])),
    );
    let catalog = pdf.add_object(Dictionary::from_iter([
        ("Type", Object::name("Catalog")),
        ("Pages", Object::Reference(pages_id)),
    ]));
    pdf.trailer.set("Root", Object::Reference(catalog));

    let input = pdf.save();
    // At 72 DPI: need_w = ceil(120 * 72 / 72) = 120, need_h = ceil(100 * 72 / 72) = 100.
    // Rounding up from f32 trig may yield 120 or 121 and 100 or 101.
    let out = compress_at_dpi(&input, 72, 85).unwrap();
    assert!(out.len() < input.len());
    let rewritten = doc::open_bounded(&out).unwrap();
    let (w, h) = image_dims(&rewritten, img_id);
    assert!(
        (120..=121).contains(&w),
        "unexpected rotated/sheared width {w}"
    );
    assert!(
        (100..=101).contains(&h),
        "unexpected rotated/sheared height {h}"
    );
}

#[test]
fn compress_at_dpi_never_upscales_and_clamps_per_axis() {
    let mut pdf = Document::with_version("1.7");
    let small_img = add_raw_rgb_image(&mut pdf, 64, 64);
    let wide_img = add_raw_rgb_image(&mut pdf, 256, 64);
    // small_img placed at 200x200 pt (needs 200x200 > 64x64 -> untouched).
    // wide_img placed at 100x100 pt (needs 100x100 -> shrinks X to 100, keeps Y at 64).
    let (mut doc_pdf, _) = make_single_page_doc(
        400.0,
        400.0,
        vec![],
        "q 200 0 0 200 0 0 cm /Small Do Q\nq 100 0 0 100 200 0 cm /Wide Do Q\n",
    );
    // Transfer image objects cleanly into doc_pdf.
    let small_id = doc_pdf.add_object(pdf.objects.remove(&small_img).unwrap());
    let wide_id = doc_pdf.add_object(pdf.objects.remove(&wide_img).unwrap());
    let page_id = doc_pdf.page_ids()[0];
    doc_pdf.get_dictionary_mut(page_id).unwrap().set(
        "Resources",
        Dictionary::from_iter([(
            "XObject",
            Object::Dictionary(Dictionary::from_iter([
                ("Small", Object::Reference(small_id)),
                ("Wide", Object::Reference(wide_id)),
            ])),
        )]),
    );

    let input = doc_pdf.save();
    let out = compress_at_dpi(&input, 72, 85).unwrap();
    let rewritten = doc::open_bounded(&out).unwrap();
    // small_img must NOT upscale and must retain lossless encoding.
    assert_eq!(image_dims(&rewritten, small_id), (64, 64));
    let small_stream = rewritten.get_object(small_id).unwrap().as_stream().unwrap();
    assert_ne!(small_stream.filters(), [b"DCTDecode".as_slice()]);
    assert_eq!(
        doc::decode_strict(small_stream, 64 * 64 * 3).unwrap(),
        gradient_rgb(64, 64)
    );
    // wide_img downsamples width 256->100 without upscaling height 64->100.
    assert_eq!(image_dims(&rewritten, wide_id), (100, 64));
    assert_eq!(
        rewritten
            .get_object(wide_id)
            .unwrap()
            .as_stream()
            .unwrap()
            .filters(),
        [b"DCTDecode".as_slice()]
    );
}

#[test]
fn compress_at_dpi_skips_appearances_degenerate_custom_decode_and_masks() {
    let (mut pdf, page_id) = make_single_page_doc(
        500.0,
        500.0,
        vec![],
        concat!(
            "q 50 0 0 50 0 0 cm /Normal Do Q\n",
            "q 50 0 0 50 60 0 cm /SharedWithAP Do Q\n",
            "q 50 0 0 50 120 0 cm /CustomDecode Do Q\n",
            "q 0 0 0 0 0 0 cm /Degenerate Do Q\n",
            "q 100 0 200 0 0 0 cm /Singular Do Q\n",
        ),
    );
    let normal_id = add_raw_rgb_image(&mut pdf, 300, 300);
    let shared_ap_id = add_raw_rgb_image(&mut pdf, 300, 300);
    let ap_only_id = add_raw_rgb_image(&mut pdf, 300, 300);
    let unpainted_id = add_raw_rgb_image(&mut pdf, 300, 300);
    let degenerate_id = add_raw_rgb_image(&mut pdf, 300, 300);
    let singular_id = add_raw_rgb_image(&mut pdf, 300, 300);
    let custom_decode_id = add_raw_rgb_image(&mut pdf, 300, 300);
    pdf.get_object_mut(custom_decode_id)
        .unwrap()
        .as_stream_mut()
        .unwrap()
        .dict
        .set(
            "Decode",
            Object::Array(vec![
                1.into(),
                0.into(),
                1.into(),
                0.into(),
                1.into(),
                0.into(),
            ]),
        );

    // Annotation appearance referencing both shared_ap_id and ap_only_id, plus
    // a /P back-pointer to page_id (must NOT falsely exclude normal_id!).
    let ap_form = pdf.add_object(Stream::new(
        Dictionary::from_iter([
            ("Type", Object::name("XObject")),
            ("Subtype", Object::name("Form")),
            ("FormType", Object::Integer(1)),
            (
                "BBox",
                Object::Array(vec![0.into(), 0.into(), 300.into(), 300.into()]),
            ),
            (
                "Resources",
                Object::Dictionary(Dictionary::from_iter([(
                    "XObject",
                    Object::Dictionary(Dictionary::from_iter([
                        ("Shared", Object::Reference(shared_ap_id)),
                        ("OnlyAP", Object::Reference(ap_only_id)),
                    ])),
                )])),
            ),
        ]),
        b"q 300 0 0 300 0 0 cm /Shared Do /OnlyAP Do Q\n".to_vec(),
    ));
    let annot = pdf.add_object(Dictionary::from_iter([
        ("Type", Object::name("Annot")),
        ("Subtype", Object::name("Stamp")),
        ("P", Object::Reference(page_id)),
        (
            "Rect",
            Object::Array(vec![0.into(), 0.into(), 300.into(), 300.into()]),
        ),
        (
            "AP",
            Object::Dictionary(Dictionary::from_iter([("N", Object::Reference(ap_form))])),
        ),
    ]));

    let page_dict = pdf.get_dictionary_mut(page_id).unwrap();
    page_dict.set(
        "Resources",
        Dictionary::from_iter([(
            "XObject",
            Object::Dictionary(Dictionary::from_iter([
                ("Normal", Object::Reference(normal_id)),
                ("SharedWithAP", Object::Reference(shared_ap_id)),
                ("CustomDecode", Object::Reference(custom_decode_id)),
                ("Degenerate", Object::Reference(degenerate_id)),
                ("Singular", Object::Reference(singular_id)),
                ("Unpainted", Object::Reference(unpainted_id)),
            ])),
        )]),
    );
    page_dict.set("Annots", Object::Array(vec![Object::Reference(annot)]));

    let input = pdf.save();
    let out = compress_at_dpi(&input, 72, 82).unwrap();
    let rewritten = doc::open_bounded(&out).unwrap();

    // Only normal_id is downsampled to 50x50.
    assert_eq!(image_dims(&rewritten, normal_id), (50, 50));
    assert_eq!(
        rewritten
            .get_object(normal_id)
            .unwrap()
            .as_stream()
            .unwrap()
            .filters(),
        [b"DCTDecode".as_slice()]
    );
    // Every skipped image keeps its full 300x300 lossless dimensions.
    for skipped in [
        shared_ap_id,
        ap_only_id,
        unpainted_id,
        degenerate_id,
        singular_id,
        custom_decode_id,
    ] {
        assert_eq!(
            image_dims(&rewritten, skipped),
            (300, 300),
            "image {skipped:?}"
        );
        assert_ne!(
            rewritten
                .get_object(skipped)
                .unwrap()
                .as_stream()
                .unwrap()
                .filters(),
            [b"DCTDecode".as_slice()]
        );
    }

    // Masked alpha PNG is also skipped by compress_at_dpi.
    let masked = source(false, true);
    let masked_out = compress_at_dpi(&masked, 36, 82).unwrap();
    let masked_pdf = Document::load(&masked_out).unwrap();
    assert_eq!(
        image(&masked_pdf)
            .dict
            .get(b"Width")
            .unwrap()
            .as_i64()
            .unwrap(),
        128
    );
}

#[test]
fn compress_at_dpi_validates_arguments_and_keeps_lossless_policy_unchanged() {
    let input = source(false, false);
    assert!(matches!(
        compress_at_dpi(&input, 0, 80),
        Err(pdfc_ops::OpsError::Invalid(_))
    ));
    assert!(matches!(
        compress_at_dpi(&input, 2401, 80),
        Err(pdfc_ops::OpsError::Invalid(_))
    ));
    assert!(matches!(
        compress_at_dpi(&input, 72, 0),
        Err(pdfc_ops::OpsError::Invalid(_))
    ));
    assert!(matches!(
        compress_at_dpi(&input, 72, 101),
        Err(pdfc_ops::OpsError::Invalid(_))
    ));

    // Protected files are rejected.
    let mut settings = pdfc_core::EncryptionSettings::aes256(b"", b"owner");
    settings.permissions = pdfc_core::Permissions::NONE;
    let encrypted = Document::load(&input)
        .unwrap()
        .save_modern_encrypted(&settings)
        .unwrap();
    assert!(matches!(
        compress_at_dpi(&encrypted, 72, 80),
        Err(pdfc_ops::OpsError::Unsupported(_))
    ));

    // Lossless policy remains untouched (keeps full 128x64 resolution).
    let lossless = compress(&input, Policy::Lossless).unwrap();
    let parsed = Document::load(&lossless).unwrap();
    assert_eq!(
        image(&parsed).dict.get(b"Width").unwrap().as_i64().unwrap(),
        128
    );
    assert_eq!(
        image(&parsed)
            .dict
            .get(b"Height")
            .unwrap()
            .as_i64()
            .unwrap(),
        64
    );
}

#[test]
fn compress_at_dpi_scales_by_page_user_unit() {
    let (mut pdf, page_id) =
        make_single_page_doc(200.0, 200.0, vec![], "q 50 0 0 60 0 0 cm /Im1 Do Q\n");
    let img_id = add_raw_rgb_image(&mut pdf, 400, 400);
    let page_dict = pdf.get_dictionary_mut(page_id).unwrap();
    page_dict.set("UserUnit", Object::Real(2.0));
    page_dict.set(
        "Resources",
        Dictionary::from_iter([(
            "XObject",
            Object::Dictionary(Dictionary::from_iter([("Im1", Object::Reference(img_id))])),
        )]),
    );

    let input = pdf.save();
    // 50 x 60 user units * UserUnit 2.0 * 72 / 72 = 100 x 120 pixels.
    let out = compress_at_dpi(&input, 72, 85).unwrap();
    let rewritten = doc::open_bounded(&out).unwrap();
    assert_eq!(image_dims(&rewritten, img_id), (100, 120));
}

#[test]
fn compress_at_dpi_skips_pattern_and_shared_appearance_form_and_keeps_smaller_fallback() {
    let (mut pdf, page_id) = make_single_page_doc(
        400.0,
        400.0,
        vec![],
        "q 40 0 0 40 0 0 cm /Normal Do Q\nq /SharedForm Do Q\n",
    );
    let normal_id = add_raw_rgb_image(&mut pdf, 240, 240);
    let shared_form_img = add_raw_rgb_image(&mut pdf, 240, 240);
    let pattern_img = add_raw_rgb_image(&mut pdf, 240, 240);

    let shared_form = pdf.add_object(Stream::new(
        Dictionary::from_iter([
            ("Type", Object::name("XObject")),
            ("Subtype", Object::name("Form")),
            ("FormType", Object::Integer(1)),
            (
                "BBox",
                Object::Array(vec![0.into(), 0.into(), 100.into(), 100.into()]),
            ),
            (
                "Resources",
                Object::Dictionary(Dictionary::from_iter([(
                    "XObject",
                    Object::Dictionary(Dictionary::from_iter([(
                        "ImF",
                        Object::Reference(shared_form_img),
                    )])),
                )])),
            ),
        ]),
        b"q 40 0 0 40 0 0 cm /ImF Do Q\n".to_vec(),
    ));

    // Annotation /AP /N reuses the exact same Form XObject that the page draws.
    let annot = pdf.add_object(Dictionary::from_iter([
        ("Type", Object::name("Annot")),
        ("Subtype", Object::name("Stamp")),
        (
            "Rect",
            Object::Array(vec![0.into(), 0.into(), 100.into(), 100.into()]),
        ),
        (
            "AP",
            Object::Dictionary(Dictionary::from_iter([(
                "N",
                Object::Reference(shared_form),
            )])),
        ),
    ]));

    // Tiling pattern referencing pattern_img.
    let pattern = pdf.add_object(Stream::new(
        Dictionary::from_iter([
            ("Type", Object::name("Pattern")),
            ("PatternType", Object::Integer(1)),
            ("PaintType", Object::Integer(1)),
            ("TilingType", Object::Integer(1)),
            (
                "BBox",
                Object::Array(vec![0.into(), 0.into(), 50.into(), 50.into()]),
            ),
            ("XStep", Object::Integer(50)),
            ("YStep", Object::Integer(50)),
            (
                "Resources",
                Object::Dictionary(Dictionary::from_iter([(
                    "XObject",
                    Object::Dictionary(Dictionary::from_iter([(
                        "ImP",
                        Object::Reference(pattern_img),
                    )])),
                )])),
            ),
        ]),
        b"q 50 0 0 50 0 0 cm /ImP Do Q\n".to_vec(),
    ));

    let page_dict = pdf.get_dictionary_mut(page_id).unwrap();
    page_dict.set(
        "Resources",
        Dictionary::from_iter([
            (
                "XObject",
                Object::Dictionary(Dictionary::from_iter([
                    ("Normal", Object::Reference(normal_id)),
                    ("SharedForm", Object::Reference(shared_form)),
                ])),
            ),
            (
                "Pattern",
                Object::Dictionary(Dictionary::from_iter([("P1", Object::Reference(pattern))])),
            ),
        ]),
    );
    page_dict.set("Annots", Object::Array(vec![Object::Reference(annot)]));

    let input = pdf.save();
    let out = compress_at_dpi(&input, 72, 82).unwrap();
    let rewritten = doc::open_bounded(&out).unwrap();
    assert_eq!(image_dims(&rewritten, normal_id), (40, 40));
    assert_eq!(image_dims(&rewritten, shared_form_img), (240, 240));
    assert_eq!(image_dims(&rewritten, pattern_img), (240, 240));

    // Smaller-file fallback: a tiny already-compressed PDF is returned verbatim.
    let mut b = Builder::new();
    let p = b.add_page(100.0, 100.0).unwrap();
    b.rectangle(p, [0.0, 0.0, 10.0, 10.0], [0.0; 3], true)
        .unwrap();
    let tiny = b.save().unwrap();
    let kept = compress_at_dpi(&tiny, 72, 80).unwrap();
    assert_eq!(kept, tiny);
}

#[test]
fn h4_compress_at_dpi_cumulative_walk_budget_across_pages() {
    // 5 pages referencing a shared 4 MiB Flate-compressed Form XObject of spaces
    // (0 operators, 20 MiB total expanded stream > 16 MiB shared WalkBudget).
    let mut pdf = Document::with_version("1.7");
    let big_spaces = pdfc_flate::zlib_compress(&vec![b' '; 4 << 20], 1);
    let form_id = pdf.add_object(Stream::new(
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
    let content_id = pdf.add_object(Stream::new(Dictionary::new(), b"/Fm1 Do\n".to_vec()));
    let pages_id = pdf.new_object_id();
    let mut kids = Vec::new();
    for _ in 0..5 {
        let page_id = pdf.add_object(Dictionary::from_iter([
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
        kids.push(Object::Reference(page_id));
    }
    pdf.objects.insert(
        pages_id,
        Object::Dictionary(Dictionary::from_iter([
            ("Type", Object::name("Pages")),
            ("Count", Object::Integer(5)),
            ("Kids", Object::Array(kids)),
        ])),
    );
    let cat_id = pdf.add_object(Dictionary::from_iter([
        ("Type", Object::name("Catalog")),
        ("Pages", Object::Reference(pages_id)),
    ]));
    pdf.trailer.set("Root", Object::Reference(cat_id));

    let bytes = pdf.save();
    assert!(matches!(
        compress_at_dpi(&bytes, 72, 85),
        Err(pdfc_ops::OpsError::Limit(_))
    ));
}

#[test]
fn l1_compress_at_dpi_exact_cap_boundaries() {
    // 1. Exact DPI boundaries: 1 and 2400 pass, 0 and 2401 fail.
    let input = source(false, false);
    assert!(compress_at_dpi(&input, 1, 1).is_ok());
    assert!(compress_at_dpi(&input, 2400, 100).is_ok());
    assert!(matches!(
        compress_at_dpi(&input, 2401, 80),
        Err(pdfc_ops::OpsError::Invalid(_))
    ));

    // 2. Exact placements page cap: 1024 pages pass, 1025 pages fail.
    let make_blank_pages = |n: usize| -> Vec<u8> {
        let mut pdf = Document::with_version("1.7");
        let pages_id = pdf.new_object_id();
        let mut kids = Vec::with_capacity(n);
        for _ in 0..n {
            let p = pdf.add_object(Dictionary::from_iter([
                ("Type", Object::name("Page")),
                ("Parent", Object::Reference(pages_id)),
                (
                    "MediaBox",
                    Object::Array(vec![0.into(), 0.into(), 10.into(), 10.into()]),
                ),
            ]));
            kids.push(Object::Reference(p));
        }
        pdf.objects.insert(
            pages_id,
            Object::Dictionary(Dictionary::from_iter([
                ("Type", Object::name("Pages")),
                ("Count", Object::from(n)),
                ("Kids", Object::Array(kids)),
            ])),
        );
        let cat_id = pdf.add_object(Dictionary::from_iter([
            ("Type", Object::name("Catalog")),
            ("Pages", Object::Reference(pages_id)),
        ]));
        pdf.trailer.set("Root", Object::Reference(cat_id));
        pdf.save()
    };
    assert!(compress_at_dpi(&make_blank_pages(1024), 72, 80).is_ok());
    assert!(matches!(
        compress_at_dpi(&make_blank_pages(1025), 72, 80),
        Err(pdfc_ops::OpsError::Limit("placement page traversal"))
    ));
}
