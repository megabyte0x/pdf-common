//! Hand-built DEFLATE (RFC 1951) and zlib (RFC 1950) streams: known-good
//! decodings of stored, fixed-Huffman and dynamic-Huffman blocks, every
//! `InflateError` variant, and the `InflateOptions` knobs.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use pdfc_flate::{
    InflateError, InflateOptions, deflate, inflate, inflate_with, zlib_compress, zlib_decompress,
    zlib_decompress_with,
};

// ---------------------------------------------------------------------------
// A tiny bit writer that follows RFC 1951 §3.1.1: data elements are packed
// least-significant bit first, Huffman codes most-significant bit first.
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Bits {
    out: Vec<u8>,
    acc: u64,
    n: u32,
}

impl Bits {
    /// Writes `count` bits of `value`, least significant first.
    fn put(&mut self, value: u32, count: u32) {
        assert!(count <= 32);
        self.acc |= u64::from(value) << self.n;
        self.n += count;
        while self.n >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.n -= 8;
        }
    }

    /// Writes a Huffman code of `len` bits, most significant bit first.
    fn code(&mut self, code: u32, len: u32) {
        for i in (0..len).rev() {
            self.put((code >> i) & 1, 1);
        }
    }

    /// Pads to a byte boundary with zero bits.
    fn align(&mut self) {
        if self.n > 0 {
            let pad = 8 - self.n;
            self.put(0, pad);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        self.align();
        self.out
    }
}

/// The fixed literal/length code of RFC 1951 §3.2.6 as (code, length).
fn fixed_litlen(symbol: u32) -> (u32, u32) {
    match symbol {
        0..=143 => (0x30 + symbol, 8),
        144..=255 => (0x190 + symbol - 144, 9),
        256..=279 => (symbol - 256, 7),
        280..=287 => (0xC0 + symbol - 280, 8),
        _ => panic!("not a literal/length symbol"),
    }
}

/// Writes a fixed-Huffman literal/length symbol.
fn fixed_sym(bits: &mut Bits, symbol: u32) {
    let (code, len) = fixed_litlen(symbol);
    bits.code(code, len);
}

/// Writes a fixed-Huffman distance code (5 bits, RFC 1951 §3.2.6).
fn fixed_dist(bits: &mut Bits, code: u32) {
    bits.code(code, 5);
}

/// Starts a block: BFINAL then BTYPE.
fn block_header(bits: &mut Bits, last: bool, btype: u32) {
    bits.put(u32::from(last), 1);
    bits.put(btype, 2);
}

fn err(data: &[u8]) -> InflateError {
    inflate(data).expect_err("stream should be rejected")
}

// ---------------------------------------------------------------------------
// Stored blocks (RFC 1951 §3.2.4)
// ---------------------------------------------------------------------------

/// BFINAL=1, BTYPE=00, LEN=5, NLEN=!5, "hello".
const STORED_HELLO: &[u8] = &[0x01, 0x05, 0x00, 0xFA, 0xFF, b'h', b'e', b'l', b'l', b'o'];

#[test]
fn stored_blocks() {
    assert_eq!(inflate(STORED_HELLO).unwrap(), b"hello");
    assert_eq!(inflate(&[0x01, 0x00, 0x00, 0xFF, 0xFF]).unwrap(), b"");
    // Non-final "ab", then final "cd".
    let two = [
        0x00, 0x02, 0x00, 0xFD, 0xFF, b'a', b'b', 0x01, 0x02, 0x00, 0xFD, 0xFF, b'c', b'd',
    ];
    assert_eq!(inflate(&two).unwrap(), b"abcd");
    // Maximal 65,535-byte stored block.
    let payload: Vec<u8> = (0..65_535u32).map(|i| (i * 7 + 3) as u8).collect();
    let mut maximal = vec![0x01, 0xFF, 0xFF, 0x00, 0x00];
    maximal.extend_from_slice(&payload);
    assert_eq!(inflate(&maximal).unwrap(), payload);
}

#[test]
fn stored_block_after_partial_byte_is_aligned() {
    // A fixed block holding "x" (non-final), then a stored block that must
    // start at the next byte boundary.
    let mut bits = Bits::default();
    block_header(&mut bits, false, 1);
    fixed_sym(&mut bits, u32::from(b'x'));
    fixed_sym(&mut bits, 256);
    block_header(&mut bits, true, 0);
    bits.align();
    for byte in [0x03, 0x00, 0xFC, 0xFF, b'y', b'z', b'!'] {
        bits.put(u32::from(byte), 8);
    }
    assert_eq!(inflate(&bits.finish()).unwrap(), b"xyz!");
}

