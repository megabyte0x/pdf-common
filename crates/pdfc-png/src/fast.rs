//! The level-1 zlib coder for filtered image data.
//!
//! Filtered scanlines are mostly small residuals with long runs of one
//! value (often zero) wherever the image is flat. This coder spends no time
//! searching for repeated strings: it entropy-codes every byte with a
//! Huffman code built for each segment of the stream, and replaces runs of
//! one byte value by DEFLATE matches at distance 1. Each segment becomes one
//! dynamic-Huffman block, or stored blocks when coding would not pay.
//! Formats: RFC 1950 (zlib) and RFC 1951 (DEFLATE).

/// Bytes of filtered data per DEFLATE block.
pub(crate) const SEGMENT_BYTES: usize = 1 << 18;
/// Longest code of the literal/length alphabet. Four literal codes plus the
/// at most seven pending bits fit one 64-bit buffer.
const LITLEN_CODE_BITS_MAX: u32 = 13;
/// Longest code of the code-length alphabet (RFC 1951, section 3.2.7).
const CODELEN_CODE_BITS_MAX: u32 = 7;
/// Literal/length symbols: 256 literals, end of block, 29 lengths.
const LITLEN_SYMBOLS: usize = 286;
/// End-of-block symbol.
const END_OF_BLOCK: usize = 256;
/// Largest payload of one stored block.
const STORED_BYTES_MAX: usize = 65_535;
/// Shortest and longest DEFLATE match.
const MATCH_MIN_BYTES: usize = 3;
/// See [`MATCH_MIN_BYTES`].
const MATCH_MAX_BYTES: usize = 258;
/// Largest dynamic block header: 17 bits of counts and type, 19 three-bit
/// code-length code lengths, and at most 288 code-length items of at most
/// seven code bits and seven extra bits.
const HEADER_BYTES_MAX: usize = (17 + 19 * 3 + 288 * 14) / 8 + 1;
const _: () = assert!(3 * LITLEN_CODE_BITS_MAX > LITLEN_CODE_BITS_MAX + 5);
/// Order in which code-length code lengths are sent.
const CODELEN_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];
/// First match length of each length symbol 257..=285 (RFC 1951, 3.2.5).
const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
/// Extra bits of each length symbol.
const LENGTH_EXTRA_BITS: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];

/// Length symbol index (0..29) of every match length, by length.
const LENGTH_SYMBOL: [u8; MATCH_MAX_BYTES + 1] = {
    let mut table = [0u8; MATCH_MAX_BYTES + 1];
    let mut symbol = 0;
    let mut length = MATCH_MIN_BYTES;
    while length <= MATCH_MAX_BYTES {
        while symbol + 1 < LENGTH_BASE.len() && LENGTH_BASE[symbol + 1] as usize <= length {
            symbol += 1;
        }
        table[length] = symbol as u8;
        length += 1;
    }
    table
};

// Four literal codes fit beside seven pending bits; a length code with its
// extra bits and the one-bit distance code fit a 32-bit write.
const _: () = assert!(4 * LITLEN_CODE_BITS_MAX + 7 <= 64);
const _: () = assert!(LITLEN_CODE_BITS_MAX + 5 < 32);
const _: () = assert!(LENGTH_SYMBOL[258] == 28 && LENGTH_SYMBOL[257] == 27);
const _: () = assert!(LENGTH_SYMBOL[3] == 0 && LENGTH_SYMBOL[11] == 8 && LENGTH_SYMBOL[12] == 8);
const _: () = assert!(SEGMENT_BYTES <= u32::MAX as usize);

/// Compresses `data` into a zlib stream.
#[cfg(test)]
fn zlib_compress(data: &[u8]) -> Vec<u8> {
    let mut zlib = Zlib::new(data.len());
    zlib.push(data);
    zlib.finish()
}

/// A zlib stream written piece by piece directly into an output `Vec<u8>`.
pub(crate) struct Zlib {
    writer: BitWriter,
    adler: pdfc_flate::Adler32,
    runs: Vec<Run>,
    /// The last byte pushed so far, which a run may continue.
    previous: Option<u8>,
    /// Bytes still allowed by the announced input size.
    budget_bytes: usize,
}

impl Zlib {
    /// A stream for at most `total_bytes` of input, appending to `out`.
    pub(crate) fn append_to(out: Vec<u8>, total_bytes: usize) -> Self {
        let initial_extra = (total_bytes / 2)
            .saturating_add(block_bound_bytes(total_bytes.min(SEGMENT_BYTES)))
            .saturating_add(64);
        Self::init(out, initial_extra, total_bytes)
    }

    /// A streaming encoder whose internal output buffer is bounded to one
    /// segment and flushed to a sink via [`Self::push_to`] and [`Self::finish_to`].
    pub(crate) fn new_streaming(total_bytes: usize) -> Self {
        let initial_extra = block_bound_bytes(total_bytes.min(SEGMENT_BYTES)).saturating_add(64);
        Self::init(Vec::new(), initial_extra, total_bytes)
    }

