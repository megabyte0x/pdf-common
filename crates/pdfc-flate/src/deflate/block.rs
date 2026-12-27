//! Buffered block contents and their encoding as stored, fixed-Huffman or
//! dynamic-Huffman DEFLATE blocks, whichever is smallest.

use super::huffman::{canonical_codes, code_lengths};
use super::writer::{BitWriter, WINDOW};
use crate::tables::{
    CODE_LENGTH_MAX, CODELEN_CODE_LENGTH_MAX, CODELEN_ORDER, CODELEN_SYMBOL_COUNT, DIST_BASE,
    DIST_EXTRA, DIST_SYMBOL_COUNT, END_OF_BLOCK, FIXED_DIST_LENGTHS, FIXED_LITLEN_LENGTHS,
    LENGTH_BASE, LENGTH_EXTRA, LENGTH_SYMBOL, LITLEN_SYMBOL_COUNT, MATCH_LENGTH_MAX, dist_symbol,
};

/// Largest payload of one stored block.
const STORED_BLOCK_BYTES_MAX: usize = 65_535;

/// Canonical codes of the fixed literal/length code.
const FIXED_LITLEN_CODES: [u16; 288] = {
    let mut codes = [0u16; 288];
    canonical_codes(&FIXED_LITLEN_LENGTHS, &mut codes);
    codes
};

/// Canonical codes of the fixed distance code.
const FIXED_DIST_CODES: [u16; 32] = {
    let mut codes = [0u16; 32];
    canonical_codes(&FIXED_DIST_LENGTHS, &mut codes);
    codes
};

/// One parsed item, a literal or a match, packed so that both encode with
/// the same table lookups:
///
/// * bits 0..9: the literal/length index, either the literal byte or
///   `LENGTH_INDEX_BASE + length` for a match (`256..512`);
/// * bits 9..22: the value of the distance's extra bits, that is the
///   distance minus the base of its symbol (zero for a literal);
/// * bits 24..29: the distance symbol, or [`NO_DISTANCE`] for a literal.
pub(super) type Seq = u32;

/// Sequences per output [`super::writer::Window`]: at six bytes each, plus
/// one byte of pending bits, they stay below `WINDOW` bytes.
const WINDOW_SEQS: usize = (WINDOW - 8) / 6;

/// Mask of the literal/length index of a [`Seq`].
const SEQ_INDEX_MASK: u32 = 0x1ff;

/// Offset of match lengths in the literal/length index.
const LENGTH_INDEX_BASE: usize = 253;

/// Distance-symbol field of a literal [`Seq`]: a slot of the distance
/// tables that encodes as zero bits.
const NO_DISTANCE: u32 = 31;

// The [`Seq`] layout: match indexes follow the literals without overlap and
// stay inside the 512 literal/length slots, the largest distance extra value
// (13 bits) fits in bits 9..22, and the literal marker is a distance slot no
// real distance symbol uses.
const _: () = assert!(LENGTH_INDEX_BASE + 3 == END_OF_BLOCK);
const _: () = assert!(LENGTH_INDEX_BASE + MATCH_LENGTH_MAX < 512);
const _: () = assert!(SEQ_INDEX_MASK == 511);
const _: () = assert!(9 + DIST_EXTRA[DIST_SYMBOL_COUNT - 1] as usize <= 24);
const _: () = assert!(NO_DISTANCE as usize >= DIST_SYMBOL_COUNT && NO_DISTANCE < 32);
// A window holds `WINDOW_SEQS` sequences of at most 48 bits each plus the
// bits pending before them.
const _: () = assert!(WINDOW_SEQS * 6 + 1 < WINDOW);
const _: () = assert!(STORED_BLOCK_BYTES_MAX == u16::MAX as usize);

/// Packs a literal into a [`Seq`].
#[inline(always)]
pub(super) const fn literal_seq(byte: u8) -> Seq {
    byte as u32 | NO_DISTANCE << 24
}

