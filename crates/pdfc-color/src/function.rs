//! Checked PDF functions (Types 0, 2, 3, and 4 per PDF 1.7 §7.10).
//!
//! Shared by `Separation`, `DeviceN` tint transforms, and downstream shading pipelines.

use crate::Error;
use Error::{Limit, Malformed};

/// Maximum number of input components for a [`Function`].
pub const MAX_FUNCTION_INPUTS: usize = 16;
/// Maximum number of output components for a [`Function`].
pub const MAX_FUNCTION_OUTPUTS: usize = 16;
/// Maximum number of input dimensions for a Type 0 sampled [`Function`].
pub const MAX_SAMPLED_INPUTS: usize = 8;
/// Maximum total decoded scalar sample values (`nodes * outputs`) in a Type 0 [`Function`].
pub const MAX_FUNCTION_VALUES: usize = 524_288;
/// Maximum input sample bytes or cumulative function memory in bytes.
pub const MAX_FUNCTION_BYTES: usize = 4 * 1024 * 1024;
/// Maximum subfunctions in a Type 3 stitching [`Function`].
pub const MAX_STITCH_FUNCTIONS: usize = 256;
/// Maximum nesting depth of Type 3 stitching [`Function`] trees.
pub const MAX_FUNCTION_DEPTH: usize = 8;
/// Maximum byte length of a Type 4 PostScript calculator program.
pub const MAX_PS_PROGRAM_BYTES: usize = 65_536;
/// Maximum parsed operations in a Type 4 PostScript calculator program.
pub const MAX_PS_TOKENS: usize = 4096;
/// Maximum operand stack depth during Type 4 PostScript evaluation.
pub const MAX_PS_STACK: usize = 128;
/// Maximum executed instructions per Type 4 PostScript evaluation.
pub const MAX_PS_STEPS: usize = 4096;
/// Maximum curly-brace procedure nesting depth in a Type 4 PostScript program.
pub const MAX_PS_NESTING: usize = 16;

/// Parameters for constructing a PDF Type 0 sampled function (PDF 1.7 §7.10.2).
#[derive(Clone, Copy, Debug)]
pub struct SampledParams<'a> {
    /// Input domain pairs `[min, max]`, one per input dimension (`1..=MAX_SAMPLED_INPUTS`).
    pub domain: &'a [[f32; 2]],
    /// Required output range pairs `[min, max]`, one per output component (`1..=MAX_FUNCTION_OUTPUTS`).
    pub range: &'a [[f32; 2]],
    /// Number of samples in each input dimension (each `>= 1`).
    pub size: &'a [u32],
    /// Bits per sample: `1`, `2`, `4`, `8`, `12`, `16`, `24`, or `32`.
    pub bits_per_sample: u8,
    /// Interpolation order: `1` (linear) or `3` (cubic; evaluated via multilinear interpolation
    /// as permitted by PDF 1.7 §7.10.2 Table 40).
    pub order: u8,
    /// Optional input-to-sample-index mapping; defaults to `[0, size[i] - 1]`.
    pub encode: Option<&'a [[f32; 2]]>,
    /// Optional sample-to-output mapping; defaults to `range`.
    pub decode: Option<&'a [[f32; 2]]>,
    /// Packed big-endian sample stream bytes.
    pub samples: &'a [u8],
}

/// Parameters for constructing a PDF Type 3 stitching function (PDF 1.7 §7.10.4).
#[derive(Clone, Debug)]
pub struct StitchingParams<'a> {
    /// Single input domain `[min, max]`.
    pub domain: [f32; 2],
    /// Optional output range pairs `[min, max]`.
    pub range: Option<&'a [[f32; 2]]>,
    /// Subfunctions (`1..=MAX_STITCH_FUNCTIONS`), each with 1 input and identical output count.
    pub functions: Vec<Function>,
    /// Nondecreasing split points (`functions.len() - 1` values inside `domain`).
    pub bounds: &'a [f32],
    /// Per-subfunction domain mapping pairs (`functions.len()` pairs).
    pub encode: &'a [[f32; 2]],
}

/// A validated, bounded PDF function (Type 0, 2, 3, or 4).
#[derive(Clone, Debug)]
pub struct Function {
    domain: Vec<[f32; 2]>,
    range: Option<Vec<[f32; 2]>>,
    outputs: usize,
    depth: usize,
    kind: Kind,
}

#[derive(Clone, Debug)]
enum Kind {
    Sampled(Sampled),
    Exponential(Exponential),
    Stitching(Stitching),
    PostScript(PostScript),
}

#[derive(Clone, Debug)]
struct Sampled {
    size: Vec<usize>,
    strides: Vec<usize>,
    encode: Vec<[f64; 2]>,
    /// Decoded sample values in PDF layout (first input dimension varies fastest).
    values: Vec<f32>,
}

#[derive(Clone, Debug)]
struct Exponential {
    c0: Vec<f64>,
    c1: Vec<f64>,
    n: f64,
}

#[derive(Clone, Debug)]
struct Stitching {
    functions: Vec<Function>,
    bounds: Vec<f64>,
    encode: Vec<[f64; 2]>,
}

#[derive(Clone, Debug)]
struct PostScript {
    procs: Vec<Vec<PsOp>>,
}

#[derive(Clone, Copy, Debug)]
enum PsOp {
    Int(i32),
    Real(f64),
    Bool(bool),
    Proc(usize),
    Abs,
    Add,
    Atan,
    Ceiling,
    Cos,
    Cvi,
    Cvr,
    Div,
    Exp,
    Floor,
    Idiv,
    Ln,
    Log,
    Mod,
    Mul,
    Neg,
    Round,
    Sin,
    Sqrt,
    Sub,
    Truncate,
    And,
    Bitshift,
    Eq,
    Ge,
    Gt,
    Le,
    Lt,
    Ne,
    Not,
    Or,
    Xor,
    If,
    IfElse,
    Copy,
    Dup,
    Exch,
    Index,
    Pop,
    Roll,
}

