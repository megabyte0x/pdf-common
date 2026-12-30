//! Writing a PDF one object at a time.
//!
//! [`Document::save_modern`] needs the whole document in memory, and
//! returns the whole file in memory. [`ObjectWriter`] writes the same
//! layout (non-stream objects packed into compressed object streams, a
//! compressed cross-reference stream) while the caller hands over one
//! object after another and may forget each as soon as it is written.
//! What the writer keeps per object is its place in the file.
//!
//! [`Document::save_modern`]: crate::Document::save_modern

use std::io::Write;

use crate::dictionary::Dictionary;
use crate::error::Result;
use crate::object::{Object, ObjectId, StringFormat};
use crate::writer::{
    BINARY_MARKER, COMPRESSION_LEVEL, IDENTIFIER_SAMPLE_BYTES, OBJECTS_PER_STREAM, STREAM_END,
    XrefRows, byte_width, header_version, push_be, write_indirect, write_object_with,
    write_stream_head, write_stream_object, write_usize, write_xref_stream_object, xref_ranges_of,
};

/// Marks a [`Slot`] whose object lies in an object stream.
const PACKED: u64 = 1 << 63;

/// Where one object was written: 16 bytes per object of the file.
#[derive(Clone, Copy, Debug)]
struct Slot {
    number: u32,
    /// The generation of an object written in full, or the index of a
    /// packed object in its object stream.
    low: u32,
    /// The offset of an object written in full, or [`PACKED`] and the
    /// number of the object stream.
    high: u64,
}

const _: () = assert!(size_of::<Slot>() == 16);

impl Slot {
    const fn is_packed(self) -> bool {
        self.high & PACKED != 0
    }

    /// The second and third field of the cross-reference row.
    const fn fields(self) -> (usize, usize) {
        ((self.high & !PACKED) as usize, self.low as usize)
    }
}

/// The objects waiting to be written as one object stream.
#[derive(Debug, Default)]
struct Group {
    numbers: Vec<u32>,
    /// The `number offset` pairs.
    header: Vec<u8>,
    body: Vec<u8>,
}

/// Writes a PDF with object streams and a cross-reference stream, one
/// object at a time.
///
/// Every object is handed over once, by [`ObjectWriter::write_object`]
/// (written in full) or [`ObjectWriter::pack_object`] (collected into an
/// object stream, which [`ObjectWriter::flush_packed`] writes).
/// [`ObjectWriter::finish`] writes the cross-reference stream. The caller
/// chooses all object numbers, those of the object streams and of the
/// cross-reference stream included.
///
/// The target receives many small writes: wrap a file in a
/// [`std::io::BufWriter`].
///
/// # Examples
/// ```
/// use pdfc_core::{Dictionary, Document, Object, ObjectWriter};
/// let mut writer = ObjectWriter::new(Vec::new(), "1.7").unwrap();
/// let pages = Dictionary::from_iter([
///     ("Type", Object::name("Pages")),
///     ("Kids", Object::Array(vec![])),
///     ("Count", Object::Integer(0)),
/// ]);
/// let catalog = Dictionary::from_iter([
///     ("Type", Object::name("Catalog")),
///     ("Pages", Object::Reference((2, 0))),
/// ]);
/// writer.pack_object(1, &Object::Dictionary(catalog)).unwrap();
/// writer.pack_object(2, &Object::Dictionary(pages)).unwrap();
/// writer.flush_packed(3).unwrap();
/// let trailer = Dictionary::from_iter([("Root", Object::Reference((1, 0)))]);
/// let bytes = writer.finish(&trailer, 4).unwrap();
/// let document = Document::load(&bytes).unwrap();
/// assert!(document.catalog().is_ok());
/// ```
#[derive(Debug)]
pub struct ObjectWriter<W: Write> {
    target: W,
    /// Bytes written so far.
    written: usize,
    slots: Vec<Slot>,
    /// The bytes of the object being written, reused between objects.
    scratch: Vec<u8>,
    group: Group,
    /// The first bytes of the file, for a generated file identifier.
    head: Vec<u8>,
    /// The last bytes written, at most twice the sample.
    tail: Vec<u8>,
    pdf20: bool,
}

