//! Streaming encoders from `&str` to the bytes of an encoding.

use core::fmt;

use crate::ascii::ascii_prefix_len;
use crate::cjk::{self, Iso2022JpEncoder};
use crate::encoding::{Encoding, Kind};

/// A character the target encoding cannot represent, met by
/// [`Encoder::encode_from_str_without_replacement`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EncodeError {
    /// The character that has no mapping (for ISO-2022-JP's escape and
    /// shift controls U+000E, U+000F and U+001B this is U+FFFD, as the
    /// Standard requires).
    pub unmappable: char,
    /// Bytes of the source consumed, including the unmappable character.
    pub consumed_bytes: usize,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "U+{:04X} cannot be encoded", u32::from(self.unmappable))
    }
}

impl std::error::Error for EncodeError {}

/// Encodes characters of `src` from `*pos` that are ASCII or that `map`
/// writes to `dst`; stops at the first character `map` rejects, returning
/// it with `*pos` just past it.
#[inline]
pub(crate) fn encode_ascii_compatible(
    src: &str,
    pos: &mut usize,
    dst: &mut Vec<u8>,
    mut map: impl FnMut(u32, &mut Vec<u8>) -> bool,
) -> Result<(), char> {
    let bytes = src.as_bytes();
    while *pos < bytes.len() {
        let ascii = ascii_prefix_len(&bytes[*pos..]);
        dst.extend_from_slice(&bytes[*pos..*pos + ascii]);
        *pos += ascii;
        for c in src[*pos..].chars() {
            if c.is_ascii() {
                break;
            }
            *pos += c.len_utf8();
            if !map(u32::from(c), dst) {
                return Err(c);
            }
        }
    }
    Ok(())
}

