//! Substitute for hayro-jbig2's own benchmark, which was removed before
//! 0.5.0 (`hayro-jbig2/benches/decode.rs`, deleted in commit 24f49f5). That
//! benchmark timed one decode per file of the Power JBIG-2 suite, whose
//! download host refuses plain clients. Here the same timing rule runs on the
//! test streams that ship with hayro-jbig2 at the 0.5.0 commit (3edadef,
//! `hayro-jbig2/tests/streams/*.jbig2`).
//!
//! Each file's first page is turned into an embedded (PDF) stream plus
//! globals, since pdfc-jbig2 takes embedded streams. Both decoders then work
//! from those bytes on every call: hayro-jbig2 parses globals and page and
//! decodes to its bitmap, pdfc-jbig2 decodes to packed PDF rows. Only files
//! that both decode, to the same pixels, are timed.
//!
//! Usage: `cargo run --release -- <hayro-jbig2/tests/streams> [rounds]`
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::hint::black_box;
use std::path::PathBuf;
use std::time::{Duration, Instant};

struct Embedded {
    name: String,
    page: Vec<u8>,
    globals: Vec<u8>,
    width: u32,
    height: u32,
}

fn be32(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(at..at + 4)?.try_into().ok()?))
}

/// Parses one segment header at `at`. Returns (header bytes, type, page,
/// data length).
fn header(d: &[u8], at: usize) -> Option<(usize, u8, u32, u32)> {
    let number = be32(d, at)?;
    let flags = *d.get(at + 4)?;
    let mut pos = at + 5;
    let first = *d.get(pos)?;
    let count = if first >> 5 == 7 {
        let n = be32(d, pos)? & 0x1fff_ffff;
        pos += 4 + (n as usize + 8) / 8;
        n
    } else {
        pos += 1;
        u32::from(first >> 5)
    };
    let id_size = if number <= 256 {
        1
    } else if number <= 65536 {
        2
    } else {
        4
    };
    pos += count as usize * id_size;
    let page = if flags & 0x40 != 0 {
        let p = be32(d, pos)?;
        pos += 4;
        p
    } else {
        let p = u32::from(*d.get(pos)?);
        pos += 1;
        p
    };
    let length = be32(d, pos)?;
    pos += 4;
    Some((pos - at, flags & 0x3f, page, length))
}

/// Splits a JBIG2 file into the embedded stream of page 1 and its globals.
fn embed(name: &str, d: &[u8]) -> Option<Embedded> {
    if !d.starts_with(b"\x97JB2\r\n\x1a\n") {
        return None;
    }
    let flags = *d.get(8)?;
    let sequential = flags & 1 != 0;
    let mut pos = if flags & 2 == 0 { 13 } else { 9 };
    // (header range, type, page, length)
    let mut segments = Vec::new();
    if sequential {
        while pos < d.len() {
            let (size, kind, page, length) = header(d, pos)?;
            if length == u32::MAX {
                return None; // unknown length: not handled here
            }
            let end = pos + size + length as usize;
            segments.push((d.get(pos..end)?.to_vec(), kind, page));
            pos = end;
            if kind == 51 {
                break;
            }
        }
    } else {
        let mut headers = Vec::new();
        loop {
            let (size, kind, page, length) = header(d, pos)?;
            headers.push((pos, size, kind, page, length));
            pos += size;
            if kind == 51 {
                break;
            }
        }
        for (start, size, kind, page, length) in headers {
            let mut seg = d.get(start..start + size)?.to_vec();
            seg.extend(d.get(pos..pos + length as usize)?);
            pos += length as usize;
            segments.push((seg, kind, page));
        }
    }
    let mut page = Vec::new();
    let mut globals = Vec::new();
    let (mut width, mut height) = (0, 0);
    for (seg, kind, number) in &segments {
        match (*kind, *number) {
            (51, _) => {}
            (_, 0) => globals.extend(seg),
            (48, 1) => {
                let body = seg.len() - 19;
                width = be32(seg, body)?;
                height = be32(seg, body + 4)?;
                page.extend(seg);
            }
            (_, 1) => page.extend(seg),
            _ => {}
        }
    }
    (width > 0 && height > 0 && height != u32::MAX).then(|| Embedded {
        name: name.to_string(),
        page,
        globals,
        width,
        height,
    })
}

/// hayro-jbig2's bitmap as PDF rows, as in pdfc-bench's engines benchmark.
fn pdf_rows(bitmap: &hayro_jbig2::PageBitmap) -> Vec<u8> {
    let width = bitmap.width();
    let row_bytes = width.div_ceil(8) as usize;
    let rem = width % 8;
    let tail = if rem == 0 { 0xff } else { 0xffu8 << (8 - rem) };
    let mut out = Vec::with_capacity(row_bytes * bitmap.height() as usize);
    for row in bitmap.rows() {
        let start = out.len();
        for &word in row {
            let take = (start + row_bytes - out.len()).min(4);
            out.extend_from_slice(&(!word).to_be_bytes()[..take]);
        }
        if rem != 0 {
            *out.last_mut().unwrap() &= tail;
        }
    }
    out
}

