//! PDF function parsing delegating evaluation and bounds checks to `pdfc_color::Function`.

use pdfc_color::{
    Function, MAX_FUNCTION_BYTES, MAX_FUNCTION_DEPTH, MAX_FUNCTION_INPUTS, MAX_FUNCTION_OUTPUTS,
    MAX_PS_PROGRAM_BYTES, MAX_SAMPLED_INPUTS, MAX_STITCH_FUNCTIONS, SampledParams, StitchingParams,
};
use pdfc_content::{check_stream, data, invalid};
use pdfc_core::{Dictionary, Document, Error, Object, Result, Stream};

/// A bounded 1- or 2-input PDF function (single function or array of scalar functions)
/// used by shadings and soft-mask transfer curves.
#[derive(Clone, Debug)]
pub(super) struct PdfFunction {
    kind: PdfFunctionKind,
    eval_cost: u64,
}

#[derive(Clone, Debug)]
enum PdfFunctionKind {
    Single(Function),
    Array(Vec<Function>),
}

fn color_error(e: pdfc_color::Error) -> Error {
    match e {
        pdfc_color::Error::Malformed => invalid("function parameters"),
        pdfc_color::Error::Unsupported => Error::Unsupported("function"),
        pdfc_color::Error::Limit => Error::Limit("function work"),
    }
}

fn pairs(obj: &Object<'_>, doc: &Document<'_>, max_pairs: usize) -> Result<Vec<[f32; 2]>> {
    let items = doc.dereference(obj).as_array()?;
    if items.is_empty() || !items.len().is_multiple_of(2) || items.len() > max_pairs * 2 {
        return Err(invalid("function domain or range"));
    }
    let mut out = Vec::with_capacity(items.len() / 2);
    for chunk in items.as_chunks::<2>().0 {
        let lo = doc.dereference(&chunk[0]).as_f64()? as f32;
        let hi = doc.dereference(&chunk[1]).as_f64()? as f32;
        if !lo.is_finite() || !hi.is_finite() {
            return Err(invalid("non-finite function range"));
        }
        out.push([lo, hi]);
    }
    Ok(out)
}

fn floats(obj: &Object<'_>, doc: &Document<'_>, max_len: usize) -> Result<Vec<f32>> {
    let items = doc.dereference(obj).as_array()?;
    if items.is_empty() || items.len() > max_len {
        return Err(invalid("function vector"));
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let v = doc.dereference(item).as_f64()? as f32;
        if !v.is_finite() {
            return Err(invalid("non-finite function value"));
        }
        out.push(v);
    }
    Ok(out)
}

fn check_data_stream(stream: &Stream<'_>) -> Result<usize> {
    check_stream(stream)?;
    let filters = stream.filters();
    if filters.iter().any(|&f| {
        matches!(
            f,
            b"Crypt"
                | b"DCT"
                | b"DCTDecode"
                | b"JPXDecode"
                | b"JBIG2Decode"
                | b"CCF"
                | b"CCITTFaxDecode"
        )
    }) {
        return Err(Error::Unsupported("function stream filter"));
    }
    Ok(filters.len().max(1))
}

fn charge(budget: &mut u64, bytes: usize) -> Result<()> {
    *budget = budget
        .checked_sub(bytes as u64)
        .ok_or(Error::Limit("function work"))?;
    Ok(())
}

/// Parses a single PDF function (Types 0, 2, 3, or 4) with validated input/output arity,
/// returning the function and its worst-case per-evaluation work cost.
pub(super) fn parse_single(
    doc: &Document<'_>,
    obj: &Object<'_>,
    expected_inputs: usize,
    expected_outputs: usize,
    budget: &mut u64,
) -> Result<(Function, u64)> {
    parse_one(doc, obj, expected_inputs, expected_outputs, 0, budget)
}

fn parse_one(
    doc: &Document<'_>,
    obj: &Object<'_>,
    expected_inputs: usize,
    expected_outputs: usize,
    depth: usize,
    budget: &mut u64,
) -> Result<(Function, u64)> {
    if depth > MAX_FUNCTION_DEPTH {
        return Err(Error::Limit("function nesting"));
    }
    let obj = doc.dereference(obj);
    let (dict, stream) = match obj {
        Object::Dictionary(d) => (d, None),
        Object::Stream(s) => (&s.dict, Some(s)),
        _ => return Err(invalid("function object")),
    };
    if dict.len() > 64 {
        return Err(Error::Limit("function dictionary"));
    }
    let ftype = dict.get_deref(b"FunctionType", doc)?.as_i64()?;
    let domain = pairs(dict.get_deref(b"Domain", doc)?, doc, MAX_FUNCTION_INPUTS)?;
    let range = if dict.has(b"Range") {
        Some(pairs(
            dict.get_deref(b"Range", doc)?,
            doc,
            MAX_FUNCTION_OUTPUTS,
        )?)
    } else {
        None
    };
    let (func, eval_cost) = match ftype {
        0 => (
            parse_sampled(doc, dict, stream, &domain, range.as_deref(), budget)?,
            64,
        ),
        2 => (parse_exponential(doc, dict, &domain, range.as_deref())?, 64),
        3 => parse_stitching(
            doc,
            dict,
            &domain,
            range.as_deref(),
            expected_outputs,
            depth,
            budget,
        )?,
        4 => (
            parse_postscript(stream, &domain, range.as_deref(), budget)?,
            4096,
        ),
        _ => return Err(Error::Unsupported("function type")),
    };
    if func.inputs() != expected_inputs || func.outputs() != expected_outputs {
        return Err(invalid("function arity"));
    }
    charge(budget, func.memory_bytes())?;
    Ok((func, eval_cost))
}

