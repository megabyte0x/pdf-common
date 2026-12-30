//! Growable output buffer with room for word-sized over-writes.
//!
//! `buf.len()` is the initialised part of the buffer, which is always at
//! least the number of bytes produced. Room for the fast decoding loop is
//! made by zero-filling a modest step ahead of the write position, so the
//! zeroing touches memory that is about to be overwritten anyway while it
//! is still in cache, and stored blocks use a plain copy or a fused
//! copy and checksum on ARM. The fast loop keeps [`SLACK_BYTES`] initialised bytes past
//! every write so match copies can move 16 bytes at a time and spill
//! harmlessly past the logical end.

use crate::tables::{MATCH_LENGTH_MAX, WINDOW_SIZE_BYTES};
use crate::{Adler32, InflateError};

/// Callback that receives settled output: see [`crate::zlib_decompress_with_progress`].
pub(crate) type Progress<'p> = &'p mut dyn FnMut(&mut [u8], &[u8]);

/// Spare bytes kept past every fast-loop write so wide copies may overshoot.
pub(super) const SLACK_BYTES: usize = 64;
/// Smallest allocation made for the output buffer.
const CAPACITY_MIN: usize = 4096;
/// Largest initial allocation; beyond it the buffer only grows as data
/// actually arrives, so a large malformed input cannot force a large
/// up-front allocation.
const CAPACITY_INITIAL_MAX: usize = 32 << 20;
/// Room the fast decoding loop needs per iteration: one maximal match.
pub(super) const FAST_ROOM_BYTES: usize = MATCH_LENGTH_MAX;
/// Bytes zero-filled ahead of the write position at a time.
const ZERO_STEP_BYTES: usize = 32 << 10;

/// Size of the buffer of an output handed over in parts, which holds the
/// window and what is decoded until the next part. It fits in the L2 cache.
pub(super) const PART_BUFFER_BYTES: usize = 256 << 10;

/// Largest piece of a stored block copied before it is checksummed, so the
/// checksum reads it from the L1 cache.
const STORED_PIECE_BYTES: usize = 16 << 10;

// `copy_match` moves the first 64 bytes of a far match unconditionally and
// a minimal match is three bytes long, so the slack must cover the rest.
const _: () = assert!(SLACK_BYTES >= 64);
const _: () = assert!(CAPACITY_MIN <= CAPACITY_INITIAL_MAX);
const _: () = assert!(FAST_ROOM_BYTES + SLACK_BYTES <= ZERO_STEP_BYTES);
const _: () = assert!(
    2 * WINDOW_SIZE_BYTES + STORED_PIECE_BYTES + FAST_ROOM_BYTES + SLACK_BYTES <= PART_BUFFER_BYTES
);

/// Who takes the output in parts.
pub(crate) enum Parts<'p> {
    /// See [`crate::zlib_decompress_parts`].
    Lent(&'p mut dyn FnMut(&[u8])),
    /// See [`crate::zlib_decompress_buffers`].
    Given(&'p mut dyn crate::Buffers),
}

/// Decompressed bytes plus write cursor.
pub(super) struct Output<'p> {
    /// Backing storage; initialised bytes at and after `pos` are scratch.
    pub(super) buf: Vec<u8>,
    /// Number of decompressed bytes.
    pub(super) pos: usize,
    /// Caller's maximum output size.
    limit: usize,
    /// Running Adler-32 of `buf[..checked]`, if requested. It is brought up
    /// to date every few tens of kilobytes, while the output is still in
    /// cache, instead of in a separate pass over the whole output.
    adler: Option<Adler32>,
    /// Number of bytes covered by `adler`.
    checked: usize,
    /// Caller's view of the output as it settles, if requested.
    progress: Option<Progress<'p>>,
    /// Who takes the output in parts, if anyone. `buf` then only holds what
    /// was not handed over yet and the window before it, and `limit` counts
    /// from its start.
    parts: Option<Parts<'p>>,
    /// Bytes at the start of `buf` already handed over.
    handed: usize,
}

impl<'p> Output<'p> {
    /// Creates an empty output that expects roughly `size_hint` bytes and
    /// refuses to grow past `limit`. Only capacity is reserved; no memory
    /// is touched yet.
    ///
    /// With `adler`, the Adler-32 of the output is computed as it is
    /// produced (see [`Self::finish`]).
    pub(super) fn new(
        size_hint: usize,
        limit: usize,
        adler: bool,
        progress: Option<Progress<'p>>,
    ) -> Self {
        let upper = limit.saturating_add(FAST_ROOM_BYTES + SLACK_BYTES);
        let initial = size_hint
            .clamp(CAPACITY_MIN, CAPACITY_INITIAL_MAX)
            .min(upper);
        assert!(initial <= CAPACITY_INITIAL_MAX);
        Self {
            buf: Vec::with_capacity(initial),
            pos: 0,
            limit,
            adler: adler.then(Adler32::new),
            checked: 0,
            progress,
            parts: None,
            handed: 0,
        }
    }

