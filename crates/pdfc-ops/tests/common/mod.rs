//! Shared fixtures for the pdfc-ops integration tests.
//!
//! Every input PDF is built in-test with `pdfc-core`'s writer, so the tests
//! need nothing beyond the crate's own dependencies. Byte-level helpers then
//! derive the variants the operations must refuse (incremental updates,
//! repaired cross-reference data, broken object accounting, encryption).

#![allow(dead_code, unreachable_pub)]

use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};

// ----- small constructors ------------------------------------------------------

pub fn name(value: &str) -> Object<'static> {
    Object::name(value)
}

pub fn int_array(values: &[i64]) -> Object<'static> {
    Object::Array(values.iter().map(|&v| Object::Integer(v)).collect())
}

pub fn dict<const N: usize>(entries: [(&str, Object<'static>); N]) -> Dictionary<'static> {
    Dictionary::from_iter(entries)
}

pub fn content_text(tag: &str, page: usize) -> String {
    format!("BT /F1 12 Tf 72 700 Td ({tag} page {page}) Tj ET")
}

/// Sets `/Root` and serialises `doc` classically or compactly.
pub fn finish(doc: &Document<'_>, modern: bool) -> Vec<u8> {
    if modern {
        doc.save_modern()
    } else {
        doc.save()
    }
}

// ----- flat documents ----------------------------------------------------------

/// One page of a [`flat_pdf`].
#[derive(Clone, Debug)]
pub struct PageSpec {
    pub text: String,
    pub media_box: [i64; 4],
    pub rotate: Option<i64>,
}

impl PageSpec {
    pub fn new(text: impl Into<String>, media_box: [i64; 4], rotate: Option<i64>) -> Self {
        Self {
            text: text.into(),
            media_box,
            rotate,
        }
    }
}

/// A document whose pages are direct kids of the root `/Pages` node; every
/// attribute is set on the page itself. Returns the document (not saved).
pub fn flat_document(version: &str, pages: &[PageSpec]) -> Document<'static> {
    let mut doc = Document::with_version(version);
    let pages_id = doc.new_object_id();
    let mut kids = Vec::new();
    for spec in pages {
        let content = doc.add_object(Stream::new(
            Dictionary::new(),
            spec.text.clone().into_bytes(),
        ));
        let mut page = dict([
            ("Type", name("Page")),
            ("Parent", Object::Reference(pages_id)),
            ("MediaBox", int_array(&spec.media_box)),
            ("Contents", Object::Reference(content)),
            ("Resources", Object::Dictionary(Dictionary::new())),
        ]);
        if let Some(rotate) = spec.rotate {
            page.set("Rotate", rotate);
        }
        kids.push(Object::Reference(doc.add_object(page)));
    }
    let count = kids.len();
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dict([
            ("Type", name("Pages")),
            ("Kids", Object::Array(kids)),
            ("Count", Object::from(count)),
        ])),
    );
    let catalog = doc.add_object(dict([
        ("Type", name("Catalog")),
        ("Pages", Object::Reference(pages_id)),
    ]));
    doc.trailer.set("Root", catalog);
    doc
}

/// [`flat_document`] with `count` pages of text `"{tag} page {n}"` (1-based),
/// letter-sized, saved classically.
pub fn flat_pdf(tag: &str, version: &str, count: usize) -> Vec<u8> {
    let pages: Vec<PageSpec> = (1..=count)
        .map(|n| PageSpec::new(content_text(tag, n), [0, 0, 612, 792], None))
        .collect();
    flat_document(version, &pages).save()
}

/// A one-page document whose catalog carries an extra `key`.
pub fn pdf_with_catalog_entry(key: &str, value: Object<'_>) -> Vec<u8> {
    let mut doc = flat_document("1.7", &[PageSpec::new("x", [0, 0, 100, 100], None)]);
    let root = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
    doc.get_dictionary_mut(root).unwrap().set(key, value);
    doc.save()
}

// ----- the rich document ---------------------------------------------------------

/// Stored byte lengths of every stream in a [`rich_pdf`], by category.
#[derive(Clone, Copy, Debug)]
pub struct RichSizes {
    pub images: u64,
    pub fonts: u64,
    pub page_content: u64,
    pub metadata: u64,
    pub other: u64,
}

