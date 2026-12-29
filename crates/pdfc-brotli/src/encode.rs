//! The encoder: every stream it writes is plain RFC 7932, readable by any
//! Brotli decoder.
//!
//! It is a simple encoder. Matches come from a hash chain over the
//! window, each meta-block gets one prefix code per kind of symbol
//! (literals, commands, distances) fitted to its own counts, and a
//! meta-block that would not shrink is stored as it is. It uses no
//! context modelling, no block splitting and no words of the built-in
//! dictionary, so it lands near DEFLATE's density, not near the reference
//! encoder's best.

use crate::decode::{COPY_LENGTHS, INSERT_LENGTHS};

/// The window as a power of two: matches reach back up to 4 MiB.
const WINDOW_BITS: u32 = 22;
/// Largest distance a match may have (RFC 7932 section 9.1).
const WINDOW: usize = (1 << WINDOW_BITS) - 16;
/// Bytes per meta-block: each gets prefix codes of its own.
const BLOCK_LEN: usize = 1 << 20;
/// Shortest match worth a command.
const MATCH_MIN: usize = 4;
/// Longest match taken: every copy length code has room for it.
const MATCH_MAX: usize = 1 << 16;
/// Matches at least this long are taken without looking one byte ahead.
const LAZY_ABOVE: usize = 64;
/// Earlier positions tried per match.
const CHAIN_MAX: usize = 24;
/// Positions entered into the chains at each end of a long copy.
const SKIP_INSIDE: usize = 64;
/// Bits of the hash that indexes the chain heads.
const HASH_BITS: u32 = 17;
/// Longest prefix code (RFC 7932 section 3.1).
const LENGTH_MAX: u8 = 15;
/// Symbols of the insert-and-copy alphabet.
const COMMANDS: usize = 704;
/// Distance symbols with no postfix bits and no direct codes.
const DISTANCES: usize = 64;
/// The last distance before any copy (RFC 7932 section 4).
const FIRST_LAST_DISTANCE: usize = 4;
/// The cell of the insert-and-copy alphabet for the high parts of an
/// insert code (row) and a copy code (column), among the cells that carry
/// an explicit distance.
const CELLS: [[usize; 3]; 3] = [[2, 3, 6], [4, 5, 8], [7, 9, 10]];

/// Compresses `data` into a complete Brotli stream.
#[must_use]
pub fn compress(data: &[u8]) -> Vec<u8> {
    let mut writer = BitWriter::new(data.len() / 2 + 16);
    // WBITS: a one, then the window less 17 in three bits.
    writer.write(1, 1);
    writer.write(3, u64::from(WINDOW_BITS - 17));
    let mut matcher = Matcher::new(data);
    let mut last_distance = FIRST_LAST_DISTANCE;
    let mut start = 0;
    while start < data.len() {
        let end = (start + BLOCK_LEN).min(data.len());
        let commands = matcher.commands(start, end);
        let mark = writer.mark();
        let before = last_distance;
        write_block(&mut writer, data, start, end, &commands, &mut last_distance);
        if writer.bits_since(&mark) >= (end - start) * 8 {
            writer.reset(mark);
            last_distance = before;
            write_stored(&mut writer, &data[start..end]);
        }
        start = end;
    }
    // An empty last meta-block: ISLAST and ISLASTEMPTY.
    writer.write(2, 0b11);
    writer.finish()
}

/// Bits, least significant first.
struct BitWriter {
    out: Vec<u8>,
    pending: u64,
    count: u32,
}

/// A position in a [`BitWriter`] to return to.
#[derive(Clone, Copy)]
struct Mark {
    len: usize,
    pending: u64,
    count: u32,
}

impl BitWriter {
    fn new(capacity: usize) -> Self {
        Self {
            out: Vec::with_capacity(capacity),
            pending: 0,
            count: 0,
        }
    }

    /// Appends the low `bits` (at most 32) bits of `value`.
    #[inline]
    fn write(&mut self, bits: u32, value: u64) {
        debug_assert!(bits <= 32 && value >> bits == 0);
        self.pending |= value << self.count;
        self.count += bits;
        while self.count >= 8 {
            self.out.push(self.pending as u8);
            self.pending >>= 8;
            self.count -= 8;
        }
    }

