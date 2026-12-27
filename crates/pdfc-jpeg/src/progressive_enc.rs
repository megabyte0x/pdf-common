//! Progressive DCT encoder (`SOF2`, ITU-T T.81 Annex G): reuses the baseline
//! color conversion, downsampling, forward DCT and quantization, then emits
//! interleaved DC first/refinement scans and per-component AC
//! spectral/refinement scans with EOB runs, optional per-scan optimized
//! Huffman tables and restart intervals.
//!
//! The coefficients themselves are not kept. While a block is in registers,
//! the AC first scans that cover it append their symbols as tokens, with
//! statistics, and the refinement scans get four 64-bit planes
//! ([`BitPlanes`]) holding all they code: which coefficients were non-zero
//! before, which become so, the correction bits and the signs.

use crate::bitwriter::BitWriter;
use crate::color::load_block;
use crate::dct::{BitPlanes, bit_planes, forward_dct_quantize};
use crate::encoder::{Layout, Planes, Scan, fill_planes, validate};
use crate::entropy::{category, magnitude_bits, packed_codes, unpack_code};
use crate::huffman::{HuffmanCodes, optimal_spec};
use crate::markers;
use crate::quant::{QuantTable, quality_scale};
use crate::tables::{CHROMA_QUANT, HuffmanSpec, LUMA_QUANT, STD_DC_CHROMA, STD_DC_LUMA};
use crate::{EncodeError, EncodeOptions, MAX_PIXELS, PixelFormat};

/// Largest end-of-band run a single `EOB14` symbol with 14 extra bits codes.
const EOBRUN_MAX: u32 = 0x7FFF;

/// Largest DC difference category for 8-bit samples (-2047..=2047).
const DC_CATEGORY_MAX: u32 = 11;
/// Largest AC magnitude category for 8-bit samples (-1023..=1023).
const AC_CATEGORY_MAX: u32 = 10;

/// Resource limits for [`encode_progressive`](crate::encode_progressive).
/// Exceeding one returns [`EncodeError::LimitExceeded`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EncodeLimits {
    /// Largest image, in pixels (`width * height`). Values above
    /// [`MAX_PIXELS`] are still rejected by [`MAX_PIXELS`].
    pub max_pixels: u64,
    /// Largest combined working memory, in bytes. Counted: the row planes
    /// (one MCU row of `f32` samples per component), the coefficient store
    /// (34 bytes per block: the DC value and four 64-bit bit planes), the
    /// tokens of the AC first scans (2 bytes each, by capacity; growth is
    /// capped by what is left of this budget before it is allocated) and
    /// the output buffer. An encode needing more returns
    /// [`EncodeError::LimitExceeded`]`("memory")`.
    pub max_memory_bytes: u64,
}

impl Default for EncodeLimits {
    /// [`MAX_PIXELS`] pixels and 2 GiB of combined working memory.
    fn default() -> Self {
        Self {
            max_pixels: MAX_PIXELS,
            max_memory_bytes: 2 << 30,
        }
    }
}

/// Static progressive AC Huffman table used when
/// [`EncodeOptions::optimize_huffman`] is `false`. Covers `EOB0..=EOB14`,
/// `ZRL` (`0xF0`) and every `(run, size)` with `size` in `1..=10` (176
/// symbols total, max code length 12, Kraft sum < 0.5).
const STD_AC_PROGRESSIVE: HuffmanSpec = progressive_ac_spec();

const fn progressive_ac_spec() -> HuffmanSpec {
    let bits = [0, 0, 0, 0, 0, 16, 0, 0, 100, 0, 0, 60, 0, 0, 0, 0];
    let mut vals = [0u8; 256];
    let mut len = 0usize;
    // Place EOB0..=EOB14 and ZRL first (6-bit codes).
    let mut run = 0u8;
    while run < 16 {
        vals[len] = run << 4;
        len += 1;
        run += 1;
    }
    // Follow with all (run, size) pairs for size 1..=10.
    let mut size = 1u8;
    while size <= 10 {
        let mut r = 0u8;
        while r < 16 {
            vals[len] = (r << 4) | size;
            len += 1;
            r += 1;
        }
        size += 1;
    }
    HuffmanSpec { bits, vals, len }
}

const _: () = {
    let mut sum = 0usize;
    let mut i = 0;
    while i < 16 {
        sum += STD_AC_PROGRESSIVE.bits[i] as usize;
        i += 1;
    }
    assert!(sum == STD_AC_PROGRESSIVE.len);
    assert!(STD_AC_PROGRESSIVE.len == 16 + 16 * 10);
};

/// One scan of the progressive script.
#[derive(Clone, Copy)]
enum ProgScan {
    /// Interleaved DC first scan over all components (`Ss = 0, Se = 0, Ah = 0`).
    DcFirst { al: u8 },
    /// Interleaved DC refinement scan over all components (`Ss = 0, Se = 0, Ah = al + 1`).
    DcRefine { al: u8 },
    /// Non-interleaved AC first scan for `comp` (`Ah = 0`).
    AcFirst { comp: usize, ss: u8, se: u8, al: u8 },
    /// Non-interleaved AC refinement scan for `comp` (`Ah = al + 1`).
    AcRefine { comp: usize, ss: u8, se: u8, al: u8 },
}

