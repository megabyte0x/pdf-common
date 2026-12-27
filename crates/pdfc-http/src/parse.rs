//! Request head parsing (RFC 9112 §2-§7, RFC 9110 §5).
//!
//! The parser works on a complete head held in one buffer: it finds the
//! blank line that ends the head, validates every byte of the request line
//! and the header lines against the grammar, and records each part as a
//! byte range into one owned copy of the head. Parsing a head costs two
//! allocations, whatever the number of headers.

use crate::config::Limits;
use crate::error::ParseError;

/// Request methods (RFC 9110 §9). Extension methods are [`Method::Other`];
/// their name is in [`RequestHead::method_str`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Method {
    /// `GET`
    #[default]
    Get,
    /// `HEAD`
    Head,
    /// `POST`
    Post,
    /// `PUT`
    Put,
    /// `DELETE`
    Delete,
    /// `PATCH` (RFC 5789)
    Patch,
    /// `OPTIONS`
    Options,
    /// `TRACE`
    Trace,
    /// `CONNECT`
    Connect,
    /// Any other method token.
    Other,
}

impl Method {
    fn from_token(token: &[u8]) -> Self {
        match token {
            b"GET" => Self::Get,
            b"HEAD" => Self::Head,
            b"POST" => Self::Post,
            b"PUT" => Self::Put,
            b"DELETE" => Self::Delete,
            b"PATCH" => Self::Patch,
            b"OPTIONS" => Self::Options,
            b"TRACE" => Self::Trace,
            b"CONNECT" => Self::Connect,
            _ => Self::Other,
        }
    }

    /// The method's name; `None` for [`Method::Other`].
    #[must_use]
    pub fn as_str(self) -> Option<&'static str> {
        Some(match self {
            Self::Get => "GET",
            Self::Head => "HEAD",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Delete => "DELETE",
            Self::Patch => "PATCH",
            Self::Options => "OPTIONS",
            Self::Trace => "TRACE",
            Self::Connect => "CONNECT",
            Self::Other => return None,
        })
    }
}

/// HTTP versions this server speaks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Version {
    /// HTTP/1.0: connections close after each response unless the client
    /// asks for keep-alive.
    Http10,
    /// HTTP/1.1.
    #[default]
    Http11,
}

/// How the request body is delimited (RFC 9112 §6).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum BodyFraming {
    /// No body.
    #[default]
    None,
    /// `Content-Length` bytes.
    Length(u64),
    /// `Transfer-Encoding: chunked`.
    Chunked,
}

/// A byte range into [`RequestHead::text`]; heads are under 4 GiB.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Span {
    start: u32,
    end: u32,
}

impl Span {
    fn new(start: usize, end: usize) -> Self {
        debug_assert!(start <= end && u32::try_from(end).is_ok());
        Self {
            start: start as u32,
            end: end as u32,
        }
    }

    fn get(self, text: &str) -> &str {
        &text[self.start as usize..self.end as usize]
    }
}

#[derive(Clone, Copy, Debug)]
struct HeaderSpan {
    name: Span,
    value: Span,
}

const INLINE_HEADER_SPANS: usize = 16;

#[derive(Clone, Copy, Debug, Default)]
struct ShortHeaderSpan {
    name_start: u16,
    name_end: u16,
    value_start: u16,
    value_end: u16,
}

#[derive(Clone, Debug)]
struct HeaderTable {
    inline: [ShortHeaderSpan; INLINE_HEADER_SPANS],
    inline_len: u8,
    overflow: Vec<HeaderSpan>,
}

impl Default for HeaderTable {
    fn default() -> Self {
        Self::new()
    }
}

impl HeaderTable {
    const fn new() -> Self {
        Self {
            inline: [ShortHeaderSpan {
                name_start: 0,
                name_end: 0,
                value_start: 0,
                value_end: 0,
            }; INLINE_HEADER_SPANS],
            inline_len: 0,
            overflow: Vec::new(),
        }
    }

    fn clear(&mut self) {
        self.inline_len = 0;
        self.overflow.clear();
    }

    fn reset_for_reuse(&mut self) {
        self.inline_len = 0;
        if self.overflow.capacity() > 64 {
            self.overflow = Vec::new();
        } else {
            self.overflow.clear();
        }
    }

    fn len(&self) -> usize {
        usize::from(self.inline_len) + self.overflow.len()
    }

    fn push(&mut self, name_start: usize, name_end: usize, value_start: usize, value_end: usize) {
        if (self.inline_len as usize) < INLINE_HEADER_SPANS
            && self.overflow.is_empty()
            && u16::try_from(value_end).is_ok()
        {
            self.inline[self.inline_len as usize] = ShortHeaderSpan {
                name_start: name_start as u16,
                name_end: name_end as u16,
                value_start: value_start as u16,
                value_end: value_end as u16,
            };
            self.inline_len += 1;
        } else {
            self.overflow.push(HeaderSpan {
                name: Span::new(name_start, name_end),
                value: Span::new(value_start, value_end),
            });
        }
    }

