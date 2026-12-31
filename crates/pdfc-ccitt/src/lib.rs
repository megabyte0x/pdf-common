//! Bounded CCITT fax decoding for PDF images and embedded MMR regions.
//!
//! [decode] handles Group 3 one-dimensional and tagged mixed lines and
//! Group 4 two-dimensional lines, including uncompressed extensions with
//! an explicit exit within a row. [`decode_with_recovery`] optionally repairs
//! EOL-framed Group 3 rows. [`decode_mmr`] always uses strict Group 4 decoding.
//! Inputs are limited to 32 MiB, 16,384 pixels per side and 2²⁴ pixels total.
//! [`decode_mmr_rows`] is the tolerant Group 4 entry point of viewers, and
//! [`decode_rows`] the one for every kind. They keep the rows before an error
//! and take rows of up to 2²² pixels and any height that the caller's output
//! budget allows.

mod runs;
#[cfg(test)]
mod tests;
use runs::run;

const MAX_SIDE: u32 = 16_384;
/// Widest row of [`decode_mmr_rows`]. Two rows of color changes take 32 MiB.
const MAX_ROW_PIXELS: u32 = 1 << 22;
const _: () = assert!(MAX_SIDE <= u16::MAX as u32 && MAX_SIDE <= MAX_ROW_PIXELS);
const MAX_PIXELS: u32 = 16_777_216;
const MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;
/// Output set to white at a time, just before its rows are painted. A band
/// spreads the cost of a fill over several rows and stays in the L1 cache.
/// It is no larger than the widest row, because glibc's x86 `memset` uses
/// `rep stosb` above 2 KiB, which measured slower here than its vector loop.
const BAND_BYTES: usize = 2 * 1024;
const _: () = assert!(BAND_BYTES >= MAX_SIDE.div_ceil(8) as usize);
/// Color changes per row that are stored without a heap allocation.
const ROW_CHANGES_SHORT: usize = 128;

/// Fax decoding failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Invalid dimensions, framing, code or row length.
    Malformed,
    /// An extension mode is outside the supported subset.
    Unsupported,
    /// Input, dimensions or allocation exceeded the decoder budget.
    Limit,
}

/// PDF fax decode parameters with ISO 32000 defaults.
#[derive(Debug, Clone, Copy)]
#[allow(clippy::struct_excessive_bools)]
pub struct Params {
    /// Negative for Group 4, zero for one-dimensional Group 3, positive for tagged Group 3.
    pub k: i32,
    /// Pixels per row.
    pub columns: u32,
    /// Declared row count, ignored when zero or when `EndOfBlock` is set.
    pub rows: u32,
    /// Require a line marker before each row.
    pub end_of_line: bool,
    /// Align encoded rows to bytes.
    pub encoded_byte_align: bool,
    /// Require a return-to-control or end-of-facsimile-block marker.
    pub end_of_block: bool,
    /// Emit set bits for black pixels.
    pub black_is_1: bool,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            k: 0,
            columns: 1728,
            rows: 0,
            end_of_line: false,
            encoded_byte_align: false,
            end_of_block: true,
            black_is_1: false,
        }
    }
}

#[derive(Clone, Copy)]
struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    /// The next 16 bits, zero extended past the end of the input.
    #[inline]
    fn peek(&self) -> u16 {
        (word_at(self.data, self.pos) >> 48) as u16
    }

    fn read(&mut self) -> Result<usize, Error> {
        let byte = self.data.get(self.pos / 8).ok_or(Error::Malformed)?;
        let bit = (byte >> (7 - self.pos % 8)) & 1;
        self.pos += 1;
        Ok(bit as usize)
    }

    fn align(&mut self) -> Result<(), Error> {
        while !self.pos.is_multiple_of(8) {
            if self.read()? != 0 {
                return Err(Error::Malformed);
            }
        }
        Ok(())
    }

    #[inline]
    fn eol(&mut self) -> bool {
        let zeros = self.peek().leading_zeros();
        zeros >= 11 && self.eol_after(zeros)
    }

    #[inline(never)]
    fn eol_after(&mut self, zeros: u32) -> bool {
        debug_assert!((11..=16).contains(&zeros));
        if zeros < 16 {
            self.pos += zeros as usize + 1;
            return true;
        }
        // The first 16 bits are zero. Skip whole fill bytes without
        // advancing the caller past a truncated marker.
        let start = (self.pos / 8 + 2).min(self.data.len());
        for (offset, &byte) in self.data[start..].iter().enumerate() {
            if byte != 0 {
                self.pos = (start + offset) * 8 + byte.leading_zeros() as usize + 1;
                return true;
            }
        }
        false
    }
}

