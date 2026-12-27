//! Helpers shared by the integration tests (included with `mod common`).
#![allow(dead_code)]

use pdfc_png::{BitDepth, ColorType, EncodeOptions};

/// A small deterministic generator (xorshift64*).
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    pub(crate) fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n
    }

    pub(crate) fn bytes(&mut self, count: usize) -> Vec<u8> {
        (0..count).map(|_| self.next_u64() as u8).collect()
    }
}

pub(crate) const ALL_FORMATS: [(ColorType, BitDepth); 15] = [
    (ColorType::Gray, BitDepth::One),
    (ColorType::Gray, BitDepth::Two),
    (ColorType::Gray, BitDepth::Four),
    (ColorType::Gray, BitDepth::Eight),
    (ColorType::Gray, BitDepth::Sixteen),
    (ColorType::Rgb, BitDepth::Eight),
    (ColorType::Rgb, BitDepth::Sixteen),
    (ColorType::Indexed, BitDepth::One),
    (ColorType::Indexed, BitDepth::Two),
    (ColorType::Indexed, BitDepth::Four),
    (ColorType::Indexed, BitDepth::Eight),
    (ColorType::GrayAlpha, BitDepth::Eight),
    (ColorType::GrayAlpha, BitDepth::Sixteen),
    (ColorType::Rgba, BitDepth::Eight),
    (ColorType::Rgba, BitDepth::Sixteen),
];

/// Bytes per row of `width_px` pixels in `(color, depth)`.
pub(crate) fn row_bytes(color: ColorType, depth: BitDepth, width_px: u32) -> usize {
    let bits = usize::from(color.channels()) * usize::from(depth.bits()) * width_px as usize;
    bits.div_ceil(8)
}

/// Pixels of `(color, depth)` that mix smooth areas, runs and noise; the
/// padding bits at row ends are zero, and palette indices stay below
/// `palette_len`.
pub(crate) fn pixels(
    rng: &mut Rng,
    color: ColorType,
    depth: BitDepth,
    width_px: u32,
    height_px: u32,
) -> Vec<u8> {
    let row = row_bytes(color, depth, width_px);
    let mut out = Vec::with_capacity(row * height_px as usize);
    let bits = u32::from(depth.bits());
    let samples_per_row = usize::from(color.channels()) * width_px as usize;
    for y in 0..height_px as usize {
        let mut line = vec![0u8; row];
        let noisy = rng.below(3) == 0;
        for i in 0..samples_per_row {
            let smooth = (i * 7 + y * 3) as u64;
            let value = if noisy { rng.next_u64() } else { smooth };
            let max = if color == ColorType::Indexed {
                (1u64 << bits).min(palette_len(depth) as u64)
            } else {
                1u64 << bits
            };
            let sample = value % max;
            set_sample(&mut line, i, bits, sample as u16);
        }
        out.extend_from_slice(&line);
    }
    out
}

pub(crate) fn palette_len(depth: BitDepth) -> usize {
    (1usize << depth.bits()).min(256) - 1
}

pub(crate) fn palette(depth: BitDepth) -> Vec<[u8; 3]> {
    (0..palette_len(depth))
        .map(|i| [i as u8, (i * 3) as u8, 255 - i as u8])
        .collect()
}

fn set_sample(line: &mut [u8], index: usize, bits: u32, value: u16) {
    match bits {
        16 => line[index * 2..index * 2 + 2].copy_from_slice(&value.to_be_bytes()),
        8 => line[index] = value as u8,
        _ => {
            let bit = index * bits as usize;
            let shift = 8 - bits as usize - bit % 8;
            line[bit / 8] |= (value as u8) << shift;
        }
    }
}

/// Encoding options for `(color, depth)`, with a palette when indexed.
pub(crate) fn options(color: ColorType, depth: BitDepth) -> EncodeOptions {
    let mut options = EncodeOptions::new(color);
    options.bit_depth = depth;
    if color == ColorType::Indexed {
        options.palette = Some(palette(depth));
    }
    options
}

/// Wraps `data` as a chunk of `kind`.
pub(crate) fn chunk(kind: [u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 12);
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    let mut crc = pdfc_flate::Crc32::new();
    crc.update(&kind);
    crc.update(data);
    out.extend_from_slice(&crc.finalize().to_be_bytes());
    out
}

/// The chunks of a PNG file: (type, data).
pub(crate) fn chunks(png: &[u8]) -> Vec<([u8; 4], Vec<u8>)> {
    let mut out = Vec::new();
    let mut at = 8;
    while at + 12 <= png.len() {
        let length = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
        let kind: [u8; 4] = png[at + 4..at + 8].try_into().unwrap();
        out.push((kind, png[at + 8..at + 8 + length].to_vec()));
        at += 12 + length;
    }
    out
}

pub(crate) const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

/// An IHDR chunk's data.
pub(crate) fn ihdr(width_px: u32, height_px: u32, depth: u8, color: u8, interlace: u8) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(&width_px.to_be_bytes());
    data.extend_from_slice(&height_px.to_be_bytes());
    data.extend_from_slice(&[depth, color, 0, 0, interlace]);
    data
}