#[test]
fn trailing_bytes_after_final_block_are_ignored() {
    let mut data = STORED_HELLO.to_vec();
    data.extend_from_slice(b"garbage after the stream");
    assert_eq!(inflate(&data).unwrap(), b"hello");
}

// ---------------------------------------------------------------------------
// Fixed Huffman blocks (RFC 1951 §3.2.6)
// ---------------------------------------------------------------------------

#[test]
fn fixed_block_small_vectors() {
    // Empty: BFINAL=1, BTYPE=01, end-of-block code 0000000.
    assert_eq!(inflate(&[0x03, 0x00]).unwrap(), b"");
    // 'a' = literal 97, fixed code 0x30 + 97 = 0b1001_0001 (8 bits).
    assert_eq!(inflate(&[0x4B, 0x04, 0x00]).unwrap(), b"a");
}

#[test]
fn fixed_block_built_matches_constant() {
    let mut bits = Bits::default();
    block_header(&mut bits, true, 1);
    fixed_sym(&mut bits, 97);
    fixed_sym(&mut bits, 256);
    assert_eq!(bits.finish(), [0x4B, 0x04, 0x00]);
}

#[test]
fn fixed_block_literals_of_every_code_length() {
    // Literals 0..=143 use 8-bit codes, 144..=255 use 9-bit codes.
    let mut bits = Bits::default();
    block_header(&mut bits, true, 1);
    for byte in 0..=255u32 {
        fixed_sym(&mut bits, byte);
    }
    fixed_sym(&mut bits, 256);
    let expected: Vec<u8> = (0..=255u8).collect();
    assert_eq!(inflate(&bits.finish()).unwrap(), expected);
}

#[test]
fn fixed_block_back_reference() {
    // "abc" then <length 6, distance 3> -> "abcabcabc".
    // Length 6 is symbol 260 (no extra bits); distance 3 is code 2.
    let mut bits = Bits::default();
    block_header(&mut bits, true, 1);
    for &b in b"abc" {
        fixed_sym(&mut bits, u32::from(b));
    }
    fixed_sym(&mut bits, 260);
    fixed_dist(&mut bits, 2);
    fixed_sym(&mut bits, 256);
    assert_eq!(inflate(&bits.finish()).unwrap(), b"abcabcabc");
}

#[test]
fn fixed_block_overlapping_run() {
    // "x" then <length 258 (symbol 285), distance 1 (code 0)>: a run of 259.
    let mut bits = Bits::default();
    block_header(&mut bits, true, 1);
    fixed_sym(&mut bits, u32::from(b'x'));
    fixed_sym(&mut bits, 285);
    fixed_dist(&mut bits, 0);
    fixed_sym(&mut bits, 256);
    assert_eq!(inflate(&bits.finish()).unwrap(), vec![b'x'; 259]);
}

#[test]
fn fixed_block_length_and_distance_extra_bits() {
    // 300 distinct-ish bytes, then copy 20 bytes (symbol 269: base 19 + 2
    // extra bits = 1) from distance 300 (code 16: base 257 + 7 extra bits = 43).
    let prefix: Vec<u8> = (0..300u32).map(|i| (i % 251) as u8).collect();
    let mut bits = Bits::default();
    block_header(&mut bits, true, 1);
    for &b in &prefix {
        fixed_sym(&mut bits, u32::from(b));
    }
    fixed_sym(&mut bits, 269);
    bits.put(1, 2);
    fixed_dist(&mut bits, 16);
    bits.put(43, 7);
    fixed_sym(&mut bits, 256);
    let mut expected = prefix.clone();
    expected.extend_from_slice(&prefix[..20]);
    assert_eq!(inflate(&bits.finish()).unwrap(), expected);
}

#[test]
fn fixed_block_maximum_distance() {
    // 32768 literals, then copy 3 bytes from distance 32768
    // (code 29: base 24577 + 13 extra bits = 8191).
    let prefix: Vec<u8> = (0..32_768u32).map(|i| (i ^ (i >> 8)) as u8).collect();
    let mut bits = Bits::default();
    block_header(&mut bits, true, 1);
    for &b in &prefix {
        fixed_sym(&mut bits, u32::from(b));
    }
    fixed_sym(&mut bits, 257);
    fixed_dist(&mut bits, 29);
    bits.put(8191, 13);
    fixed_sym(&mut bits, 256);
    let mut expected = prefix.clone();
    expected.extend_from_slice(&prefix[..3]);
    assert_eq!(inflate(&bits.finish()).unwrap(), expected);
}

