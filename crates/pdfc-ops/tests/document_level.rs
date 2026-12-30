//! Document-level objects of PDF 2.0: associated files, document parts
//! and the `GoToDp` action, collections, requirements, viewer
//! preferences and XFA removal.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::{PageSpec, Rng, dict, flat_document, mutate, name};
use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream};
use pdfc_ops::associated::{
    self, AssociateOptions, Relationship, Target, associate_file, associate_specification,
    associated_files_of, list_associated_files, remove_association,
};
use pdfc_ops::attach::{self, AttachmentOptions};
use pdfc_ops::collection::{
    self, Collection, Colors, Field, FieldKind, Folder, Item, ItemValue, SortKey, Split,
    SplitDirection, View, folder_key, read_collection, read_items, split_folder_key,
    write_collection, write_items,
};
use pdfc_ops::parts::{
    self, DocumentPart, DocumentParts, go_to_part_action, part_action_target, read_document_parts,
    remove_document_parts, write_document_parts,
};
use pdfc_ops::pdf20::{has_xfa, remove_xfa};
use pdfc_ops::requirements::{
    Requirement, RequirementHandler, RequirementKind, add_requirement, read_requirements,
    remove_requirements, unmet_penalty,
};
use pdfc_ops::viewer::{
    Direction, Duplex, PageMode, PrintScaling, ViewerPreferences, read_viewer_preferences,
    write_viewer_preferences,
};
use pdfc_ops::{OpsError, doc};

fn root(doc: &Document<'_>) -> ObjectId {
    doc.trailer.get(b"Root").unwrap().as_reference().unwrap()
}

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

/// Writes `doc` where an outside checker can pick it up, when asked to.
fn export(doc: &Document<'_>, file: &str) {
    if let Ok(dir) = std::env::var("PDFC_DOCLEVEL_OUT") {
        std::fs::write(std::path::Path::new(&dir).join(file), doc.save_modern()).unwrap();
    }
}

// ---- associated files ------------------------------------------------

#[test]
fn associated_files_round_trip_on_document_page_and_object() {
    let mut doc = pages("2.0", 3);
    let csv = AssociateOptions {
        relationship: Relationship::Data,
        description: Some("Figures behind the chart é".into()),
        mime_type: Some("text/csv".into()),
        modified: Some("D:20261230101500+05'30'".into()),
        list_as_attachment: true,
    };
    let spec = associate_file(
        &mut doc,
        Target::Document,
        "figures.csv",
        b"a,b\n1,2\n",
        &csv,
    )
    .unwrap();
    let source = AssociateOptions {
        relationship: Relationship::Source,
        modified: Some("D:2026".into()),
        ..AssociateOptions::default()
    };
    associate_file(&mut doc, Target::Page(1), "page2.tex", b"\\TeX", &source).unwrap();
    // Any other object: here an image-like stream.
    let image = doc.add_object(Stream::new(
        dict([("Type", name("XObject")), ("Subtype", name("Image"))]),
        vec![0_u8; 4],
    ));
    doc.get_dictionary_mut(root(&doc))
        .unwrap()
        .set("KeepImage", Object::Reference(image));
    let other = AssociateOptions {
        relationship: Relationship::Other("ACME_Raw".into()),
        modified: Some("D:20261230".into()),
        ..AssociateOptions::default()
    };
    associate_file(
        &mut doc,
        Target::Object(image),
        "raw.bin",
        &[1, 2, 3],
        &other,
    )
    .unwrap();
    // The same file can serve a second target.
    associate_specification(&mut doc, Target::Page(2), spec).unwrap();
    associate_specification(&mut doc, Target::Page(2), spec).unwrap();
    export(&doc, "associated.pdf");
    assert_eq!(model_errors(&doc), Vec::<String>::new());

    let saved = reload(&doc);
    let all = list_associated_files(&saved);
    let summary: Vec<(Target, &str, &str)> = all
        .iter()
        .map(|file| {
            (
                file.target,
                file.relationship.name(),
                file.info.name.as_str(),
            )
        })
        .collect();
    assert_eq!(summary.len(), 4);
    assert_eq!(summary[0], (Target::Document, "Data", "figures.csv"));
    assert_eq!(summary[1], (Target::Page(1), "Source", "page2.tex"));
    assert_eq!(summary[2], (Target::Page(2), "Data", "figures.csv"));
    assert!(matches!(
        summary[3],
        (Target::Object(_), "ACME_Raw", "raw.bin")
    ));
    assert_eq!(all[0].info.mime_type.as_deref(), Some("text/csv"));
    assert_eq!(
        all[0].info.description.as_deref(),
        Some("Figures behind the chart é")
    );
    assert_eq!(all[0].info.size, Some(8));
    assert_eq!(all[1].info.page, Some(1));
    assert_eq!(all[0].specification, all[2].specification);

    // Listed as an attachment too, and readable as one.
    let listed = attach::list_attachments(&saved);
    assert_eq!(listed.len(), 1);
    assert_eq!(
        attach::extract_attachment(&saved, "figures.csv").unwrap(),
        b"a,b\n1,2\n"
    );

    // Ending an association leaves the attachment alone.
    let mut edited = saved;
    assert_eq!(
        remove_association(&mut edited, Target::Document, "figures.csv").unwrap(),
        1
    );
    assert_eq!(
        remove_association(&mut edited, Target::Document, "figures.csv").unwrap(),
        0
    );
    assert_eq!(
        associated_files_of(&edited, Target::Document)
            .unwrap()
            .len(),
        0
    );
    assert!(!edited.get_dictionary(root(&edited)).unwrap().has(b"AF"));
    assert_eq!(attach::list_attachments(&edited).len(), 1);
    assert_eq!(
        associated_files_of(&edited, Target::Page(2)).unwrap().len(),
        1
    );
}

