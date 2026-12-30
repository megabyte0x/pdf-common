//! Sequential Huffman scans decoded by several threads.
//!
//! The entropy-coded data is cut into parts of even size. With restart
//! markers a part begins behind the first marker after the cut, where
//! everything is known but the number of the unit. Without them, decoding
//! begins a little ahead of the cut, as if a unit began there: a Huffman
//! decoder that starts at the wrong bit soon falls into step with the right
//! one, and what it then decodes is the same but for the DC predictors,
//! which are off by a constant each.
//!
//! None of that is trusted. The parts are joined in order, and one counts
//! only if it begins at the very bit where the unit after the last one of the
//! part before begins; if not, it is decoded again from there. Whatever does
//! not go as in a flawless scan (invalid codes, data that ends early, restart
//! markers out of order) is left to the decoder for one thread.

use super::bits::{BitReader, next_marker};
use super::frame::{Frame, Scan};
use super::idct::Support;
use super::parser::Tables;
use super::restart::Entropy;
use super::sequential::{BadCode, Terms, decode_block};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Scans with fewer bytes are decoded on one thread.
pub(crate) const SPLIT_BYTES_MIN: usize = if cfg!(test) { 1 << 10 } else { 96 << 10 };
/// Bytes of a part.
const PART_BYTES_MIN: usize = if cfg!(test) { 300 } else { 16 << 10 };
const PART_BYTES_MAX: usize = 4 << 20;
/// Parts per thread, so that the last part to finish is short.
const PARTS_PER_THREAD: usize = 4;
/// How far ahead of a cut decoding begins, to fall into step.
const AHEAD_BYTES: usize = if cfg!(test) { 100 } else { 1 << 10 };
/// How often it begins anew after an invalid code.
const TRIES_MAX: usize = 64;
/// Memory for a decoded scan, per byte of its data: a coefficient takes two
/// bits at least, and four bytes here; a block two bits, and four bytes more.
pub(crate) const BYTES_PER_BYTE: u64 = 32;

const RST0: u8 = 0xD0;

/// The place of a bit in the data: its byte, and its number from the top.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Place {
    byte: usize,
    bit: u32,
}

/// The decoded units of a part.
#[derive(Debug, Default)]
pub(crate) struct Part {
    // Where the first unit begins, and the one after the last. With restart
    // markers, the place of the marker.
    from: Option<Place>,
    to: Option<Place>,
    // The number of the restart marker before the first unit.
    restart: u8,
    units: usize,
    // For each block, where its terms end, and its support in the lowest two
    // bits.
    ends: Vec<u32>,
    // The coefficients that are not zero, and every DC one: the value in the
    // upper half, the transposed position in the lower.
    terms: Vec<u32>,
    // What the DC predictors add up to.
    predictors: [i32; 4],
}

impl Part {
    /// The terms of a block, and where they are.
    #[inline(always)]
    pub(crate) fn block(&self, i: usize) -> (&[u32], Support) {
        let from = i.checked_sub(1).map_or(0, |i| self.ends[i] >> 2);
        let end = self.ends[i];
        let support = match end & 3 {
            0 => Support::Dc,
            1 => Support::Quarter,
            _ => Support::Full,
        };
        (&self.terms[from as usize..(end >> 2) as usize], support)
    }
}

/// Units of one part that follow on each other in a row of units.
#[derive(Clone, Debug)]
pub(crate) struct Run {
    pub(crate) part: Arc<Part>,
    pub(crate) units: Range<usize>,
    /// To be added to the DC coefficients of each scan component.
    pub(crate) dc: [i16; 4],
}

/// The terms of one block as they are decoded.
struct Sparse {
    terms: [u32; 64],
    count: usize,
}

impl Terms for Sparse {
    #[inline(always)]
    fn put(&mut self, position: u8, value: i16) {
        self.terms[self.count & 63] = u32::from(value as u16) << 16 | u32::from(position);
        self.count += 1;
    }
}

/// A scan cut into parts.
pub(crate) struct Split<'a> {
    data: &'a [u8],
    tables: &'a Tables,
    // For each block of a unit: its scan component, and the tables.
    blocks: Vec<(usize, usize, usize)>,
    start: usize,
    part_bytes: usize,
    parts: usize,
    next: AtomicUsize,
    pub(crate) units: (usize, usize),
}

