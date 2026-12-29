//! Tolerant decoder for viewers, covering all of T.88 that PDF can embed.
//!
//! A region is composed even if its data ends early or turns invalid, with
//! the rows, symbols or patterns decoded until then. Work and memory are
//! charged to one [`Budget`], so that a few bytes cannot ask for much.

mod bitmap;
mod generic;
mod halftone;
mod huffman;
mod mq;
mod refine;
mod symbols;
mod text;

use crate::Error;
use bitmap::{Bitmap, Operator};
use generic::Region;
use halftone::Patterns;
use huffman::{Bits, SymbolCodes, Table};
use mq::Decoder;
use std::{collections::BTreeMap, rc::Rc};
use symbols::{Dictionary, DictionaryTables, Glyphs, MAX_SYMBOLS};

/// Longest row or column of any bitmap but the page.
const MAX_SIDE: u32 = 1 << 24;
/// Work of one segment after its data has ended. A correct stream needs some,
/// because encoders drop trailing bytes that a decoder can restore.
const MAX_PAST_END_WORK: u64 = 1 << 26;
/// Work charged for every segment, which bounds their number.
const SEGMENT_COST: u64 = 1 << 10;
/// Bytes charged for a stored segment besides its contents.
const STORED_BYTES: usize = 4096;
/// Bytes charged for a line of a Huffman table.
const TABLE_LINE_BYTES: usize = 20;
const FILE_ID: &[u8] = b"\x97JB2\r\n\x1a\n";
/// Shortest segment header.
const HEADER_BYTES_MIN: usize = 11;
const UNKNOWN_LENGTH: u32 = u32::MAX;

/// Limits of [`decode_image`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Largest page in bytes, at one bit per pixel.
    pub max_page_bytes: usize,
    /// Bytes of the page, the regions being decoded and the segments kept
    /// for reference, together. Symbols may take 64 MiB more.
    pub max_memory_bytes: usize,
    /// Work units. One unit is about one arithmetic coded pixel, or a word
    /// of a bitmap being drawn. Blank areas and repeated rows cost far less
    /// than one unit per pixel.
    pub max_work: u64,
}

impl Default for Limits {
    /// Admits pages of up to 2³⁰ pixels and about one second of work.
    fn default() -> Self {
        Self {
            max_page_bytes: 128 * 1024 * 1024,
            max_memory_bytes: 256 * 1024 * 1024 + 64 * 1024,
            max_work: 200_000_000,
        }
    }
}

/// An image decoded by [`decode_image`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    /// Byte-aligned MSB-first rows, black zero and white one, zero padded.
    pub samples: Vec<u8>,
    /// Whether the whole stream was decoded without an error. Otherwise the
    /// samples hold everything that was decoded.
    pub complete: bool,
}

/// What is left of the limits.
struct Budget {
    work: u64,
    past_end: u64,
    memory: usize,
}

impl Budget {
    fn new(limits: Limits) -> Self {
        Self {
            work: limits.max_work,
            past_end: MAX_PAST_END_WORK,
            memory: limits.max_memory_bytes,
        }
    }

    /// Charges work. Once it runs out, every later charge fails too.
    #[inline]
    fn spend(&mut self, units: u64) -> Result<(), Error> {
        if let Some(left) = self.work.checked_sub(units) {
            self.work = left;
            Ok(())
        } else {
            self.work = 0;
            Err(Error::Limit)
        }
    }

    /// Charges work whose input lies after the end of the data.
    #[inline]
    fn spend_past_end(&mut self, units: u64) -> Result<(), Error> {
        let left = self.past_end.checked_sub(units).ok_or(Error::Malformed)?;
        self.past_end = left;
        Ok(())
    }

    /// Whether `bytes` could be allocated.
    fn check(&self, bytes: usize) -> Result<(), Error> {
        if bytes > self.memory {
            return Err(Error::Limit);
        }
        Ok(())
    }

    fn allocate(&mut self, bytes: usize) -> Result<(), Error> {
        self.check(bytes)?;
        self.memory -= bytes;
        Ok(())
    }

    fn release(&mut self, bytes: usize) {
        self.memory += bytes;
    }
}

fn byte(data: &mut &[u8]) -> Result<u8, Error> {
    data.split_off_first().copied().ok_or(Error::Malformed)
}

fn short(data: &mut &[u8]) -> Result<u16, Error> {
    Ok(u16::from_be_bytes([byte(data)?, byte(data)?]))
}

