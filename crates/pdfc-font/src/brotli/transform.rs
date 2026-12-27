//! The static dictionary and its word transforms (RFC 7932 section 8 and
//! appendices A and B).

use super::tables::TRANSFORMS;

/// The static dictionary of RFC 7932 appendix A.
///
/// RFC 7932: Copyright (c) 2016 IETF Trust and the persons identified as
/// the document authors. All rights reserved. Code Components extracted
/// from the RFC are available under the Simplified BSD License.
static DICTIONARY: &[u8; 122_784] = include_bytes!("dictionary.bin");

/// log2 of the number of dictionary words of each length (0 for lengths
/// without words).
const SIZE_BITS: [u8; 25] = [
    0, 0, 0, 0, 10, 10, 11, 11, 10, 10, 10, 10, 10, 9, 9, 8, 7, 7, 8, 7, 7, 6, 6, 5, 5,
];

/// Offset of the words of each length in [`DICTIONARY`].
const OFFSETS: [u32; 26] = {
    let mut t = [0u32; 26];
    let mut len = 0;
    while len < 25 {
        let words = if SIZE_BITS[len] == 0 {
            0
        } else {
            1u32 << SIZE_BITS[len]
        };
        t[len + 1] = t[len] + words * len as u32;
        len += 1;
    }
    t
};

const _: () = assert!(OFFSETS[25] as usize == DICTIONARY.len());

/// How a transform changes the dictionary word.
#[derive(Clone, Copy, Debug)]
pub(super) enum Kind {
    Identity,
    /// Drops the last `n` bytes.
    OmitLast(u8),
    /// Drops the first `n` bytes.
    OmitFirst(u8),
    /// Upper-cases the first character.
    UppercaseFirst,
    /// Upper-cases every character.
    UppercaseAll,
}

/// One word transform: `prefix + kind(word) + suffix`.
#[derive(Clone, Copy, Debug)]
pub(super) struct Transform {
    pub(super) prefix: &'static [u8],
    pub(super) kind: Kind,
    pub(super) suffix: &'static [u8],
}

/// Appends dictionary word `word_id` of `len` bytes (4 to 24), transformed,
/// to `out`. Returns `None` when the reference is invalid.
pub(super) fn append_word(len: usize, word_id: usize, out: &mut Vec<u8>) -> Option<()> {
    let size_bits = *SIZE_BITS.get(len)?;
    if size_bits == 0 {
        return None;
    }
    let index = word_id & ((1 << size_bits) - 1);
    let transform = TRANSFORMS.get(word_id >> size_bits)?;
    let start = OFFSETS[len] as usize + index * len;
    let word = &DICTIONARY[start..start + len];
    out.extend_from_slice(transform.prefix);
    match transform.kind {
        Kind::Identity => out.extend_from_slice(word),
        Kind::OmitLast(n) => out.extend_from_slice(&word[..len.saturating_sub(usize::from(n))]),
        Kind::OmitFirst(n) => out.extend_from_slice(&word[usize::from(n).min(len)..]),
        Kind::UppercaseFirst | Kind::UppercaseAll => {
            // Upper-casing may touch up to two bytes past a character that
            // ends the word; work on a padded copy.
            let mut buf = [0u8; 24 + 2];
            buf[..len].copy_from_slice(word);
            let mut at = 0;
            while at < len {
                at += uppercase(&mut buf[at..]);
                if matches!(transform.kind, Kind::UppercaseFirst) {
                    break;
                }
            }
            out.extend_from_slice(&buf[..len]);
        }
    }
    out.extend_from_slice(transform.suffix);
    Some(())
}

/// The upper-casing step of RFC 7932 section 8 on the character at the
/// start of `p` (which has at least three bytes); returns its length.
fn uppercase(p: &mut [u8]) -> usize {
    if p[0] < 0xC0 {
        if p[0].is_ascii_lowercase() {
            p[0] ^= 32;
        }
        1
    } else if p[0] < 0xE0 {
        p[1] ^= 32;
        2
    } else {
        p[2] ^= 5;
        3
    }
}
