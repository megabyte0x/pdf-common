//! Fast row compositing kernels.
//!
//! Source-over works on whole pixels packed in a `u32`, two 8-bit channels
//! per 16-bit lane, with an exact `round(x / 255)`. The other blend modes
//! load blocks of [`LANES`] pixels into structure-of-arrays floats so the
//! compiler can vectorise them, and evaluate the formulas of
//! [`crate::blend`] without branches.
//!
//! Builds for `AArch64` with NEON run the kernels of `crate::neon` first; they
//! give the same bytes and report how many leading pixels they finished, and
//! the portable code does the rest.

use crate::blend::{BlendMode, Cov};

/// Calls a kernel of [`crate::neon`] or, on x86-64 CPUs with AVX2, of
/// [`crate::x86`]; gives the number of leading pixels it finished, or 0
/// where neither applies.
macro_rules! vector_prefix {
    ($kernel:ident($($arg:expr),* $(,)?)) => {{
        #[cfg(all(
            target_arch = "aarch64",
            target_feature = "neon",
            target_endian = "little"
        ))]
        #[allow(unsafe_code)]
        // SAFETY: the kernels only need NEON, which this build requires of
        // every CPU it runs on.
        let done = unsafe { crate::neon::$kernel($($arg),*) };
        #[cfg(target_arch = "x86_64")]
        let done = if std::is_x86_feature_detected!("avx2") {
            #[allow(unsafe_code)]
            // SAFETY: the kernels only need AVX2, checked just above.
            unsafe { crate::x86::$kernel($($arg),*) }
        } else {
            0usize
        };
        #[cfg(not(any(
            target_arch = "x86_64",
            all(target_arch = "aarch64", target_feature = "neon", target_endian = "little")
        )))]
        let done = {
            let _ = ($(&$arg),*);
            0usize
        };
        done
    }};
}

/// Rows shorter than this skip the source-over vector kernels: the x86
/// ones work in whole blocks of eight pixels, and a call into them costs
/// more than a short row.
#[cfg(target_arch = "x86_64")]
const VECTOR_MIN: usize = 8;

/// Whether a row of `len` pixels is too short for the source-over vector
/// kernels.
#[cfg(target_arch = "x86_64")]
#[inline]
const fn below_vector_min(len: usize) -> bool {
    len < VECTOR_MIN
}

/// Other targets have no minimum row length for the vector kernels.
#[cfg(not(target_arch = "x86_64"))]
#[inline]
const fn below_vector_min(_len: usize) -> bool {
    false
}

/// Pixels per float block.
const LANES: usize = 32;
/// Pixels per block for what is left of a row after whole [`LANES`]
/// blocks.
const NARROW: usize = 8;
const INV255: f32 = 1.0 / 255.0;
const INV255_2: f32 = 1.0 / (255.0 * 255.0);

