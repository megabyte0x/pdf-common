//! `Separation`, bounded `DeviceN`, and non-recursive alternate color spaces
//! (PDF 1.7 §8.6.6.4–§8.6.6.5).

use crate::{CalGray, Error, Function, IccRgb, IccTransform, Indexed, Lab};
use Error::{Limit, Malformed};

/// Maximum number of colorant components in a [`DeviceN`] color space.
pub const MAX_DEVICEN_COMPONENTS: usize = 16;
/// Maximum byte length of a single colorant name in [`Separation`] or [`DeviceN`].
pub const MAX_COLORANT_NAME_BYTES: usize = 256;

fn unit_u8(v: f32) -> u8 {
    (v.clamp(0., 1.) * 255.).round() as u8
}

/// Non-recursive alternate color space permitted by PDF 1.7 §8.6.6.4–§8.6.6.5.
///
/// `Indexed`, `Pattern`, `Separation`, and `DeviceN` are disallowed as alternate
/// spaces. Use [`AlternateSpace::try_from`] on [`ColorSpace`] to enforce this
/// boundary at runtime when resolving PDF objects.
#[derive(Clone, Debug)]
pub enum AlternateSpace {
    /// Uncalibrated `DeviceGray` (1 component).
    DeviceGray,
    /// Uncalibrated `DeviceRGB` (3 components).
    DeviceRgb,
    /// Uncalibrated `DeviceCMYK` (4 components), kept separate from ICC CMYK.
    DeviceCmyk,
    /// Calibrated grayscale (`CalGray`, 1 component).
    CalGray(CalGray),
    /// CIE `L*a*b*` (`Lab`, 3 components).
    Lab(Lab),
    /// Legacy RGB matrix/TRC ICC transform (`IccRgb`, 3 components).
    IccRgb(IccRgb),
    /// General Gray/RGB/CMYK ICC transform (`IccTransform`, 1, 3, or 4 components).
    Icc(IccTransform),
}

impl AlternateSpace {
    /// Number of components expected by this alternate color space.
    #[must_use]
    pub fn components(&self) -> usize {
        match self {
            Self::DeviceGray | Self::CalGray(_) => 1,
            Self::DeviceRgb | Self::Lab(_) | Self::IccRgb(_) => 3,
            Self::DeviceCmyk => 4,
            Self::Icc(t) => t.components(),
        }
    }

    /// Converts `self.components()` decoded alternate components to straight 8-bit sRGB.
    ///
    /// `DeviceCMYK` uses the standard ISO 32000-2 §10.4.2.4 uncalibrated conversion
    /// (`1 - min(1, C + K)`). Callers that apply a custom `DeviceCMYK` model can inspect
    /// [`Separation::alternate`] / [`DeviceN::alternate`] and use `eval_alternate` directly.
    ///
    /// # Errors
    /// Rejects wrong component counts or nonfinite components with [`Error::Malformed`].
    pub fn to_srgb(&self, components: &[f32]) -> Result<[u8; 3], Error> {
        if components.len() != self.components() || !components.iter().all(|v| v.is_finite()) {
            return Err(Malformed);
        }
        match self {
            Self::DeviceGray => Ok([unit_u8(components[0]); 3]),
            Self::DeviceRgb => Ok([
                unit_u8(components[0]),
                unit_u8(components[1]),
                unit_u8(components[2]),
            ]),
            Self::DeviceCmyk => {
                let k = components[3].clamp(0., 1.);
                let r = 1. - (components[0].clamp(0., 1.) + k).min(1.);
                let g = 1. - (components[1].clamp(0., 1.) + k).min(1.);
                let b = 1. - (components[2].clamp(0., 1.) + k).min(1.);
                Ok([unit_u8(r), unit_u8(g), unit_u8(b)])
            }
            Self::CalGray(p) => p.rgb(components[0]),
            Self::Lab(p) => p.to_srgb([components[0], components[1], components[2]]),
            Self::IccRgb(p) => p.rgb([components[0], components[1], components[2]]),
            Self::Icc(p) => p.to_srgb(components),
        }
    }
}

