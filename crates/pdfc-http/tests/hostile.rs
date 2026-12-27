//! Hostile and malformed clients: every case ends in an error status or a
//! closed connection within its timeout, and the server keeps serving.
#![allow(missing_docs, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use common::{Client, exchange, get, pseudo_random};
use pdfc_http::{Limits, Request, Response, Router, Server, ServerConfig, Timeouts};

fn start() -> Server {
    let mut router = Router::new();
    router
        .get("/", |_: &Request| Response::text(200, "ok"))
        .post("/echo", |r: &Request| {
            Response::bytes(200, "application/octet-stream", r.body().to_vec())
        });
    let config = ServerConfig {
        worker_count: 8,
        limits: Limits {
            request_line_bytes_max: 1024,
            head_bytes_max: 4096,
            header_count_max: 20,
            body_bytes_max: 64 * 1024,
            ..Limits::default()
        },
        timeouts: Timeouts {
            idle: Duration::from_millis(500),
            head: Duration::from_millis(400),
            body: Duration::from_millis(400),
            ..Timeouts::default()
        },
        shutdown_grace: Duration::from_millis(200),
        ..ServerConfig::default()
    };
    Server::bind_loopback(0, config, router).unwrap()
}

fn status_of(address: SocketAddr, raw: &[u8]) -> u16 {
    exchange(address, raw).map_or(0, |r| r.status)
}

#[test]
fn oversized_and_malformed_heads() {
    let server = start();
    let address = server.local_addr();
    let long_target = format!("GET /{} HTTP/1.1\r\nHost: t\r\n\r\n", "a".repeat(2000));
    assert_eq!(status_of(address, long_target.as_bytes()), 414);
    let big_header = format!(
        "GET / HTTP/1.1\r\nHost: t\r\nX-Big: {}\r\n\r\n",
        "b".repeat(5000)
    );
    assert_eq!(status_of(address, big_header.as_bytes()), 431);
    let mut many = String::from("GET / HTTP/1.1\r\nHost: t\r\n");
    for index in 0..30 {
        many.push_str("X-");
        many.push_str(&index.to_string());
        many.push_str(": v\r\n");
    }
    many.push_str("\r\n");
    assert_eq!(status_of(address, many.as_bytes()), 431);

    let cases: [(&[u8], u16); 12] = [
        (b"GET / HTTP/1.1\r\n\r\n", 400),
        (b"GET / HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n", 400),
        (b"GET / HTTP/2.0\r\nHost: t\r\n\r\n", 505),
        (b"GARBAGE\r\n\r\n", 400),
        (b"GET / HTTP/1.1\r\nHost: t\r\n folded: x\r\n\r\n", 400),
        (b"GET / HTTP/1.1\r\nHost: t\r\nBad Header: x\r\n\r\n", 400),
        (b"GET / HTTP/1.1\r\nHost: \xc0\xae\r\n\r\n", 400),
        (b"GET / HTTP/1.1\r\nHost: t\r\nExpect: magic\r\n\r\n", 417),
        (b"POST /echo HTTP/1.1\r\nHost: t\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n", 400),
        (b"POST /echo HTTP/1.1\r\nHost: t\r\nTransfer-Encoding: gzip\r\n\r\n", 501),
        (b"POST /echo HTTP/1.1\r\nHost: t\r\nContent-Length: 1, 2\r\n\r\n", 400),
        (b"POST /echo HTTP/1.1\r\nHost: t\r\nContent-Length: 999999999\r\n\r\n", 413),
    ];
    for (raw, status) in cases {
        assert_eq!(
            status_of(address, raw),
            status,
            "{}",
            String::from_utf8_lossy(raw)
        );
    }
    assert_eq!(get(address, "/").status, 200);
}

#[test]
fn bad_chunked_bodies() {
    let server = start();
    let address = server.local_addr();
    let prefix = b"POST /echo HTTP/1.1\r\nHost: t\r\nTransfer-Encoding: chunked\r\n\r\n";
    let bodies: [(&[u8], u16); 6] = [
        (b"zz\r\nhello\r\n0\r\n\r\n", 400),
        (b"-5\r\nhello\r\n0\r\n\r\n", 400),
        (b"3\r\nhello\r\n0\r\n\r\n", 400),
        (b"ffffffffffffffff\r\n", 400),
        (b"20000\r\n", 413),
        (b"5;\x01\r\nhello\r\n0\r\n\r\n", 400),
    ];
    for (body, status) in bodies {
        let raw = [prefix.as_slice(), body].concat();
        assert_eq!(
            status_of(address, &raw),
            status,
            "{}",
            String::from_utf8_lossy(body)
        );
    }
    let mut many_chunks = prefix.to_vec();
    for _ in 0..70_000 {
        many_chunks.extend_from_slice(b"1\r\nx\r\n");
    }
    many_chunks.extend_from_slice(b"0\r\n\r\n");
    assert_eq!(status_of(address, &many_chunks), 413);
}

