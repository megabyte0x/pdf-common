//! Unsigned big-integer arithmetic for checking public-key signatures.
//!
//! **Variable time.** Every routine here may branch on, and index by, the
//! values it is given. That is right for verification, where the modulus,
//! the signature and the message digest are all public, and wrong for
//! anything that touches a private key. Nothing in this crate signs.
//!
//! Numbers are little-endian slices of 64-bit limbs. Within one modulus
//! every value has the modulus's number of limbs.

use std::cmp::Ordering;

/// Most limbs of a modulus: 8192 bits, the largest RSA key accepted.
pub(crate) const LIMBS_MAX: usize = 128;

/// Limbs needed for `bits` bits.
pub(crate) const fn limbs_for_bits(bits: usize) -> usize {
    bits.div_ceil(64)
}

/// Parses big-endian bytes into exactly `limbs` limbs; `None` when the
/// value does not fit.
pub(crate) fn from_be_bytes(bytes: &[u8], limbs: usize) -> Option<Vec<u64>> {
    let significant = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len());
    let bytes = &bytes[significant..];
    if bytes.len() > limbs * 8 {
        return None;
    }
    let mut out = vec![0u64; limbs];
    for (index, &byte) in bytes.iter().rev().enumerate() {
        out[index / 8] |= u64::from(byte) << (8 * (index % 8));
    }
    Some(out)
}

/// Writes `value` as exactly `len` big-endian bytes; `None` when it does
/// not fit.
pub(crate) fn to_be_bytes(value: &[u64], len: usize) -> Option<Vec<u8>> {
    if bit_len(value) > len * 8 {
        return None;
    }
    let mut out = vec![0u8; len];
    for (index, byte) in out.iter_mut().rev().enumerate() {
        let limb = value.get(index / 8).copied().unwrap_or(0);
        *byte = (limb >> (8 * (index % 8))) as u8;
    }
    Some(out)
}

/// Number of bits in `value` without leading zeros.
pub(crate) fn bit_len(value: &[u64]) -> usize {
    value.iter().rposition(|&limb| limb != 0).map_or(0, |top| {
        64 * top + (64 - value[top].leading_zeros() as usize)
    })
}

/// Bit `index` of `value`, counted from the least significant.
pub(crate) fn bit(value: &[u64], index: usize) -> bool {
    value
        .get(index / 64)
        .is_some_and(|limb| (limb >> (index % 64)) & 1 == 1)
}

pub(crate) fn is_zero(value: &[u64]) -> bool {
    value.iter().all(|&limb| limb == 0)
}

/// Compares two numbers of the same length.
pub(crate) fn compare(a: &[u64], b: &[u64]) -> Ordering {
    assert_eq!(a.len(), b.len());
    for (x, y) in a.iter().zip(b).rev() {
        match x.cmp(y) {
            Ordering::Equal => {}
            other => return other,
        }
    }
    Ordering::Equal
}

/// `a += b`; returns the carry out.
fn add_assign(a: &mut [u64], b: &[u64]) -> bool {
    assert_eq!(a.len(), b.len());
    let mut carry = false;
    for (x, &y) in a.iter_mut().zip(b) {
        let (sum, first) = x.overflowing_add(y);
        let (sum, second) = sum.overflowing_add(u64::from(carry));
        *x = sum;
        carry = first | second;
    }
    carry
}

/// `a -= b`; returns the borrow out.
fn sub_assign(a: &mut [u64], b: &[u64]) -> bool {
    assert_eq!(a.len(), b.len());
    let mut borrow = false;
    for (x, &y) in a.iter_mut().zip(b) {
        let (difference, first) = x.overflowing_sub(y);
        let (difference, second) = difference.overflowing_sub(u64::from(borrow));
        *x = difference;
        borrow = first | second;
    }
    borrow
}

/// A number in width-`width` non-adjacent form, least significant digit
/// first: every digit is zero or odd with `|digit| < 2^(width-1)`, and
/// nonzero digits are at least `width` places apart, so that a scalar
/// multiplication adds a point once in about `width + 1` doublings.
pub(crate) fn wnaf(value: &[u64], width: u32) -> Vec<i8> {
    debug_assert!((2..=8).contains(&width));
    let bits = bit_len(value);
    let mut digits = vec![0i8; bits + 1];
    let window = 1u64 << width;
    let mut carry = 0u64;
    let mut position = 0;
    while position <= bits {
        // The `width` bits from `position` up, plus what the digit below
        // pushed up.
        let (limb, offset) = (position / 64, position % 64);
        let mut chunk = value.get(limb).copied().unwrap_or(0) >> offset;
        if offset + width as usize > 64 {
            chunk |= value.get(limb + 1).copied().unwrap_or(0) << (64 - offset);
        }
        let current = carry + (chunk & (window - 1));
        if current & 1 == 0 {
            // An even value leaves the carry as it is: 0 + 0, or 1 + 1.
            position += 1;
            continue;
        }
        if current < window / 2 {
            carry = 0;
            digits[position] = current as i8;
        } else {
            carry = 1;
            digits[position] = (current as i64 - window as i64) as i8;
        }
        position += width as usize;
    }
    digits
}

