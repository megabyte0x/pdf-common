//! Responses and their serialization (RFC 9112 §4, §6).

use std::borrow::Cow;
use std::fmt;
use std::fs::File;
use std::io::Read;
use std::sync::Arc;

/// Header names the server writes itself; values a handler sets for them
/// are ignored (except that `Connection: close` is honoured).
const SERVER_MANAGED_HEADERS: [&str; 4] =
    ["content-length", "transfer-encoding", "date", "connection"];

/// Extra header stored inline on [`Response`] alongside `Content-Type`
/// before spilling to the heap, keeping `size_of::<Response>() <= 128`.
type HeaderPair = (Cow<'static, str>, Cow<'static, str>);

fn is_server_managed(name: &str) -> bool {
    matches!(name.len(), 4 | 10 | 14 | 17)
        && SERVER_MANAGED_HEADERS
            .iter()
            .any(|managed| managed.eq_ignore_ascii_case(name))
}

#[derive(Default)]
struct HeaderList {
    /// Dedicated fast slot for `Response::bytes` / `text` / `html` / `json`
    /// so single-header responses allocate no `Vec` while `Response` stays compact.
    content_type: Option<&'static str>,
    extra: Vec<HeaderPair>,
}

impl HeaderList {
    const fn new() -> Self {
        Self {
            content_type: None,
            extra: Vec::new(),
        }
    }

    fn push(&mut self, pair: HeaderPair) {
        self.extra.push(pair);
    }

    fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.content_type
            .iter()
            .map(|&ct| ("Content-Type", ct))
            .chain(self.extra.iter().map(|(n, v)| (n.as_ref(), v.as_ref())))
    }

    fn retain(&mut self, mut keep: impl FnMut(&str, &str) -> bool) {
        if let Some(ct) = self.content_type
            && !keep("Content-Type", ct)
        {
            self.content_type = None;
        }
        self.extra.retain(|(n, v)| keep(n, v));
    }
}

impl fmt::Debug for HeaderList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

/// A response body.
pub enum Body {
    /// No body.
    Empty,
    /// Owned bytes.
    Bytes(Vec<u8>),
    /// Bytes that live for the whole program, such as embedded assets.
    Static(&'static [u8]),
    /// A slice of reference-counted bytes, such as a cached static asset.
    Shared {
        /// Backing byte buffer.
        bytes: Arc<[u8]>,
        /// First byte to send (`offset + length <= bytes.len()`).
        offset: usize,
        /// Number of bytes to send.
        length: usize,
    },
    /// `length` bytes of `file` starting at `offset`. Sent in buffered chunks.
    File {
        /// The open file.
        file: File,
        /// First byte to send.
        offset: u64,
        /// Number of bytes to send.
        length: u64,
    },
    /// A reader of unknown length, sent with chunked transfer coding to
    /// HTTP/1.1 clients and by closing the connection to HTTP/1.0 clients.
    Stream(Box<dyn Read + Send>),
}

impl Body {
    /// The body length when it is known up front.
    #[must_use]
    pub fn length(&self) -> Option<u64> {
        match self {
            Self::Empty => Some(0),
            Self::Bytes(bytes) => Some(bytes.len() as u64),
            Self::Static(bytes) => Some(bytes.len() as u64),
            Self::Shared { length, .. } => Some(*length as u64),
            Self::File { length, .. } => Some(*length),
            Self::Stream(_) => None,
        }
    }
}

impl fmt::Debug for Body {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("Empty"),
            Self::Bytes(bytes) => write!(f, "Bytes({} bytes)", bytes.len()),
            Self::Static(bytes) => write!(f, "Static({} bytes)", bytes.len()),
            Self::Shared { offset, length, .. } => {
                write!(f, "Shared {{ offset: {offset}, length: {length} }}")
            }
            Self::File { offset, length, .. } => {
                write!(f, "File {{ offset: {offset}, length: {length} }}")
            }
            Self::Stream(_) => f.write_str("Stream"),
        }
    }
}

/// A header name or value that would break the response framing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidHeader;

impl fmt::Display for InvalidHeader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid header name or value")
    }
}

impl std::error::Error for InvalidHeader {}

/// Whether `name` is a valid field name (an RFC 9110 token).
fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// Whether `value` holds no control characters other than tab, so it cannot
/// split the response.
fn valid_header_value(value: &str) -> bool {
    value
        .bytes()
        .all(|b| b == b'\t' || (b >= 0x20 && b != 0x7f))
}

/// An HTTP response: status, headers and body.
#[derive(Debug)]
pub struct Response {
    status: u16,
    headers: HeaderList,
    body: Body,
    has_managed: bool,
    wants_close: bool,
}

