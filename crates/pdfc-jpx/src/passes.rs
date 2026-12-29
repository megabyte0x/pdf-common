//! Coding passes of a code-block (T.800, Annexes C and D) for [`crate::image`].
//!
//! Unlike [`crate::block`] this knows every code-block style, takes blocks of
//! up to 31 planes and never fails: it stops where the data does.
//!
//! Samples are stored in scan order. A group is sixteen columns of a stripe,
//! 64 samples, and the groups of a stripe follow each other. One empty group
//! between stripes and an empty stripe above and below pad the block, so that
//! a sample's neighbors are always at the same few distances.
use crate::{
    block::{
        AHEAD, CONTEXTS, COUNTS, D, GROUP_COLUMNS, H, NEG_H, NEG_V, STRIPE_ROWS, TOP_ROW, V,
        heighten, sign_context, widen,
    },
    mq::{Coder, Mq},
};

/// Code-block style bits of the coding style marker segments.
pub(crate) const STYLE_BYPASS: u8 = 1;
const STYLE_RESET: u8 = 2;
pub(crate) const STYLE_TERMINATE_ALL: u8 = 4;
const STYLE_CAUSAL: u8 = 8;
const STYLE_SEGMENTATION: u8 = 32;

/// Passes before the first bypass pass.
pub(crate) const BYPASS_FIRST_PASS: usize = 10;
/// Magnitude planes that fit next to a sign.
pub(crate) const MAX_PLANES: usize = 31;
/// Longest side and most samples of a code-block.
const MAX_SIDE: usize = 1024;
const MAX_SAMPLES: usize = 4096;
// Virtual bytes a complete segment may use before the rest of its passes are
// dropped. A truncated segment gets fewer, since its last passes are noise.
const MAX_SEGMENT_PADDING_BYTES: usize = 16;
const MAX_TRUNCATED_PADDING_BYTES: usize = 2;
const FIRST_REFINEMENT_CONTEXT: usize = 14;
const RUN_CONTEXT: usize = 17;
const UNIFORM_CONTEXT: usize = 18;
const SEGMENTATION_BITS: usize = 4;

const GROUP_SAMPLES: usize = 64;
// A block of four columns has the most groups: 256 stripes of one group and
// one of padding, two empty stripes, and one more group at the end.
const MAX_SLOTS: usize = 2 * (MAX_SIDE / STRIPE_ROWS + 2) + 1;
const SLOTS: usize = 1024;
/// Rounded up so that a 16-bit index is always inside.
const CELLS: usize = 1 << 16;
const _: () = assert!(MAX_SLOTS <= SLOTS && SLOTS * GROUP_SAMPLES == CELLS);

/// Decoded magnitudes with the sign in the top bit.
pub(crate) trait Magnitude: Copy + Default + std::ops::BitOrAssign {
    const PLANES: usize;
    /// One bit at `plane`.
    fn unit(plane: u32, bit: bool) -> Self;
    fn signed(self, negative: bool) -> Self;
    /// The magnitude, and one for a negative sign.
    fn parts(self) -> (u32, u32);
    /// Convert twice a magnitude and a little more.
    fn to_f32(doubled: u32) -> f32;
}
impl Magnitude for u16 {
    const PLANES: usize = 15;
    fn unit(plane: u32, bit: bool) -> Self {
        Self::from(bit) << plane
    }
    fn signed(self, negative: bool) -> Self {
        self | Self::from(negative) << 15
    }
    fn parts(self) -> (u32, u32) {
        (u32::from(self & 0x7fff), u32::from(self >> 15))
    }
    fn to_f32(doubled: u32) -> f32 {
        // It fits in 17 bits, and signed conversion has vector instructions.
        doubled as i32 as f32
    }
}
impl Magnitude for u32 {
    const PLANES: usize = MAX_PLANES;
    fn unit(plane: u32, bit: bool) -> Self {
        Self::from(bit) << plane
    }
    fn signed(self, negative: bool) -> Self {
        self | Self::from(negative) << 31
    }
    fn parts(self) -> (u32, u32) {
        (self & 0x7fff_ffff, self >> 31)
    }
    fn to_f32(doubled: u32) -> f32 {
        doubled as f32
    }
}