#[test]
fn associated_files_refuse_bad_requests() {
    let mut doc = pages("2.0", 1);
    let options = AssociateOptions::default();
    for (target, file) in [(Target::Page(5), "a"), (Target::Object((999, 0)), "a")] {
        let error = associate_file(&mut doc, target, file, b"x", &options).unwrap_err();
        assert!(matches!(error, OpsError::Invalid(_)), "{error}");
    }
    assert!(associate_file(&mut doc, Target::Document, "", b"x", &options).is_err());
    let unnamed = AssociateOptions {
        relationship: Relationship::Other(String::new()),
        ..AssociateOptions::default()
    };
    assert!(associate_file(&mut doc, Target::Document, "a", b"x", &unnamed).is_err());
    let undated = AssociateOptions {
        modified: Some("yesterday".into()),
        ..AssociateOptions::default()
    };
    assert!(associate_file(&mut doc, Target::Document, "a", b"x", &undated).is_err());
    // An object that is not a file specification.
    let stray = doc.add_object(dict([("Type", name("Font"))]));
    assert!(associate_specification(&mut doc, Target::Document, stray).is_err());
    assert_eq!(list_associated_files(&doc).len(), 0);

    // An existing attachment gets the neutral relationship.
    attach::add_attachment(
        &mut doc,
        "notes.txt",
        b"hello",
        &AttachmentOptions::default(),
    )
    .unwrap();
    let spec = doc
        .objects
        .iter()
        .find(|(_, object)| object.as_dict().is_ok_and(|d| d.has_type(b"Filespec")))
        .map(|(&id, _)| id)
        .unwrap();
    associate_specification(&mut doc, Target::Page(0), spec).unwrap();
    let files = associated_files_of(&doc, Target::Page(0)).unwrap();
    assert_eq!(files[0].relationship, Relationship::Unspecified);
    assert_eq!(files[0].info.name, "notes.txt");

    // The limit holds.
    for index in 0..associated::ASSOCIATED_FILES_MAX - 1 {
        let filler = doc.add_object(dict([("F", Object::string_literal(format!("f{index}")))]));
        associate_specification(&mut doc, Target::Page(0), filler).unwrap();
    }
    let one_more = doc.add_object(dict([("F", Object::string_literal("last"))]));
    let error = associate_specification(&mut doc, Target::Page(0), one_more).unwrap_err();
    assert!(matches!(error, OpsError::Limit(_)), "{error}");
}

// ---- document parts --------------------------------------------------

fn sample_parts() -> DocumentParts {
    let mut first = DocumentPart::node(vec![DocumentPart::leaf(0, 1), DocumentPart::leaf(2, 2)]);
    first.metadata = Some(dict([("Customer", Object::string_literal("A-17"))]));
    DocumentParts {
        root: DocumentPart::node(vec![
            first,
            DocumentPart::node(vec![DocumentPart::leaf(3, 5)]),
        ]),
        level_names: vec!["Run".into(), "Record".into(), "Sheet".into()],
        record_level: Some(1),
    }
}

#[test]
fn document_parts_round_trip_and_mark_their_pages() {
    let mut doc = pages("2.0", 6);
    let parts = sample_parts();
    write_document_parts(&mut doc, &parts).unwrap();
    export(&doc, "parts.pdf");
    assert_eq!(model_errors(&doc), Vec::<String>::new());
    let saved = reload(&doc);
    assert_eq!(read_document_parts(&saved).unwrap().unwrap(), parts);

    // Every page of a leaf names its part, and the part's range is right.
    let page_ids = saved.page_ids();
    let part_of = |page: usize| {
        saved
            .get_dictionary(page_ids[page])
            .unwrap()
            .get(b"DPart")
            .unwrap()
            .as_reference()
            .unwrap()
    };
    assert_eq!(part_of(0), part_of(1));
    assert_ne!(part_of(1), part_of(2));
    assert_eq!(part_of(3), part_of(5));
    let leaf = saved.get_dictionary(part_of(3)).unwrap();
    assert_eq!(
        leaf.get(b"Start").unwrap().as_reference().unwrap(),
        page_ids[3]
    );
    assert_eq!(
        leaf.get(b"End").unwrap().as_reference().unwrap(),
        page_ids[5]
    );
    // A one-page leaf has no /End.
    assert!(!saved.get_dictionary(part_of(2)).unwrap().has(b"End"));
    let root_dict = saved
        .dereference(saved.catalog().unwrap().get(b"DPartRoot").unwrap())
        .as_dict()
        .unwrap();
    assert!(root_dict.has_type(b"DPartRoot"));
    assert_eq!(root_dict.get(b"RecordLevel").unwrap().as_i64().unwrap(), 1);

    // Writing again replaces the tree; removing clears every page.
    let mut edited = saved;
    let flat = DocumentParts {
        root: DocumentPart::node(vec![DocumentPart::leaf(0, 5)]),
        ..DocumentParts::default()
    };
    write_document_parts(&mut edited, &flat).unwrap();
    assert_eq!(read_document_parts(&edited).unwrap().unwrap(), flat);
    assert!(remove_document_parts(&mut edited).unwrap());
    assert!(!remove_document_parts(&mut edited).unwrap());
    assert_eq!(read_document_parts(&edited).unwrap(), None);
    assert!(
        edited
            .page_ids()
            .iter()
            .all(|&page| !edited.get_dictionary(page).unwrap().has(b"DPart"))
    );
}

