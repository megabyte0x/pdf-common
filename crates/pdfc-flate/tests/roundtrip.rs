//! Compression round trips at every level, determinism, compression
//! effectiveness, and robustness of the decoders against truncated,
//! bit-flipped and random input.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use pdfc_flate::{
    InflateError, InflateOptions, adler32, deflate, inflate, inflate_with, zlib_compress,
    zlib_decompress, zlib_decompress_with,
};

/// Deterministic xorshift64 generator.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next() as u8).collect()
    }
}

/// Text that looks like a PDF content stream.
fn content_stream(len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 64);
    let mut i = 0u32;
    while out.len() < len {
        out.extend_from_slice(
            format!(
                "BT /F{} {} Tf {} {} Td (Line {} of the page) Tj ET\n",
                i % 3,
                9 + i % 4,
                72 + (i * 7) % 400,
                720 - (i * 13) % 700,
                i
            )
            .as_bytes(),
        );
        i += 1;
    }
    out.truncate(len);
    out
}

/// Word-like text drawn from a small vocabulary.
fn words(rng: &mut Rng, len: usize) -> Vec<u8> {
    const VOCAB: &[&str] = &[
        "the", "invoice", "total", "page", "document", "of", "and", "stream", "object", "xref",
        "font", "a", "to", "in", "is",
    ];
    let mut out = Vec::with_capacity(len + 16);
    while out.len() < len {
        out.extend_from_slice(VOCAB[rng.below(VOCAB.len())].as_bytes());
        out.push(if rng.below(10) == 0 { b'\n' } else { b' ' });
    }
    out.truncate(len);
    out
}

/// A varied corpus: edge sizes, runs, periodic data, random data, text,
/// and data whose repeats sit exactly at the 32 KiB window limit.
fn corpus() -> Vec<(String, Vec<u8>)> {
    let mut rng = Rng(0x00C0_FFEE_D00D_F00D);
    let mut items: Vec<(String, Vec<u8>)> = vec![
        ("empty".into(), Vec::new()),
        ("one byte".into(), vec![0x5A]),
        ("two bytes".into(), vec![0, 0xFF]),
        ("three equal".into(), vec![7, 7, 7]),
        ("all byte values".into(), (0..=255u8).collect()),
        ("zeros 100k".into(), vec![0; 100_000]),
        ("run 258".into(), vec![b'r'; 258]),
        ("run 259".into(), vec![b'r'; 259]),
        (
            "period 3".into(),
            b"abc".iter().copied().cycle().take(10_000).collect(),
        ),
        (
            "period 251".into(),
            (0..30_000u32).map(|i| (i % 251) as u8).collect(),
        ),
        ("random 1k".into(), rng.bytes(1_000)),
        ("random 70k".into(), rng.bytes(70_000)),
        ("content stream 60k".into(), content_stream(60_000)),
        ("words 40k".into(), words(&mut rng, 40_000)),
    ];
    // A random 32 KiB block repeated: matches at distance exactly 32768.
    let block = rng.bytes(32_768);
    let mut window = block.clone();
    window.extend_from_slice(&block);
    window.extend_from_slice(&block[..1_000]);
    items.push(("window 32768".into(), window));
    // A random block repeated just beyond the window (distance 32769).
    let block = rng.bytes(32_769);
    let mut beyond = block.clone();
    beyond.extend_from_slice(&block);
    items.push(("window 32769".into(), beyond));
    // Mixed: compressible and incompressible regions alternate.
    let mut mixed = Vec::new();
    for i in 0..12 {
        if i % 2 == 0 {
            mixed.extend_from_slice(&content_stream(6_000));
        } else {
            mixed.extend_from_slice(&rng.bytes(6_000));
        }
    }
    items.push(("mixed".into(), mixed));
    // Sparse: mostly zeros with occasional random bytes.
    let sparse: Vec<u8> = (0..50_000)
        .map(|_| {
            if rng.below(64) == 0 {
                rng.next() as u8
            } else {
                0
            }
        })
        .collect();
    items.push(("sparse".into(), sparse));
    // Geometric/Fibonacci-skewed frequencies (stresses deep Huffman trees).
    let skewed: Vec<u8> = (0..20_000)
        .map(|_| rng.next().trailing_zeros().min(20) as u8)
        .collect();
    items.push(("skewed".into(), skewed));
    items
}