const GRAY_SCRIPT: [ProgScan; 6] = [
    ProgScan::DcFirst { al: 1 },
    ProgScan::AcFirst {
        comp: 0,
        ss: 1,
        se: 5,
        al: 2,
    },
    ProgScan::AcFirst {
        comp: 0,
        ss: 6,
        se: 63,
        al: 2,
    },
    ProgScan::AcRefine {
        comp: 0,
        ss: 1,
        se: 63,
        al: 1,
    },
    ProgScan::DcRefine { al: 0 },
    ProgScan::AcRefine {
        comp: 0,
        ss: 1,
        se: 63,
        al: 0,
    },
];

const COLOR_SCRIPT: [ProgScan; 10] = [
    ProgScan::DcFirst { al: 1 },
    ProgScan::AcFirst {
        comp: 0,
        ss: 1,
        se: 5,
        al: 2,
    },
    ProgScan::AcFirst {
        comp: 2,
        ss: 1,
        se: 63,
        al: 1,
    },
    ProgScan::AcFirst {
        comp: 1,
        ss: 1,
        se: 63,
        al: 1,
    },
    ProgScan::AcFirst {
        comp: 0,
        ss: 6,
        se: 63,
        al: 2,
    },
    ProgScan::AcRefine {
        comp: 0,
        ss: 1,
        se: 63,
        al: 1,
    },
    ProgScan::DcRefine { al: 0 },
    ProgScan::AcRefine {
        comp: 2,
        ss: 1,
        se: 63,
        al: 0,
    },
    ProgScan::AcRefine {
        comp: 1,
        ss: 1,
        se: 63,
        al: 0,
    },
    ProgScan::AcRefine {
        comp: 0,
        ss: 1,
        se: 63,
        al: 0,
    },
];

/// Largest AC magnitude a first scan codes: both scripts use `Al >= 1`.
const FIRST_SCAN_CATEGORY_MAX: u32 = AC_CATEGORY_MAX - 1;

/// Token of an AC first scan: below `TOKEN_ZRL`, bits 10–13 hold the zero
/// run and bits 0–9 the magnitude bits under a leading one, which marks
/// their count; from `TOKEN_EOB_RUN` up, bits 0–14 hold an end-of-band run.
const TOKEN_RUN_SHIFT: u32 = 10;
const TOKEN_ZRL: u16 = 1 << 14;
/// Plus the restart marker number.
const TOKEN_RESTART: u16 = TOKEN_ZRL + 1;
const TOKEN_EOB_RUN: u16 = 1 << 15;

const _: () = assert!(FIRST_SCAN_CATEGORY_MAX < TOKEN_RUN_SHIFT);
const _: () = assert!(EOBRUN_MAX < TOKEN_EOB_RUN as u32);

/// The most tokens one block adds: a restart with the end-of-band run before
/// it, and one for each of 63 coefficients (a `ZRL` stands for 16).
const BLOCK_TOKENS_MAX: usize = 65;
/// Room given to each block while its tokens are written; a power of two, so
/// that masking an index proves it in range.
const BLOCK_TOKEN_SLOTS: usize = 128;
const _: () = assert!(BLOCK_TOKENS_MAX < BLOCK_TOKEN_SLOTS && BLOCK_TOKEN_SLOTS.is_power_of_two());

/// Bits `ss..=se`, the zig-zag positions of an AC band.
const fn band_mask(ss: u8, se: u8) -> u64 {
    assert!(1 <= ss && ss <= se && se <= 63);
    (u64::MAX << ss) & (u64::MAX >> (63 - se))
}

/// The gathered symbols of one AC first scan (`Ah = 0`, T.81 G.1.2.2).
struct FirstScan {
    comp: usize,
    band: u64,
    al: u8,
    tokens: Vec<u16>,
    freq: [u32; 256],
    /// Blocks in the end-of-band run not yet written as a token.
    eobrun: u32,
    /// Blocks gathered so far.
    unit_index: u64,
}

impl FirstScan {
    fn new(comp: usize, ss: u8, se: u8, al: u8) -> Self {
        // The bit planes tell magnitudes of at least 2 and 4.
        assert!(al == 1 || al == 2);
        Self {
            comp,
            band: band_mask(ss, se),
            al,
            tokens: Vec::new(),
            freq: [0; 256],
            eobrun: 0,
            unit_index: 0,
        }
    }

    /// Bytes held by the tokens.
    fn bytes_held(&self) -> u64 {
        (self.tokens.capacity() as u64).saturating_mul(size_of::<u16>() as u64)
    }

    /// Bytes the tokens need to hold before a row of `blocks` blocks is
    /// coded (see [`FirstScan::push_row`]).
    fn bytes_needed(&self, blocks: usize) -> u64 {
        let room = blocks
            .saturating_mul(BLOCK_TOKENS_MAX)
            .saturating_add(BLOCK_TOKEN_SLOTS);
        (self.tokens.len().saturating_add(room) as u64).saturating_mul(size_of::<u16>() as u64)
    }

    /// Makes room for `additional` more tokens without letting the tokens
    /// hold more than `budget_bytes`: capacity grows geometrically, as
    /// `Vec` does, but is capped by the budget before anything is
    /// allocated.
    fn reserve_tokens(&mut self, additional: usize, budget_bytes: u64) -> Result<(), EncodeError> {
        let needed = self
            .tokens
            .len()
            .checked_add(additional)
            .ok_or(EncodeError::OutOfMemory)?;
        let capacity = self.tokens.capacity();
        if needed <= capacity {
            return Ok(());
        }
        let capacity_max =
            usize::try_from(budget_bytes / size_of::<u16>() as u64).unwrap_or(usize::MAX);
        if needed > capacity_max {
            return Err(EncodeError::LimitExceeded("memory"));
        }
        let target = needed.max(capacity.saturating_mul(2)).min(capacity_max);
        self.tokens
            .try_reserve_exact(target - self.tokens.len())
            .map_err(|_| EncodeError::OutOfMemory)?;
        debug_assert!(self.bytes_held() <= budget_bytes);
        Ok(())
    }

