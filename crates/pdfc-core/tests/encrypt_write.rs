//! Encryption on save: every algorithm round-trips through our own
//! decryption with the user and the owner password, permissions are
//! encoded as the standard prescribes, and (when `qpdf` is installed) the
//! output passes `qpdf --check` and decrypts with `qpdf --decrypt`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use std::process::Command;

use common::{assert_values_preserved, decoded_streams, sample_document};
use pdfc_core::{
    Dictionary, Document, EncryptionAlgorithm, EncryptionSettings, Error, Integrity, Object,
    ObjectId, Permissions, Stream,
};

const ALGORITHMS: [EncryptionAlgorithm; 5] = [
    EncryptionAlgorithm::Rc4_40,
    EncryptionAlgorithm::Rc4_128,
    EncryptionAlgorithm::Aes128,
    EncryptionAlgorithm::Aes256,
    EncryptionAlgorithm::Aes256Gcm,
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
        integrity_check: false,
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
        integrity_check: false,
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
    let mut dict = Dictionary::new();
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
    let mut signature = Dictionary::new();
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
    let mut dict = Dictionary::new();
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
    // qpdf does not have AES-GCM (ISO/TS 32003).
    for algorithm in &ALGORITHMS[..4] {
        for (layout, bytes) in saves(&plain, &settings(*algorithm, b"user", b"owner"))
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

#[test]
fn aes_gcm_dictionary_and_changed_data() {
    // ISO/TS 32003: version 6, revision 7, crypt filter method AESV4; every
    // string and stream is a 12-byte nonce, the ciphertext and a 16-byte
    // tag.
    let plain = sample_document(2);
    let bytes = plain
        .save_encrypted(&settings(EncryptionAlgorithm::Aes256Gcm, b"user", b"owner"))
        .unwrap();
    let locked = Document::load(&bytes).unwrap();
    let encrypt = locked
        .dereference(locked.trailer.get(b"Encrypt").unwrap())
        .as_dict()
        .unwrap();
    assert_eq!(encrypt.get(b"V").unwrap().as_i64().unwrap(), 6);
    assert_eq!(encrypt.get(b"R").unwrap().as_i64().unwrap(), 7);
    let filter = encrypt.get(b"CF").unwrap().as_dict().unwrap();
    let filter = filter.get(b"StdCF").unwrap().as_dict().unwrap();
    assert_eq!(filter.get(b"CFM").unwrap().as_name().unwrap(), b"AESV4");

    let mut opened = Document::load(&bytes).unwrap();
    opened.decrypt(b"user").unwrap();
    let info = opened.decryption().unwrap();
    assert_eq!(info.revision, 7);
    assert_eq!(info.algorithm, Some(EncryptionAlgorithm::Aes256Gcm));
    assert_eq!(opened.permissions_verified(), Some(true));

    // Each stream grew by exactly a nonce and a tag.
    let sizes = |doc: &Document<'_>| -> Vec<usize> {
        doc.objects
            .values()
            .filter_map(|object| object.as_stream().ok())
            .map(|stream| stream.content.len())
            .collect()
    };
    let (sealed, clear) = (sizes(&locked), sizes(&opened));
    assert_ne!(clear.len(), 0);
    for (sealed, clear) in sealed.iter().zip(&clear) {
        assert_eq!(*sealed, clear + 28);
    }

    // One changed byte inside a stream's data: the CBC algorithms would
    // hand back garbage, this one refuses.
    let stream_at = bytes
        .windows(7)
        .position(|window| window == b"stream\n")
        .unwrap()
        + 7;
    let mut changed = bytes.clone();
    changed[stream_at + 20] ^= 1;
    let mut damaged = Document::load(&changed).unwrap();
    assert!(matches!(
        damaged.decrypt(b"user"),
        Err(Error::Decryption(reason)) if reason.contains("tag")
    ));
}

#[test]
fn reads_aes_gcm_written_by_pyhanko() {
    // Three pages, user password "user", owner password "owner", written
    // by pyHanko 0.38 (`tools/gcm_pyhanko.py` in the test notes).
    let bytes = include_bytes!("data/pyhanko-gcm.pdf");
    for password in [b"user".as_slice(), b"owner"] {
        let mut doc = Document::load(bytes).unwrap();
        assert!(doc.is_encrypted());
        doc.decrypt(password).unwrap();
        assert_eq!(doc.decryption().unwrap().revision, 7);
        assert_eq!(doc.page_ids().len(), 3);
        let page = doc.get_dictionary(doc.page_ids()[0]).unwrap();
        let contents = doc.dereference(page.get(b"Contents").unwrap());
        let text = contents.as_stream().unwrap().decoded_content().unwrap();
        let text = text.into_data().unwrap();
        assert!(
            text.windows(8).any(|window| window == b"(Page 1 "),
            "{text:?}"
        );
    }
    let mut wrong = Document::load(bytes).unwrap();
    assert!(matches!(wrong.decrypt(b"nope"), Err(Error::Decryption(_))));
}

// ---- Integrity code (ISO/TS 32004) --------------------------------------

fn with_code(algorithm: EncryptionAlgorithm) -> EncryptionSettings {
    EncryptionSettings {
        integrity_check: true,
        ..settings(algorithm, b"user", b"owner")
    }
}

fn opened<'a>(bytes: &'a [u8], password: &[u8]) -> Document<'a> {
    let mut doc = Document::load(bytes).unwrap();
    doc.decrypt(password).unwrap();
    doc
}