#[test]
fn slowloris_heads_and_bodies_time_out() {
    let server = start();
    let address = server.local_addr();
    // A head trickled byte by byte misses the 400 ms head deadline.
    let mut client = Client::connect(address);
    let started = Instant::now();
    let head = b"GET / HTTP/1.1\r\nHost: t\r\nX-Slow: ";
    for &byte in head {
        if client.stream.write_all(&[byte]).is_err() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    for _ in 0..40 {
        if client.stream.write_all(b"a").is_err() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let response = client.read_response(false);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(response.map_or(408, |r| r.status), 408);

    // A body that never arrives in full.
    let mut client = Client::connect(address);
    client.send(b"POST /echo HTTP/1.1\r\nHost: t\r\nContent-Length: 100\r\n\r\nonly some");
    let started = Instant::now();
    let response = client.read_response(false).unwrap();
    assert_eq!(response.status, 408);
    assert!(started.elapsed() < Duration::from_secs(3));

    // A connection that sends nothing is closed after the idle timeout.
    let mut silent = Client::connect(address);
    let started = Instant::now();
    assert!(silent.is_closed());
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(get(address, "/").status, 200);
}

#[test]
fn truncated_requests_never_hang_the_server() {
    let server = start();
    let address = server.local_addr();
    let full = b"POST /echo HTTP/1.1\r\nHost: t\r\nContent-Length: 10\r\n\r\n0123456789";
    for cut in (0..full.len()).step_by(3) {
        let mut stream = TcpStream::connect(address).unwrap();
        stream.write_all(&full[..cut]).unwrap();
        stream.shutdown(std::net::Shutdown::Write).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reply = Vec::new();
        let started = Instant::now();
        let _ = stream.read_to_end(&mut reply);
        assert!(started.elapsed() < Duration::from_secs(3), "cut {cut}");
        if !reply.is_empty() {
            assert!(
                reply.starts_with(b"HTTP/1.1 4"),
                "cut {cut}: {}",
                String::from_utf8_lossy(&reply)
            );
        }
    }
    assert_eq!(get(address, "/").status, 200);
}

#[test]
fn random_garbage_is_answered_or_dropped() {
    let server = start();
    let address = server.local_addr();
    let threads: Vec<_> = (0..4_u64)
        .map(|seed| {
            thread::spawn(move || {
                for round in 0..40 {
                    let mut data =
                        pseudo_random(seed * 1000 + round + 1, 50 + (round as usize * 97) % 3000);
                    if round % 3 == 0 {
                        // Start like a request so the parser goes deeper.
                        let mut prefixed = b"GET /".to_vec();
                        prefixed.extend_from_slice(&data);
                        prefixed.extend_from_slice(b"\r\n\r\n");
                        data = prefixed;
                    }
                    let mut stream = TcpStream::connect(address).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let _ = stream.write_all(&data);
                    let _ = stream.shutdown(std::net::Shutdown::Write);
                    let mut reply = Vec::new();
                    let started = Instant::now();
                    let _ = stream.read_to_end(&mut reply);
                    assert!(started.elapsed() < Duration::from_secs(3));
                    assert!(reply.is_empty() || reply.starts_with(b"HTTP/1.1 "));
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    assert_eq!(get(address, "/").status, 200);
}

#[test]
fn shutdown_is_bounded_with_stuck_clients() {
    let mut server = start();
    let address = server.local_addr();
    let mut idle: Vec<TcpStream> = Vec::new();
    for _ in 0..6 {
        let mut stream = TcpStream::connect(address).unwrap();
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: t\r\nX-Partial: ")
            .unwrap();
        idle.push(stream);
    }
    thread::sleep(Duration::from_millis(50));
    let started = Instant::now();
    server.shutdown();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
}
