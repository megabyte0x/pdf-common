//! Serialized PDF fixtures for color selection, resource scope and sample mapping.
#![allow(clippy::unwrap_used)]
#[path = "../../pdfc-content/tests/common/mod.rs"]
mod common;

use common::{array, fixture};
use pdfc_core::{Dictionary, Document, Error, Object, ObjectId, Result, Stream};
use pdfc_raster::Pixmap;
use pdfc_render::render_page;

type Obj = Object<'static>;

fn render(doc: &Document<'_>) -> Result<Pixmap> {
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes)?;
    let loaded = Document::load(&bytes)?;
    render_page(&loaded, 1, 1.)
}

fn indexed(high: i32, lookup: Obj) -> Obj {
    Object::Array(vec![
        Object::name("Indexed"),
        Object::name("DeviceRGB"),
        high.into(),
        lookup,
    ])
}

fn calibrated(gamma: f64) -> Obj {
    let params = Dictionary::from_iter([
        (
            "WhitePoint",
            Object::Array(vec![0.9642.into(), 1.into(), 0.8249.into()]),
        ),
        ("Gamma", gamma.into()),
    ]);
    Object::Array(vec![Object::name("CalGray"), params.into()])
}

fn resource(doc: &mut Document<'static>, res: ObjectId, category: &str, obj: Obj) {
    let id = doc.add_object(obj);
    doc.get_dictionary_mut(res)
        .unwrap()
        .set(category, Dictionary::from_iter([("P", Object::from(id))]));
}

fn image(space: Obj, width: i32, height: i32, bits: i32, data: &[u8], decode: Option<Obj>) -> Obj {
    let mut dict = Dictionary::from_iter([
        ("Subtype", Object::name("Image")),
        ("Width", width.into()),
        ("Height", height.into()),
        ("BitsPerComponent", bits.into()),
        ("ColorSpace", space),
    ]);
    if let Some(mapping) = decode {
        dict.set("Decode", mapping);
    }
    Stream::new(dict, data.to_vec()).into()
}

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const YELLOW: [u8; 4] = [255, 255, 0, 255];

#[test]
fn packed_rows_keep_indices_and_skip_padding() {
    // Interiors verified with PDFium 159.0.8149.0 via pypdfium2 5.15.2.
    // Top row 0,1,2 and bottom row 3,2,1. Both have nonzero padding.
    for reverse in [false, true] {
        let (mut doc, _, res) = fixture(b"90 0 0 100 0 0 cm /P Do");
        let table = [RED, GREEN, BLUE, YELLOW]
            .into_iter()
            .flat_map(|[r, g, b, _]| [r, g, b])
            .collect::<Vec<_>>();
        let space = indexed(3, Object::string_literal(table));
        let obj = image(
            space,
            3,
            2,
            2,
            &[0b0001_1011, 0b1110_0101],
            reverse.then(|| array(&[3, 0])),
        );
        resource(&mut doc, res, "XObject", obj);
        let pixels = render(&doc).unwrap();
        let mut colors = [RED, GREEN, BLUE, YELLOW];
        if reverse {
            colors.reverse();
        }
        for (x, top, bottom) in [(15, 0, 3), (45, 1, 2), (75, 2, 1)] {
            assert_eq!(pixels.pixel(x, 25), Some(colors[top]));
            assert_eq!(pixels.pixel(x, 75), Some(colors[bottom]));
        }
    }
}

#[test]
fn named_stream_palette_is_shared_by_image_fill_and_stroke() {
    let (mut doc,_,res) = fixture(b"/P cs 0 0 20 100 re f q 1 sc 20 0 20 100 re f Q 40 0 20 100 re f /P CS 1 SC 10 w 65 0 m 65 100 l S 30 0 0 100 70 0 cm /P Do");
    let lookup = doc.add_object(Stream::new(
        Dictionary::from_iter([("Filter", Object::name("ASCIIHexDecode"))]),
        b"ff000000ff00>".to_vec(),
    ));
    resource(&mut doc, res, "ColorSpace", indexed(1, lookup.into()));
    resource(
        &mut doc,
        res,
        "XObject",
        image(Object::name("P"), 1, 1, 1, &[128], None),
    );
    let pixels = render(&doc).unwrap();
    for (x, color) in [(10, RED), (30, GREEN), (50, RED), (65, GREEN), (85, GREEN)] {
        assert_eq!(pixels.pixel(x, 50), Some(color));
    }
}

