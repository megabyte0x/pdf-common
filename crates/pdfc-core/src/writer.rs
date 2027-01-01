//! Serialising a [`Document`] (ISO 32000-1 §7.5).
//!
//! Two layouts are produced:
//! * [`Document::save_to`]: every object written in full plus a classic
//!   `xref` table;
//! * [`Document::save_modern_to`]: non-stream objects packed into
//!   compressed object streams plus a compressed cross-reference stream
//!   (PDF 1.5+).
//!
//! Object streams and cross-reference streams present in
//! [`Document::objects`] describe the *input* file's layout, so they are not
//! written again; fresh ones are generated when needed.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;

use crate::dictionary::Dictionary;
use crate::document::Document;
use crate::encryption::integrity;
use crate::encryption::recipients::CertificateEncryption;
use crate::encryption::write::{EncryptionSettings, Encryptor};
use crate::error::{Error, Result};
use crate::filters::encode_png_up;
use crate::key::Key;
use crate::lexer::is_regular;
use crate::object::{Object, ObjectId, StringFormat};
use crate::parser::{DEFAULT_MAX_NESTING, Parser};

/// Maximum number of objects packed into one object stream.
pub(crate) const OBJECTS_PER_STREAM: usize = 256;
/// zlib level used for generated object and cross-reference streams.
pub(crate) const COMPRESSION_LEVEL: u8 = 6;
/// The binary-marker comment written after the header (ISO 32000-1 §7.5.2).
pub(crate) const BINARY_MARKER: &[u8] = b"%\xE2\xE3\xCF\xD3\n";

/// Where an object ended up in the output.
#[derive(Clone, Copy)]
pub(crate) enum Location {
    Offset(usize, u16),
    Packed { container: u32, index: u32 },
}

impl<'a> Document<'a> {
    /// Writes the document with a classic cross-reference table.
    ///
    /// # Errors
    /// Only I/O errors from `target`.
    pub fn save_to<W: Write>(&self, target: &mut W) -> Result<()> {
        target.write_all(&self.save())?;
        Ok(())
    }

    /// Writes the document with object streams and a cross-reference stream.
    ///
    /// # Errors
    /// Only I/O errors from `target`.
    pub fn save_modern_to<W: Write>(&self, target: &mut W) -> Result<()> {
        target.write_all(&self.save_modern())?;
        Ok(())
    }

    /// The document serialised with a classic cross-reference table.
    ///
    /// A still-encrypted document whose object streams could not be read
    /// is written with a cross-reference stream instead, because a table
    /// cannot reference objects inside object streams.
    #[must_use]
    pub fn save(&self) -> Vec<u8> {
        let xref_stream = self.pending_containers().is_some_and(|c| !c.is_empty());
        self.serialize(false, xref_stream, None)
    }

    /// The document serialised compactly: non-stream objects packed into
    /// compressed object streams and a compressed cross-reference stream.
    /// The header version is raised to at least 1.5.
    #[must_use]
    pub fn save_modern(&self) -> Vec<u8> {
        self.serialize(!self.is_encrypted(), true, None)
    }

    /// The document serialised like [`Document::save`] (a classic
    /// cross-reference table) and encrypted with the standard security
    /// handler. Every string and stream is encrypted except the
    /// cross-reference data and, when `encrypt_metadata` is false, XMP
    /// metadata streams. A trailer `/ID` is kept, or generated when absent.
    ///
    /// # Errors
    /// [`Error::Unsupported`] when the document is still encrypted (load it
    /// with a password or call [`Document::decrypt`] first).
    ///
    /// # Examples
    /// ```
    /// use pdfc_core::{Document, EncryptionSettings};
    /// let mut doc = Document::with_version("1.7");
    /// let catalog = doc.add_object(pdfc_core::Dictionary::from_iter([
    ///     ("Type", pdfc_core::Object::name("Catalog")),
    /// ]));
    /// doc.trailer.set("Root", catalog);
    /// let mut settings = EncryptionSettings::aes256(b"user", b"owner");
    /// settings.seed = Some(b"doc example".to_vec());
    /// let bytes = doc.save_encrypted(&settings).unwrap();
    /// let locked = Document::load(&bytes).unwrap();
    /// assert!(locked.is_encrypted());
    /// let mut opened = Document::load(&bytes).unwrap();
    /// opened.decrypt(b"owner").unwrap();
    /// assert!(!opened.is_encrypted());
    /// ```
    pub fn save_encrypted(&self, settings: &EncryptionSettings) -> Result<Vec<u8>> {
        let mut encryptor = self.encryptor(settings)?;
        integrity_fits(
            settings.integrity_check,
            self.serialize(false, false, Some(&mut encryptor)),
        )
    }

