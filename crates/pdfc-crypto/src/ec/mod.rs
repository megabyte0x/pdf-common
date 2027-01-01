//! Checking ECDSA signatures (FIPS 186-5, SEC 1) on the curves that PDF
//! signatures use (ISO/TS 32002): NIST P-256, P-384 and P-521, and
//! brainpoolP256r1, P384r1 and P512r1.
//!
//! Verification only, on public values, in variable time. See
//! [`crate::rsa`] for why there is no signing here.

mod curves;
#[cfg(all(target_arch = "x86_64", pdfc_avx512))]
#[clippy::msrv = "1.89"]
mod p256_lanes;
mod point;

use std::cmp::Ordering;
use std::sync::OnceLock;

use crate::CryptoError;
use crate::bigint::{self, Modulus};
use crate::field::{Field, LIMBS_MAX, Montgomery, Number, Prime};

use point::{Affine, Arithmetic};

/// A named elliptic curve.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Curve {
    /// NIST P-256, also called secp256r1 and prime256v1.
    P256,
    /// NIST P-384, also called secp384r1.
    P384,
    /// NIST P-521, also called secp521r1.
    P521,
    /// brainpoolP256r1 (RFC 5639).
    BrainpoolP256r1,
    /// brainpoolP384r1 (RFC 5639).
    BrainpoolP384r1,
    /// brainpoolP512r1 (RFC 5639).
    BrainpoolP512r1,
}

/// Curve parameters as big-endian bytes.
struct RawCurve {
    p: &'static [u8],
    a: &'static [u8],
    b: &'static [u8],
    gx: &'static [u8],
    gy: &'static [u8],
    n: &'static [u8],
}

/// The primes of the two curves that most signatures use, which get
/// arithmetic of their own.
struct P256Prime;
struct P384Prime;

impl Prime<4> for P256Prime {
    const PRIME: [u64; 4] = prime_limbs(curves::P256.p);
}

impl Prime<6> for P384Prime {
    const PRIME: [u64; 6] = prime_limbs(curves::P384.p);
}

/// Big-endian bytes as `N` limbs, for the constants above.
const fn prime_limbs<const N: usize>(bytes: &[u8]) -> [u64; N] {
    assert!(bytes.len() == 8 * N);
    let mut limbs = [0; N];
    let mut index = 0;
    while index < bytes.len() {
        let limb = N - 1 - index / 8;
        limbs[limb] = limbs[limb] << 8 | bytes[index] as u64;
        index += 1;
    }
    limbs
}

/// What the curves have in common, whatever arithmetic they use. Numbers
/// are plain: not in any form of a field.
trait Operations: Sync {
    /// The group order.
    fn order(&self) -> &Modulus;
    /// The prime of the field.
    fn prime(&self) -> &Number;
    /// Length of a coordinate in bytes.
    fn coordinate_len(&self) -> usize;
    /// Whether the point `(x, y)` is on the curve.
    fn on_curve(&self, x: &Number, y: &Number) -> bool;
    /// A `y` for `x`, if there is one.
    fn solve_y(&self, x: &Number) -> Option<Number>;
    /// Whether `u1·G + u2·(x, y)` is not the point at infinity and its x
    /// coordinate is `r` modulo the order.
    fn sum_has_x(&self, u1: &[u64], u2: &[u64], point: &(Number, Number), r: &Number) -> bool;
}

/// A curve ready for arithmetic.
struct Parameters<F: Field> {
    arithmetic: Arithmetic<F>,
    prime: Number,
    order: Modulus,
    coordinate_len: usize,
}

/// Parses big-endian bytes of at most the limbs of the largest field.
#[allow(clippy::expect_used)] // The constants are checked by the tests.
fn constant(bytes: &[u8]) -> Number {
    let limbs = bigint::from_be_bytes(bytes, LIMBS_MAX).expect("constant fits");
    let mut out = [0; LIMBS_MAX];
    out.copy_from_slice(&limbs);
    out
}

/// `value` without the zero limbs above it.
fn significant(value: &Number) -> &[u64] {
    &value[..bigint::limbs_for_bits(bigint::bit_len(value))]
}

