//! The boolean entropy decoder of RFC 6386 section 7.
//!
//! The per-symbol readers are `#[inline(always)]`: callers copy the decoder
//! into a local, and only full inlining keeps that copy in registers.
#![allow(clippy::inline_always)]

/// The bits of the window compared with the split.
const TOP_BYTE: u64 = 0xff << 56;

/// A probability prepared for decoding.
///
/// The split of section 7.3 is `1 + (((range - 1) * p) >> 8)`, the integer
/// part of `(range * p + 256 - p) / 256`. Computing that fraction
/// left-aligned in 64 bits has two benefits: its top byte lines up with the
/// window, and its leading zeros are the normalising shift. The range left
/// by `true`, `range - split`, is the integer part of
/// `(256 * range + 255 - (range * p + 256 - p)) / 256`.
///
/// Holds `p << 48` and, lower, `(256 - p) << 8`: storing both hides their
/// relation from the compiler, which would otherwise undo the rewriting
/// and lengthen the chain.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Prob(u64);

impl Prob {
    /// `prob / 256` is the probability of `false`.
    pub(crate) const fn new(prob: u8) -> Self {
        Self((prob as u64) << 48 | (256 - prob as u64) << 8)
    }

    /// `(range * p + 256 - p) << 48`, at most `(255 * 255 + 1) << 48`,
    /// plus less than `1 << 48`.
    #[inline(always)]
    fn scale(self, range: u64) -> u64 {
        debug_assert!((128..=255).contains(&range));
        // Multiplying the whole word avoids a mask; the product of its low
        // half stays below 1 << 25. Nothing wraps, as stated above.
        range
            .wrapping_mul(self.0)
            .wrapping_add((self.0 & 0x1_ff00) << 40)
    }

    /// The counterpart of [`Self::scale`] for the rest of the range. The
    /// ones below bit 48 absorb the surplus of `scaled`.
    #[inline(always)]
    fn complement(range: u64, scaled: u64) -> u64 {
        let whole = range << 56 | (u64::MAX >> 8);
        debug_assert!(whole > scaled);
        whole.wrapping_sub(scaled)
    }
}

/// Decodes booleans coded with 8-bit probabilities.
///
/// `value` keeps the undecoded bits left-aligned: its top eight bits are
/// compared with `split`. `count` is the number of valid bits beyond
/// those eight; it goes negative when the window needs refilling. Reading
/// past the end supplies zero bits and is reported by
/// [`BoolDecoder::is_overrun`].
#[derive(Clone, Debug)]
pub(crate) struct BoolDecoder<'a> {
    data: &'a [u8],
    pos: usize,
    value: u64,
    count: i32,
    /// 128..=255 between reads.
    range: u64,
}

impl<'a> BoolDecoder<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        let mut d = Self {
            data,
            pos: 0,
            value: 0,
            count: -8,
            range: 255,
        };
        d.fill();
        d
    }

    #[inline(always)]
    fn fill(&mut self) {
        let valid = (self.count + 8) as u32;
        debug_assert!(valid < 64);
        if let Some(bytes) = self.data.get(self.pos..).and_then(<[u8]>::first_chunk::<8>) {
            // Bytes past the counted ones are loaded again, at the same
            // bit positions, by the next fill: OR-ing them is idempotent,
            // and arithmetic on the top bits never borrows from them.
            self.value |= u64::from_be_bytes(*bytes) >> valid;
            let take = (64 - valid) / 8;
            self.pos += take as usize;
            self.count += 8 * take as i32;
        } else {
            // By value: a reference to `self` handed to an outlined call
            // would pin the decoder state of the hot loops to memory.
            let (value, pos, count) = fill_slow(self.data, self.pos, self.value, self.count);
            self.value = value;
            self.pos = pos;
            self.count = count;
        }
    }

    /// Reads one boolean whose probability of being `false` is `prob / 256`.
    #[inline(always)]
    pub(crate) fn read_bool(&mut self, prob: u8) -> bool {
        self.read(Prob::new(prob))
    }

    /// Reads one boolean.
    ///
    /// Every decode depends on the range left by the previous one, so the
    /// latency of this chain bounds the whole lossy decoder. See [`Prob`]
    /// for the arithmetic that keeps it to a multiply-add, two shifts and,
    /// for `true`, a subtraction.
    #[inline(always)]
    pub(crate) fn read(&mut self, prob: Prob) -> bool {
        if self.count < 0 {
            self.fill();
        }
        let scaled = prob.scale(self.range);
        let big_split = scaled & TOP_BYTE;
        if self.value >= big_split {
            self.value -= big_split;
            self.normalise(Prob::complement(self.range, scaled));
            true
        } else {
            self.normalise(scaled);
            false
        }
    }

    /// [`Self::read`] without a branch on the outcome, for decisions too
    /// even to predict. Returns 0 or 1.
    #[inline(always)]
    pub(crate) fn read_bit(&mut self, prob: Prob) -> u32 {
        if self.count < 0 {
            self.fill();
        }
        let scaled = prob.scale(self.range);
        let big_split = scaled & TOP_BYTE;
        let bit = self.value >= big_split;
        self.value -= if bit { big_split } else { 0 };
        let complement = Prob::complement(self.range, scaled);
        self.normalise(if bit { complement } else { scaled });
        u32::from(bit)
    }

    /// Takes the top byte of `scaled` as the new range and shifts in bits
    /// until it is at least 128 again.
    #[inline(always)]
    fn normalise(&mut self, scaled: u64) {
        debug_assert!(scaled >> 56 >= 1);
        let shift = scaled.leading_zeros();
        debug_assert!(shift <= 7);
        self.range = (scaled >> 56) << shift;
        self.value <<= shift;
        self.count -= shift as i32;
    }

    /// Reads a sign with probability one half and applies it to
    /// `magnitude`: negative when the flag is set. Branch-free, as signs
    /// are unpredictable. Must not be the first read of a partition: only
    /// then can the range be 255, whose half does not need normalising.
    #[inline(always)]
    pub(crate) fn read_with_sign(&mut self, magnitude: i32) -> i32 {
        debug_assert!((128..255).contains(&self.range));
        if self.count < 0 {
            self.fill();
        }
        // The split is half the range, rounded up; doubling whichever half
        // was chosen normalises it.
        let doubled = (self.range + 1) & !1;
        let big_split = doubled << 55;
        let negative = self.value >= big_split;
        self.range = if negative { self.range & !1 } else { doubled };
        self.value = (self.value - if negative { big_split } else { 0 }) << 1;
        self.count -= 1;
        let mask = -i32::from(negative);
        (magnitude ^ mask) - mask
    }

    /// Reads a boolean with probability one half.
    #[inline]
    pub(crate) fn read_flag(&mut self) -> bool {
        self.read_bool(128)
    }

    /// Reads an `n`-bit unsigned literal, most significant bit first.
    pub(crate) fn read_literal(&mut self, n: u32) -> u32 {
        debug_assert!(n <= 24);
        let mut v = 0;
        for _ in 0..n {
            v = (v << 1) | u32::from(self.read_flag());
        }
        v
    }

    /// Reads an `n`-bit magnitude followed by a sign flag.
    pub(crate) fn read_signed(&mut self, n: u32) -> i32 {
        let magnitude = self.read_literal(n) as i32;
        if self.read_flag() {
            -magnitude
        } else {
            magnitude
        }
    }

    /// Reads an optional signed value: a presence flag, then
    /// [`BoolDecoder::read_signed`].
    pub(crate) fn read_optional_signed(&mut self, n: u32) -> i32 {
        if self.read_flag() {
            self.read_signed(n)
        } else {
            0
        }
    }

    /// True once decoding depended on bits past the end of the data.
    pub(crate) fn is_overrun(&self) -> bool {
        let loaded_bits = (self.pos as u64) * 8;
        let consumed_bits = loaded_bits - (self.count + 8).max(0) as u64;
        consumed_bits > (self.data.len() as u64) * 8 + 16
    }
}

