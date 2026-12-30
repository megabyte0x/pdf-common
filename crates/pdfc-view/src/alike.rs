//! Records of content streams that are written alike.
//!
//! Whoever writes a million shapes writes them all in the same way: the same
//! operators, blanks and names, and numbers with as many digits. Only the
//! digits differ. So once two records in a row have come out equally long,
//! the second serves as a form: when the next one fits it, byte for byte but
//! for the digits, where everything stands is known, and nothing has to be
//! looked for.
use crate::lex::{Lexer, TENS, eight_digits, is_regular, is_space};
use crate::obj::Obj;
use crate::path::{Verb, grow};
use crate::tape::{Op, Part, Tape};

/// The longest record a form is made of, in bytes.
const RECORD_BYTES_MAX: usize = 1024;
/// Numbers in a record.
const NUMBERS_MAX: usize = 128;
/// Digits before and after the point of a number.
const DIGITS_MAX: usize = 7;
/// How many forms may be made in a piece of contents that turn out useless,
/// before giving up on making more: pages without records should not pay for
/// them.
const TRUST: u32 = 16;
/// Bytes behind a record that have to be there: numbers are loaded eight
/// bytes at a time.
const MARGIN_BYTES: usize = 8;

/// Where a number stands in a record.
#[derive(Clone, Copy, Debug)]
struct Number {
    /// Where its digits start, and those after the point.
    at: [u16; 2],
    /// How far to shift eight bytes so that the last digit is on top, less
    /// one.
    shift: [u8; 2],
    neg: bool,
    /// Ten to the power of the digits after the point, twice.
    power: u64,
    scale: f64,
}

impl Number {
    // Reads the number at the start of `s`; also gives its length.
    fn find(s: &[u8], at: usize) -> Option<(Self, usize)> {
        let count = |s: &[u8]| s.iter().take_while(|b| b.is_ascii_digit()).count();
        let neg = s.first() == Some(&b'-');
        let start = usize::from(matches!(s.first(), Some(b'-' | b'+')));
        let whole = count(&s[start..]);
        let mut end = start + whole;
        let (mut part, mut from) = (0, 0);
        if s.get(end) == Some(&b'.') {
            from = end + 1;
            part = count(&s[from..]);
            end = from + part;
        }
        let fits = whole <= DIGITS_MAX && part <= DIGITS_MAX && whole + part > 0;
        if !fits || !s.get(end).is_some_and(|b| is_space(*b)) {
            return None;
        }
        let shift = |digits: usize| 63 - 8 * digits as u8;
        let n = Self {
            at: [(at + start) as u16, (at + from) as u16],
            shift: [shift(whole), shift(part)],
            neg,
            power: 10u64.pow(part as u32),
            scale: TENS[part],
        };
        Some((n, end))
    }

    // Its value in another record, the same that the lexer finds.
    #[inline(always)]
    fn read(&self, record: &[u8]) -> f64 {
        const DIGITS: u64 = u64::from_le_bytes([0x0f; 8]);
        let part = |i: usize| {
            let from = usize::from(self.at[i]);
            let eight = record.get(from..from + 8).and_then(<[u8]>::first_chunk);
            let v = u64::from_le_bytes(eight.copied().unwrap_or_default()) & DIGITS;
            // The last digit goes to the last byte, and zeros before the
            // first.
            eight_digits(v << 1 << (self.shift[i] & 63))
        };
        let v = (part(0) * self.power + part(1)) as f64 / self.scale;
        f64::from_bits(v.to_bits() | u64::from(self.neg) << 63)
    }
}

/// What a record adds to the tape. Ranges are of the form's lists.
#[derive(Clone, Copy, Debug)]
enum Step {
    /// A subpath: its verbs, its points, and the number it starts with.
    Shape { verbs: [u16; 2], points: [u16; 2] },
    /// `re`, whose operands start with this number.
    Rect(u8),
    /// The path is over.
    End,
    /// `Tj` with these bytes of the record.
    Show([u16; 2]),
    /// `TJ` with these parts.
    ShowParts([u16; 2]),
    Word {
        word: [u8; 3],
        len: u8,
        nums: [u16; 2],
        objs: [u16; 2],
    },
}

/// Part of a `TJ` array: a number, or bytes of the record.
#[derive(Clone, Copy, Debug)]
enum Piece {
    Shift(u8),
    Text([u16; 2]),
}

