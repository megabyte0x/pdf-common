//! Huffman decoding tables (T.81 Annex C and F.2.2.3), built for a
//! table lookup of the first [`LOOKUP_BITS`] bits of each code.

use super::bits::BitReader;
use crate::DecodeError;

/// Bits looked up at once; longer codes take a slower canonical search.
pub(crate) const LOOKUP_BITS: u32 = 10;
const LOOKUP_SIZE: usize = 1 << LOOKUP_BITS;
/// Longest code T.81 allows.
const CODE_LENGTH_MAX: usize = 16;

const _: () = assert!(LOOKUP_BITS as usize <= CODE_LENGTH_MAX && LOOKUP_BITS >= 8);

/// A Huffman table ready for decoding.
#[derive(Clone)]
pub(crate) struct HuffmanTable {
    /// For each `LOOKUP_BITS`-bit prefix: `(length << 8) | symbol` of the code
    /// it starts with, or 0 when the code is longer than `LOOKUP_BITS`.
    lookup: [u16; LOOKUP_SIZE],
    /// For AC tables: when a prefix holds a whole code with a non-zero size
    /// *and* its extra bits, `(value << 16) | (run << 8) | total_length`;
    /// Symbol zero holds only its code length. Other misses are zero.
    fast_ac: [i32; LOOKUP_SIZE],
    /// `limit[l]`: one past the largest code of length `l`, left-aligned to
    /// 16 bits (0 when there is none), so a 16-bit peek below it decodes
    /// with length at most `l`.
    limit: [u32; CODE_LENGTH_MAX + 1],
    /// `offset[l]`: added to a length-`l` code to get its symbol index.
    offset: [i32; CODE_LENGTH_MAX + 1],
    symbols: [u8; 256],
    /// Whether the table was defined by a DHT segment.
    pub(crate) defined: bool,
}

impl HuffmanTable {
    /// An undefined table; decoding with it fails.
    pub(crate) fn empty() -> Self {
        Self {
            lookup: [0; LOOKUP_SIZE],
            fast_ac: [0; LOOKUP_SIZE],
            limit: [0; CODE_LENGTH_MAX + 1],
            offset: [0; CODE_LENGTH_MAX + 1],
            symbols: [0; 256],
            defined: false,
        }
    }

    /// Builds a table from the code-length counts `bits` (`BITS` of B.2.4.2)
    /// and the symbols in code order (`HUFFVAL`).
    pub(crate) fn new(bits: &[u8; 16], values: &[u8]) -> Result<Self, DecodeError> {
        let total: usize = bits.iter().map(|&b| usize::from(b)).sum();
        if total != values.len() || total > 256 || total == 0 {
            return Err(DecodeError::Malformed("Huffman table symbol count"));
        }
        let mut table = Self::empty();
        table.symbols[..total].copy_from_slice(values);
        let mut code: u32 = 0;
        let mut index: usize = 0;
        for length in 1..=CODE_LENGTH_MAX {
            let count = usize::from(bits[length - 1]);
            table.offset[length] = index as i32 - code as i32;
            // Codes of this length must fit in `length` bits (C.2).
            if code + count as u32 > 1 << length {
                return Err(DecodeError::Malformed("Huffman table is over-subscribed"));
            }
            for _ in 0..count {
                table.add_lookup(code, length, values[index]);
                code += 1;
                index += 1;
            }
            // Canonical codes of increasing length occupy increasing,
            // adjacent ranges of left-aligned values.
            table.limit[length] = code << (CODE_LENGTH_MAX - length);
            code <<= 1;
        }
        assert_eq!(index, total);
        table.build_fast_ac();
        table.defined = true;
        Ok(table)
    }

    fn add_lookup(&mut self, code: u32, length: usize, symbol: u8) {
        if length > LOOKUP_BITS as usize {
            return;
        }
        let shift = LOOKUP_BITS as usize - length;
        let first = (code as usize) << shift;
        let entry = ((length as u16) << 8) | u16::from(symbol);
        self.lookup[first..first + (1 << shift)].fill(entry);
    }

    fn build_fast_ac(&mut self) {
        for (prefix, &entry) in self.lookup.iter().enumerate() {
            let length = u32::from(entry >> 8);
            let symbol = entry as u8;
            let (run, size) = (u32::from(symbol >> 4), u32::from(symbol & 15));
            if symbol == 0 {
                self.fast_ac[prefix] = length as i32;
                continue;
            }
            if length == 0 || size == 0 || length + size > LOOKUP_BITS {
                continue;
            }
            let raw = (prefix as u32 >> (LOOKUP_BITS - length - size)) & ((1 << size) - 1);
            let value = extend(raw, size);
            self.fast_ac[prefix] = (value << 16) | ((run as i32) << 8) | (length + size) as i32;
        }
    }

