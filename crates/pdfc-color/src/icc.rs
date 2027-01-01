use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

mod black;
mod bytelut;

use crate::{
    BRADFORD_D50_TO_D65, D50_ICC, Error, XYZ_TO_LINEAR_SRGB, lab_to_xyz, mat3_mul, mat3_vec, srgb,
};
use Error::{Limit, Malformed, Unsupported};

/// Maximum decoded ICC profile length, including the header.
pub const MAX_PROFILE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum total nodes in an ICC CLUT grid across all input dimensions.
pub const MAX_CLUT_NODES: usize = 524_288;
/// Maximum entries per 1D input or output table in `mft2` (`lut16Type`) tags.
pub const MAX_LUT_ENTRIES: usize = 4096;
/// Maximum samples in a single ICC `curv` tag.
pub const MAX_CURVE_SAMPLES: usize = 65_536;
const MAX_TAGS: usize = 256;
const MAX_SAMPLES: usize = MAX_CURVE_SAMPLES;
// The 1e-10 near-singularity threshold in 48-bit fractional units.
const MIN_DETERMINANT: i128 = (1_u64 << 48).div_ceil(10_000_000_000) as i128;

type Triple = [f64; 3];
type Matrix = [Triple; 3];

/// Relative-colorimetric RGB matrix transform with three tone curves.
/// Colorants are already in D50 PCS coordinates, including any profile adaptation.
pub struct IccRgb {
    curves: [Curve; 3],
    columns: Matrix,
    hits: AtomicUsize,
    samples: OnceLock<Option<Box<[Channel; 3]>>>,
    exact: OnceLock<Option<ExactLevels>>,
}

impl Clone for IccRgb {
    fn clone(&self) -> Self {
        let mut transform = Self::new(self.curves.clone(), self.columns);
        if matches!(self.samples.get(), Some(None)) {
            transform.disable_cache();
        }
        transform
    }
}

#[allow(
    clippy::missing_fields_in_debug,
    reason = "Keep debug output independent of cache state"
)]
impl std::fmt::Debug for IccRgb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IccRgb")
            .field("curves", &self.curves)
            .field("columns", &self.columns)
            .finish()
    }
}

impl IccRgb {
    fn new(curves: [Curve; 3], columns: Matrix) -> Self {
        Self {
            curves,
            columns,
            hits: AtomicUsize::new(0),
            samples: OnceLock::new(),
            exact: OnceLock::new(),
        }
    }

    /// Drops the optional byte-grid table and permanently disables it for
    /// this transform and its clones. Conversion uses the continuous path.
    pub fn disable_cache(&mut self) {
        self.samples = OnceLock::from(None);
        self.exact = OnceLock::from(None);
    }

    /// Returns the heap bytes reserved for this transform's byte-grid table,
    /// plus the exact-path table once a batch conversion has needed it.
    #[must_use]
    pub fn cache_bytes(&self) -> usize {
        let grid = match self.samples.get() {
            Some(Some(_)) => size_of::<[Channel; 3]>(),
            _ => 0,
        };
        let exact = match self.exact.get() {
            Some(Some(_)) => size_of::<[[f64; 256]; 3]>(),
            _ => 0,
        };
        grid + exact
    }

    /// Reads a complete v2 or v4 display or input profile with XYZ PCS.
    ///
    /// # Errors
    /// Rejects malformed directories, invalid matrices and curves, unsupported
    /// transforms, and profiles exceeding 4 MiB, 256 tags or 65,536 samples per curve.
    pub fn parse(profile: &[u8]) -> Result<Self, Error> {
        let tags = directory(profile)?;
        let tag = |key: &[u8; 4]| {
            tags.iter()
                .find(|t| t.key == key)
                .map(|t| t.data)
                .ok_or(Malformed)
        };
        let white = xyz(tag(b"wtpt")?)?;
        if white.iter().any(|v| *v <= 0) {
            return Err(Malformed);
        }
        let columns = [
            xyz(tag(b"rXYZ")?)?,
            xyz(tag(b"gXYZ")?)?,
            xyz(tag(b"bXYZ")?)?,
        ];
        // Six products of three signed 32-bit coefficients fit in i128.
        // Keep all 48 fractional bits until after the cancellation check.
        let [r, g, b] = columns.map(|column| column.map(i128::from));
        let determinant = r[0] * (g[1] * b[2] - g[2] * b[1]) - g[0] * (r[1] * b[2] - r[2] * b[1])
            + b[0] * (r[1] * g[2] - r[2] * g[1]);
        if determinant.abs() < MIN_DETERMINANT || (0..3).any(|i| r[i] + g[i] + b[i] <= 0) {
            return Err(Malformed);
        }
        let curve = |key| Curve::parse(tag(key)?, profile[8]);
        let curves = [curve(b"rTRC")?, curve(b"gTRC")?, curve(b"bTRC")?];
        let columns = columns.map(|column| to_linear_rgb(column.map(|v| f64::from(v) / 65536.)));
        Ok(Self::new(curves, columns))
    }

    /// Clips decoded components to the unit interval and returns straight sRGB.
    ///
    /// # Errors
    /// Rejects nonfinite components.
    #[inline]
    pub fn rgb(&self, components: [f32; 3]) -> Result<[u8; 3], Error> {
        if let Some(pixel) = self.grid_pixel(components) {
            return Ok(pixel);
        }
        self.continuous(components)
    }

    /// Converts packed 8-bit RGB pixels to straight sRGB, three bytes per pixel.
    /// Each pixel gives the same result as [`Self::rgb`] on `byte / 255` components.
    ///
    /// # Errors
    /// Rejects buffers whose lengths differ or are not a multiple of three.
    pub fn convert_u8(&self, src: &[u8], dst: &mut [u8]) -> Result<(), Error> {
        if src.len() != dst.len() || !src.len().is_multiple_of(3) {
            return Err(Malformed);
        }
        let table = match self.samples.get() {
            Some(cached) => cached.as_deref(),
            None if src.len() / 3 < 256 => {
                for (&[r, g, b], d) in src
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .zip(dst.as_chunks_mut::<3>().0)
                {
                    *d = self.rgb([
                        NORMALIZED[usize::from(r)],
                        NORMALIZED[usize::from(g)],
                        NORMALIZED[usize::from(b)],
                    ])?;
                }
                return Ok(());
            }
            None => self
                .samples
                .get_or_init(|| contributions(&self.curves, self.columns))
                .as_deref(),
        };
        let Some(table) = table else {
            for (&[r, g, b], d) in src
                .as_chunks::<3>()
                .0
                .iter()
                .zip(dst.as_chunks_mut::<3>().0)
            {
                *d = self.continuous_core([r, g, b]);
            }
            return Ok(());
        };
        let [tr, tg, tb] = table;
        let mut levels = [[0_u16; 3]; MATRIX_BLOCK];
        for (s, d) in src
            .chunks(3 * MATRIX_BLOCK)
            .zip(dst.chunks_mut(3 * MATRIX_BLOCK))
        {
            let pixels = s.as_chunks::<3>().0;
            let out = d.as_chunks_mut::<3>().0;
            // Pass 1: table lookups. Each u16 is level * 256 + position within the level.
            for (&[r, g, b], t) in pixels.iter().zip(&mut levels) {
                let sum = tr[usize::from(r)]
                    .wrapping_add(tg[usize::from(g)])
                    .wrapping_add(tb[usize::from(b)]);
                *t = [
                    PACKED_BATCH[((sum >> 7) & 0x3FFF) as usize].wrapping_add(sum as u16),
                    PACKED_BATCH[((sum >> 28) & 0x3FFF) as usize].wrapping_add((sum >> 21) as u16),
                    PACKED_BATCH[((sum >> 49) & 0x3FFF) as usize].wrapping_add((sum >> 42) as u16),
                ];
            }
            // Pass 2: narrow to bytes and collect the "within rounding error of a
            // threshold" flags (low byte >= 252) for the whole block. Vectorizes.
            let mut near = 0_u16;
            for (t, o) in levels.iter().zip(out.iter_mut()) {
                *o = [(t[0] >> 8) as u8, (t[1] >> 8) as u8, (t[2] >> 8) as u8];
                near |= ((t[0] & 0xFF) + 4) | ((t[1] & 0xFF) + 4) | ((t[2] & 0xFF) + 4);
            }
            if near & 0x100 != 0 {
                self.settle_block(pixels, &levels, out);
            }
        }
        Ok(())
    }

    /// Recomputes the pixels of a block whose table result lies within rounding
    /// error of a level threshold, on the exact path.
    #[cold]
    #[inline(never)]
    fn settle_block(&self, pixels: &[[u8; 3]], levels: &[[u16; 3]], out: &mut [[u8; 3]]) {
        let exact = self.exact.get_or_init(|| linear_levels(&self.curves));
        for ((&[r, g, b], t), o) in pixels.iter().zip(levels).zip(out) {
            if t.iter().any(|&t| t & 0xFF >= 252) {
                *o = match exact {
                    Some(table) => {
                        let (r, g, b) = (
                            table[0][usize::from(r)],
                            table[1][usize::from(g)],
                            table[2][usize::from(b)],
                        );
                        let [red, green, blue] = self.columns;
                        std::array::from_fn(|i| srgb(r * red[i] + g * green[i] + b * blue[i]))
                    }
                    // The side table could not be allocated: evaluate the curves.
                    None => self.continuous_core([r, g, b]),
                };
            }
        }
    }

    fn grid_pixel(&self, components: [f32; 3]) -> Option<[u8; 3]> {
        let cached = self.samples.get();
        if matches!(cached, Some(None)) {
            return None;
        }
        let [r, g, b] = byte_indices(components)?;
        let samples = match cached {
            Some(table) => table.as_deref()?,
            None => self.prepare()?,
        };
        encode(
            samples[0][r]
                .wrapping_add(samples[1][g])
                .wrapping_add(samples[2][b]),
        )
    }

    // Building the table costs 256 pixels of curve evaluations. Only count
    // grid hits. OnceLock publishes the result, including permanent fallback.
    fn prepare(&self) -> Option<&[Channel; 3]> {
        if self.hits.fetch_add(1, Ordering::Relaxed) < 256 {
            return None;
        }
        self.samples
            .get_or_init(|| contributions(&self.curves, self.columns))
            .as_deref()
    }

    fn continuous(&self, components: [f32; 3]) -> Result<[u8; 3], Error> {
        if !components.iter().all(|x| x.is_finite()) {
            return Err(Malformed);
        }
        Ok(self.continuous_finite(components))
    }

    fn continuous_finite(&self, components: [f32; 3]) -> [u8; 3] {
        let [r, g, b]: Triple =
            std::array::from_fn(|i| self.curves[i].eval(f64::from(components[i].clamp(0., 1.))));
        let [red, green, blue] = self.columns;
        std::array::from_fn(|i| srgb(r * red[i] + g * green[i] + b * blue[i]))
    }

