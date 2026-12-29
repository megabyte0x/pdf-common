//! Reading structure trees, and what happens with damaged ones.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod cases;

use pdfc_build::UaPart;
use pdfc_core::{Dictionary, Document, Object, ObjectId};
use pdfc_ops::structure::STRUCTURE_DEPTH_MAX;
use pdfc_ua::{Kid, Kind, Rule, Standard, StructureTree, TABLE_COLUMNS_MAX, TreeError, check};

fn load(part: UaPart) -> Document<'static> {
    Document::load(&cases::sound(part)).unwrap().into_owned()
}

fn root(document: &Document<'_>) -> ObjectId {
    let catalog = document.catalog().unwrap();
    catalog
        .get(b"StructTreeRoot")
        .unwrap()
        .as_reference()
        .unwrap()
}

fn element(parent: ObjectId, kind: &str) -> Dictionary<'static> {
    Dictionary::from_iter([("S", Object::name(kind)), ("P", Object::Reference(parent))])
}

/// A document whose elements form one chain of `depth`.
fn chain(depth: usize) -> Document<'static> {
    let mut document = load(UaPart::Ua1);
    let root = root(&document);
    let mut parent = root;
    for _ in 0..depth {
        let id = document.add_object(element(parent, "Div"));
        document
            .get_dictionary_mut(parent)
            .unwrap()
            .set("K", Object::Reference(id));
        parent = id;
    }
    document
}

#[test]
fn elements_come_in_reading_order() {
    let document = load(UaPart::Ua2);
    let tree = StructureTree::read(&document).unwrap();
    let kinds: Vec<_> = tree
        .elements()
        .iter()
        .filter_map(pdfc_ua::Element::kind)
        .collect();
    assert_eq!(
        kinds[..6],
        [
            Kind::Document,
            Kind::Heading,
            Kind::Heading,
            Kind::P,
            Kind::Link,
            Kind::Lbl
        ]
    );
    assert_eq!(kinds.len(), tree.elements().len());
    assert_eq!(tree.top(), [Kid::Element(0)]);
    let heading = &tree.elements()[2];
    assert_eq!(heading.heading_level(), Some(2));
    assert_eq!(heading.name, b"H2");
    assert_eq!(heading.parent, Some(0));
    let page = document.page_ids()[0];
    assert!(matches!(
        tree.kids(heading),
        [Kid::Content { mcid: 1, page: Some(on), stream: None }] if *on == page
    ));
    let link = &tree.elements()[4];
    assert!(matches!(
        tree.kids(link),
        [Kid::Content { .. }, Kid::Object { .. }]
    ));
    assert_eq!(tree.find(link.id.unwrap()).unwrap().id, link.id);
    let list = tree
        .elements()
        .iter()
        .find(|element| element.kind() == Some(Kind::L))
        .unwrap();
    let style = tree.attribute(list, b"List", b"ListNumbering").unwrap();
    assert_eq!(style.as_name().unwrap(), b"Disc");
    assert!(tree.attribute(list, b"Layout", b"ListNumbering").is_none());
}

#[test]
fn depth_is_limited() {
    let document = chain(STRUCTURE_DEPTH_MAX);
    let tree = StructureTree::read(&document).unwrap();
    assert_eq!(tree.elements().len(), STRUCTURE_DEPTH_MAX);
    let document = chain(STRUCTURE_DEPTH_MAX + 1);
    assert_eq!(
        StructureTree::read(&document).unwrap_err(),
        TreeError::Limit("structure element depth")
    );
    let report = check(&document, Standard::Ua1);
    assert!(!report.passed());
    assert!(report.skipped[0].reason.contains("structure element depth"));
}