    fn iter<'a>(&'a self, text: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
        self.inline[..usize::from(self.inline_len)]
            .iter()
            .map(move |h| {
                (
                    &text[usize::from(h.name_start)..usize::from(h.name_end)],
                    &text[usize::from(h.value_start)..usize::from(h.value_end)],
                )
            })
            .chain(
                self.overflow
                    .iter()
                    .map(move |h| (h.name.get(text), h.value.get(text))),
            )
    }
}

/// A parsed request line and header section.
#[derive(Clone, Debug, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct RequestHead {
    text: String,
    method: Method,
    method_span: Span,
    target_span: Span,
    path_span: Span,
    query_span: Option<Span>,
    version: Version,
    headers: HeaderTable,
    pub(crate) framing: BodyFraming,
    pub(crate) connection_close: bool,
    pub(crate) connection_keep_alive: bool,
    pub(crate) connection_upgrade: bool,
    pub(crate) expect_continue: bool,
}

impl RequestHead {
    /// Shrinks oversized internal allocations before a worker recycles this
    /// struct across requests or connections.
    pub(crate) fn reset_for_reuse(&mut self) {
        if self.text.capacity() > 4096 {
            self.text = String::new();
        } else {
            self.text.clear();
        }
        self.headers.reset_for_reuse();
    }

    /// The request method.
    #[must_use]
    pub fn method(&self) -> Method {
        self.method
    }

    /// The method as sent, including extension methods.
    #[must_use]
    pub fn method_str(&self) -> &str {
        self.method_span.get(&self.text)
    }

    /// The request target exactly as sent (`/a/b?c=d`, an absolute URI, or `*`).
    #[must_use]
    pub fn target(&self) -> &str {
        self.target_span.get(&self.text)
    }

    /// The path of the target, still percent-encoded, without the query.
    /// For an absolute-form target this is the part after the authority;
    /// for `*` it is `*`.
    #[must_use]
    pub fn path(&self) -> &str {
        self.path_span.get(&self.text)
    }

    /// The query string after `?`, still encoded, if the target has one.
    #[must_use]
    pub fn query(&self) -> Option<&str> {
        self.query_span.map(|span| span.get(&self.text))
    }

    /// The protocol version.
    #[must_use]
    pub fn version(&self) -> Version {
        self.version
    }

    /// The value of the first header named `name` (case-insensitive).
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v)
    }

    /// Every header as `(name, value)` in the order received; values have
    /// surrounding whitespace removed.
    pub fn headers(&self) -> impl Iterator<Item = (&str, &str)> {
        self.headers.iter(&self.text)
    }

    /// Number of header fields.
    #[must_use]
    pub fn header_count(&self) -> usize {
        self.headers.len()
    }

    /// Whether the header `name` contains `token` in its comma-separated
    /// list, in any instance of the header (case-insensitive).
    #[must_use]
    pub fn header_has_token(&self, name: &str, token: &str) -> bool {
        self.headers()
            .filter(|(n, _)| n.eq_ignore_ascii_case(name))
            .any(|(_, v)| list_contains(v, token))
    }

    /// The declared `Content-Length`, if the body is length-delimited.
    #[must_use]
    pub fn content_length(&self) -> Option<u64> {
        match self.framing {
            BodyFraming::Length(length) => Some(length),
            BodyFraming::None | BodyFraming::Chunked => None,
        }
    }

    /// Whether the body uses chunked transfer coding.
    #[must_use]
    pub fn is_chunked(&self) -> bool {
        self.framing == BodyFraming::Chunked
    }

    /// Whether the connection may stay open after this request.
    #[must_use]
    pub fn wants_keep_alive(&self) -> bool {
        match self.version {
            Version::Http11 => !self.connection_close,
            Version::Http10 => self.connection_keep_alive && !self.connection_close,
        }
    }
}

/// Whether a comma-separated header value contains `token`, ignoring case
/// and optional whitespace (RFC 9110 §5.6.1).
pub(crate) fn list_contains(value: &str, token: &str) -> bool {
    value
        .split(',')
        .any(|item| item.trim_matches([' ', '\t']).eq_ignore_ascii_case(token))
}

/// Byte classes for the request grammar.
const CLASS_TOKEN: u8 = 1;
/// Visible ASCII other than space: allowed in a request target.
const CLASS_TARGET: u8 = 2;
/// field-vchar, SP, HTAB and obs-text: allowed in a header value.
const CLASS_VALUE: u8 = 4;

