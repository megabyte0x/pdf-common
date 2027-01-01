//! Constant tables defined by RFC 1951, shared by the encoder and the decoder.

/// Number of literal/length symbols that may appear in a block (0..=285).
pub(crate) const LITLEN_SYMBOL_COUNT: usize = 286;
/// Number of distance symbols that may appear in a block (0..=29).
pub(crate) const DIST_SYMBOL_COUNT: usize = 30;
/// Number of code-length alphabet symbols (0..=18).
pub(crate) const CODELEN_SYMBOL_COUNT: usize = 19;
/// The end-of-block symbol.
pub(crate) const END_OF_BLOCK: usize = 256;
/// Shortest match DEFLATE can express.
pub(crate) const MATCH_LENGTH_MIN: usize = 3;
/// Longest match DEFLATE can express.
pub(crate) const MATCH_LENGTH_MAX: usize = 258;
/// Largest back-reference distance DEFLATE can express.
pub(crate) const WINDOW_SIZE_BYTES: usize = 32_768;
/// Longest Huffman code allowed for literal/length and distance alphabets.
pub(crate) const CODE_LENGTH_MAX: u32 = 15;
/// Longest Huffman code allowed for the code-length alphabet.
pub(crate) const CODELEN_CODE_LENGTH_MAX: u32 = 7;

/// Base match length of length symbols 257..=285 (RFC 1951 section 3.2.5).
pub(crate) const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];

/// Extra bits of length symbols 257..=285.
pub(crate) const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];

/// Base distance of distance symbols 0..=29.
pub(crate) const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];

/// Extra bits of distance symbols 0..=29.
pub(crate) const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

// The tables above describe exactly the symbols the format defines: length
// symbols 257..=285 reach the longest match, the last distance symbol with
// all its extra bits set reaches the window size, and no length or distance
// needs more extra bits than the encoder's packed sequences and the
// decoder's table entries have room for.
const _: () = assert!(END_OF_BLOCK + 1 + LENGTH_BASE.len() == LITLEN_SYMBOL_COUNT);
const _: () = assert!(LENGTH_EXTRA.len() == LENGTH_BASE.len());
const _: () = assert!(LENGTH_BASE[0] as usize == MATCH_LENGTH_MIN);
const _: () = assert!(LENGTH_BASE[LENGTH_BASE.len() - 1] as usize == MATCH_LENGTH_MAX);
const _: () = assert!(DIST_BASE.len() == DIST_SYMBOL_COUNT);
const _: () = assert!(DIST_EXTRA.len() == DIST_SYMBOL_COUNT);
const _: () = assert!(
    DIST_BASE[DIST_SYMBOL_COUNT - 1] as usize + (1 << DIST_EXTRA[DIST_SYMBOL_COUNT - 1])
        == WINDOW_SIZE_BYTES + 1
);
const _: () = assert!(CODELEN_CODE_LENGTH_MAX < CODE_LENGTH_MAX);
const _: () = assert!(CODE_LENGTH_MAX + 13 < 1 << 8);

/// Order in which code-length code lengths are transmitted (RFC 1951 section 3.2.7).
pub(crate) const CODELEN_ORDER: [usize; CODELEN_SYMBOL_COUNT] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// Code lengths of the fixed literal/length code (RFC 1951 section 3.2.6).
pub(crate) const FIXED_LITLEN_LENGTHS: [u8; 288] = fixed_litlen_lengths();

/// Code lengths of the fixed distance code.
pub(crate) const FIXED_DIST_LENGTHS: [u8; 32] = [5; 32];

const fn fixed_litlen_lengths() -> [u8; 288] {
    let mut lengths = [0u8; 288];
    let mut i = 0;
    while i < 288 {
        lengths[i] = if i < 144 {
            8
        } else if i < 256 {
            9
        } else if i < 280 {
            7
        } else {
            8
        };
        i += 1;
    }
    lengths
}

/// Maps a match length (3..=258) to its length symbol minus 257.
pub(crate) const LENGTH_SYMBOL: [u8; MATCH_LENGTH_MAX + 1] = length_symbol_table();

const fn length_symbol_table() -> [u8; MATCH_LENGTH_MAX + 1] {
    let mut table = [0u8; MATCH_LENGTH_MAX + 1];
    let mut sym = 0;
    while sym < 29 {
        let base = LENGTH_BASE[sym] as usize;
        let span = 1usize << LENGTH_EXTRA[sym];
        let mut len = base;
        while len < base + span && len <= MATCH_LENGTH_MAX {
            table[len] = sym as u8;
            len += 1;
        }
        sym += 1;
    }
    // Length 258 has its own symbol (285) even though symbol 284 with all
    // extra bits set would also reach 258; RFC 1951 reserves that value.
    table[MATCH_LENGTH_MAX] = 28;
    table
}

/// Distance-symbol lookup: entries `0..256` map `distance - 1` directly;
/// entries `256..512` map `256 + ((distance - 1) >> 7)` for larger distances.
const DIST_SYMBOL: [u8; 512] = dist_symbol_table();

const fn dist_code_slow(distance: usize) -> u8 {
    let mut sym = 29;
    while DIST_BASE[sym] as usize > distance {
        sym -= 1;
    }
    sym as u8
}

const fn dist_symbol_table() -> [u8; 512] {
    let mut table = [0u8; 512];
    let mut i = 0;
    while i < 256 {
        table[i] = dist_code_slow(i + 1);
        i += 1;
    }
    let mut j = 2;
    while j < 256 {
        table[256 + j] = dist_code_slow((j << 7) + 1);
        j += 1;
    }
    table
}

/// Returns the distance symbol (0..=29) for a distance in `1..=32768`,
/// without branching on the distance.
#[inline(always)]
pub(crate) fn dist_symbol(distance: u32) -> usize {
    debug_assert!(distance >= 1 && distance as usize <= WINDOW_SIZE_BYTES);
    let d = (distance - 1) as usize;
    let index = if d < 256 { d } else { 256 + (d >> 7) };
    DIST_SYMBOL[index & 511] as usize
}
