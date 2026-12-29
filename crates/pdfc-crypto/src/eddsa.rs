//! Checking `EdDSA` signatures (RFC 8032): Ed25519 and Ed448, which
//! ISO/TS 32002 adds to PDF signatures.
//!
//! Verification only, on public values, in variable time. See
//! [`crate::rsa`] for why there is no signing here.
//!
//! Both curves run on the same arithmetic: a twisted Edwards curve
//! `a·x² + y² = 1 + d·x²·y²` over a prime field, with the complete
//! addition law in extended coordinates (Hisil, Wong, Carter and Dawson,
//! 2008), which needs no special cases.

use std::cmp::Ordering;
use std::sync::OnceLock;

use crate::CryptoError;
use crate::bigint::{self, Modulus};
use crate::sha2::Sha512;
use crate::sha3::Shake256;

/// Width of the non-adjacent form of the base point's scalar: its table is
/// built once for each curve.
const BASE_WINDOW: u32 = 7;
/// Width of the non-adjacent form of the public key's scalar: its table is
/// built for each signature.
const POINT_WINDOW: u32 = 5;

/// Limbs of the larger field (Ed448).
const LIMBS_MAX: usize = 7;

type Element = [u64; LIMBS_MAX];

const ZERO: Element = [0; LIMBS_MAX];

/// The Ed448 base point, encoded (RFC 8032 §5.2).
const ED448_BASE: [u8; 57] = [
    0x14, 0xfa, 0x30, 0xf2, 0x5b, 0x79, 0x08, 0x98, 0xad, 0xc8, 0xd7, 0x4e, 0x2c, 0x13, 0xbd, 0xfd,
    0xc4, 0x39, 0x7c, 0xe6, 0x1c, 0xff, 0xd3, 0x3a, 0xd7, 0xc2, 0xa0, 0x05, 0x1e, 0x9c, 0x78, 0x87,
    0x40, 0x98, 0xa3, 0x6c, 0x73, 0x73, 0xea, 0x4b, 0x62, 0xc7, 0xc9, 0x56, 0x37, 0x20, 0x76, 0x88,
    0x24, 0xbc, 0xb6, 0x6e, 0x71, 0x46, 0x3f, 0x69, 0x00,
];

/// A point in extended coordinates: `x = X/Z`, `y = Y/Z`, `T = XY/Z`.
#[derive(Clone, Copy)]
struct Point {
    x: Element,
    y: Element,
    z: Element,
    t: Element,
}

/// How square roots are taken in the field.
#[derive(Clone, Copy)]
enum Root {
    /// `p ≡ 5 (mod 8)`: the power `(p + 3) / 8`, corrected by a square
    /// root of -1 when needed (Ed25519).
    FiveModEight { minus_one: Element },
    /// `p ≡ 3 (mod 4)`: the power `(p + 1) / 4` (Ed448).
    ThreeModFour,
}

struct Curve {
    field: Modulus,
    order: Modulus,
    a: Element,
    d: Element,
    a_is_minus_one: bool,
    one: Element,
    base: Point,
    /// The odd multiples of the base point up to `2^(BASE_WINDOW-1) - 1`.
    base_multiples: Vec<Point>,
    /// Length of an encoded point or scalar in bytes.
    encoded_len: usize,
    root: Root,
    root_exponent: Vec<u64>,
}

/// Decimal digits to limbs, for the group orders, which are not round in
/// any base.
fn decimal(digits: &str, limbs: usize) -> Vec<u64> {
    let mut value = vec![0u64; limbs];
    for digit in digits.bytes() {
        let mut carry = u128::from(digit - b'0');
        for limb in &mut value {
            let product = u128::from(*limb) * 10 + carry;
            *limb = product as u64;
            carry = product >> 64;
        }
        assert_eq!(carry, 0);
    }
    value
}

