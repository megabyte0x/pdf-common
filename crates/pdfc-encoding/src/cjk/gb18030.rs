//! gb18030 and GBK (the Standard's index gb18030, index gb18030 ranges and
//! the GB18030-2022 encoder side table).

use crate::ascii::ascii_prefix_len;
use crate::driver::{self, Handler, Restore, Step};
use crate::sink::Sink;
use crate::tables::cjk::{GB18030_BY_CODE_POINT, GB18030_DECODE, GB18030_RANGES};

use super::index_pointer;

/// Encoder-only mappings of Private Use code points (GB18030-2005
/// compatibility), as two-byte sequences.
const ENCODER_SIDE_TABLE: [(u32, [u8; 2]); 18] = [
    (0xE78D, [0xA6, 0xD9]),
    (0xE78E, [0xA6, 0xDA]),
    (0xE78F, [0xA6, 0xDB]),
    (0xE790, [0xA6, 0xDC]),
    (0xE791, [0xA6, 0xDD]),
    (0xE792, [0xA6, 0xDE]),
    (0xE793, [0xA6, 0xDF]),
    (0xE794, [0xA6, 0xEC]),
    (0xE795, [0xA6, 0xED]),
    (0xE796, [0xA6, 0xF3]),
    (0xE81E, [0xFE, 0x59]),
    (0xE826, [0xFE, 0x61]),
    (0xE82B, [0xFE, 0x66]),
    (0xE82C, [0xFE, 0x67]),
    (0xE832, [0xFE, 0x6D]),
    (0xE843, [0xFE, 0x7E]),
    (0xE854, [0xFE, 0x90]),
    (0xE864, [0xFE, 0xA0]),
];

/// Four-byte pointers per first byte, second byte and third byte.
const FIRST_STRIDE: u32 = 10 * 126 * 10;
const SECOND_STRIDE: u32 = 10 * 126;
const THIRD_STRIDE: u32 = 10;

/// The Standard's *index gb18030 ranges code point*.
fn ranges_code_point(pointer: u32) -> Option<u32> {
    if (pointer > 39419 && pointer < 189_000) || pointer > 1_237_575 {
        return None;
    }
    if pointer == 7457 {
        return Some(0xE7C7);
    }
    let after = GB18030_RANGES.partition_point(|&(start, _)| start <= pointer);
    let (start, code_point) = GB18030_RANGES[after.checked_sub(1)?];
    Some(code_point + pointer - start)
}

/// The Standard's *index gb18030 ranges pointer*.
fn ranges_pointer(code_point: u32) -> u32 {
    if code_point == 0xE7C7 {
        return 7457;
    }
    let after = GB18030_RANGES.partition_point(|&(_, start)| start <= code_point);
    // The first range starts at U+0080 and callers pass non-ASCII values.
    let (pointer, start) = GB18030_RANGES[after.saturating_sub(1)];
    pointer + code_point - start
}

/// Code point of a four-byte sequence (bytes already range-checked).
fn four_byte_code_point(first: u8, second: u8, third: u8, fourth: u8) -> Option<u32> {
    let pointer = u32::from(first - 0x81) * FIRST_STRIDE
        + u32::from(second - 0x30) * SECOND_STRIDE
        + u32::from(third - 0x81) * THIRD_STRIDE
        + u32::from(fourth - 0x30);
    ranges_code_point(pointer)
}

/// Code point of a two-byte sequence, if both bytes are valid.
#[inline(always)]
pub(super) const fn two_byte_code_point(lead: u8, trail: u8) -> Option<u16> {
    let offset = if trail < 0x7F { 0x40 } else { 0x41 };
    if !matches!(lead, 0x81..=0xfe) || !matches!(trail, 0x40..=0x7e | 0x80..=0xfe) {
        return None;
    }
    let pointer = (lead - 0x81) as usize * 190 + (trail - offset) as usize;
    Some(GB18030_DECODE[pointer])
}

/// gb18030 decoder state (the same decoder serves GBK).
#[derive(Clone, Debug, Default)]
pub(crate) struct Gb18030Decoder {
    first: u8,
    second: u8,
    third: u8,
}

impl Handler for Gb18030Decoder {
    fn step<S: Sink>(&mut self, byte: Option<u8>, out: &mut S, restore: &mut Restore) -> Step {
        let Some(byte) = byte else {
            if self.is_idle() {
                return Step::Finished;
            }
            *self = Self::default();
            return Step::Error;
        };
        if self.third != 0 {
            let (first, second, third) = (self.first, self.second, self.third);
            *self = Self::default();
            if !(0x30..=0x39).contains(&byte) {
                restore.set(&[second, third, byte]);
                return Step::Error;
            }
            return match four_byte_code_point(first, second, third, byte) {
                Some(code_point) => {
                    out.push_char(
                        char::from_u32(code_point).unwrap_or(char::REPLACEMENT_CHARACTER),
                    );
                    Step::Continue
                }
                None => Step::Error,
            };
        }
        if self.second != 0 {
            if (0x81..=0xFE).contains(&byte) {
                self.third = byte;
                return Step::Continue;
            }
            restore.set(&[self.second, byte]);
            *self = Self::default();
            return Step::Error;
        }
        if self.first != 0 {
            if (0x30..=0x39).contains(&byte) {
                self.second = byte;
                return Step::Continue;
            }
            let lead = core::mem::take(&mut self.first);
            if let Some(code_point) = two_byte_code_point(lead, byte) {
                out.push_bmp(code_point);
                return Step::Continue;
            }
            if byte < 0x80 {
                restore.set(&[byte]);
            }
            return Step::Error;
        }
        match byte {
            0x00..=0x7F => {
                out.push_ascii(&[byte]);
                Step::Continue
            }
            0x80 => {
                out.push_bmp(0x20AC);
                Step::Continue
            }
            0x81..=0xFE => {
                self.first = byte;
                Step::Continue
            }
            0xFF => Step::Error,
        }
    }

