//! # pdfc-wasm
//!
//! A WebAssembly module exposing [`pdfc_ops`] (size analysis, merge and
//! right-angle rotation) through a small C ABI, with no wasm-bindgen glue.
//!
//! The module imports nothing; instantiate it with an empty import object
//! and call the exports below.
//!
//! ## Exports
//! | Symbol | Signature | Notes |
//! | --- | --- | --- |
//! | `size_analyzer_alloc` | `(len) -> ptr` | zeroed buffer, null on failure |
//! | `size_analyzer_dealloc` | `(ptr, len)` | |
//! | `size_analyzer_run` | `(in, in_len, out) -> status` | writes six little-endian `u64`: pages, images, fonts, page content, metadata, other |
//! | `pdf_merge_alloc` / `pdf_merge_dealloc` | as above | also frees merge output |
//! | `pdf_merge_run` | `(in, in_len, out) -> status` | input: `u32 count` + per PDF `u32 len` + bytes; writes `u32 ptr, u32 len` of the output |
//! | `pdf_rotate_alloc` / `pdf_rotate_dealloc` | as above (8-byte aligned) | also frees rotate output |
//! | `pdf_rotate_run` | `(in, in_len, degrees, out) -> status` | writes `u32 ptr, u32 len` of the output |
//!
//! Status codes: `0` success, `1` invalid input or failure, `2` PDF variant
//! (or angle) not supported — the caller should fall back to another engine.
//! Output buffers belong to the caller, who frees them with the matching
//! `*_dealloc` and the length from the descriptor.
//!
//! ## Safety
//! The `unsafe` code here is confined to the exported functions that turn
//! JavaScript-provided pointers into slices and to the allocator wrappers
//! they use. Each block states the contract it relies on. Allocation
//! failure returns a null pointer instead of aborting.
//!
//! Bad arguments from the caller (null pointers, lengths, unreadable PDFs)
//! return a status code: a panic would abort the whole WASM instance. The
//! assertions below only check this module's own invariants.

use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::ptr::{self, NonNull};

use pdfc_ops::merge::{MergeError, merge_pdfs, unpack_inputs};
use pdfc_ops::rotate::{RotateError, rotate_pdf_right_angle};
use pdfc_ops::size::{SizeError, analyze_pdf};

/// Success.
pub const STATUS_OK: i32 = 0;
/// Invalid arguments, unreadable PDF, or any other failure.
pub const STATUS_INVALID: i32 = 1;
/// The PDF variant or the request is deliberately unsupported.
pub const STATUS_UNSUPPORTED: i32 = 2;

/// Size of the size-analyzer result record in bytes.
const SIZE_RESULT_LENGTH: usize = 48;
/// Size of an output descriptor (`u32` pointer, `u32` length).
const DESCRIPTOR_LENGTH: usize = 8;
/// Alignment of buffers from the size and merge allocators (as `Box<[u8]>`).
const BYTE_ALIGN: usize = 1;
/// Alignment of buffers from the rotate allocator.
const ROTATE_ALIGN: usize = 8;

const _: () = assert!(SIZE_RESULT_LENGTH == 6 * size_of::<u64>());
const _: () = assert!(DESCRIPTOR_LENGTH == 2 * size_of::<u32>());
const _: () = assert!(BYTE_ALIGN.is_power_of_two() && ROTATE_ALIGN.is_power_of_two());
// A zero-length allocation returns a dangling `u64` pointer, which must be
// aligned for every allocator here.
const _: () = assert!(BYTE_ALIGN <= align_of::<u64>() && ROTATE_ALIGN <= align_of::<u64>());