#[test]
fn go_to_part_actions_point_at_parts() {
    let mut doc = pages("2.0", 6);
    write_document_parts(&mut doc, &sample_parts()).unwrap();
    parts::set_open_action(&mut doc, &[1]).unwrap();
    let saved = reload(&doc);
    let open = saved
        .dereference(saved.catalog().unwrap().get(b"OpenAction").unwrap())
        .as_dict()
        .unwrap()
        .clone();
    assert_eq!(open.get(b"S").unwrap().as_name().unwrap(), b"GoToDp");
    assert_eq!(part_action_target(&saved, &open), Some((vec![1], 3)));
    for (path, page) in [(vec![], 0), (vec![0], 0), (vec![0, 1], 2), (vec![1, 0], 3)] {
        let action = go_to_part_action(&saved, &path).unwrap();
        assert_eq!(
            part_action_target(&saved, &action),
            Some((path.clone(), page))
        );
        assert!(sample_parts().root.descendant(&path).is_some());
    }
    assert!(go_to_part_action(&saved, &[2]).is_err());
    assert!(go_to_part_action(&saved, &[0, 0, 0]).is_err());
    // Other actions and stray parts are not targets.
    let go_to = dict([("S", name("GoTo"))]);
    assert_eq!(part_action_target(&saved, &go_to), None);
    let stray = dict([("S", name("GoToDp")), ("Dp", Object::Reference((9999, 0)))]);
    assert_eq!(part_action_target(&saved, &stray), None);
    // Without a tree there is nothing to point at.
    assert!(go_to_part_action(&pages("2.0", 1), &[]).is_err());
}

#[test]
fn document_parts_refuse_trees_that_break_the_rules() {
    let leaf = DocumentPart::leaf;
    let node = DocumentPart::node;
    let tree = |root: DocumentPart| DocumentParts {
        root,
        ..DocumentParts::default()
    };
    let bad: Vec<(&str, DocumentParts)> = vec![
        ("out of range", tree(node(vec![leaf(0, 6)]))),
        ("reversed", tree(node(vec![leaf(3, 2)]))),
        ("overlap", tree(node(vec![leaf(0, 2), leaf(2, 3)]))),
        ("out of order", tree(node(vec![leaf(3, 4), leaf(0, 1)]))),
        ("empty node", tree(node(vec![node(vec![])]))),
        (
            "pages and children",
            tree(DocumentPart {
                pages: Some((0, 1)),
                children: vec![leaf(2, 3)],
                metadata: None,
            }),
        ),
        (
            "level names",
            DocumentParts {
                level_names: vec!["Only".into()],
                ..tree(node(vec![leaf(0, 1)]))
            },
        ),
        (
            "record level",
            DocumentParts {
                record_level: Some(2),
                ..tree(node(vec![leaf(0, 1)]))
            },
        ),
    ];
    for (label, parts) in bad {
        let mut doc = pages("2.0", 6);
        let error = write_document_parts(&mut doc, &parts).unwrap_err();
        assert!(matches!(error, OpsError::Invalid(_)), "{label}: {error}");
        assert_eq!(read_document_parts(&doc).unwrap(), None, "{label}");
    }
    // Too deep.
    let mut deep = leaf(0, 0);
    for _ in 0..parts::PART_DEPTH_MAX {
        deep = node(vec![deep]);
    }
    let error = write_document_parts(&mut pages("2.0", 1), &tree(deep)).unwrap_err();
    assert!(matches!(error, OpsError::Limit(_)), "{error}");
    // Not a PDF 2.0 document.
    let error = write_document_parts(&mut pages("1.7", 6), &sample_parts()).unwrap_err();
    assert!(matches!(error, OpsError::Unsupported(_)), "{error}");
}

