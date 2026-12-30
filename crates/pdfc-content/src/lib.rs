//! Bounded page traversal with inherited resources and scoped form execution.
mod flat;
mod ops;
use pdfc_core::{
    DecodeOptions, Dictionary, Document, Error, Object, ObjectId, Result, Stream,
    content::{ContentLimits, Operation, parse_program},
};
use pdfc_raster::Transform;
use std::cell::Cell;

/// Visible bounds in default user space and clockwise rotation.
pub struct Page<'a> {
    /// Visible rectangle in PDF coordinates.
    pub bounds: [f32; 4],
    /// Clockwise degrees.
    pub rotation: i64,
    user_unit: f32,
    dict: &'a Dictionary<'a>,
    resources: Option<&'a Dictionary<'a>>,
    doc: &'a Document<'a>,
}

/// Shared resource budget across content streams, forms, annotations,
/// patterns, soft masks and Type 3 glyph descriptions.
#[derive(Clone, Debug)]
pub struct WalkBudget {
    bytes: Cell<usize>,
    ops: Cell<usize>,
    encoded: Cell<usize>,
    objects: Cell<u32>,
    forms: Cell<u32>,
}

impl Default for WalkBudget {
    fn default() -> Self {
        Self {
            bytes: Cell::new(16 << 20),
            ops: Cell::new(250_000),
            encoded: Cell::new(32 << 20),
            objects: Cell::new(500_000),
            forms: Cell::new(4096),
        }
    }
}

/// Controls bounded content stream extensions beyond the strict default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WalkOptions {
    /// Allow `d0` and `d1` glyph-metric operators (Type 3 `CharProcs`).
    pub allow_type3_metrics: bool,
    /// Permit `XObjects` with `/OC` entries, delegating visibility to the caller.
    pub allow_optional_content: bool,
}

/// Events are balanced even when a form omits trailing restores.
#[derive(Clone, Copy)]
pub enum Event<'a, 'op> {
    /// Save graphics state.
    Save,
    /// Restore graphics state.
    Restore,
    /// Enter a transformed form.
    Begin(&'a Dictionary<'a>),
    /// Leave a form.
    End,
    /// Image `XObject`.
    Image(&'a Stream<'a>),
    /// Ordinary operator, including inline images.
    Op(&'op Operation),
}

/// State at an operator, before the page-to-device transform.
#[derive(Clone, Copy)]
pub struct Context<'a> {
    /// Current transform.
    pub matrix: Transform,
    /// Source document.
    pub doc: &'a Document<'a>,
    resources: Option<&'a Dictionary<'a>>,
}
impl<'a> Context<'a> {
    /// Creates a traversal context with explicit resources and transform.
    #[must_use]
    pub fn new(
        doc: &'a Document<'a>,
        resources: Option<&'a Dictionary<'a>>,
        matrix: Transform,
    ) -> Self {
        Self {
            matrix,
            doc,
            resources,
        }
    }

    /// Current resource dictionary, when present.
    #[must_use]
    pub fn resources(self) -> Option<&'a Dictionary<'a>> {
        self.resources
    }

    /// Resolves a named resource entry in the current scope without
    /// dereferencing the final value, preserving indirect object identity.
    #[must_use]
    pub fn resource_entry(self, category: &[u8], name: &[u8]) -> Option<&'a Object<'a>> {
        let resources = self.resources?;
        if resources.len() > 64 || name.len() > 256 {
            return None;
        }
        let entries = resources
            .get_deref(category, self.doc)
            .ok()?
            .as_dict()
            .ok()?;
        if entries.len() > 1024 {
            return None;
        }
        entries.get(name).ok()
    }

    /// Resolves a named resource in the current scope.
    #[must_use]
    pub fn resource(self, category: &[u8], name: &[u8]) -> Option<&'a Object<'a>> {
        let resources = self.resources?;
        if resources.len() > 64 || name.len() > 256 {
            return None;
        }
        let entries = resources
            .get_deref(category, self.doc)
            .ok()?
            .as_dict()
            .ok()?;
        if entries.len() > 1024 {
            return None;
        }
        entries.get_deref(name, self.doc).ok()
    }
}

