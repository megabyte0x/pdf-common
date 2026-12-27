//! Prefix code construction and serialisation for the VP8L encoder
//! (section 6.2.1 of the lossless bitstream specification, inverted).

use super::bit_writer::BitWriter;
use super::{CODE_LENGTH_MAX, CODE_LENGTH_ORDER, NUM_CODE_LENGTH_CODES};

/// Longest code of the code-length code (3-bit lengths).
const CL_LENGTH_MAX: u32 = 7;

/// A canonical prefix code ready for writing symbols.
#[derive(Clone, Debug, Default)]
pub(crate) struct PrefixCode {
    /// Code length per symbol, as transmitted (0 = unused).
    pub lengths: Vec<u8>,
    /// Bits actually written per symbol: the length, or 0 for every
    /// symbol of a code with a single used symbol.
    bits: Vec<u8>,
    /// Bit-reversed canonical codes, ready for an LSB-first writer.
    codes: Vec<u16>,
}

impl PrefixCode {
    /// Builds a length-limited code for `histogram`.
    pub(crate) fn from_histogram(histogram: &[u32], limit: u32) -> Self {
        let mut lengths = vec![0u8; histogram.len()];
        code_lengths(histogram, limit, &mut lengths);
        Self::from_lengths(lengths)
    }

    pub(crate) fn from_lengths(lengths: Vec<u8>) -> Self {
        let used = lengths.iter().filter(|&&l| l > 0).count();
        let mut counts = [0u16; CODE_LENGTH_MAX + 1];
        for &l in &lengths {
            counts[usize::from(l)] += 1;
        }
        counts[0] = 0;
        let mut next = [0u16; CODE_LENGTH_MAX + 2];
        let mut code = 0u16;
        for len in 1..=CODE_LENGTH_MAX {
            code = (code + counts[len - 1]) << 1;
            next[len] = code;
        }
        let mut codes = vec![0u16; lengths.len()];
        for (symbol, &l) in lengths.iter().enumerate() {
            if l > 0 {
                let c = next[usize::from(l)];
                next[usize::from(l)] += 1;
                codes[symbol] = (u32::from(c).reverse_bits() >> (32 - u32::from(l))) as u16;
            }
        }
        let bits = if used <= 1 {
            vec![0; lengths.len()]
        } else {
            lengths.clone()
        };
        Self {
            lengths,
            bits,
            codes,
        }
    }

    /// Writes one symbol.
    #[inline]
    pub(crate) fn write(&self, bw: &mut BitWriter, symbol: usize) {
        bw.write(u32::from(self.codes[symbol]), u32::from(self.bits[symbol]));
    }

    /// Bits a symbol costs.
    #[inline]
    pub(crate) fn cost(&self, symbol: usize) -> u32 {
        u32::from(self.bits[symbol])
    }

    /// Serialises the code (simple form when possible).
    pub(crate) fn write_header(&self, bw: &mut BitWriter) {
        let used: Vec<usize> = (0..self.lengths.len())
            .filter(|&s| self.lengths[s] > 0)
            .collect();
        if used.len() <= 2 && used.iter().all(|&s| s < 256) {
            write_simple(bw, &used);
        } else {
            write_normal(bw, &self.lengths);
        }
    }
}

fn write_simple(bw: &mut BitWriter, used: &[usize]) {
    bw.write(1, 1);
    let symbols: &[usize] = if used.is_empty() { &[0] } else { used };
    bw.write(symbols.len() as u32 - 1, 1);
    let first = symbols[0] as u32;
    if first < 2 {
        bw.write(0, 1);
        bw.write(first, 1);
    } else {
        bw.write(1, 1);
        bw.write(first, 8);
    }
    if let Some(&second) = symbols.get(1) {
        bw.write(second as u32, 8);
    }
}

/// Run-length tokens of a length sequence: (symbol 0..=18, extra bits).
fn tokenize(lengths: &[u8]) -> Vec<(u8, u8)> {
    let mut tokens = Vec::with_capacity(lengths.len());
    let mut previous = 8u8;
    let mut i = 0;
    while i < lengths.len() {
        let value = lengths[i];
        let mut run = 1;
        while i + run < lengths.len() && lengths[i + run] == value {
            run += 1;
        }
        i += run;
        if value == 0 {
            while run > 0 {
                if run >= 11 {
                    let n = run.min(138);
                    tokens.push((18, (n - 11) as u8));
                    run -= n;
                } else if run >= 3 {
                    tokens.push((17, (run - 3) as u8));
                    run = 0;
                } else {
                    tokens.push((0, 0));
                    run -= 1;
                }
            }
            continue;
        }
        if value != previous {
            tokens.push((value, 0));
            run -= 1;
            previous = value;
        }
        while run > 0 {
            if run >= 3 {
                let n = run.min(6);
                tokens.push((16, (n - 3) as u8));
                run -= n;
            } else {
                tokens.push((value, 0));
                run -= 1;
            }
        }
    }
    tokens
}

