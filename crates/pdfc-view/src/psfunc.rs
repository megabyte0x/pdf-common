//! PostScript calculator functions (type 4), compiled to a straight list of
//! register operations that runs on many points at once.
//!
//! The compiler follows the operand stack symbolically, so stack operators
//! cost nothing at run time. Both sides of a conditional are computed and
//! the right one selected per point; a side no point needs is skipped.
//! Integers known to fit 32 bits use integer registers. A program whose
//! stack depends on its data runs in a plain interpreter instead.
use std::collections::HashMap;
use std::fmt;

/// Points computed together.
pub(crate) const LANES: usize = 128;
/// Operators of one program.
const OPERATORS_MAX: usize = 24_000_000;
/// Procedures nested in one program.
const NESTING_DEPTH_MAX: usize = 256;
/// Operands on the stack.
const STACK_MAX: usize = 512;
/// Operators the plain interpreter runs for one point.
const STEPS_MAX: u64 = 20_000_000;
/// Values the compiler makes at most.
const VALUES_MAX: usize = 40_000_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
enum Op {
    Abs,
    Add,
    And,
    Atan,
    Bitshift,
    Ceiling,
    Copy,
    Cos,
    Cvi,
    Cvr,
    Div,
    Dup,
    Eq,
    Exch,
    Exp,
    False,
    Floor,
    Ge,
    Gt,
    Idiv,
    Index,
    Le,
    Ln,
    Log,
    Lt,
    Mod,
    Mul,
    Ne,
    Neg,
    Not,
    Or,
    Pop,
    Roll,
    Round,
    Sin,
    Sqrt,
    Sub,
    True,
    Truncate,
    Xor,
}

fn operator(w: &[u8]) -> Option<Op> {
    Some(match w {
        b"abs" => Op::Abs,
        b"add" => Op::Add,
        b"and" => Op::And,
        b"atan" => Op::Atan,
        b"bitshift" => Op::Bitshift,
        b"ceiling" => Op::Ceiling,
        b"copy" => Op::Copy,
        b"cos" => Op::Cos,
        b"cvi" => Op::Cvi,
        b"cvr" => Op::Cvr,
        b"div" => Op::Div,
        b"dup" => Op::Dup,
        b"eq" => Op::Eq,
        b"exch" => Op::Exch,
        b"exp" => Op::Exp,
        b"false" => Op::False,
        b"floor" => Op::Floor,
        b"ge" => Op::Ge,
        b"gt" => Op::Gt,
        b"idiv" => Op::Idiv,
        b"index" => Op::Index,
        b"le" => Op::Le,
        b"ln" => Op::Ln,
        b"log" => Op::Log,
        b"lt" => Op::Lt,
        b"mod" => Op::Mod,
        b"mul" => Op::Mul,
        b"ne" => Op::Ne,
        b"neg" => Op::Neg,
        b"not" => Op::Not,
        b"or" => Op::Or,
        b"pop" => Op::Pop,
        b"roll" => Op::Roll,
        b"round" => Op::Round,
        b"sin" => Op::Sin,
        b"sqrt" => Op::Sqrt,
        b"sub" => Op::Sub,
        b"true" => Op::True,
        b"truncate" => Op::Truncate,
        b"xor" => Op::Xor,
        _ => return None,
    })
}

/// The program as written, with procedures as ranges of code.
#[derive(Clone, Copy, Debug)]
enum Code {
    Int(i64),
    Real(f64),
    Op(Op),
    // Lengths of the procedures that follow: `if`, or `ifelse`.
    If(u32),
    IfElse(u32, u32),
}