    /// Codes one row of blocks, given as coefficients and their planes;
    /// the tokens may hold at most `budget_bytes` afterwards.
    fn push_row(
        &mut self,
        blocks: &[[i16; 64]],
        planes: &[BitPlanes],
        restart_interval: u16,
        budget_bytes: u64,
    ) -> Result<(), EncodeError> {
        assert_eq!(blocks.len(), planes.len());
        let interval = u64::from(restart_interval);
        let start = self.tokens.len();
        let room = blocks.len() * BLOCK_TOKENS_MAX + BLOCK_TOKEN_SLOTS;
        debug_assert_eq!(self.bytes_needed(blocks.len()), ((start + room) * 2) as u64);
        self.reserve_tokens(room, budget_bytes)?;
        self.tokens.resize(start + room, 0);
        let mut at = start;
        let first_position = self.band.trailing_zeros();
        let last_position = self.band.ilog2();
        for (block, planes) in blocks.iter().zip(planes) {
            let due = interval != 0 && self.unit_index.is_multiple_of(interval);
            let mut nonzero = planes.large | if self.al == 1 { planes.bit1 } else { 0 };
            nonzero &= self.band;
            let restart = due && self.unit_index != 0;
            self.unit_index += 1;
            if nonzero == 0 && !restart && self.eobrun < EOBRUN_MAX - 1 {
                self.eobrun += 1;
                continue;
            }
            let Some(slots) = self.tokens[at..].first_chunk_mut::<BLOCK_TOKEN_SLOTS>() else {
                unreachable!("every block has room for its tokens");
            };
            let mut count = 0usize;
            let mut push = |token: u16| {
                slots[count & (BLOCK_TOKEN_SLOTS - 1)] = token;
                count += 1;
            };
            if self.eobrun > 0 && (nonzero != 0 || restart) {
                push(TOKEN_EOB_RUN | self.eobrun as u16);
                self.freq[(self.eobrun.ilog2() << 4) as usize] += 1;
                self.eobrun = 0;
            }
            if restart {
                let marker = (self.unit_index - 1) / interval - 1;
                push(TOKEN_RESTART + (marker & 7) as u16);
            }
            let mut next = first_position;
            // Each pass clears one of at most 63 bits.
            while nonzero != 0 {
                let position = nonzero.trailing_zeros();
                nonzero &= nonzero - 1;
                let mut run = position - next;
                while run > 15 {
                    push(TOKEN_ZRL);
                    self.freq[0xF0] += 1;
                    run -= 16;
                }
                let value = i32::from(block[position as usize & 63]);
                let magnitude = (value.unsigned_abs() >> self.al) as i32;
                let value = if value < 0 { -magnitude } else { magnitude };
                let nbits = category(value);
                debug_assert!((1..=FIRST_SCAN_CATEGORY_MAX).contains(&nbits));
                let marked = (1 << nbits) | magnitude_bits(value, nbits);
                push(((run << TOKEN_RUN_SHIFT) | marked) as u16);
                self.freq[((run << 4) | nbits) as usize & 255] += 1;
                next = position + 1;
            }
            if next <= last_position {
                self.eobrun += 1;
                if self.eobrun == EOBRUN_MAX {
                    push(TOKEN_EOB_RUN | EOBRUN_MAX as u16);
                    self.freq[(EOBRUN_MAX.ilog2() << 4) as usize] += 1;
                    self.eobrun = 0;
                }
            }
            assert!(count <= BLOCK_TOKENS_MAX);
            at += count;
        }
        self.tokens.truncate(at);
        Ok(())
    }

    /// Ends the last end-of-band run; the tokens may hold at most
    /// `budget_bytes` afterwards.
    fn finish(&mut self, budget_bytes: u64) -> Result<(), EncodeError> {
        if self.eobrun > 0 {
            self.reserve_tokens(1, budget_bytes)?;
            self.tokens.push(TOKEN_EOB_RUN | self.eobrun as u16);
            self.freq[(self.eobrun.ilog2() << 4) as usize] += 1;
            self.eobrun = 0;
        }
        Ok(())
    }

    /// Writes the gathered symbols with the scan's (final) table.
    fn write(&self, mut writer: BitWriter, codes: &HuffmanCodes) -> BitWriter {
        let packed = packed_codes(codes);
        for &token in &self.tokens {
            if token < TOKEN_ZRL {
                let run = u32::from(token) >> TOKEN_RUN_SHIFT;
                let marked = u32::from(token) & ((1 << TOKEN_RUN_SHIFT) - 1);
                debug_assert!(marked > 1);
                let nbits = (marked | 1).ilog2();
                let (code, size) = unpack_code(packed[((run << 4) | nbits) as usize & 255]);
                writer.put(u64::from(code | (marked ^ (1 << nbits))), size);
            } else if token >= TOKEN_EOB_RUN {
                put_eob_run(&mut writer, &packed, u32::from(token - TOKEN_EOB_RUN));
            } else if token == TOKEN_ZRL {
                let (code, size) = unpack_code(packed[0xF0]);
                writer.put(u64::from(code), size);
            } else {
                writer.restart((token - TOKEN_RESTART) as u8);
            }
        }
        writer
    }
}

