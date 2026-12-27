//! Interleaved profiler for the four `http` benchmark rows, alongside bare
//! kernel socket floors:
//! `cargo run --release --locked -p pdfc-bench --example http_profile`.
//!
//! Interleaving `pdfc-http` and `hyper` sample by sample cancels out machine
//! load drift when other builds are running on the same host.
#![allow(
    missing_docs,
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::print_stdout
)]

use std::hint::black_box;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;
use std::time::Instant;

use hyper::header::{HeaderName, HeaderValue};
use hyper::{HeaderMap, Method, Uri};
use pdfc_bench::http_client::{HttpClient, RawResponse};
use pdfc_bench::http_fixture::{HyperServer, start_pdfc};
use pdfc_bench::random_bytes;
use pdfc_http::{Limits, ServerConfig};

const BROWSER_GET: &[u8] = b"GET /assets/app.3f9a1c.js?v=1 HTTP/1.1\r\n\
Host: localhost:8080\r\n\
Connection: keep-alive\r\n\
sec-ch-ua: \"Chromium\";v=\"131\", \"Not_A Brand\";v=\"24\"\r\n\
sec-ch-ua-mobile: ?1\r\n\
User-Agent: Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36\r\n\
sec-ch-ua-platform: \"Android\"\r\n\
Accept: */*\r\n\
Sec-Fetch-Site: same-origin\r\n\
Sec-Fetch-Mode: no-cors\r\n\
Sec-Fetch-Dest: script\r\n\
Referer: http://localhost:8080/\r\n\
Accept-Encoding: gzip, deflate, br, zstd\r\n\
Accept-Language: en-US,en;q=0.9\r\n\
\r\n";

const FILE_BYTES: usize = 1 << 20;
const KEEPALIVE_PIPELINE: usize = 16;
const CONCURRENT_CONNECTIONS: usize = 64;
const CONCURRENT_CLIENT_THREADS: usize = 8;
const BURST_REQUESTS_PER_CONN: usize = 96;

fn hyper_parse(raw: &[u8]) -> (Method, Uri, u8, HeaderMap) {
    let mut header_buf = [httparse::EMPTY_HEADER; 32];
    let mut req = httparse::Request::new(&mut header_buf);
    let status = req.parse(raw).expect("valid HTTP request");
    assert!(status.is_complete());
    let method = Method::from_bytes(req.method.expect("method").as_bytes()).expect("method");
    let uri: Uri = req.path.expect("path").parse().expect("uri");
    let version = req.version.expect("version");
    let mut headers = HeaderMap::with_capacity(req.headers.len());
    for h in req.headers {
        let name = HeaderName::from_bytes(h.name.as_bytes()).expect("header name");
        let value = HeaderValue::from_bytes(h.value).expect("header value");
        headers.append(name, value);
    }
    (method, uri, version, headers)
}

