//! Packed bilevel images and their word-wise combination.

use super::{Budget, Error};

/// Bits handled at a time.
const WORD_BITS: i64 = 64;
/// Bytes added to a growing bitmap at a time, or one row if that is larger.
const GROWTH_BYTES: usize = 4096;

/// Eight bytes at `at` as a big-endian word, zero extended past the end.
#[inline]
pub(super) fn load(data: &[u8], at: usize) -> u64 {
    match data.get(at..at + 8) {
        Some(&[a, b, c, d, e, f, g, h]) => u64::from_be_bytes([a, b, c, d, e, f, g, h]),
        _ => load_tail(data, at),
    }
}

#[inline(never)]
fn load_tail(data: &[u8], at: usize) -> u64 {
    let rest = data.get(at..).unwrap_or_default();
    let mut bytes = [0; 8];
    for (to, &from) in bytes.iter_mut().zip(rest) {
        *to = from;
    }
    u64::from_be_bytes(bytes)
}

/// The 64 bits from bit `at` of a row, zero outside of it.
#[inline]
pub(super) fn bits_at(row: &[u8], at: i64) -> u64 {
    if at >= 0 {
        let index = (at / 8) as usize;
        let shift = (at % 8) as u32;
        let word = load(row, index);
        if shift == 0 {
            return word;
        }
        let next = row.get(index + 8).map_or(0, |&b| u64::from(b));
        (word << shift) | (next >> (8 - shift))
    } else if at > -WORD_BITS {
        load(row, 0) >> -at
    } else {
        0
    }
}

/// Writes `source` into `target`, where bit `x` becomes source bit `x + dx`.
/// Bits outside the source are zero.
pub(super) fn align(target: &mut [u8], source: &[u8], dx: i64) {
    if dx == 0 && target.len() == source.len() {
        target.copy_from_slice(source);
        return;
    }
    let mut at = dx;
    for bytes in target.chunks_mut(8) {
        let word = bits_at(source, at).to_be_bytes();
        bytes.copy_from_slice(&word[..bytes.len()]);
        at += WORD_BITS;
    }
}

/// How a bitmap changes the one under it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Operator {
    Or,
    And,
    Xor,
    Xnor,
    Replace,
}

impl Operator {
    /// Codes above 4 are undefined. They replace, like 4.
    pub(super) fn new(code: u8) -> Self {
        match code {
            0 => Self::Or,
            1 => Self::And,
            2 => Self::Xor,
            3 => Self::Xnor,
            _ => Self::Replace,
        }
    }
}

/// Borrowed rows, MSB first, with zero padding after each row.
#[derive(Clone, Copy)]
pub(super) struct View<'a> {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) data: &'a [u8],
}

pub(super) fn stride(width: u32) -> usize {
    width.div_ceil(8) as usize
}

/// Bytes in the rows of a bitmap.
pub(super) fn size(width: u32, height: u32) -> Result<usize, Error> {
    stride(width)
        .checked_mul(height as usize)
        .ok_or(Error::Limit)
}

impl<'a> View<'a> {
    pub(super) fn new(width: u32, height: u32, data: &'a [u8]) -> Self {
        assert_eq!(data.len(), stride(width) * height as usize);
        Self {
            width,
            height,
            data,
        }
    }

    /// The row at `y`, or none outside of the bitmap.
    pub(super) fn row(&self, y: i64) -> &'a [u8] {
        if (0..i64::from(self.height)).contains(&y) {
            let stride = stride(self.width);
            &self.data[y as usize * stride..][..stride]
        } else {
            &[]
        }
    }
}

/// An owned bitmap of a fixed size.
#[derive(Default)]
pub(super) struct Bitmap {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) data: Vec<u8>,
}

impl Bitmap {
    /// A bitmap of one color. Its bytes are charged until released.
    pub(super) fn new(
        width: u32,
        height: u32,
        black: bool,
        budget: &mut Budget,
    ) -> Result<Self, Error> {
        let bytes = size(width, height)?;
        budget.allocate(bytes)?;
        budget.spend(bytes as u64 / 64)?;
        let mut data = Vec::new();
        data.try_reserve_exact(bytes).map_err(|_| Error::Limit)?;
        data.resize(bytes, if black { 0xff } else { 0 });
        let mut bitmap = Self {
            width,
            height,
            data,
        };
        if black {
            bitmap.clear_padding();
        }
        Ok(bitmap)
    }