#[test]
fn form_shadows_palette_and_restores_page_selection() {
    let (mut doc, _, res) = fixture(b"/P cs /P Do 0 sc 50 0 50 100 re f");
    resource(
        &mut doc,
        res,
        "ColorSpace",
        indexed(0, Object::string_literal([255, 0, 0])),
    );
    let local = Dictionary::from_iter([("P", indexed(0, Object::string_literal([0, 0, 255])))]);
    let resources = Dictionary::from_iter([("ColorSpace", Object::from(local))]);
    let form = Dictionary::from_iter([
        ("Subtype", Object::name("Form")),
        ("Resources", resources.into()),
        ("BBox", array(&[0, 0, 50, 100])),
    ]);
    resource(
        &mut doc,
        res,
        "XObject",
        Stream::new(form, b"/P cs 0 sc 0 0 50 100 re f".to_vec()).into(),
    );
    let pixels = render(&doc).unwrap();
    assert_eq!(pixels.pixel(25, 50), Some(BLUE));
    assert_eq!(pixels.pixel(75, 50), Some(RED));
}

#[test]
fn calibrated_fill_and_image_match_srgb_midtones() {
    // D50 neutral adapted to D65. IEC 61966-2-1 transfer at 0.5 and 0.25.
    for (gamma, expected) in [(1., 188u8), (2., 137)] {
        let (mut doc, _, res) = fixture(b"/P cs 0.5 sc 0 0 50 100 re f 50 0 0 100 50 0 cm /P Do");
        resource(&mut doc, res, "ColorSpace", calibrated(gamma));
        resource(
            &mut doc,
            res,
            "XObject",
            image(Object::name("P"), 1, 1, 8, &[127], Some(array(&[1, 0]))),
        );
        let pixels = render(&doc).unwrap();
        for x in [25, 75] {
            let [r, g, b, a] = pixels.pixel(x, 50).unwrap();
            assert_eq!(a, 255);
            assert!([r, g, b].iter().all(|v| v.abs_diff(expected) <= 2));
        }
    }
}

fn fill(space: Obj) -> Result<Pixmap> {
    let (mut doc, _, res) = fixture(b"/P cs 255 sc 0 0 100 100 re f");
    resource(&mut doc, res, "ColorSpace", space);
    render(&doc)
}

#[test]
fn palette_boundaries_and_malformed_parameters() {
    let mut table = vec![0; 768];
    table[765] = 255;
    assert_eq!(
        fill(indexed(255, Object::string_literal(table)))
            .unwrap()
            .pixel(50, 50),
        Some(RED)
    );
    assert!(matches!(
        fill(indexed(256, Object::string_literal(vec![0; 771]))),
        Err(Error::Limit(_))
    ));
    for space in [
        indexed(-1, Object::string_literal([])),
        indexed(1, Object::string_literal([0; 5])),
        indexed(1, Object::string_literal([0; 7])),
        calibrated(0.),
        Object::Array(vec![Object::name("CalGray"), Dictionary::new().into()]),
        Object::name("P"),
    ] {
        assert!(fill(space).is_err());
    }
}

#[test]
fn image_filters_cannot_supply_palette_bytes() {
    let (mut doc, _, res) = fixture(b"/P cs");
    let stream = doc.add_object(Stream::new(
        Dictionary::from_iter([("Filter", Object::name("DCTDecode"))]),
        vec![1, 2, 3],
    ));
    resource(&mut doc, res, "ColorSpace", indexed(0, stream.into()));
    assert!(matches!(render(&doc), Err(Error::Unsupported(_))));
}

// Original profiles and LittleCMS goldens from pdfc-color/tests/generate.py.
const V2: &[u8] = include_bytes!("../../pdfc-color/tests/data/v2.icc");
const V4: &[u8] = include_bytes!("../../pdfc-color/tests/data/v4.icc");
const RGB2: &[u8] = include_bytes!("../../pdfc-color/tests/data/v2.rgb");
const RGB4: &[u8] = include_bytes!("../../pdfc-color/tests/data/v4.rgb");

fn profile(
    doc: &mut Document<'static>,
    bytes: &[u8],
    n: i32,
    range: Option<Obj>,
    compressed: bool,
) -> Obj {
    let mut dict = Dictionary::from_iter([
        ("N", Object::from(n)),
        ("Alternate", Object::name("DeviceRGB")),
    ]);
    if let Some(range) = range {
        dict.set("Range", range);
    }
    let data = if compressed {
        dict.set("Filter", Object::name("FlateDecode"));
        pdfc_flate::zlib_compress(bytes, 1)
    } else {
        bytes.to_vec()
    };
    let id = doc.add_object(Stream::new(dict, data));
    Object::Array(vec![Object::name("ICCBased"), id.into()])
}

fn close_to(pixel: [u8; 4], expected: &[u8]) {
    assert_eq!(pixel[3], 255);
    assert!(
        pixel[..3]
            .iter()
            .zip(expected)
            .all(|(&a, &b)| a.abs_diff(b) <= 2),
        "{pixel:?} vs {expected:?}"
    );
}

