//! PNG decoding to grayscale (ISO/IEC 15948, W3C PNG second edition):
//! every bit depth and colour type, palette transparency, Adam7
//! interlacing; zlib data is inflated by `pdfc-flate`.

use crate::image::{check_dimensions, luma_601, over_white};
use crate::{GrayImage, Limits, OcrError};

pub(super) const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
/// Most chunks read before giving up.
const CHUNKS_MAX: usize = 1 << 20;

/// Adam7 passes: (x start, y start, x step, y step).
const ADAM7: [(u32, u32, u32, u32); 7] = [
    (0, 0, 8, 8),
    (4, 0, 8, 8),
    (0, 4, 4, 8),
    (2, 0, 4, 4),
    (0, 2, 2, 4),
    (1, 0, 2, 2),
    (0, 1, 1, 2),
];

#[derive(Clone, Copy, Debug)]
struct Header {
    width: u32,
    height: u32,
    depth: u8,
    colour: u8,
    interlaced: bool,
}

impl Header {
    fn channels(&self) -> usize {
        match self.colour {
            2 => 3,
            4 => 2,
            6 => 4,
            _ => 1,
        }
    }

    fn bits_per_pixel(&self) -> usize {
        self.channels() * usize::from(self.depth)
    }

    /// Bytes per row of `width` pixels, without the filter byte.
    fn row_bytes(&self, width: u32) -> usize {
        (width as usize * self.bits_per_pixel()).div_ceil(8)
    }
}