    fn init(out: Vec<u8>, initial_extra: usize, total_bytes: usize) -> Self {
        let mut writer = BitWriter::append_to(out, initial_extra);
        // CMF: deflate with a 32 KiB window; FLG: fastest level, check bits.
        writer.put(0x78 | 0x01 << 8, 16);
        Self {
            writer,
            adler: pdfc_flate::Adler32::new(),
            runs: Vec::new(),
            previous: None,
            budget_bytes: total_bytes,
        }
    }

    /// A standalone stream for tests.
    #[cfg(test)]
    pub(crate) fn new(total_bytes: usize) -> Self {
        Self::append_to(Vec::new(), total_bytes)
    }

    /// Compresses `data`, as blocks of at most [`SEGMENT_BYTES`].
    pub(crate) fn push(&mut self, data: &[u8]) {
        assert!(data.len() <= self.budget_bytes, "more input than announced");
        self.budget_bytes -= data.len();
        self.adler.update(data);
        for piece in data.chunks(SEGMENT_BYTES) {
            find_runs(piece, &mut self.runs);
            let segment = Segment {
                data: piece,
                previous: self.previous,
                runs: &self.runs,
            };
            write_segment(&mut self.writer, &segment);
            self.previous = piece.last().copied();
        }
    }

    /// Compresses `data` as blocks of at most [`SEGMENT_BYTES`], draining
    /// completed bytes to `emit` after each segment.
    pub(crate) fn push_to<E>(
        &mut self,
        data: &[u8],
        emit: &mut impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        assert!(data.len() <= self.budget_bytes, "more input than announced");
        self.budget_bytes -= data.len();
        self.adler.update(data);
        for piece in data.chunks(SEGMENT_BYTES) {
            find_runs(piece, &mut self.runs);
            let segment = Segment {
                data: piece,
                previous: self.previous,
                runs: &self.runs,
            };
            write_segment(&mut self.writer, &segment);
            self.writer.drain_into(&mut *emit)?;
            self.previous = piece.last().copied();
        }
        Ok(())
    }

    /// Ends the stream with an empty final block (fixed Huffman: the block
    /// header and the seven-bit end-of-block code) and the checksum.
    pub(crate) fn finish(mut self) -> Vec<u8> {
        self.writer.reserve(16);
        self.writer.put(1 | 1 << 1, 3);
        self.writer.put(0, 7);
        self.writer.align_to_byte();
        let mut out = self.writer.finish();
        out.extend_from_slice(&self.adler.finalize().to_be_bytes());
        out
    }

    /// Ends a streaming encoder, flushing the final block and checksum to `emit`.
    pub(crate) fn finish_to<E>(
        mut self,
        emit: &mut impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        self.writer.reserve(16);
        self.writer.put(1 | 1 << 1, 3);
        self.writer.put(0, 7);
        self.writer.align_to_byte();
        self.writer.drain_into(&mut *emit)?;
        emit(&self.adler.finalize().to_be_bytes())
    }
}

/// One block's input: its bytes, the byte before them in the stream and
/// the runs found in them.
struct Segment<'a> {
    data: &'a [u8],
    previous: Option<u8>,
    runs: &'a [Run],
}

impl Segment<'_> {
    /// The byte before `data[at]` in the stream, if any.
    fn before(&self, at: usize) -> Option<u8> {
        if at == 0 {
            self.previous
        } else {
            Some(self.data[at - 1])
        }
    }
}

/// A run of one byte value, `data[start..end]`, at least eight long.
#[derive(Clone, Copy)]
struct Run {
    start: usize,
    end: usize,
}

/// Collects the runs of one value in `data` that cover an eight-byte word
/// at a multiple of eight (so every run of 15 or more is found).
fn find_runs(data: &[u8], runs: &mut Vec<Run>) {
    runs.clear();
    let end = data.len();
    let mut cursor = 0;
    let mut word_at = 0;
    while word_at + 8 <= end {
        let word = load_u64(data, word_at);
        if word != u64::from(word as u8) * 0x0101_0101_0101_0101 {
            word_at += 8;
            continue;
        }
        let value = word as u8;
        // The aligned word before this one was not uniform, so it holds
        // fewer than eight more bytes of the run: count them from the
        // first difference (the most significant bytes lie nearest).
        let mut run_start = word_at;
        if word_at >= cursor + 8 {
            let difference = load_u64(data, word_at - 8) ^ word;
            run_start -= (difference.leading_zeros() / 8) as usize;
        } else {
            while run_start > cursor && data[run_start - 1] == value {
                run_start -= 1;
            }
        }
        let mut run_end = word_at + 8;
        while run_end + 32 <= end {
            let differences = [0, 8, 16, 24].map(|at| load_u64(data, run_end + at) ^ word);
            if differences
                .iter()
                .fold(0, |any, &difference| any | difference)
                != 0
            {
                break;
            }
            run_end += 32;
        }
        while run_end + 8 <= end && load_u64(data, run_end) == word {
            run_end += 8;
        }
        if run_end + 8 <= end {
            let difference = load_u64(data, run_end) ^ word;
            run_end += (difference.trailing_zeros() / 8) as usize;
        } else {
            while run_end < end && data[run_end] == value {
                run_end += 1;
            }
        }
        runs.push(Run {
            start: run_start,
            end: run_end,
        });
        cursor = run_end;
        word_at = run_end.next_multiple_of(8);
    }
}

