use crate::{
    Error,
    mq::{Coder, Mq},
};

#[derive(Clone, Copy, Default)]
pub(super) struct Cell {
    pub(super) value: i16,
    flags: u16,
}

const _: () = assert!(size_of::<Cell>() == 4);

// Each neighbor contributes once, when its sign first becomes known.
// Counts fit without carries: two horizontal, two vertical, four diagonal,
// two negative horizontal and two negative vertical neighbors at most.
pub(super) const H: u16 = 1;
pub(super) const V: u16 = 1 << 2;
pub(super) const D: u16 = 1 << 4;
pub(super) const NEG_H: u16 = 1 << 7;
pub(super) const NEG_V: u16 = 1 << 9;
const REFINED: u16 = 1 << 11;
pub(super) const COUNTS: u16 = NEG_H - 1;

const fn contexts(band: usize) -> [u8; 128] {
    let mut table = [0; 128];
    let mut i = 0;
    while i < table.len() {
        let h = (i & 3) as u8;
        let v = ((i >> 2) & 3) as u8;
        let d = (i >> 4) as u8;
        table[i] = context(h, v, d, band);
        i += 1;
    }
    table
}

pub(super) static CONTEXTS: [[u8; 128]; 4] = [contexts(0), contexts(1), contexts(2), contexts(3)];

const fn context(h: u8, v: u8, d: u8, band: usize) -> u8 {
    if band == 3 {
        return match (d, h + v) {
            (0, 0) => 0,
            (0, 1) => 1,
            (0, _) => 2,
            (1, 0) => 3,
            (1, 1) => 4,
            (1, _) => 5,
            (2, 0) => 6,
            (2, _) => 7,
            _ => 8,
        };
    }
    let (h, v) = if band == 1 { (v, h) } else { (h, v) };
    match (h, v, d) {
        (0, 0, 0) => 0,
        (0, 0, 1) => 1,
        (0, 0, _) => 2,
        (0, 1, _) => 3,
        (0, _, _) => 4,
        (1, 0, 0) => 5,
        (1, 0, _) => 6,
        (1, _, _) => 7,
        _ => 8,
    }
}

const fn prediction(flags: u16) -> (u8, bool) {
    let h = ((flags & 3) as i16 - 2 * ((flags >> 4) & 3) as i16).signum();
    let v = (((flags >> 2) & 3) as i16 - 2 * ((flags >> 6) & 3) as i16).signum();
    let predict = h < 0 || (h == 0 && v < 0);
    let ctx = if h == 0 {
        9 + v.unsigned_abs() as u8
    } else {
        (12 + h * v) as u8
    };
    (ctx, predict)
}

static SIGNS: [(u8, bool); 256] = {
    let mut table = [(0, false); 256];
    let mut i = 0;
    while i < table.len() {
        table[i] = prediction(i as u16);
        i += 1;
    }
    table
};

/// Context and prediction for the sign of a sample with these neighbors.
#[expect(
    clippy::inline_always,
    reason = "An outlined call would spill the MQ interval on every sign"
)]
#[inline(always)]
pub(super) fn sign_context(flags: u16) -> (u8, bool) {
    let key = (flags & 15) | ((flags >> 3) & 0xf0);
    SIGNS[usize::from(key)]
}

#[expect(
    clippy::inline_always,
    reason = "An outlined call would spill the MQ interval on every sign"
)]
#[inline(always)]
fn signed(flags: u16, mq: &mut Coder<'_, '_>, unit: i16) -> i16 {
    let (ctx, predict) = sign_context(flags);
    if mq.bit(usize::from(ctx)) ^ predict {
        -unit
    } else {
        unit
    }
}

