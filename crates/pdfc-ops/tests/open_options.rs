//! Integration tests for bounded opt-in opening (`open_bounded_with`),
//! encrypted saving (`save_encrypted`) and `repair`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{PageSpec, content_text, dict, finish, flat_document, flat_pdf, int_array, name};
use pdfc_core::{
    CertificateEncryption, Document, EncryptionAlgorithm, EncryptionSettings, Object, PasswordKind,
    Permissions, StringFormat, XrefRecovery,
};
use pdfc_ops::OpsError;
use pdfc_ops::doc::{
    self, OpenOptions, PASSWORD_BYTES_MAX, RepairOptions, SIGNATURES_MAX, SignaturePolicy,
    open_bounded, open_bounded_with, repair, rewrite_cost, save_encrypted,
};

const ALL_ALGORITHMS: [EncryptionAlgorithm; 4] = [
    EncryptionAlgorithm::Rc4_40,
    EncryptionAlgorithm::Rc4_128,
    EncryptionAlgorithm::Aes128,
    EncryptionAlgorithm::Aes256,
];

fn two_page_doc() -> Document<'static> {
    let pages = [
        PageSpec::new(content_text("t", 1), [0, 0, 612, 792], None),
        PageSpec::new(content_text("t", 2), [0, 0, 612, 792], None),
    ];
    flat_document("1.7", &pages)
}

fn encrypted(algorithm: EncryptionAlgorithm, user: &[u8], owner: &[u8]) -> Vec<u8> {
    let doc = two_page_doc();
    let settings = EncryptionSettings {
        algorithm,
        user_password: user.to_vec(),
        owner_password: owner.to_vec(),
        permissions: Permissions::ALL,
        encrypt_metadata: true,
        seed: Some(b"ops-open-options-seed".to_vec()),
        integrity_check: false,
    };
    doc.save_modern_encrypted(&settings).unwrap()
}

fn rebuilt() -> Vec<u8> {
    let bytes = flat_pdf("t", "1.7", 2);
    let at = bytes
        .windows(b"startxref".len())
        .rposition(|w| w == b"startxref")
        .unwrap()
        + b"startxref".len();
    let mut out = bytes[..at].to_vec();
    out.extend_from_slice(b"\n999999999\n%%EOF\n");
    let loaded = Document::load(&out).unwrap();
    assert!(matches!(
        loaded.xref_recovery,
        Some(XrefRecovery::Rebuilt { .. })
    ));
    out
}

fn shift_xref_entry_offset(bytes: &[u8], number: usize) -> Vec<u8> {
    let table = bytes
        .windows(b"\nxref\n".len())
        .rposition(|w| w == b"\nxref\n")
        .unwrap()
        + 1;
    let mut lines = bytes[table..]
        .split(|&b| b == b'\n')
        .scan(table, |pos, line| {
            let start = *pos;
            *pos += line.len() + 1;
            Some(start..start + line.len())
        });
    lines.next(); // "xref"
    lines.next(); // "0 N"
    let line = lines.nth(number).unwrap();
    let old_offset: usize = std::str::from_utf8(&bytes[line.start..line.start + 10])
        .unwrap()
        .parse()
        .unwrap();
    let mut out = bytes.to_vec();
    let shifted = format!("{:010}", old_offset + 1);
    out[line.start..line.start + 10].copy_from_slice(shifted.as_bytes());
    out
}

fn repaired_entries() -> Vec<u8> {
    let doc = two_page_doc();
    let bytes = finish(&doc, false);
    let out = shift_xref_entry_offset(&bytes, 1);
    let loaded = Document::load(&out).unwrap();
    assert_eq!(
        loaded.xref_recovery,
        Some(XrefRecovery::RepairedEntries { repaired: 1 })
    );
    out
}

fn missing_object() -> Vec<u8> {
    let mut doc = two_page_doc();
    let first_page = doc.page_ids()[0];
    doc.get_dictionary_mut(first_page)
        .unwrap()
        .set("Annots", Object::Array(vec![Object::Reference((9, 0))]));
    let bytes = finish(&doc, false);
    // Shift object 1's offset by +1 so recovery runs, and add an in-use xref
    // entry for object 9 at a bogus offset where no object exists.
    let shifted = shift_xref_entry_offset(&bytes, 1);
    let trailer_at = shifted
        .windows(b"trailer".len())
        .rposition(|w| w == b"trailer")
        .unwrap();
    let mut out = shifted[..trailer_at].to_vec();
    out.extend_from_slice(b"9 1\n0000000009 00000 n \n");
    out.extend_from_slice(&shifted[trailer_at..]);
    let loaded = Document::load(&out).unwrap();
    assert_eq!(
        loaded.xref_recovery,
        Some(XrefRecovery::RepairedEntries { repaired: 1 })
    );
    assert!(!loaded.objects.contains_key(&(9, 0)));
    out
}