fn word(data: &mut &[u8]) -> Result<u32, Error> {
    let bytes = data.split_off(..4).ok_or(Error::Malformed)?;
    Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Position of an adaptive pixel relative to the one being decoded.
type Offset = (i8, i8);

fn offset(data: &mut &[u8]) -> Result<Offset, Error> {
    Ok((byte(data)? as i8, byte(data)? as i8))
}

/// Size of an MMR coded bitmap.
#[derive(Clone, Copy)]
struct MmrRegion {
    width: u32,
    height: u32,
}

/// Decodes an MMR bitmap up to its first error. Returns the complete rows and
/// the bytes used, including an end-of-block code.
fn decode_mmr(
    data: &[u8],
    region: MmrRegion,
    budget: &mut Budget,
) -> Result<(Bitmap, usize), Error> {
    let MmrRegion { width, height } = region;
    let bytes = bitmap::size(width, height)?;
    if bytes == 0 {
        return Ok((Bitmap::default(), 0));
    }
    budget.check(bytes)?;
    let rows = pdfc_ccitt::decode_mmr_rows(data, width, height, bytes)?;
    let mut end = rows.bits;
    budget.spend((rows.samples.len() / 16 + end / 2) as u64 + u64::from(rows.rows))?;
    if bitmap::bits_at(data, end as i64) >> 40 == 0x00_1001 {
        end += 24;
    }
    Ok((Bitmap::from_rows(width, rows.samples), end.div_ceil(8)))
}

/// A segment header.
struct Header {
    number: u32,
    kind: u8,
    references: Vec<u32>,
    length: u32,
}

impl Header {
    fn read(data: &mut &[u8]) -> Result<Self, Error> {
        let number = word(data)?;
        let flags = byte(data)?;
        let count = byte(data)?;
        let count = match count >> 5 {
            short @ 0..=4 => usize::from(short),
            7 => {
                let bytes = [count & 31, byte(data)?, byte(data)?, byte(data)?];
                let count = u32::from_be_bytes(bytes) as usize;
                data.split_off(..(count + 1).div_ceil(8))
                    .ok_or(Error::Malformed)?;
                count
            }
            _ => return Err(Error::Malformed),
        };
        let width = match number {
            0..=256 => 1,
            257..=65536 => 2,
            _ => 4,
        };
        // The numbers must be present, which bounds the list.
        let mut numbers = data.split_off(..count * width).ok_or(Error::Malformed)?;
        let mut references = Vec::new();
        references
            .try_reserve_exact(count)
            .map_err(|_| Error::Limit)?;
        for _ in 0..count {
            references.push(match width {
                1 => u32::from(byte(&mut numbers)?),
                2 => u32::from(short(&mut numbers)?),
                _ => word(&mut numbers)?,
            });
        }
        // PDF streams hold one page, whatever its number.
        if flags & 0x40 == 0 {
            byte(data)?;
        } else {
            word(data)?;
        }
        Ok(Self {
            number,
            kind: flags & 0x3f,
            references,
            length: word(data)?,
        })
    }

    /// Takes the segment data from the front of `data`.
    fn body<'a>(&self, data: &mut &'a [u8]) -> Body<'a> {
        let mut length = self.length as usize;
        let mut rows = None;
        let mut truncated = false;
        if self.length == UNKNOWN_LENGTH {
            if let Some((end, count)) = unknown_length(data) {
                length = end + 4;
                rows = Some(count);
            } else {
                truncated = true;
            }
        }
        let body = data.split_off(..length).unwrap_or_else(|| {
            truncated = true;
            std::mem::take(data)
        });
        let body = if rows.is_some() {
            &body[..length - 4]
        } else {
            body
        };
        Body {
            data: body,
            rows,
            truncated,
        }
    }
}

struct Body<'a> {
    data: &'a [u8],
    /// Height that follows data of unknown length.
    rows: Option<u32>,
    /// The stream ends before the segment does.
    truncated: bool,
}

/// Finds the end of a generic region of unknown length (§7.2.7) and the row
/// count after it.
fn unknown_length(data: &[u8]) -> Option<(usize, u32)> {
    // Region information, flags and the adaptive pixels.
    let flags = *data.get(17)?;
    let (start, marker) = match flags & 7 {
        0 => (if flags & 0x10 == 0 { 26 } else { 42 }, [0xff, 0xac]),
        flags if flags & 1 != 0 => (18, [0, 0]),
        _ => (20, [0xff, 0xac]),
    };
    let coded = data.get(start..)?;
    let end = coded.windows(2).position(|pair| pair == marker)? + start + 2;
    let mut rows = data.get(end..)?;
    Some((end, word(&mut rows).ok()?))
}

