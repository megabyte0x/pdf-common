//! Shared helpers for the pdfc-core integration tests: a deterministic PRNG,
//! a builder for hand-written PDF files, reference encoders for the stream
//! filters (written from the ISO 32000-1 descriptions) and a sample
//! document built with pdfc-core's own object model.

#![allow(
    dead_code,
    unreachable_pub,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    missing_docs
)]

pub mod crypt;

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};

// ----- PRNG -------------------------------------------------------------------

/// xorshift64* — deterministic, seedable, good enough for test inputs.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform value in `0..n` (`n > 0`).
    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }

    pub fn byte(&mut self) -> u8 {
        self.next_u64() as u8
    }

    pub fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.byte()).collect()
    }
}

// ----- hand-written PDF files ---------------------------------------------------

/// One cross-reference entry as written by [`PdfBuilder`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    /// In use at a byte offset, with a generation number.
    InUse(usize, u16),
    /// Free, with the next free object number and generation.
    Free(u32, u16),
    /// Compressed in object stream `container` at `index`.
    Compressed(u32, u32),
}

/// Options for [`PdfBuilder::xref_stream`].
#[derive(Clone, Copy, Debug)]
pub struct XrefStreamOptions {
    /// `/W`; a zero first width means "type 1 by default".
    pub widths: [usize; 3],
    /// Write an explicit `/Index` (one pair per contiguous run).
    pub index: bool,
    /// PNG row filter for every row (`Some(type)`, predictor 12 style) or
    /// `None` for no predictor.
    pub png_filter: Option<u8>,
    /// Flate-compress the rows.
    pub compress: bool,
}

impl Default for XrefStreamOptions {
    fn default() -> Self {
        Self {
            widths: [1, 4, 2],
            index: true,
            png_filter: None,
            compress: true,
        }
    }
}

/// Writes PDF files byte by byte, recording object offsets.
pub struct PdfBuilder {
    pub out: Vec<u8>,
    pub offsets: BTreeMap<u32, (usize, u16)>,
}

impl PdfBuilder {
    pub fn new(version: &str) -> Self {
        Self::with_prefix(b"", version)
    }

