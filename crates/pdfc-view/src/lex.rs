//! Tokens and direct objects, read tolerantly from bytes.
use crate::obj::{Dict, Name, Obj};
use std::sync::Arc;

/// Arrays and dictionaries nested deeper than this read as null.
const NESTING_DEPTH_MAX: u32 = 192;
/// Parts of one object, where a container counts as several: what comes after
/// them is left out.
const OBJECT_PARTS_MAX: usize = 1 << 24;
const CONTAINER_PARTS: usize = 5;

const fn class(b: u8) -> u8 {
    match b {
        0 | 9 | 10 | 12 | 13 | 32 => 1,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%' => 2,
        _ => 0,
    }
}
const CLASS: [u8; 256] = {
    let mut t = [0; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = class(i as u8);
        i += 1;
    }
    t
};

/// Whether the byte separates tokens without being one.
#[inline]
pub(crate) const fn is_space(b: u8) -> bool {
    CLASS[b as usize] == 1
}
/// Whether the byte can be part of a keyword, a number or a name.
#[inline]
pub(crate) const fn is_regular(b: u8) -> bool {
    CLASS[b as usize] == 0
}

/// One token.
#[derive(Clone, Debug)]
pub(crate) enum Tok<'a> {
    Int(i64),
    Real(f64),
    Name(Name),
    Str(Arc<[u8]>),
    ArrOpen,
    ArrClose,
    DictOpen,
    DictClose,
    /// Any other run of regular characters, `{` or `}`.
    Word(&'a [u8]),
    End,
}

/// A cursor over bytes.
#[derive(Clone)]
pub(crate) struct Lexer<'a> {
    pub(crate) buf: &'a [u8],
    pub(crate) pos: usize,
}

/// Powers of ten that a double holds exactly.
pub(crate) const TENS: [f64; 23] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16,
    1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
];

/// Reads an ordinary number of up to 15 characters at the start of `s`: its
/// value, the same [`number`] finds, and its length. That is 0 for anything
/// else, which is left to [`number`].
#[inline(always)]
pub(crate) fn plain_number(s: &[u8]) -> (f64, usize) {
    // Where the next number is depends on the length: it has to stay in a
    // register, and an `Option` of both would go through memory.
    let short = short_number(s);
    if short.1 > 0 { short } else { long_number(s) }
}

/// The value of eight digits, the first in the lowest byte, each less than
/// ten.
#[inline]
pub(crate) const fn eight_digits(v: u64) -> u64 {
    // Pairs of digits, then of pairs, then of fours.
    let v = v.wrapping_mul(10).wrapping_add(v >> 8) & 0x00ff_00ff_00ff_00ff;
    let v = v.wrapping_mul(100).wrapping_add(v >> 16) & 0x0000_ffff_0000_ffff;
    v.wrapping_mul(10_000).wrapping_add(v >> 32) & 0xffff_ffff
}

/// The digits at the start of `s`, seven at most, and how many they are: 8
/// when there are more, or `s` is too short to tell.
#[inline(always)]
fn digits(s: &[u8]) -> (u64, usize) {
    const EACH: u64 = u64::from_le_bytes([1; 8]);
    let Some(eight) = s.first_chunk() else {
        return (0, 8);
    };
    let t = u64::from_le_bytes(*eight) ^ (EACH * 0x30);
    // The top bit of every byte that is no digit.
    let other = (((t & (EACH * 0x7f)) + EACH * 0x76) | t) & (EACH * 0x80);
    let n = other.trailing_zeros() / 8;
    // The last digit goes to the last byte, and zeros before the first.
    (
        eight_digits(t << 1 << (63u32.wrapping_sub(n * 8) & 63)),
        n as usize,
    )
}

/// Reads a number of up to seven digits before the point and after it.
#[inline(always)]
fn short_number(s: &[u8]) -> (f64, usize) {
    const POWERS: [u64; 8] = [1, 10, 100, 1000, 10_000, 100_000, 1_000_000, 10_000_000];
    const NONE: (f64, usize) = (0.0, 0);
    let neg = s.first() == Some(&b'-');
    let s = s.get(usize::from(neg)..).unwrap_or(&[]);
    let (mut m, whole) = digits(s);
    if whole > 7 {
        return NONE;
    }
    let (mut end, mut part) = (whole, 0);
    if s[end] == b'.' {
        let (v, n) = digits(&s[end + 1..]);
        if n > 7 {
            return NONE;
        }
        m = m * POWERS[n] + v;
        end += 1 + n;
        part = n;
    }
    if whole + part == 0 || matches!(s[end], b'.' | b'-') {
        return NONE;
    }
    let v = m as f64 / TENS[part];
    let v = f64::from_bits(v.to_bits() | u64::from(neg) << 63);
    (v, end + usize::from(neg))
}

