//! `SASLprep` (RFC 4013): preparing a password so that the same password
//! typed on different systems gives the same bytes.
//!
//! PDF 2.0 prepares the passwords of AES-256 encryption this way before
//! they are converted to UTF-8 (ISO 32000-2 §7.6.4.3.2). `SASLprep` is a
//! profile of stringprep (RFC 3454), which is defined on Unicode 3.2, and
//! so are the tables used here:
//!
//! 1. **Map**: non-ASCII spaces become U+0020, and characters "commonly
//!    mapped to nothing" (soft hyphen, zero-width joiners, ...) are removed.
//! 2. **Normalize**: Unicode normalization form KC.
//! 3. **Prohibit**: control characters, private use, non-characters,
//!    surrogates and the other classes of RFC 4013 §2.3 are errors.
//! 4. **Bidirectional check**: a string with right-to-left characters must
//!    start and end with one and hold no left-to-right characters.
//! 5. **Unassigned code points** are errors in a password that is being
//!    set ([`saslprep_stored`]) and pass in one that is being tried
//!    ([`saslprep_query`]).
//!
//! Printable ASCII is unchanged by every step and returns without touching
//! a table.

use std::borrow::Cow;
use std::fmt;

use crate::tables::saslprep as tables;

/// Longest input accepted, in bytes. A PDF password uses at most 127 bytes
/// of the prepared text.
pub const SASLPREP_INPUT_BYTES_MAX: usize = 1024;

/// Hangul syllables are composed and decomposed by rule (Unicode §3.12).
const S_BASE: u32 = 0xAC00;
const L_BASE: u32 = 0x1100;
const V_BASE: u32 = 0x1161;
const T_BASE: u32 = 0x11A7;
const L_COUNT: u32 = 19;
const V_COUNT: u32 = 21;
const T_COUNT: u32 = 28;
const S_COUNT: u32 = L_COUNT * V_COUNT * T_COUNT;

/// Why a string cannot be prepared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaslprepError {
    /// The input is longer than [`SASLPREP_INPUT_BYTES_MAX`].
    TooLong,
    /// A character that RFC 4013 prohibits, such as a control character.
    Prohibited(char),
    /// A code point that Unicode 3.2 does not assign, in a stored string.
    Unassigned(char),
    /// Right-to-left and left-to-right characters are mixed, or a string
    /// with right-to-left characters does not start and end with one.
    Bidirectional,
}

impl fmt::Display for SaslprepError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong => write!(f, "longer than {SASLPREP_INPUT_BYTES_MAX} bytes"),
            Self::Prohibited(c) => write!(f, "prohibited character U+{:04X}", u32::from(*c)),
            Self::Unassigned(c) => write!(f, "unassigned code point U+{:04X}", u32::from(*c)),
            Self::Bidirectional => f.write_str("mixed text directions"),
        }
    }
}

impl std::error::Error for SaslprepError {}

/// Prepares a password that is being tried against a stored one. Unassigned
/// code points pass, as RFC 3454 §7 prescribes for queries.
///
/// # Errors
/// See [`SaslprepError`]; never [`SaslprepError::Unassigned`].
///
/// # Examples
/// ```
/// use pdfc_encoding::saslprep_query;
/// // A soft hyphen is removed; the Roman numeral nine becomes "IX".
/// assert_eq!(saslprep_query("I\u{AD}X").unwrap(), "IX");
/// assert_eq!(saslprep_query("\u{2168}").unwrap(), "IX");
/// assert!(saslprep_query("bell\u{7}").is_err());
/// ```
pub fn saslprep_query(text: &str) -> Result<Cow<'_, str>, SaslprepError> {
    prepare(text, true)
}

/// Prepares a password that is being set. Unassigned code points are
/// errors, as RFC 3454 §7 prescribes for stored strings.
///
/// # Errors
/// See [`SaslprepError`].
pub fn saslprep_stored(text: &str) -> Result<Cow<'_, str>, SaslprepError> {
    prepare(text, false)
}