impl<F: Field> Parameters<F> {
    #[allow(clippy::expect_used)] // The constants are checked by the tests.
    fn new(raw: &RawCurve, field: F) -> Self {
        let element = |bytes: &[u8]| field.from_number(&constant(bytes));
        let generator = Affine {
            x: element(raw.gx),
            y: element(raw.gy),
        };
        let (a, b) = (element(raw.a), element(raw.b));
        Self {
            arithmetic: Arithmetic::new(field, a, b, &generator),
            prime: constant(raw.p),
            order: Modulus::new(significant(&constant(raw.n))).expect("odd order"),
            coordinate_len: raw.p.len(),
        }
    }
}

impl<F> Operations for Parameters<F>
where
    F: Field + Sync,
{
    fn order(&self) -> &Modulus {
        &self.order
    }

    fn prime(&self) -> &Number {
        &self.prime
    }

    fn coordinate_len(&self) -> usize {
        self.coordinate_len
    }

    fn on_curve(&self, x: &Number, y: &Number) -> bool {
        let field = &self.arithmetic.field;
        let (x, y) = (field.from_number(x), field.from_number(y));
        field.equal(&field.square(&y), &self.arithmetic.y_squared(&x))
    }

    fn solve_y(&self, x: &Number) -> Option<Number> {
        let field = &self.arithmetic.field;
        let square = self.arithmetic.y_squared(&field.from_number(x));
        // Every field here has p = 3 (mod 4), where the power (p + 1) / 4
        // takes a square to its root.
        let mut exponent = self.prime;
        assert_eq!(exponent[0] & 3, 3);
        bigint::shift_right(&mut exponent, 2);
        bigint::increment(&mut exponent);
        let y = field.pow(&square, &exponent);
        field
            .equal(&field.square(&y), &square)
            .then(|| field.to_number(&y))
    }

    fn sum_has_x(&self, u1: &[u64], u2: &[u64], point: &(Number, Number), r: &Number) -> bool {
        let field = &self.arithmetic.field;
        let point = Affine {
            x: field.from_number(&point.0),
            y: field.from_number(&point.1),
        };
        let sum = self.arithmetic.double_scalar_mul(u1, u2, &point);
        if field.is_zero(&sum.z) {
            return false;
        }
        self.x_is(&sum.x, &field.square(&sum.z), r)
    }
}

impl<F: Field> Parameters<F> {
    /// Whether the coordinate `x = X / Z²` is `r` modulo the order, for a
    /// `Z²` that is not zero. Comparing `r·Z²` with `X` needs no division.
    fn x_is(&self, x: &F::Element, zz: &F::Element, r: &Number) -> bool {
        // x is below p, and p can exceed the order n: x is r, or r + n, and
        // so on while that is below p.
        let field = &self.arithmetic.field;
        let mut candidate = *r;
        let mut order = [0; LIMBS_MAX];
        order[..self.order.limbs()].copy_from_slice(self.order.value());
        while bigint::compare(&candidate, &self.prime) == Ordering::Less {
            if field.equal(&field.mul(&field.from_number(&candidate), zz), x) {
                return true;
            }
            // Below 2^522 + 2^521, which fits.
            bigint::add_assign(&mut candidate, &order);
        }
        false
    }
}

/// P-256, with four products at a time where the CPU can.
struct P256Curve {
    portable: Parameters<Montgomery<P256Prime, 4>>,
    #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
    lanes: Option<p256_lanes::GeneratorTable>,
}

impl P256Curve {
    fn new() -> Self {
        let portable = Parameters::new(&curves::P256, Montgomery::<P256Prime, 4>::NEW);
        Self {
            #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
            lanes: {
                let field = &portable.arithmetic.field;
                let plain =
                    |point: &Affine<_>| (field.to_number(&point.x), field.to_number(&point.y));
                let multiples = portable.arithmetic.generator_multiples();
                let points: Vec<_> = multiples.iter().map(plain).collect();
                p256_lanes::GeneratorTable::new(&points, &Self::R2)
            },
            portable,
        }
    }

    /// `2^520 mod p`, for the lanes' Montgomery form.
    #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
    const R2: Number = {
        let power = Montgomery::<P256Prime, 4>::power_of_two(520);
        let mut out = [0; LIMBS_MAX];
        let mut index = 0;
        while index < 4 {
            out[index] = power[index];
            index += 1;
        }
        out
    };
}

