//! EUC-JP, ISO-2022-JP and `Shift_JIS` (the Standard's index jis0208, index
//! jis0212 and index ISO-2022-JP katakana).

use super::{index_code_point, index_pointer};
use crate::ascii::ascii_prefix_len;
use crate::driver::{self, Handler, Restore, Step};
use crate::sink::Sink;
use crate::tables::cjk::{
    ISO_2022_JP_KATAKANA, JIS0208_BY_CODE_POINT, JIS0208_DECODE, JIS0212_DECODE,
    SHIFT_JIS_OVERRIDES,
};

/// First `Shift_JIS` pointer of the Windows end-user-defined area.
const EUDC_POINTER_FIRST: usize = 8836;
/// Last `Shift_JIS` pointer of the Windows end-user-defined area.
const EUDC_POINTER_LAST: usize = 10715;

/// Half-width katakana U+FF61..=U+FF9F start at this offset from the bytes.
const HALF_WIDTH_KATAKANA_FIRST: u16 = 0xFF61;

/// The Standard's *index pointer* in index jis0208 (first pointer).
fn jis0208_pointer(code_point: u32) -> Option<usize> {
    index_pointer(&JIS0208_DECODE, &JIS0208_BY_CODE_POINT, code_point)
}

/// The Standard's *index `Shift_JIS` pointer*.
fn shift_jis_pointer(code_point: u32) -> Option<usize> {
    let pointer = jis0208_pointer(code_point)?;
    if (8272..=8835).contains(&pointer) {
        let found = SHIFT_JIS_OVERRIDES
            .binary_search_by_key(&code_point, |&packed| packed >> 16)
            .ok()?;
        return Some((SHIFT_JIS_OVERRIDES[found] & 0xFFFF) as usize);
    }
    Some(pointer)
}

// ---------------------------------------------------------------- EUC-JP

/// EUC-JP decoder state.
#[derive(Clone, Debug, Default)]
pub(crate) struct EucJpDecoder {
    jis0212: bool,
    lead: u8,
}

/// Code point of a two-byte JIS X 0208 or JIS X 0212 pair.
#[inline(always)]
fn euc_jp_pair(lead: u8, trail: u8, jis0212: bool) -> Option<u16> {
    if !(0xA1..=0xFE).contains(&lead) || !(0xA1..=0xFE).contains(&trail) {
        return None;
    }
    let pointer = usize::from(lead - 0xA1) * 94 + usize::from(trail - 0xA1);
    index_code_point(
        if jis0212 {
            &JIS0212_DECODE
        } else {
            &JIS0208_DECODE
        },
        pointer,
    )
}

