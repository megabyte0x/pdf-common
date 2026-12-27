//! WebSocket (RFC 6455): the opening handshake and a message-level API
//! over the base framing protocol, without extensions.

use std::fmt;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::base64;
use crate::config::Limits;
use crate::parse::{Method, Version};
use crate::request::Request;
use crate::response::Response;
use crate::sha1::sha1;

/// Appended to the client key before hashing (RFC 6455 §1.3).
const ACCEPT_GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
/// Bytes of the decoded `Sec-WebSocket-Key`.
const KEY_BYTES: usize = 16;
/// Largest control-frame payload (RFC 6455 §5.5).
const CONTROL_PAYLOAD_BYTES_MAX: usize = 125;
/// Payloads up to this size are sent in one write with their header.
const SEND_COALESCE_BYTES_MAX: usize = 16 * 1024;

const _: () = assert!(CONTROL_PAYLOAD_BYTES_MAX < 126);

const OPCODE_CONTINUATION: u8 = 0x0;
const OPCODE_TEXT: u8 = 0x1;
const OPCODE_BINARY: u8 = 0x2;
const OPCODE_CLOSE: u8 = 0x8;
const OPCODE_PING: u8 = 0x9;
const OPCODE_PONG: u8 = 0xA;

/// Close status codes (RFC 6455 §7.4.1).
pub mod close_code {
    /// Normal closure.
    pub const NORMAL: u16 = 1000;
    /// The endpoint is going away (server shutdown).
    pub const GOING_AWAY: u16 = 1001;
    /// Protocol error.
    pub const PROTOCOL_ERROR: u16 = 1002;
    /// A data type the endpoint cannot accept.
    pub const UNSUPPORTED_DATA: u16 = 1003;
    /// Text that is not UTF-8.
    pub const INVALID_PAYLOAD: u16 = 1007;
    /// A message violating the endpoint's policy.
    pub const POLICY_VIOLATION: u16 = 1008;
    /// A message too big to process.
    pub const MESSAGE_TOO_BIG: u16 = 1009;
    /// An unexpected condition on the server.
    pub const INTERNAL_ERROR: u16 = 1011;
}

/// Settings for a WebSocket route.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WebSocketOptions {
    /// Subprotocols the server speaks, in order of preference. The first
    /// one the client offers is selected; none offered means none selected.
    pub protocols: Vec<String>,
}

/// A received message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    /// A text message (valid UTF-8).
    Text(String),
    /// A binary message.
    Binary(Vec<u8>),
    /// A ping; the pong has already been sent.
    Ping(Vec<u8>),
    /// A pong.
    Pong(Vec<u8>),
    /// The peer closed the session with an optional code and reason. The
    /// closing reply has already been sent.
    Close(Option<(u16, String)>),
}

/// Why receiving failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum WebSocketError {
    /// The session is closed; no more messages will arrive.
    Closed,
    /// The peer broke the protocol; the session was closed with 1002 (or
    /// 1007 for bad UTF-8). The message names the defect.
    Protocol(&'static str),
    /// A frame or message exceeded its limit; closed with 1009.
    TooLarge,
    /// No frame started within the idle timeout. The session stays usable.
    Timeout,
    /// The socket failed.
    Io(io::Error),
}

impl fmt::Display for WebSocketError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed => f.write_str("WebSocket closed"),
            Self::Protocol(what) => write!(f, "WebSocket protocol error: {what}"),
            Self::TooLarge => f.write_str("WebSocket message too large"),
            Self::Timeout => f.write_str("WebSocket idle timeout"),
            Self::Io(error) => write!(f, "WebSocket I/O error: {error}"),
        }
    }
}

impl std::error::Error for WebSocketError {}

/// Whether the request asks to upgrade to WebSocket.
pub(crate) fn is_upgrade_request(request: &Request) -> bool {
    request.head().header_has_token("upgrade", "websocket") && request.head().connection_upgrade
}

/// The `Sec-WebSocket-Accept` value for a client key (RFC 6455 §4.2.2).
#[must_use]
pub fn accept_key(client_key: &str) -> String {
    base64::encode(&sha1(&[client_key.as_bytes(), ACCEPT_GUID]))
}

