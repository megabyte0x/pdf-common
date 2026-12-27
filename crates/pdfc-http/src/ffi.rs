//! A C ABI for starting a static-file server from another language.
//!
//! | Symbol | Signature | Notes |
//! | --- | --- | --- |
//! | `pdfc_http_start` | `(root, root_len, port, flags, handle_out) -> status` | `root`: UTF-8 directory path; `port` 0 picks one; writes a `u64` handle |
//! | `pdfc_http_port` | `(handle) -> i32` | the bound port, or `-1` for an unknown handle |
//! | `pdfc_http_stop` | `(handle) -> status` | graceful shutdown; the handle becomes invalid |
//!
//! Flags: [`FLAG_BIND_ANY`] listens on every interface instead of loopback
//! only; [`FLAG_SPA_FALLBACK`] answers unknown extension-less paths with
//! `index.html`. Status codes: [`STATUS_OK`], [`STATUS_INVALID`] (bad
//! argument, unknown handle, root not a directory, too many servers),
//! [`STATUS_IO`] (binding failed, for example the port is taken).
//!
//! The `unsafe` code is confined to `pdfc_http_start` and its helpers,
//! which read the path and write the handle through caller pointers. A
//! panic never crosses the boundary: arguments are checked and every
//! failure is a status code.

use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use crate::config::ServerConfig;
use crate::router::Router;
use crate::server::Server;
use crate::static_files::StaticFiles;

/// Success.
pub const STATUS_OK: i32 = 0;
/// Invalid argument or unknown handle.
pub const STATUS_INVALID: i32 = 1;
/// The server could not bind or start.
pub const STATUS_IO: i32 = 2;

/// Listen on all interfaces (`0.0.0.0`) instead of `127.0.0.1`.
pub const FLAG_BIND_ANY: u32 = 1;
/// Serve `index.html` for unknown paths without an extension.
pub const FLAG_SPA_FALLBACK: u32 = 2;
const FLAGS_KNOWN: u32 = FLAG_BIND_ANY | FLAG_SPA_FALLBACK;

/// Most servers running at once through this interface.
const SERVERS_MAX: usize = 64;
/// Longest root path accepted, in bytes.
const ROOT_BYTES_MAX: usize = 4096;

const _: () = assert!(FLAG_BIND_ANY & FLAG_SPA_FALLBACK == 0);

static SERVERS: Mutex<Vec<(u64, Server)>> = Mutex::new(Vec::new());
static NEXT_HANDLE: AtomicU64 = AtomicU64::new(1);

/// Starts a static-file server and returns its handle. Safe Rust callers
/// use this; [`pdfc_http_start`] wraps it for C.
///
/// # Errors
///
/// The status code to report.
pub fn start_static_server(root: &str, port: u16, flags: u32) -> Result<u64, i32> {
    if flags & !FLAGS_KNOWN != 0 {
        return Err(STATUS_INVALID);
    }
    let files = StaticFiles::new(root)
        .map_err(|_| STATUS_INVALID)?
        .spa_fallback(flags & FLAG_SPA_FALLBACK != 0);
    let mut router = Router::new();
    router.static_files("/", files);
    let mut servers = SERVERS.lock().unwrap_or_else(PoisonError::into_inner);
    if servers.len() >= SERVERS_MAX {
        return Err(STATUS_INVALID);
    }
    let config = ServerConfig::default();
    let server = if flags & FLAG_BIND_ANY != 0 {
        Server::bind_any(port, config, router)
    } else {
        Server::bind_loopback(port, config, router)
    }
    .map_err(|_| STATUS_IO)?;
    let handle = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
    if handle == 0 {
        // The counter wrapped; 0 is never a valid handle.
        return Err(STATUS_INVALID);
    }
    servers.push((handle, server));
    Ok(handle)
}

/// The port of a running server, if `handle` is known.
#[must_use]
pub fn server_port(handle: u64) -> Option<u16> {
    let servers = SERVERS.lock().unwrap_or_else(PoisonError::into_inner);
    servers
        .iter()
        .find(|(h, _)| *h == handle)
        .map(|(_, server)| server.port())
}

