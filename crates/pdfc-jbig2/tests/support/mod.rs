//! A plain T.88 encoder, written from the encoding flow charts and the
//! template figures, for streams that tests build in code.

#![allow(dead_code, unreachable_pub)]

/// Annex E: estimate, next state after the more and the less probable symbol,
/// and whether the latter switches the sense.
#[rustfmt::skip]
const STATES: [(u32, u8, u8, bool); 47] = [
    (0x5601, 1, 1, true), (0x3401, 2, 6, false), (0x1801, 3, 9, false), (0x0ac1, 4, 12, false),
    (0x0521, 5, 29, false), (0x0221, 38, 33, false), (0x5601, 7, 6, true), (0x5401, 8, 14, false),
    (0x4801, 9, 14, false), (0x3801, 10, 14, false), (0x3001, 11, 17, false),
    (0x2401, 12, 18, false), (0x1c01, 13, 20, false), (0x1601, 29, 21, false),
    (0x5601, 15, 14, true), (0x5401, 16, 14, false), (0x5101, 17, 15, false),
    (0x4801, 18, 16, false), (0x3801, 19, 17, false), (0x3401, 20, 18, false),
    (0x3001, 21, 19, false), (0x2801, 22, 19, false), (0x2401, 23, 20, false),
    (0x2201, 24, 21, false), (0x1c01, 25, 22, false), (0x1801, 26, 23, false),
    (0x1601, 27, 24, false), (0x1401, 28, 25, false), (0x1201, 29, 26, false),
    (0x1101, 30, 27, false), (0x0ac1, 31, 28, false), (0x09c1, 32, 29, false),
    (0x08a1, 33, 30, false), (0x0521, 34, 31, false), (0x0441, 35, 32, false),
    (0x02a1, 36, 33, false), (0x0221, 37, 34, false), (0x0141, 38, 35, false),
    (0x0111, 39, 36, false), (0x0085, 40, 37, false), (0x0049, 41, 38, false),
    (0x0025, 42, 39, false), (0x0015, 43, 40, false), (0x0009, 44, 41, false),
    (0x0005, 45, 42, false), (0x0001, 45, 43, false), (0x5601, 46, 46, false),
];

/// State index and more probable symbol of a context.
type Context = (u8, bool);

/// MQ encoder (§E.2).
pub struct Encoder {
    a: u32,
    c: u32,
    ct: u32,
    /// Starts with a byte that is not part of the output.
    out: Vec<u8>,
}

impl Encoder {
    pub fn new() -> Self {
        Self {
            a: 0x8000,
            c: 0,
            ct: 12,
            out: vec![0],
        }
    }

    pub fn bit(&mut self, context: &mut Context, bit: bool) {
        let (estimate, after_mps, after_lps, switch) = STATES[context.0 as usize];
        self.a -= estimate;
        if bit == context.1 {
            if self.a & 0x8000 != 0 {
                self.c += estimate;
                return;
            }
            if self.a < estimate {
                self.a = estimate;
            } else {
                self.c += estimate;
            }
            context.0 = after_mps;
        } else {
            if self.a < estimate {
                self.c += estimate;
            } else {
                self.a = estimate;
            }
            context.1 ^= switch;
            context.0 = after_lps;
        }
        while self.a & 0x8000 == 0 {
            self.a <<= 1;
            self.c <<= 1;
            self.ct -= 1;
            if self.ct == 0 {
                self.byte_out();
            }
        }
    }

    fn byte_out(&mut self) {
        let last = self.out.len() - 1;
        if self.out[last] != 0xff && self.c >= 0x800_0000 {
            self.out[last] += 1;
            self.c &= 0x7ff_ffff;
        }
        if self.out[last] == 0xff {
            self.out.push((self.c >> 20) as u8);
            self.c &= 0xf_ffff;
            self.ct = 7;
        } else {
            self.out.push((self.c >> 19) as u8);
            self.c &= 0x7_ffff;
            self.ct = 8;
        }
    }

