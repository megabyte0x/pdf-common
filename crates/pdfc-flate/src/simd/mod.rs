//! x86-64 SIMD kernels for the checksums, selected at run time.
//!
//! Every kernel is a safe `#[target_feature]` function that reads its input
//! through ordinary slices. The `unsafe` code is limited to the call into
//! such a function, made right after `is_x86_feature_detected!` has
//! confirmed that the CPU supports every feature the function enables, and
//! to the unaligned vector loads in [`load`], each of which reads exactly
//! the bytes of the array reference it is given. Each kernel has a
//! portable counterpart in the parent module, and the unit tests check that
//! both agree on random inputs of many lengths and alignments.

pub(crate) mod adler32;
pub(crate) mod crc32;
pub(crate) mod load;
