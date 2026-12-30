//! Stream filters as a chain of pull stages: each asks the one below for a
//! chunk, so data of any size passes through in constant memory.
use crate::doc::Document;
use crate::inflate::Inflate;
use crate::obj::{Data, Dict, Obj, Stream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Filters in one chain.
const FILTERS_MAX: usize = 32;
const CHUNK: usize = 65_536;
/// Bytes in one predictor row.
const PREDICTOR_ROW_BYTES_MAX: u64 = 1 << 30;

/// Something that gives bytes in chunks.
pub(crate) trait Source {
    /// Appends the next chunk and returns its size, zero at the end.
    fn pull(&mut self, out: &mut Vec<u8>) -> usize;
}

pub(crate) type Pipe<'a> = Box<dyn Source + Send + 'a>;

struct Raw<'a>(&'a [u8]);
impl Source for Raw<'_> {
    fn pull(&mut self, out: &mut Vec<u8>) -> usize {
        let n = self.0.len().min(CHUNK);
        out.extend_from_slice(&self.0[..n]);
        self.0 = &self.0[n..];
        n
    }
}

struct Own(Arc<[u8]>, usize);
impl Source for Own {
    fn pull(&mut self, out: &mut Vec<u8>) -> usize {
        let n = (self.0.len() - self.1).min(CHUNK);
        out.extend_from_slice(&self.0[self.1..self.1 + n]);
        self.1 += n;
        n
    }
}

/// The start of some bytes, and how many of them were asked for. The first
/// chunks are small: what ends early costs no more than it holds.
struct Counted<'a> {
    left: &'a [u8],
    step: usize,
    taken: &'a AtomicUsize,
}
impl Source for Counted<'_> {
    fn pull(&mut self, out: &mut Vec<u8>) -> usize {
        let n = self.left.len().min(self.step);
        self.step = (self.step * 2).min(CHUNK);
        out.extend_from_slice(&self.left[..n]);
        self.left = &self.left[n..];
        self.taken.fetch_add(n, Ordering::Relaxed);
        n
    }
}

/// How many of the bytes at the start of `data` belong to a stream coded with
/// the filter `name`, for the filters whose data says where it ends. `None`
/// when it does not end, or not properly.
pub(crate) fn coded_length(
    doc: &Document,
    name: &[u8],
    parms: Option<&Arc<Dict>>,
    data: &[u8],
) -> Option<usize> {
    if matches!(name, b"DCTDecode" | b"DCT") {
        return jpeg_length(data);
    }
    let taken = AtomicUsize::new(0);
    let src = Box::new(Counted {
        left: data,
        step: 1024,
        taken: &taken,
    });
    let mut scrap = Vec::new();
    let mut drain = |stage: &mut dyn Source| {
        while stage.pull(&mut scrap) > 0 {
            scrap.clear();
        }
    };
    let left = match name {
        b"FlateDecode" | b"Fl" => {
            let mut stage = Inflate::new(src, true);
            drain(&mut stage);
            stage.left()?
        }
        b"LZWDecode" | b"LZW" => {
            let mut stage = Lzw::new(src, parms.and_then(|p| doc.int(p, b"EarlyChange")));
            drain(&mut stage);
            stage.ended.then(|| stage.src.left())?
        }
        b"RunLengthDecode" | b"RL" => {
            let mut stage = RunLength::new(src);
            drain(&mut stage);
            stage.ended.then(|| stage.src.left())?
        }
        _ => return None,
    };
    Some(taken.load(Ordering::Relaxed) - left)
}

/// Up to and with the marker that ends a JPEG image.
fn jpeg_length(data: &[u8]) -> Option<usize> {
    let mut at = data.starts_with(&[0xff, 0xd8]).then_some(2)?;
    loop {
        // Coded samples hold no marker but those between their parts.
        at += data[at..].iter().position(|b| *b == 0xff)?;
        while data.get(at) == Some(&0xff) {
            at += 1;
        }
        let marker = *data.get(at)?;
        at += 1;
        match marker {
            0xd9 => return Some(at),
            0 | 1 | 0xd0..=0xd8 => {}
            _ => {
                let size = data.get(at..at + 2)?;
                at += usize::from(size[0]) << 8 | usize::from(size[1]);
                data.get(at)?;
            }
        }
    }
}