    /// The document serialised like [`Document::save_modern`] (object
    /// streams and a cross-reference stream) and encrypted; see
    /// [`Document::save_encrypted`]. Each object stream is encrypted as a
    /// whole, as ISO 32000-2 §7.6.2 requires.
    ///
    /// # Errors
    /// As for [`Document::save_encrypted`].
    pub fn save_modern_encrypted(&self, settings: &EncryptionSettings) -> Result<Vec<u8>> {
        let mut encryptor = self.encryptor(settings)?;
        integrity_fits(
            settings.integrity_check,
            self.serialize(true, true, Some(&mut encryptor)),
        )
    }

    /// The document serialised as [`Document::save`] and encrypted for the
    /// holders of certificates (`Adobe.PubSec`): it opens with the private
    /// key of any of them, and with no password. A reader opens it with
    /// [`Document::decrypt_with_certificate`].
    ///
    /// # Errors
    /// [`Error::Unsupported`] when the document is still encrypted, when
    /// there is no recipient, when a certificate has no RSA key that may
    /// encrypt keys, and for RC4; [`Error::Limit`] for a file with an
    /// integrity code past 10 GB.
    pub fn save_encrypted_for(&self, settings: &CertificateEncryption) -> Result<Vec<u8>> {
        self.save_for(settings, false)
    }

    /// As [`Document::save_encrypted_for`], with object streams and a
    /// cross-reference stream.
    ///
    /// # Errors
    /// As for [`Document::save_encrypted_for`].
    pub fn save_modern_encrypted_for(&self, settings: &CertificateEncryption) -> Result<Vec<u8>> {
        self.save_for(settings, true)
    }

    fn save_for(&self, settings: &CertificateEncryption, modern: bool) -> Result<Vec<u8>> {
        self.refuse_encrypted()?;
        let mut encryptor = Encryptor::for_certificates(settings, self.trailer.get(b"ID").ok())?;
        let file = self.serialize(modern, modern, Some(&mut encryptor));
        integrity_fits(settings.integrity_check, file)
    }

    fn refuse_encrypted(&self) -> Result<()> {
        if self.is_encrypted() || self.encryption.is_some() {
            return Err(Error::Unsupported(
                "encrypting a document that is still encrypted",
            ));
        }
        Ok(())
    }

    fn encryptor(&self, settings: &EncryptionSettings) -> Result<Encryptor> {
        self.refuse_encrypted()?;
        if settings.integrity_check && !settings.algorithm.is_aes256() {
            return Err(Error::Unsupported(
                "an integrity code with an algorithm older than AES-256",
            ));
        }
        Ok(Encryptor::new(settings, self.trailer.get(b"ID").ok()))
    }

    /// Containers of compressed objects that are still unread because the
    /// document is encrypted.
    fn pending_containers(&self) -> Option<BTreeSet<u32>> {
        let state = self.encryption.as_ref()?;
        Some(match &state.pending {
            Some(pending) => pending.iter().map(|p| p.container).collect(),
            None => self
                .objects
                .iter()
                .filter(|(_, o)| o.as_stream().is_ok_and(|s| s.dict.has_type(b"ObjStm")))
                .map(|(id, _)| id.0)
                .collect(),
        })
    }

