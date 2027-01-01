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

#[cfg(all(target_arch = "x86_64", pdfc_avx512))]
#[clippy::msrv = "1.89"]
mod p448_lanes;

use std::cmp::Ordering;
use std::sync::OnceLock;

use crate::CryptoError;
use crate::bigint::{self, Modulus};
use crate::field::{Field, LIMBS_MAX, Number, P448, P25519, invert_each};
use crate::sha2::Sha512;
use crate::sha3::Shake256;

/// Width of the non-adjacent form of the base point's scalar: its table is
/// built once for each curve.
const BASE_WINDOW: u32 = 8;
/// Width of the non-adjacent form of the public key's scalar: its table is
/// built for each signature.
const POINT_WINDOW: u32 = 5;
/// Points in those tables: the odd multiples below half the window.
const BASE_POINTS: usize = 1 << (BASE_WINDOW - 2);
const POINT_POINTS: usize = 1 << (POINT_WINDOW - 2);

/// The base points, encoded (RFC 8032 §5.1 and §5.2).
const ED25519_BASE: [u8; 32] = {
    let mut bytes = [0x66; 32];
    bytes[0] = 0x58;
    bytes
};
const ED448_BASE: [u8; 57] = [
    0x14, 0xfa, 0x30, 0xf2, 0x5b, 0x79, 0x08, 0x98, 0xad, 0xc8, 0xd7, 0x4e, 0x2c, 0x13, 0xbd, 0xfd,
    0xc4, 0x39, 0x7c, 0xe6, 0x1c, 0xff, 0xd3, 0x3a, 0xd7, 0xc2, 0xa0, 0x05, 0x1e, 0x9c, 0x78, 0x87,
    0x40, 0x98, 0xa3, 0x6c, 0x73, 0x73, 0xea, 0x4b, 0x62, 0xc7, 0xc9, 0x56, 0x37, 0x20, 0x76, 0x88,
    0x24, 0xbc, 0xb6, 0x6e, 0x71, 0x46, 0x3f, 0x69, 0x00,
];

/// The group orders: 2^252 + 27742317777372353535851937790883648493 and
/// 2^446 - 13818066809895115352007386748515426880336692474882178609894547503885.
const ED25519_ORDER: [u64; 4] = [
    0x5812_631a_5cf5_d3ed,
    0x14de_f9de_a2f7_9cd6,
    0,
    0x1000_0000_0000_0000,
];
const ED448_ORDER: [u64; 7] = [
    0x2378_c292_ab58_44f3,
    0x216c_c272_8dc5_8f55,
    0xc44e_db49_aed6_3690,
    0xffff_ffff_7cca_23e9,
    u64::MAX,
    u64::MAX,
    0x3fff_ffff_ffff_ffff,
];

/// A field with the parameters of its curve.
trait EdwardsField: Field + Sized {
    /// The coefficient `a` of the curve is 1 or -1.
    const A_IS_MINUS_ONE: bool;
    /// The coefficient `d`.
    fn d(&self) -> Self::Element;
    /// A square root of `u / v`, if it has one, for a `v` that is not zero.
    fn root_of_ratio(&self, u: &Self::Element, v: &Self::Element) -> Option<Self::Element>;
    /// A number of at most 64 bits.
    fn small(&self, value: u64) -> Self::Element {
        let mut number = [0; LIMBS_MAX];
        number[0] = value;
        self.from_number(&number)
    }
    /// The table for the faster code of this curve, if it has one that
    /// runs on this CPU.
    #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
    fn lanes(&self, _base_multiples: &[Addend<Self>]) -> Option<p448_lanes::BaseTable> {
        None
    }
}

impl EdwardsField for P25519 {
    const A_IS_MINUS_ONE: bool = true;

    /// `-121665 / 121666`.
    fn d(&self) -> Self::Element {
        self.mul(
            &self.negate(&self.small(121_665)),
            &self.invert(&self.small(121_666)),
        )
    }