    /// Fills up to the next byte with zero bits.
    fn align(&mut self) {
        if self.count > 0 {
            self.out.push(self.pending as u8);
            self.pending = 0;
            self.count = 0;
        }
    }

    fn mark(&self) -> Mark {
        Mark {
            len: self.out.len(),
            pending: self.pending,
            count: self.count,
        }
    }

    fn bits_since(&self, mark: &Mark) -> usize {
        (self.out.len() * 8 + self.count as usize) - (mark.len * 8 + mark.count as usize)
    }

    fn reset(&mut self, mark: Mark) {
        self.out.truncate(mark.len);
        self.pending = mark.pending;
        self.count = mark.count;
    }

    fn finish(mut self) -> Vec<u8> {
        self.align();
        self.out
    }
}

/// How many leading bytes two slices share, eight at a time.
fn common_prefix(a: &[u8], b: &[u8]) -> usize {
    let (a_words, _) = a.as_chunks::<8>();
    let (b_words, _) = b.as_chunks::<8>();
    let mut length = 0;
    for (x, y) in a_words.iter().zip(b_words) {
        let difference = u64::from_le_bytes(*x) ^ u64::from_le_bytes(*y);
        if difference != 0 {
            return length + (difference.trailing_zeros() / 8) as usize;
        }
        length += 8;
    }
    length
        + a[length..]
            .iter()
            .zip(&b[length..])
            .take_while(|(x, y)| x == y)
            .count()
}

/// Literals, then a copy from earlier output.
struct Command {
    /// Literals before the copy.
    insert: usize,
    /// Bytes copied; 0 for the literals that end a meta-block.
    copy: usize,
    distance: usize,
}

/// Finds matches with a hash chain over the positions seen so far.
struct Matcher<'a> {
    data: &'a [u8],
    /// The latest position of each hash, plus one.
    heads: Vec<u32>,
    /// For each position, the one before it with the same hash, plus one.
    previous: Vec<u32>,
}

impl<'a> Matcher<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            heads: vec![0; 1 << HASH_BITS],
            previous: vec![0; data.len()],
        }
    }

    fn hash(&self, at: usize) -> usize {
        let bytes = &self.data[at..at + 4];
        let word = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        (word.wrapping_mul(0x9e37_79b1) >> (32 - HASH_BITS)) as usize
    }

    /// Enters position `at` into the chain of its hash.
    fn insert(&mut self, at: usize) {
        if at + 4 <= self.data.len() {
            let hash = self.hash(at);
            self.previous[at] = self.heads[hash];
            // Positions fit: the encoder takes inputs below 4 GiB, and
            // larger ones lose only matches.
            self.heads[hash] = (at as u32).wrapping_add(1);
        }
    }

    /// The longest match for `at` that ends by `end`: (length, distance).
    fn longest(&self, at: usize, end: usize) -> Option<(usize, usize)> {
        if at + MATCH_MIN > end || at + 4 > self.data.len() {
            return None;
        }
        let limit = (end - at).min(MATCH_MAX);
        let mut best: Option<(usize, usize)> = None;
        let mut candidate = self.heads[self.hash(at)] as usize;
        for _ in 0..CHAIN_MAX {
            if candidate == 0 {
                break;
            }
            let from = candidate - 1;
            let distance = at - from;
            if distance > WINDOW {
                break;
            }
            // A candidate that differs where the best match so far ends
            // cannot be longer, and most candidates do.
            let reach = best.map_or(0, |(longest, _)| longest);
            if reach > 0 && self.data[from + reach] != self.data[at + reach] {
                candidate = self.previous[from] as usize;
                continue;
            }
            let length = common_prefix(&self.data[from..], &self.data[at..at + limit]);
            // A short match far away costs more than its literals.
            let worth = length >= MATCH_MIN && (length > MATCH_MIN || distance < 1 << 16);
            if worth && best.is_none_or(|(longest, _)| length > longest) {
                best = Some((length, distance));
                if length == limit {
                    break;
                }
            }
            candidate = self.previous[from] as usize;
        }
        best
    }

    /// The commands that produce `data[start..end]`.
    fn commands(&mut self, start: usize, end: usize) -> Vec<Command> {
        let mut commands = Vec::new();
        let mut literals_from = start;
        let mut at = start;
        while at < end {
            let Some((mut length, mut distance)) = self.longest(at, end) else {
                self.insert(at);
                at += 1;
                continue;
            };
            // One step of looking ahead: a longer match that starts at the
            // next byte is worth a literal.
            while length < LAZY_ABOVE {
                self.insert(at);
                match self.longest(at + 1, end) {
                    Some((longer, further)) if longer > length => {
                        at += 1;
                        length = longer;
                        distance = further;
                    }
                    _ => break,
                }
            }
            commands.push(Command {
                insert: at - literals_from,
                copy: length,
                distance,
            });
            // The first position is in the chain already when the look
            // ahead ran; entering it twice would link it to itself.
            let first = if length < LAZY_ABOVE { at + 1 } else { at };
            if length <= 2 * SKIP_INSIDE {
                for position in first..at + length {
                    self.insert(position);
                }
            } else {
                // Inside a long copy, later data finds the same matches
                // through the copy's source; its two ends are enough.
                for position in
                    (first..at + SKIP_INSIDE).chain(at + length - SKIP_INSIDE..at + length)
                {
                    self.insert(position);
                }
            }
            at += length;
            literals_from = at;
        }
        if literals_from < end {
            commands.push(Command {
                insert: end - literals_from,
                copy: 0,
                distance: 0,
            });
        }
        commands
    }
}

