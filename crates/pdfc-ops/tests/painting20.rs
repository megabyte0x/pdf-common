//! The entries PDF 2.0 adds for how things are painted, read and written
//! as data: blend mode, opacity and language on annotations, the intent
//! of a stamp, black point compensation and the halftone origin in
//! graphics states, and output intents on pages and by reference.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::{PageSpec, Rng, dict, flat_document, int_array, mutate, name};
use pdfc_core::{Document, Object, ObjectId};
use pdfc_ops::OpsError;
use pdfc_ops::annotations::{
    AnnotationLook, AnnotationPath, BlendMode, PathStep, StampIntent, annotations_of, read_look,
    read_path, set_path, set_stamp_intent, write_look,
};
use pdfc_ops::associated::{AssociateOptions, Target, associate_file};
use pdfc_ops::gstate::{
    BlackPointCompensation, GraphicsStateExtras, add_graphics_state, graphics_states_of,
};
use pdfc_ops::intents::{
    DotGain, IntentProfile, IntentTarget, MixingHints, NewOutputIntent, ProfileReference,
    add_output_intent, read_output_intents, remove_output_intents, spectral_data,
};

fn pages(version: &str, count: usize) -> Document<'static> {
    let specs: Vec<PageSpec> = (0..count)
        .map(|index| PageSpec::new(format!("p{index}"), [0, 0, 200, 200], None))
        .collect();
    flat_document(version, &specs)
}

