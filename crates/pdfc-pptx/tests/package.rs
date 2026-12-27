//! Structural checks of written packages: well-formed XML, content types
//! for every part, resolvable relationships, unique ids.
#![allow(
    clippy::unreadable_literal,
    clippy::case_sensitive_file_extension_comparisons,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    missing_docs
)]

mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::{check_well_formed, kitchen_sink, parts};
use pdfc_pptx::*;

/// Values of `attr="..."` in `xml`, in order.
fn attr_values<'a>(xml: &'a str, attr: &str) -> Vec<&'a str> {
    let needle = format!(" {attr}=\"");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(p) = rest.find(&needle) {
        let v = &rest[p + needle.len()..];
        let end = v.find('"').unwrap();
        out.push(&v[..end]);
        rest = &v[end..];
    }
    out
}

/// Resolves a relative target against the folder of `source` part.
fn resolve(source: &str, target: &str) -> String {
    let dir = source.rsplit_once('/').map_or("", |(d, _)| d);
    let mut segs: Vec<&str> = if dir.is_empty() {
        Vec::new()
    } else {
        dir.split('/').collect()
    };
    for seg in target.split('/') {
        match seg {
            ".." => {
                segs.pop();
            }
            "." | "" => {}
            s => segs.push(s),
        }
    }
    segs.join("/")
}

fn check_package(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let parts = parts(bytes);
    for (name, data) in &parts {
        let is_xml = name.ends_with(".xml") || name.ends_with(".rels") || name.ends_with(".svg");
        if is_xml {
            let text = std::str::from_utf8(data).unwrap_or_else(|_| panic!("{name} is not UTF-8"));
            check_well_formed(text).unwrap_or_else(|e| panic!("{name}: {e}"));
        }
    }
    let types = std::str::from_utf8(&parts["[Content_Types].xml"]).unwrap();
    let overrides: BTreeSet<&str> = attr_values(types, "PartName").into_iter().collect();
    let defaults: BTreeSet<&str> = attr_values(types, "Extension").into_iter().collect();
    for name in parts.keys().filter(|n| *n != "[Content_Types].xml") {
        let ext = name.rsplit('.').next().unwrap();
        let has_override = overrides.contains(format!("/{name}").as_str());
        assert!(
            has_override || defaults.contains(ext),
            "no content type for {name}"
        );
        if ext == "xml" && !name.ends_with(".rels") {
            assert!(has_override, "XML part {name} needs an override");
        }
    }
    for o in &overrides {
        assert!(parts.contains_key(&o[1..]), "override for missing part {o}");
    }
    for (name, data) in parts.iter().filter(|(n, _)| n.ends_with(".rels")) {
        let rels = std::str::from_utf8(data).unwrap();
        let source = name
            .replace("_rels/", "")
            .trim_end_matches(".rels")
            .to_owned();
        let ids = attr_values(rels, "Id");
        let unique: BTreeSet<_> = ids.iter().collect();
        assert_eq!(unique.len(), ids.len(), "duplicate ids in {name}");
        let modes = rels.split("<Relationship ").skip(1);
        for (target, rel) in attr_values(rels, "Target").into_iter().zip(modes) {
            if rel.contains("TargetMode=\"External\"") {
                continue;
            }
            let resolved = resolve(&source, target);
            assert!(
                parts.contains_key(&resolved),
                "{name}: target {target} -> {resolved} missing"
            );
        }
        // Every r:id / r:embed used by the source part is declared.
        if let Some(src) = parts.get(&source) {
            let xml = std::str::from_utf8(src).unwrap();
            for used in attr_values(xml, "r:id")
                .into_iter()
                .chain(attr_values(xml, "r:embed"))
            {
                assert!(ids.contains(&used), "{source} uses undeclared {used}");
            }
        }
    }
    for (name, data) in parts
        .iter()
        .filter(|(n, _)| n.starts_with("ppt/slides/slide"))
    {
        let xml = std::str::from_utf8(data).unwrap();
        let ids: Vec<&str> = attr_values(xml, "id")
            .into_iter()
            .filter(|v| v.parse::<u32>().is_ok())
            .collect();
        let unique: BTreeSet<_> = ids.iter().collect();
        assert_eq!(unique.len(), ids.len(), "duplicate shape ids in {name}");
    }
    parts
}

