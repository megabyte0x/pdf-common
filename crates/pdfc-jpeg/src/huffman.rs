//! Huffman code construction: canonical codes from a table specification
//! (T.81 Annex C) and optimal length-limited tables from symbol statistics
//! (T.81 Annex K.2).

use crate::tables::HuffmanSpec;

/// Encoder-side lookup: the code word and its length for every symbol.
/// A size of zero means the symbol has no code in this table.
pub(crate) struct HuffmanCodes {
    pub(crate) code: [u16; 256],
    pub(crate) size: [u8; 256],
}

impl HuffmanCodes {
    /// Assigns canonical codes to the symbols of `spec` (Figures C.1–C.3).
    pub(crate) fn from_spec(spec: &HuffmanSpec) -> Self {
        let counted: usize = spec.bits.iter().map(|&count| usize::from(count)).sum();
        assert_eq!(counted, spec.symbols().len());
        let mut code = [0u16; 256];
        let mut size = [0u8; 256];
        let mut next: u32 = 0;
        let mut symbols = spec.symbols().iter();
        for (length, &count) in (1u8..=16).zip(spec.bits.iter()) {
            for _ in 0..count {
                if let Some(&symbol) = symbols.next() {
                    code[usize::from(symbol)] = next as u16;
                    size[usize::from(symbol)] = length;
                }
                next += 1;
            }
            // Kraft's inequality: the codes of this length fit in `length`
            // bits, so the 16-bit code words above cannot overflow.
            assert!(next <= 1 << length);
            next <<= 1;
        }
        assert!(symbols.next().is_none());
        Self { code, size }
    }
}

/// Number of symbols plus the reserved pseudo-symbol that keeps the all-ones
/// code word out of the table (Annex K.2).
const SYMBOL_COUNT: usize = 257;

/// The longest code a baseline table may carry, in bits.
const CODE_LENGTH_MAX: usize = 16;

/// Marks the end of a chain in the `others` links of Figure K.1.
const CHAIN_END: usize = usize::MAX;

/// Builds an optimal Huffman table for the given symbol frequencies, limited
/// to 16-bit codes, following Figures K.1–K.4 of T.81.
pub(crate) fn optimal_spec(counts: &[u32; 256]) -> HuffmanSpec {
    if counts.iter().all(|&c| c == 0) {
        // An unused table still has to be valid: one symbol, one bit.
        let mut spec = HuffmanSpec {
            bits: [0; 16],
            vals: [0; 256],
            len: 1,
        };
        spec.bits[0] = 1;
        return spec;
    }

    let code_sizes = code_sizes(counts);
    let bits = limit_code_lengths(&code_sizes);
    let spec = sort_symbols(&code_sizes, &bits);
    let counted: usize = spec.bits.iter().map(|&count| usize::from(count)).sum();
    assert_eq!(counted, spec.len);
    assert!(spec.len >= 1 && spec.len <= 256);
    spec
}

/// The unlimited code length of every symbol, the reserved one included
/// (Figure K.1). Zero means the symbol does not occur.
fn code_sizes(counts: &[u32; 256]) -> [u32; SYMBOL_COUNT] {
    let mut freq = [0u64; SYMBOL_COUNT];
    for (f, &c) in freq.iter_mut().zip(counts.iter()) {
        *f = u64::from(c);
    }
    freq[256] = 1;

    let mut code_size = [0u32; SYMBOL_COUNT];
    // T.81's OTHERS: the next symbol in the chain of a merged subtree.
    let mut others = [CHAIN_END; SYMBOL_COUNT];
    // Each merge leaves one symbol fewer with a non-zero frequency, so the
    // search for two of them fails within `SYMBOL_COUNT` iterations.
    let mut merged_all = false;
    for _ in 0..SYMBOL_COUNT {
        let Some((c1, c2)) = two_least_frequent(&freq) else {
            merged_all = true;
            break;
        };
        freq[c1] += freq[c2];
        freq[c2] = 0;
        let tail = deepen_chain(&mut code_size, &others, c1);
        others[tail] = c2;
        deepen_chain(&mut code_size, &others, c2);
    }
    assert!(merged_all);
    // The reserved symbol always takes part, so it has a code.
    assert!(code_size[256] > 0);
    code_size
}

