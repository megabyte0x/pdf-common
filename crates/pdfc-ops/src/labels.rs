//! Page labels (ISO 32000-2 §12.4.2): the numbering a viewer shows, such
//! as `i, ii, iii, 1, 2, A-1`.

use pdfc_core::{Dictionary, Document, Object};

use crate::doc::catalog_id;
use crate::error::{OpsResult, invalid};
use crate::nametree::{build_number_tree, read_number_tree};
use crate::text::{TextStringForm, decode_text, form_for, text_object_as};

/// The numbering style of a label range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LabelStyle {
    /// No number: the label is the prefix alone.
    None,
    /// 1, 2, 3.
    Decimal,
    /// I, II, III.
    RomanUpper,
    /// i, ii, iii.
    RomanLower,
    /// A to Z, then AA to ZZ, AAA ...
    LettersUpper,
    /// a to z, then aa to zz ...
    LettersLower,
}

impl LabelStyle {
    const fn name(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Decimal => Some("D"),
            Self::RomanUpper => Some("R"),
            Self::RomanLower => Some("r"),
            Self::LettersUpper => Some("A"),
            Self::LettersLower => Some("a"),
        }
    }

    fn from_name(name: &[u8]) -> Self {
        match name {
            b"D" => Self::Decimal,
            b"R" => Self::RomanUpper,
            b"r" => Self::RomanLower,
            b"A" => Self::LettersUpper,
            b"a" => Self::LettersLower,
            _ => Self::None,
        }
    }
}

/// A label range: from page `start_page` on (until the next range).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageLabelRange {
    /// First page of the range (0-based).
    pub start_page: usize,
    /// Numbering style.
    pub style: LabelStyle,
    /// Text put before the number.
    pub prefix: String,
    /// The number of the first page of the range (at least 1).
    pub first_number: u32,
}

impl PageLabelRange {
    /// A decimal range starting at 1.
    #[must_use]
    pub fn decimal(start_page: usize) -> Self {
        Self {
            start_page,
            style: LabelStyle::Decimal,
            prefix: String::new(),
            first_number: 1,
        }
    }

    /// The label of the page `offset` pages after the range's start.
    #[must_use]
    pub fn label(&self, offset: usize) -> String {
        let number = u64::from(self.first_number).saturating_add(offset as u64);
        let mut out = self.prefix.clone();
        match self.style {
            LabelStyle::None => {}
            LabelStyle::Decimal => out.push_str(&number.to_string()),
            LabelStyle::RomanUpper => out.push_str(&roman(number)),
            LabelStyle::RomanLower => out.push_str(&roman(number).to_lowercase()),
            LabelStyle::LettersUpper => out.push_str(&letters(number, b'A')),
            LabelStyle::LettersLower => out.push_str(&letters(number, b'a')),
        }
        out
    }
}

