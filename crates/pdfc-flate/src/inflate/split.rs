//! Decoding one DEFLATE stream on several threads.
//!
//! The compressed data are cut into chunks of equal size. A thread looks for
//! the first block that starts in its chunk, which takes trying every bit,
//! and decodes from there to the first such block of the next chunk. Two
//! things are guesses until the chunk before is done:
//!
//! * That a block starts there at all. Whoever puts the chunks in order
//!   checks that each starts at the very bit where the one before ended.
//! * The 32 KiB before it, which back-references copy from. Until they are
//!   known, output is made of 16-bit units: a byte, or [`MARKER`] plus the
//!   index of an unknown byte. As soon as 32 KiB in a row came out without
//!   an unknown byte, or the chunk before is done, the rest is decoded as
//!   usual, which takes half the time.
//!
//! Where a guess was wrong, or anything else is out of the ordinary, damage
//! included, one thread goes on from the last chunk that was right. The end
//! of the stream is always decoded like that. So the output, and the error if
//! there is one, are those of decoding on one thread.

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use super::bits::BitReader;
use super::output::{Output, PART_BUFFER_BYTES, Parts};
use super::table::{DistTable, LitLenTable};
use super::{BLOCK_HEADER_BITS, block, decode_block, decode_blocks, fixed_tables};
use crate::tables::{CODELEN_CODE_LENGTH_MAX, WINDOW_SIZE_BYTES};
use crate::{Buffers, InflateError};

/// Compressed bytes in a chunk. Smaller ones cost more in looking for blocks,
/// larger ones fall out of the cache.
const CHUNK_BYTES: usize = 512 << 10;
const CHUNK_BITS: usize = CHUNK_BYTES * 8;
/// Streams of fewer chunks are decoded on one thread.
const CHUNKS_MIN: usize = 4;
/// Output of a chunk at most, in bytes. Data that compress better than this
/// decode fast enough on one thread.
pub(super) const CHUNK_OUTPUT_BYTES_MAX: usize = 16 << 20;
/// Chunks per thread that may wait to be handed over.
const CHUNKS_AHEAD: usize = 2;
/// Threads at most.
const THREADS_MAX: usize = 16;
/// A block decoded from a wrong start fails sooner than this.
const BLOCKS_SURE: usize = 2;

/// Units from here on stand for a byte of the window before the chunk.
const MARKER: u16 = 256;
const _: () = assert!(MARKER as usize + WINDOW_SIZE_BYTES <= 1 << 16);

/// Decoded bytes in a buffer: see [`Buffers::full`].
type Filled = (Vec<u8>, Range<usize>);

/// What a chunk decoded to.
struct Decoded {
    /// The bits where it starts and ends.
    bits: Range<usize>,
    /// The unknown window, what refers to it, and room not used.
    units: Vec<u16>,
    /// Units used.
    pos: usize,
    /// What follows.
    plain: Vec<Filled>,
    /// The last 32 KiB of `plain`, unless there is none.
    window: Option<Vec<u8>>,
    /// Output bytes.
    len: usize,
}

enum Slot {
    /// Not decoded yet, or being decoded.
    Open,
    Decoded(Box<Decoded>),
    /// Nothing that could be the start of a block, or damaged.
    Failed,
    /// In its place in the stream, after this window.
    Placed(Box<Decoded>, Arc<Vec<u8>>),
    /// The one before went on past it.
    Skipped,
    Ready(Vec<Filled>),
}

/// How far the chunks are known to follow each other.
struct Chain {
    /// The chunk that comes next, and the bit where it must start.
    index: usize,
    bit: usize,
    window: Arc<Vec<u8>>,
    /// Output bytes so far.
    len: usize,
    /// No chunk follows: one thread goes on from here.
    ended: bool,
}

