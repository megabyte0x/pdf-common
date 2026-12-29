//! PDF functions: sampled, exponential, stitching and PostScript.
use crate::doc::Document;
use crate::filter;
use crate::obj::{Dict, Obj};
use crate::psfunc::Program;
use std::sync::Arc;

/// Stitching functions nested deeper than this fail to load.
const NESTING_DEPTH_MAX: u32 = 12;
/// Functions loaded for one use, nested ones included.
const FUNCTIONS_MAX: u32 = 20_000;
/// Bytes of samples of one function.
const SAMPLE_BYTES_MAX: usize = 256 << 20;
/// Inputs and outputs of one function.
const ARITY_MAX: usize = 32;

#[derive(Debug)]
pub(crate) enum Kind {
    Sampled(Sampled),
    Exp {
        c0: Vec<f64>,
        c1: Vec<f64>,
        n: f64,
    },
    Stitch {
        funcs: Vec<Arc<Function>>,
        bounds: Vec<f64>,
        encode: Vec<f64>,
    },
    Ps(Program),
}

#[derive(Debug)]
pub(crate) struct Sampled {
    size: Vec<usize>,
    encode: Vec<f64>,
    decode: Vec<f64>,
    bits: u32,
    data: Vec<u8>,
    outs: usize,
}

#[derive(Debug)]
pub(crate) struct Function {
    pub(crate) kind: Kind,
    pub(crate) domain: Vec<[f64; 2]>,
    range: Vec<[f64; 2]>,
    pub(crate) outs: usize,
}

fn pairs(v: &[f64]) -> Vec<[f64; 2]> {
    v.chunks_exact(2).map(|p| [p[0], p[1]]).collect()
}
fn clamp(v: f64, r: [f64; 2]) -> f64 {
    // Not `f64::clamp`, which panics on reversed limits.
    v.max(r[0]).min(r[1])
}

impl Function {
    /// Loads a function; `None` when it is unusable.
    pub(crate) fn load(doc: &Document, o: &Obj) -> Option<Arc<Self>> {
        let mut budget = FUNCTIONS_MAX;
        Self::load_at(doc, o, 0, &mut budget)
    }

    fn load_at(doc: &Document, o: &Obj, depth: u32, budget: &mut u32) -> Option<Arc<Self>> {
        let o = doc.resolve(o);
        let d = o.dict()?;
        if depth > NESTING_DEPTH_MAX {
            return None;
        }
        let key = Arc::as_ptr(d) as usize;
        if let Some(f) = doc.stores.function(key) {
            return Some(f);
        }
        *budget = budget.checked_sub(1)?;
        let domain = pairs(&doc.nums(&doc.get(d, b"Domain"), 2 * ARITY_MAX)?);
        if domain.is_empty() {
            return None;
        }
        let range = doc
            .nums(&doc.get(d, b"Range"), 2 * ARITY_MAX)
            .map(|v| pairs(&v))
            .unwrap_or_default();
        let kind = match doc.int(d, b"FunctionType")? {
            0 => Self::sampled(doc, &o, d, &domain, &range)?,
            2 => {
                let c0 = doc.nums(&doc.get(d, b"C0"), ARITY_MAX).unwrap_or(vec![0.0]);
                let c1 = doc.nums(&doc.get(d, b"C1"), ARITY_MAX).unwrap_or(vec![1.0]);
                let len = c0.len().min(c1.len());
                if len == 0 {
                    return None;
                }
                Kind::Exp {
                    c0: c0[..len].to_vec(),
                    c1: c1[..len].to_vec(),
                    n: doc.num(d, b"N").unwrap_or(1.0),
                }
            }
            3 => {
                let list = doc.get(d, b"Functions");
                let list = list.arr()?;
                let mut funcs = Vec::with_capacity(list.len().min(4096));
                for f in list.iter() {
                    funcs.push(Self::load_at(doc, f, depth + 1, budget)?);
                }
                let mut bounds = doc
                    .nums(&doc.get(d, b"Bounds"), funcs.len())
                    .unwrap_or_default();
                bounds.truncate(funcs.len().checked_sub(1)?);
                let last = domain[0][1];
                bounds.resize(funcs.len() - 1, last);
                let mut encode = doc
                    .nums(&doc.get(d, b"Encode"), funcs.len() * 2)
                    .unwrap_or_default();
                while encode.len() < funcs.len() * 2 {
                    encode.push(if encode.len().is_multiple_of(2) {
                        0.0
                    } else {
                        1.0
                    });
                }
                Kind::Stitch {
                    funcs,
                    bounds,
                    encode,
                }
            }
            4 => {
                let s = o.stream()?;
                if range.is_empty() {
                    return None;
                }
                let code = filter::decode_plain(doc, s, 512 << 20);
                Kind::Ps(Program::compile(&code, &domain, range.len())?)
            }
            _ => return None,
        };
        let outs = match &kind {
            Kind::Sampled(s) => s.outs,
            Kind::Exp { c0, .. } => c0.len(),
            Kind::Stitch { funcs, .. } => funcs.iter().map(|f| f.outs).min()?,
            Kind::Ps(_) => range.len(),
        };
        let f = Arc::new(Self {
            kind,
            domain,
            range,
            outs,
        });
        doc.stores.keep_function(key, d.clone(), f.clone());
        Some(f)
    }

