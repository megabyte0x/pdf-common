//! DEFLATE encoder (RFC 1951).
//!
//! The whole input is available up front, so the match finder indexes it
//! directly instead of sliding a window. Parsed sequences are buffered per
//! block; a block ends when it grows large or when the statistics of recent
//! sequences drift away from the block's (see [`Encoder::check_block`]).
//! Each block is then written in whichever of the stored, fixed-Huffman or
//! dynamic-Huffman forms is smallest.

mod block;
mod huffman;
mod matcher;
mod writer;

use block::{Freqs, Seq, literal_seq, match_seq, write_block, write_stored};
use matcher::{Chains, DISTANCE_MAX, EMPTY, HASH_MUL, Search, common_prefix, load_u32, load_u64};
use writer::BitWriter;

use crate::tables::MATCH_LENGTH_MAX;

/// Shortest match the parsers emit.
const MATCH_LENGTH_MIN: usize = 4;
/// Sequences between block-split checks.
const CHECK_INTERVAL_SEQS: usize = 1024;
/// Minimum sequences in a block before a statistics-based split is allowed.
const SPLIT_SEQS_MIN: usize = 4096;
/// A block is always ended once it holds this many sequences.
const BLOCK_SEQS_MAX: usize = 1 << 16;
/// The parsers step over one more byte per `2^SKIP_SHIFT` consecutive
/// failed searches.
const SKIP_SHIFT: u32 = 5;
/// Largest number of extra bytes stepped over per failed search.
const SKIP_MAX: usize = 31;
/// Of a match longer than twice this, the lazy parser indexes only so many
/// bytes at each end: the window holds the rest already.
const INDEXED_ENDS_BYTES: usize = 32;
/// Largest table size exponent of the level-1 parser.
const FAST_HASH_BITS_MAX: u32 = 14;

/// Level-1 hash table size (log2) for input shorter than 16 KiB.
const FAST_HASH_BITS_SMALL: u32 = 11;
/// Number of observation categories used by the split heuristic.
const CATEGORIES: usize = 19;
/// Split when the L1 distance between the recent and block distributions
/// exceeds `SPLIT_NUMERATOR / SPLIT_DENOMINATOR` (the distance ranges from 0 to 2).
const SPLIT_NUMERATOR: u64 = 2;
/// See [`SPLIT_NUMERATOR`].
const SPLIT_DENOMINATOR: u64 = 5;

// A split needs a settled part and a recent part of at least one check
// interval each, and a full block must still split on a check boundary.
const _: () = assert!(CHECK_INTERVAL_SEQS <= SPLIT_SEQS_MIN);
const _: () = assert!(SPLIT_SEQS_MIN < BLOCK_SEQS_MAX);
const _: () = assert!(BLOCK_SEQS_MAX.is_multiple_of(CHECK_INTERVAL_SEQS));
const _: () = assert!(SPLIT_NUMERATOR < 2 * SPLIT_DENOMINATOR);
const _: () = assert!(FAST_HASH_BITS_SMALL <= FAST_HASH_BITS_MAX && FAST_HASH_BITS_MAX < 32);
// A skipped stretch is at most `1 + SKIP_MAX` bytes, well inside one check
// interval of literals.
const _: () = assert!(1 + SKIP_MAX < CHECK_INTERVAL_SEQS);
// Every level's parameters are in the ranges the parsers and the match
// finder are written for.
const _: () = {
    let mut level = 1;
    while level <= 9 {
        let config = config(level);
        assert!(config.hash_len >= 5 && config.hash_len <= 8);
        assert!(config.nice <= MATCH_LENGTH_MAX);
        if let Strategy::Lazy { lazy, good } = config.strategy {
            assert!(good <= lazy && lazy <= MATCH_LENGTH_MAX);
        }
        level += 1;
    }
};

