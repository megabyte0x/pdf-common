//! Sequential (baseline and extended) Huffman scans: T.81 F.2.2.

use super::bits::BitReader;
use super::frame::{Frame, Scan};
use super::huffman::{HuffmanTable, SkipTable, extend};
use super::idct::{Support, ZIGZAG_TRANSPOSED};
use super::parser::Tables;
use super::restart::Entropy;
use crate::DecodeError;

/// Receives each decoded block of a sequential scan.
pub(crate) trait BlockSink {
    /// Block (`bx`, `by`) of frame component `index` holds `coefficients`
    /// (quantized, transposed order, see [`ZIGZAG_TRANSPOSED`]); `support`
    /// bounds where the non-zero terms are.
    fn block(
        &mut self,
        index: usize,
        bx: usize,
        by: usize,
        coefficients: &[i16; 64],
        support: Support,
    );
    /// Every block of unit row `row` has been delivered.
    fn row_done(&mut self, row: usize);
    /// Whether only the DC coefficient is used (one-eighth scale); the AC
    /// coefficients are then decoded but not stored.
    fn dc_only(&self) -> bool {
        false
    }
}

/// Takes the coefficients of a block that are not zero, and its DC one.
pub(crate) trait Terms {
    fn put(&mut self, position: u8, value: i16);
}

impl Terms for [i16; 64] {
    #[inline(always)]
    fn put(&mut self, position: u8, value: i16) {
        self[usize::from(position)] = value;
    }
}

/// Why a block could not be decoded.
#[derive(Debug)]
pub(crate) struct BadCode;

/// Decodes one block (F.2.2.1, F.2.2.2) into `block`, which must be zero.
/// Returns where its non-zero coefficients lie. With `DC_ONLY` the AC
/// coefficients are read but not stored, several at a time with `skip`
/// (the [`SkipTable`] of `ac`) where it is given.
#[inline(always)]
pub(crate) fn decode_block<const DC_ONLY: bool, T: Terms>(
    entropy: &mut Entropy<'_>,
    dc: &HuffmanTable,
    ac: &HuffmanTable,
    skip: Option<&SkipTable>,
    predictor: usize,
    block: &mut T,
) -> Result<Support, BadCode> {
    let reader = &mut entropy.reader;
    reader.refill();
    let difference = dc_difference(dc, reader).ok_or(BadCode)?;
    let value = entropy.predictors[predictor].wrapping_add(difference);
    entropy.predictors[predictor] = value;
    block.put(0, value as i16);
    let mut k = 1usize;
    let mut last = 0usize;
    // Each pass moves `k` forward or leaves the loop.
    while k < 64 {
        reader.refill();
        if DC_ONLY && let Some(skip) = skip {
            // Taking the symbols of an entry together matches taking them
            // one by one below as long as no symbol but the last brings `k`
            // to 64: before an end of block, `k` must stay below 64.
            let entry = skip.get(reader);
            let limit = if entry.end_of_block { 63 } else { 64 };
            if entry.used != 0 && k + entry.advance <= limit {
                reader.consume(entry.used);
                if entry.end_of_block {
                    break;
                }
                k += entry.advance;
                continue;
            }
        }
        let fast = ac.fast_ac(reader);
        if fast != 0 {
            reader.consume((fast & 0xFF) as u32);
            if fast >> 16 == 0 {
                break;
            }
            k += ((fast >> 8) & 0xFF) as usize;
            if DC_ONLY {
                // A coefficient past 63 is caught after the loop.
                k += 1;
                continue;
            }
            let position = *ZIGZAG_TRANSPOSED.get(k).ok_or(BadCode)?;
            block.put(position, (fast >> 16) as i16);
            last = k;
            k += 1;
            continue;
        }
        let symbol = ac.decode(reader).ok_or(BadCode)?;
        let (run, size) = (usize::from(symbol >> 4), u32::from(symbol & 15));
        if size == 0 {
            if run != 15 {
                break;
            }
            // Zeros running past 63 are allowed; keeping `k` at 64 then
            // lets `DC_ONLY` tell them from a coefficient past 63.
            k = (k + 16).min(64);
            continue;
        }
        k += run;
        if DC_ONLY {
            reader.consume(size);
            k += 1;
            continue;
        }
        let position = *ZIGZAG_TRANSPOSED.get(k).ok_or(BadCode)?;
        block.put(position, extend(reader.bits(size), size) as i16);
        last = k;
        k += 1;
    }
    if DC_ONLY && k > 64 {
        return Err(BadCode);
    }
    Ok(Support::from_last_index(last))
}

