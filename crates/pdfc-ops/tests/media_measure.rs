//! Measurement data (viewports, scales, maps, point data) and 3D, rich
//! media and projection annotations, all as data.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::{PageSpec, Rng, dict, flat_document, mutate, name};
use pdfc_core::{Document, Object, ObjectId};
use pdfc_ops::OpsError;
use pdfc_ops::measure::{
    CoordinateSystem, Geospatial, Measure, NumberFormat, PointData, Rectilinear, Remainder,
    Viewport, measure_dictionary, read_measure, read_viewports, write_viewports,
};
use pdfc_ops::media::{
    Activation, AssetData, MediaContent, MediaKind, Model3DOptions, ModelFormat, RichMediaSpec,
    add_3d_annotation, add_projection_annotation, add_rich_media_annotation, asset_data,
    list_media, model_data,
};
use pdfc_ops::pdf20::read_extensions;
use pdfc_ops::views3d::{
    Anchor, Axis, Camera, CommandArgument, CrossSection, Lighting, Measured, Measurement, Node,
    Projection, RenderMode, RenderStyle, View, read_views, rich_media_command,
    rich_media_command_action, set_views,
};

fn pages(version: &str, count: usize) -> Document<'static> {
    let specs: Vec<PageSpec> = (0..count)
        .map(|index| PageSpec::new(format!("p{index}"), [0, 0, 600, 800], None))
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
    if let Ok(dir) = std::env::var("PDFC_MEDIA_OUT") {
        std::fs::write(std::path::Path::new(&dir).join(file), doc.save_modern()).unwrap();
    }
}

fn scale() -> Rectilinear {
    let mut inches = NumberFormat::new("in", 12.0);
    inches.remainder = Remainder::Fraction;
    inches.precision = Some(8);
    Rectilinear {
        scale_ratio: "1 in = 4 ft".into(),
        x: vec![NumberFormat::new("ft", 0.055_55), inches],
        y: Vec::new(),
        distance: vec![NumberFormat::new("ft", 1.0)],
        area: vec![NumberFormat::new("sq ft", 1.0)],
        angle: vec![NumberFormat::new("°", 1.0)],
        slope: Vec::new(),
        origin: Some([36.0, 36.0]),
        y_to_x: Some(1.5),
    }
}

fn map() -> Geospatial {
    Geospatial {
        coordinate_system: CoordinateSystem {
            projected: false,
            epsg: Some(4326),
            wkt: None,
        },
        display_system: Some(CoordinateSystem {
            projected: true,
            epsg: None,
            wkt: Some("PROJCS[\"WGS 84 / UTM zone 32N\"]".into()),
        }),
        bounds: vec![[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]],
        geo_points: vec![[47.0, 8.0], [47.5, 8.0], [47.5, 8.75], [47.0, 8.75]],
        local_points: vec![[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]],
        display_units: Some(["M".into(), "SQM".into(), "DEG".into()]),
        projection_matrix: Some([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 10.0, 20.0, 0.0]),
    }
}

