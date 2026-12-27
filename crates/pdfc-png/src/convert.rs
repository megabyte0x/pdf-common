//! Conversion of decoded native pixels to 8-bit RGBA, RGB or grey.
//!
//! Rules: samples below 8 bits are scaled to the full 0..=255 range
//! (`v * 255 / (2^d - 1)`); 16-bit samples keep their high byte; palette
//! indices look up the palette (an index past its end reads as opaque
//! black); `tRNS` becomes alpha 0 where a pixel matches it exactly at the
//! file's bit depth. RGB and grey output drop alpha without compositing,
//! and grey output from colour uses the integer luma
//! `(77 R + 150 G + 29 B + 128) >> 8`, which maps grey pixels to themselves.

use crate::types::{BitDepth, ColorType, Header, Transparency};

/// Pixel layout of decoded output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum OutputFormat {
    /// The file's own layout: packed rows below 8 bits, big-endian 16-bit
    /// samples, palette indices for indexed colour.
    #[default]
    Native,
    /// 8-bit RGBA.
    Rgba8,
    /// 8-bit RGB (alpha dropped).
    Rgb8,
    /// 8-bit grey (alpha dropped; colour reduced to luma).
    Gray8,
}

impl OutputFormat {
    /// Colour type and bit depth of output pixels for a file with `header`.
    #[must_use]
    pub const fn layout(self, header: &Header) -> (ColorType, BitDepth) {
        match self {
            Self::Native => (header.color_type, header.bit_depth),
            Self::Rgba8 => (ColorType::Rgba, BitDepth::Eight),
            Self::Rgb8 => (ColorType::Rgb, BitDepth::Eight),
            Self::Gray8 => (ColorType::Gray, BitDepth::Eight),
        }
    }
}

/// Entries of the RGBA palette: one per 8-bit index.
const PALETTE_ENTRIES: usize = 256;

/// Everything about the source format that conversion needs.
#[derive(Debug, Clone)]
pub(crate) struct Converter {
    color_type: ColorType,
    bits: u8,
    /// RGBA for each possible palette index.
    palette_rgba: Vec<[u8; 4]>,
    /// The transparent sample values at the file's bit depth.
    key: Option<[u16; 3]>,
}

impl Converter {
    pub(crate) fn new(
        header: &Header,
        palette: Option<&[[u8; 3]]>,
        transparency: Option<&Transparency>,
    ) -> Self {
        let mut palette_rgba = Vec::new();
        if header.color_type == ColorType::Indexed {
            palette_rgba = vec![[0, 0, 0, 255]; PALETTE_ENTRIES];
            for (slot, rgb) in palette_rgba.iter_mut().zip(palette.unwrap_or(&[])) {
                *slot = [rgb[0], rgb[1], rgb[2], 255];
            }
            if let Some(Transparency::Palette(alpha)) = transparency {
                for (slot, &a) in palette_rgba.iter_mut().zip(alpha) {
                    slot[3] = a;
                }
            }
        }
        let key = match transparency {
            Some(Transparency::Gray(g)) if header.color_type == ColorType::Gray => Some([*g, 0, 0]),
            Some(Transparency::Rgb(rgb)) if header.color_type == ColorType::Rgb => Some(*rgb),
            _ => None,
        };
        Self {
            color_type: header.color_type,
            bits: header.bit_depth.bits(),
            palette_rgba,
            key,
        }
    }

