//! A small baseline JPEG decoder (ITU-T T.81 sequential Huffman, 8-bit,
//! JFIF YCbCr or grayscale), written with the standard library only. It is
//! an independent check on pdfc-jpeg's output and shares no code with it.
//!
//! Supported: SOF0/SOF1, any H/V sampling up to 4, interleaved and
//! single-component scans, restart intervals, 8- and 16-bit quantization
//! tables. Chroma is upsampled with centred linear interpolation, as
//! libjpeg's "fancy" upsampling does for 2x factors.

#![allow(
    unreachable_pub,
    dead_code,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    clippy::needless_range_loop
)]

/// A decoded image: `components` interleaved 8-bit samples per pixel
/// (1 = gray, 3 = RGB).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub width: usize,
    pub height: usize,
    pub components: usize,
    pub pixels: Vec<u8>,
}

/// Natural (row-major) index of the k-th coefficient in zigzag order.
const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

#[derive(Clone, Default)]
struct Huffman {
    /// Largest code of each length (1..=16), or -1 when none.
    max_code: [i32; 17],
    /// `symbols` index of the first code of each length, minus that code.
    offset: [i32; 17],
    symbols: Vec<u8>,
}

impl Huffman {
    fn new(counts: &[u8; 16], symbols: Vec<u8>) -> Result<Self, String> {
        let total: usize = counts.iter().map(|&c| usize::from(c)).sum();
        if total != symbols.len() || total > 256 {
            return Err("bad Huffman table".into());
        }
        let mut table = Self {
            max_code: [-1; 17],
            offset: [0; 17],
            symbols,
        };
        let mut code: i32 = 0;
        let mut index: i32 = 0;
        for length in 1..=16 {
            let count = i32::from(counts[length - 1]);
            if count > 0 {
                table.offset[length] = index - code;
                code += count;
                index += count;
                table.max_code[length] = code - 1;
                if code > (1 << length) {
                    return Err("over-subscribed Huffman table".into());
                }
            }
            code <<= 1;
        }
        Ok(table)
    }
}

struct Component {
    id: u8,
    h: usize,
    v: usize,
    quant: usize,
    /// Blocks per row and per column of this component's padded plane.
    blocks_w: usize,
    blocks_h: usize,
    /// Dequantized coefficients, 64 per block, row-major blocks.
    coefficients: Vec<i32>,
    dc_table: usize,
    ac_table: usize,
    predictor: i32,
}

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    buffer: u32,
    count: u32,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8], pos: usize) -> Self {
        Self {
            data,
            pos,
            buffer: 0,
            count: 0,
        }
    }

    fn bit(&mut self) -> u32 {
        if self.count == 0 {
            let byte = match self.data.get(self.pos) {
                Some(&0xFF) if self.data.get(self.pos + 1) == Some(&0x00) => {
                    self.pos += 2;
                    0xFF
                }
                // A marker (or the end): pad with zero bits, as T.81 allows.
                Some(&0xFF) | None => 0,
                Some(&byte) => {
                    self.pos += 1;
                    byte
                }
            };
            self.buffer = u32::from(byte);
            self.count = 8;
        }
        self.count -= 1;
        (self.buffer >> self.count) & 1
    }

    fn bits(&mut self, n: u32) -> u32 {
        let mut value = 0;
        for _ in 0..n {
            value = (value << 1) | self.bit();
        }
        value
    }

    fn decode(&mut self, table: &Huffman) -> Result<u8, String> {
        let mut code: i32 = 0;
        for length in 1..=16 {
            code = (code << 1) | self.bit() as i32;
            if code <= table.max_code[length] {
                let index = (code + table.offset[length]) as usize;
                return table
                    .symbols
                    .get(index)
                    .copied()
                    .ok_or_else(|| "Huffman index out of range".to_string());
            }
        }
        Err("invalid Huffman code".into())
    }

    /// `receive` + `extend` from T.81 F.2.2.1.
    fn signed(&mut self, size: u32) -> i32 {
        if size == 0 {
            return 0;
        }
        let value = self.bits(size) as i32;
        if value < 1 << (size - 1) {
            value - (1 << size) + 1
        } else {
            value
        }
    }

    /// Drops buffered bits and consumes an `RSTn` marker.
    fn restart(&mut self) -> Result<(), String> {
        self.count = 0;
        match (self.data.get(self.pos), self.data.get(self.pos + 1)) {
            (Some(0xFF), Some(0xD0..=0xD7)) => {
                self.pos += 2;
                Ok(())
            }
            _ => Err("missing restart marker".into()),
        }
    }
}

