//! Standard security handler decryption. The encrypted files are built
//! here from the ISO 32000 algorithms (see `common/crypt.rs`) with
//! pdfc-crypto primitives, for RC4-40 (R2), RC4-128 (R3), AES-128 (R4) and
//! AES-256 (R6).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::crypt::{FILE_ID, Scheme, Security, encrypt_document, hash_2b};
use common::{
    Entry, PdfBuilder, XrefStreamOptions, assert_values_preserved, decoded_streams, object_stream,
    sample_document,
};
use pdfc_core::{
    DecryptionInfo, Dictionary, Document, EncryptionAlgorithm, EncryptionSettings, Error,
    LoadOptions, Object, PasswordKind, Permissions, Stream, StringFormat,
};

use pdfc_crypto::to_hex;

const SCHEMES: [Scheme; 4] = [
    Scheme::Rc4_40,
    Scheme::Rc4_128,
    Scheme::Aes128,
    Scheme::Aes256,
];

fn info_title(doc: &Document<'_>) -> Vec<u8> {
    let info = doc.trailer.get(b"Info").unwrap().as_reference().unwrap();
    doc.get_dictionary(info)
        .unwrap()
        .get(b"Title")
        .unwrap()
        .as_str()
        .unwrap()
        .to_vec()
}

#[test]
fn empty_user_password_is_decrypted_on_load() {
    let plain = sample_document(3);
    for scheme in SCHEMES {
        let bytes = encrypt_document(&plain, scheme, b"", b"owner secret", true);
        let doc = Document::load(&bytes).unwrap();
        assert!(!doc.is_encrypted(), "{scheme:?}");
        assert!(doc.was_encrypted(), "{scheme:?}");
        assert!(!doc.trailer.has(b"Encrypt"));
        assert_values_preserved(&plain, &doc);
        assert_eq!(decoded_streams(&doc), decoded_streams(&plain), "{scheme:?}");
        assert_eq!(doc.page_ids(), plain.page_ids());
        // The encryption dictionary object is dropped.
        assert_eq!(doc.objects.len(), plain.objects.len(), "{scheme:?}");
    }
}

#[test]
fn non_empty_user_password() {
    let plain = sample_document(2);
    for scheme in SCHEMES {
        let bytes = encrypt_document(&plain, scheme, b"user pw", b"owner pw", true);
        let mut doc = Document::load(&bytes).unwrap();
        assert!(doc.is_encrypted(), "{scheme:?}");
        assert!(!doc.was_encrypted());
        // Strings are still ciphertext.
        assert_ne!(info_title(&doc), info_title(&plain));

        match doc.decrypt(b"wrong") {
            Err(Error::Decryption(_)) => {}
            other => panic!("{scheme:?}: expected a decryption error, got {other:?}"),
        }
        // A failed attempt leaves the document encrypted and retryable.
        assert!(doc.is_encrypted());
        assert!(matches!(doc.decrypt(b""), Err(Error::Decryption(_))));

        doc.decrypt(b"user pw").unwrap();
        assert!(!doc.is_encrypted(), "{scheme:?}");
        assert!(doc.was_encrypted());
        assert_values_preserved(&plain, &doc);
        assert_eq!(decoded_streams(&doc), decoded_streams(&plain), "{scheme:?}");
        // Decrypting again is a no-op.
        doc.decrypt(b"anything").unwrap();
    }
}

#[test]
fn owner_password_also_decrypts() {
    let plain = sample_document(1);
    for scheme in SCHEMES {
        let bytes = encrypt_document(&plain, scheme, b"user pw", b"owner pw", true);
        let mut doc = Document::load(&bytes).unwrap();
        doc.decrypt(b"owner pw").unwrap();
        assert_eq!(info_title(&doc), info_title(&plain), "{scheme:?}");
    }
}

#[test]
fn password_in_load_options() {
    let plain = sample_document(1);
    for scheme in SCHEMES {
        let bytes = encrypt_document(&plain, scheme, b"pw", b"", true);
        let options = LoadOptions {
            password: b"pw".to_vec(),
            ..LoadOptions::default()
        };
        let doc = Document::load_with(&bytes, &options).unwrap();
        assert!(doc.was_encrypted() && !doc.is_encrypted(), "{scheme:?}");
        assert_values_preserved(&plain, &doc);
        // A wrong password on load leaves it encrypted instead of failing.
        let options = LoadOptions {
            password: b"nope".to_vec(),
            ..LoadOptions::default()
        };
        assert!(
            Document::load_with(&bytes, &options)
                .unwrap()
                .is_encrypted()
        );
    }
}

