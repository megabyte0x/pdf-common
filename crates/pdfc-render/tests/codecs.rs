//! Serialized image `XObjects` and inline images, sampled at pixel centers.
#![allow(clippy::unwrap_used)]
#[path = "../../pdfc-content/tests/common/mod.rs"]
mod common;
use common::{array, fixture};
use pdfc_core::{Dictionary, Document, Error, Object, Result, Stream};
use pdfc_raster::Pixmap;
use pdfc_render::render_page;

// Pillow 11.3.0 with OpenJPEG 2.5.3. Lossless gray 5x3, sample i = 17*i,
// one resolution in JP2 and two in the bare codestream.
const JP2: &[u8] = &[
    0, 0, 0, 12, 106, 80, 32, 32, 13, 10, 135, 10, 0, 0, 0, 20, 102, 116, 121, 112, 106, 112, 50,
    32, 0, 0, 0, 0, 106, 112, 50, 32, 0, 0, 0, 45, 106, 112, 50, 104, 0, 0, 0, 22, 105, 104, 100,
    114, 0, 0, 0, 3, 0, 0, 0, 5, 0, 1, 7, 7, 0, 0, 0, 0, 0, 15, 99, 111, 108, 114, 1, 0, 0, 0, 0,
    0, 17, 0, 0, 0, 148, 106, 112, 50, 99, 255, 79, 255, 81, 0, 41, 0, 0, 0, 0, 0, 5, 0, 0, 0, 3,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 7, 1, 1, 255, 82,
    0, 12, 0, 0, 0, 1, 0, 0, 4, 4, 0, 1, 255, 92, 0, 4, 64, 64, 255, 100, 0, 37, 0, 1, 67, 114,
    101, 97, 116, 101, 100, 32, 98, 121, 32, 79, 112, 101, 110, 74, 80, 69, 71, 32, 118, 101, 114,
    115, 105, 111, 110, 32, 50, 46, 53, 46, 51, 255, 144, 0, 10, 0, 0, 0, 0, 0, 34, 0, 1, 255, 147,
    223, 128, 136, 6, 203, 6, 15, 27, 215, 208, 198, 97, 48, 221, 45, 65, 192, 124, 82, 127, 255,
    217,
];
const J2K: &[u8] = &[
    255, 79, 255, 81, 0, 41, 0, 0, 0, 0, 0, 5, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5, 0,
    0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 7, 1, 1, 255, 82, 0, 12, 0, 0, 0, 1, 0, 1, 4, 4, 0, 1,
    255, 92, 0, 7, 64, 64, 72, 72, 80, 255, 100, 0, 37, 0, 1, 67, 114, 101, 97, 116, 101, 100, 32,
    98, 121, 32, 79, 112, 101, 110, 74, 80, 69, 71, 32, 118, 101, 114, 115, 105, 111, 110, 32, 50,
    46, 53, 46, 51, 255, 144, 0, 10, 0, 0, 0, 0, 0, 26, 0, 1, 255, 147, 223, 128, 64, 7, 197, 58,
    164, 195, 190, 216, 55, 128, 255, 217,
];
// Pillow 11.3.0 / libtiff 4.7.0 Group 4 strip, set bits encode black.
const STRIP: &[u8] = &[35, 162, 58, 35, 160, 149, 36, 146, 73, 64, 4, 0, 64];
const LONG: &[u8] = &[38, 160, 101, 13, 192, 4, 0, 64];

fn image(w: i32, h: i32, bits: i32) -> Dictionary<'static> {
    let mut d = Dictionary::from_iter([
        ("Subtype", Object::name("Image")),
        ("Width", w.into()),
        ("Height", h.into()),
    ]);
    if bits != 0 {
        d.set("BitsPerComponent", bits);
        d.set("ColorSpace", Object::name("DeviceGray"));
    }
    d
}

fn render(d: Dictionary<'static>, data: &[u8]) -> Result<Pixmap> {
    let (mut doc, _, res) = fixture(b"1 0 0 rg 100 0 0 100 0 0 cm /I Do");
    let id = doc.add_object(Stream::new(d, data.to_vec()));
    doc.get_dictionary_mut(res)?
        .set("XObject", Dictionary::from_iter([("I", Object::from(id))]));
    serialized(&doc)
}

fn serialized(doc: &Document<'_>) -> Result<Pixmap> {
    let pdf = doc.save_modern();
    render_page(&Document::load(&pdf)?, 1, 1.)
}

fn gray(v: u8) -> [u8; 4] {
    [v, v, v, 255]
}