    /// Decodes one symbol. The reader must hold at least 16 bits.
    #[inline(always)]
    pub(crate) fn decode(&self, reader: &mut BitReader<'_>) -> Option<u8> {
        let entry = self.lookup[reader.peek(LOOKUP_BITS) as usize];
        if entry != 0 {
            reader.consume(u32::from(entry >> 8));
            return Some(entry as u8);
        }
        self.decode_long(reader)
    }

    /// The fused AC entry for the reader's next bits (see `fast_ac`).
    #[inline(always)]
    pub(crate) fn fast_ac(&self, reader: &BitReader<'_>) -> i32 {
        self.fast_ac[reader.peek(LOOKUP_BITS) as usize]
    }

    /// Canonical search for codes longer than the lookup (F.2.2.3).
    #[cold]
    fn decode_long(&self, reader: &mut BitReader<'_>) -> Option<u8> {
        let peek = reader.peek(CODE_LENGTH_MAX as u32);
        for length in (LOOKUP_BITS as usize + 1)..=CODE_LENGTH_MAX {
            if peek < self.limit[length] {
                let code = (peek >> (CODE_LENGTH_MAX - length)) as i32;
                let index = code + self.offset[length];
                reader.consume(length as u32);
                return usize::try_from(index)
                    .ok()
                    .and_then(|i| self.symbols.get(i).copied());
            }
        }
        None
    }
}

/// Bits a [`SkipTable`] entry looks at.
pub(crate) const SKIP_BITS: u32 = 14;
const SKIP_SIZE: usize = 1 << SKIP_BITS;
/// Field layout of a [`SkipTable`] entry: bits used in the low four bits,
/// then the zig-zag advance, then the end-of-block flag.
const SKIP_USED_MASK: u16 = 0xF;
const SKIP_ADVANCE_SHIFT: u32 = 4;
const SKIP_ADVANCE_MASK: u16 = 0x7F;
const SKIP_EOB_SHIFT: u32 = 11;
/// Largest advance an entry collects: a block has 63 AC positions.
const SKIP_ADVANCE_LIMIT: u32 = 63;

const _: () = assert!(SKIP_BITS < 16 && SKIP_BITS >= LOOKUP_BITS);
const _: () = assert!(SKIP_BITS as u16 <= SKIP_USED_MASK);
const _: () = assert!(SKIP_ADVANCE_LIMIT <= SKIP_ADVANCE_MASK as u32);
const _: () = assert!(SKIP_EOB_SHIFT >= SKIP_ADVANCE_SHIFT + 7);

/// Several AC symbols at once for a decode that keeps only DC (one-eighth
/// scale): for each [`SKIP_BITS`]-bit prefix, the bits taken by the whole
/// symbols (code and value bits) it starts with, the zig-zag positions they
/// cover and whether the last one ends the block. Values are not kept.
pub(crate) struct SkipTable {
    entries: Box<[u16; SKIP_SIZE]>,
}

/// One [`SkipTable`] entry, unpacked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Skip {
    /// Bits taken; 0 when the prefix holds no whole symbol.
    pub(crate) used: u32,
    /// Zig-zag positions covered by the symbols before any end of block.
    pub(crate) advance: usize,
    /// Whether the last symbol ends the block.
    pub(crate) end_of_block: bool,
}

impl SkipTable {
    /// The table for AC table `table`, built from the entries of shorter
    /// prefixes: the entry for an `n`-bit prefix is its first whole symbol
    /// followed by the entry for the bits after that symbol, so each of the
    /// `2^(SKIP_BITS + 1)` prefixes of every length costs one lookup.
    pub(crate) fn new(table: &HuffmanTable) -> Self {
        // `levels[(1 << n) + r]`: the entry for the `n`-bit prefix `r`.
        let mut levels = vec![0u16; 2 << SKIP_BITS];
        for n in 1..=SKIP_BITS {
            let (shorter, level) = levels.split_at_mut(1 << n);
            for (r, entry) in level[..1 << n].iter_mut().enumerate() {
                *entry = skip_entry(table, shorter, n, r as u32);
            }
        }
        // The longest prefixes are the last `SKIP_SIZE` entries.
        let Ok(entries) = levels.split_off(SKIP_SIZE).into_boxed_slice().try_into() else {
            unreachable!("the last level holds `SKIP_SIZE` entries");
        };
        Self { entries }
    }