/// The code of a length in a table of (base, extra bits), with the extra
/// bits and their value.
fn length_code(table: &[(u32, u32); 24], length: usize) -> (usize, u32, u64) {
    let length = length as u32;
    let code = table
        .iter()
        .rposition(|&(base, _)| base <= length)
        .unwrap_or(0);
    let (base, extra) = table[code];
    (code, extra, u64::from(length - base))
}

/// The distance symbol of an explicit distance, with its extra bits and
/// their value (RFC 7932 section 4, no postfix bits, no direct codes).
fn distance_code(distance: usize) -> (usize, u32, u64) {
    let value = distance as u64 + 3;
    let bits = value.ilog2() - 1;
    let half = (value >> bits) & 1;
    let symbol = 16 + 2 * (bits as usize - 1) + half as usize;
    (symbol, bits, value - ((2 + half) << bits))
}

/// One symbol of a meta-block, ready to write.
struct Token {
    command: usize,
    insert_extra: (u32, u64),
    copy_extra: (u32, u64),
    /// Distance symbol with its extra bits; `None` for the last literals.
    distance: Option<(usize, u32, u64)>,
    /// Literals before the copy, and the bytes the copy produces.
    insert: usize,
    copy: usize,
}

/// Writes `data[start..end]` as a compressed meta-block.
fn write_block(
    writer: &mut BitWriter,
    data: &[u8],
    start: usize,
    end: usize,
    commands: &[Command],
    last_distance: &mut usize,
) {
    let mut literal_counts = [0u32; 256];
    let mut command_counts = [0u32; COMMANDS];
    let mut distance_counts = [0u32; DISTANCES];
    let mut tokens = Vec::with_capacity(commands.len());
    for command in commands {
        // The last literals of a meta-block still name a copy length; the
        // decoder stops before using it.
        let (insert_code, insert_bits, insert_value) = length_code(&INSERT_LENGTHS, command.insert);
        let (copy_code, copy_bits, copy_value) = length_code(&COPY_LENGTHS, command.copy.max(2));
        let symbol = CELLS[insert_code >> 3][copy_code >> 3] * 64
            + ((insert_code & 7) << 3)
            + (copy_code & 7);
        command_counts[symbol] += 1;
        let distance = (command.copy > 0).then(|| {
            // Symbol 0 repeats the last distance.
            let code = if command.distance == *last_distance {
                (0, 0, 0)
            } else {
                *last_distance = command.distance;
                distance_code(command.distance)
            };
            distance_counts[code.0] += 1;
            code
        });
        tokens.push(Token {
            command: symbol,
            insert_extra: (insert_bits, insert_value),
            copy_extra: (copy_bits, copy_value),
            distance,
            insert: command.insert,
            copy: command.copy,
        });
    }
    // Only the bytes between copies are written as literals.
    let mut at = start;
    for command in commands {
        for &byte in &data[at..at + command.insert] {
            literal_counts[usize::from(byte)] += 1;
        }
        at += command.insert + command.copy;
    }

    // The header: not the last block, its length, compressed.
    writer.write(1, 0);
    write_length(writer, end - start);
    writer.write(1, 0);
    // One block type for each of literals, commands and distances.
    writer.write(3, 0);
    // No postfix bits, no direct distance codes.
    writer.write(6, 0);
    // The context mode of the one literal block type.
    writer.write(2, 0);
    // One literal tree and one distance tree, so no context maps.
    writer.write(2, 0);
    let literals = PrefixCode::write(writer, &literal_counts);
    let command_code = PrefixCode::write(writer, &command_counts);
    let distances = PrefixCode::write(writer, &distance_counts);

    let mut at = start;
    for token in &tokens {
        command_code.put(writer, token.command);
        writer.write(token.insert_extra.0, token.insert_extra.1);
        writer.write(token.copy_extra.0, token.copy_extra.1);
        for &byte in &data[at..at + token.insert] {
            literals.put(writer, usize::from(byte));
        }
        at += token.insert + token.copy;
        if let Some((symbol, bits, value)) = token.distance {
            distances.put(writer, symbol);
            writer.write(bits, value);
        }
    }
}

