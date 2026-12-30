//! Appending a revision to a file (ISO 32000-2 §7.5.6).
//!
//! [`Document::save_incremental`] leaves every byte of the original file
//! in place and writes after it only the objects that differ, with a
//! cross-reference section that points back at the original's. This is
//! the only way to change a signed file without breaking its signatures,
//! which cover the bytes of the revision they were made in.

use std::collections::BTreeMap;

use crate::dictionary::Dictionary;
use crate::document::Document;
use crate::encryption::integrity;
use crate::encryption::write::Encryptor;
use crate::error::{Error, Result};
use crate::object::Object;
use crate::reader::{LoadOptions, Loader};
use crate::writer::{
    byte_width, push_be, write_indirect, write_name, write_object, write_stream_object, write_u64,
    write_usize, write_xref_line,
};

/// How far from the end of the original its `startxref` is looked for.
const TAIL_BYTES: usize = 2048;

/// One line of the appended cross-reference section.
#[derive(Clone, Copy)]
enum Entry {
    Used {
        offset: usize,
        generation: u16,
    },
    /// `next` is the next free object number, 0 at the end of the list.
    Free {
        next: u32,
        generation: u16,
    },
}

/// Links the freed entries into a list that starts at object 0, as every
/// cross-reference section's free entries are (ISO 32000-2 §7.5.4). Free
/// entries of older revisions keep the links they had.
fn link_free_list(entries: &mut BTreeMap<u32, Entry>) {
    let mut next = 0;
    for (&number, entry) in entries.iter_mut().rev() {
        if let Entry::Free { next: link, .. } = entry {
            *link = next;
            next = number;
        }
    }
    let generation = u16::MAX;
    entries.insert(0, Entry::Free { next, generation });
}

/// Cross-reference streams and object streams describe how a file is
/// stored; the appended revision writes its own.
fn is_layout(object: &Object<'_>) -> bool {
    object
        .as_stream()
        .is_ok_and(|stream| stream.dict.has_type(b"XRef") || stream.dict.has_type(b"ObjStm"))
}

/// The offset after the last `startxref` keyword of a file.
fn last_startxref(file: &[u8]) -> Option<usize> {
    let tail_start = file.len().saturating_sub(TAIL_BYTES);
    let tail = &file[tail_start..];
    let keyword = b"startxref";
    let at = tail
        .windows(keyword.len())
        .rposition(|window| window == keyword)?;
    let mut digits = tail[at + keyword.len()..]
        .iter()
        .skip_while(|byte| byte.is_ascii_whitespace())
        .take_while(|byte| byte.is_ascii_digit())
        .peekable();
    digits.peek()?;
    let mut offset = 0_usize;
    for digit in digits {
        offset = offset
            .checked_mul(10)?
            .checked_add(usize::from(digit - b'0'))?;
    }
    (offset < file.len()).then_some(offset)
}

/// Runs of consecutive object numbers: `(first, count)`.
fn runs(entries: &BTreeMap<u32, Entry>) -> Vec<(u32, u32)> {
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for &number in entries.keys() {
        match runs.last_mut() {
            Some((first, count)) if first.checked_add(*count) == Some(number) => *count += 1,
            _ => runs.push((number, 1)),
        }
    }
    runs
}

