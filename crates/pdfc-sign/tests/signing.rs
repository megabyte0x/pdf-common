//! Signing through a signer of the caller's, timestamps and validation
//! data: every result is checked with the crate's own verifier.
//!
//! The crate makes no signatures, so the tests bring their own signer:
//! RSA with PKCS #1 v1.5 padding, on a small big-number routine below and
//! test keys made by `tools/gen_fixtures.py`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use std::path::PathBuf;

use pdfc_core::{
    Dictionary, Document, EncryptionAlgorithm, EncryptionSettings, Integrity, Object, ObjectId,
    Stream,
};
use pdfc_crypto::hash::HashAlgorithm;
use pdfc_sign::algorithm::SignatureScheme;
use pdfc_sign::attest::{
    LegalAttestation, UsageRights, legal_attestation, set_legal_attestation, usage_rights,
};
use pdfc_sign::changes::LaterChanges;
use pdfc_sign::encode::{self, SignerIdentity};
use pdfc_sign::field::{
    FieldLock, Locked, NewSignatureField, Seed, SeedCertificate, SeedKind, SeedTimestamp,
    SeedValues, SignaturePolicy, add_signature_field, signature_fields,
};
use pdfc_sign::pdf::{Report, VerifyOptions, signatures};
use pdfc_sign::revocation::RevocationStatus;
use pdfc_sign::signing::{
    SigningOptions, ValidationData, add_validation_data, prepare, prepare_visible, sign,
    sign_visible, timestamp_document,
};
use pdfc_sign::visible::{Look, Place, Visible, description};
use pdfc_sign::x509::Certificate;
use pdfc_sign::{PdfFile, SignError};

/// 2026-12-29 12:00 UTC, when the test certificates were made.
const NOW: i64 = 1_798_545_600;
const DAY: i64 = 86_400;

fn data(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|_| panic!("{}", path.display()))
}

// ----- a signer for the tests -------------------------------------------------

/// A number as 64-bit limbs, least significant first.
type Number = Vec<u64>;

fn from_hex(hex: &str) -> Number {
    let digits: Vec<u64> = hex
        .trim()
        .bytes()
        .rev()
        .map(|c| u64::from((c as char).to_digit(16).unwrap()))
        .collect();
    digits
        .chunks(16)
        .map(|chunk| chunk.iter().rev().fold(0, |limb, digit| limb << 4 | digit))
        .collect()
}

fn from_bytes(bytes: &[u8], limbs: usize) -> Number {
    let mut number = vec![0u64; limbs];
    for (index, byte) in bytes.iter().rev().enumerate() {
        number[index / 8] |= u64::from(*byte) << (index % 8 * 8);
    }
    number
}

fn to_bytes(number: &[u64]) -> Vec<u8> {
    number
        .iter()
        .rev()
        .flat_map(|limb| limb.to_be_bytes())
        .collect()
}

/// `a >= b` for numbers of the same length.
fn at_least(a: &[u64], b: &[u64]) -> bool {
    a.iter().rev().cmp(b.iter().rev()).is_ge()
}

fn subtract(a: &mut [u64], b: &[u64]) {
    let mut borrow = false;
    for (limb, other) in a.iter_mut().zip(b) {
        let (difference, first) = limb.overflowing_sub(*other);
        let (difference, second) = difference.overflowing_sub(u64::from(borrow));
        *limb = difference;
        borrow = first || second;
    }
}

/// Montgomery multiplication: `a * b / 2^(64 * limbs) mod modulus`.
fn multiply(a: &[u64], b: &[u64], modulus: &[u64], inverse: u64) -> Number {
    let limbs = modulus.len();
    let mut total = vec![0u64; limbs + 2];
    for &digit in a {
        let mut carry = 0u128;
        for index in 0..limbs {
            let sum = u128::from(total[index]) + u128::from(digit) * u128::from(b[index]) + carry;
            total[index] = sum as u64;
            carry = sum >> 64;
        }
        let sum = u128::from(total[limbs]) + carry;
        total[limbs] = sum as u64;
        total[limbs + 1] = (sum >> 64) as u64;

        let factor = total[0].wrapping_mul(inverse);
        let mut carry = (u128::from(total[0]) + u128::from(factor) * u128::from(modulus[0])) >> 64;
        for index in 1..limbs {
            let sum =
                u128::from(total[index]) + u128::from(factor) * u128::from(modulus[index]) + carry;
            total[index - 1] = sum as u64;
            carry = sum >> 64;
        }
        let sum = u128::from(total[limbs]) + carry;
        total[limbs - 1] = sum as u64;
        total[limbs] = total[limbs + 1] + (sum >> 64) as u64;
    }
    let overflow = total[limbs] != 0;
    total.truncate(limbs);
    if overflow || at_least(&total, modulus) {
        subtract(&mut total, modulus);
    }
    total
}

/// `base ^ exponent mod modulus`, for an odd modulus.
fn power(base: &[u64], exponent: &[u64], modulus: &[u64]) -> Number {
    let limbs = modulus.len();
    // -1 / modulus mod 2^64, by Newton's iteration.
    let mut inverse = 1u64;
    for _ in 0..6 {
        inverse = inverse.wrapping_mul(2u64.wrapping_sub(modulus[0].wrapping_mul(inverse)));
    }
    let inverse = inverse.wrapping_neg();
    // 2^(2 * 64 * limbs) mod modulus, by doubling.
    let mut squared_radix = vec![0u64; limbs];
    squared_radix[0] = 1;
    for _ in 0..2 * 64 * limbs {
        let carry = squared_radix[limbs - 1] >> 63;
        for index in (1..limbs).rev() {
            squared_radix[index] = squared_radix[index] << 1 | squared_radix[index - 1] >> 63;
        }
        squared_radix[0] <<= 1;
        if carry == 1 || at_least(&squared_radix, modulus) {
            subtract(&mut squared_radix, modulus);
        }
    }
    let mut one = vec![0u64; limbs];
    one[0] = 1;
    let base = multiply(base, &squared_radix, modulus, inverse);
    let mut result = multiply(&one, &squared_radix, modulus, inverse);
    for bit in (0..exponent.len() * 64).rev() {
        result = multiply(&result, &result, modulus, inverse);
        if exponent[bit / 64] >> (bit % 64) & 1 == 1 {
            result = multiply(&result, &base, modulus, inverse);
        }
    }
    multiply(&result, &one, modulus, inverse)
}

/// A test identity: a certificate and the RSA key that goes with it.
struct TestKey {
    certificate: Vec<u8>,
    modulus: Number,
    exponent: Number,
}

impl TestKey {
    fn load(certificate: &str, numbers: &str) -> Self {
        let numbers = String::from_utf8(data(numbers)).unwrap();
        let mut lines = numbers.lines();
        let modulus = from_hex(lines.next().unwrap());
        let mut exponent = from_hex(lines.next().unwrap());
        exponent.resize(modulus.len(), 0);
        Self {
            certificate: data(certificate),
            modulus,
            exponent,
        }
    }

    /// RSASSA-PKCS1-v1_5 with SHA-256 over `message` (RFC 8017 §8.2.1).
    fn sign(&self, message: &[u8]) -> Vec<u8> {
        const DIGEST_INFO: [u8; 19] = [
            0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02,
            0x01, 0x05, 0x00, 0x04, 0x20,
        ];
        let size = self.modulus.len() * 8;
        let digest = HashAlgorithm::Sha256.digest(message);
        let mut padded = vec![0xff; size];
        padded[0] = 0;
        padded[1] = 1;
        let tail = DIGEST_INFO.len() + digest.len();
        padded[size - tail - 1] = 0;
        padded[size - tail..size - digest.len()].copy_from_slice(&DIGEST_INFO);
        padded[size - digest.len()..].copy_from_slice(&digest);
        let padded = from_bytes(&padded, self.modulus.len());
        to_bytes(&power(&padded, &self.exponent, &self.modulus))
    }

    fn identity<'a>(&'a self, chain: &'a [&'a [u8]]) -> SignerIdentity<'a> {
        SignerIdentity {
            certificate: &self.certificate,
            chain,
            scheme: SignatureScheme::RsaPkcs1(HashAlgorithm::Sha256),
        }
    }
}

