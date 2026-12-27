// Per-pixel code: the MQ step must keep its registers in the row loop.
#![allow(clippy::inline_always)]

use super::{
    Error, MAX_SIDE, Size,
    arithmetic::{Decoder, transitions},
    buffer, byte,
};
use std::hint::select_unpredictable;

/// Bytes in the widest permitted row.
const MAX_STRIDE_BYTES: usize = (MAX_SIDE as usize).div_ceil(8);
/// Stands in for the rows above the first two.
static BLANK_ROW: [u8; MAX_STRIDE_BYTES] = [0; MAX_STRIDE_BYTES];

/// Runs of context pixels in the decoded row and the two rows above it, from
/// the least significant context bit up. The `ahead` counts are the pixels of
/// each run at or right of the pixel being decoded.
struct Shape {
    current: u32,
    above: u32,
    above_ahead: u32,
    top: u32,
    top_ahead: u32,
}

const SHAPES: [Shape; 4] = [
    Shape {
        current: 4,
        above: 7,
        above_ahead: 4,
        top: 5,
        top_ahead: 3,
    },
    Shape {
        current: 3,
        above: 6,
        above_ahead: 4,
        top: 4,
        top_ahead: 3,
    },
    Shape {
        current: 2,
        above: 5,
        above_ahead: 3,
        top: 3,
        top_ahead: 2,
    },
    Shape {
        current: 4,
        above: 6,
        above_ahead: 3,
        top: 0,
        top_ahead: 0,
    },
];

/// The decoded rows that a context can reach directly, nearest first.
struct Rows<'a> {
    above: &'a [u8],
    top: &'a [u8],
}

pub(super) struct Template {
    index: u8,
    offsets: [(i32, i32); 16],
    count: usize,
    typical: usize,
    pub(super) states: Vec<u8>,
}
impl Template {
    pub(super) fn read(data: &mut &[u8], index: u8, work: &mut super::Work) -> Result<Self, Error> {
        let mut offsets = [(0, 0); 16];
        let (count, typical, adaptive): (usize, usize, &[usize]) = match index {
            0 => (16, 0x9b25, &[4, 10, 11, 15]),
            1 => (13, 0x0795, &[3]),
            2 => (10, 0xe5, &[2]),
            _ => (10, 0x0195, &[4]),
        };
        let runs: &[(usize, i32, i32, usize)] = match index {
            0 => &[(0, -1, 0, 4), (5, 2, -1, 5), (12, 1, -2, 3)],
            1 => &[(0, -1, 0, 3), (4, 2, -1, 5), (9, 2, -2, 4)],
            2 => &[(0, -1, 0, 2), (3, 1, -1, 4), (7, 1, -2, 3)],
            _ => &[(0, -1, 0, 4), (5, 1, -1, 5)],
        };
        for &(start, x, y, n) in runs {
            for i in 0..n {
                offsets[start + i] = (x - i as i32, y);
            }
        }
        for &i in adaptive {
            let x = i32::from(byte(data)? as i8);
            let y = i32::from(byte(data)? as i8);
            if y > 0 || (y == 0 && x >= 0) {
                return Err(Error::Malformed);
            }
            offsets[i] = (x, y);
        }
        work.charge(1 << count)?;
        Ok(Self {
            index,
            offsets,
            count,
            typical,
            states: buffer(1 << count)?,
        })
    }
    pub(super) fn model(&self) -> (u8, [(i32, i32); 16]) {
        (self.index, self.offsets)
    }
    /// Whether every adaptive pixel extends its neighboring run.
    fn nominal(&self) -> bool {
        let expected: &[(usize, i32, i32)] = match self.index {
            0 => &[(4, 3, -1), (10, -3, -1), (11, 2, -2), (15, -2, -2)],
            1 => &[(3, 3, -1)],
            2 => &[(2, 2, -1)],
            _ => &[(4, 2, -1)],
        };
        expected.iter().all(|&(i, x, y)| self.offsets[i] == (x, y))
    }

    pub(super) fn bitmap(
        &mut self,
        d: &mut Decoder<'_>,
        size: Size,
        prediction: bool,
    ) -> Result<Vec<u8>, Error> {
        match self.index {
            0 => self.rows::<0, 16384>(d, size, prediction),
            1 => self.rows::<1, 2048>(d, size, prediction),
            2 => self.rows::<2, 256>(d, size, prediction),
            _ => self.rows::<3, 256>(d, size, prediction),
        }
    }