    fn serialize(
        &self,
        pack: bool,
        xref_stream: bool,
        mut crypt: Option<&mut Encryptor>,
    ) -> Vec<u8> {
        let keep_containers = self.pending_containers().unwrap_or_default();
        let encrypt_id = self.encryption.as_ref().and_then(|state| state.object_id);
        let mut out = Vec::with_capacity(self.estimated_size());
        out.extend_from_slice(b"%PDF-");
        out.extend_from_slice(header_version(&self.version, xref_stream).as_bytes());
        out.push(b'\n');
        out.extend_from_slice(BINARY_MARKER);

        let mut locations: BTreeMap<u32, Location> = BTreeMap::new();
        let mut packable: Vec<(ObjectId, &Object<'_>)> = Vec::new();
        let mut open = Vec::new();
        for (&id, object) in &self.objects {
            if let Object::Stream(stream) = object {
                if stream.dict.has_type(b"XRef") {
                    continue;
                }
                if stream.dict.has_type(b"ObjStm") && !keep_containers.contains(&id.0) {
                    continue;
                }
            }
            if pack && id.1 == 0 && !matches!(object, Object::Stream(_)) && Some(id) != encrypt_id {
                packable.push((id, object));
                continue;
            }
            locations.insert(id.0, Location::Offset(out.len(), id.1));
            if let Some(encryptor) = crypt.as_deref_mut() {
                let mut sealed = object.clone();
                encryptor.encrypt_object(id, &mut sealed);
                write_indirect(&mut out, id, &sealed, &mut Vec::new());
            } else {
                write_indirect(&mut out, id, object, &mut open);
            }
        }
        let last_number = self
            .max_id
            .max(self.objects.keys().next_back().map_or(0, |id| id.0));
        // At the top of the number space use vacant IDs instead of
        // overwriting the final object with a generated stream.
        let mut vacant = (1..=last_number).filter(|&number| {
            self.reference_table.get(number).is_none()
                && self
                    .objects
                    .range((number, 0)..=(number, u16::MAX))
                    .next()
                    .is_none()
        });
        let mut fresh = (last_number..u32::MAX).map(|n| n + 1).chain(&mut vacant);
        let mut allocate_number = || match fresh.next() {
            Some(number) => number,
            None => unreachable!("PDF object number space exhausted"),
        };
        let mut trailer = self.output_trailer();
        if let Some(encryptor) = crypt.as_deref_mut() {
            let number = allocate_number();
            let encrypt_id = (number, 0);
            locations.insert(number, Location::Offset(out.len(), 0));
            write_indirect(
                &mut out,
                encrypt_id,
                &Object::Dictionary(encryptor.dictionary()),
                &mut Vec::new(),
            );
            trailer.set("Encrypt", Object::Reference(encrypt_id));
            let id_array = encryptor
                .file_id
                .iter()
                .map(|id| Object::String(id.clone(), StringFormat::Hexadecimal))
                .collect::<Vec<_>>();
            trailer.set("ID", Object::Array(id_array));
        }
        // ISO/TS 32004: room for the integrity code, filled in below once
        // every other byte of the file is final.
        let integrity = crypt.as_deref().and_then(|encryptor| encryptor.integrity);
        if integrity.is_some() {
            trailer.set("AuthCode", integrity::placeholder());
        }
        // Objects still inside unread (encrypted) object streams keep their place.
        if let Some(pending) = self.encryption.as_ref().and_then(|s| s.pending.as_ref()) {
            for item in pending {
                if locations.contains_key(&item.container) {
                    locations.entry(item.number).or_insert(Location::Packed {
                        container: item.container,
                        index: item.index,
                    });
                }
            }
        }

        write_packed(
            &mut out,
            &packable,
            &mut locations,
            &mut open,
            &mut allocate_number,
            crypt,
        );
        if !trailer.has(b"ID") && self.is_pdf20() {
            // PDF 2.0 requires a file identifier (ISO 32000-2 §14.4).
            let id = file_identifier(&out, locations.len());
            let string = || Object::String(id.to_vec(), StringFormat::Hexadecimal);
            trailer.set("ID", Object::Array(vec![string(), string()]));
        }
        if xref_stream {
            let xref_number = allocate_number();
            write_xref_stream(&mut out, &mut locations, xref_number, &trailer);
        } else {
            write_xref_table(&mut out, &locations, &trailer);
        }
        if let Some((key, mac_key)) = integrity {
            let mut needle = Vec::new();
            write_object(&mut needle, &Object::Dictionary(integrity::placeholder()));
            // Fails only for a file of 10 GB or more, which the callers
            // refuse.
            let filled = integrity::fill(&mut out, &needle, &key, &mac_key);
            debug_assert!(filled || out.len() as u64 >= 10_000_000_000);
        }
        out
    }

    /// The trailer entries to write: the document's, minus those that
    /// describe the input file's cross-reference layout.
    fn output_trailer(&self) -> Dictionary<'a> {
        let mut trailer = Dictionary::with_capacity(self.trailer.len() + 2);
        for (key, value) in self.trailer_entries() {
            trailer.set(key, value.clone());
        }
        trailer
    }

    fn estimated_size(&self) -> usize {
        let stream_bytes: usize = self
            .objects
            .values()
            .filter_map(|o| o.as_stream().ok())
            .map(|s| s.content.len())
            .sum();
        stream_bytes + self.objects.len() * 64 + 1024
    }

    pub(crate) fn trailer_entries(&self) -> impl Iterator<Item = (&[u8], &Object<'a>)> {
        self.trailer.iter().filter(|(key, _)| {
            !matches!(
                *key,
                b"Size"
                    | b"Prev"
                    | b"XRefStm"
                    | b"Type"
                    | b"W"
                    | b"Index"
                    | b"Filter"
                    | b"DecodeParms"
                    | b"Length"
                    // The integrity code of the input file (ISO/TS 32004)
                    // does not fit any other file.
                    | b"AuthCode"
            )
        })
    }
}

/// The integrity code's byte range is written into ten digits per number.
/// A larger file cannot carry one from this writer.
fn integrity_fits(with_code: bool, file: Vec<u8>) -> Result<Vec<u8>> {
    if with_code && file.len() as u64 >= 10_000_000_000 {
        return Err(Error::Limit("file size for an integrity code"));
    }
    Ok(file)
}

/// Bytes hashed from each end of the body for a generated file identifier.
pub(crate) const IDENTIFIER_SAMPLE_BYTES: usize = 4096;