/// Packs a match (`length` in `3..=258`, `distance` in `1..32768`) into a
/// [`Seq`].
#[inline(always)]
pub(super) fn match_seq(length: usize, distance: usize) -> Seq {
    debug_assert!((3..=MATCH_LENGTH_MAX).contains(&length) && (1..32_768).contains(&distance));
    let ds = dist_symbol(distance as u32);
    let extra = distance as u32 - u32::from(DIST_BASE[ds]);
    (LENGTH_INDEX_BASE + length) as u32 | extra << 9 | (ds as u32) << 24
}

/// Symbol frequencies of a run of sequences, by literal/length index (so
/// per match length rather than per length symbol) and distance symbol.
#[derive(Clone)]
pub(super) struct Freqs {
    /// Counts per literal/length index of [`Seq`].
    pub(super) litlen: [u32; 512],
    /// Counts per distance symbol; slot [`NO_DISTANCE`] is unused.
    pub(super) dist: [u32; 32],
}

impl Default for Freqs {
    fn default() -> Self {
        Self::new()
    }
}

impl Freqs {
    /// All-zero frequencies.
    pub(super) const fn new() -> Self {
        Self {
            litlen: [0; 512],
            dist: [0; 32],
        }
    }

    /// Counts one literal.
    #[inline(always)]
    pub(super) fn add_literal(&mut self, byte: u8) {
        self.litlen[usize::from(byte)] += 1;
    }

    /// Counts one match sequence.
    #[inline(always)]
    pub(super) fn add_match(&mut self, seq: Seq) {
        self.litlen[(seq & SEQ_INDEX_MASK) as usize] += 1;
        self.dist[(seq >> 24) as usize & 31] += 1;
    }

    /// Removes the counts of `other` (which must be a subset of `self`).
    pub(super) fn subtract(&mut self, other: &Self) {
        for (a, b) in self.litlen.iter_mut().zip(&other.litlen) {
            *a -= b;
        }
        for (a, b) in self.dist.iter_mut().zip(&other.dist) {
            *a -= b;
        }
    }

    /// Count of literals with high nibble `nibble`.
    pub(super) fn literal_class(&self, nibble: usize) -> u32 {
        self.litlen[nibble * 16..nibble * 16 + 16].iter().sum()
    }

    /// Count of matches with a length in `lengths`.
    pub(super) fn length_class(&self, lengths: core::ops::Range<usize>) -> u32 {
        self.litlen[LENGTH_INDEX_BASE + lengths.start..LENGTH_INDEX_BASE + lengths.end]
            .iter()
            .sum()
    }

    /// Literal/length symbol counts, end-of-block excluded.
    fn litlen_symbols(&self) -> [u32; LITLEN_SYMBOL_COUNT] {
        let mut out = [0u32; LITLEN_SYMBOL_COUNT];
        out[..256].copy_from_slice(&self.litlen[..256]);
        for len in 3..=MATCH_LENGTH_MAX {
            let frequency = self.litlen[LENGTH_INDEX_BASE + len];
            if frequency != 0 {
                out[257 + usize::from(LENGTH_SYMBOL[len])] += frequency;
            }
        }
        out
    }
}

/// Writes `raw` as stored blocks; `last` marks the final one.
pub(super) fn write_stored(w: &mut BitWriter, raw: &[u8], last: bool) {
    let mut chunks = raw.chunks(STORED_BLOCK_BYTES_MAX).peekable();
    if chunks.peek().is_none() {
        write_stored_chunk(w, &[], last);
    }
    while let Some(chunk) = chunks.next() {
        write_stored_chunk(w, chunk, last && chunks.peek().is_none());
    }
}

/// Writes one stored block of at most [`STORED_BLOCK_BYTES_MAX`] bytes.
fn write_stored_chunk(w: &mut BitWriter, chunk: &[u8], last: bool) {
    assert!(chunk.len() <= STORED_BLOCK_BYTES_MAX);
    w.put_flush(u32::from(last), 3);
    w.align();
    let len = chunk.len() as u16;
    w.put_bytes(&len.to_le_bytes());
    w.put_bytes(&(!len).to_le_bytes());
    w.put_bytes(chunk);
}

