//! `u1·G + u2·Q` on P-256 with up to four field products at a time (see
//! [`crate::field::lanes`]).
//!
//! The formulas are those of [`super::point`], with their products put
//! into levels: a doubling takes three levels and an addition four. The
//! vectors are named by the values in their lanes.

use core::arch::x86_64::{
    _mm256_add_epi64, _mm256_mask_add_epi64, _mm256_mask_blend_epi64, _mm256_mask_sub_epi64,
    _mm256_maskz_mov_epi64, _mm256_permutex_epi64, _mm256_set1_epi64x, _mm256_slli_epi64,
    _mm256_sub_epi64, _mm256_unpackhi_epi64, _mm256_unpacklo_epi64, _mm256_xor_si256,
};

use super::point::{GENERATOR_WINDOW, POINT_POINTS, POINT_WINDOW};
use crate::bigint;
use crate::field::lanes::p256::{Element, mul, tight};
use crate::field::lanes::{available, from_numbers, limbs, to_numbers};
use crate::field::{LIMBS_MAX, Number};

/// A point in Jacobian coordinates, lanes `[Y, Z, X, Z²]`, loose.
type Point = Element;

/// A point to be added, in tight limbs.
#[derive(Clone, Copy)]
struct Addend {
    /// `[Z³, 0, Z², X]`
    zzz_zz_x: Element,
    /// `[Y, Z, 0, 0]`
    y_z: Element,
}

/// The odd multiples of the generator, for [`double_scalar_mul`].
pub(super) struct GeneratorTable(Vec<Addend>);

/// The lanes to read for each lane, lowest first, as an immediate.
const fn order(lanes: [i32; 4]) -> i32 {
    lanes[0] | lanes[1] << 2 | lanes[2] << 4 | lanes[3] << 6
}

impl GeneratorTable {
    /// The table for the given points, `x` and `y` as plain numbers, if the
    /// CPU has the instructions. `r2` is `2^520 mod p`.
    pub(super) fn new(points: &[(Number, Number)], r2: &Number) -> Option<Self> {
        if !available() {
            return None;
        }
        // SAFETY: `available()` returned true just above, so the CPU
        // supports every target feature that `addend` enables.
        #[allow(unsafe_code)]
        let addends = |(x, y): &(Number, Number)| unsafe { affine_addend(x, y, r2) };
        Some(Self(points.iter().map(addends).collect()))
    }
}

/// `u1·G + u2·Q` as its `X` and `Z²`, plain numbers below `2^257.1` that
/// are right modulo p. Scalars are plain numbers.
///
/// An addition of a point to itself, to its negative or to infinity, which
/// the formulas do not cover, makes `Z²` a multiple of p, as infinity has
/// it. The caller then has to find out by other means.
pub(super) fn double_scalar_mul(
    table: &GeneratorTable,
    u1: &[u64],
    u2: &[u64],
    q: &(Number, Number),
    r2: &Number,
) -> (Number, Number) {
    assert!(available());
    // SAFETY: `available()` returned true just above, so the CPU supports
    // every target feature that `double_scalar_mul_ifma` enables.
    #[allow(unsafe_code)]
    unsafe {
        double_scalar_mul_ifma(table, u1, u2, q, r2)
    }
}

const ZERO: Number = [0; LIMBS_MAX];
const ONE: Number = {
    let mut one = ZERO;
    one[0] = 1;
    one
};

/// The addend for a point with `Z = 1`.
#[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
fn affine_addend(x: &Number, y: &Number, r2: &Number) -> Addend {
    let r2 = from_numbers([r2; 4]);
    Addend {
        zzz_zz_x: tight(mul(&from_numbers([&ONE, &ZERO, &ONE, x]), &r2)),
        y_z: tight(mul(&from_numbers([y, &ONE, &ZERO, &ZERO]), &r2)),
    }
}

/// The addend for any point.
#[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
fn addend(point: &Point) -> Addend {
    let y_z_x_zz = tight(*point);
    // Z·Z² in lane 0; the other lanes are not used.
    let z = limbs!(|i| _mm256_unpackhi_epi64(y_z_x_zz[i], y_z_x_zz[i]));
    let zz = limbs!(|i| _mm256_permutex_epi64::<{ order([3, 3, 3, 3]) }>(y_z_x_zz[i]));
    let zzz = tight(mul(&z, &zz));
    Addend {
        zzz_zz_x: limbs!(|i| {
            let zz_x = _mm256_permutex_epi64::<{ order([3, 3, 3, 2]) }>(y_z_x_zz[i]);
            _mm256_mask_blend_epi64(0b0001, zz_x, zzz[i])
        }),
        y_z: y_z_x_zz,
    }
}

