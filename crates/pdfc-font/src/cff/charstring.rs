//! Type 2 charstring interpreter (Adobe TN5177), shared by CFF and CFF2.
//!
//! The interpreter draws into an [`OutlineSink`] and reports every
//! subroutine it calls to a [`Visitor`], which the subsetter uses to find
//! the subroutines a glyph set needs.

use crate::cff::{Cff, Index, strings};
use crate::error::{FontError, Result};
use crate::limits::Limits;
use crate::outline::{OutlineSink, Rect};

/// Operand stack depth of CFF charstrings.
const STACK_CFF: usize = 48;
/// Operand stack depth of CFF2 charstrings.
const STACK_CFF2: usize = 513;

/// One-byte operators.
mod op {
    pub(super) const HSTEM: u8 = 1;
    pub(super) const VSTEM: u8 = 3;
    pub(super) const VMOVETO: u8 = 4;
    pub(super) const RLINETO: u8 = 5;
    pub(super) const HLINETO: u8 = 6;
    pub(super) const VLINETO: u8 = 7;
    pub(super) const RRCURVETO: u8 = 8;
    pub(super) const CALLSUBR: u8 = 10;
    pub(super) const RETURN: u8 = 11;
    pub(super) const ESCAPE: u8 = 12;
    pub(super) const ENDCHAR: u8 = 14;
    pub(super) const VSINDEX: u8 = 15;
    pub(super) const BLEND: u8 = 16;
    pub(super) const HSTEMHM: u8 = 18;
    pub(super) const HINTMASK: u8 = 19;
    pub(super) const CNTRMASK: u8 = 20;
    pub(super) const RMOVETO: u8 = 21;
    pub(super) const HMOVETO: u8 = 22;
    pub(super) const VSTEMHM: u8 = 23;
    pub(super) const RCURVELINE: u8 = 24;
    pub(super) const RLINECURVE: u8 = 25;
    pub(super) const VVCURVETO: u8 = 26;
    pub(super) const HHCURVETO: u8 = 27;
    pub(super) const SHORTINT: u8 = 28;
    pub(super) const CALLGSUBR: u8 = 29;
    pub(super) const VHCURVETO: u8 = 30;
    pub(super) const HVCURVETO: u8 = 31;
    pub(super) const HFLEX: u8 = 34;
    pub(super) const FLEX: u8 = 35;
    pub(super) const HFLEX1: u8 = 36;
    pub(super) const FLEX1: u8 = 37;
}

/// Observes subroutine calls.
pub(crate) trait Visitor {
    fn operator(&mut self) -> Result<()> {
        Ok(())
    }
    /// Called for every subroutine call: `global` tells which INDEX,
    /// `index` is the unbiased subroutine number.
    fn subr(&mut self, global: bool, index: u32);

    /// Called when `endchar` composes an accented glyph (`seac`) from
    /// glyphs `base` and `accent`.
    fn seac(&mut self, _base: u16, _accent: u16) {}

    /// Called with the width argument of a charstring that has one, before
    /// the nominal width is added.
    fn width(&mut self, _value: f32) {}
}

/// A visitor that ignores everything.
pub(crate) struct NoVisitor;

impl Visitor for NoVisitor {
    #[inline]
    fn subr(&mut self, _global: bool, _index: u32) {}
}

/// The subroutine bias for an INDEX of `count` subroutines.
#[inline]
pub(crate) fn bias(count: u32) -> i32 {
    if count < 1240 {
        107
    } else if count < 33_900 {
        1131
    } else {
        32_768
    }
}

/// Draws glyph `gid` and returns the bounding box of every point drawn.
pub(crate) fn outline<S: OutlineSink + ?Sized, V: Visitor>(
    cff: &Cff,
    data: &[u8],
    gid: u16,
    sink: &mut S,
    visitor: &mut V,
    limits: &Limits,
) -> Result<Option<Rect>> {
    if cff.version == 2 {
        run_glyph::<STACK_CFF2, S, V>(cff, data, gid, sink, visitor, limits)
    } else {
        run_glyph::<STACK_CFF, S, V>(cff, data, gid, sink, visitor, limits)
    }
}