#[test]
fn back_reference_across_blocks() {
    // Block 1 (stored, non-final) "hello"; block 2 (fixed) copies it.
    let mut bits = Bits::default();
    block_header(&mut bits, false, 0);
    bits.align();
    for byte in [0x05u8, 0x00, 0xFA, 0xFF] {
        bits.put(u32::from(byte), 8);
    }
    for &b in b"hello" {
        bits.put(u32::from(b), 8);
    }
    block_header(&mut bits, true, 1);
    fixed_sym(&mut bits, 259); // length 5
    fixed_dist(&mut bits, 4); // distance 5..6, 1 extra bit
    bits.put(0, 1); // distance 5
    fixed_sym(&mut bits, 256);
    assert_eq!(inflate(&bits.finish()).unwrap(), b"hellohello");
}

// ---------------------------------------------------------------------------
// Dynamic Huffman blocks (RFC 1951 §3.2.7)
// ---------------------------------------------------------------------------

/// Order in which code-length code lengths are transmitted.
const CL_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// Writes a dynamic block header for a code-length code with lengths
/// `cl_lengths` (indexed by symbol 0..19), HLIT=`hlit`, HDIST=`hdist`.
fn dynamic_header(bits: &mut Bits, last: bool, hlit: u32, hdist: u32, cl_lengths: &[u32; 19]) {
    block_header(bits, last, 2);
    bits.put(hlit - 257, 5);
    bits.put(hdist - 1, 5);
    let used = CL_ORDER
        .iter()
        .rposition(|&s| cl_lengths[s] != 0)
        .map_or(4, |p| (p + 1).max(4));
    bits.put((used - 4) as u32, 4);
    for &symbol in &CL_ORDER[..used] {
        bits.put(cl_lengths[symbol], 3);
    }
}

/// Code-length code used by the dynamic tests: symbol 18 -> `0`,
/// symbol 1 -> `10`, symbol 2 -> `11` (canonical, complete).
fn cl_lengths_18_1_2() -> [u32; 19] {
    let mut lengths = [0; 19];
    lengths[18] = 1;
    lengths[1] = 2;
    lengths[2] = 2;
    lengths
}

fn cl_18(bits: &mut Bits, zeros: u32) {
    assert!((11..=138).contains(&zeros));
    bits.code(0b0, 1);
    bits.put(zeros - 11, 7);
}

fn cl_1(bits: &mut Bits) {
    bits.code(0b10, 2);
}

fn cl_2(bits: &mut Bits) {
    bits.code(0b11, 2);
}

/// A dynamic block whose literal/length code gives length 2 to 'a', 'b',
/// end-of-block and symbol 257 (match length 3), and whose distance code
/// gives length 1 to codes 0 and 1. Canonical codes: 'a'=00, 'b'=01,
/// EOB=10, 257=11; distance 1 = `0`, distance 2 = `1`.
fn dynamic_ab_tables(bits: &mut Bits, last: bool) {
    dynamic_header(bits, last, 258, 2, &cl_lengths_18_1_2());
    cl_18(bits, 97); // symbols 0..=96
    cl_2(bits); // 'a'
    cl_2(bits); // 'b'
    cl_18(bits, 138); // 99..=236
    cl_18(bits, 19); // 237..=255
    cl_2(bits); // 256
    cl_2(bits); // 257
    cl_1(bits); // distance code 0
    cl_1(bits); // distance code 1
}

#[test]
fn dynamic_block_with_match() {
    // "ab" + <length 3, distance 2> + EOB = "ababa".
    let mut bits = Bits::default();
    dynamic_ab_tables(&mut bits, true);
    bits.code(0b00, 2);
    bits.code(0b01, 2);
    bits.code(0b11, 2);
    bits.code(0b1, 1);
    bits.code(0b10, 2);
    assert_eq!(inflate(&bits.finish()).unwrap(), b"ababa");
}

#[test]
fn dynamic_then_fixed_then_stored() {
    let mut bits = Bits::default();
    dynamic_ab_tables(&mut bits, false);
    bits.code(0b01, 2); // 'b'
    bits.code(0b10, 2); // EOB
    block_header(&mut bits, false, 1);
    fixed_sym(&mut bits, u32::from(b'c'));
    fixed_sym(&mut bits, 256);
    block_header(&mut bits, true, 0);
    bits.align();
    for byte in [0x01, 0x00, 0xFE, 0xFF, b'd'] {
        bits.put(u32::from(byte), 8);
    }
    assert_eq!(inflate(&bits.finish()).unwrap(), b"bcd");
}

