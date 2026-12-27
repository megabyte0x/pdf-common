//! Hostile input: truncated, bit-flipped and spliced files must never
//! panic in load, `get_pages`, decode or save. Bounded, seeded loops.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::crypt::{Scheme, encrypt_document};
use common::{
    Entry, PdfBuilder, Rng, XrefStreamOptions, minimal_pdf, object_stream, sample_document,
};
use pdfc_core::{DecodeOptions, Document, LoadOptions, Object};

/// Seed files covering the main code paths.
fn seeds() -> Vec<(&'static str, Vec<u8>)> {
    let sample = sample_document(3);
    let mut b = PdfBuilder::new("1.5");
    let (data, first) = object_stream(&[
        (1, b"<</Type /Catalog /Pages 2 0 R>>"),
        (2, b"<</Type /Pages /Kids [3 0 R] /Count 1>>"),
        (3, b"<</Type /Page /Parent 2 0 R /Contents 5 0 R>>"),
    ]);
    b.stream(
        4,
        &format!("/Type /ObjStm /N 3 /First {first} /Filter /FlateDecode"),
        &pdfc_flate::zlib_compress(&data, 6),
    );
    b.stream(
        5,
        "/Filter [/ASCIIHexDecode /FlateDecode] /DecodeParms [null <</Predictor 12 /Columns 4>>]",
        &common::hex_encode(&pdfc_flate::zlib_compress(
            &common::png_encode(b"0123456789abcdef", 4, 1, None),
            6,
        )),
    );
    let entries = vec![
        (0, Entry::Free(0, 65535)),
        (1, Entry::Compressed(4, 0)),
        (2, Entry::Compressed(4, 1)),
        (3, Entry::Compressed(4, 2)),
        (4, Entry::InUse(b.offsets[&4].0, 0)),
        (5, Entry::InUse(b.offsets[&5].0, 0)),
    ];
    let xref = b.xref_stream(
        6,
        &entries,
        "/Size 7 /Root 1 0 R",
        XrefStreamOptions {
            png_filter: Some(2),
            ..XrefStreamOptions::default()
        },
    );
    let handmade = b.finish(xref);
    vec![
        ("minimal", minimal_pdf()),
        ("classic", sample.save()),
        ("modern", sample.save_modern()),
        ("xref-stream", handmade),
        (
            "rc4",
            encrypt_document(&sample_document(1), Scheme::Rc4_128, b"", b"o", true),
        ),
        (
            "aes128-locked",
            encrypt_document(&sample_document(1), Scheme::Aes128, b"pw", b"o", true),
        ),
    ]
}

/// Everything a caller might do with an untrusted file.
fn exercise(bytes: &[u8]) {
    let options = LoadOptions {
        max_stream_decode: 1 << 20,
        max_total_decode: 4 << 20,
        ..LoadOptions::default()
    };
    let Ok(mut doc) = Document::load_with(bytes, &options) else {
        return;
    };
    let _ = doc.get_pages();
    let _ = doc.catalog();
    let limits = DecodeOptions {
        max_output: 1 << 20,
    };
    for object in doc.objects.values() {
        if let Object::Stream(stream) = object {
            let _ = stream.decode(&limits);
        }
    }
    if doc.is_encrypted() {
        let _ = doc.decrypt(b"pw");
    }
    for saved in [doc.save(), doc.save_modern()] {
        if let Ok(again) = Document::load_with(&saved, &options) {
            let _ = again.get_pages();
        }
    }
}

#[test]
fn every_truncation_of_small_files() {
    for (name, bytes) in seeds() {
        let step = (bytes.len() / 400).max(1);
        for len in (0..bytes.len()).step_by(step) {
            exercise(&bytes[..len]);
        }
        assert_ne!(name, "");
    }
}

