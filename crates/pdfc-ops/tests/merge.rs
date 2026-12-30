//! Merging: page order, materialised inheritance, annotation remapping,
//! output version, reloadability, damaged inputs and the rejection rules.
//! Document-level data is covered in `merge_documents.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::{
    PageSpec, RICH_MEDIA_BOXES, RICH_ROTATIONS, ROOT_CROP_BOX, add_dangling_entry,
    append_incremental_update, as_ints, break_startxref, content_text, corrupt_entry_offset, dict,
    encrypt_with_empty_password, encrypt_with_unknown_password, flat_document, flat_pdf, load,
    name, own, page_contents, pdf_with_catalog_entry, rich_pdf, rich_pdf_with,
};
use pdfc_core::{Document, Object, ObjectId};
use pdfc_ops::merge::{
    MergeError, MergeNote, MergeNoteKind, MergeOptions, merge_pdfs, merge_pdfs_with, unpack_inputs,
};
use pdfc_ops::metadata::read_info;
use pdfc_ops::size::analyze_pdf;

fn expect_unsupported(inputs: &[&[u8]]) -> &'static str {
    match merge_pdfs(inputs) {
        Err(MergeError::Unsupported(message)) => {
            assert_ne!(message, "");
            message
        }
        Err(MergeError::Invalid(message)) => panic!("expected Unsupported, got Invalid({message})"),
        Ok(_) => panic!("expected Unsupported, got Ok"),
    }
}

fn expect_invalid(inputs: &[&[u8]]) -> String {
    match merge_pdfs(inputs) {
        Err(MergeError::Invalid(message)) => {
            assert_ne!(message, "");
            message
        }
        Err(MergeError::Unsupported(message)) => {
            panic!("expected Invalid, got Unsupported({message})")
        }
        Ok(_) => panic!("expected Invalid, got Ok"),
    }
}

fn reference(object: &Object<'_>) -> ObjectId {
    object.as_reference().unwrap()
}

#[test]
fn pages_keep_input_order_across_three_inputs() {
    let a = rich_pdf("A", "1.7", false);
    let b = flat_pdf("B", "1.4", 1);
    let c = flat_pdf("C", "1.6", 2);
    let merged = merge_pdfs(&[&a.bytes, &b, &c]).unwrap();
    let expected = vec![
        content_text("A", 1),
        content_text("A", 2),
        content_text("A", 3),
        content_text("B", 1),
        content_text("C", 1),
        content_text("C", 2),
    ];
    assert_eq!(page_contents(&merged), expected);

    // The same inputs in another order give that order.
    let merged = merge_pdfs(&[&c, &a.bytes, &b]).unwrap();
    let contents = page_contents(&merged);
    assert_eq!(contents[0], content_text("C", 1));
    assert_eq!(contents[2], content_text("A", 1));
    assert_eq!(contents[5], content_text("B", 1));
}

#[test]
fn a_single_input_round_trips_its_pages() {
    let a = rich_pdf("solo", "1.7", false);
    let merged = merge_pdfs(&[&a.bytes]).unwrap();
    assert_eq!(page_contents(&merged), a.page_texts.to_vec());
}

#[test]
fn object_stream_inputs_merge_like_classic_ones() {
    let classic = rich_pdf("X", "1.7", false);
    let modern = rich_pdf("X", "1.7", true);
    assert_eq!(
        page_contents(&merge_pdfs(&[&modern.bytes]).unwrap()),
        page_contents(&merge_pdfs(&[&classic.bytes]).unwrap())
    );
}

