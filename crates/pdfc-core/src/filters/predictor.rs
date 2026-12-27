//! PNG (RFC 2083 §6) and TIFF 6.0 predictor 2 post-processing for
//! `FlateDecode` and `LZWDecode` (ISO 32000-1 §7.4.4.4).

use crate::dictionary::Dictionary;
use crate::error::{Error, Result};

/// Largest accepted `/Colors` value.
const MAX_COLORS: usize = 32;
/// Largest accepted `/Columns` value.
const MAX_COLUMNS: usize = 1 << 24;
/// Largest accepted `/BitsPerComponent` value.
const BITS_MAX: usize = 16;

// The widest row fits in a 32-bit `usize` once divided into bytes (the bit
// count itself does not, so `row_bytes` multiplies in `u64`).
const _: () = assert!(
    (MAX_COLORS as u64 * BITS_MAX as u64 * MAX_COLUMNS as u64).div_ceil(8) <= u32::MAX as u64
);

/// Predictor parameters taken from a `/DecodeParms` dictionary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Predictor {
    kind: i64,
    colors: usize,
    bits: usize,
    columns: usize,
}

impl Predictor {
    /// Reads `/Predictor`, `/Colors`, `/BitsPerComponent` and `/Columns`.
    pub(crate) fn from_params(params: Option<&Dictionary<'_>>) -> Result<Self> {
        let int = |key: &[u8], default: i64| {
            params
                .and_then(|p| p.get(key).ok())
                .and_then(|o| o.as_i64().ok())
                .unwrap_or(default)
        };
        let kind = int(b"Predictor", 1);
        let colors = usize::try_from(int(b"Colors", 1)).unwrap_or(0);
        let bits = usize::try_from(int(b"BitsPerComponent", 8)).unwrap_or(0);
        let columns = usize::try_from(int(b"Columns", 1)).unwrap_or(0);
        let predictor = Self {
            kind,
            colors,
            bits,
            columns,
        };
        if predictor.is_identity() {
            return Ok(predictor);
        }
        if colors == 0 || colors > MAX_COLORS || columns == 0 || columns > MAX_COLUMNS {
            return Err(invalid("invalid predictor /Colors or /Columns"));
        }
        if !matches!(bits, 1 | 2 | 4 | 8 | BITS_MAX) {
            return Err(invalid("invalid predictor /BitsPerComponent"));
        }
        Ok(predictor)
    }

    fn is_identity(&self) -> bool {
        self.kind < 2 || (self.kind > 2 && self.kind < 10) || self.kind > 15
    }

    /// Asserts what [`Predictor::from_params`] checked for a predictor
    /// that is not the identity.
    fn assert_valid(&self) {
        assert!(!self.is_identity());
        assert!(self.colors >= 1 && self.colors <= MAX_COLORS);
        assert!(self.columns >= 1 && self.columns <= MAX_COLUMNS);
        assert!(self.bits >= 1 && self.bits <= BITS_MAX);
    }

    fn bytes_per_pixel(&self) -> usize {
        (self.colors * self.bits).div_ceil(8)
    }

    fn row_bytes(&self) -> usize {
        // The bit count can exceed a 32-bit `usize`; the byte count cannot.
        let bits = self.colors as u64 * self.bits as u64 * self.columns as u64;
        bits.div_ceil(8) as usize
    }

    /// Undoes the prediction in place (TIFF) or into a new buffer (PNG).
    pub(crate) fn apply(&self, data: Vec<u8>, max_output: usize) -> Result<Vec<u8>> {
        if data.is_empty() || self.is_identity() {
            return Ok(data);
        }
        self.assert_valid();
        if self.kind == 2 {
            return Ok(self.undo_tiff(data));
        }
        self.undo_png(&data, max_output)
    }

    fn undo_png(&self, data: &[u8], max_output: usize) -> Result<Vec<u8>> {
        const SHORT_ROW_MAX: usize = 64 << 10;
        let row = self.row_bytes();
        let bpp = self.bytes_per_pixel();
        // Keep padding a short final row, but a lone tag cannot justify
        // allocating an arbitrarily wide first row.
        if row > max_output || row > data.len().max(SHORT_ROW_MAX) {
            return Err(Error::Limit("PNG predictor row"));
        }
        let stride = row + 1;
        let rows = data.len().div_ceil(stride);
        let capacity = rows
            .checked_mul(row)
            .filter(|&n| n <= max_output)
            .ok_or(Error::Limit("decoded stream size"))?;
        debug_assert!(bpp >= 1 && bpp <= row);
        // The preceding output row already contains the unfiltered bytes.
        // An empty slice represents the all-zero row above the first row.
        let mut out = vec![0; capacity];
        let mut previous: &[u8] = &[];
        for (chunk, current) in data.chunks(stride).zip(out.chunks_exact_mut(row)) {
            let (&filter, body) = chunk.split_first().ok_or(invalid("empty PNG row"))?;
            current[..body.len()].copy_from_slice(body);
            unfilter_row(filter, current, previous, bpp)?;
            previous = current;
        }
        debug_assert_eq!(out.len(), capacity);
        Ok(out)
    }

