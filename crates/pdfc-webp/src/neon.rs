//! Vector loads and stores through fixed-size arrays: the only raw memory
//! accesses of the NEON kernels.

use core::arch::aarch64::{
    uint8x8_t, uint8x16_t, uint16x8_t, vld1_u8, vld1q_u8, vld1q_u16, vst1q_u8,
};

/// Loads eight bytes into the low half of a vector.
#[inline]
#[target_feature(enable = "neon")]
#[allow(unsafe_code)]
pub(crate) fn load_u8x8(from: &[u8; 8]) -> uint8x8_t {
    // SAFETY: `from` is eight readable bytes; the load needs no alignment.
    unsafe { vld1_u8(from.as_ptr()) }
}

/// Loads sixteen bytes.
#[inline]
#[target_feature(enable = "neon")]
#[allow(unsafe_code)]
pub(crate) fn load_u8x16(from: &[u8; 16]) -> uint8x16_t {
    // SAFETY: `from` is sixteen readable bytes; the load needs no alignment.
    unsafe { vld1q_u8(from.as_ptr()) }
}

/// Loads eight 16-bit values.
#[inline]
#[target_feature(enable = "neon")]
#[allow(unsafe_code)]
pub(crate) fn load_u16x8(from: &[u16; 8]) -> uint16x8_t {
    // SAFETY: `from` is eight readable values, aligned for their type.
    unsafe { vld1q_u16(from.as_ptr()) }
}

/// Stores sixteen bytes.
#[inline]
#[target_feature(enable = "neon")]
#[allow(unsafe_code)]
pub(crate) fn store_u8x16(to: &mut [u8; 16], value: uint8x16_t) {
    // SAFETY: `to` is sixteen writable bytes; the store needs no alignment.
    unsafe { vst1q_u8(to.as_mut_ptr(), value) }
}
