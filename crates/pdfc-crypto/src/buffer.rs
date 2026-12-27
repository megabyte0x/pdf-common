//! Block buffering and Merkle–Damgård length padding shared by MD5 and the
//! SHA-2 family.

use crate::util::wipe;

/// Holds the partial input block of a streaming hash.
///
/// `N` is the compression function's block size in bytes (64 or 128).
#[derive(Clone)]
pub(crate) struct BlockBuffer<const N: usize> {
    block: [u8; N],
    /// Bytes of `block` that hold input; always less than `N` between
    /// calls, because a full block is compressed at once.
    filled: usize,
}

impl<const N: usize> BlockBuffer<N> {
    pub(crate) const fn new() -> Self {
        // Rejects, at compile time, any block size other than those of
        // MD5 and SHA-256 (64 bytes) and SHA-384/512 (128 bytes).
        const { assert!(N == 64 || N == 128) };
        Self {
            block: [0; N],
            filled: 0,
        }
    }

    /// Appends `data`, calling `compress` on the complete blocks.
    ///
    /// Whole blocks are passed straight from `data` without being copied,
    /// as many at a time as possible, so that the compression function can
    /// keep its state in registers across blocks.
    pub(crate) fn update(&mut self, mut data: &[u8], mut compress: impl FnMut(&[[u8; N]])) {
        assert!(self.filled < N);
        if self.filled > 0 {
            let take = (N - self.filled).min(data.len());
            let (head, rest) = data.split_at(take);
            self.block[self.filled..self.filled + take].copy_from_slice(head);
            self.filled += take;
            data = rest;
            if self.filled < N {
                // The input ran out before the block was full.
                assert_eq!(data, []);
                return;
            }
            compress(std::slice::from_ref(&self.block));
            self.filled = 0;
        }
        let (chunks, rest) = data.as_chunks::<N>();
        if !chunks.is_empty() {
            compress(chunks);
        }
        self.block[..rest.len()].copy_from_slice(rest);
        self.filled = rest.len();
        assert!(self.filled < N);
    }

    /// Applies the final padding: a `0x80` byte, zeros, then `length`
    /// (the message length in bits, already encoded in the hash's byte
    /// order and width) in the last bytes of the final block.
    pub(crate) fn finish(&mut self, length: &[u8], mut compress: impl FnMut(&[[u8; N]])) {
        assert!(self.filled < N);
        // MD5 and SHA-256 append 8 length bytes, SHA-384/512 append 16.
        assert!(length.len() == 8 || length.len() == 16);
        assert!(length.len() < N);
        let length_offset = N - length.len();
        self.block[self.filled] = 0x80;
        self.block[self.filled + 1..].fill(0);
        if self.filled + 1 > length_offset {
            // No room for the length after the 0x80 byte: it goes into one
            // more block of zeros.
            compress(std::slice::from_ref(&self.block));
            self.block.fill(0);
        }
        self.block[length_offset..].copy_from_slice(length);
        compress(std::slice::from_ref(&self.block));
        self.filled = 0;
    }
}

impl<const N: usize> Drop for BlockBuffer<N> {
    fn drop(&mut self) {
        wipe(&mut self.block);
    }
}
