//! Checking ECDSA signatures (FIPS 186-5, SEC 1) on the curves that PDF
//! signatures use (ISO/TS 32002): NIST P-256, P-384 and P-521, and
//! brainpoolP256r1, P384r1 and P512r1.
//!
//! Verification only, on public values, in variable time. See
//! [`crate::rsa`] for why there is no signing here.

mod curves;

use std::cmp::Ordering;
use std::sync::OnceLock;

use crate::CryptoError;
use crate::bigint::{self, Modulus};

/// Limbs of the largest field here (P-521).
const LIMBS_MAX: usize = 9;

/// A field element or scalar: the low limbs of a fixed array.
type Element = [u64; LIMBS_MAX];

const ZERO: Element = [0; LIMBS_MAX];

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

impl Curve {
    /// Length of one coordinate in bytes.
    #[must_use]
    pub fn coordinate_len(self) -> usize {
        self.parameters().coordinate_len
    }

    /// Length of the group order in bits, which is how much of a message
    /// digest a signature uses.
    #[must_use]
    pub fn order_bits(self) -> usize {
        self.parameters().order_bits
    }

    fn parameters(self) -> &'static Parameters {
        static TABLE: [OnceLock<Parameters>; 6] = [const { OnceLock::new() }; 6];
        let (index, raw) = match self {
            Self::P256 => (0, &curves::P256),
            Self::P384 => (1, &curves::P384),
            Self::P521 => (2, &curves::P521),
            Self::BrainpoolP256r1 => (3, &curves::BRAINPOOL_P256R1),
            Self::BrainpoolP384r1 => (4, &curves::BRAINPOOL_P384R1),
            Self::BrainpoolP512r1 => (5, &curves::BRAINPOOL_P512R1),
        };
        TABLE[index].get_or_init(|| Parameters::new(raw))
    }
}

/// Width of the non-adjacent form of the generator's scalar: its table is
/// built once for each curve.
const GENERATOR_WINDOW: u32 = 7;
/// Width of the non-adjacent form of the public key's scalar: its table is
/// built for each signature.
const POINT_WINDOW: u32 = 5;

/// Curve parameters as big-endian bytes.
struct RawCurve {
    p: &'static [u8],
    a: &'static [u8],
    b: &'static [u8],
    gx: &'static [u8],
    gy: &'static [u8],
    n: &'static [u8],
}

/// A curve ready for arithmetic: values of the field are in Montgomery
/// form.
struct Parameters {
    field: Modulus,
    order: Modulus,
    a: Element,
    b: Element,
    generator: Point,
    /// The odd multiples of the generator up to `2^(GENERATOR_WINDOW-1) - 1`.
    generator_multiples: Vec<Point>,
    coordinate_len: usize,
    order_bits: usize,
    /// `(p + 1) / 4`: the exponent that takes a square to its root, since
    /// every field here has `p ≡ 3 (mod 4)`.
    root_exponent: Element,
}

/// A point in Jacobian coordinates `(X : Y : Z)`, standing for the affine
/// point `(X/Z², Y/Z³)`; `Z = 0` is the point at infinity.
#[derive(Clone, Copy)]
struct Point {
    x: Element,
    y: Element,
    z: Element,
}

impl Parameters {
    #[allow(clippy::expect_used)] // The constants are checked by the tests.
    fn new(raw: &RawCurve) -> Self {
        let field_limbs = bigint::limbs_for_bits(raw.p.len() * 8);
        let p = bigint::from_be_bytes(raw.p, field_limbs).expect("prime fits");
        let field = Modulus::new(&p).expect("odd prime");
        // The order can be a limb shorter than the field (P-521 is not, but
        // the code does not rely on it); it is held at its own length.
        let order_limbs = bigint::limbs_for_bits(raw.n.len() * 8);
        let n = bigint::from_be_bytes(raw.n, order_limbs).expect("order fits");
        let order_bits = bigint::bit_len(&n);
        let order = Modulus::new(&n).expect("odd order");
        let element = |bytes: &[u8]| {
            let plain = bigint::from_be_bytes(bytes, field_limbs).expect("element fits");
            let mut out = ZERO;
            field.to_montgomery(&plain, &mut out[..field_limbs]);
            out
        };
        let mut one = ZERO;
        one[..field_limbs].copy_from_slice(field.one());
        let mut root_exponent = ZERO;
        root_exponent[..field_limbs].copy_from_slice(&p);
        // (p + 1) / 4 = (p >> 2) + 1 for p ≡ 3 (mod 4).
        assert_eq!(p[0] & 3, 3);
        let mut carry = 0;
        for limb in root_exponent[..field_limbs].iter_mut().rev() {
            let next = *limb & 3;
            *limb = (*limb >> 2) | (carry << 62);
            carry = next;
        }
        for limb in &mut root_exponent[..field_limbs] {
            let (sum, overflow) = limb.overflowing_add(1);
            *limb = sum;
            if !overflow {
                break;
            }
        }
        let mut parameters = Self {
            a: element(raw.a),
            b: element(raw.b),
            generator: Point {
                x: element(raw.gx),
                y: element(raw.gy),
                z: one,
            },
            generator_multiples: Vec::new(),
            coordinate_len: raw.p.len(),
            order_bits,
            root_exponent,
            field,
            order,
        };
        parameters.generator_multiples =
            parameters.odd_multiples(&parameters.generator, 1 << (GENERATOR_WINDOW - 2));
        parameters
    }

