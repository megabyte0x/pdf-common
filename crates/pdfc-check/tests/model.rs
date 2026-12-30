//! The checker against small documents built by hand: every kind of finding,
//! and the shapes that must not raise one.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use pdfc_check::{Finding, Kind, Options, Report, Severity, check};
use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};

fn name(text: &str) -> Object<'static> {
    Object::name(text)
}

fn string(text: &str) -> Object<'static> {
    Object::String(text.as_bytes().to_vec(), StringFormat::Literal)
}

fn dict<const N: usize>(entries: [(&str, Object<'static>); N]) -> Dictionary<'static> {
    Dictionary::from_iter(entries)
}

fn numbers(values: &[i64]) -> Object<'static> {
    Object::Array(values.iter().map(|value| Object::Integer(*value)).collect())
}

struct Sample {
    doc: Document<'static>,
    catalog: ObjectId,
    pages: ObjectId,
    page: ObjectId,
}

/// One page with a line of text in an embedded-style font description.
fn sample(version: &str) -> Sample {
    let mut doc = Document::with_version(version);
    let pages = doc.new_object_id();
    let descriptor = doc.add_object(dict([
        ("Type", name("FontDescriptor")),
        ("FontName", name("Helvetica")),
        ("Flags", Object::Integer(32)),
        ("FontBBox", numbers(&[-166, -225, 1000, 931])),
        ("ItalicAngle", Object::Integer(0)),
        ("Ascent", Object::Integer(718)),
        ("Descent", Object::Integer(-207)),
        ("CapHeight", Object::Integer(718)),
        ("StemV", Object::Integer(88)),
    ]));
    let font = doc.add_object(dict([
        ("Type", name("Font")),
        ("Subtype", name("Type1")),
        ("BaseFont", name("Helvetica")),
        ("FirstChar", Object::Integer(32)),
        ("LastChar", Object::Integer(33)),
        ("Widths", numbers(&[278, 278])),
        ("FontDescriptor", Object::Reference(descriptor)),
        ("Encoding", name("WinAnsiEncoding")),
    ]));
    let content = doc.add_object(Stream::new(
        Dictionary::new(),
        b"BT /F1 12 Tf (Hi) Tj ET".to_vec(),
    ));
    let page = doc.add_object(dict([
        ("Type", name("Page")),
        ("Parent", Object::Reference(pages)),
        ("MediaBox", numbers(&[0, 0, 300, 200])),
        (
            "Resources",
            Object::Dictionary(dict([(
                "Font",
                Object::Dictionary(dict([("F1", Object::Reference(font))])),
            )])),
        ),
        ("Contents", Object::Reference(content)),
    ]));
    doc.objects.insert(
        pages,
        Object::Dictionary(dict([
            ("Type", name("Pages")),
            ("Kids", Object::Array(vec![Object::Reference(page)])),
            ("Count", Object::Integer(1)),
        ])),
    );
    let catalog = doc.add_object(dict([
        ("Type", name("Catalog")),
        ("Pages", Object::Reference(pages)),
    ]));
    doc.trailer.set("Root", catalog);
    doc.trailer.set("Size", i64::from(doc.max_id) + 1);
    let id = Object::String(vec![7; 16], StringFormat::Hexadecimal);
    doc.trailer.set("ID", Object::Array(vec![id.clone(), id]));
    Sample {
        doc,
        catalog,
        pages,
        page,
    }
}

fn errors(report: &Report) -> Vec<String> {
    report
        .findings
        .iter()
        .filter(|finding| finding.kind.severity() == Severity::Error)
        .map(ToString::to_string)
        .collect()
}

fn only(report: &Report, kind: Kind) -> &Finding {
    let found: Vec<_> = report
        .findings
        .iter()
        .filter(|finding| finding.kind == kind)
        .collect();
    assert_eq!(found.len(), 1, "{kind:?} in {:#?}", report.findings);
    assert_eq!(report.count(kind), 1);
    found[0]
}

#[test]
fn a_sound_document_has_no_findings() {
    for version in ["2.0", "1.7", "1.4"] {
        let sample = sample(version);
        let report = check(&sample.doc, &Options::default());
        assert_eq!(report.findings, Vec::new(), "{version}");
        assert!(report.conforms());
        assert_eq!(
            report.version,
            (version.as_bytes()[0] - b'0', version.as_bytes()[2] - b'0')
        );
        // Trailer, ID, catalog, page tree, kids, page, resources, font map,
        // font, widths, descriptor, content stream.
        assert_eq!(report.objects_checked, 12, "{version}");
        assert!(report.keys_checked >= 35, "{}", report.keys_checked);
        assert!(!report.stopped_early);
    }
}

#[test]
fn every_kind_of_finding() {
    // A required key is missing.
    let mut s = sample("2.0");
    s.doc.get_dictionary_mut(s.catalog).unwrap().remove(b"Type");
    let finding = only(&check(&s.doc, &Options::default()), Kind::MissingKey).clone();
    assert_eq!(
        (
            finding.definition,
            finding.key.as_str(),
            finding.path.as_str()
        ),
        ("Catalog", "Type", "trailer/Root")
    );
    assert_eq!(finding.object, Some(s.catalog));
    assert_eq!(
        finding.to_string(),
        format!(
            "missing key: trailer/Root/Type (Catalog, object {} 0): Catalog requires the key Type",
            s.catalog.0
        )
    );

    // A value of the wrong type.
    let mut s = sample("2.0");
    s.doc
        .get_dictionary_mut(s.pages)
        .unwrap()
        .set("Count", name("One"));
    let report = check(&s.doc, &Options::default());
    let finding = only(&report, Kind::WrongType);
    assert_eq!(
        (finding.definition, finding.key.as_str()),
        ("PageTreeNodeRoot", "Count")
    );
    assert!(
        finding.message.contains("name") && finding.message.contains("integer"),
        "{}",
        finding.message
    );

    // A value outside a closed list, and one that fails a test.
    let mut s = sample("2.0");
    s.doc
        .get_dictionary_mut(s.catalog)
        .unwrap()
        .set("PageLayout", name("Sideways"));
    s.doc.get_dictionary_mut(s.page).unwrap().set("Rotate", 45);
    let report = check(&s.doc, &Options::default());
    assert_eq!(report.count(Kind::ValueNotAllowed), 2);
    assert!(report.findings.iter().any(|f| f.key == "PageLayout"
        && f.message.contains("/Sideways")
        && f.message.contains("SinglePage")));
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.key == "Rotate" && f.message.contains("45"))
    );

    // Written in place where a reference is required, and the reverse.
    let mut s = sample("2.0");
    let pages = s.doc.get_object(s.pages).unwrap().clone();
    s.doc
        .get_dictionary_mut(s.catalog)
        .unwrap()
        .set("Pages", pages);
    let report = check(&s.doc, &Options::default());
    assert_eq!(only(&report, Kind::MustBeIndirect).key, "Pages");
    let mut s = sample("2.0");
    let size = s.doc.add_object(Object::Integer(99));
    s.doc.trailer.set("Size", size);
    let report = check(&s.doc, &Options::default());
    assert_eq!(only(&report, Kind::MustBeDirect).key, "Size");

    // A rule of the model that does not hold: one filter, two parameter sets.
    let mut s = sample("2.0");
    let stream = Stream::new(
        dict([
            ("Filter", Object::Array(vec![name("FlateDecode")])),
            (
                "DecodeParms",
                Object::Array(vec![Object::Null, Object::Null]),
            ),
        ]),
        Vec::new(),
    );
    let stream = s.doc.add_object(stream);
    s.doc
        .get_dictionary_mut(s.page)
        .unwrap()
        .set("Contents", stream);
    let report = check(&s.doc, &Options::default());
    // The rule stands on both keys.
    assert_eq!(report.count(Kind::RuleBroken), 2);
    for key in ["Filter", "DecodeParms"] {
        assert!(report.findings.iter().any(|f| f.kind == Kind::RuleBroken
            && f.key == key
            && f.message.contains("ArrayLength")));
    }

    // An object that is none of the things its key allows.
    let mut s = sample("2.0");
    let annotation = s.doc.add_object(dict([
        ("Type", name("Annot")),
        ("Subtype", name("Hologram")),
        ("Rect", numbers(&[0, 0, 10, 10])),
    ]));
    s.doc
        .get_dictionary_mut(s.page)
        .unwrap()
        .set("Annots", Object::Array(vec![Object::Reference(annotation)]));
    let report = check(&s.doc, &Options::default());
    let finding = only(&report, Kind::NoDefinitionFits);
    assert!(finding.message.contains("AnnotText"), "{}", finding.message);
    assert_eq!(finding.kind.severity(), Severity::Warning);
    assert!(report.conforms());

    // Deprecated in the version of the file, and fine in an older one.
    let mut s = sample("2.0");
    let procset = Object::Array(vec![name("PDF"), name("Text")]);
    let resources = dict([("ProcSet", procset)]);
    s.doc
        .get_dictionary_mut(s.page)
        .unwrap()
        .set("Resources", resources);
    let report = check(&s.doc, &Options::default());
    // The key, and each of its two values.
    assert_eq!(report.count(Kind::Deprecated), 3);
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.key == "ProcSet" && f.message.contains("since PDF 2.0"))
    );
    assert!(report.conforms());
    let older = Options {
        version: Some((1, 7)),
        ..Options::default()
    };
    assert_eq!(check(&s.doc, &older).findings, Vec::new());

    // Newer than the file.
    let mut s = sample("1.4");
    s.doc
        .get_dictionary_mut(s.catalog)
        .unwrap()
        .set("Requirements", Object::Array(Vec::new()));
    let report = check(&s.doc, &Options::default());
    let finding = only(&report, Kind::NewerThanFile);
    assert_eq!(finding.key, "Requirements");
    assert!(finding.message.contains("1.7"), "{}", finding.message);
    assert!(report.conforms());

    // From an extension the file does not declare; fine once it is PDF 2.0.
    let mut s = sample("1.7");
    s.doc
        .get_dictionary_mut(s.catalog)
        .unwrap()
        .set("AF", Object::Array(Vec::new()));
    let report = check(&s.doc, &Options::default());
    let finding = only(&report, Kind::FromExtension);
    assert!(
        finding.message.contains("ISO_19005_3") && finding.message.contains("2.0"),
        "{}",
        finding.message
    );
    assert_eq!(
        check(&s.doc, &Options::pdf20()).count(Kind::FromExtension),
        0
    );

    // A key the model does not have.
    let mut s = sample("2.0");
    s.doc
        .get_dictionary_mut(s.catalog)
        .unwrap()
        .set("XX_Private", 1);
    let report = check(&s.doc, &Options::default());
    assert_eq!(only(&report, Kind::NotInModel).key, "XX_Private");
    assert!(report.conforms());
    assert_eq!(
        (
            report.count_of(Severity::Error),
            report.count_of(Severity::Note)
        ),
        (0, 1)
    );
}