/// Byte access over a pipe, for the stages that go byte by byte.
struct Bytes<'a> {
    src: Pipe<'a>,
    buf: Vec<u8>,
    pos: usize,
}
impl<'a> Bytes<'a> {
    fn new(src: Pipe<'a>) -> Self {
        Self {
            src,
            buf: Vec::new(),
            pos: 0,
        }
    }
    /// Bytes taken from below and not given away.
    const fn left(&self) -> usize {
        self.buf.len() - self.pos
    }
    #[inline]
    fn next(&mut self) -> Option<u8> {
        if self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
            if self.src.pull(&mut self.buf) == 0 {
                return None;
            }
        }
        self.pos += 1;
        Some(self.buf[self.pos - 1])
    }
}

struct Hex<'a>(Bytes<'a>, bool);
impl Source for Hex<'_> {
    fn pull(&mut self, out: &mut Vec<u8>) -> usize {
        let start = out.len();
        let mut high = None;
        while !self.1 && (out.len() - start < CHUNK || high.is_some()) {
            let d = match self.0.next() {
                Some(b @ b'0'..=b'9') => b - b'0',
                Some(b @ b'a'..=b'f') => b - b'a' + 10,
                Some(b @ b'A'..=b'F') => b - b'A' + 10,
                Some(b'>') | None => {
                    self.1 = true;
                    if let Some(h) = high {
                        out.push(h << 4);
                    }
                    break;
                }
                Some(_) => continue,
            };
            match high.take() {
                Some(h) => out.push(h << 4 | d),
                None => high = Some(d),
            }
        }
        out.len() - start
    }
}

struct Base85<'a>(Bytes<'a>, bool);
impl Source for Base85<'_> {
    fn pull(&mut self, out: &mut Vec<u8>) -> usize {
        let start = out.len();
        while !self.1 && out.len() - start < CHUNK {
            let mut group = [84u8; 5];
            let mut n = 0;
            while n < 5 {
                match self.0.next() {
                    Some(b'z') if n == 0 => {
                        group = [0; 5];
                        n = 5;
                    }
                    Some(b @ b'!'..=b'u') => {
                        group[n] = b - b'!';
                        n += 1;
                    }
                    Some(b'~') | None => {
                        self.1 = true;
                        break;
                    }
                    Some(_) => {}
                }
            }
            if n < 2 {
                break;
            }
            let v = group
                .iter()
                .fold(0u32, |v, &d| v.wrapping_mul(85).wrapping_add(u32::from(d)));
            out.extend_from_slice(&v.to_be_bytes()[..n - 1]);
        }
        out.len() - start
    }
}

struct RunLength<'a> {
    src: Bytes<'a>,
    // Copies left of a byte, or literals left when `None`.
    run: (Option<u8>, usize),
    done: bool,
    // Done because the data said so.
    ended: bool,
}
impl<'a> RunLength<'a> {
    fn new(src: Pipe<'a>) -> Self {
        Self {
            src: Bytes::new(src),
            run: (None, 0),
            done: false,
            ended: false,
        }
    }
}
impl Source for RunLength<'_> {
    fn pull(&mut self, out: &mut Vec<u8>) -> usize {
        let start = out.len();
        while !self.done && out.len() - start < CHUNK {
            if self.run.1 == 0 {
                match self.src.next() {
                    end @ (None | Some(128)) => {
                        self.done = true;
                        self.ended = end.is_some();
                        break;
                    }
                    Some(n @ 0..128) => self.run = (None, n as usize + 1),
                    Some(n) => {
                        let Some(b) = self.src.next() else {
                            self.done = true;
                            break;
                        };
                        self.run = (Some(b), 257 - n as usize);
                    }
                }
            }
            if let Some(b) = self.run.0 {
                out.resize(out.len() + self.run.1, b);
                self.run.1 = 0;
            } else {
                match self.src.next() {
                    Some(b) => out.push(b),
                    None => {
                        self.done = true;
                        break;
                    }
                }
                self.run.1 -= 1;
            }
        }
        out.len() - start
    }
}