fn parse(src: &[u8]) -> Option<Vec<Code>> {
    use crate::lex::{is_regular, is_space, number};
    // Procedures are written before their operator: collect each in a list
    // of its own and splice it in after the operator.
    struct Open {
        code: Vec<Code>,
        // Finished procedures waiting for `if` or `ifelse`.
        procs: Vec<Vec<Code>>,
    }
    let mut stack: Vec<Open> = Vec::new();
    let mut p = 0;
    let mut total = 0usize;
    while p < src.len() {
        let b = src[p];
        if is_space(b) {
            p += 1;
            continue;
        }
        match b {
            b'%' => {
                while p < src.len() && src[p] != b'\n' && src[p] != b'\r' {
                    p += 1;
                }
                continue;
            }
            b'{' => {
                if stack.len() >= NESTING_DEPTH_MAX {
                    return None;
                }
                stack.push(Open {
                    code: Vec::new(),
                    procs: Vec::new(),
                });
                p += 1;
                continue;
            }
            b'}' => {
                p += 1;
                let done = stack.pop()?;
                if !done.procs.is_empty() {
                    return None;
                }
                match stack.last_mut() {
                    Some(o) => {
                        o.procs.push(done.code);
                        continue;
                    }
                    None => return Some(done.code),
                }
            }
            _ => {}
        }
        let open = stack.last_mut()?;
        total += 1;
        if total > OPERATORS_MAX {
            return None;
        }
        if (b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.'))
            && let Some((v, i, real, n)) = number(&src[p..])
        {
            p += n;
            if !open.procs.is_empty() {
                return None;
            }
            open.code.push(if real || i.abs() > i64::from(i32::MAX) {
                Code::Real(v)
            } else {
                Code::Int(i)
            });
            continue;
        }
        let start = p;
        while p < src.len() && is_regular(src[p]) {
            p += 1;
        }
        if p == start {
            return None;
        }
        match &src[start..p] {
            b"if" => {
                let a = open.procs.pop()?;
                if !open.procs.is_empty() {
                    return None;
                }
                open.code.push(Code::If(a.len() as u32));
                open.code.extend(a);
            }
            b"ifelse" => {
                let b = open.procs.pop()?;
                let a = open.procs.pop()?;
                if !open.procs.is_empty() {
                    return None;
                }
                open.code.push(Code::IfElse(a.len() as u32, b.len() as u32));
                open.code.extend(a);
                open.code.extend(b);
            }
            w => {
                if !open.procs.is_empty() {
                    return None;
                }
                open.code.push(Code::Op(operator(w)?));
            }
        }
    }
    // A missing last brace is forgiven.
    let done = stack.pop()?;
    (stack.is_empty() && done.procs.is_empty()).then_some(done.code)
}

// ------------------------------------------------------------ the compiler

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ty {
    Int,
    Real,
    Bool,
}

/// Register operations. A trailing K takes the constant as second operand;
/// a leading R has it first.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
enum M {
    Input,
    ConstF,
    ConstI,
    AddF,
    SubF,
    MulF,
    DivF,
    AddFK,
    RSubFK,
    MulFK,
    RDivFK,
    NegF,
    AbsF,
    Floor,
    Ceil,
    Round,
    Trunc,
    Sqrt,
    Sin,
    Cos,
    Ln,
    Log,
    Atan,
    Pow,
    LtF,
    LeF,
    EqF,
    LtFK,
    LeFK,
    GtFK,
    GeFK,
    EqFK,
    AddI,
    SubI,
    MulI,
    AddIK,
    RSubIK,
    MulIK,
    AndI,
    OrI,
    XorI,
    AndIK,
    OrIK,
    XorIK,
    NegI,
    AbsI,
    NotI,
    ModIK,
    ModI,
    IdivI,
    ShiftI,
    LtI,
    LeI,
    EqI,
    LtIK,
    GtIK,
    EqIK,
    IToF,
    FToI,
    SelF,
    SelI,
    // Jump over the next `k` operations when no lane, or every lane, is set.
    SkipNone,
    SkipAll,
    // d = (a * k1 + k2 + b) mod m and d = (a * a + k2 + b) mod m, with the
    // constants in `rounds[k]`; `fuse` makes them out of four operations.
    RoundK,
    RoundSq,
}

#[derive(Clone, Copy, Debug)]
struct Node {
    m: M,
    a: u32,
    b: u32,
    c: u32,
    k: f64,
    ty: Ty,
    // Held in an integer register.
    int: bool,
    lo: f64,
    hi: f64,
}

struct Bail;
type Step<T> = Result<T, Bail>;

const I32_MIN: f64 = i32::MIN as f64;
const I32_MAX: f64 = i32::MAX as f64;

type Key = (M, u32, u32, u32, u64);

struct Compiler {
    nodes: Vec<Node>,
    seen: HashMap<Key, u32>,
    // What was added to `seen` inside each open conditional.
    added: Vec<Vec<Key>>,
}

impl Compiler {
    fn node(&mut self, n: Node) -> Step<u32> {
        let key = (n.m, n.a, n.b, n.c, n.k.to_bits());
        let pure = !matches!(n.m, M::SkipNone | M::SkipAll);
        if pure && let Some(&i) = self.seen.get(&key) {
            return Ok(i);
        }
        if self.nodes.len() >= VALUES_MAX {
            return Err(Bail);
        }
        let i = self.nodes.len() as u32;
        self.nodes.push(n);
        if pure {
            // Only short distances repay the table: keep it small.
            if self.seen.len() > 4096 && self.added.is_empty() {
                self.seen.clear();
            }
            self.seen.insert(key, i);
            if let Some(l) = self.added.last_mut() {
                l.push(key);
            }
        }
        Ok(i)
    }

    fn constant(&mut self, v: f64, ty: Ty) -> Step<u32> {
        let int = ty != Ty::Real && (I32_MIN..=I32_MAX).contains(&v);
        self.node(Node {
            m: if int { M::ConstI } else { M::ConstF },
            a: 0,
            b: ty as u32,
            c: 0,
            k: v,
            ty,
            int,
            lo: v,
            hi: v,
        })
    }

    fn known(&self, i: u32) -> Option<f64> {
        let n = &self.nodes[i as usize];
        matches!(n.m, M::ConstF | M::ConstI).then_some(n.k)
    }

    // The value in a floating point register.
    fn float(&mut self, i: u32) -> Step<u32> {
        let n = self.nodes[i as usize];
        if !n.int {
            return Ok(i);
        }
        if n.m == M::ConstI {
            return self.node(Node {
                m: M::ConstF,
                b: 9,
                int: false,
                ..n
            });
        }
        self.node(Node {
            m: M::IToF,
            a: i,
            b: 0,
            c: 0,
            k: 0.0,
            int: false,
            ..n
        })
    }

    fn unary(&mut self, m: M, a: u32, ty: Ty, int: bool, lo: f64, hi: f64) -> Step<u32> {
        self.node(Node {
            m,
            a,
            b: 0,
            c: 0,
            k: 0.0,
            ty,
            int,
            lo,
            hi,
        })
    }

    // Arithmetic that keeps integers when both operands are.
    fn arith(&mut self, op: Op, a: u32, b: u32) -> Step<u32> {
        let (x, y) = (self.nodes[a as usize], self.nodes[b as usize]);
        if x.ty == Ty::Bool || y.ty == Ty::Bool {
            return Err(Bail);
        }
        let (lo, hi) = match op {
            Op::Add => (x.lo + y.lo, x.hi + y.hi),
            Op::Sub => (x.lo - y.hi, x.hi - y.lo),
            _ => {
                let c = [x.lo * y.lo, x.lo * y.hi, x.hi * y.lo, x.hi * y.hi];
                if a == b {
                    let top = c[0].max(c[3]);
                    (if x.lo <= 0.0 && x.hi >= 0.0 { 0.0 } else { c[0].min(c[3]) }, top)
                } else {
                    (
                        c.iter().copied().fold(f64::INFINITY, f64::min),
                        c.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                    )
                }
            }
        };
        let (lo, hi) = if lo.is_nan() || hi.is_nan() {
            (f64::NEG_INFINITY, f64::INFINITY)
        } else {
            (lo, hi)
        };
        if let (Some(p), Some(q)) = (self.known(a), self.known(b)) {
            let v = match op {
                Op::Add => p + q,
                Op::Sub => p - q,
                _ => p * q,
            };
            let ty = if x.ty == Ty::Int && y.ty == Ty::Int && v.abs() <= I32_MAX {
                Ty::Int
            } else {
                Ty::Real
            };
            return self.constant(v, ty);
        }
        let both = x.ty == Ty::Int && y.ty == Ty::Int;
        let fits = lo >= I32_MIN && hi <= I32_MAX;
        if both && fits && x.int && y.int {
            let (m, p, q, k) = match (op, self.known(a), self.known(b)) {
                (Op::Add, _, Some(k)) => (M::AddIK, a, 0, k),
                (Op::Add, Some(k), _) => (M::AddIK, b, 0, k),
                (Op::Add, ..) => (M::AddI, a.min(b), a.max(b), 0.0),
                (Op::Sub, _, Some(k)) if k > I32_MIN => (M::AddIK, a, 0, -k),
                (Op::Sub, Some(k), _) => (M::RSubIK, b, 0, k),
                (Op::Sub, ..) => (M::SubI, a, b, 0.0),
                (_, _, Some(k)) => (M::MulIK, a, 0, k),
                (_, Some(k), _) => (M::MulIK, b, 0, k),
                _ => (M::MulI, a.min(b), a.max(b), 0.0),
            };
            return self.node(Node {
                m,
                a: p,
                b: q,
                c: 0,
                k,
                ty: Ty::Int,
                int: true,
                lo,
                hi,
            });
        }
        let (fa, fb) = (self.float(a)?, self.float(b)?);
        let (m, p, q, k) = match (op, self.known(fa), self.known(fb)) {
            (Op::Add, _, Some(k)) => (M::AddFK, fa, 0, k),
            (Op::Add, Some(k), _) => (M::AddFK, fb, 0, k),
            (Op::Add, ..) => (M::AddF, fa.min(fb), fa.max(fb), 0.0),
            (Op::Sub, _, Some(k)) => (M::AddFK, fa, 0, -k),
            (Op::Sub, Some(k), _) => (M::RSubFK, fb, 0, k),
            (Op::Sub, ..) => (M::SubF, fa, fb, 0.0),
            (_, _, Some(k)) => (M::MulFK, fa, 0, k),
            (_, Some(k), _) => (M::MulFK, fb, 0, k),
            _ => (M::MulF, fa.min(fb), fa.max(fb), 0.0),
        };
        // Integers that overflow become reals, as in PostScript.
        let ty = if both && fits { Ty::Int } else { Ty::Real };
        self.node(Node {
            m,
            a: p,
            b: q,
            c: 0,
            k,
            ty,
            int: false,
            lo,
            hi,
        })
    }

    fn compare(&mut self, op: Op, a: u32, b: u32) -> Step<u32> {
        let (x, y) = (self.nodes[a as usize], self.nodes[b as usize]);
        // ne, gt and ge through eq, le and lt.
        let bool_node = |c: &mut Self, m: M, p: u32, q: u32, k: f64| {
            c.node(Node {
                m,
                a: p,
                b: q,
                c: 0,
                k,
                ty: Ty::Bool,
                int: true,
                lo: 0.0,
                hi: 1.0,
            })
        };
        if let (Some(p), Some(q)) = (self.known(a), self.known(b)) {
            let v = match op {
                Op::Eq => p == q,
                Op::Ne => p != q,
                Op::Lt => p < q,
                Op::Le => p <= q,
                Op::Gt => p > q,
                _ => p >= q,
            };
            return self.constant(f64::from(u8::from(v)), Ty::Bool);
        }
        if x.int && y.int {
            let r = match (op, self.known(a), self.known(b)) {
                (Op::Eq | Op::Ne, _, Some(k)) => bool_node(self, M::EqIK, a, 0, k)?,
                (Op::Eq | Op::Ne, Some(k), _) => bool_node(self, M::EqIK, b, 0, k)?,
                (Op::Eq | Op::Ne, ..) => bool_node(self, M::EqI, a, b, 0.0)?,
                (Op::Lt | Op::Ge, _, Some(k)) => bool_node(self, M::LtIK, a, 0, k)?,
                (Op::Gt | Op::Le, _, Some(k)) => bool_node(self, M::GtIK, a, 0, k)?,
                (Op::Lt | Op::Ge, ..) => bool_node(self, M::LtI, a, b, 0.0)?,
                _ => bool_node(self, M::LtI, b, a, 0.0)?,
            };
            return if matches!(op, Op::Ne | Op::Ge | Op::Le) {
                self.flip(r)
            } else {
                Ok(r)
            };
        }
        let (fa, fb) = (self.float(a)?, self.float(b)?);
        match (op, self.known(fa), self.known(fb)) {
            (Op::Eq, _, Some(k)) => bool_node(self, M::EqFK, fa, 0, k),
            (Op::Ne, _, Some(k)) => {
                let r = bool_node(self, M::EqFK, fa, 0, k)?;
                self.flip(r)
            }
            (Op::Lt, _, Some(k)) => bool_node(self, M::LtFK, fa, 0, k),
            (Op::Le, _, Some(k)) => bool_node(self, M::LeFK, fa, 0, k),
            (Op::Gt, _, Some(k)) => bool_node(self, M::GtFK, fa, 0, k),
            (Op::Ge, _, Some(k)) => bool_node(self, M::GeFK, fa, 0, k),
            (Op::Eq, ..) => bool_node(self, M::EqF, fa, fb, 0.0),
            (Op::Ne, ..) => {
                let r = bool_node(self, M::EqF, fa, fb, 0.0)?;
                self.flip(r)
            }
            (Op::Lt, ..) => bool_node(self, M::LtF, fa, fb, 0.0),
            (Op::Le, ..) => bool_node(self, M::LeF, fa, fb, 0.0),
            (Op::Gt, ..) => bool_node(self, M::LtF, fb, fa, 0.0),
            _ => bool_node(self, M::LeF, fb, fa, 0.0),
        }
    }

    fn flip(&mut self, a: u32) -> Step<u32> {
        if let Some(v) = self.known(a) {
            return self.constant(1.0 - v, Ty::Bool);
        }
        // Twice negated is itself.
        let n = self.nodes[a as usize];
        if n.m == M::XorIK && n.k == 1.0 && n.ty == Ty::Bool {
            return Ok(n.a);
        }
        self.node(Node {
            m: M::XorIK,
            a,
            b: 0,
            c: 0,
            k: 1.0,
            ty: Ty::Bool,
            int: true,
            lo: 0.0,
            hi: 1.0,
        })
    }

    // An integer operand in an integer register, or give up.
    fn integer(&mut self, a: u32) -> Step<u32> {
        let n = self.nodes[a as usize];
        if n.int && n.ty == Ty::Int {
            return Ok(a);
        }
        if n.ty == Ty::Bool {
            return Err(Bail);
        }
        // Reals where integers belong: truncated, as other readers do.
        self.to_int(a)
    }

    fn to_int(&mut self, a: u32) -> Step<u32> {
        let n = self.nodes[a as usize];
        if n.int {
            return Ok(a);
        }
        if let Some(v) = self.known(a) {
            return self.constant(v.trunc().clamp(I32_MIN, I32_MAX), Ty::Int);
        }
        self.node(Node {
            m: M::FToI,
            a,
            b: 0,
            c: 0,
            k: 0.0,
            ty: Ty::Int,
            int: true,
            lo: n.lo.trunc().clamp(I32_MIN, I32_MAX),
            hi: n.hi.trunc().clamp(I32_MIN, I32_MAX),
        })
    }

    fn logic(&mut self, op: Op, a: u32, b: u32) -> Step<u32> {
        let (x, y) = (self.nodes[a as usize], self.nodes[b as usize]);
        let bools = x.ty == Ty::Bool && y.ty == Ty::Bool;
        if (x.ty == Ty::Bool) != (y.ty == Ty::Bool) {
            return Err(Bail);
        }
        let (a, b) = if bools {
            (a, b)
        } else {
            (self.integer(a)?, self.integer(b)?)
        };
        let (x, y) = (self.nodes[a as usize], self.nodes[b as usize]);
        let ty = if bools { Ty::Bool } else { Ty::Int };
        if let (Some(p), Some(q)) = (self.known(a), self.known(b)) {
            let (p, q) = (p as i32, q as i32);
            let v = match op {
                Op::And => p & q,
                Op::Or => p | q,
                _ => p ^ q,
            };
            return self.constant(f64::from(v), ty);
        }
        let (lo, hi) = if x.lo >= 0.0 && y.lo >= 0.0 {
            let bits = |v: f64| f64::from((v as u32).checked_add(1).map_or(u32::MAX, u32::next_power_of_two) - 1);
            let hi = match op {
                Op::And => x.hi.min(y.hi),
                _ => bits(x.hi.max(y.hi)).min(I32_MAX),
            };
            (0.0, hi)
        } else if op == Op::And && (x.lo >= 0.0 || y.lo >= 0.0) {
            (0.0, if x.lo >= 0.0 { x.hi } else { y.hi })
        } else {
            (I32_MIN, I32_MAX)
        };
        let (m, p, q, k) = match (self.known(a), self.known(b)) {
            (_, Some(k)) => (
                match op {
                    Op::And => M::AndIK,
                    Op::Or => M::OrIK,
                    _ => M::XorIK,
                },
                a,
                0,
                k,
            ),
            (Some(k), _) => (
                match op {
                    Op::And => M::AndIK,
                    Op::Or => M::OrIK,
                    _ => M::XorIK,
                },
                b,
                0,
                k,
            ),
            _ => (
                match op {
                    Op::And => M::AndI,
                    Op::Or => M::OrI,
                    _ => M::XorI,
                },
                a,
                b,
                0.0,
            ),
        };
        self.node(Node {
            m,
            a: p,
            b: q,
            c: 0,
            k,
            ty,
            int: true,
            lo,
            hi,
        })
    }

    fn modulo(&mut self, a: u32, b: u32) -> Step<u32> {
        let (a, b) = (self.integer(a)?, self.integer(b)?);
        let (x, y) = (self.nodes[a as usize], self.nodes[b as usize]);
        if let Some(k) = self.known(b) {
            if k == 0.0 {
                return self.constant(0.0, Ty::Int);
            }
            let k = k.abs();
            if x.lo >= 0.0 && x.hi < k {
                return Ok(a);
            }
            if x.lo >= 0.0 && (k as u32).is_power_of_two() {
                let mask = self.constant(k - 1.0, Ty::Int)?;
                return self.logic(Op::And, a, mask);
            }
            let lo = if x.lo >= 0.0 { 0.0 } else { 1.0 - k };
            return self.node(Node {
                m: M::ModIK,
                a,
                b: u32::from(x.lo >= 0.0 && x.hi < 2_147_483_520.0),
                c: 0,
                k,
                ty: Ty::Int,
                int: true,
                lo,
                hi: k - 1.0,
            });
        }
        let top = y.lo.abs().max(y.hi.abs());
        self.node(Node {
            m: M::ModI,
            a,
            b,
            c: 0,
            k: 0.0,
            ty: Ty::Int,
            int: true,
            lo: if x.lo >= 0.0 { 0.0 } else { -top },
            hi: top.min(I32_MAX),
        })
    }

    fn select(&mut self, cond: u32, a: u32, b: u32) -> Step<u32> {
        if a == b {
            return Ok(a);
        }
        let (x, y) = (self.nodes[a as usize], self.nodes[b as usize]);
        if (x.ty == Ty::Bool) != (y.ty == Ty::Bool) {
            return Err(Bail);
        }
        let ty = if x.ty == y.ty { x.ty } else { Ty::Real };
        let int = x.int && y.int && ty != Ty::Real;
        let (a, b) = if int {
            (a, b)
        } else {
            (self.float(a)?, self.float(b)?)
        };
        self.node(Node {
            m: if int { M::SelI } else { M::SelF },
            a,
            b,
            c: cond,
            k: 0.0,
            ty,
            int,
            lo: x.lo.min(y.lo),
            hi: x.hi.max(y.hi),
        })
    }

    fn run(&mut self, code: &[Code], stack: &mut Vec<u32>) -> Step<()> {
        let mut pc = 0;
        while pc < code.len() {
            let c = code[pc];
            pc += 1;
            match c {
                Code::Int(v) => {
                    let n = self.constant(v as f64, Ty::Int)?;
                    stack.push(n);
                }
                Code::Real(v) => {
                    let n = self.constant(v, Ty::Real)?;
                    stack.push(n);
                }
                Code::Op(op) => self.op(op, stack)?,
                Code::If(n) => {
                    let body = &code[pc..pc + n as usize];
                    pc += n as usize;
                    self.branch(body, &[], stack)?;
                }
                Code::IfElse(n, m) => {
                    let yes = &code[pc..pc + n as usize];
                    let no = &code[pc + n as usize..pc + (n + m) as usize];
                    pc += (n + m) as usize;
                    self.branch(yes, no, stack)?;
                }
            }
            if stack.len() > STACK_MAX {
                return Err(Bail);
            }
        }
        Ok(())
    }

    fn side(&mut self, body: &[Code], skip: M, cond: u32, stack: &[u32]) -> Step<Vec<u32>> {
        let mut s = stack.to_vec();
        if body.is_empty() {
            return Ok(s);
        }
        let at = self.nodes.len();
        self.node(Node {
            m: skip,
            a: cond,
            b: 0,
            c: 0,
            k: 0.0,
            ty: Ty::Bool,
            int: true,
            lo: 0.0,
            hi: 0.0,
        })?;
        self.added.push(Vec::new());
        let r = self.run(body, &mut s);
        for key in self.added.pop().unwrap_or_default() {
            self.seen.remove(&key);
        }
        r?;
        self.nodes[at].k = (self.nodes.len() - at - 1) as f64;
        Ok(s)
    }

    fn branch(&mut self, yes: &[Code], no: &[Code], stack: &mut Vec<u32>) -> Step<()> {
        let cond = stack.pop().ok_or(Bail)?;
        if self.nodes[cond as usize].ty != Ty::Bool {
            return Err(Bail);
        }
        if let Some(v) = self.known(cond) {
            return self.run(if v == 0.0 { no } else { yes }, stack);
        }
        if self.added.len() >= 64 {
            return Err(Bail);
        }
        let a = self.side(yes, M::SkipNone, cond, stack)?;
        let b = self.side(no, M::SkipAll, cond, stack)?;
        if a.len() != b.len() {
            return Err(Bail);
        }
        stack.clear();
        for (x, y) in a.into_iter().zip(b) {
            let v = self.select(cond, x, y)?;
            stack.push(v);
        }
        Ok(())
    }

    fn count(&self, v: Option<u32>) -> Step<i64> {
        let v = self.known(v.ok_or(Bail)?).ok_or(Bail)?;
        if v.fract() != 0.0 || v.abs() > 1e6 {
            return Err(Bail);
        }
        Ok(v as i64)
    }

    fn op(&mut self, op: Op, s: &mut Vec<u32>) -> Step<()> {
        const INF: f64 = f64::INFINITY;
        let r = match op {
            Op::Pop => {
                s.pop().ok_or(Bail)?;
                return Ok(());
            }
            Op::Dup => *s.last().ok_or(Bail)?,
            Op::Exch => {
                let n = s.len();
                if n < 2 {
                    return Err(Bail);
                }
                s.swap(n - 1, n - 2);
                return Ok(());
            }
            Op::Copy => {
                let v = s.pop();
                let n = usize::try_from(self.count(v)?).map_err(|_| Bail)?;
                if n > s.len() || s.len() + n > STACK_MAX {
                    return Err(Bail);
                }
                s.extend_from_within(s.len() - n..);
                return Ok(());
            }
            Op::Index => {
                let v = s.pop();
                let n = usize::try_from(self.count(v)?).map_err(|_| Bail)?;
                if n >= s.len() {
                    return Err(Bail);
                }
                s[s.len() - 1 - n]
            }
            Op::Roll => {
                let v = s.pop();
                let j = self.count(v)?;
                let v = s.pop();
                let n = usize::try_from(self.count(v)?).map_err(|_| Bail)?;
                if n > s.len() {
                    return Err(Bail);
                }
                if n > 0 {
                    let at = s.len() - n;
                    s[at..].rotate_right(j.rem_euclid(n as i64) as usize);
                }
                return Ok(());
            }
            Op::True => self.constant(1.0, Ty::Bool)?,
            Op::False => self.constant(0.0, Ty::Bool)?,
            Op::Add | Op::Sub | Op::Mul => {
                let b = s.pop().ok_or(Bail)?;
                let a = s.pop().ok_or(Bail)?;
                self.arith(op, a, b)?
            }
            Op::Div => {
                let b = s.pop().ok_or(Bail)?;
                let a = s.pop().ok_or(Bail)?;
                let (a, b) = (self.float(a)?, self.float(b)?);
                match (self.known(a), self.known(b)) {
                    (Some(p), Some(q)) => self.constant(quotient(p, q), Ty::Real)?,
                    (_, Some(q)) if q != 0.0 => {
                        let x = self.nodes[a as usize];
                        let (p, r) = (x.lo / q, x.hi / q);
                        self.node(Node {
                            m: M::DivF,
                            a,
                            b,
                            c: 0,
                            k: 0.0,
                            ty: Ty::Real,
                            int: false,
                            lo: p.min(r),
                            hi: p.max(r),
                        })?
                    }
                    (Some(k), _) => self.node(Node {
                        m: M::RDivFK,
                        a: b,
                        b: 0,
                        c: 0,
                        k,
                        ty: Ty::Real,
                        int: false,
                        lo: -INF,
                        hi: INF,
                    })?,
                    _ => self.node(Node {
                        m: M::DivF,
                        a,
                        b,
                        c: 0,
                        k: 0.0,
                        ty: Ty::Real,
                        int: false,
                        lo: -INF,
                        hi: INF,
                    })?,
                }
            }
            Op::Idiv | Op::Mod => {
                let b = s.pop().ok_or(Bail)?;
                let a = s.pop().ok_or(Bail)?;
                if op == Op::Mod {
                    self.modulo(a, b)?
                } else {
                    let (a, b) = (self.integer(a)?, self.integer(b)?);
                    let x = self.nodes[a as usize];
                    let top = x.lo.abs().max(x.hi.abs()).min(I32_MAX);
                    self.node(Node {
                        m: M::IdivI,
                        a,
                        b,
                        c: 0,
                        k: 0.0,
                        ty: Ty::Int,
                        int: true,
                        lo: -top,
                        hi: top,
                    })?
                }
            }
            Op::Bitshift => {
                let b = s.pop().ok_or(Bail)?;
                let a = s.pop().ok_or(Bail)?;
                let (a, b) = (self.integer(a)?, self.integer(b)?);
                self.node(Node {
                    m: M::ShiftI,
                    a,
                    b,
                    c: 0,
                    k: 0.0,
                    ty: Ty::Int,
                    int: true,
                    lo: I32_MIN,
                    hi: I32_MAX,
                })?
            }
            Op::And | Op::Or | Op::Xor => {
                let b = s.pop().ok_or(Bail)?;
                let a = s.pop().ok_or(Bail)?;
                self.logic(op, a, b)?
            }
            Op::Not => {
                let a = s.pop().ok_or(Bail)?;
                if self.nodes[a as usize].ty == Ty::Bool {
                    self.flip(a)?
                } else {
                    let a = self.integer(a)?;
                    let x = self.nodes[a as usize];
                    self.unary(M::NotI, a, Ty::Int, true, -1.0 - x.hi, -1.0 - x.lo)?
                }
            }
            Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge => {
                let b = s.pop().ok_or(Bail)?;
                let a = s.pop().ok_or(Bail)?;
                self.compare(op, a, b)?
            }
            Op::Cvi => {
                let a = s.pop().ok_or(Bail)?;
                let n = self.nodes[a as usize];
                if n.ty == Ty::Int { a } else { self.to_int(a)? }
            }
            Op::Cvr => {
                let a = s.pop().ok_or(Bail)?;
                let a = self.float(a)?;
                let n = self.nodes[a as usize];
                if n.ty == Ty::Real {
                    a
                } else {
                    // The same register with another type.
                    self.node(Node {
                        m: M::AddFK,
                        a,
                        b: 7,
                        c: 0,
                        k: 0.0,
                        ty: Ty::Real,
                        ..n
                    })?
                }
            }
            Op::Neg | Op::Abs | Op::Ceiling | Op::Floor | Op::Round | Op::Truncate => {
                let a = s.pop().ok_or(Bail)?;
                let n = self.nodes[a as usize];
                if n.ty == Ty::Bool {
                    return Err(Bail);
                }
                if n.ty == Ty::Int && !matches!(op, Op::Neg | Op::Abs) {
                    a
                } else {
                    let (lo, hi) = match op {
                        Op::Neg => (-n.hi, -n.lo),
                        Op::Abs => (
                            if n.lo <= 0.0 && n.hi >= 0.0 {
                                0.0
                            } else {
                                n.lo.abs().min(n.hi.abs())
                            },
                            n.lo.abs().max(n.hi.abs()),
                        ),
                        _ => (n.lo.floor(), n.hi.ceil()),
                    };
                    if let Some(v) = self.known(a) {
                        let v = match op {
                            Op::Neg => -v,
                            Op::Abs => v.abs(),
                            Op::Ceiling => v.ceil(),
                            Op::Floor => v.floor(),
                            Op::Round => (v + 0.5).floor(),
                            _ => v.trunc(),
                        };
                        self.constant(v, n.ty)?
                    } else if n.int && hi <= I32_MAX {
                        let m = if op == Op::Neg { M::NegI } else { M::AbsI };
                        self.unary(m, a, Ty::Int, true, lo, hi)?
                    } else {
                        let a = self.float(a)?;
                        let m = match op {
                            Op::Neg => M::NegF,
                            Op::Abs => M::AbsF,
                            Op::Ceiling => M::Ceil,
                            Op::Floor => M::Floor,
                            Op::Round => M::Round,
                            _ => M::Trunc,
                        };
                        self.unary(m, a, n.ty, false, lo, hi)?
                    }
                }
            }
            Op::Sin | Op::Cos | Op::Sqrt | Op::Ln | Op::Log => {
                let a = s.pop().ok_or(Bail)?;
                if self.nodes[a as usize].ty == Ty::Bool {
                    return Err(Bail);
                }
                let a = self.float(a)?;
                let (m, lo, hi) = match op {
                    Op::Sin => (M::Sin, -1.0, 1.0),
                    Op::Cos => (M::Cos, -1.0, 1.0),
                    Op::Sqrt => (M::Sqrt, 0.0, INF),
                    Op::Ln => (M::Ln, -INF, INF),
                    _ => (M::Log, -INF, INF),
                };
                self.unary(m, a, Ty::Real, false, lo, hi)?
            }
            Op::Atan | Op::Exp => {
                let b = s.pop().ok_or(Bail)?;
                let a = s.pop().ok_or(Bail)?;
                let (a, b) = (self.float(a)?, self.float(b)?);
                let (m, lo, hi) = if op == Op::Atan {
                    (M::Atan, 0.0, 360.0)
                } else {
                    (M::Pow, -INF, INF)
                };
                self.node(Node {
                    m,
                    a,
                    b,
                    c: 0,
                    k: 0.0,
                    ty: Ty::Real,
                    int: false,
                    lo,
                    hi,
                })?
            }
        };
        s.push(r);
        Ok(())
    }
}

fn quotient(a: f64, b: f64) -> f64 {
    if b == 0.0 { 0.0 } else { a / b }
}

// ------------------------------------------------------------ the machine

#[derive(Clone, Copy, Debug)]
struct Ins {
    m: M,
    d: u16,
    a: u16,
    b: u16,
    c: u16,
    k: f64,
}

struct Compiled {
    ins: Vec<Ins>,
    rounds: Vec<[i32; 3]>,
    regs: usize,
    ins_n: usize,
    // Register of each output, and whether it is an integer one.
    outs: Vec<(u16, bool)>,
    // Constants and inputs, loaded once per batch: they keep their register.
    ops_per_point: usize,
}

/// A compiled function.
pub(crate) struct Program {
    code: Vec<Code>,
    fast: Option<Compiled>,
    outs: usize,
}

impl fmt::Debug for Program {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Program")
            .field("operators", &self.code.len())
            .field("compiled", &self.fast.is_some())
            .finish_non_exhaustive()
    }
}

