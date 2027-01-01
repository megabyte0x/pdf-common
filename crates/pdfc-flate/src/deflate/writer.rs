//! LSB-first bit writer producing a DEFLATE byte stream.
//!
//! Bits collect in a 64-bit accumulator. [`BitWriter::flush`] stores all
//! eight accumulator bytes at the write position unconditionally and then
//! advances by the number of whole bytes, which avoids a branch per symbol;
//! the bytes past the advance are rewritten by the next flush. The output
//! vector is therefore kept at least eight bytes longer than the committed
//! data (see [`BitWriter::reserve`]).

/// The least room [`BitWriter::grow`] makes, so that single flushes seldom
/// call it.
const SCRATCH_BYTES_MIN: usize = 4096;

/// Accumulates bits and writes whole bytes to an output vector.
pub(super) struct BitWriter {
    /// Output; `out[..pos]` is committed, the rest is scratch.
    out: Vec<u8>,
    /// Number of committed bytes.
    pos: usize,
    /// Pending bits, least significant first.
    acc: u64,
    /// Number of pending bits (at most 7 after a flush).
    count: u32,
}

impl BitWriter {
    /// Creates a writer that appends to `out`.
    pub(super) fn new(out: Vec<u8>) -> Self {
        let pos = out.len();
        Self {
            out,
            pos,
            acc: 0,
            count: 0,
        }
    }

    /// Adds the low `len` bits of `bits` without flushing. The caller must
    /// flush before more than 64 bits are pending; higher bits of `bits`
    /// must be zero.
    #[inline(always)]
    pub(super) fn put(&mut self, bits: u64, len: u32) {
        debug_assert!(self.count + len <= 64);
        debug_assert!(len < 64 && bits >> len == 0);
        self.acc |= bits << self.count;
        self.count += len;
    }

    /// Commits all whole pending bytes, leaving at most seven bits pending.
    #[inline(always)]
    pub(super) fn flush(&mut self) {
        if self.pos + 8 > self.out.len() {
            self.grow(8);
        }
        self.out[self.pos..self.pos + 8].copy_from_slice(&self.acc.to_le_bytes());
        let bytes = self.count >> 3;
        self.pos += bytes as usize;
        // `bytes <= 7` here, so the shift is below 64.
        self.acc >>= bytes << 3;
        self.count &= 7;
    }

    /// Adds `len <= 32` bits and flushes.
    #[inline]
    pub(super) fn put_flush(&mut self, bits: u32, len: u32) {
        debug_assert!(len <= 32);
        self.put(u64::from(bits), len);
        self.flush();
    }

    /// Pads with zero bits to the next byte boundary and commits.
    pub(super) fn align(&mut self) {
        self.count = (self.count + 7) & !7;
        self.flush();
        debug_assert_eq!(self.count, 0);
        self.acc = 0;
    }

    /// Appends raw bytes; the writer must be byte-aligned (see [`Self::align`]).
    pub(super) fn put_bytes(&mut self, bytes: &[u8]) {
        assert_eq!(self.count, 0);
        assert!(self.pos <= self.out.len());
        self.out.truncate(self.pos);
        self.out.extend_from_slice(bytes);
        self.pos = self.out.len();
    }

    /// Number of bits written so far, modulo 8 (for alignment cost estimates).
    pub(super) const fn bit_offset(&self) -> u32 {
        self.count % 8
    }

    /// Makes room for `additional` more output bytes, so that many flushes
    /// need no reallocation.
    pub(super) fn reserve(&mut self, additional: usize) {
        if self.pos + additional + 8 > self.out.len() {
            self.grow(additional + 8);
        }
        assert!(self.pos + additional + 8 <= self.out.len());
    }

    /// Extends the scratch area so at least `n` bytes follow `pos`. Only as
    /// far as that, because a stored block cuts it off again; the vector
    /// itself makes room for more than it is asked for.
    #[cold]
    fn grow(&mut self, n: usize) {
        self.out.resize(self.pos + n.max(SCRATCH_BYTES_MIN), 0);
    }