#[derive(Debug, Default)]
struct Form {
    /// For every byte the least it may be, and by how much it may be more.
    least: Vec<u8>,
    more: Vec<u8>,
    numbers: Vec<Number>,
    objs: Vec<Obj>,
    parts: Vec<Piece>,
    verbs: Vec<Verb>,
    /// Points, by the number their first coordinate is.
    points: Vec<u8>,
    steps: Vec<Step>,
    /// Whether records start and end within a path.
    open: bool,
}

fn part<T>(v: &[T], r: [u16; 2]) -> &[T] {
    &v[usize::from(r[0])..usize::from(r[1])]
}

impl Form {
    fn clear(&mut self) {
        self.least.clear();
        self.more.clear();
        self.numbers.clear();
        self.objs.clear();
        self.parts.clear();
        self.verbs.clear();
        self.points.clear();
        self.steps.clear();
    }

    // Makes a form of a record that ends behind an operator. `false` when
    // there is something in it that forms cannot have.
    fn make(&mut self, record: &[u8], open: bool) -> bool {
        self.clear();
        self.open = open;
        self.least.extend_from_slice(record);
        self.more.resize(record.len(), 0);
        let mut path = open;
        // Where a subpath began: its verbs and points.
        let mut shape: Option<[usize; 2]> = None;
        // A string or array that goes straight to a text operator.
        let mut text = None;
        // Where the array that is being read began in the list of parts.
        let mut array: Option<usize> = None;
        let (mut nums, mut objs, mut at) = (0, 0, 0);
        while let Some(&b) = record.get(at) {
            if is_space(b) {
                at += 1;
                continue;
            }
            let rest = &record[at..];
            let digits = match b {
                b'0'..=b'9' | b'+' | b'-' | b'.' => {
                    let Some((n, len)) = Number::find(rest, at) else {
                        return false;
                    };
                    if array.is_some() {
                        self.parts.push(Piece::Shift(self.numbers.len() as u8));
                    } else if text.is_some() {
                        return false;
                    }
                    self.numbers.push(n);
                    if self.numbers.len() > NUMBERS_MAX {
                        return false;
                    }
                    at..at + len
                }
                b'/' => {
                    let mut lex = Lexer { buf: rest, pos: 0 };
                    let Some(name @ Obj::Name(_)) = lex.object(false) else {
                        return false;
                    };
                    if text.is_some()
                        || array.is_some()
                        || !rest.get(lex.pos).is_some_and(|b| is_space(*b))
                    {
                        return false;
                    }
                    self.objs.push(name);
                    at += lex.pos;
                    continue;
                }
                b'(' => {
                    let mut lex = Lexer { buf: rest, pos: 1 };
                    let Some(s) = lex.plain_literal() else {
                        return false;
                    };
                    if text.is_some() || self.objs.len() > objs || s.contains(&b'(') {
                        return false;
                    }
                    let r = [at as u16 + 1, (at + 1 + s.len()) as u16];
                    if array.is_some() {
                        self.parts.push(Piece::Text(r));
                    } else {
                        text = Some(Step::Show(r));
                    }
                    at..at + lex.pos
                }
                b'[' if array.is_none() && text.is_none() && self.objs.len() == objs => {
                    // Numbers before it would get lost.
                    if self.numbers.len() > nums {
                        return false;
                    }
                    array = Some(self.parts.len());
                    at += 1;
                    continue;
                }
                b']' => {
                    let Some(from) = array.take() else {
                        return false;
                    };
                    text = Some(Step::ShowParts([from as u16, self.parts.len() as u16]));
                    // Its numbers are no operands.
                    nums = self.numbers.len();
                    at += 1;
                    continue;
                }
                b'a'..=b'z' | b'A'..=b'Z' if array.is_none() => {
                    let len = rest.iter().take_while(|b| is_regular(**b)).count();
                    let word = &rest[..len];
                    let given = [self.numbers.len() - nums, self.objs.len() - objs];
                    let none = text.is_none() && given[1] == 0;
                    let starts = none && matches!((word, given[0]), (b"m", 2) | (b"re", 4));
                    let trace = path || starts;
                    if trace && matches!(word, b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re") {
                        if !none || !self.trace(word, nums, given[0], &mut shape) {
                            return false;
                        }
                        path = true;
                    } else {
                        if matches!(word, b"BI" | b"re" | b"m") {
                            return false;
                        }
                        self.finish(&mut shape);
                        if std::mem::take(&mut path) {
                            self.steps.push(Step::End);
                        }
                        let step = if let Some(step) = text.take() {
                            let fits = match step {
                                Step::Show(_) => word == b"Tj",
                                _ => word == b"TJ",
                            };
                            if !fits || given[0] > 0 {
                                return false;
                            }
                            step
                        } else {
                            let mut short = [0; 3];
                            for (s, w) in short.iter_mut().zip(word) {
                                *s = *w;
                            }
                            Step::Word {
                                word: short,
                                len: word.len().min(4) as u8,
                                nums: [nums as u16, self.numbers.len() as u16],
                                objs: [objs as u16, self.objs.len() as u16],
                            }
                        };
                        self.steps.push(step);
                    }
                    (nums, objs) = (self.numbers.len(), self.objs.len());
                    at += len;
                    continue;
                }
                _ => return false,
            };
            for i in digits.clone() {
                if record[i].is_ascii_digit() {
                    (self.least[i], self.more[i]) = (b'0', 9);
                }
            }
            at = digits.end;
        }
        self.finish(&mut shape);
        let nothing_left = nums == self.numbers.len() && objs == self.objs.len();
        nothing_left && text.is_none() && array.is_none() && path == open
    }

