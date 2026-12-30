//! Prefix codes (RFC 7932 section 3): reading their description from the
//! stream and decoding symbols through two-level lookup tables.

use crate::bits::BitReader;
use crate::{BrotliError, Result};

/// Longest code length of a symbol prefix code.
const MAX_LENGTH: u32 = 15;
/// Bits resolved by a tree's first-level table (fewer for short codes).
const ROOT_BITS: u32 = 8;

/// One lookup table entry: a symbol and its code length, or (in a root
/// table, with `bits > root`) a link to a second-level table of
/// `bits - root` bits starting at `value`.
#[derive(Clone, Copy, Debug, Default)]
struct Entry {
    bits: u8,
    value: u16,
}

/// A decodable prefix code: where its tables start in a [`Group`].
#[derive(Clone, Copy, Debug)]
struct Tree {
    offset: u32,
    root_bits: u8,
}

/// The prefix codes of one kind in a meta-block (all literal codes, all
/// insert-and-copy codes, ...), sharing one table buffer.
pub(super) struct Group {
    trees: Vec<Tree>,
    table: Vec<Entry>,
}

impl Group {
    /// Reads `count` prefix codes over an alphabet of `alphabet` symbols,
    /// charging the table entries built to `work`.
    pub(super) fn read(
        r: &mut BitReader<'_>,
        alphabet: usize,
        count: usize,
        work: &mut usize,
    ) -> Result<Self> {
        Self::read_limited(r, alphabet, alphabet, count, work)
    }

    /// As [`Group::read`], for an alphabet whose symbols from `alphabet`
    /// up to `nominal` exist in name only: a simple code spells its
    /// symbols as wide as `nominal` needs, and none may reach `alphabet`
    /// (the distance codes of the large window, RFC 9841).
    pub(super) fn read_limited(
        r: &mut BitReader<'_>,
        alphabet: usize,
        nominal: usize,
        count: usize,
        work: &mut usize,
    ) -> Result<Self> {
        assert!(nominal >= alphabet);
        assert!((1..=1 << MAX_LENGTH).contains(&alphabet));
        let mut group = Self {
            trees: Vec::with_capacity(count),
            table: Vec::new(),
        };
        let mut lengths = vec![0u8; alphabet];
        for _ in 0..count {
            lengths.fill(0);
            read_lengths(r, &mut lengths, nominal)?;
            let tree = build(&lengths, &mut group.table, work)?;
            group.trees.push(tree);
        }
        Ok(group)
    }

    /// Decodes one symbol with tree `index`.
    #[inline(always)]
    pub(super) fn decode(&self, index: usize, r: &mut BitReader<'_>) -> Result<u16> {
        let tree = self.trees[index];
        let bits = r.peek(MAX_LENGTH);
        let root = u32::from(tree.root_bits);
        let base = tree.offset as usize;
        let e = self.table[base + (bits & ((1 << root) - 1)) as usize];
        if u32::from(e.bits) <= root {
            r.consume(u32::from(e.bits))?;
            return Ok(e.value);
        }
        let sub_bits = u32::from(e.bits) - root;
        let sub = (bits >> root) & ((1 << sub_bits) - 1);
        let e2 = self.table[base + usize::from(e.value) + sub as usize];
        r.consume(root + u32::from(e2.bits))?;
        Ok(e2.value)
    }
}

/// `n` reversed in its low `len` bits.
fn reverse(n: u32, len: u32) -> u32 {
    debug_assert!((1..=MAX_LENGTH).contains(&len));
    n.reverse_bits() >> (32 - len)
}