#[test]
fn text_values_the_model_writes_in_quotes_are_compared_without_them() {
    let mut s = sample("2.0");
    let entry = |level: i64, revision: &str, url: &str| {
        dict([
            ("Type", name("DeveloperExtensions")),
            ("BaseVersion", name("2.0")),
            ("ExtensionLevel", Object::Integer(level)),
            ("ExtensionRevision", string(revision)),
            ("URL", string(url)),
        ])
    };
    let set = |s: &mut Sample, entry: Dictionary<'static>| {
        let catalog = s.doc.get_dictionary_mut(s.catalog).unwrap();
        catalog.set("Extensions", dict([("ISO_", Object::Dictionary(entry))]));
    };
    let url = "https://www.iso.org/standard/45880.html";
    set(&mut s, entry(32007, "1:2024", url));
    let sound = check(&s.doc, &Options::default());
    assert!(sound.conforms(), "{:#?}", sound.findings);
    // The right year for another extension is not right for this one.
    set(&mut s, entry(32007, ":2024", url));
    let wrong = check(&s.doc, &Options::default());
    assert_eq!(
        wrong.count(Kind::ValueNotAllowed),
        0,
        "{:#?}",
        wrong.findings
    );
    assert_eq!(wrong.count(Kind::RuleBroken), 1, "{:#?}", wrong.findings);
    set(&mut s, entry(32007, "2024", url));
    let unknown = check(&s.doc, &Options::default());
    assert_eq!(
        unknown.count(Kind::ValueNotAllowed),
        1,
        "{:#?}",
        unknown.findings
    );
}

