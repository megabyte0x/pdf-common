//! Triple DES and RC2 in CBC mode, for decryption only.
//!
//! PDFs encrypted for certificates wrap their key in a container whose own
//! cipher is the writer's choice, and older writers chose these two
//! (ISO 32000-1 §7.6.4.2 lists them; PDF 2.0 still has readers accept
//! them). Nothing here encrypts: new files use AES. Both ciphers look up
//! tables at secret positions, as [`crate::rc4`] does, and are slow; the
//! data they open here is a few dozen bytes.

use crate::error::CryptoError;

/// Block size of both ciphers.
const BLOCK: usize = 8;

/// Decrypts CBC data whose blocks `open` opens, and removes the padding of
/// PKCS #7.
fn cbc(
    iv: [u8; BLOCK],
    data: &[u8],
    open: impl Fn([u8; BLOCK]) -> [u8; BLOCK],
) -> Result<Vec<u8>, CryptoError> {
    let (blocks, rest) = data.as_chunks::<BLOCK>();
    if blocks.is_empty() || !rest.is_empty() {
        return Err(CryptoError::InvalidDataLength);
    }
    let mut out = Vec::with_capacity(data.len());
    let mut previous = iv;
    for block in blocks {
        let mut plain = open(*block);
        for (byte, mask) in plain.iter_mut().zip(previous) {
            *byte ^= mask;
        }
        out.extend_from_slice(&plain);
        previous = *block;
    }
    let padding = usize::from(out.last().copied().unwrap_or(0));
    let start = out.len() - padding.min(out.len());
    if !(1..=BLOCK).contains(&padding)
        || out[start..]
            .iter()
            .any(|&byte| usize::from(byte) != padding)
    {
        return Err(CryptoError::InvalidPadding);
    }
    out.truncate(start);
    Ok(out)
}

// ----- DES --------------------------------------------------------------------

