//! Signature verification against the Wycheproof test vectors
//! (github.com/C2SP/wycheproof, Apache License 2.0), converted by
//! `tools/gen_vectors.py`. Each vector says whether a correct verifier
//! accepts it; most are signatures built to slip through a careless one.
//!
//! The files in `tests/data` are a selection. When the environment
//! variable `PDFC_WYCHEPROOF_TSV` names a folder made with
//! `tools/gen_vectors.py <vectors> --all <folder>`, those run as well.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use std::path::{Path, PathBuf};

use pdfc_crypto::ec::{Curve, EcPublicKey};
use pdfc_crypto::eddsa::{Ed448PublicKey, Ed25519PublicKey};
use pdfc_crypto::hash::{HashAlgorithm, hkdf, hmac};
use pdfc_crypto::rsa::{MaskGeneration, RsaPublicKey};

fn unhex(text: &str) -> Vec<u8> {
    if text == "-" {
        return Vec::new();
    }
    assert_eq!(text.len() % 2, 0, "{text}");
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

fn hash(name: &str) -> HashAlgorithm {
    match name {
        "sha1" => HashAlgorithm::Sha1,
        "sha256" => HashAlgorithm::Sha256,
        "sha384" => HashAlgorithm::Sha384,
        "sha512" => HashAlgorithm::Sha512,
        "sha3-256" => HashAlgorithm::Sha3_256,
        "sha3-384" => HashAlgorithm::Sha3_384,
        "sha3-512" => HashAlgorithm::Sha3_512,
        "shake256" => HashAlgorithm::Shake256,
        other => panic!("unknown hash {other}"),
    }
}

enum Key {
    None,
    Rsa(Option<RsaPublicKey>),
    Ec(Option<EcPublicKey>),
    Ed25519(Option<Ed25519PublicKey>),
    Ed448(Option<Ed448PublicKey>),
}

#[derive(Clone, Copy)]
enum Scheme {
    Plain(HashAlgorithm),
    Pss(HashAlgorithm, MaskGeneration, usize),
}

/// What this crate does with a vector that Wycheproof calls acceptable
/// (a verifier may go either way), by the flag that explains it.
fn accepts(flags: &str) -> bool {
    flags.split(',').all(|flag| match flag {
        // MissingNull: DigestInfo without the NULL parameters, which
        // RFC 8017 asks verifiers to accept. The other two: public keys
        // of small or mixed order, where the signature equation holds and
        // RFC 8032 does not ask for the key to be checked.
        "MissingNull" | "SmallOrderPublicKey" | "MixedOrderPublicKey" => true,
        other => panic!("no decision recorded for the flag {other}"),
    })
}

/// Runs one file; returns how many vectors it checked.
fn run_file(path: &Path) -> usize {
    let text = std::fs::read_to_string(path).unwrap();
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    let mut key = Key::None;
    let mut scheme = Scheme::Plain(HashAlgorithm::Sha256);
    let mut checked = 0;
    for line in text.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        match fields[0] {
            "K" => {
                key = match (fields[1], fields[2]) {
                    ("rsa", modulus) => {
                        Key::Rsa(RsaPublicKey::new(&unhex(modulus), &unhex(fields[3])).ok())
                    }
                    ("ec", curve) => {
                        let curve = match curve {
                            "p256" => Curve::P256,
                            "p384" => Curve::P384,
                            "p521" => Curve::P521,
                            "bp256" => Curve::BrainpoolP256r1,
                            "bp384" => Curve::BrainpoolP384r1,
                            "bp512" => Curve::BrainpoolP512r1,
                            other => panic!("unknown curve {other}"),
                        };
                        Key::Ec(EcPublicKey::from_sec1(curve, &unhex(fields[3])).ok())
                    }
                    ("ed", "ed25519") => {
                        Key::Ed25519(Ed25519PublicKey::from_bytes(&unhex(fields[3])).ok())
                    }
                    ("ed", "ed448") => {
                        Key::Ed448(Ed448PublicKey::from_bytes(&unhex(fields[3])).ok())
                    }
                    other => panic!("unknown key {other:?}"),
                };
            }
            "H" => {
                let digest = hash(fields[1]);
                scheme = if fields.get(2) == Some(&"pss") {
                    let mask = match fields[3] {
                        "shake256" => MaskGeneration::Shake256,
                        mgf1 => MaskGeneration::Mgf1(hash(mgf1.strip_prefix("mgf1-").unwrap())),
                    };
                    Scheme::Pss(digest, mask, fields[4].parse().unwrap())
                } else {
                    Scheme::Plain(digest)
                };
            }
            "T" => {
                let (id, result, flags) =
                    (fields[1], fields[2], fields.get(5).copied().unwrap_or(""));
                let (message, signature) = (unhex(fields[3]), unhex(fields[4]));
                let verified = match (&key, scheme) {
                    (Key::Rsa(key), Scheme::Plain(digest)) => key.as_ref().is_some_and(|key| {
                        key.verify_pkcs1_v15(digest, &digest.digest(&message), &signature)
                    }),
                    (Key::Rsa(key), Scheme::Pss(digest, mask, salt)) => {
                        key.as_ref().is_some_and(|key| {
                            key.verify_pss(digest, mask, salt, &digest.digest(&message), &signature)
                        })
                    }
                    (Key::Ec(key), Scheme::Plain(digest)) => key
                        .as_ref()
                        .is_some_and(|key| key.verify_der(&digest.digest(&message), &signature)),
                    (Key::Ed25519(key), _) => key
                        .as_ref()
                        .is_some_and(|key| key.verify(&message, &signature)),
                    (Key::Ed448(key), _) => key
                        .as_ref()
                        .is_some_and(|key| key.verify(&message, &signature)),
                    _ => panic!("{name}: test {id} has no usable key and scheme"),
                };
                let expected = match result {
                    "valid" => true,
                    "invalid" => false,
                    "acceptable" => accepts(flags),
                    other => panic!("unknown result {other}"),
                };
                assert_eq!(verified, expected, "{name}: test {id} ({result}; {flags})");
                checked += 1;
            }
            "M" => {
                let Scheme::Plain(digest) = scheme else {
                    panic!("{name}: a MAC test without a hash");
                };
                let (key, message, tag) = (unhex(fields[3]), unhex(fields[4]), unhex(fields[5]));
                let mac = hmac(digest, &key, &message);
                // A tag may be the first bytes of the MAC.
                let matches = tag.len() <= mac.len() && mac[..tag.len()] == tag[..];
                assert_eq!(matches, fields[2] == "valid", "{name}: test {}", fields[1]);
                checked += 1;
            }
            "D" => {
                let Scheme::Plain(digest) = scheme else {
                    panic!("{name}: a derivation test without a hash");
                };
                let (secret, salt, info) = (unhex(fields[3]), unhex(fields[4]), unhex(fields[5]));
                let derived = hkdf(digest, &secret, &salt, &info, fields[6].parse().unwrap());
                let expected = (fields[2] == "valid").then(|| unhex(fields[7]));
                assert_eq!(derived, expected, "{name}: test {}", fields[1]);
                checked += 1;
            }
            "W" => {
                let (key, data, wrapped) = (unhex(fields[3]), unhex(fields[4]), unhex(fields[5]));
                let cipher = pdfc_crypto::aes::Aes::new(&key).unwrap();
                let opened = cipher.key_unwrap(&wrapped);
                if fields[2] == "valid" {
                    assert_eq!(
                        opened.as_deref(),
                        Ok(&data[..]),
                        "{name}: test {}",
                        fields[1]
                    );
                    assert_eq!(
                        cipher.key_wrap(&data).unwrap(),
                        wrapped,
                        "{name}: test {}",
                        fields[1]
                    );
                } else {
                    assert!(opened.is_err(), "{name}: test {}", fields[1]);
                }
                checked += 1;
            }
            "A" => {
                let value = |index: usize| unhex(fields[index]);
                let (key, nonce, associated) = (value(3), value(4), value(5));
                let (message, mut sealed) = (value(6), value(7));
                sealed.extend(value(8));
                let cipher = pdfc_crypto::aes::Aes::new(&key).unwrap();
                let nonce: [u8; 12] = nonce.try_into().unwrap();
                let opened = cipher.gcm_decrypt(&nonce, &associated, &sealed);
                if fields[2] == "valid" {
                    assert_eq!(
                        opened.as_deref(),
                        Ok(&message[..]),
                        "{name}: test {}",
                        fields[1]
                    );
                    let ours = cipher.gcm_encrypt(&nonce, &associated, &message).unwrap();
                    assert_eq!(ours, sealed, "{name}: test {}", fields[1]);
                } else {
                    assert!(opened.is_err(), "{name}: test {}", fields[1]);
                }
                checked += 1;
            }
            _ => {}
        }
    }
    checked
}

