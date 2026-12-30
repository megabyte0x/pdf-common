//! DEFLATE decoder (RFC 1951) over a complete in-memory stream.

mod bits;
mod block;
mod output;
mod split;
mod table;

use std::sync::OnceLock;

use crate::InflateError;
use crate::tables::{FIXED_DIST_LENGTHS, FIXED_LITLEN_LENGTHS};
use bits::BitReader;
use output::Output;
pub(crate) use output::{Parts, Progress};
pub(crate) use split::decode_split;
use table::{Alphabet, DistTable, LitLenTable};

/// Initial output size guess, as a multiple of the input size, for streams
/// that start with a compressed block.
const EXPANSION_GUESS: usize = 16;

/// Bits in a block header: the final-block flag and the two-bit block type.
const BLOCK_HEADER_BITS: u32 = 3;

/// Result of decoding a raw DEFLATE stream.
pub(crate) struct Decoded {
    /// Everything decoded, complete or not.
    pub(crate) data: Vec<u8>,
    /// `Ok(n)` with the number of input bytes the stream occupied, or the
    /// error that stopped decoding.
    pub(crate) status: Result<usize, InflateError>,
    /// Adler-32 of `data`, if it was requested.
    pub(crate) adler: Option<u32>,
}

/// The fixed literal/length and distance tables, built once per process.
fn fixed_tables() -> &'static (LitLenTable, DistTable) {
    static FIXED: OnceLock<(LitLenTable, DistTable)> = OnceLock::new();
    FIXED.get_or_init(|| {
        let mut litlen = LitLenTable::new();
        let mut dist = DistTable::new();
        // The fixed code lengths are complete, valid codes.
        let built = litlen
            .build(&FIXED_LITLEN_LENGTHS, Alphabet::LitLen)
            .and_then(|()| dist.build(&FIXED_DIST_LENGTHS, Alphabet::Dist));
        assert!(built.is_ok());
        (litlen, dist)
    })
}

/// Decodes the raw DEFLATE stream at the start of `input`, producing at most
/// `limit` bytes. Bytes after the final block are ignored. With `adler`,
/// the Adler-32 of the output is computed while it is still in cache.
pub(crate) fn decode(
    input: &[u8],
    limit: usize,
    adler_requested: bool,
    progress: Option<Progress<'_>>,
) -> Decoded {
    // Stored data expands by nothing; compressed data typically by 2-10x.
    // Reserving generously costs only address space (untouched capacity is
    // never written) and avoids copying the output as it grows.
    let first_block_stored = input.first().is_some_and(|&b| b & 0b110 == 0);
    let hint = if first_block_stored {
        input.len()
    } else {
        input.len().saturating_mul(EXPANSION_GUESS)
    };
    let mut out = Output::new(hint, limit, adler_requested, progress);
    let status = decode_blocks(input, 0, &mut out);
    let (data, adler) = out.finish();
    assert!(data.len() <= limit);
    assert!(status.is_err() || status.is_ok_and(|end| end <= input.len()));
    assert_eq!(adler.is_some(), adler_requested);
    Decoded {
        data,
        status,
        adler,
    }
}

/// Like [`decode`], handing the output over in parts as it is decoded.
pub(crate) fn decode_parts(
    input: &[u8],
    limit: usize,
    adler_requested: bool,
    parts: Parts<'_>,
) -> (Result<usize, InflateError>, Option<u32>) {
    let mut out = Output::in_parts(limit, adler_requested, parts);
    let status = decode_blocks(input, 0, &mut out);
    (status, out.finish_parts())
}

/// Decodes one block. Returns whether it was the final one.
#[inline(always)]
fn decode_block(
    bits: &mut BitReader<'_>,
    out: &mut Output<'_>,
    litlen: &mut LitLenTable,
    dist: &mut DistTable,
) -> Result<bool, InflateError> {
    bits.refill();
    let header = bits.take_buffered(BLOCK_HEADER_BITS);
    bits.check()?;
    match header >> 1 {
        0 => block::stored(bits, out)?,
        1 => {
            let (fixed_litlen, fixed_dist) = fixed_tables();
            block::huffman(bits, out, fixed_litlen, fixed_dist)?;
        }
        2 => {
            block::read_dynamic_tables(bits, litlen, dist)?;
            block::huffman(bits, out, litlen, dist)?;
        }
        _ => return Err(InflateError::InvalidBlockType),
    }
    Ok(header & 1 != 0)
}

