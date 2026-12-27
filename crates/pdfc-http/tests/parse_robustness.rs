//! The request-head parser on untrusted bytes: every prefix of a valid
//! request is "incomplete" (never an error, never a different request),
//! and random or mutated input never panics and never claims more bytes
//! than it was given.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use pdfc_http::{Limits, parse_request_head};

const REQUEST: &[u8] = b"GET /app/index.html?v=2&x=%20y HTTP/1.1\r\n\
Host: localhost:8080\r\n\
User-Agent: Mozilla/5.0 (X11; Linux x86_64)\r\n\
Accept: text/html,application/xhtml+xml;q=0.9,*/*;q=0.8\r\n\
Accept-Encoding: gzip, deflate, br\r\n\
Cookie: a=b; c=d\r\n\
Content-Length: 4\r\n\
\r\n\
body";

#[test]
fn every_prefix_is_incomplete_and_the_whole_parses() {
    let limits = Limits::default();
    let head_length = REQUEST.len() - 4;
    for end in 0..head_length {
        let result = parse_request_head(&REQUEST[..end], &limits);
        assert!(
            matches!(result, Ok(None)),
            "prefix of {end} bytes: {result:?}"
        );
    }
    let (head, consumed) = parse_request_head(REQUEST, &limits).unwrap().unwrap();
    assert_eq!(consumed, head_length);
    assert_eq!(head.path(), "/app/index.html");
    assert_eq!(head.content_length(), Some(4));
    assert_eq!(head.header_count(), 6);
}

#[test]
fn random_bytes_never_panic() {
    let limits = Limits::default();
    for seed in 1..2_000u64 {
        let length = usize::try_from(seed % 700).unwrap();
        let input = common::pseudo_random(seed, length);
        if let Ok(Some((_, consumed))) = parse_request_head(&input, &limits) {
            assert!(consumed <= input.len());
        }
    }
}

#[test]
fn mutated_requests_never_panic() {
    let limits = Limits::default();
    let noise = common::pseudo_random(0x5EED, 40_000);
    let interesting = [
        b'\r', b'\n', b':', b' ', b'\t', 0, 0x7F, 0xFF, b'%', b'/', b'?',
    ];
    for round in 0..10_000usize {
        let mut input = REQUEST.to_vec();
        let flips = 1 + round % 4;
        for flip in 0..flips {
            let at = usize::from(noise[(round * 4 + flip) % noise.len()]) * 7 % input.len();
            let pick = noise[(round * 4 + flip + 1) % noise.len()];
            input[at] = if pick < 128 {
                interesting[usize::from(pick) % interesting.len()]
            } else {
                pick
            };
        }
        let cut = input.len() - usize::from(noise[round % noise.len()]) % 16;
        if let Ok(Some((head, consumed))) = parse_request_head(&input[..cut], &limits) {
            assert!(consumed <= cut);
            assert!(head.path().starts_with('/') || head.path() == "*");
        }
    }
}

#[test]
fn tight_limits_hold_on_every_input_size() {
    let limits = Limits {
        request_line_bytes_max: 64,
        head_bytes_max: 128,
        header_count_max: 3,
        chunk_line_bytes_max: 64,
        ..Limits::default()
    };
    let long_header = format!(
        "GET / HTTP/1.1\r\nHost: x\r\nX: {}\r\n\r\n",
        "v".repeat(400)
    );
    for end in 0..=long_header.len() {
        let result = parse_request_head(&long_header.as_bytes()[..end], &limits);
        match result {
            Ok(None) => assert!(end < 128 + 2, "{end} bytes buffered without an error"),
            Err(_) => {}
            Ok(Some(_)) => panic!("an over-limit head parsed at {end} bytes"),
        }
    }
}
