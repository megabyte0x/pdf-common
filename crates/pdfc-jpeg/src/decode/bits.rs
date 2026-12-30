//! Bit reader for entropy-coded segments (T.81 F.2.2.5): removes the
//! stuffed zero byte after each `FF`, stops in front of markers and then
//! supplies zero bits, so decoding never reads out of bounds.

/// Reads entropy-coded data most significant bit first.
pub(crate) struct BitReader<'a> {
    data: &'a [u8],
    /// Next byte to load into `acc`.
    position: usize,
    /// Bits not yet consumed, left-aligned. Bits past `count` are either
    /// zero or copies of the bytes at `position..`.
    acc: u64,
    /// Valid bits in `acc`.
    count: u32,
    /// Zero bytes supplied after a marker or the end of data since the last
    /// reset (saturating).
    padding_bytes: u32,
    /// Whether loading stopped at a marker; `position` is then on its `FF`.
    marker_hit: bool,
}

/// Bits a [`BitReader::refill`] guarantees: a Huffman code (16 bits at
/// most) plus the value bits that follow it (16 at most).
pub(crate) const REFILL_BITS: u32 = 32;

/// Mask with the top bit of every byte set.
const HIGH_BITS: u64 = 0x8080_8080_8080_8080;
const LOW_BITS: u64 = 0x0101_0101_0101_0101;

/// Whether any byte of `word` is `FF`.
#[inline(always)]
fn has_ff_byte(word: u64) -> bool {
    let inverted = !word;
    (inverted.wrapping_sub(LOW_BITS) & word & HIGH_BITS) != 0
}

impl<'a> BitReader<'a> {
    /// A reader for the entropy-coded data starting at `position`.
    pub(crate) fn new(data: &'a [u8], position: usize) -> Self {
        assert!(position <= data.len());
        Self {
            data,
            position,
            acc: 0,
            count: 0,
            padding_bytes: 0,
            marker_hit: false,
        }
    }

    /// Makes at least [`REFILL_BITS`] bits available, with zero padding
    /// past a marker. When it loads, it tops `acc` up to at least 57 bits,
    /// so most calls return at once.
    #[inline(always)]
    pub(crate) fn refill(&mut self) {
        if self.count >= REFILL_BITS {
            return;
        }
        if let Some(bytes) = self.data.get(self.position..self.position + 8) {
            let mut word = [0u8; 8];
            word.copy_from_slice(bytes);
            let word = u64::from_be_bytes(word);
            if !has_ff_byte(word) {
                self.acc |= word >> self.count;
                let loaded = (64 - self.count) >> 3;
                self.position += loaded as usize;
                self.count += loaded * 8;
                debug_assert!(self.count > 56 && self.count <= 64);
                return;
            }
        }
        self.refill_bytewise();
    }

    #[inline(never)]
    fn refill_bytewise(&mut self) {
        // Each pass adds 8 bits or skips a fill byte, so the loop ends
        // within 8 passes plus the remaining data.
        while self.count <= 56 {
            let byte = if self.marker_hit {
                None
            } else {
                self.next_data_byte()
            };
            match byte {
                Some(byte) => self.acc |= u64::from(byte) << (56 - self.count),
                None => self.padding_bytes = self.padding_bytes.saturating_add(1),
            }
            self.count += 8;
        }
    }

    /// The next data byte, undoing byte stuffing; `None` at a marker or the
    /// end of data.
    fn next_data_byte(&mut self) -> Option<u8> {
        loop {
            let byte = *self.data.get(self.position)?;
            if byte != 0xFF {
                self.position += 1;
                return Some(byte);
            }
            match self.data.get(self.position + 1) {
                Some(0x00) => {
                    self.position += 2;
                    return Some(0xFF);
                }
                // A fill byte in front of a marker.
                Some(0xFF) => self.position += 1,
                _ => {
                    self.marker_hit = true;
                    return None;
                }
            }
        }
    }

    /// The next `n` bits (1..=32) without consuming them.
    #[inline(always)]
    pub(crate) fn peek(&self, n: u32) -> u32 {
        debug_assert!((1..=32).contains(&n));
        (self.acc >> (64 - n)) as u32
    }

    /// Drops `n` bits; the caller has made sure they were loaded.
    #[inline(always)]
    pub(crate) fn consume(&mut self, n: u32) {
        debug_assert!(n <= self.count && n < 64);
        self.acc <<= n;
        self.count -= n;
    }

    /// Reads `n` bits (0..=16); the caller has made sure they were loaded.
    #[inline(always)]
    pub(crate) fn bits(&mut self, n: u32) -> u32 {
        debug_assert!(n <= 16);
        if n == 0 {
            return 0;
        }
        let value = self.peek(n);
        self.consume(n);
        value
    }

