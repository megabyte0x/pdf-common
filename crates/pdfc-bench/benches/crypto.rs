//! pdfc-crypto against OpenSSL 3 (target, `industry-refs`) and `RustCrypto` `md-5` / `sha2` / `aes` + `cbc` (context).
//!
//! The signature races check one valid Wycheproof signature per scheme,
//! hashing the message included, against OpenSSL and against the `rsa`,
//! `p256` and `ed25519-dalek` crates (context).
#![allow(missing_docs, clippy::expect_used, clippy::panic)]

use std::hint::black_box;

use aes::cipher::{BlockModeDecrypt, KeyIvInit, block_padding::Pkcs7};
use md5::Digest as _;
#[cfg(feature = "industry-refs")]
use openssl::hash::{MessageDigest, hash};
#[cfg(feature = "industry-refs")]
use openssl::symm::{Cipher, decrypt};
use pdfc_bench::harness::{Harness, Throughput};
use pdfc_bench::random_bytes;

fn hashes(h: &mut Harness) {
    let data = random_bytes(4 << 20);
    #[cfg(feature = "industry-refs")]
    {
        assert_eq!(
            pdfc_crypto::md5::digest(&data)[..],
            hash(MessageDigest::md5(), &data).expect("openssl md5")[..]
        );
        assert_eq!(
            pdfc_crypto::sha2::sha256(&data)[..],
            hash(MessageDigest::sha256(), &data).expect("openssl sha256")[..]
        );
        assert_eq!(
            pdfc_crypto::sha2::sha512(&data)[..],
            hash(MessageDigest::sha512(), &data).expect("openssl sha512")[..]
        );
    }

    let mut group = h.group("hash-4MB");
    group
        .throughput(Throughput::Bytes(data.len() as u64))
        .ours("md5/pdfc-crypto", || {
            pdfc_crypto::md5::digest(black_box(&data))
        });
    #[cfg(feature = "industry-refs")]
    group.reference("md5/openssl", || {
        hash(MessageDigest::md5(), black_box(&data)).expect("openssl md5")
    });
    group
        .context("md5/md-5", || md5::Md5::digest(black_box(&data)))
        .ours("sha256/pdfc-crypto", || {
            pdfc_crypto::sha2::sha256(black_box(&data))
        });
    #[cfg(feature = "industry-refs")]
    group.reference("sha256/openssl", || {
        hash(MessageDigest::sha256(), black_box(&data)).expect("openssl sha256")
    });
    group
        .context("sha256/sha2", || sha2::Sha256::digest(black_box(&data)))
        .ours("sha512/pdfc-crypto", || {
            pdfc_crypto::sha2::sha512(black_box(&data))
        });
    #[cfg(feature = "industry-refs")]
    group.reference("sha512/openssl", || {
        hash(MessageDigest::sha512(), black_box(&data)).expect("openssl sha512")
    });
    group
        .context("sha512/sha2", || sha2::Sha512::digest(black_box(&data)))
        .ours("sha1/pdfc-crypto", || {
            pdfc_crypto::sha1::digest(black_box(&data))
        });
    #[cfg(feature = "industry-refs")]
    group.reference("sha1/openssl", || {
        hash(MessageDigest::sha1(), black_box(&data)).expect("openssl sha1")
    });
    group
        .context("sha1/sha1", || sha1::Sha1::digest(black_box(&data)))
        .ours("sha3-256/pdfc-crypto", || {
            pdfc_crypto::sha3::sha3_256(black_box(&data))
        });
    #[cfg(feature = "industry-refs")]
    group.reference("sha3-256/openssl", || {
        hash(MessageDigest::sha3_256(), black_box(&data)).expect("openssl sha3-256")
    });
    group.context("sha3-256/sha3", || sha3::Sha3_256::digest(black_box(&data)));
}

/// The key fields and the first valid test of one of pdfc-crypto's
/// Wycheproof files: `(key fields, message, signature)`.
fn vector(name: &str) -> (Vec<Vec<u8>>, Vec<u8>, Vec<u8>) {
    fn unhex(hex: &str) -> Vec<u8> {
        if hex == "-" {
            return Vec::new();
        }
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"))
            .collect()
    }
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../pdfc-crypto/tests/data")
        .join(name);
    let text = std::fs::read_to_string(&path).expect("vector file");
    let mut key = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        match fields[0] {
            "K" => {
                // An RSA key is two numbers; the others name a curve first.
                let start = if fields[1] == "rsa" { 2 } else { 3 };
                key = fields[start..].iter().map(|field| unhex(field)).collect();
            }
            // A message of some length, so hashing takes part.
            "T" if fields[2] == "valid" && fields[3].len() >= 16 => {
                return (key, unhex(fields[3]), unhex(fields[4]));
            }
            _ => {}
        }
    }
    panic!("{name}: no valid test");
}