/// `round(c · k / 255)` for each channel of a packed pixel, `k <= 255`.
#[inline]
fn mul_div255(p: u32, k: u32) -> u32 {
    let rb = (p & 0x00ff_00ff) * k + 0x0080_0080;
    let rb = ((rb + ((rb >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff;
    let ag = ((p >> 8) & 0x00ff_00ff) * k + 0x0080_0080;
    let ag = (ag + ((ag >> 8) & 0x00ff_00ff)) & 0xff00_ff00;
    rb | ag
}

#[inline]
fn pack(p: [u8; 4]) -> u32 {
    u32::from_le_bytes(p)
}

#[inline]
fn unpack(p: u32) -> [u8; 4] {
    p.to_le_bytes()
}

/// `s + d·(1 − αs)` on packed premultiplied pixels.
#[inline]
fn over(s: u32, d: u32) -> u32 {
    s + mul_div255(d, 255 - (s >> 24))
}

/// Source-over of a solid premultiplied colour.
#[inline]
pub(crate) fn over_solid(dst: &mut [[u8; 4]], src: [u8; 4], cov: Cov<'_>) {
    let done = match cov {
        Cov::Const(c) => {
            let s = unpack(mul_div255(pack(src), u32::from(c)));
            if s[3] == 255 {
                dst.fill(s);
                return;
            }
            if s == [0; 4] {
                return;
            }
            if below_vector_min(dst.len()) {
                0
            } else {
                vector_prefix!(over_const(dst, s))
            }
        }
        Cov::Row(_) if below_vector_min(dst.len()) => 0,
        Cov::Row(row) => vector_prefix!(over_solid_row(dst, src, row)),
    };
    over_solid_portable(&mut dst[done..], src, cov.skip(done));
}

/// [`over_solid`] one pixel at a time.
fn over_solid_portable(dst: &mut [[u8; 4]], src: [u8; 4], cov: Cov<'_>) {
    let s = pack(src);
    match cov {
        Cov::Const(c) => {
            let s = if c == 255 {
                s
            } else {
                mul_div255(s, u32::from(c))
            };
            if s >> 24 == 255 {
                dst.fill(unpack(s));
            } else if s != 0 {
                let inv = 255 - (s >> 24);
                for d in dst {
                    *d = unpack(s + mul_div255(pack(*d), inv));
                }
            }
        }
        Cov::Row(row) => {
            // One scaled colour per coverage value would need a table;
            // full and empty coverage are the common cases.
            for (d, &c) in dst.iter_mut().zip(row) {
                match c {
                    0 => {}
                    255 => *d = unpack(over(s, pack(*d))),
                    _ => *d = unpack(over(mul_div255(s, u32::from(c)), pack(*d))),
                }
            }
        }
    }
}

/// Source-over of a row of premultiplied pixels.
pub(crate) fn over_row(dst: &mut [[u8; 4]], src: &[[u8; 4]], cov: Cov<'_>) {
    let done = if below_vector_min(dst.len()) {
        0
    } else {
        vector_prefix!(over_row(dst, src, cov))
    };
    over_row_portable(&mut dst[done..], &src[done..], cov.skip(done));
}

/// [`over_row`] one pixel at a time.
fn over_row_portable(dst: &mut [[u8; 4]], src: &[[u8; 4]], cov: Cov<'_>) {
    match cov {
        Cov::Const(255) => {
            for (d, s) in dst.iter_mut().zip(src) {
                let s = pack(*s);
                let a = s >> 24;
                if a == 255 {
                    *d = unpack(s);
                } else if a != 0 {
                    *d = unpack(over(s, pack(*d)));
                }
            }
        }
        Cov::Const(c) => {
            let c = u32::from(c);
            for (d, s) in dst.iter_mut().zip(src) {
                *d = unpack(over(mul_div255(pack(*s), c), pack(*d)));
            }
        }
        Cov::Row(row) => {
            for ((d, s), &c) in dst.iter_mut().zip(src).zip(row) {
                if c != 0 {
                    let s = if c == 255 {
                        pack(*s)
                    } else {
                        mul_div255(pack(*s), u32::from(c))
                    };
                    *d = unpack(over(s, pack(*d)));
                }
            }
        }
    }
}

/// A block of pixels as premultiplied floats, one array per channel.
struct Block<const N: usize> {
    c: [[f32; N]; 4],
}

impl<const N: usize> Block<N> {
    fn zero() -> Self {
        Self { c: [[0.0; N]; 4] }
    }

    /// Loads source pixels scaled by coverage.
    #[inline]
    fn load_src(&mut self, src: Option<&[[u8; 4]]>, solid: [u8; 4], cov: Cov<'_>, n: usize) {
        let mut k = [0.0f32; N];
        match cov {
            Cov::Const(c) => k[..n].fill(f32::from(c) * INV255_2),
            Cov::Row(r) => {
                for (k, &c) in k.iter_mut().zip(&r[..n]) {
                    *k = f32::from(c) * INV255_2;
                }
            }
        }
        let mut px = [0u32; N];
        match src {
            Some(src) => {
                for (p, s) in px.iter_mut().zip(&src[..n]) {
                    *p = u32::from_le_bytes(*s);
                }
            }
            None => px[..n].fill(u32::from_le_bytes(solid)),
        }
        self.unpack_scaled(&px, &k);
    }

    #[inline]
    fn load_dst(&mut self, dst: &[[u8; 4]]) {
        let mut px = [0u32; N];
        for (p, d) in px.iter_mut().zip(dst) {
            *p = u32::from_le_bytes(*d);
        }
        self.unpack_scaled(&px, &[INV255; N]);
    }

    /// Splits packed pixels into channel planes, scaling each by `k`.
    #[inline]
    fn unpack_scaled(&mut self, px: &[u32; N], k: &[f32; N]) {
        let [c0, c1, c2, c3] = &mut self.c;
        for i in 0..N {
            let p = px[i];
            c0[i] = (p & 0xff) as f32 * k[i];
            c1[i] = ((p >> 8) & 0xff) as f32 * k[i];
            c2[i] = ((p >> 16) & 0xff) as f32 * k[i];
            c3[i] = (p >> 24) as f32 * k[i];
        }
    }

    #[inline]
    fn store(&self, dst: &mut [[u8; 4]]) {
        // Adding 1.5·2²³ rounds a float in [0, 2²²) to an integer held in
        // the low mantissa bits: a branch-free, vectorisable conversion.
        const MAGIC: f32 = 12_582_912.0;
        let mut px = [0u32; N];
        let [c0, c1, c2, c3] = &self.c;
        for i in 0..N {
            let a = (c3[i] * 255.0).clamp(0.0, 255.0);
            let q = |v: f32| (v * 255.0).max(0.0).min(a) + MAGIC;
            let r = q(c0[i]).to_bits() & 0xff;
            let g = q(c1[i]).to_bits() & 0xff;
            let b = q(c2[i]).to_bits() & 0xff;
            let a = (a + MAGIC).to_bits() & 0xff;
            px[i] = r | g << 8 | b << 16 | a << 24;
        }
        for (d, p) in dst.iter_mut().zip(&px) {
            *d = p.to_le_bytes();
        }
    }
}

/// Blends a row with a mode other than Normal.
pub(crate) fn blend_row_soa(
    dst: &mut [[u8; 4]],
    src: Option<&[[u8; 4]]>,
    solid: [u8; 4],
    cov: Cov<'_>,
    mode: BlendMode,
) {
    let done = vector_prefix!(blend_row(dst, src, solid, cov, mode));
    if done < dst.len() {
        let src = src.map(|s| &s[done..]);
        blend_row_portable(&mut dst[done..], src, solid, cov.skip(done), mode);
    }
}

/// [`blend_row_generic`] (the vector kernels' reference in tests).
fn blend_row_portable(
    dst: &mut [[u8; 4]],
    src: Option<&[[u8; 4]]>,
    solid: [u8; 4],
    cov: Cov<'_>,
    mode: BlendMode,
) {
    blend_row_generic(dst, src, solid, cov, mode);
}

/// [`blend_row_portable`] for the tests of other kernels.
#[cfg(all(test, target_arch = "x86_64"))]
pub(crate) fn blend_row_portable_for_tests(
    dst: &mut [[u8; 4]],
    src: Option<&[[u8; 4]]>,
    cov: Cov<'_>,
    mode: BlendMode,
) {
    blend_row_portable(dst, src, [0; 4], cov, mode);
}

/// [`blend_row_soa`] with the block kernels of this module.
#[inline]
fn blend_row_generic(
    dst: &mut [[u8; 4]],
    src: Option<&[[u8; 4]]>,
    solid: [u8; 4],
    cov: Cov<'_>,
    mode: BlendMode,
) {
    // Whole blocks, then the rest in narrow blocks: every lane is computed
    // on its own, so the block width changes no byte, and a short row (the
    // one-pixel edge spans of a rectangle) does not pay for a wide block.
    let full = dst.len() / LANES * LANES;
    let (head, tail) = dst.split_at_mut(full);
    let (head_src, tail_src) = match src {
        Some(s) => (Some(&s[..full]), Some(&s[full..])),
        None => (None, None),
    };
    blend_blocks::<LANES>(head, head_src, solid, cov, mode);
    blend_blocks::<NARROW>(tail, tail_src, solid, cov.skip(full), mode);
}

/// [`blend_row_generic`] in blocks of `N` pixels.
fn blend_blocks<const N: usize>(
    dst: &mut [[u8; 4]],
    src: Option<&[[u8; 4]]>,
    solid: [u8; 4],
    cov: Cov<'_>,
    mode: BlendMode,
) {
    let mut s = Block::<N>::zero();
    let mut d = Block::<N>::zero();
    let mut start = 0usize;
    while start < dst.len() {
        let n = (dst.len() - start).min(N);
        let chunk_cov = match cov {
            Cov::Const(c) => Cov::Const(c),
            Cov::Row(r) => Cov::Row(&r[start..start + n]),
        };
        if let Cov::Row(r) = chunk_cov
            && r.iter().all(|&c| c == 0)
        {
            start += n;
            continue;
        }
        let chunk_src = src.map(|s| &s[start..start + n]);
        let out = &mut dst[start..start + n];
        if let Some(op) = IntOp::for_mode(mode) {
            blend_block_int::<N>(out, chunk_src, solid, chunk_cov, op);
        } else {
            s.load_src(chunk_src, solid, chunk_cov, n);
            d.load_dst(out);
            blend_block(&s, &mut d, mode);
            d.store(out);
        }
        start += n;
    }
}

/// Separable modes whose premultiplied result has an exact 8-bit integer
/// form, `s + d − (sum of products)/255`, with every intermediate below 2¹⁶.
#[derive(Clone, Copy)]
enum IntOp {
    Multiply,
    Overlay,
    HardLight,
    Screen,
    Darken,
    Lighten,
    Difference,
    Exclusion,
}

impl IntOp {
    fn for_mode(mode: BlendMode) -> Option<Self> {
        Some(match mode {
            BlendMode::Multiply => Self::Multiply,
            BlendMode::Overlay => Self::Overlay,
            BlendMode::HardLight => Self::HardLight,
            BlendMode::Screen => Self::Screen,
            BlendMode::Darken => Self::Darken,
            BlendMode::Lighten => Self::Lighten,
            BlendMode::Difference => Self::Difference,
            BlendMode::Exclusion => Self::Exclusion,
            _ => return None,
        })
    }
}

/// `round(x / 255)` for `x ≤ 65025`, in 16-bit lanes.
#[inline]
fn div255_u16(x: u16) -> u16 {
    let x = x.wrapping_add(128);
    x.wrapping_add(x >> 8) >> 8
}

/// Integer planes of up to `N` pixels.
struct Planes<const N: usize> {
    c: [[u16; N]; 4],
}

impl<const N: usize> Planes<N> {
    #[inline]
    fn load(px: &[u32; N]) -> Self {
        let mut c = [[0u16; N]; 4];
        let [c0, c1, c2, c3] = &mut c;
        for i in 0..N {
            let p = px[i];
            let a = (p >> 24) as u16;
            // Clamp colour to alpha so malformed pixels cannot overflow.
            c0[i] = ((p & 0xff) as u16).min(a);
            c1[i] = (((p >> 8) & 0xff) as u16).min(a);
            c2[i] = (((p >> 16) & 0xff) as u16).min(a);
            c3[i] = a;
        }
        Self { c }
    }
}

/// One block of an integer separable blend.
#[inline]
fn blend_block_int<const N: usize>(
    dst: &mut [[u8; 4]],
    src: Option<&[[u8; 4]]>,
    solid: [u8; 4],
    cov: Cov<'_>,
    op: IntOp,
) {
    let s = load_src_planes(dst.len(), src, solid, cov);
    let mut px = [0u32; N];
    for (p, d) in px.iter_mut().zip(dst.iter()) {
        *p = u32::from_le_bytes(*d);
    }
    let mut d = Planes::load(&px);
    let (sa, da) = (s.c[3], d.c[3]);
    apply_int_op(op, &s, &sa, &mut d, &da);
    // Every mode here composites alpha as the union αs + αd − αs·αd.
    for i in 0..N {
        d.c[3][i] = sa[i]
            .wrapping_add(da[i])
            .wrapping_sub(div255_u16(sa[i].wrapping_mul(da[i])));
    }
    for (i, out) in dst.iter_mut().enumerate() {
        let c = |ch: usize| u32::from(d.c[ch][i] as u8);
        *out = (c(0) | c(1) << 8 | c(2) << 16 | c(3) << 24).to_le_bytes();
    }
}

/// The source block of `n` pixels as 16-bit planes, scaled by coverage.
#[allow(
    clippy::inline_always,
    reason = "measured: the blend loop slows when not inlined"
)]
#[inline(always)]
fn load_src_planes<const N: usize>(
    n: usize,
    src: Option<&[[u8; 4]]>,
    solid: [u8; 4],
    cov: Cov<'_>,
) -> Planes<N> {
    let mut px = [0u32; N];
    match src {
        Some(src) => {
            for (p, s) in px.iter_mut().zip(src) {
                *p = u32::from_le_bytes(*s);
            }
        }
        None => px[..n].fill(u32::from_le_bytes(solid)),
    }
    let mut s = Planes::load(&px);
    let mut k = [255u16; N];
    match cov {
        Cov::Const(255) => {}
        Cov::Const(c) => k.fill(u16::from(c)),
        Cov::Row(r) => {
            for (k, &c) in k.iter_mut().zip(r) {
                *k = u16::from(c);
            }
        }
    }
    for ch in &mut s.c {
        for i in 0..N {
            ch[i] = div255_u16(ch[i].wrapping_mul(k[i]));
        }
    }
    s
}

/// Blends the colour planes of `d` with those of `s` (alpha is left to
/// the caller).
#[allow(
    clippy::inline_always,
    reason = "measured: the blend loop slows when not inlined"
)]
#[inline(always)]
fn apply_int_op<const N: usize>(
    op: IntOp,
    s: &Planes<N>,
    sa: &[u16; N],
    d: &mut Planes<N>,
    da: &[u16; N],
) {
    match op {
        // s(255 − αd) + d(255 − αs) + s·d ≤ 255·255.
        IntOp::Multiply => int_planes(s, sa, d, da, |s, sa, d, da| {
            div255_u16(
                s.wrapping_mul(255 - da)
                    .wrapping_add(d.wrapping_mul(255 - sa))
                    .wrapping_add(s.wrapping_mul(d)),
            )
        }),
        IntOp::Overlay => int_planes(s, sa, d, da, |s, sa, d, da| hard_light_u16(d, da, s, sa)),
        IntOp::HardLight => int_planes(s, sa, d, da, hard_light_u16),
        IntOp::Screen => int_planes(s, sa, d, da, |s, _, d, _| {
            s.wrapping_add(d)
                .wrapping_sub(div255_u16(s.wrapping_mul(d)))
        }),
        IntOp::Darken => int_planes(s, sa, d, da, |s, sa, d, da| {
            s.wrapping_add(d)
                .wrapping_sub(div255_u16(s.wrapping_mul(da).max(d.wrapping_mul(sa))))
        }),
        IntOp::Lighten => int_planes(s, sa, d, da, |s, sa, d, da| {
            s.wrapping_add(d)
                .wrapping_sub(div255_u16(s.wrapping_mul(da).min(d.wrapping_mul(sa))))
        }),
        IntOp::Difference => int_planes(s, sa, d, da, |s, sa, d, da| {
            let m = div255_u16(s.wrapping_mul(da).min(d.wrapping_mul(sa)));
            s.wrapping_add(d).wrapping_sub(m.wrapping_mul(2))
        }),
        IntOp::Exclusion => int_planes(s, sa, d, da, |s, _, d, _| {
            s.wrapping_add(d)
                .wrapping_sub(div255_u16(s.wrapping_mul(d)).wrapping_mul(2))
        }),
    }
}