/// Checks the opening handshake. Returns the `101` response head and the
/// selected subprotocol, or the error response.
pub(crate) fn handshake(
    request: &Request,
    options: &WebSocketOptions,
) -> Result<(Vec<u8>, Option<String>), Response> {
    if request.method() != Method::Get || request.version() != Version::Http11 {
        return Err(Response::status_page(400));
    }
    if request.header("sec-websocket-version").map(str::trim) != Some("13") {
        return Err(Response::status_page(426).with_header("Sec-WebSocket-Version", "13"));
    }
    let Some(key) = request.header("sec-websocket-key").map(str::trim) else {
        return Err(Response::status_page(400));
    };
    if base64::decode(key).is_none_or(|decoded| decoded.len() != KEY_BYTES) {
        return Err(Response::status_page(400));
    }
    let offered: Vec<&str> = request
        .headers()
        .filter(|(name, _)| name.eq_ignore_ascii_case("sec-websocket-protocol"))
        .flat_map(|(_, value)| value.split(','))
        .map(|p| p.trim_matches([' ', '\t']))
        .collect();
    let protocol = options
        .protocols
        .iter()
        .find(|supported| offered.iter().any(|o| o == supported))
        .cloned();
    let mut head = Vec::with_capacity(160);
    head.extend_from_slice(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ");
    head.extend_from_slice(accept_key(key).as_bytes());
    if let Some(protocol) = &protocol {
        head.extend_from_slice(b"\r\nSec-WebSocket-Protocol: ");
        head.extend_from_slice(protocol.as_bytes());
    }
    head.extend_from_slice(b"\r\n\r\n");
    Ok((head, protocol))
}

/// XORs `data` with the masking key, starting at key position `offset`.
fn apply_mask(data: &mut [u8], key: [u8; 4], offset: usize) {
    let rotated: [u8; 4] = std::array::from_fn(|i| key[(i + offset) % 4]);
    let wide = u64::from_ne_bytes([
        rotated[0], rotated[1], rotated[2], rotated[3], rotated[0], rotated[1], rotated[2],
        rotated[3],
    ]);
    let (chunks, rest) = data.as_chunks_mut::<8>();
    for chunk in chunks {
        *chunk = (u64::from_ne_bytes(*chunk) ^ wide).to_ne_bytes();
    }
    for (index, byte) in rest.iter_mut().enumerate() {
        *byte ^= rotated[index % 4];
    }
}

/// Builds a server frame header (servers never mask, RFC 6455 §5.1).
fn frame_header(opcode: u8, fin: bool, length: usize) -> ([u8; 10], usize) {
    debug_assert!(opcode <= 0xF);
    let mut header = [0_u8; 10];
    header[0] = opcode | if fin { 0x80 } else { 0 };
    let size = if length <= 125 {
        header[1] = length as u8;
        2
    } else if length <= 0xFFFF {
        header[1] = 126;
        header[2..4].copy_from_slice(&(length as u16).to_be_bytes());
        4
    } else {
        header[1] = 127;
        header[2..10].copy_from_slice(&(length as u64).to_be_bytes());
        10
    };
    (header, size)
}

struct Writer {
    stream: TcpStream,
    close_sent: bool,
}

impl Writer {
    fn send(&mut self, opcode: u8, payload: &[u8]) -> io::Result<()> {
        if self.close_sent {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "WebSocket close already sent",
            ));
        }
        let (header, header_size) = frame_header(opcode, true, payload.len());
        if payload.len() <= SEND_COALESCE_BYTES_MAX {
            let mut frame = Vec::with_capacity(header_size + payload.len());
            frame.extend_from_slice(&header[..header_size]);
            frame.extend_from_slice(payload);
            self.stream.write_all(&frame)?;
        } else {
            self.stream.write_all(&header[..header_size])?;
            self.stream.write_all(payload)?;
        }
        if opcode == OPCODE_CLOSE {
            self.close_sent = true;
        }
        Ok(())
    }
}

/// A sending handle that can be cloned and moved to other threads, for
/// pushing messages while another thread receives.
#[derive(Clone)]
pub struct WebSocketSender {
    writer: Arc<Mutex<Writer>>,
}

impl fmt::Debug for WebSocketSender {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WebSocketSender")
    }
}

impl WebSocketSender {
    fn send(&self, opcode: u8, payload: &[u8]) -> io::Result<()> {
        let mut writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        writer.send(opcode, payload)
    }

    /// Sends a text message.
    ///
    /// # Errors
    ///
    /// If the socket fails or the close frame was already sent.
    pub fn send_text(&self, text: &str) -> io::Result<()> {
        self.send(OPCODE_TEXT, text.as_bytes())
    }

    /// Sends a binary message.
    ///
    /// # Errors
    ///
    /// If the socket fails or the close frame was already sent.
    pub fn send_binary(&self, data: &[u8]) -> io::Result<()> {
        self.send(OPCODE_BINARY, data)
    }