/// Little-endian `u64` at `data[at..at + 8]`.
#[inline(always)]
fn load_u64(data: &[u8], at: usize) -> u64 {
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&data[at..at + 8]);
    u64::from_le_bytes(bytes)
}

/// One step of the token stream: literal bytes, then a stretch of matches
/// at distance 1.
struct Step {
    literals_start: usize,
    literals_end: usize,
    /// Bytes coded as matches at distance 1, following the literals.
    match_bytes: usize,
}

/// Splits a segment into steps along its runs, calling `visit` on each in
/// order.
fn for_each_step(segment: &Segment<'_>, mut visit: impl FnMut(Step)) {
    let mut cursor = 0;
    for run in segment.runs {
        debug_assert!(cursor <= run.start && run.end <= segment.data.len());
        // The run's first byte needs a literal unless the byte before it,
        // already in the stream, has the same value.
        let value = segment.data[run.start];
        let match_start = if segment.before(run.start) == Some(value) {
            run.start
        } else {
            run.start + 1
        };
        visit(Step {
            literals_start: cursor,
            literals_end: match_start,
            match_bytes: run.end - match_start,
        });
        cursor = run.end;
    }
    visit(Step {
        literals_start: cursor,
        literals_end: segment.data.len(),
        match_bytes: 0,
    });
}

/// Splits a stretch of `total` bytes matched at distance 1 into DEFLATE
/// match lengths, calling `visit` with each; a remainder too short for a
/// match is returned to be coded as literals.
#[inline(always)]
fn split_matches(total: usize, mut visit: impl FnMut(usize)) -> usize {
    let mut left = total;
    while left >= MATCH_MIN_BYTES {
        let take = if left <= MATCH_MAX_BYTES {
            left
        } else if left - MATCH_MAX_BYTES < MATCH_MIN_BYTES {
            left - MATCH_MIN_BYTES
        } else {
            MATCH_MAX_BYTES
        };
        visit(take);
        left -= take;
    }
    left
}

/// Literal stretches longer than this are sampled when counting.
const SAMPLE_STRETCH_BYTES_MIN: usize = 256;
/// Sampled stretches count one block of this many bytes ...
const SAMPLE_BLOCK_BYTES: usize = 64;
/// ... in every this many.
const SAMPLE_PERIOD: usize = 4;

/// Symbol frequencies of one segment.
///
/// Long stretches of literals are sampled, a quarter of their blocks, and
/// their counts scaled up; every literal then gets a count of at least
/// one, since a byte missed by the sample still needs a code.
fn count_symbols(segment: &Segment<'_>) -> [u32; LITLEN_SYMBOLS] {
    // Four tables let consecutive bytes count without waiting on each other.
    let mut exact = [[0u32; 256]; 4];
    let mut sampled = [[0u32; 256]; 4];
    let mut lengths = [0u32; LENGTH_BASE.len()];
    let mut any_sampled = false;
    for_each_step(segment, |step| {
        let literals = &segment.data[step.literals_start..step.literals_end];
        if literals.len() > SAMPLE_STRETCH_BYTES_MIN {
            any_sampled = true;
            let step_bytes = SAMPLE_BLOCK_BYTES * SAMPLE_PERIOD;
            for block in literals.chunks(step_bytes) {
                let counted = &block[..block.len().min(SAMPLE_BLOCK_BYTES)];
                count_bytes(counted, &mut sampled);
            }
        } else {
            count_bytes(literals, &mut exact);
        }
        if step.match_bytes > 0 {
            let value = usize::from(segment.data[step.literals_end]);
            let rest = split_matches(step.match_bytes, |length| {
                lengths[usize::from(LENGTH_SYMBOL[length])] += 1;
            });
            exact[0][value] += rest as u32;
        }
    });
    let mut counts = [0u32; LITLEN_SYMBOLS];
    let floor = u32::from(any_sampled);
    for i in 0..256 {
        let sum = exact[0][i]
            + exact[1][i]
            + exact[2][i]
            + exact[3][i]
            + (sampled[0][i] + sampled[1][i] + sampled[2][i] + sampled[3][i])
                * SAMPLE_PERIOD as u32;
        counts[i] = sum | floor;
    }
    counts[END_OF_BLOCK] = 1;
    counts[257..].copy_from_slice(&lengths);
    counts
}