#[test]
fn inherited_attributes_are_materialised_on_every_page() {
    let a = rich_pdf("inherit", "1.7", false);
    let merged = merge_pdfs(&[&a.bytes, &a.bytes]).unwrap();
    let doc = load(&merged);
    let pages = doc.page_ids();
    assert_eq!(pages.len(), 6);
    for (index, &page) in pages.iter().enumerate() {
        let source = index % 3;
        assert_eq!(
            as_ints(own(&doc, page, b"MediaBox").unwrap()),
            RICH_MEDIA_BOXES[source]
        );
        assert_eq!(
            own(&doc, page, b"Rotate").unwrap().as_i64().unwrap(),
            RICH_ROTATIONS[source]
        );
        assert_eq!(as_ints(own(&doc, page, b"CropBox").unwrap()), ROOT_CROP_BOX);
        // Page 3's `/Resources null` was replaced by the inherited value.
        let resources = own(&doc, page, b"Resources").unwrap().as_dict().unwrap();
        let font = doc
            .dereference(
                resources
                    .get(b"Font")
                    .unwrap()
                    .as_dict()
                    .unwrap()
                    .get(b"F1")
                    .unwrap(),
            )
            .as_dict()
            .unwrap();
        let descriptor = doc
            .dereference(font.get(b"FontDescriptor").unwrap())
            .as_dict()
            .unwrap();
        let program = doc
            .dereference(descriptor.get(b"FontFile2").unwrap())
            .as_stream()
            .unwrap();
        assert_eq!(program.content.len(), 321);
    }
    // The output page tree is flat and carries no inheritable attributes.
    let root = doc
        .get_dictionary(
            doc.get_dictionary(pages[0])
                .unwrap()
                .get(b"Parent")
                .unwrap()
                .as_reference()
                .unwrap(),
        )
        .unwrap();
    assert_eq!(root.get(b"Count").unwrap().as_i64().unwrap(), 6);
    for key in [&b"MediaBox"[..], b"CropBox", b"Rotate", b"Resources"] {
        assert!(!root.has(key));
    }
    // Pages of one input share one copy of their resources; the second
    // input gets its own copy.
    let resources_of =
        |page: ObjectId| reference(doc.get_dictionary(page).unwrap().get(b"Resources").unwrap());
    assert_eq!(resources_of(pages[0]), resources_of(pages[1]));
    assert_eq!(resources_of(pages[0]), resources_of(pages[2]));
    assert_ne!(resources_of(pages[0]), resources_of(pages[3]));
}

#[test]
fn null_or_missing_attributes_without_an_ancestor_stay_absent() {
    let doc = flat_document("1.7", &[PageSpec::new("x", [0, 0, 50, 60], None)]);
    let merged = merge_pdfs(&[&doc.save()]).unwrap();
    let out = load(&merged);
    let page = out.page_ids()[0];
    assert!(own(&out, page, b"Rotate").is_none());
    assert!(own(&out, page, b"CropBox").is_none());
    assert_eq!(
        as_ints(own(&out, page, b"MediaBox").unwrap()),
        [0, 0, 50, 60]
    );
}

/// Checks the annotations of the first page of a rich-document copy whose
/// pages are `pages[base..base + 3]`.
fn assert_annotations_point_at(
    doc: &Document<'_>,
    pages: &[ObjectId],
    base: usize,
) -> Vec<ObjectId> {
    let page = pages[base];
    let annots: Vec<ObjectId> = own(doc, page, b"Annots")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(reference)
        .collect();
    assert_eq!(annots.len(), 4);
    let [link_dest, link_goto, text, popup] = [annots[0], annots[1], annots[2], annots[3]];

    let link = doc.get_dictionary(link_dest).unwrap();
    assert_eq!(reference(link.get(b"P").unwrap()), page);
    let dest = link.get(b"Dest").unwrap().as_array().unwrap();
    assert_eq!(reference(&dest[0]), pages[base + 2]);
    assert_eq!(dest[1].as_name().unwrap(), b"Fit");

    let goto = doc.get_dictionary(link_goto).unwrap();
    assert_eq!(reference(goto.get(b"P").unwrap()), page);
    let action = goto.get(b"A").unwrap().as_dict().unwrap();
    let target = action.get(b"D").unwrap().as_array().unwrap();
    assert_eq!(reference(&target[0]), pages[base + 1]);

    let text_annot = doc.get_dictionary(text).unwrap();
    assert_eq!(reference(text_annot.get(b"P").unwrap()), page);
    assert_eq!(reference(text_annot.get(b"Popup").unwrap()), popup);
    assert_eq!(
        text_annot.get(b"Contents").unwrap().as_str().unwrap(),
        b"note"
    );
    let appearance = text_annot.get(b"AP").unwrap().as_dict().unwrap();
    let normal = doc
        .get_object(reference(appearance.get(b"N").unwrap()))
        .unwrap()
        .as_stream()
        .unwrap();
    assert_eq!(&*normal.content, b"0 0 1 rg 0 0 20 20 re f");

    let popup_annot = doc.get_dictionary(popup).unwrap();
    assert_eq!(reference(popup_annot.get(b"Parent").unwrap()), text);
    assert_eq!(reference(popup_annot.get(b"P").unwrap()), page);
    annots
}

