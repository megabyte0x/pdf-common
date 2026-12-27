//! Routing by method and path pattern.
//!
//! Patterns are `/`-separated segments: a literal (`users`), a capture
//! (`:id`, decoded into [`Request::param`]) or, as the last segment only, a
//! wildcard (`*`) that matches the rest of the path, including nothing
//! ([`Request::wildcard`]). Routes are tried in the order they were added
//! and the first match wins. A path that matches some route but not its
//! method gets `405 Method Not Allowed` with an `Allow` header; `HEAD` falls
//! back to the `GET` route.

use std::sync::Arc;

use crate::parse::Method;
use crate::percent::percent_decode;
use crate::request::Request;
use crate::response::Response;
use crate::static_files::StaticFiles;
use crate::websocket::{WebSocket, WebSocketOptions};

/// Most segments a pattern may have.
const PATTERN_SEGMENTS_MAX: usize = 64;
/// Most path segments the router examines; deeper paths match nothing but
/// wildcards.
const PATH_SEGMENTS_MAX: usize = 1024;
/// Path segments split onto the stack before falling back to a `Vec`.
const INLINE_PATH_SEGMENTS: usize = 16;

/// Something that turns a request into a response. Implemented for every
/// `Fn(&Request) -> Response` that can be shared between threads.
pub trait Handler: Send + Sync + 'static {
    /// Handles one request.
    fn handle(&self, request: &Request) -> Response;
}

impl<F> Handler for F
where
    F: Fn(&Request) -> Response + Send + Sync + 'static,
{
    fn handle(&self, request: &Request) -> Response {
        self(request)
    }
}

/// Something that takes over a connection upgraded to WebSocket.
/// Implemented for every `Fn(&Request, WebSocket)` that can be shared
/// between threads. The connection closes when the handler returns.
pub trait WebSocketHandler: Send + Sync + 'static {
    /// Serves one WebSocket session.
    fn handle(&self, request: &Request, socket: WebSocket);
}

impl<F> WebSocketHandler for F
where
    F: Fn(&Request, WebSocket) + Send + Sync + 'static,
{
    fn handle(&self, request: &Request, socket: WebSocket) {
        self(request, socket);
    }
}

