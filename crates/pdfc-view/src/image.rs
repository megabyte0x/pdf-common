//! Images: decoding, color conversion and scaling to the pixels they cover.
use crate::blend;
use crate::color::{COMPONENTS_MAX, InkTables, Rgb, Space};
use crate::doc::Document;
use crate::filter::{self, Codec, Pipe};
use crate::list::{Box4, Paint, Px, Shade, ShadeScratch, hollow, outward};
use crate::obj::{Dict, Obj, Stream};
use crate::path::Matrix;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

/// Pixels along a side.
const SIDE_MAX: i64 = 1 << 22;
/// Bytes of an encoded image handed to a codec.
const ENCODED_BYTES_MAX: usize = 1 << 30;
/// Bytes of an image decoded as a whole.
const DECODED_BYTES_MAX: usize = 3 << 30;
/// Pixels of an image kept whole for use at several places.
const KEPT_PIXELS_MAX: u64 = 1 << 24;
/// Bytes of samples kept while an image is painted; larger ones are scaled
/// as they are read.
const RAW_BYTES_MAX: usize = 1 << 28;
/// Bytes of a JPEG 2000 image worth several threads.
const JPX_SHARED_BYTES_MIN: usize = 16 << 10;
/// Decoded bytes, and source rows for one on the page, from which on an image
/// is scaled while it is decoded.
const SQUEEZED_BYTES_MIN: usize = 1 << 23;
const SQUEEZED_TIMES_MIN: f64 = 1.9;
/// Pixels of an image that says exactly where it ends: far more fall on each
/// pixel of the page than one could make out.
const PRECISE_PIXELS_MIN: usize = 1 << 28;
/// Decoded bytes that are kept meanwhile, besides those in use.
const WINDOW_BYTES: usize = 1 << 17;
/// Bytes the thread that decodes meanwhile hands over at once, and how often
/// before it waits.
const HANDED_BYTES: usize = 1 << 18;
const HANDED_AHEAD: usize = 3;

/// The parts of an image dictionary that say how to read its samples.
#[derive(Clone, Debug)]
struct Header {
    w: usize,
    h: usize,
    bits: u32,
    space: Option<Arc<Space>>,
    decode: Option<Vec<[f64; 2]>>,
    stencil: bool,
}

#[derive(Debug)]
enum MaskKind {
    None,
    /// Another image: its gray is the opacity.
    Soft(Arc<Image>, Option<Vec<f64>>),
    /// A stencil: painted samples show.
    Stencil(Arc<Image>),
    /// Ranges of samples that do not show.
    Key(Vec<[u32; 2]>),
}

/// An image as the document describes it.
pub(crate) struct Image {
    doc: Arc<Document>,
    stream: Arc<Stream>,
    header: Header,
    mask: MaskKind,
    whole: OnceLock<Option<Arc<Plate>>>,
    raw: OnceLock<Option<Arc<Raw>>>,
    /// Drawn more than once: worth decoding only once.
    pub(crate) shared: std::sync::atomic::AtomicBool,
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Image")
            .field("header", &self.header)
            .finish_non_exhaustive()
    }
}

/// Eight-bit pixels: one or three channels of color, or none but opacity.
#[derive(Debug)]
struct Plate {
    w: usize,
    h: usize,
    channels: usize,
    data: Vec<u8>,
}

impl Plate {
    /// The plate with every `by[0]` by `by[1]` pixels averaged.
    fn reduced(self: &Arc<Self>, by: [usize; 2]) -> Arc<Self> {
        if by == [1, 1] {
            return self.clone();
        }
        let n = self.channels;
        let (w, h) = (self.w / by[0], self.h / by[1]);
        let mut data = Vec::with_capacity(w * h * n);
        let mut sums = vec![0u32; self.w * n];
        let k = 1.0 / (by[0] * by[1]) as f32;
        for rows in self.data.chunks_exact(self.w * n * by[1]).take(h) {
            sums.fill(0);
            for r in rows.chunks_exact(self.w * n) {
                for (s, v) in sums.iter_mut().zip(r) {
                    *s += u32::from(*v);
                }
            }
            for p in sums.chunks_exact(by[0] * n).take(w) {
                for c in 0..n {
                    let s: u32 = p.iter().skip(c).step_by(n).sum();
                    data.push((s as f32 * k + 0.5) as u8);
                }
            }
        }
        Arc::new(Self {
            w,
            h,
            channels: n,
            data,
        })
    }
}

impl Image {
    /// Reads the dictionary of an image; `None` when it cannot be drawn.
    pub(crate) fn load(
        doc: &Arc<Document>,
        stream: &Arc<Stream>,
        resources: Option<&Dict>,
        inline: bool,
    ) -> Option<Arc<Self>> {
        Self::load_at(doc, stream, resources, inline, 0)
    }

    fn load_at(
        doc: &Arc<Document>,
        stream: &Arc<Stream>,
        resources: Option<&Dict>,
        inline: bool,
        depth: u32,
    ) -> Option<Arc<Self>> {
        let d = &stream.dict;
        let get = |long: &[u8], short: &[u8]| {
            if inline {
                doc.get2(d, long, short)
            } else {
                doc.get(d, long)
            }
        };
        let side = |v: Obj| v.int().filter(|v| (1..=SIDE_MAX).contains(v));
        let stencil = matches!(get(b"ImageMask", b"IM"), Obj::Bool(true));
        let mut header = Header {
            w: side(get(b"Width", b"W")).unwrap_or(0) as usize,
            h: side(get(b"Height", b"H")).unwrap_or(0) as usize,
            bits: get(b"BitsPerComponent", b"BPC")
                .int()
                .unwrap_or(if stencil { 1 } else { 8 })
                .clamp(1, 16) as u32,
            space: None,
            decode: doc
                .nums(&get(b"Decode", b"D"), 2 * COMPONENTS_MAX)
                .map(|v| v.chunks_exact(2).map(|p| [p[0], p[1]]).collect()),
            stencil,
        };
        if stencil {
            header.bits = 1;
        } else {
            let cs = get(b"ColorSpace", b"CS");
            if !cs.is_null() {
                header.space = if inline {
                    Space::load_short(doc, &cs, resources, 0)
                } else {
                    Space::load(doc, &cs, resources)
                };
            }
        }
        if (header.w == 0 || header.h == 0) && !is_self_sized(doc, d) {
            return None;
        }
        let mut mask = MaskKind::None;
        if depth == 0 && !stencil {
            if let Some(s) = doc.get(d, b"SMask").stream() {
                if let Some(m) = Self::load_at(doc, s, resources, false, 1) {
                    let matte = doc.nums(&doc.get(&s.dict, b"Matte"), COMPONENTS_MAX);
                    mask = MaskKind::Soft(m, matte);
                }
            } else {
                match doc.get(d, b"Mask") {
                    Obj::Stream(s) => {
                        if let Some(m) = Self::load_at(doc, &s, resources, false, 1) {
                            mask = if m.header.stencil {
                                MaskKind::Stencil(m)
                            } else {
                                MaskKind::Soft(m, None)
                            };
                        }
                    }
                    o @ Obj::Arr(_) => {
                        let v = doc.nums(&o, 2 * COMPONENTS_MAX).unwrap_or_default();
                        mask = MaskKind::Key(
                            v.chunks_exact(2)
                                .map(|p| [p[0].max(0.0) as u32, p[1].max(0.0) as u32])
                                .collect(),
                        );
                    }
                    _ => {}
                }
            }
        }
        Some(Arc::new(Self {
            doc: doc.clone(),
            stream: stream.clone(),
            header,
            mask,
            whole: OnceLock::new(),
            raw: OnceLock::new(),
            shared: std::sync::atomic::AtomicBool::new(false),
        }))
    }

    /// Whether it says itself how much of it shows. Then the soft mask that is
    /// set does not count.
    pub(crate) fn has_soft_mask(&self) -> bool {
        let d = &self.stream.dict;
        !self.header.stencil
            && (self.doc.get(d, b"SMask").stream().is_some()
                || self.doc.int(d, b"SMaskInData").unwrap_or(0) > 0)
    }

    pub(crate) const fn is_stencil(&self) -> bool {
        self.header.stencil
    }

    /// Whether it fills just its place on the page, not whole pixels.
    pub(crate) const fn is_precise(&self) -> bool {
        self.header.stencil || self.header.w.saturating_mul(self.header.h) >= PRECISE_PIXELS_MIN
    }
}

// JPEG 2000 images carry their size.
fn is_self_sized(doc: &Document, d: &Dict) -> bool {
    match doc.get2(d, b"Filter", b"F") {
        Obj::Arr(a) => a
            .last()
            .is_some_and(|v| doc.resolve(v).name() == Some(b"JPXDecode")),
        v => v.name() == Some(b"JPXDecode"),
    }
}

// -------------------------------------------------------------- samples

/// Rows of packed samples as they come out of the last filter.
struct Rows<'a> {
    w: usize,
    h: usize,
    comps: usize,
    bits: u32,
    stride: usize,
    from: From<'a>,
}
enum From<'a> {
    Pipe(Pipe<'a>, Vec<u8>, usize),
    Whole(Vec<u8>, usize),
}

impl Rows<'_> {
    /// The next row; missing data reads as `None`.
    fn next(&mut self) -> Option<&[u8]> {
        let n = self.stride;
        match &mut self.from {
            From::Pipe(pipe, buf, pos) => {
                if buf.len() - *pos < n {
                    buf.drain(..*pos);
                    *pos = 0;
                    while buf.len() < n {
                        if pipe.pull(buf) == 0 {
                            // A last row cut short is filled up.
                            if buf.is_empty() {
                                return None;
                            }
                            buf.resize(n, 0);
                            break;
                        }
                    }
                }
                let row = &buf[*pos..*pos + n];
                *pos += n;
                Some(row)
            }
            From::Whole(data, pos) => {
                let row = data.get(*pos..*pos + n)?;
                *pos += n;
                Some(row)
            }
        }
    }
}

/// What a decoder found out about the image, besides its samples.
struct Opened<'a> {
    rows: Rows<'a>,
    space: Arc<Space>,
    // Opacity that came inside the image.
    alpha: Option<Plate>,
}

