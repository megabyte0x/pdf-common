//! Bounded PDF color spaces (`Indexed`, `CalGray`, `Lab`, `IccRgb`, `IccTransform`,
//! `Separation`, `DeviceN`) and checked PDF functions (Types 0, 2, 3, and 4).
//!
//! Callers resolve PDF objects and apply image `Decode` arrays before conversion.
//! `DeviceCMYK` remains separate from ICC CMYK transforms.

use std::fmt;

mod encode;
mod function;
mod icc;
mod tint;

pub(crate) use encode::srgb;

pub use function::{
    Function, MAX_FUNCTION_BYTES, MAX_FUNCTION_DEPTH, MAX_FUNCTION_INPUTS, MAX_FUNCTION_OUTPUTS,
    MAX_FUNCTION_VALUES, MAX_PS_NESTING, MAX_PS_PROGRAM_BYTES, MAX_PS_STACK, MAX_PS_STEPS,
    MAX_PS_TOKENS, MAX_SAMPLED_INPUTS, MAX_STITCH_FUNCTIONS, SampledParams, StitchingParams,
};
pub use icc::{
    IccColorSpace, IccRgb, IccTransform, MAX_CLUT_NODES, MAX_CURVE_SAMPLES, MAX_LUT_ENTRIES,
    MAX_PROFILE_BYTES, RenderingIntent,
};
pub use tint::{
    AlternateSpace, ColorSpace, DeviceN, MAX_COLORANT_NAME_BYTES, MAX_DEVICEN_COMPONENTS,
    Separation,
};

/// Failure to construct or sample a color space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Invalid parameters, lookup length or sample.
    Malformed,
    /// A valid feature outside the supported color spaces.
    Unsupported,
    /// A color resource exceeds its size limit or storage is unavailable.
    Limit,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Malformed => "invalid profile, color parameter or sample",
            Self::Unsupported => "unsupported color transform",
            Self::Limit => "color resource limit exceeded",
        })
    }
}

impl std::error::Error for Error {}

/// An Indexed space with a `DeviceRGB` base.
#[derive(Clone, Debug)]
pub struct Indexed {
    entries: Vec<[u8; 3]>,
}

impl Indexed {
    /// Copies the RGB triples for indices zero through `hival`, inclusive.
    ///
    /// # Errors
    /// Rejects indices above 255, unavailable storage and lookup length mismatches.
    pub fn new(hival: usize, lookup: &[u8]) -> Result<Self, Error> {
        const MAX_ENTRIES: usize = 256;
        if hival >= MAX_ENTRIES {
            return Err(Error::Limit);
        }
        let count = hival + 1;
        if lookup.len() != count * 3 {
            return Err(Error::Malformed);
        }
        let mut entries = Vec::new();
        entries.try_reserve_exact(count).map_err(|_| Error::Limit)?;
        entries.extend_from_slice(lookup.as_chunks::<3>().0);
        Ok(Self { entries })
    }

    /// Highest valid palette index.
    #[must_use]
    pub fn hival(&self) -> u8 {
        (self.entries.len() - 1) as u8
    }

    /// Rounds a decoded index in palette units and clips it to the palette.
    ///
    /// # Errors
    /// Rejects nonfinite indices.
    pub fn rgb(&self, index: f32) -> Result<[u8; 3], Error> {
        if !index.is_finite() {
            return Err(Error::Malformed);
        }
        let index = index.clamp(0., self.hival() as f32).round() as usize;
        Ok(self.entries[index])
    }
}

/// A calibrated gray space with zero black point and a D65 output white.
#[derive(Clone, Copy, Debug)]
pub struct CalGray {
    gamma: f64,
}

impl CalGray {
    /// Validates the XYZ reference points and tone exponent.
    /// Supply zero black and unit gamma for absent PDF parameters.
    ///
    /// # Errors
    /// White must have positive X and Z and unit Y. Black must be nonnegative.
    /// Gamma must be positive. All parameters must be finite.
    /// Nonzero black points are unsupported.
    pub fn new(white: [f32; 3], black: [f32; 3], gamma: f32) -> Result<Self, Error> {
        if !white.iter().all(|v| v.is_finite() && *v > 0.)
            || white[1].to_bits() != 1_f32.to_bits()
            || !black.iter().all(|v| v.is_finite() && *v >= 0.)
            || !gamma.is_finite()
            || gamma <= 0.
        {
            return Err(Error::Malformed);
        }
        if black.iter().any(|v| *v > 0.) {
            return Err(Error::Unsupported);
        }
        Ok(Self {
            gamma: gamma.into(),
        })
    }

