//! Glyph names to Unicode: the Adobe Glyph List and the algorithm of the
//! AGL Specification ("Unicode values from glyph names").

use crate::tables::agl::{
    AGL_NAME_ENDS, AGL_NAMES, AGL_SEQUENCES, AGL_VALUES, ZAPF_NAME_ENDS, ZAPF_NAMES,
    ZAPF_SEQUENCES, ZAPF_VALUES,
};

/// Which glyph list resolves names that are not `uniXXXX` or `uXXXX`
/// forms.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GlyphList {
    /// The Adobe Glyph List (every font except `ZapfDingbats`).
    Agl,
    /// The ITC Zapf Dingbats glyph list (`a1` to `a191`), then the AGL.
    ZapfDingbats,
}

/// Longest glyph name accepted, in bytes; longer names map to nothing
/// (the AGL Specification and font formats limit names far below this).
pub const GLYPH_NAME_BYTES_MAX: usize = 1024;

/// Components of a glyph name mapped at most (each `_` adds one).
const COMPONENTS_MAX: usize = 64;

/// One sorted name table.
struct NameTable {
    names: &'static str,
    ends: &'static [u16],
    values: &'static [u32],
    sequences: &'static [u16],
}

const AGL: NameTable = NameTable {
    names: AGL_NAMES,
    ends: &AGL_NAME_ENDS,
    values: &AGL_VALUES,
    sequences: &AGL_SEQUENCES,
};
const ZAPF: NameTable = NameTable {
    names: ZAPF_NAMES,
    ends: &ZAPF_NAME_ENDS,
    values: &ZAPF_VALUES,
    sequences: &ZAPF_SEQUENCES,
};

/// Packed values at or above this index `sequences`.
const SEQUENCE_FLAG: u32 = 0x8000_0000;

impl NameTable {
    fn name(&self, index: usize) -> &'static str {
        let start = if index == 0 {
            0
        } else {
            usize::from(self.ends[index - 1])
        };
        self.names
            .get(start..usize::from(self.ends[index]))
            .unwrap_or("")
    }

    fn find(&self, name: &str) -> Option<usize> {
        let mut low = 0;
        let mut high = self.ends.len();
        // Binary search: the range halves every pass.
        while low < high {
            let mid = low + (high - low) / 2;
            match self.name(mid).as_bytes().cmp(name.as_bytes()) {
                core::cmp::Ordering::Less => low = mid + 1,
                core::cmp::Ordering::Greater => high = mid,
                core::cmp::Ordering::Equal => return Some(mid),
            }
        }
        None
    }

    /// Appends the value of entry `index` to `out`.
    fn push_value(&self, index: usize, out: &mut String) {
        let value = self.values[index];
        if value < SEQUENCE_FLAG {
            out.extend(char::from_u32(value));
            return;
        }
        let start = ((value >> 8) & 0xFFFF) as usize;
        let len = (value & 0xFF) as usize;
        let units = self.sequences.get(start..start + len).unwrap_or(&[]);
        out.extend(
            units
                .iter()
                .filter_map(|&unit| char::from_u32(u32::from(unit))),
        );
    }
}

/// The Unicode value of a single glyph name in the Adobe Glyph List itself
/// (no suffix stripping, ligature splitting or `uniXXXX` forms), when it
/// is one character.
#[must_use]
pub fn agl_char(name: &str) -> Option<char> {
    let index = AGL.find(name)?;
    let value = AGL.values[index];
    if value < SEQUENCE_FLAG {
        char::from_u32(value)
    } else {
        None
    }
}

/// Maps a glyph name to Unicode following the AGL Specification and appends
/// the result to `out`: the part from the first period on is dropped, the
/// rest is split at underscores, and each component is looked up in the
/// glyph list or parsed as `uniXXXX[XXXX...]` (groups of four upper-case
/// hexadecimal digits, no surrogates) or `uXXXX` to `uXXXXXX` (a scalar
/// value). Components that match nothing contribute nothing. Returns
/// whether anything was appended.
pub fn glyph_name_to_unicode(name: &str, list: GlyphList, out: &mut String) -> bool {
    if name.len() > GLYPH_NAME_BYTES_MAX {
        return false;
    }
    let base = name.split('.').next().unwrap_or("");
    let before = out.len();
    for component in base.split('_').take(COMPONENTS_MAX) {
        push_component(component, list, out);
    }
    out.len() > before
}