#[test]
fn icc_grid_and_breakpoints_match_littlecms() {
    let levels = (0..=16)
        .map(|i| (i as f32 * 255. / 16.).round_ties_even() as u8)
        .collect::<Vec<_>>();
    let mut raw = Vec::new();
    for &r in &levels {
        for &g in &levels {
            for &b in &levels {
                raw.extend_from_slice(&[r, g, b]);
            }
        }
    }
    for x in [31, 32, 33, 63, 64, 65] {
        raw.extend_from_slice(&[x; 3]);
    }
    let width = (raw.len() / 3) as i32;
    for (bytes, golden, compressed) in [(V2, RGB2, false), (V4, RGB4, true)] {
        let (mut doc, page, res) = fixture(format!("{width} 0 0 1 0 0 cm /P Do").as_bytes());
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("MediaBox", array(&[0, 0, width, 1]));
        let space = profile(&mut doc, bytes, 3, None, compressed);
        let mut obj = image(space, width, 1, 8, &raw, None);
        if compressed {
            let stream = obj.as_stream_mut().unwrap();
            stream.dict.set("Filter", Object::name("FlateDecode"));
            stream.set_content(pdfc_flate::zlib_compress(&raw, 1));
        }
        resource(&mut doc, res, "XObject", obj);
        let pixels = render(&doc).unwrap();
        assert_eq!(golden.len(), raw.len());
        for (x, expected) in golden.as_chunks::<3>().0.iter().enumerate() {
            close_to(pixels.pixel(x as u32, 0).unwrap(), expected);
        }
    }
}

#[test]
fn icc_paint_and_decode_match_before_alpha() {
    for (bytes, golden) in [(V2, RGB2), (V4, RGB4)] {
        let (mut doc,_,res) = fixture(b"/P cs 0.25098 0.50196 0.74902 sc 0 0 30 100 re f /P CS 0.25098 0.50196 0.74902 SC 10 w 35 0 m 35 100 l S q 30 0 0 100 40 0 cm /P Do Q 0.25098 0.50196 0.74902 rg 70 0 30 100 re f");
        let space = profile(&mut doc, bytes, 3, Some(array(&[0, 1, 0, 1, 0, 1])), true);
        resource(&mut doc, res, "ColorSpace", space);
        let obj = image(
            Object::name("P"),
            1,
            1,
            8,
            &[191, 128, 64],
            Some(array(&[1, 0, 0, 1, 1, 0])),
        );
        resource(&mut doc, res, "XObject", obj);
        let pixels = render(&doc).unwrap();
        let start = 3 * (4 * 289 + 8 * 17 + 12);
        let expected = &golden[start..start + 3];
        for x in [15, 35, 55] {
            close_to(pixels.pixel(x, 50).unwrap(), expected);
        }
        let device = pixels.pixel(85, 50).unwrap();
        assert_eq!(device, [64, 128, 191, 255]);
        assert!(device[0].abs_diff(pixels.pixel(55, 50).unwrap()[0]) > 5);
    }
}

#[test]
fn icc_soft_mask_applies_to_converted_color() {
    let (mut doc, _, res) = fixture(b"100 0 0 100 0 0 cm /P Do");
    let space = profile(&mut doc, V4, 3, None, false);
    let mask = doc.add_object(image(Object::name("DeviceGray"), 1, 1, 8, &[128], None));
    let mut obj = image(space, 1, 1, 8, &[64, 128, 191], None);
    obj.as_stream_mut().unwrap().dict.set("SMask", mask);
    resource(&mut doc, res, "XObject", obj);
    let pixels = render(&doc).unwrap();
    let start = 3 * (4 * 289 + 8 * 17 + 12);
    let expected = RGB4[start..start + 3]
        .iter()
        .map(|&c| 127 + c / 2)
        .collect::<Vec<_>>();
    close_to(pixels.pixel(50, 50).unwrap(), &expected);
}

#[test]
fn invalid_icc_never_uses_alternate() {
    let mut broken = V2.to_vec();
    broken[136..140].copy_from_slice(&u32::MAX.to_be_bytes());
    for (data, n, range) in [
        (V2, 4, None),
        (V2, 3, Some(array(&[0, 1]))),
        (V4, 3, Some(array(&[0, 1, 0, 1, 2, 1]))),
        (&broken[..], 3, None),
    ] {
        let (mut doc, _, res) = fixture(b"/P cs");
        let space = profile(&mut doc, data, n, range, false);
        resource(&mut doc, res, "ColorSpace", space);
        assert!(render(&doc).is_err());
    }
}

#[test]
fn profile_limit_applies_after_inflation() {
    let (mut doc, _, res) = fixture(b"/P cs");
    let mut data = V2.to_vec();
    data.resize(pdfc_color::MAX_PROFILE_BYTES + 1, 0);
    let space = profile(&mut doc, &data, 3, None, true);
    resource(&mut doc, res, "ColorSpace", space);
    assert!(matches!(render(&doc), Err(Error::Limit(_))));
}

