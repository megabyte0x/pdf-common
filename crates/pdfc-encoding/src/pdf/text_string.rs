//! PDF text strings (ISO 32000-2 section 7.9.2.2): UTF-16BE with a byte
//! order mark, UTF-8 with a byte order mark (PDF 2.0), otherwise
//! `PDFDocEncoding`.

use crate::pdf::BuiltinEncoding;
use crate::utf8::Utf8Decoder;
use crate::utf16::{Utf16Decoder, encode_utf16be};

/// Escape that opens and closes a language marker inside a UTF-16 text
/// string (section 7.9.2.2.1).
const LANGUAGE_ESCAPE: char = '\u{1B}';

/// How a text string was encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextStringEncoding {
    /// `PDFDocEncoding` (no byte order mark).
    PdfDoc,
    /// UTF-16BE after the bytes FE FF.
    Utf16Be,
    /// UTF-16LE after the bytes FF FE. Not allowed by ISO 32000 but written
    /// by some producers; accepted when decoding, never written.
    Utf16Le,
    /// UTF-8 after the bytes EF BB BF (PDF 2.0).
    Utf8,
}

/// Which encodings [`encode_text_string_as`] may choose from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TextStringForm {
    /// `PDFDocEncoding` when every character has a byte there, otherwise
    /// UTF-16BE. Readable by every PDF version.
    #[default]
    PdfDocOrUtf16,
    /// Printable ASCII (and tab, line feed, carriage return) as it is,
    /// otherwise UTF-16BE. Readable by every PDF version, and by tools that
    /// take a string without a byte order mark for ASCII or Latin-1.
    AsciiOrUtf16,
    /// Printable ASCII as it is, otherwise UTF-8 after its byte order mark.
    /// Only for files that declare PDF 2.0: older readers show the mark and
    /// the bytes as `PDFDocEncoding`.
    AsciiOrUtf8,
}

/// A decoded text string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextString {
    /// The text, with UTF-16 language markers removed.
    pub text: String,
    /// The encoding found.
    pub encoding: TextStringEncoding,
    /// Whether malformed or undefined bytes were replaced with U+FFFD.
    pub had_errors: bool,
}

/// Decodes a PDF text string: the byte order mark selects UTF-16BE,
/// UTF-16LE or UTF-8, and anything else is `PDFDocEncoding` (see
/// [`decode_pdf_doc`]). Language markers (`ESC ll [cc] ESC`) in UTF-16 and
/// UTF-8 strings are removed.
#[must_use]
pub fn decode_text_string(bytes: &[u8]) -> TextString {
    let (encoding, body) = match bytes {
        [0xFE, 0xFF, rest @ ..] => (TextStringEncoding::Utf16Be, rest),
        [0xFF, 0xFE, rest @ ..] => (TextStringEncoding::Utf16Le, rest),
        [0xEF, 0xBB, 0xBF, rest @ ..] => (TextStringEncoding::Utf8, rest),
        _ => {
            let (text, had_errors) = decode_pdf_doc(bytes);
            return TextString {
                text,
                encoding: TextStringEncoding::PdfDoc,
                had_errors,
            };
        }
    };
    let (mut text, had_errors) = match encoding {
        TextStringEncoding::Utf8 => decode_utf8(body),
        _ => decode_utf16(body, encoding == TextStringEncoding::Utf16Be),
    };
    if text.contains(LANGUAGE_ESCAPE) {
        text = remove_language_markers(&text);
    }
    TextString {
        text,
        encoding,
        had_errors,
    }
}

/// UTF-8 to a string. Well-formed input, the usual case, is checked once
/// and copied; anything else goes through the streaming decoder, which
/// replaces each malformed sequence with U+FFFD.
fn decode_utf8(body: &[u8]) -> (String, bool) {
    if let Ok(text) = std::str::from_utf8(body) {
        return (text.to_owned(), false);
    }
    let mut text = String::with_capacity(body.len());
    let had_errors = Utf8Decoder::default().decode(body, &mut text, true);
    (text, had_errors)
}

/// UTF-16 to a string. Text strings are short (titles, labels, field
/// names), so units in the Basic Multilingual Plane are converted in one
/// plain pass; the first surrogate or odd byte hands the whole string to
/// the streaming decoder, which pairs surrogates and replaces lone ones.
fn decode_utf16(body: &[u8], big_endian: bool) -> (String, bool) {
    let mut text = String::with_capacity(body.len() / 2 + body.len() / 8);
    let (pairs, odd) = body.as_chunks::<2>();
    let mut plain = odd.is_empty();
    if plain {
        for &pair in pairs {
            let unit = if big_endian {
                u16::from_be_bytes(pair)
            } else {
                u16::from_le_bytes(pair)
            };
            // Every unit outside the surrogate range is a scalar value.
            let Some(c) = char::from_u32(u32::from(unit)) else {
                plain = false;
                break;
            };
            text.push(c);
        }
    }
    if plain {
        return (text, false);
    }
    text.clear();
    let had_errors = Utf16Decoder::new(big_endian).decode(body, &mut text, true);
    (text, had_errors)
}