impl Image {
    fn open(&self, want: [usize; 2]) -> Option<Opened<'_>> {
        let doc = &*self.doc;
        let h = &self.header;
        let opened = filter::open(doc, &self.stream);
        let space = |n: usize| {
            h.space
                .clone()
                .filter(|s| s.comps() == n || n == 0)
                .unwrap_or_else(|| {
                    Arc::new(match n {
                        1 | 2 => Space::Gray,
                        4 => Space::Cmyk,
                        _ => Space::Rgb,
                    })
                })
        };
        let whole = |w: usize, hh: usize, comps: usize, bits: u32, data: Vec<u8>| Rows {
            w,
            h: hh,
            comps,
            bits,
            stride: (w * comps * bits as usize).div_ceil(8),
            from: From::Whole(data, 0),
        };
        let Some((codec, parms)) = opened.codec else {
            let s = if h.stencil {
                Arc::new(Space::Gray)
            } else {
                h.space.clone().unwrap_or_else(|| Arc::new(Space::Gray))
            };
            let comps = s.comps().max(1);
            return Some(Opened {
                rows: Rows {
                    w: h.w,
                    h: h.h,
                    comps,
                    bits: h.bits,
                    stride: h
                        .w
                        .checked_mul(comps)?
                        .checked_mul(h.bits as usize)?
                        .div_ceil(8),
                    from: From::Pipe(opened.pipe, Vec::new(), 0),
                },
                space: s,
                alpha: None,
            });
        };
        let data = filter::collect(opened.pipe, ENCODED_BYTES_MAX);
        let rows = match codec {
            Codec::Dct => {
                let transform = parms.as_ref().and_then(|p| doc.int(p, b"ColorTransform"));
                let img = jpeg(data, transform, want)?;
                let comps = img.format.channels();
                whole(
                    img.width as usize,
                    img.height as usize,
                    comps,
                    8,
                    img.pixels,
                )
            }
            Codec::Jpx => return self.jpx(&data, want),
            Codec::Jbig2 => {
                let globals = parms
                    .and_then(|p| doc.get(&p, b"JBIG2Globals").stream().cloned())
                    .map(|s| filter::decode_plain(doc, &s, ENCODED_BYTES_MAX));
                let img = pdfc_jbig2::decode_image(
                    &data,
                    globals.as_deref().unwrap_or(&[]),
                    h.w as u32,
                    h.h as u32,
                    pdfc_jbig2::Limits::default(),
                )
                .ok()?;
                whole(h.w, h.h, 1, 1, img.samples)
            }
            Codec::Ccitt => whole(
                h.w,
                h.h,
                1,
                1,
                fax(doc, &data, parms.as_ref(), [h.w, h.h], false)?,
            ),
        };
        let s = if h.stencil {
            Arc::new(Space::Gray)
        } else {
            space(rows.comps)
        };
        Some(Opened {
            rows,
            space: s,
            alpha: None,
        })
    }

    fn jpx(&self, data: &[u8], want: [usize; 2]) -> Option<Opened<'_>> {
        use pdfc_jpx::{ColorSpec, Options, Samples};
        let head = pdfc_jpx::read_header(data).ok()?;
        let options = Options {
            reduce: head.reduce_for(
                want[0].clamp(1, 1 << 20) as u32,
                want[1].clamp(1, 1 << 20) as u32,
            ),
            max_memory_bytes: DECODED_BYTES_MAX,
            threads: if data.len() < JPX_SHARED_BYTES_MIN {
                1
            } else {
                std::thread::available_parallelism().map_or(1, usize::from)
            },
            apply_palette: !matches!(self.header.space.as_deref(), Some(Space::Indexed { .. })),
        };
        let mut img = pdfc_jpx::decode_image(data, &options).ok()?;
        let n = img.channels.len();
        let colors = n - usize::from(img.opacity.is_some() && n > 1);
        let ycc = match &img.color {
            ColorSpec::Enumerated(18) => true,
            ColorSpec::Unspecified => img.chroma_subsampled && colors == 3,
            _ => false,
        };
        if ycc {
            img.ycc_to_rgb();
        }
        let own = match (&img.color, colors) {
            (ColorSpec::Enumerated(12), 4) => Space::Cmyk,
            (_, 1 | 2) => Space::Gray,
            (_, 4) => Space::Cmyk,
            _ => Space::Rgb,
        };
        let space = match &self.header.space {
            Some(s) if s.comps() <= n && s.comps() > 0 => s.clone(),
            _ => Arc::new(own),
        };
        let take = if self.header.stencil {
            1
        } else {
            space.comps().min(n)
        };
        let indexed = matches!(*space, Space::Indexed { .. });
        let (w, h) = (img.width as usize, img.height as usize);
        // To eight bits, palette indices as they are.
        let shift: Vec<(u32, f32)> = img
            .channels
            .iter()
            .map(|c| {
                let max = (1u32 << c.bits) - 1;
                (max, if indexed { 1.0 } else { 255.0 / max as f32 })
            })
            .collect();
        let get = |i: usize| match &img.samples {
            Samples::U8(v) => u32::from(v[i]),
            Samples::U16(v) => u32::from(v[i]),
        };
        let mut out = Vec::with_capacity(w * h * take);
        let plain = shift[..take].iter().all(|s| s.1 == 1.0);
        match &img.samples {
            Samples::U8(v) if plain && take == n => out.extend_from_slice(v),
            Samples::U8(v) if plain => {
                out.extend(v.chunks_exact(n).flat_map(|p| p[..take].iter().copied()));
            }
            _ => {
                for p in 0..w * h {
                    for (c, s) in shift[..take].iter().enumerate() {
                        out.push((get(p * n + c) as f32 * s.1 + 0.5).min(255.0) as u8);
                    }
                }
            }
        }
        let smask_in_data = self.doc.int(&self.stream.dict, b"SMaskInData").unwrap_or(0);
        let alpha = img
            .opacity
            .filter(|_| smask_in_data > 0 || matches!(self.mask, MaskKind::None))
            .filter(|_| smask_in_data > 0)
            .map(|o| Plate {
                w,
                h,
                channels: 1,
                data: (0..w * h)
                    .map(|p| (get(p * n + o.channel) as f32 * shift[o.channel].1 + 0.5) as u8)
                    .collect(),
            });
        Some(Opened {
            rows: Rows {
                w,
                h,
                comps: take,
                bits: 8,
                stride: w * take,
                from: From::Whole(out, 0),
            },
            space,
            alpha,
        })
    }
}

/// Decodes fax data. With `whole`, only if every row is there and right.
pub(crate) fn fax(
    doc: &Document,
    data: &[u8],
    parms: Option<&Arc<Dict>>,
    size: [usize; 2],
    whole: bool,
) -> Option<Vec<u8>> {
    let int = |k: &[u8], default: i64| parms.and_then(|p| doc.int(p, k)).unwrap_or(default);
    let flag = |k: &[u8], default: bool| match parms.map(|p| doc.get(p, k)) {
        Some(Obj::Bool(b)) => b,
        _ => default,
    };
    let columns = int(b"Columns", 1728).clamp(1, SIDE_MAX) as u32;
    let k = int(b"K", 0).clamp(-1, 1 << 20) as i32;
    let black_is_1 = flag(b"BlackIs1", false);
    let align = flag(b"EncodedByteAlign", false);
    let stride = columns.div_ceil(8) as usize;
    let rows = size[1] as u32;
    let mut out = if k < 0 && !align {
        let r = pdfc_ccitt::decode_mmr_rows(data, columns, rows, DECODED_BYTES_MAX).ok()?;
        if whole && r.rows < rows {
            return None;
        }
        let mut v = r.samples;
        if !black_is_1 {
            for b in &mut v {
                *b = !*b;
            }
        }
        v
    } else {
        let p = pdfc_ccitt::Params {
            k,
            columns,
            rows: int(b"Rows", 0).max(0) as u32,
            end_of_line: flag(b"EndOfLine", false),
            encoded_byte_align: align,
            end_of_block: flag(b"EndOfBlock", true),
            black_is_1,
        };
        if whole {
            let decode = |eol: bool, eob: bool| {
                let q = pdfc_ccitt::Params {
                    end_of_line: eol,
                    end_of_block: eob,
                    rows: if eob { p.rows } else { rows },
                    ..p
                };
                pdfc_ccitt::decode(data, columns, rows, q, DECODED_BYTES_MAX).ok()
            };
            // Files often lie about line ends and the end of the block.
            [false, true].iter().find_map(|&other| {
                let eol = p.end_of_line != other;
                decode(eol, p.end_of_block).or_else(|| decode(eol, !p.end_of_block))
            })?
        } else {
            let decode = |eol: bool| {
                let q = pdfc_ccitt::Params {
                    end_of_line: eol,
                    ..p
                };
                pdfc_ccitt::decode_rows(data, columns, rows, q, DECODED_BYTES_MAX).ok()
            };
            let first = decode(p.end_of_line)?;
            if first.rows == rows {
                first.samples
            } else {
                // Again without line ends, or with them.
                let other = decode(!p.end_of_line).filter(|o| o.rows > first.rows);
                other.unwrap_or(first).samples
            }
        }
    };
    // What is missing is white paper.
    let white = if black_is_1 { 0 } else { 0xff };
    let [w, h] = size;
    out.resize(stride * h, white);
    if columns as usize != w {
        let to = w.div_ceil(8);
        let mut v = Vec::with_capacity(to * h);
        for r in out.chunks_exact(stride) {
            v.extend_from_slice(&r[..to.min(stride)]);
            v.resize(v.len() + to.saturating_sub(stride), white);
        }
        out = v;
    }
    Some(out)
}

/// Renames the three components of an image to R, G and B, which says that
/// they are just that.
fn name_rgb(data: &mut [u8]) {
    let mut ids = [0u8; 3];
    let mut p = 2;
    while p + 4 <= data.len() {
        if data[p] != 0xff || matches!(data[p + 1], 0 | 0xff | 0xd0..=0xd7) {
            p += 1;
            continue;
        }
        let (mark, len) = (
            data[p + 1],
            usize::from(data[p + 2]) << 8 | usize::from(data[p + 3]),
        );
        // The component ids are three bytes apart in a frame header and two
        // in a scan header.
        let (first, step) = match mark {
            0xc4 | 0xc8 | 0xcc => (0, 0),
            0xc0..=0xcf => (p + 10, 3),
            0xda => (p + 5, 2),
            _ => (0, 0),
        };
        if step > 0 && p + 2 + len <= data.len() {
            let n = usize::from(data[first - 1]).min(3);
            for i in 0..n {
                let Some(id) = data.get_mut(first + i * step) else {
                    return;
                };
                if step == 3 {
                    ids[i] = *id;
                    *id = b"RGB"[i];
                } else if let Some(k) = ids.iter().position(|v| v == id) {
                    *id = b"RGB"[k];
                }
            }
        }
        p += 2 + len;
    }
}

fn jpeg(
    mut data: Vec<u8>,
    transform: Option<i64>,
    want: [usize; 2],
) -> Option<pdfc_jpeg::DecodedImage> {
    use pdfc_jpeg::{ColorSpace, DecodeOptions, Limits, OutputFormat, Scale};
    // Leading garbage before the image.
    let start = data
        .windows(2)
        .take(1 << 16)
        .position(|w| w == [0xff, 0xd8])?;
    data.drain(..start);
    let limits = Limits {
        max_pixels: 1 << 31,
        max_memory_bytes: DECODED_BYTES_MAX as u64,
        ..Limits::default()
    };
    let mut meta = pdfc_jpeg::read_metadata(&data, &limits).ok()?;
    // A JFIF header settles the colors: its images are YCC.
    let jfif = data[..data.len().min(32)]
        .windows(5)
        .any(|w| w == b"JFIF\0");
    let mut adobe = pdfc_jpeg::read_info(&data).ok()?.adobe_transform;
    if let (Some(t), None, false) = (transform, adobe, jfif) {
        // Say it the way the file itself could have.
        let t = match (t, meta.components) {
            (0, _) => 0,
            (_, 4) => 2,
            _ => 1,
        };
        let mark = [
            0xff, 0xee, 0, 14, b'A', b'd', b'o', b'b', b'e', 0, 100, 0, 0, 0, 0, t,
        ];
        data.splice(2..2, mark);
        adobe = Some(t);
    }
    if adobe == Some(0) && !jfif && meta.components == 3 {
        name_rgb(&mut data);
    }
    if adobe.is_some() {
        meta = pdfc_jpeg::read_metadata(&data, &limits).ok()?;
    }
    let format = match meta.color_space {
        ColorSpace::Gray => OutputFormat::Gray8,
        ColorSpace::YCbCr | ColorSpace::Rgb => OutputFormat::Rgb8,
        ColorSpace::Cmyk | ColorSpace::Ycck => OutputFormat::Cmyk8,
    };
    // Halve while the result keeps at least the pixels that show.
    let (w, h) = (usize::from(meta.width), usize::from(meta.height));
    let fits = |k: usize| w / k >= want[0] && h / k >= want[1];
    let scale = if fits(8) {
        Scale::Eighth
    } else if fits(4) {
        Scale::Quarter
    } else if fits(2) {
        Scale::Half
    } else {
        Scale::Full
    };
    let options = DecodeOptions {
        format,
        scale,
        limits,
        ..DecodeOptions::default()
    };
    let mut img = pdfc_jpeg::decode(&data, &options).ok()?;
    if meta.color_space == ColorSpace::Ycck {
        // YCC stands for the complement of the inks, as libjpeg has it.
        for p in img.pixels.chunks_exact_mut(4) {
            for v in &mut p[..3] {
                *v = 255 - *v;
            }
        }
    }
    Some(img)
}

// ------------------------------------------------------ color conversion

/// Colors a converter remembers; a power of two, as the slots are told by
/// the top bits of a product.
const MEMO_COLORS: usize = 4096;

