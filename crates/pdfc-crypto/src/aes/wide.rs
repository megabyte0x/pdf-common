//! Bit-sliced AES decryption of eight blocks at once, for CBC and ECB
//! decryption of bulk data.
//!
//! The state is eight `u128` bit planes; plane `b` holds bit `b` of every
//! byte of all eight blocks. Bit `32r + 8c + k` is row `r`, column `c` of
//! block `k`, so each state row is one 32-bit lane:
//!
//! * `InvShiftRows` is a 32-bit rotation of three lanes;
//! * the row mixing in `InvMixColumns` rotates the whole word by 32 or 64;
//! * `InvSubBytes` is the Boolean circuit in [`super::sbox`].
//!
//! No table lookups, no data-dependent branches.

use super::bits::{row_major, transpose8};
use super::sbox;

/// Number of blocks per bit-sliced pass.
pub(super) const WIDE: usize = 8;

/// The eight bit planes of eight blocks.
pub(super) type Wide = [u128; 8];

// One bit of every plane per byte of the eight blocks.
const _: () = assert!(WIDE * 16 == u128::BITS as usize);

/// Converts eight blocks to the wide layout.
#[inline]
#[allow(
    clippy::needless_range_loop,
    reason = "`p` is a byte position inside each of the eight blocks"
)]
pub(super) fn pack(blocks: &[[u8; 16]; WIDE]) -> Wide {
    // For each byte position, gather that byte of all eight blocks into a
    // u64 and transpose it: byte b of the result is bit b of each block.
    let mut planes = [[0u8; 16]; 8];
    for p in 0..16 {
        let gathered = u64::from_le_bytes(std::array::from_fn(|k| blocks[k][p]));
        let bits = transpose8(gathered).to_le_bytes();
        let q = row_major(p);
        for (plane, &bit_byte) in planes.iter_mut().zip(&bits) {
            plane[q] = bit_byte;
        }
    }
    planes.map(u128::from_le_bytes)
}

/// Inverse of [`pack`].
#[inline]
#[allow(
    clippy::needless_range_loop,
    reason = "`q` is a byte position inside each of the eight planes"
)]
pub(super) fn unpack(state: &Wide, blocks: &mut [[u8; 16]; WIDE]) {
    let planes = state.map(u128::to_le_bytes);
    for q in 0..16 {
        let gathered = u64::from_le_bytes(std::array::from_fn(|b| planes[b][q]));
        let bytes = transpose8(gathered).to_le_bytes();
        let p = row_major(q);
        for (block, &byte) in blocks.iter_mut().zip(&bytes) {
            block[p] = byte;
        }
    }
}

/// `InvShiftRows` on one plane: lane `r` rotates left by `8r` bits.
#[inline]
fn inv_shift_rows(x: u128) -> u128 {
    let lo = x as u64;
    let hi = (x >> 64) as u64;
    let lo = (lo & 0xffff_ffff) | (u64::from(((lo >> 32) as u32).rotate_left(8)) << 32);
    let hi = u64::from((hi as u32).rotate_left(16))
        | (u64::from(((hi >> 32) as u32).rotate_left(24)) << 32);
    u128::from(lo) | (u128::from(hi) << 64)
}

/// Multiplication by 2 in GF(2^8) on bit planes.
#[inline]
fn xtime(t: &Wide) -> Wide {
    [
        t[7],
        t[0] ^ t[7],
        t[1],
        t[2] ^ t[7],
        t[3] ^ t[7],
        t[4],
        t[5],
        t[6],
    ]
}

/// `MixColumns`: row `r` becomes `2a[r] + 3a[r+1] + a[r+2] + a[r+3]`,
/// computed as `2t + a[r+1] + t[r+2]` with `t = a[r] + a[r+1]`.
#[inline]
fn mix_columns(s: &mut Wide) {
    let next = s.map(|x| x.rotate_right(32));
    let t: Wide = std::array::from_fn(|b| s[b] ^ next[b]);
    let doubled = xtime(&t);
    for b in 0..8 {
        s[b] = doubled[b] ^ next[b] ^ t[b].rotate_right(64);
    }
}

/// `InvMixColumns`, using the factorisation of its matrix into the
/// `MixColumns` matrix times `circ(5, 0, 4, 0)`: first
/// `a[r] += 4 (a[r] + a[r+2])`, then `MixColumns`.
#[inline]
fn inv_mix_columns(s: &mut Wide) {
    let v: Wide = std::array::from_fn(|b| s[b] ^ s[b].rotate_right(64));
    let quadrupled = xtime(&xtime(&v));
    for (plane, q) in s.iter_mut().zip(quadrupled) {
        *plane ^= q;
    }
    mix_columns(s);
}

/// `InvSubBytes` on all 128 byte lanes. The circuit is bitwise, so it is
/// run on the low and high 64-bit halves separately: that halves the
/// number of live registers it needs and avoids most spills.
#[inline]
fn inv_sub_bytes(s: &mut Wide) {
    let mut lo = s.map(|x| x as u64);
    let mut hi = s.map(|x| (x >> 64) as u64);
    sbox::inv_sub_bytes(&mut lo);
    sbox::inv_sub_bytes(&mut hi);
    *s = std::array::from_fn(|b| u128::from(lo[b]) | (u128::from(hi[b]) << 64));
}

#[inline]
fn add_round_key(s: &mut Wide, key: &Wide) {
    for (plane, k) in s.iter_mut().zip(key) {
        *plane ^= k;
    }
}

/// Decrypts eight bit-sliced blocks with the inverse cipher (FIPS 197
/// §5.3), given the `Nr + 1` round keys in encryption order.
#[inline]
pub(super) fn decrypt(s: &mut Wide, keys: &[Wide]) {
    debug_assert!(super::key::round_key_count_valid(keys.len()));
    let Some((first, rest)) = keys.split_first() else {
        return;
    };
    let Some((last, middle)) = rest.split_last() else {
        return;
    };
    add_round_key(s, last);
    for key in middle.iter().rev() {
        for plane in s.iter_mut() {
            *plane = inv_shift_rows(*plane);
        }
        inv_sub_bytes(s);
        add_round_key(s, key);
        inv_mix_columns(s);
    }
    for plane in s.iter_mut() {
        *plane = inv_shift_rows(*plane);
    }
    inv_sub_bytes(s);
    add_round_key(s, first);
}
