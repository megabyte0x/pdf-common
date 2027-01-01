#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::to_hex;

#[test]
fn fips_202_examples() {
    assert_eq!(
        to_hex(&sha3_256(b"")),
        "a7ffc6f8bf1ed76651c14756a061d662f580ff4de43b49fa82d80a4b80f8434a"
    );
    assert_eq!(
        to_hex(&sha3_256(b"abc")),
        "3a985da74fe225b2045c172d6bd390bd855f086e3e9d525b46bfe24511431532"
    );
    assert_eq!(
        to_hex(&sha3_384(b"abc")),
        "ec01498288516fc926459f58e2c6ad8df9b473cb0fc08c2596da7cf0e49be4b2\
         98d88cea927ac7f539f1edf228376d25"
    );
    assert_eq!(
        to_hex(&sha3_512(b"abc")),
        "b751850b1a57168a5693cd924b6b096e08f621827444f70d884f5d0240d2712e\
         10e116e9192af3c91a7ec57647e3934057340b4cf408d5a56592f8274eec53f0"
    );
    assert_eq!(
        to_hex(&sha3_512(b"")),
        "a69f73cca23a9ac5c8b567dc185a756e97c982164fe25859e0d1dcc1475c80a6\
         15b2123af1f5f94c11e3e9402c3ac558f500199d95b6d3e301758586281dcd26"
    );
    let mut out = [0u8; 32];
    shake128(b"", &mut out);
    assert_eq!(
        to_hex(&out),
        "7f9c2ba4e88f827d616045507605853ed73b8093f6efbc88eb1a6eacfa66ef26"
    );
    let mut out = [0u8; 64];
    shake256(b"", &mut out);
    assert_eq!(
        to_hex(&out),
        "46b9dd2b0ba88d13233b3feb743eeb243fcd52ea62b81b82b50c27646ed5762f\
         d75dc4ddd8c0f200cb05019d67b592f6fc821c49479ab48640292eacb3b7c4be"
    );
}

#[test]
fn streaming_matches_one_shot_at_every_split() {
    let data: Vec<u8> = (0..500_u32).map(|i| (i * 11 + 5) as u8).collect();
    let whole = sha3_256(&data);
    let whole_512 = sha3_512(&data);
    for split in 0..data.len() {
        let mut hasher = Sha3_256::new();
        hasher.update(&data[..split]);
        hasher.update(&data[split..]);
        assert_eq!(hasher.finalize(), whole, "split at {split}");
        let mut hasher = Sha3_512::new();
        for piece in data.chunks(split.max(1)) {
            hasher.update(piece);
        }
        assert_eq!(hasher.finalize(), whole_512, "pieces of {split}");
    }
}

#[test]
fn shake_output_is_one_stream() {
    let mut whole = [0u8; 500];
    shake256(b"stream", &mut whole);
    for step in [1, 7, 135, 136, 137, 272] {
        let mut hasher = Shake256::new();
        hasher.update(b"stream");
        let mut pieces = [0u8; 500];
        for piece in pieces.chunks_mut(step) {
            hasher.read(piece);
        }
        assert_eq!(pieces, whole, "read in steps of {step}");
    }
}

/// The AVX-512 permutation gives the portable code's result.
#[cfg(all(target_arch = "x86_64", pdfc_avx512))]
#[test]
fn avx512_matches_the_portable_code() {
    let mut expected = [0u64; 25];
    for round in 0..50u64 {
        let mut actual = expected;
        keccak::permute_portable(&mut expected);
        if !avx512::permute(&mut actual) {
            eprintln!("skipped: no AVX-512");
            return;
        }
        assert_eq!(actual, expected, "round {round}");
        expected[(round % 25) as usize] ^= u64::MAX >> round;
    }
}