/// Region segment information field.
struct Placement {
    width: u32,
    height: u32,
    x: i64,
    y: i64,
    operator: Operator,
}

impl Placement {
    fn read(data: &mut &[u8]) -> Result<Self, Error> {
        Ok(Self {
            width: word(data)?,
            height: word(data)?,
            // A region left of or above the page can only be meant as signed.
            x: i64::from(word(data)? as i32),
            y: i64::from(word(data)? as i32),
            operator: Operator::new(byte(data)? & 7),
        })
    }
}

/// A decoded segment that others refer to.
enum Stored {
    Symbols(Dictionary),
    Patterns(Patterns),
    Table(Rc<Table>),
    Region { bitmap: Bitmap, x: i64, y: i64 },
}

struct Image {
    width: u32,
    height: u32,
    page: Option<Bitmap>,
    /// Whether any region was composed.
    drawn: bool,
    stored: BTreeMap<u32, Stored>,
    glyphs: Glyphs,
    budget: Budget,
    /// The first error.
    error: Option<Error>,
}

/// Decodes a `JBIG2Decode` image for display.
///
/// Pass the decoded `JBIG2Globals` stream or an empty slice, and the width and
/// height of the image dictionary. The output always has that size: a larger
/// page is clipped and a smaller one is filled with its default color.
///
/// All region types, both entropy coders, custom Huffman tables and stripes
/// are supported. Damage does not discard what was decoded before it or what
/// can still be found after it. [`Picture::complete`] tells the difference.
///
/// # Errors
/// Returns an error if nothing could be drawn: [`Error::Limit`] for sizes or
/// work beyond `limits`, otherwise [`Error::Malformed`].
pub fn decode_image(
    data: &[u8],
    globals: &[u8],
    width: u32,
    height: u32,
    limits: Limits,
) -> Result<Picture, Error> {
    if width == 0 || height == 0 {
        return Err(Error::Malformed);
    }
    let bytes = bitmap::size(width, height)?;
    if bytes > limits.max_page_bytes {
        return Err(Error::Limit);
    }
    let mut image = Image {
        width,
        height,
        page: None,
        drawn: false,
        stored: BTreeMap::new(),
        glyphs: Glyphs::default(),
        budget: Budget::new(limits),
        error: None,
    };
    image.stream(globals);
    image.stream(data);
    let Some(mut page) = image.page.filter(|_| image.drawn || image.error.is_none()) else {
        return Err(image.error.unwrap_or(Error::Malformed));
    };
    for sample in &mut page.data {
        *sample = !*sample;
    }
    page.clear_padding();
    debug_assert_eq!(page.data.len(), bytes);
    Ok(Picture {
        samples: page.data,
        complete: image.error.is_none(),
    })
}

impl Image {
    /// Keeps the first error and goes on.
    fn note(&mut self, result: Result<(), Error>) {
        if let Err(error) = result {
            self.error.get_or_insert(error);
        }
    }

    /// Decodes the segments of a stream until the end of the page.
    fn stream(&mut self, mut data: &[u8]) {
        let mut sequential = true;
        if let Some(rest) = data.strip_prefix(FILE_ID) {
            // PDF forbids the file header, but some writers leave it in.
            data = rest;
            let flags = byte(&mut data).unwrap_or(1);
            sequential = flags & 1 != 0;
            if flags & 2 == 0 {
                self.note(word(&mut data).map(|_| ()));
            }
        }
        if !sequential {
            self.random_access(data);
            return;
        }
        // Anything shorter than a header is padding.
        while data.len() >= HEADER_BYTES_MIN {
            let header = match self.header(&mut data) {
                Ok(header) => header,
                Err(error) => return self.note(Err(error)),
            };
            let body = header.body(&mut data);
            if self.segment(&header, &body) {
                return;
            }
        }
    }