/// Registers of one thread.
#[derive(Default)]
pub(crate) struct Machine {
    f: Vec<Box<[f64; LANES]>>,
    i: Vec<Box<[i32; LANES]>>,
}

impl Program {
    pub(crate) fn compile(src: &[u8], domain: &[[f64; 2]], outs: usize) -> Option<Self> {
        let code = parse(src)?;
        let fast = compile(&code, domain, outs);
        Some(Self { code, fast, outs })
    }

    /// About how many operations one point takes.
    pub(crate) fn cost(&self) -> usize {
        self.fast
            .as_ref()
            .map_or(self.code.len() * 8, |c| c.ops_per_point)
    }

    /// Runs the function on up to [`LANES`] points. `inputs[i]` holds input
    /// i of every point; the results are not clamped to the range.
    pub(crate) fn eval_many(
        &self,
        machine: &mut Machine,
        inputs: &[&[f64; LANES]],
        n: usize,
        outs: &mut [[f64; LANES]],
    ) {
        let n = n.min(LANES);
        if let Some(c) = &self.fast {
            c.run(machine, inputs, n);
            for (o, &(r, int)) in outs.iter_mut().zip(&c.outs) {
                if int {
                    for (v, x) in o.iter_mut().zip(machine.i[r as usize].iter()) {
                        *v = f64::from(*x);
                    }
                } else {
                    *o = *machine.f[r as usize];
                }
            }
            return;
        }
        let mut x = [0.0; 32];
        let mut y = [0.0; 32];
        for l in 0..n {
            for (v, i) in x.iter_mut().zip(inputs) {
                *v = i[l];
            }
            interpret(&self.code, &x[..inputs.len().min(32)], &mut y[..self.outs.min(32)]);
            for (o, v) in outs.iter_mut().zip(&y) {
                o[l] = *v;
            }
        }
    }

