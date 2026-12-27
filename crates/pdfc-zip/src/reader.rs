//! Archive reader: locates the end-of-central-directory record (APPNOTE
//! 4.3.16, with ZIP64 4.3.14–4.3.15), parses the central directory and
//! extracts entries with bounds, size and CRC checks.

use std::collections::HashMap;

use crate::bytes::{
    CENTRAL_HEADER_SIG, CENTRAL_HEADER_SIZE, Cursor, EOCD_SIG, EOCD_SIZE, LOCAL_HEADER_SIG,
    LOCAL_HEADER_SIZE, UNICODE_PATH_EXTRA_ID, ZIP64_EOCD_SIG, ZIP64_EOCD_SIZE, ZIP64_EXTRA_ID,
    ZIP64_LOCATOR_SIG, ZIP64_LOCATOR_SIZE, extra_fields, u32_at,
};
use crate::names::decode_name;
use crate::{DosDateTime, ZipError};

/// General-purpose flag: the entry is encrypted.
const FLAG_ENCRYPTED: u16 = 1;
/// General-purpose flag: the entry uses strong encryption.
const FLAG_STRONG_ENCRYPTION: u16 = 1 << 6;
/// General-purpose flag: the name and comment are UTF-8.
const FLAG_UTF8: u16 = 1 << 11;
/// Compression method 0: stored.
const METHOD_STORED: u16 = 0;
/// Compression method 8: DEFLATE.
const METHOD_DEFLATE: u16 = 8;
/// Compression method 99: `WinZip` AES encryption.
const METHOD_AES: u16 = 99;
/// "Version made by" host system 3: Unix.
const HOST_UNIX: u8 = 3;
/// Unix file-type bits of a mode.
const S_IFMT: u32 = 0o170_000;
/// Unix file type: directory.
const S_IFDIR: u32 = 0o040_000;
/// DEFLATE cannot expand data by more than about 1032:1; larger declared
/// ratios are rejected before any work is done.
const DEFLATE_RATIO_MAX: u64 = 1032;
/// Longest archive comment, which bounds the search for the end record.
const COMMENT_SIZE_MAX: usize = u16::MAX as usize;
/// Marker of a 32-bit field whose value is in the ZIP64 extra field.
const MARKER_U32: u64 = 0xFFFF_FFFF;
/// Marker of a 16-bit field whose value is in the ZIP64 extra field.
const MARKER_U16: u16 = 0xFFFF;

/// One entry of the central directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Entry name, decoded from UTF-8 (or IBM code page 437 for legacy
    /// archives). Check it with [`is_safe_path`](crate::is_safe_path)
    /// before using it as a file-system path.
    pub name: String,
    /// Size of the stored (possibly compressed) data in bytes.
    pub compressed_size: u64,
    /// Size of the data after extraction in bytes.
    pub uncompressed_size: u64,
    /// CRC-32 of the extracted data.
    pub crc32: u32,
    /// Compression method (0 = stored, 8 = deflate; others are unsupported).
    pub method: u16,
    /// Whether the entry is a directory.
    pub is_directory: bool,
    /// Last-modified time as recorded (fields are not range-checked).
    pub modified: DosDateTime,
    header_offset: u64,
    flags: u16,
}

impl Entry {
    /// Whether the entry is encrypted (and therefore cannot be read).
    #[must_use]
    pub fn is_encrypted(&self) -> bool {
        self.flags & (FLAG_ENCRYPTED | FLAG_STRONG_ENCRYPTION) != 0 || self.method == METHOD_AES
    }
}

/// A read-only view of a ZIP archive held in memory.
///
/// Only the central directory is parsed up front; entry data is located,
/// decompressed and verified when [`ZipArchive::read`] is called.
///
/// # Examples
///
/// ```
/// use pdfc_zip::{FileOptions, ZipArchive, ZipWriter};
///
/// let mut zip = ZipWriter::new();
/// zip.add_file("hello.txt", b"hello, world", &FileOptions::default())?;
/// let bytes = zip.finish()?;
///
/// let archive = ZipArchive::new(&bytes)?;
/// let entry = archive.by_name("hello.txt").ok_or(pdfc_zip::ZipError::NotZip)?;
/// assert_eq!(archive.read(entry)?, b"hello, world");
/// # Ok::<(), pdfc_zip::ZipError>(())
/// ```
#[derive(Debug)]
pub struct ZipArchive<'a> {
    data: &'a [u8],
    entries: Vec<Entry>,
    index: HashMap<String, usize>,
    comment: String,
}