#[test]
fn document_parts_read_other_layouts_and_reject_loops() {
    // A flat /DParts array, as some writers produce, and a leaf without
    // a /Type.
    let mut doc = pages("2.0", 2);
    let page_ids = doc.page_ids();
    let root_id = doc.new_object_id();
    let node_id = doc.new_object_id();
    let leaf_a = doc.add_object(dict([
        ("Parent", Object::Reference(node_id)),
        ("Start", Object::Reference(page_ids[0])),
    ]));
    let leaf_b = doc.add_object(dict([
        ("Parent", Object::Reference(node_id)),
        ("Start", Object::Reference(page_ids[1])),
    ]));
    doc.objects.insert(
        node_id,
        Object::Dictionary(dict([
            ("Parent", Object::Reference(root_id)),
            (
                "DParts",
                Object::Array(vec![Object::Reference(leaf_a), Object::Reference(leaf_b)]),
            ),
        ])),
    );
    doc.objects.insert(
        root_id,
        Object::Dictionary(dict([("DPartRootNode", Object::Reference(node_id))])),
    );
    doc.get_dictionary_mut(root(&doc))
        .unwrap()
        .set("DPartRoot", Object::Reference(root_id));
    let read = read_document_parts(&doc).unwrap().unwrap();
    assert_eq!(
        read.root,
        DocumentPart::node(vec![DocumentPart::leaf(0, 0), DocumentPart::leaf(1, 1)])
    );

    // A part that is its own child.
    doc.get_dictionary_mut(leaf_b).unwrap().set(
        "DParts",
        Object::Array(vec![Object::Array(vec![Object::Reference(node_id)])]),
    );
    let error = read_document_parts(&doc).unwrap_err();
    assert!(matches!(error, OpsError::Invalid(_)), "{error}");
    assert_eq!(
        part_action_target(
            &doc,
            &dict([("S", name("GoToDp")), ("Dp", Object::Reference(leaf_a))])
        ),
        Some((vec![0], 0))
    );

    // A leaf that points at something that is not a page.
    doc.get_dictionary_mut(leaf_b).unwrap().remove(b"DParts");
    doc.get_dictionary_mut(leaf_a)
        .unwrap()
        .set("Start", Object::Reference(root_id));
    assert!(read_document_parts(&doc).is_err());
}

// ---- collections -----------------------------------------------------

fn sample_collection() -> Collection {
    let mut size = Field::new("size", FieldKind::Size, "Size");
    size.order = Some(2);
    let mut status = Field::new("status", FieldKind::Text, "Status é");
    status.order = Some(1);
    status.editable = true;
    let mut due = Field::new("due", FieldKind::Date, "Due");
    due.order = Some(3);
    due.visible = false;
    Collection {
        view: View::Tile,
        initial_document: Some(folder_key(2, "b.txt")),
        fields: vec![status, size, due],
        sort: vec![
            SortKey {
                key: "status".into(),
                ascending: true,
            },
            SortKey {
                key: "size".into(),
                ascending: false,
            },
        ],
        colors: Some(Colors {
            background: Some([0.0, 0.25, 1.0]),
            primary_text: Some([1.0, 1.0, 1.0]),
            ..Colors::default()
        }),
        split: Some(Split {
            direction: SplitDirection::Vertical,
            position: Some(30.0),
        }),
        folders: Some(Folder {
            id: 0,
            name: "root".into(),
            description: None,
            children: vec![
                Folder {
                    id: 1,
                    name: "Invoices".into(),
                    description: Some("2027".into()),
                    children: vec![Folder {
                        id: 3,
                        name: "Paid".into(),
                        ..Folder::default()
                    }],
                },
                Folder {
                    id: 2,
                    name: "Letters".into(),
                    ..Folder::default()
                },
            ],
        }),
    }
}

fn with_two_files(version: &str) -> Document<'static> {
    let mut doc = pages(version, 1);
    let options = AttachmentOptions::default();
    attach::add_attachment(&mut doc, "a.txt", b"first", &options).unwrap();
    attach::add_attachment(&mut doc, &folder_key(2, "b.txt"), b"second", &options).unwrap();
    doc
}

#[test]
fn collections_round_trip_with_folders_colours_and_items() {
    let mut doc = with_two_files("2.0");
    let collection = sample_collection();
    write_collection(&mut doc, &collection).unwrap();
    let items = vec![
        Item {
            key: "due".into(),
            value: ItemValue::Date("D:20270131120000Z".into()),
            prefix: None,
        },
        Item {
            key: "status".into(),
            value: ItemValue::Text("open é".into()),
            prefix: Some("The ".into()),
        },
        Item {
            key: "weight".into(),
            value: ItemValue::Number(2.5),
            prefix: None,
        },
    ];
    write_items(&mut doc, "a.txt", &items).unwrap();
    export(&doc, "collection.pdf");
    assert_eq!(model_errors(&doc), Vec::<String>::new());

    let saved = reload(&doc);
    assert_eq!(read_collection(&saved).unwrap().unwrap(), collection);
    assert_eq!(read_items(&saved, "a.txt").unwrap(), items);
    assert_eq!(
        read_items(&saved, &folder_key(2, "b.txt")).unwrap().len(),
        0
    );
    assert!(read_items(&saved, "missing").is_err());
    assert_eq!(split_folder_key("<2>b.txt"), (Some(2), "b.txt"));
    assert_eq!(split_folder_key("a.txt"), (None, "a.txt"));
    assert_eq!(split_folder_key("<x>b.txt"), (None, "<x>b.txt"));

    // Folder links: first child, next sibling, parent.
    let root_folder = saved
        .dereference(saved.catalog().unwrap().get(b"Collection").unwrap())
        .as_dict()
        .unwrap()
        .get(b"Folders")
        .unwrap()
        .as_reference()
        .unwrap();
    let first = saved
        .get_dictionary(root_folder)
        .unwrap()
        .get(b"Child")
        .unwrap();
    let invoices = saved.get_dictionary(first.as_reference().unwrap()).unwrap();
    assert_eq!(invoices.get(b"ID").unwrap().as_i64().unwrap(), 1);
    assert_eq!(
        invoices.get(b"Parent").unwrap().as_reference().unwrap(),
        root_folder
    );
    let letters = invoices.get(b"Next").unwrap().as_reference().unwrap();
    assert_eq!(
        saved
            .get_dictionary(letters)
            .unwrap()
            .get(b"ID")
            .unwrap()
            .as_i64()
            .unwrap(),
        2
    );

    // Items can be cleared, and the collection removed, with the files kept.
    let mut edited = saved;
    write_items(&mut edited, "a.txt", &[]).unwrap();
    assert_eq!(read_items(&edited, "a.txt").unwrap().len(), 0);
    assert!(collection::remove_collection(&mut edited).unwrap());
    assert!(!collection::remove_collection(&mut edited).unwrap());
    assert_eq!(read_collection(&edited).unwrap(), None);
    assert_eq!(attach::list_attachments(&edited).len(), 2);
}