#[test]
fn an_extension_the_file_declares_is_not_reported() {
    let mut s = sample("1.7");
    let declared = dict([
        ("BaseVersion", name("1.7")),
        ("ExtensionLevel", Object::Integer(3)),
    ]);
    let catalog = s.doc.get_dictionary_mut(s.catalog).unwrap();
    catalog.set("Extensions", dict([("ADBE", Object::Dictionary(declared))]));
    // The key /Collection/Colors comes with Adobe's extension level 3.
    let colors = dict([(
        "Background",
        Object::Array(vec![0.into(), 0.into(), 0.into()]),
    )]);
    catalog.set(
        "Collection",
        dict([
            ("Type", name("Collection")),
            ("Colors", Object::Dictionary(colors)),
        ]),
    );
    let with = check(&s.doc, &Options::default());
    assert_eq!(with.count(Kind::FromExtension), 0, "{:#?}", with.findings);
    s.doc
        .get_dictionary_mut(s.catalog)
        .unwrap()
        .remove(b"Extensions");
    let without = check(&s.doc, &Options::default());
    assert!(without.count(Kind::FromExtension) >= 1);
}

#[test]
fn inherited_and_null_keys() {
    // MediaBox and Resources come from the page tree.
    let mut s = sample("2.0");
    let page = s.doc.get_dictionary_mut(s.page).unwrap();
    let media_box = page.remove(b"MediaBox").unwrap();
    let resources = page.remove(b"Resources").unwrap();
    let pages = s.doc.get_dictionary_mut(s.pages).unwrap();
    pages.set("MediaBox", media_box);
    pages.set("Resources", resources);
    assert_eq!(
        errors(&check(&s.doc, &Options::default())),
        Vec::<String>::new()
    );
    // Without it anywhere, the page lacks a required key.
    s.doc
        .get_dictionary_mut(s.pages)
        .unwrap()
        .remove(b"MediaBox");
    let report = check(&s.doc, &Options::default());
    assert_eq!(only(&report, Kind::MissingKey).key, "MediaBox");
    // A null value and a reference to nothing count as absent.
    let mut s = sample("2.0");
    let catalog = s.doc.get_dictionary_mut(s.catalog).unwrap();
    catalog.set("Lang", Object::Null);
    catalog.set("Outlines", Object::Reference((900, 0)));
    assert_eq!(check(&s.doc, &Options::default()).findings, Vec::new());
    s.doc
        .get_dictionary_mut(s.catalog)
        .unwrap()
        .set("Type", Object::Null);
    assert_eq!(
        only(&check(&s.doc, &Options::default()), Kind::MissingKey).key,
        "Type"
    );
}

