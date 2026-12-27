//! A coefficient-level JPEG writer for the decoder tests, written from
//! ITU-T T.81 (Annex B syntax, Annex C tables, Annex F sequential and
//! Annex G progressive Huffman coding) and independent of the crate under
//! test. It codes the same quantized coefficients under any scan script:
//! interleaved or not, sequential or progressive with spectral selection
//! and successive approximation, with or without restart intervals or a
//! DNL marker. Every script over one [`Image`] must therefore decode to
//! identical pixels.

use super::ZIGZAG;

/// One frame component and its quantized coefficients.
#[derive(Clone, Debug)]
pub struct Component {
    pub id: u8,
    pub h: u8,
    pub v: u8,
    pub tq: u8,
    /// Size in samples (T.81 A.1.1).
    pub width: usize,
    pub height: usize,
    /// Blocks covering the MCU grid, row-major, natural coefficient order.
    pub blocks_w: usize,
    pub blocks_h: usize,
    pub blocks: Vec<[i32; 64]>,
}

/// Quantized coefficients of a whole frame.
#[derive(Clone, Debug)]
pub struct Image {
    pub width: u16,
    pub height: u16,
    pub components: Vec<Component>,
    /// Quantization tables in natural order.
    pub quant: Vec<[u16; 64]>,
    pub mcus_x: usize,
    pub mcus_y: usize,
}

/// `(identifier, h, v, quantization table)` of each component.
pub type Spec = (u8, u8, u8, u8);

impl Image {
    /// Transforms and quantizes component planes: `sample(c, x, y)` is the
    /// value (0–255) of component `c` at its own resolution.
    pub fn from_planes(
        width: u16,
        height: u16,
        specs: &[Spec],
        quant: Vec<[u16; 64]>,
        sample: impl Fn(usize, usize, usize) -> f64,
    ) -> Self {
        Self::from_planes_shifted(width, height, specs, quant, 128.0, sample)
    }

    /// Transforms and quantizes 12-bit component planes: `sample(c, x, y)` is
    /// the value (0–4095) of component `c` at its own resolution.
    pub fn from_planes_12(
        width: u16,
        height: u16,
        specs: &[Spec],
        quant: Vec<[u16; 64]>,
        sample: impl Fn(usize, usize, usize) -> f64,
    ) -> Self {
        Self::from_planes_shifted(width, height, specs, quant, 2048.0, sample)
    }

    fn from_planes_shifted(
        width: u16,
        height: u16,
        specs: &[Spec],
        quant: Vec<[u16; 64]>,
        level_shift: f64,
        sample: impl Fn(usize, usize, usize) -> f64,
    ) -> Self {
        let h_max = specs.iter().map(|s| usize::from(s.1)).max().unwrap();
        let v_max = specs.iter().map(|s| usize::from(s.2)).max().unwrap();
        let mcus_x = usize::from(width).div_ceil(8 * h_max);
        let mcus_y = usize::from(height).div_ceil(8 * v_max);
        let components = specs
            .iter()
            .enumerate()
            .map(|(c, &(id, h, v, tq))| {
                let cw = (usize::from(width) * usize::from(h)).div_ceil(h_max);
                let ch = (usize::from(height) * usize::from(v)).div_ceil(v_max);
                let (bw, bh) = (mcus_x * usize::from(h), mcus_y * usize::from(v));
                let q = &quant[usize::from(tq)];
                let mut blocks = Vec::with_capacity(bw * bh);
                for by in 0..bh {
                    for bx in 0..bw {
                        let at = |x: usize, y: usize| {
                            sample(c, (bx * 8 + x).min(cw - 1), (by * 8 + y).min(ch - 1))
                        };
                        blocks.push(forward_dct(at, q, level_shift));
                    }
                }
                Component {
                    id,
                    h,
                    v,
                    tq,
                    width: cw,
                    height: ch,
                    blocks_w: bw,
                    blocks_h: bh,
                    blocks,
                }
            })
            .collect();
        Self {
            width,
            height,
            components,
            quant,
            mcus_x,
            mcus_y,
        }
    }
}

