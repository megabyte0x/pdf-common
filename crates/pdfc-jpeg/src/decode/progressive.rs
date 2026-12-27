//! Whole-image coefficient storage, and progressive Huffman scans (T.81
//! G.1.2): DC first and refinement scans, AC first scans with end-of-band
//! runs, and AC refinement scans with correction bits.

use super::frame::{Frame, Scan};
use super::huffman::{HuffmanTable, extend};
use super::idct::{Support, ZIGZAG_TRANSPOSED};
use super::parser::Tables;
use super::restart::Entropy;
use super::sequential::BlockSink;
use crate::DecodeError;

/// Bitmask of zigzag positions `ss..=se` for an AC progressive scan (`1 <= ss <= se <= 63`).
#[inline(always)]
pub(crate) fn band_mask(ss: usize, se: usize) -> u64 {
    debug_assert!(ss >= 1 && ss <= se && se <= 63);
    (u64::MAX >> (63 - se)) & (u64::MAX << ss)
}

/// Per-component nonzero AC coefficient masks with a two-level OR summary
/// (64 blocks per chunk, 4096 blocks per super-chunk) so AC refinement EOB
/// runs can skip spans of blocks with no nonzero coefficients in the active
/// spectral band.
pub(crate) struct NonzeroPlane {
    /// Per-block mask of nonzero AC zigzag positions (bits 1..=63).
    pub(crate) blocks: Vec<u64>,
    /// Bitwise OR of `blocks[i * 64 .. (i + 1) * 64]`.
    chunks: Vec<u64>,
    /// Bitwise OR of `chunks[j * 64 .. (j + 1) * 64]`.
    supers: Vec<u64>,
}

impl NonzeroPlane {
    pub(crate) fn new(count: usize) -> Result<Self, DecodeError> {
        let chunk_count = count.div_ceil(64);
        let super_count = chunk_count.div_ceil(64);
        Ok(Self {
            blocks: super::render::zeroed(count)?,
            chunks: super::render::zeroed(chunk_count)?,
            supers: super::render::zeroed(super_count)?,
        })
    }

    #[inline(always)]
    pub(crate) fn mark(&mut self, offset: usize, mask: u64) {
        self.chunks[offset >> 6] |= mask;
        self.supers[offset >> 12] |= mask;
    }

    /// Returns the number of consecutive scan units starting at `(ux, uy)`
    /// (up to `max_skip`, within a scan grid of width `units_x` and storage
    /// row stride `stride`) whose nonzero masks have no bits in `band`.
    pub(crate) fn zero_span(
        &self,
        ux: usize,
        uy: usize,
        units_x: usize,
        stride: usize,
        max_skip: usize,
        band: u64,
    ) -> usize {
        if max_skip == 0 {
            return 0;
        }
        let start_u = uy * units_x + ux;
        let limit_u = start_u + max_skip;
        let start_off = uy * stride + ux;
        let limit_y = limit_u / units_x;
        let limit_x = limit_u % units_x;
        let limit_off = limit_y * stride + limit_x;
        debug_assert!(start_off < limit_off && limit_off <= self.blocks.len());

        let mut off = start_off;
        while off < limit_off {
            if off.trailing_zeros() >= 12 && (self.supers[off >> 12] & band) == 0 {
                off = (off + 4096).min(limit_off);
                continue;
            }
            if (self.chunks[off >> 6] & band) == 0 {
                off = ((off >> 6) + 1) << 6;
                if off >= limit_off {
                    return max_skip;
                }
                continue;
            }
            let chunk_end = (((off >> 6) + 1) << 6).min(limit_off);
            while off < chunk_end {
                if (self.blocks[off] & band) != 0 {
                    if stride == units_x {
                        return off - start_off;
                    }
                    let found_y = off / stride;
                    let found_x = off % stride;
                    debug_assert!(found_x < units_x);
                    let found_u = found_y * units_x + found_x;
                    debug_assert!(found_u >= start_u && found_u < limit_u);
                    return found_u - start_u;
                }
                off += 1;
            }
        }
        max_skip
    }
}