    /// The entry for the reader's next bits; the reader must hold at least
    /// [`SKIP_BITS`] bits.
    #[inline(always)]
    pub(crate) fn get(&self, reader: &BitReader<'_>) -> Skip {
        let entry = self.entries[reader.peek(SKIP_BITS) as usize];
        Skip {
            used: u32::from(entry & SKIP_USED_MASK),
            advance: usize::from((entry >> SKIP_ADVANCE_SHIFT) & SKIP_ADVANCE_MASK),
            end_of_block: entry >> SKIP_EOB_SHIFT != 0,
        }
    }
}

/// The [`SkipTable`] entry for the `n`-bit prefix `r`, given the entries of
/// every shorter prefix in `levels` (indexed as in [`SkipTable::new`]). Any run of whole symbols from the
/// start is a correct entry; this one stops at the first symbol that does
/// not fit, at an end of block, or before the advance would pass 63, the
/// most a block can use.
fn skip_entry(table: &HuffmanTable, levels: &[u16], n: u32, r: u32) -> u16 {
    debug_assert!((1..=SKIP_BITS).contains(&n) && r < 1 << n);
    // The next `LOOKUP_BITS` bits of `r`, zero-filled past its end.
    let window = if n >= LOOKUP_BITS {
        r >> (n - LOOKUP_BITS)
    } else {
        r << (LOOKUP_BITS - n)
    };
    let entry = table.lookup[window as usize & (LOOKUP_SIZE - 1)];
    let length = u32::from(entry >> 8);
    let symbol = entry as u8;
    let (run, size) = (u32::from(symbol >> 4), u32::from(symbol & 15));
    if length == 0 || length + size > n {
        return 0;
    }
    let used = length + size;
    let pack = |used: u32, advance: u32, end_of_block: bool| {
        used as u16
            | (advance as u16) << SKIP_ADVANCE_SHIFT
            | u16::from(end_of_block) << SKIP_EOB_SHIFT
    };
    // Any zero-size symbol but a run of 16 zeros ends the block, as in
    // `decode_block`.
    if size == 0 && run != 15 {
        return pack(used, 0, true);
    }
    let advance = if size == 0 { 16 } else { run + 1 };
    let left = n - used;
    let rest = if left == 0 {
        0
    } else {
        // `left < n`, so this entry is already in `levels`.
        levels[((1usize << left) | (r & ((1 << left) - 1)) as usize) & ((1 << n) - 1)]
    };
    let rest_used = u32::from(rest & SKIP_USED_MASK);
    let rest_advance = u32::from((rest >> SKIP_ADVANCE_SHIFT) & SKIP_ADVANCE_MASK);
    if rest_used == 0 || advance + rest_advance > SKIP_ADVANCE_LIMIT {
        return pack(used, advance, false);
    }
    pack(
        used + rest_used,
        advance + rest_advance,
        rest >> SKIP_EOB_SHIFT != 0,
    )
}

/// `EXTEND` of T.81 F.2.2.1: maps `size` raw bits to a signed value.
#[inline(always)]
pub(crate) fn extend(raw: u32, size: u32) -> i32 {
    debug_assert!(size <= 16 && (size == 0 || raw < 1 << size));
    if size == 0 {
        return 0;
    }
    let value = raw as i32;
    if value < 1 << (size - 1) {
        value - (1 << size) + 1
    } else {
        value
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn extend_matches_the_spec() {
        assert_eq!(extend(0, 1), -1);
        assert_eq!(extend(1, 1), 1);
        assert_eq!(extend(0, 3), -7);
        assert_eq!(extend(3, 3), -4);
        assert_eq!(extend(4, 3), 4);
        assert_eq!(extend(0x7FFF, 15), 0x7FFF);
        assert_eq!(extend(0, 15), -0x7FFF);
    }

    #[test]
    fn rejects_bad_tables() {
        let mut bits = [0u8; 16];
        bits[0] = 3; // three 1-bit codes
        assert!(HuffmanTable::new(&bits, &[1, 2, 3]).is_err());
        bits[0] = 2;
        assert!(HuffmanTable::new(&bits, &[1]).is_err());
        assert!(HuffmanTable::new(&[0; 16], &[]).is_err());
    }
}