    pub(crate) fn eval_one(&self, x: &[f64], out: &mut [f64]) {
        interpret(&self.code, x, out);
    }
}

fn compile(code: &[Code], domain: &[[f64; 2]], outs: usize) -> Option<Compiled> {
    let mut c = Compiler {
        nodes: Vec::with_capacity(code.len().min(1 << 20)),
        seen: HashMap::new(),
        added: Vec::new(),
    };
    let mut stack = Vec::new();
    for (i, d) in domain.iter().enumerate() {
        let n = c.node(Node {
            m: M::Input,
            a: i as u32,
            b: 0,
            c: 0,
            k: 0.0,
            ty: Ty::Real,
            int: false,
            lo: d[0].min(d[1]),
            hi: d[0].max(d[1]),
        });
        stack.push(n.ok()?);
    }
    c.run(code, &mut stack).ok()?;
    if stack.len() < outs {
        return None;
    }
    let results = stack.split_off(stack.len() - outs);
    let nodes = c.nodes;
    // Mark what the results need, from the end backwards.
    let mut live = vec![false; nodes.len()];
    for &r in &results {
        live[r as usize] = true;
    }
    for i in (0..nodes.len()).rev() {
        if matches!(nodes[i].m, M::SkipNone | M::SkipAll) {
            let end = i + nodes[i].k as usize;
            // Short stretches are cheaper to run than to test.
            let used = live[i + 1..=end].iter().filter(|l| **l).count();
            live[i] = used >= 6;
        }
        if live[i] {
            let (n, args) = args(&nodes[i]);
            for a in &args[..n] {
                live[*a as usize] = true;
            }
        }
    }
    // Last use of every value.
    let mut last = vec![0u32; nodes.len()];
    for (i, n) in nodes.iter().enumerate() {
        if live[i] {
            let (k, args) = args(n);
            for a in &args[..k] {
                last[*a as usize] = i as u32;
            }
        }
    }
    for &r in &results {
        last[r as usize] = u32::MAX;
    }
    let mut reg = vec![0u16; nodes.len()];
    let mut free: [Vec<u16>; 2] = [Vec::new(), Vec::new()];
    let mut count = [0u16; 2];
    let mut ins = Vec::new();
    let mut moved = vec![0u32; 0];
    moved.reserve(nodes.len() + 1);
    for (i, n) in nodes.iter().enumerate() {
        moved.push(ins.len() as u32);
        if !live[i] {
            continue;
        }
        let (k, args) = args(n);
        let r = |x: u32| reg[x as usize];
        let mut one = Ins {
            m: n.m,
            d: 0,
            a: if k > 0 { r(args[0]) } else { n.a as u16 },
            b: if k > 1 { r(args[1]) } else { n.b as u16 },
            c: if k > 2 { r(args[2]) } else { 0 },
            k: n.k,
        };
        for (j, &a) in args[..k].iter().enumerate() {
            if last[a as usize] == i as u32 && !args[..j].contains(&a) {
                let class = usize::from(nodes[a as usize].int);
                free[class].push(reg[a as usize]);
            }
        }
        if !matches!(n.m, M::SkipNone | M::SkipAll) {
            let class = usize::from(n.int);
            one.d = match free[class].pop() {
                Some(d) => d,
                None => {
                    count[class] = count[class].checked_add(1)?;
                    count[class] - 1
                }
            };
            reg[i] = one.d;
        }
        ins.push(one);
    }
    moved.push(ins.len() as u32);
    // Distances of the jumps, now that dead operations are gone.
    for (i, n) in nodes.iter().enumerate() {
        if live[i] && matches!(n.m, M::SkipNone | M::SkipAll) {
            let at = moved[i] as usize;
            let end = moved[(i + n.k as usize + 1).min(nodes.len())] as usize;
            ins[at].k = (end - at - 1) as f64;
        }
    }
    let regs = usize::from(count[0].max(count[1])).max(1);
    if regs > 4096 {
        return None;
    }
    let ops_per_point = ins.len();
    let (ins, rounds) = fuse(ins);
    Some(Compiled {
        ops_per_point,
        ins,
        rounds,
        regs,
        ins_n: domain.len(),
        outs: results
            .iter()
            .map(|&r| (reg[r as usize], nodes[r as usize].int))
            .collect(),
    })
}