/// At least [`WORD_BITS_MIN`] bits from bit `pos`, left aligned and zero
/// extended past the end of the input.
#[inline]
fn word_at(data: &[u8], pos: usize) -> u64 {
    let start = pos / 8;
    let word = match data.get(start..start + 8) {
        Some(&[a, b, c, d, e, f, g, h]) => u64::from_be_bytes([a, b, c, d, e, f, g, h]),
        _ => tail_word(data, start),
    };
    word << (pos % 8)
}

/// Fewer than eight bytes left at `start`, zero extended.
#[cold]
#[inline(never)]
fn tail_word(data: &[u8], start: usize) -> u64 {
    let Some(rest) = data.get(start..) else {
        return 0;
    };
    debug_assert!(rest.len() < 8);
    if let Some(&last) = data.last_chunk() {
        // The last eight bytes include the rest. Shift out those before it.
        let before = 8 - rest.len() as u32;
        return u64::from_be_bytes(last)
            .checked_shl(8 * before)
            .unwrap_or(0);
    }
    rest.iter()
        .zip(0..8)
        .fold(0, |word, (&byte, i)| word | u64::from(byte) << (56 - 8 * i))
}

const WORD_BITS_MIN: u32 = 57;
/// Bits that [`Window::peek`] makes available, enough for any single code.
const PEEK_BITS: u32 = 16;
const _: () = assert!(PEEK_BITS <= WORD_BITS_MIN);

/// Bit reader for code loops. Lookahead stays in a register, so consecutive
/// codes do not wait for a load from the position that the last one produced.
struct Window<'a> {
    data: &'a [u8],
    pos: usize,
    /// Bits from `pos`, left aligned.
    word: u64,
    /// Leading bits of `word` that are valid.
    valid: u32,
}

impl<'a> Window<'a> {
    #[inline]
    fn new(data: &'a [u8], pos: usize) -> Self {
        Self {
            data,
            pos,
            word: word_at(data, pos),
            valid: WORD_BITS_MIN,
        }
    }

    /// The next bits, left aligned and zero extended past the end of the
    /// input. At least [`PEEK_BITS`] of them are valid.
    #[inline]
    fn peek(&mut self) -> u64 {
        if self.valid < PEEK_BITS {
            self.word = word_at(self.data, self.pos);
            self.valid = WORD_BITS_MIN;
        }
        self.word
    }

    /// Consume up to [`PEEK_BITS`] just peeked. No code consists of zeros
    /// alone, so reading past the input soon fails or ends the line, where
    /// [`Window::end`] rejects it.
    #[inline]
    fn skip(&mut self, count: u32) {
        debug_assert!(count <= PEEK_BITS && count <= self.valid);
        debug_assert!(self.pos < self.data.len() * 8 + PEEK_BITS as usize);
        self.pos += count as usize;
        self.word <<= count;
        self.valid -= count;
    }

    /// The position after a finished line, if all of it was input.
    #[inline]
    fn end(&self) -> Result<usize, Error> {
        if self.pos > self.data.len() * 8 {
            return Err(Error::Malformed);
        }
        Ok(self.pos)
    }
}

/// Decode an image to MSB-first rows with zero padding in the last byte.
///
/// # Errors
/// Rejects inconsistent dimensions, invalid fax coding, unsupported extensions
/// and images exceeding the size limits or the supplied output budget.
pub fn decode(
    data: &[u8],
    width: u32,
    height: u32,
    params: Params,
    max_bytes: usize,
) -> Result<Vec<u8>, Error> {
    decode_with_recovery(data, width, height, params, max_bytes, 0).map(|(samples, _)| samples)
}

