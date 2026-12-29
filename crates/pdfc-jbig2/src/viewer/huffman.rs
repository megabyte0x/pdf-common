//! Bit reader, Huffman tables and symbol codes (T.88 Annex B, §7.4.3.1.7).

use super::{Error, byte, word};

/// Bits resolved by the first table lookup.
const ROOT_BITS: u32 = 8;
const CODE_BITS_MAX: usize = 32;
/// Lines of a table segment. Annex B needs at most 24.
const MAX_TABLE_LINES: usize = 1 << 16;
/// Code lengths that encode the lengths of the symbol codes.
const RUN_CODES: usize = 35;

/// Bit reader. Reads past the end fail.
#[derive(Clone)]
pub(super) struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Bits<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    /// The next 32 bits, zero extended.
    fn peek(&self) -> u32 {
        let word = super::bitmap::load(self.data, self.pos / 8);
        (word << (self.pos % 8) >> 32) as u32
    }

    fn skip(&mut self, count: u32) -> Result<(), Error> {
        self.pos += count as usize;
        if self.pos > self.data.len() * 8 {
            return Err(Error::Malformed);
        }
        Ok(())
    }

    /// Reads up to 32 bits.
    pub(super) fn take(&mut self, count: u32) -> Result<u32, Error> {
        debug_assert!(count <= 32);
        let value = self.peek().checked_shr(32 - count).unwrap_or(0);
        self.skip(count)?;
        Ok(value)
    }

    pub(super) fn align(&mut self) {
        self.pos = self.pos.next_multiple_of(8);
    }

    /// Everything from the next byte boundary.
    pub(super) fn rest(&mut self) -> &'a [u8] {
        self.align();
        self.data.get(self.pos / 8..).unwrap_or_default()
    }

    /// The next `count` bytes from a byte boundary, or those that are left.
    pub(super) fn bytes(&mut self, count: usize) -> &'a [u8] {
        let rest = self.rest();
        let bytes = &rest[..count.min(rest.len())];
        self.pos += bytes.len() * 8;
        bytes
    }
}

/// Canonical prefix codes of indexed values.
struct Codes {
    /// Index into `sorted` and length for every value of the first bits, or
    /// zero length for longer codes.
    root: [(u32, u8); 1 << ROOT_BITS],
    counts: [u32; CODE_BITS_MAX + 1],
    /// Values by code length, then by index.
    sorted: Vec<u32>,
}

impl Codes {
    /// Assigns codes by length as in §B.3. Values of length zero have none.
    fn new(lengths: impl Iterator<Item = u8> + Clone) -> Result<Self, Error> {
        let mut counts = [0_u32; CODE_BITS_MAX + 1];
        let mut total = 0;
        for length in lengths.clone() {
            let slot = counts
                .get_mut(usize::from(length))
                .ok_or(Error::Malformed)?;
            *slot += 1;
            total += u32::from(length > 0);
        }
        counts[0] = 0;
        let mut offsets = [0_u32; CODE_BITS_MAX + 1];
        for length in 1..=CODE_BITS_MAX {
            offsets[length] = offsets[length - 1] + counts[length - 1];
        }
        let mut sorted = Vec::new();
        sorted
            .try_reserve_exact(total as usize)
            .map_err(|_| Error::Limit)?;
        sorted.resize(total as usize, 0);
        for (value, length) in (0..).zip(lengths) {
            if length > 0 {
                let offset = &mut offsets[usize::from(length)];
                sorted[*offset as usize] = value;
                *offset += 1;
            }
        }
        let mut codes = Self {
            root: [(0, 0); 1 << ROOT_BITS],
            counts,
            sorted,
        };
        for prefix in 0..codes.root.len() {
            let bits = (prefix as u32) << (32 - ROOT_BITS);
            if let Some((index, length)) = codes.search(bits, ROOT_BITS) {
                codes.root[prefix] = (index, length as u8);
            }
        }
        Ok(codes)
    }

    /// Finds the code at the start of `bits`, up to `limit` bits long.
    fn search(&self, bits: u32, limit: u32) -> Option<(u32, u32)> {
        let mut first = 0_u64;
        let mut index = 0;
        for length in 1..=limit {
            let count = self.counts[length as usize];
            let code = u64::from(bits >> (32 - length));
            if code < first + u64::from(count) {
                // An oversubscribed table can skip codes, never go back.
                let offset = code.checked_sub(first)? as u32;
                return Some((index + offset, length));
            }
            index += count;
            first = (first + u64::from(count)) * 2;
        }
        None
    }

