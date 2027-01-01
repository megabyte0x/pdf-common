//! # pdfc-wasm
//!
//! PDF jobs for WebAssembly over a small C ABI, with no wasm-bindgen glue.
//! The module imports nothing; instantiate it with an empty import object.
//! The npm package `pdf-common` wraps it for JavaScript and TypeScript.
//!
//! ## Groups
//! Each feature adds a group of exports, and a module holds the code of its
//! groups only:
//!
//! | Feature | Exports |
//! | --- | --- |
//! | `pages` (default) | `pdfc_info`, `pdfc_size`, `pdfc_merge`, `pdfc_split`, `pdfc_extract`, `pdfc_rotate`, `pdfc_crop`, `pdfc_scale`, `pdfc_form_fields`, `pdfc_form_fill`, `pdfc_encrypt`, `pdfc_decrypt`, and the first exports of this crate below |
//! | `text` | `pdfc_text` |
//! | `compress` | `pdfc_compress` |
//! | `render` | `pdfc_view_open`, `pdfc_view_draw` |
//! | `sign` | `pdfc_sign_prepare`, `pdfc_sign_finish` |
//!
//! ## Calling a `pdfc_*` export
//! All have the signature `(request, request_length, result) -> status`:
//!
//! 1. Take a buffer for the request from `pdfc_alloc(length)` and eight
//!    bytes for the result. A null pointer means there is no memory.
//! 2. Write the request: the fields that the export's documentation lists,
//!    one after the other. Numbers are little-endian, `bytes` and `text`
//!    (UTF-8) are a `u32` length and then the bytes, and `rest` is
//!    everything up to the end.
//! 3. Call the export, then read the descriptor from the result: a `u32`
//!    pointer and a `u32` length. With status 0 it is the answer, otherwise
//!    a message in English.
//! 4. Free all three with `pdfc_dealloc(pointer, length)`.
//!
//! | Status | Meaning |
//! | --- | --- |
//! | 0 | success |
//! | 1 | unreadable PDF, or a request that makes no sense |
//! | 2 | the PDF, or what is asked, is deliberately not supported |
//! | 3 | the PDF is encrypted, or the password is wrong |
//! | 4 | a limit against hostile files was reached |
//!
//! Pages are counted from 1. Where a request has `pages`, it is a range such
//! as `1-3,5,end` (see `pdfc_ops::range`), and an empty text means all pages.
//!
//! ## The first exports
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
//! They answer with status 0, 1 or 2 and no message.
//!
//! ## Safety
//! The `unsafe` code here is confined to the exported functions, which turn
//! JavaScript-provided pointers into slices, and to the allocator wrappers
//! they use. Each block states the contract it relies on. Allocation
//! failure of a request returns a null pointer instead of aborting.
//!
//! Bad arguments from the caller (null pointers, lengths, unreadable PDFs)
//! return a status code: a panic would abort the whole WASM instance. The
//! assertions in this crate only check its own invariants. A host should
//! still be ready for a trap, which running out of memory or stack is, and
//! drop the instance then.
//!
//! The module has no clock and no source of randomness. What needs one of
//! them takes it from the request: the signing time, and the seed of an
//! encryption.

#[cfg(feature = "pages")]
mod classic;
#[cfg(feature = "compress")]
mod compress;
// Each group of exports uses its own share of these two.
#[cfg_attr(not(feature = "pages"), allow(dead_code))]
mod failure;
#[cfg(feature = "pages")]
mod forms;
mod memory;
#[cfg(feature = "pages")]
mod pages;
#[cfg(feature = "render")]
mod render;
#[cfg(feature = "pages")]
mod security;
#[cfg(feature = "sign")]
mod sign;
#[cfg(all(test, feature = "pages"))]
mod tests;
#[cfg(feature = "text")]
mod text;
#[cfg_attr(not(all(feature = "pages", feature = "render")), allow(dead_code))]
mod wire;

#[cfg(feature = "pages")]
pub use classic::{
    pdf_merge_alloc, pdf_merge_dealloc, pdf_merge_run, pdf_rotate_alloc, pdf_rotate_dealloc,
    pdf_rotate_run, size_analyzer_alloc, size_analyzer_dealloc, size_analyzer_run,
};

/// Success.
pub const STATUS_OK: i32 = 0;
/// Invalid arguments, unreadable PDF, or any other failure.
pub const STATUS_INVALID: i32 = 1;
/// The PDF variant or the request is deliberately unsupported.
pub const STATUS_UNSUPPORTED: i32 = 2;
/// The PDF is encrypted, or the password given does not open it.
pub const STATUS_PASSWORD: i32 = 3;
/// A limit that protects against hostile files was reached.
pub const STATUS_LIMIT: i32 = 4;

/// Allocates a zeroed buffer for a request or a result; null on failure.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn pdfc_alloc(length: usize) -> *mut u8 {
    memory::allocate(length, memory::BYTE_ALIGN)
}

/// Frees a buffer from [`pdfc_alloc`], or the answer of a `pdfc_*` export.
///
/// # Safety
/// `pointer` must come from `pdfc_alloc(length)` or be the answer of an
/// export with its reported length, and not be used again.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pdfc_dealloc(pointer: *mut u8, length: usize) {
    // SAFETY: forwarded caller contract.
    unsafe { memory::release(pointer, length, memory::BYTE_ALIGN) };
}