impl<W: Write> ObjectWriter<W> {
    /// The most objects one object stream holds: call
    /// [`ObjectWriter::flush_packed`] when [`ObjectWriter::packed_objects`]
    /// reaches it.
    pub const PACKED_OBJECTS_MAX: usize = OBJECTS_PER_STREAM;

    /// Starts a file of the given version (raised to at least 1.5, which
    /// its cross-reference stream needs) by writing the header.
    ///
    /// # Errors
    /// Only I/O errors from `target`.
    pub fn new(target: W, version: &str) -> Result<Self> {
        let version = header_version(version, true);
        let mut writer = Self {
            target,
            written: 0,
            slots: Vec::new(),
            scratch: Vec::new(),
            group: Group::default(),
            head: Vec::new(),
            tail: Vec::new(),
            pdf20: version
                .as_bytes()
                .first()
                .is_some_and(|&major| major >= b'2'),
        };
        let mut header = Vec::with_capacity(24);
        header.extend_from_slice(b"%PDF-");
        header.extend_from_slice(version.as_bytes());
        header.push(b'\n');
        header.extend_from_slice(BINARY_MARKER);
        writer.emit(&header)?;
        Ok(writer)
    }

    /// Bytes written so far.
    #[must_use]
    pub const fn written(&self) -> usize {
        self.written
    }

    /// Hands `bytes` to the target and keeps the samples for the file
    /// identifier.
    fn emit(&mut self, bytes: &[u8]) -> Result<()> {
        self.target.write_all(bytes)?;
        self.written += bytes.len();
        let room = IDENTIFIER_SAMPLE_BYTES - self.head.len();
        self.head.extend_from_slice(&bytes[..bytes.len().min(room)]);
        if bytes.len() >= IDENTIFIER_SAMPLE_BYTES {
            self.tail.clear();
            self.tail
                .extend_from_slice(&bytes[bytes.len() - IDENTIFIER_SAMPLE_BYTES..]);
        } else {
            if self.tail.len() + bytes.len() > 2 * IDENTIFIER_SAMPLE_BYTES {
                let surplus = self.tail.len() - IDENTIFIER_SAMPLE_BYTES;
                self.tail.drain(..surplus);
            }
            self.tail.extend_from_slice(bytes);
        }
        debug_assert!(self.tail.len() <= 2 * IDENTIFIER_SAMPLE_BYTES);
        Ok(())
    }

    /// Writes `object` in full as the indirect object `id`. A stream's
    /// content goes to the target as it is, without a copy.
    ///
    /// # Errors
    /// Only I/O errors from the target.
    pub fn write_object(&mut self, id: ObjectId, object: &Object<'_>) -> Result<()> {
        let mut scratch = std::mem::take(&mut self.scratch);
        scratch.clear();
        self.slots.push(Slot {
            number: id.0,
            low: u32::from(id.1),
            high: self.written as u64,
        });
        let result = match object {
            Object::Stream(stream) => {
                let length = stream.content.len();
                write_stream_head(&mut scratch, id, &stream.dict, length, &mut Vec::new());
                self.emit(&scratch)
                    .and_then(|()| self.emit(&stream.content))
                    .and_then(|()| self.emit(STREAM_END))
            }
            other => {
                write_indirect(&mut scratch, id, other, &mut Vec::new());
                self.emit(&scratch)
            }
        };
        self.scratch = scratch;
        result
    }

    /// Adds `object` as object `number` (generation 0) to the object
    /// stream being collected. A stream cannot be packed and is written in
    /// full instead.
    ///
    /// # Errors
    /// Only I/O errors from the target, and only for a stream.
    ///
    /// # Panics
    /// When [`ObjectWriter::PACKED_OBJECTS_MAX`] objects are already
    /// waiting: the caller has to call [`ObjectWriter::flush_packed`].
    pub fn pack_object(&mut self, number: u32, object: &Object<'_>) -> Result<()> {
        if matches!(object, Object::Stream(_)) {
            return self.write_object((number, 0), object);
        }
        let group = &mut self.group;
        assert!(group.numbers.len() < OBJECTS_PER_STREAM);
        if !group.numbers.is_empty() {
            group.header.push(b' ');
        }
        write_usize(&mut group.header, number as usize);
        group.header.push(b' ');
        write_usize(&mut group.header, group.body.len());
        write_object_with(&mut group.body, object, &mut Vec::new());
        group.body.push(b'\n');
        group.numbers.push(number);
        Ok(())
    }

