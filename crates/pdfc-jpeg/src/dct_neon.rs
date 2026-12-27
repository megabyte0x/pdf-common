//! NEON build of the forward transform in [`crate::dct`]: the same
//! single-precision operations in the same order, four columns at a time,
//! so the coefficients are identical to the portable ones.

use core::arch::aarch64::{
    float32x4_t, int16x8_t, uint8x16_t, uint8x16x4_t, vabsq_s16, vaddq_f32, vandq_u8, vceqzq_s16,
    vcgeq_s16, vcltzq_s16, vcombine_s16, vcvtnq_s32_f32, vdupq_n_f32, vdupq_n_s16, vgetq_lane_u64,
    vld1q_f32, vld1q_s16, vld1q_u8, vmaxq_s16, vminq_s16, vmulq_f32, vpaddq_u8, vqmovn_s32,
    vqtbl4q_u8, vqtbx4q_u8, vreinterpretq_f32_f64, vreinterpretq_f64_f32, vreinterpretq_s16_u8,
    vreinterpretq_u8_s16, vreinterpretq_u8_u16, vreinterpretq_u64_u8, vst1q_s16, vsubq_f32,
    vtrn1q_f32, vtrn1q_f64, vtrn2q_f32, vtrn2q_f64, vtstq_s16, vuzp1q_u8,
};

use crate::dct::{BitPlanes, C2MC6, C2PC6, C4, C6S, ZIGZAG_STORAGE};

/// Byte indices that gather zig-zag coefficients `8 * row..8 * row + 8` from
/// the 128 bytes of a block in storage order.
const ZIGZAG_BYTES: [[u8; 16]; 8] = {
    let mut table = [[0u8; 16]; 8];
    let mut k = 0;
    while k < 64 {
        let byte = ZIGZAG_STORAGE[k] * 2;
        table[k / 8][k % 8 * 2] = byte;
        table[k / 8][k % 8 * 2 + 1] = byte + 1;
        k += 1;
    }
    table
};

/// [`ZIGZAG_BYTES`] relative to the second half of the block. Indices into
/// the first half wrap to at least 192, which `TBX` leaves alone.
const ZIGZAG_BYTES_HIGH: [[u8; 16]; 8] = {
    let mut table = ZIGZAG_BYTES;
    let mut k = 0;
    while k < 128 {
        table[k / 16][k % 16] = table[k / 16][k % 16].wrapping_sub(64);
        k += 1;
    }
    table
};

/// Lower clamp of the first storage row, whose first element is DC.
const DC_ROW_MIN: [i16; 8] = [-1024, -1023, -1023, -1023, -1023, -1023, -1023, -1023];
const COEFFICIENT_MAX: i16 = 1023;
/// Weight of each lane when eight byte masks are packed into one byte.
const BIT_WEIGHTS: [u8; 16] = [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];

/// Four lanes of each of the eight rows.
type Half = [float32x4_t; 8];

#[inline]
#[target_feature(enable = "neon")]
fn load_f32(values: &[f32; 4]) -> float32x4_t {
    // SAFETY: the array holds exactly one vector; no alignment is needed.
    #[allow(unsafe_code)]
    unsafe {
        vld1q_f32(values.as_ptr())
    }
}

#[inline]
#[target_feature(enable = "neon")]
fn load_i16(values: &[i16; 8]) -> int16x8_t {
    // SAFETY: the array holds exactly one vector; no alignment is needed.
    #[allow(unsafe_code)]
    unsafe {
        vld1q_s16(values.as_ptr())
    }
}

#[inline]
#[target_feature(enable = "neon")]
fn load_u8(values: &[u8; 16]) -> uint8x16_t {
    // SAFETY: the array holds exactly one vector; no alignment is needed.
    #[allow(unsafe_code)]
    unsafe {
        vld1q_u8(values.as_ptr())
    }
}

/// `half[r]` holds lanes `4 * side..4 * side + 4` of row `r`.
#[inline]
#[target_feature(enable = "neon")]
fn load_half(rows: &[[f32; 8]; 8], side: usize) -> Half {
    let lane = |r: usize| load_f32(&rows[r].as_chunks::<4>().0[side]);
    [
        lane(0),
        lane(1),
        lane(2),
        lane(3),
        lane(4),
        lane(5),
        lane(6),
        lane(7),
    ]
}

