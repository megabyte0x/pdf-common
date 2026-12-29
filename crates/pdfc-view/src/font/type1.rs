//! Type 1 font programs (Adobe Type 1 Font Format, and Technote 5015).
use super::pen::Pen;
use super::read::u32_at;
use crate::lex::{is_regular, is_space, number};
use crate::path::{Matrix, Path};
use pdfc_encoding::pdf::BuiltinEncoding;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};

/// Glyphs a font may have.
const GLYPHS_MAX: usize = 1 << 16;
/// Subroutines a font may have.
const SUBRS_MAX: usize = 1 << 16;
/// Nested subroutine calls.
const SUBR_DEPTH_MAX: u32 = 16;
/// Operands on the stack; the format allows 24.
const STACK_MAX: usize = 256;
/// Values waiting for `pop`.
const POSTSCRIPT_STACK_MAX: usize = 64;
/// Master designs of a multiple master font.
const DESIGNS_MAX: usize = 16;
/// Operators and operands run for one glyph.
const GLYPH_STEPS_MAX: u32 = 1 << 19;
/// Operators and operands run for all the glyphs of a font.
const FONT_STEPS_MAX: u64 = 1 << 28;
/// The start of a flex, its reference point and two curves.
const FLEX_POINTS: usize = 8;
const EEXEC_KEY: u16 = 55665;
const CHARSTRING_KEY: u16 = 4330;

/// A parsed Type 1 font.
#[derive(Debug)]
pub(super) struct Type1 {
    /// The private part, without its outer encryption.
    data: Vec<u8>,
    subrs: Vec<Range<u32>>,
    /// Names and charstrings, in file order.
    glyphs: Vec<(Range<u32>, Range<u32>)>,
    /// Glyph numbers sorted by name.
    sorted: Vec<u32>,
    /// Random bytes before each charstring; `None` without encryption.
    len_iv: Option<usize>,
    /// The font's own encoding: ranges of `clear`.
    codes: Option<Box<[Range<u32>; 256]>>,
    clear: Vec<u8>,
    matrix: Matrix,
    weights: Vec<f64>,
    steps: AtomicU64,
}

fn decrypt(input: impl Iterator<Item = u8>, mut key: u16, skip: usize) -> Vec<u8> {
    let plain = input.map(|c| {
        let p = c ^ (key >> 8) as u8;
        key = u16::from(c)
            .wrapping_add(key)
            .wrapping_mul(52845)
            .wrapping_add(22719);
        p
    });
    plain.skip(skip).collect()
}

fn hex(b: u8) -> Option<u8> {
    char::from(b).to_digit(16).map(|v| v as u8)
}

/// Joins the segments of a PFB file; other data stay as they are.
fn join_segments(d: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut at = 0;
    while d.get(at) == Some(&0x80) {
        let kind = *d.get(at + 1)?;
        if kind != 1 && kind != 2 {
            break;
        }
        let len = u32_at(d, at + 2)?.swap_bytes() as usize;
        let start = at + 6;
        let end = start.saturating_add(len).min(d.len());
        out.extend_from_slice(d.get(start..end)?);
        at = end;
    }
    (!out.is_empty()).then_some(out)
}

/// A tokenizer for the small part of PostScript that fonts are made of.
struct Scan<'a> {
    d: &'a [u8],
    at: usize,
}

impl<'a> Scan<'a> {
    /// The next token: a name with its slash, a word or one delimiter.
    fn token(&mut self) -> Option<&'a [u8]> {
        loop {
            let b = *self.d.get(self.at)?;
            if is_space(b) {
                self.at += 1;
            } else if b == b'%' {
                while self
                    .d
                    .get(self.at)
                    .is_some_and(|&b| b != b'\n' && b != b'\r')
                {
                    self.at += 1;
                }
            } else {
                break;
            }
        }
        let start = self.at;
        self.at += 1;
        if self.d[start] == b'/' || is_regular(self.d[start]) {
            while self.d.get(self.at).is_some_and(|&b| is_regular(b)) {
                self.at += 1;
            }
        }
        self.d.get(start..self.at)
    }
    fn int(&mut self) -> Option<i64> {
        let (_, v, _, n) = number(self.token()?)?;
        (n > 0).then_some(v)
    }
    fn range(&self, token: &[u8]) -> Range<u32> {
        (self.at - token.len()) as u32..self.at as u32
    }
    /// Binary data after `length RD `: one space, then the bytes.
    fn binary(&mut self, len: i64) -> Option<Range<u32>> {
        self.token()?;
        let start = self.at.checked_add(1)?;
        let end = start.checked_add(usize::try_from(len).ok()?)?;
        if end > self.d.len() {
            return None;
        }
        self.at = end;
        Some(start as u32..end as u32)
    }
}

