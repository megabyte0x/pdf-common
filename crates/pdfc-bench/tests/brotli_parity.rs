//! pdfc-brotli against the Rust port of the reference Brotli library
//! (`brotli` 9.1.5): each decoder reads what the other's encoder writes,
//! including the large window format that PDF's `BrotliDecode` requires.
#![allow(
    missing_docs,
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::print_stdout
)]

use std::io::{Read, Write};

/// Compresses with the reference encoder.
fn reference_compress(data: &[u8], quality: i32, window_bits: i32, large_window: bool) -> Vec<u8> {
    let params = brotli::enc::BrotliEncoderParams {
        quality,
        lgwin: window_bits,
        large_window,
        ..Default::default()
    };
    let mut out = Vec::new();
    brotli::BrotliCompress(&mut &data[..], &mut out, &params).expect("reference compress");
    out
}

/// Decompresses with the reference decoder.
fn reference_decompress(packed: &[u8]) -> Result<Vec<u8>, std::io::Error> {
    let mut out = Vec::new();
    brotli::Decompressor::new(packed, 4096).read_to_end(&mut out)?;
    Ok(out)
}

/// Text of the kind a PDF content stream holds.
fn content_stream(rng: &mut pdfc_bench::Rng, len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 64);
    while out.len() < len {
        let x = rng.next_u64() % 600;
        let y = rng.next_u64() % 800;
        match rng.next_u64() % 4 {
            0 => writeln!(
                out,
                "BT /F1 {} Tf {x} {y} Td (Section {}) Tj ET",
                8 + x % 8,
                y % 97
            ),
            1 => writeln!(out, "{x} {y} m {} {} l S", x + 10, y + 20),
            2 => writeln!(out, "q 1 0 0 1 {x} {y} cm /Im{} Do Q", x % 9),
            _ => writeln!(
                out,
                "{}.{} {}.{} {}.5 rg",
                x % 2,
                y % 10,
                y % 2,
                x % 10,
                x % 2
            ),
        }
        .unwrap();
    }
    out
}

fn inputs() -> Vec<(&'static str, Vec<u8>)> {
    let mut rng = pdfc_bench::Rng::new(2026);
    let mut noise = vec![0u8; 70_000];
    for byte in &mut noise {
        *byte = rng.next_u64() as u8;
    }
    let english = b"It is a truth universally acknowledged, that a single man in possession \
        of a good fortune, must be in want of a wife. However little known the feelings or \
        views of such a man may be on his first entering a neighbourhood, this truth is so \
        well fixed in the minds of the surrounding families. "
        .repeat(40);
    vec![
        ("empty", Vec::new()),
        ("one byte", b"x".to_vec()),
        ("zeros", vec![0; 300_000]),
        ("content stream", content_stream(&mut rng, 400_000)),
        ("long content stream", content_stream(&mut rng, 2_600_000)),
        ("english", english),
        ("noise", noise),
    ]
}

#[test]
fn the_reference_decoder_reads_what_we_write() {
    for (name, input) in inputs() {
        let packed = pdfc_brotli::compress(&input);
        let back = reference_decompress(&packed).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert!(back == input, "{name}");
        // Our own decoder too, with and without the large window.
        assert!(
            pdfc_brotli::decompress(&packed, input.len()).as_deref() == Ok(&input[..]),
            "{name}"
        );
        assert!(
            pdfc_brotli::decompress_large_window(&packed, input.len()).as_deref() == Ok(&input[..]),
            "{name}"
        );
    }
}

#[test]
fn we_read_what_the_reference_encoder_writes() {
    for (name, input) in inputs() {
        for (quality, window_bits) in [(0, 10), (1, 16), (4, 18), (5, 22), (9, 24), (11, 24)] {
            if quality == 11 && input.len() > 1_000_000 {
                continue;
            }
            let packed = reference_compress(&input, quality, window_bits, false);
            let back = pdfc_brotli::decompress(&packed, input.len());
            assert!(
                back.as_deref() == Ok(&input[..]),
                "{name} q{quality} w{window_bits}"
            );
            let back = pdfc_brotli::decompress_large_window(&packed, input.len());
            assert!(
                back.as_deref() == Ok(&input[..]),
                "{name} q{quality} w{window_bits}"
            );
        }
    }
}