/// Parsing strategy of a level.
#[derive(Clone, Copy)]
enum Strategy {
    /// Single-candidate greedy parsing ([`parse_fast`]).
    Fast,
    /// Greedy parsing over hash chains; matches up to `insert_limit` long
    /// have their inner positions indexed.
    Greedy { insert_limit: usize },
    /// Lazy parsing over hash chains: a match at least `lazy` long is taken
    /// without looking one byte ahead, and when the pending match is at
    /// least `good` long the look-ahead follows a quarter of the chain.
    Lazy { lazy: usize, good: usize },
}

/// Tuning knobs for one compression level.
#[derive(Clone, Copy)]
struct Config {
    /// How sequences are chosen.
    strategy: Strategy,
    /// Bytes hashed by the chains (5..=8).
    hash_len: u32,
    /// Chain links followed per lookup.
    max_chain: u32,
    /// Stop searching once a match this long is found.
    nice: usize,
}

/// Parameters for `level` (1..=9; anything above 8 uses the level-9 row).
const fn config(level: u8) -> Config {
    let (strategy, hash_len, max_chain, nice) = match level {
        1 => (Strategy::Fast, 8, 0, 0),
        2 => (Strategy::Greedy { insert_limit: 8 }, 5, 4, 16),
        3 => (Strategy::Lazy { lazy: 8, good: 4 }, 6, 16, 32),
        4 => (Strategy::Lazy { lazy: 8, good: 4 }, 7, 16, 64),
        5 => (Strategy::Lazy { lazy: 16, good: 4 }, 7, 24, 128),
        6 => (Strategy::Lazy { lazy: 16, good: 4 }, 7, 32, 128),
        7 => (Strategy::Lazy { lazy: 64, good: 16 }, 7, 128, 258),
        8 => (Strategy::Lazy { lazy: 96, good: 32 }, 7, 144, 258),
        _ => (Strategy::Lazy { lazy: 96, good: 32 }, 7, 160, 258),
    };
    Config {
        strategy,
        hash_len,
        max_chain,
        nice,
    }
}

/// Compresses `data` into a raw DEFLATE stream at `level` (0..=9, clamped),
/// appended to `out`.
pub(crate) fn compress(data: &[u8], level: u8, out: Vec<u8>) -> Vec<u8> {
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("bmi1") && std::is_x86_feature_detected!("bmi2") {
        #[allow(unsafe_code)]
        // SAFETY: `compress_bmi` only requires `bmi1` and `bmi2`, both
        // checked just above.
        return unsafe { compress_bmi(data, level, out) };
    }
    compress_generic(data, level, out)
}

/// [`compress_generic`] compiled with BMI1 and BMI2.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "bmi1,bmi2")]
fn compress_bmi(data: &[u8], level: u8, out: Vec<u8>) -> Vec<u8> {
    compress_generic(data, level, out)
}

/// Body of [`compress`]; force-inlined into each build.
#[inline(always)]
fn compress_generic(data: &[u8], level: u8, mut out: Vec<u8>) -> Vec<u8> {
    let level = level.min(9);
    let out_start = out.len();
    out.reserve(if level == 0 {
        data.len() + data.len() / 65_535 * 5 + 5
    } else {
        data.len() / 2 + 64
    });
    let mut writer = BitWriter::new(out);
    let out = if level == 0 {
        write_stored(&mut writer, data, true);
        writer.finish()
    } else {
        let cfg = config(level);
        let (mut encoder, sink) = Encoder::new(data, writer);
        let sink = parse(&mut encoder, sink, cfg);
        encoder.finish(sink)
    };
    // Even empty input produces a final block.
    assert!(out.len() > out_start);
    out
}

/// Parses the whole input into `enc` as `cfg` says, using the BMI1/BMI2
/// build of the parsers when the CPU has those extensions.
///
/// The encoder is passed by value so that, inside the parser, it is a local
/// whose hot fields the compiler can keep in registers.
#[inline(always)]
fn parse(enc: &mut Encoder<'_>, sink: Sink, cfg: Config) -> Sink {
    parse_generic(enc, sink, cfg)
}