/// Bit positions count from 1 at the most significant bit, as in FIPS 46-3.
const INITIAL: [u8; 64] = [
    58, 50, 42, 34, 26, 18, 10, 2, 60, 52, 44, 36, 28, 20, 12, 4, 62, 54, 46, 38, 30, 22, 14, 6,
    64, 56, 48, 40, 32, 24, 16, 8, 57, 49, 41, 33, 25, 17, 9, 1, 59, 51, 43, 35, 27, 19, 11, 3, 61,
    53, 45, 37, 29, 21, 13, 5, 63, 55, 47, 39, 31, 23, 15, 7,
];
const FINAL: [u8; 64] = [
    40, 8, 48, 16, 56, 24, 64, 32, 39, 7, 47, 15, 55, 23, 63, 31, 38, 6, 46, 14, 54, 22, 62, 30,
    37, 5, 45, 13, 53, 21, 61, 29, 36, 4, 44, 12, 52, 20, 60, 28, 35, 3, 43, 11, 51, 19, 59, 27,
    34, 2, 42, 10, 50, 18, 58, 26, 33, 1, 41, 9, 49, 17, 57, 25,
];
const EXPANSION: [u8; 48] = [
    32, 1, 2, 3, 4, 5, 4, 5, 6, 7, 8, 9, 8, 9, 10, 11, 12, 13, 12, 13, 14, 15, 16, 17, 16, 17, 18,
    19, 20, 21, 20, 21, 22, 23, 24, 25, 24, 25, 26, 27, 28, 29, 28, 29, 30, 31, 32, 1,
];
const PERMUTATION: [u8; 32] = [
    16, 7, 20, 21, 29, 12, 28, 17, 1, 15, 23, 26, 5, 18, 31, 10, 2, 8, 24, 14, 32, 27, 3, 9, 19,
    13, 30, 6, 22, 11, 4, 25,
];
const KEY_CHOICE_1: [u8; 56] = [
    57, 49, 41, 33, 25, 17, 9, 1, 58, 50, 42, 34, 26, 18, 10, 2, 59, 51, 43, 35, 27, 19, 11, 3, 60,
    52, 44, 36, 63, 55, 47, 39, 31, 23, 15, 7, 62, 54, 46, 38, 30, 22, 14, 6, 61, 53, 45, 37, 29,
    21, 13, 5, 28, 20, 12, 4,
];
const KEY_CHOICE_2: [u8; 48] = [
    14, 17, 11, 24, 1, 5, 3, 28, 15, 6, 21, 10, 23, 19, 12, 4, 26, 8, 16, 7, 27, 20, 13, 2, 41, 52,
    31, 37, 47, 55, 30, 40, 51, 45, 33, 48, 44, 49, 39, 56, 34, 53, 46, 42, 50, 36, 29, 32,
];
const SHIFTS: [u32; 16] = [1, 1, 2, 2, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 1];
const BOXES: [[u8; 64]; 8] = [
    [
        14, 4, 13, 1, 2, 15, 11, 8, 3, 10, 6, 12, 5, 9, 0, 7, 0, 15, 7, 4, 14, 2, 13, 1, 10, 6, 12,
        11, 9, 5, 3, 8, 4, 1, 14, 8, 13, 6, 2, 11, 15, 12, 9, 7, 3, 10, 5, 0, 15, 12, 8, 2, 4, 9,
        1, 7, 5, 11, 3, 14, 10, 0, 6, 13,
    ],
    [
        15, 1, 8, 14, 6, 11, 3, 4, 9, 7, 2, 13, 12, 0, 5, 10, 3, 13, 4, 7, 15, 2, 8, 14, 12, 0, 1,
        10, 6, 9, 11, 5, 0, 14, 7, 11, 10, 4, 13, 1, 5, 8, 12, 6, 9, 3, 2, 15, 13, 8, 10, 1, 3, 15,
        4, 2, 11, 6, 7, 12, 0, 5, 14, 9,
    ],
    [
        10, 0, 9, 14, 6, 3, 15, 5, 1, 13, 12, 7, 11, 4, 2, 8, 13, 7, 0, 9, 3, 4, 6, 10, 2, 8, 5,
        14, 12, 11, 15, 1, 13, 6, 4, 9, 8, 15, 3, 0, 11, 1, 2, 12, 5, 10, 14, 7, 1, 10, 13, 0, 6,
        9, 8, 7, 4, 15, 14, 3, 11, 5, 2, 12,
    ],
    [
        7, 13, 14, 3, 0, 6, 9, 10, 1, 2, 8, 5, 11, 12, 4, 15, 13, 8, 11, 5, 6, 15, 0, 3, 4, 7, 2,
        12, 1, 10, 14, 9, 10, 6, 9, 0, 12, 11, 7, 13, 15, 1, 3, 14, 5, 2, 8, 4, 3, 15, 0, 6, 10, 1,
        13, 8, 9, 4, 5, 11, 12, 7, 2, 14,
    ],
    [
        2, 12, 4, 1, 7, 10, 11, 6, 8, 5, 3, 15, 13, 0, 14, 9, 14, 11, 2, 12, 4, 7, 13, 1, 5, 0, 15,
        10, 3, 9, 8, 6, 4, 2, 1, 11, 10, 13, 7, 8, 15, 9, 12, 5, 6, 3, 0, 14, 11, 8, 12, 7, 1, 14,
        2, 13, 6, 15, 0, 9, 10, 4, 5, 3,
    ],
    [
        12, 1, 10, 15, 9, 2, 6, 8, 0, 13, 3, 4, 14, 7, 5, 11, 10, 15, 4, 2, 7, 12, 9, 5, 6, 1, 13,
        14, 0, 11, 3, 8, 9, 14, 15, 5, 2, 8, 12, 3, 7, 0, 4, 10, 1, 13, 11, 6, 4, 3, 2, 12, 9, 5,
        15, 10, 11, 14, 1, 7, 6, 0, 8, 13,
    ],
    [
        4, 11, 2, 14, 15, 0, 8, 13, 3, 12, 9, 7, 5, 10, 6, 1, 13, 0, 11, 7, 4, 9, 1, 10, 14, 3, 5,
        12, 2, 15, 8, 6, 1, 4, 11, 13, 12, 3, 7, 14, 10, 15, 6, 8, 0, 5, 9, 2, 6, 11, 13, 8, 1, 4,
        10, 7, 9, 5, 0, 15, 14, 2, 3, 12,
    ],
    [
        13, 2, 8, 4, 6, 15, 11, 1, 10, 9, 3, 14, 5, 0, 12, 7, 1, 15, 13, 8, 10, 3, 7, 4, 12, 5, 6,
        11, 0, 14, 9, 2, 7, 11, 4, 1, 9, 12, 14, 2, 0, 6, 10, 13, 15, 3, 5, 8, 2, 1, 14, 7, 4, 10,
        8, 13, 15, 12, 9, 0, 3, 5, 6, 11,
    ],
];