/// Where passes get their decisions: the MQ coder, or plain bits in a bypass
/// segment.
trait Symbols {
    /// Signs are stored as they are, without a prediction.
    const RAW: bool;
    fn bit(&mut self, ctx: usize) -> bool;
    /// The same, for a context that is nearly always right.
    fn skewed_bit(&mut self, ctx: usize) -> bool {
        self.bit(ctx)
    }
    /// Take `n` zeros at once if they come next.
    fn skip_zeros(&mut self, _: usize, _: u32) -> bool {
        false
    }
}
impl Symbols for Coder<'_, '_> {
    const RAW: bool = false;
    #[expect(
        clippy::inline_always,
        reason = "An outlined call would spill the MQ interval on every decision"
    )]
    #[inline(always)]
    fn bit(&mut self, ctx: usize) -> bool {
        Coder::bit(self, ctx)
    }
    #[expect(
        clippy::inline_always,
        reason = "An outlined call would spill the MQ interval on every decision"
    )]
    #[inline(always)]
    fn skewed_bit(&mut self, ctx: usize) -> bool {
        Coder::skewed_bit(self, ctx)
    }
    #[expect(
        clippy::inline_always,
        reason = "An outlined call would spill the MQ interval on every decision"
    )]
    #[inline(always)]
    fn skip_zeros(&mut self, ctx: usize, n: u32) -> bool {
        Coder::skip_zeros(self, ctx, n)
    }
}

/// Bits of a bypass segment, most significant first. The bit after a byte of
/// ones is stuffing. Ones follow the end of the data.
struct RawBits<'a> {
    data: &'a [u8],
    byte: u8,
    left: u8,
    padding: usize,
}
impl<'a> RawBits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            byte: 0,
            left: 0,
            padding: 0,
        }
    }
}
impl Symbols for RawBits<'_> {
    const RAW: bool = true;
    fn bit(&mut self, _: usize) -> bool {
        if self.left == 0 {
            self.left = if self.byte == 0xff { 7 } else { 8 };
            if let Some((&byte, rest)) = self.data.split_first() {
                self.byte = byte;
                self.data = rest;
            } else {
                self.byte = 0xff;
                self.padding += 1;
            }
        }
        self.left -= 1;
        self.byte >> self.left & 1 != 0
    }
}

/// One codeword segment of a block.
#[derive(Clone, Copy)]
pub(crate) struct Segment<'a> {
    pub(crate) data: &'a [u8],
    pub(crate) passes: usize,
    pub(crate) truncated: bool,
}

/// What to know about a block besides its data.
#[derive(Clone, Copy)]
pub(crate) struct Shape {
    pub(crate) w: usize,
    pub(crate) h: usize,
    /// Bit 0: horizontally high. Bit 1: vertically high.
    pub(crate) band: usize,
    pub(crate) planes: usize,
    pub(crate) style: u8,
}

/// State of the samples of a block, reused from block to block.
pub(crate) struct Workspace<M> {
    /// Counts of significant neighbors, as in [`crate::block`].
    flags: Box<[u16; CELLS]>,
    values: Box<[M; CELLS]>,
    masks: Box<Masks>,
}

struct Masks {
    significant: [u64; SLOTS],
    /// Samples visited by the latest propagation pass.
    tested: [u64; SLOTS],
    /// Samples refined before.
    refined: [u64; SLOTS],
}

#[expect(
    clippy::inline_always,
    reason = "Runs once per group and pass, from a few call sites"
)]
#[inline(always)]
fn slot(i: usize) -> usize {
    i & (SLOTS - 1)
}

impl Masks {
    /// Samples next to a significant one, plus the significant ones.
    #[expect(
        clippy::inline_always,
        reason = "Runs once per group and pass, from a few call sites"
    )]
    #[inline(always)]
    fn near(&self, at: usize, grid: Grid) -> u64 {
        let s = &self.significant;
        let row = |i: usize| widen(s[slot(i - 1)], s[slot(i)], s[slot(i + 1)]);
        let below = if grid.causal { 0 } else { row(at + grid.pitch) };
        heighten(row(at - grid.pitch), row(at), below)
    }

    /// Samples next to a significant one.
    fn around(&self, at: usize, grid: Grid) -> u64 {
        let s = &self.significant;
        let row = |i: usize| widen(s[slot(i - 1)], s[slot(i)], s[slot(i + 1)]);
        let center = s[slot(at)];
        let below = if grid.causal { 0 } else { row(at + grid.pitch) };
        let sides = widen(s[slot(at - 1)], center, s[slot(at + 1)]);
        // The row's own columns first, then the rows above and below.
        let beside = center << 4 | center >> 4 | s[slot(at - 1)] >> 60 | s[slot(at + 1)] << 60;
        beside
            | (sides << 1 & !TOP_ROW)
            | (sides >> 1 & !(TOP_ROW << 3))
            | (row(at - grid.pitch) >> 3 & TOP_ROW)
            | (below << 3 & (TOP_ROW << 3))
    }
}