#[test]
fn round_trip_every_level_raw_and_zlib() {
    for (name, data) in corpus() {
        for level in 0..=10u8 {
            let raw = deflate(&data, level);
            assert_eq!(
                inflate(&raw).unwrap(),
                data,
                "raw round trip: {name}, level {level}"
            );
            let zlib = zlib_compress(&data, level);
            assert_eq!(
                zlib_decompress(&zlib).unwrap(),
                data,
                "zlib round trip: {name}, level {level}"
            );
            // zlib framing: header + raw body + big-endian Adler-32.
            assert_eq!(&zlib[2..zlib.len() - 4], &raw[..], "{name} level {level}");
            assert_eq!(zlib[0], 0x78);
            assert_eq!((u16::from(zlib[0]) << 8 | u16::from(zlib[1])) % 31, 0);
            assert_eq!(zlib[1] & 0x20, 0, "no preset dictionary");
            assert_eq!(
                zlib[zlib.len() - 4..],
                adler32(&data).to_be_bytes(),
                "{name} level {level}"
            );
        }
    }
}

#[test]
fn levels_above_nine_behave_as_nine() {
    for (name, data) in corpus() {
        let nine = deflate(&data, 9);
        for level in [10, 11, 100, 255] {
            assert_eq!(deflate(&data, level), nine, "{name} level {level}");
            assert_eq!(
                zlib_compress(&data, level),
                zlib_compress(&data, 9),
                "{name} level {level}"
            );
        }
    }
}

#[test]
fn output_is_deterministic() {
    for (name, data) in corpus() {
        for level in [0, 1, 4, 6, 9] {
            assert_eq!(
                deflate(&data, level),
                deflate(&data, level),
                "{name} level {level}"
            );
        }
    }
}

#[test]
fn zlib_flevel_reflects_level() {
    // RFC 1950 FLEVEL: 0 fastest, 1 fast, 2 default, 3 maximum.
    let flevel = |level: u8| zlib_compress(b"x", level)[1] >> 6;
    assert_eq!(flevel(0), 0);
    assert_eq!(flevel(1), 0);
    assert_eq!(flevel(2), 1);
    assert_eq!(flevel(5), 1);
    assert_eq!(flevel(6), 2);
    assert_eq!(flevel(7), 3);
    assert_eq!(flevel(9), 3);
}

#[test]
fn level_zero_uses_only_stored_blocks() {
    let mut rng = Rng(7);
    for len in [0usize, 1, 100, 65_535, 65_536, 200_000] {
        let data = rng.bytes(len);
        let raw = deflate(&data, 0);
        // Walk the stored blocks: header byte, LEN, NLEN, payload.
        let mut pos = 0;
        let mut decoded = Vec::new();
        loop {
            let header = raw[pos];
            assert_eq!(header & 0b110, 0, "len {len}: BTYPE must be 00");
            let n = usize::from(u16::from_le_bytes([raw[pos + 1], raw[pos + 2]]));
            let nn = u16::from_le_bytes([raw[pos + 3], raw[pos + 4]]);
            assert_eq!(!nn as usize, n);
            decoded.extend_from_slice(&raw[pos + 5..pos + 5 + n]);
            pos += 5 + n;
            if header & 1 != 0 {
                break;
            }
        }
        assert_eq!(pos, raw.len());
        assert_eq!(decoded, data);
    }
}

#[test]
fn compressible_data_shrinks_and_random_data_barely_grows() {
    let text = content_stream(100_000);
    for level in 1..=9 {
        let packed = deflate(&text, level);
        assert!(
            packed.len() < text.len() / 4,
            "level {level}: {} bytes",
            packed.len()
        );
    }
    let zeros = vec![0u8; 1 << 20];
    assert!(deflate(&zeros, 9).len() < 2_000);

    let random = Rng(99).bytes(100_000);
    for level in 0..=9 {
        let packed = deflate(&random, level);
        // Incompressible data falls back to stored blocks (5 bytes of
        // overhead each); allow zlib's deflateBound-style margin.
        let n = random.len();
        assert!(
            packed.len() <= n + (n >> 12) + (n >> 14) + 13,
            "level {level}: {} bytes",
            packed.len()
        );
    }
}

#[test]
fn higher_levels_are_not_worse_than_level_one_on_text() {
    let mut rng = Rng(3);
    let text = words(&mut rng, 200_000);
    let one = deflate(&text, 1).len();
    let nine = deflate(&text, 9).len();
    assert!(nine <= one, "level 9 {nine} > level 1 {one}");
}

#[test]
fn random_sizes_round_trip() {
    let mut rng = Rng(0xDEAD_BEEF);
    for i in 0..60 {
        let len = rng.below(5_000);
        let data = match i % 3 {
            0 => rng.bytes(len),
            1 => words(&mut rng, len),
            _ => {
                let alphabet = 1 + rng.below(4);
                (0..len).map(|_| rng.below(alphabet) as u8).collect()
            }
        };
        let level = (i % 10) as u8;
        assert_eq!(inflate(&deflate(&data, level)).unwrap(), data, "case {i}");
    }
}