/// Quantized coefficients (position order) of every block of every component.
pub(crate) struct Coefficients {
    /// Per component: `blocks_w * blocks_h` blocks, row-major.
    blocks: Vec<Vec<[i16; 64]>>,
    widths: Vec<usize>,
    /// Nonzero AC positions in zigzag order, only for progressive scans.
    nonzero: Vec<NonzeroPlane>,
}

impl Coefficients {
    pub(crate) fn new(frame: &Frame) -> Result<Self, DecodeError> {
        let mut blocks = Vec::with_capacity(frame.components.len());
        let mut nonzero = Vec::with_capacity(frame.components.len());
        for c in &frame.components {
            let count = c.blocks_w * c.blocks_h;
            // Reserving first turns an impossible size into an error; the
            // plane itself then comes from a zeroed allocation, which needs
            // no separate pass to clear it.
            let mut probe: Vec<[i16; 64]> = Vec::new();
            probe
                .try_reserve_exact(count)
                .map_err(|_| DecodeError::OutOfMemory)?;
            drop(probe);
            blocks.push(vec![[0i16; 64]; count]);
            if frame.coding == super::types::Coding::Progressive {
                nonzero.push(NonzeroPlane::new(count)?);
            }
        }
        Ok(Self {
            blocks,
            nonzero,
            widths: frame.components.iter().map(|c| c.blocks_w).collect(),
        })
    }

    #[inline(always)]
    pub(crate) fn block_mut(&mut self, index: usize, bx: usize, by: usize) -> &mut [i16; 64] {
        &mut self.blocks[index][by * self.widths[index] + bx]
    }

    #[inline(always)]
    pub(crate) fn stored_block(&self, index: usize, bx: usize, by: usize) -> (&[i16; 64], Support) {
        const CORNER: u64 = {
            let mut mask = 0;
            let mut k = 1;
            while k < 64 {
                let position = ZIGZAG_TRANSPOSED[k];
                if position / 8 < 4 && position % 8 < 4 {
                    mask |= 1 << k;
                }
                k += 1;
            }
            mask
        };
        let offset = by * self.widths[index] + bx;
        let block = &self.blocks[index][offset];
        let support = if let Some(plane) = self.nonzero.get(index) {
            match plane.blocks[offset] {
                0 => Support::Dc,
                mask if mask & !CORNER == 0 => Support::Quarter,
                _ => Support::Full,
            }
        } else {
            Support::of_block(block)
        };
        debug_assert_eq!(support, Support::of_block(block));
        (block, support)
    }
}

/// The coefficients of one component, for a scan of that component alone.
pub(crate) struct ComponentPlane<'a> {
    blocks: &'a mut [[i16; 64]],
    nonzero: &'a mut NonzeroPlane,
    /// Blocks per row.
    width: usize,
}

impl Coefficients {
    /// Component `index`'s plane.
    pub(crate) fn plane_mut(&mut self, index: usize) -> ComponentPlane<'_> {
        ComponentPlane {
            blocks: &mut self.blocks[index],
            nonzero: &mut self.nonzero[index],
            width: self.widths[index],
        }
    }

    /// Every component's plane, so that scans of different components can
    /// be decoded at the same time.
    pub(crate) fn planes_mut(&mut self) -> Vec<ComponentPlane<'_>> {
        assert_eq!(self.nonzero.len(), self.blocks.len());
        self.blocks
            .iter_mut()
            .zip(self.nonzero.iter_mut())
            .zip(&self.widths)
            .map(|((blocks, nonzero), &width)| ComponentPlane {
                blocks,
                nonzero,
                width,
            })
            .collect()
    }
}

impl BlockSink for Coefficients {
    #[inline(always)]
    fn block(&mut self, index: usize, bx: usize, by: usize, coefficients: &[i16; 64], _: Support) {
        *self.block_mut(index, bx, by) = *coefficients;
    }

    fn row_done(&mut self, _: usize) {}
}

/// The kind of a progressive scan.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Pass {
    DcFirst,
    DcRefine,
    AcFirst,
    AcRefine,
}