    /// Converts whole rows of native pixels (`row_bytes` each, `width_px`
    /// pixels) into `target`. `Native` is returned unchanged.
    pub(crate) fn convert(
        &self,
        native: Vec<u8>,
        width_px: u32,
        row_bytes: usize,
        target: OutputFormat,
    ) -> Vec<u8> {
        let width = width_px as usize;
        if self.is_identity(target) || native.is_empty() {
            return native;
        }
        assert!(native.len().is_multiple_of(row_bytes));
        let channels = match target {
            OutputFormat::Native => unreachable!("identity handled above"),
            OutputFormat::Rgba8 => 4,
            OutputFormat::Rgb8 => 3,
            OutputFormat::Gray8 => 1,
        };
        let height = native.len() / row_bytes;
        let mut out = vec![0u8; width * channels * height];
        let mut rgba = vec![[0u8; 4]; width];
        let rows = native
            .chunks_exact(row_bytes)
            .zip(out.chunks_exact_mut(width * channels));
        let direct = self.color_type == ColorType::Indexed && self.bits == 8 && channels >= 3;
        for (source, target_row) in rows {
            if direct {
                self.indexed8_row(source, channels, target_row);
            } else {
                self.row_to_rgba(source, &mut rgba);
                pack_row(&rgba, channels, target_row);
            }
        }
        out
    }

    /// Writes 8-bit palette indices straight to RGB or RGBA pixels, without
    /// the RGBA row in between. RGB pixels are stored four bytes at a time,
    /// the fourth landing where the next pixel then goes; the last pixel is
    /// stored exactly.
    fn indexed8_row(&self, source: &[u8], channels: usize, out: &mut [u8]) {
        // Every 8-bit index is in range, so the lookups need no checks.
        let palette = &self.palette_rgba[..PALETTE_ENTRIES];
        if channels == 4 {
            for (pixel, &index) in out.as_chunks_mut::<4>().0.iter_mut().zip(source) {
                *pixel = palette[usize::from(index)];
            }
            return;
        }
        assert_eq!(channels, 3);
        let width = out.len() / 3;
        let Some((last, rest)) = source[..width].split_last() else {
            return;
        };
        for (i, &index) in rest.iter().enumerate() {
            out[3 * i..3 * i + 4].copy_from_slice(&palette[usize::from(index)]);
        }
        out[3 * rest.len()..].copy_from_slice(&palette[usize::from(*last)][..3]);
    }

    fn is_identity(&self, target: OutputFormat) -> bool {
        let eight = self.bits == 8;
        match target {
            OutputFormat::Native => true,
            OutputFormat::Rgba8 => eight && self.color_type == ColorType::Rgba,
            OutputFormat::Rgb8 => eight && self.color_type == ColorType::Rgb && self.key.is_none(),
            OutputFormat::Gray8 => {
                eight && self.color_type == ColorType::Gray && self.key.is_none()
            }
        }
    }

    /// Expands one native row into RGBA pixels.
    pub(crate) fn row_to_rgba(&self, source: &[u8], out: &mut [[u8; 4]]) {
        match (self.color_type, self.bits) {
            (ColorType::Indexed, 8) => {
                for (pixel, &index) in out.iter_mut().zip(source) {
                    *pixel = self.palette_rgba[usize::from(index)];
                }
            }
            (ColorType::Indexed, bits) => {
                for (i, pixel) in out.iter_mut().enumerate() {
                    *pixel = self.palette_rgba[usize::from(packed(source, i, bits))];
                }
            }
            (ColorType::Gray, 16) => self.gray16_to_rgba(source, out),
            (ColorType::Gray, bits) => self.gray_to_rgba(source, bits, out),
            (ColorType::Rgb, 8) => self.rgb8_to_rgba(source, out),
            (ColorType::Rgb, _) => self.rgb16_to_rgba(source, out),
            (ColorType::GrayAlpha, bits) => {
                let n = usize::from(bits / 4);
                for (pixel, s) in out.iter_mut().zip(source.chunks_exact(n)) {
                    let (g, a) = (s[0], s[n / 2]);
                    *pixel = [g, g, g, a];
                }
            }
            (ColorType::Rgba, bits) => {
                let n = usize::from(bits / 2);
                let step = n / 4;
                for (pixel, s) in out.iter_mut().zip(source.chunks_exact(n)) {
                    *pixel = [s[0], s[step], s[2 * step], s[3 * step]];
                }
            }
        }
    }