    /// Flushes the coder and ends with the marker 0xffac.
    pub fn finish(mut self) -> Vec<u8> {
        let limit = self.c + self.a;
        self.c |= 0xffff;
        if self.c >= limit {
            self.c -= 0x8000;
        }
        self.c <<= self.ct;
        self.byte_out();
        self.c <<= self.ct;
        self.byte_out();
        if self.out.last() == Some(&0xff) {
            self.out.pop();
        }
        self.out.extend([0xff, 0xac]);
        self.out.split_off(1)
    }
}

/// Contexts of an integer encoding procedure (Annex A).
pub struct Integer(Vec<Context>);

impl Integer {
    pub fn new() -> Self {
        Self(vec![(0, false); 512])
    }

    /// Codes a value, or the out-of-band value.
    pub fn write(&mut self, e: &mut Encoder, value: Option<i64>) {
        let magnitude = value.map_or(0, i64::unsigned_abs);
        let negative = value.is_none_or(|v| v < 0);
        let mut bits = vec![negative];
        let classes = [(2, 0), (4, 4), (6, 20), (8, 84), (12, 340), (32, 4436_u64)];
        let class = classes.iter().rposition(|&(_, base)| magnitude >= base);
        let class = class.unwrap_or(0);
        bits.extend(std::iter::repeat_n(true, class));
        if class < 5 {
            bits.push(false);
        }
        let (count, base) = classes[class];
        for i in (0..count).rev() {
            bits.push((magnitude - base) >> i & 1 != 0);
        }
        let mut prev = 1_usize;
        for bit in bits {
            e.bit(&mut self.0[prev], bit);
            prev = if prev < 256 {
                prev << 1 | usize::from(bit)
            } else {
                (prev << 1 | usize::from(bit)) & 511 | 256
            };
        }
    }
}

/// Codes a symbol number.
pub fn write_id(e: &mut Encoder, contexts: &mut [Context], length: u32, id: usize) {
    let mut prev = 1;
    for i in (0..length).rev() {
        let bit = id >> i & 1;
        e.bit(&mut contexts[prev], bit != 0);
        prev = prev * 2 + bit;
    }
}

pub fn contexts() -> Vec<Context> {
    vec![(0, false); 1 << 16]
}

/// A picture with one byte per pixel, one for black.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: i64,
    pub height: i64,
    pub pixels: Vec<u8>,
}

