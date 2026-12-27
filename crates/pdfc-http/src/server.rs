//! The server: a listener, a fixed pool of worker threads that accept and
//! serve connections, and graceful shutdown.

use std::net::{
    IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs,
};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::config::ServerConfig;
use crate::conn::{Buffers, Connection, ReadError};
use crate::error::ServerError;
use crate::parse::Method;
use crate::request::Request;
use crate::response::Response;
use crate::router::{Action, Router, WebSocketHandler};
use crate::websocket::{self, WebSocket, WebSocketOptions};

/// Pause after a failed `accept` (for example, out of file descriptors).
const ACCEPT_ERROR_PAUSE: Duration = Duration::from_millis(10);
/// How often shutdown checks whether workers have finished.
const SHUTDOWN_POLL: Duration = Duration::from_millis(2);
/// Timeout of each connection made to wake a worker blocked in `accept`.
const WAKE_CONNECT_TIMEOUT: Duration = Duration::from_millis(200);
/// Most already-buffered pipelined requests drained on one connection while
/// every worker is busy before closing to serve the accept backlog.
const BUSY_PIPELINE_MAX: u32 = 128;

/// Per-worker state that shutdown uses to interrupt a connection.
struct Slot {
    /// A handle to the socket the worker is serving.
    stream: Mutex<Option<Arc<TcpStream>>>,
    /// Whether the worker is waiting for a client (between requests, or
    /// inside a WebSocket), so the connection can be closed at once.
    idle: AtomicBool,
}

impl Slot {
    fn set_stream(&self, stream: Option<Arc<TcpStream>>) {
        *self.stream.lock().unwrap_or_else(PoisonError::into_inner) = stream;
    }

    fn interrupt(&self, how: Shutdown) {
        if let Some(stream) = self
            .stream
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            // The worker sees the closed socket and finishes.
            let _ = stream.shutdown(how);
        }
    }
}

struct Shared {
    router: Router,
    config: ServerConfig,
    shutting_down: AtomicBool,
    /// Workers currently serving a connection.
    busy: AtomicUsize,
    slots: Vec<Slot>,
}

/// A running HTTP/1.1 server.
///
/// ```
/// use pdfc_http::{Response, Router, Server, ServerConfig};
///
/// let mut router = Router::new();
/// router.get("/ping", |_: &pdfc_http::Request| Response::text(200, "pong"));
/// let mut server = Server::bind("127.0.0.1:0", ServerConfig::default(), router)?;
/// assert_ne!(server.port(), 0);
/// server.shutdown();
/// # Ok::<(), pdfc_http::ServerError>(())
/// ```
pub struct Server {
    local_addr: SocketAddr,
    shared: Arc<Shared>,
    workers: Vec<JoinHandle<()>>,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server")
            .field("local_addr", &self.local_addr)
            .field("workers", &self.workers.len())
            .finish_non_exhaustive()
    }
}

impl Server {
    /// Binds `address` (port 0 picks a free port) and starts the workers.
    ///
    /// # Errors
    ///
    /// [`ServerError::InvalidConfig`] if `config` is not valid, or
    /// [`ServerError::Io`] if binding or starting a thread fails.
    pub fn bind(
        address: impl ToSocketAddrs,
        config: ServerConfig,
        router: Router,
    ) -> Result<Self, ServerError> {
        if !config.is_valid() {
            return Err(ServerError::InvalidConfig);
        }
        let listener = TcpListener::bind(address)?;
        let local_addr = listener.local_addr()?;
        let shared = Arc::new(Shared {
            router,
            config,
            shutting_down: AtomicBool::new(false),
            busy: AtomicUsize::new(0),
            slots: (0..config.worker_count)
                .map(|_| Slot {
                    stream: Mutex::new(None),
                    idle: AtomicBool::new(false),
                })
                .collect(),
        });
        let mut server = Self {
            local_addr,
            shared,
            workers: Vec::with_capacity(config.worker_count),
        };
        // Each worker owns a handle to the listening socket, so the socket
        // closes once the last worker has finished.
        for index in 0..config.worker_count {
            let shared = Arc::clone(&server.shared);
            let listener = match listener.try_clone() {
                Ok(listener) => listener,
                Err(error) => {
                    server.shutdown();
                    return Err(ServerError::Io(error));
                }
            };
            let spawned = thread::Builder::new()
                .name(format!("pdfc-http-{index}"))
                .stack_size(config.worker_stack_bytes)
                .spawn(move || worker(&shared, &listener, index));
            match spawned {
                Ok(handle) => server.workers.push(handle),
                Err(error) => {
                    server.shutdown();
                    return Err(ServerError::Io(error));
                }
            }
        }
        debug_assert_eq!(server.workers.len(), config.worker_count);
        Ok(server)
    }

