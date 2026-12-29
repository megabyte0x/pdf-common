//! TrueType instructions (ISO/IEC 14496-22, "Instruction set").
//!
//! Outlines are drawn as they were designed, without fitting them to a grid,
//! so instructions are only run for the few fonts whose glyphs are put
//! together by them. They run at as many pixels per em as the font has
//! units: rounding to a pixel then rounds to a unit.
use super::read::{Blob, i16_at, u16_at};
use super::truetype::Point;

/// Nested calls.
const CALLS_MAX: usize = 64;
/// Instructions run by the font program and by the control value program.
const FONT_STEPS_MAX: u32 = 1 << 18;
/// Instructions run for one glyph or component.
const GLYPH_STEPS_MAX: u32 = 1 << 16;
/// Values on the stack, whatever `maxp` says.
const STACK_MAX: usize = 1 << 14;
/// Points of the twilight zone and storage cells.
const CELLS_MAX: usize = 1 << 12;
/// Functions of the font program.
const FUNCTIONS_MAX: usize = 1 << 12;
/// Points one instruction may name again and again.
const LOOP_MAX: i32 = 1 << 16;
/// One in the 2.14 format of vectors.
const ONE: i32 = 1 << 14;

type Vector = [i32; 2];

/// Which of the three programs an instruction is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Font,
    Control,
    Glyph,
}

#[derive(Clone, Copy, Debug)]
struct Function {
    place: Place,
    start: usize,
}

#[derive(Clone, Copy, Debug)]
enum Rounding {
    Off,
    Grid,
    HalfGrid,
    DoubleGrid,
    Down,
    Up,
    /// Period, phase and threshold.
    Super(i32, i32, i32),
}

/// The part of the graphics state that a glyph starts with.
#[derive(Clone, Copy, Debug)]
struct State {
    projection: Vector,
    dual: Vector,
    freedom: Vector,
    reference: [usize; 3],
    zones: [usize; 3],
    repeat: i32,
    rounding: Rounding,
    min_distance: i32,
    cut_in: i32,
    single_cut_in: i32,
    single_width: i32,
    delta_base: i32,
    delta_shift: i32,
    auto_flip: bool,
    /// Bits set by `INSTCTRL`.
    control: i32,
}

const DEFAULT: State = State {
    projection: [ONE, 0],
    dual: [ONE, 0],
    freedom: [ONE, 0],
    reference: [0; 3],
    zones: [1; 3],
    repeat: 1,
    rounding: Rounding::Grid,
    min_distance: 64,
    cut_in: 68,
    single_cut_in: 0,
    single_width: 0,
    delta_base: 9,
    delta_shift: 3,
    auto_flip: true,
    control: 0,
};

/// Points in 26.6 pixels, which are here units with six more bits.
#[derive(Clone, Debug, Default)]
struct Zone {
    /// As designed, never rounded.
    design: Vec<Vector>,
    /// Before the instructions.
    original: Vec<Vector>,
    current: Vec<Vector>,
    /// Bit 0: moved along x; bit 1: along y.
    touched: Vec<u8>,
    on: Vec<bool>,
    /// The last point of each contour.
    ends: Vec<usize>,
}

impl Zone {
    fn blank(points: usize) -> Self {
        Self {
            design: vec![[0; 2]; points],
            original: vec![[0; 2]; points],
            current: vec![[0; 2]; points],
            touched: vec![0; points],
            on: vec![false; points],
            ends: Vec::new(),
        }
    }
}

/// A font ready to run the programs of its glyphs.
#[derive(Debug)]
pub(super) struct Hinter {
    font_program: Blob,
    control_program: Blob,
    values: Vec<i32>,
    storage: Vec<i32>,
    functions: Vec<Option<Function>>,
    /// Instructions the font defines itself.
    instructions: Vec<(u8, Function)>,
    twilight: Zone,
    state: State,
    units: i32,
}

/// A program went wrong in a way that leaves nothing to trust.
struct Failed;
type Step = Result<(), Failed>;

impl Hinter {
    /// Runs the font's programs. `None` when they fail or switch off those
    /// of the glyphs.
    pub(super) fn new(
        font_program: Blob,
        control_program: Blob,
        values: &[u8],
        maxp: &[u8],
        units: f64,
    ) -> Option<Self> {
        let limit = |at: usize| usize::from(u16_at(maxp, at).unwrap_or(0));
        let mut hinter = Self {
            font_program,
            control_program,
            values: values
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| i32::from(i16::from_be_bytes(*b)) * 64)
                .collect(),
            storage: vec![0; (limit(18) + 64).min(CELLS_MAX)],
            functions: vec![None; (limit(20) + 64).min(FUNCTIONS_MAX)],
            instructions: Vec::new(),
            twilight: Zone::blank((limit(16) + 4).min(CELLS_MAX)),
            state: DEFAULT,
            units: units as i32,
        };
        for place in [Place::Font, Place::Control] {
            let mut run = Run::new(&hinter, &[], Zone::default(), FONT_STEPS_MAX);
            run.run(place).ok()?;
            let (values, storage, twilight) = (run.values, run.storage, run.twilight);
            let (functions, instructions, state) = (run.functions, run.instructions, run.state);
            hinter.values = values;
            hinter.storage = storage;
            hinter.twilight = twilight;
            hinter.functions = functions;
            hinter.instructions = instructions;
            // Vectors, references and zones start anew in each program.
            hinter.state = State {
                projection: DEFAULT.projection,
                dual: DEFAULT.dual,
                freedom: DEFAULT.freedom,
                reference: DEFAULT.reference,
                zones: DEFAULT.zones,
                repeat: DEFAULT.repeat,
                ..state
            };
        }
        if hinter.state.control & 1 != 0 {
            return None;
        }
        if hinter.state.control & 2 != 0 {
            hinter.state = DEFAULT;
        }
        Some(hinter)
    }

    /// Runs a glyph's program on its points, the last four of which are the
    /// phantom ones. They stay as they are when the program fails.
    pub(super) fn apply(&self, program: &[u8], points: &mut [Point]) -> bool {
        let fixed = |p: &Point| [(p.x * 64.0).round() as i32, (p.y * 64.0).round() as i32];
        let at: Vec<Vector> = points.iter().map(fixed).collect();
        let glyph = Zone {
            design: at.clone(),
            original: at.clone(),
            current: at,
            touched: vec![0; points.len()],
            on: points.iter().map(|p| p.on).collect(),
            ends: points
                .iter()
                .enumerate()
                .filter(|(_, p)| p.end)
                .map(|(i, _)| i)
                .collect(),
        };
        let mut run = Run::new(self, program, glyph, GLYPH_STEPS_MAX);
        if run.run(Place::Glyph).is_err() {
            return false;
        }
        for ((p, c), on) in points.iter_mut().zip(&run.glyph.current).zip(&run.glyph.on) {
            (p.x, p.y) = (f64::from(c[0]) / 64.0, f64::from(c[1]) / 64.0);
            p.on = *on;
        }
        true
    }
}