impl Operations for P256Curve {
    fn order(&self) -> &Modulus {
        self.portable.order()
    }

    fn prime(&self) -> &Number {
        self.portable.prime()
    }

    fn coordinate_len(&self) -> usize {
        self.portable.coordinate_len()
    }

    fn on_curve(&self, x: &Number, y: &Number) -> bool {
        self.portable.on_curve(x, y)
    }

    fn solve_y(&self, x: &Number) -> Option<Number> {
        self.portable.solve_y(x)
    }

    fn sum_has_x(&self, u1: &[u64], u2: &[u64], point: &(Number, Number), r: &Number) -> bool {
        #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
        if let Some(table) = &self.lanes {
            let (x, zz) = p256_lanes::double_scalar_mul(table, u1, u2, point, &Self::R2);
            let field = &self.portable.arithmetic.field;
            let element = |mut value: Number| {
                // Below 2^257.1: p is taken off twice at most.
                while bigint::compare(&value, self.prime()) != Ordering::Less {
                    bigint::sub_assign(&mut value, self.prime());
                }
                field.from_number(&value)
            };
            let (x, zz) = (element(x), element(zz));
            // Zero stands for infinity, but also for a case that the lanes
            // do not cover.
            if !field.is_zero(&zz) {
                return self.portable.x_is(&x, &zz, r);
            }
        }
        self.portable.sum_has_x(u1, u2, point, r)
    }
}

impl Curve {
    /// Length of one coordinate in bytes.
    #[must_use]
    pub fn coordinate_len(self) -> usize {
        self.operations().coordinate_len()
    }

    /// Length of the group order in bits, which is how much of a message
    /// digest a signature uses.
    #[must_use]
    pub fn order_bits(self) -> usize {
        bigint::bit_len(self.operations().order().value())
    }

    fn operations(self) -> &'static dyn Operations {
        static P256: OnceLock<P256Curve> = OnceLock::new();
        static P384: OnceLock<Parameters<Montgomery<P384Prime, 6>>> = OnceLock::new();
        static OTHERS: [OnceLock<Parameters<Modulus>>; 4] = [const { OnceLock::new() }; 4];
        let (index, raw) = match self {
            Self::P256 => {
                return P256.get_or_init(P256Curve::new);
            }
            Self::P384 => {
                return P384.get_or_init(|| Parameters::new(&curves::P384, Montgomery::NEW));
            }
            Self::P521 => (0, &curves::P521),
            Self::BrainpoolP256r1 => (1, &curves::BRAINPOOL_P256R1),
            Self::BrainpoolP384r1 => (2, &curves::BRAINPOOL_P384R1),
            Self::BrainpoolP512r1 => (3, &curves::BRAINPOOL_P512R1),
        };
        #[allow(clippy::expect_used)] // The constants are checked by the tests.
        OTHERS[index].get_or_init(|| {
            let field = Modulus::new(significant(&constant(raw.p))).expect("odd prime");
            Parameters::new(raw, field)
        })
    }
}

/// An ECDSA public key: a point on a named curve.
#[derive(Clone, Copy)]
pub struct EcPublicKey {
    curve: Curve,
    /// The coordinates x and y as plain numbers.
    point: (Number, Number),
}

impl std::fmt::Debug for EcPublicKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EcPublicKey")
            .field("curve", &self.curve)
            .finish_non_exhaustive()
    }
}

/// Big-endian bytes as a number below `limit`, or `None`.
fn number_below(bytes: &[u8], limit: &Number) -> Option<Number> {
    let mut out = [0; LIMBS_MAX];
    out.copy_from_slice(&bigint::from_be_bytes(bytes, LIMBS_MAX)?);
    (bigint::compare(&out, limit) == Ordering::Less).then_some(out)
}