/// MNIBBLES and MLEN - 1 (RFC 7932 section 9.2).
fn write_length(writer: &mut BitWriter, length: usize) {
    let value = (length - 1) as u64;
    let nibbles = if value < 1 << 16 {
        4
    } else if value < 1 << 20 {
        5
    } else {
        6
    };
    writer.write(2, nibbles - 4);
    writer.write(nibbles as u32 * 4, value);
}

/// Writes `block` as an uncompressed meta-block.
fn write_stored(writer: &mut BitWriter, block: &[u8]) {
    writer.write(1, 0);
    write_length(writer, block.len());
    // ISUNCOMPRESSED, then the bytes from the next byte boundary.
    writer.write(1, 1);
    writer.align();
    writer.out.extend_from_slice(block);
}

/// A prefix code as the encoder uses it: for each symbol its length and
/// its code, reversed so that it goes out low bit first.
struct PrefixCode {
    lengths: Vec<u8>,
    codes: Vec<u16>,
}

impl PrefixCode {
    /// Fits a code to `counts`, writes its description (RFC 7932 sections
    /// 3.4 and 3.5) and returns it.
    fn write(writer: &mut BitWriter, counts: &[u32]) -> Self {
        let alphabet = counts.len();
        let symbol_bits = usize::BITS - (alphabet - 1).leading_zeros();
        let mut used: Vec<usize> = (0..alphabet).filter(|&symbol| counts[symbol] > 0).collect();
        let mut lengths = vec![0u8; alphabet];
        if used.len() <= 4 {
            // A simple code: HSKIP of 1, the number of symbols less one,
            // then the symbols.
            if used.is_empty() {
                used.push(0);
            }
            writer.write(2, 1);
            writer.write(2, used.len() as u64 - 1);
            // The first of three takes one bit: the most frequent.
            used.sort_by_key(|&symbol| std::cmp::Reverse(counts[symbol]));
            for &symbol in &used {
                writer.write(symbol_bits, symbol as u64);
            }
            let shape: &[u8] = match used.len() {
                1 => &[0],
                2 => &[1, 1],
                3 => &[1, 2, 2],
                _ => {
                    // Tree select 0: four codes of two bits.
                    writer.write(1, 0);
                    &[2, 2, 2, 2]
                }
            };
            for (&symbol, &length) in used.iter().zip(shape) {
                lengths[symbol] = length;
            }
        } else {
            lengths = fit_lengths(counts, LENGTH_MAX);
            write_lengths(writer, &lengths);
        }
        let codes = canonical_codes(&lengths);
        Self { lengths, codes }
    }

    #[inline]
    fn put(&self, writer: &mut BitWriter, symbol: usize) {
        writer.write(
            u32::from(self.lengths[symbol]),
            u64::from(self.codes[symbol]),
        );
    }
}

