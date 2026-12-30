//! Right-angle rotation: angle semantics, inherited `/Rotate`, preserved
//! content, and rejections.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::{
    PageSpec, RICH_MEDIA_BOXES, RICH_ROTATIONS, add_dangling_entry, append_incremental_update,
    as_ints, break_startxref, corrupt_entry_offset, dict, encrypt_with_empty_password,
    encrypt_with_unknown_password, flat_document, flat_pdf, inherited, load, name, own,
    page_contents, pdf_with_catalog_entry, rich_pdf, rich_pdf_with,
};
use pdfc_core::{Document, Object};
use pdfc_ops::doc::{open, open_with_password, save};
use pdfc_ops::rotate::{RotateError, Turn, rotate_pages, rotate_pdf_right_angle};

fn rotations(bytes: &[u8]) -> Vec<i64> {
    let doc = load(bytes);
    doc.page_ids()
        .into_iter()
        .map(|page| own(&doc, page, b"Rotate").unwrap().as_i64().unwrap())
        .collect()
}

fn expect_unsupported(input: &[u8], degrees: i32) {
    match rotate_pdf_right_angle(input, degrees) {
        Err(RotateError::Unsupported(message)) => assert_ne!(message, ""),
        Err(RotateError::Invalid(message)) => {
            panic!("expected Unsupported, got Invalid({message})")
        }
        Ok(_) => panic!("expected Unsupported, got Ok"),
    }
}

fn expect_invalid(input: &[u8], degrees: i32) {
    match rotate_pdf_right_angle(input, degrees) {
        Err(RotateError::Invalid(message)) => assert_ne!(message, ""),
        Err(RotateError::Unsupported(message)) => {
            panic!("expected Invalid, got Unsupported({message})")
        }
        Ok(_) => panic!("expected Invalid, got Ok"),
    }
}

#[test]
fn right_angles_advance_each_effective_rotation() {
    let rich = rich_pdf("rot", "1.7", false);
    let large = 90 * 23_860_929; // the largest multiple of 90 below i32::MAX
    for degrees in [
        0, 90, 180, 270, -90, -180, -270, 360, -360, 450, 720, -450, large, -large,
    ] {
        let rotated = rotate_pdf_right_angle(&rich.bytes, degrees).unwrap();
        let expected: Vec<i64> = RICH_ROTATIONS
            .iter()
            .map(|r| (r + i64::from(degrees)).rem_euclid(360))
            .collect();
        assert_eq!(rotations(&rotated), expected, "{degrees} degrees");
    }
}

#[test]
fn named_angles_have_their_documented_meaning() {
    let flat = flat_pdf("flat", "1.7", 1);
    for (degrees, expected) in [
        (90, 90),
        (180, 180),
        (270, 270),
        (-90, 270),
        (450, 90),
        (0, 0),
    ] {
        let rotated = rotate_pdf_right_angle(&flat, degrees).unwrap();
        assert_eq!(rotations(&rotated), [expected], "{degrees} degrees");
    }
}

#[test]
fn rotation_is_written_on_each_page_and_composes() {
    let rich = rich_pdf("compose", "1.7", false);
    let once = rotate_pdf_right_angle(&rich.bytes, 180).unwrap();
    let twice =
        rotate_pdf_right_angle(&rotate_pdf_right_angle(&rich.bytes, 90).unwrap(), 90).unwrap();
    assert_eq!(rotations(&once), rotations(&twice));
    let back =
        rotate_pdf_right_angle(&rotate_pdf_right_angle(&rich.bytes, 90).unwrap(), -90).unwrap();
    assert_eq!(rotations(&back), RICH_ROTATIONS);
}

#[test]
fn page_own_values_are_normalised_before_rotating() {
    let doc = flat_document(
        "1.7",
        &[
            PageSpec::new("a", [0, 0, 1, 1], Some(-90)),
            PageSpec::new("b", [0, 0, 1, 1], Some(450)),
            PageSpec::new("c", [0, 0, 1, 1], Some(-720)),
            PageSpec::new("d", [0, 0, 1, 1], Some(4_294_967_386)), // truncated to i32: 90
        ],
    );
    let rotated = rotate_pdf_right_angle(&doc.save(), 90).unwrap();
    assert_eq!(rotations(&rotated), [0, 180, 90, 180]);
}

#[test]
fn inherited_null_indirect_and_non_integer_rotations() {
    let rich = rich_pdf_with("inh", "1.7", false, |doc, pages| {
        // Page 1: an indirect integer.
        let angle = doc.add_object(Object::Integer(180));
        doc.get_dictionary_mut(pages[0])
            .unwrap()
            .set("Rotate", Object::Reference(angle));
        // Page 2: an explicit null falls through to the middle node (270).
        doc.get_dictionary_mut(pages[1])
            .unwrap()
            .set("Rotate", Object::Null);
        // Page 3: a non-integer value falls through to the middle node too.
        doc.get_dictionary_mut(pages[2])
            .unwrap()
            .set("Rotate", name("Ninety"));
    });
    let rotated = rotate_pdf_right_angle(&rich.bytes, 90).unwrap();
    assert_eq!(rotations(&rotated), [270, 0, 0]);
}

