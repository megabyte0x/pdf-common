//! Generic region decoding (T.88 §6.2) with arithmetic coding.

// Per-pixel code: the MQ step must keep its registers in the row loop.
#![allow(clippy::inline_always)]

use super::{
    Budget, Error, Offset,
    bitmap::{View, align, grow, load, stride},
    mq::{Decoder, entry},
};
use std::hint::select_unpredictable;

/// Runs of context pixels in the decoded row and the two rows above it, from
/// the least significant context bit up. The `ahead` counts are the pixels of
/// each run at or right of the pixel being decoded.
struct Shape {
    current: u32,
    above: u32,
    above_ahead: u32,
    top: u32,
    top_ahead: u32,
    /// Context that codes whether a row repeats the one above it.
    typical: usize,
    /// Nominal position and context bit of every adaptive pixel.
    adaptive: &'static [(Offset, u32)],
}

impl Shape {
    const fn bits(&self) -> u32 {
        self.current + self.above + self.top
    }
}

/// The four templates, and template 0 with twelve adaptive pixels.
const SHAPES: [Shape; 5] = [
    Shape {
        current: 4,
        above: 7,
        above_ahead: 4,
        top: 5,
        top_ahead: 3,
        typical: 0x9b25,
        adaptive: &[((3, -1), 4), ((-3, -1), 10), ((2, -2), 11), ((-2, -2), 15)],
    },
    Shape {
        current: 3,
        above: 6,
        above_ahead: 4,
        top: 4,
        top_ahead: 3,
        typical: 0x0795,
        adaptive: &[((3, -1), 3)],
    },
    Shape {
        current: 2,
        above: 5,
        above_ahead: 3,
        top: 3,
        top_ahead: 2,
        typical: 0xe5,
        adaptive: &[((2, -1), 2)],
    },
    Shape {
        current: 4,
        above: 6,
        above_ahead: 3,
        top: 0,
        top_ahead: 0,
        typical: 0x0195,
        adaptive: &[((2, -1), 4)],
    },
    Shape {
        current: 4,
        above: 7,
        above_ahead: 4,
        top: 5,
        top_ahead: 3,
        typical: 0x9b25,
        adaptive: &[
            ((-2, 0), 1),
            ((0, -2), 13),
            ((-2, -1), 9),
            ((-1, -2), 14),
            ((1, -2), 12),
            ((2, -1), 5),
            ((-3, 0), 2),
            ((-4, 0), 3),
            ((2, -2), 11),
            ((3, -1), 4),
            ((-2, -2), 15),
            ((-3, -1), 10),
        ],
    },
];

const MAX_ADAPTIVE_PIXELS: usize = 12;
const MAX_CONTEXTS: usize = 1 << 16;
/// Work units of a row besides its pixels.
const ROW_COST: u64 = 16;

/// A template with its adaptive pixels.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Template {
    index: usize,
    /// Fixed pixels and adaptive pixels in their nominal position.
    fixed: usize,
    /// The other adaptive pixels.
    moved: [(Offset, u32); MAX_ADAPTIVE_PIXELS],
    moved_count: usize,
}

impl Template {
    /// Reads the adaptive pixels of a segment header.
    pub(super) fn read(data: &mut &[u8], index: u8, extended: bool) -> Result<Self, Error> {
        let index = if extended && index == 0 {
            4
        } else {
            usize::from(index & 3)
        };
        let count = SHAPES[index].adaptive.len();
        let mut positions = [(0, 0); MAX_ADAPTIVE_PIXELS];
        for position in &mut positions[..count] {
            *position = super::offset(data)?;
        }
        Ok(Self::new(index, &positions[..count]))
    }

    /// The template of halftones, whose first adaptive pixel varies.
    pub(super) fn halftone(index: u8, first: Offset) -> Self {
        let index = usize::from(index & 3);
        let adaptive = SHAPES[index].adaptive;
        let mut positions = [(0, 0); MAX_ADAPTIVE_PIXELS];
        for (position, &(nominal, _)) in positions.iter_mut().zip(adaptive) {
            *position = nominal;
        }
        positions[0] = first;
        Self::new(index, &positions[..adaptive.len()])
    }