struct Lzw<'a> {
    src: Bytes<'a>,
    early: u32,
    bits: u32,
    n: u32,
    width: u32,
    next: usize,
    prev: Option<u16>,
    // Each code: previous code, its last byte and its length.
    table: Vec<(u16, u8, u16)>,
    done: bool,
    // Done because the data said so.
    ended: bool,
}
impl<'a> Lzw<'a> {
    fn new(src: Pipe<'a>, early: Option<i64>) -> Self {
        let mut table = vec![(0, 0, 0); 4097];
        for (i, t) in table.iter_mut().enumerate().take(256) {
            *t = (0, i as u8, 1);
        }
        Self {
            src: Bytes::new(src),
            early: u32::from(early != Some(0)),
            bits: 0,
            n: 0,
            width: 9,
            next: 258,
            prev: None,
            table,
            done: false,
            ended: false,
        }
    }
}
impl Source for Lzw<'_> {
    fn pull(&mut self, out: &mut Vec<u8>) -> usize {
        let start = out.len();
        while !self.done && out.len() - start < CHUNK {
            while self.n < self.width {
                match self.src.next() {
                    Some(b) => {
                        self.bits = self.bits << 8 | u32::from(b);
                        self.n += 8;
                    }
                    None => {
                        self.done = true;
                        return out.len() - start;
                    }
                }
            }
            self.n -= self.width;
            let code = (self.bits >> self.n & ((1 << self.width) - 1)) as usize;
            self.bits &= (1 << self.n) - 1;
            match code {
                256 => {
                    self.width = 9;
                    self.next = 258;
                    self.prev = None;
                    continue;
                }
                257 => {
                    self.done = true;
                    self.ended = true;
                    break;
                }
                _ => {}
            }
            let emit = |out: &mut Vec<u8>, table: &[(u16, u8, u16)], code: usize| -> u8 {
                let len = table[code].2 as usize;
                let at = out.len();
                out.resize(at + len, 0);
                let mut c = code;
                for i in (0..len).rev() {
                    out[at + i] = table[c].1;
                    c = table[c].0 as usize;
                }
                out[at]
            };
            let first;
            if code < 256 || code < self.next {
                first = emit(out, &self.table, code);
            } else if let Some(p) = self.prev
                && code == self.next
            {
                first = emit(out, &self.table, p as usize);
                out.push(first);
            } else {
                self.done = true;
                break;
            }
            if let Some(p) = self.prev
                && self.next < 4096
            {
                let len = self.table[p as usize].2.saturating_add(1);
                self.table[self.next] = (p, first, len);
                self.next += 1;
            }
            self.prev = Some(code as u16);
            let limit = self.next + self.early as usize;
            self.width = match limit {
                0..512 => 9,
                512..1024 => 10,
                1024..2048 => 11,
                _ => 12,
            };
        }
        out.len() - start
    }
}

struct Predictor<'a> {
    src: Pipe<'a>,
    buf: Vec<u8>,
    pos: usize,
    png: bool,
    colors: usize,
    bpc: usize,
    row: usize,
    columns: usize,
    prev: Vec<u8>,
    done: bool,
}
impl Predictor<'_> {
    // Makes `n` bytes available if they exist; true if there are any.
    fn need(&mut self, n: usize) -> usize {
        while self.buf.len() - self.pos < n {
            if self.pos > 0 {
                let len = self.buf.len();
                self.buf.copy_within(self.pos..len, 0);
                self.buf.truncate(len - self.pos);
                self.pos = 0;
            }
            if self.src.pull(&mut self.buf) == 0 {
                break;
            }
        }
        (self.buf.len() - self.pos).min(n)
    }
}