/// Code lengths of at most `limit` bits for the symbols with a count,
/// by Huffman's algorithm; small counts are raised until the tree is
/// shallow enough.
fn fit_lengths(counts: &[u32], limit: u8) -> Vec<u8> {
    let mut lengths = vec![0u8; counts.len()];
    let mut floor = 1u32;
    loop {
        // Leaves by weight, then the inner nodes in the order made, which
        // is by weight too: two queues give the two lightest each time.
        let mut leaves: Vec<(u64, usize)> = counts
            .iter()
            .enumerate()
            .filter(|&(_, &count)| count > 0)
            .map(|(symbol, &count)| (u64::from(count.max(floor)), symbol))
            .collect();
        leaves.sort_unstable();
        if leaves.len() < 2 {
            for &(_, symbol) in &leaves {
                lengths[symbol] = 1;
            }
            return lengths;
        }
        let leaf_count = leaves.len();
        // Nodes: leaves first, then inner nodes; `parent` links upward.
        let mut weights: Vec<u64> = leaves.iter().map(|&(weight, _)| weight).collect();
        let mut parent = vec![usize::MAX; 2 * leaf_count - 1];
        let (mut next_leaf, mut next_inner) = (0, leaf_count);
        while weights.len() < 2 * leaf_count - 1 {
            let mut take = |weights: &Vec<u64>| {
                let leaf = (next_leaf < leaf_count).then(|| weights[next_leaf]);
                let inner = (next_inner < weights.len()).then(|| weights[next_inner]);
                match (leaf, inner) {
                    (Some(leaf), Some(inner)) if inner < leaf => {
                        next_inner += 1;
                        next_inner - 1
                    }
                    (Some(_), _) => {
                        next_leaf += 1;
                        next_leaf - 1
                    }
                    _ => {
                        next_inner += 1;
                        next_inner - 1
                    }
                }
            };
            let first = take(&weights);
            let second = take(&weights);
            let node = weights.len();
            parent[first] = node;
            parent[second] = node;
            weights.push(weights[first] + weights[second]);
        }
        // Depths from the root down: a node's parent has a larger index.
        let mut depth = vec![0u8; 2 * leaf_count - 1];
        let mut deepest = 0;
        for node in (0..2 * leaf_count - 2).rev() {
            depth[node] = depth[parent[node]].saturating_add(1);
            if node < leaf_count {
                deepest = deepest.max(depth[node]);
            }
        }
        if deepest <= limit {
            for (index, &(_, symbol)) in leaves.iter().enumerate() {
                lengths[symbol] = depth[index];
            }
            return lengths;
        }
        floor = floor.saturating_mul(2);
    }
}

/// The canonical codes of `lengths` (shorter first, then by symbol), each
/// with its bits reversed.
fn canonical_codes(lengths: &[u8]) -> Vec<u16> {
    let mut count = [0u16; LENGTH_MAX as usize + 2];
    for &length in lengths {
        count[usize::from(length)] += 1;
    }
    count[0] = 0;
    let mut next = [0u16; LENGTH_MAX as usize + 2];
    let mut code = 0u16;
    for length in 1..=usize::from(LENGTH_MAX) {
        code = (code + count[length - 1]) << 1;
        next[length] = code;
    }
    lengths
        .iter()
        .map(|&length| {
            if length == 0 {
                return 0;
            }
            let code = next[usize::from(length)];
            next[usize::from(length)] += 1;
            code.reverse_bits() >> (16 - u32::from(length))
        })
        .collect()
}

/// Symbol of the code length alphabet that repeats the last length.
const REPEAT_PREVIOUS: u8 = 16;
/// Symbol of the code length alphabet that repeats zero.
const REPEAT_ZERO: u8 = 17;
/// The order in which the lengths of the code length code are stored.
const STORAGE_ORDER: [usize; 18] = [1, 2, 3, 4, 0, 5, 17, 6, 16, 7, 8, 9, 10, 11, 12, 13, 14, 15];
/// The fixed code for the lengths 0 to 5 of the code length code: (bits,
/// value).
const LENGTH_OF_LENGTH: [(u32, u64); 6] = [(2, 0), (4, 7), (3, 3), (2, 2), (2, 1), (4, 15)];