fn files(folder: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "tsv"))
        .collect();
    files.sort();
    files
}

fn run_matching(prefix: &str, at_least: usize) {
    let mut folders = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data")];
    if let Some(extra) = std::env::var_os("PDFC_WYCHEPROOF_TSV") {
        folders.push(PathBuf::from(extra));
    }
    let mut checked = 0;
    for folder in folders {
        for path in files(&folder) {
            if path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(prefix))
            {
                checked += run_file(&path);
            }
        }
    }
    assert!(checked >= at_least, "{prefix}: only {checked} vectors ran");
}

#[test]
fn rsa_pkcs1_v15() {
    run_matching("rsa_signature_", 500);
}

#[test]
fn rsa_pss() {
    run_matching("rsa_pss_", 500);
}

#[test]
fn ecdsa() {
    run_matching("ecdsa_", 2500);
}

#[test]
fn hmac_and_hkdf() {
    run_matching("hmac_", 500);
    run_matching("hkdf_", 100);
}

#[test]
fn aes_gcm_and_key_wrap() {
    run_matching("aes_gcm", 100);
    run_matching("aes_wrap", 100);
}

#[test]
fn ed25519() {
    run_matching("ed25519", 200);
}

#[test]
fn ed448() {
    run_matching("ed448", 80);
}