pub(crate) fn unfilter_png(kind: u8, cur: &mut [u8], prev: &[u8], bpp: usize) {
    let n = cur.len().min(prev.len());
    let cur = &mut cur[..n];
    let prev = &prev[..n];
    match kind {
        1 => {
            if bpp == 3 {
                let (mut a, mut b, mut c) = (0u8, 0u8, 0u8);
                for p in cur.chunks_exact_mut(3) {
                    a = a.wrapping_add(p[0]);
                    b = b.wrapping_add(p[1]);
                    c = c.wrapping_add(p[2]);
                    p.copy_from_slice(&[a, b, c]);
                }
                return;
            }
            for i in bpp..n {
                cur[i] = cur[i].wrapping_add(cur[i - bpp]);
            }
        }
        2 => {
            for (c, p) in cur.iter_mut().zip(prev) {
                *c = c.wrapping_add(*p);
            }
        }
        3 => {
            for i in 0..n.min(bpp) {
                cur[i] = cur[i].wrapping_add(prev[i] / 2);
            }
            for i in bpp..n {
                let a = u16::from(cur[i - bpp]);
                cur[i] = cur[i].wrapping_add(a.midpoint(u16::from(prev[i])) as u8);
            }
        }
        4 => {
            if bpp == 3 {
                paeth3(cur, prev);
                return;
            }
            for i in 0..n.min(bpp) {
                cur[i] = cur[i].wrapping_add(prev[i]);
            }
            for i in bpp..n {
                let a = i32::from(cur[i - bpp]);
                let b = i32::from(prev[i]);
                let c = i32::from(prev[i - bpp]);
                cur[i] = cur[i].wrapping_add(paeth(a, b, c) as u8);
            }
        }
        _ => {}
    }
}

#[inline(always)]
const fn paeth(a: i32, b: i32, c: i32) -> i32 {
    let pa = (b - c).abs();
    let pb = (a - c).abs();
    let pc = (a + b - c - c).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

fn paeth3(cur: &mut [u8], prev: &[u8]) {
    let mut a = [0i32; 3];
    let mut c = [0i32; 3];
    for (p, q) in cur.chunks_exact_mut(3).zip(prev.chunks_exact(3)) {
        for k in 0..3 {
            let b = i32::from(q[k]);
            let v = (i32::from(p[k]) + paeth(a[k], b, c[k])) & 255;
            p[k] = v as u8;
            a[k] = v;
            c[k] = b;
        }
    }
}

fn unfilter_tiff(row: &mut [u8], colors: usize, bpc: usize, columns: usize) {
    match bpc {
        8 => {
            for i in colors..row.len() {
                row[i] = row[i].wrapping_add(row[i - colors]);
            }
        }
        16 => {
            let step = colors * 2;
            let mut i = step;
            while i + 1 < row.len() {
                let a = u16::from_be_bytes([row[i - step], row[i - step + 1]]);
                let v = u16::from_be_bytes([row[i], row[i + 1]]).wrapping_add(a);
                row[i..i + 2].copy_from_slice(&v.to_be_bytes());
                i += 2;
            }
        }
        1 | 2 | 4 => {
            let mask = (1u8 << bpc) - 1;
            let mut left = vec![0u8; colors];
            let total = (columns * colors).min(row.len() * 8 / bpc);
            for i in 0..total {
                let bit = i * bpc;
                let shift = 8 - bpc - bit % 8;
                let v = (row[bit / 8] >> shift).wrapping_add(left[i % colors]) & mask;
                left[i % colors] = v;
                row[bit / 8] = row[bit / 8] & !(mask << shift) | v << shift;
            }
        }
        _ => {}
    }
}

impl Source for Predictor<'_> {
    fn pull(&mut self, out: &mut Vec<u8>) -> usize {
        let start = out.len();
        while !self.done && out.len() - start < CHUNK {
            let head = usize::from(self.png);
            let have = self.need(self.row + head);
            if have <= head {
                self.done = true;
                break;
            }
            let kind = if self.png { self.buf[self.pos] } else { 2 };
            let at = out.len();
            out.extend_from_slice(&self.buf[self.pos + head..self.pos + have]);
            self.pos += have;
            if have < self.row + head {
                self.done = true;
            }
            if self.png {
                let bpp = (self.colors * self.bpc).div_ceil(8);
                let (before, row) = out[start..].split_at_mut(at - start);
                if before.len() >= self.row {
                    // The row before is still there.
                    unfilter_png(kind, row, &before[before.len() - self.row..], bpp);
                } else {
                    self.prev.resize(self.row.max(have), 0);
                    unfilter_png(kind, row, &self.prev, bpp);
                }
            } else {
                unfilter_tiff(&mut out[at..], self.colors, self.bpc, self.columns);
            }
        }
        if self.png && !self.done {
            // At least one whole row came.
            self.prev.clear();
            self.prev.extend_from_slice(&out[out.len() - self.row..]);
        }
        out.len() - start
    }
}

