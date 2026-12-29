//! The decoder (RFC 7932).
//!
//! The whole output is kept in memory, so back-references read straight
//! from it. Every size and count from the stream is checked, the output is
//! capped by the caller, and a work budget bounds the time spent on
//! streams that decode many prefix codes or emit empty dictionary words.

use crate::bits::BitReader;
use crate::huffman::Group;
use crate::tables::CONTEXT_LOOKUP;
use crate::{BrotliError, Result};

/// Smallest and largest window of the large window format (RFC 9841).
const LARGE_WINDOW_BITS: std::ops::RangeInclusive<u32> = 10..=30;
/// Largest distance of the large window format.
const LARGE_DISTANCE_MAX: u32 = 0x7fff_fffc;
/// Distance codes beyond the short and direct ones, per postfix: 24 bits
/// of extra in RFC 7932, 31 in the large window format.
const DISTANCE_BITS: u32 = 24;
const LARGE_DISTANCE_BITS: u32 = 62;

/// Decompresses a complete Brotli stream (RFC 7932), failing with
/// [`BrotliError::LimitExceeded`] if the output would exceed `max_output`
/// bytes.
///
/// # Errors
///
/// [`BrotliError::Truncated`] when the stream ends early,
/// [`BrotliError::Invalid`] for malformed streams and
/// [`BrotliError::LimitExceeded`] for oversized output or excessive work.
pub fn decompress(data: &[u8], max_output: usize) -> Result<Vec<u8>> {
    decode(data, max_output, false)
}

/// As [`decompress`], and also accepts the large window format of
/// RFC 9841 (windows up to 2^30), which PDF's `BrotliDecode` filter
/// requires readers to support.
///
/// # Errors
///
/// As [`decompress`].
pub fn decompress_large_window(data: &[u8], max_output: usize) -> Result<Vec<u8>> {
    decode(data, max_output, true)
}

fn decode(data: &[u8], max_output: usize, allow_large_window: bool) -> Result<Vec<u8>> {
    let mut d = Decoder {
        r: BitReader::new(data),
        out: Vec::with_capacity(max_output.min(data.len().saturating_mul(4)).min(1 << 24)),
        max_output,
        window: 0,
        large_window: false,
        distances: [16, 15, 11, 4],
        distance_at: 3,
        work: max_output
            .saturating_add(data.len())
            .saturating_mul(64)
            .saturating_add(1 << 24),
    };
    let bits = d.read_window_bits(allow_large_window)?;
    d.window = (1usize << bits) - 16;
    while !d.meta_block()? {}
    Ok(d.out)
}

/// Decoder state that lives across meta-blocks.
struct Decoder<'a> {
    r: BitReader<'a>,
    out: Vec<u8>,
    max_output: usize,
    /// Largest backward distance (window size).
    window: usize,
    /// Whether the stream is in the large window format, which widens
    /// the distance alphabet.
    large_window: bool,
    /// Ring buffer of the last four distances; `distances[distance_at]` is
    /// the last one.
    distances: [usize; 4],
    distance_at: usize,
    /// Remaining work units (table entries built, commands run).
    work: usize,
}

/// Block types and counts of one category (literals, commands or
/// distances) within a meta-block (section 6).
struct Blocks {
    types: usize,
    type_codes: Option<Group>,
    count_codes: Option<Group>,
    current: usize,
    previous: usize,
    left: usize,
}

/// Block count code: (base, extra bits) for each symbol (section 6).
const BLOCK_COUNTS: [(u32, u32); 26] = [
    (1, 2),
    (5, 2),
    (9, 2),
    (13, 2),
    (17, 3),
    (25, 3),
    (33, 3),
    (41, 3),
    (49, 4),
    (65, 4),
    (81, 4),
    (97, 4),
    (113, 5),
    (145, 5),
    (177, 5),
    (209, 5),
    (241, 6),
    (305, 6),
    (369, 7),
    (497, 8),
    (753, 9),
    (1265, 10),
    (2289, 11),
    (4337, 12),
    (8433, 13),
    (16625, 24),
];