/// Upper-case Roman numeral; values above 4999 repeat `M`, capped so the
/// result stays short.
fn roman(number: u64) -> String {
    const TABLE: [(u64, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut value = number.min(100_000);
    let mut out = String::new();
    for (unit, text) in TABLE {
        while value >= unit {
            out.push_str(text);
            value -= unit;
        }
    }
    out
}

/// `A..Z`, then `AA..ZZ`, ... (the letter repeats; ISO 32000-2 Table 159).
fn letters(number: u64, base: u8) -> String {
    if number == 0 {
        return String::new();
    }
    let index = (number - 1) % 26;
    let repeat = ((number - 1) / 26 + 1).min(1000) as usize;
    char::from(base + index as u8).to_string().repeat(repeat)
}

/// Reads the label ranges, sorted by start page. A document without
/// labels yields an empty list.
#[must_use]
pub fn read_page_labels(document: &Document<'_>) -> Vec<PageLabelRange> {
    let Ok(catalog) = document.catalog() else {
        return Vec::new();
    };
    let Ok(tree) = catalog.get(b"PageLabels") else {
        return Vec::new();
    };
    read_number_tree(document, tree)
        .into_iter()
        .filter_map(|(start, value)| {
            let start_page = usize::try_from(start).ok()?;
            let dict = document.dereference(&value).as_dict().ok()?;
            let style = dict
                .get(b"S")
                .and_then(Object::as_name)
                .map_or(LabelStyle::None, LabelStyle::from_name);
            let prefix = dict
                .get(b"P")
                .map(|o| document.dereference(o))
                .and_then(Object::as_str)
                .map(decode_text)
                .unwrap_or_default();
            let first_number = dict
                .get(b"St")
                .and_then(Object::as_i64)
                .ok()
                .and_then(|n| u32::try_from(n).ok())
                .filter(|&n| n >= 1)
                .unwrap_or(1);
            Some(PageLabelRange {
                start_page,
                style,
                prefix,
                first_number,
            })
        })
        .collect()
}

/// Replaces the page labels (an empty list removes them). When the first
/// range does not start at page 0, a decimal range from 1 is added there,
/// as the standard requires a range for page 0.
///
/// # Errors
/// [`crate::OpsError::Invalid`] for a start page past the last page, a
/// first number of 0, or a document without a catalog.
pub fn write_page_labels(document: &mut Document<'_>, ranges: &[PageLabelRange]) -> OpsResult<()> {
    let page_count = document.page_ids().len();
    let catalog = catalog_id(document)?;
    let form = form_for(document);
    if ranges
        .iter()
        .any(|r| r.start_page >= page_count.max(1) || r.first_number == 0)
    {
        return Err(invalid(
            "page label range starts past the last page or at number 0",
        ));
    }
    let dict = document
        .get_dictionary_mut(catalog)
        .map_err(|_| invalid("the catalog is not a dictionary"))?;
    if ranges.is_empty() {
        dict.remove(b"PageLabels");
        return Ok(());
    }
    let mut entries: Vec<(i64, Object<'static>)> = ranges
        .iter()
        .map(|range| {
            (
                range.start_page as i64,
                label_dictionary(range, form).into(),
            )
        })
        .collect();
    if !ranges.iter().any(|r| r.start_page == 0) {
        entries.push((
            0,
            label_dictionary(&PageLabelRange::decimal(0), form).into(),
        ));
    }
    dict.set("PageLabels", build_number_tree(entries));
    Ok(())
}

fn label_dictionary(range: &PageLabelRange, form: TextStringForm) -> Dictionary<'static> {
    let mut dict = Dictionary::with_capacity(3);
    if let Some(style) = range.style.name() {
        dict.set("S", Object::name(style));
    }
    if !range.prefix.is_empty() {
        dict.set("P", text_object_as(&range.prefix, form));
    }
    if range.first_number != 1 {
        dict.set("St", i64::from(range.first_number));
    }
    dict
}

/// The label of every page: from the label ranges when present, else
/// `1, 2, 3, ...`.
#[must_use]
pub fn page_labels(document: &Document<'_>) -> Vec<String> {
    let count = document.page_ids().len();
    let ranges = read_page_labels(document);
    (0..count)
        .map(|page| {
            ranges
                .iter()
                .rev()
                .find(|range| range.start_page <= page)
                .map_or_else(
                    || (page + 1).to_string(),
                    |range| range.label(page - range.start_page),
                )
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn numbering_styles() {
        assert_eq!(roman(1994), "MCMXCIV");
        assert_eq!(letters(1, b'A'), "A");
        assert_eq!(letters(27, b'a'), "aa");
        assert_eq!(letters(53, b'A'), "AAA");
        let range = PageLabelRange {
            start_page: 0,
            style: LabelStyle::RomanLower,
            prefix: "p-".into(),
            first_number: 4,
        };
        assert_eq!(range.label(0), "p-iv");
        assert_eq!(range.label(5), "p-ix");
        let none = PageLabelRange {
            style: LabelStyle::None,
            ..range
        };
        assert_eq!(none.label(3), "p-");
    }
}
