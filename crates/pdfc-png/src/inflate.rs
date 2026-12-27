//! zlib decoding (RFC 1950 and 1951) of image data.
//!
//! `pdfc-flate` decodes any stream into a buffer that grows as the data
//! arrives. Image data differs in two ways that this decoder is built
//! around: its size is known from the header before the first byte is
//! decoded, and its rows are reconstructed while they are still in cache.
//! So the output buffer is allocated once, and the caller is shown the
//! decoded bytes every [`PROGRESS_STEP_BYTES`], as soon as no later
//! back-reference can reach them.
//!
//! The format handling follows `pdfc-flate` and reports the same
//! [`InflateError`] for the same defect; `tests::matches_pdfc_flate` holds
//! the two against each other.

use std::sync::OnceLock;

use pdfc_flate::{Adler32, InflateError};

/// Largest back-reference distance.
const WINDOW_BYTES: usize = 32_768;
/// Longest match.
const MATCH_BYTES_MAX: usize = 258;
/// Longest literal/length or distance code.
const CODE_LENGTH_MAX: u32 = 15;
/// Literal/length symbols that may appear in a block (0..=285).
const LITLEN_SYMBOLS: usize = 286;
/// Distance symbols that may appear in a block (0..=29).
const DIST_SYMBOLS: usize = 30;
/// Symbols of the code-length alphabet.
const CODELEN_SYMBOLS: usize = 19;
/// The end-of-block symbol.
const EOB_SYMBOL: usize = 256;

/// Base match length of length symbols 257..=285.
const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
/// Extra bits of length symbols 257..=285.
const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
/// Base distance of distance symbols 0..=29.
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
/// Extra bits of distance symbols 0..=29.
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
/// Order in which code-length code lengths are transmitted.
const CODELEN_ORDER: [usize; CODELEN_SYMBOLS] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// [`DIST_BASE`] padded to a power of two, so that a five-bit symbol indexes
/// it without a range check.
const DIST_BASE_PADDED: [u16; 32] = {
    let mut padded = [0u16; 32];
    let mut symbol = 0;
    while symbol < DIST_SYMBOLS {
        padded[symbol] = DIST_BASE[symbol];
        symbol += 1;
    }
    padded
};

/// Bytes past the end of the output that the copy loops may write.
const SLACK_BYTES: usize = 64;
/// Output decoded between two calls of the progress callback.
const PROGRESS_STEP_BYTES: usize = 64 << 10;
/// Most bytes one input byte can decode to: a 258-byte match in two bits.
const EXPANSION_MAX: usize = 1032;

/// Bits guaranteed to be buffered after a refill.
const REFILL_BITS_MIN: u32 = 56;
/// Bits one match can take: a 15-bit length code with 5 extra bits and a
/// 15-bit distance code with 13 extra bits.
const MATCH_BITS_MAX: u32 = 15 + 5 + 15 + 13;

/// Primary index width of the literal/length table.
const LITLEN_TABLE_BITS: u32 = 11;
/// Primary index width of the distance table.
const DIST_TABLE_BITS: u32 = 8;
/// Primary index width of the code-length table (its codes are at most 7
/// bits long).
const CODELEN_TABLE_BITS: u32 = 7;

/// Bits a [`MATCH_PAIR`] entry can take: the index bits and the extra bits
/// of the longest distance.
const MATCH_PAIR_BITS_MAX: u32 = LITLEN_TABLE_BITS + 13;
/// Least output still allowed for a dynamic block's literal/length table
/// to be combined into pair entries ([`LitLenTable::combine`]): its 2048
/// entries cost about as much to visit as the pairs save on this much
/// output.
const COMBINE_OUTPUT_MIN_BYTES: usize = 8 << 10;
/// Primary literal entries the fast loop takes before a match pair without
/// refilling in between.
const FAST_LITERAL_ENTRIES: u32 = 2;
/// Most bytes one iteration of the fast loop writes before it checks the
/// output position again: two literals each from
/// [`FAST_LITERAL_ENTRIES`] entries, then a longest match.
const FAST_ITERATION_BYTES_MAX: usize = 2 * FAST_LITERAL_ENTRIES as usize + MATCH_BYTES_MAX;

// A refill leaves 64 real bits in the buffer. After one match, or the
// literal entries and a match pair, enough of them are left to look up the
// next literal/length entry.
const _: () = assert!(64 - MATCH_BITS_MAX >= LITLEN_TABLE_BITS);
const _: () = assert!(
    64 - FAST_LITERAL_ENTRIES * LITLEN_TABLE_BITS - MATCH_PAIR_BITS_MAX >= LITLEN_TABLE_BITS
);
// Four consecutive primary literal entries without a match pair also leave at
// least `LITLEN_TABLE_BITS` real bits for the pre-fetched fifth lookup.
const _: () = assert!(64 - 4 * LITLEN_TABLE_BITS >= LITLEN_TABLE_BITS);
const _: () = assert!(REFILL_BITS_MIN >= 4 * LITLEN_TABLE_BITS);
const _: () = assert!(64 - CODE_LENGTH_MAX >= LITLEN_TABLE_BITS);

// Table entries are packed `u32`s:
//
// | bits   | meaning                                                        |
// |--------|----------------------------------------------------------------|
// | 0..6   | input bits to consume: the code plus, for a length or          |
// |        | distance, its extra bits; for a literal pair, both codes; for  |
// |        | a match pair, both codes and both runs of extra bits           |
// | 6      | `MATCH_PAIR`: the entry holds a length and a distance symbol   |
// | 7      | `DOUBLE_LITERAL`: the entry holds two literals                 |
// | 8..12  | code length alone, or subtable index width; for a match pair,  |
// |        | the bits before the distance's extra bits                      |
// | 12     | `INVALID`: code not assigned, or reserved symbol               |
// | 13     | `END_OF_BLOCK`                                                 |
// | 14     | `SUBTABLE`: value is the subtable offset                       |
// | 15     | `LITERAL`: value is the literal byte                           |
// | 16..32 | value: literal (a pair: first in 16..24, second in 24..32),    |
// |        | length or distance base, code-length symbol, subtable offset;  |
// |        | for a match pair, the length in 16..25 and the distance symbol |
// |        | in 25..30                                                      |

const INVALID: u32 = 1 << 12;
const END_OF_BLOCK: u32 = 1 << 13;
const SUBTABLE: u32 = 1 << 14;
const LITERAL: u32 = 1 << 15;
const DOUBLE_LITERAL: u32 = 1 << 7;
const MATCH_PAIR: u32 = 1 << 6;
/// Flags of a literal/length entry that is not a plain length.
const NOT_LENGTH: u32 = LITERAL | SUBTABLE | END_OF_BLOCK | INVALID | MATCH_PAIR;
const ENTRY_LEN_MASK: u32 = 0x3f;

/// Input bits an entry consumes.
#[inline(always)]
const fn entry_len(entry: u32) -> u32 {
    entry & ENTRY_LEN_MASK
}

