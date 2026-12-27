//! Adler-32 checksum as defined by RFC 1950 section 8.2.
//!
//! On x86-64 the work is done by the AVX2 / AVX-512BW kernels in
//! [`crate::simd::adler32`] when the CPU has them. On little-endian `AArch64`,
//! Rust 1.98 and later can use NEON dot products for checksums and stored blocks.

/// Largest prime below 2^16.
pub(crate) const MODULUS: u32 = 65_521;

/// Bytes processed per step in independent lanes, which compilers turn into
/// SIMD additions.
const LANES: usize = 32;

/// Blocks of `LANES` bytes summed before the lane sums are folded and
/// reduced. Each `b` lane grows to at most `255 * n * (n - 1) / 2`, which
/// stays below 2^32 for `n = 4096`.
const BLOCKS_PER_RUN: usize = 4096;

// The lane sums of one run cannot overflow their 32-bit lanes.
const _: () = assert!(255 * (BLOCKS_PER_RUN as u64) * (BLOCKS_PER_RUN as u64 - 1) / 2 < 1 << 32);
const _: () = assert!(255 * (BLOCKS_PER_RUN as u64) < 1 << 32);

/// Inputs shorter than this skip the SIMD kernels.
#[cfg(target_arch = "x86_64")]
const SIMD_LENGTH_MIN: usize = 64;

/// Advances the two Adler-32 sums over `data`.
fn update(a: u32, b: u32, data: &[u8]) -> (u32, u32) {
    #[cfg(target_arch = "x86_64")]
    if data.len() >= SIMD_LENGTH_MIN
        && let Some(sums) = crate::simd::adler32::update(a, b, data)
    {
        return sums;
    }
    #[cfg(all(target_arch = "aarch64", pdfc_dotprod, target_endian = "little"))]
    if data.len() >= 256
        && std::arch::is_aarch64_feature_detected!("dotprod")
        && std::arch::is_aarch64_feature_detected!("neon")
    {
        // SAFETY: Both instruction sets were checked above.
        #[allow(unsafe_code)]
        return unsafe { arm::accumulate::<false>(a, b, data, &mut []) };
    }
    update_portable(a, b, data)
}

/// Advances the two Adler-32 sums over `data` without SIMD. The sums must
/// be reduced (below 65521) on entry and are reduced on exit.
pub(crate) fn update_portable(mut a: u32, mut b: u32, data: &[u8]) -> (u32, u32) {
    debug_assert!(a < MODULUS && b < MODULUS);
    let modulus = u64::from(MODULUS);
    let (runs, rest) = data.as_chunks::<{ LANES * BLOCKS_PER_RUN }>();
    let fold = |a: u32, b: u32, run: &[u8]| -> (u32, u32) {
        // Lane i sums bytes i, i + LANES, ... ; `lane_b` accumulates the lane
        // sums before each block, so after the run byte j of block k has
        // been counted (blocks - 1 - k) times in `lane_b`.
        let mut lane_a = [0u32; LANES];
        let mut lane_b = [0u32; LANES];
        let (blocks, blocks_rest) = run.as_chunks::<LANES>();
        for block in blocks {
            for ((la, lb), &x) in lane_a.iter_mut().zip(lane_b.iter_mut()).zip(block) {
                *lb += *la;
                *la += u32::from(x);
            }
        }
        let len = (run.len() - blocks_rest.len()) as u64;
        let mut sum_a = u64::from(a);
        let mut sum_b = u64::from(b) + len * u64::from(a);
        for (i, (&la, &lb)) in lane_a.iter().zip(&lane_b).enumerate() {
            sum_a += u64::from(la);
            sum_b += LANES as u64 * u64::from(lb) + (LANES - i) as u64 * u64::from(la);
        }
        let mut a = (sum_a % modulus) as u32;
        let mut b = (sum_b % modulus) as u32;
        for &x in blocks_rest {
            a += u32::from(x);
            b += a;
        }
        (a % MODULUS, b % MODULUS)
    };
    for run in runs {
        (a, b) = fold(a, b, run);
    }
    let (a, b) = fold(a, b, rest);
    debug_assert!(a < MODULUS && b < MODULUS);
    (a, b)
}

/// Computes the Adler-32 checksum (the zlib trailer checksum) of `data`.
///
/// # Examples
///
/// ```
/// assert_eq!(pdfc_flate::adler32(b"Wikipedia"), 0x11E6_0398);
/// ```
#[must_use]
pub fn adler32(data: &[u8]) -> u32 {
    let mut hasher = Adler32::new();
    hasher.update(data);
    hasher.finalize()
}

/// Incremental Adler-32 hasher for data that arrives in pieces.
///
/// # Examples
///
/// ```
/// let mut hasher = pdfc_flate::Adler32::new();
/// hasher.update(b"Wiki");
/// hasher.update(b"pedia");
/// assert_eq!(hasher.finalize(), 0x11E6_0398);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Adler32 {
    /// Sum of all bytes plus one, modulo 65521.
    a: u32,
    /// Sum of the successive values of `a`, modulo 65521.
    b: u32,
}