impl EcPublicKey {
    /// A key from its encoded point (SEC 1 §2.3.4), as certificates carry
    /// it: `04 || X || Y`, or the compressed `02`/`03 || X`.
    ///
    /// # Errors
    /// [`CryptoError::InvalidKey`] when the encoding is malformed or the
    /// point is not on the curve.
    pub fn from_sec1(curve: Curve, encoded: &[u8]) -> Result<Self, CryptoError> {
        let operations = curve.operations();
        let size = operations.coordinate_len();
        let coordinate =
            |bytes: &[u8]| number_below(bytes, operations.prime()).ok_or(CryptoError::InvalidKey);
        let (&form, rest) = encoded.split_first().ok_or(CryptoError::InvalidKey)?;
        let (x, y) = match form {
            4 if rest.len() == 2 * size => (coordinate(&rest[..size])?, coordinate(&rest[size..])?),
            2 | 3 if rest.len() == size => {
                let x = coordinate(rest)?;
                let mut y = operations.solve_y(&x).ok_or(CryptoError::InvalidKey)?;
                if u8::from(y[0] & 1 == 1) != form - 2 && !bigint::is_zero(&y) {
                    let mut negative = *operations.prime();
                    bigint::sub_assign(&mut negative, &y);
                    y = negative;
                }
                (x, y)
            }
            _ => return Err(CryptoError::InvalidKey),
        };
        if !operations.on_curve(&x, &y) {
            return Err(CryptoError::InvalidKey);
        }
        Ok(Self {
            curve,
            point: (x, y),
        })
    }

    /// The curve of this key.
    #[must_use]
    pub const fn curve(&self) -> Curve {
        self.curve
    }

    /// Checks a signature given as its two numbers `r` and `s`, big-endian,
    /// over a message whose digest is `digest` (any hash; as much of it as
    /// the curve's order is long is used).
    #[must_use]
    pub fn verify(&self, digest: &[u8], r: &[u8], s: &[u8]) -> bool {
        let operations = self.curve.operations();
        let order = operations.order();
        let k = order.limbs();
        let in_range = |bytes: &[u8]| {
            bigint::from_be_bytes(bytes, k).filter(|value| {
                !bigint::is_zero(value) && bigint::compare(value, order.value()) == Ordering::Less
            })
        };
        let (Some(r), Some(s)) = (in_range(r), in_range(s)) else {
            return false;
        };
        // The leftmost bits of the digest, as many as the order has.
        let order_bits = bigint::bit_len(order.value());
        let take = digest.len().min(order_bits.div_ceil(8));
        let mut e =
            bigint::from_be_bytes(&digest[..take], take.div_ceil(8).max(1)).unwrap_or_default();
        bigint::shift_right(&mut e, (8 * take).saturating_sub(order_bits));
        let e = order.reduce(&e);

        // w = s⁻¹, u1 = e·w, u2 = r·w, all modulo the order.
        let mut w = vec![0u64; k];
        order.to_montgomery(&order.invert(&s)[..k], &mut w);
        // A product with one factor in Montgomery form is plain.
        let product = |a: &[u64]| {
            let mut plain = vec![0u64; k];
            order.mul(a, &w, &mut plain);
            plain
        };
        let (u1, u2) = (product(&e), product(&r));
        let mut expected = [0; LIMBS_MAX];
        expected[..k].copy_from_slice(&r);
        operations.sum_has_x(&u1, &u2, &self.point, &expected)
    }

    /// Checks a signature in its DER form, `SEQUENCE { INTEGER r, INTEGER
    /// s }`, as certificates and CMS carry it. The encoding must be
    /// strict DER: anything else is not a valid signature.
    #[must_use]
    pub fn verify_der(&self, digest: &[u8], signature: &[u8]) -> bool {
        parse_der_signature(signature).is_some_and(|(r, s)| self.verify(digest, r, s))
    }
}

/// Splits `SEQUENCE { INTEGER, INTEGER }` into the two numbers. Strict:
/// minimal lengths, minimal non-negative integers, nothing after.
fn parse_der_signature(der: &[u8]) -> Option<(&[u8], &[u8])> {
    let (body, rest) = der_value(der, 0x30)?;
    if !rest.is_empty() {
        return None;
    }
    let (r, body) = der_value(body, 0x02)?;
    let (s, body) = der_value(body, 0x02)?;
    if !body.is_empty() {
        return None;
    }
    let positive = |number: &[u8]| match number {
        [] => false,
        [first, ..] if first & 0x80 != 0 => false,
        [0, second, ..] if second & 0x80 == 0 => false,
        _ => true,
    };
    (positive(r) && positive(s)).then_some((r, s))
}

