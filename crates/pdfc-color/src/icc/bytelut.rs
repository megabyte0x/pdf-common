//! Prepared ("baked") 8-bit CLUT evaluator for 3- and 4-input ICC LUT pipelines.

use super::{Clut, LutPipeline, NORMALIZED, PcsEncoding};
use crate::{
    D50_ICC,
    encode::{BLOCK, fma, srgb_bins, to_bins},
    mat3_mul, mat3_vec,
};

const MAX_BAKED_NODES: usize = 131_072; // 2 MiB of nodes
const STRIDE_SHIFT: u32 = 20;
const FRACTION_SHIFT: u32 = 39;
const BASE_MASK: u64 = (1 << STRIDE_SHIFT) - 1;
const STRIDE_MASK: u64 = (1 << (FRACTION_SHIFT - STRIDE_SHIFT)) - 1;
/// A fraction of 1 in a key, the largest there is. The bit above it stays
/// free, so that a key converts to `f32` as an `i64`: x86-64 has no
/// instruction for a `u64`, and the code for one branches on that bit.
const ONE: f32 = (1_u64 << (23 + FRACTION_SHIFT)) as f32;
// A stride is less than the number of nodes.
const _: () = assert!(MAX_BAKED_NODES as u64 <= STRIDE_MASK);
const ZERO_MAT: [[f32; 4]; 4] = [[0.0; 4]; 4];

pub(super) struct ByteLut {
    /// One table per input channel, indexed by the input byte.
    /// bits 39..63: interpolation fraction in Q23 (`0..=1<<23`)
    /// bits 20..39: this axis's CLUT stride, in nodes
    /// bits  0..20: `grid index * stride` (this axis's share of the base node index)
    keys: Vec<[u64; 256]>,
    /// CLUT nodes after the affine part of the pipeline, lane 3 is 0.
    nodes: Vec<[f32; 4]>,
    post: Post,
}

struct Post {
    /// When `Some`: clamp the interpolated value to `[0, 1]`, then apply this
    /// affine map (three columns and an offset).
    clamp: Option<[[f32; 4]; 4]>,
    /// When `Some`: the value is `(fx, fy, fz)` of CIE Lab. Apply the inverse Lab
    /// function per lane, then this matrix (three columns and an offset) to get linear sRGB.
    /// When `None` the value already is linear sRGB.
    lab: Option<[[f32; 4]; 4]>,
}

#[derive(Clone, Copy)]
struct Affine {
    rows: [[f64; 3]; 3],
    offset: [f64; 3],
}

impl Affine {
    const IDENTITY: Self = Self {
        rows: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        offset: [0.0; 3],
    };

    fn compose(outer_rows: [[f64; 3]; 3], outer_offset: [f64; 3], inner: Self) -> Self {
        let rows = mat3_mul(outer_rows, inner.rows);
        let mapped = mat3_vec(outer_rows, inner.offset);
        Self {
            rows,
            offset: [
                mapped[0] + outer_offset[0],
                mapped[1] + outer_offset[1],
                mapped[2] + outer_offset[2],
            ],
        }
    }

    fn apply_diag(&mut self, scale: [f64; 3], offset: [f64; 3]) {
        for r in 0..3 {
            for coef in &mut self.rows[r] {
                *coef *= scale[r];
            }
            self.offset[r] = self.offset[r] * scale[r] + offset[r];
        }
    }

    fn within_unit_cube(&self) -> bool {
        for r in 0..3 {
            let mut lo = self.offset[r];
            let mut hi = self.offset[r];
            for &coef in &self.rows[r] {
                if coef < 0.0 {
                    lo += coef;
                } else {
                    hi += coef;
                }
            }
            if lo < 0.0 || hi > 1.0 {
                return false;
            }
        }
        true
    }

    fn eval(&self, v: [f64; 3]) -> [f64; 3] {
        let m = mat3_vec(self.rows, v);
        [
            m[0] + self.offset[0],
            m[1] + self.offset[1],
            m[2] + self.offset[2],
        ]
    }