    /// RFC 8032 §5.1.3: the candidate `u·v³·(u·v⁷)^((p-5)/8)` squared is
    /// `u/v` or `-u/v`, if that is a square at all.
    fn root_of_ratio(&self, u: &Self::Element, v: &Self::Element) -> Option<Self::Element> {
        let uv = self.mul(u, v);
        let uv3 = self.mul(&uv, &self.square(v));
        let uv7 = self.mul(&uv3, &self.square_times(v, 2));
        let root = self.mul(&uv3, &self.power_p58(&uv7));
        let square = self.mul(v, &self.square(&root));
        if self.equal(&square, u) {
            return Some(root);
        }
        // 2^((p-1)/4) is a square root of -1, since 2 is not a square. It
        // is 2^((p-5)/8), squared, times 2.
        let two = self.small(2);
        let minus_one_root = self.mul(&self.square(&self.power_p58(&two)), &two);
        self.equal(&square, &self.negate(u))
            .then(|| self.mul(&root, &minus_one_root))
    }
}

impl EdwardsField for P448 {
    const A_IS_MINUS_ONE: bool = false;

    /// `-39081`.
    fn d(&self) -> Self::Element {
        self.negate(&self.small(39_081))
    }

    /// RFC 8032 §5.2.3: the candidate is `u³·v·(u⁵·v³)^((p-3)/4)`.
    fn root_of_ratio(&self, u: &Self::Element, v: &Self::Element) -> Option<Self::Element> {
        let uu = self.square(u);
        let uuuv = self.mul(&self.mul(&uu, u), v);
        let power = self.power_p34(&self.mul(&self.mul(&uuuv, &uu), &self.square(v)));
        let root = self.mul(&uuuv, &power);
        self.equal(&self.mul(v, &self.square(&root)), u)
            .then_some(root)
    }

    #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
    fn lanes(&self, base_multiples: &[Addend<Self>]) -> Option<p448_lanes::BaseTable> {
        let one = self.one();
        let plain = |addend| plain_addend(self, addend, &one);
        p448_lanes::BaseTable::new(&base_multiples.iter().map(plain).collect::<Vec<_>>())
    }
}

/// An addend with its `Z` as plain numbers.
#[cfg(all(target_arch = "x86_64", pdfc_avx512))]
fn plain_addend<F: Field>(f: &F, addend: &Addend<F>, z: &F::Element) -> p448_lanes::PlainAddend {
    p448_lanes::PlainAddend {
        x: f.to_number(&addend.x),
        y: f.to_number(&addend.y),
        x_plus_y: f.to_number(&addend.x_plus_y),
        y_minus_x: f.to_number(&addend.y_minus_x),
        dt: f.to_number(&addend.dt),
        z: f.to_number(z),
    }
}

/// A point by its coordinates.
struct Affine<F: Field> {
    x: F::Element,
    y: F::Element,
}

/// A point in extended coordinates: `x = X/Z`, `y = Y/Z`, `T = XY/Z`.
struct Point<F: Field> {
    x: F::Element,
    y: F::Element,
    z: F::Element,
    t: F::Element,
}

/// A point to be added more than once: what an addition needs of it.
struct Addend<F: Field> {
    x: F::Element,
    y: F::Element,
    x_plus_y: F::Element,
    y_minus_x: F::Element,
    /// `d·T`.
    dt: F::Element,
}

/// A sum before its last products: `X = EF`, `Y = GH`, `Z = FG`, `T = EH`.
struct Sum<F: Field> {
    e: F::Element,
    f: F::Element,
    g: F::Element,
    h: F::Element,
}

// Derived implementations would ask for `F: Copy`.
impl<F: Field> Clone for Affine<F> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<F: Field> Copy for Affine<F> {}