    fn sampled(
        doc: &Document,
        o: &Obj,
        d: &Dict,
        domain: &[[f64; 2]],
        range: &[[f64; 2]],
    ) -> Option<Kind> {
        let s = o.stream()?;
        let m = domain.len();
        let outs = range.len();
        let size: Vec<usize> = doc
            .nums(&doc.get(d, b"Size"), ARITY_MAX)?
            .iter()
            .map(|v| *v as usize)
            .collect();
        if size.len() < m || outs == 0 || size[..m].iter().any(|&v| v == 0 || v > 1 << 28) {
            return None;
        }
        let bits = u32::try_from(doc.int(d, b"BitsPerSample")?).ok()?;
        if !matches!(bits, 1 | 2 | 4 | 8 | 12 | 16 | 24 | 32) {
            return None;
        }
        let mut encode = doc.nums(&doc.get(d, b"Encode"), 2 * m).unwrap_or_default();
        if encode.len() < 2 * m {
            encode = size[..m]
                .iter()
                .flat_map(|&s| [0.0, (s - 1) as f64])
                .collect();
        }
        let mut decode = doc
            .nums(&doc.get(d, b"Decode"), 2 * outs)
            .unwrap_or_default();
        if decode.len() < 2 * outs {
            decode = range.iter().flatten().copied().collect();
        }
        let mut total = outs as u64;
        for &s in &size[..m] {
            total = total.checked_mul(s as u64)?;
        }
        let bytes = total.checked_mul(u64::from(bits))?.div_ceil(8);
        let data = filter::decode_plain(doc, s, usize::try_from(bytes).ok()?.min(SAMPLE_BYTES_MAX));
        Some(Kind::Sampled(Sampled {
            size: size[..m].to_vec(),
            encode,
            decode,
            bits,
            data,
            outs,
        }))
    }

    pub(crate) fn ins(&self) -> usize {
        self.domain.len()
    }

    /// The single PostScript program behind this function, if it is one.
    pub(crate) const fn program(&self) -> Option<&Program> {
        match &self.kind {
            Kind::Ps(p) => Some(p),
            _ => None,
        }
    }

    /// Evaluates at one point; missing inputs count as zero. `out` gets
    /// `self.outs` values.
    pub(crate) fn eval(&self, input: &[f64], out: &mut [f64]) {
        let mut x = [0.0; ARITY_MAX];
        for (i, d) in self.domain.iter().enumerate().take(ARITY_MAX) {
            let v = input.get(i).copied().unwrap_or(0.0);
            x[i] = clamp(if v.is_nan() { 0.0 } else { v }, *d);
        }
        let x = &x[..self.domain.len().min(ARITY_MAX)];
        out.fill(0.0);
        match &self.kind {
            Kind::Exp { c0, c1, n } => {
                let t = if *n == 1.0 { x[0] } else { x[0].powf(*n) };
                for ((o, a), b) in out.iter_mut().zip(c0).zip(c1) {
                    *o = a + t * (b - a);
                }
            }
            Kind::Stitch {
                funcs,
                bounds,
                encode,
            } => {
                let k = bounds.partition_point(|b| *b <= x[0]).min(funcs.len() - 1);
                let lo = if k == 0 {
                    self.domain[0][0]
                } else {
                    bounds[k - 1]
                };
                let hi = bounds.get(k).copied().unwrap_or(self.domain[0][1]);
                let (e0, e1) = (encode[2 * k], encode[2 * k + 1]);
                let t = if hi > lo {
                    e0 + (x[0] - lo) / (hi - lo) * (e1 - e0)
                } else {
                    e0
                };
                funcs[k].eval(&[t], out);
            }
            Kind::Sampled(s) => s.eval(x, &self.domain, out),
            Kind::Ps(p) => p.eval_one(x, out),
        }
        for (o, r) in out.iter_mut().zip(&self.range) {
            *o = clamp(*o, *r);
        }
    }