/// Decodes with the decoder compiled for BMI2 when the CPU has it: its
/// shift and bit-extract instructions take the shift count in any register
/// and need one micro-op, which speeds up the bit-reader arithmetic.
fn decode_blocks(input: &[u8], from: usize, out: &mut Output<'_>) -> Result<usize, InflateError> {
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("bmi1") && std::is_x86_feature_detected!("bmi2") {
        #[allow(unsafe_code)]
        // SAFETY: `decode_blocks_bmi` only requires `bmi1` and `bmi2`, both
        // checked just above.
        return unsafe { decode_blocks_bmi(input, from, out) };
    }
    decode_blocks_generic(input, from, out)
}

/// [`decode_blocks_generic`] compiled with BMI1 and BMI2 enabled.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "bmi1,bmi2")]
fn decode_blocks_bmi(
    input: &[u8],
    from: usize,
    out: &mut Output<'_>,
) -> Result<usize, InflateError> {
    decode_blocks_generic(input, from, out)
}

/// Decodes blocks from bit `from` until the final one, returning the number of input bytes
/// the stream occupied.
///
/// Every block that does not fail consumes at least its three header bits
/// of real input (a header read from the zero padding past the end fails
/// the overrun check), and the reader never moves backwards. So a stream of
/// `n` bytes holds at most `8 * n / 3` blocks, and the loop below fails or
/// returns within one more iteration than that.
#[inline(always)]
fn decode_blocks_generic(
    input: &[u8],
    from: usize,
    out: &mut Output<'_>,
) -> Result<usize, InflateError> {
    let mut bits = BitReader::at(input, from);
    let mut litlen = LitLenTable::new();
    let mut dist = DistTable::new();
    let block_count_max = input.len().saturating_mul(8) / BLOCK_HEADER_BITS as usize + 1;
    for _ in 0..block_count_max {
        if decode_block(&mut bits, out, &mut litlen, &mut dist)? {
            return bits.align_to_byte();
        }
    }
    // Unreachable, as argued above; running out of blocks to read is the
    // same condition as running out of input.
    Err(InflateError::UnexpectedEof)
}

#[cfg(test)]
mod tests {
    #[cfg(target_arch = "x86_64")]
    use super::Output;
    use super::decode;
    use crate::test_data::{Rng, mixed};
    #[cfg(target_arch = "x86_64")]
    use crate::test_data::{skewed, text};

    /// Compressed streams of every level over varied inputs, plus damaged
    /// copies (truncated, and with a flipped byte).
    #[cfg(target_arch = "x86_64")]
    fn streams() -> Vec<Vec<u8>> {
        let mut rng = Rng::new(0x001F_1A7E);
        let mut out = Vec::new();
        for len in [0, 1, 17, 1_001, 40_003, 150_001] {
            let inputs = [
                mixed(&mut rng, len),
                text(&mut rng, len),
                skewed(&mut rng, len),
                rng.bytes(len),
            ];
            for data in inputs {
                for level in [0, 1, 2, 4, 6, 9] {
                    let packed = crate::deflate(&data, level);
                    for cut in [packed.len() / 3, packed.len().saturating_sub(1)] {
                        out.push(packed[..cut].to_vec());
                    }
                    if !packed.is_empty() {
                        let mut flipped = packed.clone();
                        let at = rng.below(flipped.len());
                        flipped[at] ^= 0x10;
                        out.push(flipped);
                    }
                    out.push(packed);
                }
            }
        }
        out
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    #[allow(unsafe_code)]
    fn bmi_decoder_matches_generic() {
        if !(std::is_x86_feature_detected!("bmi1") && std::is_x86_feature_detected!("bmi2")) {
            return;
        }
        for stream in streams() {
            let mut a = Output::new(stream.len(), usize::MAX, true, None);
            let status_a = super::decode_blocks_generic(&stream, 0, &mut a);
            let mut b = Output::new(stream.len(), usize::MAX, true, None);
            // SAFETY: `bmi1` and `bmi2` were detected above.
            let status_b = unsafe { super::decode_blocks_bmi(&stream, 0, &mut b) };
            assert_eq!(status_a, status_b);
            assert_eq!(a.finish(), b.finish());
        }
    }

    #[test]
    fn output_limit_and_checksum() {
        let mut rng = Rng::new(3);
        let data = mixed(&mut rng, 100_003);
        let packed = crate::deflate(&data, 6);
        let full = decode(&packed, usize::MAX, true, None);
        assert_eq!(full.status.map(|_| ()), Ok(()));
        assert_eq!(full.data, data);
        assert_eq!(full.adler, Some(crate::adler32(&data)));
        let cut = decode(&packed, 50_000, false, None);
        assert!(cut.status.is_err());
        assert!(cut.data.len() <= 50_000);
        assert_eq!(cut.data[..], data[..cut.data.len()]);
    }
}