/// Reads a fixed number of finite operands.
/// # Errors
/// Returns an error on missing or invalid values.
pub fn numbers<const N: usize>(items: &[Object<'_>]) -> Result<[f32; N]> {
    let mut out = [0.; N];
    if items.len() != N {
        return Err(invalid("operand count"));
    }
    for (v, o) in out.iter_mut().zip(items) {
        *v = o.as_f64()? as f32;
        if !v.is_finite() {
            return Err(invalid("finite operand"));
        }
    }
    Ok(out)
}
/// Malformed content with no file offset available.
#[must_use]
pub fn invalid(reason: &'static str) -> Error {
    Error::Parse { offset: 0, reason }
}
/// Reads a PDF matrix.
/// # Errors
/// Requires six numbers.
pub fn matrix(a: &[Object<'_>]) -> Result<Transform> {
    let [a, b, c, d, e, f] = numbers(a)?;
    Ok(Transform::new(a, b, c, d, e, f))
}
/// Checks filter counts before the core decoder constructs its filter list.
/// # Errors
/// Rejects indirect filters, long chains and unusable parameters.
pub fn check_stream(s: &Stream<'_>) -> Result<()> {
    if s.dict.len() > 256 || s.content.len() > 32 << 20 {
        return Err(Error::Limit("stream size"));
    }
    let mut filter_names: [&[u8]; 8] = [&[]; 8];
    let mut filter_count = 0usize;
    if let Ok(f) = s.dict.get(b"Filter") {
        match f {
            Object::Name(name) => {
                filter_names[0] = name.as_slice();
                filter_count = 1;
            }
            Object::Array(filters) if filters.len() <= 8 => {
                for (slot, filter) in filter_names.iter_mut().zip(filters) {
                    *slot = filter.as_name()?;
                }
                filter_count = filters.len();
            }
            _ => return Err(Error::Unsupported("filter chain")),
        }
    }
    for key in [b"DecodeParms".as_slice(), b"DP"] {
        if let Ok(params) = s.dict.get(key) {
            let items = params
                .as_array()
                .map_or_else(|_| std::slice::from_ref(params), Vec::as_slice);
            if items.len() > 8 {
                return Err(Error::Limit("decode params"));
            }
            for (index, item) in items.iter().enumerate() {
                if matches!(item, Object::Null) {
                    continue;
                }
                let dict = item.as_dict()?;
                // Only the terminal JBIG2Decode slot may reference a JBIG2Globals stream.
                let terminal_jbig2 = filter_count > 0
                    && index + 1 == filter_count
                    && filter_names[index] == b"JBIG2Decode";
                if dict.len() > 16
                    || dict.iter().any(|(k, v)| {
                        k.len() > 64
                            || if k == b"JBIG2Globals" {
                                !(terminal_jbig2 && matches!(v, Object::Reference(_)))
                            } else {
                                !matches!(
                                    v,
                                    Object::Integer(_) | Object::Boolean(_) | Object::Real(_)
                                )
                            }
                    })
                {
                    return Err(Error::Unsupported("decode parameters"));
                }
            }
        }
    }
    Ok(())
}
/// Decodes a non-image stream under a byte limit.
/// # Errors
/// Rejects image codecs and oversized data.
pub fn data(s: &Stream<'_>, limit: usize) -> Result<Vec<u8>> {
    check_stream(s)?;
    let bytes = s
        .decode(&DecodeOptions { max_output: limit })?
        .into_data()
        .ok_or(invalid("data stream"))?;
    if bytes.len() > limit {
        return Err(Error::Limit("decoded stream"));
    }
    Ok(bytes)
}

/// DEFLATE emits at most 258 bytes per two input bits.
const FLATE_EXPANSION_MAX: usize = 1032;

/// Most bytes a failed [`data`] call on `s` under `limit` can have produced.
/// `FlateDecode` makes up to two attempts (zlib, then raw DEFLATE).
fn failed_decode_bytes(s: &Stream<'_>, limit: usize) -> usize {
    match s.dict.get(b"Filter") {
        Err(_) => s.content.len().min(limit),
        Ok(Object::Name(n)) if n == b"FlateDecode" => s
            .content
            .len()
            .saturating_mul(2 * FLATE_EXPANSION_MAX)
            .min(limit),
        Ok(_) => limit,
    }
}

impl<'a> Page<'a> {
    /// Looks up a one-based page number.
    /// # Errors
    /// Rejects missing pages and excessive parent chains.
    pub fn new(doc: &'a Document<'a>, number: u32) -> Result<Self> {
        if doc.objects.len() > 500_000 {
            return Err(Error::Limit("document objects"));
        }
        let index = number.checked_sub(1).ok_or(invalid("page number"))? as usize;
        Self::from_id(
            doc,
            *doc.page_ids().get(index).ok_or(invalid("page number"))?,
        )
    }
    /// Reads a page by its object, as listed by [`Document::page_ids`]. For
    /// visiting every page, this avoids walking the page tree each time.
    /// # Errors
    /// Rejects objects that are not pages and excessive parent chains.
    pub fn from_id(doc: &'a Document<'a>, id: ObjectId) -> Result<Self> {
        if doc.objects.len() > 500_000 {
            return Err(Error::Limit("document objects"));
        }
        let dict = doc.get_dictionary(id)?;
        let user_unit = if dict.has(b"UserUnit") {
            let value = dict.get_deref(b"UserUnit", doc)?.as_f64()? as f32;
            if !value.is_finite() || value <= 0.0 {
                return Err(invalid("UserUnit"));
            }
            if value > 75_000.0 {
                return Err(Error::Limit("UserUnit"));
            }
            value
        } else {
            1.0
        };
        let mut d = dict;
        let (mut resources, mut media, mut crop, mut rotation) = (None, None, None, None);
        for _ in 0..128 {
            if d.len() > 1024 {
                return Err(Error::Limit("page dictionary"));
            }
            let get = |k: &[u8]| {
                if d.has(k) {
                    d.get_deref(k, doc).map(Some)
                } else {
                    Ok(None)
                }
            };
            if resources.is_none() {
                resources = get(b"Resources")?.map(Object::as_dict).transpose()?;
            }
            media = media.or(get(b"MediaBox")?);
            crop = crop.or(get(b"CropBox")?);
            rotation = rotation.or(get(b"Rotate")?.map(Object::as_i64).transpose()?);
            if let Some(parent) = get(b"Parent")? {
                d = parent.as_dict()?;
            } else {
                let mut bounds = media
                    .map(|o| numbers(o.as_array()?))
                    .transpose()?
                    .ok_or(invalid("missing MediaBox"))?;
                if let Some(c) = crop {
                    let [l, b, r, t] = numbers(c.as_array()?)?;
                    bounds = [
                        bounds[0].max(l),
                        bounds[1].max(b),
                        bounds[2].min(r),
                        bounds[3].min(t),
                    ];
                }
                if bounds[2] <= bounds[0] || bounds[3] <= bounds[1] {
                    return Err(invalid("empty page bounds"));
                }
                return Ok(Self {
                    doc,
                    dict,
                    bounds,
                    resources,
                    rotation: rotation.unwrap_or(0).rem_euclid(360),
                    user_unit,
                });
            }
        }
        Err(Error::Limit("page parents"))
    }
    /// Size of default user space units in multiples of 1/72 inch (default `1.0`).
    #[must_use]
    pub fn user_unit(&self) -> f32 {
        self.user_unit
    }
    /// Page dictionary.
    #[must_use]
    pub fn dict(&self) -> &'a Dictionary<'a> {
        self.dict
    }
    /// Source document.
    #[must_use]
    pub fn doc(&self) -> &'a Document<'a> {
        self.doc
    }
    /// Inherited page resources dictionary, when present.
    #[must_use]
    pub fn resources(&self) -> Option<&'a Dictionary<'a>> {
        self.resources
    }
    /// Executes content arrays as a single program.
    /// # Errors
    /// Propagates decoding and visitor errors and limits expanded form work.
    pub fn walk(
        &self,
        mut visit: impl FnMut(Context<'a>, Event<'a, '_>) -> Result<()>,
    ) -> Result<()> {
        let budget = WalkBudget::default();
        let mut allow = |_: &'a Object<'a>| Ok(true);
        self.walk_with(&budget, WalkOptions::default(), &mut allow, &mut visit)
    }
    /// Executes page content under an explicit shared budget and walk options.
    /// # Errors
    /// Propagates decoding, optional-content, and visitor errors and enforces shared limits.
    pub fn walk_with(
        &self,
        budget: &WalkBudget,
        options: WalkOptions,
        xobject_visible: &mut impl FnMut(&'a Object<'a>) -> Result<bool>,
        visit: &mut impl FnMut(Context<'a>, Event<'a, '_>) -> Result<()>,
    ) -> Result<()> {
        if !self.dict.has(b"Contents") {
            return Ok(());
        }
        let contents = self.dict.get_deref(b"Contents", self.doc)?;
        let streams = contents
            .as_array()
            .map_or_else(|_| std::slice::from_ref(contents), Vec::as_slice);
        if streams.len() > 4096 {
            return Err(Error::Limit("content streams"));
        }
        let mut bytes = Vec::new();
        for o in streams {
            let stream = self.doc.dereference(o).as_stream()?;
            budget.consume(stream)?;
            let decoded = budget.decode(stream, (8_usize << 20).saturating_sub(bytes.len()))?;
            if bytes.is_empty() {
                bytes = decoded;
            } else {
                if pdfc_core::content::needs_space(&bytes, &decoded) {
                    bytes.push(b'\n');
                }
                bytes.extend(decoded);
            }
        }
        let ctx = Context {
            doc: self.doc,
            resources: self.resources,
            matrix: Transform::IDENTITY,
        };
        budget.run(ctx, &bytes, 0, options, xobject_visible, visit)
    }
}

/// Executes a standalone content stream (such as an appearance, tiling pattern,
/// soft-mask group, or Type 3 `CharProc`) under a shared [`WalkBudget`].
/// # Errors
/// Propagates decoding, depth, optional-content, and visitor errors.
pub fn walk_stream<'a>(
    ctx: Context<'a>,
    stream: &'a Stream<'a>,
    depth: u8,
    budget: &WalkBudget,
    options: WalkOptions,
    xobject_visible: &mut impl FnMut(&'a Object<'a>) -> Result<bool>,
    visit: &mut impl FnMut(Context<'a>, Event<'a, '_>) -> Result<()>,
) -> Result<()> {
    if depth > 20 {
        return Err(Error::Limit("form nesting"));
    }
    budget.consume(stream)?;
    let decoded = budget.decode(stream, budget.bytes.get())?;
    budget.run(ctx, &decoded, depth, options, xobject_visible, visit)
}

impl WalkBudget {
    fn consume(&self, s: &Stream<'_>) -> Result<()> {
        let next = self
            .encoded
            .get()
            .checked_sub(s.content.len())
            .ok_or(Error::Limit("encoded content"))?;
        self.encoded.set(next);
        Ok(())
    }
    /// Decodes `s` under `limit`, charging the expanded-content budget for
    /// the work a failed decode may have done.
    fn decode(&self, s: &Stream<'_>, limit: usize) -> Result<Vec<u8>> {
        data(s, limit).or_else(|err| {
            let next = self
                .bytes
                .get()
                .checked_sub(failed_decode_bytes(s, limit))
                .ok_or(Error::Limit("expanded content"))?;
            self.bytes.set(next);
            Err(err)
        })
    }
    fn xobject<'a>(
        &self,
        ctx: Context<'a>,
        op: &Operation,
        depth: u8,
        options: WalkOptions,
        xobject_visible: &mut impl FnMut(&'a Object<'a>) -> Result<bool>,
        visit: &mut impl FnMut(Context<'a>, Event<'a, '_>) -> Result<()>,
    ) -> Result<()> {
        let name = op
            .operands
            .first()
            .ok_or(invalid("XObject name"))?
            .as_name()?;
        let obj = ctx
            .resource(b"XObject", name)
            .ok_or(invalid("missing XObject"))?;
        let s = obj.as_stream()?;
        let d = &s.dict;
        if d.len() > 256 {
            return Err(Error::Limit("XObject dictionary"));
        }
        if d.has(b"OC") {
            if !options.allow_optional_content {
                return Err(Error::Unsupported("optional content"));
            }
            if !xobject_visible(d.get(b"OC")?)? {
                return Ok(());
            }
        }
        match d.get(b"Subtype")?.as_name()? {
            b"Form" => {
                let forms = self
                    .forms
                    .get()
                    .checked_sub(1)
                    .ok_or(Error::Limit("form calls"))?;
                self.forms.set(forms);
                self.consume(s)?;
                let mut child = ctx;
                if d.has(b"Matrix") {
                    let m = d.get_deref(b"Matrix", ctx.doc)?;
                    child.matrix = matrix(m.as_array()?)?.then(ctx.matrix);
                }
                if d.has(b"Resources") {
                    let r = d.get_deref(b"Resources", ctx.doc)?;
                    child.resources = Some(r.as_dict()?);
                }
                if !child.matrix.is_finite() {
                    return Err(invalid("form transform"));
                }
                visit(child, Event::Begin(d))?;
                let nested = WalkOptions {
                    allow_type3_metrics: false,
                    ..options
                };
                self.run(
                    child,
                    &self.decode(s, self.bytes.get())?,
                    depth + 1,
                    nested,
                    xobject_visible,
                    visit,
                )?;
                visit(ctx, Event::End)?;
            }
            b"Image" => visit(ctx, Event::Image(s))?,
            _ => return Err(Error::Unsupported("XObject subtype")),
        }
        Ok(())
    }
    fn run<'a>(
        &self,
        ctx: Context<'a>,
        bytes: &[u8],
        depth: u8,
        options: WalkOptions,
        xobject_visible: &mut impl FnMut(&'a Object<'a>) -> Result<bool>,
        visit: &mut impl FnMut(Context<'a>, Event<'a, '_>) -> Result<()>,
    ) -> Result<()> {
        if depth > 20 {
            return Err(Error::Limit("form nesting"));
        }
        let next_bytes = self
            .bytes
            .get()
            .checked_sub(bytes.len())
            .ok_or(Error::Limit("expanded content"))?;
        self.bytes.set(next_bytes);
        let mut state = State {
            ctx,
            stack: Vec::with_capacity(16),
        };
        if let Some(program) = flat::parse(bytes, self.ops.get(), self.objects.get()) {
            self.objects.set(self.objects.get() - program.objects);
            self.ops.set(self.ops.get() - program.len());
            self.run_flat(&mut state, &program, depth, options, xobject_visible, visit)?;
        } else {
            let mut objects = self.objects.get();
            let ops = parse_program(
                bytes,
                &ContentLimits {
                    max_operations: self.ops.get(),
                    max_nesting: 24,
                    max_operands: 256,
                },
                &mut objects,
            )?;
            self.objects.set(objects);
            let next_ops = self
                .ops
                .get()
                .checked_sub(ops.len())
                .ok_or(Error::Limit("expanded operators"))?;
            self.ops.set(next_ops);
            for op in &ops {
                check_operator(op, options)?;
                self.dispatch(&mut state, op, depth, options, xobject_visible, visit)?;
                state.check_matrix()?;
            }
        }
        for m in state.stack.into_iter().rev() {
            state.ctx.matrix = m;
            visit(state.ctx, Event::Restore)?;
        }
        Ok(())
    }

    /// Executes a recognized flat program with the same events and errors,
    /// in the same order, as [`Self::dispatch`] over the parsed operations.
    fn run_flat<'a>(
        &self,
        state: &mut State<'a>,
        program: &flat::Program<'_>,
        depth: u8,
        options: WalkOptions,
        xobject_visible: &mut impl FnMut(&'a Object<'a>) -> Result<bool>,
        visit: &mut impl FnMut(Context<'a>, Event<'a, '_>) -> Result<()>,
    ) -> Result<()> {
        let mut operations = flat::Operations::default();
        // The incoming matrix is checked after the first command. After
        // that only `cm` changes it: `Q` restores matrices that were
        // current, and therefore checked, when `q` saved them.
        let mut checked = false;
        for (command, numbers) in program.iter() {
            check_arity(command.operator, command.operands(), options)?;
            match command.operator {
                ops::SAVE => state.save(visit)?,
                ops::RESTORE => state.restore(visit)?,
                ops::CONCAT if command.is_numeric() => {
                    let m = flat::matrix(numbers).ok_or(invalid("operator arity"))?;
                    state.ctx.matrix = m.then(state.ctx.matrix);
                    checked = false;
                }
                ops::CONCAT | ops::XOBJECT => {
                    let op = operations.load(program, command, numbers);
                    self.dispatch(state, op, depth, options, xobject_visible, visit)?;
                    checked &= command.operator != ops::CONCAT;
                }
                _ => visit(
                    state.ctx,
                    Event::Op(operations.load(program, command, numbers)),
                )?,
            }
            if !checked {
                state.check_matrix()?;
                checked = true;
            }
        }
        Ok(())
    }

    /// Applies one operation whose operands have been checked.
    fn dispatch<'a>(
        &self,
        state: &mut State<'a>,
        op: &Operation,
        depth: u8,
        options: WalkOptions,
        xobject_visible: &mut impl FnMut(&'a Object<'a>) -> Result<bool>,
        visit: &mut impl FnMut(Context<'a>, Event<'a, '_>) -> Result<()>,
    ) -> Result<()> {
        match op.operator.as_slice() {
            b"q" => state.save(visit),
            b"Q" => state.restore(visit),
            b"cm" => {
                state.ctx.matrix = matrix(&op.operands)?.then(state.ctx.matrix);
                Ok(())
            }
            b"Do" => self.xobject(state.ctx, op, depth, options, xobject_visible, visit),
            _ => visit(state.ctx, Event::Op(op)),
        }
    }
}

/// Current context and saved matrices of one content program.
struct State<'a> {
    ctx: Context<'a>,
    stack: Vec<Transform>,
}

impl<'a> State<'a> {
    /// Most saved graphics states in one program.
    const STACK_DEPTH_MAX: usize = 128;

    fn save(
        &mut self,
        visit: &mut impl FnMut(Context<'a>, Event<'a, '_>) -> Result<()>,
    ) -> Result<()> {
        if self.stack.len() >= Self::STACK_DEPTH_MAX {
            return Err(Error::Limit("graphics stack"));
        }
        self.stack.push(self.ctx.matrix);
        visit(self.ctx, Event::Save)
    }

    fn restore(
        &mut self,
        visit: &mut impl FnMut(Context<'a>, Event<'a, '_>) -> Result<()>,
    ) -> Result<()> {
        self.ctx.matrix = self.stack.pop().ok_or(invalid("unmatched Q"))?;
        visit(self.ctx, Event::Restore)
    }

    fn check_matrix(&self) -> Result<()> {
        if self.ctx.matrix.is_finite() {
            Ok(())
        } else {
            Err(invalid("matrix overflow"))
        }
    }
}

fn check_operator(op: &Operation, options: WalkOptions) -> Result<()> {
    if op
        .operands
        .iter()
        .any(|o| matches!(o, Object::Real(n) if !(*n as f32).is_finite()))
    {
        return Err(invalid("operand overflow"));
    }
    check_arity(ops::code(&op.operator), op.operands.len(), options)
}

/// Rejects unknown operators, Type 3 metrics outside glyph descriptions and
/// operand counts that differ from the operator's.
fn check_arity(code: u8, operands: usize, options: WalkOptions) -> Result<()> {
    let n = match ops::arity(code) {
        Some(ops::Arity::Fixed(n)) => n,
        Some(ops::Arity::Type3(n)) if options.allow_type3_metrics => n,
        Some(ops::Arity::Any) => return Ok(()),
        Some(ops::Arity::Type3(_)) | None => {
            return Err(Error::Unsupported("content operator"));
        }
    };
    if operands != usize::from(n) {
        return Err(invalid("operator arity"));
    }
    Ok(())
}
