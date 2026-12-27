//! The lossless format, VP8L (RFC 9649 section 3): decoder and encoder.

pub(crate) mod bit_reader;
pub(crate) mod bit_writer;
pub(crate) mod decode;
pub(crate) mod enc_transform;
pub(crate) mod encode;
pub(crate) mod entropy;
pub(crate) mod huffman;
pub(crate) mod huffman_enc;
pub(crate) mod lz77;
pub(crate) mod transform;
#[cfg(target_arch = "x86_64")]
mod transform_sse2;

/// First byte of every VP8L bitstream.
pub(crate) const SIGNATURE: u8 = 0x2f;
/// Number of length prefix codes (in the green alphabet after 256 literals).
pub(crate) const NUM_LENGTH_CODES: usize = 24;
/// Number of distance prefix codes.
pub(crate) const NUM_DISTANCE_CODES: usize = 40;
/// Size of the red, blue and alpha alphabets.
pub(crate) const NUM_LITERAL_CODES: usize = 256;
/// Longest allowed prefix code, in bits.
pub(crate) const CODE_LENGTH_MAX: usize = 15;
/// Number of code-length code symbols.
pub(crate) const NUM_CODE_LENGTH_CODES: usize = 19;
/// Order in which code-length code lengths are stored (section 6.2.1).
pub(crate) const CODE_LENGTH_ORDER: [usize; NUM_CODE_LENGTH_CODES] = [
    17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
];
/// Largest colour cache, in bits of index.
pub(crate) const COLOR_CACHE_BITS_MAX: u32 = 11;
/// Multiplier of the colour cache hash (section 5.2.3).
pub(crate) const COLOR_CACHE_MULTIPLIER: u32 = 0x1e35_a7bd;
/// Longest backward reference, in pixels.
pub(crate) const COPY_LENGTH_MAX: usize = 4096;

/// The 120 short distance codes of section 5.2.2 as `(dx, dy)`: the
/// referenced pixel lies `dy` rows up and `dx` columns to the left.
#[rustfmt::skip]
pub(crate) const DISTANCE_MAP: [(i8, i8); 120] = [
    (0, 1), (1, 0), (1, 1), (-1, 1), (0, 2), (2, 0), (1, 2), (-1, 2), (2, 1), (-2, 1),
    (2, 2), (-2, 2), (0, 3), (3, 0), (1, 3), (-1, 3), (3, 1), (-3, 1), (2, 3), (-2, 3),
    (3, 2), (-3, 2), (0, 4), (4, 0), (1, 4), (-1, 4), (4, 1), (-4, 1), (3, 3), (-3, 3),
    (2, 4), (-2, 4), (4, 2), (-4, 2), (0, 5), (3, 4), (-3, 4), (4, 3), (-4, 3), (5, 0),
    (1, 5), (-1, 5), (5, 1), (-5, 1), (2, 5), (-2, 5), (5, 2), (-5, 2), (4, 4), (-4, 4),
    (3, 5), (-3, 5), (5, 3), (-5, 3), (0, 6), (6, 0), (1, 6), (-1, 6), (6, 1), (-6, 1),
    (2, 6), (-2, 6), (6, 2), (-6, 2), (4, 5), (-4, 5), (5, 4), (-5, 4), (3, 6), (-3, 6),
    (6, 3), (-6, 3), (0, 7), (7, 0), (1, 7), (-1, 7), (5, 5), (-5, 5), (7, 1), (-7, 1),
    (4, 6), (-4, 6), (6, 4), (-6, 4), (2, 7), (-2, 7), (7, 2), (-7, 2), (3, 7), (-3, 7),
    (7, 3), (-7, 3), (5, 6), (-5, 6), (6, 5), (-6, 5), (8, 0), (4, 7), (-4, 7), (7, 4),
    (-7, 4), (8, 1), (8, 2), (6, 6), (-6, 6), (8, 3), (5, 7), (-5, 7), (7, 5), (-7, 5),
    (8, 4), (6, 7), (-6, 7), (7, 6), (-7, 6), (8, 5), (7, 7), (-7, 7), (8, 6), (8, 7),
];

/// Colour cache slot of `argb` for a cache of `1 << bits` entries.
#[inline]
pub(crate) fn cache_index(argb: u32, bits: u32) -> usize {
    debug_assert!((1..=COLOR_CACHE_BITS_MAX).contains(&bits));
    (argb.wrapping_mul(COLOR_CACHE_MULTIPLIER) >> (32 - bits)) as usize
}

/// Splits a length or distance (1-based) into prefix code, extra-bit count
/// and extra-bit value (section 5.2.2, inverted).
#[inline]
pub(crate) fn prefix_encode(value: u32) -> (u32, u32, u32) {
    debug_assert!(value >= 1);
    let v = value - 1;
    if v < 4 {
        return (v, 0, 0);
    }
    let high = v.ilog2();
    let second = (v >> (high - 1)) & 1;
    let extra_bits = high - 1;
    let code = 2 * high + second;
    (code, extra_bits, v & ((1 << extra_bits) - 1))
}

/// Number of blocks of `1 << bits` needed to cover `size`.
#[inline]
pub(crate) fn subsample_size(size: usize, bits: u32) -> usize {
    (size + (1 << bits) - 1) >> bits
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The decoding rule of section 5.2.2, used to check the encoder side.
    fn prefix_decode(code: u32, extra: u32) -> u32 {
        if code < 4 {
            return code + 1;
        }
        let extra_bits = (code - 2) >> 1;
        let offset = (2 + (code & 1)) << extra_bits;
        offset + extra + 1
    }

    #[test]
    fn prefix_coding_round_trips() {
        for value in 1..=1_048_576u32 {
            let (code, bits, extra) = prefix_encode(value);
            assert!(code < 40);
            assert!(extra < (1 << bits) || bits == 0);
            assert_eq!(prefix_decode(code, extra), value);
        }
        assert_eq!(prefix_encode(4096).0, 23);
    }
}
