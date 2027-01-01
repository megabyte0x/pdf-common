//! Fields of primes known when compiling, with elements in Montgomery form.

use std::marker::PhantomData;

use super::{Field, LIMBS_MAX, Number, multiply_add};

/// An odd prime of `N` limbs whose top limb is not zero.
pub(crate) trait Prime<const N: usize> {
    const PRIME: [u64; N];
}

/// The field of `P`. An element `x` is held as `x·2^(64·N) mod p`, below
/// `p`.
pub(crate) struct Montgomery<P, const N: usize>(PhantomData<P>);

/// `2a mod p` for `a < p`.
const fn double<const N: usize>(a: [u64; N], prime: &[u64; N]) -> [u64; N] {
    let mut out = [0; N];
    let mut carry = 0;
    let mut index = 0;
    while index < N {
        out[index] = (a[index] << 1) | carry;
        carry = a[index] >> 63;
        index += 1;
    }
    reduce_once(out, carry, prime)
}

/// `value - p` if that is not negative, else `value`, where `top` is the
/// limb above `value`.
#[inline]
const fn reduce_once<const N: usize>(value: [u64; N], top: u64, prime: &[u64; N]) -> [u64; N] {
    let mut reduced = [0; N];
    let mut borrow = false;
    let mut index = 0;
    while index < N {
        (reduced[index], borrow) = borrowing_sub(value[index], prime[index], borrow);
        index += 1;
    }
    // Picked by a mask: whether it is negative is as good as random, which
    // a branch would guess wrong half of the time.
    let keep = ((top as i128 - borrow as i128) >> 64) as u64;
    let mut out = [0; N];
    index = 0;
    while index < N {
        out[index] = reduced[index] ^ (keep & (reduced[index] ^ value[index]));
        index += 1;
    }
    out
}

#[inline]
const fn carrying_add(a: u64, b: u64, carry: bool) -> (u64, bool) {
    let (sum, first) = a.overflowing_add(b);
    let (sum, second) = sum.overflowing_add(carry as u64);
    (sum, first | second)
}

#[inline]
const fn borrowing_sub(a: u64, b: u64, borrow: bool) -> (u64, bool) {
    let (difference, first) = a.overflowing_sub(b);
    let (difference, second) = difference.overflowing_sub(borrow as u64);
    (difference, first | second)
}

impl<P: Prime<N>, const N: usize> Montgomery<P, N> {
    pub(crate) const NEW: Self = Self(PhantomData);

    /// `-p⁻¹ mod 2⁶⁴`, by Newton's iteration: each round doubles the number
    /// of correct low bits, from three.
    const N0: u64 = {
        let p = P::PRIME[0];
        assert!(p & 1 == 1 && P::PRIME[N - 1] != 0 && N <= LIMBS_MAX);
        let mut inverse = p;
        let mut round = 0;
        while round < 5 {
            inverse = inverse.wrapping_mul(2u64.wrapping_sub(p.wrapping_mul(inverse)));
            round += 1;
        }
        inverse.wrapping_neg()
    };

    /// One in Montgomery form.
    const ONE: [u64; N] = Self::power_of_two(64 * N);

    /// `2^(128·N) mod p`: multiplying by it converts into Montgomery form.
    const R2: [u64; N] = Self::power_of_two(128 * N);

    /// `2^exponent mod p`, a plain number, for an exponent of at least the
    /// bits of p.
    pub(crate) const fn power_of_two(exponent: usize) -> [u64; N] {
        // 2^(bits of p - 1) is below p.
        let top = 63 - P::PRIME[N - 1].leading_zeros() as usize;
        let mut value = [0; N];
        value[N - 1] = 1 << top;
        let mut bit = 64 * (N - 1) + top;
        assert!(bit <= exponent);
        while bit < exponent {
            value = double(value, &P::PRIME);
            bit += 1;
        }
        value
    }

