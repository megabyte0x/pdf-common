//! The boolean entropy encoder of RFC 6386 section 7.3.

/// Encodes booleans with 8-bit probabilities.
#[derive(Debug)]
pub(crate) struct BoolEncoder {
    out: Vec<u8>,
    range: u32,
    bottom: u32,
    /// Shifts left before the next byte is complete.
    bit_count: i32,
}

impl BoolEncoder {
    pub(crate) fn with_capacity(bytes: usize) -> Self {
        Self {
            out: Vec::with_capacity(bytes),
            range: 255,
            bottom: 0,
            bit_count: 24,
        }
    }

    /// Propagates a carry into the bytes already written.
    #[cold]
    fn add_one(&mut self) {
        for byte in self.out.iter_mut().rev() {
            if *byte == 0xff {
                *byte = 0;
            } else {
                *byte += 1;
                return;
            }
        }
    }

    /// Writes `bit`, whose probability of being `false` is `prob / 256`.
    #[inline]
    pub(crate) fn write_bool(&mut self, prob: u8, bit: bool) {
        let split = 1 + (((self.range - 1) * u32::from(prob)) >> 8);
        if bit {
            self.bottom = self.bottom.wrapping_add(split);
            self.range -= split;
        } else {
            self.range = split;
        }
        let shift = self.range.leading_zeros().saturating_sub(24);
        // Bounded: at most seven normalising shifts.
        for _ in 0..shift {
            self.range <<= 1;
            if self.bottom & (1 << 31) != 0 {
                self.add_one();
            }
            self.bottom <<= 1;
            self.bit_count -= 1;
            if self.bit_count == 0 {
                self.out.push((self.bottom >> 24) as u8);
                self.bottom &= (1 << 24) - 1;
                self.bit_count = 8;
            }
        }
    }

    pub(crate) fn write_flag(&mut self, bit: bool) {
        self.write_bool(128, bit);
    }

    /// Writes an `n`-bit literal, most significant bit first.
    pub(crate) fn write_literal(&mut self, value: u32, n: u32) {
        debug_assert!(n <= 24 && value >> n == 0);
        for i in (0..n).rev() {
            self.write_flag((value >> i) & 1 == 1);
        }
    }

    /// Pads with zeros until every pending bit is in the output.
    pub(crate) fn finish(mut self) -> Vec<u8> {
        for _ in 0..32 {
            self.write_flag(false);
        }
        self.out
    }
}

/// Cost in 1/256 bit of coding `bit` with probability `prob` of false.
#[inline]
pub(crate) fn bit_cost(prob: u8, bit: bool) -> u32 {
    let p = if bit {
        256 - u32::from(prob)
    } else {
        u32::from(prob)
    };
    COST_TABLE.get().map_or(0, |t| t[p as usize])
}

static COST_TABLE: std::sync::OnceLock<[u32; 257]> = std::sync::OnceLock::new();

/// Initialises the cost table (idempotent).
pub(crate) fn init_costs() {
    COST_TABLE.get_or_init(|| {
        let mut t = [0u32; 257];
        for (p, slot) in t.iter_mut().enumerate().skip(1) {
            *slot = (-(p as f64 / 256.0).log2() * 256.0).round() as u32;
        }
        t[0] = t[1];
        t
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vp8::bool_decoder::BoolDecoder;

    #[test]
    fn round_trips_through_the_decoder() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for trial in 0..50 {
            let n = 1 + (next() % 5000) as usize;
            let items: Vec<(u8, bool)> = (0..n)
                .map(|_| {
                    let prob = 1 + (next() % 255) as u8;
                    let skew = next() % 256 < u64::from(prob);
                    let bit = if trial % 3 == 0 {
                        next() & 1 == 1
                    } else {
                        !skew
                    };
                    (prob, bit)
                })
                .collect();
            let mut e = BoolEncoder::with_capacity(16);
            for &(p, b) in &items {
                e.write_bool(p, b);
            }
            e.write_literal(0x5a5a, 16);
            let data = e.finish();
            let mut d = BoolDecoder::new(&data);
            for &(p, b) in &items {
                assert_eq!(d.read_bool(p), b);
            }
            assert_eq!(d.read_literal(16), 0x5a5a);
            assert!(!d.is_overrun());
        }
    }
}