#[test]
fn collections_refuse_bad_requests_and_old_versions() {
    let plain = Collection {
        fields: vec![Field::new("name", FieldKind::FileName, "Name")],
        sort: vec![SortKey {
            key: "name".into(),
            ascending: true,
        }],
        ..Collection::default()
    };
    // The PDF 1.7 parts work in a 1.7 document; the 2.0 parts do not.
    // A column without a stated position is written at its place in the list.
    let mut old = with_two_files("1.7");
    write_collection(&mut old, &plain).unwrap();
    let mut read = read_collection(&reload(&old)).unwrap().unwrap();
    assert_eq!(read.fields[0].order.take(), Some(0));
    assert_eq!(read, plain);
    let error = write_collection(&mut old, &sample_collection()).unwrap_err();
    assert!(matches!(error, OpsError::Unsupported(_)), "{error}");

    let mut doc = with_two_files("2.0");
    let cases: Vec<(&str, Collection)> = vec![
        (
            "custom view",
            Collection {
                view: View::Custom,
                ..plain.clone()
            },
        ),
        (
            "unknown sort key",
            Collection {
                sort: vec![SortKey {
                    key: "nope".into(),
                    ascending: true,
                }],
                ..plain.clone()
            },
        ),
        (
            "repeated key",
            Collection {
                fields: vec![plain.fields[0].clone(), plain.fields[0].clone()],
                ..plain.clone()
            },
        ),
        (
            "initial document",
            Collection {
                initial_document: Some("missing.txt".into()),
                ..plain.clone()
            },
        ),
        (
            "colour",
            Collection {
                colors: Some(Colors {
                    background: Some([0.0, 2.0, 0.0]),
                    ..Colors::default()
                }),
                ..plain.clone()
            },
        ),
        (
            "split",
            Collection {
                split: Some(Split {
                    direction: SplitDirection::None,
                    position: Some(101.0),
                }),
                ..plain.clone()
            },
        ),
        (
            "folder numbers",
            Collection {
                folders: Some(Folder {
                    id: 0,
                    name: "root".into(),
                    description: None,
                    children: vec![Folder {
                        id: 0,
                        name: "again".into(),
                        ..Folder::default()
                    }],
                }),
                ..plain.clone()
            },
        ),
        (
            "folder names",
            Collection {
                folders: Some(Folder {
                    id: 0,
                    name: "root".into(),
                    description: None,
                    children: vec![
                        Folder {
                            id: 1,
                            name: "Same".into(),
                            ..Folder::default()
                        },
                        Folder {
                            id: 2,
                            name: "same".into(),
                            ..Folder::default()
                        },
                    ],
                }),
                ..plain.clone()
            },
        ),
    ];
    for (label, collection) in cases {
        assert!(write_collection(&mut doc, &collection).is_err(), "{label}");
    }
    assert_eq!(read_collection(&doc).unwrap(), None);

    let bad_items = [
        Item {
            key: String::new(),
            value: ItemValue::Number(1.0),
            prefix: None,
        },
        Item {
            key: "n".into(),
            value: ItemValue::Number(f64::NAN),
            prefix: None,
        },
        Item {
            key: "d".into(),
            value: ItemValue::Date("tomorrow".into()),
            prefix: None,
        },
    ];
    for item in bad_items {
        assert!(write_items(&mut doc, "a.txt", std::slice::from_ref(&item)).is_err());
    }
}

