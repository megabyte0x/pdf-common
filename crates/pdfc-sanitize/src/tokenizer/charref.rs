//! Character references (section 13.2.5.72 onwards).

use super::Tokenizer;
use crate::entity_table::ENTITIES;

/// Longest entity name in the table, `;` included.
const ENTITY_NAME_BYTES_MAX: usize = 32;

/// Code points 0x80 to 0x9F that numeric references map through
/// windows-1252 (section 13.2.5.80); 0 marks "no replacement".
const C1_REPLACEMENTS: [u32; 32] = [
    0x20AC, 0, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039,
    0x0152, 0, 0x017D, 0, 0, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC,
    0x2122, 0x0161, 0x203A, 0x0153, 0, 0x017E, 0x0178,
];

/// Looks up an entity name (without `&`) in the generated table.
pub(crate) fn lookup_entity(name: &str) -> Option<(char, char)> {
    ENTITIES
        .binary_search_by(|(entry, _, _)| entry.as_bytes().cmp(name.as_bytes()))
        .ok()
        .map(|index| (ENTITIES[index].1, ENTITIES[index].2))
}

/// The character a numeric reference produces.
pub(crate) fn numeric_reference_char(value: u32) -> char {
    match value {
        0 => '\u{FFFD}',
        0x80..=0x9F => {
            let mapped = C1_REPLACEMENTS[(value - 0x80) as usize];
            let code = if mapped == 0 { value } else { mapped };
            char::from_u32(code).unwrap_or('\u{FFFD}')
        }
        // Surrogates and values past U+10FFFF are not characters.
        _ => char::from_u32(value).unwrap_or('\u{FFFD}'),
    }
}

impl Tokenizer<'_> {
    /// Called just after a `&`. Returns the text to append and advances
    /// past the reference, or returns `None` (nothing consumed) when the
    /// `&` is literal.
    pub(super) fn char_ref(&mut self, in_attr: bool) -> Option<String> {
        match self.peek()? {
            b'#' => self.numeric_char_ref(),
            byte if byte.is_ascii_alphanumeric() => self.named_char_ref(in_attr),
            _ => None,
        }
    }

    fn numeric_char_ref(&mut self) -> Option<String> {
        debug_assert_eq!(self.peek(), Some(b'#'));
        let hex = matches!(self.peek_at(1), Some(b'x' | b'X'));
        let digits_start = self.pos + if hex { 2 } else { 1 };
        let radix: u32 = if hex { 16 } else { 10 };
        let mut index = digits_start;
        let mut value: u32 = 0;
        while let Some(&byte) = self.bytes.get(index) {
            let Some(digit) = char::from(byte).to_digit(radix) else {
                break;
            };
            // Saturate past the largest code point; the result is U+FFFD.
            value = value
                .saturating_mul(radix)
                .saturating_add(digit)
                .min(0x11_0000);
            index += 1;
        }
        if index == digits_start {
            return None;
        }
        if self.bytes.get(index) == Some(&b';') {
            index += 1;
        }
        self.pos = index;
        Some(numeric_reference_char(value).to_string())
    }

    fn named_char_ref(&mut self, in_attr: bool) -> Option<String> {
        let start = self.pos;
        let mut end = start;
        while end < self.bytes.len() && self.bytes[end].is_ascii_alphanumeric() {
            end += 1;
        }
        let run = self.slice(start, end);
        if self.bytes.get(end) == Some(&b';') && run.len() < ENTITY_NAME_BYTES_MAX {
            let with_semicolon = self.slice(start, end + 1);
            if let Some(points) = lookup_entity(with_semicolon) {
                self.pos = end + 1;
                return Some(entity_text(points));
            }
        }
        // Legacy names without `;`: the longest prefix of the run.
        let longest = run.len().min(ENTITY_NAME_BYTES_MAX);
        for length in (1..=longest).rev() {
            let Some(points) = lookup_entity(&run[..length]) else {
                continue;
            };
            let after = self.bytes.get(start + length).copied();
            let historical = matches!(after, Some(b) if b == b'=' || b.is_ascii_alphanumeric());
            self.pos = start + length;
            if in_attr && historical {
                return Some(format!("&{}", &run[..length]));
            }
            return Some(entity_text(points));
        }
        None
    }
}

fn entity_text((first, second): (char, char)) -> String {
    let mut text = String::with_capacity(8);
    text.push(first);
    if second != '\0' {
        text.push(second);
    }
    text
}
