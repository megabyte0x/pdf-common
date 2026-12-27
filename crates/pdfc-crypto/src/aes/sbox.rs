//! The AES S-box and its inverse as Boolean circuits, evaluated on
//! bit-sliced words so that no table is indexed by secret data.
//!
//! The forward S-box is the 128-gate (34 AND, 94 XOR/XNOR), depth-16
//! circuit of Boyar and Peralta ("A depth-16 circuit for the AES S-box",
//! IFIP SEC 2012). It computes `S(x) = A(x^-1) + 0x63` from FIPS 197
//! §5.1.1.
//!
//! The inverse S-box reuses its non-linear middle: with `L` the inverse of
//! the affine map's linear part, `L(S(z)) = z^-1 + 0x05`, so
//! `InvS(y) = L(S(L(y) + 0x05)) + 0x05`, and the two extra applications of
//! `L` are merged into the circuit's linear layers.

use std::ops::{BitAnd, BitXor, Not};

/// A word on which the circuit runs: every bit position is an independent
/// lane, so one evaluation computes the S-box for as many bytes as the
/// word has bits.
pub(super) trait Gate:
    Copy + BitXor<Output = Self> + BitAnd<Output = Self> + Not<Output = Self>
{
}

impl<T> Gate for T where T: Copy + BitXor<Output = T> + BitAnd<Output = T> + Not<Output = T> {}

/// Replaces each byte lane with its S-box value. `s[b]` holds bit `b`
/// (bit 0 least significant) of every lane.
#[inline]
pub(super) fn sub_bytes<T: Gate>(s: &mut [T; 8]) {
    // The circuit numbers bits from the most significant: U0 is bit 7.
    let [u7, u6, u5, u4, u3, u2, u1, u0] = *s;

    // Top linear layer.
    let t1 = u0 ^ u3;
    let t2 = u0 ^ u5;
    let t3 = u0 ^ u6;
    let t4 = u3 ^ u5;
    let t5 = u4 ^ u6;
    let t6 = t1 ^ t5;
    let t7 = u1 ^ u2;
    let t8 = u7 ^ t6;
    let t9 = u7 ^ t7;
    let t10 = t6 ^ t7;
    let t11 = u1 ^ u5;
    let t12 = u2 ^ u5;
    let t13 = t3 ^ t4;
    let t14 = t6 ^ t11;
    let t15 = t5 ^ t11;
    let t16 = t5 ^ t12;
    let t17 = t9 ^ t16;
    let t18 = u3 ^ u7;
    let t19 = t7 ^ t18;
    let t20 = t1 ^ t19;
    let t21 = u6 ^ u7;
    let t22 = t7 ^ t21;
    let t23 = t2 ^ t22;
    let t24 = t2 ^ t10;
    let t25 = t20 ^ t17;
    let t26 = t3 ^ t16;
    let t27 = t1 ^ t12;

    // Non-linear middle: inversion in GF(2^8) through a tower field.
    let m1 = t13 & t6;
    let m2 = t23 & t8;
    let m3 = t14 ^ m1;
    let m4 = t19 & u7;
    let m5 = m4 ^ m1;
    let m6 = t3 & t16;
    let m7 = t22 & t9;
    let m8 = t26 ^ m6;
    let m9 = t20 & t17;
    let m10 = m9 ^ m6;
    let m11 = t1 & t15;
    let m12 = t4 & t27;
    let m13 = m12 ^ m11;
    let m14 = t2 & t10;
    let m15 = m14 ^ m11;
    let m16 = m3 ^ m2;
    let m17 = m5 ^ t24;
    let m18 = m8 ^ m7;
    let m19 = m10 ^ m15;
    let m20 = m16 ^ m13;
    let m21 = m17 ^ m15;
    let m22 = m18 ^ m13;
    let m23 = m19 ^ t25;
    let m24 = m22 ^ m23;
    let m25 = m22 & m20;
    let m26 = m21 ^ m25;
    let m27 = m20 ^ m21;
    let m28 = m23 ^ m25;
    let m29 = m28 & m27;
    let m30 = m26 & m24;
    let m31 = m20 & m23;
    let m32 = m27 & m31;
    let m33 = m27 ^ m25;
    let m34 = m21 & m22;
    let m35 = m24 & m34;
    let m36 = m24 ^ m25;
    let m37 = m21 ^ m29;
    let m38 = m32 ^ m33;
    let m39 = m23 ^ m30;
    let m40 = m35 ^ m36;
    let m41 = m38 ^ m40;
    let m42 = m37 ^ m39;
    let m43 = m37 ^ m38;
    let m44 = m39 ^ m40;
    let m45 = m42 ^ m41;
    let m46 = m44 & t6;
    let m47 = m40 & t8;
    let m48 = m39 & u7;
    let m49 = m43 & t16;
    let m50 = m38 & t9;
    let m51 = m37 & t17;
    let m52 = m42 & t15;
    let m53 = m45 & t27;
    let m54 = m41 & t10;
    let m55 = m44 & t13;
    let m56 = m40 & t23;
    let m57 = m39 & t19;
    let m58 = m43 & t3;
    let m59 = m38 & t22;
    let m60 = m37 & t20;
    let m61 = m42 & t1;
    let m62 = m45 & t4;
    let m63 = m41 & t2;

    // Bottom linear layer, including the affine constant 0x63.
    let l0 = m61 ^ m62;
    let l1 = m50 ^ m56;
    let l2 = m46 ^ m48;
    let l3 = m47 ^ m55;
    let l4 = m54 ^ m58;
    let l5 = m49 ^ m61;
    let l6 = m62 ^ l5;
    let l7 = m46 ^ l3;
    let l8 = m51 ^ m59;
    let l9 = m52 ^ m53;
    let l10 = m53 ^ l4;
    let l11 = m60 ^ l2;
    let l12 = m48 ^ m51;
    let l13 = m50 ^ l0;
    let l14 = m52 ^ m61;
    let l15 = m55 ^ l1;
    let l16 = m56 ^ l0;
    let l17 = m57 ^ l1;
    let l18 = m58 ^ l8;
    let l19 = m63 ^ l4;
    let l20 = l0 ^ l1;
    let l21 = l1 ^ l7;
    let l22 = l3 ^ l12;
    let l23 = l18 ^ l2;
    let l24 = l15 ^ l9;
    let l25 = l6 ^ l10;
    let l26 = l7 ^ l9;
    let l27 = l8 ^ l10;
    let l28 = l11 ^ l14;
    let l29 = l11 ^ l17;

    *s = [
        !(l6 ^ l23),
        !(l13 ^ l27),
        l25 ^ l29,
        l20 ^ l22,
        l6 ^ l21,
        !(l19 ^ l28),
        !(l16 ^ l26),
        l6 ^ l24,
    ];
}

