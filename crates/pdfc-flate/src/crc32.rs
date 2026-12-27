//! CRC-32 as used by ZIP, gzip and PNG (ISO 3309 / ITU-T V.42, reflected
//! polynomial `0xEDB88320`).
//!
//! On x86-64 CPUs with carry-less multiplication the work is done by the
//! folding kernels in [`crate::simd::crc32`]. The portable code uses lookup
//! tables generated at compile time: slicing-by-16 for short inputs and
//! four interleaved slicing-by-8 lanes, joined by polynomial
//! multiplication, for long ones.

/// Reflected CRC-32 generator polynomial.
const POLYNOMIAL: u32 = 0xEDB8_8320;

/// Number of bytes folded per step of the main loop.
const SLICES: usize = 16;

/// `TABLES[0]` is the classic byte-at-a-time table; `TABLES[k][b]` is the CRC
/// contribution of byte `b` followed by `k` zero bytes.
static TABLES: [[u32; 256]; SLICES] = build_tables();

const fn build_tables() -> [[u32; 256]; SLICES] {
    let mut tables = [[0u32; 256]; SLICES];
    let mut byte = 0;
    while byte < 256 {
        let mut crc = byte as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 == 0 {
                crc >> 1
            } else {
                (crc >> 1) ^ POLYNOMIAL
            };
            bit += 1;
        }
        tables[0][byte] = crc;
        byte += 1;
    }
    let mut slice = 1;
    while slice < SLICES {
        let mut byte = 0;
        while byte < 256 {
            let previous = tables[slice - 1][byte];
            tables[slice][byte] = (previous >> 8) ^ tables[0][(previous & 0xff) as usize];
            byte += 1;
        }
        slice += 1;
    }
    tables
}

/// Bytes per lane in the four-lane loop used for long inputs.
const LANE: usize = 8192;

/// Number of independent lanes processed together.
const LANES: usize = 4;

// `update_serial` unrolls exactly sixteen table lookups per block and
// `update_portable` exactly four lanes of whole eight-byte words.
const _: () = assert!(SLICES == 16);
const _: () = assert!(LANES == 4 && LANE.is_multiple_of(8));

/// `x^(8 * LANE) mod P` in reflected form: multiplying a CRC register by it
/// has the same effect as feeding it `LANE` zero bytes.
const LANE_SHIFT: u32 = x_pow(8 * LANE as u64);

/// Multiplies two polynomials modulo the CRC polynomial, both in reflected
/// form (bit 31 holds the coefficient of `x^0`).
const fn mul_mod_p(a: u32, mut b: u32) -> u32 {
    let mut product = 0;
    let mut bit = 1u32 << 31;
    while bit != 0 {
        if a & bit != 0 {
            product ^= b;
        }
        b = if b & 1 == 0 {
            b >> 1
        } else {
            (b >> 1) ^ POLYNOMIAL
        };
        bit >>= 1;
    }
    product
}

/// `x^n mod P` in reflected form, by square-and-multiply.
pub(crate) const fn x_pow(mut n: u64) -> u32 {
    let mut result = 1u32 << 31; // x^0
    let mut square = 1u32 << 30; // x^1
    while n != 0 {
        if n & 1 != 0 {
            result = mul_mod_p(result, square);
        }
        square = mul_mod_p(square, square);
        n >>= 1;
    }
    result
}

/// Folds eight bytes into a CRC register with slicing-by-8.
#[inline]
fn step8(state: u32, bytes: &[u8]) -> u32 {
    let t = &TABLES;
    let mut word = [0u8; 8];
    word.copy_from_slice(&bytes[..8]);
    let word = u64::from_le_bytes(word) ^ u64::from(state);
    let byte = |index: u32| ((word >> (8 * index)) & 0xff) as usize;
    t[7][byte(0)]
        ^ t[6][byte(1)]
        ^ t[5][byte(2)]
        ^ t[4][byte(3)]
        ^ t[3][byte(4)]
        ^ t[2][byte(5)]
        ^ t[1][byte(6)]
        ^ t[0][byte(7)]
}

/// Inputs shorter than this skip the SIMD kernels.
#[cfg(target_arch = "x86_64")]
const SIMD_LENGTH_MIN: usize = 64;

/// Advances a pre-inverted CRC register over `data`.
fn update(state: u32, data: &[u8]) -> u32 {
    #[cfg(target_arch = "x86_64")]
    if data.len() >= SIMD_LENGTH_MIN
        && let Some(state) = crate::simd::crc32::update(state, data)
    {
        return state;
    }
    #[cfg(target_arch = "aarch64")]
    if let Some(state) = arm::update(state, data) {
        return state;
    }
    update_portable(state, data)
}

