//! Forward 8×8 DCT using the Arai–Agui–Nakajima factorisation (5 multiplies
//! per 1-D transform). The output is scaled; the scale is folded into the
//! quantizer reciprocals (see [`crate::quant`]).

use crate::tables::ZIGZAG;

/// Per-frequency output scale of the 1-D AAN transform:
/// `1` for k = 0 and `sqrt(2) * cos(k * pi / 16)` otherwise.
pub(crate) const AAN_SCALE: [f64; 8] = [
    1.0,
    1.387_039_845,
    1.306_562_965,
    1.175_875_602,
    1.0,
    0.785_694_958,
    0.541_196_100,
    0.275_899_379,
];

pub(crate) const C4: f32 = std::f32::consts::FRAC_1_SQRT_2; // cos(4 pi / 16)
pub(crate) const C6S: f32 = 0.382_683_43; // cos(6 pi / 16)
pub(crate) const C2MC6: f32 = 0.541_196_1; // cos(2 pi / 16) - cos(6 pi / 16)
pub(crate) const C2PC6: f32 = 1.306_563; // cos(2 pi / 16) + cos(6 pi / 16)

/// 1.5 × 2^23: adding it rounds an f32 of magnitude below 2^22 to the
/// nearest integer (ties to even) and leaves that integer in the low
/// mantissa bits, using only operations that vectorize on every target.
pub(crate) const ROUND_MAGIC: f32 = 12_582_912.0;

/// Storage index of each zig-zag position after the transposing 2-D DCT.
pub(crate) const ZIGZAG_STORAGE: [u8; 64] = {
    let mut out = [0u8; 64];
    let mut k = 0;
    while k < 64 {
        let n = ZIGZAG[k];
        out[k] = (n % 8) * 8 + n / 8;
        k += 1;
    }
    out
};

/// One 1-D AAN pass applied down every column of `d` at once. Indexing by
/// column lets the compiler vectorize across the eight columns.
#[cfg(any(test, not(all(target_arch = "aarch64", target_feature = "neon"))))]
#[inline]
#[allow(clippy::needless_range_loop)]
fn pass(d: &mut [[f32; 8]; 8]) {
    for c in 0..8 {
        let tmp0 = d[0][c] + d[7][c];
        let tmp7 = d[0][c] - d[7][c];
        let tmp1 = d[1][c] + d[6][c];
        let tmp6 = d[1][c] - d[6][c];
        let tmp2 = d[2][c] + d[5][c];
        let tmp5 = d[2][c] - d[5][c];
        let tmp3 = d[3][c] + d[4][c];
        let tmp4 = d[3][c] - d[4][c];

        // Even part.
        let tmp10 = tmp0 + tmp3;
        let tmp13 = tmp0 - tmp3;
        let tmp11 = tmp1 + tmp2;
        let tmp12 = tmp1 - tmp2;
        d[0][c] = tmp10 + tmp11;
        d[4][c] = tmp10 - tmp11;
        let z1 = (tmp12 + tmp13) * C4;
        d[2][c] = tmp13 + z1;
        d[6][c] = tmp13 - z1;

        // Odd part.
        let tmp10 = tmp4 + tmp5;
        let tmp11 = tmp5 + tmp6;
        let tmp12 = tmp6 + tmp7;
        let z5 = (tmp10 - tmp12) * C6S;
        let z2 = C2MC6 * tmp10 + z5;
        let z4 = C2PC6 * tmp12 + z5;
        let z3 = tmp11 * C4;
        let z11 = tmp7 + z3;
        let z13 = tmp7 - z3;
        d[5][c] = z13 + z2;
        d[3][c] = z13 - z2;
        d[1][c] = z11 + z4;
        d[7][c] = z11 - z4;
    }
}

#[cfg(any(test, not(all(target_arch = "aarch64", target_feature = "neon"))))]
#[inline]
fn transpose(d: &mut [[f32; 8]; 8]) {
    for r in 0..8 {
        let (upper, lower) = d.split_at_mut(r + 1);
        for (c, row) in lower.iter_mut().enumerate() {
            std::mem::swap(&mut upper[r][r + 1 + c], &mut row[r]);
        }
    }
}

