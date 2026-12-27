//! Hostile and damaged inputs to the editing operations: every call
//! returns `Ok` or an error, never panics, and successful output reloads.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::{Rng, flat_pdf, mutate, rich_pdf};
use pdfc_core::{Dictionary, Document, Object, Stream};
use pdfc_ops::doc::{open, save};
use pdfc_ops::geom::Rect;
use pdfc_ops::impose::{NupOptions, booklet, n_up};
use pdfc_ops::outline::{Bookmark, read_bookmarks, write_bookmarks};
use pdfc_ops::pages::{edit_bytes, select_range};
use pdfc_ops::redact::{RedactOptions, redact_page};
use pdfc_ops::stamp::{TextStamp, add_page_numbers, stamp_text};

fn reloads(result: pdfc_ops::OpsResult<Vec<u8>>) {
    if let Ok(bytes) = result {
        Document::load(&bytes).expect("successful output reloads");
    }
}

fn exercise(input: &[u8]) {
    reloads(edit_bytes(input, |doc| select_range(doc, "end-1,1,odd")));
    reloads(edit_bytes(input, |doc| {
        n_up(doc, &NupOptions::per_sheet(4))
    }));
    reloads(edit_bytes(input, |doc| booklet(doc, None)));
    reloads(edit_bytes(input, |doc| {
        add_page_numbers(doc, None, "{page}/{total} {label}")
    }));
    reloads(edit_bytes(input, |doc| {
        redact_page(
            doc,
            0,
            &[Rect::new(0.0, 0.0, 300.0, 800.0)],
            &RedactOptions::default(),
        )
        .map(|_| ())
    }));
    let _ = pdfc_ops::subset::split_single_pages(input);
    let _ = pdfc_ops::subset::split_by_bookmarks(input, 0);
    if let Ok(doc) = open(input) {
        let _ = read_bookmarks(&doc);
        let _ = pdfc_ops::labels::page_labels(&doc);
        let _ = pdfc_ops::attach::list_attachments(&doc);
        let _ = pdfc_ops::inventory::list_fonts(&doc);
        let _ = pdfc_ops::inventory::list_images(&doc);
        let _ = pdfc_ops::metadata::read_info(&doc);
    }
}

#[test]
fn excessive_outline_depth_leaves_document_unchanged() {
    let input = flat_pdf("outline", "1.7", 1);
    let mut doc = open(&input).unwrap();
    let mut root = Bookmark::new("leaf", 0);
    for _ in 0..pdfc_ops::outline::MAX_OUTLINE_DEPTH {
        let mut parent = Bookmark::new("parent", 0);
        parent.children.push(root);
        root = parent;
    }
    let before = doc.max_id;
    assert!(matches!(
        write_bookmarks(&mut doc, &[root]),
        Err(pdfc_ops::OpsError::Limit("outline depth"))
    ));
    assert_eq!(doc.max_id, before);
}

fn decorated_pdf() -> Vec<u8> {
    let input = flat_pdf("d", "1.7", 4);
    let mut doc = open(&input).unwrap();
    let mut first = Bookmark::new("one", 0);
    first.children.push(Bookmark::new("two", 2));
    write_bookmarks(&mut doc, &[first]).unwrap();
    pdfc_ops::labels::write_page_labels(&mut doc, &[pdfc_ops::labels::PageLabelRange::decimal(0)])
        .unwrap();
    pdfc_ops::attach::add_attachment(
        &mut doc,
        "a",
        b"x",
        &pdfc_ops::attach::AttachmentOptions::default(),
    )
    .unwrap();
    stamp_text(&mut doc, None, &TextStamp::new("stamp")).unwrap();
    save(&doc)
}

#[test]
fn mutated_documents_never_panic() {
    let mut rng = Rng::new(0xED17_0001);
    for good in [
        decorated_pdf(),
        rich_pdf("r", "1.7", false).bytes,
        rich_pdf("r", "1.7", true).bytes,
    ] {
        for _ in 0..150 {
            exercise(&mutate(&good, &mut rng));
        }
        for end in (0..good.len()).step_by(97) {
            exercise(&good[..end]);
        }
    }
}