    /// Binds `127.0.0.1:port`, reachable only from this device.
    ///
    /// # Errors
    ///
    /// As [`Server::bind`].
    pub fn bind_loopback(
        port: u16,
        config: ServerConfig,
        router: Router,
    ) -> Result<Self, ServerError> {
        Self::bind((Ipv4Addr::LOCALHOST, port), config, router)
    }

    /// Binds `0.0.0.0:port`, reachable from other devices.
    ///
    /// # Errors
    ///
    /// As [`Server::bind`].
    pub fn bind_any(port: u16, config: ServerConfig, router: Router) -> Result<Self, ServerError> {
        Self::bind((Ipv4Addr::UNSPECIFIED, port), config, router)
    }

    /// The bound address.
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// The bound port (the one chosen by the system when 0 was asked).
    #[must_use]
    pub fn port(&self) -> u16 {
        self.local_addr.port()
    }

    /// Whether [`Server::shutdown`] has run.
    #[must_use]
    pub fn is_shut_down(&self) -> bool {
        self.workers.is_empty() && self.shared.shutting_down.load(Ordering::SeqCst)
    }

    /// Stops the server: no new connections are accepted, idle keep-alive
    /// connections and WebSocket sessions are closed at once, requests in progress
    /// get [`ServerConfig::shutdown_grace`] to finish before their
    /// connections are closed, and every worker is joined. Calling it again
    /// does nothing. A handler that never returns keeps its worker, and
    /// this call, waiting.
    pub fn shutdown(&mut self) {
        if self.workers.is_empty() {
            self.shared.shutting_down.store(true, Ordering::SeqCst);
            return;
        }
        self.shared.shutting_down.store(true, Ordering::SeqCst);
        for slot in &self.shared.slots {
            if slot.idle.load(Ordering::SeqCst) {
                slot.interrupt(Shutdown::Read);
            }
        }
        self.wake_acceptors();
        let deadline = Instant::now() + self.shared.config.shutdown_grace;
        while Instant::now() < deadline && self.workers.iter().any(|w| !w.is_finished()) {
            thread::sleep(SHUTDOWN_POLL);
        }
        for slot in &self.shared.slots {
            slot.interrupt(Shutdown::Both);
        }
        for worker in self.workers.drain(..) {
            // A worker that panicked has nothing left to clean up.
            let _ = worker.join();
        }
    }

