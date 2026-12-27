//! Archive writer (APPNOTE 4.3): local headers and data are appended as
//! entries are added; the central directory is emitted by `finish`.

use std::collections::HashSet;

use crate::bytes::{
    CENTRAL_HEADER_SIG, CENTRAL_HEADER_SIZE, EOCD_SIG, EOCD_SIZE, LOCAL_HEADER_SIG,
    LOCAL_HEADER_SIZE, PutLe, ZIP64_EOCD_SIG, ZIP64_EOCD_SIZE, ZIP64_EXTRA_ID, ZIP64_LOCATOR_SIG,
    ZIP64_LOCATOR_SIZE,
};
use crate::{DosDateTime, ZipError, is_safe_path};

/// How an entry's data is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Compression {
    /// Method 0: the bytes are stored as they are.
    Stored,
    /// Method 8: DEFLATE at `level` 1 (fastest) to 9 (smallest). Level 0
    /// means [`Compression::Stored`]; levels above 9 behave as 9. Data that
    /// would not shrink is stored instead.
    Deflate {
        /// Compression level, 0..=9.
        level: u8,
    },
}

/// Per-entry settings for [`ZipWriter::add_file`] and
/// [`ZipWriter::add_directory`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FileOptions {
    /// How to store the data (ignored for directories, which are empty).
    pub compression: Compression,
    /// Last-modified time recorded for the entry.
    pub modified: DosDateTime,
    /// Unix mode bits (for example `0o644`). When set, the entry is marked
    /// as created on Unix and the mode goes into the external attributes;
    /// the file-type bits are added if absent.
    pub unix_permissions: Option<u32>,
    /// Entry comment stored in the central directory.
    pub comment: Option<String>,
}

impl Default for FileOptions {
    /// Deflate level 6, 1980-01-01 00:00:00, no permissions, no comment.
    fn default() -> Self {
        Self {
            compression: Compression::Deflate { level: 6 },
            modified: DosDateTime::default(),
            unix_permissions: None,
            comment: None,
        }
    }
}

/// Compression method 0: stored.
const METHOD_STORED: u16 = 0;
/// Compression method 8: DEFLATE.
const METHOD_DEFLATE: u16 = 8;
/// General-purpose flag: the name and comment are UTF-8.
const FLAG_UTF8: u16 = 1 << 11;
/// Version needed to extract a DEFLATE entry or a directory (2.0).
const VERSION_DEFAULT: u16 = 20;
/// Version needed to extract a stored entry (1.0).
const VERSION_STORED: u16 = 10;
/// Version needed to extract an entry with ZIP64 fields (4.5).
const VERSION_ZIP64: u16 = 45;
/// "Version made by" host system 3 (Unix), in the high byte.
const HOST_UNIX: u16 = 3 << 8;
/// Marker of a 32-bit field whose value is in a ZIP64 record; values at or
/// above it need ZIP64.
const MARKER_U32: u64 = 0xFFFF_FFFF;
/// Marker of a 16-bit entry count whose value is in the ZIP64 end record.
const MARKER_U16: usize = 0xFFFF;
/// Longest name or comment a 16-bit length field can describe.
const FIELD_SIZE_MAX: usize = 0xFFFF;
/// ZIP64 extra field of a local header: tag, length and both sizes.
const ZIP64_LOCAL_EXTRA_SIZE: usize = 4 + 2 * 8;
/// Largest ZIP64 payload of a central header: both sizes and the offset.
const ZIP64_CENTRAL_EXTRA_PAYLOAD_MAX: usize = 3 * 8;
/// Unix file-type bits of a mode.
const S_IFMT: u32 = 0o170_000;
/// Unix file type: regular file.
const S_IFREG: u32 = 0o100_000;
/// Unix file type: directory.
const S_IFDIR: u32 = 0o040_000;
/// MS-DOS attribute: directory.
const DOS_DIRECTORY: u32 = 0x10;

const _: () = assert!(FIELD_SIZE_MAX == u16::MAX as usize);
const _: () = assert!(ZIP64_CENTRAL_EXTRA_PAYLOAD_MAX + 4 <= FIELD_SIZE_MAX);

/// Everything the central directory needs to know about one entry.
struct CentralRecord {
    name: Vec<u8>,
    comment: Vec<u8>,
    flags: u16,
    method: u16,
    time: u16,
    date: u16,
    crc32: u32,
    compressed_size: u64,
    uncompressed_size: u64,
    offset: u64,
    version_needed: u16,
    unix: bool,
    external_attrs: u32,
}