fn signed_doc(direct_value: bool) -> Document<'static> {
    let mut doc = two_page_doc();
    let first_page = doc.page_ids()[0];
    let sig_dict = dict([
        ("Type", name("Sig")),
        ("Filter", name("Adobe.PPKLite")),
        ("ByteRange", int_array(&[0, 10, 20, 30])),
        (
            "Contents",
            Object::String(vec![0], StringFormat::Hexadecimal),
        ),
    ]);
    let (v_obj, perms_sig) = if direct_value {
        (Object::Dictionary(sig_dict), None)
    } else {
        let s_id = doc.add_object(sig_dict);
        (Object::Reference(s_id), Some(s_id))
    };
    let field = doc.add_object(dict([
        ("FT", name("Sig")),
        ("T", Object::string_literal("s")),
        ("V", v_obj),
        ("Type", name("Annot")),
        ("Subtype", name("Widget")),
        ("Rect", int_array(&[0, 0, 0, 0])),
    ]));
    doc.get_dictionary_mut(first_page)
        .unwrap()
        .set("Annots", Object::Array(vec![Object::Reference(field)]));
    let root = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
    let catalog = doc.get_dictionary_mut(root).unwrap();
    catalog.set(
        "AcroForm",
        Object::Dictionary(dict([
            ("Fields", Object::Array(vec![Object::Reference(field)])),
            ("SigFlags", Object::Integer(3)),
        ])),
    );
    if let Some(s_id) = perms_sig {
        catalog.set(
            "Perms",
            Object::Dictionary(dict([("DocMDP", Object::Reference(s_id))])),
        );
    }
    doc
}

fn signed() -> Vec<u8> {
    signed_doc(false).save()
}

fn first_page_content_bytes(doc: &Document<'_>) -> Vec<u8> {
    let page = doc.page_ids()[0];
    let mut out = Vec::new();
    for id in doc::content_ids(doc, page) {
        let stream = doc.get_object(id).unwrap().as_stream().unwrap();
        out.extend_from_slice(&doc::decode_strict(stream, 1 << 20).unwrap());
    }
    out
}

#[test]
fn defaults_unchanged() {
    let cases: [(&str, Vec<u8>, OpsError); 5] = [
        (
            "encrypted empty user password",
            encrypted(EncryptionAlgorithm::Aes256, b"", b"o"),
            OpsError::Unsupported("encrypted or recovered PDF"),
        ),
        (
            "encrypted user password",
            encrypted(EncryptionAlgorithm::Aes256, b"u", b"o"),
            OpsError::Unsupported("encrypted or recovered PDF"),
        ),
        (
            "rebuilt",
            rebuilt(),
            OpsError::Unsupported("encrypted or recovered PDF"),
        ),
        (
            "repaired_entries",
            repaired_entries(),
            OpsError::Unsupported("encrypted or recovered PDF"),
        ),
        ("signed", signed(), OpsError::Unsupported("signed PDF")),
    ];

    for (label, bytes, expected) in cases {
        let err_bounded = open_bounded(&bytes).unwrap_err();
        let err_default = open_bounded_with(&bytes, &OpenOptions::default()).unwrap_err();
        assert_eq!(err_bounded, expected, "{label}");
        assert_eq!(err_default, err_bounded, "{label}");
    }
}

