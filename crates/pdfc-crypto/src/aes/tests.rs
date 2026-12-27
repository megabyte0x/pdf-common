//! The hardware AES backends against the bit-sliced implementation and
//! the FIPS 197 and SP 800-38A vectors.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::Aes;
use super::modes::{cbc_encrypt_pkcs7_with, decrypt_blocks_with};
use crate::test_util::{Rng, hex};

/// A cipher for `key` from every implementation available on this CPU,
/// the bit-sliced one first.
fn implementations(key: &[u8]) -> Vec<(String, Aes)> {
    #[cfg_attr(
        not(any(target_arch = "x86_64", target_arch = "aarch64")),
        allow(unused_mut)
    )]
    let mut all = vec![("soft".to_owned(), Aes::new_soft(key).unwrap())];
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    for backend in super::hw::Backend::all() {
        let cipher = Aes::new_with(key, backend).unwrap();
        assert!(cipher.hw().is_some());
        all.push((format!("{backend:?}"), cipher));
    }
    all
}

/// FIPS 197 Appendix C: key `00 01 02 ...`, plaintext and ciphertext.
const FIPS197: &[(usize, &str)] = &[
    (16, "69c4e0d86a7b0430d8cdb78070b4c55a"),
    (24, "dda97ca4864cdfe06eaf70a0ec0d7191"),
    (32, "8ea2b7ca516745bfeafc49904b496089"),
];

#[test]
fn every_implementation_matches_fips197() {
    let plain: [u8; 16] = hex("00112233445566778899aabbccddeeff").try_into().unwrap();
    for &(len, want) in FIPS197 {
        let key: Vec<u8> = (0..len as u8).collect();
        for (name, cipher) in implementations(&key) {
            let mut block = plain;
            cipher.encrypt_block(&mut block);
            assert_eq!(block.to_vec(), hex(want), "{name} AES-{}", len * 8);
            cipher.decrypt_block(&mut block);
            assert_eq!(block, plain, "{name} AES-{}", len * 8);
        }
    }
}

/// SP 800-38A F.1 and F.2: plaintext, IV, and per key the ECB and CBC
/// ciphertexts.
const SP800_PLAINTEXT: &str = concat!(
    "6bc1bee22e409f96e93d7e117393172a",
    "ae2d8a571e03ac9c9eb76fac45af8e51",
    "30c81c46a35ce411e5fbc1191a0a52ef",
    "f69f2445df4f9b17ad2b417be66c3710"
);
const SP800_IV: &str = "000102030405060708090a0b0c0d0e0f";
const SP800: &[(&str, &str, &str)] = &[
    (
        "2b7e151628aed2a6abf7158809cf4f3c",
        concat!(
            "3ad77bb40d7a3660a89ecaf32466ef97",
            "f5d3d58503b9699de785895a96fdbaaf",
            "43b1cd7f598ece23881b00e3ed030688",
            "7b0c785e27e8ad3f8223207104725dd4"
        ),
        concat!(
            "7649abac8119b246cee98e9b12e9197d",
            "5086cb9b507219ee95db113a917678b2",
            "73bed6b8e3c1743b7116e69e22229516",
            "3ff1caa1681fac09120eca307586e1a7"
        ),
    ),
    (
        "8e73b0f7da0e6452c810f32b809079e562f8ead2522c6b7b",
        concat!(
            "bd334f1d6e45f25ff712a214571fa5cc",
            "974104846d0ad3ad7734ecb3ecee4eef",
            "ef7afd2270e2e60adce0ba2face6444e",
            "9a4b41ba738d6c72fb16691603c18e0e"
        ),
        concat!(
            "4f021db243bc633d7178183a9fa071e8",
            "b4d9ada9ad7dedf4e5e738763f69145a",
            "571b242012fb7ae07fa9baac3df102e0",
            "08b0e27988598881d920a9e64f5615cd"
        ),
    ),
    (
        "603deb1015ca71be2b73aef0857d77811f352c073b6108d72d9810a30914dff4",
        concat!(
            "f3eed1bdb5d2a03c064b5a7e3db181f8",
            "591ccb10d410ed26dc5ba74a31362870",
            "b6ed21b99ca6f4f9f153e7b1beafed1d",
            "23304b7a39f9f3ff067d8d8f9e24ecc7"
        ),
        concat!(
            "f58c4c04d6e5f1ba779eabfb5f7bfbd6",
            "9cfc4e967edb808d679f777bc6702c7d",
            "39f23369a9d9bacfa530e26304231461",
            "b2eb05e2c39be9fcda6c19078c6a9d1b"
        ),
    ),
];