/// Decodes a DC difference (F.2.2.1). The reader must hold
/// [`REFILL_BITS`](super::bits::REFILL_BITS) bits, which cover the code and
/// the value bits.
#[inline(always)]
pub(crate) fn dc_difference(dc: &HuffmanTable, reader: &mut BitReader<'_>) -> Option<i32> {
    // On a DC table the fused AC entry of a short code with run 0 is the
    // whole difference: its total length and its extended value.
    let fast = dc.fast_ac(reader);
    if fast != 0 && fast & FAST_RUN_MASK == 0 {
        reader.consume((fast & FAST_LENGTH_MASK) as u32);
        return Some(fast >> 16);
    }
    let size = u32::from(dc.decode(reader)?);
    if size > 15 {
        return None;
    }
    Some(extend(reader.bits(size), size))
}

/// Fields of a fused AC entry below its value: total length and run.
const FAST_LENGTH_MASK: i32 = 0xFF;
const FAST_RUN_MASK: i32 = 0xFF00;

/// Zeroes the coefficients `support` says may be non-zero.
#[inline(always)]
pub(crate) fn clear(block: &mut [i16; 64], support: Support) {
    match support {
        Support::Dc => block[0] = 0,
        // Transposed rows u < 4, lanes v < 4.
        Support::Quarter => block[..28].fill(0),
        Support::Full => *block = [0; 64],
    }
    debug_assert!(block.iter().all(|&v| v == 0));
}

/// Decodes a sequential scan, handing every block to `sink`.
#[inline(always)]
pub(crate) fn decode_scan<S: BlockSink>(
    frame: &Frame,
    scan: &Scan,
    tables: &Tables,
    entropy: &mut Entropy<'_>,
    sink: &mut S,
) -> Result<(), DecodeError> {
    let (units_x, units_y) = scan.units(frame);
    let shapes: Vec<(usize, usize)> = scan
        .components
        .iter()
        .map(|c| {
            let component = &frame.components[c.index];
            if scan.interleaved() {
                (component.h, component.v)
            } else {
                (1, 1)
            }
        })
        .collect();
    let units = (units_x, units_y);
    if sink.dc_only() {
        decode_units::<S, true>(frame, scan, tables, entropy, sink, &shapes, units)
    } else {
        decode_units::<S, false>(frame, scan, tables, entropy, sink, &shapes, units)
    }
}

#[inline(always)]
fn decode_units<S: BlockSink, const DC_ONLY: bool>(
    frame: &Frame,
    scan: &Scan,
    tables: &Tables,
    entropy: &mut Entropy<'_>,
    sink: &mut S,
    shapes: &[(usize, usize)],
    (units_x, units_y): (usize, usize),
) -> Result<(), DecodeError> {
    let blocks_per_unit: usize = shapes.iter().map(|&(h, v)| h * v).sum();
    let blocks = (units_x * units_y).saturating_mul(blocks_per_unit);
    let skips = skip_tables::<DC_ONLY>(scan, tables, blocks);
    if let [c] = scan.components.as_slice() {
        let (dc, ac) = (&tables.dc[c.dc_table], &tables.ac[c.ac_table]);
        let skip = skips[0].as_deref();
        let mut block = [0i16; 64];
        for uy in 0..units_y {
            for ux in 0..units_x {
                let mut support = Support::Dc;
                if entropy.begin_unit()? {
                    if let Ok(found) =
                        decode_block::<DC_ONLY, _>(entropy, dc, ac, skip, 0, &mut block)
                    {
                        support = found;
                        entropy.end_unit()?;
                    } else {
                        block.fill(0);
                        entropy.damage("invalid Huffman code")?;
                    }
                }
                sink.block(c.index, ux, uy, &block, support);
                clear(&mut block, support);
            }
            sink.row_done(uy);
        }
        return Ok(());
    }
    for uy in 0..units_y {
        for ux in 0..units_x {
            decode_unit::<S, DC_ONLY>(
                frame,
                scan,
                tables,
                entropy,
                sink,
                (shapes, &skips),
                (ux, uy),
            )?;
        }
        sink.row_done(uy);
    }
    Ok(())
}

/// A scan component's [`SkipTable`], shared by components with one AC table.
type SharedSkipTable = Option<std::rc::Rc<SkipTable>>;

/// Blocks a scan needs before a DC-only decode builds [`SkipTable`]s: below
/// this, building them costs more than they save.
const SKIP_TABLE_BLOCKS_MIN: usize = 1 << 15;