#[test]
fn long_and_non_ascii_passwords() {
    let plain = sample_document(1);
    // Revisions 2-4 use the first 32 bytes; revision 6 up to 127 bytes.
    let long = b"0123456789abcdefghijklmnopqrstuvwxyz-extra".to_vec();
    for scheme in [Scheme::Rc4_128, Scheme::Aes128] {
        let bytes = encrypt_document(&plain, scheme, &long, b"o", true);
        let mut doc = Document::load(&bytes).unwrap();
        doc.decrypt(&long[..32]).unwrap();
        assert_eq!(info_title(&doc), info_title(&plain));
    }
    let utf8 = "pässwörd-日本".as_bytes();
    let bytes = encrypt_document(&plain, Scheme::Aes256, utf8, b"o", true);
    let mut doc = Document::load(&bytes).unwrap();
    assert!(matches!(
        doc.decrypt(b"passwort"),
        Err(Error::Decryption(_))
    ));
    doc.decrypt(utf8).unwrap();
    assert_eq!(info_title(&doc), info_title(&plain));
}

#[test]
fn unencrypted_metadata() {
    // /EncryptMetadata false: the metadata stream is stored in clear and
    // the key derivation appends 0xFFFFFFFF (Algorithm 2 step f).
    let mut plain = sample_document(1);
    let xml = b"<?xpacket begin=''?><x:xmpmeta/>".to_vec();
    let metadata = plain.add_object(Stream::new(
        Dictionary::from_iter([
            ("Type", Object::name("Metadata")),
            ("Subtype", Object::name("XML")),
        ]),
        xml.clone(),
    ));
    let root = plain.trailer.get(b"Root").unwrap().as_reference().unwrap();
    plain
        .get_dictionary_mut(root)
        .unwrap()
        .set("Metadata", metadata);
    for scheme in [Scheme::Aes128, Scheme::Aes256] {
        let bytes = encrypt_document(&plain, scheme, b"", b"owner", false);
        assert!(
            bytes.windows(xml.len()).any(|w| w == xml),
            "{scheme:?}: metadata should be stored in clear"
        );
        let doc = Document::load(&bytes).unwrap();
        assert!(doc.was_encrypted(), "{scheme:?}");
        assert_values_preserved(&plain, &doc);
    }
}

#[test]
fn still_encrypted_document_can_be_saved_and_reopened() {
    let plain = sample_document(2);
    for scheme in [Scheme::Rc4_128, Scheme::Aes256] {
        let bytes = encrypt_document(&plain, scheme, b"secret", b"owner", true);
        let doc = Document::load(&bytes).unwrap();
        assert!(doc.is_encrypted());
        for saved in [doc.save(), doc.save_modern()] {
            let mut reopened = Document::load(&saved).unwrap();
            assert!(reopened.is_encrypted(), "{scheme:?}");
            reopened.decrypt(b"secret").unwrap();
            assert_values_preserved(&plain, &reopened);
        }
    }
}

#[test]
fn decrypted_document_saves_unencrypted() {
    let plain = sample_document(2);
    let bytes = encrypt_document(&plain, Scheme::Aes128, b"", b"o", true);
    let doc = Document::load(&bytes).unwrap();
    for saved in [doc.save(), doc.save_modern()] {
        let reopened = Document::load(&saved).unwrap();
        assert!(!reopened.is_encrypted());
        assert!(!reopened.was_encrypted());
        assert_values_preserved(&plain, &reopened);
    }
}

