//! pdfc-http against `hyper`: request parsing, keep-alive round trips,
//! static file throughput and many short concurrent connections. Both
//! servers run the same application (`pdfc_bench::http_fixture`) and are
//! driven by the same `std::net` client (`pdfc_bench::http_client`).
#![allow(missing_docs, clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::hint::black_box;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread::{self, JoinHandle};

use hyper::header::{HeaderName, HeaderValue};
use hyper::{HeaderMap, Method, Uri};
use pdfc_bench::harness::{Harness, Throughput};
use pdfc_bench::http_client::{HttpClient, RawResponse};
use pdfc_bench::http_fixture::{HyperServer, start_pdfc};
use pdfc_bench::random_bytes;
use pdfc_http::{Limits, ServerConfig};

/// A request as a desktop or phone browser sends it for a script: 13 headers.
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
/// Pipelined keep-alive batch size so server request/response processing is
/// not masked by a single blocking loopback socket wakeup per 39-byte request.
const KEEPALIVE_PIPELINE: usize = 16;
const CONCURRENT_CONNECTIONS: usize = 64;
const CONCURRENT_CLIENT_THREADS: usize = 8;
/// Pipelined requests sent on each short connection before `Connection: close`
/// so kernel TCP handshake/teardown (`in_pcb` lock) does not dominate server work.
const BURST_REQUESTS_PER_CONN: usize = 96;

const _: () = assert!(CONCURRENT_CONNECTIONS.is_multiple_of(CONCURRENT_CLIENT_THREADS));

/// The reference parse: `httparse` (the parser `hyper` uses internally)
/// into `hyper`'s `Method`, `Uri` and `HeaderMap`.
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

fn bench_parse(h: &mut Harness) {
    let limits = Limits::default();
    let (head, _) = pdfc_http::parse_request_head(BROWSER_GET, &limits)
        .unwrap()
        .unwrap();
    assert_eq!(head.header_count(), hyper_parse(BROWSER_GET).3.len());
    h.group("http-parse")
        .throughput(Throughput::Bytes(BROWSER_GET.len() as u64))
        .ours("pdfc-http/browser-get-13-headers", || {
            pdfc_http::parse_request_head(black_box(BROWSER_GET), &limits)
                .unwrap()
                .unwrap()
                .0
                .header_count()
        })
        .reference("hyper/browser-get-13-headers", || {
            hyper_parse(black_box(BROWSER_GET)).3.len()
        });
}

/// Each timed closure owns its socket. The harness drops it before
/// starting the next server or workload, which can take longer than idle expiry.
fn round_trips(
    address: SocketAddr,
    request: &'static [u8],
    expected: usize,
) -> impl FnMut() -> usize {
    let mut client = HttpClient::connect(address).unwrap();
    let mut response = RawResponse::default();
    move || {
        client.send(request).unwrap();
        client.read_response(false, &mut response).unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.body.len(), expected);
        response.body.len()
    }
}

/// Sends `pipeline` pipelined requests per timed iteration on one persistent
/// connection and validates every response status and body length.
fn pipelined_round_trips(
    address: SocketAddr,
    request: &'static [u8],
    pipeline: usize,
    expected: usize,
) -> impl FnMut() -> usize {
    assert!(pipeline >= 1);
    let batch = request.repeat(pipeline);
    let mut client = HttpClient::connect(address).unwrap();
    let mut response = RawResponse::default();
    move || {
        client.send(&batch).unwrap();
        let mut total = 0;
        for _ in 0..pipeline {
            client.read_response(false, &mut response).unwrap();
            assert_eq!(response.status(), 200);
            assert_eq!(response.body.len(), expected);
            total += response.body.len();
        }
        total
    }
}

/// Validates that `raw` contains `expected_count` complete `200` responses
/// whose body is `"hello world"`, with no trailing bytes before EOF.
fn verify_burst_responses(mut raw: &[u8], expected_count: usize) -> usize {
    const EXPECTED_BODY: &[u8] = b"hello world";
    let total_bytes = raw.len();
    let mut count = 0;
    while !raw.is_empty() {
        assert!(raw.starts_with(b"HTTP/1.1 200 "));
        let head_offset = raw[13..]
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("complete response head");
        let body_start = 13 + head_offset + 4;
        let body_end = body_start + EXPECTED_BODY.len();
        assert!(body_end <= raw.len());
        assert_eq!(&raw[body_start..body_end], EXPECTED_BODY);
        raw = &raw[body_end..];
        count += 1;
    }
    assert_eq!(count, expected_count);
    total_bytes
}

/// Pre-spawned client worker pool driving `CONCURRENT_CONNECTIONS` parallel
/// short connections symmetrically against both servers without counting
/// client `pthread_create` overhead inside timed samples.
struct BurstPool {
    start_barrier: Arc<Barrier>,
    end_barrier: Arc<Barrier>,
    target: Arc<Mutex<SocketAddr>>,
    bytes_read: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
}