struct Curve<F: Field> {
    field: F,
    order: Modulus,
    d: F::Element,
    /// The odd multiples of the base point, with `Z = 1`.
    base_multiples: Vec<Addend<F>>,
    #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
    lanes: Option<p448_lanes::BaseTable>,
    /// Length of an encoded point or scalar in bytes.
    encoded_len: usize,
}

impl<F: EdwardsField> Curve<F> {
    #[allow(clippy::expect_used)] // The constants are checked by the tests.
    fn new(field: F, order: &[u64], base: &[u8]) -> Self {
        let mut curve = Self {
            d: field.d(),
            field,
            order: Modulus::new(order).expect("odd order"),
            base_multiples: Vec::new(),
            #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
            lanes: None,
            encoded_len: base.len(),
        };
        let base = curve.decode(base).expect("base point decodes");
        let multiples: [_; BASE_POINTS] = curve.odd_multiples(&base);
        let z: Vec<_> = multiples.iter().map(|(_, z)| *z).collect();
        let inverses = invert_each(&curve.field, &z);
        let f = &curve.field;
        curve.base_multiples = multiples
            .iter()
            .zip(&inverses)
            .map(|((point, _), inverse)| {
                curve.addend(&f.mul(&point.x, inverse), &f.mul(&point.y, inverse), None)
            })
            .collect();
        #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
        {
            curve.lanes = curve.field.lanes(&curve.base_multiples);
        }
        curve
    }

    /// The addend for `(x : y : 1)`, or with the given `T` for
    /// `(x : y : Z)`.
    fn addend(&self, x: &F::Element, y: &F::Element, t: Option<&F::Element>) -> Addend<F> {
        let f = &self.field;
        let product = t.copied().unwrap_or_else(|| f.mul(x, y));
        Addend {
            x: *x,
            y: *y,
            x_plus_y: f.add(x, y),
            y_minus_x: f.sub(y, x),
            dt: f.mul(&self.d, &product),
        }
    }

    fn identity(&self) -> Point<F> {
        let (zero, one) = (self.field.zero(), self.field.one());
        Point {
            x: zero,
            y: one,
            z: one,
            t: zero,
        }
    }

    /// The point that a sum stands for. Doubling does not use `T`, so it is
    /// left out (zero) when a doubling comes next.
    #[inline]
    fn point(&self, sum: &Sum<F>, with_t: bool) -> Point<F> {
        let f = &self.field;
        Point {
            x: f.mul(&sum.e, &sum.f),
            y: f.mul(&sum.g, &sum.h),
            z: f.mul(&sum.f, &sum.g),
            t: if with_t {
                f.mul(&sum.e, &sum.h)
            } else {
                f.zero()
            },
        }
    }

    /// `p ± q`, where `q` has the Z coordinate `z`, or one.
    #[inline]
    fn add(&self, p: &Point<F>, q: &Addend<F>, z: Option<&F::Element>, minus: bool) -> Sum<F> {
        let f = &self.field;
        // The negative of (x, y) is (-x, y): A and C change their sign, and
        // x + y becomes y - x.
        let a = f.mul(&p.x, &q.x);
        let b = f.mul(&p.y, &q.y);
        let c = f.mul(&p.t, &q.dt);
        let d = z.map_or(p.z, |z| f.mul(&p.z, z));
        let sums = f.mul(
            &f.add(&p.x, &p.y),
            if minus { &q.y_minus_x } else { &q.x_plus_y },
        );
        // E = sums - A - B, H = B - a·A, F = D - C, G = D + C.
        let e = if minus {
            f.sub(&f.add(&sums, &a), &b)
        } else {
            f.sub(&sums, &f.add(&a, &b))
        };
        let h = if F::A_IS_MINUS_ONE == minus {
            f.sub(&b, &a)
        } else {
            f.add(&b, &a)
        };
        let (less, more) = (f.sub(&d, &c), f.add(&d, &c));
        let (f, g) = if minus { (more, less) } else { (less, more) };
        Sum { e, f, g, h }
    }