#[test]
fn encrypted_object_stream_and_xref_stream() {
    // Objects inside an encrypted object stream are only readable after
    // the stream is decrypted; the cross-reference stream is never
    // encrypted (ISO 32000-1 §7.6.1).
    for (scheme, user) in [
        (Scheme::Rc4_128, &b""[..]),
        (Scheme::Aes128, b"pw"),
        (Scheme::Aes256, b"pw"),
    ] {
        let mut security = Security::new(scheme, user, b"owner", true);
        let mut b = PdfBuilder::new("1.6");
        let (data, first) = object_stream(&[
            (1, b"<</Type /Catalog /Pages 2 0 R>>"),
            (2, b"<</Type /Pages /Kids [3 0 R] /Count 1>>"),
            (3, b"<</Type /Page /Parent 2 0 R /Contents 5 0 R>>"),
            (6, b"<</Title (inside the object stream)>>"),
        ]);
        let data = security.encrypt_bytes((4, 0), &pdfc_flate::zlib_compress(&data, 6));
        b.stream(
            4,
            &format!("/Type /ObjStm /N 4 /First {first} /Filter /FlateDecode"),
            &data,
        );
        let content = security.encrypt_bytes((5, 0), b"BT ET");
        b.stream(5, "", &content);
        let mut encrypt = Vec::new();
        pdfc_core_write(&mut encrypt, security.dict());
        b.object(7, 0, &encrypt);
        let entries = vec![
            (0, Entry::Free(0, 65535)),
            (1, Entry::Compressed(4, 0)),
            (2, Entry::Compressed(4, 1)),
            (3, Entry::Compressed(4, 2)),
            (4, Entry::InUse(b.offsets[&4].0, 0)),
            (5, Entry::InUse(b.offsets[&5].0, 0)),
            (6, Entry::Compressed(4, 3)),
            (7, Entry::InUse(b.offsets[&7].0, 0)),
        ];
        let id = to_hex(&FILE_ID);
        let xref = b.xref_stream(
            8,
            &entries,
            &format!("/Size 9 /Root 1 0 R /Info 6 0 R /Encrypt 7 0 R /ID [<{id}> <{id}>]"),
            XrefStreamOptions::default(),
        );
        let bytes = b.finish(xref);
        let mut doc = Document::load(&bytes).unwrap();
        if user.is_empty() {
            assert!(doc.was_encrypted(), "{scheme:?}");
        } else {
            assert!(doc.is_encrypted(), "{scheme:?}");
            // The compressed objects are not available yet.
            assert!(!doc.objects.contains_key(&(6, 0)));
            doc.decrypt(user).unwrap();
        }
        assert_eq!(info_title(&doc), b"inside the object stream", "{scheme:?}");
        assert_eq!(doc.page_ids(), vec![(3, 0)]);
        let page = doc.get_dictionary((3, 0)).unwrap();
        let contents = page
            .get_deref(b"Contents", &doc)
            .unwrap()
            .as_stream()
            .unwrap();
        assert_eq!(&*contents.content, b"BT ET");
    }
}

/// Serialises a dictionary the way the writer does, by saving a one-object
/// document and cutting the object body out of it.
fn pdfc_core_write(out: &mut Vec<u8>, dict: &Dictionary<'_>) {
    let mut doc = Document::new();
    doc.add_object(dict.clone());
    let bytes = doc.save();
    let start = bytes.windows(6).position(|w| w == b" obj\n<").unwrap() + 5;
    let end = bytes.windows(7).position(|w| w == b"\nendobj").unwrap();
    out.extend_from_slice(&bytes[start..end]);
}

#[test]
fn identity_crypt_filter_and_crypt_stream_filter() {
    // /StmF /Identity leaves streams in clear while strings are encrypted;
    // a /Crypt filter is the identity after decryption.
    let mut security = Security::new(Scheme::Aes128, b"", b"o", true);
    let mut dict = security.dict().clone();
    dict.set("StmF", Object::name("Identity"));
    let mut b = PdfBuilder::new("1.6");
    b.object(1, 0, b"<</Type /Catalog /Pages 2 0 R>>");
    b.object(2, 0, b"<</Type /Pages /Kids [] /Count 0>>");
    b.stream(
        3,
        "/Filter [/Crypt] /DecodeParms [<</Name /Identity>>]",
        b"clear stream",
    );
    let title = security.encrypt_bytes((4, 0), b"secret title");
    let hex = to_hex(&title);
    b.object(4, 0, format!("<</Title <{hex}>>>").as_bytes());
    let mut encrypt = Vec::new();
    pdfc_core_write(&mut encrypt, &dict);
    b.object(5, 0, &encrypt);
    let id = to_hex(&FILE_ID);
    let xref = b.xref_table(&format!(
        "/Size 6 /Root 1 0 R /Info 4 0 R /Encrypt 5 0 R /ID [<{id}><{id}>]"
    ));
    let binding = b.finish(xref);
    let doc = Document::load(&binding).unwrap();
    assert!(doc.was_encrypted());
    assert_eq!(doc.decryption().unwrap().algorithm, None);
    assert_eq!(info_title(&doc), b"secret title");
    let stream = doc.get_object((3, 0)).unwrap().as_stream().unwrap();
    assert_eq!(&*stream.content, b"clear stream");
    assert_eq!(
        stream.decoded_content().unwrap().into_data().unwrap(),
        b"clear stream"
    );
}