/// Every place where `key` stands as a whole name.
fn find_key<'a>(d: &'a [u8], key: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    let mut at = 0;
    std::iter::from_fn(move || {
        while let Some(p) = crate::doc::find(d, key, at) {
            at = p + key.len();
            if !d.get(at).is_some_and(|&b| is_regular(b)) {
                return Some(at);
            }
        }
        None
    })
}

/// The numbers of an array in brackets or braces.
fn numbers(d: &[u8], at: usize, max: usize) -> Vec<f64> {
    let mut scan = Scan { d, at };
    let mut out = Vec::new();
    if !matches!(scan.token(), Some(b"[" | b"{")) {
        return out;
    }
    while out.len() < max
        && let Some(t) = scan.token()
        && let Some((mut v, _, _, n)) = number(t)
    {
        // An exponent.
        if let Some(b'e' | b'E') = t.get(n)
            && let Some((_, e, ..)) = t.get(n + 1..).and_then(number)
        {
            v *= 10f64.powi(e.clamp(-300, 300) as i32);
        }
        out.push(v);
    }
    out
}

impl Type1 {
    pub(super) fn parse(file: &[u8]) -> Option<Self> {
        let joined = join_segments(file);
        let file = joined.as_deref().unwrap_or(file);
        let marker = find_key(file, b"eexec").next();
        let (clear, data) = match marker {
            Some(at) => (&file[..at], private_part(&file[at..])),
            // Some writers leave the private part unencrypted.
            None => (file, file.to_vec()),
        };
        let mut font = Self {
            subrs: Vec::new(),
            glyphs: Vec::new(),
            sorted: Vec::new(),
            len_iv: Some(4),
            codes: None,
            clear: clear.to_vec(),
            matrix: Matrix([0.001, 0.0, 0.0, 0.001, 0.0, 0.0]),
            weights: Vec::new(),
            steps: AtomicU64::new(0),
            data,
        };
        font.read_private();
        if font.glyphs.is_empty() && marker.is_some() {
            font.data = file.to_vec();
            font.read_private();
        }
        if font.glyphs.is_empty() {
            return None;
        }
        // As everywhere else, glyph 0 is the one for what is missing.
        if let Some(k) = (0..font.glyphs.len()).find(|&g| font.name(g as u32) == b".notdef") {
            font.glyphs.swap(0, k);
        }
        font.read_clear();
        let mut sorted: Vec<u32> = (0..font.glyphs.len() as u32).collect();
        sorted.sort_by(|&a, &b| font.name(a).cmp(font.name(b)).then(a.cmp(&b)));
        font.sorted = sorted;
        Some(font)
    }

    fn read_private(&mut self) {
        let d = std::mem::take(&mut self.data);
        if let Some(at) = find_key(&d, b"/lenIV").next()
            && let Some(v) = (Scan { d: &d, at }).int()
        {
            self.len_iv = usize::try_from(v).ok();
        }
        for at in find_key(&d, b"/Subrs").take(4) {
            self.subrs = read_subrs(&d, at);
            if !self.subrs.is_empty() {
                break;
            }
        }
        for at in find_key(&d, b"/CharStrings").take(8) {
            self.glyphs = read_glyphs(&d, at);
            if !self.glyphs.is_empty() {
                break;
            }
        }
        self.data = d;
    }