impl Response {
    /// An empty response with `status` (100 to 999).
    ///
    /// # Panics
    ///
    /// If `status` is outside 100..=999.
    #[must_use]
    pub fn new(status: u16) -> Self {
        assert!(
            (100..=999).contains(&status),
            "status {status} out of range"
        );
        Self {
            status,
            headers: HeaderList::new(),
            body: Body::Empty,
            has_managed: false,
            wants_close: false,
        }
    }

    /// A body of `bytes` with the given content type.
    ///
    /// # Panics
    ///
    /// If `status` is outside 100..=999 or `content_type` contains control characters.
    #[must_use]
    pub fn bytes(status: u16, content_type: &'static str, bytes: Vec<u8>) -> Self {
        assert!(
            valid_header_value(content_type),
            "invalid Content-Type {content_type:?}"
        );
        let mut response = Self::new(status);
        response.headers.content_type = Some(content_type);
        response.body = Body::Bytes(bytes);
        response
    }

    /// A UTF-8 plain-text body. Static string literals borrow directly without
    /// allocating.
    #[must_use]
    pub fn text(status: u16, text: impl Into<Cow<'static, str>>) -> Self {
        Self::cow_text(status, "text/plain; charset=utf-8", text.into())
    }

    /// A UTF-8 HTML body.
    #[must_use]
    pub fn html(status: u16, html: impl Into<Cow<'static, str>>) -> Self {
        Self::cow_text(status, "text/html; charset=utf-8", html.into())
    }

    /// A JSON body (the text is sent as given).
    #[must_use]
    pub fn json(status: u16, json: impl Into<Cow<'static, str>>) -> Self {
        Self::cow_text(status, "application/json", json.into())
    }

    fn cow_text(status: u16, content_type: &'static str, text: Cow<'static, str>) -> Self {
        debug_assert!(valid_header_value(content_type));
        let mut response = Self::new(status);
        response.headers.content_type = Some(content_type);
        response.body = match text {
            Cow::Borrowed(static_str) => Body::Static(static_str.as_bytes()),
            Cow::Owned(owned) => Body::Bytes(owned.into_bytes()),
        };
        response
    }

    /// A short plain-text response carrying the reason phrase of `status`,
    /// as the server sends for errors.
    #[must_use]
    pub fn status_page(status: u16) -> Self {
        Self::text(status, format!("{status} {}\n", reason_phrase(status)))
    }

    /// Replaces the body.
    #[must_use]
    pub fn with_body(mut self, body: Body) -> Self {
        self.body = body;
        self
    }

    /// Adds a header.
    ///
    /// # Panics
    ///
    /// If the name is not a token or the value contains control characters
    /// (which could split the response); use [`Response::try_with_header`]
    /// for values that come from clients.
    #[must_use]
    pub fn with_header(
        mut self,
        name: impl Into<Cow<'static, str>>,
        value: impl Into<Cow<'static, str>>,
    ) -> Self {
        let name = name.into();
        let value = value.into();
        assert!(
            valid_header_name(&name) && valid_header_value(&value),
            "invalid header {name:?}"
        );
        self.push_checked_header(name, value);
        self
    }

    /// Adds a header, or returns [`InvalidHeader`] if the name is not a token
    /// or the value contains control characters.
    ///
    /// # Errors
    ///
    /// [`InvalidHeader`] as described.
    pub fn try_with_header(
        mut self,
        name: impl Into<Cow<'static, str>>,
        value: impl Into<Cow<'static, str>>,
    ) -> Result<Self, InvalidHeader> {
        let name = name.into();
        let value = value.into();
        if !valid_header_name(&name) || !valid_header_value(&value) {
            return Err(InvalidHeader);
        }
        self.push_checked_header(name, value);
        Ok(self)
    }

    fn push_checked_header(&mut self, name: Cow<'static, str>, value: Cow<'static, str>) {
        if is_server_managed(&name) {
            self.has_managed = true;
            if name.eq_ignore_ascii_case("connection")
                && crate::parse::list_contains(&value, "close")
            {
                self.wants_close = true;
            }
        }
        self.headers.push((name, value));
    }

    /// The status code.
    #[must_use]
    pub fn status(&self) -> u16 {
        self.status
    }