/// A timestamp token over `digest` at `time`, as a timestamp authority
/// would make it: `SignedData` that carries a `TSTInfo`.
fn timestamp_token(authority: &TestKey, hash: HashAlgorithm, digest: &[u8], time: &str) -> Vec<u8> {
    use encode::{element, integer, object_identifier, octet_string, sequence, set_of};
    const TST_INFO: &[u8] = &[
        0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x10, 0x01, 0x04,
    ];
    const SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02];
    const CONTENT_TYPE: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x03];
    const MESSAGE_DIGEST: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x04];
    const RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
    let sha256 = encode::digest_identifier(HashAlgorithm::Sha256).unwrap();
    let info = sequence(&[
        &integer(1),
        // A policy: 1.2.3.4.
        &object_identifier(&[0x2a, 0x03, 0x04]),
        &sequence(&[
            &encode::digest_identifier(hash).unwrap(),
            &octet_string(digest),
        ]),
        &integer(42),
        &element(0x18, time.as_bytes()),
    ]);
    let attribute =
        |kind: &[u8], value: &[u8]| sequence(&[&object_identifier(kind), &element(0x31, value)]);
    let attributes = set_of(
        0x31,
        vec![
            attribute(CONTENT_TYPE, &object_identifier(TST_INFO)),
            attribute(
                MESSAGE_DIGEST,
                &octet_string(&HashAlgorithm::Sha256.digest(&info)),
            ),
        ],
    );
    let signature = authority.sign(&attributes);
    let certificate = Certificate::parse(&authority.certificate).unwrap();
    let mut tagged = attributes.clone();
    tagged[0] = 0xa0;
    let signer = sequence(&[
        &integer(1),
        &sequence(&[certificate.issuer.raw, &element(0x02, certificate.serial)]),
        &sha256,
        &tagged,
        &sequence(&[&object_identifier(RSA), &[0x05, 0x00]]),
        &octet_string(&signature),
    ]);
    let signed = sequence(&[
        &integer(3),
        &element(0x31, &sha256),
        &sequence(&[
            &object_identifier(TST_INFO),
            &element(0xa0, &octet_string(&info)),
        ]),
        &element(0xa0, &authority.certificate),
        &element(0x31, &signer),
    ]);
    sequence(&[&object_identifier(SIGNED_DATA), &element(0xa0, &signed)])
}

// ----- the tests ----------------------------------------------------------------

struct Bench {
    signer: TestKey,
    authority: TestKey,
    intermediate: Vec<u8>,
    root: Vec<u8>,
}

impl Bench {
    fn new() -> Self {
        Self {
            signer: TestKey::load("signer.der", "signer.rsa.txt"),
            authority: TestKey::load("time-authority.der", "time-authority.rsa.txt"),
            intermediate: data("intermediate.der"),
            root: data("root.der"),
        }
    }

    fn sign(&self, file: &[u8], options: &SigningOptions<'_>) -> Result<Vec<u8>, SignError> {
        let chain = [self.intermediate.as_slice()];
        sign(
            file,
            options,
            &self.signer.identity(&chain),
            &mut |message| Ok(self.signer.sign(message)),
            None,
        )
    }

    fn verify(&self, file: &[u8], now: i64) -> Vec<Report> {
        let anchors = [Certificate::parse(&self.root).unwrap()];
        let options = VerifyOptions {
            anchors: &anchors,
            now: Some(now),
            ..VerifyOptions::default()
        };
        let document = Document::load(file).unwrap();
        signatures(&document)
            .iter()
            .map(|signature| signature.verify(file, &options))
            .collect()
    }
}

/// Keeps a signed file for a look with other verifiers.
fn keep(name: &str, file: &[u8]) {
    if let Ok(folder) = std::env::var("PDFC_SIGNED_OUT") {
        std::fs::write(PathBuf::from(folder).join(name), file).unwrap();
    }
}

#[test]
fn the_test_signer_signs() {
    // The signer of these tests against the crate's own verification.
    let bench = Bench::new();
    let certificate = Certificate::parse(&bench.signer.certificate).unwrap();
    let key = certificate.public_key.as_ref().unwrap();
    let scheme = SignatureScheme::RsaPkcs1(HashAlgorithm::Sha256);
    let signature = bench.signer.sign(b"a message");
    assert!(key.verify(&scheme, b"a message", &signature));
    assert!(!key.verify(&scheme, b"another message", &signature));
}

#[test]
fn a_signature_is_made_and_verifies() {
    let bench = Bench::new();
    let original = data("unsigned.pdf");
    let options = SigningOptions {
        signer_name: Some("Sam Signer"),
        reason: Some("Prüfung bestanden"),
        location: Some("Test bench"),
        contact_info: Some("sam@example.com"),
        time: Some(NOW),
        ..SigningOptions::default()
    };
    let signed = bench.sign(&original, &options).unwrap();
    keep("signed.pdf", &signed);
    assert!(
        signed.starts_with(&original),
        "the original bytes are untouched"
    );

    let document = Document::load(&signed).unwrap();
    assert!(document.xref_recovery.is_none());
    let found = signatures(&document);
    assert_eq!(found.len(), 1);
    let signature = &found[0];
    assert_eq!(signature.field_name.as_deref(), Some("Signature1"));
    assert_eq!(signature.name.as_deref(), Some("Sam Signer"));
    assert_eq!(signature.reason.as_deref(), Some("Prüfung bestanden"));
    assert_eq!(signature.location.as_deref(), Some("Test bench"));
    assert_eq!(signature.contact_info.as_deref(), Some("sam@example.com"));
    assert_eq!(signature.claimed_time, Some(NOW));
    assert_eq!(signature.certification, None);
    assert!(!signature.is_timestamp);

    let report = &bench.verify(&signed, NOW)[0];
    assert!(report.covers_whole_file(), "{:?}", report.integrity);
    assert!(report.trust.as_ref().unwrap().is_ok(), "{:?}", report.trust);
    assert!(
        report
            .signer
            .as_ref()
            .unwrap()
            .subject
            .contains("CN=Sam Signer")
    );
    assert_eq!(report.digest, Some(HashAlgorithm::Sha256));
    assert!(!report.weak);

    // One changed byte anywhere outside the container is noticed.
    let mut changed = signed.clone();
    changed[20] ^= 1;
    if let Ok(document) = Document::load(&changed) {
        for signature in signatures(&document) {
            let anchors = [Certificate::parse(&bench.root).unwrap()];
            let options = VerifyOptions {
                anchors: &anchors,
                now: Some(NOW),
                ..VerifyOptions::default()
            };
            assert!(!signature.verify(&changed, &options).is_intact());
        }
    }
}

#[test]
fn files_with_cross_reference_streams_and_many_pages() {
    let bench = Bench::new();
    // A file that pdfc-core wrote with object streams.
    let unsigned = data("unsigned.pdf");
    let modern = Document::load(&unsigned).unwrap().save_modern();
    let signed = bench.sign(&modern, &SigningOptions::default()).unwrap();
    keep("signed-modern.pdf", &signed);
    assert!(signed.starts_with(&modern));
    let report = &bench.verify(&signed, NOW)[0];
    assert!(report.covers_whole_file(), "{:?}", report.integrity);
    assert!(report.trust.as_ref().unwrap().is_ok());
}

#[test]
fn a_second_signature_keeps_the_first() {
    let bench = Bench::new();
    let first = bench
        .sign(&data("unsigned.pdf"), &SigningOptions::default())
        .unwrap();
    // The same field name is taken.
    assert!(matches!(
        bench.sign(&first, &SigningOptions::default()),
        Err(SignError::Malformed(_))
    ));
    let options = SigningOptions {
        field_name: "Signature2",
        ..SigningOptions::default()
    };
    let second = bench.sign(&first, &options).unwrap();
    keep("signed-twice.pdf", &second);
    assert!(second.starts_with(&first));

    let reports = bench.verify(&second, NOW);
    assert_eq!(reports.len(), 2);
    assert!(reports[0].is_intact() && !reports[0].covers_whole_file());
    assert!(reports[1].covers_whole_file(), "{:?}", reports[1].integrity);
    let document = Document::load(&second).unwrap();
    let found = signatures(&document);
    assert_eq!(
        found[0].later_changes(&second, &document),
        Some(LaterChanges::FormFillingAndSigning)
    );
    assert_eq!(
        found[1].later_changes(&second, &document),
        Some(LaterChanges::None)
    );
}

