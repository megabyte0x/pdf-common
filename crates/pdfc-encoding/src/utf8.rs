//! UTF-8: validation and the Standard's UTF-8 decoder (one U+FFFD per
//! maximal subpart of an ill-formed sequence, as the Unicode Standard's
//! "best practice for using U+FFFD" and the Encoding Standard require).

use crate::driver::{self, Handler, Restore, Step};
use crate::sink::Sink;

/// Classes of a UTF-8 lead byte: number of continuation bytes, and the
/// allowed range of the first continuation byte.
#[derive(Clone, Copy)]
struct Lead {
    continuation_bytes: u8,
    lower: u8,
    upper: u8,
}

const INVALID_LEAD: Lead = Lead {
    continuation_bytes: 0,
    lower: 0,
    upper: 0,
};

/// The UTF-8 lead table for bytes 0x80..=0xFF (ASCII never gets here).
const LEADS: [Lead; 128] = build_leads();

const fn build_leads() -> [Lead; 128] {
    let mut table = [INVALID_LEAD; 128];
    let mut byte = 0xC2usize;
    while byte <= 0xF4 {
        let (continuation_bytes, lower, upper) = match byte {
            0xC2..=0xDF => (1, 0x80, 0xBF),
            0xE0 => (2, 0xA0, 0xBF),
            0xED => (2, 0x80, 0x9F),
            0xE1..=0xEF => (2, 0x80, 0xBF),
            0xF0 => (3, 0x90, 0xBF),
            0xF4 => (3, 0x80, 0x8F),
            _ => (3, 0x80, 0xBF),
        };
        table[byte - 0x80] = Lead {
            continuation_bytes,
            lower,
            upper,
        };
        byte += 1;
    }
    table
}

/// Length of the longest prefix of `bytes` that is well-formed UTF-8.
///
/// This is the position of the first error; when the input ends inside a
/// sequence, it is the start of that sequence. On x86-64 with AVX2 or `AArch64` with NEON a
/// vector kernel checks 64 bytes per step.
#[inline]
#[must_use]
pub fn utf8_valid_up_to(bytes: &[u8]) -> usize {
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    if let Some(valid) = crate::simd::valid_up_to(bytes) {
        return valid;
    }
    valid_up_to_portable(bytes)
}

/// Portable validator: the standard library's, which skips ASCII a word at
/// a time.
pub(crate) fn valid_up_to_portable(bytes: &[u8]) -> usize {
    match core::str::from_utf8(bytes) {
        Ok(_) => bytes.len(),
        Err(error) => error.valid_up_to(),
    }
}

/// State of the Standard's UTF-8 decoder.
#[derive(Clone, Debug)]
pub(crate) struct Utf8Decoder {
    code_point: u32,
    bytes_seen: u8,
    bytes_needed: u8,
    lower: u8,
    upper: u8,
}

impl Default for Utf8Decoder {
    fn default() -> Self {
        Self {
            code_point: 0,
            bytes_seen: 0,
            bytes_needed: 0,
            lower: 0x80,
            upper: 0xBF,
        }
    }
}

impl Handler for Utf8Decoder {
    fn step<S: Sink>(&mut self, byte: Option<u8>, out: &mut S, restore: &mut Restore) -> Step {
        let Some(byte) = byte else {
            if self.bytes_needed != 0 {
                *self = Self::default();
                return Step::Error;
            }
            return Step::Finished;
        };
        if self.bytes_needed == 0 {
            if byte < 0x80 {
                out.push_ascii(&[byte]);
                return Step::Continue;
            }
            let lead = LEADS[usize::from(byte - 0x80)];
            if lead.continuation_bytes == 0 {
                return Step::Error;
            }
            self.bytes_needed = lead.continuation_bytes;
            self.lower = lead.lower;
            self.upper = lead.upper;
            self.code_point = u32::from(byte) & (0x7F >> (lead.continuation_bytes + 1));
            return Step::Continue;
        }
        if byte < self.lower || byte > self.upper {
            *self = Self::default();
            restore.set(&[byte]);
            return Step::Error;
        }
        self.lower = 0x80;
        self.upper = 0xBF;
        self.code_point = (self.code_point << 6) | u32::from(byte & 0x3F);
        self.bytes_seen += 1;
        if self.bytes_seen != self.bytes_needed {
            return Step::Continue;
        }
        let code_point = self.code_point;
        *self = Self::default();
        out.push_char(char::from_u32(code_point).unwrap_or(char::REPLACEMENT_CHARACTER));
        Step::Continue
    }