/// [`Modulus::mul`] for a size known when compiling. The slices must all
/// hold `N` limbs.
#[inline]
fn mul_fixed<const N: usize>(a: &[u64], b: &[u64], n: &[u64], n0: u64, out: &mut [u64]) {
    let (Ok(a), Ok(b), Ok(n), Ok(out)) = (
        <&[u64; N]>::try_from(a),
        <&[u64; N]>::try_from(b),
        <&[u64; N]>::try_from(n),
        <&mut [u64; N]>::try_from(out),
    ) else {
        unreachable!("the caller checked the lengths");
    };
    let mut t = [0u64; N];
    // The limb above `t`.
    let mut top = 0u64;
    for &multiplier in b {
        let mut carry = 0u128;
        for index in 0..N {
            let sum = u128::from(t[index]) + u128::from(a[index]) * u128::from(multiplier) + carry;
            t[index] = sum as u64;
            carry = sum >> 64;
        }
        let sum = u128::from(top) + carry;
        let (top_low, top_high) = (sum as u64, (sum >> 64) as u64);

        let m = t[0].wrapping_mul(n0);
        let mut carry = (u128::from(t[0]) + u128::from(m) * u128::from(n[0])) >> 64;
        for index in 1..N {
            let sum = u128::from(t[index]) + u128::from(m) * u128::from(n[index]) + carry;
            t[index - 1] = sum as u64;
            carry = sum >> 64;
        }
        let sum = u128::from(top_low) + carry;
        t[N - 1] = sum as u64;
        top = top_high + (sum >> 64) as u64;
    }
    let mut reduced = t;
    let borrow = sub_assign(&mut reduced, n);
    *out = if top != 0 || !borrow { reduced } else { t };
}

/// Arithmetic modulo an odd number, with products in Montgomery form.
///
/// A value `x` is held as `x·R mod n` with `R = 2^(64·limbs)`, which lets a
/// product be reduced with multiplications only (Montgomery, 1985).
#[derive(Clone, Debug)]
pub(crate) struct Modulus {
    n: Vec<u64>,
    /// `-n⁻¹ mod 2⁶⁴`.
    n0: u64,
    /// `R mod n`: the number one in Montgomery form.
    one: Vec<u64>,
    /// `R² mod n`: multiplying by it converts into Montgomery form.
    r2: Vec<u64>,
}

impl Modulus {
    /// A modulus from its limbs; `None` unless it is odd, at least 3 and at
    /// most [`LIMBS_MAX`] limbs with a nonzero top limb.
    pub(crate) fn new(n: &[u64]) -> Option<Self> {
        let top = *n.last()?;
        if n.len() > LIMBS_MAX || top == 0 || n[0] & 1 == 0 {
            return None;
        }
        if n.len() == 1 && n[0] < 3 {
            return None;
        }
        // Newton's iteration doubles the number of correct low bits of the
        // inverse each round; an odd number is its own inverse modulo 8.
        let mut inverse = n[0];
        for _ in 0..5 {
            inverse = inverse.wrapping_mul(2u64.wrapping_sub(n[0].wrapping_mul(inverse)));
        }
        debug_assert_eq!(n[0].wrapping_mul(inverse), 1);
        let n0 = inverse.wrapping_neg();

        // R mod n and R² mod n by doubling: 2^k mod n for k up to 128·limbs.
        let limbs = n.len();
        let mut power = vec![0u64; limbs];
        // Start from the largest power of two below n, so that the value
        // stays below n throughout.
        let start = bit_len(n) - 1;
        power[start / 64] = 1 << (start % 64);
        let mut modulus = Self {
            n: n.to_vec(),
            n0,
            one: Vec::new(),
            r2: Vec::new(),
        };
        for _ in start..64 * limbs {
            modulus.double(&mut power);
        }
        modulus.one.clone_from(&power);
        for _ in 0..64 * limbs {
            modulus.double(&mut power);
        }
        modulus.r2 = power;
        Some(modulus)
    }

