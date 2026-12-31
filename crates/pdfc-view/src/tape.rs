//! Content streams read ahead of being run: operators with their operands,
//! and the paths already put together.
use crate::alike::Alike;
use crate::lex::{Lexer, is_regular, is_space, number, plain_number};
use crate::obj::{Name, Obj};
use crate::path::{EMPTY, Path, Verb, grow};
use std::sync::Arc;

/// Operands of one operator.
const OPERANDS_MAX: usize = 1 << 16;

/// Longer paths are taken to be of many subpaths written alike.
const LONG_VERBS_MIN: usize = 64;

// Whether what comes after an operator is likely to be written like what
// came before it.
fn ends_record(word: &[u8]) -> bool {
    matches!(
        word,
        b"f" | b"F" | b"f*" | b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*" | b"ET" | b"Q"
    )
}

/// Puts a path together from the operators that build it.
#[derive(Debug)]
pub(crate) struct Tracer {
    pub(crate) path: Path,
    /// Where the path being built begins: earlier ones share the arena.
    from: [usize; 2],
    pub(crate) bounds: [f64; 4],
    /// The path is one `re`.
    pub(crate) rect: bool,
    pub(crate) start: [f64; 2],
}

impl Default for Tracer {
    fn default() -> Self {
        Self {
            path: Path::default(),
            from: [0; 2],
            bounds: EMPTY,
            rect: false,
            start: [0.0; 2],
        }
    }
}

impl Tracer {
    pub(crate) fn is_empty(&self) -> bool {
        self.path.verbs.len() == self.from[0]
    }

    pub(crate) fn clear(&mut self) {
        self.path.clear();
        self.from = [0; 2];
        self.bounds = EMPTY;
        self.rect = false;
    }

    // Whether the path has more in it than a record would.
    fn is_long(&self) -> bool {
        self.path.verbs.len() - self.from[0] > LONG_VERBS_MIN
    }

    fn last(&self) -> Option<Verb> {
        if self.is_empty() {
            None
        } else {
            self.path.verbs.last().copied()
        }
    }

    // A move after a move replaces it.
    fn unmove(&mut self) {
        if self.last() == Some(Verb::Move) {
            self.path.verbs.pop();
            self.path.pts.pop();
        }
    }

    /// Starts a subpath of ordinary lines and curves.
    #[inline]
    pub(crate) fn begin(&mut self) {
        self.rect = false;
        self.unmove();
    }

    // After a close, drawing goes on from where the subpath began.
    fn reopen(&mut self) {
        if self.last() == Some(Verb::Close) {
            let [x, y] = self.start;
            self.path.move_to(x, y);
        }
    }

    pub(crate) fn close(&mut self) {
        if !self.is_empty() && self.last() != Some(Verb::Close) {
            self.path.close();
        }
    }

    fn curve(&mut self, a: [f64; 2], b: [f64; 2], c: [f64; 2]) {
        self.rect = false;
        if self.is_empty() {
            self.path.move_to(a[0], a[1]);
            self.start = a;
        }
        self.reopen();
        self.path.curve_to(a, b, c);
        for p in [a, b, c] {
            grow(&mut self.bounds, p);
        }
    }

    /// Follows one operator, unless it is not one that builds paths.
    #[inline]
    pub(crate) fn follow(&mut self, word: &[u8], n: &[f64]) -> bool {
        let k = n.len();
        // The last operands count when there are too many.
        let tail = |want: usize| (k >= want).then(|| &n[k - want..]);
        match word {
            b"m" => {
                if let Some(&[x, y]) = tail(2) {
                    self.rect = false;
                    self.unmove();
                    self.path.move_to(x, y);
                    self.start = [x, y];
                    grow(&mut self.bounds, [x, y]);
                }
            }
            b"l" => {
                if let Some(&[x, y]) = tail(2) {
                    self.rect = false;
                    if self.is_empty() {
                        self.path.move_to(x, y);
                        self.start = [x, y];
                    } else {
                        self.reopen();
                        self.path.line_to(x, y);
                    }
                    grow(&mut self.bounds, [x, y]);
                }
            }
            b"c" => {
                if let Some(&[a, b, c, d, e, f]) = tail(6) {
                    self.curve([a, b], [c, d], [e, f]);
                }
            }
            b"v" => {
                if let Some(&[c, d, e, f]) = tail(4) {
                    let p = match self.last() {
                        None => [c, d],
                        Some(Verb::Close) => self.start,
                        Some(_) => self.path.pts.last().copied().unwrap_or([c, d]),
                    };
                    self.curve(p, [c, d], [e, f]);
                }
            }
            b"y" => {
                if let Some(&[a, b, e, f]) = tail(4) {
                    self.curve([a, b], [e, f], [e, f]);
                }
            }
            b"h" => self.close(),
            b"re" => {
                if let Some(&[x, y, w, h]) = tail(4) {
                    self.rect = self.is_empty();
                    self.unmove();
                    self.path.rect(x, y, w, h);
                    self.start = [x, y];
                    grow(&mut self.bounds, [x, y]);
                    grow(&mut self.bounds, [x + w, y + h]);
                }
            }
            _ => return false,
        }
        true
    }