#[test]
fn jpx_inference_and_reversible_odd_size() {
    for (data, bits, inverted) in [(JP2, 0, true), (J2K, 8, false), (J2K, 8, true)] {
        let mut d = image(5, 3, bits);
        if inverted {
            // PDF ignores Decode for non-stencil JPX images.
            d.set("Decode", array(&[1, 0]));
        }
        d.set(
            "Filter",
            Object::Array(vec![Object::name("FlateDecode"), Object::name("JPXDecode")]),
        );
        let pix = render(d, &pdfc_flate::zlib_compress(data, 6)).unwrap();
        for i in 0..15 {
            assert_eq!(
                pix.pixel(10 + i % 5 * 20, 16 + i / 5 * 33),
                Some(gray((17 * i) as u8))
            );
        }
    }
}

#[test]
fn jpx_conflicts_truncation_and_nonterminal_filters() {
    let mut d = image(5, 3, 0);
    d.set("Filter", Object::name("JPXDecode"));
    assert!(render(d.clone(), J2K).is_err());
    assert!(render(d.clone(), &JP2[..JP2.len() - 1]).is_err());
    for (key, value) in [
        ("Width", 4.into()),
        ("BitsPerComponent", 4.into()),
        ("ColorSpace", Object::name("DeviceRGB")),
        ("SMaskInData", 1.into()),
    ] {
        let mut bad = d.clone();
        bad.set(key, value);
        assert!(render(bad, JP2).is_err(), "{key}");
    }
    d.set(
        "Filter",
        Object::Array(vec![Object::name("JPXDecode"), Object::name("FlateDecode")]),
    );
    assert!(render(d, JP2).is_err());
}

fn fax(w: i32, h: i32) -> Dictionary<'static> {
    let mut d = image(w, h, 1);
    d.set("Filter", Object::name("CCITTFaxDecode"));
    d.set(
        "DecodeParms",
        Dictionary::from_iter([
            ("K", Object::from(-1)),
            ("Columns", w.into()),
            ("Rows", h.into()),
        ]),
    );
    d
}

#[test]
fn group_four_padded_rows_and_long_makeup() {
    let mut d = fax(9, 2);
    let params = d.remove(b"DecodeParms").unwrap();
    d.set(
        "Filter",
        Object::Array(vec![Object::name("Fl"), Object::name("CCF")]),
    );
    d.set("DecodeParms", Object::Array(vec![Object::Null, params]));
    let pix = render(d, &pdfc_flate::zlib_compress(STRIP, 6)).unwrap();
    for i in 0..18 {
        assert_eq!(
            pix.pixel(5 + i % 9 * 11, 25 + i / 9 * 50),
            Some(gray(if i % 2 == 0 { 255 } else { 0 }))
        );
    }
    let mut d = fax(1728, 1);
    d.set(
        "DecodeParms",
        Dictionary::from_iter([("K", Object::from(-1))]),
    );
    assert_eq!(render(d, LONG).unwrap().pixel(50, 50), Some(gray(0)));
}

#[test]
fn inline_group_three_and_inverted_stencil() {
    // T.4 white run of 4 (1011), black run of 4 (011).
    let (doc,_,_)=fixture(b"100 0 0 100 0 0 cm BI /W 8 /H 1 /CS /G /BPC 1 /F /CCF /DP << /Columns 8 /Rows 1 /EndOfBlock false /BlackIs1 true >> ID \xb6 EI");
    let pix = serialized(&doc).unwrap();
    assert_eq!(pix.pixel(20, 50), Some(gray(0)));
    assert_eq!(pix.pixel(80, 50), Some(gray(255)));
    let mut d = fax(9, 2);
    d.remove(b"ColorSpace");
    d.remove(b"BitsPerComponent");
    d.set("ImageMask", true);
    d.set("Decode", array(&[1, 0]));
    let pix = render(d, STRIP).unwrap();
    assert_eq!(pix.pixel(5, 25), Some([255, 0, 0, 255]));
    assert_eq!(pix.pixel(16, 25), Some(gray(255)));
}

#[test]
fn fax_rejects_wrong_dimensions_and_bad_parameters() {
    for (key, value) in [
        ("Columns", Object::from(10)),
        ("BlackIs1", 1.into()),
        ("DamagedRowsBeforeError", (-1).into()),
        ("Columns", (-1).into()),
    ] {
        let mut d = fax(9, 2);
        d.get_mut(b"DecodeParms")
            .unwrap()
            .as_dict_mut()
            .unwrap()
            .set(key, value);
        assert!(render(d, STRIP).is_err(), "{key}");
    }
    assert!(render(fax(9, 2), &STRIP[..4]).is_err());
}

fn segment(buf: &mut Vec<u8>, number: u32, kind: u8, payload: &[u8]) {
    buf.extend(number.to_be_bytes());
    buf.extend([kind, 0, 1]);
    buf.extend((payload.len() as u32).to_be_bytes());
    buf.extend(payload);
}

