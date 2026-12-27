//! Bit-sliced AES on a single block, for CBC encryption (which cannot be
//! parallelised) and for short inputs.
//!
//! The block is split into eight 16-bit bit planes; plane `b` holds bit
//! `b` of every state byte, with row `r`, column `c` at bit `4r + c`. The
//! planes are kept packed four to a `u64` (planes 0-3 in `lo`, 4-7 in
//! `hi`, plane `b` in bits `16 (b % 4)..`), so the linear layers work on
//! all planes with a handful of 64-bit operations and the planes are only
//! taken apart for the S-box circuit. No table lookups, no data-dependent
//! branches.

use std::ops::BitXorAssign;

use super::bits::{row_major, transpose8};
use super::sbox;

/// One block in the packed single-block layout.
#[derive(Clone, Copy, Default)]
pub(super) struct Narrow {
    lo: u64,
    hi: u64,
}

impl BitXorAssign for Narrow {
    #[inline]
    fn bitxor_assign(&mut self, rhs: Self) {
        self.lo ^= rhs.lo;
        self.hi ^= rhs.hi;
    }
}

/// `ROW_MASKS[r]` selects row `r` (one nibble) in each of the four planes of a
/// packed `u64`.
const ROW_MASKS: [u64; 4] = [
    0x000f_000f_000f_000f,
    0x00f0_00f0_00f0_00f0,
    0x0f00_0f00_0f00_0f00,
    0xf000_f000_f000_f000,
];

impl Narrow {
    /// Converts a block to the packed layout.
    #[inline]
    pub(super) fn pack(block: &[u8; 16]) -> Self {
        let rows: [u8; 16] = std::array::from_fn(|q| block[row_major(q)]);
        let low = transpose8(u64::from_le_bytes(std::array::from_fn(|k| rows[k]))).to_le_bytes();
        let high =
            transpose8(u64::from_le_bytes(std::array::from_fn(|k| rows[k + 8]))).to_le_bytes();
        // Plane b is the 16-bit value low[b] | high[b] << 8.
        let interleave = |first: usize| {
            u64::from_le_bytes(std::array::from_fn(|i| {
                let b = first + i / 2;
                if i % 2 == 0 { low[b] } else { high[b] }
            }))
        };
        Self {
            lo: interleave(0),
            hi: interleave(4),
        }
    }

    /// Converts back from the packed layout.
    #[inline]
    pub(super) fn unpack(self, block: &mut [u8; 16]) {
        let lo = self.lo.to_le_bytes();
        let hi = self.hi.to_le_bytes();
        let plane_byte = |b: usize, high_half: usize| {
            let bytes = if b < 4 { &lo } else { &hi };
            bytes[2 * (b % 4) + high_half]
        };
        let low = transpose8(u64::from_le_bytes(std::array::from_fn(|b| {
            plane_byte(b, 0)
        })))
        .to_le_bytes();
        let high = transpose8(u64::from_le_bytes(std::array::from_fn(|b| {
            plane_byte(b, 1)
        })))
        .to_le_bytes();
        for k in 0..8 {
            block[row_major(k)] = low[k];
            block[row_major(k + 8)] = high[k];
        }
    }

    /// The eight planes as separate words, plane `b` in the low 16 bits of
    /// word `b`. The bits above are left over from the other planes; the
    /// S-box circuit is bitwise, so they never mix into the low 16 bits and
    /// [`Narrow::from_planes`] masks them off.
    #[inline]
    fn planes(self) -> [u64; 8] {
        let (lo, hi) = (self.lo, self.hi);
        [
            lo,
            lo >> 16,
            lo >> 32,
            lo >> 48,
            hi,
            hi >> 16,
            hi >> 32,
            hi >> 48,
        ]
    }

    #[inline]
    fn from_planes(p: [u64; 8]) -> Self {
        let join = |a: u64, b: u64, c: u64, d: u64| {
            (a & 0xffff) | ((b & 0xffff) << 16) | ((c & 0xffff) << 32) | (d << 48)
        };
        Self {
            lo: join(p[0], p[1], p[2], p[3]),
            hi: join(p[4], p[5], p[6], p[7]),
        }
    }

    /// Broadcasts this single-block value (a round key) to the eight-block
    /// layout of [`super::wide`]: plane `b`, byte `4r + c` is all ones
    /// when bit `b` of the key byte at row `r`, column `c` is set.
    pub(super) fn broadcast(self) -> super::wide::Wide {
        self.planes().map(|plane| {
            // Spread bit q of the 16-bit plane to bit 8q, then turn each
            // 0x01 byte into 0xff.
            let mut x = u128::from(plane & 0xffff);
            x = (x | (x << 56)) & 0x0000_0000_0000_00ff_0000_0000_0000_00ff;
            x = (x | (x << 28)) & 0x0000_000f_0000_000f_0000_000f_0000_000f;
            x = (x | (x << 14)) & 0x0003_0003_0003_0003_0003_0003_0003_0003;
            x = (x | (x << 7)) & 0x0101_0101_0101_0101_0101_0101_0101_0101;
            (x << 8).wrapping_sub(x)
        })
    }