    fn limbs(&self) -> usize {
        self.field.limbs()
    }

    fn mul(&self, a: &Element, b: &Element) -> Element {
        let k = self.limbs();
        let mut out = ZERO;
        self.field.mul(&a[..k], &b[..k], &mut out[..k]);
        out
    }

    fn square(&self, a: &Element) -> Element {
        self.mul(a, a)
    }

    fn add(&self, a: &Element, b: &Element) -> Element {
        let k = self.limbs();
        let mut out = *a;
        self.field.add(&mut out[..k], &b[..k]);
        out
    }

    fn sub(&self, a: &Element, b: &Element) -> Element {
        let k = self.limbs();
        let mut out = *a;
        self.field.sub(&mut out[..k], &b[..k]);
        out
    }

    fn double_value(&self, a: &Element) -> Element {
        self.add(a, a)
    }

    fn is_zero(&self, a: &Element) -> bool {
        bigint::is_zero(&a[..self.limbs()])
    }

    const INFINITY: Point = Point {
        x: ZERO,
        y: ZERO,
        z: ZERO,
    };

    /// `y² = x³ + ax + b` for affine `x`, `y` in Montgomery form.
    fn on_curve(&self, x: &Element, y: &Element) -> bool {
        let right = self.add(&self.mul(&self.add(&self.square(x), &self.a), x), &self.b);
        self.square(y) == right
    }

    /// Point doubling (Bernstein and Lange, "dbl-2007-bl"), for any `a`.
    fn double(&self, point: &Point) -> Point {
        if self.is_zero(&point.z) || self.is_zero(&point.y) {
            return Self::INFINITY;
        }
        let xx = self.square(&point.x);
        let yy = self.square(&point.y);
        let yyyy = self.square(&yy);
        let zz = self.square(&point.z);
        // S = 2((X + YY)² - XX - YYYY)
        let s = self.double_value(&self.sub(
            &self.sub(&self.square(&self.add(&point.x, &yy)), &xx),
            &yyyy,
        ));
        // M = 3XX + a·ZZ²
        let m = self.add(
            &self.add(&self.double_value(&xx), &xx),
            &self.mul(&self.a, &self.square(&zz)),
        );
        let x = self.sub(&self.square(&m), &self.double_value(&s));
        let eight_yyyy = self.double_value(&self.double_value(&self.double_value(&yyyy)));
        let y = self.sub(&self.mul(&m, &self.sub(&s, &x)), &eight_yyyy);
        let z = self.sub(
            &self.sub(&self.square(&self.add(&point.y, &point.z)), &yy),
            &zz,
        );
        Point { x, y, z }
    }

    /// Point addition ("add-2007-bl"), with the special cases handled.
    fn add_points(&self, p: &Point, q: &Point) -> Point {
        if self.is_zero(&p.z) {
            return *q;
        }
        if self.is_zero(&q.z) {
            return *p;
        }
        let z1z1 = self.square(&p.z);
        let z2z2 = self.square(&q.z);
        let u1 = self.mul(&p.x, &z2z2);
        let u2 = self.mul(&q.x, &z1z1);
        let s1 = self.mul(&self.mul(&p.y, &q.z), &z2z2);
        let s2 = self.mul(&self.mul(&q.y, &p.z), &z1z1);
        let h = self.sub(&u2, &u1);
        let r = self.double_value(&self.sub(&s2, &s1));
        if self.is_zero(&h) {
            // Same x: the same point, or a point and its negative.
            return if self.is_zero(&r) {
                self.double(p)
            } else {
                Self::INFINITY
            };
        }
        let i = self.square(&self.double_value(&h));
        let j = self.mul(&h, &i);
        let v = self.mul(&u1, &i);
        let x = self.sub(&self.sub(&self.square(&r), &j), &self.double_value(&v));
        let y = self.sub(
            &self.mul(&r, &self.sub(&v, &x)),
            &self.double_value(&self.mul(&s1, &j)),
        );
        let z = self.mul(
            &self.sub(&self.sub(&self.square(&self.add(&p.z, &q.z)), &z1z1), &z2z2),
            &h,
        );
        Point { x, y, z }
    }