    fn new(index: usize, positions: &[Offset]) -> Self {
        let shape = &SHAPES[index];
        assert_eq!(positions.len(), shape.adaptive.len());
        let mut template = Self {
            index,
            fixed: (1 << shape.bits()) - 1,
            moved: [((0, 0), 0); MAX_ADAPTIVE_PIXELS],
            moved_count: 0,
        };
        for (&(x, y), &(nominal, bit)) in positions.iter().zip(shape.adaptive) {
            if (x, y) == nominal {
                continue;
            }
            template.fixed &= !(1 << bit);
            // A pixel that is not decoded yet always reads as white.
            if y < 0 || (y == 0 && x < 0) {
                template.moved[template.moved_count] = ((x, y), bit);
                template.moved_count += 1;
            }
        }
        template
    }

    /// Number of contexts, one byte each.
    pub(super) fn contexts(&self) -> usize {
        1 << SHAPES[self.index].bits()
    }
}

/// Size and options of a region.
#[derive(Clone, Copy)]
pub(super) struct Region<'a> {
    pub(super) width: u32,
    pub(super) height: u32,
    /// Rows that repeat their predecessor are coded in one decision.
    pub(super) typical: bool,
    /// Pixels that are white without being coded.
    pub(super) skip: Option<View<'a>>,
}

/// Decodes a region and appends its rows to `out`. After an error, `out` ends
/// with the complete rows before it.
pub(super) fn decode(
    d: &mut Decoder<'_>,
    contexts: &mut [u8],
    template: &Template,
    region: Region<'_>,
    out: &mut Vec<u8>,
    budget: &mut Budget,
) -> Result<(), Error> {
    match template.index {
        0 | 4 => rows::<0, 65536>(d, contexts, template, region, out, budget),
        1 => rows::<1, 8192>(d, contexts, template, region, out, budget),
        2 => rows::<2, 1024>(d, contexts, template, region, out, budget),
        _ => rows::<3, 1024>(d, contexts, template, region, out, budget),
    }
}

fn rows<const INDEX: usize, const CONTEXTS: usize>(
    d: &mut Decoder<'_>,
    contexts: &mut [u8],
    template: &Template,
    region: Region<'_>,
    out: &mut Vec<u8>,
    budget: &mut Budget,
) -> Result<(), Error> {
    const { assert!(CONTEXTS <= MAX_CONTEXTS && CONTEXTS == 1 << SHAPES[INDEX].bits()) };
    let Region { width, height, .. } = region;
    let contexts: &mut [u8; CONTEXTS] = contexts.try_into().map_err(|_| Error::Malformed)?;
    let stride = stride(width);
    let base = out.len();
    let total = super::bitmap::size(width, height)?;
    if total == 0 {
        return Ok(());
    }
    out.try_reserve(total).map_err(|_| Error::Limit)?;
    let mut blank = Vec::new();
    blank.try_reserve_exact(stride).map_err(|_| Error::Limit)?;
    blank.resize(stride, 0);
    let nominal =
        template.moved_count == 0 && template.fixed == CONTEXTS - 1 && region.skip.is_none();
    let mut scratch = Vec::new();
    if !nominal {
        let bytes = stride * template.moved_count;
        budget.spend(bytes as u64)?;
        scratch.try_reserve_exact(bytes).map_err(|_| Error::Limit)?;
        scratch.resize(bytes, 0);
    }
    let mut repeated = false;
    let mut dense = false;
    // Pixels decoded one by one, and the data used, since the last decision.
    let mut pixels = 0;
    let mut position = d.position();
    for y in 0..height {
        grow(out, base, y, stride, total);
        if region.typical {
            repeated ^= d.bit(&mut contexts[SHAPES[INDEX].typical]) != 0;
        }
        let start = base + y as usize * stride;
        let (done, rest) = out.split_at_mut(start);
        let done = &done[base..];
        let row = &mut rest[..stride];
        let row_above = |n: usize| {
            let from = done.len().checked_sub(n * stride);
            from.map_or(&blank[..], |from| &done[from..from + stride])
        };
        let above = row_above(1);
        let top = row_above(2);
        let before = d.position();
        let coded = if repeated {
            row.copy_from_slice(above);
            0
        } else if nominal {
            let coded = if dense {
                dense_row::<INDEX, CONTEXTS>(d, contexts, above, top, row, width);
                u64::from(width)
            } else {
                nominal_row::<INDEX, CONTEXTS>(d, contexts, above, top, row, width)
            };
            pixels += coded;
            if y % DENSITY_ROWS == DENSITY_ROWS - 1 {
                let bits = 8 * (d.position() - position) as u64;
                dense = 100 * bits > DENSE_BITS * pixels.max(u64::from(width));
                position = d.position();
                pixels = 0;
            }
            coded
        } else {
            let mut aligned = scratch.chunks_exact_mut(stride);
            for &((dx, dy), _) in &template.moved[..template.moved_count] {
                if let Some(target) = aligned.next().filter(|_| dy < 0) {
                    align(target, row_above(dy.unsigned_abs() as usize), dx.into());
                }
            }
            let rows = Rows {
                above,
                top,
                moved: &scratch,
                skip: region.skip.map_or(&[], |skip| skip.row(y.into())),
            };
            moved_row::<INDEX, CONTEXTS>(d, contexts, template, &rows, row, width);
            u64::from(width) * (2 + template.moved_count as u64)
        };
        // Every coded bit is a surprise that costs about as much as a pixel.
        let bits = 8 * (d.position() - before) as u64;
        let cost = ROW_COST + stride as u64 / 2 + coded + bits;
        if budget
            .spend(cost)
            .and_then(|()| {
                if d.is_past_end() {
                    budget.spend_past_end(cost)
                } else {
                    Ok(())
                }
            })
            .is_err()
        {
            out.truncate(start);
            return Err(Error::Limit);
        }
    }
    debug_assert_eq!(out.len(), base + total);
    Ok(())
}