/// Exact 8×8 forward DCT (T.81 A.3.3) of level-shifted samples, quantized
/// with rounding.
fn forward_dct(
    sample: impl Fn(usize, usize) -> f64,
    quant: &[u16; 64],
    level_shift: f64,
) -> [i32; 64] {
    let cos = |n: usize, k: usize| (((2 * n + 1) * k) as f64 * std::f64::consts::PI / 16.0).cos();
    let scale = |k: usize| {
        if k == 0 {
            std::f64::consts::FRAC_1_SQRT_2
        } else {
            1.0
        }
    };
    let mut out = [0i32; 64];
    for v in 0..8 {
        for u in 0..8 {
            let mut sum = 0.0;
            for y in 0..8 {
                for x in 0..8 {
                    sum += (sample(x, y) - level_shift) * cos(x, u) * cos(y, v);
                }
            }
            let f = 0.25 * scale(u) * scale(v) * sum;
            out[v * 8 + u] = (f / f64::from(quant[v * 8 + u])).round() as i32;
        }
    }
    out
}

/// One scan of a script; components are indices into the frame.
#[derive(Clone, Debug)]
pub enum Scan {
    /// A sequential scan (all 64 coefficients).
    Sequential(Vec<usize>),
    /// A progressive scan: spectral band `ss..=se`, approximation bits.
    Progressive {
        comps: Vec<usize>,
        ss: u8,
        se: u8,
        ah: u8,
        al: u8,
    },
}

/// One interleaved sequential scan of every component.
pub fn baseline(count: usize) -> Vec<Scan> {
    vec![Scan::Sequential((0..count).collect())]
}

/// One sequential scan per component.
pub fn non_interleaved(count: usize) -> Vec<Scan> {
    (0..count).map(|c| Scan::Sequential(vec![c])).collect()
}

fn prog(comps: Vec<usize>, ss: u8, se: u8, ah: u8, al: u8) -> Scan {
    Scan::Progressive {
        comps,
        ss,
        se,
        ah,
        al,
    }
}

/// Spectral selection only: full-precision DC, then two AC bands per
/// component.
pub fn spectral(count: usize) -> Vec<Scan> {
    let mut scans = vec![prog((0..count).collect(), 0, 0, 0, 0)];
    for c in 0..count {
        scans.push(prog(vec![c], 1, 2, 0, 0));
        scans.push(prog(vec![c], 3, 63, 0, 0));
    }
    scans
}

/// Spectral selection with successive approximation: DC first at
/// `Al = 1` (interleaved unless `dc_per_component`), AC bands at `Al = 2`,
/// then refinement scans down to `Al = 0`.
pub fn successive(count: usize, dc_per_component: bool) -> Vec<Scan> {
    let dc_groups: Vec<Vec<usize>> = if dc_per_component {
        (0..count).map(|c| vec![c]).collect()
    } else {
        vec![(0..count).collect()]
    };
    let mut scans: Vec<Scan> = dc_groups
        .iter()
        .map(|g| prog(g.clone(), 0, 0, 0, 1))
        .collect();
    for c in 0..count {
        scans.push(prog(vec![c], 1, 5, 0, 2));
        scans.push(prog(vec![c], 6, 63, 0, 2));
    }
    scans.extend(dc_groups.iter().map(|g| prog(g.clone(), 0, 0, 1, 0)));
    for c in 0..count {
        scans.push(prog(vec![c], 1, 63, 2, 1));
    }
    for c in (0..count).rev() {
        scans.push(prog(vec![c], 1, 63, 1, 0));
    }
    scans
}

/// File-level choices.
#[derive(Clone, Debug)]
pub struct Options {
    /// Frame marker: 0xC0 baseline, 0xC1 extended, 0xC2 progressive.
    pub sof: u8,
    /// Sample precision in bits (8 or 12).
    pub precision: u8,
    pub restart_interval: u16,
    /// Leave the frame height 0 and give it in a DNL after the first scan.
    pub dnl: bool,
    /// Write 16-bit quantization tables.
    pub quant_16bit: bool,
    pub jfif: bool,
    pub adobe_transform: Option<u8>,
    /// Further `(marker, payload)` segments written after the `APPn` ones.
    pub segments: Vec<(u8, Vec<u8>)>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            sof: 0xC0,
            precision: 8,
            restart_interval: 0,
            dnl: false,
            quant_16bit: false,
            jfif: true,
            adobe_transform: None,
            segments: Vec::new(),
        }
    }
}

