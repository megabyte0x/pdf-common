//! Little-endian field access with bounds checks, and the record signatures
//! of PKWARE's APPNOTE.TXT (6.3.10).

use crate::ZipError;

/// Signature of a local file header (APPNOTE 4.3.7).
pub(crate) const LOCAL_HEADER_SIG: u32 = 0x0403_4B50;
/// Signature of a central directory file header (APPNOTE 4.3.12).
pub(crate) const CENTRAL_HEADER_SIG: u32 = 0x0201_4B50;
/// Signature of the end of central directory record (APPNOTE 4.3.16).
pub(crate) const EOCD_SIG: u32 = 0x0605_4B50;
/// Signature of the ZIP64 end of central directory record (APPNOTE 4.3.14).
pub(crate) const ZIP64_EOCD_SIG: u32 = 0x0606_4B50;
/// Signature of the ZIP64 end of central directory locator (APPNOTE 4.3.15).
pub(crate) const ZIP64_LOCATOR_SIG: u32 = 0x0706_4B50;

/// Fixed part of a local file header, in bytes.
pub(crate) const LOCAL_HEADER_SIZE: usize = 30;
/// Fixed part of a central directory file header, in bytes.
pub(crate) const CENTRAL_HEADER_SIZE: usize = 46;
/// Fixed part of the end of central directory record, in bytes.
pub(crate) const EOCD_SIZE: usize = 22;
/// The ZIP64 end of central directory record without extensible data.
pub(crate) const ZIP64_EOCD_SIZE: usize = 56;
/// The ZIP64 end of central directory locator, in bytes.
pub(crate) const ZIP64_LOCATOR_SIZE: usize = 20;

// Each record size is its signature plus the fields APPNOTE lists for it,
// which the reader and the writer read and write one by one.
const _: () = assert!(LOCAL_HEADER_SIZE == 4 + 5 * 2 + 3 * 4 + 2 * 2);
const _: () = assert!(CENTRAL_HEADER_SIZE == 4 + 6 * 2 + 3 * 4 + 5 * 2 + 2 * 4);
const _: () = assert!(EOCD_SIZE == 4 + 4 * 2 + 2 * 4 + 2);
const _: () = assert!(ZIP64_EOCD_SIZE == 4 + 8 + 2 * 2 + 2 * 4 + 4 * 8);
const _: () = assert!(ZIP64_LOCATOR_SIZE == 4 + 4 + 8 + 4);

/// Extra-field tag of the ZIP64 extended information field.
pub(crate) const ZIP64_EXTRA_ID: u16 = 0x0001;
/// Extra-field tag of the Info-ZIP Unicode Path field.
pub(crate) const UNICODE_PATH_EXTRA_ID: u16 = 0x7075;

/// A cursor over a byte slice whose reads fail with
/// [`ZipError::Truncated`] instead of panicking.
pub(crate) struct Cursor<'a> {
    /// The bytes being read.
    data: &'a [u8],
    /// Offset of the next unread byte; never past the end of `data`.
    position: usize,
}

impl<'a> Cursor<'a> {
    /// Starts reading at the first byte of `data`.
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { data, position: 0 }
    }

    /// Returns the next `n` bytes and moves past them.
    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8], ZipError> {
        let end = self.position.checked_add(n).ok_or(ZipError::Truncated)?;
        let out = self
            .data
            .get(self.position..end)
            .ok_or(ZipError::Truncated)?;
        self.position = end;
        assert!(self.position <= self.data.len());
        Ok(out)
    }

    /// Reads a little-endian `u16`.
    pub(crate) fn u16(&mut self) -> Result<u16, ZipError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    /// Reads a little-endian `u32`.
    pub(crate) fn u32(&mut self) -> Result<u32, ZipError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Reads a little-endian `u64`.
    pub(crate) fn u64(&mut self) -> Result<u64, ZipError> {
        let b = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Ok(u64::from_le_bytes(a))
    }

    /// Number of bytes not read yet.
    pub(crate) fn remaining(&self) -> usize {
        self.data.len() - self.position
    }
}

/// Reads a little-endian `u32` at `offset`, if it is in bounds.
pub(crate) fn u32_at(data: &[u8], offset: usize) -> Option<u32> {
    let b = data.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Iterates over the (id, payload) pairs of an extra field. Iteration stops
/// at the first malformed entry rather than failing, as many tools pad
/// extra fields with junk.
///
/// Every item consumes at least its four-byte header, so there are at most
/// `extra.len() / 4` items.
pub(crate) fn extra_fields(extra: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    let mut cur = Cursor::new(extra);
    std::iter::from_fn(move || {
        let id = cur.u16().ok()?;
        let len = cur.u16().ok()?;
        let data = cur.take(usize::from(len)).ok()?;
        Some((id, data))
    })
}

/// Appends little-endian integers to a buffer.
pub(crate) trait PutLe {
    fn put_u16(&mut self, v: u16);
    fn put_u32(&mut self, v: u32);
    fn put_u64(&mut self, v: u64);
}

impl PutLe for Vec<u8> {
    fn put_u16(&mut self, v: u16) {
        self.extend_from_slice(&v.to_le_bytes());
    }
    fn put_u32(&mut self, v: u32) {
        self.extend_from_slice(&v.to_le_bytes());
    }
    fn put_u64(&mut self, v: u64) {
        self.extend_from_slice(&v.to_le_bytes());
    }
}