/// Writes the `EOBn` symbol and extra bits of a run of `run` blocks.
#[inline(always)]
fn put_eob_run(writer: &mut BitWriter, packed: &[u32; 256], run: u32) {
    debug_assert!((1..=EOBRUN_MAX).contains(&run));
    let nbits = run.ilog2();
    let (code, size) = unpack_code(packed[(nbits << 4) as usize & 255]);
    let extra = run ^ (1 << nbits);
    writer.put(u64::from((code << nbits) | extra), size + nbits);
}

// An end-of-band run takes a 16-bit code and up to 14 extra bits.
const _: () = assert!(16 + EOBRUN_MAX.ilog2() < u32::BITS);

/// What the DC and refinement scans need of one component.
struct CompBlocks {
    /// DC of the blocks covering the MCU grid, row-major.
    dc: Vec<i16>,
    blocks_w: usize,
    blocks_h: usize,
    /// Planes of the blocks coded in non-interleaved AC scans (T.81 A.2.2),
    /// `scan_w * scan_h` of them in scan order.
    planes: Vec<BitPlanes>,
    scan_w: usize,
    scan_h: usize,
}

/// The whole image as the scans code it, equivalent to the blocks baseline
/// [`crate::encode`] codes.
struct CoeffStore {
    components: Vec<CompBlocks>,
    /// The AC first scans, in script order.
    first_scans: Vec<FirstScan>,
    sampling_h: usize,
    sampling_v: usize,
    mcu_columns: usize,
    mcu_rows: usize,
}

/// `count` elements of room, or an error if they cannot be allocated.
fn with_room<T>(count: usize) -> Result<Vec<T>, EncodeError> {
    let mut v = Vec::new();
    v.try_reserve_exact(count)
        .map_err(|_| EncodeError::OutOfMemory)?;
    Ok(v)
}

impl CoeffStore {
    /// Bytes the store for `layout` needs before any scan tokens.
    fn fixed_bytes_needed(layout: &Layout) -> u64 {
        let luma_blocks = (layout.mcu_columns as u64 * layout.sampling_h as u64)
            .saturating_mul(layout.mcu_rows as u64 * layout.sampling_v as u64);
        let chroma_blocks = if layout.component_count == 3 {
            (layout.mcu_columns as u64)
                .saturating_mul(layout.mcu_rows as u64)
                .saturating_mul(2)
        } else {
            0
        };
        luma_blocks
            .saturating_add(chroma_blocks)
            .saturating_mul((size_of::<i16>() + size_of::<BitPlanes>()) as u64)
    }

    /// Bytes the gathered tokens hold.
    fn token_bytes(&self) -> u64 {
        self.first_scans.iter().map(FirstScan::bytes_held).sum()
    }

    /// Transforms the image and gathers the AC first scans of `script`,
    /// holding at most `token_budget_bytes` of tokens.
    fn build(
        scan: &Scan<'_>,
        script: &[ProgScan],
        token_budget_bytes: u64,
    ) -> Result<Self, EncodeError> {
        let layout = scan.layout;
        let mut components = Vec::with_capacity(layout.component_count);
        for index in 0..layout.component_count {
            let (h, v) = if index == 0 {
                (layout.sampling_h, layout.sampling_v)
            } else {
                (1, 1)
            };
            let blocks_w = layout.mcu_columns * h;
            let blocks_h = layout.mcu_rows * v;
            let comp_w = (scan.width * h).div_ceil(layout.sampling_h);
            let comp_h = (scan.height * v).div_ceil(layout.sampling_v);
            let scan_w = comp_w.div_ceil(8);
            let scan_h = comp_h.div_ceil(8);
            assert!(scan_w <= blocks_w && scan_h <= blocks_h);
            let count = blocks_w
                .checked_mul(blocks_h)
                .ok_or(EncodeError::OutOfMemory)?;
            components.push(CompBlocks {
                dc: with_room(count)?,
                blocks_w,
                blocks_h,
                planes: with_room(scan_w * scan_h)?,
                scan_w,
                scan_h,
            });
        }
        let first_scans = script
            .iter()
            .filter_map(|&step| match step {
                ProgScan::AcFirst { comp, ss, se, al } => Some(FirstScan::new(comp, ss, se, al)),
                _ => None,
            })
            .collect();
        let mut store = Self {
            components,
            first_scans,
            sampling_h: layout.sampling_h,
            sampling_v: layout.sampling_v,
            mcu_columns: layout.mcu_columns,
            mcu_rows: layout.mcu_rows,
        };

        let mut planes = Planes::new(layout)?;
        let mut row: Vec<[i16; 64]> = with_room(store.components[0].blocks_w)?;
        row.resize(store.components[0].blocks_w, [0; 64]);
        for mcu_row in 0..layout.mcu_rows {
            fill_planes(scan, mcu_row, &mut planes);
            store.push_mcu_row(scan, &planes, &mut row, token_budget_bytes)?;
            check_memory(store.token_bytes(), token_budget_bytes)?;
        }
        // Spare capacity is given back, so what the rest of the encode may
        // use depends on the tokens alone.
        for first in &mut store.first_scans {
            first.tokens.shrink_to_fit();
        }
        let mut held = store.token_bytes();
        for first in &mut store.first_scans {
            let others = held - first.bytes_held();
            first.finish(token_budget_bytes - others)?;
            first.tokens.shrink_to_fit();
            held = others + first.bytes_held();
        }
        check_memory(store.token_bytes(), token_budget_bytes)?;
        for comp in &store.components {
            assert_eq!(comp.dc.len(), comp.blocks_w * comp.blocks_h);
            assert_eq!(comp.planes.len(), comp.scan_w * comp.scan_h);
        }
        Ok(store)
    }

