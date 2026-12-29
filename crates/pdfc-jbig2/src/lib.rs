//! Bounded decoders for PDF-embedded JBIG2 pages (ITU-T T.88).
//!
//! [`decode_image`] is the entry point for viewers. It covers all region
//! types, arithmetic, Huffman and MMR coding, custom tables, refinement,
//! halftones and stripes, admits pages of up to 2³⁰ pixels by default, and
//! keeps what it decoded before any damage. [`Limits`] bound its memory and
//! work. The color extension of T.88 is not supported.
//!
//! [decode] is strict. It covers a subset of the format and rejects the whole
//! page on any error, for tools that must not alter an image. It accepts a finite page, optional global symbol dictionaries,
//! immediate generic and text regions, and an optional end-of-page segment.
//! Generic bitmaps use MMR or arithmetic templates 0–3 with adaptive pixels
//! and optional typical prediction. Text supports arithmetic strips, both
//! refinement templates and aggregate symbols. Huffman dictionaries support
//! tables B.1–B.5 and raw or MMR collective bitmaps. Huffman text supports
//! default tables B.6, B.8 and B.11 without refinement.
//!
//! For [decode], regions must fit the page. Symbols are clipped to their text region.
//! Page composition supports OR and explicitly permitted REPLACE. Standalone
//! files, stripes, unknown segment lengths, custom Huffman tables, pattern
//! dictionaries, halftones and standalone refinement regions are unsupported.

mod arithmetic;
mod generic;
mod refinement;
mod symbols;
mod viewer;
use std::fmt;
use symbols::Store;
pub use viewer::{Limits, Picture, decode_image};

fn buffer(len: usize) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    out.try_reserve_exact(len).map_err(|_| Error::Limit)?;
    out.resize(len, 0);
    Ok(out)
}

const MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;
const MAX_WORK_BYTES: usize = 128 * 1024 * 1024;
const MAX_REGION_PIXELS: usize = 128 * 1024 * 1024;
const MAX_SEGMENTS: usize = 4096;
const MAX_SIDE: u32 = 16_384;
const MAX_PIXELS: usize = 16_777_216;

/// Failure to decode a JBIG2 page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Invalid framing, inconsistent dimensions or corrupt coded data.
    Malformed,
    /// The stream requires a feature outside the supported subset.
    Unsupported,
    /// A size, allocation or cumulative work limit was exceeded.
    Limit,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Malformed => "malformed JBIG2 page",
            Self::Unsupported => "unsupported JBIG2 feature",
            Self::Limit => "JBIG2 resource limit exceeded",
        })
    }
}

impl std::error::Error for Error {}

impl From<pdfc_ccitt::Error> for Error {
    fn from(error: pdfc_ccitt::Error) -> Self {
        match error {
            pdfc_ccitt::Error::Malformed => Self::Malformed,
            pdfc_ccitt::Error::Unsupported => Self::Unsupported,
            pdfc_ccitt::Error::Limit => Self::Limit,
        }
    }
}

/// A bilevel image in PDF sample order, before applying the Decode array.
#[derive(Debug, PartialEq, Eq)]
pub struct Image {
    /// Byte-aligned MSB-first rows, black zero and white one, zero padded.
    pub samples: Vec<u8>,
    /// Cumulative work charged for packed images, coding contexts, symbol
    /// and reference storage, and symbol placements, including discarded work.
    pub work_bytes: usize,
}

struct Segment<'a> {
    number: u32,
    kind: u8,
    page: u32,
    body: &'a [u8],
    refs: Vec<u32>,
}

fn byte(data: &mut &[u8]) -> Result<u8, Error> {
    data.split_off_first().copied().ok_or(Error::Malformed)
}