/// Adds the bytes of `data` to the counts of `tables`, spreading
/// consecutive bytes over the four tables.
#[inline(always)]
fn count_bytes(data: &[u8], tables: &mut [[u32; 256]; 4]) {
    let (quads, rest) = data.as_chunks::<4>();
    for quad in quads {
        for (table, &byte) in tables.iter_mut().zip(quad) {
            table[usize::from(byte)] += 1;
        }
    }
    for &byte in rest {
        tables[0][usize::from(byte)] += 1;
    }
}

/// Writes a non-empty segment as one non-final dynamic-Huffman block, or
/// as stored blocks when those are smaller.
fn write_segment(writer: &mut BitWriter, segment: &Segment<'_>) {
    let data = segment.data;
    assert_ne!(data, []);
    // The counts may be estimates, so the coded block is bounded only by
    // its longest codes.
    writer.reserve(block_bound_bytes(data.len()));
    let counts = count_symbols(segment);
    let mut litlen_bits = [0u8; LITLEN_SYMBOLS];
    code_lengths(&counts, LITLEN_CODE_BITS_MAX, &mut litlen_bits);
    let header = DynamicHeader::new(&litlen_bits);
    let mut body_bits = header.bits();
    for (symbol, (&count, &bits)) in counts.iter().zip(&litlen_bits).enumerate() {
        let extra = if symbol > 256 {
            u64::from(LENGTH_EXTRA_BITS[symbol - 257]) + 1
        } else {
            0
        };
        body_bits += u64::from(count) * (u64::from(bits) + extra);
    }
    let stored_bits = (data.len().div_ceil(STORED_BYTES_MAX).max(1) * 5 + data.len()) as u64 * 8;
    if body_bits + 3 >= stored_bits {
        write_stored(writer, data);
        return;
    }
    writer.put(2 << 1, 3);
    header.write(writer);
    let codes = Codes::new(&litlen_bits);
    for_each_step(segment, |step| {
        let literals = &data[step.literals_start..step.literals_end];
        if !literals.is_empty() {
            codes.write_literals(writer, literals);
        }
        if step.match_bytes > 0 {
            let value = data[step.literals_end];
            let rest = split_matches(step.match_bytes, |length| codes.write_match(writer, length));
            if rest > 0 {
                let tail = [value; MATCH_MIN_BYTES];
                codes.write_literals(writer, &tail[..rest]);
            }
        }
    });
    codes.write_symbol(writer, END_OF_BLOCK);
}

/// Most output bytes one segment of `data_bytes` may take, plus the eight
/// bytes a flush stores past the end: as a dynamic block, a header of at
/// most [`HEADER_BYTES_MAX`] and at most [`LITLEN_CODE_BITS_MAX`] bits per
/// byte and for the end of block (a match, at most 19 bits, covers at
/// least three bytes); or as stored blocks.
fn block_bound_bytes(data_bytes: usize) -> usize {
    let code_bits = (data_bytes + 1) * LITLEN_CODE_BITS_MAX as usize;
    let dynamic = HEADER_BYTES_MAX + code_bits.div_ceil(8);
    let stored = data_bytes.div_ceil(STORED_BYTES_MAX) * 5 + data_bytes;
    dynamic.max(stored) + 8
}

/// Writes `data` as non-final stored blocks.
fn write_stored(writer: &mut BitWriter, data: &[u8]) {
    for piece in data.chunks(STORED_BYTES_MAX) {
        writer.put(0, 3);
        writer.align_to_byte();
        let length = piece.len() as u64;
        writer.put(length | (!length & 0xffff) << 16, 32);
        writer.put_bytes(piece);
    }
}

/// Mask of the code in a [`Codes`] table entry; the code length sits
/// above it.
const ENTRY_CODE_MASK: u32 = (1 << ENTRY_LENGTH_SHIFT) - 1;
/// Position of the code length in a [`Codes`] table entry.
const ENTRY_LENGTH_SHIFT: u32 = 27;

const _: () = assert!(LITLEN_CODE_BITS_MAX <= ENTRY_LENGTH_SHIFT);

/// Canonical codes of a block, bit-reversed for LSB-first output. Table
/// entries hold a code in the bits below [`ENTRY_LENGTH_SHIFT`] and its
/// length above; all 256 literal entries fit in 1 KiB of L1d cache.
struct Codes {
    /// Per literal/length symbol.
    table: [u32; LITLEN_SYMBOLS],
}

impl Codes {
    fn new(bits: &[u8; LITLEN_SYMBOLS]) -> Self {
        let mut codes = [0u16; LITLEN_SYMBOLS];
        canonical_codes(bits, &mut codes);
        let mut table = [0u32; LITLEN_SYMBOLS];
        for ((entry, &code), &length) in table.iter_mut().zip(&codes).zip(bits) {
            *entry = u32::from(code) | u32::from(length) << ENTRY_LENGTH_SHIFT;
        }
        Self { table }
    }