    /// A file that starts with `prefix` (junk before the header).
    pub fn with_prefix(prefix: &[u8], version: &str) -> Self {
        let mut out = prefix.to_vec();
        out.extend_from_slice(b"%PDF-");
        out.extend_from_slice(version.as_bytes());
        out.extend_from_slice(b"\n%\xE2\xE3\xCF\xD3\n");
        Self {
            out,
            offsets: BTreeMap::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.out.len()
    }

    pub fn raw(&mut self, bytes: &[u8]) -> &mut Self {
        self.out.extend_from_slice(bytes);
        self
    }

    /// `num gen obj <body> endobj`; returns the object's offset.
    pub fn object(&mut self, num: u32, generation: u16, body: &[u8]) -> usize {
        let offset = self.out.len();
        self.out
            .extend_from_slice(format!("{num} {generation} obj\n").as_bytes());
        self.out.extend_from_slice(body);
        self.out.extend_from_slice(b"\nendobj\n");
        self.offsets.insert(num, (offset, generation));
        offset
    }

    /// A stream object whose dictionary holds `dict` plus a correct `/Length`.
    pub fn stream(&mut self, num: u32, dict: &str, data: &[u8]) -> usize {
        let length = format!("/Length {}", data.len());
        self.stream_with_length(num, dict, &length, data)
    }

    /// A stream object with an explicit (possibly wrong) `/Length` entry.
    pub fn stream_with_length(&mut self, num: u32, dict: &str, length: &str, data: &[u8]) -> usize {
        let mut body = format!("<<{dict} {length}>>\nstream\n").into_bytes();
        body.extend_from_slice(data);
        body.extend_from_slice(b"\nendstream");
        self.object(num, 0, &body)
    }

    /// Entries for every recorded object plus the free head of the list.
    pub fn all_entries(&self) -> Vec<(u32, Entry)> {
        let mut entries = vec![(0, Entry::Free(0, 65535))];
        entries.extend(
            self.offsets
                .iter()
                .map(|(&num, &(offset, generation))| (num, Entry::InUse(offset, generation))),
        );
        entries
    }

    /// A classic table with every recorded object and the trailer
    /// `<<{trailer}>>`; returns the offset of the `xref` keyword. Call
    /// [`PdfBuilder::finish`] afterwards.
    pub fn xref_table(&mut self, trailer: &str) -> usize {
        let entries = self.all_entries();
        self.xref_table_entries(&entries, trailer)
    }

    /// A classic table with exactly `entries` (sorted by number; written
    /// as one subsection per contiguous run).
    pub fn xref_table_entries(&mut self, entries: &[(u32, Entry)], trailer: &str) -> usize {
        let offset = self.out.len();
        self.out.extend_from_slice(b"xref\n");
        for run in runs(entries) {
            self.out
                .extend_from_slice(format!("{} {}\n", run[0].0, run.len()).as_bytes());
            for &(_, entry) in run {
                let line = match entry {
                    Entry::InUse(off, generation) => format!("{off:010} {generation:05} n\r\n"),
                    Entry::Free(next, generation) => format!("{next:010} {generation:05} f\r\n"),
                    Entry::Compressed(..) => panic!("a table cannot hold compressed entries"),
                };
                self.out.extend_from_slice(line.as_bytes());
            }
        }
        self.out
            .extend_from_slice(format!("trailer\n<<{trailer}>>\n").as_bytes());
        offset
    }

    /// A cross-reference stream object `num` holding `entries` plus an
    /// entry for itself; `extra` is added to its dictionary (it must hold
    /// `/Size` and `/Root` as needed). Returns its offset.
    pub fn xref_stream(
        &mut self,
        num: u32,
        entries: &[(u32, Entry)],
        extra: &str,
        options: XrefStreamOptions,
    ) -> usize {
        let offset = self.out.len();
        let mut all: BTreeMap<u32, Entry> = entries.iter().copied().collect();
        all.insert(num, Entry::InUse(offset, 0));
        let all: Vec<(u32, Entry)> = all.into_iter().collect();
        let [w0, w1, w2] = options.widths;
        let mut rows = Vec::new();
        for &(_, entry) in &all {
            let (kind, f2, f3) = match entry {
                Entry::Free(next, generation) => (0, next as u64, u64::from(generation)),
                Entry::InUse(off, generation) => (1, off as u64, u64::from(generation)),
                Entry::Compressed(container, index) => (2, u64::from(container), u64::from(index)),
            };
            if w0 == 0 {
                assert_eq!(kind, 1, "type field omitted but entry is not type 1");
            }
            push_be(&mut rows, kind, w0);
            push_be(&mut rows, f2, w1);
            push_be(&mut rows, f3, w2);
        }
        let row = w0 + w1 + w2;
        let mut dict = format!("/Type /XRef /W [{w0} {w1} {w2}] {extra}");
        if options.index {
            dict.push_str(" /Index [");
            for run in runs(&all) {
                write!(dict, "{} {} ", run[0].0, run.len()).unwrap();
            }
            dict.push(']');
        }
        let mut data = rows;
        if let Some(filter) = options.png_filter {
            data = png_encode(&data, row, 1, Some(filter));
            write!(dict, " /DecodeParms <</Predictor 12 /Columns {row}>>").unwrap();
        }
        if options.compress {
            data = pdfc_flate::zlib_compress(&data, 6);
            dict.push_str(" /Filter /FlateDecode");
        }
        let at = self.stream(num, &dict, &data);
        assert_eq!(at, offset);
        offset
    }

    /// `startxref <offset> %%EOF`.
    pub fn finish(&mut self, startxref: usize) -> Vec<u8> {
        self.out
            .extend_from_slice(format!("startxref\n{startxref}\n%%EOF\n").as_bytes());
        self.out.clone()
    }
}

fn push_be(out: &mut Vec<u8>, value: u64, width: usize) {
    let bytes = value.to_be_bytes();
    out.extend_from_slice(&bytes[8 - width..]);
}

/// Splits sorted entries into runs of consecutive object numbers.
fn runs(entries: &[(u32, Entry)]) -> Vec<&[(u32, Entry)]> {
    let mut out = Vec::new();
    let mut start = 0;
    for i in 1..=entries.len() {
        if i == entries.len() || entries[i].0 != entries[i - 1].0 + 1 {
            out.push(&entries[start..i]);
            start = i;
        }
    }
    out
}

/// The `N` header pairs and bodies of an object stream; returns
/// `(data, first)`.
pub fn object_stream(objects: &[(u32, &[u8])]) -> (Vec<u8>, usize) {
    let mut header = Vec::new();
    let mut body = Vec::new();
    for (num, text) in objects {
        header.extend_from_slice(format!("{num} {} ", body.len()).as_bytes());
        body.extend_from_slice(text);
        body.push(b'\n');
    }
    header.push(b'\n');
    let first = header.len();
    header.extend_from_slice(&body);
    (header, first)
}

/// A one-page PDF with a classic table whose object 4 has `body`; objects
/// 1–3 are catalog, pages and page.
pub fn pdf_with_object(body: &[u8]) -> Vec<u8> {
    let mut b = PdfBuilder::new("1.7");
    b.object(1, 0, b"<</Type /Catalog /Pages 2 0 R>>");
    b.object(2, 0, b"<</Type /Pages /Kids [3 0 R] /Count 1>>");
    b.object(
        3,
        0,
        b"<</Type /Page /Parent 2 0 R /MediaBox [0 0 612 792]>>",
    );
    b.object(4, 0, body);
    let xref = b.xref_table("/Size 5 /Root 1 0 R");
    b.finish(xref)
}

/// Loads [`pdf_with_object`] and returns object 4 (or `None` when it
/// could not be parsed).
pub fn parse_object(body: &[u8]) -> Option<Object<'static>> {
    let binding = pdf_with_object(body);
    let doc = Document::load(&binding).expect("document loads");
    doc.objects.get(&(4, 0)).cloned().map(Object::into_owned)
}

