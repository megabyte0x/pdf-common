//! NEON builds of the compositing kernels in [`crate::composite`].
//!
//! Every function computes exactly what its portable counterpart computes,
//! bit for bit: the integer kernels evaluate the same `round(x / 255)`, and
//! the float kernels perform the same operations in the same order, without
//! fused multiply-adds. Tests compare the two on every mode and length.
//!
//! Loads and stores go through references to fixed-size arrays, so no
//! pointer arithmetic is needed.

use core::arch::aarch64::{
    float32x4_t, uint8x8_t, uint8x16_t, uint8x16x4_t, uint16x8_t, uint32x4_t, vaddq_f32, vaddq_u8,
    vaddq_u16, vandq_u32, vbslq_f32, vbslq_u16, vcgeq_f32, vcgtq_f32, vcleq_f32, vcleq_u8,
    vcltq_f32, vcvtnq_u32_f32, vcvtq_f32_u32, vdivq_f32, vdupq_n_f32, vdupq_n_u8, vdupq_n_u32,
    vget_low_s8, vget_low_u8, vget_low_u16, vld1q_u8, vld4q_u8, vmaxq_f32, vmaxq_u8, vmaxvq_u8,
    vminq_f32, vminq_u8, vmlal_high_u8, vmlal_u8, vmovl_high_s8, vmovl_s8, vmovl_u8, vmovl_u16,
    vmull_high_u8, vmull_u8, vmulq_f32, vmvnq_u8, vorrq_u8, vqtbl1q_u8, vraddhn_high_u16,
    vraddhn_u16, vreinterpretq_f32_u32, vreinterpretq_s8_u8, vreinterpretq_u8_u32,
    vreinterpretq_u16_s16, vreinterpretq_u32_f32, vreinterpretq_u32_u8, vrshrq_n_u16, vshlq_n_u16,
    vshrq_n_u32, vsliq_n_u32, vsqrtq_f32, vst1q_u8, vst4q_u8, vsubq_f32, vsubq_u8, vsubq_u16,
};

use crate::blend::{BlendMode, Cov};

/// A premultiplied RGBA pixel.
type Px = [u8; 4];

/// Pixels per step of the interleaved source-over loops.
const WIDE: usize = 16;
/// Pixels in one 128-bit vector.
const NARROW: usize = 4;

const INV255: f32 = 1.0 / 255.0;
const INV255_2: f32 = 1.0 / (255.0 * 255.0);

/// Copies each pixel's alpha to all its channels.
const SPREAD_ALPHA: [u8; 16] = [3, 3, 3, 3, 7, 7, 7, 7, 11, 11, 11, 11, 15, 15, 15, 15];
/// Copies each of the first four bytes to a whole pixel.
const SPREAD_COVERAGE: [u8; 16] = [0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3];

#[inline]
#[target_feature(enable = "neon")]
fn bytes(b: &[u8; 16]) -> uint8x16_t {
    // SAFETY: `b` is 16 readable bytes, and `vld1q_u8` needs no alignment.
    #[allow(unsafe_code)]
    unsafe {
        vld1q_u8(b.as_ptr())
    }
}

#[inline]
#[target_feature(enable = "neon")]
fn load(px: &[Px; NARROW]) -> uint8x16_t {
    // SAFETY: `px` is 16 readable bytes, and `vld1q_u8` needs no alignment.
    #[allow(unsafe_code)]
    unsafe {
        vld1q_u8(px.as_ptr().cast())
    }
}

#[inline]
#[target_feature(enable = "neon")]
fn store(px: &mut [Px; NARROW], v: uint8x16_t) {
    // SAFETY: `px` is 16 writable bytes, and `vst1q_u8` needs no alignment.
    #[allow(unsafe_code)]
    unsafe {
        vst1q_u8(px.as_mut_ptr().cast(), v);
    }
}