impl Handler for EucJpDecoder {
    fn step<S: Sink>(&mut self, byte: Option<u8>, out: &mut S, restore: &mut Restore) -> Step {
        let Some(byte) = byte else {
            if self.lead != 0 {
                self.lead = 0;
                self.jis0212 = false;
                return Step::Error;
            }
            return Step::Finished;
        };
        if self.lead == 0x8E && (0xA1..=0xDF).contains(&byte) {
            self.lead = 0;
            out.push_bmp(HALF_WIDTH_KATAKANA_FIRST - 0xA1 + u16::from(byte));
            return Step::Continue;
        }
        if self.lead == 0x8F && (0xA1..=0xFE).contains(&byte) {
            self.jis0212 = true;
            self.lead = byte;
            return Step::Continue;
        }
        if self.lead != 0 {
            let lead = core::mem::take(&mut self.lead);
            let jis0212 = core::mem::take(&mut self.jis0212);
            if let Some(code_point) = euc_jp_pair(lead, byte, jis0212) {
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
            0x8E | 0x8F | 0xA1..=0xFE => {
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

impl EucJpDecoder {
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
            } else if (0xA1..=0xFE).contains(&byte) && pos + 1 < src.len() {
                let trail = src[pos + 1];
                if let Some(code_point) = euc_jp_pair(byte, trail, false) {
                    out.push_bmp(code_point);
                    pos += 2;
                } else {
                    out.push_replacement();
                    errors = true;
                    pos += if trail < 0x80 { 1 } else { 2 };
                }
            } else if byte == 0x8E && pos + 1 < src.len() && (0xA1..=0xDF).contains(&src[pos + 1]) {
                out.push_bmp(HALF_WIDTH_KATAKANA_FIRST - 0xA1 + u16::from(src[pos + 1]));
                pos += 2;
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

/// Writes the EUC-JP bytes of a non-ASCII code point; `false` if unmappable.
pub(crate) fn euc_jp_encode(code_point: u32, out: &mut Vec<u8>) -> bool {
    match code_point {
        0xA5 => out.push(0x5C),
        0x203E => out.push(0x7E),
        0xFF61..=0xFF9F => out.extend_from_slice(&[0x8E, (code_point - 0xFF61 + 0xA1) as u8]),
        _ => {
            let code_point = if code_point == 0x2212 {
                0xFF0D
            } else {
                code_point
            };
            let Some(pointer) = jis0208_pointer(code_point) else {
                return false;
            };
            out.extend_from_slice(&[(pointer / 94 + 0xA1) as u8, (pointer % 94 + 0xA1) as u8]);
        }
    }
    true
}

// ------------------------------------------------------------- Shift_JIS

/// Code point of a `Shift_JIS` lead and trail byte pair, if mapped.
#[inline(always)]
pub(super) const fn shift_jis_pair(lead: u8, trail: u8) -> Option<u16> {
    let offset = if trail < 0x7F { 0x40 } else { 0x41 };
    let lead_offset = if lead < 0xA0 { 0x81 } else { 0xC1 };
    if !is_shift_jis_lead(lead) || !matches!(trail, 0x40..=0x7e | 0x80..=0xfc) {
        return None;
    }
    let pointer = (lead - lead_offset) as usize * 188 + (trail - offset) as usize;
    if pointer >= EUDC_POINTER_FIRST && pointer <= EUDC_POINTER_LAST {
        return Some((0xE000 - EUDC_POINTER_FIRST + pointer) as u16);
    }
    index_code_point(&JIS0208_DECODE, pointer)
}

/// Whether `byte` starts a two-byte `Shift_JIS` sequence.
#[inline(always)]
const fn is_shift_jis_lead(byte: u8) -> bool {
    matches!(byte, 0x81..=0x9f | 0xe0..=0xfc)
}

/// `Shift_JIS` decoder state: the pending lead byte (0 when none).
#[derive(Clone, Debug, Default)]
pub(crate) struct ShiftJisDecoder {
    lead: u8,
}

impl Handler for ShiftJisDecoder {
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
            if let Some(code_point) = shift_jis_pair(lead, byte) {
                out.push_bmp(code_point);
                return Step::Continue;
            }
            if byte < 0x80 {
                restore.set(&[byte]);
            }
            return Step::Error;
        }
        match byte {
            0x00..=0x80 => {
                out.push_bmp(u16::from(byte));
                Step::Continue
            }
            0xA1..=0xDF => {
                out.push_bmp(HALF_WIDTH_KATAKANA_FIRST - 0xA1 + u16::from(byte));
                Step::Continue
            }
            _ if is_shift_jis_lead(byte) => {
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

impl ShiftJisDecoder {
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
            } else if is_shift_jis_lead(byte) && pos + 1 < src.len() {
                let trail = src[pos + 1];
                if let Some(code_point) = shift_jis_pair(byte, trail) {
                    out.push_bmp(code_point);
                    pos += 2;
                } else {
                    out.push_replacement();
                    errors = true;
                    pos += if trail < 0x80 { 1 } else { 2 };
                }
            } else if (0xA1..=0xDF).contains(&byte) {
                out.push_bmp(HALF_WIDTH_KATAKANA_FIRST - 0xA1 + u16::from(byte));
                pos += 1;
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

/// Writes the `Shift_JIS` bytes of a non-ASCII code point; `false` if
/// unmappable.
pub(crate) fn shift_jis_encode(code_point: u32, out: &mut Vec<u8>) -> bool {
    match code_point {
        0x80 => out.push(0x80),
        0xA5 => out.push(0x5C),
        0x203E => out.push(0x7E),
        0xFF61..=0xFF9F => out.push((code_point - 0xFF61 + 0xA1) as u8),
        _ => {
            let code_point = if code_point == 0x2212 {
                0xFF0D
            } else {
                code_point
            };
            let Some(pointer) = shift_jis_pointer(code_point) else {
                return false;
            };
            let lead = pointer / 188;
            let lead_offset = if lead < 0x1F { 0x81 } else { 0xC1 };
            let trail = pointer % 188;
            let offset = if trail < 0x3F { 0x40 } else { 0x41 };
            out.extend_from_slice(&[(lead + lead_offset) as u8, (trail + offset) as u8]);
        }
    }
    true
}

// ----------------------------------------------------------- ISO-2022-JP

/// ISO-2022-JP decoder states.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum JpState {
    #[default]
    Ascii,
    Roman,
    Katakana,
    LeadByte,
    TrailByte,
    EscapeStart,
    Escape,
}

/// ISO-2022-JP decoder state.
#[derive(Clone, Debug, Default)]
pub(crate) struct Iso2022JpDecoder {
    state: JpState,
    output_state: JpState,
    lead: u8,
    output: bool,
}

impl Iso2022JpDecoder {
    fn step_text<S: Sink>(&mut self, byte: Option<u8>, out: &mut S) -> Step {
        let Some(byte) = byte else {
            if self.state == JpState::TrailByte {
                self.state = JpState::LeadByte;
                return Step::Error;
            }
            return Step::Finished;
        };
        if byte == 0x1B {
            let in_trail = self.state == JpState::TrailByte;
            self.state = JpState::EscapeStart;
            return if in_trail {
                Step::Error
            } else {
                Step::Continue
            };
        }
        if self.state == JpState::TrailByte {
            self.state = JpState::LeadByte;
            if !(0x21..=0x7E).contains(&byte) {
                return Step::Error;
            }
            let pointer = usize::from(self.lead - 0x21) * 94 + usize::from(byte - 0x21);
            let Some(code_point) = index_code_point(&JIS0208_DECODE, pointer) else {
                return Step::Error;
            };
            out.push_bmp(code_point);
            return Step::Continue;
        }
        self.output = false;
        let plain = byte < 0x80 && !matches!(byte, 0x0E | 0x0F);
        match (self.state, byte) {
            (JpState::Roman, 0x5C) => out.push_bmp(0xA5),
            (JpState::Roman, 0x7E) => out.push_bmp(0x203E),
            (JpState::Ascii | JpState::Roman, _) if plain => out.push_ascii(&[byte]),
            (JpState::Katakana, 0x21..=0x5F) => {
                out.push_bmp(HALF_WIDTH_KATAKANA_FIRST - 0x21 + u16::from(byte));
            }
            (JpState::LeadByte, 0x21..=0x7E) => {
                self.lead = byte;
                self.state = JpState::TrailByte;
            }
            _ => return Step::Error,
        }
        Step::Continue
    }

    fn step_escape(&mut self, byte: Option<u8>, restore: &mut Restore) -> Step {
        if self.state == JpState::EscapeStart {
            if let Some(byte @ (0x24 | 0x28)) = byte {
                self.lead = byte;
                self.state = JpState::Escape;
                return Step::Continue;
            }
            if let Some(byte) = byte {
                restore.set(&[byte]);
            }
            self.output = false;
            self.state = self.output_state;
            return Step::Error;
        }
        let lead = core::mem::take(&mut self.lead);
        let next = match (lead, byte) {
            (0x28, Some(0x42)) => Some(JpState::Ascii),
            (0x28, Some(0x4A)) => Some(JpState::Roman),
            (0x28, Some(0x49)) => Some(JpState::Katakana),
            (0x24, Some(0x40 | 0x42)) => Some(JpState::LeadByte),
            _ => None,
        };
        if let Some(next) = next {
            self.state = next;
            self.output_state = next;
            let output = core::mem::replace(&mut self.output, true);
            return if output { Step::Error } else { Step::Continue };
        }
        match byte {
            Some(byte) => restore.set(&[lead, byte]),
            None => restore.set(&[lead]),
        }
        self.output = false;
        self.state = self.output_state;
        Step::Error
    }

    /// Decodes `src`; returns whether an error was replaced.
    pub(crate) fn decode<S: Sink>(&mut self, src: &[u8], out: &mut S, last: bool) -> bool {
        out.reserve(src.len() + src.len() / 2);
        let mut errors = false;
        let mut pos = 0;
        while pos < src.len() {
            if self.state == JpState::Ascii {
                let run = src[pos..]
                    .iter()
                    .position(|&b| b >= 0x80 || matches!(b, 0x0E | 0x0F | 0x1B))
                    .unwrap_or(src.len() - pos);
                if run > 0 {
                    self.output = false;
                    out.push_ascii(&src[pos..pos + run]);
                    pos += run;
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

impl Handler for Iso2022JpDecoder {
    fn step<S: Sink>(&mut self, byte: Option<u8>, out: &mut S, restore: &mut Restore) -> Step {
        match self.state {
            JpState::EscapeStart | JpState::Escape => self.step_escape(byte, restore),
            _ => self.step_text(byte, out),
        }
    }

    fn is_idle(&self) -> bool {
        // Only the ASCII state has a fast path.
        self.state == JpState::Ascii
    }
}

/// ISO-2022-JP encoder states.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum JpEncoderState {
    #[default]
    Ascii,
    Roman,
    Jis0208,
}

/// What one pass of the ISO-2022-JP encoder handler did.
enum JpEncoded {
    Done,
    /// The state changed; run the handler again on the same character.
    Again,
    Unmappable(char),
}

const ESCAPE_ASCII: [u8; 3] = [0x1B, 0x28, 0x42];
const ESCAPE_ROMAN: [u8; 3] = [0x1B, 0x28, 0x4A];
const ESCAPE_JIS0208: [u8; 3] = [0x1B, 0x24, 0x42];

/// ISO-2022-JP encoder state.
#[derive(Clone, Debug, Default)]
pub(crate) struct Iso2022JpEncoder {
    state: JpEncoderState,
}

impl Iso2022JpEncoder {
    /// Encodes from `*pos` until the end of `src` or an unmappable
    /// character, returned with `*pos` just past it.
    pub(crate) fn encode(
        &mut self,
        src: &str,
        pos: &mut usize,
        dst: &mut Vec<u8>,
    ) -> Result<(), char> {
        for c in src[*pos..].chars() {
            *pos += c.len_utf8();
            // A character switches state at most once before it is written.
            let mut written = false;
            for _ in 0..2 {
                match self.handle(c, dst) {
                    JpEncoded::Done => {
                        written = true;
                        break;
                    }
                    JpEncoded::Again => {}
                    JpEncoded::Unmappable(unmappable) => return Err(unmappable),
                }
            }
            debug_assert!(written);
        }
        Ok(())
    }

    fn handle(&mut self, c: char, dst: &mut Vec<u8>) -> JpEncoded {
        let code_point = u32::from(c);
        let state = self.state;
        if state != JpEncoderState::Jis0208 && matches!(code_point, 0x0E | 0x0F | 0x1B) {
            return JpEncoded::Unmappable(char::REPLACEMENT_CHARACTER);
        }
        if state == JpEncoderState::Ascii && code_point < 0x80 {
            dst.push(code_point as u8);
            return JpEncoded::Done;
        }
        if state == JpEncoderState::Roman {
            match code_point {
                0x5C | 0x7E => {}
                0x00..=0x7F => {
                    dst.push(code_point as u8);
                    return JpEncoded::Done;
                }
                0xA5 => {
                    dst.push(0x5C);
                    return JpEncoded::Done;
                }
                0x203E => {
                    dst.push(0x7E);
                    return JpEncoded::Done;
                }
                _ => {}
            }
        }
        if code_point < 0x80 {
            return self.switch(JpEncoderState::Ascii, ESCAPE_ASCII, dst);
        }
        if matches!(code_point, 0xA5 | 0x203E) {
            return self.switch(JpEncoderState::Roman, ESCAPE_ROMAN, dst);
        }
        let mut target = if code_point == 0x2212 {
            0xFF0D
        } else {
            code_point
        };
        if (0xFF61..=0xFF9F).contains(&target) {
            target = u32::from(ISO_2022_JP_KATAKANA[(target - 0xFF61) as usize]);
        }
        let Some(pointer) = jis0208_pointer(target) else {
            if state == JpEncoderState::Jis0208 {
                return self.switch(JpEncoderState::Ascii, ESCAPE_ASCII, dst);
            }
            return JpEncoded::Unmappable(c);
        };
        if state != JpEncoderState::Jis0208 {
            return self.switch(JpEncoderState::Jis0208, ESCAPE_JIS0208, dst);
        }
        dst.extend_from_slice(&[(pointer / 94 + 0x21) as u8, (pointer % 94 + 0x21) as u8]);
        JpEncoded::Done
    }

    fn switch(&mut self, state: JpEncoderState, escape: [u8; 3], dst: &mut Vec<u8>) -> JpEncoded {
        debug_assert_ne!(self.state, state);
        dst.extend_from_slice(&escape);
        self.state = state;
        JpEncoded::Again
    }

    /// Ends the output in the ASCII state.
    pub(crate) fn finish(&mut self, dst: &mut Vec<u8>) {
        if self.state != JpEncoderState::Ascii {
            dst.extend_from_slice(&ESCAPE_ASCII);
            self.state = JpEncoderState::Ascii;
        }
    }
}