    // Follows an operator that builds paths, whose operands start at `nums`.
    fn trace(
        &mut self,
        word: &[u8],
        nums: usize,
        given: usize,
        shape: &mut Option<[usize; 2]>,
    ) -> bool {
        let n = |i: usize| (nums + 2 * i) as u8;
        if word == b"m" {
            // A move after a move would replace it.
            if given != 2 || shape.is_some() && self.verbs.last() == Some(&Verb::Move) {
                return false;
            }
            self.finish(shape);
            *shape = Some([self.verbs.len(), self.points.len()]);
            self.verbs.push(Verb::Move);
            self.points.push(n(0));
            return true;
        }
        if word == b"re" {
            if given != 4 || shape.is_some() && self.verbs.last() == Some(&Verb::Move) {
                return false;
            }
            self.finish(shape);
            self.steps.push(Step::Rect(nums as u8));
            return true;
        }
        // After a close, drawing goes on from where the subpath began.
        let (Some(_), Some(&last)) = (&shape, self.points.last()) else {
            return false;
        };
        if self.verbs.last() == Some(&Verb::Close) {
            return false;
        }
        match (word, given) {
            (b"l", 2) => {
                self.verbs.push(Verb::Line);
                self.points.push(n(0));
            }
            (b"c", 6) => {
                self.verbs.push(Verb::Curve);
                self.points.extend([n(0), n(1), n(2)]);
            }
            (b"v", 4) => {
                self.verbs.push(Verb::Curve);
                self.points.extend([last, n(0), n(1)]);
            }
            (b"y", 4) => {
                self.verbs.push(Verb::Curve);
                self.points.extend([n(0), n(1), n(1)]);
            }
            (b"h", 0) => self.verbs.push(Verb::Close),
            _ => return false,
        }
        true
    }

    fn finish(&mut self, shape: &mut Option<[usize; 2]>) {
        if let Some([verbs, points]) = shape.take() {
            self.steps.push(Step::Shape {
                verbs: [verbs as u16, self.verbs.len() as u16],
                points: [points as u16, self.points.len() as u16],
            });
        }
    }

    // Whether a record is written like this one.
    #[inline]
    fn fits(&self, record: &[u8]) -> bool {
        let ask = self.least.iter().zip(&self.more);
        let other = record.iter().zip(ask).fold(0u8, |other, (b, (l, m))| {
            other | u8::from(b.wrapping_sub(*l) > *m)
        });
        other == 0
    }
}

/// The form of the records that were read last.
#[derive(Debug)]
pub(crate) struct Alike {
    form: Form,
    ready: bool,
    /// Where the record being read began, and how long the last one was.
    from: Option<usize>,
    len: usize,
    trust: u32,
}

impl Default for Alike {
    fn default() -> Self {
        Self {
            form: Form::default(),
            ready: false,
            from: None,
            len: 0,
            trust: TRUST,
        }
    }
}

