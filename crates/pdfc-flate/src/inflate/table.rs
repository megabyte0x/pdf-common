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
//! |        | its extra bits; for two symbols in one entry, both codes        |
//! | 6      | [`LITERAL_LENGTH`]: a literal and the length after it           |
//! | 7      | [`DOUBLE_LITERAL`]: the entry holds two literals                |
//! | 8..12  | length of the code, or of both, without extra bits; or subtable |
//! |        | index width                                                     |
//! | 12     | [`INVALID`]: code not assigned, or reserved symbol              |
//! | 13     | [`END_OF_BLOCK`]                                                |
//! | 14     | [`SUBTABLE`]: value is the subtable offset                      |
//! | 15     | [`LITERAL`]: value is the literal byte                          |
//! | 16..32 | value: distance base, code-length symbol or subtable offset; of |
//! |        | a literal/length entry 16..24 hold the literal or the first of  |
//! |        | two, and 24..32 the second, or the length base less 3           |
//!
//! Consuming a whole length or distance (code and extra bits) is then one
//! shift by the low byte, and the extra bits are read from the bits saved
//! before it, off the decoder's critical path (see [`extra_bits`]).
//!
//! An entry holds two symbols where both codes fit in the primary index
//! together. Most literals come in runs that end with a match, so that many
//! symbols take half a look-up, and the decoder has to guess less often what
//! comes next.

use crate::InflateError;
use crate::tables::{
    CODE_LENGTH_MAX, DIST_BASE, DIST_EXTRA, END_OF_BLOCK as EOB_SYMBOL, LENGTH_BASE, LENGTH_EXTRA,
    LITLEN_SYMBOL_COUNT, MATCH_LENGTH_MIN,
};

/// Entry flag: the code is unassigned or maps to a reserved symbol.
pub(super) const INVALID: u32 = 1 << 12;
/// Entry flag: end-of-block symbol.
pub(super) const END_OF_BLOCK: u32 = 1 << 13;
/// Entry flag: pointer to a subtable.
pub(super) const SUBTABLE: u32 = 1 << 14;
/// Entry flag: literal byte.
pub(super) const LITERAL: u32 = 1 << 15;
/// Entry flag, with [`LITERAL`]: two literals.
pub(super) const DOUBLE_LITERAL: u32 = 1 << 7;
/// Entry flag, without [`LITERAL`]: a literal and then a length.
pub(super) const LITERAL_LENGTH: u32 = 1 << 6;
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
const _: () = assert!(LITERAL_LENGTH > ENTRY_LEN_MASK && DOUBLE_LITERAL < 1 << 8);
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

/// Subtable index width of a [`SUBTABLE`] pointer entry.
#[inline]
const fn entry_sub_bits(entry: u32) -> u32 {
    (entry >> 8) & 0xf
}

/// The extra-bits value of a length or distance `entry`, taken from
/// `saved`, the input bits as they were before the entry was consumed.
#[inline(always)]
pub(super) const fn extra_bits(entry: u32, saved: u64) -> usize {
    debug_assert!(entry & (INVALID | END_OF_BLOCK | SUBTABLE | LITERAL) == 0);
    // Shifts look at the low six bits only, so neither count needs a mask.
    let low = saved & !u64::MAX.wrapping_shl(entry);
    low.wrapping_shr(entry >> 8) as usize
}

