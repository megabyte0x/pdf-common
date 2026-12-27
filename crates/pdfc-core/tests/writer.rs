//! `save()` (classic table) and `save_modern()` (object streams plus a
//! cross-reference stream) round trips.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::{Rng, assert_objects_preserved, decoded_streams, minimal_pdf, sample_document};
use pdfc_core::{Dictionary, Document, Object, Stream, StringFormat, XrefEntry, XrefType};

fn round_trip(doc: &Document<'_>, modern: bool) -> Document<'static> {
    let bytes = if modern {
        doc.save_modern()
    } else {
        doc.save()
    };
    let loaded = Document::load(&bytes).unwrap();
    assert!(loaded.xref_recovery.is_none(), "modern {modern}");
    assert_eq!(loaded.xref_section_count, 1);
    loaded.into_owned()
}

#[test]
fn save_round_trip_preserves_objects_and_content() {
    let doc = sample_document(5);
    for modern in [false, true] {
        let loaded = round_trip(&doc, modern);
        assert_objects_preserved(&doc, &loaded);
        assert_eq!(decoded_streams(&loaded), decoded_streams(&doc));
        assert_eq!(loaded.page_ids(), doc.page_ids());
        assert_eq!(
            loaded.trailer.get(b"Root").unwrap(),
            doc.trailer.get(b"Root").unwrap()
        );
        assert_eq!(
            loaded.trailer.get(b"Info").unwrap(),
            doc.trailer.get(b"Info").unwrap()
        );
    }
}

#[test]
fn classic_layout() {
    let doc = sample_document(3);
    let bytes = doc.save();
    assert!(bytes.starts_with(b"%PDF-1.4\n%"));
    assert!(bytes.ends_with(b"%%EOF\n"));
    let loaded = Document::load(&bytes).unwrap();
    assert_eq!(loaded.reference_table.kind, XrefType::Table);
    assert_eq!(loaded.objects.len(), doc.objects.len());
    assert_eq!(loaded.version, "1.4");
    assert!(
        loaded
            .reference_table
            .entries
            .values()
            .all(|e| !matches!(e, XrefEntry::Compressed { .. }))
    );
}

#[test]
fn modern_layout_packs_objects_and_raises_version() {
    let doc = sample_document(3);
    let bytes = doc.save_modern();
    assert!(bytes.starts_with(b"%PDF-1.5\n"));
    assert!(bytes.len() < doc.save().len());
    let loaded = Document::load(&bytes).unwrap();
    assert_eq!(loaded.reference_table.kind, XrefType::Stream);
    let compressed = loaded
        .reference_table
        .entries
        .values()
        .filter(|e| matches!(e, XrefEntry::Compressed { .. }))
        .count();
    let non_streams = doc
        .objects
        .values()
        .filter(|o| !matches!(o, Object::Stream(_)))
        .count();
    assert_eq!(compressed, non_streams);
    // A 2.0 document keeps its version.
    let mut newer = doc.clone();
    newer.version = "2.0".into();
    assert!(newer.save_modern().starts_with(b"%PDF-2.0\n"));
    // An invalid version string is replaced.
    newer.version = "garbage".into();
    assert!(newer.save().starts_with(b"%PDF-1.7\n"));
}

#[test]
fn modern_layout_with_many_objects_uses_several_object_streams() {
    let mut doc = Document::new();
    let ids: Vec<_> = (0..700)
        .map(|i| doc.add_object(Object::Integer(i)))
        .collect();
    let loaded = round_trip(&doc, true);
    for (i, id) in ids.iter().enumerate() {
        assert_eq!(loaded.get_object(*id).unwrap(), &Object::Integer(i as i64));
    }
    let containers = loaded
        .objects
        .values()
        .filter(|o| o.as_stream().is_ok_and(|s| s.dict.has_type(b"ObjStm")))
        .count();
    assert!(containers >= 3, "{containers}");
}

#[test]
fn resaving_drops_old_object_and_xref_streams() {
    let doc = sample_document(2);
    let binding = doc.save_modern();
    let once = Document::load(&binding).unwrap();
    // `once` holds the input's ObjStm and XRef streams; they are not
    // written again, and no object is duplicated or lost.
    for modern in [false, true] {
        let twice = round_trip(&once, modern);
        assert_objects_preserved(&doc, &twice);
        let leftover_xref = twice
            .objects
            .values()
            .filter(|o| o.as_stream().is_ok_and(|s| s.dict.has_type(b"XRef")))
            .count();
        assert!(leftover_xref <= 1, "modern {modern}: {leftover_xref}");
    }
}

#[test]
fn incremental_file_is_flattened() {
    let mut b = common::PdfBuilder::new("1.4");
    b.object(1, 0, b"<</Type /Catalog /Pages 2 0 R>>");
    b.object(2, 0, b"<</Type /Pages /Kids [] /Count 0>>");
    b.object(3, 0, b"(old)");
    let first = b.xref_table("/Size 4 /Root 1 0 R");
    b.raw(format!("startxref\n{first}\n%%EOF\n").as_bytes());
    let o3 = b.object(3, 0, b"(new)");
    let second = b.xref_table_entries(
        &[(3, common::Entry::InUse(o3, 0))],
        &format!("/Size 4 /Root 1 0 R /Prev {first}"),
    );
    let binding = b.finish(second);
    let doc = Document::load(&binding).unwrap();
    assert_eq!(doc.xref_section_count, 2);
    let resaved = round_trip(&doc, false);
    assert_eq!(
        resaved.get_object((3, 0)).unwrap().as_str().unwrap(),
        b"new"
    );
    assert!(!resaved.trailer.has(b"Prev"));
}

#[test]
fn tricky_values_survive() {
    let mut doc = Document::new();
    let mut rng = Rng::new(42);
    let all_bytes: Vec<u8> = (0..=255).collect();
    let values = vec![
        Object::string_literal(all_bytes.clone()),
        Object::String(all_bytes.clone(), StringFormat::Hexadecimal),
        Object::string_literal(&b"((unbalanced \\ ( and \r\n line ends"[..]),
        Object::string_literal(&b")"[..]),
        Object::Name(all_bytes[1..].to_vec()),
        Object::name(""),
        Object::name("#hash"),
        Object::Real(0.1),
        Object::Real(-1e-7),
        Object::Real(123_456_789.125),
        Object::Real(1e20),
        Object::Real(5.0),
        Object::Integer(i64::MIN + 1),
        Object::Integer(i64::MAX),
        Object::Integer(-0),
        Object::Array(vec![
            Object::Integer(1),
            Object::Integer(2),
            Object::Reference((3, 4)),
            Object::Integer(5),
            Object::Real(-0.5),
            Object::name("n"),
            Object::Boolean(false),
            Object::Null,
            Object::Array(vec![]),
        ]),
        Object::Dictionary(Dictionary::from_iter([
            ("A B", Object::name("C D")),
            ("x/y", Object::Integer(-1)),
        ])),
        Object::String(rng.bytes(300), StringFormat::Literal),
    ];
    let ids: Vec<_> = values.iter().map(|v| doc.add_object(v.clone())).collect();
    let stream_data = b"data with endstream and endobj and %comments\r\n inside".to_vec();
    let stream = doc.add_object(Stream::new(Dictionary::new(), stream_data.clone()));
    let empty = doc.add_object(Stream::new(Dictionary::new(), Vec::new()));
    for modern in [false, true] {
        let loaded = round_trip(&doc, modern);
        for (id, value) in ids.iter().zip(&values) {
            let found = loaded.get_object(*id).unwrap();
            match (value, found) {
                // Formatting of strings is not part of the value.
                (Object::String(a, _), Object::String(b, _)) => assert_eq!(a, b, "{id:?}"),
                _ => assert_eq!(found, value, "{id:?}"),
            }
        }
        assert_eq!(
            &*loaded
                .get_object(stream)
                .unwrap()
                .as_stream()
                .unwrap()
                .content,
            stream_data
        );
        assert_eq!(
            &*loaded
                .get_object(empty)
                .unwrap()
                .as_stream()
                .unwrap()
                .content,
            [] as [u8; 0]
        );
    }
}

#[test]
fn non_finite_reals_are_written_as_zero() {
    let mut doc = Document::new();
    let id = doc.add_object(Object::Array(vec![
        Object::Real(f64::NAN),
        Object::Real(f64::INFINITY),
    ]));
    let loaded = round_trip(&doc, false);
    let items = loaded.get_object(id).unwrap().as_array().unwrap();
    assert_eq!(items, &vec![Object::Integer(0), Object::Integer(0)]);
}

#[test]
fn sparse_object_numbers_bound_xref_storage() {
    let mut doc = Document::new();
    let id = (u32::MAX, 0);
    doc.objects.insert(id, Object::Integer(42));
    for modern in [false, true] {
        let loaded = round_trip(&doc, modern);
        assert_eq!(loaded.get_object(id).unwrap(), &Object::Integer(42));
        assert!(loaded.reference_table.len() <= 4);
    }
}

#[test]
fn generations_and_free_entries() {
    let mut doc = Document::new();
    doc.objects
        .insert((2, 5), Object::string_literal("gen five"));
    doc.objects.insert((7, 0), Object::Integer(7));
    doc.max_id = 7;
    for modern in [false, true] {
        let loaded = round_trip(&doc, modern);
        assert_eq!(
            loaded.get_object((2, 5)).unwrap().as_str().unwrap(),
            b"gen five"
        );
        assert_eq!(loaded.get_object((7, 0)).unwrap(), &Object::Integer(7));
        assert!(!loaded.reference_table.get(1).unwrap().is_in_use());
        assert!(!loaded.reference_table.get(3).unwrap().is_in_use());
    }
}

/// A writer that always fails.
struct Failing;
impl std::io::Write for Failing {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("disk full"))
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn save_to_writers_match_in_memory_output() {
    let doc = sample_document(2);
    let mut classic = Vec::new();
    doc.save_to(&mut classic).unwrap();
    assert_eq!(classic, doc.save());
    let mut modern = Vec::new();
    doc.save_modern_to(&mut modern).unwrap();
    assert_eq!(modern, doc.save_modern());

    assert!(matches!(
        doc.save_to(&mut Failing),
        Err(pdfc_core::Error::Io(_))
    ));
}

#[test]
fn loaded_files_resave_identically() {
    // Load -> save -> load -> save is a fixed point.
    for bytes in [
        minimal_pdf(),
        sample_document(4).save(),
        sample_document(4).save_modern(),
    ] {
        let first = Document::load(&bytes).unwrap();
        let saved = first.save();
        let second = Document::load(&saved).unwrap();
        assert_eq!(second.save(), saved);
        // The modern layout renumbers its generated object and
        // cross-reference streams on every save (the input's are dropped),
        // so compare the document objects rather than the bytes.
        let first_modern = first.save_modern();
        let second = Document::load(&first_modern).unwrap();
        let second_modern = second.save_modern();
        let third = Document::load(&second_modern).unwrap();
        let content = |doc: &Document<'_>| -> Vec<_> {
            doc.objects
                .iter()
                .filter(|(_, o)| {
                    !o.as_stream()
                        .is_ok_and(|s| s.dict.has_type(b"ObjStm") || s.dict.has_type(b"XRef"))
                })
                .map(|(id, o)| (*id, o.clone().into_owned()))
                .collect()
        };
        assert_eq!(content(&second), content(&first));
        assert_eq!(content(&third), content(&first));
    }
}