/// Builds the lookup tables of the canonical code with `lengths` (a zero
/// length marks an unused symbol), appending them to `table`.
fn build(lengths: &[u8], table: &mut Vec<Entry>, work: &mut usize) -> Result<Tree> {
    let mut count = [0u32; MAX_LENGTH as usize + 1];
    let mut used = 0usize;
    let mut last_symbol = 0usize;
    for (s, &l) in lengths.iter().enumerate() {
        if l != 0 {
            count[usize::from(l)] += 1;
            used += 1;
            last_symbol = s;
        }
    }
    let offset =
        u32::try_from(table.len()).map_err(|_| BrotliError::LimitExceeded("brotli tables"))?;
    if used == 0 {
        return Err(BrotliError::Invalid("brotli empty prefix code"));
    }
    if used == 1 {
        // A code of one symbol takes no bits.
        charge(work, 1)?;
        table.push(Entry {
            bits: 0,
            value: last_symbol as u16,
        });
        return Ok(Tree {
            offset,
            root_bits: 0,
        });
    }
    // The code must be complete (Kraft sum exactly one).
    let mut space: i64 = 1 << MAX_LENGTH;
    for (l, &c) in count.iter().enumerate().skip(1) {
        space -= i64::from(c) << (MAX_LENGTH as usize - l);
    }
    if space != 0 {
        return Err(BrotliError::Invalid("brotli prefix code not complete"));
    }
    let max_len = (1..=MAX_LENGTH)
        .rev()
        .find(|&l| count[l as usize] != 0)
        .unwrap_or(1);
    let root = max_len.min(ROOT_BITS);
    // Symbols in canonical order: by length, then by value.
    let mut start = [0usize; MAX_LENGTH as usize + 2];
    for l in 1..=MAX_LENGTH as usize {
        start[l + 1] = start[l] + count[l] as usize;
    }
    let mut sorted = vec![0u16; used];
    for (s, &l) in lengths.iter().enumerate() {
        if l != 0 {
            let at = &mut start[usize::from(l)];
            sorted[*at] = s as u16;
            *at += 1;
        }
    }
    charge(work, 1 << root)?;
    let base = table.len();
    table.resize(base + (1 << root), Entry::default());
    let mut code = 0u32;
    let mut k = 0usize;
    // Codes up to `root` bits fill the root table directly.
    for len in 1..=root {
        for _ in 0..count[len as usize] {
            let mut i = reverse(code, len) as usize;
            let entry = Entry {
                bits: len as u8,
                value: sorted[k],
            };
            while i < 1 << root {
                table[base + i] = entry;
                i += 1 << len;
            }
            code += 1;
            k += 1;
        }
        code <<= 1;
    }
    // Longer codes go to second-level tables, one per root prefix; codes
    // sharing a prefix are consecutive in canonical order.
    let mut len = root + 1;
    let mut left_in_len = count.get(len as usize).copied().unwrap_or(0);
    while k < used {
        while left_in_len == 0 {
            if len >= MAX_LENGTH {
                return Err(BrotliError::Invalid("brotli prefix code"));
            }
            code <<= 1;
            len += 1;
            left_in_len = count[len as usize];
        }
        let prefix = code >> (len - root);
        // The table's size: the longest code with this prefix.
        let sub_bits = longest_with_prefix(&count, len, code, left_in_len, root, prefix) - root;
        let sub_base = table.len() - base;
        if sub_base > usize::from(u16::MAX) {
            return Err(BrotliError::LimitExceeded("brotli tables"));
        }
        charge(work, 1 << sub_bits)?;
        table.resize(table.len() + (1 << sub_bits), Entry::default());
        table[base + reverse(prefix, root) as usize] = Entry {
            bits: (root + sub_bits) as u8,
            value: sub_base as u16,
        };
        while k < used && code >> (len - root) == prefix {
            let rest = len - root;
            let mut i = (reverse(code, len) >> root) as usize;
            let entry = Entry {
                bits: rest as u8,
                value: sorted[k],
            };
            while i < 1 << sub_bits {
                table[base + sub_base + i] = entry;
                i += 1 << rest;
            }
            code += 1;
            k += 1;
            left_in_len -= 1;
            while left_in_len == 0 && len < MAX_LENGTH {
                code <<= 1;
                len += 1;
                left_in_len = count[len as usize];
            }
        }
    }
    Ok(Tree {
        offset,
        root_bits: root as u8,
    })
}

