//! PDF text strings (ISO 32000-2 §7.9.2.2): decoding from `PDFDocEncoding`,
//! UTF-16BE or UTF-8, and encoding.

use pdfc_core::{Object, StringFormat};

/// `PDFDocEncoding` characters for codes 0x18..=0x1F (ISO 32000-2 Annex D).
const LOW: [char; 8] = [
    '\u{02D8}', '\u{02C7}', '\u{02C6}', '\u{02D9}', '\u{02DD}', '\u{02DB}', '\u{02DA}', '\u{02DC}',
];
/// `PDFDocEncoding` characters for codes 0x80..=0xA0; `None` is undefined.
const HIGH: [Option<char>; 33] = [
    Some('\u{2022}'),
    Some('\u{2020}'),
    Some('\u{2021}'),
    Some('\u{2026}'),
    Some('\u{2014}'),
    Some('\u{2013}'),
    Some('\u{0192}'),
    Some('\u{2044}'),
    Some('\u{2039}'),
    Some('\u{203A}'),
    Some('\u{2212}'),
    Some('\u{2030}'),
    Some('\u{201E}'),
    Some('\u{201C}'),
    Some('\u{201D}'),
    Some('\u{2018}'),
    Some('\u{2019}'),
    Some('\u{201A}'),
    Some('\u{2122}'),
    Some('\u{FB01}'),
    Some('\u{FB02}'),
    Some('\u{0141}'),
    Some('\u{0152}'),
    Some('\u{0160}'),
    Some('\u{0178}'),
    Some('\u{017D}'),
    Some('\u{0131}'),
    Some('\u{0142}'),
    Some('\u{0153}'),
    Some('\u{0161}'),
    Some('\u{017E}'),
    None,
    Some('\u{20AC}'),
];

fn pdf_doc_char(byte: u8) -> char {
    match byte {
        0x18..=0x1F => LOW[usize::from(byte - 0x18)],
        0x80..=0xA0 => HIGH[usize::from(byte - 0x80)].unwrap_or('\u{FFFD}'),
        0xAD => '\u{FFFD}',
        _ => char::from(byte),
    }
}

/// Decodes a text string: UTF-16BE with a byte-order mark, UTF-8 with a
/// byte-order mark, otherwise `PDFDocEncoding`. Invalid sequences become
/// U+FFFD.
#[must_use]
pub fn decode_text(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units = rest
            .chunks(2)
            .map(|pair| u16::from_be_bytes([pair[0], pair.get(1).copied().unwrap_or(0)]));
        return char::decode_utf16(units)
            .map(|c| c.unwrap_or('\u{FFFD}'))
            .collect();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    bytes.iter().map(|&b| pdf_doc_char(b)).collect()
}

/// Encodes `text` as a text string: `PDFDocEncoding` bytes when every
/// character is printable ASCII (or common white space), otherwise UTF-16BE
/// with a byte-order mark.
#[must_use]
pub fn encode_text(text: &str) -> Vec<u8> {
    if text
        .chars()
        .all(|c| matches!(c, ' '..='~' | '\n' | '\r' | '\t'))
    {
        return text.as_bytes().to_vec();
    }
    let mut out = Vec::with_capacity(2 + text.len() * 2);
    out.extend_from_slice(&[0xFE, 0xFF]);
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_be_bytes());
    }
    out
}

/// A string object holding `text` (see [`encode_text`]).
#[must_use]
pub fn text_object(text: &str) -> Object<'static> {
    let bytes = encode_text(text);
    let format = if bytes.starts_with(&[0xFE, 0xFF]) {
        StringFormat::Hexadecimal
    } else {
        StringFormat::Literal
    };
    Object::String(bytes, format)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        for text in ["Plain", "Ünïcödé €", "日本語", "", "tab\tand\nnewline"] {
            assert_eq!(decode_text(&encode_text(text)), text);
        }
        assert_eq!(
            decode_text(b"\x80\x18\xA0\xE9"),
            "\u{2022}\u{02D8}\u{20AC}é"
        );
        assert_eq!(decode_text(&[0xFE, 0xFF, 0xD8]), "\u{FFFD}");
        assert_eq!(decode_text(&[0xEF, 0xBB, 0xBF, b'h', b'i']), "hi");
        assert!(matches!(
            text_object("é"),
            Object::String(_, StringFormat::Hexadecimal)
        ));
    }
}
