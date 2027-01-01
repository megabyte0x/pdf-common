//! Image-tuned zlib / DEFLATE encoder for levels 2 to 9 (RFC 1950, RFC 1951).
//!
//! Filtered PNG scanlines combine two opposite statistical regimes:
//! * **Photo residuals**: narrow Laplacian noise concentrated in a dozen
//!   signed values around zero (`~3.4` bits/literal). A four-byte secondary
//!   hash table collides by chance at almost every pixel within 4 KiB,
//!   disabling miss skipping, triggering deep lazy chain walks, and emitting
//!   short far matches whose ~19-bit codes cost more than four literals.
//!   Hashing 6 bytes at levels 2–6 (5 bytes at levels 7–9) with no 4-byte
//!   table and rejecting short far matches skips noisy stretches rapidly and
//!   produces smaller output.
//! * **Screenshots and flat UI**: long uniform runs (mostly zero bytes from
//!   `Up`-filtered rows) mixed with repeated multi-pixel glyphs and edges.
//!   Uniform runs of 8+ bytes are emitted directly as 258-byte distance-1
//!   matches without inserting thousands of duplicate interior positions into
//!   the hash chains, and long LZ77 matches (> 24 bytes) index only their
//!   boundary positions.
//!
//! Sequences are buffered per 256 KiB segment as `(literal_len, match_len,
//! match_dist)` tokens while keeping the 32 KiB LZ77 window continuous across
//! segments; literal stretches remain in place in the input slice and pack
//! four literals per 64-bit store from a 1 KiB L1-resident table.

#[cfg(target_arch = "x86_64")]
use crate::filter::portable_only;
use core::ops::Range;

/// Maximum input bytes per DEFLATE block.
pub(crate) const SEGMENT_BYTES: usize = 1 << 18;
/// Sliding window size (RFC 1951).
const WINDOW_BYTES: usize = 32_768;
/// Extra lookahead bytes buffered past `seg_end` before flushing a non-final
/// segment so 8-byte hash loads at `seg_end - 1` stay in bounds and match
/// full-buffer hashing bit-for-bit.
const LOOKAHEAD_BYTES: usize = 8;
/// Rebase logical stream positions before they can approach `EMPTY_POS`.
const REBASE_THRESHOLD_BYTES: usize = 1 << 30;
/// Farthest back-reference distance searched (`prev` slots never alias in-window).
const DISTANCE_MAX: usize = WINDOW_BYTES - 1;
/// Sentinel position farther back than any valid match from offset 0.
const EMPTY_POS: u32 = u32::MAX - WINDOW_BYTES as u32;
/// Shortest and longest DEFLATE match lengths.
const MATCH_MIN_BYTES: usize = 3;
const MATCH_MAX_BYTES: usize = 258;
/// Shortest LZ77 hash-chain match emitted (uniform runs still use length 3).
const CHAIN_MATCH_MIN: usize = 4;

/// Longest Huffman code length emitted for literal/length and distance trees.
/// Capping at 14 bits guarantees that four literals (`4 * 14 + 7 = 63`) and a
/// full match with extra bits (`14 + 5 + 14 + 13 + 7 = 53`) each fit inside a
/// single 64-bit `BitWriter` accumulator flush without shift overflow.
const CODE_BITS_MAX: u32 = 14;
/// Longest code of the code-length alphabet (RFC 1951, section 3.2.7).
const CODELEN_BITS_MAX: u32 = 7;

const LITLEN_SYMBOLS: usize = 286;
const DIST_SYMBOLS: usize = 30;
const END_OF_BLOCK: usize = 256;
const STORED_BYTES_MAX: usize = 65_535;
const HEADER_ITEMS_MAX: usize = LITLEN_SYMBOLS + DIST_SYMBOLS;
const HEADER_BYTES_MAX: usize = (17 + 19 * 3 + HEADER_ITEMS_MAX * 14) / 8 + 8;

/// Multiplicative hash constant (64-bit golden ratio).
const HASH_MUL: u64 = 0x9E37_79B9_7F4A_7C15;
const HASH_BITS_MIN: u32 = 9;
const HASH_BITS_MAX: u32 = 16;

/// Consecutive misses shift before stepping over unsearched literal bytes.
const SKIP_SHIFT: u32 = 4;
const SKIP_MAX: usize = 32;

const CODELEN_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];

const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];

const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];

const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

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

/// RFC 1951 fixed literal/length code lengths (symbols 0..=287).
const FIXED_LITLEN_BITS: [u8; 288] = {
    let mut bits = [0u8; 288];
    let mut i = 0;
    while i < 144 {
        bits[i] = 8;
        i += 1;
    }
    while i < 256 {
        bits[i] = 9;
        i += 1;
    }
    while i < 280 {
        bits[i] = 7;
        i += 1;
    }
    while i < 288 {
        bits[i] = 8;
        i += 1;
    }
    bits
};

const FIXED_DIST_BITS: [u8; 32] = [5; 32];

/// Distance symbol (0..30) for `distance` in `1..=32768`.
#[inline(always)]
const fn dist_symbol(distance: u16) -> usize {
    debug_assert!(distance >= 1 && distance <= WINDOW_BYTES as u16);
    let d = distance - 1;
    if d < 4 {
        d as usize
    } else {
        let bits = d.ilog2();
        ((bits << 1) as usize) + (((d >> (bits - 1)) & 1) as usize)
    }
}

const _: () = assert!(4 * CODE_BITS_MAX + 7 < 64);
const _: () = assert!(CODE_BITS_MAX + 5 + CODE_BITS_MAX + 13 + 7 < 64);
const _: () = assert!(EMPTY_POS as usize + DISTANCE_MAX < u32::MAX as usize);
const _: () = {
    // Exhaustively verify `dist_symbol` across all 32,768 DEFLATE distances.
    let mut dist = 1u32;
    while dist <= WINDOW_BYTES as u32 {
        let sym = dist_symbol(dist as u16);
        let base = DIST_BASE[sym] as u32;
        let span = 1u32 << DIST_EXTRA[sym];
        assert!(dist >= base && dist < base + span);
        dist += 1;
    }
};

#[derive(Clone, Copy)]
enum Strategy {
    Greedy { insert_limit: usize },
    Lazy { lazy: usize, good: usize },
}

#[derive(Clone, Copy)]
struct Config {
    strategy: Strategy,
    hash_len: u32,
    max_chain: u32,
    nice: usize,
}

const fn config(level: u8) -> Config {
    match level {
        0..=2 => Config {
            strategy: Strategy::Greedy { insert_limit: 8 },
            hash_len: 6,
            max_chain: 4,
            nice: 32,
        },
        3 => Config {
            strategy: Strategy::Greedy { insert_limit: 16 },
            hash_len: 6,
            max_chain: 12,
            nice: 64,
        },
        4 => Config {
            strategy: Strategy::Lazy { lazy: 16, good: 6 },
            hash_len: 6,
            max_chain: 16,
            nice: 128,
        },
        5 => Config {
            strategy: Strategy::Lazy { lazy: 24, good: 8 },
            hash_len: 6,
            max_chain: 24,
            nice: 258,
        },
        6 => Config {
            strategy: Strategy::Lazy { lazy: 32, good: 8 },
            hash_len: 6,
            max_chain: 32,
            nice: 258,
        },
        7 => Config {
            strategy: Strategy::Lazy { lazy: 64, good: 16 },
            hash_len: 5,
            max_chain: 64,
            nice: 258,
        },
        8 => Config {
            strategy: Strategy::Lazy {
                lazy: 128,
                good: 32,
            },
            hash_len: 5,
            max_chain: 128,
            nice: 258,
        },
        _ => Config {
            strategy: Strategy::Lazy {
                lazy: 258,
                good: 32,
            },
            hash_len: 5,
            max_chain: 192,
            nice: 258,
        },
    }
}