/// The length of the last code whose top `root` bits are `prefix`,
/// starting from code `code` of length `len`, the first of `left` codes of
/// that length still unassigned.
fn longest_with_prefix(
    count: &[u32; MAX_LENGTH as usize + 1],
    len: u32,
    code: u32,
    left: u32,
    root: u32,
    prefix: u32,
) -> u32 {
    let (mut len, mut code, mut left) = (len, code, left);
    let mut longest = len;
    loop {
        if left > 0 {
            if code >> (len - root) != prefix {
                return longest;
            }
            longest = len;
            let room = ((prefix + 1) << (len - root)) - code;
            if left > room {
                return longest;
            }
            code += left;
        }
        if len == MAX_LENGTH {
            return longest;
        }
        code <<= 1;
        len += 1;
        left = count[len as usize];
    }
}

/// Counts table entries against the decoder's work budget.
fn charge(work: &mut usize, n: usize) -> Result<()> {
    *work = work
        .checked_sub(n)
        .ok_or(BrotliError::LimitExceeded("brotli work"))?;
    Ok(())
}

/// Reads a prefix code description into `lengths` (one entry per symbol
/// of the alphabet).
fn read_lengths(r: &mut BitReader<'_>, lengths: &mut [u8], nominal: usize) -> Result<()> {
    let hskip = r.read(2)?;
    if hskip == 1 {
        read_simple(r, lengths, nominal)
    } else {
        read_complex(r, hskip as usize, lengths)
    }
}

/// A simple prefix code (section 3.4): one to four listed symbols.
fn read_simple(r: &mut BitReader<'_>, lengths: &mut [u8], nominal: usize) -> Result<()> {
    let alphabet = lengths.len();
    let bits = usize::BITS - (nominal - 1).leading_zeros();
    let n = r.read(2)? as usize + 1;
    let mut symbols = [0usize; 4];
    for i in 0..n {
        let s = r.read(bits)? as usize;
        if s >= alphabet || symbols[..i].contains(&s) {
            return Err(BrotliError::Invalid("brotli simple prefix code"));
        }
        symbols[i] = s;
    }
    let code_lengths: &[u8] = match n {
        1 => &[0],
        2 => &[1, 1],
        3 => &[1, 2, 2],
        _ if r.flag()? => &[1, 2, 3, 3],
        _ => &[2, 2, 2, 2],
    };
    if n == 1 {
        // Marked used; `build` gives a lone symbol zero bits.
        lengths[symbols[0]] = 1;
        return Ok(());
    }
    for (&s, &l) in symbols[..n].iter().zip(code_lengths) {
        lengths[s] = l;
    }
    Ok(())
}

/// Order in which code length code lengths are stored (section 3.5).
const CODE_LENGTH_ORDER: [usize; 18] =
    [1, 2, 3, 4, 0, 5, 17, 6, 16, 7, 8, 9, 10, 11, 12, 13, 14, 15];

/// The fixed code for code length code lengths (section 3.5), indexed by
/// the next four bits: (bits used, value).
const CODE_LENGTH_CODE: [(u8, u8); 16] = [
    (2, 0),
    (2, 4),
    (2, 3),
    (3, 2),
    (2, 0),
    (2, 4),
    (2, 3),
    (4, 1),
    (2, 0),
    (2, 4),
    (2, 3),
    (3, 2),
    (2, 0),
    (2, 4),
    (2, 3),
    (4, 5),
];

