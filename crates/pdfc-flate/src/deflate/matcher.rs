//! Hash-chain match finder over the whole input.
//!
//! Positions are hashed by their next `hash_len` bytes (5 to 8). `heads`
//! holds the most recent position per hash and `prev` links each position
//! (modulo the window) to the previous one with the same hash. A long hash
//! keeps chains short and selective; a second table keyed by four bytes
//! supplies one candidate for the shorter matches the chains cannot see.
//!
//! Positions are stored as wrapping `u32` values and every candidate is
//! verified byte by byte, so stale or aliased entries can only cost time,
//! never correctness.

use crate::tables::{MATCH_LENGTH_MAX, WINDOW_SIZE_BYTES};

/// Largest hash table size exponent.
const HASH_BITS_MAX: u32 = 15;
/// Smallest hash table size exponent.
const HASH_BITS_MIN: u32 = 8;
/// Farthest distance searched. One less than the format allows, so a `prev`
/// slot is never shared by two positions inside the searched window. (When
/// `prev` is smaller than the window, the input is shorter than `prev`, so
/// slots are never shared at all.)
pub(super) const DISTANCE_MAX: usize = WINDOW_SIZE_BYTES - 1;
/// Initial table value: farther than any real distance from early positions.
pub(super) const EMPTY: u32 = u32::MAX - WINDOW_SIZE_BYTES as u32;
/// Matches shorter than this are only reported up to [`SHORT_MATCH_DISTANCE_MAX`]:
/// farther away their distance code costs about as much as the literals
/// they replace, and taking them tends to hide a longer match just ahead.
const SHORT_MATCH_LENGTH: usize = 6;
/// See [`SHORT_MATCH_LENGTH`].
const SHORT_MATCH_DISTANCE_MAX: usize = 4096;
/// Multiplier of the multiplicative hashes.
pub(super) const HASH_MUL: u64 = 0x9E37_79B9_7F4A_7C15;

const _: () = assert!(HASH_BITS_MIN <= HASH_BITS_MAX && HASH_BITS_MAX < 32);
// Positions are stored as `u32` and `EMPTY` must look farther away than any
// searched distance from every early position.
const _: () = assert!(EMPTY as usize + DISTANCE_MAX < u32::MAX as usize);
const _: () = assert!(SHORT_MATCH_DISTANCE_MAX < DISTANCE_MAX);

/// Reads four bytes little-endian at `at`.
#[inline(always)]
pub(super) fn load_u32(data: &[u8], at: usize) -> u32 {
    let mut word = [0u8; 4];
    word.copy_from_slice(&data[at..at + 4]);
    u32::from_le_bytes(word)
}

/// Reads eight bytes little-endian at `at`.
#[inline(always)]
pub(super) fn load_u64(data: &[u8], at: usize) -> u64 {
    let mut word = [0u8; 8];
    word.copy_from_slice(&data[at..at + 8]);
    u64::from_le_bytes(word)
}

/// Length of the common prefix of `data[a..]` and `data[b..]`, capped at
/// `max`, where `a < b` and `b + max <= data.len()`.
#[inline(always)]
pub(super) fn common_prefix(data: &[u8], a: usize, b: usize, max: usize) -> usize {
    debug_assert!(a < b && b + max <= data.len());
    let mut n = 0;
    while n + 8 <= max {
        let diff = load_u64(data, a + n) ^ load_u64(data, b + n);
        if diff != 0 {
            return n + (diff.trailing_zeros() / 8) as usize;
        }
        n += 8;
    }
    while n < max && data[a + n] == data[b + n] {
        n += 1;
    }
    n
}

/// Search limits for one lookup.
#[derive(Clone, Copy)]
pub(super) struct Search {
    /// Only matches longer than this are reported.
    pub(super) beat: usize,
    /// Number of chain links to follow.
    pub(super) max_chain: u32,
    /// Stop as soon as a match at least this long is found.
    pub(super) nice: usize,
}

/// Candidates for one position, returned by [`Chains::insert`].
#[derive(Clone, Copy)]
pub(super) struct Candidates {
    /// Previous head of the position's hash chain.
    chain: u32,
    /// Previous position with the same four-byte hash.
    short: u32,
}

/// Hash chains over an input buffer.
pub(super) struct Chains<const LINKS: usize> {
    /// The most recent position for each hash of `hash_len` bytes, and for
    /// each hash of four bytes. Both tables have one size, which is a power
    /// of two, and so share the hash function, the mask and the pointer.
    heads: Vec<[u32; 2]>,
    /// Previous positions with the same hash, indexed by `position & prev_mask`.
    prev: Vec<[u32; LINKS]>,
    /// `prev.len() - 1`; `prev.len()` is a power of two no larger than the window.
    prev_mask: usize,
    /// Left shift that keeps only the hashed bytes of an eight-byte load.
    key_shift: u32,
    /// Right shift that reduces the hash product to an index into `heads`.
    hash_shift: u32,
}