#[inline(always)]
fn load_u32(data: &[u8], at: usize) -> u32 {
    let mut bytes = [0u8; 4];
    bytes.copy_from_slice(&data[at..at + 4]);
    u32::from_le_bytes(bytes)
}

#[inline(always)]
fn load_u64(data: &[u8], at: usize) -> u64 {
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&data[at..at + 8]);
    u64::from_le_bytes(bytes)
}

/// How many bytes are the same at `a` and `b`, `max` at most. `AVX2` says that
/// the CPU has it, and that the caller is compiled for it.
#[inline(always)]
fn common_prefix<const AVX2: bool>(data: &[u8], a: usize, b: usize, max: usize) -> usize {
    debug_assert!(a < b && b + max <= data.len());
    let mut n = 0;
    #[cfg(target_arch = "x86_64")]
    if AVX2 {
        for (x, y) in
            (data[a..a + max].as_chunks::<32>().0.iter()).zip(data[b..b + max].as_chunks::<32>().0)
        {
            #[allow(unsafe_code)]
            // SAFETY: `same_bytes` only requires `avx2`, which `AVX2` says.
            let same = unsafe { same_bytes(x, y) };
            if same != u32::MAX {
                return n + same.trailing_ones() as usize;
            }
            n += 32;
        }
    }
    while n + 8 <= max {
        let diff = load_u64(data, a + n) ^ load_u64(data, b + n);
        if diff != 0 {
            return n + (diff.trailing_zeros() >> 3) as usize;
        }
        n += 8;
    }
    while n < max && data[a + n] == data[b + n] {
        n += 1;
    }
    n
}

/// A bit for each byte that is the same in both.
#[cfg(target_arch = "x86_64")]
#[inline]
#[target_feature(enable = "avx2")]
fn same_bytes(x: &[u8; 32], y: &[u8; 32]) -> u32 {
    use core::arch::x86_64::{_mm256_cmpeq_epi8, _mm256_loadu_si256, _mm256_movemask_epi8};
    #[allow(unsafe_code)]
    // SAFETY: Both loads read the 32 bytes of an array.
    let (x, y) = unsafe {
        (
            _mm256_loadu_si256(x.as_ptr().cast()),
            _mm256_loadu_si256(y.as_ptr().cast()),
        )
    };
    _mm256_movemask_epi8(_mm256_cmpeq_epi8(x, y)).cast_unsigned()
}

/// Whether a match of `len` bytes at `dist` saves bits over `len` filtered
/// image residual literals (~3.5 bits each).
#[inline(always)]
const fn is_profitable_match(len: usize, dist: usize) -> bool {
    match len {
        0..=3 => false,
        4 => dist <= 64,
        5 => dist <= 1024,
        6 => dist <= 8192,
        _ => true,
    }
}

#[derive(Clone, Copy)]
struct Search {
    beat: usize,
    max_len: usize,
    max_chain: u32,
    nice: usize,
}
/// Hash-chain match finder with a single 5- or 6-byte table.
struct Chains {
    head: Vec<u32>,
    prev: Vec<u32>,
    prev_mask: usize,
    key_shift: u32,
    hash_shift: u32,
}

impl Chains {
    fn new(input_len: usize, hash_len: u32) -> Self {
        debug_assert!(hash_len == 5 || hash_len == 6);
        let prev_len = input_len.max(1).next_power_of_two().min(WINDOW_BYTES);
        let hash_bits =
            (usize::BITS - input_len.max(1).leading_zeros()).clamp(HASH_BITS_MIN, HASH_BITS_MAX);
        Self {
            head: vec![EMPTY_POS; 1 << hash_bits],
            prev: vec![EMPTY_POS; prev_len],
            prev_mask: prev_len - 1,
            key_shift: 64 - 8 * hash_len,
            hash_shift: 64 - hash_bits,
        }
    }

    fn reset(&mut self, input_len: usize, hash_len: u32) {
        debug_assert!(hash_len == 5 || hash_len == 6);
        let prev_len = input_len.max(1).next_power_of_two().min(WINDOW_BYTES);
        let hash_bits =
            (usize::BITS - input_len.max(1).leading_zeros()).clamp(HASH_BITS_MIN, HASH_BITS_MAX);
        let head_len = 1usize << hash_bits;
        if self.head.len() < head_len {
            self.head.resize(head_len, EMPTY_POS);
        }
        self.head[..head_len].fill(EMPTY_POS);
        if self.prev.len() < prev_len {
            self.prev.resize(prev_len, EMPTY_POS);
        }
        self.prev[..prev_len].fill(EMPTY_POS);
        self.prev_mask = prev_len - 1;
        self.key_shift = 64 - 8 * hash_len;
        self.hash_shift = 64 - hash_bits;
    }

    const fn hash_end(input_len: usize) -> usize {
        input_len.saturating_sub(7)
    }

    /// Shifts all stored stream positions down by `shift`, which must be a
    /// multiple of `self.prev.len()` so `prev` slot indices stay unchanged.
    fn rebase(&mut self, shift: usize) {
        debug_assert!(shift > 0 && shift.is_multiple_of(self.prev.len()));
        for slot in &mut self.head {
            if *slot != EMPTY_POS {
                *slot = (*slot as usize)
                    .checked_sub(shift)
                    .map_or(EMPTY_POS, |v| v as u32);
            }
        }
        for slot in &mut self.prev {
            if *slot != EMPTY_POS {
                *slot = (*slot as usize)
                    .checked_sub(shift)
                    .map_or(EMPTY_POS, |v| v as u32);
            }
        }
    }

    #[inline(always)]
    fn insert(&mut self, data: &[u8], pos: usize, stream_base: usize) -> u32 {
        let stream_pos = stream_base + pos;
        let word = load_u64(data, pos);
        let slot = ((word << self.key_shift).wrapping_mul(HASH_MUL) >> self.hash_shift) as usize;
        let prev_head = core::mem::replace(&mut self.head[slot], stream_pos as u32);
        self.prev[stream_pos & self.prev_mask] = prev_head;
        prev_head
    }

    /// Indexes interior positions of an accepted match `[start_plus_1..end)`.
    /// Long matches (> 24 bytes) already exist verbatim earlier in the window,
    /// so indexing only their first and last few bytes keeps chains short.
    #[inline(always)]
    fn insert_match_span(
        &mut self,
        data: &[u8],
        after_start: usize,
        end: usize,
        hash_end: usize,
        stream_base: usize,
    ) {
        let limit = end.min(hash_end);
        if after_start >= limit {
            return;
        }
        let span = limit - after_start;
        if span <= 24 {
            for p in after_start..limit {
                self.insert(data, p, stream_base);
            }
        } else {
            for p in after_start..after_start + 4 {
                self.insert(data, p, stream_base);
            }
            for p in limit - 5..limit {
                self.insert(data, p, stream_base);
            }
        }
    }

