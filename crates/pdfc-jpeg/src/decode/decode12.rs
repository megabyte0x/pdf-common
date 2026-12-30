//! 12-bit Huffman JPEG decoder for extended sequential (`SOF1`) and
//! progressive (`SOF2`) frames (ITU-T T.81 Annexes B, F and G, T.871).
//!
//! Coefficients and DC predictors are widened to `i32`, dequantization and
//! the 8×8 Loeffler IDCT run in `i64` with 20-bit fixed-point multipliers,
//! chroma upsampling operates on `u16` strips with `u32` sums, and colour
//! conversion produces 12-bit samples in `0..=4095` stored in [`Image16`].

use super::bits::BitReader;
use super::frame::{Frame, Scan};
use super::huffman::{HuffmanTable, extend};
use super::idct::{Support, ZIGZAG_TRANSPOSED};
use super::parser::{Event, Parser, Tables};
use super::progressive::{NonzeroPlane, band_mask};
use super::render::{output_size, zeroed};
use super::restart::Entropy;
use super::sequential::BadCode;
use super::types::{Coding, ColorSpace, DecodeOptions, Image16, OutputFormat, Upsampling};
use super::{Header, read_header};
use crate::DecodeError;

/// Largest 12-bit sample value (`2^12 - 1`).
const SAMPLE_MAX_12: i32 = 4095;
/// Level shift for 12-bit samples (`2^11`).
const LEVEL_SHIFT_12: i64 = 2048;

/// Largest DC difference category for 12-bit DCT (T.81 Table F.3: 0..=15).
const DC_CATEGORY_MAX_12: u32 = 15;
/// Largest AC coefficient category for 12-bit DCT (T.81 Table F.4: 1..=14).
const AC_CATEGORY_MAX_12: u32 = 14;

/// Strips kept per component in the ring buffer (previous, current, next MCU row).
const RING_STRIPS: usize = 3;

// ---- 20-bit fixed-point Loeffler IDCT constants (`round(x * 2^20)`) --------

const CONST_BITS: u32 = 20;
const PASS1_BITS: u32 = 4;
const PASS1_SHIFT: u32 = CONST_BITS - PASS1_BITS;
/// Pass 2 removes the fixed-point scale, pass-1 fraction bits and the √8·√8 = 8
/// gain of the two scaled 1-D transforms.
const PASS2_SHIFT: u32 = CONST_BITS + PASS1_BITS + 3;

const _: () = assert!(PASS1_SHIFT > 0 && PASS2_SHIFT < 32);

const FIX20_0_298631336: i64 = 313_138;
const FIX20_0_390180644: i64 = 409_134;
const FIX20_0_541196100: i64 = 567_485;
const FIX20_0_765366865: i64 = 802_545;
const FIX20_0_899976223: i64 = 943_693;
const FIX20_1_175875602: i64 = 1_232_995;
const FIX20_1_501321110: i64 = 1_574_249;
const FIX20_1_847759065: i64 = 1_937_516;
const FIX20_1_961570560: i64 = 2_056_856;
const FIX20_2_053119869: i64 = 2_152_852;
const FIX20_2_562915447: i64 = 2_687_412;
const FIX20_3_072711026: i64 = 3_221_971;

/// `C(u) · cos((2x + 1)uπ/16) · 2^13`, averaged over the samples each result
/// stands for, for 4×4 reduced IDCT.
const REDUCED_4: [[i64; 8]; 4] = [
    [5793, 7423, 5352, 2607, 0, -1742, -2217, -1477],
    [5793, 3075, -5352, -6293, 0, 4205, 2217, -612],
    [5793, -3075, -5352, 6293, 0, -4205, 2217, 612],
    [5793, -7423, 5352, -2607, 0, 1742, -2217, 1477],
];
/// The same averaged over four samples, for 2×2 output.
const REDUCED_2: [[i64; 8]; 2] = [
    [5793, 5793, 0, -5793, -8192, -5793, 0, 5793],
    [5793, -5793, 0, 5793, -8192, 5793, 0, -5793],
];

/// JFIF YCbCr-to-RGB fixed-point multipliers (`round(x * 2^16)`).
const CR_TO_R: i32 = 91_881; // 1.402
const CB_TO_G: i32 = 22_554; // 0.344136
const CR_TO_G: i32 = 46_802; // 0.714136
const CB_TO_B: i32 = 116_130; // 1.772
const HALF_16: i32 = 1 << 15;

// ---- Entry point -----------------------------------------------------------

/// Validates that `frame` is a 12-bit Huffman SOF1 or SOF2 frame.
fn ensure_supported_12(frame: &Frame) -> Result<(), DecodeError> {
    if frame.coding == Coding::Other {
        return Err(DecodeError::Unsupported("lossless or hierarchical coding"));
    }
    if frame.arithmetic {
        return Err(DecodeError::Unsupported("arithmetic coding"));
    }
    if frame.precision != 12 {
        return Err(DecodeError::Unsupported(
            "sample precision other than 12 bits",
        ));
    }
    if frame.coding == Coding::Baseline {
        return Err(DecodeError::Malformed(
            "baseline frame requires 8-bit precision",
        ));
    }
    Ok(())
}

/// Validates progressive scan successive-approximation parameters for 12-bit.
fn validate_progressive_scan_12(frame: &Frame, scan: &Scan) -> Result<(), DecodeError> {
    if frame.coding == Coding::Progressive && scan.ah != 0 && scan.ah != scan.al + 1 {
        return Err(DecodeError::Malformed(
            "progressive scan approximation bits",
        ));
    }
    Ok(())
}

/// See [`crate::decode12`].
pub(crate) fn decode12(data: &[u8], options: &DecodeOptions) -> Result<Image16, DecodeError> {
    let Header {
        parser,
        frame,
        first_scan,
        metadata,
    } = read_header(data, &options.limits)?;
    ensure_supported_12(&frame)?;
    validate_progressive_scan_12(&frame, &first_scan)?;

    let space = metadata.color_space;
    let cmyk_source = matches!(space, ColorSpace::Cmyk | ColorSpace::Ycck);
    if options.format == OutputFormat::Cmyk8 && !cmyk_source {
        return Err(DecodeError::InvalidOutputFormat);
    }

    let streaming = frame.coding != Coding::Progressive
        && first_scan.components.len() == frame.components.len();
    let adobe = metadata.adobe_transform.is_some();
    let mut layout = Layout16::new(&frame, space, adobe, options);
    let stored = !streaming;

    let memory = memory_needed_12(&frame, &layout, stored);
    if memory > options.limits.max_memory_bytes {
        return Err(DecodeError::LimitExceeded("memory"));
    }

    let (width, height) = layout.size();
    let total_samples = height
        .checked_mul(layout.line_samples())
        .ok_or(DecodeError::OutOfMemory)?;
    let mut pixels = zeroed::<u16>(total_samples)?;

    let warnings = if streaming {
        decode_streaming_12(
            &parser,
            &frame,
            &first_scan,
            options.strict,
            &mut layout,
            &mut pixels,
        )?
    } else {
        decode_stored_12(
            parser,
            &frame,
            first_scan,
            options.strict,
            &mut layout,
            &mut pixels,
        )?
    };

    Ok(Image16 {
        width: width as u32,
        height: height as u32,
        format: options.format,
        precision: 12,
        pixels,
        metadata,
        warnings,
    })
}

fn memory_needed_12(frame: &Frame, layout: &Layout16, stored: bool) -> u64 {
    let output = (layout.height as u64)
        .saturating_mul(layout.line_samples() as u64)
        .saturating_mul(size_of::<u16>() as u64);
    let renderer = layout.renderer_bytes();
    let bytes_per_block: u64 = if frame.coding == Coding::Progressive {
        (size_of::<[i32; 64]>() + size_of::<u64>()) as u64
    } else {
        size_of::<[i32; 64]>() as u64
    };
    let coefficients = if stored {
        frame.block_count().saturating_mul(bytes_per_block)
    } else {
        0
    };
    output.saturating_add(renderer).saturating_add(coefficients)
}