    fn continuous_core(&self, [r, g, b]: [u8; 3]) -> [u8; 3] {
        self.continuous_finite([
            NORMALIZED[usize::from(r)],
            NORMALIZED[usize::from(g)],
            NORMALIZED[usize::from(b)],
        ])
    }
}

fn byte_indices(components: [f32; 3]) -> Option<[usize; 3]> {
    // At 1.5 × 2^23 the spacing of f32 values is one. Read the candidate
    // byte from the mantissa, then require an exact normalized round trip.
    const BIAS: f32 = 12_582_912.;
    let indices = components.map(|x| usize::from((x * 255. + BIAS).to_bits() as u8));
    let normalized = indices.map(|i| NORMALIZED[i].to_bits());
    (normalized == components.map(f32::to_bits)).then_some(indices)
}

#[allow(
    clippy::inline_always,
    reason = "Hot per-pixel fixed-point decoder in the convert_u8 inner loop"
)]
#[inline(always)]
fn encode(sum: u64) -> Option<[u8; 3]> {
    let t = |shift: u32| {
        let field = (sum >> shift) & FIELD_MASK;
        u64::from(PACKED[(field >> 7) as usize]) + (field & 127)
    };
    let packed = t(0) | t(21) << 16 | t(42) << 32;
    let ambiguous = (packed.wrapping_add(0x0004_0004_0004) ^ packed) & 0x0100_0100_0100;
    (ambiguous == 0).then_some([
        (packed >> 8) as u8,
        (packed >> 24) as u8,
        (packed >> 40) as u8,
    ])
}

type Channel = [u64; 256];
const _: () = assert!(size_of::<[Channel; 3]>() == 6144);
/// Pixels per block in `IccRgb::convert_u8`. Small, so the second pass reads
/// what the first wrote while it is still in the store buffer's shadow in L1.
const MATRIX_BLOCK: usize = 16;
const SCALE: i64 = 1 << 19;
const FIELD_MASK: u64 = (1 << 21) - 1;
const BIN: usize = 128;

/// The curves evaluated at every byte, in `f64`, for the exact path of
/// `convert_u8`. Entries are bit-identical to what `continuous` computes.
type ExactLevels = Box<[[f64; 256]; 3]>;
const _: () = assert!(size_of::<[[f64; 256]; 3]>() == 6144);

fn linear_levels(curves: &[Curve; 3]) -> Option<ExactLevels> {
    let mut table = Vec::new();
    table.try_reserve_exact(3).ok()?;
    for curve in curves {
        table.push(std::array::from_fn(|i| {
            curve.eval(f64::from(NORMALIZED[i].clamp(0., 1.)))
        }));
    }
    table.into_boxed_slice().try_into().ok()
}

// Add three signed fixed-point contributions modulo 2^64. Bias each final
// channel by one linear unit. Checking the extrema for every byte guarantees
// that no carries between the three 21-bit fields survive the sum.
fn contributions(curves: &[Curve; 3], columns: Matrix) -> Option<Box<[Channel; 3]>> {
    let mut samples = Vec::new();
    samples.try_reserve_exact(3).ok()?;
    if samples.capacity() != 3 {
        return None;
    }
    let mut low = [SCALE; 3];
    let mut high = low;
    for (curve, column) in curves.iter().zip(columns) {
        let mut min = [i64::MAX; 3];
        let mut max = [i64::MIN; 3];
        let bias = if samples.is_empty() { SCALE } else { 0 };
        samples.push(std::array::from_fn(|i| {
            let linear = curve.eval(f64::from(NORMALIZED[i]));
            let mut packed = 0_u64;
            for j in 0..3 {
                let v = (linear * column[j] * SCALE as f64).round() as i64;
                min[j] = min[j].min(v);
                max[j] = max[j].max(v);
                packed = packed.wrapping_add(((v + bias) as u64) << (21 * j));
            }
            packed
        }));
        for j in 0..3 {
            low[j] += min[j];
            high[j] += max[j];
        }
    }
    if low.iter().any(|&v| v < 0) || high.iter().any(|&v| v >= 4 * SCALE) {
        return None;
    }
    samples.into_boxed_slice().try_into().ok()
}

const NORMALIZED: [f32; 256] = {
    let mut levels = [0.; 256];
    let mut i = 0;
    while i < 256 {
        levels[i] = i as f32 / 255.;
        i += 1;
    }
    levels
};

// Each bin spans 128 units across the full 21-bit biased field range. Include
// two more on either side for rounding three products (1.5 units). Even at the
// steepest slope, the expanded interval spans less than one output level
// (131 * 12.92 * 255 / 2^19).
// Entry = (base << 8) + (256 - edge) when there is a transition at `edge` in
// 1..=131, or (base << 8) + 1 when there is none.
#[allow(
    clippy::large_stack_arrays,
    reason = "Evaluated at compile time into static PACKED"
)]
const fn build_packed() -> [u16; 16384] {
    let mut table = [0_u16; 16384];
    let mut i = 0_usize;
    while i < 16384 {
        let start = (i as i64 - 4096) * BIN as i64 - 2;
        let base = crate::encode::level(start as f64 / SCALE as f64);
        let end = crate::encode::level((start + BIN as i64 + 3) as f64 / SCALE as f64);
        table[i] = if end == base {
            ((base as u16) << 8) + 1
        } else {
            let mut lo = 1_u16;
            let mut hi = (BIN + 3) as u16;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                if crate::encode::level((start + mid as i64) as f64 / SCALE as f64) == base {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            ((base as u16) << 8) + (256 - lo)
        };
        i += 1;
    }
    table
}

#[allow(
    clippy::large_stack_arrays,
    reason = "Evaluated at compile time into static PACKED_BATCH"
)]
const fn build_packed_batch() -> [u16; 16384] {
    let packed = build_packed();
    let mut table = [0_u16; 16384];
    let mut i = 0;
    while i < 16384 {
        table[i] = packed[i].wrapping_sub((i << 7) as u16);
        i += 1;
    }
    table
}

static PACKED: [u16; 16384] = build_packed();

/// `PACKED` with the bin's own offset subtracted, so the lookup can add the
/// whole field instead of masking out its low seven bits first:
/// `PACKED_BATCH[f >> 7] + (f as u16) == PACKED[f >> 7] + (f & 127)` modulo 2^16.
static PACKED_BATCH: [u16; 16384] = build_packed_batch();

// Fold Bradford D50 to D65 adaptation and the linear sRGB matrix into
// the three profile columns once, retaining signed out-of-gamut values.
fn to_linear_rgb([x, y, z]: Triple) -> Triple {
    let a = 0.955_576_6 * x - 0.023_039_3 * y + 0.063_163_6 * z;
    let b = -0.028_289_5 * x + 1.009_941_6 * y + 0.021_007_7 * z;
    let c = 0.012_298_2 * x - 0.020_483 * y + 1.329_909_8 * z;
    [
        3.240_454_2 * a - 1.537_138_5 * b - 0.498_531_4 * c,
        -0.969_266 * a + 1.876_010_8 * b + 0.041_556 * c,
        0.055_643_4 * a - 0.204_025_9 * b + 1.057_225_2 * c,
    ]
}

struct Tag<'a> {
    key: &'a [u8],
    offset: usize,
    data: &'a [u8],
}

fn word(data: &[u8], offset: usize) -> usize {
    let [a, b, c, d] = std::array::from_fn(|i| data[offset + i]);
    u32::from_be_bytes([a, b, c, d]) as usize
}

fn fixed(data: &[u8], offset: usize) -> f64 {
    f64::from(word(data, offset) as i32) / 65536.
}

fn directory(profile: &[u8]) -> Result<Vec<Tag<'_>>, Error> {
    if profile.len() > MAX_PROFILE_BYTES {
        return Err(Limit);
    }
    if profile.len() < 132
        || word(profile, 0) != profile.len()
        || &profile[36..40] != b"acsp"
        || profile[10..12] != [0; 2]
        || profile[9] >> 4 > 9
        || profile[9] & 15 > 9
        || word(profile, 64) > 3
    {
        return Err(Malformed);
    }
    if !matches!(profile[8], 2 | 4)
        || !matches!(&profile[12..16], b"mntr" | b"scnr")
        || &profile[16..24] != b"RGB XYZ "
    {
        return Err(Unsupported);
    }
    let count = word(profile, 128);
    if count > MAX_TAGS {
        return Err(Limit);
    }
    let start = 132 + 12 * count;
    let records = profile.get(132..start).ok_or(Malformed)?;
    let mut tags = Vec::new();
    tags.try_reserve_exact(count).map_err(|_| Limit)?;
    for record in records.as_chunks::<12>().0 {
        let key = &record[..4];
        let offset = word(record, 4);
        let size = word(record, 8);
        if offset < start || !offset.is_multiple_of(4) || size < 8 {
            return Err(Malformed);
        }
        let end = offset.checked_add(size).ok_or(Malformed)?;
        let data = profile.get(offset..end).ok_or(Malformed)?;
        if matches!(&key[..3], b"A2B" | b"B2A" | b"D2B" | b"B2D" | b"pre")
            && key[3].is_ascii_digit()
            || matches!(key, b"gamt" | b"cicp")
            || matches!(&data[..4], b"mft1" | b"mft2" | b"mAB " | b"mBA " | b"mpet")
        {
            return Err(Unsupported);
        }
        tags.push(Tag { key, offset, data });
    }
    tags.sort_unstable_by_key(|t| t.key);
    if tags.windows(2).any(|w| w[0].key == w[1].key) {
        return Err(Malformed);
    }
    tags.sort_unstable_by_key(|t| t.offset);
    for pair in tags.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        if b.offset < a.offset + a.data.len()
            && (a.offset != b.offset || a.data.len() != b.data.len())
        {
            return Err(Malformed);
        }
    }
    Ok(tags)
}

fn xyz(data: &[u8]) -> Result<[i32; 3], Error> {
    if data.len() != 20 || &data[..8] != b"XYZ \0\0\0\0" {
        return Err(Malformed);
    }
    Ok(std::array::from_fn(|i| word(data, 8 + 4 * i) as i32))
}

#[derive(Clone, Debug)]
enum Curve {
    Gamma(f64),
    Table(Vec<u16>),
    Piecewise(Piecewise),
}

impl Curve {
    fn parse(data: &[u8], version: u8) -> Result<Self, Error> {
        if data.len() < 12 || data[4..8] != [0; 4] {
            return Err(Malformed);
        }
        match &data[..4] {
            b"curv" => Self::sampled(word(data, 8), &data[12..]),
            b"para" if version == 4 => Piecewise::parse(data).map(Self::Piecewise),
            b"para" => Err(Unsupported),
            _ => Err(Malformed),
        }
    }