/// Premultiplied hard light, `[s(255 − αd) + d(255 − αs) + term] / 255`
/// with the term `2·s·d` or `αs·αd − 2(αd − d)(αs − s)`; each branch's
/// term is at most `αs·αd`, so the sum stays within 255·255.
#[inline]
fn hard_light_u16(s: u16, sa: u16, d: u16, da: u16) -> u16 {
    let low = s.wrapping_mul(d).wrapping_mul(2);
    let high = sa.wrapping_mul(da).wrapping_sub(
        da.wrapping_sub(d)
            .wrapping_mul(sa.wrapping_sub(s))
            .wrapping_mul(2),
    );
    let term = if 2 * s <= sa { low } else { high };
    div255_u16(
        s.wrapping_mul(255 - da)
            .wrapping_add(d.wrapping_mul(255 - sa))
            .wrapping_add(term),
    )
}

/// Applies `f(s, αs, d, αd)` to the three colour planes.
#[inline]
fn int_planes<const N: usize>(
    s: &Planes<N>,
    sa: &[u16; N],
    d: &mut Planes<N>,
    da: &[u16; N],
    f: impl Fn(u16, u16, u16, u16) -> u16,
) {
    for ch in 0..3 {
        let (sc, dc) = (&s.c[ch], &mut d.c[ch]);
        for i in 0..N {
            dc[i] = f(sc[i], sa[i], dc[i], da[i]);
        }
    }
}