/// Decode with PDF `DamagedRowsBeforeError` for EOL-framed Group 3.
/// Returns packed samples and the number of repaired rows.
/// A damaged row repeats its undamaged predecessor, or uses white when
/// first or following another damaged row. The next EOL must be present.
/// Zero retains strict decoding. The allowance is ignored outside Group 3
/// with explicit EOL markers.
///
/// # Errors
/// As for [decode], including damaged rows beyond the allowance.
pub fn decode_with_recovery(
    data: &[u8],
    width: u32,
    height: u32,
    params: Params,
    max_bytes: usize,
    damaged_rows_before_error: u32,
) -> Result<(Vec<u8>, u32), Error> {
    if params.columns != width
        || (!params.end_of_block && params.rows != 0 && params.rows != height)
    {
        return Err(Error::Malformed);
    }
    check_size(data, width, height, max_bytes)?;
    let (output, pos, repaired) = rows::<u16>(
        data,
        width,
        height,
        Some(params),
        if params.k >= 0 && params.end_of_line {
            damaged_rows_before_error
        } else {
            0
        },
        false,
    )?;
    let mut bits = Bits { data, pos };
    if params.end_of_block {
        for _ in 0..if params.k < 0 { 2 } else { 6 } {
            if !bits.eol() || (params.k > 0 && bits.read()? != 1) {
                return Err(Error::Malformed);
            }
        }
    }
    Ok((output, repaired))
}

/// Rows decoded up to the first error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MmrRows {
    /// MSB-first rows. Those of [`decode_mmr_rows`] have black set and zero
    /// padding.
    pub samples: Vec<u8>,
    /// Complete rows in `samples`, fewer than requested after an error.
    pub rows: u32,
    /// Input bits consumed by the complete rows.
    pub bits: usize,
}

/// Decode raw Group 4 rows like [`decode_mmr`], but keep the rows before the
/// first invalid or missing code. Rows may have up to 2²² pixels, and
/// `max_bytes` bounds the height. The work is proportional to the input and
/// the rows decoded from it, not to the requested height.
///
/// # Errors
/// Rejects empty dimensions, wider rows, inputs over 32 MiB and outputs over
/// `max_bytes`.
pub fn decode_mmr_rows(
    data: &[u8],
    width: u32,
    height: u32,
    max_bytes: usize,
) -> Result<MmrRows, Error> {
    up_to_error(data, width, height, None, max_bytes)
}

/// Decode rows of any kind up to the first error that cannot be repaired. In
/// Group 3 with `end_of_line` set, a damaged row is replaced as in
/// [`decode_with_recovery`], however many there are. Nothing is expected after
/// the last row. The limits are those of [`decode_mmr_rows`].
///
/// # Errors
/// Rejects empty dimensions, other columns than `width`, wider rows, inputs
/// over 32 MiB and outputs over `max_bytes`.
pub fn decode_rows(
    data: &[u8],
    width: u32,
    height: u32,
    params: Params,
    max_bytes: usize,
) -> Result<MmrRows, Error> {
    if params.columns != width {
        return Err(Error::Malformed);
    }
    let params = Params {
        end_of_block: false,
        ..params
    };
    up_to_error(data, width, height, Some(params), max_bytes)
}

fn up_to_error(
    data: &[u8],
    width: u32,
    height: u32,
    params: Option<Params>,
    max_bytes: usize,
) -> Result<MmrRows, Error> {
    if width == 0 || height == 0 {
        return Err(Error::Malformed);
    }
    let stride = width.div_ceil(8) as usize;
    let fits = (height as usize)
        .checked_mul(stride)
        .is_some_and(|size| size <= max_bytes);
    if data.len() > MAX_INPUT_BYTES || width > MAX_ROW_PIXELS || !fits {
        return Err(Error::Limit);
    }
    let repairs = params.is_some_and(|p| p.k >= 0 && p.end_of_line);
    let allowance = if repairs { u32::MAX } else { 0 };
    let (samples, bits, _) = if width <= u16::MAX.into() {
        rows::<u16>(data, width, height, params, allowance, true)?
    } else {
        rows::<u32>(data, width, height, params, allowance, true)?
    };
    debug_assert!(samples.len().is_multiple_of(stride));
    Ok(MmrRows {
        rows: (samples.len() / stride) as u32,
        samples,
        bits,
    })
}

