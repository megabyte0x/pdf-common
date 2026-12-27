//! MD5 (RFC 1321) and SHA-256/384/512 (FIPS 180-4) against published test
//! vectors, plus streaming == one-shot and cloning behaviour.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use pdfc_crypto::md5::{self, Md5};
use pdfc_crypto::sha2::{self, Sha256, Sha384, Sha512};
use pdfc_crypto::to_hex;

/// Deterministic xorshift64 generator.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next() as u8).collect()
    }
}

/// FIPS 180-4 example messages (NIST CSRC "Examples with Intermediate
/// Values"): one-block "abc", the 448-bit two-block message and the
/// 896-bit message.
const ABC: &[u8] = b"abc";
const MSG_448: &[u8] = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
const MSG_896: &[u8] = b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu";

// ---------------------------------------------------------------------------
// MD5
// ---------------------------------------------------------------------------

/// RFC 1321 Appendix A.5 test suite.
const MD5_SUITE: &[(&[u8], &str)] = &[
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

#[test]
fn md5_rfc1321_suite() {
    for &(input, expected) in MD5_SUITE {
        assert_eq!(to_hex(&md5::digest(input)), expected, "{input:?}");
        let mut hasher = Md5::new();
        hasher.update(input);
        assert_eq!(to_hex(&hasher.finalize()), expected);
        let mut byte_hasher = Md5::default();
        for &b in input {
            byte_hasher.update(&[b]);
        }
        assert_eq!(to_hex(&byte_hasher.finalize()), expected);
    }
}

// ---------------------------------------------------------------------------
// SHA-2
// ---------------------------------------------------------------------------

#[test]
fn sha256_fips180_vectors() {
    let cases: &[(&[u8], &str)] = &[
        (
            b"",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        ),
        (
            ABC,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ),
        (
            MSG_448,
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
        ),
        (
            MSG_896,
            "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1",
        ),
    ];
    for &(input, expected) in cases {
        assert_eq!(to_hex(&sha2::sha256(input)), expected, "{input:?}");
    }
}

#[test]
fn sha384_fips180_vectors() {
    let cases: &[(&[u8], &str)] = &[
        (
            b"",
            "38b060a751ac96384cd9327eb1b1e36a21fdb71114be07434c0cc7bf63f6e1da274edebfe76f65fbd51ad2f14898b95b",
        ),
        (
            ABC,
            "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7",
        ),
        (
            MSG_448,
            "3391fdddfc8dc7393707a65b1b4709397cf8b1d162af05abfe8f450de5f36bc6b0455a8520bc4e6f5fe95b1fe3c8452b",
        ),
        (
            MSG_896,
            "09330c33f71147e83d192fc782cd1b4753111b173b3b05d22fa08086e3b0f712fcc7c71a557e2db966c3e9fa91746039",
        ),
    ];
    for &(input, expected) in cases {
        assert_eq!(to_hex(&sha2::sha384(input)), expected, "{input:?}");
    }
}

#[test]
fn sha512_fips180_vectors() {
    let cases: &[(&[u8], &str)] = &[
        (
            b"",
            "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e",
        ),
        (
            ABC,
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
        ),
        (
            MSG_448,
            "204a8fc6dda82f0a0ced7beb8e08a41657c16ef468b228a8279be331a703c33596fd15c13b1b07f9aa1d3bea57789ca031ad85c7a71dd70354ec631238ca3445",
        ),
        (
            MSG_896,
            "8e959b75dae313da8cf4f72814fc143f8f7779c6eb9f7fa17299aeadb6889018501d289e4900f7e4331b99dec4b5433ac7d329eeb6dd26545e96e55b874be909",
        ),
    ];
    for &(input, expected) in cases {
        assert_eq!(to_hex(&sha2::sha512(input)), expected, "{input:?}");
    }
}

/// FIPS 180-4 long-message example: one million repetitions of 'a'.
/// Fed in uneven pieces to exercise buffering as well.
#[test]
fn million_a() {
    let data = vec![b'a'; 1_000_000];
    assert_eq!(
        to_hex(&sha2::sha256(&data)),
        "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
    );
    assert_eq!(
        to_hex(&sha2::sha384(&data)),
        "9d0e1809716474cb086e834e310a4a1ced149e9c00f248527972cec5704c2a5b07b8b3dc38ecc4ebae97ddd87f3d8985"
    );
    assert_eq!(
        to_hex(&sha2::sha512(&data)),
        "e718483d0ce769644e2e42c7bc15b4638e1f98b13b2044285632a803afa973ebde0ff244877ea60a4cb0432ce577c31beb009c5c2c49aa2e4eadb217ad8cc09b"
    );
    // Well-known MD5 of one million 'a' characters.
    assert_eq!(
        to_hex(&md5::digest(&data)),
        "7707d6ae4e027c70eea2a935c2296f21"
    );
    let mut hasher = Sha256::new();
    for chunk in data.chunks(997) {
        hasher.update(chunk);
    }
    assert_eq!(
        to_hex(&hasher.finalize()),
        "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
    );
}

// ---------------------------------------------------------------------------
// Streaming == one-shot
// ---------------------------------------------------------------------------

/// Hashes `data` with every streaming hasher, fed at `split` and then in
/// random chunks, and compares against the one-shot functions.
fn check_streaming(data: &[u8], rng: &mut Rng) {
    let one_md5 = md5::digest(data);
    let one_256 = sha2::sha256(data);
    let one_384 = sha2::sha384(data);
    let one_512 = sha2::sha512(data);

    let mut m = Md5::new();
    let mut a = Sha256::new();
    let mut b = Sha384::new();
    let mut c = Sha512::new();
    let mut rest = data;
    while !rest.is_empty() {
        let take = rng.below(300).min(rest.len());
        let (chunk, tail) = rest.split_at(take);
        m.update(chunk);
        a.update(chunk);
        b.update(chunk);
        c.update(chunk);
        rest = tail;
    }
    assert_eq!(m.finalize(), one_md5, "md5 len {}", data.len());
    assert_eq!(a.finalize(), one_256, "sha256 len {}", data.len());
    assert_eq!(b.finalize(), one_384, "sha384 len {}", data.len());
    assert_eq!(c.finalize(), one_512, "sha512 len {}", data.len());
}

#[test]
fn streaming_matches_one_shot_around_block_boundaries() {
    let mut rng = Rng(0x0123_4567_89AB_CDEF);
    // Padding boundaries: 55/56/64 for MD5 and SHA-256, 111/112/128 for
    // SHA-384/512, and multiples thereof.
    for len in (0..=260).chain([511, 512, 513, 1_000, 4_097]) {
        let data = rng.bytes(len);
        check_streaming(&data, &mut rng);
    }
}

#[test]
fn streaming_every_split_point() {
    let data: Vec<u8> = (0..300u32).map(|i| (i * 17 + 1) as u8).collect();
    let expected_md5 = md5::digest(&data);
    let expected_256 = sha2::sha256(&data);
    let expected_512 = sha2::sha512(&data);
    for split in 0..=data.len() {
        let (head, tail) = data.split_at(split);
        let mut m = Md5::new();
        m.update(head);
        m.update(tail);
        assert_eq!(m.finalize(), expected_md5, "split {split}");
        let mut a = Sha256::new();
        a.update(head);
        a.update(&[]);
        a.update(tail);
        assert_eq!(a.finalize(), expected_256, "split {split}");
        let mut c = Sha512::new();
        c.update(head);
        c.update(tail);
        assert_eq!(c.finalize(), expected_512, "split {split}");
    }
}

#[test]
fn clone_forks_the_computation() {
    let mut base = Sha256::new();
    base.update(b"ab");
    let mut fork = base.clone();
    fork.update(b"c");
    assert_eq!(
        to_hex(&fork.finalize()),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    base.update(b"c");
    assert_eq!(base.finalize(), sha2::sha256(ABC));

    let mut m = Md5::new();
    m.update(b"message ");
    let mut f = m.clone();
    f.update(b"digest");
    assert_eq!(to_hex(&f.finalize()), "f96b697d7cb7938d525a2f31aaf161d0");
    assert_eq!(m.finalize(), md5::digest(b"message "));

    let mut s = Sha384::new();
    s.update(b"a");
    let mut t = s.clone();
    t.update(b"bc");
    assert_eq!(t.finalize(), sha2::sha384(ABC));

    let mut s = Sha512::new();
    s.update(b"a");
    let mut t = s.clone();
    t.update(b"bc");
    assert_eq!(t.finalize(), sha2::sha512(ABC));
}

#[test]
fn defaults_are_empty_hashers() {
    assert_eq!(Md5::default().finalize(), md5::digest(b""));
    assert_eq!(Sha256::default().finalize(), sha2::sha256(b""));
    assert_eq!(Sha384::default().finalize(), sha2::sha384(b""));
    assert_eq!(Sha512::default().finalize(), sha2::sha512(b""));
}

#[test]
fn single_bit_changes_change_digests() {
    let mut rng = Rng(77);
    let data = rng.bytes(200);
    let base = (md5::digest(&data), sha2::sha256(&data), sha2::sha512(&data));
    for i in 0..data.len() * 8 {
        let mut flipped = data.clone();
        flipped[i / 8] ^= 1 << (i % 8);
        assert_ne!(md5::digest(&flipped), base.0);
        assert_ne!(sha2::sha256(&flipped), base.1);
        assert_ne!(sha2::sha512(&flipped), base.2);
    }
}