#[test]
fn certification() {
    let bench = Bench::new();
    let options = SigningOptions {
        certification: Some(2),
        ..SigningOptions::default()
    };
    let certified = bench.sign(&data("unsigned.pdf"), &options).unwrap();
    keep("certified.pdf", &certified);
    let document = Document::load(&certified).unwrap();
    assert_eq!(signatures(&document)[0].certification, Some(2));
    assert!(bench.verify(&certified, NOW)[0].covers_whole_file());

    // Signing again is what permission 2 allows.
    let options = SigningOptions {
        field_name: "Approval",
        ..SigningOptions::default()
    };
    let approved = bench.sign(&certified, &options).unwrap();
    let document = Document::load(&approved).unwrap();
    let changes = signatures(&document)[0]
        .later_changes(&approved, &document)
        .unwrap();
    assert!(
        changes.allowed_by(2) && !changes.allowed_by(1),
        "{changes:?}"
    );

    // Only a first signature certifies, and only with a permission of 1 to 3.
    let again = SigningOptions {
        field_name: "Late",
        certification: Some(1),
        ..SigningOptions::default()
    };
    assert!(matches!(
        bench.sign(&certified, &again),
        Err(SignError::Malformed(_))
    ));
    let wrong = SigningOptions {
        certification: Some(4),
        ..SigningOptions::default()
    };
    assert!(matches!(
        bench.sign(&data("unsigned.pdf"), &wrong),
        Err(SignError::Malformed(_))
    ));
}

#[test]
fn an_empty_signature_field_is_filled_in() {
    let bench = Bench::new();
    let original = data("empty-signature-field.pdf");
    let options = SigningOptions {
        field_name: "Approval",
        ..SigningOptions::default()
    };
    let signed = bench.sign(&original, &options).unwrap();
    keep("signed-field.pdf", &signed);
    let document = Document::load(&signed).unwrap();
    let found = signatures(&document);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].field_name.as_deref(), Some("Approval"));
    assert!(bench.verify(&signed, NOW)[0].covers_whole_file());
    // No second field was added for it.
    let fields = document.catalog().unwrap().get(b"AcroForm").unwrap();
    let fields = document
        .dereference(fields)
        .as_dict()
        .unwrap()
        .get(b"Fields")
        .unwrap();
    let before = Document::load(&original).unwrap();
    let before_fields = before.catalog().unwrap().get(b"AcroForm").unwrap();
    let before_fields = before
        .dereference(before_fields)
        .as_dict()
        .unwrap()
        .get(b"Fields")
        .unwrap();
    assert_eq!(
        document.dereference(fields).as_array().unwrap().len(),
        before.dereference(before_fields).as_array().unwrap().len()
    );
    // A field that is not a signature field is not taken.
    let options = SigningOptions {
        field_name: "Name",
        ..SigningOptions::default()
    };
    assert!(matches!(
        bench.sign(&original, &options),
        Err(SignError::Malformed(_))
    ));
}

#[test]
fn a_signature_with_a_timestamp() {
    let bench = Bench::new();
    let chain = [bench.intermediate.as_slice()];
    let mut asked = None;
    let signed = sign(
        &data("unsigned.pdf"),
        &SigningOptions {
            time: Some(NOW),
            ..SigningOptions::default()
        },
        &bench.signer.identity(&chain),
        &mut |message| Ok(bench.signer.sign(message)),
        Some(&mut |hash, digest| {
            asked = Some((hash, digest.len()));
            Ok(timestamp_token(
                &bench.authority,
                hash,
                digest,
                "20261229120500Z",
            ))
        }),
    )
    .unwrap();
    keep("signed-timestamped.pdf", &signed);
    assert_eq!(asked, Some((HashAlgorithm::Sha256, 32)));

    // Judged a year later, when the signer's certificate has expired: the
    // timestamp fixes the time at five past twelve.
    let report = &bench.verify(&signed, NOW + 400 * DAY)[0];
    assert!(report.covers_whole_file(), "{:?}", report.integrity);
    let timestamp = report
        .timestamp
        .as_ref()
        .expect("a timestamp")
        .as_ref()
        .unwrap();
    assert_eq!(timestamp.time, NOW + 300);
    assert!(
        timestamp.trust.as_ref().unwrap().is_ok(),
        "{:?}",
        timestamp.trust
    );
    assert_eq!(report.judged_at, Some(NOW + 300));
    assert!(report.trust.as_ref().unwrap().is_ok(), "{:?}", report.trust);
}

#[test]
fn validation_data_and_a_document_timestamp() {
    let bench = Bench::new();
    let signed = bench
        .sign(&data("unsigned.pdf"), &SigningOptions::default())
        .unwrap();
    let week_later = NOW + 7 * DAY;
    assert_eq!(
        bench.verify(&signed, week_later)[0].revocation,
        Some(RevocationStatus::Unknown)
    );

    // The revocation lists go into the document.
    let (list, root_list) = (data("intermediate.crl"), data("root.crl"));
    let validation = ValidationData {
        certificates: &[bench.root.as_slice()],
        crls: &[list.as_slice(), root_list.as_slice()],
        ocsp_responses: &[],
    };
    let stored = add_validation_data(&signed, &validation).unwrap();
    keep("signed-validation-data.pdf", &stored);
    assert!(stored.starts_with(&signed) && stored.len() > signed.len());
    let report = &bench.verify(&stored, week_later)[0];
    assert!(report.is_intact());
    assert_eq!(report.revocation, Some(RevocationStatus::Good));
    // What the store holds is not added again.
    assert_eq!(add_validation_data(&stored, &validation).unwrap(), stored);

    // A document timestamp over all of it.
    let options = SigningOptions {
        field_name: "Timestamp1",
        ..SigningOptions::default()
    };
    let stamped = timestamp_document(
        &stored,
        &options,
        HashAlgorithm::Sha256,
        &mut |hash, digest| {
            Ok(timestamp_token(
                &bench.authority,
                hash,
                digest,
                "20270105120000Z",
            ))
        },
    )
    .unwrap();
    keep("signed-archive.pdf", &stamped);
    assert!(stamped.starts_with(&stored));
    let document = Document::load(&stamped).unwrap();
    let found = signatures(&document);
    assert_eq!(found.len(), 2);
    assert!(found[1].is_timestamp);
    let reports = bench.verify(&stamped, week_later);
    assert!(reports[0].is_intact());
    assert!(reports[1].covers_whole_file(), "{:?}", reports[1].integrity);
    assert_eq!(
        reports[1]
            .timestamp
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap()
            .time,
        week_later
    );
    // Neither the store nor the timestamp changes what the signer signed.
    assert_eq!(
        found[0].later_changes(&stamped, &document),
        Some(LaterChanges::ValidationData)
    );
}

#[test]
fn the_steps_one_by_one_and_what_is_refused() {
    let bench = Bench::new();
    let original = data("unsigned.pdf");
    let chain = [bench.intermediate.as_slice()];
    let identity = bench.signer.identity(&chain);

    // Prepare, hash, sign elsewhere, finish.
    let prepared = prepare(&original, &SigningOptions::default(), false).unwrap();
    let [zero, before, after, rest] = prepared.byte_range();
    assert_eq!(zero, 0);
    assert_eq!(after - before, 2 * 16_384 + 2);
    let digest = prepared.digest(HashAlgorithm::Sha256);
    let attributes = encode::signed_attributes(&identity, &digest).unwrap();
    let signature = bench.signer.sign(&attributes);
    let container = encode::signed_data(&identity, &attributes, &signature, None).unwrap();
    let signed = prepared.finish(&container).unwrap();
    assert_eq!(signed.len() as u64, after + rest);
    assert!(bench.verify(&signed, NOW)[0].covers_whole_file());

    // Too little room for the container.
    let small = SigningOptions {
        reserved: 256,
        ..SigningOptions::default()
    };
    assert!(matches!(
        bench.sign(&original, &small),
        Err(SignError::TooLarge(_))
    ));
    let none = SigningOptions {
        reserved: 0,
        ..SigningOptions::default()
    };
    assert!(matches!(
        bench.sign(&original, &none),
        Err(SignError::TooLarge(_))
    ));

    // A signer that fails, and a signature that is not the signer's.
    let failed = sign(
        &original,
        &SigningOptions::default(),
        &identity,
        &mut |_| Err(SignError::SignatureInvalid),
        None,
    );
    assert_eq!(failed.unwrap_err(), SignError::SignatureInvalid);
    let forged = sign(
        &original,
        &SigningOptions::default(),
        &identity,
        &mut |_| Ok(vec![7; 256]),
        None,
    )
    .unwrap();
    assert!(!bench.verify(&forged, NOW)[0].is_intact());

    // Broken hashes are not signed with.
    let weak = SignerIdentity {
        scheme: SignatureScheme::RsaPkcs1(HashAlgorithm::Sha1),
        ..identity
    };
    let mut called = false;
    let refused = sign(
        &original,
        &SigningOptions::default(),
        &weak,
        &mut |_| {
            called = true;
            Ok(Vec::new())
        },
        None,
    );
    assert!(matches!(refused, Err(SignError::Unsupported(_))) && !called);

    // Not a PDF, and an encrypted one.
    assert!(matches!(
        bench.sign(b"not a PDF", &SigningOptions::default()),
        Err(SignError::Malformed(_))
    ));
}