/// Runs the parser of `cfg.strategy`; force-inlined into each build.
#[inline(always)]
fn parse_generic(enc: &mut Encoder<'_>, sink: Sink, cfg: Config) -> Sink {
    // Rebuild the sink field by field so it is a fresh local rather than
    // the caller's argument memory, which the compiler will not promote.
    let mut sink = Sink {
        seqs: sink.seqs,
        len: sink.len,
        emitted: sink.emitted,
        next_check: sink.next_check,
    };
    match cfg.strategy {
        Strategy::Fast => parse_fast(enc, &mut sink),
        Strategy::Greedy { insert_limit } => parse_greedy(enc, &mut sink, cfg, insert_limit),
        Strategy::Lazy { lazy, good } => {
            // The extra link doubles history storage. Only levels 7–9
            // search long enough chains to amortize the additional traffic.
            const LONG_CHAIN_MIN: u32 = 128;
            if enc.data.len() <= DISTANCE_MAX || cfg.max_chain < LONG_CHAIN_MIN {
                parse_lazy::<1>(enc, &mut sink, cfg, lazy, good);
            } else {
                parse_lazy::<2>(enc, &mut sink, cfg, lazy, good);
            }
        }
    }
    sink
}

/// Step after `misses` consecutive failed searches (see [`SKIP_SHIFT`]).
#[inline(always)]
fn skip_step(misses: usize) -> usize {
    1 + (misses >> SKIP_SHIFT).min(SKIP_MAX)
}

/// Fast greedy parsing for level 1.
///
/// A single table maps a hash of the next eight bytes to the most recent
/// position with that hash; there are no chains. After a long run of
/// positions without any match the parser starts stepping over bytes
/// (emitting them as literals unsearched), with a step that grows with the
/// length of the run; the first match resets it. The common paths are kept
/// free of data-dependent inner loops, because on typical input the parser
/// spends most of its time recovering from mispredicted branches.
#[inline(always)]
fn parse_fast(enc: &mut Encoder<'_>, s: &mut Sink) {
    let len = enc.data.len();
    if len < 16 {
        s.literals(enc, enc.data);
    } else if len < 1 << 14 {
        parse_fast_with::<FAST_HASH_BITS_SMALL>(enc, s);
    } else {
        parse_fast_with::<FAST_HASH_BITS_MAX>(enc, s);
    }
}

/// [`parse_fast`] with a table of `1 << BITS` entries, for input of at
/// least 16 bytes. A constant table size keeps the hash shift and mask out
/// of registers.
#[inline(always)]
fn parse_fast_with<const BITS: u32>(enc: &mut Encoder<'_>, s: &mut Sink) {
    let data = enc.data;
    // Every searched position has sixteen readable bytes.
    let end = data.len() - 15;
    let mut table = vec![EMPTY; 1 << BITS];
    let hash = |word: u64| (word.wrapping_mul(HASH_MUL) >> (64 - BITS)) as usize;
    let mut pos = 0;
    let mut misses = 0usize;
    while pos < end {
        let word = load_u64(data, pos);
        let candidate = core::mem::replace(&mut table[hash(word)], pos as u32);
        let dist = (pos as u32).wrapping_sub(candidate) as usize;
        if dist.wrapping_sub(1) < DISTANCE_MAX
            && dist <= pos
            && load_u32(data, pos - dist) == word as u32
        {
            let len = match_length(data, pos - dist, pos);
            debug_assert!(len >= MATCH_LENGTH_MIN && pos + len <= data.len());
            s.matched(enc, len, dist);
            pos += len;
            misses = 0;
        } else if misses < 1 << SKIP_SHIFT {
            misses += 1;
            s.literal(enc, word as u8);
            pos += 1;
        } else {
            misses += 1;
            let next = (pos + skip_step(misses)).min(end);
            s.literals(enc, &data[pos..next]);
            pos = next;
        }
    }
    s.literals(enc, &data[pos.min(data.len())..]);
}