/// Loads sixteen pixels as one vector per channel.
#[inline]
#[target_feature(enable = "neon")]
fn load_planes(px: &[Px; WIDE]) -> uint8x16x4_t {
    // SAFETY: `px` is 64 readable bytes, and `vld4q_u8` needs no alignment.
    #[allow(unsafe_code)]
    unsafe {
        vld4q_u8(px.as_ptr().cast())
    }
}

#[inline]
#[target_feature(enable = "neon")]
fn store_planes(px: &mut [Px; WIDE], planes: uint8x16x4_t) {
    // SAFETY: `px` is 64 writable bytes, and `vst4q_u8` needs no alignment.
    #[allow(unsafe_code)]
    unsafe {
        vst4q_u8(px.as_mut_ptr().cast(), planes);
    }
}

/// `round(x / 255)` for `x <= 255 · 255`.
#[inline]
#[target_feature(enable = "neon")]
fn div255(x: uint16x8_t) -> uint8x8_t {
    // (x + 128 + ((x + 128) >> 8)) >> 8, as in the portable code.
    vraddhn_u16(x, vrshrq_n_u16::<8>(x))
}

/// `round(a · b / 255)` per byte.
#[inline]
#[target_feature(enable = "neon")]
fn mul_div255(a: uint8x16_t, b: uint8x16_t) -> uint8x16_t {
    let low = vmull_u8(vget_low_u8(a), vget_low_u8(b));
    let high = vmull_high_u8(a, b);
    vraddhn_high_u16(div255(low), high, vrshrq_n_u16::<8>(high))
}

/// `s + d·(1 − αs)` on four pixels.
#[inline]
#[target_feature(enable = "neon")]
fn over(s: uint8x16_t, d: uint8x16_t) -> uint8x16_t {
    let alpha = vqtbl1q_u8(s, bytes(&SPREAD_ALPHA));
    vaddq_u8(s, mul_div255(d, vmvnq_u8(alpha)))
}

/// Four coverage bytes, each spread over a pixel.
#[inline]
#[target_feature(enable = "neon")]
fn spread(cov: [u8; NARROW]) -> uint8x16_t {
    let word = vreinterpretq_u8_u32(vdupq_n_u32(u32::from_le_bytes(cov)));
    vqtbl1q_u8(word, bytes(&SPREAD_COVERAGE))
}

/// Source-over of a row; returns how many leading pixels were composited.
#[target_feature(enable = "neon")]
pub(crate) fn over_row(dst: &mut [Px], src: &[Px], cov: Cov<'_>) -> usize {
    assert_eq!(dst.len(), src.len());
    match cov {
        Cov::Const(255) => {
            let (wide, rest) = dst.as_chunks_mut::<WIDE>();
            let (wide_src, rest_src) = src.as_chunks::<WIDE>();
            for (d, s) in wide.iter_mut().zip(wide_src) {
                let (d, _) = d.as_chunks_mut::<NARROW>();
                let (s, _) = s.as_chunks::<NARROW>();
                let s: [uint8x16_t; 4] = [load(&s[0]), load(&s[1]), load(&s[2]), load(&s[3])];
                let any = vorrq_u8(vorrq_u8(s[0], s[1]), vorrq_u8(s[2], s[3]));
                // Groups are often mostly empty: leave their backdrop alone.
                if vmaxvq_u8(any) == 0 {
                    continue;
                }
                for (d, s) in d.iter_mut().zip(s) {
                    let out = over(s, load(d));
                    store(d, out);
                }
            }
            let done = wide.len() * WIDE;
            let (narrow, _) = rest.as_chunks_mut::<NARROW>();
            for (d, s) in narrow.iter_mut().zip(rest_src.as_chunks::<NARROW>().0) {
                store(d, over(load(s), load(d)));
            }
            done + narrow.len() * NARROW
        }
        Cov::Const(c) => {
            let c = vdupq_n_u8(c);
            let (narrow, _) = dst.as_chunks_mut::<NARROW>();
            for (d, s) in narrow.iter_mut().zip(src.as_chunks::<NARROW>().0) {
                store(d, over(mul_div255(load(s), c), load(d)));
            }
            narrow.len() * NARROW
        }
        Cov::Row(row) => {
            assert_eq!(dst.len(), row.len());
            let (narrow, _) = dst.as_chunks_mut::<NARROW>();
            let sources = src.as_chunks::<NARROW>().0;
            for ((d, s), c) in narrow.iter_mut().zip(sources).zip(row.as_chunks().0) {
                store(d, over(mul_div255(load(s), spread(*c)), load(d)));
            }
            narrow.len() * NARROW
        }
    }
}

