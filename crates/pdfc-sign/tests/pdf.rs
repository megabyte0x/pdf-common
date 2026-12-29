//! Signed PDFs made by `tools/gen_fixtures.py` (pyHanko), verified.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use std::path::{Path, PathBuf};

use pdfc_core::Document;
use pdfc_crypto::hash::HashAlgorithm;
use pdfc_crypto::rsa::MaskGeneration;
use pdfc_sign::SignError;
use pdfc_sign::algorithm::SignatureScheme;
use pdfc_sign::chain::ChainError;
use pdfc_sign::changes::LaterChanges;
use pdfc_sign::pdf::{Report, SubFilter, VerifyOptions, signatures};
use pdfc_sign::revocation::RevocationStatus;
use pdfc_sign::x509::Certificate;

/// 2026-12-29 12:00:00 UTC, the moment the generator signs at.
const NOW: i64 = 1_798_545_600;
const DAY: i64 = 86_400;
const ROOT: &str = "C=XX, O=pdfc test, CN=pdfc test root";

fn data(name: &str) -> Vec<u8> {
    let path: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// Verifies every signature of a file with the test root trusted.
fn verify_at(file: &[u8], now: Option<i64>) -> Vec<Report> {
    let root = data("root.der");
    let anchors = [Certificate::parse(&root).unwrap()];
    let options = VerifyOptions {
        anchors: &anchors,
        now,
        ..VerifyOptions::default()
    };
    let document = Document::load(file).unwrap();
    signatures(&document)
        .iter()
        .map(|signature| signature.verify(file, &options))
        .collect()
}

fn verify(name: &str) -> Vec<Report> {
    verify_at(&data(name), Some(NOW + 3600))
}

fn single(name: &str) -> Report {
    let mut reports = verify(name);
    assert_eq!(reports.len(), 1, "{name}");
    reports.remove(0)
}

fn common_name(report: &Report) -> String {
    let subject = &report.signer.as_ref().unwrap().subject;
    subject.rsplit("CN=").next().unwrap().to_owned()
}

fn assert_trusted(report: &Report, name: &str) {
    assert!(report.is_intact(), "{name}: {:?}", report.integrity);
    assert!(report.covers_whole_file(), "{name}");
    let path = report
        .trust
        .as_ref()
        .unwrap()
        .as_ref()
        .unwrap_or_else(|error| panic!("{name}: {error}"));
    assert_eq!(path.last().map(String::as_str), Some(ROOT), "{name}");
    assert!(!report.weak, "{name}");
}

#[test]
fn every_algorithm_verifies() {
    use HashAlgorithm as H;
    // pyHanko salts PSS as long as the key allows: 256 - 32 - 2 bytes.
    let pss = SignatureScheme::RsaPss {
        hash: H::Sha256,
        mask: MaskGeneration::Mgf1(H::Sha256),
        salt_len: 222,
    };
    let cases = [
        (
            "rsa-pkcs1-sha256.pdf",
            "Alice RSA",
            H::Sha256,
            SignatureScheme::RsaPkcs1(H::Sha256),
        ),
        ("rsa-pss-sha256.pdf", "Alice PSS", H::Sha256, pss),
        (
            "rsa-sha512-pkcs7.pdf",
            "Alice RSA",
            H::Sha512,
            SignatureScheme::RsaPkcs1(H::Sha512),
        ),
        (
            "ecdsa-sha3-256.pdf",
            "Bob SHA-3",
            H::Sha3_256,
            SignatureScheme::Ecdsa(H::Sha3_256),
        ),
        (
            "ecdsa-p256.pdf",
            "Bob P-256",
            H::Sha256,
            SignatureScheme::Ecdsa(H::Sha256),
        ),
        (
            "ecdsa-p384.pdf",
            "Bob P-384",
            H::Sha384,
            SignatureScheme::Ecdsa(H::Sha384),
        ),
        (
            "ecdsa-brainpool256.pdf",
            "Bob Brainpool",
            H::Sha256,
            SignatureScheme::Ecdsa(H::Sha256),
        ),
        (
            "ed25519.pdf",
            "Carol Ed25519",
            H::Sha512,
            SignatureScheme::Ed25519,
        ),
        (
            "ed448.pdf",
            "Carol Ed448",
            H::Shake256,
            SignatureScheme::Ed448,
        ),
    ];
    for (name, signer, digest, scheme) in cases {
        let report = single(name);
        assert_trusted(&report, name);
        assert_eq!(common_name(&report), signer, "{name}");
        assert_eq!(report.digest, Some(digest), "{name}");
        assert_eq!(report.scheme, Some(scheme), "{name}");
        let path = report.trust.unwrap().unwrap();
        assert_eq!(path.len(), 3, "{name}: signer, intermediate, root");
    }
}

#[test]
fn signature_dictionary_is_read() {
    let file = data("rsa-pkcs1-sha256.pdf");
    let document = Document::load(&file).unwrap();
    let found = signatures(&document);
    let [signature] = found.as_slice() else {
        panic!("one signature expected");
    };
    assert_eq!(signature.field_name.as_deref(), Some("Signature1"));
    assert_eq!(signature.sub_filter, SubFilter::CadesDetached);
    assert_eq!(signature.reason.as_deref(), Some("I approve"));
    assert_eq!(signature.location.as_deref(), Some("Test bench"));
    assert!(!signature.is_timestamp);
    assert_eq!(signature.certification, None);
    assert!(signature.claimed_time.is_some());
    let coverage = signature.coverage(&file).unwrap();
    assert!(coverage.whole_file);
    assert_eq!(coverage.signed_len, file.len() as u64);

    let file = data("rsa-sha512-pkcs7.pdf");
    let document = Document::load(&file).unwrap();
    assert_eq!(
        signatures(&document)[0].sub_filter,
        SubFilter::Pkcs7Detached
    );

    let file = data("certified.pdf");
    let document = Document::load(&file).unwrap();
    assert_eq!(signatures(&document)[0].certification, Some(1));
}

#[test]
fn a_signature_timestamp_fixes_the_time() {
    let report = single("timestamped.pdf");
    assert_trusted(&report, "timestamped.pdf");
    let timestamp = report.timestamp.unwrap().unwrap();
    assert_eq!(timestamp.time, NOW);
    assert!(
        timestamp
            .authority
            .subject
            .ends_with("CN=pdfc test time authority")
    );
    assert_eq!(
        timestamp.trust.unwrap().unwrap().last().map(String::as_str),
        Some(ROOT)
    );
    assert_eq!(report.judged_at, Some(NOW));

    // Judged at the stamped time, so the caller's clock does not matter:
    // long after every certificate has run out, the answer is the same.
    let later = verify_at(&data("timestamped.pdf"), Some(NOW + 20_000 * DAY));
    assert!(later[0].trust.as_ref().unwrap().is_ok());
    let unstamped = verify_at(&data("rsa-pkcs1-sha256.pdf"), Some(NOW + 20_000 * DAY));
    assert_eq!(unstamped[0].trust, Some(Err(ChainError::OutsideValidity)));
}

#[test]
fn two_signatures_and_what_each_covers() {
    let reports = verify("two-signatures.pdf");
    assert_eq!(reports.len(), 2);
    assert!(reports[0].is_intact());
    assert!(
        !reports[0].covers_whole_file(),
        "the second signature came after the first"
    );
    assert_eq!(common_name(&reports[0]), "Alice RSA");
    assert!(reports[1].covers_whole_file());
    assert_eq!(common_name(&reports[1]), "Bob P-256");
    let first = reports[0].coverage.unwrap().signed_len;
    let second = reports[1].coverage.unwrap().signed_len;
    assert!(first < second);
}

#[test]
fn a_document_timestamp() {
    let file = data("document-timestamp.pdf");
    let document = Document::load(&file).unwrap();
    let found = signatures(&document);
    assert_eq!(found.len(), 2);
    assert!(!found[0].is_timestamp);
    assert!(found[1].is_timestamp);
    assert_eq!(found[1].sub_filter, SubFilter::Rfc3161);

    let reports = verify("document-timestamp.pdf");
    assert!(reports[0].is_intact() && !reports[0].covers_whole_file());
    assert!(reports[1].covers_whole_file(), "{:?}", reports[1].integrity);
    let timestamp = reports[1].timestamp.clone().unwrap().unwrap();
    assert_eq!(timestamp.time, NOW + DAY);
    assert_eq!(common_name(&reports[1]), "pdfc test time authority");
    assert!(reports[1].trust.as_ref().unwrap().is_ok());
}

#[test]
fn signers_that_are_not_to_be_trusted() {
    let cases = [
        ("untrusted-root.pdf", ChainError::NoTrustedRoot),
        ("expired.pdf", ChainError::OutsideValidity),
        ("issued-by-end-entity.pdf", ChainError::NotAnAuthority),
        ("path-too-long.pdf", ChainError::PathLength),
    ];
    for (name, expected) in cases {
        let report = single(name);
        // The mathematics hold all the same: the signer is just nobody
        // the caller trusts.
        assert!(report.covers_whole_file(), "{name}: {:?}", report.integrity);
        assert_eq!(report.trust, Some(Err(expected)), "{name}");
    }
    // Without a time, validity periods are not judged.
    let report = &verify_at(&data("expired.pdf"), None)[0];
    assert!(report.trust.as_ref().unwrap().is_ok());
    // Without anchors, trust is not judged at all.
    let file = data("rsa-pkcs1-sha256.pdf");
    let document = Document::load(&file).unwrap();
    let report = signatures(&document)[0].verify(&file, &VerifyOptions::default());
    assert!(report.is_intact());
    assert_eq!(report.trust, None);
}

#[test]
fn the_old_formats_and_a_streamed_container() {
    // adbe.pkcs7.sha1: the container signs the SHA-1 hash of the bytes.
    let file = data("legacy-pkcs7-sha1.pdf");
    let document = Document::load(&file).unwrap();
    assert_eq!(signatures(&document)[0].sub_filter, SubFilter::Pkcs7Sha1);
    let report = single("legacy-pkcs7-sha1.pdf");
    assert!(report.covers_whole_file(), "{:?}", report.integrity);
    assert!(
        report.weak,
        "SHA-1 stands between the file and the signature"
    );
    assert!(report.trust.as_ref().unwrap().is_ok());
    let mut changed = file.clone();
    let at = find(&changed, b"100 100 l");
    changed[at] = b'9';
    assert_eq!(
        verify_at(&changed, Some(NOW))[0].integrity,
        Err(SignError::DigestMismatch)
    );

    // adbe.x509.rsa_sha1: a bare RSA signature, certificates in /Cert.
    let file = data("legacy-x509-rsa-sha1.pdf");
    let document = Document::load(&file).unwrap();
    assert_eq!(signatures(&document)[0].sub_filter, SubFilter::X509RsaSha1);
    assert_eq!(signatures(&document)[0].certificates.len(), 2);
    let report = single("legacy-x509-rsa-sha1.pdf");
    assert!(report.covers_whole_file(), "{:?}", report.integrity);
    assert!(report.weak);
    assert_eq!(
        report.scheme,
        Some(SignatureScheme::RsaPkcs1(HashAlgorithm::Sha1))
    );
    assert_eq!(common_name(&report), "Old Alice");
    assert!(report.trust.as_ref().unwrap().is_ok());
    let mut changed = file.clone();
    let at = find(&changed, b"100 100 l");
    changed[at] = b'9';
    assert_eq!(
        verify_at(&changed, Some(NOW))[0].integrity,
        Err(SignError::SignatureInvalid)
    );

    // OpenSSL's streaming writer: BER with indefinite lengths.
    let report = single("openssl-indefinite.pdf");
    assert_trusted(&report, "openssl-indefinite.pdf");
    assert_eq!(common_name(&report), "Old Alice");
}

/// Verifies the one signature of a file with the test root trusted and
/// the given revocation lists and OCSP responses passed in.
fn verify_with(name: &str, crls: &[&str], responses: &[&str], now: i64) -> Report {
    let crls: Vec<Vec<u8>> = crls.iter().map(|name| data(name)).collect();
    let responses: Vec<Vec<u8>> = responses.iter().map(|name| data(name)).collect();
    verify_with_bytes(name, &crls, &responses, now)
}

/// As [`verify_with`], with the lists and responses as bytes.
fn verify_with_bytes(name: &str, crls: &[Vec<u8>], responses: &[Vec<u8>], now: i64) -> Report {
    let root = data("root.der");
    let anchors = [Certificate::parse(&root).unwrap()];
    let crls: Vec<&[u8]> = crls.iter().map(Vec::as_slice).collect();
    let responses: Vec<&[u8]> = responses.iter().map(Vec::as_slice).collect();
    let options = VerifyOptions {
        anchors: &anchors,
        crls: &crls,
        ocsp_responses: &responses,
        now: Some(now),
        ..VerifyOptions::default()
    };
    let file = data(name);
    let document = Document::load(&file).unwrap();
    let found = signatures(&document);
    assert_eq!(found.len(), 1, "{name}");
    found[0].verify(&file, &options)
}

#[test]
fn revocation_lists() {
    let lists = ["intermediate.crl", "root.crl"];
    let week_later = NOW + 7 * DAY;

    // Nothing to go by: unknown, which is not the same as good.
    let report = verify_with("rsa-pkcs1-sha256.pdf", &[], &[], week_later);
    assert!(report.trust.as_ref().unwrap().is_ok());
    assert_eq!(report.revocation, Some(RevocationStatus::Unknown));
    // Only the signer's list: the intermediate is not vouched for.
    let report = verify_with(
        "rsa-pkcs1-sha256.pdf",
        &["intermediate.crl"],
        &[],
        week_later,
    );
    assert_eq!(report.revocation, Some(RevocationStatus::Unknown));
    // Both lists, and the signer is on neither.
    let report = verify_with("rsa-pkcs1-sha256.pdf", &lists, &[], week_later);
    assert_eq!(report.revocation, Some(RevocationStatus::Good));

    // Revoked ten days before signing. The signature itself still holds.
    let report = verify_with("revoked.pdf", &lists, &[], week_later);
    assert!(report.covers_whole_file());
    assert!(report.trust.as_ref().unwrap().is_ok());
    assert_eq!(
        report.revocation,
        Some(RevocationStatus::Revoked {
            time: NOW - 10 * DAY
        })
    );

    // Revoked five days after a signature that a timestamp fixes in time:
    // the certificate was good when it signed.
    let report = verify_with("revoked-later.pdf", &lists, &[], week_later);
    assert_eq!(report.judged_at, Some(NOW));
    assert_eq!(report.revocation, Some(RevocationStatus::Good));
    // The same revocation counts against a signature without a timestamp,
    // which is judged at the caller's time.
    let reports = verify_at(&data("revoked-later.pdf"), None);
    assert_eq!(
        reports[0].judged_at,
        Some(NOW),
        "still the timestamp's time"
    );

    // A list or a response whose signature does not hold is not evidence,
    // in either direction: one changed byte anywhere.
    let (list, root_list) = (data("intermediate.crl"), data("root.crl"));
    let response = data("olga-revoked.ocsp");
    for at in (0..list.len()).step_by(7) {
        let mut forged = list.clone();
        forged[at] ^= 0x20;
        let report =
            verify_with_bytes("revoked.pdf", &[forged, root_list.clone()], &[], week_later);
        assert_ne!(report.revocation, Some(RevocationStatus::Good), "byte {at}");
    }
    for at in (0..response.len()).step_by(5) {
        let mut forged = response.clone();
        forged[at] ^= 0x20;
        let report = verify_with_bytes(
            "ocsp.pdf",
            std::slice::from_ref(&root_list),
            &[forged],
            NOW + 7200,
        );
        assert_ne!(report.revocation, Some(RevocationStatus::Good), "byte {at}");
    }
    // A list from another issuer with the same serial numbers says nothing.
    let report = verify_with("revoked.pdf", &["root.crl"], &[], week_later);
    assert_eq!(report.revocation, Some(RevocationStatus::Unknown));

    // A list that was issued before the time asked about and is due for
    // renewal before it says nothing about that time.
    let report = verify_with("rsa-pkcs1-sha256.pdf", &lists, &[], NOW + 100 * DAY);
    assert_eq!(report.revocation, Some(RevocationStatus::Unknown));
}

#[test]
fn ocsp_responses() {
    let hour_later = NOW + 2 * 3600;
    // Only the root's list is passed for the intermediate; the signer's
    // status comes from the responder that the intermediate delegates to.
    let report = verify_with("ocsp.pdf", &["root.crl"], &["olga-good.ocsp"], hour_later);
    assert!(report.trust.as_ref().unwrap().is_ok());
    // The root's list is issued later than the time asked about, so it
    // covers it.
    assert_eq!(report.revocation, Some(RevocationStatus::Good));

    let report = verify_with(
        "ocsp.pdf",
        &["root.crl"],
        &["olga-revoked.ocsp"],
        hour_later,
    );
    assert_eq!(
        report.revocation,
        Some(RevocationStatus::Revoked { time: NOW - DAY })
    );

    // A response signed by a certificate the issuer never authorized is
    // not evidence.
    let report = verify_with(
        "ocsp.pdf",
        &["root.crl"],
        &["olga-good-forged.ocsp"],
        hour_later,
    );
    assert_eq!(report.revocation, Some(RevocationStatus::Unknown));

    // A response about someone else says nothing about this signer.
    let report = verify_with(
        "revoked.pdf",
        &["root.crl"],
        &["olga-good.ocsp"],
        hour_later,
    );
    assert_eq!(report.revocation, Some(RevocationStatus::Unknown));
}

#[test]
fn revocation_information_inside_the_file() {
    // The document security store of PAdES.
    let file = data("security-store.pdf");
    let document = Document::load(&file).unwrap();
    let found = signatures(&document);
    assert!(!found[0].store.crls.is_empty(), "the store holds the lists");
    let report = verify_with("security-store.pdf", &[], &[], NOW + 3600);
    assert!(report.is_intact(), "{:?}", report.integrity);
    assert!(report.trust.as_ref().unwrap().is_ok());
    assert_eq!(report.revocation, Some(RevocationStatus::Good));

    // Adobe's signed attribute.
    let report = verify_with("adobe-revocation-archive.pdf", &[], &[], NOW + 3600);
    assert!(report.covers_whole_file(), "{:?}", report.integrity);
    assert_eq!(report.revocation, Some(RevocationStatus::Good));
}

/// What was changed after the first signature of a file.
fn changes_after_first(name: &str) -> (Option<u8>, LaterChanges) {
    let file = data(name);
    let document = Document::load(&file).unwrap();
    let found = signatures(&document);
    let first = &found[0];
    (
        first.certification,
        first.later_changes(&file, &document).unwrap(),
    )
}

#[test]
fn what_was_changed_after_signing() {
    // Nothing follows the only signature.
    assert_eq!(
        changes_after_first("rsa-pkcs1-sha256.pdf").1,
        LaterChanges::None
    );
    assert_eq!(
        changes_after_first("certified-form.pdf"),
        (Some(2), LaterChanges::None)
    );

    // A document timestamp and validation data keep a signature
    // verifiable and change nothing a reader sees.
    assert_eq!(
        changes_after_first("document-timestamp.pdf").1,
        LaterChanges::ValidationData
    );
    assert_eq!(
        changes_after_first("security-store.pdf").1,
        LaterChanges::ValidationData
    );
    // A second signature.
    assert_eq!(
        changes_after_first("two-signatures.pdf").1,
        LaterChanges::FormFillingAndSigning
    );

    // A form certified for filling in, then revised once more.
    let (permission, changes) = changes_after_first("after-filled-field.pdf");
    assert_eq!(
        (permission, changes),
        (Some(2), LaterChanges::FormFillingAndSigning)
    );
    assert!(changes.allowed_by(2) && !changes.allowed_by(1));

    let (_, changes) = changes_after_first("after-note.pdf");
    assert_eq!(changes, LaterChanges::Annotations);
    assert!(changes.allowed_by(3) && !changes.allowed_by(2));

    for name in [
        "after-content.pdf",
        "after-open-action.pdf",
        "after-new-field.pdf",
    ] {
        let (_, changes) = changes_after_first(name);
        assert_eq!(changes, LaterChanges::Other, "{name}");
        assert!(!changes.allowed_by(3), "{name}");
    }

    // The signatures themselves still verify: the signed bytes are as
    // they were, which is why the comparison is needed.
    for name in ["after-content.pdf", "after-note.pdf"] {
        let report = &verify_at(&data(name), Some(NOW))[0];
        assert!(report.is_intact() && !report.covers_whole_file(), "{name}");
    }
}

#[test]
fn damaged_later_revisions_are_compared_quietly() {
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut random = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for name in [
        "after-note.pdf",
        "after-filled-field.pdf",
        "two-signatures.pdf",
    ] {
        let original = data(name);
        let document = Document::load(&original).unwrap();
        let first = &signatures(&document)[0];
        let signed_len = first.coverage(&original).unwrap().signed_len as usize;
        let honest = first.later_changes(&original, &document).unwrap();
        let mut seen_other = false;
        for _ in 0..300 {
            let mut file = original.clone();
            for _ in 0..=(random() % 3) {
                let at = signed_len + (random() as usize) % (original.len() - signed_len);
                file[at] = (random() % 256) as u8;
            }
            let Ok(document) = Document::load(&file) else {
                continue;
            };
            // Must not panic, whatever the later revision turned into.
            for signature in signatures(&document) {
                if let Some(changes) = signature.later_changes(&file, &document) {
                    seen_other |= changes > honest;
                }
            }
        }
        assert!(
            seen_other,
            "{name}: some damage should read as a wider change"
        );
    }
}

/// The offset of `needle` in `file`.
fn find(file: &[u8], needle: &[u8]) -> usize {
    file.windows(needle.len())
        .position(|window| window == needle)
        .unwrap()
}

#[test]
fn changed_bytes_are_noticed() {
    let original = data("rsa-pkcs1-sha256.pdf");

    // One byte of the page content, inside the signed range.
    let mut file = original.clone();
    let at = find(&file, b"100 100 l");
    file[at] = b'9';
    assert_eq!(
        verify_at(&file, Some(NOW))[0].integrity,
        Err(SignError::DigestMismatch)
    );

    // One byte of the signature value: the last non-zero byte of the
    // container is in it.
    let mut file = original.clone();
    let start = find(&file, b"/Contents <") + b"/Contents <".len();
    let end = start + file[start..].iter().position(|&byte| byte == b'>').unwrap();
    let last = (start..end)
        .rev()
        .find(|&index| file[index] != b'0')
        .unwrap();
    file[last] = if file[last] == b'1' { b'2' } else { b'1' };
    let report = &verify_at(&file, Some(NOW))[0];
    assert_eq!(report.integrity, Err(SignError::SignatureInvalid));

    // Bytes added after the signed revision: the signature still holds,
    // and says that it does not cover them.
    let mut file = original.clone();
    file.extend_from_slice(b"\n% added later\n");
    let report = &verify_at(&file, Some(NOW))[0];
    assert!(report.is_intact());
    assert!(!report.covers_whole_file());
    assert_eq!(report.coverage.unwrap().signed_len, original.len() as u64);
}

#[test]
fn byte_ranges_that_hide_content_are_refused() {
    let file = data("rsa-pkcs1-sha256.pdf");
    let document = Document::load(&file).unwrap();
    let signature = signatures(&document).remove(0);
    let [zero, first_len, second_start, second_len] = signature.byte_range.unwrap();
    let with = |range: [u64; 4]| {
        let mut changed = signature.clone();
        changed.byte_range = Some(range);
        changed.coverage(&file)
    };
    assert!(with([zero, first_len, second_start, second_len]).is_ok());
    // A gap wider than the signature string, where content could hide.
    assert!(with([zero, first_len - 10, second_start, second_len]).is_err());
    assert!(with([zero, first_len, second_start + 10, second_len - 10]).is_err());
    // Not from the start, beyond the file, overlapping, overflowing.
    assert!(with([1, first_len - 1, second_start, second_len]).is_err());
    assert!(with([zero, first_len, second_start, second_len + 1]).is_err());
    assert!(with([zero, second_start + 5, second_start, second_len]).is_err());
    assert!(with([zero, first_len, u64::MAX, 2]).is_err());
    let mut missing = signature.clone();
    missing.byte_range = None;
    assert!(missing.coverage(&file).is_err());
    // Another signature's string in the gap.
    let mut other = signature.clone();
    other.contents = b"something else";
    assert!(other.coverage(&file).is_err());
}

/// Damaged signatures: whatever the bytes, verifying answers and never
/// panics, and no damaged container verifies.
#[test]
fn damaged_containers_are_refused_quietly() {
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut random = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let root = data("root.der");
    let anchors = [Certificate::parse(&root).unwrap()];
    let options = VerifyOptions {
        anchors: &anchors,
        now: Some(NOW),
        ..VerifyOptions::default()
    };
    for name in [
        "rsa-pkcs1-sha256.pdf",
        "timestamped.pdf",
        "ed25519.pdf",
        "openssl-indefinite.pdf",
    ] {
        let original = data(name);
        let expected =
            signatures(&Document::load(&original).unwrap())[0].verify(&original, &options);
        assert!(expected.trust.as_ref().unwrap().is_ok(), "{name}");
        let start = find(&original, b"/Contents <") + b"/Contents <".len();
        let length = original[start..]
            .iter()
            .position(|&byte| byte == b'>')
            .unwrap();
        // The container without its zero padding.
        let used = original[start..start + length]
            .iter()
            .rposition(|&byte| byte != b'0')
            .unwrap();
        for round in 0..200 {
            let mut file = original.clone();
            let at = start + (random() as usize) % used;
            let digit = b"0123456789abcdef"[(random() % 16) as usize];
            if file[at] == digit {
                continue;
            }
            file[at] = digit;
            if round % 3 == 0 {
                let second = start + (random() as usize) % used;
                file[second] = b'f';
            }
            let Ok(document) = Document::load(&file) else {
                continue;
            };
            let Some(report) = signatures(&document)
                .first()
                .map(|signature| signature.verify(&file, &options))
            else {
                continue;
            };
            // A damaged container may still hold together where the damage
            // fell on what the signer's signature does not cover: a
            // certificate, or the unsigned attributes. It must then not
            // lead to the trusted root as anyone but the true signer.
            if report.is_intact() && report.trust.as_ref().is_some_and(Result::is_ok) {
                assert_eq!(report.signer, expected.signer, "{name}: round {round}");
            }
        }
    }
}

/// Verifies every PDF of the folder named by `PDFC_SIGNED_PDFS` and writes
/// one line per signature to the file named by `PDFC_SIGNED_REPORT`, to
/// compare with another verifier. Does nothing without the variables.
#[test]
fn folder_of_signed_files() {
    let (Ok(folder), Ok(report_path)) = (
        std::env::var("PDFC_SIGNED_PDFS"),
        std::env::var("PDFC_SIGNED_REPORT"),
    ) else {
        return;
    };
    let mut lines = Vec::new();
    let mut paths: Vec<PathBuf> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    for path in paths {
        let Ok(file) = std::fs::read(&path) else {
            continue;
        };
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let Ok(document) = Document::load(&file) else {
            continue;
        };
        for (index, signature) in signatures(&document).iter().enumerate() {
            let report = signature.verify(&file, &VerifyOptions::default());
            lines.push(format!(
                "{name}\t{index}\t{}\t{}\t{:?}\t{:?}\t{:?}\t{:?}",
                signature.field_name.clone().unwrap_or_default(),
                if report.is_intact() {
                    "intact"
                } else {
                    "broken"
                },
                report.coverage.as_ref().map(|coverage| coverage.whole_file),
                report.integrity,
                signature.sub_filter,
                signature.later_changes(&file, &document),
            ));
        }
    }
    std::fs::write(report_path, lines.join("\n") + "\n").unwrap();
}