#[derive(Clone, Copy, Debug)]
enum PsVal {
    Int(i32),
    Real(f64),
    Bool(bool),
    Proc(usize),
}

impl PsVal {
    fn as_f64(self) -> Result<f64, Error> {
        match self {
            Self::Int(v) => Ok(f64::from(v)),
            Self::Real(v) => Ok(v),
            Self::Bool(_) | Self::Proc(_) => Err(Malformed),
        }
    }

    fn as_i32(self) -> Result<i32, Error> {
        match self {
            Self::Int(v) => Ok(v),
            Self::Real(_) | Self::Bool(_) | Self::Proc(_) => Err(Malformed),
        }
    }

    fn as_bool(self) -> Result<bool, Error> {
        match self {
            Self::Bool(v) => Ok(v),
            Self::Int(_) | Self::Real(_) | Self::Proc(_) => Err(Malformed),
        }
    }

    fn as_proc(self) -> Result<usize, Error> {
        match self {
            Self::Proc(id) => Ok(id),
            Self::Int(_) | Self::Real(_) | Self::Bool(_) => Err(Malformed),
        }
    }
}

fn validate_pairs(pairs: &[[f32; 2]], max: usize, ordered: bool) -> Result<(), Error> {
    if pairs.is_empty() {
        return Err(Malformed);
    }
    if pairs.len() > max {
        return Err(Limit);
    }
    for &[lo, hi] in pairs {
        if !lo.is_finite() || !hi.is_finite() || (ordered && lo > hi) {
            return Err(Malformed);
        }
    }
    Ok(())
}

fn linear_map(x: f64, x_min: f64, x_max: f64, y_min: f64, y_max: f64) -> f64 {
    let span = x_max - x_min;
    if span == 0. {
        y_min
    } else {
        y_min + (x - x_min) * ((y_max - y_min) / span)
    }
}

impl Function {
    /// Constructs a checked PDF Type 0 sampled function (PDF 1.7 §7.10.2).
    ///
    /// # Errors
    /// Rejects invalid dimensions, zero grid sizes, unsupported bit depths or
    /// interpolation orders, nonfinite bounds, or truncated sample streams with
    /// [`Error::Malformed`], and oversized grids or streams with [`Error::Limit`].
    pub fn sampled(params: SampledParams<'_>) -> Result<Self, Error> {
        validate_pairs(params.domain, MAX_SAMPLED_INPUTS, true)?;
        validate_pairs(params.range, MAX_FUNCTION_OUTPUTS, true)?;
        let inputs = params.domain.len();
        let outputs = params.range.len();
        if params.size.len() != inputs
            || !matches!(params.bits_per_sample, 1 | 2 | 4 | 8 | 12 | 16 | 24 | 32)
            || !matches!(params.order, 1 | 3)
        {
            return Err(Malformed);
        }
        if params.samples.len() > MAX_FUNCTION_BYTES {
            return Err(Limit);
        }

        let mut size = Vec::with_capacity(inputs);
        let mut strides = Vec::with_capacity(inputs);
        let mut nodes: usize = 1;
        for &dim in params.size {
            if dim == 0 {
                return Err(Malformed);
            }
            let dim_usize = usize::try_from(dim).map_err(|_| Limit)?;
            strides.push(nodes);
            size.push(dim_usize);
            nodes = nodes.checked_mul(dim_usize).ok_or(Limit)?;
            if nodes > MAX_FUNCTION_VALUES {
                return Err(Limit);
            }
        }
        let total_values = nodes.checked_mul(outputs).ok_or(Limit)?;
        if total_values > MAX_FUNCTION_VALUES {
            return Err(Limit);
        }
        let bps = usize::from(params.bits_per_sample);
        let total_bits = total_values.checked_mul(bps).ok_or(Limit)?;
        let required_bytes = total_bits.div_ceil(8);
        if params.samples.len() < required_bytes {
            return Err(Malformed);
        }

        let encode = if let Some(enc) = params.encode {
            if enc.len() != inputs {
                return Err(Malformed);
            }
            validate_pairs(enc, MAX_SAMPLED_INPUTS, false)?;
            enc.iter()
                .map(|&[lo, hi]| [f64::from(lo), f64::from(hi)])
                .collect()
        } else {
            size.iter()
                .map(|&s| [0., (s - 1) as f64])
                .collect::<Vec<_>>()
        };

        let decode: Vec<[f64; 2]> = if let Some(dec) = params.decode {
            if dec.len() != outputs {
                return Err(Malformed);
            }
            validate_pairs(dec, MAX_FUNCTION_OUTPUTS, false)?;
            dec.iter()
                .map(|&[lo, hi]| [f64::from(lo), f64::from(hi)])
                .collect()
        } else {
            params
                .range
                .iter()
                .map(|&[lo, hi]| [f64::from(lo), f64::from(hi)])
                .collect()
        };

        let mut values = Vec::new();
        values.try_reserve_exact(total_values).map_err(|_| Limit)?;
        let max_sample = ((1_u64 << bps) - 1) as f64;
        let mut reader = BitReader::new(params.samples);
        for _ in 0..nodes {
            for &[d0, d1] in &decode {
                let raw = reader.read_bits(bps)?;
                let decoded = d0 + (f64::from(raw) / max_sample) * (d1 - d0);
                if !decoded.is_finite() {
                    return Err(Malformed);
                }
                values.push(decoded as f32);
            }
        }

        Ok(Self {
            domain: params.domain.to_vec(),
            range: Some(params.range.to_vec()),
            outputs,
            depth: 1,
            kind: Kind::Sampled(Sampled {
                size,
                strides,
                encode,
                values,
            }),
        })
    }