/// Source-over of `src`, already scaled by coverage, over every pixel;
/// returns how many leading pixels were composited.
#[target_feature(enable = "neon")]
pub(crate) fn over_const(dst: &mut [Px], src: Px) -> usize {
    let s = load(&[src; NARROW]);
    let inverse = vdupq_n_u8(255 - src[3]);
    let (wide, rest) = dst.as_chunks_mut::<WIDE>();
    for d in wide.iter_mut() {
        for d in d.as_chunks_mut::<NARROW>().0 {
            store(d, vaddq_u8(s, mul_div255(load(d), inverse)));
        }
    }
    let (narrow, _) = rest.as_chunks_mut::<NARROW>();
    for d in narrow.iter_mut() {
        store(d, vaddq_u8(s, mul_div255(load(d), inverse)));
    }
    wide.len() * WIDE + narrow.len() * NARROW
}

/// Source-over of a solid colour through a coverage row; returns how many
/// leading pixels were composited.
#[target_feature(enable = "neon")]
pub(crate) fn over_solid_row(dst: &mut [Px], src: Px, row: &[u8]) -> usize {
    assert_eq!(dst.len(), row.len());
    let s = load(&[src; NARROW]);
    let (narrow, _) = dst.as_chunks_mut::<NARROW>();
    for (d, c) in narrow.iter_mut().zip(row.as_chunks().0) {
        store(d, over(mul_div255(s, spread(*c)), load(d)));
    }
    narrow.len() * NARROW
}

/// The source of a blended row.
#[derive(Clone, Copy)]
struct Source<'a> {
    pixels: Option<&'a [Px]>,
    solid: Px,
    cov: Cov<'a>,
}

/// Runs `step(dst, src, coverage)` over the row in blocks of `N` pixels, the
/// last one padded with transparent pixels.
#[inline]
#[target_feature(enable = "neon")]
fn blocks<const N: usize>(
    dst: &mut [Px],
    source: Source<'_>,
    step: impl Fn(&mut [Px; N], &[Px; N], &[u8; N]),
) {
    let mut src = [source.solid; N];
    let mut cov = match source.cov {
        Cov::Const(c) => [c; N],
        Cov::Row(_) => [0; N],
    };
    let (whole, tail) = dst.as_chunks_mut::<N>();
    let done = whole.len() * N;
    match (source.pixels, source.cov) {
        (Some(pixels), Cov::Const(_)) => {
            for (d, s) in whole.iter_mut().zip(pixels.as_chunks().0) {
                step(d, s, &cov);
            }
        }
        _ => {
            for (k, d) in whole.iter_mut().enumerate() {
                if let Some(pixels) = source.pixels {
                    src.copy_from_slice(&pixels[k * N..(k + 1) * N]);
                }
                if let Cov::Row(row) = source.cov {
                    cov.copy_from_slice(&row[k * N..(k + 1) * N]);
                    if cov == [0; N] {
                        continue;
                    }
                }
                step(d, &src, &cov);
            }
        }
    }
    if tail.is_empty() {
        return;
    }
    let n = tail.len();
    let mut last = [[0; 4]; N];
    last[..n].copy_from_slice(tail);
    if let Some(pixels) = source.pixels {
        src = [[0; 4]; N];
        src[..n].copy_from_slice(&pixels[done..done + n]);
    }
    if let Cov::Row(row) = source.cov {
        cov = [0; N];
        cov[..n].copy_from_slice(&row[done..done + n]);
    }
    step(&mut last, &src, &cov);
    tail.copy_from_slice(&last[..n]);
}

