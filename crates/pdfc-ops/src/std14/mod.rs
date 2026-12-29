//! The 14 standard Type 1 fonts (ISO 32000-2 §9.6.2.2): their metrics and
//! the text encoding used to show text with them.
//!
//! The Latin fonts are used with `/WinAnsiEncoding` (ISO 32000-2 Annex D);
//! Symbol and `ZapfDingbats` with their built-in encodings.

mod metrics;

use pdfc_core::{Dictionary, Document, Object, ObjectId};

/// One of the 14 standard fonts every PDF reader provides.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StandardFont {
    /// Helvetica.
    Helvetica,
    /// Helvetica-Bold.
    HelveticaBold,
    /// Helvetica-Oblique.
    HelveticaOblique,
    /// Helvetica-BoldOblique.
    HelveticaBoldOblique,
    /// Times-Roman.
    TimesRoman,
    /// Times-Bold.
    TimesBold,
    /// Times-Italic.
    TimesItalic,
    /// Times-BoldItalic.
    TimesBoldItalic,
    /// Courier.
    Courier,
    /// Courier-Bold.
    CourierBold,
    /// Courier-Oblique.
    CourierOblique,
    /// Courier-BoldOblique.
    CourierBoldOblique,
    /// Symbol (built-in encoding).
    Symbol,
    /// `ZapfDingbats` (built-in encoding).
    ZapfDingbats,
}

const ALL: [StandardFont; 14] = [
    StandardFont::Helvetica,
    StandardFont::HelveticaBold,
    StandardFont::HelveticaOblique,
    StandardFont::HelveticaBoldOblique,
    StandardFont::TimesRoman,
    StandardFont::TimesBold,
    StandardFont::TimesItalic,
    StandardFont::TimesBoldItalic,
    StandardFont::Courier,
    StandardFont::CourierBold,
    StandardFont::CourierOblique,
    StandardFont::CourierBoldOblique,
    StandardFont::Symbol,
    StandardFont::ZapfDingbats,
];

/// Font descriptor values from the header of each font's AFM file (the
/// Adobe Core 14 metrics that `metrics.rs` takes its widths from), in
/// table order: `FontBBox`, `ItalicAngle` in tenths of a degree,
/// `CapHeight`, `Ascender`, `Descender`, `StdVW`. Symbol and
/// `ZapfDingbats` have no cap height or ascender; theirs are the top and
/// bottom of the bounding box.
const DESCRIPTORS: [([i16; 4], i16, i16, i16, i16, i16); 14] = [
    ([-166, -225, 1000, 931], 0, 718, 718, -207, 88),
    ([-170, -228, 1003, 962], 0, 718, 718, -207, 140),
    ([-170, -225, 1116, 931], -120, 718, 718, -207, 88),
    ([-174, -228, 1114, 962], -120, 718, 718, -207, 140),
    ([-168, -218, 1000, 898], 0, 662, 683, -217, 84),
    ([-168, -218, 1000, 935], 0, 676, 683, -217, 139),
    ([-169, -217, 1010, 883], -155, 653, 683, -217, 76),
    ([-200, -218, 996, 921], -150, 669, 683, -217, 121),
    ([-23, -250, 715, 805], 0, 562, 629, -157, 51),
    ([-113, -250, 749, 801], 0, 562, 629, -157, 106),
    ([-27, -250, 849, 805], -120, 562, 629, -157, 51),
    ([-57, -250, 869, 801], -120, 562, 629, -157, 106),
    ([-180, -293, 1090, 1010], 0, 1010, 1010, -293, 85),
    ([-1, -143, 981, 820], 0, 820, 820, -143, 90),
];

/// Font descriptor flags (ISO 32000-2 Table 121).
const FLAG_FIXED_PITCH: i64 = 1;
const FLAG_SERIF: i64 = 1 << 1;
const FLAG_SYMBOLIC: i64 = 1 << 2;
const FLAG_NONSYMBOLIC: i64 = 1 << 5;
const FLAG_ITALIC: i64 = 1 << 6;