/// A file identifier for a document that has none: MD5 over the size of
/// the body written so far, the number of objects, and the first and last
/// [`IDENTIFIER_SAMPLE_BYTES`] of that body. The same document saved twice
/// gets the same identifier; the cost does not grow with the file.
fn file_identifier(body: &[u8], objects: usize) -> [u8; 16] {
    let mut hasher = pdfc_crypto::md5::Md5::new();
    hasher.update(&(body.len() as u64).to_le_bytes());
    hasher.update(&(objects as u64).to_le_bytes());
    let head = body.len().min(IDENTIFIER_SAMPLE_BYTES);
    hasher.update(&body[..head]);
    let tail = body.len().saturating_sub(IDENTIFIER_SAMPLE_BYTES).max(head);
    hasher.update(&body[tail..]);
    hasher.finalize()
}

/// Keep small gaps as free entries. With sparse IDs, emit contiguous
/// subsections so a single large object number cannot dictate memory use.
fn xref_ranges(locations: &BTreeMap<u32, Location>) -> Vec<(u32, u32)> {
    let last = locations.keys().next_back().copied().unwrap_or(0);
    let numbers = locations.range(1..).map(|(&number, _)| number);
    xref_ranges_of(last, locations.len(), numbers)
}

/// As [`xref_ranges`], for `count` object numbers of which `last` is the
/// highest; `numbers` yields those above zero in ascending order.
pub(crate) fn xref_ranges_of(
    last: u32,
    count: usize,
    numbers: impl Iterator<Item = u32>,
) -> Vec<(u32, u32)> {
    if last < u32::MAX && last as usize <= count.saturating_mul(2).saturating_add(256) {
        return vec![(0, last + 1)];
    }
    let mut ranges = Vec::new();
    let (mut start, mut end) = (0_u32, 0_u32);
    for number in numbers {
        if number - end > 1 {
            ranges.push((start, end - start + 1));
            start = number;
        }
        end = number;
    }
    ranges.push((start, end - start + 1));
    ranges
}

fn write_xref_table(
    out: &mut Vec<u8>,
    locations: &BTreeMap<u32, Location>,
    trailer: &Dictionary<'_>,
) {
    let size = locations
        .keys()
        .next_back()
        .map_or(1, |&n| u64::from(n) + 1);
    let xref_offset = out.len();
    out.extend_from_slice(b"xref\n");
    for (start, count) in xref_ranges(locations) {
        write_usize(out, start as usize);
        out.push(b' ');
        write_usize(out, count as usize);
        out.push(b'\n');
        // Only the dense section beginning at zero can contain free entries.
        let mut free = (1..count).filter(|n| !locations.contains_key(n));
        for index in 0..count {
            let number = start + index;
            if number == 0 {
                write_xref_line(out, free.next().unwrap_or(0) as usize, 65535, b'f');
            } else if let Some(&Location::Offset(offset, generation)) = locations.get(&number) {
                write_xref_line(out, offset, u32::from(generation), b'n');
            } else {
                write_xref_line(out, free.next().unwrap_or(0) as usize, 0, b'f');
            }
        }
    }
    out.extend_from_slice(b"trailer\n<</Size ");
    write_u64(out, size);
    for (key, value) in trailer.iter() {
        write_name(out, key);
        write_object(out, value);
    }
    out.extend_from_slice(b">>\nstartxref\n");
    write_usize(out, xref_offset);
    out.extend_from_slice(b"\n%%EOF\n");
}

fn write_xref_stream(
    out: &mut Vec<u8>,
    locations: &mut BTreeMap<u32, Location>,
    xref_number: u32,
    trailer: &Dictionary<'_>,
) {
    let xref_offset = out.len();
    locations.insert(xref_number, Location::Offset(xref_offset, 0));
    let ranges = xref_ranges(locations);
    let row_count: usize = ranges.iter().map(|&(_, count)| count as usize).sum();
    let (mut field2_max, mut field3_max) = (0_usize, 65535_usize);
    for location in locations.values() {
        match *location {
            Location::Offset(offset, generation) => {
                field2_max = field2_max.max(offset);
                field3_max = field3_max.max(usize::from(generation));
            }
            Location::Packed { container, index } => {
                field2_max = field2_max.max(container as usize);
                field3_max = field3_max.max(index as usize);
            }
        }
    }
    let width2 = byte_width(field2_max);
    let width3 = byte_width(field3_max);
    let row = 1 + width2 + width3;
    let mut rows = Vec::with_capacity(row_count * row);
    for number in ranges
        .iter()
        .flat_map(|&(start, count)| (0..count).map(move |i| start + i))
    {
        let (kind, field2, field3) = match locations.get(&number) {
            Some(&Location::Offset(offset, generation)) => (1, offset, usize::from(generation)),
            Some(&Location::Packed { container, index }) => (2, container as usize, index as usize),
            None if number == 0 => (0, 0, 65535),
            None => (0, 0, 0),
        };
        rows.push(kind);
        push_be(&mut rows, field2, width2);
        push_be(&mut rows, field3, width3);
    }
    assert_eq!(rows.len(), row_count * row);
    let highest = locations.keys().next_back().copied().unwrap_or(xref_number);
    let table = XrefRows {
        ranges,
        rows,
        widths: (width2, width3),
        highest,
    };
    write_xref_stream_object(out, xref_offset, xref_number, table, trailer);
}