/// The symbols with the least (V1) and the next least (V2) non-zero
/// frequency, or `None` once fewer than two remain. Ties go to the larger
/// symbol, so the reserved symbol 256 ends up deepest.
fn two_least_frequent(freq: &[u64; SYMBOL_COUNT]) -> Option<(usize, usize)> {
    let mut c1 = CHAIN_END;
    let mut v = u64::MAX;
    for (i, &f) in freq.iter().enumerate() {
        if f != 0 && f <= v {
            v = f;
            c1 = i;
        }
    }
    let mut c2 = CHAIN_END;
    v = u64::MAX;
    for (i, &f) in freq.iter().enumerate() {
        if f != 0 && f <= v && i != c1 {
            v = f;
            c2 = i;
        }
    }
    if c1 == CHAIN_END || c2 == CHAIN_END {
        return None;
    }
    assert_ne!(c1, c2);
    Some((c1, c2))
}

/// Adds one bit to the code size of every symbol in the chain that starts
/// at `start`, and returns the last symbol of the chain.
fn deepen_chain(
    code_size: &mut [u32; SYMBOL_COUNT],
    others: &[usize; SYMBOL_COUNT],
    start: usize,
) -> usize {
    let mut symbol = start;
    code_size[symbol] += 1;
    // A chain visits each symbol at most once.
    for _ in 1..SYMBOL_COUNT {
        if others[symbol] == CHAIN_END {
            return symbol;
        }
        symbol = others[symbol];
        code_size[symbol] += 1;
    }
    assert_eq!(others[symbol], CHAIN_END);
    symbol
}

/// Counts the codes of each length (Figure K.2), limits them to 16 bits
/// (Figure K.3) and drops the reserved code. Entry `i` of the result is the
/// number of codes of length `i`.
fn limit_code_lengths(code_sizes: &[u32; SYMBOL_COUNT]) -> [u32; SYMBOL_COUNT + 1] {
    // With 257 symbols no code can be longer than 256 bits.
    let mut bits = [0u32; SYMBOL_COUNT + 1];
    for &size in code_sizes {
        if size > 0 {
            bits[size as usize] += 1;
        }
    }

    for i in (CODE_LENGTH_MAX + 1..=SYMBOL_COUNT).rev() {
        // The code lengths of a full tree satisfy Kraft's equality, and
        // every step below preserves it; so the deepest level holds an even
        // number of codes, and with at most 257 codes some level at least
        // two above it is not empty.
        while bits[i] > 0 {
            assert!(bits[i] >= 2);
            let mut j = i - 2;
            while j > 1 && bits[j] == 0 {
                j -= 1;
            }
            assert!(bits[j] > 0);
            bits[i] -= 2;
            bits[i - 1] += 1;
            bits[j + 1] += 2;
            bits[j] -= 1;
        }
    }
    // Drop the reserved code, which is one of the longest.
    let mut i = CODE_LENGTH_MAX;
    while i > 0 && bits[i] == 0 {
        i -= 1;
    }
    if i > 0 {
        bits[i] -= 1;
    }
    assert!(bits[CODE_LENGTH_MAX + 1..].iter().all(|&count| count == 0));
    bits
}

/// Orders the symbols by code size (Figure K.4) into a table specification
/// with the code counts `bits`.
fn sort_symbols(code_sizes: &[u32; SYMBOL_COUNT], bits: &[u32; SYMBOL_COUNT + 1]) -> HuffmanSpec {
    let mut spec = HuffmanSpec {
        bits: [0; 16],
        vals: [0; 256],
        len: 0,
    };
    for (dst, &b) in spec.bits.iter_mut().zip(bits[1..=CODE_LENGTH_MAX].iter()) {
        *dst = b as u8;
    }
    let size_max = code_sizes.iter().copied().max().unwrap_or(0);
    for size in 1..=size_max {
        for (symbol, &code_size) in code_sizes[..256].iter().enumerate() {
            if code_size == size {
                spec.vals[spec.len] = symbol as u8;
                spec.len += 1;
            }
        }
    }
    spec
}