/// [`outline`] with an operand stack of `N` entries.
fn run_glyph<const N: usize, S: OutlineSink + ?Sized, V: Visitor>(
    cff: &Cff,
    data: &[u8],
    gid: u16,
    sink: &mut S,
    visitor: &mut V,
    limits: &Limits,
) -> Result<Option<Rect>> {
    let code = cff.char_strings.get(data, u32::from(gid))?;
    let private = cff.private_for(data, gid)?;
    let mut m = Machine::<N, S, V> {
        cff,
        data,
        local: private.subrs,
        sink: Bounds::new(sink),
        visitor,
        stack: [0.0; N],
        len: 0,
        x: 0.0,
        y: 0.0,
        open: false,
        has_move: false,
        stems: 0,
        width_known: cff.version == 2,
        ops_left: limits.max_charstring_ops,
        depth_max: limits.max_subr_depth,
        vsindex: private.vsindex,
        ended: false,
    };
    m.run(code, 0)?;
    if !m.ended && m.open {
        m.sink.close();
    }
    Ok(m.sink.rect())
}

/// Tracks the bounding box of all points, truncated to whole units.
struct Bounds<'s, S: OutlineSink + ?Sized> {
    inner: &'s mut S,
    x_min: f32,
    y_min: f32,
    x_max: f32,
    y_max: f32,
}

impl<'s, S: OutlineSink + ?Sized> Bounds<'s, S> {
    fn new(inner: &'s mut S) -> Self {
        Self {
            inner,
            x_min: f32::MAX,
            y_min: f32::MAX,
            x_max: f32::MIN,
            y_max: f32::MIN,
        }
    }

    #[inline(always)]
    fn extend(&mut self, x: f32, y: f32) {
        self.x_min = self.x_min.min(x);
        self.y_min = self.y_min.min(y);
        self.x_max = self.x_max.max(x);
        self.y_max = self.y_max.max(y);
    }

    fn rect(&self) -> Option<Rect> {
        if self.x_min > self.x_max {
            return None;
        }
        let to_i16 = |v: f32| -> Option<i16> {
            (v >= f32::from(i16::MIN) && v <= f32::from(i16::MAX)).then_some(v as i16)
        };
        Some(Rect {
            x_min: to_i16(self.x_min)?,
            y_min: to_i16(self.y_min)?,
            x_max: to_i16(self.x_max)?,
            y_max: to_i16(self.y_max)?,
        })
    }

    #[inline(always)]
    fn move_to(&mut self, x: f32, y: f32) {
        self.extend(x, y);
        self.inner.move_to(x, y);
    }

    #[inline(always)]
    fn line_to(&mut self, x: f32, y: f32) {
        self.extend(x, y);
        self.inner.line_to(x, y);
    }

    #[inline(always)]
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.extend(x1, y1);
        self.extend(x2, y2);
        self.extend(x, y);
        self.inner.curve_to(x1, y1, x2, y2, x, y);
    }

    #[inline(always)]
    fn close(&mut self) {
        self.inner.close();
    }
}

/// How an operand byte `b0` (32..=254) decodes: `base + multiplier * b1`
/// where `b1` is the next byte when `multiplier` is nonzero.
#[derive(Clone, Copy)]
struct OperandKind {
    base: i16,
    multiplier: i16,
}

/// [`OperandKind`] of every first byte.
const OPERAND_KINDS: [OperandKind; 256] = {
    let mut t = [OperandKind {
        base: 0,
        multiplier: 0,
    }; 256];
    let mut b = 32;
    while b < 255 {
        let b0 = b as i16;
        t[b] = match b {
            32..=246 => OperandKind {
                base: b0 - 139,
                multiplier: 0,
            },
            247..=250 => OperandKind {
                base: (b0 - 247) * 256 + 108,
                multiplier: 1,
            },
            _ => OperandKind {
                base: -(b0 - 251) * 256 - 108,
                multiplier: -1,
            },
        };
        b += 1;
    }
    t
};

