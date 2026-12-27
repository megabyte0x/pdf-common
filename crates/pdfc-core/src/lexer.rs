//! Byte classes and low-level token helpers (ISO 32000-1 §7.2).

/// White-space characters: NUL, TAB, LF, FF, CR and SPACE.
#[inline]
#[must_use]
pub(crate) const fn is_whitespace(byte: u8) -> bool {
    matches!(byte, b'\0' | b'\t' | b'\n' | b'\x0C' | b'\r' | b' ')
}

/// Delimiter characters.
#[inline]
#[must_use]
pub(crate) const fn is_delimiter(byte: u8) -> bool {
    matches!(
        byte,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

/// Regular characters: anything that is neither white space nor a delimiter.
#[inline]
#[must_use]
pub(crate) const fn is_regular(byte: u8) -> bool {
    !is_whitespace(byte) && !is_delimiter(byte)
}

/// Skips white space and comments starting at `pos`.
#[must_use]
pub(crate) fn skip_whitespace(data: &[u8], mut pos: usize) -> usize {
    while let Some(&byte) = data.get(pos) {
        if is_whitespace(byte) {
            pos += 1;
        } else if byte == b'%' {
            while let Some(&c) = data.get(pos) {
                if c == b'\n' || c == b'\r' {
                    break;
                }
                pos += 1;
            }
        } else {
            break;
        }
    }
    pos
}

/// `true` when `data[pos..]` starts with `keyword` followed by a
/// non-regular byte or the end of the data.
#[must_use]
pub(crate) fn has_keyword(data: &[u8], pos: usize, keyword: &[u8]) -> bool {
    // Keywords are a few bytes long: a byte loop beats a `memcmp` call,
    // which `starts_with` makes for a slice of unknown length.
    data.get(pos..).is_some_and(|rest| {
        rest.len() >= keyword.len()
            && rest.iter().zip(keyword).all(|(a, b)| a == b)
            && rest.get(keyword.len()).is_none_or(|&b| !is_regular(b))
    })
}

/// Reads an unsigned decimal integer at `pos` (no sign, no white space).
/// Returns the value and the position after it.
#[must_use]
pub(crate) fn read_unsigned(data: &[u8], pos: usize) -> Option<(u64, usize)> {
    let mut end = pos;
    let mut value: u64 = 0;
    while let Some(&byte) = data.get(end) {
        if !byte.is_ascii_digit() {
            break;
        }
        value = value.checked_mul(10)?.checked_add(u64::from(byte - b'0'))?;
        end += 1;
    }
    (end > pos).then_some((value, end))
}

/// Finds the first occurrence of `needle` in `haystack` at or after `from`.
#[must_use]
pub(crate) fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    let (&first, rest) = needle.split_first()?;
    let mut pos = from;
    while let Some(window) = haystack.get(pos..) {
        let offset = window.iter().position(|&b| b == first)?;
        let candidate = pos + offset;
        if haystack
            .get(candidate + 1..)
            .is_some_and(|tail| tail.starts_with(rest))
        {
            return Some(candidate);
        }
        pos = candidate + 1;
    }
    None
}

/// Finds the last occurrence of `needle` lying entirely before byte `before`.
#[must_use]
pub(crate) fn rfind(haystack: &[u8], needle: &[u8], before: usize) -> Option<usize> {
    let end = before.min(haystack.len());
    let limit = end.checked_sub(needle.len())?;
    (0..=limit)
        .rev()
        .find(|&start| haystack.get(start..start + needle.len()) == Some(needle))
}
