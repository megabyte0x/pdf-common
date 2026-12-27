//! Interleaved micro-profiler for `pdfc-encoding` against `encoding_rs` on
//! every row of `benches/encoding.rs`:
//! `cargo run --release -p pdfc-bench --example encoding_profile [filter]`
//!
//! Pass `--probes` to also measure raw single-stream vs multi-stream ASCII
//! scan ceilings on the 1 MiB benchmark buffer.
#![allow(
    missing_docs,
    clippy::cast_possible_truncation,
    clippy::expect_used,
    clippy::print_stdout
)]

use std::hint::black_box;
use std::time::Instant;

use pdfc_bench::{Rng, text_bytes};

const INPUT_BYTES: usize = 1 << 20;

const ENGLISH: &[&str] = &[
    "the",
    "invoice",
    "total",
    "page",
    "document",
    "report",
    "and",
    "of",
    "to",
    "with",
    "for",
    "is",
    "this",
    "amount",
    "customer",
    "address",
    "quarter",
    "revenue",
    "2026",
    "signature",
];
const FRENCH: &[&str] = &[
    "le",
    "la",
    "les",
    "facture",
    "montant",
    "été",
    "réglé",
    "à",
    "échéance",
    "société",
    "et",
    "de",
    "pour",
    "total",
    "première",
    "année",
    "reçu",
    "numéro",
    "date",
    "client",
];
const GERMAN: &[&str] = &[
    "die",
    "der",
    "Rechnung",
    "Betrag",
    "für",
    "über",
    "Größe",
    "und",
    "mit",
    "Kunde",
    "Seite",
    "Straße",
    "gemäß",
    "zahlbar",
    "bis",
    "zum",
    "Jahr",
    "2026",
    "Bestätigung",
    "Höhe",
];
const SPANISH: &[&str] = &[
    "el",
    "la",
    "factura",
    "importe",
    "año",
    "pagó",
    "señor",
    "número",
    "de",
    "y",
    "para",
    "página",
    "dirección",
    "cliente",
    "total",
    "más",
    "también",
    "según",
    "fecha",
    "€",
];
const RUSSIAN: &[&str] = &[
    "счёт",
    "сумма",
    "документ",
    "страница",
    "и",
    "в",
    "на",
    "для",
    "клиент",
    "адрес",
    "год",
    "оплата",
    "итого",
    "дата",
    "номер",
    "подпись",
    "отчёт",
    "квартал",
    "2026",
    "с",
];
const GREEK: &[&str] = &[
    "τιμολόγιο",
    "ποσό",
    "σελίδα",
    "και",
    "για",
    "του",
    "της",
    "πελάτης",
    "διεύθυνση",
    "έτος",
];
const JAPANESE: &[&str] = &[
    "請求書",
    "の",
    "合計",
    "金額",
    "は",
    "です",
    "ページ",
    "顧客",
    "住所",
    "年",
    "日付",
    "署名",
    "報告",
    "、",
    "。",
    "を",
    "に",
    "2026",
];
const CHINESE: &[&str] = &[
    "发票", "的", "总额", "金额", "是", "页面", "客户", "地址", "年", "日期", "签名", "报告", "，",
    "。", "和", "在", "2026",
];
const KOREAN: &[&str] = &[
    "청구서",
    "의",
    "합계",
    "금액",
    "은",
    "페이지",
    "고객",
    "주소",
    "년",
    "날짜",
];

fn paragraphs(languages: &[&[&str]], seed: u64, len: usize) -> String {
    let mut rng = Rng::new(seed);
    let mut out = String::with_capacity(len + 1024);
    while out.len() < len {
        let words = languages[(rng.next_u64() % languages.len() as u64) as usize];
        let spaced = !std::ptr::eq(words, JAPANESE) && !std::ptr::eq(words, CHINESE);
        for _ in 0..30 + rng.next_u64() % 60 {
            out.push_str(words[(rng.next_u64() % words.len() as u64) as usize]);
            if spaced {
                out.push(' ');
            }
        }
        out.push_str(".\n");
    }
    out
}

