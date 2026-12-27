//! AES (FIPS 197) and its CBC/ECB modes (NIST SP 800-38A), RC4 (RFC 6229
//! and classic vectors), every `CryptoError` variant, and the `to_hex` /
//! `constant_time_eq` helpers.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use pdfc_crypto::aes::{
    Aes, cbc_decrypt_no_padding, cbc_decrypt_pkcs7, cbc_encrypt_no_padding, cbc_encrypt_pkcs7,
    ecb_decrypt_no_padding,
};
use pdfc_crypto::rc4::{self, Rc4};
use pdfc_crypto::{CryptoError, constant_time_eq, to_hex};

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

fn hex(s: &str) -> Vec<u8> {
    assert_eq!(s.len() % 2, 0);
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn block(s: &str) -> [u8; 16] {
    hex(s).try_into().unwrap()
}

// ---------------------------------------------------------------------------
// AES block cipher: FIPS 197 Appendix C
// ---------------------------------------------------------------------------

/// FIPS 197 Appendix C.1-C.3: plaintext 00112233...ff with keys 00 01 02 ...
const FIPS197_PLAINTEXT: &str = "00112233445566778899aabbccddeeff";
const FIPS197: &[(usize, &str)] = &[
    (16, "69c4e0d86a7b0430d8cdb78070b4c55a"),
    (24, "dda97ca4864cdfe06eaf70a0ec0d7191"),
    (32, "8ea2b7ca516745bfeafc49904b496089"),
];

#[test]
fn aes_fips197_appendix_c() {
    for &(key_len, expected) in FIPS197 {
        let key: Vec<u8> = (0..key_len as u8).collect();
        let cipher = Aes::new(&key).unwrap();
        let mut b = block(FIPS197_PLAINTEXT);
        cipher.encrypt_block(&mut b);
        assert_eq!(to_hex(&b), expected, "AES-{}", key_len * 8);
        cipher.decrypt_block(&mut b);
        assert_eq!(to_hex(&b), FIPS197_PLAINTEXT, "AES-{}", key_len * 8);
        // ECB of the same block through the mode helper.
        let plain = ecb_decrypt_no_padding(&key, &hex(expected)).unwrap();
        assert_eq!(to_hex(&plain), FIPS197_PLAINTEXT);
    }
}

#[test]
fn aes_debug_shows_key_size_only() {
    for (len, bits) in [(16, "128"), (24, "192"), (32, "256")] {
        let key = vec![0xA5u8; len];
        let text = format!("{:?}", Aes::new(&key).unwrap());
        assert!(text.contains(bits), "{text}");
        assert!(!text.to_lowercase().contains("a5"), "key leaked: {text}");
    }
}

#[test]
fn aes_key_length_errors() {
    for len in [0usize, 1, 8, 15, 17, 23, 25, 31, 33, 48, 64] {
        let key = vec![1u8; len];
        let iv = [0u8; 16];
        assert_eq!(
            Aes::new(&key).err(),
            Some(CryptoError::InvalidKeyLength),
            "len {len}"
        );
        assert_eq!(
            cbc_encrypt_pkcs7(&key, &iv, b"x"),
            Err(CryptoError::InvalidKeyLength)
        );
        assert_eq!(
            cbc_encrypt_no_padding(&key, &iv, &[0; 16]),
            Err(CryptoError::InvalidKeyLength)
        );
        assert_eq!(
            cbc_decrypt_pkcs7(&key, &iv, &[0; 16]),
            Err(CryptoError::InvalidKeyLength)
        );
        assert_eq!(
            cbc_decrypt_no_padding(&key, &iv, &[0; 16]),
            Err(CryptoError::InvalidKeyLength)
        );
        assert_eq!(
            ecb_decrypt_no_padding(&key, &[0; 16]),
            Err(CryptoError::InvalidKeyLength)
        );
    }
}

// ---------------------------------------------------------------------------
// NIST SP 800-38A Appendix F
// ---------------------------------------------------------------------------

/// SP 800-38A F.1 / F.2 plaintext (four blocks).
const SP800_PLAINTEXT: &str = concat!(
    "6bc1bee22e409f96e93d7e117393172a",
    "ae2d8a571e03ac9c9eb76fac45af8e51",
    "30c81c46a35ce411e5fbc1191a0a52ef",
    "f69f2445df4f9b17ad2b417be66c3710"
);
/// SP 800-38A F.2 initialization vector.
const SP800_IV: &str = "000102030405060708090a0b0c0d0e0f";

/// SP 800-38A F.2.1 (CBC-AES128), F.2.3 (CBC-AES192), F.2.5 (CBC-AES256).
const SP800_CBC: &[(&str, &str)] = &[
    (
        "2b7e151628aed2a6abf7158809cf4f3c",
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
            "4f021db243bc633d7178183a9fa071e8",
            "b4d9ada9ad7dedf4e5e738763f69145a",
            "571b242012fb7ae07fa9baac3df102e0",
            "08b0e27988598881d920a9e64f5615cd"
        ),
    ),
    (
        "603deb1015ca71be2b73aef0857d77811f352c073b6108d72d9810a30914dff4",
        concat!(
            "f58c4c04d6e5f1ba779eabfb5f7bfbd6",
            "9cfc4e967edb808d679f777bc6702c7d",
            "39f23369a9d9bacfa530e26304231461",
            "b2eb05e2c39be9fcda6c19078c6a9d1b"
        ),
    ),
];

