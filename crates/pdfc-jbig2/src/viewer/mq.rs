//! Tolerant MQ arithmetic decoder (T.88 Annex E) and the integer decoding
//! procedures of Annex A.

// Per-pixel code: the MQ step must keep its registers in the caller's loop.
#![allow(clippy::inline_always)]

use crate::arithmetic::transitions;
use std::hint::select_unpredictable;

/// Position of the 16-bit interval and code registers in their words.
const REGISTER_SHIFT: u32 = 48;
const INTERVAL_MIN: u64 = 0x8000 << REGISTER_SHIFT;
const ESTIMATE_MASK: u64 = 0xffff << REGISTER_SHIFT;
/// Refill while a whole byte still fits below the 16-bit comparison register.
const BUFFERED_BITS_MAX: u32 = 48;
const STATE_SLOTS: usize = 256;

/// Estimates of the states that expect `color`, in the register position. The
/// other states hold a value that no interval can give up, so one comparison
/// finds the common pixel.
const fn estimates(color: usize) -> [u64; STATE_SLOTS] {
    let mut table = [INTERVAL_MIN; STATE_SLOTS];
    let mut slot = color;
    while slot < STATE_SLOTS {
        table[slot] = transitions(slot as u8) & ESTIMATE_MASK;
        slot += 2;
    }
    table
}

/// Lookup tables by context state. They share one static, so that the row
/// loops need one register for their address.
struct Tables {
    white: [u64; STATE_SLOTS],
    black: [u64; STATE_SLOTS],
    transitions: [u64; STATE_SLOTS],
}

static TABLES: Tables = Tables {
    white: estimates(0),
    black: estimates(1),
    transitions: {
        let mut table = [0; STATE_SLOTS];
        let mut slot = 0;
        while slot < STATE_SLOTS {
            table[slot] = transitions(slot as u8);
            slot += 1;
        }
        table
    },
};

/// Transitions of a context: its estimate in the register position, and in the
/// low bytes the next context after an MPS and an LPS and the context itself.
#[inline(always)]
pub(super) fn entry(state: u8) -> u64 {
    TABLES.transitions[usize::from(state)]
}

/// Decoder over any bytes. Past a marker or the end of the data it reads one
/// bits, as T.88 requires, and [`Decoder::is_past_end`] reports it.
///
/// `interval` and `code` hold their 16-bit registers in the top bits, with
/// `code` complemented as in Annex G. Below its register `code` has
/// `buffered` bits that the reference procedure would fetch later.
#[derive(Clone, Copy)]
pub(super) struct Decoder<'a> {
    data: &'a [u8],
    /// Index of the last byte added to `code`.
    position: usize,
    /// Bytes synthesized after the end.
    padding: u32,
    interval: u64,
    code: u64,
    /// An interval must stay above this for its symbol to be the more
    /// probable one and to need no renormalization.
    floor: u64,
    buffered: u32,
}

