//! Decoding of the three DEFLATE block types.

use super::bits::{BitReader, REFILL_BITS_MIN};
use super::output::{FAST_ROOM_BYTES, Output, SLACK_BYTES, copy_match_unchecked};
use super::split::CHUNK_OUTPUT_BYTES_MAX;
use super::table::{
    Alphabet, CODELEN_TABLE_BITS, CodeLenTable, DOUBLE_LITERAL, DistTable, END_OF_BLOCK, INVALID,
    LITERAL, LITERAL_LENGTH, LITLEN_TABLE_BITS, LitLenTable, SUBTABLE, entry_len, entry_value,
    extra_bits, match_length,
};
use crate::InflateError;
use crate::tables::{
    CODE_LENGTH_MAX, CODELEN_CODE_LENGTH_MAX, CODELEN_ORDER, CODELEN_SYMBOL_COUNT,
    DIST_SYMBOL_COUNT, END_OF_BLOCK as EOB_SYMBOL, LITLEN_SYMBOL_COUNT, MATCH_LENGTH_MAX,
    WINDOW_SIZE_BYTES,
};

/// Bits one length or distance can take in the fast loop: a 15-bit length
/// code with 5 extra bits and a 15-bit distance code with 13 extra bits.
const MATCH_BITS_MAX: u32 = 15 + 5 + 15 + 13;
// After a refill and one match, the fast loop still has enough real bits buffered to look up the next literal/length entry.
const _: () = assert!(REFILL_BITS_MIN + 8 - MATCH_BITS_MAX >= LITLEN_TABLE_BITS);
// The code-length code is read with primary lookups alone, so every
// code-length code must fit in the primary table.
const _: () = assert!(CODELEN_CODE_LENGTH_MAX <= CODELEN_TABLE_BITS);

/// Copies a stored (uncompressed) block. On truncated input the bytes that
/// are present are still appended before reporting `UnexpectedEof`.
pub(super) fn stored(bits: &mut BitReader<'_>, out: &mut Output<'_>) -> Result<(), InflateError> {
    let start = bits.align_to_byte()?;
    let input = bits.input();
    let Some(header) = input.get(start..start.saturating_add(4)) else {
        return Err(InflateError::UnexpectedEof);
    };
    let len = u16::from_le_bytes([header[0], header[1]]);
    let nlen = u16::from_le_bytes([header[2], header[3]]);
    if len != !nlen {
        return Err(InflateError::InvalidStoredLength);
    }
    let data_start = start + 4;
    let len = usize::from(len);
    let available = &input[data_start..];
    let present = &available[..len.min(available.len())];
    out.extend(present)?;
    if present.len() < len {
        return Err(InflateError::UnexpectedEof);
    }
    assert!(data_start + len <= input.len());
    bits.seek(data_start + len);
    Ok(())
}