const fn build_classes() -> [u8; 256] {
    let mut table = [0_u8; 256];
    let mut byte = 0;
    while byte < 256 {
        let b = byte as u8;
        let mut class = 0;
        let is_delimiter = matches!(
            b,
            b'"' | b'('
                | b')'
                | b','
                | b'/'
                | b':'
                | b';'
                | b'<'
                | b'='
                | b'>'
                | b'?'
                | b'@'
                | b'['
                | b'\\'
                | b']'
                | b'{'
                | b'}'
        );
        if b > 0x20 && b < 0x7f && !is_delimiter {
            class |= CLASS_TOKEN;
        }
        if b > 0x20 && b < 0x7f {
            class |= CLASS_TARGET;
        }
        if (b >= 0x20 && b != 0x7f) || b == b'\t' {
            class |= CLASS_VALUE;
        }
        table[byte] = class;
        byte += 1;
    }
    table
}

static CLASSES: [u8; 256] = build_classes();

const _: () = {
    let table = build_classes();
    assert!(table[b'a' as usize] & CLASS_TOKEN != 0);
    assert!(table[b':' as usize] & CLASS_TOKEN == 0);
    assert!(table[b' ' as usize] & CLASS_TARGET == 0);
    assert!(table[b'\r' as usize] & CLASS_VALUE == 0);
    assert!(table[0x80] & CLASS_VALUE != 0);
};

fn all_in_class(bytes: &[u8], class: u8) -> bool {
    bytes.iter().all(|&b| CLASSES[b as usize] & class != 0)
}

/// Finds the first `needle` in `haystack`, eight bytes at a time.
pub(crate) fn find_byte(haystack: &[u8], needle: u8) -> Option<usize> {
    const LOW_BITS: u64 = 0x0101_0101_0101_0101;
    const HIGH_BITS: u64 = 0x8080_8080_8080_8080;
    let repeated = LOW_BITS * u64::from(needle);
    let (chunks, rest) = haystack.as_chunks::<8>();
    for (index, chunk) in chunks.iter().enumerate() {
        let x = u64::from_le_bytes(*chunk) ^ repeated;
        // The lowest flagged byte is exact; higher ones may be false hits.
        let zero_bytes = x.wrapping_sub(LOW_BITS) & !x & HIGH_BITS;
        if zero_bytes != 0 {
            return Some(index * 8 + (zero_bytes.trailing_zeros() / 8) as usize);
        }
    }
    let tail = chunks.len() * 8;
    rest.iter().position(|&b| b == needle).map(|at| tail + at)
}

/// Most empty lines tolerated before a request line (RFC 9112 §2.2).
const LEADING_EMPTY_LINES_MAX: usize = 8;

/// Strips one trailing `\r` from a line.
fn strip_cr(line: &[u8]) -> &[u8] {
    line.strip_suffix(b"\r").unwrap_or(line)
}

/// Index of the first byte at or after `from` that is not printable ASCII
/// (0x20 to 0x7E), eight bytes at a time; `bytes.len()` if there is none.
fn scan_printable(bytes: &[u8], from: usize) -> usize {
    const LOW_BITS: u64 = 0x0101_0101_0101_0101;
    const HIGH_BITS: u64 = 0x8080_8080_8080_8080;
    let mut at = from;
    while at + 8 <= bytes.len() {
        let mut word = [0_u8; 8];
        word.copy_from_slice(&bytes[at..at + 8]);
        let x = u64::from_le_bytes(word);
        let delete = x ^ (LOW_BITS * 0x7F);
        // High bit set, a byte below 0x20, or a byte equal to 0x7F.
        let special = (x
            | (x.wrapping_sub(LOW_BITS * 0x20) & !x)
            | (delete.wrapping_sub(LOW_BITS) & !delete))
            & HIGH_BITS;
        if special != 0 {
            break;
        }
        at += 8;
    }
    while at < bytes.len() && (0x20..0x7f).contains(&bytes[at]) {
        at += 1;
    }
    at
}

/// The parse state of a head that may still be incomplete.
enum Step<T> {
    Done(T),
    /// More bytes are needed.
    Incomplete,
}

/// Parses a request head. Returns the head and the number of bytes it
/// occupied in `buffer` (including leading empty lines), or `Ok(None)` when
/// the head is not complete yet.
///
/// The head is parsed in one pass: the request line is located with a
/// word-at-a-time search, and every header byte is validated as it is
/// scanned. Errors are reported as soon as the bytes seen so far show them,
/// even when the head is incomplete.
///
/// # Errors
///
/// A [`ParseError`] names the defect and, through
/// [`ParseError::status`], the response status a server should send.
///
/// # Panics
///
/// If `limits` fails [`Limits::is_valid`].
///
/// ```
/// use pdfc_http::{Limits, Method, parse_request_head};
///
/// let raw = b"GET /app/index.html?v=2 HTTP/1.1\r\nHost: localhost\r\n\r\n";
/// let (head, used) = parse_request_head(raw, &Limits::default())?.expect("complete");
/// assert_eq!(used, raw.len());
/// assert_eq!(head.method(), Method::Get);
/// assert_eq!(head.path(), "/app/index.html");
/// assert_eq!(head.query(), Some("v=2"));
/// assert_eq!(head.header("host"), Some("localhost"));
/// # Ok::<(), pdfc_http::ParseError>(())
/// ```
pub fn parse_request_head(
    buffer: &[u8],
    limits: &Limits,
) -> Result<Option<(RequestHead, usize)>, ParseError> {
    let mut head = RequestHead::default();
    match parse_request_head_into(buffer, limits, &mut head)? {
        Some(used) => Ok(Some((head, used))),
        None => Ok(None),
    }
}