/// Directory location as recorded in the end records.
struct Directory {
    count: u64,
    size: u64,
    offset: u64,
    /// Where the end records start; the directory must end at or before it.
    end: usize,
    comment: String,
}

impl<'a> ZipArchive<'a> {
    /// Parses the central directory of `bytes`.
    ///
    /// Data prepended to the archive (for example a self-extractor stub) is
    /// tolerated: offsets are re-based if the directory is found where the
    /// end record implies rather than where it claims.
    ///
    /// # Errors
    ///
    /// [`ZipError::NotZip`] if no end record is found,
    /// [`ZipError::MultiDisk`] for split archives, and
    /// [`ZipError::Truncated`] or [`ZipError::InvalidArchive`] for damaged
    /// end records or central directory headers.
    pub fn new(bytes: &'a [u8]) -> Result<Self, ZipError> {
        Self::with_entry_limit(bytes, u64::MAX)
    }

    /// Opens an archive after checking the entry count before index allocation.
    /// # Errors
    /// As for [`Self::new`], also rejecting more than `max_entries` records.
    pub fn with_entry_limit(bytes: &'a [u8], max_entries: u64) -> Result<Self, ZipError> {
        let dir = find_directory(bytes)?;
        if dir.count > max_entries {
            return Err(ZipError::InvalidArchive("entry count limit"));
        }
        let (cd_start, shift) = locate_directory(bytes, &dir)?;
        let cd_len = usize::try_from(dir.size).map_err(|_| ZipError::Truncated)?;
        let cd = bytes
            .get(cd_start..cd_start + cd_len)
            .ok_or(ZipError::Truncated)?;

        let entries = parse_entries(cd, dir.count, shift)?;
        let mut index = HashMap::with_capacity(entries.len());
        for (i, e) in entries.iter().enumerate() {
            index.entry(e.name.clone()).or_insert(i);
        }
        Ok(Self {
            data: bytes,
            entries,
            index,
            comment: dir.comment,
        })
    }

    /// Number of entries in the central directory.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the archive has no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The entries in central-directory order.
    pub fn entries(&self) -> impl Iterator<Item = &Entry> + '_ {
        self.entries.iter()
    }

    /// Looks up an entry by exact name. If several entries share a name, the
    /// first is returned.
    #[must_use]
    pub fn by_name(&self, name: &str) -> Option<&Entry> {
        self.index.get(name).and_then(|&i| self.entries.get(i))
    }

    /// The archive comment.
    #[must_use]
    pub fn comment(&self) -> &str {
        &self.comment
    }

    /// Extracts an entry, verifying its size and CRC-32.
    ///
    /// # Errors
    ///
    /// See [`ZipArchive::read_with_limit`].
    pub fn read(&self, entry: &Entry) -> Result<Vec<u8>, ZipError> {
        self.read_with_limit(entry, usize::MAX)
    }

    /// Extracts an entry whose uncompressed size is at most `max_size` bytes.
    ///
    /// # Errors
    ///
    /// [`ZipError::SizeLimitExceeded`] if the recorded size exceeds
    /// `max_size`, [`ZipError::Encrypted`], [`ZipError::UnsupportedMethod`],
    /// [`ZipError::Truncated`] or [`ZipError::InvalidArchive`] if the data
    /// lies outside the archive or the local header is damaged,
    /// [`ZipError::Inflate`] for corrupt deflate data,
    /// [`ZipError::SizeMismatch`] and [`ZipError::ChecksumMismatch`] if the
    /// result disagrees with the central directory.
    pub fn read_with_limit(&self, entry: &Entry, max_size: usize) -> Result<Vec<u8>, ZipError> {
        if entry.is_encrypted() {
            return Err(ZipError::Encrypted);
        }
        if entry.method != METHOD_STORED && entry.method != METHOD_DEFLATE {
            return Err(ZipError::UnsupportedMethod(entry.method));
        }
        let limit = max_size as u64;
        if entry.uncompressed_size > limit {
            return Err(ZipError::SizeLimitExceeded {
                size: entry.uncompressed_size,
                limit,
            });
        }
        let size =
            usize::try_from(entry.uncompressed_size).map_err(|_| ZipError::SizeLimitExceeded {
                size: entry.uncompressed_size,
                limit,
            })?;
        let raw = self.entry_data(entry)?;
        let out = if entry.method == METHOD_STORED {
            stored_data(entry, raw)?
        } else {
            inflate_data(entry, raw, size)?
        };
        check_extracted(entry, &out)?;
        Ok(out)
    }

    /// Locates an entry's stored bytes via its local header.
    fn entry_data(&self, entry: &Entry) -> Result<&'a [u8], ZipError> {
        let offset = usize::try_from(entry.header_offset).map_err(|_| ZipError::Truncated)?;
        let header = offset
            .checked_add(LOCAL_HEADER_SIZE)
            .and_then(|end| self.data.get(offset..end))
            .ok_or(ZipError::Truncated)?;
        let mut c = Cursor::new(header);
        if c.u32()? != LOCAL_HEADER_SIG {
            return Err(ZipError::InvalidArchive("bad local file header signature"));
        }
        c.take(22)?;
        let name_len = usize::from(c.u16()?);
        let extra_len = usize::from(c.u16()?);
        let start = offset + LOCAL_HEADER_SIZE + name_len + extra_len;
        let len = usize::try_from(entry.compressed_size).map_err(|_| ZipError::Truncated)?;
        start
            .checked_add(len)
            .and_then(|end| self.data.get(start..end))
            .ok_or(ZipError::Truncated)
    }
}