    #[inline(always)]
    fn longest_match<const AVX2: bool>(
        &self,
        data: &[u8],
        pos: usize,
        stream_base: usize,
        first_candidate: u32,
        search: Search,
    ) -> (usize, usize) {
        let mut best = search.beat;
        if best >= search.max_len || pos + 4 > data.len() {
            return (0, 0);
        }
        let here = load_u32(data, pos);
        let mut tail = load_u32(data, pos + best - 3);
        let stream_pos = (stream_base + pos) as u32;
        let mut best_dist = 0usize;
        let mut candidate = first_candidate;
        let mut chain = search.max_chain.max(1);
        let mut last_dist = 0usize;
        let nice_target = search.nice.min(search.max_len);
        let reach = DISTANCE_MAX.min(pos);

        loop {
            let dist = stream_pos.wrapping_sub(candidate) as usize;
            if dist <= last_dist || dist > reach {
                break;
            }
            last_dist = dist;
            let start = pos - dist;
            if load_u32(data, start + best - 3) == tail && load_u32(data, start) == here {
                let len = common_prefix::<AVX2>(data, start, pos, search.max_len);
                if len > best && is_profitable_match(len, dist) {
                    best = len;
                    best_dist = dist;
                    if len >= nice_target {
                        break;
                    }
                    tail = load_u32(data, pos + best - 3);
                }
            }
            chain -= 1;
            if chain == 0 {
                break;
            }
            candidate = self.prev[candidate as usize & self.prev_mask];
        }

        if best_dist == 0 {
            (0, 0)
        } else {
            (best, best_dist)
        }
    }
}

/// If `data[pos..seg_end]` begins with at least 8 identical bytes, returns the
/// end offset of that uniform run (up to `seg_end`).
#[inline(always)]
fn detect_uniform_run(data: &[u8], pos: usize, seg_end: usize) -> Option<usize> {
    if pos + 8 > seg_end {
        return None;
    }
    let word = load_u64(data, pos);
    let value = word as u8;
    if word != u64::from(value) * 0x0101_0101_0101_0101 {
        return None;
    }
    let mut end = pos + 8;
    while end + 32 <= seg_end {
        let d0 = load_u64(data, end) ^ word;
        let d1 = load_u64(data, end + 8) ^ word;
        let d2 = load_u64(data, end + 16) ^ word;
        let d3 = load_u64(data, end + 24) ^ word;
        if (d0 | d1 | d2 | d3) != 0 {
            break;
        }
        end += 32;
    }
    while end + 8 <= seg_end && load_u64(data, end) == word {
        end += 8;
    }
    if end + 8 <= seg_end {
        let diff = load_u64(data, end) ^ word;
        end += (diff.trailing_zeros() >> 3) as usize;
    } else {
        while end < seg_end && data[end] == value {
            end += 1;
        }
    }
    Some(end)
}

#[inline(always)]
fn skip_step(misses: usize) -> usize {
    1 + (misses >> SKIP_SHIFT).min(SKIP_MAX)
}

/// One match preceded by `lit_len` literal bytes in the current segment.
#[derive(Clone, Copy)]
struct MatchToken {
    lit_len: u32,
    /// Match length minus 3 (`0..=255` -> `3..=258`).
    match_len_m3: u8,
    /// Distance minus 1 (`0..=32767` -> `1..=32768`).
    match_dist_m1: u16,
}

/// Buffers tokens for one segment (`data[seg_start..seg_end]`).
struct SegmentTokens {
    tokens: Vec<MatchToken>,
    /// Start of the unemitted literal run inside `data`.
    lit_cursor: usize,
    length_counts: [u32; 29],
    dist_counts: [u32; DIST_SYMBOLS],
}

impl SegmentTokens {
    fn new() -> Self {
        Self {
            tokens: Vec::with_capacity(4096),
            lit_cursor: 0,
            length_counts: [0; 29],
            dist_counts: [0; DIST_SYMBOLS],
        }
    }

    fn reset(&mut self, seg_start: usize) {
        self.tokens.clear();
        self.lit_cursor = seg_start;
        self.length_counts = [0; 29];
        self.dist_counts = [0; DIST_SYMBOLS];
    }

    #[inline(always)]
    fn push_match(&mut self, match_pos: usize, length: usize, distance: usize) {
        debug_assert!(match_pos >= self.lit_cursor);
        debug_assert!((MATCH_MIN_BYTES..=MATCH_MAX_BYTES).contains(&length));
        debug_assert!((1..=WINDOW_BYTES).contains(&distance));
        let lit_len = (match_pos - self.lit_cursor) as u32;
        self.tokens.push(MatchToken {
            lit_len,
            match_len_m3: (length - MATCH_MIN_BYTES) as u8,
            match_dist_m1: (distance - 1) as u16,
        });
        self.length_counts[usize::from(LENGTH_SYMBOL[length])] += 1;
        self.dist_counts[dist_symbol(distance as u16)] += 1;
        self.lit_cursor = match_pos + length;
    }

    /// Emits a uniform run `data[run_start..run_end]` (length >= 8) as an
    /// optional leading literal (when `data[run_start - 1] != value`) followed
    /// by exact distance-1 matches with zero trailing literals.
    #[inline(always)]
    fn push_uniform_run(&mut self, data: &[u8], run_start: usize, run_end: usize) {
        let value = data[run_start];
        let match_pos = if run_start > 0 && data[run_start - 1] == value {
            run_start
        } else {
            run_start + 1
        };
        let mut left = run_end - match_pos;
        debug_assert!(left >= 7);
        let mut cursor = match_pos;
        while left > 0 {
            let take = if left <= MATCH_MAX_BYTES {
                left
            } else if left - MATCH_MAX_BYTES < MATCH_MIN_BYTES {
                left - MATCH_MIN_BYTES
            } else {
                MATCH_MAX_BYTES
            };
            self.push_match(cursor, take, 1);
            cursor += take;
            left -= take;
        }
        debug_assert_eq!(self.lit_cursor, run_end);
    }
}

/// Reusable DEFLATE scratch state across multiple frames of an animation.
pub(crate) struct Scratch {
    chains: Chains,
    seg_tokens: SegmentTokens,
    /// Bounded sliding input window (`<= WINDOW_BYTES + SEGMENT_BYTES + batch`).
    window: Vec<u8>,
}

impl Scratch {
    pub(crate) fn new(max_input_len: usize, level: u8) -> Self {
        let cfg = config(level);
        Self {
            chains: Chains::new(max_input_len, cfg.hash_len),
            seg_tokens: SegmentTokens::new(),
            window: Vec::new(),
        }
    }
}

/// Streaming RFC 1950 zlib / DEFLATE encoder for levels 2 to 9.
///
/// Filtered rows are fed incrementally into a bounded sliding window so the
/// encoder never materializes the full filtered raster in memory. When
/// created with [`ZlibStream::new_streaming`], each completed 256 KiB segment
/// is drained immediately to the caller's sink, bounding compressed output
/// buffering to a single segment as well.
pub(crate) struct ZlibStream<'a> {
    scratch: &'a mut Scratch,
    writer: BitWriter,
    adler: pdfc_flate::Adler32,
    cfg: Config,
    /// Already-encoded lookback bytes retained at the front of `scratch.window`.
    window_len: usize,
    /// Logical stream offset of `scratch.window[0]`.
    stream_base: usize,
    /// Total input bytes pushed so far.
    total_pushed: usize,
    /// Remaining bytes allowed by the announced input size.
    budget_bytes: usize,
    /// Whether `writer` drains after each segment instead of accumulating.
    streaming_out: bool,
}

impl<'a> ZlibStream<'a> {
    /// Appends a zlib stream for at most `total_bytes` of input directly onto
    /// `out`, keeping the full output in `out` with bounded input buffering.
    pub(crate) fn append_to(
        out: Vec<u8>,
        total_bytes: usize,
        level: u8,
        scratch: &'a mut Scratch,
    ) -> Self {
        let extra_capacity = (total_bytes / 2)
            .saturating_add(16_384)
            .min(total_bytes.saturating_add(256));
        Self::init(out, extra_capacity, total_bytes, level, scratch, false)
    }