/// Unified PDF color space enum covering device, CIE, ICC, indexed, and tint spaces.
///
/// Converting into [`AlternateSpace`] via [`TryFrom`] rejects `Indexed`, `Separation`,
/// and `DeviceN` with [`Error::Malformed`] to prevent recursive or illegal alternates.
#[derive(Clone, Debug)]
pub enum ColorSpace {
    /// Uncalibrated `DeviceGray`.
    DeviceGray,
    /// Uncalibrated `DeviceRGB`.
    DeviceRgb,
    /// Uncalibrated `DeviceCMYK`.
    DeviceCmyk,
    /// Palette `Indexed` space.
    Indexed(Indexed),
    /// Calibrated grayscale (`CalGray`).
    CalGray(CalGray),
    /// CIE `L*a*b*`.
    Lab(Lab),
    /// Legacy RGB matrix/TRC ICC transform.
    IccRgb(IccRgb),
    /// General Gray/RGB/CMYK ICC transform.
    Icc(IccTransform),
    /// Single-colorant `Separation` space.
    Separation(Box<Separation>),
    /// Multi-colorant `DeviceN` space.
    DeviceN(Box<DeviceN>),
}

impl ColorSpace {
    /// Number of input components expected by this color space.
    #[must_use]
    pub fn components(&self) -> usize {
        match self {
            Self::DeviceGray | Self::Indexed(_) | Self::CalGray(_) | Self::Separation(_) => 1,
            Self::DeviceRgb | Self::Lab(_) | Self::IccRgb(_) => 3,
            Self::DeviceCmyk => 4,
            Self::Icc(t) => t.components(),
            Self::DeviceN(d) => d.components(),
        }
    }

    /// Converts `self.components()` decoded samples to straight 8-bit sRGB.
    ///
    /// # Errors
    /// Rejects wrong component counts or nonfinite components with [`Error::Malformed`],
    /// and propagates tint-function evaluation errors.
    pub fn to_srgb(&self, components: &[f32]) -> Result<[u8; 3], Error> {
        if components.len() != self.components() || !components.iter().all(|v| v.is_finite()) {
            return Err(Malformed);
        }
        match self {
            Self::DeviceGray => AlternateSpace::DeviceGray.to_srgb(components),
            Self::DeviceRgb => AlternateSpace::DeviceRgb.to_srgb(components),
            Self::DeviceCmyk => AlternateSpace::DeviceCmyk.to_srgb(components),
            Self::Indexed(p) => p.rgb(components[0]),
            Self::CalGray(p) => p.rgb(components[0]),
            Self::Lab(p) => p.to_srgb([components[0], components[1], components[2]]),
            Self::IccRgb(p) => p.rgb([components[0], components[1], components[2]]),
            Self::Icc(p) => p.to_srgb(components),
            Self::Separation(s) => s.to_srgb(components[0]),
            Self::DeviceN(d) => d.to_srgb(components),
        }
    }
}

impl TryFrom<ColorSpace> for AlternateSpace {
    type Error = Error;

    fn try_from(space: ColorSpace) -> Result<Self, Error> {
        match space {
            ColorSpace::DeviceGray => Ok(Self::DeviceGray),
            ColorSpace::DeviceRgb => Ok(Self::DeviceRgb),
            ColorSpace::DeviceCmyk => Ok(Self::DeviceCmyk),
            ColorSpace::CalGray(p) => Ok(Self::CalGray(p)),
            ColorSpace::Lab(p) => Ok(Self::Lab(p)),
            ColorSpace::IccRgb(p) => Ok(Self::IccRgb(p)),
            ColorSpace::Icc(p) => Ok(Self::Icc(p)),
            ColorSpace::Indexed(_) | ColorSpace::Separation(_) | ColorSpace::DeviceN(_) => {
                Err(Malformed)
            }
        }
    }
}