#[test]
fn everything_else_is_preserved() {
    let rich = rich_pdf("keep", "1.7", true);
    let rotated = rotate_pdf_right_angle(&rich.bytes, 270).unwrap();
    assert_eq!(page_contents(&rotated), rich.page_texts.to_vec());
    let doc = load(&rotated);
    assert_eq!(doc.xref_section_count, 1);
    assert!(doc.xref_recovery.is_none());
    for (index, page) in doc.page_ids().into_iter().enumerate() {
        assert_eq!(
            as_ints(inherited(&doc, page, b"MediaBox").unwrap()),
            RICH_MEDIA_BOXES[index]
        );
        assert!(inherited(&doc, page, b"Resources").is_some());
    }
    // Document-level data survives (unlike a merge).
    assert!(doc.catalog().unwrap().has(b"Metadata"));
    let first = doc.page_ids()[0];
    assert_eq!(
        own(&doc, first, b"Annots")
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        4
    );
    // The output is again acceptable to the strict size analyzer.
    let analysis = pdfc_ops::analyze_pdf(&rotated).unwrap();
    assert_eq!(analysis.pages, 3);
    assert_eq!(analysis.metadata, rich.sizes.metadata);
}

#[test]
fn document_level_features_do_not_block_rotation() {
    // Rotation keeps the whole document, so only the structural checks apply.
    for key in [
        "OCProperties",
        "StructTreeRoot",
        "Outlines",
        "AcroForm",
        "Names",
    ] {
        let bytes = pdf_with_catalog_entry(key, Object::Dictionary(dict([])));
        assert_eq!(
            rotations(&rotate_pdf_right_angle(&bytes, 90).unwrap()),
            [90]
        );
    }
}

#[test]
fn non_right_angles_are_unsupported() {
    let flat = flat_pdf("odd", "1.7", 1);
    for degrees in [1, 45, 89, 91, 135, -1, -45, -89, 359, i32::MAX, i32::MIN] {
        expect_unsupported(&flat, degrees);
        // The angle is checked before the input is even parsed.
        expect_unsupported(b"not a PDF", degrees);
    }
}

#[test]
fn structural_variants_are_unsupported() {
    let good = flat_pdf("ok", "1.7", 2);
    let mut locked = flat_document("1.7", &[PageSpec::new("x", [0, 0, 1, 1], None)]);
    encrypt_with_unknown_password(&mut locked);
    let mut opened = flat_document("1.7", &[PageSpec::new("x", [0, 0, 1, 1], None)]);
    encrypt_with_empty_password(&mut opened);
    let cases = [
        locked.save(),
        opened.save(),
        break_startxref(&good),
        corrupt_entry_offset(&good, 2),
        add_dangling_entry(&good),
    ];
    for bytes in &cases {
        expect_unsupported(bytes, 90);
    }
}

/// An incremental update is applied by the loader, so the file rotates
/// like the same document saved in one piece, and the output is one piece.
#[test]
fn incremental_updates_rotate() {
    let good = flat_pdf("ok", "1.7", 2);
    let updated = append_incremental_update(&good);
    let rotated = rotate_pdf_right_angle(&updated, 90).unwrap();
    let document = Document::load(&rotated).unwrap();
    assert_eq!(document.xref_section_count, 1);
    assert_eq!(document.page_ids().len(), 2);
    for page in document.page_ids() {
        let rotate = document
            .get_dictionary(page)
            .unwrap()
            .get(b"Rotate")
            .unwrap();
        assert_eq!(rotate.as_i64().unwrap(), 90);
    }
    // The update's Info dictionary is part of the document now.
    assert!(document.trailer.has(b"Info"));
}

/// A linearized file's parameter dictionary describes the input's layout;
/// the rewrite is not linearized and must not claim to be.
#[test]
fn linearization_dictionary_is_dropped() {
    let good = flat_pdf("ok", "1.7", 1);
    // An update that adds a linearization parameter dictionary stands in
    // for a linearized file: more than one section, and such an object.
    let mut updated = append_incremental_update(&good);
    let marker = b"<</Producer (update)>>";
    let at = updated
        .windows(marker.len())
        .position(|w| w == marker)
        .unwrap();
    updated[at..at + marker.len()].copy_from_slice(b"<</Linearized 1/L 99>>");
    assert!(
        Document::load(&updated)
            .unwrap()
            .objects
            .values()
            .any(|o| o.as_dict().is_ok_and(|d| d.has(b"Linearized")))
    );
    let rotated = rotate_pdf_right_angle(&updated, 180).unwrap();
    let document = Document::load(&rotated).unwrap();
    assert!(
        !document
            .objects
            .values()
            .any(|o| o.as_dict().is_ok_and(|d| d.has(b"Linearized")))
    );
    assert_eq!(document.page_ids().len(), 1);
}