    /// The odd multiples `P, 3P, …, (2·count - 1)P`.
    fn odd_multiples(&self, point: &Point, count: usize) -> Vec<Point> {
        let twice = self.double(point);
        let mut table = Vec::with_capacity(count);
        table.push(*point);
        for index in 1..count {
            let next = self.add_points(&table[index - 1], &twice);
            table.push(next);
        }
        table
    }

    /// `result ± table[|digit| / 2]` for a nonzero digit of a non-adjacent
    /// form.
    fn add_digit(&self, result: &Point, table: &[Point], digit: i8) -> Point {
        let mut point = table[usize::from(digit.unsigned_abs()) / 2];
        if digit < 0 {
            point.y = self.sub(&ZERO, &point.y);
        }
        self.add_points(result, &point)
    }

    /// `u1·G + u2·Q`, scanning both scalars together (Straus, also known
    /// as Shamir's trick) in non-adjacent form. Scalars are plain numbers
    /// below the order.
    fn double_scalar_mul(&self, u1: &[u64], u2: &[u64], q: &Point) -> Point {
        let digits_g = bigint::wnaf(u1, GENERATOR_WINDOW);
        let digits_q = bigint::wnaf(u2, POINT_WINDOW);
        let table_q = self.odd_multiples(q, 1 << (POINT_WINDOW - 2));
        let mut result = Self::INFINITY;
        for index in (0..digits_g.len().max(digits_q.len())).rev() {
            result = self.double(&result);
            if let Some(&digit) = digits_g.get(index).filter(|&&digit| digit != 0) {
                result = self.add_digit(&result, &self.generator_multiples, digit);
            }
            if let Some(&digit) = digits_q.get(index).filter(|&&digit| digit != 0) {
                result = self.add_digit(&result, &table_q, digit);
            }
        }
        result
    }

    /// The affine x coordinate as a plain number; `None` at infinity.
    fn affine_x(&self, point: &Point) -> Option<Element> {
        if self.is_zero(&point.z) {
            return None;
        }
        let k = self.limbs();
        let mut inverse = ZERO;
        self.field.invert_prime(&point.z[..k], &mut inverse[..k]);
        let x = self.mul(&point.x, &self.square(&inverse));
        let mut plain = ZERO;
        self.field.from_montgomery(&x[..k], &mut plain[..k]);
        Some(plain)
    }
}

/// An ECDSA public key: a point on a named curve.
#[derive(Clone, Copy)]
pub struct EcPublicKey {
    curve: Curve,
    point: Point,
}

impl std::fmt::Debug for EcPublicKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EcPublicKey")
            .field("curve", &self.curve)
            .finish_non_exhaustive()
    }
}

