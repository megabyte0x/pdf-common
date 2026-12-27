//! Shared helpers for the x86-64 hardware backends.
//!
//! The SIMD load and store intrinsics take raw pointers, so they are
//! `unsafe` to call. These wrappers take references to fixed-size byte
//! arrays instead, which makes every call site safe: a reference to
//! `[u8; N]` is always valid for reading (or, for `&mut`, writing) `N`
//! bytes, and the unaligned forms used here have no alignment requirement.
//! The `_uninit` stores write into memory that may not be initialized
//! yet, such as the spare capacity of a vector. Apart from the views of
//! output buffers that the AES backends hand to these stores, they are
//! the only memory-access `unsafe` in the crate.

use core::arch::x86_64::{__m128i, _mm_loadu_si128, _mm_storeu_si128};
#[cfg(pdfc_avx512)]
#[clippy::msrv = "1.89"]
use core::arch::x86_64::{__m512i, _mm512_loadu_si512, _mm512_storeu_si512};
use std::mem::MaybeUninit;

/// Loads 16 bytes into a vector, byte `i` in lane byte `i`.
#[inline]
#[allow(unsafe_code)]
pub(crate) fn load128(bytes: &[u8; 16]) -> __m128i {
    // SAFETY: `bytes` is a live reference to 16 initialised bytes, and
    // `_mm_loadu_si128` reads exactly 16 bytes with no alignment
    // requirement. SSE2 is part of the x86-64 baseline.
    unsafe { _mm_loadu_si128(bytes.as_ptr().cast()) }
}

/// Stores a vector to 16 bytes, lane byte `i` to byte `i`.
#[inline]
#[allow(unsafe_code)]
pub(crate) fn store128(bytes: &mut [u8; 16], value: __m128i) {
    // SAFETY: `bytes` is a live, exclusive reference to 16 bytes, and
    // `_mm_storeu_si128` writes exactly 16 bytes with no alignment
    // requirement. SSE2 is part of the x86-64 baseline.
    unsafe { _mm_storeu_si128(bytes.as_mut_ptr().cast(), value) }
}

/// Stores a vector to 16 possibly uninitialized bytes, which are all
/// initialized afterwards.
#[inline]
#[allow(unsafe_code)]
pub(crate) fn store128_uninit(bytes: &mut [MaybeUninit<u8>; 16], value: __m128i) {
    // SAFETY: `bytes` is a live, exclusive reference to 16 bytes, which
    // `MaybeUninit` lets us write whatever their state, and
    // `_mm_storeu_si128` writes exactly 16 bytes with no alignment
    // requirement. SSE2 is part of the x86-64 baseline.
    unsafe { _mm_storeu_si128(bytes.as_mut_ptr().cast(), value) }
}

/// Loads 64 bytes into a 512-bit vector.
#[cfg(pdfc_avx512)]
#[clippy::msrv = "1.89"]
#[inline]
#[target_feature(enable = "avx512f")]
#[allow(unsafe_code)]
pub(crate) fn load512(bytes: &[u8; 64]) -> __m512i {
    // SAFETY: `bytes` is a live reference to 64 initialised bytes, and
    // `_mm512_loadu_si512` reads exactly 64 bytes with no alignment
    // requirement. AVX-512F is enabled on this function, so its callers
    // have checked for it.
    unsafe { _mm512_loadu_si512(bytes.as_ptr().cast()) }
}

/// Stores a 512-bit vector to 64 possibly uninitialized bytes, which are
/// all initialized afterwards.
#[cfg(pdfc_avx512)]
#[clippy::msrv = "1.89"]
#[inline]
#[target_feature(enable = "avx512f")]
#[allow(unsafe_code)]
pub(crate) fn store512_uninit(bytes: &mut [MaybeUninit<u8>; 64], value: __m512i) {
    // SAFETY: `bytes` is a live, exclusive reference to 64 bytes, which
    // `MaybeUninit` lets us write whatever their state, and
    // `_mm512_storeu_si512` writes exactly 64 bytes with no alignment
    // requirement. AVX-512F is enabled on this function, so its callers
    // have checked for it.
    unsafe { _mm512_storeu_si512(bytes.as_mut_ptr().cast(), value) }
}