/// Blends a whole row with a mode other than Normal; returns its length, or
/// 0 for a mode without a kernel here.
#[target_feature(enable = "neon")]
pub(crate) fn blend_row(
    dst: &mut [Px],
    pixels: Option<&[Px]>,
    solid: Px,
    cov: Cov<'_>,
    mode: BlendMode,
) -> usize {
    assert!(pixels.is_none_or(|p| p.len() == dst.len()));
    if let Cov::Row(row) = cov {
        assert_eq!(row.len(), dst.len());
    }
    let s = Source { pixels, solid, cov };
    match mode {
        BlendMode::Normal => return 0,
        BlendMode::Multiply => blend_bytes(dst, s, |p| multiply(p)),
        BlendMode::Screen => blend_bytes(dst, s, |p| screen(p)),
        BlendMode::Overlay => blend_bytes(dst, s, |[s, sa, d, da]| hard_light([d, da, s, sa])),
        BlendMode::HardLight => blend_bytes(dst, s, |p| hard_light(p)),
        BlendMode::Darken => blend_bytes(dst, s, |p| darken(p)),
        BlendMode::Lighten => blend_bytes(dst, s, |p| lighten(p)),
        BlendMode::Difference => blend_bytes(dst, s, |p| difference(p)),
        BlendMode::Exclusion => blend_bytes(dst, s, |p| exclusion(p)),
        BlendMode::ColorDodge => blend_straight(dst, s, |cs, cb| color_dodge(cs, cb)),
        BlendMode::ColorBurn => blend_straight(dst, s, |cs, cb| color_burn(cs, cb)),
        BlendMode::SoftLight => blend_straight(dst, s, |cs, cb| soft_light(cs, cb)),
        BlendMode::Hue => blend_colors(dst, s, |b, s, k| set_lum(set_sat(s, sat(b)), lum(b), k)),
        BlendMode::Saturation => {
            blend_colors(dst, s, |b, s, k| set_lum(set_sat(b, sat(s)), lum(b), k));
        }
        BlendMode::Color => blend_colors(dst, s, |b, s, k| set_lum(s, lum(b), k)),
        BlendMode::Luminosity => blend_colors(dst, s, |b, s, k| set_lum(b, lum(s), k)),
    }
    dst.len()
}

/// One channel of sixteen pixels, with alpha: `[s, αs, d, αd]`.
type Plane = [uint8x16_t; 4];

/// Blends with an integer mode: `op` gives a colour plane of the result.
#[inline]
#[target_feature(enable = "neon")]
fn blend_bytes(dst: &mut [Px], source: Source<'_>, op: impl Fn(Plane) -> uint8x16_t) {
    let scaled = !matches!(source.cov, Cov::Const(255));
    blocks::<WIDE>(dst, source, |dst, src, cov| {
        let uint8x16x4_t(s0, s1, s2, mut sa) = load_planes(src);
        let uint8x16x4_t(d0, d1, d2, da) = load_planes(dst);
        // Clamp colour to alpha so malformed pixels cannot overflow.
        let mut s = [vminq_u8(s0, sa), vminq_u8(s1, sa), vminq_u8(s2, sa)];
        let d = [vminq_u8(d0, da), vminq_u8(d1, da), vminq_u8(d2, da)];
        if scaled {
            let c = bytes(cov);
            s = [
                mul_div255(s[0], c),
                mul_div255(s[1], c),
                mul_div255(s[2], c),
            ];
            sa = mul_div255(sa, c);
        }
        // Every mode here composites alpha as the union αs + αd − αs·αd.
        let alpha = vsubq_u8(vaddq_u8(sa, da), mul_div255(sa, da));
        let out = uint8x16x4_t(
            op([s[0], sa, d[0], da]),
            op([s[1], sa, d[1], da]),
            op([s[2], sa, d[2], da]),
            alpha,
        );
        store_planes(dst, out);
    });
}