    /// Constructs a checked PDF Type 2 exponential interpolation function (PDF 1.7 §7.10.3).
    ///
    /// # Errors
    /// Rejects nonfinite or inverted domains/ranges, mismatched `c0`/`c1` lengths,
    /// non-integer exponents over negative domains, negative exponents across zero,
    /// or overflowing endpoint evaluations with [`Error::Malformed`], and output counts
    /// above [`MAX_FUNCTION_OUTPUTS`] with [`Error::Limit`].
    pub fn exponential(
        domain: [f32; 2],
        range: Option<&[[f32; 2]]>,
        c0: &[f32],
        c1: &[f32],
        n: f32,
    ) -> Result<Self, Error> {
        validate_pairs(&[domain], 1, true)?;
        if c0.is_empty() || c0.len() != c1.len() || !n.is_finite() {
            return Err(Malformed);
        }
        if c0.len() > MAX_FUNCTION_OUTPUTS {
            return Err(Limit);
        }
        if !c0.iter().all(|v| v.is_finite()) || !c1.iter().all(|v| v.is_finite()) {
            return Err(Malformed);
        }
        if let Some(r) = range {
            validate_pairs(r, MAX_FUNCTION_OUTPUTS, true)?;
            if r.len() != c0.len() {
                return Err(Malformed);
            }
        }
        let d0 = f64::from(domain[0]);
        let d1 = f64::from(domain[1]);
        let nf = f64::from(n);
        if nf.fract() != 0. && d0 < 0. {
            return Err(Malformed);
        }
        if nf < 0. && d0 <= 0. && d1 >= 0. {
            return Err(Malformed);
        }
        if !d0.powf(nf).is_finite() || !d1.powf(nf).is_finite() {
            return Err(Malformed);
        }

        Ok(Self {
            domain: vec![domain],
            range: range.map(<[[f32; 2]]>::to_vec),
            outputs: c0.len(),
            depth: 1,
            kind: Kind::Exponential(Exponential {
                c0: c0.iter().copied().map(f64::from).collect(),
                c1: c1.iter().copied().map(f64::from).collect(),
                n: nf,
            }),
        })
    }

    /// Constructs a checked PDF Type 3 stitching function (PDF 1.7 §7.10.4).
    ///
    /// # Errors
    /// Rejects empty subfunctions, mismatched `bounds`/`encode`/output counts,
    /// non-1D subfunctions, or out-of-order/out-of-domain bounds with [`Error::Malformed`],
    /// and excessive subfunction counts, nesting depth (`> MAX_FUNCTION_DEPTH`), or
    /// cumulative memory (`> MAX_FUNCTION_BYTES`) with [`Error::Limit`].
    pub fn stitching(params: StitchingParams<'_>) -> Result<Self, Error> {
        validate_pairs(&[params.domain], 1, true)?;
        let count = params.functions.len();
        if count == 0 {
            return Err(Malformed);
        }
        if count > MAX_STITCH_FUNCTIONS {
            return Err(Limit);
        }
        if params.bounds.len() != count - 1 || params.encode.len() != count {
            return Err(Malformed);
        }
        validate_pairs(params.encode, MAX_STITCH_FUNCTIONS, false)?;

        let outputs = params.functions[0].outputs;
        let mut max_depth = 0;
        // Include this stitching node's own buffers and child Vec slots in the budget.
        let mut total_bytes = size_of::<[f32; 2]>()
            .checked_add(
                params
                    .range
                    .map_or(0, |r| r.len().saturating_mul(size_of::<[f32; 2]>())),
            )
            .and_then(|n| n.checked_add(params.bounds.len().saturating_mul(size_of::<f64>())))
            .and_then(|n| n.checked_add(params.encode.len().saturating_mul(size_of::<[f64; 2]>())))
            .and_then(|n| {
                n.checked_add(
                    params
                        .functions
                        .capacity()
                        .saturating_mul(size_of::<Self>()),
                )
            })
            .ok_or(Limit)?;
        if total_bytes > MAX_FUNCTION_BYTES {
            return Err(Limit);
        }
        for f in &params.functions {
            if f.inputs() != 1 || f.outputs != outputs {
                return Err(Malformed);
            }
            max_depth = max_depth.max(f.depth);
            total_bytes = total_bytes.checked_add(f.memory_bytes()).ok_or(Limit)?;
            if total_bytes > MAX_FUNCTION_BYTES {
                return Err(Limit);
            }
        }
        let depth = max_depth + 1;
        if depth > MAX_FUNCTION_DEPTH {
            return Err(Limit);
        }

        if let Some(r) = params.range {
            validate_pairs(r, MAX_FUNCTION_OUTPUTS, true)?;
            if r.len() != outputs {
                return Err(Malformed);
            }
        }

        let d0 = f64::from(params.domain[0]);
        let d1 = f64::from(params.domain[1]);
        let mut prev = d0;
        let mut bounds = Vec::with_capacity(params.bounds.len());
        for &b in params.bounds {
            if !b.is_finite() {
                return Err(Malformed);
            }
            let bf = f64::from(b);
            if bf < prev || bf > d1 {
                return Err(Malformed);
            }
            bounds.push(bf);
            prev = bf;
        }
        let encode = params
            .encode
            .iter()
            .map(|&[lo, hi]| [f64::from(lo), f64::from(hi)])
            .collect();

        let out = Self {
            domain: vec![params.domain],
            range: params.range.map(<[[f32; 2]]>::to_vec),
            outputs,
            depth,
            kind: Kind::Stitching(Stitching {
                functions: params.functions,
                bounds,
                encode,
            }),
        };
        if out.memory_bytes() > MAX_FUNCTION_BYTES {
            return Err(Limit);
        }
        Ok(out)
    }