    /// Doubling (Hisil, Wong, Carter and Dawson, 2008), without `T`.
    #[inline]
    fn double(&self, p: &Point<F>) -> Sum<F> {
        let f = &self.field;
        let a = f.square(&p.x);
        let b = f.square(&p.y);
        let c = {
            let zz = f.square(&p.z);
            f.add(&zz, &zz)
        };
        let both = f.add(&a, &b);
        let e = f.sub(&f.square(&f.add(&p.x, &p.y)), &both);
        // G = a·A + B, H = a·A - B, F = G - C.
        let (g, h) = if F::A_IS_MINUS_ONE {
            (f.sub(&b, &a), f.negate(&both))
        } else {
            (both, f.sub(&a, &b))
        };
        Sum {
            e,
            f: f.sub(&g, &c),
            g,
            h,
        }
    }

    /// The odd multiples `P, 3P, …, (2·COUNT - 1)P`, each with its Z.
    fn odd_multiples<const COUNT: usize>(
        &self,
        point: &Affine<F>,
    ) -> [(Addend<F>, F::Element); COUNT] {
        let f = &self.field;
        let mut next = Point {
            x: point.x,
            y: point.y,
            z: f.one(),
            t: f.mul(&point.x, &point.y),
        };
        let twice = self.point(&self.double(&next), true);
        let step = self.addend(&twice.x, &twice.y, Some(&twice.t));
        std::array::from_fn(|index| {
            if index > 0 {
                next = self.point(&self.add(&next, &step, Some(&twice.z), false), true);
            }
            (self.addend(&next.x, &next.y, Some(&next.t)), next.z)
        })
    }

    /// `s·B + k·Q`.
    fn double_scalar_mul(&self, s: &[u64], k: &[u64], q: &Affine<F>) -> Point<F> {
        #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
        if let Some(table) = &self.lanes {
            let f = &self.field;
            let multiples: [_; POINT_POINTS] = self.odd_multiples(q);
            let multiples = multiples.map(|(addend, z)| plain_addend(f, &addend, &z));
            let point = p448_lanes::double_scalar_mul(table, s, k, &multiples);
            let [x, y, z] = point.map(|number| f.from_number(&number));
            return Point {
                x,
                y,
                z,
                t: f.zero(),
            };
        }
        self.double_scalar_mul_portable(s, k, q)
    }

    /// [`Self::double_scalar_mul`], scanning both scalars together in
    /// non-adjacent form.
    fn double_scalar_mul_portable(&self, s: &[u64], k: &[u64], q: &Affine<F>) -> Point<F> {
        let digits_b = bigint::wnaf(s, BASE_WINDOW);
        let digits_q = bigint::wnaf(k, POINT_WINDOW);
        let table_q: [_; POINT_POINTS] = self.odd_multiples(q);
        let digit_at = |digits: &[i8], index: usize| digits.get(index).copied().unwrap_or(0);
        let mut result = self.identity();
        for index in (0..digits_b.len().max(digits_q.len())).rev() {
            let (b, q) = (digit_at(&digits_b, index), digit_at(&digits_q, index));
            result = self.point(&self.double(&result), b != 0 || q != 0);
            if b != 0 {
                let addend = &self.base_multiples[usize::from(b.unsigned_abs()) / 2];
                result = self.point(&self.add(&result, addend, None, b < 0), q != 0);
            }
            if q != 0 {
                let (addend, z) = &table_q[usize::from(q.unsigned_abs()) / 2];
                result = self.point(&self.add(&result, addend, Some(z), q < 0), false);
            }
        }
        result
    }

