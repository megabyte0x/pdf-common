//! Pattern dictionaries and halftone regions (T.88 §6.6, §6.7, Annex C).

use super::{
    Budget, Error, MmrRegion,
    bitmap::{self, Bitmap, Operator, View},
    byte, decode_mmr,
    generic::{self, Region, Template},
    mq::Decoder,
    short, word,
};

/// Patterns of one dictionary, so that a gray value has at most 16 bits.
const MAX_PATTERNS: u32 = 1 << 16;
/// Work units of a grid cell besides the pixels of its pattern.
const CELL_COST: u64 = 4;
/// Work units of a grid row besides its cells.
const ROW_COST: u64 = 16;

/// Patterns of one size, stored one after another.
pub(super) struct Patterns {
    width: u32,
    height: u32,
    count: u32,
    data: Vec<u8>,
}

impl Patterns {
    pub(super) fn bytes(&self) -> usize {
        self.data.len()
    }

    fn view(&self, index: u32) -> View<'_> {
        let bytes = bitmap::stride(self.width) * self.height as usize;
        let index = index.min(self.count - 1) as usize;
        View::new(
            self.width,
            self.height,
            &self.data[index * bytes..][..bytes],
        )
    }

    /// Decodes a pattern dictionary segment.
    pub(super) fn segment(
        mut data: &[u8],
        budget: &mut Budget,
    ) -> Result<(Self, Option<Error>), Error> {
        let flags = byte(&mut data)?;
        let width = u32::from(byte(&mut data)?);
        let height = u32::from(byte(&mut data)?);
        let largest = word(&mut data)?;
        if width == 0 || height == 0 {
            return Err(Error::Malformed);
        }
        if largest >= MAX_PATTERNS {
            return Err(Error::Limit);
        }
        let count = largest + 1;
        // All patterns are coded side by side in one bitmap.
        let total = count * width;
        let (sheet, error) = if flags & 1 != 0 {
            let region = MmrRegion {
                width: total,
                height,
            };
            let (sheet, _) = decode_mmr(data, region, budget)?;
            let complete = sheet.height == height;
            (sheet, (!complete).then_some(Error::Malformed))
        } else {
            // A pattern wider than 128 pixels wraps the coordinate, as in
            // the segment header of a generic region.
            let first = ((width as u8).wrapping_neg() as i8, 0);
            let template = Template::halftone(flags >> 1 & 3, first);
            let region = Region {
                width: total,
                height,
                typical: false,
                skip: None,
            };
            let mut d = Decoder::new(data);
            let mut contexts = vec![0; template.contexts()];
            budget.check(bitmap::size(total, height)?)?;
            let mut rows = Vec::new();
            let result =
                generic::decode(&mut d, &mut contexts, &template, region, &mut rows, budget);
            (Bitmap::from_rows(total, rows), result.err())
        };
        if sheet.height == 0 {
            return Err(error.unwrap_or(Error::Malformed));
        }
        let stride = bitmap::stride(width);
        let bytes = stride * height as usize;
        budget.check(bytes * count as usize)?;
        budget.spend(u64::from(count) * u64::from(height) * 2)?;
        let mut patterns = Vec::new();
        patterns
            .try_reserve_exact(bytes * count as usize)
            .map_err(|_| Error::Limit)?;
        patterns.resize(bytes * count as usize, 0);
        for (index, pattern) in (0..).zip(patterns.chunks_exact_mut(bytes)) {
            for (y, row) in (0..).zip(pattern.chunks_exact_mut(stride)) {
                bitmap::align(row, sheet.view().row(y), index * i64::from(width));
                row[stride - 1] &= 0xff << (stride as u32 * 8 - width);
            }
        }
        let patterns = Self {
            width,
            height,
            count,
            data: patterns,
        };
        Ok((patterns, error))
    }
}

/// The grid of a halftone region, in 1/256 pixels.
struct Grid {
    width: u32,
    height: u32,
    x: i64,
    y: i64,
    dx: i64,
    dy: i64,
}

impl Grid {
    /// Position of the pattern in a column and row of the grid.
    fn position(&self, column: u32, row: u32) -> (i64, i64) {
        let (column, row) = (i64::from(column), i64::from(row));
        // Factors have 32 and 16 bits, so nothing overflows.
        let x = self.x + row * self.dy + column * self.dx;
        let y = self.y + row * self.dx - column * self.dy;
        (x >> 8, y >> 8)
    }

    /// Marks the cells whose pattern lies outside the region.
    fn skipped(
        &self,
        patterns: &Patterns,
        out: &Bitmap,
        budget: &mut Budget,
    ) -> Result<Bitmap, Error> {
        let mut skip = Bitmap::new(self.width, self.height, false, budget)?;
        let stride = bitmap::stride(self.width);
        budget.spend(u64::from(self.width) * u64::from(self.height))?;
        for (row, cells) in (0..).zip(skip.data.chunks_exact_mut(stride)) {
            for column in 0..self.width {
                let (x, y) = self.position(column, row);
                let outside = x + i64::from(patterns.width) <= 0
                    || x >= i64::from(out.width)
                    || y + i64::from(patterns.height) <= 0
                    || y >= i64::from(out.height);
                cells[column as usize / 8] |= u8::from(outside) << (7 - column % 8);
            }
        }
        Ok(skip)
    }
}