impl Pass {
    /// The pass whose `as u8` value is `value`.
    #[inline(always)]
    const fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::DcFirst,
            1 => Self::DcRefine,
            2 => Self::AcFirst,
            _ => Self::AcRefine,
        }
    }
}

const _: () = assert!(Pass::from_u8(Pass::AcRefine as u8) as u8 == Pass::AcRefine as u8);
const _: () = assert!(Pass::from_u8(Pass::AcFirst as u8) as u8 == Pass::AcFirst as u8);
const _: () = assert!(Pass::from_u8(Pass::DcRefine as u8) as u8 == Pass::DcRefine as u8);
const _: () = assert!(Pass::from_u8(Pass::DcFirst as u8) as u8 == Pass::DcFirst as u8);

/// Decodes one progressive scan into `store`.
#[inline(always)]
pub(crate) fn decode_scan(
    frame: &Frame,
    scan: &Scan,
    tables: &Tables,
    entropy: &mut Entropy<'_>,
    store: &mut Coefficients,
) -> Result<(), DecodeError> {
    if scan.interleaved() {
        return decode_interleaved(frame, scan, tables, entropy, store);
    }
    let mut plane = store.plane_mut(scan.components[0].index);
    decode_component_scan(frame, scan, tables, entropy, &mut plane)
}

/// Decodes a scan of one component into that component's `plane`. Scans
/// of different components touch different planes, so they may run at
/// the same time.
#[inline(always)]
pub(crate) fn decode_component_scan(
    frame: &Frame,
    scan: &Scan,
    tables: &Tables,
    entropy: &mut Entropy<'_>,
    plane: &mut ComponentPlane<'_>,
) -> Result<(), DecodeError> {
    assert!(!scan.interleaved());
    // Each pass gets its own copy of the loop, with its checks folded.
    match (scan.ss == 0, scan.ah == 0) {
        (true, true) => decode_pass::<{ Pass::DcFirst as u8 }>(frame, scan, tables, entropy, plane),
        (true, false) => {
            decode_pass::<{ Pass::DcRefine as u8 }>(frame, scan, tables, entropy, plane)
        }
        (false, true) => {
            decode_pass::<{ Pass::AcFirst as u8 }>(frame, scan, tables, entropy, plane)
        }
        (false, false) => {
            decode_pass::<{ Pass::AcRefine as u8 }>(frame, scan, tables, entropy, plane)
        }
    }
}

/// The position `skipped` units after (`ux`, `uy`) in a scan `units_x`
/// units wide.
#[inline(always)]
fn advance_units(ux: usize, uy: usize, skipped: usize, units_x: usize) -> (usize, usize) {
    // Most end-of-band runs stay within the row: no division then.
    if ux + skipped < units_x {
        return (ux + skipped, uy);
    }
    let next = uy * units_x + ux + skipped;
    (next % units_x, next / units_x)
}

/// An interleaved scan, which T.81 G.1.1.1.1 allows for DC passes only.
#[inline(always)]
fn decode_interleaved(
    frame: &Frame,
    scan: &Scan,
    tables: &Tables,
    entropy: &mut Entropy<'_>,
    store: &mut Coefficients,
) -> Result<(), DecodeError> {
    let pass = if scan.ah == 0 {
        Pass::DcFirst
    } else {
        Pass::DcRefine
    };
    if scan.ss != 0 {
        return Err(DecodeError::Malformed("progressive scan parameters"));
    }
    let (units_x, units_y) = scan.units(frame);
    for uy in 0..units_y {
        for ux in 0..units_x {
            if entropy.begin_unit()? {
                if decode_dc_mcu(frame, scan, tables, entropy, store, pass, (ux, uy)).is_err() {
                    entropy.damage("invalid Huffman code")?;
                } else {
                    entropy.end_unit()?;
                }
            } else if entropy.is_exhausted() {
                return Ok(());
            }
        }
    }
    Ok(())
}