/// Loads the last bytes one at a time and zeros past the end. Returns the
/// new `(value, pos, count)`.
#[cold]
#[inline(never)]
fn fill_slow(data: &[u8], mut pos: usize, mut value: u64, mut count: i32) -> (u64, usize, i32) {
    let mut valid = (count + 8) as u32;
    // Bounded: each step adds eight bits to a 64-bit window.
    while valid <= 56 {
        if let Some(&byte) = data.get(pos) {
            value |= u64::from(byte) << (56 - valid);
        }
        pos += 1;
        valid += 8;
        count += 8;
    }
    debug_assert!(count >= 48);
    (value, pos, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Section 7.3 of the RFC, transcribed: one bit at a time.
    struct Reference<'a> {
        data: &'a [u8],
        pos: usize,
        value: u32,
        range: u32,
        bit_count: u32,
    }

    impl<'a> Reference<'a> {
        fn new(data: &'a [u8]) -> Self {
            let at = |i: usize| u32::from(data.get(i).copied().unwrap_or(0));
            Self {
                data,
                pos: 2,
                value: at(0) << 8 | at(1),
                range: 255,
                bit_count: 0,
            }
        }

        fn read(&mut self, prob: u8) -> bool {
            let split = 1 + (((self.range - 1) * u32::from(prob)) >> 8);
            let bit = self.value >= split << 8;
            if bit {
                self.range -= split;
                self.value -= split << 8;
            } else {
                self.range = split;
            }
            while self.range < 128 {
                self.value <<= 1;
                self.range <<= 1;
                self.bit_count += 1;
                if self.bit_count == 8 {
                    self.bit_count = 0;
                    self.value |= u32::from(self.data.get(self.pos).copied().unwrap_or(0));
                    self.pos += 1;
                }
            }
            bit
        }
    }

    #[test]
    fn every_reader_matches_the_rfc_decoder() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for trial in 0..200usize {
            let mut data: Vec<u8> = (0..trial).map(|_| next() as u8).collect();
            if let Some(first) = data.first_mut() {
                // An encoder never starts with 255: the value would not be
                // below the range. The RFC decoder then carries an extra
                // bit that the 64-bit window drops, so results differ.
                *first = (*first).min(254);
            }
            let mut fast = BoolDecoder::new(&data);
            let mut slow = Reference::new(&data);
            // Runs past the end of the data, where zeros are supplied.
            for step in 0..trial * 10 + 20 {
                let prob = next() as u8;
                let prepared = Prob::new(prob);
                match next() % 3 {
                    0 => assert_eq!(fast.read_bool(prob), slow.read(prob), "step {step}"),
                    2 if step > 0 => {
                        let expected = if slow.read(128) { -5 } else { 5 };
                        assert_eq!(fast.read_with_sign(5), expected, "step {step}");
                    }
                    _ => {
                        let bit = fast.read_bit(prepared) == 1;
                        assert_eq!(bit, slow.read(prob), "step {step}");
                    }
                }
            }
        }
    }
}