/// The [`SkipTable`] of each scan component's AC table, for a DC-only decode
/// of a scan of at least [`SKIP_TABLE_BLOCKS_MIN`] `blocks`; components
/// sharing a table share its build.
fn skip_tables<const DC_ONLY: bool>(
    scan: &Scan,
    tables: &Tables,
    blocks: usize,
) -> Vec<SharedSkipTable> {
    let wanted = DC_ONLY && blocks >= SKIP_TABLE_BLOCKS_MIN;
    let mut built: [SharedSkipTable; 4] = Default::default();
    scan.components
        .iter()
        .map(|c| {
            if !wanted {
                return None;
            }
            let slot = &mut built[c.ac_table];
            Some(
                slot.get_or_insert_with(|| {
                    std::rc::Rc::new(SkipTable::new(&tables.ac[c.ac_table]))
                })
                .clone(),
            )
        })
        .collect()
}

/// Decodes the blocks of one MCU (or one block of a non-interleaved scan).
#[inline(always)]
fn decode_unit<S: BlockSink, const DC_ONLY: bool>(
    frame: &Frame,
    scan: &Scan,
    tables: &Tables,
    entropy: &mut Entropy<'_>,
    sink: &mut S,
    (shapes, skips): (&[(usize, usize)], &[SharedSkipTable]),
    (ux, uy): (usize, usize),
) -> Result<(), DecodeError> {
    let mut decode = entropy.begin_unit()?;
    let decoded_any = decode;
    let mut block = [0i16; 64];
    for (slot, (c, &(h, v))) in scan.components.iter().zip(shapes).enumerate() {
        debug_assert!(c.index < frame.components.len());
        let (dc, ac) = (&tables.dc[c.dc_table], &tables.ac[c.ac_table]);
        for by in 0..v {
            for bx in 0..h {
                let mut support = Support::Dc;
                if decode {
                    if let Ok(found) = decode_block::<DC_ONLY, _>(
                        entropy,
                        dc,
                        ac,
                        skips[slot].as_deref(),
                        slot,
                        &mut block,
                    ) {
                        support = found;
                    } else {
                        block = [0; 64];
                        decode = false;
                        entropy.damage("invalid Huffman code")?;
                    }
                }
                sink.block(c.index, ux * h + bx, uy * v + by, &block, support);
                clear(&mut block, support);
            }
        }
    }
    if decode && decoded_any {
        entropy.end_unit()?;
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::tables::{STD_AC_CHROMA, STD_AC_LUMA, STD_DC_LUMA};

    fn table(spec: &crate::tables::HuffmanSpec) -> HuffmanTable {
        HuffmanTable::new(&spec.bits, &spec.vals[..spec.len]).unwrap()
    }

    /// A DC-only decode with a skip table reads exactly the same blocks,
    /// bits and DC values as one without, on random entropy-coded data
    /// (valid and invalid codes, all-zero and all-one runs alike).
    #[test]
    fn skip_tables_match_symbol_by_symbol_decoding() {
        let dc = table(&STD_DC_LUMA);
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut decoded = 0usize;
        for (round, spec) in [&STD_AC_LUMA, &STD_AC_CHROMA]
            .into_iter()
            .cycle()
            .take(64)
            .enumerate()
        {
            let ac = table(spec);
            let skip = SkipTable::new(&ac);
            // Biased bytes give long runs of short codes and of end-of-block.
            let bias = [0x00u8, 0x0F, 0x55, 0xF0][round % 4];
            let data: Vec<u8> = (0..4096)
                .map(|_| {
                    let byte = (next() as u8) & (next() as u8) | bias & (next() as u8);
                    byte.min(0xFE)
                })
                .collect();
            let mut with = Entropy::new(&data, 0, 0, false);
            let mut without = Entropy::new(&data, 0, 0, false);
            let (mut a, mut b) = ([0i16; 64], [0i16; 64]);
            for block in 0..2000 {
                let x = decode_block::<true, _>(&mut with, &dc, &ac, Some(&skip), 0, &mut a);
                let y = decode_block::<true, _>(&mut without, &dc, &ac, None, 0, &mut b);
                assert_eq!(x.is_ok(), y.is_ok(), "round {round}, block {block}");
                if x.is_err() {
                    break;
                }
                assert_eq!(a, b, "round {round}, block {block}");
                assert_eq!(with.predictors, without.predictors);
                // Both readers stand at the same bit: the bits ahead agree.
                with.reader.refill();
                without.reader.refill();
                assert_eq!(with.reader.peek(32), without.reader.peek(32));
                (a, b) = ([0; 64], [0; 64]);
                decoded += 1;
            }
        }
        // Most streams run for many blocks before an invalid code.
        assert!(decoded > 20_000, "{decoded} blocks");
    }
}
