//! Writes the text of the first pages of real files, each character with its
//! glyph, place and box, for `tools/compare_fonts.py`, which compares it with
//! other readers say.
#![allow(clippy::expect_used)]
use super::*;
use crate::lex::{Lexer, Tok};
use crate::path::{Verb, grow};
use std::fmt::Write as _;

/// Operators run by the dump.
const DUMP_OPERATORS_MAX: usize = 2_000_000;
const DUMP_CHARS_MAX: usize = 200_000;

#[derive(Clone)]
struct State {
    ctm: Matrix,
    font: Option<(Arc<Font>, Arc<Dict>)>,
    size: f64,
    char_space: f64,
    word_space: f64,
    scale: f64,
    leading: f64,
    rise: f64,
}

struct Dump<'a> {
    doc: &'a Document,
    out: String,
    operators: usize,
    chars: usize,
    outline_time: std::time::Duration,
    load_time: std::time::Duration,
    loads: usize,
    seen: std::collections::HashSet<usize>,
}

/// The box around the drawn curves, without their controls.
fn extents(p: &Path) -> [f64; 4] {
    let mut b = crate::path::EMPTY;
    let mut at = [0.0; 2];
    let mut points = p.pts.iter();
    for v in &p.verbs {
        match v {
            Verb::Move | Verb::Line => {
                at = *points.next().expect("point");
                grow(&mut b, at);
            }
            Verb::Curve => {
                let [a, c, d] = [0; 3].map(|_| *points.next().expect("point"));
                for i in 1..=32 {
                    let (t, u) = (f64::from(i) / 32.0, 1.0 - f64::from(i) / 32.0);
                    let f = |k: usize| {
                        u * u * u * at[k]
                            + 3.0 * u * u * t * a[k]
                            + 3.0 * u * t * t * c[k]
                            + t * t * t * d[k]
                    };
                    grow(&mut b, [f(0), f(1)]);
                }
                at = d;
            }
            Verb::Close => {}
        }
    }
    b
}

