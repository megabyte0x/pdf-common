//! Color spaces: from components to sRGB.
use crate::doc::Document;
use crate::filter;
use crate::func::Functions;
use crate::obj::{Dict, Obj};
use pdfc_color::{IccColorSpace, IccTransform, RenderingIntent};
use std::borrow::Cow;
use std::sync::{Arc, LazyLock, OnceLock};

/// Color spaces nested in one another.
const NESTING_DEPTH_MAX: u32 = 8;
/// Bytes of an ICC profile.
const PROFILE_BYTES_MAX: usize = 32 << 20;
/// Components of a color.
pub(crate) const COMPONENTS_MAX: usize = 32;

pub(crate) type Rgb = [f32; 3];

#[derive(Debug)]
pub(crate) enum Space {
    Gray,
    Rgb,
    Cmyk,
    CalGray {
        gamma: f64,
    },
    CalRgb {
        gamma: [f64; 3],
        matrix: [f64; 9],
    },
    Lab {
        range: [f64; 4],
    },
    Icc {
        profile: Box<IccTransform>,
        n: usize,
    },
    Indexed {
        table: Vec<Rgb>,
    },
    Tint(Tint),
    Pattern(Option<Arc<Self>>),
}

/// Separation and `DeviceN`.
#[derive(Debug)]
pub(crate) struct Tint {
    n: usize,
    base: Arc<Space>,
    funcs: Functions,
    // Every colorant is /None: nothing is painted.
    none: bool,
    // For a single ink: its colors in even steps, each worked out when it is
    // first asked for, since most pages use just a few.
    lut: OnceLock<Vec<OnceLock<Rgb>>>,
}

pub(crate) const BLACK: Rgb = [0.0; 3];

/// Ink on paper: the sixteen solid overprints, weighted by the share of the
/// paper each covers after the dots have grown. Fitted to the common coated
/// press condition that viewers assume.
#[rustfmt::skip]
const INKS: [[f32; 24]; 3] = [
    [1.02927, 0.13178, 1.04536, 0.10592, 0.8998, 0.12144, 0.8987, 0.10878, -0.53445, -0.20907, -0.21459, -0.2077, 0.17068, -0.07561, 0.19852, -0.09058, 0.79796, 0.82929, 0.73779, 0.79735, -0.72741, 0.2665, 0.09135, -0.52109],
    [0.9985, 0.11234, 0.93121, 0.09862, 0.08351, -0.11786, 0.13796, -0.10052, 0.67223, 0.06849, 0.64135, 0.06717, 0.19109, -0.15744, 0.20708, -0.10863, 0.99689, 0.78175, 1.43015, 0.79606, 0.30008, -0.62205, 0.87122, -0.6125],
    [1.0145, 0.11442, 0.09889, -0.07715, 0.54534, 0.01379, 0.15413, -0.15959, 0.90257, 0.12772, 0.31053, -0.05094, 0.56383, 0.02765, 0.21613, -0.10912, 0.85, 0.99814, 0.88269, 0.79745, 0.47282, 0.11301, -0.31619, -0.63396],
];

pub(crate) fn cmyk(c: [f32; 4]) -> Rgb {
    let mut out = [0.0; 3];
    for (o, p) in out.iter_mut().zip(&INKS) {
        let mut t = [0.0f32; 4];
        for i in 0..4 {
            let x = c[i].clamp(0.0, 1.0);
            t[i] = x.powf(p[16 + i]) + p[20 + i] * x * (1.0 - x);
        }
        let mut v = [0.0f32; 8];
        for (i, v) in v.iter_mut().enumerate() {
            *v = p[2 * i] + (p[2 * i + 1] - p[2 * i]) * t[3];
        }
        let y = |i: usize| v[2 * i] + (v[2 * i + 1] - v[2 * i]) * t[2];
        let m0 = y(0) + (y(1) - y(0)) * t[1];
        let m1 = y(2) + (y(3) - y(2)) * t[1];
        *o = (m0 + (m1 - m0) * t[0]).clamp(0.0, 1.0);
    }
    out
}

/// The same for bytes: how much each ink counts, looked up.
pub(crate) struct InkTables {
    // By color, ink and byte.
    share: Box<[[[f32; 256]; 4]; 3]>,
}