fn prepare(text: &str, allow_unassigned: bool) -> Result<Cow<'_, str>, SaslprepError> {
    if text.len() > SASLPREP_INPUT_BYTES_MAX {
        return Err(SaslprepError::TooLong);
    }
    if text.bytes().all(|b| (0x20..0x7F).contains(&b)) {
        return Ok(Cow::Borrowed(text));
    }
    // Most other passwords are letters that nothing changes: accented
    // Latin, Greek, Cyrillic, CJK. A string of only those is its own
    // prepared form, which one table lookup per character shows.
    let plain = |c: char| {
        let code = u32::from(c);
        (0x20..0x7F).contains(&code) || in_ranges(&tables::PLAIN, code)
    };
    if text.chars().all(plain) {
        return Ok(Cow::Borrowed(text));
    }
    // Map, then decompose. One character decomposes into at most 18.
    let mut decomposed: Vec<(char, u8)> = Vec::with_capacity(text.len());
    for c in text.chars() {
        let code = u32::from(c);
        if in_ranges(&tables::MAP_TO_NOTHING, code) {
            continue;
        }
        let c = if in_ranges(&tables::NON_ASCII_SPACES, code) {
            ' '
        } else {
            c
        };
        decompose(c, &mut decomposed);
    }
    canonical_order(&mut decomposed);
    let normalized = compose(&decomposed);
    for c in normalized.chars() {
        if in_ranges(&tables::PROHIBITED, u32::from(c)) {
            return Err(SaslprepError::Prohibited(c));
        }
    }
    if !allow_unassigned
        && let Some(c) = normalized
            .chars()
            .find(|&c| in_ranges(&tables::UNASSIGNED, u32::from(c)))
    {
        return Err(SaslprepError::Unassigned(c));
    }
    check_directions(&normalized)?;
    Ok(Cow::Owned(normalized))
}

/// RFC 3454 §6.
fn check_directions(text: &str) -> Result<(), SaslprepError> {
    let right_to_left = |c: char| in_ranges(&tables::RANDAL_CAT, u32::from(c));
    if !text.chars().any(right_to_left) {
        return Ok(());
    }
    let ends = text.chars().next().is_some_and(right_to_left)
        && text.chars().next_back().is_some_and(right_to_left);
    if !ends
        || text
            .chars()
            .any(|c| in_ranges(&tables::L_CAT, u32::from(c)))
    {
        return Err(SaslprepError::Bidirectional);
    }
    Ok(())
}

/// Whether `code` lies in one of the ascending, disjoint `ranges`.
fn in_ranges(ranges: &[(u32, u32)], code: u32) -> bool {
    let index = ranges.partition_point(|&(_, end)| end < code);
    ranges.get(index).is_some_and(|&(start, _)| start <= code)
}

fn combining_class(c: char) -> u8 {
    let code = u32::from(c);
    let classes = &tables::COMBINING_CLASSES;
    let index = classes.partition_point(|&(_, end, _)| end < code);
    match classes.get(index) {
        Some(&(start, _, class)) if start <= code => class,
        _ => 0,
    }
}

/// Appends the full compatibility decomposition of `c`.
fn decompose(c: char, out: &mut Vec<(char, u8)>) {
    let code = u32::from(c);
    if code < 0xA0 {
        out.push((c, 0));
        return;
    }
    if (S_BASE..S_BASE + S_COUNT).contains(&code) {
        let index = code - S_BASE;
        let parts = [
            L_BASE + index / (V_COUNT * T_COUNT),
            V_BASE + index % (V_COUNT * T_COUNT) / T_COUNT,
            T_BASE + index % T_COUNT,
        ];
        let count = if index.is_multiple_of(T_COUNT) { 2 } else { 3 };
        // Conjoining jamo are valid scalar values with class 0.
        out.extend(
            parts[..count]
                .iter()
                .filter_map(|&part| char::from_u32(part))
                .map(|part| (part, 0)),
        );
        return;
    }
    let Ok(index) = tables::NFKD_KEYS.binary_search(&code) else {
        out.push((c, combining_class(c)));
        return;
    };
    let units = &tables::NFKD_UNITS
        [usize::from(tables::NFKD_OFFSETS[index])..usize::from(tables::NFKD_OFFSETS[index + 1])];
    // The table holds well-formed UTF-16.
    out.extend(
        char::decode_utf16(units.iter().copied())
            .flatten()
            .map(|part| (part, combining_class(part))),
    );
}

/// Sorts every run of combining marks by class, keeping the order of
/// marks of the same class (Unicode §3.11, D109).
fn canonical_order(chars: &mut [(char, u8)]) {
    let mut start = 0;
    while start < chars.len() {
        if chars[start].1 == 0 {
            start += 1;
            continue;
        }
        let run = chars[start..]
            .iter()
            .position(|&(_, class)| class == 0)
            .unwrap_or(chars.len() - start);
        chars[start..start + run].sort_by_key(|&(_, class)| class);
        start += run;
    }
}