impl Dump<'_> {
    fn show(&mut self, s: &State, tm: &mut Matrix, text: &[u8], buffer: &mut Vec<Char>) {
        let Some((font, dict)) = &s.font else { return };
        font.decode(text, buffer);
        for c in buffer.iter() {
            self.chars += 1;
            if self.chars > DUMP_CHARS_MAX {
                return;
            }
            let start = std::time::Instant::now();
            let path = font.outline(c.glyph);
            self.outline_time += start.elapsed();
            let at = Matrix([s.size * s.scale, 0.0, 0.0, s.size, 0.0, s.rise])
                .then(tm)
                .then(&s.ctm);
            let o = at.apply([-c.origin[0], -c.origin[1]]);
            let gid = match &font.kind {
                Kind::Simple(f) => f.glyph(c.code as u8).map(|g| g.1),
                Kind::Composite(f) => f.glyph(c.glyph).map(|g| g.1),
                Kind::None => Some(c.code),
            };
            let b = path.map(|p| extents(&p));
            let _ = writeln!(
                self.out,
                "C {:x} {} {} {} {:.3} {:.3} {:.5} {}",
                Arc::as_ptr(dict) as usize,
                c.code,
                c.glyph,
                gid.map_or(-1, i64::from),
                o[0],
                o[1],
                c.width,
                b.map_or("-".to_owned(), |b| format!(
                    "{:.5} {:.5} {:.5} {:.5}",
                    b[0], b[1], b[2], b[3]
                )),
            );
            let word = if c.len == 1 && c.code == 32 {
                s.word_space
            } else {
                0.0
            };
            let (dx, dy) = if font.vertical {
                (0.0, c.vertical * s.size + s.char_space + word)
            } else {
                ((c.width * s.size + s.char_space + word) * s.scale, 0.0)
            };
            *tm = Matrix::translate(dx, dy).then(tm);
        }
    }

    fn font(&mut self, resources: &Obj, name: &[u8]) -> Option<(Arc<Font>, Arc<Dict>)> {
        let fonts = self.doc.get(resources.dict()?, b"Font");
        let dict = self.doc.get(fonts.dict()?, name).dict()?.clone();
        let start = std::time::Instant::now();
        let font = self.doc.fonts.get(self.doc, &dict);
        if self.seen.insert(Arc::as_ptr(&dict) as usize) {
            self.load_time += start.elapsed();
            self.loads += 1;
            let child = match self.doc.get(&dict, b"DescendantFonts") {
                Obj::Arr(a) => a.first().and_then(|o| self.doc.resolve(o).dict().cloned()),
                _ => None,
            };
            let holder = child.unwrap_or_else(|| dict.clone());
            let descriptor = self.doc.get(&holder, b"FontDescriptor");
            let file = descriptor.dict().and_then(|d| {
                [&b"FontFile"[..], b"FontFile2", b"FontFile3"]
                    .iter()
                    .find_map(|k| match d.raw(k) {
                        Some(Obj::Ref(n)) => Some(*n),
                        _ => None,
                    })
            });
            let name = self.doc.get(&dict, b"BaseFont");
            let kind = match &font.kind {
                Kind::None => "type3",
                Kind::Simple(_) => "simple",
                Kind::Composite(_) => "composite",
            };
            let _ = writeln!(
                self.out,
                "F {:x} {kind} {} {}",
                Arc::as_ptr(&dict) as usize,
                file.unwrap_or(0),
                String::from_utf8_lossy(name.name().unwrap_or(b""))
                    .replace(char::is_whitespace, "_"),
            );
        }
        Some((font, dict))
    }

    fn run(&mut self, content: &[u8], resources: &Obj, mut s: State, depth: u32) {
        let mut stack = Vec::new();
        let mut args: Vec<Obj> = Vec::new();
        let (mut tm, mut line) = (Matrix::IDENTITY, Matrix::IDENTITY);
        let mut buffer = Vec::new();
        let mut lex = Lexer::new(content, 0);
        while self.operators < DUMP_OPERATORS_MAX && self.chars < DUMP_CHARS_MAX {
            if let Some(o) = lex.object(false) {
                args.push(o);
                continue;
            }
            let op = match lex.token() {
                Tok::Word(w) => w,
                Tok::End => break,
                _ => continue,
            };
            self.operators += 1;
            let n = |k: usize| args.get(k).and_then(Obj::num).unwrap_or(0.0);
            let matrix = || Matrix([n(0), n(1), n(2), n(3), n(4), n(5)]);
            let next = |line: &mut Matrix, tm: &mut Matrix, x: f64, y: f64| {
                *line = Matrix::translate(x, y).then(line);
                *tm = *line;
            };
            match op {
                b"q" => stack.push(s.clone()),
                b"Q" => s = stack.pop().unwrap_or(s),
                b"cm" => s.ctm = matrix().then(&s.ctm),
                b"BT" => (tm, line) = (Matrix::IDENTITY, Matrix::IDENTITY),
                b"Tf" => {
                    if let Some(name) = args.first().and_then(Obj::name) {
                        s.font = self.font(resources, name);
                    }
                    s.size = n(1);
                }
                b"Tc" => s.char_space = n(0),
                b"Tw" => s.word_space = n(0),
                b"Tz" => s.scale = n(0) / 100.0,
                b"TL" => s.leading = n(0),
                b"Ts" => s.rise = n(0),
                b"Td" => next(&mut line, &mut tm, n(0), n(1)),
                b"TD" => {
                    s.leading = -n(1);
                    next(&mut line, &mut tm, n(0), n(1));
                }
                b"Tm" => (tm, line) = (matrix(), matrix()),
                b"T*" => next(&mut line, &mut tm, 0.0, -s.leading),
                b"Tj" | b"'" | b"\"" => {
                    if op != b"Tj" {
                        next(&mut line, &mut tm, 0.0, -s.leading);
                    }
                    if op == b"\"" {
                        (s.word_space, s.char_space) = (n(0), n(1));
                    }
                    if let Some(Obj::Str(t)) = args.last() {
                        self.show(&s, &mut tm, t, &mut buffer);
                    }
                }
                b"TJ" => {
                    for o in args.first().and_then(Obj::arr).map_or(&[][..], |a| &a[..]) {
                        if let Obj::Str(t) = o {
                            self.show(&s, &mut tm, t, &mut buffer);
                        } else if let Some(v) = o.num() {
                            let d = -v / 1000.0 * s.size;
                            let vertical = s.font.as_ref().is_some_and(|f| f.0.vertical);
                            let step = if vertical {
                                [0.0, d]
                            } else {
                                [d * s.scale, 0.0]
                            };
                            tm = Matrix::translate(step[0], step[1]).then(&tm);
                        }
                    }
                }
                b"Do" if depth < 8 => {
                    let form = resources
                        .dict()
                        .map(|r| self.doc.get(r, b"XObject"))
                        .and_then(|x| Some(self.doc.get(x.dict()?, args.first()?.name()?)));
                    if let Some(f) = form.as_ref().and_then(Obj::stream)
                        && self.doc.get(&f.dict, b"Subtype").name() == Some(b"Form")
                    {
                        let mut s = s.clone();
                        let m = self.doc.nums(&self.doc.get(&f.dict, b"Matrix"), 6);
                        if let Some(m) = m.and_then(|m| Matrix::from_slice(&m)) {
                            s.ctm = m.then(&s.ctm);
                        }
                        let own = self.doc.get(&f.dict, b"Resources");
                        let own = if own.is_null() {
                            resources.clone()
                        } else {
                            own
                        };
                        let data = decode_plain(self.doc, f, 1 << 26);
                        self.run(&data, &own, s, depth + 1);
                    }
                }
                b"BI" => {
                    // Skip an inline image, roughly.
                    lex.pos =
                        crate::doc::find(content, b"EI", lex.pos).map_or(content.len(), |p| p + 2);
                }
                _ => {}
            }
            args.clear();
        }
    }
}

