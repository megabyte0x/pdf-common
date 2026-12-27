//! Page annotation and link target extraction tests.
#![allow(clippy::unwrap_used)]
// The expected rectangles are exact values parsed from the fixture, so exact
// float comparison is intended.
#![allow(clippy::float_cmp)]
#[path = "../../pdfc-content/tests/common/mod.rs"]
mod common;

use common::{array, fixture};
use pdfc_core::{Dictionary, Document, Error, Object, ObjectId};
use pdfc_text::{
    ANNOTATION_STRING_BYTES_MAX, ANNOTATIONS_MAX, Destination, LinkTarget, QUAD_POINTS_MAX,
    annotations,
};

fn two_page_doc() -> (Document<'static>, ObjectId, ObjectId) {
    let (mut doc, page1, _) = fixture(b"");
    let pages_id = doc
        .get_dictionary(page1)
        .unwrap()
        .get(b"Parent")
        .unwrap()
        .as_reference()
        .unwrap();
    let page2 = doc.add_object(Dictionary::from_iter([
        ("Type", Object::name("Page")),
        ("Parent", pages_id.into()),
        ("MediaBox", array(&[0, 0, 612, 792])),
    ]));
    let pages = doc.get_dictionary_mut(pages_id).unwrap();
    pages.set("Kids", Object::Array(vec![page1.into(), page2.into()]));
    pages.set("Count", Object::from(2));
    (doc, page1, page2)
}

fn minimal_annot(subtype: &str) -> Object<'static> {
    Dictionary::from_iter([
        ("Subtype", Object::name(subtype)),
        ("Rect", array(&[0, 0, 10, 10])),
    ])
    .into()
}

#[test]
fn uri_link_and_rect_normalisation() {
    let (mut doc, page, _) = fixture(b"");
    let action = Dictionary::from_iter([
        ("S", Object::name("URI")),
        ("URI", Object::string_literal("https://example.com/a?b")),
    ]);
    let annot = Dictionary::from_iter([
        ("Subtype", Object::name("Link")),
        ("Rect", array(&[100, 700, 50, 650])),
        ("F", Object::from(4)),
        ("A", action.into()),
    ]);
    doc.get_dictionary_mut(page)
        .unwrap()
        .set("Annots", Object::Array(vec![annot.into()]));

    let list = annotations(&doc, 1).unwrap();
    assert_eq!(list.skipped, 0);
    assert_eq!(list.items.len(), 1);
    let item = &list.items[0];
    assert_eq!(item.subtype, "Link");
    assert_eq!(item.rect, [50., 650., 100., 700.]);
    assert_eq!(item.flags, 4);
    assert_eq!(
        item.link,
        Some(LinkTarget::Uri("https://example.com/a?b".into()))
    );
}

#[test]
fn destinations_named_and_unresolved() {
    let (mut doc, page1, page2) = two_page_doc();
    let explicit = Object::Array(vec![
        page2.into(),
        Object::name("XYZ"),
        0.into(),
        792.into(),
        Object::Null,
    ]);
    let named_key = Object::string_literal("sec2");
    let dests_tree = Dictionary::from_iter([(
        "Names",
        Object::Array(vec![named_key.clone(), explicit.clone()]),
    )]);
    let root = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
    doc.get_dictionary_mut(root).unwrap().set(
        "Names",
        Dictionary::from_iter([("Dests", Object::from(dests_tree))]),
    );

    let a_explicit = Dictionary::from_iter([
        ("Subtype", Object::name("Link")),
        ("Rect", array(&[10, 20, 30, 40])),
        ("Dest", explicit),
    ]);
    let a_named = Dictionary::from_iter([
        ("Subtype", Object::name("Link")),
        ("Rect", array(&[10, 20, 30, 40])),
        (
            "A",
            Dictionary::from_iter([("S", Object::name("GoTo")), ("D", named_key)]).into(),
        ),
    ]);
    let a_missing = Dictionary::from_iter([
        ("Subtype", Object::name("Link")),
        ("Rect", array(&[10, 20, 30, 40])),
        ("Dest", Object::string_literal("no-such-dest")),
    ]);
    doc.get_dictionary_mut(page1).unwrap().set(
        "Annots",
        Object::Array(vec![a_explicit.into(), a_named.into(), a_missing.into()]),
    );

    let list = annotations(&doc, 1).unwrap();
    assert_eq!(list.items.len(), 3);
    let expected = Destination {
        page: 2,
        view: "XYZ".into(),
        parameters: vec![Some(0.), Some(792.), None],
    };
    assert_eq!(
        list.items[0].link,
        Some(LinkTarget::Destination(expected.clone()))
    );
    assert_eq!(list.items[1].link, Some(LinkTarget::Destination(expected)));
    assert_eq!(list.items[2].link, Some(LinkTarget::Unresolved));
}