/// Exports jobs under the common signature.
macro_rules! exports {
    ($($(#[$about:meta])* $name:ident = $job:path;)*) => {$(
        $(#[$about])*
        ///
        /// # Safety
        /// `request` must be readable for `length` bytes and `result`
        /// writable for 8 bytes.
        #[allow(unsafe_code)]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(request: *const u8, length: usize, result: *mut u8) -> i32 {
            // SAFETY: forwarded caller contract.
            unsafe { memory::serve(request, length, result, $job) }
        }
    )*};
}

#[cfg(feature = "pages")]
exports! {
    /// Tells what a PDF is. Request: `rest` the PDF. Answer: `u8` 1 when
    /// it is encrypted (and opens without a password), `u8` 1 when it is
    /// signed, `u32` pages, and for each its width and height as shown
    /// (`f64`, points) and its rotation (`u32`, degrees).
    pdfc_info = pages::info;
    /// Tells what takes up the space. Request: `rest` the PDF. Answer: six
    /// `f64` byte counts, as `size_analyzer_run` orders them.
    pdfc_size = pages::size;
    /// Joins PDFs. Request: `u8` 1 to remove signatures, `u32` count, and
    /// each PDF as `bytes`. Answer: the PDF.
    pdfc_merge = pages::merge;
    /// Cuts a PDF into several. Request: `u8` 1 to remove signatures, `u32` pages in each part, or 0 and
    /// then a `u32` count and that many `text` ranges; `rest` the PDF.
    /// Answer: `u32` count and each PDF as `bytes`.
    pdfc_split = pages::split;
    /// Takes pages out into a new PDF, in the order given. Request: `u8` 1 to
    /// remove signatures, `text` pages, `rest` the PDF. Answer: the PDF.
    pdfc_extract = pages::extract;
    /// Turns pages. Request: `u8` 1 to remove signatures, `text` pages,
    /// `u8` 0 to turn by, 1 to turn to, `i32` degrees clockwise, `rest` the
    /// PDF. Answer: the PDF.
    pdfc_rotate = pages::rotate;
    /// Crops pages. Request: `u8` 1 to remove signatures, `text` pages, four
    /// `f64` left, bottom, right and top in points, `rest` the PDF. Answer:
    /// the PDF.
    pdfc_crop = pages::crop;
    /// Scales pages. Request: `u8` 1 to remove signatures, `text` pages,
    /// `u8` 0 for factors, 1 for a size to fit, two `f64` across and up,
    /// `rest` the PDF. Answer: the PDF.
    pdfc_scale = pages::scale;
    /// Lists form fields. Request: `rest` the PDF. Answer: see
    /// `forms::fields`.
    pdfc_form_fields = forms::fields;
    /// Fills in a form. Request: see `forms::fill`. Answer: `u32`
    /// characters that a field's font cannot show, `rest` the PDF.
    pdfc_form_fill = forms::fill;
    /// Encrypts with AES-256. Request: `u8` 1 to remove signatures,
    /// `bytes` a seed of 32 or more random bytes, `text` user password,
    /// `text` owner password, `u32` permissions, `rest` the PDF. Answer: the
    /// PDF.
    pdfc_encrypt = security::encrypt;
    /// Removes the encryption. Request: `text` password, `rest` the PDF.
    /// Answer: the PDF.
    pdfc_decrypt = security::decrypt;
}

#[cfg(feature = "text")]
exports! {
    /// Reads the text. Request: `text` pages, `rest` the PDF. Answer: `u32`
    /// count, and for each page its `u32` number, its `text`, and a `text`
    /// that says why it could not be read, or nothing.
    pdfc_text = text::extract;
}

#[cfg(feature = "compress")]
exports! {
    /// Makes a PDF smaller. Request: `u8` images (0 as they are, 1 at most
    /// this many pixels long, 2 at most this many dots per inch), `u32` that
    /// many, `u8` JPEG quality, `u8` 1 to cut fonts down to what is used,
    /// `rest` the PDF. Answer: the PDF.
    pdfc_compress = compress::compress;
}

#[cfg(feature = "render")]
exports! {
    /// Opens a PDF for drawing, in place of the one before. Request: `rest`
    /// the PDF. Answer: `u32` pages.
    pdfc_view_open = render::open;
    /// Draws a page of the open PDF. Request: `u32` page, `f64` pixels per
    /// point, `u8` 1 to leave out annotations, `u8` 0 for RGBA pixels, 1 for
    /// a PNG file. Answer: `u32` width, `u32` height, `rest` the picture.
    pdfc_view_draw = render::draw;
}

#[cfg(feature = "sign")]
exports! {
    /// Works out what the signer's key has to sign. Request: see
    /// `sign::Request`. Answer: the bytes to sign.
    pdfc_sign_prepare = sign::prepare;
    /// Puts the signature in. Request: `bytes` the signature, `bytes` what
    /// was signed, and then the same request again. Answer: the PDF.
    pdfc_sign_finish = sign::finish;
}