/// The image codecs, which end a chain.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Codec {
    Dct,
    Jpx,
    Jbig2,
    Ccitt,
}

pub(crate) struct Opened<'a> {
    pub(crate) pipe: Pipe<'a>,
    pub(crate) codec: Option<(Codec, Option<Arc<Dict>>)>,
}

/// The encoded bytes of a stream, decrypted.
fn raw<'a>(doc: &'a Document, s: &Stream) -> Pipe<'a> {
    let bytes = match &s.data {
        Data::File(a, b) => &doc.data[*a..(*b).max(*a)],
        Data::Own(d) => return Box::new(Own(d.clone(), 0)),
    };
    if let Some(c) = &doc.crypt
        && let Some(plain) = c.stream(doc, &s.dict, bytes, s.id)
    {
        return Box::new(Own(Arc::from(plain), 0));
    }
    Box::new(Raw(bytes))
}

fn filters(doc: &Document, d: &Dict) -> Vec<(Vec<u8>, Option<Arc<Dict>>)> {
    let names = doc.get2(d, b"Filter", b"F");
    let parms = doc.get2(d, b"DecodeParms", b"DP");
    let parm = |i: usize| match &parms {
        Obj::Arr(a) => a.get(i).and_then(|o| doc.resolve(o).dict().cloned()),
        o if i == 0 => o.dict().cloned(),
        _ => None,
    };
    match &names {
        Obj::Name(n) => vec![(n.bytes().to_vec(), parm(0))],
        Obj::Arr(a) => a
            .iter()
            .take(FILTERS_MAX)
            .enumerate()
            .filter_map(|(i, o)| Some((doc.resolve(o).name()?.to_vec(), parm(i))))
            .collect(),
        _ => Vec::new(),
    }
}

fn predictor<'a>(doc: &Document, src: Pipe<'a>, p: Option<&Arc<Dict>>) -> Pipe<'a> {
    let Some(p) = p else {
        return src;
    };
    let kind = doc.int(p, b"Predictor").unwrap_or(1);
    if kind < 2 {
        return src;
    }
    let field = |k: &[u8], default: i64| doc.int(p, k).unwrap_or(default).max(1) as u64;
    let colors = field(b"Colors", 1);
    let bpc = field(b"BitsPerComponent", 8);
    let columns = field(b"Columns", 1);
    let row = colors
        .checked_mul(bpc)
        .and_then(|v| v.checked_mul(columns))
        .map(|v| v.div_ceil(8));
    let Some(row) = row.filter(|&r| r <= PREDICTOR_ROW_BYTES_MAX && colors <= 1024 && bpc <= 16)
    else {
        return Box::new(Raw(&[]));
    };
    Box::new(Predictor {
        src,
        buf: Vec::new(),
        pos: 0,
        png: kind >= 10,
        colors: colors as usize,
        bpc: bpc as usize,
        row: row as usize,
        columns: columns as usize,
        prev: Vec::new(),
        done: false,
    })
}

/// Opens a stream for reading, up to an image codec if it has one.
pub(crate) fn open<'a>(doc: &'a Document, s: &Stream) -> Opened<'a> {
    let mut pipe = raw(doc, s);
    for (name, parms) in filters(doc, &s.dict) {
        pipe = match name.as_slice() {
            b"FlateDecode" | b"Fl" => {
                predictor(doc, Box::new(Inflate::new(pipe, true)), parms.as_ref())
            }
            b"LZWDecode" | b"LZW" => {
                let early = parms.as_ref().and_then(|p| doc.int(p, b"EarlyChange"));
                let lzw = Lzw::new(pipe, early);
                predictor(doc, Box::new(lzw), parms.as_ref())
            }
            b"ASCII85Decode" | b"A85" => Box::new(Base85(Bytes::new(pipe), false)),
            b"ASCIIHexDecode" | b"AHx" => Box::new(Hex(Bytes::new(pipe), false)),
            b"RunLengthDecode" | b"RL" => Box::new(RunLength::new(pipe)),
            b"DCTDecode" | b"DCT" => return codec(pipe, Codec::Dct, parms),
            b"JPXDecode" => return codec(pipe, Codec::Jpx, parms),
            b"JBIG2Decode" => return codec(pipe, Codec::Jbig2, parms),
            b"CCITTFaxDecode" | b"CCF" => return codec(pipe, Codec::Ccitt, parms),
            b"Crypt" => pipe,
            _ => Box::new(Raw(&[])),
        };
    }
    Opened { pipe, codec: None }
}