impl Picture {
    pub fn new(width: i64, height: i64, f: impl Fn(i64, i64) -> bool) -> Self {
        let pixels = (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .map(|(x, y)| u8::from(f(x, y)))
            .collect();
        Self {
            width,
            height,
            pixels,
        }
    }

    /// The pixel, white outside of the picture.
    pub fn at(&self, x: i64, y: i64) -> u8 {
        if (0..self.width).contains(&x) && (0..self.height).contains(&y) {
            self.pixels[(y * self.width + x) as usize]
        } else {
            0
        }
    }

    /// PDF samples: white is one, rows are zero padded.
    pub fn samples(&self) -> Vec<u8> {
        self.pack(1)
    }

    /// Packed rows with black set.
    pub fn packed(&self) -> Vec<u8> {
        self.pack(0)
    }

    fn pack(&self, invert: u8) -> Vec<u8> {
        let mut out = Vec::new();
        for row in self.pixels.chunks(self.width as usize) {
            for bits in row.chunks(8) {
                out.push(
                    (0..)
                        .zip(bits)
                        .fold(0, |b, (i, p)| b | (p ^ invert) << (7 - i)),
                );
            }
        }
        out
    }

    /// Combines `other` at a position with a region operator.
    pub fn draw(&mut self, other: &Self, x: i64, y: i64, operator: u8) {
        for j in 0..other.height {
            for i in 0..other.width {
                let (to_x, to_y) = (x + i, y + j);
                if (0..self.width).contains(&to_x) && (0..self.height).contains(&to_y) {
                    let old = &mut self.pixels[(to_y * self.width + to_x) as usize];
                    let new = other.at(i, j);
                    *old = match operator {
                        0 => *old | new,
                        1 => *old & new,
                        2 => *old ^ new,
                        3 => u8::from(*old == new),
                        _ => new,
                    };
                }
            }
        }
    }
}

type Positions = Vec<(i64, i64)>;

/// Context pixels of the generic templates (figures 3 to 6), from the least
/// significant bit up, with the adaptive ones replaced by `at`.
fn generic_pixels(template: u8, at: &[(i8, i8)]) -> (Positions, usize) {
    let runs: &[(i64, i64, i64)] = match template {
        0 => &[(-1, 0, 4), (3, -1, 7), (2, -2, 5)],
        1 => &[(-1, 0, 3), (3, -1, 6), (2, -2, 4)],
        2 => &[(-1, 0, 2), (2, -1, 5), (1, -2, 3)],
        _ => &[(-1, 0, 4), (2, -1, 6)],
    };
    let mut pixels: Positions = runs
        .iter()
        .flat_map(|&(x, y, count)| (0..count).map(move |i| (x - i, y)))
        .collect();
    let nominal: &[(i64, i64)] = match (template, at.len()) {
        (0, 4) => &[(3, -1), (-3, -1), (2, -2), (-2, -2)],
        (0, _) => &EXTENDED,
        (1, _) => &[(3, -1)],
        _ => &[(2, -1)],
    };
    let typical = [0x9b25, 0x0795, 0x00e5, 0x0195][template as usize];
    let original = pixels.clone();
    for (&(x, y), from) in at.iter().zip(nominal) {
        for (pixel, old) in pixels.iter_mut().zip(&original) {
            if old == from {
                *pixel = (x.into(), y.into());
            }
        }
    }
    (pixels, typical)
}

/// Nominal adaptive pixels of the extended template 0.
pub const EXTENDED: [(i64, i64); 12] = [
    (-2, 0),
    (0, -2),
    (-2, -1),
    (-1, -2),
    (1, -2),
    (2, -1),
    (-3, 0),
    (-4, 0),
    (2, -2),
    (3, -1),
    (-2, -2),
    (-3, -1),
];

/// Nominal adaptive pixels of a template.
pub fn nominal(template: u8) -> &'static [(i8, i8)] {
    match template {
        0 => &[(3, -1), (-3, -1), (2, -2), (-2, -2)],
        1 => &[(3, -1)],
        _ => &[(2, -1)],
    }
}

/// Codes a bitmap (§6.2).
pub fn write_generic(
    e: &mut Encoder,
    contexts: &mut [Context],
    picture: &Picture,
    (template, at): (u8, &[(i8, i8)]),
    typical: bool,
    skip: Option<&Picture>,
) {
    let (pixels, typical_context) = generic_pixels(template, at);
    let mut last = false;
    for y in 0..picture.height {
        if typical {
            let same = (0..picture.width).all(|x| picture.at(x, y) == picture.at(x, y - 1));
            e.bit(&mut contexts[typical_context], same != last);
            last = same;
            if same {
                continue;
            }
        }
        for x in 0..picture.width {
            if skip.is_some_and(|skip| skip.at(x, y) != 0) {
                assert_eq!(picture.at(x, y), 0);
                continue;
            }
            let context = pixels
                .iter()
                .enumerate()
                .map(|(i, &(dx, dy))| usize::from(picture.at(x + dx, y + dy)) << i)
                .sum::<usize>();
            e.bit(&mut contexts[context], picture.at(x, y) != 0);
        }
    }
}

