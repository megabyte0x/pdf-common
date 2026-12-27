//! Intra prediction (RFC 6386 section 12): 16x16 luma, 8x8 chroma and
//! the ten 4x4 sub-block modes. Predictors write into a strided buffer.

use super::{B_DC, B_HD, B_HE, B_HU, B_LD, B_RD, B_TM, B_VE, B_VL, B_VR, MbMode};

/// Neighbours of a square block of `N` pixels.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Edges<const N: usize> {
    /// Row above the block (127 on the top image edge).
    pub top: [u8; N],
    /// Column left of the block (129 on the left image edge).
    pub left: [u8; N],
    /// Pixel above-left.
    pub top_left: u8,
    /// Whether `top` holds real pixels (for DC prediction).
    pub has_top: bool,
    /// Whether `left` holds real pixels (for DC prediction).
    pub has_left: bool,
}

/// Predicts an `N`x`N` block (16 for luma, 8 for chroma) with `mode`.
pub(crate) fn predict_block<const N: usize>(
    mode: MbMode,
    e: &Edges<N>,
    out: &mut [u8],
    stride: usize,
) {
    debug_assert!(N == 8 || N == 16);
    debug_assert!(out.len() >= (N - 1) * stride + N);
    match mode {
        MbMode::Dc => {
            let shift = N.trailing_zeros();
            let sum_top: u32 = e.top.iter().map(|&v| u32::from(v)).sum();
            let sum_left: u32 = e.left.iter().map(|&v| u32::from(v)).sum();
            let dc = match (e.has_top, e.has_left) {
                (true, true) => (sum_top + sum_left + N as u32) >> (shift + 1),
                (true, false) => (sum_top + (N as u32 >> 1)) >> shift,
                (false, true) => (sum_left + (N as u32 >> 1)) >> shift,
                (false, false) => 128,
            } as u8;
            for row in out.chunks_mut(stride).take(N) {
                row[..N].fill(dc);
            }
        }
        MbMode::V => {
            for row in out.chunks_mut(stride).take(N) {
                row[..N].copy_from_slice(&e.top);
            }
        }
        MbMode::H => {
            for (row, &l) in out.chunks_mut(stride).take(N).zip(&e.left) {
                row[..N].fill(l);
            }
        }
        MbMode::Tm => {
            for (row, &l) in out.chunks_mut(stride).take(N).zip(&e.left) {
                let base = i32::from(l) - i32::from(e.top_left);
                for (p, &t) in row[..N].iter_mut().zip(&e.top) {
                    *p = (base + i32::from(t)).clamp(0, 255) as u8;
                }
            }
        }
    }
}

/// Neighbours of a 4x4 sub-block, laid out as in section 12.3:
/// `[L3, L2, L1, L0, P, A0, A1, A2, A3, A4, A5, A6, A7]`.
pub(crate) type Edge4 = [u8; 13];

#[inline]
fn avg2(a: u8, b: u8) -> u8 {
    ((u16::from(a) + u16::from(b) + 1) >> 1) as u8
}

#[inline]
fn avg3(a: u8, b: u8, c: u8) -> u8 {
    ((u16::from(a) + 2 * u16::from(b) + u16::from(c) + 2) >> 2) as u8
}

/// Predicts a 4x4 sub-block into `out` (row-major, stride `stride`).
pub(crate) fn predict_sub_block(mode: u8, e: &Edge4, out: &mut [u8], stride: usize) {
    debug_assert!(out.len() >= 3 * stride + 4);
    let b = sub_block_values(mode, e);
    for (r, row) in b.iter().enumerate() {
        out[r * stride..r * stride + 4].copy_from_slice(row);
    }
}

/// The 16 predicted values of a 4x4 sub-block, by row.
pub(crate) fn sub_block_values(mode: u8, e: &Edge4) -> [[u8; 4]; 4] {
    let p = e[4];
    let a = |i: usize| e[5 + i];
    // Left column top to bottom: L0 = e[3] ... L3 = e[0].
    let l = |i: usize| e[3 - i];
    let mut b = [[0u8; 4]; 4];
    match mode {
        B_DC => {
            let sum: u32 = (0..4).map(|i| u32::from(a(i)) + u32::from(l(i))).sum();
            b = [[((sum + 4) >> 3) as u8; 4]; 4];
        }
        B_TM => {
            for (r, row) in b.iter_mut().enumerate() {
                for (c, v) in row.iter_mut().enumerate() {
                    *v = (i32::from(l(r)) + i32::from(a(c)) - i32::from(p)).clamp(0, 255) as u8;
                }
            }
        }
        B_VE => {
            let row = [
                avg3(p, a(0), a(1)),
                avg3(a(0), a(1), a(2)),
                avg3(a(1), a(2), a(3)),
                avg3(a(2), a(3), a(4)),
            ];
            b = [row; 4];
        }
        B_HE => {
            let v = [
                avg3(p, l(0), l(1)),
                avg3(l(0), l(1), l(2)),
                avg3(l(1), l(2), l(3)),
                avg3(l(2), l(3), l(3)),
            ];
            for (row, &x) in b.iter_mut().zip(&v) {
                *row = [x; 4];
            }
        }
        B_LD => {
            for (r, row) in b.iter_mut().enumerate() {
                for (c, v) in row.iter_mut().enumerate() {
                    let i = r + c;
                    *v = avg3(a(i), a(i + 1), a((i + 2).min(7)));
                }
            }
        }
        B_RD => {
            for (r, row) in b.iter_mut().enumerate() {
                for (c, v) in row.iter_mut().enumerate() {
                    let i = 3 + c - r;
                    *v = avg3(e[i], e[i + 1], e[i + 2]);
                }
            }
        }
        B_VR => b = vertical_right(e),
        B_VL => b = vertical_left(e),
        B_HD => b = horizontal_down(e),
        B_HU => b = horizontal_up(e),
        _ => unreachable_mode(&mut b),
    }
    b
}