/// `round((x · 255 − ...) / 255)`: narrows the two halves of a plane.
#[inline]
#[target_feature(enable = "neon")]
fn div255_pair(low: uint16x8_t, high: uint16x8_t) -> uint8x16_t {
    vraddhn_high_u16(div255(low), high, vrshrq_n_u16::<8>(high))
}

/// `s(255 − αd) + d(255 − αs)` for the two halves of a plane.
#[inline]
#[target_feature(enable = "neon")]
fn uncovered([s, sa, d, da]: Plane) -> (uint16x8_t, uint16x8_t) {
    let (nsa, nda) = (vmvnq_u8(sa), vmvnq_u8(da));
    let low = vmull_u8(vget_low_u8(s), vget_low_u8(nda));
    let high = vmull_high_u8(s, nda);
    (
        vmlal_u8(low, vget_low_u8(d), vget_low_u8(nsa)),
        vmlal_high_u8(high, d, nsa),
    )
}

/// `s(255 − αd) + d(255 − αs) + s·d`, at most 255 · 255.
#[inline]
#[target_feature(enable = "neon")]
fn multiply(p: Plane) -> uint8x16_t {
    let [s, _, d, _] = p;
    let (low, high) = uncovered(p);
    div255_pair(
        vmlal_u8(low, vget_low_u8(s), vget_low_u8(d)),
        vmlal_high_u8(high, s, d),
    )
}

/// See `hard_light_u16` in the portable code: each branch's term is at most
/// `αs·αd`, so the sum stays within 255 · 255.
#[inline]
#[target_feature(enable = "neon")]
fn hard_light(p: Plane) -> uint8x16_t {
    let [s, sa, d, da] = p;
    let (rest_s, rest_d) = (vsubq_u8(sa, s), vsubq_u8(da, d));
    // 2s <= αs, without leaving eight bits.
    let is_low = vcleq_u8(s, rest_s);
    let (low, high) = uncovered(p);
    let term = |product: uint16x8_t, alphas: uint16x8_t, rest: uint16x8_t, mask: uint16x8_t| {
        vbslq_u16(
            mask,
            vshlq_n_u16::<1>(product),
            vsubq_u16(alphas, vshlq_n_u16::<1>(rest)),
        )
    };
    let mask = vreinterpretq_s8_u8(is_low);
    let low_term = term(
        vmull_u8(vget_low_u8(s), vget_low_u8(d)),
        vmull_u8(vget_low_u8(sa), vget_low_u8(da)),
        vmull_u8(vget_low_u8(rest_s), vget_low_u8(rest_d)),
        vreinterpretq_u16_s16(vmovl_s8(vget_low_s8(mask))),
    );
    let high_term = term(
        vmull_high_u8(s, d),
        vmull_high_u8(sa, da),
        vmull_high_u8(rest_s, rest_d),
        vreinterpretq_u16_s16(vmovl_high_s8(mask)),
    );
    div255_pair(vaddq_u16(low, low_term), vaddq_u16(high, high_term))
}

#[inline]
#[target_feature(enable = "neon")]
fn screen([s, _, d, _]: Plane) -> uint8x16_t {
    vsubq_u8(vaddq_u8(s, d), mul_div255(s, d))
}

#[inline]
#[target_feature(enable = "neon")]
fn exclusion([s, _, d, _]: Plane) -> uint8x16_t {
    let m = mul_div255(s, d);
    vsubq_u8(vaddq_u8(s, d), vaddq_u8(m, m))
}