#[test]
fn dates_and_bit_flags() {
    let mut s = sample("1.7");
    let info = s.doc.add_object(dict([
        ("CreationDate", string("D:20261230101500+05'30'")),
        ("ModDate", string("yesterday")),
    ]));
    s.doc.trailer.set("Info", info);
    let report = check(&s.doc, &Options::default());
    let finding = only(&report, Kind::ValueNotAllowed);
    assert_eq!(finding.key, "ModDate");
    assert!(finding.message.contains("(yesterday)"));
    for (date, good) in [
        ("D:2026", true),
        ("D:202612", true),
        ("D:20261230101500Z", true),
        ("D:20261230101500-08'00", true),
        ("D:20261230101500Z00'00'", true),
        ("2026-12-30", false),
        ("D:20261", false),
        ("D:2026123010150012", false),
        ("D:20261230 10:15", false),
    ] {
        s.doc
            .get_dictionary_mut(info)
            .unwrap()
            .set("ModDate", string(date));
        assert_eq!(
            check(&s.doc, &Options::default()).count(Kind::ValueNotAllowed),
            usize::from(!good),
            "{date}"
        );
    }

    // Annotation flags: bits 11 to 32 must be clear.
    let mut s = sample("2.0");
    let stream = s.doc.add_object(Stream::new(
        dict([
            ("Type", name("XObject")),
            ("Subtype", name("Form")),
            ("BBox", numbers(&[0, 0, 10, 10])),
            ("Resources", Object::Dictionary(Dictionary::new())),
        ]),
        Vec::new(),
    ));
    let annotation = s.doc.add_object(dict([
        ("Type", name("Annot")),
        ("Subtype", name("Square")),
        ("Rect", numbers(&[0, 0, 10, 10])),
        ("F", Object::Integer(4)),
        (
            "AP",
            Object::Dictionary(dict([("N", Object::Reference(stream))])),
        ),
    ]));
    s.doc
        .get_dictionary_mut(s.page)
        .unwrap()
        .set("Annots", Object::Array(vec![Object::Reference(annotation)]));
    assert_eq!(check(&s.doc, &Options::default()).findings, Vec::new());
    s.doc
        .get_dictionary_mut(annotation)
        .unwrap()
        .set("F", 4 | (1 << 20));
    assert_eq!(
        only(&check(&s.doc, &Options::default()), Kind::RuleBroken).key,
        "F"
    );
    // Since PDF 2.0 an annotation with an area needs an appearance.
    s.doc.get_dictionary_mut(annotation).unwrap().set("F", 4);
    s.doc.get_dictionary_mut(annotation).unwrap().remove(b"AP");
    assert_eq!(
        only(&check(&s.doc, &Options::default()), Kind::MissingKey).key,
        "AP"
    );
    let older = Options {
        version: Some((1, 7)),
        ..Options::default()
    };
    assert_eq!(check(&s.doc, &older).count(Kind::MissingKey), 0);
}