#[test]
fn integrity_code_round_trip() {
    let plain = sample_document(3);
    for algorithm in [EncryptionAlgorithm::Aes256, EncryptionAlgorithm::Aes256Gcm] {
        for (layout, bytes) in saves(&plain, &with_code(algorithm)).into_iter().enumerate() {
            if let Ok(folder) = std::env::var("PDFC_GCM_OUT") {
                let name = format!("core-mac-{algorithm:?}-{layout}.pdf");
                std::fs::write(std::path::Path::new(&folder).join(name), &bytes).unwrap();
            }
            // Still locked, there is no key to check with.
            let locked = Document::load(&bytes).unwrap();
            assert!(matches!(locked.integrity(&bytes), Integrity::Invalid(_)));
            for password in [b"user".as_slice(), b"owner"] {
                let doc = opened(&bytes, password);
                assert_eq!(doc.integrity(&bytes), Integrity::Valid, "{algorithm:?}");
                assert_values_preserved(&plain, &doc);
                // Permission bit 13 is clear: a code is required.
                assert_eq!(doc.permissions_verified(), Some(true));
            }
            // The encryption dictionary carries the salt, readable.
            let encrypt = locked
                .dereference(locked.trailer.get(b"Encrypt").unwrap())
                .as_dict()
                .unwrap();
            assert_eq!(encrypt.get(b"KDFSalt").unwrap().as_str().unwrap().len(), 32);
            assert_eq!(encrypt.get(b"P").unwrap().as_i64().unwrap() & 0x1000, 0);
        }
    }
    // Without the setting nothing changes: no salt, no code, bit 13 set.
    let bytes = plain
        .save_encrypted(&settings(EncryptionAlgorithm::Aes256, b"user", b"owner"))
        .unwrap();
    let doc = opened(&bytes, b"user");
    assert_eq!(doc.integrity(&bytes), Integrity::NotProtected);
    assert!(!bytes.windows(8).any(|window| window == b"AuthCode"));
    // A file that was never encrypted.
    let bytes = plain.save();
    assert_eq!(
        Document::load(&bytes).unwrap().integrity(&bytes),
        Integrity::NotProtected
    );
    // The older algorithms cannot carry a code.
    assert!(matches!(
        plain.save_encrypted(&with_code(EncryptionAlgorithm::Aes128)),
        Err(Error::Unsupported(_))
    ));
}

#[test]
fn integrity_code_notices_every_change() {
    let plain = sample_document(2);
    let bytes = plain
        .save_encrypted(&with_code(EncryptionAlgorithm::Aes256))
        .unwrap();
    assert_eq!(opened(&bytes, b"user").integrity(&bytes), Integrity::Valid);

    // A changed byte anywhere outside the code: in a stream (where AES-CBC
    // by itself would not notice), in the header, at the very end.
    let stream_at = bytes
        .windows(7)
        .position(|window| window == b"stream\n")
        .unwrap()
        + 7;
    for index in [stream_at + 40, 6, bytes.len() - 2] {
        let mut changed = bytes.clone();
        changed[index] ^= 1;
        let Ok(mut doc) = Document::load(&changed) else {
            continue;
        };
        if doc.decrypt(b"user").is_err() {
            continue;
        }
        assert!(
            matches!(doc.integrity(&changed), Integrity::Invalid(_)),
            "byte {index}"
        );
    }

    // A changed code.
    let code_at = bytes
        .windows(5)
        .rposition(|window| window == b"/MAC<")
        .unwrap()
        + 5;
    let mut changed = bytes.clone();
    changed[code_at + 300] = if changed[code_at + 300] == b'0' {
        b'1'
    } else {
        b'0'
    };
    assert!(matches!(
        opened(&changed, b"user").integrity(&changed),
        Integrity::Invalid(_)
    ));

    // Bytes added after the end, as an incremental update would.
    let mut longer = bytes.clone();
    longer.extend_from_slice(b"\n% more\n");
    assert!(matches!(
        opened(&longer, b"user").integrity(&longer),
        Integrity::Invalid(_)
    ));

    // The code removed: the encrypted permissions still say that one is
    // required. Spaces of the same length keep every offset.
    let at = bytes
        .windows(9)
        .rposition(|window| window == b"/AuthCode")
        .unwrap();
    let end = code_at + 2 * 332 + 3;
    let mut stripped = bytes.clone();
    stripped[at..end].fill(b' ');
    let doc = opened(&stripped, b"user");
    assert!(doc.trailer.get(b"AuthCode").is_err());
    assert_eq!(doc.integrity(&stripped), Integrity::Missing);

    // Saved again without the setting, the old code is not carried along.
    let doc = opened(&bytes, b"owner");
    let plain_again = doc.save();
    assert!(!plain_again.windows(8).any(|window| window == b"AuthCode"));
}