/// `round(min(s·αd, d·αs) / 255)`.
#[inline]
#[target_feature(enable = "neon")]
fn least([s, sa, d, da]: Plane) -> uint8x16_t {
    // Division by 255 with rounding is monotonic, so it can come first.
    vminq_u8(mul_div255(s, da), mul_div255(d, sa))
}

#[inline]
#[target_feature(enable = "neon")]
fn darken([s, sa, d, da]: Plane) -> uint8x16_t {
    let most = vmaxq_u8(mul_div255(s, da), mul_div255(d, sa));
    vsubq_u8(vaddq_u8(s, d), most)
}

#[inline]
#[target_feature(enable = "neon")]
fn lighten(p: Plane) -> uint8x16_t {
    vsubq_u8(vaddq_u8(p[0], p[2]), least(p))
}

#[inline]
#[target_feature(enable = "neon")]
fn difference(p: Plane) -> uint8x16_t {
    let m = least(p);
    vsubq_u8(vaddq_u8(p[0], p[2]), vaddq_u8(m, m))
}

/// Four pixels as floats, one vector per channel.
type Planes = [float32x4_t; 4];

/// Splits four packed pixels into channels, scaling each by `k`.
#[inline]
#[target_feature(enable = "neon")]
fn to_floats(px: uint8x16_t, k: float32x4_t) -> Planes {
    let v = vreinterpretq_u32_u8(px);
    let low = vdupq_n_u32(0xff);
    [
        vmulq_f32(vcvtq_f32_u32(vandq_u32(v, low)), k),
        vmulq_f32(vcvtq_f32_u32(vandq_u32(vshrq_n_u32::<8>(v), low)), k),
        vmulq_f32(vcvtq_f32_u32(vandq_u32(vshrq_n_u32::<16>(v), low)), k),
        vmulq_f32(vcvtq_f32_u32(vshrq_n_u32::<24>(v)), k),
    ]
}

/// Rounds and packs four pixels, clamping colour to alpha. `vcvtnq` rounds
/// to nearest even and turns negative values into 0.
#[inline]
#[target_feature(enable = "neon")]
fn to_bytes(c: Planes) -> uint8x16_t {
    let scale = vdupq_n_f32(255.0);
    let a = vminq_f32(vmulq_f32(c[3], scale), scale);
    let q = |v: float32x4_t| vcvtnq_u32_f32(vminq_f32(vmulq_f32(v, scale), a));
    // Each insert keeps the low byte of its first operand.
    let ba = vsliq_n_u32::<8>(q(c[2]), vcvtnq_u32_f32(a));
    let gba = vsliq_n_u32::<8>(q(c[1]), ba);
    vreinterpretq_u8_u32(vsliq_n_u32::<8>(q(c[0]), gba))
}

/// Blends in floats: `term(s, d, αs·αd)` gives `αs·αd·B` for the three
/// colour channels, and the rest of the compositing formula is added here.
#[inline]
#[target_feature(enable = "neon")]
fn blend_floats(
    dst: &mut [Px],
    source: Source<'_>,
    term: impl Fn(&Planes, &Planes, float32x4_t) -> [float32x4_t; 3],
) {
    let (one, inv255) = (vdupq_n_f32(1.0), vdupq_n_f32(INV255));
    blocks::<NARROW>(dst, source, |dst, src, cov| {
        let cov = vdupq_n_u32(u32::from_le_bytes(*cov));
        let cov = vmovl_u16(vget_low_u16(vmovl_u8(vget_low_u8(vreinterpretq_u8_u32(
            cov,
        )))));
        let k = vmulq_f32(vcvtq_f32_u32(cov), vdupq_n_f32(INV255_2));
        let s = to_floats(load(src), k);
        let d = to_floats(load(dst), inv255);
        let (sa, da) = (s[3], d[3]);
        let both = vmulq_f32(sa, da);
        let t = term(&s, &d, both);
        let (nsa, nda) = (vsubq_f32(one, sa), vsubq_f32(one, da));
        let mix = |k: usize| {
            let outside = vaddq_f32(vmulq_f32(s[k], nda), vmulq_f32(d[k], nsa));
            vaddq_f32(outside, t[k])
        };
        let alpha = vsubq_f32(vaddq_f32(sa, da), both);
        store(dst, to_bytes([mix(0), mix(1), mix(2), alpha]));
    });
}