#[test]
fn viewports_round_trip_with_scales_maps_and_points() {
    let mut doc = pages("2.0", 2);
    let viewports = vec![
        Viewport {
            bbox: [50.0, 50.0, 300.0, 400.0],
            name: Some("Ground floor é".into()),
            measure: Some(Measure::Rectilinear(scale())),
            point_data: None,
        },
        Viewport {
            bbox: [310.0, 50.0, 550.0, 400.0],
            name: None,
            measure: Some(Measure::Geospatial(map())),
            point_data: Some(PointData {
                names: vec!["LAT".into(), "LON".into(), "ALT".into()],
                points: vec![
                    vec![Some(47.1), Some(8.2), Some(410.0)],
                    vec![Some(47.2), Some(8.3), None],
                ],
            }),
        },
    ];
    write_viewports(&mut doc, 1, &viewports).unwrap();
    export(&doc, "viewports.pdf");
    assert_eq!(model_errors(&doc), Vec::<String>::new());
    let saved = reload(&doc);
    assert_eq!(read_viewports(&saved, 1).unwrap(), viewports);
    assert_eq!(read_viewports(&saved, 0).unwrap().len(), 0);
    assert!(read_viewports(&saved, 2).is_err());

    // The dictionaries carry the names the standard gives them.
    let page = saved.get_dictionary(saved.page_ids()[1]).unwrap();
    let first = saved.dereference(&page.get(b"VP").unwrap().as_array().unwrap()[0]);
    let measure = first
        .as_dict()
        .unwrap()
        .get(b"Measure")
        .unwrap()
        .as_dict()
        .unwrap();
    assert_eq!(measure.get(b"Subtype").unwrap().as_name().unwrap(), b"RL");
    let x = measure.get(b"X").unwrap().as_array().unwrap();
    let inches = x[1].as_dict().unwrap();
    assert_eq!(inches.get(b"F").unwrap().as_name().unwrap(), b"F");
    assert_eq!(inches.get(b"D").unwrap().as_i64().unwrap(), 8);

    // A measure dictionary stands by itself too, for an image or a 3D annotation.
    let geo = measure_dictionary(&saved, &Measure::Geospatial(map())).unwrap();
    assert_eq!(
        read_measure(&saved, &Object::Dictionary(geo)),
        Some(Measure::Geospatial(map()))
    );
    assert_eq!(read_measure(&saved, &Object::Integer(1)), None);

    // An empty list removes them.
    let mut edited = saved;
    write_viewports(&mut edited, 1, &[]).unwrap();
    assert!(
        !edited
            .get_dictionary(edited.page_ids()[1])
            .unwrap()
            .has(b"VP")
    );
}

#[test]
fn measures_refuse_bad_requests_and_old_versions() {
    // A scale is PDF 1.6; a map and point data need PDF 2.0.
    let plain = Viewport {
        bbox: [0.0, 0.0, 10.0, 10.0],
        measure: Some(Measure::Rectilinear(scale())),
        ..Viewport::default()
    };
    let mut old = pages("1.7", 1);
    write_viewports(&mut old, 0, std::slice::from_ref(&plain)).unwrap();
    let geo = Viewport {
        measure: Some(Measure::Geospatial(map())),
        ..plain.clone()
    };
    let error = write_viewports(&mut old, 0, &[geo]).unwrap_err();
    assert!(matches!(error, OpsError::Unsupported(_)), "{error}");
    // The refused request left the earlier viewport in place.
    assert_eq!(
        read_viewports(&old, 0).unwrap(),
        std::slice::from_ref(&plain)
    );

    let mut doc = pages("2.0", 1);
    let with = |measure: Measure| Viewport {
        measure: Some(measure),
        ..plain.clone()
    };
    let mut no_units = scale();
    no_units.area.clear();
    let mut zero_factor = scale();
    zero_factor.x[0].factor = 0.0;
    let mut bad_precision = scale();
    bad_precision.x[0].precision = Some(0);
    let mut uneven = map();
    uneven.local_points.pop();
    let mut one_point = map();
    one_point.geo_points.truncate(1);
    one_point.local_points.truncate(1);
    let mut nameless = map();
    nameless.coordinate_system = CoordinateSystem::default();
    let mut odd_unit = map();
    odd_unit.display_units = Some(["M".into(), "SQ M".into(), "DEG".into()]);
    let mut infinite = map();
    infinite.geo_points[0][0] = f64::INFINITY;
    let cases = vec![
        (
            "empty box",
            Viewport {
                bbox: [5.0, 5.0, 5.0, 9.0],
                ..plain.clone()
            },
        ),
        ("units", with(Measure::Rectilinear(no_units))),
        ("factor", with(Measure::Rectilinear(zero_factor))),
        ("precision", with(Measure::Rectilinear(bad_precision))),
        ("uneven points", with(Measure::Geospatial(uneven))),
        ("one point", with(Measure::Geospatial(one_point))),
        ("no system", with(Measure::Geospatial(nameless))),
        ("unit name", with(Measure::Geospatial(odd_unit))),
        ("infinite", with(Measure::Geospatial(infinite))),
        (
            "ragged point data",
            Viewport {
                point_data: Some(PointData {
                    names: vec!["LAT".into(), "LON".into()],
                    points: vec![vec![Some(1.0)]],
                }),
                ..plain.clone()
            },
        ),
        (
            "nameless point data",
            Viewport {
                point_data: Some(PointData::default()),
                ..plain.clone()
            },
        ),
    ];
    for (label, viewport) in cases {
        let error = write_viewports(&mut doc, 0, &[viewport]).unwrap_err();
        assert!(matches!(error, OpsError::Invalid(_)), "{label}: {error}");
    }
    assert!(write_viewports(&mut doc, 3, &[]).is_err());
    assert_eq!(read_viewports(&doc, 0).unwrap().len(), 0);
}

