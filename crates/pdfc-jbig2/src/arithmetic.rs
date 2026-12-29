// Per-pixel code: the MQ step must keep its registers in the caller's loop.
#![allow(clippy::inline_always)]

use super::Error;
use std::hint::select_unpredictable;

const STATE_COUNT: usize = 47;
/// One slot for every byte, so that a context indexes the table directly.
const STATE_SLOTS: usize = 256;
/// Refill while a whole byte still fits below the 16-bit comparison register.
const BUFFERED_BITS_MAX: u32 = 48;
/// Position of the 16-bit interval and code registers in their words.
const REGISTER_SHIFT: u32 = 48;
const INTERVAL_MIN: u64 = 0x8000 << REGISTER_SHIFT;
const ESTIMATE_MASK: u64 = 0xffff << REGISTER_SHIFT;

// T.88 Annex E probability estimates and transitions for MPS and LPS.
const STATES: [(u32, u8, u8); STATE_COUNT] = [
    (0x5601, 1, 1),
    (0x3401, 2, 6),
    (0x1801, 3, 9),
    (0xac1, 4, 12),
    (0x521, 5, 29),
    (0x221, 38, 33),
    (0x5601, 7, 6),
    (0x5401, 8, 14),
    (0x4801, 9, 14),
    (0x3801, 10, 14),
    (0x3001, 11, 17),
    (0x2401, 12, 18),
    (0x1c01, 13, 20),
    (0x1601, 29, 21),
    (0x5601, 15, 14),
    (0x5401, 16, 14),
    (0x5101, 17, 15),
    (0x4801, 18, 16),
    (0x3801, 19, 17),
    (0x3401, 20, 18),
    (0x3001, 21, 19),
    (0x2801, 22, 19),
    (0x2401, 23, 20),
    (0x2201, 24, 21),
    (0x1c01, 25, 22),
    (0x1801, 26, 23),
    (0x1601, 27, 24),
    (0x1401, 28, 25),
    (0x1201, 29, 26),
    (0x1101, 30, 27),
    (0xac1, 31, 28),
    (0x9c1, 32, 29),
    (0x8a1, 33, 30),
    (0x521, 34, 31),
    (0x441, 35, 32),
    (0x2a1, 36, 33),
    (0x221, 37, 34),
    (0x141, 38, 35),
    (0x111, 39, 36),
    (0x85, 40, 37),
    (0x49, 41, 38),
    (0x25, 42, 39),
    (0x15, 43, 40),
    (9, 44, 41),
    (5, 45, 42),
    (1, 45, 43),
    (0x5601, 46, 46),
];

// Contexts pack the state index above the MPS bit. Each entry holds the
// estimate in bits 48..64, its own packed state in 16..24, the state after an
// LPS in 8..16 and after an MPS in 0..8. Slots past the last packed state are
// unreachable and repeat state 0.
const TRANSITIONS: [u64; STATE_SLOTS] = {
    let mut table = [0; STATE_SLOTS];
    let mut slot = 0;
    while slot < STATE_SLOTS {
        let index = if slot < 2 * STATE_COUNT { slot / 2 } else { 0 };
        let mps = (slot & 1) as u64;
        let (estimate, after_mps, after_lps) = STATES[index];
        let switched = mps ^ matches!(index, 0 | 6 | 14) as u64;
        let rare = ((after_lps as u64) << 1) | switched;
        let common = ((after_mps as u64) << 1) | mps;
        table[slot] =
            ((estimate as u64) << REGISTER_SHIFT) | ((slot as u64) << 16) | (rare << 8) | common;
        slot += 1;
    }
    table
};

/// Looks up the transitions of a packed context state.
#[inline(always)]
pub(super) const fn transitions(state: u8) -> u64 {
    TRANSITIONS[state as usize]
}

/// MQ decoder using the inverted code register of T.88 Annex G.
///
/// `interval` and `code` hold their 16-bit registers in the top bits. Below
/// them `code` has `buffered` bits that the reference procedure would fetch
/// later.
#[derive(Clone)]
pub(super) struct Decoder<'a> {
    data: &'a [u8],
    /// Index of the last byte added to `code`.
    position: usize,
    /// Bytes synthesized after the terminating marker.
    padding: u32,
    interval: u64,
    code: u64,
    buffered: u32,
}

#[derive(Clone, Copy)]
struct Fetched {
    position: usize,
    padding: u32,
    code: u64,
    buffered: u32,
}

impl<'a> Decoder<'a> {
    pub(super) fn new(data: &'a [u8]) -> Result<Self, Error> {
        if !data.ends_with(&[255, 172])
            || data[..data.len() - 1]
                .windows(2)
                .any(|w| w[0] == 255 && w[1] > 143)
        {
            return Err(Error::Malformed);
        }
        let first = Fetched {
            position: 0,
            padding: 0,
            code: u64::from(!data[0]) << REGISTER_SHIFT,
            buffered: 0,
        };
        let next = fetch(data, first);
        Ok(Self {
            data,
            position: next.position,
            padding: next.padding,
            interval: INTERVAL_MIN,
            code: next.code << 7,
            buffered: next.buffered - 7,
        })
    }

    #[inline(always)]
    pub(super) fn bit(&mut self, state: &mut u8) -> u8 {
        let (bit, next) = self.decide(transitions(*state));
        *state = next;
        bit
    }