/// Bit pattern of `ROUND_MAGIC`; subtracting it from the bits of
/// `x + ROUND_MAGIC` yields `round(x)` as an integer for |x| < 2^22.
pub(crate) const ROUND_MAGIC_BITS: i32 = 0x4B40_0000;

/// Packs eight 0/1 bytes (little-endian in a `u64`) into the low 8 bits.
#[cfg(any(test, not(all(target_arch = "aarch64", target_feature = "neon"))))]
const PACK_BITS: u64 = 0x0102_0408_1020_4080;

const _: () = assert!(ROUND_MAGIC.to_bits() as i32 == ROUND_MAGIC_BITS);
// The clamped coefficients, at most 1024 in magnitude, are well inside the
// range where adding `ROUND_MAGIC` rounds exactly.
const _: () = assert!(1024.0 < (1 << 22) as f32);
const _: () = assert!(zigzag_storage_is_permutation());

/// Whether every storage index appears exactly once in `ZIGZAG_STORAGE`.
const fn zigzag_storage_is_permutation() -> bool {
    let mut seen = [false; 64];
    let mut k = 0;
    while k < 64 {
        let index = ZIGZAG_STORAGE[k] as usize;
        if index >= 64 || seen[index] {
            return false;
        }
        seen[index] = true;
        k += 1;
    }
    true
}

/// Transforms a level-shifted 8×8 block, quantizes it with `recip` and writes
/// the coefficients in zig-zag order. AC values are clamped to ±1023 and the
/// DC value to −1024..=1023, the ranges baseline Huffman tables can code.
///
/// Returns a bit mask of the non-zero AC coefficients (bit `k` set when
/// zig-zag position `k` is non-zero; bit 0 is always clear). `block` is
/// scratch space: its contents afterwards are unspecified.
#[inline]
pub(crate) fn forward_dct_quantize(
    block: &mut [[f32; 8]; 8],
    recip: &[f32; 64],
    out: &mut [i16; 64],
) -> u64 {
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    {
        #[allow(unsafe_code)]
        // SAFETY: the only requirement is NEON, which this build enables for
        // every function.
        unsafe {
            crate::dct_neon::forward_dct_quantize(block, recip, out)
        }
    }
    #[cfg(target_arch = "x86_64")]
    if has_avx2() {
        #[allow(unsafe_code)]
        // SAFETY: the kernel only requires AVX2, which `has_avx2` has just
        // confirmed.
        unsafe {
            return crate::dct_x86::forward_dct_quantize(block, recip, out);
        }
    }
    #[cfg(not(all(target_arch = "aarch64", target_feature = "neon")))]
    {
        forward_dct_quantize_portable(block, recip, out)
    }
}

/// Whether the AVX2 kernels can run on this CPU. The standard library
/// caches the answer, so this is a load and a test.
#[cfg(target_arch = "x86_64")]
#[inline]
pub(crate) fn has_avx2() -> bool {
    std::is_x86_feature_detected!("avx2")
}

/// [`forward_dct_quantize`] without CPU-specific code.
#[cfg(any(test, not(all(target_arch = "aarch64", target_feature = "neon"))))]
fn forward_dct_quantize_portable(
    block: &mut [[f32; 8]; 8],
    recip: &[f32; 64],
    out: &mut [i16; 64],
) -> u64 {
    pass(block);
    transpose(block);
    pass(block);

    let mut rounded = [0i16; 64];
    for ((r, &x), &m) in rounded
        .iter_mut()
        .zip(block.as_flattened())
        .zip(recip.iter())
    {
        let v = (x * m).clamp(-1023.0, 1023.0);
        *r = ((v + ROUND_MAGIC).to_bits() as i32 - ROUND_MAGIC_BITS) as i16;
    }
    // The DC term may legitimately reach -1024.
    let dc = (block[0][0] * recip[0]).clamp(-1024.0, 1023.0);
    rounded[0] = ((dc + ROUND_MAGIC).to_bits() as i32 - ROUND_MAGIC_BITS) as i16;

    *out = std::array::from_fn(|k| rounded[usize::from(ZIGZAG_STORAGE[k])]);

    let mut flags = [0u8; 64];
    for (f, &c) in flags.iter_mut().zip(out.iter()) {
        *f = u8::from(c != 0);
    }
    let mut mask = 0u64;
    for (chunk, bytes) in flags.as_chunks::<8>().0.iter().enumerate() {
        let mut word = [0u8; 8];
        word.copy_from_slice(bytes);
        let packed = u64::from_le_bytes(word).wrapping_mul(PACK_BITS) >> 56;
        mask |= packed << (8 * chunk);
    }
    debug_assert!(out[1..].iter().all(|c| (-1023..=1023).contains(c)));
    debug_assert!((-1024..=1023).contains(&out[0]));
    debug_assert_eq!(
        mask.count_ones() as usize,
        out.iter().filter(|&&c| c != 0).count()
    );
    mask & !1
}