    /// Constructs a checked PDF Type 4 PostScript calculator function (PDF 1.7 §7.10.5).
    ///
    /// Supports all operators in PDF 1.7 Table 42 with bounded token count, procedure
    /// nesting depth, operand stack depth, and per-call execution steps.
    ///
    /// # Errors
    /// Rejects invalid domains/ranges, syntax errors, unbalanced braces, or unknown
    /// operators with [`Error::Malformed`], and oversized programs, token counts, or
    /// nesting depth with [`Error::Limit`].
    pub fn postscript(
        domain: &[[f32; 2]],
        range: &[[f32; 2]],
        program: &[u8],
    ) -> Result<Self, Error> {
        validate_pairs(domain, MAX_FUNCTION_INPUTS, true)?;
        validate_pairs(range, MAX_FUNCTION_OUTPUTS, true)?;
        if program.len() > MAX_PS_PROGRAM_BYTES {
            return Err(Limit);
        }
        let procs = parse_ps_program(program)?;
        Ok(Self {
            domain: domain.to_vec(),
            range: Some(range.to_vec()),
            outputs: range.len(),
            depth: 1,
            kind: Kind::PostScript(PostScript { procs }),
        })
    }

    /// Number of input components accepted by this function.
    #[must_use]
    pub fn inputs(&self) -> usize {
        self.domain.len()
    }

    /// Number of output components produced by this function.
    #[must_use]
    pub fn outputs(&self) -> usize {
        self.outputs
    }

    /// Validated input domain pairs `[min, max]`.
    #[must_use]
    pub fn domain(&self) -> &[[f32; 2]] {
        &self.domain
    }

    /// Optional validated output range pairs `[min, max]`.
    #[must_use]
    pub fn range(&self) -> Option<&[[f32; 2]]> {
        self.range.as_deref()
    }

    /// Approximate heap bytes retained by this function and any stitched children.
    #[must_use]
    pub fn memory_bytes(&self) -> usize {
        let base = self.domain.capacity() * size_of::<[f32; 2]>()
            + self
                .range
                .as_ref()
                .map_or(0, |r| r.capacity() * size_of::<[f32; 2]>());
        let body = match &self.kind {
            Kind::Sampled(s) => {
                s.size.capacity() * size_of::<usize>()
                    + s.strides.capacity() * size_of::<usize>()
                    + s.encode.capacity() * size_of::<[f64; 2]>()
                    + s.values.capacity() * size_of::<f32>()
            }
            Kind::Exponential(e) => (e.c0.capacity() + e.c1.capacity()) * size_of::<f64>(),
            Kind::Stitching(s) => {
                s.bounds.capacity() * size_of::<f64>()
                    + s.encode.capacity() * size_of::<[f64; 2]>()
                    + s.functions.capacity() * size_of::<Self>()
                    + s.functions.iter().map(Self::memory_bytes).sum::<usize>()
            }
            Kind::PostScript(ps) => {
                ps.procs.capacity() * size_of::<Vec<PsOp>>()
                    + ps.procs
                        .iter()
                        .map(|p| p.capacity() * size_of::<PsOp>())
                        .sum::<usize>()
            }
        };
        base + body
    }

    /// Evaluates the function into `out` without allocating on the heap.
    ///
    /// # Errors
    /// Rejects wrong slice lengths, nonfinite inputs, runtime arithmetic/stack errors
    /// in Type 4 programs, or nonfinite outputs with [`Error::Malformed`], and Type 4
    /// step/stack exhaustion with [`Error::Limit`].
    pub fn eval_into(&self, inputs: &[f32], out: &mut [f32]) -> Result<(), Error> {
        if inputs.len() != self.domain.len()
            || out.len() != self.outputs
            || !inputs.iter().all(|v| v.is_finite())
        {
            return Err(Malformed);
        }
        let mut clamped = [0.; MAX_FUNCTION_INPUTS];
        for (i, (&x, &[d0, d1])) in inputs.iter().zip(&self.domain).enumerate() {
            clamped[i] = f64::from(x).clamp(f64::from(d0), f64::from(d1));
        }
        let x = &clamped[..inputs.len()];
        match &self.kind {
            Kind::Sampled(s) => eval_sampled(s, &self.domain, x, out)?,
            Kind::Exponential(e) => eval_exponential(e, x[0], out)?,
            Kind::Stitching(s) => eval_stitching(s, self.domain[0], x[0], out)?,
            Kind::PostScript(ps) => eval_postscript(ps, x, out)?,
        }
        for v in out.iter() {
            if !v.is_finite() {
                return Err(Malformed);
            }
        }
        if let Some(range) = &self.range {
            for (v, &[r0, r1]) in out.iter_mut().zip(range) {
                *v = v.clamp(r0, r1);
            }
        }
        Ok(())
    }

    /// Evaluates the function and returns a newly allocated vector of outputs.
    ///
    /// # Errors
    /// Returns the same errors as [`Self::eval_into`].
    pub fn eval(&self, inputs: &[f32]) -> Result<Vec<f32>, Error> {
        let mut out = vec![0.; self.outputs];
        self.eval_into(inputs, &mut out)?;
        Ok(out)
    }
}

