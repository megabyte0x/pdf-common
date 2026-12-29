use std::hint::select_unpredictable;

use crate::Error;

// Probability estimates and state transitions from T.800, Table C.2.
const QE: [u32; 47] = [
    0x5601, 0x3401, 0x1801, 0x0ac1, 0x0521, 0x0221, 0x5601, 0x5401, 0x4801, 0x3801, 0x3001, 0x2401,
    0x1c01, 0x1601, 0x5601, 0x5401, 0x5101, 0x4801, 0x3801, 0x3401, 0x3001, 0x2801, 0x2401, 0x2201,
    0x1c01, 0x1801, 0x1601, 0x1401, 0x1201, 0x1101, 0x0ac1, 0x09c1, 0x08a1, 0x0521, 0x0441, 0x02a1,
    0x0221, 0x0141, 0x0111, 0x0085, 0x0049, 0x0025, 0x0015, 0x0009, 0x0005, 0x0001, 0x5601,
];
const MPS: [usize; 47] = [
    1, 2, 3, 4, 5, 38, 7, 8, 9, 10, 11, 12, 13, 29, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26,
    27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 45, 46,
];
const LPS: [usize; 47] = [
    1, 6, 9, 12, 29, 33, 6, 14, 14, 14, 17, 18, 20, 21, 14, 14, 15, 16, 17, 18, 19, 19, 20, 21, 22,
    23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 46,
];

// One context in a single word: the estimate in the top 16 bits, the index
// after a rare symbol, the index after a common one that renormalizes, and
// the predicted symbol in bit 0. Indices fold in the polarity switches.
type State = u64;
const STATE_COUNT: usize = 94;
const ESTIMATE_SHIFT: u32 = 48;
const ESTIMATE_MASK: State = 0xffff << ESTIMATE_SHIFT;
const RARE_SHIFT: u32 = 16;
const COMMON_SHIFT: u32 = 8;

// Padded so that a byte index needs no range check.
const STATE_TABLE: [State; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < STATE_COUNT {
        let s = i / 2;
        let bit = i & 1;
        let common = 2 * MPS[s] + bit;
        let rare = 2 * LPS[s] + (bit ^ matches!(s, 0 | 6 | 14) as usize);
        assert!(common < STATE_COUNT && rare < STATE_COUNT);
        table[i] = (QE[s] as State) << 48
            | (rare as State) << RARE_SHIFT
            | (common as State) << COMMON_SHIFT
            | bit as State;
        i += 1;
    }
    table
};
static STATES: [State; 256] = STATE_TABLE;

const CONTEXT_COUNT: usize = 19;
const CONTEXT_MASK: usize = 31;
const INITIAL_CONTEXTS: [State; CONTEXT_MASK + 1] = {
    let mut contexts = [STATE_TABLE[0]; CONTEXT_MASK + 1];
    contexts[0] = STATE_TABLE[2 * 4];
    contexts[17] = STATE_TABLE[2 * 3];
    contexts[18] = STATE_TABLE[2 * 46];
    contexts
};
const HALF: u64 = 1 << 63;
const MAX_PADDING_BYTES: u8 = 3;

// The interval and the code are aligned to the top 16 bits. The code register
// keeps `remaining` prefetched bits below them.
#[derive(Clone, Copy)]
struct Interval {
    a: u64,
    c: u64,
    remaining: u32,
}