struct State {
    slots: Vec<Slot>,
    /// Chunks somebody took to decode, and those handed over.
    taken: usize,
    handed: usize,
    /// Chunks waiting for their unknown bytes to be filled in.
    placed: VecDeque<usize>,
    chain: Chain,
    /// Nobody waits for the output any more.
    closed: bool,
    // To use again.
    buffers: Vec<Vec<u8>>,
    units: Vec<Vec<u16>>,
}

struct Shared<'a> {
    input: &'a [u8],
    limit: usize,
    ahead: usize,
    state: Mutex<State>,
    changed: Condvar,
}

/// Lets everybody go home, also when one of them panics.
struct Closer<'s, 'a>(&'s Shared<'a>, bool);

impl Drop for Closer<'_, '_> {
    fn drop(&mut self) {
        if self.1 || std::thread::panicking() {
            self.0.lock().closed = true;
            self.0.changed.notify_all();
        }
    }
}

/// Collects the parts of a chunk.
struct Collector<'s, 'a> {
    shared: &'s Shared<'a>,
    filled: Vec<Filled>,
}

impl Buffers for Collector<'_, '_> {
    fn fresh(&mut self) -> Vec<u8> {
        self.shared.lock().buffers.pop().unwrap_or_default()
    }
    fn full(&mut self, buffer: Vec<u8>, new: Range<usize>) {
        self.filled.push((buffer, new));
    }
}

/// Decodes the raw DEFLATE stream at the start of `input` on up to `threads`
/// threads besides this one, which hands over the output. As
/// [`super::decode_parts`] without a checksum.
pub(crate) fn decode_split(
    input: &[u8],
    limit: usize,
    threads: usize,
    buffers: &mut dyn Buffers,
) -> Result<usize, InflateError> {
    // The end of the input belongs to no chunk, so chunks are never short of
    // input.
    let count = (input.len() / CHUNK_BYTES).saturating_sub(1);
    let threads = threads.min(THREADS_MAX).min(count);
    let mut chain = Chain {
        index: 0,
        bit: 0,
        window: Arc::default(),
        len: 0,
        ended: false,
    };
    if threads > 1 && count >= CHUNKS_MIN {
        let shared = Shared {
            input,
            limit,
            ahead: threads * CHUNKS_AHEAD,
            state: Mutex::new(State {
                slots: (0..count).map(|_| Slot::Open).collect(),
                taken: 0,
                handed: 0,
                placed: VecDeque::new(),
                chain,
                closed: false,
                buffers: Vec::new(),
                units: Vec::new(),
            }),
            changed: Condvar::new(),
        };
        std::thread::scope(|s| {
            let _closer = Closer(&shared, true);
            let mut started = false;
            for _ in 0..threads {
                let thread = std::thread::Builder::new().name("inflate".into());
                started |= thread.spawn_scoped(s, || shared.serve()).is_ok();
            }
            if started {
                shared.hand_over(buffers);
            }
        });
        let state = shared.state.into_inner();
        chain = state.unwrap_or_else(PoisonError::into_inner).chain;
    }
    assert!(chain.len <= limit && chain.bit <= input.len() * 8);
    let mut out = Output::after(&chain.window, limit - chain.len, Parts::Given(buffers));
    let status = decode_blocks(input, chain.bit, &mut out);
    out.finish_parts();
    status
}