impl Curve {
    #[allow(clippy::expect_used)] // The constants are checked by the tests.
    fn new(
        prime: &[u64],
        order: &[u64],
        a_is_minus_one: bool,
        d: impl FnOnce(&Curve) -> Element,
        base: &[u8],
    ) -> Self {
        let field = Modulus::new(prime).expect("odd prime");
        let order = Modulus::new(order).expect("odd order");
        let k = field.limbs();
        let mut one = ZERO;
        one[..k].copy_from_slice(field.one());
        // (p + 3) / 8 or (p + 1) / 4, by shifting p and adding one.
        let five_mod_eight = prime[0] & 7 == 5;
        let shift = if five_mod_eight { 3 } else { 2 };
        assert!(five_mod_eight || prime[0] & 3 == 3);
        let mut root_exponent = prime.to_vec();
        let mut carry = 0;
        for limb in root_exponent.iter_mut().rev() {
            let next = *limb & ((1 << shift) - 1);
            *limb = (*limb >> shift) | (carry << (64 - shift));
            carry = next;
        }
        for limb in &mut root_exponent {
            let (sum, overflow) = limb.overflowing_add(1);
            *limb = sum;
            if !overflow {
                break;
            }
        }
        let mut curve = Self {
            field,
            order,
            a: one,
            d: ZERO,
            one,
            base: Point {
                x: ZERO,
                y: one,
                z: one,
                t: ZERO,
            },
            a_is_minus_one,
            base_multiples: Vec::new(),
            encoded_len: base.len(),
            root: Root::ThreeModFour,
            root_exponent,
        };
        if a_is_minus_one {
            curve.a = curve.sub(&ZERO, &one);
        }
        if five_mod_eight {
            // 2^((p-1)/4) is a square root of -1, since 2 is not a square.
            let two = curve.add(&one, &one);
            let mut exponent = prime.to_vec();
            let mut carry = 0;
            for limb in exponent.iter_mut().rev() {
                let next = *limb & 3;
                *limb = (*limb >> 2) | (carry << 62);
                carry = next;
            }
            let mut minus_one = ZERO;
            curve.field.pow(&two[..k], &exponent, &mut minus_one[..k]);
            curve.root = Root::FiveModEight { minus_one };
        }
        let d = d(&curve);
        curve.d = d;
        let base = curve.decode(base).expect("base point decodes");
        curve.base = base;
        curve.base_multiples = curve.odd_multiples(&base, 1 << (BASE_WINDOW - 2));
        curve
    }