fn eval_sampled(s: &Sampled, domain: &[[f32; 2]], x: &[f64], out: &mut [f32]) -> Result<(), Error> {
    let m = s.size.len();
    let n = out.len();
    let mut lo = [0_usize; MAX_SAMPLED_INPUTS];
    let mut hi = [0_usize; MAX_SAMPLED_INPUTS];
    let mut frac = [0.; MAX_SAMPLED_INPUTS];
    let mut active_dims = [0_usize; MAX_SAMPLED_INPUTS];
    let mut active_count = 0_usize;

    for i in 0..m {
        let e = linear_map(
            x[i],
            f64::from(domain[i][0]),
            f64::from(domain[i][1]),
            s.encode[i][0],
            s.encode[i][1],
        );
        if !e.is_finite() {
            return Err(Malformed);
        }
        let max_idx = (s.size[i] - 1) as f64;
        let clamped = e.clamp(0., max_idx);
        if s.size[i] == 1 {
            lo[i] = 0;
            hi[i] = 0;
            frac[i] = 0.;
        } else {
            let idx = (clamped.floor() as usize).min(s.size[i] - 2);
            lo[i] = idx;
            hi[i] = idx + 1;
            frac[i] = clamped - idx as f64;
            if frac[i] > 0. {
                active_dims[active_count] = i;
                active_count += 1;
            }
        }
    }

    let base: usize = lo[..m]
        .iter()
        .zip(&s.strides[..m])
        .map(|(&l, &stride)| l * stride)
        .sum();

    let mut acc = [0.; MAX_FUNCTION_OUTPUTS];
    let corners = 1_usize << active_count;
    for mask in 0..corners {
        let mut weight = 1.;
        let mut node = base;
        for (bit, &dim) in active_dims[..active_count].iter().enumerate() {
            if (mask >> bit) & 1 == 1 {
                weight *= frac[dim];
                node += s.strides[dim];
            } else {
                weight *= 1. - frac[dim];
            }
        }
        let offset = node * n;
        for (dst, &val) in acc[..n].iter_mut().zip(&s.values[offset..offset + n]) {
            *dst += weight * f64::from(val);
        }
    }
    for (dst, &val) in out.iter_mut().zip(&acc[..n]) {
        *dst = val as f32;
    }
    Ok(())
}

fn eval_exponential(e: &Exponential, x: f64, out: &mut [f32]) -> Result<(), Error> {
    let t = x.powf(e.n);
    if !t.is_finite() {
        return Err(Malformed);
    }
    for ((dst, &c0), &c1) in out.iter_mut().zip(&e.c0).zip(&e.c1) {
        let v = c0 + t * (c1 - c0);
        if !v.is_finite() {
            return Err(Malformed);
        }
        *dst = v as f32;
    }
    Ok(())
}

fn eval_stitching(s: &Stitching, domain: [f32; 2], x: f64, out: &mut [f32]) -> Result<(), Error> {
    let k = s.functions.len();
    let d0 = f64::from(domain[0]);
    let d1 = f64::from(domain[1]);
    let idx = if k == 1 || x < s.bounds[0] || (x - d0 == 0. && s.bounds[0] - d0 == 0.) {
        0
    } else {
        let mut found = k - 1;
        for (i, &b) in s.bounds.iter().enumerate() {
            if x < b {
                found = i;
                break;
            }
        }
        found
    };
    let sub_lo = if idx == 0 { d0 } else { s.bounds[idx - 1] };
    let sub_hi = if idx + 1 == k { d1 } else { s.bounds[idx] };
    let mapped = linear_map(x, sub_lo, sub_hi, s.encode[idx][0], s.encode[idx][1]);
    if !mapped.is_finite() {
        return Err(Malformed);
    }
    s.functions[idx].eval_into(&[mapped as f32], out)
}

struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    fn read_bits(&mut self, bits: usize) -> Result<u32, Error> {
        let mut value = 0_u32;
        let mut remaining = bits;
        while remaining > 0 {
            let byte_idx = self.bit_pos / 8;
            let bit_in_byte = self.bit_pos % 8;
            let byte = *self.data.get(byte_idx).ok_or(Malformed)?;
            let take = remaining.min(8 - bit_in_byte);
            let shift = 8 - bit_in_byte - take;
            let mask = ((1_u16 << take) - 1) as u8;
            let chunk = (byte >> shift) & mask;
            value = (value << take) | u32::from(chunk);
            self.bit_pos += take;
            remaining -= take;
        }
        Ok(value)
    }
}

fn is_ps_space(b: u8) -> bool {
    matches!(b, 0x00 | b'\t' | b'\n' | 0x0C | b'\r' | b' ')
}

fn is_ps_delim(b: u8) -> bool {
    is_ps_space(b) || matches!(b, b'{' | b'}' | b'%')
}

struct PsParser<'a> {
    src: &'a [u8],
    pos: usize,
    tokens: usize,
    procs: Vec<Vec<PsOp>>,
}