#[test]
fn password_open_edit_and_save_all_algorithms() {
    for algorithm in ALL_ALGORITHMS {
        let bytes = encrypted(algorithm, b"u", b"o");

        let user_opened = open_bounded_with(
            &bytes,
            &OpenOptions {
                password: Some(b"u"),
                ..OpenOptions::default()
            },
        )
        .unwrap();
        let info = user_opened.report.encryption.unwrap();
        assert_eq!(info.password, PasswordKind::User, "{algorithm:?}");
        assert_eq!(info.algorithm, Some(algorithm), "{algorithm:?}");

        let owner_opened = open_bounded_with(
            &bytes,
            &OpenOptions {
                password: Some(b"o"),
                ..OpenOptions::default()
            },
        )
        .unwrap();
        assert_eq!(
            owner_opened.report.encryption.unwrap().password,
            PasswordKind::Owner,
            "{algorithm:?}"
        );

        let wrong = open_bounded_with(
            &bytes,
            &OpenOptions {
                password: Some(b"x"),
                ..OpenOptions::default()
            },
        )
        .unwrap_err();
        assert_eq!(wrong, OpsError::Password, "{algorithm:?}");

        let none = open_bounded_with(&bytes, &OpenOptions::default()).unwrap_err();
        assert_eq!(
            none,
            OpsError::Unsupported("encrypted or recovered PDF"),
            "{algorithm:?}"
        );

        let mut doc = user_opened.document;
        let first_page = doc.page_ids()[0];
        doc.get_dictionary_mut(first_page)
            .unwrap()
            .set("Rotate", Object::Integer(90));

        let plain_saved = doc::save(&doc);
        let plain_reopened = open_bounded(&plain_saved).unwrap();
        let p0 = plain_reopened.page_ids()[0];
        assert_eq!(
            plain_reopened
                .get_dictionary(p0)
                .unwrap()
                .get(b"Rotate")
                .unwrap()
                .as_i64()
                .unwrap(),
            90,
            "{algorithm:?}"
        );

        let reencrypted = save_encrypted(&doc, &EncryptionSettings::aes256(b"n", b"n2")).unwrap();
        assert_eq!(
            open_bounded(&reencrypted).unwrap_err(),
            OpsError::Unsupported("encrypted or recovered PDF"),
            "{algorithm:?}"
        );
        let re_opened = open_bounded_with(
            &reencrypted,
            &OpenOptions {
                password: Some(b"n"),
                ..OpenOptions::default()
            },
        )
        .unwrap();
        let p0 = re_opened.document.page_ids()[0];
        assert_eq!(
            re_opened
                .document
                .get_dictionary(p0)
                .unwrap()
                .get(b"Rotate")
                .unwrap()
                .as_i64()
                .unwrap(),
            90,
            "{algorithm:?}"
        );
    }
}

#[test]
fn password_length_limits() {
    let bytes = encrypted(EncryptionAlgorithm::Aes256, b"u", b"o");
    let at_limit = vec![b'a'; PASSWORD_BYTES_MAX];
    let over_limit = vec![b'a'; PASSWORD_BYTES_MAX + 1];

    assert_eq!(
        open_bounded_with(
            &bytes,
            &OpenOptions {
                password: Some(&at_limit),
                ..OpenOptions::default()
            },
        )
        .unwrap_err(),
        OpsError::Password
    );
    assert_eq!(
        open_bounded_with(
            &bytes,
            &OpenOptions {
                password: Some(&over_limit),
                ..OpenOptions::default()
            },
        )
        .unwrap_err(),
        OpsError::Limit("password")
    );
}

#[test]
fn empty_user_password_requires_explicit_empty_slice() {
    let bytes = encrypted(EncryptionAlgorithm::Aes256, b"", b"o");
    assert_eq!(
        open_bounded_with(&bytes, &OpenOptions::default()).unwrap_err(),
        OpsError::Unsupported("encrypted or recovered PDF")
    );
    let opened = open_bounded_with(
        &bytes,
        &OpenOptions {
            password: Some(b""),
            ..OpenOptions::default()
        },
    )
    .unwrap();
    assert_eq!(
        opened.report.encryption.unwrap().password,
        PasswordKind::User
    );
}

#[test]
fn recovered_documents_open_with_opt_in() {
    let opts = OpenOptions {
        allow_recovered: true,
        ..OpenOptions::default()
    };

    let rebuilt_bytes = rebuilt();
    let opened = open_bounded_with(&rebuilt_bytes, &opts).unwrap();
    assert!(matches!(
        opened.report.recovery,
        Some(XrefRecovery::Rebuilt { .. })
    ));
    assert_eq!(opened.document.page_ids().len(), 2);

    let repaired_bytes = repaired_entries();
    let opened = open_bounded_with(&repaired_bytes, &opts).unwrap();
    assert_eq!(
        opened.report.recovery,
        Some(XrefRecovery::RepairedEntries { repaired: 1 })
    );

    let missing_bytes = missing_object();
    let opened = open_bounded_with(&missing_bytes, &opts).unwrap();
    assert_eq!(opened.report.missing_objects, 1);
    let first_page = opened.document.page_ids()[0];
    let annots = opened
        .document
        .get_dictionary(first_page)
        .unwrap()
        .get(b"Annots")
        .unwrap()
        .as_array()
        .unwrap();
    assert_eq!(annots[0], Object::Null);
    let saved = doc::save(&opened.document);
    assert_eq!(open_bounded(&saved).unwrap().page_ids().len(), 2);
}