fn extension_levels(doc: &Document<'_>) -> Vec<i64> {
    let mut levels: Vec<i64> = read_extensions(doc).iter().map(|e| e.level).collect();
    levels.sort_unstable();
    levels
}

/// The revision an extension is declared with, as the registry of
/// extensions spells it.
fn extension_revision(doc: &Document<'_>, level: i64) -> Option<String> {
    let extensions = read_extensions(doc);
    let found = extensions.iter().find(|e| e.level == level)?;
    found.revision.clone()
}

#[test]
fn models_and_rich_media_round_trip_as_data() {
    let mut doc = pages("2.0", 2);
    let model: Vec<u8> = (0..5_000_u32).flat_map(u32::to_le_bytes).collect();
    let options = Model3DOptions {
        description: Some("A gear wheel é".into()),
        views: vec!["Front".into(), "Exploded".into()],
        activation: Activation::PageVisible,
    };
    let prc = add_3d_annotation(
        &mut doc,
        0,
        [50.0, 400.0, 350.0, 700.0],
        &model,
        &ModelFormat::Prc,
        &options,
    )
    .unwrap();
    assert_eq!(extension_levels(&doc).len(), 0, "PRC needs no extension");
    let step_options = Model3DOptions::default();
    let step = add_3d_annotation(
        &mut doc,
        0,
        [50.0, 50.0, 350.0, 350.0],
        b"ISO-10303-21;",
        &ModelFormat::Step,
        &step_options,
    )
    .unwrap();
    let video = RichMediaSpec {
        assets: vec![
            AssetData {
                name: "clip.mp4",
                data: b"\x00\x00\x00\x18ftypmp42 not a real film",
                mime_type: "video/mp4",
            },
            AssetData {
                name: "captions.vtt",
                data: b"WEBVTT",
                mime_type: "text/vtt",
            },
        ],
        content: MediaContent::Video,
        scene: None,
        description: Some("A short film".into()),
        activation: Activation::Explicit,
    };
    let film = add_rich_media_annotation(&mut doc, 1, [50.0, 400.0, 350.0, 600.0], &video).unwrap();
    let gltf = RichMediaSpec {
        assets: vec![AssetData {
            name: "part.glb",
            data: b"glTF\x02\x00\x00\x00",
            mime_type: "model/gltf-binary",
        }],
        content: MediaContent::Model,
        scene: Some(1),
        description: None,
        activation: Activation::PageOpen,
    };
    add_rich_media_annotation(&mut doc, 1, [50.0, 50.0, 350.0, 350.0], &gltf).unwrap();
    add_projection_annotation(&mut doc, 1, [400.0, 50.0, 420.0, 70.0], "Check this edge").unwrap();
    export(&doc, "media.pdf");
    assert_eq!(model_errors(&doc), Vec::<String>::new());

    let saved = reload(&doc);
    // STEP and glTF are declared as extensions, once each.
    assert_eq!(extension_levels(&saved), [24064, 32007]);
    assert_eq!(extension_revision(&saved, 24064).as_deref(), Some("1:2023"));
    assert_eq!(extension_revision(&saved, 32007).as_deref(), Some("1:2024"));
    let media = list_media(&saved);
    assert_eq!(media.len(), 5);
    let pages_of: Vec<usize> = media.iter().map(|m| m.page).collect();
    assert_eq!(pages_of, [0, 0, 1, 1, 1]);

    let MediaKind::Model3D(first) = &media[0].kind else {
        panic!("a 3D annotation");
    };
    assert_eq!(first.format, Some(ModelFormat::Prc));
    assert_eq!(first.activation, Activation::PageVisible);
    let views: Vec<&str> = first.views.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(views, ["Front", "Exploded"]);
    assert!(
        first.stored_bytes > 0 && first.stored_bytes < model.len(),
        "stored compressed"
    );
    assert_eq!(media[0].description.as_deref(), Some("A gear wheel é"));
    assert_eq!(media[0].rect, [50.0, 400.0, 350.0, 700.0]);
    assert_eq!(model_data(&saved, media[0].id.unwrap()).unwrap(), model);

    let MediaKind::Model3D(second) = &media[1].kind else {
        panic!("a 3D annotation");
    };
    assert_eq!(second.format, Some(ModelFormat::Step));
    assert_eq!(second.activation, Activation::Explicit);
    assert_eq!(
        model_data(&saved, media[1].id.unwrap()).unwrap(),
        b"ISO-10303-21;"
    );

    let MediaKind::RichMedia(film_read) = &media[2].kind else {
        panic!("rich media");
    };
    let assets: Vec<(&str, Option<&str>, Option<u64>)> = film_read
        .assets
        .iter()
        .map(|a| (a.name.as_str(), a.mime_type.as_deref(), a.size))
        .collect();
    assert_eq!(
        assets,
        [
            ("captions.vtt", Some("text/vtt"), Some(6)),
            ("clip.mp4", Some("video/mp4"), Some(28))
        ]
    );
    assert_eq!(film_read.instances.len(), 1);
    assert_eq!(film_read.instances[0].content, MediaContent::Video);
    assert_eq!(film_read.instances[0].asset.as_deref(), Some("clip.mp4"));
    assert_eq!(film_read.activation, Activation::Explicit);
    assert_eq!(
        asset_data(&saved, media[2].id.unwrap(), "captions.vtt").unwrap(),
        b"WEBVTT"
    );
    assert!(asset_data(&saved, media[2].id.unwrap(), "missing").is_err());

    let MediaKind::RichMedia(gltf_read) = &media[3].kind else {
        panic!("rich media");
    };
    assert_eq!(gltf_read.instances[0].content, MediaContent::Model);
    assert_eq!(gltf_read.instances[0].scene, Some(1));
    assert_eq!(gltf_read.activation, Activation::PageOpen);

    assert_eq!(media[4].kind, MediaKind::Projection);
    assert_eq!(media[4].description.as_deref(), Some("Check this edge"));

    // Every created annotation carries an appearance and is printed.
    for item in &media {
        let annotation = saved.get_dictionary(item.id.unwrap()).unwrap();
        let normal = annotation
            .get(b"AP")
            .unwrap()
            .as_dict()
            .unwrap()
            .get(b"N")
            .unwrap();
        assert!(saved.dereference(normal).as_stream().is_ok());
        assert_eq!(annotation.get(b"F").unwrap().as_i64().unwrap(), 4);
    }
    // The wrong kind of annotation gives a clear error.
    assert!(model_data(&saved, film).is_err());
    assert!(asset_data(&saved, prc, "x").is_err());
    assert!(model_data(&saved, step).is_ok());
}