impl InkTables {
    /// `at` gives the share of an ink a byte stands for.
    pub(crate) fn new(at: impl Fn(usize, usize) -> f32) -> Self {
        let mut share = Box::new([[[0.0; 256]; 4]; 3]);
        for (t, p) in share.iter_mut().zip(&INKS) {
            for (i, t) in t.iter_mut().enumerate() {
                for (v, t) in t.iter_mut().enumerate() {
                    let x = at(i, v).clamp(0.0, 1.0);
                    *t = x.powf(p[16 + i]) + p[20 + i] * x * (1.0 - x);
                }
            }
        }
        Self { share }
    }

    /// Converts a row of pixels.
    pub(crate) fn row(&self, src: &[u8], out: &mut Vec<u8>) {
        const N: usize = 16;
        let start = out.len();
        out.resize(start + src.len() / 4 * 3, 0);
        for (px, out) in src.chunks(N * 4).zip(out[start..].chunks_mut(N * 3)) {
            for (c, (t, p)) in self.share.iter().zip(&INKS).enumerate() {
                let mut k = [[0.0f32; N]; 4];
                for (l, q) in px.chunks_exact(4).enumerate() {
                    for i in 0..4 {
                        k[i][l] = t[i][usize::from(q[i])];
                    }
                }
                let mut v = [0.0f32; N];
                for l in 0..N {
                    let mix = |i: usize| p[2 * i] + (p[2 * i + 1] - p[2 * i]) * k[3][l];
                    let y = |i: usize| mix(2 * i) + (mix(2 * i + 1) - mix(2 * i)) * k[2][l];
                    let m0 = y(0) + (y(1) - y(0)) * k[1][l];
                    let m1 = y(2) + (y(3) - y(2)) * k[1][l];
                    v[l] = (m0 + (m1 - m0) * k[0][l]).max(0.0).min(1.0) * 255.0 + 0.5;
                }
                for (o, v) in out.iter_mut().skip(c).step_by(3).zip(v) {
                    *o = v as u8;
                }
            }
        }
    }
}

fn to_srgb(v: f64) -> f32 {
    let v = if v <= 0.003_130_8 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    v.clamp(0.0, 1.0) as f32
}

// From XYZ, relative to a white point of 1, 1, 1 scaled to D65.
fn xyz(x: f64, y: f64, z: f64) -> Rgb {
    let (x, z) = (x * 0.950_47, z * 1.088_83);
    [
        to_srgb(3.240_454_2 * x - 1.537_138_5 * y - 0.498_531_4 * z),
        to_srgb(-0.969_266 * x + 1.876_010_8 * y + 0.041_556 * z),
        to_srgb(0.055_643_4 * x - 0.204_025_9 * y + 1.057_225_2 * z),
    ]
}

impl Space {
    /// Loads a color space. Names are looked up in `resources`.
    pub(crate) fn load(doc: &Document, o: &Obj, resources: Option<&Dict>) -> Option<Arc<Self>> {
        Self::load_at(doc, o, resources, 0)
    }