    /// Sends a ping with up to 125 bytes of payload.
    ///
    /// # Errors
    ///
    /// If the payload is longer than 125 bytes or the socket fails.
    pub fn send_ping(&self, payload: &[u8]) -> io::Result<()> {
        if payload.len() > CONTROL_PAYLOAD_BYTES_MAX {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "ping payload over 125 bytes",
            ));
        }
        self.send(OPCODE_PING, payload)
    }

    /// Starts the closing handshake with `code` and a reason (cut to fit
    /// the 123 bytes a close frame allows).
    ///
    /// # Errors
    ///
    /// If the socket fails or a close frame was already sent.
    pub fn close(&self, code: u16, reason: &str) -> io::Result<()> {
        let mut payload = Vec::with_capacity(CONTROL_PAYLOAD_BYTES_MAX);
        payload.extend_from_slice(&code.to_be_bytes());
        let mut cut = reason.len().min(CONTROL_PAYLOAD_BYTES_MAX - 2);
        while !reason.is_char_boundary(cut) {
            cut -= 1;
        }
        payload.extend_from_slice(&reason.as_bytes()[..cut]);
        self.send(OPCODE_CLOSE, &payload)
    }

    fn close_sent(&self) -> bool {
        self.writer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .close_sent
    }
}

/// A frame as read from the client, unmasked.
struct Frame {
    fin: bool,
    opcode: u8,
    payload: Vec<u8>,
}

/// An upgraded connection. Receive with [`WebSocket::recv`]; send with the
/// methods of [`WebSocketSender`] (available directly through `Deref`).
/// Dropping it sends a normal close if none was sent and closes the socket.
pub struct WebSocket {
    reader: TcpStream,
    sender: WebSocketSender,
    input: Vec<u8>,
    start: usize,
    limits: Limits,
    protocol: Option<String>,
    /// Fragmented message in progress: opcode, data so far, frame count.
    partial: Option<(u8, Vec<u8>, usize)>,
    finished: bool,
}

impl fmt::Debug for WebSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebSocket")
            .field("protocol", &self.protocol)
            .field("finished", &self.finished)
            .finish_non_exhaustive()
    }
}

impl std::ops::Deref for WebSocket {
    type Target = WebSocketSender;

    fn deref(&self) -> &WebSocketSender {
        &self.sender
    }
}

impl WebSocket {
    /// Wraps an upgraded socket. `buffered` holds bytes the client sent
    /// right after its handshake.
    pub(crate) fn new(
        stream: TcpStream,
        buffered: Vec<u8>,
        limits: Limits,
        idle: Option<Duration>,
        protocol: Option<String>,
    ) -> io::Result<Self> {
        stream.set_read_timeout(idle)?;
        let writer = stream.try_clone()?;
        Ok(Self {
            reader: stream,
            sender: WebSocketSender {
                writer: Arc::new(Mutex::new(Writer {
                    stream: writer,
                    close_sent: false,
                })),
            },
            input: buffered,
            start: 0,
            limits,
            protocol,
            partial: None,
            finished: false,
        })
    }

    /// The subprotocol selected during the handshake.
    #[must_use]
    pub fn protocol(&self) -> Option<&str> {
        self.protocol.as_deref()
    }

    /// A cloneable sending handle.
    #[must_use]
    pub fn sender(&self) -> WebSocketSender {
        self.sender.clone()
    }

    /// Receives the next message, answering pings and the closing handshake
    /// automatically.
    ///
    /// # Errors
    ///
    /// See [`WebSocketError`]. After any error other than
    /// [`WebSocketError::Timeout`], the session is closed.
    pub fn recv(&mut self) -> Result<Message, WebSocketError> {
        if self.finished {
            return Err(WebSocketError::Closed);
        }
        // Data frames either finish a message or add a fragment; control
        // frames return at once. So the fragment limit bounds the passes.
        for _ in 0..=self.limits.websocket_fragment_count_max {
            let frame = match self.read_frame() {
                Ok(frame) => frame,
                Err(error) => return Err(self.fail(error)),
            };
            match self.on_frame(frame) {
                Ok(Some(message)) => return Ok(message),
                Ok(None) => {}
                Err(error) => return Err(self.fail(error)),
            }
        }
        Err(self.fail(WebSocketError::TooLarge))
    }