    pub(crate) fn clamp_out(&self, i: usize, v: f64) -> f64 {
        self.range.get(i).map_or(v, |r| clamp(v, *r))
    }
}

impl Sampled {
    fn sample(&self, index: usize) -> f64 {
        let b = self.bits as usize;
        let bit = index * b;
        let at = bit / 8;
        let get = |i: usize| u32::from(self.data.get(i).copied().unwrap_or(0));
        match b {
            8 => f64::from(get(at)),
            16 => f64::from(get(at) << 8 | get(at + 1)),
            24 => f64::from(get(at) << 16 | get(at + 1) << 8 | get(at + 2)),
            32 => f64::from(get(at) << 24 | get(at + 1) << 16 | get(at + 2) << 8 | get(at + 3)),
            12 => {
                let v = get(at) << 16 | get(at + 1) << 8 | get(at + 2);
                f64::from(v >> (12 - bit % 8) & 0xfff)
            }
            _ => f64::from(get(at) >> (8 - b - bit % 8) & ((1 << b) - 1)),
        }
    }

    fn eval(&self, x: &[f64], domain: &[[f64; 2]], out: &mut [f64]) {
        let m = self.size.len();
        let max = ((1u64 << self.bits) - 1) as f64;
        let mut base = [0usize; ARITY_MAX];
        let mut frac = [0f64; ARITY_MAX];
        let mut stride = [0usize; ARITY_MAX];
        let mut step = self.outs;
        // Only the inputs that fall between samples double the work.
        let mut moving = [0usize; ARITY_MAX];
        let mut n = 0;
        for i in 0..m {
            let d = domain[i];
            let (e0, e1) = (self.encode[2 * i], self.encode[2 * i + 1]);
            let t = if d[1] > d[0] {
                (x[i] - d[0]) / (d[1] - d[0])
            } else {
                0.0
            };
            let e = (e0 + t * (e1 - e0)).max(0.0).min((self.size[i] - 1) as f64);
            base[i] = e as usize;
            frac[i] = e - e.floor();
            stride[i] = step;
            step = step.saturating_mul(self.size[i]);
            if frac[i] > 0.0 && n < 12 {
                moving[n] = i;
                n += 1;
            }
        }
        let origin: usize = (0..m).map(|i| base[i] * stride[i]).sum();
        for (j, o) in out.iter_mut().enumerate().take(self.outs) {
            let mut v = 0.0;
            for corner in 0..1usize << n {
                let mut w = 1.0;
                let mut at = origin;
                for (k, &i) in moving[..n].iter().enumerate() {
                    if corner >> k & 1 == 1 {
                        w *= frac[i];
                        at += stride[i];
                    } else {
                        w *= 1.0 - frac[i];
                    }
                }
                v += w * self.sample(at + j);
            }
            let (d0, d1) = (self.decode[2 * j], self.decode[2 * j + 1]);
            *o = d0 + v / max * (d1 - d0);
        }
    }
}

/// One function with n outputs, or n functions with one each.
#[derive(Clone, Debug)]
pub(crate) struct Functions(pub(crate) Vec<Arc<Function>>);

impl Functions {
    pub(crate) fn load(doc: &Document, o: &Obj) -> Option<Self> {
        let o = doc.resolve(o);
        match &o {
            Obj::Arr(a) => {
                let mut v = Vec::new();
                for f in a.iter().take(ARITY_MAX) {
                    v.push(Function::load(doc, f)?);
                }
                (!v.is_empty()).then_some(Self(v))
            }
            _ => Some(Self(vec![Function::load(doc, &o)?])),
        }
    }
    pub(crate) fn outs(&self) -> usize {
        if self.0.len() == 1 {
            self.0[0].outs
        } else {
            self.0.len()
        }
    }
    pub(crate) fn eval(&self, input: &[f64], out: &mut [f64]) {
        if self.0.len() == 1 {
            let mut t = [0.0; ARITY_MAX];
            let n = self.0[0].outs.min(ARITY_MAX);
            self.0[0].eval(input, &mut t[..n]);
            let k = n.min(out.len());
            out[..k].copy_from_slice(&t[..k]);
            out[k..].fill(0.0);
        } else {
            for (f, o) in self.0.iter().zip(out) {
                let mut t = [0.0; ARITY_MAX];
                let n = f.outs.min(ARITY_MAX);
                f.eval(input, &mut t[..n]);
                *o = t[0];
            }
        }
    }
}
