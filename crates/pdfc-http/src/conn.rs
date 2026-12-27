//! One client connection: buffered reading with deadlines, request bodies
//! (RFC 9112 §6, §7.1), response writing and closing.

use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::{Shutdown, TcpStream};
use std::time::{Duration, Instant};

use crate::config::{Limits, Timeouts};
use crate::date::{HTTP_DATE_BYTES, now_http_date};
use crate::error::ParseError;
use crate::parse::{BodyFraming, RequestHead, Version, find_byte, parse_request_head_into};
use crate::request::Request;
use crate::response::{Body, Framing, Response};

/// Initial size of the read buffer.
const INPUT_BYTES_INITIAL: usize = 8 * 1024;
/// Largest read buffer retained between connections on a worker.
const INPUT_RETAIN_BYTES_MAX: usize = 32 * 1024;
/// Initial capacity reserved in a worker's output buffer.
const OUTPUT_BYTES_INITIAL: usize = 4 * 1024;
/// Room for one read beyond the head limit.
const READ_SLACK_BYTES: usize = 8 * 1024;
/// Bodies up to this size are copied into the output buffer with the head
/// so that a small response leaves in one write.
const INLINE_BODY_BYTES_MAX: usize = 64 * 1024;
/// Buffered output is flushed once it reaches this size.
const OUTPUT_FLUSH_BYTES: usize = 64 * 1024;
/// Chunk size used when sending a [`Body::Stream`].
const STREAM_CHUNK_BYTES: usize = 16 * 1024;
/// Most bytes discarded while closing a connection with unread input.
const LINGER_BYTES_MAX: usize = 256 * 1024;
/// Longest wait for the client during a lingering close.
const LINGER_TIMEOUT: Duration = Duration::from_millis(250);

const _: () = assert!(INPUT_BYTES_INITIAL <= READ_SLACK_BYTES + 1024);
const _: () = assert!(INLINE_BODY_BYTES_MAX <= OUTPUT_FLUSH_BYTES);

/// Why reading a request stopped.
#[derive(Debug)]
pub(crate) enum ReadError {
    /// The client closed the connection, or it stayed idle past the idle
    /// timeout, before sending any byte of a request: close quietly.
    Closed,
    /// The request is unacceptable: answer with its status, then close.
    Parse(ParseError),
    /// The socket failed: close quietly.
    Io,
}

impl From<ParseError> for ReadError {
    fn from(error: ParseError) -> Self {
        Self::Parse(error)
    }
}