    /// Closes the session after an error, with the matching close code.
    fn fail(&mut self, error: WebSocketError) -> WebSocketError {
        let code = match &error {
            WebSocketError::Timeout => return error,
            WebSocketError::Protocol("text is not UTF-8") => Some(close_code::INVALID_PAYLOAD),
            WebSocketError::Protocol(_) => Some(close_code::PROTOCOL_ERROR),
            WebSocketError::TooLarge => Some(close_code::MESSAGE_TOO_BIG),
            WebSocketError::Closed | WebSocketError::Io(_) => None,
        };
        if let Some(code) = code
            && !self.sender.close_sent()
        {
            let _ = self.sender.close(code, "");
        }
        self.finished = true;
        let _ = self.reader.shutdown(Shutdown::Both);
        error
    }

    fn on_frame(&mut self, frame: Frame) -> Result<Option<Message>, WebSocketError> {
        match frame.opcode {
            OPCODE_PING => {
                // A failed pong surfaces on the next read or send.
                let _ = self.sender.send(OPCODE_PONG, &frame.payload);
                Ok(Some(Message::Ping(frame.payload)))
            }
            OPCODE_PONG => Ok(Some(Message::Pong(frame.payload))),
            OPCODE_CLOSE => self.on_close(&frame.payload).map(Some),
            OPCODE_TEXT | OPCODE_BINARY => {
                if self.partial.is_some() {
                    return Err(WebSocketError::Protocol(
                        "new message inside a fragmented one",
                    ));
                }
                if frame.fin {
                    return finish_message(frame.opcode, frame.payload).map(Some);
                }
                self.partial = Some((frame.opcode, frame.payload, 1));
                Ok(None)
            }
            OPCODE_CONTINUATION => {
                let Some((opcode, mut data, count)) = self.partial.take() else {
                    return Err(WebSocketError::Protocol("continuation without a message"));
                };
                if data.len() + frame.payload.len() > self.limits.websocket_message_bytes_max {
                    return Err(WebSocketError::TooLarge);
                }
                if count + 1 > self.limits.websocket_fragment_count_max {
                    return Err(WebSocketError::TooLarge);
                }
                data.extend_from_slice(&frame.payload);
                if frame.fin {
                    return finish_message(opcode, data).map(Some);
                }
                self.partial = Some((opcode, data, count + 1));
                Ok(None)
            }
            _ => Err(WebSocketError::Protocol("unknown opcode")),
        }
    }

    fn on_close(&mut self, payload: &[u8]) -> Result<Message, WebSocketError> {
        let parsed = match payload {
            [] => None,
            [_] => return Err(WebSocketError::Protocol("close payload of one byte")),
            [high, low, reason @ ..] => {
                let code = u16::from_be_bytes([*high, *low]);
                if !valid_close_code(code) {
                    return Err(WebSocketError::Protocol("invalid close code"));
                }
                let Ok(reason) = std::str::from_utf8(reason) else {
                    return Err(WebSocketError::Protocol("text is not UTF-8"));
                };
                Some((code, reason.to_owned()))
            }
        };
        if !self.sender.close_sent() {
            let code = parsed
                .as_ref()
                .map_or(close_code::NORMAL, |(code, _)| *code);
            let _ = self.sender.close(code, "");
        }
        self.finished = true;
        let _ = self.reader.shutdown(Shutdown::Read);
        Ok(Message::Close(parsed))
    }