/// [`decode_component_scan`] for one kind of pass, `PASS` being a [`Pass`]
/// as `u8`.
#[inline(always)]
fn decode_pass<const PASS: u8>(
    frame: &Frame,
    scan: &Scan,
    tables: &Tables,
    entropy: &mut Entropy<'_>,
    plane: &mut ComponentPlane<'_>,
) -> Result<(), DecodeError> {
    let pass = Pass::from_u8(PASS);
    let stride = plane.width;
    let blocks = &mut *plane.blocks;
    let nonzero = &mut *plane.nonzero;
    let c = &scan.components[0];
    let (units_x, units_y) = scan.units(frame);
    let total = units_x * units_y;
    let band = if pass == Pass::AcRefine {
        band_mask(scan.ss, scan.se)
    } else {
        0
    };
    let mut uy = 0;
    let mut ux = 0;
    while uy < units_y {
        if pass == Pass::AcFirst {
            let pos = uy * units_x + ux;
            let skipped = entropy.skip_eobrun(total - pos);
            if skipped > 0 {
                (ux, uy) = advance_units(ux, uy, skipped, units_x);
                continue;
            }
        } else if pass == Pass::AcRefine {
            let pos = uy * units_x + ux;
            let max_skip = entropy.eobrun_skip_limit(total - pos);
            if max_skip > 0 {
                let zero_span = nonzero.zero_span(ux, uy, units_x, stride, max_skip, band);
                if zero_span > 0 {
                    let skipped = entropy.skip_eobrun(zero_span);
                    debug_assert_eq!(skipped, zero_span);
                    (ux, uy) = advance_units(ux, uy, skipped, units_x);
                    continue;
                }
            }
        }
        if entropy.begin_unit()? {
            let offset = uy * stride + ux;
            let block = &mut blocks[offset];
            let prev_mask = nonzero.blocks[offset];
            let mask = &mut nonzero.blocks[offset];
            let result = match pass {
                Pass::AcFirst => ac_first(entropy, &tables.ac[c.ac_table], scan, block, mask),
                Pass::AcRefine => ac_refine(entropy, &tables.ac[c.ac_table], scan, block, mask),
                _ => decode_dc_block(scan, tables, entropy, block, pass, 0),
            };
            let new_mask = nonzero.blocks[offset];
            if new_mask != prev_mask {
                nonzero.mark(offset, new_mask);
            }
            if result.is_err() {
                entropy.damage("invalid Huffman code")?;
            } else {
                entropy.end_unit()?;
            }
        } else if entropy.is_exhausted() {
            break;
        }
        ux += 1;
        if ux == units_x {
            ux = 0;
            uy += 1;
        }
    }
    Ok(())
}

/// One MCU of an interleaved scan, which must be a DC scan.
#[inline(always)]
fn decode_dc_mcu(
    frame: &Frame,
    scan: &Scan,
    tables: &Tables,
    entropy: &mut Entropy<'_>,
    store: &mut Coefficients,
    pass: Pass,
    (mx, my): (usize, usize),
) -> Result<(), ()> {
    assert!(matches!(pass, Pass::DcFirst | Pass::DcRefine));
    for (slot, c) in scan.components.iter().enumerate() {
        let component = &frame.components[c.index];
        for by in 0..component.v {
            for bx in 0..component.h {
                let x = mx * component.h + bx;
                let y = my * component.v + by;
                let block = store.block_mut(c.index, x, y);
                decode_dc_block(scan, tables, entropy, block, pass, slot)?;
            }
        }
    }
    Ok(())
}

#[inline(always)]
fn decode_dc_block(
    scan: &Scan,
    tables: &Tables,
    entropy: &mut Entropy<'_>,
    block: &mut [i16; 64],
    pass: Pass,
    slot: usize,
) -> Result<(), ()> {
    let c = &scan.components[slot];
    match pass {
        Pass::DcFirst => dc_first(entropy, &tables.dc[c.dc_table], scan.al, slot, block),
        Pass::DcRefine => {
            if entropy.reader.bit() != 0 {
                block[0] |= (1i32 << scan.al) as i16;
            }
            Ok(())
        }
        Pass::AcFirst | Pass::AcRefine => unreachable!("AC scans are non-interleaved"),
    }
}