    fn rows<const INDEX: usize, const GROUPS: usize>(
        &mut self,
        d: &mut Decoder<'_>,
        size: Size,
        prediction: bool,
    ) -> Result<Vec<u8>, Error> {
        debug_assert!(size.width > 0 && size.width <= MAX_SIDE);
        let mut output = buffer(size.bytes())?;
        let stride = size.stride();
        let nominal = self.nominal();
        let (groups, _) = self.states.as_chunks_mut::<4>();
        let states: &mut [[u8; 4]; GROUPS] = groups.try_into().map_err(|_| Error::Malformed)?;
        let mut copy = false;
        for y in 0..size.height as usize {
            if prediction {
                copy ^= d.bit(&mut states[self.typical / 4][self.typical % 4]) != 0;
            }
            let (done, rest) = output.split_at_mut(y * stride);
            let row = &mut rest[..stride];
            let above = done
                .rchunks_exact(stride)
                .next()
                .unwrap_or(&BLANK_ROW[..stride]);
            if copy {
                row.copy_from_slice(above);
                continue;
            }
            let top = done
                .rchunks_exact(stride)
                .nth(1)
                .unwrap_or(&BLANK_ROW[..stride]);
            if nominal {
                decode_row::<INDEX, GROUPS>(d, states, &Rows { above, top }, row, size.width);
            } else {
                adaptive_row(
                    d,
                    states.as_flattened_mut(),
                    &self.offsets[..self.count],
                    done,
                    row,
                    size.width,
                );
            }
        }
        Ok(output)
    }
}

/// Decoding position within a row.
///
/// Contexts sharing all but their two latest pixels form a group. The group
/// for a pixel loads two pixels early and its transitions one pixel early, so
/// their latency is hidden without a branch on any decoded pixel.
struct Cursor<'a, 'b, const GROUPS: usize> {
    decoder: Decoder<'a>,
    states: &'b mut [[u8; 4]; GROUPS],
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

impl<const GROUPS: usize> Cursor<'_, '_, GROUPS> {
    #[inline(always)]
    fn load(&self, group: usize) -> u32 {
        u32::from_le_bytes(self.states[group % GROUPS])
    }

    /// Transitions of the next pixel after a white and a black one.
    #[inline(always)]
    fn candidates(&self) -> (u64, u64) {
        let pair = self.states_next >> (16 * (self.history & 1));
        (transitions(pair as u8), transitions((pair >> 8) as u8))
    }

