//! The few Unicode properties layout needs, for the scripts this crate
//! shapes (Latin, Greek, Cyrillic and CJK): script, combining marks and
//! default-ignorable code points (Unicode 15.1, `Scripts.txt`,
//! `DerivedGeneralCategory.txt` and `DerivedCoreProperties.txt`, reduced to
//! the ranges relevant here).

use crate::shape::unicode_data as data;
use crate::tag::Tag;

/// Scripts recognised when choosing OpenType script tags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Script {
    Latin,
    Greek,
    Cyrillic,
    Han,
    Kana,
    Hangul,
    /// Anything else (and text with no letters).
    Other,
}

impl Script {
    /// OpenType script tags to try, best first.
    pub(crate) fn tags(self) -> &'static [Tag] {
        const LATN: &[Tag] = &[Tag::new(b"latn")];
        const GREK: &[Tag] = &[Tag::new(b"grek")];
        const CYRL: &[Tag] = &[Tag::new(b"cyrl")];
        const HANI: &[Tag] = &[Tag::new(b"hani")];
        const KANA: &[Tag] = &[Tag::new(b"kana")];
        const HANG: &[Tag] = &[Tag::new(b"hang")];
        match self {
            Self::Latin => LATN,
            Self::Greek => GREK,
            Self::Cyrillic => CYRL,
            Self::Han => HANI,
            Self::Kana => KANA,
            Self::Hangul => HANG,
            Self::Other => &[],
        }
    }
}

/// Script ranges, sorted and non-overlapping: (first, last, script).
const SCRIPT_RANGES: &[(u32, u32, Script)] = &[
    (0x0041, 0x005A, Script::Latin),
    (0x0061, 0x007A, Script::Latin),
    (0x00AA, 0x00AA, Script::Latin),
    (0x00BA, 0x00BA, Script::Latin),
    (0x00C0, 0x00D6, Script::Latin),
    (0x00D8, 0x00F6, Script::Latin),
    (0x00F8, 0x02AF, Script::Latin),
    (0x0370, 0x0373, Script::Greek),
    (0x0375, 0x03FF, Script::Greek),
    (0x0400, 0x052F, Script::Cyrillic),
    (0x1100, 0x11FF, Script::Hangul),
    (0x1C80, 0x1C8F, Script::Cyrillic),
    (0x1D00, 0x1D25, Script::Latin),
    (0x1E00, 0x1EFF, Script::Latin),
    (0x1F00, 0x1FFF, Script::Greek),
    (0x2C60, 0x2C7F, Script::Latin),
    (0x2DE0, 0x2DFF, Script::Cyrillic),
    (0x2E80, 0x2FDF, Script::Han),
    (0x3005, 0x3005, Script::Han),
    (0x3007, 0x3007, Script::Han),
    (0x3021, 0x3029, Script::Han),
    (0x3038, 0x303B, Script::Han),
    (0x3041, 0x3096, Script::Kana),
    (0x309D, 0x309F, Script::Kana),
    (0x30A1, 0x30FA, Script::Kana),
    (0x30FD, 0x30FF, Script::Kana),
    (0x3131, 0x318E, Script::Hangul),
    (0x31F0, 0x31FF, Script::Kana),
    (0x3400, 0x4DBF, Script::Han),
    (0x4E00, 0x9FFF, Script::Han),
    (0xA640, 0xA69F, Script::Cyrillic),
    (0xA720, 0xA7FF, Script::Latin),
    (0xAB30, 0xAB6F, Script::Latin),
    (0xAC00, 0xD7AF, Script::Hangul),
    (0xF900, 0xFAFF, Script::Han),
    (0xFB00, 0xFB06, Script::Latin),
    (0xFF21, 0xFF3A, Script::Latin),
    (0xFF41, 0xFF5A, Script::Latin),
    (0xFF66, 0xFF9F, Script::Kana),
    (0x20000, 0x3FFFF, Script::Han),
];

/// The script of `c`, or `None` for common and inherited characters.
pub(crate) fn script_of(c: u32) -> Option<Script> {
    let i = SCRIPT_RANGES.partition_point(|r| r.1 < c);
    SCRIPT_RANGES.get(i).filter(|r| r.0 <= c).map(|r| r.2)
}

/// The script of the first character that has one.
pub(crate) fn detect_script(text: &str) -> Script {
    for c in text.chars() {
        let c = u32::from(c);
        if let Some(s) = script_of(c) {
            return s;
        }
        if is_letter(c) {
            return Script::Other;
        }
    }
    Script::Other
}