#[inline]
fn blend_block<const N: usize>(s: &Block<N>, d: &mut Block<N>, mode: BlendMode) {
    match mode {
        BlendMode::Normal => separable(s, d, |s, _, _, da| s * da),
        BlendMode::Multiply => separable(s, d, |s, _, d, _| s * d),
        BlendMode::Screen => separable(s, d, |s, sa, d, da| s * da + d * sa - s * d),
        BlendMode::Overlay => separable(s, d, |s, sa, d, da| hard_light(d, da, s, sa)),
        BlendMode::HardLight => separable(s, d, hard_light),
        BlendMode::Darken => separable(s, d, |s, sa, d, da| (s * da).min(d * sa)),
        BlendMode::Lighten => separable(s, d, |s, sa, d, da| (s * da).max(d * sa)),
        BlendMode::Difference => separable(s, d, |s, sa, d, da| (s * da - d * sa).abs()),
        BlendMode::Exclusion => separable(s, d, |s, sa, d, da| s * da + d * sa - 2.0 * s * d),
        BlendMode::ColorDodge => separable_unpremul(s, d, color_dodge),
        BlendMode::ColorBurn => separable_unpremul(s, d, color_burn),
        BlendMode::SoftLight => separable_unpremul(s, d, soft_light),
        BlendMode::Hue => non_separable(s, d, |b, s, k| set_lum(set_sat(s, sat(b)), lum(b), k)),
        BlendMode::Saturation => {
            non_separable(s, d, |b, s, k| set_lum(set_sat(b, sat(s)), lum(b), k));
        }
        BlendMode::Color => non_separable(s, d, |b, s, k| set_lum(s, lum(b), k)),
        BlendMode::Luminosity => non_separable(s, d, |b, s, k| set_lum(b, lum(s), k)),
    }
}