/// Codes a bitmap by its difference from a reference (§6.3), whose origin
/// lies at `offset`.
pub fn write_refinement(
    e: &mut Encoder,
    contexts: &mut [Context],
    picture: &Picture,
    reference: &Picture,
    offset: (i64, i64),
    (small, at): (bool, [(i8, i8); 2]),
    typical: bool,
) {
    let mut current = [(-1, 0), (1, -1), (0, -1), (-1, -1)];
    let mut base = if small {
        vec![(1, 1), (0, 1), (1, 0), (0, 0), (-1, 0), (0, -1)]
    } else {
        current[3] = (at[0].0.into(), at[0].1.into());
        let mut base: Vec<(i64, i64)> = (-1..=1)
            .rev()
            .flat_map(|y| (-1..=1).rev().map(move |x| (x, y)))
            .collect();
        base[8] = (at[1].0.into(), at[1].1.into());
        base
    };
    base.truncate(9);
    let from = |x: i64, y: i64| reference.at(x - offset.0, y - offset.1);
    let mut last = false;
    for y in 0..picture.height {
        let uniform = |x: i64| {
            let mut around = (-1..=1).flat_map(|j| (-1..=1).map(move |i| (i, j)));
            around
                .all(|(i, j)| from(x + i, y + j) == from(x, y))
                .then(|| from(x, y))
        };
        let mut skipping = false;
        if typical {
            skipping = (0..picture.width)
                .all(|x| uniform(x).is_none_or(|value| value == picture.at(x, y)));
            let context = if small { 0x80 } else { 0x100 };
            e.bit(&mut contexts[context], skipping != last);
            last = skipping;
        }
        for x in 0..picture.width {
            if skipping && uniform(x).is_some() {
                continue;
            }
            let bits = (current.iter())
                .map(|&(dx, dy)| picture.at(x + dx, y + dy))
                .chain(base.iter().map(|&(dx, dy)| from(x + dx, y + dy)));
            let context = bits
                .enumerate()
                .map(|(i, bit)| usize::from(bit) << i)
                .sum::<usize>();
            e.bit(&mut contexts[context], picture.at(x, y) != 0);
        }
    }
}

/// Bit string for Huffman coded data.
#[derive(Default)]
pub struct BitString(String);

impl BitString {
    /// Appends a code given as text.
    pub fn code(&mut self, code: &str) -> &mut Self {
        self.0.push_str(code);
        self
    }

    pub fn number(&mut self, value: u32, bits: usize) -> &mut Self {
        for i in (0..bits).rev() {
            self.0.push(if value >> i & 1 != 0 { '1' } else { '0' });
        }
        self
    }

    pub fn align(&mut self) -> &mut Self {
        while !self.0.len().is_multiple_of(8) {
            self.0.push('0');
        }
        self
    }

    pub fn bytes(&mut self, bytes: &[u8]) -> &mut Self {
        self.align();
        for &byte in bytes {
            self.number(byte.into(), 8);
        }
        self
    }

    pub fn finish(&mut self) -> Vec<u8> {
        self.align();
        self.0
            .as_bytes()
            .chunks(8)
            .map(|bits| bits.iter().fold(0, |byte, &bit| byte << 1 | (bit & 1)))
            .collect()
    }
}

/// Appends a segment that refers to `references`.
pub fn segment(out: &mut Vec<u8>, number: u32, kind: u8, references: &[u32], body: &[u8]) {
    segment_header(out, number, kind, references, body.len() as u32);
    out.extend(body);
}

pub fn segment_header(out: &mut Vec<u8>, number: u32, kind: u8, references: &[u32], length: u32) {
    out.extend(number.to_be_bytes());
    out.push(kind);
    if references.len() < 5 {
        out.push((references.len() << 5) as u8);
    } else {
        out.extend((7 << 29 | references.len() as u32).to_be_bytes());
        out.extend(vec![0; (references.len() + 1).div_ceil(8)]);
    }
    for reference in references {
        match number {
            0..=256 => out.push(*reference as u8),
            257..=65536 => out.extend((*reference as u16).to_be_bytes()),
            _ => out.extend(reference.to_be_bytes()),
        }
    }
    out.push(1);
    out.extend(length.to_be_bytes());
}

/// Appends a page information segment.
pub fn page(out: &mut Vec<u8>, width: u32, height: u32, flags: u8) {
    let mut body = Vec::from(width.to_be_bytes());
    body.extend(height.to_be_bytes());
    body.extend([0; 8]);
    body.extend([flags, 0, 0]);
    segment(out, 0, 48, &[], &body);
}