/// Length of the match of `data[b..]` against `data[a..]` (`a < b`, at
/// least four bytes known equal, sixteen bytes readable at `b`), capped at
/// [`MATCH_LENGTH_MAX`] and the end of the input. The first sixteen bytes are
/// resolved without branching on the data.
#[inline(always)]
fn match_length(data: &[u8], a: usize, b: usize) -> usize {
    let x0 = load_u64(data, a) ^ load_u64(data, b);
    let x1 = load_u64(data, a + 8) ^ load_u64(data, b + 8);
    let len0 = (x0.trailing_zeros() >> 3) as usize;
    let len1 = (x1.trailing_zeros() >> 3) as usize;
    let len = if x0 == 0 { 8 + len1 } else { len0 };
    if len < 16 {
        return len;
    }
    let max = (data.len() - b).min(MATCH_LENGTH_MAX);
    16 + common_prefix(data, a + 16, b + 16, max - 16)
}

/// Greedy parsing over hash chains: take the longest match at each
/// position, with the same skipping as [`parse_fast`].
#[inline(always)]
fn parse_greedy(enc: &mut Encoder<'_>, s: &mut Sink, cfg: Config, insert_limit: usize) {
    let data = enc.data;
    let mut chains = Chains::<1>::new(data.len(), cfg.hash_len);
    let hash_end = Chains::<1>::hash_end(data.len());
    let search = Search {
        beat: MATCH_LENGTH_MIN - 1,
        max_chain: cfg.max_chain,
        nice: cfg.nice,
    };
    let mut pos = 0;
    let mut misses = 0usize;
    while pos < hash_end {
        let candidates = chains.insert(data, pos);
        let (len, dist) = chains.longest_match(data, pos, candidates, search);
        if len >= MATCH_LENGTH_MIN {
            debug_assert!(pos + len <= data.len());
            s.matched(enc, len, dist);
            let end = pos + len;
            if len <= insert_limit {
                chains.insert_range(data, pos + 1..end.min(hash_end));
            }
            pos = end;
            misses = 0;
        } else {
            misses += 1;
            let end = (pos + skip_step(misses)).min(hash_end);
            s.literals(enc, &data[pos..end]);
            pos = end;
        }
    }
    s.literals(enc, &data[pos.min(data.len())..]);
}

/// Lazy parsing: before taking a match, check whether the next position
/// starts a longer one; if so, emit a literal and defer. Long runs without
/// any match are stepped over as in [`parse_fast`].
#[inline(always)]
fn parse_lazy<const LINKS: usize>(
    enc: &mut Encoder<'_>,
    s: &mut Sink,
    cfg: Config,
    lazy: usize,
    good: usize,
) {
    let data = enc.data;
    let mut chains = Chains::<LINKS>::new(data.len(), cfg.hash_len);
    let hash_end = Chains::<LINKS>::hash_end(data.len());
    let mut pos = 0;
    let mut misses = 0usize;
    // Match found at `pos - 1` that has not been emitted yet.
    let mut pending: Option<(usize, usize)> = None;
    while pos < hash_end {
        let candidates = chains.insert(data, pos);
        if let Some((prev_len, prev_dist)) = pending {
            let (len, dist) = if prev_len >= lazy {
                (0, 0)
            } else {
                let max_chain = if prev_len >= good {
                    cfg.max_chain >> 2
                } else {
                    cfg.max_chain
                };
                let search = Search {
                    beat: prev_len,
                    max_chain,
                    nice: cfg.nice,
                };
                chains.longest_match(data, pos, candidates, search)
            };
            if len > prev_len {
                s.literal(enc, data[pos - 1]);
                pending = Some((len, dist));
                pos += 1;
            } else {
                s.matched(enc, prev_len, prev_dist);
                let end = pos - 1 + prev_len;
                let last = end.min(hash_end);
                if prev_len <= 2 * INDEXED_ENDS_BYTES {
                    chains.insert_range(data, pos + 1..last);
                } else {
                    let head = pos + 1..(pos + 1 + INDEXED_ENDS_BYTES).min(last);
                    chains.insert_range(data, head);
                    chains.insert_range(data, (end - INDEXED_ENDS_BYTES).min(last)..last);
                }
                pending = None;
                pos = end;
            }
        } else {
            let search = Search {
                beat: MATCH_LENGTH_MIN - 1,
                max_chain: cfg.max_chain,
                nice: cfg.nice,
            };
            let (len, dist) = chains.longest_match(data, pos, candidates, search);
            if len >= MATCH_LENGTH_MIN {
                pending = Some((len, dist));
                misses = 0;
                pos += 1;
            } else {
                misses += 1;
                if misses < 1 << SKIP_SHIFT {
                    s.literal(enc, data[pos]);
                    pos += 1;
                } else {
                    let end = (pos + skip_step(misses)).min(hash_end);
                    s.literals(enc, &data[pos..end]);
                    pos = end;
                }
            }
        }
    }
    if let Some((len, dist)) = pending {
        s.matched(enc, len, dist);
        pos = pos - 1 + len;
    }
    s.literals(enc, &data[pos.min(data.len())..]);
}