/// How the groups of a block lie in the workspace.
#[derive(Clone, Copy)]
struct Grid {
    columns: usize,
    stripes: usize,
    /// Slots from one stripe to the next.
    pitch: usize,
    /// Samples of the last group of a stripe that belong to the block.
    last_column: u64,
    last_stripe: u64,
    /// Stripes ignore the samples of the stripe below them.
    causal: bool,
}
impl Grid {
    fn new(w: usize, h: usize, causal: bool) -> Self {
        let columns = w.div_ceil(GROUP_COLUMNS);
        let in_column = (w - 1) % GROUP_COLUMNS + 1;
        let in_stripe = (h - 1) % STRIPE_ROWS + 1;
        Self {
            columns,
            stripes: h.div_ceil(STRIPE_ROWS),
            pitch: columns + 1,
            last_column: u64::MAX >> (GROUP_SAMPLES - STRIPE_ROWS * in_column),
            last_stripe: TOP_ROW * ((1 << in_stripe) - 1),
            causal,
        }
    }
    /// First slot of a stripe.
    fn start(self, stripe: usize) -> usize {
        (stripe + 1) * self.pitch + 1
    }
    fn used_slots(self) -> usize {
        (self.stripes + 2) * self.pitch + 1
    }
    /// Call `f` with the slot and the valid samples of each group.
    #[expect(clippy::inline_always, reason = "The loop of every coding pass")]
    #[inline(always)]
    fn for_each(self, mut f: impl FnMut(usize, u64)) {
        for stripe in 0..self.stripes {
            let rows = if stripe + 1 == self.stripes {
                self.last_stripe
            } else {
                u64::MAX
            };
            let start = self.start(stripe);
            for column in 0..self.columns {
                let valid = if column + 1 == self.columns {
                    rows & self.last_column
                } else {
                    rows
                };
                f(start + column, valid);
            }
        }
    }
}