/// The region segment information field.
pub fn placement(width: u32, height: u32, x: u32, y: u32, operator: u8) -> Vec<u8> {
    let mut body: Vec<u8> = [width, height, x, y]
        .into_iter()
        .flat_map(u32::to_be_bytes)
        .collect();
    body.push(operator);
    body
}

/// The bytes of adaptive pixels.
pub fn adaptive(at: &[(i8, i8)]) -> Vec<u8> {
    at.iter().flat_map(|&(x, y)| [x as u8, y as u8]).collect()
}

/// Body of an arithmetic coded generic region after its placement.
pub fn generic_body(picture: &Picture, template: u8, at: &[(i8, i8)], typical: bool) -> Vec<u8> {
    let extended = u8::from(at.len() == 12) << 4;
    let mut body = vec![template << 1 | u8::from(typical) << 3 | extended];
    body.extend(adaptive(at));
    let mut e = Encoder::new();
    write_generic(
        &mut e,
        &mut contexts(),
        picture,
        (template, at),
        typical,
        None,
    );
    body.extend(e.finish());
    body
}

/// Refinement of a symbol instance: the result and the coded offset.
#[derive(Clone)]
pub struct Refined {
    pub picture: Picture,
    pub dx: i64,
    pub dy: i64,
}

/// A symbol whose top left pixel lies at `x`, `y`.
#[derive(Clone)]
pub struct Instance {
    pub id: usize,
    pub x: i64,
    pub y: i64,
    pub refined: Option<Refined>,
}

impl Instance {
    pub fn plain(id: usize, x: i64, y: i64) -> Self {
        Self {
            id,
            x,
            y,
            refined: None,
        }
    }
}

/// Options of a text region as in the flags of its segment.
#[derive(Clone, Copy, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct TextFlags {
    pub refine: bool,
    pub strip_bits: u16,
    pub corner: u16,
    pub transposed: bool,
    pub operator: u16,
    pub black: bool,
    pub spacing: i16,
    pub small: bool,
}

impl TextFlags {
    pub fn bits(self) -> u16 {
        u16::from(self.refine) << 1
            | self.strip_bits << 2
            | self.corner << 4
            | u16::from(self.transposed) << 6
            | self.operator << 7
            | u16::from(self.black) << 9
            | (self.spacing as u16 & 31) << 10
            | u16::from(self.small) << 15
    }
}

/// The values of a text region in coding order.
pub enum Value<'a> {
    Strip(i64),
    First(i64),
    Distance(Option<i64>),
    Within(i64),
    Symbol(usize),
    IsRefined(bool),
    /// Base symbol and refinement.
    Refined(&'a Picture, &'a Refined),
}