#[test]
fn annotation_references_are_remapped_to_the_new_pages() {
    let a = rich_pdf("annots", "1.7", false);
    let b = flat_pdf("B", "1.7", 1);
    let merged = merge_pdfs(&[&b, &a.bytes, &a.bytes]).unwrap();
    let doc = load(&merged);
    let pages = doc.page_ids();
    assert_eq!(pages.len(), 7);
    let first = assert_annotations_point_at(&doc, &pages, 1);
    let second = assert_annotations_point_at(&doc, &pages, 4);
    // Each copy has its own annotation objects.
    assert!(first.iter().all(|id| !second.contains(id)));
    // Pages without annotations stay without.
    assert!(own(&doc, pages[0], b"Annots").is_none());
    assert!(own(&doc, pages[2], b"Annots").is_none());
}

#[test]
fn version_is_the_highest_input_version_but_at_least_1_5() {
    let cases: [(&[&str], &str); 6] = [
        (&["1.4", "1.7", "1.6"], "1.7"),
        (&["1.3", "1.2"], "1.5"),
        (&["1.4"], "1.5"),
        (&["1.6"], "1.6"),
        (&["2.0", "1.4"], "2.0"),
        (&["1.5", "1.10"], "1.10"),
    ];
    for (versions, expected) in cases {
        let inputs: Vec<Vec<u8>> = versions.iter().map(|v| flat_pdf("v", v, 1)).collect();
        let refs: Vec<&[u8]> = inputs.iter().map(Vec::as_slice).collect();
        let merged = merge_pdfs(&refs).unwrap();
        assert_eq!(load(&merged).version, expected, "inputs {versions:?}");
        assert!(merged.starts_with(format!("%PDF-{expected}").as_bytes()));
    }
}

#[test]
fn output_reloads_cleanly_and_can_be_processed_again() {
    let a = rich_pdf("again", "1.7", true);
    let b = flat_pdf("B", "1.4", 2);
    let merged = merge_pdfs(&[&a.bytes, &b]).unwrap();
    let doc = load(&merged);
    assert_eq!(doc.xref_section_count, 1);
    assert!(doc.xref_recovery.is_none());
    assert!(!doc.is_encrypted());
    assert_eq!(doc.page_ids().len(), 5);

    // The merged file passes the analyzer's strict checks. The metadata of
    // this input is no packet that can be read, so none is carried.
    let analysis = analyze_pdf(&merged).unwrap();
    assert_eq!(analysis.pages, 5);
    assert_eq!(analysis.images, a.sizes.images);
    assert_eq!(analysis.fonts, a.sizes.fonts);
    assert_eq!(analysis.metadata, 0);
    assert_eq!(analysis.other_streams, a.sizes.other);

    // And it can be merged again.
    let twice = merge_pdfs(&[&merged, &merged]).unwrap();
    assert_eq!(load(&twice).page_ids().len(), 10);
    let mut expected = page_contents(&merged);
    expected.extend(page_contents(&merged));
    assert_eq!(page_contents(&twice), expected);
}

