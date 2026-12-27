//! An embeddable HTTP/1.1 and WebSocket server on `std::net`, written from
//! scratch with no dependencies.
//!
//! # Scope
//!
//! This crate replaces `FlyingFox`, a small embeddable HTTP server used to
//! serve a web application's files from a local port on a phone. It
//! covers:
//!
//! * **HTTP/1.1** (RFC 9110, RFC 9112): strict request-line and header
//!   parsing with explicit [`Limits`]; `Content-Length` and chunked request
//!   bodies; keep-alive and pipelining (responses to pipelined requests are
//!   sent together); `Connection: close`; HTTP/1.0 clients;
//!   `Expect: 100-continue`; `HEAD` (headers of the `GET` response, no
//!   body); a `Date` header on every response; per-phase [`Timeouts`] with
//!   total deadlines for the head and the body; error statuses 400, 408,
//!   413, 414, 417, 431, 501 and 505 for bad requests.
//! * **Server** ([`Server`]): a fixed pool of worker threads that accept
//!   and serve connections, loopback or any-address binding, port 0 with
//!   the chosen port reported, and graceful [`Server::shutdown`].
//! * **Routing** ([`Router`]): method plus path patterns with literal
//!   segments, `:param` captures and a trailing `*` wildcard, query strings
//!   with percent-decoding ([`Request::query_pairs`]), `405` with `Allow`,
//!   closures or [`Handler`] implementations, and before/after hooks.
//! * **Static files** ([`StaticFiles`]): media types by extension
//!   ([`mime_type_for`]), index files and an optional single-page-app
//!   fallback, `ETag`/`Last-Modified` with `If-None-Match`/
//!   `If-Modified-Since` (304), single byte ranges with `If-Range` (206,
//!   416), zero-copy file sending, and path containment (see Security).
//! * **WebSocket** (RFC 6455): handshake with SHA-1 (FIPS 180-4) and
//!   base64 (RFC 4648) written in this crate, text, binary, ping, pong and
//!   close frames, mask checks, fragmentation, UTF-8 and close-code
//!   validation, frame and message size limits, and a cloneable
//!   [`WebSocketSender`] for pushing from other threads.
//! * **Embedding** ([`ffi`]): a C ABI to start a static-file server on a
//!   directory and port, read the port, and stop it.
//!
//! Not implemented: TLS, HTTP/2 and HTTP/3, WebSocket extensions
//! (permessage-deflate), multipart form parsing, response compression,
//! multiple byte ranges in one response (a multi-range request gets the
//! whole file, as RFC 9110 allows), and an asynchronous API: each
//! connection is served by one blocking worker thread.
//!
//! # Examples
//!
//! ```
//! use std::io::{Read, Write};
//! use pdfc_http::{Request, Response, Router, Server, ServerConfig};
//!
//! let mut router = Router::new();
//! router.get("/hello/:name", |request: &Request| {
//!     Response::text(200, format!("hello {}", request.param("name").unwrap_or("")))
//! });
//! let mut server = Server::bind_loopback(0, ServerConfig::default(), router)?;
//!
//! let mut client = std::net::TcpStream::connect(server.local_addr())?;
//! client.write_all(b"GET /hello/world HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")?;
//! let mut reply = String::new();
//! client.read_to_string(&mut reply)?;
//! assert!(reply.starts_with("HTTP/1.1 200 OK\r\n"));
//! assert!(reply.ends_with("hello world"));
//! server.shutdown();
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Security
//!
//! * The only `unsafe` code is in [`ffi`]: reading the root path and
//!   writing the handle through the caller's pointers.
//! * Hostile requests never panic the server: every malformed head, body
//!   or frame becomes an error status (or a WebSocket close code), and
//!   every client-controlled size is capped by [`Limits`]. Heads and
//!   bodies have total deadlines, so a client trickling bytes
//!   ("slowloris") is cut off with `408`.
//! * Request smuggling defenses: `Content-Length` together with
//!   `Transfer-Encoding`, conflicting lengths, codings other than a single
//!   `chunked`, obsolete line folding, whitespace before a colon and
//!   missing or repeated `Host` are all rejected with `400`/`501`.
//! * Static files never leave the root: each path segment is decoded on
//!   its own, and a segment that is `..` (written plainly or encoded), or
//!   contains `/`, `\` or NUL (encoded), gets `403`; the real path of every
//!   file, after following symbolic links, must lie inside the canonical
//!   root (`403` otherwise); malformed escapes and overlong UTF-8 get
//!   `400`; hidden names get `404` by default.
//! * Response headers set by handlers are checked for control characters,
//!   which closes the door on response splitting.
//! * The worker pool is fixed, so the number of threads and connections
//!   served at once is bounded; when every worker is busy, keep-alive
//!   connections are closed after their current response so clients
//!   waiting in the backlog get a turn.

mod base64;
mod config;
mod conn;
mod date;
mod error;
pub mod ffi;
mod mime;
mod parse;
mod percent;
mod request;
mod response;
mod router;
mod server;
mod sha1;
mod static_files;
mod websocket;

pub use config::{Limits, ServerConfig, Timeouts};
pub use error::{ParseError, ServerError};
pub use mime::{DEFAULT_MIME_TYPE, mime_type_for};
pub use parse::{Method, RequestHead, Version, parse_request_head};
pub use percent::{parse_query, percent_decode};
pub use request::Request;
pub use response::{Body, InvalidHeader, Response, reason_phrase};
pub use router::{Handler, Router, WebSocketHandler};
pub use server::Server;
pub use static_files::StaticFiles;
pub use websocket::{
    Message, WebSocket, WebSocketError, WebSocketOptions, WebSocketSender, accept_key, close_code,
};