#[test]
fn jbig2_overlapping_regions_and_decode() {
    let mut data = Vec::new();
    let mut page = [0; 19];
    page[3] = 12;
    page[7] = 1;
    page[16] = 64;
    segment(&mut data, 1, 48, &page);
    // Black 8-pixel horizontal pair, then overwrite the last four with white.
    for (number, x, op, bits) in [(2, 0, 0, &[0x26, 0xa2, 0x80][..]), (3, 4, 4, &[0x80][..])] {
        let mut payload = vec![0; 18];
        payload[3] = 8;
        payload[7] = 1;
        payload[11] = x;
        payload[16] = op;
        payload[17] = 1;
        payload.extend(bits);
        segment(&mut data, number, 38, &payload);
    }
    segment(&mut data, 4, 49, &[]);
    let mut d = image(12, 1, 1);
    d.set("Filter", Object::name("JBIG2Decode"));
    let pix = render(d.clone(), &data).unwrap();
    assert_eq!(pix.pixel(10, 50), Some(gray(0)));
    assert_eq!(pix.pixel(40, 50), Some(gray(255)));
    d.set("Decode", array(&[1, 0]));
    assert_eq!(
        render(d.clone(), &data).unwrap().pixel(10, 50),
        Some(gray(255))
    );
    assert!(render(d.clone(), &data[..45]).is_err());
    d.set(
        "DecodeParms",
        Dictionary::from_iter([("JBIG2Globals", Object::from((99, 0)))]),
    );
    assert!(render(d, &data).is_err());
}

const PALETTE: [u8; 12] = [255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0];