#[test]
fn repair_produces_clean_output_for_recovered_encrypted_and_clean_files() {
    let source = two_page_doc();
    let expected_pages = source.page_ids().len();
    let expected_first_content = first_page_content_bytes(&source);

    for (label, bytes) in [
        ("rebuilt", rebuilt()),
        ("repaired_entries", repaired_entries()),
        ("missing_object", missing_object()),
    ] {
        let repaired = repair(&bytes, &RepairOptions::default()).unwrap();
        let reopened = open_bounded(&repaired.bytes).unwrap();
        assert_eq!(reopened.xref_section_count, 1, "{label}");
        assert_eq!(reopened.xref_recovery, None, "{label}");
        assert_eq!(reopened.page_ids().len(), expected_pages, "{label}");
        assert_eq!(
            first_page_content_bytes(&reopened),
            expected_first_content,
            "{label}"
        );
    }

    let enc = encrypted(EncryptionAlgorithm::Aes256, b"u", b"o");
    let decrypted_repair = repair(
        &enc,
        &RepairOptions {
            password: Some(b"u"),
            ..RepairOptions::default()
        },
    )
    .unwrap();
    assert_eq!(
        open_bounded(&decrypted_repair.bytes)
            .unwrap()
            .page_ids()
            .len(),
        expected_pages
    );

    let reencrypted_repair = repair(
        &enc,
        &RepairOptions {
            password: Some(b"u"),
            encrypt: Some(EncryptionSettings::aes256(b"n", b"")),
            ..RepairOptions::default()
        },
    )
    .unwrap();
    assert_eq!(
        open_bounded(&reencrypted_repair.bytes).unwrap_err(),
        OpsError::Unsupported("encrypted or recovered PDF")
    );
    let reopened = open_bounded_with(
        &reencrypted_repair.bytes,
        &OpenOptions {
            password: Some(b"n"),
            ..OpenOptions::default()
        },
    )
    .unwrap();
    assert_eq!(reopened.document.page_ids().len(), expected_pages);

    // Repairing a clean file is idempotent.
    let clean = source.save();
    let once = repair(&clean, &RepairOptions::default()).unwrap();
    let twice = repair(&once.bytes, &RepairOptions::default()).unwrap();
    assert_eq!(
        open_bounded(&twice.bytes).unwrap().page_ids().len(),
        expected_pages
    );
}

#[test]
fn signatures_policy_reject_and_remove() {
    let signed_bytes = signed();
    assert_eq!(
        open_bounded_with(
            &signed_bytes,
            &OpenOptions {
                signatures: SignaturePolicy::Reject,
                ..OpenOptions::default()
            },
        )
        .unwrap_err(),
        OpsError::Unsupported("signed PDF")
    );

    let remove_opts = OpenOptions {
        signatures: SignaturePolicy::Remove,
        ..OpenOptions::default()
    };
    let opened = open_bounded_with(&signed_bytes, &remove_opts).unwrap();
    assert_eq!(opened.report.removed_signatures, 1);

    let catalog = opened.document.catalog().unwrap();
    assert!(!catalog.has(b"Perms"));
    let acro = opened
        .document
        .dereference(catalog.get(b"AcroForm").unwrap())
        .as_dict()
        .unwrap();
    assert!(!acro.has(b"SigFlags"));
    let field_ref = acro.get(b"Fields").unwrap().as_array().unwrap()[0]
        .as_reference()
        .unwrap();
    let field_dict = opened.document.get_dictionary(field_ref).unwrap();
    assert!(!field_dict.has(b"V"));
    rewrite_cost(&opened.document).unwrap();

    let repaired = repair(
        &signed_bytes,
        &RepairOptions {
            signatures: SignaturePolicy::Remove,
            ..RepairOptions::default()
        },
    )
    .unwrap();
    assert_eq!(open_bounded(&repaired.bytes).unwrap().page_ids().len(), 2);

    // Direct /V signature dictionary with no indirect S object also counts as 1.
    let direct_signed = signed_doc(true).save();
    let direct_opened = open_bounded_with(&direct_signed, &remove_opts).unwrap();
    assert_eq!(direct_opened.report.removed_signatures, 1);
    rewrite_cost(&direct_opened.document).unwrap();
}