fn mixed_text(len: usize) -> String {
    paragraphs(
        &[
            ENGLISH, FRENCH, GERMAN, SPANISH, RUSSIAN, GREEK, JAPANESE, CHINESE, KOREAN,
        ],
        7,
        len,
    )
}

fn latin_text(len: usize) -> String {
    paragraphs(&[ENGLISH, FRENCH, GERMAN, SPANISH], 11, len)
}

fn cjk_bytes(
    encoding: &'static encoding_rs::Encoding,
    leads: (u8, u8),
    trails: &[(u8, u8)],
    len: usize,
) -> Vec<u8> {
    let mut rng = Rng::new(13);
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        if rng.next_u64().is_multiple_of(10) {
            out.extend_from_slice(b", 2026 ");
            continue;
        }
        let lead = leads.0 + (rng.next_u64() % u64::from(leads.1 - leads.0 + 1)) as u8;
        let range = trails[(rng.next_u64() % trails.len() as u64) as usize];
        let trail = range.0 + (rng.next_u64() % u64::from(range.1 - range.0 + 1)) as u8;
        let pair = [lead, trail];
        let (text, had_errors) = encoding.decode_without_bom_handling(&pair);
        if !had_errors && text.chars().count() == 1 {
            out.extend_from_slice(&pair);
        }
    }
    out
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn measure_pair<R1, R2>(
    filter: Option<&str>,
    runs: usize,
    name: &str,
    bytes_len: usize,
    mut ours_fn: impl FnMut() -> R1,
    mut theirs_fn: impl FnMut() -> R2,
) {
    if filter.is_some_and(|f| !name.contains(f)) {
        return;
    }
    // Warm up and estimate call duration so each batch runs ~300 µs.
    let start = Instant::now();
    let mut warm_calls = 0usize;
    while start.elapsed().as_micros() < 15_000 {
        black_box(ours_fn());
        black_box(theirs_fn());
        warm_calls += 1;
    }
    let avg_us = start.elapsed().as_secs_f64() * 1e6 / (warm_calls.max(1) as f64 * 2.0);
    let batch = ((300.0 / avg_us.max(1.0)).round() as usize).clamp(1, 64);

    let mut ours_times = Vec::with_capacity(runs);
    let mut theirs_times = Vec::with_capacity(runs);
    for round in 0..runs {
        if round % 2 == 0 {
            let t0 = Instant::now();
            for _ in 0..batch {
                black_box(ours_fn());
            }
            ours_times.push(t0.elapsed().as_secs_f64() * 1e6 / batch as f64);

            let t1 = Instant::now();
            for _ in 0..batch {
                black_box(theirs_fn());
            }
            theirs_times.push(t1.elapsed().as_secs_f64() * 1e6 / batch as f64);
        } else {
            let t1 = Instant::now();
            for _ in 0..batch {
                black_box(theirs_fn());
            }
            theirs_times.push(t1.elapsed().as_secs_f64() * 1e6 / batch as f64);

            let t0 = Instant::now();
            for _ in 0..batch {
                black_box(ours_fn());
            }
            ours_times.push(t0.elapsed().as_secs_f64() * 1e6 / batch as f64);
        }
    }
    let ours_min = ours_times.iter().copied().fold(f64::INFINITY, f64::min);
    let theirs_min = theirs_times.iter().copied().fold(f64::INFINITY, f64::min);
    let ours_med = median(&mut ours_times);
    let theirs_med = median(&mut theirs_times);
    let gib_s = bytes_len as f64 / (ours_min * 1e-6) / f64::from(1u32 << 30);
    let ratio_min = theirs_min / ours_min;
    let ratio_med = theirs_med / ours_med;
    let flag = if ratio_med < 1.5 { "  <1.5x" } else { "" };
    println!(
        "{name:<30} {ours_min:>8.2} {theirs_min:>8.2} {ratio_min:>6.2}x | {ours_med:>8.2} {theirs_med:>8.2} {ratio_med:>6.2}x | {gib_s:>6.2} GiB/s{flag}"
    );
}