impl Shared<'_> {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'s>(&self, state: MutexGuard<'s, State>) -> MutexGuard<'s, State> {
        let state = self.changed.wait(state);
        state.unwrap_or_else(PoisonError::into_inner)
    }

    /// Hands over the chunks in order, as far as they follow each other.
    fn hand_over(&self, buffers: &mut dyn Buffers) {
        let mut state = self.lock();
        while !state.closed {
            let at = state.handed;
            if state.chain.ended && at == state.chain.index {
                return;
            }
            match std::mem::replace(&mut state.slots[at], Slot::Open) {
                Slot::Ready(filled) => {
                    drop(state);
                    let mut fresh = Vec::with_capacity(filled.len());
                    for (buffer, new) in filled {
                        buffers.full(buffer, new);
                        fresh.push(buffers.fresh());
                    }
                    state = self.lock();
                    state.buffers.append(&mut fresh);
                }
                Slot::Skipped => {}
                other => {
                    state.slots[at] = other;
                    state = self.wait(state);
                    continue;
                }
            }
            state.handed += 1;
            self.changed.notify_all();
        }
    }

    /// Decodes chunks and fills in what was unknown, until nothing is left.
    fn serve(&self) {
        let _closer = Closer(self, false);
        let mut search = Search::new(self.input);
        let mut state = self.lock();
        while !state.closed {
            if let Some(at) = state.placed.pop_front() {
                let slot = std::mem::replace(&mut state.slots[at], Slot::Open);
                let Slot::Placed(mut chunk, window) = slot else {
                    continue;
                };
                drop(state);
                let units = std::mem::take(&mut chunk.units);
                let filled = self.fill_in(&units[..chunk.pos], &window, chunk.plain);
                state = self.lock();
                state.units.push(units);
                state.slots[at] = Slot::Ready(filled);
                self.changed.notify_all();
                continue;
            }
            if state.chain.ended {
                return;
            }
            let at = state.taken.max(state.chain.index);
            if at < state.slots.len() && at < state.handed + self.ahead {
                state.taken = at + 1;
                let units = state.units.pop().unwrap_or_default();
                drop(state);
                let slot = search
                    .chunk(self, at, units)
                    .map_or(Slot::Failed, |chunk| Slot::Decoded(Box::new(chunk)));
                state = self.lock();
                // It may be too late: then it is known to be skipped.
                if at >= state.chain.index {
                    state.slots[at] = slot;
                    self.link(&mut state);
                }
                self.changed.notify_all();
                continue;
            }
            state = self.wait(state);
        }
    }

    /// Where the chunk `at` starts and the window before it, if the one
    /// before is done.
    fn chunk_before(&self, at: usize) -> Option<(usize, Arc<Vec<u8>>)> {
        let state = self.lock();
        let chain = &state.chain;
        (chain.index == at && !chain.ended && chain.window.len() == WINDOW_SIZE_BYTES)
            .then(|| (chain.bit, Arc::clone(&chain.window)))
    }

    /// Puts the chunks that are decoded in their place.
    fn link(&self, state: &mut State) {
        let State {
            chain,
            slots,
            placed,
            ..
        } = state;
        while !chain.ended {
            let slot = &mut slots[chain.index];
            let chunk = match std::mem::replace(slot, Slot::Open) {
                Slot::Open => return,
                Slot::Decoded(chunk) => chunk,
                other => {
                    *slot = other;
                    chain.ended = true;
                    return;
                }
            };
            let whole = chain.index == 0 || chain.window.len() == WINDOW_SIZE_BYTES;
            if chunk.bits.start != chain.bit || !whole || chunk.len > self.limit - chain.len {
                chain.ended = true;
                return;
            }
            let before = Arc::clone(&chain.window);
            chain.window = Arc::new(chunk.window.clone().unwrap_or_else(|| {
                let units = &chunk.units[chunk.pos - WINDOW_SIZE_BYTES..chunk.pos];
                let mut window = vec![0; WINDOW_SIZE_BYTES];
                Known::new(&before).narrow(units, &mut window);
                window
            }));
            chain.len += chunk.len;
            chain.bit = chunk.bits.end;
            let next = chain.bit / CHUNK_BITS;
            assert!(next > chain.index);
            *slot = Slot::Placed(chunk, before);
            placed.push_back(chain.index);
            let end = next.min(slots.len());
            slots[chain.index + 1..end].fill_with(|| Slot::Skipped);
            chain.index = end;
            chain.ended = end == slots.len();
        }
    }

    /// The parts of a chunk whose window is known.
    fn fill_in(&self, units: &[u16], window: &[u8], plain: Vec<Filled>) -> Vec<Filled> {
        let Some(units) = units.get(WINDOW_SIZE_BYTES..).filter(|u| !u.is_empty()) else {
            return plain;
        };
        let known = Known::new(window);
        let mut filled: Vec<Filled> = Vec::new();
        for part in units.chunks(PART_BUFFER_BYTES - WINDOW_SIZE_BYTES) {
            let mut buffer = self.lock().buffers.pop().unwrap_or_default();
            buffer.resize(PART_BUFFER_BYTES, 0);
            let (head, body) = buffer.split_at_mut(WINDOW_SIZE_BYTES);
            // All parts but the last are longer than the window.
            head.copy_from_slice(match filled.last() {
                Some((last, new)) => &last[new.end - WINDOW_SIZE_BYTES..new.end],
                None => window,
            });
            known.narrow(part, &mut body[..part.len()]);
            filled.push((buffer, WINDOW_SIZE_BYTES..WINDOW_SIZE_BYTES + part.len()));
        }
        filled.extend(plain);
        filled
    }
}

