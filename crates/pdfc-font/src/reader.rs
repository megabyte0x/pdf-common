//! Bounds-checked big-endian reads. Every read of untrusted font data goes
//! through these helpers, which fail with [`FontError::Truncated`] instead
//! of panicking.

use crate::error::{FontError, Result};

/// Reads one byte at `offset`.
#[inline]
pub(crate) fn u8_at(data: &[u8], offset: usize) -> Result<u8> {
    data.get(offset).copied().ok_or(FontError::Truncated)
}

/// Reads a big-endian `u16` at `offset`.
#[inline]
pub(crate) fn u16_at(data: &[u8], offset: usize) -> Result<u16> {
    match data.get(offset..offset.wrapping_add(2)) {
        Some(&[a, b]) => Ok(u16::from_be_bytes([a, b])),
        _ => Err(FontError::Truncated),
    }
}

/// Reads a big-endian `i16` at `offset`.
#[inline]
pub(crate) fn i16_at(data: &[u8], offset: usize) -> Result<i16> {
    u16_at(data, offset).map(|v| v as i16)
}

/// Reads a big-endian 24-bit unsigned integer at `offset`.
#[inline]
pub(crate) fn u24_at(data: &[u8], offset: usize) -> Result<u32> {
    match data.get(offset..offset.wrapping_add(3)) {
        Some(&[a, b, c]) => Ok(u32::from_be_bytes([0, a, b, c])),
        _ => Err(FontError::Truncated),
    }
}

/// Reads a big-endian `u32` at `offset`.
#[inline]
pub(crate) fn u32_at(data: &[u8], offset: usize) -> Result<u32> {
    match data.get(offset..offset.wrapping_add(4)) {
        Some(&[a, b, c, d]) => Ok(u32::from_be_bytes([a, b, c, d])),
        _ => Err(FontError::Truncated),
    }
}

/// Reads a big-endian `i32` at `offset`.
#[inline]
pub(crate) fn i32_at(data: &[u8], offset: usize) -> Result<i32> {
    u32_at(data, offset).map(|v| v as i32)
}

/// Reads a 16.16 fixed-point number at `offset`.
#[inline]
pub(crate) fn fixed_at(data: &[u8], offset: usize) -> Result<f32> {
    i32_at(data, offset).map(|v| v as f32 / 65536.0)
}

/// Reads a 2.14 fixed-point number at `offset`.
#[inline]
pub(crate) fn f2dot14_at(data: &[u8], offset: usize) -> Result<f32> {
    i16_at(data, offset).map(|v| f32::from(v) / 16384.0)
}

/// Returns `len` bytes starting at `offset`.
#[inline]
pub(crate) fn slice_at(data: &[u8], offset: usize, len: usize) -> Result<&[u8]> {
    let end = offset.checked_add(len).ok_or(FontError::Truncated)?;
    data.get(offset..end).ok_or(FontError::Truncated)
}

/// A forward cursor over big-endian data.
#[derive(Clone, Debug)]
pub(crate) struct Cursor<'a> {
    /// The bytes being read.
    data: &'a [u8],
    /// Offset of the next unread byte; may point past the end, in which
    /// case every read fails.
    position: usize,
}

impl<'a> Cursor<'a> {
    /// Starts reading at `offset` within `data`.
    pub(crate) fn at(data: &'a [u8], offset: usize) -> Self {
        Self {
            data,
            position: offset,
        }
    }

    /// The bytes being read.
    pub(crate) fn data(&self) -> &'a [u8] {
        self.data
    }

    /// Offset of the next unread byte.
    pub(crate) fn position(&self) -> usize {
        self.position
    }

    /// Reads one byte.
    pub(crate) fn u8(&mut self) -> Result<u8> {
        let v = u8_at(self.data, self.position)?;
        self.position += 1;
        Ok(v)
    }

    /// Reads a `u16`.
    pub(crate) fn u16(&mut self) -> Result<u16> {
        let v = u16_at(self.data, self.position)?;
        self.position += 2;
        Ok(v)
    }

    /// Reads an `i16`.
    pub(crate) fn i16(&mut self) -> Result<i16> {
        self.u16().map(|v| v as i16)
    }

    /// Reads a `u32`.
    pub(crate) fn u32(&mut self) -> Result<u32> {
        let v = u32_at(self.data, self.position)?;
        self.position += 4;
        Ok(v)
    }

    /// Reads `n` bytes.
    pub(crate) fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let v = slice_at(self.data, self.position, n)?;
        self.position += n;
        Ok(v)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn reads_are_bounds_checked() {
        let data = [0x12, 0x34, 0x56, 0x78, 0x9A];
        assert_eq!(u16_at(&data, 0), Ok(0x1234));
        assert_eq!(u24_at(&data, 1), Ok(0x34_5678));
        assert_eq!(u32_at(&data, 1), Ok(0x3456_789A));
        assert_eq!(u32_at(&data, 2), Err(FontError::Truncated));
        assert_eq!(u16_at(&data, usize::MAX), Err(FontError::Truncated));
        assert_eq!(slice_at(&data, usize::MAX, 2), Err(FontError::Truncated));
        let mut c = Cursor::at(&data, 3);
        assert_eq!(c.u16(), Ok(0x789A));
        assert_eq!(c.u8(), Err(FontError::Truncated));
    }
}