/// Picks the bits of `value`, `width` bits wide, that `table` names.
fn pick(value: u64, width: u32, table: &[u8]) -> u64 {
    table.iter().fold(0, |out, &from| {
        out << 1 | (value >> (width - u32::from(from))) & 1
    })
}

/// The sixteen round keys.
fn des_keys(key: [u8; 8]) -> [u64; 16] {
    const HALF: u64 = (1 << 28) - 1;
    let chosen = pick(u64::from_be_bytes(key), 64, &KEY_CHOICE_1);
    let (mut left, mut right) = (chosen >> 28, chosen & HALF);
    SHIFTS.map(|shift| {
        let turn = |half: u64| (half << shift | half >> (28 - shift)) & HALF;
        (left, right) = (turn(left), turn(right));
        pick(left << 28 | right, 56, &KEY_CHOICE_2)
    })
}

/// One DES operation with the round keys in the order given.
fn des<'k>(block: u64, keys: impl Iterator<Item = &'k u64>) -> u64 {
    let start = pick(block, 64, &INITIAL);
    let (mut left, mut right) = (start >> 32, start & 0xFFFF_FFFF);
    for key in keys {
        let mixed = pick(right, 32, &EXPANSION) ^ key;
        let mut substituted = 0;
        for (index, table) in BOXES.iter().enumerate() {
            let six = (mixed >> (42 - 6 * index) & 0x3F) as usize;
            // The outer two bits name the row, the inner four the column.
            let at = (six & 0x20) | (six & 1) << 4 | (six >> 1 & 0xF);
            substituted = substituted << 4 | u64::from(table[at]);
        }
        (left, right) = (right, left ^ pick(substituted, 32, &PERMUTATION));
    }
    pick(right << 32 | left, 64, &FINAL)
}

/// Decrypts triple DES (EDE, three keys) in CBC mode and removes the
/// PKCS #7 padding.
///
/// # Errors
/// [`CryptoError::InvalidKeyLength`] unless `key` has 24 bytes,
/// [`CryptoError::InvalidDataLength`] for data that is empty or not whole
/// blocks, [`CryptoError::InvalidPadding`] when the key is wrong or the
/// data is damaged.
pub fn triple_des_cbc_decrypt(
    key: &[u8],
    iv: [u8; 8],
    data: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let (&[first, second, third], []) = key.as_chunks::<8>() else {
        return Err(CryptoError::InvalidKeyLength);
    };
    let (first, second, third) = (des_keys(first), des_keys(second), des_keys(third));
    cbc(iv, data, |block| {
        let block = des(u64::from_be_bytes(block), third.iter().rev());
        let block = des(block, second.iter());
        des(block, first.iter().rev()).to_be_bytes()
    })
}

// ----- RC2 --------------------------------------------------------------------