/// `result = s·(1 − αd) + d·(1 − αs) + term(s, αs, d, αd)` per channel.
#[inline]
fn separable<const N: usize>(
    s: &Block<N>,
    d: &mut Block<N>,
    term: impl Fn(f32, f32, f32, f32) -> f32,
) {
    let (sa, da) = (&s.c[3], d.c[3]);
    for ch in 0..3 {
        let (sc, dc) = (&s.c[ch], &mut d.c[ch]);
        for i in 0..N {
            let t = term(sc[i], sa[i], dc[i], da[i]);
            dc[i] = sc[i] * (1.0 - da[i]) + dc[i] * (1.0 - sa[i]) + t;
        }
    }
    for i in 0..N {
        d.c[3][i] = sa[i] + da[i] - sa[i] * da[i];
    }
}

/// `separable` for a mode defined on straight colour: the term is
/// `αs·αd·B(cs, cb)`, with the reciprocal alphas computed once per pixel.
#[inline]
fn separable_unpremul<const N: usize>(
    s: &Block<N>,
    d: &mut Block<N>,
    blend: impl Fn(f32, f32) -> f32,
) {
    let (sa, da) = (&s.c[3], d.c[3]);
    let mut isa = [0.0f32; N];
    let mut ida = [0.0f32; N];
    for i in 0..N {
        isa[i] = recip(sa[i]);
        ida[i] = recip(da[i]);
    }
    for ch in 0..3 {
        let (sc, dc) = (&s.c[ch], &mut d.c[ch]);
        for i in 0..N {
            let k = sa[i] * da[i];
            let t = k * blend(sc[i] * isa[i], dc[i] * ida[i]);
            dc[i] = sc[i] * (1.0 - da[i]) + dc[i] * (1.0 - sa[i]) + t;
        }
    }
    for i in 0..N {
        d.c[3][i] = sa[i] + da[i] - sa[i] * da[i];
    }
}