/// A three-page document exercising inheritance, annotations, fonts,
/// images and metadata.
///
/// Page tree:
/// ```text
/// root /Pages  MediaBox [0 0 612 792] CropBox [10 10 602 782] Rotate 90 Resources R
/// ├── page 1   (inherits everything)                 annotations: link, text+popup
/// └── /Pages   MediaBox [0 0 300 400] Rotate 270
///     ├── page 2 (inherits MediaBox/Rotate from the middle node, the rest from root)
///     └── page 3 own MediaBox [0 0 200 200], own Rotate 180, Resources null
/// ```
/// Page 1's annotations: a `/Link` with `/Dest [page3 /Fit]`, a `/Link`
/// with a `/GoTo` action to page 2, and a `/Text` annotation with an
/// `/AP` appearance stream and a `/Popup`. Page 2's content is
/// Flate-compressed and split across an array of two streams. The catalog
/// has an XML `/Metadata` stream; the resources hold a TrueType font with
/// `/FontFile2` and an image `XObject`.
pub struct RichPdf {
    pub bytes: Vec<u8>,
    pub sizes: RichSizes,
    pub page_texts: [String; 3],
}

pub const ROOT_MEDIA_BOX: [i64; 4] = [0, 0, 612, 792];
pub const ROOT_CROP_BOX: [i64; 4] = [10, 10, 602, 782];
pub const MIDDLE_MEDIA_BOX: [i64; 4] = [0, 0, 300, 400];
pub const PAGE3_MEDIA_BOX: [i64; 4] = [0, 0, 200, 200];
/// Effective `/Rotate` of pages 1–3 of a [`rich_pdf`].
pub const RICH_ROTATIONS: [i64; 3] = [90, 270, 180];
/// Effective `/MediaBox` of pages 1–3 of a [`rich_pdf`].
pub const RICH_MEDIA_BOXES: [[i64; 4]; 3] = [ROOT_MEDIA_BOX, MIDDLE_MEDIA_BOX, PAGE3_MEDIA_BOX];

pub fn rich_pdf(tag: &str, version: &str, modern: bool) -> RichPdf {
    rich_pdf_with(tag, version, modern, |_, _| {})
}