#[cfg(feature = "industry-refs")]
mod openssl_keys {
    use openssl::bn::{BigNum, BigNumContext};
    use openssl::ec::{EcGroup, EcKey, EcPoint};
    use openssl::hash::MessageDigest;
    use openssl::nid::Nid;
    use openssl::pkey::{Id, PKey, Public};
    use openssl::rsa::{Padding, Rsa};
    use openssl::sign::{RsaPssSaltlen, Verifier};

    pub(super) fn rsa(modulus: &[u8], exponent: &[u8]) -> PKey<Public> {
        let key = Rsa::from_public_components(
            BigNum::from_slice(modulus).expect("modulus"),
            BigNum::from_slice(exponent).expect("exponent"),
        )
        .expect("rsa key");
        PKey::from_rsa(key).expect("pkey")
    }

    pub(super) fn ec(curve: Nid, point: &[u8]) -> PKey<Public> {
        let group = EcGroup::from_curve_name(curve).expect("curve");
        let mut context = BigNumContext::new().expect("context");
        let point = EcPoint::from_bytes(&group, point, &mut context).expect("point");
        PKey::from_ec_key(EcKey::from_public_key(&group, &point).expect("ec key")).expect("pkey")
    }

    pub(super) fn raw(id: Id, bytes: &[u8]) -> PKey<Public> {
        PKey::public_key_from_raw_bytes(bytes, id).expect("raw key")
    }

    pub(super) fn verify(
        key: &PKey<Public>,
        digest: MessageDigest,
        pss_salt: Option<i32>,
        message: &[u8],
        signature: &[u8],
    ) -> bool {
        let mut verifier = Verifier::new(digest, key).expect("verifier");
        if let Some(salt) = pss_salt {
            verifier
                .set_rsa_padding(Padding::PKCS1_PSS)
                .expect("padding");
            verifier
                .set_rsa_pss_saltlen(RsaPssSaltlen::custom(salt))
                .expect("salt");
            verifier.set_rsa_mgf1_md(digest).expect("mgf1");
        }
        verifier.update(message).expect("update");
        verifier.verify(signature).expect("verify")
    }

    pub(super) fn verify_raw(key: &PKey<Public>, message: &[u8], signature: &[u8]) -> bool {
        Verifier::new_without_digest(key)
            .expect("verifier")
            .verify_oneshot(signature, message)
            .expect("verify")
    }
}