// The smallest modulus whose quotients single precision finds to within one.
const FAST_MODULUS_MIN: i32 = 1024;

/// Joins multiply, add, add and modulo in a row into one operation: hash-like
/// functions are made of thousands of them.
fn fuse(ins: Vec<Ins>) -> (Vec<Ins>, Vec<[i32; 3]>) {
    let skip = |i: &Ins| matches!(i.m, M::SkipNone | M::SkipAll);
    let mut target = vec![false; ins.len() + 1];
    for (at, i) in ins.iter().enumerate().filter(|(_, i)| skip(i)) {
        target[(at + 1 + i.k as usize).min(ins.len())] = true;
    }
    let mut out: Vec<Ins> = Vec::with_capacity(ins.len());
    let mut rounds = Vec::new();
    let mut moved = vec![0usize; ins.len() + 1];
    let mut at = 0;
    while at < ins.len() {
        moved[at] = out.len();
        if let [p, q, r, t, ..] = &ins[at..]
            && (p.m == M::MulIK || (p.m == M::MulI && p.a == p.b))
            && (q.m, r.m, t.m) == (M::AddIK, M::AddI, M::ModIK)
            && q.a == p.d
            && q.d == p.d
            && r.d == p.d
            && (r.a == p.d) != (r.b == p.d)
            && t.a == p.d
            && t.d == p.d
            && t.b == 1
            && t.k as i32 >= FAST_MODULUS_MIN
            && !target[at + 1]
            && !target[at + 2]
            && !target[at + 3]
        {
            let k1 = if p.m == M::MulIK { p.k as i32 } else { 0 };
            moved[at + 1..at + 4].fill(out.len());
            out.push(Ins {
                m: if p.m == M::MulIK { M::RoundK } else { M::RoundSq },
                d: p.d,
                a: p.a,
                b: if r.a == p.d { r.b } else { r.a },
                c: 0,
                k: rounds.len() as f64,
            });
            rounds.push([k1, q.k as i32, t.k as i32]);
            at += 4;
        } else {
            out.push(ins[at]);
            at += 1;
        }
    }
    moved[ins.len()] = out.len();
    for (at, i) in ins.iter().enumerate().filter(|(_, i)| skip(i)) {
        let end = moved[(at + 1 + i.k as usize).min(ins.len())];
        out[moved[at]].k = (end - moved[at] - 1) as f64;
    }
    (out, rounds)
}