#[test]
fn aes256_file_mutations() {
    // Each load of a revision 6 file runs the Algorithm 2.B hash, so this
    // loop is kept short.
    let bytes = encrypt_document(&sample_document(1), Scheme::Aes256, b"", b"o", true);
    let mut rng = Rng::new(256);
    for _ in 0..40 {
        let mut mutated = bytes.clone();
        let at = rng.below(mutated.len());
        mutated[at] ^= 1 << rng.below(8);
        exercise(&mutated);
    }
    for len in (0..bytes.len()).step_by(bytes.len() / 20) {
        exercise(&bytes[..len]);
    }
}

#[test]
fn random_bit_flips() {
    let mut rng = Rng::new(0x5EED);
    for (_, bytes) in seeds() {
        for _ in 0..600 {
            let mut mutated = bytes.clone();
            for _ in 0..=rng.below(4) {
                let at = rng.below(mutated.len());
                mutated[at] ^= 1 << rng.below(8);
            }
            exercise(&mutated);
        }
    }
}

#[test]
fn random_byte_replacement_and_splicing() {
    // Tokens that steer the parser into interesting states.
    const TOKENS: &[&[u8]] = &[
        b"<<",
        b">>",
        b"[",
        b"]",
        b"(",
        b")",
        b"\\",
        b"/",
        b"%",
        b"obj",
        b"endobj",
        b"stream\n",
        b"endstream",
        b"xref",
        b"trailer",
        b"startxref",
        b"R",
        b"0",
        b"99999999999",
        b"-1",
        b"/Length 999999",
        b"/Prev 0",
        b"/Filter /LZWDecode",
        b"/N 9999",
        b"/W [9 9 9]",
        b"/Kids [1 0 R]",
        b"%%EOF",
        b"\x00",
        b"\xFF",
    ];
    let mut rng = Rng::new(0x0BAD_C0DE);
    for (_, bytes) in seeds() {
        for _ in 0..600 {
            let mut mutated = bytes.clone();
            for _ in 0..=rng.below(3) {
                let at = rng.below(mutated.len());
                match rng.below(4) {
                    0 => mutated[at] = rng.byte(),
                    1 => {
                        let token = TOKENS[rng.below(TOKENS.len())];
                        mutated.splice(at..at, token.iter().copied());
                    }
                    2 => {
                        let end = (at + 1 + rng.below(64)).min(mutated.len());
                        mutated.drain(at..end);
                    }
                    _ => {
                        // Duplicate a chunk elsewhere (repeated objects).
                        let end = (at + rng.below(200)).min(mutated.len());
                        let chunk = mutated[at..end].to_vec();
                        let to = rng.below(mutated.len());
                        mutated.splice(to..to, chunk);
                    }
                }
                if mutated.is_empty() {
                    break;
                }
            }
            exercise(&mutated);
        }
    }
}

#[test]
fn random_garbage_with_header() {
    let mut rng = Rng::new(77);
    for _ in 0..200 {
        let mut bytes = b"%PDF-1.7\n".to_vec();
        let len = rng.below(2000);
        bytes.extend(rng.bytes(len));
        exercise(&bytes);
    }
}

#[test]
fn pathological_structures_terminate() {
    // A long run of "obj" keywords with no objects.
    let mut bytes = b"%PDF-1.4\n".to_vec();
    bytes.extend(b"1 0 obj ".repeat(20_000));
    exercise(&bytes);
    // Many tiny objects.
    let mut b = PdfBuilder::new("1.4");
    for n in 1..=5000 {
        b.object(n, 0, b"null");
    }
    exercise(&b.out);
    // An array opened many times without closing.
    let mut bytes = b"%PDF-1.4\n1 0 obj\n".to_vec();
    bytes.extend(vec![b'['; 100_000]);
    exercise(&bytes);
    // Deeply nested dictionaries in the trailer.
    let mut bytes = minimal_pdf();
    let at = bytes.windows(7).position(|w| w == b"trailer").unwrap() + 8;
    let deep = b"<</A ".repeat(5000);
    bytes.splice(at..at, deep);
    exercise(&bytes);
}