#[allow(clippy::too_many_lines)]
fn signatures(h: &mut Harness) {
    use ed25519_dalek::Verifier as _;
    #[cfg(feature = "industry-refs")]
    use openssl::{nid::Nid, pkey::Id};
    use pdfc_crypto::ec::{Curve, EcPublicKey};
    use pdfc_crypto::eddsa::{Ed448PublicKey, Ed25519PublicKey};
    use pdfc_crypto::hash::HashAlgorithm;
    use pdfc_crypto::rsa::{MaskGeneration, RsaPublicKey};
    use pdfc_crypto::sha2::{sha256, sha384};

    let mut group = h.group("signature-verify");

    // RSA 2048 with PKCS #1 v1.5 padding and SHA-256.
    let (key, message, signature) = vector("rsa_signature_2048_sha256.tsv");
    let ours = RsaPublicKey::new(&key[0], &key[1]).expect("rsa key");
    let rust = rsa::PublicKey::new(
        rsa::BoxedUint::from_be_slice_vartime(&key[0]),
        rsa::BoxedUint::from_be_slice_vartime(&key[1]),
    )
    .expect("rsa key");
    let rust_pkcs1 = rsa::pkcs1v15::VerifyingKey::<sha2::Sha256>::new(rust.clone());
    let rust_signature = rsa::pkcs1v15::Signature::try_from(&signature[..]).expect("signature");
    assert!(ours.verify_pkcs1_v15(HashAlgorithm::Sha256, &sha256(&message), &signature));
    assert!(rust_pkcs1.verify(&message, &rust_signature).is_ok());
    group.ours("rsa2048-pkcs1/pdfc-crypto", || {
        ours.verify_pkcs1_v15(
            HashAlgorithm::Sha256,
            &sha256(black_box(&message)),
            black_box(&signature),
        )
    });
    #[cfg(feature = "industry-refs")]
    {
        let key = openssl_keys::rsa(&key[0], &key[1]);
        assert!(openssl_keys::verify(
            &key,
            MessageDigest::sha256(),
            None,
            &message,
            &signature
        ));
        group.reference("rsa2048-pkcs1/openssl", || {
            openssl_keys::verify(
                &key,
                MessageDigest::sha256(),
                None,
                black_box(&message),
                black_box(&signature),
            )
        });
    }
    group.context("rsa2048-pkcs1/rsa", || {
        rust_pkcs1
            .verify(black_box(&message), black_box(&rust_signature))
            .is_ok()
    });

    // RSA 2048 with PSS padding, SHA-256 and a 32-byte salt.
    let (key, message, signature) = vector("rsa_pss_2048_sha256_mgf1_32.tsv");
    let ours = RsaPublicKey::new(&key[0], &key[1]).expect("rsa key");
    let mask = MaskGeneration::Mgf1(HashAlgorithm::Sha256);
    let rust_pss = rsa::pss::VerifyingKey::<sha2::Sha256>::new_with_salt_len(rust, 32);
    let rust_signature = rsa::pss::Signature::try_from(&signature[..]).expect("signature");
    assert!(ours.verify_pss(
        HashAlgorithm::Sha256,
        mask,
        32,
        &sha256(&message),
        &signature
    ));
    assert!(rust_pss.verify(&message, &rust_signature).is_ok());
    group.ours("rsa2048-pss/pdfc-crypto", || {
        ours.verify_pss(
            HashAlgorithm::Sha256,
            mask,
            32,
            &sha256(black_box(&message)),
            black_box(&signature),
        )
    });
    #[cfg(feature = "industry-refs")]
    {
        let key = openssl_keys::rsa(&key[0], &key[1]);
        assert!(openssl_keys::verify(
            &key,
            MessageDigest::sha256(),
            Some(32),
            &message,
            &signature
        ));
        group.reference("rsa2048-pss/openssl", || {
            openssl_keys::verify(
                &key,
                MessageDigest::sha256(),
                Some(32),
                black_box(&message),
                black_box(&signature),
            )
        });
    }
    group.context("rsa2048-pss/rsa", || {
        rust_pss
            .verify(black_box(&message), black_box(&rust_signature))
            .is_ok()
    });

    // ECDSA on P-256 with SHA-256.
    let (key, message, signature) = vector("ecdsa_secp256r1_sha256.tsv");
    let ours = EcPublicKey::from_sec1(Curve::P256, &key[0]).expect("ec key");
    let rust = p256::ecdsa::VerifyingKey::from_sec1_bytes(&key[0]).expect("ec key");
    let rust_signature = p256::ecdsa::Signature::from_der(&signature).expect("signature");
    assert!(ours.verify_der(&sha256(&message), &signature));
    assert!(rust.verify(&message, &rust_signature).is_ok());
    group.ours("ecdsa-p256/pdfc-crypto", || {
        ours.verify_der(&sha256(black_box(&message)), black_box(&signature))
    });
    #[cfg(feature = "industry-refs")]
    {
        let key = openssl_keys::ec(Nid::X9_62_PRIME256V1, &key[0]);
        assert!(openssl_keys::verify(
            &key,
            MessageDigest::sha256(),
            None,
            &message,
            &signature
        ));
        group.reference("ecdsa-p256/openssl", || {
            openssl_keys::verify(
                &key,
                MessageDigest::sha256(),
                None,
                black_box(&message),
                black_box(&signature),
            )
        });
    }
    group.context("ecdsa-p256/p256", || {
        rust.verify(black_box(&message), black_box(&rust_signature))
            .is_ok()
    });

    // ECDSA on P-384 with SHA-384.
    let (key, message, signature) = vector("ecdsa_secp384r1_sha384.tsv");
    let ours = EcPublicKey::from_sec1(Curve::P384, &key[0]).expect("ec key");
    assert!(ours.verify_der(&sha384(&message), &signature));
    group.ours("ecdsa-p384/pdfc-crypto", || {
        ours.verify_der(&sha384(black_box(&message)), black_box(&signature))
    });
    #[cfg(feature = "industry-refs")]
    {
        let key = openssl_keys::ec(Nid::SECP384R1, &key[0]);
        assert!(openssl_keys::verify(
            &key,
            MessageDigest::sha384(),
            None,
            &message,
            &signature
        ));
        group.reference("ecdsa-p384/openssl", || {
            openssl_keys::verify(
                &key,
                MessageDigest::sha384(),
                None,
                black_box(&message),
                black_box(&signature),
            )
        });
    }

    // Ed25519.
    let (key, message, signature) = vector("ed25519.tsv");
    let ours = Ed25519PublicKey::from_bytes(&key[0]).expect("ed25519 key");
    let rust = ed25519_dalek::VerifyingKey::from_bytes(key[0][..].try_into().expect("32 bytes"))
        .expect("ed25519 key");
    let rust_signature =
        ed25519_dalek::Signature::from_bytes(signature[..].try_into().expect("64 bytes"));
    assert!(ours.verify(&message, &signature));
    assert!(rust.verify(&message, &rust_signature).is_ok());
    group.ours("ed25519/pdfc-crypto", || {
        ours.verify(black_box(&message), black_box(&signature))
    });
    #[cfg(feature = "industry-refs")]
    {
        let key = openssl_keys::raw(Id::ED25519, &key[0]);
        assert!(openssl_keys::verify_raw(&key, &message, &signature));
        group.reference("ed25519/openssl", || {
            openssl_keys::verify_raw(&key, black_box(&message), black_box(&signature))
        });
    }
    group.context("ed25519/ed25519-dalek", || {
        rust.verify(black_box(&message), black_box(&rust_signature))
            .is_ok()
    });

    // Ed448.
    let (key, message, signature) = vector("ed448.tsv");
    let ours = Ed448PublicKey::from_bytes(&key[0]).expect("ed448 key");
    assert!(ours.verify(&message, &signature));
    group.ours("ed448/pdfc-crypto", || {
        ours.verify(black_box(&message), black_box(&signature))
    });
    #[cfg(feature = "industry-refs")]
    {
        let key = openssl_keys::raw(Id::ED448, &key[0]);
        assert!(openssl_keys::verify_raw(&key, &message, &signature));
        group.reference("ed448/openssl", || {
            openssl_keys::verify_raw(&key, black_box(&message), black_box(&signature))
        });
    }
}