    pub(crate) fn limbs(&self) -> usize {
        self.n.len()
    }

    pub(crate) fn value(&self) -> &[u64] {
        &self.n
    }

    /// The number one in Montgomery form.
    pub(crate) fn one(&self) -> &[u64] {
        &self.one
    }

    /// `a = 2a mod n` for `a < n`.
    fn double(&self, a: &mut [u64]) {
        let mut carry = false;
        for limb in a.iter_mut() {
            let top = *limb >> 63;
            *limb = (*limb << 1) | u64::from(carry);
            carry = top == 1;
        }
        if carry || compare(a, &self.n) != Ordering::Less {
            sub_assign(a, &self.n);
        }
    }

    /// `a = a + b mod n` for `a, b < n`.
    pub(crate) fn add(&self, a: &mut [u64], b: &[u64]) {
        let carry = add_assign(a, b);
        if carry || compare(a, &self.n) != Ordering::Less {
            sub_assign(a, &self.n);
        }
    }

    /// `a = a - b mod n` for `a, b < n`.
    pub(crate) fn sub(&self, a: &mut [u64], b: &[u64]) {
        if sub_assign(a, b) {
            add_assign(a, &self.n);
        }
    }

    /// `out = a·b·R⁻¹ mod n`: the product of two values in Montgomery form,
    /// in Montgomery form. `out` may not alias the inputs.
    pub(crate) fn mul(&self, a: &[u64], b: &[u64], out: &mut [u64]) {
        let limbs = self.n.len();
        assert!(a.len() == limbs && b.len() == limbs && out.len() == limbs);
        // The sizes of the elliptic curves get code of their own, where the
        // compiler knows the loop counts.
        match limbs {
            4 => return mul_fixed::<4>(a, b, &self.n, self.n0, out),
            6 => return mul_fixed::<6>(a, b, &self.n, self.n0, out),
            7 => return mul_fixed::<7>(a, b, &self.n, self.n0, out),
            8 => return mul_fixed::<8>(a, b, &self.n, self.n0, out),
            9 => return mul_fixed::<9>(a, b, &self.n, self.n0, out),
            _ => {}
        }
        // Coarsely integrated operand scanning (Koç, Acar, Kaliski 1996):
        // one pass adds a·b[i], the next cancels the lowest limb.
        //
        // `t` is the running sum without its top limb, and `u` the same
        // one limb down: each pass reads one and writes the other, so that
        // neither loop reads what it has just written.
        let mut t = [0u64; LIMBS_MAX];
        let mut u = [0u64; LIMBS_MAX];
        let (t, u) = (&mut t[..limbs], &mut u[..limbs]);
        let mut top = 0u64;
        for &multiplier in b {
            let multiplier = u128::from(multiplier);
            let mut carry = 0u64;
            for ((slot, &limb), &previous) in u.iter_mut().zip(a).zip(t.iter()) {
                let sum = u128::from(previous) + u128::from(limb) * multiplier + u128::from(carry);
                *slot = sum as u64;
                carry = (sum >> 64) as u64;
            }
            let sum = u128::from(top) + u128::from(carry);
            let (top_low, top_high) = (sum as u64, (sum >> 64) as u64);

            let m = u128::from(u[0].wrapping_mul(self.n0));
            let mut carry = ((u128::from(u[0]) + m * u128::from(self.n[0])) >> 64) as u64;
            for ((slot, &limb), &previous) in t.iter_mut().zip(&self.n[1..]).zip(&u[1..]) {
                let sum = u128::from(previous) + m * u128::from(limb) + u128::from(carry);
                *slot = sum as u64;
                carry = (sum >> 64) as u64;
            }
            let sum = u128::from(top_low) + u128::from(carry);
            t[limbs - 1] = sum as u64;
            top = top_high + (sum >> 64) as u64;
        }
        out.copy_from_slice(t);
        if top != 0 || compare(out, &self.n) != Ordering::Less {
            sub_assign(out, &self.n);
        }
    }

    /// Converts `a < n` into Montgomery form.
    pub(crate) fn to_montgomery(&self, a: &[u64], out: &mut [u64]) {
        self.mul(a, &self.r2, out);
    }

    /// Converts out of Montgomery form.
    #[allow(clippy::wrong_self_convention)] // Named for what it does to `a`.
    pub(crate) fn from_montgomery(&self, a: &[u64], out: &mut [u64]) {
        let mut one = [0u64; LIMBS_MAX];
        one[0] = 1;
        self.mul(a, &one[..self.n.len()], out);
    }