/// Builds a ZIP archive in memory.
///
/// Entries are written in the order they are added, which matters for
/// formats such as EPUB whose first entry must be a stored `mimetype` file.
/// ZIP64 records are emitted automatically when an entry, an offset or the
/// entry count exceeds the classic format's limits.
///
/// # Examples
///
/// ```
/// use pdfc_zip::{Compression, FileOptions, ZipArchive, ZipWriter};
///
/// let mut zip = ZipWriter::new();
/// let stored = FileOptions { compression: Compression::Stored, ..FileOptions::default() };
/// zip.add_file("mimetype", b"application/epub+zip", &stored)?;
/// zip.add_file("OEBPS/text.xhtml", b"<html/>", &FileOptions::default())?;
/// let bytes = zip.finish()?;
///
/// assert_eq!(&bytes[30..38], b"mimetype");
/// let archive = ZipArchive::new(&bytes)?;
/// assert_eq!(archive.len(), 2);
/// # Ok::<(), pdfc_zip::ZipError>(())
/// ```
#[derive(Default)]
pub struct ZipWriter {
    out: Vec<u8>,
    records: Vec<CentralRecord>,
    names: HashSet<String>,
    comment: String,
}

impl std::fmt::Debug for ZipWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ZipWriter")
            .field("entries", &self.records.len())
            .field("bytes_written", &self.out.len())
            .finish_non_exhaustive()
    }
}

impl ZipWriter {
    /// Creates an empty archive.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a file entry holding `data`.
    ///
    /// # Errors
    ///
    /// [`ZipError::UnsafePath`] if `name` fails [`is_safe_path`] or ends in
    /// `/`, [`ZipError::DuplicateName`] if the name was used before,
    /// [`ZipError::FieldTooLong`] for a name or comment over 65 535 bytes and
    /// [`ZipError::InvalidDateTime`] if `options.modified` is out of range.
    pub fn add_file(
        &mut self,
        name: &str,
        data: &[u8],
        options: &FileOptions,
    ) -> Result<(), ZipError> {
        if name.ends_with('/') {
            return Err(ZipError::UnsafePath(name.to_owned()));
        }
        let (time, date) = self.check_entry(name, options)?;

        let crc32 = pdfc_flate::crc32(data);
        let level = match options.compression {
            Compression::Stored | Compression::Deflate { level: 0 } => None,
            Compression::Deflate { level } => Some(level.min(9)),
        };
        let deflated = level
            .map(|l| pdfc_flate::deflate(data, l))
            .filter(|d| d.len() < data.len());
        let (method, payload) = match &deflated {
            Some(d) => (METHOD_DEFLATE, d.as_slice()),
            None => (METHOD_STORED, data),
        };

        let external_attrs = match options.unix_permissions {
            Some(mode) => with_file_type(mode, S_IFREG) << 16,
            None => 0,
        };
        let record = CentralRecord {
            name: name.as_bytes().to_vec(),
            comment: options.comment.as_deref().unwrap_or("").as_bytes().to_vec(),
            flags: 0,
            method,
            time,
            date,
            crc32,
            compressed_size: payload.len() as u64,
            uncompressed_size: data.len() as u64,
            offset: self.out.len() as u64,
            version_needed: if method == METHOD_DEFLATE {
                VERSION_DEFAULT
            } else {
                VERSION_STORED
            },
            unix: options.unix_permissions.is_some(),
            external_attrs,
        };
        self.push_entry(name, record, payload);
        Ok(())
    }

    /// Adds a directory entry. A trailing `/` is appended to `name` if it is
    /// missing; `options.compression` is ignored.
    ///
    /// # Errors
    ///
    /// The same as [`ZipWriter::add_file`], apart from the trailing-slash rule.
    pub fn add_directory(&mut self, name: &str, options: &FileOptions) -> Result<(), ZipError> {
        let name = if name.ends_with('/') {
            name.to_owned()
        } else {
            format!("{name}/")
        };
        let (time, date) = self.check_entry(&name, options)?;
        let external_attrs = match options.unix_permissions {
            Some(mode) => (with_file_type(mode, S_IFDIR) << 16) | DOS_DIRECTORY,
            None => DOS_DIRECTORY,
        };
        let record = CentralRecord {
            name: name.as_bytes().to_vec(),
            comment: options.comment.as_deref().unwrap_or("").as_bytes().to_vec(),
            flags: 0,
            method: METHOD_STORED,
            time,
            date,
            crc32: 0,
            compressed_size: 0,
            uncompressed_size: 0,
            offset: self.out.len() as u64,
            version_needed: VERSION_DEFAULT,
            unix: options.unix_permissions.is_some(),
            external_attrs,
        };
        self.push_entry(&name, record, &[]);
        Ok(())
    }