#[test]
fn integrity_codes_written_by_pyhanko() {
    // The same three pages as `pyhanko-gcm.pdf`, with pyHanko's integrity
    // code, once on AES-GCM and once on AES-256 in CBC mode.
    for bytes in [
        &include_bytes!("data/pyhanko-gcm-mac.pdf")[..],
        &include_bytes!("data/pyhanko-cbc-mac.pdf")[..],
    ] {
        let doc = opened(bytes, b"user");
        assert_eq!(doc.page_ids().len(), 3);
        assert_eq!(doc.integrity(bytes), Integrity::Valid);
        let mut changed = bytes.to_vec();
        let at = changed.len() / 3;
        changed[at] ^= 4;
        if let Ok(mut doc) = Document::load(&changed)
            && doc.decrypt(b"user").is_ok()
        {
            assert!(matches!(doc.integrity(&changed), Integrity::Invalid(_)));
        }
    }
    // The file without a code does not call for one.
    let bytes = include_bytes!("data/pyhanko-gcm.pdf");
    assert_eq!(
        opened(bytes, b"user").integrity(bytes),
        Integrity::NotProtected
    );
}

/// Changes a document as an editor would: one object changed, two added.
fn edited(document: &mut Document<'_>) -> (ObjectId, ObjectId) {
    let page = document.page_ids()[1];
    document.get_dictionary_mut(page).unwrap().set("Rotate", 90);
    let note = document.add_object(Dictionary::from_iter([(
        "Note",
        Object::string_literal("a secret word"),
    )]));
    let stream = document.add_object(Stream::new(
        Dictionary::from_iter([("Title", Object::string_literal("a secret name"))]),
        b"q % a secret drawing\nQ".to_vec(),
    ));
    (note, stream)
}

