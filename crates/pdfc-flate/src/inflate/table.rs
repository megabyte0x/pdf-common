//! Two-level Huffman decoding tables.
//!
//! A primary table indexed by the next `bits` input bits resolves every code
//! of that length or shorter in one lookup. Longer codes resolve through a
//! subtable whose pointer lives in the primary table.
//!
//! Each entry is a packed `u32`:
//!
//! | bits   | meaning                                                         |
//! |--------|-----------------------------------------------------------------|
//! | 0..6   | input bits to consume: the code plus, for a length or distance, |
//! |        | its extra bits; for a literal pair, both codes                  |
//! | 7      | [`DOUBLE_LITERAL`]: the entry holds two literals                |
//! | 8..12  | code length alone (literal, length, distance; the first code    |
//! |        | of a literal pair), or subtable index width                     |
//! | 12     | [`INVALID`]: code not assigned, or reserved symbol              |
//! | 13     | [`END_OF_BLOCK`]                                                |
//! | 14     | [`SUBTABLE`]: value is the subtable offset                      |
//! | 15     | [`LITERAL`]: value is the literal byte                          |
//! | 16..32 | value: literal (a pair: first in 16..24, second in 24..32),     |
//! |        | length/distance base, code-length symbol, subtable offset       |
//!
//! Consuming a whole length or distance (code and extra bits) is then one
//! shift by the low byte, and the extra bits are read from the bits saved
//! before it, off the decoder's critical path (see [`extra_bits`]).

use crate::InflateError;
use crate::tables::{
    CODE_LENGTH_MAX, DIST_BASE, DIST_EXTRA, END_OF_BLOCK as EOB_SYMBOL, LENGTH_BASE, LENGTH_EXTRA,
};

/// Entry flag: the code is unassigned or maps to a reserved symbol.
pub(super) const INVALID: u32 = 1 << 12;
/// Entry flag: end-of-block symbol.
pub(super) const END_OF_BLOCK: u32 = 1 << 13;
/// Entry flag: pointer to a subtable.
pub(super) const SUBTABLE: u32 = 1 << 14;
/// Entry flag: literal byte.
pub(super) const LITERAL: u32 = 1 << 15;
/// Entry flag, with [`LITERAL`]: two consecutive literal codes that fit in
/// the primary index together, decoded with one lookup.
pub(super) const DOUBLE_LITERAL: u32 = 1 << 7;
/// Mask of the consumed-bits field.
const ENTRY_LEN_MASK: u32 = 0x3f;

/// Primary index width for the literal/length table.
pub(super) const LITLEN_TABLE_BITS: u32 = 11;
/// Primary index width for the distance table.
pub(super) const DIST_TABLE_BITS: u32 = 8;
/// Primary index width for the code-length table (its codes never exceed 7 bits).
pub(super) const CODELEN_TABLE_BITS: u32 = 7;

/// Largest alphabet a table is built for: the 288 fixed literal/length code
/// lengths (the dynamic alphabets are smaller).
const ALPHABET_SIZE_MAX: usize = 288;

// The entry layout above: the consumed-bit count fits in bits 0..8, a code
// length or subtable width in bits 8..12, and every value in bits 16..32.
const _: () = assert!(CODE_LENGTH_MAX + 13 <= ENTRY_LEN_MASK);
const _: () = assert!(DOUBLE_LITERAL > ENTRY_LEN_MASK && DOUBLE_LITERAL < 1 << 8);
const _: () = assert!(CODE_LENGTH_MAX <= 0xf);
const _: () = assert!(INVALID | END_OF_BLOCK | SUBTABLE | LITERAL == 0xf000);
const _: () = assert!(LITLEN_TABLE_BITS <= CODE_LENGTH_MAX);
const _: () = assert!(DIST_TABLE_BITS <= CODE_LENGTH_MAX);

/// Which alphabet a table decodes, which decides how symbols become entries.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Alphabet {
    /// Literal/length alphabet (0..=287).
    LitLen,
    /// Distance alphabet (0..=31).
    Dist,
    /// Code-length alphabet (0..=18).
    CodeLen,
}