/// Reads a dynamic block's code descriptions (RFC 1951 section 3.2.7) and
/// builds its literal/length and distance tables.
pub(super) fn read_dynamic_tables(
    bits: &mut BitReader<'_>,
    litlen: &mut LitLenTable,
    dist: &mut DistTable,
) -> Result<(), InflateError> {
    bits.refill();
    let hlit = bits.take_buffered(5) as usize + 257;
    let hdist = bits.take_buffered(5) as usize + 1;
    let hclen = bits.take_buffered(4) as usize + 4;
    if hlit > LITLEN_SYMBOL_COUNT || hdist > DIST_SYMBOL_COUNT {
        return Err(InflateError::InvalidHuffmanTable);
    }
    assert!(hlit > EOB_SYMBOL && hdist >= 1);
    assert!(hclen <= CODELEN_SYMBOL_COUNT);

    let mut codelen_lengths = [0u8; CODELEN_SYMBOL_COUNT];
    for &symbol in &CODELEN_ORDER[..hclen] {
        codelen_lengths[symbol] = bits.take(3) as u8;
    }
    bits.check()?;
    let mut codelen = CodeLenTable::new();
    codelen.build(&codelen_lengths, Alphabet::CodeLen)?;

    let total = hlit + hdist;
    let mut lengths = [0u8; LITLEN_SYMBOL_COUNT + DIST_SYMBOL_COUNT];
    let mut filled = 0;
    // Every iteration fills at least one length or fails, so the loop runs
    // at most `total` (at most 316) times.
    while filled < total {
        bits.refill();
        let entry = codelen.primary(bits.peek());
        if entry & INVALID != 0 {
            return Err(invalid_or_eof(bits, InflateError::InvalidHuffmanTable));
        }
        bits.consume(entry_len(entry));
        let symbol = entry_value(entry);
        let (value, repeat) = match symbol {
            0..=15 => (symbol as u8, 1),
            16 => {
                let Some(&previous) = filled.checked_sub(1).and_then(|i| lengths.get(i)) else {
                    return Err(InflateError::InvalidHuffmanTable);
                };
                (previous, 3 + bits.take_buffered(2) as usize)
            }
            17 => (0, 3 + bits.take_buffered(3) as usize),
            _ => (0, 11 + bits.take_buffered(7) as usize),
        };
        bits.check()?;
        let end = filled + repeat;
        if end > total {
            return Err(InflateError::InvalidHuffmanTable);
        }
        debug_assert!(end > filled);
        lengths[filled..end].fill(value);
        filled = end;
    }
    assert_eq!(filled, total);

    if lengths[EOB_SYMBOL] == 0 {
        return Err(InflateError::InvalidHuffmanTable);
    }
    litlen.build(&lengths[..hlit], Alphabet::LitLen)?;
    dist.build(&lengths[hlit..total], Alphabet::Dist)?;
    Ok(())
}

/// An unassigned code read where the input may have been cut short is
/// reported as truncation rather than corruption, so lenient callers can keep
/// the output decoded so far.
fn invalid_or_eof(bits: &BitReader<'_>, error: InflateError) -> InflateError {
    if bits.exhausted_within(CODE_LENGTH_MAX) {
        InflateError::UnexpectedEof
    } else {
        error
    }
}

/// Outcome of a run of the fast decoding loop.
enum Fast {
    /// The end-of-block symbol was decoded.
    EndOfBlock,
    /// Too little input or output room is left; continue carefully.
    Slow,
}

/// Decodes one Huffman-coded block's symbols until end-of-block.
#[inline(always)]
pub(super) fn huffman(
    bits: &mut BitReader<'_>,
    out: &mut Output<'_>,
    litlen: &LitLenTable,
    dist: &DistTable,
) -> Result<(), InflateError> {
    // Every iteration that does not return writes at least one byte in
    // `slow_symbol`, and the output refuses to grow past its limit, so the
    // loop runs at most `limit + 1` times.
    loop {
        out.prepare_fast();
        if let Fast::EndOfBlock = fast_loop(bits, out, litlen, dist)? {
            return Ok(());
        }
        let length_before = out.len();
        if slow_symbol(bits, out, litlen, dist)? {
            return Ok(());
        }
        debug_assert!(out.len() > length_before);
    }
}

/// Input bytes the fast loop needs ahead of it at the start of an iteration,
/// which refills twice: a refill moves on by seven bytes at most and reads
/// eight.
const FAST_INPUT_BYTES: usize = 7 + 8;
/// Literal entries that an iteration of the fast loop takes before a match.
const FAST_LITERAL_ENTRIES: usize = 3;
// Each holds two literals at most, and the entry of the match one more.
const _: () = assert!(FAST_ROOM_BYTES >= 2 * FAST_LITERAL_ENTRIES + 1 + MATCH_LENGTH_MAX);
// Three of them leave enough bits to look up the entry that follows.
const _: () =
    assert!(FAST_LITERAL_ENTRIES as u32 * LITLEN_TABLE_BITS + LITLEN_TABLE_BITS <= REFILL_BITS_MIN);