#[test]
fn revisions_of_encrypted_files() {
    let plain = sample_document(3);
    let dir = std::env::temp_dir().join(format!("pdfc-core-append-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for algorithm in ALGORITHMS {
        let codes: &[bool] = if algorithm.is_aes256() {
            &[false, true]
        } else {
            &[false]
        };
        for (&integrity_check, password) in codes
            .iter()
            .flat_map(|code| [b"user".as_slice(), b"owner"].map(|password| (code, password)))
        {
            let settings = EncryptionSettings {
                integrity_check,
                ..settings(algorithm, b"user", b"owner")
            };
            for (layout, original) in saves(&plain, &settings).into_iter().enumerate() {
                let mut document = opened(&original, password);
                let (note, stream) = edited(&mut document);
                assert!(matches!(
                    document.save_incremental(&original),
                    Err(Error::Unsupported(_))
                ));
                assert!(matches!(
                    document.save_incremental_with_password(&original, b"wrong"),
                    Err(Error::Decryption(_))
                ));
                let revised = document
                    .save_incremental_with_password(&original, password)
                    .unwrap();
                assert!(revised.starts_with(&original));
                assert!(
                    !revised.windows(8).any(|bytes| bytes == b"a secret"),
                    "{algorithm:?}"
                );

                // A second revision, on top of the first and by the other
                // password.
                let mut again = opened(&revised, b"owner");
                assert_eq!(again.xref_recovery, None);
                again.get_dictionary_mut(note).unwrap().set("More", 7);
                let revised = again
                    .save_incremental_with_password(&revised, b"owner")
                    .unwrap();
                for password in [b"user".as_slice(), b"owner"] {
                    let reread = opened(&revised, password);
                    assert_eq!(reread.xref_recovery, None);
                    assert_eq!(reread.xref_section_count, 3);
                    let page = reread.page_ids()[1];
                    let page = reread.get_dictionary(page).unwrap();
                    assert_eq!(page.get(b"Rotate").unwrap(), &Object::Integer(90));
                    let note = reread.get_dictionary(note).unwrap();
                    let text = note.get(b"Note").unwrap().as_str().unwrap();
                    assert_eq!(text, b"a secret word");
                    assert_eq!(note.get(b"More").unwrap(), &Object::Integer(7));
                    let stream = reread.get_object(stream).unwrap().as_stream().unwrap();
                    assert!(*stream.content == *b"q % a secret drawing\nQ");
                    let expected = decoded_streams(&plain);
                    let actual = decoded_streams(&reread);
                    for (id, data) in expected {
                        assert!(actual.get(&id) == Some(&data), "{algorithm:?} {id:?}");
                    }
                    let whole = if integrity_check {
                        Integrity::Valid
                    } else {
                        Integrity::NotProtected
                    };
                    assert_eq!(reread.integrity(&revised), whole, "{algorithm:?}");
                }
                // qpdf does not have AES-GCM (ISO/TS 32003).
                if algorithm != EncryptionAlgorithm::Aes256Gcm && qpdf_available() {
                    let path = dir.join(format!("{layout}.pdf"));
                    std::fs::write(&path, &revised).unwrap();
                    let path = path.to_str().unwrap();
                    let (ok, text) = qpdf(&["--password=user", "--check", path]);
                    assert!(ok && !text.contains("WARNING"), "{algorithm:?}: {text}");
                }
            }
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// The encryption dictionary may stand in the trailer itself, and a file
/// that is not encrypted takes a revision whatever the password.
#[test]
fn revisions_without_an_encryption_object() {
    let plain = sample_document(2);
    let original = plain
        .save_encrypted(&settings(EncryptionAlgorithm::Aes128, b"", b"owner"))
        .unwrap();
    // Rebuilt by hand: the dictionary moved into the trailer.
    let start = find(&original, b"<</Filter/Standard");
    let end = start + find(&original[start..], b"endobj");
    let dict = original[start..end].to_vec();
    let at = find(&original, b"/Encrypt ");
    let reference = original[at + 9..].iter().position(|&b| b == b'R').unwrap() + 10;
    let mut direct = original[..at + 9].to_vec();
    direct.extend_from_slice(&dict);
    direct.extend_from_slice(&original[at + reference..]);

    let mut document = Document::load(&direct).unwrap();
    assert!(document.was_encrypted());
    let (note, _) = edited(&mut document);
    let revised = document
        .save_incremental_with_password(&direct, b"")
        .unwrap();
    let reread = Document::load(&revised).unwrap();
    assert_eq!(reread.xref_recovery, None);
    let note = reread.get_dictionary(note).unwrap();
    let text = note.get(b"Note").unwrap().as_str().unwrap();
    assert_eq!(text, b"a secret word");

    let original = plain.save();
    let mut document = Document::load(&original).unwrap();
    edited(&mut document);
    let revised = document
        .save_incremental_with_password(&original, b"anything")
        .unwrap();
    assert!(revised == document.save_incremental(&original).unwrap());
}

fn find(bytes: &[u8], needle: &[u8]) -> usize {
    bytes
        .windows(needle.len())
        .position(|window| window == needle)
        .unwrap()
}

/// A stream that names a crypt filter: the one that leaves it readable
/// stays so, one of another file is dropped.
#[test]
fn crypt_filters_named_by_streams() {
    let mut plain = sample_document(2);
    let named = |name: &str| {
        let parameters = Dictionary::from_iter([("Name", Object::name(name))]);
        Stream::new(
            Dictionary::from_iter([
                ("Filter", Object::Array(vec![Object::name("Crypt")])),
                (
                    "DecodeParms",
                    Object::Array(vec![Object::Dictionary(parameters)]),
                ),
            ]),
            b"for everyone to read".to_vec(),
        )
    };
    let open = plain.add_object(named("Identity"));
    let foreign = plain.add_object(named("Elsewhere"));
    for algorithm in ALGORITHMS {
        for bytes in saves(&plain, &settings(algorithm, b"user", b"owner")) {
            let count = bytes
                .windows(20)
                .filter(|window| window == b"for everyone to read")
                .count();
            assert_eq!(count, 1, "{algorithm:?}");
            let document = opened(&bytes, b"user");
            for id in [open, foreign] {
                let stream = document.get_object(id).unwrap().as_stream().unwrap();
                assert!(*stream.content == *b"for everyone to read");
            }
        }
    }
}