/// Parses a request head into `out`, reusing `out.text` and `out.headers`
/// allocations when already sized.
pub(crate) fn parse_request_head_into(
    buffer: &[u8],
    limits: &Limits,
    out: &mut RequestHead,
) -> Result<Option<usize>, ParseError> {
    assert!(limits.is_valid());
    let mut skip = 0;
    for _ in 0..LEADING_EMPTY_LINES_MAX {
        match buffer[skip..] {
            [b'\r', b'\n', ..] => skip += 2,
            [b'\n', ..] => skip += 1,
            _ => break,
        }
    }
    let bytes = &buffer[skip..];
    let window = &bytes[..bytes.len().min(limits.request_line_bytes_max + 2)];
    let Some(line_end) = find_byte(window, b'\n') else {
        return if window.len() >= limits.request_line_bytes_max + 2 {
            Err(ParseError::RequestLineTooLong)
        } else {
            Ok(None)
        };
    };
    let request_line = strip_cr(&bytes[..line_end]);
    if request_line.len() > limits.request_line_bytes_max {
        return Err(ParseError::RequestLineTooLong);
    }
    let line = parse_request_line(request_line)?;
    out.headers.clear();
    let mut sem = Semantics::default();
    let head_end = match scan_headers(bytes, line_end + 1, limits, &mut out.headers, &mut sem)? {
        Step::Done(end) => end,
        Step::Incomplete if bytes.len() >= limits.head_bytes_max => {
            return Err(ParseError::HeadTooLarge);
        }
        Step::Incomplete => return Ok(None),
    };
    let text = std::str::from_utf8(&bytes[..head_end])
        .map_err(|_| ParseError::Malformed("head is not UTF-8"))?;
    let framing = sem.finish(line.version, limits)?;
    out.text.clear();
    out.text.push_str(text);
    out.method = line.method;
    out.method_span = line.method_span;
    out.target_span = line.target_span;
    out.path_span = line.path_span;
    out.query_span = line.query_span;
    out.version = line.version;
    out.framing = framing;
    out.connection_close = sem.connection_close;
    out.connection_keep_alive = sem.connection_keep_alive;
    out.connection_upgrade = sem.connection_upgrade;
    out.expect_continue = sem.expect_continue;
    Ok(Some(skip + head_end))
}

#[derive(Default)]
#[allow(clippy::struct_excessive_bools)]
struct Semantics {
    content_length: Option<u64>,
    transfer_encoding: bool,
    chunked_last: bool,
    host_count: usize,
    connection_close: bool,
    connection_keep_alive: bool,
    connection_upgrade: bool,
    expect_continue: bool,
    deferred_error: Option<ParseError>,
}

impl Semantics {
    fn observe(&mut self, name: &[u8], value: &[u8]) {
        if self.deferred_error.is_some() {
            return;
        }
        if let Err(error) = self.observe_checked(name, value) {
            self.deferred_error = Some(error);
        }
    }

    fn observe_checked(&mut self, name: &[u8], value: &[u8]) -> Result<(), ParseError> {
        match name.len() {
            4 if name.eq_ignore_ascii_case(b"host") => self.host_count += 1,
            6 if name.eq_ignore_ascii_case(b"expect") => {
                if !value.eq_ignore_ascii_case(b"100-continue") {
                    return Err(ParseError::ExpectationFailed);
                }
                self.expect_continue = true;
            }
            10 if name.eq_ignore_ascii_case(b"connection") => {
                for token in value.split(|&b| b == b',').map(trim_ows_bytes) {
                    self.connection_close |= token.eq_ignore_ascii_case(b"close");
                    self.connection_keep_alive |= token.eq_ignore_ascii_case(b"keep-alive");
                    self.connection_upgrade |= token.eq_ignore_ascii_case(b"upgrade");
                }
            }
            14 if name.eq_ignore_ascii_case(b"content-length") => {
                let length = parse_content_length_bytes(value)?;
                if self
                    .content_length
                    .is_some_and(|previous| previous != length)
                {
                    return Err(ParseError::Malformed("conflicting Content-Length"));
                }
                self.content_length = Some(length);
            }
            17 if name.eq_ignore_ascii_case(b"transfer-encoding") => {
                for coding in value.split(|&b| b == b',').map(trim_ows_bytes) {
                    if coding.is_empty() {
                        continue;
                    }
                    if self.chunked_last || !coding.eq_ignore_ascii_case(b"chunked") {
                        return Err(ParseError::UnsupportedTransferEncoding);
                    }
                    self.chunked_last = true;
                }
                self.transfer_encoding = true;
            }
            _ => {}
        }
        Ok(())
    }