    fn read(&self, bits: &mut Bits<'_>) -> Result<u32, Error> {
        let next = bits.peek();
        let (mut index, length) = self.root[(next >> (32 - ROOT_BITS)) as usize];
        let mut length = u32::from(length);
        if length == 0 {
            (index, length) = self
                .search(next, CODE_BITS_MAX as u32)
                .ok_or(Error::Malformed)?;
        }
        bits.skip(length)?;
        self.sorted
            .get(index as usize)
            .copied()
            .ok_or(Error::Malformed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// Offset bits add to the first value.
    Range,
    /// Offset bits subtract from the last value.
    Lower,
    OutOfBand,
}

/// One table line: prefix length, offset length, first or last value.
#[derive(Clone, Copy, Debug)]
struct Line {
    prefix: u8,
    range: u8,
    value: i32,
    kind: Kind,
}

/// A Huffman table for integers.
pub(super) struct Table {
    lines: Vec<Line>,
    codes: Codes,
}

impl Table {
    fn new(lines: Vec<Line>) -> Result<Self, Error> {
        let codes = Codes::new(lines.iter().map(|line| line.prefix))?;
        Ok(Self { lines, codes })
    }

    /// Standard table B.`number`.
    pub(super) fn standard(number: usize) -> Result<Self, Error> {
        let lines = STANDARD[number - 1].iter();
        Self::new(
            lines
                .map(|&(prefix, range, value, kind)| Line {
                    prefix,
                    range,
                    value,
                    kind,
                })
                .collect(),
        )
    }

    /// A table segment (§B.2).
    pub(super) fn segment(mut data: &[u8]) -> Result<Self, Error> {
        let flags = byte(&mut data)?;
        let low = word(&mut data)? as i32;
        let high = word(&mut data)? as i32;
        let prefix_bits = u32::from(flags >> 1 & 7) + 1;
        let range_bits = u32::from(flags >> 4 & 7) + 1;
        let mut bits = Bits::new(data);
        let mut lines = Vec::new();
        let mut add = |prefix: u32, range: u32, value: i32, kind| {
            // Every line takes input, so the data bounds their number too.
            if lines.len() == MAX_TABLE_LINES {
                return Err(Error::Limit);
            }
            if prefix > 32 || range > 32 {
                return Err(Error::Malformed);
            }
            lines.push(Line {
                prefix: prefix as u8,
                range: range as u8,
                value,
                kind,
            });
            Ok(())
        };
        let mut next = i64::from(low);
        while next < i64::from(high) {
            let prefix = bits.take(prefix_bits)?;
            let range = bits.take(range_bits)?;
            add(prefix, range, next as i32, Kind::Range)?;
            next += 1 << range;
        }
        let prefix = bits.take(prefix_bits)?;
        add(prefix, 32, low.saturating_sub(1), Kind::Lower)?;
        let prefix = bits.take(prefix_bits)?;
        add(prefix, 32, high, Kind::Range)?;
        if flags & 1 != 0 {
            let prefix = bits.take(prefix_bits)?;
            add(prefix, 0, 0, Kind::OutOfBand)?;
        }
        Self::new(lines)
    }

    /// Number of lines.
    pub(super) fn len(&self) -> usize {
        self.lines.len()
    }

    /// Decodes a value, or none for the out-of-band value.
    pub(super) fn read(&self, bits: &mut Bits<'_>) -> Result<Option<i64>, Error> {
        let line = self.lines[self.codes.read(bits)? as usize];
        let offset = i64::from(bits.take(line.range.into())?);
        let value = i64::from(line.value);
        Ok(match line.kind {
            Kind::Range => Some(value + offset),
            Kind::Lower => Some(value - offset),
            Kind::OutOfBand => None,
        })
    }

    pub(super) fn required(&self, bits: &mut Bits<'_>) -> Result<i64, Error> {
        self.read(bits)?.ok_or(Error::Malformed)
    }
}

/// Codes of the symbols in a text region.
pub(super) enum SymbolCodes {
    /// Plain numbers of this many bits.
    Fixed(u32),
    Prefix(Box<SymbolPrefixes>),
}

pub(super) struct SymbolPrefixes(Codes);

impl SymbolCodes {
    /// Reads the code lengths of `count` symbols.
    pub(super) fn segment(bits: &mut Bits<'_>, count: usize) -> Result<Self, Error> {
        let mut runs = [0_u8; RUN_CODES];
        for run in &mut runs {
            *run = bits.take(4)? as u8;
        }
        let runs = Codes::new(runs.iter().copied())?;
        let mut lengths: Vec<u8> = Vec::new();
        lengths.try_reserve_exact(count).map_err(|_| Error::Limit)?;
        while lengths.len() < count {
            let (length, repeat) = match runs.read(bits)? {
                32 => {
                    let last = *lengths.last().ok_or(Error::Malformed)?;
                    (last, bits.take(2)? + 3)
                }
                33 => (0, bits.take(3)? + 3),
                34 => (0, bits.take(7)? + 11),
                length => (length as u8, 1),
            };
            let end = (lengths.len() + repeat as usize).min(count);
            lengths.resize(end, length);
        }
        bits.align();
        let codes = Codes::new(lengths.iter().copied())?;
        Ok(Self::Prefix(Box::new(SymbolPrefixes(codes))))
    }

    pub(super) fn read(&self, bits: &mut Bits<'_>) -> Result<usize, Error> {
        match self {
            Self::Fixed(length) => bits.take(*length).map(|id| id as usize),
            Self::Prefix(codes) => codes.0.read(bits).map(|id| id as usize),
        }
    }
}

type StandardLine = (u8, u8, i32, Kind);
use Kind::{Lower as L, OutOfBand as O, Range as R};

/// Tables B.1 to B.15.
#[rustfmt::skip]
const STANDARD: [&[StandardLine]; 15] = [
    &[(1, 4, 0, R), (2, 8, 16, R), (3, 16, 272, R), (3, 32, 65808, R)],
    &[(1, 0, 0, R), (2, 0, 1, R), (3, 0, 2, R), (4, 3, 3, R), (5, 6, 11, R), (6, 32, 75, R),
      (6, 0, 0, O)],
    &[(8, 8, -256, R), (1, 0, 0, R), (2, 0, 1, R), (3, 0, 2, R), (4, 3, 3, R), (5, 6, 11, R),
      (8, 32, -257, L), (7, 32, 75, R), (6, 0, 0, O)],
    &[(1, 0, 1, R), (2, 0, 2, R), (3, 0, 3, R), (4, 3, 4, R), (5, 6, 12, R), (5, 32, 76, R)],
    &[(7, 8, -255, R), (1, 0, 1, R), (2, 0, 2, R), (3, 0, 3, R), (4, 3, 4, R), (5, 6, 12, R),
      (7, 32, -256, L), (6, 32, 76, R)],
    &[(5, 10, -2048, R), (4, 9, -1024, R), (4, 8, -512, R), (4, 7, -256, R), (5, 6, -128, R),
      (5, 5, -64, R), (4, 5, -32, R), (2, 7, 0, R), (3, 7, 128, R), (3, 8, 256, R),
      (4, 9, 512, R), (4, 10, 1024, R), (6, 32, -2049, L), (6, 32, 2048, R)],
    &[(4, 9, -1024, R), (3, 8, -512, R), (4, 7, -256, R), (5, 6, -128, R), (5, 5, -64, R),
      (4, 5, -32, R), (4, 5, 0, R), (5, 5, 32, R), (5, 6, 64, R), (4, 7, 128, R),
      (3, 8, 256, R), (3, 9, 512, R), (3, 10, 1024, R), (5, 32, -1025, L), (5, 32, 2048, R)],
    &[(8, 3, -15, R), (9, 1, -7, R), (8, 1, -5, R), (9, 0, -3, R), (7, 0, -2, R), (4, 0, -1, R),
      (2, 1, 0, R), (5, 0, 2, R), (6, 0, 3, R), (3, 4, 4, R), (6, 1, 20, R), (4, 4, 22, R),
      (4, 5, 38, R), (5, 6, 70, R), (5, 7, 134, R), (6, 7, 262, R), (7, 8, 390, R),
      (6, 10, 646, R), (9, 32, -16, L), (9, 32, 1670, R), (2, 0, 0, O)],
    &[(8, 4, -31, R), (9, 2, -15, R), (8, 2, -11, R), (9, 1, -7, R), (7, 1, -5, R),
      (4, 1, -3, R), (3, 1, -1, R), (3, 1, 1, R), (5, 1, 3, R), (6, 1, 5, R), (3, 5, 7, R),
      (6, 2, 39, R), (4, 5, 43, R), (4, 6, 75, R), (5, 7, 139, R), (5, 8, 267, R),
      (6, 8, 523, R), (7, 9, 779, R), (6, 11, 1291, R), (9, 32, -32, L), (9, 32, 3339, R),
      (2, 0, 0, O)],
    &[(7, 4, -21, R), (8, 0, -5, R), (7, 0, -4, R), (5, 0, -3, R), (2, 2, -2, R), (5, 0, 2, R),
      (6, 0, 3, R), (7, 0, 4, R), (8, 0, 5, R), (2, 6, 6, R), (5, 5, 70, R), (6, 5, 102, R),
      (6, 6, 134, R), (6, 7, 198, R), (6, 8, 326, R), (6, 9, 582, R), (6, 10, 1094, R),
      (7, 11, 2118, R), (8, 32, -22, L), (8, 32, 4166, R), (2, 0, 0, O)],
    &[(1, 0, 1, R), (2, 1, 2, R), (4, 0, 4, R), (4, 1, 5, R), (5, 1, 7, R), (5, 2, 9, R),
      (6, 2, 13, R), (7, 2, 17, R), (7, 3, 21, R), (7, 4, 29, R), (7, 5, 45, R), (7, 6, 77, R),
      (7, 32, 141, R)],
    &[(1, 0, 1, R), (2, 0, 2, R), (3, 1, 3, R), (5, 0, 5, R), (5, 1, 6, R), (6, 1, 8, R),
      (7, 0, 10, R), (7, 1, 11, R), (7, 2, 13, R), (7, 3, 17, R), (7, 4, 25, R), (8, 5, 41, R),
      (8, 32, 73, R)],
    &[(1, 0, 1, R), (3, 0, 2, R), (4, 0, 3, R), (5, 0, 4, R), (4, 1, 5, R), (3, 3, 7, R),
      (6, 1, 15, R), (6, 2, 17, R), (6, 3, 21, R), (6, 4, 29, R), (6, 5, 45, R), (7, 6, 77, R),
      (7, 32, 141, R)],
    &[(3, 0, -2, R), (3, 0, -1, R), (1, 0, 0, R), (3, 0, 1, R), (3, 0, 2, R)],
    &[(7, 4, -24, R), (6, 2, -8, R), (5, 1, -4, R), (4, 0, -2, R), (3, 0, -1, R), (1, 0, 0, R),
      (3, 0, 1, R), (4, 0, 2, R), (5, 1, 3, R), (6, 2, 5, R), (7, 4, 9, R), (7, 32, -25, L),
      (7, 32, 25, R)],
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_tables_are_complete_and_contiguous() {
        for (number, lines) in (1..).zip(STANDARD) {
            let space: u64 = lines.iter().map(|line| 1 << (32 - line.0)).sum();
            assert_eq!(space, 1 << 32, "B.{number}");
            let ranges: Vec<_> = lines.iter().filter(|line| line.3 == R).collect();
            for pair in ranges.windows(2) {
                assert_eq!(pair[0].2 + (1 << pair[0].1), pair[1].2, "B.{number}");
            }
            if let Some(lower) = lines.iter().find(|line| line.3 == L) {
                assert_eq!(lower.2, ranges[0].2 - 1, "B.{number}");
            }
        }
    }

    #[test]
    fn long_codes_and_reads_past_the_end() -> Result<(), Error> {
        // Lengths 1, 2, … 31, 32, 32.
        let lengths = (1..=32).chain([32]);
        let codes = Codes::new(lengths)?;
        for value in 0..33 {
            let mut code = u32::MAX.checked_shl(32 - value).unwrap_or(0);
            if value == 32 {
                code = u32::MAX;
            }
            let data = code.to_be_bytes();
            let mut bits = Bits::new(&data);
            assert_eq!(codes.read(&mut bits)?, value);
            assert_eq!(bits.pos, (value as usize + 1).min(32));
        }
        assert!(codes.read(&mut Bits::new(&[0xff])).is_err());
        let mut bits = Bits::new(&[1, 2, 3, 4, 5]);
        assert_eq!(bits.take(0), Ok(0));
        assert_eq!(bits.take(32), Ok(0x0102_0304));
        assert_eq!(bits.take(9), Err(Error::Malformed));
        Ok(())
    }

    #[test]
    fn oversubscribed_and_empty_codes_fail_without_panic() -> Result<(), Error> {
        for lengths in [vec![1_u8; 5], vec![], vec![0; 9], vec![2, 1, 1, 1, 9]] {
            let codes = Codes::new(lengths.iter().copied())?;
            for byte in 0..=255 {
                let _ = codes.read(&mut Bits::new(&[byte, byte, byte, byte]));
            }
        }
        assert!(Codes::new([33].into_iter()).is_err());
        Ok(())
    }
}