// ---------------------------------------------------------------------------
// Robustness: malformed input must produce an error, never a panic, and
// never more than `max_output` bytes.
// ---------------------------------------------------------------------------

const LIMIT: usize = 1 << 20;

fn limited(allow_truncated: bool, verify_checksum: bool) -> InflateOptions {
    InflateOptions {
        max_output: LIMIT,
        verify_checksum,
        allow_truncated,
    }
}

/// Runs every decoder entry point on `data`; only checks that nothing
/// panics and that successful outputs respect the limit.
fn decode_everything(data: &[u8]) {
    for allow_truncated in [false, true] {
        for verify in [false, true] {
            let options = limited(allow_truncated, verify);
            if let Ok(out) = inflate_with(data, &options) {
                assert!(out.len() <= LIMIT);
            }
            if let Ok(out) = zlib_decompress_with(data, &options) {
                assert!(out.len() <= LIMIT);
            }
        }
    }
}

#[test]
fn every_truncation_is_an_error_or_prefix() {
    let data = content_stream(5_000);
    for level in [0, 1, 6, 9] {
        let packed = zlib_compress(&data, level);
        for cut in 0..packed.len() {
            let prefix = &packed[..cut];
            let strict = zlib_decompress(prefix);
            assert_eq!(
                strict,
                Err(InflateError::UnexpectedEof),
                "level {level} cut {cut}"
            );
            let lenient = zlib_decompress_with(prefix, &limited(true, true)).unwrap();
            assert!(data.starts_with(&lenient), "level {level} cut {cut}");
        }
    }
}

#[test]
fn bit_flips_never_panic() {
    let mut rng = Rng(0x0BAD_5EED);
    let sources = [
        content_stream(3_000),
        words(&mut Rng(5), 3_000),
        Rng(6).bytes(600),
        vec![0u8; 4_000],
    ];
    for source in &sources {
        for level in [0, 1, 6, 9] {
            let packed = zlib_compress(source, level);
            for _ in 0..150 {
                let mut mutated = packed.clone();
                let flips = 1 + rng.below(4);
                for _ in 0..flips {
                    let at = rng.below(mutated.len());
                    mutated[at] ^= 1 << rng.below(8);
                }
                decode_everything(&mutated);
                decode_everything(mutated.get(2..).unwrap_or(&[]));
                // A flip inside the DEFLATE body that still decodes is
                // caught by the Adler-32 unless the data is unchanged.
                if let Ok(out) = zlib_decompress(&mutated) {
                    let trailer_intact = mutated[mutated.len() - 4..] == packed[packed.len() - 4..];
                    if trailer_intact {
                        assert_eq!(adler32(&out), adler32(source));
                    }
                }
            }
        }
    }
}

#[test]
fn byte_replacements_and_splices_never_panic() {
    let mut rng = Rng(0x5151_5151);
    let packed = deflate(&content_stream(4_000), 6);
    for _ in 0..600 {
        let mut mutated = packed.clone();
        match rng.below(4) {
            0 => {
                let at = rng.below(mutated.len());
                mutated[at] = rng.next() as u8;
            }
            1 => {
                let at = rng.below(mutated.len());
                let len = rng.below(16).min(mutated.len() - at);
                mutated.drain(at..at + len);
            }
            2 => {
                let at = rng.below(mutated.len());
                let n = 1 + rng.below(16);
                let insert = rng.bytes(n);
                mutated.splice(at..at, insert);
            }
            _ => {
                let at = rng.below(mutated.len());
                for byte in &mut mutated[at..] {
                    *byte = 0xFF;
                }
            }
        }
        decode_everything(&mutated);
    }
}

#[test]
fn random_garbage_never_panics() {
    let mut rng = Rng(0xFEED_FACE);
    for i in 0..3_000 {
        let len = rng.below(if i < 2_500 { 64 } else { 4_096 });
        let mut data = rng.bytes(len);
        // Steer a third of the inputs towards each block type, and some
        // towards a valid zlib header, so decoding gets past the first bits.
        if let Some(first) = data.first_mut() {
            match i % 3 {
                0 => *first = (*first & !0b110) | 0b010,
                1 => *first = (*first & !0b110) | 0b100,
                _ => {}
            }
        }
        if i % 5 == 0 && data.len() >= 2 {
            data[0] = 0x78;
            data[1] = 0x9C;
        }
        decode_everything(&data);
    }
}

