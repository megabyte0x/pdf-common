//! PDF text strings (ISO 32000-2 §7.9.2.2) as string objects.
//!
//! The codec itself is [`pdfc_encoding::pdf`], the one text string codec of
//! the workspace: `PDFDocEncoding`, UTF-16 with a byte order mark and, for
//! PDF 2.0, UTF-8 with a byte order mark. This module chooses the form to
//! write and wraps the bytes in an [`Object`].

use pdfc_core::{Document, Object, StringFormat};
pub use pdfc_encoding::pdf::TextStringForm;
use pdfc_encoding::pdf::{decode_text_string, encode_text_string_as};

/// Decodes a text string: UTF-16 or UTF-8 after a byte order mark,
/// otherwise `PDFDocEncoding`. Invalid sequences become U+FFFD, and
/// language escapes inside UTF-16 and UTF-8 strings are removed.
#[must_use]
pub fn decode_text(bytes: &[u8]) -> String {
    decode_text_string(bytes).text
}

/// Encodes `text` as a text string that every PDF version reads: the
/// bytes themselves when every character is printable ASCII (or common
/// white space), otherwise UTF-16BE with a byte order mark.
#[must_use]
pub fn encode_text(text: &str) -> Vec<u8> {
    encode_text_string_as(text, TextStringForm::AsciiOrUtf16)
}

/// Encodes `text` for `document`: as [`encode_text`], except that a
/// document that declares PDF 2.0 gets UTF-8 with a byte order mark in
/// place of UTF-16BE.
#[must_use]
pub fn encode_text_for(document: &Document<'_>, text: &str) -> Vec<u8> {
    encode_text_string_as(text, form_for(document))
}

/// The form [`encode_text_for`] writes into `document`.
#[must_use]
pub fn form_for(document: &Document<'_>) -> TextStringForm {
    if document.is_pdf20() {
        TextStringForm::AsciiOrUtf8
    } else {
        TextStringForm::AsciiOrUtf16
    }
}

/// A string object holding `text` (see [`encode_text`]).
#[must_use]
pub fn text_object(text: &str) -> Object<'static> {
    string_object(encode_text(text))
}

/// A string object holding `text` in the form that suits `document` (see
/// [`encode_text_for`]).
#[must_use]
pub fn text_object_for(document: &Document<'_>, text: &str) -> Object<'static> {
    string_object(encode_text_for(document, text))
}

/// A string object holding `text` in `form` (see [`form_for`]), for code
/// that writes many strings into one document.
#[must_use]
pub fn text_object_as(text: &str, form: TextStringForm) -> Object<'static> {
    string_object(encode_text_string_as(text, form))
}

/// UTF-16 is written in hexadecimal, because half of its bytes would need
/// escapes in a literal string; ASCII and UTF-8 are written literally.
fn string_object(bytes: Vec<u8>) -> Object<'static> {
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
        assert_eq!(decode_text(&[0xFF, 0xFE, b'h', 0, b'i', 0]), "hi");
        assert!(matches!(
            text_object("é"),
            Object::String(_, StringFormat::Hexadecimal)
        ));
    }

    #[test]
    fn pdf20_documents_get_utf8() {
        let old = Document::with_version("1.7");
        let new = Document::with_version("2.0");
        assert_eq!(encode_text_for(&old, "é"), [0xFE, 0xFF, 0x00, 0xE9]);
        assert_eq!(encode_text_for(&new, "é"), [0xEF, 0xBB, 0xBF, 0xC3, 0xA9]);
        assert_eq!(encode_text_for(&new, "plain"), b"plain");
        assert!(matches!(
            text_object_for(&new, "é"),
            Object::String(_, StringFormat::Literal)
        ));
        assert_eq!(decode_text(&encode_text_for(&new, "日本語")), "日本語");
    }
}