/// Decode raw Group 4 rows with black set and return the exact number of
/// consumed bits before any EOFB, padding or enclosing payload.
///
/// # Errors
/// Rejects invalid or truncated codes, unsupported extensions and excessive
/// dimensions, input length or output size.
pub fn decode_mmr(
    data: &[u8],
    width: u32,
    height: u32,
    max_bytes: usize,
) -> Result<(Vec<u8>, usize), Error> {
    check_size(data, width, height, max_bytes)?;
    rows::<u16>(data, width, height, None, 0, false).map(|(pixels, pos, _)| (pixels, pos))
}

fn consume_eol(bits: &mut Bits<'_>, p: Params) -> Result<(), Error> {
    // Required T.4 markers may end on a byte boundary. For optional
    // markers, strip padding first so it cannot extend a run code.
    let mut probe = *bits;
    if p.end_of_line && p.encoded_byte_align && probe.eol() && probe.pos.is_multiple_of(8) {
        *bits = probe;
        return Ok(());
    }
    if p.encoded_byte_align {
        bits.align()?;
    }
    if !bits.eol() && p.end_of_line {
        return Err(Error::Malformed);
    }
    Ok(())
}

/// Apply the limits of the strict entry points.
fn check_size(data: &[u8], width: u32, height: u32, max_bytes: usize) -> Result<(), Error> {
    if width == 0 || height == 0 {
        return Err(Error::Malformed);
    }
    if data.len() > MAX_INPUT_BYTES
        || width > MAX_SIDE
        || height > MAX_SIDE
        || width * height > MAX_PIXELS
    {
        return Err(Error::Limit);
    }
    if width.div_ceil(8) as usize * height as usize > max_bytes {
        return Err(Error::Limit);
    }
    Ok(())
}

/// Storage of a pixel position. Half the size decodes narrow rows faster.
trait Position: Copy {
    const ZERO: Self;
    fn new(x: usize) -> Self;
    fn get(self) -> usize;
}

impl Position for u16 {
    const ZERO: Self = 0;
    #[inline]
    fn new(x: usize) -> Self {
        debug_assert!(x <= Self::MAX.into());
        x as Self
    }
    #[inline]
    fn get(self) -> usize {
        self.into()
    }
}

impl Position for u32 {
    const ZERO: Self = 0;
    #[inline]
    fn new(x: usize) -> Self {
        debug_assert!(x <= MAX_ROW_PIXELS as usize);
        x as Self
    }
    #[inline]
    fn get(self) -> usize {
        self as usize
    }
}

