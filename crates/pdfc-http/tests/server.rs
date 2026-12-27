//! End-to-end HTTP/1.1 behaviour over real sockets.
#![allow(missing_docs, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::io::{Cursor, Read};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use common::{Client, exchange, get};
use pdfc_http::{Body, Request, Response, Router, Server, ServerConfig};

fn app_router() -> Router {
    let mut router = Router::new();
    router
        .get("/", |_: &Request| Response::text(200, "home"))
        .get("/hello/:name", |r: &Request| {
            Response::text(200, format!("hello {}", r.param("name").unwrap_or("")))
        })
        .get("/query", |r: &Request| {
            let pairs: Vec<String> = r
                .query_pairs()
                .into_iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            Response::text(200, pairs.join(";"))
        })
        .post("/echo", |r: &Request| {
            Response::bytes(200, "application/octet-stream", r.body().to_vec())
        })
        .get("/stream", |_: &Request| {
            let data = b"streamed body of unknown length".repeat(1000);
            Response::new(200).with_body(Body::Stream(Box::new(Cursor::new(data))))
        })
        .get("/slow", |_: &Request| {
            thread::sleep(Duration::from_millis(300));
            Response::text(200, "slow done")
        })
        .get("/panic", |_: &Request| -> Response {
            panic!("handler failure")
        })
        .get("/headers", |r: &Request| {
            Response::text(200, r.header("x-custom").unwrap_or("none").to_owned())
                .with_header("X-Reply", "yes")
        });
    router
}

fn start() -> Server {
    let config = ServerConfig {
        worker_count: 4,
        ..ServerConfig::default()
    };
    Server::bind_loopback(0, config, app_router()).expect("bind")
}

#[test]
fn routes_statuses_and_headers() {
    let server = start();
    let address = server.local_addr();
    assert_ne!(server.port(), 0);

    let response = get(address, "/");
    assert_eq!(response.status, 200);
    assert_eq!(response.text(), "home");
    assert_eq!(
        response.header("content-type"),
        Some("text/plain; charset=utf-8")
    );
    assert_eq!(response.header("content-length"), Some("4"));
    assert_eq!(response.header("date").map(str::len), Some(29));
    assert_eq!(response.header("connection"), Some("close"));

    assert_eq!(get(address, "/hello/w%C3%B6rld").text(), "hello wörld");
    assert_eq!(
        get(address, "/query?a=1&b=x+y&c=%2F").text(),
        "a=1;b=x y;c=/"
    );
    assert_eq!(get(address, "/missing").status, 404);
    let raw = b"PUT / HTTP/1.1\r\nHost: t\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let response = exchange(address, raw).unwrap();
    assert_eq!(response.status, 405);
    assert_eq!(response.header("allow"), Some("GET, HEAD"));

    let raw = b"GET /headers HTTP/1.1\r\nHost: t\r\nX-Custom: abc\r\n\r\n";
    let response = exchange(address, raw).unwrap();
    assert_eq!(response.text(), "abc");
    assert_eq!(response.header("x-reply"), Some("yes"));
}

#[test]
fn head_has_length_but_no_body() {
    let server = start();
    let mut client = Client::connect(server.local_addr());
    client
        .send(b"HEAD /hello/x HTTP/1.1\r\nHost: t\r\n\r\nGET /hello/y HTTP/1.1\r\nHost: t\r\n\r\n");
    let head = client.read_response(true).unwrap();
    assert_eq!(head.status, 200);
    assert_eq!(head.header("content-length"), Some("7"));
    assert_eq!(head.body.len(), 0);
    // The next response starts right after the HEAD response's headers.
    let next = client.read_response(false).unwrap();
    assert_eq!(next.text(), "hello y");
}