fn aes_cbc(h: &mut Harness) {
    let key = [7u8; 32];
    let iv = [9u8; 16];
    let plain = random_bytes(1 << 20);
    let cipher = pdfc_crypto::aes::cbc_encrypt_pkcs7(&key, &iv, &plain).expect("encrypt");
    #[cfg(feature = "industry-refs")]
    {
        let openssl_plain =
            decrypt(Cipher::aes_256_cbc(), &key, Some(&iv), &cipher).expect("openssl decrypt");
        assert_eq!(openssl_plain, plain);
    }

    let mut group = h.group("aes256-cbc-decrypt-1MB");
    group
        .throughput(Throughput::Bytes(plain.len() as u64))
        .ours("pdfc-crypto", || {
            pdfc_crypto::aes::cbc_decrypt_pkcs7(&key, &iv, black_box(&cipher)).expect("decrypt")
        });
    #[cfg(feature = "industry-refs")]
    group.reference("openssl", || {
        decrypt(Cipher::aes_256_cbc(), &key, Some(&iv), black_box(&cipher))
            .expect("openssl decrypt")
    });
    group.context("aes+cbc", || {
        cbc::Decryptor::<aes::Aes256>::new(&key.into(), &iv.into())
            .decrypt_padded_vec::<Pkcs7>(black_box(&cipher))
            .expect("decrypt")
    });
}

/// AES-256 in Galois/Counter Mode, as the `/AESV4` crypt filter of ISO/TS
/// 32003 uses it: one megabyte under one nonce, and the same megabyte as
/// 256 strings of 4 KiB, which is nearer to a PDF's many small streams.
/// These races stand alone for now.
fn aes_gcm(h: &mut Harness) {
    let cipher = pdfc_crypto::aes::Aes::new(&[7u8; 32]).expect("key");
    let nonce = [9u8; 12];
    let plain = random_bytes(1 << 20);
    let sealed = cipher.gcm_encrypt(&nonce, b"", &plain).expect("seal");
    let pieces: Vec<Vec<u8>> = plain
        .chunks(4096)
        .map(|piece| cipher.gcm_encrypt(&nonce, b"", piece).expect("seal"))
        .collect();

    let mut group = h.group("aes256-gcm-decrypt-1MB");
    group
        .throughput(Throughput::Bytes(plain.len() as u64))
        .ours("pdfc-crypto", || {
            cipher
                .gcm_decrypt(&nonce, b"", black_box(&sealed))
                .expect("open")
        });
    drop(group);
    let mut group = h.group("aes256-gcm-encrypt-1MB");
    group
        .throughput(Throughput::Bytes(plain.len() as u64))
        .ours("pdfc-crypto", || {
            cipher
                .gcm_encrypt(&nonce, b"", black_box(&plain))
                .expect("seal")
        });
    drop(group);
    let mut group = h.group("aes256-gcm-decrypt-256x4KiB");
    group
        .throughput(Throughput::Bytes(plain.len() as u64))
        .ours("pdfc-crypto", || {
            pieces
                .iter()
                .map(|piece| {
                    cipher
                        .gcm_decrypt(&nonce, b"", black_box(piece))
                        .expect("open")
                        .len()
                })
                .sum::<usize>()
        });
}