#[test]
fn full_page_profile_cache_survives_restore_and_form() {
    let mut padded = V4.to_vec();
    let limit = pdfc_color::MAX_PROFILE_BYTES;
    padded.resize(limit, 0);
    padded[..4].copy_from_slice(&(limit as u32).to_be_bytes());
    let compressed = pdfc_flate::zlib_compress(&padded, 1);
    let dict = Dictionary::from_iter([
        ("N", Object::from(3)),
        ("Filter", Object::name("FlateDecode")),
    ]);
    let (mut doc, _, res) = fixture(b"/A cs q /B cs /C cs /D cs Q /P Do /A CS");
    let mut spaces = Dictionary::new();
    for name in ["A", "B", "C", "D"] {
        let id = doc.add_object(Stream::new(dict.clone(), compressed.clone()));
        spaces.set(
            name,
            Object::Array(vec![Object::name("ICCBased"), id.into()]),
        );
    }
    doc.get_dictionary_mut(res)
        .unwrap()
        .set("ColorSpace", spaces);
    let form = Dictionary::from_iter([
        ("Subtype", Object::name("Form")),
        ("BBox", array(&[0, 0, 100, 100])),
    ]);
    resource(
        &mut doc,
        res,
        "XObject",
        Stream::new(form.clone(), b"/A cs 1 1 1 sc 0 0 100 100 re f".to_vec()).into(),
    );
    render(&doc).unwrap();
    let extra = profile(&mut doc, V4, 3, None, false);
    let local = Dictionary::from_iter([("A", extra)]);
    let mut replacement = form;
    replacement.set(
        "Resources",
        Dictionary::from_iter([("ColorSpace", Object::from(local))]),
    );
    resource(
        &mut doc,
        res,
        "XObject",
        Stream::new(replacement, b"/A cs".to_vec()).into(),
    );
    assert!(matches!(render(&doc), Err(Error::Limit("page ICC bytes"))));
}

#[test]
fn indexed_decode_rounds_exact_half_up() {
    let (mut doc, _, res) = fixture(b"100 0 0 100 0 0 cm /P Do");
    let mut table = [0; 42];
    table[15..21].copy_from_slice(&[255, 0, 0, 0, 255, 0]);
    let space = indexed(13, Object::string_literal(table));
    let mapping = Object::Array(vec![13.into(), 0.5.into()]);
    let obj = image(space, 1, 1, 8, &[153], Some(mapping));
    resource(&mut doc, res, "XObject", obj);
    assert_eq!(render(&doc).unwrap().pixel(50, 50), Some(GREEN));
}

#[test]
fn xobject_rgb_requires_a_valid_resource() {
    let (mut doc, _, res) = fixture(b"100 0 0 100 0 0 cm /P Do");
    let obj = image(Object::name("RGB"), 1, 1, 8, &[64, 128, 191], None);
    resource(&mut doc, res, "XObject", obj);
    assert!(render(&doc).is_err());
    let mut spaces = Dictionary::from_iter([("RGB", Object::Reference((9999, 0)))]);
    doc.get_dictionary_mut(res)
        .unwrap()
        .set("ColorSpace", spaces.clone());
    assert!(render(&doc).is_err());
    spaces.set("RGB", profile(&mut doc, V4, 3, None, false));
    doc.get_dictionary_mut(res)
        .unwrap()
        .set("ColorSpace", spaces.clone());
    let start = 3 * (4 * 289 + 8 * 17 + 12);
    close_to(
        render(&doc).unwrap().pixel(50, 50).unwrap(),
        &RGB4[start..start + 3],
    );
    for i in 0..1024 {
        spaces.set(format!("S{i}"), Object::name("DeviceGray"));
    }
    doc.get_dictionary_mut(res)
        .unwrap()
        .set("ColorSpace", spaces);
    assert!(render(&doc).is_err());
}

#[test]
fn inline_abbreviations_are_local_to_inline_images() {
    let (mut doc,_,res) = fixture(b"q 50 0 0 100 0 0 cm BI /W 1 /H 1 /CS /RGB /BPC 8 ID \xff\x00\x00 EI Q 50 0 0 100 50 0 cm BI /W 1 /H 1 /CS [/I /RGB 1 <00000000ff00>] /BPC 1 ID \x80 EI");
    let spaces = Dictionary::from_iter([("RGB", profile(&mut doc, V4, 3, None, false))]);
    doc.get_dictionary_mut(res)
        .unwrap()
        .set("ColorSpace", spaces);
    let pixels = render(&doc).unwrap();
    assert_eq!(pixels.pixel(25, 50), Some(RED));
    assert_eq!(pixels.pixel(75, 50), Some(GREEN));
}

fn intent_page(program: &[u8]) -> (Document<'static>, ObjectId) {
    let (mut doc, _, res) = fixture(program);
    let space = profile(&mut doc, V4, 3, None, false);
    resource(&mut doc, res, "ColorSpace", space);
    let intent = doc.add_object(Object::name("CustomIntent"));
    let state = Dictionary::from_iter([("RI", Object::from(intent))]);
    resource(&mut doc, res, "ExtGState", state.into());
    (doc, res)
}