    fn to_columns_f32(self) -> [[f32; 4]; 4] {
        [
            [
                self.rows[0][0] as f32,
                self.rows[1][0] as f32,
                self.rows[2][0] as f32,
                0.0,
            ],
            [
                self.rows[0][1] as f32,
                self.rows[1][1] as f32,
                self.rows[2][1] as f32,
                0.0,
            ],
            [
                self.rows[0][2] as f32,
                self.rows[1][2] as f32,
                self.rows[2][2] as f32,
                0.0,
            ],
            [
                self.offset[0] as f32,
                self.offset[1] as f32,
                self.offset[2] as f32,
                0.0,
            ],
        ]
    }
}

/// Whether `map` sends every CLUT node into the unit cube. Interpolation is a
/// convex combination of nodes and `map` is affine, so then it sends every
/// interpolated value there too, and a clamp after it does nothing.
fn nodes_within_unit_cube(clut: &Clut, node_count: usize, map: &Affine) -> bool {
    (0..node_count).all(|n| {
        map.eval(clut.data.sample(n))
            .iter()
            .all(|v| (0.0..=1.0).contains(v))
    })
}

impl ByteLut {
    pub(super) fn build(lut: &LutPipeline) -> Option<Self> {
        let clut = lut.clut.as_ref()?;
        let inputs = clut.grid.len();
        if !matches!(inputs, 3 | 4) {
            return None;
        }
        let node_count = clut.grid[0].checked_mul(clut.strides[0])?;
        if node_count == 0 || node_count > MAX_BAKED_NODES {
            return None;
        }

        // Fold post-CLUT affine stages.
        let mut node_map: Option<Affine> = None;
        let mut cur = Affine::IDENTITY;

        // (a) M curves (optional)
        if let Some(m_curves) = &lut.m_curves {
            if !cur.within_unit_cube() {
                return None;
            }
            let s0 = m_curves[0].as_affine()?;
            let s1 = m_curves[1].as_affine()?;
            let s2 = m_curves[2].as_affine()?;
            cur.apply_diag([s0.0, s1.0, s2.0], [s0.1, s1.1, s2.1]);
        }

        let maps_within_unit_cube = |cur: &Affine, node_map: &Option<Affine>| {
            cur.within_unit_cube()
                || (node_map.is_none() && nodes_within_unit_cube(clut, node_count, cur))
        };

        // (b) Matrix + clamp (optional)
        if let Some(matrix) = &lut.matrix {
            cur = Affine::compose(matrix.rows, matrix.offset, cur);
            if !maps_within_unit_cube(&cur, &node_map) {
                if node_map.is_some() {
                    return None;
                }
                node_map = Some(cur);
                cur = Affine::IDENTITY;
            }
        }

        // (c) B curves
        if !maps_within_unit_cube(&cur, &node_map) {
            return None;
        }
        let b0 = lut.b_curves[0].as_affine()?;
        let b1 = lut.b_curves[1].as_affine()?;
        let b2 = lut.b_curves[2].as_affine()?;
        cur.apply_diag([b0.0, b1.0, b2.0], [b0.1, b1.1, b2.1]);

        // (d) PCS decode
        match lut.pcs {
            PcsEncoding::Xyz => {
                cur.apply_diag([65535.0 / 32768.0; 3], [0.0; 3]);
            }
            PcsEncoding::LabV4 => {
                let l_scale = 100.0 / 116.0;
                let ab_scale = 255.0;
                let rows = [
                    [l_scale, ab_scale / 500.0, 0.0],
                    [l_scale, 0.0, 0.0],
                    [l_scale, 0.0, -ab_scale / 200.0],
                ];
                let offset = [
                    16.0 / 116.0 - 128.0 / 500.0,
                    16.0 / 116.0,
                    16.0 / 116.0 + 128.0 / 200.0,
                ];
                cur = Affine::compose(rows, offset, cur);
            }
            PcsEncoding::LabV2 => {
                let l_scale = (65535.0 * (100.0 / 65280.0)) / 116.0;
                let ab_scale = 65535.0 / 256.0;
                let rows = [
                    [l_scale, ab_scale / 500.0, 0.0],
                    [l_scale, 0.0, 0.0],
                    [l_scale, 0.0, -ab_scale / 200.0],
                ];
                let offset = [
                    16.0 / 116.0 - 128.0 / 500.0,
                    16.0 / 116.0,
                    16.0 / 116.0 + 128.0 / 200.0,
                ];
                cur = Affine::compose(rows, offset, cur);
            }
        }

        // (f)-(g) black point scaling and pcs_to_linear
        let (lin_mat, lin_off) = if lut.black > 0.0 {
            let stretch = 1.0 / (1.0 - lut.black);
            let scaled =
                std::array::from_fn(|r| std::array::from_fn(|c| lut.pcs_to_linear[r][c] * stretch));
            let black_xyz = D50_ICC.map(|d| lut.black * d);
            let black_lin = mat3_vec(scaled, black_xyz);
            (scaled, black_lin.map(|v| -v))
        } else {
            (lut.pcs_to_linear, [0.0; 3])
        };

        let post_lab = match lut.pcs {
            PcsEncoding::LabV4 | PcsEncoding::LabV2 => {
                let rows =
                    std::array::from_fn(|r| std::array::from_fn(|c| lin_mat[r][c] * D50_ICC[c]));
                Some(
                    Affine {
                        rows,
                        offset: lin_off,
                    }
                    .to_columns_f32(),
                )
            }
            PcsEncoding::Xyz => {
                cur = Affine::compose(lin_mat, lin_off, cur);
                None
            }
        };

        let (a_map, post_clamp) = match node_map {
            Some(frozen) => (frozen, Some(cur.to_columns_f32())),
            None => (cur, None),
        };

        // Bake keys
        let mut keys = Vec::new();
        keys.try_reserve_exact(inputs).ok()?;
        for d in 0..inputs {
            let g = clut.grid[d];
            let s = clut.strides[d];
            let a_curve = lut.a_curves.as_ref().map(|v| &v[d]);
            let table: [u64; 256] = std::array::from_fn(|v| {
                let mut x = f64::from(NORMALIZED[v]);
                if let Some(curve) = a_curve {
                    x = curve.eval(x);
                }
                let pos = x.clamp(0.0, 1.0) * (g - 1) as f64;
                let idx = (pos as usize).min(g - 2);
                let frac = pos - idx as f64;
                (((frac * 8_388_608.0).round() as u64) << FRACTION_SHIFT)
                    | ((s as u64) << STRIDE_SHIFT)
                    | ((idx * s) as u64)
            });
            keys.push(table);
        }

        // Bake nodes
        let mut nodes = Vec::new();
        nodes.try_reserve_exact(node_count).ok()?;
        for n in 0..node_count {
            let c = clut.data.sample(n);
            let v = a_map.eval(c);
            nodes.push([v[0] as f32, v[1] as f32, v[2] as f32, 0.0]);
        }

        Some(Self {
            keys,
            nodes,
            post: Post {
                clamp: post_clamp,
                lab: post_lab,
            },
        })
    }

