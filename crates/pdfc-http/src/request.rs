//! A request as handlers see it.

use std::net::SocketAddr;

use crate::parse::{Method, RequestHead, Version};
use crate::percent::parse_query;

/// Largest request body buffer retained on a worker between requests.
const BODY_RETAIN_BYTES_MAX: usize = 16 * 1024;
/// Most route parameters retained in `Request` capacity between requests.
const PARAMS_RETAIN_MAX: usize = 8;

/// A complete request: the parsed head, the whole body (chunked framing
/// already removed), route captures and the peer address.
#[derive(Clone, Debug, Default)]
pub struct Request {
    head: RequestHead,
    body: Vec<u8>,
    params: Vec<(String, String)>,
    wildcard: Option<String>,
    peer: Option<SocketAddr>,
}

impl Request {
    /// A request from a parsed head and its body, without route captures
    /// or peer address. Useful for calling handlers directly in tests.
    #[must_use]
    pub fn new(head: RequestHead, body: Vec<u8>) -> Self {
        Self {
            head,
            body,
            params: Vec::new(),
            wildcard: None,
            peer: None,
        }
    }

    pub(crate) fn set_peer(&mut self, peer: Option<SocketAddr>) {
        self.peer = peer;
    }

    pub(crate) fn reset_for_reuse(&mut self) {
        self.head.reset_for_reuse();
        if self.body.capacity() > BODY_RETAIN_BYTES_MAX {
            self.body = Vec::new();
        } else {
            self.body.clear();
        }
        if self.params.capacity() > PARAMS_RETAIN_MAX {
            self.params = Vec::new();
        } else {
            self.params.clear();
        }
        self.wildcard = None;
    }

    pub(crate) fn head_mut(&mut self) -> &mut RequestHead {
        &mut self.head
    }

    pub(crate) fn body_mut(&mut self) -> &mut Vec<u8> {
        &mut self.body
    }

    pub(crate) fn set_captures(&mut self, params: Vec<(String, String)>, wildcard: Option<String>) {
        if !self.params.is_empty() || !params.is_empty() {
            self.params = params;
        }
        self.wildcard = wildcard;
    }

    /// The parsed head.
    #[must_use]
    pub fn head(&self) -> &RequestHead {
        &self.head
    }

    /// The request method.
    #[must_use]
    pub fn method(&self) -> Method {
        self.head.method()
    }

    /// The method as sent.
    #[must_use]
    pub fn method_str(&self) -> &str {
        self.head.method_str()
    }

    /// The path, still percent-encoded, without the query. Never empty:
    /// an absolute-form target without a path reads as `/`.
    #[must_use]
    pub fn path(&self) -> &str {
        match self.head.path() {
            "" => "/",
            path => path,
        }
    }

    /// The raw query string, without `?`.
    #[must_use]
    pub fn query(&self) -> Option<&str> {
        self.head.query()
    }

    /// The decoded query pairs, in order.
    #[must_use]
    pub fn query_pairs(&self) -> Vec<(String, String)> {
        self.head.query().map(parse_query).unwrap_or_default()
    }

    /// The decoded value of the first query parameter named `name`.
    #[must_use]
    pub fn query_param(&self, name: &str) -> Option<String> {
        self.query_pairs()
            .into_iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v)
    }

    /// The protocol version.
    #[must_use]
    pub fn version(&self) -> Version {
        self.head.version()
    }

    /// The first header named `name` (case-insensitive).
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.head.header(name)
    }

    /// All headers in the order received.
    pub fn headers(&self) -> impl Iterator<Item = (&str, &str)> {
        self.head.headers()
    }

    /// The body bytes; empty when the request had none.
    #[must_use]
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// The body as UTF-8 text, if it is valid UTF-8.
    #[must_use]
    pub fn body_text(&self) -> Option<&str> {
        std::str::from_utf8(&self.body).ok()
    }

    /// The decoded value of the route parameter `:name`.
    #[must_use]
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// All route parameters as `(name, decoded value)`.
    #[must_use]
    pub fn params(&self) -> &[(String, String)] {
        &self.params
    }

    /// What a trailing `*` in the route matched: the rest of the path after
    /// the matched prefix, without its leading `/`, still percent-encoded.
    #[must_use]
    pub fn wildcard(&self) -> Option<&str> {
        self.wildcard.as_deref()
    }

    /// The client's address, when the request came over a socket.
    #[must_use]
    pub fn peer_addr(&self) -> Option<SocketAddr> {
        self.peer
    }
}
