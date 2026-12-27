//! Entropy-coded segment writer: packs variable-length codes MSB-first and
//! inserts the `00` stuffing byte after every `FF` data byte (T.81 B.1.1.5).

/// The most bits one Huffman symbol takes: a 16-bit code followed by up to
/// 11 magnitude bits.
pub(crate) const SYMBOL_BITS_MAX: u32 = 27;

/// The most bits one [`BitWriter::put`] call may append.
pub(crate) const PUT_BITS_MAX: u32 = 63;

/// Bytes added to the buffer when it runs out of room, at least.
const GROWTH_BYTES_MIN: usize = 4096;

/// Accumulates bits and appends finished bytes to an output vector.
///
/// Hot loops keep the writer in a local variable: nothing on the fast path
/// takes its address, so its fields stay in registers.
pub(crate) struct BitWriter {
    out: Vec<u8>,
    /// Pending bits in the low `pending_count` positions, the oldest in the
    /// most significant one. Higher positions hold bits already written.
    pending: u64,
    /// Number of valid bits in `pending`; below 64 between calls.
    pending_count: u32,
}

/// Whether any byte of `word` is `FF`.
#[inline]
fn has_ff_byte(word: u64) -> bool {
    // A byte of `word` is 0xFF exactly when the same byte of `!word` is
    // zero; detect that with the classic has-zero-byte test.
    let inverted = !word;
    inverted.wrapping_sub(0x0101_0101_0101_0101) & word & 0x8080_8080_8080_8080 != 0
}

/// `out` with room for another word. Taking the vector by value keeps its
/// address out of the caller's hot loop.
#[cold]
#[inline(never)]
fn grow(mut out: Vec<u8>) -> Vec<u8> {
    out.reserve(GROWTH_BYTES_MIN);
    out
}

/// Appends a word holding an `FF` byte, stuffing as needed.
#[cold]
#[inline(never)]
fn push_stuffed(mut out: Vec<u8>, word: u64) -> Vec<u8> {
    for byte in word.to_be_bytes() {
        out.push(byte);
        if byte == 0xFF {
            out.push(0x00);
        }
    }
    out
}

impl BitWriter {
    /// Continues writing at the end of `out`.
    pub(crate) fn new(out: Vec<u8>) -> Self {
        Self {
            out,
            pending: 0,
            pending_count: 0,
        }
    }

    /// Mutable access to the underlying buffer (for capacity management).
    pub(crate) fn buffer_mut(&mut self) -> &mut Vec<u8> {
        &mut self.out
    }

    /// Appends the low `n` bits of `bits` (`n <=` [`PUT_BITS_MAX`]).
    #[inline(always)]
    pub(crate) fn put(&mut self, bits: u64, n: u32) {
        debug_assert!(n <= PUT_BITS_MAX);
        debug_assert_eq!(bits >> n, 0);
        debug_assert!(self.pending_count < 64);
        let free = u64::BITS - self.pending_count;
        if n < free {
            self.pending = (self.pending << n) | bits;
            self.pending_count += n;
        } else {
            // `1 <= free <= n <= 63`, so every shift is below 64.
            let left = n - free;
            let word = (self.pending << free) | (bits >> left);
            self.pending = bits;
            self.pending_count = left;
            self.emit_word(word);
        }
    }

    #[inline(always)]
    fn emit_word(&mut self, word: u64) {
        if has_ff_byte(word) {
            self.out = push_stuffed(std::mem::take(&mut self.out), word);
            return;
        }
        if self.out.capacity() - self.out.len() < size_of::<u64>() {
            self.out = grow(std::mem::take(&mut self.out));
        }
        self.out.extend_from_slice(&word.to_be_bytes());
    }

    /// Pads the final partial byte with 1-bits and flushes all pending bits.
    pub(crate) fn flush(&mut self) {
        let pad = (8 - self.pending_count % 8) % 8;
        if pad != 0 {
            self.put((1 << pad) - 1, pad);
        }
        assert!(self.pending_count.is_multiple_of(8));
        // At most seven whole bytes remain after `put`.
        while self.pending_count >= 8 {
            self.pending_count -= 8;
            let byte = (self.pending >> self.pending_count) as u8;
            self.out.push(byte);
            if byte == 0xFF {
                self.out.push(0x00);
            }
        }
        assert_eq!(self.pending_count, 0);
        self.pending = 0;
    }

    /// Flushes and writes a restart marker `RSTn` (`n` in 0..=7).
    pub(crate) fn restart(&mut self, n: u8) {
        assert!(n < 8);
        self.flush();
        self.out.push(0xFF);
        self.out.push(0xD0 | n);
    }

    /// Flushes pending bits and returns the buffer.
    pub(crate) fn finish(mut self) -> Vec<u8> {
        self.flush();
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bit-at-a-time reference for `put`, `restart` and `finish`.
    #[derive(Default)]
    struct Reference {
        out: Vec<u8>,
        byte: u8,
        count: u32,
    }

    impl Reference {
        fn put(&mut self, bits: u64, n: u32) {
            for i in (0..n).rev() {
                self.byte = (self.byte << 1) | (bits >> i & 1) as u8;
                self.count += 1;
                if self.count == 8 {
                    self.out.push(self.byte);
                    if self.byte == 0xFF {
                        self.out.push(0);
                    }
                    self.count = 0;
                }
            }
        }

        fn flush(&mut self) {
            while self.count != 0 {
                self.put(1, 1);
            }
        }
    }

    #[test]
    fn matches_a_bitwise_writer() {
        let mut seed = 0x1234_5678_9ABC_DEF1_u64;
        let mut writer = BitWriter::new(vec![7]);
        let mut reference = Reference {
            out: vec![7],
            ..Reference::default()
        };
        for step in 0..20_000u32 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let n = (seed >> 32) as u32 % (PUT_BITS_MAX + 1);
            // Every fourth run is all ones, to exercise stuffing.
            let ones = step / 16 % 4 == 0;
            let bits = if ones { u64::MAX } else { seed } & ((1 << n) - 1);
            writer.put(bits, n);
            reference.put(bits, n);
            if step % 1000 == 999 {
                writer.restart(3);
                reference.flush();
                reference.out.extend([0xFF, 0xD3]);
            }
        }
        reference.flush();
        assert_eq!(writer.finish(), reference.out);
    }
}
