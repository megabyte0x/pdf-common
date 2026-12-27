//! Differential fuzzer for the decoder crates: every input goes through the
//! current crate and the copy at the base commit, and results must match
//! exactly (samples, error variant, repair count, consumed bits, work bytes).
//!
//! Inputs are mutations of real streams (the crates' test files, the
//! pdfc-bench fixtures and, if given, fax's corpus) with random parameters.
//!
//! Usage: `cargo run --release -- <ccitt|jbig2|jpx|all> <cases per target> [seed] [fax test-files dir]`
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }
    fn chance(&mut self, one_in: u64) -> bool {
        self.below(one_in) == 0
    }
}

/// A few random edits: bit flips, byte overwrites, insertions, deletions,
/// truncation, or nothing at all.
fn mutate(rng: &mut Rng, seed: &[u8]) -> Vec<u8> {
    let mut data = seed.to_vec();
    if rng.chance(8) {
        return data;
    }
    for _ in 0..1 + rng.below(4) {
        if data.is_empty() {
            data.push(rng.next() as u8);
            continue;
        }
        let at = rng.below(data.len() as u64) as usize;
        match rng.below(7) {
            0 | 1 => data[at] ^= 1 << rng.below(8),
            2 => data[at] = rng.next() as u8,
            3 => data.insert(at, [0, 0xff, rng.next() as u8][rng.below(3) as usize]),
            4 => {
                data.remove(at);
            }
            5 => data.truncate(at),
            _ => {
                let len = (1 + rng.below(16) as usize).min(data.len() - at);
                let from = rng.below((data.len() - len + 1) as u64) as usize;
                let chunk = data[from..from + len].to_vec();
                data[at..at + len].copy_from_slice(&chunk);
            }
        }
    }
    data
}