    pub(super) fn heap_bytes(&self) -> usize {
        self.nodes.capacity() * 16 + self.keys.capacity() * 2048 + size_of::<Self>()
    }

    #[cfg(test)]
    pub(super) fn post_flags(&self) -> (bool, bool) {
        (self.post.clamp.is_some(), self.post.lab.is_some())
    }

    pub(super) fn convert(&self, src: &[u8], dst: &mut [u8]) {
        let clamp = self.post.clamp.as_ref().unwrap_or(&ZERO_MAT);
        let lab = self.post.lab.as_ref().unwrap_or(&ZERO_MAT);
        match (
            self.keys.len(),
            self.post.clamp.is_some(),
            self.post.lab.is_some(),
        ) {
            (3, false, false) => {
                convert_blocks::<false, false, false>(
                    &self.keys,
                    &self.nodes,
                    clamp,
                    lab,
                    src,
                    dst,
                );
            }
            (3, false, true) => {
                convert_blocks::<false, true, false>(&self.keys, &self.nodes, clamp, lab, src, dst);
            }
            (3, true, false) => {
                convert_blocks::<true, false, false>(&self.keys, &self.nodes, clamp, lab, src, dst);
            }
            (3, true, true) => {
                convert_blocks::<true, true, false>(&self.keys, &self.nodes, clamp, lab, src, dst);
            }
            (4, false, false) => {
                convert_blocks::<false, false, true>(&self.keys, &self.nodes, clamp, lab, src, dst);
            }
            (4, false, true) => {
                convert_blocks::<false, true, true>(&self.keys, &self.nodes, clamp, lab, src, dst);
            }
            (4, true, false) => {
                convert_blocks::<true, false, true>(&self.keys, &self.nodes, clamp, lab, src, dst);
            }
            (4, true, true) => {
                convert_blocks::<true, true, true>(&self.keys, &self.nodes, clamp, lab, src, dst);
            }
            _ => unreachable!("ByteLut is only built for 3 or 4 inputs"),
        }
    }
}

