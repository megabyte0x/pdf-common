//! The [`Encoding`] type, the 40 encodings of the Standard and label lookup.

use std::borrow::Cow;
use std::fmt;

use crate::decoder::{BomHandling, Decoder};
use crate::encoder::Encoder;
use crate::single_byte::SingleByteIndex;
use crate::tables::labels::{ENCODING_COUNT, LABEL_LENGTH_MAX, LABELS};
use crate::tables::single_byte as sb;

/// How an encoding decodes and encodes.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Kind {
    Utf8,
    Utf16Be,
    Utf16Le,
    SingleByte(&'static SingleByteIndex),
    XUserDefined,
    Replacement,
    Gbk,
    Gb18030,
    Big5,
    EucJp,
    Iso2022Jp,
    ShiftJis,
    EucKr,
}

/// An encoding of the WHATWG Encoding Standard.
///
/// Every encoding is a `static`; compare them with `==` (which compares
/// names) or by address. Obtain one from a label with
/// [`Encoding::for_label`] or use the constants such as [`UTF_8`].
pub struct Encoding {
    name: &'static str,
    pub(crate) kind: Kind,
}

impl PartialEq for Encoding {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

impl Eq for Encoding {}

impl std::hash::Hash for Encoding {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.name.hash(state);
    }
}

impl fmt::Debug for Encoding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Encoding {{ {} }}", self.name)
    }
}

impl fmt::Display for Encoding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name)
    }
}

macro_rules! single_byte {
    ($index:ident, $decode:ident, $encode:ident) => {
        static $index: SingleByteIndex = SingleByteIndex {
            decode: &sb::$decode,
            encode: &sb::$encode,
        };
    };
}

single_byte!(IBM866_INDEX, IBM866_DECODE, IBM866_ENCODE);
single_byte!(ISO_8859_2_INDEX, ISO_8859_2_DECODE, ISO_8859_2_ENCODE);
single_byte!(ISO_8859_3_INDEX, ISO_8859_3_DECODE, ISO_8859_3_ENCODE);
single_byte!(ISO_8859_4_INDEX, ISO_8859_4_DECODE, ISO_8859_4_ENCODE);
single_byte!(ISO_8859_5_INDEX, ISO_8859_5_DECODE, ISO_8859_5_ENCODE);
single_byte!(ISO_8859_6_INDEX, ISO_8859_6_DECODE, ISO_8859_6_ENCODE);
single_byte!(ISO_8859_7_INDEX, ISO_8859_7_DECODE, ISO_8859_7_ENCODE);
single_byte!(ISO_8859_8_INDEX, ISO_8859_8_DECODE, ISO_8859_8_ENCODE);
single_byte!(ISO_8859_10_INDEX, ISO_8859_10_DECODE, ISO_8859_10_ENCODE);
single_byte!(ISO_8859_13_INDEX, ISO_8859_13_DECODE, ISO_8859_13_ENCODE);
single_byte!(ISO_8859_14_INDEX, ISO_8859_14_DECODE, ISO_8859_14_ENCODE);
single_byte!(ISO_8859_15_INDEX, ISO_8859_15_DECODE, ISO_8859_15_ENCODE);
single_byte!(ISO_8859_16_INDEX, ISO_8859_16_DECODE, ISO_8859_16_ENCODE);
single_byte!(KOI8_R_INDEX, KOI8_R_DECODE, KOI8_R_ENCODE);
single_byte!(KOI8_U_INDEX, KOI8_U_DECODE, KOI8_U_ENCODE);
single_byte!(MACINTOSH_INDEX, MACINTOSH_DECODE, MACINTOSH_ENCODE);
single_byte!(WINDOWS_874_INDEX, WINDOWS_874_DECODE, WINDOWS_874_ENCODE);
single_byte!(WINDOWS_1250_INDEX, WINDOWS_1250_DECODE, WINDOWS_1250_ENCODE);
single_byte!(WINDOWS_1251_INDEX, WINDOWS_1251_DECODE, WINDOWS_1251_ENCODE);
single_byte!(WINDOWS_1252_INDEX, WINDOWS_1252_DECODE, WINDOWS_1252_ENCODE);
single_byte!(WINDOWS_1253_INDEX, WINDOWS_1253_DECODE, WINDOWS_1253_ENCODE);
single_byte!(WINDOWS_1254_INDEX, WINDOWS_1254_DECODE, WINDOWS_1254_ENCODE);
single_byte!(WINDOWS_1255_INDEX, WINDOWS_1255_DECODE, WINDOWS_1255_ENCODE);
single_byte!(WINDOWS_1256_INDEX, WINDOWS_1256_DECODE, WINDOWS_1256_ENCODE);
single_byte!(WINDOWS_1257_INDEX, WINDOWS_1257_DECODE, WINDOWS_1257_ENCODE);
single_byte!(WINDOWS_1258_INDEX, WINDOWS_1258_DECODE, WINDOWS_1258_ENCODE);
single_byte!(
    X_MAC_CYRILLIC_INDEX,
    X_MAC_CYRILLIC_DECODE,
    X_MAC_CYRILLIC_ENCODE
);