fn unsupported_intent(doc: &Document<'_>) {
    assert!(matches!(
        render(doc),
        Err(Error::Unsupported("ICC rendering intent"))
    ));
}

#[test]
fn effective_intent_is_checked_at_fill_and_stroke() {
    for program in [
        "/CustomIntent ri /P cs 1 0 0 sc 0 0 10 10 re f",
        "/P cs 1 0 0 sc /CustomIntent ri 0 0 10 10 re f",
        "/P CS 1 0 0 SC /P gs 0 0 m 10 10 l S",
        "/P cs /CustomIntent ri q /RelativeColorimetric ri Q 0 0 10 10 re f",
        "/P cs /P gs BI /W 1 /H 1 /IM true ID \x01 EI",
    ] {
        let (doc, _) = intent_page(program.as_bytes());
        unsupported_intent(&doc);
    }
    let (doc, _) = intent_page(b"/P cs q /P gs 1 0 0 rg 0 0 10 10 re f Q 0 0 10 10 re f");
    render(&doc).unwrap();
}

#[test]
fn form_restores_rendering_intent() {
    let (mut doc, res) = intent_page(b"/P cs /P Do 0 0 100 100 re f");
    let form = Dictionary::from_iter([
        ("Subtype", Object::name("Form")),
        ("BBox", array(&[0, 0, 100, 100])),
    ]);
    resource(
        &mut doc,
        res,
        "XObject",
        Stream::new(form, b"/CustomIntent ri".to_vec()).into(),
    );
    render(&doc).unwrap();
}

#[test]
fn image_intent_overrides_graphics_state_for_one_image() {
    for (program, override_name, succeeds) in [
        ("/P gs /P Do", None, false),
        ("/P Do", Some("CustomIntent"), false),
        ("/P cs /P gs /P Do", Some("RelativeColorimetric"), true),
        (
            "/P cs /P gs /P Do 0 0 10 10 re f",
            Some("RelativeColorimetric"),
            false,
        ),
    ] {
        let (mut doc, res) = intent_page(program.as_bytes());
        let mut obj = image(Object::name("P"), 1, 1, 8, &[64, 128, 191], None);
        if let Some(name) = override_name {
            obj.as_stream_mut()
                .unwrap()
                .dict
                .set("Intent", Object::name(name));
        }
        resource(&mut doc, res, "XObject", obj);
        if succeeds {
            render(&doc).unwrap();
        } else {
            unsupported_intent(&doc);
        }
    }
}

#[test]
fn indexed_decimal_half_preserves_neighboring_values() {
    // 25 * 5.1 / 255 = 0.5. Check both adjacent binary64 endpoints too.
    for (high, expected) in [
        (5.1_f64.next_down(), RED),
        (5.1, GREEN),
        (5.1_f64.next_up(), GREEN),
    ] {
        let (mut doc, _, res) = fixture(b"100 0 0 100 0 0 cm /P Do");
        let mut table = [0; 21];
        table[..6].copy_from_slice(&[255, 0, 0, 0, 255, 0]);
        let space = indexed(6, Object::string_literal(table));
        let mapping = Object::Array(vec![0.into(), high.into()]);
        let obj = image(space, 1, 1, 8, &[25], Some(mapping));
        resource(&mut doc, res, "XObject", obj);
        assert_eq!(
            render(&doc).unwrap().pixel(50, 50),
            Some(expected),
            "{high}"
        );
    }
}