struct Block<'a, M> {
    flags: &'a mut [u16; CELLS],
    values: &'a mut [M; CELLS],
    masks: &'a mut Masks,
    grid: Grid,
    contexts: &'static [u8; 128],
}
impl<M: Magnitude> Block<'_, M> {
    /// Tell the neighbors of a sample that it became significant.
    #[inline(always)]
    fn announce(&mut self, at: u16, negative: bool) {
        const SIDE: u16 = STRIPE_ROWS as u16;
        let h = H + NEG_H * u16::from(negative);
        let v = V + NEG_V * u16::from(negative);
        let row = at % SIDE;
        let stripe = (self.grid.pitch * GROUP_SAMPLES) as u16;
        let last = SIDE - 1;
        let flags = &mut *self.flags;
        let mut add = |at: u16, n: u16| {
            let f = &mut flags[usize::from(at)];
            *f = f.wrapping_add(n);
        };
        add(at.wrapping_sub(SIDE), h);
        add(at.wrapping_add(SIDE), h);
        if row != 0 || !self.grid.causal {
            let up = if row == 0 {
                at.wrapping_sub(stripe).wrapping_add(last)
            } else {
                at.wrapping_sub(1)
            };
            add(up.wrapping_sub(SIDE), D);
            add(up, v);
            add(up.wrapping_add(SIDE), D);
        }
        let down = if row == last {
            at.wrapping_add(stripe).wrapping_sub(last)
        } else {
            at.wrapping_add(1)
        };
        add(down.wrapping_sub(SIDE), D);
        add(down, v);
        add(down.wrapping_add(SIDE), D);
    }

    #[expect(
        clippy::inline_always,
        reason = "An outlined call would spill the MQ interval on every new sample"
    )]
    #[inline(always)]
    fn reveal<S: Symbols>(&mut self, mq: &mut S, plane: u32, at: u16) {
        let negative = if S::RAW {
            mq.bit(0)
        } else {
            let (ctx, predict) = sign_context(self.flags[usize::from(at)]);
            mq.bit(usize::from(ctx)) ^ predict
        };
        self.values[usize::from(at)] = M::unit(plane, true).signed(negative);
        self.announce(at, negative);
    }

    #[expect(clippy::inline_always, reason = "Part of every decision")]
    #[inline(always)]
    fn zero_context(&self, at: u16) -> usize {
        usize::from(self.contexts[usize::from(self.flags[usize::from(at)] & COUNTS)])
    }

    /// Visit samples that have a significant neighbor but are not significant.
    #[inline(never)]
    fn propagate<S: Symbols>(&mut self, mq: &mut S, plane: u32) {
        let grid = self.grid;
        grid.for_each(|i, valid| {
            let eligible = valid & !self.masks.significant[slot(i)];
            let mut pending = self.masks.near(i, grid) & eligible;
            let mut tested = pending;
            let mut found = 0;
            let base = (i * GROUP_SAMPLES) as u16;
            while pending != 0 {
                let bit = pending.trailing_zeros();
                pending &= pending - 1;
                let at = base | bit as u16;
                if mq.bit(self.zero_context(at)) {
                    self.reveal(mq, plane, at);
                    found |= 1 << bit;
                    // Later neighbors join this pass.
                    pending |= AHEAD[bit as usize] & eligible;
                    tested |= pending;
                }
            }
            self.masks.significant[slot(i)] |= found;
            self.masks.tested[slot(i)] = tested;
        });
    }

    /// Visit samples that were significant before propagation.
    #[inline(never)]
    fn refine<S: Symbols>(&mut self, mq: &mut S, plane: u32) {
        let grid = self.grid;
        grid.for_each(|i, _| {
            let mut pending = self.masks.significant[slot(i)] & !self.masks.tested[slot(i)];
            if pending == 0 {
                return;
            }
            let refined = self.masks.refined[slot(i)];
            self.masks.refined[slot(i)] = refined | pending;
            let near = self.masks.around(i, grid) & !refined;
            let base = (i * GROUP_SAMPLES) as u16;
            while pending != 0 {
                let bit = pending.trailing_zeros();
                pending &= pending - 1;
                let ctx = FIRST_REFINEMENT_CONTEXT
                    + 2 * (refined >> bit & 1) as usize
                    + (near >> bit & 1) as usize;
                self.values[usize::from(base | bit as u16)] |= M::unit(plane, mq.bit(ctx));
            }
        });
    }

    /// Visit whatever propagation skipped. Four untouched samples with no
    /// significant neighbors share one decision.
    #[inline(never)]
    fn cleanup<S: Symbols>(&mut self, mq: &mut S, plane: u32) {
        let grid = self.grid;
        grid.for_each(|i, valid| {
            let mut pending =
                valid & !self.masks.significant[slot(i)] & !self.masks.tested[slot(i)];
            if pending == 0 {
                return;
            }
            let mut near = self.masks.near(i, grid);
            let mut found = 0;
            let base = (i * GROUP_SAMPLES) as u16;
            while pending != 0 {
                let mut bit = pending.trailing_zeros();
                let run = bit.is_multiple_of(4) && (pending & !near) >> bit & 15 == 15;
                if run {
                    // Whole columns that are like this one.
                    let columns = (!(pending & !near) >> bit).trailing_zeros().min(64 - bit) / 4;
                    if mq.skip_zeros(RUN_CONTEXT, columns) {
                        pending &= !(u64::MAX >> (64 - 4 * columns) << bit);
                        continue;
                    }
                    if !mq.skewed_bit(RUN_CONTEXT) {
                        pending &= !(15 << bit);
                        continue;
                    }
                    bit += 2 * u32::from(mq.bit(UNIFORM_CONTEXT));
                    bit += u32::from(mq.bit(UNIFORM_CONTEXT));
                    pending &= u64::MAX << bit;
                }
                pending &= pending - 1;
                let at = base | bit as u16;
                if run || mq.bit(self.zero_context(at)) {
                    self.reveal(mq, plane, at);
                    found |= 1 << bit;
                    near |= AHEAD[bit as usize];
                }
            }
            self.masks.significant[slot(i)] |= found;
        });
    }
}

fn cells<T: Copy + Default>() -> Box<[T; CELLS]> {
    let cells = vec![T::default(); CELLS].into_boxed_slice();
    // The length is right by construction.
    cells
        .try_into()
        .unwrap_or_else(|_| Box::new([T::default(); CELLS]))
}

impl<M: Magnitude> Workspace<M> {
    pub(crate) fn new() -> Self {
        Self {
            flags: cells(),
            values: cells(),
            masks: Box::new(Masks {
                significant: [0; SLOTS],
                tested: [0; SLOTS],
                refined: [0; SLOTS],
            }),
        }
    }