fn reload(doc: &Document<'_>) -> Document<'static> {
    Document::load(&doc.save_modern()).unwrap().into_owned()
}

/// What the saved file breaks in the object model of PDF.
fn model_errors(doc: &Document<'_>) -> Vec<String> {
    let saved = reload(doc);
    pdfc_check::check(&saved, &pdfc_check::Options::default())
        .findings
        .iter()
        .filter(|finding| finding.kind.severity() == pdfc_check::Severity::Error)
        .map(ToString::to_string)
        .collect()
}

fn export(doc: &Document<'_>, file: &str) {
    if let Ok(dir) = std::env::var("PDFC_PAINTING_OUT") {
        std::fs::write(std::path::Path::new(&dir).join(file), doc.save_modern()).unwrap();
    }
}

/// Adds an annotation of `subtype` with an empty appearance to a page.
fn annotate(doc: &mut Document<'static>, page: usize, subtype: &str) -> ObjectId {
    let appearance = doc.add_object(pdfc_core::Stream::new(
        dict([
            ("Type", name("XObject")),
            ("Subtype", name("Form")),
            ("BBox", int_array(&[0, 0, 40, 40])),
            ("Resources", Object::Dictionary(dict([]))),
        ]),
        Vec::new(),
    ));
    let page_id = doc.page_ids()[page];
    let mut annotation = dict([
        ("Type", name("Annot")),
        ("Subtype", name(subtype)),
        ("Rect", int_array(&[10, 10, 50, 50])),
        ("F", Object::Integer(4)),
        ("P", Object::Reference(page_id)),
    ]);
    annotation.set("AP", dict([("N", Object::Reference(appearance))]));
    let id = doc.add_object(annotation);
    let page = doc.get_dictionary_mut(page_id).unwrap();
    let mut annots = match page.get(b"Annots") {
        Ok(Object::Array(list)) => list.clone(),
        _ => Vec::new(),
    };
    annots.push(Object::Reference(id));
    page.set("Annots", Object::Array(annots));
    id
}

/// A smallest header that passes for an ICC profile of `space`.
fn icc(space: [u8; 4]) -> Vec<u8> {
    let mut profile = vec![0_u8; 128];
    profile[0..4].copy_from_slice(&128_u32.to_be_bytes());
    profile[8] = 4;
    profile[12..16].copy_from_slice(b"prtr");
    profile[16..20].copy_from_slice(&space);
    profile[20..24].copy_from_slice(b"Lab ");
    profile[36..40].copy_from_slice(b"acsp");
    profile
}

// ---- annotations -----------------------------------------------------

#[test]
fn an_annotation_states_how_it_is_shown() {
    let mut doc = pages("2.0", 2);
    let square = annotate(&mut doc, 0, "Square");
    let stamp = annotate(&mut doc, 0, "Stamp");
    let note = annotate(&mut doc, 1, "Text");
    assert_eq!(read_look(&doc, square).unwrap(), AnnotationLook::default());

    let look = AnnotationLook {
        blend_mode: Some(BlendMode::Multiply),
        stroke_opacity: Some(0.75),
        fill_opacity: Some(0.5),
        language: Some("de-CH".into()),
    };
    write_look(&mut doc, square, &look).unwrap();
    set_stamp_intent(&mut doc, stamp, Some(StampIntent::Image)).unwrap();
    let options = AssociateOptions {
        modified: Some("D:20261230120000Z".into()),
        ..AssociateOptions::default()
    };
    associate_file(
        &mut doc,
        Target::Object(note),
        "source.txt",
        b"why",
        &options,
    )
    .unwrap();
    export(&doc, "annotations.pdf");
    assert_eq!(model_errors(&doc), Vec::<String>::new());

    let saved = reload(&doc);
    let first = annotations_of(&saved, 0).unwrap();
    assert_eq!(first.len(), 2);
    assert_eq!(first[0].subtype, "Square");
    assert_eq!(first[0].look, look);
    assert_eq!(first[0].stamp_intent, None);
    assert_eq!(first[1].subtype, "Stamp");
    assert_eq!(first[1].stamp_intent, Some(StampIntent::Image));
    assert_eq!(first[1].look, AnnotationLook::default());
    let second = annotations_of(&saved, 1).unwrap();
    assert_eq!(second[0].associated_files, 1);
    assert_eq!(second[0].subtype, "Text");
    assert_eq!(read_look(&saved, first[0].id.unwrap()).unwrap(), look);

    // What is not stated is removed again.
    let only_stroke = AnnotationLook {
        stroke_opacity: Some(1.0),
        ..AnnotationLook::default()
    };
    write_look(&mut doc, square, &only_stroke).unwrap();
    let square_dict = doc.get_dictionary(square).unwrap();
    assert!(!square_dict.has(b"BM") && !square_dict.has(b"ca") && !square_dict.has(b"Lang"));
    assert_eq!(read_look(&doc, square).unwrap(), only_stroke);
    set_stamp_intent(&mut doc, stamp, None).unwrap();
    assert!(!doc.get_dictionary(stamp).unwrap().has(b"IT"));
}

#[test]
fn every_blend_mode_keeps_its_name() {
    let mut doc = pages("2.0", 1);
    let square = annotate(&mut doc, 0, "Square");
    let modes = [
        BlendMode::Normal,
        BlendMode::Multiply,
        BlendMode::Screen,
        BlendMode::Overlay,
        BlendMode::Darken,
        BlendMode::Lighten,
        BlendMode::ColorDodge,
        BlendMode::ColorBurn,
        BlendMode::HardLight,
        BlendMode::SoftLight,
        BlendMode::Difference,
        BlendMode::Exclusion,
        BlendMode::Hue,
        BlendMode::Saturation,
        BlendMode::Color,
        BlendMode::Luminosity,
    ];
    for mode in modes {
        let look = AnnotationLook {
            blend_mode: Some(mode),
            ..AnnotationLook::default()
        };
        write_look(&mut doc, square, &look).unwrap();
        assert_eq!(read_look(&doc, square).unwrap().blend_mode, Some(mode));
        assert_eq!(BlendMode::from_name(mode.name().as_bytes()), Some(mode));
        assert_eq!(model_errors(&doc), Vec::<String>::new(), "{mode:?}");
    }
    assert_eq!(BlendMode::from_name(b"Compatible"), Some(BlendMode::Normal));
    assert_eq!(BlendMode::from_name(b"Sparkle"), None);
    // A value read from a file is brought into range; an unknown mode
    // reads as not stated.
    let square_dict = doc.get_dictionary_mut(square).unwrap();
    square_dict.set("CA", Object::Real(7.5));
    square_dict.set("BM", name("Sparkle"));
    let look = read_look(&doc, square).unwrap();
    assert_eq!(look.stroke_opacity, Some(1.0));
    assert_eq!(look.blend_mode, None);
}

#[test]
fn annotation_entries_follow_the_version_rules() {
    let mut old = pages("1.7", 1);
    let square = annotate(&mut old, 0, "Square");
    let stamp = annotate(&mut old, 0, "Stamp");
    // Stroke opacity is as old as PDF 1.4.
    let stroke = AnnotationLook {
        stroke_opacity: Some(0.25),
        ..AnnotationLook::default()
    };
    write_look(&mut old, square, &stroke).unwrap();
    for look in [
        AnnotationLook {
            blend_mode: Some(BlendMode::Screen),
            ..AnnotationLook::default()
        },
        AnnotationLook {
            fill_opacity: Some(0.5),
            ..AnnotationLook::default()
        },
        AnnotationLook {
            language: Some("en".into()),
            ..AnnotationLook::default()
        },
    ] {
        let refused = write_look(&mut old, square, &look).unwrap_err();
        assert!(matches!(refused, OpsError::Unsupported(_)));
    }
    let refused = set_stamp_intent(&mut old, stamp, Some(StampIntent::Snapshot)).unwrap_err();
    assert!(matches!(refused, OpsError::Unsupported(_)));
    assert_eq!(read_look(&old, square).unwrap(), stroke);

    let mut new = pages("2.0", 1);
    let square = annotate(&mut new, 0, "Square");
    let page = new.page_ids()[0];
    let bad = [
        AnnotationLook {
            stroke_opacity: Some(1.5),
            ..AnnotationLook::default()
        },
        AnnotationLook {
            fill_opacity: Some(f64::NAN),
            ..AnnotationLook::default()
        },
        AnnotationLook {
            language: Some(String::new()),
            ..AnnotationLook::default()
        },
        AnnotationLook {
            language: Some("en GB".into()),
            ..AnnotationLook::default()
        },
    ];
    for look in bad {
        let refused = write_look(&mut new, square, &look).unwrap_err();
        assert!(matches!(refused, OpsError::Invalid(_)), "{look:?}");
    }
    let long = AnnotationLook {
        language: Some("x".repeat(200)),
        ..AnnotationLook::default()
    };
    let refused = write_look(&mut new, square, &long).unwrap_err();
    assert!(matches!(refused, OpsError::Limit(_)));
    // A page is not an annotation, and a square is not a stamp.
    let refused = write_look(&mut new, page, &AnnotationLook::default()).unwrap_err();
    assert!(matches!(refused, OpsError::Invalid(_)));
    assert!(read_look(&new, page).is_err());
    let refused = set_stamp_intent(&mut new, square, Some(StampIntent::Stamp)).unwrap_err();
    assert!(matches!(refused, OpsError::Invalid(_)));
    assert!(annotations_of(&new, 9).is_err());
    assert_eq!(read_look(&new, square).unwrap(), AnnotationLook::default());
}

// ---- graphics states -------------------------------------------------

#[test]
fn graphics_states_carry_black_point_compensation_and_halftone_origin() {
    let mut doc = pages("2.0", 2);
    assert_eq!(graphics_states_of(&doc, 0).unwrap(), []);
    let on = GraphicsStateExtras {
        black_point_compensation: Some(BlackPointCompensation::On),
        halftone_origin: None,
    };
    let origin = GraphicsStateExtras {
        black_point_compensation: Some(BlackPointCompensation::Default),
        halftone_origin: Some([0.5, -12.0]),
    };
    let first = add_graphics_state(&mut doc, 0, &on).unwrap();
    let second = add_graphics_state(&mut doc, 0, &origin).unwrap();
    assert_ne!(first, second);
    // An equal state is not added twice.
    assert_eq!(add_graphics_state(&mut doc, 0, &on).unwrap(), first);
    export(&doc, "graphics-states.pdf");
    assert_eq!(model_errors(&doc), Vec::<String>::new());

    let saved = reload(&doc);
    let mut expected = vec![(first, on), (second, origin)];
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(graphics_states_of(&saved, 0).unwrap(), expected);
    assert_eq!(graphics_states_of(&saved, 1).unwrap(), []);

    let off = GraphicsStateExtras {
        black_point_compensation: Some(BlackPointCompensation::Off),
        halftone_origin: None,
    };
    let name = add_graphics_state(&mut doc, 1, &off).unwrap();
    assert_eq!(graphics_states_of(&doc, 1).unwrap(), [(name, off)]);

    // Refusals.
    let nothing = GraphicsStateExtras::default();
    let refused = add_graphics_state(&mut doc, 0, &nothing).unwrap_err();
    assert!(matches!(refused, OpsError::Invalid(_)));
    let infinite = GraphicsStateExtras {
        halftone_origin: Some([f64::INFINITY, 0.0]),
        ..nothing
    };
    assert!(add_graphics_state(&mut doc, 0, &infinite).is_err());
    assert!(add_graphics_state(&mut doc, 7, &on).is_err());
    assert!(graphics_states_of(&doc, 7).is_err());
    let mut old = pages("1.7", 1);
    let refused = add_graphics_state(&mut old, 0, &on).unwrap_err();
    assert!(matches!(refused, OpsError::Unsupported(_)));
}

// ---- output intents --------------------------------------------------

#[test]
fn output_intents_round_trip_on_document_and_page() {
    let mut doc = pages("2.0", 2);
    assert_eq!(
        read_output_intents(&doc, IntentTarget::Document).unwrap(),
        []
    );
    let profile = icc(*b"CMYK");
    let press = NewOutputIntent {
        subtype: "GTS_PDFX",
        identifier: "FOGRA39",
        condition: Some("Offset on coated paper"),
        registry: Some("http://www.color.org"),
        info: Some("Bogen, gestrichen, weiß"),
        profile: Some(&profile),
        reference: None,
        ..NewOutputIntent::default()
    };
    add_output_intent(&mut doc, IntentTarget::Document, &press).unwrap();
    let reference = ProfileReference {
        name: Some("Newsprint 26".into()),
        urls: vec!["https://example.com/profiles/news26.icc".into()],
        checksum: Some((0..16).collect()),
        icc_version: Some(vec![4, 0x40, 0, 0]),
        color_space: Some("CMYK".into()),
    };
    let news = NewOutputIntent {
        subtype: "GTS_PDFX",
        identifier: "Custom",
        reference: Some(reference.clone()),
        ..NewOutputIntent::default()
    };
    add_output_intent(&mut doc, IntentTarget::Page(1), &news).unwrap();
    export(&doc, "output-intents.pdf");
    assert_eq!(model_errors(&doc), Vec::<String>::new());

    let saved = reload(&doc);
    let document_level = read_output_intents(&saved, IntentTarget::Document).unwrap();
    assert_eq!(document_level.len(), 1);
    let intent = &document_level[0];
    assert_eq!(intent.subtype, "GTS_PDFX");
    assert_eq!(intent.identifier.as_deref(), Some("FOGRA39"));
    assert_eq!(intent.condition.as_deref(), Some("Offset on coated paper"));
    assert_eq!(intent.registry.as_deref(), Some("http://www.color.org"));
    assert_eq!(intent.info.as_deref(), Some("Bogen, gestrichen, weiß"));
    let IntentProfile::Embedded { id, components } = &intent.profile else {
        panic!("an embedded profile: {:?}", intent.profile);
    };
    assert_eq!(*components, Some(4));
    let stream = saved.get_object(id.unwrap()).unwrap().as_stream().unwrap();
    assert_eq!(
        pdfc_ops::doc::decode_strict(stream, 1 << 20).unwrap(),
        profile
    );
    assert!(!intent.has_mixing_hints && !intent.has_spectral_data);

    assert_eq!(
        read_output_intents(&saved, IntentTarget::Page(0)).unwrap(),
        []
    );
    let page_level = read_output_intents(&saved, IntentTarget::Page(1)).unwrap();
    assert_eq!(page_level.len(), 1);
    assert_eq!(page_level[0].identifier.as_deref(), Some("Custom"));
    assert_eq!(page_level[0].profile, IntentProfile::Referenced(reference));

    // Mixing hints and spectral data are reported when a file has them.
    let intent_id = doc.catalog().unwrap().get(b"OutputIntents").unwrap();
    let intent_id = intent_id.as_array().unwrap()[0].as_reference().unwrap();
    let intent = doc.get_dictionary_mut(intent_id).unwrap();
    intent.set("MixingHints", dict([]));
    intent.set("SpectralData", dict([]));
    let read = read_output_intents(&doc, IntentTarget::Document).unwrap();
    assert!(read[0].has_mixing_hints && read[0].has_spectral_data);

    assert_eq!(
        remove_output_intents(&mut doc, IntentTarget::Page(1)).unwrap(),
        1
    );
    assert_eq!(
        remove_output_intents(&mut doc, IntentTarget::Page(1)).unwrap(),
        0
    );
    assert_eq!(
        read_output_intents(&doc, IntentTarget::Page(1)).unwrap(),
        []
    );
    assert_eq!(
        read_output_intents(&doc, IntentTarget::Document)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn output_intents_refuse_bad_requests_and_old_versions() {
    let rgb = icc(*b"RGB ");
    let screen = NewOutputIntent {
        subtype: "GTS_PDFA1",
        identifier: "sRGB",
        profile: Some(&rgb),
        ..NewOutputIntent::default()
    };
    // An embedded profile on the document works in any version.
    let mut old = pages("1.7", 1);
    add_output_intent(&mut old, IntentTarget::Document, &screen).unwrap();
    let read = read_output_intents(&old, IntentTarget::Document).unwrap();
    assert!(matches!(
        read[0].profile,
        IntentProfile::Embedded {
            components: Some(3),
            ..
        }
    ));
    assert_eq!(model_errors(&old), Vec::<String>::new());
    // Pages and references need PDF 2.0.
    let refused = add_output_intent(&mut old, IntentTarget::Page(0), &screen).unwrap_err();
    assert!(matches!(refused, OpsError::Unsupported(_)));
    let named = ProfileReference {
        name: Some("Some press".into()),
        ..ProfileReference::default()
    };
    let by_reference = NewOutputIntent {
        subtype: "GTS_PDFX",
        identifier: "Custom",
        reference: Some(named.clone()),
        ..NewOutputIntent::default()
    };
    let refused = add_output_intent(&mut old, IntentTarget::Document, &by_reference).unwrap_err();
    assert!(matches!(refused, OpsError::Unsupported(_)));

    let mut doc = pages("2.0", 1);
    add_output_intent(&mut doc, IntentTarget::Document, &screen).unwrap();
    let invalid = |doc: &mut Document<'static>, intent: &NewOutputIntent<'_>| {
        let refused = add_output_intent(doc, IntentTarget::Document, intent).unwrap_err();
        assert!(matches!(refused, OpsError::Invalid(_)), "{refused:?}");
    };
    // The same kind twice.
    invalid(&mut doc, &screen);
    let base = NewOutputIntent {
        subtype: "GTS_PDFX",
        identifier: "Custom",
        ..NewOutputIntent::default()
    };
    invalid(
        &mut doc,
        &NewOutputIntent {
            subtype: "",
            ..base.clone()
        },
    );
    invalid(
        &mut doc,
        &NewOutputIntent {
            subtype: "two words",
            ..base.clone()
        },
    );
    invalid(
        &mut doc,
        &NewOutputIntent {
            identifier: "",
            ..base.clone()
        },
    );
    invalid(
        &mut doc,
        &NewOutputIntent {
            profile: Some(&rgb),
            reference: Some(named.clone()),
            ..base.clone()
        },
    );
    invalid(
        &mut doc,
        &NewOutputIntent {
            profile: Some(b"not a profile"),
            ..base.clone()
        },
    );
    let odd = icc(*b"7CLR");
    invalid(
        &mut doc,
        &NewOutputIntent {
            profile: Some(&odd),
            ..base.clone()
        },
    );
    let bad_references = [
        ProfileReference::default(),
        ProfileReference {
            checksum: Some(vec![1, 2, 3]),
            ..named.clone()
        },
        ProfileReference {
            icc_version: Some(vec![4]),
            ..named.clone()
        },
        ProfileReference {
            color_space: Some("CMYKA".into()),
            ..named.clone()
        },
        ProfileReference {
            urls: vec!["has a space".into()],
            ..named.clone()
        },
    ];
    for reference in bad_references {
        invalid(
            &mut doc,
            &NewOutputIntent {
                reference: Some(reference),
                ..base.clone()
            },
        );
    }
    let crowded = ProfileReference {
        urls: vec!["https://example.com/p.icc".into(); 17],
        ..named
    };
    let refused = add_output_intent(
        &mut doc,
        IntentTarget::Document,
        &NewOutputIntent {
            reference: Some(crowded),
            ..base.clone()
        },
    )
    .unwrap_err();
    assert!(matches!(refused, OpsError::Limit(_)));
    assert!(add_output_intent(&mut doc, IntentTarget::Page(5), &base).is_err());
    assert!(read_output_intents(&doc, IntentTarget::Page(5)).is_err());
    // Nothing of the refused requests was stored.
    assert_eq!(
        read_output_intents(&doc, IntentTarget::Document)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(model_errors(&doc), Vec::<String>::new());
}

// ---- damage ----------------------------------------------------------

#[test]
fn readers_survive_damaged_files() {
    let mut doc = pages("2.0", 2);
    let square = annotate(&mut doc, 0, "Square");
    let look = AnnotationLook {
        blend_mode: Some(BlendMode::Darken),
        stroke_opacity: Some(0.5),
        fill_opacity: Some(0.5),
        language: Some("fr".into()),
    };
    write_look(&mut doc, square, &look).unwrap();
    let state = GraphicsStateExtras {
        black_point_compensation: Some(BlackPointCompensation::On),
        halftone_origin: Some([1.0, 2.0]),
    };
    add_graphics_state(&mut doc, 0, &state).unwrap();
    let profile = icc(*b"GRAY");
    let intent = NewOutputIntent {
        subtype: "GTS_PDFX",
        identifier: "Custom",
        profile: Some(&profile),
        ..NewOutputIntent::default()
    };
    add_output_intent(&mut doc, IntentTarget::Page(1), &intent).unwrap();
    let bytes = doc.save();
    let mut rng = Rng::new(0x9A17_7ED0);
    let mut loaded = 0;
    for _ in 0..500 {
        let damaged = mutate(&bytes, &mut rng);
        let Ok(mut doc) = Document::load(&damaged).map(Document::into_owned) else {
            continue;
        };
        loaded += 1;
        for page in 0..3 {
            if let Ok(annotations) = annotations_of(&doc, page) {
                for annotation in annotations {
                    if let Some(id) = annotation.id {
                        let _ = read_look(&doc, id);
                        let _ = write_look(&mut doc, id, &look);
                    }
                }
            }
            let _ = graphics_states_of(&doc, page);
            let _ = add_graphics_state(&mut doc, page, &state);
            let _ = read_output_intents(&doc, IntentTarget::Page(page));
        }
        let _ = read_output_intents(&doc, IntentTarget::Document);
        let _ = add_output_intent(&mut doc, IntentTarget::Document, &intent);
    }
    assert!(loaded > 100, "only {loaded} damaged files loaded");
}

#[test]
fn outlines_with_curves_take_the_place_of_vertices() {
    let mut doc = pages("2.0", 1);
    let polygon = annotate(&mut doc, 0, "Polygon");
    let ink = annotate(&mut doc, 0, "Ink");
    let square = annotate(&mut doc, 0, "Square");
    let strokes = Object::Array(vec![int_array(&[10, 10, 50, 50])]);
    let set = |doc: &mut Document<'static>, id, key: &str, value| {
        doc.get_dictionary_mut(id).unwrap().set(key, value);
    };
    set(
        &mut doc,
        polygon,
        "Vertices",
        int_array(&[10, 10, 50, 10, 50, 50]),
    );
    set(&mut doc, ink, "InkList", strokes.clone());
    assert_eq!(read_path(&doc, polygon).unwrap(), None);

    let path = AnnotationPath {
        start: [10.0, 10.0],
        steps: vec![
            PathStep::Line([50.0, 10.0]),
            PathStep::Curve([50.0, 32.5, 32.5, 50.0, 10.0, 50.0]),
        ],
    };
    set_path(&mut doc, polygon, Some(&path)).unwrap();
    set_path(&mut doc, ink, Some(&path)).unwrap();
    assert_eq!(model_errors(&doc), Vec::<String>::new());
    export(&doc, "outlines.pdf");
    let mut back = reload(&doc);
    assert_eq!(read_path(&back, polygon).unwrap(), Some(path.clone()));
    assert_eq!(read_path(&back, ink).unwrap(), Some(path.clone()));
    assert!(!back.get_dictionary(polygon).unwrap().has(b"Vertices"));
    assert!(back.get_dictionary(ink).unwrap().has(b"InkList"));

    // Without the outline the polygon keeps its corners.
    set_path(&mut back, polygon, None).unwrap();
    set_path(&mut back, ink, None).unwrap();
    assert_eq!(read_path(&back, polygon).unwrap(), None);
    let vertices = back
        .get_dictionary(polygon)
        .unwrap()
        .get(b"Vertices")
        .unwrap();
    assert_eq!(*vertices, int_array(&[10, 10, 50, 10, 10, 50]));
    assert_eq!(model_errors(&back), Vec::<String>::new());

    // What does not follow the rules is not an outline.
    for bad in [
        Object::Array(vec![]),
        Object::Array(vec![int_array(&[1])]),
        Object::Array(vec![int_array(&[1, 2]), int_array(&[1, 2, 3, 4])]),
        Object::Array(vec![int_array(&[1, 2]), Object::Null]),
        Object::Integer(3),
    ] {
        set(&mut doc, polygon, "Path", bad);
        assert_eq!(read_path(&doc, polygon).unwrap(), None);
    }
    let bad = AnnotationPath {
        start: [0.0, 0.0],
        steps: vec![],
    };
    let endless = AnnotationPath {
        start: [f64::NAN, 0.0],
        ..path.clone()
    };
    for (id, path) in [(polygon, &bad), (polygon, &endless), (square, &path)] {
        let refused = set_path(&mut doc, id, Some(path));
        assert!(matches!(refused, Err(OpsError::Invalid(_))), "{refused:?}");
    }
    let mut old = pages("1.7", 1);
    let polygon = annotate(&mut old, 0, "Polygon");
    let refused = set_path(&mut old, polygon, Some(&path));
    assert!(matches!(refused, Err(OpsError::Unsupported(_))));
}

#[test]
fn output_intents_describe_spot_colours() {
    let mut doc = pages("2.0", 1);
    let hints = MixingHints {
        solidities: vec![("Orange".into(), 0.75), ("Default".into(), 0.5)],
        printing_order: vec!["Cyan".into(), "Orange".into()],
        dot_gain: vec![("Orange".into(), DotGain::Samples(vec![0.0, 0.6, 1.0]))],
    };
    let spectra =
        b"<?xml version=\"1.0\"?><cc:CxF xmlns:cc=\"http://colorexchangeformat.com/CxF3-core\"/>";
    let intent = NewOutputIntent {
        subtype: "GTS_PDFX",
        identifier: "FOGRA39",
        registry: Some("http://www.color.org"),
        mixing_hints: Some(hints.clone()),
        spectral_data: vec![("Orange", spectra), ("Gr\u{fc}n", spectra)],
        ..NewOutputIntent::default()
    };
    for target in [IntentTarget::Document, IntentTarget::Page(0)] {
        add_output_intent(&mut doc, target, &intent).unwrap();
    }
    assert_eq!(model_errors(&doc), Vec::<String>::new());
    export(&doc, "spot-colours.pdf");
    let back = reload(&doc);
    for target in [IntentTarget::Document, IntentTarget::Page(0)] {
        let read = &read_output_intents(&back, target).unwrap()[0];
        assert_eq!(read.spectral_colorants, ["Orange", "Gr\u{fc}n"]);
        let found = read.mixing_hints.as_ref().unwrap();
        assert_eq!(found.solidities, hints.solidities);
        assert_eq!(found.printing_order, hints.printing_order);
        let [(ink, DotGain::Samples(gain))] = found.dot_gain.as_slice() else {
            panic!("{:?}", found.dot_gain);
        };
        assert_eq!((ink.as_str(), gain[0], gain[2]), ("Orange", 0.0, 1.0));
        assert!((gain[1] - 0.6).abs() < 1e-4);
        assert_eq!(
            spectral_data(&back, target, 0, "Gr\u{fc}n").unwrap(),
            spectra
        );
        assert!(spectral_data(&back, target, 0, "Red").is_err());
        assert!(spectral_data(&back, target, 1, "Orange").is_err());
    }

    let mut refused = |hints: Option<MixingHints>, spectral_data: Vec<(&str, &[u8])>| {
        let intent = NewOutputIntent {
            subtype: "GTS_Other",
            identifier: "Custom",
            mixing_hints: hints,
            spectral_data,
            ..NewOutputIntent::default()
        };
        let result = add_output_intent(&mut doc, IntentTarget::Document, &intent);
        assert!(matches!(result, Err(OpsError::Invalid(_))), "{result:?}");
    };
    let solid = |value: f64| vec![("Orange".to_owned(), value)];
    let order = vec!["Orange".to_owned()];
    let gain = |gain| vec![("Orange".to_owned(), gain)];
    for hints in [
        MixingHints {
            solidities: solid(1.5),
            printing_order: order.clone(),
            dot_gain: vec![],
        },
        MixingHints {
            solidities: solid(0.5),
            ..MixingHints::default()
        },
        MixingHints {
            printing_order: [order.clone(), order].concat(),
            ..MixingHints::default()
        },
        MixingHints {
            dot_gain: gain(DotGain::Samples(vec![0.5])),
            ..MixingHints::default()
        },
        MixingHints {
            dot_gain: gain(DotGain::Function(None)),
            ..MixingHints::default()
        },
    ] {
        refused(Some(hints), vec![]);
    }
    refused(None, vec![("", spectra)]);
    refused(None, vec![("Orange", b"spectra")]);
    let mut old = pages("1.7", 1);
    let result = add_output_intent(&mut old, IntentTarget::Document, &intent);
    assert!(matches!(result, Err(OpsError::Unsupported(_))));
}
