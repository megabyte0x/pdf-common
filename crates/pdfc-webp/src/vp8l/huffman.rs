//! Canonical prefix codes for the VP8L decoder: reading code lengths
//! (section 6.2.1) and two-level lookup tables.

use super::bit_reader::BitReader;
use super::{CODE_LENGTH_MAX, CODE_LENGTH_ORDER, NUM_CODE_LENGTH_CODES};
use crate::error::DecodeError;

/// Bits resolved by the first-level table.
const ROOT_BITS: u32 = 8;
/// Entry flag: the entry points to a second-level table.
const LINK: u32 = 1 << 31;
/// Largest alphabet: 256 literals + 24 lengths + 2048 cache entries.
pub(crate) const ALPHABET_MAX: usize = 256 + 24 + 2048;

const _: () = assert!(ALPHABET_MAX < 1 << 16);
const _: () = assert!(CODE_LENGTH_MAX as u32 + ROOT_BITS < 31);

/// A decoding table. Entries pack `length << 16 | symbol`; link entries
/// pack `LINK | sub_bits << 16 | offset`.
#[derive(Clone, Debug, Default)]
pub(crate) struct HuffmanTable {
    entries: Vec<u32>,
    /// Bits indexed by the first level (0 for a single-symbol code).
    root_bits: u32,
    /// `(1 << root_bits) - 1`, kept to save its computation per symbol.
    root_mask: u32,
}

impl HuffmanTable {
    /// Builds the table for `lengths` (one per symbol, 0 = unused).
    /// Rejects over-subscribed and incomplete codes, except a code with a
    /// single used symbol, which decodes without consuming bits.
    pub(crate) fn from_lengths(lengths: &[u8]) -> Result<Self, DecodeError> {
        assert!(lengths.len() <= ALPHABET_MAX);
        let mut counts = [0u32; CODE_LENGTH_MAX + 1];
        let mut single = None;
        for (symbol, &len) in lengths.iter().enumerate() {
            if len > 0 {
                counts[usize::from(len)] += 1;
                single = Some(symbol);
            }
        }
        let used: u32 = counts[1..].iter().sum();
        if used == 0 {
            return Err(DecodeError::Malformed("empty prefix code"));
        }
        if used == 1 {
            let symbol = single.unwrap_or(0) as u32;
            return Ok(Self {
                entries: vec![symbol],
                root_bits: 0,
                root_mask: 0,
            });
        }
        let mut left: i64 = 1;
        for &count in &counts[1..] {
            left = left * 2 - i64::from(count);
            if left < 0 {
                return Err(DecodeError::Malformed("over-subscribed prefix code"));
            }
        }
        if left != 0 {
            return Err(DecodeError::Malformed("incomplete prefix code"));
        }
        Ok(Self::build(lengths, &counts))
    }

    fn build(lengths: &[u8], counts: &[u32; CODE_LENGTH_MAX + 1]) -> Self {
        let max_len = (1..=CODE_LENGTH_MAX)
            .rev()
            .find(|&l| counts[l] > 0)
            .unwrap_or(1) as u32;
        let root_bits = ROOT_BITS.min(max_len);
        // Symbols sorted by (length, symbol), and the first code per length.
        let mut offsets = [0u32; CODE_LENGTH_MAX + 2];
        for len in 1..=CODE_LENGTH_MAX {
            offsets[len + 1] = offsets[len] + counts[len];
        }
        let mut sorted = vec![0u16; offsets[CODE_LENGTH_MAX + 1] as usize];
        for (symbol, &len) in lengths.iter().enumerate() {
            if len > 0 {
                let slot = &mut offsets[usize::from(len)];
                sorted[*slot as usize] = symbol as u16;
                *slot += 1;
            }
        }
        let mut entries = vec![0u32; 1 << root_bits];
        let mut code: u32 = 0;
        let mut index = 0usize;
        let mut current_root = u32::MAX;
        let mut sub_start = 0usize;
        let mut sub_bits = 0u32;
        // Codes not placed yet, per length: second-level tables are sized
        // from what remains, as canonical codes are placed in order.
        let mut remaining = *counts;
        for len in 1..=max_len {
            for _ in 0..counts[len as usize] {
                let symbol = u32::from(sorted[index]);
                index += 1;
                let rev = reverse_bits(code, len);
                if len <= root_bits {
                    fill(&mut entries[..], rev as usize, 1 << len, len << 16 | symbol);
                } else {
                    let root = rev & ((1 << root_bits) - 1);
                    if root != current_root {
                        current_root = root;
                        sub_bits = sub_table_bits(&remaining, len, root_bits);
                        sub_start = entries.len();
                        entries.resize(sub_start + (1 << sub_bits), 0);
                        let offset = (sub_start - root as usize) as u32;
                        entries[root as usize] = LINK | sub_bits << 16 | offset;
                    }
                    let sub = &mut entries[sub_start..sub_start + (1 << sub_bits)];
                    let step = 1usize << (len - root_bits);
                    fill(
                        sub,
                        (rev >> root_bits) as usize,
                        step,
                        (len - root_bits) << 16 | symbol,
                    );
                }
                remaining[len as usize] -= 1;
                code += 1;
            }
            code <<= 1;
        }
        Self {
            entries,
            root_bits,
            root_mask: (1 << root_bits) - 1,
        }
    }