/// Reads a number of up to 15 characters all at once.
#[inline(never)]
fn long_number(s: &[u8]) -> (f64, usize) {
    long(s).unwrap_or_default()
}

#[inline(always)]
fn long(s: &[u8]) -> Option<(f64, usize)> {
    const EACH: u128 = u128::from_le_bytes([1; 16]);
    let neg = *s.first()? == b'-';
    let s = &s[usize::from(neg)..];
    let x = u128::from_le_bytes(*s.first_chunk::<16>()?);
    // The top bit of every byte that is no digit.
    let t = x ^ (EACH * 0x30);
    let mut other = (((t & (EACH * 0x7f)) + EACH * 0x76) | t) & (EACH * 0x80);
    if other == 0 {
        return None;
    }
    let whole = other.trailing_zeros() / 8;
    let (mut digits, mut end, mut scale) = (t, whole, 0);
    if (x >> (whole * 8)) as u8 == b'.' {
        other &= other - 1;
        if other == 0 {
            return None;
        }
        end = other.trailing_zeros() / 8;
        scale = end - whole - 1;
        // Close the gap the point leaves.
        let low = (1u128 << (whole * 8)) - 1;
        digits = (t & low) | ((t >> 8) & !low);
    }
    let n = whole + scale;
    if n == 0 || matches!((x >> (end * 8)) as u8, b'.' | b'-') {
        return None;
    }
    // The last digit goes to the last byte, and zeros before the first.
    let d = digits << (128 - n * 8);
    let m = eight_digits(d as u64) * 100_000_000 + eight_digits((d >> 64) as u64);
    // Without branches, since how long numbers are is hard to foresee.
    let v = m as f64 / TENS[scale as usize & 15];
    let v = f64::from_bits(v.to_bits() | u64::from(neg) << 63);
    Some((v, end as usize + usize::from(neg)))
}

/// Reads a number at the start of `s`: its value, whether it has a point
/// and its length. Repeated signs and other damage are forgiven.
#[inline]
pub(crate) fn number(s: &[u8]) -> Option<(f64, i64, bool, usize)> {
    let mut i = 0;
    let mut neg = false;
    while i < s.len() && (s[i] == b'+' || s[i] == b'-') {
        neg |= s[i] == b'-';
        i += 1;
    }
    let start = i;
    let mut m: u64 = 0;
    let mut digits = 0u32;
    let mut dropped = 0i32;
    while i < s.len() && s[i].is_ascii_digit() {
        if digits < 18 {
            m = m * 10 + u64::from(s[i] - b'0');
            digits += u32::from(m != 0);
        } else {
            dropped = dropped.saturating_add(1);
        }
        i += 1;
    }
    let whole = i - start;
    if i >= s.len() || s[i] != b'.' {
        if whole == 0 {
            return None;
        }
        // Some writers put a sign inside a number: what follows is dropped.
        let mut end = i;
        while end < s.len() && (s[end] == b'-' || s[end].is_ascii_digit()) {
            end += 1;
        }
        let v = if dropped == 0 {
            m as f64
        } else {
            m as f64 * 10f64.powi(dropped.min(400))
        };
        let v = if neg { -v } else { v };
        let int = if dropped == 0 {
            if neg { -(m as i64) } else { m as i64 }
        } else {
            v as i64
        };
        return Some((v, int, dropped > 0, end));
    }
    i += 1;
    let frac = i;
    let mut scale = 0i32;
    while i < s.len() && (s[i].is_ascii_digit() || s[i] == b'-') {
        if s[i] == b'-' {
            // "0.-5" and the like: skip the rest.
            i += 1;
            while i < s.len() && s[i].is_ascii_digit() {
                i += 1;
            }
            break;
        }
        if digits < 18 {
            m = m * 10 + u64::from(s[i] - b'0');
            digits += u32::from(m != 0);
            scale += 1;
        }
        i += 1;
    }
    if whole == 0 && i == frac {
        // A lone point or sign reads as zero, as most readers do.
        return Some((0.0, 0, true, i));
    }
    // "1.2.3": the second point and what follows are dropped.
    while i < s.len() && (s[i] == b'.' || s[i].is_ascii_digit()) {
        i += 1;
    }
    let mut v = if scale <= 22 {
        m as f64 / TENS[scale as usize]
    } else {
        m as f64 / TENS[22] / 10f64.powi(scale - 22)
    };
    if dropped > 0 {
        v *= 10f64.powi(dropped.min(400));
    }
    let v = if neg { -v } else { v };
    Some((v, v as i64, true, i))
}

const fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

impl<'a> Lexer<'a> {
    pub(crate) const fn new(buf: &'a [u8], pos: usize) -> Self {
        Self { buf, pos }
    }

    #[inline]
    pub(crate) fn skip_space(&mut self) {
        while let Some(&b) = self.buf.get(self.pos) {
            if is_space(b) {
                self.pos += 1;
            } else if b == b'%' {
                while let Some(&c) = self.buf.get(self.pos) {
                    if c == b'\n' || c == b'\r' {
                        break;
                    }
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    pub(crate) fn token(&mut self) -> Tok<'a> {
        self.skip_space();
        let Some(&b) = self.buf.get(self.pos) else {
            return Tok::End;
        };
        match b {
            b'0'..=b'9' | b'+' | b'-' | b'.' => {
                let rest = &self.buf[self.pos..];
                if let Some((v, i, real, n)) = number(rest) {
                    // "12abc" is a keyword, as in "0g": split after the number.
                    self.pos += n;
                    // An exponent is not PDF, but it is seen.
                    if rest.get(n).is_some_and(|c| *c == b'e' || *c == b'E')
                        && let Some((_, e, false, k)) = rest.get(n + 1..).and_then(number)
                    {
                        self.pos += 1 + k;
                        let p = e.clamp(-400, 400) as i32;
                        return Tok::Real(if v == 0.0 { 0.0 } else { v * 10f64.powi(p) });
                    }
                    return if real { Tok::Real(v) } else { Tok::Int(i) };
                }
                self.word()
            }
            b'/' => {
                self.pos += 1;
                Tok::Name(self.name())
            }
            b'(' => {
                self.pos += 1;
                Tok::Str(self.literal())
            }
            b'<' => {
                if self.buf.get(self.pos + 1) == Some(&b'<') {
                    self.pos += 2;
                    Tok::DictOpen
                } else {
                    self.pos += 1;
                    Tok::Str(self.hex_string())
                }
            }
            b'>' => {
                if self.buf.get(self.pos + 1) == Some(&b'>') {
                    self.pos += 2;
                    Tok::DictClose
                } else {
                    self.pos += 1;
                    self.token_after_noise()
                }
            }
            b'[' => {
                self.pos += 1;
                Tok::ArrOpen
            }
            b']' => {
                self.pos += 1;
                Tok::ArrClose
            }
            b'{' | b'}' => {
                self.pos += 1;
                Tok::Word(&self.buf[self.pos - 1..self.pos])
            }
            b')' => {
                self.pos += 1;
                self.token_after_noise()
            }
            _ => self.word(),
        }
    }

    // A stray delimiter: go on without recursion.
    fn token_after_noise(&mut self) -> Tok<'a> {
        loop {
            self.skip_space();
            match self.buf.get(self.pos) {
                Some(b')') => self.pos += 1,
                Some(b'>') if self.buf.get(self.pos + 1) != Some(&b'>') => self.pos += 1,
                Some(_) => return self.token(),
                None => return Tok::End,
            }
        }
    }

    fn word(&mut self) -> Tok<'a> {
        let start = self.pos;
        self.pos += 1;
        while self.buf.get(self.pos).is_some_and(|&b| is_regular(b)) {
            self.pos += 1;
        }
        Tok::Word(&self.buf[start..self.pos])
    }

    fn name(&mut self) -> Name {
        let start = self.pos;
        let mut escaped = false;
        while let Some(&b) = self.buf.get(self.pos) {
            if !is_regular(b) {
                break;
            }
            escaped |= b == b'#';
            self.pos += 1;
        }
        let raw = &self.buf[start..self.pos];
        if !escaped {
            return Name::new(raw);
        }
        let mut out = Vec::with_capacity(raw.len());
        let mut i = 0;
        while i < raw.len() {
            if raw[i] == b'#'
                && let (Some(h), Some(l)) = (
                    raw.get(i + 1).and_then(|b| hex(*b)),
                    raw.get(i + 2).and_then(|b| hex(*b)),
                )
            {
                out.push(h << 4 | l);
                i += 3;
            } else {
                out.push(raw[i]);
                i += 1;
            }
        }
        Name::new(&out)
    }

    /// The rest of a string that holds neither escapes nor line ends.
    pub(crate) fn plain_literal(&mut self) -> Option<&'a [u8]> {
        let mut depth = 0u32;
        let mut p = self.pos;
        loop {
            match *self.buf.get(p)? {
                b')' if depth == 0 => {
                    let s = &self.buf[self.pos..p];
                    self.pos = p + 1;
                    return Some(s);
                }
                b')' => depth -= 1,
                b'(' => depth += 1,
                b'\\' | b'\r' => return None,
                _ => {}
            }
            p += 1;
        }
    }