#[test]
fn dynamic_block_with_repeat_previous_code() {
    // Literal/length lengths: 'a'..='d' (97..=100) get 3 via "3, then repeat
    // previous 3 times" (symbol 16), plus EOB 3 and 'e','f','g' 3 -> eight
    // codes of length 3 (complete). One distance code of length 1.
    let mut cl = [0u32; 19];
    cl[18] = 2;
    cl[3] = 2;
    cl[16] = 2;
    cl[1] = 2; // complete: four symbols of length 2
    // Canonical order by symbol: 1 -> 00, 3 -> 01, 16 -> 10, 18 -> 11.
    let mut bits = Bits::default();
    dynamic_header(&mut bits, true, 257, 1, &cl);
    let z18 = |bits: &mut Bits, n: u32| {
        bits.code(0b11, 2);
        bits.put(n - 11, 7);
    };
    z18(&mut bits, 97);
    bits.code(0b01, 2); // 'a' = 3
    bits.code(0b10, 2); // repeat 3 more ('b','c','d')
    bits.put(0, 2); // 3 + 0
    bits.code(0b01, 2); // 'e'
    bits.code(0b01, 2); // 'f'
    bits.code(0b01, 2); // 'g'
    z18(&mut bits, 138); // 104..=241
    z18(&mut bits, 14); // 242..=255
    bits.code(0b01, 2); // EOB = 3
    bits.code(0b00, 2); // distance code 0 = 1
    // Canonical length-3 codes by symbol: a=000 b=001 c=010 d=011 e=100
    // f=101 g=110 EOB=111.
    for code in [0b110, 0b000, 0b001, 0b011, 0b100, 0b010] {
        bits.code(code, 3);
    }
    bits.code(0b111, 3);
    assert_eq!(inflate(&bits.finish()).unwrap(), b"gabdec");
}

#[test]
fn dynamic_block_with_short_zero_run() {
    // Uses code-length symbol 17 (3..=10 zeros, 3 extra bits). Lengths:
    // symbols 0..=255 zero except 'A' (65) = 1, EOB = 1. One distance
    // code with length 0 ("no distances").
    let mut cl = [0u32; 19];
    cl[17] = 2;
    cl[18] = 2;
    cl[1] = 2;
    cl[0] = 2;
    // Canonical: 0 -> 00, 1 -> 01, 17 -> 10, 18 -> 11.
    let mut bits = Bits::default();
    dynamic_header(&mut bits, true, 257, 1, &cl);
    bits.code(0b11, 2);
    bits.put(65 - 11, 7); // 0..=64
    bits.code(0b01, 2); // 'A'
    bits.code(0b11, 2);
    bits.put(138 - 11, 7); // 66..=203
    bits.code(0b11, 2);
    bits.put(45 - 11, 7); // 204..=248
    bits.code(0b10, 2);
    bits.put(7 - 3, 3); // 249..=255
    bits.code(0b01, 2); // EOB
    bits.code(0b00, 2); // distance 0: length 0
    // 'A' = 0, EOB = 1.
    for _ in 0..5 {
        bits.code(0, 1);
    }
    bits.code(1, 1);
    assert_eq!(inflate(&bits.finish()).unwrap(), b"AAAAA");
}

// ---------------------------------------------------------------------------
// Every InflateError variant
// ---------------------------------------------------------------------------

#[test]
fn error_invalid_block_type() {
    // BFINAL=1, BTYPE=11.
    assert_eq!(err(&[0x07, 0x00, 0x00]), InflateError::InvalidBlockType);
    // Also as a later block.
    let mut data = vec![0x00, 0x00, 0x00, 0xFF, 0xFF];
    data.push(0x07);
    assert_eq!(err(&data), InflateError::InvalidBlockType);
}

#[test]
fn error_invalid_stored_length() {
    assert_eq!(
        err(&[0x01, 0x05, 0x00, 0x00, 0x00, b'h', b'e', b'l', b'l', b'o']),
        InflateError::InvalidStoredLength
    );
    assert_eq!(
        err(&[0x01, 0x05, 0x00, 0xFA, 0xFE, b'h', b'e', b'l', b'l', b'o']),
        InflateError::InvalidStoredLength
    );
}