/// Bits needed to store `raw` given the writer's current bit offset.
fn stored_cost(raw_len: usize, bit_offset: u32) -> u64 {
    let chunks = raw_len.div_ceil(STORED_BLOCK_BYTES_MAX).max(1) as u64;
    let first_header = 3 + u64::from((8 - (bit_offset + 3) % 8) % 8);
    first_header + (chunks - 1) * 8 + chunks * 32 + 8 * raw_len as u64
}

/// A run-length coded code-length sequence (RFC 1951 section 3.2.7).
struct CodeLengthTokens {
    /// Code-length symbol (0..=18) and its extra-bit value.
    tokens: [(u8, u8); LITLEN_SYMBOL_COUNT + DIST_SYMBOL_COUNT],
    /// Number of tokens.
    len: usize,
    /// Symbol frequencies.
    freq: [u32; CODELEN_SYMBOL_COUNT],
}

impl CodeLengthTokens {
    /// Appends one token.
    fn push(&mut self, symbol: u8, extra: u8) {
        debug_assert!(usize::from(symbol) < CODELEN_SYMBOL_COUNT);
        self.tokens[self.len] = (symbol, extra);
        self.len += 1;
        self.freq[usize::from(symbol)] += 1;
    }

    /// Run-length codes the concatenated literal/length and distance lengths.
    fn encode(lengths: &[u8]) -> Self {
        assert!(lengths.len() <= LITLEN_SYMBOL_COUNT + DIST_SYMBOL_COUNT);
        let mut out = Self {
            tokens: [(0, 0); LITLEN_SYMBOL_COUNT + DIST_SYMBOL_COUNT],
            len: 0,
            freq: [0; CODELEN_SYMBOL_COUNT],
        };
        let mut i = 0;
        // Every iteration consumes a run of at least one length.
        while i < lengths.len() {
            let value = lengths[i];
            let mut run = lengths[i..].iter().take_while(|&&l| l == value).count();
            debug_assert!(run >= 1);
            i += run;
            if value == 0 {
                while run >= 11 {
                    let n = run.min(138);
                    out.push(18, (n - 11) as u8);
                    run -= n;
                }
                if run >= 3 {
                    out.push(17, (run - 3) as u8);
                    run = 0;
                }
            } else {
                out.push(value, 0);
                run -= 1;
                while run >= 3 {
                    let n = run.min(6);
                    out.push(16, (n - 3) as u8);
                    run -= n;
                }
            }
            for _ in 0..run {
                out.push(value, 0);
            }
        }
        // Each length takes at most one token.
        assert!(out.len <= lengths.len());
        out
    }

    /// The tokens in order.
    fn tokens(&self) -> &[(u8, u8)] {
        &self.tokens[..self.len]
    }
}

/// Extra-bit counts of code-length symbols 16, 17 and 18.
const fn codelen_extra_bits(symbol: u8) -> u32 {
    match symbol {
        16 => 2,
        17 => 3,
        18 => 7,
        _ => 0,
    }
}

/// Sum of `freq[i] * len[i]`.
fn weighted_bits(freq: &[u32], len: &[u8]) -> u64 {
    freq.iter()
        .zip(len)
        .map(|(&f, &l)| u64::from(f) * u64::from(l))
        .sum()
}

/// Extra bits of the lengths and distances counted in `litlen_freq` and
/// `dist_freq`; every block type but stored spends them alike.
fn extra_bits_cost(litlen_freq: &[u32; LITLEN_SYMBOL_COUNT], dist_freq: &[u32]) -> u64 {
    let length_extra: u64 = litlen_freq[END_OF_BLOCK + 1..]
        .iter()
        .zip(&LENGTH_EXTRA)
        .map(|(&f, &e)| u64::from(f) * u64::from(e))
        .sum();
    let distance_extra: u64 = dist_freq
        .iter()
        .zip(&DIST_EXTRA)
        .map(|(&f, &e)| u64::from(f) * u64::from(e))
        .sum();
    length_extra + distance_extra
}

