//! Encryption for the holders of certificates (`Adobe.PubSec`).
//!
//! The crate holds no private keys, so the tests bring their own: RSA
//! decryption on a small big-number routine below, with the test keys of
//! `data/recipients`, whose `generate.py` also made the files there with
//! pyHanko.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use std::path::PathBuf;

use common::{assert_values_preserved, decoded_streams, sample_document};
use pdfc_core::EncryptionAlgorithm::{Aes128, Aes256, Aes256Gcm, Rc4_128};
use pdfc_core::{
    CertificateEncryption, Dictionary, Document, EncryptionAlgorithm, EnvelopeKey, Error,
    Integrity, KeyTransport, Object, PasswordKind, Permissions, Recipients, Stream,
};
use pdfc_crypto::hash::HashAlgorithm;

fn data(name: &str) -> Vec<u8> {
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/recipients");
    std::fs::read(folder.join(name)).unwrap()
}

/// A 2048-bit number, least significant word first.
type Number = [u64; 32];

fn number(hex: &str) -> Number {
    let mut out = [0; 32];
    let digits = hex.as_bytes().rchunks(16);
    for (word, digits) in out.iter_mut().zip(digits) {
        *word = u64::from_str_radix(std::str::from_utf8(digits).unwrap(), 16).unwrap();
    }
    out
}

/// Subtracts when that leaves a number, `carry` standing above `a`.
fn reduce(a: &mut Number, carry: u64, modulus: &Number) {
    let less = a.iter().rev().lt(modulus.iter().rev());
    if carry == 0 && less {
        return;
    }
    let mut borrow = false;
    for (a, b) in a.iter_mut().zip(modulus) {
        let (first, one) = a.overflowing_sub(*b);
        let (second, two) = first.overflowing_sub(u64::from(borrow));
        *a = second;
        borrow = one || two;
    }
}

/// `a * b / 2^2048` modulo `modulus` (Montgomery).
fn multiply(a: &Number, b: &Number, modulus: &Number) -> Number {
    // The inverse of the lowest word, by Newton's method.
    let mut inverse = 1u64;
    for _ in 0..6 {
        inverse = inverse.wrapping_mul(2u64.wrapping_sub(modulus[0].wrapping_mul(inverse)));
    }
    let inverse = u128::from(inverse.wrapping_neg());
    let (mut out, mut top) = ([0u64; 32], 0u64);
    for &word in a {
        let mut carry = 0u128;
        for (out, &b) in out.iter_mut().zip(b) {
            carry += u128::from(*out) + u128::from(word) * u128::from(b);
            *out = carry as u64;
            carry >>= 64;
        }
        let high = carry + u128::from(top);
        let factor = (u128::from(out[0]) * inverse) as u64;
        let mut carry = 0u128;
        let mut previous = 0;
        for (at, &n) in modulus.iter().enumerate() {
            carry += u128::from(out[at]) + u128::from(factor) * u128::from(n);
            if at > 0 {
                out[previous] = carry as u64;
                previous = at;
            }
            carry >>= 64;
        }
        let high = high + carry;
        out[31] = high as u64;
        top = (high >> 64) as u64;
    }
    reduce(&mut out, top, modulus);
    out
}

struct Holder {
    certificate: Vec<u8>,
    modulus: Number,
    exponent: Number,
}

impl Holder {
    fn new(name: &str) -> Self {
        let numbers = String::from_utf8(data(&format!("{name}.rsa.txt"))).unwrap();
        let (modulus, exponent) = numbers.trim().split_once('\n').unwrap();
        Self {
            certificate: data(&format!("{name}.der")),
            modulus: number(modulus),
            exponent: number(exponent),
        }
    }

    /// The RSA private operation.
    fn raw(&self, encrypted: &[u8]) -> Vec<u8> {
        let hex = pdfc_crypto::to_hex(encrypted);
        let modulus = &self.modulus;
        // 2^4096 modulo the modulus, by doubling.
        let mut square = [0; 32];
        square[0] = 1;
        for _ in 0..4096 {
            let carry = square[31] >> 63;
            for at in (1..32).rev() {
                square[at] = square[at] << 1 | square[at - 1] >> 63;
            }
            square[0] <<= 1;
            reduce(&mut square, carry, modulus);
        }
        let mut one = [0; 32];
        one[0] = 1;
        let base = multiply(&number(&hex), &square, modulus);
        let mut power = multiply(&one, &square, modulus);
        for word in self.exponent.iter().rev() {
            for bit in (0..64).rev() {
                power = multiply(&power, &power, modulus);
                if word >> bit & 1 == 1 {
                    power = multiply(&power, &base, modulus);
                }
            }
        }
        let plain = multiply(&power, &one, modulus);
        plain
            .iter()
            .rev()
            .flat_map(|word| word.to_be_bytes())
            .collect()
    }