/// Insert length codes: (base, extra bits) (section 5).
pub(crate) const INSERT_LENGTHS: [(u32, u32); 24] = [
    (0, 0),
    (1, 0),
    (2, 0),
    (3, 0),
    (4, 0),
    (5, 0),
    (6, 1),
    (8, 1),
    (10, 2),
    (14, 2),
    (18, 3),
    (26, 3),
    (34, 4),
    (50, 4),
    (66, 5),
    (98, 5),
    (130, 6),
    (194, 7),
    (322, 8),
    (578, 9),
    (1090, 10),
    (2114, 12),
    (6210, 14),
    (22594, 24),
];

/// Copy length codes: (base, extra bits) (section 5).
pub(crate) const COPY_LENGTHS: [(u32, u32); 24] = [
    (2, 0),
    (3, 0),
    (4, 0),
    (5, 0),
    (6, 0),
    (7, 0),
    (8, 0),
    (9, 0),
    (10, 1),
    (12, 1),
    (14, 2),
    (18, 2),
    (22, 3),
    (30, 3),
    (38, 4),
    (54, 4),
    (70, 5),
    (102, 5),
    (134, 6),
    (198, 7),
    (326, 8),
    (582, 9),
    (1094, 10),
    (2118, 24),
];

/// First insert and copy length codes of each 64-symbol cell of the
/// insert-and-copy alphabet (section 5).
const COMMAND_CELLS: [(u8, u8); 11] = [
    (0, 0),
    (0, 8),
    (0, 0),
    (0, 8),
    (8, 0),
    (8, 8),
    (0, 16),
    (16, 0),
    (8, 16),
    (16, 8),
    (16, 16),
];

impl Blocks {
    /// Reads NBLTYPES and, for two or more types, the block type and count
    /// codes and the first block count.
    fn read(d: &mut Decoder<'_>) -> Result<Self> {
        let types = d.read_count_256()?;
        let mut blocks = Self {
            types,
            type_codes: None,
            count_codes: None,
            current: 0,
            previous: 1,
            left: usize::MAX,
        };
        if types >= 2 {
            blocks.type_codes = Some(Group::read(&mut d.r, types + 2, 1, &mut d.work)?);
            let counts = Group::read(&mut d.r, 26, 1, &mut d.work)?;
            blocks.left = read_block_count(&mut d.r, &counts)?;
            blocks.count_codes = Some(counts);
        }
        Ok(blocks)
    }

    /// Starts the next block when the current one is used up and counts
    /// one symbol against it.
    #[inline(always)]
    fn step(&mut self, r: &mut BitReader<'_>) -> Result<()> {
        if self.left == 0 {
            self.switch(r)?;
        }
        self.left -= 1;
        Ok(())
    }

    fn switch(&mut self, r: &mut BitReader<'_>) -> Result<()> {
        let (Some(types), Some(counts)) = (&self.type_codes, &self.count_codes) else {
            return Err(BrotliError::Invalid("brotli block switch"));
        };
        let next = match types.decode(0, r)? {
            0 => self.previous,
            1 => (self.current + 1) % self.types,
            n => usize::from(n) - 2,
        };
        if next >= self.types {
            return Err(BrotliError::Invalid("brotli block type"));
        }
        self.previous = self.current;
        self.current = next;
        self.left = read_block_count(r, counts)?;
        Ok(())
    }
}

/// Reads a block count with the block count code `counts`.
fn read_block_count(r: &mut BitReader<'_>, counts: &Group) -> Result<usize> {
    let (base, extra) = BLOCK_COUNTS[usize::from(counts.decode(0, r)?)];
    Ok((base + r.read(extra)?) as usize)
}

/// Literal state of a meta-block.
struct Literals {
    blocks: Blocks,
    /// Context mode of each block type.
    modes: Vec<u8>,
    /// Tree per (block type, context id).
    map: Vec<u8>,
    codes: Group,
}

/// The number of distance symbols that can occur in the large window
/// format: those whose distances stay within [`LARGE_DISTANCE_MAX`]
/// (RFC 9841; the same rule as the reference decoder's distance code
/// limit).
fn large_distance_alphabet(postfix_bits: u32, direct: u32) -> usize {
    let max_distance = LARGE_DISTANCE_MAX;
    if max_distance <= direct {
        return (max_distance + 16) as usize;
    }
    let offset = ((max_distance - direct) >> postfix_bits) + 4;
    let bits = u32::BITS - 1 - (offset / 2).leading_zeros();
    let half = (offset >> bits) & 1;
    let group = ((bits - 1) << 1) | half;
    if group == 0 {
        return (direct + 16) as usize;
    }
    let group = group - 1;
    let postfix = (1u32 << postfix_bits) - 1;
    (((group << postfix_bits) | postfix) + direct + 16 + 1) as usize
}