/// Code length of an entry, or index width of a subtable pointer.
#[inline(always)]
const fn entry_code_len(entry: u32) -> u32 {
    (entry >> 8) & 0xf
}

/// Value field of an entry.
#[inline(always)]
const fn entry_value(entry: u32) -> u32 {
    entry >> 16
}

/// Length of a [`MATCH_PAIR`] entry.
#[inline(always)]
const fn pair_length(entry: u32) -> usize {
    (entry_value(entry) & 0x1ff) as usize
}

/// Distance of a [`MATCH_PAIR`] `entry`, from `saved`, the input bits as
/// they were before the entry was consumed.
#[inline(always)]
const fn pair_distance(entry: u32, saved: u64) -> usize {
    DIST_BASE_PADDED[(entry_value(entry) >> 9) as usize & 31] as usize + extra_bits(entry, saved)
}

/// The extra-bits value of a length or distance `entry`, from `saved`, the
/// input bits as they were before the entry was consumed.
#[inline(always)]
const fn extra_bits(entry: u32, saved: u64) -> usize {
    ((saved & ((1u64 << entry_len(entry)) - 1)) >> entry_code_len(entry)) as usize
}

/// Which alphabet a table decodes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Alphabet {
    LitLen,
    Dist,
    CodeLen,
}

/// A two-level decoding table whose primary level has `N` entries.
struct Table<const N: usize> {
    primary: [u32; N],
    sub: Vec<u32>,
}

type LitLenTable = Table<{ 1 << LITLEN_TABLE_BITS }>;
type DistTable = Table<{ 1 << DIST_TABLE_BITS }>;
type CodeLenTable = Table<{ 1 << CODELEN_TABLE_BITS }>;

impl<const N: usize> Table<N> {
    const BITS: u32 = N.trailing_zeros();

    fn new() -> Self {
        Self {
            primary: [INVALID; N],
            sub: Vec::new(),
        }
    }

    #[inline(always)]
    fn primary(&self, peek: u64) -> u32 {
        self.primary[peek as usize & (N - 1)]
    }

    /// Resolves a subtable pointer `entry` found for `peek`. The returned
    /// entry's lengths include the primary bits.
    #[inline(always)]
    fn subtable_entry(&self, entry: u32, peek: u64) -> u32 {
        let width = entry_code_len(entry);
        let index =
            entry_value(entry) as usize + ((peek >> Self::BITS) & ((1 << width) - 1)) as usize;
        self.sub
            .get(index)
            .map_or(INVALID, |&leaf| leaf + Self::BITS * 0x101)
    }

    #[inline(always)]
    fn decode(&self, peek: u64) -> u32 {
        let entry = self.primary(peek);
        if entry & SUBTABLE == 0 {
            return entry;
        }
        self.subtable_entry(entry, peek)
    }

    /// Rebuilds the table for the canonical code with `lengths`.
    ///
    /// Over-subscribed codes are rejected, and incomplete ones too, except
    /// for a literal/length or distance code with a single one-bit code and
    /// a distance code with no codes at all.
    fn build(&mut self, lengths: &[u8], alphabet: Alphabet) -> Result<(), InflateError> {
        let mut count = [0u16; 16];
        for &len in lengths {
            if u32::from(len) > CODE_LENGTH_MAX {
                return Err(InflateError::InvalidHuffmanTable);
            }
            count[usize::from(len)] += 1;
        }
        count[0] = 0;
        let mut left: i32 = 1;
        for &n in &count[1..] {
            left = (left << 1) - i32::from(n);
            if left < 0 {
                return Err(InflateError::InvalidHuffmanTable);
            }
        }
        if left > 0 {
            let total: u16 = count.iter().sum();
            let allowed = match alphabet {
                Alphabet::CodeLen => false,
                Alphabet::LitLen => total == 1 && count[1] == 1,
                Alphabet::Dist => total == 0 || (total == 1 && count[1] == 1),
            };
            if !allowed {
                return Err(InflateError::InvalidHuffmanTable);
            }
        }

        // The used symbols in canonical order: by length, then by value.
        let mut offsets = [0u16; 17];
        for len in 1..=CODE_LENGTH_MAX as usize {
            offsets[len + 1] = offsets[len] + count[len];
        }
        let total = usize::from(offsets[CODE_LENGTH_MAX as usize + 1]);
        let mut sorted = [0u16; 288];
        for (symbol, &len) in lengths.iter().enumerate() {
            if len != 0 {
                let slot = &mut offsets[usize::from(len)];
                sorted[usize::from(*slot)] = symbol as u16;
                *slot += 1;
            }
        }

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
        Ok(())
    }
}

impl LitLenTable {
    /// Packs two symbols into one primary entry wherever the index bits
    /// hold both of their codes:
    ///
    /// - a literal followed by a literal becomes a [`DOUBLE_LITERAL`];
    /// - a length (with its extra bits) followed by a distance code of
    ///   `dist` becomes a [`MATCH_PAIR`], which leaves only the distance's
    ///   extra bits to read. Streams of short matches, which is what
    ///   filtered photographs compress to, then take one table lookup per
    ///   match instead of two.
    ///
    /// Indices are visited downwards and the entry of a second literal
    /// lies at a smaller index (or at index 0 itself), so it is still a
    /// single one when it is read.
    fn combine(&mut self, dist: &DistTable) {
        let bits = Self::BITS;
        for index in (0..self.primary.len()).rev() {
            let first = self.primary[index];
            let first_len = entry_len(first);
            if first_len >= bits {
                continue;
            }
            if first & (LITERAL | DOUBLE_LITERAL) == LITERAL {
                let second = self.primary[index >> first_len];
                let total_len = first_len + entry_len(second);
                if second & (LITERAL | DOUBLE_LITERAL) == LITERAL && total_len <= bits {
                    let pair = entry_value(first) | entry_value(second) << 8;
                    self.primary[index] =
                        LITERAL | DOUBLE_LITERAL | pair << 16 | first_len << 8 | total_len;
                }
            } else if first & NOT_LENGTH == 0 {
                let second = dist.primary((index >> first_len) as u64);
                let code_len = entry_code_len(second);
                if second & (SUBTABLE | INVALID) != 0 || first_len + code_len > bits {
                    continue;
                }
                let length = entry_value(first) + extra_bits(first, index as u64) as u32;
                let extra = entry_len(second) - code_len;
                // The symbol of a distance from its base and extra bits:
                // each pair of symbols from 2 on shares a count of extra
                // bits, and their bases less one are `2 << extra` and
                // `3 << extra`.
                let base = entry_value(second) - 1;
                let symbol = if extra == 0 {
                    base
                } else {
                    2 * extra + 2 + ((base >> extra) & 1)
                };
                debug_assert_eq!(u32::from(DIST_BASE[symbol as usize]), base + 1);
                self.primary[index] = MATCH_PAIR
                    | (symbol << 9 | length) << 16
                    | (first_len + code_len) << 8
                    | (first_len + entry_len(second));
            }
        }
    }
}