    fn finish(&mut self, version: Version, limits: &Limits) -> Result<BodyFraming, ParseError> {
        if let Some(error) = self.deferred_error.take() {
            return Err(error);
        }
        if version == Version::Http11 && self.host_count != 1 {
            return Err(ParseError::Malformed(
                "HTTP/1.1 needs exactly one Host header",
            ));
        }
        if self.host_count > 1 {
            return Err(ParseError::Malformed("repeated Host header"));
        }
        match (self.transfer_encoding, self.content_length) {
            (true, Some(_)) => Err(ParseError::Malformed(
                "Content-Length with Transfer-Encoding",
            )),
            (true, None) if version == Version::Http10 => {
                Err(ParseError::Malformed("Transfer-Encoding in HTTP/1.0"))
            }
            (true, None) if !self.chunked_last => Err(ParseError::Malformed("Transfer-Encoding")),
            (true, None) => Ok(BodyFraming::Chunked),
            (false, Some(length)) if length > limits.body_bytes_max as u64 => {
                Err(ParseError::BodyTooLarge)
            }
            (false, Some(0) | None) => Ok(BodyFraming::None),
            (false, Some(length)) => Ok(BodyFraming::Length(length)),
        }
    }
}

fn trim_ows_bytes(mut bytes: &[u8]) -> &[u8] {
    while let [b' ' | b'\t', rest @ ..] = bytes {
        bytes = rest;
    }
    while let [rest @ .., b' ' | b'\t'] = bytes {
        bytes = rest;
    }
    bytes
}

/// Scans header lines from `at` up to and including the blank line,
/// recording each field. Returns the offset just past the blank line.
fn scan_headers(
    bytes: &[u8],
    mut at: usize,
    limits: &Limits,
    headers: &mut HeaderTable,
    sem: &mut Semantics,
) -> Result<Step<usize>, ParseError> {
    let length = bytes.len().min(limits.head_bytes_max);
    // Each pass consumes one line (at least one byte) or returns.
    for _ in 0..=limits.head_bytes_max {
        let Some(&first) = bytes.get(at).filter(|_| at < length) else {
            return Ok(Step::Incomplete);
        };
        match first {
            b'\n' => return Ok(Step::Done(at + 1)),
            b'\r' => {
                return match bytes.get(at + 1) {
                    Some(b'\n') => Ok(Step::Done(at + 2)),
                    Some(_) => Err(ParseError::Malformed("bare CR in head")),
                    None => Ok(Step::Incomplete),
                };
            }
            b' ' | b'\t' => return Err(ParseError::Malformed("obsolete line folding")),
            _ => {}
        }
        if headers.len() >= limits.header_count_max {
            return Err(ParseError::TooManyHeaders);
        }
        match scan_header_line(bytes, at, length)? {
            Step::Done(((name_start, name_end, value_start, value_end), next)) => {
                sem.observe(&bytes[name_start..name_end], &bytes[value_start..value_end]);
                headers.push(name_start, name_end, value_start, value_end);
                at = next;
            }
            Step::Incomplete => return Ok(Step::Incomplete),
        }
    }
    Err(ParseError::HeadTooLarge)
}

/// Scans one `name: value` line starting at `at`; returns the field byte
/// ranges and the offset of the next line.
#[allow(clippy::type_complexity)]
fn scan_header_line(
    bytes: &[u8],
    at: usize,
    length: usize,
) -> Result<Step<((usize, usize, usize, usize), usize)>, ParseError> {
    let name_start = at;
    let mut at = at;
    while at + 4 <= length
        && (CLASSES[bytes[at] as usize]
            & CLASSES[bytes[at + 1] as usize]
            & CLASSES[bytes[at + 2] as usize]
            & CLASSES[bytes[at + 3] as usize]
            & CLASS_TOKEN)
            != 0
    {
        at += 4;
    }
    while at < length && CLASSES[bytes[at] as usize] & CLASS_TOKEN != 0 {
        at += 1;
    }
    if at == length {
        return Ok(Step::Incomplete);
    }
    if bytes[at] != b':' || at == name_start {
        return Err(ParseError::Malformed("header name"));
    }
    let name_end = at;
    at += 1;
    while at < length && matches!(bytes[at], b' ' | b'\t') {
        at += 1;
    }
    let value_start = at;
    // Fast path for printable ASCII, then a byte-wise pass for tabs and
    // obs-text until the line ending.
    at = scan_printable(&bytes[..length], at);
    while at < length && CLASSES[bytes[at] as usize] & CLASS_VALUE != 0 {
        at = scan_printable(&bytes[..length], at + 1);
    }
    if at == length {
        return Ok(Step::Incomplete);
    }
    let mut value_end = at;
    let next = match bytes[at] {
        b'\n' => at + 1,
        b'\r' if at + 1 == length => return Ok(Step::Incomplete),
        b'\r' if bytes[at + 1] == b'\n' => at + 2,
        _ => return Err(ParseError::Malformed("header value")),
    };
    while value_end > value_start && matches!(bytes[value_end - 1], b' ' | b'\t') {
        value_end -= 1;
    }
    Ok(Step::Done((
        (name_start, name_end, value_start, value_end),
        next,
    )))
}

