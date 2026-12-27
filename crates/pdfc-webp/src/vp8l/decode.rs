//! VP8L decoding: header, transforms, prefix code groups and the
//! LZ77 / colour-cache pixel loop (sections 3 to 6).

use super::bit_reader::BitReader;
use super::huffman::{HuffmanTable, read_code_lengths};
use super::transform::{Pipeline, Sink, Transform, add_pixels};
use super::{
    CODE_LENGTH_MAX, COLOR_CACHE_BITS_MAX, DISTANCE_MAP, NUM_DISTANCE_CODES, NUM_LENGTH_CODES,
    NUM_LITERAL_CODES, SIGNATURE, cache_index, subsample_size,
};
use crate::error::DecodeError;
use crate::pipeline;

/// Rows handed to the transform pipeline at a time.
const BATCH_ROWS: usize = 16;
const _: () = assert!(3 * CODE_LENGTH_MAX <= 56);
const _: () = assert!((NUM_LENGTH_CODES - 3) / 2 <= CODE_LENGTH_MAX);
/// Upper bound on prefix-code table entries for one image (64 MiB).
const TABLE_ENTRIES_MAX: usize = 1 << 24;
/// Largest number of distinct prefix code groups that may be used.
const GROUPS_USED_MAX: usize = 1 << 16;

/// The five prefix codes of one group, plus a shortcut for groups whose
/// red, blue and alpha codes each have a single symbol.
#[derive(Debug, Default)]
struct Group {
    green: HuffmanTable,
    red: HuffmanTable,
    blue: HuffmanTable,
    alpha: HuffmanTable,
    distance: HuffmanTable,
    /// `alpha << 24 | red << 16 | blue` when those codes are trivial.
    trivial_arb: Option<u32>,
    /// `alpha << 24` when the alpha code alone is trivial.
    trivial_alpha: Option<u32>,
}

impl Group {
    fn table_entries(&self) -> usize {
        self.green.len() + self.red.len() + self.blue.len() + self.alpha.len() + self.distance.len()
    }
}

/// Prefix code groups and the entropy image that selects among them.
struct Groups {
    list: Vec<Group>,
    /// Group index per entropy-image pixel (already remapped), or empty.
    index_image: Vec<u16>,
    prefix_bits: u32,
    prefix_xsize: usize,
}

impl Groups {
    #[inline]
    fn at(&self, x: usize, y: usize) -> &Group {
        if self.index_image.is_empty() {
            return &self.list[0];
        }
        let i = (y >> self.prefix_bits) * self.prefix_xsize + (x >> self.prefix_bits);
        &self.list[usize::from(self.index_image[i])]
    }
}

/// Parsed VP8L header: dimensions and whether alpha is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Header {
    pub width_px: u32,
    pub height_px: u32,
    pub alpha_is_used: bool,
}

/// Reads the 5-byte VP8L header.
pub(crate) fn read_header(data: &[u8]) -> Result<Header, DecodeError> {
    if data.len() < 5 {
        return Err(DecodeError::Truncated);
    }
    if data[0] != SIGNATURE {
        return Err(DecodeError::Malformed("bad VP8L signature"));
    }
    let bits = u32::from_le_bytes([data[1], data[2], data[3], data[4]]);
    if bits >> 29 != 0 {
        return Err(DecodeError::Unsupported("VP8L version other than 0"));
    }
    Ok(Header {
        width_px: (bits & 0x3fff) + 1,
        height_px: ((bits >> 14) & 0x3fff) + 1,
        alpha_is_used: (bits >> 28) & 1 == 1,
    })
}

/// Decodes a complete VP8L bitstream (with header) into `sink`, which
/// must be sized for the header's dimensions.
/// `threads` (1 or 2) is the number of threads to use.
pub(crate) fn decode(data: &[u8], threads: usize, sink: Sink<'_>) -> Result<Header, DecodeError> {
    let header = read_header(data)?;
    let mut br = BitReader::new(&data[5..]);
    decode_main(
        &mut br,
        header.width_px as usize,
        header.height_px as usize,
        threads,
        sink,
    )?;
    Ok(header)
}