impl EcPublicKey {
    /// A key from its encoded point (SEC 1 §2.3.4), as certificates carry
    /// it: `04 || X || Y`, or the compressed `02`/`03 || X`.
    ///
    /// # Errors
    /// [`CryptoError::InvalidKey`] when the encoding is malformed or the
    /// point is not on the curve.
    pub fn from_sec1(curve: Curve, encoded: &[u8]) -> Result<Self, CryptoError> {
        let params = curve.parameters();
        let size = params.coordinate_len;
        let k = params.limbs();
        let element = |bytes: &[u8]| -> Result<Element, CryptoError> {
            let plain = bigint::from_be_bytes(bytes, k).ok_or(CryptoError::InvalidKey)?;
            if bigint::compare(&plain, params.field.value()) != Ordering::Less {
                return Err(CryptoError::InvalidKey);
            }
            let mut out = ZERO;
            params.field.to_montgomery(&plain, &mut out[..k]);
            Ok(out)
        };
        let (&form, rest) = encoded.split_first().ok_or(CryptoError::InvalidKey)?;
        let (x, y) = match form {
            4 if rest.len() == 2 * size => (element(&rest[..size])?, element(&rest[size..])?),
            2 | 3 if rest.len() == size => {
                let x = element(rest)?;
                let square = params.add(
                    &params.mul(&params.add(&params.square(&x), &params.a), &x),
                    &params.b,
                );
                let mut y = ZERO;
                params
                    .field
                    .pow(&square[..k], &params.root_exponent[..k], &mut y[..k]);
                if params.square(&y) != square {
                    return Err(CryptoError::InvalidKey);
                }
                let mut plain = ZERO;
                params.field.from_montgomery(&y[..k], &mut plain[..k]);
                if u8::from(plain[0] & 1 == 1) != form - 2 {
                    y = params.sub(&ZERO, &y);
                }
                (x, y)
            }
            _ => return Err(CryptoError::InvalidKey),
        };
        if !params.on_curve(&x, &y) {
            return Err(CryptoError::InvalidKey);
        }
        let mut one = ZERO;
        one[..k].copy_from_slice(params.field.one());
        Ok(Self {
            curve,
            point: Point { x, y, z: one },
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
        let params = self.curve.parameters();
        let order = &params.order;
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
        let take = digest.len().min(params.order_bits.div_ceil(8));
        let mut e =
            bigint::from_be_bytes(&digest[..take], take.div_ceil(8).max(1)).unwrap_or_default();
        let excess = (8 * take).saturating_sub(params.order_bits);
        if excess > 0 {
            let mut carry = 0;
            for limb in e.iter_mut().rev() {
                let next = *limb << (64 - excess);
                *limb = (*limb >> excess) | carry;
                carry = next;
            }
        }
        let e = order.reduce(&e);

        // w = s⁻¹, u1 = e·w, u2 = r·w, all modulo the order.
        let montgomery = |value: &[u64]| {
            let mut out = vec![0u64; k];
            order.to_montgomery(value, &mut out);
            out
        };
        let (s_m, e_m, r_m) = (montgomery(&s), montgomery(&e), montgomery(&r));
        let mut w = vec![0u64; k];
        order.invert_prime(&s_m, &mut w);
        let product = |a: &[u64]| {
            let mut in_form = vec![0u64; k];
            order.mul(a, &w, &mut in_form);
            let mut plain = vec![0u64; k];
            order.from_montgomery(&in_form, &mut plain);
            plain
        };
        let (u1, u2) = (product(&e_m), product(&r_m));

        let sum = params.double_scalar_mul(&u1, &u2, &self.point);
        let Some(x) = params.affine_x(&sum) else {
            return false;
        };
        // Valid when x mod n equals r. x is below p, and p can exceed n.
        order.reduce(&x[..params.limbs()]) == r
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

    #[test]
    fn base_points_are_on_their_curves_and_have_the_stated_order() {
        for curve in ALL {
            let params = curve.parameters();
            let g = &params.generator;
            assert!(params.on_curve(&g.x, &g.y), "{curve:?}");
            // n·G is the point at infinity, and (n - 1)·G is not.
            let order = params.order.value().to_vec();
            let zero = vec![0u64; order.len()];
            let at_order = params.double_scalar_mul(&order, &zero, g);
            assert!(params.is_zero(&at_order.z), "{curve:?}");
            let mut below = order.clone();
            below[0] -= 1;
            let before = params.double_scalar_mul(&below, &zero, g);
            assert!(!params.is_zero(&before.z), "{curve:?}");
            // (n - 1)·G = -G: the same x.
            let k = params.limbs();
            let mut gx = ZERO;
            params.field.from_montgomery(&g.x[..k], &mut gx[..k]);
            assert_eq!(params.affine_x(&before), Some(gx), "{curve:?}");
        }
    }

    #[test]
    fn point_encodings() {
        for curve in ALL {
            let params = curve.parameters();
            let k = params.limbs();
            let size = curve.coordinate_len();
            let plain = |value: &Element| {
                let mut out = ZERO;
                params.field.from_montgomery(&value[..k], &mut out[..k]);
                bigint::to_be_bytes(&out[..k], size).unwrap()
            };
            let (x, y) = (plain(&params.generator.x), plain(&params.generator.y));
            let mut uncompressed = vec![4];
            uncompressed.extend_from_slice(&x);
            uncompressed.extend_from_slice(&y);
            let key = EcPublicKey::from_sec1(curve, &uncompressed).unwrap();
            let mut compressed = vec![2 + (y[size - 1] & 1)];
            compressed.extend_from_slice(&x);
            let same = EcPublicKey::from_sec1(curve, &compressed).unwrap();
            assert_eq!(key.point.y, same.point.y, "{curve:?}");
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
