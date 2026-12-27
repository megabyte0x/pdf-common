//! Page tree traversal (ISO 32000-1 §7.7.3): order, nesting, inherited
//! attributes, and protection against cycles and runaway depth.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::PdfBuilder;
use pdfc_core::{Dictionary, Document, MAX_PAGE_TREE_DEPTH, Object, ObjectId};

/// Looks `key` up on a page, walking `/Parent` for inheritable attributes
/// (ISO 32000-1 §7.7.3.4), the way a consumer of `get_pages` does it.
fn inherited<'a, 'd>(doc: &'a Document<'d>, page: ObjectId, key: &[u8]) -> Option<&'a Object<'d>> {
    let mut current = doc.get_dictionary(page).ok()?;
    for _ in 0..64 {
        if let Ok(value) = current.get(key) {
            return Some(doc.dereference(value));
        }
        let parent = current.get(b"Parent").ok()?.as_reference().ok()?;
        current = doc.get_dictionary(parent).ok()?;
    }
    None
}

/// Root (2) -> [page 3, node 4 -> [page 5, node 6 -> [page 7], page 8],
/// page 9]; attributes inherited at several levels.
fn nested_tree() -> Vec<u8> {
    let mut b = PdfBuilder::new("1.4");
    b.object(1, 0, b"<</Type /Catalog /Pages 2 0 R>>");
    b.object(
        2,
        0,
        b"<</Type /Pages /Kids [3 0 R 4 0 R 9 0 R] /Count 6 /MediaBox [0 0 612 792] \
          /Resources <</Font <</F1 10 0 R>>>> /Rotate 0>>",
    );
    b.object(3, 0, b"<</Type /Page /Parent 2 0 R>>");
    b.object(
        4,
        0,
        b"<</Type /Pages /Parent 2 0 R /Kids [5 0 R 6 0 R 8 0 R] /Count 4 /Rotate 90>>",
    );
    b.object(
        5,
        0,
        b"<</Type /Page /Parent 4 0 R /MediaBox [0 0 100 100]>>",
    );
    b.object(
        6,
        0,
        b"<</Type /Pages /Parent 4 0 R /Kids [7 0 R] /Count 1 /CropBox [10 10 50 50]>>",
    );
    b.object(7, 0, b"<</Type /Page /Parent 6 0 R /Rotate 180>>");
    b.object(8, 0, b"<</Type /Page /Parent 4 0 R>>");
    b.object(9, 0, b"<</Type /Page /Parent 2 0 R>>");
    b.object(10, 0, b"<</Type /Font /Subtype /Type1 /BaseFont /Courier>>");
    let xref = b.xref_table("/Size 11 /Root 1 0 R");
    b.finish(xref)
}

#[test]
fn pages_in_depth_first_order() {
    let binding = nested_tree();
    let doc = Document::load(&binding).unwrap();
    let pages = doc.get_pages();
    let expected: Vec<(u32, ObjectId)> = vec![
        (1, (3, 0)),
        (2, (5, 0)),
        (3, (7, 0)),
        (4, (8, 0)),
        (5, (9, 0)),
    ];
    assert_eq!(pages.into_iter().collect::<Vec<_>>(), expected);
    assert_eq!(
        doc.page_ids(),
        expected.iter().map(|(_, id)| *id).collect::<Vec<_>>()
    );
}

#[test]
fn inherited_attributes_resolve_through_parents() {
    let binding = nested_tree();
    let doc = Document::load(&binding).unwrap();
    let rotate = |page| inherited(&doc, page, b"Rotate").unwrap().as_i64().unwrap();
    let media_width = |page| {
        inherited(&doc, page, b"MediaBox")
            .unwrap()
            .as_array()
            .unwrap()[2]
            .as_i64()
            .unwrap()
    };
    assert_eq!(rotate((3, 0)), 0);
    assert_eq!(rotate((5, 0)), 90);
    assert_eq!(rotate((7, 0)), 180);
    assert_eq!(rotate((8, 0)), 90);
    assert_eq!(rotate((9, 0)), 0);
    assert_eq!(media_width((5, 0)), 100);
    assert_eq!(media_width((7, 0)), 612);
    assert!(inherited(&doc, (7, 0), b"CropBox").is_some());
    assert!(inherited(&doc, (8, 0), b"CropBox").is_none());
    let resources = inherited(&doc, (7, 0), b"Resources")
        .unwrap()
        .as_dict()
        .unwrap();
    let font = resources.get(b"Font").unwrap().as_dict().unwrap();
    let f1 = doc.dereference(font.get(b"F1").unwrap()).as_dict().unwrap();
    assert!(f1.has_type(b"Font"));
}