/// Decodes a header-less image stream of known size (the ALPH payload).
pub(crate) fn decode_headerless(
    data: &[u8],
    width: usize,
    height: usize,
    sink: Sink<'_>,
) -> Result<(), DecodeError> {
    let mut br = BitReader::new(data);
    decode_main(&mut br, width, height, 1, sink)
}

/// Coded rows on their way to the transform pipeline.
struct Batch {
    pixels: Vec<u32>,
    /// First row.
    y0: usize,
    rows: usize,
}

fn decode_main(
    br: &mut BitReader<'_>,
    width: usize,
    height: usize,
    threads: usize,
    sink: Sink<'_>,
) -> Result<(), DecodeError> {
    assert!(width > 0 && height > 0);
    assert!((1..=pipeline::THREADS_MAX).contains(&threads));
    let transforms = read_transforms(br, width, height)?;
    let coded_width = transforms.last().map_or(width, Transform::input_width);
    let cache_bits = read_cache_bits(br)?;
    let groups = read_groups(br, coded_width, height, cache_bits, true)?;
    let mut stage = Pipeline::new(transforms, width, BATCH_ROWS, sink);
    // Filled in order by `decode_pixels`, so it needs no zeroing.
    let mut coded = Vec::with_capacity(coded_width * height);
    if threads > 1 && height > BATCH_ROWS {
        // Entropy decoding stays on this thread; copies of each batch of
        // finished rows go to a helper for the transforms and output.
        let batches = (0..pipeline::BUFFERS_IN_FLIGHT)
            .map(|_| Batch {
                pixels: Vec::with_capacity(BATCH_ROWS * coded_width),
                y0: 0,
                rows: 0,
            })
            .collect();
        let outcome = pipeline::run(
            batches,
            stage,
            |stage: &mut Pipeline<'_>, batch: &Batch| {
                stage.process(&batch.pixels, coded_width, batch.y0, batch.rows);
            },
            |feeder| {
                let mut emitted = 0usize;
                decode_pixels(
                    br,
                    &mut coded,
                    coded_width,
                    height,
                    &groups,
                    cache_bits,
                    |data, rows_done| {
                        while emitted < rows_done {
                            let n = (rows_done - emitted).min(BATCH_ROWS);
                            let start = emitted * coded_width;
                            let rows = &data[start..start + n * coded_width];
                            let queued = feeder.send_with(|batch: &mut Batch| {
                                batch.pixels.clear();
                                batch.pixels.extend_from_slice(rows);
                                (batch.y0, batch.rows) = (emitted, n);
                                Ok::<(), core::convert::Infallible>(())
                            });
                            debug_assert!(queued.is_ok());
                            emitted += n;
                        }
                    },
                )
            },
        );
        match outcome {
            pipeline::Outcome::Done(result) => return result,
            pipeline::Outcome::NotStarted(returned) => {
                stage = returned;
                coded.clear();
            }
        }
    }
    let mut emitted = 0usize;
    decode_pixels(
        br,
        &mut coded,
        coded_width,
        height,
        &groups,
        cache_bits,
        |data, rows_done| {
            while emitted < rows_done {
                let n = (rows_done - emitted).min(BATCH_ROWS);
                let start = emitted * coded_width;
                stage.process(
                    &data[start..start + n * coded_width],
                    coded_width,
                    emitted,
                    n,
                );
                emitted += n;
            }
        },
    )
}