/// A complex prefix code (section 3.5): code lengths coded with a code
/// length code, with run-length codes 16 and 17.
fn read_complex(r: &mut BitReader<'_>, hskip: usize, lengths: &mut [u8]) -> Result<()> {
    let mut cl_lengths = [0u8; 18];
    let mut space = 32i32;
    let mut nonzero = 0;
    for &symbol in &CODE_LENGTH_ORDER[hskip..] {
        let (bits, value) = CODE_LENGTH_CODE[r.peek(4) as usize];
        r.consume(u32::from(bits))?;
        cl_lengths[symbol] = value;
        if value != 0 {
            space -= 32 >> value;
            nonzero += 1;
            if space <= 0 {
                break;
            }
        }
    }
    if nonzero != 1 && space != 0 {
        return Err(BrotliError::Invalid("brotli code length code"));
    }
    let mut work = usize::MAX;
    let mut table = Vec::new();
    let cl_tree = build(&cl_lengths, &mut table, &mut work)?;
    let cl_group = Group {
        trees: vec![cl_tree],
        table,
    };
    let alphabet = lengths.len();
    let mut symbol = 0usize;
    let mut previous = 8u8;
    let mut repeat = 0usize;
    let mut repeat_length = 0u8;
    let mut space = 1i32 << MAX_LENGTH;
    while symbol < alphabet && space > 0 {
        let code = cl_group.decode(0, r)? as u8;
        if code < 16 {
            lengths[symbol] = code;
            symbol += 1;
            repeat = 0;
            if code != 0 {
                previous = code;
                space -= (1 << MAX_LENGTH) >> code;
            }
            continue;
        }
        let (extra, length) = if code == 16 { (2, previous) } else { (3, 0) };
        if repeat_length != length {
            repeat = 0;
            repeat_length = length;
        }
        let old = repeat;
        if repeat > 0 {
            repeat = (repeat - 2) << extra;
        }
        repeat += r.read(extra)? as usize + 3;
        let delta = repeat - old;
        if symbol + delta > alphabet {
            return Err(BrotliError::Invalid("brotli code length repeat"));
        }
        lengths[symbol..symbol + delta].fill(length);
        symbol += delta;
        if length != 0 {
            space -= (delta as i32) * ((1 << MAX_LENGTH) >> length);
        }
    }
    if space != 0 {
        return Err(BrotliError::Invalid("brotli prefix code not complete"));
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Decodes every symbol of a code built from `lengths` by feeding its
    /// own (bit-reversed) canonical code.
    fn round_trip(lengths: &[u8]) {
        let mut table = Vec::new();
        let mut work = usize::MAX;
        let tree = build(lengths, &mut table, &mut work).unwrap();
        let group = Group {
            trees: vec![tree],
            table,
        };
        // Canonical codes.
        let mut count = [0u32; 16];
        for &l in lengths {
            count[usize::from(l)] += 1;
        }
        count[0] = 0;
        let mut next = [0u32; 17];
        for l in 1..16 {
            next[l + 1] = (next[l] + count[l]) << 1;
        }
        for (s, &l) in lengths.iter().enumerate() {
            if l == 0 {
                continue;
            }
            let l = u32::from(l);
            let code = next[l as usize];
            next[l as usize] += 1;
            let bits = reverse(code, l);
            let bytes = [bits as u8, (bits >> 8) as u8, 0, 0];
            let mut r = BitReader::new(&bytes);
            assert_eq!(group.decode(0, &mut r).unwrap(), s as u16, "symbol {s}");
            // The code's own bits were consumed: the next 16 read as zero.
            assert_eq!(r.read(16).unwrap(), 0, "symbol {s}");
        }
    }

    #[test]
    fn builds_short_and_long_codes() {
        round_trip(&[1, 2, 3, 3]);
        round_trip(&[2, 2, 2, 2]);
        // A skewed code reaching 15 bits.
        let mut lengths = vec![0u8; 20];
        for (i, l) in lengths.iter_mut().enumerate().take(15) {
            *l = (i + 1) as u8;
        }
        lengths[15] = 15;
        round_trip(&lengths);
        // A flat 10-bit code over 1024 symbols.
        round_trip(&[10; 1024]);
        // Mixed lengths over and under the root size.
        let mut mixed = vec![9u8; 128];
        mixed.extend(std::iter::repeat_n(10u8, 256));
        mixed.extend(std::iter::repeat_n(7u8, 64));
        round_trip(&mixed);
    }
}