/// Decode rows of a size that the caller has checked. With `partial` set, the
/// first error ends the output instead of discarding it.
fn rows<P: Position>(
    data: &[u8],
    width: u32,
    height: u32,
    params: Option<Params>,
    mut allowance: u32,
    partial: bool,
) -> Result<(Vec<u8>, usize, u32), Error> {
    assert!(width > 0 && width <= MAX_ROW_PIXELS && height > 0);
    assert!(size_of::<P>() > 2 || width <= u16::MAX.into());
    let initial = allowance;
    let stride = width.div_ceil(8) as usize;
    let size = stride * height as usize;
    let band = BAND_BYTES.max(stride);
    let mut decoded = height as usize;
    let mut output = Vec::new();
    output.try_reserve_exact(size).map_err(|_| Error::Limit)?;
    let white = match params {
        Some(p) if !p.black_is_1 => 0xff,
        _ => 0,
    };
    let mut bits = Bits { data, pos: 0 };
    // Short rows fit on the stack. The heap holds two rows of any kind, which
    // change color at most once per pixel boundary.
    let mut short = [[P::ZERO; ROW_CHANGES_SHORT]; 2];
    let mut long = Vec::new();
    let mut long = Some(&mut long);
    let [previous, current] = &mut short;
    let mut previous: &mut [P] = previous;
    let mut current: &mut [P] = current;
    let mut changes = 0;
    let mut damaged = false;
    for y in 0..height {
        let first = y == 0;
        let reference = &previous[..changes];
        let mut line = next_line(bits, params, first, width as usize, reference, current);
        if line.is_ok_and(|line| line.changes > current.len()) {
            // Any line fits afterwards, so the storage is taken only once.
            let long = long.take().ok_or(Error::Limit)?;
            let changes_max = width as usize + 1;
            long.try_reserve_exact(2 * changes_max)
                .map_err(|_| Error::Limit)?;
            long.resize(2 * changes_max, P::ZERO);
            let (reference, target) = long.split_at_mut(changes_max);
            reference[..changes].copy_from_slice(&previous[..changes]);
            previous = reference;
            current = target;
            let reference = &previous[..changes];
            line = next_line(bits, params, first, width as usize, reference, current);
            assert!(line.is_ok_and(|line| line.changes <= current.len()));
        }
        match line {
            Ok(line)
                if allowance == 0 || marker_follows(data, line.end, params, y + 1 == height) =>
            {
                bits.pos = line.end;
                damaged = false;
                if !line.repeated {
                    std::mem::swap(&mut previous, &mut current);
                    changes = line.changes;
                }
            }
            Err(_) if partial && allowance == 0 => {
                decoded = y as usize;
                break;
            }
            result => {
                let error = result.err().unwrap_or(Error::Malformed);
                let Some(p) = params.filter(|_| allowance > 0 && error == Error::Malformed) else {
                    return Err(error);
                };
                bits = match resync(bits, p) {
                    Ok(bits) => bits,
                    Err(_) if partial => {
                        decoded = y as usize;
                        break;
                    }
                    Err(e) => return Err(e),
                };
                allowance -= 1;
                // Repeat the last good row once, then continue with white.
                if first || damaged {
                    changes = 0;
                }
                damaged = true;
            }
        }
        let base = y as usize * stride;
        if output.len() < base + stride {
            let filled = (output.len() + band).min(size);
            output.resize(filled, white);
        }
        // The rows after this one in the band are white, so a span may be
        // painted through a word that reaches into them.
        paint_row(
            &mut output[base..],
            stride,
            &previous[..changes],
            width as usize,
            !white,
        );
    }
    assert!(output.len() >= decoded * stride);
    output.truncate(decoded * stride);
    Ok((output, bits.pos, initial - allowance))
}

/// A decoded line.
#[derive(Clone, Copy)]
struct Line {
    /// Next input bit.
    end: usize,
    /// Color changes in the row. More than the target holds if some did not
    /// fit.
    changes: usize,
    /// The row equals its reference, and the target was not written.
    repeated: bool,
}

/// Decode the framing and changes of one line.
#[inline]
fn next_line<P: Position>(
    mut bits: Bits<'_>,
    params: Option<Params>,
    first: bool,
    width: usize,
    reference: &[P],
    target: &mut [P],
) -> Result<Line, Error> {
    if let Some(p) = params {
        if p.end_of_line || p.encoded_byte_align {
            consume_eol(&mut bits, p)?;
        } else {
            // A marker may still precede the line.
            bits.eol();
        }
        let single = p.k == 0 || (p.k > 0 && bits.read()? == 1);
        if single {
            return line_1d(bits, width, target);
        }
        if first && p.k > 0 {
            return Err(Error::Malformed);
        }
    }
    // One bit keeps each reference change, and one more ends the row.
    let kept = word_at(bits.data, bits.pos).leading_ones() as usize;
    if kept > reference.len() {
        return Ok(Line {
            end: bits.pos + reference.len() + 1,
            changes: reference.len(),
            repeated: true,
        });
    }
    line_2d(bits, width, reference, target)
}