/// The dynamic Huffman code of one block and the run-length coded
/// description of it that goes into the block header.
struct DynamicCode {
    /// Literal/length code lengths followed by distance code lengths.
    lengths: [u8; LITLEN_SYMBOL_COUNT + DIST_SYMBOL_COUNT],
    /// Number of literal/length code lengths sent (257..=286).
    hlit: usize,
    /// Number of distance code lengths sent (1..=30).
    hdist: usize,
    /// Number of code-length code lengths sent (4..=19).
    hclen: usize,
    /// The sent code lengths, run-length coded.
    tokens: CodeLengthTokens,
    /// Code lengths of the code-length code.
    codelen_len: [u8; CODELEN_SYMBOL_COUNT],
}

impl DynamicCode {
    /// Builds length-limited codes for the given symbol frequencies.
    fn new(litlen_freq: &[u32; LITLEN_SYMBOL_COUNT], dist_freq: &[u32]) -> Self {
        let mut lengths = [0u8; LITLEN_SYMBOL_COUNT + DIST_SYMBOL_COUNT];
        let (litlen_len, dist_len) = lengths.split_at_mut(LITLEN_SYMBOL_COUNT);
        code_lengths(litlen_freq, CODE_LENGTH_MAX, litlen_len);
        code_lengths(dist_freq, CODE_LENGTH_MAX, dist_len);
        let hlit = litlen_len
            .iter()
            .rposition(|&l| l != 0)
            .map_or(257, |p| (p + 1).max(257));
        let hdist = dist_len.iter().rposition(|&l| l != 0).map_or(1, |p| p + 1);
        let mut packed = [0u8; LITLEN_SYMBOL_COUNT + DIST_SYMBOL_COUNT];
        packed[..hlit].copy_from_slice(&litlen_len[..hlit]);
        packed[hlit..hlit + hdist].copy_from_slice(&dist_len[..hdist]);
        let tokens = CodeLengthTokens::encode(&packed[..hlit + hdist]);
        let mut codelen_len = [0u8; CODELEN_SYMBOL_COUNT];
        code_lengths(&tokens.freq, CODELEN_CODE_LENGTH_MAX, &mut codelen_len);
        let hclen = CODELEN_ORDER
            .iter()
            .rposition(|&s| codelen_len[s] != 0)
            .map_or(4, |p| (p + 1).max(4));
        // The decoder's limits on the header counts, which it reports as
        // `InvalidHuffmanTable`, are never reached by this encoder.
        assert!((257..=LITLEN_SYMBOL_COUNT).contains(&hlit));
        assert!((1..=DIST_SYMBOL_COUNT).contains(&hdist));
        assert!((4..=CODELEN_SYMBOL_COUNT).contains(&hclen));
        Self {
            lengths,
            hlit,
            hdist,
            hclen,
            tokens,
            codelen_len,
        }
    }

    /// Literal/length code lengths.
    fn litlen_len(&self) -> &[u8] {
        &self.lengths[..LITLEN_SYMBOL_COUNT]
    }

    /// Distance code lengths.
    fn dist_len(&self) -> &[u8] {
        &self.lengths[LITLEN_SYMBOL_COUNT..]
    }

    /// Bits of the block header after the three block-type bits, plus the
    /// codes (without extra bits) of the symbols counted in the frequencies.
    fn cost(&self, litlen_freq: &[u32], dist_freq: &[u32]) -> u64 {
        let token_extra_bits: u64 = self
            .tokens
            .tokens()
            .iter()
            .map(|&(s, _)| u64::from(codelen_extra_bits(s)))
            .sum();
        14 + 3 * self.hclen as u64
            + weighted_bits(&self.tokens.freq, &self.codelen_len)
            + token_extra_bits
            + weighted_bits(litlen_freq, self.litlen_len())
            + weighted_bits(dist_freq, self.dist_len())
    }