impl<'a> Split<'a> {
    /// `None` for a scan that is better decoded on one thread.
    pub(crate) fn new(
        data: &'a [u8],
        frame: &Frame,
        scan: &Scan,
        tables: &'a Tables,
        threads: usize,
    ) -> Option<Self> {
        let bytes = data.len().checked_sub(scan.data_start)?;
        if threads < 2 || bytes < SPLIT_BYTES_MIN {
            return None;
        }
        let part_bytes = bytes
            .div_ceil(threads * PARTS_PER_THREAD)
            .clamp(PART_BYTES_MIN, PART_BYTES_MAX);
        let blocks = scan.components.iter().enumerate().flat_map(|(slot, c)| {
            let component = &frame.components[c.index];
            let count = if scan.interleaved() {
                component.h * component.v
            } else {
                1
            };
            std::iter::repeat_n((slot, c.dc_table, c.ac_table), count)
        });
        Some(Self {
            data,
            tables,
            blocks: blocks.collect(),
            start: scan.data_start,
            part_bytes,
            parts: bytes.div_ceil(part_bytes),
            next: AtomicUsize::new(0),
            units: scan.units(frame),
        })
    }

    /// The number of a part nobody has taken.
    pub(crate) fn take(&self) -> Option<usize> {
        let i = self.next.fetch_add(1, Ordering::Relaxed);
        (i < self.parts).then_some(i)
    }

    fn interval(&self) -> usize {
        usize::from(self.tables.restart_interval)
    }

    // Where part `i` is cut from the one before.
    fn cut(&self, i: usize) -> usize {
        if i >= self.parts {
            return usize::MAX;
        }
        self.start + i * self.part_bytes
    }

    /// Decodes a part.
    #[inline(always)]
    pub(crate) fn decode(&self, i: usize) -> Part {
        let first = Place {
            byte: self.start,
            bit: 0,
        };
        if i == 0 {
            return self.decode_from(first, 7, self.cut(1));
        }
        let cut = self.cut(i);
        if self.interval() != 0 {
            let marker = next_marker(self.data, cut).filter(|m| m.1 & 0xF8 == RST0);
            return marker.map_or_else(Part::default, |(byte, marker)| {
                self.decode_from(Place { byte, bit: 0 }, marker & 7, self.cut(i + 1))
            });
        }
        self.fall_into_step(cut)
            .map_or_else(Part::default, |place| {
                self.decode_from(place, 7, self.cut(i + 1))
            })
    }

    // Finds the first unit from `cut` on, most likely.
    #[inline(always)]
    fn fall_into_step(&self, cut: usize) -> Option<Place> {
        let mut from = cut.saturating_sub(AHEAD_BYTES).max(self.start);
        let mut part = Part::default();
        for _ in 0..TRIES_MAX {
            // Not between a byte and the zero stuffed behind it.
            if from > self.start && self.data[from - 1] == 0xFF {
                from += 1;
            }
            if from >= self.data.len() {
                return None;
            }
            let mut entropy = Entropy::new(self.data, from, 0, false);
            loop {
                if entropy.reader.position() >= cut {
                    let (byte, bit) = entropy.reader.place();
                    if byte >= cut {
                        return Some(Place { byte, bit });
                    }
                }
                part.terms.clear();
                part.ends.clear();
                if self.unit(&mut entropy, &mut part).is_err() {
                    break;
                }
            }
            from = entropy.reader.place().0.max(from + 1);
        }
        None
    }

    // Decodes the blocks of a unit.
    #[inline(always)]
    fn unit(&self, entropy: &mut Entropy<'_>, part: &mut Part) -> Result<(), BadCode> {
        for &(slot, dc, ac) in &self.blocks {
            let mut sparse = Sparse {
                terms: [0; 64],
                count: 0,
            };
            let (dc, ac) = (&self.tables.dc[dc], &self.tables.ac[ac]);
            let support = decode_block::<false, _>(entropy, dc, ac, None, slot, &mut sparse)?;
            part.terms.extend_from_slice(&sparse.terms[..sparse.count]);
            let support = match support {
                Support::Dc => 0,
                Support::Quarter => 1,
                Support::Full => 2,
            };
            part.ends.push((part.terms.len() as u32) << 2 | support);
        }
        if entropy.reader.overrun() {
            return Err(BadCode);
        }
        Ok(())
    }

