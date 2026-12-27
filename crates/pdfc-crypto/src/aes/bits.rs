//! Bit and byte shuffles shared by the bit-sliced layouts.

/// Index of state byte `p` (FIPS 197 order: `p = row + 4 * column`) in
/// row-major order (`row * 4 + column`). The mapping is its own inverse.
#[inline]
pub(super) const fn row_major(p: usize) -> usize {
    (p % 4) * 4 + p / 4
}

/// Transposes an 8x8 bit matrix held one row per byte: bit `b` of byte `k`
/// moves to bit `k` of byte `b`.
#[inline]
pub(super) const fn transpose8(mut x: u64) -> u64 {
    let t = (x ^ (x >> 7)) & 0x00aa_00aa_00aa_00aa;
    x ^= t ^ (t << 7);
    let t = (x ^ (x >> 14)) & 0x0000_cccc_0000_cccc;
    x ^= t ^ (t << 14);
    let t = (x ^ (x >> 28)) & 0x0000_0000_f0f0_f0f0;
    x ^ t ^ (t << 28)
}