    #[inline(always)]
    fn write_symbol(&self, writer: &mut BitWriter, symbol: usize) {
        let entry = self.table[symbol];
        writer.put(
            u64::from(entry & ENTRY_CODE_MASK),
            entry >> ENTRY_LENGTH_SHIFT,
        );
    }

    /// Writes literal codes from the 1 KiB L1-resident single-symbol table,
    /// eight at a time (two 4-literal flushes) in the hot loop.
    #[inline(always)]
    fn write_literals(&self, writer: &mut BitWriter, literals: &[u8]) {
        let singles: &[u32; 256] = self.table[..256]
            .try_into()
            .unwrap_or_else(|_| unreachable!());
        let (quads, rest) = literals.as_chunks::<4>();
        if !quads.is_empty() {
            write_quads(singles, writer, quads);
        }
        for &byte in rest {
            self.write_symbol(writer, usize::from(byte));
        }
    }

    /// Writes a match of `length` bytes at distance 1 (distance code 0,
    /// whose one-bit code is 0).
    #[inline(always)]
    fn write_match(&self, writer: &mut BitWriter, length: usize) {
        debug_assert!((MATCH_MIN_BYTES..=MATCH_MAX_BYTES).contains(&length));
        let index = usize::from(LENGTH_SYMBOL[length]);
        let entry = self.table[257 + index];
        let code_bits = entry >> ENTRY_LENGTH_SHIFT;
        let extra = (length - usize::from(LENGTH_BASE[index])) as u64;
        let extra_bits = u32::from(LENGTH_EXTRA_BITS[index]);
        let bits = u64::from(entry & ENTRY_CODE_MASK) | extra << code_bits;
        writer.put(bits, code_bits + extra_bits + 1);
    }
}

/// Writes `quads` of four literals at a time, holding `BitWriter` state in
/// registers and forming two independent 2-literal pairs per quad so their
/// shifts overlap in time.
#[inline(always)]
fn write_quads(singles: &[u32; 256], writer: &mut BitWriter, quads: &[[u8; 4]]) {
    let (mut bits, mut count, mut position) = (writer.bits, writer.count, writer.position);
    let out = &mut writer.out[..];
    for &[b0, b1, b2, b3] in quads {
        debug_assert!(count <= 7);
        let e0 = singles[usize::from(b0)];
        let e1 = singles[usize::from(b1)];
        let e2 = singles[usize::from(b2)];
        let e3 = singles[usize::from(b3)];

        let len0 = e0 >> ENTRY_LENGTH_SHIFT;
        let len1 = e1 >> ENTRY_LENGTH_SHIFT;
        let len2 = e2 >> ENTRY_LENGTH_SHIFT;
        let len3 = e3 >> ENTRY_LENGTH_SHIFT;

        let pair0 = u64::from(e0 & ENTRY_CODE_MASK) | u64::from(e1 & ENTRY_CODE_MASK) << len0;
        let pair1 = u64::from(e2 & ENTRY_CODE_MASK) | u64::from(e3 & ENTRY_CODE_MASK) << len2;
        let len01 = len0 + len1;
        let joined = pair0 | (pair1 << len01);

        bits |= joined << count;
        count += len01 + len2 + len3;
        out[position..position + 8].copy_from_slice(&bits.to_le_bytes());
        let whole_bytes = (count >> 3) as usize;
        position += whole_bytes;
        bits >>= count & !7;
        count &= 7;
    }
    (writer.bits, writer.count, writer.position) = (bits, count, position);
}

/// Maximum number of code-length items in a dynamic header (`286 + 2`).
const HEADER_ITEMS_MAX: usize = LITLEN_SYMBOLS + 2;

/// The code-length part of a dynamic block header (RFC 1951, 3.2.7).
struct DynamicHeader {
    /// Literal/length codes sent (257..=286).
    litlen_count: usize,
    /// Run-length coded code lengths: symbol 0..19, extra value.
    items: [(u8, u8); HEADER_ITEMS_MAX],
    /// Number of valid entries in `items`.
    items_len: usize,
    /// Lengths of the code-length code.
    codelen_bits: [u8; 19],
    /// Code-length code lengths sent (4..=19).
    codelen_count: usize,
}

/// Lengths of the distance code: symbols 0 and 1, one bit each, of which
/// only symbol 0 (distance 1) is used.
const DIST_BITS: [u8; 2] = [1, 1];