#[test]
fn media_reads_other_layouts() {
    // A 3D annotation that reaches its model through a reference
    // dictionary, with a measurement on a view, written straight into the
    // page's annotation list.
    let mut doc = pages("1.7", 1);
    let stream = pdfc_core::Stream::new(
        dict([
            ("Type", name("3D")),
            ("Subtype", name("U3D")),
            (
                "VA",
                Object::Array(vec![Object::Dictionary(dict([
                    ("XN", Object::string_literal("Top")),
                    ("IN", Object::string_literal("top_view")),
                    (
                        "MA",
                        Object::Array(vec![Object::Dictionary(dict([
                            ("Type", name("3DMeasure")),
                            ("Subtype", name("LD3")),
                            ("TRL", Object::string_literal("Width")),
                            ("V", Object::Real(12.5)),
                            ("U", Object::string_literal("mm")),
                            ("UT", Object::string_literal("check")),
                        ]))]),
                    ),
                ]))]),
            ),
        ]),
        b"U3D\0model".to_vec(),
    );
    let model: ObjectId = doc.add_object(stream);
    let annotation = dict([
        ("Type", name("Annot")),
        ("Subtype", name("3D")),
        (
            "Rect",
            Object::Array(vec![
                Object::Integer(300),
                Object::Integer(300),
                Object::Integer(100),
                Object::Integer(100),
            ]),
        ),
        (
            "3DD",
            Object::Dictionary(dict([
                ("Type", name("3DRef")),
                ("3DD", Object::Reference(model)),
            ])),
        ),
        ("3DA", Object::Dictionary(dict([("A", name("PO"))]))),
    ]);
    let other = dict([("Type", name("Annot")), ("Subtype", name("Link"))]);
    let page = doc.page_ids()[0];
    doc.get_dictionary_mut(page).unwrap().set(
        "Annots",
        Object::Array(vec![
            Object::Dictionary(other),
            Object::Dictionary(annotation),
        ]),
    );
    let media = list_media(&doc);
    assert_eq!(media.len(), 1);
    assert_eq!(media[0].id, None);
    assert_eq!(media[0].rect, [100.0, 100.0, 300.0, 300.0]);
    let MediaKind::Model3D(read) = &media[0].kind else {
        panic!("a 3D annotation");
    };
    assert_eq!(read.format, Some(ModelFormat::U3D));
    assert_eq!(read.activation, Activation::PageOpen);
    assert_eq!(read.views[0].internal_name.as_deref(), Some("top_view"));
    let measurement = &read.views[0].measurements[0];
    assert_eq!(measurement.kind, "LD3");
    assert_eq!(measurement.name.as_deref(), Some("Width"));
    assert_eq!(measurement.value, Some(12.5));
    assert_eq!(measurement.unit.as_deref(), Some("mm"));
    assert_eq!(measurement.text.as_deref(), Some("check"));

    // U3D and PRC models are allowed below PDF 2.0, next to what is there.
    let id = add_3d_annotation(
        &mut doc,
        0,
        [10.0, 10.0, 50.0, 50.0],
        b"model",
        &ModelFormat::U3D,
        &Model3DOptions::default(),
    )
    .unwrap();
    assert_eq!(list_media(&doc).len(), 2);
    assert_eq!(model_data(&doc, id).unwrap(), b"model");
}

