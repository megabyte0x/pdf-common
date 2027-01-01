//! The field of `p = 2^255 - 19`, for Ed25519.

use super::{Field, LIMBS_MAX, Number, wide};

/// Five limbs of 51 bits, so that sums need no carry.
///
/// A reduced element has limbs below 2^52, and every input of `mul` and
/// `square` must have limbs below 2^54.
pub(crate) struct P25519;

type Element = [u64; 5];

const MASK: u64 = (1 << 51) - 1;

/// `16p` by limbs, which keeps differences positive.
const P16: Element = [
    16 * ((1 << 51) - 19),
    16 * MASK,
    16 * MASK,
    16 * MASK,
    16 * MASK,
];

/// Brings limbs of any size below 2^52.
#[inline]
fn carry(a: Element) -> Element {
    [
        (a[0] & MASK) + 19 * (a[4] >> 51),
        (a[1] & MASK) + (a[0] >> 51),
        (a[2] & MASK) + (a[1] >> 51),
        (a[3] & MASK) + (a[2] >> 51),
        (a[4] & MASK) + (a[3] >> 51),
    ]
}

/// Brings sums of products, each below 2^115, to limbs below 2^52.
#[inline]
fn carry_wide(mut c: [u128; 5]) -> Element {
    c[1] += c[0] >> 51;
    c[2] += c[1] >> 51;
    c[3] += c[2] >> 51;
    c[4] += c[3] >> 51;
    let mut out = c.map(|sum| sum as u64 & MASK);
    // Below 19 · 2^(115 - 51) = 2^68.3, which needs the wide type only
    // here.
    let sum = u128::from(out[0]) + 19 * (c[4] >> 51);
    out[0] = sum as u64 & MASK;
    out[1] += (sum >> 51) as u64;
    out
}

impl Field for P25519 {
    type Element = Element;

    #[inline]
    fn zero(&self) -> Element {
        [0; 5]
    }

    #[inline]
    fn one(&self) -> Element {
        [1, 0, 0, 0, 0]
    }

    fn from_number(&self, value: &Number) -> Element {
        let [a, b, c, d, ..] = *value;
        [
            a & MASK,
            (a >> 51 | b << 13) & MASK,
            (b >> 38 | c << 26) & MASK,
            (c >> 25 | d << 39) & MASK,
            d >> 12,
        ]
    }

    fn to_number(&self, a: &Element) -> Number {
        // Below 2^255 + 2^52 · 19 < 2p after two carries.
        let mut a = carry(carry(*a));
        // The quotient by p is the carry out of a + 19.
        let mut quotient = 19;
        for limb in a {
            quotient = (limb + quotient) >> 51;
        }
        let mut rest = 19 * quotient;
        for limb in &mut a {
            rest += *limb;
            *limb = rest & MASK;
            rest >>= 51;
        }
        let mut out = [0; LIMBS_MAX];
        out[0] = a[0] | a[1] << 51;
        out[1] = a[1] >> 13 | a[2] << 38;
        out[2] = a[2] >> 26 | a[3] << 25;
        out[3] = a[3] >> 39 | a[4] << 12;
        out
    }

    #[inline]
    fn mul(&self, a: &Element, b: &Element) -> Element {
        // 2^255 = 19: what goes over the top comes back in 19 times.
        let b19 = [0, 19 * b[1], 19 * b[2], 19 * b[3], 19 * b[4]];
        carry_wide([
            wide(a[0], b[0])
                + wide(a[1], b19[4])
                + wide(a[2], b19[3])
                + wide(a[3], b19[2])
                + wide(a[4], b19[1]),
            wide(a[0], b[1])
                + wide(a[1], b[0])
                + wide(a[2], b19[4])
                + wide(a[3], b19[3])
                + wide(a[4], b19[2]),
            wide(a[0], b[2])
                + wide(a[1], b[1])
                + wide(a[2], b[0])
                + wide(a[3], b19[4])
                + wide(a[4], b19[3]),
            wide(a[0], b[3])
                + wide(a[1], b[2])
                + wide(a[2], b[1])
                + wide(a[3], b[0])
                + wide(a[4], b19[4]),
            wide(a[0], b[4])
                + wide(a[1], b[3])
                + wide(a[2], b[2])
                + wide(a[3], b[1])
                + wide(a[4], b[0]),
        ])
    }

    #[inline]
    fn square(&self, a: &Element) -> Element {
        let (a3_19, a4_19) = (19 * a[3], 19 * a[4]);
        let (twice0, twice1) = (2 * a[0], 2 * a[1]);
        carry_wide([
            wide(a[0], a[0]) + wide(twice1, a4_19) + wide(2 * a[2], a3_19),
            wide(a[3], a3_19) + wide(twice0, a[1]) + wide(2 * a[2], a4_19),
            wide(a[1], a[1]) + wide(twice0, a[2]) + wide(2 * a[3], a4_19),
            wide(a[4], a4_19) + wide(twice0, a[3]) + wide(twice1, a[2]),
            wide(a[2], a[2]) + wide(twice0, a[4]) + wide(twice1, a[3]),
        ])
    }

    #[inline]
    fn add(&self, a: &Element, b: &Element) -> Element {
        [
            a[0] + b[0],
            a[1] + b[1],
            a[2] + b[2],
            a[3] + b[3],
            a[4] + b[4],
        ]
    }

    #[inline]
    fn sub(&self, a: &Element, b: &Element) -> Element {
        carry([
            a[0] + P16[0] - b[0],
            a[1] + P16[1] - b[1],
            a[2] + P16[2] - b[2],
            a[3] + P16[3] - b[3],
            a[4] + P16[4] - b[4],
        ])
    }

    fn equal(&self, a: &Element, b: &Element) -> bool {
        self.to_number(a) == self.to_number(b)
    }

    /// The inverse, `a^(p - 2) = a^(2^255 - 21)`; zero stays zero.
    fn invert(&self, a: &Element) -> Element {
        let (x250, a11) = self.power_250(a);
        self.mul(&self.square_times(&x250, 5), &a11)
    }
}

impl P25519 {
    /// `(a^(2^250 - 1), a^11)`: where the powers below start.
    fn power_250(&self, a: &Element) -> (Element, Element) {
        let a2 = self.square(a);
        let a9 = self.mul(&self.square_times(&a2, 2), a);
        let a11 = self.mul(&a9, &a2);
        // `x_n` is a^(2^n - 1).
        let x5 = self.mul(&self.square(&a11), &a9);
        let x10 = self.mul(&self.square_times(&x5, 5), &x5);
        let x20 = self.mul(&self.square_times(&x10, 10), &x10);
        let x40 = self.mul(&self.square_times(&x20, 20), &x20);
        let x50 = self.mul(&self.square_times(&x40, 10), &x10);
        let x100 = self.mul(&self.square_times(&x50, 50), &x50);
        let x200 = self.mul(&self.square_times(&x100, 100), &x100);
        let x250 = self.mul(&self.square_times(&x200, 50), &x50);
        (x250, a11)
    }

    /// `a^((p - 5) / 8) = a^(2^252 - 3)`, for square roots.
    pub(crate) fn power_p58(&self, a: &Element) -> Element {
        let (x250, _) = self.power_250(a);
        self.mul(&self.square_times(&x250, 2), a)
    }
}