/// Appends the decimal numeric character reference `&#N;` for `c`.
pub(crate) fn push_ncr(c: char, dst: &mut Vec<u8>) {
    let mut digits = [0u8; 7];
    let mut value = u32::from(c);
    let mut start = digits.len();
    // A scalar value has at most seven decimal digits.
    for _ in 0..digits.len() {
        start -= 1;
        digits[start] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    debug_assert_eq!(value, 0);
    dst.extend_from_slice(b"&#");
    dst.extend_from_slice(&digits[start..]);
    dst.push(b';');
}

/// A streaming encoder. Obtain one from [`Encoding::new_encoder`].
///
/// The encoder writes the bytes of [`Encoder::encoding`], which is the
/// output encoding: UTF-8 for UTF-16BE, UTF-16LE and replacement, as the
/// Standard's *get an output encoding* specifies.
#[derive(Clone, Debug)]
pub struct Encoder {
    encoding: &'static Encoding,
    iso_2022_jp: Iso2022JpEncoder,
}

impl Encoder {
    pub(crate) fn new(encoding: &'static Encoding) -> Self {
        let encoding = encoding.output_encoding();
        Self {
            encoding,
            iso_2022_jp: Iso2022JpEncoder::default(),
        }
    }

    /// The encoding written.
    #[must_use]
    pub fn encoding(&self) -> &'static Encoding {
        self.encoding
    }

    /// Upper bound on the bytes one call writes for `src_bytes` bytes of
    /// UTF-8 input when no unmappable character is met, or `None` on
    /// overflow.
    #[must_use]
    pub fn max_buffer_length_without_replacement(&self, src_bytes: usize) -> Option<usize> {
        // ISO-2022-JP can switch state (3 bytes) before every 2-byte
        // character and once more at the end; other encodings write at most
        // as many bytes as UTF-8 does, apart from gb18030's four-byte form.
        let per_char = match self.encoding.kind {
            Kind::Iso2022Jp => 5,
            Kind::Gb18030 => 4,
            _ => 1,
        };
        src_bytes.checked_mul(per_char)?.checked_add(3)
    }

    /// Encodes `src`, writing unmappable characters as decimal numeric
    /// character references (`&#N;`, the Standard's "html" error mode).
    /// Pass `last` with the final chunk. Returns whether any character was
    /// unmappable.
    pub fn encode_from_str(&mut self, src: &str, dst: &mut Vec<u8>, last: bool) -> bool {
        let mut pos = 0;
        let mut unmappable = false;
        // Each failed pass consumes one character, so this is bounded by
        // the number of characters in `src`.
        for _ in 0..=src.len() {
            match self.encode_run(src, &mut pos, dst) {
                Ok(()) => break,
                Err(c) => {
                    push_ncr(c, dst);
                    unmappable = true;
                }
            }
        }
        debug_assert_eq!(pos, src.len());
        if last {
            self.finish(dst);
        }
        unmappable
    }

    /// Encodes `src`, stopping at the first unmappable character. On
    /// success all of `src` was consumed; pass `last` with the final chunk.
    ///
    /// # Errors
    ///
    /// [`EncodeError`] names the character and how much of `src` was
    /// consumed (the bytes before it were written). Call again with the rest
    /// of `src` to continue; `last` is ignored when an error is returned.
    pub fn encode_from_str_without_replacement(
        &mut self,
        src: &str,
        dst: &mut Vec<u8>,
        last: bool,
    ) -> Result<(), EncodeError> {
        let mut pos = 0;
        self.encode_run(src, &mut pos, dst)
            .map_err(|unmappable| EncodeError {
                unmappable,
                consumed_bytes: pos,
            })?;
        if last {
            self.finish(dst);
        }
        Ok(())
    }

    fn finish(&mut self, dst: &mut Vec<u8>) {
        if matches!(self.encoding.kind, Kind::Iso2022Jp) {
            self.iso_2022_jp.finish(dst);
        }
    }

    /// Encodes from `*pos` until the end of `src` or an unmappable
    /// character, which is returned with `*pos` just past it.
    fn encode_run(&mut self, src: &str, pos: &mut usize, dst: &mut Vec<u8>) -> Result<(), char> {
        assert!(*pos <= src.len());
        dst.reserve(src.len() - *pos);
        match self.encoding.kind {
            Kind::Utf8 | Kind::Utf16Be | Kind::Utf16Le | Kind::Replacement => {
                dst.extend_from_slice(&src.as_bytes()[*pos..]);
                *pos = src.len();
                Ok(())
            }
            Kind::SingleByte(index) => encode_ascii_compatible(src, pos, dst, |cp, out| {
                index.byte(cp).map(|byte| out.push(byte)).is_some()
            }),
            Kind::XUserDefined => encode_ascii_compatible(src, pos, dst, |cp, out| {
                let mapped = (0xF780..=0xF7FF).contains(&cp);
                if mapped {
                    out.push((cp - 0xF700) as u8);
                }
                mapped
            }),
            Kind::Gbk => {
                encode_ascii_compatible(src, pos, dst, |cp, out| cjk::gb18030_encode(cp, true, out))
            }
            Kind::Gb18030 => encode_ascii_compatible(src, pos, dst, |cp, out| {
                cjk::gb18030_encode(cp, false, out)
            }),
            Kind::Big5 => encode_ascii_compatible(src, pos, dst, cjk::big5_encode),
            Kind::EucJp => encode_ascii_compatible(src, pos, dst, cjk::euc_jp_encode),
            Kind::ShiftJis => encode_ascii_compatible(src, pos, dst, cjk::shift_jis_encode),
            Kind::EucKr => encode_ascii_compatible(src, pos, dst, cjk::euc_kr_encode),
            Kind::Iso2022Jp => self.iso_2022_jp.encode(src, pos, dst),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_character_references() {
        let mut out = Vec::new();
        push_ncr('\u{0}', &mut out);
        push_ncr('\u{20AC}', &mut out);
        push_ncr('\u{10FFFF}', &mut out);
        assert_eq!(out, b"&#0;&#8364;&#1114111;");
    }
}