#[test]
fn page_count_mismatch_is_unsupported() {
    let mut doc = flat_document("1.7", &[PageSpec::new("x", [0, 0, 1, 1], None)]);
    let root = doc
        .catalog()
        .unwrap()
        .get(b"Pages")
        .unwrap()
        .as_reference()
        .unwrap();
    doc.get_dictionary_mut(root)
        .unwrap()
        .set("Count", Object::Integer(2));
    expect_unsupported(&doc.save(), 90);
}

#[test]
fn unreadable_input_is_invalid() {
    for bytes in [&b""[..], b"garbage", b"%PDF-1.7\n", &[0xFF; 40]] {
        expect_invalid(bytes, 90);
    }
    let mut doc = Document::with_version("1.7");
    doc.add_object(dict([("Type", name("Pages"))]));
    expect_invalid(&doc.save(), 90);
}

#[test]
fn errors_display_their_message() {
    let error = rotate_pdf_right_angle(b"", 90).unwrap_err();
    assert_eq!(error.to_string(), "input PDF is empty");
    let error = rotate_pdf_right_angle(b"", 45).unwrap_err();
    assert!(error.to_string().contains("multiples of 90"));
    let boxed: Box<dyn std::error::Error> = Box::new(error);
    assert!(boxed.source().is_none());
}

/// The angle at which each page is shown.
fn shown(document: &Document<'_>) -> Vec<i64> {
    let pages = document.page_ids().into_iter();
    let angles = pages.map(|page| {
        let angle = inherited(document, page, b"Rotate");
        angle.map_or(0, |angle| angle.as_i64().unwrap())
    });
    angles.collect()
}

#[test]
fn chosen_pages_turn_and_the_others_stay() {
    let rich = rich_pdf("some", "1.7", false);
    let before: Vec<i64> = RICH_ROTATIONS.to_vec();
    let last = before.len() - 1;
    for (turn, expected) in [
        (Turn::By(90), before[last] + 90),
        (Turn::By(-90), before[last] - 90),
        (Turn::By(-810), before[last] - 90),
        (Turn::To(180), 180),
        (Turn::To(-90), 270),
        (Turn::To(0), 0),
        (Turn::To(360), 0),
    ] {
        let mut document = open(&rich.bytes).unwrap();
        // The same page twice is one turn.
        rotate_pages(&mut document, Some(&[last, last]), turn).unwrap();
        let mut after = before.clone();
        after[last] = expected.rem_euclid(360);
        assert_eq!(shown(&open(&save(&document)).unwrap()), after, "{turn:?}");
    }
    let mut document = open(&rich.bytes).unwrap();
    rotate_pages(&mut document, None, Turn::By(90)).unwrap();
    let all: Vec<i64> = before.iter().map(|r| (r + 90).rem_euclid(360)).collect();
    assert_eq!(shown(&document), all);
    rotate_pages(&mut document, Some(&[]), Turn::By(90)).unwrap();
    assert_eq!(shown(&document), all);
}

#[test]
fn a_turn_that_cannot_be_made_changes_nothing() {
    let rich = rich_pdf("bad", "1.7", false);
    let mut document = open(&rich.bytes).unwrap();
    let before = shown(&document);
    let count = before.len();
    for (pages, turn) in [
        (vec![0], Turn::By(45)),
        (vec![0], Turn::To(1)),
        (vec![0], Turn::By(i32::MAX)),
        (vec![0, count], Turn::By(90)),
        (vec![usize::MAX], Turn::To(90)),
    ] {
        assert!(rotate_pages(&mut document, Some(&pages), turn).is_err());
        assert_eq!(shown(&document), before);
    }
}

#[test]
fn a_page_listed_twice_turns_once() {
    let mut document = flat_document("1.7", &[PageSpec::new("q Q", [0, 0, 10, 20], Some(90))]);
    let page = document.page_ids()[0];
    let tree = document.get_dictionary(page).unwrap().get(b"Parent");
    let tree = tree.unwrap().as_reference().unwrap();
    let kids = document.get_dictionary_mut(tree).unwrap();
    kids.set("Kids", vec![Object::from(page), page.into()]);
    kids.set("Count", 2);
    rotate_pages(&mut document, None, Turn::By(90)).unwrap();
    let angle = own(&document, page, b"Rotate").unwrap();
    assert_eq!(angle.as_i64().unwrap(), 180);
}

#[test]
fn protected_and_damaged_documents_turn_once_they_are_open() {
    let flat = flat_pdf("open", "1.7", 3);
    let mut document = load(&flat);
    encrypt_with_empty_password(&mut document);
    let protected = document.save();
    let damaged = break_startxref(&flat);
    for bytes in [&protected, &damaged] {
        assert!(rotate_pdf_right_angle(bytes, 90).is_err());
    }
    for mut document in [
        open_with_password(&protected, b"").unwrap(),
        open(&damaged).unwrap(),
    ] {
        rotate_pages(&mut document, Some(&[1]), Turn::By(270)).unwrap();
        let saved = save(&document);
        assert_eq!(shown(&open(&saved).unwrap()), [0, 270, 0]);
    }
}