/// Whether the marker that recovery relies on follows a line.
fn marker_follows(data: &[u8], pos: usize, params: Option<Params>, last: bool) -> bool {
    (last && !params.is_some_and(|p| p.end_of_block))
        || Bits { data, pos }.peek().leading_zeros() >= 11
}

/// Find the marker after a damaged line, given the position before its own.
#[cold]
fn resync(mut start: Bits<'_>, p: Params) -> Result<Bits<'_>, Error> {
    let mut line = start;
    if consume_eol(&mut line, p).is_ok() {
        start = line;
    }
    loop {
        while start.peek().leading_zeros() < 11 {
            start.read()?;
        }
        let mut marker = start;
        if !marker.eol() {
            return Err(Error::Malformed);
        }
        let mut probe = start;
        if consume_eol(&mut probe, p).is_ok() {
            return Ok(start);
        }
        // No bit position before this unaligned 1-bit can satisfy
        // byte-aligned EOL framing, so jump past it to keep O(n) progress.
        start = marker;
    }
}

enum Mode {
    Extension,
    Pass,
    Horizontal,
    /// Changes at or right of the reference.
    Right(usize),
    /// Changes left of the reference.
    Left(usize),
}

// Branches on the code instead of indexing a table: a predicted branch makes
// the next bit position known before the lookahead load completes.
#[inline]
fn mode(bits: &mut Window<'_>) -> Result<Mode, Error> {
    let word = bits.peek();
    let (mode, used) = if word >> 63 == 1 {
        (Mode::Right(0), 1)
    } else {
        match word >> 61 {
            3 => (Mode::Right(1), 3),
            2 => (Mode::Left(1), 3),
            1 => (Mode::Horizontal, 3),
            _ => match word >> 57 {
                8..=15 => (Mode::Pass, 4),
                6 | 7 => (Mode::Right(2), 6),
                4 | 5 => (Mode::Left(2), 6),
                3 => (Mode::Right(3), 7),
                2 => (Mode::Left(3), 7),
                1 => (Mode::Extension, 7),
                _ => return Err(Error::Malformed),
            },
        }
    };
    bits.skip(used);
    Ok(mode)
}

/// Strictly increasing pixel positions where a row changes color, starting
/// from white. Even indices enter black and odd indices leave it. The color
/// after the last change continues to the end of the row, whose width is
/// never listed as a change.
///
/// A change that does not fit is counted without being stored, and no later
/// change can then bring `len` back into range.
struct Edges<'a, P> {
    at: &'a mut [P],
    len: usize,
}

impl<'a, P: Position> Edges<'a, P> {
    fn new(at: &'a mut [P]) -> Self {
        Self { at, len: 0 }
    }
}

impl<P: Position> Edges<'_, P> {
    /// Append a change at `x`, to the right of every earlier one.
    #[inline]
    fn push(&mut self, x: usize) {
        debug_assert!(x <= MAX_ROW_PIXELS as usize);
        if let Some(slot) = self.at.get_mut(self.len) {
            *slot = P::new(x);
        }
        self.len += 1;
    }

    /// Change color at `x`. Two changes at one position cancel out, which
    /// joins the spans on either side of an empty run.
    #[inline]
    fn toggle(&mut self, x: usize) {
        let last = self.at.get(self.len.wrapping_sub(1));
        if last.is_some_and(|&last| last.get() == x) {
            self.len -= 1;
        } else {
            self.push(x);
        }
    }

    /// Drop a change at the row width and return how many remain.
    #[inline]
    fn finish(mut self, width: usize) -> usize {
        let last = self.at.get(self.len.wrapping_sub(1));
        if last.is_some_and(|&last| last.get() == width) {
            self.len -= 1;
        }
        self.len
    }
}