    /// Goes on with a piece that starts a subpath of its own.
    pub(crate) fn append(&mut self, run: &Run, from: &Path) {
        self.rect = run.rect && self.is_empty();
        self.unmove();
        let part = |r: [u32; 2]| r[0] as usize..r[1] as usize;
        self.path
            .verbs
            .extend_from_slice(&from.verbs[part(run.verbs)]);
        self.path.pts.extend_from_slice(&from.pts[part(run.pts)]);
        self.start = run.start;
        let b = run.bounds;
        if b[0] <= b[2] {
            grow(&mut self.bounds, [b[0], b[1]]);
            grow(&mut self.bounds, [b[2], b[3]]);
        }
    }

    // Closes off the path, which stays in the arena.
    fn cut(&mut self) -> Run {
        let to = [self.path.verbs.len(), self.path.pts.len()];
        let run = Run {
            verbs: [self.from[0] as u32, to[0] as u32],
            pts: [self.from[1] as u32, to[1] as u32],
            bounds: self.bounds,
            start: self.start,
            rect: self.rect,
        };
        self.from = to;
        self.bounds = EMPTY;
        self.rect = false;
        run
    }
}

/// A piece of a path that starts with a move.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Run {
    verbs: [u32; 2],
    pts: [u32; 2],
    bounds: [f64; 4],
    start: [f64; 2],
    rect: bool,
}

/// Part of a `TJ` array.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Part {
    Shift(f64),
    Text([u32; 2]),
}

/// An operator.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Op {
    /// One of [`Tape::runs`].
    Path(u32),
    /// `Tj` with these bytes.
    Show([u32; 2]),
    /// `TJ` with these parts.
    ShowParts([u32; 2]),
    /// Any other: its first bytes and length, and where its operands are.
    Word {
        word: [u8; 3],
        len: u8,
        nums: [u32; 2],
        objs: [u32; 2],
    },
}

/// Why reading stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum End {
    /// Everything was read.
    Done,
    /// Enough was read; go on here.
    More(usize),
    /// What begins here does not end in these bytes.
    Open(usize),
    /// An inline image, past its `BI`.
    Image(usize),
}

/// Operators in the order they come.
#[derive(Debug, Default)]
pub(crate) struct Tape {
    pub(crate) ops: Vec<Op>,
    pub(crate) nums: Vec<f64>,
    pub(crate) objs: Vec<Obj>,
    pub(crate) bytes: Vec<u8>,
    pub(crate) parts: Vec<Part>,
    pub(crate) runs: Vec<Run>,
    pub(crate) tracer: Tracer,
    /// Where the operands without an operator begin.
    pub(crate) rest: [usize; 2],
    name: Option<Name>,
    pub(crate) alike: Alike,
}

// A string or array that may go straight to a text operator.
#[derive(Clone, Copy)]
enum Held {
    Nothing,
    Text([u32; 2]),
    Parts([u32; 2]),
}

impl Tape {
    pub(crate) fn clear(&mut self) {
        self.ops.clear();
        self.nums.clear();
        self.objs.clear();
        self.bytes.clear();
        self.parts.clear();
        self.runs.clear();
        self.tracer.clear();
        self.rest = [0; 2];
        self.alike.restart();
    }

    // Reads the string whose delimiter is at `lex`.
    fn text(&mut self, lex: &mut Lexer<'_>) -> [u32; 2] {
        let from = self.bytes.len() as u32;
        let hex = lex.buf[lex.pos] == b'<';
        lex.pos += 1;
        if hex {
            let s = lex.hex_string();
            self.bytes.extend_from_slice(&s);
        } else if let Some(s) = lex.plain_literal() {
            self.bytes.extend_from_slice(s);
        } else {
            let s = lex.literal();
            self.bytes.extend_from_slice(&s);
        }
        [from, self.bytes.len() as u32]
    }

