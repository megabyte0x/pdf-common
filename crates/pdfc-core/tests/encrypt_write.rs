//! Encryption on save: every algorithm round-trips through our own
//! decryption with the user and the owner password, permissions are
//! encoded as the standard prescribes, and (when `qpdf` is installed) the
//! output passes `qpdf --check` and decrypts with `qpdf --decrypt`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use std::process::Command;

use common::{assert_values_preserved, decoded_streams, sample_document};
use pdfc_core::{
    Document, EncryptionAlgorithm, EncryptionSettings, Error, Object, Permissions, Stream,
};

const ALGORITHMS: [EncryptionAlgorithm; 4] = [
    EncryptionAlgorithm::Rc4_40,
    EncryptionAlgorithm::Rc4_128,
    EncryptionAlgorithm::Aes128,
    EncryptionAlgorithm::Aes256,
];

fn settings(algorithm: EncryptionAlgorithm, user: &[u8], owner: &[u8]) -> EncryptionSettings {
    EncryptionSettings {
        algorithm,
        user_password: user.to_vec(),
        owner_password: owner.to_vec(),
        permissions: Permissions {
            copy: false,
            modify: false,
            ..Permissions::ALL
        },
        encrypt_metadata: true,
        seed: Some(b"encrypt-write test".to_vec()),
    }
}

fn saves(doc: &Document<'_>, settings: &EncryptionSettings) -> [Vec<u8>; 2] {
    [
        doc.save_encrypted(settings).unwrap(),
        doc.save_modern_encrypted(settings).unwrap(),
    ]
}

#[test]
fn round_trip_with_user_and_owner_password() {
    let plain = sample_document(3);
    for algorithm in ALGORITHMS {
        for bytes in saves(&plain, &settings(algorithm, b"user", b"owner")) {
            let locked = Document::load(&bytes).unwrap();
            assert!(locked.is_encrypted(), "{algorithm:?}");
            for password in [b"user".as_slice(), b"owner"] {
                let mut doc = Document::load(&bytes).unwrap();
                doc.decrypt(password).unwrap();
                assert!(!doc.is_encrypted());
                assert!(doc.was_encrypted());
                assert_values_preserved(&plain, &doc);
                let expected = decoded_streams(&plain);
                let actual = decoded_streams(&doc);
                for (id, data) in expected {
                    assert_eq!(actual.get(&id), Some(&data), "{algorithm:?} {id:?}");
                }
            }
            let mut wrong = Document::load(&bytes).unwrap();
            assert!(matches!(wrong.decrypt(b"nope"), Err(Error::Decryption(_))));
        }
    }
}

#[test]
fn empty_user_password_opens_on_load() {
    let plain = sample_document(2);
    for algorithm in ALGORITHMS {
        for bytes in saves(&plain, &settings(algorithm, b"", b"owner")) {
            let doc = Document::load(&bytes).unwrap();
            assert!(!doc.is_encrypted(), "{algorithm:?}");
            assert_eq!(doc.page_ids().len(), 2);
        }
    }
}

#[test]
fn permissions_round_trip_through_p() {
    for revision in [2, 3, 4, 6] {
        for bits in 0..256_u32 {
            let perms = Permissions {
                print: bits & 1 != 0,
                modify: bits & 2 != 0,
                copy: bits & 4 != 0,
                annotate: bits & 8 != 0,
                fill_forms: bits & 16 != 0,
                accessibility: bits & 32 != 0,
                assemble: bits & 64 != 0,
                print_high_quality: bits & 128 != 0,
            };
            let p = perms.to_p(revision);
            assert!(p < 0, "high bits are set");
            assert_eq!(p & 3, 0);
            let back = Permissions::from_p(i64::from(p));
            assert_eq!(back.print, perms.print);
            assert_eq!(back.copy, perms.copy);
            if revision == 6 {
                // PDF 2.0 retires the accessibility restriction.
                assert!(back.accessibility);
                assert_eq!(
                    back,
                    Permissions {
                        accessibility: true,
                        ..perms
                    }
                );
            } else if revision > 2 {
                assert_eq!(back, perms);
            }
        }
    }
    assert_eq!(Permissions::ALL.to_p(4), -4);
    assert_eq!(Permissions::NONE.to_p(4) as u32, 0xFFFF_F0C0);
}

#[test]
fn seeded_output_is_reproducible_and_unseeded_differs() {
    let plain = sample_document(1);
    let fixed = settings(EncryptionAlgorithm::Aes256, b"u", b"o");
    assert_eq!(
        plain.save_encrypted(&fixed).unwrap(),
        plain.save_encrypted(&fixed).unwrap()
    );
    let random = EncryptionSettings {
        seed: None,
        ..fixed
    };
    assert_ne!(
        plain.save_encrypted(&random).unwrap(),
        plain.save_encrypted(&random).unwrap()
    );
}

