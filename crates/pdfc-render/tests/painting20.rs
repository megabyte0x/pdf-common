//! Drawing by the entries of PDF 2.0: black point compensation, output
//! intents of the document and of a page, and the blend mode of an
//! annotation.
#![allow(clippy::unwrap_used)]

use pdfc_color::{IccTransform, MAX_PROFILE_BYTES, RenderingIntent};
use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream};
use pdfc_render::{Annotations, OutputIntents, RenderOptions, render_with_options};

const PRESS: &[u8] = include_bytes!("../../pdfc-color/tests/data/cmyk_lut16_lab.icc");
const DULL: &[u8] = include_bytes!("../../pdfc-color/tests/data/rgb_mab_lab.icc");

fn numbers(values: &[i64]) -> Object<'static> {
    Object::Array(values.iter().map(|&value| Object::Integer(value)).collect())
}

fn dict<const N: usize>(entries: [(&str, Object<'static>); N]) -> Dictionary<'static> {
    Dictionary::from_iter(entries)
}

/// A page of 20 by 20 points that shows `content`.
fn page(content: &str, resources: Dictionary<'static>) -> (Document<'static>, ObjectId) {
    let mut doc = Document::with_version("2.0");
    let content = doc.add_object(Stream::new(Dictionary::new(), content.into()));
    let page = doc.add_object(dict([
        ("Type", Object::name("Page")),
        ("MediaBox", numbers(&[0, 0, 20, 20])),
        ("Resources", resources.into()),
        ("Contents", content.into()),
    ]));
    let pages = doc.add_object(dict([
        ("Type", Object::name("Pages")),
        ("Kids", Object::Array(vec![page.into()])),
        ("Count", 1.into()),
    ]));
    doc.get_dictionary_mut(page).unwrap().set("Parent", pages);
    let root = doc.add_object(dict([
        ("Type", Object::name("Catalog")),
        ("Pages", pages.into()),
    ]));
    doc.trailer.set("Root", root);
    (doc, page)
}

fn profile(doc: &mut Document<'static>, data: &[u8], components: i64) -> ObjectId {
    doc.add_object(Stream::new(dict([("N", components.into())]), data.to_vec()))
}

/// The pixel in the middle of each quarter: lower left, lower right, upper
/// left, upper right.
fn draw(doc: &Document<'_>, options: RenderOptions<'_>) -> [[u8; 3]; 4] {
    let image = render_with_options(doc, 1, options).unwrap();
    let side = image.width() as usize;
    [(5, 15), (15, 15), (5, 5), (15, 5)].map(|(x, y)| {
        let at = (y * side + x) * 4;
        let pixel = &image.data()[at..at + 4];
        assert_eq!(pixel[3], 255);
        [pixel[0], pixel[1], pixel[2]]
    })
}

fn close(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 1)
}

#[test]
fn black_point_compensation_is_applied_where_it_is_asked_for() {
    let content = "/P cs 0 0 0 sc 0 0 10 10 re f \
                   /On gs 0 0 0 sc 10 0 10 10 re f \
                   /Off gs 0 0 0 sc 0 10 10 10 re f \
                   /On gs /AbsoluteColorimetric ri 0 0 0 sc 10 10 10 10 re f";
    let (mut doc, page) = page(content, Dictionary::new());
    let id = profile(&mut doc, DULL, 3);
    let state = |mode| dict([("UseBlackPtComp", Object::name(mode))]).into();
    let space = Object::Array(vec![Object::name("ICCBased"), id.into()]);
    let resources = dict([
        ("ColorSpace", dict([("P", space)]).into()),
        (
            "ExtGState",
            dict([("On", state("ON")), ("Off", state("OFF"))]).into(),
        ),
    ]);
    let page = doc.get_dictionary_mut(page).unwrap();
    page.set("Resources", resources);

    let of = |intent, compensate| {
        let transform = if compensate {
            IccTransform::parse_compensated(DULL, intent, MAX_PROFILE_BYTES)
        } else {
            IccTransform::parse(DULL, intent)
        };
        transform.unwrap().to_srgb(&[0.0; 3]).unwrap()
    };
    let relative = RenderingIntent::RelativeColorimetric;
    let [plain, on, off, absolute] = draw(&doc, RenderOptions::default());
    assert_eq!(plain, of(relative, false));
    assert_eq!(on, of(relative, true));
    assert_eq!(off, plain);
    assert_eq!(absolute, of(RenderingIntent::AbsoluteColorimetric, false));
    assert!(plain[0] > 10 && on[0] < 5, "{plain:?} {on:?}");
}

#[test]
fn output_intents_say_what_device_colours_look_like() {
    let content = "0.2 0.7 0.1 0.3 k 0 0 10 10 re f \
                   /DeviceCMYK cs 1 0 0 0 sc 10 0 10 10 re f \
                   /S cs 1 scn 0 10 10 10 re f \
                   1 0 0 rg 10 10 10 10 re f";
    let (mut doc, page) = page(content, Dictionary::new());
    let tint = dict([
        ("FunctionType", 2.into()),
        ("Domain", numbers(&[0, 1])),
        ("C0", numbers(&[0, 0, 0, 0])),
        ("C1", numbers(&[0, 1, 1, 0])),
        ("N", 1.into()),
    ]);
    let separation = Object::Array(vec![
        Object::name("Separation"),
        Object::name("Warm"),
        Object::name("DeviceCMYK"),
        tint.into(),
    ]);
    let resources = dict([("ColorSpace", dict([("S", separation)]).into())]);
    doc.get_dictionary_mut(page)
        .unwrap()
        .set("Resources", resources);
    let plain = draw(&doc, RenderOptions::default());

    let intent = |doc: &mut Document<'static>, data, components| {
        let id = profile(doc, data, components);
        dict([
            ("Type", Object::name("OutputIntent")),
            ("S", Object::name("GTS_PDFX")),
            (
                "OutputConditionIdentifier",
                Object::string_literal("Custom"),
            ),
            ("DestOutputProfile", id.into()),
        ])
    };
    let press = intent(&mut doc, PRESS, 4);
    let root = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
    doc.get_dictionary_mut(root)
        .unwrap()
        .set("OutputIntents", Object::Array(vec![press.into()]));
    let convert = RenderOptions {
        output_intents: OutputIntents::Convert,
        ..RenderOptions::default()
    };
    // Only on request.
    assert_eq!(draw(&doc, RenderOptions::default()), plain);
    let through = |data, samples: &[f32]| {
        let relative = RenderingIntent::RelativeColorimetric;
        let transform = IccTransform::parse(data, relative).unwrap();
        transform.to_srgb(samples).unwrap()
    };
    let shown = draw(&doc, convert);
    assert!(close(shown[0], through(PRESS, &[0.2, 0.7, 0.1, 0.3])));
    assert!(close(shown[1], through(PRESS, &[1.0, 0.0, 0.0, 0.0])));
    assert!(close(shown[2], through(PRESS, &[0.0, 1.0, 1.0, 0.0])));
    // The press profile says nothing of RGB.
    assert_eq!(shown[3], plain[3]);
    assert!(!close(shown[1], plain[1]));

    // The intents of the page take the place of the document's.
    let screen = intent(&mut doc, DULL, 3);
    doc.get_dictionary_mut(page)
        .unwrap()
        .set("OutputIntents", Object::Array(vec![screen.into()]));
    let shown = draw(&doc, convert);
    assert_eq!(shown[..3], plain[..3]);
    assert!(close(shown[3], through(DULL, &[1.0, 0.0, 0.0])));
}

#[test]
fn an_annotation_is_blended_as_one_group() {
    // Yellow on the left half, and over the lower half an annotation that
    // paints cyan twice, the second time over itself.
    let (mut doc, page) = page("1 1 0 rg 0 0 10 20 re f", Dictionary::new());
    let paint = "0 1 1 rg 0 0 20 10 re f 0.5 1 1 rg 0 0 20 10 re f";
    let form = dict([
        ("Type", Object::name("XObject")),
        ("Subtype", Object::name("Form")),
        ("BBox", numbers(&[0, 0, 20, 10])),
    ]);
    let look = doc.add_object(Stream::new(form, paint.into()));
    let annotation = doc.add_object(dict([
        ("Type", Object::name("Annot")),
        ("Subtype", Object::name("Highlight")),
        ("Rect", numbers(&[0, 0, 20, 10])),
        ("AP", dict([("N", look.into())]).into()),
    ]));
    doc.get_dictionary_mut(page)
        .unwrap()
        .set("Annots", Object::Array(vec![annotation.into()]));
    let options = RenderOptions {
        annotations: Annotations::NormalAppearance,
        ..RenderOptions::default()
    };
    let yellow = [255, 255, 0];
    let cyan = [128, 255, 255];
    let white = [255; 3];
    let shown = draw(&doc, options);
    assert!(close(shown[0], cyan) && close(shown[1], cyan));
    assert_eq!(shown[2..], [yellow, white]);

    let set = |doc: &mut Document<'static>, id, key: &str, value: Object<'static>| {
        doc.get_dictionary_mut(id).unwrap().set(key, value);
    };
    set(&mut doc, annotation, "BM", Object::name("Multiply"));
    let shown = draw(&doc, options);
    assert!(close(shown[0], [128, 255, 0]), "{shown:?}");
    assert!(close(shown[1], cyan), "{shown:?}");
    assert_eq!(shown[2..], [yellow, white]);

    // The same with a group of the appearance's own.
    let group = dict([
        ("S", Object::name("Transparency")),
        ("I", Object::Boolean(true)),
    ]);
    let look = doc.get_object_mut(look).unwrap();
    look.as_stream_mut().unwrap().dict.set("Group", group);
    assert_eq!(draw(&doc, options), shown);
    set(&mut doc, annotation, "BM", Object::name("Normal"));
    assert!(close(draw(&doc, options)[0], cyan));
}