/// Bits of the three-byte row windows that any context of the middle byte can
/// hold: from three pixels before the byte to four after it.
const CONTEXT_REACH: u32 = 0x7_fff8;

/// Decodes one row whose adaptive pixels extend the fixed runs. Returns the
/// number of pixels that were decoded one by one.
#[inline(never)]
fn nominal_row<const INDEX: usize, const CONTEXTS: usize>(
    decoder: &mut Decoder<'_>,
    contexts: &mut [u8; CONTEXTS],
    above: &[u8],
    top: &[u8],
    row: &mut [u8],
    width: u32,
) -> u64 {
    let shape = const { &SHAPES[INDEX] };
    let stride = row.len();
    let (above, top) = (&above[..stride], &top[..stride]);
    let mut d = *decoder;
    // Three bytes of each row, with the byte being decoded in the middle.
    let mut above_bits = u32::from(above[0]);
    let mut top_bits = u32::from(top[0]);
    // Decoded pixels of the row, the latest in bit 0.
    let mut history = 0_u32;
    let full = (width / 8) as usize;
    let mut index = 0;
    let mut skipped = 0;
    let context = |above_bits: u32, top_bits: u32, history: u32, x: u32| {
        let above = (above_bits >> (16 - shape.above_ahead - x)) & ((1 << shape.above) - 1);
        let top = (top_bits >> (16 - shape.top_ahead - x)) & ((1 << shape.top) - 1);
        let current = history & ((1 << shape.current) - 1);
        (current | (above << shape.current) | (top << (shape.current + shape.above))) as usize
            % CONTEXTS
    };
    while index < stride {
        let next = |row: &[u8]| row.get(index + 1).map_or(0, |&b| u32::from(b));
        above_bits = (above_bits << 8) | next(above);
        top_bits = (top_bits << 8) | next(top);
        if index < full {
            if (above_bits | top_bits) & CONTEXT_REACH | history & 15 == 0 && contexts[0] & 1 == 0 {
                // Blank surroundings. Try whole words of white first.
                if index + 9 < full
                    && load(above, index + 2) | load(top, index + 2) == 0
                    && (above_bits | top_bits).trailing_zeros() >= 8
                    && d.white_run(contexts[0], 64)
                {
                    index += 8;
                    skipped += 8;
                    continue;
                }
                if d.white_run(contexts[0], 8) {
                    index += 1;
                    skipped += 1;
                    history <<= 8;
                    continue;
                }
            }
            for x in 0..8 {
                let state = &mut contexts[context(above_bits, top_bits, history, x)];
                history = (history << 1) | d.bit(state);
            }
            row[index] = history as u8;
        } else {
            for x in 0..width % 8 {
                let state = &mut contexts[context(above_bits, top_bits, history, x)];
                history = (history << 1) | d.bit(state);
            }
            row[index] = (history << (8 - width % 8)) as u8;
        }
        index += 1;
    }
    *decoder = d;
    u64::from(width).saturating_sub(8 * skipped)
}