#[test]
fn an_element_in_two_places_is_refused() {
    let mut document = load(UaPart::Ua1);
    let root = root(&document);
    let top = document.get_dictionary(root).unwrap().get(b"K").unwrap();
    let top = top.as_array().unwrap()[0].as_reference().unwrap();
    let kids = document.get_dictionary_mut(top).unwrap();
    let kids = kids.get_mut(b"K").unwrap().as_array_mut().unwrap();
    // A loop: the element holds itself.
    kids.push(Object::Reference(top));
    assert_eq!(
        StructureTree::read(&document).unwrap_err(),
        TreeError::NotATree
    );
    assert!(!check(&document, Standard::Ua1).passed());
}

#[test]
fn a_table_too_wide_is_skipped_not_judged() {
    for (extra, skipped) in [(0, false), (1, true)] {
        let mut document = load(UaPart::Ua1);
        let table = document.add_object(element(root(&document), "Table"));
        let row = document.add_object(element(table, "TR"));
        let mut cell = element(row, "TD");
        cell.set(
            "A",
            Dictionary::from_iter([
                ("O", Object::name("Table")),
                ("ColSpan", Object::Integer(TABLE_COLUMNS_MAX as i64 + extra)),
            ]),
        );
        let cell = document.add_object(cell);
        for (parent, kid) in [(root(&document), table), (table, row), (row, cell)] {
            document
                .get_dictionary_mut(parent)
                .unwrap()
                .set("K", Object::Reference(kid));
        }
        let report = check(&document, Standard::Ua1);
        let found = report
            .skipped
            .iter()
            .any(|skip| skip.reason.contains("more columns"));
        assert_eq!(found, skipped);
    }
}

#[test]
fn encrypted_documents_are_not_judged() {
    let plain = load(UaPart::Ua1);
    let mut settings = pdfc_core::EncryptionSettings::aes256(b"user", b"owner");
    settings.permissions = pdfc_core::Permissions::NONE;
    // AES-128 can still keep assistive technology out.
    settings.algorithm = pdfc_core::EncryptionAlgorithm::Aes128;
    let bytes = plain.save_encrypted(&settings).unwrap();
    let mut document = Document::load(&bytes).unwrap();
    let report = check(&document, Standard::Ua1);
    assert_eq!(report.findings, []);
    assert!(!report.passed());
    document.decrypt(b"user").unwrap();
    let report = check(&document, Standard::Ua1);
    let rules: Vec<Rule> = report.findings.iter().map(|found| found.rule).collect();
    assert_eq!(rules, [Rule::AccessForbidden]);

    // AES-256 cannot: PDF 2.0 retires that restriction, and the writer
    // always allows extraction for accessibility.
    settings.algorithm = pdfc_core::EncryptionAlgorithm::Aes256;
    let bytes = plain.save_encrypted(&settings).unwrap();
    let mut document = Document::load(&bytes).unwrap();
    document.decrypt(b"user").unwrap();
    let report = check(&document, Standard::Ua1);
    assert_eq!(report.findings, []);
}

/// Bytes changed at random: checking must neither fail nor take long.
#[test]
fn damaged_documents_are_survived() {
    let mut random = cases::font::Rng(0x5EED);
    for part in [UaPart::Ua1, UaPart::Ua2] {
        // Without compression, changes reach the objects.
        let mut document = load(part);
        for object in document.objects.values_mut() {
            if let Object::Stream(stream) = object
                && let Ok(bytes) = pdfc_content::data(stream, 1 << 20)
            {
                let mut dict = stream.dict.clone();
                dict.remove(b"Filter");
                *stream = pdfc_core::Stream::new(dict, bytes);
            }
        }
        let sound = document.save();
        for round in 0..300 {
            let mut bytes = sound.clone();
            for _ in 0..=round % 8 {
                let at = random.below(bytes.len());
                bytes[at] = match random.below(3) {
                    0 => random.below(256) as u8,
                    1 => b"0123456789"[random.below(10)],
                    _ => bytes[random.below(sound.len())],
                };
            }
            if let Ok(document) = Document::load(&bytes) {
                for standard in [Standard::Ua1, Standard::Ua2] {
                    let _ = check(&document, standard);
                }
            }
        }
    }
}