/// A minimal file: catalog 1, pages 2, page 3; classic table.
pub fn minimal_pdf() -> Vec<u8> {
    let mut b = PdfBuilder::new("1.4");
    b.object(1, 0, b"<</Type /Catalog /Pages 2 0 R>>");
    b.object(2, 0, b"<</Type /Pages /Kids [3 0 R] /Count 1>>");
    b.object(
        3,
        0,
        b"<</Type /Page /Parent 2 0 R /MediaBox [0 0 612 792]>>",
    );
    let xref = b.xref_table("/Size 4 /Root 1 0 R");
    b.finish(xref)
}

// ----- documents built with the object model ------------------------------------

/// A document with `pages` pages, an info dictionary and a variety of
/// object types (strings in both syntaxes, reals, nested containers,
/// binary and compressed streams).
pub fn sample_document(pages: usize) -> Document<'static> {
    let mut doc = Document::with_version("1.4");
    let pages_id = doc.new_object_id();
    let font = doc.add_object(Dictionary::from_iter([
        ("Type", Object::name("Font")),
        ("Subtype", Object::name("Type1")),
        ("BaseFont", Object::name("Helvetica")),
    ]));
    let mut kids = Vec::new();
    for index in 0..pages {
        let text = format!("BT /F1 12 Tf 72 720 Td (Page {index} \\(text\\)) Tj ET");
        let mut content = Stream::new(Dictionary::new(), text.into_bytes());
        if index % 2 == 0 {
            content.compress(6);
        }
        let content_id = doc.add_object(content);
        let page = doc.add_object(Dictionary::from_iter([
            ("Type", Object::name("Page")),
            ("Parent", Object::Reference(pages_id)),
            ("Contents", Object::Reference(content_id)),
            (
                "MediaBox",
                Object::Array(vec![0.into(), 0.into(), 612.5.into(), 792.into()]),
            ),
            (
                "Resources",
                Object::Dictionary(Dictionary::from_iter([(
                    "Font",
                    Object::Dictionary(Dictionary::from_iter([("F1", Object::Reference(font))])),
                )])),
            ),
        ]));
        kids.push(Object::Reference(page));
    }
    doc.objects.insert(
        pages_id,
        Object::Dictionary(Dictionary::from_iter([
            ("Type", Object::name("Pages")),
            ("Count", Object::from(pages)),
            ("Kids", Object::Array(kids)),
        ])),
    );
    let binary: Vec<u8> = (0..=255_u8).cycle().take(700).collect();
    let image = doc.add_object(Stream::new(
        Dictionary::from_iter([
            ("Type", Object::name("XObject")),
            ("Subtype", Object::name("Image")),
            ("Width", Object::Integer(10)),
            ("Height", Object::Integer(70)),
            ("BitsPerComponent", Object::Integer(8)),
            ("ColorSpace", Object::name("DeviceGray")),
        ]),
        binary,
    ));
    let catalog = doc.add_object(Dictionary::from_iter([
        ("Type", Object::name("Catalog")),
        ("Pages", Object::Reference(pages_id)),
        ("Extra", Object::Reference(image)),
    ]));
    let info = doc.add_object(Dictionary::from_iter([
        (
            "Title",
            Object::string_literal(&b"Sample (with) \\ parens\r\n"[..]),
        ),
        (
            "Producer",
            Object::String(
                vec![0xFE, 0xFF, 0, b'p', 0, b'c'],
                StringFormat::Hexadecimal,
            ),
        ),
        ("Empty", Object::string_literal(Vec::new())),
        ("Number", Object::Real(-0.25)),
        ("Big", Object::Integer(-9_007_199_254_740_993)),
        ("Flag", Object::Boolean(true)),
        ("Nothing", Object::Null),
        ("Odd Name#", Object::name(&b"A B/C\x80"[..])),
        (
            "Nested",
            Object::Array(vec![
                Object::Array(vec![Object::Dictionary(Dictionary::from_iter([(
                    "K",
                    Object::Array(Vec::new()),
                )]))]),
                Object::Reference(font),
            ]),
        ),
    ]));
    doc.trailer.set("Root", catalog);
    doc.trailer.set("Info", info);
    doc
}