    /// Decodes a stream that has all headers before the data.
    fn random_access(&mut self, mut data: &[u8]) {
        let mut headers = Vec::new();
        while data.len() >= HEADER_BYTES_MIN {
            match self.header(&mut data) {
                Ok(header) => {
                    let last = header.kind == 51;
                    headers.push(header);
                    if last {
                        break;
                    }
                }
                Err(error) => {
                    self.note(Err(error));
                    break;
                }
            }
        }
        for header in headers {
            let body = header.body(&mut data);
            if self.segment(&header, &body) {
                return;
            }
        }
    }

    fn header(&mut self, data: &mut &[u8]) -> Result<Header, Error> {
        self.budget.spend(SEGMENT_COST)?;
        let header = Header::read(data)?;
        self.budget.spend(header.references.len() as u64)?;
        Ok(header)
    }

    /// Decodes one segment. Returns whether the page ends with it.
    fn segment(&mut self, header: &Header, body: &Body<'_>) -> bool {
        self.budget.past_end = if body.truncated {
            self.note(Err(Error::Malformed));
            0
        } else {
            MAX_PAST_END_WORK
        };
        let result = match header.kind {
            0 => self.symbol_dictionary(header, body.data),
            16 => self.pattern_dictionary(header, body.data),
            4 | 6 | 7 | 20 | 22 | 23 | 36 | 38 | 39 | 40 | 42 | 43 => self.region(header, body),
            // A second page, or the end of the first one or of the file.
            48 | 49 | 51 if self.page.is_some() => return true,
            48 => self.page_information(body.data),
            53 => self.table(header, body.data),
            // Early ends, stripe ends, profiles and extensions change no pixel. Unknown
            // types cannot be drawn.
            _ => Ok(()),
        };
        self.note(result);
        false
    }

    fn page_information(&mut self, data: &[u8]) -> Result<(), Error> {
        // The image dictionary has the size. The page only adds the color of
        // pixels outside of all regions. Regions name their own operators.
        let flags = data.get(16).ok_or(Error::Malformed);
        let black = flags.is_ok_and(|flags| flags & 4 != 0);
        self.page = Some(Bitmap::new(
            self.width,
            self.height,
            black,
            &mut self.budget,
        )?);
        flags.map(|_| ())
    }

    fn store(&mut self, number: u32, bytes: usize, stored: Stored) -> Result<(), Error> {
        self.budget.allocate(bytes.saturating_add(STORED_BYTES))?;
        self.stored.insert(number, stored);
        Ok(())
    }

    fn table(&mut self, header: &Header, data: &[u8]) -> Result<(), Error> {
        let table = Table::segment(data)?;
        let bytes = table.len() * TABLE_LINE_BYTES;
        self.store(header.number, bytes, Stored::Table(Rc::new(table)))
    }

    fn pattern_dictionary(&mut self, header: &Header, data: &[u8]) -> Result<(), Error> {
        let (patterns, error) = Patterns::segment(data, &mut self.budget)?;
        self.store(header.number, patterns.bytes(), Stored::Patterns(patterns))?;
        error.map_or(Ok(()), Err)
    }

    /// Symbols of all referred dictionaries, in order.
    fn symbols(&mut self, header: &Header) -> Result<Vec<u32>, Error> {
        let mut symbols = Vec::new();
        for number in &header.references {
            if let Some(Stored::Symbols(dictionary)) = self.stored.get(number) {
                let exports = &dictionary.exports;
                if exports.len() > MAX_SYMBOLS - symbols.len() {
                    return Err(Error::Limit);
                }
                self.budget.spend(exports.len() as u64)?;
                symbols
                    .try_reserve(exports.len())
                    .map_err(|_| Error::Limit)?;
                symbols.extend_from_slice(exports);
            } else if !self.stored.contains_key(number) {
                // Text can still use its other dictionaries.
                self.error.get_or_insert(Error::Malformed);
            }
        }
        Ok(symbols)
    }

