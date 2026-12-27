//! Deterministic inputs for the unit tests.

/// xorshift64 generator.
pub(crate) struct Rng(u64);

impl Rng {
    /// Seeds the generator (zero is replaced by a fixed constant).
    pub(crate) const fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    /// Next 64 random bits.
    pub(crate) const fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// Uniform-ish value in `0..n` (`n > 0`).
    pub(crate) const fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// `len` random bytes.
    pub(crate) fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| (self.next() >> 24) as u8).collect()
    }
}

/// Words from a small vocabulary, separated by spaces and newlines.
pub(crate) fn text(rng: &mut Rng, len: usize) -> Vec<u8> {
    const WORDS: [&str; 12] = [
        "the",
        "stream",
        "object",
        "page",
        "font",
        "0 0 1 rg",
        "BT",
        "ET",
        "Tj",
        "q",
        "Q",
        "compression",
    ];
    let mut out = Vec::with_capacity(len + 16);
    while out.len() < len {
        out.extend_from_slice(WORDS[rng.below(WORDS.len())].as_bytes());
        out.push(if rng.below(9) == 0 { b'\n' } else { b' ' });
    }
    out.truncate(len);
    out
}

/// Bytes with Fibonacci-like frequencies, so that Huffman codes reach the
/// maximum length (and decoding goes through subtables).
pub(crate) fn skewed(rng: &mut Rng, len: usize) -> Vec<u8> {
    let mut weights = vec![1u64, 1];
    while weights.len() < 30 {
        let n = weights.len();
        weights.push(weights[n - 1] + weights[n - 2]);
    }
    let total: u64 = weights.iter().sum();
    (0..len)
        .map(|_| {
            let mut x = rng.next() % total;
            let mut symbol = 0;
            while x >= weights[symbol] {
                x -= weights[symbol];
                symbol += 1;
            }
            (symbol as u8).wrapping_mul(7)
        })
        .collect()
}

/// A mix of every kind of input above, with long runs and repeats far
/// apart, whose statistics change along the way (so blocks get split).
pub(crate) fn mixed(rng: &mut Rng, len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 70_000);
    while out.len() < len {
        let piece = 1 + rng.below(40_000);
        match rng.below(6) {
            0 => out.extend(rng.bytes(piece)),
            1 => out.extend(text(rng, piece)),
            2 => out.extend(skewed(rng, piece)),
            3 => out.resize(out.len() + piece, rng.next() as u8),
            4 if out.len() > 40_000 => {
                // Repeat something up to 32 KiB back.
                let back = 1 + rng.below(32_768);
                let start = out.len() - back;
                for i in 0..piece.min(1_000) {
                    out.push(out[start + i % back]);
                }
            }
            _ => {
                let period = 1 + rng.below(20);
                let unit = rng.bytes(period);
                for i in 0..piece {
                    out.push(unit[i % period]);
                }
            }
        }
    }
    out.truncate(len);
    out
}

/// Lengths worth testing: tiny, around the parsers' thresholds, odd.
#[cfg(target_arch = "x86_64")]
pub(crate) const LENGTHS: [usize; 22] = [
    0, 1, 2, 3, 4, 7, 8, 15, 16, 17, 31, 33, 255, 1_001, 16_383, 16_384, 16_385, 65_537, 70_001,
    131_073, 262_147, 300_001,
];