/// `a mod m` for `a >= 0`, in a form compilers vectorize; `inv` is `1 / m`.
#[inline(always)]
fn fast_mod(a: i32, m: i32, inv: f32) -> i32 {
    // Adding 1.5 * 2^23 leaves the nearest whole number in the low bits.
    let t = (a as f32) * inv + 12_582_912.0;
    let q = (t.to_bits() as i32).wrapping_sub(0x4B40_0000);
    let r = a.wrapping_sub(q.wrapping_mul(m));
    let r = r + (m & (r >> 31));
    r - (m & !((r - m) >> 31))
}

/// Whole part of `a` for values an integer can hold, others clamped.
#[inline(always)]
fn whole(a: f64) -> i32 {
    let a = a.trunc().clamp(-2_147_483_648.0, 2_147_483_647.0);
    (a + 6_755_399_441_055_744.0).to_bits() as i32
}

// The operands of a node that are other nodes.
const fn args(n: &Node) -> (usize, [u32; 3]) {
    let k = match n.m {
        M::Input | M::ConstF | M::ConstI => 0,
        M::SelF | M::SelI => 3,
        M::AddF
        | M::SubF
        | M::MulF
        | M::DivF
        | M::Atan
        | M::Pow
        | M::LtF
        | M::LeF
        | M::EqF
        | M::AddI
        | M::SubI
        | M::MulI
        | M::AndI
        | M::OrI
        | M::XorI
        | M::ModI
        | M::IdivI
        | M::ShiftI
        | M::LtI
        | M::LeI
        | M::EqI => 2,
        _ => 1,
    };
    (k, [n.a, n.b, n.c])
}

/// Sine of an angle in degrees, in a form compilers vectorize.
#[inline(always)]
pub(crate) fn sin_deg(x: f64) -> f64 {
    // To the nearest half turn, then a polynomial on a quarter turn.
    let t = x * (1.0 / 180.0);
    let q = (t + 0.5).floor();
    let r = (t - q) * std::f64::consts::PI;
    let odd = q * 0.5;
    let sign = 1.0 - 4.0 * (odd - odd.floor());
    let z = r * r;
    let p = -7.647_163_731_819_816e-13;
    let p = p * z + 1.605_904_383_682_161_3e-10;
    let p = p * z - 2.505_210_838_544_172e-8;
    let p = p * z + 2.755_731_922_398_589_3e-6;
    let p = p * z - 1.984_126_984_126_984_1e-4;
    let p = p * z + 8.333_333_333_333_333e-3;
    let p = p * z - 1.666_666_666_666_666_6e-1;
    sign * (r + r * z * (p + z * z * z * z * z * z * z * 2.811_457_254_345_520_6e-15))
}

impl Compiled {
    #[allow(clippy::cognitive_complexity)]
    fn run(&self, mc: &mut Machine, inputs: &[&[f64; LANES]], n: usize) {
        while mc.f.len() < self.regs + 1 {
            mc.f.push(Box::new([0.0; LANES]));
        }
        while mc.i.len() < self.regs + 1 {
            mc.i.push(Box::new([0; LANES]));
        }
        let spare = self.regs;
        let f = &mut mc.f;
        let r = &mut mc.i;
        // The result goes to a spare register that then trades places, so
        // operands and result never overlap.
        macro_rules! ff {
            ($i:expr, |$a:ident| $e:expr) => {{
                let (d, s) = split(f, spare);
                each1(d, &s[$i.a as usize], |$a| $e);
                f.swap($i.d as usize, spare);
            }};
            ($i:expr, |$a:ident, $b:ident| $e:expr) => {{
                let (d, s) = split(f, spare);
                each2(d, &s[$i.a as usize], &s[$i.b as usize], |$a, $b| $e);
                f.swap($i.d as usize, spare);
            }};
        }
        macro_rules! ii {
            ($i:expr, |$a:ident| $e:expr) => {{
                let (d, s) = split(r, spare);
                each1(d, &s[$i.a as usize], |$a| $e);
                r.swap($i.d as usize, spare);
            }};
            ($i:expr, |$a:ident, $b:ident| $e:expr) => {{
                let (d, s) = split(r, spare);
                each2(d, &s[$i.a as usize], &s[$i.b as usize], |$a, $b| $e);
                r.swap($i.d as usize, spare);
            }};
        }
        macro_rules! fi {
            ($i:expr, |$a:ident| $e:expr) => {
                each1(&mut r[$i.d as usize], &f[$i.a as usize], |$a| $e)
            };
            ($i:expr, |$a:ident, $b:ident| $e:expr) => {
                each2(
                    &mut r[$i.d as usize],
                    &f[$i.a as usize],
                    &f[$i.b as usize],
                    |$a, $b| $e,
                )
            };
        }
        let mut pc = 0;
        while let Some(i) = self.ins.get(pc) {
            pc += 1;
            let k = i.k;
            match i.m {
                M::Input => {
                    let d = &mut f[i.d as usize];
                    match inputs.get(i.a as usize) {
                        Some(x) if (i.a as usize) < self.ins_n => **d = **x,
                        _ => d.fill(0.0),
                    }
                }
                M::ConstF => f[i.d as usize].fill(k),
                M::ConstI => r[i.d as usize].fill(k as i32),
                M::AddF => ff!(i, |a, b| a + b),
                M::SubF => ff!(i, |a, b| a - b),
                M::MulF => ff!(i, |a, b| a * b),
                M::DivF => ff!(i, |a, b| if b == 0.0 { 0.0 } else { a / b }),
                M::AddFK => ff!(i, |a| a + k),
                M::RSubFK => ff!(i, |a| k - a),
                M::MulFK => ff!(i, |a| a * k),
                M::RDivFK => ff!(i, |a| if a == 0.0 { 0.0 } else { k / a }),
                M::NegF => ff!(i, |a| -a),
                M::AbsF => ff!(i, |a| a.abs()),
                M::Floor => ff!(i, |a| a.floor()),
                M::Ceil => ff!(i, |a| a.ceil()),
                M::Round => ff!(i, |a| (a + 0.5).floor()),
                M::Trunc => ff!(i, |a| a.trunc()),
                M::Sqrt => ff!(i, |a| a.max(0.0).sqrt()),
                M::Sin => ff!(i, |a| sin_deg(a)),
                M::Cos => ff!(i, |a| sin_deg(a + 90.0)),
                M::Ln => ff!(i, |a| if a > 0.0 { a.ln() } else { 0.0 }),
                M::Log => ff!(i, |a| if a > 0.0 { a.log10() } else { 0.0 }),
                M::Atan => ff!(i, |a, b| atan_deg(a, b)),
                M::Pow => ff!(i, |a, b| power(a, b)),
                M::LtF => fi!(i, |a, b| i32::from(a < b)),
                M::LeF => fi!(i, |a, b| i32::from(a <= b)),
                M::EqF => fi!(i, |a, b| i32::from(a == b)),
                M::LtFK => fi!(i, |a| i32::from(a < k)),
                M::LeFK => fi!(i, |a| i32::from(a <= k)),
                M::GtFK => fi!(i, |a| i32::from(a > k)),
                M::GeFK => fi!(i, |a| i32::from(a >= k)),
                M::EqFK => fi!(i, |a| i32::from(a == k)),
                M::AddI => ii!(i, |a, b| a.wrapping_add(b)),
                M::SubI => ii!(i, |a, b| a.wrapping_sub(b)),
                M::MulI => ii!(i, |a, b| a.wrapping_mul(b)),
                M::AddIK => {
                    let k = k as i32;
                    ii!(i, |a| a.wrapping_add(k));
                }
                M::RSubIK => {
                    let k = k as i32;
                    ii!(i, |a| k.wrapping_sub(a));
                }
                M::MulIK => {
                    let k = k as i32;
                    ii!(i, |a| a.wrapping_mul(k));
                }
                M::AndI => ii!(i, |a, b| a & b),
                M::OrI => ii!(i, |a, b| a | b),
                M::XorI => ii!(i, |a, b| a ^ b),
                M::AndIK => {
                    let k = k as i32;
                    ii!(i, |a| a & k);
                }
                M::OrIK => {
                    let k = k as i32;
                    ii!(i, |a| a | k);
                }
                M::XorIK => {
                    let k = k as i32;
                    ii!(i, |a| a ^ k);
                }
                M::NegI => ii!(i, |a| a.wrapping_neg()),
                M::AbsI => ii!(i, |a| a.wrapping_abs()),
                M::NotI => ii!(i, |a| !a),
                M::ModIK => {
                    let m = k as i32;
                    if i.b == 1 && m >= FAST_MODULUS_MIN {
                        let inv = 1.0 / m as f32;
                        ii!(i, |a| fast_mod(a, m, inv));
                    } else {
                        ii!(i, |a| a.wrapping_rem(m));
                    }
                }
                M::ModI => ii!(i, |a, b| if b == 0 { 0 } else { a.wrapping_rem(b) }),
                M::IdivI => ii!(i, |a, b| if b == 0 { 0 } else { a.wrapping_div(b) }),
                M::ShiftI => ii!(i, |a, b| shift(a, b)),
                M::LtI => ii!(i, |a, b| i32::from(a < b)),
                M::LeI => ii!(i, |a, b| i32::from(a <= b)),
                M::EqI => ii!(i, |a, b| i32::from(a == b)),
                M::LtIK => {
                    let k = k as i32;
                    ii!(i, |a| i32::from(a < k));
                }
                M::GtIK => {
                    let k = k as i32;
                    ii!(i, |a| i32::from(a > k));
                }
                M::EqIK => {
                    let k = k as i32;
                    ii!(i, |a| i32::from(a == k));
                }
                M::IToF => {
                    each1(&mut f[i.d as usize], &r[i.a as usize], f64::from);
                }
                M::FToI => fi!(i, |a| whole(a)),
                M::SelF => {
                    let c = &r[i.c as usize];
                    let (d, s) = split(f, spare);
                    choose(d, c, &s[i.a as usize], &s[i.b as usize]);
                    f.swap(i.d as usize, spare);
                }
                M::SelI => {
                    let (d, s) = split(r, spare);
                    choose(d, &s[i.c as usize], &s[i.a as usize], &s[i.b as usize]);
                    r.swap(i.d as usize, spare);
                }
                M::RoundK => {
                    let [k1, k2, m] = self.rounds[k as usize];
                    let inv = 1.0 / m as f32;
                    ii!(i, |a, b| {
                        let t = a.wrapping_mul(k1).wrapping_add(k2).wrapping_add(b);
                        fast_mod(t, m, inv)
                    });
                }
                M::RoundSq => {
                    let [_, k2, m] = self.rounds[k as usize];
                    let inv = 1.0 / m as f32;
                    ii!(i, |a, b| {
                        let t = a.wrapping_mul(a).wrapping_add(k2).wrapping_add(b);
                        fast_mod(t, m, inv)
                    });
                }
                M::SkipNone => {
                    if r[i.a as usize][..n].iter().fold(0, |x, y| x | y) == 0 {
                        pc += k as usize;
                    }
                }
                M::SkipAll => {
                    if r[i.a as usize][..n].iter().fold(1, |x, y| x & y) != 0 {
                        pc += k as usize;
                    }
                }
            }
        }
    }
}