/// The hot part of the encoder state: buffered sequences of the current
/// block and their statistics.
///
/// The parsers keep a `Sink` in a local variable rather than behind a
/// reference, so the compiler can hold the buffer's length and the input
/// offset in registers across the hot loop; it is handed to the
/// [`Encoder`] by value whenever a block check is due.
#[derive(Default)]
struct Sink {
    /// Buffer for the sequences of the current block, `seqs[..len]`. It is
    /// allocated at full size up front and never resized, because a
    /// `Vec::push` that may reallocate would force the length into memory.
    seqs: Box<[Seq]>,
    /// Number of buffered sequences.
    len: usize,
    /// Input offset just past the last buffered sequence.
    emitted: usize,
    /// `len` at which the next block check runs.
    next_check: usize,
}

impl Sink {
    /// Buffered sequences.
    fn seqs(&self) -> &[Seq] {
        &self.seqs[..self.len]
    }

    /// Appends one sequence; there is always room before a block check.
    #[inline(always)]
    fn push(&mut self, seq: Seq) {
        self.seqs[self.len] = seq;
        self.len += 1;
    }

    /// Buffers a literal.
    #[inline(always)]
    fn literal(&mut self, enc: &mut Encoder<'_>, byte: u8) {
        self.push(literal_seq(byte));
        enc.freqs.add_literal(byte);
        self.emitted += 1;
        if self.len >= self.next_check {
            self.check(enc);
        }
    }

    /// Buffers each byte of `bytes` as a literal.
    #[inline(always)]
    fn literals(&mut self, enc: &mut Encoder<'_>, mut bytes: &[u8]) {
        // Every iteration takes at least one byte, so the loop runs at most
        // `bytes.len()` times.
        while !bytes.is_empty() {
            // `len < next_check` holds between calls.
            debug_assert!(self.len < self.next_check);
            let room = self.next_check - self.len;
            let (now, rest) = bytes.split_at(room.min(bytes.len()));
            for (slot, &b) in self.seqs[self.len..self.len + now.len()]
                .iter_mut()
                .zip(now)
            {
                *slot = literal_seq(b);
                enc.freqs.add_literal(b);
            }
            self.len += now.len();
            self.emitted += now.len();
            if self.len >= self.next_check {
                self.check(enc);
            }
            bytes = rest;
        }
    }

    /// Buffers a match.
    #[inline(always)]
    fn matched(&mut self, enc: &mut Encoder<'_>, length: usize, distance: usize) {
        let seq = match_seq(length, distance);
        self.push(seq);
        enc.freqs.add_match(seq);
        self.emitted += length;
        if self.len >= self.next_check {
            self.check(enc);
        }
    }

    /// Runs the block check, moving the state through the encoder by value
    /// so that its address never escapes the parser.
    #[inline(always)]
    fn check(&mut self, enc: &mut Encoder<'_>) {
        *self = enc.check_block(core::mem::take(self));
    }
}

/// Collects parsed sequences into blocks and writes them out.
struct Encoder<'a> {
    /// Complete input.
    data: &'a [u8],
    /// Compressed output.
    writer: BitWriter,
    /// Symbol frequencies of the buffered sequences.
    freqs: Freqs,
    /// Input offset where the current block starts.
    block_start: usize,
    /// Symbol frequencies of the settled sequences: those already checked
    /// and kept in the current block.
    settled: Freqs,
    /// Number of settled sequences.
    settled_seqs: usize,
    /// Input offset where the not-yet-settled sequences start.
    settled_end: usize,
}