fn write_normal(bw: &mut BitWriter, lengths: &[u8]) {
    let mut tokens = tokenize(lengths);
    let total_tokens = tokens.len();
    // Trailing zero-length tokens need not be sent: max_symbol stops early.
    let mut keep = total_tokens;
    while keep > 0 && matches!(tokens[keep - 1].0, 0 | 17 | 18) {
        keep -= 1;
    }
    let keep = keep.max(2);
    let trimmed = keep < total_tokens;
    tokens.truncate(keep);
    let mut histogram = [0u32; NUM_CODE_LENGTH_CODES];
    for &(symbol, _) in &tokens {
        histogram[usize::from(symbol)] += 1;
    }
    let cl = PrefixCode::from_histogram(&histogram, CL_LENGTH_MAX);
    let mut num_codes = NUM_CODE_LENGTH_CODES;
    while num_codes > 4 && cl.lengths[CODE_LENGTH_ORDER[num_codes - 1]] == 0 {
        num_codes -= 1;
    }
    bw.write(0, 1);
    bw.write(num_codes as u32 - 4, 4);
    for &slot in &CODE_LENGTH_ORDER[..num_codes] {
        bw.write(u32::from(cl.lengths[slot]), 3);
    }
    if trimmed {
        let value = keep as u32 - 2;
        let k = (0..8u32).find(|k| value < 1 << (2 + 2 * k)).unwrap_or(7);
        bw.write(1, 1);
        bw.write(k, 3);
        bw.write(value, 2 + 2 * k);
    } else {
        bw.write(0, 1);
    }
    for &(symbol, extra) in &tokens {
        cl.write(bw, usize::from(symbol));
        match symbol {
            16 => bw.write(u32::from(extra), 2),
            17 => bw.write(u32::from(extra), 3),
            18 => bw.write(u32::from(extra), 7),
            _ => {}
        }
    }
}

/// Length-limited Huffman code lengths for `histogram` into `out`.
/// Lengths are first computed exactly; while the longest exceeds `limit`
/// small counts are raised and the code rebuilt.
pub(crate) fn code_lengths(histogram: &[u32], limit: u32, out: &mut [u8]) {
    assert_eq!(histogram.len(), out.len());
    out.fill(0);
    let mut leaves: Vec<(u32, u32)> = histogram
        .iter()
        .enumerate()
        .filter(|&(_, &c)| c > 0)
        .map(|(s, &c)| (c, s as u32))
        .collect();
    match leaves.len() {
        0 => return,
        1 => {
            out[leaves[0].1 as usize] = 1;
            return;
        }
        _ => {}
    }
    leaves.sort_unstable();
    let mut floor = 1u32;
    for _ in 0..32 {
        let counts: Vec<u32> = leaves.iter().map(|&(c, _)| c.max(floor)).collect();
        let depths = huffman_depths(&counts);
        if depths.iter().all(|&d| u32::from(d) <= limit) {
            for (&(_, symbol), &d) in leaves.iter().zip(&depths) {
                out[symbol as usize] = d;
            }
            return;
        }
        floor = floor.saturating_mul(2);
    }
    unreachable!("raising counts always yields a balanced code");
}

/// Depths of the Huffman tree for `counts`, sorted ascending.
fn huffman_depths(counts: &[u32]) -> Vec<u8> {
    let n = counts.len();
    debug_assert!(n >= 2 && counts.windows(2).all(|w| w[0] <= w[1]));
    // Two-queue construction: leaves 0..n, internal nodes n..2n-1.
    let mut weight: Vec<u64> = counts.iter().map(|&c| u64::from(c)).collect();
    weight.reserve(n - 1);
    let mut parent = vec![0usize; 2 * n - 1];
    let (mut leaf, mut node) = (0usize, n);
    let take = |weight: &Vec<u64>, leaf: &mut usize, node: &mut usize| -> usize {
        let end = weight.len();
        if *leaf < n && (*node >= end || weight[*leaf] <= weight[*node]) {
            *leaf += 1;
            *leaf - 1
        } else {
            *node += 1;
            *node - 1
        }
    };
    for _ in 0..n - 1 {
        let a = take(&weight, &mut leaf, &mut node);
        let b = take(&weight, &mut leaf, &mut node);
        let id = weight.len();
        weight.push(weight[a] + weight[b]);
        parent[a] = id;
        parent[b] = id;
    }
    let root = 2 * n - 2;
    let mut depth = vec![0u8; 2 * n - 1];
    for id in (0..root).rev() {
        depth[id] = depth[parent[id]].saturating_add(1);
    }
    depth.truncate(n);
    depth
}

