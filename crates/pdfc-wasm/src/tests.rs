//! Requests as JavaScript writes them, answered without the C interface.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pdfc_build::Builder;

use crate::failure::Failure;
use crate::wire::{Reader, Writer};
use crate::{STATUS_INVALID, STATUS_LIMIT, STATUS_PASSWORD, forms, pages, security};

type Job = fn(&[u8]) -> Result<Vec<u8>, Failure>;

fn sample(count: usize) -> Vec<u8> {
    let mut builder = Builder::new();
    for _ in 0..count {
        builder.add_page(200.0, 100.0).unwrap();
    }
    builder.save().unwrap()
}

/// A request with the fields that `write` adds before the PDF.
fn request(pdf: &[u8], write: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut writer = Writer::default();
    write(&mut writer);
    writer.raw(pdf);
    writer.finish()
}

fn page_count(pdf: &[u8]) -> u32 {
    let info = pages::info(pdf).unwrap();
    let mut info = Reader::new(&info);
    assert!(!info.flag().unwrap() && !info.flag().unwrap());
    info.u32().unwrap()
}

#[test]
fn pages_are_cut_and_joined() {
    let pdf = sample(5);
    assert_eq!(page_count(&pdf), 5);
    let parts = pages::split(&request(&pdf, |w| {
        w.u8(0);
        w.count(2).unwrap();
    }))
    .unwrap();
    let parts = Reader::new(&parts)
        .list(9, |r| Ok(r.bytes()?.to_vec()))
        .unwrap();
    assert_eq!(
        parts.iter().map(|p| page_count(p)).collect::<Vec<_>>(),
        [2, 2, 1]
    );
    let joined = pages::merge(&request(&[], |w| {
        w.u8(0);
        w.count(parts.len()).unwrap();
        for part in &parts {
            w.bytes(part).unwrap();
        }
    }))
    .unwrap();
    assert_eq!(page_count(&joined), 5);
}

#[test]
fn parts_of_a_split_have_a_limit_together() {
    // 2^20 pages and one more, from ranges that name one page of 1,024 again.
    let pdf = sample(1_024);
    let split = |ranges: usize, last: &str| {
        pages::split(&request(&pdf, |w| {
            w.u8(0);
            w.count(0).unwrap();
            w.count(ranges + 1).unwrap();
            for _ in 0..ranges {
                w.bytes(b"1-end").unwrap();
            }
            w.bytes(last.as_bytes()).unwrap();
        }))
    };
    assert_eq!(split(1_024, "1").unwrap_err().status(), STATUS_LIMIT);
    assert!(split(1, "1").is_ok());
}

#[test]
fn passwords_open_and_wrong_ones_do_not() {
    let pdf = sample(1);
    let encrypt = |seed: usize, user: &str| {
        security::encrypt(&request(&pdf, |w| {
            w.u8(0);
            w.bytes(&vec![7; seed]).unwrap();
            w.bytes(user.as_bytes()).unwrap();
            w.bytes(b"").unwrap();
            w.count(127).unwrap();
        }))
    };
    let decrypt = |pdf: &[u8], password: &str| {
        security::decrypt(&request(pdf, |w| w.bytes(password.as_bytes()).unwrap()))
    };
    // The module must never make up for a missing seed.
    assert_eq!(encrypt(31, "a").unwrap_err().status(), STATUS_INVALID);
    assert_eq!(encrypt(32, "").unwrap_err().status(), STATUS_INVALID);
    let locked = encrypt(32, "a").unwrap();
    assert_eq!(pages::info(&locked).unwrap_err().status(), STATUS_PASSWORD);
    assert_eq!(decrypt(&locked, "b").unwrap_err().status(), STATUS_PASSWORD);
    assert_eq!(page_count(&decrypt(&locked, "a").unwrap()), 1);
    assert_eq!(decrypt(&pdf, "").unwrap(), pdf);
    let long = "x".repeat(pdfc_ops::doc::PASSWORD_BYTES_MAX + 1);
    assert_eq!(decrypt(&locked, &long).unwrap_err().status(), STATUS_LIMIT);
}

#[test]
fn no_request_makes_a_job_panic() {
    let jobs: &[Job] = &[
        pages::info,
        pages::size,
        pages::merge,
        pages::split,
        pages::extract,
        pages::rotate,
        pages::crop,
        pages::scale,
        forms::fields,
        forms::fill,
        security::encrypt,
        security::decrypt,
        #[cfg(feature = "text")]
        crate::text::extract,
        #[cfg(feature = "compress")]
        crate::compress::compress,
        #[cfg(feature = "render")]
        crate::render::open,
        #[cfg(feature = "render")]
        crate::render::draw,
        #[cfg(feature = "sign")]
        crate::sign::prepare,
        #[cfg(feature = "sign")]
        crate::sign::finish,
    ];
    let pdf = sample(1);
    for job in jobs {
        // Cut short anywhere, and with every byte as the first fields.
        for length in 0..80 {
            for byte in [0, 1, 2, 3, 0x7f, 0xff] {
                let _ = job(&vec![byte; length]);
                let _ = job(&[&vec![byte; length], pdf.as_slice()].concat());
            }
        }
    }
}