    // An array of nothing but numbers and strings.
    fn array(&mut self, lex: &mut Lexer<'_>) -> Option<[u32; 2]> {
        let (from, bytes, at) = (self.parts.len(), self.bytes.len(), lex.pos);
        lex.pos += 1;
        loop {
            lex.skip_space();
            let part = match lex.buf.get(lex.pos) {
                Some(b']') => {
                    lex.pos += 1;
                    return Some([from as u32, self.parts.len() as u32]);
                }
                Some(b'(') => Some(Part::Text(self.text(lex))),
                Some(b'<') if lex.buf.get(lex.pos + 1) != Some(&b'<') => {
                    Some(Part::Text(self.text(lex)))
                }
                Some(b'0'..=b'9' | b'+' | b'-' | b'.') => match number(&lex.buf[lex.pos..]) {
                    Some((v, _, _, n))
                        if !matches!(lex.buf.get(lex.pos + n), Some(b'e' | b'E')) =>
                    {
                        lex.pos += n;
                        Some(Part::Shift(v))
                    }
                    _ => None,
                },
                _ => None,
            };
            if let Some(p) = part {
                self.parts.push(p);
            } else {
                self.parts.truncate(from);
                self.bytes.truncate(bytes);
                lex.pos = at;
                return None;
            }
        }
    }

    pub(crate) fn text_of(&self, r: [u32; 2]) -> &[u8] {
        &self.bytes[r[0] as usize..r[1] as usize]
    }

    fn string(&self, r: [u32; 2]) -> Obj {
        Obj::Str(Arc::from(&self.bytes[r[0] as usize..r[1] as usize]))
    }

    // What was held turns out to be an ordinary operand.
    fn release(&mut self, held: &mut Held) {
        let o = match std::mem::replace(held, Held::Nothing) {
            Held::Nothing => return,
            Held::Text(r) => self.string(r),
            Held::Parts(r) => Obj::Arr(Arc::new(
                self.parts[r[0] as usize..r[1] as usize]
                    .iter()
                    .map(|p| match p {
                        Part::Shift(v) => Obj::Real(*v),
                        Part::Text(r) => self.string(*r),
                    })
                    .collect(),
            )),
        };
        self.objs.push(o);
    }

    /// Reads the operators of `step` bytes from `at`. With `last`,
    /// nothing follows these bytes. The operands of the first operator may
    /// have come before.
    pub(crate) fn read(&mut self, data: &[u8], at: usize, step: usize, last: bool) -> End {
        let mut lex = Lexer { buf: data, pos: at };
        let stop = at.saturating_add(step);
        let mut held = Held::Nothing;
        // Whether a path is being put together here.
        let mut open = false;
        self.rest = [self.nums.len(), self.objs.len()];
        let end = loop {
            // White space and comments.
            let from = lex.pos;
            lex.skip_space();
            let Some(&b) = data.get(lex.pos) else {
                let cut = !last && data[from.min(data.len())..].contains(&b'%');
                let ended = matches!(data.last(), Some(b'\n' | b'\r'));
                break if cut && !ended {
                    End::Open(from)
                } else {
                    End::Done
                };
            };
            let begin = lex.pos;
            match b {
                b'0'..=b'9' | b'+' | b'-' | b'.' => {
                    if open && self.nums.len() == self.rest[0] && self.objs.len() == self.rest[1] {
                        lex.pos = self.segments(data, begin, stop);
                        if lex.pos >= stop {
                            self.end_path(&mut open);
                            break End::More(lex.pos);
                        }
                        if lex.pos > begin {
                            continue;
                        }
                    }
                    let rest = &data[lex.pos..];
                    let mut read = plain_number(rest);
                    if read.1 == 0 {
                        read = number(rest).map_or((0.0, 0), |n| (n.0, n.3));
                    }
                    let (v, n) = read;
                    if n > 0 {
                        lex.pos += n;
                        if lex.pos == data.len() && !last {
                            break End::Open(begin);
                        }
                        if self.nums.len() - self.rest[0] < OPERANDS_MAX {
                            self.nums.push(v);
                        }
                    } else {
                        lex.pos += 1;
                    }
                    continue;
                }
                b'/' | b'(' | b'<' | b'[' => {
                    let first = matches!(held, Held::Nothing) && self.objs.len() == self.rest[1];
                    let dict = b == b'<' && data.get(lex.pos + 1) == Some(&b'<');
                    let kept;
                    if first && (b == b'(' || b == b'<' && !dict) {
                        kept = Held::Text(self.text(&mut lex));
                    } else if first
                        && b == b'['
                        && let Some(r) = self.array(&mut lex)
                    {
                        kept = Held::Parts(r);
                    } else {
                        let o = if b == b'/' {
                            Some(self.name(&mut lex))
                        } else {
                            lex.object(false)
                        };
                        if lex.pos < data.len() || last {
                            self.release(&mut held);
                            if let Some(o) = o
                                && self.objs.len() - self.rest[1] < OPERANDS_MAX
                            {
                                self.objs.push(o);
                            }
                        }
                        kept = held;
                    }
                    if lex.pos >= data.len() && !last {
                        break End::Open(begin);
                    }
                    held = kept;
                    if lex.pos == begin {
                        lex.pos += 1;
                    }
                    continue;
                }
                _ if !is_regular(b) => {
                    lex.pos += 1;
                    continue;
                }
                _ => {}
            }
            while data.get(lex.pos).is_some_and(|c| is_regular(*c)) {
                lex.pos += 1;
            }
            if lex.pos == data.len() && !last {
                break End::Open(begin);
            }
            let word = &data[begin..lex.pos];
            let nums = [self.rest[0] as u32, self.nums.len() as u32];
            // The first operator is never put together with others: some of
            // its operands may be elsewhere.
            let first = self.ops.is_empty();
            if !first && (open || matches!(word, b"m" | b"re")) {
                let (tracer, nums) = (&mut self.tracer, &self.nums[self.rest[0]..]);
                // A path starts with an operator that has what it needs.
                let sound = open || nums.len() >= 2 * word.len();
                if sound && tracer.follow(word, nums) {
                    self.release(&mut held);
                    self.objs.truncate(self.rest[1]);
                    self.nums.truncate(self.rest[0]);
                    open = true;
                    if data[begin..lex.pos] == *b"re" && self.tracer.is_long() {
                        lex.pos = self.alike(data, lex.pos, stop, true);
                    }
                    if lex.pos >= stop {
                        self.end_path(&mut open);
                        break End::More(lex.pos);
                    }
                    continue;
                }
            }
            self.end_path(&mut open);
            if word == b"BI" {
                self.objs.truncate(self.rest[1]);
                self.nums.truncate(self.rest[0]);
                return End::Image(lex.pos);
            }
            let op = match held {
                Held::Text(r) if !first && word == b"Tj" => Op::Show(r),
                Held::Parts(r) if !first && word == b"TJ" => Op::ShowParts(r),
                _ => {
                    self.release(&mut held);
                    let mut short = [0; 3];
                    for (s, w) in short.iter_mut().zip(word) {
                        *s = *w;
                    }
                    Op::Word {
                        word: short,
                        len: word.len().min(4) as u8,
                        nums,
                        objs: [self.rest[1] as u32, self.objs.len() as u32],
                    }
                }
            };
            held = Held::Nothing;
            self.ops.push(op);
            self.rest = [self.nums.len(), self.objs.len()];
            if ends_record(&data[begin..lex.pos]) {
                lex.pos = self.alike(data, lex.pos, stop, false);
            }
            if lex.pos >= stop {
                return End::More(lex.pos);
            }
        };
        self.end_path(&mut open);
        self.release(&mut held);
        end
    }