/// Interpreter state for one glyph.
#[allow(clippy::struct_excessive_bools)] // independent interpreter states
struct Machine<'a, 's, const N: usize, S: OutlineSink + ?Sized, V: Visitor> {
    cff: &'a Cff,
    data: &'a [u8],
    local: Index,
    sink: Bounds<'s, S>,
    visitor: &'a mut V,
    stack: [f32; N],
    len: usize,
    x: f32,
    y: f32,
    /// A contour is open and must be closed before the next move.
    open: bool,
    /// A moveto has been seen (drawing operators need one).
    has_move: bool,
    /// Stem hints declared so far (hintmask length).
    stems: u32,
    /// The advance width argument has been consumed (or cannot occur).
    width_known: bool,
    ops_left: usize,
    depth_max: usize,
    vsindex: u16,
    ended: bool,
}

impl<const N: usize, S: OutlineSink + ?Sized, V: Visitor> Machine<'_, '_, N, S, V> {
    #[inline(always)]
    fn push(&mut self, v: f32) -> Result<()> {
        if self.len >= N {
            return Err(FontError::Invalid("charstring stack overflow"));
        }
        self.stack[self.len] = v;
        self.len += 1;
        Ok(())
    }

    #[inline(always)]
    fn pop(&mut self) -> Result<f32> {
        if self.len == 0 {
            return Err(FontError::Invalid("charstring stack underflow"));
        }
        self.len -= 1;
        Ok(self.stack[self.len])
    }

    /// Consumes a leading width argument if the operator's argument count
    /// says one is present; returns the index of the first real argument.
    #[inline(always)]
    fn take_width(&mut self, has_extra: bool) -> usize {
        if !self.width_known {
            self.width_known = true;
            if has_extra {
                self.visitor.width(self.stack[0]);
                return 1;
            }
        }
        0
    }

    /// Executes `code`; returns at `return`, at the end of the code, or
    /// once `endchar` has run (`self.ended`).
    fn run(&mut self, code: &[u8], depth: usize) -> Result<()> {
        let mut i = 0usize;
        // The operand count lives in a local while operands are pushed.
        let mut len = self.len;
        while i < code.len() {
            let b0 = code[i];
            i += 1;
            // Operands: at most one stack's worth can come before an
            // operator, so only operators count against `ops_left`.
            if b0 >= 32 {
                let v = if b0 == 255 {
                    let b = code.get(i..i + 4).ok_or(FontError::Truncated)?;
                    i += 4;
                    i32::from_be_bytes([b[0], b[1], b[2], b[3]]) as f32 / 65536.0
                } else {
                    // One- and two-byte integers without branching on the
                    // encoding (TN5177, table 3).
                    let k = OPERAND_KINDS[usize::from(b0)];
                    let two = usize::from(b0 >= 247);
                    let b1 = match code.get(i) {
                        Some(&b1) => i16::from(b1),
                        None if two == 1 => return Err(FontError::Truncated),
                        None => 0,
                    };
                    i += two;
                    f32::from(k.base + k.multiplier * b1)
                };
                if len >= N {
                    return Err(FontError::Invalid("charstring stack overflow"));
                }
                self.stack[len] = v;
                len += 1;
                continue;
            }
            self.len = len;
            let result = self.operator_byte(code, &mut i, b0, depth);
            len = self.len;
            if result? {
                return Ok(());
            }
        }
        self.len = len;
        Ok(())
    }