/// G.1.2.1: the DC difference, scaled by 2^Al.
#[inline(always)]
fn dc_first(
    entropy: &mut Entropy<'_>,
    table: &HuffmanTable,
    al: u32,
    slot: usize,
    block: &mut [i16; 64],
) -> Result<(), ()> {
    let reader = &mut entropy.reader;
    reader.refill();
    let difference = super::sequential::dc_difference(table, reader).ok_or(())?;
    let value = entropy.predictors[slot].wrapping_add(difference);
    entropy.predictors[slot] = value;
    block[0] = value.wrapping_shl(al) as i16;
    Ok(())
}

/// G.1.2.2: the first approximation of bands Ss..=Se, with EOB runs.
#[inline(always)]
fn ac_first(
    entropy: &mut Entropy<'_>,
    table: &HuffmanTable,
    scan: &Scan,
    block: &mut [i16; 64],
    mask: &mut u64,
) -> Result<(), ()> {
    if entropy.eobrun > 0 {
        entropy.eobrun -= 1;
        return Ok(());
    }
    let reader = &mut entropy.reader;
    let mut k = scan.ss;
    // Each pass moves `k` forward or leaves the loop.
    while k <= scan.se {
        reader.refill();
        let fast = table.fast_ac(reader);
        if fast != 0 {
            reader.consume((fast & 255) as u32);
            if fast >> 16 == 0 {
                return Ok(());
            }
            k += ((fast >> 8) & 255) as usize;
            let position = usize::from(*ZIGZAG_TRANSPOSED.get(k).ok_or(())?);
            block[position] = (fast >> 16).wrapping_shl(scan.al) as i16;
            *mask = (*mask & !(1 << k)) | (u64::from(block[position] != 0) << k);
            k += 1;
            continue;
        }
        let symbol = table.decode(reader).ok_or(())?;
        let (run, size) = (u32::from(symbol >> 4), u32::from(symbol & 15));
        if size == 0 {
            if run < 15 {
                // EOBn: this block and 2^run - 1 + extra bits more.
                entropy.eobrun = (1u32 << run) - 1 + reader.bits(run);
                return Ok(());
            }
            k += 16;
            continue;
        }
        k += run as usize;
        let position = usize::from(*ZIGZAG_TRANSPOSED.get(k).ok_or(())?);
        block[position] = extend(reader.bits(size), size).wrapping_shl(scan.al) as i16;
        *mask = (*mask & !(1 << k)) | (u64::from(block[position] != 0) << k);
        k += 1;
    }
    Ok(())
}

/// G.1.2.3: refinement of bands Ss..=Se by one bit, placing newly
/// non-zero coefficients (±2^Al) and correcting those already non-zero.
#[inline(always)]
fn ac_refine(
    entropy: &mut Entropy<'_>,
    table: &HuffmanTable,
    scan: &Scan,
    block: &mut [i16; 64],
    mask: &mut u64,
) -> Result<(), ()> {
    let positive = (1i32 << scan.al) as i16;
    let negative = (-1i32 << scan.al) as i16;
    let mut k = scan.ss;
    if entropy.eobrun == 0 {
        // Each pass moves `k` forward or leaves the loop.
        while k <= scan.se {
            let reader = &mut entropy.reader;
            reader.refill();
            let symbol = table.decode(reader).ok_or(())?;
            let (mut zeros, size) = (u32::from(symbol >> 4), symbol & 15);
            let mut value = 0i16;
            match size {
                0 if zeros < 15 => {
                    entropy.eobrun = (1u32 << zeros) + reader.bits(zeros);
                    break;
                }
                0 => {}
                1 => {
                    value = if reader.bits(1) != 0 {
                        positive
                    } else {
                        negative
                    }
                }
                _ => return Err(()),
            }
            // Skip `zeros` zero-history coefficients, correcting the
            // non-zero ones passed on the way; then place `value`.
            while k <= scan.se {
                let position = usize::from(ZIGZAG_TRANSPOSED[k]);
                k += 1;
                if block[position] != 0 {
                    refine(
                        &mut entropy.reader,
                        &mut block[position],
                        positive,
                        negative,
                    );
                } else if zeros == 0 {
                    if value != 0 {
                        block[position] = value;
                        *mask |= 1 << (k - 1);
                    }
                    break;
                } else {
                    zeros -= 1;
                }
            }
        }
    }
    if entropy.eobrun > 0 {
        // The block is in an EOB run: only correction bits remain.
        let mut pending = *mask & (u64::MAX >> (63 - scan.se));
        // k can be 64 after consuming the last coefficient.
        pending &= u64::MAX.checked_shl(k as u32).unwrap_or(0);
        while pending != 0 {
            let index = pending.trailing_zeros() as usize;
            pending &= pending - 1;
            let position = usize::from(ZIGZAG_TRANSPOSED[index]);
            refine(
                &mut entropy.reader,
                &mut block[position],
                positive,
                negative,
            );
        }
        entropy.eobrun -= 1;
    }
    Ok(())
}