    /// The first header named `name` (case-insensitive).
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v)
    }

    /// All headers set by the handler.
    pub fn headers(&self) -> impl Iterator<Item = (&str, &str)> {
        self.headers.iter()
    }

    /// Removes every header named `name` (case-insensitive).
    pub fn remove_header(&mut self, name: &str) {
        self.headers.retain(|n, _| !n.eq_ignore_ascii_case(name));
        self.has_managed = self.headers.iter().any(|(n, _)| is_server_managed(n));
        self.wants_close = self.headers.iter().any(|(n, v)| {
            n.eq_ignore_ascii_case("connection") && crate::parse::list_contains(v, "close")
        });
    }

    /// The body.
    #[must_use]
    pub fn body(&self) -> &Body {
        &self.body
    }

    /// Takes the body, leaving [`Body::Empty`].
    pub fn take_body(&mut self) -> Body {
        std::mem::replace(&mut self.body, Body::Empty)
    }

    /// Whether the handler asked for the connection to close.
    pub(crate) fn wants_close(&self) -> bool {
        self.wants_close
    }

    /// Whether this status forbids a body (RFC 9110 §6.4.1).
    pub(crate) fn status_forbids_body(&self) -> bool {
        self.status < 200 || self.status == 204 || self.status == 304
    }

    /// Writes the status line and headers. `framing` says how the body is
    /// delimited; `date` is an IMF-fixdate.
    pub(crate) fn write_head(
        &self,
        out: &mut Vec<u8>,
        framing: Framing,
        keep_alive: bool,
        date: &[u8],
    ) {
        if !self.has_managed
            && self.headers.extra.is_empty()
            && date.len() <= 32
            && self.headers.content_type.is_none_or(|ct| ct.len() <= 80)
        {
            self.write_head_fast(out, framing, keep_alive, date);
            return;
        }
        out.extend_from_slice(b"HTTP/1.1 ");
        push_status(out, self.status);
        out.push(b' ');
        out.extend_from_slice(reason_phrase(self.status).as_bytes());
        out.extend_from_slice(b"\r\nDate: ");
        out.extend_from_slice(date);
        out.extend_from_slice(b"\r\n");
        let check_managed = self.has_managed;
        for (name, value) in self.headers.iter() {
            if check_managed && is_server_managed(name) {
                continue;
            }
            debug_assert!(valid_header_name(name) && valid_header_value(value));
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(b": ");
            out.extend_from_slice(value.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        match framing {
            Framing::None | Framing::UntilClose => {}
            Framing::Length(length) => {
                out.extend_from_slice(b"Content-Length: ");
                push_decimal(out, length);
                out.extend_from_slice(b"\r\n");
            }
            Framing::Chunked => out.extend_from_slice(b"Transfer-Encoding: chunked\r\n"),
        }
        if !keep_alive {
            out.extend_from_slice(b"Connection: close\r\n");
        }
        out.extend_from_slice(b"\r\n");
    }

    /// Assembles a standard single-header response head into a fixed stack
    /// scratch buffer and copies it to `out` in one `extend_from_slice`.
    fn write_head_fast(&self, out: &mut Vec<u8>, framing: Framing, keep_alive: bool, date: &[u8]) {
        // Max bytes: status+date prefix (52) + date+CRLF (34) + Content-Type (96)
        // + Content-Length/Chunked (38) + Connection: close (19) + CRLF (2) = 241.
        let mut buf = [0_u8; 256];
        let mut pos = 0;
        match self.status {
            200 => put_slice(&mut buf, &mut pos, b"HTTP/1.1 200 OK\r\nDate: "),
            304 => put_slice(&mut buf, &mut pos, b"HTTP/1.1 304 Not Modified\r\nDate: "),
            404 => put_slice(&mut buf, &mut pos, b"HTTP/1.1 404 Not Found\r\nDate: "),
            status => {
                put_slice(&mut buf, &mut pos, b"HTTP/1.1 ");
                put_slice(
                    &mut buf,
                    &mut pos,
                    &[
                        b'0' + (status / 100) as u8,
                        b'0' + (status / 10 % 10) as u8,
                        b'0' + (status % 10) as u8,
                        b' ',
                    ],
                );
                put_slice(&mut buf, &mut pos, reason_phrase(status).as_bytes());
                put_slice(&mut buf, &mut pos, b"\r\nDate: ");
            }
        }
        put_slice(&mut buf, &mut pos, date);
        put_slice(&mut buf, &mut pos, b"\r\n");
        if let Some(ct) = self.headers.content_type {
            debug_assert!(valid_header_value(ct));
            put_slice(&mut buf, &mut pos, b"Content-Type: ");
            put_slice(&mut buf, &mut pos, ct.as_bytes());
            put_slice(&mut buf, &mut pos, b"\r\n");
        }
        match framing {
            Framing::None | Framing::UntilClose => {}
            Framing::Length(length) => {
                put_slice(&mut buf, &mut pos, b"Content-Length: ");
                pos += write_decimal_into(&mut buf[pos..], length);
                put_slice(&mut buf, &mut pos, b"\r\n");
            }
            Framing::Chunked => put_slice(&mut buf, &mut pos, b"Transfer-Encoding: chunked\r\n"),
        }
        if !keep_alive {
            put_slice(&mut buf, &mut pos, b"Connection: close\r\n");
        }
        put_slice(&mut buf, &mut pos, b"\r\n");
        debug_assert!(pos <= buf.len());
        out.extend_from_slice(&buf[..pos]);
    }
}

/// How a response body is delimited on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Framing {
    /// No body and no length header (1xx, 204, 304).
    None,
    /// `Content-Length`.
    Length(u64),
    /// `Transfer-Encoding: chunked`.
    Chunked,
    /// Delimited by closing the connection (HTTP/1.0 streams).
    UntilClose,
}