    /// An output that is handed over in parts and never held whole.
    pub(super) fn in_parts(limit: usize, adler: bool, parts: Parts<'p>) -> Self {
        let mut out = Self::new(PART_BUFFER_BYTES, limit, adler, None);
        out.parts = Some(parts);
        out
    }

    /// An output in parts that goes on after `window`, with `limit` bytes at
    /// most.
    pub(super) fn after(window: &[u8], limit: usize, parts: Parts<'p>) -> Self {
        assert!(window.len() <= WINDOW_SIZE_BYTES);
        let mut out = Self::in_parts(limit.saturating_add(window.len()), false, parts);
        out.buf.extend_from_slice(window);
        out.pos = window.len();
        out.handed = out.pos;
        out.checked = out.pos;
        out
    }

    /// The last 32 KiB, if there are as many.
    pub(super) fn window(&self) -> Option<&[u8]> {
        let from = self.pos.checked_sub(WINDOW_SIZE_BYTES)?;
        Some(&self.buf[from..self.pos])
    }

    /// With an output in parts, hands over what is there and keeps only the
    /// window, once the buffer is nearly full. The checksum must be up to
    /// date.
    fn hand_over(&mut self) {
        let Some(parts) = &mut self.parts else {
            return;
        };
        let room = STORED_PIECE_BYTES + FAST_ROOM_BYTES + SLACK_BYTES;
        if self.pos + room <= PART_BUFFER_BYTES {
            return;
        }
        let gone = self.pos - WINDOW_SIZE_BYTES;
        match parts {
            Parts::Lent(part) => {
                part(&self.buf[self.handed..self.pos]);
                self.buf.copy_within(gone..self.pos, 0);
            }
            Parts::Given(buffers) => {
                let mut next = buffers.fresh();
                next.resize(PART_BUFFER_BYTES, 0);
                next[..WINDOW_SIZE_BYTES].copy_from_slice(&self.buf[gone..self.pos]);
                let full = std::mem::replace(&mut self.buf, next);
                buffers.full(full, self.handed..self.pos);
            }
        }
        self.pos = WINDOW_SIZE_BYTES;
        self.handed = self.pos;
        self.checked = self.pos;
        self.limit -= gone;
    }

    /// Hands over the last part. Returns the checksum if requested.
    pub(super) fn finish_parts(mut self) -> Option<u32> {
        self.update_checksum();
        if let Some(parts) = &mut self.parts
            && self.handed < self.pos
        {
            match parts {
                Parts::Lent(part) => part(&self.buf[self.handed..self.pos]),
                Parts::Given(buffers) => {
                    buffers.full(std::mem::take(&mut self.buf), self.handed..self.pos);
                }
            }
        }
        self.adler.map(|adler| adler.finalize())
    }

    /// Hands the caller's progress callback, if any, the output so far:
    /// the settled part (more than a window behind the write position,
    /// which decoding never reads again) mutably, the window read-only.
    /// Called after the checksum is up to date, so changes the callback
    /// makes do not affect it.
    fn report_progress(&mut self) {
        if let Some(progress) = &mut self.progress {
            debug_assert!(self.adler.is_none() || self.checked == self.pos);
            let settled = self.pos.saturating_sub(WINDOW_SIZE_BYTES);
            let (old, window) = self.buf[..self.pos].split_at_mut(settled);
            progress(old, window);
        }
    }

    /// Brings the running checksum up to date with the output.
    #[inline]
    pub(super) fn update_checksum(&mut self) {
        if let Some(adler) = &mut self.adler {
            debug_assert!(self.checked <= self.pos);
            adler.update(&self.buf[self.checked..self.pos]);
            self.checked = self.pos;
        }
    }

    /// Number of bytes produced so far.
    #[inline]
    pub(super) const fn len(&self) -> usize {
        self.pos
    }

    /// Index up to which the fast loop may start an iteration: one maximal
    /// match plus slack fits after any position below it, and the limit is
    /// respected. Zero if there is no such position.
    #[inline]
    pub(super) fn fast_end(&self) -> usize {
        let by_room = self.buf.len().saturating_sub(FAST_ROOM_BYTES + SLACK_BYTES);
        let by_limit = self.limit.saturating_sub(FAST_ROOM_BYTES);
        by_room.min(by_limit)
    }