/// A form with a text field merged with its widget, a radio group with one
/// button, and a check box without flags.
fn form() -> Sample {
    let mut s = sample("1.7");
    let appearance = |doc: &mut Document<'static>| {
        doc.add_object(Stream::new(
            dict([
                ("Type", name("XObject")),
                ("Subtype", name("Form")),
                ("BBox", numbers(&[0, 0, 10, 10])),
                ("Resources", Object::Dictionary(Dictionary::new())),
            ]),
            Vec::new(),
        ))
    };
    let normal = appearance(&mut s.doc);
    let text = s.doc.add_object(dict([
        ("Type", name("Annot")),
        ("Subtype", name("Widget")),
        ("Rect", numbers(&[10, 10, 110, 30])),
        ("P", Object::Reference(s.page)),
        ("FT", name("Tx")),
        ("T", string("person")),
        ("V", string("Ada")),
        ("MaxLen", Object::Integer(20)),
        ("Q", Object::Integer(1)),
        (
            "AP",
            Object::Dictionary(dict([("N", Object::Reference(normal))])),
        ),
    ]));
    let (on, off) = (appearance(&mut s.doc), appearance(&mut s.doc));
    let states = dict([
        ("red", Object::Reference(on)),
        ("Off", Object::Reference(off)),
    ]);
    let group = s.doc.new_object_id();
    let button = s.doc.add_object(dict([
        ("Type", name("Annot")),
        ("Subtype", name("Widget")),
        ("Rect", numbers(&[10, 40, 30, 60])),
        ("Parent", Object::Reference(group)),
        ("AS", name("Off")),
        (
            "AP",
            Object::Dictionary(dict([("N", Object::Dictionary(states.clone()))])),
        ),
    ]));
    s.doc.objects.insert(
        group,
        Object::Dictionary(dict([
            ("FT", name("Btn")),
            ("T", string("colour")),
            // Radio (bit 16) and required (bit 2).
            ("Ff", Object::Integer((1 << 15) | 2)),
            ("V", name("Off")),
            ("Kids", Object::Array(vec![Object::Reference(button)])),
        ])),
    );
    let check_box = s.doc.add_object(dict([
        ("Type", name("Annot")),
        ("Subtype", name("Widget")),
        ("Rect", numbers(&[10, 70, 30, 90])),
        ("FT", name("Btn")),
        ("T", string("agree")),
        ("V", name("Off")),
        ("AS", name("Off")),
        (
            "AP",
            Object::Dictionary(dict([("N", Object::Dictionary(states))])),
        ),
    ]));
    let fields = vec![
        Object::Reference(text),
        Object::Reference(group),
        Object::Reference(check_box),
    ];
    let form = dict([
        ("Fields", Object::Array(fields)),
        ("DA", string("/Helv 0 Tf 0 g")),
    ]);
    s.doc
        .get_dictionary_mut(s.catalog)
        .unwrap()
        .set("AcroForm", form);
    let widgets = vec![
        Object::Reference(text),
        Object::Reference(button),
        Object::Reference(check_box),
    ];
    s.doc
        .get_dictionary_mut(s.page)
        .unwrap()
        .set("Annots", Object::Array(widgets));
    s
}