/// Bit planes of one block's AC coefficients: bit `k` of each mask
/// describes zig-zag position `k`, and bit 0 is always clear.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BitPlanes {
    /// Bits 0 and 1 of the magnitude.
    pub(crate) bit0: u64,
    pub(crate) bit1: u64,
    /// The magnitude is at least 4.
    pub(crate) large: u64,
    pub(crate) negative: u64,
}

/// The bit planes of a zig-zag block from [`forward_dct_quantize`].
#[inline]
pub(crate) fn bit_planes(coefficients: &[i16; 64]) -> BitPlanes {
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    {
        #[allow(unsafe_code)]
        // SAFETY: the only requirement is NEON, which this build enables for
        // every function.
        unsafe {
            crate::dct_neon::bit_planes(coefficients)
        }
    }
    #[cfg(target_arch = "x86_64")]
    if has_avx2() {
        #[allow(unsafe_code)]
        // SAFETY: the kernel only requires AVX2, which `has_avx2` has just
        // confirmed.
        unsafe {
            return crate::dct_x86::bit_planes(coefficients);
        }
    }
    #[cfg(not(all(target_arch = "aarch64", target_feature = "neon")))]
    {
        bit_planes_portable(coefficients)
    }
}

/// [`bit_planes`] without CPU-specific code.
#[cfg(any(test, not(all(target_arch = "aarch64", target_feature = "neon"))))]
fn bit_planes_portable(coefficients: &[i16; 64]) -> BitPlanes {
    let mut planes = BitPlanes::default();
    for (k, &c) in coefficients.iter().enumerate().skip(1) {
        let magnitude = c.unsigned_abs();
        planes.bit0 |= u64::from(magnitude & 1) << k;
        planes.bit1 |= u64::from(magnitude >> 1 & 1) << k;
        planes.large |= u64::from(magnitude >= 4) << k;
        planes.negative |= u64::from(c < 0) << k;
    }
    planes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quant::{QuantTable, quality_scale};
    use crate::tables::{CHROMA_QUANT, LUMA_QUANT};

    /// The CPU-specific kernels must match the portable ones bit for bit,
    /// including on samples far outside the 8-bit range.
    #[test]
    fn kernels_match_portable_code() {
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for round in 0..4000 {
            let amplitude = [2u64, 16, 255, 4096][round % 4];
            let base = if round % 2 == 0 {
                &LUMA_QUANT
            } else {
                &CHROMA_QUANT
            };
            let quality = [1, 25, 50, 65, 85, 95, 100][round % 7];
            let table = QuantTable::new(base, quality_scale(quality));
            let mut block = [[0f32; 8]; 8];
            for v in block.as_flattened_mut() {
                *v = (next() % (amplitude * 8 + 1)) as f32 / 8.0 - amplitude as f32 / 2.0;
            }
            if round % 10 == 0 {
                // Flat blocks reach the DC limits.
                let flat = if round % 20 == 0 { -128.0 } else { 127.0 };
                block = [[flat; 8]; 8];
            }
            let mut portable_block = block;
            let (mut out, mut expected) = ([0i16; 64], [0i16; 64]);
            let mask = forward_dct_quantize(&mut block, &table.recip, &mut out);
            let portable =
                forward_dct_quantize_portable(&mut portable_block, &table.recip, &mut expected);
            assert_eq!(out, expected, "round {round}");
            assert_eq!(mask, portable, "round {round}");
            assert_eq!(bit_planes(&out), bit_planes_portable(&out), "round {round}");
            let planes = bit_planes(&out);
            assert_eq!(planes.bit0 | planes.bit1 | planes.large, mask);
        }
    }
}