/// Signs every PDF of a folder (`PDFC_SIGN_CORPUS`) and verifies the
/// result; writes one line per file to `PDFC_SIGN_REPORT` and, with
/// `PDFC_SIGNED_OUT`, keeps the signed files. Does nothing without the
/// folder.
#[test]
fn folder_of_files_to_sign() {
    let (Ok(folder), Ok(report_path)) = (
        std::env::var("PDFC_SIGN_CORPUS"),
        std::env::var("PDFC_SIGN_REPORT"),
    ) else {
        return;
    };
    let bench = Bench::new();
    let mut paths: Vec<PathBuf> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    let mut lines = Vec::new();
    for path in paths {
        let Ok(file) = std::fs::read(&path) else {
            continue;
        };
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let options = SigningOptions {
            field_name: "PdfcTestSignature",
            ..SigningOptions::default()
        };
        let outcome = match bench.sign(&file, &options) {
            Err(error) => format!("refused\t{error:?}"),
            Ok(signed) => {
                assert!(signed.starts_with(&file), "{name}");
                let document = Document::load(&signed).unwrap_or_else(|_| panic!("{name}"));
                let found = signatures(&document);
                let ours = found
                    .iter()
                    .find(|signature| signature.field_name.as_deref() == Some("PdfcTestSignature"))
                    .unwrap_or_else(|| panic!("{name}: the signature is not found again"));
                let anchors = [Certificate::parse(&bench.root).unwrap()];
                let verify = VerifyOptions {
                    anchors: &anchors,
                    now: Some(NOW),
                    ..VerifyOptions::default()
                };
                let report = ours.verify(&signed, &verify);
                assert!(report.covers_whole_file(), "{name}: {:?}", report.integrity);
                assert!(document.xref_recovery.is_none(), "{name}");
                // Nothing but the signature was changed for the others.
                for other in found
                    .iter()
                    .filter(|signature| signature.object != ours.object)
                {
                    let changes = other.later_changes(&signed, &document);
                    assert!(
                        changes <= Some(LaterChanges::FormFillingAndSigning)
                            || changes == Some(LaterChanges::Other),
                        "{name}"
                    );
                }
                keep(&name, &signed);
                format!("signed\t{}", signed.len() - file.len())
            }
        };
        lines.push(format!("{name}\t{outcome}"));
    }
    std::fs::write(report_path, lines.join("\n") + "\n").unwrap();
}

// ----- signatures that show on a page -----------------------------------------

fn numbers<const N: usize>(values: [i64; N]) -> Object<'static> {
    Object::Array(values.map(Object::Integer).to_vec())
}

fn dict<const N: usize>(entries: [(&str, Object<'static>); N]) -> Dictionary<'static> {
    entries.into_iter().collect()
}

/// A document of `rotations.len()` empty pages, each with a rotation.
fn blank(rotations: &[i64]) -> Document<'static> {
    let mut doc = Document::with_version("1.7");
    let root = doc.new_object_id();
    let kids = rotations.iter().map(|&rotate| {
        let content = doc.add_object(Stream::new(Dictionary::new(), b"0 0 9 9 re f".to_vec()));
        let page = doc.add_object(dict([
            ("Type", Object::name("Page")),
            ("Parent", Object::Reference(root)),
            ("MediaBox", numbers([0, 0, 400, 300])),
            ("Rotate", Object::Integer(rotate)),
            ("Resources", Object::Dictionary(Dictionary::new())),
            ("Contents", Object::Reference(content)),
        ]));
        Object::Reference(page)
    });
    let kids: Vec<Object<'static>> = kids.collect();
    let count = Object::Integer(kids.len() as i64);
    let pages = dict([
        ("Type", Object::name("Pages")),
        ("Kids", Object::Array(kids)),
        ("Count", count),
    ]);
    doc.objects.insert(root, pages.into());
    let catalog = doc.add_object(dict([
        ("Type", Object::name("Catalog")),
        ("Pages", Object::Reference(root)),
    ]));
    doc.trailer.set("Root", catalog);
    doc
}

fn root_id(doc: &Document<'_>) -> ObjectId {
    doc.trailer.get(b"Root").unwrap().as_reference().unwrap()
}

impl Bench {
    fn show(
        &self,
        file: &[u8],
        options: &SigningOptions<'_>,
        visible: &Visible<'_>,
    ) -> Result<Vec<u8>, SignError> {
        let chain = [self.intermediate.as_slice()];
        sign_visible(
            file,
            options,
            visible,
            &self.signer.identity(&chain),
            &mut |message| Ok(self.signer.sign(message)),
            None,
        )
    }
}

/// What came after each signature of `file`.
fn changes(file: &[u8]) -> Vec<LaterChanges> {
    let doc = Document::load(file).unwrap();
    signatures(&doc)
        .iter()
        .map(|signature| signature.later_changes(file, &doc).unwrap())
        .collect()
}

fn field<'d>(doc: &'d Document<'_>, name: &str) -> &'d Dictionary<'d> {
    let form = doc.catalog().unwrap().get_deref(b"AcroForm", doc).unwrap();
    let fields = form.as_dict().unwrap().get_deref(b"Fields", doc).unwrap();
    let mut fields = fields.as_array().unwrap().iter();
    let found = fields.find_map(|field| {
        let field = doc.dereference(field).as_dict().unwrap();
        (field.get(b"T").unwrap().as_str().unwrap() == name.as_bytes()).then_some(field)
    });
    found.unwrap()
}

fn look<'d>(doc: &'d Document<'_>, name: &str) -> &'d Stream<'d> {
    let looks = field(doc, name).get(b"AP").unwrap().as_dict().unwrap();
    looks.get_deref(b"N", doc).unwrap().as_stream().unwrap()
}

fn drawn(doc: &Document<'_>, name: &str) -> String {
    match look(doc, name)
        .decode(&pdfc_core::DecodeOptions::default())
        .unwrap()
    {
        pdfc_core::Decoded::Data(data) => String::from_utf8_lossy(&data).into_owned(),
        pdfc_core::Decoded::Image { .. } => panic!("not an image"),
    }
}

const SPOT: Place = Place {
    page: 0,
    rect: [40.0, 40.0, 240.0, 100.0],
};

fn stated() -> SigningOptions<'static> {
    SigningOptions {
        signer_name: Some("Ada (Lovelace)"),
        reason: Some("Approval of the whole document in every part"),
        location: Some("Z\u{fc}rich"),
        time: Some(NOW),
        ..SigningOptions::default()
    }
}

#[test]
fn a_signature_shows_its_text_and_verifies() {
    let bench = Bench::new();
    let options = stated();
    let lines = description(&options);
    assert_eq!(lines[1], "Date: 2026-12-29 12:00:00 UTC");
    let file = blank(&[0, 90, 180, 270]).save();
    for (page, turned) in [(0, None), (1, Some(1)), (2, Some(0)), (3, Some(-1))] {
        let visible = Visible {
            place: Some(Place { page, ..SPOT }),
            look: Look::Text(&lines),
            tooltip: None,
        };
        let signed = bench.show(&file, &options, &visible).unwrap();
        keep(&format!("visible-text-{page}.pdf"), &signed);
        let report = &bench.verify(&signed, NOW)[0];
        assert!(report.is_intact(), "{report:?}");
        assert!(report.covers_whole_file());
        let doc = Document::load(&signed).unwrap();
        let shown = field(&doc, "Signature1");
        assert_eq!(shown.get(b"Rect").unwrap(), &numbers([40, 40, 240, 100]));
        assert_eq!(shown.get(b"F").unwrap(), &Object::Integer(132));
        assert_eq!(
            shown.get(b"TU").unwrap().as_str().unwrap(),
            b"Signature of Ada (Lovelace)"
        );
        let form = look(&doc, "Signature1");
        let matrix = form.dict.get_optional(b"Matrix").map(|matrix| {
            let matrix = matrix.as_array().unwrap();
            matrix[1].as_i64().unwrap()
        });
        assert_eq!(matrix, turned, "page {page}");
        // Upright: as wide as the reader sees the rectangle.
        let sides = if page % 2 == 1 { [60, 200] } else { [200, 60] };
        let sides = numbers([0, 0, sides[0], sides[1]]);
        assert_eq!(form.dict.get(b"BBox").unwrap(), &sides);
        let text = drawn(&doc, "Signature1");
        assert!(text.contains("\\(Lovelace\\)"), "{text}");
        assert!(text.contains("rich"));
        // The widget is on its page.
        let page = doc.get_dictionary(doc.page_ids()[page]).unwrap();
        let annotations = page.get(b"Annots").unwrap().as_array().unwrap();
        assert_eq!(annotations.len(), 1);
    }
}

