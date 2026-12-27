//! Safe wrappers around system `zlib` (`libz-sys`) for benchmarks and parity tests.

#![allow(unsafe_code)]

/// Compresses `data` into a zlib stream at `level` (0..=9) using system zlib.
#[must_use]
pub fn compress(data: &[u8], level: i32) -> Vec<u8> {
    // SAFETY: compressBound and compress2 are called with valid pointers and lengths.
    unsafe {
        let mut dest_len = libz_sys::compressBound(data.len() as libz_sys::uLong);
        let mut out = vec![0u8; dest_len as usize];
        let src = if data.is_empty() {
            std::ptr::dangling()
        } else {
            data.as_ptr()
        };
        let rc = libz_sys::compress2(
            out.as_mut_ptr(),
            &raw mut dest_len,
            src,
            data.len() as libz_sys::uLong,
            level,
        );
        assert_eq!(rc, libz_sys::Z_OK, "zlib compress2 failed: {rc}");
        out.truncate(dest_len as usize);
        out
    }
}

/// Decompresses a zlib stream into a buffer of `expected_len` bytes using system zlib.
#[must_use]
pub fn decompress(data: &[u8], expected_len: usize) -> Vec<u8> {
    // SAFETY: uncompress is called with valid pointers and lengths.
    unsafe {
        let mut dest_len = expected_len as libz_sys::uLong;
        let mut out = vec![0u8; expected_len];
        let dst = if expected_len == 0 {
            std::ptr::dangling_mut()
        } else {
            out.as_mut_ptr()
        };
        let rc = libz_sys::uncompress(
            dst,
            &raw mut dest_len,
            data.as_ptr(),
            data.len() as libz_sys::uLong,
        );
        assert_eq!(rc, libz_sys::Z_OK, "zlib uncompress failed: {rc}");
        out.truncate(dest_len as usize);
        out
    }
}

/// Computes CRC-32 of `data` using system zlib.
#[must_use]
pub fn crc32(data: &[u8]) -> u32 {
    // SAFETY: crc32 with valid pointer and length.
    unsafe {
        let init = libz_sys::crc32(0, std::ptr::null(), 0);
        if data.is_empty() {
            return init as u32;
        }
        libz_sys::crc32(init, data.as_ptr(), data.len() as libz_sys::uInt) as u32
    }
}

/// Computes Adler-32 of `data` using system zlib.
#[must_use]
pub fn adler32(data: &[u8]) -> u32 {
    // SAFETY: adler32 with valid pointer and length.
    unsafe {
        let init = libz_sys::adler32(0, std::ptr::null(), 0);
        if data.is_empty() {
            return init as u32;
        }
        libz_sys::adler32(init, data.as_ptr(), data.len() as libz_sys::uInt) as u32
    }
}