/// Paint the black spans of a white row and clear the padding after it, with
/// `black` as the byte of eight black pixels. The row is the first `stride`
/// bytes of `rows`. Bytes after it must be white and stay unchanged.
#[inline]
fn paint_row<P: Position>(rows: &mut [u8], stride: usize, edges: &[P], width: usize, black: u8) {
    debug_assert_eq!(stride, width.div_ceil(8));
    debug_assert!(rows.len() >= stride);
    for span in edges.chunks(2) {
        let start = span[0].get();
        let end = span.get(1).map_or(width, |&x| x.get());
        debug_assert!(start <= end && end <= width);
        if start < end {
            paint(rows, start, end, black);
        }
    }
    if !width.is_multiple_of(8) {
        rows[stride - 1] &= !(0xff >> (width % 8));
    }
}

/// Bits of one big-endian word that a short span can cover.
const WORD_BITS: usize = 64;

/// Flip the white pixels of a nonempty span, with `black` as the byte of
/// eight black pixels. Bytes of `rows` that the span does not cover stay
/// unchanged.
#[inline]
fn paint(rows: &mut [u8], start: usize, end: usize, black: u8) {
    let first = start / 8;
    let offset = start % 8;
    let length = end - start;
    // Most spans of scanned text fit in one word. Flipping them with one
    // read and write avoids a branch on the span's bytes and a fill call.
    if offset + length <= WORD_BITS
        && let Some(word) = rows
            .get_mut(first..)
            .and_then(|rest| rest.first_chunk_mut::<8>())
    {
        let after = (u64::MAX)
            .checked_shr((offset + length) as u32)
            .unwrap_or(0);
        let mask = (u64::MAX >> offset) & !after;
        *word = (u64::from_be_bytes(*word) ^ mask).to_be_bytes();
        return;
    }
    let last = (end - 1) / 8;
    let left = 0xff >> offset;
    let right = 0xff << (7 - (end - 1) % 8);
    if first == last {
        rows[first] ^= left & right;
        return;
    }
    rows[first] ^= left;
    rows[last] ^= right;
    let whole = &mut rows[first + 1..last];
    if !whole.is_empty() {
        whole.fill(black);
    }
}

/// Decode a two-dimensional line.
// Kept out of line so that its few live values stay in registers.
#[inline(never)]
fn line_2d<P: Position>(
    start: Bits<'_>,
    width: usize,
    previous: &[P],
    target: &mut [P],
) -> Result<Line, Error> {
    let mut bits = Window::new(start.data, start.pos);
    let mut edges = Edges::new(target);
    let mut x = 0;
    let mut black = false;
    // Leftmost valid end of the next step. Only the first may be empty.
    let mut minimum = 0;
    // Candidate for the next opposite change. Its parity is the color, and
    // every earlier position of that parity is left of `minimum`.
    let mut next = 0;
    for _ in 0..=width {
        match mode(&mut bits)? {
            Mode::Right(offset) => {
                let end = opposite(previous, &mut next, minimum, width) + offset;
                if end > width {
                    return Err(Error::Malformed);
                }
                if end == width {
                    return Ok(Line {
                        end: bits.end()?,
                        changes: edges.len,
                        repeated: false,
                    });
                }
                x = end;
                edges.push(x);
                black = !black;
                next += 1;
            }
            Mode::Left(offset) => {
                let change = opposite(previous, &mut next, minimum, width);
                if change < minimum + offset {
                    return Err(Error::Malformed);
                }
                x = change - offset;
                edges.push(x);
                black = !black;
                // The other color's next change can be before the one used.
                next = if next > 0 { next - 1 } else { 1 };
            }
            Mode::Horizontal => {
                let middle = x + run(&mut bits, black, width - x)?;
                let end = middle + run(&mut bits, !black, width - middle)?;
                if end == x {
                    return Err(Error::Malformed);
                }
                edges.toggle(middle);
                edges.toggle(end);
                x = end;
            }
            Mode::Pass => {
                opposite(previous, &mut next, minimum, width);
                x = previous.get(next + 1).map_or(width, |&v| v.get());
            }
            Mode::Extension => {
                if bits.peek() >> 61 != 7 {
                    return Err(Error::Unsupported);
                }
                let input = Bits {
                    data: bits.data,
                    pos: bits.pos + 3,
                };
                let end = raw(input, edges.at, edges.len, x, width, black)?;
                bits = Window::new(bits.data, end.pos);
                edges.len = end.len;
                x = end.x;
                if black != end.black {
                    black = end.black;
                    next = if next > 0 { next - 1 } else { 1 };
                }
            }
        }
        debug_assert_ne!(black, edges.len.is_multiple_of(2));
        if x == width {
            return Ok(Line {
                end: bits.end()?,
                changes: edges.finish(width),
                repeated: false,
            });
        }
        if x < minimum {
            return Err(Error::Malformed);
        }
        minimum = x + 1;
    }
    Err(Error::Malformed)
}