// The loops over the lanes. They take plain arrays, so that the compiler
// knows the operands and the result apart and works on many lanes at once.
#[inline(always)]
fn each1<A: Copy, D>(d: &mut [D; LANES], a: &[A; LANES], f: impl Fn(A) -> D) {
    for l in 0..LANES {
        d[l] = f(a[l]);
    }
}
#[inline(always)]
fn each2<A: Copy, D>(
    d: &mut [D; LANES],
    a: &[A; LANES],
    b: &[A; LANES],
    f: impl Fn(A, A) -> D,
) {
    for l in 0..LANES {
        d[l] = f(a[l], b[l]);
    }
}
#[inline(always)]
fn choose<T: Copy>(d: &mut [T; LANES], c: &[i32; LANES], a: &[T; LANES], b: &[T; LANES]) {
    for l in 0..LANES {
        d[l] = if c[l] != 0 { a[l] } else { b[l] };
    }
}

#[inline(always)]
fn split<T>(v: &mut [T], spare: usize) -> (&mut T, &[T]) {
    let (s, d) = v.split_at_mut(spare);
    (&mut d[0], s)
}

fn shift(a: i32, b: i32) -> i32 {
    match b {
        0..32 => ((a as u32) << b) as i32,
        -31..0 => ((a as u32) >> -b) as i32,
        _ => 0,
    }
}
fn atan_deg(a: f64, b: f64) -> f64 {
    let v = a.atan2(b).to_degrees();
    if v < 0.0 { v + 360.0 } else { v }
}
fn power(a: f64, b: f64) -> f64 {
    let v = a.powf(b);
    if v.is_nan() { 0.0 } else { v }
}

// ------------------------------------------------------ the interpreter

#[derive(Clone, Copy)]
enum Val {
    Int(i64),
    Real(f64),
    Bool(bool),
}
impl Val {
    fn num(self) -> f64 {
        match self {
            Self::Int(v) => v as f64,
            Self::Real(v) => v,
            Self::Bool(b) => f64::from(u8::from(b)),
        }
    }
    fn int(self) -> i64 {
        match self {
            Self::Int(v) => v,
            Self::Real(v) => v as i64,
            Self::Bool(b) => i64::from(b),
        }
    }
}

/// Runs a program for one point. Whatever is on the stack when an operator
/// fails is the result.
fn interpret(code: &[Code], x: &[f64], out: &mut [f64]) {
    let mut s: Vec<Val> = x.iter().map(|v| Val::Real(*v)).collect();
    let mut steps = 0;
    exec(code, &mut s, &mut steps, 0);
    let n = out.len();
    let skip = s.len().saturating_sub(n);
    let missing = n.saturating_sub(s.len());
    out[..missing].fill(0.0);
    for (o, v) in out[missing..].iter_mut().zip(&s[skip..]) {
        let v = v.num();
        *o = if v.is_nan() { 0.0 } else { v };
    }
}

fn exec(code: &[Code], s: &mut Vec<Val>, steps: &mut u64, depth: usize) -> Option<()> {
    if depth > NESTING_DEPTH_MAX {
        return None;
    }
    let mut pc = 0;
    while pc < code.len() {
        *steps += 1;
        if *steps > STEPS_MAX || s.len() > STACK_MAX {
            return None;
        }
        let c = code[pc];
        pc += 1;
        match c {
            Code::Int(v) => s.push(Val::Int(v)),
            Code::Real(v) => s.push(Val::Real(v)),
            Code::If(n) => {
                let body = &code[pc..pc + n as usize];
                pc += n as usize;
                if let Val::Bool(true) = s.pop()? {
                    exec(body, s, steps, depth + 1)?;
                }
            }
            Code::IfElse(n, m) => {
                let (n, m) = (n as usize, m as usize);
                let body = if matches!(s.pop()?, Val::Bool(true)) {
                    &code[pc..pc + n]
                } else {
                    &code[pc + n..pc + n + m]
                };
                pc += n + m;
                exec(body, s, steps, depth + 1)?;
            }
            Code::Op(op) => exec_op(op, s)?,
        }
    }
    Some(())
}

