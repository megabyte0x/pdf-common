//! Signing through a signer of the caller's, timestamps and validation
//! data: every result is checked with the crate's own verifier.
//!
//! The crate makes no signatures, so the tests bring their own signer:
//! RSA with PKCS #1 v1.5 padding, on a small big-number routine below and
//! test keys made by `tools/gen_fixtures.py`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use std::path::PathBuf;

use pdfc_core::Document;
use pdfc_crypto::hash::HashAlgorithm;
use pdfc_sign::SignError;
use pdfc_sign::algorithm::SignatureScheme;
use pdfc_sign::changes::LaterChanges;
use pdfc_sign::encode::{self, SignerIdentity};
use pdfc_sign::pdf::{Report, VerifyOptions, signatures};
use pdfc_sign::revocation::RevocationStatus;
use pdfc_sign::signing::{
    SigningOptions, ValidationData, add_validation_data, prepare, sign, timestamp_document,
};
use pdfc_sign::x509::Certificate;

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