/// Random bytes as keys and signatures: nothing may panic, and nothing
/// random may verify.
#[test]
fn garbage_is_rejected_quietly() {
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut random = |len: usize| -> Vec<u8> {
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 32) as u8
            })
            .collect()
    };
    let curves = [
        Curve::P256,
        Curve::P384,
        Curve::P521,
        Curve::BrainpoolP256r1,
        Curve::BrainpoolP384r1,
        Curve::BrainpoolP512r1,
    ];
    let digest = HashAlgorithm::Sha256.digest(b"message");
    for round in 0..400usize {
        let len = [0, 1, 31, 32, 33, 57, 64, 65, 97, 114, 133, 256, 257, 1025][round % 14];
        let bytes = random(len);
        let signature = random([0, 8, 64, 72, 114, 256][round % 6]);
        let mut modulus = random(len.max(1));
        modulus[len.max(1) - 1] |= 1;
        if let Ok(key) = RsaPublicKey::new(&modulus, &[1, 0, 1]) {
            let signature = random(key.byte_len());
            assert!(!key.verify_pkcs1_v15(HashAlgorithm::Sha256, &digest, &signature));
            let mask = MaskGeneration::Mgf1(HashAlgorithm::Sha256);
            assert!(!key.verify_pss(HashAlgorithm::Sha256, mask, 32, &digest, &signature));
        }
        for curve in curves {
            let mut point = bytes.clone();
            if let Some(first) = point.first_mut() {
                *first = [2, 3, 4][round % 3];
            }
            if let Ok(key) = EcPublicKey::from_sec1(curve, &point) {
                assert!(!key.verify_der(&digest, &signature));
                assert!(!key.verify(&digest, &signature, &bytes));
            }
        }
        if let Ok(key) = Ed25519PublicKey::from_bytes(&bytes) {
            assert!(!key.verify(b"message", &random(64)));
            assert!(!key.verify(b"message", &signature));
        }
        if let Ok(key) = Ed448PublicKey::from_bytes(&bytes) {
            assert!(!key.verify(b"message", &random(114)));
            assert!(!key.verify(b"message", &signature));
        }
    }
}