    /// Reads one bit, refilling as needed.
    #[inline(always)]
    pub(crate) fn bit(&mut self) -> u32 {
        if self.count == 0 {
            self.refill();
        }
        self.bits(1)
    }

    /// Whether zero padding past a marker or the end of the data has been
    /// consumed, which a well-formed stream never needs.
    pub(crate) fn overrun(&self) -> bool {
        u64::from(self.padding_bytes) * 8 > u64::from(self.count)
    }

    /// Drops the buffered bits and finds the next marker at or after the
    /// read position. Returns the marker and whether data bytes had to be
    /// skipped to reach it, or `None` at the end of the data. The reader is
    /// left on the marker's `FF`.
    pub(crate) fn seek_marker(&mut self) -> Option<(u8, bool)> {
        self.acc = 0;
        self.count = 0;
        self.padding_bytes = 0;
        self.marker_hit = false;
        let (at, marker) = next_marker(self.data, self.position)?;
        let skipped = at > self.position;
        self.position = at;
        Some((marker, skipped))
    }

    /// Steps over the two marker bytes the reader is on; for use after
    /// [`BitReader::seek_marker`].
    pub(crate) fn skip_marker(&mut self) {
        assert!(self.position + 2 <= self.data.len());
        assert_eq!(self.data[self.position], 0xFF);
        self.position += 2;
    }

    /// The place in the data of the next bit: its byte, and its number from
    /// the top of that byte.
    pub(crate) fn place(&self) -> (usize, u32) {
        let real = self.count.saturating_sub(self.padding_bytes * 8);
        let mut at = self.position;
        for _ in 0..real.div_ceil(8) {
            at -= 1;
            // A stuffed zero goes with the byte before it.
            if self.data[at] == 0 && at > 0 && self.data[at - 1] == 0xFF {
                at -= 1;
            }
        }
        (at, real.wrapping_neg() % 8)
    }

    /// Where the marker is that comes next, if no more than the padding of a
    /// byte is left before it.
    pub(crate) fn at_marker(&mut self) -> Option<usize> {
        let (at, bit) = self.place();
        let mut at = at + usize::from(bit > 0);
        if bit > 0 && self.data[at - 1] == 0xFF {
            at += 1;
        }
        let marker = *self.data.get(at + 1)?;
        (self.data[at] == 0xFF && !matches!(marker, 0 | 0xFF)).then_some(at)
    }

    /// The byte position from which marker parsing can continue.
    pub(crate) fn position(&self) -> usize {
        self.position
    }
}

/// Finds the next marker (`FF` followed by neither `00` nor `FF`) at or
/// after `from`; returns the offset of its `FF` and the marker code.
pub(crate) fn next_marker(data: &[u8], from: usize) -> Option<(usize, u8)> {
    let mut at = from;
    while at + 1 < data.len() {
        let relative = data.get(at..)?.iter().position(|&b| b == 0xFF)?;
        at += relative;
        match data.get(at + 1) {
            Some(0x00 | 0xFF) => at += 1,
            Some(&marker) => return Some((at, marker)),
            None => return None,
        }
    }
    None
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn removes_stuffing_and_pads_at_markers() {
        let data = [0xAB, 0xFF, 0x00, 0x12, 0xFF, 0xD9, 0x34];
        let mut reader = BitReader::new(&data, 0);
        reader.refill();
        assert_eq!(reader.bits(8), 0xAB);
        assert_eq!(reader.bits(8), 0xFF);
        assert_eq!(reader.bits(8), 0x12);
        assert!(!reader.overrun());
        assert_eq!(reader.bits(8), 0);
        assert!(reader.overrun());
        assert_eq!(reader.position(), 4);
        assert_eq!(reader.seek_marker(), Some((0xD9, false)));
    }

    #[test]
    fn fast_and_bytewise_refills_agree() {
        let data: Vec<u8> = (0..64u8).map(|i| i.wrapping_mul(37).min(0xFE)).collect();
        let mut reader = BitReader::new(&data, 0);
        let mut bits = Vec::new();
        for n in (1..=16).cycle().take(40) {
            reader.refill();
            bits.push((n, reader.bits(n)));
        }
        let mut position = 0usize;
        for (n, value) in bits {
            let mut expected = 0u32;
            for _ in 0..n {
                let byte = data.get(position / 8).copied().unwrap_or(0);
                expected = (expected << 1) | u32::from(byte >> (7 - position % 8) & 1);
                position += 1;
            }
            assert_eq!(value, expected);
        }
    }

    #[test]
    fn finds_markers() {
        assert_eq!(
            next_marker(&[0, 0xFF, 0, 0xFF, 0xFF, 0xD0], 0),
            Some((4, 0xD0))
        );
        assert_eq!(next_marker(&[0xFF], 0), None);
        assert_eq!(next_marker(&[], 0), None);
    }
}
