//! Limits, timeouts and server settings.

use std::time::Duration;

/// Hard ceilings for anything a client controls. Every buffer the server
/// allocates on a client's behalf is bounded by one of these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Longest request line (`GET /path HTTP/1.1`), in bytes, without the
    /// line ending. Longer lines get `414 URI Too Long`. Default: 8 KiB.
    pub request_line_bytes_max: usize,
    /// Largest request head (request line plus all header lines), in bytes.
    /// Larger heads get `431 Request Header Fields Too Large`. Default: 32 KiB.
    pub head_bytes_max: usize,
    /// Most header fields in one request (and in a chunked trailer).
    /// Default: 100.
    pub header_count_max: usize,
    /// Largest request body, in bytes, after removing chunked framing.
    /// Larger bodies get `413 Content Too Large`. Default: 16 MiB.
    pub body_bytes_max: usize,
    /// Longest chunk-size line of a chunked body (size plus extensions).
    /// Default: 1 KiB.
    pub chunk_line_bytes_max: usize,
    /// Largest WebSocket frame payload accepted. Default: 16 MiB.
    pub websocket_frame_bytes_max: usize,
    /// Largest reassembled WebSocket message. Default: 16 MiB.
    pub websocket_message_bytes_max: usize,
    /// Most frames in one fragmented WebSocket message. Default: 4096.
    pub websocket_fragment_count_max: usize,
}

/// Bounds the protocol itself places on [`Limits`].
const LIMIT_BYTES_CEILING: usize = 1 << 40;

impl Default for Limits {
    fn default() -> Self {
        Self {
            request_line_bytes_max: 8 * 1024,
            head_bytes_max: 32 * 1024,
            header_count_max: 100,
            body_bytes_max: 16 * 1024 * 1024,
            chunk_line_bytes_max: 1024,
            websocket_frame_bytes_max: 16 * 1024 * 1024,
            websocket_message_bytes_max: 16 * 1024 * 1024,
            websocket_fragment_count_max: 4096,
        }
    }
}

impl Limits {
    /// Checks that the limits are usable together: every limit is non-zero,
    /// the request line fits in the head, and the head stays under 4 GiB so
    /// offsets into it fit in a `u32`.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.request_line_bytes_max >= 16
            && self.request_line_bytes_max <= self.head_bytes_max
            && self.head_bytes_max < u32::MAX as usize
            && self.header_count_max > 0
            && self.header_count_max <= 1 << 16
            && self.body_bytes_max <= LIMIT_BYTES_CEILING
            && self.chunk_line_bytes_max >= 8
            && self.chunk_line_bytes_max <= self.head_bytes_max
            && self.websocket_frame_bytes_max >= 125
            && self.websocket_frame_bytes_max <= LIMIT_BYTES_CEILING
            && self.websocket_message_bytes_max >= self.websocket_frame_bytes_max.min(1 << 20)
            && self.websocket_message_bytes_max <= LIMIT_BYTES_CEILING
            && self.websocket_fragment_count_max > 0
    }
}

/// How long the server waits for each phase of a connection.
///
/// Phases with a total deadline (`head`, `body`) defend against
/// "slowloris" clients that trickle bytes to keep a worker busy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timeouts {
    /// Longest wait for the first byte of a request on an open connection,
    /// including the first request after accept. Default: 5 s.
    pub idle: Duration,
    /// Deadline for a whole request head, from its first byte. A client that
    /// misses it gets `408 Request Timeout`. Default: 10 s.
    pub head: Duration,
    /// Deadline for a whole request body, from the end of the head.
    /// Default: 60 s.
    pub body: Duration,
    /// Longest a single write may block. Default: 30 s.
    pub write: Duration,
    /// Longest a WebSocket waits for the next frame before `recv` reports a
    /// timeout. `None` waits forever. Default: 5 minutes.
    pub websocket_idle: Option<Duration>,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            idle: Duration::from_secs(5),
            head: Duration::from_secs(10),
            body: Duration::from_secs(60),
            write: Duration::from_secs(30),
            websocket_idle: Some(Duration::from_secs(300)),
        }
    }
}

impl Timeouts {
    /// Checks that every timeout is non-zero (a zero socket timeout means
    /// "block forever" to the operating system).
    #[must_use]
    pub fn is_valid(&self) -> bool {
        !self.idle.is_zero()
            && !self.head.is_zero()
            && !self.body.is_zero()
            && !self.write.is_zero()
            && self.websocket_idle.is_none_or(|t| !t.is_zero())
    }
}

/// Settings for [`Server`](crate::Server).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServerConfig {
    /// Worker threads. Each serves one connection at a time (a WebSocket
    /// keeps its worker for its whole life), so this is also the number of
    /// connections served at once; more wait in the listen backlog.
    /// Default: 16.
    pub worker_count: usize,
    /// Client-controlled size limits.
    pub limits: Limits,
    /// Per-phase timeouts.
    pub timeouts: Timeouts,
    /// Whether to keep connections open between requests. Default: `true`.
    pub keep_alive: bool,
    /// Most requests served on one connection before it is closed.
    /// Default: 100 000.
    pub requests_per_connection_max: u32,
    /// How long [`Server::shutdown`](crate::Server::shutdown) lets requests
    /// in progress finish before closing their connections. Default: 5 s.
    pub shutdown_grace: Duration,
    /// Stack size of each worker thread, in bytes. Default: 512 KiB.
    pub worker_stack_bytes: usize,
}

/// Most worker threads a server may start.
pub(crate) const WORKER_COUNT_MAX: usize = 1024;

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            worker_count: 16,
            limits: Limits::default(),
            timeouts: Timeouts::default(),
            keep_alive: true,
            requests_per_connection_max: 100_000,
            shutdown_grace: Duration::from_secs(5),
            worker_stack_bytes: 512 * 1024,
        }
    }
}

impl ServerConfig {
    /// Checks every field; [`Server::bind`](crate::Server::bind) refuses an
    /// invalid configuration.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.worker_count > 0
            && self.worker_count <= WORKER_COUNT_MAX
            && self.limits.is_valid()
            && self.timeouts.is_valid()
            && self.requests_per_connection_max > 0
            && self.worker_stack_bytes >= 64 * 1024
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        assert!(Limits::default().is_valid());
        assert!(Timeouts::default().is_valid());
        assert!(ServerConfig::default().is_valid());
    }

    #[test]
    fn invalid_settings_are_detected() {
        let limits = Limits {
            request_line_bytes_max: 64 * 1024,
            ..Limits::default()
        };
        assert!(!limits.is_valid());
        let timeouts = Timeouts {
            idle: Duration::ZERO,
            ..Timeouts::default()
        };
        assert!(!timeouts.is_valid());
        let config = ServerConfig {
            worker_count: 0,
            ..ServerConfig::default()
        };
        assert!(!config.is_valid());
    }
}