    /// Initialises more of the buffer so the fast loop can run, if the
    /// limit allows.
    pub(super) fn prepare_fast(&mut self) {
        if self.pos >= self.fast_end() && self.pos + FAST_ROOM_BYTES <= self.limit {
            self.update_checksum();
            self.report_progress();
            self.hand_over();
            if self.pos >= self.fast_end() && self.pos + FAST_ROOM_BYTES <= self.limit {
                self.init_to(self.pos + FAST_ROOM_BYTES + SLACK_BYTES);
            }
        }
    }

    /// Makes `buf.len()` at least `needed`, zero-filling up to
    /// [`ZERO_STEP_BYTES`] further ahead (but not past the limit plus room).
    #[cold]
    fn init_to(&mut self, needed: usize) {
        let cap = self.limit.saturating_add(FAST_ROOM_BYTES + SLACK_BYTES);
        let cap = match self.parts {
            Some(_) => cap.min(PART_BUFFER_BYTES),
            None => cap,
        };
        let target = needed.max((self.buf.len() + ZERO_STEP_BYTES).min(cap));
        if target > self.buf.len() {
            self.buf.resize(target, 0);
        }
        assert!(self.buf.len() >= needed && self.buf.len() <= cap.max(needed));
    }

    /// Guarantees initialised room for `n` more bytes plus slack, or fails
    /// if that would exceed the limit.
    #[inline]
    pub(super) fn reserve(&mut self, n: usize) -> Result<(), InflateError> {
        match self.pos.checked_add(n) {
            Some(end) if end <= self.limit => {
                if end + SLACK_BYTES > self.buf.len() {
                    self.init_to(end + SLACK_BYTES);
                }
                Ok(())
            }
            _ => Err(InflateError::OutputLimitExceeded),
        }
    }

    /// Appends one byte. Room must have been reserved.
    #[inline]
    pub(super) fn push(&mut self, byte: u8) {
        debug_assert!(self.pos < self.limit);
        self.buf[self.pos] = byte;
        self.pos += 1;
    }

    /// Appends `bytes`, failing with nothing appended if that would exceed
    /// the limit. Needs no reservation. The running checksum, if any, is
    /// updated before reporting progress on each piece.
    pub(super) fn extend(&mut self, bytes: &[u8]) -> Result<(), InflateError> {
        if self.limit - self.pos < bytes.len() {
            return Err(InflateError::OutputLimitExceeded);
        }
        self.update_checksum();
        #[cfg(all(target_arch = "aarch64", pdfc_dotprod, target_endian = "little"))]
        if bytes.len() >= 256
            && self.progress.is_none()
            && self.parts.is_none()
            && let Some(adler) = &mut self.adler
            && std::arch::is_aarch64_feature_detected!("dotprod")
            && std::arch::is_aarch64_feature_detected!("neon")
        {
            let end = self.pos + bytes.len();
            if self.buf.len() < end {
                self.buf.resize(end, 0);
            }
            // SAFETY: Both instruction sets were checked above.
            #[allow(unsafe_code)]
            unsafe {
                adler.copy_update(bytes, &mut self.buf[self.pos..end]);
            }
            self.pos = end;
            self.checked = end;
            return Ok(());
        }
        for piece in bytes.chunks(STORED_PIECE_BYTES) {
            let overlap = (self.buf.len() - self.pos).min(piece.len());
            let (inside, outside) = piece.split_at(overlap);
            self.buf[self.pos..self.pos + overlap].copy_from_slice(inside);
            self.buf.extend_from_slice(outside);
            self.pos += piece.len();
            self.update_checksum();
            self.report_progress();
            self.hand_over();
        }
        assert!(self.pos <= self.limit && self.pos <= self.buf.len());
        Ok(())
    }

    /// Appends `len` bytes copied from `dist` bytes back, where
    /// `1 <= dist <= self.len()` and room for `len` bytes plus slack has
    /// been reserved.
    #[inline]
    pub(super) fn copy_match(&mut self, dist: usize, len: usize) {
        debug_assert!(self.pos + len <= self.limit);
        self.pos = copy_match(&mut self.buf, self.pos, dist, len);
    }