#[test]
fn a_field_merged_with_its_widget_is_both() {
    let s = form();
    let report = check(&s.doc, &Options::default());
    // No key of the field is unknown to the widget or the other way round,
    // the default appearance comes from the form, and the radio group is
    // not taken for a push button.
    assert_eq!(report.findings, Vec::new());
    // A field key with a value of the wrong type is still found on a widget.
    let mut s = form();
    let text = s
        .doc
        .get_dictionary(s.catalog)
        .unwrap()
        .get(b"AcroForm")
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"Fields")
        .unwrap()
        .as_array()
        .unwrap()[0]
        .as_reference()
        .unwrap();
    s.doc
        .get_dictionary_mut(text)
        .unwrap()
        .set("MaxLen", name("Twenty"));
    let report = check(&s.doc, &Options::default());
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.kind == Kind::WrongType && f.key == "MaxLen"),
        "{:#?}",
        report.findings
    );
    // Without a default appearance anywhere, the text field lacks DA.
    let mut s = form();
    s.doc
        .get_dictionary_mut(s.catalog)
        .unwrap()
        .get_mut(b"AcroForm")
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .remove(b"DA");
    let report = check(&s.doc, &Options::default());
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.kind == Kind::MissingKey && f.key == "DA"),
        "{:#?}",
        report.findings
    );
}

#[test]
fn a_name_tree_is_walked_to_its_values() {
    let mut s = sample("2.0");
    let file = s.doc.add_object(Stream::new(
        dict([("Type", name("EmbeddedFile"))]),
        b"a,b".to_vec(),
    ));
    let good = s.doc.add_object(dict([
        ("Type", name("Filespec")),
        ("F", string("a.csv")),
        ("UF", string("a.csv")),
        (
            "EF",
            Object::Dictionary(dict([("F", Object::Reference(file))])),
        ),
    ]));
    // No file name at all.
    let bad = s.doc.add_object(dict([
        ("Type", name("Filespec")),
        ("Desc", string("nameless")),
    ]));
    let leaf = s.doc.add_object(dict([
        (
            "Names",
            Object::Array(vec![
                string("a.csv"),
                Object::Reference(good),
                string("b"),
                Object::Reference(bad),
            ]),
        ),
        ("Limits", Object::Array(vec![string("a.csv"), string("b")])),
    ]));
    let tree = dict([("Kids", Object::Array(vec![Object::Reference(leaf)]))]);
    let names = dict([("EmbeddedFiles", Object::Dictionary(tree))]);
    s.doc
        .get_dictionary_mut(s.catalog)
        .unwrap()
        .set("Names", names);
    let report = check(&s.doc, &Options::default());
    // The nodes of the tree are not taken for file specifications; the one
    // without a name is found.
    assert_eq!(report.count(Kind::NotInModel), 0, "{:#?}", report.findings);
    let finding = only(&report, Kind::MissingKey);
    assert_eq!(
        (finding.definition, finding.key.as_str(), finding.object),
        ("FileSpecification", "F", Some(bad))
    );
    // A tree whose kids point back at it ends.
    let looped = s.doc.new_object_id();
    s.doc.objects.insert(
        looped,
        Object::Dictionary(dict([(
            "Kids",
            Object::Array(vec![Object::Reference(looped)]),
        )])),
    );
    let names = dict([("EmbeddedFiles", Object::Reference(looped))]);
    s.doc
        .get_dictionary_mut(s.catalog)
        .unwrap()
        .set("Names", names);
    assert_eq!(
        check(&s.doc, &Options::default()).count(Kind::MissingKey),
        0
    );
}