impl PsParser<'_> {
    fn skip_ws_and_comments(&mut self) {
        while self.pos < self.src.len() {
            let b = self.src[self.pos];
            if is_ps_space(b) {
                self.pos += 1;
            } else if b == b'%' {
                self.pos += 1;
                while self.pos < self.src.len()
                    && self.src[self.pos] != b'\n'
                    && self.src[self.pos] != b'\r'
                {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    fn parse_proc(&mut self, depth: usize) -> Result<usize, Error> {
        if depth > MAX_PS_NESTING {
            return Err(Limit);
        }
        let id = self.procs.len();
        self.procs.push(Vec::new());
        let mut ops = Vec::new();
        loop {
            self.skip_ws_and_comments();
            let b = *self.src.get(self.pos).ok_or(Malformed)?;
            if b == b'}' {
                self.pos += 1;
                self.procs[id] = ops;
                return Ok(id);
            }
            self.tokens += 1;
            if self.tokens > MAX_PS_TOKENS {
                return Err(Limit);
            }
            if b == b'{' {
                self.pos += 1;
                let child = self.parse_proc(depth + 1)?;
                ops.push(PsOp::Proc(child));
            } else {
                let start = self.pos;
                while self.pos < self.src.len() && !is_ps_delim(self.src[self.pos]) {
                    self.pos += 1;
                }
                let tok = &self.src[start..self.pos];
                ops.push(parse_ps_token(tok)?);
            }
        }
    }
}

fn parse_ps_program(src: &[u8]) -> Result<Vec<Vec<PsOp>>, Error> {
    let mut parser = PsParser {
        src,
        pos: 0,
        tokens: 0,
        procs: Vec::new(),
    };
    parser.skip_ws_and_comments();
    if parser.src.get(parser.pos) != Some(&b'{') {
        return Err(Malformed);
    }
    parser.pos += 1;
    let root = parser.parse_proc(0)?;
    debug_assert_eq!(root, 0);
    parser.skip_ws_and_comments();
    if parser.pos != parser.src.len() {
        return Err(Malformed);
    }
    Ok(parser.procs)
}

fn parse_ps_token(tok: &[u8]) -> Result<PsOp, Error> {
    let op = match tok {
        b"abs" => PsOp::Abs,
        b"add" => PsOp::Add,
        b"atan" => PsOp::Atan,
        b"ceiling" => PsOp::Ceiling,
        b"cos" => PsOp::Cos,
        b"cvi" => PsOp::Cvi,
        b"cvr" => PsOp::Cvr,
        b"div" => PsOp::Div,
        b"exp" => PsOp::Exp,
        b"floor" => PsOp::Floor,
        b"idiv" => PsOp::Idiv,
        b"ln" => PsOp::Ln,
        b"log" => PsOp::Log,
        b"mod" => PsOp::Mod,
        b"mul" => PsOp::Mul,
        b"neg" => PsOp::Neg,
        b"round" => PsOp::Round,
        b"sin" => PsOp::Sin,
        b"sqrt" => PsOp::Sqrt,
        b"sub" => PsOp::Sub,
        b"truncate" => PsOp::Truncate,
        b"and" => PsOp::And,
        b"bitshift" => PsOp::Bitshift,
        b"eq" => PsOp::Eq,
        b"false" => PsOp::Bool(false),
        b"ge" => PsOp::Ge,
        b"gt" => PsOp::Gt,
        b"le" => PsOp::Le,
        b"lt" => PsOp::Lt,
        b"ne" => PsOp::Ne,
        b"not" => PsOp::Not,
        b"or" => PsOp::Or,
        b"true" => PsOp::Bool(true),
        b"xor" => PsOp::Xor,
        b"if" => PsOp::If,
        b"ifelse" => PsOp::IfElse,
        b"copy" => PsOp::Copy,
        b"dup" => PsOp::Dup,
        b"exch" => PsOp::Exch,
        b"index" => PsOp::Index,
        b"pop" => PsOp::Pop,
        b"roll" => PsOp::Roll,
        _ => return parse_ps_number(tok),
    };
    Ok(op)
}

fn parse_ps_number(tok: &[u8]) -> Result<PsOp, Error> {
    let s = std::str::from_utf8(tok).map_err(|_| Malformed)?;
    if s.is_empty()
        || !s
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.' | b'e' | b'E'))
    {
        return Err(Malformed);
    }
    let has_float_syntax = s.bytes().any(|b| matches!(b, b'.' | b'e' | b'E'));
    if !has_float_syntax && let Ok(v) = s.parse::<i32>() {
        return Ok(PsOp::Int(v));
    }
    let v = s.parse::<f64>().map_err(|_| Malformed)?;
    if !v.is_finite() {
        return Err(Malformed);
    }
    Ok(PsOp::Real(v))
}

fn eval_postscript(ps: &PostScript, inputs: &[f64], out: &mut [f32]) -> Result<(), Error> {
    let mut stack = Vec::with_capacity(inputs.len().max(out.len()).min(MAX_PS_STACK));
    for &x in inputs {
        stack.push(PsVal::Real(x));
    }
    let mut frames: Vec<(usize, usize)> = Vec::with_capacity(MAX_PS_NESTING + 2);
    frames.push((0, 0));
    let mut steps = 0_usize;

    let push = |stack: &mut Vec<PsVal>, v: PsVal| -> Result<(), Error> {
        if stack.len() >= MAX_PS_STACK {
            return Err(Limit);
        }
        if let PsVal::Real(r) = v
            && !r.is_finite()
        {
            return Err(Malformed);
        }
        stack.push(v);
        Ok(())
    };

    while let Some((proc_id, pc)) = frames.last_mut() {
        let ops = &ps.procs[*proc_id];
        if *pc >= ops.len() {
            frames.pop();
            continue;
        }
        let op = ops[*pc];
        *pc += 1;
        steps += 1;
        if steps > MAX_PS_STEPS {
            return Err(Limit);
        }
        match op {
            PsOp::Int(v) => push(&mut stack, PsVal::Int(v))?,
            PsOp::Real(v) => push(&mut stack, PsVal::Real(v))?,
            PsOp::Bool(v) => push(&mut stack, PsVal::Bool(v))?,
            PsOp::Proc(id) => push(&mut stack, PsVal::Proc(id))?,
            PsOp::Abs => {
                let a = stack.pop().ok_or(Malformed)?;
                let res = match a {
                    PsVal::Int(v) => v
                        .checked_abs()
                        .map_or_else(|| PsVal::Real(f64::from(v).abs()), PsVal::Int),
                    PsVal::Real(v) => PsVal::Real(v.abs()),
                    _ => return Err(Malformed),
                };
                push(&mut stack, res)?;
            }
            PsOp::Neg => {
                let a = stack.pop().ok_or(Malformed)?;
                let res = match a {
                    PsVal::Int(v) => v
                        .checked_neg()
                        .map_or_else(|| PsVal::Real(-f64::from(v)), PsVal::Int),
                    PsVal::Real(v) => PsVal::Real(-v),
                    _ => return Err(Malformed),
                };
                push(&mut stack, res)?;
            }
            PsOp::Add => {
                let b = stack.pop().ok_or(Malformed)?;
                let a = stack.pop().ok_or(Malformed)?;
                let res = match (a, b) {
                    (PsVal::Int(x), PsVal::Int(y)) => x
                        .checked_add(y)
                        .map_or_else(|| PsVal::Real(f64::from(x) + f64::from(y)), PsVal::Int),
                    _ => PsVal::Real(a.as_f64()? + b.as_f64()?),
                };
                push(&mut stack, res)?;
            }
            PsOp::Sub => {
                let b = stack.pop().ok_or(Malformed)?;
                let a = stack.pop().ok_or(Malformed)?;
                let res = match (a, b) {
                    (PsVal::Int(x), PsVal::Int(y)) => x
                        .checked_sub(y)
                        .map_or_else(|| PsVal::Real(f64::from(x) - f64::from(y)), PsVal::Int),
                    _ => PsVal::Real(a.as_f64()? - b.as_f64()?),
                };
                push(&mut stack, res)?;
            }
            PsOp::Mul => {
                let b = stack.pop().ok_or(Malformed)?;
                let a = stack.pop().ok_or(Malformed)?;
                let res = match (a, b) {
                    (PsVal::Int(x), PsVal::Int(y)) => x
                        .checked_mul(y)
                        .map_or_else(|| PsVal::Real(f64::from(x) * f64::from(y)), PsVal::Int),
                    _ => PsVal::Real(a.as_f64()? * b.as_f64()?),
                };
                push(&mut stack, res)?;
            }
            PsOp::Div => {
                let b = stack.pop().ok_or(Malformed)?.as_f64()?;
                let a = stack.pop().ok_or(Malformed)?.as_f64()?;
                if b == 0. {
                    return Err(Malformed);
                }
                push(&mut stack, PsVal::Real(a / b))?;
            }
            PsOp::Idiv => {
                let b = stack.pop().ok_or(Malformed)?.as_i32()?;
                let a = stack.pop().ok_or(Malformed)?.as_i32()?;
                let q = a.checked_div(b).ok_or(Malformed)?;
                push(&mut stack, PsVal::Int(q))?;
            }
            PsOp::Mod => {
                let b = stack.pop().ok_or(Malformed)?.as_i32()?;
                let a = stack.pop().ok_or(Malformed)?.as_i32()?;
                let r = a.checked_rem(b).ok_or(Malformed)?;
                push(&mut stack, PsVal::Int(r))?;
            }
            PsOp::Atan => {
                let den = stack.pop().ok_or(Malformed)?.as_f64()?;
                let num = stack.pop().ok_or(Malformed)?.as_f64()?;
                if num == 0. && den == 0. {
                    return Err(Malformed);
                }
                let mut deg = num.atan2(den).to_degrees();
                if deg < 0. {
                    deg += 360.;
                }
                push(&mut stack, PsVal::Real(deg))?;
            }
            PsOp::Ceiling => {
                let a = stack.pop().ok_or(Malformed)?;
                let res = match a {
                    PsVal::Int(v) => PsVal::Int(v),
                    PsVal::Real(v) => PsVal::Real(v.ceil()),
                    _ => return Err(Malformed),
                };
                push(&mut stack, res)?;
            }
            PsOp::Floor => {
                let a = stack.pop().ok_or(Malformed)?;
                let res = match a {
                    PsVal::Int(v) => PsVal::Int(v),
                    PsVal::Real(v) => PsVal::Real(v.floor()),
                    _ => return Err(Malformed),
                };
                push(&mut stack, res)?;
            }
            PsOp::Round => {
                let a = stack.pop().ok_or(Malformed)?;
                let res = match a {
                    PsVal::Int(v) => PsVal::Int(v),
                    // PostScript rounds half toward +infinity without double rounding.
                    PsVal::Real(v) => {
                        let f = v.floor();
                        PsVal::Real(if v - f >= 0.5 { f + 1.0 } else { f })
                    }
                    _ => return Err(Malformed),
                };
                push(&mut stack, res)?;
            }
            PsOp::Truncate => {
                let a = stack.pop().ok_or(Malformed)?;
                let res = match a {
                    PsVal::Int(v) => PsVal::Int(v),
                    PsVal::Real(v) => PsVal::Real(v.trunc()),
                    _ => return Err(Malformed),
                };
                push(&mut stack, res)?;
            }
            PsOp::Cos => {
                let a = stack.pop().ok_or(Malformed)?.as_f64()?;
                push(&mut stack, PsVal::Real(a.to_radians().cos()))?;
            }
            PsOp::Sin => {
                let a = stack.pop().ok_or(Malformed)?.as_f64()?;
                push(&mut stack, PsVal::Real(a.to_radians().sin()))?;
            }
            PsOp::Cvi => {
                let a = stack.pop().ok_or(Malformed)?;
                let v = match a {
                    PsVal::Int(i) => i,
                    PsVal::Real(r) => {
                        let t = r.trunc();
                        if !t.is_finite() || t < f64::from(i32::MIN) || t > f64::from(i32::MAX) {
                            return Err(Malformed);
                        }
                        t as i32
                    }
                    _ => return Err(Malformed),
                };
                push(&mut stack, PsVal::Int(v))?;
            }
            PsOp::Cvr => {
                let a = stack.pop().ok_or(Malformed)?.as_f64()?;
                push(&mut stack, PsVal::Real(a))?;
            }
            PsOp::Exp => {
                let exp = stack.pop().ok_or(Malformed)?.as_f64()?;
                let base = stack.pop().ok_or(Malformed)?.as_f64()?;
                push(&mut stack, PsVal::Real(base.powf(exp)))?;
            }
            PsOp::Ln => {
                let a = stack.pop().ok_or(Malformed)?.as_f64()?;
                if a <= 0. {
                    return Err(Malformed);
                }
                push(&mut stack, PsVal::Real(a.ln()))?;
            }
            PsOp::Log => {
                let a = stack.pop().ok_or(Malformed)?.as_f64()?;
                if a <= 0. {
                    return Err(Malformed);
                }
                push(&mut stack, PsVal::Real(a.log10()))?;
            }
            PsOp::Sqrt => {
                let a = stack.pop().ok_or(Malformed)?.as_f64()?;
                if a < 0. {
                    return Err(Malformed);
                }
                push(&mut stack, PsVal::Real(a.sqrt()))?;
            }
            PsOp::And => {
                let b = stack.pop().ok_or(Malformed)?;
                let a = stack.pop().ok_or(Malformed)?;
                let res = match (a, b) {
                    (PsVal::Bool(x), PsVal::Bool(y)) => PsVal::Bool(x && y),
                    (PsVal::Int(x), PsVal::Int(y)) => PsVal::Int(x & y),
                    _ => return Err(Malformed),
                };
                push(&mut stack, res)?;
            }
            PsOp::Or => {
                let b = stack.pop().ok_or(Malformed)?;
                let a = stack.pop().ok_or(Malformed)?;
                let res = match (a, b) {
                    (PsVal::Bool(x), PsVal::Bool(y)) => PsVal::Bool(x || y),
                    (PsVal::Int(x), PsVal::Int(y)) => PsVal::Int(x | y),
                    _ => return Err(Malformed),
                };
                push(&mut stack, res)?;
            }
            PsOp::Xor => {
                let b = stack.pop().ok_or(Malformed)?;
                let a = stack.pop().ok_or(Malformed)?;
                let res = match (a, b) {
                    (PsVal::Bool(x), PsVal::Bool(y)) => PsVal::Bool(x ^ y),
                    (PsVal::Int(x), PsVal::Int(y)) => PsVal::Int(x ^ y),
                    _ => return Err(Malformed),
                };
                push(&mut stack, res)?;
            }
            PsOp::Not => {
                let a = stack.pop().ok_or(Malformed)?;
                let res = match a {
                    PsVal::Bool(x) => PsVal::Bool(!x),
                    PsVal::Int(x) => PsVal::Int(!x),
                    _ => return Err(Malformed),
                };
                push(&mut stack, res)?;
            }
            PsOp::Bitshift => {
                let shift = stack.pop().ok_or(Malformed)?.as_i32()?;
                let val = stack.pop().ok_or(Malformed)?.as_i32()? as u32;
                let res = if shift >= 32 || shift <= -32 {
                    0
                } else if shift >= 0 {
                    (val << shift) as i32
                } else {
                    (val >> (-shift)) as i32
                };
                push(&mut stack, PsVal::Int(res))?;
            }
            PsOp::Eq | PsOp::Ne => {
                let b = stack.pop().ok_or(Malformed)?;
                let a = stack.pop().ok_or(Malformed)?;
                let eq = match (a, b) {
                    (PsVal::Bool(x), PsVal::Bool(y)) => x == y,
                    (PsVal::Int(x), PsVal::Int(y)) => x == y,
                    (PsVal::Int(_) | PsVal::Real(_), PsVal::Int(_) | PsVal::Real(_)) => {
                        (a.as_f64()? - b.as_f64()?) == 0.
                    }
                    _ => return Err(Malformed),
                };
                push(
                    &mut stack,
                    PsVal::Bool(if matches!(op, PsOp::Eq) { eq } else { !eq }),
                )?;
            }
            PsOp::Ge | PsOp::Gt | PsOp::Le | PsOp::Lt => {
                let b = stack.pop().ok_or(Malformed)?.as_f64()?;
                let a = stack.pop().ok_or(Malformed)?.as_f64()?;
                let cond = match op {
                    PsOp::Ge => a >= b,
                    PsOp::Gt => a > b,
                    PsOp::Le => a <= b,
                    PsOp::Lt => a < b,
                    _ => unreachable!(),
                };
                push(&mut stack, PsVal::Bool(cond))?;
            }
            PsOp::If => {
                let proc_id = stack.pop().ok_or(Malformed)?.as_proc()?;
                let cond = stack.pop().ok_or(Malformed)?.as_bool()?;
                if cond {
                    if frames.len() > MAX_PS_NESTING {
                        return Err(Limit);
                    }
                    frames.push((proc_id, 0));
                }
            }
            PsOp::IfElse => {
                let false_proc = stack.pop().ok_or(Malformed)?.as_proc()?;
                let true_proc = stack.pop().ok_or(Malformed)?.as_proc()?;
                let cond = stack.pop().ok_or(Malformed)?.as_bool()?;
                if frames.len() > MAX_PS_NESTING {
                    return Err(Limit);
                }
                frames.push((if cond { true_proc } else { false_proc }, 0));
            }
            PsOp::Dup => {
                let top = *stack.last().ok_or(Malformed)?;
                push(&mut stack, top)?;
            }
            PsOp::Pop => {
                stack.pop().ok_or(Malformed)?;
            }
            PsOp::Exch => {
                let len = stack.len();
                if len < 2 {
                    return Err(Malformed);
                }
                stack.swap(len - 1, len - 2);
            }
            PsOp::Index => {
                let n = stack.pop().ok_or(Malformed)?.as_i32()?;
                let n = usize::try_from(n).map_err(|_| Malformed)?;
                if n >= stack.len() {
                    return Err(Malformed);
                }
                let val = stack[stack.len() - 1 - n];
                push(&mut stack, val)?;
            }
            PsOp::Copy => {
                let n = stack.pop().ok_or(Malformed)?.as_i32()?;
                let n = usize::try_from(n).map_err(|_| Malformed)?;
                if n > stack.len() {
                    return Err(Malformed);
                }
                if stack.len() + n > MAX_PS_STACK {
                    return Err(Limit);
                }
                let start = stack.len() - n;
                for i in start..start + n {
                    let v = stack[i];
                    stack.push(v);
                }
            }
            PsOp::Roll => {
                let j = stack.pop().ok_or(Malformed)?.as_i32()?;
                let n = stack.pop().ok_or(Malformed)?.as_i32()?;
                let n_usize = usize::try_from(n).map_err(|_| Malformed)?;
                if n_usize > stack.len() {
                    return Err(Malformed);
                }
                if n_usize > 1 {
                    let shift = j.rem_euclid(n) as usize;
                    let start = stack.len() - n_usize;
                    stack[start..].rotate_right(shift);
                }
            }
        }
    }

    if stack.len() != out.len() {
        return Err(Malformed);
    }
    for (slot, val) in out.iter_mut().zip(stack) {
        let v = val.as_f64()?;
        if !v.is_finite() {
            return Err(Malformed);
        }
        *slot = v as f32;
    }
    Ok(())
}