#[test]
fn error_unexpected_eof() {
    assert_eq!(err(&[]), InflateError::UnexpectedEof);
    // Stored block missing payload bytes.
    assert_eq!(err(&STORED_HELLO[..8]), InflateError::UnexpectedEof);
    // Stored header cut in the middle of LEN/NLEN.
    assert_eq!(err(&[0x01, 0x05, 0x00]), InflateError::UnexpectedEof);
    // A non-final block followed by nothing.
    assert_eq!(
        err(&[0x00, 0x00, 0x00, 0xFF, 0xFF]),
        InflateError::UnexpectedEof
    );
    // A fixed block without its end-of-block code.
    let mut bits = Bits::default();
    block_header(&mut bits, true, 1);
    for &b in b"abcdefgh" {
        fixed_sym(&mut bits, u32::from(b));
    }
    assert_eq!(err(&bits.finish()), InflateError::UnexpectedEof);
}

#[test]
fn error_invalid_huffman_table_oversubscribed() {
    // Code-length code with three symbols of length 1: over-subscribed.
    let mut cl = [0u32; 19];
    cl[18] = 1;
    cl[1] = 1;
    cl[2] = 1;
    let mut bits = Bits::default();
    dynamic_header(&mut bits, true, 257, 1, &cl);
    bits.put(0, 32);
    assert_eq!(err(&bits.finish()), InflateError::InvalidHuffmanTable);
}

#[test]
fn error_invalid_huffman_table_repeat_without_previous() {
    // Code-length symbol 16 (repeat previous) as the very first length.
    let mut cl = [0u32; 19];
    cl[16] = 1;
    cl[18] = 1;
    // Canonical: 16 -> 0, 18 -> 1.
    let mut bits = Bits::default();
    dynamic_header(&mut bits, true, 257, 1, &cl);
    bits.code(0, 1);
    bits.put(0, 2);
    bits.put(0, 32);
    assert_eq!(err(&bits.finish()), InflateError::InvalidHuffmanTable);
}

#[test]
fn error_invalid_huffman_table_repeat_past_end() {
    // 18 with 138 zeros, twice, overruns the 258 lengths (257 + 1).
    let mut cl = [0u32; 19];
    cl[18] = 1;
    cl[1] = 1;
    // Canonical: 1 -> 0, 18 -> 1.
    let mut bits = Bits::default();
    dynamic_header(&mut bits, true, 257, 1, &cl);
    bits.code(1, 1);
    bits.put(127, 7);
    bits.code(1, 1);
    bits.put(127, 7);
    bits.put(0, 32);
    assert_eq!(err(&bits.finish()), InflateError::InvalidHuffmanTable);
}

#[test]
fn error_invalid_huffman_table_no_end_of_block() {
    // Literal/length code: 'a' and 'b' of length 1, end-of-block absent.
    let mut bits = Bits::default();
    dynamic_header(&mut bits, true, 257, 1, &cl_lengths_18_1_2());
    cl_18(&mut bits, 97);
    cl_1(&mut bits);
    cl_1(&mut bits);
    cl_18(&mut bits, 138);
    cl_18(&mut bits, 20); // 237..=256: EOB gets length 0
    cl_1(&mut bits); // distance 0
    bits.put(0, 32);
    assert_eq!(err(&bits.finish()), InflateError::InvalidHuffmanTable);
}

#[test]
fn error_invalid_huffman_table_too_many_symbols() {
    // HLIT = 287 or 288 (field 30/31) exceeds the 286 allowed symbols.
    for hlit in [287, 288] {
        let mut bits = Bits::default();
        dynamic_header(&mut bits, true, hlit, 1, &cl_lengths_18_1_2());
        bits.put(0, 32);
        bits.put(0, 32);
        assert_eq!(
            err(&bits.finish()),
            InflateError::InvalidHuffmanTable,
            "HLIT {hlit}"
        );
    }
}

#[test]
fn error_invalid_huffman_table_incomplete_litlen() {
    // 'a' length 2, 'b' length 2, EOB length 2: incomplete (3 of 4 codes)
    // with more than one symbol.
    let mut bits = Bits::default();
    dynamic_header(&mut bits, true, 257, 1, &cl_lengths_18_1_2());
    cl_18(&mut bits, 97);
    cl_2(&mut bits);
    cl_2(&mut bits);
    cl_18(&mut bits, 138);
    cl_18(&mut bits, 19);
    cl_2(&mut bits); // EOB
    cl_1(&mut bits); // distance 0
    bits.put(0, 32);
    assert_eq!(err(&bits.finish()), InflateError::InvalidHuffmanTable);
}