    /// Writes the header counts and the run-length coded code lengths.
    fn write_header(&self, w: &mut BitWriter) {
        w.put_flush((self.hlit - 257) as u32, 5);
        w.put_flush((self.hdist - 1) as u32, 5);
        w.put_flush((self.hclen - 4) as u32, 4);
        for &symbol in &CODELEN_ORDER[..self.hclen] {
            w.put_flush(u32::from(self.codelen_len[symbol]), 3);
        }
        let mut codelen_codes = [0u16; CODELEN_SYMBOL_COUNT];
        canonical_codes(&self.codelen_len, &mut codelen_codes);
        for &(symbol, extra) in self.tokens.tokens() {
            let s = usize::from(symbol);
            w.put_flush(u32::from(codelen_codes[s]), u32::from(self.codelen_len[s]));
            let extra_len = codelen_extra_bits(symbol);
            if extra_len != 0 {
                w.put_flush(u32::from(extra), extra_len);
            }
        }
    }

    /// Writes the symbols of `seqs` with this code.
    fn write_symbols(&self, w: &mut BitWriter, seqs: &[Seq]) {
        let mut litlen_lengths = [0u8; 288];
        let mut dist_lengths = [0u8; 32];
        litlen_lengths[..LITLEN_SYMBOL_COUNT].copy_from_slice(self.litlen_len());
        dist_lengths[..DIST_SYMBOL_COUNT].copy_from_slice(self.dist_len());
        let mut litlen_codes = [0u16; 288];
        let mut dist_codes = [0u16; 32];
        canonical_codes(&litlen_lengths, &mut litlen_codes);
        canonical_codes(&dist_lengths, &mut dist_codes);
        write_symbols(
            w,
            seqs,
            &litlen_codes,
            &litlen_lengths,
            &dist_codes,
            &dist_lengths,
        );
    }
}

/// Encodes one block of `seqs` (whose frequencies are `freqs` and which
/// expand to `raw`) in the cheapest of the three block types.
pub(super) fn write_block(w: &mut BitWriter, seqs: &[Seq], freqs: &Freqs, raw: &[u8], last: bool) {
    assert!(seqs.len() <= raw.len());
    let mut litlen_freq = freqs.litlen_symbols();
    litlen_freq[END_OF_BLOCK] = 1;
    let dist_freq = &freqs.dist[..DIST_SYMBOL_COUNT];
    let extra_bits = extra_bits_cost(&litlen_freq, dist_freq);

    let dynamic = DynamicCode::new(&litlen_freq, dist_freq);
    let dynamic_cost = 3 + dynamic.cost(&litlen_freq, dist_freq) + extra_bits;
    let fixed_cost = 3
        + weighted_bits(&litlen_freq, &FIXED_LITLEN_LENGTHS)
        + weighted_bits(dist_freq, &FIXED_DIST_LENGTHS)
        + extra_bits;
    let stored = stored_cost(raw.len(), w.bit_offset());

    if stored <= dynamic_cost.min(fixed_cost) {
        write_stored(w, raw, last);
        return;
    }
    w.reserve((dynamic_cost.min(fixed_cost) / 8) as usize + 8);
    if fixed_cost <= dynamic_cost {
        w.put_flush(u32::from(last) | (1 << 1), 3);
        write_symbols(
            w,
            seqs,
            &FIXED_LITLEN_CODES,
            &FIXED_LITLEN_LENGTHS,
            &FIXED_DIST_CODES,
            &FIXED_DIST_LENGTHS,
        );
        return;
    }
    w.put_flush(u32::from(last) | (2 << 1), 3);
    dynamic.write_header(w);
    dynamic.write_symbols(w, seqs);
}