/// The match length of a length `entry`, with its extra bits from `saved`.
#[inline(always)]
pub(super) const fn match_length(entry: u32, saved: u64) -> usize {
    (entry >> 24) as usize + MATCH_LENGTH_MIN + extra_bits(entry, saved)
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
    /// Code lengths of the literals, in a literal/length table.
    literal_lengths: [u8; EOB_SYMBOL],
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
            literal_lengths: [0; EOB_SYMBOL],
        }
    }

    /// Like [`Self::decode`] in a literal/length table, for one symbol: of an
    /// entry that holds two, gives the first.
    pub(super) fn decode_one(&self, peek: u64) -> u32 {
        let entry = self.decode(peek);
        if entry & (DOUBLE_LITERAL | LITERAL_LENGTH) == 0 {
            return entry;
        }
        let literal = entry_value(entry) & 0xff;
        let len = u32::from(self.literal_lengths[literal as usize]);
        LITERAL | literal << 16 | (len * ONE_BIT)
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
        let (count, complete) = count_lengths(lengths, alphabet)?;
        let (sorted, total) = canonical_order(lengths, &count);
        assert!(total <= lengths.len());
        let sorted = &sorted[..total];
        self.sub.clear();
        if alphabet == Alphabet::LitLen {
            self.literal_lengths.copy_from_slice(&lengths[..EOB_SYMBOL]);
        }
        if complete {
            self.fill(sorted, &count, alphabet);
        } else {
            // No code, or one of one bit.
            self.primary.fill(INVALID);
            if let Some(&symbol) = sorted.first() {
                let entry = alphabet.leaves()[usize::from(symbol)] + ONE_BIT;
                for slot in self.primary.iter_mut().step_by(2) {
                    *slot = entry;
                }
            }
        }
        Ok(())
    }

    /// Fills the table for a complete code with the symbols in `sorted`
    /// order, `count` of each length.
    ///
    /// The table grows with the code length: with all codes of up to `n` bits
    /// placed in its first `2^n` slots, a copy of them makes the table for one
    /// more bit, in which the codes of `n + 1` bits then take their slots. So
    /// each code is written once, and copies do the rest. Slots that no code
    /// took yet hold what an earlier table left there, and each gets a code or
    /// a pointer in the end, as the code is complete.
    fn fill(&mut self, sorted: &[u16], count: &[u16; 16], alphabet: Alphabet) {
        let leaves = alphabet.leaves();
        // The codes, last bit first as the input has them, in `sorted` order.
        let mut codes = [0u16; ALPHABET_SIZE_MAX];
        // Where the codes of each length start.
        let mut starts = [0usize; 17];
        let mut code = 0u32;
        for len in 1..=Self::BITS {
            let half = 1usize << (len - 1);
            self.primary.copy_within(..half, half);
            let start = starts[len as usize];
            let end = start + usize::from(count[len as usize]);
            starts[len as usize + 1] = end;
            for (&symbol, place) in sorted[start..end].iter().zip(&mut codes[start..end]) {
                self.primary[code as usize] = leaves[usize::from(symbol)] + len * ONE_BIT;
                *place = code as u16;
                code = next_code(code, len);
            }
            if alphabet == Alphabet::LitLen {
                self.fill_pairs(len, sorted, &codes, &starts);
            }
        }
        self.fill_subtables(sorted, count, starts[Self::BITS as usize + 1], code, leaves);
    }

    /// Writes the entries of a literal and a literal or length after it whose
    /// codes have `total` bits together.
    fn fill_pairs(
        &mut self,
        total: u32,
        sorted: &[u16],
        codes: &[u16; ALPHABET_SIZE_MAX],
        starts: &[usize; 17],
    ) {
        for first_len in 1..total {
            let firsts = starts[first_len as usize]..starts[first_len as usize + 1];
            let second_len = (total - first_len) as usize;
            let seconds = starts[second_len]..starts[second_len + 1];
            if firsts.is_empty() || seconds.is_empty() {
                continue;
            }
            for (&first, &first_code) in sorted[firsts.clone()].iter().zip(&codes[firsts]) {
                // Literals come first among the codes of a length.
                if usize::from(first) >= EOB_SYMBOL {
                    break;
                }
                let first = u32::from(first) << 16 | (total * ONE_BIT);
                let seconds = sorted[seconds.clone()].iter().zip(&codes[seconds.clone()]);
                for (&second, &second_code) in seconds {
                    let second = LITLEN_SECONDS[usize::from(second)];
                    // Nothing pairs with the end of a block.
                    if second != 0 {
                        let index = usize::from(first_code) | usize::from(second_code) << first_len;
                        self.primary[index & (N - 1)] = first + second;
                    }
                }
            }
        }
    }

    /// Places the codes longer than the primary index, which begin at `next`
    /// in `sorted` with `code`.
    fn fill_subtables(
        &mut self,
        sorted: &[u16],
        count: &[u16; 16],
        next: usize,
        mut code: u32,
        leaves: &[u32; ALPHABET_SIZE_MAX],
    ) {
        let mut remaining = *count;
        let mut next = next;
        let mut prefix = u32::MAX;
        let mut offset = 0usize;
        let mut sub_bits = 0u32;
        for len in Self::BITS + 1..=CODE_LENGTH_MAX {
            let tail_len = len - Self::BITS;
            for _ in 0..count[len as usize] {
                if code & (N as u32 - 1) != prefix {
                    prefix = code & (N as u32 - 1);
                    sub_bits = subtable_bits(&remaining, len, Self::BITS);
                    offset = self.sub.len();
                    self.sub.resize(offset + (1 << sub_bits), INVALID);
                    self.primary[prefix as usize] =
                        SUBTABLE | (offset as u32) << 16 | sub_bits << 8 | Self::BITS;
                }
                // Leaves count their own bits only; `subtable_entry` adds the
                // primary ones.
                let leaf = leaves[usize::from(sorted[next])] + tail_len * ONE_BIT;
                let start = (code >> Self::BITS) as usize;
                for slot in self.sub[offset..]
                    .iter_mut()
                    .skip(start)
                    .step_by(1 << tail_len)
                {
                    *slot = leaf;
                }
                remaining[len as usize] -= 1;
                next += 1;
                code = next_code(code, len);
            }
        }
        debug_assert_eq!(next, sorted.len());
        debug_assert!(offset + (1 << sub_bits) >= self.sub.len());
    }
}