/// First character code with a width in the Latin fonts' `/Widths`.
const FIRST_CHAR: u8 = 32;

// All Latin faces can use printable ASCII unchanged. Verify the shortcut
// against both the round-trip encoding and the actual glyph metrics.
const _: () = {
    let mut code = 32;
    while code <= 126 {
        assert!(metrics::WIN_ANSI_UNICODE[code] as usize == code);
        let mut face = 0;
        while face < ALL.len() {
            assert!(ALL[face].is_symbolic() || metrics::WIDTHS[face][code] != 0);
            face += 1;
        }
        code += 1;
    }
};

impl StandardFont {
    const fn index(self) -> usize {
        self as usize
    }

    /// The `/BaseFont` name.
    #[must_use]
    pub const fn base_name(self) -> &'static str {
        metrics::NAMES[self.index()]
    }

    /// The font whose `/BaseFont` is `name`, also accepting the common
    /// aliases (`Arial` for Helvetica, `TimesNewRoman` for Times-Roman,
    /// `CourierNew` for Courier, with `,Bold` style suffixes).
    #[must_use]
    pub fn from_name(name: &[u8]) -> Option<Self> {
        if let Some(font) = ALL.iter().find(|f| f.base_name().as_bytes() == name) {
            return Some(*font);
        }
        let alias = match name {
            b"Arial" | b"ArialMT" => Self::Helvetica,
            b"Arial,Bold" | b"Arial-BoldMT" => Self::HelveticaBold,
            b"Arial,Italic" | b"Arial-ItalicMT" => Self::HelveticaOblique,
            b"Arial,BoldItalic" | b"Arial-BoldItalicMT" => Self::HelveticaBoldOblique,
            b"TimesNewRoman" | b"TimesNewRomanPSMT" | b"Times" => Self::TimesRoman,
            b"TimesNewRoman,Bold" | b"TimesNewRomanPS-BoldMT" => Self::TimesBold,
            b"TimesNewRoman,Italic" | b"TimesNewRomanPS-ItalicMT" => Self::TimesItalic,
            b"TimesNewRoman,BoldItalic" | b"TimesNewRomanPS-BoldItalicMT" => Self::TimesBoldItalic,
            b"CourierNew" | b"CourierNewPSMT" => Self::Courier,
            b"CourierNew,Bold" | b"CourierNewPS-BoldMT" => Self::CourierBold,
            _ => return None,
        };
        Some(alias)
    }

    /// `true` for Symbol and `ZapfDingbats`, which have built-in encodings.
    #[must_use]
    pub const fn is_symbolic(self) -> bool {
        matches!(self, Self::Symbol | Self::ZapfDingbats)
    }

    /// Advance width of character `code` in 1/1000 em (0 for unused codes).
    #[must_use]
    pub fn width(self, code: u8) -> u16 {
        metrics::WIDTHS[self.index()][usize::from(code)]
    }

    /// The width of `encoded` text at `size_pt`, in points.
    #[must_use]
    pub fn text_width(self, encoded: &[u8], size_pt: f64) -> f64 {
        let units: u64 = encoded.iter().map(|&c| u64::from(self.width(c))).sum();
        units as f64 * size_pt / 1000.0
    }

    /// Ascender and descender in 1/1000 em.
    #[must_use]
    pub fn vertical_metrics(self) -> (f64, f64) {
        let (ascent, descent) = metrics::VERTICAL[self.index()];
        (f64::from(ascent), f64::from(descent))
    }

    /// Encodes `text` for this font: `WinAnsiEncoding` for the Latin fonts
    /// (characters it lacks become `?`), and code points below 256 taken
    /// as codes for Symbol and `ZapfDingbats` (others become a space).
    #[must_use]
    pub fn encode(self, text: &str) -> Vec<u8> {
        if self.is_symbolic() {
            return text
                .chars()
                .map(|c| u8::try_from(u32::from(c)).unwrap_or(b' '))
                .collect();
        }
        text.chars().map(win_ansi_code).collect()
    }

    /// Encodes only characters that round-trip and have a nonzero advance.
    #[must_use]
    pub fn encode_checked(self, text: &str) -> Option<std::borrow::Cow<'_, [u8]>> {
        let widths = &metrics::WIDTHS[self.index()];
        let symbolic = self.is_symbolic();
        if !symbolic
            && text
                .as_bytes()
                .iter()
                .fold(true, |ok, &code| ok & (32..=126).contains(&code))
        {
            return Some(std::borrow::Cow::Borrowed(text.as_bytes()));
        }
        let mut bytes = Vec::with_capacity(text.len());
        for c in text.chars() {
            let code = if symbolic {
                u8::try_from(u32::from(c)).ok()?
            } else {
                let code = win_ansi_code(c);
                if win_ansi_char(code) != Some(c) {
                    return None;
                }
                code
            };
            if widths[usize::from(code)] == 0 {
                return None;
            }
            bytes.push(code);
        }
        Some(std::borrow::Cow::Owned(bytes))
    }

    /// The font descriptor of this font (ISO 32000-2 §9.8), from its AFM
    /// metrics. PDF 2.0 requires one for the standard fonts too.
    #[must_use]
    pub fn font_descriptor(self) -> Dictionary<'static> {
        let (bbox, italic_tenths, cap_height, ascent, descent, stem_v) = DESCRIPTORS[self.index()];
        let family = self.index() / 4;
        let mut flags = if self.is_symbolic() {
            FLAG_SYMBOLIC
        } else {
            FLAG_NONSYMBOLIC
        };
        // Table order: Helvetica, Times, Courier, each in four styles.
        if family == 1 || family == 2 {
            flags |= FLAG_SERIF;
        }
        if family == 2 {
            flags |= FLAG_FIXED_PITCH;
        }
        if italic_tenths != 0 {
            flags |= FLAG_ITALIC;
        }
        let mut dict = Dictionary::with_capacity(9);
        dict.set("Type", Object::name("FontDescriptor"));
        dict.set("FontName", Object::name(self.base_name()));
        dict.set("Flags", flags);
        dict.set(
            "FontBBox",
            Object::Array(
                bbox.iter()
                    .map(|&v| Object::Integer(i64::from(v)))
                    .collect(),
            ),
        );
        if italic_tenths % 10 == 0 {
            dict.set("ItalicAngle", i64::from(italic_tenths / 10));
        } else {
            dict.set("ItalicAngle", Object::Real(f64::from(italic_tenths) / 10.0));
        }
        dict.set("Ascent", i64::from(ascent));
        dict.set("Descent", i64::from(descent));
        dict.set("CapHeight", i64::from(cap_height));
        dict.set("StemV", i64::from(stem_v));
        dict
    }

    /// The font dictionary with everything PDF 2.0 requires of a standard
    /// font as of any other simple font: `/FirstChar`, `/LastChar`,
    /// `/Widths` and a reference to its font descriptor (the object
    /// `descriptor`, holding [`StandardFont::font_descriptor`]).
    #[must_use]
    pub fn complete_font_dictionary(self, descriptor: ObjectId) -> Dictionary<'static> {
        let mut dict = self.font_dictionary();
        let first = if self.is_symbolic() { 0 } else { FIRST_CHAR };
        let widths = (first..=u8::MAX)
            .map(|code| Object::Integer(i64::from(self.width(code))))
            .collect();
        dict.set("FirstChar", i64::from(first));
        dict.set("LastChar", i64::from(u8::MAX));
        dict.set("Widths", Object::Array(widths));
        dict.set("FontDescriptor", Object::Reference(descriptor));
        dict
    }

    /// Adds this font to `document` and returns its id: the bare
    /// dictionary of [`StandardFont::font_dictionary`] below PDF 2.0, where
    /// every reader supplies the metrics, and the complete dictionary with
    /// its descriptor for a document that declares PDF 2.0.
    pub fn add_to(self, document: &mut Document<'_>) -> ObjectId {
        if document.is_pdf20() {
            let descriptor = document.add_object(self.font_descriptor());
            document.add_object(self.complete_font_dictionary(descriptor))
        } else {
            document.add_object(self.font_dictionary())
        }
    }

    /// A font dictionary for this font (`/Encoding /WinAnsiEncoding` for
    /// the Latin fonts). Below PDF 2.0 this is all a standard font needs;
    /// see [`StandardFont::add_to`] for a document of any version.
    #[must_use]
    pub fn font_dictionary(self) -> Dictionary<'static> {
        let mut dict = Dictionary::with_capacity(4);
        dict.set("Type", Object::name("Font"));
        dict.set("Subtype", Object::name("Type1"));
        dict.set("BaseFont", Object::name(self.base_name()));
        if !self.is_symbolic() {
            dict.set("Encoding", Object::name("WinAnsiEncoding"));
        }
        dict
    }
}