fn is_timeout(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

/// Reads into `buffer` from `stream` before `deadline`, adjusting the
/// socket timeout only when the current one would overshoot the deadline
/// (or is far shorter than needed), so the common case makes no extra
/// system calls. Returns `TimedOut` once the deadline has passed.
fn read_before(
    stream: &mut &TcpStream,
    current_timeout: &mut Option<Duration>,
    buffer: &mut [u8],
    deadline: Instant,
) -> io::Result<usize> {
    debug_assert_ne!(buffer.len(), 0);
    // Every pass either returns or waits until the deadline approaches; the
    // timeout is at least 1 ms, so the bound below is never reached first.
    for _ in 0..1_000_000 {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let wanted = remaining.max(Duration::from_millis(1));
        let tolerance = (wanted / 8).min(Duration::from_millis(50));
        let reset = current_timeout.is_none_or(|current| {
            current > wanted.saturating_add(tolerance) || current < wanted / 2
        });
        if reset {
            stream.set_read_timeout(Some(wanted))?;
            *current_timeout = Some(wanted);
        }
        match stream.read(buffer) {
            Ok(read) => return Ok(read),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if is_timeout(&error) => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::ErrorKind::TimedOut.into())
}

/// Keep only small buffers between connections. A large response or
/// unusually long request must not pin its allocation to a worker.
#[derive(Default)]
pub(crate) struct Buffers {
    input: Vec<u8>,
    output: Vec<u8>,
    pub(crate) request: Request,
}

impl Buffers {
    fn reset(&mut self) {
        if self.input.capacity() > INPUT_RETAIN_BYTES_MAX {
            self.input = Vec::new();
        }
        if self.input.len() < INPUT_BYTES_INITIAL {
            self.input.resize(INPUT_BYTES_INITIAL, 0);
        }
        if self.output.capacity() > OUTPUT_FLUSH_BYTES {
            self.output = Vec::new();
        }
        self.output.clear();
        if self.output.capacity() < OUTPUT_BYTES_INITIAL {
            self.output.reserve(OUTPUT_BYTES_INITIAL);
        }
        self.request.reset_for_reuse();
    }
}

/// Encapsulates lazy socket option configuration (`TCP_NODELAY`,
/// `SO_SNDTIMEO`, `SO_RCVTIMEO`) so short `Connection: close` requests avoid
/// unnecessary `setsockopt` syscalls.
/// Encapsulates lazy socket option configuration (`TCP_NODELAY`,
/// `SO_SNDTIMEO`, `SO_RCVTIMEO`) and skips redundant clock/timeout checks on
/// steady-state keep-alive reads.
struct SocketState<'a> {
    stream: &'a TcpStream,
    nodelay: bool,
    write_timeout_set: bool,
    read_timeout: Option<Duration>,
    write_timeout: Duration,
}

impl<'a> SocketState<'a> {
    fn new(stream: &'a TcpStream, write_timeout: Duration) -> Self {
        Self {
            stream,
            nodelay: false,
            write_timeout_set: false,
            read_timeout: None,
            write_timeout,
        }
    }

    fn ensure_nodelay(&mut self) -> io::Result<()> {
        if !self.nodelay {
            self.stream.set_nodelay(true)?;
            self.nodelay = true;
        }
        Ok(())
    }

    fn ensure_write_timeout(&mut self) -> io::Result<()> {
        if !self.write_timeout_set {
            self.stream.set_write_timeout(Some(self.write_timeout))?;
            self.write_timeout_set = true;
        }
        Ok(())
    }

    fn prepare_keep_alive(&mut self) -> io::Result<()> {
        self.ensure_nodelay()?;
        self.ensure_write_timeout()
    }

    fn read(
        &mut self,
        buffer: &mut [u8],
        deadline: &mut Option<Instant>,
        fallback_timeout: Duration,
    ) -> io::Result<usize> {
        // When waiting for the first byte of a request (`deadline.is_none()`),
        // the kernel socket timeout only needs to match `fallback_timeout`
        // (`timeouts.idle`): zero `Instant::now()` or `setsockopt` calls on
        // subsequent keep-alive turns.
        if deadline.is_none() {
            if self.read_timeout != Some(fallback_timeout) {
                self.stream.set_read_timeout(Some(fallback_timeout))?;
                self.read_timeout = Some(fallback_timeout);
            }
            loop {
                match (&*self.stream).read(buffer) {
                    Ok(read) => return Ok(read),
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                    Err(err) => return Err(err),
                }
            }
        }
        let dl = *deadline.get_or_insert_with(|| Instant::now() + fallback_timeout);
        read_before(&mut self.stream, &mut self.read_timeout, buffer, dl)
    }

    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() > 16 * 1024 {
            self.ensure_write_timeout()?;
        }
        (&*self.stream).write_all(bytes)
    }

    fn write_vectored(&mut self, mut first: &[u8], mut second: &[u8]) -> io::Result<()> {
        if first.len() + second.len() > 16 * 1024 {
            self.ensure_write_timeout()?;
        }
        let mut writer = self.stream;
        while !first.is_empty() || !second.is_empty() {
            let written = if first.is_empty() {
                writer.write(second)
            } else if second.is_empty() {
                writer.write(first)
            } else {
                let slices = [io::IoSlice::new(first), io::IoSlice::new(second)];
                writer.write_vectored(&slices)
            };
            match written {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(count) => {
                    let from_first = count.min(first.len());
                    first = &first[from_first..];
                    second = &second[count - from_first..];
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }

    fn copy_from_reader(&mut self, reader: &mut dyn Read) -> io::Result<u64> {
        self.ensure_write_timeout()?;
        io::copy(reader, &mut self.stream)
    }

    fn lingering_close(&mut self) {
        if self.stream.shutdown(Shutdown::Write).is_err()
            || self.stream.set_read_timeout(Some(LINGER_TIMEOUT)).is_err()
        {
            return;
        }
        let deadline = Instant::now() + LINGER_TIMEOUT;
        let mut discarded = 0;
        let mut scratch = [0_u8; 4096];
        while discarded < LINGER_BYTES_MAX && Instant::now() < deadline {
            match (&*self.stream).read(&mut scratch) {
                Ok(0) | Err(_) => break,
                Ok(read) => discarded += read,
            }
        }
    }

    fn clone_for_upgrade(&mut self) -> io::Result<TcpStream> {
        self.ensure_nodelay()?;
        self.ensure_write_timeout()?;
        self.stream.try_clone()
    }
}

/// Each connection starts with an empty readable range, even on reuse.
pub(crate) struct Connection<'a> {
    socket: SocketState<'a>,
    input: &'a mut Vec<u8>,
    /// Unread input is `input[start..end]`.
    start: usize,
    end: usize,
    output: &'a mut Vec<u8>,
    cached_date: [u8; HTTP_DATE_BYTES],
    date_valid: bool,
    limits: Limits,
    timeouts: Timeouts,
}

impl<'a> Connection<'a> {
    pub(crate) fn new(
        stream: &'a TcpStream,
        buffers: &'a mut Buffers,
        limits: Limits,
        timeouts: Timeouts,
    ) -> Self {
        assert!(limits.is_valid() && timeouts.is_valid());
        let socket = SocketState::new(stream, timeouts.write);
        buffers.reset();
        Self {
            socket,
            input: &mut buffers.input,
            start: 0,
            end: 0,
            output: &mut buffers.output,
            cached_date: [0; HTTP_DATE_BYTES],
            date_valid: false,
            limits,
            timeouts,
        }
    }

    /// Whether unread input is buffered.
    pub(crate) fn has_buffered_input(&self) -> bool {
        self.end > self.start
    }

    /// Takes the buffered unread input (for a protocol upgrade).
    pub(crate) fn take_buffered_input(&mut self) -> Vec<u8> {
        let rest = self.input[self.start..self.end].to_vec();
        self.start = self.end;
        rest
    }

    /// Reads more input before `deadline` (allocated lazily from
    /// `fallback_timeout` when blocking or spinning). Flushes pending output
    /// first, so the server never waits for a client that waits for a response.
    fn fill(
        &mut self,
        deadline: &mut Option<Instant>,
        fallback_timeout: Duration,
    ) -> io::Result<usize> {
        self.flush()?;
        if self.start == self.end {
            self.start = 0;
            self.end = 0;
        }
        if self.end == self.input.len() {
            if self.start > 0 {
                self.input.copy_within(self.start..self.end, 0);
                self.end -= self.start;
                self.start = 0;
            } else {
                let capacity_max = self.limits.head_bytes_max + READ_SLACK_BYTES;
                if self.input.len() >= capacity_max {
                    return Err(io::Error::other("input buffer full"));
                }
                let grown = (self.input.len() * 2).min(capacity_max);
                self.input.resize(grown, 0);
            }
        }
        let read = self
            .socket
            .read(&mut self.input[self.end..], deadline, fallback_timeout)?;
        self.end += read;
        if read > 0 {
            self.date_valid = false;
        }
        debug_assert!(self.end <= self.input.len());
        Ok(read)
    }

    /// Reads the next request head into `head`. Waits up to the idle timeout
    /// for its first byte, then up to the head timeout for the rest.
    pub(crate) fn read_head(&mut self, head: &mut RequestHead) -> Result<(), ReadError> {
        head.reset_for_reuse();
        let mut deadline: Option<Instant> = None;
        let mut started = false;
        // Bytes before this offset hold no line ending, so parsing is only
        // retried once new input completes a line (or reaches the limit).
        let mut checked = 0;
        // Each pass reads at least one byte or ends; the head limit bounds
        // the bytes, and `fill` fails once the buffer cannot grow.
        for _ in 0..=self.limits.head_bytes_max + READ_SLACK_BYTES {
            let unread = &self.input[self.start..self.end];
            if !unread.is_empty() {
                let worth_parsing = checked == 0
                    || find_byte(&unread[checked.min(unread.len())..], b'\n').is_some()
                    || unread.len() >= self.limits.head_bytes_max;
                if worth_parsing
                    && let Some(used) = parse_request_head_into(unread, &self.limits, head)?
                {
                    self.start += used;
                    return Ok(());
                }
                if !started {
                    started = true;
                    deadline = Some(Instant::now() + self.timeouts.head);
                }
                checked = unread.len();
            }
            let before = self.end - self.start;
            let phase_timeout = if started {
                self.timeouts.head
            } else {
                self.timeouts.idle
            };
            match self.fill(&mut deadline, phase_timeout) {
                Ok(0) => return Err(ReadError::Closed),
                Ok(_) => {}
                Err(error) if is_timeout(&error) && started => {
                    return Err(ParseError::Timeout.into());
                }
                Err(error) if is_timeout(&error) => return Err(ReadError::Closed),
                Err(_) => return Err(ReadError::Io),
            }
            debug_assert!(self.end - self.start > before);
        }
        Err(ParseError::HeadTooLarge.into())
    }

    /// Reads the body announced by `request.head()` into `request`, sending
    /// `100 Continue` first when the client asked for it and has not started sending.
    pub(crate) fn read_body_into(&mut self, request: &mut Request) -> Result<(), ReadError> {
        let framing = request.head().framing;
        if framing == BodyFraming::None {
            return Ok(());
        }
        let deadline = Instant::now() + self.timeouts.body;
        if request.head().expect_continue
            && request.version() == Version::Http11
            && !self.has_buffered_input()
        {
            self.socket.ensure_nodelay().map_err(|_| ReadError::Io)?;
            self.output
                .extend_from_slice(b"HTTP/1.1 100 Continue\r\n\r\n");
            self.flush().map_err(|_| ReadError::Io)?;
        }
        match framing {
            BodyFraming::None => Ok(()),
            BodyFraming::Length(length) => {
                // The parser rejected lengths above the body limit.
                assert!(length <= self.limits.body_bytes_max as u64);
                self.read_exact_body_into(length as usize, deadline, request.body_mut())
            }
            BodyFraming::Chunked => {
                let chunked = self.read_chunked_body(deadline)?;
                *request.body_mut() = chunked;
                Ok(())
            }
        }
    }

    fn map_body_error(error: &io::Error) -> ReadError {
        if is_timeout(error) {
            ReadError::Parse(ParseError::Timeout)
        } else {
            ReadError::Parse(ParseError::Malformed("body ended early"))
        }
    }

    fn read_exact_body_into(
        &mut self,
        length: usize,
        deadline: Instant,
        body: &mut Vec<u8>,
    ) -> Result<(), ReadError> {
        body.resize(length, 0);
        let buffered = (self.end - self.start).min(length);
        body[..buffered].copy_from_slice(&self.input[self.start..self.start + buffered]);
        self.start += buffered;
        let mut filled = buffered;
        let mut dl = Some(deadline);
        // Each pass reads at least one byte or returns.
        while filled < length {
            match self
                .socket
                .read(&mut body[filled..], &mut dl, self.timeouts.body)
            {
                Ok(0) => return Err(ParseError::Malformed("body ended early").into()),
                Ok(read) => filled += read,
                Err(error) => return Err(Self::map_body_error(&error)),
            }
        }
        debug_assert_eq!(filled, body.len());
        Ok(())
    }

    fn read_exact_body(&mut self, length: usize, deadline: Instant) -> Result<Vec<u8>, ReadError> {
        let mut body = Vec::new();
        self.read_exact_body_into(length, deadline, &mut body)?;
        Ok(body)
    }

    /// Returns the next line (without its line ending), at most `limit`
    /// bytes long, as a range into `input`, and consumes it.
    fn read_line(&mut self, limit: usize, deadline: Instant) -> Result<(usize, usize), ReadError> {
        let mut dl = Some(deadline);
        for _ in 0..=limit + 2 {
            let unread = &self.input[self.start..self.end];
            let scan = unread.len().min(limit + 2);
            if let Some(at) = find_byte(&unread[..scan], b'\n') {
                let line_start = self.start;
                let mut line_end = self.start + at;
                if line_end > line_start && self.input[line_end - 1] == b'\r' {
                    line_end -= 1;
                }
                self.start += at + 1;
                return Ok((line_start, line_end));
            }
            if unread.len() >= limit + 2 {
                return Err(ParseError::Malformed("line too long in chunked body").into());
            }
            match self.fill(&mut dl, self.timeouts.body) {
                Ok(0) => return Err(ParseError::Malformed("body ended early").into()),
                Ok(_) => {}
                Err(error) => return Err(Self::map_body_error(&error)),
            }
        }
        Err(ParseError::Malformed("line too long in chunked body").into())
    }

    fn read_chunked_body(&mut self, deadline: Instant) -> Result<Vec<u8>, ReadError> {
        let mut body = Vec::new();
        // Every data chunk adds at least one byte, so the body limit bounds
        // the number of chunks.
        for _ in 0..=self.limits.body_bytes_max {
            let (line_start, line_end) =
                self.read_line(self.limits.chunk_line_bytes_max, deadline)?;
            let size = parse_chunk_size(&self.input[line_start..line_end])?;
            if size == 0 {
                self.skip_trailer(deadline)?;
                return Ok(body);
            }
            let total = (body.len() as u64).saturating_add(size);
            if total > self.limits.body_bytes_max as u64 {
                return Err(ParseError::BodyTooLarge.into());
            }
            let chunk = self.read_exact_body(size as usize, deadline)?;
            body.extend_from_slice(&chunk);
            let (end_start, end_end) = self.read_line(0, deadline)?;
            if end_start != end_end {
                return Err(ParseError::Malformed("chunk data longer than its size").into());
            }
        }
        Err(ParseError::BodyTooLarge.into())
    }

    /// Reads and discards trailer fields up to the blank line.
    fn skip_trailer(&mut self, deadline: Instant) -> Result<(), ReadError> {
        let mut trailer_bytes = 0;
        for _ in 0..=self.limits.header_count_max {
            let (line_start, line_end) = self.read_line(self.limits.head_bytes_max, deadline)?;
            if line_start == line_end {
                return Ok(());
            }
            trailer_bytes += line_end - line_start;
            if trailer_bytes > self.limits.head_bytes_max {
                return Err(ParseError::HeadTooLarge.into());
            }
            if find_byte(&self.input[line_start..line_end], b':').is_none() {
                return Err(ParseError::Malformed("trailer field").into());
            }
        }
        Err(ParseError::TooManyHeaders.into())
    }

    /// Writes `response`. Returns whether the connection may stay open,
    /// which can be `false` even when `keep_alive` was asked (a body of
    /// unknown length to an HTTP/1.0 client).
    pub(crate) fn write_response(
        &mut self,
        mut response: Response,
        is_head_request: bool,
        version: Version,
        keep_alive: bool,
    ) -> io::Result<bool> {
        let body = response.take_body();
        let mut keep_alive = keep_alive;
        let framing = if response.status_forbids_body() {
            Framing::None
        } else {
            match body.length() {
                Some(length) => Framing::Length(length),
                None if version == Version::Http11 => Framing::Chunked,
                None => {
                    keep_alive = false;
                    Framing::UntilClose
                }
            }
        };
        if keep_alive {
            self.socket.prepare_keep_alive()?;
        }
        if !self.date_valid {
            self.cached_date = now_http_date();
            self.date_valid = true;
        }
        response.write_head(self.output, framing, keep_alive, &self.cached_date);
        if is_head_request || framing == Framing::None {
            return self.flush_if_large().map(|()| keep_alive);
        }
        match body {
            Body::Empty => {}
            Body::Bytes(bytes) => self.write_bytes(&bytes)?,
            Body::Static(bytes) => self.write_bytes(bytes)?,
            Body::Shared {
                bytes,
                offset,
                length,
            } => self.write_bytes(&bytes[offset..offset + length])?,
            Body::File {
                file,
                offset,
                length,
            } => self.write_file(file, offset, length)?,
            Body::Stream(reader) => self.write_stream(reader, framing == Framing::Chunked)?,
        }
        self.flush_if_large()?;
        Ok(keep_alive)
    }

    fn write_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() <= INLINE_BODY_BYTES_MAX {
            self.output.extend_from_slice(bytes);
            return Ok(());
        }
        let result = self.socket.write_vectored(self.output, bytes);
        self.output.clear();
        result
    }

    fn write_file(&mut self, mut file: std::fs::File, offset: u64, length: u64) -> io::Result<()> {
        if length == 0 {
            return Ok(());
        }
        if offset > 0 {
            file.seek(SeekFrom::Start(offset))?;
        }
        if self.output.len() >= OUTPUT_FLUSH_BYTES {
            self.flush()?;
        }
        if self.output.capacity() < OUTPUT_FLUSH_BYTES {
            let additional = OUTPUT_FLUSH_BYTES - self.output.len();
            self.output.reserve_exact(additional);
        }
        let mut remaining = length;
        while remaining > 0 {
            let prefix = self.output.len();
            let space = OUTPUT_FLUSH_BYTES - prefix;
            let want = remaining.min(space as u64) as usize;
            self.output.resize(prefix + want, 0);
            let read = match file.read(&mut self.output[prefix..prefix + want]) {
                Ok(0) => {
                    self.output.clear();
                    // The file shrank; the framing is now wrong, so the connection
                    // must close.
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "file shorter than announced",
                    ));
                }
                Ok(read) => read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                    self.output.truncate(prefix);
                    continue;
                }
                Err(error) => {
                    self.output.clear();
                    return Err(error);
                }
            };
            self.output.truncate(prefix + read);
            remaining -= read as u64;
            if self.output.len() >= OUTPUT_FLUSH_BYTES {
                self.flush()?;
            }
        }
        Ok(())
    }

    fn write_stream(&mut self, mut reader: Box<dyn Read + Send>, chunked: bool) -> io::Result<()> {
        self.socket.ensure_nodelay()?;
        self.flush()?;
        if !chunked {
            self.socket.copy_from_reader(&mut reader)?;
            return Ok(());
        }
        let mut chunk = vec![0; STREAM_CHUNK_BYTES];
        loop {
            let read = match reader.read(&mut chunk) {
                Ok(read) => read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            if read == 0 {
                self.output.extend_from_slice(b"0\r\n\r\n");
                return Ok(());
            }
            self.output
                .extend_from_slice(format!("{read:x}\r\n").as_bytes());
            self.output.extend_from_slice(&chunk[..read]);
            self.output.extend_from_slice(b"\r\n");
            self.flush()?;
        }
    }

    /// Queues an error response for `error` with `Connection: close`.
    pub(crate) fn write_error(&mut self, error: ParseError) -> io::Result<()> {
        let response = Response::status_page(error.status());
        self.write_response(response, false, Version::Http11, false)
            .map(|_| ())
    }

    fn flush_if_large(&mut self) -> io::Result<()> {
        if self.output.len() >= OUTPUT_FLUSH_BYTES {
            self.flush()
        } else {
            Ok(())
        }
    }

    /// Sends all buffered output.
    pub(crate) fn flush(&mut self) -> io::Result<()> {
        if self.output.is_empty() {
            return Ok(());
        }
        let result = self.socket.write_all(self.output);
        self.output.clear();
        result
    }

    /// Flushes and closes. When the client may still be sending (unread
    /// input, or a request whose body was not read), the write side is
    /// shut first and input is drained briefly, so the kernel does not
    /// reset the connection and destroy the response in flight.
    pub(crate) fn close(mut self, linger: bool) {
        if self.flush().is_err() {
            return;
        }
        if !linger && !self.has_buffered_input() {
            return;
        }
        self.socket.lingering_close();
    }

    /// Queues bytes to send as they are (a protocol switch response).
    pub(crate) fn queue_raw(&mut self, bytes: &[u8]) {
        self.output.extend_from_slice(bytes);
    }

    /// Hands over the socket (for a protocol upgrade) after flushing.
    pub(crate) fn into_stream(mut self) -> io::Result<TcpStream> {
        self.flush()?;
        self.socket.clone_for_upgrade()
    }
}