#[inline]
fn hard_light(s: f32, sa: f32, d: f32, da: f32) -> f32 {
    let low = 2.0 * s * d;
    let high = sa * da - 2.0 * (da - d) * (sa - s);
    if 2.0 * s <= sa { low } else { high }
}

/// Reciprocal that is 0 for a zero (or negative) alpha.
#[inline]
fn recip(a: f32) -> f32 {
    if a > 0.0 { 1.0 / a } else { 0.0 }
}

#[inline]
fn color_dodge(cs: f32, cb: f32) -> f32 {
    let denom = 1.0 - cs;
    let ratio = (cb * recip(denom)).min(1.0);
    if cb <= 0.0 {
        0.0
    } else if denom <= 0.0 {
        1.0
    } else {
        ratio
    }
}

#[inline]
fn color_burn(cs: f32, cb: f32) -> f32 {
    let ratio = ((1.0 - cb) * recip(cs)).min(1.0);
    if cb >= 1.0 {
        1.0
    } else if cs <= 0.0 {
        0.0
    } else {
        1.0 - ratio
    }
}

#[inline]
fn soft_light(cs: f32, cb: f32) -> f32 {
    let poly = ((16.0 * cb - 12.0) * cb + 4.0) * cb;
    let dd = if cb <= 0.25 { poly } else { cb.max(0.0).sqrt() };
    let low = cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb);
    let high = cb + (2.0 * cs - 1.0) * (dd - cb);
    if cs <= 0.5 { low } else { high }
}