/// Like [`rich_pdf`], with a hook that can edit the document (given the
/// three page ids) before it is saved.
pub fn rich_pdf_with(
    tag: &str,
    version: &str,
    modern: bool,
    edit: impl FnOnce(&mut Document<'_>, [ObjectId; 3]),
) -> RichPdf {
    let mut doc = Document::with_version(version);
    let root_pages = doc.new_object_id();
    let middle_pages = doc.new_object_id();
    let page_ids = [
        doc.new_object_id(),
        doc.new_object_id(),
        doc.new_object_id(),
    ];

    // Fonts and images.
    let font_program = vec![0xA5_u8; 321];
    let font_file = doc.add_object(Stream::new(
        dict([("Length1", Object::Integer(321))]),
        font_program,
    ));
    let descriptor = doc.add_object(dict([
        ("Type", name("FontDescriptor")),
        ("FontName", name("TestSans")),
        ("Flags", Object::Integer(32)),
        ("FontFile2", Object::Reference(font_file)),
    ]));
    let font = doc.add_object(dict([
        ("Type", name("Font")),
        ("Subtype", name("TrueType")),
        ("BaseFont", name("TestSans")),
        ("FontDescriptor", Object::Reference(descriptor)),
    ]));
    let image = doc.add_object(Stream::new(
        dict([
            ("Type", name("XObject")),
            ("Subtype", name("Image")),
            ("Width", Object::Integer(4)),
            ("Height", Object::Integer(4)),
            ("ColorSpace", name("DeviceRGB")),
            ("BitsPerComponent", Object::Integer(8)),
        ]),
        (0..48_u8).collect(),
    ));
    let resources = doc.add_object(dict([
        (
            "Font",
            Object::Dictionary(dict([("F1", Object::Reference(font))])),
        ),
        (
            "XObject",
            Object::Dictionary(dict([("Im0", Object::Reference(image))])),
        ),
    ]));

    // Page contents.
    let texts = [
        content_text(tag, 1),
        content_text(tag, 2),
        content_text(tag, 3),
    ];
    let content1 = doc.add_object(Stream::new(
        Dictionary::new(),
        texts[0].clone().into_bytes(),
    ));
    let (head, tail) = texts[1].split_at(texts[1].len() / 2);
    let mut compressed = Stream::new(Dictionary::new(), head.as_bytes().to_vec());
    compressed.compress(6);
    let compressed_len = compressed.content.len() as u64;
    let content2a = doc.add_object(compressed);
    let content2b = doc.add_object(Stream::new(Dictionary::new(), tail.as_bytes().to_vec()));
    let content3 = doc.add_object(Stream::new(
        Dictionary::new(),
        texts[2].clone().into_bytes(),
    ));

    // Annotations on page 1.
    let appearance = doc.add_object(Stream::new(
        dict([
            ("Type", name("XObject")),
            ("Subtype", name("Form")),
            ("BBox", int_array(&[0, 0, 20, 20])),
        ]),
        b"0 0 1 rg 0 0 20 20 re f".to_vec(),
    ));
    let text_annot = doc.new_object_id();
    let popup = doc.add_object(dict([
        ("Type", name("Annot")),
        ("Subtype", name("Popup")),
        ("Rect", int_array(&[100, 100, 200, 150])),
        ("Parent", Object::Reference(text_annot)),
        ("P", Object::Reference(page_ids[0])),
    ]));
    doc.objects.insert(
        text_annot,
        Object::Dictionary(dict([
            ("Type", name("Annot")),
            ("Subtype", name("Text")),
            ("Rect", int_array(&[50, 50, 70, 70])),
            ("Contents", Object::string_literal("note")),
            ("P", Object::Reference(page_ids[0])),
            ("Popup", Object::Reference(popup)),
            (
                "AP",
                Object::Dictionary(dict([("N", Object::Reference(appearance))])),
            ),
        ])),
    );
    let link_dest = doc.add_object(dict([
        ("Type", name("Annot")),
        ("Subtype", name("Link")),
        ("Rect", int_array(&[0, 0, 10, 10])),
        ("P", Object::Reference(page_ids[0])),
        (
            "Dest",
            Object::Array(vec![Object::Reference(page_ids[2]), name("Fit")]),
        ),
    ]));
    let link_goto = doc.add_object(dict([
        ("Type", name("Annot")),
        ("Subtype", name("Link")),
        ("Rect", int_array(&[10, 0, 20, 10])),
        ("P", Object::Reference(page_ids[0])),
        (
            "A",
            Object::Dictionary(dict([
                ("S", name("GoTo")),
                (
                    "D",
                    Object::Array(vec![
                        Object::Reference(page_ids[1]),
                        name("XYZ"),
                        Object::Integer(0),
                        Object::Integer(0),
                        Object::Integer(0),
                    ]),
                ),
            ])),
        ),
    ]));

    // Pages.
    doc.objects.insert(
        page_ids[0],
        Object::Dictionary(dict([
            ("Type", name("Page")),
            ("Parent", Object::Reference(root_pages)),
            ("Contents", Object::Reference(content1)),
            (
                "Annots",
                Object::Array(vec![
                    Object::Reference(link_dest),
                    Object::Reference(link_goto),
                    Object::Reference(text_annot),
                    Object::Reference(popup),
                ]),
            ),
        ])),
    );
    doc.objects.insert(
        page_ids[1],
        Object::Dictionary(dict([
            ("Type", name("Page")),
            ("Parent", Object::Reference(middle_pages)),
            (
                "Contents",
                Object::Array(vec![
                    Object::Reference(content2a),
                    Object::Reference(content2b),
                ]),
            ),
        ])),
    );
    doc.objects.insert(
        page_ids[2],
        Object::Dictionary(dict([
            ("Type", name("Page")),
            ("Parent", Object::Reference(middle_pages)),
            ("Contents", Object::Reference(content3)),
            ("MediaBox", int_array(&PAGE3_MEDIA_BOX)),
            ("Rotate", Object::Integer(180)),
            ("Resources", Object::Null),
        ])),
    );
    doc.objects.insert(
        middle_pages,
        Object::Dictionary(dict([
            ("Type", name("Pages")),
            ("Parent", Object::Reference(root_pages)),
            (
                "Kids",
                Object::Array(vec![
                    Object::Reference(page_ids[1]),
                    Object::Reference(page_ids[2]),
                ]),
            ),
            ("Count", Object::Integer(2)),
            ("MediaBox", int_array(&MIDDLE_MEDIA_BOX)),
            ("Rotate", Object::Integer(270)),
        ])),
    );
    doc.objects.insert(
        root_pages,
        Object::Dictionary(dict([
            ("Type", name("Pages")),
            (
                "Kids",
                Object::Array(vec![
                    Object::Reference(page_ids[0]),
                    Object::Reference(middle_pages),
                ]),
            ),
            ("Count", Object::Integer(3)),
            ("MediaBox", int_array(&ROOT_MEDIA_BOX)),
            ("CropBox", int_array(&ROOT_CROP_BOX)),
            ("Rotate", Object::Integer(90)),
            ("Resources", Object::Reference(resources)),
        ])),
    );

    let metadata_xml = b"<?xpacket begin='' id='W5M0MpCehiHzreSzNTczkc9d'?><x:xmpmeta xmlns:x='adobe:ns:meta/'/><?xpacket end='w'?>".to_vec();
    let metadata_len = metadata_xml.len() as u64;
    let metadata = doc.add_object(Stream::new(
        dict([("Type", name("Metadata")), ("Subtype", name("XML"))]),
        metadata_xml,
    ));
    let catalog = doc.add_object(dict([
        ("Type", name("Catalog")),
        ("Pages", Object::Reference(root_pages)),
        ("Metadata", Object::Reference(metadata)),
    ]));
    doc.trailer.set("Root", catalog);

    edit(&mut doc, page_ids);

    let sizes = RichSizes {
        images: 48,
        fonts: 321,
        page_content: texts[0].len() as u64
            + compressed_len
            + tail.len() as u64
            + texts[2].len() as u64,
        metadata: metadata_len,
        other: b"0 0 1 rg 0 0 20 20 re f".len() as u64,
    };
    RichPdf {
        bytes: finish(&doc, modern),
        sizes,
        page_texts: texts,
    }
}

// ----- reading results back ------------------------------------------------------

pub fn load(bytes: &[u8]) -> Document<'static> {
    Document::load(bytes)
        .expect("output must reload")
        .into_owned()
}