#[test]
fn named_remote_and_other_actions() {
    let (mut doc, page, _) = fixture(b"");
    let a_named = Dictionary::from_iter([
        ("Subtype", Object::name("Link")),
        ("Rect", array(&[0, 0, 10, 10])),
        (
            "A",
            Dictionary::from_iter([
                ("S", Object::name("Named")),
                ("N", Object::name("NextPage")),
            ])
            .into(),
        ),
    ]);
    let a_other = Dictionary::from_iter([
        ("Subtype", Object::name("Link")),
        ("Rect", array(&[0, 0, 10, 10])),
        (
            "A",
            Dictionary::from_iter([("S", Object::name("Launch"))]).into(),
        ),
    ]);
    let a_gotor_str = Dictionary::from_iter([
        ("Subtype", Object::name("Link")),
        ("Rect", array(&[0, 0, 10, 10])),
        (
            "A",
            Dictionary::from_iter([
                ("S", Object::name("GoToR")),
                ("F", Object::string_literal("other.pdf")),
            ])
            .into(),
        ),
    ]);
    let a_gotor_dict = Dictionary::from_iter([
        ("Subtype", Object::name("Link")),
        ("Rect", array(&[0, 0, 10, 10])),
        (
            "A",
            Dictionary::from_iter([
                ("S", Object::name("GoToR")),
                (
                    "F",
                    Dictionary::from_iter([("UF", Object::string_literal("spec.pdf"))]).into(),
                ),
            ])
            .into(),
        ),
    ]);
    doc.get_dictionary_mut(page).unwrap().set(
        "Annots",
        Object::Array(vec![
            a_named.into(),
            a_other.into(),
            a_gotor_str.into(),
            a_gotor_dict.into(),
        ]),
    );

    let list = annotations(&doc, 1).unwrap();
    assert_eq!(
        list.items[0].link,
        Some(LinkTarget::Named("NextPage".into()))
    );
    assert_eq!(list.items[1].link, Some(LinkTarget::Other("Launch".into())));
    assert_eq!(
        list.items[2].link,
        Some(LinkTarget::Remote("other.pdf".into()))
    );
    assert_eq!(
        list.items[3].link,
        Some(LinkTarget::Remote("spec.pdf".into()))
    );
}

#[test]
fn redact_quad_points_overlay_ic_and_utf16_contents() {
    let (mut doc, page, _) = fixture(b"");
    let redact = Dictionary::from_iter([
        ("Subtype", Object::name("Redact")),
        ("Rect", array(&[10, 20, 110, 40])),
        (
            "QuadPoints",
            array(&[
                10, 40, 110, 40, 10, 20, 110, 20, 10, 60, 110, 60, 10, 40, 110, 40,
            ]),
        ),
        ("OverlayText", Object::string_literal("REDACTED")),
        ("IC", array(&[0, 0, 0])),
        (
            "Contents",
            Object::string_literal([0xFE, 0xFF, 0x00, b'H', 0x00, b'i']),
        ),
        ("NM", Object::string_literal("redact-1")),
    ]);
    doc.get_dictionary_mut(page)
        .unwrap()
        .set("Annots", Object::Array(vec![redact.into()]));

    let list = annotations(&doc, 1).unwrap();
    assert_eq!(list.items.len(), 1);
    let item = &list.items[0];
    assert_eq!(item.subtype, "Redact");
    assert_eq!(item.quad_points.len(), 2);
    assert_eq!(
        item.quad_points[0],
        [10., 40., 110., 40., 10., 20., 110., 20.]
    );
    assert_eq!(item.overlay_text.as_deref(), Some("REDACTED"));
    assert_eq!(item.interior_color, vec![0., 0., 0.]);
    assert_eq!(item.contents.as_deref(), Some("Hi"));
    assert_eq!(item.name.as_deref(), Some("redact-1"));
}