    /// How many objects wait to be written as an object stream.
    #[must_use]
    pub fn packed_objects(&self) -> usize {
        self.group.numbers.len()
    }

    /// Writes the objects collected by [`ObjectWriter::pack_object`] as
    /// the object stream `container`. Does nothing when none waits.
    ///
    /// # Errors
    /// Only I/O errors from the target.
    pub fn flush_packed(&mut self, container: u32) -> Result<()> {
        if self.group.numbers.is_empty() {
            return Ok(());
        }
        let mut group = std::mem::take(&mut self.group);
        for (index, &number) in group.numbers.iter().enumerate() {
            self.slots.push(Slot {
                number,
                low: index as u32,
                high: PACKED | u64::from(container),
            });
        }
        group.header.push(b'\n');
        let first = group.header.len();
        group.header.extend_from_slice(&group.body);
        let compressed = pdfc_flate::zlib_compress(&group.header, COMPRESSION_LEVEL);
        let mut dict = Dictionary::with_capacity(5);
        dict.set("Type", Object::name("ObjStm"));
        dict.set("N", group.numbers.len());
        dict.set("First", first);
        dict.set("Filter", Object::name("FlateDecode"));
        self.slots.push(Slot {
            number: container,
            low: 0,
            high: self.written as u64,
        });
        let mut scratch = std::mem::take(&mut self.scratch);
        scratch.clear();
        let id = (container, 0);
        write_stream_object(&mut scratch, id, &dict, &compressed, &mut Vec::new());
        let result = self.emit(&scratch);
        self.scratch = scratch;
        // The buffers are kept for the next group.
        group.numbers.clear();
        group.header.clear();
        group.body.clear();
        self.group = group;
        result
    }

    /// Writes the cross-reference stream as object `xref_number`, with the
    /// entries of `trailer` (it names the catalog as `/Root`), and returns
    /// the target. A PDF 2.0 file without an `/ID` in `trailer` gets one,
    /// as from [`crate::Document::save_modern`].
    ///
    /// # Errors
    /// Only I/O errors from the target.
    ///
    /// # Panics
    /// When packed objects still wait for [`ObjectWriter::flush_packed`].
    pub fn finish(mut self, trailer: &Dictionary<'_>, xref_number: u32) -> Result<W> {
        assert_eq!(self.group.numbers.len(), 0);
        let mut trailer = trailer.clone();
        if !trailer.has(b"ID") && self.pdf20 {
            let id = self.identifier();
            let string = || Object::String(id.to_vec(), StringFormat::Hexadecimal);
            trailer.set("ID", Object::Array(vec![string(), string()]));
        }
        let xref_offset = self.written;
        self.slots.push(Slot {
            number: xref_number,
            low: 0,
            high: xref_offset as u64,
        });
        // Stable, so that of two objects with one number the later stays
        // behind the earlier and wins below, as in a map.
        self.slots.sort_by_key(|slot| slot.number);
        let table = xref_rows(&self.slots);
        let mut out = std::mem::take(&mut self.scratch);
        out.clear();
        write_xref_stream_object(&mut out, xref_offset, xref_number, table, &trailer);
        self.emit(&out)?;
        self.target.flush()?;
        Ok(self.target)
    }