#[test]
fn a_signature_shows_a_page_of_another_file() {
    let bench = Bench::new();
    // 300 wide and 400 high as it is displayed.
    let stamp = blank(&[90]).save();
    let visible = Visible {
        place: Some(SPOT),
        look: Look::Page {
            pdf: &stamp,
            page: 0,
        },
        tooltip: Some("Signature of the board"),
    };
    let file = blank(&[0]).save();
    let signed = bench.show(&file, &stated(), &visible).unwrap();
    keep("visible-page.pdf", &signed);
    assert!(bench.verify(&signed, NOW)[0].is_intact());
    let doc = Document::load(&signed).unwrap();
    // Scaled to the height of 60 and centred in the width of 200.
    assert_eq!(
        drawn(&doc, "Signature1"),
        "q 0.15 0 0 0.15 77.5 0 cm /Look Do Q"
    );
    let tooltip = field(&doc, "Signature1").get(b"TU").unwrap();
    assert_eq!(tooltip.as_str().unwrap(), b"Signature of the board");
    let form = look(&doc, "Signature1");
    let resources = form.dict.get(b"Resources").unwrap().as_dict().unwrap();
    let forms = resources.get(b"XObject").unwrap().as_dict().unwrap();
    let inner = forms.get_deref(b"Look", &doc).unwrap().as_stream().unwrap();
    assert!(inner.dict.has(b"BBox"));
    // No page came along with the look.
    let pages = doc
        .objects
        .values()
        .filter(|object| object.as_dict().is_ok_and(|dict| dict.has_type(b"Page")));
    assert_eq!(pages.count(), 1);
    for (pdf, page) in [(&b"no pdf"[..], 0), (&stamp, 1)] {
        let look = Look::Page { pdf, page };
        let visible = Visible { look, ..visible };
        let refused = prepare_visible(&file, &stated(), &visible).unwrap_err();
        assert!(matches!(refused, SignError::Malformed(_)), "{refused:?}");
    }
}

#[test]
fn an_empty_field_is_signed_where_it_stands() {
    let bench = Bench::new();
    let make = |rect: Object<'static>, split: bool| {
        let mut doc = blank(&[90]);
        let page = doc.page_ids()[0];
        let mut widget = dict([
            ("Type", Object::name("Annot")),
            ("Subtype", Object::name("Widget")),
            ("Rect", rect),
            ("P", Object::Reference(page)),
            // Invisible, hidden and not printed.
            ("F", Object::Integer(0b10_0011)),
        ]);
        let mut parts = dict([
            ("FT", Object::name("Sig")),
            ("T", Object::string_literal("Here")),
        ]);
        let (field, widget) = if split {
            let field = doc.new_object_id();
            widget.set("Parent", field);
            let widget = doc.add_object(widget);
            parts.set("Kids", Object::Array(vec![Object::Reference(widget)]));
            doc.objects.insert(field, parts.into());
            (field, widget)
        } else {
            for (key, value) in parts {
                widget.set(key, value);
            }
            let widget = doc.add_object(widget);
            (widget, widget)
        };
        let annotations = Object::Array(vec![Object::Reference(widget)]);
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("Annots", annotations);
        let form = dict([("Fields", Object::Array(vec![Object::Reference(field)]))]);
        let root = root_id(&doc);
        doc.get_dictionary_mut(root).unwrap().set("AcroForm", form);
        (doc.save(), widget)
    };
    let options = SigningOptions {
        field_name: "Here",
        ..stated()
    };
    let lines = description(&options);
    let visible = |place| Visible {
        place,
        look: Look::Text(&lines),
        tooltip: None,
    };
    for split in [false, true] {
        let (file, widget) = make(numbers([240, 40, 40, 100]), split);
        // Its own rectangle counts, not the place asked for.
        let elsewhere = Some(Place {
            rect: [0.0, 0.0, 9.0, 9.0],
            ..SPOT
        });
        for place in [None, elsewhere] {
            let signed = bench.show(&file, &options, &visible(place)).unwrap();
            assert!(bench.verify(&signed, NOW)[0].is_intact());
            let doc = Document::load(&signed).unwrap();
            let widget = doc.get_dictionary(widget).unwrap();
            assert_eq!(widget.get(b"F").unwrap(), &Object::Integer(4));
            let looks = widget.get(b"AP").unwrap().as_dict().unwrap();
            let look = looks.get_deref(b"N", &doc).unwrap().as_stream().unwrap();
            assert_eq!(look.dict.get(b"BBox").unwrap(), &numbers([0, 0, 60, 200]));
        }
        // A field without an area needs a place, on its own page.
        let (file, widget) = make(numbers([0, 0, 0, 0]), split);
        assert!(prepare_visible(&file, &options, &visible(None)).is_err());
        let signed = bench.show(&file, &options, &visible(Some(SPOT))).unwrap();
        let doc = Document::load(&signed).unwrap();
        let rect = doc.get_dictionary(widget).unwrap().get(b"Rect").unwrap();
        assert_eq!(rect, &numbers([40, 40, 240, 100]));
    }
}

#[test]
fn unusable_places_and_texts_are_refused() {
    let file = blank(&[0]).save();
    let options = stated();
    let lines = description(&options);
    let refused = |place: Option<Place>, lines: &[String]| {
        let look = Look::Text(lines);
        let visible = Visible {
            place,
            look,
            tooltip: None,
        };
        prepare_visible(&file, &options, &visible).unwrap_err()
    };
    let bad = [
        None,
        Some(Place { page: 1, ..SPOT }),
        Some(Place {
            rect: [0.0, 0.0, 0.5, 90.0],
            ..SPOT
        }),
        Some(Place {
            rect: [0.0, f64::NAN, 90.0, 90.0],
            ..SPOT
        }),
        Some(Place {
            rect: [0.0, 0.0, f64::INFINITY, 90.0],
            ..SPOT
        }),
    ];
    for place in bad {
        let error = refused(place, &lines);
        assert!(
            matches!(error, SignError::Malformed(_)),
            "{place:?}: {error:?}"
        );
    }
    let small = Place {
        rect: [0.0, 0.0, 20.0, 9.0],
        ..SPOT
    };
    assert!(matches!(
        refused(Some(small), &lines),
        SignError::TooLarge(_)
    ));
    let other = ["\u{4f60}\u{597d}".to_owned()];
    assert!(matches!(
        refused(Some(SPOT), &other),
        SignError::Unsupported(_)
    ));
}

/// A tagged document: `pages` pages with one paragraph each. With
/// `leaves`, its parent tree has a level below the root.
fn tagged(pages: usize, leaves: bool) -> Document<'static> {
    let mut doc = blank(&vec![0; pages]);
    let root = doc.new_object_id();
    let whole = doc.new_object_id();
    let ids = doc.page_ids();
    let mut nums = Vec::new();
    let mut kids = Vec::new();
    for (index, page) in ids.into_iter().enumerate() {
        let element = Object::Reference(doc.add_object(dict([
            ("Type", Object::name("StructElem")),
            ("S", Object::name("P")),
            ("P", Object::Reference(whole)),
            ("Pg", Object::Reference(page)),
            ("K", Object::Integer(0)),
        ])));
        let index = index as i64;
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("StructParents", index);
        let list = doc.add_object(Object::Array(vec![element.clone()]));
        nums.extend([Object::Integer(index), Object::Reference(list)]);
        kids.push(element);
    }
    let limits = numbers([0, pages as i64 - 1]);
    let mut tree = dict([("Nums", Object::Array(nums))]);
    if leaves {
        tree.set("Limits", limits);
        let leaf = Object::Reference(doc.add_object(tree));
        tree = dict([("Kids", Object::Array(vec![leaf]))]);
    }
    let tree = doc.add_object(tree);
    let whole_dict = dict([
        ("Type", Object::name("StructElem")),
        ("S", Object::name("Document")),
        ("P", Object::Reference(root)),
        ("K", Object::Array(kids)),
    ]);
    doc.objects.insert(whole, whole_dict.into());
    let root_dict = dict([
        ("Type", Object::name("StructTreeRoot")),
        ("K", Object::Reference(whole)),
        ("ParentTree", Object::Reference(tree)),
        ("ParentTreeNextKey", Object::Integer(pages as i64)),
    ]);
    doc.objects.insert(root, root_dict.into());
    let catalog = root_id(&doc);
    let catalog = doc.get_dictionary_mut(catalog).unwrap();
    catalog.set("StructTreeRoot", root);
    catalog.set("MarkInfo", dict([("Marked", Object::Boolean(true))]));
    doc
}

