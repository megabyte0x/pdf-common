//! The accelerated MD5 compression function against the portable one and
//! the RFC 1321 test suite.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::compress_soft;
use crate::test_util::{Rng, pad};
use crate::to_hex;

/// A compression function over whole blocks.
type Compress = fn(&mut [u32; 4], &[[u8; 64]]);

/// RFC 1321 §3.3 initial state.
const IV: [u32; 4] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];

/// RFC 1321 Appendix A.5.
const VECTORS: &[(&[u8], &str)] = &[
    (b"", "d41d8cd98f00b204e9800998ecf8427e"),
    (b"a", "0cc175b9c0f1b6a831c399e269772661"),
    (b"abc", "900150983cd24fb0d6963f7d28e17f72"),
    (b"message digest", "f96b697d7cb7938d525a2f31aaf161d0"),
    (
        b"abcdefghijklmnopqrstuvwxyz",
        "c3fcd3d76192e4007dfb496cca67e13b",
    ),
    (
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789",
        "d174ab98d277d9f5a5611c2c9f419d9f",
    ),
    (
        b"12345678901234567890123456789012345678901234567890123456789012345678901234567890",
        "57edf4a22be3c955ac49da2e2107b67a",
    ),
];

/// Every available compression function, the portable one first.
fn implementations() -> Vec<(&'static str, Compress)> {
    #[cfg_attr(
        not(any(target_arch = "aarch64", target_arch = "x86_64")),
        allow(unused_mut)
    )]
    let mut all: Vec<(&'static str, Compress)> = vec![("soft", compress_soft)];
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    all.push(("scheduled", super::compress_scheduled));
    #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
    if super::avx512::available() {
        all.push(("avx512", |state, blocks| {
            assert!(super::avx512::compress_blocks(state, blocks));
        }));
    }
    all
}

fn digest_with(compress: Compress, msg: &[u8]) -> String {
    let mut state = IV;
    compress(&mut state, &pad::<64>(msg, 8, false));
    let bytes: Vec<u8> = state.iter().flat_map(|w| w.to_le_bytes()).collect();
    to_hex(&bytes)
}

#[test]
fn every_implementation_matches_rfc1321() {
    for (name, compress) in implementations() {
        for (msg, want) in VECTORS {
            assert_eq!(digest_with(compress, msg), *want, "{name}: {msg:?}");
        }
    }
}

#[test]
fn accelerated_matches_soft_on_random_input() {
    let mut rng = Rng(0x5eed_0001);
    for (name, compress) in implementations().into_iter().skip(1) {
        for count in (0..=40).chain([63, 64, 65, 200]) {
            let data = rng.bytes(count * 64);
            let blocks = data.as_chunks::<64>().0;
            let start: [u32; 4] = std::array::from_fn(|_| rng.next() as u32);
            let (mut want, mut got) = (start, start);
            compress_soft(&mut want, blocks);
            compress(&mut got, blocks);
            assert_eq!(got, want, "{name}: {count} blocks");
        }
        for len in 0..300 {
            let msg = rng.bytes(len);
            assert_eq!(
                digest_with(compress, &msg),
                digest_with(compress_soft, &msg),
                "{name}: {len} bytes"
            );
        }
    }
}

#[test]
fn many_short_messages_match_one_at_a_time() {
    let mut rng = Rng(0x5eed_0002);
    for count in (0..=33).chain([100]) {
        for len in [0, 1, 20, 25, 54, 55] {
            let messages: Vec<[u8; 55]> = (0..count).map(|_| rng.array()).collect();
            let want: Vec<_> = messages.iter().map(|m| super::digest(&m[..len])).collect();
            assert_eq!(
                super::digest_each(&messages, len),
                want,
                "{count} of {len} bytes"
            );
        }
    }
}