fn count_hello_responses(mut raw: &[u8]) -> usize {
    const BODY: &[u8] = b"hello world";
    let mut count = 0;
    while !raw.is_empty() {
        assert!(raw.starts_with(b"HTTP/1.1 200 "));
        let head_offset = raw[13..]
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("complete response head");
        let body_start = 13 + head_offset + 4;
        let body_end = body_start + BODY.len();
        assert!(body_end <= raw.len());
        assert_eq!(&raw[body_start..body_end], BODY);
        raw = &raw[body_end..];
        count += 1;
    }
    count
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn min(values: &[f64]) -> f64 {
    values.iter().copied().fold(f64::INFINITY, f64::min)
}

fn print_row(name: &str, ours: &mut [f64], reference: &mut [f64], decimals: usize) {
    let o_med = median(ours);
    let r_med = median(reference);
    let o_min = min(ours);
    let r_min = min(reference);
    println!(
        "{name:<24} {:>8.*}us {:>8.*}us {:>7.2}x   {:>8.*}us {:>8.*}us {:>7.2}x",
        decimals,
        o_med,
        decimals,
        r_med,
        r_med / o_med,
        decimals,
        o_min,
        decimals,
        r_min,
        r_min / o_min,
    );
}

fn main() {
    let limits = Limits::default();
    let mut parse_ours = Vec::with_capacity(25);
    let mut parse_ref = Vec::with_capacity(25);
    for _ in 0..25 {
        let t0 = Instant::now();
        for _ in 0..2000 {
            black_box(
                pdfc_http::parse_request_head(black_box(BROWSER_GET), &limits)
                    .unwrap()
                    .unwrap()
                    .0
                    .header_count(),
            );
        }
        parse_ours.push(t0.elapsed().as_secs_f64() * 1e6 / 2000.0);

        let t1 = Instant::now();
        for _ in 0..2000 {
            black_box(hyper_parse(black_box(BROWSER_GET)).3.len());
        }
        parse_ref.push(t1.elapsed().as_secs_f64() * 1e6 / 2000.0);
    }

    let root = std::env::temp_dir().join(format!("pdfc-http-prof-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("big.bin"), random_bytes(FILE_BYTES)).unwrap();
    let config = ServerConfig {
        requests_per_connection_max: u32::MAX,
        ..ServerConfig::default()
    };
    let ours = start_pdfc(&root, config);
    let reference = HyperServer::start(&root, 4);
    let mut resp = RawResponse::default();

    // 1. Interleaved pipelined keep-alive small-response (16 requests/batch)
    let hello = b"GET /hello HTTP/1.1\r\nHost: localhost\r\n\r\n";
    let hello_batch = hello.repeat(KEEPALIVE_PIPELINE);
    let mut c_ours = HttpClient::connect(ours.local_addr()).unwrap();
    let mut c_ref = HttpClient::connect(reference.address()).unwrap();
    for _ in 0..10 {
        c_ours.send(&hello_batch).unwrap();
        for _ in 0..KEEPALIVE_PIPELINE {
            c_ours.read_response(false, &mut resp).unwrap();
        }
        c_ref.send(&hello_batch).unwrap();
        for _ in 0..KEEPALIVE_PIPELINE {
            c_ref.read_response(false, &mut resp).unwrap();
        }
    }
    let mut ka_ours = Vec::with_capacity(31);
    let mut ka_ref = Vec::with_capacity(31);
    for _ in 0..31 {
        let t0 = Instant::now();
        for _ in 0..10 {
            c_ours.send(&hello_batch).unwrap();
            for _ in 0..KEEPALIVE_PIPELINE {
                c_ours.read_response(false, &mut resp).unwrap();
            }
        }
        ka_ours.push(t0.elapsed().as_secs_f64() * 1e6 / 10.0);

        let t1 = Instant::now();
        for _ in 0..10 {
            c_ref.send(&hello_batch).unwrap();
            for _ in 0..KEEPALIVE_PIPELINE {
                c_ref.read_response(false, &mut resp).unwrap();
            }
        }
        ka_ref.push(t1.elapsed().as_secs_f64() * 1e6 / 10.0);
    }
    drop(c_ours);
    drop(c_ref);

    // 2. Interleaved static 1 MiB
    let file_req = b"GET /files/big.bin HTTP/1.1\r\nHost: localhost\r\n\r\n";
    let mut c_ours = HttpClient::connect(ours.local_addr()).unwrap();
    let mut c_ref = HttpClient::connect(reference.address()).unwrap();
    for _ in 0..5 {
        c_ours.send(file_req).unwrap();
        c_ours.read_response(false, &mut resp).unwrap();
        c_ref.send(file_req).unwrap();
        c_ref.read_response(false, &mut resp).unwrap();
    }
    let mut st_ours = Vec::with_capacity(31);
    let mut st_ref = Vec::with_capacity(31);
    for _ in 0..31 {
        let t0 = Instant::now();
        for _ in 0..5 {
            c_ours.send(file_req).unwrap();
            c_ours.read_response(false, &mut resp).unwrap();
            assert_eq!(resp.body.len(), FILE_BYTES);
        }
        st_ours.push(t0.elapsed().as_secs_f64() * 1e6 / 5.0);

        let t1 = Instant::now();
        for _ in 0..5 {
            c_ref.send(file_req).unwrap();
            c_ref.read_response(false, &mut resp).unwrap();
            assert_eq!(resp.body.len(), FILE_BYTES);
        }
        st_ref.push(t1.elapsed().as_secs_f64() * 1e6 / 5.0);
    }
    drop(c_ours);
    drop(c_ref);

    // 3. Interleaved 64-connection parallel bursts (12 bursts each = 1,536 ephemeral ports)
    let conns_per_thread = CONCURRENT_CONNECTIONS / CONCURRENT_CLIENT_THREADS;
    let mut payload = Vec::with_capacity(BURST_REQUESTS_PER_CONN * 58);
    for _ in 0..BURST_REQUESTS_PER_CONN - 1 {
        payload.extend_from_slice(hello);
    }
    payload
        .extend_from_slice(b"GET /hello HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    let payload = Arc::new(payload);
    let start_barrier = Arc::new(Barrier::new(CONCURRENT_CLIENT_THREADS + 1));
    let end_barrier = Arc::new(Barrier::new(CONCURRENT_CLIENT_THREADS + 1));
    let target = Arc::new(Mutex::new(ours.local_addr()));
    let stop = Arc::new(AtomicBool::new(false));
    let mut handles = Vec::with_capacity(CONCURRENT_CLIENT_THREADS);
    for _ in 0..CONCURRENT_CLIENT_THREADS {
        let sb = Arc::clone(&start_barrier);
        let eb = Arc::clone(&end_barrier);
        let tgt = Arc::clone(&target);
        let stp = Arc::clone(&stop);
        let pay = Arc::clone(&payload);
        handles.push(thread::spawn(move || {
            let mut buffer = Vec::with_capacity(BURST_REQUESTS_PER_CONN * 160);
            loop {
                sb.wait();
                if stp.load(Ordering::Relaxed) {
                    break;
                }
                let addr = *tgt.lock().unwrap();
                for _ in 0..conns_per_thread {
                    let mut stream = TcpStream::connect(addr).unwrap();
                    stream.write_all(&pay).unwrap();
                    buffer.clear();
                    stream.read_to_end(&mut buffer).unwrap();
                    assert_eq!(count_hello_responses(&buffer), BURST_REQUESTS_PER_CONN);
                }
                eb.wait();
            }
        }));
    }
    let run_burst = |addr: SocketAddr| -> f64 {
        *target.lock().unwrap() = addr;
        let t0 = Instant::now();
        start_barrier.wait();
        end_barrier.wait();
        t0.elapsed().as_secs_f64() * 1e6
    };
    let _ = run_burst(ours.local_addr());
    let _ = run_burst(reference.address());
    let mut co_ours = Vec::with_capacity(11);
    let mut co_ref = Vec::with_capacity(11);
    for _ in 0..11 {
        co_ours.push(run_burst(ours.local_addr()));
        co_ref.push(run_burst(reference.address()));
    }
    stop.store(true, Ordering::Relaxed);
    start_barrier.wait();
    for handle in handles {
        let _ = handle.join();
    }

    drop(ours);
    drop(reference);
    let _ = std::fs::remove_dir_all(&root);

    // 4. Bare kernel socket floors for reference
    let bare_ka_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let bare_ka_addr = bare_ka_listener.local_addr().unwrap();
    let bare_worker = thread::spawn(move || {
        const STATIC_REPLY: &[u8] = b"HTTP/1.1 200 OK\r\nDate: Tue, 15 Dec 2026 14:00:00 GMT\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: 11\r\n\r\nhello world";
        let (mut stream, _) = bare_ka_listener.accept().unwrap();
        stream.set_nodelay(true).unwrap();
        let mut scratch = [0_u8; 512];
        while let Ok(n) = stream.read(&mut scratch) {
            if n == 0 || stream.write_all(STATIC_REPLY).is_err() {
                break;
            }
        }
    });
    let mut c_bare = HttpClient::connect(bare_ka_addr).unwrap();
    let mut bare_rtt = Vec::with_capacity(15);
    for _ in 0..15 {
        let t0 = Instant::now();
        for _ in 0..50 {
            c_bare.send(hello).unwrap();
            c_bare.read_response(false, &mut resp).unwrap();
        }
        bare_rtt.push(t0.elapsed().as_secs_f64() * 1e6 / 50.0);
    }
    drop(c_bare);
    let _ = bare_worker.join();

    let bare_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let bare_addr = bare_listener.local_addr().unwrap();
    let mut bare_con = Vec::with_capacity(11);
    for _ in 0..11 {
        let t0 = Instant::now();
        let streams: Vec<TcpStream> = (0..CONCURRENT_CONNECTIONS)
            .map(|_| TcpStream::connect(bare_addr).unwrap())
            .collect();
        bare_con.push(t0.elapsed().as_secs_f64() * 1e6);
        for _ in 0..CONCURRENT_CONNECTIONS {
            let _ = bare_listener.accept();
        }
        drop(streams);
    }

    println!(
        "{:<24} {:>10} {:>10} {:>8}   {:>10} {:>10} {:>8}",
        "Row", "ours med", "hyper med", "med x", "ours min", "hyper min", "min x"
    );
    print_row("http-parse", &mut parse_ours, &mut parse_ref, 4);
    print_row("http-keepalive (x16)", &mut ka_ours, &mut ka_ref, 2);
    print_row("http-static/1mb", &mut st_ours, &mut st_ref, 1);
    print_row("http-concurrent/64", &mut co_ours, &mut co_ref, 1);
    println!("\nKernel loopback floors:");
    println!(
        "  single blocking loopback RTT  : median={:.2}us  min={:.2}us",
        median(&mut bare_rtt),
        min(&bare_rtt)
    );
    println!(
        "  64x TcpStream::connect floor  : median={:.1}us  min={:.1}us",
        median(&mut bare_con),
        min(&bare_con)
    );
}