#[inline]
fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

#[inline]
fn sat(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

#[inline]
fn set_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    let max = c[0].max(c[1]).max(c[2]);
    let min = c[0].min(c[1]).min(c[2]);
    let range = max - min;
    let k = if range > 0.0 { s / range } else { 0.0 };
    [(c[0] - min) * k, (c[1] - min) * k, (c[2] - min) * k]
}

/// `SetLum` with `ClipColor`, on colours scaled by `k = αs·αd` (the
/// operations are homogeneous, so the scale carries through and no
/// un-premultiplying division is needed).
#[inline]
fn set_lum(c: [f32; 3], l: f32, k: f32) -> [f32; 3] {
    const EPS: f32 = 1e-12;
    let d = l - lum(c);
    let c = [c[0] + d, c[1] + d, c[2] + d];
    let l = lum(c);
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    let low_k = if n < 0.0 && l - n > EPS {
        l / (l - n)
    } else {
        1.0
    };
    let high_k = if x > k && x - l > EPS {
        (k - l) / (x - l)
    } else {
        1.0
    };
    let mut out = [0.0f32; 3];
    for ch in 0..3 {
        let v = l + (c[ch] - l) * low_k;
        out[ch] = l + (v - l) * high_k;
    }
    out
}

/// A non-separable mode: `blend(D, S, k)` gets backdrop and source colour
/// scaled by `k = αs·αd` (`D = d·αs`, `S = s·αd`) and returns the term
/// `αs·αd·B(cb, cs)` directly.
#[inline]
fn non_separable<const N: usize>(
    s: &Block<N>,
    d: &mut Block<N>,
    blend: impl Fn([f32; 3], [f32; 3], f32) -> [f32; 3],
) {
    for i in 0..N {
        let (sa, da) = (s.c[3][i], d.c[3][i]);
        let src = [s.c[0][i] * da, s.c[1][i] * da, s.c[2][i] * da];
        let back = [d.c[0][i] * sa, d.c[1][i] * sa, d.c[2][i] * sa];
        let b = blend(back, src, sa * da);
        for (ch, b) in b.iter().enumerate() {
            d.c[ch][i] = s.c[ch][i] * (1.0 - da) + d.c[ch][i] * (1.0 - sa) + b;
        }
        d.c[3][i] = sa + da - sa * da;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::float_cmp)]
mod tests {
    use super::*;
    use crate::blend::{composite_f32, px_from_f32, px_to_f32};
    use crate::pixmap::div255;

    #[test]
    fn packed_multiply_is_exact() {
        for k in [0u32, 1, 77, 128, 254, 255] {
            for v in [0u8, 1, 100, 200, 255] {
                let p = pack([v, 255 - v, v / 2, 255]);
                let got = unpack(mul_div255(p, k));
                let want = [v, 255 - v, v / 2, 255].map(|c| div255(u32::from(c) * k) as u8);
                assert_eq!(got, want);
            }
        }
    }