#[test]
fn empty_document_round_trips() {
    let doc = Document::new();
    for modern in [false, true] {
        let bytes = if modern {
            doc.save_modern()
        } else {
            doc.save()
        };
        // Nothing to load: a classic empty file has no objects at all.
        match Document::load(&bytes) {
            Ok(loaded) => assert!(loaded.get_pages().is_empty()),
            Err(error) => assert!(matches!(error, pdfc_core::Error::Xref(_)), "{error}"),
        }
    }
}

#[test]
fn integers_beyond_32_bits_are_written_exactly() {
    let values = [
        0,
        -1,
        i64::from(u32::MAX),
        4_294_967_296,
        -4_294_967_296,
        i64::MAX,
        i64::MIN,
    ];
    let bytes = minimal_pdf();
    let mut doc = Document::load(&bytes).unwrap();
    let array = Object::Array(values.iter().map(|&v| Object::Integer(v)).collect());
    let root = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
    doc.get_object_mut(root)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("Numbers", array);
    for modern in [false, true] {
        let loaded = round_trip(&doc, modern);
        let catalog = loaded.get_object(root).unwrap().as_dict().unwrap();
        let written: Vec<i64> = catalog
            .get(b"Numbers")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o.as_i64().unwrap())
            .collect();
        assert_eq!(written, values, "modern {modern}");
    }
}