impl Alike {
    /// Other bytes follow. The form stays: they may go on in the same way.
    pub(crate) fn restart(&mut self) {
        (self.from, self.len, self.trust) = (None, 0, TRUST);
    }
}

impl Tape {
    /// A record ends at `at`, within a path or not. Reads those after it as
    /// long as they are written alike, up to `stop` or a little further.
    /// Returns where the first one starts that is not.
    #[inline]
    pub(crate) fn alike(&mut self, data: &[u8], at: usize, stop: usize, open: bool) -> usize {
        let mut a = std::mem::take(&mut self.alike);
        let mut to = at;
        if a.ready && a.form.open == open {
            to = self.repeat(&a.form, data, at, stop);
        }
        if to == at {
            let len = a.from.map_or(0, |from| at - from);
            if len == a.len && len > 0 && len <= RECORD_BYTES_MAX && a.trust > 0 {
                a.trust -= 1;
                a.ready = a.form.make(&data[at - len..at], open);
                if a.ready {
                    to = self.repeat(&a.form, data, at, stop);
                }
                // One that was of use makes up for others.
                if to > at + 4 * len {
                    a.trust = TRUST;
                }
            }
            a.len = len;
        }
        a.from = Some(to);
        self.alike = a;
        to
    }

    fn repeat(&mut self, form: &Form, data: &[u8], mut at: usize, stop: usize) -> usize {
        let len = form.least.len();
        let mut values = [0.0; NUMBERS_MAX];
        // All records share the names of the first: other threads count them
        // too, and would wait for each other.
        let objs = self.objs.len() as u32;
        while at < stop
            && let Some(record) = data.get(at..at + len + MARGIN_BYTES)
            && form.fits(&record[..len])
        {
            for (v, n) in values.iter_mut().zip(&form.numbers) {
                *v = n.read(record);
            }
            if self.objs.len() == objs as usize {
                self.objs.extend_from_slice(&form.objs);
            }
            self.add(form, record, &values, objs);
            at += len;
        }
        at
    }

    #[inline(always)]
    fn add(&mut self, form: &Form, record: &[u8], values: &[f64; NUMBERS_MAX], first_obj: u32) {
        for step in &form.steps {
            match *step {
                Step::Shape { verbs, points } => {
                    let t = &mut self.tracer;
                    t.begin();
                    t.path.verbs.extend_from_slice(part(&form.verbs, verbs));
                    let points = part(&form.points, points).iter().map(|i| {
                        let i = usize::from(*i);
                        [values[i & 127], values[(i + 1) & 127]]
                    });
                    let from = t.path.pts.len();
                    t.path.pts.extend(points);
                    let points = &t.path.pts[from..];
                    t.start = points[0];
                    let mut b = t.bounds;
                    for p in points {
                        grow(&mut b, *p);
                    }
                    t.bounds = b;
                }
                Step::Rect(i) => {
                    let i = usize::from(i);
                    self.tracer.follow(b"re", &values[i..i + 4]);
                }
                Step::End => self.end_path(&mut true),
                Step::Show(r) => {
                    let from = self.bytes.len() as u32;
                    self.bytes.extend_from_slice(part(record, r));
                    self.ops.push(Op::Show([from, self.bytes.len() as u32]));
                }
                Step::ShowParts(r) => {
                    let from = self.parts.len() as u32;
                    for p in part(&form.parts, r) {
                        self.parts.push(match *p {
                            Piece::Shift(i) => Part::Shift(values[usize::from(i) & 127]),
                            Piece::Text(r) => {
                                let from = self.bytes.len() as u32;
                                self.bytes.extend_from_slice(part(record, r));
                                Part::Text([from, self.bytes.len() as u32])
                            }
                        });
                    }
                    self.ops
                        .push(Op::ShowParts([from, self.parts.len() as u32]));
                }
                Step::Word {
                    word,
                    len,
                    nums,
                    objs,
                } => {
                    let from = self.nums.len() as u32;
                    self.nums.extend_from_slice(part(values, nums));
                    self.ops.push(Op::Word {
                        word,
                        len,
                        nums: [from, self.nums.len() as u32],
                        objs: objs.map(|i| first_obj + u32::from(i)),
                    });
                }
            }
        }
        self.rest = [self.nums.len(), self.objs.len()];
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use crate::tape::{Op, Tape};
    use std::fmt::Write;

    struct Dice(u64);

    impl Dice {
        fn roll(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 20) as usize % n
        }
    }