fn word(data: &mut &[u8]) -> Result<u32, Error> {
    let bytes = data.split_off(..4).ok_or(Error::Malformed)?;
    Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn segment<'a>(data: &mut &'a [u8]) -> Result<Segment<'a>, Error> {
    let number = word(data)?;
    let flags = byte(data)?;
    let references = byte(data)?;
    let count = match references >> 5 {
        0 if references <= 1 => 0,
        0 | 5 | 6 => return Err(Error::Malformed),
        _ if !matches!(flags & 63, 0 | 6 | 7) => return Err(Error::Unsupported),
        7 => {
            let count = u32::from_be_bytes([references & 31, byte(data)?, byte(data)?, byte(data)?])
                as usize;
            if count > MAX_SEGMENTS {
                return Err(Error::Limit);
            }
            data.split_off(..(count + 1).div_ceil(8))
                .ok_or(Error::Malformed)?;
            count
        }
        n if references & 31 >= 1 << (n + 1) => return Err(Error::Malformed),
        n => n as usize,
    };
    // Retention bits govern when a decoder may release a segment. Keep
    // all dictionaries for the page and charge them even after their last use.
    let ref_width = match number {
        0..=256 => 1usize,
        257..=65536 => 2,
        _ => 4,
    };
    if data.len() < count.saturating_mul(ref_width) {
        return Err(Error::Malformed);
    }
    let mut refs = Vec::new();
    refs.try_reserve_exact(count).map_err(|_| Error::Limit)?;
    for _ in 0..count {
        let id = match ref_width {
            1 => u32::from(byte(data)?),
            2 => u32::from(short(data)?),
            _ => word(data)?,
        };
        if id >= number {
            return Err(Error::Malformed);
        }
        refs.push(id);
    }
    let page = if flags & 0x40 == 0 {
        u32::from(byte(data)?)
    } else {
        word(data)?
    };
    if page == 0 && flags & 63 != 0 {
        return Err(Error::Malformed);
    }
    let length = word(data)?;
    if length == u32::MAX {
        return Err(Error::Unsupported);
    }
    let body = data.split_off(..length as usize).ok_or(Error::Malformed)?;
    Ok(Segment {
        number,
        refs,
        kind: flags & 0x3f,
        page,
        body,
    })
}

#[derive(Clone, Copy)]
struct Size {
    width: u32,
    height: u32,
}

impl Size {
    fn read(data: &mut &[u8]) -> Result<Self, Error> {
        let width = word(data)?;
        let height = word(data)?;
        if width == 0 || height == 0 {
            return Err(Error::Malformed);
        }
        if width > MAX_SIDE || height > MAX_SIDE || (width * height) as usize > MAX_PIXELS {
            return Err(Error::Limit);
        }
        Ok(Self { width, height })
    }

    fn stride(self) -> usize {
        self.width.div_ceil(8) as usize
    }

    fn bytes(self) -> usize {
        self.stride() * self.height as usize
    }
}

fn short(data: &mut &[u8]) -> Result<u16, Error> {
    Ok(u16::from_be_bytes([byte(data)?, byte(data)?]))
}

struct Work {
    bytes: usize,
    limit: usize,
    pixels: usize,
}
impl Work {
    fn charge(&mut self, n: usize) -> Result<(), Error> {
        self.bytes = self
            .bytes
            .checked_add(n)
            .filter(|&v| v <= self.limit)
            .ok_or(Error::Limit)?;
        Ok(())
    }
    fn bitmap(&mut self, size: Size) -> Result<(), Error> {
        self.pixels = self
            .pixels
            .checked_sub((size.width * size.height) as usize)
            .ok_or(Error::Limit)?;
        self.charge(size.bytes())
    }
}

struct Page {
    size: Size,
    override_allowed: bool,
    image: Image,
}

impl Page {
    fn new(mut data: &[u8], width: u32, height: u32, budget: usize) -> Result<Self, Error> {
        if data.len() != 19 {
            return Err(Error::Malformed);
        }
        if data[4..8] == [0xff; 4] || data[17] & 0x80 != 0 {
            return Err(Error::Unsupported);
        }
        let flags = data[16];
        let size = Size::read(&mut data)?;
        if (size.width, size.height) != (width, height) || flags & 0x80 != 0 {
            return Err(Error::Malformed);
        }
        if flags & 0x18 != 0 {
            return Err(Error::Unsupported);
        }
        let work_bytes = size.bytes();
        if work_bytes > budget {
            return Err(Error::Limit);
        }
        let mut samples = Vec::new();
        samples
            .try_reserve_exact(work_bytes)
            .map_err(|_| Error::Limit)?;
        samples.resize(work_bytes, if flags & 4 == 0 { 0 } else { 0xff });
        Ok(Self {
            size,
            override_allowed: flags & 0x40 != 0,
            image: Image {
                samples,
                work_bytes,
            },
        })
    }