/// One 1-D pass down four columns; see `pass` in [`crate::dct`].
#[inline]
#[target_feature(enable = "neon")]
fn pass(d: Half) -> Half {
    let tmp0 = vaddq_f32(d[0], d[7]);
    let tmp7 = vsubq_f32(d[0], d[7]);
    let tmp1 = vaddq_f32(d[1], d[6]);
    let tmp6 = vsubq_f32(d[1], d[6]);
    let tmp2 = vaddq_f32(d[2], d[5]);
    let tmp5 = vsubq_f32(d[2], d[5]);
    let tmp3 = vaddq_f32(d[3], d[4]);
    let tmp4 = vsubq_f32(d[3], d[4]);

    // Even part.
    let tmp10 = vaddq_f32(tmp0, tmp3);
    let tmp13 = vsubq_f32(tmp0, tmp3);
    let tmp11 = vaddq_f32(tmp1, tmp2);
    let tmp12 = vsubq_f32(tmp1, tmp2);
    let c4 = vdupq_n_f32(C4);
    let z1 = vmulq_f32(vaddq_f32(tmp12, tmp13), c4);
    let (out0, out4) = (vaddq_f32(tmp10, tmp11), vsubq_f32(tmp10, tmp11));
    let (out2, out6) = (vaddq_f32(tmp13, z1), vsubq_f32(tmp13, z1));

    // Odd part.
    let tmp10 = vaddq_f32(tmp4, tmp5);
    let tmp11 = vaddq_f32(tmp5, tmp6);
    let tmp12 = vaddq_f32(tmp6, tmp7);
    let z5 = vmulq_f32(vsubq_f32(tmp10, tmp12), vdupq_n_f32(C6S));
    let z2 = vaddq_f32(vmulq_f32(vdupq_n_f32(C2MC6), tmp10), z5);
    let z4 = vaddq_f32(vmulq_f32(vdupq_n_f32(C2PC6), tmp12), z5);
    let z3 = vmulq_f32(tmp11, c4);
    let z11 = vaddq_f32(tmp7, z3);
    let z13 = vsubq_f32(tmp7, z3);
    [
        out0,
        vaddq_f32(z11, z4),
        out2,
        vsubq_f32(z13, z2),
        out4,
        vaddq_f32(z13, z2),
        out6,
        vsubq_f32(z11, z4),
    ]
}

#[inline]
#[target_feature(enable = "neon")]
fn transpose(rows: [float32x4_t; 4]) -> [float32x4_t; 4] {
    let [a, b, c, d] = rows;
    let (ab0, ab1) = (vtrn1q_f32(a, b), vtrn2q_f32(a, b));
    let (cd0, cd1) = (vtrn1q_f32(c, d), vtrn2q_f32(c, d));
    let low = |x, y| {
        vreinterpretq_f32_f64(vtrn1q_f64(
            vreinterpretq_f64_f32(x),
            vreinterpretq_f64_f32(y),
        ))
    };
    let high = |x, y| {
        vreinterpretq_f32_f64(vtrn2q_f64(
            vreinterpretq_f64_f32(x),
            vreinterpretq_f64_f32(y),
        ))
    };
    [low(ab0, cd0), low(ab1, cd1), high(ab0, cd0), high(ab1, cd1)]
}

/// Scales one storage row, rounds ties to even and clamps it.
#[inline]
#[target_feature(enable = "neon")]
fn quantize(
    low: float32x4_t,
    high: float32x4_t,
    recip: &[f32; 8],
    minimum: int16x8_t,
) -> int16x8_t {
    let [recip_low, recip_high] = [0, 1].map(|i| load_f32(&recip.as_chunks::<4>().0[i]));
    let low = vcvtnq_s32_f32(vmulq_f32(low, recip_low));
    let high = vcvtnq_s32_f32(vmulq_f32(high, recip_high));
    // Saturation keeps every out-of-range value outside the clamp range.
    let row = vcombine_s16(vqmovn_s32(low), vqmovn_s32(high));
    vminq_s16(vmaxq_s16(row, minimum), vdupq_n_s16(COEFFICIENT_MAX))
}

/// Packs 64 byte masks (all ones or zero) into bits, lane 0 first.
#[inline]
#[target_feature(enable = "neon")]
fn pack(masks: [uint8x16_t; 4]) -> u64 {
    let weights = load_u8(&BIT_WEIGHTS);
    let [a, b, c, d] = masks.map(|m| vandq_u8(m, weights));
    let sums = vpaddq_u8(vpaddq_u8(a, b), vpaddq_u8(c, d));
    vgetq_lane_u64::<0>(vreinterpretq_u64_u8(vpaddq_u8(sums, sums)))
}