/// Values a unit can take.
const UNIT_VALUES: usize = 1 << 16;

/// The byte that each unit stands for.
struct Known(Vec<u8>);

impl Known {
    fn new(window: &[u8]) -> Self {
        let mut bytes = Vec::with_capacity(UNIT_VALUES);
        bytes.extend((0..MARKER).map(|unit| unit as u8));
        bytes.extend_from_slice(window);
        bytes.resize(UNIT_VALUES, 0);
        Self(bytes)
    }

    /// Turns units into bytes.
    fn narrow(&self, units: &[u16], out: &mut [u8]) {
        assert!(units.len() == out.len() && self.0.len() == UNIT_VALUES);
        let Some(bytes) = self.0.first_chunk::<UNIT_VALUES>() else {
            return;
        };
        for (out, unit) in out.iter_mut().zip(units) {
            *out = bytes[usize::from(*unit)];
        }
    }
}

/// Finds and decodes chunks.
struct Search<'a> {
    input: &'a [u8],
    litlen: LitLenTable,
    dist: DistTable,
}

impl<'a> Search<'a> {
    fn new(input: &'a [u8]) -> Self {
        let (litlen, dist) = (LitLenTable::new(), DistTable::new());
        Self {
            input,
            litlen,
            dist,
        }
    }

    /// Whether a block that a chunk may start with is at `bit`: one with its
    /// own codes that is not the last.
    fn starts(&mut self, bit: usize) -> bool {
        let mut bits = BitReader::at(self.input, bit);
        bits.refill();
        let header = bits.take_buffered(BLOCK_HEADER_BITS);
        header == 0b100
            && plausible(self.input, bit)
            && block::read_dynamic_tables(&mut bits, &mut self.litlen, &mut self.dist).is_ok()
    }