    /// Sets the archive comment, written at the very end of the archive.
    /// A comment over 65 535 bytes makes [`ZipWriter::finish`] fail.
    pub fn set_comment(&mut self, comment: &str) {
        comment.clone_into(&mut self.comment);
    }

    /// Writes the central directory and returns the finished archive.
    ///
    /// # Errors
    ///
    /// [`ZipError::FieldTooLong`] if the archive comment exceeds 65 535 bytes.
    pub fn finish(self) -> Result<Vec<u8>, ZipError> {
        let comment = self.comment.as_bytes();
        let comment_len =
            u16::try_from(comment.len()).map_err(|_| ZipError::FieldTooLong("archive comment"))?;
        let count = self.records.len();
        let mut out = self.out;
        let cd_offset = out.len() as u64;
        for record in &self.records {
            write_central_header(&mut out, record);
        }
        let cd_size = out.len() as u64 - cd_offset;
        write_end_records(&mut out, count, cd_offset, cd_size, comment_len, comment);
        Ok(out)
    }

    /// Validates a name and the options shared by files and directories;
    /// returns the packed MS-DOS (time, date).
    fn check_entry(&self, name: &str, options: &FileOptions) -> Result<(u16, u16), ZipError> {
        if !is_safe_path(name) {
            return Err(ZipError::UnsafePath(name.to_owned()));
        }
        if name.len() > FIELD_SIZE_MAX {
            return Err(ZipError::FieldTooLong("entry name"));
        }
        if options
            .comment
            .as_ref()
            .is_some_and(|c| c.len() > FIELD_SIZE_MAX)
        {
            return Err(ZipError::FieldTooLong("entry comment"));
        }
        if self.names.contains(name) {
            return Err(ZipError::DuplicateName(name.to_owned()));
        }
        options.modified.to_dos()
    }

    /// Writes the local header and data, then records the entry.
    fn push_entry(&mut self, name: &str, mut record: CentralRecord, payload: &[u8]) {
        // The pairs of the checks in `check_entry`.
        assert!(record.name.len() <= FIELD_SIZE_MAX && record.comment.len() <= FIELD_SIZE_MAX);
        assert!(!self.names.contains(name));
        assert_eq!(record.offset, self.out.len() as u64);
        assert_eq!(record.compressed_size, payload.len() as u64);
        // Deflated data is kept only when it is smaller.
        assert!(record.compressed_size <= record.uncompressed_size);
        if !record.name.is_ascii() || !record.comment.is_ascii() {
            record.flags |= FLAG_UTF8;
        }
        let sizes64 =
            record.compressed_size >= MARKER_U32 || record.uncompressed_size >= MARKER_U32;
        if sizes64 || record.offset >= MARKER_U32 {
            record.version_needed = VERSION_ZIP64;
        }
        let extra_size = if sizes64 { ZIP64_LOCAL_EXTRA_SIZE } else { 0 };
        let entry_size = LOCAL_HEADER_SIZE + record.name.len() + extra_size + payload.len();
        let out = &mut self.out;
        out.reserve(entry_size);
        out.put_u32(LOCAL_HEADER_SIG);
        out.put_u16(record.version_needed);
        out.put_u16(record.flags);
        out.put_u16(record.method);
        out.put_u16(record.time);
        out.put_u16(record.date);
        out.put_u32(record.crc32);
        if sizes64 {
            out.put_u32(0xFFFF_FFFF);
            out.put_u32(0xFFFF_FFFF);
        } else {
            out.put_u32(record.compressed_size as u32);
            out.put_u32(record.uncompressed_size as u32);
        }
        out.put_u16(record.name.len() as u16);
        out.put_u16(extra_size as u16);
        out.extend_from_slice(&record.name);
        if sizes64 {
            out.put_u16(ZIP64_EXTRA_ID);
            out.put_u16((ZIP64_LOCAL_EXTRA_SIZE - 4) as u16);
            out.put_u64(record.uncompressed_size);
            out.put_u64(record.compressed_size);
        }
        out.extend_from_slice(payload);
        assert_eq!(out.len() as u64, record.offset + entry_size as u64);
        self.names.insert(name.to_owned());
        self.records.push(record);
        assert_eq!(self.names.len(), self.records.len());
    }
}