    fn ed25519() -> &'static Self {
        static CURVE: OnceLock<Curve> = OnceLock::new();
        CURVE.get_or_init(|| {
            // p = 2^255 - 19.
            let prime = [
                0xffff_ffff_ffff_ffed,
                u64::MAX,
                u64::MAX,
                0x7fff_ffff_ffff_ffff,
            ];
            // L = 2^252 + 27742317777372353535851937790883648493.
            let mut order = decimal("27742317777372353535851937790883648493", 4);
            order[3] |= 1 << 60;
            let base = {
                let mut bytes = [0x66u8; 32];
                bytes[0] = 0x58;
                bytes
            };
            Self::new(
                &prime,
                &order,
                true,
                |curve| {
                    // d = -121665 / 121666.
                    let numerator = curve.sub(&ZERO, &curve.small(121_665));
                    curve.mul(&numerator, &curve.invert(&curve.small(121_666)))
                },
                &base,
            )
        })
    }

    fn ed448() -> &'static Self {
        static CURVE: OnceLock<Curve> = OnceLock::new();
        CURVE.get_or_init(|| {
            // p = 2^448 - 2^224 - 1.
            let prime = [
                u64::MAX,
                u64::MAX,
                u64::MAX,
                0xffff_fffe_ffff_ffff,
                u64::MAX,
                u64::MAX,
                u64::MAX,
            ];
            // L = 2^446 - 13818066809895115352007386748515426880336692474882178609894547503885.
            let tail = decimal(
                "13818066809895115352007386748515426880336692474882178609894547503885",
                7,
            );
            let mut order = [0u64; 7];
            order[6] = 1 << 62;
            let mut borrow = false;
            for (limb, &subtract) in order.iter_mut().zip(&tail) {
                let (difference, first) = limb.overflowing_sub(subtract);
                let (difference, second) = difference.overflowing_sub(u64::from(borrow));
                *limb = difference;
                borrow = first | second;
            }
            assert!(!borrow);
            Self::new(
                &prime,
                &order,
                false,
                // d = -39081.
                |curve| curve.sub(&ZERO, &curve.small(39_081)),
                &ED448_BASE,
            )
        })
    }

    fn limbs(&self) -> usize {
        self.field.limbs()
    }

    /// A small number in Montgomery form.
    fn small(&self, value: u64) -> Element {
        let k = self.limbs();
        let mut plain = ZERO;
        plain[0] = value;
        let mut out = ZERO;
        self.field.to_montgomery(&plain[..k], &mut out[..k]);
        out
    }

    fn mul(&self, a: &Element, b: &Element) -> Element {
        let k = self.limbs();
        let mut out = ZERO;
        self.field.mul(&a[..k], &b[..k], &mut out[..k]);
        out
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

    fn invert(&self, a: &Element) -> Element {
        let k = self.limbs();
        let mut out = ZERO;
        self.field.invert_prime(&a[..k], &mut out[..k]);
        out
    }

    fn plain(&self, a: &Element) -> Element {
        let k = self.limbs();
        let mut out = ZERO;
        self.field.from_montgomery(&a[..k], &mut out[..k]);
        out
    }

    /// A square root of `value`, if it has one.
    fn sqrt(&self, value: &Element) -> Option<Element> {
        let k = self.limbs();
        let mut root = ZERO;
        self.field
            .pow(&value[..k], &self.root_exponent, &mut root[..k]);
        if self.mul(&root, &root) == *value {
            return Some(root);
        }
        if let Root::FiveModEight { minus_one } = &self.root {
            let other = self.mul(&root, minus_one);
            if self.mul(&other, &other) == *value {
                return Some(other);
            }
        }
        None
    }

    fn identity(&self) -> Point {
        Point {
            x: ZERO,
            y: self.one,
            z: self.one,
            t: ZERO,
        }
    }

    fn add_points(&self, p: &Point, q: &Point) -> Point {
        let a = self.mul(&p.x, &q.x);
        let b = self.mul(&p.y, &q.y);
        let c = self.mul(&self.mul(&p.t, &self.d), &q.t);
        let d = self.mul(&p.z, &q.z);
        let e = self.sub(
            &self.sub(&self.mul(&self.add(&p.x, &p.y), &self.add(&q.x, &q.y)), &a),
            &b,
        );
        let f = self.sub(&d, &c);
        let g = self.add(&d, &c);
        let h = self.sub(&b, &self.mul(&self.a, &a));
        Point {
            x: self.mul(&e, &f),
            y: self.mul(&g, &h),
            z: self.mul(&f, &g),
            t: self.mul(&e, &h),
        }
    }

    /// Doubling (Hisil, Wong, Carter and Dawson, 2008): four squarings and
    /// four products where the addition needs nine products.
    fn double(&self, p: &Point) -> Point {
        let a = self.mul(&p.x, &p.x);
        let b = self.mul(&p.y, &p.y);
        let zz = self.mul(&p.z, &p.z);
        let c = self.add(&zz, &zz);
        let d = if self.a_is_minus_one {
            self.sub(&ZERO, &a)
        } else {
            a
        };
        let sum = self.add(&p.x, &p.y);
        let e = self.sub(&self.sub(&self.mul(&sum, &sum), &a), &b);
        let g = self.add(&d, &b);
        let f = self.sub(&g, &c);
        let h = self.sub(&d, &b);
        Point {
            x: self.mul(&e, &f),
            y: self.mul(&g, &h),
            z: self.mul(&f, &g),
            t: self.mul(&e, &h),
        }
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
        let point = table[usize::from(digit.unsigned_abs()) / 2];
        if digit < 0 {
            self.add_points(result, &self.negate(&point))
        } else {
            self.add_points(result, &point)
        }
    }

    fn negate(&self, p: &Point) -> Point {
        Point {
            x: self.sub(&ZERO, &p.x),
            y: p.y,
            z: p.z,
            t: self.sub(&ZERO, &p.t),
        }
    }

    /// `s·B + k·Q`, scanning both scalars together in non-adjacent form.
    fn double_scalar_mul(&self, s: &[u64], k: &[u64], q: &Point) -> Point {
        let digits_b = bigint::wnaf(s, BASE_WINDOW);
        let digits_q = bigint::wnaf(k, POINT_WINDOW);
        let table_q = self.odd_multiples(q, 1 << (POINT_WINDOW - 2));
        let mut result = self.identity();
        for index in (0..digits_b.len().max(digits_q.len())).rev() {
            result = self.double(&result);
            if let Some(&digit) = digits_b.get(index).filter(|&&digit| digit != 0) {
                result = self.add_digit(&result, &self.base_multiples, digit);
            }
            if let Some(&digit) = digits_q.get(index).filter(|&&digit| digit != 0) {
                result = self.add_digit(&result, &table_q, digit);
            }
        }
        result
    }

    /// Reads an encoded point (RFC 8032 §5.1.3 and §5.2.3): `y` in
    /// little-endian with the sign of `x` in the top bit.
    fn decode(&self, encoded: &[u8]) -> Option<Point> {
        if encoded.len() != self.encoded_len {
            return None;
        }
        let k = self.limbs();
        let (&last, rest) = encoded.split_last()?;
        let sign = last >> 7;
        let mut big_endian = Vec::with_capacity(encoded.len());
        big_endian.push(last & 0x7f);
        big_endian.extend(rest.iter().rev());
        let y_plain = bigint::from_be_bytes(&big_endian, k)?;
        if bigint::compare(&y_plain, self.field.value()) != Ordering::Less {
            return None;
        }
        let mut y = ZERO;
        self.field.to_montgomery(&y_plain, &mut y[..k]);
        // x² = (y² - 1) / (d·y² - a)
        let yy = self.mul(&y, &y);
        let numerator = self.sub(&yy, &self.one);
        let denominator = self.sub(&self.mul(&self.d, &yy), &self.a);
        let mut x = self.sqrt(&self.mul(&numerator, &self.invert(&denominator)))?;
        let x_plain = self.plain(&x);
        if bigint::is_zero(&x_plain[..k]) && sign == 1 {
            return None;
        }
        if (x_plain[0] & 1) as u8 != sign {
            x = self.sub(&ZERO, &x);
        }
        Some(Point {
            x,
            y,
            z: self.one,
            t: self.mul(&x, &y),
        })
    }

    /// The canonical encoding of a point.
    fn encode(&self, point: &Point) -> Vec<u8> {
        let k = self.limbs();
        let inverse = self.invert(&point.z);
        let x = self.plain(&self.mul(&point.x, &inverse));
        let y = self.plain(&self.mul(&point.y, &inverse));
        let mut out = vec![0u8; self.encoded_len];
        for (index, byte) in out.iter_mut().enumerate() {
            *byte = (y[..k].get(index / 8).copied().unwrap_or(0) >> (8 * (index % 8))) as u8;
        }
        if let Some(last) = out.last_mut() {
            *last |= ((x[0] & 1) as u8) << 7;
        }
        out
    }

    /// A little-endian scalar below the group order, as limbs.
    fn scalar(&self, bytes: &[u8]) -> Option<Vec<u64>> {
        let big_endian: Vec<u8> = bytes.iter().rev().copied().collect();
        let value = bigint::from_be_bytes(&big_endian, self.order.limbs())?;
        (bigint::compare(&value, self.order.value()) == Ordering::Less).then_some(value)
    }

    /// Checks `[s]B = R + [k]A` by computing `[s]B - [k]A` and comparing
    /// its encoding with `R` as given. `negated` is `-A`, and `digest` the
    /// little-endian hash that gives `k`.
    fn verify(&self, negated: &Point, signature: &[u8], digest: &[u8]) -> bool {
        if signature.len() != 2 * self.encoded_len {
            return false;
        }
        let (r, s) = signature.split_at(self.encoded_len);
        let Some(s) = self.scalar(s) else {
            return false;
        };
        let big_endian: Vec<u8> = digest.iter().rev().copied().collect();
        let Some(wide) = bigint::from_be_bytes(&big_endian, digest.len().div_ceil(8)) else {
            return false;
        };
        let k = self.order.reduce(&wide);
        let point = self.double_scalar_mul(&s, &k, negated);
        self.encode(&point) == r
    }
}