#[test]
fn unsupported_and_malformed_encryption() {
    let plain = sample_document(1);
    let base = encrypt_document(&plain, Scheme::Rc4_128, b"pw", b"o", true);
    let doc = Document::load(&base).unwrap();
    assert!(doc.is_encrypted());

    let patch = |from: &[u8], to: &[u8]| {
        let mut bytes = base.clone();
        let at = bytes
            .windows(from.len())
            .position(|w| w == from)
            .unwrap_or_else(|| panic!("{:?} not found", String::from_utf8_lossy(from)));
        bytes.splice(at..at + from.len(), to.iter().copied());
        Document::load(&bytes).unwrap().into_owned()
    };
    // A public-key handler.
    let mut doc = patch(b"/Filter/Standard", b"/Filter/Adobe.PubSec");
    assert!(doc.is_encrypted());
    assert!(matches!(doc.decrypt(b"pw"), Err(Error::Unsupported(_))));
    // An unknown algorithm version.
    let mut doc = patch(b"/V 2", b"/V 9");
    assert!(matches!(doc.decrypt(b"pw"), Err(Error::Unsupported(_))));
    // An unknown revision.
    let mut doc = patch(b"/R 3", b"/R 7");
    assert!(matches!(doc.decrypt(b"pw"), Err(Error::Unsupported(_))));
    // Missing /R.
    let mut doc = patch(b"/R 3", b"/X 3");
    assert!(matches!(doc.decrypt(b"pw"), Err(Error::Decryption(_))));
    // V 5 with R 3 is inconsistent.
    let mut doc = patch(b"/V 2", b"/V 5");
    assert!(doc.decrypt(b"pw").is_err());

    // Revision 6 with a truncated /U.
    let r6 = encrypt_document(&plain, Scheme::Aes256, b"pw", b"o", true);
    let mut doc = Document::load(&r6).unwrap();
    let encrypt = doc.objects.keys().next_back().copied().unwrap();
    assert!(doc.get_dictionary(encrypt).unwrap().has(b"UE"));
    // Rebuild the file with /U cut to 20 bytes.
    let dict = doc.get_dictionary_mut(encrypt).unwrap();
    dict.set("U", Object::String(vec![1; 20], StringFormat::Hexadecimal));
    let binding = doc.save();
    let mut reopened = Document::load(&binding).unwrap();
    assert!(matches!(reopened.decrypt(b"pw"), Err(Error::Decryption(_))));
}

#[test]
fn revision_6_hash_matches_its_definition() {
    // Algorithm 2.B always runs at least 64 rounds and returns 32 bytes;
    // different salts and user data change the result.
    let a = hash_2b(b"password", b"saltsalt", &[]);
    let b = hash_2b(b"password", b"saltsalT", &[]);
    let c = hash_2b(b"password", b"saltsalt", &[0; 48]);
    assert_ne!(a, b);
    assert_ne!(a, c);
    assert_eq!(a, hash_2b(b"password", b"saltsalt", &[]));
}

