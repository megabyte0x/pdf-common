//! Requests and answers: fields one after the other, little-endian.

use crate::failure::Failure;

/// Reads a request field by field.
#[derive(Clone, Debug)]
pub(crate) struct Reader<'a> {
    left: &'a [u8],
}

impl<'a> Reader<'a> {
    pub(crate) fn new(request: &'a [u8]) -> Self {
        Self { left: request }
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], Failure> {
        let (taken, left) = self
            .left
            .split_at_checked(length)
            .ok_or_else(|| Failure::invalid("the request is cut short"))?;
        self.left = left;
        Ok(taken)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], Failure> {
        let mut array = [0; N];
        array.copy_from_slice(self.take(N)?);
        Ok(array)
    }

    pub(crate) fn u8(&mut self) -> Result<u8, Failure> {
        self.array::<1>().map(|[byte]| byte)
    }

    /// A yes or no: 1 or 0.
    pub(crate) fn flag(&mut self) -> Result<bool, Failure> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Failure::invalid("the request holds an unknown choice")),
        }
    }

    pub(crate) fn u32(&mut self) -> Result<u32, Failure> {
        self.array().map(u32::from_le_bytes)
    }

    pub(crate) fn i32(&mut self) -> Result<i32, Failure> {
        self.array().map(i32::from_le_bytes)
    }

    pub(crate) fn f64(&mut self) -> Result<f64, Failure> {
        self.array().map(f64::from_le_bytes)
    }

    pub(crate) fn bytes(&mut self) -> Result<&'a [u8], Failure> {
        let length = self.u32()? as usize;
        self.take(length)
    }

    pub(crate) fn text(&mut self) -> Result<&'a str, Failure> {
        std::str::from_utf8(self.bytes()?)
            .map_err(|_| Failure::invalid("the request holds text that is not UTF-8"))
    }

    /// Reads a list whose length comes first. Every entry takes up at least
    /// one byte, so a length beyond what is left is refused at once, and no
    /// memory is set aside for it.
    pub(crate) fn list<T>(
        &mut self,
        entries_max: usize,
        mut entry: impl FnMut(&mut Self) -> Result<T, Failure>,
    ) -> Result<Vec<T>, Failure> {
        let count = self.u32()? as usize;
        if count > entries_max {
            return Err(Failure::limit("too many entries in the request"));
        }
        if count > self.left.len() {
            return Err(Failure::invalid("the request is cut short"));
        }
        (0..count).map(|_| entry(self)).collect()
    }

    /// Everything that is left, which is the PDF in most requests.
    pub(crate) fn rest(self) -> &'a [u8] {
        self.left
    }
}

/// Writes an answer field by field.
#[derive(Debug, Default)]
pub(crate) struct Writer {
    out: Vec<u8>,
}

impl Writer {
    pub(crate) fn u8(&mut self, value: u8) {
        self.out.push(value);
    }

    /// A count or a size. Nothing in an answer reaches 4 GiB, as wasm32 has
    /// no more memory than that.
    pub(crate) fn count(&mut self, value: usize) -> Result<(), Failure> {
        let value = u32::try_from(value).map_err(|_| Failure::limit("the answer is too large"))?;
        self.out.extend_from_slice(&value.to_le_bytes());
        Ok(())
    }

    pub(crate) fn f64(&mut self, value: f64) {
        self.out.extend_from_slice(&value.to_le_bytes());
    }

    pub(crate) fn bytes(&mut self, value: &[u8]) -> Result<(), Failure> {
        self.count(value.len())?;
        self.out.extend_from_slice(value);
        Ok(())
    }

    pub(crate) fn raw(&mut self, value: &[u8]) {
        self.out.extend_from_slice(value);
    }

    /// Pixels of red, green and blue, with an alpha that hides what is below.
    pub(crate) fn pixels(&mut self, rgb: &[u8]) {
        self.out.reserve(rgb.len() / 3 * 4);
        for &[red, green, blue] in rgb.as_chunks::<3>().0 {
            self.out.extend_from_slice(&[red, green, blue, 255]);
        }
    }

    pub(crate) fn finish(self) -> Vec<u8> {
        self.out
    }
}

#[cfg(all(test, feature = "pages"))]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::{STATUS_INVALID, STATUS_LIMIT};

    #[test]
    fn fields_come_back_as_written() {
        let mut writer = Writer::default();
        writer.u8(1);
        writer.count(7).unwrap();
        writer.f64(-0.5);
        writer.bytes("é".as_bytes()).unwrap();
        writer.raw(b"%PDF");
        let request = writer.finish();
        let mut reader = Reader::new(&request);
        assert!(reader.flag().unwrap());
        assert_eq!(reader.u32().unwrap(), 7);
        assert_eq!(reader.f64().unwrap().to_bits(), (-0.5_f64).to_bits());
        assert_eq!(reader.text().unwrap(), "é");
        assert_eq!(reader.rest(), b"%PDF");
    }

    #[test]
    fn short_and_false_requests_are_refused() {
        let status = |failure: Failure| failure.status();
        assert_eq!(
            status(Reader::new(&[1, 2, 3]).u32().unwrap_err()),
            STATUS_INVALID
        );
        assert_eq!(
            status(Reader::new(&[2]).flag().unwrap_err()),
            STATUS_INVALID
        );
        // A length of 5 with 4 bytes behind it, and with 5.
        assert!(Reader::new(&[5, 0, 0, 0, 1, 2, 3, 4]).bytes().is_err());
        assert!(Reader::new(&[5, 0, 0, 0, 1, 2, 3, 4, 5]).bytes().is_ok());
        assert!(Reader::new(&[1, 0, 0, 0, 0xff]).text().is_err());
        // Lists: at the limit, above it, and longer than the request.
        let three = [3, 0, 0, 0, 1, 1, 1];
        assert_eq!(Reader::new(&three).list(3, Reader::u8).unwrap(), [1, 1, 1]);
        assert_eq!(
            status(Reader::new(&three).list(2, Reader::u8).unwrap_err()),
            STATUS_LIMIT
        );
        let endless = [0xff; 12];
        let failure = Reader::new(&endless)
            .list(usize::MAX, Reader::u8)
            .unwrap_err();
        assert_eq!(status(failure), STATUS_INVALID);
    }
}