/// The `WinAnsiEncoding` code of `c`, or `?` when it has none.
fn win_ansi_code(c: char) -> u8 {
    let scalar = u32::from(c);
    if (0x20..0x7F).contains(&scalar) {
        return scalar as u8;
    }
    metrics::WIN_ANSI_UNICODE
        .iter()
        .position(|&u| u != 0 && u32::from(u) == scalar)
        .map_or(b'?', |code| code as u8)
}

/// The Unicode character of `WinAnsiEncoding` `code`, if it is defined.
#[must_use]
pub fn win_ansi_char(code: u8) -> Option<char> {
    let scalar = metrics::WIN_ANSI_UNICODE[usize::from(code)];
    (scalar != 0)
        .then(|| char::from_u32(u32::from(scalar)))
        .flatten()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn known_widths() {
        assert_eq!(StandardFont::Helvetica.width(b'A'), 667);
        assert_eq!(StandardFont::Helvetica.width(b' '), 278);
        assert_eq!(StandardFont::TimesRoman.width(b'a'), 444);
        assert_eq!(StandardFont::Courier.width(b'W'), 600);
        assert_eq!(StandardFont::HelveticaBold.width(0x80), 556); // Euro
        assert_eq!(StandardFont::Symbol.width(b'a'), 631); // alpha
        let width = StandardFont::Helvetica.text_width(b"AA", 10.0);
        assert!((width - 13.34).abs() < 1e-9);
    }

    #[test]
    fn encoding_round_trip() {
        let font = StandardFont::Helvetica;
        assert_eq!(font.encode("A€é—"), [b'A', 0x80, 0xE9, 0x97]);
        assert_eq!(font.encode("漢"), b"?");
        assert_eq!(win_ansi_char(0x80), Some('€'));
        assert_eq!(win_ansi_char(0x81), None);
        assert_eq!(StandardFont::Symbol.encode("a\u{3B1}"), b"a ");
        for code in 0x20..=0xFF_u8 {
            if let Some(c) = win_ansi_char(code) {
                assert_eq!(font.encode(&c.to_string()), [code], "{code:#x}");
            }
        }
    }

    #[test]
    fn names_and_aliases() {
        for font in ALL {
            assert_eq!(
                StandardFont::from_name(font.base_name().as_bytes()),
                Some(font)
            );
            assert!(font.width(b' ') > 0 || font == StandardFont::ZapfDingbats);
        }
        assert_eq!(
            StandardFont::from_name(b"Arial,Bold"),
            Some(StandardFont::HelveticaBold)
        );
        assert_eq!(StandardFont::from_name(b"Comic"), None);
        assert!(!StandardFont::Courier.font_dictionary().has(b"FontFile"));
    }
}