/// DC table (8-bit): categories 0 and 1 in two bits, 2–11 in five.
const DC_COUNTS: [u8; 16] = [0, 2, 0, 0, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
/// AC table (8-bit) over every `RRRRSSSS` with `SSSS <= 10`: 16 codes of 6
/// bits, 100 of 9 and 60 of 12, so that both short and long codes are used.
const AC_COUNTS: [u8; 16] = [0, 0, 0, 0, 0, 16, 0, 0, 100, 0, 0, 60, 0, 0, 0, 0];

/// DC table (12-bit): categories 0..=15 (14 codes of 4 bits, 2 of 5; Kraft sum 15/16 < 1).
const DC_COUNTS_12: [u8; 16] = [0, 0, 0, 14, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
/// AC table (12-bit) over every `RRRRSSSS` with `SSSS <= 14`: 16 codes of 6
/// bits, 100 of 9 and 124 of 12 (240 symbols; Kraft sum < 0.5).
const AC_COUNTS_12: [u8; 16] = [0, 0, 0, 0, 0, 16, 0, 0, 100, 0, 0, 124, 0, 0, 0, 0];

fn ac_symbols_max(max_size: u8) -> Vec<u8> {
    let mut symbols: Vec<u8> = (0..=max_size)
        .flat_map(|s| (0..16u8).map(move |r| (r << 4) | s))
        .collect();
    // Keep run 0 of size 0 (EOB) first and ZRL among the short codes.
    symbols.sort_by_key(|&sym| (sym & 15, sym >> 4));
    symbols
}

fn dc_table_spec(precision: u8) -> ([u8; 16], Vec<u8>) {
    if precision == 12 {
        (DC_COUNTS_12, (0..=15).collect())
    } else {
        (DC_COUNTS, (0..=11).collect())
    }
}

fn ac_table_spec(precision: u8) -> ([u8; 16], Vec<u8>) {
    if precision == 12 {
        (AC_COUNTS_12, ac_symbols_max(14))
    } else {
        (AC_COUNTS, ac_symbols_max(10))
    }
}

/// Canonical codes (T.81 Annex C): `(code, length)` per symbol.
fn codes(counts: &[u8; 16], symbols: &[u8]) -> [(u32, u32); 256] {
    let mut table = [(0, 0); 256];
    let (mut code, mut k) = (0u32, 0);
    for (i, &n) in counts.iter().enumerate() {
        for _ in 0..n {
            table[usize::from(symbols[k])] = (code, i as u32 + 1);
            code += 1;
            k += 1;
        }
        code <<= 1;
    }
    table
}

/// Entropy-coded segment writer with byte stuffing (B.1.1.5).
struct Bits {
    out: Vec<u8>,
    acc: u32,
    count: u32,
}

impl Bits {
    fn put(&mut self, value: u32, length: u32) {
        for i in (0..length).rev() {
            self.acc = (self.acc << 1) | ((value >> i) & 1);
            self.count += 1;
            if self.count == 8 {
                let byte = self.acc as u8;
                self.out.push(byte);
                if byte == 0xFF {
                    self.out.push(0);
                }
                self.acc = 0;
                self.count = 0;
            }
        }
    }

    /// Pads the last byte with 1 bits (F.1.2.3).
    fn pad(&mut self) {
        while self.count != 0 {
            self.put(1, 1);
        }
    }
}

/// Category (SSSS) of a value.
fn category(value: i32) -> u32 {
    32 - value.unsigned_abs().leading_zeros()
}

/// Additional bits of a value in its category (F.1.2.1).
fn magnitude(value: i32, size: u32) -> u32 {
    let v = if value < 0 { value - 1 } else { value };
    (v as u32) & ((1u32 << size) - 1)
}

struct Coder {
    bits: Bits,
    dc: [(u32, u32); 256],
    ac: [(u32, u32); 256],
    predictors: Vec<i32>,
    eobrun: u32,
    /// Correction bits held back with the end-of-band run (G.1.2.3).
    pending: Vec<u32>,
}

impl Coder {
    fn symbol(&mut self, dc: bool, symbol: u32) {
        let (code, length) = if dc { self.dc } else { self.ac }[symbol as usize];
        assert!(length > 0, "symbol {symbol:#x} has no code");
        self.bits.put(code, length);
    }

    fn value(&mut self, dc: bool, run: u32, value: i32) {
        let size = category(value);
        self.symbol(dc, (run << 4) | size);
        self.bits.put(magnitude(value, size), size);
    }

    fn flush_eobrun(&mut self) {
        if self.eobrun == 0 {
            return;
        }
        let size = self.eobrun.ilog2();
        self.symbol(false, size << 4);
        self.bits.put(self.eobrun & ((1 << size) - 1), size);
        for bit in std::mem::take(&mut self.pending) {
            self.bits.put(bit, 1);
        }
        self.eobrun = 0;
    }

    fn end_of_band(&mut self, corrections: Vec<u32>) {
        self.eobrun += 1;
        self.pending.extend(corrections);
        if self.eobrun == 0x7FFF {
            self.flush_eobrun();
        }
    }

    fn dc(&mut self, slot: usize, value: i32) {
        let diff = value - self.predictors[slot];
        self.predictors[slot] = value;
        self.value(true, 0, diff);
    }

    fn sequential(&mut self, slot: usize, block: &[i32; 64]) {
        self.dc(slot, block[0]);
        let mut run = 0;
        for &position in &ZIGZAG[1..] {
            let c = block[position];
            if c == 0 {
                run += 1;
                continue;
            }
            while run > 15 {
                self.symbol(false, 0xF0);
                run -= 16;
            }
            self.value(false, run, c);
            run = 0;
        }
        if run > 0 {
            self.symbol(false, 0);
        }
    }

    fn ac_first(&mut self, block: &[i32; 64], ss: usize, se: usize, al: u8) {
        let mut run = 0;
        for &position in &ZIGZAG[ss..=se] {
            let c = block[position];
            let a = (c.unsigned_abs() >> al) as i32;
            if a == 0 {
                run += 1;
                continue;
            }
            self.flush_eobrun();
            while run > 15 {
                self.symbol(false, 0xF0);
                run -= 16;
            }
            self.value(false, run, if c < 0 { -a } else { a });
            run = 0;
        }
        if run > 0 {
            self.end_of_band(Vec::new());
        }
    }

    fn ac_refine(&mut self, block: &[i32; 64], ss: usize, se: usize, al: u8) {
        let magnitudes: Vec<u32> = ZIGZAG[ss..=se]
            .iter()
            .map(|&p| block[p].unsigned_abs() >> al)
            .collect();
        let last_new = magnitudes.iter().rposition(|&a| a == 1);
        let mut run = 0;
        let mut corrections = Vec::new();
        for (i, &a) in magnitudes.iter().enumerate() {
            if a == 0 {
                run += 1;
                continue;
            }
            while run > 15 && last_new.is_some_and(|last| i <= last) {
                self.flush_eobrun();
                self.symbol(false, 0xF0);
                run -= 16;
                for bit in corrections.drain(..) {
                    self.bits.put(bit, 1);
                }
            }
            if a > 1 {
                corrections.push(a & 1);
                continue;
            }
            self.flush_eobrun();
            self.symbol(false, (run << 4) | 1);
            self.bits.put(u32::from(block[ZIGZAG[ss + i]] > 0), 1);
            for bit in corrections.drain(..) {
                self.bits.put(bit, 1);
            }
            run = 0;
        }
        if run > 0 || !corrections.is_empty() {
            self.end_of_band(corrections);
        }
    }

    fn block(&mut self, scan: &Scan, slot: usize, block: &[i32; 64]) {
        match *scan {
            Scan::Sequential(_) => self.sequential(slot, block),
            Scan::Progressive {
                ss: 0, ah: 0, al, ..
            } => self.dc(slot, block[0] >> al),
            Scan::Progressive { ss: 0, al, .. } => self.bits.put(((block[0] >> al) & 1) as u32, 1),
            Scan::Progressive {
                ss, se, ah: 0, al, ..
            } => {
                self.ac_first(block, usize::from(ss), usize::from(se), al);
            }
            Scan::Progressive { ss, se, al, .. } => {
                self.ac_refine(block, usize::from(ss), usize::from(se), al);
            }
        }
    }

    /// Ends a restart interval or the scan: flushes the run and pads.
    fn end_interval(&mut self) {
        self.flush_eobrun();
        self.bits.pad();
        self.predictors.iter_mut().for_each(|p| *p = 0);
    }
}

fn scan_components(scan: &Scan) -> &[usize] {
    match scan {
        Scan::Sequential(comps) | Scan::Progressive { comps, .. } => comps,
    }
}

/// The blocks of each MCU of a scan, as `(scan slot, component, block)`.
fn mcus(image: &Image, comps: &[usize]) -> Vec<Vec<(usize, usize, usize)>> {
    if let [c] = comps {
        let component = &image.components[*c];
        let (w, h) = (component.width.div_ceil(8), component.height.div_ceil(8));
        return (0..h)
            .flat_map(|by| (0..w).map(move |bx| vec![(0, *c, by * component.blocks_w + bx)]))
            .collect();
    }
    let mut out = Vec::new();
    for my in 0..image.mcus_y {
        for mx in 0..image.mcus_x {
            let mut mcu = Vec::new();
            for (slot, &c) in comps.iter().enumerate() {
                let component = &image.components[c];
                let (h, v) = (usize::from(component.h), usize::from(component.v));
                for y in 0..v {
                    for x in 0..h {
                        let index = (my * v + y) * component.blocks_w + mx * h + x;
                        mcu.push((slot, c, index));
                    }
                }
            }
            out.push(mcu);
        }
    }
    out
}

fn segment(out: &mut Vec<u8>, marker: u8, payload: &[u8]) {
    out.extend_from_slice(&[0xFF, marker]);
    out.extend_from_slice(&u16::try_from(payload.len() + 2).unwrap().to_be_bytes());
    out.extend_from_slice(payload);
}

fn header(image: &Image, options: &Options) -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8];
    if options.jfif {
        segment(
            &mut out,
            0xE0,
            b"JFIF\0\x01\x02\x00\x00\x01\x00\x01\x00\x00",
        );
    }
    if let Some(transform) = options.adobe_transform {
        let mut payload = b"Adobe\x00\x64\x00\x00\x00\x00".to_vec();
        payload.push(transform);
        segment(&mut out, 0xEE, &payload);
    }
    for (marker, payload) in &options.segments {
        segment(&mut out, *marker, payload);
    }
    for (index, table) in image.quant.iter().enumerate() {
        let mut payload = vec![(u8::from(options.quant_16bit) << 4) | index as u8];
        for &position in &ZIGZAG {
            if options.quant_16bit {
                payload.extend_from_slice(&table[position].to_be_bytes());
            } else {
                payload.push(u8::try_from(table[position]).unwrap());
            }
        }
        segment(&mut out, 0xDB, &payload);
    }
    let height = if options.dnl { 0 } else { image.height };
    let mut sof = vec![options.precision];
    sof.extend_from_slice(&height.to_be_bytes());
    sof.extend_from_slice(&image.width.to_be_bytes());
    sof.push(image.components.len() as u8);
    for c in &image.components {
        sof.extend_from_slice(&[c.id, (c.h << 4) | c.v, c.tq]);
    }
    segment(&mut out, options.sof, &sof);
    let (dc_counts, dc_vals) = dc_table_spec(options.precision);
    let (ac_counts, ac_vals) = ac_table_spec(options.precision);
    let mut dht = vec![0x00];
    dht.extend_from_slice(&dc_counts);
    dht.extend_from_slice(&dc_vals);
    dht.push(0x10);
    dht.extend_from_slice(&ac_counts);
    dht.extend_from_slice(&ac_vals);
    segment(&mut out, 0xC4, &dht);
    if options.restart_interval > 0 {
        segment(&mut out, 0xDD, &options.restart_interval.to_be_bytes());
    }
    out
}