    /// Decodes the chunk `at` into `units` and what follows them.
    fn chunk(&mut self, shared: &Shared<'_>, at: usize, units: Vec<u16>) -> Option<Decoded> {
        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("bmi1") && std::is_x86_feature_detected!("bmi2") {
            #[allow(unsafe_code)]
            // SAFETY: `chunk_bmi` only requires `bmi1` and `bmi2`, both
            // checked just above.
            return unsafe { self.chunk_bmi(shared, at, units) };
        }
        self.chunk_generic(shared, at, units)
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "bmi1,bmi2")]
    fn chunk_bmi(&mut self, shared: &Shared<'_>, at: usize, units: Vec<u16>) -> Option<Decoded> {
        self.chunk_generic(shared, at, units)
    }

    #[inline(always)]
    fn chunk_generic(
        &mut self,
        shared: &Shared<'_>,
        at: usize,
        mut units: Vec<u16>,
    ) -> Option<Decoded> {
        let stop = (at + 1) * CHUNK_BITS;
        let mut bits = at * CHUNK_BITS..stop;
        let mut window = Vec::new();
        let mut from = bits.start;
        let mut pos = 0;
        if at > 0 {
            units.resize(units.len().max(WINDOW_SIZE_BYTES), 0);
            for (unit, marker) in units[..WINDOW_SIZE_BYTES].iter_mut().zip(MARKER..) {
                *unit = marker;
            }
            pos = WINDOW_SIZE_BYTES;
            let known = if let Some((bit, known)) = shared.chunk_before(at) {
                (bits.start, from) = (bit, bit);
                Some(known.to_vec())
            } else {
                // Ends because `start` grows until no block is found.
                let end = loop {
                    bits.start = self.find(bits.start..stop)?;
                    match self.units(shared, at, &mut units, bits.start) {
                        Ok(end) => break end,
                        Err(blocks) if blocks < BLOCKS_SURE => bits.start += 1,
                        Err(_) => return None,
                    }
                };
                (pos, from) = (end.pos, end.bit);
                end.window
            };
            let Some(known) = known else {
                bits.end = from;
                return Some(Decoded {
                    bits,
                    units,
                    pos,
                    plain: Vec::new(),
                    window: None,
                    len: pos - WINDOW_SIZE_BYTES,
                });
            };
            window = known;
        }
        let units_len = pos.saturating_sub(WINDOW_SIZE_BYTES);
        let mut collector = Collector {
            shared,
            filled: Vec::new(),
        };
        let limit = CHUNK_OUTPUT_BYTES_MAX.checked_sub(units_len)?;
        let mut out = Output::after(&window, limit, Parts::Given(&mut collector));
        let mut reader = BitReader::at(self.input, from);
        // Ends because every block takes at least its header.
        loop {
            bits.end = reader.position();
            if bits.end >= stop && self.starts(bits.end) {
                break;
            }
            let last = decode_block(&mut reader, &mut out, &mut self.litlen, &mut self.dist);
            if last.ok()? {
                return None;
            }
        }
        let window = Some(out.window()?.to_vec());
        out.finish_parts();
        let plain_len: usize = collector.filled.iter().map(|(_, new)| new.len()).sum();
        Some(Decoded {
            bits,
            units,
            pos,
            plain: collector.filled,
            window,
            len: units_len + plain_len,
        })
    }

    /// The first bit in `range` where a chunk may start.
    fn find(&mut self, range: Range<usize>) -> Option<usize> {
        let mut from = range.start;
        while from < range.end {
            let w = load(self.input, from)?;
            // The last bit of a header is 1 and the two before it are 0. No
            // block has more than 286 codes for lengths or 30 for distances:
            // the four high bits of those two fields are not all set.
            let ones = |at: u32| (w >> at) & (w >> (at + 1)) & (w >> (at + 2)) & (w >> (at + 3));
            let mut hits = !w & !(w >> 1) & (w >> 2) & !ones(4) & !ones(9);
            hits &= (1 << FIND_STEP_BITS) - 1;
            while hits != 0 {
                let bit = from + hits.trailing_zeros() as usize;
                if bit < range.end && plausible(self.input, bit) && self.starts(bit) {
                    return Some(bit);
                }
                hits &= hits - 1;
            }
            from += FIND_STEP_BITS;
        }
        None
    }

    /// Decodes blocks of the chunk `at` from the bit `start` on into `units`,
    /// which hold the window. The error is the number of blocks before the
    /// damage.
    #[inline(always)]
    fn units(
        &mut self,
        shared: &Shared<'_>,
        at: usize,
        units: &mut Vec<u16>,
        start: usize,
    ) -> Result<UnitsEnd, usize> {
        let stop = (at + 1) * CHUNK_BITS;
        let mut pos = WINDOW_SIZE_BYTES;
        let mut reader = BitReader::at(self.input, start);
        let mut blocks = 0usize;
        // Ends because every block takes at least its header.
        loop {
            let bit = reader.position();
            let end = |window| UnitsEnd { bit, pos, window };
            if bit >= stop && self.starts(bit) {
                return Ok(end(None));
            }
            let tail = &units[pos - WINDOW_SIZE_BYTES..pos];
            if tail.iter().fold(0, |all, unit| all | unit) < MARKER {
                return Ok(end(Some(tail.iter().map(|unit| *unit as u8).collect())));
            }
            if let Some((_, before)) = shared.chunk_before(at).filter(|b| b.0 == start) {
                let mut window = vec![0; WINDOW_SIZE_BYTES];
                Known::new(&before).narrow(tail, &mut window);
                return Ok(end(Some(window)));
            }
            pos = self.units_block(&mut reader, units, pos).ok_or(blocks)?;
            blocks += 1;
        }
    }

    /// Decodes a block at `pos` and returns where it ended. `None` when it is
    /// damaged or the last.
    #[inline(always)]
    fn units_block(
        &mut self,
        reader: &mut BitReader<'_>,
        units: &mut Vec<u16>,
        pos: usize,
    ) -> Option<usize> {
        reader.refill();
        match reader.take_buffered(BLOCK_HEADER_BITS) {
            0b000 => {
                let from = reader.align_to_byte().ok()?;
                let (header, rest) = self.input.get(from..)?.split_first_chunk::<4>()?;
                let len = u16::from_le_bytes([header[0], header[1]]);
                if len != !u16::from_le_bytes([header[2], header[3]]) {
                    return None;
                }
                let bytes = rest.get(..usize::from(len))?;
                let end = pos + bytes.len();
                units.resize(units.len().max(end), 0);
                for (unit, byte) in units[pos..end].iter_mut().zip(bytes) {
                    *unit = u16::from(*byte);
                }
                reader.seek(from + 4 + bytes.len());
                Some(end)
            }
            0b010 => {
                let (litlen, dist) = fixed_tables();
                block::units(reader, units, pos, litlen, dist)
            }
            0b100 => {
                block::read_dynamic_tables(reader, &mut self.litlen, &mut self.dist).ok()?;
                block::units(reader, units, pos, &self.litlen, &self.dist)
            }
            _ => None,
        }
    }
}