#[test]
fn the_large_window() {
    for (name, input) in inputs() {
        for (quality, window_bits) in [(1, 25), (5, 26), (9, 28), (5, 30), (2, 30)] {
            let packed = reference_compress(&input, quality, window_bits, true);
            let back = pdfc_brotli::decompress_large_window(&packed, input.len());
            assert!(
                back.as_deref() == Ok(&input[..]),
                "{name} q{quality} w{window_bits}"
            );
            // RFC 7932 alone has no such window.
            assert!(
                pdfc_brotli::decompress(&packed, input.len()).is_err(),
                "{name} w{window_bits}"
            );
            if !input.is_empty() {
                assert!(pdfc_brotli::decompress_large_window(&packed, input.len() - 1).is_err());
            }
            for cut in [packed.len() / 3, packed.len() - 1] {
                let _ = pdfc_brotli::decompress_large_window(&packed[..cut], input.len());
            }
        }
    }
    // Distances beyond 16 MiB: a block of noise repeated after 40 MiB.
    let mut rng = pdfc_bench::Rng::new(7);
    let mut far = vec![0u8; 42 << 20];
    for byte in &mut far[..1 << 20] {
        *byte = rng.next_u64() as u8;
    }
    let (head, tail) = far.split_at_mut(41 << 20);
    tail.copy_from_slice(&head[..1 << 20]);
    let packed = reference_compress(&far, 5, 28, true);
    assert!(
        packed.len() < 3 << 20,
        "the far copy was found: {}",
        packed.len()
    );
    let back = pdfc_brotli::decompress_large_window(&packed, far.len());
    assert_eq!(back.as_deref(), Ok(&far[..]));
}

/// How dense our encoder is beside DEFLATE and the reference encoder, on
/// the kind of data PDF streams hold. Printed with `--nocapture`.
#[test]
fn density() {
    for (name, input) in inputs().into_iter().filter(|(_, input)| input.len() > 1000) {
        let ours = pdfc_brotli::compress(&input).len();
        let deflate = pdfc_flate::zlib_compress(&input, 6).len();
        let reference = reference_compress(&input, 5, 22, false).len();
        println!(
            "{name}: {} bytes; pdfc-brotli {ours}, zlib level 6 {deflate}, reference quality 5 {reference}",
            input.len()
        );
        // Never much worse than stored, and near DEFLATE on what compresses.
        assert!(ours <= input.len() + input.len() / 1000 + 16, "{name}");
        assert!(
            ours as f64 <= deflate as f64 * 1.25 + 64.0,
            "{name}: {ours} against {deflate}"
        );
    }
}

/// The stored bytes of every stream that is not part of the file's own
/// layout, decoded.
fn decoded_streams(document: &pdfc_core::Document<'_>) -> Vec<(pdfc_core::ObjectId, Vec<u8>)> {
    document
        .objects
        .iter()
        .filter_map(|(&id, object)| {
            let stream = object.as_stream().ok()?;
            if stream.dict.has_type(b"XRef") || stream.dict.has_type(b"ObjStm") {
                return None;
            }
            match stream.decoded_content() {
                Ok(pdfc_core::Decoded::Data(data)) => Some((id, data)),
                other => panic!("stream {id:?} does not decode: {other:?}"),
            }
        })
        .collect()
}