/// Asserts that every object of `expected` exists unchanged in `actual`.
pub fn assert_objects_preserved(expected: &Document<'_>, actual: &Document<'_>) {
    for (id, object) in &expected.objects {
        let found = actual
            .objects
            .get(id)
            .unwrap_or_else(|| panic!("object {id:?} missing after round trip"));
        assert_eq!(found, object, "object {id:?} changed");
    }
}

/// `object` with every string switched to the literal syntax, so that
/// values can be compared regardless of how strings were written.
pub fn normalize<'a>(object: &Object<'a>) -> Object<'a> {
    match object {
        Object::String(bytes, _) => Object::String(bytes.clone(), StringFormat::Literal),
        Object::Array(items) => Object::Array(items.iter().map(normalize).collect()),
        Object::Dictionary(dict) => Object::Dictionary(normalize_dict(dict)),
        Object::Stream(stream) => Object::Stream(Stream {
            dict: normalize_dict(&stream.dict),
            content: stream.content.clone(),
        }),
        other => other.clone(),
    }
}

fn normalize_dict<'a>(dict: &Dictionary<'a>) -> Dictionary<'a> {
    dict.iter()
        .map(|(k, v)| (k.to_vec(), normalize(v)))
        .collect()
}

/// Like [`assert_objects_preserved`] but ignoring the string syntax.
pub fn assert_values_preserved(expected: &Document<'_>, actual: &Document<'_>) {
    for (id, object) in &expected.objects {
        let found = actual
            .objects
            .get(id)
            .unwrap_or_else(|| panic!("object {id:?} missing"));
        assert_eq!(normalize(found), normalize(object), "object {id:?} changed");
    }
}