    /// A white bitmap whose bytes are charged already.
    pub(super) fn blank(width: u32, height: u32, budget: &mut Budget) -> Result<Self, Error> {
        budget.release(size(width, height)?);
        Self::new(width, height, false, budget)
    }

    /// Takes rows that may end before the declared height.
    pub(super) fn from_rows(width: u32, data: Vec<u8>) -> Self {
        let stride = stride(width).max(1);
        assert!(data.len().is_multiple_of(stride));
        Self {
            width,
            height: (data.len() / stride) as u32,
            data,
        }
    }

    pub(super) fn view(&self) -> View<'_> {
        View::new(self.width, self.height, &self.data)
    }

    pub(super) fn clear_padding(&mut self) {
        let stride = stride(self.width);
        if !self.width.is_multiple_of(8) {
            for row in self.data.chunks_exact_mut(stride) {
                row[stride - 1] &= 0xff << (8 - self.width % 8);
            }
        }
    }

    /// Combines `source` with this bitmap at a signed position, clipped.
    /// Returns about how many words were changed.
    pub(super) fn combine(&mut self, source: View<'_>, x: i64, y: i64, operator: Operator) -> u64 {
        match operator {
            Operator::Or => self.merge(source, x, y, |old, new, _| old | new),
            Operator::And => self.merge(source, x, y, |old, new, mask| old & (new | !mask)),
            Operator::Xor => self.merge(source, x, y, |old, new, _| old ^ new),
            Operator::Xnor => self.merge(source, x, y, |old, new, mask| old ^ new ^ mask),
            Operator::Replace => self.merge(source, x, y, |old, new, mask| old & !mask | new),
        }
    }

    /// `apply` gets the old word, the masked new bits and their mask, and
    /// must keep the bits outside the mask.
    #[inline]
    fn merge(
        &mut self,
        source: View<'_>,
        x: i64,
        y: i64,
        apply: impl Fn(u64, u64, u64) -> u64 + Copy,
    ) -> u64 {
        let left = x.max(0);
        let right = x.saturating_add(source.width.into()).min(self.width.into());
        let top = y.max(0);
        let bottom = y
            .saturating_add(source.height.into())
            .min(self.height.into());
        if left >= right || top >= bottom {
            return 0;
        }
        let from_stride = stride(source.width);
        let to_stride = stride(self.width);
        let width = right - left;
        let shift = (left % 8) as u32;
        let rows = (bottom - top) as usize;
        let mut from = (top - y) as usize * from_stride;
        let mut to = top as usize * to_stride + (left / 8) as usize;
        if left == x && width + i64::from(shift) <= WORD_BITS {
            // Most symbols fit in one word per row.
            let mask = u64::MAX << (WORD_BITS - width) >> shift;
            for _ in 0..rows {
                let new = (load(source.data, from) >> shift) & mask;
                update(&mut self.data, to, mask, |old| apply(old, new, mask));
                from += from_stride;
                to += to_stride;
            }
            return rows as u64;
        }
        let skipped = left - x;
        let end = width + i64::from(shift);
        // Whole words of aligned rows, as in regions as wide as the page.
        let aligned = if shift == 0 && skipped == 0 {
            (width / WORD_BITS) as usize
        } else {
            0
        };
        for _ in 0..rows {
            let row = &source.data[from..from + from_stride];
            let (words, _) = row[..aligned * 8].as_chunks::<8>();
            let (targets, _) = self.data[to..to + aligned * 8].as_chunks_mut::<8>();
            for (target, &new) in targets.iter_mut().zip(words) {
                let old = u64::from_be_bytes(*target);
                *target = apply(old, u64::from_be_bytes(new), u64::MAX).to_be_bytes();
            }
            let mut at = aligned as i64 * WORD_BITS;
            let mut mask = u64::MAX >> shift;
            let mut target = to + aligned * 8;
            while at < end {
                if end - at < WORD_BITS {
                    mask &= u64::MAX << (WORD_BITS - (end - at));
                }
                let new = if at == 0 {
                    bits_at(row, skipped) >> shift
                } else {
                    bits_at(row, skipped - i64::from(shift) + at)
                } & mask;
                update(&mut self.data, target, mask, |old| apply(old, new, mask));
                mask = u64::MAX;
                target += 8;
                at += WORD_BITS;
            }
            from += from_stride;
            to += to_stride;
        }
        rows as u64 * (1 + end as u64 / WORD_BITS as u64)
    }
}

