//! Pieces of large contents that can be run apart from what comes before.
//!
//! Contents run in order, since every operator may change what the next one
//! does. But most of a large page is shapes and text that leave little
//! behind: of a thousand colors only the last still counts afterwards. So the
//! one who runs the contents in order skips from piece to piece with the few
//! operators that count, and other threads run the pieces in full, each from
//! the state it starts with.
//!
//! [`Plan::of`] finds those operators. Where it is not sure, it finds none
//! and the piece is run in order.
use crate::obj::{Name, Obj};
use crate::tape::{Op, Tape};

/// Color spaces with names of their own in a piece.
const SPACES_MAX: usize = 16;
/// States saved inside one another.
const LEVELS_MAX: usize = 64;

/// What the piece before has to leave behind.
#[derive(Debug, Default)]
pub(crate) struct Plan {
    /// The operators that matter for what comes after, in order.
    pub(crate) ops: Vec<u32>,
    /// How many states saved before the piece it goes back to.
    pub(crate) pops: usize,
    /// Whether it uses up the path begun before it.
    pub(crate) paints: bool,
    /// Resources that must be color spaces.
    pub(crate) spaces: Vec<Name>,
}

/// What only counts until it is set again.
#[derive(Clone, Copy)]
enum Slot {
    Width,
    Cap,
    Join,
    Miter,
    Dash,
    CharSpace,
    WordSpace,
    Stretch,
    Leading,
    Rise,
    Mode,
    Font,
    // The space of the ink for fills and strokes, and the ink in it.
    Space,
    StrokeSpace,
    Ink,
    StrokeInk,
}
const SLOTS: usize = Slot::StrokeInk as usize + 1;
/// What text needs to tell where it ends.
const ADVANCE: [Slot; 4] = [Slot::Font, Slot::CharSpace, Slot::WordSpace, Slot::Stretch];

/// The operators that count of one saved state.
#[derive(Clone, Default)]
struct Level {
    /// All of these count.
    all: Vec<u32>,
    last: [Option<u32>; SLOTS],
    clips: bool,
}

impl Level {
    fn ops(&self) -> impl Iterator<Item = u32> + '_ {
        let last = self.last.iter().flatten();
        self.all.iter().chain(last).copied()
    }
}

/// Goes through a piece from start to end.
#[derive(Default)]
struct Walk {
    plan: Plan,
    /// The states saved in the piece, after the one it starts with.
    levels: Vec<Level>,
    level: Level,
    // Going back to states from before the piece.
    returns: Vec<u32>,
    // Since the last painting: the path, and whether it will clip.
    path: Vec<u32>,
    clip: bool,
    // What tells where the line of text begins, and how far it got.
    line: Vec<u32>,
    shown: Vec<u32>,
    marks: Vec<u32>,
}

impl Walk {
    fn set(&mut self, slot: Slot, at: u32) {
        self.level.last[slot as usize] = Some(at);
    }

    // Sets something that text may depend on.
    fn setting(&mut self, slot: Slot, at: u32) {
        self.set(slot, at);
        if !self.shown.is_empty() {
            self.shown.push(at);
        }
    }

    // The operator that last set something, unless that was before the piece
    // or before a state it went back to.
    fn setter(&self, slot: Slot) -> Option<u32> {
        let levels = self.levels.iter().rev();
        std::iter::once(&self.level)
            .chain(levels)
            .find_map(|l| l.last[slot as usize])
    }

    fn show(&mut self, at: u32) {
        if self.shown.is_empty() {
            let set = ADVANCE.map(|slot| self.setter(slot));
            self.shown.extend(set.iter().flatten());
        }
        self.shown.push(at);
    }

    fn next_line(&mut self, at: u32) {
        let leading = self.setter(Slot::Leading);
        self.line.extend(leading);
        self.line.push(at);
        self.shown.clear();
    }

    fn new_line(&mut self, at: u32) {
        self.line.clear();
        self.line.push(at);
        self.shown.clear();
    }

    fn painted(&mut self) {
        self.level.clips |= self.clip;
        self.clip = false;
        self.path.clear();
        self.plan.paints = true;
    }

    // Back to an earlier state, at the operator `at`.
    fn back(&mut self, at: u32) {
        let Some(outer) = self.levels.pop() else {
            // What was set until then no longer counts.
            self.level = Level::default();
            self.plan.pops += 1;
            self.returns.push(at);
            return;
        };
        let inner = std::mem::replace(&mut self.level, outer);
        let Some(&q) = inner.all.first() else {
            return;
        };
        // What the text needed from in there must not leak out.
        if self.line.last().is_some_and(|last| *last > q) {
            self.line.extend([q, at]);
        }
        if self.shown.last().is_some_and(|last| *last > q) {
            // More text may follow in the outer state.
            let set = ADVANCE.map(|slot| self.setter(slot));
            self.shown.extend(set.iter().flatten());
            self.shown.extend([q, at]);
        }
    }