    // A record as a pattern: 9 stands for any digit.
    fn pattern(d: &mut Dice) -> String {
        let mut s = String::new();
        let number = |d: &mut Dice| {
            let digits = |n| "9".repeat(n);
            let sign = ["", "", "", "-", "+", "--"][d.roll(6)];
            let (whole, part) = (d.roll(9), d.roll(9));
            let point = if whole == 0 || d.roll(3) > 0 { "." } else { "" };
            let part = if point.is_empty() { 0 } else { part.max(1) };
            format!("{sign}{}{point}{}", digits(whole), digits(part))
        };
        for _ in 0..=d.roll(5) {
            let kinds: &[(&str, usize)] = &[
                ("m", 2),
                ("l", 2),
                ("c", 6),
                ("v", 4),
                ("y", 4),
                ("h", 0),
                ("re", 4),
                ("rg", 3),
                ("w", 1),
                ("/F9 9 Tf", 0),
                ("(ab9-9) Tj", 0),
                ("[(a9) 9 -9.9 (b)] TJ", 0),
                ("[9 9] 9 d", 0),
                ("<9999> Tj", 0),
                ("(a\\\\9) Tj", 0),
                ("BT", 0),
                ("W n", 0),
                ("% 9\n", 0),
            ];
            let path = ["9.9 9.9 m 99 9 l 9 99 l h", "9 9 m 9 9 9 9 v 9 9 9 9 y"];
            match d.roll(3) {
                0 => {
                    s += path[d.roll(2)];
                    s += [" ", "\n", "  "][d.roll(3)];
                }
                _ => {
                    let (word, n) = kinds[d.roll(kinds.len())];
                    let n = if d.roll(12) == 0 { d.roll(7) } else { n };
                    for _ in 0..n {
                        s += &number(d);
                        s += [" ", "\n", "\r\n"][d.roll(3)];
                    }
                    s += word;
                    s += [" ", "\n"][d.roll(2)];
                }
            }
        }
        s += ["f", "S", "h f*", "ET", "Q", "h", "h", "0 0 9 9 re"][d.roll(8)];
        s += [" ", "\n"][d.roll(2)];
        s
    }

    fn read(data: &[u8], trust: u32) -> (String, usize) {
        let mut tape = Tape::default();
        tape.alike.trust = trust;
        let end = tape.read(data, 0, usize::MAX, false);
        // Records share their names, so it is not told where those lie.
        let left = &tape.objs[tape.rest[1]..];
        let mut s = format!("{end:?} {:?} {left:?}", tape.rest[0]);
        let forms = usize::from(tape.alike.ready);
        for op in &tape.ops {
            if let Op::Word {
                word,
                len,
                nums,
                objs,
            } = op
            {
                let objs = &tape.objs[objs[0] as usize..objs[1] as usize];
                write!(s, "\n{word:?} {len} {nums:?} {objs:?}").unwrap();
            } else {
                write!(s, "\n{op:?}").unwrap();
            }
        }
        let bits: Vec<u64> = tape.nums.iter().map(|v| v.to_bits()).collect();
        write!(s, "\n{bits:?} {:?}", tape.bytes).unwrap();
        write!(s, "\n{:?} {:?} {:?}", tape.parts, tape.runs, tape.tracer).unwrap();
        (s, forms)
    }

    #[test]
    fn forms_read_alike() {
        let mut d = Dice(0x2545_f491_4f6c_dd1d);
        let mut forms = 0;
        for round in 0..3000 {
            let mut data = String::from("q\n");
            for _ in 0..=d.roll(2) {
                let records: Vec<String> = (0..=d.roll(2)).map(|_| pattern(&mut d)).collect();
                for i in 0..d.roll(60) {
                    data += &records[i % records.len()];
                    if d.roll(40) == 0 {
                        data += "9 ";
                    }
                }
            }
            let mut data = data.into_bytes();
            for b in &mut data {
                if *b == b'9' {
                    *b = b"0123456789"[d.roll(10)];
                }
            }
            data.truncate(data.len() - d.roll(20).min(data.len()));
            let (with, made) = read(&data, super::TRUST);
            let (without, _) = read(&data, 0);
            assert_eq!(with, without, "{round}: {}", data.escape_ascii());
            forms += made;
        }
        assert!(forms > 300, "{forms}");
    }
}
