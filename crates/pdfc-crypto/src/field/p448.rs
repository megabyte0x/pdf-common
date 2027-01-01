//! The field of `p = 2^448 - 2^224 - 1`, for Ed448.

use super::{Field, LIMBS_MAX, Number, wide};

/// Eight limbs of 56 bits, so that sums need no carry.
///
/// A reduced element has limbs below 2^57, and every input of `mul` and
/// `square` must have limbs below 2^59.
pub(crate) struct P448;

type Element = [u64; 8];

const MASK: u64 = (1 << 56) - 1;

/// `8p` by limbs, which keeps differences positive.
const P8: Element = {
    let mut limbs = [8 * MASK; 8];
    limbs[4] = 8 * (MASK - 1);
    limbs
};

/// Brings limbs of any size below 2^57.
#[inline]
fn carry(a: Element) -> Element {
    // 2^448 = 2^224 + 1.
    let top = a[7] >> 56;
    [
        (a[0] & MASK) + top,
        (a[1] & MASK) + (a[0] >> 56),
        (a[2] & MASK) + (a[1] >> 56),
        (a[3] & MASK) + (a[2] >> 56),
        (a[4] & MASK) + (a[3] >> 56) + top,
        (a[5] & MASK) + (a[4] >> 56),
        (a[6] & MASK) + (a[5] >> 56),
        (a[7] & MASK) + (a[6] >> 56),
    ]
}

/// Brings `low + high·2^224`, sums of products, to limbs below 2^57.
#[inline]
fn carry_wide(mut low: [u128; 4], mut high: [u128; 4]) -> Element {
    // Two chains at once, each through half of the limbs.
    for index in 1..4 {
        low[index] += low[index - 1] >> 56;
        high[index] += high[index - 1] >> 56;
    }
    let (middle, top) = (low[3] >> 56, high[3] >> 56);
    let limb = |sum: u128| sum as u64 & MASK;
    // The carries have up to 70 bits.
    let first = u128::from(limb(low[0])) + top;
    let fifth = u128::from(limb(high[0])) + middle + top;
    [
        limb(first),
        limb(low[1]) + (first >> 56) as u64,
        limb(low[2]),
        limb(low[3]),
        limb(fifth),
        limb(high[1]) + (fifth >> 56) as u64,
        limb(high[2]),
        limb(high[3]),
    ]
}

/// The seven sums of a product of two numbers of four limbs.
#[inline]
fn product(a: &[u64; 4], b: &[u64; 4]) -> [u128; 7] {
    [
        wide(a[0], b[0]),
        wide(a[0], b[1]) + wide(a[1], b[0]),
        wide(a[0], b[2]) + wide(a[1], b[1]) + wide(a[2], b[0]),
        wide(a[0], b[3]) + wide(a[1], b[2]) + wide(a[2], b[1]) + wide(a[3], b[0]),
        wide(a[1], b[3]) + wide(a[2], b[2]) + wide(a[3], b[1]),
        wide(a[2], b[3]) + wide(a[3], b[2]),
        wide(a[3], b[3]),
    ]
}

#[inline]
fn square_product(a: &[u64; 4]) -> [u128; 7] {
    let twice = a.map(|limb| 2 * limb);
    [
        wide(a[0], a[0]),
        wide(twice[0], a[1]),
        wide(twice[0], a[2]) + wide(a[1], a[1]),
        wide(twice[0], a[3]) + wide(twice[1], a[2]),
        wide(twice[1], a[3]) + wide(a[2], a[2]),
        wide(twice[2], a[3]),
        wide(a[3], a[3]),
    ]
}

/// The product from Karatsuba's three: of the low halves, of the high
/// halves, and of the sums of the halves.
///
/// With `f = 2^224` and `f² = f + 1`, `(a + b·f)(c + d·f)` is `ac + bd +
/// ((a + b)(c + d) - ac)·f` (Hamburg, 2015), and the same rule brings back
/// the upper three sums of each product.
#[inline]
fn combine(low: &[u128; 7], high: &[u128; 7], sums: &[u128; 7]) -> Element {
    carry_wide(
        [
            low[0] + high[0] + (sums[4] - low[4]),
            low[1] + high[1] + (sums[5] - low[5]),
            low[2] + high[2] + (sums[6] - low[6]),
            low[3] + high[3],
        ],
        [
            (sums[0] - low[0]) + high[4] + sums[4],
            (sums[1] - low[1]) + high[5] + sums[5],
            (sums[2] - low[2]) + high[6] + sums[6],
            sums[3] - low[3],
        ],
    )
}

