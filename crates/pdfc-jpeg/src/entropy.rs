//! Huffman coding of quantized blocks (T.81 F.1.2). Symbol generation is
//! shared between a direct writer and a statistics-gathering pass used for
//! optimized tables.

use crate::EncodeError;
use crate::bitwriter::{BitWriter, SYMBOL_BITS_MAX};
use crate::huffman::HuffmanCodes;

/// Table slots: DC/AC for luminance and chrominance.
pub(crate) const DC_LUMA: usize = 0;
pub(crate) const AC_LUMA: usize = 1;
pub(crate) const DC_CHROMA: usize = 2;
pub(crate) const AC_CHROMA: usize = 3;

/// Upper bound on tokens recorded for one block: 1 DC + at most 63 AC, ZRL
/// or EOB symbols, plus one slot for a restart marker.
const BLOCK_TOKENS_MAX: usize = 65;
/// Upper bound on entropy-coded bytes for one block, including stuffing.
const BLOCK_BYTES_MAX: usize = 64 * SYMBOL_BITS_MAX as usize / 8 * 2 + 8;

/// Largest DC difference category: differences span -2047..=2047.
const DC_CATEGORY_MAX: u32 = 11;
/// Largest AC coefficient category: coefficients span -1023..=1023.
const AC_CATEGORY_MAX: u32 = 10;

// A 16-bit code plus the magnitude bits of the largest category is one put.
const _: () = assert!(16 + DC_CATEGORY_MAX <= SYMBOL_BITS_MAX);
// Magnitude bits travel in the low 16 bits of a gathered token.
const _: () = assert!(DC_CATEGORY_MAX <= 16);

/// Receives Huffman symbols together with their appended magnitude bits.
pub(crate) trait Sink {
    /// Emits `symbol` from table slot `table`, followed by the low `nbits`
    /// bits of `extra`.
    fn emit(&mut self, table: usize, symbol: u8, nbits: u32, extra: u32);
    /// Inserts restart marker `RSTn`.
    fn restart(&mut self, n: u8);
    /// Makes room for `blocks` more blocks without reallocating mid-row.
    fn reserve_blocks(&mut self, blocks: usize) -> Result<(), EncodeError>;
}

/// Magnitude category (number of bits) of a coefficient value.
#[inline]
pub(crate) fn category(v: i32) -> u32 {
    debug_assert!((-2047..=2047).contains(&v));
    32 - v.unsigned_abs().leading_zeros()
}

/// Extra bits for `v` in category `nbits`: `v` itself if positive, the
/// one's complement of `|v|` if negative.
#[inline]
pub(crate) fn magnitude_bits(v: i32, nbits: u32) -> u32 {
    let adj = if v < 0 { v - 1 } else { v };
    (adj as u32) & ((1u32 << nbits) - 1)
}

/// Codes one block given in zig-zag order, updating the DC predictor.
/// `mask` has bit `k` set for every non-zero AC coefficient at zig-zag
/// position `k` (bit 0 clear).
#[inline]
pub(crate) fn encode_block<S: Sink>(
    sink: &mut S,
    block: &[i16; 64],
    mut mask: u64,
    pred: &mut i16,
    dc: usize,
    ac: usize,
) {
    debug_assert!(dc == DC_LUMA || dc == DC_CHROMA);
    debug_assert!(ac == AC_LUMA || ac == AC_CHROMA);
    debug_assert_eq!(mask & 1, 0);
    let diff = i32::from(block[0]) - i32::from(*pred);
    *pred = block[0];
    let nbits = category(diff);
    debug_assert!(nbits <= DC_CATEGORY_MAX);
    sink.emit(dc, nbits as u8, nbits, magnitude_bits(diff, nbits));

    let mut last = 0u32;
    // Each pass clears one of the at most 63 set bits of `mask`.
    while mask != 0 {
        let pos = mask.trailing_zeros();
        mask &= mask - 1;
        let mut run = pos - last - 1;
        while run > 15 {
            sink.emit(ac, 0xF0, 0, 0);
            run -= 16;
        }
        let v = i32::from(block[pos as usize]);
        let nbits = category(v);
        debug_assert!(run <= 15 && (1..=AC_CATEGORY_MAX).contains(&nbits));
        sink.emit(
            ac,
            ((run << 4) | nbits) as u8,
            nbits,
            magnitude_bits(v, nbits),
        );
        last = pos;
    }
    if last != 63 {
        sink.emit(ac, 0x00, 0, 0);
    }
}

/// Payload bits of a [`packed_codes`] entry: at most 27 of them leave five
/// bits for the total length.
const PACKED_SIZE_SHIFT: u32 = 27;
const _: () = assert!(SYMBOL_BITS_MAX <= PACKED_SIZE_SHIFT);