struct Source<'a> {
    data: &'a [u8],
    last: u8,
    padding: u8,
    // Latched instead of returned, so decisions stay infallible. `Mq::pass`
    // reports it before anything uses the samples of that pass.
    failed: bool,
    // A tolerant source supplies ones forever once its data ends.
    tolerant: bool,
}
impl Source<'_> {
    // Return the next bits and their count, at most 32. After a failure
    // this keeps supplying padding until the pass ends.
    fn next(&mut self) -> (u32, u32) {
        // Only prefetch ordinary bytes. Stuffing and virtual padding stay
        // bytewise.
        if self.last != 255
            && let Some((bytes, rest)) = self.data.split_first_chunk::<4>()
            && !bytes.contains(&255)
        {
            self.last = bytes[3];
            self.data = rest;
            return (u32::from_be_bytes(*bytes), 32);
        }
        if let Some((&byte, rest)) = self.data.split_first() {
            let stuffed = self.last == 0xff;
            if !stuffed || byte <= 0x8f {
                self.data = rest;
                self.last = byte;
                return (u32::from(byte), if stuffed { 7 } else { 8 });
            }
            // A marker ends the data for good.
            self.data = &[];
            self.padding = self.padding.saturating_add(1);
            self.failed = !self.tolerant;
        } else {
            // Termination permits the decoder to read into a virtual marker.
            self.failed |= !self.tolerant && self.padding >= MAX_PADDING_BYTES;
            self.padding = self.padding.saturating_add(1);
            self.last = 0xff;
        }
        (0xff, 8)
    }
}

pub(super) struct Mq<'a> {
    source: Source<'a>,
    interval: Interval,
    contexts: [State; CONTEXT_MASK + 1],
}
impl<'a> Mq<'a> {
    pub(super) fn new(data: &'a [u8]) -> Result<Self, Error> {
        if data.is_empty() {
            return Err(Error::Malformed);
        }
        let mut mq = Self::idle(false);
        mq.restart(data)?;
        Ok(mq)
    }

    /// A coder with initial contexts that waits for its first segment.
    /// A `tolerant` one never fails.
    pub(super) fn idle(tolerant: bool) -> Self {
        Self {
            source: Source {
                data: &[],
                last: 0xff,
                padding: 0,
                failed: false,
                tolerant,
            },
            interval: Interval {
                a: HALF,
                c: 0,
                remaining: 0,
            },
            contexts: INITIAL_CONTEXTS,
        }
    }

    /// Start a codeword segment and keep the contexts.
    pub(super) fn restart(&mut self, data: &'a [u8]) -> Result<(), Error> {
        // An empty segment reads as ones.
        let (last, data) = data
            .split_first()
            .map_or((0xff, data), |(&b, rest)| (b, rest));
        self.source = Source {
            data,
            last,
            padding: 0,
            failed: false,
            tolerant: self.source.tolerant,
        };
        self.interval = Interval {
            a: HALF,
            c: u64::from(last) << 48,
            remaining: 0,
        };
        self.pass(|coder| coder.shift(7))
    }

    pub(super) fn reset_contexts(&mut self) {
        self.contexts = INITIAL_CONTEXTS;
    }

    /// Virtual bytes supplied since the segment ran out.
    pub(super) fn padding(&self) -> usize {
        usize::from(self.source.padding)
    }

    // Run one coding pass on a private copy of the interval. Nothing takes
    // the address of that copy, so it stays in registers between refills.
    #[inline]
    pub(super) fn pass<T>(
        &mut self,
        run: impl FnOnce(&mut Coder<'_, 'a>) -> T,
    ) -> Result<T, Error> {
        let mut coder = Coder {
            interval: self.interval,
            source: &mut self.source,
            contexts: &mut self.contexts,
        };
        let result = run(&mut coder);
        self.interval = coder.interval;
        if self.source.failed {
            return Err(Error::Malformed);
        }
        Ok(result)
    }
}