struct Block<'a> {
    cells: &'a mut [Cell],
    w: usize,
    h: usize,
    contexts: &'static [u8; 128],
}
impl Block<'_> {
    fn announce(&mut self, idx: usize, x: usize, y: usize, negative: bool) {
        let h = H + if negative { NEG_H } else { 0 };
        let v = V + if negative { NEG_V } else { 0 };
        let w = self.w;
        // Away from the edges, three windows replace eight index checks.
        if x > 0 && x + 1 < w && y > 0 && y + 1 < self.h {
            let rows = &mut self.cells[idx - w - 1..][..2 * w + 3];
            let (above, rows) = rows.split_at_mut(w);
            let (center, below) = rows.split_at_mut(w);
            for (row, side, middle) in [(above, D, v), (center, h, 0), (below, D, v)] {
                let row = &mut row[..3];
                row[0].flags += side;
                row[1].flags += middle;
                row[2].flags += side;
            }
            return;
        }
        if x > 0 {
            self.cells[idx - 1].flags += h;
        }
        if x + 1 < w {
            self.cells[idx + 1].flags += h;
        }
        if y > 0 {
            self.cells[idx - w].flags += v;
            if x > 0 {
                self.cells[idx - w - 1].flags += D;
            }
            if x + 1 < w {
                self.cells[idx - w + 1].flags += D;
            }
        }
        if y + 1 < self.h {
            self.cells[idx + w].flags += v;
            if x > 0 {
                self.cells[idx + w - 1].flags += D;
            }
            if x + 1 < w {
                self.cells[idx + w + 1].flags += D;
            }
        }
    }

    // Visit samples that have a significant neighbor but are not significant.
    fn propagate(&mut self, mq: &mut Coder<'_, '_>, unit: i16, masks: &mut Masks) {
        for group in Groups::new(self.w, self.h) {
            let eligible = group.valid & !masks.significant[group.slot];
            let mut pending = masks.near(group.slot, group.pitch) & eligible;
            let mut tested = pending;
            while pending != 0 {
                let bit = pending.trailing_zeros() as usize;
                pending &= pending - 1;
                let (x, y) = (group.left + bit / 4, group.top + bit % 4);
                let idx = y * self.w + x;
                let flags = self.cells[idx].flags;
                if mq.bit(self.zero_context(flags)) {
                    self.reveal(mq, unit, (idx, x, y));
                    masks.significant[group.slot] |= 1 << bit;
                    // Later neighbors join this pass.
                    pending |= AHEAD[bit] & eligible;
                    tested |= pending;
                }
            }
            masks.tested[group.index] = tested;
        }
    }

    // Visit samples that were significant before propagation.
    fn refine(&mut self, mq: &mut Coder<'_, '_>, unit: i16, masks: &mut Masks) {
        for group in Groups::new(self.w, self.h) {
            let mut pending = masks.significant[group.slot] & !masks.tested[group.index];
            while pending != 0 {
                let bit = pending.trailing_zeros() as usize;
                pending &= pending - 1;
                let idx = (group.top + bit % 4) * self.w + group.left + bit / 4;
                let cell = &mut self.cells[idx];
                let ctx = if cell.flags & REFINED != 0 {
                    16
                } else {
                    14 + usize::from(cell.flags & COUNTS != 0)
                };
                let update = i16::from(mq.bit(ctx)) * unit;
                cell.value += cell.value.signum() * update;
                cell.flags |= REFINED;
            }
        }
    }

    // Visit whatever propagation skipped. Four untouched samples with no
    // significant neighbors share one decision.
    fn cleanup(&mut self, mq: &mut Coder<'_, '_>, unit: i16, masks: &mut Masks) {
        for group in Groups::new(self.w, self.h) {
            let mut pending =
                group.valid & !masks.significant[group.slot] & !masks.tested[group.index];
            if pending == 0 {
                continue;
            }
            let mut near = masks.near(group.slot, group.pitch);
            while pending != 0 {
                let mut bit = pending.trailing_zeros() as usize;
                let run = bit.is_multiple_of(4) && (pending & !near) >> bit & 15 == 15;
                if run {
                    if !mq.bit(17) {
                        pending &= !(15 << bit);
                        continue;
                    }
                    bit += 2 * usize::from(mq.bit(18)) + usize::from(mq.bit(18));
                    pending &= u64::MAX << bit;
                }
                pending &= pending - 1;
                let (x, y) = (group.left + bit / 4, group.top + bit % 4);
                let idx = y * self.w + x;
                let flags = self.cells[idx].flags;
                if run || mq.bit(self.zero_context(flags)) {
                    self.reveal(mq, unit, (idx, x, y));
                    masks.significant[group.slot] |= 1 << bit;
                    near |= AHEAD[bit];
                }
            }
        }
    }

    fn zero_context(&self, flags: u16) -> usize {
        usize::from(self.contexts[usize::from(flags & COUNTS)])
    }

    #[expect(
        clippy::inline_always,
        reason = "An outlined call would spill the MQ interval on every new sample"
    )]
    #[inline(always)]
    fn reveal(&mut self, mq: &mut Coder<'_, '_>, unit: i16, (idx, x, y): (usize, usize, usize)) {
        let value = signed(self.cells[idx].flags, mq, unit);
        self.cells[idx].value = value;
        self.announce(idx, x, y, value < 0);
    }
}