#[test]
fn metadata_left_in_clear_when_asked() {
    let mut plain = sample_document(1);
    let xmp = b"<x:xmpmeta xmlns:x='adobe:ns:meta/'/>".to_vec();
    let mut dict = pdfc_core::Dictionary::new();
    dict.set("Type", Object::name("Metadata"));
    dict.set("Subtype", Object::name("XML"));
    let metadata = plain.add_object(Stream::new(dict, xmp.clone()));
    let root = plain.trailer.get(b"Root").unwrap().as_reference().unwrap();
    plain
        .get_dictionary_mut(root)
        .unwrap()
        .set("Metadata", metadata);
    for algorithm in [EncryptionAlgorithm::Aes128, EncryptionAlgorithm::Aes256] {
        let mut clear = settings(algorithm, b"u", b"o");
        clear.encrypt_metadata = false;
        let bytes = plain.save_encrypted(&clear).unwrap();
        assert!(bytes.windows(xmp.len()).any(|w| w == xmp), "{algorithm:?}");
        let mut doc = Document::load(&bytes).unwrap();
        doc.decrypt(b"u").unwrap();
        let stream = doc.get_object(metadata).unwrap().as_stream().unwrap();
        assert_eq!(&*stream.content, xmp.as_slice());
        let sealed = plain
            .save_encrypted(&settings(algorithm, b"u", b"o"))
            .unwrap();
        assert!(!sealed.windows(xmp.len()).any(|w| w == xmp));
    }
}

#[test]
fn still_encrypted_document_is_refused() {
    let plain = sample_document(1);
    let bytes = plain
        .save_encrypted(&settings(EncryptionAlgorithm::Aes128, b"u", b"o"))
        .unwrap();
    let locked = Document::load(&bytes).unwrap();
    assert!(matches!(
        locked.save_encrypted(&settings(EncryptionAlgorithm::Aes128, b"u", b"o")),
        Err(Error::Unsupported(_))
    ));
}

#[test]
fn existing_file_identifier_is_kept() {
    let mut plain = sample_document(1);
    let id = Object::String(
        b"0123456789abcdef".to_vec(),
        pdfc_core::StringFormat::Hexadecimal,
    );
    plain.trailer.set("ID", Object::Array(vec![id.clone(), id]));
    let bytes = plain
        .save_encrypted(&settings(EncryptionAlgorithm::Rc4_128, b"u", b"o"))
        .unwrap();
    let doc = Document::load(&bytes).unwrap();
    let ids = doc.trailer.get(b"ID").unwrap().as_array().unwrap();
    assert_eq!(ids[0].as_str().unwrap(), b"0123456789abcdef");
}

#[test]
fn empty_owner_password_does_not_open_the_file() {
    // With an empty owner password of its own, an AES-256 file would open
    // for anyone as its owner. The user password stands in for it.
    let plain = sample_document(2);
    for algorithm in ALGORITHMS {
        for bytes in saves(&plain, &settings(algorithm, b"user", b"")) {
            let locked = Document::load(&bytes).unwrap();
            assert!(
                locked.is_encrypted(),
                "{algorithm:?} opened without a password"
            );
            let mut wrong = Document::load(&bytes).unwrap();
            assert!(matches!(wrong.decrypt(b""), Err(Error::Decryption(_))));
            // A wrong try leaves the document ready for the right one.
            wrong.decrypt(b"user").unwrap();
            assert_eq!(wrong.page_ids().len(), 2);
        }
    }
}

#[test]
fn permissions_check_value_is_verified() {
    let plain = sample_document(1);
    let bytes = plain
        .save_encrypted(&settings(EncryptionAlgorithm::Aes256, b"u", b"o"))
        .unwrap();
    let mut doc = Document::load(&bytes).unwrap();
    doc.decrypt(b"u").unwrap();
    assert_eq!(doc.permissions_verified(), Some(true));

    // Someone edits the unencrypted permissions to allow everything.
    let p = Permissions {
        copy: false,
        modify: false,
        ..Permissions::ALL
    }
    .to_p(6);
    let needle = format!("/P {p}");
    let at = bytes
        .windows(needle.len())
        .position(|w| w == needle.as_bytes())
        .expect("the permissions are written as a plain integer");
    let mut forged = bytes.clone();
    // Same length, so no offset moves: the last digit changes.
    let last = at + needle.len() - 1;
    forged[last] = if forged[last] == b'4' { b'8' } else { b'4' };
    let mut doc = Document::load(&forged).unwrap();
    doc.decrypt(b"u").unwrap();
    assert_eq!(doc.permissions_verified(), Some(false));

    // The older revisions have no check value.
    let bytes = plain
        .save_encrypted(&settings(EncryptionAlgorithm::Aes128, b"u", b"o"))
        .unwrap();
    let mut doc = Document::load(&bytes).unwrap();
    doc.decrypt(b"u").unwrap();
    assert_eq!(doc.permissions_verified(), None);
}