/// Blends with a separable mode defined on straight colour, `blend(cs, cb)`.
#[inline]
#[target_feature(enable = "neon")]
fn blend_straight(
    dst: &mut [Px],
    source: Source<'_>,
    blend: impl Fn(float32x4_t, float32x4_t) -> float32x4_t,
) {
    blend_floats(dst, source, |s, d, both| {
        let (isa, ida) = (recip(s[3]), recip(d[3]));
        let t = |k: usize| vmulq_f32(both, blend(vmulq_f32(s[k], isa), vmulq_f32(d[k], ida)));
        [t(0), t(1), t(2)]
    });
}

/// Blends with a non-separable mode: `blend(D, S, k)` gets backdrop and
/// source scaled by `k = αs·αd`, as in the portable code.
#[inline]
#[target_feature(enable = "neon")]
fn blend_colors(dst: &mut [Px], source: Source<'_>, blend: impl Fn(Rgb, Rgb, float32x4_t) -> Rgb) {
    blend_floats(dst, source, |s, d, both| {
        let (sa, da) = (s[3], d[3]);
        let src = [
            vmulq_f32(s[0], da),
            vmulq_f32(s[1], da),
            vmulq_f32(s[2], da),
        ];
        let back = [
            vmulq_f32(d[0], sa),
            vmulq_f32(d[1], sa),
            vmulq_f32(d[2], sa),
        ];
        blend(back, src, both)
    });
}

/// `v` where `mask` is set and 0 elsewhere.
#[inline]
#[target_feature(enable = "neon")]
fn keep(mask: uint32x4_t, v: float32x4_t) -> float32x4_t {
    vreinterpretq_f32_u32(vandq_u32(mask, vreinterpretq_u32_f32(v)))
}

/// Reciprocal that is 0 for a zero (or negative) value.
#[inline]
#[target_feature(enable = "neon")]
fn recip(a: float32x4_t) -> float32x4_t {
    let positive = vcgtq_f32(a, vdupq_n_f32(0.0));
    keep(positive, vdivq_f32(vdupq_n_f32(1.0), a))
}

#[inline]
#[target_feature(enable = "neon")]
fn color_dodge(cs: float32x4_t, cb: float32x4_t) -> float32x4_t {
    let (zero, one) = (vdupq_n_f32(0.0), vdupq_n_f32(1.0));
    let denom = vsubq_f32(one, cs);
    let ratio = vminq_f32(vmulq_f32(cb, recip(denom)), one);
    let lit = vbslq_f32(vcleq_f32(denom, zero), one, ratio);
    keep(vcgtq_f32(cb, zero), lit)
}

#[inline]
#[target_feature(enable = "neon")]
fn color_burn(cs: float32x4_t, cb: float32x4_t) -> float32x4_t {
    let (zero, one) = (vdupq_n_f32(0.0), vdupq_n_f32(1.0));
    let ratio = vminq_f32(vmulq_f32(vsubq_f32(one, cb), recip(cs)), one);
    let dark = keep(vcgtq_f32(cs, zero), vsubq_f32(one, ratio));
    vbslq_f32(vcgeq_f32(cb, one), one, dark)
}