/// Reads the transforms preceding the main image, enforcing that each
/// type appears at most once.
fn read_transforms(
    br: &mut BitReader<'_>,
    width: usize,
    height: usize,
) -> Result<Vec<Transform>, DecodeError> {
    let mut transforms = Vec::new();
    let mut seen = [false; 4];
    let mut xsize = width;
    br.refill();
    while br.read(1) == 1 {
        let kind = br.read(2) as usize;
        if seen[kind] {
            return Err(DecodeError::Malformed("transform used twice"));
        }
        seen[kind] = true;
        let t = match kind {
            0 | 1 => {
                let bits = br.read(3) + 2;
                let data = read_sub_image(
                    br,
                    subsample_size(xsize, bits),
                    subsample_size(height, bits),
                )?;
                if kind == 0 {
                    Transform::Predictor {
                        bits,
                        width: xsize,
                        data,
                    }
                } else {
                    Transform::CrossColor {
                        bits,
                        width: xsize,
                        data,
                    }
                }
            }
            2 => Transform::SubtractGreen { width: xsize },
            _ => {
                let size = br.read(8) as usize + 1;
                let mut palette = read_sub_image(br, size, 1)?;
                for i in 1..size {
                    palette[i] = add_pixels(palette[i], palette[i - 1]);
                }
                palette.resize(256, 0);
                let width_bits = match size {
                    0..=2 => 3,
                    3..=4 => 2,
                    5..=16 => 1,
                    _ => 0,
                };
                let t = Transform::ColorIndexing {
                    width_bits,
                    width: xsize,
                    palette,
                };
                xsize = subsample_size(xsize, width_bits);
                t
            }
        };
        transforms.push(t);
        br.refill();
    }
    Ok(transforms)
}

fn read_cache_bits(br: &mut BitReader<'_>) -> Result<u32, DecodeError> {
    br.refill();
    if br.read(1) == 0 {
        return Ok(0);
    }
    let bits = br.read(4);
    if !(1..=COLOR_CACHE_BITS_MAX).contains(&bits) {
        return Err(DecodeError::Malformed("invalid colour cache size"));
    }
    Ok(bits)
}

/// Decodes a sub-resolution image (transform data, entropy image,
/// palette): colour cache info, one prefix code group, pixels.
fn read_sub_image(
    br: &mut BitReader<'_>,
    width: usize,
    height: usize,
) -> Result<Vec<u32>, DecodeError> {
    let cache_bits = read_cache_bits(br)?;
    let groups = read_groups(br, width, height, cache_bits, false)?;
    let mut out = Vec::with_capacity(width * height);
    decode_pixels(br, &mut out, width, height, &groups, cache_bits, |_, _| {})?;
    Ok(out)
}

fn read_groups(
    br: &mut BitReader<'_>,
    width: usize,
    height: usize,
    cache_bits: u32,
    allow_meta: bool,
) -> Result<Groups, DecodeError> {
    let mut index_image = Vec::new();
    let mut prefix_bits = 0;
    let mut prefix_xsize = 0;
    let mut num_groups = 1usize;
    let mut mapping: Vec<u32> = Vec::new();
    br.refill();
    if allow_meta && br.read(1) == 1 {
        prefix_bits = br.read(3) + 2;
        prefix_xsize = subsample_size(width, prefix_bits);
        let image = read_sub_image(br, prefix_xsize, subsample_size(height, prefix_bits))?;
        num_groups = image
            .iter()
            .map(|&p| ((p >> 8) & 0xffff) as usize)
            .max()
            .unwrap_or(0)
            + 1;
        // Only groups the image refers to are kept; the rest are read
        // (they are part of the stream) and dropped.
        // Used groups are numbered in id order, the order they are read.
        mapping = vec![u32::MAX; num_groups];
        for &p in &image {
            mapping[((p >> 8) & 0xffff) as usize] = 0;
        }
        let mut used = 0u32;
        for slot in mapping.iter_mut().filter(|m| **m == 0) {
            *slot = used;
            used += 1;
        }
        if used as usize > GROUPS_USED_MAX {
            return Err(DecodeError::LimitExceeded("too many prefix code groups"));
        }
        index_image = image
            .iter()
            .map(|&p| mapping[((p >> 8) & 0xffff) as usize] as u16)
            .collect();
    }
    let green_size =
        NUM_LITERAL_CODES + NUM_LENGTH_CODES + if cache_bits > 0 { 1 << cache_bits } else { 0 };
    let mut groups: Vec<Group> = Vec::new();
    let mut lengths = Vec::new();
    let mut entries = 0usize;
    for id in 0..num_groups {
        let group = read_group(br, green_size, &mut lengths)?;
        if mapping.is_empty() || mapping[id] != u32::MAX {
            entries += group.table_entries();
            if entries > TABLE_ENTRIES_MAX {
                return Err(DecodeError::LimitExceeded("prefix code tables too large"));
            }
            groups.push(group);
        }
    }
    Ok(Groups {
        list: groups,
        index_image,
        prefix_bits,
        prefix_xsize,
    })
}

