//! Limits of the checks, at the limit and one past it.
#![allow(clippy::unwrap_used)]

mod cases;

use pdfc_build::UaPart;
use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream};
use pdfc_ua::{INNER_STREAMS_MAX, RICH_TEXT_BYTES_MAX, Rule, Standard, check};

fn stream(document: &mut Document<'static>, dict: Dictionary<'static>, bytes: Vec<u8>) -> ObjectId {
    document.add_object(Object::Stream(Stream::new(dict, bytes)))
}

/// A document whose pages paint `count` tiling patterns.
fn patterns(count: usize) -> Document<'static> {
    let mut document = Document::with_version("1.7");
    let pages = document.new_object_id();
    let mut kids = Vec::new();
    let mut left = count;
    while left > 0 {
        // Readers look at no more resources of one kind on a page.
        let here = left.min(1_024);
        left -= here;
        let mut content = b"/Pattern cs ".to_vec();
        let mut resources = Dictionary::new();
        for index in 0..here {
            content.extend(format!("/P{index} scn ").bytes());
            let entries = [("PatternType", Object::Integer(1))];
            let id = stream(
                &mut document,
                Dictionary::from_iter(entries),
                b"0 0 1 1 re f".to_vec(),
            );
            resources.set(format!("P{index}").as_str(), id);
        }
        let content = stream(&mut document, Dictionary::new(), content);
        kids.push(Object::Reference(document.add_object(
            Dictionary::from_iter([
                ("Type", Object::name("Page")),
                ("Parent", pages.into()),
                (
                    "MediaBox",
                    Object::Array([0, 0, 9, 9].map(Object::Integer).to_vec()),
                ),
                ("Contents", content.into()),
                (
                    "Resources",
                    Dictionary::from_iter([("Pattern", resources)]).into(),
                ),
            ]),
        )));
    }
    let tree = Dictionary::from_iter([
        ("Type", Object::name("Pages")),
        ("Count", Object::Integer(kids.len() as i64)),
        ("Kids", Object::Array(kids)),
    ]);
    document.objects.insert(pages, tree.into());
    let catalog = document.add_object(Dictionary::from_iter([
        ("Type", Object::name("Catalog")),
        ("Pages", pages.into()),
    ]));
    document.trailer.set("Root", catalog);
    document
}

#[test]
fn patterns_are_limited() {
    let skipped = |count| {
        let report = check(&patterns(count), Standard::Ua1);
        report
            .skipped
            .iter()
            .any(|skipped| skipped.reason.contains("patterns"))
    };
    assert!(!skipped(INNER_STREAMS_MAX));
    assert!(skipped(INNER_STREAMS_MAX + 1));
}

#[test]
fn rich_text_is_limited() {
    let report = |len: usize| {
        let bytes = cases::sound(UaPart::Ua2);
        let mut document = Document::load(&bytes).unwrap().into_owned();
        let mut rich = b"<body><p>abc</p></body>".to_vec();
        rich.resize(len, b' ');
        let rich = stream(&mut document, Dictionary::new(), rich);
        let note = document.add_object(Dictionary::from_iter([
            ("Subtype", Object::name("Text")),
            ("Contents", Object::string_literal("abc")),
            ("RC", rich.into()),
        ]));
        let page = document.page_ids()[1];
        let page = document.get_dictionary_mut(page).unwrap();
        page.set("Annots", Object::Array(vec![note.into()]));
        check(&document, Standard::Ua2)
    };
    let full = report(RICH_TEXT_BYTES_MAX);
    assert!(full.skipped.is_empty(), "{:?}", full.skipped);
    assert!(full.finding(Rule::RichContentsDiffer).is_none());
    let beyond = report(RICH_TEXT_BYTES_MAX + 1);
    assert_eq!(beyond.skipped.len(), 1, "{:?}", beyond.skipped);
}