impl DynamicHeader {
    fn new(litlen_bits: &[u8; LITLEN_SYMBOLS]) -> Self {
        let mut litlen_count = LITLEN_SYMBOLS;
        while litlen_count > 257 && litlen_bits[litlen_count - 1] == 0 {
            litlen_count -= 1;
        }
        let mut lengths = [0u8; HEADER_ITEMS_MAX];
        lengths[..litlen_count].copy_from_slice(&litlen_bits[..litlen_count]);
        lengths[litlen_count..litlen_count + 2].copy_from_slice(&DIST_BITS);
        let mut items = [(0u8, 0u8); HEADER_ITEMS_MAX];
        let items_len = run_length_code(&lengths[..litlen_count + 2], &mut items);
        let mut counts = [0u32; 19];
        for &(symbol, _) in &items[..items_len] {
            counts[usize::from(symbol)] += 1;
        }
        let mut codelen_bits = [0u8; 19];
        code_lengths(&counts, CODELEN_CODE_BITS_MAX, &mut codelen_bits);
        let mut codelen_count = 19;
        while codelen_count > 4 && codelen_bits[CODELEN_ORDER[codelen_count - 1]] == 0 {
            codelen_count -= 1;
        }
        Self {
            litlen_count,
            items,
            items_len,
            codelen_bits,
            codelen_count,
        }
    }

    /// Size of the header in bits, block-type bits excluded.
    fn bits(&self) -> u64 {
        let mut total = 14 + 3 * self.codelen_count as u64;
        for &(symbol, _) in &self.items[..self.items_len] {
            total += u64::from(self.codelen_bits[usize::from(symbol)])
                + u64::from(codelen_extra_bits(symbol));
        }
        total
    }

    fn write(&self, writer: &mut BitWriter) {
        writer.put((self.litlen_count - 257) as u64, 5);
        writer.put((DIST_BITS.len() - 1) as u64, 5);
        writer.put((self.codelen_count - 4) as u64, 4);
        for &symbol in &CODELEN_ORDER[..self.codelen_count] {
            writer.put(u64::from(self.codelen_bits[symbol]), 3);
        }
        let mut codes = [0u16; 19];
        canonical_codes(&self.codelen_bits, &mut codes);
        for &(symbol, extra) in &self.items[..self.items_len] {
            let index = usize::from(symbol);
            writer.put(u64::from(codes[index]), u32::from(self.codelen_bits[index]));
            writer.put(u64::from(extra), u32::from(codelen_extra_bits(symbol)));
        }
    }
}

/// Extra bits after code-length symbol `symbol`.
fn codelen_extra_bits(symbol: u8) -> u8 {
    match symbol {
        16 => 2,
        17 => 3,
        18 => 7,
        _ => 0,
    }
}

/// Run-length codes a sequence of code lengths with symbols 16 (repeat
/// the previous length 3..=6 times), 17 (3..=10 zeros) and 18 (11..=138
/// zeros), writing into `items` and returning the count written.
fn run_length_code(lengths: &[u8], items: &mut [(u8, u8); HEADER_ITEMS_MAX]) -> usize {
    let mut out_len = 0;
    let mut index = 0;
    while index < lengths.len() {
        let value = lengths[index];
        let mut run = 1;
        while index + run < lengths.len() && lengths[index + run] == value {
            run += 1;
        }
        index += run;
        if value == 0 {
            while run >= 11 {
                let take = run.min(138);
                items[out_len] = (18, (take - 11) as u8);
                out_len += 1;
                run -= take;
            }
            if run >= 3 {
                items[out_len] = (17, (run - 3) as u8);
                out_len += 1;
                run = 0;
            }
        } else {
            items[out_len] = (value, 0);
            out_len += 1;
            run -= 1;
            while run >= 3 {
                let take = run.min(6);
                items[out_len] = (16, (take - 3) as u8);
                out_len += 1;
                run -= take;
            }
        }
        for _ in 0..run {
            items[out_len] = (value, 0);
            out_len += 1;
        }
    }
    out_len
}