#[test]
fn error_invalid_symbol_reserved_length() {
    // Fixed codes 286 and 287 are reserved.
    for symbol in [286, 287] {
        let mut bits = Bits::default();
        block_header(&mut bits, true, 1);
        fixed_sym(&mut bits, u32::from(b'a'));
        fixed_sym(&mut bits, symbol);
        fixed_dist(&mut bits, 0);
        fixed_sym(&mut bits, 256);
        assert_eq!(
            err(&bits.finish()),
            InflateError::InvalidSymbol,
            "symbol {symbol}"
        );
    }
}

#[test]
fn error_invalid_symbol_reserved_distance() {
    // Fixed distance codes 30 and 31 are reserved.
    for code in [30, 31] {
        let mut bits = Bits::default();
        block_header(&mut bits, true, 1);
        fixed_sym(&mut bits, u32::from(b'a'));
        fixed_sym(&mut bits, 257);
        fixed_dist(&mut bits, code);
        fixed_sym(&mut bits, 256);
        let mut data = bits.finish();
        // An invalid code within the last 15 bits of input could be a
        // truncated valid code, so the decoder deliberately reports end of
        // input there; with more input following it is a
        // definite InvalidSymbol.
        assert_eq!(err(&data), InflateError::UnexpectedEof, "distance {code}");
        data.extend_from_slice(&[0; 4]);
        assert_eq!(err(&data), InflateError::InvalidSymbol, "distance {code}");
    }
}

#[test]
fn error_length_without_distance_code() {
    // Dynamic block with no distance codes (one length-0 entry) that still
    // emits a length symbol: the distance cannot be decoded.
    let mut cl = [0u32; 19];
    cl[0] = 2;
    cl[1] = 2;
    cl[2] = 2;
    cl[18] = 2;
    // Canonical: 0 -> 00, 1 -> 01, 2 -> 10, 18 -> 11.
    let header = |bits: &mut Bits| {
        dynamic_header(bits, true, 258, 1, &cl);
        bits.code(0b11, 2);
        bits.put(97 - 11, 7); // 0..=96
        bits.code(0b01, 2); // 'a' = 1
        bits.code(0b11, 2);
        bits.put(138 - 11, 7); // 98..=235
        bits.code(0b11, 2);
        bits.put(20 - 11, 7); // 236..=255
        bits.code(0b10, 2); // EOB = 2
        bits.code(0b10, 2); // 257 = 2
        bits.code(0b00, 2); // distance 0 = 0
    };
    // Literal/length codes: 'a' = 0, EOB = 10, 257 = 11.
    let mut bits = Bits::default();
    header(&mut bits);
    bits.code(0, 1);
    bits.code(0b10, 2);
    assert_eq!(inflate(&bits.finish()).unwrap(), b"a");

    let mut bits = Bits::default();
    header(&mut bits);
    bits.code(0, 1);
    bits.code(0b11, 2);
    bits.put(0, 16);
    bits.code(0b10, 2);
    assert_eq!(err(&bits.finish()), InflateError::InvalidSymbol);
}

#[test]
fn error_distance_too_far() {
    // A match before any output.
    let mut bits = Bits::default();
    block_header(&mut bits, true, 1);
    fixed_sym(&mut bits, 257);
    fixed_dist(&mut bits, 0);
    fixed_sym(&mut bits, 256);
    assert_eq!(err(&bits.finish()), InflateError::DistanceTooFar);

    // Distance 2 after a single byte.
    let mut bits = Bits::default();
    block_header(&mut bits, true, 1);
    fixed_sym(&mut bits, u32::from(b'a'));
    fixed_sym(&mut bits, 257);
    fixed_dist(&mut bits, 1);
    fixed_sym(&mut bits, 256);
    assert_eq!(err(&bits.finish()), InflateError::DistanceTooFar);

    // Distance 4 after exactly 3 bytes (one past the boundary) ...
    let mut bits = Bits::default();
    block_header(&mut bits, true, 1);
    for &b in b"abc" {
        fixed_sym(&mut bits, u32::from(b));
    }
    fixed_sym(&mut bits, 257);
    fixed_dist(&mut bits, 3);
    fixed_sym(&mut bits, 256);
    assert_eq!(err(&bits.finish()), InflateError::DistanceTooFar);

    // ... while distance 3 after 3 bytes is fine.
    let mut bits = Bits::default();
    block_header(&mut bits, true, 1);
    for &b in b"abc" {
        fixed_sym(&mut bits, u32::from(b));
    }
    fixed_sym(&mut bits, 257);
    fixed_dist(&mut bits, 2);
    fixed_sym(&mut bits, 256);
    assert_eq!(inflate(&bits.finish()).unwrap(), b"abcabc");
}