impl<'a> Decoder<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        let first = data.first().copied().unwrap_or(0xff);
        let mut decoder = Self {
            data,
            position: 0,
            padding: 0,
            interval: INTERVAL_MIN,
            code: u64::from(!first) << REGISTER_SHIFT,
            floor: 0,
            buffered: 0,
        }
        .fetch();
        decoder.code <<= 7;
        decoder.buffered -= 7;
        decoder.floor = decoder.code.max(INTERVAL_MIN - 1);
        decoder
    }

    /// Whether decisions already depend on bits after the end of the data.
    #[inline]
    pub(super) fn is_past_end(&self) -> bool {
        self.padding * 8 > self.buffered
    }

    /// Decodes one decision and updates the context.
    #[inline(always)]
    pub(super) fn bit(&mut self, state: &mut u8) -> u32 {
        let slot = usize::from(*state);
        let remaining = self.interval - TABLES.white[slot];
        if remaining > self.floor {
            self.interval = remaining;
            return 0;
        }
        let remaining = self.interval - TABLES.black[slot];
        if remaining > self.floor {
            self.interval = remaining;
            return 1;
        }
        self.bit_uncommon(state)
    }

    #[inline(always)]
    fn bit_uncommon(&mut self, state: &mut u8) -> u32 {
        let entry = entry(*state);
        let estimate = entry & ESTIMATE_MASK;
        let remaining = self.interval - estimate;
        let upper = self.code >= remaining;
        let rare = upper ^ (remaining < estimate);
        let interval = select_unpredictable(upper, estimate, remaining);
        self.code = select_unpredictable(upper, self.code.wrapping_sub(remaining), self.code);
        // The more probable symbol without renormalization is not left here,
        // so the interval always doubles. The low bit only tells the compiler
        // that the interval is not zero.
        let shift = (interval | 1).leading_zeros();
        debug_assert!((1..16).contains(&shift));
        self.interval = interval << shift;
        let bit = (*state & 1) ^ u8::from(rare);
        *state = (entry >> select_unpredictable(rare, 8, 0)) as u8;
        if shift > self.buffered {
            *self = self.refill(shift);
        } else {
            self.code <<= shift;
            self.buffered -= shift;
        }
        self.floor = self.code.max(INTERVAL_MIN - 1);
        u32::from(bit)
    }

    /// Bytes of data used so far.
    pub(super) fn position(&self) -> usize {
        self.position
    }

    /// Decodes one decision without a branch on its outcome, given the
    /// [`entry`] of its context. Returns the bit and the next context.
    #[inline(always)]
    pub(super) fn decide(&mut self, entry: u64) -> (u32, u8) {
        let estimate = entry & ESTIMATE_MASK;
        let remaining = self.interval - estimate;
        let upper = self.code >= remaining;
        let rare = upper ^ (remaining < estimate);
        let interval = select_unpredictable(upper, estimate, remaining);
        self.code = select_unpredictable(upper, self.code.wrapping_sub(remaining), self.code);
        let shift = (interval | 1).leading_zeros();
        self.interval = interval << shift;
        // Without renormalization the context stays as it is.
        let kept = select_unpredictable(shift == 0, 16, 0);
        let next = (entry >> select_unpredictable(rare, 8, kept)) as u8;
        if shift > self.buffered {
            *self = self.refill(shift);
        } else {
            self.code <<= shift;
            self.buffered -= shift;
        }
        ((entry >> 16) as u32 & 1 ^ u32::from(rare), next)
    }

    /// Ends a row of [`Decoder::decide`], which leaves the floor behind.
    pub(super) fn settle(&mut self) {
        self.floor = self.code.max(INTERVAL_MIN - 1);
    }

    /// Decodes `count` white pixels of one context at once, if none of them
    /// changes the context.
    #[inline(always)]
    pub(super) fn white_run(&mut self, state: u8, count: u64) -> bool {
        debug_assert!((1..=64).contains(&count));
        let entry = entry(state);
        let cost = (entry >> REGISTER_SHIFT) * count;
        // Corrupt carries can leave the code above the interval, and then
        // nothing fits.
        let room = self.interval.saturating_sub(self.floor).saturating_sub(1) >> REGISTER_SHIFT;
        let fits = state & 1 == 0 && cost <= room;
        if fits {
            self.interval -= cost << REGISTER_SHIFT;
        }
        fits
    }

    /// Shifts out more bits than the buffer holds.
    #[inline(never)]
    fn refill(mut self, mut shift: u32) -> Self {
        debug_assert!(shift < 16);
        while shift > self.buffered {
            self.code <<= self.buffered;
            shift -= self.buffered;
            self.buffered = 0;
            self = self.fetch();
        }
        self.code <<= shift;
        self.buffered -= shift;
        self
    }

    /// Adds whole bytes to an empty buffer. Each byte is complemented, and a
    /// byte following 0xff overlaps it by one bit to absorb an encoder carry.
    fn fetch(mut self) -> Self {
        debug_assert_eq!(self.buffered, 0);
        while self.buffered <= BUFFERED_BITS_MAX - 8 {
            let next = self.data.get(self.position + 1).copied();
            let stuffed = self.data.get(self.position) == Some(&0xff);
            let free = BUFFERED_BITS_MAX - self.buffered;
            let Some(byte) = next.filter(|&byte| !stuffed || byte <= 0x8f) else {
                // One bits are zero in the complemented register.
                self.padding = self.padding.saturating_add(1);
                self.buffered += 8;
                continue;
            };
            let byte = u64::from(byte);
            if stuffed {
                if byte > 0x7f && self.buffered > 0 {
                    // A carry changes bits already decoded against. Apply it
                    // only when the reference procedure does, with no bits
                    // left.
                    break;
                }
                let bits = 127_u64.wrapping_sub(byte) << (free - 7);
                self.code = self.code.wrapping_add(bits);
                self.buffered += 7;
            } else {
                self.code = self.code.wrapping_add((255 - byte) << (free - 8));
                self.buffered += 8;
            }
            self.position += 1;
        }
        debug_assert!((7..=BUFFERED_BITS_MAX).contains(&self.buffered));
        self
    }
}

/// Contexts of one integer decoding procedure.
pub(super) struct Integer([u8; 512]);

impl Integer {
    pub(super) fn new() -> Self {
        Self([0; 512])
    }

    /// Decodes a value, or none for the out-of-band value.
    pub(super) fn read(&mut self, d: &mut Decoder<'_>) -> Option<i64> {
        // Annex A keeps a leading one until the history fills eight bits.
        let mut history = 1_usize;
        let mut next = || {
            let bit = d.bit(&mut self.0[history % 512]);
            history = (history & 256) | ((history << 1 | bit as usize) & 511);
            bit
        };
        let negative = next() != 0;
        let mut class = 0;
        while class < 5 && next() != 0 {
            class += 1;
        }
        let (count, base) = [(2, 0), (4, 4), (6, 20), (8, 84), (12, 340), (32, 4436)][class];
        let mut value = 0;
        for _ in 0..count {
            value = value * 2 + i64::from(next());
        }
        value += base;
        match (negative, value) {
            (true, 0) => None,
            (true, _) => Some(-value),
            _ => Some(value),
        }
    }
}

/// Decodes a symbol number of `length` bits with 2^`length` contexts.
pub(super) fn symbol_id(d: &mut Decoder<'_>, contexts: &mut [u8], length: u32) -> usize {
    debug_assert_eq!(contexts.len(), 1 << length);
    let mut code = 1;
    for _ in 0..length {
        code = code * 2 + d.bit(&mut contexts[code]) as usize;
    }
    code - (1 << length)
}