#[test]
fn keep_alive_and_pipelining() {
    let server = start();
    let mut client = Client::connect(server.local_addr());
    for index in 0..5 {
        client.send(format!("GET /hello/{index} HTTP/1.1\r\nHost: t\r\n\r\n").as_bytes());
        let response = client.read_response(false).unwrap();
        assert_eq!(response.text(), format!("hello {index}"));
        assert_eq!(response.header("connection"), None);
    }
    let mut pipelined = Vec::new();
    for index in 0..20 {
        pipelined.extend_from_slice(
            format!("GET /hello/p{index} HTTP/1.1\r\nHost: t\r\n\r\n").as_bytes(),
        );
    }
    pipelined.extend_from_slice(b"POST /echo HTTP/1.1\r\nHost: t\r\nContent-Length: 3\r\n\r\nabc");
    pipelined.extend_from_slice(b"GET / HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n");
    client.send(&pipelined);
    for index in 0..20 {
        assert_eq!(
            client.read_response(false).unwrap().text(),
            format!("hello p{index}")
        );
    }
    assert_eq!(client.read_response(false).unwrap().text(), "abc");
    let last = client.read_response(false).unwrap();
    assert_eq!(last.text(), "home");
    assert_eq!(last.header("connection"), Some("close"));
    assert!(client.is_closed());
}

#[test]
fn http10_clients() {
    let server = start();
    let response = exchange(server.local_addr(), b"GET / HTTP/1.0\r\n\r\n").unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.header("connection"), Some("close"));

    let mut client = Client::connect(server.local_addr());
    client.send(b"GET / HTTP/1.0\r\nConnection: keep-alive\r\n\r\n");
    assert_eq!(client.read_response(false).unwrap().text(), "home");
    client.send(b"GET /stream HTTP/1.0\r\nConnection: keep-alive\r\n\r\n");
    let streamed = client.read_response(false).unwrap();
    // Unknown length to HTTP/1.0: delimited by closing the connection.
    assert_eq!(streamed.body.len(), 31_000);
    assert_eq!(streamed.header("connection"), Some("close"));
}