/// Coded bits per hundred pixels of a row that make its pixels too uncertain
/// for the branch predictor, as in dithered pictures.
const DENSE_BITS: u64 = 45;
/// Rows between decisions about the density.
const DENSITY_ROWS: u32 = 16;

/// State of [`dense_row`] within a row.
///
/// Contexts that share all but their two latest pixels form a group. The
/// group for a pixel loads two pixels early and its transitions one pixel
/// early, so their latency is hidden without a branch on any decoded pixel.
struct Lookahead<'a, 'b> {
    d: Decoder<'a>,
    groups: &'b mut [[u8; 4]],
    /// Transitions of the pixel to decode.
    entry: u64,
    /// Groups of the pixel to decode and of the pixel after it.
    group: usize,
    group_next: usize,
    /// States in `group_next`.
    states_next: u32,
    /// Decoded pixels of the row, the latest in bit 0.
    history: u32,
}

impl Lookahead<'_, '_> {
    #[inline(always)]
    fn load(&self, group: usize) -> u32 {
        u32::from_le_bytes(self.groups[group])
    }

    /// Transitions of the next pixel after a white and a black one.
    #[inline(always)]
    fn candidates(&self) -> (u64, u64) {
        let pair = self.states_next >> (16 * (self.history & 1));
        (entry(pair as u8), entry((pair >> 8) as u8))
    }

    /// Decodes one pixel. `rows` holds the group bits from the rows above for
    /// two pixels ahead, and `carried` masks the decoded pixels in a group.
    #[inline(always)]
    fn step(&mut self, carried: u32, rows: usize) {
        let (mut white, mut black) = self.candidates();
        let group_last = rows | (self.history & carried) as usize;
        let mut states_last = self.load(group_last);
        let (pixel, next) = self.d.decide(self.entry);
        let slot = self.history & 3;
        self.groups[self.group][slot as usize] = next;
        // The states loaded early can include the one that just changed.
        // Patch them, because loading them again would wait for the store.
        let patch = |states: u32| states & !(0xff << (8 * slot)) | u32::from(next) << (8 * slot);
        if self.group == group_last {
            states_last = patch(states_last);
        }
        if self.group == self.group_next {
            self.states_next = patch(self.states_next);
            (white, black) = self.candidates();
        }
        self.entry = select_unpredictable(pixel != 0, black, white);
        self.history = (self.history << 1) | pixel;
        self.group = self.group_next;
        self.group_next = group_last;
        self.states_next = states_last;
    }
}