    /// Clips a decoded gray component to the unit interval and encodes sRGB.
    ///
    /// # Errors
    /// Rejects nonfinite samples.
    pub fn rgb(&self, gray: f32) -> Result<[u8; 3], Error> {
        if !gray.is_finite() {
            return Err(Error::Malformed);
        }
        // CalGray XYZ = white * gray^gamma. Linear white adaptation maps this
        // to D65 * gray^gamma, and the sRGB matrix maps D65 to (1, 1, 1).
        let linear = f64::from(gray.clamp(0., 1.)).powf(self.gamma);
        Ok([srgb(linear); 3])
    }
}

/// CIE 1976 `L*a*b*` color space with Bradford chromatic adaptation to D65 sRGB.
///
/// Follows PDF 1.7 §8.6.5.4: `L*` is clamped to `[0, 100]`, `a*` and `b*` are
/// clamped to the validated `Range` `[a_min, a_max, b_min, b_max]`, and XYZ
/// relative to `WhitePoint` is chromatically adapted to sRGB D65.
///
/// ```
/// use pdfc_color::Lab;
///
/// let lab = Lab::new([0.96422, 1.0, 0.82521], [0.0; 3], [-100.0, 100.0, -100.0, 100.0])?;
/// assert_eq!(lab.to_srgb([0.0, 0.0, 0.0])?, [0, 0, 0]);
/// assert_eq!(lab.to_srgb([100.0, 0.0, 0.0])?, [255, 255, 255]);
/// # Ok::<(), pdfc_color::Error>(())
/// ```
#[derive(Clone, Copy, Debug)]
pub struct Lab {
    white: [f64; 3],
    range: [f32; 4],
    /// Pre-folded `XYZ_TO_LINEAR_SRGB * BRADFORD(white -> D65)` matrix.
    xyz_to_linear: [[f64; 3]; 3],
}

impl Lab {
    /// Validates the XYZ reference points and `a*`/`b*` ranges and builds the
    /// Bradford adaptation matrix to D65 sRGB.
    ///
    /// Supply `[0.0; 3]` for an absent PDF `BlackPoint` and
    /// `[-100.0, 100.0, -100.0, 100.0]` for an absent PDF `Range`.
    /// Per PDF 1.7 §8.6.5.4, `BlackPoint` is validated against `WhitePoint`
    /// (`0 <= black[i] < white[i]`) and `Lab` to XYZ conversion uses `WhitePoint`.
    ///
    /// # Errors
    /// Rejects nonfinite parameters, nonpositive `white` X/Z, non-unit `white` Y,
    /// negative or `>= white` `black` components, inverted `range` bounds
    /// (`a_min > a_max` or `b_min > b_max`), or physically degenerate white points
    /// whose Bradford cone response is nonpositive.
    pub fn new(white: [f32; 3], black: [f32; 3], range: [f32; 4]) -> Result<Self, Error> {
        if !white.iter().all(|v| v.is_finite() && *v > 0.)
            || white[1].to_bits() != 1_f32.to_bits()
            || !black
                .iter()
                .zip(white.iter())
                .all(|(b, w)| b.is_finite() && *b >= 0. && *b < *w)
            || !range.iter().all(|v| v.is_finite())
            || range[0] > range[1]
            || range[2] > range[3]
        {
            return Err(Error::Malformed);
        }
        let white_f64 = white.map(f64::from);
        let adapt = bradford_adapt(white_f64, D65).ok_or(Error::Malformed)?;
        let xyz_to_linear = mat3_mul(XYZ_TO_LINEAR_SRGB, adapt);
        Ok(Self {
            white: white_f64,
            range,
            xyz_to_linear,
        })
    }

    /// Validated `[a_min, a_max, b_min, b_max]` range.
    ///
    /// Callers can use this to build the default PDF image `Decode` array
    /// `[0, 100, a_min, a_max, b_min, b_max]`.
    #[must_use]
    pub fn range(&self) -> [f32; 4] {
        self.range
    }