impl Document<'_> {
    /// The bytes of `original` followed by one more revision that holds
    /// the objects of this document that differ from it.
    ///
    /// `original` is the file this document was loaded from. Its bytes
    /// come back unchanged at the start of the result, so signatures in it
    /// keep verifying; what they say about the appended changes is for
    /// whoever verifies them. Objects that this document no longer has are
    /// marked free. A trailer entry that this document no longer has is
    /// left out of the new trailer, which readers that fill a trailer from
    /// the older ones (this crate's loader among them) do not notice. The
    /// appended cross-reference section is of the kind the original ends
    /// with: a table after a table, a stream after a stream.
    ///
    /// # Errors
    /// [`Error::Unsupported`] when the document or the original is
    /// encrypted (see [`Document::save_incremental_with_password`]), when the original has bytes before its header, or when
    /// its cross-reference data is damaged, since a revision appended to
    /// it would build on the damage. Any error of loading `original`.
    ///
    /// # Examples
    /// ```
    /// use pdfc_core::{Dictionary, Document, Object};
    /// let mut first = Document::with_version("1.7");
    /// let catalog = first.add_object(Dictionary::from_iter([("Type", Object::name("Catalog"))]));
    /// first.trailer.set("Root", catalog);
    /// let original = first.save();
    ///
    /// let mut document = Document::load(&original).unwrap();
    /// let note = document.add_object(Object::Integer(42));
    /// let revised = document.save_incremental(&original).unwrap();
    /// assert!(revised.starts_with(&original));
    /// let reloaded = Document::load(&revised).unwrap();
    /// assert_eq!(reloaded.get_object(note).unwrap(), &Object::Integer(42));
    /// assert_eq!(reloaded.xref_section_count, 2);
    /// ```
    pub fn save_incremental(&self, original: &[u8]) -> Result<Vec<u8>> {
        self.append_revision(original, None)
    }

    /// As [`Document::save_incremental`], for an original that may be
    /// encrypted: `password` opens it, as its user or its owner, and the
    /// appended objects are encrypted with the key and in the way the file
    /// already uses. Passwords and permissions stay as they are. For a file
    /// that is not encrypted the password is not used.
    ///
    /// A file with an integrity code (ISO/TS 32004) gets a new one that
    /// covers the appended revision too.
    ///
    /// # Errors
    /// As for [`Document::save_incremental`], except that an encrypted
    /// original is refused only with [`Error::Decryption`] when `password`
    /// does not open it and with [`Error::Unsupported`] when its kind of
    /// encryption is not supported; [`Error::Limit`] when a file with an
    /// integrity code grows past 10 GB.
    ///
    /// # Examples
    /// ```
    /// use pdfc_core::{Dictionary, Document, EncryptionSettings, LoadOptions, Object};
    /// let mut first = Document::with_version("2.0");
    /// let catalog = first.add_object(Dictionary::from_iter([("Type", Object::name("Catalog"))]));
    /// first.trailer.set("Root", catalog);
    /// let original = first.save_encrypted(&EncryptionSettings::aes256(b"open", b"own")).unwrap();
    ///
    /// let options = LoadOptions { password: b"open".to_vec(), ..LoadOptions::default() };
    /// let mut document = Document::load_with(&original, &options).unwrap();
    /// document.add_object(Object::string_literal("a secret"));
    /// let revised = document.save_incremental_with_password(&original, b"open").unwrap();
    /// assert!(revised.starts_with(&original));
    /// assert!(!revised.windows(8).any(|bytes| bytes == b"a secret"));
    /// ```
    pub fn save_incremental_with_password(
        &self,
        original: &[u8],
        password: &[u8],
    ) -> Result<Vec<u8>> {
        self.append_revision(original, Some(password))
    }

    fn append_revision(&self, original: &[u8], password: Option<&[u8]>) -> Result<Vec<u8>> {
        if self.is_encrypted() || (self.was_encrypted && password.is_none()) {
            return Err(Error::Unsupported(
                "appending a revision to an encrypted document",
            ));
        }
        if !original.starts_with(b"%PDF-") {
            return Err(Error::Unsupported(
                "appending a revision to a file with bytes before its header",
            ));
        }
        let options = LoadOptions::default();
        let mut base = Loader::load_with(original, &options, true)?;
        let mut crypt = None;
        if base.is_encrypted() {
            let (Some(password), Some(state)) = (password, &base.encryption) else {
                return Err(Error::Unsupported(
                    "appending a revision to an encrypted document",
                ));
            };
            let encryptor = Encryptor::of_file(&state.dict, &state.first_id, password)?;
            // The dictionary stays where it is in the original.
            let place = match state.object_id {
                Some(id) => Object::Reference(id),
                None => Object::Dictionary(state.dict.clone().into_owned()),
            };
            if state
                .object_id
                .is_some_and(|id| self.objects.contains_key(&id))
            {
                return Err(Error::Unsupported(
                    "appending an object in the place of the encryption dictionary",
                ));
            }
            crypt = Some((encryptor, place));
            base.decrypt(password)?;
        }
        let (None, Some(previous)) = (base.xref_recovery, last_startxref(original)) else {
            return Err(Error::Unsupported(
                "appending a revision to a file whose cross-reference data is damaged",
            ));
        };
        let as_stream = !original[previous..].starts_with(b"xref");

        let mut out = Vec::with_capacity(original.len() + 1024);
        out.extend_from_slice(original);
        if !matches!(out.last(), Some(b'\n' | b'\r')) {
            out.push(b'\n');
        }
        let mut entries: BTreeMap<u32, Entry> = BTreeMap::new();
        for (&id, object) in &base.objects {
            if !is_layout(object) && !self.objects.contains_key(&id) {
                let generation = id.1.saturating_add(1);
                entries.insert(
                    id.0,
                    Entry::Free {
                        next: 0,
                        generation,
                    },
                );
            }
        }
        let mut open = Vec::new();
        for (&id, object) in &self.objects {
            if is_layout(object) || base.objects.get(&id) == Some(object) {
                continue;
            }
            entries.insert(
                id.0,
                Entry::Used {
                    offset: out.len(),
                    generation: id.1,
                },
            );
            if let Some((encryptor, _)) = &mut crypt {
                let mut sealed = object.clone();
                encryptor.encrypt_object(id, &mut sealed);
                write_indirect(&mut out, id, &sealed, &mut Vec::new());
            } else {
                write_indirect(&mut out, id, object, &mut open);
            }
        }

        link_free_list(&mut entries);

        let highest = self
            .max_id
            .max(self.objects.keys().next_back().map_or(0, |id| id.0))
            .max(base.reference_table.size.saturating_sub(1));
        let mut trailer = Dictionary::with_capacity(self.trailer.len() + 2);
        for (key, value) in self.trailer_entries() {
            trailer.set(key, value.clone());
        }
        trailer.set("Prev", Object::from(previous));
        let mut integrity = None;
        if let Some((encryptor, place)) = crypt {
            trailer.set("Encrypt", place);
            integrity = encryptor.integrity;
        }
        if integrity.is_some() {
            trailer.set("AuthCode", integrity::placeholder());
        }
        if as_stream {
            let Some(number) = highest.checked_add(1) else {
                return Err(Error::Unsupported(
                    "appending to a full object number space",
                ));
            };
            append_xref_stream(&mut out, entries, number, &trailer);
        } else {
            append_xref_table(&mut out, &entries, u64::from(highest) + 1, &trailer);
        }
        if let Some((key, mac_key)) = integrity {
            let mut needle = Vec::new();
            write_object(&mut needle, &Object::Dictionary(integrity::placeholder()));
            // Fails only when the offsets are wider than their room.
            if !integrity::fill(&mut out, &needle, &key, &mac_key) {
                return Err(Error::Limit("file size for an integrity code"));
            }
        }
        Ok(out)
    }
}