/// The decoded, concatenated content of a page (`/Contents` may be a stream
/// or an array of streams).
pub fn page_content(doc: &Document<'_>, page: ObjectId) -> String {
    let dict = doc.get_dictionary(page).unwrap();
    let contents = dict.get(b"Contents").unwrap();
    let refs: Vec<ObjectId> = match doc.dereference(contents) {
        Object::Array(items) => items.iter().map(|o| o.as_reference().unwrap()).collect(),
        _ => vec![contents.as_reference().unwrap()],
    };
    let mut text = Vec::new();
    for id in refs {
        let stream = doc.get_object(id).unwrap().as_stream().unwrap();
        text.extend(stream.decoded_content().unwrap().into_data().unwrap());
    }
    String::from_utf8(text).unwrap()
}

/// Every page's decoded content, in page order.
pub fn page_contents(bytes: &[u8]) -> Vec<String> {
    let doc = load(bytes);
    doc.page_ids()
        .into_iter()
        .map(|id| page_content(&doc, id))
        .collect()
}

/// The value of `key` set directly on the page (no inheritance), resolved.
pub fn own<'a, 'd>(doc: &'a Document<'d>, page: ObjectId, key: &[u8]) -> Option<&'a Object<'d>> {
    let value = doc.get_dictionary(page).ok()?.get(key).ok()?;
    Some(doc.dereference(value))
}

