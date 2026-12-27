//! PDF Type 1 binary eexec and relative charstrings. No PostScript execution.
use pdfc_content::invalid;
use pdfc_core::{Error, Result};
use pdfc_font::{OutlineBuilder, OutlineSink};
use std::collections::HashMap;

pub(super) struct Type1 {
    glyphs: HashMap<Vec<u8>, Vec<u8>>,
    subrs: HashMap<i32, Vec<u8>>,
}
fn decrypt(bytes: &[u8], mut seed: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    for &byte in bytes {
        out.push(byte ^ (seed >> 8) as u8);
        seed = seed
            .wrapping_add(u16::from(byte))
            .wrapping_mul(52845)
            .wrapping_add(22719);
    }
    out
}
fn integer(bytes: &[u8]) -> Result<i32> {
    std::str::from_utf8(bytes)
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or(invalid("Type 1 integer"))
}
fn token<'a>(input: &mut &'a [u8]) -> Result<&'a [u8]> {
    *input = input.trim_ascii_start();
    let end = input
        .iter()
        .position(u8::is_ascii_whitespace)
        .unwrap_or(input.len());
    if end == 0 || end > 256 {
        return Err(invalid("Type 1 token"));
    }
    let word = &input[..end];
    *input = &input[end..];
    Ok(word)
}
impl Type1 {
    pub(super) fn parse(bytes: &[u8]) -> Result<Self> {
        let end = bytes
            .windows(5)
            .position(|w| w == b"eexec")
            .ok_or(invalid("eexec"))?
            + 5;
        let cipher = bytes[end..]
            .strip_prefix(b"\r\n")
            .or_else(|| bytes.get(end + 1..))
            .ok_or(invalid("eexec data"))?;

        let plain = decrypt(cipher, 55665);
        let mut input = plain.get(4..).ok_or(invalid("eexec prefix"))?;
        let mut font = Self {
            glyphs: HashMap::new(),
            subrs: HashMap::new(),
        };
        let mut skip = 4;
        let mut glyphs = false;
        let mut history: [&[u8]; 3] = [b""; 3];
        for _ in 0..100_000 {
            let word = token(&mut input)?;
            match word {
                b"/lenIV" => {
                    skip = integer(token(&mut input)?)?;
                    if !(-1..=32).contains(&skip) {
                        return Err(invalid("lenIV"));
                    }
                }
                b"/CharStrings" | b"dup/CharStrings" => glyphs = true,
                b"end" if glyphs && !font.glyphs.is_empty() => return Ok(font),
                b"RD" | b"-|" => {
                    if font.glyphs.len() + font.subrs.len() >= 8192 {
                        return Err(Error::Limit("Type 1 strings"));
                    }
                    let n = integer(history[2])?;
                    if !(0..=65535).contains(&n) {
                        return Err(Error::Limit("charstring bytes"));
                    }
                    let end = 1 + n as usize;
                    let raw = input.get(1..end).ok_or(invalid("short charstring"))?;
                    input = &input[end..];
                    let program = if skip < 0 {
                        raw.to_vec()
                    } else {
                        decrypt(raw, 4330)
                            .get(skip as usize..)
                            .ok_or(invalid("charstring prefix"))?
                            .to_vec()
                    };
                    if glyphs {
                        let name = history[1]
                            .strip_prefix(b"/")
                            .ok_or(invalid("charstring name"))?;
                        font.glyphs.insert(name.to_vec(), program);
                    } else {
                        font.subrs.insert(integer(history[1])?, program);
                    }
                }
                _ => {}
            }
            history = [history[1], history[2], word];
        }
        Err(Error::Limit("Type 1 tokens"))
    }
    pub(super) fn outline(&self, name: &str, out: &mut OutlineBuilder) -> Result<()> {
        let bytes = self
            .glyphs
            .get(name.as_bytes())
            .ok_or(invalid("missing Type 1 glyph"))?;
        let mut pen = Pen {
            x: 0.,
            y: 0.,
            sb: (0., 0.),
            origin_shift: (0., 0.),
            args: Vec::with_capacity(24),
            ps: Vec::with_capacity(24),
            flex: None,
            in_seac: false,
            ended: false,
            left: 8192,
            out,
        };
        pen.run(self, bytes, 0, 0)
    }
}
const MAX_ARGS: usize = 48;
const MAX_PS: usize = 24;
const MAX_FLEX_POINTS: usize = 7;