    // Follows a path as far as it is written the ordinary way, up to `stop`
    // or a little further. Returns where the first segment that is not
    // starts.
    fn segments(&mut self, data: &[u8], mut at: usize, stop: usize) -> usize {
        while at < stop {
            let t = &mut self.tracer;
            let mut n = [0.0; 6];
            let mut count = 0;
            let mut p = at;
            let op = loop {
                while data.get(p).is_some_and(|b| is_space(*b)) {
                    p += 1;
                }
                let Some(&b) = data.get(p) else {
                    return at;
                };
                if b > b'9' {
                    break b;
                }
                let (v, len) = plain_number(&data[p..]);
                if len == 0 {
                    return at;
                }
                let Some(to) = n.get_mut(count) else {
                    return at;
                };
                *to = v;
                count += 1;
                p += len;
            };
            if !data.get(p + 1).is_some_and(|b| is_space(*b)) {
                return at;
            }
            match (op, count) {
                (b'm', 2) => t.follow(b"m", &n[..2]),
                (b'l', 2) => t.follow(b"l", &n[..2]),
                (b'c', 6) => t.follow(b"c", &n),
                (b'v', 4) => t.follow(b"v", &n[..4]),
                (b'y', 4) => t.follow(b"y", &n[..4]),
                (b'h', 0) => t.follow(b"h", &[]),
                _ => return at,
            };
            at = p + 1;
            // Paths of many subpaths.
            if op == b'h' && self.tracer.is_long() {
                at = self.alike(data, at, stop, true);
            }
        }
        at
    }

    pub(crate) fn end_path(&mut self, open: &mut bool) {
        if std::mem::take(open) {
            let run = self.tracer.cut();
            self.ops.push(Op::Path(self.runs.len() as u32));
            self.runs.push(run);
        }
    }

    // Names come back again and again.
    fn name(&mut self, lex: &mut Lexer<'_>) -> Obj {
        let rest = &lex.buf[lex.pos + 1..];
        if let Some(n) = &self.name
            && rest.starts_with(n.bytes())
            && rest.get(n.bytes().len()).is_some_and(|b| is_space(*b))
        {
            lex.pos += 1 + n.bytes().len();
            return Obj::Name(n.clone());
        }
        let o = lex.object(false).unwrap_or_default();
        if let Obj::Name(n) = &o {
            self.name = Some(n.clone());
        }
        o
    }
}
