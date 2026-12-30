//! DEFLATE (RFC 1951), zlib (RFC 1950), CRC-32 and Adler-32, written from
//! scratch in safe Rust with no dependencies.
//!
//! # Scope
//!
//! This crate is pdf-common's compression foundation. It replaces `flate2`,
//! `miniz_oxide`, `zlib-rs`, `crc32fast` and `adler2` on the Rust side and
//! `pako` on the JavaScript side. Its consumers are PDF `FlateDecode`
//! streams (PNG predictors are applied by the PDF layer, not here), ZIP
//! archives (raw DEFLATE plus CRC-32) and PNG encoding.
//!
//! * [`inflate`] / [`inflate_with`] decode raw DEFLATE data;
//!   [`zlib_decompress`] / [`zlib_decompress_with`] decode zlib streams and
//!   verify the Adler-32 trailer.
//! * [`deflate`] / [`zlib_compress`] encode at levels 0 to 9 using
//!   hash-chain matching (greedy at levels 1 to 3, with accelerated
//!   skipping through incompressible regions; lazy at 4 to 9),
//!   statistics-driven block splitting, and per-block selection of stored,
//!   fixed-Huffman or dynamic-Huffman coding. Output is deterministic for a
//!   given input and level.
//! * [`crc32`] / [`Crc32`] and [`adler32`] / [`Adler32`] compute checksums.
//!
//! All APIs work on complete in-memory buffers; there is no streaming
//! interface, gzip container or preset-dictionary support.
//!
//! # Examples
//!
//! ```
//! let text = b"q 1 0 0 1 72 720 cm BT /F1 12 Tf (Hello) Tj ET Q\n".repeat(20);
//! let packed = pdfc_flate::zlib_compress(&text, 6);
//! assert!(packed.len() < text.len() / 4);
//! assert_eq!(pdfc_flate::zlib_decompress(&packed)?, text);
//! # Ok::<(), pdfc_flate::InflateError>(())
//! ```
//!
//! # Security
//!
//! * The only `unsafe` code is the call into a `#[target_feature]`
//!   function (x86-64 and `AArch64` checksum kernels, and BMI1/BMI2 builds of the
//!   inflate and deflate loops) after the CPU feature was detected at run
//!   time, plus the unaligned SIMD loads those kernels make from slices whose
//!   length was checked. Every other target, and every CPU without the
//!   features, runs the same portable safe code.
//! * Decoding never panics on malformed input; every defect is reported as
//!   an [`InflateError`].
//! * Output size is bounded by [`InflateOptions::max_output`] (1 GiB by
//!   default), which defends against decompression bombs; set it lower when
//!   handling untrusted documents. Memory used for output never exceeds that
//!   limit plus a few hundred bytes. The initial allocation is derived from
//!   the input size and capped at 32 MiB (and at the limit); beyond that the
//!   buffer only grows as decoded data actually arrives.
//! * Compression memory is bounded independently of the input: about
//!   384 KiB of match-finder tables plus one buffered block of sequences,
//!   in addition to the output itself.
//! * Back-references are checked against the data decoded so far, and
//!   Huffman tables are validated before use with the same rules as zlib
//!   (over-subscribed and incomplete codes are rejected, apart from the
//!   one-code and no-distance-code cases that encoders legitimately emit).
//! * Trailing bytes after the final DEFLATE block (or after the zlib
//!   trailer) are ignored, as PDF readers do.

mod adler32;
mod crc32;
mod deflate;
mod error;
mod inflate;
#[cfg(target_arch = "x86_64")]
mod simd;
mod tables;
#[cfg(test)]
mod test_data;
mod zlib;

pub use adler32::{Adler32, adler32};
pub use crc32::{Crc32, crc32};
pub use error::InflateError;
use std::ops::Range;

/// Default [`InflateOptions::max_output`]: 1 GiB.
const OUTPUT_BYTES_MAX_DEFAULT: usize = 1 << 30;

/// Settings for [`inflate_with`] and [`zlib_decompress_with`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InflateOptions {
    /// Largest number of decompressed bytes to produce; exceeding it fails
    /// with [`InflateError::OutputLimitExceeded`]. Default: 1 GiB.
    pub max_output: usize,
    /// Whether [`zlib_decompress_with`] requires the Adler-32 trailer and
    /// checks it. When `false`, the trailer may be missing or wrong.
    /// Ignored by [`inflate_with`]. Default: `true`.
    pub verify_checksum: bool,
    /// When the input ends early (missing final block or zlib trailer),
    /// return the bytes decoded so far instead of
    /// [`InflateError::UnexpectedEof`]. Real-world PDFs often contain
    /// truncated or checksum-less Flate streams that readers tolerate.
    /// Default: `false`.
    pub allow_truncated: bool,
}

impl Default for InflateOptions {
    fn default() -> Self {
        Self {
            max_output: OUTPUT_BYTES_MAX_DEFAULT,
            verify_checksum: true,
            allow_truncated: false,
        }
    }
}