    fn gray_to_rgba(&self, source: &[u8], bits: u8, out: &mut [[u8; 4]]) {
        let scale = match bits {
            1 => 255,
            2 => 85,
            4 => 17,
            _ => 1,
        };
        let key = self.key.map(|k| k[0]);
        for (i, pixel) in out.iter_mut().enumerate() {
            let sample = if bits == 8 {
                source[i]
            } else {
                packed(source, i, bits)
            };
            let alpha = if key == Some(u16::from(sample)) {
                0
            } else {
                255
            };
            let g = sample * scale;
            *pixel = [g, g, g, alpha];
        }
    }

    fn gray16_to_rgba(&self, source: &[u8], out: &mut [[u8; 4]]) {
        let key = self.key.map(|k| k[0]);
        for (pixel, s) in out.iter_mut().zip(source.as_chunks::<2>().0.iter()) {
            let alpha = if key == Some(u16::from_be_bytes([s[0], s[1]])) {
                0
            } else {
                255
            };
            *pixel = [s[0], s[0], s[0], alpha];
        }
    }

    fn rgb8_to_rgba(&self, source: &[u8], out: &mut [[u8; 4]]) {
        let pixels = out.iter_mut().zip(source.as_chunks::<3>().0.iter());
        match self.key {
            None => {
                for (pixel, s) in pixels {
                    *pixel = [s[0], s[1], s[2], 255];
                }
            }
            Some(key) => {
                for (pixel, s) in pixels {
                    let rgb = [u16::from(s[0]), u16::from(s[1]), u16::from(s[2])];
                    *pixel = [s[0], s[1], s[2], if rgb == key { 0 } else { 255 }];
                }
            }
        }
    }

    fn rgb16_to_rgba(&self, source: &[u8], out: &mut [[u8; 4]]) {
        for (pixel, s) in out.iter_mut().zip(source.as_chunks::<6>().0.iter()) {
            let rgb = [
                u16::from_be_bytes([s[0], s[1]]),
                u16::from_be_bytes([s[2], s[3]]),
                u16::from_be_bytes([s[4], s[5]]),
            ];
            let alpha = if self.key == Some(rgb) { 0 } else { 255 };
            *pixel = [s[0], s[2], s[4], alpha];
        }
    }
}

/// The `index`-th `bits`-bit sample of a packed row (bits 1, 2 or 4).
fn packed(row: &[u8], index: usize, bits: u8) -> u8 {
    let bits = usize::from(bits);
    debug_assert!(bits == 1 || bits == 2 || bits == 4);
    let bit = index * bits;
    (row[bit >> 3] >> (8 - bits - (bit & 7))) & ((1u8 << bits) - 1)
}

/// Writes RGBA pixels as 4, 3 or 1 channels.
fn pack_row(rgba: &[[u8; 4]], channels: usize, out: &mut [u8]) {
    match channels {
        4 => {
            for (o, p) in out.as_chunks_mut::<4>().0.iter_mut().zip(rgba) {
                o.copy_from_slice(p);
            }
        }
        3 => {
            for (o, p) in out.as_chunks_mut::<3>().0.iter_mut().zip(rgba) {
                o.copy_from_slice(&p[..3]);
            }
        }
        _ => {
            debug_assert_eq!(channels, 1);
            for (o, p) in out.iter_mut().zip(rgba) {
                *o = luma(p[0], p[1], p[2]);
            }
        }
    }
}

/// Integer Rec. 601 luma; exact for grey (r == g == b).
pub(crate) const fn luma(r: u8, g: u8, b: u8) -> u8 {
    ((LUMA_RED * r as u32 + LUMA_GREEN * g as u32 + LUMA_BLUE * b as u32 + 128) >> 8) as u8
}