pub(super) fn decode(data: &[u8], limits: &Limits) -> Result<GrayImage, OcrError> {
    let mut header: Option<Header> = None;
    let mut palette: Vec<[u8; 4]> = Vec::new();
    let mut idat: Vec<u8> = Vec::new();
    let mut pos = SIGNATURE.len();
    for _ in 0..CHUNKS_MAX {
        let (kind, body, next) = chunk(data, pos)?;
        pos = next;
        match &kind {
            b"IHDR" => header = Some(parse_header(body, limits)?),
            b"PLTE" => palette = parse_palette(body)?,
            b"tRNS" => apply_palette_alpha(&mut palette, body),
            b"IDAT" => idat.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
        if header.is_none() {
            return Err(OcrError::Invalid("PNG does not start with IHDR"));
        }
    }
    let header = header.ok_or(OcrError::Truncated("PNG header"))?;
    if header.colour == 3 && palette.is_empty() {
        return Err(OcrError::Invalid("PNG palette missing"));
    }
    let raw_bytes = raw_size(&header);
    let options = pdfc_flate::InflateOptions {
        max_output: raw_bytes,
        ..pdfc_flate::InflateOptions::default()
    };
    let raw = pdfc_flate::zlib_decompress_with(&idat, &options)?;
    if raw.len() < raw_bytes {
        return Err(OcrError::Truncated("PNG image data"));
    }
    let gray = if header.interlaced {
        deinterlace(&header, &raw, &palette)?
    } else {
        let rows = unfilter(&header, header.width, header.height, &raw)?;
        to_gray(&header, header.width, &rows, &palette)
    };
    GrayImage::from_luma(header.width, header.height, gray, limits)
}

/// Reads the chunk at `pos`: type, body, and the position after its CRC.
fn chunk(data: &[u8], pos: usize) -> Result<([u8; 4], &[u8], usize), OcrError> {
    let head = data
        .get(pos..pos + 8)
        .ok_or(OcrError::Truncated("PNG chunk"))?;
    let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
    let kind = [head[4], head[5], head[6], head[7]];
    let body_end = pos
        .checked_add(8 + len)
        .ok_or(OcrError::Truncated("PNG chunk"))?;
    let body = data
        .get(pos + 8..body_end)
        .ok_or(OcrError::Truncated("PNG chunk"))?;
    let crc_bytes = data
        .get(body_end..body_end + 4)
        .ok_or(OcrError::Truncated("PNG chunk"))?;
    let stored = u32::from_be_bytes([crc_bytes[0], crc_bytes[1], crc_bytes[2], crc_bytes[3]]);
    let mut crc = pdfc_flate::Crc32::new();
    crc.update(&kind);
    crc.update(body);
    if crc.finalize() != stored {
        return Err(OcrError::Invalid("PNG chunk checksum"));
    }
    Ok((kind, body, body_end + 4))
}

fn parse_header(body: &[u8], limits: &Limits) -> Result<Header, OcrError> {
    if body.len() != 13 {
        return Err(OcrError::Invalid("PNG IHDR length"));
    }
    let width = u32::from_be_bytes([body[0], body[1], body[2], body[3]]);
    let height = u32::from_be_bytes([body[4], body[5], body[6], body[7]]);
    check_dimensions(width, height, limits)?;
    let (depth, colour) = (body[8], body[9]);
    let valid = match colour {
        0 => matches!(depth, 1 | 2 | 4 | 8 | 16),
        3 => matches!(depth, 1 | 2 | 4 | 8),
        2 | 4 | 6 => matches!(depth, 8 | 16),
        _ => false,
    };
    if !valid || body[10] != 0 || body[11] != 0 || body[12] > 1 {
        return Err(OcrError::Invalid("PNG IHDR fields"));
    }
    Ok(Header {
        width,
        height,
        depth,
        colour,
        interlaced: body[12] == 1,
    })
}

fn parse_palette(body: &[u8]) -> Result<Vec<[u8; 4]>, OcrError> {
    if body.is_empty() || !body.len().is_multiple_of(3) || body.len() > 3 * 256 {
        return Err(OcrError::Invalid("PNG palette length"));
    }
    Ok(body
        .as_chunks::<3>()
        .0
        .iter()
        .map(|c| [c[0], c[1], c[2], 255])
        .collect())
}

fn apply_palette_alpha(palette: &mut [[u8; 4]], body: &[u8]) {
    for (entry, &alpha) in palette.iter_mut().zip(body) {
        entry[3] = alpha;
    }
}

/// Size of the filtered image data, including filter bytes.
fn raw_size(header: &Header) -> usize {
    let passes: Vec<(u32, u32)> = if header.interlaced {
        ADAM7.iter().map(|&p| pass_size(header, p)).collect()
    } else {
        vec![(header.width, header.height)]
    };
    passes
        .iter()
        .filter(|(w, h)| *w > 0 && *h > 0)
        .map(|&(w, h)| (header.row_bytes(w) + 1) * h as usize)
        .sum()
}

fn pass_size(header: &Header, (x0, y0, dx, dy): (u32, u32, u32, u32)) -> (u32, u32) {
    (
        header.width.saturating_sub(x0).div_ceil(dx),
        header.height.saturating_sub(y0).div_ceil(dy),
    )
}

/// Reverses the per-row filters; returns the rows without filter bytes.
fn unfilter(header: &Header, width: u32, height: u32, raw: &[u8]) -> Result<Vec<u8>, OcrError> {
    let row_bytes = header.row_bytes(width);
    let bpp = header.bits_per_pixel().div_ceil(8);
    let mut out = vec![0u8; row_bytes * height as usize];
    for y in 0..height as usize {
        let line = &raw[y * (row_bytes + 1)..(y + 1) * (row_bytes + 1)];
        let (filter, src) = (line[0], &line[1..]);
        let (done, rest) = out.split_at_mut(y * row_bytes);
        let prior = if y == 0 {
            None
        } else {
            Some(&done[(y - 1) * row_bytes..])
        };
        let current = &mut rest[..row_bytes];
        for i in 0..row_bytes {
            let a = if i >= bpp { current[i - bpp] } else { 0 };
            let b = prior.map_or(0, |p| p[i]);
            let c = if i >= bpp {
                prior.map_or(0, |p| p[i - bpp])
            } else {
                0
            };
            let predicted = match filter {
                0 => 0,
                1 => a,
                2 => b,
                3 => u16::midpoint(u16::from(a), u16::from(b)) as u8,
                4 => paeth(a, b, c),
                _ => return Err(OcrError::Invalid("PNG filter type")),
            };
            current[i] = src[i].wrapping_add(predicted);
        }
    }
    Ok(out)
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = i16::from(a) + i16::from(b) - i16::from(c);
    let (pa, pb, pc) = (
        (p - i16::from(a)).abs(),
        (p - i16::from(b)).abs(),
        (p - i16::from(c)).abs(),
    );
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// Converts unfiltered rows of `width` pixels to gray.
fn to_gray(header: &Header, width: u32, rows: &[u8], palette: &[[u8; 4]]) -> Vec<u8> {
    let row_bytes = header.row_bytes(width);
    let mut out = Vec::with_capacity(rows.len());
    if row_bytes == 0 {
        return out;
    }
    for row in rows.chunks_exact(row_bytes) {
        for x in 0..width as usize {
            out.push(pixel_gray(header, row, x, palette));
        }
    }
    out
}

/// Sample `index` of a row, scaled to 8 bits.
fn sample(header: &Header, row: &[u8], index: usize) -> u8 {
    match header.depth {
        16 => row[2 * index],
        8 => row[index],
        depth => {
            let bits = index * usize::from(depth);
            let value = (row[bits / 8] >> (8 - usize::from(depth) - bits % 8)) & ((1 << depth) - 1);
            (u32::from(value) * 255 / ((1u32 << depth) - 1)) as u8
        }
    }
}

fn pixel_gray(header: &Header, row: &[u8], x: usize, palette: &[[u8; 4]]) -> u8 {
    match header.colour {
        0 => sample(header, row, x),
        3 => {
            let depth = usize::from(header.depth);
            let bits = x * depth;
            let index = (row[bits / 8] >> (8 - depth - bits % 8)) & (((1u16 << depth) - 1) as u8);
            let entry = palette
                .get(index as usize)
                .copied()
                .unwrap_or([0, 0, 0, 255]);
            over_white(luma_601(entry[0], entry[1], entry[2]), entry[3])
        }
        2 => luma_601(
            sample(header, row, 3 * x),
            sample(header, row, 3 * x + 1),
            sample(header, row, 3 * x + 2),
        ),
        4 => over_white(sample(header, row, 2 * x), sample(header, row, 2 * x + 1)),
        _ => over_white(
            luma_601(
                sample(header, row, 4 * x),
                sample(header, row, 4 * x + 1),
                sample(header, row, 4 * x + 2),
            ),
            sample(header, row, 4 * x + 3),
        ),
    }
}

fn deinterlace(header: &Header, raw: &[u8], palette: &[[u8; 4]]) -> Result<Vec<u8>, OcrError> {
    let mut out = vec![255u8; header.width as usize * header.height as usize];
    let mut offset = 0usize;
    for pass in ADAM7 {
        let (w, h) = pass_size(header, pass);
        if w == 0 || h == 0 {
            continue;
        }
        let size = (header.row_bytes(w) + 1) * h as usize;
        let rows = unfilter(header, w, h, &raw[offset..offset + size])?;
        offset += size;
        let gray = to_gray(header, w, &rows, palette);
        let (x0, y0, dx, dy) = pass;
        for py in 0..h {
            for px in 0..w {
                let (x, y) = (x0 + px * dx, y0 + py * dy);
                out[(y * header.width + x) as usize] = gray[(py * w + px) as usize];
            }
        }
    }
    Ok(out)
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

    fn chunk_bytes(kind: [u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = (body.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(&kind);
        out.extend_from_slice(body);
        let mut crc = pdfc_flate::Crc32::new();
        crc.update(&kind);
        crc.update(body);
        out.extend_from_slice(&crc.finalize().to_be_bytes());
        out
    }

    fn png(
        width: u32,
        height: u32,
        depth: u8,
        colour: u8,
        interlace: u8,
        raw: &[u8],
        extra: &[Vec<u8>],
    ) -> Vec<u8> {
        let mut ihdr = width.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[depth, colour, 0, 0, interlace]);
        let mut out = SIGNATURE.to_vec();
        out.extend(chunk_bytes(*b"IHDR", &ihdr));
        for e in extra {
            out.extend_from_slice(e);
        }
        out.extend(chunk_bytes(*b"IDAT", &pdfc_flate::zlib_compress(raw, 6)));
        out.extend(chunk_bytes(*b"IEND", &[]));
        out
    }

    #[test]
    fn gray_rgb_palette_and_filters() {
        let limits = Limits::default();
        // 2x2 gray, rows filtered with Sub and Up.
        let raw = [1, 10, 5, 2, 1, 1];
        let img = decode(&png(2, 2, 8, 0, 0, &raw, &[]), &limits).expect("gray");
        assert_eq!(img.pixels(), &[10, 15, 11, 16]);
        let rgb = decode(&png(1, 1, 8, 2, 0, &[0, 255, 0, 0], &[]), &limits).expect("rgb");
        assert_eq!(rgb.pixels(), &[76]);
        let plte = chunk_bytes(*b"PLTE", &[0, 0, 0, 255, 255, 255]);
        let trns = chunk_bytes(*b"tRNS", &[0]);
        let pal = decode(
            &png(4, 1, 1, 3, 0, &[0, 0b0101_0000], &[plte, trns]),
            &limits,
        )
        .expect("palette");
        assert_eq!(pal.pixels(), &[255, 255, 255, 255]);
        let bits = decode(&png(4, 1, 2, 0, 0, &[4, 0b0001_1011, 0], &[]), &limits);
        assert!(
            bits.is_err(),
            "filter type 4 with paeth is valid, but the row is short"
        );
        let two_bit = decode(&png(4, 1, 2, 0, 0, &[0, 0b0001_1011], &[]), &limits).expect("2-bit");
        assert_eq!(two_bit.pixels(), &[0, 85, 170, 255]);
    }

    #[test]
    fn interlaced_matches_plain() {
        let limits = Limits::default();
        let (w, h) = (5u32, 3u32);
        let pixels: Vec<u8> = (0..w * h).map(|i| (i * 17) as u8).collect();
        let mut plain = Vec::new();
        for row in pixels.chunks(w as usize) {
            plain.push(0);
            plain.extend_from_slice(row);
        }
        let mut interlaced = Vec::new();
        for (x0, y0, dx, dy) in ADAM7 {
            let mut y = y0;
            while y < h {
                if x0 < w {
                    interlaced.push(0);
                    let mut x = x0;
                    while x < w {
                        interlaced.push(pixels[(y * w + x) as usize]);
                        x += dx;
                    }
                }
                y += dy;
            }
        }
        let a = decode(&png(w, h, 8, 0, 0, &plain, &[]), &limits).expect("plain");
        let b = decode(&png(w, h, 8, 0, 1, &interlaced, &[]), &limits).expect("interlaced");
        assert_eq!(a.pixels(), pixels.as_slice());
        assert_eq!(b.pixels(), pixels.as_slice());
    }

    #[test]
    fn damaged_files_fail_cleanly() {
        let limits = Limits::default();
        let good = png(2, 2, 8, 0, 0, &[0, 1, 2, 0, 3, 4], &[]);
        for cut in 0..good.len() {
            assert!(decode(&good[..cut], &limits).is_err());
        }
        let mut bad_crc = good.clone();
        bad_crc[20] ^= 1;
        assert!(decode(&bad_crc, &limits).is_err());
        assert!(decode(&png(1, 1, 3, 0, 0, &[0, 0], &[]), &limits).is_err());
        assert!(decode(&png(1, 1, 8, 3, 0, &[0, 0], &[]), &limits).is_err());
        let small = Limits {
            image_pixels_max: 3,
            ..Limits::default()
        };
        assert!(decode(&good, &small).is_err());
    }
}