#[test]
fn signature_count_limits() {
    let build = |count: usize| {
        let mut doc = two_page_doc();
        for _ in 0..count {
            doc.add_object(dict([("Type", name("Sig"))]));
        }
        doc.save()
    };

    let remove_opts = OpenOptions {
        signatures: SignaturePolicy::Remove,
        ..OpenOptions::default()
    };

    let at_limit = build(SIGNATURES_MAX);
    let opened = open_bounded_with(&at_limit, &remove_opts).unwrap();
    assert_eq!(opened.report.removed_signatures, SIGNATURES_MAX);

    let over_limit = build(SIGNATURES_MAX + 1);
    assert_eq!(
        open_bounded_with(&over_limit, &remove_opts).unwrap_err(),
        OpsError::Limit("signatures")
    );
}

#[test]
fn combined_encrypted_and_signed_repair() {
    let doc = signed_doc(false);
    let settings = EncryptionSettings {
        algorithm: EncryptionAlgorithm::Aes256,
        user_password: b"u".to_vec(),
        owner_password: b"o".to_vec(),
        permissions: Permissions::ALL,
        encrypt_metadata: true,
        seed: Some(b"combined-seed".to_vec()),
        integrity_check: false,
    };
    let bytes = doc.save_modern_encrypted(&settings).unwrap();

    let repaired = repair(
        &bytes,
        &RepairOptions {
            password: Some(b"u"),
            signatures: SignaturePolicy::Remove,
            encrypt: None,
        },
    )
    .unwrap();
    assert_eq!(repaired.report.removed_signatures, 1);
    assert_eq!(
        repaired.report.encryption.unwrap().password,
        PasswordKind::User
    );
    assert_eq!(open_bounded(&repaired.bytes).unwrap().page_ids().len(), 2);
}

// ----- AES-256 passwords are prepared (SASLprep) --------------------------------

fn aes256(user: &str, owner: &str) -> EncryptionSettings {
    EncryptionSettings {
        algorithm: EncryptionAlgorithm::Aes256,
        user_password: user.as_bytes().to_vec(),
        owner_password: owner.as_bytes().to_vec(),
        permissions: Permissions::ALL,
        encrypt_metadata: true,
        seed: Some(b"saslprep test".to_vec()),
        integrity_check: false,
    }
}

#[test]
fn aes256_password_opens_however_it_is_spelled() {
    // The same password typed three ways: plain, in full-width letters (as
    // an East Asian input method gives them), and with a soft hyphen that
    // a copy and paste can carry along.
    let spellings = [
        "pass1",
        "\u{FF50}\u{FF41}\u{FF53}\u{FF53}\u{FF11}",
        "pa\u{AD}ss1",
    ];
    for saved_with in spellings {
        let bytes = save_encrypted(&two_page_doc(), &aes256(saved_with, "owner")).unwrap();
        for typed in spellings {
            let doc = doc::open_with_password(&bytes, typed.as_bytes()).unwrap();
            assert_eq!(
                doc.page_ids().len(),
                2,
                "{saved_with:?} opened with {typed:?}"
            );
            let options = OpenOptions {
                password: Some(typed.as_bytes()),
                ..OpenOptions::default()
            };
            assert!(open_bounded_with(&bytes, &options).is_ok());
        }
        assert!(matches!(
            doc::open_with_password(&bytes, b"pass2"),
            Err(OpsError::Unsupported("wrong password"))
        ));
    }
}

#[test]
fn aes256_file_from_a_writer_that_does_not_prepare_still_opens() {
    // pdfc-core uses the bytes as given, like writers that skip the
    // preparation step. The password as typed is tried second.
    let typed = "\u{FF50}\u{FF41}\u{FF53}\u{FF53}\u{FF11}";
    let bytes = two_page_doc()
        .save_modern_encrypted(&aes256(typed, "owner"))
        .unwrap();
    assert!(doc::open_with_password(&bytes, typed.as_bytes()).is_ok());
    // The plain spelling is a different byte string for this file.
    assert!(doc::open_with_password(&bytes, b"pass1").is_err());
}