/// An Ed25519 public key.
#[derive(Clone, Copy)]
pub struct Ed25519PublicKey {
    encoded: [u8; 32],
    negated: Point,
}

impl std::fmt::Debug for Ed25519PublicKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ed25519PublicKey").finish_non_exhaustive()
    }
}

impl Ed25519PublicKey {
    /// Length of a signature in bytes.
    pub const SIGNATURE_LEN: usize = 64;

    /// A key from its 32-byte encoding.
    ///
    /// # Errors
    /// [`CryptoError::InvalidKey`] when the bytes are not a point of the
    /// curve.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, CryptoError> {
        let curve = Curve::ed25519();
        let encoded: [u8; 32] = bytes.try_into().map_err(|_| CryptoError::InvalidKey)?;
        let point = curve.decode(bytes).ok_or(CryptoError::InvalidKey)?;
        Ok(Self {
            encoded,
            negated: curve.negate(&point),
        })
    }

    /// Checks a 64-byte signature over `message` (pure Ed25519, RFC 8032
    /// §5.1.7). A signature whose `S` is not below the group order is
    /// rejected, so a valid signature has one encoding.
    #[must_use]
    pub fn verify(&self, message: &[u8], signature: &[u8]) -> bool {
        let Some(r) = signature.get(..32) else {
            return false;
        };
        let mut hasher = Sha512::new();
        hasher.update(r);
        hasher.update(&self.encoded);
        hasher.update(message);
        Curve::ed25519().verify(&self.negated, signature, &hasher.finalize())
    }
}

/// An Ed448 public key.
#[derive(Clone, Copy)]
pub struct Ed448PublicKey {
    encoded: [u8; 57],
    negated: Point,
}

