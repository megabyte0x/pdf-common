//! Generic refinement region decoding (T.88 §6.3).

use super::{
    Budget, Error, Offset,
    bitmap::{View, align, grow, size, stride},
    mq::Decoder,
};

/// Contexts of the larger template, enough for both.
pub(super) const CONTEXTS: usize = 1 << 13;
/// Work units of a row besides its pixels.
const ROW_COST: u64 = 24;

/// A refinement template with its adaptive pixels.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Template {
    small: bool,
    /// In the bitmap being decoded.
    current: Offset,
    /// In the reference bitmap.
    reference: Offset,
}

impl Template {
    /// Template 1 has no adaptive pixels.
    pub(super) const SMALL: Self = Self {
        small: true,
        current: (-1, -1),
        reference: (-1, -1),
    };

    /// Reads the adaptive pixels of a segment header.
    pub(super) fn read(data: &mut &[u8], small: bool) -> Result<Self, Error> {
        if small {
            return Ok(Self::SMALL);
        }
        Ok(Self {
            small,
            current: super::offset(data)?,
            reference: super::offset(data)?,
        })
    }
}

/// Size and reference of a refinement.
#[derive(Clone, Copy)]
pub(super) struct Refinement<'a> {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) reference: View<'a>,
    /// Position of the reference in the decoded bitmap.
    pub(super) dx: i64,
    pub(super) dy: i64,
    /// Pixels with a uniform reference may be left out.
    pub(super) typical: bool,
}

/// Rows aligned with the row being decoded.
#[derive(Clone, Copy)]
struct Rows<'a> {
    /// The previous decoded row.
    previous: &'a [u8],
    /// Reference rows before, at and after the current one, from eight pixels
    /// left of the decoded bitmap to eight pixels right of it. The reference
    /// can go on there.
    before: &'a [u8],
    middle: &'a [u8],
    after: &'a [u8],
    /// Rows of the adaptive pixels, the first unused if it is in the current
    /// row.
    adaptive: &'a [u8],
    adaptive_reference: &'a [u8],
}