    /// Creates a streaming zlib encoder whose compressed output buffer is
    /// bounded to one DEFLATE segment and flushed to a sink per segment.
    pub(crate) fn new_streaming(total_bytes: usize, level: u8, scratch: &'a mut Scratch) -> Self {
        let initial_cap = total_bytes.min(SEGMENT_BYTES) / 2 + 1024;
        Self::init(Vec::new(), initial_cap, total_bytes, level, scratch, true)
    }

    fn init(
        out: Vec<u8>,
        extra_capacity: usize,
        total_bytes: usize,
        level: u8,
        scratch: &'a mut Scratch,
        streaming_out: bool,
    ) -> Self {
        let cfg = config(level);
        let flg: u8 = match level {
            0..=1 => 0x01,
            2..=5 => 0x5e,
            6 => 0x9c,
            _ => 0xda,
        };
        let mut writer = BitWriter::append_to(out, extra_capacity);
        writer.put(0x78 | (u64::from(flg) << 8), 16);
        scratch.chains.reset(total_bytes, cfg.hash_len);
        scratch.window.clear();
        Self {
            scratch,
            writer,
            adler: pdfc_flate::Adler32::new(),
            cfg,
            window_len: 0,
            stream_base: 0,
            total_pushed: 0,
            budget_bytes: total_bytes,
            streaming_out,
        }
    }

    /// Extends the internal sliding window by `len` zero-initialized bytes
    /// and returns a mutable slice for filtering scanlines directly in place.
    /// Must be followed immediately by [`Self::commit_appended`].
    pub(crate) fn append_slot(&mut self, len: usize) -> &mut [u8] {
        assert!(len <= self.budget_bytes, "more input than announced");
        let start = self.scratch.window.len();
        self.scratch.window.resize(start + len, 0);
        &mut self.scratch.window[start..]
    }

    /// Commits `len` bytes just written via [`Self::append_slot`], compressing
    /// any complete segments that are now ready.
    pub(crate) fn commit_appended<E>(
        &mut self,
        len: usize,
        emit: &mut impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        assert!(len <= self.budget_bytes, "more input than announced");
        let start = self.scratch.window.len() - len;
        self.budget_bytes -= len;
        self.total_pushed += len;
        self.adler.update(&self.scratch.window[start..]);
        self.drain_complete_segments(emit)
    }

    /// Appends `data` to the sliding window and compresses any ready segments.
    pub(crate) fn push<E>(
        &mut self,
        data: &[u8],
        emit: &mut impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        if data.is_empty() {
            return Ok(());
        }
        assert!(data.len() <= self.budget_bytes, "more input than announced");
        self.budget_bytes -= data.len();
        self.total_pushed += data.len();
        self.adler.update(data);
        self.scratch.window.extend_from_slice(data);
        self.drain_complete_segments(emit)
    }

    fn drain_complete_segments<E>(
        &mut self,
        emit: &mut impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        while self.scratch.window.len() - self.window_len >= SEGMENT_BYTES + LOOKAHEAD_BYTES {
            if self.stream_base + self.window_len + SEGMENT_BYTES >= REBASE_THRESHOLD_BYTES {
                self.slide_window();
            }
            let seg_start = self.window_len;
            let seg_end = seg_start + SEGMENT_BYTES;
            self.encode_segment(seg_start, seg_end, false);
            if self.streaming_out {
                self.writer.drain_into(&mut *emit)?;
            }
            self.window_len = seg_end;
        }
        self.slide_window();
        Ok(())
    }

    /// Compresses `window[seg_start..seg_end]` as one DEFLATE block.
    fn encode_segment(&mut self, seg_start: usize, seg_end: usize, is_final: bool) {
        let data = &self.scratch.window;
        self.scratch.seg_tokens.reset(seg_start);

        parse_segment(
            data,
            seg_start..seg_end,
            self.stream_base,
            self.cfg,
            &mut self.scratch.chains,
            &mut self.scratch.seg_tokens,
        );

        write_segment_block(
            &mut self.writer,
            data,
            seg_start,
            seg_end,
            &self.scratch.seg_tokens,
            is_final,
        );
    }

    /// Retains at most `WINDOW_BYTES` of already-encoded lookback before
    /// `self.window_len`, rebasing hash chains if logical positions grow large.
    fn slide_window(&mut self) {
        if self.window_len > WINDOW_BYTES {
            let drop = self.window_len - WINDOW_BYTES;
            self.scratch.window.copy_within(drop.., 0);
            self.scratch
                .window
                .truncate(self.scratch.window.len() - drop);
            self.window_len = WINDOW_BYTES;
            self.stream_base += drop;
        }
        if self.stream_base >= REBASE_THRESHOLD_BYTES {
            let shift = self.stream_base & !(WINDOW_BYTES - 1);
            if shift > 0 {
                self.scratch.chains.rebase(shift);
                self.stream_base -= shift;
            }
        }
    }

    fn finish_blocks<E>(&mut self, emit: &mut impl FnMut(&[u8]) -> Result<(), E>) -> Result<(), E> {
        if self.total_pushed == 0 {
            self.writer.reserve(16);
            self.writer.put(1 | (1 << 1), 3);
            self.writer.put(0, 7);
            self.writer.align_to_byte();
            if self.streaming_out {
                self.writer.drain_into(&mut *emit)?;
            }
            return Ok(());
        }
        while self.window_len < self.scratch.window.len() {
            if self.stream_base + self.window_len + SEGMENT_BYTES >= REBASE_THRESHOLD_BYTES {
                self.slide_window();
            }
            let seg_start = self.window_len;
            let seg_end = (seg_start + SEGMENT_BYTES).min(self.scratch.window.len());
            let is_final = seg_end == self.scratch.window.len();
            self.encode_segment(seg_start, seg_end, is_final);
            if self.streaming_out {
                self.writer.drain_into(&mut *emit)?;
            }
            self.window_len = seg_end;
        }
        Ok(())
    }

    /// Finalizes an in-memory stream created with [`Self::append_to`].
    pub(crate) fn finish_into_vec(mut self) -> Vec<u8> {
        debug_assert!(!self.streaming_out);
        let mut noop = |_: &[u8]| Ok::<(), core::convert::Infallible>(());
        let Ok(()) = self.finish_blocks(&mut noop);
        let mut out = self.writer.finish();
        out.extend_from_slice(&self.adler.finalize().to_be_bytes());
        out
    }

    /// Finalizes a streaming encoder created with [`Self::new_streaming`],
    /// flushing the final compressed bytes and Adler-32 trailer to `emit`.
    pub(crate) fn finish_to_sink<E>(
        mut self,
        emit: &mut impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        debug_assert!(self.streaming_out);
        self.finish_blocks(emit)?;
        self.writer.align_to_byte();
        self.writer.drain_into(&mut *emit)?;
        emit(&self.adler.finalize().to_be_bytes())
    }
}

/// Appends `data` compressed as a RFC 1950 zlib stream at `level` (`2..=9`)
/// directly onto `out`, reusing `scratch` tables.
#[cfg(test)]
pub(crate) fn zlib_compress_into_with_scratch(
    data: &[u8],
    level: u8,
    out: Vec<u8>,
    scratch: &mut Scratch,
) -> Vec<u8> {
    let mut stream = ZlibStream::append_to(out, data.len(), level, scratch);
    let mut noop = |_: &[u8]| Ok::<(), core::convert::Infallible>(());
    let Ok(()) = stream.push(data, &mut noop);
    stream.finish_into_vec()
}

#[cfg(test)]
fn zlib_compress_into(data: &[u8], level: u8, out: Vec<u8>) -> Vec<u8> {
    let mut scratch = Scratch::new(data.len(), level);
    zlib_compress_into_with_scratch(data, level, out, &mut scratch)
}