/// The primary composite of `first` and `second`, if there is one.
fn composite(first: char, second: char) -> Option<char> {
    let (a, b) = (u32::from(first), u32::from(second));
    if (L_BASE..L_BASE + L_COUNT).contains(&a) && (V_BASE..V_BASE + V_COUNT).contains(&b) {
        return char::from_u32(S_BASE + ((a - L_BASE) * V_COUNT + (b - V_BASE)) * T_COUNT);
    }
    if (S_BASE..S_BASE + S_COUNT).contains(&a)
        && (a - S_BASE).is_multiple_of(T_COUNT)
        && (T_BASE + 1..T_BASE + T_COUNT).contains(&b)
    {
        return char::from_u32(a + (b - T_BASE));
    }
    let key = (u64::from(a) << 21) | u64::from(b);
    let index = tables::COMPOSITIONS
        .binary_search_by_key(&key, |&(key, _)| key)
        .ok()?;
    char::from_u32(tables::COMPOSITIONS[index].1)
}

/// Canonical composition (Unicode §3.11, D117) of text in canonical order.
fn compose(chars: &[(char, u8)]) -> String {
    let mut out: Vec<char> = Vec::with_capacity(chars.len());
    let mut starter: Option<usize> = None;
    // Class of the last character kept after the starter; `None` right
    // after the starter itself.
    let mut last_class: Option<u8> = None;
    for &(c, class) in chars {
        if let Some(position) = starter {
            let blocked = last_class.is_some_and(|last| last >= class);
            if !blocked && let Some(joined) = composite(out[position], c) {
                out[position] = joined;
                continue;
            }
        }
        if class == 0 {
            starter = Some(out.len());
            last_class = None;
        } else {
            last_class = Some(class);
        }
        out.push(c);
    }
    out.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc_4013_examples() {
        assert_eq!(saslprep_stored("I\u{AD}X").as_deref(), Ok("IX"));
        assert_eq!(saslprep_stored("user").as_deref(), Ok("user"));
        assert_eq!(saslprep_stored("USER").as_deref(), Ok("USER"));
        assert_eq!(saslprep_stored("\u{AA}").as_deref(), Ok("a"));
        assert_eq!(saslprep_stored("\u{2168}").as_deref(), Ok("IX"));
        assert_eq!(
            saslprep_stored("\u{7}"),
            Err(SaslprepError::Prohibited('\u{7}'))
        );
        assert_eq!(
            saslprep_stored("\u{627}\u{31}"),
            Err(SaslprepError::Bidirectional)
        );
    }

    #[test]
    fn ascii_is_borrowed_and_limits_hold() {
        assert!(matches!(saslprep_query("plain text"), Ok(Cow::Borrowed(_))));
        assert_eq!(saslprep_query("").as_deref(), Ok(""));
        let limit = "x".repeat(SASLPREP_INPUT_BYTES_MAX);
        assert!(saslprep_query(&limit).is_ok());
        assert_eq!(
            saslprep_query(&format!("{limit}x")),
            Err(SaslprepError::TooLong)
        );
        // Unassigned in Unicode 3.2: fine in a query, an error when stored.
        assert_eq!(saslprep_query("\u{221}").as_deref(), Ok("\u{221}"));
        assert_eq!(
            saslprep_stored("\u{221}"),
            Err(SaslprepError::Unassigned('\u{221}'))
        );
    }

    #[test]
    fn normalization_composes_and_orders() {
        // Combining marks are reordered by class, then composed.
        assert_eq!(
            saslprep_query("q\u{307}\u{323}").as_deref(),
            Ok("q\u{323}\u{307}")
        );
        assert_eq!(saslprep_query("A\u{30A}").as_deref(), Ok("\u{C5}"));
        assert_eq!(saslprep_query("\u{212B}").as_deref(), Ok("\u{C5}"));
        assert_eq!(
            saslprep_query("\u{1100}\u{1161}\u{11A8}").as_deref(),
            Ok("\u{AC01}")
        );
        assert_eq!(saslprep_query("\u{FB01}").as_deref(), Ok("fi"));
        assert_eq!(
            saslprep_query("pass\u{3000}word").as_deref(),
            Ok("pass word")
        );
    }
}