#[allow(clippy::inline_always, reason = "Vectorized lane-wise helper")]
#[inline(always)]
fn sub(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    std::array::from_fn(|i| a[i] - b[i])
}

#[allow(clippy::inline_always, reason = "Vectorized lane-wise helper")]
#[inline(always)]
fn madd(acc: [f32; 4], x: [f32; 4], s: f32) -> [f32; 4] {
    std::array::from_fn(|i| fma(x[i], s, acc[i]))
}

#[allow(
    clippy::inline_always,
    reason = "Bit-field extraction in hot CLUT loop"
)]
#[inline(always)]
fn stride(k: u64) -> usize {
    ((k >> STRIDE_SHIFT) & STRIDE_MASK) as usize
}

/// The interpolation weight of a key. The fraction sits above the rest, so the
/// whole key divided by [`ONE`] is the fraction; the stride and index bits
/// below it are worth less than 2^-23 and vanish in the f32 rounding of a
/// non-zero fraction.
#[allow(clippy::inline_always, reason = "Weight extraction in hot CLUT loop")]
#[inline(always)]
fn weight(k: u64) -> f32 {
    k.cast_signed() as f32 * (1.0 / ONE)
}

/// Sorts three keys so the largest fraction comes first.
#[allow(clippy::inline_always, reason = "Simplex sort in hot CLUT loop")]
#[inline(always)]
fn sort3(k0: u64, k1: u64, k2: u64) -> [u64; 3] {
    let (a, b) = if k0 >= k1 { (k0, k1) } else { (k1, k0) };
    let (b, c) = if b >= k2 { (b, k2) } else { (k2, b) };
    let (a, b) = if a >= b { (a, b) } else { (b, a) };
    [a, b, c]
}

/// Tetrahedral interpolation of the cell at `base` (same simplices as
/// `Clut::eval_3d_at`). One slice covers the cell, so the compiler needs a
/// single bounds check for the four nodes.
#[allow(clippy::inline_always, reason = "Tetrahedral kernel in hot CLUT loop")]
#[inline(always)]
fn tetra(nodes: &[[f32; 4]], base: usize, [a, b, c]: [u64; 3]) -> [f32; 4] {
    let (sa, sb, sc) = (stride(a), stride(b), stride(c));
    let cell = &nodes[base..=base + sa + sb + sc];
    let (c0, c1, c2, c3) = (cell[0], cell[sa], cell[sa + sb], cell[sa + sb + sc]);
    let mut v = madd(c0, sub(c1, c0), weight(a));
    v = madd(v, sub(c2, c1), weight(b));
    madd(v, sub(c3, c2), weight(c))
}