/// SP 800-38A F.1.1 (ECB-AES128), F.1.3 (ECB-AES192), F.1.5 (ECB-AES256).
const SP800_ECB: &[(&str, &str)] = &[
    (
        "2b7e151628aed2a6abf7158809cf4f3c",
        concat!(
            "3ad77bb40d7a3660a89ecaf32466ef97",
            "f5d3d58503b9699de785895a96fdbaaf",
            "43b1cd7f598ece23881b00e3ed030688",
            "7b0c785e27e8ad3f8223207104725dd4"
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
    ),
    (
        "603deb1015ca71be2b73aef0857d77811f352c073b6108d72d9810a30914dff4",
        concat!(
            "f3eed1bdb5d2a03c064b5a7e3db181f8",
            "591ccb10d410ed26dc5ba74a31362870",
            "b6ed21b99ca6f4f9f153e7b1beafed1d",
            "23304b7a39f9f3ff067d8d8f9e24ecc7"
        ),
    ),
];

#[test]
fn cbc_sp800_38a_f2() {
    let iv = block(SP800_IV);
    let plain = hex(SP800_PLAINTEXT);
    for &(key, expected) in SP800_CBC {
        let key = hex(key);
        let cipher = cbc_encrypt_no_padding(&key, &iv, &plain).unwrap();
        assert_eq!(to_hex(&cipher), expected, "encrypt, {}-byte key", key.len());
        let back = cbc_decrypt_no_padding(&key, &iv, &hex(expected)).unwrap();
        assert_eq!(
            to_hex(&back),
            SP800_PLAINTEXT,
            "decrypt, {}-byte key",
            key.len()
        );
        // Every prefix of whole blocks gives the matching prefix.
        for blocks in 0..=4 {
            let n = blocks * 16;
            assert_eq!(
                cbc_encrypt_no_padding(&key, &iv, &plain[..n]).unwrap(),
                hex(expected)[..n]
            );
            assert_eq!(
                cbc_decrypt_no_padding(&key, &iv, &hex(expected)[..n]).unwrap(),
                plain[..n]
            );
        }
    }
}

#[test]
fn ecb_sp800_38a_f1() {
    for &(key, expected) in SP800_ECB {
        let key = hex(key);
        let plain = ecb_decrypt_no_padding(&key, &hex(expected)).unwrap();
        assert_eq!(to_hex(&plain), SP800_PLAINTEXT, "{}-byte key", key.len());
        // And block by block with the raw cipher.
        let cipher = Aes::new(&key).unwrap();
        let mut out = Vec::new();
        for chunk in hex(SP800_PLAINTEXT).chunks(16) {
            let mut b: [u8; 16] = chunk.try_into().unwrap();
            cipher.encrypt_block(&mut b);
            out.extend_from_slice(&b);
        }
        assert_eq!(to_hex(&out), expected);
    }
}

#[test]
fn cbc_pkcs7_of_sp800_plaintext_ends_with_full_padding_block() {
    // Aligned input gains a whole block of 0x10 bytes; the first four
    // blocks equal the unpadded SP 800-38A ciphertext.
    let iv = block(SP800_IV);
    let plain = hex(SP800_PLAINTEXT);
    for &(key, expected) in SP800_CBC {
        let key = hex(key);
        let sealed = cbc_encrypt_pkcs7(&key, &iv, &plain).unwrap();
        assert_eq!(sealed.len(), 80);
        assert_eq!(to_hex(&sealed[..64]), expected);
        let raw = cbc_decrypt_no_padding(&key, &iv, &sealed).unwrap();
        assert_eq!(raw[64..], [16u8; 16]);
        assert_eq!(cbc_decrypt_pkcs7(&key, &iv, &sealed).unwrap(), plain);
    }
}

// ---------------------------------------------------------------------------
// Modes: consistency across the one-block and eight-block code paths
// ---------------------------------------------------------------------------

/// CBC/ECB decryption computed block by block with `Aes::decrypt_block`.
fn reference_decrypt(key: &[u8], iv: Option<&[u8; 16]>, data: &[u8]) -> Vec<u8> {
    let cipher = Aes::new(key).unwrap();
    let mut prev = iv.copied();
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks(16) {
        let mut b: [u8; 16] = chunk.try_into().unwrap();
        cipher.decrypt_block(&mut b);
        if let Some(p) = prev {
            for (x, y) in b.iter_mut().zip(p) {
                *x ^= y;
            }
            prev = Some(chunk.try_into().unwrap());
        }
        out.extend_from_slice(&b);
    }
    out
}

#[test]
fn wide_and_narrow_paths_agree() {
    let mut rng = Rng(0x05EE_DAE5);
    for key_len in [16, 24, 32] {
        let key = rng.bytes(key_len);
        let iv: [u8; 16] = rng.bytes(16).try_into().unwrap();
        for blocks in 0..=41 {
            let data = rng.bytes(blocks * 16);
            assert_eq!(
                cbc_decrypt_no_padding(&key, &iv, &data).unwrap(),
                reference_decrypt(&key, Some(&iv), &data),
                "cbc key {key_len} blocks {blocks}"
            );
            assert_eq!(
                ecb_decrypt_no_padding(&key, &data).unwrap(),
                reference_decrypt(&key, None, &data),
                "ecb key {key_len} blocks {blocks}"
            );
        }
    }
}

#[test]
fn cbc_pkcs7_round_trips_every_length() {
    let mut rng = Rng(0xC0DE);
    for key_len in [16, 24, 32] {
        let key = rng.bytes(key_len);
        let iv: [u8; 16] = rng.bytes(16).try_into().unwrap();
        for len in (0..=200).chain([1_000, 4_095, 4_096, 4_097]) {
            let data = rng.bytes(len);
            let sealed = cbc_encrypt_pkcs7(&key, &iv, &data).unwrap();
            assert_eq!(sealed.len(), (len / 16 + 1) * 16, "len {len}");
            assert_eq!(cbc_decrypt_pkcs7(&key, &iv, &sealed).unwrap(), data);
            // The padding bytes are all equal to the padding length.
            let raw = cbc_decrypt_no_padding(&key, &iv, &sealed).unwrap();
            let pad = 16 - len % 16;
            assert!(raw[len..].iter().all(|&b| usize::from(b) == pad));
        }
    }
}

#[test]
fn cbc_no_padding_round_trips() {
    let mut rng = Rng(11);
    let key = rng.bytes(32);
    let iv = [0x42; 16];
    for blocks in [0, 1, 2, 3, 4, 5, 8, 9, 64] {
        let data = rng.bytes(blocks * 16);
        let sealed = cbc_encrypt_no_padding(&key, &iv, &data).unwrap();
        assert_eq!(sealed.len(), data.len());
        assert_eq!(cbc_decrypt_no_padding(&key, &iv, &sealed).unwrap(), data);
    }
    assert_eq!(
        cbc_encrypt_no_padding(&key, &iv, &[]).unwrap(),
        [] as [u8; 0]
    );
    assert_eq!(
        cbc_decrypt_no_padding(&key, &iv, &[]).unwrap(),
        [] as [u8; 0]
    );
    assert_eq!(ecb_decrypt_no_padding(&key, &[]).unwrap(), [] as [u8; 0]);
}

#[test]
fn cbc_iv_and_chaining_matter() {
    let key = [3u8; 16];
    let data = [0u8; 48];
    let a = cbc_encrypt_no_padding(&key, &[0; 16], &data).unwrap();
    let b = cbc_encrypt_no_padding(&key, &[1; 16], &data).unwrap();
    assert_ne!(a[..16], b[..16]);
    // Identical plaintext blocks encrypt differently under CBC.
    assert_ne!(a[..16], a[16..32]);
    assert_ne!(a[16..32], a[32..]);
    // A wrong IV only corrupts the first block of a CBC decryption.
    let wrong = cbc_decrypt_no_padding(&key, &[1; 16], &a).unwrap();
    assert_ne!(wrong[..16], data[..16]);
    assert_eq!(wrong[16..], data[16..]);
}

// ---------------------------------------------------------------------------
// Data-length and padding errors
// ---------------------------------------------------------------------------

#[test]
fn data_length_errors() {
    let key = [0u8; 16];
    let iv = [0u8; 16];
    assert_eq!(
        cbc_decrypt_pkcs7(&key, &iv, &[]),
        Err(CryptoError::InvalidDataLength)
    );
    for len in [1usize, 15, 17, 31, 33, 100] {
        let data = vec![0u8; len];
        assert_eq!(
            cbc_decrypt_pkcs7(&key, &iv, &data),
            Err(CryptoError::InvalidDataLength),
            "len {len}"
        );
        assert_eq!(
            cbc_decrypt_no_padding(&key, &iv, &data),
            Err(CryptoError::InvalidDataLength)
        );
        assert_eq!(
            cbc_encrypt_no_padding(&key, &iv, &data),
            Err(CryptoError::InvalidDataLength)
        );
        assert_eq!(
            ecb_decrypt_no_padding(&key, &data),
            Err(CryptoError::InvalidDataLength)
        );
    }
}

/// Encrypts `last` as the final block (after one random block) without
/// padding, so decryption with PKCS#7 sees exactly `last`.
fn seal_raw_last_block(key: &[u8], iv: &[u8; 16], last: [u8; 16]) -> Vec<u8> {
    let mut data = vec![0x5Au8; 16];
    data.extend_from_slice(&last);
    cbc_encrypt_no_padding(key, iv, &data).unwrap()
}

#[test]
fn padding_errors() {
    let key = [9u8; 24];
    let iv = [4u8; 16];
    let mut bad_blocks: Vec<[u8; 16]> = vec![
        [0u8; 16],    // padding length 0
        [0x11u8; 16], // padding length 17
        [0xFFu8; 16], // padding length 255
    ];
    // Inconsistent padding bytes for every length 2..=16.
    for n in 2..=16u8 {
        for wrong_at in 1..n {
            let mut b = [0xEEu8; 16];
            for i in 0..usize::from(n) {
                b[15 - i] = n;
            }
            b[15 - usize::from(wrong_at)] ^= 0x01;
            bad_blocks.push(b);
        }
    }
    for last in bad_blocks {
        let sealed = seal_raw_last_block(&key, &iv, last);
        assert_eq!(
            cbc_decrypt_pkcs7(&key, &iv, &sealed),
            Err(CryptoError::InvalidPadding),
            "last block {}",
            to_hex(&last)
        );
    }
    // Valid paddings of every length are accepted.
    for n in 1..=16u8 {
        let mut b = [0x77u8; 16];
        for i in 0..usize::from(n) {
            b[15 - i] = n;
        }
        let sealed = seal_raw_last_block(&key, &iv, b);
        let plain = cbc_decrypt_pkcs7(&key, &iv, &sealed).unwrap();
        assert_eq!(plain.len(), 32 - usize::from(n), "padding {n}");
    }
}

#[test]
fn wrong_key_is_almost_always_a_padding_error() {
    let mut rng = Rng(1234);
    let key = rng.bytes(16);
    let iv = [0u8; 16];
    let sealed = cbc_encrypt_pkcs7(&key, &iv, b"a secret PDF string").unwrap();
    let mut padding_errors = 0;
    for _ in 0..64 {
        let other = rng.bytes(16);
        match cbc_decrypt_pkcs7(&other, &iv, &sealed) {
            Err(CryptoError::InvalidPadding) => padding_errors += 1,
            Ok(plain) => assert_ne!(plain, b"a secret PDF string"),
            Err(e) => panic!("unexpected error {e:?}"),
        }
    }
    // A random last byte is a valid 0x01 padding about 1 time in 256.
    assert!(padding_errors >= 60, "{padding_errors}");
}

#[test]
fn tampered_ciphertext_never_panics() {
    let mut rng = Rng(99);
    let key = rng.bytes(32);
    let iv: [u8; 16] = rng.bytes(16).try_into().unwrap();
    let sealed = cbc_encrypt_pkcs7(&key, &iv, &rng.bytes(150)).unwrap();
    for _ in 0..500 {
        let mut t = sealed.clone();
        let at = rng.below(t.len());
        t[at] ^= 1 << rng.below(8);
        let cut = rng.below(t.len() + 1);
        let _ = cbc_decrypt_pkcs7(&key, &iv, &t[..cut]);
        let _ = cbc_decrypt_no_padding(&key, &iv, &t[..cut]);
        let _ = ecb_decrypt_no_padding(&key, &t[..cut]);
    }
}

#[test]
fn error_display_and_trait() {
    let all = [
        CryptoError::InvalidKeyLength,
        CryptoError::InvalidDataLength,
        CryptoError::InvalidPadding,
    ];
    for e in all {
        assert_ne!(e.to_string(), "");
        let dynamic: &dyn std::error::Error = &e;
        assert!(dynamic.source().is_none());
    }
    assert_ne!(all[0].to_string(), all[1].to_string());
    assert_ne!(all[1].to_string(), all[2].to_string());
}

// ---------------------------------------------------------------------------
// RC4
// ---------------------------------------------------------------------------

/// Classic RC4 vectors (widely published, e.g. Wikipedia's RC4 article).
#[test]
fn rc4_classic_vectors() {
    let cases: &[(&[u8], &[u8], &str)] = &[
        (b"Key", b"Plaintext", "bbf316e8d940af0ad3"),
        (b"Wiki", b"pedia", "1021bf0420"),
        (b"Secret", b"Attack at dawn", "45a01f645fc35b383552544b9bf5"),
    ];
    for &(key, plain, expected) in cases {
        let sealed = rc4::rc4(key, plain).unwrap();
        assert_eq!(to_hex(&sealed), expected);
        assert_eq!(rc4::rc4(key, &sealed).unwrap(), plain);
    }
}

/// (offset into the keystream, 16 expected bytes in hex).
type Keystream = (usize, &'static str);

/// RFC 6229 §2 keystream vectors (key stream for an all-zero plaintext).
#[test]
fn rc4_rfc6229_keystream() {
    let cases: &[(&[u8], &[Keystream])] = &[
        (
            &[0x01, 0x02, 0x03, 0x04, 0x05],
            &[
                (0, "b2396305f03dc027ccc3524a0a1118a8"),
                (16, "6982944f18fc82d589c403a47a0d0919"),
                (240, "28cb1132c96ce286421dcaadb8b69eae"),
                (4096, "ff25b58995996707e51fbdf08b34d875"),
            ],
        ),
        (
            &[0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08],
            &[(0, "97ab8a1bf0afb96132f2f67258da15a8")],
        ),
        (
            &[
                0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e,
                0x0f, 0x10,
            ],
            &[(0, "9ac7cc9a609d1ef7b2932899cde41b97")],
        ),
    ];
    for &(key, expected) in cases {
        let stream = rc4::rc4(key, &[0u8; 4112]).unwrap();
        for &(offset, hex_bytes) in expected {
            assert_eq!(
                to_hex(&stream[offset..offset + 16]),
                hex_bytes,
                "key {} offset {offset}",
                to_hex(key)
            );
        }
    }
}

#[test]
fn rc4_streaming_matches_one_shot() {
    let mut rng = Rng(0xA11CE);
    let key = rng.bytes(16);
    let data = rng.bytes(5_000);
    let expected = rc4::rc4(&key, &data).unwrap();
    for _ in 0..5 {
        let mut cipher = Rc4::new(&key).unwrap();
        let mut out = data.clone();
        let mut pos = 0;
        while pos < out.len() {
            let take = rng.below(200).min(out.len() - pos);
            cipher.apply_keystream(&mut out[pos..pos + take]);
            pos += take;
        }
        assert_eq!(out, expected);
    }
    // Clone forks the keystream.
    let mut a = Rc4::new(b"fork").unwrap();
    let mut skip = [0u8; 10];
    a.apply_keystream(&mut skip);
    let mut b = a.clone();
    let mut x = [0u8; 32];
    let mut y = [0u8; 32];
    a.apply_keystream(&mut x);
    b.apply_keystream(&mut y);
    assert_eq!(x, y);
    assert_eq!(x[..], rc4::rc4(b"fork", &[0u8; 42]).unwrap()[10..]);
}

#[test]
fn rc4_key_lengths() {
    assert!(matches!(Rc4::new(&[]), Err(CryptoError::InvalidKeyLength)));
    assert_eq!(rc4::rc4(&[], b"x"), Err(CryptoError::InvalidKeyLength));
    assert!(matches!(
        Rc4::new(&[0u8; 257]),
        Err(CryptoError::InvalidKeyLength)
    ));
    assert_eq!(
        rc4::rc4(&[0u8; 300], b"x"),
        Err(CryptoError::InvalidKeyLength)
    );
    for len in [1usize, 5, 16, 128, 255, 256] {
        let key = vec![0x33u8; len];
        let sealed = rc4::rc4(&key, b"PDF string").unwrap();
        assert_eq!(rc4::rc4(&key, &sealed).unwrap(), b"PDF string");
    }
    // A 256-byte key uses every key byte: changing the last one matters.
    let mut key = vec![0x33u8; 256];
    let a = rc4::rc4(&key, &[0u8; 16]).unwrap();
    key[255] ^= 1;
    assert_ne!(rc4::rc4(&key, &[0u8; 16]).unwrap(), a);
    assert_eq!(rc4::rc4(b"k", &[]).unwrap(), [] as [u8; 0]);
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

#[test]
fn to_hex_encodes_lowercase_pairs() {
    assert_eq!(to_hex(&[]), "");
    assert_eq!(to_hex(&[0x00]), "00");
    assert_eq!(to_hex(&[0x0f, 0xf0, 0xab, 0xCD]), "0ff0abcd");
    let all: Vec<u8> = (0..=255).collect();
    let text = to_hex(&all);
    assert_eq!(text.len(), 512);
    assert!(text.starts_with("000102"));
    assert!(text.ends_with("fdfeff"));
    assert_eq!(hex(&text), all);
}

#[test]
fn constant_time_eq_cases() {
    assert!(constant_time_eq(b"", b""));
    assert!(constant_time_eq(b"a", b"a"));
    assert!(!constant_time_eq(b"a", b"b"));
    assert!(!constant_time_eq(b"", b"a"));
    assert!(!constant_time_eq(b"abc", b"ab"));
    let base = [0x5Au8; 32];
    assert!(constant_time_eq(&base, &base));
    // A difference at any position, in any bit, is detected.
    for i in 0..32 {
        for bit in 0..8 {
            let mut other = base;
            other[i] ^= 1 << bit;
            assert!(!constant_time_eq(&base, &other), "byte {i} bit {bit}");
        }
    }
}