/// Width of the subtable for the codes that start at length `len`: the
/// smallest whose subtree the remaining codes fill.
fn subtable_bits(remaining: &[u16; 16], len: u32, primary_bits: u32) -> u32 {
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
const fn reverse(code: u32, len: u32) -> u32 {
    code.reverse_bits() >> (32 - len)
}

/// Entry (without its length fields) of `symbol`, and its extra bits.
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

/// The tables of the fixed codes, built once per process.
fn fixed_tables() -> &'static (LitLenTable, DistTable) {
    static FIXED: OnceLock<(LitLenTable, DistTable)> = OnceLock::new();
    FIXED.get_or_init(|| {
        let mut lengths = [8u8; 288];
        lengths[144..256].fill(9);
        lengths[256..280].fill(7);
        let mut litlen = LitLenTable::new();
        let mut dist = DistTable::new();
        // The fixed code lengths are complete, valid codes.
        let built = litlen
            .build(&lengths, Alphabet::LitLen)
            .and_then(|()| dist.build(&[5; 32], Alphabet::Dist));
        assert!(built.is_ok());
        litlen.combine(&dist);
        (litlen, dist)
    })
}

/// LSB-first bit cursor. Reading past the end of the input yields zero
/// bits, and every such "phantom" byte is counted so that
/// [`BitReader::check`] can report the overrun.
struct BitReader<'a> {
    input: &'a [u8],
    /// Index of the next input byte not yet in `buf`.
    pos: usize,
    /// Pending bits, least significant first.
    buf: u64,
    /// Valid bits in `buf` (at most 63).
    count: u32,
    /// Zero bytes loaded after the input ran out.
    phantom: u32,
}

impl<'a> BitReader<'a> {
    const fn new(input: &'a [u8]) -> Self {
        Self {
            input,
            pos: 0,
            buf: 0,
            count: 0,
            phantom: 0,
        }
    }

    /// Tops the buffer up to at least 56 bits, with zero bytes once the
    /// input is exhausted.
    #[inline]
    fn refill(&mut self) {
        if self.input.len() - self.pos >= 8 {
            let mut word = [0u8; 8];
            word.copy_from_slice(&self.input[self.pos..self.pos + 8]);
            self.buf |= u64::from_le_bytes(word) << self.count;
            self.pos += ((63 - self.count) >> 3) as usize;
            self.count |= REFILL_BITS_MIN;
            return;
        }
        // At most seven iterations: each adds a byte.
        while self.count < REFILL_BITS_MIN {
            let byte = if let Some(&byte) = self.input.get(self.pos) {
                self.pos += 1;
                byte
            } else {
                self.phantom += 1;
                0
            };
            self.buf |= u64::from(byte) << self.count;
            self.count += 8;
        }
    }

    #[inline]
    fn consume(&mut self, n: u32) {
        debug_assert!(n <= self.count);
        self.buf >>= n;
        self.count -= n;
    }

    /// Removes and returns the next `n` buffered bits (`n <= 32`).
    #[inline]
    fn take_buffered(&mut self, n: u32) -> u32 {
        let value = (self.buf & ((1u64 << n) - 1)) as u32;
        self.consume(n);
        value
    }

    /// Removes and returns the next `n` bits, refilling first if needed.
    #[inline]
    fn take(&mut self, n: u32) -> u32 {
        if self.count < n {
            self.refill();
        }
        self.take_buffered(n)
    }

    /// Whether fewer than `n` real bits are buffered while the input is
    /// exhausted: a code of up to `n` bits read now could be cut short.
    const fn exhausted_within(&self, n: u32) -> bool {
        self.phantom > 0 && self.count < self.phantom * 8 + n
    }

    /// Fails if any bit past the end of the input has been consumed.
    const fn check(&self) -> Result<(), InflateError> {
        if self.count < self.phantom * 8 {
            Err(InflateError::UnexpectedEof)
        } else {
            Ok(())
        }
    }

    /// Skips to the next byte boundary, empties the buffer and returns the
    /// index of the first unconsumed input byte.
    fn align_to_byte(&mut self) -> Result<usize, InflateError> {
        self.check()?;
        let real_bytes = (self.count / 8).saturating_sub(self.phantom) as usize;
        let position = self.pos - real_bytes;
        self.seek(position);
        Ok(position)
    }

    /// Restarts reading at byte `position`.
    fn seek(&mut self, position: usize) {
        self.pos = position.min(self.input.len());
        self.buf = 0;
        self.count = 0;
        self.phantom = 0;
    }
}

#[cfg(test)]
thread_local! {
    /// Set by tests to run the portable build of the fast loop.
    static PORTABLE_ONLY: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

/// Whether a test asked for the portable build of the fast loop.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn portable_only() -> bool {
    #[cfg(test)]
    return PORTABLE_ONLY.get();
    #[cfg(not(test))]
    false
}

/// An unassigned code read where the input may have been cut short is
/// truncation, not corruption.
fn invalid_or_eof(bits: &BitReader<'_>, error: InflateError) -> InflateError {
    if bits.exhausted_within(CODE_LENGTH_MAX) {
        InflateError::UnexpectedEof
    } else {
        error
    }
}

/// Reads eight bytes at `at`.
#[inline(always)]
fn load8(buf: &[u8], at: usize) -> [u8; 8] {
    let mut word = [0u8; 8];
    word.copy_from_slice(&buf[at..at + 8]);
    word
}

/// Writes `len` bytes at `pos` copied from `dist` bytes back and returns
/// the new end. Requires `1 <= dist <= pos` and
/// `pos + len + SLACK_BYTES <= buf.len()`: the moves are 16 or 64 bytes
/// wide and may write up to 63 bytes past the end of the match, and never
/// further. Also requires `buf[pos + SLACK_BYTES..]` to be all zeros.
///
/// `WIDE` moves a whole round of a far match before it looks at the
/// length, where the other form moves 16 bytes and then branches on it.
/// Where matches are long the branch is taken unpredictably and costs more
/// than the three moves; where they are short the moves are the waste.
#[inline(always)]
fn copy_match<const WIDE: bool>(buf: &mut [u8], pos: usize, dist: usize, len: usize) -> usize {
    debug_assert!(dist >= 1 && dist <= pos);
    debug_assert!((3..=MATCH_BYTES_MAX).contains(&len));
    let end = pos + len;
    if dist >= 16 {
        // Every 16-byte read ends at or before its own write position, so
        // it only sees finished output.
        let src = pos - dist;
        if WIDE {
            copy_far_round(buf, src, pos, 0);
            if len > FAR_ROUND_BYTES {
                copy_far_rest(buf, src, pos, FAR_ROUND_BYTES, end);
            }
        } else {
            buf.copy_within(src..src + 16, pos);
            if len > 16 {
                copy_far_rest(buf, src, pos, 16, end);
            }
        }
    } else if dist == 1 {
        let byte = buf[pos - 1];
        if byte == 0 {
            // A run of zeros. The output is unwritten, so still zero, from
            // `SLACK_BYTES` past the write position on (see `Decoder::buf`):
            // only the bytes before that need storing, however long the
            // run is.
            buf[pos..pos + SLACK_BYTES].fill(0);
        } else {
            let run = [byte; 16];
            buf[pos..pos + 16].copy_from_slice(&run);
            if len > 16 {
                fill_rest(buf, pos, end, run);
            }
        }
    } else {
        copy_near(buf, pos, dist, end);
    }
    end
}