#[test]
fn media_refuses_bad_requests() {
    let rect = [10.0, 10.0, 100.0, 100.0];
    let options = Model3DOptions::default();
    let mut old = pages("1.7", 1);
    let error =
        add_3d_annotation(&mut old, 0, rect, b"x", &ModelFormat::Step, &options).unwrap_err();
    assert!(matches!(error, OpsError::Unsupported(_)), "{error}");
    let film = RichMediaSpec {
        assets: vec![AssetData {
            name: "a.mp4",
            data: b"x",
            mime_type: "video/mp4",
        }],
        content: MediaContent::Video,
        scene: None,
        description: None,
        activation: Activation::Explicit,
    };
    assert!(matches!(
        add_rich_media_annotation(&mut old, 0, rect, &film).unwrap_err(),
        OpsError::Unsupported(_)
    ));
    assert!(matches!(
        add_projection_annotation(&mut old, 0, rect, "x").unwrap_err(),
        OpsError::Unsupported(_)
    ));
    assert_eq!(list_media(&old).len(), 0);

    let mut doc = pages("2.0", 1);
    assert!(add_3d_annotation(&mut doc, 0, rect, b"", &ModelFormat::U3D, &options).is_err());
    assert!(add_3d_annotation(&mut doc, 4, rect, b"x", &ModelFormat::U3D, &options).is_err());
    assert!(
        add_3d_annotation(
            &mut doc,
            0,
            [5.0, 5.0, 5.0, 9.0],
            b"x",
            &ModelFormat::U3D,
            &options
        )
        .is_err()
    );
    let odd = ModelFormat::Other("my format".into());
    assert!(add_3d_annotation(&mut doc, 0, rect, b"x", &odd, &options).is_err());
    let bad_specs = [
        RichMediaSpec {
            assets: Vec::new(),
            ..film.clone()
        },
        RichMediaSpec {
            assets: vec![film.assets[0], film.assets[0]],
            ..film.clone()
        },
        RichMediaSpec {
            assets: vec![AssetData {
                mime_type: "video",
                ..film.assets[0]
            }],
            ..film.clone()
        },
        RichMediaSpec {
            assets: vec![AssetData {
                data: b"",
                ..film.assets[0]
            }],
            ..film.clone()
        },
        RichMediaSpec {
            scene: Some(-1),
            ..film.clone()
        },
    ];
    for spec in bad_specs {
        assert!(
            add_rich_media_annotation(&mut doc, 0, rect, &spec).is_err(),
            "{spec:?}"
        );
    }
    assert_eq!(list_media(&doc).len(), 0);
    assert_eq!(extension_levels(&doc).len(), 0);
}

