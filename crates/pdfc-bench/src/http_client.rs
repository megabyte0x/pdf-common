//! A small blocking HTTP/1.1 client on `std::net`, used against both
//! pdfc-http and `tiny_http` so the two servers see identical traffic.
//!
//! It keeps one read buffer per connection and reuses the caller's
//! [`RawResponse`], so after warm-up a request costs no allocations on the
//! client side.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

/// Size of the client's read buffer.
const READ_BUFFER_BYTES: usize = 64 * 1024;

/// A response as received: the head bytes and the decoded body.
#[derive(Clone, Debug, Default)]
pub struct RawResponse {
    /// Status line and header lines, without the final blank line.
    pub head: Vec<u8>,
    /// Body with chunked framing removed.
    pub body: Vec<u8>,
}

impl RawResponse {
    /// The status code (0 if the status line is malformed).
    #[must_use]
    pub fn status(&self) -> u16 {
        self.head
            .get(9..12)
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| digits.parse().ok())
            .unwrap_or(0)
    }

    /// The first header named `name` (case-insensitive), trimmed.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        let text = std::str::from_utf8(&self.head).ok()?;
        text.split("\r\n").skip(1).find_map(|line| {
            let (field, value) = line.split_once(':')?;
            field
                .trim()
                .eq_ignore_ascii_case(name)
                .then(|| value.trim())
        })
    }

    /// All header names in order, lower-cased.
    #[must_use]
    pub fn header_names(&self) -> Vec<String> {
        let text = String::from_utf8_lossy(&self.head);
        text.split("\r\n")
            .skip(1)
            .filter_map(|line| {
                line.split_once(':')
                    .map(|(n, _)| n.trim().to_ascii_lowercase())
            })
            .collect()
    }
}

/// One client connection.
#[derive(Debug)]
pub struct HttpClient {
    stream: TcpStream,
    buffer: Vec<u8>,
    start: usize,
    end: usize,
}

impl HttpClient {
    /// Connects with a 10 s read timeout and Nagle's algorithm off.
    ///
    /// # Errors
    ///
    /// If the connection fails.
    pub fn connect(address: SocketAddr) -> io::Result<Self> {
        let stream = TcpStream::connect(address)?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        Ok(Self {
            stream,
            buffer: vec![0; READ_BUFFER_BYTES],
            start: 0,
            end: 0,
        })
    }

    /// Sends raw bytes.
    ///
    /// # Errors
    ///
    /// If the write fails.
    pub fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.stream.write_all(bytes)
    }

    /// The underlying socket.
    #[must_use]
    pub fn stream(&self) -> &TcpStream {
        &self.stream
    }

    fn fill(&mut self) -> io::Result<usize> {
        if self.start == self.end {
            self.start = 0;
            self.end = 0;
        } else if self.end == self.buffer.len() {
            self.buffer.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.start = 0;
            if self.end == self.buffer.len() {
                self.buffer.resize(self.buffer.len() * 2, 0);
            }
        }
        let read = self.stream.read(&mut self.buffer[self.end..])?;
        self.end += read;
        Ok(read)
    }

    fn fill_or_eof(&mut self) -> io::Result<()> {
        if self.fill()? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(())
    }

    /// Returns the next line (without CRLF) as a range into the buffer.
    fn line(&mut self) -> io::Result<(usize, usize)> {
        loop {
            if let Some(at) = self.buffer[self.start..self.end]
                .iter()
                .position(|&b| b == b'\n')
            {
                let line_start = self.start;
                let mut line_end = self.start + at;
                if line_end > line_start && self.buffer[line_end - 1] == b'\r' {
                    line_end -= 1;
                }
                self.start += at + 1;
                return Ok((line_start, line_end));
            }
            self.fill_or_eof()?;
        }
    }

    fn take_into(&mut self, mut count: usize, out: &mut Vec<u8>) -> io::Result<()> {
        while count > 0 {
            if self.start == self.end {
                self.fill_or_eof()?;
            }
            let available = (self.end - self.start).min(count);
            out.extend_from_slice(&self.buffer[self.start..self.start + available]);
            self.start += available;
            count -= available;
        }
        Ok(())
    }

    /// Reads one response into `response` (reusing its buffers). With
    /// `head_request`, no body is read.
    ///
    /// # Errors
    ///
    /// If the connection fails or the response is malformed.
    pub fn read_response(
        &mut self,
        head_request: bool,
        response: &mut RawResponse,
    ) -> io::Result<()> {
        response.head.clear();
        response.body.clear();
        loop {
            let (start, end) = self.line()?;
            if start == end {
                break;
            }
            if !response.head.is_empty() {
                response.head.extend_from_slice(b"\r\n");
            }
            response.head.extend_from_slice(&self.buffer[start..end]);
        }
        let status = response.status();
        if status == 0 {
            return Err(io::Error::other("malformed status line"));
        }
        if head_request || status < 200 || status == 204 || status == 304 {
            return Ok(());
        }
        if let Some(length) = response.header("content-length") {
            let length: usize = length
                .parse()
                .map_err(|_| io::Error::other("bad Content-Length"))?;
            return self.take_into(length, &mut response.body);
        }
        if response
            .header("transfer-encoding")
            .is_some_and(|v| v.eq_ignore_ascii_case("chunked"))
        {
            return self.read_chunked(&mut response.body);
        }
        // Delimited by the end of the connection.
        loop {
            let available = self.end - self.start;
            response
                .body
                .extend_from_slice(&self.buffer[self.start..self.end]);
            self.start += available;
            if self.fill()? == 0 {
                return Ok(());
            }
        }
    }

    fn read_chunked(&mut self, body: &mut Vec<u8>) -> io::Result<()> {
        loop {
            let (start, end) = self.line()?;
            let text = std::str::from_utf8(&self.buffer[start..end])
                .map_err(|_| io::Error::other("chunk"))?;
            let size = usize::from_str_radix(text.split(';').next().unwrap_or("").trim(), 16)
                .map_err(|_| io::Error::other("chunk size"))?;
            if size == 0 {
                loop {
                    let (start, end) = self.line()?;
                    if start == end {
                        return Ok(());
                    }
                }
            }
            self.take_into(size, body)?;
            self.line()?;
        }
    }
}

/// Sends `request` on a new connection and reads one response.
///
/// # Errors
///
/// If connecting, sending or reading fails.
pub fn exchange(address: SocketAddr, request: &[u8]) -> io::Result<RawResponse> {
    let mut client = HttpClient::connect(address)?;
    client.send(request)?;
    let mut response = RawResponse::default();
    client.read_response(request.starts_with(b"HEAD "), &mut response)?;
    Ok(response)
}
