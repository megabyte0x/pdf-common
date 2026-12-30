//! `Document::load_catalog`: the catalog read alone is the one a full load
//! reads, or the file is left to the full loader.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::missing_panics_doc,
    missing_docs
)]

mod common;

use common::Rng;
use pdfc_core::{Dictionary, Document, Object, Stream};

const PATHS: [&[&[u8]]; 4] = [
    &[b"Version"],
    &[b"Lang"],
    &[b"URI", b"Base"],
    &[b"StructTreeRoot"],
];

/// A document whose catalog names direct, indirect, missing and nested
/// values, among `filler` other objects.
fn sample(filler: usize) -> Document<'static> {
    let mut document = Document::with_version("1.5");
    for index in 0..filler {
        if index % 7 == 0 {
            document.add_object(Stream::new(Dictionary::new(), vec![b'z'; index % 50]));
        } else {
            document.add_object(Object::Integer(index as i64));
        }
    }
    let base = document.add_object(Object::string_literal("https://example.org/"));
    let uri = document.add_object(Dictionary::from_iter([("Base", base)]));
    let version = document.add_object(Object::name("2.0"));
    let root = document.add_object(Dictionary::from_iter([
        ("Type", Object::name("StructTreeRoot")),
        ("K", Object::Reference(uri)),
    ]));
    let catalog = document.add_object(Dictionary::from_iter([
        ("Type", Object::name("Catalog")),
        ("Version", Object::Reference(version)),
        ("Lang", Object::Reference((90_000, 0))),
        ("URI", Object::Reference(uri)),
        ("StructTreeRoot", Object::Reference(root)),
    ]));
    document.trailer.set("Root", catalog);
    document
}

/// Checks that whatever was read is what a full load reads.
fn agrees(bytes: &[u8]) -> bool {
    let Some(peeked) = Document::load_catalog(bytes, &PATHS) else {
        return false;
    };
    let full = Document::load(bytes).unwrap();
    assert_eq!(peeked.trailer, full.trailer);
    assert_eq!(peeked.version, full.version);
    assert_eq!(peeked.effective_version(), full.effective_version());
    assert_eq!(peeked.catalog().unwrap(), full.catalog().unwrap());
    for (id, object) in &peeked.objects {
        assert_eq!(full.objects.get(id), Some(object), "{id:?}");
    }
    // What a path leads to is there exactly when the full load has it.
    for path in PATHS {
        let mut peek = peeked.catalog().unwrap();
        let mut load = full.catalog().unwrap();
        for key in path {
            let (a, b) = (peek.get_deref(key, &peeked), load.get_deref(key, &full));
            assert_eq!(a.ok(), b.ok());
            match (
                peek.get_deref(key, &peeked).and_then(Object::as_dict),
                load.get_deref(key, &full).and_then(Object::as_dict),
            ) {
                (Ok(a), Ok(b)) => (peek, load) = (a, b),
                _ => break,
            }
        }
    }
    true
}

#[test]
fn both_layouts_are_read_without_the_other_objects() {
    for filler in [0, 40, 600] {
        let document = sample(filler);
        for bytes in [document.save(), document.save_modern()] {
            assert!(agrees(&bytes));
            let peeked = Document::load_catalog(&bytes, &PATHS).unwrap();
            // The catalog, the version, the tree root, and /URI with its
            // /Base; not the element the tree root refers to by itself.
            assert_eq!(peeked.objects.len(), 5);
            let bare = Document::load_catalog(&bytes, &[]).unwrap();
            assert_eq!(bare.objects.len(), 1);
        }
    }
}

#[test]
fn bytes_before_the_header_shift_the_offsets() {
    let shifted = [b"junk before\n".as_slice(), &sample(20).save()].concat();
    let full = Document::load(&shifted).unwrap();
    assert!(full.catalog().is_ok());
    // Read or left to the full loader, but never read wrong.
    agrees(&shifted);
}

#[test]
fn encrypted_and_damaged_files_are_left_to_the_full_loader() {
    let document = sample(30);
    let settings = pdfc_core::EncryptionSettings::aes256(b"", b"owner");
    let locked = document.save_encrypted(&settings).unwrap();
    assert!(Document::load_catalog(&locked, &PATHS).is_none());
    let bytes = document.save();
    assert!(Document::load_catalog(&bytes[..bytes.len() / 2], &PATHS).is_none());
    assert!(Document::load_catalog(b"", &PATHS).is_none());
    assert!(Document::load_catalog(b"%PDF-1.7\n", &PATHS).is_none());
}

#[test]
fn mutated_files_are_never_read_wrong() {
    let mut rng = Rng::new(0x7065_656B);
    let document = sample(60);
    let mut read = 0;
    for bytes in [document.save(), document.save_modern()] {
        for _ in 0..3000 {
            let mut mutated = bytes.clone();
            for _ in 0..=rng.below(3) {
                let at = rng.below(mutated.len());
                match rng.below(4) {
                    0 => mutated[at] = rng.byte(),
                    1 => mutated[at] = b'0' + (rng.byte() % 10),
                    2 => drop(
                        mutated.drain(
                            at..(at + 1 + rng.below(8))
                                .min(bytes.len() / 2 + at)
                                .min(mutated.len()),
                        ),
                    ),
                    _ => mutated.insert(at, rng.byte()),
                }
            }
            if Document::load(&mutated).is_ok() {
                read += usize::from(agrees(&mutated));
            }
        }
    }
    assert!(read > 1000, "{read}");
}