/// Whether `c` is in one of the sorted, non-overlapping `ranges`.
fn in_ranges(ranges: &[(u32, u32)], c: u32) -> bool {
    let i = ranges.partition_point(|r| r.1 < c);
    ranges.get(i).is_some_and(|r| r.0 <= c)
}

/// Whether `c` is a combining mark (general category Mn, Mc or Me).
pub(crate) fn is_mark(c: u32) -> bool {
    c >= 0x0300 && in_ranges(&data::MARKS, c)
}

/// Whether `c` is a nonspacing mark (general category Mn).
pub(crate) fn is_nonspacing_mark(c: u32) -> bool {
    c >= 0x0300 && in_ranges(&data::NONSPACING, c)
}

/// Whether `c` is a letter (general category L*).
pub(crate) fn is_letter(c: u32) -> bool {
    in_ranges(&data::LETTERS, c)
}

/// Canonical combining class of `c`.
pub(crate) fn combining_class(c: u32) -> u8 {
    if c < 0x0300 {
        return 0;
    }
    let t = &data::COMBINING_CLASSES;
    let i = t.partition_point(|r| r.1 < c);
    t.get(i).filter(|r| r.0 <= c).map_or(0, |r| r.2)
}

const HANGUL_S_BASE: u32 = 0xAC00;
const HANGUL_L_BASE: u32 = 0x1100;
const HANGUL_V_BASE: u32 = 0x1161;
const HANGUL_T_BASE: u32 = 0x11A7;
const HANGUL_L_COUNT: u32 = 19;
const HANGUL_V_COUNT: u32 = 21;
const HANGUL_T_COUNT: u32 = 28;
const HANGUL_N_COUNT: u32 = HANGUL_V_COUNT * HANGUL_T_COUNT;
const HANGUL_S_COUNT: u32 = HANGUL_L_COUNT * HANGUL_N_COUNT;

/// One step of canonical decomposition: `c` becomes `a` (and `b` when
/// not 0). Hangul syllables split into LV + T or L + V.
pub(crate) fn decompose(c: u32) -> Option<(u32, u32)> {
    let s = c.wrapping_sub(HANGUL_S_BASE);
    if s < HANGUL_S_COUNT {
        let t = s % HANGUL_T_COUNT;
        return Some(if t == 0 {
            (
                HANGUL_L_BASE + s / HANGUL_N_COUNT,
                HANGUL_V_BASE + (s % HANGUL_N_COUNT) / HANGUL_T_COUNT,
            )
        } else {
            (c - t, HANGUL_T_BASE + t)
        });
    }
    if c < 0xC0 {
        return None;
    }
    let t = &data::DECOMPOSITIONS;
    t.binary_search_by_key(&c, |e| e.0)
        .ok()
        .map(|i| (t[i].1, t[i].2))
}

/// The primary composite of `a` followed by `b`.
pub(crate) fn compose(a: u32, b: u32) -> Option<u32> {
    let l = a.wrapping_sub(HANGUL_L_BASE);
    let v = b.wrapping_sub(HANGUL_V_BASE);
    if l < HANGUL_L_COUNT && v < HANGUL_V_COUNT {
        return Some(HANGUL_S_BASE + (l * HANGUL_V_COUNT + v) * HANGUL_T_COUNT);
    }
    let s = a.wrapping_sub(HANGUL_S_BASE);
    let t = b.wrapping_sub(HANGUL_T_BASE);
    if s < HANGUL_S_COUNT && s.is_multiple_of(HANGUL_T_COUNT) && t > 0 && t < HANGUL_T_COUNT {
        return Some(a + t);
    }
    let table = &data::COMPOSITIONS;
    table
        .binary_search_by(|e| (e.0, e.1).cmp(&(a, b)))
        .ok()
        .map(|i| table[i].2)
}

/// `Default_Ignorable_Code_Point` ranges, except the Hangul fillers and
/// shorthand format controls, which fonts draw as ordinary glyphs.
const IGNORABLE_RANGES: &[(u32, u32)] = &[
    (0x00AD, 0x00AD),
    (0x034F, 0x034F),
    (0x061C, 0x061C),
    (0x17B4, 0x17B5),
    (0x180B, 0x180F),
    (0x200B, 0x200F),
    (0x202A, 0x202E),
    (0x2060, 0x206F),
    (0xFE00, 0xFE0F),
    (0xFEFF, 0xFEFF),
    (0xFFF0, 0xFFF8),
    (0x1D173, 0x1D17A),
    (0xE0000, 0xE0FFF),
];

