//! Least-significant-bit-first bit reader (RFC 7932 section 2).

use crate::{BrotliError, Result};

/// Reads bits from a byte slice, low bit of each byte first.
pub(super) struct BitReader<'a> {
    data: &'a [u8],
    /// Next byte of `data` not yet in `value`.
    pos: usize,
    /// Buffered bits, next bit lowest.
    value: u64,
    /// Number of valid bits in `value`.
    count: u32,
}

impl<'a> BitReader<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            value: 0,
            count: 0,
        }
    }

    /// Tops the buffer up to at least 56 bits while input remains.
    #[inline(always)]
    fn refill(&mut self) {
        while self.count <= 56 {
            let Some(&b) = self.data.get(self.pos) else {
                return;
            };
            self.value |= u64::from(b) << self.count;
            self.pos += 1;
            self.count += 8;
        }
    }

    /// The next `n` (at most 24) bits without consuming them; bits past
    /// the end of the input read as zero.
    #[inline(always)]
    pub(super) fn peek(&mut self, n: u32) -> u32 {
        debug_assert!(n <= 24);
        if self.count < n {
            self.refill();
        }
        (self.value & ((1u64 << n) - 1)) as u32
    }

    /// Drops `n` bits that [`peek`](Self::peek) returned.
    #[inline(always)]
    pub(super) fn consume(&mut self, n: u32) -> Result<()> {
        if n > self.count {
            return Err(BrotliError::Truncated);
        }
        self.value >>= n;
        self.count -= n;
        Ok(())
    }

    /// Reads `n` (at most 24) bits as an unsigned number.
    #[inline(always)]
    pub(super) fn read(&mut self, n: u32) -> Result<u32> {
        let v = self.peek(n);
        self.consume(n)?;
        Ok(v)
    }

    /// Reads one bit as a flag.
    #[inline(always)]
    pub(super) fn flag(&mut self) -> Result<bool> {
        Ok(self.read(1)? == 1)
    }

    /// Skips to the next byte boundary; the skipped bits must be zero.
    pub(super) fn align(&mut self) -> Result<()> {
        let n = self.count % 8;
        if self.read(n)? != 0 {
            return Err(BrotliError::Invalid("brotli padding bits"));
        }
        Ok(())
    }

    /// Appends `n` whole bytes to `out` (the reader must be aligned).
    pub(super) fn copy_bytes(&mut self, n: usize, out: &mut Vec<u8>) -> Result<()> {
        debug_assert!(self.count.is_multiple_of(8));
        let mut left = n;
        while left > 0 && self.count > 0 {
            out.push(self.value as u8);
            self.value >>= 8;
            self.count -= 8;
            left -= 1;
        }
        let end = self.pos.checked_add(left).ok_or(BrotliError::Truncated)?;
        let bytes = self.data.get(self.pos..end).ok_or(BrotliError::Truncated)?;
        out.extend_from_slice(bytes);
        self.pos = end;
        Ok(())
    }

    /// Skips `n` whole bytes (the reader must be aligned).
    pub(super) fn skip_bytes(&mut self, n: usize) -> Result<()> {
        debug_assert!(self.count.is_multiple_of(8));
        let mut left = n;
        while left > 0 && self.count > 0 {
            self.value >>= 8;
            self.count -= 8;
            left -= 1;
        }
        let end = self.pos.checked_add(left).ok_or(BrotliError::Truncated)?;
        if end > self.data.len() {
            return Err(BrotliError::Truncated);
        }
        self.pos = end;
        Ok(())
    }
}