/// The rows of a cross-reference stream, ready to be compressed.
pub(crate) struct XrefRows {
    /// The subsections: first object number and count.
    pub(crate) ranges: Vec<(u32, u32)>,
    /// One row per object of `ranges`: the type byte and two fields.
    pub(crate) rows: Vec<u8>,
    /// Widths in bytes of the second and third field.
    pub(crate) widths: (usize, usize),
    /// The highest object number of the file.
    pub(crate) highest: u32,
}

/// Appends the cross-reference stream `table` as object `xref_number`,
/// with the entries of `trailer`, and the end of the file. `xref_offset`
/// is the offset in the file at which the appended bytes start.
pub(crate) fn write_xref_stream_object(
    out: &mut Vec<u8>,
    xref_offset: usize,
    xref_number: u32,
    table: XrefRows,
    trailer: &Dictionary<'_>,
) {
    let (width2, width3) = table.widths;
    let row = 1 + width2 + width3;
    let ranges = table.ranges;
    let predicted = encode_png_up(&table.rows, row);
    let compressed = pdfc_flate::zlib_compress(&predicted, COMPRESSION_LEVEL);
    let mut dict = Dictionary::with_capacity(8 + trailer.len());
    dict.set("Type", Object::name("XRef"));
    dict.set("Size", Object::Integer(i64::from(table.highest) + 1));
    if ranges.len() > 1 {
        let index = ranges
            .into_iter()
            .flat_map(|(start, count)| {
                [
                    Object::Integer(i64::from(start)),
                    Object::Integer(i64::from(count)),
                ]
            })
            .collect();
        dict.set("Index", Object::Array(index));
    }
    dict.set(
        "W",
        Object::Array(vec![
            Object::Integer(1),
            Object::from(width2),
            Object::from(width3),
        ]),
    );
    dict.set("Filter", Object::name("FlateDecode"));
    let mut params = Dictionary::with_capacity(2);
    params.set("Predictor", 12);
    params.set("Columns", row);
    dict.set("DecodeParms", params);
    for (key, value) in trailer.iter() {
        dict.set(key, value.clone());
    }
    write_stream_object(out, (xref_number, 0), &dict, &compressed, &mut Vec::new());
    out.extend_from_slice(b"startxref\n");
    write_usize(out, xref_offset);
    out.extend_from_slice(b"\n%%EOF\n");
}

/// Packs objects into fresh streams and encrypts each container as a
/// whole when `crypt` is set.
fn write_packed<'o, 'a>(
    out: &mut Vec<u8>,
    packable: &[(ObjectId, &'o Object<'a>)],
    locations: &mut BTreeMap<u32, Location>,
    open: &mut Vec<Pending<'o, 'a>>,
    allocate_number: &mut impl FnMut() -> u32,
    mut crypt: Option<&mut Encryptor>,
) {
    for chunk in packable.chunks(OBJECTS_PER_STREAM) {
        debug_assert!(!chunk.is_empty() && chunk.len() <= OBJECTS_PER_STREAM);
        let container = allocate_number();
        let (header, body) = pack_objects(chunk, open);
        for (index, (id, _)) in chunk.iter().enumerate() {
            locations.insert(
                id.0,
                Location::Packed {
                    container,
                    index: index as u32,
                },
            );
        }
        let mut content = header;
        let first = content.len();
        content.extend_from_slice(&body);
        let mut compressed = pdfc_flate::zlib_compress(&content, COMPRESSION_LEVEL);
        if let Some(encryptor) = crypt.as_deref_mut() {
            compressed = encryptor.encrypt_stream_bytes((container, 0), &compressed);
        }
        let mut dict = Dictionary::with_capacity(5);
        dict.set("Type", Object::name("ObjStm"));
        dict.set("N", chunk.len());
        dict.set("First", first);
        dict.set("Filter", Object::name("FlateDecode"));
        locations.insert(container, Location::Offset(out.len(), 0));
        write_stream_object(out, (container, 0), &dict, &compressed, &mut Vec::new());
    }
}

/// The header version, raised to 1.5 when a cross-reference stream is used.
pub(crate) fn header_version(version: &str, needs_15: bool) -> String {
    let valid = !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    let version = if valid { version } else { "1.7" };
    if !needs_15 {
        return version.to_owned();
    }
    let parse = |v: &str| {
        let mut parts = v.split('.');
        let major = parts
            .next()
            .and_then(|p| p.parse::<u32>().ok())
            .unwrap_or(1);
        let minor = parts
            .next()
            .and_then(|p| p.parse::<u32>().ok())
            .unwrap_or(0);
        (major, minor)
    };
    if parse(version) < (1, 5) {
        "1.5".to_owned()
    } else {
        version.to_owned()
    }
}