    // Decodes units from `from` to the first one at or behind `cut`.
    // `restart` is the number of the marker there.
    #[inline(always)]
    fn decode_from(&self, from: Place, restart: u8, cut: usize) -> Part {
        let interval = self.interval();
        let mut part = Part {
            from: Some(from),
            restart,
            ..Part::default()
        };
        if from.byte >= cut {
            // An interval longer than a part: it is left to the next one.
            part.to = Some(from);
            return part;
        }
        part.terms
            .reserve(self.part_bytes.min(PART_BYTES_MAX) * 3 / 2);
        let behind = if interval != 0 && from.byte != self.start {
            2
        } else {
            0
        };
        let mut entropy = Entropy::new(self.data, from.byte + behind, 0, false);
        entropy.reader.refill();
        entropy.reader.consume(from.bit);
        let mut left = interval;
        let mut number = restart;
        loop {
            if interval != 0 {
                if left == 0 {
                    let Some(at) = entropy.reader.at_marker() else {
                        break;
                    };
                    number = (number + 1) & 7;
                    if self.data[at + 1] != RST0 + number {
                        break;
                    }
                    if at >= cut {
                        part.to = Some(Place { byte: at, bit: 0 });
                        break;
                    }
                    entropy.reader = BitReader::new(self.data, at + 2);
                    entropy.predictors = [0; 4];
                    left = interval;
                }
                left -= 1;
            } else if entropy.reader.position() >= cut {
                let (byte, bit) = entropy.reader.place();
                if byte >= cut {
                    part.to = Some(Place { byte, bit });
                    break;
                }
            }
            if self.unit(&mut entropy, &mut part).is_err() {
                break;
            }
            part.units += 1;
        }
        if interval == 0 {
            part.predictors = entropy.predictors;
        }
        part
    }
}

/// Joins the parts of a scan.
pub(crate) struct Joiner {
    // Parts decoded before those ahead of them.
    waiting: Vec<Option<Part>>,
    // The next part, where it has to begin and what is known there.
    next: usize,
    place: Place,
    predictors: [i32; 4],
    // Units joined so far.
    units: usize,
    // The row of units begun last.
    row: Vec<Run>,
    failed: bool,
}

/// What joining a part led to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Joined {
    /// Parts are missing.
    More,
    /// All units are there.
    Done,
    /// The scan has to be decoded on one thread.
    Failed,
}

impl Joiner {
    pub(crate) fn new(split: &Split<'_>) -> Self {
        Self {
            waiting: (0..split.parts).map(|_| None).collect(),
            next: 0,
            place: Place {
                byte: split.start,
                bit: 0,
            },
            predictors: [0; 4],
            units: 0,
            row: Vec::new(),
            failed: false,
        }
    }

    /// Takes part `i` and hands on the rows of units that are whole now, with
    /// their numbers. Says `Done` or `Failed` just once.
    #[inline(always)]
    pub(crate) fn add(
        &mut self,
        split: &Split<'_>,
        i: usize,
        part: Part,
        row_done: &mut dyn FnMut(usize, Vec<Run>),
    ) -> Joined {
        let total = split.units.0 * split.units.1;
        if self.failed || self.units == total {
            return Joined::More;
        }
        self.waiting[i] = Some(part);
        while let Some(mut part) = self.waiting.get_mut(self.next).and_then(Option::take) {
            let interval = split.interval();
            let fits = part.from == Some(self.place)
                && (interval == 0
                    || usize::from(part.restart) == (self.units / interval).wrapping_sub(1) & 7);
            self.next += 1;
            if !fits {
                if interval != 0 {
                    self.failed = true;
                    return Joined::Failed;
                }
                part = split.decode_from(self.place, 7, split.cut(self.next));
            }
            let to = part.to;
            let predictors = part.predictors;
            self.join(split, part, row_done);
            if self.units == total {
                return Joined::Done;
            }
            let Some(to) = to else {
                self.failed = true;
                return Joined::Failed;
            };
            self.place = to;
            for (sum, p) in self.predictors.iter_mut().zip(predictors) {
                *sum = sum.wrapping_add(p);
            }
        }
        if self.next == split.parts {
            self.failed = true;
            return Joined::Failed;
        }
        Joined::More
    }