/// Number of input bits an entry consumes (for a length or distance, its
/// code and extra bits together).
#[inline]
pub(super) const fn entry_len(entry: u32) -> u32 {
    entry & ENTRY_LEN_MASK
}

/// Bits of the first code of a [`DOUBLE_LITERAL`] entry (or of any primary
/// literal entry).
#[inline]
pub(super) const fn first_code_len(entry: u32) -> u32 {
    (entry >> 8) & 0xf
}

/// Subtable index width of a [`SUBTABLE`] pointer entry.
#[inline]
const fn entry_sub_bits(entry: u32) -> u32 {
    (entry >> 8) & 0xf
}

/// The extra-bits value of a length or distance `entry`, taken from
/// `saved`, the input bits as they were before the entry was consumed.
#[inline(always)]
pub(super) const fn extra_bits(entry: u32, saved: u64) -> usize {
    let code_len = (entry >> 8) & 0xf;
    let total = entry_len(entry);
    ((saved & ((1u64 << total) - 1)) >> code_len) as usize
}

/// Value field of an entry.
#[inline]
pub(super) const fn entry_value(entry: u32) -> u32 {
    entry >> 16
}

/// A decoding table for one Huffman code whose primary level has `N`
/// (a power of two) entries.
pub(super) struct DecodeTable<const N: usize> {
    /// Primary table, indexed by the next `log2(N)` input bits.
    primary: [u32; N],
    /// All subtables, concatenated.
    sub: Vec<u32>,
}

/// Literal/length table.
pub(super) type LitLenTable = DecodeTable<{ 1 << LITLEN_TABLE_BITS }>;
/// Distance table.
pub(super) type DistTable = DecodeTable<{ 1 << DIST_TABLE_BITS }>;
/// Code-length table.
pub(super) type CodeLenTable = DecodeTable<{ 1 << CODELEN_TABLE_BITS }>;

impl<const N: usize> DecodeTable<N> {
    /// Primary index width.
    const BITS: u32 = N.trailing_zeros();

    /// Creates an empty table (every code invalid until [`Self::build`]).
    pub(super) fn new() -> Self {
        Self {
            primary: [INVALID; N],
            sub: Vec::new(),
        }
    }

    /// Looks up the entry for the next input bits, following a subtable
    /// pointer if necessary. On a subtable hit the primary bits are consumed
    /// from `peek` only conceptually: the returned entry's length already
    /// includes them.
    #[inline]
    pub(super) fn decode(&self, peek: u64) -> u32 {
        let entry = self.primary(peek);
        if entry & SUBTABLE == 0 {
            return entry;
        }
        self.subtable_entry(entry, peek)
    }

    /// Resolves a subtable pointer `entry` found for `peek`.
    #[inline]
    pub(super) fn subtable_entry(&self, entry: u32, peek: u64) -> u32 {
        let sub_bits = entry_sub_bits(entry);
        let index =
            entry_value(entry) as usize + ((peek >> Self::BITS) & ((1 << sub_bits) - 1)) as usize;
        // Subtable leaves store only their own lengths (consumed bits and
        // code length); add the primary bits to both.
        self.sub
            .get(index)
            .map_or(INVALID, |&leaf| leaf + Self::BITS * 0x101)
    }

    /// Looks up the primary entry only (used by literal fast paths).
    #[inline]
    pub(super) fn primary(&self, peek: u64) -> u32 {
        self.primary[peek as usize & (N - 1)]
    }