fn dump(path: &std::path::Path) -> Option<String> {
    let doc = Document::open(std::fs::read(path).ok()?).ok()?;
    let page = doc.page(1).ok()?;
    let mut data = Vec::new();
    match doc.get(&page.dict, b"Contents") {
        Obj::Stream(s) => data = decode_plain(&doc, &s, 1 << 27),
        Obj::Arr(a) => {
            for o in a.iter() {
                if let Some(s) = doc.resolve(o).stream() {
                    data.extend(decode_plain(&doc, s, 1 << 27));
                    data.push(b'\n');
                }
            }
        }
        _ => {}
    }
    let mut d = Dump {
        doc: &doc,
        out: String::new(),
        operators: 0,
        chars: 0,
        outline_time: std::time::Duration::ZERO,
        load_time: std::time::Duration::ZERO,
        loads: 0,
        seen: std::collections::HashSet::new(),
    };
    let start = State {
        ctm: Matrix::IDENTITY,
        font: None,
        size: 0.0,
        char_space: 0.0,
        word_space: 0.0,
        scale: 1.0,
        leading: 0.0,
        rise: 0.0,
    };
    let clock = std::time::Instant::now();
    d.run(&data, &page.resources, start, 0);
    let _ = writeln!(
        d.out,
        "T fonts {} load_us {} outline_us {} total_us {}",
        d.loads,
        d.load_time.as_micros(),
        d.outline_time.as_micros(),
        clock.elapsed().as_micros()
    );
    Some(d.out)
}

/// `FONT_DUMP_IN` is a file with one path per line; `FONT_DUMP_OUT` a folder.
#[test]
#[ignore = "needs a corpus of its own"]
fn dump_corpus() {
    let list = std::fs::read_to_string(std::env::var("FONT_DUMP_IN").expect("list")).expect("list");
    let out = std::path::PathBuf::from(std::env::var("FONT_DUMP_OUT").expect("folder"));
    let paths: Vec<&str> = list.lines().collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some(p) = paths.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let p = std::path::Path::new(p);
                    let clock = std::time::Instant::now();
                    let text = dump(p).unwrap_or_default();
                    let ms = clock.elapsed().as_millis();
                    let name = p.file_stem().expect("name").to_string_lossy().into_owned();
                    std::fs::write(out.join(name + ".txt"), format!("{text}M {ms}\n"))
                        .expect("write");
                }
            });
        }
    });
}