/// Compresses `data` into a standalone RFC 1950 zlib stream at `level` (`2..=9`).
#[cfg(test)]
pub(crate) fn zlib_compress(data: &[u8], level: u8) -> Vec<u8> {
    zlib_compress_into(data, level, Vec::new())
}

/// Finds the matches of one segment.
///
/// Uses the AVX2 build of the parser when the CPU has it: comparing 32 bytes
/// at a time saves most of the hard-to-predict branches.
fn parse_segment(
    data: &[u8],
    segment: Range<usize>,
    stream_base: usize,
    cfg: Config,
    chains: &mut Chains,
    tokens: &mut SegmentTokens,
) {
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx2")
        && std::is_x86_feature_detected!("bmi1")
        && std::is_x86_feature_detected!("bmi2")
        && !portable_only()
    {
        #[allow(unsafe_code)]
        // SAFETY: The features that `parse_segment_avx2` requires were checked
        // just above.
        return unsafe { parse_segment_avx2(data, segment, stream_base, cfg, chains, tokens) };
    }
    parse_segment_generic::<false>(data, segment, stream_base, cfg, chains, tokens);
}

/// [`parse_segment_generic`] compiled with AVX2.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,bmi1,bmi2")]
fn parse_segment_avx2(
    data: &[u8],
    segment: Range<usize>,
    stream_base: usize,
    cfg: Config,
    chains: &mut Chains,
    tokens: &mut SegmentTokens,
) {
    parse_segment_generic::<true>(data, segment, stream_base, cfg, chains, tokens);
}

#[inline(always)]
fn parse_segment_generic<const AVX2: bool>(
    data: &[u8],
    segment: Range<usize>,
    stream_base: usize,
    cfg: Config,
    chains: &mut Chains,
    tokens: &mut SegmentTokens,
) {
    match cfg.strategy {
        Strategy::Greedy { insert_limit } => {
            parse_segment_greedy::<AVX2>(
                data,
                segment,
                stream_base,
                cfg,
                insert_limit,
                chains,
                tokens,
            );
        }
        Strategy::Lazy { lazy, good } => {
            parse_segment_lazy::<AVX2>(
                data,
                segment,
                stream_base,
                cfg,
                [lazy, good],
                chains,
                tokens,
            );
        }
    }
}

#[inline(always)]
fn parse_segment_greedy<const AVX2: bool>(
    data: &[u8],
    Range {
        start: seg_start,
        end: seg_end,
    }: Range<usize>,
    stream_base: usize,
    cfg: Config,
    insert_limit: usize,
    chains: &mut Chains,
    tokens: &mut SegmentTokens,
) {
    let global_hash_end = Chains::hash_end(data.len());
    let parse_end = seg_end.min(global_hash_end);
    let min_beat = (cfg.hash_len as usize - 1).max(CHAIN_MATCH_MIN - 1);
    let mut pos = seg_start;
    let mut misses = 0usize;

    while pos < parse_end {
        if let Some(run_end) = detect_uniform_run(data, pos, seg_end) {
            chains.insert(data, pos, stream_base);
            tokens.push_uniform_run(data, pos, run_end);
            let tail_from = run_end.saturating_sub(5).max(pos + 1);
            for p in tail_from..run_end.min(global_hash_end) {
                chains.insert(data, p, stream_base);
            }
            pos = run_end;
            misses = 0;
            continue;
        }

        let first = chains.insert(data, pos, stream_base);
        let max_len = (seg_end - pos).min(MATCH_MAX_BYTES);
        let (len, dist) = chains.longest_match::<AVX2>(
            data,
            pos,
            stream_base,
            first,
            Search {
                beat: min_beat,
                max_len,
                max_chain: cfg.max_chain,
                nice: cfg.nice,
            },
        );
        if len > min_beat {
            tokens.push_match(pos, len, dist);
            let end = pos + len;
            if len <= insert_limit {
                chains.insert_match_span(data, pos + 1, end, global_hash_end, stream_base);
            } else {
                for p in end.saturating_sub(4).max(pos + 1)..end.min(global_hash_end) {
                    chains.insert(data, p, stream_base);
                }
            }
            pos = end;
            misses = 0;
        } else {
            misses += 1;
            pos = (pos + skip_step(misses)).min(parse_end);
        }
    }
}

#[inline(always)]
fn parse_segment_lazy<const AVX2: bool>(
    data: &[u8],
    Range {
        start: seg_start,
        end: seg_end,
    }: Range<usize>,
    stream_base: usize,
    cfg: Config,
    [lazy, good]: [usize; 2],
    chains: &mut Chains,
    tokens: &mut SegmentTokens,
) {
    let global_hash_end = Chains::hash_end(data.len());
    let parse_end = seg_end.min(global_hash_end);
    let min_beat = (cfg.hash_len as usize - 1).max(CHAIN_MATCH_MIN - 1);
    let mut pos = seg_start;
    let mut misses = 0usize;
    let mut pending: Option<(usize, usize)> = None;

    while pos < parse_end {
        if pending.is_none()
            && let Some(run_end) = detect_uniform_run(data, pos, seg_end)
        {
            chains.insert(data, pos, stream_base);
            tokens.push_uniform_run(data, pos, run_end);
            let tail_from = run_end.saturating_sub(5).max(pos + 1);
            for p in tail_from..run_end.min(global_hash_end) {
                chains.insert(data, p, stream_base);
            }
            pos = run_end;
            misses = 0;
            continue;
        }

        let first = chains.insert(data, pos, stream_base);
        if let Some((prev_len, prev_dist)) = pending {
            let max_len = (seg_end - pos).min(MATCH_MAX_BYTES);
            let (len, dist) = if prev_len >= lazy || prev_len >= max_len {
                (0, 0)
            } else {
                let budget = if prev_len >= good {
                    (cfg.max_chain >> 2).max(1)
                } else {
                    cfg.max_chain
                };
                chains.longest_match::<AVX2>(
                    data,
                    pos,
                    stream_base,
                    first,
                    Search {
                        beat: prev_len,
                        max_len,
                        max_chain: budget,
                        nice: cfg.nice,
                    },
                )
            };
            if len > prev_len {
                pending = Some((len, dist));
                pos += 1;
            } else {
                let match_start = pos - 1;
                tokens.push_match(match_start, prev_len, prev_dist);
                let end = match_start + prev_len;
                chains.insert_match_span(data, pos + 1, end, global_hash_end, stream_base);
                pending = None;
                pos = end;
            }
        } else {
            let max_len = (seg_end - pos).min(MATCH_MAX_BYTES);
            let (len, dist) = chains.longest_match::<AVX2>(
                data,
                pos,
                stream_base,
                first,
                Search {
                    beat: min_beat,
                    max_len,
                    max_chain: cfg.max_chain,
                    nice: cfg.nice,
                },
            );
            if len > min_beat {
                pending = Some((len, dist));
                misses = 0;
                pos += 1;
            } else {
                misses += 1;
                pos = (pos + skip_step(misses)).min(parse_end);
            }
        }
    }

    if let Some((prev_len, prev_dist)) = pending {
        let match_start = pos - 1;
        tokens.push_match(match_start, prev_len, prev_dist);
        let end = match_start + prev_len;
        chains.insert_match_span(data, pos, end, global_hash_end, stream_base);
    }
}