#[test]
fn long_chains_loops_and_limits() {
    // 30,000 outline items in one chain: no recursion, every one checked.
    let mut s = sample("2.0");
    let count: u32 = 30_000;
    let outlines = s.doc.new_object_id();
    let first = s.doc.max_id + 1;
    for index in 0..count {
        let id = s.doc.new_object_id();
        let mut item = dict([
            ("Title", string("item")),
            ("Parent", Object::Reference(outlines)),
        ]);
        if index > 0 {
            item.set("Prev", Object::Reference((id.0 - 1, 0)));
        }
        if index + 1 < count {
            item.set("Next", Object::Reference((id.0 + 1, 0)));
        }
        s.doc.objects.insert(id, Object::Dictionary(item));
    }
    s.doc.objects.insert(
        outlines,
        Object::Dictionary(dict([
            ("Type", name("Outlines")),
            ("First", Object::Reference((first, 0))),
            ("Last", Object::Reference((first + count - 1, 0))),
            ("Count", Object::Integer(i64::from(count))),
        ])),
    );
    s.doc
        .get_dictionary_mut(s.catalog)
        .unwrap()
        .set("Outlines", Object::Reference(outlines));
    let report = check(&s.doc, &Options::default());
    assert_eq!(errors(&report), Vec::<String>::new());
    assert!(report.objects_checked > count as usize);
    // A broken item deep in the chain is reported with the end of its path.
    let deep = (first + count / 2, 0);
    s.doc.get_dictionary_mut(deep).unwrap().remove(b"Title");
    let report = check(&s.doc, &Options::default());
    let finding = only(&report, Kind::MissingKey);
    assert_eq!(
        (finding.object, finding.key.as_str()),
        (Some(deep), "Title")
    );
    assert!(finding.path.starts_with("…/"), "{}", finding.path);
    assert_eq!(finding.path.matches('/').count(), 12, "{}", finding.path);

    // The limits: objects looked at, findings kept.
    let few = Options {
        objects_max: 100,
        ..Options::default()
    };
    let report = check(&s.doc, &few);
    assert!(report.stopped_early && !report.conforms());
    assert_eq!(report.objects_checked, 100);
    for id in first..first + 50 {
        s.doc.get_dictionary_mut((id, 0)).unwrap().set("XX", 1);
    }
    let report = check(
        &s.doc,
        &Options {
            findings_max: 7,
            ..Options::default()
        },
    );
    assert_eq!(
        (report.findings.len(), report.count(Kind::NotInModel)),
        (7, 50)
    );

    // A page tree that contains itself ends.
    let mut s = sample("2.0");
    let pages = s.doc.get_dictionary_mut(s.pages).unwrap();
    pages.set(
        "Kids",
        Object::Array(vec![Object::Reference(s.pages), Object::Reference(s.page)]),
    );
    pages.set("Parent", Object::Reference(s.pages));
    let report = check(&s.doc, &Options::default());
    assert!(report.objects_checked < 40);
}

#[test]
fn checking_reads_only_and_repeats() {
    let mut s = form();
    s.doc
        .get_dictionary_mut(s.catalog)
        .unwrap()
        .set("XX_Private", 1);
    let before = s.doc.clone();
    let first = check(&s.doc, &Options::default());
    let second = check(&s.doc, &Options::default());
    assert_eq!(first, second);
    assert_eq!(s.doc, before);
    assert_eq!(pdfc_check::model_size().0, 613);
}

#[test]
fn damaged_copies_do_not_panic() {
    let bytes = form().doc.save();
    assert!(check(&Document::load(&bytes).unwrap(), &Options::default()).conforms());
    let mut state = 0x2545_F491_4F6C_DD1D_u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut loaded = 0;
    for _ in 0..400 {
        let mut copy = bytes.clone();
        for _ in 0..=(next() % 4) {
            let at = usize::try_from(next() % copy.len() as u64).unwrap();
            copy[at] = u8::try_from(next() % 256).unwrap();
        }
        if let Ok(document) = Document::load(&copy) {
            loaded += 1;
            let report = check(&document, &Options::default());
            assert!(report.objects_checked >= 1);
        }
    }
    assert!(loaded > 200, "{loaded}");
}