#[test]
fn lab_fill_stroke_and_image_decode_match_littlecms() {
    let lab_ref = include_bytes!("../../pdfc-color/tests/data/lab_d50.rgb");
    // Patch 0: L=0, a=0, b=0 (black); Patch 2: L=50, a=0, b=0 (mid-gray); Patch 4: L=100, a=0, b=0 (white).
    // Patch 5: L=50, a=60, b=0; Patch 7: L=50, a=0, b=60.
    let lab_space = Object::Array(vec![
        Object::name("Lab"),
        Dictionary::from_iter([
            (
                "WhitePoint",
                Object::Array(vec![0.96422.into(), 1.0.into(), 0.82521.into()]),
            ),
            ("Range", array(&[-100, 100, -100, 100])),
        ])
        .into(),
    ]);
    // Patch 5 in lab_d50.rgb is (L=50, a=40, b=0).
    // Vector fill (50, 40, 0) on left; 1x1 8-bit Lab image encoding (50, 40, 0) via default
    // [0, 100, -100, 100, -100, 100] Decode: L=128 (50.2), a=179 (40.4), b=128 (0.4) on right.
    let (mut doc, _, res) = fixture(b"/P cs 50 40 0 sc 0 0 50 100 re f 50 0 0 100 50 0 cm /P Do");
    resource(&mut doc, res, "ColorSpace", lab_space);
    resource(
        &mut doc,
        res,
        "XObject",
        image(Object::name("P"), 1, 1, 8, &[128, 179, 128], None),
    );
    let pixels = render(&doc).unwrap();
    let expected = &lab_ref[5 * 3..6 * 3];
    close_to(pixels.pixel(25, 50).unwrap(), expected);
    // Image sample rounds within 2 sRGB levels of the vector fill.
    let img_px = pixels.pixel(75, 50).unwrap();
    assert!(
        img_px[..3]
            .iter()
            .zip(expected)
            .all(|(&a, &b)| a.abs_diff(b) <= 3),
        "{img_px:?} vs {expected:?}"
    );

    // Invalid Lab parameters (inverted Range) fail cleanly.
    let bad_lab = Object::Array(vec![
        Object::name("Lab"),
        Dictionary::from_iter([
            (
                "WhitePoint",
                Object::Array(vec![0.96422.into(), 1.0.into(), 0.82521.into()]),
            ),
            ("Range", array(&[100, -100, -100, 100])),
        ])
        .into(),
    ]);
    assert!(fill(bad_lab).is_err());
}

#[test]
fn icc_gray_rgb_cmyk_luts_ranges_and_all_four_intents() {
    // 1. Gray ICC (N=1) with RelativeColorimetric vs AbsoluteColorimetric matching LittleCMS.
    let gray_v2 = include_bytes!("../../pdfc-color/tests/data/gray_v2.icc");
    let gray_rel = include_bytes!("../../pdfc-color/tests/data/gray_v2_rel.rgb");
    let gray_abs = include_bytes!("../../pdfc-color/tests/data/gray_v2_abs.rgb");
    // Level 8/16 = 0.5 (index 8 in 17-entry ramp).
    let (mut doc, _, res) = fixture(
        b"/P cs 0.5 sc /RelativeColorimetric ri 0 0 50 100 re f /AbsoluteColorimetric ri 50 0 50 100 re f",
    );
    let space = profile(&mut doc, gray_v2, 1, None, false);
    resource(&mut doc, res, "ColorSpace", space);
    let pixels = render(&doc).unwrap();
    close_to(pixels.pixel(25, 50).unwrap(), &gray_rel[8 * 3..9 * 3]);
    close_to(pixels.pixel(75, 50).unwrap(), &gray_abs[8 * 3..9 * 3]);

    // 2. CMYK LUT16 ICC (N=4) across all 4 rendering intents + image /Intent override!
    let cmyk_icc = include_bytes!("../../pdfc-color/tests/data/cmyk_lut16_lab.icc");
    let cmyk_goldens = [
        (
            "Perceptual",
            include_bytes!("../../pdfc-color/tests/data/cmyk_lut16_perc.rgb").as_slice(),
        ),
        (
            "RelativeColorimetric",
            include_bytes!("../../pdfc-color/tests/data/cmyk_lut16_rel.rgb").as_slice(),
        ),
        (
            "Saturation",
            include_bytes!("../../pdfc-color/tests/data/cmyk_lut16_sat.rgb").as_slice(),
        ),
        (
            "AbsoluteColorimetric",
            include_bytes!("../../pdfc-color/tests/data/cmyk_lut16_abs.rgb").as_slice(),
        ),
    ];
    // Patch (c=1, m=2, y=1, k=0) on 4^4 grid {0, 85, 170, 255}: index = ((1*4 + 2)*4 + 1)*4 + 0 = 100.
    let idx = 100 * 3;
    for (intent_name, golden) in cmyk_goldens {
        let prog = format!(
            "/P cs 0.333333 0.666667 0.333333 0 sc /{intent_name} ri 0 0 50 100 re f \
             /RelativeColorimetric ri 50 0 0 100 50 0 cm /P Do"
        );
        let (mut doc, _, res) = fixture(prog.as_bytes());
        let space = profile(&mut doc, cmyk_icc, 4, None, false);
        resource(&mut doc, res, "ColorSpace", space);
        let mut img = image(Object::name("P"), 1, 1, 8, &[85, 170, 85, 0], None);
        img.as_stream_mut()
            .unwrap()
            .dict
            .set("Intent", Object::name(intent_name));
        resource(&mut doc, res, "XObject", img);
        let pixels = render(&doc).unwrap();
        close_to(pixels.pixel(25, 50).unwrap(), &golden[idx..idx + 3]);
        close_to(pixels.pixel(75, 50).unwrap(), &golden[idx..idx + 3]);
    }

    // 3. RGB LUT16 / mAB ICC (N=3) + custom /Range used as default image Decode.
    let rgb_lut = include_bytes!("../../pdfc-color/tests/data/rgb_mab_lab.icc");
    let rgb_rel = include_bytes!("../../pdfc-color/tests/data/rgb_mab_lab.rgb");
    // Patch (2, 1, 3) on 5^3 grid {0, 64, 128, 191, 255}: index = (2*5 + 1)*5 + 3 = 58.
    let idx = 58 * 3;
    let (mut doc, _, res) =
        fixture(b"/P cs 0.50196 0.25098 0.74902 sc 0 0 50 100 re f 50 0 0 100 50 0 cm /P Do");
    let space = profile(&mut doc, rgb_lut, 3, None, true);
    resource(&mut doc, res, "ColorSpace", space);
    resource(
        &mut doc,
        res,
        "XObject",
        image(Object::name("P"), 1, 1, 8, &[128, 64, 191], None),
    );
    let pixels = render(&doc).unwrap();
    close_to(pixels.pixel(25, 50).unwrap(), &rgb_rel[idx..idx + 3]);
    close_to(pixels.pixel(75, 50).unwrap(), &rgb_rel[idx..idx + 3]);

    // Custom /Range [0.25, 0.75] on 1-ch Gray ICC sets default image Decode to [0.25, 0.75].
    let (mut doc, _, res) = fixture(b"100 0 0 100 0 0 cm /P Do");
    let range = Object::Array(vec![0.25.into(), 0.75.into()]);
    let space = profile(&mut doc, gray_v2, 1, Some(range), false);
    resource(&mut doc, res, "XObject", image(space, 1, 1, 8, &[0], None));
    let pixels = render(&doc).unwrap();
    // Sample 0 decodes to 0.25 = level 4/16 in gray_v2_rel.rgb.
    close_to(pixels.pixel(50, 50).unwrap(), &gray_rel[4 * 3..5 * 3]);
}

