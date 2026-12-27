//! The same small web application on pdfc-http and on `hyper`, for the
//! `http` benchmarks and the parity tests.
//!
//! Routes (identical on both servers):
//! * `GET /hello`: `200`, `text/plain; charset=utf-8`, `hello world`.
//! * `POST /echo`: `200`, `application/octet-stream`, the request body.
//! * `GET /query?...`: `200`, `text/plain; charset=utf-8`, the raw query.
//! * `GET /files/<name>`: the file `<name>` from the fixture directory,
//!   typed by extension (`404` if absent).
//! * anything else: `404`, `text/plain; charset=utf-8`, `not found`.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::header::{CONTENT_TYPE, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request as HyperRequest, Response as HyperResponse, StatusCode};
use hyper_util::rt::TokioIo;
use pdfc_http::{Request, Response, Router, Server, ServerConfig, StaticFiles};
use tokio::net::TcpListener;
use tokio::runtime::{Builder, Runtime};

const TEXT_PLAIN: &str = "text/plain; charset=utf-8";

/// Starts the application on pdfc-http, serving files from `root`.
#[must_use]
pub fn start_pdfc(root: &Path, config: ServerConfig) -> Server {
    let mut router = Router::new();
    router
        .get("/hello", |_: &Request| Response::text(200, "hello world"))
        .post("/echo", |r: &Request| {
            Response::bytes(200, "application/octet-stream", r.body().to_vec())
        })
        .get("/query", |r: &Request| {
            Response::text(200, r.query().unwrap_or("").to_owned())
        })
        .static_files("/files", StaticFiles::new(root).expect("fixture root"))
        .route(None, "/*", |_: &Request| Response::text(404, "not found"));
    Server::bind_loopback(0, config, router).expect("bind pdfc-http")
}

/// The application on `hyper` + `tokio`, with `threads` worker threads.
pub struct HyperServer {
    runtime: Option<Runtime>,
    address: SocketAddr,
}

impl std::fmt::Debug for HyperServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HyperServer")
            .field("address", &self.address)
            .finish_non_exhaustive()
    }
}

impl HyperServer {
    /// Starts the application on `hyper`, serving files from `root`.
    #[must_use]
    pub fn start(root: &Path, threads: usize) -> Self {
        let runtime = Builder::new_multi_thread()
            .worker_threads(threads)
            .enable_all()
            .build()
            .expect("build tokio runtime");
        let root = Arc::new(root.to_path_buf());
        let address = runtime.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind hyper listener");
            let address = listener.local_addr().expect("listener addr");
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let root = Arc::clone(&root);
                    tokio::spawn(async move {
                        let io = TokioIo::new(stream);
                        let service = service_fn(move |req| {
                            let root = Arc::clone(&root);
                            async move { Ok::<_, Infallible>(hyper_handle(&root, req).await) }
                        });
                        let _ = http1::Builder::new().serve_connection(io, service).await;
                    });
                }
            });
            address
        });
        Self {
            runtime: Some(runtime),
            address,
        }
    }

    /// The bound address.
    #[must_use]
    pub fn address(&self) -> SocketAddr {
        self.address
    }
}

impl Drop for HyperServer {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

fn build_response(
    status: StatusCode,
    content_type: &str,
    body: impl Into<Bytes>,
) -> HyperResponse<Full<Bytes>> {
    let mut response = HyperResponse::new(Full::new(body.into()));
    *response.status_mut() = status;
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_str(content_type).expect("valid content-type"),
    );
    response
}

fn empty_response(status: StatusCode) -> HyperResponse<Full<Bytes>> {
    let mut response = HyperResponse::new(Full::new(Bytes::new()));
    *response.status_mut() = status;
    response
}

async fn hyper_handle(root: &Path, req: HyperRequest<Incoming>) -> HyperResponse<Full<Bytes>> {
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let query = req.uri().query().unwrap_or("").to_owned();
    let is_get = matches!(method, Method::GET | Method::HEAD);

    if is_get && path == "/hello" {
        build_response(
            StatusCode::OK,
            TEXT_PLAIN,
            Bytes::from_static(b"hello world"),
        )
    } else if method == Method::POST && path == "/echo" {
        let limit = pdfc_http::Limits::default().body_bytes_max;
        let limited = Limited::new(req.into_body(), limit);
        match limited.collect().await {
            Ok(collected) => build_response(
                StatusCode::OK,
                "application/octet-stream",
                collected.to_bytes(),
            ),
            Err(err) => {
                if err.is::<http_body_util::LengthLimitError>() {
                    empty_response(StatusCode::PAYLOAD_TOO_LARGE)
                } else {
                    empty_response(StatusCode::BAD_REQUEST)
                }
            }
        }
    } else if is_get && path == "/query" {
        build_response(StatusCode::OK, TEXT_PLAIN, query)
    } else if let Some(name) = path
        .strip_prefix("/files/")
        .filter(|n| is_get && !n.contains(['/', '\\', ':']) && !matches!(*n, "" | "." | ".."))
    {
        match tokio::fs::read(root.join(name)).await {
            Ok(bytes) => build_response(StatusCode::OK, pdfc_http::mime_type_for(name), bytes),
            Err(_) => build_response(
                StatusCode::NOT_FOUND,
                TEXT_PLAIN,
                Bytes::from_static(b"not found"),
            ),
        }
    } else {
        build_response(
            StatusCode::NOT_FOUND,
            TEXT_PLAIN,
            Bytes::from_static(b"not found"),
        )
    }
}