    // Adds the units of a part to the rows.
    fn join(&mut self, split: &Split<'_>, part: Part, row_done: &mut dyn FnMut(usize, Vec<Run>)) {
        let (across, down) = split.units;
        let count = part.units.min(across * down - self.units);
        let part = Arc::new(part);
        let mut from = 0;
        while from < count {
            let (row, at) = (self.units / across, self.units % across);
            let more = (across - at).min(count - from);
            self.row.push(Run {
                part: part.clone(),
                units: from..from + more,
                dc: self.predictors.map(|p| p as i16),
            });
            from += more;
            self.units += more;
            if at + more == across {
                row_done(row, std::mem::take(&mut self.row));
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::decode::{
        DecodeOptions, DecodedImage, Limits, OutputFormat, Scale, decode, read_header,
    };
    use crate::{ChromaSubsampling, DecodeError, EncodeOptions, PixelFormat, encode};

    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }
    }

    // An image with smooth and busy places.
    fn picture(rng: &mut Rng, w: usize, h: usize, channels: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(w * h * channels);
        for y in 0..h {
            for x in 0..w {
                let busy = if (x / 40 + y / 30) % 3 == 0 { 90 } else { 3 };
                for c in 0..channels {
                    out.push(((x + 2 * y + 50 * c) % 160 + rng.below(busy)) as u8);
                }
            }
        }
        out
    }

    fn both(data: &[u8], options: &DecodeOptions) -> [Result<DecodedImage, DecodeError>; 2] {
        [1, 5].map(|threads| {
            decode(
                data,
                &DecodeOptions {
                    threads,
                    ..*options
                },
            )
        })
    }

    fn assert_same(data: &[u8], options: &DecodeOptions, what: &str) {
        match both(data, options) {
            [Ok(one), Ok(many)] => {
                assert_eq!(one.warnings, many.warnings, "{what}");
                assert!(one.pixels == many.pixels, "{what}");
            }
            [one, many] => {
                let (one, many) = (one.map(|_| ()), many.map(|_| ()));
                assert_eq!(format!("{one:?}"), format!("{many:?}"), "{what}");
            }
        }
    }
    fn samples() -> Vec<(String, Vec<u8>)> {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let mut out = Vec::new();
        for subsampling in [
            ChromaSubsampling::Yuv444,
            ChromaSubsampling::Yuv422,
            ChromaSubsampling::Yuv420,
        ] {
            for restart_interval in [0, 1, 7, 40] {
                for (format, channels) in [(PixelFormat::Rgb8, 3), (PixelFormat::Gray8, 1)] {
                    let (w, h) = (150 + rng.below(100), 150 + rng.below(100));
                    let options = EncodeOptions {
                        quality: 60 + rng.below(40) as u8,
                        subsampling,
                        restart_interval,
                        ..EncodeOptions::default()
                    };
                    let pixels = picture(&mut rng, w, h, channels);
                    let data = encode(&pixels, w as u32, h as u32, format, &options).unwrap();
                    out.push((
                        format!("{subsampling:?} {restart_interval} {format:?}"),
                        data,
                    ));
                }
            }
        }
        out
    }

    /// The parts of a flawless scan fit together, in whatever order they come.
    #[test]
    fn parts_fit_together() {
        let mut rng = Rng(77);
        for (what, data) in samples() {
            let header = read_header(&data, &Limits::default()).unwrap();
            let (frame, scan) = (&header.frame, &header.first_scan);
            let split = Split::new(&data, frame, scan, &header.parser.tables, 3).unwrap();
            assert!(split.parts > 3, "{what}");
            let mut order: Vec<usize> = std::iter::from_fn(|| split.take()).collect();
            for i in (1..order.len()).rev() {
                order.swap(i, rng.below(i + 1));
            }
            let mut joiner = Joiner::new(&split);
            let mut rows = 0;
            let mut ends = Vec::new();
            for i in order {
                let part = split.decode(i);
                let joined = joiner.add(&split, i, part, &mut |row, runs| {
                    assert_eq!(row, rows);
                    rows += 1;
                    let units: usize = runs.iter().map(|r| r.units.len()).sum();
                    assert_eq!(units, split.units.0);
                });
                if joined != Joined::More {
                    ends.push(joined);
                }
            }
            assert_eq!(ends, [Joined::Done], "{what}");
            assert_eq!(rows, split.units.1, "{what}");
        }
    }

    /// Whole and damaged files decode as on one thread, with as many warnings
    /// or the same error.
    #[test]
    fn as_on_one_thread() {
        let mut rng = Rng(5);
        for (what, data) in samples() {
            for scale in [Scale::Full, Scale::Half, Scale::Eighth] {
                let options = DecodeOptions {
                    scale,
                    ..DecodeOptions::default()
                };
                assert_same(&data, &options, &what);
            }
            for round in 0..24 {
                let mut bad = data.clone();
                match round % 4 {
                    0 => bad.truncate(bad.len() / 2 + rng.below(bad.len() / 2)),
                    1 => {
                        // Two markers trade places, or bytes do.
                        let a = 700 + rng.below(bad.len() - 800);
                        let b = 700 + rng.below(bad.len() - 800);
                        bad.swap(a, b);
                    }
                    2 => {
                        let at = 700 + rng.below(bad.len() - 800);
                        bad.drain(at..at + 1 + rng.below(60));
                    }
                    _ => {
                        for _ in 0..=rng.below(4) {
                            let at = 700 + rng.below(bad.len() - 800);
                            bad[at] = [0, 0xFF, 0xD3, rng.below(256) as u8][rng.below(4)];
                        }
                    }
                }
                let options = DecodeOptions {
                    strict: round % 5 == 0,
                    format: OutputFormat::Gray8,
                    ..DecodeOptions::default()
                };
                assert_same(&bad, &options, &format!("{what}, round {round}"));
            }
        }
    }
}
