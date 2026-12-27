//! Static file serving: types, index files, validators, ranges and path
//! containment.
#![allow(missing_docs, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::net::SocketAddr;

use common::{TempDir, exchange, get};
use pdfc_http::{Router, Server, ServerConfig, StaticFiles};

struct Site {
    dir: TempDir,
    outside: TempDir,
    server: Server,
    big: Vec<u8>,
}

impl Site {
    fn address(&self) -> SocketAddr {
        self.server.local_addr()
    }
}

fn site(spa: bool) -> Site {
    let dir = TempDir::new("static");
    let outside = TempDir::new("outside");
    outside.write("secret.txt", b"top secret");
    dir.write("index.html", b"<h1>home</h1>");
    dir.write("app.wasm", b"\0asm\x01\0\0\0");
    dir.write("js/main.mjs", b"export {};");
    dir.write("data/info.json", b"{\"a\":1}");
    dir.write("docs/index.html", b"docs index");
    dir.write("fonts/f.woff2", b"wOF2");
    dir.write("space name.txt", b"spaced");
    dir.write(".env", b"SECRET=1");
    dir.write(".well-known/security.txt", b"contact");
    dir.write("empty.txt", b"");
    let big = common::pseudo_random(3, 300_000);
    dir.write("big.bin", &big);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            dir.path().join("escape.txt"),
        )
        .unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("escape-dir")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("index.html"), dir.path().join("alias.html"))
            .unwrap();
    }
    let files = StaticFiles::new(dir.path())
        .unwrap()
        .spa_fallback(spa)
        .cache_control("no-cache");
    let mut router = Router::new();
    router.static_files("/", files);
    let server = Server::bind_loopback(0, ServerConfig::default(), router).unwrap();
    Site {
        dir,
        outside,
        server,
        big,
    }
}

fn request(address: SocketAddr, extra_headers: &str, path: &str) -> common::RawResponse {
    let raw = format!("GET {path} HTTP/1.1\r\nHost: t\r\n{extra_headers}Connection: close\r\n\r\n");
    exchange(address, raw.as_bytes()).unwrap()
}