    /// `base^exponent` for `base` in Montgomery form; the result too.
    pub(crate) fn pow(&self, base: &[u64], exponent: &[u64], out: &mut [u64]) {
        let limbs = self.n.len();
        let mut result = [0u64; LIMBS_MAX];
        let mut scratch = [0u64; LIMBS_MAX];
        let (result, scratch) = (&mut result[..limbs], &mut scratch[..limbs]);
        result.copy_from_slice(&self.one);
        let bits = bit_len(exponent);
        if bits > 64 {
            // A long exponent (an inversion or a square root): four bits at
            // a time from a table of the first sixteen powers.
            let mut table = vec![0u64; 16 * limbs];
            table[..limbs].copy_from_slice(&self.one);
            table[limbs..2 * limbs].copy_from_slice(base);
            for index in 2..16 {
                let (low, high) = table.split_at_mut(index * limbs);
                self.mul(&low[(index - 1) * limbs..], base, &mut high[..limbs]);
            }
            for nibble in (0..bits.div_ceil(4)).rev() {
                for _ in 0..4 {
                    self.mul(result, result, scratch);
                    result.copy_from_slice(scratch);
                }
                let digit = (exponent[nibble / 16] >> (4 * (nibble % 16))) as usize & 15;
                if digit != 0 {
                    self.mul(result, &table[digit * limbs..(digit + 1) * limbs], scratch);
                    result.copy_from_slice(scratch);
                }
            }
            out.copy_from_slice(result);
            return;
        }
        // Left to right: square for every bit, multiply for every set bit.
        for index in (0..bits).rev() {
            self.mul(result, result, scratch);
            if bit(exponent, index) {
                self.mul(scratch, base, result);
            } else {
                result.copy_from_slice(scratch);
            }
        }
        out.copy_from_slice(result);
    }

    /// The inverse of `a` (in Montgomery form) for a **prime** modulus, by
    /// Fermat's little theorem: `a^(n-2)`. Zero stays zero.
    pub(crate) fn invert_prime(&self, a: &[u64], out: &mut [u64]) {
        let mut exponent = [0u64; LIMBS_MAX];
        let exponent = &mut exponent[..self.n.len()];
        exponent.copy_from_slice(&self.n);
        let mut two = [0u64; LIMBS_MAX];
        two[0] = 2;
        // The modulus is at least 3, so this does not borrow.
        sub_assign(exponent, &two[..self.n.len()]);
        self.pow(a, exponent, out);
    }

    /// `value mod n` for a number of any length, not in Montgomery form.
    pub(crate) fn reduce(&self, value: &[u64]) -> Vec<u64> {
        let mut out = vec![0u64; self.n.len()];
        // One doubling and one conditional addition per bit: slow, and
        // only used for the few numbers that arrive longer than n.
        for index in (0..bit_len(value)).rev() {
            self.double(&mut out);
            if bit(value, index) {
                let mut carry = true;
                for limb in &mut out {
                    let (sum, overflow) = limb.overflowing_add(u64::from(carry));
                    *limb = sum;
                    carry = overflow;
                    if !carry {
                        break;
                    }
                }
                if compare(&out, &self.n) != Ordering::Less {
                    sub_assign(&mut out, &self.n);
                }
            }
        }
        out
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn wnaf_digits_rebuild_the_number() {
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        for round in 0..200 {
            let mut value = [0u64; 3];
            for limb in &mut value {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                *limb = state;
            }
            if round % 5 == 0 {
                value[2] = 0;
            }
            if round == 7 {
                value = [u64::MAX; 3];
            }
            for width in 2..=8 {
                let digits = wnaf(&value, width);
                // Rebuild by Horner's rule, with a limb to spare.
                let mut rebuilt = [0u64; 4];
                for &digit in digits.iter().rev() {
                    let mut carry = 0;
                    for limb in &mut rebuilt {
                        let next = *limb >> 63;
                        *limb = (*limb << 1) | carry;
                        carry = next;
                    }
                    let add = [u64::from(digit.unsigned_abs()), 0, 0, 0];
                    if digit < 0 {
                        sub_assign(&mut rebuilt, &add);
                    } else {
                        add_assign(&mut rebuilt, &add);
                    }
                    assert!(
                        digit == 0 || (digit & 1 == 1 && i32::from(digit).abs() < 1 << (width - 1))
                    );
                }
                assert_eq!(rebuilt[..3], value, "width {width}");
                assert_eq!(rebuilt[3], 0);
                let mut gap = width as usize;
                for &digit in &digits {
                    if digit != 0 {
                        assert!(gap >= width as usize, "width {width}: digits too close");
                        gap = 0;
                    }
                    gap += 1;
                }
            }
        }
    }

    fn modulus(hex: &str) -> Modulus {
        let bytes = unhex(hex);
        let limbs = limbs_for_bits(bytes.len() * 8);
        Modulus::new(&from_be_bytes(&bytes, limbs).unwrap()).unwrap()
    }

    fn unhex(hex: &str) -> Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect()
    }

