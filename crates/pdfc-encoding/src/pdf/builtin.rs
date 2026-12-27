//! The PDF built-in simple-font encodings of ISO 32000-2 Annex D.

use crate::tables::pdf as t;

/// A built-in encoding of ISO 32000-2 Annex D: the four named Latin text
/// encodings, `PDFDocEncoding`, and the built-in encodings of the Symbol and
/// `ZapfDingbats` standard fonts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BuiltinEncoding {
    /// `StandardEncoding`: Adobe standard Latin-text encoding (Table D.2).
    Standard,
    /// `WinAnsiEncoding`: Windows code page 1252 (Table D.2). As its notes
    /// require, 0xA0 is `space`, 0xAD is `hyphen` and the unused codes from
    /// 0x7F up are `bullet`.
    WinAnsi,
    /// `MacRomanEncoding` as Table D.2 defines it: the Latin subset of Mac
    /// OS Roman.
    MacRoman,
    /// Mac OS Roman in full: [`BuiltinEncoding::MacRoman`] plus the 15 codes
    /// Table D.2 leaves out (`notequal`, `infinity`, `lessequal`,
    /// `greaterequal`, `partialdiff`, `summation`, `product`, `pi`,
    /// `integral`, `Omega`, `radical`, `approxequal`, `Delta`, `lozenge`,
    /// `apple`), as found in TrueType (1,0) `cmap` subtables.
    MacOsRoman,
    /// `MacExpertEncoding`: expert glyphs such as small capitals and old
    /// style figures (Table D.4).
    MacExpert,
    /// `PDFDocEncoding` (Table D.2), the single-byte encoding of PDF text
    /// strings. See [`crate::pdf::decode_pdf_doc`] for text, which also
    /// handles the control codes.
    PdfDoc,
    /// The built-in encoding of the Symbol font (Table D.5).
    Symbol,
    /// The built-in encoding of the `ZapfDingbats` font (Table D.6).
    ZapfDingbats,
}

impl BuiltinEncoding {
    /// The encoding a PDF `/Encoding` name selects (`StandardEncoding`,
    /// `WinAnsiEncoding`, `MacRomanEncoding`, `MacExpertEncoding`), or
    /// `PDFDocEncoding`.
    #[must_use]
    pub fn for_pdf_name(name: &[u8]) -> Option<Self> {
        match name {
            b"StandardEncoding" => Some(Self::Standard),
            b"WinAnsiEncoding" => Some(Self::WinAnsi),
            b"MacRomanEncoding" => Some(Self::MacRoman),
            b"MacExpertEncoding" => Some(Self::MacExpert),
            b"PDFDocEncoding" => Some(Self::PdfDoc),
            _ => None,
        }
    }

    fn tables(self) -> (&'static [u32; 256], &'static [u16; 256]) {
        match self {
            Self::Standard => (&t::STANDARD_NAMES, &t::STANDARD_UNICODE),
            Self::WinAnsi => (&t::WIN_ANSI_NAMES, &t::WIN_ANSI_UNICODE),
            Self::MacRoman | Self::MacOsRoman => (&t::MAC_ROMAN_NAMES, &t::MAC_ROMAN_UNICODE),
            Self::MacExpert => (&t::MAC_EXPERT_NAMES, &t::MAC_EXPERT_UNICODE),
            Self::PdfDoc => (&t::PDF_DOC_NAMES, &t::PDF_DOC_UNICODE),
            Self::Symbol => (&t::SYMBOL_NAMES, &t::SYMBOL_UNICODE),
            Self::ZapfDingbats => (&t::ZAPF_DINGBATS_NAMES, &t::ZAPF_DINGBATS_UNICODE),
        }
    }

    fn defines(self, code: u8) -> bool {
        if self == Self::MacRoman {
            let bit = (t::MAC_ROMAN_NON_ISO[usize::from(code / 64)] >> (code % 64)) & 1;
            return bit == 0;
        }
        true
    }

    /// The glyph name of `code`, or `None` when the code is undefined.
    #[must_use]
    pub fn glyph_name(self, code: u8) -> Option<&'static str> {
        let packed = self.tables().0[usize::from(code)];
        if packed == 0 || !self.defines(code) {
            return None;
        }
        let start = (packed >> 8) as usize;
        let len = (packed & 0xFF) as usize;
        t::GLYPH_POOL.get(start..start + len)
    }

    /// The Unicode character of `code` (its glyph name through the Adobe
    /// Glyph List, or the `ZapfDingbats` list for `ZapfDingbats`), or `None`
    /// when the code is undefined.
    #[must_use]
    pub fn to_char(self, code: u8) -> Option<char> {
        let value = self.tables().1[usize::from(code)];
        if value == 0 || !self.defines(code) {
            return None;
        }
        char::from_u32(u32::from(value))
    }

    /// The code whose glyph is `name`; the lowest one when several are
    /// (`WinAnsiEncoding`'s `bullet`, `space` and `hyphen`).
    #[must_use]
    pub fn code_for_glyph(self, name: &str) -> Option<u8> {
        (0..=255u8).find(|&code| self.glyph_name(code) == Some(name))
    }

    /// The code that maps to `c`; the lowest one when several do.
    #[must_use]
    pub fn code_for_char(self, c: char) -> Option<u8> {
        (0..=255u8).find(|&code| self.to_char(code) == Some(c))
    }

    /// Decodes `bytes` code by code; undefined codes become U+FFFD. Returns
    /// the text and whether any code was undefined.
    #[must_use]
    pub fn decode(self, bytes: &[u8]) -> (String, bool) {
        let mut text = String::with_capacity(bytes.len());
        let mut errors = false;
        for &code in bytes {
            if let Some(c) = self.to_char(code) {
                text.push(c);
            } else {
                text.push(char::REPLACEMENT_CHARACTER);
                errors = true;
            }
        }
        (text, errors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spot_checks_from_annex_d() {
        use BuiltinEncoding as E;
        assert_eq!(E::Standard.glyph_name(0x27), Some("quoteright"));
        assert_eq!(E::Standard.to_char(0x60), Some('\u{2018}'));
        assert_eq!(E::Standard.glyph_name(0xE1), Some("AE"));
        assert_eq!(E::WinAnsi.to_char(0x80), Some('\u{20AC}'));
        assert_eq!(E::WinAnsi.glyph_name(0x81), Some("bullet"));
        assert_eq!(E::WinAnsi.code_for_glyph("bullet"), Some(0x7F));
        assert_eq!(E::MacRoman.glyph_name(0xAD), None);
        assert_eq!(E::MacOsRoman.glyph_name(0xAD), Some("notequal"));
        assert_eq!(E::MacRoman.to_char(0xDB), Some('\u{A4}'));
        assert_eq!(E::MacExpert.glyph_name(0x61), Some("Asmall"));
        assert_eq!(E::PdfDoc.to_char(0xA0), Some('\u{20AC}'));
        assert_eq!(E::PdfDoc.to_char(0xAD), None);
        assert_eq!(E::Symbol.to_char(0x61), Some('\u{3B1}'));
        assert_eq!(E::Symbol.glyph_name(0xF0), None);
        assert_eq!(E::ZapfDingbats.to_char(0x21), Some('\u{2701}'));
        assert_eq!(E::ZapfDingbats.glyph_name(0xFE), Some("a191"));
        assert_eq!(E::for_pdf_name(b"WinAnsiEncoding"), Some(E::WinAnsi));
        assert_eq!(E::Standard.decode(b"A\x00"), ("A\u{FFFD}".to_owned(), true));
    }
}