fn push_status(out: &mut Vec<u8>, status: u16) {
    debug_assert!((100..=999).contains(&status));
    out.extend_from_slice(&[
        b'0' + (status / 100) as u8,
        b'0' + (status / 10 % 10) as u8,
        b'0' + (status % 10) as u8,
    ]);
}

#[inline]
fn put_slice(buf: &mut [u8], pos: &mut usize, bytes: &[u8]) {
    buf[*pos..*pos + bytes.len()].copy_from_slice(bytes);
    *pos += bytes.len();
}

fn write_decimal_into(dst: &mut [u8], value: u64) -> usize {
    if value < 10 {
        dst[0] = b'0' + value as u8;
        return 1;
    }
    if value < 100 {
        dst[0] = b'0' + (value / 10) as u8;
        dst[1] = b'0' + (value % 10) as u8;
        return 2;
    }
    let mut digits = [0_u8; 20];
    let mut remaining = value;
    let mut at = digits.len();
    loop {
        at -= 1;
        digits[at] = b'0' + (remaining % 10) as u8;
        remaining /= 10;
        if remaining == 0 {
            break;
        }
    }
    let len = digits.len() - at;
    dst[..len].copy_from_slice(&digits[at..]);
    len
}

pub(crate) fn push_decimal(out: &mut Vec<u8>, value: u64) {
    let mut digits = [0_u8; 20];
    let len = write_decimal_into(&mut digits, value);
    out.extend_from_slice(&digits[..len]);
}

/// The reason phrase for a status code (RFC 9110 §15), or `""` when unknown.
#[must_use]
pub fn reason_phrase(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        101 => "Switching Protocols",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        203 => "Non-Authoritative Information",
        204 => "No Content",
        205 => "Reset Content",
        206 => "Partial Content",
        300 => "Multiple Choices",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        411 => "Length Required",
        412 => "Precondition Failed",
        413 => "Content Too Large",
        414 => "URI Too Long",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        417 => "Expectation Failed",
        426 => "Upgrade Required",
        428 => "Precondition Required",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        505 => "HTTP Version Not Supported",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head_text(response: &Response, framing: Framing, keep_alive: bool) -> String {
        let mut out = Vec::new();
        response.write_head(
            &mut out,
            framing,
            keep_alive,
            b"Thu, 01 Jan 1970 00:00:00 GMT",
        );
        String::from_utf8(out).unwrap_or_default()
    }

    #[test]
    fn serializes_a_text_response() {
        let response = Response::text(200, "hi").with_header("X-Test", "1");
        assert_eq!(
            head_text(&response, Framing::Length(2), true),
            "HTTP/1.1 200 OK\r\nDate: Thu, 01 Jan 1970 00:00:00 GMT\r\nContent-Type: text/plain; charset=utf-8\r\nX-Test: 1\r\nContent-Length: 2\r\n\r\n"
        );
    }

    #[test]
    fn server_managed_headers_are_replaced() {
        let response = Response::new(204)
            .with_header("Content-Length", "99")
            .with_header("Connection", "close");
        assert!(response.wants_close());
        let text = head_text(&response, Framing::None, false);
        assert!(!text.contains("99"));
        assert!(text.ends_with("Connection: close\r\n\r\n"));
    }

    #[test]
    fn header_injection_is_refused() {
        assert_eq!(
            Response::new(200)
                .try_with_header("X", "a\r\nSet-Cookie: x")
                .err(),
            Some(InvalidHeader)
        );
        assert_eq!(
            Response::new(200).try_with_header("Bad Name", "a").err(),
            Some(InvalidHeader)
        );
    }

    #[test]
    fn decimals_and_reasons() {
        for value in [0_u64, 7, 10, 12_345, u64::MAX] {
            let mut out = Vec::new();
            push_decimal(&mut out, value);
            assert_eq!(out, value.to_string().into_bytes());
        }
        assert_eq!(reason_phrase(404), "Not Found");
        assert_eq!(reason_phrase(799), "");
        assert_eq!(Body::Static(b"abc").length(), Some(3));
    }
}