struct RequestLine {
    method: Method,
    method_span: Span,
    target_span: Span,
    path_span: Span,
    query_span: Option<Span>,
    version: Version,
}

fn parse_request_line(line: &[u8]) -> Result<RequestLine, ParseError> {
    let (method_end, method_kind) = if line.starts_with(b"GET ") {
        (3, Method::Get)
    } else if line.starts_with(b"POST ") {
        (4, Method::Post)
    } else if line.starts_with(b"HEAD ") {
        (4, Method::Head)
    } else {
        let end = find_byte(line, b' ').ok_or(ParseError::Malformed("request line"))?;
        let method = &line[..end];
        if method.is_empty() || !all_in_class(method, CLASS_TOKEN) {
            return Err(ParseError::Malformed("method"));
        }
        (end, Method::from_token(method))
    };
    let target_start = method_end + 1;
    // Fast path: a valid HTTP/1.1 or HTTP/1.0 request line ends with ` HTTP/1.x`
    // and contains no spaces inside the target.
    if line.len() >= target_start + 10 {
        let split = line.len() - 9;
        let maybe_ver = match &line[split..] {
            b" HTTP/1.1" => Some(Version::Http11),
            b" HTTP/1.0" => Some(Version::Http10),
            _ => None,
        };
        if let Some(version) = maybe_ver
            && line[target_start] == b'/'
        {
            let target = &line[target_start..split];
            let mut query_at: Option<usize> = None;
            let mut valid = true;
            for (index, &b) in target.iter().enumerate() {
                if !(0x21..0x7f).contains(&b) || b == b'#' {
                    valid = false;
                    break;
                }
                if b == b'?' && query_at.is_none() {
                    query_at = Some(index);
                }
            }
            if valid {
                let (path_end, query_span) = match query_at {
                    Some(q) => (
                        q,
                        Some(Span::new(target_start + q + 1, target_start + target.len())),
                    ),
                    None => (target.len(), None),
                };
                return Ok(RequestLine {
                    method: method_kind,
                    method_span: Span::new(0, method_end),
                    target_span: Span::new(target_start, split),
                    path_span: Span::new(target_start, target_start + path_end),
                    query_span,
                    version,
                });
            }
        }
    }
    let target_length =
        find_byte(&line[target_start..], b' ').ok_or(ParseError::Malformed("request line"))?;
    let target_end = target_start + target_length;
    let target = &line[target_start..target_end];
    if target.is_empty() || !all_in_class(target, CLASS_TARGET) {
        return Err(ParseError::Malformed("request target"));
    }
    let version = match &line[target_end + 1..] {
        b"HTTP/1.1" => Version::Http11,
        b"HTTP/1.0" => Version::Http10,
        [b'H', b'T', b'T', b'P', b'/', major, b'.', minor]
            if major.is_ascii_digit() && minor.is_ascii_digit() =>
        {
            return Err(ParseError::UnsupportedVersion);
        }
        _ => return Err(ParseError::Malformed("protocol version")),
    };
    let (path_start, path_end, query) = split_target(target, method_kind)?;
    Ok(RequestLine {
        method: method_kind,
        method_span: Span::new(0, method_end),
        target_span: Span::new(target_start, target_end),
        path_span: Span::new(target_start + path_start, target_start + path_end),
        query_span: query.map(|(s, e)| Span::new(target_start + s, target_start + e)),
        version,
    })
}

/// Splits a target into path and query offsets (relative to the target).
#[allow(clippy::type_complexity)]
fn split_target(
    target: &[u8],
    method: Method,
) -> Result<(usize, usize, Option<(usize, usize)>), ParseError> {
    let path_start = if target[0] == b'/' {
        0
    } else if target == b"*" {
        if method != Method::Options {
            return Err(ParseError::Malformed("asterisk target"));
        }
        return Ok((0, 1, None));
    } else {
        absolute_path_start(target)?
    };
    let fragment_free = find_byte(target, b'#').unwrap_or(target.len());
    if fragment_free != target.len() {
        return Err(ParseError::Malformed("fragment in target"));
    }
    match find_byte(&target[path_start..], b'?') {
        Some(at) => Ok((
            path_start,
            path_start + at,
            Some((path_start + at + 1, target.len())),
        )),
        None => Ok((path_start, target.len(), None)),
    }
}