    fn is_idle(&self) -> bool {
        self.first == 0 && self.second == 0 && self.third == 0
    }
}

impl Gb18030Decoder {
    /// Decodes `src`; returns whether an error was replaced.
    pub(crate) fn decode<S: Sink>(&mut self, src: &[u8], out: &mut S, last: bool) -> bool {
        out.reserve(src.len() + src.len() / 2);
        let (mut pos, mut errors) = driver::resume(self, src, out);
        while pos < src.len() {
            let byte = src[pos];
            if byte < 0x80 {
                let run = ascii_prefix_len(&src[pos..]);
                out.push_ascii(&src[pos..pos + run]);
                pos += run;
                continue;
            }
            if (0x81..=0xFE).contains(&byte) && pos + 1 < src.len() {
                let trail = src[pos + 1];
                if !(0x30..=0x39).contains(&trail) {
                    if let Some(code_point) = two_byte_code_point(byte, trail) {
                        out.push_bmp(code_point);
                        pos += 2;
                    } else {
                        out.push_replacement();
                        errors = true;
                        pos += if trail < 0x80 { 1 } else { 2 };
                    }
                    continue;
                }
                if pos + 3 < src.len()
                    && (0x81..=0xFE).contains(&src[pos + 2])
                    && (0x30..=0x39).contains(&src[pos + 3])
                {
                    if let Some(code_point) =
                        four_byte_code_point(byte, trail, src[pos + 2], src[pos + 3])
                    {
                        out.push_char(
                            char::from_u32(code_point).unwrap_or(char::REPLACEMENT_CHARACTER),
                        );
                    } else {
                        out.push_replacement();
                        errors = true;
                    }
                    pos += 4;
                    continue;
                }
            }
            let (next, error) = driver::drive(self, src, pos, out, true);
            pos = next;
            errors |= error;
        }
        if last {
            errors |= driver::finish(self, out);
        }
        errors
    }
}

/// Writes the gb18030 (or, with `gbk`, GBK) bytes of a non-ASCII code
/// point; `false` if unmappable.
pub(crate) fn gb18030_encode(code_point: u32, gbk: bool, out: &mut Vec<u8>) -> bool {
    if code_point == 0xE5E5 {
        return false;
    }
    if gbk && code_point == 0x20AC {
        out.push(0x80);
        return true;
    }
    if let Some(&(_, bytes)) = ENCODER_SIDE_TABLE.iter().find(|&&(cp, _)| cp == code_point) {
        out.extend_from_slice(&bytes);
        return true;
    }
    if let Some(pointer) = index_pointer(&GB18030_DECODE, &GB18030_BY_CODE_POINT, code_point) {
        let trail = pointer % 190;
        let offset = if trail < 0x3F { 0x40 } else { 0x41 };
        out.extend_from_slice(&[(pointer / 190 + 0x81) as u8, (trail + offset) as u8]);
        return true;
    }
    if gbk {
        return false;
    }
    let mut pointer = ranges_pointer(code_point);
    let first = pointer / FIRST_STRIDE;
    pointer %= FIRST_STRIDE;
    let second = pointer / SECOND_STRIDE;
    pointer %= SECOND_STRIDE;
    let third = pointer / THIRD_STRIDE;
    let fourth = pointer % THIRD_STRIDE;
    debug_assert!(first <= 0xFE - 0x81);
    out.extend_from_slice(&[
        (first + 0x81) as u8,
        (second + 0x30) as u8,
        (third + 0x81) as u8,
        (fourth + 0x30) as u8,
    ]);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_byte_round_trip_for_astral_and_bmp() {
        for code_point in [0x80, 0xA5, 0x10000, 0x10_FFFF, 0xE7C7, 0xFFFF] {
            let mut bytes = Vec::new();
            assert!(gb18030_encode(code_point, false, &mut bytes));
            if bytes.len() == 4 {
                let decoded = four_byte_code_point(bytes[0], bytes[1], bytes[2], bytes[3]);
                assert_eq!(decoded, Some(code_point), "{code_point:X}");
            }
        }
        assert_eq!(ranges_code_point(39420), None);
        assert_eq!(ranges_code_point(1_237_576), None);
        assert!(!gb18030_encode(0x10000, true, &mut Vec::new()));
    }
}