#[inline(always)]
fn count_bytes(data: &[u8], tables: &mut [[u32; 256]; 4]) {
    let (quads, rest) = data.as_chunks::<4>();
    for quad in quads {
        tables[0][usize::from(quad[0])] += 1;
        tables[1][usize::from(quad[1])] += 1;
        tables[2][usize::from(quad[2])] += 1;
        tables[3][usize::from(quad[3])] += 1;
    }
    for &byte in rest {
        tables[0][usize::from(byte)] += 1;
    }
}

fn count_segment_litlen(
    data: &[u8],
    seg_start: usize,
    seg_end: usize,
    tokens: &SegmentTokens,
) -> [u32; LITLEN_SYMBOLS] {
    let mut tables = [[0u32; 256]; 4];
    let mut cursor = seg_start;
    for tok in &tokens.tokens {
        let lit_end = cursor + tok.lit_len as usize;
        if lit_end > cursor {
            count_bytes(&data[cursor..lit_end], &mut tables);
        }
        cursor = lit_end + usize::from(tok.match_len_m3) + MATCH_MIN_BYTES;
    }
    if seg_end > cursor {
        count_bytes(&data[cursor..seg_end], &mut tables);
    }
    let mut counts = [0u32; LITLEN_SYMBOLS];
    for i in 0..256 {
        counts[i] = tables[0][i] + tables[1][i] + tables[2][i] + tables[3][i];
    }
    counts[END_OF_BLOCK] = 1;
    counts[257..].copy_from_slice(&tokens.length_counts);
    counts
}

fn write_segment_block(
    writer: &mut BitWriter,
    data: &[u8],
    seg_start: usize,
    seg_end: usize,
    tokens: &SegmentTokens,
    is_final: bool,
) {
    let raw = &data[seg_start..seg_end];
    let litlen_counts = count_segment_litlen(data, seg_start, seg_end, tokens);

    let mut litlen_bits = [0u8; LITLEN_SYMBOLS];
    code_lengths(&litlen_counts, CODE_BITS_MAX, &mut litlen_bits);
    let mut dist_bits = [0u8; DIST_SYMBOLS];
    code_lengths(&tokens.dist_counts, CODE_BITS_MAX, &mut dist_bits);

    let header = DynamicHeader::new(&litlen_bits, &dist_bits);

    let mut dynamic_bits = 3 + header.bits();
    let mut fixed_bits = 3u64;
    for (sym, &count) in litlen_counts.iter().enumerate() {
        if count == 0 {
            continue;
        }
        let extra = if sym >= 257 {
            u64::from(LENGTH_EXTRA[sym - 257])
        } else {
            0
        };
        dynamic_bits += u64::from(count) * (u64::from(litlen_bits[sym]) + extra);
        fixed_bits += u64::from(count) * (u64::from(FIXED_LITLEN_BITS[sym]) + extra);
    }
    for (sym, &count) in tokens.dist_counts.iter().enumerate() {
        if count == 0 {
            continue;
        }
        let extra = u64::from(DIST_EXTRA[sym]);
        dynamic_bits += u64::from(count) * (u64::from(dist_bits[sym]) + extra);
        fixed_bits += u64::from(count) * (5 + extra);
    }

    let stored_chunks = raw.len().div_ceil(STORED_BYTES_MAX).max(1) as u64;
    let pad_bits = u64::from((8 - (writer.count + 3) % 8) % 8);
    let stored_bits =
        3 + pad_bits + (stored_chunks - 1) * 8 + stored_chunks * 32 + raw.len() as u64 * 8;

    let best_bits = dynamic_bits.min(fixed_bits).min(stored_bits);
    writer.reserve((best_bits.div_ceil(8) as usize).max(HEADER_BYTES_MAX) + 16);

    if stored_bits <= dynamic_bits && stored_bits <= fixed_bits {
        write_stored(writer, raw, is_final);
        return;
    }

    if fixed_bits <= dynamic_bits {
        writer.put(u64::from(is_final) | (1 << 1), 3);
        let mut fixed_ll = [0u8; LITLEN_SYMBOLS];
        fixed_ll.copy_from_slice(&FIXED_LITLEN_BITS[..LITLEN_SYMBOLS]);
        let mut fixed_d = [0u8; DIST_SYMBOLS];
        fixed_d.copy_from_slice(&FIXED_DIST_BITS[..DIST_SYMBOLS]);
        let codes = BlockCodes::new(&fixed_ll, &fixed_d, &FIXED_LITLEN_BITS, &FIXED_DIST_BITS);
        codes.write_tokens(writer, data, seg_start, seg_end, tokens);
    } else {
        writer.put(u64::from(is_final) | (2 << 1), 3);
        header.write(writer);
        let codes = BlockCodes::new(&litlen_bits, &dist_bits, &litlen_bits, &dist_bits);
        codes.write_tokens(writer, data, seg_start, seg_end, tokens);
    }
}

fn write_stored(writer: &mut BitWriter, data: &[u8], is_final: bool) {
    let mut chunks = data.chunks(STORED_BYTES_MAX).peekable();
    while let Some(piece) = chunks.next() {
        let final_chunk = is_final && chunks.peek().is_none();
        writer.put(u64::from(final_chunk), 3);
        writer.align_to_byte();
        let length = piece.len() as u64;
        writer.put(length | ((!length & 0xffff) << 16), 32);
        writer.put_bytes(piece);
    }
}

const ENTRY_CODE_MASK: u32 = (1 << ENTRY_LENGTH_SHIFT) - 1;
const ENTRY_LENGTH_SHIFT: u32 = 27;

struct BlockCodes {
    litlen: [u32; LITLEN_SYMBOLS],
    dist: [u32; DIST_SYMBOLS],
}

impl BlockCodes {
    /// Builds bit-reversed code entries; `canon_ll` and `canon_dist` hold the
    /// full canonical code-length slice (288/32 for fixed Huffman, 286/30 for
    /// dynamic Huffman).
    fn new(
        litlen_bits: &[u8; LITLEN_SYMBOLS],
        dist_bits: &[u8; DIST_SYMBOLS],
        canon_ll: &[u8],
        canon_dist: &[u8],
    ) -> Self {
        let mut ll_codes = [0u16; 288];
        canonical_codes(canon_ll, &mut ll_codes[..canon_ll.len()]);
        let mut litlen = [0u32; LITLEN_SYMBOLS];
        for i in 0..LITLEN_SYMBOLS {
            litlen[i] = u32::from(ll_codes[i]) | (u32::from(litlen_bits[i]) << ENTRY_LENGTH_SHIFT);
        }

        let mut d_codes = [0u16; 32];
        canonical_codes(canon_dist, &mut d_codes[..canon_dist.len()]);
        let mut dist = [0u32; DIST_SYMBOLS];
        for i in 0..DIST_SYMBOLS {
            dist[i] = u32::from(d_codes[i]) | (u32::from(dist_bits[i]) << ENTRY_LENGTH_SHIFT);
        }

        Self { litlen, dist }
    }

    #[inline(always)]
    fn write_symbol(&self, writer: &mut BitWriter, symbol: usize) {
        let entry = self.litlen[symbol];
        writer.put(
            u64::from(entry & ENTRY_CODE_MASK),
            entry >> ENTRY_LENGTH_SHIFT,
        );
    }