/// How decoding into units ended.
struct UnitsEnd {
    bit: usize,
    /// Units used.
    pos: usize,
    /// The last 32 KiB, if they are known. Otherwise the next chunk starts
    /// here.
    window: Option<Vec<u8>>,
}

/// Bits [`Search::find`] looks at in one go: what is left of the 57 that
/// [`load`] brings, less the 12 more that a look needs.
const FIND_STEP_BITS: usize = 45;

/// At least 57 bits from `bit` on.
#[inline]
fn load(input: &[u8], bit: usize) -> Option<u64> {
    let bytes = input.get(bit / 8..)?.first_chunk()?;
    Some(u64::from_le_bytes(*bytes) >> (bit % 8))
}

/// Whether the code for code lengths of the block at `bit` is complete.
fn plausible(input: &[u8], bit: usize) -> bool {
    let (Some(head), Some(lengths)) = (load(input, bit), load(input, bit + 17)) else {
        return false;
    };
    let count = 4 + (head >> 13 & 0xf);
    let mut lengths = lengths & ((1 << (3 * count)) - 1);
    let mut sum = 0;
    while lengths != 0 {
        sum += CODE_SPACE[(lengths & 0xfff) as usize];
        lengths >>= 12;
    }
    sum == 1 << CODELEN_CODE_LENGTH_MAX
}