#[test]
fn signature_contents_are_never_encrypted() {
    let mut plain = sample_document(1);
    let signature_bytes: Vec<u8> = (0..64_u8).map(|i| i.wrapping_mul(37) ^ 0xA5).collect();
    let mut signature = pdfc_core::Dictionary::new();
    signature.set("Type", Object::name("Sig"));
    signature.set("Filter", Object::name("Adobe.PPKLite"));
    signature.set(
        "ByteRange",
        Object::Array(vec![0.into(), 10.into(), 20.into(), 30.into()]),
    );
    signature.set(
        "Contents",
        Object::String(
            signature_bytes.clone(),
            pdfc_core::StringFormat::Hexadecimal,
        ),
    );
    signature.set(
        "Reason",
        Object::String(b"approved".to_vec(), pdfc_core::StringFormat::Literal),
    );
    let id = plain.add_object(signature);
    let hex = signature_bytes.iter().fold(String::new(), |mut hex, byte| {
        use std::fmt::Write as _;
        write!(hex, "{byte:02X}").unwrap();
        hex
    });
    for algorithm in ALGORITHMS {
        let bytes = plain
            .save_encrypted(&settings(algorithm, b"u", b"o"))
            .unwrap();
        let text = String::from_utf8_lossy(&bytes).to_ascii_uppercase();
        assert!(
            text.contains(&hex),
            "{algorithm:?}: the signature is in the clear"
        );
        assert!(
            !bytes.windows(8).any(|w| w == b"approved"),
            "{algorithm:?}: other strings of the dictionary are encrypted"
        );
        let mut doc = Document::load(&bytes).unwrap();
        doc.decrypt(b"u").unwrap();
        let dict = doc.get_dictionary(id).unwrap();
        assert_eq!(
            dict.get(b"Contents").unwrap().as_str().unwrap(),
            signature_bytes
        );
        assert_eq!(dict.get(b"Reason").unwrap().as_str().unwrap(), b"approved");
    }
}

#[test]
fn embedded_files_follow_their_own_filter() {
    // `/EFF` names the crypt filter of embedded file streams. Here the
    // file says: streams are not encrypted, embedded files are.
    let mut plain = sample_document(1);
    let payload = b"attachment payload, attachment payload".to_vec();
    let mut dict = pdfc_core::Dictionary::new();
    dict.set("Type", Object::name("EmbeddedFile"));
    let embedded = plain.add_object(Stream::new(dict, payload.clone()));
    let bytes = plain
        .save_encrypted(&settings(EncryptionAlgorithm::Aes256, b"u", b"o"))
        .unwrap();

    let needle = b"/StmF/StdCF";
    let at = bytes
        .windows(needle.len())
        .position(|w| w == needle)
        .expect("the stream filter is written by name");
    let mut edited = bytes.clone();
    // Same length: `/StmF` becomes `/EFF` and a space, so streams fall back
    // to the default (no encryption) and embedded files keep the filter.
    edited[at..at + needle.len()].copy_from_slice(b"/EFF /StdCF");
    let mut doc = Document::load(&edited).unwrap();
    doc.decrypt(b"u").unwrap();
    let stream = doc.get_object(embedded).unwrap().as_stream().unwrap();
    assert_eq!(&*stream.content, payload.as_slice());
}

fn qpdf_available() -> bool {
    Command::new("qpdf").arg("--version").output().is_ok()
}

fn qpdf(args: &[&str]) -> (bool, String) {
    let output = Command::new("qpdf").args(args).output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    // qpdf exits 3 for warnings only.
    (
        output.status.success() || output.status.code() == Some(3),
        text,
    )
}

#[test]
fn qpdf_accepts_output() {
    if !qpdf_available() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("pdfc-core-encrypt-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let plain = sample_document(3);
    for algorithm in ALGORITHMS {
        for (layout, bytes) in saves(&plain, &settings(algorithm, b"user", b"owner"))
            .into_iter()
            .enumerate()
        {
            let path = dir.join(format!("{algorithm:?}-{layout}.pdf"));
            std::fs::write(&path, &bytes).unwrap();
            let path = path.to_str().unwrap();
            for password in ["--password=user", "--password=owner"] {
                let (ok, text) = qpdf(&[password, "--check", path]);
                assert!(ok, "{algorithm:?} {layout}: {text}");
                assert!(!text.contains("WARNING"), "{algorithm:?} {layout}: {text}");
            }
            let (ok, text) = qpdf(&["--password=user", "--show-encryption", path]);
            assert!(ok, "{text}");
            assert!(
                text.contains("extract for any purpose: not allowed"),
                "{text}"
            );
            assert!(text.contains("print high resolution: allowed"), "{text}");
            let (ok, text) = qpdf(&["--password=owner", "--show-encryption", path]);
            assert!(
                ok && text.contains("Supplied password is owner password"),
                "{text}"
            );
            let (ok, _) = qpdf(&["--password=wrong", "--check", path]);
            assert!(!ok, "{algorithm:?}: wrong password accepted");
            let out = dir.join(format!("{algorithm:?}-{layout}-plain.pdf"));
            let (ok, text) = qpdf(&["--password=user", "--decrypt", path, out.to_str().unwrap()]);
            assert!(ok, "{text}");
            let decrypted = std::fs::read(&out).unwrap();
            let doc = Document::load(&decrypted).unwrap();
            assert_eq!(doc.page_ids().len(), 3);
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}