    /// Decodes one pixel. `rows` holds the group bits from the rows above for
    /// two pixels ahead, and `carried` masks the decoded pixels in a group.
    #[inline(always)]
    fn step(&mut self, carried: u32, rows: usize) {
        let (mut white, mut black) = self.candidates();
        let group_last = rows | (self.history & carried) as usize;
        let mut states_last = self.load(group_last);
        let (pixel, next) = self.decoder.decide(self.entry);
        let slot = (self.history & 3) as usize;
        if self.group != self.group_next && self.group != group_last {
            self.states[self.group % GROUPS][slot] = next;
        } else if next != (self.entry >> 16) as u8 {
            // The states loaded early include the one that just changed.
            self.states[self.group % GROUPS][slot] = next;
            self.states_next = self.load(self.group_next);
            states_last = self.load(group_last);
            (white, black) = self.candidates();
        }
        self.entry = select_unpredictable(pixel != 0, black, white);
        self.history = (self.history << 1) | u32::from(pixel);
        self.group = self.group_next;
        self.group_next = group_last;
        self.states_next = states_last;
    }
}

/// Row pixels in any context of one byte, in the three-byte row windows: from
/// three pixels before the byte to four after it.
const CONTEXT_REACH: u32 = 0x7_fff8;

/// Decodes one row whose adaptive pixels extend the fixed runs.
fn decode_row<const INDEX: usize, const GROUPS: usize>(
    d: &mut Decoder<'_>,
    states: &mut [[u8; 4]; GROUPS],
    rows: &Rows<'_>,
    row: &mut [u8],
    width: u32,
) {
    let shape = const { &SHAPES[INDEX] };
    let carried = const { (1 << (SHAPES[INDEX].current - 2)) - 1 };
    let stride = row.len();
    let (above, top) = (&rows.above[..stride], &rows.top[..stride]);
    // Three bytes of each row, with the byte being decoded in the middle.
    let mut above_bits = u32::from(above[0]);
    let mut top_bits = u32::from(top[0]);
    // Group bits from the rows above for a pixel of the middle byte.
    let group = |above_bits: u32, top_bits: u32, x: u32| {
        let above = (above_bits >> (16 - shape.above_ahead - x)) & ((1 << shape.above) - 1);
        let top = (top_bits >> (16 - shape.top_ahead - x)) & ((1 << shape.top) - 1);
        ((above << (shape.current - 2)) | (top << (shape.current - 2 + shape.above))) as usize
    };
    let first = group(above_bits << 8, top_bits << 8, 0);
    let second = group(above_bits << 8, top_bits << 8, 1);
    let mut cursor = Cursor {
        decoder: d.clone(),
        entry: transitions(states[first % GROUPS][0]),
        group: first,
        group_next: second,
        states_next: u32::from_le_bytes(states[second % GROUPS]),
        states,
        history: 0,
    };
    let full = (width / 8) as usize;
    for (index, target) in row.iter_mut().enumerate() {
        let follow = |r: &[u8]| r.get(index + 1).map_or(0, |&b| u32::from(b));
        above_bits = (above_bits << 8) | follow(above);
        top_bits = (top_bits << 8) | follow(top);
        let rows = |x: u32| group(above_bits, top_bits, x + 2);
        if index < full {
            if (above_bits | top_bits) & CONTEXT_REACH | cursor.history & 15 == 0
                && cursor.entry & 0x1_0000 == 0
                && cursor.decoder.run(cursor.entry, 8)
            {
                continue;
            }
            cursor.step(carried, rows(0));
            cursor.step(carried, rows(1));
            cursor.step(carried, rows(2));
            cursor.step(carried, rows(3));
            cursor.step(carried, rows(4));
            cursor.step(carried, rows(5));
            cursor.step(carried, rows(6));
            cursor.step(carried, rows(7));
            *target = cursor.history as u8;
        } else {
            for x in 0..width % 8 {
                cursor.step(carried, rows(x));
            }
            *target = (cursor.history << (8 - width % 8)) as u8;
        }
    }
    *d = cursor.decoder;
}

/// Decodes one row by gathering every context pixel separately.
fn adaptive_row(
    d: &mut Decoder<'_>,
    states: &mut [u8],
    offsets: &[(i32, i32)],
    done: &[u8],
    row: &mut [u8],
    width: u32,
) {
    let stride = row.len();
    let y = done.len() / stride;
    for x in 0..width as usize {
        let mut context = 0;
        for (i, &(dx, dy)) in offsets.iter().enumerate() {
            let column = (x as i32 + dx) as usize;
            let line = (y as i32 + dy) as usize;
            if column < width as usize && line <= y {
                let byte = if line == y {
                    row[column / 8]
                } else {
                    done[line * stride + column / 8]
                };
                context |= usize::from((byte >> (7 - column % 8)) & 1) << i;
            }
        }
        row[x / 8] |= d.bit(&mut states[context]) << (7 - x % 8);
    }
}

pub(super) fn decode(
    mut data: &[u8],
    size: Size,
    flags: u8,
    work: &mut super::Work,
) -> Result<Vec<u8>, Error> {
    if flags & 0xf0 != 0 {
        return Err(Error::Unsupported);
    }
    if data.len() < if flags & 6 == 0 { 8 } else { 2 } {
        return Err(Error::Unsupported);
    }
    let mut template = Template::read(&mut data, (flags >> 1) & 3, work)?;
    let mut d = Decoder::new(data)?;
    let output = template.bitmap(&mut d, size, flags & 8 != 0)?;
    d.finish()?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Work;

    // Rows decoded by the fast path must match gathering each context pixel.
    #[test]
    fn rows_match_gathered_contexts() -> Result<(), Error> {
        let mut seed = 0x2ac5_8361_u32;
        for index in 0..4_u8 {
            for width in (1..=40).chain([63, 64, 65, 255, 256, 257]) {
                let mut data = Vec::new();
                while data.len() < 600 {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    // Vary the density, and bound bytes after 0xff below markers.
                    let byte = if seed & 0x300 == 0 {
                        0
                    } else {
                        (seed >> 24) as u8
                    };
                    let stuffed = data.last() == Some(&255);
                    data.push(if stuffed { byte % 144 } else { byte });
                }
                data.extend([0, 255, 172]);
                let mut pixels: &[u8] = match index {
                    0 => &[3, 255, 253, 255, 2, 254, 254, 254],
                    1 => &[3, 255],
                    _ => &[2, 255],
                };
                let mut work = Work {
                    bytes: 0,
                    limit: 1 << 20,
                    pixels: 0,
                };
                let mut template = Template::read(&mut pixels, index, &mut work)?;
                assert!(template.nominal());
                let size = Size { width, height: 24 };
                let mut decoder = Decoder::new(&data)?;
                let mut states = template.states.clone();
                let mut expected = vec![0; size.bytes()];
                let mut slow = decoder.clone();
                for y in 0..24 {
                    let (done, rest) = expected.split_at_mut(y * size.stride());
                    let row = &mut rest[..size.stride()];
                    let offsets = &template.offsets[..template.count];
                    adaptive_row(&mut slow, &mut states, offsets, done, row, width);
                }
                let actual = template.bitmap(&mut decoder, size, false)?;
                assert_eq!(actual, expected, "template {index} width {width}");
                assert_eq!(template.states, states, "template {index} width {width}");
            }
        }
        Ok(())
    }
}
