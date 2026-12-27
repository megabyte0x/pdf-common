//! DCT token coding for the VP8 encoder (RFC 6386 section 13, inverted):
//! one walk over a block's levels drives writing, statistics gathering
//! and rate estimation alike.

use super::bool_encoder::{BoolEncoder, bit_cost};
use super::tables::COEFF_UPDATE_PROBS;
use super::{
    BANDS, CAT3_PROBS, CAT4_PROBS, CAT5_PROBS, CAT6_PROBS, NUM_BANDS, NUM_CTX, NUM_PROBAS,
    NUM_TYPES,
};

/// Number of coefficient probabilities.
pub(crate) const PROBS_LEN: usize = NUM_TYPES * NUM_BANDS * NUM_CTX * NUM_PROBAS;

/// Receives the booleans of a token walk.
pub(crate) trait TokenSink {
    /// `slot` names the coefficient probability used, if any.
    fn put(&mut self, slot: Option<usize>, prob: u8, bit: bool);
}

impl TokenSink for BoolEncoder {
    #[inline]
    fn put(&mut self, _slot: Option<usize>, prob: u8, bit: bool) {
        self.write_bool(prob, bit);
    }
}

/// Counts of false/true decisions per coefficient probability.
pub(crate) struct TokenStats {
    pub counts: Vec<[u32; 2]>,
}

impl TokenStats {
    pub(crate) fn new() -> Self {
        Self {
            counts: vec![[0; 2]; PROBS_LEN],
        }
    }

    /// Probabilities worth transmitting, starting from `probs`: returns
    /// the new table and which entries changed.
    pub(crate) fn optimise(&self, probs: &[u8; PROBS_LEN]) -> ([u8; PROBS_LEN], [bool; PROBS_LEN]) {
        let mut out = *probs;
        let mut updated = [false; PROBS_LEN];
        for i in 0..PROBS_LEN {
            let [c0, c1] = self.counts[i];
            let total = u64::from(c0) + u64::from(c1);
            if total == 0 {
                continue;
            }
            let p = ((u64::from(c0) * 256 + total / 2) / total).clamp(1, 255) as u8;
            let cost = |prob: u8| {
                u64::from(c0) * u64::from(bit_cost(prob, false))
                    + u64::from(c1) * u64::from(bit_cost(prob, true))
            };
            let keep = cost(probs[i]) + u64::from(bit_cost(COEFF_UPDATE_PROBS[i], false));
            let change = cost(p) + u64::from(bit_cost(COEFF_UPDATE_PROBS[i], true)) + 8 * 256;
            if change < keep {
                out[i] = p;
                updated[i] = true;
            }
        }
        (out, updated)
    }
}

impl TokenSink for TokenStats {
    #[inline]
    fn put(&mut self, slot: Option<usize>, _prob: u8, bit: bool) {
        if let Some(i) = slot {
            self.counts[i][usize::from(bit)] += 1;
        }
    }
}

/// Accumulated cost in 1/256 bit.
#[derive(Default)]
pub(crate) struct CostSink(pub u32);

impl TokenSink for CostSink {
    #[inline]
    fn put(&mut self, _slot: Option<usize>, prob: u8, bit: bool) {
        self.0 += bit_cost(prob, bit);
    }
}

#[inline]
fn slot(t: usize, n: usize, ctx: usize) -> usize {
    ((t * NUM_BANDS + BANDS[n]) * NUM_CTX + ctx) * NUM_PROBAS
}

fn put_extra<S: TokenSink>(sink: &mut S, probs: &[u8], value: u32) {
    for (i, &p) in probs.iter().enumerate() {
        sink.put(None, p, (value >> (probs.len() - 1 - i)) & 1 == 1);
    }
}

/// The token tree below node 3 for a magnitude of at least two.
fn put_large<S: TokenSink>(sink: &mut S, probs: &[u8; PROBS_LEN], base: usize, v: u32) {
    let at = |k: usize| (Some(base + k), probs[base + k]);
    let put = |sink: &mut S, k: usize, bit: bool| {
        let (s, p) = at(k);
        sink.put(s, p, bit);
    };
    if v <= 4 {
        put(sink, 3, false);
        put(sink, 4, v != 2);
        if v != 2 {
            put(sink, 5, v == 4);
        }
    } else if v <= 10 {
        put(sink, 3, true);
        put(sink, 6, false);
        put(sink, 7, v > 6);
        if v <= 6 {
            sink.put(None, 159, v == 6);
        } else {
            put_extra(sink, &[165, 145], v - 7);
        }
    } else {
        put(sink, 3, true);
        put(sink, 6, true);
        put(sink, 8, v > 34);
        if v <= 18 {
            put(sink, 9, false);
            put_extra(sink, &CAT3_PROBS, v - 11);
        } else if v <= 34 {
            put(sink, 9, true);
            put_extra(sink, &CAT4_PROBS, v - 19);
        } else if v <= 66 {
            put(sink, 10, false);
            put_extra(sink, &CAT5_PROBS, v - 35);
        } else {
            put(sink, 10, true);
            put_extra(sink, &CAT6_PROBS, v - 67);
        }
    }
}

/// Largest magnitude a token can carry.
pub(crate) const LEVEL_MAX: i32 = 67 + 2047;

/// Walks the tokens of one block: `levels` in zigzag order, coding from
/// position `first` with neighbour context `ctx`. Returns whether the
/// block has a non-zero level (the context bit for its neighbours).
pub(crate) fn put_block<S: TokenSink>(
    sink: &mut S,
    probs: &[u8; PROBS_LEN],
    t: usize,
    ctx: usize,
    first: usize,
    levels: &[i16; 16],
) -> bool {
    debug_assert!(t < NUM_TYPES && ctx < NUM_CTX && first < 16);
    let last = (first..16).rev().find(|&n| levels[n] != 0);
    let Some(last) = last else {
        let s = slot(t, first, ctx);
        sink.put(Some(s), probs[s], false);
        return false;
    };
    let mut ctx = ctx;
    let mut after_zero = false;
    for (n, &level) in levels.iter().enumerate().take(last + 1).skip(first) {
        let s = slot(t, n, ctx);
        if !after_zero {
            sink.put(Some(s), probs[s], true);
        }
        let v = u32::from(level.unsigned_abs());
        if v == 0 {
            sink.put(Some(s + 1), probs[s + 1], false);
            ctx = 0;
            after_zero = true;
            continue;
        }
        sink.put(Some(s + 1), probs[s + 1], true);
        if v == 1 {
            sink.put(Some(s + 2), probs[s + 2], false);
            ctx = 1;
        } else {
            sink.put(Some(s + 2), probs[s + 2], true);
            put_large(sink, probs, s, v);
            ctx = 2;
        }
        sink.put(None, 128, level < 0);
        after_zero = false;
    }
    if last < 15 {
        let s = slot(t, last + 1, ctx);
        sink.put(Some(s), probs[s], false);
    }
    true
}