/// Huffman code lengths for `counts` (up to [`LITLEN_SYMBOLS`]), none longer
/// than `limit_bits`. Unused symbols get 0; when fewer than two symbols are
/// used, the used one (or symbol 0) and one more get one bit each, so that
/// the code is complete.
fn code_lengths(counts: &[u32], limit_bits: u32, lengths: &mut [u8]) {
    assert!(counts.len() == lengths.len() && counts.len() >= 2 && counts.len() <= LITLEN_SYMBOLS);
    assert!(counts.len() <= 1 << limit_bits && limit_bits < 16);
    lengths.fill(0);
    let mut weights = [(0u64, 0usize); LITLEN_SYMBOLS];
    let mut leaves = 0;
    for (symbol, &count) in counts.iter().enumerate() {
        if count > 0 {
            weights[leaves] = (u64::from(count), symbol);
            leaves += 1;
        }
    }
    if leaves < 2 {
        let first = if leaves == 1 { weights[0].1 } else { 0 };
        lengths[first] = 1;
        lengths[usize::from(first == 0)] = 1;
        return;
    }
    weights[..leaves].sort_unstable();
    let mut depths = [0u32; LITLEN_SYMBOLS];
    tree_depths(&weights[..leaves], &mut depths[..leaves]);
    let limit = limit_bits as usize;
    let mut per_length = [0u32; 16];
    for &depth in &depths[..leaves] {
        per_length[(depth as usize).min(limit)] += 1;
    }
    // Code space used, in units of the longest code; each round frees one.
    let mut used: u64 = (1..=limit)
        .map(|length| u64::from(per_length[length]) << (limit - length))
        .sum();
    while used > 1 << limit {
        per_length[limit] -= 1;
        let split = (1..limit).rev().find(|&length| per_length[length] > 0);
        let split = split.unwrap_or_else(|| unreachable!("a shorter code exists"));
        per_length[split] -= 1;
        per_length[split + 1] += 2;
        used -= 1;
    }
    let mut by_count = weights[..leaves].iter().rev();
    for (length, &number) in per_length.iter().enumerate().skip(1) {
        for &(_, symbol) in by_count.by_ref().take(number as usize) {
            lengths[symbol] = length as u8;
        }
    }
}

/// Depths of the leaves of a Huffman tree over `weights` (sorted
/// ascending, at least two, at most [`LITLEN_SYMBOLS`]), in the same order.
fn tree_depths(weights: &[(u64, usize)], out_depths: &mut [u32]) {
    const NODES_MAX: usize = 2 * LITLEN_SYMBOLS - 1;
    let leaves = weights.len();
    debug_assert!((2..=LITLEN_SYMBOLS).contains(&leaves) && out_depths.len() == leaves);
    let total_nodes = 2 * leaves - 1;
    let mut weight = [0u64; NODES_MAX];
    for (slot, &(w, _)) in weight[..leaves].iter_mut().zip(weights) {
        *slot = w;
    }
    let mut parent = [0u16; NODES_MAX];
    let (mut next_leaf, mut next_internal) = (0, leaves);
    for created in leaves..total_nodes {
        let mut pick = || {
            let use_leaf = next_leaf < leaves
                && (next_internal == created || weight[next_leaf] <= weight[next_internal]);
            let node = if use_leaf { next_leaf } else { next_internal };
            if use_leaf {
                next_leaf += 1;
            } else {
                next_internal += 1;
            }
            node
        };
        let (first, second) = (pick(), pick());
        parent[first] = created as u16;
        parent[second] = created as u16;
        weight[created] = weight[first] + weight[second];
    }
    let mut depth = [0u32; NODES_MAX];
    for node in (0..total_nodes - 1).rev() {
        depth[node] = depth[usize::from(parent[node])] + 1;
    }
    out_depths.copy_from_slice(&depth[..leaves]);
}

/// Canonical Huffman codes for `lengths` (RFC 1951, 3.2.2), bit-reversed
/// so that they can be written LSB first.
fn canonical_codes(lengths: &[u8], codes: &mut [u16]) {
    assert_eq!(lengths.len(), codes.len());
    let mut length_counts = [0u16; 16];
    for &length in lengths {
        length_counts[usize::from(length)] += 1;
    }
    length_counts[0] = 0;
    let mut next = [0u16; 16];
    let mut code = 0u16;
    for bits in 1..16 {
        code = (code + length_counts[bits - 1]) << 1;
        next[bits] = code;
    }
    for (&length, slot) in lengths.iter().zip(codes.iter_mut()) {
        if length > 0 {
            let value = next[usize::from(length)];
            next[usize::from(length)] += 1;
            *slot = value.reverse_bits() >> (16 - length);
        }
    }
}

/// LSB-first bit output into a buffer sized up front.
struct BitWriter {
    out: Vec<u8>,
    /// Bytes of `out` written so far.
    position: usize,
    bits: u64,
    /// Pending bits in `bits`; at most 7 between calls.
    count: u32,
}

impl BitWriter {
    /// A writer appending to `out` with room reserved for `extra_capacity` more bytes.
    fn append_to(mut out: Vec<u8>, extra_capacity: usize) -> Self {
        let position = out.len();
        out.reserve(extra_capacity + 16);
        let mut writer = Self {
            out,
            position,
            bits: 0,
            count: 0,
        };
        writer.reserve(16);
        writer
    }

    /// Makes room for `bytes` more output bytes (and the eight-byte
    /// stores past them); the buffer is zero-filled only as it grows.
    fn reserve(&mut self, bytes: usize) {
        let needed = self.position + bytes + 8;
        if self.out.len() < needed {
            if needed > self.out.capacity() {
                let grown = self
                    .out
                    .capacity()
                    .saturating_add(self.out.capacity() / 2)
                    .max(64);
                let target = needed.max(grown);
                self.out.reserve_exact(target - self.out.len());
            }
            self.out.resize(needed, 0);
        }
    }