    /// Makes `count` bytes available at `input[start..]`.
    fn need(&mut self, count: usize) -> Result<(), WebSocketError> {
        let available = self.input.len() - self.start;
        if available >= count {
            return Ok(());
        }
        if self.start > 0 {
            self.input.drain(..self.start);
            self.start = 0;
        }
        let missing = count - self.input.len();
        let old_length = self.input.len();
        self.input.resize(count, 0);
        let mut filled = old_length;
        // Each pass reads at least one byte or returns.
        for _ in 0..missing {
            if filled == count {
                break;
            }
            match self.reader.read(&mut self.input[filled..]) {
                Ok(0) => {
                    self.input.truncate(filled);
                    return Err(WebSocketError::Closed);
                }
                Ok(read) => filled += read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => {
                    self.input.truncate(filled);
                    let timed_out = matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    );
                    return Err(if timed_out && filled == 0 {
                        WebSocketError::Timeout
                    } else if timed_out {
                        WebSocketError::Protocol("frame stalled")
                    } else {
                        WebSocketError::Io(error)
                    });
                }
            }
        }
        debug_assert_eq!(filled, count);
        Ok(())
    }

    fn take(&mut self, count: usize) -> Result<&[u8], WebSocketError> {
        self.need(count)?;
        let at = self.start;
        self.start += count;
        Ok(&self.input[at..at + count])
    }

    fn read_frame(&mut self) -> Result<Frame, WebSocketError> {
        let &[first, second] = self.take(2)? else {
            return Err(WebSocketError::Protocol("frame header"));
        };
        // Once a frame has started, a timeout leaves it half read, so the
        // session cannot continue.
        self.read_frame_rest(first, second)
            .map_err(|error| match error {
                WebSocketError::Timeout => WebSocketError::Protocol("frame stalled"),
                other => other,
            })
    }

    fn read_frame_rest(&mut self, first: u8, second: u8) -> Result<Frame, WebSocketError> {
        let fin = first & 0x80 != 0;
        let opcode = first & 0x0F;
        if first & 0x70 != 0 {
            return Err(WebSocketError::Protocol("reserved bits set"));
        }
        if second & 0x80 == 0 {
            return Err(WebSocketError::Protocol("client frame not masked"));
        }
        let length = self.read_length(second & 0x7F)?;
        let is_control = opcode & 0x8 != 0;
        if is_control && (!fin || length > CONTROL_PAYLOAD_BYTES_MAX as u64) {
            return Err(WebSocketError::Protocol(
                "control frame fragmented or too long",
            ));
        }
        if length > self.limits.websocket_frame_bytes_max as u64 {
            return Err(WebSocketError::TooLarge);
        }
        let key_bytes = self.take(4)?;
        let key = [key_bytes[0], key_bytes[1], key_bytes[2], key_bytes[3]];
        let mut payload = self.take(length as usize)?.to_vec();
        apply_mask(&mut payload, key, 0);
        if self.start == self.input.len() {
            self.input.clear();
            self.start = 0;
        }
        Ok(Frame {
            fin,
            opcode,
            payload,
        })
    }

    /// Reads the extended payload length; RFC 6455 §5.2 requires the
    /// shortest encoding and a clear top bit.
    fn read_length(&mut self, short: u8) -> Result<u64, WebSocketError> {
        match short {
            126 => {
                let bytes = self.take(2)?;
                let length = u64::from(u16::from_be_bytes([bytes[0], bytes[1]]));
                if length < 126 {
                    return Err(WebSocketError::Protocol("non-minimal length"));
                }
                Ok(length)
            }
            127 => {
                let bytes = self.take(8)?;
                let mut array = [0_u8; 8];
                array.copy_from_slice(bytes);
                let length = u64::from_be_bytes(array);
                if length >> 63 != 0 || length <= 0xFFFF {
                    return Err(WebSocketError::Protocol("invalid 64-bit length"));
                }
                Ok(length)
            }
            _ => Ok(u64::from(short)),
        }
    }
}

impl Drop for WebSocket {
    fn drop(&mut self) {
        if !self.sender.close_sent() {
            let _ = self.sender.close(close_code::NORMAL, "");
        }
        let _ = self.reader.shutdown(Shutdown::Both);
    }
}

fn finish_message(opcode: u8, data: Vec<u8>) -> Result<Message, WebSocketError> {
    if opcode == OPCODE_TEXT {
        String::from_utf8(data)
            .map(Message::Text)
            .map_err(|_| WebSocketError::Protocol("text is not UTF-8"))
    } else {
        Ok(Message::Binary(data))
    }
}

/// Close codes a peer may send (RFC 6455 §7.4).
fn valid_close_code(code: u16) -> bool {
    matches!(code, 1000..=1003 | 1007..=1014 | 3000..=4999)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6455_accept_example() {
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn masking_matches_bytewise_xor() {
        let key = [0x12, 0x34, 0x56, 0x78];
        for length in 0..40 {
            for offset in 0..4 {
                let original: Vec<u8> = (0..length as u8).collect();
                let mut fast = original.clone();
                apply_mask(&mut fast, key, offset);
                let slow: Vec<u8> = original
                    .iter()
                    .enumerate()
                    .map(|(i, b)| b ^ key[(i + offset) % 4])
                    .collect();
                assert_eq!(fast, slow);
            }
        }
    }

    #[test]
    fn header_lengths() {
        assert_eq!(frame_header(OPCODE_TEXT, true, 5).1, 2);
        assert_eq!(frame_header(OPCODE_TEXT, true, 126).1, 4);
        assert_eq!(frame_header(OPCODE_TEXT, true, 70_000).1, 10);
        assert_eq!(frame_header(OPCODE_BINARY, false, 0).0[0], 0x02);
    }

    #[test]
    fn close_codes() {
        assert!(valid_close_code(1000));
        assert!(valid_close_code(4999));
        assert!(!valid_close_code(1005));
        assert!(!valid_close_code(1006));
        assert!(!valid_close_code(999));
        assert!(!valid_close_code(5000));
    }
}