#[test]
fn readers_survive_damaged_files() {
    let mut doc = pages("2.0", 1);
    let viewport = Viewport {
        bbox: [0.0, 0.0, 100.0, 100.0],
        name: Some("Map".into()),
        measure: Some(Measure::Geospatial(map())),
        point_data: Some(PointData {
            names: vec!["LAT".into(), "LON".into()],
            points: vec![vec![Some(1.0), Some(2.0)]],
        }),
    };
    let plan = Viewport {
        bbox: [100.0, 0.0, 200.0, 100.0],
        measure: Some(Measure::Rectilinear(scale())),
        ..Viewport::default()
    };
    write_viewports(&mut doc, 0, &[viewport, plan]).unwrap();
    let options = Model3DOptions {
        views: vec!["A".into()],
        ..Model3DOptions::default()
    };
    let model = add_3d_annotation(
        &mut doc,
        0,
        [0.0, 0.0, 50.0, 50.0],
        b"model",
        &ModelFormat::Prc,
        &options,
    )
    .unwrap();
    let film = RichMediaSpec {
        assets: vec![AssetData {
            name: "a.mp4",
            data: b"film",
            mime_type: "video/mp4",
        }],
        content: MediaContent::Video,
        scene: None,
        description: None,
        activation: Activation::Explicit,
    };
    let rich = add_rich_media_annotation(&mut doc, 0, [50.0, 0.0, 99.0, 50.0], &film).unwrap();
    let bytes = doc.save();
    let mut rng = Rng::new(0x3d_3d);
    let mut loaded = 0_usize;
    for _ in 0..600 {
        let damaged = mutate(&bytes, &mut rng);
        let Ok(doc) = Document::load(&damaged) else {
            continue;
        };
        loaded += 1;
        let _ = read_viewports(&doc, 0);
        let _ = list_media(&doc);
        let _ = model_data(&doc, model);
        let _ = asset_data(&doc, rich, "a.mp4");
    }
    assert!(loaded > 100, "only {loaded} damaged files loaded");
}

