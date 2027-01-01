#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;

/// Any prime will do for the arithmetic; this one has no pattern.
struct Brainpool256;
impl Prime<4> for Brainpool256 {
    const PRIME: [u64; 4] = [
        0x2013_481d_1f6e_5377,
        0x6e3b_f623_d526_2028,
        0x3e66_0a90_9d83_8d72,
        0xa9fb_57db_a1ee_a9bc,
    ];
}
struct P256;
impl Prime<4> for P256 {
    const PRIME: [u64; 4] = [u64::MAX, 0xffff_ffff, 0, 0xffff_ffff_0000_0001];
}
struct P384;
impl Prime<6> for P384 {
    const PRIME: [u64; 6] = [
        0xffff_ffff,
        0xffff_ffff_0000_0000,
        0xffff_ffff_ffff_fffe,
        u64::MAX,
        u64::MAX,
        u64::MAX,
    ];
}

/// Compares `field` with [`Modulus`] on numbers that are random, next to
/// zero or the prime, or made of limbs that are all ones or all zeros.
fn check(field: &impl Field, prime: &[u64]) {
    compare(field, &Modulus::new(prime).unwrap(), prime);
}

fn compare(field: &impl Field, reference: &impl Field, prime: &[u64]) {
    let k = prime.len();
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut random = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut numbers: Vec<Number> = Vec::new();
    for below in 1..=3 {
        let (mut small, mut large) = ([0; LIMBS_MAX], [0; LIMBS_MAX]);
        small[0] = below - 1;
        large[..k].copy_from_slice(prime);
        large[0] -= below;
        numbers.extend([small, large]);
    }
    while numbers.len() < 40 {
        let (choices, fill) = (random(), random());
        let mut number = [0; LIMBS_MAX];
        for (index, limb) in number[..k].iter_mut().enumerate() {
            *limb = match (choices >> (2 * index)) & 3 {
                0 => 0,
                1 => u64::MAX,
                _ => random() & fill,
            };
        }
        number[k - 1] = number[k - 1].min(prime[k - 1] - 1);
        numbers.push(number);
    }
    for a in &numbers {
        let (x, x_reference) = (field.from_number(a), reference.from_number(a));
        assert_eq!(field.to_number(&x), *a);
        assert_eq!(
            field.to_number(&field.square(&x)),
            reference.to_number(&reference.square(&x_reference)),
            "{a:x?}²"
        );
        assert_eq!(
            field.to_number(&field.negate(&x)),
            reference.to_number(&reference.negate(&x_reference)),
        );
        let inverse = field.invert(&x);
        let one = field.mul(&x, &inverse);
        if field.is_zero(&x) {
            assert!(field.is_zero(&inverse));
        } else {
            assert!(field.equal(&one, &field.one()), "1 / {a:x?}");
        }
        for b in &numbers {
            let (y, y_reference) = (field.from_number(b), reference.from_number(b));
            let (sum, sum_reference) =
                (field.add(&x, &y), reference.add(&x_reference, &y_reference));
            let (difference, difference_reference) =
                (field.sub(&x, &y), reference.sub(&x_reference, &y_reference));
            assert_eq!(field.to_number(&sum), reference.to_number(&sum_reference));
            assert_eq!(
                field.to_number(&difference),
                reference.to_number(&difference_reference)
            );
            assert_eq!(
                field.to_number(&field.mul(&x, &y)),
                reference.to_number(&reference.mul(&x_reference, &y_reference)),
                "{a:x?} · {b:x?}"
            );
            // Products of sums and differences, which are not reduced.
            assert_eq!(
                field.to_number(&field.mul(&sum, &difference)),
                reference.to_number(&reference.mul(&sum_reference, &difference_reference)),
            );
            assert_eq!(
                field.to_number(&field.square(&sum)),
                reference.to_number(&reference.square(&sum_reference)),
            );
            assert_eq!(field.equal(&x, &y), a == b);
        }
    }
}

#[test]
fn montgomery_fields_match_the_general_arithmetic() {
    check(&Montgomery::<Brainpool256, 4>::NEW, &Brainpool256::PRIME);
    check(&Montgomery::<P256, 4>::NEW, &P256::PRIME);
    check(&Montgomery::<P384, 6>::NEW, &P384::PRIME);
}

const PRIME_25519: [u64; 4] = [u64::MAX - 18, u64::MAX, u64::MAX, u64::MAX >> 1];
const PRIME_448: [u64; 7] = [
    u64::MAX,
    u64::MAX,
    u64::MAX,
    0xffff_fffe_ffff_ffff,
    u64::MAX,
    u64::MAX,
    u64::MAX,
];

#[test]
fn edwards_fields_match_the_general_arithmetic() {
    check(&P25519, &PRIME_25519);
    check(&P448, &PRIME_448);
}

/// The largest limbs that `mul` and `square` have to take.
#[test]
fn edwards_fields_take_the_largest_limbs() {
    fn check_largest<F: Field>(field: &F, largest: F::Element) {
        let reduced = field.from_number(&field.to_number(&largest));
        let expected = field.to_number(&field.mul(&reduced, &reduced));
        assert_eq!(field.to_number(&field.mul(&largest, &largest)), expected);
        assert_eq!(field.to_number(&field.square(&largest)), expected);
    }
    check_largest(&P25519, [(1 << 54) - 1; 5]);
    check_largest(&P448, [(1 << 59) - 1; 8]);
}

#[test]
fn powers_for_square_roots() {
    let number = |value: &[u64]| {
        let mut out = [0; LIMBS_MAX];
        out[..value.len()].copy_from_slice(value);
        out
    };
    // (p - 5) / 8 and (p - 3) / 4.
    let mut exponent = number(&PRIME_25519);
    exponent[0] -= 5;
    bigint::shift_right(&mut exponent, 3);
    let x = P25519.from_number(&number(&[3, 1, 4, 1]));
    assert!(P25519.equal(&P25519.power_p58(&x), &P25519.pow(&x, &exponent)));
    let mut exponent = number(&PRIME_448);
    exponent[0] -= 3;
    bigint::shift_right(&mut exponent, 2);
    let x = P448.from_number(&number(&[3, 1, 4, 1, 5, 9, 2]));
    assert!(P448.equal(&P448.power_p34(&x), &P448.pow(&x, &exponent)));
}