#[test]
fn error_zlib_invalid_header() {
    let body = zlib_compress(b"data", 6);
    // Compression method 7 instead of 8.
    let mut bad = body.clone();
    bad[0] = 0x77;
    assert_eq!(zlib_decompress(&bad), Err(InflateError::InvalidHeader));
    // Window size 2^(8+8) > 32 KiB (CINFO = 8).
    let mut bad = body.clone();
    bad[0] = 0x88;
    assert_eq!(zlib_decompress(&bad), Err(InflateError::InvalidHeader));
    // FCHECK wrong.
    let mut bad = body.clone();
    bad[1] ^= 0x01;
    assert_eq!(zlib_decompress(&bad), Err(InflateError::InvalidHeader));
    // Raw DEFLATE fed to the zlib decoder.
    assert_eq!(
        zlib_decompress(STORED_HELLO),
        Err(InflateError::InvalidHeader)
    );
}

#[test]
fn zlib_header_variants_accepted() {
    // RFC 1950 headers for every FLEVEL and smaller windows.
    let raw = deflate(b"some data", 6);
    for (cmf, flg) in [
        (0x78, 0x01),
        (0x78, 0x5E),
        (0x78, 0x9C),
        (0x78, 0xDA),
        (0x08, 0x1D),
        (0x48, 0x0D),
    ] {
        assert_eq!((u16::from(cmf) << 8 | u16::from(flg)) % 31, 0);
        let mut data = vec![cmf, flg];
        data.extend_from_slice(&raw);
        data.extend_from_slice(&pdfc_flate::adler32(b"some data").to_be_bytes());
        assert_eq!(
            zlib_decompress(&data).unwrap(),
            b"some data",
            "{cmf:02x} {flg:02x}"
        );
    }
}

#[test]
fn error_zlib_preset_dictionary() {
    // 0x78 0x20: FDICT set, (0x7820 % 31) == 0.
    assert_eq!((0x7820u16) % 31, 0);
    let data = [0x78, 0x20, 0, 0, 0, 1, 0x03, 0x00];
    assert_eq!(zlib_decompress(&data), Err(InflateError::PresetDictionary));
}

#[test]
fn errors_display_and_error_trait() {
    let all = [
        InflateError::InvalidHeader,
        InflateError::PresetDictionary,
        InflateError::InvalidBlockType,
        InflateError::InvalidStoredLength,
        InflateError::InvalidHuffmanTable,
        InflateError::InvalidSymbol,
        InflateError::DistanceTooFar,
        InflateError::UnexpectedEof,
        InflateError::ChecksumMismatch,
        InflateError::OutputLimitExceeded,
    ];
    let mut messages = std::collections::HashSet::new();
    for e in all {
        let text = e.to_string();
        assert_ne!(text, "");
        assert!(messages.insert(text), "duplicate message for {e:?}");
        let dynamic: &dyn std::error::Error = &e;
        assert!(dynamic.source().is_none());
    }
}

// ---------------------------------------------------------------------------
// InflateOptions
// ---------------------------------------------------------------------------

#[test]
fn options_default_values() {
    let options = InflateOptions::default();
    assert_eq!(options.max_output, 1 << 30);
    assert!(options.verify_checksum);
    assert!(!options.allow_truncated);
}

fn with_limit(max_output: usize) -> InflateOptions {
    InflateOptions {
        max_output,
        ..InflateOptions::default()
    }
}

#[test]
fn max_output_exact_boundaries() {
    for len in [0usize, 1, 2, 5, 257, 258, 259, 4_096, 33_000, 70_000] {
        let data: Vec<u8> = (0..len).map(|i| (i % 13) as u8).collect();
        for level in [0, 1, 6, 9] {
            let raw = deflate(&data, level);
            assert_eq!(inflate_with(&raw, &with_limit(len)).unwrap(), data);
            assert_eq!(
                inflate_with(&raw, &with_limit(len + 1)).unwrap(),
                data,
                "len {len} level {level}"
            );
            let zlib = zlib_compress(&data, level);
            assert_eq!(zlib_decompress_with(&zlib, &with_limit(len)).unwrap(), data);
            if len > 0 {
                assert_eq!(
                    inflate_with(&raw, &with_limit(len - 1)),
                    Err(InflateError::OutputLimitExceeded),
                    "len {len} level {level}"
                );
                assert_eq!(
                    zlib_decompress_with(&zlib, &with_limit(len - 1)),
                    Err(InflateError::OutputLimitExceeded)
                );
            }
        }
    }
}