/// Distance parameters of a meta-block (section 4).
struct DistanceCode {
    postfix_bits: u32,
    direct: u32,
}

impl Decoder<'_> {
    /// WBITS (section 9.1), and its large window form (RFC 9841).
    fn read_window_bits(&mut self, allow_large_window: bool) -> Result<u32> {
        let invalid = BrotliError::Invalid("brotli window size");
        if !self.r.flag()? {
            return Ok(16);
        }
        let n = self.r.read(3)?;
        if n != 0 {
            return Ok(17 + n);
        }
        match self.r.read(3)? {
            0 => Ok(17),
            // The pattern RFC 7932 leaves unused opens the large window
            // format: a zero bit, then the window in six bits.
            1 if allow_large_window => {
                if self.r.flag()? {
                    return Err(invalid);
                }
                let bits = self.r.read(6)?;
                if !LARGE_WINDOW_BITS.contains(&bits) {
                    return Err(invalid);
                }
                self.large_window = true;
                Ok(bits)
            }
            1 => Err(invalid),
            m => Ok(8 + m),
        }
    }

    /// A number from 1 to 256 in the variable-length code of NBLTYPES and
    /// NTREES (section 9.2).
    fn read_count_256(&mut self) -> Result<usize> {
        if !self.r.flag()? {
            return Ok(1);
        }
        let n = self.r.read(3)?;
        if n == 0 {
            return Ok(2);
        }
        Ok((1 << n) + self.r.read(n)? as usize + 1)
    }

    fn charge(&mut self, n: usize) -> Result<()> {
        self.work = self
            .work
            .checked_sub(n)
            .ok_or(BrotliError::LimitExceeded("brotli work"))?;
        Ok(())
    }

    /// Decodes one meta-block; returns whether it was the last.
    fn meta_block(&mut self) -> Result<bool> {
        self.charge(1)?;
        let last = self.r.flag()?;
        if last && self.r.flag()? {
            return Ok(true);
        }
        let nibbles = match self.r.read(2)? {
            3 => 0,
            n => n + 4,
        };
        if nibbles == 0 {
            if last {
                return Err(BrotliError::Invalid("brotli last metadata block"));
            }
            self.skip_metadata()?;
            return Ok(false);
        }
        let mut length = 0usize;
        for i in 0..nibbles {
            let nibble = self.r.read(4)? as usize;
            if i + 1 == nibbles && nibbles > 4 && nibble == 0 {
                return Err(BrotliError::Invalid("brotli meta-block length"));
            }
            length |= nibble << (4 * i);
        }
        length += 1;
        if length > self.max_output - self.out.len() {
            return Err(BrotliError::LimitExceeded("brotli output size"));
        }
        if !last && self.r.flag()? {
            self.r.align()?;
            return self.r.copy_bytes(length, &mut self.out).map(|()| false);
        }
        self.compressed(length)?;
        Ok(last)
    }

    /// A metadata meta-block: skipped.
    fn skip_metadata(&mut self) -> Result<()> {
        if self.r.flag()? {
            return Err(BrotliError::Invalid("brotli reserved bit"));
        }
        let bytes = self.r.read(2)?;
        let mut length = 0usize;
        for i in 0..bytes {
            let b = self.r.read(8)? as usize;
            if i + 1 == bytes && bytes > 1 && b == 0 {
                return Err(BrotliError::Invalid("brotli metadata length"));
            }
            length |= b << (8 * i);
        }
        if bytes > 0 {
            length += 1;
        }
        self.r.align()?;
        self.r.skip_bytes(length)
    }

    /// Reads a context map of `size` entries (section 7.3); returns it and
    /// the number of trees it refers to.
    fn context_map(&mut self, size: usize) -> Result<(Vec<u8>, usize)> {
        let trees = self.read_count_256()?;
        let mut map = vec![0u8; size];
        if trees < 2 {
            return Ok((map, trees));
        }
        let rle_max = if self.r.flag()? {
            self.r.read(4)? as usize + 1
        } else {
            0
        };
        let codes = Group::read(&mut self.r, trees + rle_max, 1, &mut self.work)?;
        let mut i = 0;
        while i < size {
            let s = usize::from(codes.decode(0, &mut self.r)?);
            if s == 0 {
                i += 1;
            } else if s <= rle_max {
                let run = (1 << s) + self.r.read(s as u32)? as usize;
                if i + run > size {
                    return Err(BrotliError::Invalid("brotli context map run"));
                }
                i += run;
            } else {
                map[i] = (s - rle_max) as u8;
                i += 1;
            }
        }
        if self.r.flag()? {
            inverse_move_to_front(&mut map);
        }
        if map.iter().any(|&t| usize::from(t) >= trees) {
            return Err(BrotliError::Invalid("brotli context map"));
        }
        Ok((map, trees))
    }

    /// A compressed meta-block of `length` bytes (section 9.2 and 9.3).
    fn compressed(&mut self, length: usize) -> Result<()> {
        let literal_blocks = Blocks::read(self)?;
        let mut command_blocks = Blocks::read(self)?;
        let mut distance_blocks = Blocks::read(self)?;
        let postfix_bits = self.r.read(2)?;
        let direct = self.r.read(4)? << postfix_bits;
        let mut modes = vec![0u8; literal_blocks.types];
        for m in &mut modes {
            *m = self.r.read(2)? as u8;
        }
        let (literal_map, literal_trees) = self.context_map(64 * literal_blocks.types)?;
        let (distance_map, distance_trees) = self.context_map(4 * distance_blocks.types)?;
        let literal_codes = Group::read(&mut self.r, 256, literal_trees, &mut self.work)?;
        let commands = Group::read(&mut self.r, 704, command_blocks.types, &mut self.work)?;
        let (distance_alphabet, nominal) = if self.large_window {
            (
                large_distance_alphabet(postfix_bits, direct),
                16 + direct as usize + ((LARGE_DISTANCE_BITS as usize) << (postfix_bits + 1)),
            )
        } else {
            let alphabet = 16 + direct as usize + ((DISTANCE_BITS as usize) << (postfix_bits + 1));
            (alphabet, alphabet)
        };
        let distances = Group::read_limited(
            &mut self.r,
            distance_alphabet,
            nominal,
            distance_trees,
            &mut self.work,
        )?;
        let mut literals = Literals {
            blocks: literal_blocks,
            modes,
            map: literal_map,
            codes: literal_codes,
        };
        let code = DistanceCode {
            postfix_bits,
            direct,
        };
        let end = self.out.len() + length;
        while self.out.len() < end {
            self.charge(1)?;
            command_blocks.step(&mut self.r)?;
            let command = usize::from(commands.decode(command_blocks.current, &mut self.r)?);
            let (insert_cell, copy_cell) = COMMAND_CELLS[command >> 6];
            let insert_code = usize::from(insert_cell) + ((command >> 3) & 7);
            let copy_code = usize::from(copy_cell) + (command & 7);
            let (base, extra) = INSERT_LENGTHS[insert_code];
            let insert = (base + self.r.read(extra)?) as usize;
            let (base, extra) = COPY_LENGTHS[copy_code];
            let copy = (base + self.r.read(extra)?) as usize;
            if insert > end - self.out.len() {
                return Err(BrotliError::Invalid("brotli insert length"));
            }
            self.insert_literals(&mut literals, insert)?;
            if self.out.len() == end {
                break;
            }
            // Distance symbol 0 (also implied by the first two command
            // cells) reuses the last distance without entering the ring.
            let (distance, push) = if command < 128 {
                (self.distances[self.distance_at], false)
            } else {
                distance_blocks.step(&mut self.r)?;
                let context = copy.min(5) - 2;
                let tree = distance_map[4 * distance_blocks.current + context];
                let symbol = distances.decode(usize::from(tree), &mut self.r)?;
                (self.distance(&code, symbol)?, symbol != 0)
            };
            self.copy(distance, copy, end, push)?;
        }
        Ok(())
    }

    /// Decodes `n` literals.
    fn insert_literals(&mut self, literals: &mut Literals, n: usize) -> Result<()> {
        for _ in 0..n {
            literals.blocks.step(&mut self.r)?;
            let len = self.out.len();
            let p1 = if len >= 1 { self.out[len - 1] } else { 0 };
            let p2 = if len >= 2 { self.out[len - 2] } else { 0 };
            let block_type = literals.blocks.current;
            let lookup = &CONTEXT_LOOKUP[usize::from(literals.modes[block_type])];
            let context = lookup[usize::from(p1)] | lookup[256 + usize::from(p2)];
            let tree = literals.map[64 * block_type + usize::from(context)];
            let byte = literals.codes.decode(usize::from(tree), &mut self.r)?;
            self.out.push(byte as u8);
        }
        Ok(())
    }

    /// The distance of distance symbol `symbol` (section 4).
    fn distance(&mut self, code: &DistanceCode, symbol: u16) -> Result<usize> {
        let symbol = u32::from(symbol);
        if symbol < 16 {
            let last = |k: usize| self.distances[(self.distance_at + 4 - k) % 4];
            let (from, delta): (usize, i64) = match symbol {
                0 => (0, 0),
                1 => (1, 0),
                2 => (2, 0),
                3 => (3, 0),
                4..=9 => (0, [-1, 1, -2, 2, -3, 3][symbol as usize - 4]),
                _ => (1, [-1, 1, -2, 2, -3, 3][symbol as usize - 10]),
            };
            let d = last(from) as i64 + delta;
            if d <= 0 {
                return Err(BrotliError::Invalid("brotli distance"));
            }
            return Ok(d as usize);
        }
        if symbol < 16 + code.direct {
            return Ok((symbol - 15) as usize);
        }
        let d = symbol - code.direct - 16;
        let extra_bits = 1 + (d >> (code.postfix_bits + 1));
        let high = d >> code.postfix_bits;
        let low = d & ((1 << code.postfix_bits) - 1);
        let offset = ((2 + u64::from(high & 1)) << extra_bits) - 4;
        // At most 24 bits in RFC 7932 and 31 in the large window format;
        // the reader hands out 24 at a time.
        let low_bits = extra_bits.min(24);
        let mut extra = u64::from(self.r.read(low_bits)?);
        if extra_bits > low_bits {
            extra |= u64::from(self.r.read(extra_bits - low_bits)?) << low_bits;
        }
        let distance =
            ((offset + extra) << code.postfix_bits) + u64::from(low) + u64::from(code.direct) + 1;
        usize::try_from(distance).map_err(|_| BrotliError::Invalid("brotli distance"))
    }

    /// Copies `length` bytes from `distance` back, or emits a dictionary
    /// word when the distance reaches past the window.
    fn copy(&mut self, distance: usize, length: usize, end: usize, push: bool) -> Result<()> {
        let max_distance = self.window.min(self.out.len());
        if distance > max_distance {
            let word_id = distance - max_distance - 1;
            if !(4..=24).contains(&length) {
                return Err(BrotliError::Invalid("brotli dictionary reference"));
            }
            let before = self.out.len();
            crate::transform::append_word(length, word_id, &mut self.out)
                .ok_or(BrotliError::Invalid("brotli dictionary reference"))?;
            if self.out.len() > end {
                return Err(BrotliError::Invalid("brotli dictionary word length"));
            }
            self.charge(self.out.len() - before)?;
            return Ok(());
        }
        if push {
            self.push_distance(distance);
        }
        if length > end - self.out.len() {
            return Err(BrotliError::Invalid("brotli copy length"));
        }
        let start = self.out.len() - distance;
        if distance >= length {
            self.out.extend_from_within(start..start + length);
        } else {
            for i in 0..length {
                let b = self.out[start + i];
                self.out.push(b);
            }
        }
        Ok(())
    }

    fn push_distance(&mut self, distance: usize) {
        self.distance_at = (self.distance_at + 1) % 4;
        self.distances[self.distance_at] = distance;
    }
}

/// Undoes the move-to-front transform of a context map (section 7.3).
fn inverse_move_to_front(map: &mut [u8]) {
    let mut table: [u8; 256] = std::array::from_fn(|i| i as u8);
    for v in map {
        let index = usize::from(*v);
        let value = table[index];
        *v = value;
        table.copy_within(0..index, 1);
        table[0] = value;
    }
}