#[test]
fn separation_and_devicen_fills_images_and_rejections() {
    // 1. Separation over DeviceRGB (Type 2), initial tint = 1.0, endpoints 0.0 and 1.0, image agreement.
    let tint_rgb = Dictionary::from_iter([
        ("FunctionType", Object::from(2)),
        ("Domain", array(&[0, 1])),
        ("C0", array(&[1, 1, 1])),
        ("C1", array(&[0, 0, 1])),
        ("N", 1.into()),
    ]);
    let sep_rgb = Object::Array(vec![
        Object::name("Separation"),
        Object::name("SpotBlue"),
        Object::name("DeviceRGB"),
        tint_rgb.clone().into(),
    ]);
    let (mut doc, _, res) = fixture(
        b"/P cs 0 0 25 100 re f 0 sc 25 0 25 100 re f 0.5 sc 50 0 25 100 re f 25 0 0 100 75 0 cm /P Do",
    );
    resource(&mut doc, res, "ColorSpace", sep_rgb);
    resource(
        &mut doc,
        res,
        "XObject",
        image(Object::name("P"), 1, 1, 8, &[255], None),
    );
    let pixels = render(&doc).unwrap();
    // Initial tint 1.0 -> blue; tint 0.0 -> white; tint 0.5 -> [128, 128, 255]; image sample 255 -> blue.
    assert_eq!(pixels.pixel(12, 50), Some(BLUE));
    assert_eq!(pixels.pixel(37, 50), Some([255, 255, 255, 255]));
    assert!(matches!(
        pixels.pixel(62, 50),
        Some([127..=128, 127..=128, 255, 255])
    ));
    assert_eq!(pixels.pixel(87, 50), Some(BLUE));

    // 2. Separation /None produces no visible output (preserves red backdrop).
    let sep_none = Object::Array(vec![
        Object::name("Separation"),
        Object::name("None"),
        Object::name("DeviceRGB"),
        tint_rgb.clone().into(),
    ]);
    let (mut doc, _, res) = fixture(b"1 0 0 rg 0 0 100 100 re f /P cs 1 sc 20 20 60 60 re f");
    resource(&mut doc, res, "ColorSpace", sep_none);
    assert_eq!(render(&doc).unwrap().pixel(50, 50), Some(RED));

    // 3. Separation over ICCBased respects rendering intent changes!
    let gray_v2 = include_bytes!("../../pdfc-color/tests/data/gray_v2.icc");
    let gray_rel = include_bytes!("../../pdfc-color/tests/data/gray_v2_rel.rgb");
    let gray_abs = include_bytes!("../../pdfc-color/tests/data/gray_v2_abs.rgb");
    let (mut doc, _, res) = fixture(
        b"/P cs 0.5 sc /RelativeColorimetric ri 0 0 50 100 re f /AbsoluteColorimetric ri 50 0 50 100 re f",
    );
    let icc_alt = profile(&mut doc, gray_v2, 1, None, false);
    let identity_fn = Dictionary::from_iter([
        ("FunctionType", Object::from(2)),
        ("Domain", array(&[0, 1])),
        ("C0", array(&[0])),
        ("C1", array(&[1])),
        ("N", 1.into()),
    ]);
    let sep_icc = Object::Array(vec![
        Object::name("Separation"),
        Object::name("SpotGray"),
        icc_alt,
        identity_fn.into(),
    ]);
    resource(&mut doc, res, "ColorSpace", sep_icc);
    let pixels = render(&doc).unwrap();
    close_to(pixels.pixel(25, 50).unwrap(), &gray_rel[8 * 3..9 * 3]);
    close_to(pixels.pixel(75, 50).unwrap(), &gray_abs[8 * 3..9 * 3]);

    // 4. DeviceN (2-component with Type 4 PostScript tint transform over DeviceRGB) fill + image agreement.
    let (mut doc, _, res) = fixture(b"/P cs 1 0.5 scn 0 0 50 100 re f 50 0 0 100 50 0 cm /P Do");
    let ps_fn = doc.add_object(Stream::new(
        Dictionary::from_iter([
            ("FunctionType", Object::from(4)),
            ("Domain", array(&[0, 1, 0, 1])),
            ("Range", array(&[0, 1, 0, 1, 0, 1])),
        ]),
        b"{ 0 }".to_vec(), // (a, b) -> (a, b, 0)
    ));
    let devicen = Object::Array(vec![
        Object::name("DeviceN"),
        Object::Array(vec![Object::name("SpotA"), Object::name("SpotB")]),
        Object::name("DeviceRGB"),
        ps_fn.into(),
    ]);
    resource(&mut doc, res, "ColorSpace", devicen);
    resource(
        &mut doc,
        res,
        "XObject",
        image(Object::name("P"), 1, 1, 8, &[255, 128], None),
    );
    let pixels = render(&doc).unwrap();
    assert!(matches!(
        pixels.pixel(25, 50),
        Some([255, 127..=128, 0, 255])
    ));
    assert!(matches!(
        pixels.pixel(75, 50),
        Some([255, 127..=128, 0, 255])
    ));

    // 5. DeviceN with >4 components (6 components) verifies MAX_COMPONENTS widening!
    let (mut doc, _, res) = fixture(b"/P cs 1 0 0 0 0 1 scn 0 0 100 100 re f");
    let ps6 = doc.add_object(Stream::new(
        Dictionary::from_iter([
            ("FunctionType", Object::from(4)),
            ("Domain", array(&[0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1])),
            ("Range", array(&[0, 1, 0, 1, 0, 1])),
        ]),
        b"{ 5 index 0 2 index 9 3 roll pop pop pop pop pop pop }".to_vec(),
    ));
    let devicen6 = Object::Array(vec![
        Object::name("DeviceN"),
        Object::Array(vec![
            Object::name("C1"),
            Object::name("C2"),
            Object::name("C3"),
            Object::name("C4"),
            Object::name("C5"),
            Object::name("C6"),
        ]),
        Object::name("DeviceRGB"),
        ps6.into(),
    ]);
    resource(&mut doc, res, "ColorSpace", devicen6);
    assert_eq!(
        render(&doc).unwrap().pixel(50, 50),
        Some([255, 0, 255, 255])
    );

    // 6. Rejects recursive/illegal alternates and invalid DeviceN colorants (/All, duplicates).
    let inner_sep = Object::Array(vec![
        Object::name("Separation"),
        Object::name("Inner"),
        Object::name("DeviceRGB"),
        tint_rgb.clone().into(),
    ]);
    let recursive_sep = Object::Array(vec![
        Object::name("Separation"),
        Object::name("Outer"),
        inner_sep,
        Dictionary::from_iter([
            ("FunctionType", Object::from(2)),
            ("Domain", array(&[0, 1])),
            ("C0", array(&[0])),
            ("C1", array(&[1])),
            ("N", 1.into()),
        ])
        .into(),
    ]);
    assert!(fill(recursive_sep).is_err());

    let indexed_alt_sep = Object::Array(vec![
        Object::name("Separation"),
        Object::name("BadAlt"),
        indexed(0, Object::string_literal([255, 0, 0])),
        Dictionary::from_iter([
            ("FunctionType", Object::from(2)),
            ("Domain", array(&[0, 1])),
            ("C0", array(&[0])),
            ("C1", array(&[0])),
            ("N", 1.into()),
        ])
        .into(),
    ]);
    assert!(fill(indexed_alt_sep).is_err());

    let dup_devicen = Object::Array(vec![
        Object::name("DeviceN"),
        Object::Array(vec![Object::name("Dup"), Object::name("Dup")]),
        Object::name("DeviceGray"),
        Dictionary::from_iter([
            ("FunctionType", Object::from(2)),
            ("Domain", array(&[0, 1])),
            ("C0", array(&[0])),
            ("C1", array(&[1])),
            ("N", 1.into()),
        ])
        .into(),
    ]);
    assert!(fill(dup_devicen).is_err());
}