/// PDF `Separation` color space (PDF 1.7 §8.6.6.4).
///
/// Maps a single tint in `[0, 1]` (where `0.0` is lightest/no ink and `1.0` is full
/// colorant; PDF initial color is `1.0`) through a checked tint transform into a
/// non-recursive [`AlternateSpace`].
///
/// ```
/// use pdfc_color::{AlternateSpace, Function, Separation};
///
/// let tint = Function::exponential([0.0, 1.0], None, &[1.0, 1.0, 1.0], &[0.0, 0.5, 1.0], 1.0)?;
/// let spot = Separation::new(b"SpotBlue", AlternateSpace::DeviceRgb, tint)?;
/// assert_eq!(spot.to_srgb(0.0)?, [255, 255, 255]);
/// assert_eq!(spot.to_srgb(1.0)?, [0, 128, 255]);
/// # Ok::<(), pdfc_color::Error>(())
/// ```
#[derive(Clone, Debug)]
pub struct Separation {
    name: Vec<u8>,
    alternate: AlternateSpace,
    tint_transform: Function,
}

impl Separation {
    /// Validates the colorant name, alternate space, and 1-to-N tint transform.
    ///
    /// # Errors
    /// Rejects empty colorant names, mismatched function arity, or tint domains not
    /// covering `[0, 1]` with [`Error::Malformed`], and names exceeding
    /// [`MAX_COLORANT_NAME_BYTES`] with [`Error::Limit`].
    pub fn new(
        name: &[u8],
        alternate: AlternateSpace,
        tint_transform: Function,
    ) -> Result<Self, Error> {
        if name.is_empty() {
            return Err(Malformed);
        }
        if name.len() > MAX_COLORANT_NAME_BYTES {
            return Err(Limit);
        }
        if tint_transform.inputs() != 1 || tint_transform.outputs() != alternate.components() {
            return Err(Malformed);
        }
        let [d0, d1] = tint_transform.domain()[0];
        if d0 > 0. || d1 < 1. {
            return Err(Malformed);
        }
        Ok(Self {
            name: name.to_vec(),
            alternate,
            tint_transform,
        })
    }

    /// Colorant name bytes.
    #[must_use]
    pub fn name(&self) -> &[u8] {
        &self.name
    }

    /// Returns `true` when the colorant is the special `/None` separation (paints nothing).
    #[must_use]
    pub fn is_none(&self) -> bool {
        self.name == b"None"
    }

    /// Returns `true` when the colorant is the special `/All` separation.
    #[must_use]
    pub fn is_all(&self) -> bool {
        self.name == b"All"
    }

    /// Alternate color space receiving tint transform outputs.
    #[must_use]
    pub fn alternate(&self) -> &AlternateSpace {
        &self.alternate
    }

    /// Checked tint transform function mapping `[0, 1]` into `self.alternate()`.
    #[must_use]
    pub fn tint_transform(&self) -> &Function {
        &self.tint_transform
    }

    /// Evaluates `tint` (clamped to `[0, 1]`) into `out[..n]` without allocating,
    /// returning the alternate component count `n`.
    ///
    /// # Errors
    /// Rejects nonfinite `tint`, too-short `out`, and tint function evaluation errors.
    pub fn eval_alternate(&self, tint: f32, out: &mut [f32]) -> Result<usize, Error> {
        let n = self.alternate.components();
        if !tint.is_finite() || out.len() < n {
            return Err(Malformed);
        }
        self.tint_transform
            .eval_into(&[tint.clamp(0., 1.)], &mut out[..n])?;
        Ok(n)
    }

    /// Evaluates `tint` (clamped to `[0, 1]`) and converts through `self.alternate()`
    /// to straight 8-bit sRGB.
    ///
    /// # Errors
    /// Rejects nonfinite `tint` and propagates tint function or alternate errors.
    pub fn to_srgb(&self, tint: f32) -> Result<[u8; 3], Error> {
        let mut buf = [0.; 4];
        let n = self.eval_alternate(tint, &mut buf)?;
        self.alternate.to_srgb(&buf[..n])
    }
}

/// Bounded PDF `DeviceN` color space (PDF 1.7 §8.6.6.5).
///
/// Maps `1..=MAX_DEVICEN_COMPONENTS` tints in `[0, 1]` (PDF initial color is all `1.0`)
/// through a checked tint transform into a non-recursive [`AlternateSpace`].
#[derive(Clone, Debug)]
pub struct DeviceN {
    names: Vec<Vec<u8>>,
    alternate: AlternateSpace,
    tint_transform: Function,
}

