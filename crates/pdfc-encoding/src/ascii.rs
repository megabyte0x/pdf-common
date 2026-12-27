//! Finding runs of ASCII bytes, word-at-a-time in safe code.

/// Bytes examined per step of the block loop.
const BLOCK_BYTES: usize = 32;
/// High bit of every byte of a `u64`.
const HIGH_BITS: u64 = 0x8080_8080_8080_8080;

const _: () = assert!(BLOCK_BYTES.is_multiple_of(8));

/// Reads the `index`-th little-endian `u64` of a block.
#[inline(always)]
fn word(block: &[u8], index: usize) -> u64 {
    let start = index * 8;
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&block[start..start + 8]);
    u64::from_le_bytes(bytes)
}

/// Number of leading bytes of `bytes` that are ASCII (below 0x80).
#[inline]
#[must_use]
pub(crate) fn ascii_prefix_len(bytes: &[u8]) -> usize {
    let mut offset = 0;
    let (blocks, rest) = bytes.as_chunks::<BLOCK_BYTES>();
    for block in blocks {
        let any = word(block, 0) | word(block, 1) | word(block, 2) | word(block, 3);
        if any & HIGH_BITS != 0 {
            return offset + first_non_ascii_in_block(block);
        }
        offset += BLOCK_BYTES;
    }
    offset + rest.iter().position(|&b| b >= 0x80).unwrap_or(rest.len())
}

/// Position of the first non-ASCII byte of a block known to hold one.
#[inline]
fn first_non_ascii_in_block(block: &[u8]) -> usize {
    debug_assert_eq!(block.len(), BLOCK_BYTES);
    for index in 0..BLOCK_BYTES / 8 {
        let high = word(block, index) & HIGH_BITS;
        if high != 0 {
            return index * 8 + (high.trailing_zeros() / 8) as usize;
        }
    }
    debug_assert!(false, "block has no non-ASCII byte");
    BLOCK_BYTES
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_first_non_ascii_byte_everywhere() {
        for len in 0..100 {
            let mut bytes = vec![b'a'; len];
            assert_eq!(ascii_prefix_len(&bytes), len);
            for position in 0..len {
                bytes[position] = 0x80;
                assert_eq!(ascii_prefix_len(&bytes), position);
                bytes[position] = 0xFF;
                assert_eq!(ascii_prefix_len(&bytes), position);
                bytes[position] = b'a';
            }
        }
    }
}