    /// Decode every segment as far as its data goes. Returns the pass count.
    pub(crate) fn decode<'a>(
        &mut self,
        shape: Shape,
        segments: impl Iterator<Item = Segment<'a>>,
    ) -> usize {
        let Shape {
            w,
            h,
            band,
            planes,
            style,
        } = shape;
        assert!((1..=MAX_SIDE).contains(&w) && (1..=MAX_SIDE).contains(&h));
        assert!(w * h <= MAX_SAMPLES && (1..=M::PLANES).contains(&planes));
        let grid = Grid::new(w, h, style & STYLE_CAUSAL != 0);
        let used = grid.used_slots();
        self.flags[..used * GROUP_SAMPLES].fill(0);
        self.values[..used * GROUP_SAMPLES].fill(M::default());
        self.masks.significant[..used].fill(0);
        self.masks.tested[..used].fill(0);
        self.masks.refined[..used].fill(0);
        let mut block = Block {
            flags: &mut self.flags,
            values: &mut self.values,
            masks: &mut self.masks,
            grid,
            contexts: &CONTEXTS[band],
        };
        let mut mq = Mq::idle(true);
        let limit = 3 * planes - 2;
        let mut done = 0;
        for segment in segments {
            let raw =
                style & STYLE_BYPASS != 0 && done >= BYPASS_FIRST_PASS && !done.is_multiple_of(3);
            let mut bits = RawBits::new(segment.data);
            if !raw && mq.restart(segment.data).is_err() {
                return done;
            }
            let max_padding = if segment.truncated {
                MAX_TRUNCATED_PADDING_BYTES
            } else {
                MAX_SEGMENT_PADDING_BYTES
            };
            for _ in 0..segment.passes {
                let padding = if raw { bits.padding } else { mq.padding() };
                if done == limit || padding > max_padding {
                    return done;
                }
                // The first pass is the cleanup of the highest plane.
                let plane = (planes - 1 - done.div_ceil(3)) as u32;
                let result = match (done % 3, raw) {
                    (1, true) => {
                        block.propagate(&mut bits, plane);
                        Ok(())
                    }
                    (2, true) => {
                        block.refine(&mut bits, plane);
                        Ok(())
                    }
                    (1, false) => mq.pass(|mq| block.propagate(mq, plane)),
                    (2, false) => mq.pass(|mq| block.refine(mq, plane)),
                    _ => mq.pass(|mq| {
                        block.cleanup(mq, plane);
                        if style & STYLE_SEGMENTATION != 0 {
                            // The symbol only detects errors.
                            for _ in 0..SEGMENTATION_BITS {
                                mq.bit(UNIFORM_CONTEXT);
                            }
                        }
                    }),
                };
                debug_assert!(result.is_ok(), "a tolerant coder never fails");
                if style & STYLE_RESET != 0 {
                    mq.reset_contexts();
                }
                done += 1;
            }
        }
        done
    }

    /// The samples of one stripe of the last block, column by column. Short
    /// stripes have zeros below their last row.
    pub(crate) fn stripe(&self, w: usize, stripe: usize) -> &[M] {
        let pitch = w.div_ceil(GROUP_COLUMNS) + 1;
        let start = ((stripe + 1) * pitch + 1) * GROUP_SAMPLES;
        &self.values[start..][..w * STRIPE_ROWS]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: usize, seed: u32) -> Vec<u8> {
        let mut seed = seed;
        let next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            // Keep out of the way of markers.
            (seed >> 25) as u8
        };
        std::iter::repeat_with(next).take(n).collect()
    }

    fn decode<M: Magnitude>(shape: Shape, segments: &[Segment<'_>]) -> (usize, Vec<(u32, u32)>) {
        let mut workspace = Workspace::<M>::new();
        // Whatever an earlier block left behind must not matter.
        workspace.flags.fill(u16::MAX);
        workspace.values.fill(M::unit(1, true));
        workspace.masks.significant.fill(u64::MAX);
        let passes = workspace.decode(shape, segments.iter().copied());
        let stripes = 0..shape.h.div_ceil(STRIPE_ROWS);
        let cells = stripes.flat_map(|s| workspace.stripe(shape.w, s).to_vec());
        (passes, cells.map(Magnitude::parts).collect())
    }

    #[test]
    fn both_sample_widths_agree_on_every_shape_and_style() {
        for (w, h) in [(64, 64), (4, 1024), (1024, 4), (1, 1), (17, 7), (33, 124)] {
            for style in [0, STYLE_CAUSAL, STYLE_RESET | STYLE_SEGMENTATION] {
                let shape = Shape {
                    w,
                    h,
                    band: 3,
                    planes: 7,
                    style,
                };
                let data = noise(w * h, 7);
                let segment = Segment {
                    data: &data,
                    passes: 19,
                    truncated: false,
                };
                let narrow = decode::<u16>(shape, &[segment]);
                assert_eq!(narrow, decode::<u32>(shape, &[segment]));
                assert!(w * h < 100 || narrow.1.iter().any(|&(m, _)| m >= 64));
                // Rows below the block stay empty.
                let below = narrow.1.iter().rev().take(4 * w).enumerate();
                let empty = |(i, _): &(usize, _)| 3 - i % 4 > (h - 1) % 4;
                assert!(below.filter(empty).all(|(_, &(m, _))| m == 0));
            }
        }
    }

    #[test]
    fn plane_and_pass_limits() {
        let shape = |planes| Shape {
            w: 4,
            h: 4,
            band: 0,
            planes,
            style: STYLE_TERMINATE_ALL | STYLE_BYPASS,
        };
        let data = noise(64, 3);
        let segment = Segment {
            data: &data,
            passes: 1,
            truncated: false,
        };
        // Passes past the lowest plane are dropped.
        assert_eq!(decode::<u16>(shape(15), &[segment; 43]).0, 43);
        assert_eq!(decode::<u16>(shape(15), &[segment; 44]).0, 43);
        assert_eq!(decode::<u32>(shape(MAX_PLANES), &[segment; 92]).0, 91);
    }

    #[test]
    fn passes_end_with_their_data() {
        let shape = Shape {
            w: 64,
            h: 64,
            band: 0,
            planes: 12,
            style: 0,
        };
        let data = noise(20, 9);
        let decode = |truncated| {
            let segment = Segment {
                data: &data,
                passes: 34,
                truncated,
            };
            decode::<u16>(shape, &[segment]).0
        };
        assert!(decode(true) <= decode(false) && decode(false) < 34);
    }

    #[test]
    fn masks_match_a_search_sample_by_sample() {
        for (w, h) in [(64, 64), (4, 1024), (1024, 4), (1, 1), (17, 7), (33, 130)] {
            for causal in [false, true] {
                let set: Vec<bool> = noise(w * h, 11).iter().map(|&v| v < 9).collect();
                let grid = Grid::new(w, h, causal);
                let mut masks = Workspace::<u16>::new().masks;
                let groups = || {
                    let mut groups = Vec::new();
                    grid.for_each(|i, valid| groups.push((i, valid)));
                    groups
                };
                let position = |i: usize, bit: usize| {
                    let (stripe, column) = ((i - 1) / grid.pitch - 1, (i - 1) % grid.pitch);
                    (16 * column + bit / 4, 4 * stripe + bit % 4)
                };
                let mut visited = 0;
                for (i, valid) in groups() {
                    for bit in (0..64).filter(|bit| valid >> bit & 1 == 1) {
                        let (x, y) = position(i, bit);
                        masks.significant[i] |= u64::from(set[y * w + x]) << bit;
                        visited += 1;
                    }
                }
                assert_eq!(visited, w * h);
                for (i, valid) in groups() {
                    let (near, around) = (masks.near(i, grid), masks.around(i, grid));
                    for bit in (0..64).filter(|bit| valid >> bit & 1 == 1) {
                        let (x, y) = position(i, bit);
                        let last = if causal { y | 3 } else { y + 1 }.min(y + 1).min(h - 1);
                        let neighbors = (y.saturating_sub(1)..=last).flat_map(|j| {
                            (x.saturating_sub(1)..=(x + 1).min(w - 1)).map(move |i| (i, j))
                        });
                        let any = neighbors
                            .filter(|&at| at != (x, y))
                            .any(|(i, j)| set[j * w + i]);
                        assert_eq!(around >> bit & 1 == 1, any, "{w}x{h} at ({x},{y})");
                        assert_eq!(near >> bit & 1 == 1, any || set[y * w + x]);
                    }
                }
            }
        }
    }

    #[test]
    fn raw_bits_skip_stuffing_and_end_in_ones() {
        let mut bits = RawBits::new(&[0xff, 0x7f, 0x00]);
        let ones = (0..15).filter(|_| bits.bit(0)).count();
        assert_eq!(ones, 15);
        assert!((0..8).all(|_| !bits.bit(0)));
        assert_eq!(bits.padding, 0);
        assert!((0..30).all(|_| bits.bit(0)));
        assert_eq!(bits.padding, 5);
    }
}