    fn decrypt(&self, key: &EnvelopeKey<'_>) -> Option<Vec<u8>> {
        let block = self.raw(key.encrypted);
        match key.transport {
            KeyTransport::Pkcs1v15 => {
                let rest = block.strip_prefix(&[0, 2])?;
                let end = rest.iter().position(|&byte| byte == 0)?;
                Some(rest[end + 1..].to_vec())
            }
            KeyTransport::Oaep { hash, mask } => {
                let length = hash.output_len();
                let (seed, data) = block[1..].split_at(length);
                let seed = masked(seed, data, mask);
                let data = masked(data, &seed, mask);
                let rest = data.strip_prefix(&hash.digest(&[])[..])?;
                let end = rest.iter().position(|&byte| byte == 1)?;
                Some(rest[end + 1..].to_vec())
            }
            _ => None,
        }
    }

    fn open(&self, document: &mut Document<'_>) -> Result<(), Error> {
        document.decrypt_with_certificate(&self.certificate, &mut |key| self.decrypt(key))
    }
}

fn masked(data: &[u8], seed: &[u8], hash: HashAlgorithm) -> Vec<u8> {
    let blocks = (0u32..).flat_map(|counter| {
        let input = [seed, &counter.to_be_bytes()].concat();
        hash.digest(&input)
    });
    data.iter()
        .zip(blocks)
        .map(|(data, mask)| data ^ mask)
        .collect()
}

fn reading(document: &Document<'_>) {
    let page = document.page_ids()[0];
    let page = document.get_dictionary(page).unwrap();
    assert_eq!(
        page.get(b"Note").unwrap().as_str().unwrap(),
        b"a hidden note"
    );
    let content = page.get_deref(b"Contents", document).unwrap();
    let content = &content.as_stream().unwrap().content;
    assert_eq!(&content[..], b"BT /F1 12 Tf (hidden words) Tj ET");
}

#[test]
fn files_from_another_program() {
    let (alice, bob) = (Holder::new("alice"), Holder::new("bob"));
    for (name, algorithm, both) in [
        ("rc4-128", Rc4_128, true),
        ("aes-128", Aes128, true),
        ("aes-256", Aes256, true),
        ("aes-256-clear-metadata", Aes256, false),
        ("aes-256-code", Aes256, false),
        ("aes-gcm", Aes256Gcm, false),
        ("oaep", Aes256, false),
        ("two-groups", Aes256, true),
        ("old-rc2", Aes128, true),
        ("old-3des", Aes128, true),
        ("old-rc4", Aes128, true),
    ] {
        let file = data(&format!("{name}.pdf"));
        for (is_bob, holder) in [(false, &alice), (true, &bob)] {
            let mut document = Document::load(&file).unwrap();
            assert!(document.is_encrypted(), "{name}");
            assert!(matches!(document.decrypt(b""), Err(Error::Unsupported(_))));
            let opened = holder.open(&mut document);
            if is_bob && !both {
                assert!(matches!(opened, Err(Error::Decryption(_))), "{name}");
                assert!(document.is_encrypted());
                continue;
            }
            opened.unwrap_or_else(|error| panic!("{name}: {error}"));
            assert!(!document.is_encrypted() && document.was_encrypted());
            reading(&document);
            let how = document.decryption().unwrap();
            assert_eq!(how.algorithm, Some(algorithm), "{name}");
            assert_eq!(how.encrypt_metadata, name != "aes-256-clear-metadata");
            if name == "two-groups" && is_bob {
                let allowed = Permissions {
                    print: true,
                    accessibility: true,
                    ..Permissions::NONE
                };
                assert_eq!(
                    (how.password, how.permissions),
                    (PasswordKind::User, allowed)
                );
            } else {
                assert_eq!(how.password, PasswordKind::Owner);
                assert_eq!(how.permissions, Permissions::ALL);
            }
            let code = if name == "aes-256-code" {
                Integrity::Valid
            } else {
                Integrity::NotProtected
            };
            assert_eq!(document.integrity(&file), code, "{name}");
        }
    }
}