/// For an absolute-form target (`http://host/path`), the offset of its path.
fn absolute_path_start(target: &[u8]) -> Result<usize, ParseError> {
    let lower: [u8; 8] = std::array::from_fn(|i| target.get(i).map_or(0, u8::to_ascii_lowercase));
    let authority_start = if lower.starts_with(b"http://") {
        7
    } else if lower.starts_with(b"https://") {
        8
    } else {
        return Err(ParseError::Malformed("request target"));
    };
    match find_byte(&target[authority_start..], b'/') {
        Some(at) => Ok(authority_start + at),
        // An absolute URI with an empty path; the path "/" is implied, but
        // a span must point into the head, so callers see "" and treat it as "/".
        None => Ok(target.len()),
    }
}

/// Parses a `Content-Length` value: digits, or a list of identical digit
/// strings (RFC 9110 §8.6).
fn parse_content_length_bytes(value: &[u8]) -> Result<u64, ParseError> {
    let mut result: Option<u64> = None;
    for item in value.split(|&b| b == b',') {
        let item = trim_ows_bytes(item);
        if item.is_empty() || item.len() > 19 || !item.iter().all(u8::is_ascii_digit) {
            return Err(ParseError::Malformed("Content-Length"));
        }
        let parsed = item
            .iter()
            .fold(0_u64, |acc, &b| acc * 10 + u64::from(b - b'0'));
        if result.is_some_and(|previous| previous != parsed) {
            return Err(ParseError::Malformed("conflicting Content-Length"));
        }
        result = Some(parsed);
    }
    result.ok_or(ParseError::Malformed("Content-Length"))
}

#[cfg(test)]
#[allow(clippy::panic)]
mod tests {
    use super::*;

    fn parse(raw: &[u8]) -> Result<Option<(RequestHead, usize)>, ParseError> {
        parse_request_head(raw, &Limits::default())
    }