/// Turns rows of samples into eight-bit gray or RGB, and opacity where a
/// color key or a stencil gives it.
#[derive(Clone)]
struct Converter {
    bits: u32,
    comps: usize,
    channels: usize,
    kind: Convert,
    key: Vec<[u32; 2]>,
    raw: Vec<u16>,
    space: Arc<Space>,
    decode: Vec<[f64; 2]>,
    memo: Vec<(u64, [u8; 3])>,
}
#[derive(Clone)]
enum Convert {
    /// One component through a table of gray or of colors.
    Gray(Box<[u8; 256]>),
    Table(Box<[[u8; 3]; 256]>),
    /// Three components as they are, or through a table for each.
    Rgb,
    RgbTable(Box<[[u8; 256]; 3]>),
    Cmyk(Arc<InkTables>),
    Any,
}

fn byte(v: f32) -> u8 {
    (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8
}

impl Converter {
    /// For samples that are gray or RGB bytes already.
    fn plain(channels: usize) -> Self {
        let mut t = Box::new([0u8; 256]);
        for (v, t) in t.iter_mut().enumerate() {
            *t = v as u8;
        }
        let gray = channels == 1;
        Self {
            bits: 8,
            comps: channels,
            channels,
            kind: if gray { Convert::Gray(t) } else { Convert::Rgb },
            key: Vec::new(),
            raw: Vec::new(),
            space: Arc::new(if gray { Space::Gray } else { Space::Rgb }),
            decode: Vec::new(),
            memo: Vec::new(),
        }
    }

    fn new(h: &Header, rows: &Rows<'_>, space: &Arc<Space>, key: &[[u32; 2]]) -> Self {
        let (bits, comps) = (rows.bits, rows.comps);
        // Sixteen-bit samples are cut to their high byte.
        let depth = bits.min(8);
        let max = f64::from((1u32 << depth) - 1);
        let default = space.default_decode(bits);
        let decode: Vec<[f64; 2]> = match &h.decode {
            Some(d) if d.len() >= comps => d[..comps].to_vec(),
            _ => default.clone(),
        };
        let at = |k: usize, v: usize| {
            let d = decode.get(k).copied().unwrap_or([0.0, 1.0]);
            d[0] + v as f64 / max * (d[1] - d[0])
        };
        let mut channels = 3;
        let kind = if h.stencil || (comps == 1 && matches!(**space, Space::Gray)) {
            channels = 1;
            let mut t = Box::new([0u8; 256]);
            for (v, t) in t.iter_mut().enumerate().take(1 << depth) {
                *t = byte(at(0, v) as f32);
            }
            Convert::Gray(t)
        } else if comps == 1 {
            let mut t = Box::new([[0u8; 3]; 256]);
            for (v, t) in t.iter_mut().enumerate().take(1 << depth) {
                *t = space.rgb(&[at(0, v)]).map(byte);
            }
            // Scans often name black and white in a roundabout way.
            if t[..1 << depth].iter().all(|c| c[0] == c[1] && c[0] == c[2]) {
                channels = 1;
                Convert::Gray(Box::new(t.map(|c| c[0])))
            } else {
                Convert::Table(t)
            }
        } else if matches!(**space, Space::Rgb) {
            if decode == default && depth == 8 {
                Convert::Rgb
            } else {
                let mut t = Box::new([[0u8; 256]; 3]);
                for (k, t) in t.iter_mut().enumerate() {
                    for (v, t) in t.iter_mut().enumerate().take(1 << depth) {
                        *t = byte(at(k, v) as f32);
                    }
                }
                Convert::RgbTable(t)
            }
        } else if matches!(**space, Space::Cmyk) && bits == 8 && comps == 4 {
            Convert::Cmyk(Arc::new(InkTables::new(|k, v| at(k, v) as f32)))
        } else {
            Convert::Any
        };
        Self {
            bits,
            comps,
            channels,
            kind,
            key: if key.len() >= comps {
                key[..comps].to_vec()
            } else {
                Vec::new()
            },
            raw: Vec::new(),
            space: space.clone(),
            decode,
            // Made when the first color is looked up: most images never do.
            memo: Vec::new(),
        }
    }

    // The two grays of single bits that need nothing else.
    fn two_tones(&self) -> Option<[f32; 2]> {
        match &self.kind {
            Convert::Gray(t) if self.bits == 1 && self.comps == 1 && self.key.is_empty() => {
                Some([t[0], t[1]].map(f32::from))
            }
            _ => None,
        }
    }

    // Whether rows come out as they go in.
    fn keeps_bytes(&self) -> bool {
        self.bits == 8
            && self.key.is_empty()
            && match &self.kind {
                Convert::Rgb => true,
                Convert::Gray(t) => t.iter().enumerate().all(|(i, v)| i == usize::from(*v)),
                _ => false,
            }
    }

    // Splits a packed row into samples, sixteen-bit ones cut to a byte.
    fn unpack(&mut self, row: &[u8], n: usize) {
        self.raw.clear();
        match self.bits {
            8 => self.raw.extend(row[..n].iter().map(|v| u16::from(*v))),
            16 => self
                .raw
                .extend(row.chunks_exact(2).take(n).map(|v| u16::from(v[0]))),
            b => {
                let mut acc = 0u32;
                let mut have = 0;
                let mut bytes = row.iter();
                let cut = b.saturating_sub(8);
                for _ in 0..n {
                    while have < b {
                        acc = acc << 8 | u32::from(bytes.next().copied().unwrap_or(0));
                        have += 8;
                    }
                    have -= b;
                    self.raw
                        .push(((acc >> have & ((1 << b) - 1)) >> cut) as u16);
                    acc &= (1 << have) - 1;
                }
            }
        }
    }

    /// Converts one row. `matte` holds the matte color and the opacity of
    /// each pixel. Opacity by color key goes to `alpha`.
    fn row(
        &mut self,
        row: &[u8],
        w: usize,
        matte: Option<(&[f64], &[u8])>,
        out: &mut Vec<u8>,
        alpha: &mut Vec<u8>,
    ) {
        out.clear();
        alpha.clear();
        if matte.is_none() && self.key.is_empty() {
            match &self.kind {
                Convert::Rgb if self.bits == 8 => {
                    out.extend_from_slice(&row[..w * 3]);
                    return;
                }
                Convert::Cmyk(t) => {
                    t.row(&row[..w * 4], out);
                    return;
                }
                Convert::Gray(t) if self.bits == 8 => {
                    out.extend(row[..w].iter().map(|v| t[*v as usize]));
                    return;
                }
                Convert::Table(t) if self.bits == 8 => {
                    out.resize(w * 3, 0);
                    for (o, v) in out.as_chunks_mut::<3>().0.iter_mut().zip(row) {
                        *o = t[*v as usize];
                    }
                    return;
                }
                Convert::Gray(t) if self.bits == 1 => {
                    let pair = [t[0], t[1]];
                    out.reserve(w + 8);
                    for b in &row[..w.div_ceil(8)] {
                        let b = *b;
                        out.extend_from_slice(&[
                            pair[(b >> 7) as usize],
                            pair[(b >> 6 & 1) as usize],
                            pair[(b >> 5 & 1) as usize],
                            pair[(b >> 4 & 1) as usize],
                            pair[(b >> 3 & 1) as usize],
                            pair[(b >> 2 & 1) as usize],
                            pair[(b >> 1 & 1) as usize],
                            pair[(b & 1) as usize],
                        ]);
                    }
                    out.truncate(w);
                    return;
                }
                _ => {}
            }
        }
        // The common matte: black, under plain colors.
        if let (Some((m, a)), Convert::Rgb, 8, true) =
            (matte, &self.kind, self.bits, self.key.is_empty())
            && m.iter().all(|v| *v == 0.0)
        {
            for (p, a) in row[..w * 3].chunks_exact(3).zip(a) {
                let k = if *a == 0 { 1.0 } else { 255.0 / f32::from(*a) };
                out.extend_from_slice(&[p[0], p[1], p[2]].map(|v| (f32::from(v) * k + 0.5) as u8));
            }
            return;
        }
        // Any other matte under plain colors.
        if let (Some((m, a)), Convert::Rgb, 8, true) =
            (matte, &self.kind, self.bits, self.key.is_empty())
            && m.len() >= 3
        {
            let m = [m[0], m[1], m[2]].map(|v| (v * 255.0) as f32);
            for (p, a) in row[..w * 3].chunks_exact(3).zip(a) {
                if *a == 255 || *a == 0 {
                    out.extend_from_slice(p);
                    continue;
                }
                let k = 255.0 / f32::from(*a);
                let c = [0, 1, 2]
                    .map(|i| (m[i] + (f32::from(p[i]) - m[i]) * k + 0.5).clamp(0.0, 255.0) as u8);
                out.extend_from_slice(&c);
            }
            return;
        }
        let n = w * self.comps;
        self.unpack(row, n);
        if !self.key.is_empty() {
            alpha.extend(self.raw.chunks_exact(self.comps).map(|p| {
                let hit = p.iter().zip(&self.key).all(|(v, k)| {
                    let (lo, hi) = if self.bits > 8 {
                        (k[0] >> (self.bits - 8), k[1] >> (self.bits - 8))
                    } else {
                        (k[0], k[1])
                    };
                    (lo..=hi).contains(&u32::from(*v))
                });
                if hit { 0 } else { 255 }
            }));
        }
        if let Some((matte, a)) = matte {
            let max = f64::from((1u32 << self.bits.min(8)) - 1);
            let mut c = [0.0; COMPONENTS_MAX];
            for (p, a) in self.raw.chunks_exact(self.comps).zip(a) {
                let a = f64::from(*a) / 255.0;
                for (k, v) in p.iter().enumerate() {
                    let d = self.decode.get(k).copied().unwrap_or([0.0, 1.0]);
                    let v = d[0] + f64::from(*v) / max * (d[1] - d[0]);
                    let m = matte.get(k).copied().unwrap_or(0.0);
                    c[k] = if a > 0.0 { m + (v - m) / a } else { v };
                }
                let rgb = self.space.rgb(&c[..self.comps]).map(byte);
                out.extend_from_slice(&rgb[..self.channels]);
            }
            return;
        }
        match &self.kind {
            Convert::Gray(t) => out.extend(self.raw.iter().map(|v| t[*v as usize])),
            Convert::Table(t) => {
                for v in &self.raw {
                    out.extend_from_slice(&t[*v as usize]);
                }
            }
            Convert::Rgb => out.extend(self.raw.iter().map(|v| *v as u8)),
            Convert::RgbTable(t) => {
                for p in self.raw.chunks_exact(3) {
                    out.extend_from_slice(&[
                        t[0][p[0] as usize],
                        t[1][p[1] as usize],
                        t[2][p[2] as usize],
                    ]);
                }
            }
            Convert::Any | Convert::Cmyk(_) => {
                let max = f64::from((1u32 << self.bits.min(8)) - 1);
                let mut c = [0.0; COMPONENTS_MAX];
                let small = self.comps <= 7;
                if small && self.memo.is_empty() {
                    self.memo = vec![(u64::MAX, [0; 3]); MEMO_COLORS];
                }
                for p in self.raw.chunks_exact(self.comps) {
                    let mut key = 0u64;
                    if small {
                        for v in p {
                            key = key << 8 | u64::from(*v);
                        }
                    }
                    let slot = (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 52) as usize;
                    if small && self.memo[slot].0 == key {
                        out.extend_from_slice(&self.memo[slot].1);
                        continue;
                    }
                    for (k, v) in p.iter().enumerate() {
                        let d = self.decode.get(k).copied().unwrap_or([0.0, 1.0]);
                        c[k] = d[0] + f64::from(*v) / max * (d[1] - d[0]);
                    }
                    let rgb = self.space.rgb(&c[..self.comps]).map(byte);
                    if small {
                        self.memo[slot] = (key, rgb);
                    }
                    out.extend_from_slice(&rgb);
                }
            }
        }
    }
}

// --------------------------------------------------------------- scaling

/// Which source pixels each target pixel averages, along one axis: the
/// first, how many, and where their weights start.
struct Spans {
    sources: Vec<(u32, u32, u32)>,
    weights: Vec<f32>,
    // Every target pixel takes just one from the source.
    single: bool,
    // When none takes more than two next to each other: the first and the
    // two weights.
    pairs: Vec<(u32, [f32; 2])>,
}

impl Spans {
    /// `src` pixels cover `[t0, t1]` of the target, from high to low when
    /// `t0 > t1`.
    fn new(src: usize, out: usize, [t0, t1]: [f64; 2]) -> Self {
        let mut spans = Vec::with_capacity(out);
        let mut weights: Vec<f32> = Vec::new();
        let k = src as f64 / (t1 - t0);
        let last = src - 1;
        for i in 0..out {
            let a = (i as f64 - t0) * k;
            let b = (i as f64 + 1.0 - t0) * k;
            let (a, b) = (a.min(b).max(0.0), a.max(b).min(src as f64));
            if !(b > a) {
                // Beyond the image: its nearest pixel.
                let at = if a >= src as f64 { last } else { 0 };
                spans.push((at as u32, 1, weights.len() as u32));
                weights.push(1.0);
                continue;
            }
            let first = (a as usize).min(last);
            let end = (b.ceil() as usize).clamp(first + 1, src);
            let start = weights.len();
            let mut total = 0.0;
            for j in first..end {
                let w = (b.min(j as f64 + 1.0) - a.max(j as f64)).max(0.0);
                total += w;
                weights.push(w as f32);
            }
            let k = if total > 0.0 { 1.0 / total as f32 } else { 0.0 };
            for w in &mut weights[start..] {
                *w *= k;
            }
            spans.push((first as u32, (end - first) as u32, start as u32));
        }
        let single = spans.iter().all(|s: &(u32, u32, u32)| s.1 == 1);
        let mut pairs = Vec::new();
        if !single && spans.iter().all(|s| s.1 <= 2) {
            pairs.extend(spans.iter().map(|&(first, len, at)| {
                let at = at as usize;
                let second = if len == 2 { weights[at + 1] } else { 0.0 };
                (first, [weights[at], second])
            }));
        }
        Self {
            sources: spans,
            weights,
            single,
            pairs,
        }
    }

    fn of(&self, i: usize) -> (usize, &[f32]) {
        let (first, len, at) = self.sources[i];
        (
            first as usize,
            &self.weights[at as usize..(at + len) as usize],
        )
    }
}

/// Averages the source pixels under each target pixel, row by row as they
/// come. The source covers `[t0, t1]` of the target on each axis, from high
/// to low when `t0 > t1`.
struct Scaler {
    channels: usize,
    out: [usize; 2],
    // For each target column, where its source columns start and weights.
    spans: Vec<(u32, u32, u32)>,
    weights: Vec<f32>,
    y: usize,
    // Target rows as a linear map of source rows.
    y0: f64,
    dy: f64,
    acc: Vec<f32>,
    line: Vec<f32>,
    sums: Vec<f32>,
}

impl Scaler {
    fn new(channels: usize, src: [usize; 2], out: [usize; 2], x: [f64; 2], y: [f64; 2]) -> Self {
        let Spans {
            sources: spans,
            weights,
            ..
        } = Spans::new(src[0], out[0], x);
        Self {
            channels,
            out,
            spans,
            weights,
            y: 0,
            y0: y[0],
            dy: (y[1] - y[0]) / src[1] as f64,
            acc: vec![0.0; out[0] * out[1] * channels],
            line: vec![0.0; out[0] * channels],
            sums: vec![0.0; out[1]],
        }
    }

    // The target rows the next source row reaches.
    fn reach(&self) -> (f64, f64) {
        let a = self.y0 + self.y as f64 * self.dy;
        let b = a + self.dy;
        (a.min(b), a.max(b))
    }

    /// Whether the next source row matters at all.
    fn wanted(&self) -> bool {
        let (a, b) = self.reach();
        b > 0.0 && a < self.out[1] as f64
    }

    fn skip(&mut self) {
        self.y += 1;
    }

    fn push(&mut self, row: &[u8]) {
        let (a, b) = self.reach();
        self.y += 1;
        let a = a.max(0.0);
        let b = b.min(self.out[1] as f64);
        if !(b > a) {
            return;
        }
        match self.channels {
            1 => self.squeeze::<1>(row),
            2 => self.squeeze::<2>(row),
            3 => self.squeeze::<3>(row),
            _ => self.squeeze::<4>(row),
        }
        let n = self.line.len();
        let mut j = a as usize;
        while (j as f64) < b && j < self.out[1] {
            let w = (b.min(j as f64 + 1.0) - a.max(j as f64)) as f32;
            if w > 0.0 {
                let first = self.sums[j] == 0.0;
                self.sums[j] += w;
                let row = self.acc[j * n..][..n].iter_mut().zip(&self.line);
                // Fresh memory is written without reading it.
                if first {
                    row.for_each(|(o, v)| *o = w * v);
                } else {
                    row.for_each(|(o, v)| *o += w * v);
                }
            }
            j += 1;
        }
    }

    fn squeeze<const C: usize>(&mut self, row: &[u8]) {
        for (o, &(first, len, at)) in self.line.chunks_exact_mut(C).zip(&self.spans) {
            let src = &row[first as usize * C..(first + len) as usize * C];
            if len == 1 {
                for (o, v) in o.iter_mut().zip(src) {
                    *o = f32::from(*v);
                }
                continue;
            }
            let w = &self.weights[at as usize..(at + len) as usize];
            let mut sum = [0.0f32; C];
            if len >= 8 {
                // All weights but the outer two are the same.
                let mut mid = [0u32; C];
                for p in src[C..src.len() - C].chunks_exact(C) {
                    for (m, v) in mid.iter_mut().zip(p) {
                        *m += u32::from(*v);
                    }
                }
                let (a, b) = (w[0], w[w.len() - 1]);
                let tail = &src[src.len() - C..];
                for c in 0..C {
                    sum[c] = mid[c] as f32 * w[1] + f32::from(src[c]) * a + f32::from(tail[c]) * b;
                }
            } else {
                for (p, w) in src.chunks_exact(C).zip(w) {
                    for c in 0..C {
                        sum[c] += f32::from(p[c]) * w;
                    }
                }
            }
            o.copy_from_slice(&sum);
        }
    }

    /// The averages, from 0 to 255. Rows nothing reached repeat a neighbour.
    fn finish(mut self) -> Vec<f32> {
        let n = self.line.len();
        let mut prev: Option<usize> = None;
        for j in 0..self.out[1] {
            let s = self.sums[j];
            if s > 0.0 {
                if s != 1.0 {
                    let k = 1.0 / s;
                    for v in &mut self.acc[j * n..][..n] {
                        *v *= k;
                    }
                }
                if prev.is_none() && j > 0 {
                    for i in 0..j {
                        self.acc.copy_within(j * n..(j + 1) * n, i * n);
                    }
                }
                prev = Some(j);
            } else if let Some(p) = prev {
                self.acc.copy_within(p * n..(p + 1) * n, j * n);
            }
        }
        self.acc
    }
}

// ------------------------------------------------- scaling when asked for

/// Decoded samples kept as they are: they are converted and scaled by the
/// threads that paint, each for its own rows.
struct Raw {
    // The first row there still is.
    start: usize,
    w: usize,
    // Rows there are samples for, and rows the image should have.
    have: usize,
    h: usize,
    stride: usize,
    data: Vec<u8>,
    convert: Converter,
    // For an image on its side, where its rows come from.
    columns: Option<Columns>,
}

/// Rows of a turned image gathered at once.
const TURNED_ROWS: usize = 64;

struct Columns {
    of: Arc<Raw>,
    strips: Vec<OnceLock<Vec<u8>>>,
}

impl Raw {
    /// The image with its columns as rows. They are gathered when they are
    /// asked for, by whoever paints them.
    fn turned(self: &Arc<Self>) -> Self {
        let n = self.convert.channels;
        let strips = self.w.div_ceil(TURNED_ROWS);
        // Single bits stay bits.
        let bits = self.have >= self.h && self.convert.two_tones().is_some();
        Self {
            start: 0,
            w: self.h,
            have: self.w,
            h: self.w,
            stride: if bits { self.h.div_ceil(8) } else { self.h * n },
            data: Vec::new(),
            convert: if bits {
                self.convert.clone()
            } else {
                Converter::plain(n)
            },
            columns: Some(Columns {
                of: self.clone(),
                strips: (0..strips).map(|_| OnceLock::new()).collect(),
            }),
        }
    }

    fn row(&self, i: usize) -> &[u8] {
        let i = i.min(self.have - 1);
        match &self.columns {
            None => &self.data[(i - self.start) * self.stride..][..self.stride],
            Some(c) => {
                let k = i / TURNED_ROWS;
                let strip = c.strips[k].get_or_init(|| {
                    if self.convert.bits == 1 {
                        c.bits(k, self.stride)
                    } else if self.convert.channels == 1 {
                        c.strip::<1>(k)
                    } else {
                        c.strip::<3>(k)
                    }
                });
                &strip[(i % TURNED_ROWS) * self.stride..][..self.stride]
            }
        }
    }
}

/// Eight rows of eight bits, the first ones highest, with rows and columns
/// swapped.
const fn turn_bits(mut v: u64) -> u64 {
    let t = (v ^ (v >> 7)) & 0x00AA_00AA_00AA_00AA;
    v ^= t ^ (t << 7);
    let t = (v ^ (v >> 14)) & 0x0000_CCCC_0000_CCCC;
    v ^= t ^ (t << 14);
    let t = (v ^ (v >> 28)) & 0x0000_0000_F0F0_F0F0;
    v ^ t ^ (t << 28)
}

impl Columns {
    // Some columns of an image of single bits as rows of bits.
    fn bits(&self, k: usize, stride: usize) -> Vec<u8> {
        let of = &*self.of;
        let from = k * TURNED_ROWS;
        let rows = TURNED_ROWS.min(of.w - from);
        let mut out = vec![0; rows.next_multiple_of(8) * stride];
        // Eight by eight at a time.
        for (i, out) in out.chunks_exact_mut(8 * stride).enumerate() {
            let at = from / 8 + i;
            for y in 0..stride {
                let mut b = [0u8; 8];
                for (j, b) in b.iter_mut().enumerate().take(of.h - y * 8) {
                    *b = of.row(y * 8 + j)[at];
                }
                let v = u64::from_be_bytes(b);
                if v == 0 {
                    continue;
                }
                for (j, b) in turn_bits(v).to_be_bytes().into_iter().enumerate() {
                    out[j * stride + y] = b;
                }
            }
        }
        out
    }

    // Some columns of the image as rows, with `N` bytes for a pixel.
    fn strip<const N: usize>(&self, k: usize) -> Vec<u8> {
        let of = &*self.of;
        let mut convert = of.convert.clone();
        let n = N;
        let from = k * TURNED_ROWS;
        let rows = TURNED_ROWS.min(of.w - from);
        // Whole bytes, since the first column is a multiple of eight.
        let bits = of.convert.comps * of.convert.bits as usize;
        let skip = from * bits / 8;
        let mut out = vec![255; rows * of.h * n];
        let (mut line, mut none) = (Vec::new(), Vec::new());
        for y in 0..of.have.min(of.h) {
            convert.row(
                &of.row(y)[skip..][..(rows * bits).div_ceil(8)],
                rows,
                None,
                &mut line,
                &mut none,
            );
            for (to, p) in out[y * n..]
                .chunks_mut(of.h * n)
                .zip(line.as_chunks::<N>().0)
            {
                if let Some(to) = to.first_chunk_mut::<N>() {
                    *to = *p;
                }
            }
        }
        out
    }
}

/// A decoded image and how it falls on the page.
struct Sampled {
    id: u64,
    bounds: Box4,
    raw: Arc<Raw>,
    x: Spans,
    y: Spans,
    opacity: Option<Box<Self>>,
    // A color the image was mixed with by its opacity, sample by sample.
    matte: Option<(Vec<f64>, Arc<Raw>)>,
    // The gray is how much does not show.
    opposite: bool,
}

/// What a thread remembers of the image it is painting.
pub(crate) struct Cursor {
    id: u64,
    convert: Converter,
    // The same for the opacity a matte needs.
    opacity: Option<Converter>,
    shown: Vec<u8>,
    line: Vec<u8>,
    top: Vec<u8>,
    none: Vec<u8>,
    sum: Vec<f32>,
    // The last source rows that were enlarged, and their numbers.
    wide: [(Option<usize>, Vec<f32>); 2],
    // Whole source rows added up: samples, or eight counts of bits at a time.
    mid: Vec<u16>,
    counts: Vec<u64>,
    // The last target row, when it came from this one source row.
    out: Vec<u8>,
    from: Option<usize>,
    row: Option<usize>,
}

/// Images a thread remembers.
const CURSORS_MAX: usize = 4;

impl Sampled {
    // Converts a source row into the cursor's line.
    fn source(&self, i: usize, c: &mut Cursor) {
        let raw = &*self.raw;
        let matte = match (&self.matte, &mut c.opacity) {
            (Some((m, a)), Some(conv)) => {
                conv.row(a.row(i), a.w, None, &mut c.shown, &mut c.none);
                Some((&m[..], &c.shown[..]))
            }
            _ => None,
        };
        c.convert
            .row(raw.row(i), raw.w, matte, &mut c.line, &mut c.none);
    }

    // Fills the cursor's target row from one or two source rows, each of
    // them made as wide as the target just once.
    fn enlarged(&self, first: usize, weights: &[f32], c: &mut Cursor) {
        for (k, _) in weights.iter().enumerate() {
            let i = (first + k).min(self.raw.have - 1);
            let side = i % 2;
            if c.wide[side].0 != Some(i) {
                self.source(i, c);
                c.wide[side].0 = Some(i);
                match self.raw.convert.channels {
                    1 => enlarge::<1>(&self.x, &c.line, &mut c.wide[side].1),
                    _ => enlarge::<3>(&self.x, &c.line, &mut c.wide[side].1),
                }
            }
        }
        let [a, b] = [first, first + 1].map(|i| &c.wide[i.min(self.raw.have - 1) % 2].1);
        if let [wa, wb] = *weights {
            for ((o, a), b) in c.out.iter_mut().zip(a).zip(b) {
                *o = blend::floor_byte(0.5 + a * wa + b * wb);
            }
        } else {
            for (o, a) in c.out.iter_mut().zip(a) {
                *o = blend::floor_byte(0.5 + a);
            }
        }
    }

    /// The pixels of target row `j`, gray or RGB.
    fn row<'c>(&self, j: usize, cursors: &'c mut Vec<Cursor>) -> (&'c [u8], usize) {
        let raw = &*self.raw;
        let at = match cursors.iter().position(|c| c.id == self.id) {
            Some(at) => at,
            None => {
                if cursors.len() >= CURSORS_MAX {
                    cursors.remove(0);
                }
                cursors.push(Cursor {
                    id: self.id,
                    convert: raw.convert.clone(),
                    opacity: self.matte.as_ref().map(|(_, a)| a.convert.clone()),
                    shown: Vec::new(),
                    line: Vec::new(),
                    top: Vec::new(),
                    none: Vec::new(),
                    sum: Vec::new(),
                    wide: Default::default(),
                    mid: Vec::new(),
                    counts: Vec::new(),
                    out: Vec::new(),
                    from: None,
                    row: None,
                });
                cursors.len() - 1
            }
        };
        let c = &mut cursors[at];
        let channels = raw.convert.channels;
        let (first, weights) = self.y.of(j);
        let one = (weights.len() == 1).then_some(first.min(raw.have - 1));
        if c.row == Some(j) || (one.is_some() && c.from == one) {
            return (&c.out, channels);
        }
        c.row = Some(j);
        c.from = one;
        c.out.resize(self.x.sources.len() * channels, 0);
        if !self.x.pairs.is_empty() && weights.len() <= 2 {
            self.enlarged(first, weights, c);
        } else if one.is_some() {
            self.source(first, c);
            match channels {
                1 => across::<1, _>(&self.x, &c.line, &mut c.out),
                _ => across::<3, _>(&self.x, &c.line, &mut c.out),
            }
        } else {
            if let Some(pair) = self.two_tones() {
                bits_down(raw, first, weights, pair, c);
            } else {
                self.down(first, weights, c);
            }
            match channels {
                1 => across_gray(&self.x, &c.sum, &mut c.out),
                _ => {
                    // Pixels are read four numbers at a time.
                    c.sum.push(0.0);
                    across_rgb(&self.x, &c.sum, &mut c.out);
                }
            }
        }
        (&c.out, channels)
    }
}

