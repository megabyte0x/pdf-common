//! The unicharset: the list of characters (as UTF-8 strings) that a model
//! can produce, one per line after a count line.
//!
//! Each line starts with the character, followed by a space and property
//! fields this crate does not need. The space character is written as the
//! word `NULL`.

use crate::OcrError;

/// Longest character string accepted, in bytes (a "character" can be a
/// ligature or a grapheme cluster).
const UNICHAR_BYTES_MAX: usize = 64;

/// The characters of a model, indexed by unichar id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Unicharset {
    chars: Vec<String>,
}

impl Unicharset {
    /// Parses the text form, accepting at most `size_max` characters.
    pub(crate) fn parse(data: &[u8], size_max: u32) -> Result<Self, OcrError> {
        let text =
            std::str::from_utf8(data).map_err(|_| OcrError::Invalid("unicharset is not UTF-8"))?;
        let mut lines = text.lines();
        let count_line = lines.next().ok_or(OcrError::Truncated("unicharset"))?;
        let count: u32 = count_line
            .trim()
            .parse()
            .map_err(|_| OcrError::Invalid("unicharset count"))?;
        OcrError::check_limit("unicharset size", u64::from(count), u64::from(size_max))?;
        if count == 0 {
            return Err(OcrError::Invalid("empty unicharset"));
        }
        let mut chars = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let line = lines.next().ok_or(OcrError::Truncated("unicharset"))?;
            let token = line.split(' ').next().unwrap_or("");
            if token.is_empty() || token.len() > UNICHAR_BYTES_MAX {
                return Err(OcrError::Invalid("unicharset entry"));
            }
            let text = if token == "NULL" { " " } else { token };
            chars.push(text.to_owned());
        }
        Ok(Self { chars })
    }

    /// Number of characters.
    pub(crate) fn len(&self) -> usize {
        self.chars.len()
    }

    /// The text of character `id`.
    pub(crate) fn text(&self, id: usize) -> &str {
        &self.chars[id]
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::panic
)]
mod tests {
    use super::*;

    #[test]
    fn parses_entries_and_space() {
        let data = b"3\nNULL 0 Common 0\nJoined 7 0,255 Latin\na 3 1,2 Latin 11 0 1 a\t# a\n";
        let u = Unicharset::parse(data, 10).expect("valid");
        assert_eq!(u.len(), 3);
        assert_eq!(u.text(0), " ");
        assert_eq!(u.text(1), "Joined");
        assert_eq!(u.text(2), "a");
    }

    #[test]
    fn rejects_bad_sets() {
        assert!(Unicharset::parse(b"", 10).is_err());
        assert!(Unicharset::parse(b"x\n", 10).is_err());
        assert!(Unicharset::parse(b"0\n", 10).is_err());
        assert!(Unicharset::parse(b"3\na 1\n", 10).is_err());
        assert!(Unicharset::parse(b"99\n", 10).is_err());
        assert!(Unicharset::parse(b"1\n\n", 10).is_err());
        assert!(Unicharset::parse(&[b'1', b'\n', 0xFF], 10).is_err());
    }
}
