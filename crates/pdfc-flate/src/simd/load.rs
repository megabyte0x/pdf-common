//! Vector loads from fixed-size byte arrays.
//!
//! The safe way to build a vector, from eight-byte words with the
//! `_mm*_set_epi64*` constructors, is not reliably merged into one load by
//! the compiler (it emits several loads plus shuffles, which halves the
//! throughput of the checksum loops). These helpers use the unaligned load
//! instructions instead. Each takes a reference to an array of exactly the
//! vector's size, so the read is always in bounds.

use core::arch::x86_64::{__m128i, __m256i, _mm_loadu_si128, _mm256_loadu_si256};
#[cfg(pdfc_avx512)]
use core::arch::x86_64::{__m512i, _mm512_loadu_si512};

/// Loads 16 bytes.
#[target_feature(enable = "sse2")]
#[inline]
#[allow(unsafe_code)]
pub(crate) fn load128(bytes: &[u8; 16]) -> __m128i {
    // SAFETY: `bytes` refers to 16 initialised, readable bytes, exactly the
    // width of the load, and `_mm_loadu_si128` has no alignment requirement.
    unsafe { _mm_loadu_si128(bytes.as_ptr().cast()) }
}

/// Loads 32 bytes.
#[target_feature(enable = "avx")]
#[inline]
#[allow(unsafe_code)]
pub(crate) fn load256(bytes: &[u8; 32]) -> __m256i {
    // SAFETY: `bytes` refers to 32 initialised, readable bytes, exactly the
    // width of the load, and `_mm256_loadu_si256` has no alignment
    // requirement.
    unsafe { _mm256_loadu_si256(bytes.as_ptr().cast()) }
}

/// Loads 64 bytes.
#[cfg(pdfc_avx512)]
#[allow(clippy::incompatible_msrv)]
#[target_feature(enable = "avx512f")]
#[inline]
#[allow(unsafe_code)]
pub(crate) fn load512(bytes: &[u8; 64]) -> __m512i {
    // SAFETY: `bytes` refers to 64 initialised, readable bytes, exactly the
    // width of the load, and `_mm512_loadu_si512` has no alignment
    // requirement.
    unsafe { _mm512_loadu_si512(bytes.as_ptr().cast()) }
}