/// Bytes that one round of a far copy moves.
const FAR_ROUND_BYTES: usize = 64;
const _: () = assert!(FAR_ROUND_BYTES <= SLACK_BYTES);

/// Moves [`FAR_ROUND_BYTES`] bytes of a match with distance at least 16,
/// those at `offset` from its start, 16 at a time.
#[inline(always)]
fn copy_far_round(buf: &mut [u8], src: usize, pos: usize, offset: usize) {
    // One range check covers the four moves.
    let window = &mut buf[src + offset..pos + offset + FAR_ROUND_BYTES];
    let dist = pos - src;
    for k in 0..FAR_ROUND_BYTES / 16 {
        window.copy_within(16 * k..16 * k + 16, dist + 16 * k);
    }
}

/// The rest of a match with distance at least 16, from `offset` on.
#[inline(always)]
fn copy_far_rest(buf: &mut [u8], src: usize, pos: usize, mut offset: usize, end: usize) {
    // Bounded by the longest match: at most four rounds.
    loop {
        copy_far_round(buf, src, pos, offset);
        offset += FAR_ROUND_BYTES;
        if pos + offset >= end {
            break;
        }
    }
}

/// The rest of a run of one byte, past its first 16 bytes.
#[inline(always)]
fn fill_rest(buf: &mut [u8], pos: usize, end: usize, run: [u8; 16]) {
    let mut at = pos + 16;
    // Bounded by the longest match.
    loop {
        let window = &mut buf[at..at + 64];
        for k in 0..4 {
            window[16 * k..16 * k + 16].copy_from_slice(&run);
        }
        at += 64;
        if at >= end {
            break;
        }
    }
}

/// A match with a distance of 2 to 15.
#[inline]
fn copy_near(buf: &mut [u8], pos: usize, dist: usize, end: usize) {
    debug_assert!((2..16).contains(&dist));
    let src = pos - dist;
    if dist >= 8 {
        let (mut from, mut to) = (src, pos);
        // Bounded by the longest match.
        loop {
            let word = load8(buf, from);
            buf[to..to + 8].copy_from_slice(&word);
            from += 8;
            to += 8;
            if to >= end {
                break;
            }
        }
        return;
    }
    // The first eight bytes one at a time; from then on the output repeats
    // with period `dist`, so the same word recurs every `step` bytes.
    for i in 0..8 {
        buf[pos + i] = buf[src + i];
    }
    let word = load8(buf, pos);
    let step = 8 - 8 % dist;
    let mut at = pos + step;
    while at < end {
        buf[at..at + 8].copy_from_slice(&word);
        at += step;
    }
}

/// Index, among the length symbols, of the first whose matches are longer
/// than 16 bytes, the first move of a far copy.
const LONG_LENGTH_SYMBOL: usize = 11;
const _: () = assert!(LENGTH_BASE[LONG_LENGTH_SYMBOL] == 17);
/// Short matches that one long match is worth when a block's way of
/// copying is chosen. A long match copied the short way costs a branch
/// that is often mispredicted, about 14 cycles; a short match copied the
/// wide way costs three spare moves, about one cycle.
const LONG_MATCH_WEIGHT: u32 = 4;

/// Whether a block with these code lengths of the length symbols has
/// enough long matches for [`copy_match`]'s wide form to pay. A code of
/// `n` bits stands for a symbol that makes up about `1 / 2^n` of the
/// block's symbols.
fn long_matches_are_common(length_code_lengths: &[u8]) -> bool {
    let share = |lengths: &[u8]| -> u32 {
        lengths
            .iter()
            .filter(|&&len| len != 0)
            .map(|&len| 1 << (CODE_LENGTH_MAX - u32::from(len).min(CODE_LENGTH_MAX)))
            .sum()
    };
    let split = LONG_LENGTH_SYMBOL.min(length_code_lengths.len());
    let (short, long) = length_code_lengths.split_at(split);
    share(long) * LONG_MATCH_WEIGHT >= share(short).max(1)
}

/// Outcome of a run of the fast loop.
enum Fast {
    EndOfBlock,
    /// Too little input or output room, or time to report progress.
    Slow,
}

/// What the caller is shown as the output settles: everything more than a
/// window behind the write position, which decoding never reads again. It
/// may change those bytes; each call's slice extends the previous one.
pub(crate) type Progress<'p> = &'p mut dyn FnMut(&mut [u8]);

struct Decoder<'a, 'p> {
    bits: BitReader<'a>,
    /// Output; `buf.len()` is at most `limit + SLACK_BYTES`.
    ///
    /// It starts as zeros, grows by zeros, and no write reaches
    /// `SLACK_BYTES` or more past the position that follows it: a literal
    /// is stored with one spare byte, a match with at most 63, a stored
    /// block exactly. So `buf[pos + SLACK_BYTES..]` is all zeros whenever a
    /// symbol is about to be decoded, which lets a run of zeros skip the
    /// bytes beyond that. Screenshots are mostly such runs.
    buf: Vec<u8>,
    /// Bytes decoded.
    pos: usize,
    /// Most bytes the stream may decode to.
    limit: usize,
    /// Position at which progress is next reported.
    report_at: usize,
    progress: Progress<'p>,
    /// Running checksum of `buf[..checked]`, if it is verified.
    adler: Option<Adler32>,
    checked: usize,
}

impl Decoder<'_, '_> {
    /// Index below which the fast loop may start an iteration: the most
    /// that one iteration writes, plus slack, fits after it, within the
    /// limit.
    fn fast_end(&self) -> usize {
        let by_room = self
            .buf
            .len()
            .saturating_sub(FAST_ITERATION_BYTES_MAX + SLACK_BYTES);
        let by_limit = self.limit.saturating_sub(FAST_ITERATION_BYTES_MAX);
        by_room.min(by_limit)
    }

    /// Makes room for at least `needed` bytes in all (slack included). The
    /// first allocation covers any valid stream, so this is a safety net.
    #[cold]
    fn grow(&mut self, needed: usize) {
        let cap = self.limit.saturating_add(SLACK_BYTES);
        let target = needed.max(self.buf.len().saturating_mul(2).min(cap));
        if target > self.buf.len() {
            self.buf.resize(target, 0);
        }
    }