#[test]
fn collection_reads_the_wrapper_and_single_sort_forms() {
    // The hidden view the wrapper writer makes.
    let mut doc = pages("2.0", 1);
    let options = attach::WrapperOptions {
        file_name: "inner.pdf".into(),
        ..attach::WrapperOptions::default()
    };
    attach::wrap_encrypted_payload(&mut doc, b"%PDF-2.0 inner", &options).unwrap();
    let read = read_collection(&doc).unwrap().unwrap();
    assert_eq!(read.view, View::Hidden);
    assert_eq!(read.initial_document.as_deref(), Some("inner.pdf"));

    // /Sort with one name and one flag.
    let catalog = root(&doc);
    doc.get_dictionary_mut(catalog).unwrap().set(
        "Collection",
        dict([
            (
                "Schema",
                Object::Dictionary(dict([(
                    "n",
                    Object::Dictionary(dict([
                        ("Subtype", name("F")),
                        ("N", Object::string_literal("Name")),
                    ])),
                )])),
            ),
            (
                "Sort",
                Object::Dictionary(dict([("S", name("n")), ("A", Object::Boolean(false))])),
            ),
        ]),
    );
    let read = read_collection(&doc).unwrap().unwrap();
    assert_eq!(read.view, View::Details);
    assert_eq!(
        read.sort,
        [SortKey {
            key: "n".into(),
            ascending: false
        }]
    );
    assert_eq!(read.fields[0].label, "Name");
    assert!(read.fields[0].visible && !read.fields[0].editable);
}

// ---- requirements ----------------------------------------------------

#[test]
fn requirements_round_trip_and_add_up() {
    let mut doc = pages("2.0", 1);
    let mut three_d = Requirement::new(RequirementKind::Prc);
    three_d.penalty = Some(40);
    three_d.version = Some("2.0".into());
    let mut scripts = Requirement::new(RequirementKind::EnableJavaScripts);
    scripts.handlers = vec![
        RequirementHandler::JavaScript {
            script: Some("check é".into()),
        },
        RequirementHandler::NoOp,
    ];
    let custom = Requirement::new(RequirementKind::Other("ACME_Viewer".into()));
    let mut sixty = Requirement::new(RequirementKind::Attachment);
    sixty.penalty = Some(60);
    for requirement in [&three_d, &scripts, &custom, &sixty, &three_d] {
        add_requirement(&mut doc, requirement).unwrap();
    }
    export(&doc, "requirements.pdf");
    assert_eq!(model_errors(&doc), Vec::<String>::new());
    let saved = reload(&doc);
    let read = read_requirements(&saved);
    assert_eq!(
        read,
        [
            three_d.clone(),
            scripts.clone(),
            custom.clone(),
            sixty.clone()
        ]
    );

    // Every name survives the trip through its PDF name.
    for kind in [
        RequirementKind::Markup3D,
        RequirementKind::GlTf,
        RequirementKind::Step,
        RequirementKind::DigSigMdp,
        RequirementKind::OcAutoStates,
        RequirementKind::Geospatial3D,
        RequirementKind::DPartInteract,
    ] {
        assert_eq!(RequirementKind::from_name(kind.name().as_bytes()), kind);
    }
    assert_eq!(RequirementKind::Markup3D.name(), "3DMarkup");

    // A reader that shows attachments but nothing else.
    let penalty = unmet_penalty(&read, |kind| *kind == RequirementKind::Attachment);
    assert_eq!(penalty, 40 + 100 + 100);
    assert_eq!(unmet_penalty(&read, |_| true), 0);

    let mut edited = saved;
    assert_eq!(
        remove_requirements(&mut edited, &RequirementKind::Prc).unwrap(),
        1
    );
    assert_eq!(
        remove_requirements(&mut edited, &RequirementKind::Prc).unwrap(),
        0
    );
    assert_eq!(read_requirements(&edited).len(), 3);
    for kind in [
        RequirementKind::EnableJavaScripts,
        RequirementKind::Attachment,
        RequirementKind::Other("ACME_Viewer".into()),
    ] {
        assert_eq!(remove_requirements(&mut edited, &kind).unwrap(), 1);
    }
    assert!(!edited.catalog().unwrap().has(b"Requirements"));
}

#[test]
fn requirements_follow_the_version_rules() {
    let mut old = pages("1.7", 1);
    add_requirement(
        &mut old,
        &Requirement::new(RequirementKind::EnableJavaScripts),
    )
    .unwrap();
    let error = add_requirement(&mut old, &Requirement::new(RequirementKind::U3D)).unwrap_err();
    assert!(matches!(error, OpsError::Unsupported(_)), "{error}");
    let mut with_penalty = Requirement::new(RequirementKind::EnableJavaScripts);
    with_penalty.penalty = Some(10);
    assert!(add_requirement(&mut old, &with_penalty).is_err());

    let mut doc = pages("2.0", 1);
    let mut bad = Requirement::new(RequirementKind::U3D);
    bad.penalty = Some(101);
    assert!(add_requirement(&mut doc, &bad).is_err());
    bad.penalty = None;
    bad.version = Some("two".into());
    assert!(add_requirement(&mut doc, &bad).is_err());
    assert!(
        add_requirement(
            &mut doc,
            &Requirement::new(RequirementKind::Other(String::new()))
        )
        .is_err()
    );
    assert_eq!(read_requirements(&doc).len(), 0);

    // Odd entries in a file are skipped, a single handler is read, and a
    // penalty out of range is clamped.
    doc.get_dictionary_mut(root(&doc)).unwrap().set(
        "Requirements",
        Object::Array(vec![
            Object::Integer(3),
            Object::Dictionary(dict([("Type", name("Requirement"))])),
            Object::Dictionary(dict([
                ("S", name("RichMedia")),
                ("Penalty", Object::Integer(250)),
                ("RH", Object::Dictionary(dict([("S", name("NoOp"))]))),
            ])),
        ]),
    );
    let read = read_requirements(&doc);
    assert_eq!(read.len(), 1);
    assert_eq!(read[0].kind, RequirementKind::RichMedia);
    assert_eq!(read[0].effective_penalty(), 100);
    assert_eq!(read[0].handlers, [RequirementHandler::NoOp]);
}