fn full_view() -> View {
    let anchor = |at, part: &str| Anchor {
        at,
        part: Some(part.into()),
    };
    let measurement = |measured, name: &str| Measurement {
        measured,
        name: Some(name.into()),
        text: Some("checked \u{2713}".into()),
        text_at: [1.0, 2.0, 3.0],
        text_along: [1.0, 0.0, 0.0],
        text_up: [0.0, 0.0, 1.0],
        text_size: Some(10.5),
        color: Some([1.0, 0.5, 0.0]),
        precision: Some(2),
    };
    let millimetres = |value| (value, "mm".to_owned());
    let placement = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 5.5, -2.0, 40.0];
    let glass = RenderMode {
        edge_color: Some([0.0, 0.0, 0.25]),
        face_color: Some([1.0; 3]),
        opacity: Some(0.25),
        crease: Some(30.0),
        ..RenderMode::new(RenderStyle::TransparentWireframe)
    };
    View {
        name: "Cut open".into(),
        internal_name: Some("cut".into()),
        camera: Some(Camera {
            to_world: placement,
            orbit: Some(40.0),
            projection: Projection::Perspective {
                angle: 30.0,
                near: 0.5,
            },
        }),
        background: Some([0.5, 0.75, 1.0]),
        render_mode: Some(RenderMode::new(RenderStyle::ShadedIllustration)),
        lighting: Some(Lighting::Cad),
        sections: vec![
            CrossSection {
                center: [1.0, 0.0, 2.0],
                across: Axis::Y,
                turns: [15.0, -30.0],
                plane_visible: false,
                plane: Some(([0.0, 1.0, 0.0], 0.5)),
                cut_visible: true,
                cut_color: Some([1.0, 0.0, 0.0]),
                spares_transparent: true,
                closed: true,
            },
            CrossSection::default(),
        ],
        nodes: vec![Node {
            name: "Lid".into(),
            opacity: Some(0.5),
            visible: Some(true),
            placement: Some(placement),
            render_mode: Some(glass),
        }],
        restore_nodes: true,
        measurements: vec![
            measurement(
                Measured::Distance {
                    from: anchor([0.0; 3], "Lid"),
                    to: anchor([12.5, 0.0, 0.0], "Box"),
                    along: None,
                    value: millimetres(12.5),
                },
                "width",
            ),
            measurement(
                Measured::Distance {
                    from: anchor([0.0; 3], "Lid"),
                    to: anchor([12.5, 3.0, 0.0], "Box"),
                    along: Some([0.0, 1.0, 0.0]),
                    value: millimetres(12.5),
                },
                "gap",
            ),
            measurement(
                Measured::Angle {
                    from: anchor([0.0; 3], "Lid"),
                    to: anchor([1.0, 0.0, 0.0], "Box"),
                    directions: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                    degrees: 90.0,
                },
                "corner",
            ),
            measurement(
                Measured::Radius {
                    center: [0.0; 3],
                    edge: anchor([4.0, 0.0, 0.0], "Hole"),
                    arc: Some([[0.0, 4.0, 0.0], [0.0, -4.0, 0.0]]),
                    value: millimetres(8.0),
                    diameter: true,
                },
                "hole",
            ),
        ],
    }
}

