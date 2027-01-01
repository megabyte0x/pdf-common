//! Page extraction: order, duplicates, range boundaries, out-of-range
//! errors, reference handling and `PageExtractor` reuse.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use std::collections::HashSet;

use common::{
    PageSpec, RICH_MEDIA_BOXES, RICH_ROTATIONS, as_ints, content_text,
    encrypt_with_unknown_password, flat_document, flat_pdf, load, own, page_contents, rich_pdf,
};
use pdfc_core::{Document, Object};
use pdfc_ops::merge::{MergeError, merge_pdfs};
use pdfc_ops::split::{PageExtractor, extract_pages, split_ranges};

fn is_invalid<T>(result: &Result<T, MergeError>) -> bool {
    matches!(result, Err(MergeError::Invalid(_)))
}

fn link_target<'d>(doc: &Document<'d>, page: (u32, u16)) -> (Object<'d>, Object<'d>) {
    let annots = own(doc, page, b"Annots").unwrap().as_array().unwrap();
    let dest_link = doc
        .get_dictionary(annots[0].as_reference().unwrap())
        .unwrap();
    let goto_link = doc
        .get_dictionary(annots[1].as_reference().unwrap())
        .unwrap();
    let dest = dest_link.get(b"Dest").unwrap().as_array().unwrap()[0].clone();
    let goto = goto_link
        .get(b"A")
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"D")
        .unwrap()
        .as_array()
        .unwrap()[0]
        .clone();
    (dest, goto)
}

#[test]
fn extract_pages_keeps_the_requested_order_and_duplicates() {
    let rich = rich_pdf("S", "1.7", false);
    let out = extract_pages(&rich.bytes, &[2, 0, 2, 1]).unwrap();
    assert_eq!(
        page_contents(&out),
        vec![
            rich.page_texts[2].clone(),
            rich.page_texts[0].clone(),
            rich.page_texts[2].clone(),
            rich.page_texts[1].clone(),
        ]
    );
    let doc = load(&out);
    let pages = doc.page_ids();
    // Each repetition is its own page object.
    assert_eq!(pages.iter().collect::<HashSet<_>>().len(), 4);
    // Inherited attributes are materialised on each copy.
    for (page, source) in pages.iter().zip([2, 0, 2, 1]) {
        assert_eq!(
            as_ints(own(&doc, *page, b"MediaBox").unwrap()),
            RICH_MEDIA_BOXES[source]
        );
        assert_eq!(
            own(&doc, *page, b"Rotate").unwrap().as_i64().unwrap(),
            RICH_ROTATIONS[source]
        );
        assert!(own(&doc, *page, b"Resources").unwrap().as_dict().is_ok());
    }
}

#[test]
fn links_to_selected_pages_are_remapped_and_others_become_null() {
    let rich = rich_pdf("L", "1.7", false);

    // Pages 1 and 3: the /Dest link targets page 3, the GoTo targets page 2.
    let doc = load(&extract_pages(&rich.bytes, &[0, 2]).unwrap());
    let pages = doc.page_ids();
    let (dest, goto) = link_target(&doc, pages[0]);
    assert_eq!(dest.as_reference().unwrap(), pages[1]);
    assert_eq!(goto, Object::Null);

    // With page 3 repeated, links go to its first copy.
    let doc = load(&extract_pages(&rich.bytes, &[2, 0, 2]).unwrap());
    let pages = doc.page_ids();
    let (dest, _) = link_target(&doc, pages[1]);
    assert_eq!(dest.as_reference().unwrap(), pages[0]);

    // With every page selected, both links resolve.
    let doc = load(&extract_pages(&rich.bytes, &[0, 1, 2]).unwrap());
    let pages = doc.page_ids();
    let (dest, goto) = link_target(&doc, pages[0]);
    assert_eq!(dest.as_reference().unwrap(), pages[2]);
    assert_eq!(goto.as_reference().unwrap(), pages[1]);
}

#[test]
fn unselected_pages_do_not_drag_their_objects_along() {
    let rich = rich_pdf("U", "1.7", false);
    let out = extract_pages(&rich.bytes, &[1]).unwrap();
    let doc = load(&out);
    let annotations = doc
        .objects
        .values()
        .filter_map(|o| o.as_dict().ok())
        .filter(|d| d.type_name() == Some(b"Annot"))
        .count();
    assert_eq!(annotations, 0);
    let analysis = pdfc_ops::analyze_pdf(&out).unwrap();
    assert_eq!(analysis.pages, 1);
    assert_eq!(analysis.other_streams, 0);
    // The pages share a font and a picture, and this one draws only text.
    assert_eq!(analysis.images, 0);
    assert_eq!(analysis.fonts, rich.sizes.fonts);
}

