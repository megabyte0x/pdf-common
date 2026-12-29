//! CFF DICT data (TN5176 section 4) and its operand encodings.

use crate::error::{FontError, Result};

/// Most operands before one operator (CFF2 allows 513; CFF 48).
pub(crate) const OPERANDS_MAX: usize = 513;

/// Two-byte operators are reported as `1200 + second byte`.
pub(crate) const ESCAPE_BASE: u16 = 1200;

/// DICT operators this crate reads or writes.
pub(crate) mod op {
    pub(crate) const FONT_BBOX: u16 = 5;
    pub(crate) const STD_VW: u16 = 11;
    pub(crate) const CHARSET: u16 = 15;
    pub(crate) const ENCODING: u16 = 16;
    pub(crate) const CHAR_STRINGS: u16 = 17;
    pub(crate) const PRIVATE: u16 = 18;
    pub(crate) const SUBRS: u16 = 19;
    pub(crate) const DEFAULT_WIDTH: u16 = 20;
    pub(crate) const NOMINAL_WIDTH: u16 = 21;
    pub(crate) const VSINDEX: u16 = 22;
    pub(crate) const VSTORE: u16 = 24;
    pub(crate) const IS_FIXED_PITCH: u16 = 1201;
    pub(crate) const ITALIC_ANGLE: u16 = 1202;
    pub(crate) const CHARSTRING_TYPE: u16 = 1206;
    pub(crate) const FONT_MATRIX: u16 = 1207;
    pub(crate) const ROS: u16 = 1230;
    pub(crate) const CID_COUNT: u16 = 1234;
    pub(crate) const FD_ARRAY: u16 = 1236;
    pub(crate) const FD_SELECT: u16 = 1237;
}