    /// Rebuilds the table for canonical Huffman code `lengths`
    /// (RFC 1951 section 3.2.2), where `lengths[s]` is symbol `s`'s code
    /// length and 0 means unused.
    ///
    /// Over-subscribed codes are rejected. Incomplete codes are rejected too,
    /// except for the degenerate cases encoders legitimately produce: a
    /// literal/length or distance code with a single one-bit code, and a
    /// distance code with no codes at all. Unassigned bit patterns of those
    /// decode to [`INVALID`] entries, which the decoder reports if hit.
    pub(super) fn build(&mut self, lengths: &[u8], alphabet: Alphabet) -> Result<(), InflateError> {
        assert!(lengths.len() <= ALPHABET_SIZE_MAX);
        let count = count_lengths(lengths, alphabet)?;
        let (sorted, total) = canonical_order(lengths, &count);
        assert!(total <= lengths.len());

        let bits = Self::BITS;
        self.primary.fill(INVALID);
        self.sub.clear();

        let mut remaining = count;
        let mut code: u32 = 0;
        let mut len: u32 = 1;
        let mut sub_prefix = u32::MAX;
        let mut sub_offset = 0usize;
        let mut sub_bits = 0u32;
        for &symbol in &sorted[..total] {
            let symbol_len = u32::from(lengths[usize::from(symbol)]);
            if symbol_len > len {
                code <<= symbol_len - len;
                len = symbol_len;
            }
            let (leaf, extra) = leaf_entry(alphabet, usize::from(symbol));
            if len <= bits {
                let start = reverse(code, len) as usize;
                let leaf = leaf | len << 8 | (len + extra);
                for slot in self.primary.iter_mut().skip(start).step_by(1 << len) {
                    *slot = leaf;
                }
            } else {
                let prefix = code >> (len - bits);
                if prefix != sub_prefix {
                    sub_prefix = prefix;
                    sub_bits = subtable_bits(&remaining, len, bits);
                    sub_offset = self.sub.len();
                    self.sub.resize(sub_offset + (1 << sub_bits), INVALID);
                    let pointer = SUBTABLE | ((sub_offset as u32) << 16) | (sub_bits << 8) | bits;
                    self.primary[reverse(prefix, bits) as usize] = pointer;
                }
                let tail_len = len - bits;
                let tail = code & ((1 << tail_len) - 1);
                let start = reverse(tail, tail_len) as usize;
                let leaf = leaf | tail_len << 8 | (tail_len + extra);
                let sub = &mut self.sub[sub_offset..sub_offset + (1 << sub_bits)];
                for slot in sub.iter_mut().skip(start).step_by(1 << tail_len) {
                    *slot = leaf;
                }
            }
            remaining[len as usize] -= 1;
            code += 1;
        }
        // Every symbol of every length was placed exactly once.
        assert!(remaining.iter().all(|&n| n == 0));
        if alphabet == Alphabet::LitLen {
            self.pair_literals();
        }
        Ok(())
    }

    /// Turns each primary literal entry whose code leaves room in the index
    /// for the whole code of a following literal into a
    /// [`DOUBLE_LITERAL`] entry, so the decoder emits both with one lookup.
    ///
    /// The bits after a first code of `n` bits are the index shifted right
    /// by `n`; the entry found there is exact when its code fits in the
    /// `BITS - n` bits that are known. Indices are visited downwards, and
    /// `index >> n` is smaller than `index` (or equal for index 0), so the
    /// entry looked up is always a single, not-yet-paired one.
    fn pair_literals(&mut self) {
        let bits = Self::BITS;
        for index in (0..N).rev() {
            let first = self.primary[index];
            let first_len = entry_len(first);
            if first & (LITERAL | DOUBLE_LITERAL) != LITERAL || first_len >= bits {
                continue;
            }
            let second = self.primary[index >> first_len];
            let total_len = first_len + entry_len(second);
            if second & (LITERAL | DOUBLE_LITERAL) != LITERAL || total_len > bits {
                continue;
            }
            debug_assert!(entry_value(first) < 256 && entry_value(second) < 256);
            let pair = entry_value(first) | entry_value(second) << 8;
            self.primary[index] =
                LITERAL | DOUBLE_LITERAL | pair << 16 | first_len << 8 | total_len;
        }
    }
}

