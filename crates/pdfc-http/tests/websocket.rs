//! WebSocket upgrades and framing against a hand-written client.
#![allow(missing_docs, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::thread;
use std::time::Duration;

use common::exchange;
use pdfc_http::{
    Limits, Message, Request, Router, Server, ServerConfig, WebSocket, WebSocketOptions,
    accept_key, close_code,
};

fn echo(_: &Request, mut socket: WebSocket) {
    for _ in 0..1000 {
        match socket.recv() {
            Ok(Message::Text(text)) => socket.send_text(&text).unwrap(),
            Ok(Message::Binary(data)) => socket.send_binary(&data).unwrap(),
            Ok(Message::Ping(_) | Message::Pong(_)) => {}
            Ok(Message::Close(_)) | Err(_) => return,
        }
    }
}

fn start() -> Server {
    let mut router = Router::new();
    router.websocket("/echo", echo);
    router.websocket_with(
        "/chat",
        WebSocketOptions {
            protocols: vec!["v2.chat".to_owned(), "v1.chat".to_owned()],
        },
        |_: &Request, socket: WebSocket| {
            let protocol = socket.protocol().unwrap_or("none").to_owned();
            socket.send_text(&protocol).unwrap();
            let sender = socket.sender();
            let pusher = thread::spawn(move || {
                for index in 0..3 {
                    sender.send_text(&format!("push {index}")).unwrap();
                }
            });
            pusher.join().unwrap();
            socket.close(close_code::NORMAL, "bye").unwrap();
        },
    );
    let config = ServerConfig {
        limits: Limits {
            websocket_frame_bytes_max: 4096,
            websocket_message_bytes_max: 8192,
            ..Limits::default()
        },
        ..ServerConfig::default()
    };
    Server::bind_loopback(0, config, router).unwrap()
}

const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

fn handshake(address: SocketAddr, path: &str, extra: &str) -> (TcpStream, Vec<(String, String)>) {
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    stream
        .write_all(
            format!(
                "GET {path} HTTP/1.1\r\nHost: t\r\nUpgrade: websocket\r\nConnection: keep-alive, Upgrade\r\n\
                 Sec-WebSocket-Key: {KEY}\r\nSec-WebSocket-Version: 13\r\n{extra}\r\n"
            )
            .as_bytes(),
        )
        .unwrap();
    // Read the head byte by byte so that no frame bytes are consumed.
    let mut head = Vec::new();
    let mut byte = [0_u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).unwrap();
        head.push(byte[0]);
    }
    let text = String::from_utf8(head).unwrap();
    assert!(text.starts_with("HTTP/1.1 101 "), "{text}");
    let headers = text
        .lines()
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .map(|(n, v)| (n.trim().to_owned(), v.trim().to_owned()))
        .collect();
    (stream, headers)
}

fn masked_frame(first_byte: u8, payload: &[u8]) -> Vec<u8> {
    let key = [0xA1, 0xB2, 0xC3, 0xD4];
    let mut frame = vec![first_byte];
    if payload.len() < 126 {
        frame.push(0x80 | payload.len() as u8);
    } else if payload.len() <= 0xFFFF {
        frame.push(0x80 | 0x7E);
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        frame.push(0x80 | 127);
        frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    frame.extend_from_slice(&key);
    frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ key[i % 4]));
    frame
}

/// Reads one server frame: (first byte, payload).
fn read_frame(stream: &mut TcpStream) -> (u8, Vec<u8>) {
    let mut header = [0_u8; 2];
    stream.read_exact(&mut header).unwrap();
    assert_eq!(header[1] & 0x80, 0, "server frames are not masked");
    let length = match header[1] & 0x7F {
        126 => {
            let mut bytes = [0_u8; 2];
            stream.read_exact(&mut bytes).unwrap();
            u16::from_be_bytes(bytes) as usize
        }
        127 => {
            let mut bytes = [0_u8; 8];
            stream.read_exact(&mut bytes).unwrap();
            u64::from_be_bytes(bytes) as usize
        }
        short => short as usize,
    };
    let mut payload = vec![0; length];
    stream.read_exact(&mut payload).unwrap();
    (header[0], payload)
}

fn close_code_of(frame: &(u8, Vec<u8>)) -> u16 {
    assert_eq!(frame.0, 0x88);
    u16::from_be_bytes([frame.1[0], frame.1[1]])
}

#[test]
fn handshake_and_echo() {
    let server = start();
    let (mut stream, headers) = handshake(server.local_addr(), "/echo", "");
    let accept = headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("sec-websocket-accept"));
    assert_eq!(
        accept.map(|(_, v)| v.as_str()),
        Some(accept_key(KEY).as_str())
    );
    assert_eq!(accept_key(KEY), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");

    stream.write_all(&masked_frame(0x81, b"hello")).unwrap();
    assert_eq!(read_frame(&mut stream), (0x81, b"hello".to_vec()));
    let binary: Vec<u8> = (0..3000_u32).map(|i| i as u8).collect();
    stream.write_all(&masked_frame(0x82, &binary)).unwrap();
    assert_eq!(read_frame(&mut stream), (0x82, binary));

    // Fragmented text with a ping in the middle.
    let mut fragments = masked_frame(0x01, b"frag");
    fragments.extend(masked_frame(0x89, b"are you there"));
    fragments.extend(masked_frame(0x00, b"men"));
    fragments.extend(masked_frame(0x80, b"ted"));
    stream.write_all(&fragments).unwrap();
    assert_eq!(read_frame(&mut stream), (0x8A, b"are you there".to_vec()));
    assert_eq!(read_frame(&mut stream), (0x81, b"fragmented".to_vec()));

    // Closing handshake: the server echoes the code.
    let mut close = 1000_u16.to_be_bytes().to_vec();
    close.extend_from_slice(b"done");
    stream.write_all(&masked_frame(0x88, &close)).unwrap();
    assert_eq!(close_code_of(&read_frame(&mut stream)), 1000);
    let mut rest = Vec::new();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    assert_eq!(stream.read_to_end(&mut rest).unwrap_or(0), 0);
}