    fn read_clear(&mut self) {
        let d = &self.clear;
        if let Some(at) = find_key(d, b"/FontMatrix").next()
            && let Some(m) = Matrix::from_slice(&numbers(d, at, 6))
            && m.det().abs() > 1e-14
        {
            self.matrix = m;
        }
        if let Some(at) = find_key(d, b"/WeightVector").next() {
            self.weights = numbers(d, at, DESIGNS_MAX);
        }
        let Some(at) = find_key(d, b"/Encoding").next() else {
            return;
        };
        self.codes = read_encoding(d, at);
    }

    fn name(&self, glyph: u32) -> &[u8] {
        let r = &self.glyphs[glyph as usize].0;
        self.data
            .get(r.start as usize..r.end as usize)
            .unwrap_or(&[])
    }
    pub(super) const fn glyph_count(&self) -> usize {
        self.glyphs.len()
    }

    pub(super) fn by_name(&self, name: &[u8]) -> Option<u32> {
        let i = self.sorted.partition_point(|&g| self.name(g) < name);
        let g = *self.sorted.get(i)?;
        (self.name(g) == name).then_some(g)
    }

    /// The glyph name of a code in the font's own encoding.
    pub(super) fn code_name(&self, code: u8) -> Option<&[u8]> {
        match &self.codes {
            Some(codes) => {
                let r = &codes[usize::from(code)];
                self.clear
                    .get(r.start as usize..r.end as usize)
                    .filter(|n| !n.is_empty())
            }
            None => BuiltinEncoding::Standard
                .glyph_name(code)
                .map(str::as_bytes),
        }
    }

    fn code(&self, r: &Range<u32>) -> Vec<u8> {
        let bytes = self
            .data
            .get(r.start as usize..r.end as usize)
            .unwrap_or(&[]);
        match self.len_iv {
            Some(skip) => decrypt(bytes.iter().copied(), CHARSTRING_KEY, skip),
            None => bytes.to_vec(),
        }
    }

    /// A glyph's outline and advance in units of the em.
    pub(super) fn outline(&self, glyph: u32) -> Option<(Path, f64)> {
        let (_, code) = self.glyphs.get(glyph as usize)?;
        let mut run = Run {
            font: self,
            pen: Pen::new(),
            stack: Vec::with_capacity(24),
            waiting: Vec::new(),
            flex: None,
            bearing: [0.0; 2],
            width: 0.0,
            steps: 0,
            part: None,
        };
        run.run(&self.code(code), 0);
        run.pen.close();
        self.steps
            .fetch_add(u64::from(run.steps), Ordering::Relaxed);
        let mut path = run.pen.path;
        path.transform(&self.matrix);
        Some((path, run.width * self.matrix.0[0]))
    }
}

/// Decrypts what follows `eexec`, in binary or hexadecimal.
fn private_part(d: &[u8]) -> Vec<u8> {
    // One space or line end; a CR may bring its LF.
    let mut at = 0;
    while at < 4 && d.get(at).is_some_and(|b| b" \t\r\n".contains(b)) {
        at += 1;
        // In binary data the next byte may look like a space by chance.
        if d.get(at - 1) != Some(&b'\r') && d.get(at) != Some(&b'\n') && !is_hex(&d[at..]) {
            break;
        }
    }
    let d = &d[at.min(d.len())..];
    if !is_hex(d) {
        return decrypt(d.iter().copied(), EEXEC_KEY, 4);
    }
    let mut digits = d.iter().filter_map(|&b| hex(b));
    let bytes = std::iter::from_fn(move || {
        let high = digits.next()?;
        Some(high << 4 | digits.next().unwrap_or(0))
    });
    decrypt(bytes, EEXEC_KEY, 4)
}

/// Whether the data start with hexadecimal digits, spaces aside.
fn is_hex(d: &[u8]) -> bool {
    let mut seen = 0;
    for &b in d.iter().take(64) {
        if hex(b).is_some() {
            seen += 1;
        } else if !is_space(b) {
            return false;
        }
    }
    seen >= 4
}