/// Makes a row larger: every target pixel mixes two source pixels at most.
fn enlarge<const C: usize>(x: &Spans, src: &[u8], out: &mut Vec<f32>) {
    out.resize(x.pairs.len() * C, 0.0);
    // Four numbers at once, since that takes one instruction. What is
    // written past a pixel, the next one overwrites.
    let mut done = x.pairs.len();
    for (i, &(first, w)) in x.pairs.iter().enumerate() {
        let near = src.get(first as usize * C..);
        let far = src.get((first as usize + 1) * C..);
        let near = near.and_then(<[u8]>::first_chunk::<4>);
        let far = far.and_then(<[u8]>::first_chunk::<4>);
        let o = out.get_mut(i * C..);
        let o = o.and_then(<[f32]>::first_chunk_mut::<4>);
        let (Some(a), Some(b), Some(o)) = (near, far, o) else {
            done = i;
            break;
        };
        *o = std::array::from_fn(|c| f32::from(a[c]) * w[0] + f32::from(b[c]) * w[1]);
    }
    // The last ones have no room for that.
    let last = src.len() / C - 1;
    for (o, &(first, w)) in out[done * C..].chunks_exact_mut(C).zip(&x.pairs[done..]) {
        let at = [first as usize, (first as usize + 1).min(last)].map(|i| i * C);
        for (c, o) in o.iter_mut().enumerate() {
            *o = f32::from(src[at[0] + c]) * w[0] + f32::from(src[at[1] + c]) * w[1];
        }
    }
}