/// One DER element with the given tag: its contents and what follows.
fn der_value(input: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
    let (&found, rest) = input.split_first()?;
    if found != tag {
        return None;
    }
    let (&first, rest) = rest.split_first()?;
    let (length, rest) = match first {
        0..=0x7f => (usize::from(first), rest),
        0x81 => {
            let (&length, rest) = rest.split_first()?;
            if length < 0x80 {
                return None;
            }
            (usize::from(length), rest)
        }
        0x82 => {
            let (bytes, rest) = rest.split_first_chunk::<2>()?;
            let length = usize::from(u16::from_be_bytes(*bytes));
            if length < 0x100 {
                return None;
            }
            (length, rest)
        }
        _ => return None,
    };
    (rest.len() >= length).then(|| rest.split_at(length))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    const ALL: [Curve; 6] = [
        Curve::P256,
        Curve::P384,
        Curve::P521,
        Curve::BrainpoolP256r1,
        Curve::BrainpoolP384r1,
        Curve::BrainpoolP512r1,
    ];

    fn check_base_point<F>(parameters: &Parameters<F>)
    where
        F: Field + Sync,
    {
        let (field, g) = (
            &parameters.arithmetic.field,
            &parameters.arithmetic.generator_multiples()[0],
        );
        let plain = (field.to_number(&g.x), field.to_number(&g.y));
        assert!(parameters.on_curve(&plain.0, &plain.1));
        // n·G is the point at infinity, and (n - 1)·G = -G, with each
        // factor for either point.
        let order = parameters.order.value().to_vec();
        let mut below = order.clone();
        below[0] -= 1;
        let zero = vec![0u64; order.len()];
        let multiply = |u1: &[u64], u2: &[u64]| parameters.arithmetic.double_scalar_mul(u1, u2, g);
        let one = {
            let mut one = zero.clone();
            one[0] = 1;
            one
        };
        for at_order in [
            multiply(&order, &zero),
            multiply(&zero, &order),
            multiply(&below, &one),
            multiply(&one, &below),
            multiply(&zero, &zero),
        ] {
            assert!(field.is_zero(&at_order.z));
        }
        for negative in [multiply(&below, &zero), multiply(&zero, &below)] {
            let zz = field.square(&negative.z);
            assert!(!field.is_zero(&zz));
            assert!(field.equal(&negative.x, &field.mul(&g.x, &zz)));
            let zzz = field.mul(&zz, &negative.z);
            assert!(field.equal(&field.negate(&negative.y), &field.mul(&g.y, &zzz)));
        }
    }

    #[test]
    fn base_points_are_on_their_curves_and_have_the_stated_order() {
        check_base_point(&Parameters::new(
            &curves::P256,
            Montgomery::<P256Prime, 4>::NEW,
        ));
        check_base_point(&Parameters::new(
            &curves::P384,
            Montgomery::<P384Prime, 6>::NEW,
        ));
        for raw in [
            &curves::P256,
            &curves::P384,
            &curves::P521,
            &curves::BRAINPOOL_P256R1,
            &curves::BRAINPOOL_P384R1,
            &curves::BRAINPOOL_P512R1,
        ] {
            let field = Modulus::new(significant(&constant(raw.p))).unwrap();
            check_base_point(&Parameters::new(raw, field));
        }
    }

    /// The lanes against the portable code, with scalars that are random,
    /// next to zero or to the order, or such that the sum runs into a
    /// point plus itself or plus its negative.
    #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
    #[test]
    fn lanes_match_the_portable_code() {
        let curve = P256Curve::new();
        if curve.lanes.is_none() {
            return;
        }
        let portable = &curve.portable.arithmetic;
        let field = &portable.field;
        let order = curve.order().value();
        let g = &portable.generator_multiples()[0];
        let plain_x = |sum: &point::Jacobian<_>| {
            let inverse = field.invert(&sum.z);
            field.to_number(&field.mul(&sum.x, &field.square(&inverse)))
        };
        let mut rng = crate::test_util::Rng(7);
        let mut scalars = Vec::new();
        for small in 0..4 {
            let mut near = order.to_vec();
            near[0] -= small + 1;
            scalars.extend([vec![small, 0, 0, 0], near]);
        }
        scalars.extend((0..12).map(|_| curve.order().reduce(&[0; 4].map(|_: u64| rng.next()))));
        // Q = G, 2G and a random multiple, by its plain coordinates.
        for multiple in [&[1, 0, 0, 0][..], &[2, 0, 0, 0], &scalars[9]] {
            let sum = portable.double_scalar_mul(multiple, &[0; 4], g);
            let inverse = field.invert(&sum.z);
            let (zz, zzz) = {
                let square = field.square(&inverse);
                (square, field.mul(&square, &inverse))
            };
            let point = Affine {
                x: field.mul(&sum.x, &zz),
                y: field.mul(&sum.y, &zzz),
            };
            let plain = (field.to_number(&point.x), field.to_number(&point.y));
            for (u1, u2) in scalars
                .iter()
                .flat_map(|u1| scalars.iter().map(move |u2| (u1, u2)))
            {
                let expected = portable.double_scalar_mul(u1, u2, &point);
                let infinity = field.is_zero(&expected.z);
                let mut r = plain_x(&expected);
                if bigint::compare(&r[..4], order) != Ordering::Less {
                    bigint::sub_assign(&mut r[..4], order);
                }
                assert_eq!(
                    curve.sum_has_x(u1, u2, &plain, &r),
                    !infinity,
                    "{u1:x?} {u2:x?}"
                );
                r[0] ^= 1;
                assert!(!curve.sum_has_x(u1, u2, &plain, &r), "{u1:x?} {u2:x?}");
            }
        }
    }

    fn raw(curve: Curve) -> &'static RawCurve {
        match curve {
            Curve::P256 => &curves::P256,
            Curve::P384 => &curves::P384,
            Curve::P521 => &curves::P521,
            Curve::BrainpoolP256r1 => &curves::BRAINPOOL_P256R1,
            Curve::BrainpoolP384r1 => &curves::BRAINPOOL_P384R1,
            Curve::BrainpoolP512r1 => &curves::BRAINPOOL_P512R1,
        }
    }

    #[test]
    fn point_encodings() {
        for curve in ALL {
            let size = curve.coordinate_len();
            let (x, y) = (raw(curve).gx.to_vec(), raw(curve).gy.to_vec());
            assert_eq!((x.len(), y.len()), (size, size));
            let mut uncompressed = vec![4];
            uncompressed.extend_from_slice(&x);
            uncompressed.extend_from_slice(&y);
            let key = EcPublicKey::from_sec1(curve, &uncompressed).unwrap();
            let mut compressed = vec![2 + (y[size - 1] & 1)];
            compressed.extend_from_slice(&x);
            let same = EcPublicKey::from_sec1(curve, &compressed).unwrap();
            assert_eq!(key.point, same.point, "{curve:?}");
            // Off the curve, wrong length, unknown form.
            let mut off = uncompressed.clone();
            *off.last_mut().unwrap() ^= 1;
            assert!(EcPublicKey::from_sec1(curve, &off).is_err());
            assert!(EcPublicKey::from_sec1(curve, &uncompressed[..2 * size]).is_err());
            assert!(EcPublicKey::from_sec1(curve, &[0]).is_err());
            assert!(EcPublicKey::from_sec1(curve, &[]).is_err());
        }
    }

    #[test]
    fn der_signatures_are_parsed_strictly() {
        assert_eq!(
            parse_der_signature(&[0x30, 6, 2, 1, 5, 2, 1, 7]),
            Some((&[5u8][..], &[7u8][..]))
        );
        for bad in [
            &[0x30, 6, 2, 1, 5, 2, 1, 7, 0][..], // trailing byte
            &[0x30, 0x81, 6, 2, 1, 5, 2, 1, 7],  // length not minimal
            &[0x30, 7, 2, 2, 0, 5, 2, 1, 7],     // integer not minimal
            &[0x30, 6, 2, 1, 0x85, 2, 1, 7],     // negative
            &[0x30, 5, 2, 0, 2, 1, 7, 0],        // empty integer
            &[0x31, 6, 2, 1, 5, 2, 1, 7],        // wrong tag
            &[0x30, 3, 2, 1, 5],                 // one integer
            &[],
        ] {
            assert_eq!(parse_der_signature(bad), None, "{bad:?}");
        }
    }
}