/// Compresses `data` into a raw DEFLATE stream (RFC 1951).
///
/// `level` ranges from 0 (stored blocks only) through 1 (fastest) and 6
/// (default) to 9 (best compression); values above 9 behave as 9.
///
/// # Examples
///
/// ```
/// let packed = pdfc_flate::deflate(b"abcabcabcabcabcabc", 9);
/// assert_eq!(pdfc_flate::inflate(&packed)?, b"abcabcabcabcabcabc");
/// # Ok::<(), pdfc_flate::InflateError>(())
/// ```
#[must_use]
pub fn deflate(data: &[u8], level: u8) -> Vec<u8> {
    deflate::compress(data, level, Vec::new())
}

/// Compresses `data` into a zlib stream (RFC 1950): a two-byte header, the
/// raw DEFLATE data as produced by [`deflate`], and the big-endian Adler-32
/// of `data`. This is the format of PDF `FlateDecode` streams.
///
/// # Examples
///
/// ```
/// let packed = pdfc_flate::zlib_compress(b"BT /F1 12 Tf ET", 6);
/// assert_eq!(packed[0], 0x78);
/// ```
#[must_use]
pub fn zlib_compress(data: &[u8], level: u8) -> Vec<u8> {
    zlib::compress(data, level)
}

/// Decompresses a raw DEFLATE stream with [`InflateOptions::default`].
///
/// # Errors
///
/// Returns an [`InflateError`] if the data is malformed, truncated, or
/// decompresses to more than 1 GiB.
pub fn inflate(data: &[u8]) -> Result<Vec<u8>, InflateError> {
    inflate_with(data, &InflateOptions::default())
}

/// Decompresses a raw DEFLATE stream with explicit options.
///
/// # Errors
///
/// Returns an [`InflateError`] if the data is malformed, exceeds
/// `options.max_output`, or is truncated while `options.allow_truncated` is
/// `false`.
pub fn inflate_with(data: &[u8], options: &InflateOptions) -> Result<Vec<u8>, InflateError> {
    let decoded = inflate::decode(data, options.max_output, false, None);
    match decoded.status {
        Ok(_) => Ok(decoded.data),
        Err(InflateError::UnexpectedEof) if options.allow_truncated => Ok(decoded.data),
        Err(error) => Err(error),
    }
}

/// Decompresses a zlib stream with [`InflateOptions::default`], checking
/// the header and the Adler-32 trailer.
///
/// # Errors
///
/// Returns an [`InflateError`] if the header or data is malformed, the
/// checksum does not match, the stream is truncated, or the output would
/// exceed 1 GiB.
///
/// # Examples
///
/// ```
/// let packed = pdfc_flate::zlib_compress(b"stream data", 1);
/// assert_eq!(pdfc_flate::zlib_decompress(&packed)?, b"stream data");
/// # Ok::<(), pdfc_flate::InflateError>(())
/// ```
pub fn zlib_decompress(data: &[u8]) -> Result<Vec<u8>, InflateError> {
    zlib_decompress_with(data, &InflateOptions::default())
}

/// Decompresses a zlib stream with explicit options.
///
/// # Errors
///
/// Returns an [`InflateError`] if the header or data is malformed, the
/// output exceeds `options.max_output`, the checksum is wrong while
/// `options.verify_checksum` is `true`, or the stream is truncated while
/// `options.allow_truncated` is `false`.
///
/// # Examples
///
/// ```
/// use pdfc_flate::{InflateOptions, zlib_compress, zlib_decompress_with};
///
/// let mut packed = zlib_compress(b"page content", 6);
/// packed.truncate(packed.len() - 4); // drop the Adler-32 trailer
/// let lenient = InflateOptions { allow_truncated: true, ..InflateOptions::default() };
/// assert_eq!(zlib_decompress_with(&packed, &lenient)?, b"page content");
/// # Ok::<(), pdfc_flate::InflateError>(())
/// ```
pub fn zlib_decompress_with(
    data: &[u8],
    options: &InflateOptions,
) -> Result<Vec<u8>, InflateError> {
    zlib::decompress(data, options, None)
}