    /// Transforms and gathers one MCU row; `row` is scratch space for one
    /// row of blocks.
    fn push_mcu_row(
        &mut self,
        scan: &Scan<'_>,
        planes: &Planes,
        row: &mut [[i16; 64]],
        token_budget_bytes: u64,
    ) -> Result<(), EncodeError> {
        let mut held = self.token_bytes();
        check_memory(held, token_budget_bytes)?;
        let layout = scan.layout;
        let subsampled = layout.sampling_h * layout.sampling_v > 1;
        let mut block = [[0f32; 8]; 8];
        for (index, comp) in self.components.iter_mut().enumerate() {
            let (plane, block_rows) = match (index, subsampled) {
                (0, _) => (&planes.y, layout.sampling_v),
                (1, false) => (&planes.cb, 1),
                (1, true) => (&planes.cb_downsampled, 1),
                (_, false) => (&planes.cr, 1),
                (_, true) => (&planes.cr_downsampled, 1),
            };
            let recip = &scan.quant[index.min(1)].recip;
            let row = &mut row[..comp.blocks_w];
            for block_row in 0..block_rows {
                let by = comp.dc.len() / comp.blocks_w;
                for (bx, coefficients) in row.iter_mut().enumerate() {
                    load_block(plane, comp.blocks_w * 8, bx * 8, block_row * 8, &mut block);
                    forward_dct_quantize(&mut block, recip, coefficients);
                    comp.dc.push(coefficients[0]);
                }
                if by >= comp.scan_h {
                    continue;
                }
                let coded = &row[..comp.scan_w];
                let start = comp.planes.len();
                comp.planes.extend(coded.iter().map(bit_planes));
                for i in 0..self.first_scans.len() {
                    if self.first_scans[i].comp != index {
                        continue;
                    }
                    let needed = self.first_scans[i].bytes_needed(coded.len());
                    let mut others = held - self.first_scans[i].bytes_held();
                    if others.saturating_add(needed) > token_budget_bytes {
                        // Spare capacity of the other scans must not decide
                        // whether this row fits: give it back first, so the
                        // outcome depends on the tokens alone.
                        for (j, other) in self.first_scans.iter_mut().enumerate() {
                            if j != i {
                                other.tokens.shrink_to_fit();
                            }
                        }
                        held = self.first_scans.iter().map(FirstScan::bytes_held).sum();
                        others = held - self.first_scans[i].bytes_held();
                    }
                    // This scan may use what the others leave.
                    let budget = token_budget_bytes - others;
                    let first = &mut self.first_scans[i];
                    first.push_row(coded, &comp.planes[start..], scan.restart_interval, budget)?;
                    held = others + first.bytes_held();
                }
            }
        }
        Ok(())
    }
}

/// Receives the DC symbols: category and magnitude bits.
trait DcSink {
    fn symbol(&mut self, table: usize, difference: i32);
    fn restart(&mut self, marker: u8);
}

/// Counts DC categories for optimized tables.
struct DcCounter {
    freq: [[u32; 256]; 2],
}

impl DcSink for DcCounter {
    #[inline(always)]
    fn symbol(&mut self, table: usize, difference: i32) {
        self.freq[table][category(difference) as usize] += 1;
    }

    fn restart(&mut self, _marker: u8) {}
}

struct DcWriter {
    writer: BitWriter,
    /// [`packed_codes`] of the luma and chroma tables.
    packed: [[u32; 256]; 2],
}

impl DcSink for DcWriter {
    #[inline(always)]
    fn symbol(&mut self, table: usize, difference: i32) {
        let nbits = category(difference);
        debug_assert!(nbits <= DC_CATEGORY_MAX);
        let (code, size) = unpack_code(self.packed[table][nbits as usize & 255]);
        let bits = code | magnitude_bits(difference, nbits);
        self.writer.put(u64::from(bits), size);
    }

    fn restart(&mut self, marker: u8) {
        self.writer.restart(marker);
    }
}

/// Calls `visit(component, dc)` for every block in interleaved order, and
/// `restart(marker)` at every restart boundary.
#[inline(always)]
fn for_each_dc<T>(
    store: &CoeffStore,
    restart_interval: u16,
    state: &mut T,
    mut visit: impl FnMut(&mut T, usize, i16),
    mut restart: impl FnMut(&mut T, u8),
) {
    let interval = u64::from(restart_interval);
    let mut mcu_index = 0u64;
    let mut next_marker = 0u8;
    let (h, v) = (store.sampling_h, store.sampling_v);
    for mcu_row in 0..store.mcu_rows {
        for mcu_col in 0..store.mcu_columns {
            if interval != 0 && mcu_index != 0 && mcu_index.is_multiple_of(interval) {
                restart(state, next_marker);
                next_marker = (next_marker + 1) & 7;
            }
            mcu_index += 1;
            let luma = &store.components[0];
            for by in 0..v {
                for bx in 0..h {
                    let at = (mcu_row * v + by) * luma.blocks_w + mcu_col * h + bx;
                    visit(state, 0, luma.dc[at]);
                }
            }
            for (index, comp) in store.components.iter().enumerate().skip(1) {
                visit(state, index, comp.dc[mcu_row * comp.blocks_w + mcu_col]);
            }
        }
    }
    assert_eq!(mcu_index, (store.mcu_rows * store.mcu_columns) as u64);
}