impl Sampled {
    // The two grays of an image of single bits that needs nothing else.
    fn two_tones(&self) -> Option<[f32; 2]> {
        self.raw
            .convert
            .two_tones()
            .filter(|_| self.matte.is_none())
    }

    // Averages source rows into the cursor's sum. All rows but the outer two
    // weigh the same, so those are added up as whole numbers.
    fn down(&self, first: usize, weights: &[f32], c: &mut Cursor) {
        let raw = &*self.raw;
        let n = raw.w * raw.convert.channels;
        let direct = self.matte.is_none() && raw.convert.keeps_bytes();
        let last = weights.len() - 1;
        let mut line = std::mem::take(&mut c.line);
        let mut top = std::mem::take(&mut c.top);
        let mut mid = std::mem::take(&mut c.mid);
        let source = |i: usize, c: &mut Cursor, line: &mut Vec<u8>| {
            std::mem::swap(line, &mut c.line);
            self.source(first + i, c);
            std::mem::swap(line, &mut c.line);
        };
        macro_rules! row {
            ($i:expr, $line:ident) => {
                if direct {
                    &raw.row(first + $i)[..n]
                } else {
                    source($i, c, &mut $line);
                    &$line[..n]
                }
            };
        }
        let mut sum = std::mem::take(&mut c.sum);
        sum.clear();
        // The first few rows between the outer ones go together with those.
        let end = last.min(1 + ROWS_ADDED_MAX);
        add_rows(&mut mid, 1, end, |i, mid, fresh| {
            add_row(mid, row!(i, line), fresh);
        });
        {
            let (kt, kb, k) = (weights[0], weights[last], weights[last.min(1)]);
            let top = row!(0, top);
            let bottom = row!(last, line);
            let rows = top.iter().zip(bottom);
            if end > 1 {
                sum.extend(rows.zip(&mid).map(|((t, b), m)| {
                    f32::from(*t) * kt + f32::from(*b) * kb + f32::from(*m) * k
                }));
            } else {
                sum.extend(rows.map(|(t, b)| f32::from(*t) * kt + f32::from(*b) * kb));
            }
        }
        let mut at = end;
        while at < last {
            let end = last.min(at + ROWS_ADDED_MAX);
            add_rows(&mut mid, at, end, |i, mid, fresh| {
                add_row(mid, row!(i, line), fresh);
            });
            for (s, v) in sum.iter_mut().zip(&mid) {
                *s += f32::from(*v) * weights[1];
            }
            at = end;
        }
        (c.line, c.top, c.mid, c.sum) = (line, top, mid, sum);
    }
}

fn add_rows(
    mid: &mut Vec<u16>,
    from: usize,
    to: usize,
    mut add: impl FnMut(usize, &mut Vec<u16>, bool),
) {
    for i in from..to {
        add(i, mid, i == from);
    }
}

// Adds a row to a sum, or begins one with it.
fn add_row(mid: &mut Vec<u16>, line: &[u8], fresh: bool) {
    if fresh {
        mid.clear();
        mid.extend(line.iter().map(|v| u16::from(*v)));
    } else {
        for (s, v) in mid.iter_mut().zip(line) {
            *s += u16::from(*v);
        }
    }
}

/// Rows of bytes, or of single bits, whose sum a number of 16 bits, or a
/// byte, holds.
const ROWS_ADDED_MAX: usize = 255;

/// The bits of a byte as bytes of a number, the first pixel lowest.
static SPREAD: [u64; 256] = {
    let mut t = [0u64; 256];
    let mut v = 0;
    while v < 256 {
        let mut k = 0;
        while k < 8 {
            t[v] |= ((v as u64 >> (7 - k)) & 1) << (8 * k);
            k += 1;
        }
        v += 1;
    }
    t
};

// Averages source rows of single bits into the cursor's sum.
fn bits_down(raw: &Raw, first: usize, weights: &[f32], [zero, one]: [f32; 2], c: &mut Cursor) {
    let bytes = raw.w.div_ceil(8);
    let last = weights.len() - 1;
    c.sum.clear();
    c.sum.resize(bytes * 8, zero);
    let mut add = |counts: &mut dyn Iterator<Item = u64>, k: f32| {
        let k = k * (one - zero);
        for (sum, n) in c.sum.chunks_exact_mut(8).zip(counts) {
            // Paper, mostly.
            if n != 0 {
                for (s, n) in sum.iter_mut().zip(n.to_le_bytes()) {
                    *s += f32::from(n) * k;
                }
            }
        }
    };
    for i in [0, last] {
        let row = &raw.row(first + i)[..bytes];
        add(&mut row.iter().map(|b| SPREAD[*b as usize]), weights[i]);
    }
    let mut at = 1;
    while at < last {
        let end = last.min(at + ROWS_ADDED_MAX);
        c.counts.clear();
        c.counts.resize(bytes, 0);
        for i in at..end {
            for (n, b) in c.counts.iter_mut().zip(raw.row(first + i)) {
                *n += SPREAD[*b as usize];
            }
        }
        add(&mut c.counts.iter().copied(), weights[1]);
        at = end;
    }
    c.sum.truncate(raw.w);
}

/// Averages along a row.
fn across<const C: usize, T: Copy + Into<f32>>(x: &Spans, src: &[T], out: &mut [u8]) {
    if x.single {
        for (o, &(first, _, _)) in out.chunks_exact_mut(C).zip(&x.sources) {
            let first = first as usize * C;
            for (o, v) in o.iter_mut().zip(&src[first..first + C]) {
                let v: f32 = (*v).into();
                *o = blend::floor_byte(v + 0.5);
            }
        }
        return;
    }
    // Four numbers at once, since that takes one instruction. What is
    // written past a pixel, the next one overwrites; the last ones have no
    // room for that.
    let mut done = 0;
    for &(first, len, at) in &x.sources {
        let last = (first + len) as usize * C;
        let o = out.get_mut(done * C..);
        let (Some(o), true) = (
            o.and_then(<[u8]>::first_chunk_mut::<4>),
            last + 4 <= src.len(),
        ) else {
            break;
        };
        let w = &x.weights[at as usize..(at + len) as usize];
        let mut sum = [0.5f32; 4];
        for (i, w) in w.iter().enumerate() {
            if let Some(p) = src[(first as usize + i) * C..].first_chunk::<4>() {
                for (s, p) in sum.iter_mut().zip(p) {
                    *s += (*p).into() * w;
                }
            }
        }
        *o = sum.map(blend::floor_byte);
        done += 1;
    }
    let out = out[done * C..].chunks_exact_mut(C);
    for (o, &(first, len, at)) in out.zip(&x.sources[done..]) {
        let p = &src[first as usize * C..(first + len) as usize * C];
        let w = &x.weights[at as usize..(at + len) as usize];
        let mut sum = [0.5f32; C];
        for (p, w) in p.chunks_exact(C).zip(w) {
            for c in 0..C {
                sum[c] += p[c].into() * w;
            }
        }
        for (o, s) in o.iter_mut().zip(sum) {
            *o = blend::floor_byte(s);
        }
    }
}