/// Whole signed PDFs from pdfc-sign's test files: load the document, find
/// the signature, check the byte range, the container, the timestamp and
/// the path to the trusted root. No other crate in this bench verifies PDF
/// signatures, so these races stand alone.
fn signed_pdfs(h: &mut Harness) {
    use pdfc_sign::changes::LaterChanges;
    use pdfc_sign::pdf::{VerifyOptions, signatures};
    use pdfc_sign::revocation::RevocationStatus;
    use pdfc_sign::x509::Certificate;

    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../pdfc-sign/tests/data");
    let root = std::fs::read(folder.join("root.der")).expect("root certificate");
    let anchors = [Certificate::parse(&root).expect("root certificate")];
    let options = VerifyOptions {
        anchors: &anchors,
        // 2026-12-29 12:00 UTC, when the files were signed.
        now: Some(1_798_545_600),
        ..VerifyOptions::default()
    };
    let verify = |file: &[u8]| -> usize {
        let document = pdfc_core::Document::load(file).expect("load");
        signatures(&document)
            .iter()
            .filter(|signature| {
                let report = signature.verify(file, &options);
                report.is_intact() && report.trust.is_some_and(|trust| trust.is_ok())
            })
            .count()
    };
    let mut group = h.group("signature-verify-pdf");
    for (id, name, expected) in [
        ("rsa2048", "rsa-pkcs1-sha256.pdf", 1),
        ("ecdsa-p256", "ecdsa-p256.pdf", 1),
        ("rsa2048-timestamped", "timestamped.pdf", 1),
        ("two-signers", "two-signatures.pdf", 2),
    ] {
        let file = std::fs::read(folder.join(name)).expect("signed file");
        assert_eq!(verify(&file), expected, "{name}");
        group.ours(format!("{id}/pdfc-sign"), || verify(black_box(&file)));
    }

    // Revocation from the document security store, on top of the above.
    let stored = std::fs::read(folder.join("security-store.pdf")).expect("signed file");
    let with_revocation = |file: &[u8]| -> usize {
        let document = pdfc_core::Document::load(file).expect("load");
        signatures(&document)
            .iter()
            .filter(|signature| {
                signature.verify(file, &options).revocation == Some(RevocationStatus::Good)
            })
            .count()
    };
    assert_eq!(with_revocation(&stored), 1);
    group.ours("rsa2048-revocation-store/pdfc-sign", || {
        with_revocation(black_box(&stored))
    });

    // Signing, without the signer's own work: the revision with room for
    // the signature, the hash, the container, and putting it in.
    let unsigned = std::fs::read(folder.join("unsigned.pdf")).expect("unsigned file");
    let certificate = std::fs::read(folder.join("signer.der")).expect("signer certificate");
    let identity = pdfc_sign::encode::SignerIdentity {
        certificate: &certificate,
        chain: &[],
        scheme: pdfc_sign::algorithm::SignatureScheme::RsaPkcs1(
            pdfc_crypto::hash::HashAlgorithm::Sha256,
        ),
    };
    let sign = |file: &[u8]| -> usize {
        let options = pdfc_sign::signing::SigningOptions::default();
        let signed = pdfc_sign::signing::sign(
            file,
            &options,
            &identity,
            &mut |_| Ok(vec![0x5a; 256]),
            None,
        )
        .expect("sign");
        signed.len()
    };
    assert!(sign(&unsigned) > unsigned.len() + 32_768);
    group.ours("prepare-and-wrap-signature/pdfc-sign", || {
        sign(black_box(&unsigned))
    });

    // What a second signature changed after the first.
    let two = std::fs::read(folder.join("two-signatures.pdf")).expect("signed file");
    let changes = |file: &[u8]| -> Option<LaterChanges> {
        let document = pdfc_core::Document::load(file).expect("load");
        signatures(&document)
            .first()?
            .later_changes(file, &document)
    };
    assert_eq!(changes(&two), Some(LaterChanges::FormFillingAndSigning));
    group.ours("later-changes-two-signers/pdfc-sign", || {
        changes(black_box(&two))
    });
}

fn main() {
    pdfc_bench::check_industry_refs();
    let mut h = Harness::from_args();
    hashes(&mut h);
    aes_cbc(&mut h);
    aes_gcm(&mut h);
    signatures(&mut h);
    signed_pdfs(&mut h);
    h.finish();
}
