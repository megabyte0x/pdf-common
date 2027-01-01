//! The first exports of this crate, kept as they were for the programs that
//! call them: each job with an allocator of its own, and a status code as
//! the only word on what went wrong.

use std::ptr;

use pdfc_ops::merge::{MergeError, merge_pdfs, unpack_inputs};
use pdfc_ops::rotate::{RotateError, rotate_pdf_right_angle};
use pdfc_ops::size::{SizeError, analyze_pdf};

use crate::memory::{
    BYTE_ALIGN, ROTATE_ALIGN, allocate, input_slice, publish, publish_owned, release,
};
use crate::{STATUS_INVALID, STATUS_OK, STATUS_UNSUPPORTED};

/// Size of the size-analyzer result record in bytes.
const SIZE_RESULT_LENGTH: usize = 48;
const _: () = assert!(SIZE_RESULT_LENGTH == 6 * size_of::<u64>());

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