fn indexed(lookup: Object<'static>) -> Object<'static> {
    Object::Array(vec![
        Object::name("Indexed"),
        Object::name("DeviceRGB"),
        3.into(),
        lookup,
    ])
}

#[test]
fn named_palette_stream_and_soft_mask() {
    let (mut doc, _, res) = fixture(b"100 0 0 100 0 0 cm /I Do");
    let lookup = doc.add_object(Stream::new(
        Dictionary::from_iter([("Filter", Object::name("FlateDecode"))]),
        pdfc_flate::zlib_compress(&PALETTE, 6),
    ));
    let mut mask = image(2, 1, 8);
    mask.set("Decode", array(&[1, 0]));
    let alpha = doc.add_object(Stream::new(mask, vec![0, 255]));
    let mut d = image(2, 1, 2);
    d.set("ColorSpace", Object::name("Table"));
    d.set("SMask", alpha);
    let id = doc.add_object(Stream::new(d, vec![0b10_01_00_00]));
    let resources = doc.get_dictionary_mut(res).unwrap();
    resources.set("XObject", Dictionary::from_iter([("I", Object::from(id))]));
    resources.set(
        "ColorSpace",
        Dictionary::from_iter([("Table", indexed(lookup.into()))]),
    );
    let pix = serialized(&doc).unwrap();
    assert_eq!(pix.pixel(25, 50), Some([0, 0, 255, 255]));
    assert_eq!(pix.pixel(75, 50), Some(gray(255)));
}

#[test]
fn eight_filters_allowed_ninth_rejected() {
    let mut d = fax(9, 2);
    let mut data = STRIP.to_vec();
    let mut filters = vec![Object::name("CCF")];
    let mut params = vec![d.remove(b"DecodeParms").unwrap()];
    for _ in 0..8 {
        filters.insert(0, Object::name("Fl"));
        params.insert(0, Object::Null);
        data = pdfc_flate::zlib_compress(&data, 6);
        if filters.len() >= 8 {
            d.set("Filter", Object::Array(filters.clone()));
            d.set("DecodeParms", Object::Array(params.clone()));
            let result = render(d.clone(), &data);
            if filters.len() == 8 {
                assert_eq!(result.unwrap().pixel(5, 25), Some(gray(255)));
            } else {
                assert!(matches!(result, Err(Error::Unsupported(_))));
            }
        }
    }
}

#[test]
fn icc_and_extended_spaces_with_terminal_codecs() {
    let v4 = include_bytes!("../../pdfc-color/tests/data/v4.icc");
    let gray_icc = include_bytes!("../../pdfc-color/tests/data/gray_v2.icc");
    let rgb_jpeg = pdfc_jpeg::encode(
        &[64, 128, 191, 64, 128, 191, 64, 128, 191, 64, 128, 191],
        2,
        2,
        pdfc_jpeg::PixelFormat::Rgb8,
        &pdfc_jpeg::EncodeOptions::default(),
    )
    .unwrap();
    let gray_jpeg = pdfc_jpeg::encode(
        &[128, 128, 128, 128],
        2,
        2,
        pdfc_jpeg::PixelFormat::Gray8,
        &pdfc_jpeg::EncodeOptions::default(),
    )
    .unwrap();

    // 1. 3-channel ICC with matching 3-channel JPEG and JP2 succeeds.
    {
        let (mut doc, _, res) = fixture(b"100 0 0 100 0 0 cm /I Do");
        let prof = doc.add_object(Stream::new(
            Dictionary::from_iter([("N", Object::from(3))]),
            v4.to_vec(),
        ));
        let mut d = image(2, 2, 8);
        d.set(
            "ColorSpace",
            Object::Array(vec![Object::name("ICCBased"), prof.into()]),
        );
        d.set("Filter", Object::name("DCTDecode"));
        let id = doc.add_object(Stream::new(d, rgb_jpeg.clone()));
        doc.get_dictionary_mut(res)
            .unwrap()
            .set("XObject", Dictionary::from_iter([("I", Object::from(id))]));
        let pix = serialized(&doc).unwrap();
        let expected =
            pdfc_color::IccTransform::parse(v4, pdfc_color::RenderingIntent::RelativeColorimetric)
                .unwrap()
                .to_srgb(&[64. / 255., 128. / 255., 191. / 255.])
                .unwrap();
        let px = pix.pixel(50, 50).unwrap();
        assert!(
            px[..3]
                .iter()
                .zip(expected)
                .all(|(&a, b)| a.abs_diff(b) <= 4),
            "{px:?} vs {expected:?}"
        );
    }

    // 2. 1-channel ICC with matching Gray JPEG, Gray JP2, and CCITT Group 4 succeeds.
    for (filter, data, w, h, bits, parms) in [
        ("DCTDecode", gray_jpeg.as_slice(), 2, 2, 8, None),
        ("JPXDecode", JP2, 5, 3, 8, None),
        (
            "CCITTFaxDecode",
            STRIP,
            9,
            2,
            1,
            Some(Dictionary::from_iter([
                ("K", Object::from(-1)),
                ("Columns", 9.into()),
                ("Rows", 2.into()),
            ])),
        ),
    ] {
        let (mut doc, _, res) = fixture(b"100 0 0 100 0 0 cm /I Do");
        let prof = doc.add_object(Stream::new(
            Dictionary::from_iter([("N", Object::from(1))]),
            gray_icc.to_vec(),
        ));
        let mut d = image(w, h, bits);
        d.set(
            "ColorSpace",
            Object::Array(vec![Object::name("ICCBased"), prof.into()]),
        );
        d.set("Filter", Object::name(filter));
        if let Some(p) = parms {
            d.set("DecodeParms", p);
        }
        let id = doc.add_object(Stream::new(d, data.to_vec()));
        doc.get_dictionary_mut(res)
            .unwrap()
            .set("XObject", Dictionary::from_iter([("I", Object::from(id))]));
        serialized(&doc).unwrap();
    }

    // 3. Separation (1-ch) with CCITT Group 4 and Lab (3-ch) with RGB JP2 succeed.
    {
        let (mut doc, _, res) = fixture(b"100 0 0 100 0 0 cm /I Do");
        let tint = Dictionary::from_iter([
            ("FunctionType", Object::from(2)),
            ("Domain", array(&[0, 1])),
            ("C0", array(&[1, 1, 1])),
            ("C1", array(&[1, 0, 0])),
            ("N", 1.into()),
        ]);
        let sep = Object::Array(vec![
            Object::name("Separation"),
            Object::name("SpotRed"),
            Object::name("DeviceRGB"),
            tint.into(),
        ]);
        let mut d = fax(9, 2);
        d.set("ColorSpace", sep);
        let id = doc.add_object(Stream::new(d, STRIP.to_vec()));
        doc.get_dictionary_mut(res)
            .unwrap()
            .set("XObject", Dictionary::from_iter([("I", Object::from(id))]));
        let pix = serialized(&doc).unwrap();
        // STRIP pixel 0 is white (sample 1 -> tint 1 -> SpotRed [255, 0, 0]), pixel 1 is black (sample 0 -> tint 0 -> white).
        assert_eq!(pix.pixel(5, 25), Some([255, 0, 0, 255]));
        assert_eq!(pix.pixel(16, 25), Some([255, 255, 255, 255]));
    }
    {
        let color_jp2 = include_bytes!("../../pdfc-jpx/tests/color.jp2");
        let (mut doc, _, res) = fixture(b"100 0 0 100 0 0 cm /I Do");
        let lab = Object::Array(vec![
            Object::name("Lab"),
            Dictionary::from_iter([(
                "WhitePoint",
                Object::Array(vec![0.96422.into(), 1.0.into(), 0.82521.into()]),
            )])
            .into(),
        ]);
        let mut d = image(73, 39, 8);
        d.set("ColorSpace", lab);
        d.set("Filter", Object::name("JPXDecode"));
        let id = doc.add_object(Stream::new(d, color_jp2.to_vec()));
        doc.get_dictionary_mut(res)
            .unwrap()
            .set("XObject", Dictionary::from_iter([("I", Object::from(id))]));
        serialized(&doc).unwrap();
    }

    // 4. Component-count mismatches with ICC terminal codecs fail.
    for (n, prof_bytes, filter, data, w, h, bits) in [
        (3, v4.as_slice(), "CCITTFaxDecode", STRIP, 9, 2, 1),
        (3, v4.as_slice(), "JBIG2Decode", &[0u8][..], 1, 1, 1),
        (3, v4.as_slice(), "DCTDecode", gray_jpeg.as_slice(), 2, 2, 8),
        (3, v4.as_slice(), "JPXDecode", JP2, 5, 3, 8),
        (
            1,
            gray_icc.as_slice(),
            "DCTDecode",
            rgb_jpeg.as_slice(),
            2,
            2,
            8,
        ),
    ] {
        let (mut doc, _, res) = fixture(b"100 0 0 100 0 0 cm /I Do");
        let prof = doc.add_object(Stream::new(
            Dictionary::from_iter([("N", Object::from(n))]),
            prof_bytes.to_vec(),
        ));
        let mut d = image(w, h, bits);
        d.set(
            "ColorSpace",
            Object::Array(vec![Object::name("ICCBased"), prof.into()]),
        );
        d.set("Filter", Object::name(filter));
        let id = doc.add_object(Stream::new(d, data.to_vec()));
        doc.get_dictionary_mut(res)
            .unwrap()
            .set("XObject", Dictionary::from_iter([("I", Object::from(id))]));
        assert!(serialized(&doc).is_err(), "{n} {filter}");
    }
}

#[test]
fn fax_end_marker_overrides_rows_only_when_enabled() {
    let mut d = fax(8, 1);
    let data = [0x80, 0x08, 0x00, 0x80];
    d.set(
        "DecodeParms",
        Dictionary::from_iter([
            ("K", Object::from(-1)),
            ("Columns", 8.into()),
            ("Rows", 2.into()),
        ]),
    );
    assert_eq!(
        render(d.clone(), &data).unwrap().pixel(50, 50),
        Some(gray(255))
    );
    assert!(render(d.clone(), &data[..1]).is_err());
    d.get_mut(b"DecodeParms")
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("EndOfBlock", false);
    assert!(render(d, &data).is_err());
}

#[test]
fn fax_aligned_makeup_after_padding_is_not_an_eol() {
    let mut d = image(1792, 2, 1);
    d.set("Filter", Object::name("CCITTFaxDecode"));
    d.set(
        "DecodeParms",
        Dictionary::from_iter([
            ("Columns", Object::from(1792)),
            ("Rows", 2.into()),
            ("EncodedByteAlign", true.into()),
            ("EndOfBlock", false.into()),
        ]),
    );
    let pix = render(d, &[1, 6, 0xa0, 1, 6, 0xa0]).unwrap();
    assert_eq!(pix.pixel(50, 75), Some(gray(255)));
}

#[test]
fn compressed_jbig2_segments_can_exceed_the_packed_plane() {
    let mut data = Vec::new();
    let mut page = [0; 19];
    page[3] = 8;
    page[7] = 1;
    segment(&mut data, 0, 48, &page);
    let mut region = [0; 19];
    region[3] = 8;
    region[7] = 1;
    region[17] = 1;
    region[18] = 0x80;
    for i in 1..=100 {
        segment(&mut data, i, 38, &region);
    }
    let mut d = image(8, 1, 1);
    d.set(
        "Filter",
        Object::Array(vec![
            Object::name("FlateDecode"),
            Object::name("JBIG2Decode"),
        ]),
    );
    let compressed = pdfc_flate::zlib_compress(&data, 6);
    assert!(data.len() > 2 * compressed.len() + 1024);
    assert_eq!(
        render(d, &compressed).unwrap().pixel(50, 50),
        Some(gray(255))
    );
}

#[test]
fn repeated_prefixed_jpegs_leave_room_for_a_final_image() {
    let (mut doc, _, res) = fixture(b"100 0 0 100 0 0 cm /J Do /J Do /I Do");
    let mut d = image(2048, 2048, 8);
    d.set("ColorSpace", Object::name("DeviceRGB"));
    d.set(
        "Filter",
        Object::Array(vec![Object::name("FlateDecode"), Object::name("DCTDecode")]),
    );
    let jpeg = pdfc_jpeg::encode(
        &vec![128; 2048 * 2048 * 3],
        2048,
        2048,
        pdfc_jpeg::PixelFormat::Rgb8,
        &pdfc_jpeg::EncodeOptions::default(),
    )
    .unwrap();
    let large = doc.add_object(Stream::new(d, pdfc_flate::zlib_compress(&jpeg, 6)));
    let small = doc.add_object(Stream::new(image(1, 1, 8), vec![42]));
    doc.get_dictionary_mut(res).unwrap().set(
        "XObject",
        Dictionary::from_iter([("J", Object::from(large)), ("I", small.into())]),
    );
    assert_eq!(serialized(&doc).unwrap().pixel(50, 50), Some(gray(42)));
}

// Direct template 3 symbol dictionary containing two 3x3 glyphs (verified in pdfc-jbig2).
const JBIG2_GLOBAL: &[u8] = &[
    0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 20, 12, 0, 2, 255, 0, 0, 0, 2, 0, 0, 0, 2, 0x66, 0xe8, 0x3e,
    0xd1, 0x3b, 0x1b, 255, 172,
];

fn jbig2_text_stream() -> Vec<u8> {
    let mut p = Vec::new();
    let mut page = [0u8; 19];
    page[3] = 16;
    page[7] = 8;
    segment(&mut p, 1, 48, &page);
    let mut body = vec![0u8; 17];
    body[3] = 16;
    body[7] = 8;
    body.extend(16u16.to_be_bytes());
    body.extend(3u32.to_be_bytes());
    body.extend([0x93, 0x94, 0x7c, 255, 172]);
    // Segment 2, immediate text region (type 6), 1 reference to segment 0, page 1.
    p.extend([0, 0, 0, 2, 6, 34, 0, 1]);
    p.extend((body.len() as u32).to_be_bytes());
    p.extend(body);
    p
}

#[test]
fn jbig2_shared_flate_globals_filter_arrays_and_errors() {
    let text_data = jbig2_text_stream();
    let expected = 0xd8df_abaf_888f_ffff_ffff_ffff_ffff_ffff_u128.to_be_bytes();

    // Two images on one page share a Flate-compressed JBIG2Globals stream:
    // image A uses bare /JBIG2Decode, image B uses [/FlateDecode /JBIG2Decode].
    let (mut doc, page, res) = fixture(b"q 16 0 0 8 0 0 cm /A Do Q q 16 0 0 8 16 0 cm /B Do Q");
    doc.get_dictionary_mut(page)
        .unwrap()
        .set("MediaBox", array(&[0, 0, 32, 8]));
    let globals = doc.add_object(Stream::new(
        Dictionary::from_iter([("Filter", Object::name("FlateDecode"))]),
        pdfc_flate::zlib_compress(JBIG2_GLOBAL, 6),
    ));
    let mut img_a = image(16, 8, 1);
    img_a.set("Filter", Object::name("JBIG2Decode"));
    img_a.set(
        "DecodeParms",
        Dictionary::from_iter([("JBIG2Globals", Object::from(globals))]),
    );
    let mut img_b = image(16, 8, 1);
    img_b.set(
        "Filter",
        Object::Array(vec![
            Object::name("FlateDecode"),
            Object::name("JBIG2Decode"),
        ]),
    );
    img_b.set(
        "DecodeParms",
        Object::Array(vec![
            Object::Null,
            Dictionary::from_iter([("JBIG2Globals", Object::from(globals))]).into(),
        ]),
    );
    let id_a = doc.add_object(Stream::new(img_a, text_data.clone()));
    let id_b = doc.add_object(Stream::new(img_b, pdfc_flate::zlib_compress(&text_data, 6)));
    doc.get_dictionary_mut(res).unwrap().set(
        "XObject",
        Dictionary::from_iter([("A", Object::from(id_a)), ("B", Object::from(id_b))]),
    );
    let pix = serialized(&doc).unwrap();
    for x_off in [0u32, 16u32] {
        for y in 0..8u32 {
            for x in 0..16u32 {
                let bit = (expected[(y * 2 + x / 8) as usize] >> (7 - (x % 8))) & 1;
                let shade = if bit == 1 { 255 } else { 0 };
                assert_eq!(
                    pix.pixel(x_off + x, y),
                    Some(gray(shade)),
                    "{x_off} {x} {y}"
                );
            }
        }
    }

    // Wrong object type (dictionary instead of stream) and recursive image filter in globals fail.
    for bad_global in [
        Object::Dictionary(Dictionary::new()),
        Stream::new(
            Dictionary::from_iter([("Filter", Object::name("JBIG2Decode"))]),
            JBIG2_GLOBAL.to_vec(),
        )
        .into(),
        Stream::new(
            Dictionary::from_iter([("Filter", Object::name("DCTDecode"))]),
            JBIG2_GLOBAL.to_vec(),
        )
        .into(),
    ] {
        let (mut doc, _, res) = fixture(b"16 0 0 8 0 0 cm /I Do");
        let gid = doc.add_object(bad_global);
        let mut d = image(16, 8, 1);
        d.set("Filter", Object::name("JBIG2Decode"));
        d.set(
            "DecodeParms",
            Dictionary::from_iter([("JBIG2Globals", Object::from(gid))]),
        );
        let id = doc.add_object(Stream::new(d, text_data.clone()));
        doc.get_dictionary_mut(res)
            .unwrap()
            .set("XObject", Dictionary::from_iter([("I", Object::from(id))]));
        assert!(serialized(&doc).is_err());
    }

    // Aggregate exhaustion: repeated valid Flate+ASCIIHex globals succeed individually
    // but exhaust the 128 MiB page image budget across calls.
    let mut padded_hex = vec![b' '; 16 << 20];
    for &b in JBIG2_GLOBAL {
        padded_hex.extend_from_slice(format!("{b:02x}").as_bytes());
    }
    padded_hex.push(b'>');
    let (mut doc, _, res) = fixture(&b"16 0 0 8 0 0 cm /I Do ".repeat(10));
    let gid = doc.add_object(Stream::new(
        Dictionary::from_iter([(
            "Filter",
            Object::Array(vec![
                Object::name("FlateDecode"),
                Object::name("ASCIIHexDecode"),
            ]),
        )]),
        pdfc_flate::zlib_compress(&padded_hex, 1),
    ));
    let mut d = image(16, 8, 1);
    d.set("Filter", Object::name("JBIG2Decode"));
    d.set(
        "DecodeParms",
        Dictionary::from_iter([("JBIG2Globals", Object::from(gid))]),
    );
    let id = doc.add_object(Stream::new(d, text_data));
    doc.get_dictionary_mut(res)
        .unwrap()
        .set("XObject", Dictionary::from_iter([("I", Object::from(id))]));
    assert!(matches!(serialized(&doc), Err(Error::Limit(_))));
}

fn pack_bits(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, b) in s.bytes().filter(|&b| b != b' ').enumerate() {
        if i % 8 == 0 {
            out.push(0);
        }
        out[i / 8] |= (b - b'0') << (7 - i % 8);
    }
    out
}