/// Parses the `count` headers of the central directory `cd`, adding
/// `shift` to every recorded offset.
fn parse_entries(cd: &[u8], count: u64, shift: u64) -> Result<Vec<Entry>, ZipError> {
    const INITIAL_ENTRIES: usize = 256;
    // Never trust the declared count for allocation or iteration: every
    // header takes at least `CENTRAL_HEADER_SIZE` bytes of the directory, so
    // parsing one more header than fit is certain to fail, exactly as it
    // would have when reached with a larger declared count.
    let entry_count_max = cd.len() / CENTRAL_HEADER_SIZE;
    let capacity = usize::try_from(count)
        .unwrap_or(usize::MAX)
        .min(entry_count_max);
    // Only parsed headers justify growing the index beyond the initial batch.
    let mut entries = Vec::with_capacity(capacity.min(INITIAL_ENTRIES));
    let mut cursor = Cursor::new(cd);
    for _ in 0..count.min(entry_count_max as u64 + 1) {
        entries.push(parse_central_header(&mut cursor, shift)?);
    }
    assert!(entries.len() <= entry_count_max);
    assert_eq!(entries.len() as u64, count);
    Ok(entries)
}

/// Checks extracted data against the size and CRC-32 recorded for it.
fn check_extracted(entry: &Entry, out: &[u8]) -> Result<(), ZipError> {
    if out.len() as u64 != entry.uncompressed_size {
        return Err(ZipError::SizeMismatch {
            expected: entry.uncompressed_size,
            actual: out.len() as u64,
        });
    }
    let actual = pdfc_flate::crc32(out);
    if actual != entry.crc32 {
        return Err(ZipError::ChecksumMismatch {
            expected: entry.crc32,
            actual,
        });
    }
    Ok(())
}

/// The data of a stored entry, whose two recorded sizes must agree.
fn stored_data(entry: &Entry, raw: &[u8]) -> Result<Vec<u8>, ZipError> {
    assert_eq!(entry.method, METHOD_STORED);
    if entry.compressed_size != entry.uncompressed_size {
        return Err(ZipError::SizeMismatch {
            expected: entry.uncompressed_size,
            actual: entry.compressed_size,
        });
    }
    Ok(raw.to_vec())
}

/// Decompresses a deflated entry into at most `size` bytes, its recorded
/// uncompressed size.
fn inflate_data(entry: &Entry, raw: &[u8], size: usize) -> Result<Vec<u8>, ZipError> {
    assert_eq!(entry.method, METHOD_DEFLATE);
    assert_eq!(size as u64, entry.uncompressed_size);
    let plausible = entry
        .compressed_size
        .saturating_mul(DEFLATE_RATIO_MAX)
        .saturating_add(64);
    if entry.uncompressed_size > plausible {
        return Err(ZipError::InvalidArchive("implausible compression ratio"));
    }
    let options = pdfc_flate::InflateOptions {
        max_output: size,
        verify_checksum: false,
        allow_truncated: false,
    };
    match pdfc_flate::inflate_with(raw, &options) {
        Ok(out) => {
            // The pair of `max_output` above.
            assert!(out.len() <= size);
            Ok(out)
        }
        Err(pdfc_flate::InflateError::OutputLimitExceeded) => Err(ZipError::InvalidArchive(
            "entry data is larger than its recorded size",
        )),
        Err(e) => Err(ZipError::Inflate(e)),
    }
}