    /// Reads an encoded point (RFC 8032 §5.1.3 and §5.2.3): `y` in
    /// little-endian with the sign of `x` in the top bit.
    fn decode(&self, encoded: &[u8]) -> Option<Affine<F>> {
        if encoded.len() != self.encoded_len {
            return None;
        }
        let f = &self.field;
        let (&last, rest) = encoded.split_last()?;
        let sign = last >> 7;
        let y_plain: Number = little_endian(rest.iter().copied().chain([last & 0x7f]))?;
        let y = f.from_number(&y_plain);
        if f.to_number(&y) != y_plain {
            // Not below the prime.
            return None;
        }
        // x² = (y² - 1) / (d·y² - a), whose divisor is never zero because
        // a/d is not a square.
        let yy = f.square(&y);
        let numerator = f.sub(&yy, &f.one());
        let product = f.mul(&self.d, &yy);
        let denominator = if F::A_IS_MINUS_ONE {
            f.add(&product, &f.one())
        } else {
            f.sub(&product, &f.one())
        };
        let mut x = f.root_of_ratio(&numerator, &denominator)?;
        let x_plain = f.to_number(&x);
        if bigint::is_zero(&x_plain) && sign == 1 {
            return None;
        }
        if (x_plain[0] & 1) as u8 != sign {
            x = f.negate(&x);
        }
        Some(Affine { x, y })
    }

    /// The canonical encoding of a point.
    fn encode(&self, point: &Point<F>) -> Vec<u8> {
        let f = &self.field;
        let inverse = f.invert(&point.z);
        let x = f.to_number(&f.mul(&point.x, &inverse));
        let y = f.to_number(&f.mul(&point.y, &inverse));
        let mut out = vec![0u8; self.encoded_len];
        for (index, byte) in out.iter_mut().enumerate() {
            *byte = (y[index / 8] >> (8 * (index % 8))) as u8;
        }
        if let Some(last) = out.last_mut() {
            *last |= ((x[0] & 1) as u8) << 7;
        }
        out
    }

    /// Checks `[s]B = R + [k]A` by computing `[s]B - [k]A` and comparing
    /// its encoding with `R` as given. `negated` is `-A`, and `digest` the
    /// little-endian hash that gives `k`.
    fn verify(&self, negated: &Affine<F>, signature: &[u8], digest: &[u8]) -> bool {
        if signature.len() != 2 * self.encoded_len {
            return false;
        }
        let (r, s) = signature.split_at(self.encoded_len);
        // The scalar must be below the group order.
        let limbs = self.order.limbs();
        let Some(s) = little_endian::<LIMBS_MAX>(s.iter().copied()) else {
            return false;
        };
        let (s, above) = s.split_at(limbs);
        if !bigint::is_zero(above) || bigint::compare(s, self.order.value()) != Ordering::Less {
            return false;
        }
        // At most 114 bytes.
        let Some(wide) = little_endian::<15>(digest.iter().copied()) else {
            return false;
        };
        let k = self.order.reduce(&wide);
        let point = self.double_scalar_mul(s, &k, negated);
        self.encode(&point) == r
    }

    fn negate(&self, point: &Affine<F>) -> Affine<F> {
        Affine {
            x: self.field.negate(&point.x),
            y: point.y,
        }
    }
}

/// Little-endian bytes as `N` limbs; `None` when they don't fit.
fn little_endian<const N: usize>(bytes: impl Iterator<Item = u8>) -> Option<[u64; N]> {
    let mut out = [0; N];
    for (index, byte) in bytes.enumerate() {
        match out.get_mut(index / 8) {
            Some(limb) => *limb |= u64::from(byte) << (8 * (index % 8)),
            None if byte == 0 => {}
            None => return None,
        }
    }
    Some(out)
}

fn ed25519() -> &'static Curve<P25519> {
    static CURVE: OnceLock<Curve<P25519>> = OnceLock::new();
    CURVE.get_or_init(|| Curve::new(P25519, &ED25519_ORDER, &ED25519_BASE))
}

fn ed448() -> &'static Curve<P448> {
    static CURVE: OnceLock<Curve<P448>> = OnceLock::new();
    CURVE.get_or_init(|| Curve::new(P448, &ED448_ORDER, &ED448_BASE))
}