    fn sampled(count: usize, bytes: &[u8]) -> Result<Self, Error> {
        if count > MAX_SAMPLES {
            return Err(Limit);
        }
        if bytes.len() != count * 2 {
            return Err(Malformed);
        }
        let mut samples = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_be_bytes);
        match count {
            0 => Ok(Self::Gamma(1.)),
            1 => {
                let gamma = samples.next().ok_or(Malformed)?;
                if gamma == 0 {
                    return Err(Malformed);
                }
                Ok(Self::Gamma(f64::from(gamma) / 256.))
            }
            _ => {
                let mut table = Vec::new();
                table.try_reserve_exact(count).map_err(|_| Limit)?;
                table.extend(samples);
                if table.windows(2).any(|w| w[0] > w[1]) || table[0] == table[count - 1] {
                    return Err(Malformed);
                }
                Ok(Self::Table(table))
            }
        }
    }

    fn eval(&self, x: f64) -> f64 {
        match self {
            Self::Gamma(g) => x.powf(*g),
            Self::Table(table) => {
                let last = table.len() - 1;
                let pos = x * last as f64;
                let i = (pos as usize).min(last - 1);
                let lo = f64::from(table[i]);
                let hi = f64::from(table[i + 1]);
                (lo + (hi - lo) * (pos - i as f64)) / 65535.
            }
            Self::Piecewise(p) => p.eval(x),
        }
    }
}

impl Curve {
    /// Takes `black` off the curve and stretches the rest to reach the same
    /// white.
    fn lift(&mut self, black: f64, budget: &mut Budget) -> Result<(), Error> {
        const POINTS: usize = 4096;
        if black <= 0. || black >= 0.5 {
            return Ok(());
        }
        budget.charge(POINTS * size_of::<u16>())?;
        let points = (0..POINTS).map(|i| {
            let value = self.eval(i as f64 / (POINTS - 1) as f64);
            let value = ((value - black) / (1. - black)).clamp(0., 1.);
            (value * 65535.).round() as u16
        });
        *self = Self::Table(points.collect());
        Ok(())
    }
}

// ICC parametric functions share the type 4 equation once unused
// coefficients and the implicit threshold of types 1 and 2 are expanded.
#[derive(Clone, Debug)]
struct Piecewise {
    g: f64,
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    e: f64,
    f: f64,
}

impl Piecewise {
    fn parse(data: &[u8]) -> Result<Self, Error> {
        let kind = u16::from_be_bytes([data[8], data[9]]) as usize;
        let count = *[1, 3, 4, 5, 7].get(kind).ok_or(Unsupported)?;
        if data[10..12] != [0; 2] || data.len() != 12 + count * 4 {
            return Err(Malformed);
        }
        let mut params = [0., 1., 0., 0., 0., 0., 0.];
        for (i, v) in params[..count].iter_mut().enumerate() {
            *v = fixed(data, 12 + 4 * i);
        }
        let [g, a, b, mut c, mut d, mut e, mut f] = params;
        if g <= 0. || a <= 0. {
            return Err(Malformed);
        }
        if kind == 1 || kind == 2 {
            d = -b / a;
            e = c;
            f = c;
            c = 0.;
        }
        if c < 0. || d > 1. || (kind >= 3 && (d < 0. || a * d + b < 0.)) {
            return Err(Malformed);
        }
        let p = Self {
            g,
            a,
            b,
            c,
            d,
            e,
            f,
        };
        // Each branch is nondecreasing by construction. Allow one fixed-point
        // unit of rounding at the join and at the normalized endpoints.
        let tolerance = 1. / 65536.;
        let start = p.eval(0.);
        let end = p.eval(1.);
        if !end.is_finite()
            || start < -tolerance
            || end > 1. + tolerance
            || end <= start
            || (d > 0. && p.eval(d) + tolerance < c * d + f)
        {
            return Err(Malformed);
        }
        Ok(p)
    }

    fn eval(&self, x: f64) -> f64 {
        if x < self.d {
            self.c * x + self.f
        } else {
            (self.a * x + self.b).max(0.).powf(self.g) + self.e
        }
    }
}

impl Curve {
    fn memory_bytes(&self) -> usize {
        match self {
            Self::Table(table) => table.capacity() * size_of::<u16>(),
            Self::Gamma(_) | Self::Piecewise(_) => 0,
        }
    }
}

/// ICC rendering intent per ISO 15076-1 and PDF 1.7 §8.6.5.8.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RenderingIntent {
    /// Perceptual intent (`A2B0`, fallback to matrix/TRC or `kTRC`).
    Perceptual,
    /// Media-relative colorimetric intent (`A2B1`, fallback to matrix/TRC, `kTRC`, or `A2B0`).
    #[default]
    RelativeColorimetric,
    /// Saturation intent (`A2B2`, fallback to `A2B0`, matrix/TRC, or `kTRC`).
    Saturation,
    /// ICC-absolute colorimetric intent (uses `A2B1` / matrix/TRC / `kTRC` with media white scaling).
    AbsoluteColorimetric,
}

/// Input device color space supported by [`IccTransform`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IccColorSpace {
    /// Single-channel grayscale (`GRAY`).
    Gray,
    /// Three-channel RGB (`RGB `).
    Rgb,
    /// Four-channel CMYK (`CMYK`).
    Cmyk,
}