    /// Montgomery's reduction: `wide / 2^(64·N) mod p` for `wide` below
    /// `p·2^(64·N)`. Each step adds the multiple of `p` that clears the
    /// lowest limb left.
    #[inline]
    fn reduce(wide: &[u64; 2 * LIMBS_MAX]) -> [u64; N] {
        let mut low = [0; N];
        low.copy_from_slice(&wide[..N]);
        // What the steps before carried into the limb above `low`.
        let mut top = false;
        for &next in &wide[N..2 * N] {
            let m = low[0].wrapping_mul(Self::N0);
            let (_, mut carry) = multiply_add(low[0], m, P::PRIME[0], 0);
            for index in 1..N {
                (low[index - 1], carry) = multiply_add(low[index], m, P::PRIME[index], carry);
            }
            (low[N - 1], top) = carrying_add(next, carry, top);
        }
        reduce_once(low, u64::from(top), &P::PRIME)
    }
}

impl<P: Prime<N>, const N: usize> Field for Montgomery<P, N> {
    type Element = [u64; N];

    #[inline]
    fn zero(&self) -> [u64; N] {
        [0; N]
    }

    #[inline]
    fn one(&self) -> [u64; N] {
        Self::ONE
    }

    fn from_number(&self, value: &Number) -> [u64; N] {
        let mut limbs = [0; N];
        limbs.copy_from_slice(&value[..N]);
        self.mul(&limbs, &Self::R2)
    }

    fn to_number(&self, a: &[u64; N]) -> Number {
        let mut one = [0; N];
        one[0] = 1;
        let mut out = [0; LIMBS_MAX];
        out[..N].copy_from_slice(&self.mul(a, &one));
        out
    }

    #[inline]
    fn mul(&self, a: &[u64; N], b: &[u64; N]) -> [u64; N] {
        let mut wide = [0; 2 * LIMBS_MAX];
        for (row, &multiplier) in b.iter().enumerate() {
            let mut carry = 0;
            for (column, &limb) in a.iter().enumerate() {
                let at = row + column;
                (wide[at], carry) = multiply_add(wide[at], limb, multiplier, carry);
            }
            wide[row + N] = carry;
        }
        Self::reduce(&wide)
    }

    /// Each product of two different limbs is needed twice, so it is
    /// computed once and the sum of them doubled.
    #[inline]
    fn square(&self, a: &[u64; N]) -> [u64; N] {
        let mut wide = [0; 2 * LIMBS_MAX];
        for row in 0..N {
            let mut carry = 0;
            for column in row + 1..N {
                let at = row + column;
                (wide[at], carry) = multiply_add(wide[at], a[column], a[row], carry);
            }
            wide[row + N] = carry;
        }
        let (mut shifted_out, mut carry) = (0, false);
        for (index, &limb) in a.iter().enumerate() {
            let (low, high) = multiply_add(0, limb, limb, 0);
            let (even, odd) = (wide[2 * index], wide[2 * index + 1]);
            (wide[2 * index], carry) = carrying_add(even << 1 | shifted_out, low, carry);
            (wide[2 * index + 1], carry) = carrying_add(odd << 1 | even >> 63, high, carry);
            shifted_out = odd >> 63;
        }
        Self::reduce(&wide)
    }

    #[inline]
    fn add(&self, a: &[u64; N], b: &[u64; N]) -> [u64; N] {
        let mut out = [0; N];
        let mut carry = false;
        for index in 0..N {
            (out[index], carry) = carrying_add(a[index], b[index], carry);
        }
        reduce_once(out, u64::from(carry), &P::PRIME)
    }

    #[inline]
    fn sub(&self, a: &[u64; N], b: &[u64; N]) -> [u64; N] {
        let mut out = [0; N];
        let mut borrow = false;
        for index in 0..N {
            (out[index], borrow) = borrowing_sub(a[index], b[index], borrow);
        }
        // Negative: add the prime.
        let mask = u64::from(borrow).wrapping_neg();
        let mut carry = false;
        for (limb, prime) in out.iter_mut().zip(P::PRIME) {
            (*limb, carry) = carrying_add(*limb, prime & mask, carry);
        }
        out
    }

    #[inline]
    fn equal(&self, a: &[u64; N], b: &[u64; N]) -> bool {
        a == b
    }

    /// By Fermat's little theorem: `a^(p - 2)`.
    fn invert(&self, a: &[u64; N]) -> [u64; N] {
        let mut exponent = [0; LIMBS_MAX];
        exponent[..N].copy_from_slice(&P::PRIME);
        // The primes here are odd and above 2, so only the lowest limb can
        // borrow, and it is not 1.
        assert!(exponent[0] >= 2);
        exponent[0] -= 2;
        self.pow(a, &exponent)
    }
}