/// Parses a chunk-size line: hex digits, optional whitespace, optional
/// extensions after `;` (ignored).
fn parse_chunk_size(line: &[u8]) -> Result<u64, ParseError> {
    let digits_end = line
        .iter()
        .position(|b| !b.is_ascii_hexdigit())
        .unwrap_or(line.len());
    if digits_end == 0 || digits_end > 15 {
        return Err(ParseError::Malformed("chunk size"));
    }
    let rest = &line[digits_end..];
    let rest_trimmed = rest
        .iter()
        .position(|&b| b != b' ' && b != b'\t')
        .map_or(&[][..], |at| &rest[at..]);
    if !rest_trimmed.is_empty() && rest_trimmed[0] != b';' {
        return Err(ParseError::Malformed("chunk size"));
    }
    if rest_trimmed
        .iter()
        .any(|&b| (b < 0x20 && b != b'\t') || b == 0x7f)
    {
        return Err(ParseError::Malformed("chunk extension"));
    }
    let size = line[..digits_end].iter().fold(0_u64, |acc, &b| {
        let digit = (b as char).to_digit(16).unwrap_or(0);
        acc << 4 | u64::from(digit)
    });
    Ok(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_sizes() {
        assert_eq!(parse_chunk_size(b"0"), Ok(0));
        assert_eq!(parse_chunk_size(b"1aF"), Ok(0x1af));
        assert_eq!(parse_chunk_size(b"10 ; name=value"), Ok(16));
        assert_eq!(parse_chunk_size(b"10;x"), Ok(16));
        for bad in [
            &b""[..],
            b"g",
            b"-1",
            b"1 2",
            b"0x10",
            b"1000000000000000",
            b"5;\x01",
        ] {
            assert!(
                parse_chunk_size(bad).is_err(),
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
    }
}