/// Finds and parses the end-of-central-directory records.
fn find_directory(data: &[u8]) -> Result<Directory, ZipError> {
    if data.len() < EOCD_SIZE {
        return Err(ZipError::NotZip);
    }
    let last = data.len() - EOCD_SIZE;
    let first = last.saturating_sub(COMMENT_SIZE_MAX);
    let mut fallback = None;
    let mut found = None;
    // At most `COMMENT_SIZE_MAX + 1` candidate positions.
    for pos in (first..=last).rev() {
        if u32_at(data, pos) != Some(EOCD_SIG) {
            continue;
        }
        let comment_len = usize::from(u16::from_le_bytes([data[pos + 20], data[pos + 21]]));
        let end = pos + EOCD_SIZE + comment_len;
        if end == data.len() {
            found = Some(pos);
            break;
        }
        if end < data.len() && fallback.is_none() {
            // Trailing bytes after the comment: accept if nothing better.
            fallback = Some(pos);
        }
    }
    let pos = found.or(fallback).ok_or(ZipError::NotZip)?;
    assert!(pos + EOCD_SIZE <= data.len());

    let mut c = Cursor::new(&data[pos + 4..]);
    let disk = c.u16()?;
    let cd_disk = c.u16()?;
    let disk_entries = c.u16()?;
    let total_entries = c.u16()?;
    let cd_size = c.u32()?;
    let cd_offset = c.u32()?;
    let comment_len = usize::from(c.u16()?);
    let comment_raw = c.take(comment_len.min(c.remaining()))?;
    let comment = decode_name(comment_raw, false);

    if let Some(dir) = find_zip64_directory(data, pos, comment.clone())? {
        return Ok(dir);
    }
    if disk != 0 || cd_disk != 0 || disk_entries != total_entries {
        return Err(ZipError::MultiDisk);
    }
    Ok(Directory {
        count: u64::from(total_entries),
        size: u64::from(cd_size),
        offset: u64::from(cd_offset),
        end: pos,
        comment,
    })
}

/// Reads the ZIP64 end record if a locator precedes the classic end record.
fn find_zip64_directory(
    data: &[u8],
    eocd_pos: usize,
    comment: String,
) -> Result<Option<Directory>, ZipError> {
    let Some(loc_pos) = eocd_pos.checked_sub(ZIP64_LOCATOR_SIZE) else {
        return Ok(None);
    };
    if u32_at(data, loc_pos) != Some(ZIP64_LOCATOR_SIG) {
        return Ok(None);
    }
    let mut c = Cursor::new(&data[loc_pos + 4..eocd_pos]);
    let eocd64_disk = c.u32()?;
    let eocd64_offset = c.u64()?;
    let disks = c.u32()?;
    if eocd64_disk != 0 || disks > 1 {
        return Err(ZipError::MultiDisk);
    }
    // The record normally sits right before the locator; fall back to the
    // recorded offset only if that is where its signature is.
    let expected = loc_pos.checked_sub(ZIP64_EOCD_SIZE);
    let recorded = usize::try_from(eocd64_offset).ok();
    let rec_pos = [recorded, expected]
        .into_iter()
        .flatten()
        .find(|&p| p < loc_pos && u32_at(data, p) == Some(ZIP64_EOCD_SIG))
        .ok_or(ZipError::InvalidArchive(
            "ZIP64 end of central directory not found",
        ))?;
    assert!(rec_pos < loc_pos && loc_pos < eocd_pos);

    let mut c = Cursor::new(data.get(rec_pos + 4..loc_pos).ok_or(ZipError::Truncated)?);
    let _record_size = c.u64()?;
    let _made_by = c.u16()?;
    let _needed = c.u16()?;
    let disk = c.u32()?;
    let cd_disk = c.u32()?;
    let disk_entries = c.u64()?;
    let total_entries = c.u64()?;
    let cd_size = c.u64()?;
    let cd_offset = c.u64()?;
    if disk != 0 || cd_disk != 0 || disk_entries != total_entries {
        return Err(ZipError::MultiDisk);
    }
    Ok(Some(Directory {
        count: total_entries,
        size: cd_size,
        offset: cd_offset,
        end: rec_pos,
        comment,
    }))
}