#[test]
fn nodes_without_type_are_classified_by_kids() {
    let mut b = PdfBuilder::new("1.4");
    b.object(1, 0, b"<</Type /Catalog /Pages 2 0 R>>");
    b.object(2, 0, b"<</Kids [3 0 R 4 0 R]>>");
    b.object(3, 0, b"<</Kids 5 0 R>>"); // Kids given indirectly
    b.object(4, 0, b"<</Contents 6 0 R>>"); // a page without /Type
    b.object(5, 0, b"[7 0 R]");
    b.object(6, 0, b"<</Length 0>>stream\n\nendstream");
    b.object(7, 0, b"<</Type /Page>>");
    let xref = b.xref_table("/Size 8 /Root 1 0 R");
    let binding = b.finish(xref);
    let doc = Document::load(&binding).unwrap();
    assert_eq!(doc.page_ids(), vec![(7, 0), (4, 0)]);
}

#[test]
fn page_tree_cycles_terminate() {
    let mut b = PdfBuilder::new("1.4");
    b.object(1, 0, b"<</Type /Catalog /Pages 2 0 R>>");
    // 2 -> [3, 4, 2(self)], 4 -> [5, 2(back to root), 4(self)], 3 twice.
    b.object(
        2,
        0,
        b"<</Type /Pages /Kids [3 0 R 4 0 R 2 0 R 3 0 R] /Count 2>>",
    );
    b.object(3, 0, b"<</Type /Page /Parent 2 0 R>>");
    b.object(4, 0, b"<</Type /Pages /Kids [5 0 R 2 0 R 4 0 R] /Count 1>>");
    b.object(5, 0, b"<</Type /Page /Parent 4 0 R>>");
    let xref = b.xref_table("/Size 6 /Root 1 0 R");
    let binding = b.finish(xref);
    let doc = Document::load(&binding).unwrap();
    // Every node is visited at most once.
    assert_eq!(doc.page_ids(), vec![(3, 0), (5, 0)]);
}

#[test]
fn dangling_and_non_reference_kids_are_skipped() {
    let mut b = PdfBuilder::new("1.4");
    b.object(1, 0, b"<</Type /Catalog /Pages 2 0 R>>");
    b.object(
        2,
        0,
        b"<</Type /Pages /Kids [3 0 R 99 0 R 42 (x) <<>> 4 0 R 5 0 R] /Count 2>>",
    );
    b.object(3, 0, b"<</Type /Page>>");
    b.object(4, 0, b"(not a dictionary)");
    b.object(5, 0, b"<</Type /Page>>");
    let xref = b.xref_table("/Size 6 /Root 1 0 R");
    let binding = b.finish(xref);
    let doc = Document::load(&binding).unwrap();
    assert_eq!(doc.page_ids(), vec![(3, 0), (5, 0)]);
}

#[test]
fn missing_or_broken_root_gives_no_pages() {
    let mut b = PdfBuilder::new("1.4");
    b.object(1, 0, b"<</Type /Catalog /Pages 5 0 R>>");
    let xref = b.xref_table("/Size 2 /Root 1 0 R");
    assert!(
        Document::load(&b.finish(xref))
            .unwrap()
            .get_pages()
            .is_empty()
    );
    let mut b = PdfBuilder::new("1.4");
    b.object(1, 0, b"<</Type /Catalog /Pages (x)>>");
    let xref = b.xref_table("/Size 2 /Root 1 0 R");
    assert!(
        Document::load(&b.finish(xref))
            .unwrap()
            .get_pages()
            .is_empty()
    );
    assert!(Document::new().get_pages().is_empty());
}

/// A chain of `depth` nested `/Pages` nodes with one page at the bottom.
fn deep_tree(depth: u32) -> Document<'static> {
    let mut doc = Document::new();
    let first = doc.new_object_id();
    let mut current = first;
    for _ in 0..depth {
        let child = doc.new_object_id();
        doc.objects.insert(
            current,
            Object::Dictionary(Dictionary::from_iter([
                ("Type", Object::name("Pages")),
                ("Kids", Object::Array(vec![Object::Reference(child)])),
            ])),
        );
        current = child;
    }
    doc.objects.insert(
        current,
        Object::Dictionary(Dictionary::from_iter([("Type", Object::name("Page"))])),
    );
    let catalog = doc.add_object(Dictionary::from_iter([
        ("Type", Object::name("Catalog")),
        ("Pages", Object::Reference(first)),
    ]));
    doc.trailer.set("Root", catalog);
    doc
}

#[test]
fn depth_limit() {
    assert_eq!(MAX_PAGE_TREE_DEPTH, 1024);
    // At the limit the page is still found...
    assert_eq!(deep_tree(MAX_PAGE_TREE_DEPTH as u32).get_pages().len(), 1);
    // ...beyond it the branch is skipped, without recursion.
    assert!(
        deep_tree(MAX_PAGE_TREE_DEPTH as u32 + 1)
            .get_pages()
            .is_empty()
    );
    assert!(deep_tree(50_000).get_pages().is_empty());
}

#[test]
fn many_pages_round_trip_in_order() {
    let doc = common::sample_document(300);
    let ids = doc.page_ids();
    assert_eq!(ids.len(), 300);
    let binding = doc.save_modern();
    let reloaded = Document::load(&binding).unwrap();
    assert_eq!(reloaded.page_ids(), ids);
    let pages = reloaded.get_pages();
    assert_eq!(
        pages.keys().copied().collect::<Vec<_>>(),
        (1..=300).collect::<Vec<_>>()
    );
}