/// `p = 2·p` ("dbl-2001-b", for a = -3).
///
/// In place, as is [`add`], because a copy of the point through memory on
/// the way to the next step would take a third of the time of this one.
#[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
fn double(y_z_x_zz: &mut Point) {
    let s = &*y_z_x_zz;
    // [Y, Y, X - Z², X] and [Y, Z, X + Z², Z²]
    let left: Element = limbs!(|i| {
        let y_y_x_x = _mm256_unpacklo_epi64(s[i], s[i]);
        let zz = _mm256_unpackhi_epi64(s[i], s[i]);
        _mm256_mask_sub_epi64(y_y_x_x, 0b0100, y_y_x_x, zz)
    });
    let right: Element = limbs!(|i| {
        let zz = _mm256_unpackhi_epi64(s[i], s[i]);
        _mm256_mask_add_epi64(s[i], 0b0100, s[i], zz)
    });
    let left = tight(left);
    let yy_yz_m = mul(&left, &tight(right));

    // [Y², Y², M, Z'], where M = 3(X - Z²)(X + Z²) and the new Z' = 2YZ
    let yy_yy_m_z = tight(limbs!(|i| {
        let once = _mm256_permutex_epi64::<{ order([0, 0, 2, 1]) }>(yy_yz_m[i]);
        let twice = _mm256_mask_add_epi64(once, 0b1100, once, once);
        _mm256_mask_add_epi64(twice, 0b0100, twice, once)
    }));
    // [Y², X, M, Z']
    let yy_x_m_z = limbs!(|i| {
        let x = _mm256_permutex_epi64::<{ order([3, 3, 3, 3]) }>(left[i]);
        _mm256_mask_blend_epi64(0b0010, yy_yy_m_z[i], x)
    });
    // [Y⁴, S, M², Z'²], where S = XY²
    let yyyy_s_mm_zz = mul(&yy_yy_m_z, &yy_x_m_z);

    // X' = M² - 8S and Y' = M(4S - X') - 8Y⁴ = M(12S - M²) - 8Y⁴
    let yyyy_s: Element = limbs!(|i| {
        let pair = _mm256_permutex_epi64::<{ order([0, 0, 1, 1]) }>(yyyy_s_mm_zz[i]);
        _mm256_maskz_mov_epi64(0b0101, pair)
    });
    let difference = tight(limbs!(|i| {
        let s4 = _mm256_slli_epi64::<2>(yyyy_s[i]);
        let s12 = _mm256_add_epi64(s4, _mm256_slli_epi64::<1>(s4));
        _mm256_sub_epi64(s12, yyyy_s_mm_zz[i])
    }));
    let product = mul(&yy_yy_m_z, &difference);
    *y_z_x_zz = limbs!(|i| {
        // [product, Z', 0, 0]
        let product_z = _mm256_mask_blend_epi64(0b1000, product[i], yy_yy_m_z[i]);
        let product_z = _mm256_permutex_epi64::<{ order([2, 3, 2, 3]) }>(product_z);
        let sum = _mm256_mask_blend_epi64(0b0011, yyyy_s_mm_zz[i], product_z);
        _mm256_sub_epi64(sum, _mm256_slli_epi64::<3>(yyyy_s[i]))
    });
}

