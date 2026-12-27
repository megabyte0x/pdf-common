//! Error type for decompression.

use core::fmt;

/// Why a DEFLATE or zlib stream could not be decompressed.
///
/// Every variant describes malformed or unsupported input, or a limit set by
/// the caller; decompression never panics on untrusted data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum InflateError {
    /// The two-byte zlib header is malformed: wrong compression method, a
    /// window size above 32 KiB, or a failing header check value.
    InvalidHeader,
    /// The zlib header asks for a preset dictionary, which PDF, ZIP and PNG
    /// never use and this crate does not support.
    PresetDictionary,
    /// A block header uses the reserved block type 3.
    InvalidBlockType,
    /// A stored block's length does not match its one's-complement copy.
    InvalidStoredLength,
    /// A dynamic block describes Huffman codes that cannot be decoded:
    /// over-subscribed or incomplete code lengths, too many symbols, a repeat
    /// code with nothing to repeat or running past the end, or no
    /// end-of-block code.
    InvalidHuffmanTable,
    /// The bit stream contains a code that is unused by the current Huffman
    /// table, or a reserved length or distance symbol.
    InvalidSymbol,
    /// A back-reference points before the start of the output.
    DistanceTooFar,
    /// The input ended before the final block (or the zlib trailer) was
    /// complete.
    UnexpectedEof,
    /// The zlib Adler-32 trailer does not match the decompressed data.
    ChecksumMismatch,
    /// Decompressed data would exceed the caller's `max_output` limit.
    OutputLimitExceeded,
}

impl fmt::Display for InflateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::InvalidHeader => "invalid zlib header",
            Self::PresetDictionary => "zlib stream requires an unsupported preset dictionary",
            Self::InvalidBlockType => "invalid DEFLATE block type",
            Self::InvalidStoredLength => "stored block length does not match its complement",
            Self::InvalidHuffmanTable => "invalid Huffman code lengths in dynamic block",
            Self::InvalidSymbol => "invalid Huffman code or reserved symbol",
            Self::DistanceTooFar => "back-reference distance exceeds the decoded output",
            Self::UnexpectedEof => "compressed data ended unexpectedly",
            Self::ChecksumMismatch => "Adler-32 checksum mismatch",
            Self::OutputLimitExceeded => "decompressed size exceeds the configured limit",
        };
        f.write_str(message)
    }
}

impl std::error::Error for InflateError {}