fn read_subrs(d: &[u8], at: usize) -> Vec<Range<u32>> {
    let mut out = Vec::new();
    let mut scan = Scan { d, at };
    if scan.int().is_none() {
        return out;
    }
    // `dup number length RD bytes NP`, until something else comes.
    let mut noise = 0;
    while let Some(t) = scan.token() {
        if t != b"dup" {
            noise += 1;
            if noise > 8 || t.first() == Some(&b'/') || t == b"ND" || t == b"|-" || t == b"def" {
                break;
            }
            continue;
        }
        let (Some(k), Some(len)) = (scan.int(), scan.int()) else {
            break;
        };
        let Some(bytes) = scan.binary(len) else { break };
        let Some(k) = usize::try_from(k).ok().filter(|&k| k < SUBRS_MAX) else {
            continue;
        };
        if out.len() <= k {
            out.resize(k + 1, 0..0);
        }
        out[k] = bytes;
        noise = 0;
    }
    out
}

type Glyphs = Vec<(Range<u32>, Range<u32>)>;

fn read_glyphs(d: &[u8], at: usize) -> Glyphs {
    let mut out = Vec::new();
    let mut scan = Scan { d, at };
    if scan.int().is_none() {
        return out;
    }
    while out.len() < GLYPHS_MAX
        && let Some(t) = scan.token()
    {
        if t.first() != Some(&b'/') {
            // The dictionary ends; words before the first glyph are not it.
            if t == b"end" && !out.is_empty() {
                break;
            }
            continue;
        }
        let name = scan.range(&t[1..]);
        let before = scan.at;
        let Some(len) = scan.int() else {
            scan.at = before;
            continue;
        };
        let Some(bytes) = scan.binary(len) else { break };
        out.push((name, bytes));
    }
    out
}

fn read_encoding(d: &[u8], at: usize) -> Option<Box<[Range<u32>; 256]>> {
    let mut scan = Scan { d, at };
    let first = scan.token()?;
    if first == b"StandardEncoding" {
        return None;
    }
    let mut out = Box::new([const { 0..0 }; 256]);
    if first == b"[" {
        // An array of 256 names.
        for slot in out.as_mut() {
            match scan.token() {
                Some(t) if t.first() == Some(&b'/') => *slot = scan.range(&t[1..]),
                _ => break,
            }
        }
        return Some(out);
    }
    while let Some(t) = scan.token() {
        match t {
            b"def" | b"readonly" => break,
            b"dup" => {
                let before = scan.at;
                let code = scan.token().and_then(radix);
                if let Some(code) = code
                    && let Some(t) = scan.token()
                    && t.first() == Some(&b'/')
                {
                    if let Some(slot) = out.get_mut(code) {
                        *slot = scan.range(&t[1..]);
                    }
                } else {
                    scan.at = before;
                }
            }
            _ => {}
        }
    }
    Some(out)
}

/// An integer, possibly with a radix as in `8#101`.
fn radix(t: &[u8]) -> Option<usize> {
    let t = std::str::from_utf8(t).ok()?;
    match t.split_once('#') {
        Some((base, digits)) => {
            let base = base.parse().ok().filter(|b| (2..=36).contains(b))?;
            usize::from_str_radix(digits, base).ok()
        }
        None => t.parse().ok(),
    }
}

/// Runs one Type 1 charstring. Damage ends the glyph with what it has.
struct Run<'a> {
    font: &'a Type1,
    pen: Pen,
    stack: Vec<f64>,
    waiting: Vec<f64>,
    /// The points of a flex being collected.
    flex: Option<Vec<[f64; 2]>>,
    bearing: [f64; 2],
    width: f64,
    steps: u32,
    /// Where an accented letter's part starts.
    part: Option<[f64; 2]>,
}