impl<const LINKS: usize> Chains<LINKS> {
    /// Creates empty chains hashing `hash_len` (5..=8) bytes, sized for an
    /// input of `input_len` bytes so small inputs do not pay for
    /// initialising full-size tables.
    pub(super) fn new(input_len: usize, hash_len: u32) -> Self {
        const { assert!(LINKS == 1 || LINKS == 2) };
        assert!((5..=8).contains(&hash_len));
        let prev_len = input_len.max(1).next_power_of_two().min(WINDOW_SIZE_BYTES);
        assert!(prev_len.is_power_of_two());
        let hash_bits =
            (usize::BITS - input_len.leading_zeros()).clamp(HASH_BITS_MIN, HASH_BITS_MAX);
        Self {
            heads: vec![[EMPTY; 2]; 1 << hash_bits],
            prev: vec![[EMPTY; LINKS]; prev_len],
            prev_mask: prev_len - 1,
            key_shift: 64 - 8 * hash_len,
            hash_shift: 64 - hash_bits,
        }
    }

    /// End of the positions that can be inserted: every position below the
    /// returned value has eight readable bytes.
    pub(super) const fn hash_end(input_len: usize) -> usize {
        input_len.saturating_sub(7)
    }

    /// Puts `pos` at the head of its chain, and returns the heads before it.
    #[inline(always)]
    fn replace_heads(&mut self, word: u64, pos: u32) -> Candidates {
        let (shift, mask) = (self.hash_shift, self.heads.len() - 1);
        let slot = |key: u64| (key.wrapping_mul(HASH_MUL) >> shift) as usize & mask;
        Candidates {
            chain: core::mem::replace(&mut self.heads[slot(word << self.key_shift)][0], pos),
            short: core::mem::replace(&mut self.heads[slot(word << 32)][1], pos),
        }
    }

    /// Records `pos` (`pos + 8 <= data.len()`) and returns its candidates.
    #[inline(always)]
    pub(super) fn insert(&mut self, data: &[u8], pos: usize) -> Candidates {
        debug_assert!(pos < Self::hash_end(data.len()));
        let candidates = self.replace_heads(load_u64(data, pos), pos as u32);
        let chain = candidates.chain;
        // Cache the second link on long inputs to halve dependent loads.
        // Both links still consume search budget and pass the distance checks.
        let mut links = [chain; LINKS];
        if LINKS == 2 {
            links[1] = self.prev[chain as usize & self.prev_mask][0];
        }
        self.prev[pos & self.prev_mask] = links;
        candidates
    }

    /// Records every position in `range` (each `p + 8 <= data.len()`).
    #[inline(always)]
    pub(super) fn insert_range(&mut self, data: &[u8], range: core::ops::Range<usize>) {
        for pos in range {
            self.insert(data, pos);
        }
    }

    /// Finds the longest match for `pos` among `candidates` and the chain
    /// behind them. Returns `(length, distance)`, or `(0, 0)` if nothing
    /// longer than `search.beat` was found.
    #[inline(always)]
    pub(super) fn longest_match(
        &self,
        data: &[u8],
        pos: usize,
        candidates: Candidates,
        search: Search,
    ) -> (usize, usize) {
        let max_len = (data.len() - pos).min(MATCH_LENGTH_MAX);
        let mut best = search.beat;
        if best >= max_len || pos + 4 > data.len() {
            return (0, 0);
        }
        let here = load_u32(data, pos);
        let mut best_dist = 0;
        // The four-byte candidate is the most recent position sharing the
        // first four bytes, so it is the nearest short match if there is one.
        let dist = (pos as u32).wrapping_sub(candidates.short) as usize;
        if dist.wrapping_sub(1) < DISTANCE_MAX && dist <= pos {
            let start = pos - dist;
            if load_u32(data, start) == here {
                let len = common_prefix(data, start, pos, max_len);
                if len > best {
                    best = len;
                    best_dist = dist;
                    if len >= search.nice || len >= max_len {
                        return (best, best_dist);
                    }
                }
            }
        }
        let mut candidate = candidates.chain;
        // The link after `candidate`, where the one before it holds both.
        let mut cached = None;
        let reach = pos.min(DISTANCE_MAX);
        let mut last_dist = 0;
        // What a longer match has as the four bytes that end at index `best`.
        let mut tail = load_u32(data, pos + best - 3);
        // Every link must lead strictly farther back than the one before.
        for _ in 0..search.max_chain.max(1) {
            let dist = (pos as u32).wrapping_sub(candidate) as usize;
            if dist <= last_dist || dist > reach {
                break;
            }
            last_dist = dist;
            let start = pos - dist;
            // Cheap rejection: a longer match must agree on the four bytes
            // ending at index `best` and on the first four bytes.
            if load_u32(data, start + best - 3) == tail
                && load_u32(data, start) == here
                && candidate != candidates.short
            {
                let len = common_prefix(data, start, pos, max_len);
                if len > best {
                    best = len;
                    best_dist = dist;
                    if len >= search.nice || len >= max_len {
                        break;
                    }
                    tail = load_u32(data, pos + best - 3);
                }
            }
            candidate = if let Some(link) = cached.take() {
                link
            } else {
                let links = self.prev[candidate as usize & self.prev_mask];
                if LINKS == 2 {
                    cached = Some(links[1]);
                }
                links[0]
            };
        }
        if best_dist == 0 || (best < SHORT_MATCH_LENGTH && best_dist > SHORT_MATCH_DISTANCE_MAX) {
            (0, 0)
        } else {
            debug_assert!(best <= max_len && best_dist <= DISTANCE_MAX && best_dist <= pos);
            (best, best_dist)
        }
    }
}