    /// One of the spaces that need no resources, by its name.
    pub(crate) fn device(name: &[u8]) -> Option<&'static Arc<Self>> {
        // Pages with a color for every shape ask for them millions of times.
        static KNOWN: LazyLock<[Arc<Space>; 4]> = LazyLock::new(|| {
            [Space::Gray, Space::Rgb, Space::Cmyk, Space::Pattern(None)].map(Arc::new)
        });
        let i = match name {
            b"DeviceGray" | b"CalGray" => 0,
            b"DeviceRGB" | b"CalRGB" => 1,
            b"DeviceCMYK" | b"CalCMYK" => 2,
            b"Pattern" => 3,
            _ => return None,
        };
        Some(&KNOWN[i])
    }

    /// What the resources put in the place of a device space, if they do.
    pub(crate) fn stand_in(
        doc: &Document,
        name: &[u8],
        resources: Option<&Dict>,
    ) -> Option<Arc<Self>> {
        let (key, comps): (&[u8], _) = match name {
            b"DeviceGray" => (b"DefaultGray", 1),
            b"DeviceRGB" => (b"DefaultRGB", 3),
            b"DeviceCMYK" => (b"DefaultCMYK", 4),
            _ => return None,
        };
        let spaces = doc.get(resources?, b"ColorSpace");
        let named = spaces.dict()?.raw(key)?;
        // Without the resources: it may be made from the device space.
        Self::load_at(doc, named, None, 0)
            .filter(|s| s.comps() == comps && !matches!(**s, Self::Pattern(_)))
    }

    fn load_at(doc: &Document, o: &Obj, resources: Option<&Dict>, depth: u32) -> Option<Arc<Self>> {
        if depth > NESTING_DEPTH_MAX {
            return None;
        }
        let o = doc.resolve(o);
        if let Some(name) = o.name() {
            if let Some(s) = Self::device(name) {
                return Self::stand_in(doc, name, resources).or_else(|| Some(s.clone()));
            }
            let spaces = doc.get(resources?, b"ColorSpace");
            let named = spaces.dict()?.raw(name)?;
            return Self::load_at(doc, named, resources, depth + 1);
        }
        let a = o.arr()?;
        let kind = doc.resolve(a.first()?);
        let kind = kind.name()?;
        let second = a.get(1).map_or(Obj::Null, |v| doc.resolve(v));
        let nums =
            |d: &Dict, k: &[u8], n: usize| doc.nums(&doc.get(d, k), n).filter(|v| v.len() == n);
        Some(Arc::new(match kind {
            b"CalGray" => Self::CalGray {
                gamma: second
                    .dict()
                    .and_then(|d| doc.num(d, b"Gamma"))
                    .unwrap_or(1.0),
            },
            b"CalRGB" => {
                let Some(d) = second.dict() else {
                    return Some(Arc::new(Self::Rgb));
                };
                let g = nums(d, b"Gamma", 3).unwrap_or(vec![1.0; 3]);
                let white = nums(d, b"WhitePoint", 3).unwrap_or(vec![1.0; 3]);
                let mut m = nums(d, b"Matrix", 9)
                    .unwrap_or(vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);
                for (i, v) in m.iter_mut().enumerate() {
                    if white[i % 3] > 0.0 {
                        *v /= white[i % 3];
                    }
                }
                Self::CalRgb {
                    gamma: [g[0], g[1], g[2]],
                    matrix: *m.first_chunk()?,
                }
            }
            b"Lab" => {
                let d = second.dict()?;
                let range = nums(d, b"Range", 4).unwrap_or(vec![-100.0, 100.0, -100.0, 100.0]);
                Self::Lab {
                    range: *range.first_chunk()?,
                }
            }
            b"ICCBased" => return Self::icc(doc, &second, resources, depth),
            b"Indexed" | b"I" => {
                let base = Self::load_short(doc, a.get(1)?, resources, depth + 1)?;
                let hival = doc.resolve(a.get(2)?).int()?.clamp(0, 255) as usize;
                let lookup = match doc.resolve(a.get(3)?) {
                    Obj::Str(s) => s.to_vec(),
                    Obj::Stream(s) => filter::decode_plain(doc, &s, 256 * COMPONENTS_MAX),
                    _ => Vec::new(),
                };
                let n = base.comps();
                let decode = base.default_decode(8);
                let mut table = Vec::with_capacity(hival + 1);
                let mut c = [0.0; COMPONENTS_MAX];
                for i in 0..=hival {
                    for (k, c) in c[..n].iter_mut().enumerate() {
                        let v = lookup.get(i * n + k).copied().unwrap_or(0);
                        let d = decode[k];
                        *c = d[0] + f64::from(v) / 255.0 * (d[1] - d[0]);
                    }
                    table.push(base.rgb(&c[..n]));
                }
                Self::Indexed { table }
            }
            b"Separation" | b"DeviceN" => {
                let (n, none) = match &second {
                    Obj::Arr(names) => (
                        names.len().clamp(1, COMPONENTS_MAX),
                        !names.is_empty()
                            && names.iter().all(|v| doc.resolve(v).name() == Some(b"None")),
                    ),
                    v => (1, v.name() == Some(b"None")),
                };
                Self::Tint(Tint {
                    n,
                    none,
                    base: Self::load_at(doc, a.get(2)?, resources, depth + 1)?,
                    funcs: Functions::load(doc, a.get(3)?)?,
                    lut: OnceLock::new(),
                })
            }
            b"Pattern" => Self::Pattern(
                a.get(1)
                    .and_then(|v| Self::load_at(doc, v, resources, depth + 1)),
            ),
            name => return Self::device(name).cloned(),
        }))
    }

    /// Like [`Self::load`], but knows the short names of inline images.
    pub(crate) fn load_short(
        doc: &Document,
        o: &Obj,
        resources: Option<&Dict>,
        depth: u32,
    ) -> Option<Arc<Self>> {
        let short: &[u8] = match doc.resolve(o).name() {
            Some(b"G") => b"DeviceGray",
            Some(b"RGB") => b"DeviceRGB",
            Some(b"CMYK") => b"DeviceCMYK",
            _ => return Self::load_at(doc, o, resources, depth),
        };
        // Resources may define the same names for themselves.
        Self::load_at(doc, o, resources, depth)
            .or_else(|| Self::stand_in(doc, short, resources))
            .or_else(|| Self::device(short).cloned())
    }

    fn icc(doc: &Document, o: &Obj, resources: Option<&Dict>, depth: u32) -> Option<Arc<Self>> {
        let s = o.stream()?;
        if let Some(v) = doc.stores.get::<Self>(&s.dict, 1) {
            return Some(v);
        }
        let n = doc.int(&s.dict, b"N");
        let fallback = || {
            if let Some(alt) = s.dict.raw(b"Alternate")
                && let Some(v) = Self::load_at(doc, alt, resources, depth + 1)
                && n.is_none_or(|n| n == v.comps() as i64)
                && !matches!(*v, Self::Pattern(_))
            {
                return Some(v);
            }
            Some(Arc::new(match n {
                Some(1) => Self::Gray,
                Some(3) | None => Self::Rgb,
                Some(4) => Self::Cmyk,
                _ => return None,
            }))
        };
        let data = filter::decode_plain(doc, s, PROFILE_BYTES_MAX);
        let intent = RenderingIntent::RelativeColorimetric;
        // With its darkest color as black, as other viewers have it.
        let v = match IccTransform::parse_compensated(&data, intent, data.len()) {
            Ok(t) if n.is_none_or(|n| n == t.components() as i64) => {
                let n = t.components();
                // Profiles that say what the device spaces already mean.
                let plain = match t.color_space() {
                    IccColorSpace::Gray => near(&t, &[0.5], [0.5; 3]),
                    IccColorSpace::Rgb => {
                        near(&t, &[0.5; 3], [0.5; 3])
                            && near(&t, &[0.8, 0.3, 0.1], [0.8, 0.3, 0.1])
                            && near(&t, &[0.1, 0.7, 0.4], [0.1, 0.7, 0.4])
                    }
                    IccColorSpace::Cmyk => true,
                };
                match t.color_space() {
                    IccColorSpace::Gray if plain => Arc::new(Self::Gray),
                    IccColorSpace::Rgb if plain => Arc::new(Self::Rgb),
                    IccColorSpace::Cmyk if cmyk_like(&t) => Arc::new(Self::Cmyk),
                    _ => Arc::new(Self::Icc {
                        profile: Box::new(t),
                        n,
                    }),
                }
            }
            _ => fallback()?,
        };
        doc.stores.keep(&s.dict, 1, v.clone());
        Some(v)
    }

    pub(crate) fn comps(&self) -> usize {
        match self {
            Self::Gray | Self::CalGray { .. } | Self::Indexed { .. } => 1,
            Self::Rgb | Self::CalRgb { .. } | Self::Lab { .. } => 3,
            Self::Cmyk => 4,
            Self::Icc { n, .. } => *n,
            Self::Tint(t) => t.n,
            Self::Pattern(base) => base.as_ref().map_or(0, |b| b.comps()),
        }
    }

    /// The color a `cs` operator starts with.
    pub(crate) fn initial(&self) -> Cow<'static, [f64]> {
        match self {
            Self::Gray => Cow::Borrowed(&[0.0]),
            Self::Rgb => Cow::Borrowed(&[0.0; 3]),
            Self::Cmyk | Self::Icc { n: 4, .. } => Cow::Borrowed(&[0.0, 0.0, 0.0, 1.0]),
            Self::Tint(t) => vec![1.0; t.n].into(),
            Self::Lab { range, .. } => vec![
                0.0,
                0.0f64.max(range[0]).min(range[1]),
                0.0f64.max(range[2]).min(range[3]),
            ]
            .into(),
            _ => vec![0.0; self.comps()].into(),
        }
    }

    /// What the samples of an image stand for.
    pub(crate) fn default_decode(&self, bits: u32) -> Vec<[f64; 2]> {
        match self {
            Self::Indexed { .. } => vec![[0.0, f64::from((1u32 << bits.min(16)) - 1)]],
            Self::Lab { range, .. } => {
                vec![[0.0, 100.0], [range[0], range[1]], [range[2], range[3]]]
            }
            _ => vec![[0.0, 1.0]; self.comps()],
        }
    }

    /// Whether painting in this space leaves no mark at all.
    pub(crate) const fn paints_nothing(&self) -> bool {
        matches!(self, Self::Tint(t) if t.none)
    }

    pub(crate) fn rgb(&self, c: &[f64]) -> Rgb {
        let at = |i: usize| c.get(i).copied().unwrap_or(0.0);
        let unit = |i: usize| at(i).max(0.0).min(1.0) as f32;
        match self {
            Self::Gray => [unit(0); 3],
            Self::Rgb => [unit(0), unit(1), unit(2)],
            Self::Cmyk => cmyk([unit(0), unit(1), unit(2), unit(3)]),
            Self::CalGray { gamma } => [to_srgb(f64::from(unit(0)).powf(*gamma)); 3],
            Self::CalRgb { gamma, matrix: m } => {
                let [a, b, c] = [0, 1, 2].map(|i| f64::from(unit(i)).powf(gamma[i]));
                xyz(
                    m[0] * a + m[3] * b + m[6] * c,
                    m[1] * a + m[4] * b + m[7] * c,
                    m[2] * a + m[5] * b + m[8] * c,
                )
            }
            Self::Lab { range, .. } => {
                let l = (at(0).max(0.0).min(100.0) + 16.0) / 116.0;
                let a = at(1).max(range[0]).min(range[1]);
                let b = at(2).max(range[2]).min(range[3]);
                let g = |v: f64| {
                    if v >= 6.0 / 29.0 {
                        v * v * v
                    } else {
                        108.0 / 841.0 * (v - 4.0 / 29.0)
                    }
                };
                xyz(g(l + a / 500.0), g(l), g(l - b / 200.0))
            }
            Self::Icc { profile, n } => {
                let mut v = [0.0f32; 4];
                for (i, v) in v[..*n].iter_mut().enumerate() {
                    *v = unit(i);
                }
                profile
                    .to_srgb(&v[..*n])
                    .map_or(BLACK, |c| c.map(|v| f32::from(v) / 255.0))
            }
            Self::Indexed { table, .. } => {
                let i = at(0).max(0.0).min((table.len() - 1) as f64);
                table[i as usize]
            }
            Self::Tint(t) => t.rgb(c),
            Self::Pattern(base) => base.as_ref().map_or(BLACK, |b| b.rgb(c)),
        }
    }
}