/// Emits the Huffman codes of `seqs` followed by end-of-block, using the
/// BMI1/BMI2 build of the loop when the CPU has those extensions.
fn write_symbols(
    w: &mut BitWriter,
    seqs: &[Seq],
    litlen_codes: &[u16; 288],
    litlen_len: &[u8; 288],
    dist_codes: &[u16; 32],
    dist_len: &[u8; 32],
) {
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("bmi1") && std::is_x86_feature_detected!("bmi2") {
        #[allow(unsafe_code)]
        // SAFETY: `write_symbols_bmi` only requires `bmi1` and `bmi2`, both
        // checked just above.
        unsafe {
            write_symbols_bmi(w, seqs, litlen_codes, litlen_len, dist_codes, dist_len);
        }
        return;
    }
    write_symbols_generic(w, seqs, litlen_codes, litlen_len, dist_codes, dist_len);
}

/// [`write_symbols_generic`] compiled with BMI1 and BMI2, whose shifts by
/// a variable count take one instruction without flag dependencies.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "bmi1,bmi2")]
fn write_symbols_bmi(
    w: &mut BitWriter,
    seqs: &[Seq],
    litlen_codes: &[u16; 288],
    litlen_len: &[u8; 288],
    dist_codes: &[u16; 32],
    dist_len: &[u8; 32],
) {
    write_symbols_generic(w, seqs, litlen_codes, litlen_len, dist_codes, dist_len);
}