    /// Clips `[L*, a*, b*]` to `[0, 100]` and `range`, adapts to D65, and encodes straight sRGB.
    ///
    /// # Errors
    /// Rejects nonfinite samples.
    pub fn to_srgb(&self, lab: [f32; 3]) -> Result<[u8; 3], Error> {
        if !lab.iter().all(|v| v.is_finite()) {
            return Err(Error::Malformed);
        }
        let l = f64::from(lab[0]).clamp(0., 100.);
        let a = f64::from(lab[1]).clamp(f64::from(self.range[0]), f64::from(self.range[1]));
        let b = f64::from(lab[2]).clamp(f64::from(self.range[2]), f64::from(self.range[3]));
        let xyz = lab_to_xyz(l, a, b, self.white);
        let linear = mat3_vec(self.xyz_to_linear, xyz);
        Ok(linear.map(srgb))
    }

    /// Alias of [`Self::to_srgb`] matching [`CalGray::rgb`] and [`IccRgb::rgb`].
    ///
    /// # Errors
    /// Rejects nonfinite samples.
    pub fn rgb(&self, lab: [f32; 3]) -> Result<[u8; 3], Error> {
        self.to_srgb(lab)
    }

    /// Converts packed 8-bit Lab pixels to straight sRGB, three bytes per pixel.
    ///
    /// Samples are decoded with the default PDF `Decode` array for Lab images
    /// (PDF 1.7 §8.9.5.2): `L* = byte * 100 / 255`, and `a*`/`b*` map the byte
    /// range linearly onto this space's `Range`. The arithmetic is `f32`; a
    /// pixel can differ from [`Self::to_srgb`] by one level in a channel.
    ///
    /// # Errors
    /// Rejects buffers whose lengths differ or are not a multiple of three.
    pub fn convert_u8(&self, src: &[u8], dst: &mut [u8]) -> Result<(), Error> {
        #[allow(
            clippy::inline_always,
            reason = "Per-lane inverse Lab f in vectorized Lab::convert_u8 loop"
        )]
        #[inline(always)]
        fn inv_f(x: f32) -> f32 {
            const THRESHOLD: f32 = 6.0 / 29.0;
            const SLOPE: f32 = 108.0 / 841.0;
            const INTERCEPT: f32 = -(4.0 / 29.0) * (108.0 / 841.0);
            let cube = x * x * x;
            let line = encode::fma(x, SLOPE, INTERCEPT);
            if x >= THRESHOLD { cube } else { line }
        }

        if src.len() != dst.len() || !src.len().is_multiple_of(3) {
            return Err(Error::Malformed);
        }
        let r = self.range.map(f64::from);
        // f = scale * byte + offset for fy, and the a*/b* terms added to it for fx and fz.
        let (kl, cl) = ((100.0 / 255.0 / 116.0) as f32, (16.0 / 116.0) as f32);
        let (ka, ca) = (
            ((r[1] - r[0]) / 255.0 / 500.0) as f32,
            (r[0] / 500.0) as f32,
        );
        let (kb, cb) = (
            (-(r[3] - r[2]) / 255.0 / 200.0) as f32,
            (-r[2] / 200.0) as f32,
        );
        // xyz_to_linear with the white point folded into its columns.
        let m: [[f32; 3]; 3] = std::array::from_fn(|i| {
            std::array::from_fn(|j| (self.xyz_to_linear[i][j] * self.white[j]) as f32)
        });
        let mut linear = [[0.0_f32; 4]; encode::BLOCK];
        for (s, d) in src
            .chunks(3 * encode::BLOCK)
            .zip(dst.chunks_mut(3 * encode::BLOCK))
        {
            for (&[l, a, b], q) in s.as_chunks::<3>().0.iter().zip(&mut linear) {
                let fy = encode::fma(f32::from(l), kl, cl);
                let fx = fy + encode::fma(f32::from(a), ka, ca);
                let fz = fy + encode::fma(f32::from(b), kb, cb);
                let (x, y, z) = (inv_f(fx), inv_f(fy), inv_f(fz));
                *q = [
                    encode::to_bins(encode::fma(
                        m[0][2],
                        z,
                        encode::fma(m[0][1], y, m[0][0] * x),
                    )),
                    encode::to_bins(encode::fma(
                        m[1][2],
                        z,
                        encode::fma(m[1][1], y, m[1][0] * x),
                    )),
                    encode::to_bins(encode::fma(
                        m[2][2],
                        z,
                        encode::fma(m[2][1], y, m[2][0] * x),
                    )),
                    0.0,
                ];
            }
            for (q, d) in linear.iter().zip(d.as_chunks_mut::<3>().0) {
                *d = [
                    encode::srgb_bins(q[0]),
                    encode::srgb_bins(q[1]),
                    encode::srgb_bins(q[2]),
                ];
            }
        }
        Ok(())
    }
}

