//! Least-significant-bit-first reader for VP8L bitstreams.

/// Reads bits LSB-first from a byte slice. Reading past the end yields
/// zero bits and is reported by [`BitReader::is_overrun`]; callers check
/// it at structure boundaries, so a truncated stream is always detected
/// before its data is trusted.
#[derive(Debug, Clone)]
pub(crate) struct BitReader<'a> {
    data: &'a [u8],
    /// Next byte to load (may run past `data.len()` while padding).
    pos: usize,
    /// Buffered bits, next bit in the least significant position.
    buf: u64,
    /// Number of valid bits in `buf`.
    nbits: u32,
}

impl<'a> BitReader<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        let mut r = Self {
            data,
            pos: 0,
            buf: 0,
            nbits: 0,
        };
        r.refill();
        r
    }

    /// Tops the buffer up to at least 56 bits.
    #[inline]
    pub(crate) fn refill(&mut self) {
        if let Some(bytes) = self.data.get(self.pos..self.pos + 8) {
            let mut word = [0u8; 8];
            word.copy_from_slice(bytes);
            // Bytes beyond the ones counted below are loaded again, at the
            // same positions, by the next refill; OR-ing them twice is
            // harmless because they are identical.
            self.buf |= u64::from_le_bytes(word) << self.nbits;
            let take = (63 - self.nbits) >> 3;
            self.pos += take as usize;
            self.nbits += take * 8;
        } else {
            self.refill_slow();
        }
        debug_assert!(self.nbits >= 56);
    }

    #[cold]
    fn refill_slow(&mut self) {
        while self.nbits <= 56 {
            let byte = self.data.get(self.pos).copied().unwrap_or(0);
            self.buf |= u64::from(byte) << self.nbits;
            self.pos += 1;
            self.nbits += 8;
        }
    }

    /// The next `n` bits without consuming them (`n <= 32`).
    #[inline]
    pub(crate) fn peek(&self, n: u32) -> u32 {
        debug_assert!(n <= 32);
        (self.buf & ((1u64 << n) - 1)) as u32
    }

    /// The whole buffer, for table lookups.
    #[inline]
    pub(crate) fn peek_all(&self) -> u64 {
        self.buf
    }

    /// Number of bits available without a refill.
    #[inline]
    pub(crate) fn available(&self) -> u32 {
        self.nbits
    }

    /// Drops `n` bits that were peeked (`n <= available`).
    #[inline]
    pub(crate) fn consume(&mut self, n: u32) {
        debug_assert!(n <= self.nbits);
        self.buf >>= n;
        self.nbits -= n;
    }

    /// Reads `n` bits (`n <= 32`).
    #[inline]
    pub(crate) fn read(&mut self, n: u32) -> u32 {
        debug_assert!(n <= 32);
        if self.nbits < n {
            self.refill();
        }
        let v = self.peek(n);
        self.consume(n);
        v
    }

    /// True once more bits were consumed than the data holds.
    pub(crate) fn is_overrun(&self) -> bool {
        let consumed_bits = (self.pos as u64) * 8 - u64::from(self.nbits);
        consumed_bits > (self.data.len() as u64) * 8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_lsb_first() {
        let mut r = BitReader::new(&[0b1010_1100, 0xff, 0x01]);
        assert_eq!(r.read(2), 0b00);
        assert_eq!(r.read(3), 0b011);
        assert_eq!(r.read(3), 0b101);
        assert_eq!(r.read(9), 0x1ff);
        assert_eq!(r.read(7), 0);
        assert!(!r.is_overrun());
        assert_eq!(r.read(1), 0);
        assert!(r.is_overrun());
    }

    #[test]
    fn long_reads_cross_refills() {
        let data: Vec<u8> = (0..64u8).collect();
        let mut r = BitReader::new(&data);
        for byte in 0..64u8 {
            assert_eq!(r.read(8), u32::from(byte));
        }
        assert!(!r.is_overrun());
    }
}