// ---- viewer preferences ----------------------------------------------

#[test]
fn viewer_preferences_round_trip_and_keep_other_entries() {
    let mut doc = pages("2.0", 10);
    // An entry this crate does not model.
    doc.get_dictionary_mut(root(&doc)).unwrap().set(
        "ViewerPreferences",
        dict([
            ("ViewArea", name("CropBox")),
            ("HideMenubar", Object::Boolean(true)),
        ]),
    );
    let preferences = ViewerPreferences {
        hide_toolbar: Some(true),
        hide_menubar: None,
        hide_window_ui: Some(false),
        fit_window: Some(true),
        center_window: Some(true),
        display_doc_title: Some(true),
        non_full_screen_page_mode: Some(PageMode::Attachments),
        direction: Some(Direction::RightToLeft),
        print_scaling: Some(PrintScaling::None),
        duplex: Some(Duplex::FlipLongEdge),
        pick_tray_by_pdf_size: Some(true),
        print_page_range: vec![(0, 2), (4, 4), (7, 9)],
        num_copies: Some(3),
        enforce_print_scaling: true,
    };
    write_viewer_preferences(&mut doc, &preferences).unwrap();
    export(&doc, "viewer.pdf");
    assert_eq!(model_errors(&doc), Vec::<String>::new());
    let saved = reload(&doc);
    assert_eq!(read_viewer_preferences(&saved), preferences);
    let dict_now = saved
        .dereference(saved.catalog().unwrap().get(b"ViewerPreferences").unwrap())
        .as_dict()
        .unwrap();
    assert_eq!(
        dict_now.get(b"ViewArea").unwrap().as_name().unwrap(),
        b"CropBox"
    );
    assert!(
        !dict_now.has(b"HideMenubar"),
        "an unstated preference is removed"
    );
    let range: Vec<i64> = dict_now
        .get(b"PrintPageRange")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_i64().unwrap())
        .collect();
    assert_eq!(
        range,
        [1, 3, 5, 5, 8, 10],
        "page numbers in the file start at 1"
    );

    // Stating nothing removes what this crate models and keeps the rest.
    let mut edited = saved;
    write_viewer_preferences(&mut edited, &ViewerPreferences::default()).unwrap();
    assert_eq!(
        read_viewer_preferences(&edited),
        ViewerPreferences::default()
    );
    let left = edited
        .dereference(edited.catalog().unwrap().get(b"ViewerPreferences").unwrap())
        .as_dict()
        .unwrap();
    assert_eq!(left.len(), 1);
    // And with nothing else there, the dictionary goes.
    let mut bare = pages("1.4", 1);
    let simple = ViewerPreferences {
        display_doc_title: Some(true),
        ..ViewerPreferences::default()
    };
    write_viewer_preferences(&mut bare, &simple).unwrap();
    assert_eq!(read_viewer_preferences(&reload(&bare)), simple);
    write_viewer_preferences(&mut bare, &ViewerPreferences::default()).unwrap();
    assert!(!bare.catalog().unwrap().has(b"ViewerPreferences"));
}

#[test]
fn viewer_preferences_refuse_bad_requests() {
    let enforce = ViewerPreferences {
        print_scaling: Some(PrintScaling::None),
        enforce_print_scaling: true,
        ..ViewerPreferences::default()
    };
    let error = write_viewer_preferences(&mut pages("1.7", 1), &enforce).unwrap_err();
    assert!(matches!(error, OpsError::Unsupported(_)), "{error}");
    let attachments = ViewerPreferences {
        non_full_screen_page_mode: Some(PageMode::Attachments),
        ..ViewerPreferences::default()
    };
    assert!(write_viewer_preferences(&mut pages("1.7", 1), &attachments).is_err());

    let mut doc = pages("2.0", 4);
    let cases = [
        ViewerPreferences {
            print_scaling: Some(PrintScaling::AppDefault),
            enforce_print_scaling: true,
            ..ViewerPreferences::default()
        },
        ViewerPreferences {
            enforce_print_scaling: true,
            ..ViewerPreferences::default()
        },
        ViewerPreferences {
            num_copies: Some(0),
            ..ViewerPreferences::default()
        },
        ViewerPreferences {
            print_page_range: vec![(2, 1)],
            ..ViewerPreferences::default()
        },
        ViewerPreferences {
            print_page_range: vec![(0, 4)],
            ..ViewerPreferences::default()
        },
        ViewerPreferences {
            print_page_range: vec![(0, 1), (1, 2)],
            ..ViewerPreferences::default()
        },
    ];
    for case in cases {
        assert!(
            write_viewer_preferences(&mut doc, &case).is_err(),
            "{case:?}"
        );
    }
    assert!(!doc.catalog().unwrap().has(b"ViewerPreferences"));

    // Values in a file that mean nothing are read as not stated.
    doc.get_dictionary_mut(root(&doc)).unwrap().set(
        "ViewerPreferences",
        dict([
            ("Direction", name("Sideways")),
            ("NumCopies", Object::Integer(0)),
            (
                "PrintPageRange",
                Object::Array(vec![Object::Integer(0), Object::Integer(2)]),
            ),
            ("Enforce", Object::Array(vec![name("Duplex")])),
        ]),
    );
    assert_eq!(read_viewer_preferences(&doc), ViewerPreferences::default());
}

