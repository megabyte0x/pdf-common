//! UTF-16BE and UTF-16LE: the Standard's shared UTF-16 decoder (unpaired
//! surrogates and a dangling odd byte become U+FFFD), and UTF-16 encoding
//! for callers that need UTF-16 bytes (the Standard itself never encodes to
//! UTF-16).

use crate::driver::{self, Handler, Restore, Step};
use crate::sink::Sink;

/// Code units converted per batch on the fast path.
const BATCH_UNITS: usize = 32;

/// State of the shared UTF-16 decoder.
#[derive(Clone, Debug)]
pub(crate) struct Utf16Decoder {
    big_endian: bool,
    leading_byte: Option<u8>,
    leading_surrogate: Option<u16>,
}

impl Utf16Decoder {
    pub(crate) fn new(big_endian: bool) -> Self {
        Self {
            big_endian,
            leading_byte: None,
            leading_surrogate: None,
        }
    }

    #[inline(always)]
    fn unit(&self, first: u8, second: u8) -> u16 {
        if self.big_endian {
            u16::from_be_bytes([first, second])
        } else {
            u16::from_le_bytes([first, second])
        }
    }

    /// Decodes `src`; returns whether an error was replaced.
    pub(crate) fn decode<S: Sink>(&mut self, src: &[u8], out: &mut S, last: bool) -> bool {
        out.reserve(src.len() / 2 * 3 + 4);
        let mut errors = false;
        let mut pos = 0;
        for _ in 0..=src.len() {
            if !self.is_idle() {
                let (next, error) = driver::drive(self, src, pos, out, true);
                pos = next;
                errors |= error;
            }
            debug_assert!(pos >= src.len() || self.is_idle());
            if pos >= src.len() {
                break;
            }
            let (next, stop) = self.fast(src, pos, out);
            pos = next;
            if !stop {
                break;
            }
            // A surrogate needs the handler: feed it the code unit at `pos`.
            let (next, error) = driver::drive(self, src, pos, out, true);
            // The handler took at least the two bytes of that unit, or
            // stopped holding it at the end of `src`.
            debug_assert!(next > pos);
            pos = next;
            errors |= error;
        }
        if last {
            errors |= driver::finish(self, out);
        }
        errors
    }

    /// Converts whole code units from `pos` while they are not surrogates.
    /// Returns the position reached and whether it stopped at a surrogate
    /// (otherwise it stopped at the end of `src`, possibly before an odd
    /// final byte, which the caller leaves to the handler).
    fn fast<S: Sink>(&mut self, src: &[u8], mut pos: usize, out: &mut S) -> (usize, bool) {
        debug_assert!(self.is_idle());
        let mut ascii = [0u8; BATCH_UNITS];
        while pos + 2 <= src.len() {
            // Batch of ASCII code units, written as one run.
            let mut count = 0;
            while count < BATCH_UNITS && pos + 2 <= src.len() {
                let unit = self.unit(src[pos], src[pos + 1]);
                if unit >= 0x80 {
                    break;
                }
                ascii[count] = unit as u8;
                count += 1;
                pos += 2;
            }
            if count > 0 {
                out.push_ascii(&ascii[..count]);
                continue;
            }
            let unit = self.unit(src[pos], src[pos + 1]);
            if (0xD800..=0xDFFF).contains(&unit) {
                if unit <= 0xDBFF && pos + 4 <= src.len() {
                    let trail = self.unit(src[pos + 2], src[pos + 3]);
                    if (0xDC00..=0xDFFF).contains(&trail) {
                        let scalar = 0x10000
                            + ((u32::from(unit) - 0xD800) << 10)
                            + (u32::from(trail) - 0xDC00);
                        out.push_char(
                            char::from_u32(scalar).unwrap_or(char::REPLACEMENT_CHARACTER),
                        );
                        pos += 4;
                        continue;
                    }
                }
                return (pos, true);
            }
            out.push_bmp(unit);
            pos += 2;
        }
        if pos < src.len() {
            // Odd trailing byte: the handler holds it as the leading byte.
            let (next, _) = driver::drive(self, src, pos, out, false);
            return (next, false);
        }
        (pos, false)
    }
}

