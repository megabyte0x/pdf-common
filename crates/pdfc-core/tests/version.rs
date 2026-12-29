//! The document version (header or catalog, whichever is later) and the
//! trailer `/ID` that PDF 2.0 requires.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use pdfc_core::{Dictionary, Document, Object, Stream};

fn one_page(version: &str, catalog_version: Option<&str>) -> Document<'static> {
    let mut doc = Document::with_version(version);
    let pages = doc.new_object_id();
    let content = doc.add_object(Stream::new(Dictionary::new(), b"BT ET".to_vec()));
    let page = doc.add_object(Dictionary::from_iter([
        ("Type", Object::name("Page")),
        ("Parent", Object::Reference(pages)),
        ("Contents", Object::Reference(content)),
    ]));
    doc.objects.insert(
        pages,
        Object::Dictionary(Dictionary::from_iter([
            ("Type", Object::name("Pages")),
            ("Kids", Object::Array(vec![Object::Reference(page)])),
            ("Count", Object::Integer(1)),
        ])),
    );
    let mut catalog = Dictionary::from_iter([
        ("Type", Object::name("Catalog")),
        ("Pages", Object::Reference(pages)),
    ]);
    if let Some(version) = catalog_version {
        catalog.set("Version", Object::name(version));
    }
    let catalog = doc.add_object(catalog);
    doc.trailer.set("Root", catalog);
    doc
}

#[test]
fn effective_version_is_the_later_of_header_and_catalog() {
    let cases = [
        ("1.4", None, "1.4", false),
        ("1.4", Some("1.7"), "1.7", false),
        ("1.7", Some("1.4"), "1.7", false),
        ("1.4", Some("2.0"), "2.0", true),
        ("2.0", None, "2.0", true),
        ("2.0", Some("1.7"), "2.0", true),
        // Malformed catalog versions are ignored.
        ("1.6", Some("2"), "1.6", false),
        ("1.6", Some("10.0"), "1.6", false),
        ("1.6", Some("2.x"), "1.6", false),
    ];
    for (header, catalog, expected, is_20) in cases {
        let doc = one_page(header, catalog);
        assert_eq!(doc.effective_version(), expected, "{header} {catalog:?}");
        assert_eq!(doc.is_pdf20(), is_20, "{header} {catalog:?}");
        // The answer survives a save and a load. The compact layout needs
        // PDF 1.5 and raises an older header to it.
        let loaded = doc.save();
        assert_eq!(
            Document::load(&loaded).unwrap().effective_version(),
            expected
        );
        let compact = doc.save_modern();
        let compact = Document::load(&compact).unwrap();
        assert_eq!(compact.effective_version(), expected.max("1.5"));
    }
    // An indirect /Version is followed.
    let mut doc = one_page("1.3", None);
    let version = doc.add_object(Object::name("2.0"));
    let root = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
    doc.get_dictionary_mut(root)
        .unwrap()
        .set("Version", version);
    assert_eq!(doc.effective_version(), "2.0");
    // A document without a catalog has its header version.
    assert_eq!(Document::with_version("1.2").effective_version(), "1.2");
}

#[test]
fn set_version_writes_the_header_and_drops_the_catalog_entry() {
    let mut doc = one_page("1.4", Some("1.7"));
    doc.set_version("2.0").unwrap();
    assert_eq!(doc.version, "2.0");
    assert!(!doc.catalog().unwrap().has(b"Version"));
    assert!(doc.save().starts_with(b"%PDF-2.0\n"));
    for bad in ["", "2", "2.", "2.00", "20", "a.b", "1.10", " 2.0"] {
        assert!(doc.set_version(bad).is_err(), "{bad:?}");
    }
    assert_eq!(doc.version, "2.0");
}

fn file_id(bytes: &[u8]) -> Option<Vec<Vec<u8>>> {
    let doc = Document::load(bytes).unwrap();
    let id = doc.trailer.get(b"ID").ok()?.as_array().ok()?.clone();
    Some(
        id.iter()
            .map(|part| part.as_str().unwrap().to_vec())
            .collect(),
    )
}

#[test]
fn pdf20_output_always_has_a_file_identifier() {
    for (header, catalog) in [("2.0", None), ("1.4", Some("2.0"))] {
        let doc = one_page(header, catalog);
        for bytes in [doc.save(), doc.save_modern()] {
            let id = file_id(&bytes).expect("PDF 2.0 output has /ID");
            assert_eq!(id.len(), 2);
            assert_eq!(id[0].len(), 16);
            assert_eq!(id[0], id[1]);
        }
        // The same document gives the same identifier.
        assert_eq!(file_id(&doc.save()), file_id(&doc.save()));
    }
    // Different documents give different identifiers, also when nothing
    // but a packed dictionary differs.
    let plain = one_page("2.0", None);
    let mut changed = one_page("2.0", None);
    let root = changed
        .trailer
        .get(b"Root")
        .unwrap()
        .as_reference()
        .unwrap();
    changed
        .get_dictionary_mut(root)
        .unwrap()
        .set("Lang", Object::string_literal("en"));
    assert_ne!(file_id(&plain.save()), file_id(&changed.save()));
    assert_ne!(
        file_id(&plain.save_modern()),
        file_id(&changed.save_modern())
    );
}

#[test]
fn an_existing_identifier_is_kept_and_older_versions_get_none() {
    let mut doc = one_page("2.0", None);
    let id = |byte: u8| Object::String(vec![byte; 16], pdfc_core::StringFormat::Hexadecimal);
    doc.trailer.set("ID", Object::Array(vec![id(1), id(2)]));
    assert_eq!(file_id(&doc.save()), Some(vec![vec![1; 16], vec![2; 16]]));
    // Below 2.0 the identifier is optional and the output is as before.
    let old = one_page("1.7", None);
    assert_eq!(file_id(&old.save()), None);
    assert_eq!(file_id(&old.save_modern()), None);
}