    fn symbol_dictionary(&mut self, header: &Header, mut data: &[u8]) -> Result<(), Error> {
        let flags = short(&mut data)?;
        let fields = symbols::Header::read(&mut data, flags)?;
        let tables = if flags & 1 != 0 {
            let mut custom = Custom::new(header, &self.stored);
            Some(DictionaryTables {
                height: custom.pick(flags >> 2 & 3, &[4, 5])?,
                width: custom.pick(flags >> 4 & 3, &[2, 3])?,
                size: custom.pick(3 * (flags >> 6 & 1), &[1])?,
                instances: custom.pick(3 * (flags >> 7 & 1), &[1])?,
                text: if flags & 2 != 0 {
                    Some(text::Tables::aggregate()?)
                } else {
                    None
                },
                runs: Rc::new(Table::standard(1)?),
            })
        } else {
            None
        };
        let inputs = self.symbols(header)?;
        let previous = if flags & 0x100 == 0 {
            None
        } else {
            let mut references = header.references.iter().rev();
            references.find_map(|number| match self.stored.get(number) {
                Some(Stored::Symbols(dictionary)) => dictionary.retained.clone(),
                _ => None,
            })
        };
        let (dictionary, error) = symbols::decode(
            &fields,
            data,
            inputs,
            previous.as_deref(),
            tables.as_ref(),
            &mut self.glyphs,
            &mut self.budget,
        )?;
        self.store(
            header.number,
            dictionary.bytes(),
            Stored::Symbols(dictionary),
        )?;
        error.map_or(Ok(()), Err)
    }

    /// Decodes a region and composes or stores it.
    fn region(&mut self, header: &Header, body: &Body<'_>) -> Result<(), Error> {
        let mut data = body.data;
        let mut place = Placement::read(&mut data)?;
        if let Some(rows) = body.rows {
            place.height = place.height.min(rows);
        }
        if place.width > MAX_SIDE {
            return Err(Error::Limit);
        }
        let immediate = !matches!(header.kind, 4 | 20 | 36 | 40);
        if immediate {
            // Nothing outside of the page is ever seen. Halftones need their
            // whole height to know which patterns are not coded.
            let below = i64::from(self.height) - place.y;
            if place.x >= i64::from(self.width)
                || place.x + i64::from(place.width) <= 0
                || below <= 0
                || place.y + i64::from(place.height) <= 0
            {
                return Ok(());
            }
            if header.kind & !1 != 22 {
                place.height = i64::from(place.height).min(below) as u32;
            }
            if self.page.is_none() {
                self.page_information(&[0; 19])?;
                self.note(Err(Error::Malformed));
            }
        }
        let bytes = bitmap::size(place.width, place.height)?;
        self.budget.allocate(bytes)?;
        let result = match header.kind {
            4 | 6 | 7 => self.text(header, data, &place),
            20 | 22 | 23 => self.halftone(header, data, &place),
            36 | 38 | 39 => self.generic(data, &place),
            _ => self.refinement(header, data, &place),
        };
        let (bitmap, result) = match result {
            Ok((bitmap, result)) => (bitmap, result),
            Err(error) => {
                self.budget.release(bytes);
                return Err(error);
            }
        };
        if immediate {
            if let Some(page) = &mut self.page {
                let words = page.combine(bitmap.view(), place.x, place.y, place.operator);
                // Text and halftones that end early start as a blank bitmap.
                self.drawn |= bitmap.height > 0
                    && (result.is_ok()
                        || header.kind >= 36
                        || bitmap.data.iter().any(|&byte| byte != 0));
                self.budget.release(bytes);
                self.budget.spend(words / 4)?;
            }
        } else {
            let Placement { x, y, .. } = place;
            self.store(header.number, 0, Stored::Region { bitmap, x, y })?;
        }
        result
    }

    fn generic(&mut self, mut data: &[u8], place: &Placement) -> Decoded {
        let flags = byte(&mut data)?;
        let (width, height) = (place.width, place.height);
        if flags & 1 != 0 {
            // The bytes of this region are charged already.
            let bytes = bitmap::size(width, height)?;
            self.budget.release(bytes);
            let result = decode_mmr(data, MmrRegion { width, height }, &mut self.budget);
            self.budget.allocate(bytes)?;
            let bitmap = result?.0;
            let complete = bitmap.height == height;
            let result = if complete {
                Ok(())
            } else {
                Err(Error::Malformed)
            };
            return Ok((bitmap, result));
        }
        let template = generic::Template::read(&mut data, flags >> 1 & 3, flags & 0x10 != 0)?;
        let region = Region {
            width,
            height,
            typical: flags & 8 != 0,
            skip: None,
        };
        let mut contexts = vec![0; template.contexts()];
        let mut rows = Vec::new();
        let result = generic::decode(
            &mut Decoder::new(data),
            &mut contexts,
            &template,
            region,
            &mut rows,
            &mut self.budget,
        );
        Ok((Bitmap::from_rows(width, rows), result))
    }

