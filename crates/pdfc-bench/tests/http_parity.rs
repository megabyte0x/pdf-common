//! Cross-checks pdfc-http against `hyper`: the same small application
//! (see `pdfc_bench::http_fixture`) runs on both servers, and each request
//! below must get the same status, the headers that matter and the same
//! body from both.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use std::path::PathBuf;

use pdfc_bench::http_client::{HttpClient, RawResponse, exchange};
use pdfc_bench::http_fixture::{HyperServer, start_pdfc};
use pdfc_bench::random_bytes;
use pdfc_http::{Server, ServerConfig};

const FILE_BYTES: usize = 300_000;

struct Pair {
    root: PathBuf,
    ours: Server,
    reference: HyperServer,
}

impl Pair {
    fn start(tag: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("pdfc-http-parity-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("data.bin"), random_bytes(FILE_BYTES)).unwrap();
        std::fs::write(root.join("app.wasm"), b"\0asm\x01\0\0\0").unwrap();
        std::fs::write(root.join("page.json"), br#"{"ok":true}"#).unwrap();
        let ours = start_pdfc(&root, ServerConfig::default());
        let reference = HyperServer::start(&root, 2);
        Self {
            root,
            ours,
            reference,
        }
    }

    fn both(&self, request: &[u8]) -> (RawResponse, RawResponse) {
        let ours = exchange(self.ours.local_addr(), request).unwrap();
        let reference = exchange(self.reference.address(), request).unwrap();
        (ours, reference)
    }
}

impl Drop for Pair {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn label(request: &[u8]) -> String {
    String::from_utf8_lossy(request)
        .lines()
        .next()
        .unwrap_or("")
        .to_owned()
}

/// Status, `Content-Type` and body must match, and so must
/// `Content-Length` where both send one (`tiny_http` streams large files
/// chunked, pdfc-http always knows a file's length).
fn assert_same(request: &[u8], ours: &RawResponse, tiny: &RawResponse) {
    let what = label(request);
    assert_eq!(ours.status(), tiny.status(), "status for {what}");
    assert_eq!(
        ours.header("content-type"),
        tiny.header("content-type"),
        "content-type for {what}"
    );
    if let (Some(a), Some(b)) = (ours.header("content-length"), tiny.header("content-length")) {
        assert_eq!(a, b, "content-length for {what}");
    }
    assert_eq!(ours.body, tiny.body, "body for {what}");
    assert!(ours.header("date").is_some(), "Date header for {what}");
}

#[test]
fn ordinary_requests_match() {
    let pair = Pair::start("ordinary");
    let requests: [&[u8]; 9] = [
        b"GET /hello HTTP/1.1\r\nHost: x\r\n\r\n",
        b"HEAD /hello HTTP/1.1\r\nHost: x\r\n\r\n",
        b"GET /query?a=1&b=%20&c HTTP/1.1\r\nHost: x\r\n\r\n",
        b"POST /echo HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\n\r\nhello",
        b"POST /echo HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n4;ext=1\r\ndefg\r\n0\r\n\r\n",
        b"POST /echo HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n",
        b"DELETE /hello HTTP/1.1\r\nHost: x\r\n\r\n",
        b"GET /nowhere HTTP/1.1\r\nHost: x\r\nAccept: */*\r\n\r\n",
        b"GET /hello HTTP/1.1\r\nHost: x\r\nX-Long: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\r\n\r\n",
    ];
    for request in requests {
        let (ours, tiny) = pair.both(request);
        assert_same(request, &ours, &tiny);
    }
}

#[test]
fn static_files_match() {
    let pair = Pair::start("static");
    for name in ["data.bin", "app.wasm", "page.json"] {
        let request = format!("GET /files/{name} HTTP/1.1\r\nHost: x\r\n\r\n");
        let (ours, tiny) = pair.both(request.as_bytes());
        assert_same(request.as_bytes(), &ours, &tiny);
        assert_eq!(ours.body, std::fs::read(pair.root.join(name)).unwrap());
    }
    // A missing file is a 404 on both; the body text is each server's own.
    let request = b"GET /files/missing.txt HTTP/1.1\r\nHost: x\r\n\r\n";
    let (ours, tiny) = pair.both(request);
    assert_eq!((ours.status(), tiny.status()), (404, 404));
}

#[test]
fn http_1_0_matches() {
    let pair = Pair::start("http10");
    let request = b"GET /hello HTTP/1.0\r\n\r\n";
    let (ours, tiny) = pair.both(request);
    assert_same(request, &ours, &tiny);
    // RFC 9110 section 6.2: a server sends its own highest minor version,
    // so pdfc-http answers "HTTP/1.1" where `tiny_http` echoes "HTTP/1.0";
    // both close the connection afterwards.
    assert!(ours.head.starts_with(b"HTTP/1.1 200"));
}

/// Several requests on one connection, sent one by one and then pipelined.
#[test]
fn keep_alive_and_pipelining_match() {
    let pair = Pair::start("pipeline");
    let one = b"GET /hello HTTP/1.1\r\nHost: x\r\n\r\n";
    let two = b"POST /echo HTTP/1.1\r\nHost: x\r\nContent-Length: 3\r\n\r\nabc";
    let three = b"GET /query?z=9 HTTP/1.1\r\nHost: x\r\n\r\n";
    let mut pipelined = Vec::new();
    for request in [&one[..], &two[..], &three[..]] {
        pipelined.extend_from_slice(request);
    }
    for address in [pair.ours.local_addr(), pair.reference.address()] {
        let mut client = HttpClient::connect(address).unwrap();
        let mut response = RawResponse::default();
        for _ in 0..3 {
            client.send(one).unwrap();
            client.read_response(false, &mut response).unwrap();
            assert_eq!(response.body, b"hello world");
        }
        client.send(&pipelined).unwrap();
        let mut bodies = Vec::new();
        for _ in 0..3 {
            client.read_response(false, &mut response).unwrap();
            assert_eq!(response.status(), 200);
            bodies.push(response.body.clone());
        }
        assert_eq!(bodies, [&b"hello world"[..], b"abc", b"z=9"]);
    }
}

/// `Expect: 100-continue` gets an interim `100` and then the real answer.
#[test]
fn expect_continue_matches() {
    let pair = Pair::start("expect");
    for address in [pair.ours.local_addr(), pair.reference.address()] {
        let mut client = HttpClient::connect(address).unwrap();
        client
            .send(b"POST /echo HTTP/1.1\r\nHost: x\r\nExpect: 100-continue\r\nContent-Length: 4\r\n\r\n")
            .unwrap();
        let mut response = RawResponse::default();
        client.read_response(false, &mut response).unwrap();
        assert_eq!(response.status(), 100, "interim response from {address}");
        client.send(b"body").unwrap();
        client.read_response(false, &mut response).unwrap();
        assert_eq!(
            (response.status(), response.body.as_slice()),
            (200, &b"body"[..])
        );
    }
}

/// Malformed requests: both servers reject them with the same status.
#[test]
fn malformed_requests_match() {
    let pair = Pair::start("malformed");
    let requests: [&[u8]; 3] = [
        b"GARBAGE\r\n\r\n",
        b"GET /hello HTTP/1.1\r\nHost: x\r\nBad Header: y\r\n\r\n",
        b"GET /hello HTTP/1.1\r\nHost: x\r\nNo colon here\r\n\r\n",
    ];
    for request in requests {
        let (ours, reference) = pair.both(request);
        assert_eq!(
            ours.status(),
            reference.status(),
            "status for {:?}",
            label(request)
        );
        assert!(ours.status() >= 400);
    }
}