    /// Hands the writer's state to a [`FastBits`] with room for at least
    /// `max_bytes` more bytes; [`Self::resume`] takes it back.
    #[inline(always)]
    pub(super) fn suspend(&mut self, max_bytes: usize) -> FastBits<'_> {
        self.reserve(max_bytes);
        FastBits {
            buf: &mut self.out,
            pos: self.pos,
            acc: self.acc,
            count: self.count,
        }
    }

    /// Takes back the state of a [`FastBits`] made by [`Self::suspend`].
    #[inline(always)]
    pub(super) fn resume(&mut self, state: (usize, u64, u32)) {
        (self.pos, self.acc, self.count) = state;
        // The fast writer flushed after every symbol and stayed in its room.
        assert!(self.count < 8);
        assert!(self.pos + 8 <= self.out.len());
    }

    /// Flushes pending bits (zero-padded) and returns the output.
    pub(super) fn finish(mut self) -> Vec<u8> {
        self.align();
        assert!(self.count == 0 && self.pos <= self.out.len());
        self.out.truncate(self.pos);
        self.out
    }
}

/// A [`BitWriter`] whose state lives in locals for the duration of a hot
/// loop. Through `&mut BitWriter` the compiler must assume that stores to
/// the output may modify the writer's own fields, so it keeps them in
/// memory; a local copy lets them stay in registers.
pub(super) struct FastBits<'a> {
    /// The writer's output buffer, scratch included.
    buf: &'a mut [u8],
    /// Number of committed bytes.
    pos: usize,
    /// Pending bits, least significant first.
    acc: u64,
    /// Number of pending bits.
    count: u32,
}

impl FastBits<'_> {
    /// Opens a [`Window`] at the write position, in which up to `WINDOW`
    /// bytes can be committed with flushes that need no range check. The
    /// buffer must have `WINDOW + 8` bytes of room past the committed data;
    /// [`Self::close`] takes the state back.
    #[inline(always)]
    pub(super) fn window(&mut self) -> Window<'_> {
        debug_assert!(self.count < 8);
        let (dst, _) = self.buf[self.pos..].split_at_mut(WINDOW + 8);
        Window {
            dst,
            used: 0,
            acc: self.acc,
            count: self.count,
        }
    }

    /// Takes back the state of a window opened by [`Self::window`].
    #[inline(always)]
    pub(super) fn close(&mut self, state: (usize, u64, u32)) {
        debug_assert!(state.0 < WINDOW && state.2 < 8);
        self.pos += state.0;
        self.acc = state.1;
        self.count = state.2;
    }

    /// Returns the state for [`BitWriter::resume`].
    #[inline(always)]
    pub(super) const fn into_state(self) -> (usize, u64, u32) {
        (self.pos, self.acc, self.count)
    }
}

/// Size of a [`Window`] in bytes (a power of two).
pub(super) const WINDOW: usize = 2048;
const _: () = assert!(WINDOW.is_power_of_two());

/// A fixed-size stretch of a [`FastBits`] buffer: `WINDOW + 8` bytes.
/// Flush offsets are masked to `WINDOW - 1`, which lets the compiler drop
/// the range check on each store; callers commit fewer than `WINDOW`
/// bytes, so the mask never changes an offset.
pub(super) struct Window<'a> {
    /// The window's bytes.
    dst: &'a mut [u8],
    /// Committed bytes since the window start.
    used: usize,
    /// Pending bits, least significant first.
    acc: u64,
    /// Number of pending bits.
    count: u32,
}

impl Window<'_> {
    /// Adds the low `len` bits of `bits` without flushing. The caller must
    /// flush before more than 64 bits are pending; higher bits of `bits`
    /// must be zero.
    #[inline(always)]
    pub(super) fn put(&mut self, bits: u64, len: u32) {
        debug_assert!(self.count + len <= 64);
        debug_assert!(len < 64 && bits >> len == 0);
        self.acc |= bits << self.count;
        self.count += len;
    }

    /// Commits all whole pending bytes.
    #[inline(always)]
    pub(super) fn flush(&mut self) {
        debug_assert!(self.used < WINDOW);
        let at = self.used & (WINDOW - 1);
        self.dst[at..at + 8].copy_from_slice(&self.acc.to_le_bytes());
        let bytes = self.count >> 3;
        self.used += bytes as usize;
        self.acc >>= bytes << 3;
        self.count &= 7;
    }

    /// Returns the state for [`FastBits::close`].
    #[inline(always)]
    pub(super) const fn into_state(self) -> (usize, u64, u32) {
        (self.used, self.acc, self.count)
    }
}