/// A one-page document whose content and resources come from the caller.
fn page_with(
    content: &[u8],
    resources: Dictionary<'static>,
    extra: impl FnOnce(&mut Document<'static>),
) -> Vec<u8> {
    let mut doc = Document::with_version("1.7");
    let pages = doc.new_object_id();
    let contents = doc.add_object(Stream::new(Dictionary::new(), content.to_vec()));
    let page = doc.add_object(Dictionary::from_iter([
        ("Type", Object::name("Page")),
        ("Parent", Object::Reference(pages)),
        ("MediaBox", Rect::new(0.0, 0.0, 612.0, 792.0).to_object()),
        ("Contents", Object::Reference(contents)),
        ("Resources", Object::Dictionary(resources)),
    ]));
    doc.objects.insert(
        pages,
        Object::Dictionary(Dictionary::from_iter([
            ("Type", Object::name("Pages")),
            ("Kids", Object::Array(vec![Object::Reference(page)])),
            ("Count", Object::Integer(1)),
        ])),
    );
    let catalog = doc.add_object(Dictionary::from_iter([
        ("Type", Object::name("Catalog")),
        ("Pages", Object::Reference(pages)),
    ]));
    doc.trailer.set("Root", catalog);
    extra(&mut doc);
    doc.save()
}

fn redact_all(bytes: &[u8]) -> pdfc_ops::OpsResult<Vec<u8>> {
    edit_bytes(bytes, |doc| {
        redact_page(
            doc,
            0,
            &[Rect::new(0.0, 0.0, 612.0, 792.0)],
            &RedactOptions::default(),
        )
        .map(|_| ())
    })
}

#[test]
fn hostile_content_streams() {
    let deep_q = "q ".repeat(5000);
    let cases: Vec<Vec<u8>> = vec![
        deep_q.into_bytes(),
        b"Q Q Q ET BT ET ET Tj TJ ' \" Do".to_vec(),
        b"BT /F1 1e308 Tf 1e308 0 0 1e308 1e308 1e308 Tm (x) Tj ET".to_vec(),
        b"BT /F1 12 Tf 0 Tz 0 0 Td [(a) 1e300 (b)] TJ ET".to_vec(),
        b"BT /F1 0 Tf (abc) Tj 1 2 3 \" ET".to_vec(),
        b"1 0 0 1 0 0 cm BI /W 1 /H 1 /BPC 8 /CS /G ID \x00 EI".to_vec(),
        b"BT (unterminated".to_vec(),
        b"[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[".to_vec(),
    ];
    for content in cases {
        reloads(redact_all(&page_with(&content, Dictionary::new(), |_| {})));
    }
}

#[test]
fn self_referencing_form_is_bounded() {
    let bytes = page_with(b"/Fm Do", Dictionary::new(), |doc| {
        let form_id = doc.new_object_id();
        let resources = Dictionary::from_iter([(
            "XObject",
            Object::Dictionary(Dictionary::from_iter([("Fm", Object::Reference(form_id))])),
        )]);
        let form = Stream::new(
            Dictionary::from_iter([
                ("Subtype", Object::name("Form")),
                ("BBox", Rect::new(0.0, 0.0, 612.0, 792.0).to_object()),
                ("Resources", Object::Dictionary(resources.clone())),
            ]),
            b"BT (x) Tj ET /Fm Do".to_vec(),
        );
        doc.objects.insert(form_id, Object::Stream(form));
        let page = doc.page_ids()[0];
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("Resources", resources);
    });
    let result = redact_all(&bytes);
    assert!(
        matches!(result, Err(pdfc_ops::OpsError::Limit(_))),
        "{result:?}"
    );
}

#[test]
fn hostile_fonts_and_widths() {
    let font = Dictionary::from_iter([
        ("Type", Object::name("Font")),
        ("Subtype", Object::name("Type0")),
        ("Encoding", Object::name("Identity-H")),
        (
            "DescendantFonts",
            Object::Array(vec![Object::Dictionary(Dictionary::from_iter([(
                "W",
                Object::Array(vec![
                    Object::Integer(0),
                    Object::Integer(4_000_000_000),
                    Object::Real(f64::MAX),
                    Object::Integer(-5),
                    Object::Array(vec![Object::Null]),
                ]),
            )]))]),
        ),
    ]);
    let resources = Dictionary::from_iter([(
        "Font",
        Object::Dictionary(Dictionary::from_iter([("F1", Object::Dictionary(font))])),
    )]);
    let bytes = page_with(
        b"BT /F1 12 Tf 72 700 Td <0001000200> Tj ET",
        resources,
        |_| {},
    );
    reloads(redact_all(&bytes));
}

#[test]
fn outline_cycles_are_bounded() {
    let bytes = page_with(b"", Dictionary::new(), |doc| {
        let outlines = doc.new_object_id();
        let item = doc.new_object_id();
        doc.objects.insert(
            item,
            Object::Dictionary(Dictionary::from_iter([
                ("Title", Object::string_literal("loop")),
                ("Parent", Object::Reference(outlines)),
                ("Next", Object::Reference(item)),
                ("First", Object::Reference(item)),
            ])),
        );
        doc.objects.insert(
            outlines,
            Object::Dictionary(Dictionary::from_iter([("First", Object::Reference(item))])),
        );
        let root = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
        doc.get_dictionary_mut(root)
            .unwrap()
            .set("Outlines", Object::Reference(outlines));
    });
    let doc = open(&bytes).unwrap();
    let _ = read_bookmarks(&doc);
    let _ = pdfc_ops::subset::split_by_bookmarks(&bytes, 0);
}