#[test]
fn kitchen_sink_is_a_consistent_package() {
    let pres = kitchen_sink();
    let bytes = pres.write().unwrap();
    if let Some(dir) = std::env::var_os("PPTX_OUT") {
        std::fs::write(std::path::Path::new(&dir).join("kitchen_sink.pptx"), &bytes).unwrap();
    }
    let parts = check_package(&bytes);
    let slides = parts
        .keys()
        .filter(|n| n.starts_with("ppt/slides/slide"))
        .count();
    assert_eq!(slides, pres.slides().len());
    assert!(pres.slides().len() > 9, "the long table should page");
    // The duplicate image is stored once; the SVG has a PNG fallback.
    let media: Vec<_> = parts
        .keys()
        .filter(|n| n.starts_with("ppt/media/"))
        .collect();
    assert_eq!(media.len(), 4, "{media:?}");
    assert!(parts.contains_key("ppt/charts/chart7.xml"));
    assert!(parts.contains_key("ppt/embeddings/workbook7.xlsx"));
    let book = pdfc_zip::ZipArchive::new(&parts["ppt/embeddings/workbook1.xlsx"]).unwrap();
    assert!(book.by_name("xl/worksheets/sheet1.xml").is_some());
    let pres_xml = std::str::from_utf8(&parts["ppt/presentation.xml"]).unwrap();
    assert!(pres_xml.contains("p14:section name=\"Intro\""));
    assert!(pres_xml.contains("cx=\"12192000\" cy=\"6858000\""));
    let core = std::str::from_utf8(&parts["docProps/core.xml"]).unwrap();
    assert!(core.contains("Kitchen &lt;sink&gt; &amp; \"friends\""));
    assert!(core.contains("2026-12-01T09:30:00Z"));
    let s1 = std::str::from_utf8(&parts["ppt/slides/slide1.xml"]).unwrap();
    assert!(s1.contains("type=\"slidenum\""));
    assert!(!s1.contains('\u{1}'));
}

#[test]
fn empty_presentation_is_valid() {
    let parts = check_package(&Presentation::new().write().unwrap());
    assert!(!parts.keys().any(|n| n.starts_with("ppt/slides/")));
}

#[test]
fn every_preset_shape_is_written() {
    let mut pres = Presentation::new();
    for chunk in ShapeType::ALL.chunks(40) {
        let mut slide = Slide::new();
        for (i, kind) in chunk.iter().enumerate() {
            let rect = Rect::inches(
                0.2 + (i % 8) as f64 * 1.2,
                0.2 + (i / 8) as f64 * 1.1,
                1.0,
                0.9,
            );
            slide.add_shape(
                Shape::new(*kind, rect)
                    .fill(Fill::solid(Color::from_u32(0x5B9BD5)))
                    .text(kind.as_str()),
            );
        }
        pres.add_slide(slide).unwrap();
    }
    let parts = check_package(&pres.write().unwrap());
    let all: String = parts
        .iter()
        .filter(|(n, _)| n.starts_with("ppt/slides/s"))
        .map(|(_, d)| String::from_utf8_lossy(d).into_owned())
        .collect();
    for kind in ShapeType::ALL {
        assert!(all.contains(&format!("prst=\"{}\"", kind.as_str())));
    }
}

#[test]
fn stored_and_deflated_packages_hold_the_same_parts() {
    let pres = kitchen_sink();
    let stored = pres
        .write_with(&WriteOptions {
            compression: Compression::Stored,
        })
        .unwrap();
    let deflated = pres.write().unwrap();
    assert!(deflated.len() < stored.len());
    assert_eq!(parts(&stored), parts(&deflated));
}

#[test]
fn output_is_deterministic() {
    assert_eq!(
        kitchen_sink().write().unwrap(),
        kitchen_sink().write().unwrap()
    );
}