/// The value of `key` on the page or its nearest ancestor.
pub fn inherited<'a, 'd>(
    doc: &'a Document<'d>,
    page: ObjectId,
    key: &[u8],
) -> Option<&'a Object<'d>> {
    let mut current = Some(page);
    let mut steps = 0;
    while let Some(id) = current {
        steps += 1;
        assert!(steps < 64, "parent chain too long");
        let dict = doc.get_dictionary(id).ok()?;
        if let Ok(value) = dict.get(key) {
            let value = doc.dereference(value);
            if !matches!(value, Object::Null) {
                return Some(value);
            }
        }
        current = dict.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
    }
    None
}

pub fn as_ints(object: &Object<'_>) -> Vec<i64> {
    object
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o.as_i64().unwrap())
        .collect()
}

// ----- deterministic randomness -------------------------------------------------------

/// xorshift64, for reproducible mutation loops.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    pub fn below(&mut self, bound: usize) -> usize {
        (self.next_u64() % bound.max(1) as u64) as usize
    }
}

/// A random structural mutation of `input`: a bit flip, a truncation, a
/// deleted range, an inserted junk run, or an overwritten digit.
pub fn mutate(input: &[u8], rng: &mut Rng) -> Vec<u8> {
    let mut out = input.to_vec();
    if out.is_empty() {
        return out;
    }
    match rng.below(5) {
        0 => {
            let at = rng.below(out.len());
            out[at] ^= 1 << rng.below(8);
        }
        1 => out.truncate(rng.below(out.len())),
        2 => {
            let start = rng.below(out.len());
            let end = (start + 1 + rng.below(64)).min(out.len());
            out.drain(start..end);
        }
        3 => {
            let at = rng.below(out.len());
            let junk: Vec<u8> = (0..=rng.below(16)).map(|_| rng.next_u64() as u8).collect();
            out.splice(at..at, junk);
        }
        _ => {
            let digits: Vec<usize> = out
                .iter()
                .enumerate()
                .filter(|(_, b)| b.is_ascii_digit())
                .map(|(i, _)| i)
                .collect();
            if !digits.is_empty() {
                let at = digits[rng.below(digits.len())];
                out[at] = b'0' + rng.below(10) as u8;
            }
        }
    }
    out
}

// ----- byte-level variants ---------------------------------------------------------

fn find_last(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).rposition(|w| w == needle)
}

fn skip_ws(bytes: &[u8], mut pos: usize) -> usize {
    while bytes.get(pos).is_some_and(u8::is_ascii_whitespace) {
        pos += 1;
    }
    pos
}

fn read_int(bytes: &[u8], pos: usize) -> (u64, usize) {
    let start = skip_ws(bytes, pos);
    let mut end = start;
    while bytes.get(end).is_some_and(u8::is_ascii_digit) {
        end += 1;
    }
    let value = std::str::from_utf8(&bytes[start..end])
        .unwrap()
        .parse()
        .unwrap();
    (value, end)
}

/// The offset after the last `startxref`.
pub fn startxref(bytes: &[u8]) -> u64 {
    let at = find_last(bytes, b"startxref").unwrap() + b"startxref".len();
    read_int(bytes, at).0
}

/// The last `/Root N G R` in the file.
pub fn trailer_root(bytes: &[u8]) -> (u64, u64) {
    let at = find_last(bytes, b"/Root").unwrap() + b"/Root".len();
    let (number, after) = read_int(bytes, at);
    let (generation, _) = read_int(bytes, after);
    (number, generation)
}

/// The last `/Size N` in the file.
pub fn trailer_size(bytes: &[u8]) -> u64 {
    let at = find_last(bytes, b"/Size").unwrap() + b"/Size".len();
    read_int(bytes, at).0
}