/// Decodes symbols while enough input remains for two refills and the output
/// has room for some literals, a maximal match and slack, so no end-of-input
/// checks are needed per symbol. The bit reader's state lives in locals for
/// the duration.
///
/// An iteration decodes up to seven literals and the match after them. It
/// refills at the start, and again between the two. A refill's load fills all
/// 64 bits of the buffer with real input (the count only claims whole bytes,
/// 56..=63), so after consuming at most 48 bits (a length code, its extra
/// bits, a distance code and its extra bits: 15 + 5 + 15 + 13), at least 16
/// real bits remain: enough to look up the next literal/length entry (11
/// bits) right away. The loop therefore carries that entry along, and the
/// chain of dependent work per symbol is just table lookups and shifts, with
/// no refill and no match copy on it. A later refill only adds bits above
/// those already buffered, so a looked-up entry stays valid across it.
///
/// Whole entries serve as shift counts and are subtracted from the bit count:
/// a shift looks at the low six bits, the bits to consume, and so does
/// everything that reads the count.
#[inline(always)]
fn fast_loop(
    bits: &mut BitReader<'_>,
    out: &mut Output<'_>,
    litlen: &LitLenTable,
    dist: &DistTable,
) -> Result<Fast, InflateError> {
    let input = bits.input();
    let out_end = out.fast_end();
    let (mut in_pos, mut bitbuf, mut bitcount) = bits.raw_state();
    let mut pos = out.pos;
    let Some(in_last) = input.len().checked_sub(FAST_INPUT_BYTES) else {
        return Ok(Fast::Slow);
    };
    if in_pos > in_last || pos >= out_end {
        return Ok(Fast::Slow);
    }
    let buf = &mut out.buf[..];
    assert!(out_end + FAST_ROOM_BYTES + SLACK_BYTES <= buf.len());
    macro_rules! refill {
        () => {
            debug_assert!(in_pos + 8 <= input.len());
            #[allow(unsafe_code)]
            // SAFETY: an iteration starts with `in_pos <= in_last`, so that
            // `FAST_INPUT_BYTES` are left, and refills at most twice: here at
            // most seven bytes are gone and eight are left.
            let word = unsafe { input.as_ptr().add(in_pos).cast::<u64>().read_unaligned() };
            bitbuf |= u64::from_le(word).wrapping_shl(bitcount);
            in_pos += (7 - ((bitcount >> 3) & 7)) as usize;
            bitcount |= REFILL_BITS_MIN; // the buffer now holds 56..=63 bits
        };
    }
    macro_rules! consume {
        ($entry:expr) => {
            debug_assert!(entry_len($entry) <= bitcount & 63);
            bitbuf = bitbuf.wrapping_shr($entry);
            bitcount = bitcount.wrapping_sub($entry);
        };
    }
    refill!();
    let mut entry = litlen.primary(bitbuf);
    // A primary literal entry holds one or two literals; both bytes are
    // stored (the second lands in the slack when there is only one), and the
    // position advances by the count.
    macro_rules! literals {
        () => {
            debug_assert!(pos + 2 <= buf.len());
            #[allow(unsafe_code)]
            // SAFETY: an iteration starts with `pos < out_end` and writes at
            // most `FAST_ROOM_BYTES` before its last position, and the buffer
            // has `SLACK_BYTES` after that, as asserted above.
            unsafe {
                let pair = (entry_value(entry) as u16).to_le();
                buf.as_mut_ptr()
                    .add(pos)
                    .cast::<u16>()
                    .write_unaligned(pair);
            }
            pos += 1 + ((entry & DOUBLE_LITERAL) / DOUBLE_LITERAL) as usize;
            consume!(entry);
            entry = litlen.primary(bitbuf);
        };
    }
    // Every iteration writes at least one byte below `out_end` or leaves the
    // loop, so it runs at most `out_end - out.pos` times.
    let status = loop {
        if in_pos > in_last || pos >= out_end {
            break Ok(Fast::Slow);
        }
        refill!();
        if entry & LITERAL != 0 {
            literals!();
            if entry & LITERAL != 0 {
                literals!();
                if entry & LITERAL != 0 {
                    literals!();
                    if entry & LITERAL != 0 {
                        continue;
                    }
                }
            }
            refill!();
        }
        if entry & (SUBTABLE | END_OF_BLOCK | INVALID) != 0 {
            if entry & SUBTABLE != 0 {
                entry = litlen.subtable_entry(entry, bitbuf);
                if entry & LITERAL != 0 {
                    literals!();
                    continue;
                }
            }
            if entry & INVALID != 0 {
                break Err(InflateError::InvalidSymbol);
            }
            if entry & END_OF_BLOCK != 0 {
                consume!(entry);
                break Ok(Fast::EndOfBlock);
            }
        }
        // The literal before the length, if there is one; the match
        // overwrites it if not.
        debug_assert!(pos < buf.len());
        #[allow(unsafe_code)]
        // SAFETY: as for `literals`.
        unsafe {
            buf.as_mut_ptr().add(pos).write(entry_value(entry) as u8);
        }
        pos += ((entry & LITERAL_LENGTH) / LITERAL_LENGTH) as usize;
        let length = match_length(entry, bitbuf);
        consume!(entry);

        let mut dist_entry = dist.primary(bitbuf);
        if dist_entry & (SUBTABLE | INVALID) != 0 {
            if dist_entry & SUBTABLE != 0 {
                dist_entry = dist.subtable_entry(dist_entry, bitbuf);
            }
            if dist_entry & INVALID != 0 {
                break Err(InflateError::InvalidSymbol);
            }
        }
        let distance = entry_value(dist_entry) as usize + extra_bits(dist_entry, bitbuf);
        consume!(dist_entry);
        debug_assert!((3..=MATCH_LENGTH_MAX).contains(&length));
        debug_assert!((1..=WINDOW_SIZE_BYTES).contains(&distance));
        if distance > pos {
            break Err(InflateError::DistanceTooFar);
        }
        entry = litlen.primary(bitbuf);
        #[allow(unsafe_code)]
        // SAFETY: the distance was just checked and is not 0, as no entry has
        // the base 0, a length is at most `MATCH_LENGTH_MAX`, and the
        // iteration has room for one after its literals, with `SLACK_BYTES`
        // behind it.
        unsafe {
            copy_match_unchecked(buf, pos, distance, length);
        }
        pos += length;
    };
    // Bits of whole entries are left above the count.
    bits.set_raw_state((in_pos, bitbuf, bitcount & 63));
    debug_assert!(pos < out_end + FAST_ROOM_BYTES);
    out.pos = pos;
    status
}