// ---- Coefficient store (`[i32; 64]`) ---------------------------------------

struct Coefficients12 {
    blocks: Vec<Vec<[i32; 64]>>,
    widths: Vec<usize>,
    nonzero: Vec<NonzeroPlane>,
}

impl Coefficients12 {
    fn new(frame: &Frame) -> Result<Self, DecodeError> {
        let mut blocks = Vec::with_capacity(frame.components.len());
        let mut nonzero = Vec::with_capacity(frame.components.len());
        for c in &frame.components {
            let count = c
                .blocks_w
                .checked_mul(c.blocks_h)
                .ok_or(DecodeError::OutOfMemory)?;
            let mut plane = Vec::new();
            plane
                .try_reserve_exact(count)
                .map_err(|_| DecodeError::OutOfMemory)?;
            plane.resize(count, [0i32; 64]);
            blocks.push(plane);
            if frame.coding == Coding::Progressive {
                nonzero.push(NonzeroPlane::new(count)?);
            }
        }
        Ok(Self {
            blocks,
            widths: frame.components.iter().map(|c| c.blocks_w).collect(),
            nonzero,
        })
    }

    #[inline]
    fn block_mut(&mut self, index: usize, bx: usize, by: usize) -> &mut [i32; 64] {
        &mut self.blocks[index][by * self.widths[index] + bx]
    }

    #[inline]
    fn stored_block(&self, index: usize, bx: usize, by: usize) -> (&[i32; 64], Support) {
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
            support_of_block_i32(block)
        };
        debug_assert_eq!(support, support_of_block_i32(block));
        (block, support)
    }
}

fn support_of_block_i32(block: &[i32; 64]) -> Support {
    let mut outside = 0i32;
    let mut inside = 0i32;
    for (u, row) in block.as_chunks::<8>().0.iter().enumerate() {
        for (v, &value) in row.iter().enumerate() {
            if u >= 4 || v >= 4 {
                outside |= value;
            } else if u + v > 0 {
                inside |= value;
            }
        }
    }
    if outside != 0 {
        Support::Full
    } else if inside != 0 {
        Support::Quarter
    } else {
        Support::Dc
    }
}

// ---- 12-bit sequential & progressive entropy decoding ----------------------

trait BlockSink12 {
    fn block(&mut self, index: usize, bx: usize, by: usize, coeffs: &[i32; 64], support: Support);
    fn row_done(&mut self, row: usize);
    fn dc_only(&self) -> bool {
        false
    }
}

impl BlockSink12 for Coefficients12 {
    #[inline]
    fn block(&mut self, index: usize, bx: usize, by: usize, coeffs: &[i32; 64], _: Support) {
        *self.block_mut(index, bx, by) = *coeffs;
    }

    fn row_done(&mut self, _: usize) {}
}

/// Decodes one 12-bit sequential (`SOF1`) block into zeroed `block`.
fn decode_block_seq_12<const DC_ONLY: bool>(
    entropy: &mut Entropy<'_>,
    dc: &HuffmanTable,
    ac: &HuffmanTable,
    predictor: usize,
    block: &mut [i32; 64],
) -> Result<Support, BadCode> {
    let reader = &mut entropy.reader;
    reader.refill();
    let size = u32::from(dc.decode(reader).ok_or(BadCode)?);
    if size > DC_CATEGORY_MAX_12 {
        return Err(BadCode);
    }
    let difference = extend(reader.bits(size), size);
    let value = entropy.predictors[predictor].wrapping_add(difference);
    entropy.predictors[predictor] = value;
    block[0] = value;

    let mut k = 1usize;
    let mut last = 0usize;
    while k < 64 {
        reader.refill();
        let fast = ac.fast_ac(reader);
        if fast != 0 {
            reader.consume((fast & 0xFF) as u32);
            if fast >> 16 == 0 {
                break;
            }
            k += ((fast >> 8) & 0xFF) as usize;
            if DC_ONLY {
                k += 1;
                continue;
            }
            let position = *ZIGZAG_TRANSPOSED.get(k).ok_or(BadCode)?;
            block[usize::from(position)] = fast >> 16;
            last = k;
            k += 1;
            continue;
        }
        let symbol = ac.decode(reader).ok_or(BadCode)?;
        let (run, size) = (usize::from(symbol >> 4), u32::from(symbol & 15));
        if size == 0 {
            if run == 0 {
                break;
            }
            if run == 15 {
                if k + 16 > 64 {
                    return Err(BadCode);
                }
                k += 16;
                continue;
            }
            return Err(BadCode);
        }
        if size > AC_CATEGORY_MAX_12 {
            return Err(BadCode);
        }
        k += run;
        if DC_ONLY {
            reader.consume(size);
            k += 1;
            continue;
        }
        let position = *ZIGZAG_TRANSPOSED.get(k).ok_or(BadCode)?;
        block[usize::from(position)] = extend(reader.bits(size), size);
        last = k;
        k += 1;
    }
    if DC_ONLY && k > 64 {
        return Err(BadCode);
    }
    Ok(Support::from_last_index(last))
}

#[inline]
fn clear_i32(block: &mut [i32; 64], support: Support) {
    match support {
        Support::Dc => block[0] = 0,
        Support::Quarter => block[..28].fill(0),
        Support::Full => *block = [0; 64],
    }
    debug_assert!(block.iter().all(|&v| v == 0));
}

fn decode_sequential_scan_12<S: BlockSink12>(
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
    if sink.dc_only() {
        decode_seq_units_12::<S, true>(
            frame,
            scan,
            tables,
            entropy,
            sink,
            &shapes,
            (units_x, units_y),
        )
    } else {
        decode_seq_units_12::<S, false>(
            frame,
            scan,
            tables,
            entropy,
            sink,
            &shapes,
            (units_x, units_y),
        )
    }
}