fn append_xref_table(
    out: &mut Vec<u8>,
    entries: &BTreeMap<u32, Entry>,
    size: u64,
    trailer: &Dictionary<'_>,
) {
    let xref_offset = out.len();
    out.extend_from_slice(b"xref\n");
    for (first, count) in runs(entries) {
        write_usize(out, first as usize);
        out.push(b' ');
        write_usize(out, count as usize);
        out.push(b'\n');
        for (_, entry) in entries.range(first..).take(count as usize) {
            match *entry {
                Entry::Used { offset, generation } => {
                    write_xref_line(out, offset, u32::from(generation), b'n');
                }
                Entry::Free { next, generation } => {
                    write_xref_line(out, next as usize, u32::from(generation), b'f');
                }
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

fn append_xref_stream(
    out: &mut Vec<u8>,
    mut entries: BTreeMap<u32, Entry>,
    number: u32,
    trailer: &Dictionary<'_>,
) {
    let xref_offset = out.len();
    entries.insert(
        number,
        Entry::Used {
            offset: xref_offset,
            generation: 0,
        },
    );
    let width = byte_width(xref_offset.max(number as usize));
    let mut rows = Vec::with_capacity(entries.len() * (width + 3));
    for entry in entries.values() {
        let (kind, field, generation) = match *entry {
            Entry::Used { offset, generation } => (1, offset, generation),
            Entry::Free { next, generation } => (0, next as usize, generation),
        };
        rows.push(kind);
        push_be(&mut rows, field, width);
        push_be(&mut rows, usize::from(generation), 2);
    }
    let mut dict = Dictionary::with_capacity(4 + trailer.len());
    dict.set("Type", Object::name("XRef"));
    dict.set("Size", Object::Integer(i64::from(number) + 1));
    let index = runs(&entries)
        .into_iter()
        .flat_map(|(first, count)| {
            [
                Object::Integer(i64::from(first)),
                Object::Integer(i64::from(count)),
            ]
        })
        .collect();
    dict.set("Index", Object::Array(index));
    dict.set(
        "W",
        Object::Array(vec![
            Object::Integer(1),
            Object::from(width),
            Object::Integer(2),
        ]),
    );
    for (key, value) in trailer.iter() {
        dict.set(key, value.clone());
    }
    write_stream_object(out, (number, 0), &dict, &rows, &mut Vec::new());
    out.extend_from_slice(b"startxref\n");
    write_usize(out, xref_offset);
    out.extend_from_slice(b"\n%%EOF\n");
}