/// Split-heuristic histogram of a run of sequences, read off its symbol
/// frequencies: one class per high nibble of the literals and three
/// match-length classes (3 to 7, 8 to 31 and 32 to 258).
fn categories(freqs: &Freqs) -> [u32; CATEGORIES] {
    let mut out = [0u32; CATEGORIES];
    for (nibble, class) in out.iter_mut().take(16).enumerate() {
        *class = freqs.literal_class(nibble);
    }
    out[16] = freqs.length_class(3..8);
    out[17] = freqs.length_class(8..32);
    out[18] = freqs.length_class(32..MATCH_LENGTH_MAX + 1);
    out
}

impl<'a> Encoder<'a> {
    /// Creates an encoder for `data` and the empty sink that goes with it.
    fn new(data: &'a [u8], writer: BitWriter) -> (Self, Sink) {
        let encoder = Self {
            data,
            writer,
            freqs: Freqs::new(),
            block_start: 0,
            settled: Freqs::new(),
            settled_seqs: 0,
            settled_end: 0,
        };
        let sink = Sink {
            // A block check runs at most `CHECK_INTERVAL_SEQS` sequences after the
            // buffer reaches `BLOCK_SEQS_MAX`, and there is at most one
            // sequence per input byte.
            seqs: vec![0; (BLOCK_SEQS_MAX + CHECK_INTERVAL_SEQS).min(data.len() + 1)]
                .into_boxed_slice(),
            len: 0,
            emitted: 0,
            next_check: CHECK_INTERVAL_SEQS,
        };
        (encoder, sink)
    }

    /// Decides whether to end the current block, either before the most
    /// recent `CHECK_INTERVAL_SEQS` sequences (their statistics differ markedly
    /// from the rest of the block) or because the block is full.
    #[cold]
    #[inline(never)]
    fn check_block(&mut self, mut s: Sink) -> Sink {
        assert!(s.len <= s.seqs.len() && s.len >= s.next_check);
        assert!(self.settled_seqs <= s.len);
        assert!(self.block_start <= self.settled_end && self.settled_end <= s.emitted);
        let recent_from = self.settled_seqs;
        if recent_from >= SPLIT_SEQS_MIN {
            let mut recent_freqs = self.freqs.clone();
            recent_freqs.subtract(&self.settled);
            let recent = categories(&recent_freqs);
            let settled = categories(&self.settled);
            let recent_total = (s.len - recent_from) as u64;
            let settled_total = recent_from as u64;
            let distance: u64 = recent
                .iter()
                .zip(&settled)
                .map(|(&r, &s)| {
                    (u64::from(r) * settled_total).abs_diff(u64::from(s) * recent_total)
                })
                .sum();
            if distance * SPLIT_DENOMINATOR > SPLIT_NUMERATOR * settled_total * recent_total {
                // End the block before the recent sequences.
                let end = self.settled_end;
                let block_freqs = core::mem::replace(&mut self.freqs, recent_freqs);
                self.write_prefix(&mut s, recent_from, end, &block_freqs, false);
                self.settled = self.freqs.clone();
                self.settled_seqs = s.len;
                self.settled_end = s.emitted;
                s.next_check = s.len + CHECK_INTERVAL_SEQS;
                return s;
            }
        }
        self.settled = self.freqs.clone();
        self.settled_seqs = s.len;
        self.settled_end = s.emitted;
        if s.len >= BLOCK_SEQS_MAX {
            self.flush_all(&mut s, false);
        }
        s.next_check = s.len + CHECK_INTERVAL_SEQS;
        // The buffer has room for the sequences until the next check.
        assert!(s.next_check <= BLOCK_SEQS_MAX + CHECK_INTERVAL_SEQS);
        s
    }