/// Shannon estimate, in bits, of coding `histogram` with an ideal code.
pub(crate) fn entropy_bits(histogram: &[u32]) -> f64 {
    let mut total = 0u64;
    let mut sum = 0.0f64;
    for &c in histogram {
        if c > 0 {
            total += u64::from(c);
            sum += f64::from(c) * fast_log2(c);
        }
    }
    if total == 0 {
        return 0.0;
    }
    let t = total as f64;
    t * t.log2() - sum
}

/// `log2(v)` with a table for small values.
#[inline]
pub(crate) fn fast_log2(v: u32) -> f64 {
    const N: usize = 256;
    static TABLE: std::sync::OnceLock<[f64; N]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut t = [0.0; N];
        for (i, slot) in t.iter_mut().enumerate().skip(1) {
            *slot = (i as f64).log2();
        }
        t
    });
    if (v as usize) < N {
        table[v as usize]
    } else {
        f64::from(v).log2()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vp8l::bit_reader::BitReader;
    use crate::vp8l::huffman::{HuffmanTable, read_code_lengths};

    fn round_trip(histogram: &[u32]) {
        let code = PrefixCode::from_histogram(histogram, 15);
        assert!(code.lengths.iter().all(|&l| l <= 15));
        let mut bw = BitWriter::default();
        code.write_header(&mut bw);
        let symbols: Vec<usize> = (0..histogram.len()).filter(|&s| histogram[s] > 0).collect();
        for &s in symbols.iter().chain(symbols.iter().rev()) {
            code.write(&mut bw, s);
        }
        bw.write(0x2a, 7);
        let data = bw.finish();
        let mut br = BitReader::new(&data);
        let mut lengths = Vec::new();
        read_code_lengths(&mut br, histogram.len(), &mut lengths).unwrap_or_else(|e| panic!("{e}"));
        let table = HuffmanTable::from_lengths(&lengths)
            .or_else(|_| HuffmanTable::from_lengths(&[1]))
            .unwrap_or_else(|e| panic!("{e}"));
        for &s in symbols.iter().chain(symbols.iter().rev()) {
            br.refill();
            assert_eq!(table.decode(&mut br) as usize, s);
        }
        assert_eq!(br.read(7), 0x2a);
    }

    #[test]
    fn codes_round_trip_through_the_decoder() {
        round_trip(&[0, 0, 5, 0]);
        round_trip(&[3, 0, 5, 0]);
        let mut h = vec![0u32; 280];
        h[270] = 4;
        round_trip(&h);
        h[3] = 9;
        h[279] = 1;
        round_trip(&h);
        // Skewed counts force the length limit.
        let fib: Vec<u32> = (0..40)
            .scan((1u32, 1u32), |s, _| {
                let v = s.0;
                *s = (s.1, s.0.saturating_add(s.1));
                Some(v)
            })
            .collect();
        round_trip(&fib);
        let flat: Vec<u32> = (0..2328).map(|i| (i % 7) as u32).collect();
        round_trip(&flat);
        let mut sparse = vec![0u32; 256];
        sparse[0] = 1000;
        sparse[255] = 1;
        sparse[128] = 3;
        round_trip(&sparse);
    }

    #[test]
    fn tokens_expand_to_the_lengths() {
        let lengths: Vec<u8> = [
            vec![0; 200],
            vec![8; 13],
            vec![3; 2],
            vec![0; 4],
            vec![8; 7],
        ]
        .concat();
        let mut expanded = Vec::new();
        let mut previous = 8u8;
        for (symbol, extra) in tokenize(&lengths) {
            match symbol {
                16 => expanded.extend(std::iter::repeat_n(previous, 3 + usize::from(extra))),
                17 => expanded.extend(std::iter::repeat_n(0, 3 + usize::from(extra))),
                18 => expanded.extend(std::iter::repeat_n(0, 11 + usize::from(extra))),
                v => {
                    expanded.push(v);
                    if v != 0 {
                        previous = v;
                    }
                }
            }
        }
        assert_eq!(expanded, lengths);
    }
}
