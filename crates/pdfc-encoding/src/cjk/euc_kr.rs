//! EUC-KR (the Standard's index EUC-KR: KS X 1001 with the Unified Hangul
//! Code extension, i.e. Windows code page 949).

use super::{index_code_point, index_pointer};
use crate::ascii::ascii_prefix_len;
use crate::driver::{self, Handler, Restore, Step};
use crate::sink::Sink;
use crate::tables::cjk::{EUC_KR_BY_CODE_POINT, EUC_KR_DECODE};

/// Code point of a lead and trail byte pair, if mapped.
#[inline(always)]
fn pair_code_point(lead: u8, trail: u8) -> Option<u16> {
    if !(0x41..=0xFE).contains(&trail) {
        return None;
    }
    let pointer = usize::from(lead - 0x81) * 190 + usize::from(trail - 0x41);
    index_code_point(&EUC_KR_DECODE, pointer)
}

/// EUC-KR decoder state: the pending lead byte (0 when none).
#[derive(Clone, Debug, Default)]
pub(crate) struct EucKrDecoder {
    lead: u8,
}

impl Handler for EucKrDecoder {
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
            if let Some(code_point) = pair_code_point(lead, byte) {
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

impl EucKrDecoder {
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
                if let Some(code_point) = pair_code_point(byte, trail) {
                    out.push_bmp(code_point);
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

/// Writes the EUC-KR bytes of a non-ASCII code point; `false` if unmappable.
pub(crate) fn euc_kr_encode(code_point: u32, out: &mut Vec<u8>) -> bool {
    let Some(pointer) = index_pointer(&EUC_KR_DECODE, &EUC_KR_BY_CODE_POINT, code_point) else {
        return false;
    };
    out.extend_from_slice(&[(pointer / 190 + 0x81) as u8, (pointer % 190 + 0x41) as u8]);
    true
}
