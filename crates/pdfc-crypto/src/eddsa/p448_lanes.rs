//! `s·B + k·Q` on Ed448 with four field products at a time (see
//! [`crate::field::lanes`]).
//!
//! A doubling is four squares and then four products, and an addition
//! twice four products, so the formulas of [`super::Curve`] fill the lanes
//! without a rest. The vectors are named by the values in their lanes.

use core::arch::x86_64::{
    __m256i, _mm256_add_epi64, _mm256_mask_add_epi64, _mm256_mask_blend_epi64,
    _mm256_mask_sub_epi64, _mm256_maskz_sub_epi64, _mm256_permutex_epi64, _mm256_set1_epi64x,
    _mm256_sub_epi64, _mm256_xor_si256,
};

use super::{BASE_WINDOW, POINT_WINDOW};
use crate::bigint;
use crate::field::lanes::p448::{Element, mul, square, tight};
use crate::field::lanes::{available, from_numbers, limbs, to_numbers};
use crate::field::{LIMBS_MAX, Number};

/// A point in extended coordinates, lanes `[X, Y, Z, T]`, loose.
type Point = Element;

/// A point to be added as plain numbers: `X`, `Y`, `X + Y`, `Y - X`, `d·T`
/// and `Z`.
pub(super) struct PlainAddend {
    pub(super) x: Number,
    pub(super) y: Number,
    pub(super) x_plus_y: Number,
    pub(super) y_minus_x: Number,
    pub(super) dt: Number,
    pub(super) z: Number,
}

/// A point to be added, in tight limbs.
struct Addend {
    /// `[X, Y, d·T, X + Y]`.
    plus: Element,
    /// `[X, Y, d·T, Y - X]`.
    minus: Element,
    /// `Z` in every lane.
    z: Element,
}

/// The odd multiples of the base point, for [`double_scalar_mul`].
pub(super) struct BaseTable(Vec<Addend>);

/// `2^936 mod p`, the square of `R = 2^468`, which is `2^244 + 2^20`.
const R2: Number = {
    // 2^488 + 2·2^264 + 2^40, with 2^488 = 2^264 + 2^40.
    let mut r2 = [0; LIMBS_MAX];
    r2[0] = 2 << 40;
    r2[4] = 3 << (264 - 256);
    r2
};
const ONE: Number = {
    let mut one = [0; LIMBS_MAX];
    one[0] = 1;
    one
};

/// The same number modulo p below `2^448`, from one below `2^453`.
fn below_2_448(mut number: Number) -> Number {
    // 2^448 is 2^224 + 1. The second time at most one is left above.
    for _ in 0..3 {
        let above = std::mem::take(&mut number[7]);
        bigint::add_assign(&mut number, &[above, 0, 0, above << 32, 0, 0, 0, 0, 0]);
    }
    number
}

/// The lanes to read for each lane, lowest first, as an immediate.
const fn order(lanes: [i32; 4]) -> i32 {
    lanes[0] | lanes[1] << 2 | lanes[2] << 4 | lanes[3] << 6
}

impl BaseTable {
    /// The table for the given points, which have `Z = 1`, if the CPU has
    /// the instructions.
    pub(super) fn new(points: &[PlainAddend]) -> Option<Self> {
        if !available() {
            return None;
        }
        // SAFETY: `available()` returned true just above, so the CPU
        // supports every target feature that `addends` enables.
        #[allow(unsafe_code)]
        Some(Self(unsafe { addends(points) }))
    }
}

/// `s·B + k·Q` as `[X, Y, Z]`, plain numbers below `2^448` that are right
/// modulo p. `table_q` has the odd multiples of `Q`.
pub(super) fn double_scalar_mul(
    table_b: &BaseTable,
    s: &[u64],
    k: &[u64],
    table_q: &[PlainAddend],
) -> [Number; 3] {
    assert!(available());
    // SAFETY: `available()` returned true just above, so the CPU supports
    // every target feature that `double_scalar_mul_ifma` enables.
    #[allow(unsafe_code)]
    unsafe {
        double_scalar_mul_ifma(table_b, s, k, table_q)
    }
}

/// Into Montgomery form.
#[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
fn addends(points: &[PlainAddend]) -> Vec<Addend> {
    let r2 = from_numbers([&R2; 4]);
    let mut out = Vec::with_capacity(points.len());
    for p in points {
        let element = |numbers| tight(mul(&from_numbers(numbers), &r2));
        out.push(Addend {
            plus: element([&p.x, &p.y, &p.dt, &p.x_plus_y]),
            minus: element([&p.x, &p.y, &p.dt, &p.y_minus_x]),
            z: element([&p.z; 4]),
        });
    }
    out
}

/// The point of a sum before its last products, `X = EF`, `Y = GH`,
/// `Z = FG`, `T = EH`, from `[E, F, G, H]`.
#[inline]
#[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
fn finish(e_f_g_h: &Element) -> Point {
    let sum = tight(*e_f_g_h);
    let e_g_f_e = limbs!(|i| _mm256_permutex_epi64::<{ order([0, 2, 1, 0]) }>(sum[i]));
    let f_h_g_h = limbs!(|i| _mm256_permutex_epi64::<{ order([1, 3, 2, 3]) }>(sum[i]));
    mul(&e_g_f_e, &f_h_g_h)
}