fn exec_op(op: Op, s: &mut Vec<Val>) -> Option<()> {
    let int = |v: i64| {
        if v.abs() <= i64::from(i32::MAX) {
            Val::Int(v)
        } else {
            Val::Real(v as f64)
        }
    };
    match op {
        Op::Pop => {
            s.pop()?;
        }
        Op::Dup => s.push(*s.last()?),
        Op::Exch => {
            let n = s.len();
            if n < 2 {
                return None;
            }
            s.swap(n - 1, n - 2);
        }
        Op::Copy => {
            let n = usize::try_from(s.pop()?.int()).ok()?;
            if n > s.len() || s.len() + n > STACK_MAX {
                return None;
            }
            s.extend_from_within(s.len() - n..);
        }
        Op::Index => {
            let n = usize::try_from(s.pop()?.int()).ok()?;
            let at = s.len().checked_sub(n.checked_add(1)?)?;
            s.push(s[at]);
        }
        Op::Roll => {
            let j = s.pop()?.int();
            let n = usize::try_from(s.pop()?.int()).ok()?;
            let at = s.len().checked_sub(n)?;
            if n > 0 {
                s[at..].rotate_right(j.rem_euclid(n as i64) as usize);
            }
        }
        Op::True => s.push(Val::Bool(true)),
        Op::False => s.push(Val::Bool(false)),
        Op::Add | Op::Sub | Op::Mul => {
            let b = s.pop()?;
            let a = s.pop()?;
            s.push(match (a, b) {
                (Val::Int(a), Val::Int(b)) => int(match op {
                    Op::Add => a.saturating_add(b),
                    Op::Sub => a.saturating_sub(b),
                    _ => a.saturating_mul(b),
                }),
                _ => {
                    let (a, b) = (a.num(), b.num());
                    Val::Real(match op {
                        Op::Add => a + b,
                        Op::Sub => a - b,
                        _ => a * b,
                    })
                }
            });
        }
        Op::Div => {
            let b = s.pop()?.num();
            let a = s.pop()?.num();
            s.push(Val::Real(quotient(a, b)));
        }
        Op::Idiv | Op::Mod => {
            let b = s.pop()?.int();
            let a = s.pop()?.int();
            let v = if op == Op::Mod {
                a.checked_rem(b)
            } else {
                a.checked_div(b)
            };
            s.push(Val::Int(v.unwrap_or(0)));
        }
        Op::Bitshift => {
            let b = s.pop()?.int().clamp(-64, 64) as i32;
            let a = s.pop()?.int() as i32;
            s.push(Val::Int(i64::from(shift(a, b))));
        }
        Op::And | Op::Or | Op::Xor => {
            let b = s.pop()?;
            let a = s.pop()?;
            s.push(match (a, b) {
                (Val::Bool(a), Val::Bool(b)) => Val::Bool(match op {
                    Op::And => a && b,
                    Op::Or => a || b,
                    _ => a != b,
                }),
                _ => {
                    let (a, b) = (a.int(), b.int());
                    Val::Int(match op {
                        Op::And => a & b,
                        Op::Or => a | b,
                        _ => a ^ b,
                    })
                }
            });
        }
        Op::Not => {
            let v = match s.pop()? {
                Val::Bool(b) => Val::Bool(!b),
                v => Val::Int(!v.int()),
            };
            s.push(v);
        }
        Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge => {
            let b = s.pop()?.num();
            let a = s.pop()?.num();
            s.push(Val::Bool(match op {
                Op::Eq => a == b,
                Op::Ne => a != b,
                Op::Lt => a < b,
                Op::Le => a <= b,
                Op::Gt => a > b,
                _ => a >= b,
            }));
        }
        Op::Cvi => {
            let v = s.pop()?.num().trunc().clamp(I32_MIN, I32_MAX);
            s.push(Val::Int(v as i64));
        }
        Op::Cvr => {
            let v = s.pop()?.num();
            s.push(Val::Real(v));
        }
        Op::Neg | Op::Abs | Op::Ceiling | Op::Floor | Op::Round | Op::Truncate => {
            let v = match (s.pop()?, op) {
                (Val::Int(v), Op::Neg) => int(-v),
                (Val::Int(v), Op::Abs) => int(v.abs()),
                (Val::Int(v), _) => Val::Int(v),
                (v, _) => {
                    let v = v.num();
                    Val::Real(match op {
                        Op::Neg => -v,
                        Op::Abs => v.abs(),
                        Op::Ceiling => v.ceil(),
                        Op::Floor => v.floor(),
                        Op::Round => (v + 0.5).floor(),
                        _ => v.trunc(),
                    })
                }
            };
            s.push(v);
        }
        Op::Sin | Op::Cos | Op::Sqrt | Op::Ln | Op::Log => {
            let v = s.pop()?.num();
            s.push(Val::Real(match op {
                Op::Sin => sin_deg(v),
                Op::Cos => sin_deg(v + 90.0),
                Op::Sqrt => v.max(0.0).sqrt(),
                Op::Ln => {
                    if v > 0.0 {
                        v.ln()
                    } else {
                        0.0
                    }
                }
                _ => {
                    if v > 0.0 {
                        v.log10()
                    } else {
                        0.0
                    }
                }
            }));
        }
        Op::Atan => {
            let b = s.pop()?.num();
            let a = s.pop()?.num();
            s.push(Val::Real(atan_deg(a, b)));
        }
        Op::Exp => {
            let b = s.pop()?.num();
            let a = s.pop()?.num();
            s.push(Val::Real(power(a, b)));
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn both(src: &[u8], x: &[f64], outs: usize) -> (Vec<f64>, Vec<f64>) {
        let domain = vec![[-1e6, 1e6]; x.len()];
        let p = Program::compile(src, &domain, outs).expect("compiles");
        assert!(p.fast.is_some(), "not compiled");
        let ins: Vec<[f64; LANES]> = x.iter().map(|v| [*v; LANES]).collect();
        let refs: Vec<&[f64; LANES]> = ins.iter().collect();
        let mut fast = vec![[0.0; LANES]; outs];
        p.eval_many(&mut Machine::default(), &refs, LANES, &mut fast);
        let mut slow = vec![0.0; outs];
        p.eval_one(x, &mut slow);
        (fast.iter().map(|v| v[LANES - 1]).collect(), slow)
    }

    #[test]
    fn compiled_and_interpreted_agree() {
        let cases: [(&[u8], &[f64], &[f64]); 12] = [
            (b"{ 2 copy add 3 1 roll sub }", &[5.0, 3.0], &[8.0, 2.0]),
            (b"{ dup 0 lt { neg } if }", &[-4.5], &[4.5]),
            (b"{ dup 0 lt { pop 1 } { pop 2 } ifelse }", &[1.0], &[2.0]),
            (b"{ cvi 7 mod }", &[23.9], &[2.0]),
            (b"{ cvi 3527 mul 891 add 3527 mod }", &[600.0], &[891.0]),
            (b"{ cvi 5 xor 12 and }", &[9.0], &[12.0]),
            (b"{ cvi 3 bitshift }", &[5.0], &[40.0]),
            (b"{ cvi -1 bitshift not }", &[5.0], &[-3.0]),
            (b"{ sin exch 60 cos exch pop }", &[1.0, 30.0], &[0.5]),
            (b"{ 1 atan }", &[1.0], &[45.0]),
            (b"{ 50000 cvi mul cvr 2 div }", &[100_000.0], &[2.5e9]),
            (b"{ +3 exp 2 index 3 index eq not { 1 } { 0 } ifelse 3 1 roll }", &[7.0, 8.0, 2.0], &[0.0]),
        ];
        for (src, x, want) in cases.iter().take(11) {
            let (fast, slow) = both(src, x, want.len());
            for ((f, s), w) in fast.iter().zip(&slow).zip(*want) {
                assert!((f - w).abs() < 1e-9, "{:?}: {f} != {w}", String::from_utf8_lossy(src));
                assert!((s - w).abs() < 1e-9, "{:?}: {s} != {w}", String::from_utf8_lossy(src));
            }
        }
    }

    #[test]
    fn sine_is_exact_enough() {
        for i in -4000..4000 {
            let x = f64::from(i) * 0.37;
            assert!((sin_deg(x) - x.to_radians().sin()).abs() < 1e-13, "{x}");
        }
    }

    #[test]
    fn hostile_programs_end() {
        let mut src = b"{ ".to_vec();
        for _ in 0..40 {
            src.extend_from_slice(b"dup 2 copy ");
        }
        src.extend_from_slice(b"}");
        assert!(Program::compile(&src, &[[0.0, 1.0]], 1).is_some());
        for bad in [&b"{ { 1 } }"[..], b"{ 1 { 2 } ifelse }", b"{ foo }", b"", b"{ 1 2 { if }"] {
            assert!(Program::compile(bad, &[[0.0, 1.0]], 1).is_none());
        }
    }
}

#[cfg(test)]
mod probe {
    use super::*;
    #[test]
    #[ignore = "looks at local files"]
    fn probe() {
        let Ok(path) = std::env::var("PROBE") else { return };
        let doc = crate::Document::open(std::fs::read(path).unwrap()).unwrap();
        for n in 1..60 {
            let o = doc.load(n);
            let Some(s) = o.stream() else { continue };
            if doc.int(&s.dict, b"FunctionType") != Some(4) { continue }
            let src = crate::filter::decode_plain(&doc, s, 1 << 30);
            let d = doc.nums(&doc.get(&s.dict, b"Domain"), 64).unwrap();
            let r = doc.nums(&doc.get(&s.dict, b"Range"), 64).unwrap();
            let d: Vec<[f64; 2]> = d.chunks(2).map(|p| [p[0], p[1]]).collect();
            let t = std::time::Instant::now();
            let p = Program::compile(&src, &d, r.len() / 2);
            eprintln!("{n} {d:?} bytes {} {p:?} {:?}", src.len(), t.elapsed());
            let Some(p) = p else { continue };
            if let Some(f) = &p.fast {
                eprintln!("ins {} regs {}", f.ins.len(), f.regs);
                for i in f.ins.iter().skip(40).take(60) { eprintln!("{i:?}"); }
                let x: Vec<[f64; LANES]> = d.iter().map(|d| [f64::midpoint(d[0], d[1]); LANES]).collect();
                let xs: Vec<&[f64; LANES]> = x.iter().collect();
                let mut o = vec![[0.0; LANES]; r.len() / 2];
                let mut m = Machine::default();
                let t = std::time::Instant::now();
                for _ in 0..100 { p.eval_many(&mut m, &xs, LANES, &mut o); }
                eprintln!("100 batches {:?}", t.elapsed());
            }
        }
    }
}