/// Applies one correction bit to a coefficient that is already non-zero.
#[inline(always)]
fn refine(
    reader: &mut super::bits::BitReader<'_>,
    coefficient: &mut i16,
    positive: i16,
    negative: i16,
) {
    if reader.bit() != 0 && (*coefficient & positive) == 0 {
        let step = if *coefficient >= 0 {
            positive
        } else {
            negative
        };
        *coefficient = coefficient.wrapping_add(step);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn brute_zero_span(
        plane: &NonzeroPlane,
        ux: usize,
        uy: usize,
        units_x: usize,
        stride: usize,
        max_skip: usize,
        band: u64,
    ) -> usize {
        let start_u = uy * units_x + ux;
        for step in 0..max_skip {
            let u = start_u + step;
            let y = u / units_x;
            let x = u % units_x;
            if (plane.blocks[y * stride + x] & band) != 0 {
                return step;
            }
        }
        max_skip
    }

    #[test]
    fn band_mask_covers_exact_spectral_range() {
        assert_eq!(band_mask(1, 1), 1u64 << 1);
        assert_eq!(band_mask(63, 63), 1u64 << 63);
        assert_eq!(band_mask(1, 63), !1u64);
        assert_eq!(band_mask(3, 5), (1 << 3) | (1 << 4) | (1 << 5));
    }

    #[test]
    fn nonzero_plane_zero_span_matches_brute_force() {
        // Test padded rows (units_x = 3, stride = 4) and super-chunk spans.
        let units_x = 3;
        let stride = 4;
        let units_y = 2200; // 8800 storage blocks (> 2 super-chunks)
        let mut plane = NonzeroPlane::new(units_y * stride).unwrap();

        let marks: &[(usize, usize, u64)] = &[
            (1, 0, 1 << 1),
            (2, 16, 1 << 5),    // chunk 1 (offset 66)
            (0, 1024, 1 << 10), // exact super-chunk boundary (offset 4096)
            (2, 2047, 1 << 63), // end of second super-chunk
            (0, 2199, 1 << 2),  // last row
        ];
        for &(x, y, mask) in marks {
            let off = y * stride + x;
            plane.blocks[off] |= mask;
            plane.mark(off, mask);
        }

        let bands = [
            band_mask(1, 63),
            band_mask(2, 63),
            band_mask(6, 62),
            band_mask(63, 63),
        ];
        let total = units_x * units_y;
        for &band in &bands {
            for &start_u in &[0, 1, 2, 3, 49, 50, 51, 3071, 3072, 3073, total - 1] {
                let uy = start_u / units_x;
                let ux = start_u % units_x;
                for &max_skip in &[0, 1, 2, 10, 100, 5000, total - start_u] {
                    let max_skip = max_skip.min(total - start_u);
                    let got = plane.zero_span(ux, uy, units_x, stride, max_skip, band);
                    let expected = brute_zero_span(&plane, ux, uy, units_x, stride, max_skip, band);
                    assert_eq!(
                        got, expected,
                        "band={band:#x} start=({ux},{uy}) max_skip={max_skip}"
                    );
                }
            }
        }
    }
}