#[test]
fn hostile_dynamic_headers_never_panic() {
    // Exhaustively vary the first two bytes of a dynamic block header
    // (HLIT, HDIST, HCLEN and the first code-length lengths) followed by
    // a fixed tail.
    let tail = [0xA5u8; 40];
    for b0 in 0..=255u8 {
        let b0 = (b0 & !0b110) | 0b100; // BTYPE = 10
        for b1 in (0..=255u8).step_by(5) {
            let mut data = vec![b0, b1];
            data.extend_from_slice(&tail);
            if let Ok(out) = inflate_with(&data, &limited(false, true)) {
                assert!(out.len() <= LIMIT);
            }
        }
    }
}

/// The progress callback sees a growing settled prefix that matches the
/// data, a window of at most 32 KiB right after it, and may rewrite the
/// settled bytes; streams dense in literals exercise the paired-literal
/// table entries.
#[test]
fn progress_reports_settled_output() {
    let mut rng = Rng(0x2468_ace0_1357_9bdf);
    let mut skewed = Vec::new();
    for _ in 0..300_000 {
        // Few distinct, short codes: many literal pairs fit one lookup.
        skewed.push(b"aaaabbbcce"[rng.below(10)]);
    }
    for data in [
        skewed,
        rng.bytes(200_000),
        content_stream(150_000),
        Vec::new(),
    ] {
        for level in [1, 6, 9] {
            let packed = zlib_compress(&data, level);
            let mut settled_bytes = 0;
            let mut calls = 0;
            let out = pdfc_flate::zlib_decompress_with_progress(
                &packed,
                &InflateOptions::default(),
                &mut |settled, window| {
                    assert!(settled.len() >= settled_bytes);
                    assert!(window.len() <= 32 << 10);
                    let end = settled.len();
                    assert_eq!(settled[settled_bytes..], data[settled_bytes..end]);
                    assert_eq!(window, &data[end..end + window.len()]);
                    for byte in &mut settled[settled_bytes..] {
                        *byte = !*byte;
                    }
                    settled_bytes = end;
                    calls += 1;
                },
            )
            .unwrap();
            assert_eq!(out.len(), data.len());
            if data.len() > 100_000 {
                assert!(calls > 0 && settled_bytes > 0);
            }
            let restored: Vec<u8> = out[..settled_bytes].iter().map(|byte| !byte).collect();
            assert_eq!(restored, data[..settled_bytes]);
            assert_eq!(out[settled_bytes..], data[settled_bytes..]);
            assert_eq!(zlib_decompress(&packed).unwrap(), data);
        }
    }
}

/// Joins the buffers it is given, and gives them back full of rubbish.
#[derive(Default)]
struct Given {
    all: Vec<u8>,
    spare: Vec<Vec<u8>>,
}

impl pdfc_flate::Buffers for Given {
    fn fresh(&mut self) -> Vec<u8> {
        self.spare.pop().unwrap_or_default()
    }

    fn full(&mut self, mut buffer: Vec<u8>, new: std::ops::Range<usize>) {
        let before = &buffer[..new.start];
        assert!(self.all.ends_with(before));
        assert!(before.len() >= self.all.len().min(32 << 10));
        assert!(!new.is_empty());
        self.all.extend_from_slice(&buffer[new]);
        buffer.fill(0xa5);
        self.spare.push(buffer);
    }
}

#[test]
fn parts_make_the_whole() {
    let mut rng = Rng(0x9a27);
    let mut mixed = content_stream(900_000);
    mixed.extend(rng.bytes(400_000));
    mixed.extend(vec![b'x'; 700_000]);
    mixed.extend(content_stream(300_000));
    for data in [mixed, content_stream(100), Vec::new()] {
        for level in [0, 1, 6, 9] {
            let packed = zlib_compress(&data, level);
            for keep in [packed.len(), packed.len() * 2 / 3, 1] {
                for max_output in [usize::MAX, data.len() / 2 + 7] {
                    let options = InflateOptions {
                        max_output,
                        allow_truncated: true,
                        ..InflateOptions::default()
                    };
                    let mut all = Vec::new();
                    let packed = &packed[..keep];
                    let parts = pdfc_flate::zlib_decompress_parts(packed, &options, &mut |p| {
                        assert!(!p.is_empty() && p.len() <= 256 << 10);
                        all.extend_from_slice(p);
                    });
                    let mut given = Given::default();
                    let buffers = pdfc_flate::zlib_decompress_buffers(packed, &options, &mut given);
                    assert_eq!(parts, buffers);
                    assert!(all == given.all);
                    let whole = zlib_decompress_with(packed, &options);
                    assert_eq!(parts.is_ok(), whole.is_ok());
                    match whole {
                        Ok(whole) => assert!(all == whole),
                        Err(e) => {
                            assert_eq!(parts, Err(e));
                            assert!(data.starts_with(&all) && all.len() <= max_output);
                        }
                    }
                }
            }
        }
    }
}