/// `a * b / c`, rounded, and 0 instead of a division by zero.
fn scaled(a: i32, b: i32, c: i32) -> i32 {
    if c == 0 {
        return 0;
    }
    let (p, c) = (i64::from(a) * i64::from(b), i64::from(c));
    let half = c.abs() / 2;
    let rounded = (p.abs() + half) / c.abs();
    let v = if (p < 0) == (c < 0) {
        rounded
    } else {
        -rounded
    };
    v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

const fn minus(a: Vector, b: Vector) -> Vector {
    [a[0].wrapping_sub(b[0]), a[1].wrapping_sub(b[1])]
}

fn dot(a: Vector, unit: Vector) -> i32 {
    let v = i64::from(a[0]) * i64::from(unit[0]) + i64::from(a[1]) * i64::from(unit[1]);
    ((v + 0x2000) >> 14) as i32
}

/// The unit vector along (x, y).
fn unit(x: i32, y: i32) -> Vector {
    let (x, y) = (f64::from(x), f64::from(y));
    let len = x.hypot(y);
    if len == 0.0 {
        return [ONE, 0];
    }
    let f = |v: f64| (v / len * f64::from(ONE)).round() as i32;
    [f(x), f(y)]
}

/// The direction of a line, or the one across it.
fn direction(op: u8, a: Option<Vector>, b: Option<Vector>) -> Vector {
    let d = minus(a.unwrap_or_default(), b.unwrap_or_default());
    if d == [0, 0] {
        [ONE, 0]
    } else if op & 1 != 0 {
        unit(d[1].saturating_neg(), d[0])
    } else {
        unit(d[0], d[1])
    }
}

struct Frame {
    place: Place,
    at: usize,
    /// The function, and how many more times it runs.
    function: Function,
    left: i32,
}

struct Run<'a> {
    hinter: &'a Hinter,
    program: &'a [u8],
    values: Vec<i32>,
    storage: Vec<i32>,
    functions: Vec<Option<Function>>,
    instructions: Vec<(u8, Function)>,
    twilight: Zone,
    glyph: Zone,
    state: State,
    stack: Vec<i32>,
    calls: Vec<Frame>,
    place: Place,
    at: usize,
    steps: u32,
}

impl<'a> Run<'a> {
    fn new(hinter: &'a Hinter, program: &'a [u8], glyph: Zone, steps: u32) -> Self {
        Self {
            hinter,
            program,
            values: hinter.values.clone(),
            storage: hinter.storage.clone(),
            functions: hinter.functions.clone(),
            instructions: hinter.instructions.clone(),
            twilight: hinter.twilight.clone(),
            glyph,
            state: hinter.state,
            stack: Vec::with_capacity(64),
            calls: Vec::new(),
            place: Place::Glyph,
            at: 0,
            steps,
        }
    }