impl IccColorSpace {
    /// Number of input components required by this device color space.
    #[must_use]
    pub const fn components(self) -> usize {
        match self {
            Self::Gray => 1,
            Self::Rgb => 3,
            Self::Cmyk => 4,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PcsSpace {
    Xyz,
    Lab,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PcsEncoding {
    /// `u1Fixed15Number` XYZ (`0..=1` maps to `0..=65535/32768`).
    Xyz,
    /// 8-bit (`mft1`) or v4 16-bit (`mAB `) Lab: `L* = 100 * v`, `a*, b* = 255 * v - 128`.
    LabV4,
    /// Legacy v2 16-bit (`mft2`) Lab: `0xFF00 -> L*=100`, `0x8000 -> a*=b*=0`.
    LabV2,
}

struct Budget {
    remaining: usize,
}

impl Budget {
    fn new(limit: usize) -> Self {
        Self { remaining: limit }
    }

    fn charge(&mut self, bytes: usize) -> Result<(), Error> {
        self.remaining = self.remaining.checked_sub(bytes).ok_or(Limit)?;
        Ok(())
    }
}

/// Bounded ICC v2/v4 input transform for Gray, RGB, and CMYK profiles to straight sRGB.
///
/// Supports `kTRC`, RGB matrix/TRC, `mft1` (LUT8), `mft2` (LUT16), and `mAB `
/// (`lutAToBType`) tags across both `XYZ ` and `Lab ` connection spaces.
/// `DeviceCMYK` remains separate from ICC CMYK profiles.
#[derive(Clone, Debug)]
pub struct IccTransform {
    color_space: IccColorSpace,
    intent: RenderingIntent,
    pipeline: Pipeline,
}

#[derive(Clone, Debug)]
enum Pipeline {
    GrayTrc { curve: Curve, linear_scale: Triple },
    RgbMatrix(Box<IccRgb>),
    Lut(Box<LutPipeline>),
}

impl IccTransform {
    /// Parses an ICC v2 or v4 `mntr`, `scnr`, `prtr`, or `spac` profile for `GRAY`,
    /// `RGB `, or `CMYK` input with `XYZ ` or `Lab ` PCS.
    ///
    /// # Errors
    /// Rejects malformed headers, directories, curves, matrices, or LUT grids with
    /// [`Error::Malformed`]; unsupported versions, classes, color spaces, or tag types
    /// with [`Error::Unsupported`]; and profiles or tables exceeding [`MAX_PROFILE_BYTES`],
    /// [`MAX_CLUT_NODES`], [`MAX_LUT_ENTRIES`], or [`MAX_CURVE_SAMPLES`] with [`Error::Limit`].
    pub fn parse(profile: &[u8], intent: RenderingIntent) -> Result<Self, Error> {
        Self::parse_with_limit(profile, intent, MAX_PROFILE_BYTES)
    }

    /// Parses an ICC profile like [`Self::parse`], enforcing `max_bytes` against both
    /// the raw profile size and the retained parsed heap memory.
    ///
    /// # Errors
    /// Returns [`Error::Limit`] if `profile.len()` or retained transform memory exceeds
    /// `max_bytes.min(MAX_PROFILE_BYTES)`, in addition to the errors documented on [`Self::parse`].
    pub fn parse_with_limit(
        profile: &[u8],
        intent: RenderingIntent,
        max_bytes: usize,
    ) -> Result<Self, Error> {
        Self::parse_inner(profile, intent, max_bytes, false)
    }

    /// Parses an ICC profile like [`Self::parse_with_limit`], with black
    /// point compensation (ISO 18619): the darkest colour the profile
    /// describes becomes black, and lighter colours keep their distances.
    /// Without it, the darkest colour of a printing profile is a dark gray.
    ///
    /// An absolute colorimetric transform is not compensated, since it is
    /// meant to show the medium as it is. The perceptual tables of version 4
    /// profiles have a fixed black point, which every transform maps to
    /// black.
    ///
    /// # Errors
    /// As [`Self::parse_with_limit`].
    pub fn parse_compensated(
        profile: &[u8],
        intent: RenderingIntent,
        max_bytes: usize,
    ) -> Result<Self, Error> {
        let compensate = intent != RenderingIntent::AbsoluteColorimetric;
        Self::parse_inner(profile, intent, max_bytes, compensate)
    }

    fn parse_inner(
        profile: &[u8],
        intent: RenderingIntent,
        max_bytes: usize,
        compensate: bool,
    ) -> Result<Self, Error> {
        let cap = max_bytes.min(MAX_PROFILE_BYTES);
        if profile.len() > cap {
            return Err(Limit);
        }
        let header = parse_general_directory(profile)?;
        let mut budget = Budget::new(cap);
        let tag = |key: &[u8; 4]| header.tags.iter().find(|t| t.key == key).map(|t| t.data);
        let white_raw = xyz(tag(b"wtpt").ok_or(Malformed)?)?;
        if white_raw.iter().any(|&v| v <= 0) {
            return Err(Malformed);
        }
        let white = white_raw.map(|v| f64::from(v) / 65536.);
        let base_matrix = mat3_mul(XYZ_TO_LINEAR_SRGB, BRADFORD_D50_TO_D65);
        // ICC.1:2010 Annex D.2.2 scales media-relative PCS by wtpt/D50 for
        // AbsoluteColorimetric; v2 display profiles store adapted display white in wtpt.
        let apply_abs = intent == RenderingIntent::AbsoluteColorimetric
            && !(header.version == 2 && header.device_class == *b"mntr");
        let pcs_to_linear = if apply_abs {
            let scale = [
                [white[0] / D50_ICC[0], 0., 0.],
                [0., white[1] / D50_ICC[1], 0.],
                [0., 0., white[2] / D50_ICC[2]],
            ];
            mat3_mul(base_matrix, scale)
        } else {
            base_matrix
        };

        let a2b_tag = select_a2b_tag(intent, header.color_space, header.pcs, &tag);
        let pipeline = if let Some((data, is_a2b0)) = a2b_tag {
            let v4_prmg = header.version == 4 && is_a2b0;
            let mut lut = parse_lut_tag(
                data,
                header.version,
                header.color_space.components(),
                header.pcs,
                pcs_to_linear,
                v4_prmg,
                &mut budget,
            )?;
            if compensate && !v4_prmg {
                lut.black = black::of_tables(
                    &lut,
                    header.color_space,
                    header.device_class,
                    intent,
                    header.pcs,
                    tag(b"B2A0"),
                );
            }
            Pipeline::Lut(Box::new(lut))
        } else {
            match (header.color_space, header.pcs) {
                (IccColorSpace::Gray, PcsSpace::Xyz) => {
                    let Some(ktrc) = tag(b"kTRC") else {
                        return Err(missing_transform_error(&tag));
                    };
                    let mut curve = parse_trc_with_budget(ktrc, header.version, &mut budget)?;
                    if compensate {
                        curve.lift(curve.eval(0.), &mut budget)?;
                    }
                    let linear_scale = mat3_vec(pcs_to_linear, D50_ICC);
                    Pipeline::GrayTrc {
                        curve,
                        linear_scale,
                    }
                }
                (IccColorSpace::Rgb, PcsSpace::Xyz) => {
                    let (Some(r), Some(g), Some(b), Some(rt), Some(gt), Some(bt)) = (
                        tag(b"rXYZ"),
                        tag(b"gXYZ"),
                        tag(b"bXYZ"),
                        tag(b"rTRC"),
                        tag(b"gTRC"),
                        tag(b"bTRC"),
                    ) else {
                        return Err(missing_transform_error(&tag));
                    };
                    let raw_cols = [xyz(r)?, xyz(g)?, xyz(b)?];
                    validate_rgb_matrix(raw_cols)?;
                    let mut curves = [
                        parse_trc_with_budget(rt, header.version, &mut budget)?,
                        parse_trc_with_budget(gt, header.version, &mut budget)?,
                        parse_trc_with_budget(bt, header.version, &mut budget)?,
                    ];
                    if compensate {
                        // White is the sum of the columns, so taking the
                        // black point off each curve takes it off the sum.
                        let black = curves.iter().zip(&raw_cols);
                        let black =
                            black.map(|(curve, col)| curve.eval(0.) * f64::from(col[1]) / 65536.);
                        let black = black.sum();
                        for curve in &mut curves {
                            curve.lift(black, &mut budget)?;
                        }
                    }
                    let columns = raw_cols
                        .map(|col| mat3_vec(pcs_to_linear, col.map(|v| f64::from(v) / 65536.)));
                    Pipeline::RgbMatrix(Box::new(IccRgb::new(curves, columns)))
                }
                _ => return Err(missing_transform_error(&tag)),
            }
        };

        let transform = Self {
            color_space: header.color_space,
            intent,
            pipeline,
        };
        if transform.memory_bytes() > cap {
            return Err(Limit);
        }
        Ok(transform)
    }

    /// Input device color space of this profile.
    #[must_use]
    pub fn color_space(&self) -> IccColorSpace {
        self.color_space
    }

    /// Number of decoded input components expected by [`Self::to_srgb`].
    #[must_use]
    pub fn components(&self) -> usize {
        self.color_space.components()
    }

    /// Rendering intent active for this transform.
    #[must_use]
    pub fn intent(&self) -> RenderingIntent {
        self.intent
    }

    /// Drops and disables the optional byte-grid cache on RGB matrix/TRC and LUT fast paths.
    pub fn disable_cache(&mut self) {
        match &mut self.pipeline {
            Pipeline::RgbMatrix(rgb) => rgb.disable_cache(),
            Pipeline::Lut(lut) => lut.fast.disable(),
            Pipeline::GrayTrc { .. } => {}
        }
    }

    /// Returns heap bytes currently reserved for the optional byte-grid cache.
    #[must_use]
    pub fn cache_bytes(&self) -> usize {
        match &self.pipeline {
            Pipeline::RgbMatrix(rgb) => rgb.cache_bytes(),
            Pipeline::Lut(lut) => lut.fast.heap_bytes(),
            Pipeline::GrayTrc { .. } => 0,
        }
    }

    /// Returns approximate heap bytes retained by parsed curves, tables, CLUT, and cache.
    #[must_use]
    pub fn memory_bytes(&self) -> usize {
        match &self.pipeline {
            Pipeline::GrayTrc { curve, .. } => curve.memory_bytes(),
            Pipeline::RgbMatrix(rgb) => {
                rgb.curves.iter().map(Curve::memory_bytes).sum::<usize>() + rgb.cache_bytes()
            }
            Pipeline::Lut(lut) => lut.memory_bytes(),
        }
    }

    /// Clips `self.components()` decoded samples to `[0, 1]` and converts to straight sRGB.
    ///
    /// # Errors
    /// Rejects wrong slice lengths and nonfinite samples with [`Error::Malformed`].
    pub fn to_srgb(&self, samples: &[f32]) -> Result<[u8; 3], Error> {
        if samples.len() != self.components() || !samples.iter().all(|v| v.is_finite()) {
            return Err(Malformed);
        }
        match &self.pipeline {
            Pipeline::GrayTrc {
                curve,
                linear_scale,
            } => Ok(eval_gray(curve, *linear_scale, samples[0])),
            Pipeline::RgbMatrix(rgb) => rgb.rgb([samples[0], samples[1], samples[2]]),
            Pipeline::Lut(lut) => Ok(lut.eval(samples)),
        }
    }

    /// Converts packed 8-bit pixels of `self.components()` bytes each to straight sRGB
    /// (three bytes per pixel). Each pixel gives the same result as [`Self::to_srgb`]
    /// on `byte / 255` samples; a profile of tables can, for a few colors in
    /// 100,000, round a component one level the other way.
    ///
    /// # Errors
    /// Rejects buffers unless `src.len()` is a multiple of `self.components()` and
    /// `dst.len() == src.len() / self.components() * 3`.
    pub fn convert_u8(&self, src: &[u8], dst: &mut [u8]) -> Result<(), Error> {
        let n = self.components();
        if !src.len().is_multiple_of(n) || (src.len() / n).checked_mul(3) != Some(dst.len()) {
            return Err(Malformed);
        }
        match &self.pipeline {
            Pipeline::RgbMatrix(rgb) => rgb.convert_u8(src, dst),
            Pipeline::GrayTrc {
                curve,
                linear_scale,
            } => {
                if src.len() >= 256 {
                    let table: [[u8; 3]; 256] =
                        std::array::from_fn(|i| eval_gray(curve, *linear_scale, NORMALIZED[i]));
                    for (&gray, d) in src.iter().zip(dst.as_chunks_mut::<3>().0) {
                        *d = table[usize::from(gray)];
                    }
                } else {
                    for (&gray, d) in src.iter().zip(dst.as_chunks_mut::<3>().0) {
                        *d = eval_gray(curve, *linear_scale, NORMALIZED[usize::from(gray)]);
                    }
                }
                Ok(())
            }
            Pipeline::Lut(lut) => {
                let pixels = src.len() / n;
                let fast = match lut.fast.0.get() {
                    Some(cached) => cached.as_deref(),
                    None if pixels >= 256 => lut
                        .fast
                        .0
                        .get_or_init(|| bytelut::ByteLut::build(lut).map(Box::new))
                        .as_deref(),
                    None => None,
                };
                if let Some(fast) = fast {
                    fast.convert(src, dst);
                } else {
                    let mut buf = [0.0_f32; 4];
                    for (pixel, d) in src.chunks_exact(n).zip(dst.as_chunks_mut::<3>().0) {
                        for (slot, &b) in buf[..n].iter_mut().zip(pixel) {
                            *slot = NORMALIZED[usize::from(b)];
                        }
                        *d = lut.eval(&buf[..n]);
                    }
                }
                Ok(())
            }
        }
    }
}

fn eval_gray(curve: &Curve, linear_scale: Triple, gray: f32) -> [u8; 3] {
    let y = curve.eval(f64::from(gray.clamp(0., 1.)));
    linear_scale.map(|scale| srgb(y * scale))
}

struct GeneralDirectory<'a> {
    version: u8,
    device_class: [u8; 4],
    color_space: IccColorSpace,
    pcs: PcsSpace,
    tags: Vec<Tag<'a>>,
}

fn parse_general_directory(profile: &[u8]) -> Result<GeneralDirectory<'_>, Error> {
    if profile.len() > MAX_PROFILE_BYTES {
        return Err(Limit);
    }
    if profile.len() < 132
        || word(profile, 0) != profile.len()
        || &profile[36..40] != b"acsp"
        || profile[10..12] != [0; 2]
        || profile[9] >> 4 > 9
        || profile[9] & 15 > 9
        || word(profile, 64) > 3
    {
        return Err(Malformed);
    }
    let version = profile[8];
    if !matches!(version, 2 | 4) {
        return Err(Unsupported);
    }
    let device_class: [u8; 4] = [profile[12], profile[13], profile[14], profile[15]];
    if !matches!(&device_class, b"mntr" | b"scnr" | b"prtr" | b"spac") {
        return Err(Unsupported);
    }
    let color_space = match &profile[16..20] {
        b"GRAY" => IccColorSpace::Gray,
        b"RGB " => IccColorSpace::Rgb,
        b"CMYK" => IccColorSpace::Cmyk,
        _ => return Err(Unsupported),
    };
    let pcs = match &profile[20..24] {
        b"XYZ " => PcsSpace::Xyz,
        b"Lab " => PcsSpace::Lab,
        _ => return Err(Unsupported),
    };
    let count = word(profile, 128);
    if count > MAX_TAGS {
        return Err(Limit);
    }
    let start = 132 + 12 * count;
    let records = profile.get(132..start).ok_or(Malformed)?;
    let mut tags = Vec::new();
    tags.try_reserve_exact(count).map_err(|_| Limit)?;
    for record in records.as_chunks::<12>().0 {
        let key = &record[..4];
        let offset = word(record, 4);
        let size = word(record, 8);
        if offset < start || size < 8 {
            return Err(Malformed);
        }
        let end = offset.checked_add(size).ok_or(Malformed)?;
        let data = profile.get(offset..end).ok_or(Malformed)?;
        tags.push(Tag { key, offset, data });
    }
    tags.sort_unstable_by_key(|t| t.key);
    if tags.windows(2).any(|w| w[0].key == w[1].key) {
        return Err(Malformed);
    }
    tags.sort_unstable_by_key(|t| t.offset);
    for pair in tags.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        if b.offset < a.offset + a.data.len()
            && (a.offset != b.offset || a.data.len() != b.data.len())
        {
            return Err(Malformed);
        }
    }
    Ok(GeneralDirectory {
        version,
        device_class,
        color_space,
        pcs,
        tags,
    })
}

fn has_trc_pipeline<'a>(
    color_space: IccColorSpace,
    pcs: PcsSpace,
    tag: &impl Fn(&[u8; 4]) -> Option<&'a [u8]>,
) -> bool {
    if pcs != PcsSpace::Xyz {
        return false;
    }
    match color_space {
        IccColorSpace::Gray => tag(b"kTRC").is_some(),
        IccColorSpace::Rgb => {
            tag(b"rXYZ").is_some()
                && tag(b"gXYZ").is_some()
                && tag(b"bXYZ").is_some()
                && tag(b"rTRC").is_some()
                && tag(b"gTRC").is_some()
                && tag(b"bTRC").is_some()
        }
        IccColorSpace::Cmyk => false,
    }
}

