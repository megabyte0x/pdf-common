//! The Standard's legacy single-byte encodings (one shared decoder and
//! encoder driven by a 128-entry index) and x-user-defined.

use crate::ascii::ascii_prefix_len;
use crate::sink::Sink;

/// The index of one single-byte encoding.
#[derive(Debug)]
pub(crate) struct SingleByteIndex {
    /// Code point of bytes 0x80..=0xFF; 0 when the byte is unmapped.
    pub(crate) decode: &'static [u16; 128],
    /// `code_point << 8 | byte`, sorted by code point.
    pub(crate) encode: &'static [u32],
}

impl SingleByteIndex {
    /// Code point of a byte at or above 0x80, if mapped.
    #[inline(always)]
    pub(crate) fn code_point(&self, byte: u8) -> Option<u16> {
        debug_assert!(byte >= 0x80);
        let code_point = self.decode[usize::from(byte & 0x7F)];
        (code_point != 0).then_some(code_point)
    }

    /// Byte for a non-ASCII code point, if the encoding has one.
    #[inline]
    pub(crate) fn byte(&self, code_point: u32) -> Option<u8> {
        debug_assert!(code_point >= 0x80);
        // Most indexes map part of U+0080..=U+00FF to the same byte value.
        if code_point < 0x100 && u32::from(self.decode[(code_point & 0x7F) as usize]) == code_point
        {
            return Some(code_point as u8);
        }
        if code_point > 0xFFFF {
            return None;
        }
        let found = self
            .encode
            .binary_search_by_key(&code_point, |&packed| packed >> 8)
            .ok()?;
        Some(self.encode[found] as u8)
    }
}

/// Decodes `src` with a single-byte index. Stateless; returns whether an
/// unmapped byte was replaced.
pub(crate) fn decode<S: Sink>(index: &SingleByteIndex, src: &[u8], out: &mut S) -> bool {
    out.reserve(src.len() + src.len() / 2);
    let mut errors = false;
    let mut pos = 0;
    while pos < src.len() {
        let ascii = ascii_prefix_len(&src[pos..]);
        if ascii > 0 {
            out.push_ascii(&src[pos..pos + ascii]);
            pos += ascii;
        }
        while pos < src.len() && src[pos] >= 0x80 {
            if let Some(code_point) = index.code_point(src[pos]) {
                out.push_bmp(code_point);
            } else {
                out.push_replacement();
                errors = true;
            }
            pos += 1;
        }
    }
    errors
}

/// Decodes x-user-defined: bytes 0x80..=0xFF map to U+F780..=U+F7FF.
pub(crate) fn decode_x_user_defined<S: Sink>(src: &[u8], out: &mut S) {
    out.reserve(src.len() * 3);
    let mut pos = 0;
    while pos < src.len() {
        let ascii = ascii_prefix_len(&src[pos..]);
        out.push_ascii(&src[pos..pos + ascii]);
        pos += ascii;
        while pos < src.len() && src[pos] >= 0x80 {
            out.push_bmp(0xF700 + u16::from(src[pos]));
            pos += 1;
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::tables::single_byte as t;

    const WINDOWS_1252: SingleByteIndex = SingleByteIndex {
        decode: &t::WINDOWS_1252_DECODE,
        encode: &t::WINDOWS_1252_ENCODE,
    };

    #[test]
    fn every_mapped_byte_round_trips() {
        for byte in 0x80..=0xFFu8 {
            let code_point = WINDOWS_1252.code_point(byte).unwrap();
            assert_eq!(WINDOWS_1252.byte(u32::from(code_point)), Some(byte));
        }
        assert_eq!(WINDOWS_1252.byte(0x20AC), Some(0x80));
        assert_eq!(WINDOWS_1252.byte(0x3042), None);
        assert_eq!(WINDOWS_1252.byte(0x1F600), None);
    }

    #[test]
    fn decodes_mixed_input() {
        let mut out = String::new();
        assert!(!decode(&WINDOWS_1252, b"caf\xE9 \x80 \x81", &mut out));
        assert_eq!(out, "caf\u{e9} \u{20ac} \u{81}");
        let mut x = String::new();
        decode_x_user_defined(b"a\x80\xFF", &mut x);
        assert_eq!(x, "a\u{F780}\u{F7FF}");
    }
}
