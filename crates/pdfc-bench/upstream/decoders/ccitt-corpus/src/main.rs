//! Port of fax's own corpus benchmark (`benches/unified_corpus.rs` on the
//! `bench/unified-corpus` branch, commit a3afbbc) to the released APIs.
//!
//! Upstream times fax's unreleased `unified` decoder. Here the same streams
//! (every `errors/*_0-w<width>.raw` Group 4 strip and every `files/*.fax`,
//! dimensions from `reference-hashes.tsv`) go through fax 0.3.0
//! `decode_g4`, hayro-ccitt 0.6.0 and pdfc-ccitt, all producing packed rows
//! with black = 1, which is what a PDF consumer pays for.
//!
//! Two timing modes:
//! * `upstream`: upstream's rule, each decoder on its own, best of five
//!   samples of at least 5 ms per stream.
//! * `interleaved` (default): the three decoders alternate sample by sample
//!   for `ROUNDS` rounds with 1.5 ms samples, best per stream. Steadier on a
//!   shared machine.
//!
//! Usage: `cargo run --release -- <test-files dir> [upstream|interleaved] [rounds]`
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct Fixture {
    name: String,
    width: u32,
    height: u32,
    /// Rows actually coded before the end-of-block marker.
    coded: u32,
    data: Vec<u8>,
}

fn dimensions(root: &Path) -> Vec<(String, String, u32, u32)> {
    let text = std::fs::read_to_string(root.join("reference-hashes.tsv")).expect("hashes");
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            assert_eq!(f.len(), 5);
            (
                f[1].to_string(),
                f[0].to_string(),
                f[2].parse().unwrap(),
                f[3].parse().unwrap(),
            )
        })
        .collect()
}

fn sorted(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("corpus dir")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == ext))
        .collect();
    v.sort();
    v
}

fn corpus(root: &Path) -> Vec<Fixture> {
    let dims = dimensions(root);
    let find = |dir: &str, id: &str| {
        dims.iter()
            .find(|(d, i, _, _)| d == dir && i == id)
            .map(|(_, _, w, h)| (*w, *h))
    };
    let mut out = Vec::new();
    for (dir, ext) in [("errors", "raw"), ("files", "fax")] {
        for path in sorted(&root.join(dir), ext) {
            let stem = path.file_stem().unwrap().to_string_lossy().to_string();
            let id = if dir == "errors" {
                stem.split('_').next().unwrap().to_string()
            } else {
                stem.clone()
            };
            if let Some((width, height)) = find(dir, &id) {
                let data = std::fs::read(&path).unwrap();
                let mut coded = 0;
                fax::decoder::decode_g4(data.iter().copied(), width, None, |_| coded += 1);
                out.push(Fixture {
                    name: format!("{dir}/{stem}"),
                    width,
                    height,
                    coded: coded.min(height),
                    data,
                });
            }
        }
    }
    out
}

/// Packs a row of color changes (starting from white) into MSB-first bytes,
/// black = 1. Same as `pack_transitions` in pdfc-bench's engines benchmark.
fn pack(out: &mut Vec<u8>, changes: &[u32], width: u32) {
    let row_bytes = width.div_ceil(8) as usize;
    let base = out.len();
    out.resize(base + row_bytes, 0);
    let row = &mut out[base..];
    for span in changes.chunks(2) {
        let start = span[0].min(width) as usize;
        let end = span.get(1).copied().unwrap_or(width).min(width) as usize;
        if start >= end {
            continue;
        }
        let (first, last) = (start / 8, (end - 1) / 8);
        let (l, r) = (0xffu8 >> (start % 8), 0xffu8 << (7 - (end - 1) % 8));
        if first == last {
            row[first] |= l & r;
        } else {
            row[first] |= l;
            row[first + 1..last].fill(0xff);
            row[last] |= r;
        }
    }
}

fn fax_decode(f: &Fixture) -> Vec<u8> {
    let mut out = Vec::with_capacity(f.width.div_ceil(8) as usize * f.coded as usize);
    fax::decoder::decode_g4(
        black_box(&f.data).iter().copied(),
        f.width,
        Some(f.coded),
        |c| {
            pack(&mut out, c, f.width);
        },
    )
    .expect("fax");
    out
}

struct Packed {
    bytes: Vec<u8>,
    width: u32,
}

impl hayro_ccitt::Decoder for Packed {
    fn push_row(&mut self, changes: &[u32]) {
        pack(&mut self.bytes, changes, self.width);
    }
}

fn hayro_decode(f: &Fixture) -> Vec<u8> {
    let settings = hayro_ccitt::DecodeSettings {
        columns: f.width,
        rows: f.coded,
        encoding: hayro_ccitt::EncodingMode::Group4,
        end_of_line: false,
        end_of_block: true,
        rows_are_byte_aligned: false,
        strict: false,
        cancel: None,
    };
    let mut out = Packed {
        bytes: Vec::with_capacity(f.width.div_ceil(8) as usize * f.coded as usize),
        width: f.width,
    };
    hayro_ccitt::decode(black_box(&f.data), &mut out, &settings).expect("hayro-ccitt");
    out.bytes
}