/// Codes an interleaved DC first scan (`Ss = 0, Se = 0, Ah = 0`).
fn code_dc_first<S: DcSink>(store: &CoeffStore, al: u8, restart_interval: u16, sink: S) -> S {
    let mut state = (sink, [0i32; 3]);
    for_each_dc(
        store,
        restart_interval,
        &mut state,
        |(sink, predictors), index, dc| {
            let value = i32::from(dc) >> al;
            let difference = value - predictors[index];
            predictors[index] = value;
            sink.symbol(index.min(1), difference);
        },
        |(sink, predictors), marker| {
            sink.restart(marker);
            *predictors = [0; 3];
        },
    );
    state.0
}

/// Codes an interleaved DC refinement scan (`Ss = 0, Se = 0, Ah = al + 1`).
fn code_dc_refine(
    store: &CoeffStore,
    al: u8,
    restart_interval: u16,
    mut writer: BitWriter,
) -> BitWriter {
    for_each_dc(
        store,
        restart_interval,
        &mut writer,
        |writer, _, dc| writer.put(((i32::from(dc) >> al) & 1) as u64, 1),
        BitWriter::restart,
    );
    writer
}

/// Parameters of an AC refinement scan (`Ah = al + 1`, T.81 G.1.2.3).
#[derive(Clone, Copy)]
struct Refinement {
    band: u64,
    al: u8,
}

/// One block as a refinement scan sees it.
struct RefinedBlock {
    /// Positions already non-zero, whose correction bits are in `bits`.
    history: u64,
    /// Positions that become ±1 in this scan.
    new: u64,
    bits: u64,
}

impl Refinement {
    fn new(ss: u8, se: u8, al: u8) -> Self {
        assert!(al <= 1);
        Self {
            band: band_mask(ss, se),
            al,
        }
    }

    #[inline(always)]
    fn split(self, planes: &BitPlanes) -> RefinedBlock {
        let (history, bits) = if self.al == 0 {
            (planes.bit1 | planes.large, planes.bit0)
        } else {
            (planes.large, planes.bit1)
        };
        RefinedBlock {
            history: history & self.band,
            new: bits & !history & self.band,
            bits,
        }
    }
}

/// Receives the symbols of a refinement scan. Both passes over a scan go
/// through [`code_ac_refine`], so they see the same symbols.
trait RefineSink {
    /// `symbol`, the sign bit if it places a coefficient, then the bits of
    /// `bits` at the positions set in `corrected`.
    fn symbol(&mut self, symbol: u8, sign: Option<bool>, corrected: u64, bits: u64);
    /// An end-of-band run over `blocks`, followed by the correction bits of
    /// the first block's `tail` and of the others' whole band.
    fn eob_run(&mut self, blocks: &[BitPlanes], scan: Refinement, tail: u64);
    fn restart(&mut self, marker: u8);
}

struct RefineCounter {
    freq: [u32; 256],
}

impl RefineSink for RefineCounter {
    #[inline(always)]
    fn symbol(&mut self, symbol: u8, _sign: Option<bool>, _corrected: u64, _bits: u64) {
        self.freq[usize::from(symbol)] += 1;
    }

    #[inline(always)]
    fn eob_run(&mut self, blocks: &[BitPlanes], _scan: Refinement, _tail: u64) {
        self.freq[(blocks.len().ilog2() << 4) as usize & 255] += 1;
    }

    fn restart(&mut self, _marker: u8) {}
}

struct RefineWriter {
    writer: BitWriter,
    /// [`packed_codes`] of the scan's table.
    packed: [u32; 256],
}

/// The bits of `bits` at the positions set in `positions`, the lowest
/// position first (most significant), and their count.
#[inline(always)]
fn gather_bits(mut positions: u64, bits: u64) -> (u64, u32) {
    let (mut gathered, mut count) = (0u64, 0u32);
    // Each pass clears one of at most 63 bits.
    while positions != 0 {
        gathered = (gathered << 1) | (bits >> positions.trailing_zeros() & 1);
        count += 1;
        positions &= positions - 1;
    }
    (gathered, count)
}

impl RefineSink for RefineWriter {
    #[inline(always)]
    fn symbol(&mut self, symbol: u8, sign: Option<bool>, corrected: u64, bits: u64) {
        // The packed code leaves room for the sign bit that a size of 1
        // in `symbol` announces.
        debug_assert_eq!(sign.is_some(), symbol & 15 == 1);
        let (code, size) = unpack_code(self.packed[usize::from(symbol)]);
        let sign = u32::from(sign.unwrap_or(false));
        self.writer.put(u64::from(code | sign), size);
        let (gathered, count) = gather_bits(corrected, bits);
        self.writer.put(gathered, count);
    }

    #[inline(always)]
    fn eob_run(&mut self, blocks: &[BitPlanes], scan: Refinement, tail: u64) {
        put_eob_run(&mut self.writer, &self.packed, blocks.len() as u32);
        let mut mask = tail;
        for planes in blocks {
            let block = scan.split(planes);
            let (gathered, count) = gather_bits(block.history & mask, block.bits);
            self.writer.put(gathered, count);
            mask = scan.band;
        }
    }

    fn restart(&mut self, marker: u8) {
        self.writer.restart(marker);
    }
}