/// What one bit of a code adds to an entry: to the bits to consume and to the
/// length of the code.
const ONE_BIT: u32 = 0x101;

/// The code after `code` among the codes of `len` bits, both with the last bit
/// first: a count whose lowest bit is the highest. 0 after the last one. A
/// longer code starts with the same bits, so that the first code of a greater
/// length is the one that would come next of a smaller one.
#[inline]
const fn next_code(code: u32, len: u32) -> u32 {
    debug_assert!(len >= 1 && len <= CODE_LENGTH_MAX && code >> len == 0);
    let zeros = !code & ((1 << len) - 1);
    if zeros == 0 {
        return 0;
    }
    let highest = 1 << zeros.ilog2();
    code & (highest - 1) | highest
}

/// Counts the codes of each length in `lengths` (index 0 is left at zero)
/// and checks that they form a usable code: no length above the maximum,
/// not over-subscribed, and complete unless `alphabet` allows otherwise. Also
/// returns whether it is complete.
fn count_lengths(lengths: &[u8], alphabet: Alphabet) -> Result<([u16; 16], bool), InflateError> {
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
    Ok((count, left == 0))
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

impl Alphabet {
    /// The entry of each symbol, without the length of its code.
    const fn leaves(self) -> &'static [u32; ALPHABET_SIZE_MAX] {
        static LITLEN: [u32; ALPHABET_SIZE_MAX] = leaves(Alphabet::LitLen);
        static DIST: [u32; ALPHABET_SIZE_MAX] = leaves(Alphabet::Dist);
        static CODELEN: [u32; ALPHABET_SIZE_MAX] = leaves(Alphabet::CodeLen);
        match self {
            Self::LitLen => &LITLEN,
            Self::Dist => &DIST,
            Self::CodeLen => &CODELEN,
        }
    }
}

const fn leaves(alphabet: Alphabet) -> [u32; ALPHABET_SIZE_MAX] {
    let mut leaves = [INVALID; ALPHABET_SIZE_MAX];
    let mut symbol = 0;
    while symbol < ALPHABET_SIZE_MAX {
        leaves[symbol] = leaf_entry(alphabet, symbol);
        symbol += 1;
    }
    leaves
}

/// What a literal/length symbol that comes second in an entry adds to it, or
/// 0 if it can't be there.
static LITLEN_SECONDS: [u32; ALPHABET_SIZE_MAX] = {
    let mut seconds = [0; ALPHABET_SIZE_MAX];
    let mut symbol = 0;
    while symbol < LITLEN_SYMBOL_COUNT {
        if symbol < EOB_SYMBOL {
            seconds[symbol] = LITERAL | DOUBLE_LITERAL | (symbol as u32) << 24;
        } else if symbol > EOB_SYMBOL {
            seconds[symbol] = leaf_entry(Alphabet::LitLen, symbol) | LITERAL_LENGTH;
        }
        symbol += 1;
    }
    seconds
};