#[test]
fn merging_is_deterministic() {
    let a = rich_pdf("det", "1.7", false);
    let b = flat_pdf("B", "1.4", 3);
    assert_eq!(
        merge_pdfs(&[&a.bytes, &b]).unwrap(),
        merge_pdfs(&[&a.bytes, &b]).unwrap()
    );
}

#[test]
fn empty_input_list_is_invalid() {
    let message = expect_invalid(&[]);
    assert!(message.contains("at least one"));
}

#[test]
fn unreadable_inputs_are_invalid_in_any_position() {
    let good = flat_pdf("ok", "1.7", 1);
    for bad in [&b""[..], b"garbage", b"%PDF-1.7\n", &[0_u8; 32]] {
        expect_invalid(&[bad]);
        expect_invalid(&[&good, bad]);
        expect_invalid(&[&good, &good, bad]);
    }
}

#[test]
fn encrypted_inputs_are_unsupported_in_any_position() {
    let good = flat_pdf("ok", "1.7", 1);
    let mut locked = flat_document("1.7", &[PageSpec::new("x", [0, 0, 1, 1], None)]);
    encrypt_with_unknown_password(&mut locked);
    let mut opened = flat_document("1.7", &[PageSpec::new("x", [0, 0, 1, 1], None)]);
    encrypt_with_empty_password(&mut opened);
    for (label, bad) in [
        ("password-encrypted", locked.save()),
        ("empty-password encrypted", opened.save()),
    ] {
        for inputs in [
            vec![bad.as_slice()],
            vec![&good, &bad],
            vec![&good, &good, &bad],
        ] {
            let message = expect_unsupported(&inputs);
            assert!(message.contains("encrypted"), "{label}");
        }
    }
}

/// Damaged cross-reference data is merged as the loader repaired it, with
/// a note, unless the caller refuses recovered input.
#[test]
fn damaged_inputs_are_merged_with_a_note_or_refused() {
    let good = flat_pdf("ok", "1.7", 1);
    let cases: Vec<(&str, Vec<u8>, usize, MergeNoteKind)> = vec![
        (
            "rebuilt xref",
            break_startxref(&good),
            1,
            MergeNoteKind::Recovered,
        ),
        (
            "repaired entry",
            corrupt_entry_offset(&flat_pdf("r", "1.7", 2), 2),
            2,
            MergeNoteKind::Recovered,
        ),
        (
            "dangling entry",
            add_dangling_entry(&good),
            1,
            MergeNoteKind::MissingObjects,
        ),
    ];
    let strict = MergeOptions {
        allow_recovered: false,
        ..MergeOptions::default()
    };
    for (label, bad, pages, kind) in &cases {
        for (input, inputs) in [
            vec![bad.as_slice()],
            vec![&good, bad],
            vec![&good, &good, bad],
        ]
        .into_iter()
        .enumerate()
        {
            let merged = merge_pdfs_with(&inputs, &MergeOptions::default()).unwrap();
            assert_eq!(merged.notes, [MergeNote { input, kind: *kind }], "{label}");
            assert_eq!(
                load(&merged.bytes).page_ids().len(),
                pages + input,
                "{label}"
            );
            assert_eq!(merged.bytes, merge_pdfs(&inputs).unwrap(), "{label}");
            match merge_pdfs_with(&inputs, &strict) {
                Err(MergeError::Unsupported(message)) => assert_ne!(message, "", "{label}"),
                other => panic!("{label}: expected Unsupported, got {other:?}"),
            }
        }
    }
    let untouched = merge_pdfs_with(&[&good], &strict).unwrap();
    assert_eq!(untouched.notes, []);
}