    /// Connects once per worker so that workers blocked in `accept` return
    /// and see the shutdown flag.
    fn wake_acceptors(&self) {
        let ip = match self.local_addr.ip() {
            IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
            ip => ip,
        };
        let target = SocketAddr::new(ip, self.local_addr.port());
        for _ in 0..self.workers.len() {
            // Failure means nobody is accepting, which is the goal.
            let _ = TcpStream::connect_timeout(&target, WAKE_CONNECT_TIMEOUT);
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn worker(shared: &Shared, listener: &TcpListener, index: usize) {
    let slot = &shared.slots[index];
    let mut buffers = Buffers::default();
    // The server runs until shutdown; each pass serves one connection.
    while !shared.shutting_down.load(Ordering::SeqCst) {
        let accepted = listener.accept();
        if shared.shutting_down.load(Ordering::SeqCst) {
            break;
        }
        match accepted {
            Ok((stream, peer)) => {
                shared.busy.fetch_add(1, Ordering::Relaxed);
                serve_connection(shared, slot, stream, peer, &mut buffers);
                shared.busy.fetch_sub(1, Ordering::Relaxed);
            }
            Err(_) => thread::sleep(ACCEPT_ERROR_PAUSE),
        }
    }
}

fn serve_connection(
    shared: &Shared,
    slot: &Slot,
    stream: TcpStream,
    peer: SocketAddr,
    buffers: &mut Buffers,
) {
    // The shutdown slot shares the descriptor. Only an upgraded WebSocket
    // needs its own owned stream.
    let stream = Arc::new(stream);
    slot.set_stream(Some(Arc::clone(&stream)));
    let config = &shared.config;
    let mut request = std::mem::take(&mut buffers.request);
    let connection = Connection::new(&stream, buffers, config.limits, config.timeouts);
    request.set_peer(Some(peer));
    serve_requests(shared, slot, connection, &mut request);
    request.set_peer(None);
    buffers.request = request;
    slot.idle.store(false, Ordering::Release);
    slot.set_stream(None);
}

/// Marks the worker idle and reports whether it may keep waiting. The
/// store and the load pair with the shutdown sequence (flag, then idle
/// check), so either the worker sees the flag or shutdown sees it idle.
fn enter_idle(shared: &Shared, slot: &Slot) -> bool {
    slot.idle.store(true, Ordering::SeqCst);
    !shared.shutting_down.load(Ordering::SeqCst)
}

fn serve_requests(
    shared: &Shared,
    slot: &Slot,
    mut connection: Connection<'_>,
    request: &mut Request,
) {
    let config = &shared.config;
    for served in 1..=config.requests_per_connection_max {
        let was_idle = !connection.has_buffered_input();
        if was_idle {
            if !enter_idle(shared, slot) {
                break;
            }
        } else if shared.shutting_down.load(Ordering::Relaxed) {
            break;
        }
        request.reset_for_reuse();
        match connection.read_head(request.head_mut()) {
            Ok(()) => {}
            Err(ReadError::Closed | ReadError::Io) => return,
            Err(ReadError::Parse(error)) => {
                let _ = connection.write_error(error);
                connection.close(true);
                return;
            }
        }
        if was_idle {
            slot.idle.store(false, Ordering::Release);
        }
        match connection.read_body_into(request) {
            Ok(()) => {}
            Err(ReadError::Closed | ReadError::Io) => return,
            Err(ReadError::Parse(error)) => {
                let _ = connection.write_error(error);
                connection.close(true);
                return;
            }
        }
        let is_head_request = request.method() == Method::Head;
        let version = request.version();
        let action = catch_unwind(AssertUnwindSafe(|| shared.router.dispatch(request)))
            .unwrap_or_else(|_| Action::Respond(Response::status_page(500)));
        let response = match action {
            Action::Respond(response) => response,
            Action::Upgrade(handler, options) => {
                upgrade(shared, slot, connection, request, &*handler, &options);
                return;
            }
        };
        let has_pipelined = connection.has_buffered_input();
        let keep_alive = config.keep_alive
            && request.head().wants_keep_alive()
            && !response.wants_close()
            && served < config.requests_per_connection_max
            && !shared.shutting_down.load(Ordering::Relaxed)
            // When every worker is busy, other clients may be waiting in
            // the backlog: finish any bounded pipelined burst already in the
            // read buffer, then close and give them a turn.
            && (shared.busy.load(Ordering::Relaxed) < config.worker_count
                || (has_pipelined && served < BUSY_PIPELINE_MAX));
        match connection.write_response(response, is_head_request, version, keep_alive) {
            Ok(true) => {
                if !has_pipelined && connection.flush().is_err() {
                    return;
                }
            }
            Ok(false) => {
                connection.close(false);
                return;
            }
            Err(_) => return,
        }
    }
    connection.close(false);
}

fn upgrade(
    shared: &Shared,
    slot: &Slot,
    mut connection: Connection<'_>,
    request: &Request,
    handler: &dyn WebSocketHandler,
    options: &WebSocketOptions,
) {
    let (head, protocol) = match websocket::handshake(request, options) {
        Ok(accepted) => accepted,
        Err(response) => {
            let _ = connection.write_response(response, false, request.version(), false);
            connection.close(true);
            return;
        }
    };
    let buffered = connection.take_buffered_input();
    connection.queue_raw(&head);
    let Ok(stream) = connection.into_stream() else {
        return;
    };
    let config = &shared.config;
    let Ok(socket) = WebSocket::new(
        stream,
        buffered,
        config.limits,
        config.timeouts.websocket_idle,
        protocol,
    ) else {
        return;
    };
    // A WebSocket waits on its client, so shutdown may close it at once.
    if !enter_idle(shared, slot) {
        return;
    }
    // A panicking handler only ends its own session.
    let _ = catch_unwind(AssertUnwindSafe(|| handler.handle(request, socket)));
}
