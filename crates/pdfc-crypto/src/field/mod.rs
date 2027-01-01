//! Arithmetic in the prime fields of the elliptic curves, for checking
//! signatures.
//!
//! **Variable time**, like [`crate::bigint`]: everything here is public.
//!
//! A [`Field`] is a type that says how to calculate; its elements are plain
//! arrays of limbs. Each of the fields that signatures use most has a type
//! of its own, whose prime the compiler knows:
//!
//! | Field | Curve | Elements |
//! | --- | --- | --- |
//! | [`Montgomery`] | P-256, P-384 | 64-bit limbs in Montgomery form |
//! | [`P25519`] | Ed25519 | five limbs of 51 bits |
//! | [`P448`] | Ed448 | eight limbs of 56 bits |
//!
//! [`Modulus`](crate::bigint::Modulus) is the field of any other prime.

#[cfg(all(target_arch = "x86_64", pdfc_avx512))]
#[clippy::msrv = "1.89"]
pub(crate) mod lanes;
mod montgomery;
mod p25519;
mod p448;

pub(crate) use montgomery::{Montgomery, Prime};
pub(crate) use p448::P448;
pub(crate) use p25519::P25519;

use crate::bigint::{self, Modulus};

/// Limbs of the largest field (P-521).
pub(crate) const LIMBS_MAX: usize = 9;

/// A number of up to [`LIMBS_MAX`] limbs of 64 bits, least significant
/// first, and zeros above.
pub(crate) type Number = [u64; LIMBS_MAX];

/// A prime field.
///
/// Elements are in a form of the field's own. An element that `mul`,
/// `square` or `from_number` gave is *reduced*; `add`, `sub` and `mul`
/// also take what one `add` or `sub` of reduced elements gave.
pub(crate) trait Field {
    /// An element, not necessarily in its only form: see [`Field::equal`].
    type Element: Copy + Send + Sync;

    fn zero(&self) -> Self::Element;
    fn one(&self) -> Self::Element;
    /// The element for a number below the prime.
    #[allow(clippy::wrong_self_convention)] // A conversion by the field.
    fn from_number(&self, value: &Number) -> Self::Element;
    /// The number below the prime that `a` stands for.
    fn to_number(&self, a: &Self::Element) -> Number;
    fn mul(&self, a: &Self::Element, b: &Self::Element) -> Self::Element;
    fn square(&self, a: &Self::Element) -> Self::Element;
    fn add(&self, a: &Self::Element, b: &Self::Element) -> Self::Element;
    fn sub(&self, a: &Self::Element, b: &Self::Element) -> Self::Element;
    fn equal(&self, a: &Self::Element, b: &Self::Element) -> bool;
    /// The inverse of `a`; zero stays zero.
    fn invert(&self, a: &Self::Element) -> Self::Element;

    fn is_zero(&self, a: &Self::Element) -> bool {
        self.equal(a, &self.zero())
    }

    fn negate(&self, a: &Self::Element) -> Self::Element {
        self.sub(&self.zero(), a)
    }

    /// `a` squared `count` times.
    fn square_times(&self, a: &Self::Element, count: usize) -> Self::Element {
        let mut out = *a;
        for _ in 0..count {
            out = self.square(&out);
        }
        out
    }

    /// `base^exponent`, four bits at a time from a table of the first
    /// sixteen powers.
    fn pow(&self, base: &Self::Element, exponent: &Number) -> Self::Element {
        let mut table = [self.one(); 16];
        for index in 1..16 {
            table[index] = self.mul(&table[index - 1], base);
        }
        let mut result = self.one();
        for nibble in (0..bigint::bit_len(exponent).div_ceil(4)).rev() {
            result = self.square_times(&result, 4);
            let digit = (exponent[nibble / 16] >> (4 * (nibble % 16))) as usize & 15;
            if digit != 0 {
                result = self.mul(&result, &table[digit]);
            }
        }
        result
    }
}

/// The inverses of `values`, none of which may be zero, with one inversion
/// for all of them (Montgomery's trick).
pub(crate) fn invert_each<F: Field>(field: &F, values: &[F::Element]) -> Vec<F::Element> {
    // Products of all the values before each.
    let mut out = Vec::with_capacity(values.len());
    let mut product = field.one();
    for value in values {
        out.push(product);
        product = field.mul(&product, value);
    }
    assert!(!field.is_zero(&product), "zero has no inverse");
    let mut inverse = field.invert(&product);
    for (slot, value) in out.iter_mut().zip(values).rev() {
        *slot = field.mul(&inverse, slot);
        inverse = field.mul(&inverse, value);
    }
    out
}

/// The field of a prime that is only known when running.
impl Field for Modulus {
    type Element = Number;

    fn zero(&self) -> Number {
        [0; LIMBS_MAX]
    }

    fn one(&self) -> Number {
        let mut out = [0; LIMBS_MAX];
        out[..self.limbs()].copy_from_slice(Modulus::one(self));
        out
    }

    fn from_number(&self, value: &Number) -> Number {
        let (k, mut out) = (self.limbs(), [0; LIMBS_MAX]);
        self.to_montgomery(&value[..k], &mut out[..k]);
        out
    }

    fn to_number(&self, a: &Number) -> Number {
        let (k, mut out) = (self.limbs(), [0; LIMBS_MAX]);
        self.from_montgomery(&a[..k], &mut out[..k]);
        out
    }

    fn mul(&self, a: &Number, b: &Number) -> Number {
        let (k, mut out) = (self.limbs(), [0; LIMBS_MAX]);
        Modulus::mul(self, &a[..k], &b[..k], &mut out[..k]);
        out
    }

    fn square(&self, a: &Number) -> Number {
        Field::mul(self, a, a)
    }

    fn add(&self, a: &Number, b: &Number) -> Number {
        let (k, mut out) = (self.limbs(), *a);
        Modulus::add(self, &mut out[..k], &b[..k]);
        out
    }

    fn sub(&self, a: &Number, b: &Number) -> Number {
        let (k, mut out) = (self.limbs(), *a);
        Modulus::sub(self, &mut out[..k], &b[..k]);
        out
    }

    fn equal(&self, a: &Number, b: &Number) -> bool {
        a == b
    }

    fn invert(&self, a: &Number) -> Number {
        let (k, mut out) = (self.limbs(), [0; LIMBS_MAX]);
        self.invert_prime(&a[..k], &mut out[..k]);
        out
    }
}

/// `carry + a·b + sum`, which fits in 128 bits, as its low and high limbs.
#[inline]
const fn multiply_add(sum: u64, a: u64, b: u64, carry: u64) -> (u64, u64) {
    let wide = carry as u128 + a as u128 * b as u128 + sum as u128;
    (wide as u64, (wide >> 64) as u64)
}

/// `a·b` of two limbs.
#[inline]
const fn wide(a: u64, b: u64) -> u128 {
    a as u128 * b as u128
}

#[cfg(test)]
mod tests;