/// `p = 2·p`.
///
/// In place, as is [`add`], because a copy of the point through memory on
/// the way to the next step would take a good part of the time of this one.
#[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
fn double(x_y_z_t: &mut Point) {
    // [X, Y, Z, X + Y]
    let p = tight(limbs!(|i| {
        let x = _mm256_permutex_epi64::<{ order([0, 0, 0, 0]) }>(x_y_z_t[i]);
        let y = _mm256_permutex_epi64::<{ order([1, 1, 1, 1]) }>(x_y_z_t[i]);
        _mm256_mask_add_epi64(x_y_z_t[i], 0b1000, x, y)
    }));
    let a_b_zz_s = square(&p);
    *x_y_z_t = finish(&limbs!(|i| {
        let squares = a_b_zz_s[i];
        let (a, b) = (
            _mm256_permutex_epi64::<{ order([0, 0, 0, 0]) }>(squares),
            _mm256_permutex_epi64::<{ order([1, 1, 1, 1]) }>(squares),
        );
        // [-G, G, G, H] with G = A + B and H = A - B.
        let sums = _mm256_add_epi64(a, b);
        let sums = _mm256_mask_sub_epi64(sums, 0b1000, a, b);
        let sums = _mm256_mask_sub_epi64(sums, 0b0001, _mm256_set1_epi64x(0), sums);
        // Plus [S, -2Z², 0, 0]: E = S - A - B and F = G - 2Z².
        let s_zz = _mm256_permutex_epi64::<{ order([3, 2, 2, 2]) }>(squares);
        let sums = _mm256_mask_add_epi64(sums, 0b0001, sums, s_zz);
        _mm256_mask_sub_epi64(sums, 0b0010, sums, _mm256_add_epi64(s_zz, s_zz))
    }));
}

/// `p = p ± q`, where `q` may have a `Z` other than one.
#[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
fn add(x_y_z_t: &mut Point, q: &Addend, has_z: bool, minus: bool) {
    let p = tight(*x_y_z_t);
    // D = Z1·Z2 in lane 2.
    let d: Element = if has_z { mul(&p, &q.z) } else { p };
    // [X, Y, T, X + Y]
    let left = tight(limbs!(|i| {
        let x_y_t = _mm256_permutex_epi64::<{ order([0, 1, 3, 0]) }>(p[i]);
        let y = _mm256_permutex_epi64::<{ order([1, 1, 1, 1]) }>(p[i]);
        _mm256_mask_add_epi64(x_y_t, 0b1000, x_y_t, y)
    }));
    let a_b_c_s = mul(&left, if minus { &q.minus } else { &q.plus });
    // The negative of (x, y) is (-x, y): A and C change their sign.
    let sign = _mm256_set1_epi64x(-i64::from(minus));
    *x_y_z_t = finish(&limbs!(|i| {
        let products = a_b_c_s[i];
        let signed = _mm256_sub_epi64(_mm256_xor_si256(products, sign), sign);
        let a = _mm256_permutex_epi64::<{ order([0, 0, 0, 0]) }>(signed);
        let c = _mm256_permutex_epi64::<{ order([2, 2, 2, 2]) }>(signed);
        // [S - B, D, D, B]
        let d = _mm256_permutex_epi64::<{ order([2, 2, 2, 2]) }>(d[i]);
        let s_b = _mm256_permutex_epi64::<{ order([3, 1, 1, 1]) }>(products);
        let b = _mm256_maskz_sub_epi64(0b0001, s_b, splat_b(products));
        let base = _mm256_mask_blend_epi64(0b0110, s_b, d);
        let base = _mm256_mask_blend_epi64(0b0001, base, b);
        // Minus [A, C, -C, A]: E = S - A - B, F = D - C, G = D + C and
        // H = B - A.
        let a_c = _mm256_mask_blend_epi64(0b0110, a, c);
        let less = _mm256_sub_epi64(base, a_c);
        _mm256_mask_add_epi64(less, 0b0100, base, c)
    }));
}

/// Lane 1 in every lane.
#[inline]
#[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
fn splat_b(a: __m256i) -> __m256i {
    _mm256_permutex_epi64::<{ order([1, 1, 1, 1]) }>(a)
}

#[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
fn double_scalar_mul_ifma(
    table_b: &BaseTable,
    s: &[u64],
    k: &[u64],
    table_q: &[PlainAddend],
) -> [Number; 3] {
    let digits_b = bigint::wnaf(s, BASE_WINDOW);
    let digits_q = bigint::wnaf(k, POINT_WINDOW);
    let table_q = addends(table_q);
    let digit_at = |digits: &[i8], index: usize| digits.get(index).copied().unwrap_or(0);
    // (0 : 1 : 1 : 0), where any number serves as the one.
    let zero = [0; LIMBS_MAX];
    let mut result: Point = from_numbers([&zero, &ONE, &ONE, &zero]);
    for index in (0..digits_b.len().max(digits_q.len())).rev() {
        double(&mut result);
        let b = digit_at(&digits_b, index);
        if b != 0 {
            let addend = &table_b.0[usize::from(b.unsigned_abs()) / 2];
            add(&mut result, addend, false, b < 0);
        }
        let q = digit_at(&digits_q, index);
        if q != 0 {
            let addend = &table_q[usize::from(q.unsigned_abs()) / 2];
            add(&mut result, addend, true, q < 0);
        }
    }
    // The factor R of the three coordinates makes no difference.
    let [x, y, z, _] = to_numbers(&tight(result));
    [x, y, z].map(below_2_448)
}