struct Pen<'a> {
    x: f32,
    y: f32,
    sb: (f32, f32),
    origin_shift: (f32, f32),
    args: Vec<f32>,
    ps: Vec<f32>,
    flex: Option<Vec<(f32, f32)>>,
    in_seac: bool,
    ended: bool,
    left: u32,
    out: &'a mut OutlineBuilder,
}
fn operand(b: u8, bytes: &mut std::slice::Iter<'_, u8>) -> Result<f32> {
    let mut next = || bytes.next().copied().ok_or(invalid("short Type 1 operand"));
    let v = match b {
        32..=246 => i32::from(b) - 139,
        247..=250 => (i32::from(b) - 247) * 256 + i32::from(next()?) + 108,
        251..=254 => -(i32::from(b) - 251) * 256 - i32::from(next()?) - 108,
        _ => i32::from_be_bytes([next()?, next()?, next()?, next()?]),
    };
    Ok(v as f32)
}
fn exact_i32(v: f32, label: &'static str) -> Result<i32> {
    if !v.is_finite() || v.fract() != 0. || !(i32::MIN as f32..=i32::MAX as f32).contains(&v) {
        return Err(invalid(label));
    }
    Ok(v as i32)
}
impl Pen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.out
            .move_to(x + self.origin_shift.0, y + self.origin_shift.1);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.out
            .line_to(x + self.origin_shift.0, y + self.origin_shift.1);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x3: f32, y3: f32) {
        let (ox, oy) = self.origin_shift;
        self.out
            .curve_to(x1 + ox, y1 + oy, x2 + ox, y2 + oy, x3 + ox, y3 + oy);
    }
    fn run(&mut self, font: &Type1, bytes: &[u8], depth: u8, subr_depth: u8) -> Result<()> {
        if depth >= 10 {
            return Err(Error::Limit("Type 1 nesting"));
        }
        let mut it = bytes.iter();
        while let Some(&op) = it.next() {
            self.left = self
                .left
                .checked_sub(1)
                .ok_or(Error::Limit("Type 1 work"))?;
            match op {
                32..=255 => {
                    if self.args.len() >= MAX_ARGS {
                        return Err(Error::Limit("Type 1 stack"));
                    }
                    self.args.push(operand(op, &mut it)?);
                }
                10 => {
                    let id = exact_i32(
                        self.args.pop().ok_or(invalid("subr number"))?,
                        "subr number",
                    )?;
                    self.run(
                        font,
                        font.subrs.get(&id).ok_or(invalid("subr"))?,
                        depth + 1,
                        subr_depth + 1,
                    )?;
                    if self.ended {
                        return Ok(());
                    }
                }
                11 if subr_depth > 0 => return Ok(()),
                14 if subr_depth == 0 => return Ok(()),
                12 => match it.next() {
                    Some(12) => {
                        let b = self.args.pop().ok_or(invalid("division"))?;
                        let a = self.args.last_mut().ok_or(invalid("division"))?;
                        if b == 0. {
                            return Err(invalid("zero divisor"));
                        }
                        *a /= b;
                    }
                    Some(0..=2) => self.args.clear(),
                    Some(6) => {
                        self.seac(font, depth)?;
                        self.ended = true;
                        return Ok(());
                    }
                    Some(7) => match self.args.as_slice() {
                        [sbx, sby, _, _] => {
                            self.x = *sbx;
                            self.y = *sby;
                            self.sb = (*sbx, *sby);
                            self.args.clear();
                        }
                        _ => return Err(invalid("Type 1 sbw")),
                    },
                    Some(16) => self.callothersubr()?,
                    Some(17) => {
                        let v = self.ps.pop().ok_or(invalid("Type 1 pop"))?;
                        if self.args.len() >= MAX_ARGS {
                            return Err(Error::Limit("Type 1 stack"));
                        }
                        self.args.push(v);
                    }
                    Some(33) => match self.args.as_slice() {
                        [x, y] => {
                            self.x = *x;
                            self.y = *y;
                            self.args.clear();
                        }
                        _ => return Err(invalid("Type 1 setcurrentpoint")),
                    },
                    _ => return Err(Error::Unsupported("Type 1 escape")),
                },
                _ => self.draw(op)?,
            }
        }
        Err(invalid("unterminated charstring"))
    }
    fn callothersubr(&mut self) -> Result<()> {
        let othersubr = exact_i32(
            self.args.pop().ok_or(invalid("callothersubr"))?,
            "callothersubr",
        )?;
        let n = exact_i32(
            self.args.pop().ok_or(invalid("callothersubr"))?,
            "callothersubr",
        )?;
        let n = usize::try_from(n).map_err(|_| invalid("callothersubr"))?;
        if n > MAX_PS || n > self.args.len() || self.ps.len() + n > MAX_PS {
            return Err(invalid("callothersubr"));
        }
        let ps_base = self.ps.len();
        for _ in 0..n {
            if let Some(v) = self.args.pop() {
                self.ps.push(v);
            }
        }
        match othersubr {
            1 => {
                if self.flex.is_some() {
                    return Err(invalid("flex points"));
                }
                self.flex = Some(Vec::with_capacity(MAX_FLEX_POINTS));
            }
            2 => {
                let pts = self.flex.as_mut().ok_or(invalid("flex points"))?;
                if pts.len() >= MAX_FLEX_POINTS {
                    return Err(invalid("flex points"));
                }
                pts.push((self.x, self.y));
            }
            0 => {
                let pts = self.flex.take().ok_or(invalid("flex points"))?;
                if pts.len() != MAX_FLEX_POINTS {
                    return Err(invalid("flex points"));
                }
                self.curve_to(pts[1].0, pts[1].1, pts[2].0, pts[2].1, pts[3].0, pts[3].1);
                self.curve_to(pts[4].0, pts[4].1, pts[5].0, pts[5].1, pts[6].0, pts[6].1);
                self.ps.truncate(ps_base);
                if self.ps.len() + 2 > MAX_PS {
                    return Err(invalid("callothersubr"));
                }
                self.ps.push(pts[6].1);
                self.ps.push(pts[6].0);
            }
            // #3 (hint replacement) leaves the subr# on `ps` for `pop callsubr`;
            // unknown othersubrs are no-ops and leave their arguments on `ps`.
            _ => {}
        }
        Ok(())
    }
    fn seac(&mut self, font: &Type1, depth: u8) -> Result<()> {
        if self.in_seac {
            return Err(invalid("nested seac"));
        }
        let [asb, adx, ady, bchar, achar] = match self.args.as_slice() {
            [asb, adx, ady, bchar, achar] => [*asb, *adx, *ady, *bchar, *achar],
            _ => return Err(invalid("Type 1 seac")),
        };
        let code = |v: f32| -> Result<u8> {
            let n = exact_i32(v, "seac code")?;
            u8::try_from(n).map_err(|_| invalid("seac code"))
        };
        let bname = pdfc_encoding::pdf::BuiltinEncoding::Standard
            .glyph_name(code(bchar)?)
            .ok_or(invalid("seac code"))?;
        let aname = pdfc_encoding::pdf::BuiltinEncoding::Standard
            .glyph_name(code(achar)?)
            .ok_or(invalid("seac code"))?;
        let base = font
            .glyphs
            .get(bname.as_bytes())
            .ok_or(invalid("missing Type 1 glyph"))?;
        let accent = font
            .glyphs
            .get(aname.as_bytes())
            .ok_or(invalid("missing Type 1 glyph"))?;

        self.in_seac = true;
        self.x = 0.;
        self.y = 0.;
        self.sb = (0., 0.);
        self.origin_shift = (0., 0.);
        self.args.clear();
        self.ps.clear();
        self.flex = None;
        self.run(font, base, depth + 1, 0)?;

        let sb_base_x = self.sb.0;
        self.x = 0.;
        self.y = 0.;
        self.sb = (0., 0.);
        self.origin_shift = (adx - asb + sb_base_x, ady);
        self.args.clear();
        self.ps.clear();
        self.flex = None;
        self.run(font, accent, depth + 1, 0)?;
        Ok(())
    }
    fn draw(&mut self, op: u8) -> Result<()> {
        match (op, self.args.as_slice()) {
            (1 | 3, [_, _]) => {}
            (13, [side, _]) => {
                self.x = *side;
                self.y = 0.;
                self.sb = (*side, 0.);
            }
            (9, []) => self.out.close(),
            (4 | 22 | 21 | 5 | 6 | 7, args) => {
                let (dx, dy) = match (op, args) {
                    (4 | 7, [y]) => (0., *y),
                    (6 | 22, [x]) => (*x, 0.),
                    (5 | 21, [x, y]) => (*x, *y),
                    _ => return Err(invalid("Type 1 coordinates")),
                };
                self.x += dx;
                self.y += dy;
                if matches!(op, 4 | 21 | 22) {
                    if self.flex.is_none() {
                        self.move_to(self.x, self.y);
                    }
                } else {
                    self.line_to(self.x, self.y);
                }
            }
            (8 | 30 | 31, args) => {
                let [a, b, c, d, e, f] = match (op, args) {
                    (8, [a, b, c, d, e, f]) => [*a, *b, *c, *d, *e, *f],
                    (30, [b, c, d, e]) => [0., *b, *c, *d, *e, 0.],
                    (31, [a, c, d, f]) => [*a, 0., *c, *d, 0., *f],
                    _ => return Err(invalid("Type 1 curve")),
                };
                let (x, y) = (self.x + a, self.y + b);
                self.x = x + c + e;
                self.y = y + d + f;
                self.curve_to(x, y, x + c, y + d, self.x, self.y);
            }
            _ => return Err(Error::Unsupported("Type 1 operator")),
        }
        self.args.clear();
        Ok(())
    }
}