impl Handler for Utf16Decoder {
    fn step<S: Sink>(&mut self, byte: Option<u8>, out: &mut S, restore: &mut Restore) -> Step {
        let Some(byte) = byte else {
            if self.leading_byte.is_some() || self.leading_surrogate.is_some() {
                self.leading_byte = None;
                self.leading_surrogate = None;
                return Step::Error;
            }
            return Step::Finished;
        };
        let Some(leading_byte) = self.leading_byte.take() else {
            self.leading_byte = Some(byte);
            return Step::Continue;
        };
        let unit = self.unit(leading_byte, byte);
        if let Some(leading) = self.leading_surrogate.take() {
            if (0xDC00..=0xDFFF).contains(&unit) {
                let scalar =
                    0x10000 + ((u32::from(leading) - 0xD800) << 10) + (u32::from(unit) - 0xDC00);
                out.push_char(char::from_u32(scalar).unwrap_or(char::REPLACEMENT_CHARACTER));
                return Step::Continue;
            }
            restore.set(&[leading_byte, byte]);
            return Step::Error;
        }
        if (0xD800..=0xDBFF).contains(&unit) {
            self.leading_surrogate = Some(unit);
            return Step::Continue;
        }
        if (0xDC00..=0xDFFF).contains(&unit) {
            return Step::Error;
        }
        out.push_bmp(unit);
        Step::Continue
    }

    fn is_idle(&self) -> bool {
        self.leading_byte.is_none() && self.leading_surrogate.is_none()
    }
}

/// Appends `text` encoded as UTF-16BE (no byte order mark) to `dst`.
pub fn encode_utf16be(text: &str, dst: &mut Vec<u8>) {
    dst.reserve(text.len() * 2);
    for unit in text.encode_utf16() {
        dst.extend_from_slice(&unit.to_be_bytes());
    }
}

/// Appends `text` encoded as UTF-16LE (no byte order mark) to `dst`.
pub fn encode_utf16le(text: &str, dst: &mut Vec<u8>) {
    dst.reserve(text.len() * 2);
    for unit in text.encode_utf16() {
        dst.extend_from_slice(&unit.to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(bytes: &[u8], big_endian: bool) -> (String, bool) {
        let mut out = String::new();
        let errors = Utf16Decoder::new(big_endian).decode(bytes, &mut out, true);
        (out, errors)
    }

    #[test]
    fn decodes_pairs_and_replaces_unpaired_surrogates() {
        assert_eq!(decode(b"\x00a\x00b", true), ("ab".into(), false));
        assert_eq!(decode(b"a\x00b\x00", false), ("ab".into(), false));
        assert_eq!(
            decode(b"\xD8\x3D\xDE\x00", true),
            ("\u{1F600}".into(), false)
        );
        assert_eq!(decode(b"\xD8\x3D\x00a", true), ("\u{FFFD}a".into(), true));
        assert_eq!(decode(b"\xDE\x00\x00a", true), ("\u{FFFD}a".into(), true));
        assert_eq!(decode(b"\x00a\x00", true), ("a\u{FFFD}".into(), true));
        assert_eq!(decode(b"\xD8\x3D", true), ("\u{FFFD}".into(), true));
        assert_eq!(
            decode(b"\xD8\x3D\xD8\x3D\xDE\x00", true),
            ("\u{FFFD}\u{1F600}".into(), true)
        );
    }

    #[test]
    fn split_input_decodes_like_whole_input() {
        let mut input = Vec::new();
        encode_utf16be("aé\u{1F600}日", &mut input);
        input.extend_from_slice(b"\xD8\x00\x00x\xDC\x00\x00");
        let whole = decode(&input, true);
        for split in 0..=input.len() {
            let mut decoder = Utf16Decoder::new(true);
            let mut out = String::new();
            let mut errors = decoder.decode(&input[..split], &mut out, false);
            errors |= decoder.decode(&input[split..], &mut out, true);
            assert_eq!((out, errors), whole.clone(), "split {split}");
        }
    }
}