#[test]
fn frames_sent_with_the_handshake_are_kept() {
    let server = start();
    let mut stream = TcpStream::connect(server.local_addr()).unwrap();
    let mut bytes = format!(
        "GET /echo HTTP/1.1\r\nHost: t\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: {KEY}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    )
    .into_bytes();
    bytes.extend(masked_frame(0x81, b"early"));
    stream.write_all(&bytes).unwrap();
    let mut head = Vec::new();
    let mut byte = [0_u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).unwrap();
        head.push(byte[0]);
    }
    assert!(head.starts_with(b"HTTP/1.1 101"));
    assert_eq!(read_frame(&mut stream), (0x81, b"early".to_vec()));
}

#[test]
fn protocol_violations_close_with_the_right_code() {
    let server = start();
    let address = server.local_addr();
    let cases: Vec<(Vec<u8>, u16)> = vec![
        // Unmasked client frame.
        (vec![0x81, 0x02, b'h', b'i'], 1002),
        // Reserved bits.
        (masked_frame(0xC1, b"x"), 1002),
        // Unknown opcode.
        (masked_frame(0x83, b"x"), 1002),
        // Fragmented control frame.
        (masked_frame(0x09, b"x"), 1002),
        // Continuation without a message.
        (masked_frame(0x80, b"x"), 1002),
        // Invalid UTF-8 text.
        (masked_frame(0x81, &[0xff, 0xfe]), 1007),
        // Frame over the 4096-byte limit.
        (masked_frame(0x82, &[0; 5000]), 1009),
        // Message over the 8192-byte limit in fragments.
        (
            [
                masked_frame(0x02, &[0; 4000]),
                masked_frame(0x00, &[0; 4000]),
                masked_frame(0x80, &[0; 4000]),
            ]
            .concat(),
            1009,
        ),
        // Close with an invalid code.
        (masked_frame(0x88, &1005_u16.to_be_bytes()), 1002),
        // Non-minimal length encoding.
        (
            [vec![0x81, 0x80 | 0x7E, 0, 5], vec![0; 4], vec![b'a'; 5]].concat(),
            1002,
        ),
    ];
    for (bytes, code) in cases {
        let (mut stream, _) = handshake(address, "/echo", "");
        stream.write_all(&bytes).unwrap();
        assert_eq!(
            close_code_of(&read_frame(&mut stream)),
            code,
            "{bytes:02x?}"
        );
    }
}

#[test]
fn bad_handshakes_are_refused() {
    let server = start();
    let address = server.local_addr();
    let plain = exchange(address, b"GET /echo HTTP/1.1\r\nHost: t\r\n\r\n").unwrap();
    assert_eq!(plain.status, 426);
    let old_version = exchange(
        address,
        b"GET /echo HTTP/1.1\r\nHost: t\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 8\r\n\r\n",
    )
    .unwrap();
    assert_eq!(old_version.status, 426);
    assert_eq!(old_version.header("sec-websocket-version"), Some("13"));
    for key in [
        "",
        "short",
        "dGhlIHNhbXBsZSBub25jZQ",
        "AAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    ] {
        let raw = format!(
            "GET /echo HTTP/1.1\r\nHost: t\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        assert_eq!(
            exchange(address, raw.as_bytes()).unwrap().status,
            400,
            "{key}"
        );
    }
}

#[test]
fn subprotocols_and_server_push() {
    let server = start();
    let (mut stream, headers) = handshake(
        server.local_addr(),
        "/chat",
        "Sec-WebSocket-Protocol: v1.chat, v2.chat\r\n",
    );
    let protocol = headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("sec-websocket-protocol"));
    assert_eq!(protocol.map(|(_, v)| v.as_str()), Some("v2.chat"));
    assert_eq!(read_frame(&mut stream).1, b"v2.chat");
    for index in 0..3 {
        assert_eq!(
            read_frame(&mut stream).1,
            format!("push {index}").into_bytes()
        );
    }
    let close = read_frame(&mut stream);
    assert_eq!(close_code_of(&close), 1000);
    assert_eq!(&close.1[2..], b"bye");

    let (mut stream, headers) = handshake(server.local_addr(), "/chat", "");
    assert!(
        !headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("sec-websocket-protocol"))
    );
    assert_eq!(read_frame(&mut stream).1, b"none");
}

#[test]
fn shutdown_closes_open_sessions() {
    let mut server = start();
    let (mut stream, _) = handshake(server.local_addr(), "/echo", "");
    stream.write_all(&masked_frame(0x81, b"hi")).unwrap();
    assert_eq!(read_frame(&mut stream).1, b"hi");
    let started = std::time::Instant::now();
    server.shutdown();
    assert!(started.elapsed() < Duration::from_secs(2));
}