/// Appends an incremental update (a new `/Info` object and a second
/// cross-reference section chained with `/Prev`). Works on classic and
/// cross-reference-stream files.
pub fn append_incremental_update(bytes: &[u8]) -> Vec<u8> {
    let prev = startxref(bytes);
    let (root_number, root_generation) = trailer_root(bytes);
    let number = trailer_size(bytes);
    let mut out = bytes.to_vec();
    if out.last() != Some(&b'\n') {
        out.push(b'\n');
    }
    let object_offset = out.len();
    out.extend_from_slice(format!("{number} 0 obj\n<</Producer (update)>>\nendobj\n").as_bytes());
    let xref_offset = out.len();
    out.extend_from_slice(
        format!(
            "xref\n0 1\n0000000000 65535 f \n{number} 1\n{object_offset:010} 00000 n \n\
             trailer\n<</Size {size}/Root {root_number} {root_generation} R/Info {number} 0 R/Prev {prev}>>\n\
             startxref\n{xref_offset}\n%%EOF\n",
            size = number + 1
        )
        .as_bytes(),
    );
    out
}

/// Points `startxref` at garbage so the loader must rebuild the
/// cross-reference data by scanning the file.
pub fn break_startxref(bytes: &[u8]) -> Vec<u8> {
    let at = find_last(bytes, b"startxref").unwrap() + b"startxref".len();
    let mut out = bytes[..at].to_vec();
    out.extend_from_slice(b"\n1\n%%EOF\n");
    out
}

/// Byte range of the cross-reference line for object `number` in the last
/// classic table (which must start at subsection `0 N`).
fn xref_line(bytes: &[u8], number: usize) -> std::ops::Range<usize> {
    let table = find_last(bytes, b"\nxref\n").unwrap() + 1;
    let mut lines = bytes[table..]
        .split(|&b| b == b'\n')
        .scan(table, |pos, line| {
            let start = *pos;
            *pos += line.len() + 1;
            Some(start..start + line.len())
        });
    lines.next(); // "xref"
    lines.next(); // "0 N"
    lines.nth(number).unwrap()
}

/// Rewrites the offset of object `number` (not object 1) in a classic
/// table so that it points at object 1; the loader finds the wrong object
/// there and relocates the right one by scanning.
pub fn corrupt_entry_offset(bytes: &[u8], number: usize) -> Vec<u8> {
    assert_ne!(number, 1);
    let line = xref_line(bytes, number);
    let first = xref_line(bytes, 1);
    let mut out = bytes.to_vec();
    out.copy_within(first.start..first.start + 10, line.start);
    out
}

/// Adds an in-use classic-table entry for an object that does not exist
/// anywhere in the file, as a second subsection before `trailer`.
pub fn add_dangling_entry(bytes: &[u8]) -> Vec<u8> {
    let size = trailer_size(bytes);
    let at = find_last(bytes, b"trailer").unwrap();
    let mut out = bytes[..at].to_vec();
    out.extend_from_slice(format!("{size} 1\n0000000009 00000 n \n").as_bytes());
    out.extend_from_slice(&bytes[at..]);
    out
}

/// A classic table entry whose generation does not match the object in
/// the file (the object at that offset is generation 0).
pub fn mismatch_entry_generation(bytes: &[u8], number: usize) -> Vec<u8> {
    let line = xref_line(bytes, number);
    let mut out = bytes.to_vec();
    out[line.start + 11..line.start + 16].copy_from_slice(b"00001");
    out
}

// ----- encryption ------------------------------------------------------------------

/// Algorithm 2 padding string (ISO 32000-1 §7.6.3.3, step a).
const PASSWORD_PAD: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08,
    0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

/// MD5 (RFC 1321), only for building encrypted fixtures.
pub fn md5(message: &[u8]) -> [u8; 16] {
    const SHIFTS: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    // RFC 1321 §3.4: T[i] = floor(4294967296 * abs(sin(i))).
    let table: [u32; 64] =
        std::array::from_fn(|i| ((i as f64 + 1.0).sin().abs() * 4_294_967_296.0) as u32);
    let mut data = message.to_vec();
    data.push(0x80);
    while data.len() % 64 != 56 {
        data.push(0);
    }
    data.extend_from_slice(&((message.len() as u64).wrapping_mul(8)).to_le_bytes());
    let mut state: [u32; 4] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476];
    for block in data.as_chunks::<64>().0 {
        let words: [u32; 16] = std::array::from_fn(|i| {
            u32::from_le_bytes(block[i * 4..i * 4 + 4].try_into().unwrap())
        });
        let [mut a, mut b, mut c, mut d] = state;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f
                .wrapping_add(a)
                .wrapping_add(table[i])
                .wrapping_add(words[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(SHIFTS[i]));
        }
        for (slot, value) in state.iter_mut().zip([a, b, c, d]) {
            *slot = slot.wrapping_add(value);
        }
    }
    let mut out = [0; 16];
    for (chunk, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
    out
}