    /// Executes operator byte `b0` (and its trailing bytes at `*i`);
    /// returns whether the charstring ends here.
    #[inline(always)]
    fn operator_byte(&mut self, code: &[u8], i: &mut usize, b0: u8, depth: usize) -> Result<bool> {
        if self.ops_left == 0 {
            return Err(FontError::LimitExceeded("charstring operators"));
        }
        self.visitor.operator()?;
        self.ops_left -= 1;
        match b0 {
            op::SHORTINT => {
                let b = code.get(*i..*i + 2).ok_or(FontError::Truncated)?;
                *i += 2;
                self.push(f32::from(i16::from_be_bytes([b[0], b[1]])))?;
            }
            op::CALLSUBR | op::CALLGSUBR => {
                self.call(b0 == op::CALLGSUBR, depth)?;
                return Ok(self.ended);
            }
            op::RETURN => return Ok(true),
            op::ENDCHAR => {
                self.endchar(depth)?;
                return Ok(true);
            }
            op::HINTMASK | op::CNTRMASK => {
                self.stem_hints();
                *i += self.stems.div_ceil(8) as usize;
            }
            op::ESCAPE => {
                let b1 = *code.get(*i).ok_or(FontError::Truncated)?;
                *i += 1;
                self.escape(b1)?;
            }
            _ => self.operator(b0)?,
        }
        Ok(false)
    }

    /// Executes a one-byte drawing, hint or CFF2 operator.
    #[inline(always)]
    fn operator(&mut self, b0: u8) -> Result<()> {
        match b0 {
            op::HSTEM | op::VSTEM | op::HSTEMHM | op::VSTEMHM => self.stem_hints(),
            op::RMOVETO => {
                let s = self.take_width(self.len == 3);
                self.need(s + 2)?;
                let (dx, dy) = (self.stack[s], self.stack[s + 1]);
                self.move_to(self.x + dx, self.y + dy);
            }
            op::HMOVETO => {
                let s = self.take_width(self.len == 2);
                self.need(s + 1)?;
                let dx = self.stack[s];
                self.move_to(self.x + dx, self.y);
            }
            op::VMOVETO => {
                let s = self.take_width(self.len == 2);
                self.need(s + 1)?;
                let dy = self.stack[s];
                self.move_to(self.x, self.y + dy);
            }
            op::RLINETO => self.rlineto(0, self.len)?,
            op::HLINETO => self.alternating_lines(true)?,
            op::VLINETO => self.alternating_lines(false)?,
            op::RRCURVETO => self.rrcurveto(0, self.len)?,
            op::RCURVELINE => {
                if self.len < 8 || !(self.len - 2).is_multiple_of(6) {
                    return Err(FontError::Invalid("rcurveline arguments"));
                }
                self.rrcurveto(0, self.len - 2)?;
                self.rlineto(self.len - 2, self.len)?;
            }
            op::RLINECURVE => {
                if self.len < 8 || !(self.len - 6).is_multiple_of(2) {
                    return Err(FontError::Invalid("rlinecurve arguments"));
                }
                self.rlineto(0, self.len - 6)?;
                self.rrcurveto(self.len - 6, self.len)?;
            }
            op::VVCURVETO => self.vv_hh_curves(false)?,
            op::HHCURVETO => self.vv_hh_curves(true)?,
            op::VHCURVETO => self.alternating_curves(false)?,
            op::HVCURVETO => self.alternating_curves(true)?,
            op::VSINDEX if self.cff.version == 2 => {
                let index = self.pop()?;
                if index.fract() != 0.0
                    || index < 0.0
                    || index as usize >= self.cff.region_counts.len()
                {
                    return Err(FontError::Invalid("CFF2 vsindex"));
                }
                self.vsindex = index as u16;
            }
            op::BLEND if self.cff.version == 2 => {
                self.blend()?;
                return Ok(());
            }
            _ => return Err(FontError::Invalid("unknown charstring operator")),
        }
        self.len = 0;
        Ok(())
    }

    /// Fails unless at least `n` operands are on the stack, and checks for
    /// the current point a drawing operator needs.
    #[inline(always)]
    fn need(&self, n: usize) -> Result<()> {
        if self.len < n {
            return Err(FontError::Invalid("charstring arguments"));
        }
        Ok(())
    }