    /// Appends the low `count` (at most 32) bits of `value` and flushes.
    #[inline(always)]
    fn put(&mut self, value: u64, count: u32) {
        debug_assert!(count <= 32 && self.count <= 7);
        debug_assert!(count == 32 || value >> count == 0);
        self.bits |= value << self.count;
        self.count += count;
        // Flushing every time costs a store but no unpredictable branch.
        self.flush();
    }

    /// Moves whole pending bytes to the output, keeping at most seven bits.
    #[inline(always)]
    fn flush(&mut self) {
        let position = self.position;
        self.out[position..position + 8].copy_from_slice(&self.bits.to_le_bytes());
        let whole_bytes = self.count / 8;
        self.position += whole_bytes as usize;
        // `count` is below 64, so the shift is at most 56.
        self.bits >>= whole_bytes * 8;
        self.count -= whole_bytes * 8;
    }

    /// Pads with zero bits to a byte boundary.
    fn align_to_byte(&mut self) {
        let pad = (8 - self.count % 8) % 8;
        self.put(0, pad);
        self.flush();
    }

    /// Copies `bytes` after aligning to a byte boundary.
    fn put_bytes(&mut self, bytes: &[u8]) {
        self.align_to_byte();
        debug_assert_eq!(self.count, 0);
        self.out[self.position..self.position + bytes.len()].copy_from_slice(bytes);
        self.position += bytes.len();
    }

    fn drain_into<E>(&mut self, emit: &mut impl FnMut(&[u8]) -> Result<(), E>) -> Result<(), E> {
        if self.position > 0 {
            emit(&self.out[..self.position])?;
            self.position = 0;
            debug_assert!(self.out.len() >= 16);
        }
        Ok(())
    }

    fn finish(mut self) -> Vec<u8> {
        self.align_to_byte();
        assert!(self.position + 8 <= self.out.len());
        self.out.truncate(self.position);
        self.out
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn round_trip(data: &[u8]) -> usize {
        let compressed = zlib_compress(data);
        let back = pdfc_flate::zlib_decompress(&compressed).expect("valid stream");
        assert_eq!(back, data);
        compressed.len()
    }

    #[test]
    fn round_trips_assorted_data() {
        round_trip(&[]);
        round_trip(&[7]);
        round_trip(&[0; 1000]);
        round_trip(&[1; 261]);
        round_trip(&[1; 259]);
        let mut seed = 0x1234_5678u32;
        let mut noise = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        let random: Vec<u8> = (0..300_000).map(|_| noise() as u8).collect();
        let size = round_trip(&random);
        assert!(size <= random.len() + 64);
        let small: Vec<u8> = (0..300_000).map(|_| (noise() % 5) as u8).collect();
        assert!(round_trip(&small) < small.len() / 2);
        // Runs of every length around the match limits and segment edges.
        let mut runs = Vec::new();
        for length in 1..600 {
            runs.extend(std::iter::repeat_n((length % 7) as u8, length));
        }
        runs.resize(SEGMENT_BYTES + 5000, 3);
        round_trip(&runs);
    }

    #[test]
    fn pieces_continue_runs_across_pushes() {
        let mut data = vec![9u8; 50];
        data.extend(std::iter::repeat_n(4u8, 3000));
        data.extend((0..40_000u32).map(|i| (i % 251) as u8));
        let mut zlib = Zlib::new(data.len());
        for piece in data.chunks(1001) {
            zlib.push(piece);
        }
        let back = pdfc_flate::zlib_decompress(&zlib.finish()).expect("valid stream");
        assert_eq!(back, data);
    }

    #[test]
    fn code_lengths_respect_the_limit() {
        // Fibonacci weights force a deep tree without a limit.
        let mut counts = [0u32; 30];
        let (mut a, mut b) = (1u32, 1u32);
        for count in &mut counts {
            *count = a;
            (a, b) = (b, a.saturating_add(b));
        }
        let mut lengths = [0u8; 30];
        code_lengths(&counts, 7, &mut lengths);
        assert!(lengths.iter().all(|&l| (1..=7).contains(&l)));
        let kraft: f64 = lengths.iter().map(|&l| 0.5f64.powi(i32::from(l))).sum();
        assert!((kraft - 1.0).abs() < 1e-9);
        // A skewed alphabet: one heavy symbol, many rare ones.
        let mut counts = [1u32; 286];
        counts[0] = 1 << 20;
        counts[1] = 1 << 18;
        let mut lengths = [0u8; 286];
        code_lengths(&counts, 13, &mut lengths);
        assert!(lengths.iter().all(|&l| (1..=13).contains(&l)));
        let kraft: f64 = lengths.iter().map(|&l| 0.5f64.powi(i32::from(l))).sum();
        assert!((kraft - 1.0).abs() < 1e-9);
        assert!(lengths[0] <= 2 && lengths[1] <= 3);
    }
}