    /// Notes one operator; `None` when the piece must run in order.
    fn word(&mut self, at: u32, word: &[u8], nums: &[f64], objs: &[Obj]) -> Option<()> {
        // Without its operands an operator may do nothing or half of it, and
        // then the one before it still counts.
        let numbers = |n: usize| (nums.len() >= n).then_some(());
        match word {
            b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re" => self.path.push(at),
            b"W" | b"W*" => {
                self.path.push(at);
                self.clip = true;
            }
            b"f" | b"F" | b"f*" | b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*" | b"n" => {
                self.painted();
            }
            b"q" => {
                (self.levels.len() < LEVELS_MAX).then_some(())?;
                let all = vec![at];
                let level = Level {
                    all,
                    ..Level::default()
                };
                self.levels.push(std::mem::replace(&mut self.level, level));
            }
            b"Q" => self.back(at),
            b"cm" => self.level.all.push(at),
            b"w" | b"J" | b"j" | b"M" | b"Tc" | b"Tw" | b"Tz" | b"TL" | b"Ts" | b"Tr" => {
                numbers(1)?;
                self.setting(
                    match word {
                        b"w" => Slot::Width,
                        b"J" => Slot::Cap,
                        b"j" => Slot::Join,
                        b"M" => Slot::Miter,
                        b"Tc" => Slot::CharSpace,
                        b"Tw" => Slot::WordSpace,
                        b"Tz" => Slot::Stretch,
                        b"TL" => Slot::Leading,
                        b"Ts" => Slot::Rise,
                        // Text may add to the clip.
                        _ if nums.last().is_some_and(|v| *v >= 4.0) => return None,
                        _ => Slot::Mode,
                    },
                    at,
                );
            }
            b"d" => {
                matches!(objs.last(), Some(Obj::Arr(_))).then_some(())?;
                self.set(Slot::Dash, at);
            }
            b"Tf" => {
                numbers(1)?;
                self.setting(Slot::Font, at);
            }
            b"g" | b"rg" | b"k" | b"G" | b"RG" | b"K" => {
                numbers(match word {
                    b"g" | b"G" => 1,
                    b"rg" | b"RG" => 3,
                    _ => 4,
                })?;
                self.space(at, word[0].is_ascii_uppercase());
            }
            b"cs" | b"CS" => {
                let name = objs.last()?.name()?;
                if !matches!(name, b"DeviceGray" | b"DeviceRGB" | b"DeviceCMYK") {
                    self.named(objs.last()?)?;
                }
                self.space(at, word[0] == b'C');
            }
            b"sc" | b"scn" | b"SC" | b"SCN" => {
                // A name would be that of a pattern.
                (objs.is_empty()).then_some(())?;
                self.set(
                    if word[0] == b'S' {
                        Slot::StrokeInk
                    } else {
                        Slot::Ink
                    },
                    at,
                );
            }
            b"BT" => self.new_line(at),
            b"Tm" => {
                numbers(6)?;
                self.new_line(at);
            }
            b"Td" | b"TD" => {
                numbers(2)?;
                self.line.push(at);
                self.shown.clear();
                if word == b"TD" {
                    self.set(Slot::Leading, at);
                }
            }
            b"T*" => self.next_line(at),
            b"'" => {
                self.next_line(at);
                self.show(at);
            }
            b"Tj" | b"TJ" => self.show(at),
            b"BMC" | b"BDC" | b"EMC" => self.marks.push(at),
            b"ET" | b"i" | b"ri" | b"BX" | b"EX" => {}
            _ => return None,
        }
        Some(())
    }

    // A color space, which also sets the ink.
    fn space(&mut self, at: u32, stroke: bool) {
        let (space, ink) = if stroke {
            (Slot::StrokeSpace, Slot::StrokeInk)
        } else {
            (Slot::Space, Slot::Ink)
        };
        self.set(space, at);
        self.level.last[ink as usize] = None;
    }

    fn named(&mut self, name: &Obj) -> Option<()> {
        let Obj::Name(name) = name else {
            return None;
        };
        let spaces = &mut self.plan.spaces;
        if spaces.last() != Some(name) && !spaces.contains(name) {
            (spaces.len() < SPACES_MAX).then_some(())?;
            spaces.push(name.clone());
        }
        Some(())
    }
}