fn u16_at(data: &[u8], pos: usize) -> Result<usize, String> {
    match (data.get(pos), data.get(pos + 1)) {
        (Some(&a), Some(&b)) => Ok(usize::from(a) << 8 | usize::from(b)),
        _ => Err("truncated".into()),
    }
}

/// Decodes a baseline JPEG.
pub fn decode(data: &[u8]) -> Result<Image, String> {
    if !data.starts_with(&[0xFF, 0xD8]) {
        return Err("missing SOI".into());
    }
    let mut quant = [[0_i32; 64]; 4];
    let mut dc_tables: [Huffman; 4] = Default::default();
    let mut ac_tables: [Huffman; 4] = Default::default();
    let mut components: Vec<Component> = Vec::new();
    let (mut width, mut height) = (0, 0);
    let (mut h_max, mut v_max) = (1, 1);
    let mut restart_interval = 0;
    let mut pos = 2;
    // Every pass consumes at least two bytes, so this ends.
    while pos < data.len() {
        if data[pos] != 0xFF {
            return Err(format!("expected a marker at {pos}"));
        }
        let marker = data.get(pos + 1).copied().ok_or("truncated marker")?;
        pos += 2;
        match marker {
            0xFF => pos -= 1, // fill byte
            0xD9 => break,
            0xD0..=0xD7 | 0x01 => {}
            _ => {
                let length = u16_at(data, pos)?;
                let segment = data.get(pos + 2..pos + length).ok_or("truncated segment")?;
                match marker {
                    0xDB => read_quant(segment, &mut quant)?,
                    0xC4 => read_huffman(segment, &mut dc_tables, &mut ac_tables)?,
                    0xC0 | 0xC1 => {
                        (width, height, h_max, v_max) = read_frame(segment, &mut components)?;
                    }
                    0xC2 | 0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => {
                        return Err(format!("unsupported frame type {marker:#04X}"));
                    }
                    0xDD => restart_interval = u16_at(segment, 0)?,
                    0xDA => {
                        pos += length;
                        pos = read_scan(
                            data,
                            pos,
                            segment,
                            &mut components,
                            &quant,
                            &dc_tables,
                            &ac_tables,
                            restart_interval,
                            (width, height, h_max, v_max),
                        )?;
                        continue;
                    }
                    _ => {} // APPn, COM and the like
                }
                pos += length;
            }
        }
    }
    if components.is_empty() {
        return Err("no frame".into());
    }
    Ok(assemble(&components, width, height, h_max, v_max))
}

fn read_quant(mut segment: &[u8], quant: &mut [[i32; 64]; 4]) -> Result<(), String> {
    while let Some((&info, rest)) = segment.split_first() {
        let index = usize::from(info & 15);
        let wide = info >> 4 == 1;
        let size = if wide { 128 } else { 64 };
        let values = rest.get(..size).ok_or("truncated DQT")?;
        let table = quant.get_mut(index).ok_or("bad DQT index")?;
        for k in 0..64 {
            table[k] = if wide {
                i32::from(values[2 * k]) << 8 | i32::from(values[2 * k + 1])
            } else {
                i32::from(values[k])
            };
        }
        segment = &rest[size..];
    }
    Ok(())
}

fn read_huffman(
    mut segment: &[u8],
    dc: &mut [Huffman; 4],
    ac: &mut [Huffman; 4],
) -> Result<(), String> {
    while let Some((&info, rest)) = segment.split_first() {
        let counts: [u8; 16] = rest
            .get(..16)
            .ok_or("truncated DHT")?
            .try_into()
            .map_err(|_| "truncated DHT")?;
        let total: usize = counts.iter().map(|&c| usize::from(c)).sum();
        let symbols = rest.get(16..16 + total).ok_or("truncated DHT")?.to_vec();
        let table = Huffman::new(&counts, symbols)?;
        let index = usize::from(info & 15);
        let slot = if info >> 4 == 0 {
            dc.get_mut(index)
        } else {
            ac.get_mut(index)
        };
        *slot.ok_or("bad DHT index")? = table;
        segment = &rest[16 + total..];
    }
    Ok(())
}