/// Counts the codes of each length in `lengths` (index 0 is left at zero)
/// and checks that they form a usable code: no length above the maximum,
/// not over-subscribed, and complete unless `alphabet` allows otherwise.
fn count_lengths(lengths: &[u8], alphabet: Alphabet) -> Result<[u16; 16], InflateError> {
    let mut count = [0u16; 16];
    for &len in lengths {
        let len = usize::from(len);
        if len > CODE_LENGTH_MAX as usize {
            return Err(InflateError::InvalidHuffmanTable);
        }
        count[len] += 1;
    }
    count[0] = 0;

    // Unused code space, doubled at each length (the Kraft sum, scaled).
    let mut left: i32 = 1;
    for &n in &count[1..] {
        left = (left << 1) - i32::from(n);
        if left < 0 {
            return Err(InflateError::InvalidHuffmanTable);
        }
    }
    if left > 0 && !incomplete_allowed(&count, alphabet) {
        return Err(InflateError::InvalidHuffmanTable);
    }
    Ok(count)
}

/// The used symbols of `lengths` sorted by (length, symbol), which is the
/// canonical code order, and their number. `count` holds the number of
/// codes of each length, as [`count_lengths`] returns it.
fn canonical_order(lengths: &[u8], count: &[u16; 16]) -> ([u16; ALPHABET_SIZE_MAX], usize) {
    let length_max = CODE_LENGTH_MAX as usize;
    let mut offsets = [0u16; 17];
    for len in 1..=length_max {
        offsets[len + 1] = offsets[len] + count[len];
    }
    let mut sorted = [0u16; ALPHABET_SIZE_MAX];
    for (symbol, &len) in lengths.iter().enumerate() {
        if len != 0 {
            let slot = &mut offsets[usize::from(len)];
            sorted[usize::from(*slot)] = symbol as u16;
            *slot += 1;
        }
    }
    (sorted, usize::from(offsets[length_max + 1]))
}

/// Whether an incomplete code with per-length `count`s may be used.
fn incomplete_allowed(count: &[u16; 16], alphabet: Alphabet) -> bool {
    let total: u16 = count.iter().sum();
    match alphabet {
        Alphabet::CodeLen => false,
        Alphabet::LitLen => total == 1 && count[1] == 1,
        Alphabet::Dist => total == 0 || (total == 1 && count[1] == 1),
    }
}

/// Width of the subtable needed for the next codes, which start at length
/// `len`: the smallest width whose subtree the remaining codes fill.
fn subtable_bits(remaining: &[u16; 16], len: u32, primary_bits: u32) -> u32 {
    debug_assert!(len > primary_bits && len <= CODE_LENGTH_MAX);
    let mut sub_bits = len - primary_bits;
    let mut left: i32 = 1 << sub_bits;
    // Bounded by the longest code length.
    while sub_bits + primary_bits < CODE_LENGTH_MAX {
        left -= i32::from(remaining[(sub_bits + primary_bits) as usize]);
        if left <= 0 {
            break;
        }
        sub_bits += 1;
        left <<= 1;
    }
    sub_bits
}

/// Reverses the low `len` bits of `code` (`1 <= len <= 15`).
#[inline]
const fn reverse(code: u32, len: u32) -> u32 {
    debug_assert!(len >= 1 && len <= CODE_LENGTH_MAX);
    code.reverse_bits() >> (32 - len)
}

/// Entry (without its length fields) describing `symbol` of `alphabet`,
/// and the number of extra bits that follow the symbol's code.
fn leaf_entry(alphabet: Alphabet, symbol: usize) -> (u32, u32) {
    match alphabet {
        Alphabet::CodeLen => ((symbol as u32) << 16, 0),
        Alphabet::LitLen => {
            if symbol < EOB_SYMBOL {
                (LITERAL | ((symbol as u32) << 16), 0)
            } else if symbol == EOB_SYMBOL {
                (END_OF_BLOCK, 0)
            } else if let (Some(&base), Some(&extra)) = (
                LENGTH_BASE.get(symbol - 257),
                LENGTH_EXTRA.get(symbol - 257),
            ) {
                (u32::from(base) << 16, u32::from(extra))
            } else {
                (INVALID, 0)
            }
        }
        Alphabet::Dist => {
            if let (Some(&base), Some(&extra)) = (DIST_BASE.get(symbol), DIST_EXTRA.get(symbol)) {
                (u32::from(base) << 16, u32::from(extra))
            } else {
                (INVALID, 0)
            }
        }
    }
}