/// Appends the end records after a central directory of `count` entries
/// and `cd_size` bytes at `cd_offset`: the ZIP64 end record and locator when
/// a value does not fit the classic record, then the classic record with
/// the archive comment.
fn write_end_records(
    out: &mut Vec<u8>,
    count: usize,
    cd_offset: u64,
    cd_size: u64,
    comment_len: u16,
    comment: &[u8],
) {
    assert_eq!(out.len() as u64, cd_offset + cd_size);
    assert_eq!(usize::from(comment_len), comment.len());
    let zip64 = count >= MARKER_U16 || cd_size >= MARKER_U32 || cd_offset >= MARKER_U32;
    if zip64 {
        let eocd64_offset = out.len() as u64;
        out.put_u32(ZIP64_EOCD_SIG);
        out.put_u64(44);
        out.put_u16(VERSION_ZIP64);
        out.put_u16(VERSION_ZIP64);
        out.put_u32(0);
        out.put_u32(0);
        out.put_u64(count as u64);
        out.put_u64(count as u64);
        out.put_u64(cd_size);
        out.put_u64(cd_offset);

        out.put_u32(ZIP64_LOCATOR_SIG);
        out.put_u32(0);
        out.put_u64(eocd64_offset);
        out.put_u32(1);
    }
    let count16 = u16::try_from(count)
        .ok()
        .filter(|&c| usize::from(c) < MARKER_U16);
    out.put_u32(EOCD_SIG);
    out.put_u16(0);
    out.put_u16(0);
    out.put_u16(count16.unwrap_or(0xFFFF));
    out.put_u16(count16.unwrap_or(0xFFFF));
    out.put_u32(clamp32(cd_size));
    out.put_u32(clamp32(cd_offset));
    out.put_u16(comment_len);
    out.extend_from_slice(comment);
    // The end record is the last thing in the archive, which is where the
    // reader starts looking for it.
    let zip64_size = if zip64 {
        ZIP64_EOCD_SIZE + ZIP64_LOCATOR_SIZE
    } else {
        0
    };
    let end_size = zip64_size + EOCD_SIZE + comment.len();
    assert_eq!(out.len() as u64, cd_offset + cd_size + end_size as u64);
}

/// Adds `file_type` to `mode` unless it already carries type bits.
fn with_file_type(mode: u32, file_type: u32) -> u32 {
    let mode = mode & 0xFFFF;
    if mode & S_IFMT == 0 {
        mode | file_type
    } else {
        mode
    }
}

/// The 32-bit field value, or the ZIP64 marker if it does not fit.
fn clamp32(v: u64) -> u32 {
    u32::try_from(v)
        .ok()
        .filter(|&x| u64::from(x) < MARKER_U32)
        .unwrap_or(0xFFFF_FFFF)
}

/// Appends one central directory file header (APPNOTE 4.3.12).
fn write_central_header(out: &mut Vec<u8>, r: &CentralRecord) {
    assert!(r.name.len() <= FIELD_SIZE_MAX && r.comment.len() <= FIELD_SIZE_MAX);
    // The ZIP64 payload: only the values that do not fit their classic
    // field, in this fixed order.
    let mut extra_buffer = [0u8; ZIP64_CENTRAL_EXTRA_PAYLOAD_MAX];
    let mut extra_size = 0;
    for value in [r.uncompressed_size, r.compressed_size, r.offset] {
        if value >= MARKER_U32 {
            extra_buffer[extra_size..extra_size + 8].copy_from_slice(&value.to_le_bytes());
            extra_size += 8;
        }
    }
    let extra = &extra_buffer[..extra_size];
    let start = out.len();
    let host = if r.unix { HOST_UNIX } else { 0 };
    let made_by = host
        | if extra.is_empty() {
            VERSION_DEFAULT
        } else {
            VERSION_ZIP64
        };
    let version_needed = if extra.is_empty() {
        r.version_needed
    } else {
        VERSION_ZIP64
    };

    out.put_u32(CENTRAL_HEADER_SIG);
    out.put_u16(made_by);
    out.put_u16(version_needed);
    out.put_u16(r.flags);
    out.put_u16(r.method);
    out.put_u16(r.time);
    out.put_u16(r.date);
    out.put_u32(r.crc32);
    out.put_u32(clamp32(r.compressed_size));
    out.put_u32(clamp32(r.uncompressed_size));
    out.put_u16(r.name.len() as u16);
    out.put_u16(if extra.is_empty() {
        0
    } else {
        extra.len() as u16 + 4
    });
    out.put_u16(r.comment.len() as u16);
    out.put_u16(0); // disk number start
    out.put_u16(0); // internal attributes
    out.put_u32(r.external_attrs);
    out.put_u32(clamp32(r.offset));
    out.extend_from_slice(&r.name);
    if !extra.is_empty() {
        out.put_u16(ZIP64_EXTRA_ID);
        out.put_u16(extra.len() as u16);
        out.extend_from_slice(extra);
    }
    out.extend_from_slice(&r.comment);
    let extra_field_size = if extra.is_empty() { 0 } else { extra.len() + 4 };
    assert_eq!(
        out.len() - start,
        CENTRAL_HEADER_SIZE + r.name.len() + extra_field_size + r.comment.len()
    );
}