fn probe_ascii_streams<const STREAMS: usize>(bytes: &[u8]) -> bool {
    let chunk_len = (bytes.len() / STREAMS) & !63;
    let mut acc = [[0u8; 64]; STREAMS];
    let steps = chunk_len / 64;
    let slices: [&[u8]; STREAMS] =
        std::array::from_fn(|s| &bytes[s * chunk_len..(s + 1) * chunk_len]);
    for i in 0..steps {
        let off = i * 64;
        for (row, slice) in acc.iter_mut().zip(&slices) {
            let block = &slice[off..off + 64];
            for (dst, &src) in row.iter_mut().zip(block) {
                *dst |= src;
            }
        }
    }
    let mut combined = 0u8;
    for row in &acc {
        for &byte in row {
            combined |= byte;
        }
    }
    for &b in &bytes[STREAMS * chunk_len..] {
        combined |= b;
    }
    combined < 0x80
}

fn run_probes(ascii: &[u8], mixed: &[u8]) {
    println!("\n--- Mixed corpus statistics ---");
    let (chunks64, _) = mixed.as_chunks::<64>();
    let steps64 = chunks64.len();
    let ascii64 = chunks64
        .iter()
        .filter(|c| c.iter().all(|&b| b < 0x80))
        .count();
    let (chunks256, _) = mixed.as_chunks::<256>();
    let steps256 = chunks256.len();
    let ascii256 = chunks256
        .iter()
        .filter(|c| c.iter().all(|&b| b < 0x80))
        .count();
    let (chunks16, _) = mixed.as_chunks::<16>();
    let steps16 = chunks16.len();
    let ascii16 = chunks16
        .iter()
        .filter(|c| c.iter().all(|&b| b < 0x80))
        .count();
    println!(
        "mixed len={} B: pure-ASCII chunks: 16B={}/{} ({:.1}%), 64B={}/{} ({:.1}%), 256B={}/{} ({:.1}%)",
        mixed.len(),
        ascii16,
        steps16,
        100.0 * ascii16 as f64 / steps16 as f64,
        ascii64,
        steps64,
        100.0 * ascii64 as f64 / steps64 as f64,
        ascii256,
        steps256,
        100.0 * ascii256 as f64 / steps256 as f64,
    );

    println!("\n--- Raw 1 MiB ASCII L2 scan probes (min / med µs over 60 batches of 32) ---");
    for (label, f) in [
        (
            "probe-1-stream",
            probe_ascii_streams::<1> as fn(&[u8]) -> bool,
        ),
        (
            "probe-2-streams",
            probe_ascii_streams::<2> as fn(&[u8]) -> bool,
        ),
        (
            "probe-4-streams",
            probe_ascii_streams::<4> as fn(&[u8]) -> bool,
        ),
        (
            "probe-8-streams",
            probe_ascii_streams::<8> as fn(&[u8]) -> bool,
        ),
        (
            "core::str::from_utf8",
            (|b: &[u8]| core::str::from_utf8(b).is_ok()) as fn(&[u8]) -> bool,
        ),
        ("slice::is_ascii", <[u8]>::is_ascii as fn(&[u8]) -> bool),
    ] {
        assert!(f(ascii));
        let mut times = Vec::with_capacity(60);
        for _ in 0..60 {
            let t0 = Instant::now();
            for _ in 0..32 {
                black_box(f(black_box(ascii)));
            }
            times.push(t0.elapsed().as_secs_f64() * 1e6 / 32.0);
        }
        let min = times.iter().copied().fold(f64::INFINITY, f64::min);
        let med = median(&mut times);
        let gib = ascii.len() as f64 / (min * 1e-6) / f64::from(1u32 << 30);
        println!("{label:<24} min={min:>6.2} µs  med={med:>6.2} µs  ({gib:>6.2} GiB/s)");
    }
}