#[cfg(target_arch = "aarch64")]
mod arm;

/// Advances a pre-inverted CRC register over `data` without SIMD.
///
/// Long inputs are processed `LANES * LANE` bytes at a time as four
/// independent CRCs (the first continuing from `state`, the others from
/// zero), which the CPU can overlap; the lane results are then joined using
/// `crc(A || B) = crc(A) * x^(8|B|) + crc_0(B)`.
fn update_portable(mut state: u32, data: &[u8]) -> u32 {
    let (groups, tail) = data.as_chunks::<{ LANES * LANE }>();
    debug_assert!(tail.len() < LANES * LANE);
    for group in groups {
        let (a, rest) = group.split_at(LANE);
        let (b, rest) = rest.split_at(LANE);
        let (c, d) = rest.split_at(LANE);
        let mut lanes = [state, 0, 0, 0];
        let words = a
            .as_chunks::<8>()
            .0
            .iter()
            .zip(b.as_chunks::<8>().0)
            .zip(c.as_chunks::<8>().0)
            .zip(d.as_chunks::<8>().0);
        for (((wa, wb), wc), wd) in words {
            lanes[0] = step8(lanes[0], wa);
            lanes[1] = step8(lanes[1], wb);
            lanes[2] = step8(lanes[2], wc);
            lanes[3] = step8(lanes[3], wd);
        }
        state = lanes[0];
        for &lane in &lanes[1..] {
            state = mul_mod_p(state, LANE_SHIFT) ^ lane;
        }
    }
    update_serial(state, tail)
}

/// Advances a pre-inverted CRC register over `data` with slicing-by-16.
pub(crate) fn update_serial(mut state: u32, data: &[u8]) -> u32 {
    let t = &TABLES;
    let (blocks, blocks_rest) = data.as_chunks::<SLICES>();
    for block in blocks {
        let mut lo = [0u8; 8];
        let mut hi = [0u8; 8];
        lo.copy_from_slice(&block[..8]);
        hi.copy_from_slice(&block[8..]);
        let lo = u64::from_le_bytes(lo) ^ u64::from(state);
        let hi = u64::from_le_bytes(hi);
        let byte = |word: u64, index: u32| ((word >> (8 * index)) & 0xff) as usize;
        state = t[15][byte(lo, 0)]
            ^ t[14][byte(lo, 1)]
            ^ t[13][byte(lo, 2)]
            ^ t[12][byte(lo, 3)]
            ^ t[11][byte(lo, 4)]
            ^ t[10][byte(lo, 5)]
            ^ t[9][byte(lo, 6)]
            ^ t[8][byte(lo, 7)]
            ^ t[7][byte(hi, 0)]
            ^ t[6][byte(hi, 1)]
            ^ t[5][byte(hi, 2)]
            ^ t[4][byte(hi, 3)]
            ^ t[3][byte(hi, 4)]
            ^ t[2][byte(hi, 5)]
            ^ t[1][byte(hi, 6)]
            ^ t[0][byte(hi, 7)];
    }
    for &byte in blocks_rest {
        state = (state >> 8) ^ t[0][((state ^ u32::from(byte)) & 0xff) as usize];
    }
    state
}

/// Computes the CRC-32 (as used by ZIP, gzip and PNG) of `data` in one call.
///
/// # Examples
///
/// ```
/// assert_eq!(pdfc_flate::crc32(b"123456789"), 0xCBF4_3926);
/// ```
#[must_use]
pub fn crc32(data: &[u8]) -> u32 {
    !update(!0, data)
}

/// Incremental CRC-32 hasher for data that arrives in pieces.
///
/// # Examples
///
/// ```
/// let mut hasher = pdfc_flate::Crc32::new();
/// hasher.update(b"1234");
/// hasher.update(b"56789");
/// assert_eq!(hasher.finalize(), pdfc_flate::crc32(b"123456789"));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Crc32 {
    /// The CRC register, kept in inverted form between updates.
    state: u32,
}

impl Crc32 {
    /// Creates a hasher for the empty input.
    #[must_use]
    pub const fn new() -> Self {
        Self { state: !0 }
    }

    /// Feeds `data` into the checksum.
    pub fn update(&mut self, data: &[u8]) {
        self.state = update(self.state, data);
    }

    /// Returns the CRC-32 of everything fed so far. The hasher is not reset,
    /// so more data may still be added afterwards.
    #[must_use]
    pub const fn finalize(&self) -> u32 {
        !self.state
    }
}

impl Default for Crc32 {
    fn default() -> Self {
        Self::new()
    }
}