#[test]
fn the_filter_in_a_pdf() {
    use pdfc_core::{Decoded, Dictionary, Object, Stream};
    let mut rng = pdfc_bench::Rng::new(5);
    let content = content_stream(&mut rng, 50_000);

    // A stream that the reference encoder compressed, large window too.
    for (window_bits, large) in [(22, false), (27, true)] {
        let packed = reference_compress(&content, 9, window_bits, large);
        let mut dict = Dictionary::new();
        dict.set("Filter", Object::name("BrotliDecode"));
        let stream = Stream::new(dict, packed);
        assert!(matches!(stream.decoded_content(), Ok(Decoded::Data(data)) if data == content));
    }

    // With a predictor, as for FlateDecode: rows of four bytes, each
    // stored as its difference from the row above (PNG "Up").
    let rows: Vec<[u8; 4]> = (0..2000u32)
        .map(|row| [(row / 7) as u8, 3, (row % 5) as u8, 9])
        .collect();
    let plain: Vec<u8> = rows.iter().flatten().copied().collect();
    let mut predicted = Vec::new();
    let mut above = [0u8; 4];
    for row in &rows {
        predicted.push(2);
        predicted.extend((0..4).map(|index| row[index].wrapping_sub(above[index])));
        above = *row;
    }
    let mut params = Dictionary::new();
    params.set("Predictor", 12);
    params.set("Columns", 4);
    let mut dict = Dictionary::new();
    dict.set("Filter", Object::name("BrotliDecode"));
    dict.set("DecodeParms", params);
    let stream = Stream::new(dict, pdfc_brotli::compress(&predicted));
    assert!(matches!(stream.decoded_content(), Ok(Decoded::Data(data)) if data == plain));

    // Our own compression of a stream, read back by the reference decoder.
    let mut stream = Stream::new(Dictionary::new(), content.clone());
    stream.compress_brotli();
    assert_eq!(
        stream.dict.get(b"Filter").unwrap().as_name().unwrap(),
        b"BrotliDecode"
    );
    assert!(stream.content.len() * 3 < content.len());
    assert_eq!(reference_decompress(&stream.content).unwrap(), content);
    // Noise is left as it is.
    let mut noise = vec![0u8; 4000];
    for byte in &mut noise {
        *byte = rng.next_u64() as u8;
    }
    let mut stream = Stream::new(Dictionary::new(), noise);
    stream.compress_brotli();
    assert!(!stream.dict.has(b"Filter"));

    // Damaged and oversized data is an error, not a panic.
    let packed = pdfc_brotli::compress(&content);
    let mut dict = Dictionary::new();
    dict.set("Filter", Object::name("BrotliDecode"));
    let stream = Stream::new(dict.clone(), packed[..packed.len() / 2].to_vec());
    assert!(stream.decoded_content().is_err());
    let options = pdfc_core::DecodeOptions { max_output: 1000 };
    assert!(Stream::new(dict, packed).decode(&options).is_err());
}

#[test]
fn a_document_recompressed_with_brotli() {
    use pdfc_ops::pdf20::{
        DeveloperExtension, compress_streams_with_brotli, read_extensions, upgrade,
    };
    let original = pdfc_bench::text_pdf(40, false);
    let mut document = pdfc_core::Document::load(&original).unwrap();
    let before = decoded_streams(&document);

    // The filter is an extension to PDF 2.0: an older document is refused.
    if !document.effective_version().starts_with('2') {
        assert!(compress_streams_with_brotli(&mut document).is_err());
        upgrade(&mut document).unwrap();
    }
    let report = compress_streams_with_brotli(&mut document).unwrap();
    assert!(report.streams >= 40, "{report:?}");
    assert!(report.bytes_after < report.bytes_before, "{report:?}");
    assert!(read_extensions(&document).contains(&DeveloperExtension::brotli()));
    // A second run finds nothing left to do.
    assert_eq!(
        compress_streams_with_brotli(&mut document).unwrap().streams,
        0
    );

    for modern in [false, true] {
        let saved = if modern {
            document.save_modern()
        } else {
            document.save()
        };
        let reloaded = pdfc_core::Document::load(&saved).unwrap();
        assert!(reloaded.xref_recovery.is_none());
        let after = decoded_streams(&reloaded);
        // Metadata may have been rewritten by the upgrade; every stream
        // that was there before decodes to what it held.
        for (id, data) in &before {
            if let Some((_, now)) = after.iter().find(|(other, _)| other == id) {
                let is_metadata = reloaded
                    .get_object(*id)
                    .ok()
                    .and_then(|object| object.as_stream().ok())
                    .is_some_and(|stream| stream.dict.has_type(b"Metadata"));
                assert!(is_metadata || now == data, "stream {id:?}");
            }
        }
        assert_eq!(reloaded.page_ids().len(), 40);
        assert!(read_extensions(&reloaded).contains(&DeveloperExtension::brotli()));
        if let Ok(folder) = std::env::var("PDFC_BROTLI_OUT") {
            let name = if modern {
                "brotli-modern.pdf"
            } else {
                "brotli.pdf"
            };
            std::fs::write(std::path::Path::new(&folder).join(name), &saved).unwrap();
        }
    }
    println!("{report:?}, file {} bytes before", original.len());
}