/// Modes are four-bit values decoded from a tree with ten leaves; any
/// other value is a caller bug. Predicts flat grey to stay panic-free.
#[cold]
fn unreachable_mode(b: &mut [[u8; 4]; 4]) {
    debug_assert!(false, "invalid sub-block mode");
    *b = [[128; 4]; 4];
}

fn vertical_right(e: &Edge4) -> [[u8; 4]; 4] {
    // e = [L3, L2, L1, L0, P, A0, A1, A2, A3, ...]
    let r0 = [
        avg2(e[4], e[5]),
        avg2(e[5], e[6]),
        avg2(e[6], e[7]),
        avg2(e[7], e[8]),
    ];
    let r1 = [
        avg3(e[3], e[4], e[5]),
        avg3(e[4], e[5], e[6]),
        avg3(e[5], e[6], e[7]),
        avg3(e[6], e[7], e[8]),
    ];
    let r2 = [avg3(e[2], e[3], e[4]), r0[0], r0[1], r0[2]];
    let r3 = [avg3(e[1], e[2], e[3]), r1[0], r1[1], r1[2]];
    [r0, r1, r2, r3]
}

fn vertical_left(e: &Edge4) -> [[u8; 4]; 4] {
    let a = |i: usize| e[5 + i];
    let r0 = [
        avg2(a(0), a(1)),
        avg2(a(1), a(2)),
        avg2(a(2), a(3)),
        avg2(a(3), a(4)),
    ];
    let r1 = [
        avg3(a(0), a(1), a(2)),
        avg3(a(1), a(2), a(3)),
        avg3(a(2), a(3), a(4)),
        avg3(a(3), a(4), a(5)),
    ];
    let r2 = [r0[1], r0[2], r0[3], avg3(a(4), a(5), a(6))];
    let r3 = [r1[1], r1[2], r1[3], avg3(a(5), a(6), a(7))];
    [r0, r1, r2, r3]
}

fn horizontal_down(e: &Edge4) -> [[u8; 4]; 4] {
    // Left column top to bottom: I = L0 (e[3]), J, K, L = L3 (e[0]).
    let (i, j, k, l, x) = (e[3], e[2], e[1], e[0], e[4]);
    let (a0, a1, a2) = (e[5], e[6], e[7]);
    let r0 = [
        avg2(i, x),
        avg3(i, x, a0),
        avg3(x, a0, a1),
        avg3(a0, a1, a2),
    ];
    let r1 = [avg2(j, i), avg3(j, i, x), r0[0], r0[1]];
    let r2 = [avg2(k, j), avg3(k, j, i), r1[0], r1[1]];
    let r3 = [avg2(l, k), avg3(l, k, j), r2[0], r2[1]];
    [r0, r1, r2, r3]
}

fn horizontal_up(e: &Edge4) -> [[u8; 4]; 4] {
    let (i, j, k, l) = (e[3], e[2], e[1], e[0]);
    let r0 = [avg2(i, j), avg3(i, j, k), avg2(j, k), avg3(j, k, l)];
    let r1 = [avg2(j, k), avg3(j, k, l), avg2(k, l), avg3(k, l, l)];
    let r2 = [avg2(k, l), avg3(k, l, l), l, l];
    let r3 = [l; 4];
    [r0, r1, r2, r3]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_edges_predict_flat_blocks() {
        let e: Edge4 = [90; 13];
        for mode in 0..10u8 {
            assert_eq!(sub_block_values(mode, &e), [[90; 4]; 4], "mode {mode}");
        }
        let edges = Edges::<16> {
            top: [50; 16],
            left: [50; 16],
            top_left: 50,
            has_top: true,
            has_left: true,
        };
        let mut out = [0u8; 256];
        for mode in [MbMode::Dc, MbMode::V, MbMode::H, MbMode::Tm] {
            predict_block(mode, &edges, &mut out, 16);
            assert!(out.iter().all(|&v| v == 50));
        }
    }

    #[test]
    fn dc_without_neighbours_is_128() {
        let edges = Edges::<8> {
            top: [127; 8],
            left: [129; 8],
            top_left: 127,
            has_top: false,
            has_left: false,
        };
        let mut out = [0u8; 64];
        predict_block(MbMode::Dc, &edges, &mut out, 8);
        assert!(out.iter().all(|&v| v == 128));
    }
}