/// The same for averages of rows. Between the outer pixels of a target pixel
/// all weigh the same.
fn across_gray(x: &Spans, src: &[f32], out: &mut [u8]) {
    if x.single {
        return across::<1, _>(x, src, out);
    }
    for (o, &(first, len, at)) in out.iter_mut().zip(&x.sources) {
        let p = &src[first as usize..(first + len) as usize];
        let w = &x.weights[at as usize..];
        let sum = match p {
            [v] => *v,
            [a, mid @ .., b] => {
                let ends = a * w[0] + b * w[p.len() - 1];
                if mid.is_empty() {
                    ends
                } else {
                    let (fours, rest) = mid.as_chunks::<4>();
                    let mut s = [0.0f32; 4];
                    for f in fours {
                        for (s, v) in s.iter_mut().zip(f) {
                            *s += v;
                        }
                    }
                    let s = s[0] + s[1] + s[2] + s[3] + rest.iter().sum::<f32>();
                    ends + s * w[1]
                }
            }
            [] => 0.0,
        };
        *o = blend::floor_byte(sum + 0.5);
    }
}

/// For colors, with one more number at the end of `src`.
fn across_rgb(x: &Spans, src: &[f32], out: &mut [u8]) {
    if x.single {
        return across::<3, _>(x, src, out);
    }
    for (o, &(first, len, at)) in out.as_chunks_mut::<3>().0.iter_mut().zip(&x.sources) {
        let (first, len) = (first as usize, len as usize);
        let p = &src[first * 3..=(first + len) * 3];
        let mut sum = [0.5f32; 4];
        if len == 1 {
            for (s, v) in sum.iter_mut().zip(p) {
                *s += v;
            }
        } else {
            let w = &x.weights[at as usize..][..len];
            for (p, w) in p.windows(4).step_by(3).zip(w) {
                for c in 0..4 {
                    sum[c] += p[c] * w;
                }
            }
        }
        *o = [sum[0], sum[1], sum[2]].map(blend::floor_byte);
    }
}

impl Image {
    fn raw(&self, want: [usize; 2]) -> Option<Arc<Raw>> {
        self.raw
            .get_or_init(|| self.gather(self.open(want)?))
            .clone()
    }

    fn gather(&self, mut o: Opened<'_>) -> Option<Arc<Raw>> {
        if o.alpha.is_some() {
            return None;
        }
        let convert = Converter::new(&self.header, &o.rows, &o.space, &[]);
        let (w, h, stride) = (o.rows.w, o.rows.h, o.rows.stride);
        let size = stride.checked_mul(h)?;
        if size == 0 {
            return None;
        }
        let mut data = match &mut o.rows.from {
            From::Whole(data, _) => std::mem::take(data),
            From::Pipe(pipe, buf, _) => {
                let mut data = std::mem::take(buf);
                data.reserve(size.min(RAW_BYTES_MAX));
                while data.len() < size && pipe.pull(&mut data) > 0 {}
                data
            }
        };
        data.truncate(size);
        // A last row cut short is filled up.
        let have = data.len().div_ceil(stride);
        data.resize(have * stride, 0);
        (have > 0).then(|| {
            Arc::new(Raw {
                start: 0,
                w,
                have,
                h,
                stride,
                data,
                convert,
                columns: None,
            })
        })
    }

    /// The image already scaled, made while it is decoded: for one much
    /// larger than its place, whose samples need not all be kept.
    fn squeezed(&self, o: Opened<'_>, bounds: Box4, x: Spans, y: Spans) -> Option<Sampled> {
        let convert = Converter::new(&self.header, &o.rows, &o.space, &[]);
        let Opened { rows, .. } = o;
        let size = (rows.w, rows.h, rows.stride);
        let From::Pipe(mut pipe, data, _) = rows.from else {
            return None;
        };
        // One thread decodes while this one scales.
        std::thread::scope(|scope| {
            let (hand, handed) = std::sync::mpsc::sync_channel::<Vec<u8>>(HANDED_AHEAD);
            let (give_back, used) = std::sync::mpsc::channel::<Vec<u8>>();
            scope.spawn(move || {
                loop {
                    let mut part = used.try_recv().unwrap_or_default();
                    part.clear();
                    while part.len() < HANDED_BYTES && pipe.pull(&mut part) > 0 {}
                    if part.is_empty() || hand.send(part).is_err() {
                        return;
                    }
                }
            });
            let mut pull = |data: &mut Vec<u8>| {
                let Ok(part) = handed.recv() else {
                    return false;
                };
                data.extend_from_slice(&part);
                // The other thread may be done already.
                let _ = give_back.send(part);
                true
            };
            Self::scaled(convert, size, data, &mut pull, bounds, x, y)
        })
    }

    // Scales an image whose bytes `pull` appends, until it returns `false`.
    fn scaled(
        convert: Converter,
        (w, h, stride): (usize, usize, usize),
        data: Vec<u8>,
        pull: &mut dyn FnMut(&mut Vec<u8>) -> bool,
        bounds: Box4,
        x: Spans,
        y: Spans,
    ) -> Option<Sampled> {
        let channels = convert.channels;
        let (across, down) = (x.sources.len(), y.sources.len());
        let mut s = Sampled {
            matte: None,
            id: crate::list::fresh_id(),
            bounds,
            x,
            y,
            raw: Arc::new(Raw {
                start: 0,
                w,
                have: 0,
                h,
                stride,
                data,
                convert,
                columns: None,
            }),
            opacity: None,
            opposite: false,
        };
        let line = across * channels;
        let mut out = vec![0; line * down];
        let mut cursors = Vec::new();
        let up = s.y.sources.first()?.0 <= s.y.sources.last()?.0;
        for k in 0..down {
            let j = if up { k } else { down - 1 - k };
            let (first, weights) = s.y.of(j);
            let end = first + weights.len();
            let raw = Arc::get_mut(&mut s.raw)?;
            while raw.have < end && raw.have < h {
                // What is above is not needed again, but the last row is kept
                // in case nothing follows it.
                let used = first.min(raw.have.saturating_sub(1)) - raw.start;
                if used * stride >= WINDOW_BYTES {
                    raw.data.drain(..used * stride);
                    raw.start += used;
                }
                let more = pull(&mut raw.data);
                if !more {
                    // A last row cut short is filled up.
                    let rows = raw.data.len().div_ceil(stride);
                    raw.data.resize(rows * stride, 0);
                }
                raw.have = (raw.start + raw.data.len() / stride).min(h);
                if !more {
                    break;
                }
            }
            if raw.have == 0 {
                return None;
            }
            // After the end of the data there is only the last row.
            let (pixels, _) = s.row(j, &mut cursors);
            out[j * line..][..line].copy_from_slice(pixels);
        }
        let [x, y] = [across, down].map(|n| Spans::new(n, n, [0.0, n as f64]));
        Some(Sampled {
            id: crate::list::fresh_id(),
            x,
            y,
            raw: Arc::new(Raw {
                start: 0,
                w: across,
                have: down,
                h: down,
                stride: line,
                data: out,
                convert: Converter::plain(channels),
                columns: None,
            }),
            ..s
        })
    }

    /// The image as threads can scale it for themselves, unless it is one
    /// that has to be read from end to end.
    fn sampled(
        &self,
        want: [usize; 2],
        bounds: Box4,
        u: [f64; 2],
        v: [f64; 2],
        swap: bool,
    ) -> Option<Sampled> {
        let h = &self.header;
        if (h.w * h.comps() * h.bits as usize)
            .div_ceil(8)
            .checked_mul(h.h)?
            > RAW_BYTES_MAX
        {
            return None;
        }
        let mut matte = None;
        let opacity = match &self.mask {
            MaskKind::None => None,
            MaskKind::Soft(m, color) => {
                if let Some(c) = color
                    && !swap
                    && (m.header.w, m.header.h) == (h.w, h.h)
                {
                    matte = Some((c.clone(), m.raw([usize::MAX; 2])?));
                }
                Some((m, false))
            }
            MaskKind::Stencil(m) => Some((m, true)),
            MaskKind::Key(_) => return None,
        };
        let want = if matte.is_some() {
            [usize::MAX; 2]
        } else {
            want
        };
        let opacity = match opacity {
            None => None,
            Some((m, opposite)) => Some(Box::new(Sampled {
                opposite,
                ..m.sampled(want, bounds, u, v, swap)?
            })),
        };
        let shared = self.shared.load(std::sync::atomic::Ordering::Relaxed);
        let want = if shared { [usize::MAX; 2] } else { want };
        let raw = if let Some(raw) = self.raw.get() {
            raw.clone()?
        } else {
            let o = self.open(want)?;
            let out = [bounds[2] - bounds[0], bounds[3] - bounds[1]].map(|v| v as usize);
            if !shared
                && !swap
                && matte.is_none()
                && o.alpha.is_none()
                && matches!(o.rows.from, From::Pipe(..))
                && o.rows.stride.saturating_mul(o.rows.h) >= SQUEEZED_BYTES_MIN
                && (v[1] - v[0]).abs() * SQUEEZED_TIMES_MIN <= o.rows.h as f64
            {
                let x = Spans::new(o.rows.w, out[0], u);
                let y = Spans::new(o.rows.h, out[1], v);
                let s = self.squeezed(o, bounds, x, y)?;
                return Some(Sampled { opacity, ..s });
            }
            self.raw.get_or_init(|| self.gather(o)).clone()?
        };
        let raw = if swap { Arc::new(raw.turned()) } else { raw };
        if matte
            .as_ref()
            .is_some_and(|(_, a)| (a.w, a.h) != (raw.w, raw.h) || a.convert.channels != 1)
        {
            matte = None;
        }
        Some(Sampled {
            matte,
            id: crate::list::fresh_id(),
            bounds,
            x: Spans::new(raw.w, (bounds[2] - bounds[0]) as usize, u),
            y: Spans::new(raw.h, (bounds[3] - bounds[1]) as usize, v),
            raw,
            opacity,
            opposite: false,
        })
    }
}

impl Header {
    fn comps(&self) -> usize {
        self.space.as_ref().map_or(1, |s| s.comps()).max(1)
    }
}

// ------------------------------------------------------------- the shader

enum Made {
    Canvas(Canvas),
    Sampled(Sampled),
    Turned(Turned),
}

/// Color and opacity ready to be copied: from 0 to 255.
struct Canvas {
    bounds: Box4,
    channels: usize,
    color: Vec<f32>,
    // Whether the color was multiplied by `alpha` while averaging.
    keyed: bool,
    alpha: Option<Vec<f32>>,
}

/// An image placed on the page.
pub(crate) struct Placed {
    image: Arc<Image>,
    matrix: Matrix,
    // The pixels it can be seen at.
    view: Box4,
    // For stencils: what is painted through them.
    paint: Option<Paint>,
    canvas: OnceLock<Option<Made>>,
}

impl Placed {
    pub(crate) fn new(image: Arc<Image>, matrix: Matrix, view: Box4, paint: Option<Paint>) -> Self {
        Self {
            image,
            matrix,
            view,
            paint,
            canvas: OnceLock::new(),
        }
    }

    /// The pixels an upright image fills, whole ones only; `None` for one
    /// that is turned.
    pub(crate) fn snapped(m: &Matrix, exact: bool) -> Option<[f64; 4]> {
        if !m.is_rectilinear() {
            return None;
        }
        let b = m.bounds([0.0, 0.0, 1.0, 1.0]);
        // A sliver outside the pixel grid does not take a pixel of its own.
        let near = |lo: f64, hi: f64| {
            // A stencil, or a huge image, ends where it ends, unless it is so thin that it
            // could fade away: those are the rules of a table.
            if exact && hi - lo >= 1.0 {
                return (lo, hi);
            }
            let (a, b) = ((lo + 0.001).floor(), (hi - 0.001).ceil());
            if b > a { (a, b) } else { (lo, hi) }
        };
        let (x0, x1) = near(b[0], b[2]);
        let (y0, y1) = near(b[1], b[3]);
        Some([x0, y0, x1, y1])
    }