/// Replaces each byte lane with its inverse S-box value.
///
/// This is `InvS(y) = L(S(L(y) + 0x05)) + 0x05` with the linear maps fused:
/// the first `L` (and its constant) is folded into the circuit's top linear
/// layer and the second into its bottom layer. Both fused layers were
/// derived mechanically from the forward circuit and minimised with Paar's
/// greedy common-subexpression heuristic, with the affine constants
/// becoming NOT gates. The non-linear middle is the forward circuit's,
/// unchanged. Total: 136 gates, against 128 + 36 for applying the two
/// inverse affine maps around the forward circuit.
#[inline]
pub(super) fn inv_sub_bytes<T: Gate>(s: &mut [T; 8]) {
    let [y0, y1, y2, y3, y4, y5, y6, y7] = *s;
    let x0 = !y6;
    let x1 = y0 ^ y1;
    let x2 = y3 ^ y4;
    let x3 = y7 ^ x0;
    let x4 = x1 ^ y4;
    let x5 = !x2;
    let x6 = y0 ^ y3;
    let x7 = x1 ^ y3;
    let x8 = y2 ^ y5;
    let x9 = y2 ^ x3;
    let x10 = y4 ^ x0;
    let x11 = y0 ^ y5;
    let x12 = y0 ^ x5;
    let x13 = y1 ^ y2;
    let x14 = y1 ^ y3;
    let x15 = x1 ^ x2;
    let x16 = x1 ^ x3;
    let x17 = x13 ^ x5;
    let x18 = x6 ^ y6;
    let x19 = !x6;
    let x20 = x14 ^ y5;
    let x21 = x7 ^ x0;
    let x22 = x7 ^ x9;
    let x23 = y4 ^ x8;
    let x24 = y4 ^ y7;
    let x25 = y4 ^ x3;
    let x26 = x4 ^ y5;
    let x27 = x4 ^ x0;
    let x28 = x4 ^ x9;
    let x29 = x2 ^ x3;
    let x30 = y5 ^ x5;
    let x31 = x11 ^ x10;
    let x32 = x8 ^ y7;
    let x33 = x20 ^ x0;
    let x34 = x26 ^ y6;
    let x35 = x23 ^ y6;
    let x36 = x18 ^ y7;
    let x37 = !x32;
    let t1 = x2;
    let t2 = x3;
    let t3 = x15;
    let t4 = x29;
    let t6 = x35;
    let t8 = x25;
    let t9 = x12;
    let t10 = x36;
    let t13 = x16;
    let t14 = x22;
    let t15 = x28;
    let t16 = x33;
    let t17 = x34;
    let t19 = x27;
    let t20 = x21;
    let t22 = x10;
    let t23 = x24;
    let t24 = x19;
    let t25 = x30;
    let t26 = x31;
    let t27 = x17;
    let u7 = x37;
    let m1 = t13 & t6;
    let m2 = t23 & t8;
    let m3 = t14 ^ m1;
    let m4 = t19 & u7;
    let m5 = m4 ^ m1;
    let m6 = t3 & t16;
    let m7 = t22 & t9;
    let m8 = t26 ^ m6;
    let m9 = t20 & t17;
    let m10 = m9 ^ m6;
    let m11 = t1 & t15;
    let m12 = t4 & t27;
    let m13 = m12 ^ m11;
    let m14 = t2 & t10;
    let m15 = m14 ^ m11;
    let m16 = m3 ^ m2;
    let m17 = m5 ^ t24;
    let m18 = m8 ^ m7;
    let m19 = m10 ^ m15;
    let m20 = m16 ^ m13;
    let m21 = m17 ^ m15;
    let m22 = m18 ^ m13;
    let m23 = m19 ^ t25;
    let m24 = m22 ^ m23;
    let m25 = m22 & m20;
    let m26 = m21 ^ m25;
    let m27 = m20 ^ m21;
    let m28 = m23 ^ m25;
    let m29 = m28 & m27;
    let m30 = m26 & m24;
    let m31 = m20 & m23;
    let m32 = m27 & m31;
    let m33 = m27 ^ m25;
    let m34 = m21 & m22;
    let m35 = m24 & m34;
    let m36 = m24 ^ m25;
    let m37 = m21 ^ m29;
    let m38 = m32 ^ m33;
    let m39 = m23 ^ m30;
    let m40 = m35 ^ m36;
    let m41 = m38 ^ m40;
    let m42 = m37 ^ m39;
    let m43 = m37 ^ m38;
    let m44 = m39 ^ m40;
    let m45 = m42 ^ m41;
    let m46 = m44 & t6;
    let m47 = m40 & t8;
    let m48 = m39 & u7;
    let m49 = m43 & t16;
    let m50 = m38 & t9;
    let m51 = m37 & t17;
    let m52 = m42 & t15;
    let m53 = m45 & t27;
    let m54 = m41 & t10;
    let m55 = m44 & t13;
    let m56 = m40 & t23;
    let m57 = m39 & t19;
    let m58 = m43 & t3;
    let m59 = m38 & t22;
    let m60 = m37 & t20;
    let m61 = m42 & t1;
    let m62 = m45 & t4;
    let m63 = m41 & t2;
    let x0 = m52 ^ m61;
    let x1 = m58 ^ x0;
    let x2 = m59 ^ x1;
    let x3 = m54 ^ m62;
    let x4 = m46 ^ x2;
    let x5 = m47 ^ m50;
    let x6 = m48 ^ m56;
    let x7 = m49 ^ x5;
    let x8 = m49 ^ x2;
    let x9 = m50 ^ m53;
    let x10 = x7 ^ x6;
    let x11 = m51 ^ x4;
    let x12 = m55 ^ m63;
    let x13 = x10 ^ m60;
    let x14 = m48 ^ x4;
    let x15 = x5 ^ x11;
    let x16 = m51 ^ x8;
    let x17 = x9 ^ x6;
    let x18 = x9 ^ x8;
    let x19 = m54 ^ m59;
    let x20 = x17 ^ m57;
    let x21 = m57 ^ x13;
    let x22 = m57 ^ m61;
    let x23 = x20 ^ x11;
    let x24 = x19 ^ x13;
    let x25 = x21 ^ x1;
    let x26 = x24 ^ x0;
    let x27 = x22 ^ x12;
    let x28 = x14 ^ x3;
    let x29 = x16 ^ x3;
    let x30 = x15 ^ x3;
    let x31 = x18 ^ m62;
    let x32 = x23 ^ m63;
    let x33 = x25 ^ x3;
    let x34 = x26 ^ x12;
    *s = [x27, x31, x30, x32, x28, x33, x34, x29];
}