    pub(crate) fn literal(&mut self) -> Arc<[u8]> {
        let start = self.pos;
        let mut depth = 0u32;
        // Most strings have neither escapes nor line ends: copy them whole.
        let mut p = self.pos;
        while let Some(&b) = self.buf.get(p) {
            match b {
                b')' if depth == 0 => {
                    self.pos = p + 1;
                    return Arc::from(&self.buf[start..p]);
                }
                b')' => depth -= 1,
                b'(' => depth += 1,
                b'\\' | b'\r' => break,
                _ => {}
            }
            p += 1;
        }
        let mut out = self.buf[start..p].to_vec();
        self.pos = p;
        while let Some(&b) = self.buf.get(self.pos) {
            self.pos += 1;
            match b {
                b'(' => {
                    depth += 1;
                    out.push(b);
                }
                b')' => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                    out.push(b);
                }
                b'\r' => {
                    if self.buf.get(self.pos) == Some(&b'\n') {
                        self.pos += 1;
                    }
                    out.push(b'\n');
                }
                b'\\' => {
                    let Some(&c) = self.buf.get(self.pos) else {
                        break;
                    };
                    self.pos += 1;
                    match c {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'\n' => {}
                        b'\r' => {
                            if self.buf.get(self.pos) == Some(&b'\n') {
                                self.pos += 1;
                            }
                        }
                        b'0'..=b'7' => {
                            let mut v = u32::from(c - b'0');
                            for _ in 0..2 {
                                match self.buf.get(self.pos) {
                                    Some(d @ b'0'..=b'7') => {
                                        v = v * 8 + u32::from(d - b'0');
                                        self.pos += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push(v as u8);
                        }
                        _ => out.push(c),
                    }
                }
                _ => out.push(b),
            }
        }
        Arc::from(out)
    }

    pub(crate) fn hex_string(&mut self) -> Arc<[u8]> {
        let mut out = Vec::new();
        let mut high = None;
        while let Some(&b) = self.buf.get(self.pos) {
            self.pos += 1;
            if b == b'>' {
                break;
            }
            if let Some(d) = hex(b) {
                match high.take() {
                    Some(h) => out.push(h << 4 | d),
                    None => high = Some(d),
                }
            }
        }
        if let Some(h) = high {
            out.push(h << 4);
        }
        Arc::from(out)
    }

    /// Reads one object. With `refs`, `1 0 R` is a reference.
    /// `None` at the end or at a keyword, which is left unread.
    pub(crate) fn object(&mut self, refs: bool) -> Option<Obj> {
        // Open containers are kept on a heap stack, not the thread's.
        enum Open {
            Arr(Vec<Obj>),
            Dict(Vec<(Name, Obj)>, Option<Name>),
        }
        let mut stack: Vec<Open> = Vec::new();
        let mut skipped = 0u64;
        let mut parts = 0;
        loop {
            let before = self.pos;
            let tok = self.token();
            parts += if matches!(tok, Tok::ArrOpen | Tok::DictOpen) {
                CONTAINER_PARTS
            } else {
                1
            };
            let mut value = match tok {
                Tok::Int(v) => {
                    if refs && (0..=i64::from(u32::MAX)).contains(&v) {
                        if self.reference_tail() {
                            Obj::Ref(v as u32)
                        } else {
                            Obj::Int(v)
                        }
                    } else {
                        Obj::Int(v)
                    }
                }
                Tok::Real(v) => Obj::Real(v),
                Tok::Name(n) => {
                    if let Some(Open::Dict(_, key @ None)) = stack.last_mut() {
                        *key = Some(n);
                        continue;
                    }
                    Obj::Name(n)
                }
                Tok::Str(s) => Obj::Str(s),
                Tok::ArrOpen | Tok::DictOpen => {
                    if stack.len() as u32 >= NESTING_DEPTH_MAX {
                        skipped += 1;
                        continue;
                    }
                    stack.push(if matches!(tok, Tok::ArrOpen) {
                        Open::Arr(Vec::new())
                    } else {
                        Open::Dict(Vec::new(), None)
                    });
                    continue;
                }
                Tok::ArrClose | Tok::DictClose => {
                    if skipped > 0 {
                        skipped -= 1;
                        continue;
                    }
                    match stack.pop() {
                        Some(Open::Arr(mut v)) => {
                            v.shrink_to_fit();
                            Obj::Arr(Arc::new(v))
                        }
                        Some(Open::Dict(mut v, key)) => {
                            if let Some(k) = key {
                                v.push((k, Obj::Null));
                            }
                            v.shrink_to_fit();
                            Obj::Dict(Arc::new(Dict::new(v)))
                        }
                        None => return None,
                    }
                }
                Tok::Word(w) => match w {
                    b"true" => Obj::Bool(true),
                    b"false" => Obj::Bool(false),
                    b"null" => Obj::Null,
                    _ => {
                        if stack.is_empty() {
                            self.pos = before;
                            return None;
                        }
                        // The object ended without closing what it opened.
                        if matches!(w, b"endobj" | b"stream" | b"endstream" | b"obj") {
                            self.pos = before;
                            let mut done = Obj::Null;
                            while let Some(o) = stack.pop() {
                                let has = !done.is_null();
                                done = match o {
                                    Open::Arr(mut v) => {
                                        if has {
                                            v.push(done);
                                        }
                                        Obj::Arr(Arc::new(v))
                                    }
                                    Open::Dict(mut v, key) => {
                                        if let Some(k) = key {
                                            v.push((k, done));
                                        }
                                        Obj::Dict(Arc::new(Dict::new(v)))
                                    }
                                };
                            }
                            return Some(done);
                        }
                        continue;
                    }
                },
                Tok::End => {
                    let mut done = None;
                    while let Some(o) = stack.pop() {
                        done = Some(match o {
                            Open::Arr(v) => Obj::Arr(Arc::new(v)),
                            Open::Dict(v, _) => Obj::Dict(Arc::new(Dict::new(v))),
                        });
                    }
                    return done;
                }
            };
            match stack.last_mut() {
                None => return Some(value),
                Some(_) if parts > OBJECT_PARTS_MAX => {}
                Some(Open::Arr(v)) => v.push(std::mem::take(&mut value)),
                Some(Open::Dict(v, key)) => {
                    // A value without a key is dropped.
                    if let Some(k) = key.take() {
                        v.push((k, std::mem::take(&mut value)));
                    }
                }
            }
        }
    }

    // After an integer: consumes " G R" if it is there.
    fn reference_tail(&mut self) -> bool {
        let b = self.buf;
        let mut p = self.pos;
        let spaces = |p: &mut usize| {
            let s = *p;
            while let Some(&c) = b.get(*p) {
                if c == b'%' {
                    // Even here a comment counts as white space.
                    while b.get(*p).is_some_and(|c| !matches!(c, b'\n' | b'\r')) {
                        *p += 1;
                    }
                } else if is_space(c) {
                    *p += 1;
                } else {
                    break;
                }
            }
            *p > s
        };
        if !spaces(&mut p) {
            return false;
        }
        let d = p;
        while b.get(p).is_some_and(u8::is_ascii_digit) {
            p += 1;
        }
        if p == d || p - d > 10 || !spaces(&mut p) || b.get(p) != Some(&b'R') {
            return false;
        }
        if b.get(p + 1).is_some_and(|&c| is_regular(c)) {
            return false;
        }
        self.pos = p + 1;
        true
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::{number, plain_number};

    #[test]
    fn plain_numbers_read_alike() {
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 20) as usize % n
        };
        let mut plain = 0;
        for _ in 0..200_000 {
            let mut s = Vec::new();
            if next(4) == 0 {
                s.push(b'-');
            }
            for _ in 0..next(9) {
                s.push(b"0123456789"[next(10)]);
            }
            if next(3) > 0 {
                s.push(b'.');
            }
            for _ in 0..next(9) {
                s.push(b"0123456789"[next(10)]);
            }
            s.push(b" \n/l.-+[e"[next(9)]);
            s.extend_from_slice(b"12 .5 -3 (abc) Tj");
            s.truncate(s.len() - next(18));
            let (v, n) = plain_number(&s);
            if n > 0 {
                let (w, _, _, m) = number(&s).unwrap();
                assert_eq!((v.to_bits(), n), (w.to_bits(), m), "{}", s.escape_ascii());
                plain += 1;
            }
        }
        assert!(plain > 50_000);
    }
}