    fn make(&self) -> Option<Made> {
        if let Some(r) = Self::snapped(&self.matrix, self.image.is_precise()) {
            return self.upright(r);
        }
        self.turned().map(Made::Turned)
    }

    fn upright(&self, r: [f64; 4]) -> Option<Made> {
        let m = &self.matrix.0;
        let bounds = outward(r, self.view);
        if hollow(bounds) {
            return None;
        }
        let out = [
            (bounds[2] - bounds[0]) as usize,
            (bounds[3] - bounds[1]) as usize,
        ];
        let swap = m[0] == 0.0 && m[3] == 0.0;
        // Where the image's left and right, top and bottom fall. Its first
        // row is at the top, where y is 1.
        let rel = |v: f64, k: usize| v - f64::from(bounds[k]);
        let (left, right, top, bottom) = if swap {
            (m[1] >= 0.0, 1, m[2] >= 0.0, 0)
        } else {
            (m[0] >= 0.0, 0, m[3] >= 0.0, 1)
        };
        let ends = |up: bool, k: usize| {
            let (a, b) = (rel(r[k], k), rel(r[k + 2], k));
            if up { [a, b] } else { [b, a] }
        };
        let u = ends(left, right);
        let v = ends(!top, bottom);
        let span = |k: usize| (r[k + 2] - r[k]).max(1.0) as usize;
        let want = if swap {
            [span(1), span(0)]
        } else {
            [span(0), span(1)]
        };
        let size = if swap { [out[1], out[0]] } else { out };
        // Turned by a quarter, its columns are the rows of the page.
        let (tu, tv) = if swap { (v, u) } else { (u, v) };
        if let Some(s) = self.image.sampled(want, bounds, tu, tv, swap) {
            return Some(Made::Sampled(s));
        }
        let mut c = self.image.fitted(want, size, u, v)?;
        if swap {
            c.color = transpose(&c.color, size, c.channels);
            c.alpha = c.alpha.map(|a| transpose(&a, size, 1));
        }
        c.bounds = bounds;
        Some(Made::Canvas(c))
    }

    fn turned(&self) -> Option<Turned> {
        let m = &self.matrix.0;
        let bounds = outward(self.matrix.bounds([0.0, 0.0, 1.0, 1.0]), self.view);
        if hollow(bounds) {
            return None;
        }
        let inv = self.matrix.invert()?;
        let want = [
            m[0].hypot(m[1]).max(1.0) as usize,
            m[2].hypot(m[3]).max(1.0) as usize,
        ];
        // Shrink the image upright to one or two samples per pixel first.
        let img = &self.image;
        let [w, h] = img.size(want)?;
        let near = |i: &Image| {
            let p = i.whole_plate(want)?;
            let by = [(p.w / want[0]).max(1), (p.h / want[1]).max(1)];
            Some(p.reduced(by))
        };
        let plain = w * h <= KEPT_PIXELS_MAX as usize;
        let (color, alpha, keyed) = match &img.mask {
            MaskKind::None if plain => (near(img)?, None, false),
            MaskKind::Soft(m, None) if plain => {
                (near(img)?, near(m).filter(|m| m.channels == 1), false)
            }
            _ => {
                let fine = |n: usize, want: usize| {
                    if n > want.saturating_mul(2) {
                        (want * 2).clamp(1, 1 << 13)
                    } else {
                        n
                    }
                };
                let (w, h) = (fine(w, want[0]), fine(h, want[1]));
                if w.checked_mul(h)? > 1 << 28 {
                    return None;
                }
                let c = img.fitted([w, h], [w, h], [0.0, w as f64], [0.0, h as f64])?;
                let plate = |v: Vec<f32>, channels: usize| {
                    Arc::new(Plate {
                        w,
                        h,
                        channels,
                        data: v.iter().map(|v| (v + 0.5) as u8).collect(),
                    })
                };
                (
                    plate(c.color, c.channels),
                    c.alpha.map(|a| plate(a, 1)),
                    c.keyed,
                )
            }
        };
        Some(Turned {
            // From pixels to samples, whose first row is at the top.
            back: inv.then(&Matrix([
                color.w as f64,
                0.0,
                0.0,
                -(color.h as f64),
                0.0,
                color.h as f64,
            ])),
            color,
            alpha,
            keyed,
        })
    }
}

/// An image that does not lie straight on the page.
struct Turned {
    back: Matrix,
    color: Arc<Plate>,
    alpha: Option<Arc<Plate>>,
    // The color was multiplied by the opacity already.
    keyed: bool,
}

impl Turned {
    fn row(&self, x: f64, y: f64, cov: &[f32], out: &mut [Px]) {
        // More samples along a side where a pixel covers more of the image.
        let m = &self.back.0;
        let step = m.iter().take(4).fold(0.0f64, |a, v| a.max(v.abs()));
        match (self.color.channels, step <= 1.25) {
            (1, true) => self.fill::<1, 2>(x, y, cov, out),
            (1, false) => self.fill::<1, 3>(x, y, cov, out),
            (_, true) => self.fill::<3, 2>(x, y, cov, out),
            (_, false) => self.fill::<3, 3>(x, y, cov, out),
        }
    }

    // Pixels whose samples all lie well inside a color image, which are nearly
    // all, in whole numbers. Returns which those are.
    fn inside(&self, x: f64, y: f64, offset: &[[f32; 2]], out: &mut [Px]) -> Range<usize> {
        // Bits behind the point.
        const FINE: u32 = 32;
        // Two bytes of a pixel at a time, sixteen bits apart.
        const PAIR: u32 = 0x00FF_00FF;
        let m = &self.back.0;
        let start = self.back.apply([x, y]);
        let mut range = [0.0, out.len() as f64];
        for (k, size) in [self.color.w, self.color.h].into_iter().enumerate() {
            let far =
                |pick: fn(f32, f32) -> f32| offset.iter().map(|o| o[k]).fold(offset[0][k], pick);
            // A sample away from the rim, so that rounding does not matter.
            let low = 1.0 - start[k] - f64::from(far(f32::min));
            let high = size as f64 - 1.0 - start[k] - f64::from(far(f32::max));
            let step = m[k];
            let (from, to) = if step.abs() < 1e-9 {
                if low > 0.0 || high < 0.0 {
                    return 0..0;
                }
                continue;
            } else if step > 0.0 {
                (low / step, high / step)
            } else {
                (high / step, low / step)
            };
            range = [range[0].max(from.ceil()), range[1].min(to.floor())];
        }
        if range[0] >= range[1] {
            return 0..0;
        }
        let range = range[0] as usize..range[1] as usize;
        let fixed = |v: f64| (v * (1u64 << FINE) as f64) as i64;
        let step = [fixed(m[0]), fixed(m[1])];
        let first = self.back.apply([x + range.start as f64, y]);
        let mut at = [fixed(first[0]), fixed(first[1])];
        let mut each = [[0i64; 2]; 9];
        let each = &mut each[..offset.len()];
        for (e, o) in each.iter_mut().zip(offset) {
            *e = [fixed(f64::from(o[0])), fixed(f64::from(o[1]))];
        }
        let k = 1.0 / (255.0 * offset.len() as f32);
        let (data, w) = (&self.color.data[..], self.color.w);
        for (i, o) in out[range.clone()].iter_mut().enumerate() {
            let (mut even, mut odd) = (0, 0);
            for [dx, dy] in &*each {
                let (u, v) = ((at[0] + dx) >> FINE, (at[1] + dy) >> FINE);
                let px = data
                    .get((v as usize * w + u as usize) * 3..)
                    .and_then(|p| p.first_chunk());
                let Some(px) = px else {
                    return range.start..range.start + i;
                };
                let px = u32::from_le_bytes(*px);
                even += px & PAIR;
                odd += px >> 8 & PAIR;
            }
            *o = [even & 0xFFFF, odd & 0xFFFF, even >> 16, 0].map(|v| v as f32 * k);
            o[3] = 1.0;
            at = [at[0] + step[0], at[1] + step[1]];
        }
        range
    }

    fn fill<const C: usize, const S: usize>(&self, x: f64, y: f64, cov: &[f32], out: &mut [Px]) {
        let m = &self.back.0;
        let mut offset = [[0.0f32; 2]; 9];
        let offset = &mut offset[..S * S];
        for (k, o) in offset.iter_mut().enumerate() {
            let at = |k: usize| (k as f64 + 0.5) / S as f64;
            let (a, b) = (at(k % S), at(k / S));
            *o = [(a * m[0] + b * m[2]) as f32, (a * m[1] + b * m[3]) as f32];
        }
        let (w, h) = (self.color.w, self.color.h);
        let (fw, fh) = (w as f32, h as f32);
        // The opacity can have a size of its own.
        let ratio = self
            .alpha
            .as_ref()
            .map_or([1.0; 2], |a| [a.w as f32 / fw, a.h as f32 / fh]);
        let opacity = |p: &Plate, u: f32, v: f32| {
            let (u, v) = ((u * ratio[0]) as usize, (v * ratio[1]) as usize);
            u32::from(p.data[v.min(p.h - 1) * p.w + u.min(p.w - 1)])
        };
        let done = if C == 3 && self.alpha.is_none() {
            self.inside(x, y, offset, out)
        } else {
            0..0
        };
        for (i, (o, c)) in out.iter_mut().zip(cov).enumerate() {
            if *c <= 0.0 || done.contains(&i) {
                continue;
            }
            let p = self.back.apply([x + i as f64, y]);
            let p = [p[0] as f32, p[1] as f32];
            let mut sum = [0u32; C];
            let mut a = 0u32;
            let mut n = 0u32;
            for [dx, dy] in &*offset {
                let (u, v) = (p[0] + dx, p[1] + dy);
                if !(u >= 0.0 && u < fw && v >= 0.0 && v < fh) {
                    continue;
                }
                let at = (v as usize).min(h - 1) * w + (u as usize).min(w - 1);
                let px = &self.color.data[at * C..at * C + C];
                for (s, v) in sum.iter_mut().zip(px) {
                    *s += u32::from(*v);
                }
                if let Some(alpha) = &self.alpha {
                    a += opacity(alpha, u, v);
                }
                n += 1;
            }
            // At the rim, where no sample falls inside: the nearest one.
            if n == 0 {
                let (u, v) = (p[0].clamp(0.0, fw - 1.0), p[1].clamp(0.0, fh - 1.0));
                let at = v as usize * w + u as usize;
                for (s, v) in sum.iter_mut().zip(&self.color.data[at * C..]) {
                    *s = u32::from(*v);
                }
                a = self.alpha.as_ref().map_or(0, |p| opacity(p, u, v));
                n = 1;
            }
            let k = 1.0 / (255.0 * n as f32);
            let v = |i: usize| sum[i.min(C - 1)] as f32 * k;
            *o = if self.alpha.is_some() {
                let a = a as f32 * k;
                let m = if self.keyed { 1.0 } else { a };
                [v(0) * m, v(1) * m, v(2) * m, a]
            } else {
                [v(0), v(1), v(2), 1.0]
            };
        }
    }
}

fn transpose(v: &[f32], size: [usize; 2], ch: usize) -> Vec<f32> {
    let [w, h] = size;
    let mut out = vec![0.0; v.len()];
    for y in 0..h {
        for x in 0..w {
            let (a, b) = ((y * w + x) * ch, (x * h + y) * ch);
            out[b..b + ch].copy_from_slice(&v[a..a + ch]);
        }
    }
    out
}

impl Image {
    fn size(&self, want: [usize; 2]) -> Option<[usize; 2]> {
        if self.header.w > 0 && self.header.h > 0 {
            return Some([self.header.w, self.header.h]);
        }
        let o = self.open(want)?;
        Some([o.rows.w, o.rows.h])
    }

