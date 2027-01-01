//! Text strings are short: titles, labels and field names of a few words.
//! The streaming decoders spend more on getting ready than on such a
//! string, and a branch on the length of each character is a guess the
//! processor often gets wrong. Here a character is four bytes written at
//! once, of which the next one overwrites what was too much.

use crate::tables::pdf::PDF_DOC_UNICODE;

/// Code units converted at a time, into a buffer on the stack. Most text
/// strings are no longer.
const BLOCK_UNITS: usize = 64;
/// Most bytes of a code unit in UTF-8.
const UNIT_BYTES_MAX: usize = 3;
/// Each character is written as one word of this size.
const WORD_BYTES: usize = 4;

/// The character that opens and closes a language marker.
const ESCAPE: u16 = 0x1B;

/// A code unit in UTF-8: the bytes in the low three bytes of the word,
/// first one lowest, and their number in the highest.
const fn packed(unit: u16) -> u32 {
    let unit = unit as u32;
    let (first, last) = (unit >> 6, unit & 0x3F);
    let two = 2 << 24 | 0x80C0 | first | last << 8;
    let three = 3 << 24 | 0x80_80E0 | unit >> 12 | (first & 0x3F) << 8 | last << 16;
    // Without branches: text that mixes scripts defeats their prediction.
    let short = select(unit < 0x80, 1 << 24 | unit, two);
    select(unit < 0x800, short, three)
}

/// `yes` or `no`, by a mask.
const fn select(condition: bool, yes: u32, no: u32) -> u32 {
    no ^ ((yes ^ no) & (condition as u32).wrapping_neg())
}

/// The bytes of `PDFDocEncoding` in UTF-8, packed as [`packed`] does. The
/// codes below 0x18 stand for themselves, and undefined ones for U+FFFD.
static PDF_DOC_UTF8: [u32; 256] = {
    let mut out = [0; 256];
    let mut code = 0;
    while code < 256 {
        let unit = match PDF_DOC_UNICODE[code] {
            _ if code < 0x18 => code as u16,
            0 => UNDEFINED,
            unit => unit,
        };
        out[code] = packed(unit);
        code += 1;
    }
    out
};
/// U+FFFD, which no byte of `PDFDocEncoding` stands for.
const UNDEFINED: u16 = 0xFFFD;

/// What [`decode_pdf_doc`] and [`decode_utf16`] found on the way.
pub(super) struct Decoded {
    pub(super) text: String,
    /// An undefined byte or a surrogate. U+FFFD stands for the byte, and
    /// for a surrogate `text` is of no use.
    pub(super) irregular: bool,
    /// There is a U+001B.
    pub(super) has_escape: bool,
}

/// Decodes `PDFDocEncoding`.
pub(super) fn decode_pdf_doc(bytes: &[u8]) -> Decoded {
    convert(bytes, |&byte| {
        let word = PDF_DOC_UTF8[usize::from(byte)];
        (word, word == const { packed(UNDEFINED) }, false)
    })
}

/// Decodes the units of UTF-16, each two bytes.
pub(super) fn decode_utf16(pairs: &[[u8; 2]], big_endian: bool) -> Decoded {
    let flags = |unit: u16| (packed(unit), unit & 0xF800 == 0xD800, unit == ESCAPE);
    if big_endian {
        convert(pairs, |&pair| flags(u16::from_be_bytes(pair)))
    } else {
        convert(pairs, |&pair| flags(u16::from_le_bytes(pair)))
    }
}

/// `word` gives for a unit its [`packed`] form, whether it is irregular and
/// whether it is an escape.
#[inline]
fn convert<T>(units: &[T], word: impl Fn(&T) -> (u32, bool, bool)) -> Decoded {
    let mut out = Vec::new();
    let (mut irregular, mut has_escape) = (false, false);
    for block in units.chunks(BLOCK_UNITS) {
        let mut buffer = [0u8; BLOCK_UNITS * UNIT_BYTES_MAX + WORD_BYTES];
        let mut len = 0;
        for unit in block {
            let (word, is_irregular, is_escape) = word(unit);
            buffer[len..len + WORD_BYTES].copy_from_slice(&word.to_le_bytes());
            len += (word >> 24) as usize;
            irregular |= is_irregular;
            has_escape |= is_escape;
        }
        out.extend_from_slice(&buffer[..len]);
    }
    if irregular && std::str::from_utf8(&out).is_err() {
        // Surrogates.
        out.clear();
    }
    // SAFETY: `packed` gives the UTF-8 form of any code unit that is not a
    // surrogate. With a surrogate `irregular` is set, and then the bytes
    // were checked just above.
    #[allow(unsafe_code)]
    let text = unsafe { String::from_utf8_unchecked(out) };
    Decoded {
        text,
        irregular,
        has_escape,
    }
}