fn near(t: &IccTransform, c: &[f32], want: Rgb) -> bool {
    t.to_srgb(c).is_ok_and(|got| {
        got.iter()
            .zip(&want)
            .all(|(g, w)| (f32::from(*g) / 255.0 - w).abs() < 0.02)
    })
}

// Whether a CMYK profile is close to the press condition already assumed.
fn cmyk_like(t: &IccTransform) -> bool {
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 0.5],
        [0.5, 0.4, 0.4, 0.1],
        // Shadows, where papers and presses differ most.
        [0.0, 0.0, 0.0, 1.0],
        [0.7, 0.6, 0.6, 0.8],
    ]
    .iter()
    .all(|c| {
        let want = cmyk(*c);
        t.to_srgb(c).is_ok_and(|got| {
            got.iter()
                .zip(&want)
                .all(|(g, w)| (f32::from(*g) / 255.0 - w).abs() < 0.08)
        })
    })
}

/// How much an ink's color may change between the steps of its table.
const STEEP: f32 = 0.02;

impl Tint {
    fn rgb(&self, c: &[f64]) -> Rgb {
        if self.n > 1 {
            return self.exact(c);
        }
        // A single ink: a table is exact enough and much faster.
        let lut = self.lut.get_or_init(|| vec![OnceLock::new(); 1025]);
        let step = |i: usize| *lut[i].get_or_init(|| self.exact(&[i as f64 / 1024.0]));
        let v = c.first().copied().unwrap_or(0.0).max(0.0).min(1.0) * 1024.0;
        let i = (v as usize).min(1023);
        let f = (v - i as f64) as f32;
        let (a, b) = (step(i), step(i + 1));
        // Where the color changes this fast it may do so at once.
        if (0..3).any(|k| (a[k] - b[k]).abs() > STEEP) {
            return self.exact(c);
        }
        [0, 1, 2].map(|k| a[k] + (b[k] - a[k]) * f)
    }
    fn exact(&self, c: &[f64]) -> Rgb {
        let n = self.base.comps().min(COMPONENTS_MAX);
        let mut out = [0.0; COMPONENTS_MAX];
        self.funcs.eval(&c[..c.len().min(self.n)], &mut out[..n]);
        self.base.rgb(&out[..n])
    }
}