fn params(f: &Fixture, rows: u32) -> pdfc_ccitt::Params {
    pdfc_ccitt::Params {
        columns: f.width,
        rows,
        k: -1,
        end_of_block: true,
        black_is_1: true,
        ..Default::default()
    }
}

fn ours_decode(f: &Fixture) -> Vec<u8> {
    let budget = f.width.div_ceil(8) as usize * f.coded as usize;
    pdfc_ccitt::decode(
        black_box(&f.data),
        f.width,
        f.coded,
        params(f, f.coded),
        budget,
    )
    .expect("pdfc-ccitt")
}

type Decode = fn(&Fixture) -> Vec<u8>;
const DECODERS: [(&str, Decode); 3] = [
    ("pdfc-ccitt", ours_decode),
    ("fax", fax_decode),
    ("hayro-ccitt", hayro_decode),
];

/// Average time per decode over a sample of at least `min`.
fn sample(f: &Fixture, decode: Decode, min: Duration) -> f64 {
    let start = Instant::now();
    let mut runs = 0u32;
    loop {
        black_box(decode(f));
        runs += 1;
        let elapsed = start.elapsed();
        if elapsed >= min {
            return elapsed.as_secs_f64() / f64::from(runs);
        }
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let root = PathBuf::from(
        args.next()
            .expect("usage: ccitt-corpus <test-files dir> [upstream|interleaved] [rounds]"),
    );
    let mode = args.next().unwrap_or_else(|| "interleaved".into());
    let rounds: usize = args.next().map_or(20, |r| r.parse().expect("rounds"));
    let fixtures = corpus(&root);
    let mut input_bytes = 0;
    let mut rows = 0;
    for f in &fixtures {
        input_bytes += f.data.len();
        rows += u64::from(f.coded);
        let expected = fax_decode(f);
        assert!(
            ours_decode(f) == expected,
            "{}: pdfc-ccitt differs from fax",
            f.name
        );
        assert!(
            hayro_decode(f) == expected,
            "{}: hayro-ccitt differs from fax",
            f.name
        );
    }
    let short: Vec<&str> = fixtures
        .iter()
        .filter(|f| f.coded < f.height)
        .map(|f| f.name.as_str())
        .collect();
    println!(
        "{} streams, {:.1} KiB, {} coded rows; all three decoders give identical packed rows",
        fixtures.len(),
        input_bytes as f64 / 1024.0,
        rows
    );
    // Our decoder rejects a stream whose end-of-block marker comes before
    // the declared height; fax pads such streams with white rows.
    let rejected = fixtures
        .iter()
        .filter(|f| f.coded < f.height)
        .filter(|f| {
            let budget = f.width.div_ceil(8) as usize * f.height as usize;
            pdfc_ccitt::decode(&f.data, f.width, f.height, params(f, f.height), budget).is_err()
        })
        .count();
    println!(
        "{} streams end before their declared height ({}); pdfc-ccitt rejects {} of them at the declared height, so all decoders get the coded row count",
        short.len(),
        short.join(", "),
        rejected
    );
    let (samples, min) = if mode == "upstream" {
        (5, Duration::from_millis(5))
    } else {
        (rounds, Duration::from_micros(1500))
    };
    println!("mode {mode}: best of {samples} samples of at least {min:?} per stream and decoder");
    let mut totals = [0.0f64; 3];
    let mut below = 0;
    let mut lowest = (f64::MAX, String::new());
    println!(
        "{:28} {:>11} {:>11} {:>11} {:>8} {:>8}",
        "stream", "pdfc us", "fax us", "hayro us", "vs fax", "vs hayro"
    );
    for f in &fixtures {
        let mut best = [f64::MAX; 3];
        if mode == "upstream" {
            for (i, (_, decode)) in DECODERS.iter().enumerate() {
                for _ in 0..samples {
                    best[i] = best[i].min(sample(f, *decode, min));
                }
            }
        } else {
            for round in 0..samples {
                for k in 0..DECODERS.len() {
                    let i = (k + round) % DECODERS.len();
                    best[i] = best[i].min(sample(f, DECODERS[i].1, min));
                }
            }
        }
        for i in 0..3 {
            totals[i] += best[i];
        }
        let ratio = best[1] / best[0];
        if ratio < 1.5 {
            below += 1;
        }
        if ratio < lowest.0 {
            lowest = (ratio, f.name.clone());
        }
        println!(
            "{:28} {:11.2} {:11.2} {:11.2} {:7.2}x {:7.2}x",
            f.name,
            best[0] * 1e6,
            best[1] * 1e6,
            best[2] * 1e6,
            ratio,
            best[2] / best[0]
        );
    }
    println!(
        "{:28} {:11.1} {:11.1} {:11.1} {:7.2}x {:7.2}x",
        "TOTAL",
        totals[0] * 1e6,
        totals[1] * 1e6,
        totals[2] * 1e6,
        totals[1] / totals[0],
        totals[2] / totals[0]
    );
    println!(
        "streams below 1.5x vs fax: {below}; lowest {:.2}x ({})",
        lowest.0, lowest.1
    );
}