impl Adler32 {
    /// Creates a hasher for the empty input (checksum value 1).
    #[must_use]
    pub const fn new() -> Self {
        Self { a: 1, b: 0 }
    }

    /// Feeds `data` into the checksum.
    pub fn update(&mut self, data: &[u8]) {
        (self.a, self.b) = update(self.a, self.b, data);
        debug_assert!(self.a < MODULUS && self.b < MODULUS);
    }

    #[cfg(all(target_arch = "aarch64", pdfc_dotprod, target_endian = "little"))]
    #[target_feature(enable = "neon,dotprod")]
    pub(crate) fn copy_update(&mut self, data: &[u8], dst: &mut [u8]) {
        assert_eq!(data.len(), dst.len());
        (self.a, self.b) = arm::accumulate::<true>(self.a, self.b, data, dst);
    }

    /// Returns the Adler-32 of everything fed so far. The hasher is not
    /// reset, so more data may still be added afterwards.
    #[must_use]
    pub const fn finalize(&self) -> u32 {
        (self.b << 16) | self.a
    }
}

impl Default for Adler32 {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(all(target_arch = "aarch64", pdfc_dotprod, target_endian = "little"))]
// build.rs enables this module only where the dot-product intrinsics are stable.
#[clippy::msrv = "1.98"]
mod arm {
    use super::{MODULUS, update_portable};
    use core::arch::aarch64::{
        vaddq_u32, vaddvq_u32, vcombine_u8, vcreate_u8, vdotq_u32, vdupq_n_u8, vdupq_n_u32,
    };

    const WIDTH: usize = 64;
    const BLOCKS: usize = 1024;
    const _: () =
        assert!(255 * (WIDTH / 4) as u64 * BLOCKS as u64 * (BLOCKS - 1) as u64 / 2 < 1 << 32);
    const _: () = assert!(255 * WIDTH as u64 * WIDTH as u64 * (BLOCKS as u64) < 1 << 32);

    #[target_feature(enable = "neon")]
    fn vector(bytes: [u8; 16]) -> core::arch::aarch64::uint8x16_t {
        let word = u128::from_le_bytes(bytes);
        vcombine_u8(vcreate_u8(word as u64), vcreate_u8((word >> 64) as u64))
    }

    #[target_feature(enable = "dotprod,neon")]
    pub(super) fn accumulate<const COPY: bool>(
        mut a: u32,
        mut b: u32,
        data: &[u8],
        dst: &mut [u8],
    ) -> (u32, u32) {
        debug_assert!(!COPY || dst.len() == data.len());
        let weights = core::array::from_fn::<_, 4, _>(|i| {
            let bytes = core::array::from_fn(|j| (WIDTH - i * 16 - j) as u8);
            vector(bytes)
        });
        let ones = vdupq_n_u8(1);
        let (blocks, tail) = data.as_chunks::<WIDTH>();
        let mut offset = 0;
        for run in blocks.chunks(BLOCKS) {
            let mut sums = [vdupq_n_u32(0); 4];
            let mut weighted = [vdupq_n_u32(0); 4];
            let mut previous = vdupq_n_u32(0);
            for block in run {
                // Each earlier byte contributes once per byte in this block.
                let pair0 = vaddq_u32(sums[0], sums[1]);
                let pair1 = vaddq_u32(sums[2], sums[3]);
                previous = vaddq_u32(previous, vaddq_u32(pair0, pair1));
                for (i, part) in block.as_chunks::<16>().0.iter().enumerate() {
                    let v = vector(*part);
                    sums[i] = vdotq_u32(sums[i], v, ones);
                    weighted[i] = vdotq_u32(weighted[i], v, weights[i]);
                }
                if COPY {
                    dst[offset..offset + WIDTH].copy_from_slice(block);
                }
                offset += WIDTH;
            }
            // The previous-block sum fits per lane but needs a wide reduction.
            let prior = core::arch::aarch64::vaddlvq_u32(previous);
            let total = |lanes: [_; 4]| {
                u64::from(vaddvq_u32(vaddq_u32(
                    vaddq_u32(lanes[0], lanes[1]),
                    vaddq_u32(lanes[2], lanes[3]),
                )))
            };
            let modulus = u64::from(MODULUS);
            b = ((u64::from(b)
                + WIDTH as u64 * (run.len() as u64 * u64::from(a) + prior)
                + total(weighted))
                % modulus) as u32;
            a = ((u64::from(a) + total(sums)) % modulus) as u32;
        }
        if COPY {
            dst[offset..].copy_from_slice(tail);
        }
        update_portable(a, b, tail)
    }
}