#[test]
fn max_output_stops_a_bomb() {
    // ~1 MiB of zeros compresses to about a kilobyte; a 64 KiB cap must stop it.
    let packed = deflate(&vec![0u8; 1 << 20], 9);
    assert!(packed.len() < 4_096);
    assert_eq!(
        inflate_with(&packed, &with_limit(64 << 10)),
        Err(InflateError::OutputLimitExceeded)
    );
}

#[test]
fn verify_checksum_false_ignores_bad_or_missing_trailer() {
    let options = InflateOptions {
        verify_checksum: false,
        ..InflateOptions::default()
    };
    let mut data = zlib_compress(b"lenient reader", 6);
    let last = data.len() - 1;
    data[last] ^= 0xFF;
    assert_eq!(zlib_decompress(&data), Err(InflateError::ChecksumMismatch));
    assert_eq!(
        zlib_decompress_with(&data, &options).unwrap(),
        b"lenient reader"
    );
    data.truncate(data.len() - 4);
    assert_eq!(
        zlib_decompress_with(&data, &options).unwrap(),
        b"lenient reader"
    );
    // Partial trailer.
    data.push(0);
    data.push(0);
    assert_eq!(
        zlib_decompress_with(&data, &options).unwrap(),
        b"lenient reader"
    );
}

#[test]
fn verify_checksum_is_ignored_by_raw_inflate() {
    let raw = deflate(b"raw data", 6);
    let options = InflateOptions {
        verify_checksum: false,
        ..InflateOptions::default()
    };
    assert_eq!(inflate_with(&raw, &options).unwrap(), b"raw data");
}

#[test]
fn allow_truncated_returns_a_prefix() {
    let options = InflateOptions {
        allow_truncated: true,
        ..InflateOptions::default()
    };
    let data: Vec<u8> = (0..50_000u32)
        .map(|i| b"lorem ipsum dolor sit amet "[(i % 27) as usize] ^ (i / 997) as u8)
        .collect();
    for level in [0, 1, 6, 9] {
        let raw = deflate(&data, level);
        let mut longest = 0;
        for cut in (0..raw.len()).step_by((raw.len() / 97).max(1)) {
            let partial = inflate_with(&raw[..cut], &options).unwrap();
            assert!(
                data.starts_with(&partial),
                "level {level} cut {cut}: output is not a prefix"
            );
            assert!(partial.len() >= longest || cut == 0);
            longest = longest.max(partial.len());
            assert_eq!(
                inflate(&raw[..cut]),
                Err(InflateError::UnexpectedEof),
                "level {level} cut {cut}"
            );
        }
        assert_eq!(inflate_with(&raw, &options).unwrap(), data);
    }
}

#[test]
fn allow_truncated_zlib() {
    let options = InflateOptions {
        allow_truncated: true,
        ..InflateOptions::default()
    };
    let data = b"truncated zlib stream ".repeat(200);
    let packed = zlib_compress(&data, 6);
    // Header only, or nothing at all, gives an empty prefix.
    assert_eq!(zlib_decompress_with(&[], &options).unwrap(), b"");
    assert_eq!(zlib_decompress_with(&[0x78], &options).unwrap(), b"");
    for cut in 2..packed.len() {
        let partial = zlib_decompress_with(&packed[..cut], &options).unwrap();
        assert!(data.starts_with(&partial), "cut {cut}");
    }
    // Missing trailer: the full data.
    assert_eq!(
        zlib_decompress_with(&packed[..packed.len() - 4], &options).unwrap(),
        data
    );
    // Truncation does not excuse other errors.
    let mut bad = packed.clone();
    let last = bad.len() - 1;
    bad[last] ^= 1;
    assert_eq!(
        zlib_decompress_with(&bad, &options),
        Err(InflateError::ChecksumMismatch)
    );
    assert_eq!(
        inflate_with(&[0x07], &options),
        Err(InflateError::InvalidBlockType)
    );
}