/// Stops a server; `false` if `handle` is unknown.
pub fn stop_server(handle: u64) -> bool {
    let removed = {
        let mut servers = SERVERS.lock().unwrap_or_else(PoisonError::into_inner);
        let index = servers.iter().position(|(h, _)| *h == handle);
        index.map(|index| servers.swap_remove(index))
    };
    // Shut down outside the lock, which may take the grace period.
    match removed {
        Some((_, mut server)) => {
            server.shutdown();
            true
        }
        None => false,
    }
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

/// Starts a server on the directory whose UTF-8 path is at `root_pointer`
/// and writes its handle (a non-zero `u64`) to `handle_pointer`. Returns a
/// status code.
///
/// # Safety
/// `root_pointer` must be readable for `root_length` bytes and
/// `handle_pointer` writable for 8 bytes (any alignment).
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pdfc_http_start(
    root_pointer: *const u8,
    root_length: usize,
    port: u16,
    flags: u32,
    handle_pointer: *mut u64,
) -> i32 {
    if root_pointer.is_null()
        || handle_pointer.is_null()
        || root_length == 0
        || root_length > ROOT_BYTES_MAX
    {
        return STATUS_INVALID;
    }
    // SAFETY: non-null and readable for `root_length` bytes per the contract.
    let root_bytes = unsafe { input_slice(root_pointer, root_length) };
    let Ok(root) = std::str::from_utf8(root_bytes) else {
        return STATUS_INVALID;
    };
    match start_static_server(root, port, flags) {
        Ok(handle) => {
            // SAFETY: `handle_pointer` is non-null and writable for 8 bytes
            // per the contract; `write_unaligned` tolerates any alignment.
            unsafe { ptr::write_unaligned(handle_pointer, handle) };
            STATUS_OK
        }
        Err(status) => status,
    }
}

/// The port of the server `handle`, or `-1` if the handle is unknown.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn pdfc_http_port(handle: u64) -> i32 {
    server_port(handle).map_or(-1, i32::from)
}

/// Stops the server `handle`, letting requests in progress finish. Returns
/// [`STATUS_OK`], or [`STATUS_INVALID`] for an unknown handle.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn pdfc_http_stop(handle: u64) -> i32 {
    if stop_server(handle) {
        STATUS_OK
    } else {
        STATUS_INVALID
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_bad_arguments() {
        let mut handle = 0_u64;
        let root = b"/";
        #[allow(unsafe_code)]
        // SAFETY: valid pointers and lengths, or null where the test checks rejection.
        unsafe {
            assert_eq!(
                pdfc_http_start(ptr::null(), 1, 0, 0, &raw mut handle),
                STATUS_INVALID
            );
            assert_eq!(
                pdfc_http_start(root.as_ptr(), 1, 0, 0, ptr::null_mut()),
                STATUS_INVALID
            );
            assert_eq!(
                pdfc_http_start(root.as_ptr(), 0, 0, 0, &raw mut handle),
                STATUS_INVALID
            );
            assert_eq!(
                pdfc_http_start(root.as_ptr(), 1, 0, 0x80, &raw mut handle),
                STATUS_INVALID
            );
            let missing = b"/definitely/not/a/dir";
            assert_eq!(
                pdfc_http_start(missing.as_ptr(), missing.len(), 0, 0, &raw mut handle),
                STATUS_INVALID
            );
            let bad_utf8 = [0xff_u8, 0xfe];
            assert_eq!(
                pdfc_http_start(bad_utf8.as_ptr(), 2, 0, 0, &raw mut handle),
                STATUS_INVALID
            );
        }
        assert_eq!(handle, 0);
        assert_eq!(pdfc_http_port(0), -1);
        assert_eq!(pdfc_http_stop(u64::MAX), STATUS_INVALID);
    }

    #[test]
    fn start_query_stop() {
        let root = std::env::temp_dir();
        let root = root.to_string_lossy();
        let mut handle = 0_u64;
        #[allow(unsafe_code)]
        // SAFETY: `root` is readable for its length and `handle` is writable.
        let status = unsafe { pdfc_http_start(root.as_ptr(), root.len(), 0, 0, &raw mut handle) };
        assert_eq!(status, STATUS_OK);
        assert_ne!(handle, 0);
        assert!(pdfc_http_port(handle) > 0);
        assert_eq!(pdfc_http_stop(handle), STATUS_OK);
        assert_eq!(pdfc_http_port(handle), -1);
        assert_eq!(pdfc_http_stop(handle), STATUS_INVALID);
    }
}