/// Serialises packed objects: the `num offset` header and the body.
fn pack_objects<'o, 'a>(
    chunk: &[(ObjectId, &'o Object<'a>)],
    open: &mut Vec<Pending<'o, 'a>>,
) -> (Vec<u8>, Vec<u8>) {
    let mut header = Vec::with_capacity(chunk.len() * 12);
    let mut body = Vec::new();
    for (index, ((number, _), object)) in chunk.iter().enumerate() {
        if index > 0 {
            header.push(b' ');
        }
        write_usize(&mut header, *number as usize);
        header.push(b' ');
        write_usize(&mut header, body.len());
        write_object_with(&mut body, object, open);
        body.push(b'\n');
    }
    header.push(b'\n');
    (header, body)
}

/// The fewest bytes (at least one) that hold `value`.
pub(crate) fn byte_width(value: usize) -> usize {
    let bits = usize::BITS - value.leading_zeros();
    let width = (bits as usize).div_ceil(8).max(1);
    debug_assert!(width <= size_of::<u64>());
    width
}

/// Appends the low `width` bytes of `value`, most significant first. Higher
/// bytes are dropped: the generation 65535 of the first free entry is not
/// counted in the width and is written truncated.
pub(crate) fn push_be(out: &mut Vec<u8>, value: usize, width: usize) {
    debug_assert!(width >= 1 && width <= size_of::<u64>());
    let bytes = (value as u64).to_be_bytes();
    out.extend_from_slice(&bytes[8 - width..]);
}

pub(crate) fn write_xref_line(out: &mut Vec<u8>, offset: usize, generation: u32, kind: u8) {
    let mut line = *b"0000000000 00000 n\r\n";
    let mut value = offset;
    for slot in line[..10].iter_mut().rev() {
        *slot = b'0' + (value % 10) as u8;
        value /= 10;
    }
    let mut value = generation;
    for slot in line[11..16].iter_mut().rev() {
        *slot = b'0' + (value % 10) as u8;
        value /= 10;
    }
    line[17] = kind;
    out.extend_from_slice(&line);
}

pub(crate) fn write_indirect<'o, 'a>(
    out: &mut Vec<u8>,
    id: ObjectId,
    object: &'o Object<'a>,
    open: &mut Vec<Pending<'o, 'a>>,
) {
    match object {
        Object::Stream(stream) => {
            write_stream_object(out, id, &stream.dict, &stream.content, open);
        }
        other => {
            write_object_header(out, id);
            write_object_with(out, other, open);
            out.extend_from_slice(b"\nendobj\n");
        }
    }
}

fn write_object_header(out: &mut Vec<u8>, (number, generation): ObjectId) {
    write_usize(out, number as usize);
    out.push(b' ');
    write_usize(out, usize::from(generation));
    out.extend_from_slice(b" obj\n");
}

pub(crate) fn write_stream_object<'o, 'a>(
    out: &mut Vec<u8>,
    id: ObjectId,
    dict: &'o Dictionary<'a>,
    content: &[u8],
    open: &mut Vec<Pending<'o, 'a>>,
) {
    write_stream_head(out, id, dict, content.len(), open);
    out.extend_from_slice(content);
    out.extend_from_slice(STREAM_END);
}

/// What follows the content of a stream object.
pub(crate) const STREAM_END: &[u8] = b"\nendstream\nendobj\n";

/// The start of a stream object up to its content: the object header and
/// the dictionary with a `/Length` of `length`.
pub(crate) fn write_stream_head<'o, 'a>(
    out: &mut Vec<u8>,
    id: ObjectId,
    dict: &'o Dictionary<'a>,
    length: usize,
    open: &mut Vec<Pending<'o, 'a>>,
) {
    write_object_header(out, id);
    out.extend_from_slice(b"<<");
    for (key, value) in dict.iter() {
        if key == b"Length" {
            continue;
        }
        write_name(out, key);
        write_object_with(out, value, open);
    }
    out.extend_from_slice(b"/Length ");
    write_usize(out, length);
    out.extend_from_slice(b">>stream\n");
}

/// Inserts a space when the previous byte and the next token's first byte
/// would otherwise run together into one token. A slash at the end is the
/// empty name.
fn separate(out: &mut Vec<u8>) {
    if out.last().is_some_and(|&b| is_regular(b) || b == b'/') {
        out.push(b' ');
    }
}

/// The values still to write of one open container.
pub(crate) enum Pending<'o, 'a> {
    Items(std::slice::Iter<'o, Object<'a>>),
    Entries(std::slice::Iter<'o, (Key, Object<'a>)>),
}

/// Serialises a direct object.
pub(crate) fn write_object(out: &mut Vec<u8>, object: &Object<'_>) {
    write_object_with(out, object, &mut Vec::new());
}