fn decode_seq_units_12<S: BlockSink12, const DC_ONLY: bool>(
    frame: &Frame,
    scan: &Scan,
    tables: &Tables,
    entropy: &mut Entropy<'_>,
    sink: &mut S,
    shapes: &[(usize, usize)],
    (units_x, units_y): (usize, usize),
) -> Result<(), DecodeError> {
    let mut block = [0i32; 64];
    if let [c] = scan.components.as_slice() {
        let (dc, ac) = (&tables.dc[c.dc_table], &tables.ac[c.ac_table]);
        for uy in 0..units_y {
            for ux in 0..units_x {
                let mut support = Support::Dc;
                if entropy.begin_unit()? {
                    if let Ok(found) =
                        decode_block_seq_12::<DC_ONLY>(entropy, dc, ac, 0, &mut block)
                    {
                        support = found;
                        entropy.end_unit()?;
                    } else {
                        block.fill(0);
                        entropy.damage("invalid Huffman code")?;
                    }
                }
                sink.block(c.index, ux, uy, &block, support);
                clear_i32(&mut block, support);
            }
            sink.row_done(uy);
        }
        return Ok(());
    }
    for uy in 0..units_y {
        for ux in 0..units_x {
            let mut decode = entropy.begin_unit()?;
            let decoded_any = decode;
            for (slot, (c, &(h, v))) in scan.components.iter().zip(shapes).enumerate() {
                debug_assert!(c.index < frame.components.len());
                let (dc, ac) = (&tables.dc[c.dc_table], &tables.ac[c.ac_table]);
                for by in 0..v {
                    for bx in 0..h {
                        let mut support = Support::Dc;
                        if decode {
                            if let Ok(found) =
                                decode_block_seq_12::<DC_ONLY>(entropy, dc, ac, slot, &mut block)
                            {
                                support = found;
                            } else {
                                block = [0; 64];
                                decode = false;
                                entropy.damage("invalid Huffman code")?;
                            }
                        }
                        sink.block(c.index, ux * h + bx, uy * v + by, &block, support);
                        clear_i32(&mut block, support);
                    }
                }
            }
            if decode && decoded_any {
                entropy.end_unit()?;
            }
        }
        sink.row_done(uy);
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pass {
    DcFirst,
    DcRefine,
    AcFirst,
    AcRefine,
}

fn decode_progressive_scan_12(
    frame: &Frame,
    scan: &Scan,
    tables: &Tables,
    entropy: &mut Entropy<'_>,
    store: &mut Coefficients12,
) -> Result<(), DecodeError> {
    let pass = match (scan.ss == 0, scan.ah == 0) {
        (true, true) => Pass::DcFirst,
        (true, false) => Pass::DcRefine,
        (false, true) => Pass::AcFirst,
        (false, false) => Pass::AcRefine,
    };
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
                let next = pos + skipped;
                uy = next / units_x;
                ux = next % units_x;
                continue;
            }
        } else if pass == Pass::AcRefine {
            let pos = uy * units_x + ux;
            let max_skip = entropy.eobrun_skip_limit(total - pos);
            if max_skip > 0 {
                let c = &scan.components[0];
                let stride = store.widths[c.index];
                let zero_span =
                    store.nonzero[c.index].zero_span(ux, uy, units_x, stride, max_skip, band);
                if zero_span > 0 {
                    let skipped = entropy.skip_eobrun(zero_span);
                    debug_assert_eq!(skipped, zero_span);
                    let next = pos + skipped;
                    uy = next / units_x;
                    ux = next % units_x;
                    continue;
                }
            }
        }
        if entropy.begin_unit()? {
            let result = if scan.interleaved() {
                decode_dc_mcu_12(frame, scan, tables, entropy, store, pass, (ux, uy))
            } else {
                let c = &scan.components[0];
                let offset = uy * store.widths[c.index] + ux;
                let block = &mut store.blocks[c.index][offset];
                let nonzero = &mut store.nonzero[c.index];
                let prev_mask = nonzero.blocks[offset];
                let mask = &mut nonzero.blocks[offset];
                let res = match pass {
                    Pass::AcFirst => {
                        ac_first_12(entropy, &tables.ac[c.ac_table], scan, block, mask)
                    }
                    Pass::AcRefine => {
                        ac_refine_12(entropy, &tables.ac[c.ac_table], scan, block, mask)
                    }
                    _ => decode_dc_block_12(scan, tables, entropy, block, pass, 0),
                };
                let new_mask = nonzero.blocks[offset];
                if new_mask != prev_mask {
                    nonzero.mark(offset, new_mask);
                }
                res
            };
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

fn decode_dc_mcu_12(
    frame: &Frame,
    scan: &Scan,
    tables: &Tables,
    entropy: &mut Entropy<'_>,
    store: &mut Coefficients12,
    pass: Pass,
    (mx, my): (usize, usize),
) -> Result<(), ()> {
    assert!(matches!(pass, Pass::DcFirst | Pass::DcRefine));
    for (slot, c) in scan.components.iter().enumerate() {
        let component = &frame.components[c.index];
        for by in 0..component.v {
            for bx in 0..component.h {
                let block = store.block_mut(c.index, mx * component.h + bx, my * component.v + by);
                decode_dc_block_12(scan, tables, entropy, block, pass, slot)?;
            }
        }
    }
    Ok(())
}

fn decode_dc_block_12(
    scan: &Scan,
    tables: &Tables,
    entropy: &mut Entropy<'_>,
    block: &mut [i32; 64],
    pass: Pass,
    slot: usize,
) -> Result<(), ()> {
    let c = &scan.components[slot];
    match pass {
        Pass::DcFirst => {
            let reader = &mut entropy.reader;
            reader.refill();
            let size = u32::from(tables.dc[c.dc_table].decode(reader).ok_or(())?);
            if size > DC_CATEGORY_MAX_12 {
                return Err(());
            }
            let value = entropy.predictors[slot].wrapping_add(extend(reader.bits(size), size));
            entropy.predictors[slot] = value;
            block[0] = value.wrapping_shl(scan.al);
            Ok(())
        }
        Pass::DcRefine => {
            if entropy.reader.bit() != 0 {
                block[0] |= 1i32 << scan.al;
            }
            Ok(())
        }
        Pass::AcFirst | Pass::AcRefine => unreachable!("AC scans are non-interleaved"),
    }
}

fn ac_first_12(
    entropy: &mut Entropy<'_>,
    table: &HuffmanTable,
    scan: &Scan,
    block: &mut [i32; 64],
    mask: &mut u64,
) -> Result<(), ()> {
    if entropy.eobrun > 0 {
        entropy.eobrun -= 1;
        return Ok(());
    }
    let reader = &mut entropy.reader;
    let mut k = scan.ss;
    while k <= scan.se {
        reader.refill();
        let fast = table.fast_ac(reader);
        if fast != 0 {
            reader.consume((fast & 255) as u32);
            if fast >> 16 == 0 {
                return Ok(());
            }
            k += ((fast >> 8) & 255) as usize;
            if k > scan.se {
                return Err(());
            }
            let position = usize::from(*ZIGZAG_TRANSPOSED.get(k).ok_or(())?);
            let value = (fast >> 16).wrapping_shl(scan.al);
            block[position] = value;
            *mask = (*mask & !(1 << k)) | (u64::from(value != 0) << k);
            k += 1;
            continue;
        }
        let symbol = table.decode(reader).ok_or(())?;
        let (run, size) = (u32::from(symbol >> 4), u32::from(symbol & 15));
        if size == 0 {
            if run < 15 {
                entropy.eobrun = (1u32 << run) - 1 + reader.bits(run);
                return Ok(());
            }
            k += 16;
            continue;
        }
        if size > AC_CATEGORY_MAX_12 {
            return Err(());
        }
        k += run as usize;
        if k > scan.se {
            return Err(());
        }
        let position = usize::from(*ZIGZAG_TRANSPOSED.get(k).ok_or(())?);
        let value = extend(reader.bits(size), size).wrapping_shl(scan.al);
        block[position] = value;
        *mask = (*mask & !(1 << k)) | (u64::from(value != 0) << k);
        k += 1;
    }
    Ok(())
}

fn ac_refine_12(
    entropy: &mut Entropy<'_>,
    table: &HuffmanTable,
    scan: &Scan,
    block: &mut [i32; 64],
    mask: &mut u64,
) -> Result<(), ()> {
    let positive = 1i32 << scan.al;
    let negative = -1i32 << scan.al;
    let mut k = scan.ss;
    if entropy.eobrun == 0 {
        while k <= scan.se {
            let reader = &mut entropy.reader;
            reader.refill();
            let symbol = table.decode(reader).ok_or(())?;
            let (mut zeros, size) = (u32::from(symbol >> 4), symbol & 15);
            let mut value = 0i32;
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
                    };
                }
                _ => return Err(()),
            }
            let mut placed = false;
            while k <= scan.se {
                let position = usize::from(ZIGZAG_TRANSPOSED[k]);
                k += 1;
                if block[position] != 0 {
                    refine_12(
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
                    placed = true;
                    break;
                } else {
                    zeros -= 1;
                }
            }
            if value != 0 && !placed {
                return Err(());
            }
        }
    }
    if entropy.eobrun > 0 {
        let mut pending = *mask & (u64::MAX >> (63 - scan.se));
        pending &= u64::MAX.checked_shl(k as u32).unwrap_or(0);
        while pending != 0 {
            let index = pending.trailing_zeros() as usize;
            pending &= pending - 1;
            let position = usize::from(ZIGZAG_TRANSPOSED[index]);
            refine_12(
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

#[inline]
fn refine_12(reader: &mut BitReader<'_>, coefficient: &mut i32, positive: i32, negative: i32) {
    if reader.bit() != 0 && (*coefficient & positive) == 0 {
        let step = if *coefficient >= 0 {
            positive
        } else {
            negative
        };
        *coefficient = coefficient.wrapping_add(step);
    }
}

// ---- Scan orchestration ----------------------------------------------------

fn decode_streaming_12(
    parser: &Parser<'_>,
    frame: &Frame,
    scan: &Scan,
    strict: bool,
    layout: &mut Layout16,
    pixels: &mut [u16],
) -> Result<u32, DecodeError> {
    let tables = &parser.tables;
    for c in &scan.components {
        let index = frame.components[c.index].quant_index;
        if !tables.quant_defined[index] {
            return Err(DecodeError::Malformed("undefined quantization table"));
        }
        layout.set_quant(c.index, &tables.quant[index]);
    }
    let mut renderer = Renderer16::new(layout, pixels)?;
    let mut entropy = Entropy::new(
        parser.data,
        scan.data_start,
        tables.restart_interval,
        strict,
    );
    decode_sequential_scan_12(frame, scan, tables, &mut entropy, &mut renderer)?;
    renderer.finish();
    Ok(entropy.warnings)
}

fn decode_stored_12(
    mut parser: Parser<'_>,
    frame: &Frame,
    first_scan: Scan,
    strict: bool,
    layout: &mut Layout16,
    pixels: &mut [u16],
) -> Result<u32, DecodeError> {
    let mut store = Coefficients12::new(frame)?;
    let mut latched = [false; 4];
    let mut warnings = 0u32;
    let mut scan = first_scan;
    let scans_max = parser.data.len();

    for _ in 0..scans_max {
        for c in &scan.components {
            let index = frame.components[c.index].quant_index;
            if !latched[c.index] {
                if !parser.tables.quant_defined[index] {
                    return Err(DecodeError::Malformed("undefined quantization table"));
                }
                layout.set_quant(c.index, &parser.tables.quant[index]);
                latched[c.index] = true;
            }
        }
        let interval = parser.tables.restart_interval;
        let mut entropy = Entropy::new(parser.data, scan.data_start, interval, strict);
        if frame.coding == Coding::Progressive {
            decode_progressive_scan_12(frame, &scan, &parser.tables, &mut entropy, &mut store)?;
        } else {
            decode_sequential_scan_12(frame, &scan, &parser.tables, &mut entropy, &mut store)?;
        }
        warnings = warnings.saturating_add(entropy.warnings);
        parser.seek(entropy.reader.position());
        match parser.next_event() {
            Ok(Event::Scan(next)) => {
                if let Err(e) = validate_progressive_scan_12(frame, &next) {
                    if strict {
                        return Err(e);
                    }
                    warnings = warnings.saturating_add(1);
                    break;
                }
                scan = next;
            }
            Ok(Event::End) => break,
            Err(e) if strict || matches!(e, DecodeError::LimitExceeded(_)) => return Err(e),
            Err(_) => {
                warnings = warnings.saturating_add(1);
                break;
            }
        }
    }

    let mut renderer = Renderer16::new(layout, pixels)?;
    for my in 0..frame.mcus_y {
        for (index, c) in frame.components.iter().enumerate() {
            if !layout.needed(index) {
                continue;
            }
            for by in my * c.v..(my + 1) * c.v {
                for bx in 0..c.blocks_w {
                    let (block, support) = store.stored_block(index, bx, by);
                    renderer.block(index, bx, by, block, support);
                }
            }
        }
        renderer.mcu_row_done(my);
    }
    renderer.finish();
    Ok(warnings)
}

// ---- 12-bit IDCT (i64, 20-bit fixed point) ---------------------------------

type Lanes64 = [[i64; 8]; 8];

#[inline]
fn idct_lanes_12<const QUARTER: bool>(input: &Lanes64, bias: i64, shift: u32) -> Lanes64 {
    let mut out = [[0i64; 8]; 8];
    for lane in 0..8 {
        let x = |k: usize| if QUARTER && k >= 4 { 0 } else { input[k][lane] };
        let z1 = x(2).wrapping_add(x(6)).wrapping_mul(FIX20_0_541196100);
        let even2 = z1.wrapping_sub(x(6).wrapping_mul(FIX20_1_847759065));
        let even3 = z1.wrapping_add(x(2).wrapping_mul(FIX20_0_765366865));
        let even0 = (x(0).wrapping_add(x(4)).wrapping_shl(CONST_BITS)).wrapping_add(bias);
        let even1 = (x(0).wrapping_sub(x(4)).wrapping_shl(CONST_BITS)).wrapping_add(bias);
        let (e10, e13) = (even0.wrapping_add(even3), even0.wrapping_sub(even3));
        let (e11, e12) = (even1.wrapping_add(even2), even1.wrapping_sub(even2));

        let (t0, t1, t2, t3) = (x(7), x(5), x(3), x(1));
        let z5 = t0
            .wrapping_add(t1)
            .wrapping_add(t2)
            .wrapping_add(t3)
            .wrapping_mul(FIX20_1_175875602);
        let z1 = t0.wrapping_add(t3).wrapping_mul(-FIX20_0_899976223);
        let z2 = t1.wrapping_add(t2).wrapping_mul(-FIX20_2_562915447);
        let z3 = t0
            .wrapping_add(t2)
            .wrapping_mul(-FIX20_1_961570560)
            .wrapping_add(z5);
        let z4 = t1
            .wrapping_add(t3)
            .wrapping_mul(-FIX20_0_390180644)
            .wrapping_add(z5);
        let o0 = t0
            .wrapping_mul(FIX20_0_298631336)
            .wrapping_add(z1)
            .wrapping_add(z3);
        let o1 = t1
            .wrapping_mul(FIX20_2_053119869)
            .wrapping_add(z2)
            .wrapping_add(z4);
        let o2 = t2
            .wrapping_mul(FIX20_3_072711026)
            .wrapping_add(z2)
            .wrapping_add(z3);
        let o3 = t3
            .wrapping_mul(FIX20_1_501321110)
            .wrapping_add(z1)
            .wrapping_add(z4);

        out[0][lane] = e10.wrapping_add(o3) >> shift;
        out[1][lane] = e11.wrapping_add(o2) >> shift;
        out[2][lane] = e12.wrapping_add(o1) >> shift;
        out[3][lane] = e13.wrapping_add(o0) >> shift;
        out[4][lane] = e13.wrapping_sub(o0) >> shift;
        out[5][lane] = e12.wrapping_sub(o1) >> shift;
        out[6][lane] = e11.wrapping_sub(o2) >> shift;
        out[7][lane] = e10.wrapping_sub(o3) >> shift;
    }
    out
}

fn idct_8x8_12<const QUARTER: bool>(
    coefficients: &[i32; 64],
    quant: &[u16; 64],
    out: &mut [u16],
    stride: usize,
) {
    assert!(out.len() >= 7 * stride + 8);
    let mut x = [[0i64; 8]; 8];
    for (u, lanes) in x.iter_mut().enumerate() {
        for (v, lane) in lanes.iter_mut().enumerate() {
            let at = u * 8 + v;
            *lane = i64::from(coefficients[at]).wrapping_mul(i64::from(quant[at]));
        }
    }
    let horizontal = idct_lanes_12::<QUARTER>(&x, 1i64 << (PASS1_SHIFT - 1), PASS1_SHIFT);
    let mut columns = [[0i64; 8]; 8];
    for (v, lanes) in columns.iter_mut().enumerate() {
        for (col, lane) in lanes.iter_mut().enumerate() {
            *lane = horizontal[col][v];
        }
    }
    let bias = (1i64 << (PASS2_SHIFT - 1)) + (LEVEL_SHIFT_12 << PASS2_SHIFT);
    let rows = idct_lanes_12::<QUARTER>(&columns, bias, PASS2_SHIFT);
    for (row, target) in rows.iter().zip(out.chunks_mut(stride)) {
        for (sample, &value) in target[..8].iter_mut().zip(row) {
            *sample = value.clamp(0, i64::from(SAMPLE_MAX_12)) as u16;
        }
    }
}

#[inline]
fn dc_sample_12(dc: i32, quant_dc: u16) -> u16 {
    let value = i64::from(dc).wrapping_mul(i64::from(quant_dc));
    ((value.wrapping_add(4) >> 3).wrapping_add(LEVEL_SHIFT_12)).clamp(0, i64::from(SAMPLE_MAX_12))
        as u16
}

fn fill_block_16(value: u16, size: usize, out: &mut [u16], stride: usize) {
    assert!(size >= 1 && out.len() >= (size - 1) * stride + size);
    for row in out.chunks_mut(stride).take(size) {
        row[..size].fill(value);
    }
}

fn idct_reduced_12<const N: usize>(
    coefficients: &[i32; 64],
    quant: &[u16; 64],
    matrix: &[[i64; 8]; N],
    out: &mut [u16],
    stride: usize,
) {
    const SHIFT: u32 = 3 + 13 + 2;
    assert!(out.len() >= (N - 1) * stride + N);
    let mut middle = [[0i64; 8]; N];
    for (y, basis) in matrix.iter().enumerate() {
        for (u, target) in middle[y].iter_mut().enumerate() {
            let mut sum = 0i64;
            for (v, &b) in basis.iter().enumerate() {
                let at = u * 8 + v;
                let term = i64::from(coefficients[at])
                    .wrapping_mul(i64::from(quant[at]))
                    .wrapping_mul(b);
                sum = sum.wrapping_add(term);
            }
            *target = sum.wrapping_add(1 << 9) >> 10;
        }
    }
    for (row, target) in middle.iter().zip(out.chunks_mut(stride)) {
        for (x, basis) in matrix.iter().enumerate() {
            let mut sum = 0i64;
            for (&a, &b) in row.iter().zip(basis) {
                sum = sum.wrapping_add(a.wrapping_mul(b));
            }
            let value = (sum.wrapping_add(1 << (SHIFT - 1)) >> SHIFT).wrapping_add(LEVEL_SHIFT_12);
            target[x] = value.clamp(0, i64::from(SAMPLE_MAX_12)) as u16;
        }
    }
}

fn idct_12(
    coefficients: &[i32; 64],
    quant: &[u16; 64],
    size: usize,
    support: Support,
    out: &mut [u16],
    stride: usize,
) {
    if size == 1 {
        out[0] = dc_sample_12(coefficients[0], quant[0]);
        return;
    }
    if support == Support::Dc {
        fill_block_16(dc_sample_12(coefficients[0], quant[0]), size, out, stride);
        return;
    }
    match (size, support) {
        (8, Support::Quarter) => idct_8x8_12::<true>(coefficients, quant, out, stride),
        (8, _) => idct_8x8_12::<false>(coefficients, quant, out, stride),
        (4, _) => idct_reduced_12(coefficients, quant, &REDUCED_4, out, stride),
        _ => {
            assert_eq!(size, 2);
            idct_reduced_12(coefficients, quant, &REDUCED_2, out, stride);
        }
    }
}

// ---- 12-bit chroma upsampling ----------------------------------------------

fn h2_fancy_16(input: &[u16], out: &mut [u16]) {
    let width = input.len();
    assert!(width >= 1 && out.len() <= 2 * width);
    let edge = |i: usize, out: &mut [u16]| {
        let here = 3 * u32::from(input[i]);
        let left = u32::from(input[i.saturating_sub(1)]);
        let right = u32::from(input[(i + 1).min(width - 1)]);
        if let Some(o) = out.get_mut(2 * i) {
            *o = ((here + left + 1) >> 2) as u16;
        }
        if let Some(o) = out.get_mut(2 * i + 1) {
            *o = ((here + right + 2) >> 2) as u16;
        }
    };
    let interior = (out.len() / 2)
        .min(width.saturating_sub(1))
        .saturating_sub(1);
    if interior > 0 {
        let pairs = out[2..].as_chunks_mut::<2>().0;
        let (left, here, right) = (
            &input[..interior],
            &input[1..=interior],
            &input[2..interior + 2],
        );
        for (((pair, &l), &h), &r) in pairs.iter_mut().zip(left).zip(here).zip(right) {
            let h = 3 * u32::from(h);
            pair[0] = ((h + u32::from(l) + 1) >> 2) as u16;
            pair[1] = ((h + u32::from(r) + 2) >> 2) as u16;
        }
    }
    edge(0, out);
    edge(width - 1, out);
}

fn v2_fancy_16(near: &[u16], far: &[u16], far_is_above: bool, out: &mut [u16]) {
    assert!(near.len() >= out.len() && far.len() >= out.len());
    let bias = if far_is_above { 1u32 } else { 2u32 };
    for ((o, &n), &f) in out.iter_mut().zip(near).zip(far) {
        *o = ((3 * u32::from(n) + u32::from(f) + bias) >> 2) as u16;
    }
}

fn h2v2_fancy_16(near: &[u16], far: &[u16], sums: &mut [u32], out: &mut [u16]) {
    let width = sums.len();
    assert!(width >= 1 && near.len() >= width && far.len() >= width);
    assert!(out.len() <= 2 * width);
    for ((s, &n), &f) in sums.iter_mut().zip(near).zip(far) {
        *s = 3 * u32::from(n) + u32::from(f);
    }
    let sums = &*sums;
    let edge = |i: usize, out: &mut [u16]| {
        let here = 3 * sums[i];
        let left = sums[i.saturating_sub(1)];
        let right = sums[(i + 1).min(width - 1)];
        if let Some(o) = out.get_mut(2 * i) {
            *o = ((here + left + 8) >> 4) as u16;
        }
        if let Some(o) = out.get_mut(2 * i + 1) {
            *o = ((here + right + 8) >> 4) as u16;
        }
    };
    let interior = (out.len() / 2)
        .min(width.saturating_sub(1))
        .saturating_sub(1);
    if interior > 0 {
        let pairs = out[2..].as_chunks_mut::<2>().0;
        let (left, here, right) = (
            &sums[..interior],
            &sums[1..=interior],
            &sums[2..interior + 2],
        );
        for (((pair, &l), &h), &r) in pairs.iter_mut().zip(left).zip(here).zip(right) {
            let h = 3 * h;
            pair[0] = ((h + l + 8) >> 4) as u16;
            pair[1] = ((h + r + 8) >> 4) as u16;
        }
    }
    edge(0, out);
    edge(width - 1, out);
}

fn replicate_16(input: &[u16], ratio: usize, out: &mut [u16]) {
    assert!(ratio >= 1 && out.len() <= input.len() * ratio);
    for (group, &s) in out.chunks_mut(ratio).zip(input) {
        group.fill(s);
    }
}

fn nearest_16(input: &[u16], h: usize, h_max: usize, out: &mut [u16]) {
    assert!(h >= 1 && h <= h_max && !input.is_empty());
    let last = input.len() - 1;
    for (x, o) in out.iter_mut().enumerate() {
        *o = input[(x * h / h_max).min(last)];
    }
}

// ---- 12-bit colour conversion (`0..=4095`) ---------------------------------

#[inline]
fn clamp_12(value: i32) -> u16 {
    value.clamp(0, SAMPLE_MAX_12) as u16
}

#[inline]
fn ycc_to_rgb_12(y: u16, cb: u16, cr: u16) -> [u16; 3] {
    let (y, cb, cr) = (
        i32::from(y),
        i32::from(cb) - LEVEL_SHIFT_12 as i32,
        i32::from(cr) - LEVEL_SHIFT_12 as i32,
    );
    [
        clamp_12(y + ((CR_TO_R * cr + HALF_16) >> 16)),
        clamp_12(y + ((-CB_TO_G * cb - CR_TO_G * cr + HALF_16) >> 16)),
        clamp_12(y + ((CB_TO_B * cb + HALF_16) >> 16)),
    ]
}

#[inline]
fn luma_12(r: u16, g: u16, b: u16) -> u16 {
    ((19_595 * u32::from(r) + 38_470 * u32::from(g) + 7_471 * u32::from(b) + 32_768) >> 16) as u16
}

#[inline]
fn mul_4095(a: u16, b: u16) -> u16 {
    ((u32::from(a) * u32::from(b) + 2047) / 4095) as u16
}

#[inline]
fn cmyk_to_rgb_12(cmyk: [u16; 4], inverted: bool) -> [u16; 3] {
    let [c, m, y, k] = if inverted {
        cmyk
    } else {
        cmyk.map(|v| (SAMPLE_MAX_12 as u16).saturating_sub(v))
    };
    [mul_4095(c, k), mul_4095(m, k), mul_4095(y, k)]
}

#[inline]
fn ycck_to_cmyk_12([y, cb, cr, k]: [u16; 4]) -> [u16; 4] {
    let [c, m, ye] = ycc_to_rgb_12(y, cb, cr);
    [c, m, ye, k]
}

fn convert_row_12(layout: &Layout16, rows: [&[u16]; 4], out: &mut [u16]) {
    let [a, b, c, k] = rows;
    match (layout.color_space, layout.format) {
        (ColorSpace::Gray | ColorSpace::YCbCr, OutputFormat::Gray8) => {
            out.copy_from_slice(&a[..out.len()]);
        }
        (ColorSpace::Gray, OutputFormat::Rgb8) => {
            for (px, &g) in out.as_chunks_mut::<3>().0.iter_mut().zip(a) {
                *px = [g, g, g];
            }
        }
        (ColorSpace::Gray, _) => {
            for (px, &g) in out.as_chunks_mut::<4>().0.iter_mut().zip(a) {
                *px = [g, g, g, SAMPLE_MAX_12 as u16];
            }
        }
        (ColorSpace::YCbCr, OutputFormat::Rgb8) => {
            for (((px, &y), &cb), &cr) in out.as_chunks_mut::<3>().0.iter_mut().zip(a).zip(b).zip(c)
            {
                *px = ycc_to_rgb_12(y, cb, cr);
            }
        }
        (ColorSpace::YCbCr, _) => {
            for (((px, &y), &cb), &cr) in out.as_chunks_mut::<4>().0.iter_mut().zip(a).zip(b).zip(c)
            {
                let [r, g, bl] = ycc_to_rgb_12(y, cb, cr);
                *px = [r, g, bl, SAMPLE_MAX_12 as u16];
            }
        }
        (ColorSpace::Rgb, OutputFormat::Rgb8) => {
            for (((px, &r), &g), &bl) in out.as_chunks_mut::<3>().0.iter_mut().zip(a).zip(b).zip(c)
            {
                *px = [r, g, bl];
            }
        }
        (ColorSpace::Rgb, OutputFormat::Rgba8) => {
            for (((px, &r), &g), &bl) in out.as_chunks_mut::<4>().0.iter_mut().zip(a).zip(b).zip(c)
            {
                *px = [r, g, bl, SAMPLE_MAX_12 as u16];
            }
        }
        (ColorSpace::Rgb, _) => {
            for (((o, &r), &g), &bl) in out.iter_mut().zip(a).zip(b).zip(c) {
                *o = luma_12(r, g, bl);
            }
        }
        (ColorSpace::Cmyk | ColorSpace::Ycck, _) => {
            let ycck = layout.color_space == ColorSpace::Ycck;
            let inverted = layout.cmyk_inverted;
            let rgb = |p: [u16; 4]| {
                let cmyk = if ycck { ycck_to_cmyk_12(p) } else { p };
                cmyk_to_rgb_12(cmyk, inverted)
            };
            match (layout.format, ycck) {
                (OutputFormat::Cmyk8, false) => {
                    for ((((px, &c0), &c1), &c2), &c3) in out
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .zip(a)
                        .zip(b)
                        .zip(c)
                        .zip(k)
                    {
                        *px = [c0, c1, c2, c3];
                    }
                }
                (OutputFormat::Cmyk8, true) => {
                    for ((((px, &c0), &c1), &c2), &c3) in out
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .zip(a)
                        .zip(b)
                        .zip(c)
                        .zip(k)
                    {
                        *px = ycck_to_cmyk_12([c0, c1, c2, c3]);
                    }
                }
                (OutputFormat::Rgb8, _) => {
                    for ((((px, &c0), &c1), &c2), &c3) in out
                        .as_chunks_mut::<3>()
                        .0
                        .iter_mut()
                        .zip(a)
                        .zip(b)
                        .zip(c)
                        .zip(k)
                    {
                        *px = rgb([c0, c1, c2, c3]);
                    }
                }
                (OutputFormat::Rgba8, _) => {
                    for ((((px, &c0), &c1), &c2), &c3) in out
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .zip(a)
                        .zip(b)
                        .zip(c)
                        .zip(k)
                    {
                        let [r, g, bl] = rgb([c0, c1, c2, c3]);
                        *px = [r, g, bl, SAMPLE_MAX_12 as u16];
                    }
                }
                (OutputFormat::Gray8, _) => {
                    for ((((o, &c0), &c1), &c2), &c3) in out.iter_mut().zip(a).zip(b).zip(c).zip(k)
                    {
                        let [r, g, bl] = rgb([c0, c1, c2, c3]);
                        *o = luma_12(r, g, bl);
                    }
                }
            }
        }
    }
}

// ---- 12-bit strip renderer -------------------------------------------------

#[derive(Clone, Debug)]
struct PlaneLayout16 {
    stride: usize,
    strip_rows: usize,
    width: usize,
    height: usize,
    h: usize,
    v: usize,
    needed: bool,
    direct: bool,
    quant: [u16; 64],
}

#[derive(Clone, Debug)]
struct Layout16 {
    planes: Vec<PlaneLayout16>,
    format: OutputFormat,
    color_space: ColorSpace,
    cmyk_inverted: bool,
    upsampling: Upsampling,
    block_size: usize,
    h_max: usize,
    v_max: usize,
    mcu_rows_px: usize,
    mcus_y: usize,
    width: usize,
    height: usize,
}

impl Layout16 {
    fn new(frame: &Frame, color_space: ColorSpace, adobe: bool, options: &DecodeOptions) -> Self {
        let block_size = options.scale.block_size();
        let (width, height) = output_size(frame, block_size);
        assert!(width > 0 && height > 0);
        let luma_only = options.format == OutputFormat::Gray8 && color_space == ColorSpace::YCbCr;
        let planes = frame
            .components
            .iter()
            .enumerate()
            .map(|(index, c)| PlaneLayout16 {
                stride: c.blocks_w * block_size,
                strip_rows: c.v * block_size,
                width: (frame.width * c.h * block_size).div_ceil(frame.h_max * 8),
                height: (frame.height * c.v * block_size).div_ceil(frame.v_max * 8),
                h: c.h,
                v: c.v,
                needed: !luma_only || index == 0,
                direct: c.h == frame.h_max && c.v == frame.v_max,
                quant: [0; 64],
            })
            .collect();
        Self {
            planes,
            format: options.format,
            color_space,
            cmyk_inverted: adobe,
            upsampling: options.upsampling,
            block_size,
            h_max: frame.h_max,
            v_max: frame.v_max,
            mcu_rows_px: frame.v_max * block_size,
            mcus_y: frame.mcus_y,
            width,
            height,
        }
    }

    fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    fn dc_only(&self) -> bool {
        self.block_size == 1
    }

    fn line_samples(&self) -> usize {
        self.width * self.format.channels()
    }

    fn set_quant(&mut self, index: usize, quant: &[u16; 64]) {
        self.planes[index].quant = *quant;
    }

    fn needed(&self, index: usize) -> bool {
        self.planes[index].needed
    }

    fn renderer_bytes(&self) -> u64 {
        let strips: u64 = self
            .planes
            .iter()
            .filter(|p| p.needed)
            .map(|p| {
                (p.stride as u64)
                    .saturating_mul(p.strip_rows as u64)
                    .saturating_mul(RING_STRIPS as u64)
                    .saturating_mul(size_of::<u16>() as u64)
            })
            .sum();
        let rows = (self.width as u64).saturating_mul(4 * 2 + 4);
        strips.saturating_add(rows)
    }
}

struct Plane16 {
    samples: Vec<u16>,
    layout: PlaneLayout16,
}

impl Plane16 {
    #[inline]
    fn row(&self, sample_row: usize) -> &[u16] {
        let layout = &self.layout;
        let ring_row = sample_row.min(layout.height - 1) % (RING_STRIPS * layout.strip_rows);
        &self.samples[ring_row * layout.stride..(ring_row + 1) * layout.stride]
    }
}

struct Renderer16<'a> {
    layout: &'a Layout16,
    planes: Vec<Plane16>,
    next_fed: usize,
    next_emitted: usize,
    rows: [Vec<u16>; 4],
    sums: Vec<u32>,
    out: &'a mut [u16],
}

impl<'a> Renderer16<'a> {
    fn new(layout: &'a Layout16, out: &'a mut [u16]) -> Result<Self, DecodeError> {
        assert_eq!(out.len(), layout.height * layout.line_samples());
        let mut planes = Vec::with_capacity(layout.planes.len());
        for p in &layout.planes {
            let size = if p.needed {
                p.stride
                    .checked_mul(p.strip_rows)
                    .and_then(|n| n.checked_mul(RING_STRIPS))
                    .ok_or(DecodeError::OutOfMemory)?
            } else {
                0
            };
            planes.push(Plane16 {
                samples: zeroed::<u16>(size)?,
                layout: p.clone(),
            });
        }
        let width = if layout.planes.iter().any(|p| p.needed && !p.direct) {
            layout.width
        } else {
            0
        };
        Ok(Self {
            layout,
            planes,
            next_fed: 0,
            next_emitted: 0,
            rows: [
                zeroed(width)?,
                zeroed(width)?,
                zeroed(width)?,
                zeroed(width)?,
            ],
            sums: zeroed(width)?,
            out,
        })
    }

    fn block(
        &mut self,
        index: usize,
        bx: usize,
        by: usize,
        coefficients: &[i32; 64],
        support: Support,
    ) {
        let size = self.layout.block_size;
        let plane = &mut self.planes[index];
        let layout = &plane.layout;
        if !layout.needed {
            return;
        }
        let mcu_row = match layout.v {
            1 => by,
            2 => by / 2,
            3 => by / 3,
            _ => by / 4,
        };
        let within = by - mcu_row * layout.v;
        let ring_row = ((mcu_row % RING_STRIPS) * layout.v + within) * size;
        let start = ring_row * layout.stride + bx * size;
        let stride = layout.stride;
        let target = &mut plane.samples[start..];
        idct_12(coefficients, &layout.quant, size, support, target, stride);
    }

    fn mcu_row_done(&mut self, mcu_row: usize) {
        assert_eq!(mcu_row, self.next_fed);
        self.next_fed += 1;
        if let Some(previous) = mcu_row.checked_sub(1) {
            assert_eq!(previous, self.next_emitted);
            self.emit(previous);
        }
    }

    fn finish(mut self) {
        assert_eq!(self.next_fed, self.layout.mcus_y);
        if self.next_emitted < self.layout.mcus_y {
            assert_eq!(self.next_emitted + 1, self.layout.mcus_y);
            self.emit(self.layout.mcus_y - 1);
        }
        assert_eq!(self.next_emitted, self.layout.mcus_y);
    }

    fn emit(&mut self, mcu_row: usize) {
        let rows_px = self.layout.mcu_rows_px;
        let first = mcu_row * rows_px;
        let end = (first + rows_px).min(self.layout.height);
        for y in first..end {
            self.emit_row(y);
        }
        self.next_emitted = mcu_row + 1;
    }

    fn emit_row(&mut self, y: usize) {
        let line = self.layout.line_samples();
        let count = self.planes.len();
        for index in 0..count {
            let layout = &self.planes[index].layout;
            if layout.needed && !layout.direct {
                self.upsample_into_row(index, y);
            }
        }
        let (layout, planes, rows) = (self.layout, &self.planes, &self.rows);
        let width = layout.width;
        let pick = |i: usize| -> &[u16] {
            let i = if i < count && planes[i].layout.needed {
                i
            } else {
                0
            };
            let plane = &planes[i];
            if plane.layout.direct {
                &plane.row(y)[..width]
            } else {
                &rows[i][..width]
            }
        };
        let picked = [pick(0), pick(1), pick(2), pick(3)];
        let target = &mut self.out[y * line..(y + 1) * line];
        convert_row_12(layout, picked, target);
    }

    fn upsample_into_row(&mut self, index: usize, y: usize) {
        let plane = &self.planes[index];
        let layout = self.layout;
        let p = &plane.layout;
        let (h_ratio, v_ratio) = (layout.h_max / p.h, layout.v_max / p.v);
        let integral = layout.h_max.is_multiple_of(p.h) && layout.v_max.is_multiple_of(p.v);
        let out = &mut self.rows[index][..layout.width];
        let fancy = layout.upsampling == Upsampling::Fancy && integral;
        if fancy && v_ratio == 2 && (h_ratio == 1 || h_ratio == 2) {
            let near = y / 2;
            let far_is_above = y.is_multiple_of(2);
            let far = if far_is_above {
                near.saturating_sub(1)
            } else {
                near + 1
            };
            let (near_row, far_row) = (plane.row(near), plane.row(far));
            if h_ratio == 2 {
                let sums = &mut self.sums[..p.width];
                h2v2_fancy_16(&near_row[..p.width], far_row, sums, out);
            } else {
                v2_fancy_16(near_row, far_row, far_is_above, out);
            }
            return;
        }
        let source_row = if integral {
            y / v_ratio
        } else {
            y * p.v / layout.v_max
        };
        let input = &plane.row(source_row)[..p.width];
        match (integral, h_ratio) {
            (true, 1) => out.copy_from_slice(&input[..layout.width]),
            (true, 2) if fancy => h2_fancy_16(input, out),
            (true, _) => replicate_16(input, h_ratio, out),
            (false, _) => nearest_16(input, p.h, layout.h_max, out),
        }
    }
}

impl BlockSink12 for Renderer16<'_> {
    #[inline]
    fn block(&mut self, index: usize, bx: usize, by: usize, coeffs: &[i32; 64], support: Support) {
        Renderer16::block(self, index, bx, by, coeffs, support);
    }

    #[inline]
    fn row_done(&mut self, row: usize) {
        self.mcu_row_done(row);
    }

    fn dc_only(&self) -> bool {
        self.layout.dc_only()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    fn c_scale(u: usize) -> f64 {
        if u == 0 { 1.0 / 2f64.sqrt() } else { 1.0 }
    }

    fn stored_i32(natural: &[i32; 64]) -> [i32; 64] {
        let mut out = [0i32; 64];
        for v in 0..8 {
            for u in 0..8 {
                out[u * 8 + v] = natural[v * 8 + u];
            }
        }
        out
    }

    fn exact_12(f: &[i32; 64], scale: f64, x: f64, y: f64) -> f64 {
        let mut sum = 0.0;
        for v in 0..8 {
            for u in 0..8 {
                sum += c_scale(u)
                    * c_scale(v)
                    * f64::from(f[v * 8 + u])
                    * scale
                    * ((2.0 * x + 1.0) * u as f64 * PI / 16.0).cos()
                    * ((2.0 * y + 1.0) * v as f64 * PI / 16.0).cos();
            }
        }
        sum / 4.0 + 2048.0
    }

    fn forward_12(spatial: &[f64; 64]) -> [i32; 64] {
        let mut out = [0i32; 64];
        for v in 0..8 {
            for u in 0..8 {
                let mut sum = 0.0;
                for y in 0..8 {
                    for x in 0..8 {
                        sum += spatial[y * 8 + x]
                            * ((2 * x + 1) as f64 * u as f64 * PI / 16.0).cos()
                            * ((2 * y + 1) as f64 * v as f64 * PI / 16.0).cos();
                    }
                }
                out[v * 8 + u] = (sum * c_scale(u) * c_scale(v) / 4.0)
                    .round()
                    .clamp(-16384.0, 16383.0) as i32;
            }
        }
        out
    }

    #[test]
    fn multipliers_20bit_match_cosine_formulas() {
        let c = |k: f64| (k * PI / 16.0).cos();
        let s = 2f64.sqrt();
        let fix = |x: f64| (x * f64::from(1u32 << CONST_BITS)).round() as i64;
        assert_eq!(
            FIX20_0_298631336,
            fix(s * (-c(1.0) + c(3.0) + c(5.0) - c(7.0)))
        );
        assert_eq!(FIX20_0_390180644, fix(s * (c(3.0) - c(5.0))));
        assert_eq!(FIX20_0_541196100, fix(s * c(6.0)));
        assert_eq!(FIX20_0_765366865, fix(s * (c(2.0) - c(6.0))));
        assert_eq!(FIX20_0_899976223, fix(s * (c(3.0) - c(7.0))));
        assert_eq!(FIX20_1_175875602, fix(s * c(3.0)));
        assert_eq!(
            FIX20_1_501321110,
            fix(s * (c(1.0) + c(3.0) - c(5.0) - c(7.0)))
        );
        assert_eq!(FIX20_1_847759065, fix(s * (c(2.0) + c(6.0))));
        assert_eq!(FIX20_1_961570560, fix(s * (c(3.0) + c(5.0))));
        assert_eq!(
            FIX20_2_053119869,
            fix(s * (c(1.0) + c(3.0) - c(5.0) + c(7.0)))
        );
        assert_eq!(FIX20_2_562915447, fix(s * (c(1.0) + c(3.0))));
        assert_eq!(
            FIX20_3_072711026,
            fix(s * (c(1.0) + c(3.0) + c(5.0) - c(7.0)))
        );
    }

    #[test]
    fn idct_12_accuracy_over_full_12bit_range() {
        let mut seed = 0xDEAD_BEEF_CAFE_BABEu64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let flat = [1u16; 64];
        let mut peak = 0.0f64;
        for _ in 0..500 {
            let mut spatial = [0.0f64; 64];
            for s in &mut spatial {
                *s = (next() % 4096) as f64 - 2048.0;
            }
            let coeffs = forward_12(&spatial);
            let mut ours = [0u16; 64];
            idct_12(&stored_i32(&coeffs), &flat, 8, Support::Full, &mut ours, 8);
            for (i, &o) in ours.iter().enumerate() {
                let e = exact_12(&coeffs, 1.0, (i % 8) as f64, (i / 8) as f64)
                    .round()
                    .clamp(0.0, 4095.0);
                peak = peak.max((f64::from(o) - e).abs());
            }
        }
        assert!(peak <= 1.0, "12-bit IDCT peak error {peak}");
    }

    #[test]
    fn idct_12_extremes_and_hostile_coefficients() {
        let ones = [1u16; 64];
        for (dc, expected) in [(-16384, 0u16), (0, 2048), (16376, 4095)] {
            let mut block = [0i32; 64];
            block[0] = dc;
            let mut out = [0u16; 64];
            idct_12(&block, &ones, 8, Support::Full, &mut out, 8);
            assert!(out.iter().all(|&s| s == expected), "dc={dc}: {out:?}");
            assert_eq!(dc_sample_12(dc, 1), expected);
        }
        let hostile = [i32::MIN; 64];
        let quant = [u16::MAX; 64];
        let mut out = [0u16; 64];
        for size in [8, 4, 2, 1] {
            for support in [Support::Dc, Support::Quarter, Support::Full] {
                idct_12(&hostile, &quant, size, support, &mut out, 8);
                assert!(out.iter().all(|&s| s <= 4095));
            }
        }
    }

    #[test]
    fn upsample_16_preserves_flat_and_extremes() {
        for v in [0u16, 1, 2048, 4094, 4095] {
            let input = [v; 5];
            let mut out = [0u16; 10];
            h2_fancy_16(&input, &mut out);
            assert_eq!(out, [v; 10]);
            let mut sums = [0u32; 5];
            h2v2_fancy_16(&input, &input, &mut sums, &mut out);
            assert_eq!(out, [v; 10]);
            v2_fancy_16(&input, &input, true, &mut out[..5]);
            assert_eq!(out[..5], [v; 5]);
        }
        let mut out = [0u16; 4];
        h2_fancy_16(&[0, 4000], &mut out);
        assert_eq!(out, [0, 1000, 3000, 4000]);
    }

    #[test]
    fn color_12_matches_equations_and_extremes() {
        assert_eq!(ycc_to_rgb_12(0, 2048, 2048), [0, 0, 0]);
        assert_eq!(ycc_to_rgb_12(2048, 2048, 2048), [2048, 2048, 2048]);
        assert_eq!(ycc_to_rgb_12(4095, 2048, 2048), [4095, 4095, 4095]);
        for (y, cb, cr) in [
            (0u16, 0u16, 0u16),
            (4095, 4095, 4095),
            (1224, 1360, 4095),
            (464, 4095, 1712),
        ] {
            let ours = ycc_to_rgb_12(y, cb, cr);
            let (yf, cbf, crf) = (f64::from(y), f64::from(cb) - 2048.0, f64::from(cr) - 2048.0);
            let exact = [
                yf + 1.402 * crf,
                yf - 0.344_136 * cbf - 0.714_136 * crf,
                yf + 1.772 * cbf,
            ];
            for (o, e) in ours.iter().zip(exact) {
                assert!((f64::from(*o) - e.round().clamp(0.0, 4095.0)).abs() <= 1.0);
            }
        }
        for v in [0u16, 1, 2048, 4095] {
            assert_eq!(luma_12(v, v, v), v);
        }
        assert_eq!(
            cmyk_to_rgb_12([4095, 4095, 4095, 4095], true),
            [4095, 4095, 4095]
        );
        assert_eq!(cmyk_to_rgb_12([0, 0, 0, 0], false), [4095, 4095, 4095]);
    }
}
