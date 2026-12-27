//! Small helpers: hex encoding, constant-time comparison and best-effort
//! wiping of secret state.

use std::hint::black_box;

/// Encodes `bytes` as a lowercase hexadecimal string, two digits per byte.
///
/// # Examples
///
/// ```
/// assert_eq!(pdfc_crypto::to_hex(&[0x00, 0xab, 0x7f]), "00ab7f");
/// ```
#[must_use]
pub fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &byte in bytes {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    debug_assert_eq!(out.len(), 2 * bytes.len());
    out
}

/// Compares two byte strings without an early exit on the first difference.
///
/// The running time depends only on the lengths, which are treated as
/// public: slices of different lengths compare unequal immediately. Use it
/// to compare a computed password hash or MAC-like value with a stored one.
///
/// # Examples
///
/// ```
/// use pdfc_crypto::constant_time_eq;
/// assert!(constant_time_eq(b"owner", b"owner"));
/// assert!(!constant_time_eq(b"owner", b"Owner"));
/// assert!(!constant_time_eq(b"owner", b"own"));
/// ```
#[must_use]
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b) {
        diff |= black_box(x ^ y);
    }
    black_box(diff) == 0
}

/// Overwrites `values` with zeros in a way the optimiser cannot drop as a
/// dead store: the cleared memory is passed to [`black_box`] afterwards.
///
/// This is best effort. It clears this one copy; copies the compiler made
/// in registers or on the stack earlier are out of reach without `unsafe`.
pub(crate) fn wipe<T: Copy + Default>(values: &mut [T]) {
    for value in values.iter_mut() {
        *value = T::default();
    }
    black_box(values);
}