/// Luma weights in 1/256ths.
const LUMA_RED: u32 = 77;
const LUMA_GREEN: u32 = 150;
const LUMA_BLUE: u32 = 29;
// The weights sum to one, so grey maps to itself.
const _: () = assert!(LUMA_RED + LUMA_GREEN + LUMA_BLUE == 1 << 8);

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn header(color_type: ColorType, bit_depth: BitDepth) -> Header {
        Header {
            width_px: 3,
            height_px: 1,
            bit_depth,
            color_type,
            interlaced: false,
        }
    }

    #[test]
    fn luma_keeps_grey() {
        for v in 0..=255u8 {
            assert_eq!(luma(v, v, v), v);
        }
    }

    #[test]
    fn low_depth_grey_is_scaled_and_keyed() {
        let h = header(ColorType::Gray, BitDepth::Two);
        let converter = Converter::new(&h, None, Some(&Transparency::Gray(1)));
        // Samples 3, 1, 0 packed MSB first.
        let rgba = converter.convert(vec![0b1101_0000], 3, 1, OutputFormat::Rgba8);
        assert_eq!(rgba, [255, 255, 255, 255, 85, 85, 85, 0, 0, 0, 0, 255]);
        let gray = converter.convert(vec![0b1101_0000], 3, 1, OutputFormat::Gray8);
        assert_eq!(gray, [255, 85, 0]);
    }

    #[test]
    fn palette_lookup_with_alpha_and_out_of_range_index() {
        let h = header(ColorType::Indexed, BitDepth::Eight);
        let palette = [[10, 20, 30], [40, 50, 60]];
        let converter = Converter::new(&h, Some(&palette), Some(&Transparency::Palette(vec![7])));
        let rgba = converter.convert(vec![0, 1, 9], 3, 3, OutputFormat::Rgba8);
        assert_eq!(rgba, [10, 20, 30, 7, 40, 50, 60, 255, 0, 0, 0, 255]);
        let rgb = converter.convert(vec![1, 0, 1], 3, 3, OutputFormat::Rgb8);
        assert_eq!(rgb, [40, 50, 60, 10, 20, 30, 40, 50, 60]);
    }

    /// The direct palette path gives the same bytes as the RGBA row in
    /// between, at widths from one pixel up and with partial palettes.
    #[test]
    fn direct_palette_rows_match_the_rgba_path() {
        let mut seed = 0x51ED_2705u32;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        for width in [1u32, 2, 3, 7, 64, 101] {
            let entries = 1 + next() as usize % 256;
            let palette: Vec<[u8; 3]> = (0..entries)
                .map(|_| [next() as u8, next() as u8, next() as u8])
                .collect();
            let alpha: Vec<u8> = (0..next() as usize % entries)
                .map(|_| next() as u8)
                .collect();
            let h = Header {
                width_px: width,
                height_px: 3,
                ..header(ColorType::Indexed, BitDepth::Eight)
            };
            let converter = Converter::new(&h, Some(&palette), Some(&Transparency::Palette(alpha)));
            let native: Vec<u8> = (0..3 * width).map(|_| next() as u8).collect();
            for (format, channels) in [(OutputFormat::Rgb8, 3), (OutputFormat::Rgba8, 4)] {
                let mut expected = Vec::new();
                let mut rgba = vec![[0u8; 4]; width as usize];
                for row in native.chunks_exact(width as usize) {
                    converter.row_to_rgba(row, &mut rgba);
                    let mut packed = vec![0u8; width as usize * channels];
                    pack_row(&rgba, channels, &mut packed);
                    expected.extend_from_slice(&packed);
                }
                let got = converter.convert(native.clone(), width, width as usize, format);
                assert_eq!(got, expected, "width {width} {format:?}");
            }
        }
    }

    #[test]
    fn sixteen_bit_keeps_high_bytes() {
        let h = header(ColorType::Rgba, BitDepth::Sixteen);
        let converter = Converter::new(&h, None, None);
        let native: Vec<u8> = (0..24).collect();
        let rgba = converter.convert(native, 3, 24, OutputFormat::Rgba8);
        assert_eq!(rgba, [0, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22]);
        let identity = header(ColorType::Rgb, BitDepth::Eight);
        let same =
            Converter::new(&identity, None, None).convert(vec![1; 9], 3, 9, OutputFormat::Rgb8);
        assert_eq!(same, vec![1; 9]);
    }
}