#[test]
fn a_visible_signature_in_a_tagged_document_gets_a_tag() {
    let bench = Bench::new();
    let lines = description(&stated());
    let visible = Visible {
        place: Some(Place { page: 1, ..SPOT }),
        look: Look::Text(&lines),
        tooltip: None,
    };
    for leaves in [false, true] {
        let file = tagged(2, leaves).save();
        let first = bench.show(&file, &stated(), &visible).unwrap();
        let second = SigningOptions {
            field_name: "Signature2",
            ..stated()
        };
        let place = Some(SPOT);
        let both = bench
            .show(&first, &second, &Visible { place, ..visible })
            .unwrap();
        keep(&format!("visible-tagged-{leaves}.pdf"), &both);
        let doc = Document::load(&both).unwrap();
        let root = doc.catalog().unwrap().get_deref(b"StructTreeRoot", &doc);
        let root = root.unwrap().as_dict().unwrap();
        let tree = root.get(b"ParentTree").unwrap();
        let entries = pdfc_ops::nametree::read_number_tree(&doc, tree);
        let keys: Vec<i64> = entries.iter().map(|(key, _)| *key).collect();
        assert_eq!(keys, [0, 1, 2]);
        assert_eq!(root.get(b"ParentTreeNextKey").unwrap(), &Object::Integer(3));
        let whole = root.get_deref(b"K", &doc).unwrap().as_dict().unwrap();
        let kids = whole.get(b"K").unwrap().as_array().unwrap();
        assert_eq!(kids.len(), 3);
        assert_eq!(kids[2], entries[2].1);
        let element = doc.dereference(&kids[2]).as_dict().unwrap();
        assert_eq!(element.get(b"S").unwrap(), &Object::name("Form"));
        let content = element.get(b"K").unwrap().as_dict().unwrap();
        let shown = content.get_deref(b"Obj", &doc).unwrap().as_dict().unwrap();
        assert_eq!(shown.get(b"T").unwrap().as_str().unwrap(), b"Signature1");
        assert_eq!(shown.get(b"StructParent").unwrap(), &Object::Integer(2));
        // Tags are left alone once a signature covers them.
        assert!(!field(&doc, "Signature2").has(b"StructParent"));
        // The first signature still holds, and the second is all that came
        // after it.
        let reports = bench.verify(&both, NOW);
        let later = changes(&both);
        assert_eq!(reports.len(), 2);
        assert!(reports.iter().all(Report::is_intact));
        assert_eq!(later[0], LaterChanges::FormFillingAndSigning);
        assert_eq!(later[1], LaterChanges::None);
    }
}

// ----- locks and seed values ----------------------------------------------------

/// A form with two text fields, `total` and `note.text`, and a signature
/// field `Boss` with `lock` and `seed`.
fn form(lock: Option<FieldLock>, seed: Option<SeedValues>) -> Vec<u8> {
    let mut doc = blank(&[0]);
    let page = doc.page_ids()[0];
    let text = |name: &str| {
        dict([
            ("Type", Object::name("Annot")),
            ("Subtype", Object::name("Widget")),
            ("FT", Object::name("Tx")),
            ("T", Object::string_literal(name)),
            ("Rect", numbers([10, 200, 90, 220])),
            ("P", Object::Reference(page)),
        ])
    };
    let total = doc.add_object(text("total"));
    let note = doc.new_object_id();
    let mut inner = text("text");
    inner.set("Parent", note);
    let inner = doc.add_object(inner);
    let kids = Object::Array(vec![Object::Reference(inner)]);
    let outer = dict([("T", Object::string_literal("note")), ("Kids", kids)]);
    doc.objects.insert(note, outer.into());
    let widgets = Object::Array(vec![Object::Reference(total), Object::Reference(inner)]);
    doc.get_dictionary_mut(page).unwrap().set("Annots", widgets);
    let fields = Object::Array(vec![Object::Reference(total), Object::Reference(note)]);
    let root = root_id(&doc);
    let root = doc.get_dictionary_mut(root).unwrap();
    root.set("AcroForm", dict([("Fields", fields)]));
    let field = NewSignatureField {
        name: "Boss",
        place: Some(SPOT),
        tooltip: Some("Signature of the boss"),
        lock,
        seed,
    };
    add_signature_field(&mut doc, &field).unwrap();
    doc.save()
}

/// Fills in the text field `name` in a new revision.
fn fill(file: &[u8], name: &str, value: &str) -> Vec<u8> {
    let mut doc = Document::load(file).unwrap();
    for object in doc.objects.values_mut() {
        if let Object::Dictionary(dict) = object
            && dict
                .get(b"T")
                .is_ok_and(|own| own.as_str().is_ok_and(|own| own == name.as_bytes()))
        {
            dict.set("V", Object::string_literal(value));
        }
    }
    doc.save_incremental(file).unwrap()
}

