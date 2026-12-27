//! Where decoders write their output: a `String` or a UTF-8 `Vec<u8>`.
//!
//! Decoders are generic over [`Sink`] so the same code fills either kind of
//! buffer. Every method keeps the buffer valid UTF-8: callers only hand over
//! scalar values, ASCII runs and `&str` slices.

/// UTF-8 encoding of U+FFFD REPLACEMENT CHARACTER.
pub(crate) const REPLACEMENT_UTF8: [u8; 3] = [0xEF, 0xBF, 0xBD];

/// ASCII runs up to this long are appended byte by byte.
const SHORT_RUN_BYTES: usize = 8;

/// Output of a decoder.
pub(crate) trait Sink {
    /// Reserves room for at least `additional_bytes` more bytes.
    fn reserve(&mut self, additional_bytes: usize);
    /// Appends a run of ASCII bytes.
    fn push_ascii(&mut self, run: &[u8]);
    /// Appends one scalar value.
    fn push_char(&mut self, c: char);
    /// Appends a scalar value from the Basic Multilingual Plane, given as a
    /// `u16` that is not a surrogate (tables guarantee this).
    fn push_bmp(&mut self, code_unit: u16);
    /// Appends U+FFFD.
    fn push_replacement(&mut self) {
        self.push_char(char::REPLACEMENT_CHARACTER);
    }
}

/// Converts a non-surrogate BMP code unit to a `char`.
#[inline]
pub(crate) fn bmp_char(code_unit: u16) -> char {
    debug_assert!(!(0xD800..=0xDFFF).contains(&code_unit));
    char::from_u32(u32::from(code_unit)).unwrap_or(char::REPLACEMENT_CHARACTER)
}

impl Sink for String {
    #[inline]
    fn reserve(&mut self, additional_bytes: usize) {
        String::reserve(self, additional_bytes);
    }

    #[inline]
    fn push_ascii(&mut self, run: &[u8]) {
        debug_assert!(run.is_ascii());
        // Short runs (a space or a number between words) cost less pushed
        // one by one than through the validator call.
        if run.len() <= SHORT_RUN_BYTES {
            for &byte in run {
                String::push(self, char::from(byte & 0x7F));
            }
            return;
        }
        match core::str::from_utf8(run) {
            Ok(text) => String::push_str(self, text),
            // Unreachable for ASCII input; keep the output valid regardless.
            Err(_) => self.extend(run.iter().map(|&b| char::from(b & 0x7F))),
        }
    }

    #[inline]
    fn push_char(&mut self, c: char) {
        String::push(self, c);
    }

    #[inline]
    fn push_bmp(&mut self, code_unit: u16) {
        String::push(self, bmp_char(code_unit));
    }
}

impl Sink for Vec<u8> {
    #[inline]
    fn reserve(&mut self, additional_bytes: usize) {
        Vec::reserve(self, additional_bytes);
    }

    #[inline]
    fn push_ascii(&mut self, run: &[u8]) {
        debug_assert!(run.is_ascii());
        self.extend_from_slice(run);
    }

    #[inline]
    fn push_char(&mut self, c: char) {
        let mut buffer = [0u8; 4];
        self.extend_from_slice(c.encode_utf8(&mut buffer).as_bytes());
    }

    #[inline]
    fn push_bmp(&mut self, code_unit: u16) {
        debug_assert!(!(0xD800..=0xDFFF).contains(&code_unit));
        let cp = u32::from(code_unit);
        if cp < 0x80 {
            self.push(cp as u8);
        } else if cp < 0x800 {
            self.extend_from_slice(&[0xC0 | (cp >> 6) as u8, 0x80 | (cp & 0x3F) as u8]);
        } else {
            self.extend_from_slice(&[
                0xE0 | (cp >> 12) as u8,
                0x80 | ((cp >> 6) & 0x3F) as u8,
                0x80 | (cp & 0x3F) as u8,
            ]);
        }
    }

    #[inline]
    fn push_replacement(&mut self) {
        self.extend_from_slice(&REPLACEMENT_UTF8);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill<S: Sink>(sink: &mut S) {
        sink.push_ascii(b"ab");
        sink.push_char('\u{e9}');
        sink.push_char('\u{1F600}');
        sink.push_bmp(0x20AC);
        sink.push_bmp(0x7F);
        sink.push_bmp(0x7FF);
        sink.push_replacement();
    }

    #[test]
    fn string_and_vec_sinks_agree() {
        let mut text = String::new();
        let mut bytes = Vec::new();
        fill(&mut text);
        fill(&mut bytes);
        assert_eq!(text.as_bytes(), bytes.as_slice());
        assert_eq!(text, "ab\u{e9}\u{1F600}\u{20AC}\u{7F}\u{7FF}\u{FFFD}");
    }
}