    #[inline]
    fn map(self, f: impl Fn(u64) -> u64) -> Self {
        Self {
            lo: f(self.lo),
            hi: f(self.hi),
        }
    }

    #[inline]
    fn sub_bytes(self) -> Self {
        let mut planes = self.planes();
        sbox::sub_bytes(&mut planes);
        Self::from_planes(planes)
    }

    #[inline]
    fn inv_sub_bytes(self) -> Self {
        let mut planes = self.planes();
        sbox::inv_sub_bytes(&mut planes);
        Self::from_planes(planes)
    }

    /// Multiplication by 2 in GF(2^8): plane `b` moves to `b + 1` and
    /// plane 7 is folded back into planes 0, 1, 3 and 4.
    #[inline]
    fn xtime(self) -> Self {
        let top = self.hi >> 48;
        Self {
            lo: ((self.lo << 16) | top) ^ (top << 16) ^ (top << 48),
            hi: ((self.hi << 16) | (self.lo >> 48)) ^ top,
        }
    }

    #[inline]
    fn mix_columns(self) -> Self {
        let next = self.map(rotate_rows_1);
        let mut t = self;
        t ^= next;
        let mut out = t.xtime();
        out ^= next;
        out ^= t.map(rotate_rows_2);
        out
    }

    #[inline]
    fn inv_mix_columns(self) -> Self {
        let mut v = self;
        v ^= self.map(rotate_rows_2);
        let mut s = self;
        s ^= v.xtime().xtime();
        s.mix_columns()
    }
}

/// In every plane, row `r` takes the value of row `r + 1` (mod 4).
#[inline]
fn rotate_rows_1(x: u64) -> u64 {
    ((x >> 4) & 0x0fff_0fff_0fff_0fff) | ((x << 12) & 0xf000_f000_f000_f000)
}

/// In every plane, row `r` takes the value of row `r + 2` (mod 4).
#[inline]
fn rotate_rows_2(x: u64) -> u64 {
    ((x >> 8) & 0x00ff_00ff_00ff_00ff) | ((x << 8) & 0xff00_ff00_ff00_ff00)
}

/// `ShiftRows`: row `r` rotates `r` columns towards column 0.
#[inline]
fn shift_rows(x: u64) -> u64 {
    let mut out = x & ROW_MASKS[0];
    for (r, &mask) in (1u32..).zip(&ROW_MASKS[1..]) {
        let lane = x & mask;
        out |= ((lane >> r) | (lane << (4 - r))) & mask;
    }
    out
}

/// `InvShiftRows`: row `r` rotates `r` columns the other way.
#[inline]
fn inv_shift_rows(x: u64) -> u64 {
    let mut out = x & ROW_MASKS[0];
    for (r, &mask) in (1u32..).zip(&ROW_MASKS[1..]) {
        let lane = x & mask;
        out |= ((lane << r) | (lane >> (4 - r))) & mask;
    }
    out
}

/// Encrypts one block with `keys`, the `Nr + 1` round keys.
#[inline]
pub(super) fn encrypt(mut s: Narrow, keys: &[Narrow]) -> Narrow {
    debug_assert!(super::key::round_key_count_valid(keys.len()));
    let Some((first, rest)) = keys.split_first() else {
        return s;
    };
    let Some((last, middle)) = rest.split_last() else {
        return s;
    };
    s ^= *first;
    for key in middle {
        s = s.sub_bytes().map(shift_rows).mix_columns();
        s ^= *key;
    }
    s = s.sub_bytes().map(shift_rows);
    s ^= *last;
    s
}

/// Decrypts one block with the inverse cipher (FIPS 197 §5.3).
#[inline]
pub(super) fn decrypt(mut s: Narrow, keys: &[Narrow]) -> Narrow {
    debug_assert!(super::key::round_key_count_valid(keys.len()));
    let Some((first, rest)) = keys.split_first() else {
        return s;
    };
    let Some((last, middle)) = rest.split_last() else {
        return s;
    };
    s ^= *last;
    for key in middle.iter().rev() {
        s = s.map(inv_shift_rows).inv_sub_bytes();
        s ^= *key;
        s = s.inv_mix_columns();
    }
    s = s.map(inv_shift_rows).inv_sub_bytes();
    s ^= *first;
    s
}