    fn parse_ok(raw: &[u8]) -> RequestHead {
        match parse(raw) {
            Ok(Some((head, used))) => {
                assert_eq!(used, raw.len());
                head
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn find_byte_matches_naive_search() {
        let data: Vec<u8> = (0..300_u32).map(|i| (i * 7 % 251) as u8).collect();
        for start in 0..40 {
            for needle in [0_u8, 10, 13, 200, 250, 255] {
                let slice = &data[start..];
                assert_eq!(
                    find_byte(slice, needle),
                    slice.iter().position(|&b| b == needle)
                );
            }
        }
    }

    #[test]
    fn printable_scan_matches_naive_scan() {
        let mut data: Vec<u8> = (0..200_u32).map(|i| b' ' + (i * 13 % 95) as u8).collect();
        for special in [0x00_u8, 0x09, 0x0a, 0x0d, 0x1f, 0x7f, 0x80, 0xff] {
            for position in [0_usize, 7, 8, 9, 63, 150, 199] {
                let saved = data[position];
                data[position] = special;
                for from in [0, 1, 8, 100] {
                    let naive = (from..data.len())
                        .find(|&i| !(0x20..0x7f).contains(&data[i]))
                        .unwrap_or(data.len());
                    assert_eq!(scan_printable(&data, from), naive);
                }
                data[position] = saved;
            }
        }
    }

    #[test]
    fn parses_a_browser_request() {
        let head = parse_ok(
            b"GET /a%20b/c?x=1&y HTTP/1.1\r\nHost: example\r\nUser-Agent:  test \r\nAccept: */*\r\n\r\n",
        );
        assert_eq!(head.method(), Method::Get);
        assert_eq!(head.method_str(), "GET");
        assert_eq!(head.target(), "/a%20b/c?x=1&y");
        assert_eq!(head.path(), "/a%20b/c");
        assert_eq!(head.query(), Some("x=1&y"));
        assert_eq!(head.version(), Version::Http11);
        assert_eq!(head.header("USER-AGENT"), Some("test"));
        assert_eq!(head.header_count(), 3);
        assert!(head.wants_keep_alive());
        assert_eq!(head.framing, BodyFraming::None);
    }

    #[test]
    fn accepts_bare_line_feeds_and_leading_blank_lines() {
        let head = parse_ok(b"\r\n\nPOST /x HTTP/1.0\nContent-Length: 5\n\n");
        assert_eq!(head.method(), Method::Post);
        assert_eq!(head.content_length(), Some(5));
        assert!(!head.wants_keep_alive());
    }

    #[test]
    fn absolute_and_asterisk_targets() {
        let head = parse_ok(b"GET http://example.com/p?q HTTP/1.1\r\nHost: example.com\r\n\r\n");
        assert_eq!(head.path(), "/p");
        assert_eq!(head.query(), Some("q"));
        let head = parse_ok(b"OPTIONS * HTTP/1.1\r\nHost: a\r\n\r\n");
        assert_eq!(head.path(), "*");
        assert!(parse(b"GET * HTTP/1.1\r\nHost: a\r\n\r\n").is_err());
    }

    #[test]
    fn framing_rules() {
        let chunked = parse_ok(b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n");
        assert!(chunked.is_chunked());
        let cases: [(&[u8], ParseError); 7] = [
            (
                b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\nContent-Length: 3\r\n\r\n",
                ParseError::Malformed("Content-Length with Transfer-Encoding"),
            ),
            (
                b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: gzip, chunked\r\n\r\n",
                ParseError::UnsupportedTransferEncoding,
            ),
            (
                b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 3\r\nContent-Length: 4\r\n\r\n",
                ParseError::Malformed("conflicting Content-Length"),
            ),
            (
                b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: -1\r\n\r\n",
                ParseError::Malformed("Content-Length"),
            ),
            (
                b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 99999999999\r\n\r\n",
                ParseError::BodyTooLarge,
            ),
            (
                b"GET / HTTP/1.1\r\nHost: a\r\nExpect: something\r\n\r\n",
                ParseError::ExpectationFailed,
            ),
            (b"GET / HTTP/1.1\r\n\r\n", ParseError::Malformed("HTTP/1.1 needs exactly one Host header")),
        ];
        for (raw, expected) in cases {
            assert_eq!(
                parse(raw).err(),
                Some(expected),
                "{}",
                String::from_utf8_lossy(raw)
            );
        }
        let same = parse_ok(b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 4, 4\r\n\r\n");
        assert_eq!(same.content_length(), Some(4));
    }

    #[test]
    fn malformed_heads_are_rejected() {
        let bad: [&[u8]; 11] = [
            b"GET / HTTP/1.1\r\nHost: a\r\n folded\r\n\r\n",
            b"GET / HTTP/1.1\r\nHost : a\r\n\r\n",
            b"GET / HTTP/1.1\r\nHost: a\r\nNo colon\r\n\r\n",
            b"GET / HTTP/1.1\r\nHost: a\x01\r\n\r\n",
            b"GET /a b HTTP/1.1\r\nHost: a\r\n\r\n",
            b"G@T / HTTP/1.1\r\nHost: a\r\n\r\n",
            b"GET / HTTX/1.1\r\nHost: a\r\n\r\n",
            b"GET  / HTTP/1.1\r\nHost: a\r\n\r\n",
            b"GET /#frag HTTP/1.1\r\nHost: a\r\n\r\n",
            b"GET ftp://a/ HTTP/1.1\r\nHost: a\r\n\r\n",
            b"GET / HTTP/1.1\r\nHost: \xff\r\n\r\n",
        ];
        for raw in bad {
            assert!(
                matches!(parse(raw), Err(ParseError::Malformed(_))),
                "{}",
                String::from_utf8_lossy(raw)
            );
        }
        assert_eq!(
            parse(b"GET / HTTP/2.0\r\nHost: a\r\n\r\n").err(),
            Some(ParseError::UnsupportedVersion)
        );
    }

    #[test]
    fn limits_are_enforced() {
        let limits = Limits {
            request_line_bytes_max: 32,
            head_bytes_max: 128,
            header_count_max: 3,
            chunk_line_bytes_max: 64,
            ..Limits::default()
        };
        let long_line = [b"GET /".as_slice(), &[b'a'; 64]].concat();
        assert_eq!(
            parse_request_head(&long_line, &limits).err(),
            Some(ParseError::RequestLineTooLong)
        );
        let mut big = b"GET / HTTP/1.1\r\n".to_vec();
        big.extend(std::iter::repeat_n(b"X-Header: value\r\n".as_slice(), 10).flatten());
        let roomy = Limits {
            header_count_max: 100,
            ..limits
        };
        assert_eq!(
            parse_request_head(&big, &roomy).err(),
            Some(ParseError::HeadTooLarge)
        );
        let many = b"GET / HTTP/1.1\r\nHost: a\r\nA: 1\r\nB: 2\r\nC: 3\r\n\r\n";
        assert_eq!(
            parse_request_head(many, &limits).err(),
            Some(ParseError::TooManyHeaders)
        );
    }

    #[test]
    fn list_tokens() {
        assert!(list_contains("keep-alive, Upgrade", "upgrade"));
        assert!(!list_contains("upgraded", "upgrade"));
        let head = parse_ok(b"GET / HTTP/1.0\r\nConnection: Keep-Alive\r\n\r\n");
        assert!(head.wants_keep_alive());
        assert!(head.header_has_token("connection", "keep-alive"));
    }
}