    fn undo_tiff(&self, mut data: Vec<u8>) -> Vec<u8> {
        let row = self.row_bytes();
        match self.bits {
            8 => {
                let colors = self.colors;
                for line in data.chunks_mut(row) {
                    for index in colors..line.len() {
                        line[index] = line[index].wrapping_add(line[index - colors]);
                    }
                }
            }
            16 => {
                let step = self.colors * 2;
                for line in data.chunks_mut(row) {
                    let mut index = step;
                    while index + 1 < line.len() {
                        let left = u16::from_be_bytes([line[index - step], line[index - step + 1]]);
                        let here = u16::from_be_bytes([line[index], line[index + 1]]);
                        let sum = here.wrapping_add(left).to_be_bytes();
                        line[index] = sum[0];
                        line[index + 1] = sum[1];
                        index += 2;
                    }
                }
            }
            bits => {
                let samples = self.colors * self.columns;
                let mask = (1_u16 << bits) - 1;
                for line in data.chunks_mut(row) {
                    // A truncated packed row contains only this many samples.
                    let available = (line.len() * (8 / bits)).min(samples);
                    for sample in self.colors..available {
                        let left = read_bits(line, sample - self.colors, bits);
                        let here = read_bits(line, sample, bits);
                        write_bits(line, sample, bits, (here + left) & mask);
                    }
                }
            }
        }
        data
    }
}

fn read_bits(line: &[u8], sample: usize, bits: usize) -> u16 {
    let bit = sample * bits;
    let Some(&byte) = line.get(bit / 8) else {
        return 0;
    };
    let shift = 8 - bits - (bit % 8);
    (u16::from(byte) >> shift) & ((1 << bits) - 1)
}

fn write_bits(line: &mut [u8], sample: usize, bits: usize, value: u16) {
    let bit = sample * bits;
    let Some(byte) = line.get_mut(bit / 8) else {
        return;
    };
    let shift = 8 - bits - (bit % 8);
    let mask = (((1_u16 << bits) - 1) << shift) as u8;
    *byte = (*byte & !mask) | (((value << shift) as u8) & mask);
}

/// Reverses one PNG filter type on `current` given the previous row.
fn unfilter_row(filter: u8, current: &mut [u8], previous: &[u8], bpp: usize) -> Result<()> {
    debug_assert!(previous.is_empty() || current.len() == previous.len());
    let above = |index: usize| previous.get(index).copied().unwrap_or(0);
    debug_assert!(bpp >= 1);
    match filter {
        0 => {}
        1 => {
            for index in bpp..current.len() {
                current[index] = current[index].wrapping_add(current[index - bpp]);
            }
        }
        2 => {
            for (byte, &above) in current.iter_mut().zip(previous) {
                *byte = byte.wrapping_add(above);
            }
        }
        3 => {
            for index in 0..current.len() {
                let left = if index >= bpp {
                    current[index - bpp]
                } else {
                    0
                };
                let average = u16::midpoint(u16::from(left), u16::from(above(index)));
                current[index] = current[index].wrapping_add(average as u8);
            }
        }
        4 => {
            for index in 0..current.len() {
                let (left, upper_left) = if index >= bpp {
                    (current[index - bpp], above(index - bpp))
                } else {
                    (0, 0)
                };
                current[index] = current[index].wrapping_add(paeth(left, above(index), upper_left));
            }
        }
        _ => return Err(invalid("unknown PNG row filter type")),
    }
    Ok(())
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = i16::from(a) + i16::from(b) - i16::from(c);
    let pa = (p - i16::from(a)).abs();
    let pb = (p - i16::from(b)).abs();
    let pc = (p - i16::from(c)).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// Applies the PNG "Up" filter to whole rows of `columns` bytes, producing
/// predictor-12 data for writing cross-reference streams.
pub(crate) fn encode_png_up(data: &[u8], columns: usize) -> Vec<u8> {
    if columns == 0 {
        return data.to_vec();
    }
    let mut out = Vec::with_capacity(data.len() + data.len() / columns + 1);
    debug_assert!(data.len().is_multiple_of(columns), "rows are whole");
    let mut previous: &[u8] = &[];
    for row in data.chunks(columns) {
        out.push(2);
        for (index, &byte) in row.iter().enumerate() {
            let above = previous.get(index).copied().unwrap_or(0);
            out.push(byte.wrapping_sub(above));
        }
        previous = row;
    }
    debug_assert_eq!(out.len(), data.len() + data.len().div_ceil(columns));
    out
}

fn invalid(reason: &'static str) -> Error {
    Error::Filter {
        filter: "Predictor",
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_png_reuses_input_and_large_rows_are_bounded() {
        let widest = Predictor {
            kind: 15,
            colors: MAX_COLORS,
            bits: BITS_MAX,
            columns: MAX_COLUMNS,
        };
        assert_eq!(widest.row_bytes(), 1 << 30);
        assert!(
            widest
                .apply(Vec::with_capacity(8), 0)
                .is_ok_and(|v| v.is_empty() && v.capacity() >= 8)
        );
        assert!(matches!(widest.apply(vec![0], 1024), Err(Error::Limit(_))));
        let wide = Predictor {
            colors: 1,
            bits: 8,
            columns: 65537,
            ..widest
        };
        assert!(matches!(wide.apply(vec![0], 65537), Err(Error::Limit(_))));
        assert!(
            wide.apply(vec![0; 65538], 65537)
                .is_ok_and(|v| v.len() == 65537)
        );
    }
}