impl Plan {
    /// The plan for a piece, if it can be run apart.
    pub(crate) fn of(tape: &Tape) -> Option<Self> {
        let mut walk = Walk::default();
        for (at, op) in (0..).zip(&tape.ops) {
            match op {
                Op::Path(_) => walk.path.push(at),
                Op::Show(_) | Op::ShowParts(_) => walk.show(at),
                Op::Word {
                    word,
                    len,
                    nums,
                    objs,
                } => {
                    let word = word.get(..usize::from(*len))?;
                    let nums = &tape.nums[nums[0] as usize..nums[1] as usize];
                    let objs = &tape.objs[objs[0] as usize..objs[1] as usize];
                    walk.word(at, word, nums, objs)?;
                }
            }
        }
        let Walk {
            mut plan,
            levels,
            level,
            returns,
            path,
            line,
            shown,
            marks,
            ..
        } = walk;
        let mut ops = returns;
        for level in levels.iter().chain([&level]) {
            // A clip counts together with the path it was made of.
            (!level.clips).then_some(())?;
            ops.extend(level.ops());
        }
        ops.extend(path.iter().chain(&line).chain(&shown).chain(&marks));
        ops.sort_unstable();
        ops.dedup();
        plan.ops = ops;
        // Otherwise it would be run twice.
        (plan.ops.len() <= tape.ops.len() / 2).then_some(plan)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use crate::{Document, RenderOptions};
    use std::fmt::Write;
    use std::sync::Arc;

    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % n
        }
        fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
            of[self.below(of.len() as u64) as usize]
        }
    }

    fn file(contents: &[&str]) -> Vec<u8> {
        let mut out = String::from(
            "%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
             2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
             3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R\n\
             /Resources << /Font << /A << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\n\
             /B << /Type /Font /Subtype /Type1 /BaseFont /Courier >> >>\n\
             /ColorSpace << /Mine [/CalGray << /WhitePoint [1 1 1] /Gamma 2 >>] >>\n\
             /ExtGState << /Half << /ca 0.5 >> /Full << /ca 1 >> >> >> >>\nendobj\n",
        );
        let mut refs = String::new();
        for (i, content) in contents.iter().enumerate() {
            let (n, len) = (5 + i, content.len());
            write!(refs, "{n} 0 R ").unwrap();
            write!(
                out,
                "{n} 0 obj\n<< /Length {len} >>\nstream\n{content}\nendstream\nendobj\n"
            )
            .unwrap();
        }
        let size = 5 + contents.len();
        write!(
            out,
            "4 0 obj\n[{refs}]\nendobj\ntrailer\n<< /Size {size} /Root 1 0 R >>\n"
        )
        .unwrap();
        out.into_bytes()
    }

    // An operator or a few, valid most of the time. With `odd`, also what
    // makes a piece run in order.
    fn operator(rng: &mut Rng, odd: bool, out: &mut String) {
        let mut n = || rng.below(1999) as f64 / 10.0;
        let (a, b, c, d) = (n(), n(), n() / 8.0, n() / 8.0);
        let share = c / 25.0;
        let set = |out: &mut String, args: std::fmt::Arguments<'_>| out.write_fmt(args).unwrap();
        match rng.below(if odd { 45 } else { 38 }) {
            0..5 => {
                let how = rng.pick(&["f", "f*", "S", "s", "B", "b*", "n", "f", "S"]);
                set(out, format_args!("{a} {b} m {c} {d} l {b} {c} l {how}\n"));
            }
            5..8 => set(
                out,
                format_args!("{a} {b} {c} {d} re {}\n", rng.pick(&["f", "S"])),
            ),
            8 => set(out, format_args!("{a} {b} m {c} {a} l ")),
            9 => set(out, format_args!("{a} {b} 90 80 re W n\n")),
            10 | 11 => out.push_str("q\n"),
            12..15 => out.push_str("Q\n"),
            15 => set(out, format_args!("q 1.1 0 0 0.9 {c} {d} cm\n")),
            16 => set(
                out,
                format_args!(
                    "{share} {} {share} {}\n",
                    a / 200.0,
                    rng.pick(&["rg", "RG"])
                ),
            ),
            17 => set(out, format_args!("{share} {}\n", rng.pick(&["g", "G"]))),
            18 => set(
                out,
                format_args!("{share} 0 {} 0 {}\n", b / 200.0, rng.pick(&["k", "K"])),
            ),
            19 => {
                let name = rng.pick(&["DeviceRGB", "Mine", "DeviceGray", "DeviceCMYK"]);
                set(out, format_args!("/{name} {}\n", rng.pick(&["cs", "CS"])));
            }
            20 => {
                let how = rng.pick(&["sc", "SCN", "scn", "SC"]);
                set(out, format_args!("{share} {} 0.2 {how}\n", d / 25.0));
            }
            21 => set(
                out,
                format_args!("{share} w {} J {} j\n", rng.below(3), rng.below(3)),
            ),
            22 => out.push_str(rng.pick(&["[3 1] 0 d\n", "[] 0 d\n", "2 M\n", "0.5 w\n"])),
            23 | 24 => out.push_str("BT\n"),
            25 => out.push_str("ET\n"),
            26 | 27 => {
                let font = rng.pick(&["A", "B"]);
                set(out, format_args!("/{font} {} Tf\n", 8 + rng.below(9)));
            }
            28 => set(out, format_args!("1 0 0.1 1 {a} {b} Tm\n")),
            29 => set(
                out,
                format_args!("{c} {} {}\n", d - 12.0, rng.pick(&["Td", "TD"])),
            ),
            30 => out.push_str(rng.pick(&["T*\n", "9 TL\n", "(at) '\n"])),
            31 => {
                let how = rng.pick(&["Tc", "Tw", "Ts"]);
                set(out, format_args!("{share} {how} {} Tz\n", 80.0 + a / 5.0));
            }
            32 => set(out, format_args!("{} Tr\n", rng.below(4))),
            33..36 => out.push_str("(Ab c) Tj\n"),
            36 => out.push_str("[(x) -200 (yz)] TJ\n"),
            37 => out.push_str(rng.pick(&["/M BMC\n", "EMC\n", "7 ri\n"])),
            38 => out.push_str(rng.pick(&["/Half gs\n", "/Full gs\n"])),
            39 => out.push_str(rng.pick(&["rg\n", "w\n", "Td\n", "/Unknown cs\n", "1 cm\n"])),
            40 => out.push_str("7 Tr (clip) Tj ET 0 Tr\n"),
            41 => out.push_str(rng.pick(&["W\n", "n\n", "f\n", "1 2 3\n"])),
            42 => out.push_str("Q Q Q Q\n"),
            43 => out.push_str("BI /W 1 /H 1 /BPC 8 /CS /G ID x EI\n"),
            _ => out.push_str("0 0 0 rg 1 0 0 1 5 5 Tm\n"),
        }
    }

    #[test]
    fn a_great_many_streams_are_read() {
        // Each is a stripe of its own, and together they fill the page.
        let stripes: Vec<_> = (0..30_000)
            .map(|i| format!("0 0 1 rg 0 {} 200 0.01 re f", f64::from(i) / 150.0))
            .collect();
        let stripes: Vec<_> = stripes.iter().map(String::as_str).collect();
        let doc = Arc::new(Document::open(file(&stripes)).unwrap());
        let page = doc.page(1).unwrap();
        let [one, three] = [1, 3].map(|threads| {
            let options = RenderOptions {
                threads,
                ..RenderOptions::default()
            };
            doc.render(&page, 50, 50, &options).unwrap()
        });
        assert!(one.rgb.chunks(3).all(|p| p[0] < 128 && p[2] > 250));
        let mut pairs = one.rgb.iter().zip(&three.rgb);
        assert!(pairs.all(|(a, b)| a.abs_diff(*b) <= 2));
    }

    #[test]
    fn running_apart_changes_nothing() {
        for seed in 1..=24 {
            let mut rng = Rng(0x9E37_79B9_7F4A_7C15u64.wrapping_mul(seed));
            let mut content = String::new();
            // Stretches of each kind, so that both ways of running follow
            // each other.
            while content.len() < 300 << 10 {
                let odd = rng.below(4) == 0;
                for _ in 0..rng.below(2000) {
                    operator(&mut rng, odd, &mut content);
                }
                content.push_str("ET 0 Tr Q Q Q Q Q Q Q Q\n");
            }
            // The same in one stream, and in many small and large ones, also
            // cut within an operator.
            let mut parts = Vec::new();
            let mut left = content.as_str();
            while !left.is_empty() {
                let most = if rng.below(9) == 0 { 40_000 } else { 700 };
                let from = left.len().min(rng.below(most) as usize);
                let at = left[from..]
                    .find(['\n', ' '])
                    .map_or(left.len(), |i| from + i);
                let (part, rest) = left.split_at(at);
                parts.push(part);
                left = rest.get(1..).unwrap_or("");
            }
            let docs = [&[content.as_str()][..], &parts].map(|contents| {
                let doc = Arc::new(Document::open(file(contents)).unwrap());
                let page = doc.page(1).unwrap();
                (doc, page)
            });
            let drawn = [(1, 0), (3, 0), (1, 1), (3, 1)].map(|(threads, doc)| {
                let (doc, page) = &docs[doc];
                let options = RenderOptions {
                    threads,
                    ..RenderOptions::default()
                };
                doc.render(page, 100, 100, &options).unwrap()
            });
            // Where batches end may still change how something is rounded.
            for (doc, [one, three]) in drawn.as_chunks().0.iter().enumerate() {
                let mut pairs = one.rgb.iter().zip(&three.rgb);
                let close = pairs.all(|(a, b)| a.abs_diff(*b) <= 2);
                assert!(close, "seed {seed}, file {doc}");
            }
        }
    }
}