fn codec(pipe: Pipe<'_>, c: Codec, parms: Option<Arc<Dict>>) -> Opened<'_> {
    Opened {
        pipe,
        codec: Some((c, parms)),
    }
}

/// Reads a pipe to its end, or to `max` bytes.
pub(crate) fn collect(mut pipe: Pipe<'_>, max: usize) -> Vec<u8> {
    let mut out = Vec::new();
    while out.len() < max && pipe.pull(&mut out) > 0 {}
    out.truncate(max);
    out
}

// The data of a stream with one plain Flate filter and nothing else.
fn only_flate<'a>(doc: &'a Document, s: &Stream) -> Option<&'a [u8]> {
    let Data::File(a, b) = s.data else {
        return None;
    };
    let single = match s.dict.raw(b"Filter") {
        Some(Obj::Name(n)) => n.bytes() == b"FlateDecode",
        Some(Obj::Arr(v)) => v.len() == 1 && v[0].name() == Some(b"FlateDecode"),
        _ => false,
    };
    let plain = s.dict.raw(b"DecodeParms").is_none_or(Obj::is_null);
    if doc.crypt.is_none() && single && plain {
        doc.data.get(a..b)
    } else {
        None
    }
}

/// Decodes a stream straight into `buffers`, on up to `threads` threads, where
/// that is all it takes.
/// Otherwise, and when the data are damaged, `false`.
pub(crate) fn decode_buffers(
    doc: &Document,
    s: &Stream,
    max: usize,
    threads: usize,
    buffers: &mut dyn pdfc_flate::Buffers,
) -> bool {
    let options = pdfc_flate::InflateOptions {
        max_output: max,
        verify_checksum: false,
        allow_truncated: true,
    };
    only_flate(doc, s).is_some_and(|data| {
        pdfc_flate::zlib_decompress_split(data, &options, threads, buffers).is_ok()
    })
}

/// Decodes like [`decode_plain`], handing over the bytes as they come.
pub(crate) fn decode_parts(doc: &Document, s: &Stream, max: usize, out: &mut dyn FnMut(&[u8])) {
    let mut done = 0;
    if let Some(data) = only_flate(doc, s) {
        let options = pdfc_flate::InflateOptions {
            max_output: max,
            verify_checksum: false,
            allow_truncated: true,
        };
        let r = pdfc_flate::zlib_decompress_parts(data, &options, &mut |part| {
            done += part.len();
            out(part);
        });
        if r.is_ok() {
            return;
        }
    }
    // What came before the damage is the same however it is decoded.
    let all = decode_plain(doc, s, max);
    out(all.get(done..).unwrap_or(&[]));
}

/// The whole decoded data of a stream, cut at `max` bytes. What an image
/// codec would decode comes out still encoded.
pub(crate) fn decode_plain(doc: &Document, s: &Stream, max: usize) -> Vec<u8> {
    // One plain Flate filter is by far the most common: decode it at once.
    if let Data::File(a, b) = s.data
        && doc.crypt.is_none()
        && a <= b
    {
        let f = s.dict.raw(b"Filter");
        let single = match f {
            Some(Obj::Name(n)) => n.bytes() == b"FlateDecode",
            Some(Obj::Arr(v)) => v.len() == 1 && v[0].name() == Some(b"FlateDecode"),
            _ => false,
        };
        let plain = match s.dict.raw(b"DecodeParms") {
            None => true,
            Some(o) => o.is_null(),
        };
        if single && plain {
            let options = pdfc_flate::InflateOptions {
                max_output: max,
                verify_checksum: false,
                allow_truncated: true,
            };
            if let Ok(v) = pdfc_flate::zlib_decompress_with(&doc.data[a..b], &options) {
                return v;
            }
        }
        if f.is_none() {
            return doc.data[a..b.min(a.saturating_add(max))].to_vec();
        }
    }
    collect(open(doc, s).pipe, max)
}
