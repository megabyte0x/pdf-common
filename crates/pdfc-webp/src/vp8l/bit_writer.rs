//! Least-significant-bit-first writer for VP8L bitstreams.

/// Accumulates bits LSB-first and flushes whole bytes.
#[derive(Debug, Default)]
pub(crate) struct BitWriter {
    out: Vec<u8>,
    acc: u64,
    nbits: u32,
}

impl BitWriter {
    pub(crate) fn with_capacity(bytes: usize) -> Self {
        Self {
            out: Vec::with_capacity(bytes),
            acc: 0,
            nbits: 0,
        }
    }

    /// Writes the low `n` bits of `value` (`n <= 32`).
    #[inline]
    pub(crate) fn write(&mut self, value: u32, n: u32) {
        debug_assert!(n <= 32);
        debug_assert!(n == 32 || value >> n == 0);
        self.acc |= u64::from(value) << self.nbits;
        self.nbits += n;
        if self.nbits >= 32 {
            self.out.extend_from_slice(&(self.acc as u32).to_le_bytes());
            self.acc >>= 32;
            self.nbits -= 32;
        }
    }

    /// Bits written so far.
    #[cfg(test)]
    pub(crate) fn bit_len(&self) -> usize {
        self.out.len() * 8 + self.nbits as usize
    }

    /// Pads to a byte boundary and returns the bytes.
    pub(crate) fn finish(mut self) -> Vec<u8> {
        while self.nbits > 0 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.nbits = self.nbits.saturating_sub(8);
        }
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vp8l::bit_reader::BitReader;

    #[test]
    fn round_trips_through_the_reader() {
        let mut w = BitWriter::default();
        let fields: Vec<(u32, u32)> = (0..500u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> (31 - i % 32), i % 32 + 1))
            .collect();
        for &(v, n) in &fields {
            w.write(v & (((1u64 << n) - 1) as u32), n);
        }
        let bits = w.bit_len();
        let data = w.finish();
        assert_eq!(data.len(), bits.div_ceil(8));
        let mut r = BitReader::new(&data);
        for &(v, n) in &fields {
            assert_eq!(r.read(n), v & (((1u64 << n) - 1) as u32));
        }
        assert!(!r.is_overrun());
    }
}