fn parse_sampled(
    doc: &Document<'_>,
    dict: &Dictionary<'_>,
    stream: Option<&Stream<'_>>,
    domain: &[[f32; 2]],
    range: Option<&[[f32; 2]]>,
    budget: &mut u64,
) -> Result<Function> {
    let stream = stream.ok_or(invalid("sampled function stream"))?;
    let range = range.ok_or(invalid("sampled function Range"))?;
    if domain.len() > MAX_SAMPLED_INPUTS {
        return Err(Error::Limit("sampled function inputs"));
    }
    let size_arr = dict.get_deref(b"Size", doc)?.as_array()?;
    if size_arr.len() != domain.len() {
        return Err(invalid("sampled function Size"));
    }
    let mut size = Vec::with_capacity(size_arr.len());
    for item in size_arr {
        let s = u32::try_from(doc.dereference(item).as_i64()?)
            .map_err(|_| invalid("sampled function Size"))?;
        size.push(s);
    }
    let bps = u8::try_from(dict.get_deref(b"BitsPerSample", doc)?.as_i64()?)
        .map_err(|_| invalid("BitsPerSample"))?;
    let order = if dict.has(b"Order") {
        u8::try_from(dict.get_deref(b"Order", doc)?.as_i64()?)
            .map_err(|_| invalid("sampled function Order"))?
    } else {
        1
    };
    let encode = if dict.has(b"Encode") {
        Some(pairs(dict.get_deref(b"Encode", doc)?, doc, domain.len())?)
    } else {
        None
    };
    let decode = if dict.has(b"Decode") {
        Some(pairs(dict.get_deref(b"Decode", doc)?, doc, range.len())?)
    } else {
        None
    };
    let stages = check_data_stream(stream)?;
    let cap = MAX_FUNCTION_BYTES.min(usize::try_from(*budget).unwrap_or(usize::MAX));
    charge(budget, stream.content.len())?;
    let samples = data(stream, cap)?;
    charge(budget, samples.len().saturating_mul(stages))?;
    Function::sampled(SampledParams {
        domain,
        range,
        size: &size,
        bits_per_sample: bps,
        order,
        encode: encode.as_deref(),
        decode: decode.as_deref(),
        samples: &samples,
    })
    .map_err(color_error)
}

fn parse_exponential(
    doc: &Document<'_>,
    dict: &Dictionary<'_>,
    domain: &[[f32; 2]],
    range: Option<&[[f32; 2]]>,
) -> Result<Function> {
    let [domain] = domain else {
        return Err(invalid("exponential function domain"));
    };
    let exponent = dict.get_deref(b"N", doc)?.as_f64()? as f32;
    let c0 = if dict.has(b"C0") {
        floats(dict.get_deref(b"C0", doc)?, doc, MAX_FUNCTION_OUTPUTS)?
    } else {
        vec![0.0]
    };
    let c1 = if dict.has(b"C1") {
        floats(dict.get_deref(b"C1", doc)?, doc, MAX_FUNCTION_OUTPUTS)?
    } else {
        vec![1.0]
    };
    Function::exponential(*domain, range, &c0, &c1, exponent).map_err(color_error)
}