    fn region(&mut self, seg: &Segment<'_>, store: &Store, work: &mut Work) -> Result<(), Error> {
        let mut data = seg.body;
        let size = Size::read(&mut data)?;
        let x = word(&mut data)?;
        let y = word(&mut data)?;
        if x.checked_add(size.width)
            .is_none_or(|end| end > self.size.width)
            || y.checked_add(size.height)
                .is_none_or(|end| end > self.size.height)
        {
            return Err(Error::Malformed);
        }
        let replace = match byte(&mut data)? {
            0 => false,
            4 if self.override_allowed => true,
            1..=3 | 8..=12 => return Err(Error::Unsupported),
            _ => return Err(Error::Malformed),
        };
        let bytes = size.bytes();
        work.bitmap(size)?;
        let bitmap = if matches!(seg.kind, 6 | 7) {
            store.text(seg, data, size, work)?
        } else {
            match byte(&mut data)? {
                1 => {
                    let (bitmap, bits) =
                        pdfc_ccitt::decode_mmr(data, size.width, size.height, bytes)?;
                    check_tail(data, bits)?;
                    bitmap
                }
                flags if flags & 1 == 0 => generic::decode(data, size, flags, work)?,
                _ => return Err(Error::Malformed),
            }
        };
        debug_assert_eq!(bitmap.len(), bytes);
        let stride = self.size.stride();
        for (row, source) in bitmap.chunks_exact(size.stride()).enumerate() {
            let start = (row + y as usize) * stride;
            let target = &mut self.image.samples[start + x as usize / 8..start + stride];
            compose(
                target,
                source,
                (x % 8) as usize,
                size.width as usize,
                replace,
            );
        }
        Ok(())
    }

    fn finish(mut self) -> Image {
        let padding = (8 - self.size.width % 8) % 8;
        let stride = self.size.stride();
        for row in self.image.samples.chunks_exact_mut(stride) {
            for sample in &mut *row {
                *sample = !*sample;
            }
            row[stride - 1] &= 0xff << padding;
        }
        self.image
    }
}

// Both rows are MSB first. The MMR decoder guarantees zero source padding,
// so only REPLACE needs to mask the pixels outside the region.
fn compose(target: &mut [u8], source: &[u8], shift: usize, width: usize, replace: bool) {
    debug_assert!(shift < 8 && width > 0);
    debug_assert_eq!(source.len(), width.div_ceil(8));
    debug_assert_eq!(source[(width - 1) / 8] & (0x7f >> ((width - 1) % 8)), 0);
    let end = shift + width;
    let target = &mut target[..end.div_ceil(8)];
    if replace && shift == 0 && width.is_multiple_of(8) {
        target.copy_from_slice(source);
        return;
    }
    if replace {
        let last = target.len() - 1;
        let left = target[0] & !(0xff >> shift);
        let right = target[last] & (0x7f >> ((end - 1) % 8));
        target.fill(0);
        target[0] = left;
        target[last] |= right;
    }
    if shift == 0 {
        for (dst, &src) in target.iter_mut().zip(source) {
            *dst |= src;
        }
    } else {
        for (dst, &src) in target.iter_mut().zip(source) {
            *dst |= src >> shift;
        }
        for (dst, &src) in target[1..].iter_mut().zip(source) {
            *dst |= src << (8 - shift);
        }
    }
}

// T.88 §6.2.6 permits omitting EOFB when the byte count is known.
fn check_tail(data: &[u8], bits: usize) -> Result<(), Error> {
    let end = data.len() * 8;
    let remaining = end.checked_sub(bits).ok_or(Error::Malformed)?;
    if remaining > 31 {
        return Err(Error::Malformed);
    }
    let mut tail = 0_u32;
    for i in bits..end {
        tail = (tail << 1) | u32::from((data[i / 8] >> (7 - i % 8)) & 1);
    }
    match remaining {
        0..=7 if tail == 0 => Ok(()),
        24..=31 if tail == 0x1001 << (remaining - 24) => Ok(()),
        _ => Err(Error::Malformed),
    }
}