impl Object<'_> {
    /// Appends this object in PDF syntax to `out`, as it would appear as a
    /// direct object (a stream writes only its dictionary). A space is
    /// inserted first when `out` ends with a byte that would otherwise run
    /// into the object's first token.
    ///
    /// # Examples
    /// ```
    /// use pdfc_core::Object;
    /// let mut out = b"/Key".to_vec();
    /// Object::Integer(42).write_to(&mut out);
    /// assert_eq!(out, b"/Key 42");
    /// ```
    pub fn write_to(&self, out: &mut Vec<u8>) {
        write_object(out, self);
    }

    /// This object in PDF syntax (see [`Object::write_to`]).
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        write_object(&mut out, self);
        out
    }

    /// Reads one direct object in PDF syntax, the inverse of
    /// [`Object::to_bytes`]; bytes after the object are ignored.
    ///
    /// # Errors
    /// [`Error::Parse`] when `bytes` does not start with an object,
    /// [`Error::Limit`] when it nests too deeply.
    ///
    /// # Examples
    /// ```
    /// use pdfc_core::Object;
    /// let object = Object::parse(b"[5 0 R /XYZ 0 792.5 null]").unwrap();
    /// assert_eq!(object.as_array().unwrap().len(), 5);
    /// assert_eq!(object.to_bytes(), b"[5 0 R/XYZ 0 792.5 null]");
    /// ```
    pub fn parse(bytes: &[u8]) -> Result<Object<'static>> {
        Parser::new(bytes, 0, DEFAULT_MAX_NESTING).object()
    }
}

/// Serialises a direct object, keeping open containers on `open` instead
/// of recursing. Callers that write many objects pass the same `open` so
/// that its buffer is allocated once.
pub(crate) fn write_object_with<'o, 'a>(
    out: &mut Vec<u8>,
    object: &'o Object<'a>,
    open: &mut Vec<Pending<'o, 'a>>,
) {
    assert!(open.is_empty());
    let mut next = Some(object);
    // Each pass writes one value or closes one container, and every value
    // is reached once, so the loop ends after at most twice the node count.
    loop {
        if let Some(value) = next.take()
            && let Some(pending) = write_value(out, value)
        {
            open.push(pending);
        }
        let Some(top) = open.last_mut() else {
            break;
        };
        match top {
            Pending::Items(items) => {
                if let Some(item) = items.next() {
                    next = Some(item);
                } else {
                    out.push(b']');
                    open.pop();
                }
            }
            Pending::Entries(entries) => {
                if let Some((key, value)) = entries.next() {
                    write_name(out, key.as_slice());
                    next = Some(value);
                } else {
                    out.extend_from_slice(b">>");
                    open.pop();
                }
            }
        }
    }
    debug_assert!(open.is_empty());
}

/// Writes a scalar whole, or the opening bracket of a container and
/// returns its values.
fn write_value<'o, 'a>(out: &mut Vec<u8>, object: &'o Object<'a>) -> Option<Pending<'o, 'a>> {
    match object {
        Object::Null => {
            separate(out);
            out.extend_from_slice(b"null");
        }
        Object::Boolean(value) => {
            separate(out);
            out.extend_from_slice(if *value { b"true" } else { b"false" });
        }
        Object::Integer(value) => {
            separate(out);
            write_i64(out, *value);
        }
        Object::Real(value) => {
            separate(out);
            write_real(out, *value);
        }
        Object::String(bytes, StringFormat::Literal) => write_literal(out, bytes),
        Object::String(bytes, StringFormat::Hexadecimal) => write_hex(out, bytes),
        Object::Name(name) => write_name(out, name),
        Object::Array(items) => {
            out.push(b'[');
            return Some(Pending::Items(items.iter()));
        }
        Object::Dictionary(dict) => {
            out.extend_from_slice(b"<<");
            return Some(Pending::Entries(dict.entries().iter()));
        }
        // A stream cannot be a direct object; write its dictionary.
        Object::Stream(stream) => {
            out.extend_from_slice(b"<<");
            return Some(Pending::Entries(stream.dict.entries().iter()));
        }
        Object::Reference((number, generation)) => {
            separate(out);
            write_usize(out, *number as usize);
            out.push(b' ');
            write_usize(out, usize::from(*generation));
            out.extend_from_slice(b" R");
        }
    }
    None
}

/// Decimal digits of the largest `u64` (and so of any `usize`).
const U64_DIGITS_MAX: usize = 20;

const _: () = assert!(u64::MAX / 10_u64.pow(U64_DIGITS_MAX as u32 - 1) < 10);
const _: () = assert!(size_of::<usize>() <= size_of::<u64>());

pub(crate) fn write_usize(out: &mut Vec<u8>, value: usize) {
    // Lossless: `usize` is at most 64 bits wide (asserted above).
    write_u64(out, value as u64);
}