/// Advance `next` by whole spans to the first change at or after `minimum`.
#[inline]
fn opposite<P: Position>(previous: &[P], next: &mut usize, minimum: usize, width: usize) -> usize {
    while let Some(&change) = previous.get(*next) {
        let change = change.get();
        if change >= minimum {
            return change;
        }
        *next += 2;
    }
    width
}

/// Decode a one-dimensional line.
#[inline(never)]
fn line_1d<P: Position>(start: Bits<'_>, width: usize, target: &mut [P]) -> Result<Line, Error> {
    let mut bits = Window::new(start.data, start.pos);
    let mut edges = Edges::new(target);
    let mut x = 0;
    let mut black = false;
    // Encoders cut a long run in two with an empty one of the other color,
    // but two empty runs together lead nowhere.
    let mut empty = false;
    for step in 0..=2 * width {
        let start = x;
        let before = bits.pos;
        if let Ok(len) = run(&mut bits, black, width - x) {
            x += len;
            edges.toggle(x);
            black = !black;
        } else if word_at(bits.data, before) >> 52 == 0x00f {
            let input = Bits {
                data: bits.data,
                pos: before + 12,
            };
            let end = raw(input, edges.at, edges.len, x, width, black)?;
            bits = Window::new(bits.data, end.pos);
            edges.len = end.len;
            (x, black) = (end.x, end.black);
        } else {
            return Err(Error::Malformed);
        }
        if x == width {
            return Ok(Line {
                end: bits.end()?,
                changes: edges.finish(width),
                repeated: false,
            });
        }
        if step != 0 && x == start && empty {
            return Err(Error::Malformed);
        }
        empty = x == start;
    }
    Err(Error::Malformed)
}

/// State after an uncompressed region.
struct RawEnd {
    /// Next input bit.
    pos: usize,
    /// Changes recorded in the row so far.
    len: usize,
    /// Next pixel.
    x: usize,
    /// Color of the next run.
    black: bool,
}

// T.4 uncompressed codewords stuff a one after five white pixels.
// Six or more zeros introduce the final white suffix and next run color.
// Takes copies of the reader and row state, so that the hot callers never
// expose theirs to memory.
#[cold]
#[inline(never)]
fn raw<P: Position>(
    mut bits: Bits<'_>,
    at: &mut [P],
    len: usize,
    mut x: usize,
    width: usize,
    black: bool,
) -> Result<RawEnd, Error> {
    let mut edges = Edges { at, len };
    // Literal pixels start from white, whatever the color of the next run.
    if black {
        edges.toggle(x);
    }
    let remaining = width - x;
    for _ in 0..=remaining {
        let zeros = bits.peek().leading_zeros() as usize;
        if zeros > 10 {
            return Err(Error::Malformed);
        }
        bits.pos += zeros + 1;
        if zeros >= 6 {
            x += zeros - 6;
            if x > width {
                return Err(Error::Malformed);
            }
            let black = bits.read()? != 0;
            if black {
                edges.toggle(x);
            }
            return Ok(RawEnd {
                pos: bits.pos,
                len: edges.len,
                x,
                black,
            });
        }
        x += zeros + usize::from(zeros < 5);
        if x > width {
            return Err(Error::Malformed);
        }
        if zeros < 5 {
            edges.toggle(x - 1);
            edges.toggle(x);
        }
    }
    Err(Error::Malformed)
}
