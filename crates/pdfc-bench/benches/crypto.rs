//! pdfc-crypto against OpenSSL 3 (target, `industry-refs`) and `RustCrypto` `md-5` / `sha2` / `aes` + `cbc` (context).
#![allow(missing_docs, clippy::expect_used)]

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
    group.context("sha512/sha2", || sha2::Sha512::digest(black_box(&data)));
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

fn main() {
    pdfc_bench::check_industry_refs();
    let mut h = Harness::from_args();
    hashes(&mut h);
    aes_cbc(&mut h);
    h.finish();
}