macro_rules! encodings {
    ($($init:ident, $public:ident, $name:literal, $kind:expr, $doc:literal;)*) => {
        $(
            static $init: Encoding = Encoding { name: $name, kind: $kind };
            #[doc = $doc]
            pub static $public: &Encoding = &$init;
        )*
        /// Every encoding, in the order of the Standard's table.
        static ALL: [&Encoding; ENCODING_COUNT] = [$(&$init),*];
    };
}

encodings! {
    UTF_8_INIT, UTF_8, "UTF-8", Kind::Utf8, "UTF-8, the encoding to use for anything new.";
    IBM866_INIT, IBM866, "IBM866", Kind::SingleByte(&IBM866_INDEX), "IBM866 (DOS Cyrillic).";
    ISO_8859_2_INIT, ISO_8859_2, "ISO-8859-2", Kind::SingleByte(&ISO_8859_2_INDEX), "ISO-8859-2 (Latin-2).";
    ISO_8859_3_INIT, ISO_8859_3, "ISO-8859-3", Kind::SingleByte(&ISO_8859_3_INDEX), "ISO-8859-3 (Latin-3).";
    ISO_8859_4_INIT, ISO_8859_4, "ISO-8859-4", Kind::SingleByte(&ISO_8859_4_INDEX), "ISO-8859-4 (Latin-4).";
    ISO_8859_5_INIT, ISO_8859_5, "ISO-8859-5", Kind::SingleByte(&ISO_8859_5_INDEX), "ISO-8859-5 (Cyrillic).";
    ISO_8859_6_INIT, ISO_8859_6, "ISO-8859-6", Kind::SingleByte(&ISO_8859_6_INDEX), "ISO-8859-6 (Arabic).";
    ISO_8859_7_INIT, ISO_8859_7, "ISO-8859-7", Kind::SingleByte(&ISO_8859_7_INDEX), "ISO-8859-7 (Greek).";
    ISO_8859_8_INIT, ISO_8859_8, "ISO-8859-8", Kind::SingleByte(&ISO_8859_8_INDEX), "ISO-8859-8 (Hebrew, visual order).";
    ISO_8859_8_I_INIT, ISO_8859_8_I, "ISO-8859-8-I", Kind::SingleByte(&ISO_8859_8_INDEX), "ISO-8859-8-I (Hebrew, logical order; same bytes as ISO-8859-8).";
    ISO_8859_10_INIT, ISO_8859_10, "ISO-8859-10", Kind::SingleByte(&ISO_8859_10_INDEX), "ISO-8859-10 (Latin-6).";
    ISO_8859_13_INIT, ISO_8859_13, "ISO-8859-13", Kind::SingleByte(&ISO_8859_13_INDEX), "ISO-8859-13 (Latin-7).";
    ISO_8859_14_INIT, ISO_8859_14, "ISO-8859-14", Kind::SingleByte(&ISO_8859_14_INDEX), "ISO-8859-14 (Latin-8).";
    ISO_8859_15_INIT, ISO_8859_15, "ISO-8859-15", Kind::SingleByte(&ISO_8859_15_INDEX), "ISO-8859-15 (Latin-9).";
    ISO_8859_16_INIT, ISO_8859_16, "ISO-8859-16", Kind::SingleByte(&ISO_8859_16_INDEX), "ISO-8859-16 (Latin-10).";
    KOI8_R_INIT, KOI8_R, "KOI8-R", Kind::SingleByte(&KOI8_R_INDEX), "KOI8-R (Russian).";
    KOI8_U_INIT, KOI8_U, "KOI8-U", Kind::SingleByte(&KOI8_U_INDEX), "KOI8-U (Ukrainian).";
    MACINTOSH_INIT, MACINTOSH, "macintosh", Kind::SingleByte(&MACINTOSH_INDEX), "macintosh (Mac OS Roman).";
    WINDOWS_874_INIT, WINDOWS_874, "windows-874", Kind::SingleByte(&WINDOWS_874_INDEX), "windows-874 (Thai).";
    WINDOWS_1250_INIT, WINDOWS_1250, "windows-1250", Kind::SingleByte(&WINDOWS_1250_INDEX), "windows-1250 (Central European).";
    WINDOWS_1251_INIT, WINDOWS_1251, "windows-1251", Kind::SingleByte(&WINDOWS_1251_INDEX), "windows-1251 (Cyrillic).";
    WINDOWS_1252_INIT, WINDOWS_1252, "windows-1252", Kind::SingleByte(&WINDOWS_1252_INDEX), "windows-1252 (Western European; also the labels latin1, iso-8859-1 and ascii).";
    WINDOWS_1253_INIT, WINDOWS_1253, "windows-1253", Kind::SingleByte(&WINDOWS_1253_INDEX), "windows-1253 (Greek).";
    WINDOWS_1254_INIT, WINDOWS_1254, "windows-1254", Kind::SingleByte(&WINDOWS_1254_INDEX), "windows-1254 (Turkish).";
    WINDOWS_1255_INIT, WINDOWS_1255, "windows-1255", Kind::SingleByte(&WINDOWS_1255_INDEX), "windows-1255 (Hebrew).";
    WINDOWS_1256_INIT, WINDOWS_1256, "windows-1256", Kind::SingleByte(&WINDOWS_1256_INDEX), "windows-1256 (Arabic).";
    WINDOWS_1257_INIT, WINDOWS_1257, "windows-1257", Kind::SingleByte(&WINDOWS_1257_INDEX), "windows-1257 (Baltic).";
    WINDOWS_1258_INIT, WINDOWS_1258, "windows-1258", Kind::SingleByte(&WINDOWS_1258_INDEX), "windows-1258 (Vietnamese).";
    X_MAC_CYRILLIC_INIT, X_MAC_CYRILLIC, "x-mac-cyrillic", Kind::SingleByte(&X_MAC_CYRILLIC_INDEX), "x-mac-cyrillic (Mac OS Cyrillic).";
    GBK_INIT, GBK, "GBK", Kind::Gbk, "GBK (gb18030's decoder; its encoder writes no four-byte sequences).";
    GB18030_INIT, GB18030, "gb18030", Kind::Gb18030, "gb18030 (Simplified Chinese, all of Unicode).";
    BIG5_INIT, BIG5, "Big5", Kind::Big5, "Big5 (Traditional Chinese, with the Hong Kong extensions).";
    EUC_JP_INIT, EUC_JP, "EUC-JP", Kind::EucJp, "EUC-JP (Japanese).";
    ISO_2022_JP_INIT, ISO_2022_JP, "ISO-2022-JP", Kind::Iso2022Jp, "ISO-2022-JP (Japanese, stateful 7-bit).";
    SHIFT_JIS_INIT, SHIFT_JIS, "Shift_JIS", Kind::ShiftJis, "`Shift_JIS` (Japanese; Windows code page 932).";
    EUC_KR_INIT, EUC_KR, "EUC-KR", Kind::EucKr, "EUC-KR (Korean; Windows code page 949).";
    REPLACEMENT_INIT, REPLACEMENT, "replacement", Kind::Replacement, "replacement: decodes any non-empty input to one U+FFFD (labels of unsafe legacy encodings map here).";
    UTF_16BE_INIT, UTF_16BE, "UTF-16BE", Kind::Utf16Be, "UTF-16BE (decode only; encodes as UTF-8).";
    UTF_16LE_INIT, UTF_16LE, "UTF-16LE", Kind::Utf16Le, "UTF-16LE (decode only; encodes as UTF-8; also the label utf-16).";
    X_USER_DEFINED_INIT, X_USER_DEFINED, "x-user-defined", Kind::XUserDefined, "x-user-defined (bytes 0x80..=0xFF map to U+F780..=U+F7FF).";
}