// ---- XFA ---------------------------------------------------------------

#[test]
fn xfa_is_found_and_removed_with_the_fields_kept() {
    for indirect in [true, false] {
        let mut doc = pages("1.7", 1);
        let xfa = doc.add_object(Stream::new(Dictionary::new(), b"<xdp/>".to_vec()));
        let field = doc.add_object(dict([
            ("T", Object::string_literal("name")),
            ("FT", name("Tx")),
        ]));
        let form = dict([
            ("Fields", Object::Array(vec![Object::Reference(field)])),
            ("XFA", Object::Reference(xfa)),
        ]);
        let form: Object<'static> = if indirect {
            Object::Reference(doc.add_object(form))
        } else {
            Object::Dictionary(form)
        };
        let catalog = root(&doc);
        let catalog = doc.get_dictionary_mut(catalog).unwrap();
        catalog.set("AcroForm", form);
        catalog.set("NeedsRendering", Object::Boolean(true));
        assert!(has_xfa(&doc));

        let report = remove_xfa(&mut doc).unwrap();
        assert!(report.removed && report.needs_rendering_removed);
        assert_eq!(report.fields_left, 1);
        assert!(!has_xfa(&doc));
        let saved = reload(&doc);
        assert!(!has_xfa(&saved));
        assert!(!saved.catalog().unwrap().has(b"NeedsRendering"));
        let form = saved
            .dereference(saved.catalog().unwrap().get(b"AcroForm").unwrap())
            .as_dict()
            .unwrap();
        assert_eq!(form.get(b"Fields").unwrap().as_array().unwrap().len(), 1);
        // The upgrade no longer reports it.
        let mut upgraded = saved;
        let upgrade = pdfc_ops::pdf20::upgrade(&mut upgraded).unwrap();
        assert!(
            upgrade
                .retired_left
                .iter()
                .all(|(feature, _)| *feature != pdfc_ops::pdf20::RetiredFeature::XfaForm)
        );
        // Once the unused objects go, so does the XFA stream.
        let before = upgraded.objects.len();
        doc::remove_unused_objects(&mut upgraded);
        assert!(upgraded.objects.len() < before);

        let again = remove_xfa(&mut doc).unwrap();
        assert!(!again.removed && !again.needs_rendering_removed);
    }
    // Nothing to do in a document without a form.
    let mut plain = pages("2.0", 1);
    assert!(!has_xfa(&plain));
    assert_eq!(
        remove_xfa(&mut plain).unwrap(),
        pdfc_ops::pdf20::XfaRemoval::default()
    );
}

// ---- hostile input -----------------------------------------------------

#[test]
fn readers_survive_damaged_files() {
    let mut doc = with_two_files("2.0");
    doc = {
        let mut six = pages("2.0", 6);
        let options = AttachmentOptions::default();
        attach::add_attachment(&mut six, "a.txt", b"first", &options).unwrap();
        attach::add_attachment(&mut six, &folder_key(2, "b.txt"), b"second", &options).unwrap();
        drop(doc);
        six
    };
    write_document_parts(&mut doc, &sample_parts()).unwrap();
    write_collection(&mut doc, &sample_collection()).unwrap();
    add_requirement(&mut doc, &Requirement::new(RequirementKind::Collection)).unwrap();
    let data = AssociateOptions::default();
    associate_file(&mut doc, Target::Page(0), "x.bin", b"x", &data).unwrap();
    let preferences = ViewerPreferences {
        print_page_range: vec![(0, 1)],
        ..ViewerPreferences::default()
    };
    write_viewer_preferences(&mut doc, &preferences).unwrap();
    // Uncompressed objects, so that damage lands in the dictionaries.
    let bytes = doc.save();
    let mut rng = Rng::new(0x5eed_0007);
    let mut loaded = 0_usize;
    for _ in 0..600 {
        let damaged = mutate(&bytes, &mut rng);
        let Ok(doc) = Document::load(&damaged) else {
            continue;
        };
        loaded += 1;
        let _ = read_document_parts(&doc);
        let _ = read_collection(&doc);
        let _ = read_items(&doc, "a.txt");
        let _ = read_requirements(&doc);
        let _ = read_viewer_preferences(&doc);
        let _ = list_associated_files(&doc);
        let _ = has_xfa(&doc);
        for path in [&[][..], &[0], &[0, 1], &[1, 0, 0]] {
            if let Ok(action) = go_to_part_action(&doc, path) {
                let _ = part_action_target(&doc, &action);
            }
        }
    }
    assert!(loaded > 100, "only {loaded} damaged files loaded");
}