impl DeviceN {
    /// Validates the colorant names, alternate space, and N-to-M tint transform.
    ///
    /// Per PDF 1.7 §8.6.6.5, `/All` is forbidden, non-`/None` colorant names must be
    /// distinct, and every tint domain must cover `[0, 1]`.
    ///
    /// # Errors
    /// Rejects empty `names`, empty colorant names, `/All`, duplicate non-`/None` names,
    /// mismatched function arity, or invalid tint domains with [`Error::Malformed`], and
    /// counts above [`MAX_DEVICEN_COMPONENTS`] or names above [`MAX_COLORANT_NAME_BYTES`]
    /// with [`Error::Limit`].
    pub fn new(
        names: &[&[u8]],
        alternate: AlternateSpace,
        tint_transform: Function,
    ) -> Result<Self, Error> {
        if names.is_empty() {
            return Err(Malformed);
        }
        if names.len() > MAX_DEVICEN_COMPONENTS {
            return Err(Limit);
        }
        for (i, &name) in names.iter().enumerate() {
            if name.is_empty() || name == b"All" {
                return Err(Malformed);
            }
            if name.len() > MAX_COLORANT_NAME_BYTES {
                return Err(Limit);
            }
            if name != b"None" && names[..i].contains(&name) {
                return Err(Malformed);
            }
        }
        if tint_transform.inputs() != names.len()
            || tint_transform.outputs() != alternate.components()
        {
            return Err(Malformed);
        }
        for &[d0, d1] in tint_transform.domain() {
            if d0 > 0. || d1 < 1. {
                return Err(Malformed);
            }
        }
        let owned = names.iter().map(|n| n.to_vec()).collect();
        Ok(Self {
            names: owned,
            alternate,
            tint_transform,
        })
    }

    /// Colorant names in component order.
    #[must_use]
    pub fn names(&self) -> &[Vec<u8>] {
        &self.names
    }

    /// Number of colorant tint components.
    #[must_use]
    pub fn components(&self) -> usize {
        self.names.len()
    }

    /// Returns `true` when every colorant name is `/None` (paints nothing).
    #[must_use]
    pub fn all_none(&self) -> bool {
        self.names.iter().all(|n| n == b"None")
    }

    /// Alternate color space receiving tint transform outputs.
    #[must_use]
    pub fn alternate(&self) -> &AlternateSpace {
        &self.alternate
    }

    /// Checked tint transform function mapping `self.components()` tints into `self.alternate()`.
    #[must_use]
    pub fn tint_transform(&self) -> &Function {
        &self.tint_transform
    }

    /// Evaluates `self.components()` tints (clamped to `[0, 1]`) into `out[..n]`
    /// without allocating, returning the alternate component count `n`.
    ///
    /// # Errors
    /// Rejects wrong `tints` length, nonfinite tints, too-short `out`, and tint function errors.
    pub fn eval_alternate(&self, tints: &[f32], out: &mut [f32]) -> Result<usize, Error> {
        let n = self.alternate.components();
        if tints.len() != self.names.len() || out.len() < n || !tints.iter().all(|v| v.is_finite())
        {
            return Err(Malformed);
        }
        let mut clamped = [0.; MAX_DEVICEN_COMPONENTS];
        for (dst, &src) in clamped[..tints.len()].iter_mut().zip(tints) {
            *dst = src.clamp(0., 1.);
        }
        self.tint_transform
            .eval_into(&clamped[..tints.len()], &mut out[..n])?;
        Ok(n)
    }

    /// Evaluates `self.components()` tints (clamped to `[0, 1]`) and converts through
    /// `self.alternate()` to straight 8-bit sRGB.
    ///
    /// # Errors
    /// Rejects wrong `tints` length, nonfinite tints, and propagates function or alternate errors.
    pub fn to_srgb(&self, tints: &[f32]) -> Result<[u8; 3], Error> {
        let mut buf = [0.; 4];
        let n = self.eval_alternate(tints, &mut buf)?;
        self.alternate.to_srgb(&buf[..n])
    }
}