#[test]
fn every_implementation_matches_sp800_38a() {
    let plain = hex(SP800_PLAINTEXT);
    let iv: [u8; 16] = hex(SP800_IV).try_into().unwrap();
    for &(key, ecb, cbc) in SP800 {
        for (name, cipher) in implementations(&hex(key)) {
            assert_eq!(
                decrypt_blocks_with(&cipher, &hex(ecb), None).unwrap(),
                plain,
                "{name} ECB {key}"
            );
            assert_eq!(
                decrypt_blocks_with(&cipher, &hex(cbc), Some(&iv)).unwrap(),
                plain,
                "{name} CBC {key}"
            );
            let sealed = cbc_encrypt_pkcs7_with(&cipher, &iv, &plain);
            assert_eq!(sealed[..64], hex(cbc), "{name} CBC encrypt {key}");
        }
    }
}

/// Block counts that cover the 32-block and 8-block groups, the 4-block
/// steps and the single-block tails of every backend.
fn block_counts() -> impl Iterator<Item = usize> {
    (0..=80).chain([95, 96, 97, 127, 128, 129, 200, 257])
}

#[test]
fn hardware_matches_soft_on_random_input() {
    let mut rng = Rng(0x5eed_0ae5);
    for key_len in [16, 24, 32] {
        for count in block_counts() {
            let key = rng.bytes(key_len);
            let iv: [u8; 16] = rng.array();
            let data = rng.bytes(count * 16);
            let mut ciphers = implementations(&key).into_iter();
            let (_, soft) = ciphers.next().unwrap();
            let cbc = decrypt_blocks_with(&soft, &data, Some(&iv)).unwrap();
            let ecb = decrypt_blocks_with(&soft, &data, None).unwrap();
            let tail = rng.below(16);
            let plain = rng.bytes(count * 16 + tail);
            let sealed = cbc_encrypt_pkcs7_with(&soft, &iv, &plain);
            let block: [u8; 16] = rng.array();
            let (mut enc, mut dec) = (block, block);
            soft.encrypt_block(&mut enc);
            soft.decrypt_block(&mut dec);
            for (name, cipher) in ciphers {
                let what = format!("{name} AES-{} {count} blocks", key_len * 8);
                assert_eq!(
                    decrypt_blocks_with(&cipher, &data, Some(&iv)).unwrap(),
                    cbc,
                    "{what} CBC"
                );
                let mut into = vec![0xa5u8; data.len()];
                cipher
                    .cbc_decrypt_no_padding_into(&iv, &data, &mut into)
                    .unwrap();
                assert_eq!(into, cbc, "{what} CBC into");
                assert_eq!(
                    cipher.cbc_decrypt_pkcs7(&iv, &sealed).unwrap(),
                    plain,
                    "{what} PKCS#7 with expanded key"
                );
                assert_eq!(
                    decrypt_blocks_with(&cipher, &data, None).unwrap(),
                    ecb,
                    "{what} ECB"
                );
                assert_eq!(
                    cbc_encrypt_pkcs7_with(&cipher, &iv, &plain),
                    sealed,
                    "{what} encrypt"
                );
                let (mut e, mut d) = (block, block);
                cipher.encrypt_block(&mut e);
                cipher.decrypt_block(&mut d);
                assert_eq!((e, d), (enc, dec), "{what} single block");
            }
        }
    }
}

#[test]
fn hardware_rejects_partial_blocks_like_soft() {
    let key = [3u8; 16];
    for (name, cipher) in implementations(&key) {
        for len in [1, 15, 17, 31, 33] {
            assert!(
                decrypt_blocks_with(&cipher, &vec![0; len], None).is_err(),
                "{name} {len}"
            );
            let mut out = vec![0; len];
            assert!(
                cipher
                    .cbc_decrypt_no_padding_into(&[0; 16], &vec![0; len], &mut out)
                    .is_err(),
                "{name} {len} into"
            );
        }
        // The output must be exactly as long as the input: one byte short,
        // one byte long, and the empty-for-empty case that is accepted.
        for (data_len, out_len) in [(32, 31), (32, 33), (16, 0), (0, 16)] {
            let mut out = vec![0; out_len];
            assert!(
                cipher
                    .cbc_decrypt_no_padding_into(&[0; 16], &vec![0; data_len], &mut out)
                    .is_err(),
                "{name} {data_len} into {out_len}"
            );
        }
        let mut empty = [0u8; 0];
        cipher
            .cbc_decrypt_no_padding_into(&[0; 16], &[], &mut empty)
            .unwrap();
    }
}

#[test]
fn expanded_key_restarts_the_chain_for_each_message() {
    let mut rng = Rng(0x2739_aa01);
    for len in [16, 24, 32] {
        let key = rng.bytes(len);
        let cipher = Aes::new(&key).unwrap();
        let soft = Aes::new_soft(&key).unwrap();
        for size in [0, 15, 16, 17, 127, 128, 129, 1024] {
            let plain = rng.bytes(size);
            for _ in 0..2 {
                let iv = rng.array();
                assert_eq!(
                    cipher.cbc_encrypt_pkcs7(&iv, &plain),
                    cbc_encrypt_pkcs7_with(&soft, &iv, &plain)
                );
            }
        }
    }
}