/// Decode one embedded stream matching the expected PDF width and height.
///
/// Pass decoded `JBIG2Globals` bytes or an empty slice for absent globals.
/// Dictionaries are retained for this call only. Segment numbers increase
/// across both streams and references must identify earlier dictionaries.
/// The combined input is limited to 32 MiB and 4096 segments. Each side is
/// limited to 16,384 and each bitmap to 2²⁴ pixels. The cumulative limits are
/// 2²⁷ region and symbol pixels, 65,536 new symbols and the smaller of
/// `max_bytes` and 128 MiB in [`Image::work_bytes`]. Text regions allow at most
/// 2²⁰ instances each. Allow room for contexts in addition to the output.
///
/// # Errors
/// Returns [Error] for malformed data, unsupported coding, or exhaustion
/// of a resource limit. No partially decoded page is returned.
pub fn decode(
    data: &[u8],
    globals: &[u8],
    width: u32,
    height: u32,
    max_bytes: usize,
) -> Result<Image, Error> {
    if data.len().saturating_add(globals.len()) > MAX_INPUT_BYTES {
        return Err(Error::Limit);
    }
    if (!globals.is_empty() && globals.len() < 11) || data.starts_with(b"\x97JB2\r\n\x1a\n") {
        return Err(Error::Unsupported);
    }
    let mut work = Work {
        bytes: 0,
        limit: max_bytes.min(MAX_WORK_BYTES),
        pixels: MAX_REGION_PIXELS,
    };
    let mut store = Store::default();
    let mut page = None;
    let mut association = 0;
    let mut count = 0;
    let mut previous = None;
    for (global, mut stream) in [(true, globals), (false, data)] {
        while !stream.is_empty() {
            if count == MAX_SEGMENTS {
                return Err(Error::Limit);
            }
            count += 1;
            let seg = segment(&mut stream)?;
            if previous.is_some_and(|n| seg.number <= n) || (global && seg.page != 0) {
                return Err(Error::Malformed);
            }
            previous = Some(seg.number);
            if seg.page != 0 {
                if association != 0 && association != seg.page {
                    return Err(Error::Malformed);
                }
                association = seg.page;
            }
            match seg.kind {
                0 => store.dictionary(&seg, &mut work)?,
                48 if page.is_none() => {
                    let p = Page::new(seg.body, width, height, work.limit - work.bytes)?;
                    work.charge(p.size.bytes())?;
                    page = Some(p);
                }
                6 | 7 | 38 | 39 => page
                    .as_mut()
                    .ok_or(Error::Malformed)?
                    .region(&seg, &store, &mut work)?,
                49 if page.is_some() && seg.body.is_empty() && stream.is_empty() => break,
                48 | 49 => return Err(Error::Malformed),
                _ => return Err(Error::Unsupported),
            }
        }
    }
    let mut image = page.ok_or(Error::Malformed)?.finish();
    image.work_bytes = work.bytes;
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::compose;

    fn pixel_oracle(target: &mut [u8], source: &[u8], shift: usize, width: usize, replace: bool) {
        for x in 0..width {
            let dst = &mut target[(shift + x) / 8];
            let mask = 0x80 >> ((shift + x) % 8);
            if source[x / 8] & (0x80 >> (x % 8)) != 0 {
                *dst |= mask;
            } else if replace {
                *dst &= !mask;
            }
        }
    }

    #[test]
    fn composition_matches_pixels_including_neighbors() {
        let mut seed = 0x2ac5_8361_u32;
        for width in 1_usize..=257 {
            let mut source = vec![0; width.div_ceil(8)];
            for byte in &mut source {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *byte = (seed >> 24) as u8;
            }
            source[(width - 1) / 8] &= 0xff << ((8 - width % 8) % 8);
            for shift in 0..8 {
                for replace in [false, true] {
                    for background in [0, 0xff, 0x69] {
                        let mut actual = [background; 35];
                        let mut expected = actual;
                        pixel_oracle(&mut expected, &source, shift, width, replace);
                        compose(&mut actual, &source, shift, width, replace);
                        assert_eq!(actual, expected, "{width} {shift} {replace} {background}");
                    }
                }
            }
        }
    }
}