    /// Decodes `count` MPS at once when none of them would renormalize.
    #[inline(always)]
    pub(super) fn run(&mut self, entry: u64, count: u64) -> bool {
        debug_assert!((1..=64).contains(&count));
        let cost = (entry >> REGISTER_SHIFT) * count;
        let floor = ((self.code >> REGISTER_SHIFT) + 1).max(INTERVAL_MIN >> REGISTER_SHIFT);
        let fits = self.interval >> REGISTER_SHIFT >= floor + cost;
        if fits {
            self.interval -= cost << REGISTER_SHIFT;
        }
        fits
    }

    /// Decodes one decision without data-dependent branches, returning the
    /// bit and the next packed state.
    #[inline(always)]
    pub(super) fn decide(&mut self, entry: u64) -> (u8, u8) {
        let estimate = entry & ESTIMATE_MASK;
        let remaining = self.interval - estimate;
        let upper = self.code >= remaining;
        let rare = upper ^ (remaining < estimate);
        let interval = select_unpredictable(upper, estimate, remaining);
        self.code = select_unpredictable(upper, self.code.wrapping_sub(remaining), self.code);
        let shift = interval.leading_zeros();
        self.interval = interval << shift;
        let kept = select_unpredictable(shift == 0, 16, 0);
        let next = entry >> select_unpredictable(rare, 8, kept);
        if shift > self.buffered {
            self.refill(shift);
        } else {
            self.code <<= shift;
            self.buffered -= shift;
        }
        ((entry >> 16) as u8 & 1 ^ u8::from(rare), next as u8)
    }

    /// Shifts out more bits than the buffer holds.
    #[inline(always)]
    fn refill(&mut self, mut shift: u32) {
        debug_assert!(shift < 16);
        let mut next = Fetched {
            position: self.position,
            padding: self.padding,
            code: self.code,
            buffered: self.buffered,
        };
        while shift > next.buffered {
            next.code <<= next.buffered;
            shift -= next.buffered;
            next.buffered = 0;
            next = fetch(self.data, next);
        }
        self.position = next.position;
        self.padding = next.padding;
        self.code = next.code << shift;
        self.buffered = next.buffered - shift;
    }

    pub(super) fn finish(mut self) -> Result<(), Error> {
        // Return bytes that the reference procedure would not have fetched.
        loop {
            let bits = if self.padding > 0 || self.position == 0 {
                8
            } else {
                8 - u32::from(self.data[self.position - 1] == 255)
            };
            if self.buffered < bits {
                break;
            }
            self.buffered -= bits;
            if self.padding > 0 {
                self.padding -= 1;
            } else {
                debug_assert!(self.position > 0);
                self.position -= 1;
            }
        }
        if self.data.len() - self.position > 3 || self.padding > 2 {
            return Err(Error::Malformed);
        }
        Ok(())
    }
}

/// Adds whole bytes to an empty buffer. Each byte is complemented, and a byte
/// following 0xff overlaps it by one bit to absorb an encoder carry.
#[cold]
#[inline(never)]
fn fetch(data: &[u8], mut next: Fetched) -> Fetched {
    debug_assert!(next.buffered == 0 && next.position + 1 < data.len());
    while next.buffered <= BUFFERED_BITS_MAX - 8 {
        let byte = u64::from(data[next.position + 1]);
        let free = 48 - next.buffered;
        if data[next.position] == 255 {
            if byte > 143 {
                next.padding = next.padding.saturating_add(1);
                next.buffered += 8;
                continue;
            }
            if byte > 127 && next.buffered > 0 {
                // A carry changes bits already decoded against. Apply it only
                // when the reference procedure does, with no bits left.
                break;
            }
            next.code = next
                .code
                .wrapping_add(127_u64.wrapping_sub(byte) << (free - 7));
            next.buffered += 7;
        } else {
            next.code = next.code.wrapping_add((255 - byte) << (free - 8));
            next.buffered += 8;
        }
        next.position += 1;
    }
    debug_assert!((7..=BUFFERED_BITS_MAX).contains(&next.buffered));
    next
}

// Annex A keeps a leading one until the history fills eight bits.
pub(super) struct Integer([u8; 512]);
impl Integer {
    pub(super) fn new() -> Self {
        Self([0; 512])
    }
    pub(super) fn read(&mut self, d: &mut Decoder<'_>) -> Result<Option<i32>, Error> {
        let mut history = 1;
        let mut next = || {
            let bit = d.bit(&mut self.0[history]) as usize;
            history = (history & 256) | ((history << 1 | bit) & 511);
            bit
        };
        let sign = next();
        let mut class = 0;
        while class < 5 && next() != 0 {
            class += 1;
        }
        let (count, base) = [(2, 0), (4, 4), (6, 20), (8, 84), (12, 340), (32, 4436)][class];
        let mut value = 0u64;
        for _ in 0..count {
            value = value * 2 + next() as u64;
        }
        let n = i32::try_from(value + base).map_err(|_| Error::Limit)?;
        Ok(match (sign, n) {
            (1, 0) => None,
            (1, n) => Some(-n),
            _ => Some(n),
        })
    }
    pub(super) fn required(&mut self, d: &mut Decoder<'_>) -> Result<i32, Error> {
        self.read(d)?.ok_or(Error::Malformed)
    }
}