    /// Guarantees room for `n` more bytes plus slack, within the limit.
    #[inline]
    fn reserve(&mut self, n: usize) -> Result<(), InflateError> {
        match self.pos.checked_add(n) {
            Some(end) if end <= self.limit => {
                if end + SLACK_BYTES > self.buf.len() {
                    self.grow(end + SLACK_BYTES);
                }
                Ok(())
            }
            _ => Err(InflateError::OutputLimitExceeded),
        }
    }

    /// Brings the checksum up to date and shows the caller the settled
    /// output, once enough has been decoded since the last time.
    fn checkpoint(&mut self) {
        if self.pos < self.report_at {
            return;
        }
        self.report_at = self.pos + PROGRESS_STEP_BYTES;
        self.update_checksum();
        let settled = self.pos.saturating_sub(WINDOW_BYTES);
        (self.progress)(&mut self.buf[..settled]);
    }

    fn update_checksum(&mut self) {
        if let Some(adler) = &mut self.adler {
            adler.update(&self.buf[self.checked..self.pos]);
            self.checked = self.pos;
        }
    }

    /// Decodes blocks up to the final one and returns the number of input
    /// bytes the stream occupied.
    ///
    /// Every block that does not fail consumes at least its three header
    /// bits of real input, so the loop ends within `8 n / 3 + 1` rounds.
    fn blocks(&mut self) -> Result<usize, InflateError> {
        let mut litlen = LitLenTable::new();
        let mut dist = DistTable::new();
        let block_count_max = self.bits.input.len().saturating_mul(8) / 3 + 1;
        for _ in 0..block_count_max {
            self.bits.refill();
            let header = self.bits.take_buffered(3);
            self.bits.check()?;
            match header >> 1 {
                0 => self.stored()?,
                1 => {
                    let (fixed_litlen, fixed_dist) = fixed_tables();
                    self.huffman::<false>(fixed_litlen, fixed_dist)?;
                }
                2 => {
                    if self.dynamic_tables(&mut litlen, &mut dist)? {
                        self.huffman::<true>(&litlen, &dist)?;
                    } else {
                        self.huffman::<false>(&litlen, &dist)?;
                    }
                }
                _ => return Err(InflateError::InvalidBlockType),
            }
            if header & 1 != 0 {
                return self.bits.align_to_byte();
            }
        }
        Err(InflateError::UnexpectedEof)
    }

    /// Copies a stored block. On truncated input the bytes that are present
    /// are still appended before the error.
    fn stored(&mut self) -> Result<(), InflateError> {
        let start = self.bits.align_to_byte()?;
        let input = self.bits.input;
        let Some(header) = input.get(start..start.saturating_add(4)) else {
            return Err(InflateError::UnexpectedEof);
        };
        let len = u16::from_le_bytes([header[0], header[1]]);
        let nlen = u16::from_le_bytes([header[2], header[3]]);
        if len != !nlen {
            return Err(InflateError::InvalidStoredLength);
        }
        let data_start = start + 4;
        let len = usize::from(len);
        let available = &input[data_start..];
        let present = &available[..len.min(available.len())];
        self.reserve(present.len())?;
        self.buf[self.pos..self.pos + present.len()].copy_from_slice(present);
        self.pos += present.len();
        if present.len() < len {
            return Err(InflateError::UnexpectedEof);
        }
        self.bits.seek(data_start + len);
        self.checkpoint();
        Ok(())
    }

    /// Reads a dynamic block's code descriptions and builds its tables.
    /// Returns whether long matches are common in the block.
    fn dynamic_tables(
        &mut self,
        litlen: &mut LitLenTable,
        dist: &mut DistTable,
    ) -> Result<bool, InflateError> {
        let bits = &mut self.bits;
        bits.refill();
        let hlit = bits.take_buffered(5) as usize + 257;
        let hdist = bits.take_buffered(5) as usize + 1;
        let hclen = bits.take_buffered(4) as usize + 4;
        if hlit > LITLEN_SYMBOLS || hdist > DIST_SYMBOLS {
            return Err(InflateError::InvalidHuffmanTable);
        }
        let mut codelen_lengths = [0u8; CODELEN_SYMBOLS];
        for &symbol in &CODELEN_ORDER[..hclen] {
            codelen_lengths[symbol] = bits.take(3) as u8;
        }
        bits.check()?;
        let mut codelen = CodeLenTable::new();
        codelen.build(&codelen_lengths, Alphabet::CodeLen)?;

        let total = hlit + hdist;
        let mut lengths = [0u8; LITLEN_SYMBOLS + DIST_SYMBOLS];
        let mut filled = 0;
        // Every round fills at least one length or fails: at most 316.
        while filled < total {
            bits.refill();
            let entry = codelen.primary(bits.buf);
            if entry & INVALID != 0 {
                return Err(invalid_or_eof(bits, InflateError::InvalidHuffmanTable));
            }
            bits.consume(entry_len(entry));
            let symbol = entry_value(entry);
            let (value, repeat) = match symbol {
                0..=15 => (symbol as u8, 1),
                16 => {
                    let Some(&previous) = filled.checked_sub(1).and_then(|i| lengths.get(i)) else {
                        return Err(InflateError::InvalidHuffmanTable);
                    };
                    (previous, 3 + bits.take_buffered(2) as usize)
                }
                17 => (0, 3 + bits.take_buffered(3) as usize),
                _ => (0, 11 + bits.take_buffered(7) as usize),
            };
            bits.check()?;
            let end = filled + repeat;
            if end > total {
                return Err(InflateError::InvalidHuffmanTable);
            }
            lengths[filled..end].fill(value);
            filled = end;
        }
        if lengths[EOB_SYMBOL] == 0 {
            return Err(InflateError::InvalidHuffmanTable);
        }
        litlen.build(&lengths[..hlit], Alphabet::LitLen)?;
        dist.build(&lengths[hlit..total], Alphabet::Dist)?;
        // Packing pairs visits every primary entry, which costs more than
        // it saves when little output can follow.
        if self.limit.saturating_sub(self.pos) >= COMBINE_OUTPUT_MIN_BYTES {
            litlen.combine(dist);
        }
        Ok(long_matches_are_common(&lengths[EOB_SYMBOL + 1..hlit]))
    }

    /// Decodes the symbols of one Huffman-coded block.
    ///
    /// Every round that does not return writes at least one byte in
    /// `slow_symbol`, and the output cannot pass its limit, so the loop
    /// runs at most `limit + 1` times.
    fn huffman<const WIDE: bool>(
        &mut self,
        litlen: &LitLenTable,
        dist: &DistTable,
    ) -> Result<(), InflateError> {
        loop {
            self.checkpoint();
            if let Fast::EndOfBlock = self.fast_loop::<WIDE>(litlen, dist)? {
                return Ok(());
            }
            if self.slow_symbol(litlen, dist)? {
                return Ok(());
            }
        }
    }