/// Appends a run of `repeats` copies of `value` to the tokens of a code
/// description, with the repeat symbols where they pay (section 3.5).
fn push_run(tokens: &mut Vec<(u8, u8)>, previous: u8, value: u8, mut repeats: usize) {
    let (symbol, shift, mask, awkward) = if value == 0 {
        (REPEAT_ZERO, 3, 7, 11)
    } else {
        (REPEAT_PREVIOUS, 2, 3, 7)
    };
    if value != 0 && previous != value {
        tokens.push((value, 0));
        repeats -= 1;
    }
    if repeats == awkward {
        tokens.push((value, 0));
        repeats -= 1;
    }
    if repeats < 3 {
        tokens.extend(std::iter::repeat_n((value, 0), repeats));
        return;
    }
    // Repeat symbols in a row multiply: the count is spelled in base 8
    // (zeros) or base 4, most significant first.
    let start = tokens.len();
    repeats -= 3;
    loop {
        tokens.push((symbol, (repeats & mask) as u8));
        repeats >>= shift;
        if repeats == 0 {
            break;
        }
        repeats -= 1;
    }
    tokens[start..].reverse();
}

/// Writes a complex prefix code: the code lengths, themselves coded.
fn write_lengths(writer: &mut BitWriter, lengths: &[u8]) {
    let used = lengths
        .iter()
        .rposition(|&length| length != 0)
        .map_or(0, |last| last + 1);
    let mut tokens: Vec<(u8, u8)> = Vec::with_capacity(used);
    // The length a repeat refers to before any was written.
    let mut previous = 8u8;
    let mut at = 0;
    while at < used {
        let value = lengths[at];
        let repeats = lengths[at..used]
            .iter()
            .take_while(|&&length| length == value)
            .count();
        push_run(&mut tokens, previous, value, repeats);
        if value != 0 {
            previous = value;
        }
        at += repeats;
    }

    let mut counts = [0u32; 18];
    for &(symbol, _) in &tokens {
        counts[usize::from(symbol)] += 1;
    }
    let kinds = counts.iter().filter(|&&count| count > 0).count();
    let mut code_lengths = fit_lengths(&counts, 5);
    let codes = canonical_codes(&code_lengths);

    // Lengths of the code length code, in their storage order, without
    // the zeros at the end and with two or three leading zeros skipped.
    let mut stored = 18;
    if kinds > 1 {
        while stored > 0 && code_lengths[STORAGE_ORDER[stored - 1]] == 0 {
            stored -= 1;
        }
    }
    let skip = if code_lengths[STORAGE_ORDER[0]] == 0 && code_lengths[STORAGE_ORDER[1]] == 0 {
        if code_lengths[STORAGE_ORDER[2]] == 0 {
            3
        } else {
            2
        }
    } else {
        0
    };
    writer.write(2, skip as u64);
    for &symbol in &STORAGE_ORDER[skip..stored] {
        let (bits, value) = LENGTH_OF_LENGTH[usize::from(code_lengths[symbol])];
        writer.write(bits, value);
    }
    // A code of one symbol takes no bits.
    if kinds == 1 {
        code_lengths.fill(0);
    }
    for &(symbol, extra) in &tokens {
        let index = usize::from(symbol);
        writer.write(
            u32::from(code_lengths[index]),
            u64::from(codes[index]) & ((1 << code_lengths[index]) - 1),
        );
        match symbol {
            REPEAT_PREVIOUS => writer.write(2, u64::from(extra)),
            REPEAT_ZERO => writer.write(3, u64::from(extra)),
            _ => {}
        }
    }
}

