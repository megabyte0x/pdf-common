//! A bounds-checked little-endian reader over a byte slice.

use crate::OcrError;

/// Reads fixed-size little-endian values and length-prefixed strings,
/// failing with [`OcrError::Truncated`] instead of reading past the end.
#[derive(Debug)]
pub(crate) struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    /// Bytes not read yet.
    pub(crate) fn remaining(&self) -> usize {
        debug_assert!(self.pos <= self.data.len());
        self.data.len() - self.pos
    }

    /// Takes the next `len` bytes.
    pub(crate) fn take(&mut self, len: usize, what: &'static str) -> Result<&'a [u8], OcrError> {
        if len > self.remaining() {
            return Err(OcrError::Truncated(what));
        }
        let out = &self.data[self.pos..self.pos + len];
        self.pos += len;
        Ok(out)
    }

    fn array<const N: usize>(&mut self, what: &'static str) -> Result<[u8; N], OcrError> {
        let bytes = self.take(N, what)?;
        let mut out = [0u8; N];
        out.copy_from_slice(bytes);
        Ok(out)
    }

    pub(crate) fn u8(&mut self, what: &'static str) -> Result<u8, OcrError> {
        Ok(self.array::<1>(what)?[0])
    }

    pub(crate) fn i8(&mut self, what: &'static str) -> Result<i8, OcrError> {
        Ok(i8::from_le_bytes(self.array::<1>(what)?))
    }

    pub(crate) fn i32(&mut self, what: &'static str) -> Result<i32, OcrError> {
        Ok(i32::from_le_bytes(self.array::<4>(what)?))
    }

    pub(crate) fn u32(&mut self, what: &'static str) -> Result<u32, OcrError> {
        Ok(u32::from_le_bytes(self.array::<4>(what)?))
    }

    pub(crate) fn i64(&mut self, what: &'static str) -> Result<i64, OcrError> {
        Ok(i64::from_le_bytes(self.array::<8>(what)?))
    }

    pub(crate) fn f32(&mut self, what: &'static str) -> Result<f32, OcrError> {
        Ok(f32::from_le_bytes(self.array::<4>(what)?))
    }

    pub(crate) fn f64(&mut self, what: &'static str) -> Result<f64, OcrError> {
        Ok(f64::from_le_bytes(self.array::<8>(what)?))
    }

    /// A non-negative 32-bit count or size, at most `max`.
    pub(crate) fn count(&mut self, what: &'static str, max: u32) -> Result<u32, OcrError> {
        let value = self.u32(what)?;
        OcrError::check_limit(what, u64::from(value), u64::from(max))?;
        Ok(value)
    }

    /// A string stored as a 32-bit byte length followed by the bytes; at
    /// most `max_bytes` long and valid UTF-8.
    pub(crate) fn string(
        &mut self,
        what: &'static str,
        max_bytes: u32,
    ) -> Result<&'a str, OcrError> {
        let len = self.count(what, max_bytes)?;
        let bytes = self.take(len as usize, what)?;
        std::str::from_utf8(bytes).map_err(|_| OcrError::Invalid("string is not UTF-8"))
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::panic
)]
mod tests {
    use super::*;

    #[test]
    fn reads_values_and_stops_at_the_end() {
        let data = [1u8, 0, 0, 0, 0xFF, 3, 0, 0, 0, b'a', b'b', b'c'];
        let mut r = Reader::new(&data);
        assert_eq!(r.i32("a"), Ok(1));
        assert_eq!(r.i8("b"), Ok(-1));
        assert_eq!(r.string("s", 10), Ok("abc"));
        assert_eq!(r.remaining(), 0);
        assert_eq!(r.u8("c"), Err(OcrError::Truncated("c")));
    }

    #[test]
    fn rejects_long_and_invalid_strings() {
        let mut r = Reader::new(&[5, 0, 0, 0, b'a']);
        assert!(matches!(
            r.string("s", 4),
            Err(OcrError::LimitExceeded { .. })
        ));
        let mut r = Reader::new(&[5, 0, 0, 0, b'a']);
        assert_eq!(r.string("s", 9), Err(OcrError::Truncated("s")));
        let mut r = Reader::new(&[1, 0, 0, 0, 0xFF]);
        assert!(matches!(r.string("s", 9), Err(OcrError::Invalid(_))));
    }
}