fn boss(options: &SigningOptions<'static>) -> SigningOptions<'static> {
    SigningOptions {
        field_name: "Boss",
        ..options.clone()
    }
}

fn broken(file: &[u8]) -> Vec<Vec<String>> {
    let doc = Document::load(file).unwrap();
    signatures(&doc)
        .iter()
        .map(|signature| signature.broken_locks(file, &doc))
        .collect()
}

#[test]
fn a_lock_is_applied_and_its_fields_are_watched() {
    let bench = Bench::new();
    let names = |names: &[&str]| {
        names
            .iter()
            .map(|&name| name.to_owned())
            .collect::<Vec<_>>()
    };
    let cases = [
        (Locked::All, names(&["total"]), names(&["note.text"])),
        (Locked::Only(names(&["total"])), names(&["total"]), vec![]),
        (
            Locked::Only(names(&["note"])),
            vec![],
            names(&["note.text"]),
        ),
        (Locked::AllBut(names(&["note"])), names(&["total"]), vec![]),
    ];
    for (index, (fields, total, note)) in cases.into_iter().enumerate() {
        let lock = FieldLock {
            fields: fields.clone(),
            permission: Some(2),
        };
        let file = form(Some(lock.clone()), None);
        let signed = bench.sign(&file, &boss(&stated())).unwrap();
        keep(&format!("lock-{index}.pdf"), &signed);
        assert!(bench.verify(&signed, NOW)[0].is_intact());
        let doc = Document::load(&signed).unwrap();
        let known = signature_fields(&doc);
        assert_eq!((known[0].name.as_str(), known[0].signed), ("Boss", true));
        assert_eq!(known[0].lock, Some(lock.clone()));
        assert_eq!(signatures(&doc)[0].field_lock(&doc), Some(lock));
        assert_eq!(broken(&signed), [names(&[])]);
        let filled = fill(&signed, "total", "7");
        keep(&format!("lock-{index}-filled.pdf"), &filled);
        assert_eq!(broken(&filled), [total], "{fields:?}");
        assert_eq!(
            broken(&fill(&signed, "text", "hello")),
            [note],
            "{fields:?}"
        );
        // Filled in and signed again: the lock is still broken.
        let again = bench.sign(&filled, &stated()).unwrap();
        assert_eq!(
            broken(&again)[0].contains(&"total".to_owned()),
            broken(&filled) != [names(&[])]
        );
        assert_eq!(broken(&again)[1], names(&[]));
    }
    // Without a lock nothing is watched.
    let signed = bench.sign(&form(None, None), &boss(&stated())).unwrap();
    assert_eq!(broken(&fill(&signed, "total", "7")), [names(&[])]);
}

#[allow(clippy::unnecessary_wraps)] // Every field it fills is optional.
fn must<T>(value: T) -> Option<Seed<T>> {
    Some(Seed {
        value,
        required: true,
    })
}

fn listed(values: &[&str]) -> Vec<String> {
    values.iter().map(|&value| value.to_owned()).collect()
}

#[test]
fn seed_values_come_back_as_they_were_written() {
    let bench = Bench::new();
    let certificate = SeedCertificate {
        subjects: must(vec![bench.signer.certificate.clone()]),
        issuers: Some(Seed {
            value: vec![bench.root.clone()],
            required: false,
        }),
        subject_names: must(vec![
            [("cn".to_owned(), "Zo\u{eb}".to_owned())]
                .into_iter()
                .collect(),
        ]),
        key_usages: must(listed(&["11XXXXXXX"])),
        policies: must(vec![vec![0x2a, 3, 4]]),
        url: Some("https://example.com/enrol".to_owned()),
        signature_policy: Some(SignaturePolicy {
            identifier: "1.3.6.1.4.1.32473.1".to_owned(),
            hash: vec![0x5a; 32],
            hash_algorithm: Some("SHA256".to_owned()),
            commitments: listed(&["1.2.840.113549.1.9.16.6.1"]),
        }),
    };
    let full = SeedValues {
        filter: must("Adobe.PPKLite".to_owned()),
        formats: must(listed(&["ETSI.CAdES.detached", "adbe.pkcs7.detached"])),
        digests: must(listed(&["SHA256", "SHA512"])),
        reasons: must(listed(&["Agreed", "Gepr\u{fc}ft"])),
        kind: Some(SeedKind::Certification(2)),
        timestamp: Some(SeedTimestamp {
            url: "https://example.com/time".to_owned(),
            required: true,
        }),
        attestations: Some(Seed {
            value: listed(&["No scripts"]),
            required: false,
        }),
        revocation: must(false),
        lock_document: must(None),
        appearance: Some(Seed {
            value: "Company seal".to_owned(),
            required: false,
        }),
        certificate: Some(certificate),
    };
    let nothing = SeedValues {
        kind: Some(SeedKind::Approval),
        // Required and empty: no reason may be given.
        reasons: must(vec![]),
        ..SeedValues::default()
    };
    let seeds = [full, nothing, SeedValues::default()];
    for (index, seed) in seeds.into_iter().enumerate() {
        let file = form(None, Some(seed.clone()));
        keep(&format!("seed-{index}.pdf"), &file);
        let doc = Document::load(&file).unwrap();
        let known = signature_fields(&doc);
        assert_eq!(known.len(), 1);
        assert!(!known[0].signed);
        assert_eq!(known[0].seed, Some(seed));
    }
}

#[test]
fn seed_values_bind_the_signer() {
    let bench = Bench::new();
    let other = data("time-authority.der");
    let subject = Certificate::parse(&bench.signer.certificate)
        .unwrap()
        .subject;
    let name = |value: &str| {
        let name = [("cn".to_owned(), value.to_owned())];
        vec![name.into_iter().collect()]
    };
    let own_name = subject.display_name().unwrap();
    let by = |certificate: SeedCertificate| SeedValues {
        certificate: Some(certificate),
        ..SeedValues::default()
    };
    let reason = SigningOptions {
        reason: Some("Agreed"),
        ..SigningOptions::default()
    };
    let certify = SigningOptions {
        certification: Some(2),
        ..SigningOptions::default()
    };
    let silent = SigningOptions::default();
    let seeds = SeedValues::default;
    // What is asked for, with a signature that keeps to it, if one can,
    // and one that does not.
    let cases = [
        (
            SeedValues {
                reasons: must(listed(&["Agreed"])),
                ..seeds()
            },
            Some(&reason),
            Some(&silent),
        ),
        (
            SeedValues {
                reasons: must(vec![]),
                ..seeds()
            },
            Some(&silent),
            Some(&reason),
        ),
        (
            SeedValues {
                kind: Some(SeedKind::Certification(2)),
                ..seeds()
            },
            Some(&certify),
            Some(&silent),
        ),
        (
            SeedValues {
                kind: Some(SeedKind::Approval),
                ..seeds()
            },
            Some(&silent),
            Some(&certify),
        ),
        (
            SeedValues {
                digests: must(listed(&["sha256"])),
                ..seeds()
            },
            Some(&silent),
            None,
        ),
        (
            SeedValues {
                digests: must(listed(&["SHA512"])),
                ..seeds()
            },
            None,
            Some(&silent),
        ),
        (
            SeedValues {
                formats: must(listed(&["adbe.pkcs7.detached"])),
                ..seeds()
            },
            None,
            Some(&silent),
        ),
        (
            SeedValues {
                filter: must("Other.Handler".to_owned()),
                ..seeds()
            },
            None,
            Some(&silent),
        ),
        (
            SeedValues {
                timestamp: Some(SeedTimestamp {
                    url: "https://example.com".to_owned(),
                    required: true,
                }),
                ..seeds()
            },
            None,
            Some(&silent),
        ),
        (
            by(SeedCertificate {
                subjects: must(vec![bench.signer.certificate.clone()]),
                ..SeedCertificate::default()
            }),
            Some(&silent),
            None,
        ),
        (
            by(SeedCertificate {
                subjects: must(vec![other.clone()]),
                ..SeedCertificate::default()
            }),
            None,
            Some(&silent),
        ),
        // The intermediate certificate comes along; the root signed it.
        (
            by(SeedCertificate {
                issuers: must(vec![bench.intermediate.clone()]),
                ..SeedCertificate::default()
            }),
            Some(&silent),
            None,
        ),
        (
            by(SeedCertificate {
                issuers: must(vec![other.clone(), bench.root.clone()]),
                ..SeedCertificate::default()
            }),
            Some(&silent),
            None,
        ),
        (
            by(SeedCertificate {
                issuers: must(vec![other]),
                ..SeedCertificate::default()
            }),
            None,
            Some(&silent),
        ),
        (
            by(SeedCertificate {
                subject_names: must(name(&own_name)),
                ..SeedCertificate::default()
            }),
            Some(&silent),
            None,
        ),
        (
            by(SeedCertificate {
                subject_names: must(name("Somebody else")),
                ..SeedCertificate::default()
            }),
            None,
            Some(&silent),
        ),
        (
            by(SeedCertificate {
                key_usages: must(listed(&["XXXXX1", "1"])),
                ..SeedCertificate::default()
            }),
            Some(&silent),
            None,
        ),
        (
            by(SeedCertificate {
                key_usages: must(listed(&["XXXXX1"])),
                ..SeedCertificate::default()
            }),
            None,
            Some(&silent),
        ),
    ];
    for (seed, fits, clashes) in cases {
        let file = form(None, Some(seed.clone()));
        if let Some(options) = fits {
            let options = SigningOptions {
                field_name: "Boss",
                ..options.clone()
            };
            let signed = bench.sign(&file, &options).unwrap();
            assert!(bench.verify(&signed, NOW)[0].is_intact());
        }
        if let Some(options) = clashes {
            let options = SigningOptions {
                field_name: "Boss",
                ..options.clone()
            };
            let refused = bench.sign(&file, &options).unwrap_err();
            assert!(
                matches!(refused, SignError::SeedValue(_)),
                "{seed:?}: {refused:?}"
            );
        }
    }
    // A wish does not bind.
    let wish = SeedValues {
        reasons: Some(Seed {
            value: listed(&["Agreed"]),
            required: false,
        }),
        ..seeds()
    };
    assert!(bench.sign(&form(None, Some(wish)), &boss(&silent)).is_ok());
}

#[test]
fn a_field_can_ask_for_the_whole_document_to_be_locked() {
    let bench = Bench::new();
    let seed = SeedValues {
        lock_document: must(Some(true)),
        ..SeedValues::default()
    };
    let signed = bench
        .sign(&form(None, Some(seed)), &boss(&stated()))
        .unwrap();
    let doc = Document::load(&signed).unwrap();
    let lock = signatures(&doc)[0].field_lock(&doc).unwrap();
    assert_eq!((lock.fields, lock.permission), (Locked::All, Some(1)));
    assert_eq!(broken(&fill(&signed, "total", "7")), [["total".to_owned()]]);
}

#[test]
fn unusable_signature_fields_are_refused() {
    let base = NewSignatureField {
        name: "New",
        place: None,
        tooltip: None,
        lock: None,
        seed: None,
    };
    let lock = |permission| {
        Some(FieldLock {
            fields: Locked::All,
            permission: Some(permission),
        })
    };
    let certified = |permission| {
        Some(SeedValues {
            kind: Some(SeedKind::Certification(permission)),
            ..SeedValues::default()
        })
    };
    let file = form(None, None);
    let bad = [
        NewSignatureField {
            name: "",
            ..base.clone()
        },
        NewSignatureField {
            name: "a.b",
            ..base.clone()
        },
        NewSignatureField {
            name: "total",
            ..base.clone()
        },
        NewSignatureField {
            name: "Boss",
            ..base.clone()
        },
        NewSignatureField {
            lock: lock(0),
            ..base.clone()
        },
        NewSignatureField {
            lock: lock(4),
            ..base.clone()
        },
        NewSignatureField {
            seed: certified(0),
            ..base.clone()
        },
        NewSignatureField {
            place: Some(Place { page: 1, ..SPOT }),
            ..base.clone()
        },
    ];
    for field in bad {
        let mut doc = Document::load(&file).unwrap();
        let before = doc.objects.len();
        let refused = add_signature_field(&mut doc, &field).unwrap_err();
        assert!(matches!(refused, SignError::Malformed(_)), "{field:?}");
        assert_eq!(doc.objects.len(), before, "{field:?}");
    }
    let mut doc = Document::load(&file).unwrap();
    add_signature_field(&mut doc, &base).unwrap();
    let names: Vec<String> = signature_fields(&doc).into_iter().map(|f| f.name).collect();
    assert_eq!(names, ["Boss", "New"]);
    // A field that is no signature field cannot be signed.
    let bench = Bench::new();
    let options = SigningOptions {
        field_name: "total",
        ..stated()
    };
    assert!(bench.sign(&file, &options).is_err());
}

const CIPHERS: [EncryptionAlgorithm; 5] = [
    EncryptionAlgorithm::Rc4_40,
    EncryptionAlgorithm::Rc4_128,
    EncryptionAlgorithm::Aes128,
    EncryptionAlgorithm::Aes256,
    EncryptionAlgorithm::Aes256Gcm,
];

fn locked_with(algorithm: EncryptionAlgorithm, user: &[u8]) -> EncryptionSettings {
    EncryptionSettings {
        algorithm,
        seed: Some(b"signing tests".to_vec()),
        ..EncryptionSettings::aes256(user, b"owner")
    }
}

#[test]
fn encrypted_files_are_signed() {
    let bench = Bench::new();
    let chain = [bench.intermediate.as_slice()];
    let anchors = [Certificate::parse(&bench.root).unwrap()];
    let verify = VerifyOptions {
        anchors: &anchors,
        now: Some(NOW),
        ..VerifyOptions::default()
    };
    let lines = ["Signed in confidence".to_owned()];
    let visible = Visible {
        place: Some(Place {
            page: 0,
            rect: [20.0, 20.0, 180.0, 80.0],
        }),
        look: Look::Text(&lines),
        tooltip: None,
    };
    for (index, algorithm) in CIPHERS.into_iter().enumerate() {
        for modern in [false, true] {
            let plain = blank(&[0]);
            let settings = locked_with(algorithm, b"user");
            let original = if modern {
                plain.save_modern_encrypted(&settings).unwrap()
            } else {
                plain.save_encrypted(&settings).unwrap()
            };
            let by = |bytes, password| PdfFile { bytes, password };
            let signed_by = |file: PdfFile<'_>, name| {
                let options = SigningOptions {
                    field_name: name,
                    reason: Some("Told to nobody"),
                    ..SigningOptions::default()
                };
                sign_visible(
                    file,
                    &options,
                    &visible,
                    &bench.signer.identity(&chain),
                    &mut |message| Ok(bench.signer.sign(message)),
                    None,
                )
            };
            for password in [b"".as_slice(), b"wrong"] {
                let refused = signed_by(by(&original, password), "First");
                assert_eq!(refused.unwrap_err(), SignError::Password);
            }
            let first = signed_by(by(&original, b"user"), "First").unwrap();
            let second = signed_by(by(&first, b"owner"), "Second").unwrap();
            let certificates = [bench.root.as_slice()];
            let data = ValidationData {
                certificates: &certificates,
                ..ValidationData::default()
            };
            let last = add_validation_data(by(&second, b"user"), &data).unwrap();
            assert!(last.starts_with(&second) && second.starts_with(&first));
            assert!(first.starts_with(&original));
            for secret in [&b"Told to nobody"[..], b"in confidence", b"pdfc test root"] {
                assert!(!last.windows(secret.len()).any(|bytes| bytes == secret));
            }
            keep(
                &format!("encrypted-{index}-{}.pdf", u8::from(modern)),
                &last,
            );

            let mut document = Document::load(&last).unwrap();
            document.decrypt(b"user").unwrap();
            assert_eq!(document.xref_recovery, None);
            let found = signatures(&document);
            assert_eq!(found.len(), 2);
            for signature in &found {
                let report = signature.verify(&last, &verify);
                assert_eq!(report.integrity, Ok(()), "{algorithm:?}");
                assert!(matches!(report.trust, Some(Ok(_))), "{algorithm:?}");
                assert_eq!(signature.reason.as_deref(), Some("Told to nobody"));
            }
            assert_eq!(
                found[0].later_changes(by(&last, b"user"), &document),
                Some(LaterChanges::FormFillingAndSigning)
            );
            assert_eq!(
                found[1].later_changes(by(&last, b"owner"), &document),
                Some(LaterChanges::ValidationData)
            );
            // Without the password the signed revision cannot be read.
            assert_eq!(
                found[1].later_changes(&last, &document),
                Some(LaterChanges::Other)
            );
        }
    }

    // Nothing to type: the bytes alone will do.
    let plain = blank(&[0]);
    let open = plain
        .save_encrypted(&locked_with(EncryptionAlgorithm::Aes256, b""))
        .unwrap();
    let signed = bench.sign(&open, &SigningOptions::default()).unwrap();
    assert!(bench.verify(&signed, NOW)[0].integrity.is_ok());
    // A code over the whole file and a signature would each have to cover
    // the other. Validation data can be added.
    let coded = EncryptionSettings {
        integrity_check: true,
        ..locked_with(EncryptionAlgorithm::Aes256, b"")
    };
    let coded = plain.save_encrypted(&coded).unwrap();
    assert!(matches!(
        bench.sign(&coded, &SigningOptions::default()),
        Err(SignError::Unsupported(_))
    ));
    let certificates = [bench.root.as_slice()];
    let data = ValidationData {
        certificates: &certificates,
        ..ValidationData::default()
    };
    let more = add_validation_data(&coded, &data).unwrap();
    keep("coded.pdf", &more);
    let document = Document::load(&more).unwrap();
    assert_eq!(document.integrity(&more), Integrity::Valid);
}