pub(super) struct Coder<'m, 'a> {
    interval: Interval,
    source: &'m mut Source<'a>,
    contexts: &'m mut [State; CONTEXT_MASK + 1],
}
impl Coder<'_, '_> {
    #[expect(
        clippy::inline_always,
        reason = "Keeping MQ interval state in the pass loop improves both JPX benchmarks"
    )]
    #[inline(always)]
    fn shift(&mut self, mut count: u32) {
        debug_assert!(count < 16);
        let Interval { c, remaining, .. } = &mut self.interval;
        while count > *remaining {
            *c <<= *remaining;
            count -= *remaining;
            debug_assert_eq!(*c & ((1 << 48) - 1), 0);
            let (bits, n) = self.source.next();
            *c += u64::from(bits) << (48 - n);
            *remaining = n;
        }
        *remaining -= count;
        *c <<= count;
    }

    /// Take `n` zeros in one step if that is what comes next and none of
    /// them changes the context. Otherwise do nothing.
    #[expect(
        clippy::inline_always,
        reason = "Keeping MQ interval state in the pass loop improves both JPX benchmarks"
    )]
    #[inline(always)]
    pub(super) fn skip_zeros(&mut self, ctx: usize, n: u32) -> bool {
        debug_assert!(n <= 16);
        let state = self.contexts[ctx & CONTEXT_MASK];
        let total = (state >> ESTIMATE_SHIFT) * u64::from(n);
        if state & 1 != 0 || total >= HALF >> ESTIMATE_SHIFT {
            return false;
        }
        let total = total << ESTIMATE_SHIFT;
        let Interval { a, c, .. } = &mut self.interval;
        if *a - HALF < total || *c < total {
            return false;
        }
        *a -= total;
        *c -= total;
        true
    }

    /// The same as [`Self::bit`], faster where the common symbol prevails.
    #[expect(
        clippy::inline_always,
        reason = "Keeping MQ interval state in the pass loop improves both JPX benchmarks"
    )]
    #[inline(always)]
    pub(super) fn skewed_bit(&mut self, ctx: usize) -> bool {
        let state = self.contexts[ctx & CONTEXT_MASK];
        let q = state & ESTIMATE_MASK;
        let rest = self.interval.a - q;
        if rest >= HALF && self.interval.c >= q {
            self.interval.a = rest;
            self.interval.c -= q;
            return state & 1 != 0;
        }
        self.bit(ctx)
    }

    #[expect(
        clippy::inline_always,
        reason = "Keeping MQ interval state in the pass loop improves both JPX benchmarks"
    )]
    #[inline(always)]
    pub(super) fn bit(&mut self, ctx: usize) -> bool {
        debug_assert!(ctx < CONTEXT_COUNT);
        let slot = &mut self.contexts[ctx & CONTEXT_MASK];
        let state = *slot;
        let q = state & ESTIMATE_MASK;
        // Load both successors before the decision resolves. Selecting one
        // is faster than waiting to load it when a context repeats.
        let rare = STATES[usize::from((state >> RARE_SHIFT) as u8)];
        let common = STATES[usize::from((state >> COMMON_SHIFT) as u8)];
        let rest = self.interval.a - q;
        let lower = self.interval.c < q;
        // `select_unpredictable` keeps these as conditional moves. On x86 the
        // compiler otherwise turns load-fed selects into branches, which
        // mispredict on every rare symbol.
        let a = select_unpredictable(lower, q, rest);
        self.interval.c -= select_unpredictable(lower, 0, q);
        let lps = lower ^ (rest < q);
        // An interval of at least one half implies the common symbol.
        let common = select_unpredictable(a >= HALF, state, common);
        *slot = select_unpredictable(lps, rare, common);
        // The selected interval is nonzero. Normalize in one shift unless
        // the code crosses a refill boundary.
        let shift = a.leading_zeros();
        self.interval.a = a << shift;
        self.shift(shift);
        (state & 1 != 0) ^ lps
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Compare each decision with a 32-bit code register normalized one
    // bit at a time. Read exactly one byte on demand, including at startup.
    fn compare(data: &[u8]) -> Result<(), Error> {
        let mut mq = Mq::new(data)?;
        let mut bytes = data.iter().copied();
        let mut last = bytes.next().ok_or(Error::Malformed)?;
        let mut c = u32::from(last) << 16;
        let mut a = 0x100_u32;
        let mut left = 0;
        let mut padding = 0;
        let mut states = [(0, false); 19];
        states[0].0 = 4;
        states[17].0 = 3;
        states[18].0 = 46;
        let mut previous = None;
        for i in 0..4096 {
            while a < 0x8000 {
                if left == 0 {
                    match bytes.next() {
                        Some(b) if last != 255 || b <= 0x8f => {
                            left = if last == 255 { 7 } else { 8 };
                            last = b;
                        }
                        None if padding < 3 => {
                            padding += 1;
                            last = 255;
                            left = 8;
                        }
                        _ => {
                            assert_eq!(previous, Some(Err(Error::Malformed)));
                            return Ok(());
                        }
                    }
                    c += u32::from(last) << (16 - left);
                }
                a <<= 1;
                c <<= 1;
                left -= 1;
            }
            previous.transpose()?;
            assert_eq!(mq.interval.a >> 48, u64::from(a));
            assert_eq!(mq.interval.c >> 48, u64::from(c >> 16));
            let ctx = i % states.len();
            let (state, mps) = states[ctx];
            let q = QE[state];
            a -= q;
            let lower = c >> 16 < q;
            if !lower {
                c -= q << 16;
            }
            let rare = lower ^ (a < q);
            if lower {
                a = q;
            }
            if a < 0x8000 {
                states[ctx] = if rare {
                    (LPS[state], mps ^ matches!(state, 0 | 6 | 14))
                } else {
                    (MPS[state], mps)
                };
            }
            let decision = mq.pass(|coder| coder.bit(ctx));
            if let Ok(bit) = decision {
                assert_eq!(bit, mps ^ rare);
            }
            previous = Some(decision);
        }
        Err(Error::Limit)
    }

    #[test]
    fn wide_refills_match_bytewise_decisions_through_termination() -> Result<(), Error> {
        assert!(matches!(Mq::new(&[]), Err(Error::Malformed)));
        let mut data = [
            0x31, 0x98, 0x05, 0x78, 0x34, 0x90, 0x22, 0x54, 0x24, 0x59, 0x37, 0x21, 0x72, 0x47,
        ];
        for len in 1..=data.len() {
            compare(&data[..len])?;
        }
        for offset in 0..data.len() - 1 {
            let original = data;
            data[offset] = 255;
            compare(&data[..=offset])?;
            for next in [0, 0x7f, 0x80, 0x8f, 0x90, 0xff] {
                data[offset + 1] = next;
                if offset == 0 && next > 0x8f {
                    assert!(matches!(Mq::new(&data), Err(Error::Malformed)));
                } else {
                    compare(&data)?;
                }
            }
            data = original;
        }
        Ok(())
    }

    #[test]
    fn failure_is_latched_until_the_pass_ends() -> Result<(), Error> {
        // A marker after 0xff, then exhausted virtual padding.
        for data in [&[0x12, 0xff, 0x90][..], &[0x12]] {
            let mut mq = Mq::new(data)?;
            // The rest of the pass still terminates on padding.
            let result = mq.pass(|coder| (0..10_000).filter(|_| coder.bit(0)).count());
            assert_eq!(result, Err(Error::Malformed));
            assert_eq!(mq.pass(|_| ()), Err(Error::Malformed));
        }
        Ok(())
    }

    #[test]
    fn shortcuts_match_single_decisions() -> Result<(), Error> {
        // Mostly zeros, so that long runs come up in every state.
        let data: Vec<u8> = (0..4000_u32)
            .map(|i| if i % 9 == 0 { 0x51 } else { 0 })
            .collect();
        let mut plain = Mq::idle(true);
        plain.restart(&data)?;
        let mut quick = Mq::idle(true);
        quick.restart(&data)?;
        let mut skipped = 0;
        for i in 0..20_000 {
            let n = 1 + i % 16;
            if quick.pass(|coder| coder.skip_zeros(17, n))? {
                skipped += n;
                assert!(!plain.pass(|coder| (0..n).any(|_| coder.bit(17)))?);
            } else {
                let expected = plain.pass(|coder| coder.bit(17))?;
                assert_eq!(quick.pass(|coder| coder.skewed_bit(17))?, expected);
            }
        }
        assert!(skipped > 1000, "{skipped}");
        Ok(())
    }

    #[test]
    fn a_tolerant_coder_reads_ones_after_a_marker() -> Result<(), Error> {
        let mut marker = Mq::idle(true);
        marker.restart(&[0x12, 0xff, 0x90, 0x12, 0x34])?;
        let mut end = Mq::idle(true);
        end.restart(&[0x12])?;
        for i in 0..2000 {
            let ctx = i % CONTEXT_COUNT;
            assert_eq!(marker.pass(|c| c.bit(ctx))?, end.pass(|c| c.bit(ctx))?);
        }
        assert!(end.padding() > 3);
        Ok(())
    }
}
