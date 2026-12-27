//! Big5 (the Standard's index Big5: Big5 with the Hong Kong Supplementary
//! Character Set and other common extensions).

use crate::ascii::ascii_prefix_len;
use crate::driver::{self, Handler, Restore, Step};
use crate::sink::Sink;
use crate::tables::cjk::{BIG5_ASTRAL, BIG5_BY_CODE_POINT, BIG5_DECODE};

/// Pointers that decode to two code points.
const PAIRS: [(usize, char, char); 4] = [
    (1133, '\u{CA}', '\u{304}'),
    (1135, '\u{CA}', '\u{30C}'),
    (1164, '\u{EA}', '\u{304}'),
    (1166, '\u{EA}', '\u{30C}'),
];

/// Pointers below this are the Hong Kong extensions the encoder skips.
const ENCODER_POINTER_MIN: usize = (0xA1 - 0x81) * 157;

/// Full code point of a Big5 pointer (0 when unmapped).
#[inline(always)]
fn code_point_of(pointer: usize) -> u32 {
    let low = u32::from(BIG5_DECODE.get(pointer).copied().unwrap_or(0));
    if low == 0 {
        return 0;
    }
    let astral = (BIG5_ASTRAL[pointer / 64] >> (pointer % 64)) & 1;
    low | ((astral as u32) << 17)
}

/// Writes the code point(s) of a lead and trail byte pair; `false` if the
/// pair is unmapped.
#[inline(always)]
fn push_pair<S: Sink>(lead: u8, trail: u8, out: &mut S) -> bool {
    let offset = if trail < 0x7F { 0x40 } else { 0x62 };
    if !((0x40..=0x7E).contains(&trail) || (0xA1..=0xFE).contains(&trail)) {
        return false;
    }
    let pointer = usize::from(lead - 0x81) * 157 + usize::from(trail - offset);
    let code_point = code_point_of(pointer);
    if code_point > 0xFFFF {
        out.push_char(char::from_u32(code_point).unwrap_or(char::REPLACEMENT_CHARACTER));
        return true;
    }
    if code_point != 0 {
        out.push_bmp(code_point as u16);
        return true;
    }
    if let Some(&(_, first, second)) = PAIRS.iter().find(|&&(p, _, _)| p == pointer) {
        out.push_char(first);
        out.push_char(second);
        return true;
    }
    false
}

/// Big5 decoder state: the pending lead byte (0 when none).
#[derive(Clone, Debug, Default)]
pub(crate) struct Big5Decoder {
    lead: u8,
}

impl Handler for Big5Decoder {
    fn step<S: Sink>(&mut self, byte: Option<u8>, out: &mut S, restore: &mut Restore) -> Step {
        let Some(byte) = byte else {
            if self.lead != 0 {
                self.lead = 0;
                return Step::Error;
            }
            return Step::Finished;
        };
        if self.lead != 0 {
            let lead = core::mem::take(&mut self.lead);
            if push_pair(lead, byte, out) {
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
            0x81..=0xFE => {
                self.lead = byte;
                Step::Continue
            }
            _ => Step::Error,
        }
    }

    fn is_idle(&self) -> bool {
        self.lead == 0
    }
}

impl Big5Decoder {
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
            } else if (0x81..=0xFE).contains(&byte) && pos + 1 < src.len() {
                let trail = src[pos + 1];
                if push_pair(byte, trail, out) {
                    pos += 2;
                } else {
                    out.push_replacement();
                    errors = true;
                    pos += if trail < 0x80 { 1 } else { 2 };
                }
            } else {
                let (next, error) = driver::drive(self, src, pos, out, true);
                pos = next;
                errors |= error;
            }
        }
        if last {
            errors |= driver::finish(self, out);
        }
        errors
    }
}

/// Writes the Big5 bytes of a non-ASCII code point; `false` if unmappable.
pub(crate) fn big5_encode(code_point: u32, out: &mut Vec<u8>) -> bool {
    let found = BIG5_BY_CODE_POINT
        .binary_search_by_key(&code_point, |&pointer| code_point_of(usize::from(pointer)));
    let Ok(found) = found else {
        return false;
    };
    let pointer = usize::from(BIG5_BY_CODE_POINT[found]);
    debug_assert!(pointer >= ENCODER_POINTER_MIN);
    let trail = pointer % 157;
    let offset = if trail < 0x3F { 0x40 } else { 0x62 };
    out.extend_from_slice(&[(pointer / 157 + 0x81) as u8, (trail + offset) as u8]);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sink::bmp_char;

    #[test]
    fn encoder_table_is_sorted_by_code_point() {
        let code_points: Vec<u32> = BIG5_BY_CODE_POINT
            .iter()
            .map(|&p| code_point_of(usize::from(p)))
            .collect();
        assert!(code_points.windows(2).all(|w| w[0] < w[1]));
        assert!(
            BIG5_BY_CODE_POINT
                .iter()
                .all(|&p| usize::from(p) >= ENCODER_POINTER_MIN)
        );
        assert_eq!(bmp_char(0x5341), '十');
    }
}