fn read_frame(
    segment: &[u8],
    components: &mut Vec<Component>,
) -> Result<(usize, usize, usize, usize), String> {
    if segment.first() != Some(&8) {
        return Err("only 8-bit precision".into());
    }
    let height = u16_at(segment, 1)?;
    let width = u16_at(segment, 3)?;
    let count = usize::from(*segment.get(5).ok_or("truncated SOF")?);
    if width == 0 || height == 0 || !matches!(count, 1 | 3) {
        return Err("unsupported frame".into());
    }
    components.clear();
    for i in 0..count {
        let spec = segment.get(6 + 3 * i..9 + 3 * i).ok_or("truncated SOF")?;
        let (h, v) = (usize::from(spec[1] >> 4), usize::from(spec[1] & 15));
        if !(1..=4).contains(&h) || !(1..=4).contains(&v) {
            return Err("bad sampling factor".into());
        }
        components.push(Component {
            id: spec[0],
            h,
            v,
            quant: usize::from(spec[2] & 3),
            blocks_w: 0,
            blocks_h: 0,
            coefficients: Vec::new(),
            dc_table: 0,
            ac_table: 0,
            predictor: 0,
        });
    }
    let h_max = components.iter().map(|c| c.h).max().unwrap_or(1);
    let v_max = components.iter().map(|c| c.v).max().unwrap_or(1);
    let mcus_x = width.div_ceil(8 * h_max);
    let mcus_y = height.div_ceil(8 * v_max);
    for c in components.iter_mut() {
        c.blocks_w = mcus_x * c.h;
        c.blocks_h = mcus_y * c.v;
        c.coefficients = vec![0; c.blocks_w * c.blocks_h * 64];
    }
    Ok((width, height, h_max, v_max))
}

#[allow(clippy::too_many_arguments)]
fn read_scan(
    data: &[u8],
    start: usize,
    header: &[u8],
    components: &mut [Component],
    quant: &[[i32; 64]; 4],
    dc_tables: &[Huffman; 4],
    ac_tables: &[Huffman; 4],
    restart_interval: usize,
    (width, height, h_max, v_max): (usize, usize, usize, usize),
) -> Result<usize, String> {
    let count = usize::from(*header.first().ok_or("empty SOS")?);
    let mut order = Vec::with_capacity(count);
    for i in 0..count {
        let spec = header.get(1 + 2 * i..3 + 2 * i).ok_or("truncated SOS")?;
        let index = components
            .iter()
            .position(|c| c.id == spec[0])
            .ok_or("scan names an unknown component")?;
        components[index].dc_table = usize::from(spec[1] >> 4) & 3;
        components[index].ac_table = usize::from(spec[1] & 15) & 3;
        components[index].predictor = 0;
        order.push(index);
    }
    let tail = header
        .get(1 + 2 * count..4 + 2 * count)
        .ok_or("truncated SOS")?;
    if tail != [0, 63, 0] {
        return Err("only sequential baseline scans".into());
    }
    let mut bits = Bits::new(data, start);
    // Units: MCUs for interleaved scans; for a single-component scan,
    // the blocks covering that component's own size (T.81 A.2.2).
    let (units_x, units_y) = if count == 1 {
        let c = &components[order[0]];
        (
            (width * c.h).div_ceil(h_max).div_ceil(8),
            (height * c.v).div_ceil(v_max).div_ceil(8),
        )
    } else {
        (width.div_ceil(8 * h_max), height.div_ceil(8 * v_max))
    };
    let total = units_x * units_y;
    let mut block = [0_i32; 64];
    for unit in 0..total {
        if restart_interval > 0 && unit > 0 && unit % restart_interval == 0 {
            bits.restart()?;
            for &i in &order {
                components[i].predictor = 0;
            }
        }
        let (ux, uy) = (unit % units_x, unit / units_x);
        for &i in &order {
            let c = &mut components[i];
            let (bw, bh) = if count == 1 { (1, 1) } else { (c.h, c.v) };
            for by in 0..bh {
                for bx in 0..bw {
                    decode_block(
                        &mut bits,
                        &dc_tables[c.dc_table],
                        &ac_tables[c.ac_table],
                        &quant[c.quant],
                        &mut c.predictor,
                        &mut block,
                    )?;
                    let col = ux * bw + bx;
                    let row = uy * bh + by;
                    let at = (row * c.blocks_w + col) * 64;
                    c.coefficients[at..at + 64].copy_from_slice(&block);
                }
            }
        }
    }
    // Skip to the next marker that is not a restart marker.
    let mut pos = bits.pos;
    while pos + 1 < data.len() {
        if data[pos] == 0xFF && !matches!(data[pos + 1], 0x00 | 0xD0..=0xD7 | 0xFF) {
            return Ok(pos);
        }
        pos += 1;
    }
    Ok(data.len())
}

fn decode_block(
    bits: &mut Bits<'_>,
    dc: &Huffman,
    ac: &Huffman,
    quant: &[i32; 64],
    predictor: &mut i32,
    block: &mut [i32; 64],
) -> Result<(), String> {
    *block = [0; 64];
    let size = u32::from(bits.decode(dc)?);
    if size > 11 {
        return Err("bad DC size".into());
    }
    *predictor += bits.signed(size);
    block[0] = *predictor * quant[0];
    let mut k = 1;
    while k < 64 {
        let rs = bits.decode(ac)?;
        let (run, size) = (usize::from(rs >> 4), u32::from(rs & 15));
        if size == 0 {
            if run == 15 {
                k += 16;
                continue;
            }
            break;
        }
        k += run;
        if k > 63 {
            return Err("AC run past the block".into());
        }
        block[ZIGZAG[k]] = bits.signed(size) * quant[k];
        k += 1;
    }
    Ok(())
}