fn select_a2b_tag<'a>(
    intent: RenderingIntent,
    color_space: IccColorSpace,
    pcs: PcsSpace,
    tag: &impl Fn(&[u8; 4]) -> Option<&'a [u8]>,
) -> Option<(&'a [u8], bool)> {
    let has_trc = has_trc_pipeline(color_space, pcs, tag);
    match intent {
        RenderingIntent::Perceptual => {
            if let Some(t) = tag(b"A2B0") {
                Some((t, true))
            } else if has_trc {
                None
            } else {
                tag(b"A2B1").map(|t| (t, false))
            }
        }
        RenderingIntent::RelativeColorimetric | RenderingIntent::AbsoluteColorimetric => {
            if let Some(t) = tag(b"A2B1") {
                Some((t, false))
            } else if has_trc {
                None
            } else {
                tag(b"A2B0").map(|t| (t, true))
            }
        }
        RenderingIntent::Saturation => {
            if let Some(t) = tag(b"A2B2") {
                Some((t, false))
            } else if let Some(t) = tag(b"A2B0") {
                Some((t, true))
            } else if has_trc {
                None
            } else {
                tag(b"A2B1").map(|t| (t, false))
            }
        }
    }
}

fn missing_transform_error<'a>(tag: &impl Fn(&[u8; 4]) -> Option<&'a [u8]>) -> Error {
    if tag(b"D2B0").is_some() || tag(b"D2B1").is_some() || tag(b"D2B2").is_some() {
        Unsupported
    } else {
        Malformed
    }
}

fn validate_rgb_matrix(columns: [[i32; 3]; 3]) -> Result<(), Error> {
    let [r, g, b] = columns.map(|column| column.map(i128::from));
    let determinant = r[0] * (g[1] * b[2] - g[2] * b[1]) - g[0] * (r[1] * b[2] - r[2] * b[1])
        + b[0] * (r[1] * g[2] - r[2] * g[1]);
    if determinant.abs() < MIN_DETERMINANT || (0..3).any(|i| r[i] + g[i] + b[i] <= 0) {
        return Err(Malformed);
    }
    Ok(())
}

fn parse_trc_with_budget(data: &[u8], version: u8, budget: &mut Budget) -> Result<Curve, Error> {
    if data.len() >= 12 && &data[..4] == b"curv" && data[4..8] == [0; 4] {
        let count = word(data, 8);
        if count > MAX_SAMPLES {
            return Err(Limit);
        }
        if count >= 2 {
            let bytes = count.checked_mul(size_of::<u16>()).ok_or(Limit)?;
            budget.charge(bytes)?;
        }
    }
    Curve::parse(data, version)
}

#[derive(Clone, Debug)]
enum LutCurve {
    Identity,
    Gamma(f64),
    TableU8(Vec<u8>),
    TableU16(Vec<u16>),
    Parametric(LutParametric),
}

impl LutCurve {
    fn memory_bytes(&self) -> usize {
        match self {
            Self::TableU8(v) => v.capacity(),
            Self::TableU16(v) => v.capacity() * size_of::<u16>(),
            Self::Identity | Self::Gamma(_) | Self::Parametric(_) => 0,
        }
    }

    fn eval(&self, x: f64) -> f64 {
        let x = x.clamp(0., 1.);
        match self {
            Self::Identity => x,
            Self::Gamma(g) => x.powf(*g).clamp(0., 1.),
            Self::TableU8(table) => {
                let last = table.len() - 1;
                let pos = x * last as f64;
                let i = (pos as usize).min(last - 1);
                let lo = f64::from(table[i]);
                let hi = f64::from(table[i + 1]);
                (lo + (hi - lo) * (pos - i as f64)) / 255.
            }
            Self::TableU16(table) => {
                let last = table.len() - 1;
                let pos = x * last as f64;
                let i = (pos as usize).min(last - 1);
                let lo = f64::from(table[i]);
                let hi = f64::from(table[i + 1]);
                (lo + (hi - lo) * (pos - i as f64)) / 65535.
            }
            Self::Parametric(p) => p.eval(x).clamp(0., 1.),
        }
    }