/// How much of the code space four code lengths of three bits take, as
/// multiples of what the longest code takes.
static CODE_SPACE: [u16; 1 << 12] = {
    let mut table = [0; 1 << 12];
    let mut i = 0;
    while i < table.len() {
        let mut at = 0;
        while at < 12 {
            let len = i as u32 >> at & 7;
            if len > 0 {
                table[i] += 1 << (CODELEN_CODE_LENGTH_MAX - len);
            }
            at += 3;
        }
        i += 1;
    }
    table
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_data::{Rng, skewed, text};

    /// Puts the output together, checking what comes before each part.
    #[derive(Default)]
    struct Whole(Vec<u8>);

    impl Buffers for Whole {
        fn fresh(&mut self) -> Vec<u8> {
            vec![0xa5; 100]
        }
        fn full(&mut self, buffer: Vec<u8>, new: Range<usize>) {
            let window = self.0.len().min(WINDOW_SIZE_BYTES).min(new.start);
            assert!(self.0.is_empty() || window == self.0.len().min(WINDOW_SIZE_BYTES));
            assert!(buffer[new.start - window..].starts_with(&self.0[self.0.len() - window..]));
            self.0.extend_from_slice(&buffer[new]);
        }
    }

    /// Numbers as they stand in drawings: hard to compress, and with
    /// back-references that lead far back.
    fn numbers(rng: &mut Rng, len: usize) -> Vec<u8> {
        let mut out = Vec::new();
        while out.len() < len {
            let line = format!(
                "{}.{} {} l\n",
                rng.below(90),
                rng.next() >> 44,
                rng.below(9_999)
            );
            out.extend_from_slice(line.as_bytes());
        }
        out
    }

    /// Asserts that several threads bring what one does.
    fn same(packed: &[u8], limit: usize) {
        let mut one = Whole::default();
        let (status, _) = super::super::decode_parts(packed, limit, false, Parts::Given(&mut one));
        for threads in [1, 2, 5] {
            let mut split = Whole::default();
            assert_eq!(decode_split(packed, limit, threads, &mut split), status);
            assert!(split.0 == one.0);
        }
    }

    #[test]
    fn as_on_one_thread() {
        let mut rng = Rng::new(0x5_711);
        let mut data = numbers(&mut rng, 6 << 20);
        for level in [1, 6] {
            same(&crate::deflate(&data, level), usize::MAX);
        }
        // Parts that stay unknown, stored blocks, and long runs.
        let words = text(&mut rng, 3 << 20);
        data.extend_from_slice(&words);
        data.extend(rng.bytes(3 << 20));
        data.resize(data.len() + (20 << 20), 7);
        data.extend(skewed(&mut rng, 2 << 20));
        same(&crate::deflate(&data, 4), usize::MAX);
        same(&crate::deflate(&data, 0), usize::MAX);
    }

    #[test]
    fn damage_and_limits() {
        let mut rng = Rng::new(0xDA_3A6E);
        let data = numbers(&mut rng, 8 << 20);
        let packed = crate::deflate(&data, 2);
        assert!(packed.len() / CHUNK_BYTES > CHUNKS_MIN + 1);
        for limit in [0, 1, data.len() / 3, data.len() - 1, data.len()] {
            same(&packed, limit);
        }
        same(&packed[..packed.len() - CHUNK_BYTES / 2], usize::MAX);
        for _ in 0..6 {
            let mut bad = packed.clone();
            for _ in 0..=rng.below(3) {
                let at = rng.below(bad.len());
                bad[at] ^= 1 << rng.below(8);
            }
            same(&bad, usize::MAX);
        }
        // The stream may end in the middle, with anything behind it.
        let mut two = crate::deflate(&data[..data.len() / 2], 2);
        two.extend_from_slice(&packed);
        same(&two, usize::MAX);
    }

    #[test]
    fn blocks_are_found() {
        let mut rng = Rng::new(77);
        let packed = crate::deflate(&numbers(&mut rng, 1 << 20), 6);
        let mut search = Search::new(&packed);
        // The first block starts at bit 0; from there on, decoding must meet
        // every block that is found.
        let mut found = Vec::new();
        let end = (packed.len() - 64) * 8;
        let mut from = 0;
        while let Some(bit) = search.find(from..end) {
            found.push(bit);
            from = bit + 1;
        }
        let mut blocks = Vec::new();
        let mut reader = BitReader::new(&packed);
        let mut out = Output::new(0, usize::MAX, false, None);
        loop {
            let bit = reader.position();
            if bit < end && search.starts(bit) {
                blocks.push(bit);
            }
            let last = decode_block(&mut reader, &mut out, &mut search.litlen, &mut search.dist);
            if last != Ok(false) {
                break;
            }
        }
        assert!(blocks.len() > 4);
        assert_eq!(found, blocks);
    }
}