/// Changes the word at `at`. Only bits of `mask` may change, and none of them
/// lies past the end of the data.
#[inline]
fn update(data: &mut [u8], at: usize, mask: u64, apply: impl Fn(u64) -> u64) {
    if let Some(bytes) = data.get_mut(at..at + 8).and_then(|s| s.first_chunk_mut()) {
        *bytes = apply(u64::from_be_bytes(*bytes)).to_be_bytes();
    } else {
        debug_assert!(at < data.len());
        let old = load(data, at);
        let new = apply(old) & mask | old & !mask;
        for (to, from) in data[at..].iter_mut().zip(new.to_be_bytes()) {
            *to = from;
        }
    }
}

/// Appends blank rows to `out` until row `y` of a bitmap that starts at
/// `base` exists. Storage is reserved up front but filled as rows arrive.
#[inline]
pub(super) fn grow(out: &mut Vec<u8>, base: usize, y: u32, stride: usize, total: usize) {
    let end = (y as usize + 1) * stride;
    debug_assert!(end <= total);
    if out.len() - base < end {
        let bytes = (out.len() - base + stride.max(GROWTH_BYTES)).min(total);
        out.resize(base + bytes, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(row: &[u8], x: usize) -> bool {
        row[x / 8] & (128 >> (x % 8)) != 0
    }

    fn noise(seed: &mut u32, width: u32, height: u32) -> Bitmap {
        let data = (0..stride(width) * height as usize)
            .map(|_| {
                *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (*seed >> 24) as u8
            })
            .collect();
        let mut bitmap = Bitmap {
            width,
            height,
            data,
        };
        bitmap.clear_padding();
        bitmap
    }

    #[test]
    fn combination_matches_pixels_at_every_clip() {
        let mut seed = 0x2ac5_8361;
        for region_width in [1, 21, 64, 150] {
            let background = noise(&mut seed, region_width, 5);
            for width in [1, 7, 8, 9, 33, 57, 63, 64, 65, 129, 200] {
                let source = noise(&mut seed, width, 3);
                for code in 0..5 {
                    for (x, y) in (-210..=160).flat_map(|x| [(x, -1), (x, 0), (x, 3)]) {
                        let mut actual = Bitmap {
                            width: region_width,
                            height: 5,
                            data: background.data.clone(),
                        };
                        actual.combine(source.view(), x, y, Operator::new(code));
                        for row in 0..5 {
                            for column in 0..region_width.next_multiple_of(8) as usize {
                                let old = pixel(background.view().row(row), column);
                                let i = column as i64 - x;
                                let j = row - y;
                                let inside = column < region_width as usize
                                    && (0..i64::from(width)).contains(&i)
                                    && (0..3).contains(&j);
                                let expected = if inside {
                                    let new = pixel(source.view().row(j), i as usize);
                                    [old | new, old & new, old ^ new, old == new, new]
                                        [code as usize]
                                } else {
                                    old
                                };
                                assert_eq!(
                                    pixel(actual.view().row(row), column),
                                    expected,
                                    "{region_width} {width} {code} {x} {y}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn far_positions_are_clipped() {
        let mut seed = 1;
        let source = noise(&mut seed, 16, 1);
        let mut target = noise(&mut seed, 64, 4);
        let before = target.data.clone();
        for x in [i64::MIN, -16, 64, (1 << 31) - 8, i64::MAX] {
            target.combine(source.view(), x, 0, Operator::Replace);
            target.combine(source.view(), 0, x, Operator::Replace);
        }
        assert_eq!(target.data, before);
    }

    #[test]
    fn aligned_rows_match_pixels() {
        let mut seed = 9;
        for width in [1_u32, 8, 63, 64, 65, 200] {
            let source = noise(&mut seed, width, 1);
            for dx in -140_i64..=140 {
                let mut target = vec![0xff; stride(width)];
                align(&mut target, &source.data, dx);
                for x in 0..target.len() * 8 {
                    let from = x as i64 + dx;
                    let expected =
                        (0..i64::from(width)).contains(&from) && pixel(&source.data, from as usize);
                    assert_eq!(pixel(&target, x), expected, "{width} {dx} {x}");
                }
            }
        }
    }
}