    /// Decodes one symbol. The reader must hold at least 15 bits.
    #[inline]
    pub(crate) fn decode(&self, br: &mut BitReader<'_>) -> u32 {
        debug_assert!(br.available() >= CODE_LENGTH_MAX as u32);
        let bits = br.peek_all() as u32;
        let root_mask = self.root_mask;
        debug_assert_eq!(root_mask, (1 << self.root_bits) - 1);
        let mut entry = self.entries[(bits & root_mask) as usize];
        if entry & LINK != 0 {
            br.consume(self.root_bits);
            let sub_bits = (entry >> 16) & 0xff;
            let index = (entry & 0xffff)
                + (bits & root_mask)
                + ((bits >> self.root_bits) & ((1 << sub_bits) - 1));
            entry = self.entries[index as usize];
        }
        br.consume(entry >> 16);
        entry & 0xffff
    }

    /// The symbol of a single-symbol code, which needs no bits.
    #[inline]
    pub(crate) fn single_symbol(&self) -> Option<u32> {
        (self.root_bits == 0).then(|| self.entries[0] & 0xffff)
    }

    /// Number of table entries (for memory accounting).
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Bits of the second-level table that starts with a code of length `len`:
/// enough to hold every remaining code sharing its root prefix.
fn sub_table_bits(counts: &[u32; CODE_LENGTH_MAX + 1], len: u32, root_bits: u32) -> u32 {
    let mut bits = len - root_bits;
    let mut left: i64 = 1 << bits;
    let mut l = len as usize;
    while l <= CODE_LENGTH_MAX {
        left -= i64::from(counts[l]);
        if left <= 0 {
            break;
        }
        l += 1;
        bits += 1;
        left <<= 1;
    }
    bits.min(CODE_LENGTH_MAX as u32 - root_bits)
}

fn fill(table: &mut [u32], start: usize, step: usize, value: u32) {
    debug_assert!(step.is_power_of_two() && start < step.max(1) * 2);
    let mut i = start;
    while i < table.len() {
        table[i] = value;
        i += step;
    }
}

fn reverse_bits(code: u32, len: u32) -> u32 {
    debug_assert!((1..=16).contains(&len));
    code.reverse_bits() >> (32 - len)
}

/// Reads one prefix code (simple or normal, section 6.2.1) for an
/// alphabet of `alphabet_size` symbols into `lengths`.
pub(crate) fn read_code_lengths(
    br: &mut BitReader<'_>,
    alphabet_size: usize,
    lengths: &mut Vec<u8>,
) -> Result<(), DecodeError> {
    assert!(alphabet_size <= ALPHABET_MAX);
    lengths.clear();
    lengths.resize(alphabet_size, 0);
    br.refill();
    if br.read(1) == 1 {
        let num_symbols = br.read(1) + 1;
        let first_bits = if br.read(1) == 1 { 8 } else { 1 };
        let symbol0 = br.read(first_bits) as usize;
        if symbol0 >= alphabet_size {
            return Err(DecodeError::Malformed("simple code symbol out of range"));
        }
        lengths[symbol0] = 1;
        if num_symbols == 2 {
            let symbol1 = br.read(8) as usize;
            if symbol1 >= alphabet_size {
                return Err(DecodeError::Malformed("simple code symbol out of range"));
            }
            lengths[symbol1] = 1;
        }
        return Ok(());
    }
    let mut cl_lengths = [0u8; NUM_CODE_LENGTH_CODES];
    let num_codes = br.read(4) as usize + 4;
    for &slot in &CODE_LENGTH_ORDER[..num_codes] {
        cl_lengths[slot] = br.read(3) as u8;
    }
    let cl_table = HuffmanTable::from_lengths(&cl_lengths)?;
    let mut max_tokens = alphabet_size;
    if br.read(1) == 1 {
        let length_nbits = 2 + 2 * br.read(3);
        let max_symbol = 2 + br.read(length_nbits) as usize;
        if max_symbol > alphabet_size {
            return Err(DecodeError::Malformed("max_symbol larger than alphabet"));
        }
        max_tokens = max_symbol;
    }
    read_lengths_with(br, &cl_table, max_tokens, lengths)
}

/// Reads code lengths coded with the code-length code. `max_tokens`
/// counts codes read (repeat codes included), as reference decoders do.
fn read_lengths_with(
    br: &mut BitReader<'_>,
    cl_table: &HuffmanTable,
    max_tokens: usize,
    lengths: &mut [u8],
) -> Result<(), DecodeError> {
    let mut symbol = 0usize;
    let mut previous = 8u8;
    let mut tokens_left = max_tokens;
    while symbol < lengths.len() && tokens_left > 0 {
        tokens_left -= 1;
        br.refill();
        let code = cl_table.decode(br);
        if code < 16 {
            lengths[symbol] = code as u8;
            symbol += 1;
            if code != 0 {
                previous = code as u8;
            }
            continue;
        }
        let (repeat, value) = match code {
            16 => (3 + br.read(2) as usize, previous),
            17 => (3 + br.read(3) as usize, 0),
            _ => (11 + br.read(7) as usize, 0),
        };
        if symbol + repeat > lengths.len() {
            return Err(DecodeError::Malformed("code length repeat past alphabet"));
        }
        lengths[symbol..symbol + repeat].fill(value);
        symbol += repeat;
    }
    if br.is_overrun() {
        return Err(DecodeError::Truncated);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes `code` of `len` bits MSB-first into an LSB-first stream.
    fn push_code(bits: &mut Vec<bool>, code: u32, len: u32) {
        for i in (0..len).rev() {
            bits.push((code >> i) & 1 == 1);
        }
    }

    fn pack(bits: &[bool]) -> Vec<u8> {
        let mut out = vec![0u8; bits.len().div_ceil(8) + 8];
        for (i, &b) in bits.iter().enumerate() {
            if b {
                out[i / 8] |= 1 << (i % 8);
            }
        }
        out
    }

    #[test]
    fn decodes_canonical_codes_including_long_ones() {
        // Lengths 1, 2, 3, ..., 14, 15, 15: a complete code with deep codes.
        let mut lengths: Vec<u8> = (1..=15).collect();
        lengths.push(15);
        let table = HuffmanTable::from_lengths(&lengths).unwrap_or_else(|e| panic!("{e}"));
        // Canonical codes: symbol k (length k+1) = (2^(k+1) - 2) for k < 15.
        let mut bits = Vec::new();
        let mut expected = Vec::new();
        for symbol in [0u32, 5, 14, 15, 9, 1] {
            let len = if symbol == 15 { 15 } else { symbol + 1 };
            let code = if symbol == 15 {
                (1 << 15) - 1
            } else {
                (1 << len) - 2
            };
            push_code(&mut bits, code, len);
            expected.push(symbol);
        }
        let data = pack(&bits);
        let mut br = BitReader::new(&data);
        for want in expected {
            br.refill();
            assert_eq!(table.decode(&mut br), want);
        }
    }

    #[test]
    fn rejects_bad_codes() {
        assert!(HuffmanTable::from_lengths(&[0, 0, 0]).is_err());
        assert!(HuffmanTable::from_lengths(&[1, 1, 1]).is_err());
        assert!(HuffmanTable::from_lengths(&[1, 2, 0]).is_err());
        let single = HuffmanTable::from_lengths(&[0, 3, 0]).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(single.single_symbol(), Some(1));
    }

    /// Random complete codes (built by splitting leaves) decode every
    /// symbol as a brute-force canonical decoder does.
    #[test]
    fn random_complete_codes_round_trip() {
        let mut seed = 0x1234_5678_9abc_def0u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..300 {
            let alphabet = 2 + (next() % 300) as usize;
            // Start from two leaves of length 1 and split random leaves.
            let mut leaves: Vec<u8> = vec![1, 1];
            let target = 2 + (next() as usize % (alphabet - 1));
            while leaves.len() < target {
                let i = (next() as usize) % leaves.len();
                if leaves[i] < 15 {
                    leaves[i] += 1;
                    let l = leaves[i];
                    leaves.push(l);
                }
            }
            let mut lengths = vec![0u8; alphabet];
            let mut slots: Vec<usize> = (0..alphabet).collect();
            for &l in &leaves {
                let j = (next() as usize) % slots.len();
                lengths[slots.swap_remove(j)] = l;
            }
            let table = HuffmanTable::from_lengths(&lengths).unwrap_or_else(|e| panic!("{e}"));
            // Canonical codes.
            let mut codes = vec![(0u32, 0u32); alphabet];
            let mut code = 0u32;
            for len in 1..=15u8 {
                for (sym, &l) in lengths.iter().enumerate() {
                    if l == len {
                        codes[sym] = (code, u32::from(len));
                        code += 1;
                    }
                }
                code <<= 1;
            }
            let mut bits = Vec::new();
            let mut expected = Vec::new();
            for _ in 0..200 {
                let sym = (next() as usize) % alphabet;
                if lengths[sym] == 0 {
                    continue;
                }
                push_code(&mut bits, codes[sym].0, codes[sym].1);
                expected.push(sym as u32);
            }
            let data = pack(&bits);
            let mut br = BitReader::new(&data);
            for want in expected {
                br.refill();
                assert_eq!(table.decode(&mut br), want);
            }
        }
    }
}