    #[inline(always)]
    fn write_literals(&self, writer: &mut BitWriter, literals: &[u8]) {
        let singles: &[u32; 256] = self.litlen[..256]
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

    /// Writes a complete match (length code + length extra + distance code +
    /// distance extra, at most 46 bits) in a single 64-bit accumulator flush.
    #[inline(always)]
    fn write_match(&self, writer: &mut BitWriter, length: usize, distance: usize) {
        let len_idx = usize::from(LENGTH_SYMBOL[length]);
        let len_entry = self.litlen[257 + len_idx];
        let len_code_bits = len_entry >> ENTRY_LENGTH_SHIFT;
        let len_extra = (length - usize::from(LENGTH_BASE[len_idx])) as u64;
        let len_extra_bits = u32::from(LENGTH_EXTRA[len_idx]);

        let dist_idx = dist_symbol(distance as u16);
        let dist_entry = self.dist[dist_idx];
        let dist_code_bits = dist_entry >> ENTRY_LENGTH_SHIFT;
        let dist_extra = (distance - usize::from(DIST_BASE[dist_idx])) as u64;
        let dist_extra_bits = u32::from(DIST_EXTRA[dist_idx]);

        let len_total = len_code_bits + len_extra_bits;
        let combined = u64::from(len_entry & ENTRY_CODE_MASK)
            | (len_extra << len_code_bits)
            | (u64::from(dist_entry & ENTRY_CODE_MASK) << len_total)
            | (dist_extra << (len_total + dist_code_bits));
        let total_bits = len_total + dist_code_bits + dist_extra_bits;
        writer.put_wide(combined, total_bits);
    }

    fn write_tokens(
        &self,
        writer: &mut BitWriter,
        data: &[u8],
        seg_start: usize,
        seg_end: usize,
        tokens: &SegmentTokens,
    ) {
        let mut cursor = seg_start;
        for tok in &tokens.tokens {
            let lit_end = cursor + tok.lit_len as usize;
            if lit_end > cursor {
                self.write_literals(writer, &data[cursor..lit_end]);
            }
            let length = usize::from(tok.match_len_m3) + MATCH_MIN_BYTES;
            let distance = usize::from(tok.match_dist_m1) + 1;
            self.write_match(writer, length, distance);
            cursor = lit_end + length;
        }
        if seg_end > cursor {
            self.write_literals(writer, &data[cursor..seg_end]);
        }
        self.write_symbol(writer, END_OF_BLOCK);
    }
}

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

        let pair0 = u64::from(e0 & ENTRY_CODE_MASK) | (u64::from(e1 & ENTRY_CODE_MASK) << len0);
        let pair1 = u64::from(e2 & ENTRY_CODE_MASK) | (u64::from(e3 & ENTRY_CODE_MASK) << len2);
        let len01 = len0 + len1;
        let joined = pair0 | (pair1 << len01);

        bits |= joined << count;
        count += len01 + len2 + len3;
        out[position..position + 8].copy_from_slice(&bits.to_le_bytes());
        position += (count >> 3) as usize;
        bits >>= count & !7;
        count &= 7;
    }
    (writer.bits, writer.count, writer.position) = (bits, count, position);
}

struct DynamicHeader {
    litlen_count: usize,
    dist_count: usize,
    items: [(u8, u8); HEADER_ITEMS_MAX],
    items_len: usize,
    codelen_bits: [u8; 19],
    codelen_count: usize,
}

impl DynamicHeader {
    fn new(litlen_bits: &[u8; LITLEN_SYMBOLS], dist_bits: &[u8; DIST_SYMBOLS]) -> Self {
        let mut litlen_count = LITLEN_SYMBOLS;
        while litlen_count > 257 && litlen_bits[litlen_count - 1] == 0 {
            litlen_count -= 1;
        }
        let mut dist_count = DIST_SYMBOLS;
        while dist_count > 1 && dist_bits[dist_count - 1] == 0 {
            dist_count -= 1;
        }
        let mut lengths = [0u8; HEADER_ITEMS_MAX];
        lengths[..litlen_count].copy_from_slice(&litlen_bits[..litlen_count]);
        lengths[litlen_count..litlen_count + dist_count].copy_from_slice(&dist_bits[..dist_count]);

        let mut items = [(0u8, 0u8); HEADER_ITEMS_MAX];
        let items_len = run_length_code(&lengths[..litlen_count + dist_count], &mut items);
        let mut counts = [0u32; 19];
        for &(symbol, _) in &items[..items_len] {
            counts[usize::from(symbol)] += 1;
        }
        let mut codelen_bits = [0u8; 19];
        code_lengths(&counts, CODELEN_BITS_MAX, &mut codelen_bits);
        let mut codelen_count = 19;
        while codelen_count > 4 && codelen_bits[CODELEN_ORDER[codelen_count - 1]] == 0 {
            codelen_count -= 1;
        }
        Self {
            litlen_count,
            dist_count,
            items,
            items_len,
            codelen_bits,
            codelen_count,
        }
    }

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
        writer.put((self.dist_count - 1) as u64, 5);
        writer.put((self.codelen_count - 4) as u64, 4);
        for &symbol in &CODELEN_ORDER[..self.codelen_count] {
            writer.put(u64::from(self.codelen_bits[symbol]), 3);
        }
        let mut codes = [0u16; 19];
        canonical_codes(&self.codelen_bits, &mut codes);
        for &(symbol, extra) in &self.items[..self.items_len] {
            let index = usize::from(symbol);
            writer.put(u64::from(codes[index]), u32::from(self.codelen_bits[index]));
            let extra_bits = codelen_extra_bits(symbol);
            if extra_bits > 0 {
                writer.put(u64::from(extra), u32::from(extra_bits));
            }
        }
    }
}