/// Every stream's decoded content (images as their encoded bytes).
pub fn decoded_streams(doc: &Document<'_>) -> BTreeMap<ObjectId, Vec<u8>> {
    doc.objects
        .iter()
        .filter_map(|(id, object)| {
            let stream = object.as_stream().ok()?;
            if stream.dict.has_type(b"ObjStm") || stream.dict.has_type(b"XRef") {
                return None;
            }
            let data = match stream.decoded_content().ok()? {
                pdfc_core::Decoded::Data(data) | pdfc_core::Decoded::Image { data, .. } => data,
            };
            Some((*id, data))
        })
        .collect()
}

// ----- reference filter encoders (ISO 32000-1 §7.4) -------------------------------

/// PNG row filters (RFC 2083 §6): every row prefixed with its filter type.
/// `filter: None` cycles through types 0–4 row by row.
pub fn png_encode(data: &[u8], row_len: usize, bpp: usize, filter: Option<u8>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut previous = vec![0_u8; row_len];
    for (row_index, row) in data.chunks(row_len).enumerate() {
        let mut current = row.to_vec();
        current.resize(row_len, 0);
        let kind = filter.unwrap_or((row_index % 5) as u8);
        out.push(kind);
        for i in 0..row_len {
            let left = if i >= bpp { current[i - bpp] } else { 0 };
            let up = previous[i];
            let upper_left = if i >= bpp { previous[i - bpp] } else { 0 };
            let predicted = match kind {
                0 => 0,
                1 => left,
                2 => up,
                3 => u16::midpoint(u16::from(left), u16::from(up)) as u8,
                4 => paeth(left, up, upper_left),
                _ => panic!("bad PNG filter"),
            };
            out.push(current[i].wrapping_sub(predicted));
        }
        previous = current;
    }
    out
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

/// TIFF predictor 2 (horizontal differencing) for 8-bit components.
pub fn tiff_encode_8(data: &[u8], row_len: usize, colors: usize) -> Vec<u8> {
    let mut out = data.to_vec();
    for row in out.chunks_mut(row_len) {
        for i in (colors..row.len()).rev() {
            row[i] = row[i].wrapping_sub(row[i - colors]);
        }
    }
    out
}

/// TIFF predictor 2 for 16-bit big-endian components.
pub fn tiff_encode_16(data: &[u8], row_len: usize, colors: usize) -> Vec<u8> {
    let mut out = data.to_vec();
    let step = colors * 2;
    for row in out.chunks_mut(row_len) {
        let mut i = row.len() - row.len() % 2;
        while i >= step + 2 {
            i -= 2;
            let here = u16::from_be_bytes([row[i], row[i + 1]]);
            let left = u16::from_be_bytes([row[i - step], row[i - step + 1]]);
            let diff = here.wrapping_sub(left).to_be_bytes();
            row[i] = diff[0];
            row[i + 1] = diff[1];
        }
    }
    out
}

/// TIFF predictor 2 for sub-byte components (`bits` of 1, 2 or 4).
pub fn tiff_encode_bits(
    data: &[u8],
    row_len: usize,
    colors: usize,
    columns: usize,
    bits: usize,
) -> Vec<u8> {
    let mut out = data.to_vec();
    let mask = (1_u16 << bits) - 1;
    let get = |line: &[u8], sample: usize| -> u16 {
        let bit = sample * bits;
        (u16::from(line[bit / 8]) >> (8 - bits - bit % 8)) & mask
    };
    for (src, dst) in data.chunks(row_len).zip(out.chunks_mut(row_len)) {
        for sample in colors..colors * columns {
            let diff = get(src, sample).wrapping_sub(get(src, sample - colors)) & mask;
            let bit = sample * bits;
            let shift = 8 - bits - bit % 8;
            let byte = &mut dst[bit / 8];
            *byte = (*byte & !((mask << shift) as u8)) | ((diff << shift) as u8);
        }
    }
    out
}

/// LZW encoder (ISO 32000-1 §7.4.4.2): 9–12-bit codes, MSB first, a clear
/// code at the start and whenever the table fills, and an EOD code.
/// `early_change` selects the `/EarlyChange` behaviour.
pub fn lzw_encode(data: &[u8], early_change: bool) -> Vec<u8> {
    struct Bits {
        out: Vec<u8>,
        acc: u32,
        n: u32,
    }
    impl Bits {
        fn put(&mut self, code: u16, width: u32) {
            self.acc = (self.acc << width) | u32::from(code);
            self.n += width;
            while self.n >= 8 {
                self.n -= 8;
                self.out.push((self.acc >> self.n) as u8);
            }
            self.acc &= (1 << self.n) - 1;
        }
        fn flush(mut self) -> Vec<u8> {
            if self.n > 0 {
                self.out.push((self.acc << (8 - self.n)) as u8);
            }
            self.out
        }
    }
    let early = u32::from(early_change);
    let mut bits = Bits {
        out: Vec::new(),
        acc: 0,
        n: 0,
    };
    let mut table: HashMap<(u16, u8), u16> = HashMap::new();
    let mut next: u32 = 258;
    let mut width: u32 = 9;
    bits.put(256, width);
    let mut current: Option<u16> = None;
    for &byte in data {
        let Some(code) = current else {
            current = Some(u16::from(byte));
            continue;
        };
        if let Some(&found) = table.get(&(code, byte)) {
            current = Some(found);
            continue;
        }
        bits.put(code, width);
        // The decoder learns this entry one code later, so the width
        // switch happens when the *next* entry would no longer fit.
        table.insert((code, byte), next as u16);
        next += 1;
        if next + early > (1 << width) && width < 12 {
            width += 1;
        }
        if next == 4096 {
            // Table full: start over.
            bits.put(256, width);
            table.clear();
            next = 258;
            width = 9;
        }
        current = Some(u16::from(byte));
    }
    if let Some(code) = current {
        bits.put(code, width);
        next += 1;
        if next + early > (1 << width) && width < 12 {
            width += 1;
        }
    }
    bits.put(257, width);
    bits.flush()
}

/// ASCII85 encoder (ISO 32000-1 §7.4.3) with `z` for zero groups and the
/// `~>` end marker.
pub fn ascii85_encode(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for chunk in data.chunks(4) {
        let mut group = [0_u8; 4];
        group[..chunk.len()].copy_from_slice(chunk);
        let value = u32::from_be_bytes(group);
        if chunk.len() == 4 && value == 0 {
            out.push(b'z');
            continue;
        }
        let mut digits = [0_u8; 5];
        let mut v = value;
        for slot in digits.iter_mut().rev() {
            *slot = (v % 85) as u8 + b'!';
            v /= 85;
        }
        out.extend_from_slice(&digits[..=chunk.len()]);
    }
    out.extend_from_slice(b"~>");
    out
}

/// `RunLengthDecode` encoder (ISO 32000-1 §7.4.5).
pub fn runlength_encode(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let mut run = 1;
        while i + run < data.len() && data[i + run] == data[i] && run < 128 {
            run += 1;
        }
        if run >= 2 {
            out.push((257 - run) as u8);
            out.push(data[i]);
            i += run;
            continue;
        }
        let start = i;
        while i < data.len() && i - start < 128 && !(i + 1 < data.len() && data[i + 1] == data[i]) {
            i += 1;
        }
        if i == start {
            i += 1;
        }
        out.push((i - start - 1) as u8);
        out.extend_from_slice(&data[start..i]);
    }
    out.push(128);
    out
}

/// `ASCIIHexDecode` encoder with the `>` end marker.
pub fn hex_encode(data: &[u8]) -> Vec<u8> {
    let mut out: Vec<u8> = data
        .iter()
        .flat_map(|b| format!("{b:02X}").into_bytes())
        .collect();
    out.push(b'>');
    out
}
