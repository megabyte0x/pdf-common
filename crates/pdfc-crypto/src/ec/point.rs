//! Points of a short Weierstrass curve `y² = x³ + ax + b`.

use crate::bigint;
use crate::field::{Field, invert_each};

/// Width of the non-adjacent form of the generator's scalar: its table is
/// built once for each curve.
pub(super) const GENERATOR_WINDOW: u32 = 8;
/// Width of the non-adjacent form of the public key's scalar: its table is
/// built for each signature.
pub(super) const POINT_WINDOW: u32 = 5;
/// Points in those tables: the odd multiples below half the window.
const GENERATOR_POINTS: usize = 1 << (GENERATOR_WINDOW - 2);
pub(super) const POINT_POINTS: usize = 1 << (POINT_WINDOW - 2);

/// A point by its coordinates, which the point at infinity has not.
pub(super) struct Affine<F: Field> {
    pub(super) x: F::Element,
    pub(super) y: F::Element,
}

/// A point in Jacobian coordinates `(X : Y : Z)`, standing for the affine
/// point `(X/Z², Y/Z³)`; `Z = 0` is the point at infinity.
pub(super) struct Jacobian<F: Field> {
    pub(super) x: F::Element,
    pub(super) y: F::Element,
    pub(super) z: F::Element,
}

/// A point to be added more than once, with the powers of Z that an
/// addition needs.
struct Addend<F: Field> {
    point: Jacobian<F>,
    zz: F::Element,
    zzz: F::Element,
}

// Derived implementations would ask for `F: Copy`.
impl<F: Field> Clone for Affine<F> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<F: Field> Copy for Affine<F> {}
impl<F: Field> Clone for Jacobian<F> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<F: Field> Copy for Jacobian<F> {}

/// The group law of one curve.
pub(super) struct Arithmetic<F: Field> {
    pub(super) field: F,
    a: F::Element,
    b: F::Element,
    /// Whether `a = -3`, for which doubling is cheaper.
    a_is_minus_three: bool,
    /// The odd multiples `G, 3G, 5G, …` of the generator.
    generator_multiples: Vec<Affine<F>>,
}

impl<F: Field> Arithmetic<F> {
    pub(super) fn new(field: F, a: F::Element, b: F::Element, generator: &Affine<F>) -> Self {
        let one = field.one();
        let three = field.add(&field.add(&one, &one), &one);
        let mut out = Self {
            a_is_minus_three: field.is_zero(&field.add(&a, &three)),
            field,
            a,
            b,
            generator_multiples: Vec::new(),
        };
        let multiples: [_; GENERATOR_POINTS] = out.odd_multiples(generator);
        out.generator_multiples = out.to_affine(&multiples);
        out
    }

    /// The odd multiples of the generator that are kept.
    #[cfg(any(test, all(target_arch = "x86_64", pdfc_avx512)))]
    pub(super) fn generator_multiples(&self) -> &[Affine<F>] {
        &self.generator_multiples
    }

    /// `x³ + ax + b`.
    pub(super) fn y_squared(&self, x: &F::Element) -> F::Element {
        let f = &self.field;
        f.add(&f.mul(&f.add(&f.square(x), &self.a), x), &self.b)
    }

    pub(super) fn infinity(&self) -> Jacobian<F> {
        let (zero, one) = (self.field.zero(), self.field.one());
        Jacobian {
            x: one,
            y: one,
            z: zero,
        }
    }

    fn to_jacobian(&self, point: &Affine<F>) -> Jacobian<F> {
        Jacobian {
            x: point.x,
            y: point.y,
            z: self.field.one(),
        }
    }

    /// The same points by their coordinates. None may be at infinity.
    fn to_affine(&self, points: &[Addend<F>]) -> Vec<Affine<F>> {
        let f = &self.field;
        let z: Vec<_> = points.iter().map(|addend| addend.point.z).collect();
        let affine = |(addend, inverse): (&Addend<F>, F::Element)| {
            let square = f.square(&inverse);
            Affine {
                x: f.mul(&addend.point.x, &square),
                y: f.mul(&addend.point.y, &f.mul(&square, &inverse)),
            }
        };
        points.iter().zip(invert_each(f, &z)).map(affine).collect()
    }

    /// Point doubling. Infinity doubled is infinity, because `Z = 0` gives
    /// `Z = 0`; so is a point with `y = 0`.
    #[inline]
    fn double(&self, point: &Jacobian<F>) -> Jacobian<F> {
        let f = &self.field;
        let zz = f.square(&point.z);
        let yy = f.square(&point.y);
        // M = 3X² + aZ⁴, which for a = -3 is 3(X - Z²)(X + Z²).
        let third = if self.a_is_minus_three {
            f.mul(&f.sub(&point.x, &zz), &f.add(&point.x, &zz))
        } else {
            f.square(&point.x)
        };
        let mut m = f.add(&f.add(&third, &third), &third);
        if !self.a_is_minus_three {
            m = f.add(&m, &f.mul(&self.a, &f.square(&zz)));
        }
        // S = 4XY²
        let xyy2 = {
            let product = f.mul(&point.x, &yy);
            f.add(&product, &product)
        };
        let s = f.add(&xyy2, &xyy2);
        let x = f.sub(&f.square(&m), &f.add(&s, &s));
        // 8Y⁴ = 2(2Y²)²
        let yyyy8 = {
            let square = f.square(&f.add(&yy, &yy));
            f.add(&square, &square)
        };
        let y = f.sub(&f.mul(&m, &f.sub(&s, &x)), &yyyy8);
        let z = {
            let product = f.mul(&point.y, &point.z);
            f.add(&product, &product)
        };
        Jacobian { x, y, z }
    }