/// Room for units is made in steps of this many.
const UNITS_STEP: usize = 64 << 10;
/// Units moved at a time.
const UNITS_MOVED: usize = 8;
/// Units a step of the loop may write from its position on: two literals, or
/// a literal, a match and what is moved beyond it.
const UNITS_ROOM: usize = 1 + MATCH_LENGTH_MAX + 2 * UNITS_MOVED;

/// Like [`huffman`], for output whose window is not known: see
/// [`super::split`]. Writes at `pos`, with the window before it, and returns
/// where the block ended. `None` when the block is damaged, comes too near to
/// the end of the input or has too much output.
#[inline(always)]
pub(super) fn units(
    bits: &mut BitReader<'_>,
    units: &mut Vec<u16>,
    mut pos: usize,
    litlen: &LitLenTable,
    dist: &DistTable,
) -> Option<usize> {
    // Every iteration makes at least one unit, or it is the last.
    loop {
        if units.len() < pos + UNITS_STEP / 2 {
            if pos > CHUNK_OUTPUT_BYTES_MAX {
                return None;
            }
            units.resize(pos + UNITS_STEP, 0);
        }
        let buf = &mut units[..];
        let end = buf.len() - UNITS_ROOM;
        // As in `fast_loop`, a step takes at most 48 bits, so that 8 of the 56
        // are left; a refill comes before every look-up here.
        while pos < end {
            if !bits.can_refill_fast() {
                return None;
            }
            bits.refill_fast();
            let mut entry = litlen.decode(bits.peek());
            if entry & LITERAL != 0 {
                for more in [true, true, false] {
                    let value = entry_value(entry);
                    buf[pos] = value as u16 & 0xff;
                    buf[pos + 1] = (value >> 8) as u16;
                    pos += 1 + ((entry & DOUBLE_LITERAL) >> 7) as usize;
                    bits.consume(entry_len(entry));
                    if !more {
                        break;
                    }
                    entry = litlen.primary(bits.peek());
                    if entry & LITERAL == 0 {
                        break;
                    }
                }
                continue;
            }
            if entry & (END_OF_BLOCK | INVALID) != 0 {
                bits.consume(entry_len(entry));
                return (entry & INVALID == 0).then_some(pos);
            }
            let saved = bits.peek();
            buf[pos] = entry_value(entry) as u16 & 0xff;
            pos += ((entry & LITERAL_LENGTH) / LITERAL_LENGTH) as usize;
            bits.consume(entry_len(entry));
            let length = match_length(entry, saved);
            let entry = dist.decode(bits.peek());
            if entry & INVALID != 0 {
                return None;
            }
            let saved = bits.peek();
            bits.consume(entry_len(entry));
            let distance = entry_value(entry) as usize + extra_bits(entry, saved);
            debug_assert!(distance <= WINDOW_SIZE_BYTES && distance <= pos);
            pos = copy_units(buf, pos, distance, length);
        }
    }
}