/// Decodes the same rows as [`nominal_row`] in a steady time per pixel.
#[inline(never)]
fn dense_row<const INDEX: usize, const CONTEXTS: usize>(
    decoder: &mut Decoder<'_>,
    contexts: &mut [u8; CONTEXTS],
    above: &[u8],
    top: &[u8],
    row: &mut [u8],
    width: u32,
) {
    let shape = const { &SHAPES[INDEX] };
    // Pixels of the decoded row in a group.
    let kept = shape.current - 2;
    let stride = row.len();
    let (above, top) = (&above[..stride], &top[..stride]);
    let mut above_bits = u32::from(above[0]);
    let mut top_bits = u32::from(top[0]);
    // Group bits from the rows above for a pixel of the middle byte.
    let group = |above_bits: u32, top_bits: u32, x: u32| {
        let above = (above_bits >> (16 - shape.above_ahead - x)) & ((1 << shape.above) - 1);
        let top = (top_bits >> (16 - shape.top_ahead - x)) & ((1 << shape.top) - 1);
        ((above << kept) | (top << (kept + shape.above))) as usize % (CONTEXTS / 4)
    };
    let (groups, _) = contexts.as_chunks_mut::<4>();
    let first = group(above_bits << 8, top_bits << 8, 0);
    let second = group(above_bits << 8, top_bits << 8, 1);
    let mut cursor = Lookahead {
        d: *decoder,
        entry: entry(groups[first][0]),
        group: first,
        group_next: second,
        states_next: u32::from_le_bytes(groups[second]),
        groups,
        history: 0,
    };
    let full = (width / 8) as usize;
    for (index, target) in row.iter_mut().enumerate() {
        let next = |row: &[u8]| row.get(index + 1).map_or(0, |&b| u32::from(b));
        above_bits = (above_bits << 8) | next(above);
        top_bits = (top_bits << 8) | next(top);
        let mut step = |x| cursor.step((1 << kept) - 1, group(above_bits, top_bits, x + 2));
        if index < full {
            step(0);
            step(1);
            step(2);
            step(3);
            step(4);
            step(5);
            step(6);
            step(7);
            *target = cursor.history as u8;
        } else {
            for x in 0..width % 8 {
                step(x);
            }
            *target = (cursor.history << (8 - width % 8)) as u8;
        }
    }
    *decoder = cursor.d;
    decoder.settle();
}

/// Decoded rows that a context reaches.
struct Rows<'a> {
    above: &'a [u8],
    top: &'a [u8],
    /// One row for every moved pixel, aligned with the row being decoded.
    moved: &'a [u8],
    /// Skipped pixels, or nothing.
    skip: &'a [u8],
}