    fn refinement(&mut self, header: &Header, mut data: &[u8], place: &Placement) -> Decoded {
        let flags = byte(&mut data)?;
        let template = refine::Template::read(&mut data, flags & 1 != 0)?;
        let referred =
            (header.references.iter()).find_map(|number| match self.stored.get(number) {
                Some(Stored::Region { bitmap, x, y }) => Some((bitmap, *x, *y)),
                _ => None,
            });
        // Without a region to refine, the page is refined in place.
        let page = self.page.as_ref().map(|page| (page, 0, 0));
        let (reference, x, y) = referred.or(page).ok_or(Error::Malformed)?;
        let region = refine::Refinement {
            width: place.width,
            height: place.height,
            reference: reference.view(),
            dx: x - place.x,
            dy: y - place.y,
            typical: flags & 2 != 0,
        };
        let mut contexts = vec![0; refine::CONTEXTS];
        let mut rows = Vec::new();
        let result = refine::decode(
            &mut Decoder::new(data),
            &mut contexts,
            template,
            region,
            &mut rows,
            &mut self.budget,
        );
        Ok((Bitmap::from_rows(place.width, rows), result))
    }

    fn halftone(&mut self, header: &Header, data: &[u8], place: &Placement) -> Decoded {
        let mut references = header.references.iter();
        let patterns = references
            .find_map(|number| match self.stored.get(number) {
                Some(Stored::Patterns(patterns)) => Some(patterns),
                _ => None,
            })
            .ok_or(Error::Malformed)?;
        let mut out = Bitmap::blank(place.width, place.height, &mut self.budget)?;
        let result = halftone::decode(data, patterns, &mut out, &mut self.budget);
        Ok((out, result))
    }

    fn text(&mut self, header: &Header, mut data: &[u8], place: &Placement) -> Decoded {
        let flags = short(&mut data)?;
        let huffman = if flags & 1 != 0 {
            Some(short(&mut data)?)
        } else {
            None
        };
        let template = if flags & 2 != 0 {
            Some(refine::Template::read(&mut data, flags & 0x8000 != 0)?)
        } else {
            None
        };
        let layout = text::Layout::segment(flags, word(&mut data)?, template);
        let symbols = self.symbols(header)?;
        let mut out = Bitmap::blank(place.width, place.height, &mut self.budget)?;
        if flags & 0x200 != 0 {
            out.data.fill(0xff);
            out.clear_padding();
        }
        let mut contexts = vec![0; template.map_or(0, |_| refine::CONTEXTS)];
        let mut run = |mut coder: text::Coder<'_, '_>| {
            text::decode(
                &mut coder,
                &mut contexts,
                &layout,
                &symbols,
                &self.glyphs,
                &mut out,
                &mut self.budget,
            )
        };
        let result = if let Some(flags) = huffman {
            let tables = text::Tables::segment(flags, &mut Custom::new(header, &self.stored))?;
            let mut bits = Bits::new(data);
            let codes = SymbolCodes::segment(&mut bits, symbols.len())?;
            run(text::Coder::Huffman(&mut bits, &tables, &codes))
        } else {
            let mut ids = text::Contexts::new(symbols.len());
            run(text::Coder::Arithmetic(&mut Decoder::new(data), &mut ids))
        };
        Ok((out, result))
    }
}

/// A region and the error that ended it early, or an error before any of it.
type Decoded = Result<(Bitmap, Result<(), Error>), Error>;

/// The table segments that a segment refers to, taken in order.
struct Custom<'a> {
    references: std::slice::Iter<'a, u32>,
    stored: &'a BTreeMap<u32, Stored>,
}

impl<'a> Custom<'a> {
    fn new(header: &'a Header, stored: &'a BTreeMap<u32, Stored>) -> Self {
        Self {
            references: header.references.iter(),
            stored,
        }
    }

    /// The table that a selector names: one of the standard ones, or the next
    /// custom one for 3.
    fn pick(&mut self, selector: u16, standard: &[usize]) -> Result<Rc<Table>, Error> {
        if let Some(&number) = standard.get(usize::from(selector)) {
            return Table::standard(number).map(Rc::new);
        }
        if selector != 3 {
            return Err(Error::Malformed);
        }
        self.references
            .find_map(|number| match self.stored.get(number) {
                Some(Stored::Table(table)) => Some(Rc::clone(table)),
                _ => None,
            })
            .ok_or(Error::Malformed)
    }
}