impl Run<'_> {
    /// The k-th operand, zero when missing.
    fn arg(&self, k: usize) -> f64 {
        self.stack.get(k).copied().unwrap_or(0.0)
    }
    fn pop(&mut self) -> f64 {
        self.stack.pop().unwrap_or(0.0)
    }

    /// Returns false when the glyph has ended.
    fn run(&mut self, code: &[u8], depth: u32) -> bool {
        let mut i = 0;
        while let Some(&b) = code.get(i) {
            i += 1;
            self.steps += 1;
            if self.steps > GLYPH_STEPS_MAX
                || self.pen.is_full()
                || (self.steps.is_multiple_of(1024)
                    && self.font.steps.load(Ordering::Relaxed) > FONT_STEPS_MAX)
            {
                return false;
            }
            let next = f64::from(code.get(i).copied().unwrap_or(0));
            let v = match b {
                32..=246 => f64::from(b) - 139.0,
                247..=250 => {
                    i += 1;
                    (f64::from(b) - 247.0) * 256.0 + next + 108.0
                }
                251..=254 => {
                    i += 1;
                    -(f64::from(b) - 251.0) * 256.0 - next - 108.0
                }
                255 => {
                    let Some(v) = u32_at(code, i) else {
                        return false;
                    };
                    i += 4;
                    f64::from(v as i32)
                }
                10 => {
                    let k = self.pop();
                    let font = self.font;
                    let sub = font
                        .subrs
                        .get(k.max(0.0) as usize)
                        .filter(|r| !r.is_empty());
                    if let Some(sub) = sub
                        && (depth >= SUBR_DEPTH_MAX || !self.run(&font.code(sub), depth + 1))
                    {
                        return false;
                    }
                    continue;
                }
                11 => return true,
                12 => {
                    i += 1;
                    if !self.escape(next as u8) {
                        return false;
                    }
                    continue;
                }
                14 => return false,
                _ => {
                    self.draw(b);
                    self.stack.clear();
                    continue;
                }
            };
            if self.stack.len() < STACK_MAX {
                self.stack.push(v);
            }
        }
        true
    }

    fn step(&mut self, dx: f64, dy: f64) {
        if self.flex.is_some() {
            self.pen.step(dx, dy);
        } else {
            self.pen.move_by(dx, dy);
        }
    }

    fn side_bearing(&mut self, x: f64, y: f64, width: f64) {
        self.bearing = [x, y];
        match self.part {
            None => {
                self.width = width;
                self.pen.at = [x, y];
            }
            // The accent moves by `adx - asb`, whatever its own bearing is.
            Some([dx, dy]) => self.pen.at = [x + dx, y + dy],
        }
    }

    fn draw(&mut self, op: u8) {
        let a = [0, 1, 2, 3, 4, 5].map(|k| self.arg(k));
        // Moves take the last operands: some writers leave others below.
        let n = self.stack.len();
        let last = self.arg(n.saturating_sub(1));
        match op {
            4 => self.step(0.0, last),
            22 => self.step(last, 0.0),
            21 => self.step(self.arg(n.saturating_sub(2)), last),
            5 => self.pen.line_by(a[0], a[1]),
            6 => self.pen.line_by(a[0], 0.0),
            7 => self.pen.line_by(0.0, a[0]),
            8 => self.pen.curve_by(a),
            9 => self.pen.close(),
            13 => self.side_bearing(a[0], 0.0, a[1]),
            30 => self.pen.curve_by([0.0, a[0], a[1], a[2], a[3], 0.0]),
            31 => self.pen.curve_by([a[0], 0.0, a[1], a[2], 0.0, a[3]]),
            _ => {}
        }
    }

    fn escape(&mut self, op: u8) -> bool {
        match op {
            6 => {
                self.accented();
                return false;
            }
            7 => {
                let a = [0, 1, 2].map(|k| self.arg(k));
                self.side_bearing(a[0], a[1], a[2]);
                self.stack.clear();
            }
            12 => {
                let (b, a) = (self.pop(), self.pop());
                self.stack.push(if b == 0.0 { 0.0 } else { a / b });
            }
            16 => self.other_subr(),
            17 => {
                let v = self.waiting.pop().unwrap_or(0.0);
                self.stack.push(v);
            }
            33 => {
                // After a flex the point is already there.
                self.stack.clear();
            }
            _ => self.stack.clear(),
        }
        true
    }

    /// `asb adx ady bchar achar seac`
    fn accented(&mut self) {
        if self.part.is_some() || self.stack.len() < 5 {
            return;
        }
        let [asb, adx, ady, base, mark] = [0, 1, 2, 3, 4].map(|k| self.arg(k));
        let sbx = self.bearing[0];
        for (code, at) in [(base, [0.0, 0.0]), (mark, [sbx - asb + adx, ady])] {
            let font = self.font;
            let name = BuiltinEncoding::Standard.glyph_name(code as u8);
            let Some(g) = name.and_then(|n| font.by_name(n.as_bytes())) else {
                continue;
            };
            self.stack.clear();
            self.waiting.clear();
            self.flex = None;
            self.part = Some(at);
            self.run(&font.code(&font.glyphs[g as usize].1), 1);
            self.pen.close();
        }
    }

    fn other_subr(&mut self) {
        let (kind, count) = (self.pop(), self.pop());
        let count = (count.max(0.0) as usize).min(self.stack.len());
        let args = self.stack.split_off(self.stack.len() - count);
        self.waiting.clear();
        match kind as i64 {
            1 => {
                let mut points = Vec::with_capacity(FLEX_POINTS);
                points.push(self.pen.at);
                self.flex = Some(points);
            }
            2 => {
                let at = self.pen.at;
                if let Some(points) = &mut self.flex
                    && points.len() < FLEX_POINTS
                {
                    points.push(at);
                }
            }
            0 => {
                // Where the flex starts, a reference point and two curves.
                if let Some(p) = self.flex.take()
                    && p.len() == FLEX_POINTS
                {
                    self.pen.at = p[0];
                    let mut from = p[0];
                    let mut step = |to: [f64; 2]| {
                        let s = [to[0] - from[0], to[1] - from[1]];
                        from = to;
                        s
                    };
                    for c in p[2..].as_chunks::<3>().0 {
                        let [a, b, c] = [step(c[0]), step(c[1]), step(c[2])];
                        self.pen.curve_by([a[0], a[1], b[0], b[1], c[0], c[1]]);
                    }
                }
                // Height, x and y: the last two come back through `pop`.
                self.waiting.extend(args.iter().skip(1).rev());
            }
            3 => self.waiting.push(args.first().copied().unwrap_or(3.0)),
            12 | 13 => {}
            k @ 14..=18 => {
                let results = [1, 2, 3, 4, 6][(k - 14) as usize];
                let designs = self.font.weights.len();
                if designs > 0 && args.len() == results * designs {
                    // Values of the first design, then each value's
                    // differences in the other designs.
                    let blend = |r: usize| {
                        let d = &args[results + r * (designs - 1)..];
                        let sum: f64 = d
                            .iter()
                            .zip(&self.font.weights[1..])
                            .map(|(d, w)| d * w)
                            .sum();
                        args[r] + sum
                    };
                    self.waiting = (0..results).rev().map(blend).collect();
                } else {
                    self.waiting.extend(args.iter().take(results).rev());
                }
            }
            _ => self
                .waiting
                .extend(args.iter().rev().take(POSTSCRIPT_STACK_MAX)),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]
    use super::super::fixtures::{square, type1};
    use super::*;

    fn bounds(f: &Type1, name: &str) -> [f64; 4] {
        let g = f.by_name(name.as_bytes()).expect("name");
        let (p, _) = f.outline(g).expect("glyph");
        p.bounds().map(|v| (v * 1e6).round() / 1e3)
    }

    #[test]
    fn binary_and_hexadecimal_fonts_draw_the_same() {
        let a = format!("10 700 hsbw {} endchar", square(5, 20, 30));
        for (hex, len_iv) in [(false, 4), (true, 4), (false, 0), (true, 1)] {
            let f = Type1::parse(&type1(
                &[("A", &a), (".notdef", "0 250 hsbw endchar")],
                &[],
                hex,
                len_iv,
            ));
            let f = f.expect("font");
            assert_eq!(bounds(&f, "A"), [15.0, 0.0, 35.0, 30.0]);
            assert_eq!(f.code_name(65), Some(&b"A"[..]));
            assert_eq!(f.code_name(64), None);
            // The missing glyph is glyph 0.
            assert_eq!(f.by_name(b".notdef"), Some(0));
            let w = f.outline(1).expect("glyph").1;
            assert!((w - 0.7).abs() < 1e-9);
        }
    }

    #[test]
    fn segments_of_a_pfb_are_joined() {
        let whole = type1(&[("A", "0 9 hsbw 7 hlineto endchar")], &[], false, 4);
        let cut = whole.len() / 2;
        let mut pfb = Vec::new();
        for (kind, part) in [(1, &whole[..cut]), (2, &whole[cut..])] {
            pfb.extend([0x80, kind]);
            pfb.extend((part.len() as u32).to_le_bytes());
            pfb.extend(part);
        }
        pfb.extend([0x80, 3]);
        assert_eq!(
            bounds(&Type1::parse(&pfb).expect("font"), "A"),
            [0.0, 0.0, 7.0, 0.0]
        );
    }

    #[test]
    fn flex_hints_and_accents_follow_the_specification() {
        let subrs = [
            "3 0 callothersubr pop pop setcurrentpoint return",
            "0 1 callothersubr return",
            "0 2 callothersubr return",
            "return",
            "1 3 callothersubr pop callsubr return",
            "30 hlineto return",
        ];
        let flex = "0 500 hsbw 0 hmoveto 1 callsubr 50 0 rmoveto 2 callsubr -30 0 rmoveto 2 callsubr \
            10 5 rmoveto 2 callsubr 20 0 rmoveto 2 callsubr 20 0 rmoveto 2 callsubr 10 -5 rmoveto 2 callsubr \
            20 0 rmoveto 2 callsubr 50 100 0 0 callsubr 10 vlineto closepath endchar";
        let glyphs = [
            (".notdef", "0 0 hsbw endchar"),
            ("flex", flex),
            ("hint", "0 9 hsbw 5 4 callsubr endchar"),
            ("A", "5 9 hsbw 10 hlineto 10 vlineto endchar"),
            ("acute", "2 9 hsbw 1 hlineto 1 vlineto endchar"),
            ("Aacute", "5 600 hsbw 2 100 200 65 194 seac"),
        ];
        let f = Type1::parse(&type1(&glyphs, &subrs, false, 4)).expect("font");
        let g = f.by_name(b"flex").expect("name");
        let p = f.outline(g).expect("glyph").0;
        let curves = p
            .verbs
            .iter()
            .filter(|v| **v == crate::path::Verb::Curve)
            .count();
        assert_eq!((curves, p.pts.len()), (2, 8));
        assert_eq!(bounds(&f, "flex"), [0.0, 0.0, 100.0, 10.0]);
        assert_eq!(bounds(&f, "hint"), [0.0, 0.0, 30.0, 0.0]);
        // The accent's side bearing point goes to 5 + 100.
        assert_eq!(bounds(&f, "Aacute"), [5.0, 0.0, 106.0, 201.0]);
        let w = f
            .outline(f.by_name(b"Aacute").expect("name"))
            .expect("glyph")
            .1;
        assert!((w - 0.6).abs() < 1e-9);
    }

    #[test]
    fn cut_fonts_do_no_harm() {
        let whole = type1(
            &[("A", "0 9 hsbw 0 callsubr endchar")],
            &["5 hlineto return"],
            false,
            4,
        );
        for n in 0..whole.len() {
            for d in [
                whole[..n].to_vec(),
                [&whole[..n], b"(/", &whole[n..]].concat(),
            ] {
                if let Some(f) = Type1::parse(&d) {
                    let _ = (f.by_name(b"A"), f.code_name(65), f.outline(0));
                }
            }
        }
    }

    #[test]
    fn subroutines_that_call_themselves_end() {
        let f = Type1::parse(&type1(
            &[("A", "0 9 hsbw 0 callsubr endchar")],
            &["0 callsubr"],
            false,
            4,
        ));
        assert!(f.expect("font").outline(0).expect("glyph").0.is_empty());
        // Ten calls in each of nine levels stop at the limit of steps.
        let calls: Vec<String> = (0..9)
            .map(|k| format!("{} callsubr ", k + 1).repeat(10) + "return")
            .collect();
        let mut subrs: Vec<&str> = calls.iter().map(String::as_str).collect();
        subrs.push("1 hlineto return");
        let f = Type1::parse(&type1(
            &[("A", "0 9 hsbw 0 callsubr endchar")],
            &subrs,
            false,
            4,
        ))
        .expect("font");
        f.outline(0);
        assert_eq!(
            f.steps.load(Ordering::Relaxed),
            u64::from(GLYPH_STEPS_MAX) + 1
        );
    }
}