    /// Decodes symbols while at least eight input bytes remain and the
    /// output has room for the most that one iteration writes plus slack,
    /// so that no symbol needs an end-of-input or end-of-output check.
    ///
    /// Each iteration starts with a refill, whose load fills all 64 bits of
    /// the buffer with real input (the count claims whole bytes only, 56 to
    /// 63). An iteration takes at most 48 bits, a match, or 46, two primary
    /// literal entries and a match pair, so at least 16 real bits remain:
    /// enough to look up the next literal/length entry right away. The loop
    /// carries that entry into the next iteration, so the chain of
    /// dependent work per symbol is table lookups and shifts, with no
    /// refill and no copy on it.
    ///
    /// On x86-64 processors with BMI2 the loop runs in a build that uses
    /// its shifts and bit extraction: plain x86-64 shifts by a variable
    /// count take the count in one register and update the flags, which
    /// costs extra operations on every step of the chain.
    #[inline(always)]
    fn fast_loop<const WIDE: bool>(
        &mut self,
        litlen: &LitLenTable,
        dist: &DistTable,
    ) -> Result<Fast, InflateError> {
        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("bmi2") && !portable_only() {
            #[allow(unsafe_code)]
            // SAFETY: `fast_loop_bmi2` only requires `bmi2`, checked just
            // above.
            return unsafe { self.fast_loop_bmi2::<WIDE>(litlen, dist) };
        }
        self.fast_loop_body::<WIDE>(litlen, dist)
    }

    /// [`Decoder::fast_loop_body`] compiled with BMI2.
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "bmi2")]
    fn fast_loop_bmi2<const WIDE: bool>(
        &mut self,
        litlen: &LitLenTable,
        dist: &DistTable,
    ) -> Result<Fast, InflateError> {
        self.fast_loop_body::<WIDE>(litlen, dist)
    }

    /// Body of [`Decoder::fast_loop`], force-inlined into each build.
    #[inline(always)]
    fn fast_loop_body<const WIDE: bool>(
        &mut self,
        litlen: &LitLenTable,
        dist: &DistTable,
    ) -> Result<Fast, InflateError> {
        let input = self.bits.input;
        let out_end = self.fast_end().min(self.report_at);
        if input.len() - self.bits.pos < 8 || self.pos >= out_end {
            return Ok(Fast::Slow);
        }
        let in_last = input.len() - 8;
        let (mut in_pos, mut bitbuf, mut bitcount) =
            (self.bits.pos, self.bits.buf, self.bits.count);
        let mut pos = self.pos;
        let buf = &mut self.buf[..];
        macro_rules! refill {
            () => {
                let mut word = [0u8; 8];
                word.copy_from_slice(&input[in_pos..in_pos + 8]);
                bitbuf |= u64::from_le_bytes(word) << bitcount;
                in_pos += ((63 - bitcount) >> 3) as usize;
                bitcount |= REFILL_BITS_MIN;
            };
        }
        macro_rules! consume {
            ($n:expr) => {
                let n = $n;
                bitbuf >>= n;
                bitcount -= n;
            };
        }
        refill!();
        let mut entry = litlen.primary(bitbuf);
        // Every iteration writes at least one byte below `out_end` or
        // leaves the loop.
        let status = 'symbols: loop {
            if in_pos > in_last || pos >= out_end {
                break Ok(Fast::Slow);
            }
            refill!();
            // Both bytes of a literal entry are stored (the second lands
            // in the slack when there is one literal) and the position
            // advances by the count.
            macro_rules! literal {
                () => {
                    let value = entry_value(entry) as u16;
                    buf[pos..pos + 2].copy_from_slice(&value.to_le_bytes());
                    pos += 1 + ((entry & DOUBLE_LITERAL) >> 7) as usize;
                    consume!(entry_len(entry));
                    entry = litlen.primary(bitbuf);
                };
            }
            macro_rules! match_pair {
                () => {
                    let length = pair_length(entry);
                    let distance = pair_distance(entry, bitbuf);
                    consume!(entry_len(entry));
                    entry = litlen.primary(bitbuf);
                    if distance > pos {
                        break 'symbols Err(InflateError::DistanceTooFar);
                    }
                    pos = copy_match::<WIDE>(buf, pos, distance, length);
                };
            }
            if entry & MATCH_PAIR != 0 {
                match_pair!();
                continue;
            }
            if entry & LITERAL != 0 {
                literal!();
                if entry & LITERAL != 0 {
                    literal!();
                    if entry & LITERAL != 0 {
                        literal!();
                        if entry & LITERAL != 0 {
                            literal!();
                        }
                        continue;
                    }
                }
                if entry & MATCH_PAIR != 0 {
                    match_pair!();
                }
                continue;
            }
            if entry & SUBTABLE != 0 {
                entry = litlen.subtable_entry(entry, bitbuf);
                if entry & LITERAL != 0 {
                    buf[pos] = entry_value(entry) as u8;
                    pos += 1;
                    consume!(entry_len(entry));
                    entry = litlen.primary(bitbuf);
                    continue;
                }
            }
            if entry & (END_OF_BLOCK | INVALID) != 0 {
                if entry & INVALID != 0 {
                    break Err(InflateError::InvalidSymbol);
                }
                consume!(entry_len(entry));
                break Ok(Fast::EndOfBlock);
            }
            let saved = bitbuf;
            consume!(entry_len(entry));
            let length = entry_value(entry) as usize + extra_bits(entry, saved);

            let dist_entry = dist.decode(bitbuf);
            if dist_entry & INVALID != 0 {
                break Err(InflateError::InvalidSymbol);
            }
            let saved = bitbuf;
            consume!(entry_len(dist_entry));
            let distance = entry_value(dist_entry) as usize + extra_bits(dist_entry, saved);
            if distance > pos {
                break Err(InflateError::DistanceTooFar);
            }
            entry = litlen.primary(bitbuf);
            pos = copy_match::<WIDE>(buf, pos, distance, length);
        };
        self.bits.pos = in_pos;
        self.bits.buf = bitbuf;
        self.bits.count = bitcount;
        self.pos = pos;
        status
    }

    /// Decodes one symbol with every check. Returns `true` at end-of-block.
    fn slow_symbol(
        &mut self,
        litlen: &LitLenTable,
        dist: &DistTable,
    ) -> Result<bool, InflateError> {
        self.bits.refill();
        let saved = self.bits.buf;
        let entry = litlen.decode(saved);
        if entry & INVALID != 0 {
            return Err(invalid_or_eof(&self.bits, InflateError::InvalidSymbol));
        }
        if entry & LITERAL != 0 {
            // Near the end of the input the second literal of a pair may
            // come from zero padding; take it only when its bits are real.
            let double = entry & DOUBLE_LITERAL != 0;
            let pair = double && !self.bits.exhausted_within(entry_len(entry));
            if double && !pair {
                self.bits.consume(entry_code_len(entry));
            } else {
                self.bits.consume(entry_len(entry));
            }
            self.bits.check()?;
            self.reserve(1 + usize::from(pair))?;
            self.buf[self.pos] = entry_value(entry) as u8;
            self.pos += 1;
            if pair {
                self.buf[self.pos] = (entry_value(entry) >> 8) as u8;
                self.pos += 1;
            }
            return Ok(false);
        }
        self.bits.consume(entry_len(entry));
        if entry & END_OF_BLOCK != 0 {
            self.bits.check()?;
            return Ok(true);
        }
        let (length, distance) = if entry & MATCH_PAIR != 0 {
            (pair_length(entry), pair_distance(entry, saved))
        } else {
            let length = entry_value(entry) as usize + extra_bits(entry, saved);
            let entry = dist.decode(self.bits.buf);
            if entry & INVALID != 0 {
                return Err(invalid_or_eof(&self.bits, InflateError::InvalidSymbol));
            }
            let saved = self.bits.buf;
            self.bits.consume(entry_len(entry));
            (
                length,
                entry_value(entry) as usize + extra_bits(entry, saved),
            )
        };
        self.bits.check()?;
        if distance > self.pos {
            return Err(InflateError::DistanceTooFar);
        }
        self.reserve(length)?;
        self.pos = copy_match::<false>(&mut self.buf, self.pos, distance, length);
        Ok(false)
    }
}