#[test]
fn types_and_index_files() {
    let site = site(false);
    let address = site.address();
    let home = get(address, "/");
    assert_eq!(home.status, 200);
    assert_eq!(home.text(), "<h1>home</h1>");
    assert_eq!(
        home.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(home.header("cache-control"), Some("no-cache"));
    assert_eq!(home.header("accept-ranges"), Some("bytes"));
    let expected = [
        ("/app.wasm", "application/wasm"),
        ("/js/main.mjs", "text/javascript; charset=utf-8"),
        ("/data/info.json", "application/json"),
        ("/fonts/f.woff2", "font/woff2"),
        ("/space%20name.txt", "text/plain; charset=utf-8"),
        ("/.well-known/security.txt", "text/plain; charset=utf-8"),
    ];
    for (path, mime) in expected {
        let response = get(address, path);
        assert_eq!(response.status, 200, "{path}");
        assert_eq!(response.header("content-type"), Some(mime), "{path}");
    }
    assert_eq!(get(address, "/docs/").text(), "docs index");
    let redirect = get(address, "/docs?x=1");
    assert_eq!(redirect.status, 301);
    assert_eq!(redirect.header("location"), Some("/docs/?x=1"));
    assert_eq!(get(address, "/big.bin").body, site.big);
    let empty = get(address, "/empty.txt");
    assert_eq!((empty.status, empty.body.len()), (200, 0));
    assert_eq!(get(address, "/nope.txt").status, 404);
    assert_eq!(get(address, "/.env").status, 404);
    let head = exchange(
        address,
        b"HEAD /big.bin HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n",
    )
    .unwrap();
    assert_eq!(head.header("content-length"), Some("300000"));
    assert_eq!(head.body.len(), 0);
    let post = exchange(
        address,
        b"POST /index.html HTTP/1.1\r\nHost: t\r\nContent-Length: 0\r\n\r\n",
    )
    .unwrap();
    assert_eq!(post.status, 405);
}

#[test]
fn traversal_attempts_are_refused() {
    let site = site(false);
    let address = site.address();
    let attempts = [
        "/../outside/secret.txt",
        "/%2e%2e/secret.txt",
        "/%2E%2E/%2E%2E/etc/passwd",
        "/js/..%2f..%2fetc%2fpasswd",
        "/..%2fsecret.txt",
        "/js%2f..%2f..%2fsecret.txt",
        "/..%5csecret.txt",
        "/%00index.html",
        "/index.html%00.txt",
        "//etc/passwd",
        "/%2fetc%2fpasswd",
        "/%c0%ae%c0%ae/secret.txt",
        "/%252e%252e/secret.txt",
        "/escape.txt",
        "/escape-dir/secret.txt",
        "/js/../../secret.txt",
    ];
    for path in attempts {
        let response = get(address, path);
        assert!(
            matches!(response.status, 400 | 403 | 404),
            "{path} gave {}",
            response.status
        );
        assert!(!response.text().contains("top secret"), "{path} leaked");
    }
    // A symbolic link that stays inside the root is fine, with its own type.
    #[cfg(unix)]
    assert_eq!(get(address, "/alias.html").text(), "<h1>home</h1>");
    // `.` segments and a `..` that stays inside are normalised by rejection,
    // never by resolving them.
    assert_eq!(get(address, "/./index.html").status, 200);
    assert_eq!(get(address, "/js/../index.html").status, 403);
}

#[test]
fn conditional_requests() {
    let site = site(false);
    let address = site.address();
    let first = get(address, "/index.html");
    let etag = first.header("etag").unwrap().to_owned();
    let modified = first.header("last-modified").unwrap().to_owned();
    assert!(etag.starts_with('"') && etag.ends_with('"'));

    let not_modified = request(
        address,
        &format!("If-None-Match: \"other\", {etag}\r\n"),
        "/index.html",
    );
    assert_eq!(not_modified.status, 304);
    assert_eq!(not_modified.body.len(), 0);
    assert_eq!(not_modified.header("etag"), Some(etag.as_str()));
    let weak = request(
        address,
        &format!("If-None-Match: W/{etag}\r\n"),
        "/index.html",
    );
    assert_eq!(weak.status, 304);
    assert_eq!(
        request(address, "If-None-Match: \"x\"\r\n", "/index.html").status,
        200
    );
    let since = request(
        address,
        &format!("If-Modified-Since: {modified}\r\n"),
        "/index.html",
    );
    assert_eq!(since.status, 304);
    let old = request(
        address,
        "If-Modified-Since: Thu, 01 Jan 1970 00:00:00 GMT\r\n",
        "/index.html",
    );
    assert_eq!(old.status, 200);
    // If-None-Match takes precedence over If-Modified-Since.
    let both = request(
        address,
        &format!("If-None-Match: \"x\"\r\nIf-Modified-Since: {modified}\r\n"),
        "/index.html",
    );
    assert_eq!(both.status, 200);
}

#[test]
fn byte_ranges() {
    let site = site(false);
    let address = site.address();
    let partial = request(address, "Range: bytes=100-199\r\n", "/big.bin");
    assert_eq!(partial.status, 206);
    assert_eq!(
        partial.header("content-range"),
        Some("bytes 100-199/300000")
    );
    assert_eq!(partial.body, site.big[100..200]);
    let suffix = request(address, "Range: bytes=-10\r\n", "/big.bin");
    assert_eq!(suffix.body, site.big[299_990..]);
    let open = request(address, "Range: bytes=299999-\r\n", "/big.bin");
    assert_eq!(open.body, site.big[299_999..]);
    let unsatisfiable = request(address, "Range: bytes=300000-\r\n", "/big.bin");
    assert_eq!(unsatisfiable.status, 416);
    assert_eq!(
        unsatisfiable.header("content-range"),
        Some("bytes */300000")
    );
    let multi = request(address, "Range: bytes=0-1,5-6\r\n", "/big.bin");
    assert_eq!((multi.status, multi.body.len()), (200, 300_000));

    let etag = get(address, "/big.bin").header("etag").unwrap().to_owned();
    let if_range = request(
        address,
        &format!("Range: bytes=0-9\r\nIf-Range: {etag}\r\n"),
        "/big.bin",
    );
    assert_eq!(if_range.status, 206);
    let stale = request(
        address,
        "Range: bytes=0-9\r\nIf-Range: \"stale\"\r\n",
        "/big.bin",
    );
    assert_eq!((stale.status, stale.body.len()), (200, 300_000));
}

#[test]
fn single_page_app_fallback() {
    let site = site(true);
    let address = site.address();
    assert_eq!(get(address, "/settings/profile").text(), "<h1>home</h1>");
    assert_eq!(get(address, "/missing.js").status, 404);
    assert_eq!(get(address, "/%2e%2e/x").status, 403);
}

#[test]
fn constructor_rejects_files() {
    let dir = TempDir::new("ctor");
    let file = dir.write("file.txt", b"x");
    assert!(StaticFiles::new(&file).is_err());
    assert!(StaticFiles::new(dir.path().join("missing")).is_err());
    let files = StaticFiles::new(dir.path()).unwrap().index_file("file.txt");
    assert_eq!(files.root(), std::fs::canonicalize(dir.path()).unwrap());
}

#[test]
fn cached_files_reflect_edits_deletions_and_symlink_swaps() {
    let site = site(false);
    let address = site.address();
    site.dir.write("live.txt", b"v1");
    assert_eq!(get(address, "/live.txt").text(), "v1");
    assert_eq!(get(address, "/live.txt").text(), "v1");

    site.dir.write("live.txt", b"version-2");
    assert_eq!(get(address, "/live.txt").text(), "version-2");

    std::fs::remove_file(site.dir.path().join("live.txt")).unwrap();
    assert_eq!(get(address, "/live.txt").status, 404);

    #[cfg(unix)]
    {
        site.dir.write("swap.txt", b"safe");
        assert_eq!(get(address, "/swap.txt").text(), "safe");
        std::fs::remove_file(site.dir.path().join("swap.txt")).unwrap();
        std::os::unix::fs::symlink(
            site.outside.path().join("secret.txt"),
            site.dir.path().join("swap.txt"),
        )
        .unwrap();
        assert_eq!(get(address, "/swap.txt").status, 403);
    }
}