/// Decompresses a zlib stream like [`zlib_decompress_with`], showing the
/// output to `progress` as it settles, while it is still in cache.
///
/// `progress(settled, window)` is called every few tens of kilobytes of
/// output (and after each stored piece) with everything decoded so far,
/// split in two: `settled`, the bytes more than 32 KiB behind the end,
/// which decoding never reads again, and `window`, the most recent 32 KiB
/// (fewer at the start), which later back-references may still copy. The
/// callback may change `settled` in place, and the returned data contains
/// its changes; each call's `settled` extends the previous one. Bytes after
/// the last call's `settled` are seen only in the returned data. When a
/// checksum is verified, it covers the data as decoded, before any change.
///
/// # Errors
///
/// As [`zlib_decompress_with`].
///
/// # Examples
///
/// ```
/// use pdfc_flate::{InflateOptions, zlib_compress, zlib_decompress_with_progress};
///
/// let data = vec![7u8; 200_000];
/// let packed = zlib_compress(&data, 6);
/// let mut seen = 0;
/// let out = zlib_decompress_with_progress(&packed, &InflateOptions::default(), &mut |settled, _| {
///     settled[seen..].fill(1); // rewrite what was not seen before
///     seen = settled.len();
/// })?;
/// assert!(seen > 0 && out[..seen].iter().all(|&b| b == 1));
/// assert!(out[seen..].iter().all(|&b| b == 7));
/// # Ok::<(), pdfc_flate::InflateError>(())
/// ```
pub fn zlib_decompress_with_progress(
    data: &[u8],
    options: &InflateOptions,
    progress: &mut dyn FnMut(&mut [u8], &[u8]),
) -> Result<Vec<u8>, InflateError> {
    zlib::decompress(data, options, Some(progress))
}

/// Decompresses a zlib stream like [`zlib_decompress_with`], handing the
/// output to `part` piece by piece instead of returning it.
///
/// Only a few hundred kilobytes are held at any time, so very large streams
/// cost little memory and what they decode to stays in cache. The pieces
/// follow each other without gaps. When decompression fails, those decoded
/// before the damage have been handed over.
///
/// # Errors
///
/// As [`zlib_decompress_with`].
///
/// # Examples
///
/// ```
/// use pdfc_flate::{InflateOptions, zlib_compress, zlib_decompress_parts};
///
/// let data = vec![7u8; 1_000_000];
/// let packed = zlib_compress(&data, 6);
/// let mut count = 0;
/// zlib_decompress_parts(&packed, &InflateOptions::default(), &mut |part| {
///     assert!(part.iter().all(|&b| b == 7));
///     count += part.len();
/// })?;
/// assert_eq!(count, data.len());
/// # Ok::<(), pdfc_flate::InflateError>(())
/// ```
pub fn zlib_decompress_parts(
    data: &[u8],
    options: &InflateOptions,
    part: &mut dyn FnMut(&[u8]),
) -> Result<(), InflateError> {
    zlib::decompress_parts(data, options, inflate::Parts::Lent(part))
}

/// Takes what [`zlib_decompress_buffers`] decodes.
pub trait Buffers {
    /// A buffer to decode into. What it holds does not matter: one that was
    /// used before saves the time to make a new one.
    fn fresh(&mut self) -> Vec<u8>;
    /// Takes a buffer, of which `new` is what follows on the one before.
    /// Before it, the buffer holds the last 32 KiB of what came earlier,
    /// unless nothing did; what is behind it means nothing.
    fn full(&mut self, buffer: Vec<u8>, new: Range<usize>);
}

/// Decompresses a zlib stream like [`zlib_decompress_parts`], giving away
/// the buffers it decodes into: others can go on with them without a copy.
///
/// # Errors
///
/// As [`zlib_decompress_with`].
pub fn zlib_decompress_buffers(
    data: &[u8],
    options: &InflateOptions,
    buffers: &mut dyn Buffers,
) -> Result<(), InflateError> {
    zlib::decompress_parts(data, options, inflate::Parts::Given(buffers))
}

/// Decompresses a zlib stream like [`zlib_decompress_buffers`], on up to
/// `threads` threads besides this one, which takes the output.
///
/// Together the threads do more work than one alone, a third more or so, and
/// hold a few megabytes each. So this pays for streams of many megabytes
/// that others wait for. Small streams, those whose checksum is to be
/// verified, and those with nothing but stored or fixed blocks are decoded on
/// one thread as ever.
///
/// # Errors
///
/// As [`zlib_decompress_with`].
///
/// # Examples
///
/// ```
/// use pdfc_flate::{Buffers, InflateOptions, zlib_compress, zlib_decompress_split};
///
/// struct Count(usize);
/// impl Buffers for Count {
///     fn fresh(&mut self) -> Vec<u8> {
///         Vec::new()
///     }
///     fn full(&mut self, _: Vec<u8>, new: std::ops::Range<usize>) {
///         self.0 += new.len();
///     }
/// }
/// let packed = zlib_compress(b"0 0 m 1 1 l S ", 6);
/// let options = InflateOptions { verify_checksum: false, ..InflateOptions::default() };
/// let mut count = Count(0);
/// zlib_decompress_split(&packed, &options, 4, &mut count)?;
/// assert_eq!(count.0, 14);
/// # Ok::<(), pdfc_flate::InflateError>(())
/// ```
pub fn zlib_decompress_split(
    data: &[u8],
    options: &InflateOptions,
    threads: usize,
    buffers: &mut dyn Buffers,
) -> Result<(), InflateError> {
    zlib::decompress_split(data, options, threads, buffers)
}
