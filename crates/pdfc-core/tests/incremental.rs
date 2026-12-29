//! `save_incremental()`: a revision appended after the original bytes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::{Rng, sample_document};
use pdfc_core::{Dictionary, Document, EncryptionSettings, Error, Object, Stream, XrefType};

/// The objects of a document that are not cross-reference or object
/// streams.
fn content<'d>(document: &'d Document<'_>) -> Vec<(pdfc_core::ObjectId, &'d Object<'d>)> {
    document
        .objects
        .iter()
        .filter(|(_, object)| {
            !object.as_stream().is_ok_and(|stream| {
                stream.dict.has_type(b"XRef") || stream.dict.has_type(b"ObjStm")
            })
        })
        .map(|(&id, object)| (id, object))
        .collect()
}

/// Changes a document the way an editor would: one object replaced, one
/// added, one stream added, one removed.
fn edit(document: &mut Document<'_>) -> pdfc_core::ObjectId {
    let page = document.page_ids()[1];
    document.get_dictionary_mut(page).unwrap().set("Rotate", 90);
    let note = document.add_object(Dictionary::from_iter([(
        "Note",
        Object::string_literal("added"),
    )]));
    document.add_object(Stream::new(
        Dictionary::new(),
        b"q 1 0 0 1 0 0 cm Q".to_vec(),
    ));
    let info = document
        .trailer
        .get(b"Info")
        .ok()
        .and_then(|info| info.as_reference().ok());
    if let Some(info) = info {
        document.objects.remove(&info);
        document.trailer.remove(b"Info");
    }
    note
}

#[test]
fn a_revision_is_appended_and_reads_back() {
    for modern in [false, true] {
        let first = sample_document(4);
        let original = if modern {
            first.save_modern()
        } else {
            first.save()
        };
        let mut document = Document::load(&original).unwrap();
        let note = edit(&mut document);
        let revised = document.save_incremental(&original).unwrap();

        assert!(revised.starts_with(&original), "modern {modern}");
        assert!(
            revised.len() < original.len() + 1500,
            "only what changed is written"
        );
        let reloaded = Document::load(&revised).unwrap();
        assert!(reloaded.xref_recovery.is_none(), "modern {modern}");
        assert_eq!(reloaded.xref_section_count, 2, "modern {modern}");
        let kind = if modern {
            XrefType::Stream
        } else {
            XrefType::Table
        };
        assert_eq!(reloaded.reference_table.kind, kind);
        assert_eq!(content(&reloaded), content(&document), "modern {modern}");
        assert_eq!(reloaded.page_ids(), document.page_ids());
        assert!(reloaded.get_object(note).is_ok());
        // The information dictionary is gone. Its trailer entry is not:
        // this crate's loader fills a trailer from the older ones.
        let info = first.trailer.get(b"Info").unwrap().as_reference().unwrap();
        assert!(reloaded.get_object(info).is_err());

        // For a look with other readers.
        if let Ok(folder) = std::env::var("PDFC_INCREMENTAL_OUT") {
            let name = if modern { "stream.pdf" } else { "table.pdf" };
            std::fs::write(std::path::Path::new(&folder).join(name), &revised).unwrap();
        }

        // The revision before it is still there for whoever cuts the file
        // at the original's length.
        let before = Document::load(&revised[..original.len()]).unwrap();
        assert_eq!(content(&before), content(&first));
    }
}

#[test]
fn revisions_stack() {
    let mut random = Rng::new(7);
    for modern in [false, true] {
        let first = sample_document(3);
        let mut file = if modern {
            first.save_modern()
        } else {
            first.save()
        };
        for round in 0..6_usize {
            let mut document = Document::load(&file).unwrap();
            let page = document.page_ids()[random.below(3)];
            document
                .get_dictionary_mut(page)
                .unwrap()
                .set("Rotate", Object::Integer(90 * (round as i64 % 4)));
            let added = document.add_object(Object::Integer(round as i64));
            let next = document.save_incremental(&file).unwrap();
            assert!(next.starts_with(&file));
            let reloaded = Document::load(&next).unwrap();
            assert!(reloaded.xref_recovery.is_none());
            assert_eq!(reloaded.xref_section_count, round + 2);
            assert_eq!(
                reloaded.get_object(added).unwrap(),
                &Object::Integer(round as i64)
            );
            assert_eq!(content(&reloaded), content(&document));
            file = next;
        }
    }
}

#[test]
fn nothing_changed_is_still_a_valid_revision() {
    for modern in [false, true] {
        let first = sample_document(2);
        let original = if modern {
            first.save_modern()
        } else {
            first.save()
        };
        let document = Document::load(&original).unwrap();
        let revised = document.save_incremental(&original).unwrap();
        assert!(revised.starts_with(&original));
        let reloaded = Document::load(&revised).unwrap();
        assert!(reloaded.xref_recovery.is_none());
        assert_eq!(content(&reloaded), content(&document));
    }
}

#[test]
fn what_cannot_be_appended_to_is_refused() {
    let first = sample_document(2);
    let original = first.save();
    let document = Document::load(&original).unwrap();

    // Bytes before the header shift every offset.
    let mut shifted = b"junk\n".to_vec();
    shifted.extend_from_slice(&original);
    assert!(matches!(
        document.save_incremental(&shifted),
        Err(Error::Unsupported(_))
    ));

    // A damaged cross-reference table: the loader repairs it, an appended
    // revision would point back at the damage.
    let at = original
        .windows(9)
        .rposition(|window| window == b"startxref")
        .unwrap();
    let mut damaged = original.clone();
    damaged[at + 10] = b'9';
    damaged[at + 11] = b'9';
    if Document::load(&damaged).is_ok() {
        assert!(matches!(
            document.save_incremental(&damaged),
            Err(Error::Unsupported(_))
        ));
    }

    // Encrypted files.
    let mut settings = EncryptionSettings::aes256(b"user", b"owner");
    settings.seed = Some(b"incremental test".to_vec());
    let locked = first.save_encrypted(&settings).unwrap();
    let mut opened = Document::load(&locked).unwrap();
    assert!(matches!(
        opened.save_incremental(&locked),
        Err(Error::Unsupported(_))
    ));
    opened.decrypt(b"owner").unwrap();
    assert!(matches!(
        opened.save_incremental(&locked),
        Err(Error::Unsupported(_))
    ));
    assert!(matches!(
        document.save_incremental(&locked),
        Err(Error::Unsupported(_))
    ));
}