#[test]
fn decryption_info_reports_password_kind_algorithm_and_revision() {
    let plain = sample_document(1);
    let unencrypted = plain.save();
    assert_eq!(Document::load(&unencrypted).unwrap().decryption(), None);

    let cases = [
        (EncryptionAlgorithm::Rc4_40, 2_u8),
        (EncryptionAlgorithm::Rc4_128, 3),
        (EncryptionAlgorithm::Aes128, 4),
        (EncryptionAlgorithm::Aes256, 6),
    ];
    for (algorithm, expected_revision) in cases {
        let settings = EncryptionSettings {
            algorithm,
            user_password: b"user".to_vec(),
            owner_password: b"owner".to_vec(),
            permissions: Permissions::ALL,
            encrypt_metadata: true,
            seed: Some(b"decryption-info-seed".to_vec()),
            integrity_check: false,
        };
        let bytes = plain.save_encrypted(&settings).unwrap();

        let user_doc = Document::load_with(
            &bytes,
            &LoadOptions {
                password: b"user".to_vec(),
                ..LoadOptions::default()
            },
        )
        .unwrap();
        assert_eq!(
            user_doc.decryption(),
            Some(DecryptionInfo {
                password: PasswordKind::User,
                revision: expected_revision,
                permissions: Permissions::ALL,
                algorithm: Some(algorithm),
                encrypt_metadata: true,
            }),
            "{algorithm:?}"
        );

        let owner_doc = Document::load_with(
            &bytes,
            &LoadOptions {
                password: b"owner".to_vec(),
                ..LoadOptions::default()
            },
        )
        .unwrap();
        assert_eq!(
            owner_doc.decryption().unwrap().password,
            PasswordKind::Owner,
            "{algorithm:?}"
        );

        let empty_user_settings = EncryptionSettings {
            user_password: Vec::new(),
            ..settings
        };
        let empty_user_bytes = plain.save_encrypted(&empty_user_settings).unwrap();
        let empty_user_doc = Document::load(&empty_user_bytes).unwrap();
        assert_eq!(
            empty_user_doc.decryption().unwrap().password,
            PasswordKind::User,
            "{algorithm:?}"
        );
    }
}

#[test]
fn decryption_info_reports_permissions_for_r4_and_r6() {
    let plain = sample_document(1);
    let restricted = Permissions {
        modify: false,
        copy: false,
        ..Permissions::ALL
    };
    for algorithm in [EncryptionAlgorithm::Aes128, EncryptionAlgorithm::Aes256] {
        let settings = EncryptionSettings {
            algorithm,
            user_password: b"user".to_vec(),
            owner_password: b"owner".to_vec(),
            permissions: restricted,
            encrypt_metadata: false,
            seed: Some(b"perms-seed".to_vec()),
            integrity_check: false,
        };
        let bytes = plain.save_encrypted(&settings).unwrap();
        let doc = Document::load_with(
            &bytes,
            &LoadOptions {
                password: b"user".to_vec(),
                ..LoadOptions::default()
            },
        )
        .unwrap();
        let info = doc.decryption().unwrap();
        assert_eq!(info.permissions, restricted, "{algorithm:?}");
        assert!(!info.encrypt_metadata, "{algorithm:?}");
    }
}

#[test]
fn decrypt_with_handles_wrong_password_retry_and_decode_limit() {
    let plain = sample_document(1);
    let settings = EncryptionSettings {
        algorithm: EncryptionAlgorithm::Aes256,
        user_password: b"user".to_vec(),
        owner_password: b"owner".to_vec(),
        permissions: Permissions::ALL,
        encrypt_metadata: true,
        seed: Some(b"decrypt-with-seed".to_vec()),
        integrity_check: false,
    };
    let bytes = plain.save_modern_encrypted(&settings).unwrap();

    let mut doc = Document::load(&bytes).unwrap();
    assert!(doc.is_encrypted());
    assert_eq!(doc.decryption(), None);

    assert!(matches!(
        doc.decrypt_with(b"wrong", &LoadOptions::default()),
        Err(Error::Decryption(_))
    ));
    assert!(doc.is_encrypted());
    assert_eq!(doc.decryption(), None);

    doc.decrypt_with(b"user", &LoadOptions::default()).unwrap();
    assert!(!doc.is_encrypted());
    assert_eq!(doc.decryption().unwrap().password, PasswordKind::User);

    let mut limited = Document::load(&bytes).unwrap();
    let options = LoadOptions {
        max_total_decode: 0,
        ..LoadOptions::default()
    };
    assert!(matches!(
        limited.decrypt_with(b"user", &options),
        Err(Error::Limit(_))
    ));
}