#[test]
fn skips_malformed_entries_and_empty_annots() {
    let (doc_empty, _, _) = fixture(b"");
    let empty = annotations(&doc_empty, 1).unwrap();
    assert_eq!(empty.items, []);
    assert_eq!(empty.skipped, 0);

    let (mut doc, page, _) = fixture(b"");
    let no_subtype = Dictionary::from_iter([("Rect", array(&[0, 0, 10, 10]))]);
    let bad_rect = Dictionary::from_iter([
        ("Subtype", Object::name("Text")),
        ("Rect", array(&[0, 0, 10])),
    ]);
    doc.get_dictionary_mut(page).unwrap().set(
        "Annots",
        Object::Array(vec![
            Object::from(42),
            minimal_annot("Text"),
            no_subtype.into(),
            bad_rect.into(),
            minimal_annot("Highlight"),
        ]),
    );

    let list = annotations(&doc, 1).unwrap();
    assert_eq!(list.skipped, 3);
    assert_eq!(list.items.len(), 2);
    assert_eq!(list.items[0].subtype, "Text");
    assert_eq!(list.items[1].subtype, "Highlight");
}

#[test]
fn annotation_limits() {
    // Exact ANNOTATIONS_MAX passes; ANNOTATIONS_MAX + 1 returns Limit.
    for count in [ANNOTATIONS_MAX, ANNOTATIONS_MAX + 1] {
        let (mut doc, page, _) = fixture(b"");
        let list: Vec<Object<'static>> = (0..count).map(|_| minimal_annot("Text")).collect();
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("Annots", Object::Array(list));
        let res = annotations(&doc, 1);
        if count == ANNOTATIONS_MAX {
            assert_eq!(res.unwrap().items.len(), ANNOTATIONS_MAX);
        } else {
            assert!(matches!(res, Err(Error::Limit("annotations"))));
        }
    }

    // Exact ANNOTATION_STRING_BYTES_MAX passes; +1 returns Limit.
    for len in [ANNOTATION_STRING_BYTES_MAX, ANNOTATION_STRING_BYTES_MAX + 1] {
        let (mut doc, page, _) = fixture(b"");
        let annot = Dictionary::from_iter([
            ("Subtype", Object::name("Text")),
            ("Rect", array(&[0, 0, 10, 10])),
            ("Contents", Object::string_literal(vec![b'a'; len])),
        ]);
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("Annots", Object::Array(vec![annot.into()]));
        let res = annotations(&doc, 1);
        if len == ANNOTATION_STRING_BYTES_MAX {
            assert_eq!(
                res.unwrap().items[0].contents.as_deref().map(str::len),
                Some(len)
            );
        } else {
            assert!(matches!(res, Err(Error::Limit("annotation string"))));
        }
    }

    // Exact QUAD_POINTS_MAX passes; +8 returns Limit.
    for count in [QUAD_POINTS_MAX, QUAD_POINTS_MAX + 8] {
        let (mut doc, page, _) = fixture(b"");
        let qp = Object::Array(vec![Object::from(1); count]);
        let annot = Dictionary::from_iter([
            ("Subtype", Object::name("Highlight")),
            ("Rect", array(&[0, 0, 10, 10])),
            ("QuadPoints", qp),
        ]);
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("Annots", Object::Array(vec![annot.into()]));
        let res = annotations(&doc, 1);
        if count == QUAD_POINTS_MAX {
            assert_eq!(res.unwrap().items[0].quad_points.len(), QUAD_POINTS_MAX / 8);
        } else {
            assert!(matches!(res, Err(Error::Limit("quad points"))));
        }
    }
}
