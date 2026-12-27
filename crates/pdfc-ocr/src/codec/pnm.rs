//! Netpbm images (PBM, PGM, PPM; plain and raw), per the Netpbm format
//! descriptions.

use crate::image::{check_dimensions, luma_601};
use crate::{GrayImage, Limits, OcrError};

/// Largest sample value accepted.
const MAXVAL_MAX: u32 = 65_535;

pub(super) fn decode(data: &[u8], limits: &Limits) -> Result<GrayImage, OcrError> {
    let kind = data[1];
    let mut cursor = Cursor { data, pos: 2 };
    let width = cursor.number()?;
    let height = cursor.number()?;
    check_dimensions(width, height, limits)?;
    let maxval = if matches!(kind, b'1' | b'4') {
        1
    } else {
        cursor.number()?
    };
    if maxval == 0 || maxval > MAXVAL_MAX {
        return Err(OcrError::Invalid("PNM maximum value"));
    }
    let pixels = width as usize * height as usize;
    let gray = match kind {
        b'1' => (0..pixels)
            .map(|_| cursor.bit().map(|b| if b { 0 } else { 255 }))
            .collect::<Result<Vec<_>, _>>()?,
        b'4' => raw_bits(
            data.get(cursor.pos + 1..)
                .ok_or(OcrError::Truncated("PBM pixels"))?,
            width,
            height,
        )?,
        b'2' | b'5' => samples(&mut cursor, kind == b'5', pixels, maxval)?,
        _ => {
            let rgb = samples(&mut cursor, kind == b'6', pixels * 3, maxval)?;
            rgb.as_chunks::<3>()
                .0
                .iter()
                .map(|c| luma_601(c[0], c[1], c[2]))
                .collect()
        }
    };
    GrayImage::from_luma(width, height, gray, limits)
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Cursor<'_> {
    /// Skips whitespace and comments.
    fn skip_space(&mut self) {
        while self.pos < self.data.len() {
            match self.data[self.pos] {
                b'#' => {
                    while self.pos < self.data.len() && self.data[self.pos] != b'\n' {
                        self.pos += 1;
                    }
                }
                c if c.is_ascii_whitespace() => self.pos += 1,
                _ => break,
            }
        }
    }

    /// A decimal number of at most 9 digits.
    fn number(&mut self) -> Result<u32, OcrError> {
        self.skip_space();
        let start = self.pos;
        while self.pos < self.data.len()
            && self.data[self.pos].is_ascii_digit()
            && self.pos - start < 9
        {
            self.pos += 1;
        }
        if self.pos == start {
            return Err(OcrError::Truncated("PNM header"));
        }
        let mut value = 0u32;
        for &d in &self.data[start..self.pos] {
            value = value * 10 + u32::from(d - b'0');
        }
        Ok(value)
    }

    /// One plain-PBM bit ('1' is black).
    fn bit(&mut self) -> Result<bool, OcrError> {
        self.skip_space();
        match self.data.get(self.pos) {
            Some(b'0') => {
                self.pos += 1;
                Ok(false)
            }
            Some(b'1') => {
                self.pos += 1;
                Ok(true)
            }
            Some(_) => Err(OcrError::Invalid("PBM bit")),
            None => Err(OcrError::Truncated("PBM pixels")),
        }
    }
}

/// Raw PBM rows: 1 bit per pixel, MSB first, rows padded to bytes.
fn raw_bits(body: &[u8], width: u32, height: u32) -> Result<Vec<u8>, OcrError> {
    let row_bytes = (width as usize).div_ceil(8);
    if body.len() < row_bytes * height as usize {
        return Err(OcrError::Truncated("PBM pixels"));
    }
    let mut out = Vec::with_capacity(width as usize * height as usize);
    for row in body.chunks_exact(row_bytes).take(height as usize) {
        for x in 0..width as usize {
            let bit = (row[x / 8] >> (7 - x % 8)) & 1;
            out.push(if bit == 1 { 0 } else { 255 });
        }
    }
    Ok(out)
}

/// `count` samples scaled to 0..=255, raw (after one whitespace byte) or
/// plain decimal.
fn samples(
    cursor: &mut Cursor<'_>,
    raw: bool,
    count: usize,
    maxval: u32,
) -> Result<Vec<u8>, OcrError> {
    let scale = |v: u32| -> Result<u8, OcrError> {
        if v > maxval {
            return Err(OcrError::Invalid("PNM sample above the maximum"));
        }
        Ok(((v * 255 + maxval / 2) / maxval) as u8)
    };
    if !raw {
        return (0..count)
            .map(|_| cursor.number().and_then(scale))
            .collect();
    }
    let start = cursor.pos + 1;
    let width = if maxval > 255 { 2 } else { 1 };
    let body = cursor
        .data
        .get(start..)
        .filter(|b| b.len() >= count * width)
        .ok_or(OcrError::Truncated("PNM pixels"))?;
    if width == 1 {
        body[..count].iter().map(|&v| scale(u32::from(v))).collect()
    } else {
        body[..count * 2]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| scale(u32::from(u16::from_be_bytes(c))))
            .collect()
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::panic
)]
mod tests {
    use super::*;

    #[test]
    fn plain_and_raw_formats() {
        let limits = Limits::default();
        let pgm = decode(b"P2\n# c\n2 1\n10\n0 10\n", &limits).expect("pgm");
        assert_eq!(pgm.pixels(), &[0, 255]);
        let raw = decode(b"P5 2 1 255 \x05\xFA", &limits).expect("raw pgm");
        assert_eq!(raw.pixels(), &[5, 250]);
        let pbm = decode(b"P1 3 1 1 0 1", &limits).expect("pbm");
        assert_eq!(pbm.pixels(), &[0, 255, 0]);
        let rawpbm = decode(b"P4 3 1 \xA0", &limits).expect("raw pbm");
        assert_eq!(rawpbm.pixels(), &[0, 255, 0]);
        let ppm = decode(b"P6 1 1 255 \xFF\x00\x00", &limits).expect("ppm");
        assert_eq!(ppm.pixels(), &[76]);
        let wide = decode(b"P5 1 1 65535 \xFF\xFF", &limits).expect("16-bit pgm");
        assert_eq!(wide.pixels(), &[255]);
    }

    #[test]
    fn damaged_files_fail_cleanly() {
        let limits = Limits::default();
        for bad in [
            &b"P5"[..],
            b"P5 2 1 255 \x05",
            b"P2 1 1 10 11",
            b"P5 0 1 255 ",
            b"P1 2 1 1",
            b"P4 9 1",
            b"P5 1 1 0 x",
            b"P2 99999999999 1",
        ] {
            assert!(decode(bad, &limits).is_err(), "{bad:?}");
        }
    }
}