/// ASCII whitespace as the Standard's *get an encoding* trims it.
fn is_label_whitespace(byte: u8) -> bool {
    matches!(byte, b'\t' | b'\n' | b'\x0C' | b'\r' | b' ')
}

impl Encoding {
    /// The Standard's *get an encoding*: trims ASCII whitespace from
    /// `label` and matches it ASCII case-insensitively against every label.
    /// Labels of the replacement encoding (such as `iso-2022-kr`) return
    /// [`REPLACEMENT`].
    #[must_use]
    pub fn for_label(label: &[u8]) -> Option<&'static Encoding> {
        let start = label.iter().position(|&b| !is_label_whitespace(b))?;
        let end = label.iter().rposition(|&b| !is_label_whitespace(b))? + 1;
        let trimmed = &label[start..end];
        if trimmed.len() > LABEL_LENGTH_MAX {
            return None;
        }
        let mut lower = [0u8; LABEL_LENGTH_MAX];
        for (to, from) in lower.iter_mut().zip(trimmed) {
            *to = from.to_ascii_lowercase();
        }
        let key = &lower[..trimmed.len()];
        let found = LABELS
            .binary_search_by(|&(candidate, _)| candidate.cmp(key))
            .ok()?;
        ALL.get(usize::from(LABELS[found].1)).copied()
    }

    /// Like [`Encoding::for_label`], but returns `None` for labels of the
    /// replacement encoding.
    #[must_use]
    pub fn for_label_no_replacement(label: &[u8]) -> Option<&'static Encoding> {
        Self::for_label(label).filter(|encoding| *encoding != REPLACEMENT)
    }

    /// The Standard's *BOM sniff*: the encoding named by a byte order mark at
    /// the start of `bytes`, with the mark's length.
    #[must_use]
    pub fn for_bom(bytes: &[u8]) -> Option<(&'static Encoding, usize)> {
        match bytes {
            [0xEF, 0xBB, 0xBF, ..] => Some((UTF_8, 3)),
            [0xFE, 0xFF, ..] => Some((UTF_16BE, 2)),
            [0xFF, 0xFE, ..] => Some((UTF_16LE, 2)),
            _ => None,
        }
    }

    /// The canonical name, for example `windows-1252`.
    #[must_use]
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// The Standard's *get an output encoding*: UTF-8 for replacement,
    /// UTF-16BE and UTF-16LE, the encoding itself otherwise.
    #[must_use]
    pub fn output_encoding(&'static self) -> &'static Encoding {
        match self.kind {
            Kind::Replacement | Kind::Utf16Be | Kind::Utf16Le => UTF_8,
            _ => self,
        }
    }

    /// Whether bytes 0x00..=0x7F always stand for the same ASCII characters
    /// and never appear inside multi-byte sequences (false for UTF-16,
    /// ISO-2022-JP and replacement).
    #[must_use]
    pub fn is_ascii_compatible(&self) -> bool {
        !matches!(
            self.kind,
            Kind::Utf16Be | Kind::Utf16Le | Kind::Iso2022Jp | Kind::Replacement
        )
    }

    /// Whether every byte decodes to at most one character on its own.
    #[must_use]
    pub fn is_single_byte(&self) -> bool {
        matches!(self.kind, Kind::SingleByte(_) | Kind::XUserDefined)
    }

    /// The Standard's *decode*: sniffs a byte order mark (which overrides
    /// this encoding and is removed), then decodes, replacing errors with
    /// U+FFFD. Returns the text, the encoding actually used and whether
    /// any error was replaced. Borrows `bytes` when they are valid UTF-8
    /// (after the BOM) or ASCII in an ASCII-compatible encoding.
    #[must_use]
    pub fn decode<'a>(&'static self, bytes: &'a [u8]) -> (Cow<'a, str>, &'static Encoding, bool) {
        let (encoding, rest) = match Self::for_bom(bytes) {
            Some((encoding, bom_len)) => (encoding, &bytes[bom_len..]),
            None => (self, bytes),
        };
        let (text, errors) = encoding.decode_without_bom_handling(rest);
        (text, encoding, errors)
    }

    /// Decodes, removing a byte order mark only if it is this encoding's own
    /// (the Standard's *UTF-8 decode* for UTF-8).
    #[must_use]
    pub fn decode_with_bom_removal<'a>(&'static self, bytes: &'a [u8]) -> (Cow<'a, str>, bool) {
        let rest = match Self::for_bom(bytes) {
            Some((encoding, bom_len)) if encoding == self => &bytes[bom_len..],
            _ => bytes,
        };
        self.decode_without_bom_handling(rest)
    }

    /// Decodes without looking for a byte order mark (the Standard's
    /// *UTF-8 decode without BOM* for UTF-8). Returns the text and whether
    /// any error was replaced with U+FFFD.
    #[inline]
    #[must_use]
    pub fn decode_without_bom_handling<'a>(&'static self, bytes: &'a [u8]) -> (Cow<'a, str>, bool) {
        if matches!(self.kind, Kind::Utf8) {
            #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
            return crate::simd::decode(bytes);
            #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
            if let Ok(text) = core::str::from_utf8(bytes) {
                return (Cow::Borrowed(text), false);
            }
        }
        self.decode_non_utf8_without_bom_handling(bytes)
    }

    fn decode_non_utf8_without_bom_handling<'a>(
        &'static self,
        bytes: &'a [u8],
    ) -> (Cow<'a, str>, bool) {
        if !matches!(self.kind, Kind::Utf8)
            && self.is_ascii_compatible()
            && crate::ascii::ascii_prefix_len(bytes) == bytes.len()
            && let Ok(text) = core::str::from_utf8(bytes)
        {
            return (Cow::Borrowed(text), false);
        }
        let mut decoder = Decoder::new(self, BomHandling::None);
        #[cfg(all(
            target_arch = "aarch64",
            target_endian = "little",
            target_feature = "neon"
        ))]
        if bytes.len() >= 16
            && (matches!(self.kind, Kind::Utf16Be | Kind::Utf16Le)
                || std::ptr::eq(self, WINDOWS_1252))
        {
            let (mut text, pos) = crate::simd::transcode::prefix(self.kind, bytes);
            let errors = decoder.decode_to_string(&bytes[pos..], &mut text, true);
            return (Cow::Owned(text), errors);
        }
        #[cfg(target_arch = "x86_64")]
        if bytes.len() >= 16
            && matches!(
                self.kind,
                Kind::Utf16Be | Kind::Utf16Le | Kind::SingleByte(_)
            )
            && let Some((mut text, pos)) = crate::simd::transcode_x86::prefix(self.kind, bytes)
        {
            let errors = decoder.decode_to_string(&bytes[pos..], &mut text, true);
            return (Cow::Owned(text), errors);
        }
        let (mut text, pos) = if bytes.len() >= 8
            && matches!(self.kind, Kind::Gbk | Kind::Gb18030 | Kind::ShiftJis)
        {
            crate::cjk::decode_prefix(bytes, matches!(self.kind, Kind::ShiftJis))
        } else {
            (String::new(), 0)
        };
        let errors = decoder.decode_to_string(&bytes[pos..], &mut text, true);
        (Cow::Owned(text), errors)
    }

    /// Decodes without BOM handling and fails on the first error (the
    /// Standard's "fatal" error mode); `None` if `bytes` are malformed.
    #[must_use]
    pub fn decode_without_bom_handling_and_without_replacement<'a>(
        &'static self,
        bytes: &'a [u8],
    ) -> Option<Cow<'a, str>> {
        match self.decode_without_bom_handling(bytes) {
            (text, false) => Some(text),
            (_, true) => None,
        }
    }

    /// The Standard's *encode* with *get an output encoding*: encodes
    /// `text` in the output encoding, writing unmappable characters as
    /// decimal numeric character references (`&#N;`). Returns the bytes,
    /// the encoding written and whether any character was unmappable.
    /// Borrows `text` when the bytes are the same.
    #[must_use]
    pub fn encode<'a>(&'static self, text: &'a str) -> (Cow<'a, [u8]>, &'static Encoding, bool) {
        let output = self.output_encoding();
        let unchanged = match output.kind {
            Kind::Utf8 => true,
            Kind::Iso2022Jp => text
                .bytes()
                .all(|b| b < 0x80 && !matches!(b, 0x0E | 0x0F | 0x1B)),
            _ => crate::ascii::ascii_prefix_len(text.as_bytes()) == text.len(),
        };
        if unchanged {
            return (Cow::Borrowed(text.as_bytes()), output, false);
        }
        let mut encoder = Encoder::new(output);
        let mut bytes = Vec::with_capacity(text.len());
        #[cfg(all(
            target_arch = "aarch64",
            target_endian = "little",
            target_feature = "neon"
        ))]
        let text = if std::ptr::eq(output, WINDOWS_1252) {
            let pos = crate::simd::transcode::encode_latin(text, &mut bytes, &WINDOWS_1252_INDEX);
            &text[pos..]
        } else {
            text
        };
        #[cfg(target_arch = "x86_64")]
        let text = if std::ptr::eq(output, WINDOWS_1252)
            && let Some(pos) =
                crate::simd::transcode_x86::encode_latin(text, &mut bytes, &WINDOWS_1252_INDEX)
        {
            &text[pos..]
        } else {
            text
        };
        let unmappable = encoder.encode_from_str(text, &mut bytes, true);
        (Cow::Owned(bytes), output, unmappable)
    }

    /// A streaming decoder that sniffs a byte order mark (like
    /// [`Encoding::decode`]).
    #[must_use]
    pub fn new_decoder(&'static self) -> Decoder {
        Decoder::new(self, BomHandling::Sniff)
    }

    /// A streaming decoder that removes this encoding's own byte order mark.
    #[must_use]
    pub fn new_decoder_with_bom_removal(&'static self) -> Decoder {
        Decoder::new(self, BomHandling::Remove)
    }

    /// A streaming decoder that does not look for a byte order mark.
    #[must_use]
    pub fn new_decoder_without_bom_handling(&'static self) -> Decoder {
        Decoder::new(self, BomHandling::None)
    }

    /// A streaming encoder for [`Encoding::output_encoding`].
    #[must_use]
    pub fn new_encoder(&'static self) -> Encoder {
        Encoder::new(self)
    }

    /// Every encoding of the Standard, in the order of its table.
    #[must_use]
    pub fn all() -> &'static [&'static Encoding] {
        &ALL
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tables::labels::ENCODING_NAMES;

    #[test]
    fn statics_follow_the_generated_name_table() {
        for (encoding, name) in ALL.iter().zip(ENCODING_NAMES) {
            assert_eq!(encoding.name(), name);
            assert_eq!(
                Encoding::for_label(name.as_bytes()),
                Some(*encoding),
                "{name}"
            );
        }
    }

    #[test]
    fn labels_are_trimmed_and_case_insensitive() {
        assert_eq!(Encoding::for_label(b" \tLatin1\n"), Some(WINDOWS_1252));
        assert_eq!(Encoding::for_label(b"UTF-16"), Some(UTF_16LE));
        assert_eq!(Encoding::for_label(b"iso-2022-kr"), Some(REPLACEMENT));
        assert_eq!(Encoding::for_label_no_replacement(b"iso-2022-kr"), None);
        assert_eq!(Encoding::for_label(b"utf-7"), None);
        assert_eq!(Encoding::for_label(b""), None);
        assert_eq!(Encoding::for_label(b"   "), None);
        assert_eq!(Encoding::for_label(&[b'a'; 300]), None);
        assert_eq!(Encoding::for_label(b"x-sjis"), Some(SHIFT_JIS));
    }

    #[test]
    fn decode_borrows_when_it_can() {
        let (text, encoding, errors) = UTF_8.decode(b"\xEF\xBB\xBFabc");
        assert!(matches!(text, Cow::Borrowed("abc")));
        assert_eq!((encoding, errors), (UTF_8, false));
        let (text, encoding, _) = WINDOWS_1252.decode(b"\xFF\xFEa\x00");
        assert_eq!((text.as_ref(), encoding), ("a", UTF_16LE));
        let (text, errors) = WINDOWS_1252.decode_without_bom_handling(b"abc");
        assert!(matches!(text, Cow::Borrowed("abc")) && !errors);
        let (bytes, encoding, unmappable) = UTF_16BE.encode("é");
        assert_eq!(
            (bytes.as_ref(), encoding, unmappable),
            ("é".as_bytes(), UTF_8, false)
        );
        let (bytes, _, unmappable) = WINDOWS_1252.encode("é☃");
        assert_eq!((bytes.as_ref(), unmappable), (&b"\xE9&#9731;"[..], true));
    }
}