    fn code(&self, place: Place) -> &'a [u8] {
        match place {
            Place::Font => self.hinter.font_program.bytes(),
            Place::Control => self.hinter.control_program.bytes(),
            Place::Glyph => self.program,
        }
    }

    fn run(&mut self, place: Place) -> Step {
        self.place = place;
        self.at = 0;
        while let Some(&op) = self.code(self.place).get(self.at) {
            self.steps = self.steps.checked_sub(1).ok_or(Failed)?;
            self.at += 1;
            self.execute(op)?;
        }
        // The end of a program inside a function is no proper end.
        if self.calls.is_empty() {
            Ok(())
        } else {
            Err(Failed)
        }
    }

    fn push(&mut self, v: i32) -> Step {
        if self.stack.len() >= STACK_MAX {
            return Err(Failed);
        }
        self.stack.push(v);
        Ok(())
    }
    /// Missing operands count as zero.
    fn pop(&mut self) -> i32 {
        self.stack.pop().unwrap_or(0)
    }
    fn pop_index(&mut self) -> usize {
        // A negative number becomes one that is out of every range.
        self.pop() as u32 as usize
    }
    fn zone(&self, k: usize) -> &Zone {
        if self.state.zones[k] == 0 {
            &self.twilight
        } else {
            &self.glyph
        }
    }
    fn zone_mut(&mut self, k: usize) -> &mut Zone {
        if self.state.zones[k] == 0 {
            &mut self.twilight
        } else {
            &mut self.glyph
        }
    }
    fn current(&self, k: usize, p: usize) -> Option<Vector> {
        self.zone(k).current.get(p).copied()
    }
    fn original(&self, k: usize, p: usize) -> Option<Vector> {
        self.zone(k).original.get(p).copied()
    }
    fn design(&self, k: usize, p: usize) -> Option<Vector> {
        self.zone(k).design.get(p).copied()
    }
    fn project(&self, v: Vector) -> i32 {
        dot(v, self.state.projection)
    }
    fn project_original(&self, v: Vector) -> i32 {
        dot(v, self.state.dual)
    }

    /// How far to go along the freedom vector so that the projection of the
    /// point moves by `distance`.
    fn along(&self, distance: i32) -> Vector {
        let (f, p) = (self.state.freedom, self.state.projection);
        let mut d = dot(f, p);
        if d.abs() < 0x400 {
            d = ONE;
        }
        [scaled(distance, f[0], d), scaled(distance, f[1], d)]
    }
    fn shift(&mut self, k: usize, p: usize, by: Vector, touch: bool) {
        let f = self.state.freedom;
        let zone = self.zone_mut(k);
        let Some(c) = zone.current.get_mut(p) else {
            return;
        };
        *c = [c[0].wrapping_add(by[0]), c[1].wrapping_add(by[1])];
        if touch && let Some(t) = zone.touched.get_mut(p) {
            *t |= u8::from(f[0] != 0) | u8::from(f[1] != 0) << 1;
        }
    }
    fn shift_along(&mut self, k: usize, p: usize, distance: i32) {
        let by = self.along(distance);
        self.shift(k, p, by, true);
    }
    /// Puts a twilight point where it is said to have been from the start.
    fn place_twilight(&mut self, k: usize, p: usize, at: Vector) {
        let zone = self.zone_mut(k);
        if let (Some(o), Some(c)) = (zone.original.get_mut(p), zone.current.get_mut(p)) {
            *o = at;
            *c = at;
        }
    }

    fn round(&self, v: i32) -> i32 {
        let sized = |f: &dyn Fn(i32) -> i32| {
            if v >= 0 {
                f(v).max(0)
            } else {
                f(v.saturating_neg()).max(0).saturating_neg()
            }
        };
        match self.state.rounding {
            Rounding::Off => v,
            Rounding::Grid => sized(&|v| v.saturating_add(32) & !63),
            Rounding::HalfGrid => sized(&|v| (v & !63).saturating_add(32)),
            Rounding::DoubleGrid => sized(&|v| v.saturating_add(16) & !31),
            Rounding::Down => sized(&|v| v & !63),
            Rounding::Up => sized(&|v| v.saturating_add(63) & !63),
            Rounding::Super(period, phase, threshold) => {
                let f = |v: i32| {
                    let r = v
                        .saturating_sub(phase)
                        .saturating_add(threshold)
                        .div_euclid(period)
                        * period
                        + phase;
                    if r < 0 { phase } else { r }
                };
                if v >= 0 {
                    f(v)
                } else {
                    f(v.saturating_neg()).saturating_neg()
                }
            }
        }
    }

    /// `SROUND` and `S45ROUND`: `grid` is the unit of the period.
    fn super_round(&mut self, grid: f64) {
        let n = self.pop();
        let period = match n >> 6 & 3 {
            0 => grid / 2.0,
            1 => grid,
            _ => grid * 2.0,
        };
        let phase = period * f64::from(n >> 4 & 3) / 4.0;
        let threshold = match n & 15 {
            0 => period - 1.0,
            t => period * f64::from(t - 4) / 8.0,
        };
        self.state.rounding = Rounding::Super(
            period.round() as i32,
            phase.round() as i32,
            threshold.round() as i32,
        );
    }

    /// Steps over an instruction whose first byte was read.
    fn skip(&mut self, op: u8) {
        let code = self.code(self.place);
        let count = |at: usize| usize::from(code.get(at).copied().unwrap_or(0));
        self.at += match op {
            0x40 => 1 + count(self.at),
            0x41 => 1 + 2 * count(self.at),
            0xb0..=0xb7 => usize::from(op - 0xb0) + 1,
            0xb8..=0xbf => 2 * (usize::from(op - 0xb8) + 1),
            _ => 0,
        };
    }

    /// Goes past the end of a block: `EIF`, or `ELSE` when it counts.
    fn skip_branch(&mut self, to_else: bool) -> Step {
        let mut depth = 0;
        while let Some(&op) = self.code(self.place).get(self.at) {
            self.steps = self.steps.checked_sub(1).ok_or(Failed)?;
            self.at += 1;
            match op {
                0x58 => depth += 1,
                0x1b if depth == 0 && to_else => return Ok(()),
                0x59 if depth == 0 => return Ok(()),
                0x59 => depth -= 1,
                _ => self.skip(op),
            }
        }
        Err(Failed)
    }

    fn define(&mut self) -> Result<Function, Failed> {
        let function = Function {
            place: self.place,
            start: self.at,
        };
        while let Some(&op) = self.code(self.place).get(self.at) {
            self.steps = self.steps.checked_sub(1).ok_or(Failed)?;
            self.at += 1;
            if op == 0x2d {
                return Ok(function);
            }
            self.skip(op);
        }
        Err(Failed)
    }

    fn call(&mut self, function: Option<Function>, times: i32) -> Step {
        let function = function.ok_or(Failed)?;
        if times <= 0 {
            return Ok(());
        }
        if self.calls.len() >= CALLS_MAX {
            return Err(Failed);
        }
        self.calls.push(Frame {
            place: self.place,
            at: self.at,
            function,
            left: times - 1,
        });
        (self.place, self.at) = (function.place, function.start);
        Ok(())
    }

    fn jump(&mut self, offset: i32) -> Step {
        // From the start of the instruction, which is one byte.
        let to = (self.at as i64 - 1)
            .checked_add(i64::from(offset))
            .ok_or(Failed)?;
        self.at = usize::try_from(to).map_err(|_| Failed)?;
        Ok(())
    }

    /// Runs `f` for each of the points that `SLOOP` announced.
    fn each(&mut self, mut f: impl FnMut(&mut Self, usize)) -> Step {
        let times = self.state.repeat.clamp(0, LOOP_MAX);
        self.state.repeat = 1;
        self.steps = self.steps.checked_sub(times as u32 / 4).ok_or(Failed)?;
        for _ in 0..times {
            if self.stack.is_empty() {
                break;
            }
            let p = self.pop_index();
            f(self, p);
        }
        Ok(())
    }

    fn set_vectors(&mut self, op: u8) {
        let axis = if op & 1 == 0 { [0, ONE] } else { [ONE, 0] };
        if op < 4 {
            (self.state.projection, self.state.dual) = (axis, axis);
        }
        if !(2..4).contains(&op) {
            self.state.freedom = axis;
        }
    }

    #[allow(clippy::cognitive_complexity)] // one arm for each instruction
    fn execute(&mut self, op: u8) -> Step {
        match op {
            0x00..=0x05 => self.set_vectors(op),
            0x06..=0x09 => {
                let (p2, p1) = (self.pop_index(), self.pop_index());
                let v = direction(op, self.current(1, p1), self.current(2, p2));
                if op < 8 {
                    (self.state.projection, self.state.dual) = (v, v);
                } else {
                    self.state.freedom = v;
                }
            }
            0x0a | 0x0b => {
                let (y, x) = (self.pop() as i16, self.pop() as i16);
                let v = unit(i32::from(x), i32::from(y));
                if op == 0x0a {
                    (self.state.projection, self.state.dual) = (v, v);
                } else {
                    self.state.freedom = v;
                }
            }
            0x0c | 0x0d => {
                let v = if op == 0x0c {
                    self.state.projection
                } else {
                    self.state.freedom
                };
                self.push(v[0])?;
                self.push(v[1])?;
            }
            0x0e => self.state.freedom = self.state.projection,
            0x0f => self.intersect(),
            0x10..=0x12 => self.state.reference[usize::from(op - 0x10)] = self.pop_index(),
            0x13..=0x16 => {
                let zone = self.pop_index();
                if zone > 1 {
                    return Err(Failed);
                }
                if op == 0x16 {
                    self.state.zones = [zone; 3];
                } else {
                    self.state.zones[usize::from(op - 0x13)] = zone;
                }
            }
            0x17 => self.state.repeat = self.pop(),
            0x18 => self.state.rounding = Rounding::Grid,
            0x19 => self.state.rounding = Rounding::HalfGrid,
            0x1a => self.state.min_distance = self.pop(),
            0x1b => self.skip_branch(false)?,
            0x1c => {
                let to = self.pop();
                self.jump(to)?;
            }
            0x1d => self.state.cut_in = self.pop(),
            0x1e => self.state.single_cut_in = self.pop(),
            0x1f => self.state.single_width = self.pop().saturating_mul(64),
            0x20 => {
                let v = self.pop();
                self.push(v)?;
                self.push(v)?;
            }
            0x22 => self.stack.clear(),
            0x23 => {
                let (b, a) = (self.pop(), self.pop());
                self.push(b)?;
                self.push(a)?;
            }
            0x24 => self.push(self.stack.len() as i32)?,
            0x25 | 0x26 => {
                let k = self.pop_index();
                let at = self.stack.len().checked_sub(k).filter(|_| k > 0);
                match at {
                    None if op == 0x25 => self.push(0)?,
                    None => {}
                    Some(at) if op == 0x25 => self.push(self.stack[at])?,
                    Some(at) => self.stack[at..].rotate_left(1),
                }
            }
            0x27 => {
                let (b, a) = (self.pop_index(), self.pop_index());
                if let (Some(pa), Some(pb)) = (self.current(1, a), self.current(0, b)) {
                    let d = self.project(minus(pb, pa)) / 2;
                    self.shift_along(1, a, d);
                    self.shift_along(0, b, -d);
                }
            }
            0x29 => {
                let p = self.pop_index();
                let f = self.state.freedom;
                if let Some(t) = self.zone_mut(0).touched.get_mut(p) {
                    *t &= !(u8::from(f[0] != 0) | u8::from(f[1] != 0) << 1);
                }
            }
            0x2a | 0x2b => {
                let k = self.pop_index();
                let times = if op == 0x2a { self.pop() } else { 1 };
                self.call(self.functions.get(k).copied().flatten(), times)?;
            }
            0x2c => {
                let k = self.pop_index();
                let function = self.define()?;
                if let Some(f) = self.functions.get_mut(k) {
                    *f = Some(function);
                }
            }
            0x2d => {
                let frame = self.calls.last_mut().ok_or(Failed)?;
                if frame.left > 0 {
                    frame.left -= 1;
                    self.at = frame.function.start;
                } else if let Some(f) = self.calls.pop() {
                    (self.place, self.at) = (f.place, f.at);
                }
            }
            0x2e | 0x2f => {
                let p = self.pop_index();
                if let Some(c) = self.current(0, p) {
                    let at = self.project(c);
                    let d = if op & 1 != 0 {
                        self.round(at).wrapping_sub(at)
                    } else {
                        0
                    };
                    self.shift_along(0, p, d);
                }
                self.state.reference[0] = p;
                self.state.reference[1] = p;
            }
            0x30 | 0x31 => self.interpolate_untouched(usize::from(op == 0x30)),
            0x32 | 0x33 => {
                let by = self.reference_shift(op).1;
                self.each(|r, p| r.shift(2, p, by, true))?;
            }
            0x34..=0x37 => self.shift_many(op),
            0x38 => {
                let d = self.pop();
                let f = self.state.freedom;
                let by = [dot([d, 0], [f[0], 0]), dot([d, 0], [f[1], 0])];
                self.each(|r, p| r.shift(2, p, by, true))?;
            }
            0x39 => self.interpolate()?,
            0x3a | 0x3b => {
                let (d, p) = (self.pop(), self.pop_index());
                let rp0 = self.state.reference[0];
                if self.state.zones[1] == 0
                    && let Some(o) = self.original(0, rp0)
                {
                    let by = self.along(d);
                    self.place_twilight(1, p, [o[0].wrapping_add(by[0]), o[1].wrapping_add(by[1])]);
                }
                if let (Some(a), Some(b)) = (self.current(1, p), self.current(0, rp0)) {
                    let now = self.project(minus(a, b));
                    self.shift_along(1, p, d.wrapping_sub(now));
                }
                self.state.reference[1] = rp0;
                self.state.reference[2] = p;
                if op & 1 != 0 {
                    self.state.reference[0] = p;
                }
            }
            0x3c => {
                let r0 = self.current(0, self.state.reference[0]).unwrap_or_default();
                self.each(|r, p| {
                    if let Some(c) = r.current(1, p) {
                        let d = r.project(minus(c, r0));
                        r.shift_along(1, p, d.saturating_neg());
                    }
                })?;
            }
            0x3d => self.state.rounding = Rounding::DoubleGrid,
            0x3e | 0x3f => self.move_to_value(op),
            0x40 | 0x41 | 0xb0..=0xbf => self.push_data(op)?,
            0x42 => {
                let (v, k) = (self.pop(), self.pop_index());
                if let Some(s) = self.storage.get_mut(k) {
                    *s = v;
                }
            }
            0x43 => {
                let k = self.pop_index();
                self.push(self.storage.get(k).copied().unwrap_or(0))?;
            }
            0x44 | 0x70 => {
                let (v, k) = (self.pop(), self.pop_index());
                if let Some(c) = self.values.get_mut(k) {
                    *c = if op == 0x44 { v } else { v.saturating_mul(64) };
                }
            }
            0x45 => {
                let k = self.pop_index();
                self.push(self.values.get(k).copied().unwrap_or(0))?;
            }
            0x46 | 0x47 => {
                let p = self.pop_index();
                let v = if op & 1 != 0 {
                    self.original(2, p).map(|v| self.project_original(v))
                } else {
                    self.current(2, p).map(|v| self.project(v))
                };
                self.push(v.unwrap_or(0))?;
            }
            0x48 => {
                let (v, p) = (self.pop(), self.pop_index());
                if let Some(c) = self.current(2, p) {
                    let now = self.project(c);
                    self.shift_along(2, p, v.wrapping_sub(now));
                    if self.state.zones[2] == 0
                        && let Some(c) = self.current(2, p)
                    {
                        self.place_twilight(2, p, c);
                    }
                }
            }
            0x49 | 0x4a => {
                let (k, l) = (self.pop_index(), self.pop_index());
                let v = if op & 1 != 0 {
                    let d = self.current(0, l).zip(self.current(1, k));
                    d.map(|(a, b)| self.project(minus(a, b)))
                } else if self.state.zones[0] == 0 || self.state.zones[1] == 0 {
                    let d = self.original(0, l).zip(self.original(1, k));
                    d.map(|(a, b)| self.project_original(minus(a, b)))
                } else {
                    let d = self.design(0, l).zip(self.design(1, k));
                    d.map(|(a, b)| self.project_original(minus(a, b)))
                };
                self.push(v.unwrap_or(0))?;
            }
            0x4b | 0x4c => self.push(self.hinter.units)?,
            0x4d => self.state.auto_flip = true,
            0x4e => self.state.auto_flip = false,
            0x21 | 0x4f | 0x7e | 0x7f | 0x85 | 0x8d => {
                self.pop();
            }
            0x50..=0x55 | 0x5a | 0x5b | 0x60..=0x63 | 0x8b | 0x8c => {
                let (b, a) = (self.pop(), self.pop());
                self.push(match op {
                    0x50 => i32::from(a < b),
                    0x51 => i32::from(a <= b),
                    0x52 => i32::from(a > b),
                    0x53 => i32::from(a >= b),
                    0x54 => i32::from(a == b),
                    0x55 => i32::from(a != b),
                    0x5a => i32::from(a != 0 && b != 0),
                    0x5b => i32::from(a != 0 || b != 0),
                    0x60 => a.wrapping_add(b),
                    0x61 => a.wrapping_sub(b),
                    0x62 if b == 0 => return Err(Failed),
                    0x62 => (i64::from(a) * 64 / i64::from(b)) as i32,
                    0x63 => scaled(a, b, 64),
                    0x8b => a.max(b),
                    _ => a.min(b),
                })?;
            }
            0x56 | 0x57 | 0x5c | 0x64..=0x6f => {
                let a = self.pop();
                self.push(match op {
                    0x56 | 0x57 => i32::from((self.round(a) & 127 == 64) == (op == 0x56)),
                    0x5c => i32::from(a == 0),
                    0x64 => a.saturating_abs(),
                    0x65 => a.saturating_neg(),
                    0x66 => a & !63,
                    0x67 => a.saturating_add(63) & !63,
                    0x68..=0x6b => self.round(a),
                    _ => a,
                })?;
            }
            0x58 => {
                if self.pop() == 0 {
                    self.skip_branch(true)?;
                }
            }
            0x59 => {}
            0x5d | 0x71 | 0x72 | 0x73..=0x75 => self.deltas(op)?,
            0x5e => self.state.delta_base = self.pop(),
            0x5f => self.state.delta_shift = self.pop().clamp(0, 6),
            0x76 => self.super_round(64.0),
            0x77 => self.super_round(64.0 * std::f64::consts::FRAC_1_SQRT_2),
            0x78 | 0x79 => {
                let (test, to) = (self.pop(), self.pop());
                if (test != 0) == (op == 0x78) {
                    self.jump(to)?;
                }
            }
            0x7a => self.state.rounding = Rounding::Off,
            0x7c => self.state.rounding = Rounding::Up,
            0x7d => self.state.rounding = Rounding::Down,
            0x80 => self.each(|r, p| {
                if let Some(on) = r.glyph.on.get_mut(p) {
                    *on = !*on;
                }
            })?,
            0x81 | 0x82 => {
                let (high, low) = (self.pop_index(), self.pop_index());
                let end = high.saturating_add(1).min(self.glyph.on.len());
                if let Some(range) = self.glyph.on.get_mut(low..end) {
                    range.fill(op == 0x81);
                }
            }
            0x86 | 0x87 => {
                let (p2, p1) = (self.pop_index(), self.pop_index());
                self.state.dual = direction(op, self.original(1, p1), self.original(2, p2));
                self.state.projection = direction(op, self.current(1, p1), self.current(2, p2));
            }
            0x88 => {
                // The version of the rasterizer; no rotation, no stretching.
                let v = if self.pop() & 1 != 0 { 35 } else { 0 };
                self.push(v)?;
            }
            0x89 => {
                let code = self.pop();
                let function = self.define()?;
                if let Ok(code) = u8::try_from(code)
                    && self.instructions.len() < 256
                {
                    self.instructions.push((code, function));
                }
            }
            0x8a => {
                let n = self.stack.len();
                if n >= 3 {
                    self.stack[n - 3..].rotate_left(1);
                }
            }
            0x8e => {
                let (selector, v) = (self.pop(), self.pop());
                if self.place == Place::Control && matches!(selector, 1 | 2) {
                    let bit = 1 << (selector - 1);
                    self.state.control &= !bit;
                    if v != 0 {
                        self.state.control |= bit;
                    }
                }
            }
            0xc0..=0xdf => self.move_direct(op),
            0xe0..=0xff => self.move_indirect(op),
            _ => {
                let own = self.instructions.iter().rev().find(|i| i.0 == op);
                self.call(own.map(|i| i.1), 1)?;
            }
        }
        Ok(())
    }

    fn push_data(&mut self, op: u8) -> Step {
        let code = self.code(self.place);
        let (count, words) = match op {
            0x40 | 0x41 => {
                let n = code.get(self.at).copied().ok_or(Failed)?;
                self.at += 1;
                (usize::from(n), op == 0x41)
            }
            0xb0..=0xb7 => (usize::from(op - 0xb0) + 1, false),
            _ => (usize::from(op - 0xb8) + 1, true),
        };
        for _ in 0..count {
            let v = if words {
                self.at += 2;
                i32::from(i16_at(code, self.at - 2).ok_or(Failed)?)
            } else {
                self.at += 1;
                i32::from(*code.get(self.at - 1).ok_or(Failed)?)
            };
            self.push(v)?;
        }
        Ok(())
    }

    /// `ISECT`: a point where two lines cross.
    fn intersect(&mut self) {
        let [b1, b0, a1, a0, p] = [0; 5].map(|_| self.pop_index());
        let line = |r: &Self, k: usize, a: usize, b: usize| r.current(k, a).zip(r.current(k, b));
        let (Some((a0, a1)), Some((b0, b1))) = (line(self, 1, a0, a1), line(self, 0, b0, b1))
        else {
            return;
        };
        let wide = |v: Vector| v.map(f64::from);
        let (da, db, d) = (
            wide(minus(a1, a0)),
            wide(minus(b1, b0)),
            wide(minus(b0, a0)),
        );
        let cross = da[0] * db[1] - da[1] * db[0];
        let size = da[0].hypot(da[1]) * db[0].hypot(db[1]);
        let at = if cross.abs() > size * 0.05 {
            let t = (d[0] * db[1] - d[1] * db[0]) / cross;
            [0, 1].map(|k| (f64::from(a0[k]) + t * da[k]).round() as i32)
        } else {
            // Nearly parallel: the middle of the four ends.
            [0, 1].map(|k| {
                ((i64::from(a0[k]) + i64::from(a1[k]) + i64::from(b0[k]) + i64::from(b1[k])) / 4)
                    as i32
            })
        };
        let zone = self.zone_mut(2);
        if let (Some(c), Some(t)) = (zone.current.get_mut(p), zone.touched.get_mut(p)) {
            *c = at;
            *t = 3;
        }
    }

    /// The reference point of `SHP` and its like, and how far it has moved.
    fn reference_shift(&self, op: u8) -> ((usize, usize), Vector) {
        let (k, p) = if op & 1 != 0 {
            (0, self.state.reference[1])
        } else {
            (1, self.state.reference[2])
        };
        let moved = self.current(k, p).zip(self.original(k, p));
        let d = moved.map_or(0, |(c, o)| self.project(minus(c, o)));
        ((self.state.zones[k], p), self.along(d))
    }

    /// `SHC` and `SHZ`: all the points of a contour or of a zone.
    fn shift_many(&mut self, op: u8) {
        let k = self.pop_index();
        let ((zone, reference), by) = self.reference_shift(op);
        let contour = op < 0x36;
        let target = self.zone(2);
        let range = if contour {
            let start = match k.checked_sub(1) {
                None => 0,
                Some(b) => target.ends.get(b).map_or(usize::MAX, |e| e + 1),
            };
            start..target.ends.get(k).map_or(0, |e| e + 1)
        } else if self.state.zones[2] == 0 {
            0..target.current.len()
        } else {
            0..target.ends.last().map_or(0, |e| e + 1)
        };
        self.steps = self.steps.saturating_sub(range.len() as u32 / 4);
        for p in range {
            if p != reference || zone != self.state.zones[2] {
                self.shift(2, p, by, contour);
            }
        }
    }

    fn interpolate(&mut self) -> Step {
        let twilight = self.state.zones.contains(&0);
        let [_, rp1, rp2] = self.state.reference;
        let before = |r: &Self, k: usize, p: usize| {
            if twilight {
                r.original(k, p)
            } else {
                r.design(k, p)
            }
        };
        let (base, base_now) = (before(self, 0, rp1), self.current(0, rp1));
        let (end, end_now) = (before(self, 1, rp2), self.current(1, rp2));
        let (Some(base), Some(base_now)) = (base, base_now) else {
            return self.each(|_, _| {});
        };
        let old = end.map_or(0, |e| self.project_original(minus(e, base)));
        let new = end_now.map_or(0, |e| self.project(minus(e, base_now)));
        self.each(|r, p| {
            if let Some((was, now)) = before(r, 2, p).zip(r.current(2, p)) {
                let was = r.project_original(minus(was, base));
                let now = r.project(minus(now, base_now));
                let to = if old == 0 { was } else { scaled(was, new, old) };
                r.shift_along(2, p, to.wrapping_sub(now));
            }
        })
    }

    fn move_to_value(&mut self, op: u8) {
        let (k, p) = (self.pop_index(), self.pop_index());
        let mut d = self.values.get(k).copied().unwrap_or(0);
        if self.state.zones[0] == 0 {
            let f = self.state.freedom;
            self.place_twilight(0, p, [dot([d, 0], [f[0], 0]), dot([d, 0], [f[1], 0])]);
        }
        if let Some(c) = self.current(0, p) {
            let now = self.project(c);
            if op & 1 != 0 {
                if d.wrapping_sub(now).saturating_abs() > self.state.cut_in {
                    d = now;
                }
                d = self.round(d);
            }
            self.shift_along(0, p, d.wrapping_sub(now));
        }
        self.state.reference[0] = p;
        self.state.reference[1] = p;
    }

    fn single(&self, d: i32) -> i32 {
        let width = self.state.single_width;
        if d.wrapping_sub(width).saturating_abs() < self.state.single_cut_in {
            if d >= 0 {
                width
            } else {
                width.saturating_neg()
            }
        } else {
            d
        }
    }
    fn at_least(&self, op: u8, was: i32, d: i32) -> i32 {
        let min = self.state.min_distance;
        match (op & 8 != 0, was >= 0) {
            (false, _) => d,
            (true, true) => d.max(min),
            (true, false) => d.min(min.saturating_neg()),
        }
    }
    fn after_move(&mut self, op: u8, p: usize) {
        self.state.reference[1] = self.state.reference[0];
        self.state.reference[2] = p;
        if op & 16 != 0 {
            self.state.reference[0] = p;
        }
    }

    /// `MDRP`: keeps the distance to the reference point.
    fn move_direct(&mut self, op: u8) {
        let p = self.pop_index();
        let rp0 = self.state.reference[0];
        let twilight = self.state.zones[0] == 0 || self.state.zones[1] == 0;
        let was = if twilight {
            self.original(1, p).zip(self.original(0, rp0))
        } else {
            self.design(1, p).zip(self.design(0, rp0))
        };
        if let (Some((a, b)), Some((c, r))) = (was, self.current(1, p).zip(self.current(0, rp0))) {
            let was = self.single(self.project_original(minus(a, b)));
            let d = if op & 4 != 0 { self.round(was) } else { was };
            let d = self.at_least(op, was, d);
            let now = self.project(minus(c, r));
            self.shift_along(1, p, d.wrapping_sub(now));
        }
        self.after_move(op, p);
    }

    /// `MIRP`: takes the distance from the control values.
    fn move_indirect(&mut self, op: u8) {
        let (k, p) = (self.pop_index(), self.pop_index());
        let mut d = self.single(self.values.get(k).copied().unwrap_or(0));
        let rp0 = self.state.reference[0];
        if self.state.zones[1] == 0
            && let Some(o) = self.original(0, rp0)
        {
            let f = self.state.freedom;
            let by = [dot([d, 0], [f[0], 0]), dot([d, 0], [f[1], 0])];
            self.place_twilight(1, p, [o[0].wrapping_add(by[0]), o[1].wrapping_add(by[1])]);
        }
        let was = self.original(1, p).zip(self.original(0, rp0));
        if let (Some((a, b)), Some((c, r))) = (was, self.current(1, p).zip(self.current(0, rp0))) {
            let was = self.project_original(minus(a, b));
            let now = self.project(minus(c, r));
            if self.state.auto_flip && (was ^ d) < 0 {
                d = d.saturating_neg();
            }
            if op & 4 != 0 {
                let near = d.wrapping_sub(was).saturating_abs() <= self.state.cut_in;
                if self.state.zones[0] == self.state.zones[1] && !near {
                    d = was;
                }
                d = self.round(d);
            }
            let d = self.at_least(op, was, d);
            self.shift_along(1, p, d.wrapping_sub(now));
        }
        self.after_move(op, p);
    }

    fn deltas(&mut self, op: u8) -> Step {
        let count = self.pop_index();
        self.steps = self
            .steps
            .checked_sub(count.min(1 << 20) as u32 / 4)
            .ok_or(Failed)?;
        let first = match op {
            0x71 | 0x74 => 16,
            0x72 | 0x75 => 32,
            _ => 0,
        };
        for _ in 0..count {
            if self.stack.is_empty() {
                break;
            }
            let (target, arg) = (self.pop_index(), self.pop());
            if (arg >> 4 & 15) + first + self.state.delta_base != self.hinter.units {
                continue;
            }
            let step = (arg & 15) - 8;
            let step = if step >= 0 { step + 1 } else { step };
            let d = step * (1 << (6 - self.state.delta_shift));
            if op >= 0x73 {
                if let Some(v) = self.values.get_mut(target) {
                    *v = v.wrapping_add(d);
                }
            } else {
                self.shift_along(0, target, d);
            }
        }
        Ok(())
    }

    /// `IUP`: moves the points nobody touched along with those around them.
    fn interpolate_untouched(&mut self, axis: usize) {
        let zone = &mut self.glyph;
        let bit = 1 << axis;
        let mut start = 0;
        for &end in &zone.ends {
            let points = start..end + 1;
            start = end + 1;
            let Some(touched) = zone.touched.get(points.clone()) else {
                return;
            };
            let moved: Vec<usize> = (0..touched.len())
                .filter(|&i| touched[i] & bit != 0)
                .map(|i| points.start + i)
                .collect();
            let Some(&first) = moved.first() else {
                continue;
            };
            for (i, &a) in moved.iter().enumerate() {
                let b = moved.get(i + 1).copied().unwrap_or(first);
                let mut p = a;
                loop {
                    p = if p == end { points.start } else { p + 1 };
                    if p == b || p == a {
                        break;
                    }
                    let near = |q: usize| {
                        (
                            zone.design[q][axis],
                            zone.original[q][axis],
                            zone.current[q][axis],
                        )
                    };
                    zone.current[p][axis] = between(near(a), near(b), near(p));
                }
            }
        }
    }
}