/// Whether `c` is a default-ignorable code point.
pub(crate) fn is_default_ignorable(c: u32) -> bool {
    if c < 0x00AD {
        return false;
    }
    let i = IGNORABLE_RANGES.partition_point(|r| r.1 < c);
    IGNORABLE_RANGES.get(i).is_some_and(|r| r.0 <= c)
}

/// Whether `c` is a variation selector.
pub(crate) fn is_variation_selector(c: u32) -> bool {
    matches!(c, 0x180B..=0x180D | 0x180F | 0xFE00..=0xFE0F | 0xE0100..=0xE01EF)
}

/// Whether `c` continues the grapheme before it (marks, joiners, emoji
/// modifiers, tags and halfwidth sound marks): it joins that cluster.
pub(crate) fn is_continuation(c: u32) -> bool {
    is_mark(c) || matches!(c, ZWJ | 0xFF9E..=0xFF9F | 0xE0020..=0xE007F | 0x1F3FB..=0x1F3FF)
}

/// How a space character missing from a font is drawn with the font's
/// space glyph: its width as a fraction of the em, or a font metric.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpaceKind {
    /// The space glyph's own width.
    Space,
    /// `1/n` em.
    Em(i32),
    /// 4/18 em.
    FourEighteenths,
    /// The width of a digit.
    Figure,
    /// The width of a period or comma.
    Punctuation,
    /// Half the space glyph's width.
    Narrow,
}

/// The fallback kind of a space character (general category Zs).
pub(crate) fn space_kind(c: u32) -> Option<SpaceKind> {
    Some(match c {
        0x0020 | 0x00A0 => SpaceKind::Space,
        0x2001 | 0x2003 | 0x3000 => SpaceKind::Em(1),
        0x2000 | 0x2002 => SpaceKind::Em(2),
        0x2004 => SpaceKind::Em(3),
        0x2005 => SpaceKind::Em(4),
        0x2006 => SpaceKind::Em(6),
        0x2009 => SpaceKind::Em(5),
        0x200A => SpaceKind::Em(16),
        0x2007 => SpaceKind::Figure,
        0x2008 => SpaceKind::Punctuation,
        0x202F => SpaceKind::Narrow,
        0x205F => SpaceKind::FourEighteenths,
        _ => return None,
    })
}

/// ZERO WIDTH JOINER.
pub(crate) const ZWJ: u32 = 0x200D;
/// ZERO WIDTH NON-JOINER.
pub(crate) const ZWNJ: u32 = 0x200C;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_sorted() {
        for w in SCRIPT_RANGES.windows(2) {
            assert!(w[0].1 < w[1].0);
        }
        for w in data::MARKS.windows(2) {
            assert!(w[0].1 < w[1].0);
        }
        for w in data::DECOMPOSITIONS.windows(2) {
            assert!(w[0].0 < w[1].0);
        }
        for w in data::COMPOSITIONS.windows(2) {
            assert!((w[0].0, w[0].1) < (w[1].0, w[1].1));
        }
        for w in IGNORABLE_RANGES.windows(2) {
            assert!(w[0].1 < w[1].0);
        }
    }

    #[test]
    fn properties() {
        assert_eq!(detect_script("123 Hello"), Script::Latin);
        assert_eq!(detect_script("Привет"), Script::Cyrillic);
        assert_eq!(detect_script("日本"), Script::Han);
        assert_eq!(detect_script("123"), Script::Other);
        assert!(is_mark(0x0301));
        assert!(!is_mark(u32::from('a')));
        assert_eq!(decompose(0xE9), Some((0x65, 0x301)));
        assert_eq!(compose(0x65, 0x301), Some(0xE9));
        assert_eq!(decompose(0xD4DB), Some((0xD4CC, 0x11B6)));
        assert_eq!(compose(0xD4CC, 0x11B6), Some(0xD4DB));
        assert_eq!(compose(0x1111, 0x1171), Some(0xD4CC));
        assert_eq!(combining_class(0x0323), 220);
        assert!(is_default_ignorable(0x200B));
        assert!(!is_default_ignorable(0x20));
    }
}