#[test]
fn views_of_a_model_round_trip() {
    let mut doc = pages("2.0", 1);
    let options = Model3DOptions {
        views: vec!["Front".into()],
        ..Model3DOptions::default()
    };
    let rect = [50.0, 50.0, 350.0, 350.0];
    let model = add_3d_annotation(&mut doc, 0, rect, b"U3D", &ModelFormat::U3D, &options).unwrap();
    let front = View {
        name: "Front".into(),
        ..View::default()
    };
    assert_eq!(
        read_views(&doc, model).unwrap(),
        std::slice::from_ref(&front)
    );
    let comment = Measurement {
        measured: Measured::Comment(Anchor::default()),
        name: None,
        text: Some("Here".into()),
        text_at: [9.0; 3],
        // A comment keeps no directions; these are what is read for it.
        text_along: [1.0, 0.0, 0.0],
        text_up: [0.0, 1.0, 0.0],
        text_size: None,
        color: None,
        precision: None,
    };
    let flat = View {
        camera: Some(Camera {
            to_world: [0.0; 12],
            orbit: None,
            projection: Projection::Orthographic(2.5),
        }),
        measurements: vec![comment],
        ..front.clone()
    };
    let views = [full_view(), front.clone(), flat];
    set_views(&mut doc, model, &views).unwrap();
    assert_eq!(model_errors(&doc), Vec::<String>::new());
    export(&doc, "views.pdf");
    let mut back = reload(&doc);
    assert_eq!(read_views(&back, model).unwrap(), views);
    set_views(&mut back, model, &[]).unwrap();
    assert_eq!(read_views(&back, model).unwrap(), []);

    // Out of range, or new in PDF 2.0.
    let spoiled: [fn(&mut View); 9] = [
        |view| view.name.clear(),
        |view| view.background = Some([2.0, 0.0, 0.0]),
        |view| view.camera.as_mut().unwrap().to_world[3] = f64::NAN,
        |view| {
            view.camera.as_mut().unwrap().projection = Projection::Perspective {
                angle: 30.0,
                near: 0.0,
            }
        },
        |view| view.camera.as_mut().unwrap().orbit = Some(-1.0),
        |view| view.nodes[0].opacity = Some(1.5),
        |view| view.sections[0].plane = Some(([0.0; 3], -1.0)),
        |view| view.measurements[0].text_size = Some(0.0),
        |view| view.measurements[1].text_at[0] = f64::INFINITY,
    ];
    for spoil in spoiled {
        let mut view = full_view();
        spoil(&mut view);
        let refused = set_views(&mut back, model, &[view]);
        assert!(matches!(refused, Err(OpsError::Invalid(_))), "{refused:?}");
    }
    let mut old = pages("1.7", 1);
    let model = add_3d_annotation(&mut old, 0, rect, b"U3D", &ModelFormat::U3D, &options).unwrap();
    let refused = set_views(&mut old, model, &[full_view()]);
    assert!(matches!(refused, Err(OpsError::Unsupported(_))));
    let mut plain = full_view();
    plain.measurements.clear();
    plain.nodes[0].render_mode = None;
    plain.sections.truncate(1);
    plain.sections[0].spares_transparent = false;
    plain.sections[0].closed = false;
    set_views(&mut old, model, std::slice::from_ref(&plain)).unwrap();
    assert_eq!(read_views(&reload(&old), model).unwrap(), [plain]);
    assert_eq!(model_errors(&old), Vec::<String>::new());

    // Damage is read as far as it makes sense.
    let mut rng = Rng::new(7);
    let bytes = doc.save();
    for _ in 0..300 {
        if let Ok(damaged) = Document::load(&mutate(&bytes, &mut rng)) {
            let _ = read_views(&damaged, model);
        }
    }
}

#[test]
fn an_action_sends_a_command_to_rich_media() {
    let mut doc = pages("2.0", 1);
    let spec = RichMediaSpec {
        assets: vec![AssetData {
            name: "clip.mp4",
            data: b"film",
            mime_type: "video/mp4",
        }],
        content: MediaContent::Video,
        scene: None,
        description: None,
        activation: Activation::default(),
    };
    let rect = [50.0, 50.0, 350.0, 350.0];
    let film = add_rich_media_annotation(&mut doc, 0, rect, &spec).unwrap();
    let arguments = [
        CommandArgument::Text("caf\u{e9}".into()),
        CommandArgument::Number(2.5),
        CommandArgument::Flag(true),
    ];
    let action = rich_media_command_action(&doc, film, "seek", &arguments).unwrap();
    let root = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
    doc.get_dictionary_mut(root)
        .unwrap()
        .set("OpenAction", action);
    assert_eq!(model_errors(&doc), Vec::<String>::new());
    let back = reload(&doc);
    let action = back.catalog().unwrap().get_deref(b"OpenAction", &back);
    let action = action.unwrap().as_dict().unwrap();
    let read = rich_media_command(&back, action).unwrap();
    assert_eq!(read, (film, "seek".to_owned(), arguments.to_vec()));
    assert!(rich_media_command_action(&doc, film, "", &[]).is_err());
    assert!(rich_media_command_action(&doc, root, "seek", &[]).is_err());
}