/// Decodes a refined bitmap and appends its rows to `out`. After an error,
/// `out` ends with the complete rows before it.
pub(super) fn decode(
    d: &mut Decoder<'_>,
    contexts: &mut [u8],
    template: Template,
    region: Refinement<'_>,
    out: &mut Vec<u8>,
    budget: &mut Budget,
) -> Result<(), Error> {
    let contexts: &mut [u8; CONTEXTS] = contexts.try_into().map_err(|_| Error::Malformed)?;
    let Refinement {
        width,
        height,
        reference,
        dx,
        dy,
        typical,
    } = region;
    let total = size(width, height)?;
    if total == 0 {
        return Ok(());
    }
    let stride = stride(width);
    let base = out.len();
    out.try_reserve(total).map_err(|_| Error::Limit)?;
    // Three wide rows, three plain ones and room for rounding.
    let wide = stride + 2;
    let bytes = wide.checked_mul(6).ok_or(Error::Limit)?;
    budget.spend(bytes as u64 / 8)?;
    let mut scratch = Vec::new();
    scratch.try_reserve_exact(bytes).map_err(|_| Error::Limit)?;
    scratch.resize(bytes, 0);
    let (blank, scratch) = scratch.split_at_mut(stride);
    let (mut before, scratch) = scratch.split_at_mut(wide);
    let (mut middle, scratch) = scratch.split_at_mut(wide);
    let (mut after, scratch) = scratch.split_at_mut(wide);
    let (adaptive, adaptive_reference) = scratch.split_at_mut(stride);
    let adaptive_reference = &mut adaptive_reference[..stride];
    let row_at = |y: i64| reference.row(y.saturating_sub(dy));
    let from = dx.saturating_neg();
    let left = from.saturating_sub(8);
    align(middle, row_at(-1), left);
    align(after, row_at(0), left);
    let (ax, ay) = template.current;
    let (rx, ry) = template.reference;
    let mut skipping = false;
    for y in 0..height {
        grow(out, base, y, stride, total);
        if typical {
            let context = if template.small { 0x80 } else { 0x100 };
            skipping ^= d.bit(&mut contexts[context]) != 0;
        }
        let start = base + y as usize * stride;
        let (done, rest) = out.split_at_mut(start);
        let done = &done[base..];
        let row = &mut rest[..stride];
        let row_above = |n: usize| {
            let from = done.len().checked_sub(n * stride);
            from.map_or(&blank[..], |from| &done[from..from + stride])
        };
        (before, middle, after) = (middle, after, before);
        align(after, row_at(i64::from(y) + 1), left);
        if !template.small {
            if ay < 0 {
                align(adaptive, row_above(ay.unsigned_abs() as usize), ax.into());
            }
            let source = row_at(i64::from(y) + i64::from(ry));
            align(adaptive_reference, source, from.saturating_add(rx.into()));
        }
        let rows = Rows {
            previous: row_above(1),
            before,
            middle,
            after,
            adaptive,
            adaptive_reference,
        };
        if template.small {
            decode_row::<true, false>(d, contexts, &rows, row, width, skipping, 0);
        } else if ay < 0 {
            decode_row::<false, false>(d, contexts, &rows, row, width, skipping, 0);
        } else {
            // A pixel in a later row always reads as white, like one ahead.
            let ax = if ay == 0 { ax.into() } else { 0 };
            decode_row::<false, true>(d, contexts, &rows, row, width, skipping, ax);
        }
        let cost = ROW_COST + 2 * u64::from(width);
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

/// Decodes one row. With `SAME_ROW`, the adaptive pixel of the decoded bitmap
/// is `ax` pixels right of the current one, in the same row.
#[inline(never)]
fn decode_row<const SMALL: bool, const SAME_ROW: bool>(
    decoder: &mut Decoder<'_>,
    contexts: &mut [u8; CONTEXTS],
    rows: &Rows<'_>,
    row: &mut [u8],
    width: u32,
    skipping: bool,
    ax: i32,
) {
    let stride = row.len();
    let rows = Rows {
        previous: &rows.previous[..stride],
        before: &rows.before[..stride + 2],
        middle: &rows.middle[..stride + 2],
        after: &rows.after[..stride + 2],
        adaptive: &rows.adaptive[..stride],
        adaptive_reference: &rows.adaptive_reference[..stride],
    };
    let mut d = *decoder;
    // Three bytes of each row, with the byte being decoded in the middle.
    let mut previous = u32::from(rows.previous[0]);
    let start = |row: &[u8]| u32::from(row[0]) << 8 | u32::from(row[1]);
    let mut before = start(rows.before);
    let mut middle = start(rows.middle);
    let mut after = start(rows.after);
    let mut history = 0_u128;
    for index in 0..stride {
        let next = rows.previous.get(index + 1).map_or(0, |&b| u32::from(b));
        previous = (previous << 8) | next;
        before = (before << 8) | u32::from(rows.before[index + 2]);
        middle = (middle << 8) | u32::from(rows.middle[index + 2]);
        after = (after << 8) | u32::from(rows.after[index + 2]);
        let adaptive = u32::from(rows.adaptive[index]);
        let adaptive_reference = u32::from(rows.adaptive_reference[index]);
        let pixels = (width - index as u32 * 8).min(8);
        for x in 0..pixels {
            // The pixels right of, at and left of the current one, from the
            // least significant bit up.
            let three = |window: u32| (window >> (14 - x)) & 7;
            if skipping {
                let uniform = three(before) & three(middle) & three(after) == 7;
                let blank = three(before) | three(middle) | three(after) == 0;
                if uniform || blank {
                    history = (history << 1) | u128::from(uniform);
                    continue;
                }
            }
            let last = history as u32 & 1;
            let context = if SMALL {
                last | (three(previous) << 1)
                    | ((three(after) & 3) << 4)
                    | (three(middle) << 6)
                    | ((three(before) >> 1 & 1) << 9)
            } else {
                let pixel = if SAME_ROW {
                    // A pixel that is not decoded yet always reads as white.
                    let back = (-1 - ax) as u32;
                    history.checked_shr(back).unwrap_or(0) as u32 & 1
                } else {
                    (adaptive >> (7 - x)) & 1
                };
                last | ((three(previous) & 3) << 1)
                    | (pixel << 3)
                    | (three(after) << 4)
                    | (three(middle) << 7)
                    | ((three(before) & 3) << 10)
                    | (((adaptive_reference >> (7 - x)) & 1) << 12)
            };
            let pixel = d.bit(&mut contexts[context as usize % CONTEXTS]);
            history = (history << 1) | u128::from(pixel);
        }
        row[index] = (history << (8 - pixels)) as u8;
    }
    *decoder = d;
}