/// The table of RFC 2268, made from the digits of pi.
const PI: [u8; 256] = [
    0xd9, 0x78, 0xf9, 0xc4, 0x19, 0xdd, 0xb5, 0xed, 0x28, 0xe9, 0xfd, 0x79, 0x4a, 0xa0, 0xd8, 0x9d,
    0xc6, 0x7e, 0x37, 0x83, 0x2b, 0x76, 0x53, 0x8e, 0x62, 0x4c, 0x64, 0x88, 0x44, 0x8b, 0xfb, 0xa2,
    0x17, 0x9a, 0x59, 0xf5, 0x87, 0xb3, 0x4f, 0x13, 0x61, 0x45, 0x6d, 0x8d, 0x09, 0x81, 0x7d, 0x32,
    0xbd, 0x8f, 0x40, 0xeb, 0x86, 0xb7, 0x7b, 0x0b, 0xf0, 0x95, 0x21, 0x22, 0x5c, 0x6b, 0x4e, 0x82,
    0x54, 0xd6, 0x65, 0x93, 0xce, 0x60, 0xb2, 0x1c, 0x73, 0x56, 0xc0, 0x14, 0xa7, 0x8c, 0xf1, 0xdc,
    0x12, 0x75, 0xca, 0x1f, 0x3b, 0xbe, 0xe4, 0xd1, 0x42, 0x3d, 0xd4, 0x30, 0xa3, 0x3c, 0xb6, 0x26,
    0x6f, 0xbf, 0x0e, 0xda, 0x46, 0x69, 0x07, 0x57, 0x27, 0xf2, 0x1d, 0x9b, 0xbc, 0x94, 0x43, 0x03,
    0xf8, 0x11, 0xc7, 0xf6, 0x90, 0xef, 0x3e, 0xe7, 0x06, 0xc3, 0xd5, 0x2f, 0xc8, 0x66, 0x1e, 0xd7,
    0x08, 0xe8, 0xea, 0xde, 0x80, 0x52, 0xee, 0xf7, 0x84, 0xaa, 0x72, 0xac, 0x35, 0x4d, 0x6a, 0x2a,
    0x96, 0x1a, 0xd2, 0x71, 0x5a, 0x15, 0x49, 0x74, 0x4b, 0x9f, 0xd0, 0x5e, 0x04, 0x18, 0xa4, 0xec,
    0xc2, 0xe0, 0x41, 0x6e, 0x0f, 0x51, 0xcb, 0xcc, 0x24, 0x91, 0xaf, 0x50, 0xa1, 0xf4, 0x70, 0x39,
    0x99, 0x7c, 0x3a, 0x85, 0x23, 0xb8, 0xb4, 0x7a, 0xfc, 0x02, 0x36, 0x5b, 0x25, 0x55, 0x97, 0x31,
    0x2d, 0x5d, 0xfa, 0x98, 0xe3, 0x8a, 0x92, 0xae, 0x05, 0xdf, 0x29, 0x10, 0x67, 0x6c, 0xba, 0xc9,
    0xd3, 0x00, 0xe6, 0xcf, 0xe1, 0x9e, 0xa8, 0x2c, 0x63, 0x16, 0x01, 0x3f, 0x58, 0xe2, 0x89, 0xa9,
    0x0d, 0x38, 0x34, 0x1b, 0xab, 0x33, 0xff, 0xb0, 0xbb, 0x48, 0x0c, 0x5f, 0xb9, 0xb1, 0xcd, 0x2e,
    0xc5, 0xf3, 0xdb, 0x47, 0xe5, 0xa5, 0x9c, 0x77, 0x0a, 0xa6, 0x20, 0x68, 0xfe, 0x7f, 0xc1, 0xad,
];

/// The 64 words that an RC2 key of `bits` effective bits expands to.
fn rc2_words(key: &[u8], bits: usize) -> [u16; 64] {
    let mut bytes = [0u8; 128];
    bytes[..key.len()].copy_from_slice(key);
    for at in key.len()..128 {
        bytes[at] = PI[usize::from(bytes[at - 1].wrapping_add(bytes[at - key.len()]))];
    }
    let effective = bits.div_ceil(8);
    let mask = 0xFF >> (8 * effective - bits);
    bytes[128 - effective] = PI[usize::from(bytes[128 - effective] & mask)];
    for at in (0..128 - effective).rev() {
        bytes[at] = PI[usize::from(bytes[at + 1] ^ bytes[at + effective])];
    }
    let mut words = [0; 64];
    for (word, pair) in words.iter_mut().zip(bytes.as_chunks::<2>().0) {
        *word = u16::from_le_bytes(*pair);
    }
    words
}

fn rc2_open(words: &[u16; 64], block: [u8; 8]) -> [u8; 8] {
    let mut r = [0u16; 4];
    for (word, pair) in r.iter_mut().zip(block.as_chunks::<2>().0) {
        *word = u16::from_le_bytes(*pair);
    }
    let mut next = 64;
    for round in 0..16 {
        // A mashing round comes after the first five and the next six
        // mixing rounds, seen from the end.
        if round == 5 || round == 11 {
            for i in (0..4).rev() {
                r[i] = r[i].wrapping_sub(words[usize::from(r[(i + 3) % 4] & 63)]);
            }
        }
        for i in (0..4).rev() {
            next -= 1;
            let (one, two, three) = (r[(i + 3) % 4], r[(i + 2) % 4], r[(i + 1) % 4]);
            r[i] = r[i]
                .rotate_right([1, 2, 3, 5][i])
                .wrapping_sub(words[next])
                .wrapping_sub(one & two)
                .wrapping_sub(!one & three);
        }
    }
    let mut out = [0; 8];
    for (pair, word) in out.as_chunks_mut::<2>().0.iter_mut().zip(r) {
        *pair = word.to_le_bytes();
    }
    out
}