/// Inverse DCT of one block into level-shifted, clamped samples.
fn idct(block: &[i32], out: &mut [u8; 64], cosines: &[[f64; 8]; 8]) {
    let mut temp = [0.0_f64; 64];
    for y in 0..8 {
        for u in 0..8 {
            let mut sum = 0.0;
            for v in 0..8 {
                sum += cosines[y][v] * f64::from(block[v * 8 + u]);
            }
            temp[y * 8 + u] = sum;
        }
    }
    for y in 0..8 {
        for x in 0..8 {
            let mut sum = 0.0;
            for u in 0..8 {
                sum += cosines[x][u] * temp[y * 8 + u];
            }
            out[y * 8 + x] = (sum / 4.0 + 128.0).round().clamp(0.0, 255.0) as u8;
        }
    }
}

/// `cosines[x][u] = C(u) cos((2x + 1) u pi / 16)`.
fn cosine_table() -> [[f64; 8]; 8] {
    let mut table = [[0.0; 8]; 8];
    for x in 0..8 {
        for u in 0..8 {
            let c = if u == 0 {
                std::f64::consts::FRAC_1_SQRT_2
            } else {
                1.0
            };
            table[x][u] = c * ((2 * x + 1) as f64 * u as f64 * std::f64::consts::PI / 16.0).cos();
        }
    }
    table
}

fn assemble(
    components: &[Component],
    width: usize,
    height: usize,
    h_max: usize,
    v_max: usize,
) -> Image {
    let cosines = cosine_table();
    let mut planes = Vec::with_capacity(components.len());
    for c in components {
        let plane_w = c.blocks_w * 8;
        let mut plane = vec![0_u8; plane_w * c.blocks_h * 8];
        let mut samples = [0_u8; 64];
        for by in 0..c.blocks_h {
            for bx in 0..c.blocks_w {
                let at = (by * c.blocks_w + bx) * 64;
                idct(&c.coefficients[at..at + 64], &mut samples, &cosines);
                for y in 0..8 {
                    let row = (by * 8 + y) * plane_w + bx * 8;
                    plane[row..row + 8].copy_from_slice(&samples[y * 8..y * 8 + 8]);
                }
            }
        }
        // The component's own size (T.81 A.1.1).
        let comp_w = (width * c.h).div_ceil(h_max);
        let comp_h = (height * c.v).div_ceil(v_max);
        planes.push((plane, plane_w, comp_w, comp_h, c.h, c.v));
    }
    let sample = |p: usize, x: usize, y: usize| -> f64 {
        let (plane, plane_w, comp_w, comp_h, h, v) = &planes[p];
        if *h == h_max && *v == v_max {
            return f64::from(plane[y * plane_w + x]);
        }
        // Centred linear interpolation between the component's samples.
        let fx =
            ((x as f64 + 0.5) * *h as f64 / h_max as f64 - 0.5).clamp(0.0, (comp_w - 1) as f64);
        let fy =
            ((y as f64 + 0.5) * *v as f64 / v_max as f64 - 0.5).clamp(0.0, (comp_h - 1) as f64);
        let (x0, y0) = (fx.floor() as usize, fy.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(comp_w - 1), (y0 + 1).min(comp_h - 1));
        let (ax, ay) = (fx - x0 as f64, fy - y0 as f64);
        let at = |xx: usize, yy: usize| f64::from(plane[yy * plane_w + xx]);
        let top = at(x0, y0) * (1.0 - ax) + at(x1, y0) * ax;
        let bottom = at(x0, y1) * (1.0 - ax) + at(x1, y1) * ax;
        top * (1.0 - ay) + bottom * ay
    };
    let clamp = |v: f64| v.round().clamp(0.0, 255.0) as u8;
    let mut pixels = Vec::with_capacity(width * height * components.len());
    for y in 0..height {
        for x in 0..width {
            if components.len() == 1 {
                pixels.push(clamp(sample(0, x, y)));
            } else {
                let (l, cb, cr) = (
                    sample(0, x, y),
                    sample(1, x, y) - 128.0,
                    sample(2, x, y) - 128.0,
                );
                pixels.push(clamp(l + 1.402 * cr));
                pixels.push(clamp(l - 0.344_136 * cb - 0.714_136 * cr));
                pixels.push(clamp(l + 1.772 * cb));
            }
        }
    }
    Image {
        width,
        height,
        components: components.len(),
        pixels,
    }
}