/// A file saved in more than one piece (an incremental update, or a
/// linearized file) merges like the same document saved in one piece: the
/// loader has already applied the update.
#[test]
fn incremental_updates_merge_like_a_single_save() {
    for modern in [false, true] {
        let single = rich_pdf("m", "1.7", modern).bytes;
        let updated = append_incremental_update(&single);
        assert_eq!(Document::load(&updated).unwrap().xref_section_count, 2);
        let pages = load(&single).page_ids().len();
        let from_single = merge_pdfs(&[&single, &single]).unwrap();
        let from_updated = merge_pdfs(&[&updated, &single]).unwrap();
        assert_eq!(load(&from_updated).page_ids().len(), pages * 2);
        // The update only added an Info dictionary, which is carried.
        assert!(read_info(&load(&from_single)).is_empty());
        let info = read_info(&load(&updated));
        assert!(!info.is_empty(), "modern: {modern}");
        assert_eq!(read_info(&load(&from_updated)), info);
        assert_eq!(page_contents(&from_updated), page_contents(&from_single));
    }
}

#[test]
fn unmarked_mark_info_is_accepted() {
    let bytes = pdf_with_catalog_entry(
        "MarkInfo",
        Object::Dictionary(dict([("Marked", Object::Boolean(false))])),
    );
    assert_eq!(load(&merge_pdfs(&[&bytes]).unwrap()).page_ids().len(), 1);
}