/// Removes `ESC ll ESC` and `ESC llcc ESC` markers (ASCII letters); other
/// escapes are kept as they are.
fn remove_language_markers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    // Each pass consumes at least one character of `rest`.
    for _ in 0..=text.len() {
        let Some(start) = rest.find(LANGUAGE_ESCAPE) else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let marker_len = after.find(LANGUAGE_ESCAPE).filter(|&len| {
            (len == 2 || len == 4) && after[..len].bytes().all(|b| b.is_ascii_alphabetic())
        });
        if let Some(len) = marker_len {
            rest = &after[len + 1..];
        } else {
            out.push(LANGUAGE_ESCAPE);
            rest = after;
        }
    }
    out
}

/// The character of a `PDFDocEncoding` byte for text: Table D.2's mapping,
/// with the control codes 0x00..=0x17 (of which Table D.2 defines only
/// tab, line feed and carriage return) passed through. `None` for the
/// undefined codes 0x7F, 0x9F and 0xAD.
#[must_use]
pub fn pdf_doc_char(byte: u8) -> Option<char> {
    if byte < 0x18 {
        return Some(char::from(byte));
    }
    BuiltinEncoding::PdfDoc.to_char(byte)
}

/// Decodes `PDFDocEncoding` bytes; undefined bytes become U+FFFD. Returns the
/// text and whether any byte was undefined.
#[must_use]
pub fn decode_pdf_doc(bytes: &[u8]) -> (String, bool) {
    // Printable ASCII and the control codes below 0x18 map to themselves,
    // so the run of them at the start is copied as it is. Most strings are
    // nothing else; the others pay for one scan, not two.
    let plain = bytes
        .iter()
        .position(|&b| !(b < 0x18 || (0x20..0x7F).contains(&b)))
        .unwrap_or(bytes.len());
    // The other bytes take two or three bytes each in UTF-8.
    let capacity = bytes.len() + (bytes.len() - plain);
    let mut text = String::with_capacity(capacity);
    let rest = match std::str::from_utf8(&bytes[..plain]) {
        Ok(prefix) => {
            text.push_str(prefix);
            &bytes[plain..]
        }
        // Not reachable, since the prefix is ASCII; decoding everything
        // the slow way is right in any case.
        Err(_) => bytes,
    };
    let mut errors = false;
    for &byte in rest {
        if let Some(c) = pdf_doc_char(byte) {
            text.push(c);
        } else {
            text.push(char::REPLACEMENT_CHARACTER);
            errors = true;
        }
    }
    (text, errors)
}

/// The `PDFDocEncoding` byte for `c`, if Table D.2 defines one (of the
/// control characters, only tab, line feed and carriage return).
#[must_use]
pub fn pdf_doc_byte(c: char) -> Option<u8> {
    let code_point = u32::from(c);
    if code_point < 0x18 {
        return matches!(code_point, 0x09 | 0x0A | 0x0D).then_some(code_point as u8);
    }
    // Every Table D.2 mapping of 0x20..=0x7E and 0xA1..=0xFF except 0xAD is
    // the identity, and 0x18..=0x1F and 0x80..=0xA0 hold the rest.
    if (0x20..=0x7E).contains(&code_point)
        || ((0xA1..=0xFF).contains(&code_point) && code_point != 0xAD)
    {
        return Some(code_point as u8);
    }
    BuiltinEncoding::PdfDoc.code_for_char(c)
}

/// Encodes `text` in `PDFDocEncoding`, or `None` if a character has no
/// `PDFDocEncoding` byte.
#[must_use]
pub fn encode_pdf_doc(text: &str) -> Option<Vec<u8>> {
    // At most one byte per character, so the buffer never grows.
    let mut bytes = Vec::with_capacity(text.len());
    for c in text.chars() {
        bytes.push(pdf_doc_byte(c)?);
    }
    Some(bytes)
}

/// Encodes a PDF text string: `PDFDocEncoding` when every character has a
/// byte there, otherwise UTF-16BE with its byte order mark (readable by
/// every PDF version, unlike UTF-8). The same as [`encode_text_string_as`]
/// with [`TextStringForm::PdfDocOrUtf16`].
#[must_use]
pub fn encode_text_string(text: &str) -> Vec<u8> {
    encode_text_string_as(text, TextStringForm::PdfDocOrUtf16)
}

/// `true` when `text` is printable ASCII, tabs, line feeds and carriage
/// returns only: bytes that mean the same in `PDFDocEncoding`, UTF-8 and
/// Latin-1, so the string needs no byte order mark.
fn is_plain_ascii(text: &str) -> bool {
    text.bytes()
        .all(|b| matches!(b, 0x20..=0x7E | b'\t' | b'\n' | b'\r'))
}