#[test]
fn usage_rights_are_read_and_legal_attestations_kept() {
    let mut doc = blank(&[0]);
    assert_eq!(usage_rights(&doc), None);
    assert_eq!(legal_attestation(&doc), None);

    let names = |items: &[&'static str]| {
        Object::Array(items.iter().map(|item| Object::name(*item)).collect())
    };
    let parameters = doc.add_object(dict([
        ("Type", Object::name("TransformParams")),
        ("V", Object::name("2.2")),
        ("Document", names(&["FullSave"])),
        ("Annots", names(&["Create", "Delete"])),
        ("Form", names(&["FillIn"])),
        ("Signature", names(&["Modify"])),
        ("EF", names(&["Import"])),
        ("Msg", Object::string_literal("Rights for all")),
        ("P", true.into()),
    ]));
    let other = dict([("TransformMethod", Object::name("DocMDP"))]);
    let reference = dict([
        ("TransformMethod", Object::name("UR3")),
        ("TransformParams", parameters.into()),
    ]);
    let signature = doc.add_object(dict([(
        "Reference",
        Object::Array(vec![other.into(), reference.into()]),
    )]));
    let root = root_id(&doc);
    let catalog = doc.get_dictionary_mut(root).unwrap();
    catalog.set("Perms", dict([("UR3", signature.into())]));
    let rights = UsageRights {
        document: listed(&["FullSave"]),
        annotations: listed(&["Create", "Delete"]),
        form: listed(&["FillIn"]),
        signature: listed(&["Modify"]),
        embedded_files: listed(&["Import"]),
        message: Some("Rights for all".to_owned()),
        version: Some("2.2".to_owned()),
        restricted: true,
        signature_object: Some(signature),
    };
    assert_eq!(usage_rights(&doc), Some(rights));

    let stated = LegalAttestation {
        counts: [("NonEmbeddedFonts", 3), ("SoundActions", 1)]
            .map(|(name, count)| (name.to_owned(), count))
            .into(),
        optional_content: Some(true),
        attestation: Some("Fonts \u{2013} everyone has them".to_owned()),
    };
    doc.set_version("1.7").unwrap();
    set_legal_attestation(&mut doc, &stated).unwrap();
    let file = doc.save();
    let reread = Document::load(&file).unwrap();
    assert_eq!(legal_attestation(&reread), Some(stated.clone()));
    // PDF 2.0 no longer counts sounds.
    doc.set_version("2.0").unwrap();
    set_legal_attestation(&mut doc, &stated).unwrap();
    let counts = legal_attestation(&doc).unwrap().counts;
    assert_eq!(counts.into_keys().collect::<Vec<_>>(), ["NonEmbeddedFonts"]);
}