/// Entry (without the length of the code) describing `symbol` of `alphabet`.
/// The bits to consume hold the number of extra bits.
const fn leaf_entry(alphabet: Alphabet, symbol: usize) -> u32 {
    match alphabet {
        Alphabet::CodeLen => (symbol as u32) << 16,
        Alphabet::LitLen => {
            if symbol < EOB_SYMBOL {
                LITERAL | (symbol as u32) << 16
            } else if symbol == EOB_SYMBOL {
                END_OF_BLOCK
            } else if symbol < LITLEN_SYMBOL_COUNT {
                let base = LENGTH_BASE[symbol - EOB_SYMBOL - 1] as u32;
                (base - MATCH_LENGTH_MIN as u32) << 24
                    | LENGTH_EXTRA[symbol - EOB_SYMBOL - 1] as u32
            } else {
                INVALID
            }
        }
        Alphabet::Dist => {
            if symbol < DIST_BASE.len() {
                (DIST_BASE[symbol] as u32) << 16 | DIST_EXTRA[symbol] as u32
            } else {
                INVALID
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_data::Rng;

    /// Lengths of a random complete code for `count` of `size` symbols.
    fn random_code(rng: &mut Rng, size: usize, count: usize) -> Vec<u8> {
        let mut leaves = vec![1u8, 1];
        while leaves.len() < count {
            let at = rng.below(leaves.len());
            if u32::from(leaves[at]) < CODE_LENGTH_MAX {
                leaves[at] += 1;
                leaves.push(leaves[at]);
            }
        }
        let mut lengths = vec![0; size];
        for len in leaves {
            let mut symbol = rng.below(size);
            while lengths[symbol] != 0 {
                symbol = (symbol + 1) % size;
            }
            lengths[symbol] = len;
        }
        lengths
    }

    /// The symbol that `peek` begins with and the length of its code, found
    /// bit by bit as RFC 1951 describes the codes.
    fn slow_decode(lengths: &[u8], peek: u64) -> Option<(usize, u32)> {
        let (mut code, mut first) = (0u32, 0u32);
        for len in 1..=CODE_LENGTH_MAX {
            code = code << 1 | (peek >> (len - 1) & 1) as u32;
            let mut of_len = (0..lengths.len()).filter(|&s| u32::from(lengths[s]) == len);
            let count = of_len.clone().count() as u32;
            if code < first + count {
                return of_len.nth((code - first) as usize).map(|s| (s, len));
            }
            first = (first + count) << 1;
        }
        None
    }

    #[test]
    fn entries_hold_the_symbols_that_the_code_gives() {
        let mut rng = Rng::new(0x7AB1E);
        let mut litlen = LitLenTable::new();
        for count in [2, 3, 20, 120, 286, 2, 288] {
            let size = if count == 288 {
                288
            } else {
                LITLEN_SYMBOL_COUNT
            };
            let lengths = random_code(&mut rng, size, count);
            assert!(litlen.build(&lengths, Alphabet::LitLen).is_ok());
            let (mut pairs, mut fused) = (0, 0);
            for peek in 0..1u64 << CODE_LENGTH_MAX {
                let (symbol, len) = slow_decode(&lengths, peek).unwrap_or((usize::MAX, 0));
                let single = leaf_entry(Alphabet::LitLen, symbol) + len * ONE_BIT;
                assert_eq!(litlen.decode_one(peek), single);
                let entry = litlen.decode(peek);
                let second = slow_decode(&lengths, peek >> len).filter(|&(second, more)| {
                    symbol < EOB_SYMBOL
                        && len + more <= LITLEN_TABLE_BITS
                        && second != EOB_SYMBOL
                        && second < LITLEN_SYMBOL_COUNT
                });
                let Some((second, more)) = second else {
                    assert_eq!(entry, single);
                    continue;
                };
                assert_eq!(entry_value(entry) & 0xff, symbol as u32);
                assert_eq!(entry >> 8 & 0xf, len + more);
                if second < EOB_SYMBOL {
                    pairs += 1;
                    assert_eq!(
                        entry & (LITERAL | DOUBLE_LITERAL | LITERAL_LENGTH),
                        LITERAL | DOUBLE_LITERAL
                    );
                    assert_eq!(entry >> 24, second as u32);
                    assert_eq!(entry_len(entry), len + more);
                } else {
                    fused += 1;
                    assert_eq!(
                        entry & (LITERAL | DOUBLE_LITERAL | LITERAL_LENGTH),
                        LITERAL_LENGTH
                    );
                    let length = leaf_entry(Alphabet::LitLen, second);
                    assert_eq!(entry >> 24, length >> 24);
                    assert_eq!(entry_len(entry), len + more + entry_len(length));
                }
            }
            assert!(count < 20 || pairs > 0 && fused > 0);
        }
    }

    #[test]
    fn distance_entries_hold_the_symbols_that_the_code_gives() {
        let mut rng = Rng::new(0xD157);
        let mut dist = DistTable::new();
        for count in [30, 2, 7, 18, 30] {
            let lengths = random_code(&mut rng, 30, count);
            assert!(dist.build(&lengths, Alphabet::Dist).is_ok());
            for peek in 0..1u64 << CODE_LENGTH_MAX {
                let (symbol, len) = slow_decode(&lengths, peek).unwrap_or((usize::MAX, 0));
                let expected = leaf_entry(Alphabet::Dist, symbol) + len * ONE_BIT;
                assert_eq!(dist.decode(peek), expected);
            }
        }
        // One code of one bit, and none.
        let mut lengths = [0; 30];
        lengths[4] = 1;
        assert!(dist.build(&lengths, Alphabet::Dist).is_ok());
        let four = leaf_entry(Alphabet::Dist, 4) + ONE_BIT;
        assert_eq!(
            [dist.decode(0), dist.decode(1), dist.decode(6)],
            [four, INVALID, four]
        );
        assert!(dist.build(&[0; 30], Alphabet::Dist).is_ok());
        assert_eq!(dist.decode(0), INVALID);
    }
}