/// The single character a glyph name maps to under
/// [`glyph_name_to_unicode`], or `None` when it maps to nothing or to
/// several characters.
#[must_use]
pub fn glyph_name_to_char(name: &str, list: GlyphList) -> Option<char> {
    let mut text = String::new();
    glyph_name_to_unicode(name, list, &mut text);
    let mut chars = text.chars();
    let first = chars.next()?;
    chars.next().is_none().then_some(first)
}

fn push_component(component: &str, list: GlyphList, out: &mut String) {
    if component.is_empty() {
        return;
    }
    if list == GlyphList::ZapfDingbats
        && let Some(index) = ZAPF.find(component)
    {
        ZAPF.push_value(index, out);
        return;
    }
    if let Some(index) = AGL.find(component) {
        AGL.push_value(index, out);
        return;
    }
    if let Some(digits) = component.strip_prefix("uni") {
        push_uni(digits, out);
    } else if let Some(digits) = component.strip_prefix('u')
        && (4..=6).contains(&digits.len())
        && let Some(c) = parse_upper_hex(digits).and_then(char::from_u32)
    {
        out.push(c);
    }
}

/// `uni` followed by groups of four digits: all groups must be valid
/// non-surrogate BMP values, or the component maps to nothing.
fn push_uni(digits: &str, out: &mut String) {
    if digits.is_empty() || !digits.len().is_multiple_of(4) {
        return;
    }
    let mut chars = Vec::with_capacity(digits.len() / 4);
    for group in digits.as_bytes().as_chunks::<4>().0 {
        let Some(c) = core::str::from_utf8(group)
            .ok()
            .and_then(parse_upper_hex)
            .and_then(char::from_u32)
        else {
            return;
        };
        chars.push(c);
    }
    out.extend(chars);
}

/// Parses upper-case hexadecimal digits (`0-9`, `A-F`) of at most 8 digits.
fn parse_upper_hex(digits: &str) -> Option<u32> {
    if digits.is_empty() || digits.len() > 8 {
        return None;
    }
    let mut value = 0u32;
    for byte in digits.bytes() {
        let digit = match byte {
            b'0'..=b'9' => byte - b'0',
            b'A'..=b'F' => byte - b'A' + 10,
            _ => return None,
        };
        value = (value << 4) | u32::from(digit);
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(name: &str, list: GlyphList) -> String {
        let mut out = String::new();
        glyph_name_to_unicode(name, list, &mut out);
        out
    }

    #[test]
    fn follows_the_agl_specification_examples() {
        assert_eq!(
            map("Lcommaaccent_uni20AC0308_u1040C.alternate", GlyphList::Agl),
            "\u{13B}\u{20AC}\u{308}\u{1040C}"
        );
        assert_eq!(map("A", GlyphList::Agl), "A");
        assert_eq!(map("a1", GlyphList::ZapfDingbats), "\u{2701}");
        assert_eq!(map("a1", GlyphList::Agl), "");
        assert_eq!(map("uni20ac", GlyphList::Agl), "");
        assert_eq!(map("uniD800", GlyphList::Agl), "");
        assert_eq!(map("u110000", GlyphList::Agl), "");
        assert_eq!(map("f_f_i", GlyphList::Agl), "ffi");
        assert_eq!(map(".notdef", GlyphList::Agl), "");
        assert_eq!(map("dalethatafpatah", GlyphList::Agl), "\u{5D3}\u{5B2}");
        assert_eq!(agl_char("Euro"), Some('\u{20AC}'));
        assert_eq!(glyph_name_to_char("fi", GlyphList::Agl), Some('\u{FB01}'));
        assert_eq!(glyph_name_to_char("f_i", GlyphList::Agl), None);
    }

    #[test]
    fn every_table_entry_is_found_by_its_own_name() {
        for table in [&AGL, &ZAPF] {
            for index in 0..table.ends.len() {
                assert_eq!(table.find(table.name(index)), Some(index));
            }
        }
    }
}