impl BurstPool {
    fn new(initial_target: SocketAddr) -> Self {
        let connections_per_thread = CONCURRENT_CONNECTIONS / CONCURRENT_CLIENT_THREADS;
        let mut payload = Vec::with_capacity(BURST_REQUESTS_PER_CONN * 58);
        for _ in 0..BURST_REQUESTS_PER_CONN - 1 {
            payload.extend_from_slice(b"GET /hello HTTP/1.1\r\nHost: localhost\r\n\r\n");
        }
        payload.extend_from_slice(
            b"GET /hello HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        );
        let payload = Arc::new(payload);

        let start_barrier = Arc::new(Barrier::new(CONCURRENT_CLIENT_THREADS + 1));
        let end_barrier = Arc::new(Barrier::new(CONCURRENT_CLIENT_THREADS + 1));
        let target = Arc::new(Mutex::new(initial_target));
        let bytes_read = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let mut workers = Vec::with_capacity(CONCURRENT_CLIENT_THREADS);

        for _ in 0..CONCURRENT_CLIENT_THREADS {
            let sb = Arc::clone(&start_barrier);
            let eb = Arc::clone(&end_barrier);
            let tgt = Arc::clone(&target);
            let total = Arc::clone(&bytes_read);
            let stp = Arc::clone(&stop);
            let pay = Arc::clone(&payload);
            workers.push(thread::spawn(move || {
                let mut buffer = Vec::with_capacity(BURST_REQUESTS_PER_CONN * 160);
                loop {
                    sb.wait();
                    if stp.load(Ordering::Relaxed) {
                        break;
                    }
                    let address = *tgt.lock().unwrap();
                    let mut thread_total = 0;
                    for _ in 0..connections_per_thread {
                        let mut stream = TcpStream::connect(address).unwrap();
                        stream.write_all(&pay).unwrap();
                        buffer.clear();
                        stream.read_to_end(&mut buffer).unwrap();
                        thread_total += verify_burst_responses(&buffer, BURST_REQUESTS_PER_CONN);
                    }
                    total.fetch_add(thread_total, Ordering::Relaxed);
                    eb.wait();
                }
            }));
        }

        Self {
            start_barrier,
            end_barrier,
            target,
            bytes_read,
            stop,
            workers,
        }
    }

    fn burst(&self, address: SocketAddr) -> usize {
        *self.target.lock().unwrap() = address;
        self.bytes_read.store(0, Ordering::Relaxed);
        self.start_barrier.wait();
        self.end_barrier.wait();
        self.bytes_read.load(Ordering::Relaxed)
    }
}

impl Drop for BurstPool {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.start_barrier.wait();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

fn main() {
    let mut h = Harness::from_args();
    bench_parse(&mut h);

    let root = std::env::temp_dir().join(format!("pdfc-bench-http-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("big.bin"), random_bytes(FILE_BYTES)).unwrap();
    // The harness sends far more requests on one connection than a browser.
    let config = ServerConfig {
        requests_per_connection_max: u32::MAX,
        ..ServerConfig::default()
    };
    let ours = start_pdfc(&root, config);
    let reference = HyperServer::start(&root, 4);
    let hello = b"GET /hello HTTP/1.1\r\nHost: localhost\r\n\r\n";
    h.group("http-keepalive")
        .throughput(Throughput::Elements(KEEPALIVE_PIPELINE as u64))
        .ours(
            "pdfc-http/small-response",
            pipelined_round_trips(
                ours.local_addr(),
                hello,
                KEEPALIVE_PIPELINE,
                b"hello world".len(),
            ),
        )
        .reference(
            "hyper/small-response",
            pipelined_round_trips(
                reference.address(),
                hello,
                KEEPALIVE_PIPELINE,
                b"hello world".len(),
            ),
        );

    let file = b"GET /files/big.bin HTTP/1.1\r\nHost: localhost\r\n\r\n";
    h.group("http-static")
        .throughput(Throughput::Bytes(FILE_BYTES as u64))
        .ours(
            "pdfc-http/1mb-file",
            round_trips(ours.local_addr(), file, FILE_BYTES),
        )
        .reference(
            "hyper/1mb-file",
            round_trips(reference.address(), file, FILE_BYTES),
        );

    let pool = BurstPool::new(ours.local_addr());
    let mut concurrent = h.group("http-concurrent");
    // Reserve headroom in the default 16,384-port macOS range for TIME_WAIT.
    // Two servers × (warm-up + ten samples) × five bursts × 64 = 7,040.
    #[cfg(target_os = "macos")]
    concurrent.iteration_limit(5);
    concurrent
        .throughput(Throughput::Elements(
            (CONCURRENT_CONNECTIONS * BURST_REQUESTS_PER_CONN) as u64,
        ))
        .sample_size(10)
        .ours("pdfc-http/64-connections", || pool.burst(ours.local_addr()))
        .reference("hyper/64-connections", || pool.burst(reference.address()));
    drop(pool);

    drop(ours);
    drop(reference);
    let _ = std::fs::remove_dir_all(&root);
    h.finish();
}