    #[inline(always)]
    fn need_move(&self) -> Result<()> {
        if !self.has_move {
            return Err(FontError::Invalid("charstring draws before moveto"));
        }
        Ok(())
    }

    /// Counts stem hints (a leading odd argument is the width).
    fn stem_hints(&mut self) {
        let s = self.take_width(self.len % 2 == 1);
        self.stems = self.stems.saturating_add(((self.len - s) / 2) as u32);
        self.len = 0;
    }

    fn move_to(&mut self, x: f32, y: f32) {
        if self.open {
            self.sink.close();
        }
        self.x = x;
        self.y = y;
        self.open = true;
        self.has_move = true;
        self.sink.move_to(x, y);
    }

    #[inline(always)]
    fn line_to(&mut self, x: f32, y: f32) {
        self.x = x;
        self.y = y;
        self.sink.line_to(x, y);
    }

    #[inline(always)]
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.x = x;
        self.y = y;
        self.sink.curve_to(x1, y1, x2, y2, x, y);
    }

    /// Relative lines from operand pairs in `from..to`.
    fn rlineto(&mut self, from: usize, to: usize) -> Result<()> {
        self.need_move()?;
        if !(to - from).is_multiple_of(2) || to == from {
            return Err(FontError::Invalid("rlineto arguments"));
        }
        let mut i = from;
        while i < to {
            let (dx, dy) = (self.stack[i], self.stack[i + 1]);
            self.line_to(self.x + dx, self.y + dy);
            i += 2;
        }
        Ok(())
    }

    /// `hlineto` / `vlineto`.
    fn alternating_lines(&mut self, mut horizontal: bool) -> Result<()> {
        self.need_move()?;
        if self.len == 0 {
            return Err(FontError::Invalid("lineto arguments"));
        }
        for i in 0..self.len {
            let d = self.stack[i];
            if horizontal {
                self.line_to(self.x + d, self.y);
            } else {
                self.line_to(self.x, self.y + d);
            }
            horizontal = !horizontal;
        }
        Ok(())
    }

    /// Relative curves from operand sextuples in `from..to`.
    fn rrcurveto(&mut self, from: usize, to: usize) -> Result<()> {
        self.need_move()?;
        if !(to - from).is_multiple_of(6) || to == from {
            return Err(FontError::Invalid("rrcurveto arguments"));
        }
        let mut i = from;
        while i < to {
            let s = &self.stack[i..i + 6];
            let x1 = self.x + s[0];
            let y1 = self.y + s[1];
            let x2 = x1 + s[2];
            let y2 = y1 + s[3];
            let x = x2 + s[4];
            let y = y2 + s[5];
            self.curve_to(x1, y1, x2, y2, x, y);
            i += 6;
        }
        Ok(())
    }

    /// `hhcurveto` (`horizontal`) / `vvcurveto`.
    fn vv_hh_curves(&mut self, horizontal: bool) -> Result<()> {
        self.need_move()?;
        let mut i = 0;
        if self.len % 4 == 1 {
            if horizontal {
                self.y += self.stack[0];
            } else {
                self.x += self.stack[0];
            }
            i = 1;
        }
        if !(self.len - i).is_multiple_of(4) || self.len == i {
            return Err(FontError::Invalid("vv/hhcurveto arguments"));
        }
        while i < self.len {
            let s = &self.stack[i..i + 4];
            let (x1, y1, x2, y2, x, y);
            if horizontal {
                x1 = self.x + s[0];
                y1 = self.y;
                x2 = x1 + s[1];
                y2 = y1 + s[2];
                x = x2 + s[3];
                y = y2;
            } else {
                x1 = self.x;
                y1 = self.y + s[0];
                x2 = x1 + s[1];
                y2 = y1 + s[2];
                x = x2;
                y = y2 + s[3];
            }
            self.curve_to(x1, y1, x2, y2, x, y);
            i += 4;
        }
        Ok(())
    }

    /// `hvcurveto` / `vhcurveto`: curves alternate between starting
    /// horizontal and vertical; a fifth operand on the last curve moves its
    /// end point off the axis.
    fn alternating_curves(&mut self, mut horizontal: bool) -> Result<()> {
        self.need_move()?;
        if self.len < 4 || !(self.len.is_multiple_of(4) || self.len % 4 == 1) {
            return Err(FontError::Invalid("hv/vhcurveto arguments"));
        }
        let mut i = 0;
        while i + 4 <= self.len {
            let s = &self.stack[i..i + 4];
            let last_extra = if self.len - i == 5 {
                self.stack[i + 4]
            } else {
                0.0
            };
            let (x1, y1, x2, y2, x, y);
            if horizontal {
                x1 = self.x + s[0];
                y1 = self.y;
                x2 = x1 + s[1];
                y2 = y1 + s[2];
                y = y2 + s[3];
                x = if self.len - i == 5 {
                    x2 + last_extra
                } else {
                    x2
                };
            } else {
                x1 = self.x;
                y1 = self.y + s[0];
                x2 = x1 + s[1];
                y2 = y1 + s[2];
                x = x2 + s[3];
                y = if self.len - i == 5 {
                    y2 + last_extra
                } else {
                    y2
                };
            }
            self.curve_to(x1, y1, x2, y2, x, y);
            horizontal = !horizontal;
            i += 4;
        }
        Ok(())
    }

    /// Two-byte operators: the flex family.
    fn escape(&mut self, b1: u8) -> Result<()> {
        self.need_move()?;
        let mut s = [0f32; 13];
        s.copy_from_slice(&self.stack[..13]);
        match b1 {
            op::FLEX if self.len == 13 => {
                let x1 = self.x + s[0];
                let y1 = self.y + s[1];
                let x2 = x1 + s[2];
                let y2 = y1 + s[3];
                let x3 = x2 + s[4];
                let y3 = y2 + s[5];
                let x4 = x3 + s[6];
                let y4 = y3 + s[7];
                let x5 = x4 + s[8];
                let y5 = y4 + s[9];
                let x6 = x5 + s[10];
                let y6 = y5 + s[11];
                self.curve_to(x1, y1, x2, y2, x3, y3);
                self.curve_to(x4, y4, x5, y5, x6, y6);
            }
            op::HFLEX if self.len == 7 => {
                let y0 = self.y;
                let x1 = self.x + s[0];
                let y1 = y0;
                let x2 = x1 + s[1];
                let y2 = y1 + s[2];
                let x3 = x2 + s[3];
                let y3 = y2;
                let x4 = x3 + s[4];
                let y4 = y2;
                let x5 = x4 + s[5];
                let y5 = y0;
                let x6 = x5 + s[6];
                self.curve_to(x1, y1, x2, y2, x3, y3);
                self.curve_to(x4, y4, x5, y5, x6, y0);
            }
            op::HFLEX1 if self.len == 9 => {
                let y0 = self.y;
                let x1 = self.x + s[0];
                let y1 = y0 + s[1];
                let x2 = x1 + s[2];
                let y2 = y1 + s[3];
                let x3 = x2 + s[4];
                let y3 = y2;
                let x4 = x3 + s[5];
                let y4 = y2;
                let x5 = x4 + s[6];
                let y5 = y4 + s[7];
                let x6 = x5 + s[8];
                self.curve_to(x1, y1, x2, y2, x3, y3);
                self.curve_to(x4, y4, x5, y5, x6, y0);
            }
            op::FLEX1 if self.len == 11 => {
                let (x0, y0) = (self.x, self.y);
                let x1 = x0 + s[0];
                let y1 = y0 + s[1];
                let x2 = x1 + s[2];
                let y2 = y1 + s[3];
                let x3 = x2 + s[4];
                let y3 = y2 + s[5];
                let x4 = x3 + s[6];
                let y4 = y3 + s[7];
                let x5 = x4 + s[8];
                let y5 = y4 + s[9];
                let (x6, y6) = if (x5 - x0).abs() > (y5 - y0).abs() {
                    (x5 + s[10], y0)
                } else {
                    (x0, y5 + s[10])
                };
                self.curve_to(x1, y1, x2, y2, x3, y3);
                self.curve_to(x4, y4, x5, y5, x6, y6);
            }
            _ => return Err(FontError::Unsupported("charstring escape operator")),
        }
        self.len = 0;
        Ok(())
    }

    /// `callsubr` / `callgsubr`.
    fn call(&mut self, global: bool, depth: usize) -> Result<()> {
        if depth >= self.depth_max {
            return Err(FontError::LimitExceeded("charstring subroutine depth"));
        }
        let index = if global {
            self.cff.global_subrs
        } else {
            self.local
        };
        let n = self.pop()? as i32 + bias(index.count);
        if n < 0 || n as u32 >= index.count {
            return Err(FontError::Invalid("charstring subroutine index"));
        }
        self.visitor.subr(global, n as u32);
        let code = index.get(self.data, n as u32)?;
        self.run(code, depth + 1)
    }

    /// `endchar`, including the `seac` accented-character form.
    fn endchar(&mut self, depth: usize) -> Result<()> {
        if self.cff.version == 2 {
            return Err(FontError::Invalid("endchar in CFF2 charstring"));
        }
        if !self.width_known && matches!(self.len, 1 | 5) {
            self.visitor.width(self.stack[0]);
        }
        if self.len == 4 || (!self.width_known && self.len == 5) {
            self.width_known = true;
            let accent = self.pop()?;
            let base = self.pop()?;
            let dy = self.pop()?;
            let dx = self.pop()?;
            self.len = 0;
            let base_gid = self.seac_glyph(base)?;
            let accent_gid = self.seac_glyph(accent)?;
            self.visitor.seac(base_gid, accent_gid);
            if depth >= self.depth_max {
                return Err(FontError::LimitExceeded("charstring subroutine depth"));
            }
            let base_code = self.cff.char_strings.get(self.data, u32::from(base_gid))?;
            self.run(base_code, depth + 1)?;
            self.ended = false;
            self.x = dx;
            self.y = dy;
            let accent_code = self
                .cff
                .char_strings
                .get(self.data, u32::from(accent_gid))?;
            self.run(accent_code, depth + 1)?;
        }
        self.width_known = true;
        self.len = 0;
        if self.open {
            self.open = false;
            self.sink.close();
        }
        self.ended = true;
        Ok(())
    }

    /// The glyph a `seac` Standard Encoding code refers to.
    fn seac_glyph(&self, code: f32) -> Result<u16> {
        if !(0.0..256.0).contains(&code) {
            return Err(FontError::Invalid("seac character code"));
        }
        let sid = u16::from(strings::STANDARD_ENCODING[code as usize]);
        self.cff
            .sid_glyph(self.data, sid)?
            .ok_or(FontError::Invalid("seac glyph not in charset"))
    }

    /// CFF2 `blend` at the default instance: keep the `n` default values
    /// and drop their region deltas.
    fn blend(&mut self) -> Result<()> {
        let n = self.pop()?;
        if n.fract() != 0.0 || !(1.0..=513.0).contains(&n) {
            return Err(FontError::Invalid("blend operand count"));
        }
        let n = n as usize;
        let regions = usize::from(
            *self
                .cff
                .region_counts
                .get(usize::from(self.vsindex))
                .ok_or(FontError::Invalid("blend without variation data"))?,
        );
        let total = n * (regions + 1);
        if total > self.len {
            return Err(FontError::Invalid("blend arguments"));
        }
        self.len -= n * regions;
        Ok(())
    }
}