fn read_group(
    br: &mut BitReader<'_>,
    green_size: usize,
    lengths: &mut Vec<u8>,
) -> Result<Group, DecodeError> {
    let mut tables: [HuffmanTable; 5] = Default::default();
    let sizes = [
        green_size,
        NUM_LITERAL_CODES,
        NUM_LITERAL_CODES,
        NUM_LITERAL_CODES,
        NUM_DISTANCE_CODES,
    ];
    for (table, &size) in tables.iter_mut().zip(&sizes) {
        read_code_lengths(br, size, lengths)?;
        *table = HuffmanTable::from_lengths(lengths)?;
    }
    let [green, red, blue, alpha, distance] = tables;
    let trivial_arb = match (
        red.single_symbol(),
        blue.single_symbol(),
        alpha.single_symbol(),
    ) {
        (Some(r), Some(b), Some(a)) => Some(a << 24 | r << 16 | b),
        _ => None,
    };
    let trivial_alpha = alpha.single_symbol().map(|a| a << 24);
    Ok(Group {
        green,
        red,
        blue,
        alpha,
        distance,
        trivial_arb,
        trivial_alpha,
    })
}

/// Converts a distance code (1-based) to a pixel distance.
#[inline]
fn plane_code_to_distance(width: usize, code: usize) -> usize {
    if code > DISTANCE_MAP.len() {
        return code - DISTANCE_MAP.len();
    }
    let (dx, dy) = DISTANCE_MAP[code - 1];
    let dist = i64::from(dy) * width as i64 + i64::from(dx);
    dist.max(1) as usize
}

/// Reads the extra bits of a length or distance prefix code.
#[inline]
fn read_prefixed(br: &mut BitReader<'_>, code: u32) -> usize {
    if code < 4 {
        return code as usize + 1;
    }
    let extra_bits = (code - 2) >> 1;
    let offset = (2 + (code & 1)) << extra_bits;
    (offset + br.read(extra_bits) + 1) as usize
}