#[test]
fn extracting_every_page_matches_a_single_input_merge() {
    let rich = rich_pdf("all", "1.7", true);
    assert_eq!(
        extract_pages(&rich.bytes, &[0, 1, 2]).unwrap(),
        merge_pdfs(&[&rich.bytes]).unwrap()
    );
}

#[test]
fn out_of_range_and_empty_selections_are_invalid() {
    let pdf = flat_pdf("R", "1.7", 3);
    assert!(is_invalid(&extract_pages(&pdf, &[])));
    assert!(is_invalid(&extract_pages(&pdf, &[3])));
    assert!(is_invalid(&extract_pages(&pdf, &[0, 1, 2, 3])));
    assert!(is_invalid(&extract_pages(&pdf, &[u32::MAX])));
    assert!(extract_pages(&pdf, &[2]).is_ok());
}

#[test]
fn split_ranges_respects_boundaries() {
    let pdf = flat_pdf("B", "1.7", 5);
    let parts = split_ranges(&pdf, &[0..1, 1..3, 3..5]).unwrap();
    let contents: Vec<Vec<String>> = parts.iter().map(|p| page_contents(p)).collect();
    assert_eq!(
        contents,
        vec![
            vec![content_text("B", 1)],
            vec![content_text("B", 2), content_text("B", 3)],
            vec![content_text("B", 4), content_text("B", 5)],
        ]
    );
    // Whole document, last page alone, and overlapping ranges.
    let parts = split_ranges(&pdf, &[0..5, 4..5, 2..4, 2..4]).unwrap();
    assert_eq!(
        parts
            .iter()
            .map(|p| page_contents(p).len())
            .collect::<Vec<_>>(),
        [5, 1, 2, 2]
    );
    assert_eq!(parts[2], parts[3]);
    // No ranges: no outputs.
    assert_eq!(split_ranges(&pdf, &[]).unwrap().len(), 0);
}

#[test]
#[allow(clippy::reversed_empty_ranges)]
fn split_ranges_rejects_bad_ranges() {
    let pdf = flat_pdf("B", "1.7", 5);
    for bad in [0..6, 5..6, 4..7, 2..2, 5..5, 3..1, 0..u32::MAX] {
        assert!(
            is_invalid(&split_ranges(&pdf, std::slice::from_ref(&bad))),
            "{bad:?}"
        );
        // A bad range anywhere fails the whole call.
        assert!(is_invalid(&split_ranges(&pdf, &[0..1, bad])));
    }
}

#[test]
fn page_extractor_can_be_reused() {
    let rich = rich_pdf("E", "1.7", false);
    let extractor = PageExtractor::new(&rich.bytes).unwrap();
    assert_eq!(extractor.page_count(), 3);
    let first = extractor.extract(&[1, 0]).unwrap();
    let range = extractor.extract_range(0..2).unwrap();
    let again = extractor.extract(&[1, 0]).unwrap();
    assert_eq!(first, again);
    assert_eq!(
        page_contents(&first),
        vec![rich.page_texts[1].clone(), rich.page_texts[0].clone()]
    );
    assert_eq!(
        page_contents(&range),
        vec![rich.page_texts[0].clone(), rich.page_texts[1].clone()]
    );
    assert!(is_invalid(&extractor.extract(&[3])));
    assert!(is_invalid(&extractor.extract_range(1..1)));
    // A huge range is refused before any index list is built.
    assert!(is_invalid(&extractor.extract_range(0..u32::MAX)));
    // A failure does not spoil later extractions.
    assert_eq!(extractor.extract(&[1, 0]).unwrap(), first);
    assert_eq!(extract_pages(&rich.bytes, &[1, 0]).unwrap(), first);
}

#[test]
fn extracted_version_is_at_least_1_5() {
    for (version, expected) in [
        ("1.3", "1.5"),
        ("1.5", "1.5"),
        ("1.7", "1.7"),
        ("2.0", "2.0"),
    ] {
        let pdf = flat_pdf("V", version, 2);
        assert_eq!(load(&extract_pages(&pdf, &[1]).unwrap()).version, expected);
    }
}

#[test]
fn input_rejections_propagate() {
    let mut locked = flat_document("1.7", &[PageSpec::new("x", [0, 0, 1, 1], None)]);
    encrypt_with_unknown_password(&mut locked);
    let locked = locked.save();
    assert!(matches!(
        PageExtractor::new(&locked),
        Err(MergeError::Unsupported(_))
    ));
    assert!(matches!(
        extract_pages(&locked, &[0]),
        Err(MergeError::Unsupported(_))
    ));
    assert!(matches!(
        split_ranges(&locked, &[0..1, 0..1]),
        Err(MergeError::Unsupported(_))
    ));
    assert!(is_invalid(&PageExtractor::new(b"garbage")));
    assert!(is_invalid(&split_ranges(b"", &[])));
}