fn with_first_annotation(edit: impl FnOnce(&mut pdfc_core::Dictionary<'_>)) -> Vec<u8> {
    rich_pdf_with("named", "1.7", false, |doc, pages| {
        let annots = doc
            .get_dictionary(pages[0])
            .unwrap()
            .get(b"Annots")
            .unwrap()
            .as_array()
            .unwrap()
            .clone();
        let first = annots[0].as_reference().unwrap();
        edit(doc.get_dictionary_mut(first).unwrap());
    })
    .bytes
}

/// Named destinations that no input defines are copied as they are: there
/// is nothing they could be confused with. (Inputs that define names are
/// covered in `merge_documents.rs`.)
#[test]
fn undefined_named_destinations_are_copied_unchanged() {
    let text = || Object::string_literal("Chapter1");
    let by_name = with_first_annotation(|link| link.set("Dest", name("Chapter1")));
    let by_string =
        with_first_annotation(|link| link.set("Dest", Object::string_literal("Chapter1")));
    let by_action = with_first_annotation(|link| {
        link.remove(b"Dest");
        link.set(
            "A",
            Object::Dictionary(dict([
                ("S", name("GoTo")),
                ("D", Object::string_literal("Chapter1")),
            ])),
        );
    });
    let cases = [
        (&by_name, name("Chapter1")),
        (&by_string, text()),
        (&by_action, text()),
    ];
    for (bytes, expected) in cases {
        let merged = load(&merge_pdfs(&[bytes, bytes]).unwrap());
        assert_eq!(merged.page_ids().len(), 6);
        for page in [0, 3] {
            let page = merged.get_dictionary(merged.page_ids()[page]).unwrap();
            let annots = page.get(b"Annots").unwrap().as_array().unwrap();
            let link = merged.get_dictionary(reference(&annots[0])).unwrap();
            let dest = match link.get(b"A") {
                Ok(action) => action.as_dict().unwrap().get(b"D").unwrap(),
                Err(_) => link.get(b"Dest").unwrap(),
            };
            assert_eq!(dest, &expected);
        }
    }
}

#[test]
fn non_goto_actions_with_name_destinations_are_accepted() {
    let bytes = with_first_annotation(|link| {
        link.remove(b"Dest");
        link.set(
            "A",
            Object::Dictionary(dict([("S", name("Named")), ("N", name("NextPage"))])),
        );
    });
    assert_eq!(load(&merge_pdfs(&[&bytes]).unwrap()).page_ids().len(), 3);
}

/// Rewrites the root `/Pages` dictionary of a three-page flat document.
fn with_root_pages(edit: impl FnOnce(&mut Document<'_>, ObjectId)) -> Vec<u8> {
    let mut doc = flat_document(
        "1.7",
        &[
            PageSpec::new("1", [0, 0, 1, 1], None),
            PageSpec::new("2", [0, 0, 1, 1], None),
            PageSpec::new("3", [0, 0, 1, 1], None),
        ],
    );
    let root = doc
        .catalog()
        .unwrap()
        .get(b"Pages")
        .unwrap()
        .as_reference()
        .unwrap();
    edit(&mut doc, root);
    doc.save()
}

/// Page trees that the strict walk refuses are walked the way viewers walk
/// them, and the merge says so.
#[test]
fn damaged_page_trees_are_walked_leniently() {
    let first_kid = |doc: &Document<'_>, root: ObjectId| {
        let kids = doc.get_dictionary(root).unwrap().get(b"Kids").unwrap();
        kids.as_array().unwrap()[0].as_reference().unwrap()
    };
    let push_kid = |doc: &mut Document<'_>, root: ObjectId, kid: Object<'static>| {
        let kids = doc
            .get_dictionary_mut(root)
            .unwrap()
            .get_mut(b"Kids")
            .unwrap();
        kids.as_array_mut().unwrap().push(kid);
    };
    let mut cases: Vec<Vec<u8>> = Vec::new();
    // /Count wrong, missing, zero or negative.
    for count in [Some(2), Some(4), Some(100), Some(0), Some(-3), None] {
        cases.push(with_root_pages(|doc, root| {
            let pages = doc.get_dictionary_mut(root).unwrap();
            match count {
                Some(count) => pages.set("Count", Object::Integer(count)),
                None => {
                    pages.remove(b"Count");
                }
            }
        }));
    }
    // Kids that are a direct dictionary, missing, or a loop back to the root.
    cases.push(with_root_pages(|doc, root| {
        push_kid(
            doc,
            root,
            Object::Dictionary(dict([("Type", name("Page"))])),
        );
    }));
    cases.push(with_root_pages(|doc, root| {
        push_kid(doc, root, Object::Reference((999, 0)));
    }));
    cases.push(with_root_pages(|doc, root| {
        push_kid(doc, root, Object::Reference(root));
    }));
    // A page with an unexpected /Type, or none.
    cases.push(with_root_pages(|doc, root| {
        let first = first_kid(doc, root);
        doc.get_dictionary_mut(first)
            .unwrap()
            .set("Type", name("Annot"));
    }));
    cases.push(with_root_pages(|doc, root| {
        let first = first_kid(doc, root);
        doc.get_dictionary_mut(first).unwrap().remove(b"Type");
    }));
    let note = MergeNote {
        input: 0,
        kind: MergeNoteKind::PageTreeRepaired,
    };
    for (index, bytes) in cases.iter().enumerate() {
        let merged = merge_pdfs_with(&[bytes], &MergeOptions::default()).unwrap();
        assert_eq!(merged.notes, [note], "case {index}");
        assert_eq!(load(&merged.bytes).page_ids().len(), 3, "case {index}");
        assert_eq!(
            page_contents(&merged.bytes),
            ["1", "2", "3"],
            "case {index}"
        );
    }
}

#[test]
fn page_trees_without_pages_are_invalid() {
    let cases = [
        // /Kids missing: nothing to walk.
        with_root_pages(|doc, root| {
            doc.get_dictionary_mut(root).unwrap().remove(b"Kids");
        }),
        // /Pages that is not a reference.
        with_root_pages(|doc, _| {
            let catalog = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
            doc.get_dictionary_mut(catalog)
                .unwrap()
                .set("Pages", Object::Integer(2));
        }),
    ];
    for bytes in &cases {
        expect_invalid(&[bytes]);
    }
}

#[test]
fn a_document_without_a_catalog_is_invalid() {
    let mut doc = Document::with_version("1.7");
    doc.add_object(dict([("Type", name("Pages"))]));
    let message = expect_invalid(&[&doc.save()]);
    assert!(message.contains("catalog"), "{message}");
}

#[test]
fn deeply_nested_page_objects_do_not_overflow_the_stack() {
    let mut doc = flat_document("1.7", &[PageSpec::new("deep", [0, 0, 1, 1], None)]);
    let page = doc.page_ids()[0];
    let mut nested = Object::Integer(1);
    for _ in 0..200 {
        nested = Object::Array(vec![nested]);
    }
    doc.get_dictionary_mut(page)
        .unwrap()
        .set("PieceInfo", nested);
    let merged = merge_pdfs(&[&doc.save()]).unwrap();
    assert_eq!(page_contents(&merged), vec!["deep".to_string()]);
}

#[test]
fn error_variants_display_their_message() {
    let invalid = merge_pdfs(&[]).unwrap_err();
    assert_eq!(invalid.to_string(), "at least one input PDF is required");
    let mut locked = flat_document("1.7", &[PageSpec::new("x", [0, 0, 1, 1], None)]);
    encrypt_with_unknown_password(&mut locked);
    let unsupported = merge_pdfs(&[&locked.save()]).unwrap_err();
    assert!(unsupported.to_string().contains("encrypted"));
    let boxed: Box<dyn std::error::Error> = Box::new(unsupported);
    assert!(boxed.source().is_none());
}

// ----- unpack_inputs (the WASM payload format) ----------------------------------------------

fn pack(inputs: &[&[u8]]) -> Vec<u8> {
    let mut out = (inputs.len() as u32).to_le_bytes().to_vec();
    for input in inputs {
        out.extend_from_slice(&(input.len() as u32).to_le_bytes());
        out.extend_from_slice(input);
    }
    out
}

#[test]
fn merge_count_boundary() {
    use pdfc_ops::merge::MAX_MERGE_INPUTS;
    let mut inputs = vec![b"x".as_slice(); MAX_MERGE_INPUTS];
    assert_eq!(unpack_inputs(&pack(&inputs)).unwrap(), inputs);
    inputs.push(b"x");
    assert!(matches!(
        unpack_inputs(&pack(&inputs)),
        Err(MergeError::Invalid(_))
    ));
    assert!(
        matches!(merge_pdfs(&inputs), Err(MergeError::Invalid(message)) if message == "too many merge inputs")
    );
}

#[test]
fn unpack_inputs_round_trips() {
    let inputs: [&[u8]; 4] = [b"first", b"", b"third input", &[0, 1, 2, 3]];
    assert_eq!(unpack_inputs(&pack(&inputs)).unwrap(), inputs);
    assert_eq!(unpack_inputs(&pack(&[b"x"])).unwrap(), [b"x"]);
}

#[test]
fn unpack_inputs_rejects_malformed_payloads() {
    let valid = pack(&[b"abc", b"de"]);
    let mut cases: Vec<Vec<u8>> = vec![
        Vec::new(),
        vec![1, 0, 0],
        0_u32.to_le_bytes().to_vec(),
        // Count larger than the entries present.
        pack(&[b"abc"])
            .into_iter()
            .enumerate()
            .map(|(i, b)| if i == 0 { 2 } else { b })
            .collect(),
        // An absurd count must not allocate or loop for long.
        u32::MAX.to_le_bytes().to_vec(),
        // A length running past the end.
        [1_u32.to_le_bytes(), u32::MAX.to_le_bytes()].concat(),
    ];
    // Every proper truncation, and trailing bytes.
    for end in 0..valid.len() {
        cases.push(valid[..end].to_vec());
    }
    let mut trailing = valid.clone();
    trailing.push(0);
    cases.push(trailing);
    for payload in &cases {
        assert!(
            matches!(unpack_inputs(payload), Err(MergeError::Invalid(_))),
            "{payload:?}"
        );
    }
}

#[test]
fn unpacked_inputs_merge() {
    let a = flat_pdf("P", "1.7", 2);
    let b = flat_pdf("Q", "1.7", 1);
    let packed = pack(&[&a, &b]);
    let inputs = unpack_inputs(&packed).unwrap();
    assert_eq!(
        page_contents(&merge_pdfs(&inputs).unwrap()),
        vec![
            content_text("P", 1),
            content_text("P", 2),
            content_text("Q", 1)
        ]
    );
}