fn main() {
    let mut filter = None;
    let mut probes = false;
    for arg in std::env::args().skip(1) {
        if arg == "--probes" {
            probes = true;
        } else {
            filter = Some(arg);
        }
    }
    let runs: usize = std::env::var("ENC_PROFILE_RUNS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(50);

    let ascii = text_bytes(INPUT_BYTES);
    let mixed = mixed_text(INPUT_BYTES).into_bytes();
    let mut damaged = mixed.clone();
    for byte in damaged.iter_mut().step_by(64) {
        *byte = 0x80;
    }

    let ascii_str = String::from_utf8(ascii.clone()).expect("ascii");
    let mut utf16_ascii = Vec::with_capacity(ascii_str.len() * 2);
    pdfc_encoding::encode_utf16be(&ascii_str, &mut utf16_ascii);

    let mixed_half = mixed_text(INPUT_BYTES / 2);
    let mut utf16_mixed = Vec::with_capacity(mixed_half.len() * 2);
    pdfc_encoding::encode_utf16be(&mixed_half, &mut utf16_mixed);

    let latin = latin_text(INPUT_BYTES);
    let cp1252 = encoding_rs::WINDOWS_1252.encode(&latin).0.into_owned();

    let shift_jis = cjk_bytes(
        encoding_rs::SHIFT_JIS,
        (0x82, 0x9F),
        &[(0x40, 0x7E), (0x80, 0xFC)],
        INPUT_BYTES,
    );
    let gbk = cjk_bytes(encoding_rs::GBK, (0xB0, 0xF7), &[(0xA1, 0xFE)], INPUT_BYTES);

    // Parity assertions before timing
    assert_eq!(
        pdfc_encoding::utf8_valid_up_to(&ascii),
        encoding_rs::Encoding::utf8_valid_up_to(&ascii)
    );
    assert_eq!(
        pdfc_encoding::utf8_valid_up_to(&mixed),
        encoding_rs::Encoding::utf8_valid_up_to(&mixed)
    );
    for (ours, theirs, bytes) in [
        (pdfc_encoding::UTF_8, encoding_rs::UTF_8, ascii.as_slice()),
        (pdfc_encoding::UTF_8, encoding_rs::UTF_8, mixed.as_slice()),
        (pdfc_encoding::UTF_8, encoding_rs::UTF_8, damaged.as_slice()),
        (
            pdfc_encoding::UTF_16BE,
            encoding_rs::UTF_16BE,
            utf16_ascii.as_slice(),
        ),
        (
            pdfc_encoding::UTF_16BE,
            encoding_rs::UTF_16BE,
            utf16_mixed.as_slice(),
        ),
        (
            pdfc_encoding::WINDOWS_1252,
            encoding_rs::WINDOWS_1252,
            cp1252.as_slice(),
        ),
        (
            pdfc_encoding::SHIFT_JIS,
            encoding_rs::SHIFT_JIS,
            shift_jis.as_slice(),
        ),
        (pdfc_encoding::GBK, encoding_rs::GBK, gbk.as_slice()),
    ] {
        assert_eq!(
            ours.decode_without_bom_handling(bytes).0,
            theirs.decode_without_bom_handling(bytes).0
        );
    }
    assert_eq!(pdfc_encoding::WINDOWS_1252.encode(&latin).0, cp1252);

    println!(
        "{:<30} {:>8} {:>8} {:>7} | {:>8} {:>8} {:>7} | {:>10}",
        "case", "ours_min", "ref_min", "min_x", "ours_med", "ref_med", "med_x", "ours_thrpt"
    );
    let f = filter.as_deref();
    measure_pair(
        f,
        runs,
        "utf8-validate/ascii",
        ascii.len(),
        || pdfc_encoding::utf8_valid_up_to(black_box(&ascii)),
        || encoding_rs::Encoding::utf8_valid_up_to(black_box(&ascii)),
    );
    measure_pair(
        f,
        runs,
        "utf8-validate/mixed",
        mixed.len(),
        || pdfc_encoding::utf8_valid_up_to(black_box(&mixed)),
        || encoding_rs::Encoding::utf8_valid_up_to(black_box(&mixed)),
    );
    measure_pair(
        f,
        runs,
        "utf8-decode/ascii",
        ascii.len(),
        || {
            pdfc_encoding::UTF_8
                .decode_without_bom_handling(black_box(&ascii))
                .0
                .len()
        },
        || {
            encoding_rs::UTF_8
                .decode_without_bom_handling(black_box(&ascii))
                .0
                .len()
        },
    );
    measure_pair(
        f,
        runs,
        "utf8-decode/mixed",
        mixed.len(),
        || {
            pdfc_encoding::UTF_8
                .decode_without_bom_handling(black_box(&mixed))
                .0
                .len()
        },
        || {
            encoding_rs::UTF_8
                .decode_without_bom_handling(black_box(&mixed))
                .0
                .len()
        },
    );
    measure_pair(
        f,
        runs,
        "utf8-decode/mixed-malformed",
        damaged.len(),
        || {
            pdfc_encoding::UTF_8
                .decode_without_bom_handling(black_box(&damaged))
                .0
                .len()
        },
        || {
            encoding_rs::UTF_8
                .decode_without_bom_handling(black_box(&damaged))
                .0
                .len()
        },
    );
    measure_pair(
        f,
        runs,
        "utf16be-decode/ascii",
        utf16_ascii.len(),
        || {
            pdfc_encoding::UTF_16BE
                .decode_without_bom_handling(black_box(&utf16_ascii))
                .0
                .len()
        },
        || {
            encoding_rs::UTF_16BE
                .decode_without_bom_handling(black_box(&utf16_ascii))
                .0
                .len()
        },
    );
    measure_pair(
        f,
        runs,
        "utf16be-decode/mixed",
        utf16_mixed.len(),
        || {
            pdfc_encoding::UTF_16BE
                .decode_without_bom_handling(black_box(&utf16_mixed))
                .0
                .len()
        },
        || {
            encoding_rs::UTF_16BE
                .decode_without_bom_handling(black_box(&utf16_mixed))
                .0
                .len()
        },
    );
    measure_pair(
        f,
        runs,
        "windows-1252-decode/latin",
        cp1252.len(),
        || {
            pdfc_encoding::WINDOWS_1252
                .decode_without_bom_handling(black_box(&cp1252))
                .0
                .len()
        },
        || {
            encoding_rs::WINDOWS_1252
                .decode_without_bom_handling(black_box(&cp1252))
                .0
                .len()
        },
    );
    measure_pair(
        f,
        runs,
        "windows-1252-encode/latin",
        latin.len(),
        || {
            pdfc_encoding::WINDOWS_1252
                .encode(black_box(&latin))
                .0
                .len()
        },
        || encoding_rs::WINDOWS_1252.encode(black_box(&latin)).0.len(),
    );
    measure_pair(
        f,
        runs,
        "shift_jis-decode/japanese",
        shift_jis.len(),
        || {
            pdfc_encoding::SHIFT_JIS
                .decode_without_bom_handling(black_box(&shift_jis))
                .0
                .len()
        },
        || {
            encoding_rs::SHIFT_JIS
                .decode_without_bom_handling(black_box(&shift_jis))
                .0
                .len()
        },
    );
    measure_pair(
        f,
        runs,
        "gbk-decode/chinese",
        gbk.len(),
        || {
            pdfc_encoding::GBK
                .decode_without_bom_handling(black_box(&gbk))
                .0
                .len()
        },
        || {
            encoding_rs::GBK
                .decode_without_bom_handling(black_box(&gbk))
                .0
                .len()
        },
    );

    if probes {
        run_probes(&ascii, &mixed);
    }
}