/// Decompresses the zlib stream `input`, which may decode to at most
/// `limit` bytes; more is [`InflateError::OutputLimitExceeded`].
///
/// `progress` is called about every [`PROGRESS_STEP_BYTES`] of output with
/// the bytes decoded so far, less the last 32 KiB, which later
/// back-references may still read. It may change them, and the returned
/// data holds its changes. Bytes after the last call's slice are seen only
/// in the returned data. With `verify_checksum`, the Adler-32 trailer is
/// required and checked against the data as decoded, before any change.
/// Bytes after the stream are ignored.
///
/// The output is allocated once, for `limit` bytes or the most that
/// `input` can decode to, whichever is less.
pub(crate) fn zlib_decompress(
    input: &[u8],
    limit: usize,
    verify_checksum: bool,
    progress: Progress<'_>,
) -> Result<Vec<u8>, InflateError> {
    let (Some(&cmf), Some(&flg)) = (input.first(), input.get(1)) else {
        return Err(InflateError::UnexpectedEof);
    };
    if cmf & 0x0f != 8 || cmf >> 4 > 7 || (u16::from(cmf) << 8 | u16::from(flg)) % 31 != 0 {
        return Err(InflateError::InvalidHeader);
    }
    if flg & 0x20 != 0 {
        return Err(InflateError::PresetDictionary);
    }
    let body = &input[2..];
    let bound = body.len().saturating_mul(EXPANSION_MAX).min(limit);
    let mut decoder = Decoder {
        bits: BitReader::new(body),
        buf: vec![0; bound.saturating_add(SLACK_BYTES)],
        pos: 0,
        limit,
        report_at: PROGRESS_STEP_BYTES,
        progress,
        adler: verify_checksum.then(Adler32::new),
        checked: 0,
    };
    let end = decoder.blocks()?;
    decoder.update_checksum();
    if let Some(adler) = decoder.adler {
        let Some(trailer) = body.get(end..end + 4) else {
            return Err(InflateError::UnexpectedEof);
        };
        let expected = u32::from_be_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
        if adler.finalize() != expected {
            return Err(InflateError::ChecksumMismatch);
        }
    }
    let mut data = decoder.buf;
    data.truncate(decoder.pos);
    Ok(data)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use pdfc_flate::InflateOptions;

    use super::*;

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
    }

    /// Inputs that exercise literals, short and long matches at every
    /// distance class, runs, and long Huffman codes.
    fn inputs(rng: &mut Rng, len: usize) -> Vec<Vec<u8>> {
        let random: Vec<u8> = (0..len).map(|_| (rng.next() >> 24) as u8).collect();
        let runs: Vec<u8> = {
            let mut out = Vec::new();
            while out.len() < len {
                let byte = rng.next() as u8;
                let run = 1 + rng.below(700);
                out.extend(std::iter::repeat_n(byte, run));
            }
            out.truncate(len);
            out
        };
        let periodic: Vec<u8> = {
            let mut out = Vec::new();
            while out.len() < len {
                let period = 1 + rng.below(40);
                let unit: Vec<u8> = (0..period).map(|_| rng.next() as u8).collect();
                for _ in 0..=rng.below(60) {
                    out.extend_from_slice(&unit);
                }
            }
            out.truncate(len);
            out
        };
        // Geometric symbol frequencies, for codes up to the longest length.
        let skewed: Vec<u8> = (0..len)
            .map(|_| (rng.next().trailing_zeros() * 7 + rng.below(3) as u32) as u8)
            .collect();
        let noisy_copy: Vec<u8> = {
            let mut out = random[..len.min(300)].to_vec();
            while out.len() < len {
                let back = 1 + rng.below(out.len().min(33_000));
                let run = 3 + rng.below(9);
                for _ in 0..run {
                    out.push(out[out.len() - back]);
                }
                if rng.below(4) == 0 {
                    out.push(rng.next() as u8);
                }
            }
            out.truncate(len);
            out
        };
        // Mostly runs of zeros of every length, as a filtered screenshot
        // is, with other bytes, short copies and runs of other bytes
        // between them.
        let sparse: Vec<u8> = {
            let mut out = Vec::new();
            while out.len() < len {
                match rng.below(8) {
                    0 => out.push(rng.next() as u8),
                    1 if !out.is_empty() => {
                        let back = 1 + rng.below(out.len().min(9_000));
                        for _ in 0..3 + rng.below(300) {
                            out.push(out[out.len() - back]);
                        }
                    }
                    2 => {
                        let byte = 1 + rng.below(255) as u8;
                        out.extend(std::iter::repeat_n(byte, 1 + rng.below(300)));
                    }
                    _ => out.extend(std::iter::repeat_n(0, 1 + rng.below(900))),
                }
            }
            out.truncate(len);
            out
        };
        vec![random, runs, periodic, skewed, noisy_copy, sparse]
    }

    fn ours(stream: &[u8], limit: usize, verify: bool) -> Result<Vec<u8>, InflateError> {
        zlib_decompress(stream, limit, verify, &mut |_| {})
    }

    fn theirs(stream: &[u8], limit: usize, verify: bool) -> Result<Vec<u8>, InflateError> {
        let options = InflateOptions {
            max_output: limit,
            verify_checksum: verify,
            allow_truncated: false,
        };
        pdfc_flate::zlib_decompress_with(stream, &options)
    }

    #[test]
    fn matches_pdfc_flate() {
        check_against_pdfc_flate();
    }

    /// [`matches_pdfc_flate`] with the portable build of the fast loop,
    /// where the processor would otherwise get a BMI2 build.
    #[test]
    fn portable_fast_loop_matches_pdfc_flate() {
        PORTABLE_ONLY.set(true);
        check_against_pdfc_flate();
        PORTABLE_ONLY.set(false);
    }

    fn check_against_pdfc_flate() {
        let mut rng = Rng(0x00C0_FFEE);
        for len in [0usize, 1, 2, 19, 300, 4_000, 70_000, 200_001] {
            for data in inputs(&mut rng, len) {
                for level in [0u8, 1, 3, 6, 9] {
                    let stream = pdfc_flate::zlib_compress(&data, level);
                    for verify in [false, true] {
                        assert_eq!(ours(&stream, len, verify).as_deref(), Ok(&data[..]));
                        assert_eq!(ours(&stream, len + 1000, verify).as_deref(), Ok(&data[..]));
                    }
                    // Limits around the size.
                    for limit in [0, len / 2, len.saturating_sub(1)] {
                        if limit < len {
                            assert_eq!(
                                ours(&stream, limit, false),
                                Err(InflateError::OutputLimitExceeded)
                            );
                        }
                    }
                    // Damage: the same outcome as the general decoder.
                    for _ in 0..12 {
                        let mut bad = stream.clone();
                        match rng.below(3) {
                            0 => bad.truncate(rng.below(bad.len() + 1)),
                            1 => {
                                let at = rng.below(bad.len());
                                bad[at] ^= 1 << rng.below(8);
                            }
                            _ => {
                                let at = rng.below(bad.len());
                                bad[at] = rng.next() as u8;
                            }
                        }
                        for verify in [false, true] {
                            for limit in [len, len * 2 + 500] {
                                assert_eq!(
                                    ours(&bad, limit, verify),
                                    theirs(&bad, limit, verify),
                                    "len {len} level {level} limit {limit}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    /// Code lengths of a random complete code over `used` of `symbols`
    /// symbols, `required` among them.
    fn random_code(rng: &mut Rng, symbols: usize, used: usize, required: usize) -> Vec<u8> {
        // Split a random leaf until there are enough.
        let mut depths = vec![0u8];
        while depths.len() < used {
            let at = rng.below(depths.len());
            if u32::from(depths[at]) < CODE_LENGTH_MAX {
                depths[at] += 1;
                depths.push(depths[at]);
            }
        }
        let mut order: Vec<usize> = (0..symbols).collect();
        for i in (1..symbols).rev() {
            order.swap(i, rng.below(i + 1));
        }
        let at = order.iter().position(|&s| s == required).expect("present");
        order.swap(0, at);
        let mut lengths = vec![0u8; symbols];
        for (&symbol, &depth) in order.iter().zip(&depths) {
            lengths[symbol] = depth;
        }
        lengths
    }

    #[test]
    fn combined_entries_decode_like_two_lookups() {
        let mut rng = Rng(0x5EED);
        let (mut doubles, mut pairs) = (0, 0);
        for trial in 0..60 {
            let used = [2, 9, 40, 286][trial % 4].max(2 + rng.below(285));
            let litlen_lengths = random_code(&mut rng, LITLEN_SYMBOLS, used, EOB_SYMBOL);
            let dist_used = 2 + rng.below(29);
            let dist_lengths = random_code(&mut rng, DIST_SYMBOLS, dist_used, 0);
            let mut plain = LitLenTable::new();
            let mut combined = LitLenTable::new();
            let mut dist = DistTable::new();
            plain
                .build(&litlen_lengths, Alphabet::LitLen)
                .expect("valid");
            combined
                .build(&litlen_lengths, Alphabet::LitLen)
                .expect("valid");
            dist.build(&dist_lengths, Alphabet::Dist).expect("valid");
            combined.combine(&dist);
            assert_eq!(plain.sub, combined.sub);
            for index in 0..1u64 << LITLEN_TABLE_BITS {
                let peek = index | rng.next() << LITLEN_TABLE_BITS;
                let entry = combined.primary(peek);
                let first = plain.primary(peek);
                let rest = peek >> entry_len(first);
                if entry & MATCH_PAIR != 0 {
                    pairs += 1;
                    assert_eq!(first & NOT_LENGTH, 0);
                    let second = dist.decode(rest);
                    assert_eq!(second & INVALID, 0);
                    let length = entry_value(first) as usize + extra_bits(first, peek);
                    let distance = entry_value(second) as usize + extra_bits(second, rest);
                    assert_eq!(pair_length(entry), length);
                    assert_eq!(pair_distance(entry, peek), distance);
                    assert_eq!(entry_len(entry), entry_len(first) + entry_len(second));
                    assert!(entry_len(entry) <= MATCH_PAIR_BITS_MAX);
                } else if entry & DOUBLE_LITERAL != 0 {
                    doubles += 1;
                    let second = plain.primary(rest);
                    assert_ne!(first & LITERAL, 0);
                    assert_ne!(second & LITERAL, 0);
                    assert_eq!(
                        entry_value(entry),
                        entry_value(first) | entry_value(second) << 8
                    );
                    assert_eq!(entry_len(entry), entry_len(first) + entry_len(second));
                    assert_eq!(entry_code_len(entry), entry_len(first));
                    assert!(entry_len(entry) <= LITLEN_TABLE_BITS);
                } else {
                    assert_eq!(entry, first);
                }
            }
        }
        assert!(doubles > 1000 && pairs > 1000, "{doubles} {pairs}");
    }

    #[test]
    fn long_matches_are_judged_from_code_lengths() {
        // No length codes at all, and short lengths only.
        assert!(!long_matches_are_common(&[]));
        assert!(!long_matches_are_common(&[3, 3, 4, 4, 0, 0, 0, 0, 0, 0, 0]));
        // Long lengths as rare as a 12-bit code against 3-bit short ones.
        let mut lengths = [0u8; 29];
        lengths[1] = 3;
        lengths[20] = 12;
        assert!(!long_matches_are_common(&lengths));
        // Long lengths about as common as short ones.
        lengths[20] = 4;
        assert!(long_matches_are_common(&lengths));
        // Only long lengths.
        lengths[1] = 0;
        assert!(long_matches_are_common(&lengths));
    }

    #[test]
    fn progress_sees_settled_bytes_once_and_may_change_them() {
        let mut rng = Rng(77);
        let data = inputs(&mut rng, 400_000).remove(4);
        let stream = pdfc_flate::zlib_compress(&data, 6);
        let mut seen = 0;
        let mut calls = 0;
        let out = zlib_decompress(&stream, data.len(), true, &mut |settled| {
            assert!(settled.len() >= seen);
            assert_eq!(&settled[seen..], &data[seen..settled.len()]);
            for byte in &mut settled[seen..] {
                *byte = !*byte;
            }
            seen = settled.len();
            calls += 1;
        })
        .expect("valid");
        assert!(calls >= 3 && seen > 0);
        assert!(out[..seen].iter().zip(&data).all(|(a, b)| *a == !*b));
        assert_eq!(&out[seen..], &data[seen..]);
    }

    #[test]
    fn a_small_stream_does_not_reserve_the_whole_limit() {
        let stream = pdfc_flate::zlib_compress(b"abc", 6);
        let out = ours(&stream, 1 << 40, true).expect("valid");
        assert_eq!(out, b"abc");
        assert!(out.capacity() < 1 << 20);
    }
}