/// Codes a non-interleaved AC refinement scan over `blocks`, in scan order.
fn code_ac_refine<S: RefineSink>(
    blocks: &[BitPlanes],
    scan: Refinement,
    restart_interval: u16,
    mut sink: S,
) -> S {
    let interval = match restart_interval {
        0 => blocks.len().max(1),
        n => usize::from(n),
    };
    for (index, blocks) in blocks.chunks(interval).enumerate() {
        if let Some(previous) = index.checked_sub(1) {
            sink.restart((previous & 7) as u8);
        }
        // The open end-of-band run: its first block, the positions of that
        // block it covers, and its length.
        let (mut run_start, mut tail, mut run_length) = (0usize, 0u64, 0usize);
        for (at, planes) in blocks.iter().enumerate() {
            let block = scan.split(planes);
            let mut new = block.new;
            if new == 0 {
                if run_length == 0 {
                    (run_start, tail) = (at, scan.band);
                }
                run_length += 1;
            } else {
                if run_length > 0 {
                    sink.eob_run(&blocks[run_start..run_start + run_length], scan, tail);
                }
                // Positions not yet coded.
                let mut left = scan.band;
                // Each pass clears one of at most 63 bits of `new`.
                while new != 0 {
                    let lowest = new & new.wrapping_neg();
                    new ^= lowest;
                    let mut span = left & (lowest - 1);
                    let mut zeros = span & !block.history;
                    let mut run = zeros.count_ones();
                    // At most three passes: 63 positions hold 48 zeros once.
                    while run > 15 {
                        for _ in 0..15 {
                            zeros &= zeros - 1;
                        }
                        let sixteenth = zeros & zeros.wrapping_neg();
                        zeros ^= sixteenth;
                        let passed = span & (sixteenth - 1);
                        sink.symbol(0xF0, None, passed & block.history, block.bits);
                        span &= !(passed | sixteenth);
                        run -= 16;
                    }
                    let positive = planes.negative & lowest == 0;
                    let corrected = span & block.history;
                    sink.symbol((run << 4 | 1) as u8, Some(positive), corrected, block.bits);
                    left &= !(lowest | (lowest - 1));
                }
                (run_start, tail, run_length) = (at, left, usize::from(left != 0));
            }
            if run_length == EOBRUN_MAX as usize {
                sink.eob_run(&blocks[run_start..run_start + run_length], scan, tail);
                run_length = 0;
            }
        }
        if run_length > 0 {
            sink.eob_run(&blocks[run_start..run_start + run_length], scan, tail);
        }
    }
    sink
}

fn check_memory(used: u64, limit: u64) -> Result<(), EncodeError> {
    if used > limit {
        return Err(EncodeError::LimitExceeded("memory"));
    }
    Ok(())
}

/// See [`crate::encode_progressive`].
pub(crate) fn encode_progressive(
    pixels: &[u8],
    width: u32,
    height: u32,
    format: PixelFormat,
    options: &EncodeOptions,
    limits: &EncodeLimits,
) -> Result<Vec<u8>, EncodeError> {
    let (width_pixels, height_pixels) = validate(pixels, width, height, format)?;
    let pixel_count = u64::from(width) * u64::from(height);
    if pixel_count > limits.max_pixels {
        return Err(EncodeError::LimitExceeded("pixel count"));
    }
    if options.density_dpi == Some(0) {
        return Err(EncodeError::InvalidDensity);
    }

    let layout = Layout::new(width_pixels, height_pixels, format, options.subsampling);
    let planes_bytes = Planes::bytes_needed(&layout);
    let fixed_bytes = CoeffStore::fixed_bytes_needed(&layout);
    let build_bytes = planes_bytes.saturating_add(fixed_bytes);
    check_memory(build_bytes, limits.max_memory_bytes)?;

    let scale = quality_scale(options.quality);
    let luma_quant = QuantTable::new(&LUMA_QUANT, scale);
    let chroma_quant = QuantTable::new(&CHROMA_QUANT, scale);
    let quant = [&luma_quant, &chroma_quant];

    let scan = Scan {
        pixels,
        width: width_pixels,
        height: height_pixels,
        format,
        layout: &layout,
        quant,
        restart_interval: options.restart_interval,
    };
    let script: &[ProgScan] = if layout.component_count == 1 {
        &GRAY_SCRIPT
    } else {
        &COLOR_SCRIPT
    };
    let token_budget = limits.max_memory_bytes - build_bytes;
    let store = CoeffStore::build(&scan, script, token_budget)?;
    let store_bytes = fixed_bytes.saturating_add(store.token_bytes());

    let mut out = Vec::new();
    let remaining_budget =
        usize::try_from(limits.max_memory_bytes.saturating_sub(store_bytes)).unwrap_or(usize::MAX);
    let capacity_guess = ((width_pixels * height_pixels * layout.component_count) / 8)
        .clamp(1024, 1 << 26)
        .min(remaining_budget);
    out.try_reserve(capacity_guess)
        .map_err(|_| EncodeError::OutOfMemory)?;
    write_headers(&mut out, &scan, options);

    let mut first_scans = store.first_scans.iter();
    for &step in script {
        check_memory(
            store_bytes.saturating_add(out.len() as u64),
            limits.max_memory_bytes,
        )?;
        out = match step {
            ProgScan::DcFirst { al } => write_dc_first(&store, &scan, options, al, out),
            ProgScan::DcRefine { al } => {
                markers::sos_progressive(&mut out, &dc_scan_components(&layout), 0, 0, al + 1, al);
                code_dc_refine(&store, al, options.restart_interval, BitWriter::new(out)).finish()
            }
            ProgScan::AcFirst { comp, ss, se, al } => {
                let Some(first) = first_scans.next() else {
                    unreachable!("every AC first scan of the script was gathered");
                };
                assert_eq!((first.comp, first.al), (comp, al));
                let codes = ac_table(&mut out, &layout, options, comp, &first.freq);
                ac_scan_header(&mut out, &layout, comp, (ss, se), (0, al));
                first.write(BitWriter::new(out), &codes).finish()
            }
            ProgScan::AcRefine { comp, ss, se, al } => {
                let blocks = &store.components[comp].planes;
                let refinement = Refinement::new(ss, se, al);
                let interval = options.restart_interval;
                let counter = RefineCounter { freq: [0; 256] };
                let freq = if options.optimize_huffman {
                    code_ac_refine(blocks, refinement, interval, counter).freq
                } else {
                    counter.freq
                };
                let codes = ac_table(&mut out, &layout, options, comp, &freq);
                ac_scan_header(&mut out, &layout, comp, (ss, se), (al + 1, al));
                let sink = RefineWriter {
                    writer: BitWriter::new(out),
                    packed: packed_codes(&codes),
                };
                code_ac_refine(blocks, refinement, interval, sink)
                    .writer
                    .finish()
            }
        };
    }

    markers::marker(&mut out, markers::EOI);
    check_memory(
        store_bytes.saturating_add(out.len() as u64),
        limits.max_memory_bytes,
    )?;
    assert!(out.starts_with(&[0xFF, markers::SOI]) && out.ends_with(&[0xFF, markers::EOI]));
    Ok(out)
}

