//! CRC-32 (ISO-HDLC / ZIP / PNG polynomial 0xEDB88320, reflected) and
//! Adler-32 (RFC 1950 §8.2): published check values, a bit-by-bit
//! reference written from the definitions, and incremental == one-shot.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use pdfc_flate::{Adler32, Crc32, adler32, crc32};

/// Deterministic xorshift64 generator for test inputs.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next() as u8).collect()
    }
}

/// CRC-32 computed one bit at a time from the definition.
fn crc32_reference(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// Adler-32 computed from the definition in RFC 1950 §8.2.
fn adler32_reference(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    (b << 16) | a
}

#[test]
fn crc32_known_values() {
    // The CRC-32 "check" value (CRC catalogue, CRC-32/ISO-HDLC).
    assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    assert_eq!(crc32(b""), 0);
    assert_eq!(crc32(b"a"), 0xE8B7_BE43);
    assert_eq!(crc32(b"abc"), 0x3524_41C2);
    assert_eq!(
        crc32(b"The quick brown fox jumps over the lazy dog"),
        0x414F_A339
    );
    // 32 zero bytes and 32 0xFF bytes.
    assert_eq!(crc32(&[0u8; 32]), crc32_reference(&[0u8; 32]));
    assert_eq!(crc32(&[0xFFu8; 32]), 0xFF6C_AB0B);
}

/// Adler-32 example from its Wikipedia article and RFC 1950 definition.
#[test]
fn adler32_known_values() {
    assert_eq!(adler32(b""), 1);
    assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    assert_eq!(adler32(b"abc"), 0x024D_0127);
    assert_eq!(adler32(b"a"), 0x0062_0062);
}

#[test]
fn hashers_start_empty() {
    assert_eq!(Crc32::new().finalize(), 0);
    assert_eq!(Crc32::default().finalize(), 0);
    assert_eq!(Adler32::new().finalize(), 1);
    assert_eq!(Adler32::default().finalize(), 1);
    assert_eq!(Crc32::new(), Crc32::default());
    assert_eq!(Adler32::new(), Adler32::default());
}

#[test]
fn match_bitwise_reference_on_varied_lengths() {
    let mut rng = Rng(0x1234_5678_9ABC_DEF1);
    for len in (0..300).chain([511, 512, 513, 1023, 4096, 5552, 5553, 65_536, 100_003]) {
        let data = rng.bytes(len);
        assert_eq!(crc32(&data), crc32_reference(&data), "crc32 len {len}");
        assert_eq!(
            adler32(&data),
            adler32_reference(&data),
            "adler32 len {len}"
        );
    }
}

#[test]
fn adler32_modulo_reduction_with_all_ff() {
    // All-0xFF input maximises the sums and exercises the deferred
    // modulo reduction (5552-byte chunks in common implementations).
    for len in [5_551, 5_552, 5_553, 11_104, 1 << 20] {
        let data = vec![0xFFu8; len];
        assert_eq!(adler32(&data), adler32_reference(&data), "len {len}");
    }
}

#[test]
fn incremental_matches_one_shot_at_every_split() {
    let data: Vec<u8> = (0..200u32).map(|i| (i * 31 + 7) as u8).collect();
    let crc = crc32(&data);
    let adler = adler32(&data);
    for split in 0..=data.len() {
        let (head, tail) = data.split_at(split);
        let mut c = Crc32::new();
        c.update(head);
        c.update(tail);
        assert_eq!(c.finalize(), crc, "crc split {split}");
        let mut a = Adler32::new();
        a.update(head);
        a.update(tail);
        assert_eq!(a.finalize(), adler, "adler split {split}");
    }
}

#[test]
fn incremental_matches_one_shot_random_chunks() {
    let mut rng = Rng(42);
    let data = rng.bytes(300_000);
    let crc = crc32(&data);
    let adler = adler32(&data);
    for _ in 0..8 {
        let mut c = Crc32::new();
        let mut a = Adler32::new();
        let mut rest = &data[..];
        while !rest.is_empty() {
            let take = (rng.next() % 9_000) as usize;
            let take = take.min(rest.len());
            let (chunk, tail) = rest.split_at(take);
            c.update(chunk);
            a.update(chunk);
            // Reading the value mid-stream must not disturb the state.
            let _ = c.finalize();
            let _ = a.finalize();
            rest = tail;
        }
        assert_eq!(c.finalize(), crc);
        assert_eq!(a.finalize(), adler);
    }
}

#[test]
fn byte_at_a_time() {
    let data = b"The quick brown fox jumps over the lazy dog";
    let mut c = Crc32::new();
    let mut a = Adler32::new();
    for &b in data {
        c.update(&[b]);
        a.update(&[b]);
    }
    assert_eq!(c.finalize(), 0x414F_A339);
    assert_eq!(a.finalize(), adler32(data));
}

#[test]
fn empty_updates_are_no_ops() {
    let mut c = Crc32::new();
    c.update(b"1234");
    c.update(b"");
    c.update(b"56789");
    c.update(b"");
    assert_eq!(c.finalize(), 0xCBF4_3926);
    let mut a = Adler32::new();
    a.update(b"");
    a.update(b"Wikipedia");
    a.update(b"");
    assert_eq!(a.finalize(), 0x11E6_0398);
}

#[test]
fn hashers_are_copy_and_fork() {
    let mut base = Crc32::new();
    base.update(b"12345");
    let mut fork = base;
    fork.update(b"6789");
    assert_eq!(fork.finalize(), 0xCBF4_3926);
    assert_eq!(base.finalize(), crc32(b"12345"));

    let mut base = Adler32::new();
    base.update(b"Wiki");
    let mut fork = base;
    fork.update(b"pedia");
    assert_eq!(fork.finalize(), 0x11E6_0398);
    assert_eq!(base.finalize(), adler32(b"Wiki"));
}

#[test]
fn long_crc_chains_and_maximum_adler_lanes() {
    let data = Rng(123).bytes(1_000_003);
    let mut crc = Crc32::new();
    crc.update(&data[..7]);
    crc.update(&data[7..]);
    assert_eq!(crc.finalize(), crc32_reference(&data));
    let full = vec![255; 2 * 65536 + 63];
    assert_eq!(adler32(&full), adler32_reference(&full));
}
