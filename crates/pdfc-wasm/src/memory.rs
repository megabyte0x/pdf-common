//! The one place where pointers from JavaScript become slices, and slices
//! become buffers that JavaScript frees.

use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::ptr::{self, NonNull};

use crate::failure::Failure;
use crate::{STATUS_INVALID, STATUS_OK};

/// Size of an output descriptor (`u32` pointer, `u32` length).
const DESCRIPTOR_LENGTH: usize = 8;
/// Alignment of most buffers (as `Box<[u8]>`).
pub(crate) const BYTE_ALIGN: usize = 1;
/// Alignment of buffers from the rotate allocator.
pub(crate) const ROTATE_ALIGN: usize = 8;

const _: () = assert!(DESCRIPTOR_LENGTH == 2 * size_of::<u32>());
const _: () = assert!(BYTE_ALIGN.is_power_of_two() && ROTATE_ALIGN.is_power_of_two());
// A zero-length allocation returns a dangling `u64` pointer, which must be
// aligned for every allocator here.
const _: () = assert!(BYTE_ALIGN <= align_of::<u64>() && ROTATE_ALIGN <= align_of::<u64>());

/// Allocates `length` zeroed bytes with `align`; null on failure. A zero
/// length yields a dangling, non-null pointer that must not be read.
pub(crate) fn allocate(length: usize, align: usize) -> *mut u8 {
    // `align` is always one of this module's constants, never caller input.
    assert!(align == BYTE_ALIGN || align == ROTATE_ALIGN);
    if length == 0 {
        return NonNull::<u64>::dangling().as_ptr().cast();
    }
    let Ok(layout) = Layout::from_size_align(length, align) else {
        return ptr::null_mut();
    };
    #[allow(unsafe_code)]
    // SAFETY: `layout` has a non-zero size, as `alloc_zeroed` requires.
    unsafe {
        alloc_zeroed(layout)
    }
}

/// Frees a buffer obtained from [`allocate`] with the same `length` and `align`.
///
/// # Safety
/// `pointer` must come from `allocate(length, align)` (or be null) and must
/// not be used afterwards.
#[allow(unsafe_code)]
pub(crate) unsafe fn release(pointer: *mut u8, length: usize, align: usize) {
    assert!(align == BYTE_ALIGN || align == ROTATE_ALIGN);
    if pointer.is_null() || length == 0 {
        return;
    }
    if let Ok(layout) = Layout::from_size_align(length, align) {
        // SAFETY: per this function's contract the block was allocated by the
        // global allocator with exactly this layout.
        unsafe { dealloc(pointer, layout) };
    }
}

/// Copies `output` into a fresh buffer from `allocate(.., align)` and writes
/// its descriptor to `result`. Returns the status code.
///
/// # Safety
/// `result` must be valid for writing [`DESCRIPTOR_LENGTH`] bytes.
#[allow(unsafe_code)]
#[cfg(feature = "pages")]
pub(crate) unsafe fn publish(output: &[u8], align: usize, result: *mut u8) -> i32 {
    // Every caller rejects a null `result` with a status code first.
    assert!(!result.is_null());
    let buffer = allocate(output.len(), align);
    if buffer.is_null() {
        return STATUS_INVALID;
    }
    let mut descriptor = [0_u8; DESCRIPTOR_LENGTH];
    descriptor[..4].copy_from_slice(&(buffer as usize as u32).to_le_bytes());
    descriptor[4..].copy_from_slice(&(output.len() as u32).to_le_bytes());
    // SAFETY: `buffer` was just allocated with room for `output.len()` bytes
    // and cannot overlap `output`; `result` is writable for the descriptor
    // per this function's contract and is a separate allocation.
    unsafe {
        ptr::copy_nonoverlapping(output.as_ptr(), buffer, output.len());
        ptr::copy_nonoverlapping(descriptor.as_ptr(), result, DESCRIPTOR_LENGTH);
    }
    STATUS_OK
}

/// Hands `output` itself to the caller (no copy) and writes its descriptor.
/// The buffer is freed later with `release(.., BYTE_ALIGN)`, which matches
/// the layout of a `Box<[u8]>`.
///
/// # Safety
/// `result` must be valid for writing [`DESCRIPTOR_LENGTH`] bytes.
#[allow(unsafe_code)]
pub(crate) unsafe fn publish_owned(output: Vec<u8>, result: *mut u8) -> i32 {
    // Every caller rejects a null `result` with a status code first.
    assert!(!result.is_null());
    let boxed = output.into_boxed_slice();
    let length = boxed.len();
    let buffer = Box::into_raw(boxed).cast::<u8>();
    let mut descriptor = [0_u8; DESCRIPTOR_LENGTH];
    descriptor[..4].copy_from_slice(&(buffer as usize as u32).to_le_bytes());
    descriptor[4..].copy_from_slice(&(length as u32).to_le_bytes());
    // SAFETY: `result` is writable for the descriptor per this function's
    // contract and does not overlap the local `descriptor`.
    unsafe { ptr::copy_nonoverlapping(descriptor.as_ptr(), result, DESCRIPTOR_LENGTH) };
    STATUS_OK
}

/// Borrows `length` bytes at `pointer` as a slice.
///
/// # Safety
/// `pointer` must be non-null and valid for reads of `length` bytes for the
/// returned lifetime, with no concurrent writes.
#[allow(unsafe_code)]
pub(crate) unsafe fn input_slice<'a>(pointer: *const u8, length: usize) -> &'a [u8] {
    // Every caller rejects a null `pointer` with a status code first.
    assert!(!pointer.is_null());
    if length == 0 {
        return &[];
    }
    // SAFETY: guaranteed by this function's contract.
    unsafe { std::slice::from_raw_parts(pointer, length) }
}

/// Runs `job` on the request at `request` and hands its answer to the
/// caller: the result with [`STATUS_OK`], or the reason as UTF-8 text with
/// the status of the failure. Either way the caller frees the buffer.
///
/// # Safety
/// `request` must be null or readable for `length` bytes, and `result` null
/// or writable for [`DESCRIPTOR_LENGTH`] bytes.
#[allow(unsafe_code)]
pub(crate) unsafe fn serve(
    request: *const u8,
    length: usize,
    result: *mut u8,
    job: fn(&[u8]) -> Result<Vec<u8>, Failure>,
) -> i32 {
    if length > isize::MAX as usize || request.is_null() || result.is_null() {
        return STATUS_INVALID;
    }
    // SAFETY: non-null and readable for `length` bytes per the contract.
    let request = unsafe { input_slice(request, length) };
    let (status, answer) = match job(request) {
        Ok(answer) => (STATUS_OK, answer),
        Err(failure) => (failure.status(), failure.into_message()),
    };
    // SAFETY: `result` is non-null and writable for the descriptor.
    let published = unsafe { publish_owned(answer, result) };
    assert_eq!(published, STATUS_OK);
    status
}