/// Writes `value` in decimal. Works on `u64` rather than `usize` so that
/// integers above `u32::MAX` keep their upper bits on 32-bit targets.
pub(crate) fn write_u64(out: &mut Vec<u8>, mut value: u64) {
    let mut buffer = [0_u8; U64_DIGITS_MAX];
    let mut start = buffer.len();
    for _ in 0..U64_DIGITS_MAX {
        start -= 1;
        buffer[start] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    debug_assert_eq!(value, 0);
    out.extend_from_slice(&buffer[start..]);
}

fn write_i64(out: &mut Vec<u8>, value: i64) {
    if value < 0 {
        out.push(b'-');
    }
    write_u64(out, value.unsigned_abs());
}

/// Writes a real in plain decimal notation (PDF has no exponent syntax).
fn write_real(out: &mut Vec<u8>, value: f64) {
    if !value.is_finite() {
        out.push(b'0');
        return;
    }
    if write_short_real(out, value) {
        return;
    }
    // Rust's `Display` for f64 never uses exponent notation and prints the
    // shortest representation that round-trips.
    let text = value.to_string();
    out.extend_from_slice(text.as_bytes());
    if !text.contains('.') {
        out.extend_from_slice(b".0");
    }
}

/// Writes `value` if it is a decimal of at most [`DECIMALS`] places and 15
/// digits, as nearly all numbers in PDF files are, and answers whether it was.
///
/// Dividing a whole number below 2^53 by a power of ten that is exact gives the
/// double nearest to the quotient, which is what reading the decimal gives. And
/// as no two decimals of up to 15 digits read as the same double, no shorter one
/// does: this is the representation that `Display` finds.
fn write_short_real(out: &mut Vec<u8>, value: f64) -> bool {
    /// Places after the point, in whole units.
    const DECIMALS: usize = 6;
    const UNITS: u64 = 10u64.pow(DECIMALS as u32);
    /// Less than 10^15, so that there are at most 15 digits.
    const UNITS_MAX: f64 = 1e15;

    let magnitude = value.abs();
    let units = (magnitude * UNITS as f64).round();
    if units >= UNITS_MAX || (units / UNITS as f64).to_bits() != magnitude.to_bits() {
        return false;
    }
    if value.is_sign_negative() {
        out.push(b'-');
    }
    let units = units as u64;
    write_u64(out, units / UNITS);
    let mut digits = [b'0'; 1 + DECIMALS];
    digits[0] = b'.';
    let mut rest = units % UNITS;
    for digit in digits[1..].iter_mut().rev() {
        *digit = b'0' + (rest % 10) as u8;
        rest /= 10;
    }
    // At least one place, as in `1.0`.
    let mut len = digits.len();
    while len > 2 && digits[len - 1] == b'0' {
        len -= 1;
    }
    out.extend_from_slice(&digits[..len]);
    true
}

pub(crate) fn write_name(out: &mut Vec<u8>, name: &[u8]) {
    out.push(b'/');
    for &byte in name {
        if byte == b'#' || !(0x21..=0x7E).contains(&byte) || !is_regular(byte) {
            out.push(b'#');
            out.push(HEX[usize::from(byte >> 4)]);
            out.push(HEX[usize::from(byte & 0x0F)]);
        } else {
            out.push(byte);
        }
    }
}

const HEX: &[u8; 16] = b"0123456789ABCDEF";

fn write_literal(out: &mut Vec<u8>, bytes: &[u8]) {
    out.push(b'(');
    for &byte in bytes {
        match byte {
            b'(' | b')' | b'\\' => {
                out.push(b'\\');
                out.push(byte);
            }
            // A raw CR would be read back as LF.
            b'\r' => out.extend_from_slice(b"\\r"),
            _ => out.push(byte),
        }
    }
    out.push(b')');
}

fn write_hex(out: &mut Vec<u8>, bytes: &[u8]) {
    out.push(b'<');
    for &byte in bytes {
        out.push(HEX[usize::from(byte >> 4)]);
        out.push(HEX[usize::from(byte & 0x0F)]);
    }
    out.push(b'>');
}

#[cfg(test)]
mod tests {
    use super::write_real;

    #[test]
    fn reals_are_written_as_display_writes_them() {
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut values = vec![
            0.0,
            -0.0,
            0.1,
            0.000_001,
            0.000_000_5,
            999_999_999.999_999,
            1_000_000_000.0,
            -1_000_000_000.5,
            1e15,
            1e21,
            1e-9,
            f64::MIN_POSITIVE,
            f64::MAX,
            0.1 + 0.2,
            1.0 / 3.0,
        ];
        for _ in 0..200_000 {
            let places = 10f64.powi((next() % 9) as i32);
            values.push((next() % 10u64.pow(1 + (next() % 16) as u32)) as f64 / places);
            values.push(f64::from(f32::from_bits(next() as u32)));
            values.push(-f64::from((next() % 100_000) as f32 / 1000.0));
        }
        for value in values {
            let mut expected = if value.is_finite() {
                value.to_string()
            } else {
                "0".to_string()
            };
            if value.is_finite() && !expected.contains('.') {
                expected.push_str(".0");
            }
            let mut out = Vec::new();
            write_real(&mut out, value);
            assert_eq!(out, expected.as_bytes(), "{value:e}");
        }
    }
}
