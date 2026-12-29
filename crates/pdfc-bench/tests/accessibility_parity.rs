//! The accessibility benchmark compares equal work: both reports hold the
//! same pages, structure and text, and both pass the PDF/UA-1 check.
#![allow(clippy::expect_used)]

use pdfc_bench::tagged::{element_count, font_bytes, krilla_report, pdfc_report};
use pdfc_build::UaPart;
use pdfc_core::Document;
use pdfc_ua::{Standard, StructureTree, check};

/// The structure types in document order.
fn structure(tree: &StructureTree<'_>) -> Vec<String> {
    tree.elements()
        .iter()
        .map(|element| format!("{:?}", element.kind()))
        .collect()
}

fn words(document: &Document<'_>) -> Vec<String> {
    let mut words = Vec::new();
    for page in document.get_pages().into_keys() {
        let text = pdfc_text::extract_text(document, page).expect("text");
        words.extend(text.split_whitespace().map(str::to_owned));
    }
    words.sort_unstable();
    words
}

#[test]
fn both_reports_hold_the_same_document() {
    let Some(font) = font_bytes() else {
        return; // The benchmark is skipped too.
    };
    for pages in [1, 3] {
        let ours = pdfc_report(&font, pages, Some(UaPart::Ua1));
        let theirs = krilla_report(&font, pages);
        let ours = Document::load(&ours).expect("load");
        let theirs = Document::load(&theirs).expect("load");
        assert_eq!(ours.get_pages().len(), pages);
        assert_eq!(theirs.get_pages().len(), pages);
        for document in [&ours, &theirs] {
            let report = check(document, Standard::Ua1);
            assert!(report.passed(), "{:?}", report.findings);
        }
        let ours_tree = StructureTree::read(&ours).expect("tree");
        let theirs_tree = StructureTree::read(&theirs).expect("tree");
        assert_eq!(ours_tree.elements().len(), element_count(pages));
        assert_eq!(structure(&ours_tree), structure(&theirs_tree));
        assert_eq!(words(&ours), words(&theirs));
    }
}