    /// Writes every buffered sequence as one block.
    fn flush_all(&mut self, s: &mut Sink, last: bool) {
        let count = s.len;
        let end = s.emitted;
        let block_freqs = core::mem::take(&mut self.freqs);
        self.write_prefix(s, count, end, &block_freqs, last);
        self.settled = Freqs::new();
        self.settled_seqs = 0;
    }

    /// Writes the first `count` buffered sequences of `s`, which expand to
    /// the input up to `end` and have frequencies `freqs`, as one block and
    /// keeps the rest buffered.
    fn write_prefix(&mut self, s: &mut Sink, count: usize, end: usize, freqs: &Freqs, last: bool) {
        assert!(count <= s.len);
        assert!(self.block_start <= end && end <= s.emitted);
        let raw = &self.data[self.block_start..end];
        write_block(&mut self.writer, &s.seqs()[..count], freqs, raw, last);
        s.seqs.copy_within(count..s.len, 0);
        s.len -= count;
        self.block_start = end;
    }

    /// Writes the final block and returns the compressed stream.
    fn finish(mut self, mut s: Sink) -> Vec<u8> {
        // The parsers emitted every input byte exactly once.
        assert_eq!(s.emitted, self.data.len());
        self.flush_all(&mut s, true);
        assert_eq!(s.len, 0);
        assert_eq!(self.block_start, self.data.len());
        self.writer.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::compress;
    #[cfg(target_arch = "x86_64")]
    use super::compress_generic;
    #[cfg(target_arch = "x86_64")]
    use crate::test_data::{LENGTHS, skewed};
    use crate::test_data::{Rng, mixed, text};

    /// Inputs of every kind at every interesting length; the longest ones
    /// only as a mix, to keep unoptimised test builds quick.
    #[cfg(target_arch = "x86_64")]
    fn inputs() -> Vec<Vec<u8>> {
        let mut rng = Rng::new(0x0DEF_1A7E);
        let mut out = Vec::new();
        for &len in &LENGTHS {
            out.push(mixed(&mut rng, len));
            if len <= 70_001 {
                out.push(rng.bytes(len));
                out.push(text(&mut rng, len));
                out.push(skewed(&mut rng, len));
                out.push(vec![b'a'; len]);
            }
        }
        out
    }

    #[test]
    fn cached_links_preserve_the_lazy_parse() {
        fn encode<const LINKS: usize>(data: &[u8], level: u8) -> Vec<u8> {
            let cfg = super::config(level);
            let super::Strategy::Lazy { lazy, good } = cfg.strategy else {
                unreachable!()
            };
            let (mut encoder, mut sink) =
                super::Encoder::new(data, super::BitWriter::new(Vec::new()));
            super::parse_lazy::<LINKS>(&mut encoder, &mut sink, cfg, lazy, good);
            encoder.finish(sink)
        }
        let mut rng = Rng::new(771);
        for data in [mixed(&mut rng, 70001), text(&mut rng, 70001)] {
            for level in [3, 6, 9] {
                assert_eq!(encode::<1>(&data, level), encode::<2>(&data, level));
            }
        }
    }

    #[test]
    fn output_is_appended_to_the_given_buffer() {
        let mut rng = Rng::new(7);
        let data = mixed(&mut rng, 50_001);
        for level in [0, 1, 4, 9] {
            let alone = compress(&data, level, Vec::new());
            let appended = compress(&data, level, vec![1, 2, 3]);
            assert_eq!(appended[..3], [1, 2, 3]);
            assert_eq!(appended[3..], alone[..]);
        }
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    #[allow(unsafe_code)]
    fn bmi_build_matches_generic_build() {
        if !(std::is_x86_feature_detected!("bmi1") && std::is_x86_feature_detected!("bmi2")) {
            return;
        }
        for data in inputs() {
            for level in 1..=9 {
                let generic = compress_generic(&data, level, Vec::new());
                // SAFETY: `bmi1` and `bmi2` were detected above.
                let bmi = unsafe { super::compress_bmi(&data, level, Vec::new()) };
                assert_eq!(generic, bmi, "level {level}, {} bytes", data.len());
            }
        }
    }
}