#[cfg(test)]
#[allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::decompress;

    /// A small deterministic generator.
    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
    }

    fn round_trip(data: &[u8]) -> usize {
        let packed = compress(data);
        match decompress(&packed, data.len()) {
            Ok(back) => assert!(
                back == data,
                "{} bytes do not come back the same",
                data.len()
            ),
            Err(error) => panic!("{} bytes do not decode: {error}", data.len()),
        }
        packed.len()
    }

    #[test]
    fn small_inputs() {
        // The window, then an empty last meta-block.
        assert_eq!(compress(b""), [0x3b]);
        for length in 0..70 {
            let data: Vec<u8> = (0..length).map(|index| (index * 7 % 251) as u8).collect();
            round_trip(&data);
            round_trip(&vec![b'a'; length]);
        }
        round_trip(b"abcabcabcabcabcabcabcabcabcabc");
        round_trip(b"a");
    }

    #[test]
    fn text_shrinks() {
        let line = b"BT /F1 12 Tf 72 720 Td (The quick brown fox jumps over the lazy dog) Tj ET\n";
        let text = line.repeat(400);
        let packed = round_trip(&text);
        assert!(packed * 50 < text.len(), "{packed} of {}", text.len());

        // Words in changing order: matches and literals mixed.
        let words: [&[u8]; 8] = [
            b"stream ", b"endobj ", b"/Type ", b"/Page ", b"0 R ", b"<< ", b">> ", b"obj ",
        ];
        let mut random = Random(0x1234_5678_9abc_def1);
        let mut text = Vec::new();
        while text.len() < 300_000 {
            text.extend_from_slice(words[(random.next() % 8) as usize]);
            if random.next().is_multiple_of(5) {
                text.extend_from_slice((random.next() % 100_000).to_string().as_bytes());
            }
        }
        let packed = round_trip(&text);
        assert!(packed * 3 < text.len(), "{packed} of {}", text.len());
    }

    #[test]
    fn noise_is_stored() {
        let mut random = Random(0x9e37_79b9_7f4a_7c15);
        let noise: Vec<u8> = (0..200_000).map(|_| random.next() as u8).collect();
        let packed = round_trip(&noise);
        assert!(packed <= noise.len() + 16, "{packed} of {}", noise.len());
    }

    #[test]
    fn more_than_one_block_and_long_runs() {
        // Past one meta-block, with matches that reach into the one before.
        let mut random = Random(42);
        let mut data = Vec::new();
        let chunk: Vec<u8> = (0..50_000)
            .map(|_| (random.next() % 64) as u8 + 32)
            .collect();
        while data.len() < 2 * BLOCK_LEN + 12_345 {
            data.extend_from_slice(&chunk);
            data.extend((0..1000).map(|_| random.next() as u8));
        }
        let packed = round_trip(&data);
        assert!(packed * 4 < data.len());
        // One byte, three million times: copies as long as they get.
        let zeros = vec![0u8; 3_000_000];
        let packed = round_trip(&zeros);
        assert!(packed < 2000, "{packed}");
    }

    #[test]
    fn every_shape_of_small_alphabet() {
        // One to six different bytes: the simple codes and the first
        // complex ones.
        for kinds in 1..=6u8 {
            let mut random = Random(u64::from(kinds) + 99);
            let data: Vec<u8> = (0..5000)
                .map(|_| b'a' + (random.next() % u64::from(kinds)) as u8)
                .collect();
            round_trip(&data);
            // Skewed, so that the lengths differ.
            let data: Vec<u8> = (0..5000)
                .map(|_| b'a' + ((random.next() % 64).leading_zeros() as u8 - 58).min(kinds - 1))
                .collect();
            round_trip(&data);
        }
    }

    #[test]
    fn random_structures() {
        let mut random = Random(7);
        for round in 0..300 {
            let length = (random.next() % 20_000) as usize;
            let alphabet = 1 + random.next() % 256;
            let mut data = Vec::with_capacity(length);
            while data.len() < length {
                if !data.is_empty() && random.next().is_multiple_of(3) {
                    // Repeat something from earlier.
                    let from = (random.next() as usize) % data.len();
                    let count = 1 + (random.next() as usize) % 300;
                    for index in 0..count {
                        let byte = data[from + index % (data.len() - from)];
                        data.push(byte);
                    }
                } else {
                    let count = 1 + (random.next() as usize) % 50;
                    data.extend((0..count).map(|_| (random.next() % alphabet) as u8));
                }
            }
            data.truncate(length);
            let packed = compress(&data);
            let back = decompress(&packed, data.len());
            assert!(
                back.as_deref() == Ok(&data[..]),
                "round {round}, {length} bytes"
            );
        }
    }
}