fn hayro(e: &Embedded) -> Result<hayro_jbig2::PageBitmap, String> {
    let settings = hayro_jbig2::DecodeSettings::default();
    let globals = if e.globals.is_empty() {
        None
    } else {
        Some(
            hayro_jbig2::Globals::new(black_box(&e.globals), &settings)
                .map_err(|e| format!("{e:?}"))?,
        )
    };
    let page = hayro_jbig2::Page::new_embedded(black_box(&e.page), globals.as_ref(), &settings)
        .map_err(|e| format!("{e:?}"))?;
    page.decode().map_err(|e| format!("{e:?}"))
}

const BUDGET: usize = 256 << 20;

fn ours(e: &Embedded) -> Result<Vec<u8>, pdfc_jbig2::Error> {
    pdfc_jbig2::decode(
        black_box(&e.page),
        black_box(&e.globals),
        e.width,
        e.height,
        BUDGET,
    )
    .map(|i| i.samples)
}

fn best(rounds: usize, mut f: impl FnMut()) -> f64 {
    // Samples of at least 2 ms; the best per-call average is kept.
    let mut best = f64::MAX;
    for _ in 0..rounds {
        let start = Instant::now();
        let mut runs = 0u32;
        while start.elapsed() < Duration::from_millis(2) {
            f();
            runs += 1;
        }
        best = best.min(start.elapsed().as_secs_f64() / f64::from(runs));
    }
    best
}

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = PathBuf::from(
        args.next()
            .expect("usage: jbig2-streams <tests/streams dir> [rounds]"),
    );
    let rounds: usize = args.next().map_or(10, |r| r.parse().unwrap());
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "jbig2" || e == "jb2"))
        .collect();
    paths.sort();
    let (mut total, mut unparsed, mut theirs_failed, mut ours_failed, mut differ) = (0, 0, 0, 0, 0);
    let mut why: std::collections::BTreeMap<String, u32> = Default::default();
    let mut timed = Vec::new();
    for path in &paths {
        total += 1;
        let name = path.file_stem().unwrap().to_string_lossy().to_string();
        let Some(e) = embed(&name, &std::fs::read(path).unwrap()) else {
            unparsed += 1;
            continue;
        };
        let Ok(reference) = hayro(&e) else {
            theirs_failed += 1;
            continue;
        };
        match ours(&e) {
            Err(err) => {
                ours_failed += 1;
                *why.entry(format!("{err:?}")).or_default() += 1;
                if !matches!(err, pdfc_jbig2::Error::Unsupported) {
                    println!("pdfc-jbig2 rejects {name}: {err:?}");
                }
            }
            Ok(samples) if samples != pdf_rows(&reference) => differ += 1,
            Ok(_) => timed.push(e),
        }
    }
    println!(
        "{total} files: {unparsed} not convertible to one embedded page, {theirs_failed} rejected by hayro-jbig2, \
         {ours_failed} rejected by pdfc-jbig2 {why:?}, {differ} decoded differently, {} timed",
        timed.len()
    );
    println!(
        "best of {rounds} interleaved samples of at least 2 ms; both sides decode from the embedded bytes on every call"
    );
    println!(
        "{:52} {:>10} {:>10} {:>8}",
        "stream", "pdfc us", "hayro us", "speedup"
    );
    let (mut sum_ours, mut sum_ref, mut below) = (0.0, 0.0, 0);
    let mut ratios = Vec::new();
    for e in &timed {
        let mut o = f64::MAX;
        let mut r = f64::MAX;
        for _ in 0..rounds {
            o = o.min(best(1, || {
                black_box(ours(e).unwrap());
            }));
            r = r.min(best(1, || {
                black_box(hayro(e).unwrap());
            }));
        }
        sum_ours += o;
        sum_ref += r;
        ratios.push(r / o);
        if r / o < 1.5 {
            below += 1;
        }
        println!(
            "{:52} {:10.2} {:10.2} {:7.2}x",
            e.name,
            o * 1e6,
            r * 1e6,
            r / o
        );
    }
    ratios.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let geo = (ratios.iter().map(|r| r.ln()).sum::<f64>() / ratios.len() as f64).exp();
    println!(
        "TOTAL {:.1} us vs {:.1} us: {:.2}x; geometric mean {:.2}x; median {:.2}x; {below} of {} below 1.5x",
        sum_ours * 1e6,
        sum_ref * 1e6,
        sum_ref / sum_ours,
        geo,
        ratios[ratios.len() / 2],
        ratios.len()
    );
}