    /// Scales the image onto `out` pixels. Its columns fall on `u` and its
    /// rows on `v`, in target pixels; `want` is how many pixels the whole
    /// image takes.
    fn fitted(
        &self,
        want: [usize; 2],
        out: [usize; 2],
        u: [f64; 2],
        v: [f64; 2],
    ) -> Option<Canvas> {
        // A mask that has to be undone sample by sample.
        if let MaskKind::Soft(m, Some(matte)) = &self.mask
            && m.header.w == self.header.w
            && m.header.h == self.header.h
        {
            let (w, h) = (m.header.w, m.header.h);
            let a = m.whole_plate([w, h])?;
            if a.w == w && a.h == h {
                let c = self.stream_to([w, h], out, u, v, Some((matte, &a)))?;
                let mut s = Scaler::new(1, [w, h], out, u, v);
                for r in a.data.chunks_exact(w) {
                    s.push(r);
                }
                return Some(Canvas {
                    alpha: Some(s.finish()),
                    ..c
                });
            }
        }
        let keep = self.shared.load(std::sync::atomic::Ordering::Relaxed)
            && (self.header.w as u64 * self.header.h as u64) <= KEPT_PIXELS_MAX
            && !matches!(self.mask, MaskKind::Key(_));
        let mut c = if keep {
            let p = self.whole_plate([usize::MAX; 2])?;
            let mut s = Scaler::new(p.channels, [p.w, p.h], out, u, v);
            for r in p.data.chunks_exact(p.w * p.channels) {
                if s.wanted() { s.push(r) } else { s.skip() }
            }
            Canvas {
                bounds: [0; 4],
                channels: p.channels,
                color: s.finish(),
                keyed: false,
                alpha: None,
            }
        } else {
            self.stream_to(want, out, u, v, None)?
        };
        match &self.mask {
            MaskKind::Soft(m, _) => {
                if let Some(a) = m.fitted(want, out, u, v) {
                    c.alpha = Some(if a.channels == 1 {
                        a.color
                    } else {
                        a.color
                            .chunks_exact(3)
                            .map(|p| 0.3 * p[0] + 0.59 * p[1] + 0.11 * p[2])
                            .collect()
                    });
                }
            }
            MaskKind::Stencil(m) => {
                if let Some(a) = m.fitted(want, out, u, v) {
                    // Samples of 0 paint: a stencil's gray is its opposite.
                    c.alpha = Some(a.color.iter().map(|v| 255.0 - v).collect());
                }
            }
            MaskKind::None | MaskKind::Key(_) => {}
        }
        Some(c)
    }

    fn whole_plate(&self, want: [usize; 2]) -> Option<Arc<Plate>> {
        self.whole
            .get_or_init(|| {
                let mut o = self.open(want)?;
                let mut conv = Converter::new(&self.header, &o.rows, &o.space, &[]);
                let (w, h) = (o.rows.w, o.rows.h);
                if w.checked_mul(h)?.checked_mul(conv.channels)? > DECODED_BYTES_MAX {
                    return None;
                }
                let mut data = Vec::new();
                let (mut line, mut alpha) = (Vec::new(), Vec::new());
                for _ in 0..h {
                    let Some(r) = o.rows.next() else {
                        break;
                    };
                    conv.row(r, w, None, &mut line, &mut alpha);
                    data.extend_from_slice(&line);
                }
                data.resize(w * h * conv.channels, 255);
                Some(Arc::new(Plate {
                    w,
                    h,
                    channels: conv.channels,
                    data,
                }))
            })
            .clone()
    }

    fn stream_to(
        &self,
        want: [usize; 2],
        out: [usize; 2],
        u: [f64; 2],
        v: [f64; 2],
        matte: Option<(&[f64], &Plate)>,
    ) -> Option<Canvas> {
        let mut o = self.open(want)?;
        let key: &[[u32; 2]] = match &self.mask {
            MaskKind::Key(k) => k,
            _ => &[],
        };
        let mut conv = Converter::new(&self.header, &o.rows, &o.space, key);
        let (w, h, ch) = (o.rows.w, o.rows.h, conv.channels);
        let keyed = !conv.key.is_empty();
        let mut color = Scaler::new(ch, [w, h], out, u, v);
        let mut opacity = keyed.then(|| Scaler::new(1, [w, h], out, u, v));
        let (mut line, mut alpha) = (Vec::new(), Vec::new());
        let mut used = 0;
        for y in 0..h {
            let wanted = color.wanted();
            // Nothing after this row can show.
            if !wanted && used > 0 {
                break;
            }
            let Some(r) = o.rows.next() else {
                break;
            };
            if !wanted {
                color.skip();
                if let Some(s) = &mut opacity {
                    s.skip();
                }
                continue;
            }
            used += 1;
            let m = matte.map(|(m, a)| (m, &a.data[y * w..][..w]));
            conv.row(r, w, m, &mut line, &mut alpha);
            if let Some(s) = &mut opacity {
                for (p, a) in line.chunks_exact_mut(ch).zip(&alpha) {
                    if *a == 0 {
                        p.fill(0);
                    }
                }
                s.push(&alpha);
            }
            color.push(&line);
        }
        let mut c = Canvas {
            bounds: [0; 4],
            channels: ch,
            color: color.finish(),
            keyed,
            alpha: opacity.map(Scaler::finish),
        };
        if let Some(a) = &o.alpha {
            let mut s = Scaler::new(1, [a.w, a.h], out, u, v);
            for r in a.data.chunks_exact(a.w) {
                s.push(r);
            }
            c.alpha = Some(s.finish());
        }
        Some(c)
    }
}

impl Shade for Placed {
    fn prepare(&self) {
        self.canvas.get_or_init(|| self.make());
        if let Some(Paint::Shader(s)) = &self.paint {
            s.prepare();
        }
    }

    fn bytes(&self, x: i32, y: i32, out: &mut [u8], scratch: &mut ShadeScratch) -> bool {
        let Some(Made::Sampled(s)) = self.canvas.get_or_init(|| self.make()) else {
            return false;
        };
        if self.paint.is_some() || s.opacity.is_some() {
            return false;
        }
        let b = s.bounds;
        let x = x - scratch.shift[0].round() as i32 - b[0];
        let y = y - scratch.shift[1].round() as i32;
        let n = out.len() / 3;
        if x < 0 || x + n as i32 > b[2] - b[0] || y < b[1] || y >= b[3] {
            return false;
        }
        let (row, channels) = s.row((y - b[1]) as usize, &mut scratch.images);
        let row = &row[x as usize * channels..][..n * channels];
        if channels == 3 {
            out.copy_from_slice(row);
        } else {
            for (o, v) in out.chunks_exact_mut(3).zip(row) {
                o.fill(*v);
            }
        }
        true
    }

    fn mask(&self, x: i32, y: i32, out: &mut [u8], scratch: &mut ShadeScratch) -> Option<Rgb> {
        let Some(Paint::Solid(color)) = self.paint else {
            return None;
        };
        let Some(Made::Sampled(s)) = self.canvas.get_or_init(|| self.make()) else {
            return None;
        };
        let b = s.bounds;
        let x = x - scratch.shift[0].round() as i32 - b[0];
        let y = y - scratch.shift[1].round() as i32;
        if x < 0 || x + out.len() as i32 > b[2] - b[0] || y < b[1] || y >= b[3] {
            return None;
        }
        let (row, channels) = s.row((y - b[1]) as usize, &mut scratch.images);
        if channels != 1 {
            return None;
        }
        for (o, v) in out.iter_mut().zip(&row[x as usize..]) {
            *o = 255 - *v;
        }
        Some(color)
    }

    fn row(&self, x: i32, y: i32, cov: &[f32], out: &mut [Px], scratch: &mut ShadeScratch) {
        let c = match self.canvas.get_or_init(|| self.make()) {
            Some(Made::Canvas(c)) => c,
            Some(Made::Sampled(s)) => {
                self.sampled_row(s, x, y, cov, out, scratch);
                return;
            }
            Some(Made::Turned(t)) => {
                let shift = scratch.shift;
                t.row(f64::from(x) - shift[0], f64::from(y) - shift[1], cov, out);
                if let Some(paint) = &self.paint {
                    // A stencil: its gray is what does not show.
                    let mut through = std::mem::take(&mut scratch.stencil);
                    through.clear();
                    through.extend(
                        out.iter()
                            .map(|p| if p[3] > 0.0 { 1.0 - p[0] } else { 0.0 }),
                    );
                    match paint {
                        Paint::Solid(p) => out.fill([p[0], p[1], p[2], 1.0]),
                        Paint::Shader(s) => {
                            out.fill([0.0; 4]);
                            s.row(x, y, cov, out, scratch);
                        }
                    }
                    for (o, a) in out.iter_mut().zip(&through) {
                        *o = o.map(|v| v * a);
                    }
                    scratch.stencil = through;
                }
                return;
            }
            None => return,
        };
        let shift = [
            scratch.shift[0].round() as i32,
            scratch.shift[1].round() as i32,
        ];
        let b = c.bounds;
        // Pixels at the rim take their color from the nearest inside.
        let y = (y - shift[1]).clamp(b[1], b[3] - 1);
        let w = (b[2] - b[0]) as usize;
        let row = (y - b[1]) as usize * w;
        const K: f32 = 1.0 / 255.0;
        if let Some(paint) = &self.paint {
            // A stencil: the color comes from elsewhere.
            match paint {
                Paint::Solid(p) => out.fill([p[0], p[1], p[2], 1.0]),
                Paint::Shader(s) => s.row(x, y + shift[1], cov, out, scratch),
            }
            for (i, o) in out.iter_mut().enumerate() {
                let at = (x + i as i32 - shift[0]).clamp(b[0], b[2] - 1) - b[0];
                let a = 1.0 - c.color[row + at as usize] * K;
                *o = o.map(|v| v * a);
            }
            return;
        }
        for (i, o) in out.iter_mut().enumerate() {
            let at = row + ((x + i as i32 - shift[0]).clamp(b[0], b[2] - 1) - b[0]) as usize;
            let rgb: Rgb = if c.channels == 1 {
                [c.color[at] * K; 3]
            } else {
                let p = &c.color[at * 3..at * 3 + 3];
                [p[0] * K, p[1] * K, p[2] * K]
            };
            *o = match &c.alpha {
                None => [rgb[0], rgb[1], rgb[2], 1.0],
                Some(a) => {
                    let a = a[at] * K;
                    if c.keyed {
                        [rgb[0], rgb[1], rgb[2], a]
                    } else {
                        [rgb[0] * a, rgb[1] * a, rgb[2] * a, a]
                    }
                }
            };
        }
    }
}

impl Placed {
    fn sampled_row(
        &self,
        s: &Sampled,
        x: i32,
        y: i32,
        cov: &[f32],
        out: &mut [Px],
        scratch: &mut ShadeScratch,
    ) {
        const K: f32 = 1.0 / 255.0;
        let b = s.bounds;
        let shift = [
            scratch.shift[0].round() as i32,
            scratch.shift[1].round() as i32,
        ];
        // Pixels at the rim take their color from the nearest inside.
        let j = ((y - shift[1]).clamp(b[1], b[3] - 1) - b[1]) as usize;
        let at = |i: usize| ((x + i as i32 - shift[0]).clamp(b[0], b[2] - 1) - b[0]) as usize;
        if let Some(paint) = &self.paint {
            match paint {
                Paint::Solid(p) => out.fill([p[0], p[1], p[2], 1.0]),
                Paint::Shader(s) => s.row(x, y, cov, out, scratch),
            }
            let (row, channels) = s.row(j, &mut scratch.images);
            for (i, o) in out.iter_mut().enumerate() {
                let a = 1.0 - f32::from(row[at(i) * channels]) * K;
                *o = o.map(|v| v * a);
            }
            return;
        }
        let (row, channels) = s.row(j, &mut scratch.images);
        for (i, o) in out.iter_mut().enumerate() {
            let p = &row[at(i) * channels..][..channels];
            let v = |k: usize| f32::from(p[k.min(channels - 1)]) * K;
            *o = [v(0), v(1), v(2), 1.0];
        }
        if let Some(m) = &s.opacity {
            let (row, channels) = m.row(j, &mut scratch.images);
            for (i, o) in out.iter_mut().enumerate() {
                let p = &row[at(i) * channels..][..channels];
                let v = |k: usize| f32::from(p[k]) * K;
                let a = if channels == 1 {
                    v(0)
                } else {
                    0.3 * v(0) + 0.59 * v(1) + 0.11 * v(2)
                };
                let a = if m.opposite { 1.0 - a } else { a };
                *o = o.map(|v| v * a);
            }
        }
    }
}