/// Writes everything from SOI up to the first scan's tables.
fn write_headers(out: &mut Vec<u8>, scan: &Scan<'_>, options: &EncodeOptions) {
    let layout = scan.layout;
    // `validate` bounded both sides by what a `u16` holds.
    let frame_width = u16::try_from(scan.width).unwrap_or(u16::MAX);
    let frame_height = u16::try_from(scan.height).unwrap_or(u16::MAX);
    assert_eq!(
        (usize::from(frame_width), usize::from(frame_height)),
        (scan.width, scan.height)
    );
    markers::marker(out, markers::SOI);
    markers::jfif_app0(out, options.density_dpi);
    if layout.component_count == 1 {
        markers::dqt(out, &[&scan.quant[0].zigzag]);
    } else {
        markers::dqt(out, &[&scan.quant[0].zigzag, &scan.quant[1].zigzag]);
    }
    markers::sof2(out, frame_width, frame_height, &layout.components());
    if !options.optimize_huffman {
        let tables = [
            (0, 0, &STD_DC_LUMA),
            (1, 0, &STD_AC_PROGRESSIVE),
            (0, 1, &STD_DC_CHROMA),
            (1, 1, &STD_AC_PROGRESSIVE),
        ];
        let count = if layout.component_count == 1 { 2 } else { 4 };
        markers::dht(out, &tables[..count]);
    }
    if options.restart_interval != 0 {
        markers::dri(out, options.restart_interval);
    }
}

/// The components of an interleaved DC scan header: id, DC and AC slot.
fn dc_scan_components(layout: &Layout) -> Vec<(u8, u8, u8)> {
    let components = layout.components();
    components.iter().map(|c| (c.id, c.dc_table, 0)).collect()
}

/// Writes the DC first scan with its tables.
fn write_dc_first(
    store: &CoeffStore,
    scan: &Scan<'_>,
    options: &EncodeOptions,
    al: u8,
    mut out: Vec<u8>,
) -> Vec<u8> {
    let interval = options.restart_interval;
    let specs = if options.optimize_huffman {
        let counter = DcCounter {
            freq: [[0; 256]; 2],
        };
        let counter = code_dc_first(store, al, interval, counter);
        let specs = counter.freq.each_ref().map(optimal_spec);
        let tables = [(0, 0, &specs[0]), (0, 1, &specs[1])];
        let count = store.components.len().min(2);
        markers::dht(&mut out, &tables[..count]);
        specs
    } else {
        [STD_DC_LUMA, STD_DC_CHROMA]
    };
    markers::sos_progressive(&mut out, &dc_scan_components(scan.layout), 0, 0, 0, al);
    let sink = DcWriter {
        writer: BitWriter::new(out),
        packed: specs.map(|spec| packed_codes(&HuffmanCodes::from_spec(&spec))),
    };
    code_dc_first(store, al, interval, sink).writer.finish()
}

/// The table for an AC scan of component `comp` with symbol counts `freq`,
/// written to `out` unless it is the static one.
fn ac_table(
    out: &mut Vec<u8>,
    layout: &Layout,
    options: &EncodeOptions,
    comp: usize,
    freq: &[u32; 256],
) -> HuffmanCodes {
    if !options.optimize_huffman {
        return HuffmanCodes::from_spec(&STD_AC_PROGRESSIVE);
    }
    let spec = optimal_spec(freq);
    markers::dht(out, &[(1, layout.components()[comp].ac_table, &spec)]);
    HuffmanCodes::from_spec(&spec)
}

/// Writes the header of a non-interleaved AC scan.
fn ac_scan_header(
    out: &mut Vec<u8>,
    layout: &Layout,
    comp: usize,
    (ss, se): (u8, u8),
    (ah, al): (u8, u8),
) {
    let c = layout.components()[comp];
    markers::sos_progressive(out, &[(c.id, 0, c.ac_table)], ss, se, ah, al);
}