/// Decodes the halftone in `data` into `out`, which has the size of the
/// region. After an error, `out` has what could be drawn.
pub(super) fn decode(
    mut data: &[u8],
    patterns: &Patterns,
    out: &mut Bitmap,
    budget: &mut Budget,
) -> Result<(), Error> {
    let flags = byte(&mut data)?;
    let grid = Grid {
        width: word(&mut data)?,
        height: word(&mut data)?,
        x: i64::from(word(&mut data)? as i32),
        y: i64::from(word(&mut data)? as i32),
        dx: i64::from(short(&mut data)?),
        dy: i64::from(short(&mut data)?),
    };
    let operator = Operator::new(flags >> 4 & 7);
    if flags & 0x80 != 0 {
        out.data.fill(0xff);
        out.clear_padding();
    }
    if grid.width == 0 || grid.height == 0 {
        return Ok(());
    }
    if grid.width > super::MAX_SIDE {
        return Err(Error::Limit);
    }
    let mut result = Ok(());
    let planes = gray_planes(data, flags, &grid, patterns, out, budget, &mut result)?;
    let complete = result.is_ok();
    let stride = bitmap::stride(grid.width);
    let mut values = Vec::new();
    values
        .try_reserve_exact(stride * 8)
        .map_err(|_| Error::Limit)?;
    for row in 0..grid.height {
        // Rows that no plane reached stay blank.
        if !complete && planes.iter().all(|plane| row >= plane.height) {
            break;
        }
        budget.spend(ROW_COST + u64::from(grid.width) * CELL_COST)?;
        values.clear();
        values.resize(stride * 8, 0_u16);
        // The highest plane comes first. Each lower one is coded as its
        // difference from the plane above it.
        for plane in &planes {
            let plane = plane.view().row(row.into());
            for (index, cells) in values.as_chunks_mut::<8>().0.iter_mut().enumerate() {
                let bits = plane.get(index).copied().unwrap_or(0);
                for (x, cell) in cells.iter_mut().enumerate() {
                    let bit = u16::from(bits >> (7 - x)) & 1;
                    *cell = (*cell << 1) | (bit ^ (*cell & 1));
                }
            }
        }
        for (column, &value) in (0..grid.width).zip(&values) {
            let (x, y) = grid.position(column, row);
            let words = out.combine(patterns.view(value.into()), x, y, operator);
            budget.spend(words)?;
        }
    }
    for plane in planes {
        budget.release(plane.data.len());
    }
    result
}

/// Decodes the bit planes of the gray values, highest first. An error goes to
/// `result` unless there is no plane at all.
fn gray_planes(
    data: &[u8],
    flags: u8,
    grid: &Grid,
    patterns: &Patterns,
    out: &Bitmap,
    budget: &mut Budget,
    result: &mut Result<(), Error>,
) -> Result<Vec<Bitmap>, Error> {
    let bits = patterns.count.next_power_of_two().trailing_zeros();
    let bytes = bitmap::size(grid.width, grid.height)?;
    let mut planes = Vec::new();
    if flags & 1 != 0 {
        let mut rest = data;
        for _ in 0..bits {
            let region = MmrRegion {
                width: grid.width,
                height: grid.height,
            };
            let (plane, used) = decode_mmr(rest, region, budget)?;
            rest = rest.get(used..).unwrap_or_default();
            let complete = plane.height == grid.height;
            budget.allocate(plane.data.len())?;
            planes.push(plane);
            if !complete {
                *result = Err(Error::Malformed);
                break;
            }
        }
        // Planes that are missing count as zero differences.
        planes.resize_with(bits as usize, Bitmap::default);
        return Ok(planes);
    }
    let index = flags >> 1 & 3;
    let template = Template::halftone(index, (if index <= 1 { 3 } else { 2 }, -1));
    let skip = if flags & 8 != 0 {
        Some(grid.skipped(patterns, out, budget)?)
    } else {
        None
    };
    let region = Region {
        width: grid.width,
        height: grid.height,
        typical: false,
        skip: skip.as_ref().map(Bitmap::view),
    };
    let mut d = Decoder::new(data);
    let mut contexts = vec![0; template.contexts()];
    for _ in 0..bits {
        budget.allocate(bytes)?;
        let mut rows = Vec::new();
        *result = generic::decode(&mut d, &mut contexts, &template, region, &mut rows, budget);
        planes.push(Bitmap::from_rows(grid.width, rows));
        if result.is_err() {
            break;
        }
    }
    planes.resize_with(bits as usize, Bitmap::default);
    if let Some(skip) = skip {
        budget.release(skip.data.len());
    }
    Ok(planes)
}