/// The LZ77 / colour cache pixel loop of section 6.2.3, appending the
/// `width * height` pixels to the empty `data`. `on_rows` is called with
/// the pixels so far and the number of complete rows each time that
/// number grows (by at least one row), and once at the end.
fn decode_pixels(
    br: &mut BitReader<'_>,
    data: &mut Vec<u32>,
    width: usize,
    height: usize,
    groups: &Groups,
    cache_bits: u32,
    mut on_rows: impl FnMut(&[u32], usize),
) -> Result<(), DecodeError> {
    let total = width * height;
    assert_eq!(data.as_slice(), []);
    data.reserve_exact(total);
    let mut cache = vec![0u32; if cache_bits > 0 { 1 << cache_bits } else { 0 }];
    let mut cached_upto = 0usize;
    let prefix_mask = if groups.index_image.is_empty() {
        usize::MAX
    } else {
        (1usize << groups.prefix_bits) - 1
    };
    let (mut x, mut y, mut pos) = (0usize, 0usize, 0usize);
    let mut rows_reported = 0usize;
    let mut group = groups.at(0, 0);
    while pos < total {
        if x & prefix_mask == 0 {
            group = groups.at(x, y);
        }
        // Three literal codes use at most 45 bits. Opaque groups need
        // no fourth lookup or refill for alpha.
        if br.available() < 3 * CODE_LENGTH_MAX as u32 {
            br.refill();
        }
        let code = group.green.decode(br);
        if code < NUM_LITERAL_CODES as u32 {
            let argb = if let Some(arb) = group.trivial_arb {
                arb | code << 8
            } else {
                let red = group.red.decode(br);
                let blue = group.blue.decode(br);
                let alpha = if let Some(a) = group.trivial_alpha {
                    a
                } else {
                    if br.available() < CODE_LENGTH_MAX as u32 {
                        br.refill();
                    }
                    group.alpha.decode(br) << 24
                };
                alpha | red << 16 | code << 8 | blue
            };
            data.push(argb);
            pos += 1;
            x += 1;
            if x == width {
                x = 0;
                y += 1;
                check_row_end(br, data, y, &mut rows_reported, &mut on_rows)?;
            }
        } else if code < (NUM_LITERAL_CODES + NUM_LENGTH_CODES) as u32 {
            let length = read_prefixed(br, code - NUM_LITERAL_CODES as u32);
            // A length needs at most ten extra bits after the green code.
            let dist_symbol = group.distance.decode(br);
            let dist = plane_code_to_distance(width, read_prefixed(br, dist_symbol));
            if dist > pos || length > total - pos {
                return Err(DecodeError::Malformed("backward reference out of range"));
            }
            copy_back(data, dist, length);
            pos += length;
            x += length;
            let rows = x / width;
            if rows > 0 {
                x -= rows * width;
                y += rows;
                check_row_end(br, data, y, &mut rows_reported, &mut on_rows)?;
            }
            if pos < total {
                group = groups.at(x, y);
            }
        } else {
            let index = (code as usize) - NUM_LITERAL_CODES - NUM_LENGTH_CODES;
            if index >= cache.len() {
                return Err(DecodeError::Malformed("colour cache index out of range"));
            }
            for &p in &data[cached_upto..pos] {
                cache[cache_index(p, cache_bits)] = p;
            }
            cached_upto = pos;
            data.push(cache[index]);
            pos += 1;
            x += 1;
            if x == width {
                x = 0;
                y += 1;
                check_row_end(br, data, y, &mut rows_reported, &mut on_rows)?;
            }
        }
    }
    if br.is_overrun() {
        return Err(DecodeError::Truncated);
    }
    assert_eq!(data.len(), total);
    if rows_reported < height {
        on_rows(data, height);
    }
    Ok(())
}

/// Called when `rows_done` rows are complete: checks for truncation and
/// reports progress in batches.
#[inline]
fn check_row_end(
    br: &BitReader<'_>,
    data: &[u32],
    rows_done: usize,
    rows_reported: &mut usize,
    on_rows: &mut impl FnMut(&[u32], usize),
) -> Result<(), DecodeError> {
    if br.is_overrun() {
        return Err(DecodeError::Truncated);
    }
    if rows_done >= *rows_reported + BATCH_ROWS {
        *rows_reported = rows_done;
        on_rows(data, rows_done);
    }
    Ok(())
}

/// Appends `length` pixels copied from `dist` pixels back (the copy may
/// overlap what it appends).
#[inline]
fn copy_back(data: &mut Vec<u32>, dist: usize, length: usize) {
    let pos = data.len();
    debug_assert!(dist >= 1 && dist <= pos && pos + length <= data.capacity());
    let from = pos - dist;
    if dist >= length {
        data.extend_from_within(from..from + length);
    } else if dist == 1 {
        let v = data[pos - 1];
        data.resize(pos + length, v);
    } else {
        // The span from `from` repeats with period `dist`: each step copies
        // all of it, doubling it, until the copy is complete. At most
        // log2(length) + 1 steps.
        let end = pos + length;
        while data.len() < end {
            let n = (data.len() - from).min(end - data.len());
            data.extend_from_within(from..from + n);
        }
    }
}