// A group is sixteen columns of a four-row stripe, one bit per sample in scan
// order: the row is the low two bits of the index, the column the rest.
pub(super) const GROUP_COLUMNS: usize = 16;
pub(super) const STRIPE_ROWS: usize = 4;
pub(super) const TOP_ROW: u64 = 0x1111_1111_1111_1111;
const BOTTOM_ROW: u64 = TOP_ROW << 3;

// The header caps the nominal block at 4096 cells with sides of at least
// four, so a four-column block needs the most groups.
const MAX_GROUPS: usize = 256;
// One empty stripe above and below and one empty group between stripes let
// every group read its neighbors unconditionally.
const MAX_SLOTS: usize = 2 * (MAX_GROUPS + 2) + 1;

struct Group {
    index: usize,
    slot: usize,
    pitch: usize,
    left: usize,
    top: usize,
    valid: u64,
}

struct Groups {
    w: usize,
    h: usize,
    next: Group,
}
impl Groups {
    fn new(w: usize, h: usize) -> Self {
        let pitch = w.div_ceil(GROUP_COLUMNS) + 1;
        Self {
            w,
            h,
            next: Group {
                index: 0,
                slot: pitch + 1,
                pitch,
                left: 0,
                top: 0,
                valid: 0,
            },
        }
    }
}
impl Iterator for Groups {
    type Item = Group;
    fn next(&mut self) -> Option<Group> {
        let Group {
            index,
            slot,
            pitch,
            left,
            top,
            ..
        } = self.next;
        if top >= self.h {
            return None;
        }
        let rows = (self.h - top).min(STRIPE_ROWS);
        let columns = (self.w - left).min(GROUP_COLUMNS);
        let valid = (TOP_ROW * ((1 << rows) - 1)) & (u64::MAX >> (64 - 4 * columns));
        self.next.index += 1;
        self.next.slot += 1;
        self.next.left += GROUP_COLUMNS;
        if self.next.left >= self.w {
            self.next.left = 0;
            self.next.top += STRIPE_ROWS;
            self.next.slot += 1;
        }
        Some(Group {
            index,
            slot,
            pitch,
            left,
            top,
            valid,
        })
    }
}

pub(super) const fn widen(left: u64, center: u64, right: u64) -> u64 {
    center | center << 4 | center >> 4 | left >> 60 | right << 60
}
pub(super) const fn heighten(above: u64, center: u64, below: u64) -> u64 {
    center
        | (center << 1 & !TOP_ROW)
        | (center >> 1 & !BOTTOM_ROW)
        | (above >> 3 & TOP_ROW)
        | (below << 3 & BOTTOM_ROW)
}

// Neighbors of each sample within its group that come later in scan order.
pub(super) static AHEAD: [u64; 64] = {
    let mut table = [0; 64];
    let mut bit = 0;
    while bit < 64 {
        let near = heighten(0, widen(0, 1 << bit, 0), 0);
        table[bit] = near & (u64::MAX << bit) & !(1 << bit);
        bit += 1;
    }
    table
};

pub(super) struct Masks {
    significant: [u64; MAX_SLOTS],
    // Samples visited by the latest propagation pass.
    tested: [u64; MAX_GROUPS],
}
impl Masks {
    pub(super) const EMPTY: Self = Self {
        significant: [0; MAX_SLOTS],
        tested: [0; MAX_GROUPS],
    };