    /// The identifier [`crate::Document::save_modern`] would generate for
    /// the bytes written so far.
    fn identifier(&self) -> [u8; 16] {
        let mut hasher = pdfc_crypto::md5::Md5::new();
        hasher.update(&(self.written as u64).to_le_bytes());
        hasher.update(&(self.slots.len() as u64).to_le_bytes());
        hasher.update(&self.head);
        // The bytes after the head, at most as many as the sample.
        let after_head = self.written - self.head.len();
        let wanted = after_head.min(IDENTIFIER_SAMPLE_BYTES);
        debug_assert!(wanted <= self.tail.len());
        hasher.update(&self.tail[self.tail.len() - wanted.min(self.tail.len())..]);
        hasher.finalize()
    }
}

/// The cross-reference rows for `slots`, which are sorted by number.
fn xref_rows(slots: &[Slot]) -> XrefRows {
    debug_assert!(slots.is_sorted_by_key(|slot| slot.number));
    let highest = slots.last().map_or(0, |slot| slot.number);
    let above_zero = slots.iter().map(|slot| slot.number).filter(|&n| n > 0);
    let mut distinct = slots.len();
    let ranges = {
        // Count each number once, as a map of locations would.
        distinct -= slots
            .windows(2)
            .filter(|pair| pair[0].number == pair[1].number)
            .count();
        let mut numbers: Vec<u32> = above_zero.collect();
        numbers.dedup();
        xref_ranges_of(highest, distinct, numbers.into_iter())
    };
    let row_count: usize = ranges.iter().map(|&(_, count)| count as usize).sum();
    let (mut field2_max, mut field3_max) = (0_usize, 65535_usize);
    for slot in slots {
        let (field2, field3) = slot.fields();
        field2_max = field2_max.max(field2);
        field3_max = field3_max.max(field3);
    }
    let (width2, width3) = (byte_width(field2_max), byte_width(field3_max));
    let row = 1 + width2 + width3;
    let mut rows = Vec::with_capacity(row_count * row);
    let mut next = 0_usize;
    for number in ranges
        .iter()
        .flat_map(|&(start, count)| (0..count).map(move |i| start + i))
    {
        // The last slot of a number is the one that counts.
        let mut found = None;
        while let Some(slot) = slots.get(next).filter(|slot| slot.number <= number) {
            if slot.number == number {
                found = Some(*slot);
            }
            next += 1;
        }
        let (kind, field2, field3) = match found {
            Some(slot) => {
                let (field2, field3) = slot.fields();
                (if slot.is_packed() { 2 } else { 1 }, field2, field3)
            }
            None if number == 0 => (0, 0, 65535),
            None => (0, 0, 0),
        };
        rows.push(kind);
        push_be(&mut rows, field2, width2);
        push_be(&mut rows, field3, width3);
    }
    assert_eq!(rows.len(), row_count * row);
    XrefRows {
        ranges,
        rows,
        widths: (width2, width3),
        highest,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::{Document, Stream};

    /// A document with `pages` pages, each with a content stream, built
    /// with explicit object numbers.
    fn sample(pages: u32, version: &str) -> Document<'static> {
        let mut document = Document::with_version(version);
        let mut kids = Vec::new();
        for page in 0..pages {
            let content = Stream::new(Dictionary::new(), format!("BT ({page}) Tj ET").into_bytes());
            let content = document.add_object(content);
            let page = document.add_object(Dictionary::from_iter([
                ("Type", Object::name("Page")),
                ("Parent", Object::Reference((pages * 2 + 1, 0))),
                ("Contents", Object::Reference(content)),
            ]));
            kids.push(Object::Reference(page));
        }
        let tree = document.add_object(Dictionary::from_iter([
            ("Type", Object::name("Pages")),
            ("Count", Object::Integer(i64::from(pages))),
            ("Kids", Object::Array(kids)),
        ]));
        assert_eq!(tree, (pages * 2 + 1, 0));
        let catalog = document.add_object(Dictionary::from_iter([
            ("Type", Object::name("Catalog")),
            ("Pages", Object::Reference(tree)),
        ]));
        document.trailer.set("Root", catalog);
        document
    }

    /// Writes `document` through an [`ObjectWriter`] in the order and
    /// with the numbers [`Document::save_modern`] uses.
    fn written(document: &Document<'_>) -> Vec<u8> {
        let mut writer = ObjectWriter::new(Vec::new(), &document.version).unwrap();
        let mut next = document.max_id + 1;
        for (&id, object) in &document.objects {
            if matches!(object, Object::Stream(_)) {
                writer.write_object(id, object).unwrap();
            }
        }
        for (&id, object) in &document.objects {
            if matches!(object, Object::Stream(_)) {
                continue;
            }
            writer.pack_object(id.0, object).unwrap();
            if writer.packed_objects() == ObjectWriter::<Vec<u8>>::PACKED_OBJECTS_MAX {
                writer.flush_packed(next).unwrap();
                next += 1;
            }
        }
        if writer.packed_objects() > 0 {
            writer.flush_packed(next).unwrap();
            next += 1;
        }
        writer.finish(&document.trailer, next).unwrap()
    }

    #[test]
    fn writes_the_bytes_of_save_modern() {
        // One group, exactly one full group, and one object more.
        for pages in [1, 127, 128, 400] {
            let document = sample(pages, "1.7");
            assert_eq!(written(&document), document.save_modern(), "{pages} pages");
        }
    }

    #[test]
    fn a_pdf_20_file_gets_the_identifier_of_save_modern() {
        // Below the sample, between one and two samples, and far above.
        for pages in [1, 60, 2000] {
            let document = sample(pages, "2.0");
            let bytes = written(&document);
            assert_eq!(bytes, document.save_modern(), "{pages} pages");
            let reloaded = Document::load(&bytes).unwrap();
            assert!(reloaded.trailer.has(b"ID"));
        }
    }

    #[test]
    fn a_large_stream_is_written_without_passing_the_scratch_buffer() {
        let mut writer = ObjectWriter::new(Vec::new(), "1.7").unwrap();
        let content = vec![b'x'; 3 * IDENTIFIER_SAMPLE_BYTES];
        let stream = Object::Stream(Stream::new(Dictionary::new(), content.clone()));
        writer.write_object((1, 0), &stream).unwrap();
        assert!(writer.scratch.capacity() < content.len());
        let catalog = Dictionary::from_iter([("Type", Object::name("Catalog"))]);
        writer.pack_object(2, &Object::Dictionary(catalog)).unwrap();
        writer.flush_packed(3).unwrap();
        let trailer = Dictionary::from_iter([("Root", Object::Reference((2, 0)))]);
        let bytes = writer.finish(&trailer, 4).unwrap();
        let document = Document::load(&bytes).unwrap();
        let read = document.get_object((1, 0)).unwrap().as_stream().unwrap();
        assert_eq!(&*read.content, content.as_slice());
    }

    #[test]
    fn a_stream_handed_to_pack_object_is_written_in_full() {
        let mut writer = ObjectWriter::new(Vec::new(), "1.5").unwrap();
        let stream = Object::Stream(Stream::new(Dictionary::new(), b"abc".to_vec()));
        writer.pack_object(1, &stream).unwrap();
        assert_eq!(writer.packed_objects(), 0);
    }

    #[test]
    fn sparse_numbers_get_subsections() {
        let mut writer = ObjectWriter::new(Vec::new(), "1.7").unwrap();
        let catalog = Dictionary::from_iter([("Type", Object::name("Catalog"))]);
        writer
            .write_object((5_000_000, 0), &Object::Dictionary(catalog))
            .unwrap();
        let trailer = Dictionary::from_iter([("Root", Object::Reference((5_000_000, 0)))]);
        let bytes = writer.finish(&trailer, 5_000_001).unwrap();
        assert!(bytes.len() < 1024);
        let document = Document::load(&bytes).unwrap();
        assert!(document.xref_recovery.is_none());
        assert!(document.catalog().is_ok());
    }

    #[test]
    #[should_panic(expected = "assertion")]
    fn one_object_too_many_for_a_group_panics() {
        let mut writer = ObjectWriter::new(Vec::new(), "1.7").unwrap();
        for number in 0..=ObjectWriter::<Vec<u8>>::PACKED_OBJECTS_MAX as u32 {
            writer.pack_object(number + 1, &Object::Null).unwrap();
        }
    }
}