/// RC4, only for building encrypted fixtures.
pub fn rc4(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut s: [u8; 256] = std::array::from_fn(|i| i as u8);
    let mut j = 0_u8;
    for i in 0..256 {
        j = j.wrapping_add(s[i]).wrapping_add(key[i % key.len()]);
        s.swap(i, j as usize);
    }
    let (mut i, mut j) = (0_u8, 0_u8);
    data.iter()
        .map(|&byte| {
            i = i.wrapping_add(1);
            j = j.wrapping_add(s[i as usize]);
            s.swap(i as usize, j as usize);
            byte ^ s[s[i as usize].wrapping_add(s[j as usize]) as usize]
        })
        .collect()
}

fn hex_string(bytes: &[u8]) -> Object<'static> {
    Object::String(bytes.to_vec(), StringFormat::Hexadecimal)
}

/// Encrypts `doc` with the standard security handler, revision 2 (40-bit
/// RC4) and an **empty user password**, so loaders decrypt it on load
/// (`was_encrypted`). Strings and streams are encrypted per Algorithm 1.
pub fn encrypt_with_empty_password(doc: &mut Document<'_>) {
    let file_id = *b"pdfc-ops-test-id";
    let owner = [0x42_u8; 32];
    let permissions: i32 = -44;
    let mut input = PASSWORD_PAD.to_vec();
    input.extend_from_slice(&owner);
    input.extend_from_slice(&permissions.to_le_bytes());
    input.extend_from_slice(&file_id);
    let key = md5(&input)[..5].to_vec();
    let user = rc4(&key, &PASSWORD_PAD);

    for (&(number, generation), object) in &mut doc.objects {
        let mut object_key = key.clone();
        object_key.extend_from_slice(&number.to_le_bytes()[..3]);
        object_key.extend_from_slice(&generation.to_le_bytes());
        let object_key = md5(&object_key)[..10].to_vec();
        encrypt_object(object, &object_key);
    }
    doc.trailer.set(
        "Encrypt",
        Object::Dictionary(dict([
            ("Filter", name("Standard")),
            ("V", Object::Integer(1)),
            ("R", Object::Integer(2)),
            ("Length", Object::Integer(40)),
            ("O", hex_string(&owner)),
            ("U", hex_string(&user)),
            ("P", Object::Integer(i64::from(permissions))),
        ])),
    );
    doc.trailer.set(
        "ID",
        Object::Array(vec![hex_string(&file_id), hex_string(&file_id)]),
    );
}

fn encrypt_object(object: &mut Object<'_>, key: &[u8]) {
    match object {
        Object::String(bytes, _) => *bytes = rc4(key, bytes),
        Object::Array(items) => items.iter_mut().for_each(|item| encrypt_object(item, key)),
        Object::Dictionary(dict) => {
            for (_, value) in dict.iter_mut() {
                encrypt_object(value, key);
            }
        }
        Object::Stream(stream) => {
            for (_, value) in stream.dict.iter_mut() {
                encrypt_object(value, key);
            }
            stream.content = rc4(key, &stream.content).into();
        }
        _ => {}
    }
}

/// Marks `doc` as encrypted with a password nobody supplies: the loader
/// cannot derive a key, so the document stays encrypted (`is_encrypted`).
pub fn encrypt_with_unknown_password(doc: &mut Document<'_>) {
    doc.trailer.set(
        "Encrypt",
        Object::Dictionary(dict([
            ("Filter", name("Standard")),
            ("V", Object::Integer(1)),
            ("R", Object::Integer(2)),
            ("O", hex_string(&[0x11; 32])),
            ("U", hex_string(&[0x22; 32])),
            ("P", Object::Integer(-4)),
        ])),
    );
    doc.trailer
        .set("ID", Object::Array(vec![hex_string(b"0123456789abcdef")]));
}