/// Calls `f(operator, operands)` for every entry of a DICT.
pub(crate) fn parse(data: &[u8], mut f: impl FnMut(u16, &[f64]) -> Result<()>) -> Result<()> {
    let mut operands = [0f64; OPERANDS_MAX];
    let mut n = 0usize;
    let mut i = 0usize;
    while i < data.len() {
        let b0 = data[i];
        i += 1;
        let value = match b0 {
            0..=21 => {
                let op = if b0 == 12 {
                    let b1 = *data.get(i).ok_or(FontError::Truncated)?;
                    i += 1;
                    ESCAPE_BASE + u16::from(b1)
                } else {
                    u16::from(b0)
                };
                f(op, &operands[..n])?;
                n = 0;
                continue;
            }
            // CFF2 also uses operators 22-24 (vsindex, blend, vstore).
            22..=24 => {
                f(u16::from(b0), &operands[..n])?;
                n = 0;
                continue;
            }
            28 => {
                let b = data.get(i..i + 2).ok_or(FontError::Truncated)?;
                i += 2;
                f64::from(i16::from_be_bytes([b[0], b[1]]))
            }
            29 => {
                let b = data.get(i..i + 4).ok_or(FontError::Truncated)?;
                i += 4;
                f64::from(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
            }
            30 => {
                let (v, used) = parse_real(&data[i..])?;
                i += used;
                v
            }
            32..=246 => f64::from(i32::from(b0) - 139),
            247..=250 => {
                let b1 = *data.get(i).ok_or(FontError::Truncated)?;
                i += 1;
                f64::from((i32::from(b0) - 247) * 256 + i32::from(b1) + 108)
            }
            251..=254 => {
                let b1 = *data.get(i).ok_or(FontError::Truncated)?;
                i += 1;
                f64::from(-(i32::from(b0) - 251) * 256 - i32::from(b1) - 108)
            }
            _ => return Err(FontError::Invalid("CFF DICT operand")),
        };
        if n == OPERANDS_MAX {
            return Err(FontError::LimitExceeded("CFF DICT operands"));
        }
        operands[n] = value;
        n += 1;
    }
    Ok(())
}

/// Parses a real number (nibble-encoded); returns it and the bytes used.
fn parse_real(data: &[u8]) -> Result<(f64, usize)> {
    let mut text = String::with_capacity(16);
    for (i, &byte) in data.iter().enumerate() {
        for nibble in [byte >> 4, byte & 0x0F] {
            match nibble {
                0..=9 => text.push(char::from(b'0' + nibble)),
                0xA => text.push('.'),
                0xB => text.push('E'),
                0xC => text.push_str("E-"),
                0xE => text.push('-'),
                0xF => {
                    let v = text.parse::<f64>().unwrap_or(0.0);
                    return Ok((v, i + 1));
                }
                _ => return Err(FontError::Invalid("CFF real number")),
            }
            if text.len() > 64 {
                return Err(FontError::Invalid("CFF real number too long"));
            }
        }
    }
    Err(FontError::Truncated)
}

/// Appends an integer operand in the shortest encoding.
pub(crate) fn write_int(out: &mut Vec<u8>, v: i32) {
    match v {
        -107..=107 => out.push((v + 139) as u8),
        108..=1131 => {
            let w = v - 108;
            out.push((w / 256 + 247) as u8);
            out.push((w % 256) as u8);
        }
        -1131..=-108 => {
            let w = -v - 108;
            out.push((w / 256 + 251) as u8);
            out.push((w % 256) as u8);
        }
        -32768..=32767 => {
            out.push(28);
            out.extend_from_slice(&(v as i16).to_be_bytes());
        }
        _ => {
            out.push(29);
            out.extend_from_slice(&v.to_be_bytes());
        }
    }
}

/// Appends a 5-byte integer operand (fixed size, used for offsets that are
/// patched later).
pub(crate) fn write_int5(out: &mut Vec<u8>, v: i32) {
    out.push(29);
    out.extend_from_slice(&v.to_be_bytes());
}

/// Appends a real operand.
pub(crate) fn write_real(out: &mut Vec<u8>, v: f64) {
    if v.fract() == 0.0 && v.abs() < 2.0e9 {
        write_int(out, v as i32);
        return;
    }
    let text = format!("{v:e}");
    let mut nibbles: Vec<u8> = Vec::with_capacity(text.len() + 2);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '0'..='9' => nibbles.push(c as u8 - b'0'),
            '.' => nibbles.push(0xA),
            '-' => nibbles.push(0xE),
            'e' => {
                if chars.peek() == Some(&'-') {
                    chars.next();
                    nibbles.push(0xC);
                } else {
                    nibbles.push(0xB);
                }
            }
            _ => {}
        }
    }
    nibbles.push(0xF);
    if nibbles.len() % 2 == 1 {
        nibbles.push(0xF);
    }
    out.push(30);
    for &[high, low] in nibbles.as_chunks::<2>().0 {
        out.push((high << 4) | low);
    }
}

/// Appends an operator.
pub(crate) fn write_op(out: &mut Vec<u8>, op: u16) {
    if op >= ESCAPE_BASE {
        out.push(12);
        out.push((op - ESCAPE_BASE) as u8);
    } else {
        out.push(op as u8);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn operands_round_trip() {
        let mut out = Vec::new();
        for v in [0, 107, -107, 108, 1131, -1131, 2000, -2000, 100_000] {
            write_int(&mut out, v);
        }
        write_real(&mut out, -0.25);
        write_real(&mut out, 1.5e-5);
        write_op(&mut out, op::FONT_MATRIX);
        let mut seen = Vec::new();
        parse(&out, |op, args| {
            seen.push((op, args.to_vec()));
            Ok(())
        })
        .unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0, op::FONT_MATRIX);
        let args = &seen[0].1;
        assert_eq!(
            &args[..9],
            &[
                0.0, 107.0, -107.0, 108.0, 1131.0, -1131.0, 2000.0, -2000.0, 100_000.0
            ]
        );
        assert!((args[9] + 0.25).abs() < 1e-12);
        assert!((args[10] - 1.5e-5).abs() < 1e-12);
    }
}