/// Writes `len` units at `pos` copied from `dist` units back and returns the
/// new end. Up to [`UNITS_ROOM`] units from `pos` on are written.
#[inline(always)]
fn copy_units(buf: &mut [u16], pos: usize, dist: usize, len: usize) -> usize {
    let end = pos + len;
    if dist < UNITS_MOVED {
        for at in pos..end {
            buf[at] = buf[at - dist];
        }
        return end;
    }
    let mut at = pos;
    // Moves whole groups, from finished output only: at most 33 times.
    while at < end {
        let mut group = [0; UNITS_MOVED];
        group.copy_from_slice(&buf[at - dist..at - dist + UNITS_MOVED]);
        buf[at..at + UNITS_MOVED].copy_from_slice(&group);
        at += UNITS_MOVED;
    }
    end
}

/// Decodes a single symbol with full checks. Returns `true` at end-of-block.
fn slow_symbol(
    bits: &mut BitReader<'_>,
    out: &mut Output<'_>,
    litlen: &LitLenTable,
    dist: &DistTable,
) -> Result<bool, InflateError> {
    bits.refill();
    let saved = bits.peek();
    // One symbol at a time: near the end of the input the second of two may
    // come from zero padding.
    let entry = litlen.decode_one(saved);
    if entry & INVALID != 0 {
        return Err(invalid_or_eof(bits, InflateError::InvalidSymbol));
    }
    bits.consume(entry_len(entry));
    if entry & LITERAL != 0 {
        bits.check()?;
        out.reserve(1)?;
        out.push(entry_value(entry) as u8);
        return Ok(false);
    }
    if entry & END_OF_BLOCK != 0 {
        bits.check()?;
        return Ok(true);
    }
    let length = match_length(entry, saved);
    debug_assert!((3..=MATCH_LENGTH_MAX).contains(&length));
    let entry = dist.decode(bits.peek());
    if entry & INVALID != 0 {
        return Err(invalid_or_eof(bits, InflateError::InvalidSymbol));
    }
    debug_assert!(entry_len(entry) <= bits.available());
    let saved = bits.peek();
    bits.consume(entry_len(entry));
    let distance = entry_value(entry) as usize + extra_bits(entry, saved);
    debug_assert!((1..=WINDOW_SIZE_BYTES).contains(&distance));
    bits.check()?;
    if distance > out.len() {
        return Err(InflateError::DistanceTooFar);
    }
    out.reserve(length)?;
    out.copy_match(distance, length);
    Ok(false)
}