    fn is_idle(&self) -> bool {
        self.bytes_needed == 0
    }
}

/// Output that can take the longest valid UTF-8 prefix of some bytes.
pub(crate) trait Utf8Sink: Sink {
    /// Appends the longest well-formed prefix of `bytes`; returns its length.
    fn push_valid_prefix(&mut self, bytes: &[u8]) -> usize;
}

impl Utf8Sink for String {
    fn push_valid_prefix(&mut self, bytes: &[u8]) -> usize {
        // The standard library's validator is the only safe way to obtain a
        // `&str`, so it is used directly instead of validating twice.
        match bytes.utf8_chunks().next() {
            Some(chunk) => {
                self.push_str(chunk.valid());
                chunk.valid().len()
            }
            None => 0,
        }
    }
}

impl Utf8Sink for Vec<u8> {
    fn push_valid_prefix(&mut self, bytes: &[u8]) -> usize {
        let valid = utf8_valid_up_to(bytes);
        self.extend_from_slice(&bytes[..valid]);
        valid
    }
}

impl Utf8Decoder {
    /// Decodes `src`, continuing any sequence left open by the previous
    /// call. Returns whether an error was replaced.
    pub(crate) fn decode<S: Utf8Sink>(&mut self, src: &[u8], out: &mut S, last: bool) -> bool {
        out.reserve(src.len());
        let mut errors = false;
        let mut pos = 0;
        // Each pass either copies a valid run or lets the handler consume
        // at least one byte, so at most `src.len() + 1` passes.
        for _ in 0..=src.len() {
            if pos == src.len() {
                break;
            }
            if self.is_idle() {
                pos += out.push_valid_prefix(&src[pos..]);
                if pos == src.len() {
                    break;
                }
            }
            let (next, error) = driver::drive(self, src, pos, out, true);
            debug_assert!(next > pos);
            pos = next;
            errors |= error;
        }
        if last {
            errors |= driver::finish(self, out);
        }
        errors
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn lossy(bytes: &[u8]) -> (String, bool) {
        let mut out = String::new();
        let errors = Utf8Decoder::default().decode(bytes, &mut out, true);
        (out, errors)
    }

    #[test]
    fn matches_maximal_subpart_replacement() {
        let cases: &[&[u8]] = &[
            b"",
            b"abc",
            b"\xC3\xA9",
            b"\xC3",
            b"\xE2\x82",
            b"\xE2\x82\xAC\xF0\x9F\x98",
            b"\xED\xA0\x80",
            b"\xF4\x90\x80\x80",
            b"\xC0\xAF",
            b"\xE0\x80\xAF",
            b"\x80\xBF\xFE\xFF",
            b"\xF0\x9F\x98\x80x\xF1\x80",
            b"a\xE2\x82b\xE2",
        ];
        for &case in cases {
            let (ours, errors) = lossy(case);
            assert_eq!(ours, String::from_utf8_lossy(case), "{case:x?}");
            assert_eq!(errors, std::str::from_utf8(case).is_err());
            assert_eq!(
                utf8_valid_up_to(case),
                match std::str::from_utf8(case) {
                    Ok(_) => case.len(),
                    Err(e) => e.valid_up_to(),
                }
            );
        }
    }

    #[test]
    fn split_input_decodes_like_whole_input() {
        let text = "Grüße, 日本語 \u{1F600}!".as_bytes();
        let mut damaged = text.to_vec();
        damaged.insert(5, 0xFF);
        damaged.insert(12, 0xE3);
        for input in [text, damaged.as_slice()] {
            let whole = lossy(input);
            for split in 0..=input.len() {
                let mut decoder = Utf8Decoder::default();
                let mut out = Vec::new();
                let mut errors = decoder.decode(&input[..split], &mut out, false);
                errors |= decoder.decode(&input[split..], &mut out, true);
                assert_eq!(String::from_utf8(out).unwrap(), whole.0, "split {split}");
                assert_eq!(errors, whole.1);
            }
        }
    }
}