/// See [`crate::dct::forward_dct_quantize`].
#[inline]
#[target_feature(enable = "neon")]
pub(crate) fn forward_dct_quantize(
    block: &[[f32; 8]; 8],
    recip: &[f32; 64],
    out: &mut [i16; 64],
) -> u64 {
    let left = pass(load_half(block, 0));
    let right = pass(load_half(block, 1));
    let [l0, l1, l2, l3, l4, l5, l6, l7] = left;
    let [r0, r1, r2, r3, r4, r5, r6, r7] = right;
    let [a0, a1, a2, a3] = transpose([l0, l1, l2, l3]);
    let [a4, a5, a6, a7] = transpose([r0, r1, r2, r3]);
    let [b0, b1, b2, b3] = transpose([l4, l5, l6, l7]);
    let [b4, b5, b6, b7] = transpose([r4, r5, r6, r7]);
    let low = pass([a0, a1, a2, a3, a4, a5, a6, a7]);
    let high = pass([b0, b1, b2, b3, b4, b5, b6, b7]);

    let recip = recip.as_chunks::<8>().0;
    let ac_min = vdupq_n_s16(-COEFFICIENT_MAX);
    let row = |r: usize| {
        let minimum = if r == 0 {
            load_i16(&DC_ROW_MIN)
        } else {
            ac_min
        };
        vreinterpretq_u8_s16(quantize(low[r], high[r], &recip[r], minimum))
    };
    let first = uint8x16x4_t(row(0), row(1), row(2), row(3));
    let second = uint8x16x4_t(row(4), row(5), row(6), row(7));
    let zigzag = |r: usize| {
        let from_first = vqtbl4q_u8(first, load_u8(&ZIGZAG_BYTES[r]));
        let both = vqtbx4q_u8(from_first, second, load_u8(&ZIGZAG_BYTES_HIGH[r]));
        vreinterpretq_s16_u8(both)
    };
    let rows = [
        zigzag(0),
        zigzag(1),
        zigzag(2),
        zigzag(3),
        zigzag(4),
        zigzag(5),
        zigzag(6),
        zigzag(7),
    ];
    for (target, row) in out.as_chunks_mut::<8>().0.iter_mut().zip(rows) {
        // SAFETY: the target array holds exactly one vector.
        #[allow(unsafe_code)]
        unsafe {
            vst1q_s16(target.as_mut_ptr(), row);
        }
    }
    let zero = |i: usize| {
        vuzp1q_u8(
            vreinterpretq_u8_u16(vceqzq_s16(rows[2 * i])),
            vreinterpretq_u8_u16(vceqzq_s16(rows[2 * i + 1])),
        )
    };
    !pack([zero(0), zero(1), zero(2), zero(3)]) & !1
}

/// See [`crate::dct::bit_planes`].
#[inline]
#[target_feature(enable = "neon")]
pub(crate) fn bit_planes(coefficients: &[i16; 64]) -> BitPlanes {
    let rows = coefficients.as_chunks::<8>().0;
    let value = |i: usize| load_i16(&rows[i]);
    let v = [
        value(0),
        value(1),
        value(2),
        value(3),
        value(4),
        value(5),
        value(6),
        value(7),
    ];
    let m = v.map(|x| vabsq_s16(x));
    let (one, two, four) = (vdupq_n_s16(1), vdupq_n_s16(2), vdupq_n_s16(4));
    let join = |a, b| vuzp1q_u8(vreinterpretq_u8_u16(a), vreinterpretq_u8_u16(b));
    let bit0 = |i: usize| join(vtstq_s16(m[2 * i], one), vtstq_s16(m[2 * i + 1], one));
    let bit1 = |i: usize| join(vtstq_s16(m[2 * i], two), vtstq_s16(m[2 * i + 1], two));
    let large = |i: usize| join(vcgeq_s16(m[2 * i], four), vcgeq_s16(m[2 * i + 1], four));
    let negative = |i: usize| join(vcltzq_s16(v[2 * i]), vcltzq_s16(v[2 * i + 1]));
    BitPlanes {
        bit0: pack([bit0(0), bit0(1), bit0(2), bit0(3)]) & !1,
        bit1: pack([bit1(0), bit1(1), bit1(2), bit1(3)]) & !1,
        large: pack([large(0), large(1), large(2), large(3)]) & !1,
        negative: pack([negative(0), negative(1), negative(2), negative(3)]) & !1,
    }
}