fn files(dir: &Path, exts: &[&str]) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out: Vec<(PathBuf, Vec<u8>)> = std::fs::read_dir(dir)
        .map(|d| {
            d.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|e| exts.iter().any(|x| e == *x)))
                .map(|p| {
                    let data = std::fs::read(&p).unwrap();
                    (p, data)
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

fn crates() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

#[derive(Default)]
struct Tally {
    cases: u64,
    ok: u64,
}

fn report(name: &str, t: &Tally) {
    println!(
        "{name}: {} cases, {} decoded on both sides, 0 differences",
        t.cases, t.ok
    );
}

// ---------------------------------------------------------------- CCITT

fn ccitt(rng: &mut Rng, cases: u64, fax_corpus: Option<&Path>) {
    // (data, width, height, g4)
    let mut seeds: Vec<(Vec<u8>, u32, u32, bool)> = Vec::new();
    for (path, data) in files(&crates().join("pdfc-ccitt/tests"), &["g3", "g4"]) {
        let width: u32 = path.file_stem().unwrap().to_str().unwrap().parse().unwrap();
        let g4 = path.extension().unwrap() == "g4";
        // Heights from pdfc-ccitt/tests/fax.rs.
        let height = match width {
            17 => 9,
            31 => 29,
            2701 => 210,
            _ => 4,
        };
        seeds.push((data, width, height, g4));
    }
    if let Some(root) = fax_corpus {
        let tsv = std::fs::read_to_string(root.join("reference-hashes.tsv")).unwrap_or_default();
        for line in tsv.lines().filter(|l| !l.starts_with('#') && !l.is_empty()) {
            let f: Vec<&str> = line.split('\t').collect();
            let (id, dir, w, h) = (f[0], f[1], f[2].parse().unwrap(), f[3].parse().unwrap());
            let path = if dir == "errors" {
                root.join(format!("errors/{id}_0-w{w}.raw"))
            } else {
                root.join(format!("files/{id}.fax"))
            };
            if let Ok(data) = std::fs::read(&path) {
                seeds.push((data, w, h, true));
            }
        }
    }
    assert!(!seeds.is_empty());
    let mut tally = [Tally::default(), Tally::default(), Tally::default()];
    for case in 0..cases {
        let (seed, width, height, g4) = &seeds[rng.below(seeds.len() as u64) as usize];
        let data = mutate(rng, seed);
        let mut width = *width;
        let mut height = *height;
        if rng.chance(6) {
            width = (width as i64 + rng.below(17) as i64 - 8).clamp(1, 20_000) as u32;
        }
        if rng.chance(4) {
            height = (height as i64 + rng.below(9) as i64 - 4).clamp(0, 20_000) as u32;
        }
        let k = if *g4 && !rng.chance(8) {
            -1
        } else {
            [0, 1, 2, 4, -1][rng.below(5) as usize]
        };
        let flags = rng.next();
        let new = pdfc_ccitt::Params {
            k,
            columns: if rng.chance(30) { width + 1 } else { width },
            rows: if flags & 1 != 0 { 0 } else { height },
            end_of_line: if rng.chance(4) { flags & 2 != 0 } else { !*g4 },
            encoded_byte_align: flags & 4 != 0 && rng.chance(3),
            end_of_block: if rng.chance(4) { flags & 8 != 0 } else { *g4 },
            black_is_1: flags & 16 != 0,
        };
        let old = pdfc_ccitt_base::Params {
            k: new.k,
            columns: new.columns,
            rows: new.rows,
            end_of_line: new.end_of_line,
            encoded_byte_align: new.encoded_byte_align,
            end_of_block: new.end_of_block,
            black_is_1: new.black_is_1,
        };
        let budget = if rng.chance(20) {
            rng.below(1 << 16) as usize
        } else {
            1 << 26
        };
        let allowance = if rng.chance(2) {
            0
        } else {
            rng.below(5) as u32
        };
        let a = pdfc_ccitt::decode_with_recovery(&data, width, height, new, budget, allowance);
        let b = pdfc_ccitt_base::decode_with_recovery(&data, width, height, old, budget, allowance);
        let same = match (&a, &b) {
            (Ok(x), Ok(y)) => x == y,
            (Err(x), Err(y)) => format!("{x:?}") == format!("{y:?}"),
            _ => false,
        };
        assert!(
            same,
            "ccitt case {case}: decode_with_recovery differs: {:?} vs {:?} (w {width} h {height} k {k})",
            a.as_ref().map(|r| r.1),
            b.as_ref().map(|r| r.1)
        );
        tally[0].cases += 1;
        tally[0].ok += u64::from(a.is_ok());
        let a = pdfc_ccitt::decode_mmr(&data, width, height, budget);
        let b = pdfc_ccitt_base::decode_mmr(&data, width, height, budget);
        let same = match (&a, &b) {
            (Ok(x), Ok(y)) => x == y,
            (Err(x), Err(y)) => format!("{x:?}") == format!("{y:?}"),
            _ => false,
        };
        assert!(
            same,
            "ccitt case {case}: decode_mmr differs (w {width} h {height})"
        );
        tally[1].cases += 1;
        tally[1].ok += u64::from(a.is_ok());
    }
    report("ccitt decode_with_recovery", &tally[0]);
    report("ccitt decode_mmr", &tally[1]);
}

// ---------------------------------------------------------------- JBIG2

fn jbig2_mmr_page(
    g4: &[u8],
    width: u32,
    height: u32,
    offsets: &[(u32, u32)],
    page: (u32, u32),
) -> Vec<u8> {
    let segment = |out: &mut Vec<u8>, number: u32, kind: u8, body: &[u8]| {
        out.extend(number.to_be_bytes());
        out.extend([kind, 0, 1]);
        out.extend((body.len() as u32).to_be_bytes());
        out.extend(body);
    };
    let mut data = Vec::new();
    let mut info = Vec::from(page.0.to_be_bytes());
    info.extend(page.1.to_be_bytes());
    info.extend([0; 11]);
    segment(&mut data, 0, 48, &info);
    let mut number = 1;
    for &(x, y) in offsets {
        let mut region: Vec<u8> = [width, height, x, y]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect();
        region.extend([0, 1]);
        region.extend(g4);
        segment(&mut data, number, 38, &region);
        number += 1;
    }
    segment(&mut data, number, 49, &[]);
    data
}

fn jbig2(rng: &mut Rng, cases: u64) {
    let engines = crates().join("pdfc-bench/benches/engines");
    let g4 = std::fs::read(crates().join("pdfc-ccitt/tests/2701.g4")).unwrap();
    let mut seeds: Vec<(Vec<u8>, u32, u32)> = vec![
        (
            std::fs::read(engines.join("jbig2-arith-generic.jb2")).unwrap(),
            256,
            128,
        ),
        (
            std::fs::read(engines.join("jbig2-symbol-text.jb2")).unwrap(),
            256,
            256,
        ),
        (
            jbig2_mmr_page(&g4, 2701, 210, &[(0, 0)], (2701, 210)),
            2701,
            210,
        ),
        (
            jbig2_mmr_page(&g4, 2701, 210, &[(0, 0), (13, 175), (5, 350)], (2714, 560)),
            2714,
            560,
        ),
    ];
    // Generic regions in all four templates, with and without typical
    // prediction, built by rewriting the header of the arithmetic fixture.
    let base = seeds[0].0.clone();
    for flags in [0x00u8, 0x02, 0x04, 0x06, 0x08, 0x0a, 0x0c, 0x0e] {
        let mut v = base.clone();
        if let Some(pos) = find_generic_flags(&v) {
            v[pos] = flags;
            seeds.push((v, 256, 128));
        }
    }
    let mut tally = Tally::default();
    for case in 0..cases {
        let (seed, w, h) = &seeds[rng.below(seeds.len() as u64) as usize];
        let data = mutate(rng, seed);
        let (w, h) = if rng.chance(10) {
            (
                1 + rng.below(*w as u64 + 8) as u32,
                1 + rng.below(*h as u64 + 8) as u32,
            )
        } else {
            (*w, *h)
        };
        let budget = if rng.chance(10) {
            rng.below(1 << 18) as usize
        } else {
            8 << 20
        };
        let a = pdfc_jbig2::decode(&data, &[], w, h, budget);
        let b = pdfc_jbig2_base::decode(&data, &[], w, h, budget);
        let same = match (&a, &b) {
            (Ok(x), Ok(y)) => x.samples == y.samples && x.work_bytes == y.work_bytes,
            (Err(x), Err(y)) => format!("{x:?}") == format!("{y:?}"),
            _ => false,
        };
        assert!(
            same,
            "jbig2 case {case}: results differ: {:?} vs {:?}",
            a.as_ref().err(),
            b.as_ref().err()
        );
        tally.cases += 1;
        tally.ok += u64::from(a.is_ok());
    }
    report("jbig2 decode", &tally);
}

/// Offset of the generic region flags byte in an immediate generic region
/// segment (type 38 or 39): after the 6-byte segment header, the 4-byte
/// length and the 17-byte region information.
fn find_generic_flags(data: &[u8]) -> Option<usize> {
    let mut pos = 0;
    while pos + 11 <= data.len() {
        let kind = data[pos + 4] & 0x3f;
        let length = u32::from_be_bytes(data[pos + 7..pos + 11].try_into().ok()?) as usize;
        if kind == 38 || kind == 39 {
            return Some(pos + 11 + 17);
        }
        pos += 11 + length;
    }
    None
}

// ---------------------------------------------------------------- JPX

fn jpx(rng: &mut Rng, cases: u64) {
    let mut seeds: Vec<Vec<u8>> = files(&crates().join("pdfc-jpx/tests"), &["j2k", "jp2"])
        .into_iter()
        .map(|(_, d)| d)
        .collect();
    seeds.extend(
        files(
            &crates().join("pdfc-bench/benches/engines"),
            &["j2k", "jp2"],
        )
        .into_iter()
        .map(|(_, d)| d),
    );
    let mut tally = Tally::default();
    for case in 0..cases {
        let seed = &seeds[rng.below(seeds.len() as u64) as usize];
        let data = mutate(rng, seed);
        let budget = if rng.chance(10) {
            rng.below(1 << 20) as usize
        } else {
            1 << 24
        };
        let a = pdfc_jpx::decode(&data, budget);
        let b = pdfc_jpx_base::decode(&data, budget);
        let same = match (&a, &b) {
            (Ok(x), Ok(y)) => x == y,
            (Err(x), Err(y)) => format!("{x:?}") == format!("{y:?}"),
            _ => false,
        };
        assert!(
            same,
            "jpx case {case}: results differ: {:?} vs {:?}",
            a.as_ref().err(),
            b.as_ref().err()
        );
        tally.cases += 1;
        tally.ok += u64::from(a.is_ok());
    }
    report("jpx decode", &tally);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let which = args.get(1).map_or("all", String::as_str);
    let cases: u64 = args.get(2).map_or(10_000, |s| s.parse().unwrap());
    let seed: u64 = args
        .get(3)
        .map_or(0x5eed_1234_abcd_0001, |s| s.parse().unwrap());
    let fax_corpus = args.get(4).map(PathBuf::from);
    let mut rng = Rng(seed | 1);
    if which == "ccitt" || which == "all" {
        ccitt(&mut rng, cases, fax_corpus.as_deref());
    }
    if which == "jbig2" || which == "all" {
        jbig2(&mut rng, cases);
    }
    if which == "jpx" || which == "all" {
        jpx(&mut rng, cases);
    }
}