/// Decrypts RC2 in CBC mode with a key of `bits` effective bits and
/// removes the PKCS #7 padding.
///
/// # Errors
/// [`CryptoError::InvalidKeyLength`] for a key that is empty or longer
/// than 128 bytes and for effective bits outside 1 to 1024; otherwise as
/// [`triple_des_cbc_decrypt`].
pub fn rc2_cbc_decrypt(
    key: &[u8],
    bits: usize,
    iv: [u8; 8],
    data: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    if !(1..=128).contains(&key.len()) || !(1..=1024).contains(&bits) {
        return Err(CryptoError::InvalidKeyLength);
    }
    let words = rc2_words(key, bits);
    cbc(iv, data, |block| rc2_open(&words, block))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::test_util::hex;

    /// Vectors made with the `cryptography` package for Python.
    #[test]
    fn known_answers() {
        for (key, iv, plain, sealed) in [
            (
                "a54dca182530bb1d6d132cded6237b2ed91e3f721fcb1971",
                "174494d6493c9d5c",
                "",
                "f0fac6ced7d113c0",
            ),
            (
                "3460be31201e69fedaa0eee8b9997f5c7c2999fdafe59325",
                "3cd654af4dfad714",
                "27a0aeb3fee9232f8af2211f9ee491c5b10becb5563bfc1e",
                "4955f20c73b77c93625f2faadb38aef77016bd0668a282436cf3d9830fe43384",
            ),
            (
                "6f93427ecbc8fe2955e5cd8e46dc8ed4b7c2764d2a5a4d76",
                "7706f85d8690024a",
                "d6bda3401be9c8cbccc935f6cd1f61226ae15338ae1a34004d33ba0d246ac0",
                "6eaee1f3545fd01066770e177ac283cb756d377013aea02f14e00b233efc3e42",
            ),
        ] {
            let iv = hex(iv).try_into().unwrap();
            let opened = triple_des_cbc_decrypt(&hex(key), iv, &hex(sealed)).unwrap();
            assert_eq!(opened, hex(plain));
        }
        for (key, iv, plain, sealed) in [
            (
                "4c81b1baf23e3bf9eef5f79f2b4934af",
                "87f5520b69b94b0d",
                "",
                "4bdc72df855f33cc",
            ),
            (
                "982e85bb55b672a872637acd7466fcb6",
                "0e0e8ff18463b0e4",
                "b2ba29703474f064ac68f700f5b02b3dc666f45bdeaa2cca",
                "7cd75f5f78e60ca361dbc96b903ea54697a7128d45a12ba3de2bd0b735be47f8",
            ),
            (
                "edcd2b5157410e4dee4af2b34f430a07",
                "3447de636c0e806c",
                "957ba684d6431fb5ead7424d09e15d024c5848f23d1fa6f7361d7f618d1532",
                "cac2233d0860a7e3938847f84cd5600958a0bb6502eb1d79b344df998eff33d8",
            ),
        ] {
            let iv = hex(iv).try_into().unwrap();
            let opened = rc2_cbc_decrypt(&hex(key), 128, iv, &hex(sealed)).unwrap();
            assert_eq!(opened, hex(plain));
        }
    }

    /// Fewer effective bits than the key has: RFC 2268 section 5.
    #[test]
    fn rc2_effective_bits() {
        for (key, bits, sealed) in [
            ("0000000000000000", 63, "ebb773f993278eff"),
            ("88bca90e90875a", 64, "6ccf4308974c267f"),
            ("88bca90e90875a7f0f79c384627bafb2", 64, "1a807d272bbe5db1"),
            ("88bca90e90875a7f0f79c384627bafb2", 128, "2269552ab0f85ca6"),
        ] {
            let words = rc2_words(&hex(key), bits);
            let sealed: [u8; 8] = hex(sealed).try_into().unwrap();
            assert_eq!(rc2_open(&words, sealed), [0; 8], "{key} {bits}");
        }
    }

    #[test]
    fn what_is_refused() {
        let length = Err(CryptoError::InvalidKeyLength);
        assert_eq!(triple_des_cbc_decrypt(&[1; 16], [0; 8], &[0; 8]), length);
        assert_eq!(rc2_cbc_decrypt(&[], 128, [0; 8], &[0; 8]), length);
        assert_eq!(rc2_cbc_decrypt(&[1; 129], 128, [0; 8], &[0; 8]), length);
        assert_eq!(rc2_cbc_decrypt(&[1; 16], 0, [0; 8], &[0; 8]), length);
        for data in [&[][..], &[0; 7], &[0; 9]] {
            let refused = triple_des_cbc_decrypt(&[1; 24], [0; 8], data);
            assert_eq!(refused, Err(CryptoError::InvalidDataLength));
        }
        let wrong = triple_des_cbc_decrypt(&[1; 24], [0; 8], &[0; 8]);
        assert_eq!(wrong, Err(CryptoError::InvalidPadding));
    }
}