#[test]
fn request_bodies() {
    let server = start();
    let address = server.local_addr();
    let body = common::pseudo_random(7, 200_000);
    let mut raw = format!(
        "POST /echo HTTP/1.1\r\nHost: t\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    raw.extend_from_slice(&body);
    assert_eq!(exchange(address, &raw).unwrap().body, body);

    let chunked = b"POST /echo HTTP/1.1\r\nHost: t\r\nTransfer-Encoding: chunked\r\n\r\n\
        5;ext=1\r\nhello\r\n1\r\n \r\nA\r\n0123456789\r\n0\r\nTrailer: x\r\n\r\n";
    assert_eq!(
        exchange(address, chunked).unwrap().text(),
        "hello 0123456789"
    );

    // Expect: 100-continue gets an interim response before the body is sent.
    let mut client = Client::connect(address);
    client.send(
        b"POST /echo HTTP/1.1\r\nHost: t\r\nContent-Length: 4\r\nExpect: 100-continue\r\n\r\n",
    );
    let interim = client.read_response(false).unwrap();
    assert_eq!(interim.status, 100);
    client.send(b"data");
    assert_eq!(client.read_response(false).unwrap().text(), "data");
}

#[test]
fn chunked_streaming_responses() {
    let server = start();
    let response = get(server.local_addr(), "/stream");
    assert_eq!(response.header("transfer-encoding"), Some("chunked"));
    assert_eq!(
        response.body,
        b"streamed body of unknown length".repeat(1000)
    );
}

#[test]
fn handler_panics_become_500() {
    let server = start();
    let address = server.local_addr();
    if cfg!(panic = "unwind") {
        assert_eq!(get(address, "/panic").status, 500);
    }
    assert_eq!(get(address, "/").status, 200);
}

#[test]
fn many_concurrent_clients() {
    let server = start();
    let address = server.local_addr();
    let done = Arc::new(AtomicUsize::new(0));
    let threads: Vec<_> = (0..16)
        .map(|thread_index| {
            let done = Arc::clone(&done);
            thread::spawn(move || {
                for request_index in 0..25 {
                    let path = format!("/hello/{thread_index}-{request_index}");
                    assert_eq!(
                        get(address, &path).text(),
                        format!("hello {thread_index}-{request_index}")
                    );
                    done.fetch_add(1, Ordering::Relaxed);
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    assert_eq!(done.load(Ordering::Relaxed), 400);
}

#[test]
fn shutdown_closes_idle_connections_quickly() {
    let mut server = start();
    let mut idle = Client::connect(server.local_addr());
    idle.send(b"GET / HTTP/1.1\r\nHost: t\r\n\r\n");
    assert_eq!(idle.read_response(false).unwrap().status, 200);
    let started = Instant::now();
    server.shutdown();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    assert!(idle.is_closed());
    assert!(server.is_shut_down());
    server.shutdown();
    // The port no longer accepts requests.
    let refused = TcpStream::connect(server.local_addr()).map(|mut stream| {
        let _ = std::io::Write::write_all(&mut stream, b"GET / HTTP/1.1\r\nHost: t\r\n\r\n");
        let mut buffer = [0_u8; 16];
        stream.read(&mut buffer).unwrap_or(0)
    });
    assert!(matches!(refused, Err(_) | Ok(0)));
}

#[test]
fn shutdown_lets_requests_in_progress_finish() {
    let mut server = start();
    let address = server.local_addr();
    let request = thread::spawn(move || get(address, "/slow"));
    thread::sleep(Duration::from_millis(100));
    server.shutdown();
    let response = request.join().unwrap();
    assert_eq!(response.text(), "slow done");
    assert_eq!(response.header("connection"), Some("close"));
}

#[test]
fn bind_any_and_invalid_config() {
    let mut server = Server::bind_any(0, ServerConfig::default(), app_router()).unwrap();
    assert!(server.local_addr().ip().is_unspecified());
    let loopback = std::net::SocketAddr::from(([127, 0, 0, 1], server.port()));
    assert_eq!(get(loopback, "/").text(), "home");
    server.shutdown();

    let bad = ServerConfig {
        worker_count: 0,
        ..ServerConfig::default()
    };
    assert!(matches!(
        Server::bind_loopback(0, bad, Router::new()),
        Err(pdfc_http::ServerError::InvalidConfig)
    ));
}

#[test]
fn busy_workers_turn_keep_alive_into_close() {
    let config = ServerConfig {
        worker_count: 1,
        ..ServerConfig::default()
    };
    let server = Server::bind_loopback(0, config, app_router()).unwrap();
    let mut first = Client::connect(server.local_addr());
    first.send(b"GET / HTTP/1.1\r\nHost: t\r\n\r\n");
    let response = first.read_response(false).unwrap();
    // The only worker is busy with this connection, so it is not kept.
    assert_eq!(response.header("connection"), Some("close"));
    assert_eq!(get(server.local_addr(), "/").status, 200);
}

#[test]
fn worker_discards_pipelined_bytes_when_a_connection_closes() {
    let config = ServerConfig {
        worker_count: 1,
        ..ServerConfig::default()
    };
    let server = Server::bind_loopback(0, config, app_router()).unwrap();
    let address = server.local_addr();
    let mut first = Client::connect(address);
    first.send(b"GET / HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\nGET /hello/old HTTP/1.1\r\nHost: t\r\n\r\n");
    assert_eq!(first.read_response(false).unwrap().text(), "home");
    drop(first);
    assert_eq!(get(address, "/hello/new").text(), "hello new");
}

#[test]
fn busy_workers_finish_buffered_pipelined_burst_then_close() {
    let config = ServerConfig {
        worker_count: 1,
        ..ServerConfig::default()
    };
    let server = Server::bind_loopback(0, config, app_router()).unwrap();
    let address = server.local_addr();
    let mut first = Client::connect(address);
    first.send(
        b"GET / HTTP/1.1\r\nHost: t\r\n\r\n\
          GET /hello/two HTTP/1.1\r\nHost: t\r\n\r\n\
          GET /hello/three HTTP/1.1\r\nHost: t\r\n\r\n",
    );
    assert_eq!(first.read_response(false).unwrap().text(), "home");
    assert_eq!(first.read_response(false).unwrap().text(), "hello two");
    let third = first.read_response(false).unwrap();
    assert_eq!(third.text(), "hello three");
    assert_eq!(third.header("connection"), Some("close"));
    assert_eq!(get(address, "/hello/next").text(), "hello next");
}