/// Body of [`write_symbols`]; force-inlined into each build.
///
/// Literals and matches go through the same arithmetic, without a branch
/// on the kind (they alternate unpredictably, and a mispredicted branch
/// per sequence would cost more than the shared work). The
/// literal/length table maps each [`Seq`] index to its code (with the
/// extra length bits already appended) and bit count; the distance table
/// maps each distance symbol to its code, code length and total bit count
/// (the extra bits' value is already in the [`Seq`]), and its
/// [`NO_DISTANCE`] slot is all zero so that a literal adds no distance
/// bits. One sequence needs at most 15 + 5 + 15 + 13 =
/// 48 bits, so a flush per sequence keeps the accumulator from
/// overflowing. The tables are sized so that every index is in range by
/// construction.
#[inline(always)]
fn write_symbols_generic(
    w: &mut BitWriter,
    seqs: &[Seq],
    litlen_codes: &[u16; 288],
    litlen_len: &[u8; 288],
    dist_codes: &[u16; 32],
    dist_len: &[u8; 32],
) {
    // `count | bits << 8`, where `count` is at most 20.
    let mut litlen = [0u64; 512];
    for (i, entry) in litlen.iter_mut().enumerate().take(256) {
        *entry = u64::from(litlen_len[i]) | u64::from(litlen_codes[i]) << 8;
    }
    for len in 3..=MATCH_LENGTH_MAX {
        let ls = usize::from(LENGTH_SYMBOL[len]);
        let code_len = u32::from(litlen_len[257 + ls]);
        let extra = len as u32 - u32::from(LENGTH_BASE[ls]);
        let bits = u32::from(litlen_codes[257 + ls]) | extra << code_len;
        let count = code_len + u32::from(LENGTH_EXTRA[ls]);
        litlen[LENGTH_INDEX_BASE + len] = u64::from(count) | u64::from(bits) << 8;
    }
    // `code_len | total_count << 8 | code << 16`.
    let mut distance = [0u64; 32];
    for (i, entry) in distance.iter_mut().enumerate().take(DIST_SYMBOL_COUNT) {
        let code_len = u64::from(dist_len[i]);
        *entry =
            code_len | (code_len + u64::from(DIST_EXTRA[i])) << 8 | u64::from(dist_codes[i]) << 16;
    }
    w.flush();
    // At most six bytes per sequence, plus end-of-block and window slack.
    let mut f = w.suspend(seqs.len() * 6 + WINDOW + 16);
    for chunk in seqs.chunks(WINDOW_SEQS) {
        let mut win = f.window();
        for &seq in chunk {
            let l = litlen[(seq & SEQ_INDEX_MASK) as usize];
            let d = distance[(seq >> 24) as usize & 31];
            // Shifts by a table entry use its low six bits, the code length.
            let extra = u64::from((seq >> 9) & 0x1fff);
            let dist_bits = (d >> 16) | extra.wrapping_shl(d as u32);
            let bits = (l >> 8) | dist_bits.wrapping_shl(l as u32);
            // The two counts sit in the low bytes and add without carry.
            let count = (l.wrapping_add(d >> 8) & 0xff) as u32;
            win.put(bits, count);
            win.flush();
        }
        let state = win.into_state();
        f.close(state);
    }
    let state = f.into_state();
    w.resume(state);
    w.put_flush(
        u32::from(litlen_codes[END_OF_BLOCK]),
        u32::from(litlen_len[END_OF_BLOCK]),
    );
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use super::{BitWriter, Seq, canonical_codes, code_lengths, literal_seq, match_seq};
    use crate::tables::{CODE_LENGTH_MAX, MATCH_LENGTH_MAX};
    use crate::test_data::Rng;

    /// Sequences and the codes to write them with.
    struct Case {
        seqs: Vec<Seq>,
        lc: [u16; 288],
        ll: [u8; 288],
        dc: [u16; 32],
        dl: [u8; 32],
    }

    /// Random sequences, with literal/length and distance codes built from
    /// random (and very skewed) frequencies so code lengths reach the limit.
    fn random_case(rng: &mut Rng, count: usize) -> Case {
        let seqs: Vec<Seq> = (0..count)
            .map(|_| {
                if rng.below(3) == 0 {
                    match_seq(3 + rng.below(MATCH_LENGTH_MAX - 2), 1 + rng.below(32_767))
                } else {
                    literal_seq(rng.next() as u8)
                }
            })
            .collect();
        let mut litlen_freq = [0u32; 288];
        let mut dist_freq = [0u32; 32];
        for f in litlen_freq.iter_mut().take(286) {
            *f = 1 << rng.below(24);
        }
        for f in dist_freq.iter_mut().take(30) {
            *f = 1 << rng.below(24);
        }
        let mut litlen_len = [0u8; 288];
        let mut dist_len = [0u8; 32];
        code_lengths(&litlen_freq, CODE_LENGTH_MAX, &mut litlen_len);
        code_lengths(&dist_freq, CODE_LENGTH_MAX, &mut dist_len);
        let mut litlen_codes = [0u16; 288];
        let mut dist_codes = [0u16; 32];
        canonical_codes(&litlen_len, &mut litlen_codes);
        canonical_codes(&dist_len, &mut dist_codes);
        Case {
            seqs,
            lc: litlen_codes,
            ll: litlen_len,
            dc: dist_codes,
            dl: dist_len,
        }
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    #[allow(unsafe_code)]
    fn bmi_symbol_writer_matches_generic() {
        if !(std::is_x86_feature_detected!("bmi1") && std::is_x86_feature_detected!("bmi2")) {
            return;
        }
        let mut rng = Rng::new(0x5EED);
        for count in [0, 1, 2, 7, 340, 341, 342, 1_000, 5_003] {
            let Case {
                seqs,
                lc,
                ll,
                dc,
                dl,
            } = random_case(&mut rng, count);
            // Start at an odd bit offset after some prefix bytes.
            let start = |w: &mut BitWriter| w.put(0b101, 3);
            let mut a = BitWriter::new(vec![9; 5]);
            start(&mut a);
            super::write_symbols_generic(&mut a, &seqs, &lc, &ll, &dc, &dl);
            let mut b = BitWriter::new(vec![9; 5]);
            start(&mut b);
            // SAFETY: `bmi1` and `bmi2` were detected above.
            unsafe { super::write_symbols_bmi(&mut b, &seqs, &lc, &ll, &dc, &dl) };
            assert_eq!(a.finish(), b.finish(), "{count} sequences");
        }
    }
}