const fn codelen_extra_bits(symbol: u8) -> u8 {
    match symbol {
        16 => 2,
        17 => 3,
        18 => 7,
        _ => 0,
    }
}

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
    if leaves == 0 {
        // An unused distance tree still emits two 1-bit placeholders so every
        // decoder sees a complete prefix tree.
        lengths[0] = 1;
        lengths[1] = 1;
        return;
    }
    if leaves == 1 {
        let first = weights[0].1;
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
    let mut used: u64 = (1..=limit)
        .map(|length| u64::from(per_length[length]) << (limit - length))
        .sum();
    while used > 1 << limit {
        per_length[limit] -= 1;
        let split = (1..limit)
            .rev()
            .find(|&length| per_length[length] > 0)
            .unwrap_or_else(|| unreachable!("a shorter code exists"));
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

struct BitWriter {
    out: Vec<u8>,
    position: usize,
    bits: u64,
    count: u32,
}

impl BitWriter {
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

    #[inline(always)]
    fn put(&mut self, value: u64, count: u32) {
        debug_assert!(count <= 32 && self.count <= 7);
        debug_assert!(count == 32 || value >> count == 0);
        self.bits |= value << self.count;
        self.count += count;
        self.flush();
    }

    /// Appends up to 56 bits (`self.count + count < 64`) and flushes in one store.
    #[inline(always)]
    fn put_wide(&mut self, value: u64, count: u32) {
        debug_assert!(self.count <= 7 && self.count + count < 64);
        debug_assert_eq!(value >> count, 0);
        self.bits |= value << self.count;
        self.count += count;
        self.flush();
    }

    #[inline(always)]
    fn flush(&mut self) {
        let position = self.position;
        self.out[position..position + 8].copy_from_slice(&self.bits.to_le_bytes());
        self.position += (self.count >> 3) as usize;
        self.bits >>= self.count & !7;
        self.count &= 7;
    }

    fn align_to_byte(&mut self) {
        let pad = (8 - self.count % 8) % 8;
        if pad > 0 {
            self.put(0, pad);
        }
    }

    fn put_bytes(&mut self, bytes: &[u8]) {
        self.align_to_byte();
        debug_assert_eq!(self.count, 0);
        self.reserve(bytes.len());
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

    fn check_all_levels(data: &[u8]) {
        for level in 2..=9u8 {
            let compressed = zlib_compress(data, level);
            #[cfg(target_arch = "x86_64")]
            {
                use crate::filter::PORTABLE_ONLY;
                PORTABLE_ONLY.set(true);
                let portable = zlib_compress(data, level);
                PORTABLE_ONLY.set(false);
                assert!(compressed == portable, "level {level}, len {}", data.len());
            }
            let back = pdfc_flate::zlib_decompress(&compressed)
                .unwrap_or_else(|e| panic!("level {level}, len {}: {e:?}", data.len()));
            assert_eq!(back, data, "level {level}, len {}", data.len());
        }
    }

    #[test]
    fn round_trips_across_regimes_and_levels() {
        check_all_levels(&[]);
        check_all_levels(&[42]);
        check_all_levels(&[0; 7]);
        check_all_levels(&[0; 8]);
        check_all_levels(&[0; 259]);
        check_all_levels(&[0; 260]);
        check_all_levels(&vec![9; 70_000]);

        let mut seed = 0x9E37_79B9u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };

        // Random incompressible data (stored-block fallback).
        let random: Vec<u8> = (0..140_000).map(|_| next() as u8).collect();
        let compressed_random = zlib_compress(&random, 6);
        assert_eq!(
            pdfc_flate::zlib_decompress(&compressed_random).unwrap(),
            random
        );
        assert!(compressed_random.len() <= random.len() + 64);

        // Narrow Laplacian photo-residual stream across segment boundaries.
        let residuals: Vec<u8> = (0..SEGMENT_BYTES + 20_000)
            .map(|_| ((next() % 9) as i8 - 4) as u8)
            .collect();
        check_all_levels(&residuals);

        // Screenshot-like mix of uniform runs and repeated multi-byte patterns.
        let mut screen = Vec::new();
        let glyph = [12u8, 240, 3, 19, 88, 201, 44, 177, 9];
        for i in 0..400 {
            screen.extend(std::iter::repeat_n(0u8, (i * 13) % 900));
            screen.extend_from_slice(&glyph);
            if i % 5 == 0 {
                screen.extend_from_slice(&glyph);
            }
        }
        check_all_levels(&screen);
    }

    #[test]
    fn common_prefix_ends_at_the_first_difference() {
        for max in [0, 1, 7, 8, 31, 32, 33, 63, 64, 100, MATCH_MAX_BYTES] {
            for differs in (0..=max + 1).filter(|d| d % 7 < 2 || d + 2 > max) {
                let mut data = vec![5_u8; 300 + max];
                if differs < max {
                    data[300 + differs] = 6;
                }
                let expected = differs.min(max);
                assert_eq!(common_prefix::<false>(&data, 0, 300, max), expected);
                #[cfg(target_arch = "x86_64")]
                if std::is_x86_feature_detected!("avx2") {
                    assert_eq!(common_prefix::<true>(&data, 0, 300, max), expected);
                }
            }
        }
    }

    #[test]
    fn streaming_matches_single_shot_bit_for_bit() {
        let mut seed = 0x517c_c1b7u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };

        // > 2 full segments mixing photo noise, uniform runs crossing segment
        // edges, repeated multi-byte glyphs, and incompressible stretches.
        let total = 2 * SEGMENT_BYTES + 37_000;
        let mut data = Vec::with_capacity(total);
        while data.len() < total {
            let phase = (data.len() / 20_000) % 4;
            match phase {
                0 => data.push(((next() % 11) as i8 - 5) as u8),
                1 => {
                    let take = 1200.min(total - data.len());
                    data.extend(std::iter::repeat_n((next() % 3) as u8, take));
                }
                2 => {
                    let glyph = [11u8, 22, 33, 44, 55, 66, 77, 88, 99, 111];
                    let take = glyph.len().min(total - data.len());
                    data.extend_from_slice(&glyph[..take]);
                }
                _ => data.push(next() as u8),
            }
        }

        for level in [2u8, 3, 6, 7, 9] {
            let reference = zlib_compress(&data, level);
            assert_eq!(pdfc_flate::zlib_decompress(&reference).unwrap(), data);

            for chunk_size in [
                1001usize,
                6001,
                SEGMENT_BYTES - 3,
                SEGMENT_BYTES,
                SEGMENT_BYTES + 8,
            ] {
                let mut scratch = Scratch::new(data.len(), level);
                let mut stream = ZlibStream::append_to(Vec::new(), data.len(), level, &mut scratch);
                let mut noop = |_: &[u8]| Ok::<(), core::convert::Infallible>(());
                for chunk in data.chunks(chunk_size) {
                    let Ok(()) = stream.push(chunk, &mut noop);
                }
                let streamed_vec = stream.finish_into_vec();
                assert_eq!(
                    streamed_vec, reference,
                    "append_to mismatch at level {level}, chunk_size {chunk_size}"
                );
                assert!(
                    scratch.window.capacity() < data.len(),
                    "window grew to full input ({} >= {})",
                    scratch.window.capacity(),
                    data.len()
                );

                let mut scratch2 = Scratch::new(data.len(), level);
                let mut sink_stream = ZlibStream::new_streaming(data.len(), level, &mut scratch2);
                let mut out = Vec::new();
                let mut emit = |bytes: &[u8]| -> Result<(), core::convert::Infallible> {
                    out.extend_from_slice(bytes);
                    Ok(())
                };
                for chunk in data.chunks(chunk_size) {
                    let Ok(()) = sink_stream.push(chunk, &mut emit);
                }
                let Ok(()) = sink_stream.finish_to_sink(&mut emit);
                assert_eq!(
                    out, reference,
                    "sink mismatch at level {level}, chunk_size {chunk_size}"
                );
            }
        }
    }

    #[test]
    fn chains_rebase_preserves_window_matches() {
        let mut data = Vec::with_capacity(SEGMENT_BYTES + 40_000);
        let pattern = b"abcdef0123456789_repeating_png_scanline_";
        while data.len() < SEGMENT_BYTES + 40_000 {
            let take = pattern.len().min(SEGMENT_BYTES + 40_000 - data.len());
            data.extend_from_slice(&pattern[..take]);
        }
        let mut scratch = Scratch::new(data.len(), 6);
        let mut stream = ZlibStream::append_to(Vec::new(), data.len(), 6, &mut scratch);
        let mut noop = |_: &[u8]| Ok::<(), core::convert::Infallible>(());
        // Push past the first segment so `window_len == WINDOW_BYTES` and
        // `stream_base > 0`, then force a rebase and push the rest.
        let split = SEGMENT_BYTES + LOOKAHEAD_BYTES + 4096;
        let Ok(()) = stream.push(&data[..split], &mut noop);
        assert!(stream.stream_base >= WINDOW_BYTES);
        let shift = stream.stream_base & !(WINDOW_BYTES - 1);
        assert!(shift > 0);
        stream.scratch.chains.rebase(shift);
        stream.stream_base -= shift;
        let Ok(()) = stream.push(&data[split..], &mut noop);
        let compressed = stream.finish_into_vec();
        assert_eq!(pdfc_flate::zlib_decompress(&compressed).unwrap(), data);
        assert_eq!(compressed, zlib_compress(&data, 6));
    }

    #[test]
    fn streaming_sink_error_stops_immediately() {
        let data = vec![42u8; SEGMENT_BYTES + LOOKAHEAD_BYTES + 16];
        let mut scratch = Scratch::new(data.len(), 6);
        let mut stream = ZlibStream::new_streaming(data.len(), 6, &mut scratch);
        let mut calls = 0usize;
        let err = stream.push(&data, &mut |_| -> Result<(), &'static str> {
            calls += 1;
            Err("disk full")
        });
        assert_eq!(err, Err("disk full"));
        assert_eq!(calls, 1);
    }
}