/// `p = p ± q`, unless that is a special case: see [`double_scalar_mul`].
#[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
fn add(y_z_x_zz: &mut Point, q: &Addend, minus: bool) {
    let p = tight(*y_z_x_zz);
    // [S1, Z1³, U1, U2] = [Y1·Z2³, Z1·Z1², X1·Z2², Z1²·X2]
    let factors = limbs!(|i| {
        let zz = _mm256_unpackhi_epi64(p[i], p[i]);
        let zz = _mm256_permutex_epi64::<{ order([2, 2, 2, 2]) }>(zz);
        _mm256_mask_blend_epi64(0b0010, q.zzz_zz_x[i], zz)
    });
    let s1_zzz_u1_u2 = mul(&p, &factors);

    // [Z1³, Z2, H, 0] with H = U2 - U1
    let u1_u1: Element =
        limbs!(|i| _mm256_permutex_epi64::<{ order([1, 1, 3, 2]) }>(s1_zzz_u1_u2[i]));
    let zzz_h = tight(limbs!(|i| {
        // [Z1³, Z1³, U2, U1] - [0, 0, U1, U1]
        _mm256_mask_sub_epi64(u1_u1[i], 0b0100, u1_u1[i], s1_zzz_u1_u2[i])
    }));
    let left = limbs!(|i| _mm256_mask_blend_epi64(0b0010, zzz_h[i], q.y_z[i]));
    let right = limbs!(|i| {
        let y_z = _mm256_mask_blend_epi64(0b0010, q.y_z[i], p[i]);
        _mm256_mask_blend_epi64(0b0100, y_z, zzz_h[i])
    });
    // [S2, Z1·Z2, H², 0]
    let s2_z_hh = mul(&left, &right);

    // [R, H, H, U1] with R = ±S2 - S1
    let sign = _mm256_set1_epi64x(-i64::from(minus));
    let r_h_h_u1 = {
        let r_u1 = tight(limbs!(|i| {
            let signed = _mm256_sub_epi64(_mm256_xor_si256(s2_z_hh[i], sign), sign);
            let r = _mm256_sub_epi64(signed, s1_zzz_u1_u2[i]);
            _mm256_mask_blend_epi64(0b1000, r, u1_u1[i])
        }));
        limbs!(|i| {
            let h = _mm256_permutex_epi64::<{ order([2, 2, 2, 2]) }>(zzz_h[i]);
            _mm256_mask_blend_epi64(0b0110, r_u1[i], h)
        })
    };
    // [R, Z1·Z2, H², H²]
    let r_z_hh_hh = {
        let z_hh_hh = tight(limbs!(
            |i| _mm256_permutex_epi64::<{ order([2, 1, 2, 2]) }>(s2_z_hh[i])
        ));
        limbs!(|i| _mm256_mask_blend_epi64(0b0001, z_hh_hh[i], r_h_h_u1[i]))
    };
    // [R², Z', H³, V] with V = U1·H²
    let rr_z_hhh_v = mul(&r_h_h_u1, &r_z_hh_hh);

    // X' = R² - H³ - 2V
    let x: Element = limbs!(|i| {
        let hhh = _mm256_permutex_epi64::<{ order([2, 2, 2, 2]) }>(rr_z_hhh_v[i]);
        let v = _mm256_permutex_epi64::<{ order([3, 3, 3, 3]) }>(rr_z_hhh_v[i]);
        let rest = _mm256_sub_epi64(rr_z_hhh_v[i], hhh);
        _mm256_sub_epi64(rest, _mm256_add_epi64(v, v))
    });
    // [V - X', H³, 0, Z'] and [R, S1, 0, Z']
    let left = tight(limbs!(|i| {
        let v_hhh_z = _mm256_permutex_epi64::<{ order([3, 2, 1, 1]) }>(rr_z_hhh_v[i]);
        _mm256_mask_sub_epi64(v_hhh_z, 0b0001, v_hhh_z, x[i])
    }));
    let right = {
        let s1 = tight(limbs!(
            |i| _mm256_permutex_epi64::<{ order([0, 0, 0, 0]) }>(s1_zzz_u1_u2[i])
        ));
        limbs!(|i| {
            let r_s1 = _mm256_mask_blend_epi64(0b0010, r_h_h_u1[i], s1[i]);
            _mm256_mask_blend_epi64(0b1000, r_s1, left[i])
        })
    };
    // Y' = R(V - X') - S1·H³
    let parts = mul(&left, &right);
    *y_z_x_zz = limbs!(|i| {
        let second = _mm256_unpackhi_epi64(parts[i], parts[i]);
        let y_zz = _mm256_mask_sub_epi64(parts[i], 0b0001, parts[i], second);
        let y_z_zz = _mm256_mask_blend_epi64(0b0010, y_zz, rr_z_hhh_v[i]);
        let x = _mm256_permutex_epi64::<{ order([0, 0, 0, 0]) }>(x[i]);
        _mm256_mask_blend_epi64(0b0100, y_z_zz, x)
    });
}

#[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
fn double_scalar_mul_ifma(
    table: &GeneratorTable,
    u1: &[u64],
    u2: &[u64],
    q: &(Number, Number),
    r2: &Number,
) -> (Number, Number) {
    let digits_g = bigint::wnaf(u1, GENERATOR_WINDOW);
    let digits_q = bigint::wnaf(u2, POINT_WINDOW);
    // Q, 3Q, 5Q, …
    let first = affine_addend(&q.0, &q.1, r2);
    let mut table_q = [first; POINT_POINTS];
    let mut next = as_point(&first, false);
    let mut twice = next;
    double(&mut twice);
    let twice = addend(&twice);
    for slot in &mut table_q[1..] {
        add(&mut next, &twice, false);
        *slot = addend(&next);
    }

    let mut result: Option<Point> = None;
    for index in (0..digits_g.len().max(digits_q.len())).rev() {
        if let Some(point) = &mut result {
            double(point);
        }
        for (digits, table) in [(&digits_g, &table.0[..]), (&digits_q, &table_q[..])] {
            let Some(&digit) = digits.get(index).filter(|&&digit| digit != 0) else {
                continue;
            };
            let (addend, minus) = (&table[usize::from(digit.unsigned_abs()) / 2], digit < 0);
            match &mut result {
                Some(point) => add(point, addend, minus),
                None => result = Some(as_point(addend, minus)),
            }
        }
    }
    let Some(result) = result else {
        return (ONE, ZERO);
    };
    // Out of Montgomery form.
    let plain = tight(mul(&tight(result), &from_numbers([&ONE; 4])));
    let [_, _, x, zz] = to_numbers(&plain);
    (x, zz)
}

/// `±q` as a point to go on with.
#[target_feature(enable = "avx512f,avx512vl,avx512ifma,avx2")]
fn as_point(q: &Addend, minus: bool) -> Point {
    limbs!(|i| {
        let x_zz = _mm256_permutex_epi64::<{ order([3, 3, 3, 2]) }>(q.zzz_zz_x[i]);
        let point = _mm256_mask_blend_epi64(0b0011, x_zz, q.y_z[i]);
        if minus {
            // Loose limbs may be negative.
            _mm256_mask_sub_epi64(point, 0b0001, _mm256_set1_epi64x(0), point)
        } else {
            point
        }
    })
}