fn parse_stitching(
    doc: &Document<'_>,
    dict: &Dictionary<'_>,
    domain: &[[f32; 2]],
    range: Option<&[[f32; 2]]>,
    expected_outputs: usize,
    depth: usize,
    budget: &mut u64,
) -> Result<(Function, u64)> {
    let [domain] = domain else {
        return Err(invalid("stitching function domain"));
    };
    let funcs_arr = dict.get_deref(b"Functions", doc)?.as_array()?;
    let k = funcs_arr.len();
    if k == 0 || k > MAX_STITCH_FUNCTIONS {
        return Err(Error::Limit("stitching functions"));
    }
    let bounds_arr = dict.get_deref(b"Bounds", doc)?.as_array()?;
    if bounds_arr.len() + 1 != k {
        return Err(invalid("stitching Bounds"));
    }
    let mut bounds = Vec::with_capacity(bounds_arr.len());
    for item in bounds_arr {
        let b = doc.dereference(item).as_f64()? as f32;
        if !b.is_finite() {
            return Err(invalid("stitching Bounds"));
        }
        bounds.push(b);
    }
    let encode = pairs(dict.get_deref(b"Encode", doc)?, doc, MAX_STITCH_FUNCTIONS)?;
    let mut functions = Vec::with_capacity(k);
    let mut max_cost = 64u64;
    for item in funcs_arr {
        let (f, cost) = parse_one(doc, item, 1, expected_outputs, depth + 1, budget)?;
        max_cost = max_cost.max(cost);
        functions.push(f);
    }
    let func = Function::stitching(StitchingParams {
        domain: *domain,
        range,
        functions,
        bounds: &bounds,
        encode: &encode,
    })
    .map_err(color_error)?;
    Ok((func, max_cost))
}

fn parse_postscript(
    stream: Option<&Stream<'_>>,
    domain: &[[f32; 2]],
    range: Option<&[[f32; 2]]>,
    budget: &mut u64,
) -> Result<Function> {
    let stream = stream.ok_or(invalid("PostScript function stream"))?;
    let range = range.ok_or(invalid("PostScript function Range"))?;
    let stages = check_data_stream(stream)?;
    let cap = MAX_PS_PROGRAM_BYTES.min(usize::try_from(*budget).unwrap_or(usize::MAX));
    charge(budget, stream.content.len())?;
    let program = data(stream, cap)?;
    charge(budget, program.len().saturating_mul(stages))?;
    Function::postscript(domain, range, &program).map_err(color_error)
}

impl PdfFunction {
    /// Parses a 1-input shading or transfer function (single function or array of scalar functions).
    pub(super) fn parse(
        doc: &Document<'_>,
        obj: &Object<'_>,
        expected_outputs: usize,
        budget: &mut u64,
    ) -> Result<Self> {
        Self::parse_n(doc, obj, 1, expected_outputs, budget)
    }

    /// Parses a 1- or 2-input PDF function (single function or array of 1-output functions).
    pub(super) fn parse_n(
        doc: &Document<'_>,
        obj: &Object<'_>,
        expected_inputs: usize,
        expected_outputs: usize,
        budget: &mut u64,
    ) -> Result<Self> {
        if !(1..=2).contains(&expected_inputs) {
            return Err(invalid("function inputs"));
        }
        let obj = doc.dereference(obj);
        if let Object::Array(items) = obj {
            if items.len() != expected_outputs || expected_outputs == 0 {
                return Err(invalid("function array length"));
            }
            let mut list = Vec::with_capacity(items.len());
            let mut total_cost = 0u64;
            for item in items {
                let (func, cost) = parse_one(doc, item, expected_inputs, 1, 0, budget)?;
                total_cost = total_cost.saturating_add(cost);
                list.push(func);
            }
            return Ok(Self {
                kind: PdfFunctionKind::Array(list),
                eval_cost: total_cost.max(64),
            });
        }
        let (func, eval_cost) = parse_one(doc, obj, expected_inputs, expected_outputs, 0, budget)?;
        Ok(Self {
            kind: PdfFunctionKind::Single(func),
            eval_cost,
        })
    }

    /// Estimated worst-case work units per single evaluation of this function.
    pub(super) fn eval_cost(&self) -> u64 {
        self.eval_cost
    }

    /// Evaluates the 1- or 2-input function at `x`, writing finite values into `out`.
    pub(super) fn eval_n(&self, x: &[f32], out: &mut [f32]) -> Result<()> {
        if x.is_empty() || x.len() > 2 || !x.iter().all(|v| v.is_finite()) {
            return Err(invalid("function evaluation"));
        }
        match &self.kind {
            PdfFunctionKind::Single(func) => func.eval_into(x, out).map_err(color_error),
            PdfFunctionKind::Array(list) => {
                if out.len() != list.len() {
                    return Err(invalid("function evaluation"));
                }
                for (func, slot) in list.iter().zip(out.iter_mut()) {
                    let mut single = [0.0f32; 1];
                    func.eval_into(x, &mut single).map_err(color_error)?;
                    *slot = single[0];
                }
                Ok(())
            }
        }
    }

    /// Evaluates the 1-input function at `x`, writing finite values into `out`.
    pub(super) fn eval(&self, x: f64, out: &mut [f32]) -> Result<()> {
        self.eval_n(&[x as f32], out)
    }

    /// Evaluates a 1-output function at `x`.
    pub(super) fn eval_scalar(&self, x: f64) -> Result<f32> {
        let mut out = [0.0f32; 1];
        self.eval(x, &mut out)?;
        Ok(out[0])
    }
}
