//! Vector loads and stores through fixed-size arrays: the only raw memory
//! accesses of the x86-64 SSE2 kernels. SSE2 is part of the x86-64
//! baseline, so these need no runtime feature check.

use core::arch::x86_64::{
    __m128i, _mm_loadl_epi64, _mm_loadu_si128, _mm_storel_epi64, _mm_storeu_si128,
};

/// Loads eight bytes into the low half of a vector; the high half is zero.
#[inline]
#[allow(unsafe_code)]
pub(crate) fn load_u8x8(from: &[u8; 8]) -> __m128i {
    // SAFETY: `from` is eight readable bytes, and `movq` reads exactly
    // eight bytes with no alignment requirement.
    unsafe { _mm_loadl_epi64(from.as_ptr().cast()) }
}

/// Loads sixteen bytes.
#[inline]
#[allow(unsafe_code)]
pub(crate) fn load_u8x16(from: &[u8; 16]) -> __m128i {
    // SAFETY: `from` is sixteen readable bytes; the load is unaligned.
    unsafe { _mm_loadu_si128(from.as_ptr().cast()) }
}

/// Loads eight 16-bit values.
#[inline]
#[allow(unsafe_code)]
pub(crate) fn load_u16x8(from: &[u16; 8]) -> __m128i {
    // SAFETY: `from` is sixteen readable bytes; the load is unaligned.
    unsafe { _mm_loadu_si128(from.as_ptr().cast()) }
}

/// Stores the low eight bytes of a vector.
#[inline]
#[allow(unsafe_code)]
pub(crate) fn store_u8x8(to: &mut [u8; 8], value: __m128i) {
    // SAFETY: `to` is eight writable bytes, and `movq` writes exactly
    // eight bytes with no alignment requirement.
    unsafe { _mm_storel_epi64(to.as_mut_ptr().cast(), value) }
}

/// Stores sixteen bytes.
#[inline]
#[allow(unsafe_code)]
pub(crate) fn store_u8x16(to: &mut [u8; 16], value: __m128i) {
    // SAFETY: `to` is sixteen writable bytes; the store is unaligned.
    unsafe { _mm_storeu_si128(to.as_mut_ptr().cast(), value) }
}

/// Loads four 32-bit values.
#[inline]
#[allow(unsafe_code)]
pub(crate) fn load_u32x4(from: &[u32; 4]) -> __m128i {
    // SAFETY: `from` is sixteen readable bytes; the load is unaligned.
    unsafe { _mm_loadu_si128(from.as_ptr().cast()) }
}

/// Stores four 32-bit values.
#[inline]
#[allow(unsafe_code)]
pub(crate) fn store_u32x4(to: &mut [u32; 4], value: __m128i) {
    // SAFETY: `to` is sixteen writable bytes; the store is unaligned.
    unsafe { _mm_storeu_si128(to.as_mut_ptr().cast(), value) }
}