/// Encodes a PDF text string in the given [`TextStringForm`].
///
/// # Examples
/// ```
/// use pdfc_encoding::pdf::{TextStringForm, decode_text_string, encode_text_string_as};
/// let bytes = encode_text_string_as("café", TextStringForm::AsciiOrUtf8);
/// assert_eq!(bytes, b"\xEF\xBB\xBFcaf\xC3\xA9");
/// assert_eq!(decode_text_string(&bytes).text, "café");
/// assert_eq!(encode_text_string_as("cafe", TextStringForm::AsciiOrUtf8), b"cafe");
/// ```
#[must_use]
pub fn encode_text_string_as(text: &str, form: TextStringForm) -> Vec<u8> {
    if is_plain_ascii(text) {
        return text.as_bytes().to_vec();
    }
    match form {
        TextStringForm::PdfDocOrUtf16 => {
            if let Some(bytes) = encode_pdf_doc(text) {
                return bytes;
            }
        }
        TextStringForm::AsciiOrUtf16 => {}
        TextStringForm::AsciiOrUtf8 => {
            let mut bytes = Vec::with_capacity(3 + text.len());
            bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
            bytes.extend_from_slice(text.as_bytes());
            return bytes;
        }
    }
    let mut bytes = Vec::with_capacity(2 + text.len() * 2);
    bytes.extend_from_slice(&[0xFE, 0xFF]);
    encode_utf16be(text, &mut bytes);
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_strings_round_trip() {
        for text in [
            "",
            "Hello",
            "Grüße – €5 • ﬁ",
            "日本語",
            "a\u{1F600}b",
            "tab\there",
        ] {
            let bytes = encode_text_string(text);
            let decoded = decode_text_string(&bytes);
            assert_eq!(decoded.text, text);
            assert!(!decoded.had_errors);
        }
        assert_eq!(encode_text_string("€"), vec![0xA0]);
        assert_eq!(encode_text_string("\u{1}")[..2], [0xFE, 0xFF]);
    }

    #[test]
    fn forms_choose_the_encoding() {
        use TextStringForm::{AsciiOrUtf8, AsciiOrUtf16, PdfDocOrUtf16};
        for form in [PdfDocOrUtf16, AsciiOrUtf16, AsciiOrUtf8] {
            assert_eq!(encode_text_string_as("Plain\ttext", form), b"Plain\ttext");
            assert_eq!(encode_text_string_as("", form), b"");
            for text in ["é", "日本語", "a\u{1F600}b", "\u{1}", "\u{7F}"] {
                let decoded = decode_text_string(&encode_text_string_as(text, form));
                assert_eq!(decoded.text, text);
                assert!(!decoded.had_errors);
            }
        }
        assert_eq!(encode_text_string_as("é", PdfDocOrUtf16), [0xE9]);
        assert_eq!(
            encode_text_string_as("é", AsciiOrUtf16),
            [0xFE, 0xFF, 0, 0xE9]
        );
        assert_eq!(
            encode_text_string_as("é", AsciiOrUtf8),
            [0xEF, 0xBB, 0xBF, 0xC3, 0xA9]
        );
    }

    /// The fast paths must give what the streaming decoders give, on
    /// well-formed and on damaged input.
    #[test]
    fn fast_paths_match_the_streaming_decoders() {
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for round in 0..4000 {
            let len = (next() % 24) as usize;
            let mut body: Vec<u8> = (0..len).map(|_| (next() >> 32) as u8).collect();
            if round % 2 == 0 {
                // Mostly ASCII, so that well-formed input is common.
                for byte in &mut body {
                    *byte &= 0x7F;
                }
            }
            let mut expected = String::new();
            let errors = Utf8Decoder::default().decode(&body, &mut expected, true);
            assert_eq!(decode_utf8(&body), (expected, errors), "utf-8 {body:?}");
            for big_endian in [true, false] {
                let mut expected = String::new();
                let errors = Utf16Decoder::new(big_endian).decode(&body, &mut expected, true);
                assert_eq!(
                    decode_utf16(&body, big_endian),
                    (expected, errors),
                    "utf-16 {body:?}"
                );
            }
            let slow: (String, bool) = {
                let mut text = String::new();
                let mut errors = false;
                for &byte in &body {
                    if let Some(c) = pdf_doc_char(byte) {
                        text.push(c);
                    } else {
                        text.push(char::REPLACEMENT_CHARACTER);
                        errors = true;
                    }
                }
                (text, errors)
            };
            assert_eq!(decode_pdf_doc(&body), slow, "PDFDoc {body:?}");
        }
    }

    #[test]
    fn byte_order_marks_and_language_markers() {
        let utf16 = [
            0xFE, 0xFF, 0x00, 0x1B, 0x00, b'e', 0x00, b'n', 0x00, 0x1B, 0x00, b'H',
        ];
        assert_eq!(decode_text_string(&utf16).text, "H");
        assert_eq!(decode_text_string(b"\xEF\xBB\xBFcaf\xC3\xA9").text, "café");
        assert_eq!(
            decode_text_string(b"\xFF\xFEa\x00").encoding,
            TextStringEncoding::Utf16Le
        );
        let doc = decode_text_string(b"\x95\xAD");
        assert_eq!(
            (doc.text.as_str(), doc.had_errors),
            ("\u{141}\u{FFFD}", true)
        );
        assert_eq!(remove_language_markers("\u{1B}x\u{1B}"), "\u{1B}x\u{1B}");
        assert_eq!(remove_language_markers("a\u{1B}"), "a\u{1B}");
    }
}