/// Allocates `length` zeroed bytes with `align`; null on failure. A zero
/// length yields a dangling, non-null pointer that must not be read.
fn allocate(length: usize, align: usize) -> *mut u8 {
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
unsafe fn release(pointer: *mut u8, length: usize, align: usize) {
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
unsafe fn publish(output: &[u8], align: usize, result: *mut u8) -> i32 {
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
unsafe fn publish_owned(output: Vec<u8>, result: *mut u8) -> i32 {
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
unsafe fn input_slice<'a>(pointer: *const u8, length: usize) -> &'a [u8] {
    // Every caller rejects a null `pointer` with a status code first.
    assert!(!pointer.is_null());
    if length == 0 {
        return &[];
    }
    // SAFETY: guaranteed by this function's contract.
    unsafe { std::slice::from_raw_parts(pointer, length) }
}

/// Allocates a zeroed buffer for size-analyzer input or results.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn size_analyzer_alloc(length: usize) -> *mut u8 {
    allocate(length, BYTE_ALIGN)
}

/// Frees a buffer from [`size_analyzer_alloc`].
///
/// # Safety
/// `pointer` must come from `size_analyzer_alloc(length)` and not be used again.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn size_analyzer_dealloc(pointer: *mut u8, length: usize) {
    // SAFETY: forwarded caller contract.
    unsafe { release(pointer, length, BYTE_ALIGN) };
}

/// Analyzes the PDF at `input_pointer` and writes six little-endian `u64`
/// values (pages, images, fonts, page content, metadata, other streams) to
/// `result_pointer`. Returns a status code.
///
/// # Safety
/// `input_pointer` must be readable for `input_length` bytes and
/// `result_pointer` writable for 48 bytes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn size_analyzer_run(
    input_pointer: *const u8,
    input_length: usize,
    result_pointer: *mut u8,
) -> i32 {
    if input_length > isize::MAX as usize || input_pointer.is_null() || result_pointer.is_null() {
        return STATUS_INVALID;
    }
    // SAFETY: non-null and readable for `input_length` bytes per the contract.
    let input = unsafe { input_slice(input_pointer, input_length) };
    let analysis = match analyze_pdf(input) {
        Ok(analysis) => analysis,
        Err(SizeError::Unsupported(_)) => return STATUS_UNSUPPORTED,
        Err(SizeError::Invalid(_)) => return STATUS_INVALID,
    };
    let values = [
        analysis.pages,
        analysis.images,
        analysis.fonts,
        analysis.page_content,
        analysis.metadata,
        analysis.other_streams,
    ];
    let mut record = [0_u8; SIZE_RESULT_LENGTH];
    debug_assert_eq!(record.as_chunks_mut::<8>().0.len(), values.len());
    for (slot, value) in record.as_chunks_mut::<8>().0.iter_mut().zip(values) {
        slot.copy_from_slice(&value.to_le_bytes());
    }
    // SAFETY: `result_pointer` is non-null and writable for 48 bytes per the
    // contract; `record` is a distinct local buffer.
    unsafe { ptr::copy_nonoverlapping(record.as_ptr(), result_pointer, SIZE_RESULT_LENGTH) };
    STATUS_OK
}

/// Allocates a zeroed buffer for merge input, descriptors or output.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn pdf_merge_alloc(length: usize) -> *mut u8 {
    allocate(length, BYTE_ALIGN)
}

/// Frees a buffer from [`pdf_merge_alloc`] or a merge output buffer.
///
/// # Safety
/// `pointer` must come from `pdf_merge_alloc(length)` or be the output of
/// [`pdf_merge_run`] with its reported length, and not be used again.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pdf_merge_dealloc(pointer: *mut u8, length: usize) {
    // SAFETY: forwarded caller contract.
    unsafe { release(pointer, length, BYTE_ALIGN) };
}

/// Merges the packed PDFs at `input_pointer` and writes the output
/// descriptor (`u32` pointer, `u32` length) to `result_pointer`.
///
/// # Safety
/// `input_pointer` must be readable for `input_length` bytes and
/// `result_pointer` writable for 8 bytes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pdf_merge_run(
    input_pointer: *const u8,
    input_length: usize,
    result_pointer: *mut u8,
) -> i32 {
    if input_length > isize::MAX as usize || input_pointer.is_null() || result_pointer.is_null() {
        return STATUS_INVALID;
    }
    // SAFETY: non-null and readable for `input_length` bytes per the contract.
    let packed = unsafe { input_slice(input_pointer, input_length) };
    let Ok(inputs) = unpack_inputs(packed) else {
        return STATUS_INVALID;
    };
    match merge_pdfs(&inputs) {
        // SAFETY: `result_pointer` is writable for the descriptor per the contract.
        Ok(output) => unsafe { publish_owned(output, result_pointer) },
        Err(MergeError::Unsupported(_)) => STATUS_UNSUPPORTED,
        Err(MergeError::Invalid(_)) => STATUS_INVALID,
    }
}

/// Allocates a zeroed, 8-byte aligned buffer for rotate input, descriptors
/// or output.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn pdf_rotate_alloc(length: usize) -> *mut u8 {
    allocate(length, ROTATE_ALIGN)
}

/// Frees a buffer from [`pdf_rotate_alloc`] or a rotate output buffer.
///
/// # Safety
/// `pointer` must come from `pdf_rotate_alloc(length)` or be the output of
/// [`pdf_rotate_run`] with its reported length, and not be used again.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pdf_rotate_dealloc(pointer: *mut u8, length: usize) {
    // SAFETY: forwarded caller contract.
    unsafe { release(pointer, length, ROTATE_ALIGN) };
}

/// Rotates every page of the PDF at `input_pointer` by `degrees` (a
/// multiple of 90) and writes the output descriptor to `result_pointer`.
///
/// # Safety
/// `input_pointer` must be readable for `input_length` bytes and
/// `result_pointer` writable for 8 bytes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pdf_rotate_run(
    input_pointer: *const u8,
    input_length: usize,
    degrees: i32,
    result_pointer: *mut u8,
) -> i32 {
    if input_length > isize::MAX as usize
        || input_pointer.is_null()
        || result_pointer.is_null()
        || input_length == 0
    {
        return STATUS_INVALID;
    }
    // SAFETY: non-null and readable for `input_length` bytes per the contract.
    let input = unsafe { input_slice(input_pointer, input_length) };
    match rotate_pdf_right_angle(input, degrees) {
        // SAFETY: `result_pointer` is writable for the descriptor per the contract.
        Ok(output) => unsafe { publish(&output, ROTATE_ALIGN, result_pointer) },
        Err(RotateError::Unsupported(_)) => STATUS_UNSUPPORTED,
        Err(RotateError::Invalid(_)) => STATUS_INVALID,
    }
}