/// An Ed25519 public key.
#[derive(Clone, Copy)]
pub struct Ed25519PublicKey {
    encoded: [u8; 32],
    negated: Affine<P25519>,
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
        let curve = ed25519();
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
        ed25519().verify(&self.negated, signature, &hasher.finalize())
    }
}

/// An Ed448 public key.
#[derive(Clone, Copy)]
pub struct Ed448PublicKey {
    encoded: [u8; 57],
    negated: Affine<P448>,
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
        let curve = ed448();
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
        ed448().verify(&self.negated, signature, &digest)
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

    /// The orders in the decimal form of RFC 8032.
    #[test]
    fn orders_are_the_stated_ones() {
        let decimal = |digits: &str| {
            let mut value = [0u64; 7];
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
        };
        let mut order = decimal("27742317777372353535851937790883648493");
        order[3] += 1 << 60;
        assert_eq!(order[..4], ED25519_ORDER);
        let mut order =
            decimal("13818066809895115352007386748515426880336692474882178609894547503885");
        bigint::add_assign(&mut order, &ED448_ORDER);
        assert_eq!(order, [0, 0, 0, 0, 0, 0, 1 << 62]);
    }

    fn check_base_point<F: EdwardsField>(curve: &Curve<F>, base: &[u8]) {
        let base = curve.decode(base).unwrap();
        let negative = curve.negate(&base);
        let order = curve.order.value().to_vec();
        let (mut below, mut zero) = (order.clone(), vec![0u64; order.len()]);
        below[0] -= 1;
        let multiply = |s: &[u64], k: &[u64], q| curve.encode(&curve.double_scalar_mul(s, k, q));
        let identity = curve.encode(&curve.identity());
        let encoded = multiply(&zero, &below, &negative);
        assert_eq!(multiply(&order, &zero, &base), identity);
        assert_eq!(multiply(&zero, &order, &base), identity);
        assert_eq!(multiply(&zero, &zero, &base), identity);
        // s·B - s·B, and (order - 1)·B = -B.
        for scalar in [1, 2, 3, 0xffff_ffff_ffff_fff1] {
            zero[0] = scalar;
            assert_eq!(multiply(&zero, &zero, &negative), identity);
            assert_eq!(
                multiply(&below, &zero, &negative),
                multiply(&[0], &[scalar + 1], &negative)
            );
        }
        assert_eq!(
            curve.encode(&curve.double_scalar_mul(&[1], &[0], &base)),
            encoded
        );
    }

    #[test]
    fn base_points_have_the_stated_order() {
        check_base_point(ed25519(), &ED25519_BASE);
        check_base_point(ed448(), &ED448_BASE);
    }

    /// The lanes of Ed448 against the portable code, which the tests above
    /// do not run on a CPU with the instructions.
    #[test]
    fn both_double_scalar_products_agree() {
        fn check<F: EdwardsField>(curve: &Curve<F>, base: &[u8]) {
            let limbs = curve.order.limbs();
            let base = curve.decode(base).unwrap();
            let mut rng = crate::test_util::Rng(7);
            let mut scalars = vec![vec![0; limbs], curve.order.value().to_vec()];
            scalars[0][0] = 1;
            scalars[1][0] -= 1;
            for _ in 0..8 {
                let wide: Vec<u64> = (0..2 * limbs).map(|_| rng.next()).collect();
                scalars.push(curve.order.reduce(&wide));
            }
            for s in &scalars {
                for k in &scalars {
                    assert_eq!(
                        curve.encode(&curve.double_scalar_mul(s, k, &base)),
                        curve.encode(&curve.double_scalar_mul_portable(s, k, &base)),
                        "{s:x?} {k:x?}"
                    );
                }
            }
        }
        check(ed25519(), &ED25519_BASE);
        check(ed448(), &ED448_BASE);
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