impl std::fmt::Debug for Ed448PublicKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ed448PublicKey").finish_non_exhaustive()
    }
}

impl Ed448PublicKey {
    /// Length of a signature in bytes.
    pub const SIGNATURE_LEN: usize = 114;

    /// A key from its 57-byte encoding.
    ///
    /// # Errors
    /// [`CryptoError::InvalidKey`] when the bytes are not a point of the
    /// curve.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, CryptoError> {
        let curve = Curve::ed448();
        let encoded: [u8; 57] = bytes.try_into().map_err(|_| CryptoError::InvalidKey)?;
        let point = curve.decode(bytes).ok_or(CryptoError::InvalidKey)?;
        Ok(Self {
            encoded,
            negated: curve.negate(&point),
        })
    }

    /// Checks a 114-byte signature over `message` (pure Ed448 with an
    /// empty context, RFC 8032 §5.2.7).
    #[must_use]
    pub fn verify(&self, message: &[u8], signature: &[u8]) -> bool {
        let Some(r) = signature.get(..57) else {
            return false;
        };
        let mut hasher = Shake256::new();
        // dom4(0, ""): the scheme's name, the prehash flag, the length of
        // the (empty) context.
        hasher.update(b"SigEd448\x00\x00");
        hasher.update(r);
        hasher.update(&self.encoded);
        hasher.update(message);
        let mut digest = [0u8; 114];
        hasher.read(&mut digest);
        Curve::ed448().verify(&self.negated, signature, &digest)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn unhex(hex: &str) -> Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn base_points_have_the_stated_order() {
        for curve in [Curve::ed25519(), Curve::ed448()] {
            let order = curve.order.value().to_vec();
            let zero = vec![0u64; order.len()];
            let at_order = curve.double_scalar_mul(&order, &zero, &curve.base);
            assert_eq!(curve.encode(&at_order), curve.encode(&curve.identity()));
            let mut below = order;
            below[0] -= 1;
            let before = curve.double_scalar_mul(&below, &zero, &curve.base);
            assert_eq!(
                curve.encode(&before),
                curve.encode(&curve.negate(&curve.base))
            );
        }
    }

    #[test]
    fn rfc_8032_ed25519() {
        // Test 1 (empty message) and test 2 (one byte).
        let key = Ed25519PublicKey::from_bytes(&unhex(
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
        ))
        .unwrap();
        let signature = unhex(
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155\
             5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
        );
        assert!(key.verify(b"", &signature));
        assert!(!key.verify(b"x", &signature));
        let key = Ed25519PublicKey::from_bytes(&unhex(
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
        ))
        .unwrap();
        let signature = unhex(
            "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da\
             085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
        );
        assert!(key.verify(&[0x72], &signature));
        let mut tampered = signature.clone();
        tampered[40] ^= 1;
        assert!(!key.verify(&[0x72], &tampered));
        assert!(!key.verify(&[0x72], &signature[..63]));
    }

    #[test]
    fn rfc_8032_ed448() {
        // The empty message.
        let key = Ed448PublicKey::from_bytes(&unhex(
            "5fd7449b59b461fd2ce787ec616ad46a1da1342485a70e1f8a0ea75d80e96778\
             edf124769b46c7061bd6783df1e50f6cd1fa1abeafe8256180",
        ))
        .unwrap();
        let signature = unhex(
            "533a37f6bbe457251f023c0d88f976ae2dfb504a843e34d2074fd823d41a591f\
             2b233f034f628281f2fd7a22ddd47d7828c59bd0a21bfd3980ff0d2028d4b18a\
             9df63e006c5d1c2d345b925d8dc00b4104852db99ac5c7cdda8530a113a0f4db\
             b61149f05a7363268c71d95808ff2e652600",
        );
        assert!(key.verify(b"", &signature));
        assert!(!key.verify(b"x", &signature));
    }

    #[test]
    fn malformed_keys_are_refused() {
        assert!(Ed25519PublicKey::from_bytes(&[0; 31]).is_err());
        assert!(Ed448PublicKey::from_bytes(&[0; 56]).is_err());
        // y = 2 is not on Ed25519 (its x² is not a square).
        let mut bytes = [0u8; 32];
        bytes[0] = 2;
        assert!(Ed25519PublicKey::from_bytes(&bytes).is_err());
        // y = p is not canonical.
        let mut bytes = [0xffu8; 32];
        bytes[0] = 0xed;
        bytes[31] = 0x7f;
        assert!(Ed25519PublicKey::from_bytes(&bytes).is_err());
    }
}