#[test]
fn ccitt_damaged_rows_before_error_recovery_and_strict_group4() {
    // Group 3 (K=0, EndOfLine=true, EndOfBlock=false, BlackIs1=true), width 8, 3 rows:
    // Row 0: 4 white (1011) + 4 black (011) => 0x0f (left 4 white=0, right 4 black=1 -> with BlackIs1=true: 0=black, 1=white in DeviceGray)
    // Row 1: corrupted bits before next EOL -> repaired by repeating row 0
    // Row 2: 8 black (00110101 + 000101) -> 0 white + 8 black => 0xff
    let eol = "000000000001";
    let g3_one_bad = pack_bits(&format!(
        "{eol} 1011 011 {eol} 1111111 {eol} 00110101 000101 {eol}"
    ));
    let mut d = image(8, 3, 1);
    d.set("Filter", Object::name("CCITTFaxDecode"));
    let base_parms = |damaged: i32| {
        Dictionary::from_iter([
            ("K", Object::from(0)),
            ("Columns", 8.into()),
            ("Rows", 3.into()),
            ("EndOfLine", true.into()),
            ("EndOfBlock", false.into()),
            ("BlackIs1", true.into()),
            ("DamagedRowsBeforeError", damaged.into()),
        ])
    };
    // Strict (0) rejects the damaged row.
    d.set("DecodeParms", base_parms(0));
    assert!(render(d.clone(), &g3_one_bad).is_err());

    // Allowance 1 repairs row 1 by repeating row 0.
    d.set("DecodeParms", base_parms(1));
    let pix = render(d.clone(), &g3_one_bad).unwrap();
    // Row 0 & Row 1: left half 0 (black), right half 255 (white).
    // Row 2: all 255 (white, since BlackIs1=true maps black fax bits to sample 1 = white).
    assert_eq!(pix.pixel(25, 16), Some(gray(0)));
    assert_eq!(pix.pixel(75, 16), Some(gray(255)));
    assert_eq!(pix.pixel(25, 50), Some(gray(0)));
    assert_eq!(pix.pixel(75, 50), Some(gray(255)));
    assert_eq!(pix.pixel(25, 83), Some(gray(255)));
    assert_eq!(pix.pixel(75, 83), Some(gray(255)));

    // Two damaged rows fail with allowance 1 and succeed with allowance 2.
    let g3_two_bad = pack_bits(&format!("{eol} 1011 011 {eol} 1111111 {eol} 1111111 {eol}"));
    d.set("DecodeParms", base_parms(1));
    assert!(render(d.clone(), &g3_two_bad).is_err());
    d.set("DecodeParms", base_parms(2));
    let pix2 = render(d, &g3_two_bad).unwrap();
    // Consecutive second damaged row resets to white (sample 0 under BlackIs1=true).
    assert_eq!(pix2.pixel(75, 50), Some(gray(255)));
    assert_eq!(pix2.pixel(75, 83), Some(gray(0)));

    // Group 4 remains strict even with nonzero DamagedRowsBeforeError.
    let mut g4 = fax(9, 2);
    g4.get_mut(b"DecodeParms")
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("DamagedRowsBeforeError", 5);
    assert!(render(g4, &STRIP[..4]).is_err());
}