/// ICC D50 PCS illuminant (`0x0000F6D6`, `0x00010000`, `0x0000D32D` in s15Fixed16).
pub(crate) const D50_ICC: [f64; 3] = [
    0x0000_F6D6 as f64 / 65536.,
    1.0,
    0x0000_D32D as f64 / 65536.,
];

/// Standard CIE D65 sRGB white point.
pub(crate) const D65: [f64; 3] = [0.950_47, 1.0, 1.088_83];

const BRADFORD: [[f64; 3]; 3] = [
    [0.8951, 0.2664, -0.1614],
    [-0.7502, 1.7135, 0.0367],
    [0.0389, -0.0685, 1.0296],
];

pub(crate) const XYZ_TO_LINEAR_SRGB: [[f64; 3]; 3] = [
    [3.240_454_2, -1.537_138_5, -0.498_531_4],
    [-0.969_266_0, 1.876_010_8, 0.041_556_0],
    [0.055_643_4, -0.204_025_9, 1.057_225_2],
];

/// Bradford D50-to-D65 adaptation matrix.
pub(crate) const BRADFORD_D50_TO_D65: [[f64; 3]; 3] = [
    [0.955_576_6, -0.023_039_3, 0.063_163_6],
    [-0.028_289_5, 1.009_941_6, 0.021_007_7],
    [0.012_298_2, -0.020_483_0, 1.329_909_8],
];

pub(crate) fn mat3_vec(m: [[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

pub(crate) fn mat3_mul(a: [[f64; 3]; 3], b: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let mut out = [[0.; 3]; 3];
    for r in 0..3 {
        for c in 0..3 {
            out[r][c] = a[r][0] * b[0][c] + a[r][1] * b[1][c] + a[r][2] * b[2][c];
        }
    }
    out
}

fn mat3_inv(m: [[f64; 3]; 3]) -> Option<[[f64; 3]; 3]> {
    let [a, b, c] = m[0];
    let [d, e, f] = m[1];
    let [g, h, i] = m[2];
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    if !det.is_finite() || det.abs() < 1e-12 {
        return None;
    }
    Some([
        [
            (e * i - f * h) / det,
            (c * h - b * i) / det,
            (b * f - c * e) / det,
        ],
        [
            (f * g - d * i) / det,
            (a * i - c * g) / det,
            (c * d - a * f) / det,
        ],
        [
            (d * h - e * g) / det,
            (b * g - a * h) / det,
            (a * e - b * d) / det,
        ],
    ])
}

/// Computes the Bradford chromatic adaptation matrix from `src_white` to `dst_white`.
pub(crate) fn bradford_adapt(src_white: [f64; 3], dst_white: [f64; 3]) -> Option<[[f64; 3]; 3]> {
    let src_cone = mat3_vec(BRADFORD, src_white);
    let dst_cone = mat3_vec(BRADFORD, dst_white);
    if src_cone.iter().any(|&v| !v.is_finite() || v <= 1e-6)
        || dst_cone.iter().any(|&v| !v.is_finite() || v <= 1e-6)
    {
        return None;
    }
    let scale = [
        [dst_cone[0] / src_cone[0], 0., 0.],
        [0., dst_cone[1] / src_cone[1], 0.],
        [0., 0., dst_cone[2] / src_cone[2]],
    ];
    let inv = mat3_inv(BRADFORD)?;
    Some(mat3_mul(inv, mat3_mul(scale, BRADFORD)))
}

pub(crate) fn lab_to_xyz(l: f64, a: f64, b: f64, white: [f64; 3]) -> [f64; 3] {
    fn inv_f(x: f64) -> f64 {
        const THRESHOLD: f64 = 6. / 29.;
        if x >= THRESHOLD {
            x * x * x
        } else {
            (108. / 841.) * (x - 4. / 29.)
        }
    }
    let m = (l + 16.) / 116.;
    [
        white[0] * inv_f(m + a / 500.),
        white[1] * inv_f(m),
        white[2] * inv_f(m - b / 200.),
    ]
}