    fn value(m: &Modulus, hex: &str) -> Vec<u64> {
        from_be_bytes(&unhex(hex), m.limbs()).unwrap()
    }

    #[test]
    fn bytes_round_trip() {
        let limbs = from_be_bytes(&[0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9], 2).unwrap();
        assert_eq!(limbs, [0x0203_0405_0607_0809, 1]);
        assert_eq!(to_be_bytes(&limbs, 9).unwrap(), [1, 2, 3, 4, 5, 6, 7, 8, 9]);
        assert_eq!(to_be_bytes(&limbs, 8), None);
        assert_eq!(from_be_bytes(&[1; 17], 2), None);
        assert_eq!(bit_len(&limbs), 65);
        assert!(bit(&limbs, 64) && !bit(&limbs, 65) && bit(&limbs, 0));
    }

    #[test]
    fn rejects_unusable_moduli() {
        assert!(Modulus::new(&[]).is_none());
        assert!(Modulus::new(&[4]).is_none());
        assert!(Modulus::new(&[1]).is_none());
        assert!(Modulus::new(&[5, 0]).is_none());
        assert!(Modulus::new(&[3]).is_some());
    }

    #[test]
    fn small_modulus_arithmetic() {
        // 2^61 - 1 is prime.
        let m = Modulus::new(&[(1 << 61) - 1]).unwrap();
        let p = u128::from(m.value()[0]);
        let cases = [
            (3u64, 5u64),
            (1 << 60, (1 << 60) + 12345),
            (p as u64 - 1, p as u64 - 1),
        ];
        for (a, b) in cases {
            let (mut am, mut bm, mut prod, mut plain) = ([0u64], [0u64], [0u64], [0u64]);
            m.to_montgomery(&[a], &mut am);
            m.to_montgomery(&[b], &mut bm);
            m.mul(&am, &bm, &mut prod);
            m.from_montgomery(&prod, &mut plain);
            assert_eq!(u128::from(plain[0]), u128::from(a) * u128::from(b) % p);
            let mut inverse = [0u64];
            m.invert_prime(&am, &mut inverse);
            m.mul(&am, &inverse, &mut prod);
            assert_eq!(prod.as_slice(), m.one());
            let mut sum = [a];
            m.add(&mut sum, &[b]);
            assert_eq!(u128::from(sum[0]), (u128::from(a) + u128::from(b)) % p);
            let mut difference = [a];
            m.sub(&mut difference, &[b]);
            assert_eq!(
                u128::from(difference[0]),
                (p + u128::from(a) - u128::from(b)) % p
            );
        }
    }

    #[test]
    fn modular_power_matches_a_reference() {
        // pow(0x1234...; 65537) modulo a 256-bit prime (the P-256 field),
        // computed with Python's pow().
        let m = modulus("ffffffff00000001000000000000000000000000ffffffffffffffffffffffff");
        let base = value(
            &m,
            "123456789abcdef0fedcba98765432100123456789abcdeffedcba9876543210",
        );
        let mut base_m = vec![0u64; m.limbs()];
        m.to_montgomery(&base, &mut base_m);
        let mut power = vec![0u64; m.limbs()];
        m.pow(&base_m, &[65537], &mut power);
        let mut plain = vec![0u64; m.limbs()];
        m.from_montgomery(&power, &mut plain);
        assert_eq!(
            crate::to_hex(&to_be_bytes(&plain, 32).unwrap()),
            "620883c371bc18da3b7a338fedb114b3cef34bedd079dfe6ad99606ac45dabda"
        );
    }

    #[test]
    fn reduction_of_longer_numbers() {
        let m = Modulus::new(&[1_000_000_007]).unwrap();
        // 2^128 + 5 mod 1e9+7.
        let reduced = m.reduce(&[5, 0, 1]);
        let expected = ((1u128 << 64) % 1_000_000_007).pow(2) % 1_000_000_007 + 5;
        assert_eq!(u128::from(reduced[0]), expected % 1_000_000_007);
        assert_eq!(m.reduce(&[]), [0]);
    }
}
