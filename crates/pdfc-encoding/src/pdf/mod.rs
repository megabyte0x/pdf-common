//! PDF text encodings: the built-in simple-font encodings of ISO 32000-2
//! Annex D, glyph names to Unicode through the Adobe Glyph List, and PDF
//! text strings.

mod builtin;
mod glyph;
mod short;
mod text_string;

pub use builtin::BuiltinEncoding;
pub use glyph::{
    GLYPH_NAME_BYTES_MAX, GlyphList, agl_char, glyph_name_to_char, glyph_name_to_unicode,
};
pub use text_string::{
    TextString, TextStringEncoding, TextStringForm, decode_pdf_doc, decode_text_string,
    encode_pdf_doc, encode_text_string, encode_text_string_as, pdf_doc_byte, pdf_doc_char,
};