    // Clear the slots a block can read. Most blocks use a small fraction.
    fn reset(&mut self, w: usize, h: usize) {
        let columns = w.div_ceil(GROUP_COLUMNS);
        let stripes = h.div_ceil(STRIPE_ROWS);
        self.significant[..=(columns + 1) * (stripes + 2)].fill(0);
        self.tested[..columns * stripes].fill(0);
    }

    // Samples next to a significant one, plus the significant ones.
    #[expect(
        clippy::inline_always,
        reason = "Runs once per group and pass, from two call sites"
    )]
    #[inline(always)]
    fn near(&self, slot: usize, pitch: usize) -> u64 {
        let row = |slot: usize| {
            let s = &self.significant[slot - 1..][..3];
            widen(s[0], s[1], s[2])
        };
        heighten(row(slot - pitch), row(slot), row(slot + pitch))
    }
}

pub(super) fn decode(
    cells: &mut [Cell],
    masks: &mut Masks,
    size: (usize, usize),
    band: usize,
    data: &[u8],
    planes: usize,
    mut passes: usize,
) -> Result<(), Error> {
    debug_assert!((1..=15).contains(&planes));
    debug_assert_eq!(cells.len(), size.0 * size.1);
    let mut mq = Mq::new(data)?;
    cells.fill(Cell::default());
    masks.reset(size.0, size.1);
    let mut block = Block {
        cells,
        w: size.0,
        h: size.1,
        contexts: &CONTEXTS[band],
    };
    // The highest plane has no significant neighbors or previously coded samples.
    mq.pass(|mq| block.cleanup(mq, 1 << (planes - 1), masks))?;
    passes -= 1;
    for plane in (0..planes - 1).rev() {
        if passes == 0 {
            break;
        }
        let unit = 1 << plane;
        mq.pass(|mq| block.propagate(mq, unit, masks))?;
        if passes == 1 {
            break;
        }
        mq.pass(|mq| block.refine(mq, unit, masks))?;
        if passes == 2 {
            break;
        }
        mq.pass(|mq| block.cleanup(mq, unit, masks))?;
        passes -= 3;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn propagation_excludes_new_samples_from_refinement_and_zeroes_from_cleanup()
    -> Result<(), Error> {
        // Snapshots from the scalar neighborhood decoder at 330000c.
        let data = [
            0x02, 0x14, 0x67, 0x98, 0x22, 0x42, 0x86, 0x12, 0x98, 0x67, 0x12, 0x32, 0x45,
        ];
        let mut mq = Mq::new(&data)?;
        let mut cells = [Cell::default(); 15];
        let mut masks = Masks::EMPTY;
        let mut block = Block {
            cells: &mut cells,
            w: 3,
            h: 5,
            contexts: &CONTEXTS[0],
        };
        mq.pass(|mq| block.cleanup(mq, 8, &mut masks))?;
        assert_eq!(
            std::array::from_fn(|i| block.cells[i].value),
            [0, 0, -8, 0, 0, 0, 0, -8, 8, -8, -8, -8, 0, 0, 0]
        );
        mq.pass(|mq| block.propagate(mq, 4, &mut masks))?;
        assert_eq!(
            std::array::from_fn(|i| block.cells[i].value),
            [0, -4, -8, -4, -4, -4, -4, -8, 8, -8, -8, -8, 0, 4, 4]
        );
        mq.pass(|mq| block.refine(mq, 4, &mut masks))?;
        assert_eq!(
            std::array::from_fn(|i| block.cells[i].value),
            [0, -4, -12, -4, -4, -4, -4, -8, 8, -8, -8, -12, 0, 4, 4]
        );
        mq.pass(|mq| block.cleanup(mq, 4, &mut masks))?;
        assert_eq!(
            std::array::from_fn(|i| block.cells[i].value),
            [-4, -4, -12, -4, -4, -4, -4, -8, 8, -8, -8, -12, 0, 4, 4]
        );
        decode(&mut cells, &mut masks, (3, 5), 0, &data, 4, 10)?;
        assert_eq!(
            cells.map(|c| c.value),
            [-6, -6, -12, -7, -5, -4, -6, -8, 9, -10, -10, -13, 3, 4, 4]
        );
        Ok(())
    }

    #[test]
    fn diagonal_band_with_six_guard_bits_matches_scalar_decoder() -> Result<(), Error> {
        let mut masks = Masks::EMPTY;
        let mut cells = [Cell::default(); 15];
        decode(&mut cells, &mut masks, (3, 5), 3, &[0x02; 64], 15, 43)?;
        assert_eq!(
            cells.map(|c| c.value),
            [
                11104, 1795, 6848, -16160, -196, -23968, 5056, -23984, 24465, -23808, 23810,
                -24480, -11968, 11444, -16200
            ]
        );
        Ok(())
    }

    #[test]
    fn stripe_masks_cover_skinny_blocks_and_partial_groups() -> Result<(), Error> {
        // Stale masks from the previous shape must not leak.
        let mut masks = Masks {
            significant: [u64::MAX; MAX_SLOTS],
            tested: [u64::MAX; MAX_GROUPS],
        };
        for (w, h) in [(4, 1024), (1024, 4), (1, 1023), (17, 7), (15, 5)] {
            let mut cells = vec![Cell::default(); w * h];
            decode(&mut cells, &mut masks, (w, h), 0, &[0x55; 4096], 2, 4)?;
            for y in 0..h {
                for x in 0..w {
                    let mut expected = 0;
                    for j in y.saturating_sub(1)..=(y + 1).min(h - 1) {
                        for i in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                            let v = cells[j * w + i].value;
                            if v != 0 {
                                expected += match (i == x, j == y) {
                                    (false, true) => H + NEG_H * u16::from(v < 0),
                                    (true, false) => V + NEG_V * u16::from(v < 0),
                                    (false, false) => D,
                                    (true, true) => 0,
                                };
                            }
                        }
                    }
                    assert_eq!(cells[y * w + x].flags & !REFINED, expected);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn near_masks_match_a_sample_by_sample_search() {
        // Include the most groups, the widest block and partial edges.
        for (w, h) in [(4, 1024), (1024, 4), (64, 64), (1, 1), (17, 7), (33, 130)] {
            let mut seed = 0x9e37_79b9_u32;
            let set: Vec<bool> = (0..w * h)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    seed >> 28 == 0
                })
                .collect();
            let mut masks = Masks::EMPTY;
            let position = |group: &Group, bit: usize| (group.left + bit / 4, group.top + bit % 4);
            let mut visited = 0;
            for group in Groups::new(w, h) {
                assert!(group.index < MAX_GROUPS);
                visited += group.valid.count_ones() as usize;
                for bit in (0..64).filter(|bit| group.valid >> bit & 1 == 1) {
                    let (x, y) = position(&group, bit);
                    masks.significant[group.slot] |= u64::from(set[y * w + x]) << bit;
                }
            }
            assert_eq!(visited, w * h);
            for group in Groups::new(w, h) {
                let near = masks.near(group.slot, group.pitch);
                for bit in (0..64).filter(|bit| group.valid >> bit & 1 == 1) {
                    let (x, y) = position(&group, bit);
                    let expected = (y.saturating_sub(1)..=(y + 1).min(h - 1)).any(|j| {
                        (x.saturating_sub(1)..=(x + 1).min(w - 1)).any(|i| set[j * w + i])
                    });
                    assert_eq!(near >> bit & 1 == 1, expected, "{w}x{h} at ({x},{y})");
                }
            }
        }
    }

    #[test]
    fn ahead_lists_only_later_neighbors() {
        for (bit, &ahead) in AHEAD.iter().enumerate() {
            for other in 0..64_usize {
                let touching =
                    (bit / 4).abs_diff(other / 4) <= 1 && (bit % 4).abs_diff(other % 4) <= 1;
                assert_eq!(ahead >> other & 1 == 1, touching && other > bit);
            }
        }
    }
}