#[inline]
#[target_feature(enable = "neon")]
fn soft_light(cs: float32x4_t, cb: float32x4_t) -> float32x4_t {
    let one = vdupq_n_f32(1.0);
    let twice = vaddq_f32(cs, cs);
    let poly = vsubq_f32(vmulq_f32(vdupq_n_f32(16.0), cb), vdupq_n_f32(12.0));
    let poly = vaddq_f32(vmulq_f32(poly, cb), vdupq_n_f32(4.0));
    let poly = vmulq_f32(poly, cb);
    let dd = vbslq_f32(
        vcleq_f32(cb, vdupq_n_f32(0.25)),
        poly,
        vsqrtq_f32(vmaxq_f32(cb, vdupq_n_f32(0.0))),
    );
    // cb − (1 − 2cs)·cb·(1 − cb), multiplied left to right.
    let low = vmulq_f32(vmulq_f32(vsubq_f32(one, twice), cb), vsubq_f32(one, cb));
    let low = vsubq_f32(cb, low);
    let high = vmulq_f32(vsubq_f32(twice, one), vsubq_f32(dd, cb));
    let high = vaddq_f32(cb, high);
    vbslq_f32(vcleq_f32(cs, vdupq_n_f32(0.5)), low, high)
}

/// The colour channels of four pixels.
type Rgb = [float32x4_t; 3];

#[inline]
#[target_feature(enable = "neon")]
fn lum(c: Rgb) -> float32x4_t {
    let rg = vaddq_f32(
        vmulq_f32(vdupq_n_f32(0.3), c[0]),
        vmulq_f32(vdupq_n_f32(0.59), c[1]),
    );
    vaddq_f32(rg, vmulq_f32(vdupq_n_f32(0.11), c[2]))
}

#[inline]
#[target_feature(enable = "neon")]
fn least_channel(c: Rgb) -> float32x4_t {
    vminq_f32(vminq_f32(c[0], c[1]), c[2])
}

#[inline]
#[target_feature(enable = "neon")]
fn greatest_channel(c: Rgb) -> float32x4_t {
    vmaxq_f32(vmaxq_f32(c[0], c[1]), c[2])
}

#[inline]
#[target_feature(enable = "neon")]
fn sat(c: Rgb) -> float32x4_t {
    vsubq_f32(greatest_channel(c), least_channel(c))
}

#[inline]
#[target_feature(enable = "neon")]
fn set_sat(c: Rgb, s: float32x4_t) -> Rgb {
    let min = least_channel(c);
    let range = vsubq_f32(greatest_channel(c), min);
    let k = keep(vcgtq_f32(range, vdupq_n_f32(0.0)), vdivq_f32(s, range));
    let scale = |v: float32x4_t| vmulq_f32(vsubq_f32(v, min), k);
    [scale(c[0]), scale(c[1]), scale(c[2])]
}

/// `SetLum` with `ClipColor`; see the portable version.
#[inline]
#[target_feature(enable = "neon")]
fn set_lum(c: Rgb, l: float32x4_t, k: float32x4_t) -> Rgb {
    let (one, eps) = (vdupq_n_f32(1.0), vdupq_n_f32(1e-12));
    let delta = vsubq_f32(l, lum(c));
    let c = [
        vaddq_f32(c[0], delta),
        vaddq_f32(c[1], delta),
        vaddq_f32(c[2], delta),
    ];
    let l = lum(c);
    let (n, x) = (least_channel(c), greatest_channel(c));
    let (below, above) = (vsubq_f32(l, n), vsubq_f32(x, l));
    let is_low = vandq_u32(vcltq_f32(n, vdupq_n_f32(0.0)), vcgtq_f32(below, eps));
    let is_high = vandq_u32(vcgtq_f32(x, k), vcgtq_f32(above, eps));
    let low_k = vbslq_f32(is_low, vdivq_f32(l, below), one);
    let high_k = vbslq_f32(is_high, vdivq_f32(vsubq_f32(k, l), above), one);
    let clip = |v: float32x4_t| {
        let v = vaddq_f32(l, vmulq_f32(vsubq_f32(v, l), low_k));
        vaddq_f32(l, vmulq_f32(vsubq_f32(v, l), high_k))
    };
    [clip(c[0]), clip(c[1]), clip(c[2])]
}