/// The stages after interpolation, up to a linear sRGB value per lane that is
/// ready for the table of levels.
#[allow(
    clippy::inline_always,
    reason = "Monomorphized per-pixel post-processing"
)]
#[inline(always)]
fn post<const CLAMP: bool, const LAB: bool>(
    mut v: [f32; 4],
    clamp: &[[f32; 4]; 4],
    lab: &[[f32; 4]; 4],
) -> [f32; 4] {
    if CLAMP {
        v = std::array::from_fn(|i| v[i].clamp(0.0, 1.0));
        let acc = madd(clamp[3], clamp[0], v[0]);
        let acc = madd(acc, clamp[1], v[1]);
        v = madd(acc, clamp[2], v[2]);
    }
    if LAB {
        const THRESHOLD: f32 = 6.0 / 29.0;
        const SLOPE: f32 = 108.0 / 841.0;
        const INTERCEPT: f32 = -(4.0 / 29.0) * (108.0 / 841.0);
        let g: [f32; 4] = std::array::from_fn(|i| {
            let x = v[i];
            let cube = x * x * x;
            let line = fma(x, SLOPE, INTERCEPT);
            if x >= THRESHOLD { cube } else { line }
        });
        let acc = madd(lab[3], lab[0], g[0]);
        let acc = madd(acc, lab[1], g[1]);
        v = madd(acc, lab[2], g[2]);
    }
    std::array::from_fn(|i| to_bins(v[i]))
}

#[inline(never)]
fn convert_blocks<const CLAMP: bool, const LAB: bool, const D4: bool>(
    keys: &[[u64; 256]],
    nodes: &[[f32; 4]],
    clamp: &[[f32; 4]; 4],
    lab: &[[f32; 4]; 4],
    src: &[u8],
    dst: &mut [u8],
) {
    let mut interpolated = [[0.0_f32; 4]; BLOCK];
    let mut linear = [[0.0_f32; 4]; BLOCK];
    let inputs = if D4 { 4 } else { 3 };
    for (s, d) in src.chunks(inputs * BLOCK).zip(dst.chunks_mut(3 * BLOCK)) {
        // Pass 1: key lookups and interpolation, one pixel at a time.
        if D4 {
            let [t0, t1, t2, t3] = [&keys[0], &keys[1], &keys[2], &keys[3]];
            for (&[c0, c1, c2, c3], out) in s.as_chunks::<4>().0.iter().zip(&mut interpolated) {
                let k0 = t0[usize::from(c0)];
                let k1 = t1[usize::from(c1)];
                let k2 = t2[usize::from(c2)];
                let k3 = t3[usize::from(c3)];
                let base =
                    (k0.wrapping_add(k1).wrapping_add(k2).wrapping_add(k3) & BASE_MASK) as usize;
                let order = sort3(k1, k2, k3);
                let lo = tetra(nodes, base, order);
                let hi = tetra(nodes, base + stride(k0), order);
                *out = madd(lo, sub(hi, lo), weight(k0));
            }
        } else {
            let [t0, t1, t2] = [&keys[0], &keys[1], &keys[2]];
            for (&[c0, c1, c2], out) in s.as_chunks::<3>().0.iter().zip(&mut interpolated) {
                let k0 = t0[usize::from(c0)];
                let k1 = t1[usize::from(c1)];
                let k2 = t2[usize::from(c2)];
                let base = (k0.wrapping_add(k1).wrapping_add(k2) & BASE_MASK) as usize;
                *out = tetra(nodes, base, sort3(k0, k1, k2));
            }
        }
        // Pass 2: the stages after the CLUT. Runs over the whole block even
        // for a short last chunk; the stale lanes are never read back.
        for (v, q) in interpolated.iter().zip(&mut linear) {
            *q = post::<CLAMP, LAB>(*v, clamp, lab);
        }
        // Pass 3: table-driven sRGB encode.
        for (q, d) in linear.iter().zip(d.as_chunks_mut::<3>().0) {
            *d = [srgb_bins(q[0]), srgb_bins(q[1]), srgb_bins(q[2])];
        }
    }
}