#[test]
fn files_of_our_own() {
    let (alice, bob) = (Holder::new("alice"), Holder::new("bob"));
    let mut plain = sample_document(3);
    let metadata = plain.add_object(Stream::new(
        Dictionary::from_iter([("Type", Object::name("Metadata"))]),
        b"<x:xmpmeta>open to all</x:xmpmeta>".to_vec(),
    ));
    let print_only = Permissions {
        print: true,
        accessibility: true,
        ..Permissions::NONE
    };
    let oaep = KeyTransport::Oaep {
        hash: HashAlgorithm::Sha256,
        mask: HashAlgorithm::Sha256,
    };
    for (index, (algorithm, transport, integrity_check, encrypt_metadata)) in [
        (Aes128, KeyTransport::Pkcs1v15, false, true),
        (Aes256, KeyTransport::Pkcs1v15, true, false),
        (Aes256, oaep, false, true),
        (Aes256Gcm, KeyTransport::Pkcs1v15, true, true),
    ]
    .into_iter()
    .enumerate()
    {
        let settings = CertificateEncryption {
            algorithm,
            recipients: vec![
                Recipients {
                    certificates: vec![alice.certificate.clone()],
                    permissions: None,
                },
                Recipients {
                    certificates: vec![bob.certificate.clone()],
                    permissions: Some(print_only),
                },
            ],
            transport,
            encrypt_metadata,
            integrity_check,
            seed: Some(format!("recipients {index}").into_bytes()),
        };
        let files = [
            plain.save_encrypted_for(&settings).unwrap(),
            plain.save_modern_encrypted_for(&settings).unwrap(),
        ];
        assert!(files[0] == plain.save_encrypted_for(&settings).unwrap());
        for (layout, file) in files.iter().enumerate() {
            if let Ok(folder) = std::env::var("PDFC_RECIPIENTS_OUT") {
                let path = PathBuf::from(folder).join(format!("ours-{index}-{layout}.pdf"));
                std::fs::write(path, file).unwrap();
            }
            let readable = file.windows(11).any(|bytes| bytes == b"open to all");
            assert_eq!(readable, !encrypt_metadata);
            for (holder, allowed) in [(&alice, Permissions::ALL), (&bob, print_only)] {
                let mut document = Document::load(file).unwrap();
                holder.open(&mut document).unwrap();
                let how = document.decryption().unwrap();
                assert_eq!(how.permissions, allowed);
                assert_eq!(how.algorithm, Some(algorithm));
                assert_values_preserved(&plain, &document);
                let actual = decoded_streams(&document);
                for (id, stream) in decoded_streams(&plain) {
                    assert!(actual.get(&id) == Some(&stream), "{algorithm:?} {id:?}");
                }
                assert!(document.objects.contains_key(&metadata));
                let code = if integrity_check {
                    Integrity::Valid
                } else {
                    Integrity::NotProtected
                };
                assert_eq!(document.integrity(file), code);
            }
        }
    }
}

#[test]
fn what_is_refused() {
    let alice = Holder::new("alice");
    let plain = sample_document(1);
    let good = CertificateEncryption::aes256(&[&alice.certificate]);
    let refused = |settings: &CertificateEncryption| {
        matches!(
            plain.save_encrypted_for(settings),
            Err(Error::Unsupported(_))
        )
    };
    assert!(!refused(&good));
    assert!(refused(&CertificateEncryption::aes256(&[])));
    assert!(refused(&CertificateEncryption::aes256(&[
        b"not a certificate"
    ])));
    // Its key may sign and nothing else.
    assert!(refused(&CertificateEncryption::aes256(&[&data(
        "signer.der"
    )])));
    for algorithm in [EncryptionAlgorithm::Rc4_40, Rc4_128] {
        assert!(refused(&CertificateEncryption {
            algorithm,
            ..good.clone()
        }));
    }
    assert!(refused(&CertificateEncryption {
        algorithm: Aes128,
        integrity_check: true,
        ..good.clone()
    }));

    let file = data("aes-256.pdf");
    let mut document = Document::load(&file).unwrap();
    let opened = document.decrypt_with_certificate(&alice.certificate, &mut |_| None);
    assert!(matches!(opened, Err(Error::Decryption(_))));
    // Another key than the container's.
    let opened = document.decrypt_with_certificate(&alice.certificate, &mut |_| Some(vec![7; 32]));
    assert!(matches!(opened, Err(Error::Decryption(_))));
    let opened = document.decrypt_with_certificate(&alice.certificate, &mut |_| Some(vec![7; 5]));
    assert!(matches!(opened, Err(Error::Decryption(_))));
    assert!(document.is_encrypted());
    alice.open(&mut document).unwrap();
    reading(&document);

    // A password file has no use for a certificate.
    let settings = pdfc_core::EncryptionSettings::aes256(b"user", b"owner");
    let file = plain.save_encrypted(&settings).unwrap();
    let mut document = Document::load(&file).unwrap();
    assert!(matches!(
        alice.open(&mut document),
        Err(Error::Unsupported(_))
    ));
}

/// Recipient lists with changed and cut bytes end in an error or a
/// document, never in a panic.
#[test]
fn damaged_recipient_lists() {
    let alice = Holder::new("alice");
    let mut rng = common::Rng::new(20_261_230);
    for name in ["two-groups.pdf", "oaep.pdf", "old-rc2.pdf"] {
        let file = data(name);
        let at = file
            .windows(11)
            .position(|bytes| bytes == b"/Recipients")
            .unwrap();
        for _ in 0..200 {
            let mut damaged = file.clone();
            for _ in 0..=rng.below(3) {
                let place = at + rng.below(900.min(file.len() - at));
                damaged[place] = b"0123456789abcdef"[rng.below(16)];
            }
            let Ok(mut document) = Document::load(&damaged) else {
                continue;
            };
            let _ = document.decrypt_with_certificate(&alice.certificate, &mut |key| {
                Some(vec![3; key.encrypted.len() % 40])
            });
        }
    }
    // No part of a certificate passes for one.
    let certificate = &alice.certificate;
    let document = sample_document(1);
    for cut in 0..certificate.len() {
        let settings = CertificateEncryption::aes256(&[&certificate[..cut]]);
        assert!(document.save_encrypted_for(&settings).is_err());
    }
}