#[test]
fn jpx_rgb_inferred_jp2_and_explicit_j2k() {
    // 1. Lossless RGB JP2 (73x39, 3 components) with inferred color space (no /ColorSpace).
    let color_jp2 = include_bytes!("../../pdfc-jpx/tests/color.jp2");
    let (mut doc, page, res) = fixture(b"73 0 0 39 0 0 cm /I Do");
    doc.get_dictionary_mut(page)
        .unwrap()
        .set("MediaBox", array(&[0, 0, 73, 39]));
    let mut d = image(73, 39, 0);
    d.set("Filter", Object::name("JPXDecode"));
    let id = doc.add_object(Stream::new(d.clone(), color_jp2.to_vec()));
    doc.get_dictionary_mut(res)
        .unwrap()
        .set("XObject", Dictionary::from_iter([("I", Object::from(id))]));
    let pix = serialized(&doc).unwrap();
    for y in [0u32, 10, 20, 38] {
        for x in [0u32, 12, 40, 72] {
            let expected = if x < 24 && y < 17 {
                [128, 128, 128, 255]
            } else {
                let ch = |c: u32| (x * 31 + y * 43 + c * 79 + x * y * (c + 1)) as u8;
                [ch(0), ch(1), ch(2), 255]
            };
            assert_eq!(pix.pixel(x, y), Some(expected), "color.jp2 at ({x},{y})");
        }
    }

    // Mismatched explicit /ColorSpace /DeviceGray on RGB JP2 must fail.
    let mut bad_gray = d;
    bad_gray.set("ColorSpace", Object::name("DeviceGray"));
    assert!(render(bad_gray, color_jp2).is_err());

    // 2. Irreversible 9/7 ICT RGB JP2 checked against OpenJPEG reference within <= 2 levels.
    let ict_jp2 = include_bytes!("../../pdfc-jpx/tests/ict.jp2");
    let ict_ref = include_bytes!("../../pdfc-jpx/tests/ict.pixels");
    let info = pdfc_jpx::inspect(ict_jp2).unwrap();
    let (mut doc, page, res) =
        fixture(format!("{} 0 0 {} 0 0 cm /I Do", info.width, info.height).as_bytes());
    doc.get_dictionary_mut(page).unwrap().set(
        "MediaBox",
        array(&[0, 0, info.width as i32, info.height as i32]),
    );
    let mut d = image(info.width as i32, info.height as i32, 0);
    d.set("Filter", Object::name("JPXDecode"));
    let id = doc.add_object(Stream::new(d, ict_jp2.to_vec()));
    doc.get_dictionary_mut(res)
        .unwrap()
        .set("XObject", Dictionary::from_iter([("I", Object::from(id))]));
    let pix = serialized(&doc).unwrap();
    for (i, expected) in ict_ref.as_chunks::<3>().0.iter().enumerate() {
        let x = (i as u32) % info.width;
        let y = (i as u32) / info.width;
        let actual = pix.pixel(x, y).unwrap();
        assert_eq!(actual[3], 255);
        for c in 0..3 {
            assert!(
                actual[c].abs_diff(expected[c]) <= 2,
                "ict.jp2 at ({x},{y}) ch {c}: {} vs {}",
                actual[c],
                expected[c]
            );
        }
    }

    // 3. Raw 3-component J2K (37x19) requires explicit /ColorSpace /DeviceRGB.
    let plain_j2k = include_bytes!("../../pdfc-jpx/tests/plain.j2k");
    let mut no_cs = image(37, 19, 0);
    no_cs.set("Filter", Object::name("JPXDecode"));
    assert!(render(no_cs.clone(), plain_j2k).is_err());

    let mut wrong_cs = no_cs.clone();
    wrong_cs.set("ColorSpace", Object::name("DeviceGray"));
    assert!(render(wrong_cs, plain_j2k).is_err());

    let (mut doc, page, res) = fixture(b"37 0 0 19 0 0 cm /I Do");
    doc.get_dictionary_mut(page)
        .unwrap()
        .set("MediaBox", array(&[0, 0, 37, 19]));
    let mut rgb_j2k = no_cs;
    rgb_j2k.set("ColorSpace", Object::name("DeviceRGB"));
    let id = doc.add_object(Stream::new(rgb_j2k, plain_j2k.to_vec()));
    doc.get_dictionary_mut(res)
        .unwrap()
        .set("XObject", Dictionary::from_iter([("I", Object::from(id))]));
    let pix = serialized(&doc).unwrap();
    for y in [0u32, 9, 18] {
        for x in [0u32, 10, 30, 36] {
            let expected = if x < 24 && y < 17 {
                [128, 128, 128, 255]
            } else {
                let ch = |c: u32| (x * 31 + y * 43 + c * 79 + x * y * (c + 1)) as u8;
                [ch(0), ch(1), ch(2), 255]
            };
            assert_eq!(pix.pixel(x, y), Some(expected), "plain.j2k at ({x},{y})");
        }
    }
}