/// Writes a complete file coding `image` with `scans`.
pub fn write(image: &Image, options: &Options, scans: &[Scan]) -> Vec<u8> {
    let mut out = header(image, options);
    let interval = usize::from(options.restart_interval);
    for (n, scan) in scans.iter().enumerate() {
        let comps = scan_components(scan);
        let mut sos = vec![comps.len() as u8];
        for &c in comps {
            sos.extend_from_slice(&[image.components[c].id, 0x00]);
        }
        sos.extend_from_slice(&match *scan {
            Scan::Sequential(_) => [0, 63, 0],
            Scan::Progressive { ss, se, ah, al, .. } => [ss, se, (ah << 4) | al],
        });
        segment(&mut out, 0xDA, &sos);
        let (dc_counts, dc_vals) = dc_table_spec(options.precision);
        let (ac_counts, ac_vals) = ac_table_spec(options.precision);
        let mut coder = Coder {
            bits: Bits {
                out: Vec::new(),
                acc: 0,
                count: 0,
            },
            dc: codes(&dc_counts, &dc_vals),
            ac: codes(&ac_counts, &ac_vals),
            predictors: vec![0; comps.len()],
            eobrun: 0,
            pending: Vec::new(),
        };
        for (i, mcu) in mcus(image, comps).into_iter().enumerate() {
            if interval > 0 && i > 0 && i % interval == 0 {
                coder.end_interval();
                let marker = 0xD0 + ((i / interval - 1) % 8) as u8;
                coder.bits.out.extend_from_slice(&[0xFF, marker]);
            }
            for (slot, c, index) in mcu {
                coder.block(scan, slot, &image.components[c].blocks[index]);
            }
        }
        coder.end_interval();
        out.extend_from_slice(&coder.bits.out);
        if n == 0 && options.dnl {
            segment(&mut out, 0xDC, &image.height.to_be_bytes());
        }
    }
    out.extend_from_slice(&[0xFF, 0xD9]);
    out
}
