//! LSB-first bit reader over an in-memory DEFLATE stream.
//!
//! Reading past the end of the input yields zero bits, but every such
//! "phantom" byte is counted; [`BitReader::overrun`] reports when any phantom
//! bit has been consumed so callers can turn it into
//! [`InflateError::UnexpectedEof`] before acting on the decoded value.

use crate::InflateError;

/// Bit-level cursor into the compressed input.
pub(super) struct BitReader<'a> {
    /// Complete compressed input.
    input: &'a [u8],
    /// Index of the next input byte that has not been loaded into `buf`.
    pos: usize,
    /// Pending bits, least significant first. Bits at and above `count` are
    /// either zero or equal to the input bits that follow.
    buf: u64,
    /// Number of valid bits in `buf` (at most 63).
    count: u32,
    /// Zero bytes loaded after the input ran out.
    phantom: u32,
}

/// Bits guaranteed to be buffered after a refill: the most whole bytes that
/// fit in the 64-bit buffer together with up to seven bits already there.
pub(super) const REFILL_BITS_MIN: u32 = 56;
const _: () = assert!(REFILL_BITS_MIN == 0b11_1000 && REFILL_BITS_MIN + 8 == 64);

/// Reads eight bytes little-endian. `bytes` must hold at least eight bytes.
#[inline]
fn load_u64(bytes: &[u8]) -> u64 {
    let mut word = [0u8; 8];
    word.copy_from_slice(&bytes[..8]);
    u64::from_le_bytes(word)
}

impl<'a> BitReader<'a> {
    /// Starts reading at the first bit of `input`.
    pub(super) const fn new(input: &'a [u8]) -> Self {
        Self {
            input,
            pos: 0,
            buf: 0,
            count: 0,
            phantom: 0,
        }
    }

    /// Starts reading at bit `bit` of `input`.
    pub(super) fn at(input: &'a [u8], bit: usize) -> Self {
        let mut reader = Self::new(input);
        reader.seek(bit / 8);
        reader.refill();
        reader.consume((bit % 8) as u32);
        reader
    }

    /// The bit of the input that comes next.
    pub(super) fn position(&self) -> usize {
        let loaded = self.pos + self.phantom as usize;
        loaded * 8 - self.count as usize
    }

    /// Whether [`Self::refill_fast`] may be called.
    #[inline]
    pub(super) fn can_refill_fast(&self) -> bool {
        self.input.len() - self.pos >= 8
    }

    /// Tops the buffer up to at least 56 bits with one unaligned load.
    /// Requires [`Self::can_refill_fast`].
    #[inline]
    pub(super) fn refill_fast(&mut self) {
        debug_assert!(self.can_refill_fast() && self.phantom == 0);
        debug_assert!(self.count < 64);
        let word = load_u64(&self.input[self.pos..]);
        self.buf |= word << self.count;
        self.pos += ((63 - self.count) >> 3) as usize;
        self.count |= REFILL_BITS_MIN; // the buffer now holds 56..=63 bits
        debug_assert!(self.pos <= self.input.len());
    }

    /// Tops the buffer up to at least 56 bits, padding with zero bytes once
    /// the input is exhausted.
    #[inline]
    pub(super) fn refill(&mut self) {
        if self.can_refill_fast() {
            self.refill_fast();
            return;
        }
        // At most seven iterations: each one adds a byte.
        while self.count < REFILL_BITS_MIN {
            let byte = if let Some(&byte) = self.input.get(self.pos) {
                self.pos += 1;
                byte
            } else {
                self.phantom += 1;
                0
            };
            self.buf |= u64::from(byte) << self.count;
            self.count += 8;
        }
        debug_assert!((REFILL_BITS_MIN..64).contains(&self.count));
    }

    /// The pending bits; only the low [`Self::available`] bits are meaningful.
    #[inline]
    pub(super) const fn peek(&self) -> u64 {
        self.buf
    }

    /// Number of bits currently buffered.
    #[inline]
    pub(super) const fn available(&self) -> u32 {
        self.count
    }

    /// Discards `n` buffered bits. `n` must not exceed [`Self::available`].
    #[inline]
    pub(super) fn consume(&mut self, n: u32) {
        debug_assert!(n <= self.count);
        self.buf >>= n;
        self.count -= n;
    }

    /// Removes and returns the next `n` bits (`n <= 32`) from a buffer that
    /// already holds them.
    #[inline]
    pub(super) fn take_buffered(&mut self, n: u32) -> u32 {
        debug_assert!(n <= 32 && n <= self.count);
        let value = (self.buf & ((1u64 << n) - 1)) as u32;
        self.consume(n);
        value
    }

    /// Removes and returns the next `n` bits (`n <= 32`), refilling first if
    /// needed. Check [`Self::overrun`] before trusting the value.
    #[inline]
    pub(super) fn take(&mut self, n: u32) -> u32 {
        if self.count < n {
            self.refill();
        }
        self.take_buffered(n)
    }

    /// Whether any bit past the end of the input has been consumed.
    #[inline]
    pub(super) const fn overrun(&self) -> bool {
        self.count < self.phantom * 8
    }

    /// Whether fewer than `n` real (non-phantom) bits are buffered while the
    /// input is exhausted, i.e. a code of up to `n` bits read now could be
    /// cut short by the end of the input.
    #[inline]
    pub(super) const fn exhausted_within(&self, n: u32) -> bool {
        self.phantom > 0 && self.count < self.phantom * 8 + n
    }

    /// Fails with [`InflateError::UnexpectedEof`] if the input was overrun.
    #[inline]
    pub(super) const fn check(&self) -> Result<(), InflateError> {
        if self.overrun() {
            Err(InflateError::UnexpectedEof)
        } else {
            Ok(())
        }
    }

    /// Skips to the next byte boundary and returns the index of the first
    /// input byte that has not been consumed. The buffer is emptied, so the
    /// caller may read bytes directly and then resume with [`Self::seek`].
    pub(super) fn align_to_byte(&mut self) -> Result<usize, InflateError> {
        self.check()?;
        let buffered_bytes = self.count / 8;
        let real_bytes = buffered_bytes.saturating_sub(self.phantom) as usize;
        let position = self.pos - real_bytes;
        assert!(position <= self.input.len());
        self.seek(position);
        Ok(position)
    }

    /// Restarts reading at byte `position` (clamped to the input length).
    pub(super) fn seek(&mut self, position: usize) {
        self.pos = position.min(self.input.len());
        self.buf = 0;
        self.count = 0;
        self.phantom = 0;
    }

    /// The input position, bit buffer and bit count, for a decoding loop
    /// that keeps them in locals. Only valid while no phantom byte has been
    /// loaded (always the case while [`Self::can_refill_fast`] holds).
    #[inline]
    pub(super) const fn raw_state(&self) -> (usize, u64, u32) {
        (self.pos, self.buf, self.count)
    }

    /// Restores state taken with [`Self::raw_state`] and advanced with the
    /// same refill rule as [`Self::refill_fast`].
    #[inline]
    pub(super) fn set_raw_state(&mut self, (pos, buf, count): (usize, u64, u32)) {
        debug_assert!(pos <= self.input.len() && count <= 63);
        self.pos = pos;
        self.buf = buf;
        self.count = count;
    }

    /// The complete input.
    pub(super) const fn input(&self) -> &'a [u8] {
        self.input
    }
}