/// Lists the values of a text region (§6.4.5).
pub fn text_values(
    symbols: &[Picture],
    instances: &[Instance],
    flags: TextFlags,
    mut write: impl FnMut(Value<'_>),
) {
    let bottom = flags.corner & 1 == 0;
    let right = flags.corner & 2 != 0;
    let scale = 1_i64 << flags.strip_bits;
    let placed: Vec<_> = instances
        .iter()
        .map(|instance| {
            let picture = (instance.refined.as_ref()).map_or(&symbols[instance.id], |r| &r.picture);
            let (width, height) = (picture.width - 1, picture.height - 1);
            let right = instance.x + if right { width } else { 0 };
            let bottom = instance.y + if bottom { height } else { 0 };
            if flags.transposed {
                (right, instance.y, height, instance)
            } else {
                (bottom, instance.x, width, instance)
            }
        })
        .collect();
    // Overlaps depend on the order, so callers list instances in it.
    let strips = placed.chunk_by(|a, b| a.0.div_euclid(scale) == b.0.div_euclid(scale));
    write(Value::Strip(0));
    let mut last_strip = 0;
    let mut first = 0;
    for strip in strips {
        let number = strip[0].0.div_euclid(scale);
        write(Value::Strip(number - last_strip));
        last_strip = number;
        let mut end = None;
        for &(across, along, extent, instance) in strip {
            match end {
                None => {
                    write(Value::First(along - first));
                    first = along;
                }
                Some(end) => write(Value::Distance(Some(
                    along - end - i64::from(flags.spacing),
                ))),
            }
            if flags.strip_bits > 0 {
                write(Value::Within(across.rem_euclid(scale)));
            }
            write(Value::Symbol(instance.id));
            if flags.refine {
                write(Value::IsRefined(instance.refined.is_some()));
                if let Some(refined) = &instance.refined {
                    write(Value::Refined(&symbols[instance.id], refined));
                }
            }
            end = Some(along + extent);
        }
        write(Value::Distance(None));
    }
}

/// Integer and symbol contexts of a text region.
pub struct TextContexts {
    integers: [Integer; 9],
    ids: Vec<Context>,
    id_bits: u32,
}

impl TextContexts {
    pub fn new(symbols: usize) -> Self {
        Self {
            integers: std::array::from_fn(|_| Integer::new()),
            ids: contexts(),
            id_bits: symbols.next_power_of_two().trailing_zeros(),
        }
    }
}

/// Bits of the refinement template used by all tests of refined symbols.
pub type RefinementModel = (bool, [(i8, i8); 2]);

/// Offsets between the origin of a refined symbol and that of its base.
fn refined_offset(base: &Picture, refined: &Refined) -> (i64, i64) {
    (
        ((refined.picture.width - base.width) >> 1) + refined.dx,
        ((refined.picture.height - base.height) >> 1) + refined.dy,
    )
}

/// Codes a text region arithmetically.
pub fn write_text(
    e: &mut Encoder,
    text: &mut TextContexts,
    refinement: &mut [Context],
    symbols: &[Picture],
    instances: &[Instance],
    flags: TextFlags,
    model: RefinementModel,
) {
    let TextContexts {
        integers,
        ids,
        id_bits,
    } = text;
    text_values(symbols, instances, flags, |value| match value {
        Value::Strip(value) => integers[0].write(e, Some(value)),
        Value::First(value) => integers[1].write(e, Some(value)),
        Value::Distance(value) => integers[2].write(e, value),
        Value::Within(value) => integers[3].write(e, Some(value)),
        Value::Symbol(id) => write_id(e, ids, *id_bits, id),
        Value::IsRefined(refined) => integers[4].write(e, Some(refined.into())),
        Value::Refined(base, refined) => {
            integers[5].write(e, Some(refined.picture.width - base.width));
            integers[6].write(e, Some(refined.picture.height - base.height));
            integers[7].write(e, Some(refined.dx));
            integers[8].write(e, Some(refined.dy));
            let offset = refined_offset(base, refined);
            write_refinement(e, refinement, &refined.picture, base, offset, model, false);
        }
    });
}

/// Body of an arithmetic coded text region after its placement.
pub fn text_body(
    symbols: &[Picture],
    instances: &[Instance],
    flags: TextFlags,
    model: RefinementModel,
) -> Vec<u8> {
    let mut body = Vec::from(flags.bits().to_be_bytes());
    if flags.refine && !model.0 {
        body.extend(adaptive(&model.1));
    }
    body.extend((instances.len() as u32).to_be_bytes());
    let mut e = Encoder::new();
    let mut text = TextContexts::new(symbols.len());
    write_text(
        &mut e,
        &mut text,
        &mut contexts(),
        symbols,
        instances,
        flags,
        model,
    );
    body.extend(e.finish());
    body
}

/// How a new symbol of a dictionary is coded.
#[derive(Clone)]
pub enum Symbol {
    Direct(Picture),
    /// Refines the symbol with this number.
    Refined(usize, Refined),
    /// Drawn from instances.
    Aggregate(Picture, Vec<Instance>),
}

impl Symbol {
    pub fn picture(&self) -> &Picture {
        match self {
            Self::Direct(picture) | Self::Aggregate(picture, _) => picture,
            Self::Refined(_, refined) => &refined.picture,
        }
    }
}

/// Generic and refinement contexts that dictionaries can pass on.
pub struct DictionaryContexts {
    pub generic: Vec<Context>,
    pub refinement: Vec<Context>,
}

impl DictionaryContexts {
    pub fn new() -> Self {
        Self {
            generic: contexts(),
            refinement: contexts(),
        }
    }
}

/// Runs of symbols that are alternately dropped and exported.
pub fn export_runs(exported: &[bool]) -> Vec<i64> {
    let mut runs = vec![0];
    let mut current = false;
    for &export in exported {
        if export != current {
            current = export;
            runs.push(0);
        }
        *runs.last_mut().unwrap_or(&mut 0) += 1;
    }
    runs
}

/// Body of an arithmetic coded symbol dictionary. `flags` adds the context
/// bits 8 and 9. `exported` has one entry for every input and new symbol.
pub fn dictionary_body(
    inputs: &[Picture],
    new: &[Symbol],
    exported: &[bool],
    template: u8,
    aggregate: Option<RefinementModel>,
    flags: u16,
    contexts: &mut DictionaryContexts,
) -> Vec<u8> {
    let small = aggregate.is_some_and(|(small, _)| small);
    let flags = flags
        | u16::from(aggregate.is_some()) << 1
        | u16::from(template) << 10
        | u16::from(small) << 12;
    let mut body = Vec::from(flags.to_be_bytes());
    body.extend(adaptive(nominal(template)));
    if let Some((false, at)) = aggregate {
        body.extend(adaptive(&at));
    }
    let count = exported.iter().filter(|&&export| export).count() as u32;
    body.extend(count.to_be_bytes());
    body.extend((new.len() as u32).to_be_bytes());
    let mut e = Encoder::new();
    let mut heights = Integer::new();
    let mut widths = Integer::new();
    let mut counts = Integer::new();
    let mut symbols = inputs.to_vec();
    let mut text = TextContexts::new(inputs.len() + new.len());
    let mut last_height = 0;
    let classes = new.chunk_by(|a, b| a.picture().height == b.picture().height);
    for class in classes {
        let height = class[0].picture().height;
        heights.write(&mut e, Some(height - last_height));
        last_height = height;
        let mut last_width = 0;
        for symbol in class {
            let picture = symbol.picture();
            widths.write(&mut e, Some(picture.width - last_width));
            last_width = picture.width;
            let model = aggregate.unwrap_or_default();
            match symbol {
                Symbol::Direct(picture) => write_generic(
                    &mut e,
                    &mut contexts.generic,
                    picture,
                    (template, nominal(template)),
                    false,
                    None,
                ),
                Symbol::Refined(id, refined) => {
                    counts.write(&mut e, Some(1));
                    write_id(&mut e, &mut text.ids, text.id_bits, *id);
                    text.integers[7].write(&mut e, Some(refined.dx));
                    text.integers[8].write(&mut e, Some(refined.dy));
                    write_refinement(
                        &mut e,
                        &mut contexts.refinement,
                        picture,
                        &symbols[*id],
                        (refined.dx, refined.dy),
                        model,
                        false,
                    );
                }
                Symbol::Aggregate(_, instances) => {
                    counts.write(&mut e, Some(instances.len() as i64));
                    let flags = TextFlags {
                        refine: true,
                        corner: 1,
                        ..TextFlags::default()
                    };
                    write_text(
                        &mut e,
                        &mut text,
                        &mut contexts.refinement,
                        &symbols,
                        instances,
                        flags,
                        model,
                    );
                }
            }
            symbols.push(picture.clone());
        }
        widths.write(&mut e, None);
    }
    let mut runs = Integer::new();
    for run in export_runs(exported) {
        runs.write(&mut e, Some(run));
    }
    body.extend(e.finish());
    body
}
