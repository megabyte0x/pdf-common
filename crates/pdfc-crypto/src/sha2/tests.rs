//! The accelerated SHA-256 and SHA-512 compression functions against the
//! portable ones and the FIPS 180-4 example vectors.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::{sha256, sha512};
use crate::test_util::{Rng, pad};
use crate::to_hex;

type Compress256 = fn(&mut [u32; 8], &[[u8; 64]]);
type Compress512 = fn(&mut [u64; 8], &[[u8; 128]]);

/// Messages of the NIST examples (one block, two blocks for SHA-256, two
/// blocks for SHA-512) and the million-`a` message, with their SHA-256
/// and SHA-512 digests.
fn vectors() -> Vec<(Vec<u8>, &'static str, &'static str)> {
    vec![
        (
            b"".to_vec(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce\
             47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e",
        ),
        (
            b"abc".to_vec(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
             2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
        ),
        (
            b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq".to_vec(),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
            "204a8fc6dda82f0a0ced7beb8e08a41657c16ef468b228a8279be331a703c335\
             96fd15c13b1b07f9aa1d3bea57789ca031ad85c7a71dd70354ec631238ca3445",
        ),
        (
            b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmno\
              ijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu"
                .to_vec(),
            "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1",
            "8e959b75dae313da8cf4f72814fc143f8f7779c6eb9f7fa17299aeadb6889018\
             501d289e4900f7e4331b99dec4b5433ac7d329eeb6dd26545e96e55b874be909",
        ),
        (
            vec![b'a'; 1_000_000],
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0",
            "e718483d0ce769644e2e42c7bc15b4638e1f98b13b2044285632a803afa973eb\
             de0ff244877ea60a4cb0432ce577c31beb009c5c2c49aa2e4eadb217ad8cc09b",
        ),
    ]
}

/// Every available SHA-256 compression function, the portable one first.
fn implementations_256() -> Vec<(&'static str, Compress256)> {
    #[cfg_attr(not(target_arch = "x86_64"), allow(unused_mut))]
    let mut all: Vec<(&'static str, Compress256)> = vec![("soft", sha256::compress_soft)];
    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    if std::arch::is_aarch64_feature_detected!("sha2") {
        all.push(("arm", sha256::compress_blocks));
    }
    #[cfg(target_arch = "x86_64")]
    if super::sha256_ni::available() {
        all.push(("sha-ni", |state, blocks| {
            assert!(super::sha256_ni::compress_blocks(state, blocks));
        }));
    }
    all
}

/// Every available SHA-512 compression function, the portable one first.
fn implementations_512() -> Vec<(&'static str, Compress512)> {
    #[cfg_attr(not(all(target_arch = "x86_64", pdfc_avx512)), allow(unused_mut))]
    let mut all: Vec<(&'static str, Compress512)> = vec![("soft", sha512::compress_soft)];
    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    if std::arch::is_aarch64_feature_detected!("sha3") {
        all.push(("arm", sha512::compress_blocks));
    }
    #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
    if super::sha512_avx512::available() {
        all.push(("avx512", |state, blocks| {
            assert!(super::sha512_avx512::compress_blocks(state, blocks));
        }));
    }
    all
}

fn sha256_with(compress: Compress256, msg: &[u8]) -> String {
    let mut state = sha256::H0;
    compress(&mut state, &pad::<64>(msg, 8, true));
    let bytes: Vec<u8> = state.iter().flat_map(|w| w.to_be_bytes()).collect();
    to_hex(&bytes)
}

fn sha512_with(compress: Compress512, msg: &[u8]) -> String {
    let mut state = sha512::H0_512;
    compress(&mut state, &pad::<128>(msg, 16, true));
    let bytes: Vec<u8> = state.iter().flat_map(|w| w.to_be_bytes()).collect();
    to_hex(&bytes)
}

#[test]
fn every_implementation_matches_fips180_vectors() {
    for (msg, want256, want512) in vectors() {
        for (name, compress) in implementations_256() {
            assert_eq!(
                sha256_with(compress, &msg),
                want256,
                "sha256 {name}: {} bytes",
                msg.len()
            );
        }
        for (name, compress) in implementations_512() {
            assert_eq!(
                sha512_with(compress, &msg),
                want512,
                "sha512 {name}: {} bytes",
                msg.len()
            );
        }
    }
}

/// Block counts that cover the SHA-512 path's four-block groups and every
/// remainder, and long runs.
const COUNTS: [usize; 9] = [41, 42, 43, 44, 45, 63, 64, 65, 200];

#[test]
fn accelerated_sha256_matches_soft_on_random_input() {
    let mut rng = Rng(0x5eed_0256);
    for (name, compress) in implementations_256().into_iter().skip(1) {
        for count in (0..=40).chain(COUNTS) {
            let data = rng.bytes(count * 64);
            let blocks = data.as_chunks::<64>().0;
            let start: [u32; 8] = std::array::from_fn(|_| rng.next() as u32);
            let (mut want, mut got) = (start, start);
            sha256::compress_soft(&mut want, blocks);
            compress(&mut got, blocks);
            assert_eq!(got, want, "{name}: {count} blocks");
        }
        for len in 0..300 {
            let msg = rng.bytes(len);
            assert_eq!(
                sha256_with(compress, &msg),
                sha256_with(sha256::compress_soft, &msg),
                "{name}: {len} bytes"
            );
        }
    }
}

#[test]
fn accelerated_sha512_matches_soft_on_random_input() {
    let mut rng = Rng(0x5eed_0512);
    for (name, compress) in implementations_512().into_iter().skip(1) {
        for count in (0..=40).chain(COUNTS) {
            let data = rng.bytes(count * 128);
            let blocks = data.as_chunks::<128>().0;
            let start: [u64; 8] = std::array::from_fn(|_| rng.next());
            let (mut want, mut got) = (start, start);
            sha512::compress_soft(&mut want, blocks);
            compress(&mut got, blocks);
            assert_eq!(got, want, "{name}: {count} blocks");
        }
        for len in 0..600 {
            let msg = rng.bytes(len);
            assert_eq!(
                sha512_with(compress, &msg),
                sha512_with(sha512::compress_soft, &msg),
                "{name}: {len} bytes"
            );
        }
    }
}