/// Decodes one row with adaptive pixels anywhere or with skipped pixels.
#[inline(never)]
fn moved_row<const INDEX: usize, const CONTEXTS: usize>(
    decoder: &mut Decoder<'_>,
    contexts: &mut [u8; CONTEXTS],
    template: &Template,
    rows: &Rows<'_>,
    row: &mut [u8],
    width: u32,
) {
    let shape = const { &SHAPES[INDEX] };
    let stride = row.len();
    let mut d = *decoder;
    let mut above_bits = u32::from(rows.above[0]);
    let mut top_bits = u32::from(rows.top[0]);
    // Adaptive pixels reach back at most 128 pixels in the same row.
    let mut history = 0_u128;
    let moved = &template.moved[..template.moved_count];
    // Bits of the moved pixels for each pixel of a byte.
    for (index, target) in row.iter_mut().enumerate() {
        let next = |row: &[u8]| row.get(index + 1).map_or(0, |&b| u32::from(b));
        above_bits = (above_bits << 8) | next(rows.above);
        top_bits = (top_bits << 8) | next(rows.top);
        let skip = rows.skip.get(index).copied().unwrap_or(0);
        let mut bytes = [0_u8; MAX_ADAPTIVE_PIXELS];
        for (k, (byte, &((_, dy), _))) in bytes.iter_mut().zip(moved).enumerate() {
            if dy < 0 {
                *byte = rows.moved[k * stride + index];
            }
        }
        let pixels = (width - index as u32 * 8).min(8);
        for x in 0..pixels {
            if skip & (0x80 >> x) != 0 {
                history <<= 1;
                continue;
            }
            let above = (above_bits >> (16 - shape.above_ahead - x)) & ((1 << shape.above) - 1);
            let top = (top_bits >> (16 - shape.top_ahead - x)) & ((1 << shape.top) - 1);
            let current = history as u32 & ((1 << shape.current) - 1);
            let mut context =
                current | (above << shape.current) | (top << (shape.current + shape.above));
            context &= template.fixed as u32;
            for (&byte, &((dx, dy), bit)) in bytes.iter().zip(moved) {
                let pixel = if dy < 0 {
                    u32::from(byte >> (7 - x)) & 1
                } else {
                    debug_assert!(dx < 0);
                    (history >> (-1 - i32::from(dx))) as u32 & 1
                };
                context |= pixel << bit;
            }
            let pixel = d.bit(&mut contexts[context as usize % CONTEXTS]);
            history = (history << 1) | u128::from(pixel);
        }
        *target = (history << (8 - pixels)) as u8;
    }
    *decoder = d;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decodes by gathering every context pixel from its position.
    fn gathered(
        d: &mut Decoder<'_>,
        contexts: &mut [u8],
        index: usize,
        positions: &[Offset],
        region: Region<'_>,
    ) -> Vec<u8> {
        let shape = &SHAPES[index];
        let mut offsets = Vec::new();
        for (count, ahead, y) in [
            (shape.current, 0, 0),
            (shape.above, shape.above_ahead, -1),
            (shape.top, shape.top_ahead, -2),
        ] {
            for i in 0..count {
                offsets.push((ahead as i32 - 1 - i as i32, y));
            }
        }
        for (&(x, y), &(nominal, bit)) in positions.iter().zip(shape.adaptive) {
            let slot = &mut offsets[bit as usize];
            assert_eq!(*slot, (i32::from(nominal.0), i32::from(nominal.1)));
            *slot = (x.into(), y.into());
        }
        let (width, stride) = (region.width as i32, stride(region.width));
        let mut out = vec![0; stride * region.height as usize];
        let read = |out: &[u8], x: i32, y: i32| {
            let inside = (0..width).contains(&x) && y >= 0;
            usize::from(
                inside && out[y as usize * stride + x as usize / 8] & (0x80 >> (x % 8)) != 0,
            )
        };
        let mut repeated = false;
        for y in 0..region.height as i32 {
            if region.typical {
                repeated ^= d.bit(&mut contexts[shape.typical]) != 0;
            }
            for x in 0..width {
                let mut pixel = 0;
                if repeated {
                    pixel = read(&out, x, y - 1) as u8;
                } else if region.skip.is_none_or(|skip| read(skip.data, x, y) == 0) {
                    let context = (offsets.iter().enumerate())
                        .map(|(i, &(dx, dy))| read(&out, x + dx, y + dy) << i)
                        .sum::<usize>();
                    pixel = d.bit(&mut contexts[context]) as u8;
                }
                out[y as usize * stride + x as usize / 8] |= pixel << (7 - x % 8);
            }
        }
        out
    }

    #[test]
    fn rows_match_gathered_contexts() -> Result<(), Error> {
        let mut seed = 0x2ac5_8361_u32;
        let mut random = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed
        };
        for case in 0..600 {
            let index = case % 5;
            let nominal = SHAPES[index].adaptive;
            let width = 1 + random() % if case % 3 == 0 { 700 } else { 70 };
            let height = 1 + random() % 24;
            // Sparse data leaves long blank runs.
            let data: Vec<u8> = (0..random() % 900)
                .map(|_| match random() >> 24 {
                    v if case % 2 == 0 && v < 128 => 0,
                    v => v as u8,
                })
                .collect();
            let mut positions: Vec<_> = nominal.iter().map(|&(at, _)| at).collect();
            if case % 4 != 0 {
                for position in &mut positions {
                    if random() % 1024 > 300 {
                        let y = -((random() >> 20) as i32 % 6) as i8;
                        let x = ((random() >> 16) as i32 % 256 - 128) as i8;
                        *position = if y == 0 { (x.min(-1), y) } else { (x, y) };
                    }
                }
            }
            let skipped: Vec<u8> = (0..stride(width) * height as usize)
                .map(|_| (random() >> 24) as u8 & (random() >> 24) as u8)
                .collect();
            let region = Region {
                width,
                height,
                typical: random() >> 31 != 0,
                skip: (case % 7 == 0).then(|| View::new(width, height, &skipped)),
            };
            let template = Template::new(index, &positions);
            let mut budget = Budget::new(crate::Limits::default());
            let mut contexts = vec![0; template.contexts()];
            let mut expected_contexts = contexts.clone();
            let mut d = Decoder::new(&data);
            let mut slow = d;
            let mut out = vec![1, 2, 3];
            decode(
                &mut d,
                &mut contexts,
                &template,
                region,
                &mut out,
                &mut budget,
            )?;
            let expected = gathered(&mut slow, &mut expected_contexts, index, &positions, region);
            assert_eq!(&out[3..], expected, "case {case}");
            assert_eq!(contexts, expected_contexts, "case {case}");
        }
        Ok(())
    }
}