    /// What [`Arithmetic::add`] has in common for both kinds of addend:
    /// adds the point `(X2 : Y2 : Z2)` given `u1 = X1·Z2²`, `s1 = Y1·Z2³`,
    /// `u2 = X2·Z1²` and `s2 = Y2·Z1³`. The result's Z is `H` times the
    /// `Z1·Z2` that the caller puts in.
    #[inline]
    fn finish_add(
        &self,
        p: &Jacobian<F>,
        [u1, s1, u2, s2]: [F::Element; 4],
        zz: impl FnOnce() -> F::Element,
    ) -> Jacobian<F> {
        let f = &self.field;
        let h = f.sub(&u2, &u1);
        let r = f.sub(&s2, &s1);
        if f.is_zero(&h) {
            // Same x: the same point, or a point and its negative.
            return if f.is_zero(&r) {
                self.double(p)
            } else {
                self.infinity()
            };
        }
        let hh = f.square(&h);
        let hhh = f.mul(&hh, &h);
        let v = f.mul(&u1, &hh);
        let x = f.sub(&f.sub(&f.square(&r), &hhh), &f.add(&v, &v));
        let y = f.sub(&f.mul(&r, &f.sub(&v, &x)), &f.mul(&s1, &hhh));
        let z = f.mul(&zz(), &h);
        Jacobian { x, y, z }
    }

    /// `p ± q`.
    #[inline]
    fn add(&self, p: &Jacobian<F>, q: &Addend<F>, minus: bool) -> Jacobian<F> {
        let f = &self.field;
        let signed = |y: &F::Element| if minus { f.negate(y) } else { *y };
        if f.is_zero(&p.z) {
            return Jacobian {
                y: signed(&q.point.y),
                ..q.point
            };
        }
        if f.is_zero(&q.point.z) {
            return *p;
        }
        let zz = f.square(&p.z);
        let u1 = f.mul(&p.x, &q.zz);
        let s1 = f.mul(&p.y, &q.zzz);
        let u2 = f.mul(&q.point.x, &zz);
        let s2 = signed(&f.mul(&q.point.y, &f.mul(&zz, &p.z)));
        self.finish_add(p, [u1, s1, u2, s2], || f.mul(&p.z, &q.point.z))
    }

    /// `p ± q` for an affine `q`.
    #[inline]
    fn add_affine(&self, p: &Jacobian<F>, q: &Affine<F>, minus: bool) -> Jacobian<F> {
        let f = &self.field;
        let signed = |y: &F::Element| if minus { f.negate(y) } else { *y };
        if f.is_zero(&p.z) {
            return Jacobian {
                x: q.x,
                y: signed(&q.y),
                z: f.one(),
            };
        }
        let zz = f.square(&p.z);
        let u2 = f.mul(&q.x, &zz);
        let s2 = signed(&f.mul(&q.y, &f.mul(&zz, &p.z)));
        self.finish_add(p, [p.x, p.y, u2, s2], || p.z)
    }

    fn addend(&self, point: Jacobian<F>) -> Addend<F> {
        let zz = self.field.square(&point.z);
        Addend {
            zzz: self.field.mul(&zz, &point.z),
            zz,
            point,
        }
    }

    /// The odd multiples `P, 3P, …, (2·COUNT - 1)P`.
    fn odd_multiples<const COUNT: usize>(&self, point: &Affine<F>) -> [Addend<F>; COUNT] {
        let point = self.to_jacobian(point);
        let twice = self.addend(self.double(&point));
        let mut next = point;
        std::array::from_fn(|index| {
            if index > 0 {
                next = self.add(&next, &twice, false);
            }
            self.addend(next)
        })
    }

    /// `u1·G + u2·Q`, scanning both scalars together (Straus, also known
    /// as Shamir's trick) in non-adjacent form. Scalars are plain numbers.
    pub(super) fn double_scalar_mul(&self, u1: &[u64], u2: &[u64], q: &Affine<F>) -> Jacobian<F> {
        let digits_g = bigint::wnaf(u1, GENERATOR_WINDOW);
        let digits_q = bigint::wnaf(u2, POINT_WINDOW);
        let table_q: [_; POINT_POINTS] = self.odd_multiples(q);
        let mut result = self.infinity();
        for index in (0..digits_g.len().max(digits_q.len())).rev() {
            result = self.double(&result);
            if let Some(&digit) = digits_g.get(index).filter(|&&digit| digit != 0) {
                let point = &self.generator_multiples[usize::from(digit.unsigned_abs()) / 2];
                result = self.add_affine(&result, point, digit < 0);
            }
            if let Some(&digit) = digits_q.get(index).filter(|&&digit| digit != 0) {
                let point = &table_q[usize::from(digit.unsigned_abs()) / 2];
                result = self.add(&result, point, digit < 0);
            }
        }
        result
    }
}