/// Returns the directory's start and the shift to add to recorded offsets.
fn locate_directory(data: &[u8], dir: &Directory) -> Result<(usize, u64), ZipError> {
    let size = usize::try_from(dir.size).map_err(|_| ZipError::Truncated)?;
    let actual = dir.end.checked_sub(size).ok_or(ZipError::InvalidArchive(
        "central directory larger than the archive",
    ))?;
    let recorded = usize::try_from(dir.offset).ok();
    let has_header = |p: usize| dir.count == 0 || u32_at(data, p) == Some(CENTRAL_HEADER_SIG);
    assert!(dir.end <= data.len());
    if let Some(r) = recorded.filter(|&r| r.checked_add(size).is_some_and(|e| e <= dir.end))
        && has_header(r)
    {
        return Ok((r, 0));
    }
    if has_header(actual) && (actual as u64) >= dir.offset {
        // The directory then ends exactly where the end records start.
        assert_eq!(actual + size, dir.end);
        return Ok((actual, actual as u64 - dir.offset));
    }
    Err(ZipError::InvalidArchive(
        "central directory not found at its recorded offset",
    ))
}

/// Parses one central directory file header (APPNOTE 4.3.12).
fn parse_central_header(c: &mut Cursor<'_>, shift: u64) -> Result<Entry, ZipError> {
    if c.u32()? != CENTRAL_HEADER_SIG {
        return Err(ZipError::InvalidArchive(
            "bad central directory header signature",
        ));
    }
    let made_by = c.u16()?;
    let _needed = c.u16()?;
    let flags = c.u16()?;
    let method = c.u16()?;
    let time = c.u16()?;
    let date = c.u16()?;
    let crc32 = c.u32()?;
    let compressed_size = u64::from(c.u32()?);
    let uncompressed_size = u64::from(c.u32()?);
    let name_len = usize::from(c.u16()?);
    let extra_len = usize::from(c.u16()?);
    let comment_len = usize::from(c.u16()?);
    let disk_start = c.u16()?;
    let _internal = c.u16()?;
    let external = c.u32()?;
    let offset = u64::from(c.u32()?);
    let raw_name = c.take(name_len)?;
    let extra = c.take(extra_len)?;
    c.take(comment_len)?;

    let mut name = decode_name(raw_name, flags & FLAG_UTF8 != 0);
    let mut location = Location {
        uncompressed_size,
        compressed_size,
        offset,
        disk: u32::from(disk_start),
    };
    for (id, field) in extra_fields(extra) {
        match id {
            ZIP64_EXTRA_ID => location.read_zip64_field(field, disk_start)?,
            UNICODE_PATH_EXTRA_ID if flags & FLAG_UTF8 == 0 => {
                if let Some(unicode) = unicode_path(field, raw_name) {
                    name = unicode;
                }
            }
            _ => {}
        }
    }
    let Location {
        uncompressed_size,
        compressed_size,
        offset,
        disk,
    } = location;
    if disk != 0 {
        return Err(ZipError::MultiDisk);
    }
    let offset = offset.checked_add(shift).ok_or(ZipError::Truncated)?;
    let unix_dir = (made_by >> 8) as u8 == HOST_UNIX && (external >> 16) & S_IFMT == S_IFDIR;
    Ok(Entry {
        is_directory: name.ends_with('/') || unix_dir,
        name,
        compressed_size,
        uncompressed_size,
        crc32,
        method,
        modified: DosDateTime::from_dos(time, date),
        header_offset: offset,
        flags,
    })
}

/// Where an entry's data is: the fields of a central directory header that
/// a ZIP64 extra field can override.
struct Location {
    uncompressed_size: u64,
    compressed_size: u64,
    offset: u64,
    disk: u32,
}

impl Location {
    /// Applies a ZIP64 extended information field. Only the values whose
    /// classic field holds the marker appear, in this fixed order;
    /// `disk_start` is the classic disk number field.
    fn read_zip64_field(&mut self, field: &[u8], disk_start: u16) -> Result<(), ZipError> {
        let mut z = Cursor::new(field);
        if self.uncompressed_size == MARKER_U32 {
            self.uncompressed_size = z.u64()?;
        }
        if self.compressed_size == MARKER_U32 {
            self.compressed_size = z.u64()?;
        }
        if self.offset == MARKER_U32 {
            self.offset = z.u64()?;
        }
        if disk_start == MARKER_U16 {
            self.disk = z.u32()?;
        }
        Ok(())
    }
}

/// Decodes an Info-ZIP Unicode Path extra field, which is only valid while
/// its CRC matches the header's own name bytes.
fn unicode_path(field: &[u8], raw_name: &[u8]) -> Option<String> {
    let mut c = Cursor::new(field);
    let version = c.take(1).ok()?;
    let crc = c.u32().ok()?;
    if version != [1] || crc != pdfc_flate::crc32(raw_name) {
        return None;
    }
    let rest = c.take(c.remaining()).ok()?;
    std::str::from_utf8(rest).ok().map(str::to_owned)
}