/// Where a point goes between two others that moved. Each is given as
/// designed, before and now.
fn between(a: (i32, i32, i32), b: (i32, i32, i32), p: (i32, i32, i32)) -> i32 {
    let (a, b) = if a.0 <= b.0 { (a, b) } else { (b, a) };
    if p.0 <= a.0 {
        p.1.wrapping_add(a.2.wrapping_sub(a.1))
    } else if p.0 >= b.0 {
        p.1.wrapping_add(b.2.wrapping_sub(b.1))
    } else {
        a.2.wrapping_add(scaled(p.0 - a.0, b.2.wrapping_sub(a.2), b.0 - a.0))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]
    use super::super::fixtures::{glyf_square, truetype};
    use super::super::truetype::TrueType;
    use super::*;
    use std::sync::Arc;

    fn blob(d: &[u8]) -> Blob {
        Blob::new(Arc::new(d.to_vec()))
    }
    fn hinter(font: &[u8], control: &[u8]) -> Option<Hinter> {
        Hinter::new(blob(font), blob(control), &[0, 100, 0, 50], &[], 1000.0)
    }
    /// What a program leaves on the stack.
    fn stack(program: &[u8]) -> Option<Vec<i32>> {
        // Function 1 doubles; function 2 calls itself.
        let font = [
            0xb0, 1, 0x2c, 0x20, 0x60, 0x2d, 0xb0, 2, 0x2c, 0xb0, 2, 0x2b, 0x2d,
        ];
        let h = hinter(&font, &[]).expect("font program");
        let mut run = Run::new(&h, program, Zone::blank(4), GLYPH_STEPS_MAX);
        run.run(Place::Glyph).ok()?;
        Some(run.stack)
    }

    #[test]
    fn arithmetic_branches_and_calls_work() {
        let same = |program: &[u8], want: &[i32]| {
            assert_eq!(stack(program).as_deref(), Some(want), "{program:x?}");
        };
        same(&[0xb1, 7, 3, 0x61], &[4]);
        same(&[0xb8, 0xff, 0xff, 0x64], &[1]);
        same(&[0xb1, 128, 128, 0x63], &[256]);
        same(&[0xb1, 192, 128, 0x62], &[96]);
        same(&[0xb2, 1, 2, 3, 0x8a], &[2, 3, 1]);
        same(&[0xb3, 9, 8, 7, 3, 0x26], &[8, 7, 9]);
        same(&[0xb3, 9, 8, 7, 3, 0x25], &[9, 8, 7, 9]);
        // Data that look like an instruction are stepped over.
        same(&[0xb0, 0, 0x58, 0xb0, 0x59, 0x1b, 0xb0, 5, 0x59], &[5]);
        same(&[0xb0, 1, 0x58, 0xb0, 4, 0x1b, 0xb0, 5, 0x59], &[4]);
        same(&[0xb0, 3, 0x1c, 0xb0, 1, 0xb0, 2], &[2]);
        same(&[0xb2, 3, 1, 1, 0x2b], &[3, 2]);
        same(&[0xb2, 3, 3, 1, 0x2a], &[24]);
        same(&[0xb0, 70, 0x68, 0xb0, 0, 0x45], &[64, 6400]);
        same(&[0x18, 0xb0, 40, 0x56], &[1]);
        // Operands that are not there are zero.
        same(&[0x60], &[0]);
        assert!(stack(&[0xb1, 1, 0, 0x62]).is_none());
        assert!(stack(&[0xb1, 1]).is_none());
        assert!(stack(&[0xb0, 9, 0x2b]).is_none());
    }

    #[test]
    fn rounding_follows_its_state() {
        let round = |state: &[u8], v: i16| {
            let [a, b] = v.to_be_bytes();
            stack(&[state, &[0xb8, a, b, 0x68]].concat()).expect("stack")[0]
        };
        assert_eq!(
            [31, 32, -31, -32].map(|v| round(&[0x18], v)),
            [0, 64, 0, -64]
        );
        assert_eq!([1, 64, -1].map(|v| round(&[0x19], v)), [32, 96, -32]);
        assert_eq!([15, 16, 48].map(|v| round(&[0x3d], v)), [0, 32, 64]);
        assert_eq!([63, 65].map(|v| round(&[0x7d], v)), [0, 64]);
        assert_eq!([63, 65].map(|v| round(&[0x7c], v)), [64, 128]);
        assert_eq!(round(&[0x7a], 33), 33);
        // Period 1, phase 1/2, threshold 1/2: halves of the grid.
        assert_eq!([10, 70].map(|v| round(&[0xb0, 0x68, 0x76], v)), [32, 96]);
    }

    #[test]
    fn programs_without_end_stop() {
        // A jump to itself, a function without end, and one push too many.
        assert!(hinter(&[], &[0xb8, 0xff, 0xfd, 0x1c]).is_none());
        assert!(stack(&[0xb0, 2, 0x2b]).is_none());
        assert!(stack(&[0xb8, 0x7f, 0xff, 0x17, 0x20, 0xb8, 0xff, 0xfd, 0x1c]).is_none());
        // Instructions switched off for good.
        assert!(hinter(&[], &[0xb1, 1, 1, 0x8e]).is_none());
        assert!(hinter(&[], &[0xb1, 0, 1, 0x8e]).is_some());
    }

    #[test]
    fn points_move_and_take_the_others_along() {
        let h = hinter(&[], &[]).expect("hinter");
        let point = |x: f64, y: f64, end| Point {
            x,
            y,
            on: true,
            end,
        };
        let square = [
            point(0.0, 0.0, false),
            point(100.0, 0.0, false),
            point(100.0, 50.0, false),
            point(50.0, 90.0, true),
        ];
        let run = |program: &[u8]| {
            let mut points = square.to_vec();
            points.extend([point(0.0, 0.0, false); 4]);
            assert!(h.apply(program, &mut points));
            points[..4].iter().map(|p| (p.x, p.y)).collect::<Vec<_>>()
        };
        // Along x: point 0 stays, point 1 goes to the control value 0 (100)
        // from it plus a shift of 20, and the rest is interpolated.
        let moved = run(&[
            0x01, 0xb0, 0, 0x2e, 0xb8, 0x05, 0x00, 0xb0, 1, 0x23, 0x38, 0x31,
        ]);
        assert_eq!(
            moved,
            [(0.0, 0.0), (120.0, 0.0), (120.0, 50.0), (60.0, 90.0)]
        );
        // MIRP with the control value 1 (50) is too far to be taken.
        let kept = run(&[0x01, 0xb0, 0, 0x2e, 0xb1, 1, 1, 0xe4, 0x31]);
        assert_eq!(
            kept,
            [(0.0, 0.0), (100.0, 0.0), (100.0, 50.0), (50.0, 90.0)]
        );
        // Without the cut-in it is.
        let taken = run(&[0x01, 0xb0, 0, 0x2e, 0xb1, 1, 1, 0xe0, 0x31]);
        assert_eq!(taken, [(0.0, 0.0), (50.0, 0.0), (50.0, 50.0), (25.0, 90.0)]);
        // Points and zones that do not exist are left alone.
        run(&[
            0xb0, 200, 0x2f, 0xb0, 200, 0x10, 0xb1, 9, 200, 0xe0, 0xb0, 200, 0x34, 0xb0, 1, 0x36,
        ]);
    }

    #[test]
    fn a_font_put_together_by_instructions_is_known() {
        // Every glyph moves its box by 300 along x.
        let program: [u8; 14] = [
            0x01, 0xb3, 3, 2, 1, 0, 0xb8, 0x4b, 0, 0xb0, 4, 0x17, 0x38, 0x4d,
        ];
        let mut square = glyf_square(100, 50, 60);
        square.splice(12..14, [&[0, program.len() as u8][..], &program].concat());
        let glyphs = vec![square; 9];
        let left = |font: Vec<u8>| {
            let f = TrueType::parse(&blob(&font), 0).expect("font");
            (f.outline(4).bounds()[0] * 1000.0).round()
        };
        let programs = |len: usize| [(b"fpgm", vec![0; len])];
        assert_eq!(left(truetype(&glyphs, &[], &programs(4096))), 400.0);
        // Too short a font program to be one of those fonts.
        assert_eq!(left(truetype(&glyphs, &[], &programs(4095))), 100.0);
    }

    #[test]
    fn random_programs_do_no_harm() {
        let mut seed = 7u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 24) as u8
        };
        let h = hinter(&[0xb0, 1, 0x2c, 0x20, 0x60, 0x2d], &[]).expect("hinter");
        for _ in 0..3000 {
            let mut program = vec![
                0xb7,
                next() & 15,
                next() & 15,
                next(),
                next() & 3,
                next() & 7,
                next(),
                next(),
                next() & 7,
            ];
            program.extend((0..40).map(|_| next()));
            let mut points = vec![
                Point {
                    x: 3.0,
                    y: 4.0,
                    on: true,
                    end: false
                };
                9
            ];
            points[4].end = true;
            h.apply(&program, &mut points);
            hinter(&program, &program);
        }
    }
}