    /// Pixels of every alpha, including fully opaque and transparent runs.
    fn pixels(seed: u32, len: usize) -> Vec<[u8; 4]> {
        let mut state = seed;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        };
        (0..len)
            .map(|i| {
                let a = match i / 40 % 4 {
                    0 => 0,
                    1 => 255,
                    _ => next() % 256,
                };
                let mut c = || (next() % (a + 1)) as u8;
                [c(), c(), c(), a as u8]
            })
            .collect()
    }

    /// The dispatching functions must give the portable code's bytes for
    /// every mode, coverage kind and length around the vector widths.
    #[test]
    fn vector_kernels_match_the_portable_code() {
        const LEN: usize = 700;
        let src = pixels(0x1234_5678, LEN);
        let back: Vec<_> = pixels(0x0bad_cafe, LEN + 57)[57..].to_vec();
        let row: Vec<u8> = (0..LEN)
            .map(|i| match i / 23 % 3 {
                0 => 0,
                1 => 255,
                _ => (i * 37 % 256) as u8,
            })
            .collect();
        for n in (0..70).chain([LEN]) {
            for at in [0, 35, 90, 170] {
                let at = at.min(LEN - n);
                let cov_row = &row[at..at + n];
                let covs = [
                    Cov::Const(255),
                    Cov::Const(0),
                    Cov::Const(77),
                    Cov::Row(cov_row),
                ];
                for cov in covs {
                    let (s, d) = (&src[at..at + n], &back[at..at + n]);
                    let solid = src[(at + 3 * n + 45) % LEN];
                    let (mut fast, mut slow) = (d.to_vec(), d.to_vec());
                    over_row(&mut fast, s, cov);
                    over_row_portable(&mut slow, s, cov);
                    assert_eq!(fast, slow, "over_row {n} {cov:?}");
                    let (mut fast, mut slow) = (d.to_vec(), d.to_vec());
                    over_solid(&mut fast, solid, cov);
                    over_solid_portable(&mut slow, solid, cov);
                    assert_eq!(fast, slow, "over_solid {n} {cov:?}");
                    for mode in &BlendMode::ALL[1..] {
                        for s in [Some(s), None] {
                            let (mut fast, mut slow) = (d.to_vec(), d.to_vec());
                            blend_row_soa(&mut fast, s, solid, cov, *mode);
                            blend_row_portable(&mut slow, s, solid, cov, *mode);
                            assert_eq!(fast, slow, "{mode:?} {n} {cov:?}");
                        }
                    }
                }
            }
        }
    }

    /// Every pair of source and backdrop value at several alphas.
    #[test]
    fn vector_kernels_match_for_every_value_pair() {
        let mut alphas = vec![
            (255u32, 255u32),
            (255, 128),
            (128, 255),
            (77, 200),
            (1, 254),
        ];
        if cfg!(debug_assertions) {
            alphas.truncate(3);
        }
        for (sa, da) in alphas {
            let mut src = Vec::new();
            let mut back = Vec::new();
            for s in 0..=sa {
                for d in 0..=da {
                    src.push([s as u8, (sa - s) as u8, (s / 2) as u8, sa as u8]);
                    back.push([d as u8, (d / 3) as u8, (da - d) as u8, da as u8]);
                }
            }
            for mode in &BlendMode::ALL[1..] {
                let (mut fast, mut slow) = (back.clone(), back.clone());
                blend_row_soa(&mut fast, Some(&src), [0; 4], Cov::Const(255), *mode);
                blend_row_portable(&mut slow, Some(&src), [0; 4], Cov::Const(255), *mode);
                assert!(fast == slow, "{mode:?} {sa} {da}");
            }
        }
    }

    #[test]
    fn blocks_match_the_scalar_reference() {
        let mut seed = 0x1234_5678u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        let mut px = || {
            let a = (next() % 256) as u8;
            let c = |v: u32| (v % (u32::from(a) + 1)) as u8;
            [c(next()), c(next()), c(next()), a]
        };
        let src: Vec<[u8; 4]> = (0..100).map(|_| px()).collect();
        let back: Vec<[u8; 4]> = (0..100).map(|_| px()).collect();
        let cov: Vec<u8> = (0..100).map(|i| (i * 37 % 256) as u8).collect();
        for mode in BlendMode::ALL {
            let mut fast = back.clone();
            blend_row_soa(&mut fast, Some(&src), [0; 4], Cov::Row(&cov), mode);
            for i in 0..100 {
                let s = px_to_f32(src[i]).map(|v| v * f32::from(cov[i]) / 255.0);
                let want = px_from_f32(composite_f32(s, px_to_f32(back[i]), mode));
                for ch in 0..4 {
                    let diff = (i32::from(want[ch]) - i32::from(fast[i][ch])).abs();
                    assert!(diff <= 1, "{mode:?} {i} {want:?} {:?}", fast[i]);
                }
            }
        }
    }
}