    /// Returns the decompressed bytes and, if requested at creation, their
    /// Adler-32.
    ///
    /// Spare capacity is released only when it exceeds three times the
    /// output. Shrinking a large buffer is not free: the allocator moves or
    /// unmaps its tail, and for buffers served by `mmap` the next equally
    /// large allocation then has to fault in fresh pages, which costs more
    /// than the decoding itself on repeated calls. Up to four times the
    /// output (the generous initial guess) is the same bound a doubling
    /// growth strategy gives in the worst case.
    pub(super) fn finish(mut self) -> (Vec<u8>, Option<u32>) {
        assert!(self.pos <= self.limit);
        assert!(self.pos <= self.buf.len());
        self.update_checksum();
        assert!(self.adler.is_none() || self.checked == self.pos);
        self.buf.truncate(self.pos);
        let spare = self.buf.capacity() - self.buf.len();
        if spare > CAPACITY_MIN && spare > self.buf.len() * 3 {
            self.buf.shrink_to_fit();
        }
        (self.buf, self.adler.map(|adler| adler.finalize()))
    }
}

/// Reads sixteen bytes at `at`.
#[inline]
fn load16(buf: &[u8], at: usize) -> [u8; 16] {
    let mut word = [0u8; 16];
    word.copy_from_slice(&buf[at..at + 16]);
    word
}

/// Reads eight bytes at `at`.
#[inline]
fn load8(buf: &[u8], at: usize) -> [u8; 8] {
    let mut word = [0u8; 8];
    word.copy_from_slice(&buf[at..at + 8]);
    word
}

/// Writes `len` bytes at `pos` copied from `dist` bytes back and returns the
/// new end. Requires `1 <= dist <= pos` and `pos + len + SLACK_BYTES <= buf.len()`
/// (wider writes may spill into the slack). Overlapping copies repeat the
/// pattern as DEFLATE requires.
#[inline(always)]
pub(super) fn copy_match(buf: &mut [u8], pos: usize, dist: usize, len: usize) -> usize {
    debug_assert!(dist >= 1 && dist <= pos);
    debug_assert!((3..=MATCH_LENGTH_MAX).contains(&len));
    debug_assert!(pos + len + SLACK_BYTES <= buf.len());
    let end = pos + len;
    if dist >= 16 {
        // Every 16-byte read ends at or before the write position, so it
        // only sees finished output. Writes may spill up to 63 bytes past
        // `end`, into slack that later writes overwrite. Most matches are
        // at most 64 bytes long and take exactly four moves with no
        // data-dependent branch.
        let src = pos - dist;
        // One range check covers all four moves: `window` is `dist + 64`
        // bytes long.
        let window = &mut buf[src..pos + 64];
        for k in 0..4 {
            let word = load16(window, 16 * k);
            window[dist + 16 * k..dist + 16 * k + 16].copy_from_slice(&word);
        }
        if len > 64 {
            copy_long(buf, src + 64, pos + 64, end);
        }
    } else if dist >= 8 {
        let mut src = pos - dist;
        let mut dst = pos;
        // Bounded by `end`: at most `len / 8 + 1` moves.
        loop {
            let word = load8(buf, src);
            buf[dst..dst + 8].copy_from_slice(&word);
            src += 8;
            dst += 8;
            if dst >= end {
                break;
            }
        }
    } else {
        copy_short_distance(buf, pos, dist, end);
    }
    end
}

/// The rest of a match with distance at least 16, from `dst` to `end`.
#[inline]
fn copy_long(buf: &mut [u8], mut src: usize, mut dst: usize, end: usize) {
    debug_assert!(src < dst && dst < end);
    // Bounded by `end`: at most `MATCH_LENGTH_MAX / 16` moves.
    loop {
        let word = load16(buf, src);
        buf[dst..dst + 16].copy_from_slice(&word);
        src += 16;
        dst += 16;
        if dst >= end {
            break;
        }
    }
}

/// A match with distance below 8: a run of one byte, or a short period.
#[inline]
fn copy_short_distance(buf: &mut [u8], pos: usize, dist: usize, end: usize) {
    debug_assert!((1..8).contains(&dist));
    let src = pos - dist;
    if dist == 1 {
        let byte = buf[src];
        buf[pos..end].fill(byte);
        return;
    }
    // Produce the first eight bytes one at a time; from then on the output
    // is periodic with period `dist`, so the same eight-byte word repeats
    // every `step` bytes (the largest multiple of `dist` not above eight).
    for i in 0..8 {
        buf[pos + i] = buf[src + i];
    }
    let word = load8(buf, pos);
    let step = 8 - 8 % dist;
    let mut at = pos + step;
    while at < end {
        buf[at..at + 8].copy_from_slice(&word);
        at += step;
    }
}