type BeforeHook = Box<dyn Fn(&Request) -> Option<Response> + Send + Sync>;
type AfterHook = Box<dyn Fn(&Request, &mut Response) + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Segment {
    Literal(String),
    Param(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Pattern {
    segments: Vec<Segment>,
    wildcard: bool,
    /// Exact literal path when `!wildcard` and every segment is `Literal`.
    exact: Option<Box<str>>,
}

impl Pattern {
    /// Parses a pattern. Patterns are written by the program, not clients,
    /// so a malformed one is a programming error.
    fn parse(pattern: &str) -> Self {
        assert!(
            pattern.starts_with('/'),
            "route pattern {pattern:?} must start with '/'"
        );
        let parts: Vec<&str> = pattern[1..].split('/').collect();
        assert!(
            parts.len() <= PATTERN_SEGMENTS_MAX,
            "route pattern {pattern:?} is too deep"
        );
        let mut segments = Vec::with_capacity(parts.len());
        let mut wildcard = false;
        let mut all_literal = true;
        for (index, part) in parts.iter().enumerate() {
            if *part == "*" {
                assert!(
                    index + 1 == parts.len(),
                    "'*' must end route pattern {pattern:?}"
                );
                wildcard = true;
                all_literal = false;
            } else if let Some(name) = part.strip_prefix(':') {
                assert!(!name.is_empty(), "empty parameter name in {pattern:?}");
                segments.push(Segment::Param(name.to_owned()));
                all_literal = false;
            } else {
                assert!(
                    !part.contains(['*', '%', '?', '#']),
                    "bad literal in {pattern:?}"
                );
                segments.push(Segment::Literal((*part).to_owned()));
            }
        }
        let exact = all_literal.then(|| pattern.into());
        Self {
            segments,
            wildcard,
            exact,
        }
    }
}

/// The captures of a successful match.
struct Captures {
    params: Vec<(String, String)>,
    wildcard: Option<String>,
}

/// Matches `pattern` against the raw path segments of a request.
fn match_pattern(pattern: &Pattern, path: &str, raw: &[&str]) -> Option<Captures> {
    let fixed = pattern.segments.len();
    // `/static/*` matches `/static` itself as well as everything below it.
    let length_fits = if pattern.wildcard {
        raw.len() >= fixed
    } else {
        raw.len() == fixed
    };
    if !length_fits {
        return None;
    }
    let mut params = Vec::new();
    for (segment, raw_segment) in pattern.segments.iter().zip(raw) {
        let decoded = percent_decode(raw_segment, false)?;
        match segment {
            Segment::Literal(literal) if *literal == *decoded => {}
            Segment::Literal(_) => return None,
            Segment::Param(name) => params.push((name.clone(), decoded.into_owned())),
        }
    }
    let wildcard = pattern.wildcard.then(|| {
        // Byte offset of the first unmatched segment in `path` (after '/').
        let consumed: usize = raw[..fixed].iter().map(|s| s.len() + 1).sum();
        path.get(consumed + 1..).unwrap_or("").to_owned()
    });
    Some(Captures { params, wildcard })
}

#[derive(Clone)]
enum Target {
    Http(Arc<dyn Handler>),
    WebSocket(Arc<dyn WebSocketHandler>, Arc<WebSocketOptions>),
}

#[derive(Clone)]
struct Route {
    /// `None` matches every method.
    method: Option<Method>,
    pattern: Pattern,
    target: Target,
}

/// What the server should do with a request.
pub(crate) enum Action {
    Respond(Response),
    Upgrade(Arc<dyn WebSocketHandler>, Arc<WebSocketOptions>),
}

/// An ordered table of routes plus optional hooks.
///
/// ```
/// use pdfc_http::{Response, Router};
///
/// let mut router = Router::new();
/// router.get("/hello/:name", |request: &pdfc_http::Request| {
///     Response::text(200, format!("hello {}", request.param("name").unwrap_or("")))
/// });
/// ```
#[derive(Default)]
pub struct Router {
    routes: Vec<Route>,
    before: Vec<BeforeHook>,
    after: Vec<AfterHook>,
}

impl std::fmt::Debug for Router {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Router")
            .field("routes", &self.routes.len())
            .field("before", &self.before.len())
            .field("after", &self.after.len())
            .finish()
    }
}

impl Router {
    /// An empty router: every request gets `404 Not Found`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a route for `method` (`None`: any method).
    ///
    /// # Panics
    ///
    /// If `pattern` does not start with `/`, has `*` anywhere but at the
    /// end, has an empty `:` name, or a literal with `*`, `%`, `?` or `#`.
    pub fn route(
        &mut self,
        method: Option<Method>,
        pattern: &str,
        handler: impl Handler,
    ) -> &mut Self {
        self.routes.push(Route {
            method,
            pattern: Pattern::parse(pattern),
            target: Target::Http(Arc::new(handler)),
        });
        self
    }

    /// Adds a `GET` route (which also answers `HEAD`).
    pub fn get(&mut self, pattern: &str, handler: impl Handler) -> &mut Self {
        self.route(Some(Method::Get), pattern, handler)
    }

    /// Adds a `POST` route.
    pub fn post(&mut self, pattern: &str, handler: impl Handler) -> &mut Self {
        self.route(Some(Method::Post), pattern, handler)
    }

    /// Adds a `PUT` route.
    pub fn put(&mut self, pattern: &str, handler: impl Handler) -> &mut Self {
        self.route(Some(Method::Put), pattern, handler)
    }

    /// Adds a `DELETE` route.
    pub fn delete(&mut self, pattern: &str, handler: impl Handler) -> &mut Self {
        self.route(Some(Method::Delete), pattern, handler)
    }

    /// Serves `files` under `prefix` (for example `/` or `/assets`) for
    /// `GET` and `HEAD`.
    pub fn static_files(&mut self, prefix: &str, files: StaticFiles) -> &mut Self {
        let pattern = if prefix.ends_with('/') {
            format!("{prefix}*")
        } else {
            format!("{prefix}/*")
        };
        self.route(Some(Method::Get), &pattern, files)
    }

    /// Accepts WebSocket upgrades on `pattern` with default options.
    pub fn websocket(&mut self, pattern: &str, handler: impl WebSocketHandler) -> &mut Self {
        self.websocket_with(pattern, WebSocketOptions::default(), handler)
    }

    /// Accepts WebSocket upgrades on `pattern` with `options`.
    pub fn websocket_with(
        &mut self,
        pattern: &str,
        options: WebSocketOptions,
        handler: impl WebSocketHandler,
    ) -> &mut Self {
        self.routes.push(Route {
            method: Some(Method::Get),
            pattern: Pattern::parse(pattern),
            target: Target::WebSocket(Arc::new(handler), Arc::new(options)),
        });
        self
    }

    /// Adds a hook run before routing; returning a response skips the route.
    pub fn before(
        &mut self,
        hook: impl Fn(&Request) -> Option<Response> + Send + Sync + 'static,
    ) -> &mut Self {
        self.before.push(Box::new(hook));
        self
    }

    /// Adds a hook run on every response the router produces.
    pub fn after(
        &mut self,
        hook: impl Fn(&Request, &mut Response) + Send + Sync + 'static,
    ) -> &mut Self {
        self.after.push(Box::new(hook));
        self
    }

    /// Routes `request` and runs its handler, returning the response.
    /// WebSocket routes answer `426 Upgrade Required` here; the server
    /// performs real upgrades.
    pub fn handle(&self, request: &mut Request) -> Response {
        match self.dispatch(request) {
            Action::Respond(response) => response,
            Action::Upgrade(..) => Response::status_page(426).with_header("Upgrade", "websocket"),
        }
    }

    pub(crate) fn dispatch(&self, request: &mut Request) -> Action {
        for hook in &self.before {
            if let Some(mut response) = hook(request) {
                self.run_after(request, &mut response);
                return Action::Respond(response);
            }
        }
        let mut response = match self.find(request) {
            Ok((target, captures)) => {
                request.set_captures(captures.params, captures.wildcard);
                match target {
                    Target::Http(handler) => handler.handle(request),
                    Target::WebSocket(handler, options) => {
                        if crate::websocket::is_upgrade_request(request) {
                            return Action::Upgrade(Arc::clone(handler), Arc::clone(options));
                        }
                        Response::status_page(426)
                            .with_header("Upgrade", "websocket")
                            .with_header("Connection", "Upgrade")
                    }
                }
            }
            Err(response) => response,
        };
        self.run_after(request, &mut response);
        Action::Respond(response)
    }

    fn run_after(&self, request: &Request, response: &mut Response) {
        for hook in &self.after {
            hook(request, response);
        }
    }

    /// Finds the route for a request, or the error response.
    fn find(&self, request: &Request) -> Result<(&Target, Captures), Response> {
        let path = request.path();
        if path == "*" {
            return Err(
                Response::new(204).with_header("Allow", "GET, HEAD, POST, PUT, DELETE, OPTIONS")
            );
        }
        let has_percent = path.as_bytes().contains(&b'%');
        let mut inline_raw = [""; INLINE_PATH_SEGMENTS];
        let mut inline_len = 0;
        let mut overflow_raw: Vec<&str> = Vec::new();
        let mut split_done = false;
        let method = request.method();
        let mut allowed: Vec<&'static str> = Vec::new();
        for route in &self.routes {
            let captures = if !has_percent && let Some(exact) = route.pattern.exact.as_deref() {
                if path != exact {
                    continue;
                }
                Captures {
                    params: Vec::new(),
                    wildcard: None,
                }
            } else {
                if !split_done {
                    for segment in path[1..].split('/').take(PATH_SEGMENTS_MAX) {
                        if overflow_raw.is_empty() {
                            if inline_len < INLINE_PATH_SEGMENTS {
                                inline_raw[inline_len] = segment;
                                inline_len += 1;
                            } else {
                                overflow_raw.reserve(INLINE_PATH_SEGMENTS * 2);
                                overflow_raw.extend_from_slice(&inline_raw);
                                overflow_raw.push(segment);
                            }
                        } else {
                            overflow_raw.push(segment);
                        }
                    }
                    split_done = true;
                }
                let raw: &[&str] = if overflow_raw.is_empty() {
                    &inline_raw[..inline_len]
                } else {
                    &overflow_raw
                };
                let Some(captures) = match_pattern(&route.pattern, path, raw) else {
                    continue;
                };
                captures
            };
            match route.method {
                None => return Ok((&route.target, captures)),
                Some(m) if m == method => return Ok((&route.target, captures)),
                // HEAD is GET without the body: the first route that would
                // answer GET answers HEAD too, in registration order.
                Some(Method::Get) if method == Method::Head => {
                    return Ok((&route.target, captures));
                }
                Some(m) => {
                    if let Some(name) = m.as_str() {
                        allowed.push(name);
                    }
                }
            }
        }
        if allowed.is_empty() {
            return Err(Response::status_page(404));
        }
        if allowed.contains(&"GET") {
            allowed.push("HEAD");
        }
        allowed.sort_unstable();
        allowed.dedup();
        Err(Response::status_page(405).with_header("Allow", allowed.join(", ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Limits;
    use crate::parse::parse_request_head;

    fn request(method: &str, target: &str) -> Request {
        let raw = format!("{method} {target} HTTP/1.1\r\nHost: test\r\n\r\n");
        let parsed = parse_request_head(raw.as_bytes(), &Limits::default());
        let Ok(Some((head, _))) = parsed else {
            unreachable!("test request must parse");
        };
        Request::new(head, Vec::new())
    }

    fn body_of(response: &Response) -> String {
        match response.body() {
            crate::response::Body::Bytes(bytes) => String::from_utf8_lossy(bytes).into_owned(),
            crate::response::Body::Static(bytes) => String::from_utf8_lossy(bytes).into_owned(),
            _ => String::new(),
        }
    }

    fn router() -> Router {
        let mut router = Router::new();
        router
            .get("/", |_: &Request| Response::text(200, "root"))
            .get("/users/:id", |r: &Request| {
                Response::text(200, format!("user {}", r.param("id").unwrap_or("?")))
            })
            .post("/users/:id", |_: &Request| Response::text(201, "made"))
            .get("/files/*", |r: &Request| {
                Response::text(200, format!("file [{}]", r.wildcard().unwrap_or("?")))
            })
            .route(None, "/any", |r: &Request| {
                Response::text(200, r.method_str().to_owned())
            });
        router
    }

    #[test]
    fn literal_param_and_wildcard_routes() {
        let router = router();
        let cases = [
            ("GET", "/", 200, "root"),
            ("GET", "/users/42", 200, "user 42"),
            ("GET", "/users/a%20b", 200, "user a b"),
            ("POST", "/users/1", 201, "made"),
            ("GET", "/files", 200, "file []"),
            ("GET", "/files/", 200, "file []"),
            ("GET", "/files/a/b%2Fc", 200, "file [a/b%2Fc]"),
            ("PATCH", "/any", 200, "PATCH"),
            ("PATCH", "/%61ny", 200, "PATCH"),
            ("GET", "/users", 404, "404 Not Found\n"),
            ("GET", "/users/1/x", 404, "404 Not Found\n"),
            ("GET", "/users/%zz", 404, "404 Not Found\n"),
        ];
        for (method, target, status, body) in cases {
            let response = router.handle(&mut request(method, target));
            assert_eq!(response.status(), status, "{method} {target}");
            assert_eq!(body_of(&response), body, "{method} {target}");
        }
    }

    #[test]
    fn head_falls_back_and_405_lists_methods() {
        let router = router();
        assert_eq!(
            router.handle(&mut request("HEAD", "/users/1")).status(),
            200
        );
        let response = router.handle(&mut request("DELETE", "/users/1"));
        assert_eq!(response.status(), 405);
        assert_eq!(response.header("allow"), Some("GET, HEAD, POST"));
        assert_eq!(router.handle(&mut request("OPTIONS", "*")).status(), 204);
    }

    #[test]
    fn hooks_run_in_order() {
        let mut router = router();
        router
            .before(|r: &Request| (r.path() == "/blocked").then(|| Response::text(403, "no")))
            .after(|_: &Request, response: &mut Response| {
                *response =
                    std::mem::replace(response, Response::new(200)).with_header("X-After", "1");
            });
        let blocked = router.handle(&mut request("GET", "/blocked"));
        assert_eq!(blocked.status(), 403);
        assert_eq!(blocked.header("x-after"), Some("1"));
        assert_eq!(
            router.handle(&mut request("GET", "/")).header("x-after"),
            Some("1")
        );
    }

    #[test]
    fn bad_patterns_panic() {
        for bad in ["nope", "/a/*/b", "/:", "/a%20"] {
            let result = std::panic::catch_unwind(|| Pattern::parse(bad));
            assert!(result.is_err(), "{bad}");
        }
    }
}