#[inline]
fn halves(a: &Element) -> ([u64; 4], [u64; 4], [u64; 4]) {
    let low = [a[0], a[1], a[2], a[3]];
    let high = [a[4], a[5], a[6], a[7]];
    let sum = [a[0] + a[4], a[1] + a[5], a[2] + a[6], a[3] + a[7]];
    (low, high, sum)
}

impl Field for P448 {
    type Element = Element;

    #[inline]
    fn zero(&self) -> Element {
        [0; 8]
    }

    #[inline]
    fn one(&self) -> Element {
        [1, 0, 0, 0, 0, 0, 0, 0]
    }

    fn from_number(&self, value: &Number) -> Element {
        // Limb i starts at bit 56·i, which is 8·i before limb i of 64.
        let mut out = [0; 8];
        for (index, limb) in out.iter_mut().enumerate() {
            let (word, shift) = (56 * index / 64, 56 * index % 64);
            let mut bits = value[word] >> shift;
            if shift > 8 {
                bits |= value[word + 1] << (64 - shift);
            }
            *limb = bits & MASK;
        }
        out
    }

    fn to_number(&self, a: &Element) -> Number {
        // Below 2^448 + 2^225 < 2p after two carries.
        let mut a = carry(carry(*a));
        // The quotient by p is the carry out of a + 2^224 + 1.
        let mut quotient = 1;
        for (index, limb) in a.iter().enumerate() {
            quotient = (limb + quotient + u64::from(index == 4)) >> 56;
        }
        let mut rest = quotient;
        for (index, limb) in a.iter_mut().enumerate() {
            rest += *limb + if index == 4 { quotient } else { 0 };
            *limb = rest & MASK;
            rest >>= 56;
        }
        let mut out = [0; LIMBS_MAX];
        for (index, &limb) in a.iter().enumerate() {
            let (word, shift) = (56 * index / 64, 56 * index % 64);
            out[word] |= limb << shift;
            if shift > 8 {
                out[word + 1] |= limb >> (64 - shift);
            }
        }
        out
    }

    #[inline]
    fn mul(&self, a: &Element, b: &Element) -> Element {
        let (a_low, a_high, a_sum) = halves(a);
        let (b_low, b_high, b_sum) = halves(b);
        combine(
            &product(&a_low, &b_low),
            &product(&a_high, &b_high),
            &product(&a_sum, &b_sum),
        )
    }

    #[inline]
    fn square(&self, a: &Element) -> Element {
        let (low, high, sum) = halves(a);
        combine(
            &square_product(&low),
            &square_product(&high),
            &square_product(&sum),
        )
    }

    #[inline]
    fn add(&self, a: &Element, b: &Element) -> Element {
        let mut out = *a;
        for (limb, &other) in out.iter_mut().zip(b) {
            *limb += other;
        }
        out
    }

    #[inline]
    fn sub(&self, a: &Element, b: &Element) -> Element {
        let mut out = [0; 8];
        for index in 0..8 {
            out[index] = a[index] + P8[index] - b[index];
        }
        carry(out)
    }

    fn equal(&self, a: &Element, b: &Element) -> bool {
        self.to_number(a) == self.to_number(b)
    }

    /// The inverse, `a^(p - 2) = a^(4·(p - 3)/4 + 1)`; zero stays zero.
    fn invert(&self, a: &Element) -> Element {
        self.mul(&self.square_times(&self.power_p34(a), 2), a)
    }
}

impl P448 {
    /// `a^(2^222 - 1)`: where the powers below start.
    fn power_222(&self, a: &Element) -> Element {
        // `x_n` is a^(2^n - 1).
        let x2 = self.mul(&self.square(a), a);
        let x3 = self.mul(&self.square(&x2), a);
        let x6 = self.mul(&self.square_times(&x3, 3), &x3);
        let x9 = self.mul(&self.square_times(&x6, 3), &x3);
        let x18 = self.mul(&self.square_times(&x9, 9), &x9);
        let x19 = self.mul(&self.square(&x18), a);
        let x37 = self.mul(&self.square_times(&x19, 18), &x18);
        let x74 = self.mul(&self.square_times(&x37, 37), &x37);
        let x111 = self.mul(&self.square_times(&x74, 37), &x37);
        self.mul(&self.square_times(&x111, 111), &x111)
    }

    /// `a^((p - 3) / 4) = a^(2^446 - 2^222 - 1)`, for square roots.
    pub(crate) fn power_p34(&self, a: &Element) -> Element {
        let x222 = self.power_222(a);
        let x223 = self.mul(&self.square(&x222), a);
        self.mul(&self.square_times(&x223, 223), &x222)
    }
}