/// For each symbol, its code shifted left to make room for the magnitude
/// bits its low nibble announces, and above that the length of both.
pub(crate) fn packed_codes(codes: &HuffmanCodes) -> [u32; 256] {
    std::array::from_fn(|symbol| {
        let extra = (symbol & 15) as u32;
        let size = u32::from(codes.size[symbol]) + extra;
        (size << PACKED_SIZE_SHIFT) | (u32::from(codes.code[symbol]) << extra)
    })
}

/// Splits a [`packed_codes`] entry into the shifted code and the length.
#[inline(always)]
pub(crate) fn unpack_code(entry: u32) -> (u32, u32) {
    (
        entry & ((1 << PACKED_SIZE_SHIFT) - 1),
        entry >> PACKED_SIZE_SHIFT,
    )
}

/// Writes symbols straight to the bit stream with fixed tables.
pub(crate) struct DirectSink<'a> {
    pub(crate) writer: BitWriter,
    pub(crate) codes: [&'a HuffmanCodes; 4],
}

impl Sink for DirectSink<'_> {
    #[inline]
    fn emit(&mut self, table: usize, symbol: u8, nbits: u32, extra: u32) {
        let codes = self.codes[table];
        let code = u32::from(codes.code[usize::from(symbol)]);
        let size = u32::from(codes.size[usize::from(symbol)]);
        // Every symbol the block coder emits has a code in these tables.
        debug_assert!(size > 0);
        self.writer
            .put(u64::from((code << nbits) | extra), size + nbits);
    }

    fn restart(&mut self, n: u8) {
        self.writer.restart(n);
    }

    fn reserve_blocks(&mut self, blocks: usize) -> Result<(), EncodeError> {
        let bytes = blocks.saturating_mul(BLOCK_BYTES_MAX).saturating_add(16);
        self.writer
            .buffer_mut()
            .try_reserve(bytes)
            .map_err(|_| EncodeError::OutOfMemory)
    }
}

const RESTART_FLAG: u32 = 1 << 31;
/// Bits 24–25 of a gathered token: the table slot.
const TABLE_MASK: u32 = 3 << 24;

/// Records symbols compactly and counts their frequencies so optimal tables
/// can be built before anything is written.
///
/// Token layout: bit 31 restart flag, bits 24–25 table slot, bits 16–23
/// symbol, bits 0–15 magnitude bits. The magnitude bit count is implied by
/// the symbol (its low nibble for AC, the whole symbol for DC).
pub(crate) struct GatherSink {
    pub(crate) tokens: Vec<u32>,
    pub(crate) freq: [[u32; 256]; 4],
}

impl GatherSink {
    pub(crate) fn new() -> Self {
        Self {
            tokens: Vec::new(),
            freq: [[0; 256]; 4],
        }
    }

    /// Writes the recorded symbols with the given (final) tables.
    pub(crate) fn replay(&self, mut writer: BitWriter, codes: [&HuffmanCodes; 4]) -> BitWriter {
        let mut packed = [0u32; 4 * 256];
        for (entries, table) in packed.as_chunks_mut::<256>().0.iter_mut().zip(codes) {
            *entries = packed_codes(table);
        }
        for &t in &self.tokens {
            debug_assert_eq!(t & !(RESTART_FLAG | TABLE_MASK | 0x00FF_FFFF), 0);
            if t & RESTART_FLAG != 0 {
                writer.restart((t >> 16) as u8);
                continue;
            }
            let (code, size) = unpack_code(packed[((t >> 16) & 1023) as usize]);
            writer.put(u64::from(code | (t & 0xFFFF)), size);
        }
        writer
    }
}

impl Sink for GatherSink {
    #[inline]
    fn emit(&mut self, table: usize, symbol: u8, _nbits: u32, extra: u32) {
        debug_assert!(table < 4);
        debug_assert!(extra <= 0xFFFF);
        self.freq[table][usize::from(symbol)] += 1;
        self.tokens
            .push(((table as u32) << 24) | (u32::from(symbol) << 16) | (extra & 0xFFFF));
    }

    fn restart(&mut self, n: u8) {
        assert!(n < 8);
        self.tokens.push(RESTART_FLAG | (u32::from(n) << 16));
    }

    fn reserve_blocks(&mut self, blocks: usize) -> Result<(), EncodeError> {
        let n = blocks.saturating_mul(BLOCK_TOKENS_MAX);
        self.tokens
            .try_reserve(n)
            .map_err(|_| EncodeError::OutOfMemory)
    }
}