#[test]
fn aes256_refuses_a_password_it_cannot_prepare() {
    // A control character is prohibited output of the preparation.
    let result = save_encrypted(&two_page_doc(), &aes256("bell\u{7}", "owner"));
    assert!(matches!(result, Err(OpsError::Invalid(_))), "{result:?}");
    // A character newer than the preparation's tables passes through.
    let emoji = "key \u{1F511}";
    let bytes = save_encrypted(&two_page_doc(), &aes256(emoji, "owner")).unwrap();
    assert!(doc::open_with_password(&bytes, emoji.as_bytes()).is_ok());
    // Bytes that are not UTF-8 are used as given.
    let mut settings = aes256("x", "owner");
    settings.user_password = vec![0xFF, 0xFE, 0x41];
    let bytes = save_encrypted(&two_page_doc(), &settings).unwrap();
    assert!(doc::open_with_password(&bytes, &[0xFF, 0xFE, 0x41]).is_ok());
}

#[test]
fn older_algorithms_use_the_password_bytes_as_given() {
    let full_width = "\u{FF41}\u{FF11}";
    for algorithm in [EncryptionAlgorithm::Rc4_128, EncryptionAlgorithm::Aes128] {
        let settings = EncryptionSettings {
            algorithm,
            ..aes256(full_width, "owner")
        };
        let bytes = save_encrypted(&two_page_doc(), &settings).unwrap();
        assert!(doc::open_with_password(&bytes, full_width.as_bytes()).is_ok());
        assert!(
            doc::open_with_password(&bytes, b"a1").is_err(),
            "{algorithm:?}"
        );
    }
}

/// The test files of pdfc-core for certificates (see its `generate.py`).
fn for_certificates(name: &str) -> Vec<u8> {
    let folder = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../pdfc-core/tests/data/recipients/"
    );
    std::fs::read(format!("{folder}{name}")).unwrap()
}

#[test]
fn a_file_for_certificates_opens_with_one() {
    let file = for_certificates("old-rc2.pdf");
    let alice = for_certificates("alice.der");
    assert!(doc::open(&file).is_err());
    assert!(doc::open_with_password(&file, b"").is_err());
    let nobody = for_certificates("signer.der");
    let refused = doc::open_with_certificate(&file, &nobody, &mut |_| None);
    let reason = "the certificate is not among the recipients";
    assert!(matches!(refused, Err(OpsError::Unsupported(why)) if why == reason));
    // The container of this file has a key that anyone can guess.
    let mut keys = 0;
    let document = doc::open_with_certificate(&file, &alice, &mut |key| {
        assert_eq!(key.encrypted.len(), 256);
        keys += 1;
        Some((1..=16).collect())
    });
    let document = document.unwrap();
    assert_eq!((keys, document.page_ids().len()), (1, 1));

    // Nothing to decrypt.
    let plain = two_page_doc().save();
    let document = doc::open_with_certificate(&plain, &alice, &mut |_| None).unwrap();
    assert_eq!(document.page_ids().len(), 2);
}

#[test]
fn a_file_for_certificates_is_saved_with_its_extensions() {
    let alice = for_certificates("alice.der");
    let mut settings = CertificateEncryption::aes256(&[&alice]);
    settings.seed = Some(b"open options".to_vec());
    let mut document = two_page_doc();
    let first = doc::save_encrypted_for(&document, &settings).unwrap();
    assert!(Document::load(&first).unwrap().is_encrypted());

    settings.algorithm = EncryptionAlgorithm::Aes256Gcm;
    settings.integrity_check = true;
    let refused = doc::save_encrypted_for(&document, &settings);
    assert!(matches!(refused, Err(OpsError::Invalid(_))), "PDF 1.7");
    document.set_version("2.0").unwrap();
    let second = doc::save_encrypted_for(&document, &settings).unwrap();
    // What can be seen without the key keeps to the model.
    for file in [first, second] {
        let locked = Document::load(&file).unwrap();
        let report = pdfc_check::check(&locked, &pdfc_check::Options::default());
        assert!(report.still_encrypted);
        let errors: Vec<String> = report
            .findings
            .iter()
            .filter(|finding| finding.kind.severity() == pdfc_check::Severity::Error)
            // The catalog is in an object stream, which stays shut.
            .filter(|finding| finding.key != "Root")
            .map(|finding| format!("{finding:?}").chars().take(300).collect())
            .collect();
        assert!(errors.is_empty(), "{errors:#?}");
    }
}