    fn as_affine(&self) -> Option<(f64, f64)> {
        match self {
            Self::Identity => Some((1.0, 0.0)),
            Self::Gamma(g) => (g.to_bits() == 1.0_f64.to_bits()).then_some((1.0, 0.0)),
            Self::TableU8(t) => {
                let n = t.len();
                if n < 2 {
                    return None;
                }
                let t0 = i64::from(t[0]);
                let span = i64::from(t[n - 1]) - t0;
                let denom = (n - 1) as i64;
                for (i, &val) in t.iter().enumerate() {
                    if (i64::from(val) - t0) * denom != i as i64 * span {
                        return None;
                    }
                }
                Some((span as f64 / 255.0, t0 as f64 / 255.0))
            }
            Self::TableU16(t) => {
                let n = t.len();
                if n < 2 {
                    return None;
                }
                let t0 = i64::from(t[0]);
                let span = i64::from(t[n - 1]) - t0;
                let denom = (n - 1) as i64;
                for (i, &val) in t.iter().enumerate() {
                    if (i64::from(val) - t0) * denom != i as i64 * span {
                        return None;
                    }
                }
                Some((span as f64 / 65535.0, t0 as f64 / 65535.0))
            }
            Self::Parametric(p) => {
                if p.g.to_bits() != 1.0_f64.to_bits() || p.d > 0.0 {
                    return None;
                }
                if p.b < 0.0 || p.a + p.b < 0.0 {
                    return None;
                }
                let y0 = p.b + p.e;
                let y1 = p.a + p.b + p.e;
                if (0.0..=1.0).contains(&y0) && (0.0..=1.0).contains(&y1) {
                    Some((p.a, p.b + p.e))
                } else {
                    None
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
struct LutParametric {
    g: f64,
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    e: f64,
    f: f64,
}

impl LutParametric {
    fn parse(data: &[u8]) -> Result<Self, Error> {
        if data.len() < 12 || &data[..4] != b"para" || data[4..8] != [0; 4] {
            return Err(Malformed);
        }
        let kind = u16::from_be_bytes([data[8], data[9]]) as usize;
        let count = *[1, 3, 4, 5, 7].get(kind).ok_or(Unsupported)?;
        if data[10..12] != [0; 2] || data.len() != 12 + count * 4 {
            return Err(Malformed);
        }
        let mut params = [0., 1., 0., 0., 0., 0., 0.];
        for (i, v) in params[..count].iter_mut().enumerate() {
            *v = fixed(data, 12 + 4 * i);
        }
        let [g, a, b, mut c, mut d, mut e, mut f] = params;
        if g < 0. {
            return Err(Malformed);
        }
        if kind == 1 || kind == 2 {
            if a == 0. {
                return Err(Malformed);
            }
            d = -b / a;
            e = c;
            f = c;
            c = 0.;
        }
        let p = Self {
            g,
            a,
            b,
            c,
            d,
            e,
            f,
        };
        if !p.eval(0.).is_finite() || !p.eval(1.).is_finite() {
            return Err(Malformed);
        }
        Ok(p)
    }

    fn eval(&self, x: f64) -> f64 {
        if x < self.d {
            self.c * x + self.f
        } else {
            (self.a * x + self.b).max(0.).powf(self.g) + self.e
        }
    }
}

#[derive(Clone, Debug)]
enum ClutData {
    U8(Vec<u8>),
    U16(Vec<u16>),
}

impl ClutData {
    fn memory_bytes(&self) -> usize {
        match self {
            Self::U8(v) => v.capacity(),
            Self::U16(v) => v.capacity() * size_of::<u16>(),
        }
    }

    #[inline]
    fn sample(&self, node: usize) -> Triple {
        let base = node * 3;
        match self {
            Self::U8(v) => [
                f64::from(v[base]) / 255.,
                f64::from(v[base + 1]) / 255.,
                f64::from(v[base + 2]) / 255.,
            ],
            Self::U16(v) => [
                f64::from(v[base]) / 65535.,
                f64::from(v[base + 1]) / 65535.,
                f64::from(v[base + 2]) / 65535.,
            ],
        }
    }
}

#[derive(Clone, Debug)]
struct Clut {
    grid: Vec<usize>,
    strides: Vec<usize>,
    data: ClutData,
}

impl Clut {
    fn memory_bytes(&self) -> usize {
        self.grid.capacity() * size_of::<usize>()
            + self.strides.capacity() * size_of::<usize>()
            + self.data.memory_bytes()
    }

    fn eval(&self, input: &[f64]) -> Triple {
        debug_assert_eq!(input.len(), self.grid.len());
        match self.grid.len() {
            1 => self.eval_1d(input[0]),
            3 => self.eval_3d_at(0, 0, input[0], input[1], input[2]),
            4 => self.eval_4d(input[0], input[1], input[2], input[3]),
            _ => unreachable!("CLUT dimensions are validated as 1, 3, or 4"),
        }
    }

    fn axis(&self, dim: usize, value: f64) -> (usize, f64) {
        let g = self.grid[dim];
        let pos = value.clamp(0., 1.) * (g - 1) as f64;
        let idx = (pos as usize).min(g - 2);
        (idx, pos - idx as f64)
    }

    fn eval_1d(&self, x: f64) -> Triple {
        let (i, t) = self.axis(0, x);
        let lo = self.data.sample(i);
        let hi = self.data.sample(i + 1);
        std::array::from_fn(|c| lo[c] + (hi[c] - lo[c]) * t)
    }

    // Tetrahedral interpolation splits the 3D unit cube into 6 simplices sharing
    // the neutral diagonal (0,0,0)-(1,1,1), matching standard ICC/LittleCMS CLUTs.
    fn eval_3d_at(&self, base_offset: usize, dim0: usize, x: f64, y: f64, z: f64) -> Triple {
        let (ix, rx) = self.axis(dim0, x);
        let (iy, ry) = self.axis(dim0 + 1, y);
        let (iz, rz) = self.axis(dim0 + 2, z);
        let sx = self.strides[dim0];
        let sy = self.strides[dim0 + 1];
        let sz = self.strides[dim0 + 2];
        let base = base_offset + ix * sx + iy * sy + iz * sz;
        let c000 = self.data.sample(base);
        let c111 = self.data.sample(base + sx + sy + sz);
        if rx >= ry {
            if ry >= rz {
                let c100 = self.data.sample(base + sx);
                let c110 = self.data.sample(base + sx + sy);
                std::array::from_fn(|k| {
                    c000[k]
                        + (c100[k] - c000[k]) * rx
                        + (c110[k] - c100[k]) * ry
                        + (c111[k] - c110[k]) * rz
                })
            } else if rx >= rz {
                let c100 = self.data.sample(base + sx);
                let c101 = self.data.sample(base + sx + sz);
                std::array::from_fn(|k| {
                    c000[k]
                        + (c100[k] - c000[k]) * rx
                        + (c101[k] - c100[k]) * rz
                        + (c111[k] - c101[k]) * ry
                })
            } else {
                let c001 = self.data.sample(base + sz);
                let c101 = self.data.sample(base + sx + sz);
                std::array::from_fn(|k| {
                    c000[k]
                        + (c001[k] - c000[k]) * rz
                        + (c101[k] - c001[k]) * rx
                        + (c111[k] - c101[k]) * ry
                })
            }
        } else if rx >= rz {
            let c010 = self.data.sample(base + sy);
            let c110 = self.data.sample(base + sx + sy);
            std::array::from_fn(|k| {
                c000[k]
                    + (c010[k] - c000[k]) * ry
                    + (c110[k] - c010[k]) * rx
                    + (c111[k] - c110[k]) * rz
            })
        } else if ry >= rz {
            let c010 = self.data.sample(base + sy);
            let c011 = self.data.sample(base + sy + sz);
            std::array::from_fn(|k| {
                c000[k]
                    + (c010[k] - c000[k]) * ry
                    + (c011[k] - c010[k]) * rz
                    + (c111[k] - c011[k]) * rx
            })
        } else {
            let c001 = self.data.sample(base + sz);
            let c011 = self.data.sample(base + sy + sz);
            std::array::from_fn(|k| {
                c000[k]
                    + (c001[k] - c000[k]) * rz
                    + (c011[k] - c001[k]) * ry
                    + (c111[k] - c011[k]) * rx
            })
        }
    }

    // Linearly blends two 3D tetrahedral slices along the outermost channel.
    fn eval_4d(&self, c: f64, m: f64, y: f64, k: f64) -> Triple {
        let (i0, t0) = self.axis(0, c);
        let s0 = self.strides[0];
        let lo = self.eval_3d_at(i0 * s0, 1, m, y, k);
        let hi = self.eval_3d_at((i0 + 1) * s0, 1, m, y, k);
        std::array::from_fn(|ch| lo[ch] + (hi[ch] - lo[ch]) * t0)
    }
}

#[derive(Clone, Debug)]
struct LutMatrix {
    rows: Matrix,
    offset: Triple,
}

impl LutMatrix {
    fn eval(&self, v: Triple) -> Triple {
        std::array::from_fn(|r| {
            (self.rows[r][0] * v[0]
                + self.rows[r][1] * v[1]
                + self.rows[r][2] * v[2]
                + self.offset[r])
                .clamp(0., 1.)
        })
    }
}

struct FastCache(OnceLock<Option<Box<bytelut::ByteLut>>>);

impl FastCache {
    fn new() -> Self {
        Self(OnceLock::new())
    }

    fn disable(&mut self) {
        self.0 = OnceLock::from(None);
    }

    fn heap_bytes(&self) -> usize {
        match self.0.get() {
            Some(Some(fast)) => fast.heap_bytes(),
            _ => 0,
        }
    }
}

impl Clone for FastCache {
    fn clone(&self) -> Self {
        let mut copy = Self::new();
        if matches!(self.0.get(), Some(None)) {
            copy.disable();
        }
        copy
    }
}

impl std::fmt::Debug for FastCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FastCache")
    }
}

#[derive(Clone, Debug)]
struct LutPipeline {
    a_curves: Option<Vec<LutCurve>>,
    clut: Option<Clut>,
    m_curves: Option<[LutCurve; 3]>,
    matrix: Option<LutMatrix>,
    b_curves: [LutCurve; 3],
    pcs: PcsEncoding,
    pcs_to_linear: Matrix,
    /// Y of the black point to map to black, or 0.
    black: f64,
    fast: FastCache,
}

impl LutPipeline {
    fn memory_bytes(&self) -> usize {
        let a = self.a_curves.as_ref().map_or(0, |v| {
            v.capacity() * size_of::<LutCurve>()
                + v.iter().map(LutCurve::memory_bytes).sum::<usize>()
        });
        let clut = self.clut.as_ref().map_or(0, Clut::memory_bytes);
        let m = self
            .m_curves
            .as_ref()
            .map_or(0, |cs| cs.iter().map(LutCurve::memory_bytes).sum());
        let b: usize = self.b_curves.iter().map(LutCurve::memory_bytes).sum();
        a + clut + m + b + self.fast.heap_bytes()
    }

    fn eval(&self, samples: &[f32]) -> [u8; 3] {
        let mut xyz = self.connection(samples);
        if self.black > 0. {
            let stretch = 1. / (1. - self.black);
            for (v, d50) in xyz.iter_mut().zip(D50_ICC) {
                *v = (*v - self.black * d50) * stretch;
            }
        }
        mat3_vec(self.pcs_to_linear, xyz).map(srgb)
    }

    /// The colour in the connection space, as XYZ.
    #[inline]
    fn connection(&self, samples: &[f32]) -> Triple {
        let mut buf = [0.; 4];
        let n = samples.len();
        for i in 0..n {
            buf[i] = f64::from(samples[i].clamp(0., 1.));
        }
        if let Some(curves) = &self.a_curves {
            for (v, curve) in buf[..n].iter_mut().zip(curves) {
                *v = curve.eval(*v);
            }
        }
        let mut pcs = if let Some(clut) = &self.clut {
            clut.eval(&buf[..n])
        } else {
            [buf[0], buf[1], buf[2]]
        };
        if let Some(m_curves) = &self.m_curves {
            for (v, curve) in pcs.iter_mut().zip(m_curves) {
                *v = curve.eval(*v);
            }
        }
        if let Some(matrix) = &self.matrix {
            pcs = matrix.eval(pcs);
        }
        for (v, curve) in pcs.iter_mut().zip(&self.b_curves) {
            *v = curve.eval(*v);
        }
        match self.pcs {
            PcsEncoding::Xyz => pcs.map(|v| v * (65535. / 32768.)),
            PcsEncoding::LabV4 => {
                let l = pcs[0] * 100.;
                let a = pcs[1] * 255. - 128.;
                let b = pcs[2] * 255. - 128.;
                lab_to_xyz(l, a, b, D50_ICC)
            }
            PcsEncoding::LabV2 => {
                let l = (pcs[0] * 65535.) * (100. / 65280.);
                let a = (pcs[1] * 65535.) / 256. - 128.;
                let b = (pcs[2] * 65535.) / 256. - 128.;
                lab_to_xyz(l, a, b, D50_ICC)
            }
        }
    }
}

fn parse_lut_tag(
    data: &[u8],
    version: u8,
    in_channels: usize,
    pcs: PcsSpace,
    pcs_to_linear: Matrix,
    v4_prmg: bool,
    budget: &mut Budget,
) -> Result<LutPipeline, Error> {
    if data.len() < 8 || data[4..8] != [0; 4] {
        return Err(Malformed);
    }
    let mut lut = match &data[..4] {
        b"mft1" => parse_mft1(data, in_channels, pcs, pcs_to_linear, budget)?,
        b"mft2" => parse_mft2(data, in_channels, pcs, pcs_to_linear, budget)?,
        b"mAB " if version == 4 => parse_mab(data, in_channels, pcs, pcs_to_linear, budget)?,
        b"mAB " | b"mpet" => return Err(Unsupported),
        _ => return Err(Malformed),
    };
    if v4_prmg {
        lut.black = black::REFERENCE_MEDIUM;
    }
    Ok(lut)
}

fn build_clut_strides(grid: &[usize]) -> Result<(usize, Vec<usize>), Error> {
    let mut total: usize = 1;
    for &g in grid {
        if g < 2 {
            return Err(Malformed);
        }
        total = total.checked_mul(g).ok_or(Limit)?;
        if total > MAX_CLUT_NODES {
            return Err(Limit);
        }
    }
    let mut strides = vec![1; grid.len()];
    for i in (0..grid.len().saturating_sub(1)).rev() {
        strides[i] = strides[i + 1] * grid[i + 1];
    }
    Ok((total, strides))
}

fn parse_mft1(
    data: &[u8],
    expected_in: usize,
    pcs: PcsSpace,
    pcs_to_linear: Matrix,
    budget: &mut Budget,
) -> Result<LutPipeline, Error> {
    if data.len() < 48 {
        return Err(Malformed);
    }
    let in_ch = usize::from(data[8]);
    let out_ch = usize::from(data[9]);
    let grid_pts = usize::from(data[10]);
    if in_ch != expected_in || out_ch != 3 || grid_pts < 2 {
        return Err(Malformed);
    }
    let grid = vec![grid_pts; in_ch];
    let (nodes, strides) = build_clut_strides(&grid)?;
    let in_bytes = in_ch.checked_mul(256).ok_or(Limit)?;
    let clut_bytes = nodes.checked_mul(3).ok_or(Limit)?;
    let out_bytes = 3 * 256;
    let total_len = 48_usize
        .checked_add(in_bytes)
        .and_then(|n| n.checked_add(clut_bytes))
        .and_then(|n| n.checked_add(out_bytes))
        .ok_or(Limit)?;
    if data.len() < total_len {
        return Err(Malformed);
    }
    budget.charge(in_bytes + clut_bytes + out_bytes)?;
    let mut cursor = 48;
    let mut a_curves = Vec::new();
    a_curves.try_reserve_exact(in_ch).map_err(|_| Limit)?;
    for _ in 0..in_ch {
        let mut tbl = Vec::new();
        tbl.try_reserve_exact(256).map_err(|_| Limit)?;
        tbl.extend_from_slice(&data[cursor..cursor + 256]);
        a_curves.push(LutCurve::TableU8(tbl));
        cursor += 256;
    }
    let mut clut_vec = Vec::new();
    clut_vec.try_reserve_exact(clut_bytes).map_err(|_| Limit)?;
    clut_vec.extend_from_slice(&data[cursor..cursor + clut_bytes]);
    cursor += clut_bytes;
    let mut b_vec = Vec::with_capacity(3);
    for _ in 0..3 {
        let mut tbl = Vec::new();
        tbl.try_reserve_exact(256).map_err(|_| Limit)?;
        tbl.extend_from_slice(&data[cursor..cursor + 256]);
        b_vec.push(LutCurve::TableU8(tbl));
        cursor += 256;
    }
    let [b0, b1, b2]: [LutCurve; 3] = b_vec.try_into().map_err(|_| Malformed)?;
    Ok(LutPipeline {
        a_curves: Some(a_curves),
        clut: Some(Clut {
            grid,
            strides,
            data: ClutData::U8(clut_vec),
        }),
        m_curves: None,
        matrix: None,
        b_curves: [b0, b1, b2],
        pcs: match pcs {
            PcsSpace::Xyz => PcsEncoding::Xyz,
            PcsSpace::Lab => PcsEncoding::LabV4,
        },
        pcs_to_linear,
        black: 0.,
        fast: FastCache::new(),
    })
}

fn read_u16_vec(slice: &[u8], count: usize) -> Result<Vec<u16>, Error> {
    let mut out = Vec::new();
    out.try_reserve_exact(count).map_err(|_| Limit)?;
    out.extend(
        slice
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_be_bytes),
    );
    Ok(out)
}

fn parse_mft2(
    data: &[u8],
    expected_in: usize,
    pcs: PcsSpace,
    pcs_to_linear: Matrix,
    budget: &mut Budget,
) -> Result<LutPipeline, Error> {
    if data.len() < 52 {
        return Err(Malformed);
    }
    let in_ch = usize::from(data[8]);
    let out_ch = usize::from(data[9]);
    let grid_pts = usize::from(data[10]);
    let in_entries = usize::from(u16::from_be_bytes([data[48], data[49]]));
    let out_entries = usize::from(u16::from_be_bytes([data[50], data[51]]));
    if in_ch != expected_in || out_ch != 3 || grid_pts < 2 || in_entries < 2 || out_entries < 2 {
        return Err(Malformed);
    }
    if in_entries > MAX_LUT_ENTRIES || out_entries > MAX_LUT_ENTRIES {
        return Err(Limit);
    }
    let grid = vec![grid_pts; in_ch];
    let (nodes, strides) = build_clut_strides(&grid)?;
    let in_bytes = in_ch
        .checked_mul(in_entries)
        .and_then(|n| n.checked_mul(2))
        .ok_or(Limit)?;
    let clut_values = nodes.checked_mul(3).ok_or(Limit)?;
    let clut_bytes = clut_values.checked_mul(2).ok_or(Limit)?;
    let out_bytes = 3_usize
        .checked_mul(out_entries)
        .and_then(|n| n.checked_mul(2))
        .ok_or(Limit)?;
    let total_len = 52_usize
        .checked_add(in_bytes)
        .and_then(|n| n.checked_add(clut_bytes))
        .and_then(|n| n.checked_add(out_bytes))
        .ok_or(Limit)?;
    if data.len() < total_len {
        return Err(Malformed);
    }
    budget.charge(in_bytes + clut_bytes + out_bytes)?;
    let mut cursor = 52;
    let in_stride = in_entries * 2;
    let mut a_curves = Vec::new();
    a_curves.try_reserve_exact(in_ch).map_err(|_| Limit)?;
    for _ in 0..in_ch {
        a_curves.push(LutCurve::TableU16(read_u16_vec(
            &data[cursor..cursor + in_stride],
            in_entries,
        )?));
        cursor += in_stride;
    }
    let clut_vec = read_u16_vec(&data[cursor..cursor + clut_bytes], clut_values)?;
    cursor += clut_bytes;
    let out_stride = out_entries * 2;
    let mut b_vec = Vec::with_capacity(3);
    for _ in 0..3 {
        b_vec.push(LutCurve::TableU16(read_u16_vec(
            &data[cursor..cursor + out_stride],
            out_entries,
        )?));
        cursor += out_stride;
    }
    let [b0, b1, b2]: [LutCurve; 3] = b_vec.try_into().map_err(|_| Malformed)?;
    Ok(LutPipeline {
        a_curves: Some(a_curves),
        clut: Some(Clut {
            grid,
            strides,
            data: ClutData::U16(clut_vec),
        }),
        m_curves: None,
        matrix: None,
        b_curves: [b0, b1, b2],
        pcs: match pcs {
            PcsSpace::Xyz => PcsEncoding::Xyz,
            PcsSpace::Lab => PcsEncoding::LabV2,
        },
        pcs_to_linear,
        black: 0.,
        fast: FastCache::new(),
    })
}

fn parse_mab_curves(
    data: &[u8],
    offset: usize,
    count: usize,
    budget: &mut Budget,
) -> Result<Vec<LutCurve>, Error> {
    if offset < 32 || !offset.is_multiple_of(4) || offset >= data.len() {
        return Err(Malformed);
    }
    let mut cursor = offset;
    let mut curves = Vec::new();
    curves.try_reserve_exact(count).map_err(|_| Limit)?;
    for i in 0..count {
        let header = data.get(cursor..cursor + 12).ok_or(Malformed)?;
        if header[4..8] != [0; 4] {
            return Err(Malformed);
        }
        let (curve, raw_len) = match &header[..4] {
            b"curv" => {
                let n = word(header, 8);
                if n > MAX_SAMPLES {
                    return Err(Limit);
                }
                let raw_len = 12_usize
                    .checked_add(n.checked_mul(2).ok_or(Limit)?)
                    .ok_or(Limit)?;
                let body = data.get(cursor + 12..cursor + raw_len).ok_or(Malformed)?;
                let curve = match n {
                    0 => LutCurve::Identity,
                    1 => {
                        let g = u16::from_be_bytes([body[0], body[1]]);
                        if g == 0 {
                            return Err(Malformed);
                        }
                        LutCurve::Gamma(f64::from(g) / 256.)
                    }
                    _ => {
                        budget.charge(n * size_of::<u16>())?;
                        LutCurve::TableU16(read_u16_vec(body, n)?)
                    }
                };
                (curve, raw_len)
            }
            b"para" => {
                let kind = u16::from_be_bytes([header[8], header[9]]) as usize;
                let n_params = *[1, 3, 4, 5, 7].get(kind).ok_or(Unsupported)?;
                let raw_len = 12 + n_params * 4;
                let slice = data.get(cursor..cursor + raw_len).ok_or(Malformed)?;
                (LutCurve::Parametric(LutParametric::parse(slice)?), raw_len)
            }
            _ => return Err(Malformed),
        };
        curves.push(curve);
        if i + 1 < count {
            cursor = cursor
                .checked_add(raw_len)
                .and_then(|n| n.checked_add(3))
                .map(|n| n & !3)
                .ok_or(Malformed)?;
        }
    }
    Ok(curves)
}

fn parse_mab_clut(
    data: &[u8],
    offset: usize,
    in_ch: usize,
    budget: &mut Budget,
) -> Result<Clut, Error> {
    if offset < 32 || !offset.is_multiple_of(4) {
        return Err(Malformed);
    }
    let header_end = offset.checked_add(20).ok_or(Malformed)?;
    let header = data.get(offset..header_end).ok_or(Malformed)?;
    if header[17..20] != [0; 3] {
        return Err(Malformed);
    }
    let precision = header[16];
    if !matches!(precision, 1 | 2) {
        return Err(Malformed);
    }
    let mut grid = Vec::with_capacity(in_ch);
    for &g in &header[..in_ch] {
        grid.push(usize::from(g));
    }
    let (nodes, strides) = build_clut_strides(&grid)?;
    let values = nodes.checked_mul(3).ok_or(Limit)?;
    let bytes = values.checked_mul(usize::from(precision)).ok_or(Limit)?;
    let payload_start = offset.checked_add(20).ok_or(Malformed)?;
    let payload_end = payload_start.checked_add(bytes).ok_or(Malformed)?;
    let payload = data.get(payload_start..payload_end).ok_or(Malformed)?;
    budget.charge(bytes)?;
    let clut_data = if precision == 1 {
        let mut v = Vec::new();
        v.try_reserve_exact(values).map_err(|_| Limit)?;
        v.extend_from_slice(payload);
        ClutData::U8(v)
    } else {
        ClutData::U16(read_u16_vec(payload, values)?)
    };
    Ok(Clut {
        grid,
        strides,
        data: clut_data,
    })
}

fn parse_mab_matrix(data: &[u8], offset: usize) -> Result<LutMatrix, Error> {
    if offset < 32 || !offset.is_multiple_of(4) {
        return Err(Malformed);
    }
    let end = offset.checked_add(48).ok_or(Malformed)?;
    let slice = data.get(offset..end).ok_or(Malformed)?;
    let rows = std::array::from_fn(|r| std::array::from_fn(|c| fixed(slice, (r * 3 + c) * 4)));
    let offset_vec = std::array::from_fn(|r| fixed(slice, 36 + r * 4));
    Ok(LutMatrix {
        rows,
        offset: offset_vec,
    })
}

fn parse_mab(
    data: &[u8],
    expected_in: usize,
    pcs: PcsSpace,
    pcs_to_linear: Matrix,
    budget: &mut Budget,
) -> Result<LutPipeline, Error> {
    if data.len() < 32 || data[10..12] != [0; 2] {
        return Err(Malformed);
    }
    let in_ch = usize::from(data[8]);
    let out_ch = usize::from(data[9]);
    if in_ch != expected_in || out_ch != 3 {
        return Err(Malformed);
    }
    let b_off = word(data, 12);
    let mat_off = word(data, 16);
    let m_off = word(data, 20);
    let clut_off = word(data, 24);
    let a_off = word(data, 28);
    // B curves are required. A curves require a CLUT, and omitting the CLUT
    // requires matching input/output channel counts (3 -> 3).
    if b_off == 0 || (a_off != 0 && clut_off == 0) || (clut_off == 0 && in_ch != 3) {
        return Err(Malformed);
    }
    let b_vec = parse_mab_curves(data, b_off, 3, budget)?;
    let [b0, b1, b2]: [LutCurve; 3] = b_vec.try_into().map_err(|_| Malformed)?;
    let matrix = if mat_off != 0 {
        Some(parse_mab_matrix(data, mat_off)?)
    } else {
        None
    };
    let m_curves = if m_off != 0 {
        let m_vec = parse_mab_curves(data, m_off, 3, budget)?;
        let [m0, m1, m2]: [LutCurve; 3] = m_vec.try_into().map_err(|_| Malformed)?;
        Some([m0, m1, m2])
    } else {
        None
    };
    let clut = if clut_off != 0 {
        Some(parse_mab_clut(data, clut_off, in_ch, budget)?)
    } else {
        None
    };
    let a_curves = if a_off != 0 {
        Some(parse_mab_curves(data, a_off, in_ch, budget)?)
    } else {
        None
    };
    Ok(LutPipeline {
        a_curves,
        clut,
        m_curves,
        matrix,
        b_curves: [b0, b1, b2],
        pcs: match pcs {
            PcsSpace::Xyz => PcsEncoding::Xyz,
            PcsSpace::Lab => PcsEncoding::LabV4,
        },
        pcs_to_linear,
        black: 0.,
        fast: FastCache::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "exhaustive comparison of both RGB cubes"]
    fn all_byte_triples_match_scalar() -> Result<(), Error> {
        let mut slice_src = vec![0_u8; 256 * 256 * 3];
        let mut slice_dst = vec![0_u8; 256 * 256 * 3];
        for profile in [
            &include_bytes!("../tests/data/v2.icc")[..],
            include_bytes!("../tests/data/v4.icc"),
        ] {
            let transform = IccRgb::parse(profile)?;
            for _ in 0..=256 {
                transform.rgb([0.; 3])?;
            }
            assert!(matches!(transform.samples.get(), Some(Some(_))));
            let batch = IccRgb::parse(profile)?;
            for (r_byte, r) in NORMALIZED.into_iter().enumerate() {
                for g_byte in 0_usize..256 {
                    for b_byte in 0_usize..256 {
                        let idx = (g_byte * 256 + b_byte) * 3;
                        slice_src[idx] = r_byte as u8;
                        slice_src[idx + 1] = g_byte as u8;
                        slice_src[idx + 2] = b_byte as u8;
                    }
                }
                batch.convert_u8(&slice_src, &mut slice_dst)?;
                for (g_byte, g) in NORMALIZED.into_iter().enumerate() {
                    for (b_byte, b) in NORMALIZED.into_iter().enumerate() {
                        let rgb = [r, g, b];
                        let expected = transform.continuous(rgb)?;
                        assert_eq!(transform.rgb(rgb)?, expected, "{rgb:?}");
                        let idx = (g_byte * 256 + b_byte) * 3;
                        assert_eq!(
                            slice_dst[idx..idx + 3],
                            expected,
                            "convert_u8 mismatch at [{r_byte}, {g_byte}, {b_byte}]"
                        );
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn packed_output_covers_scalar_rounding_interval() {
        for value in -2..=SCALE + 2 {
            let field = (value + SCALE) as u64;
            let pixel = encode(field | (field << 21) | (field << 42));
            let low = srgb((value - 2) as f64 / SCALE as f64);
            let high = srgb((value + 2) as f64 / SCALE as f64);
            assert_eq!(pixel, (low == high).then_some([low; 3]), "{value}");
        }
        assert_eq!(encode(0), Some([0; 3]));
        assert_eq!(encode(u64::MAX), Some([255; 3]));
    }

    #[test]
    fn adjacent_floats_do_not_warm_the_cache() -> Result<(), Error> {
        let transform = IccRgb::parse(include_bytes!("../tests/data/v4.icc"))?;
        for (i, x) in NORMALIZED.into_iter().enumerate() {
            assert_eq!(byte_indices([x; 3]), Some([i; 3]));
            for neighbor in [x.next_down(), x.next_up()] {
                let rgb = [1., x, neighbor];
                assert_eq!(byte_indices(rgb), None);
                assert_eq!(transform.rgb(rgb), transform.continuous(rgb));
            }
            transform.rgb([x; 3])?;
        }
        assert!(transform.samples.get().is_none());
        transform.rgb([0.; 3])?;
        assert!(matches!(transform.samples.get(), Some(Some(_))));
        let mut disabled = transform;
        disabled.disable_cache();
        assert!(matches!(disabled.samples.get(), Some(None)));
        assert!(matches!(disabled.clone().samples.get(), Some(None)));
        Ok(())
    }

    #[test]
    fn byte_and_continuous_inputs_match_direct_conversion() -> Result<(), Error> {
        for profile in [
            &include_bytes!("../tests/data/v2.icc")[..],
            include_bytes!("../tests/data/v4.icc"),
        ] {
            let transform = IccRgb::parse(profile)?;
            assert!(transform.samples.get().is_none());
            for i in 0..=255 {
                for j in 0..=255 {
                    let rgb = [i, j, (i * 73 + j * 23) % 256].map(|v| v as f32 / 255.);
                    assert_eq!(transform.rgb(rgb), transform.continuous(rgb));
                }
            }
            for x in [
                0.1,
                0.5,
                -0.,
                f32::MAX,
                f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
            ] {
                assert_eq!(transform.rgb([x; 3]), transform.continuous([x; 3]));
            }
            let large = [[4., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
            assert!(matches!(transform.samples.get(), Some(Some(_))));
            assert!(transform.clone().samples.get().is_none());
            let wide = IccRgb::new(transform.curves.clone(), large);
            for _ in 0..300 {
                assert_eq!(wide.rgb([1.; 3]), wide.continuous([1.; 3]));
            }
            assert!(matches!(wide.samples.get(), Some(None)));
        }
        Ok(())
    }

    #[test]
    fn lut_curve_as_affine() {
        assert_eq!(LutCurve::Identity.as_affine(), Some((1.0, 0.0)));
        assert_eq!(LutCurve::Gamma(1.0).as_affine(), Some((1.0, 0.0)));
        assert_eq!(LutCurve::Gamma(2.2).as_affine(), None);
        assert_eq!(
            LutCurve::TableU8((0..=255).collect()).as_affine(),
            Some((1.0, 0.0))
        );
        assert_eq!(
            LutCurve::TableU16(vec![0, 65535]).as_affine(),
            Some((1.0, 0.0))
        );
        assert_eq!(LutCurve::TableU8(vec![0, 10, 255]).as_affine(), None);
        assert_eq!(LutCurve::TableU16(vec![0, 100, 65535]).as_affine(), None);
    }

    #[test]
    fn baked_lut_post_variants() -> Result<(), Error> {
        let profiles: [(&str, &[u8], (bool, bool)); 6] = [
            (
                "rgb_lut8_xyz",
                include_bytes!("../tests/data/rgb_lut8_xyz.icc"),
                (false, false),
            ),
            (
                "rgb_lut16_lab",
                include_bytes!("../tests/data/rgb_lut16_lab.icc"),
                (false, true),
            ),
            (
                "rgb_mab_lab",
                include_bytes!("../tests/data/rgb_mab_lab.icc"),
                (false, true),
            ),
            (
                "cmyk_lut8_lab",
                include_bytes!("../tests/data/cmyk_lut8_lab.icc"),
                (false, true),
            ),
            (
                "cmyk_lut16_lab",
                include_bytes!("../tests/data/cmyk_lut16_lab.icc"),
                (false, true),
            ),
            (
                "cmyk_mab_xyz",
                include_bytes!("../tests/data/cmyk_mab_xyz.icc"),
                (false, false),
            ),
        ];
        for (name, bytes, expected_flags) in profiles {
            let t = IccTransform::parse(bytes, RenderingIntent::RelativeColorimetric)?;
            let Pipeline::Lut(lut) = &t.pipeline else {
                unreachable!("expected LUT pipeline for {name}");
            };
            let baked = bytelut::ByteLut::build(lut);
            assert!(baked.is_some(), "{name} should bake");
            if let Some(b) = baked {
                let flags = b.post_flags();
                eprintln!("post_variant {name}: clamp={}, lab={}", flags.0, flags.1);
                assert_eq!(flags, expected_flags, "{name} post_flags mismatch");
            }
        }
        Ok(())
    }

    #[test]
    fn baked_lut_clamp_path_matches_scalar() -> Result<(), Error> {
        let mut t = IccTransform::parse(
            include_bytes!("../tests/data/rgb_mab_lab.icc"),
            RenderingIntent::RelativeColorimetric,
        )?;
        let Pipeline::Lut(lut) = &mut t.pipeline else {
            return Err(Malformed);
        };
        let Some(matrix) = &mut lut.matrix else {
            return Err(Malformed);
        };
        for row in &mut matrix.rows {
            for coef in row {
                *coef *= 1.4;
            }
        }
        for off in &mut matrix.offset {
            *off -= 0.15;
        }

        let pixels = 20_000_usize;
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut src = Vec::with_capacity(pixels * 3);
        for _ in 0..pixels * 3 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            src.push((state >> 56) as u8);
        }
        let mut dst = vec![0_u8; src.len()];
        t.convert_u8(&src, &mut dst)?;

        let Pipeline::Lut(lut) = &t.pipeline else {
            return Err(Malformed);
        };
        let Some(Some(baked)) = lut.fast.0.get() else {
            return Err(Malformed);
        };
        assert_eq!(baked.post_flags(), (true, true));

        let mut diff_pixels = 0_usize;
        let mut clamped_outputs = 0_usize;
        for (idx, (src_px, dst_px)) in src
            .as_chunks::<3>()
            .0
            .iter()
            .zip(dst.as_chunks::<3>().0)
            .enumerate()
        {
            if dst_px.iter().any(|&c| c == 0 || c == 255) {
                clamped_outputs += 1;
            }
            let expected = t.to_srgb(&src_px.map(|v| f32::from(v) / 255.))?;
            if *dst_px != expected {
                diff_pixels += 1;
                for (a, b) in dst_px.iter().zip(expected) {
                    assert!(
                        a.abs_diff(b) <= 1,
                        "clamp path diff > 1 at pixel {idx} ({src_px:?}): got {dst_px:?}, expected {expected:?}"
                    );
                }
            }
        }
        eprintln!(
            "baked_lut_clamp_path: {diff_pixels} / {pixels} pixels differed by 1 ({clamped_outputs} pixels hit 0 or 255)"
        );
        assert!(
            diff_pixels * 200 < pixels,
            "{diff_pixels} / {pixels} exceeds 0.5%"
        );
        assert!(
            clamped_outputs * 100 >= pixels,
            "only {clamped_outputs} / {pixels} pixels hit 0 or 255; clamp did not bite"
        );
        Ok(())
    }

    #[test]
    #[ignore = "exhaustive 2^24 RGB comparison for baked CLUTs"]
    fn exhaustive_baked_rgb_luts_match_scalar() -> Result<(), Error> {
        let mut slice_src = vec![0_u8; 256 * 256 * 3];
        let mut slice_dst = vec![0_u8; 256 * 256 * 3];
        for (name, bytes) in [
            (
                "rgb_lut16_lab",
                &include_bytes!("../tests/data/rgb_lut16_lab.icc")[..],
            ),
            (
                "rgb_mab_lab",
                &include_bytes!("../tests/data/rgb_mab_lab.icc")[..],
            ),
        ] {
            let batch = IccTransform::parse(bytes, RenderingIntent::RelativeColorimetric)?;
            let scalar = IccTransform::parse(bytes, RenderingIntent::RelativeColorimetric)?;
            let mut mismatches = 0_u64;
            for r in 0_u8..=255 {
                for g in 0_u8..=255 {
                    for b in 0_u8..=255 {
                        let idx = (usize::from(g) * 256 + usize::from(b)) * 3;
                        slice_src[idx] = r;
                        slice_src[idx + 1] = g;
                        slice_src[idx + 2] = b;
                    }
                }
                batch.convert_u8(&slice_src, &mut slice_dst)?;
                for (src_px, dst_px) in slice_src
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .zip(slice_dst.as_chunks::<3>().0)
                {
                    let expected = scalar.to_srgb(&src_px.map(|v| f32::from(v) / 255.))?;
                    if *dst_px != expected {
                        mismatches += 1;
                        for (a, b) in dst_px.iter().zip(expected) {
                            assert!(
                                a.abs_diff(b) <= 1,
                                "{name} diff > 1 at {src_px:?}: got {dst_px:?}, expected {expected:?}"
                            );
                        }
                    }
                }
            }
            eprintln!("exhaustive {name}: {mismatches} / 16777216 pixels differed by 1");
        }
        Ok(())
    }
}
