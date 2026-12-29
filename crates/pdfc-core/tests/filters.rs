//! Stream filters (ISO 32000-1 §7.4): every standard filter, predictors,
//! filter chains, image codecs and output limits.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::{
    Rng, ascii85_encode, hex_encode, lzw_encode, png_encode, runlength_encode, tiff_encode_8,
    tiff_encode_16, tiff_encode_bits,
};
use pdfc_core::{DecodeOptions, Decoded, Dictionary, Error, Object, Stream};

fn stream(
    filter: Object<'static>,
    params: Option<Object<'static>>,
    content: Vec<u8>,
) -> Stream<'static> {
    let mut dict = Dictionary::new();
    dict.set("Filter", filter);
    if let Some(params) = params {
        dict.set("DecodeParms", params);
    }
    Stream::new(dict, content)
}

fn decode(
    filter: &str,
    params: Option<Dictionary<'static>>,
    content: Vec<u8>,
) -> pdfc_core::Result<Vec<u8>> {
    let s = stream(
        Object::name(filter),
        params.map(Object::Dictionary),
        content,
    );
    s.decoded_content()
        .map(|d| d.into_data().expect("not an image"))
}

fn decode_capped(filter: &str, content: Vec<u8>, max_output: usize) -> pdfc_core::Result<Decoded> {
    stream(Object::name(filter), None, content).decode(&DecodeOptions { max_output })
}

fn params<const N: usize>(entries: [(&str, i64); N]) -> Dictionary<'static> {
    entries
        .into_iter()
        .map(|(k, v)| (k, Object::Integer(v)))
        .collect()
}

fn samples() -> Vec<Vec<u8>> {
    let mut rng = Rng::new(7);
    vec![
        Vec::new(),
        b"a".to_vec(),
        b"BT /F1 12 Tf 72 712 Td (Hello, world) Tj ET".repeat(40),
        vec![0; 5000],
        rng.bytes(3000),
        (0..20_000).map(|i| (i % 7) as u8).collect(),
        (0..=255).collect(),
    ]
}

// ----- FlateDecode ------------------------------------------------------------------

#[test]
fn flate_round_trip() {
    for data in samples() {
        for level in [0, 1, 6, 9] {
            let encoded = pdfc_flate::zlib_compress(&data, level);
            assert_eq!(decode("FlateDecode", None, encoded).unwrap(), data);
        }
    }
}

#[test]
fn flate_tolerates_raw_deflate_bad_checksum_and_truncation() {
    let data = b"stream contents ".repeat(100);
    // Raw DEFLATE without the zlib header.
    assert_eq!(
        decode("FlateDecode", None, pdfc_flate::deflate(&data, 6)).unwrap(),
        data
    );
    // A wrong Adler-32 trailer.
    let mut encoded = pdfc_flate::zlib_compress(&data, 6);
    let n = encoded.len();
    encoded[n - 1] ^= 0xFF;
    assert_eq!(decode("FlateDecode", None, encoded.clone()).unwrap(), data);
    // Missing trailer and a cut-off body yield a prefix.
    encoded.truncate(n - 4);
    assert_eq!(decode("FlateDecode", None, encoded.clone()).unwrap(), data);
    encoded.truncate(n / 2);
    let partial = decode("FlateDecode", None, encoded).unwrap();
    assert!(data.starts_with(&partial));
}

#[test]
fn flate_corrupt_data_is_a_filter_error() {
    let result = decode(
        "FlateDecode",
        None,
        vec![0x78, 0x9C, 0xFF, 0xFF, 0xFF, 0xFF],
    );
    assert!(
        matches!(
            result,
            Err(Error::Filter {
                filter: "FlateDecode",
                ..
            })
        ),
        "{result:?}"
    );
}

#[test]
fn flate_with_png_predictors() {
    let mut rng = Rng::new(11);
    for (colors, bits, columns) in [
        (1_usize, 8_usize, 17_usize),
        (3, 8, 10),
        (4, 8, 3),
        (1, 16, 9),
        (2, 16, 4),
        (1, 1, 37),
        (3, 4, 5),
        (1, 2, 11),
    ] {
        let row = (colors * bits * columns).div_ceil(8);
        let bpp = (colors * bits).div_ceil(8);
        let data = rng.bytes(row * 13);
        // Predictor 10..=14 name one algorithm, 15 is "optimum"; in every
        // case each row carries its own filter type byte.
        for predictor in 10..=15 {
            for filter in [Some(0), Some(1), Some(2), Some(3), Some(4), None] {
                let encoded = pdfc_flate::zlib_compress(&png_encode(&data, row, bpp, filter), 6);
                let p = params([
                    ("Predictor", predictor),
                    ("Colors", colors as i64),
                    ("BitsPerComponent", bits as i64),
                    ("Columns", columns as i64),
                ]);
                assert_eq!(
                    decode("FlateDecode", Some(p), encoded).unwrap(),
                    data,
                    "colors {colors} bits {bits} predictor {predictor} filter {filter:?}"
                );
            }
        }
    }
}

#[test]
fn png_predictor_pads_a_short_final_row() {
    let data: Vec<u8> = (1..=10).collect();
    let mut encoded = png_encode(&data, 4, 1, Some(0));
    // Rows of 4: the last one has only 2 bytes ([0, 9, 10, 0, 0] -> cut).
    encoded.truncate(encoded.len() - 2);
    let p = params([("Predictor", 12), ("Columns", 4)]);
    let out = decode(
        "FlateDecode",
        Some(p),
        pdfc_flate::zlib_compress(&encoded, 6),
    )
    .unwrap();
    assert_eq!(out, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 0, 0]);
}

#[test]
fn png_predictor_errors() {
    let encoded = pdfc_flate::zlib_compress(&[5, 1, 2, 3], 6);
    let p = params([("Predictor", 12), ("Columns", 3)]);
    assert!(matches!(
        decode("FlateDecode", Some(p), encoded.clone()),
        Err(Error::Filter {
            filter: "Predictor",
            ..
        })
    ));
    for bad in [
        params([("Predictor", 12), ("Columns", 0)]),
        params([("Predictor", 12), ("Colors", 0)]),
        params([("Predictor", 12), ("Colors", 33)]),
        params([("Predictor", 12), ("BitsPerComponent", 3)]),
        params([("Predictor", 2), ("BitsPerComponent", 32)]),
        params([("Predictor", 12), ("Columns", 1 << 25)]),
    ] {
        assert!(
            matches!(
                decode("FlateDecode", Some(bad.clone()), encoded.clone()),
                Err(Error::Filter { .. })
            ),
            "{bad:?}"
        );
    }
    // The largest accepted parameters: the row size (64 MiB) fits a 32-bit
    // `usize`, and a short stream is an error or a short result, never a
    // panic, for both predictor families.
    for predictor in [2, 12] {
        let p = params([
            ("Predictor", predictor),
            ("Colors", 32),
            ("BitsPerComponent", 16),
            ("Columns", 1 << 23),
        ]);
        let _ = decode("FlateDecode", Some(p), encoded.clone());
    }
    // Predictor 1 and unknown values are the identity.
    for identity in [1, 3, 9, 16, -4] {
        let p = params([("Predictor", identity), ("Columns", 0)]);
        assert_eq!(
            decode("FlateDecode", Some(p), encoded.clone()).unwrap(),
            [5, 1, 2, 3]
        );
    }
}

#[test]
fn tiff_predictor_2() {
    let mut rng = Rng::new(3);
    // 8-bit components.
    for (colors, columns) in [(1, 20), (3, 7), (4, 5)] {
        let row = colors * columns;
        let data = rng.bytes(row * 9);
        let encoded = pdfc_flate::zlib_compress(&tiff_encode_8(&data, row, colors), 6);
        let p = params([
            ("Predictor", 2),
            ("Colors", colors as i64),
            ("Columns", columns as i64),
        ]);
        assert_eq!(decode("FlateDecode", Some(p), encoded).unwrap(), data);
    }
    // 16-bit components.
    for (colors, columns) in [(1, 6), (3, 4)] {
        let row = colors * columns * 2;
        let data = rng.bytes(row * 5);
        let encoded = pdfc_flate::zlib_compress(&tiff_encode_16(&data, row, colors), 6);
        let p = params([
            ("Predictor", 2),
            ("Colors", colors as i64),
            ("Columns", columns as i64),
            ("BitsPerComponent", 16),
        ]);
        assert_eq!(decode("FlateDecode", Some(p), encoded).unwrap(), data);
    }
    // Sub-byte components.
    for (bits, colors, columns) in [
        (1_usize, 1_usize, 16_usize),
        (2, 1, 12),
        (4, 3, 4),
        (4, 1, 6),
    ] {
        let row = (bits * colors * columns).div_ceil(8);
        let data = rng.bytes(row * 6);
        let encoded = tiff_encode_bits(&data, row, colors, columns, bits);
        let encoded = pdfc_flate::zlib_compress(&encoded, 6);
        let p = params([
            ("Predictor", 2),
            ("Colors", colors as i64),
            ("Columns", columns as i64),
            ("BitsPerComponent", bits as i64),
        ]);
        assert_eq!(
            decode("FlateDecode", Some(p), encoded).unwrap(),
            data,
            "bits {bits} colors {colors}"
        );
    }
}

// ----- LZWDecode --------------------------------------------------------------------

#[test]
fn lzw_specification_example() {
    // ISO 32000-1 §7.4.4.2, Example 2: the codes 256 45 258 258 65 259 66
    // 257 for "-----A---B" packed into 9-bit codes.
    let encoded = vec![0x80, 0x0B, 0x60, 0x50, 0x22, 0x0C, 0x0C, 0x85, 0x01];
    assert_eq!(
        decode("LZWDecode", None, encoded.clone()).unwrap(),
        b"-----A---B"
    );
    assert_eq!(lzw_encode(b"-----A---B", true), encoded);
}

#[test]
fn lzw_round_trip_with_early_change_1_and_0() {
    for data in samples() {
        // Default /EarlyChange is 1.
        assert_eq!(
            decode("LZWDecode", None, lzw_encode(&data, true)).unwrap(),
            data,
            "default early change, len {}",
            data.len()
        );
        for early in [1, 0] {
            let p = params([("EarlyChange", early)]);
            assert_eq!(
                decode("LZWDecode", Some(p), lzw_encode(&data, early == 1)).unwrap(),
                data,
                "early change {early}, len {}",
                data.len()
            );
        }
    }
}

#[test]
fn lzw_early_change_mismatch_is_detected_or_differs() {
    // Long enough to cross the 9 -> 10 bit switch.
    let data: Vec<u8> = (0..4000_u32).map(|i| (i * 31 % 251) as u8).collect();
    let p = params([("EarlyChange", 0)]);
    let result = decode("LZWDecode", Some(p), lzw_encode(&data, true));
    assert!(result.map_or(true, |out| out != data));
}

#[test]
fn lzw_with_png_predictor_and_inline_abbreviation() {
    let data = Rng::new(5).bytes(12 * 8);
    let encoded = lzw_encode(&png_encode(&data, 12, 3, None), true);
    let p = params([("Predictor", 15), ("Colors", 3), ("Columns", 4)]);
    assert_eq!(decode("LZW", Some(p), encoded).unwrap(), data);
}

#[test]
fn lzw_without_eod_and_with_invalid_codes() {
    let mut encoded = lzw_encode(b"abcabcabcabc", true);
    encoded.truncate(encoded.len() - 2);
    let out = decode("LZWDecode", None, encoded).unwrap();
    assert!(b"abcabcabcabc".starts_with(&out));
    // First code (after the implicit start) refers to an undefined entry.
    // 9-bit code 300 = 0b100101100.
    let invalid = vec![0b1001_0110, 0b0000_0000];
    assert!(matches!(
        decode("LZWDecode", None, invalid),
        Err(Error::Filter {
            filter: "LZWDecode",
            ..
        })
    ));
}

// ----- ASCIIHexDecode ----------------------------------------------------------------

#[test]
fn ascii_hex() {
    for data in samples() {
        assert_eq!(
            decode("ASCIIHexDecode", None, hex_encode(&data)).unwrap(),
            data
        );
    }
    assert_eq!(
        decode("ASCIIHexDecode", None, b"48 65\n6c6C\t6F>ignored".to_vec()).unwrap(),
        b"Hello"
    );
    // Odd final digit padded with 0; missing '>' accepted.
    assert_eq!(decode("AHx", None, b"ABC".to_vec()).unwrap(), [0xAB, 0xC0]);
    assert!(matches!(
        decode("ASCIIHexDecode", None, b"4G>".to_vec()),
        Err(Error::Filter {
            filter: "ASCIIHexDecode",
            ..
        })
    ));
}

// ----- ASCII85Decode ----------------------------------------------------------------

#[test]
fn ascii85_round_trip() {
    for data in samples() {
        for len in [
            data.len(),
            data.len().saturating_sub(1),
            data.len().saturating_sub(2),
            data.len().saturating_sub(3),
        ] {
            let part = &data[..len];
            assert_eq!(
                decode("ASCII85Decode", None, ascii85_encode(part)).unwrap(),
                part
            );
        }
    }
}

#[test]
fn ascii85_vectors() {
    // "Man " -> "9jqo^" (the classic base-85 example).
    assert_eq!(
        decode("ASCII85Decode", None, b"9jqo^~>".to_vec()).unwrap(),
        b"Man "
    );
    assert_eq!(ascii85_encode(b"Man "), b"9jqo^~>");
    // 'z' for four zero bytes, only between groups.
    assert_eq!(
        decode("ASCII85Decode", None, b"z9jqo^z~>".to_vec()).unwrap(),
        b"\0\0\0\0Man \0\0\0\0"
    );
    // The optional "<~" prefix, white space anywhere, data after "~>".
    assert_eq!(
        decode("A85", None, b"<~9j qo\n^~> trailing junk !!".to_vec()).unwrap(),
        b"Man "
    );
    // A final partial group: "9jqo" -> "Man".
    assert_eq!(
        decode("ASCII85Decode", None, b"9jqo~>".to_vec()).unwrap(),
        b"Man"
    );
    // Missing "~>" is tolerated.
    assert_eq!(
        decode("ASCII85Decode", None, b"9jqo^".to_vec()).unwrap(),
        b"Man "
    );
    // "s8W-!" is the largest group, 0xFFFFFFFF.
    assert_eq!(
        decode("ASCII85Decode", None, b"s8W-!~>".to_vec()).unwrap(),
        [0xFF; 4]
    );
}

#[test]
fn ascii85_errors() {
    for bad in [
        &b"9jq{o^~>"[..],
        b"9~>",
        b"uuuuu~>",
        b"s8W-\"~>",
        b"9jzqo~>",
    ] {
        assert!(
            matches!(
                decode("ASCII85Decode", None, bad.to_vec()),
                Err(Error::Filter {
                    filter: "ASCII85Decode",
                    ..
                })
            ),
            "{:?}",
            String::from_utf8_lossy(bad)
        );
    }
}

// ----- RunLengthDecode ----------------------------------------------------------------

#[test]
fn run_length() {
    for data in samples() {
        assert_eq!(
            decode("RunLengthDecode", None, runlength_encode(&data)).unwrap(),
            data
        );
    }
    // Literal run of 3, repeat run of 4, EOD; bytes after EOD ignored.
    assert_eq!(
        decode(
            "RL",
            None,
            vec![2, b'a', b'b', b'c', 253, b'x', 128, 0, b'z']
        )
        .unwrap(),
        b"abcxxxx"
    );
    // Missing EOD and truncated runs.
    assert_eq!(
        decode("RunLengthDecode", None, vec![4, b'a', b'b']).unwrap(),
        b"ab"
    );
    assert_eq!(decode("RunLengthDecode", None, vec![200]).unwrap(), b"");
    // The longest runs.
    assert_eq!(
        decode("RunLengthDecode", None, vec![129, 7]).unwrap(),
        vec![7; 128]
    );
    let mut literal = vec![127];
    literal.extend(0..128);
    assert_eq!(
        decode("RunLengthDecode", None, literal).unwrap(),
        (0..128).collect::<Vec<u8>>()
    );
}

// ----- chains, image codecs, unknown filters ------------------------------------------

#[test]
fn filter_chains_with_aligned_params() {
    let data = Rng::new(9).bytes(6 * 20);
    let predicted = png_encode(&data, 6, 3, None);
    let flate = pdfc_flate::zlib_compress(&predicted, 6);
    let encoded = ascii85_encode(&hex_encode(&flate));
    let s = stream(
        Object::Array(vec![
            Object::name("ASCII85Decode"),
            Object::name("ASCIIHexDecode"),
            Object::name("FlateDecode"),
        ]),
        Some(Object::Array(vec![
            Object::Null,
            Object::Null,
            Object::Dictionary(params([("Predictor", 12), ("Colors", 3), ("Columns", 2)])),
        ])),
        encoded,
    );
    assert_eq!(s.filters().len(), 3);
    assert_eq!(s.decoded_content().unwrap(), Decoded::Data(data));
}

#[test]
fn abbreviated_params_key_dp() {
    let data = Rng::new(1).bytes(40);
    let encoded = pdfc_flate::zlib_compress(&png_encode(&data, 4, 1, Some(2)), 6);
    let mut dict = Dictionary::new();
    dict.set("Filter", Object::name("Fl"));
    dict.set("DP", params([("Predictor", 12), ("Columns", 4)]));
    let s = Stream::new(dict, encoded);
    assert_eq!(s.decoded_content().unwrap().into_data().unwrap(), data);
}

#[test]
fn image_filters_end_the_chain() {
    let jpeg = vec![0xFF, 0xD8, 0xFF, 0xD9];
    for (name, canonical) in [
        ("DCTDecode", "DCTDecode"),
        ("DCT", "DCTDecode"),
        ("JPXDecode", "JPXDecode"),
        ("JBIG2Decode", "JBIG2Decode"),
        ("CCITTFaxDecode", "CCITTFaxDecode"),
        ("CCF", "CCITTFaxDecode"),
    ] {
        let s = stream(Object::name(name), None, jpeg.clone());
        assert_eq!(
            s.decoded_content().unwrap(),
            Decoded::Image {
                data: jpeg.clone(),
                filter: canonical.as_bytes().to_vec(),
                params: None,
            },
            "{name}"
        );
    }
    // Earlier filters run first; the image filter's own params come back.
    let ccitt = params([("K", -1), ("Columns", 8)]);
    let s = stream(
        Object::Array(vec![
            Object::name("ASCIIHexDecode"),
            Object::name("FlateDecode"),
            Object::name("CCITTFaxDecode"),
        ]),
        Some(Object::Array(vec![
            Object::Null,
            Object::Null,
            Object::Dictionary(ccitt.clone()),
        ])),
        hex_encode(&pdfc_flate::zlib_compress(b"fax data", 6)),
    );
    match s.decoded_content().unwrap() {
        Decoded::Image {
            data,
            filter,
            params,
        } => {
            assert_eq!(data, b"fax data");
            assert_eq!(filter, b"CCITTFaxDecode");
            assert_eq!(params, Some(ccitt));
        }
        other @ Decoded::Data(_) => panic!("expected an image, got {other:?}"),
    }
    assert_eq!(
        stream(Object::name("DCTDecode"), None, jpeg)
            .decoded_content()
            .unwrap()
            .into_data(),
        None
    );
}

#[test]
fn unfiltered_unknown_and_crypt() {
    let s = Stream::new(Dictionary::new(), b"plain".to_vec());
    assert_eq!(s.filters(), [] as [&[u8]; 0]);
    assert_eq!(
        s.decoded_content().unwrap(),
        Decoded::Data(b"plain".to_vec())
    );
    assert!(matches!(
        decode("NoSuchDecode", None, b"x".to_vec()),
        Err(Error::Unsupported(_))
    ));
    assert_eq!(decode("Crypt", None, b"same".to_vec()).unwrap(), b"same");
    // A non-name /Filter is treated as no filter.
    let s = stream(Object::Integer(3), None, b"raw".to_vec());
    assert_eq!(s.decoded_content().unwrap(), Decoded::Data(b"raw".to_vec()));
}

// ----- limits ------------------------------------------------------------------------

#[test]
fn every_filter_honours_the_output_cap() {
    let data = vec![b'A'; 10_000];
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("FlateDecode", pdfc_flate::zlib_compress(&data, 9)),
        ("LZWDecode", lzw_encode(&data, true)),
        ("ASCIIHexDecode", hex_encode(&data)),
        ("ASCII85Decode", ascii85_encode(&data)),
        ("RunLengthDecode", runlength_encode(&data)),
    ];
    for (filter, encoded) in cases {
        assert!(
            matches!(
                decode_capped(filter, encoded.clone(), 1000),
                Err(Error::Limit(_))
            ),
            "{filter}"
        );
        assert_eq!(
            decode_capped(filter, encoded, 10_000).unwrap(),
            Decoded::Data(data.clone()),
            "{filter} at exactly the cap"
        );
    }
    // ASCII85 'z' groups.
    assert!(matches!(
        decode_capped("ASCII85Decode", b"zzzz~>".to_vec(), 15),
        Err(Error::Limit(_))
    ));
    // Unfiltered content above the cap.
    let s = Stream::new(Dictionary::new(), vec![0; 100]);
    assert!(matches!(
        s.decode(&DecodeOptions { max_output: 99 }),
        Err(Error::Limit(_))
    ));
    // A PNG predictor whose padded output would exceed the cap.
    let p = params([("Predictor", 12), ("Columns", 1000)]);
    let s = stream(
        Object::name("FlateDecode"),
        Some(Object::Dictionary(p)),
        pdfc_flate::zlib_compress(&[0, 1, 2], 6),
    );
    assert!(matches!(
        s.decode(&DecodeOptions { max_output: 500 }),
        Err(Error::Limit(_))
    ));
    assert_eq!(
        DecodeOptions::default().max_output,
        pdfc_core::DEFAULT_MAX_DECODED_STREAM
    );
}

// ----- Stream helpers ------------------------------------------------------------------

#[test]
fn stream_compress_and_set_content() {
    let text = b"q 1 0 0 1 0 0 cm Q ".repeat(50);
    let mut s = Stream::new(Dictionary::new(), text.clone());
    assert_eq!(
        s.dict.get(b"Length").unwrap().as_i64().unwrap(),
        text.len() as i64
    );
    s.compress(6);
    assert_eq!(s.filters(), vec![&b"FlateDecode"[..]]);
    assert!(s.content.len() < text.len());
    assert_eq!(
        s.dict.get(b"Length").unwrap().as_i64().unwrap(),
        s.content.len() as i64
    );
    assert_eq!(s.decoded_content().unwrap().into_data().unwrap(), text);
    // Already filtered: untouched.
    let before = s.clone();
    s.compress(9);
    assert_eq!(s, before);
    // Incompressible data stays raw.
    let random = Rng::new(2).bytes(64);
    let mut s = Stream::new(Dictionary::new(), random.clone());
    s.compress(9);
    assert_eq!(s.filters(), [] as [&[u8]; 0]);
    assert_eq!(&*s.content, random);
    s.set_content(b"abc".to_vec());
    assert_eq!(s.dict.get(b"Length").unwrap().as_i64().unwrap(), 3);
}

/// A Brotli stream of "hello hello hello hello\n" written by the reference
/// encoder (quality 5, window 22).
const BROTLI_HELLO: [u8; 16] = [
    0x1b, 0x17, 0x00, 0x00, 0xa4, 0x14, 0x40, 0x72, 0x10, 0x45, 0x94, 0xa9, 0xc3, 0x73, 0xfa, 0x0b,
];

#[cfg(not(feature = "brotli"))]
#[test]
fn brotli_needs_its_feature() {
    // Without the feature the stream is refused with a reason that names
    // it, and the document around it is untouched.
    let error = decode("BrotliDecode", None, BROTLI_HELLO.to_vec()).unwrap_err();
    assert!(matches!(error, Error::Unsupported(reason) if reason.contains("brotli")));

    let mut document = pdfc_core::Document::with_version("2.0");
    let id = document.add_object(stream(
        Object::name("BrotliDecode"),
        None,
        BROTLI_HELLO.to_vec(),
    ));
    let saved = document.save();
    let reloaded = pdfc_core::Document::load(&saved).unwrap();
    let kept = reloaded.get_object(id).unwrap().as_stream().unwrap();
    assert_eq!(&*kept.content, BROTLI_HELLO);
    assert_eq!(kept.filters(), vec![&b"BrotliDecode"[..]]);
}

#[cfg(feature = "brotli")]
#[test]
fn brotli_round_trip_predictor_and_limits() {
    assert_eq!(
        decode("BrotliDecode", None, BROTLI_HELLO.to_vec()).unwrap(),
        b"hello hello hello hello\n"
    );
    for sample in samples() {
        let mut s = Stream::new(Dictionary::new(), sample.clone());
        s.compress_brotli();
        if sample.len() > 200 && sample.iter().all(|&byte| byte == sample[0]) {
            assert_eq!(s.filters(), vec![&b"BrotliDecode"[..]]);
        }
        assert_eq!(s.decoded_content().unwrap().into_data().unwrap(), sample);
        // Already filtered: untouched.
        let before = s.clone();
        s.compress_brotli();
        assert_eq!(s, before);
    }
    // The same predictors as FlateDecode.
    let rows: Vec<u8> = (0..4000u32).map(|i| (i / 40) as u8).collect();
    let predicted = png_encode(&rows, 40, 1, Some(2));
    let packed = {
        let mut s = Stream::new(Dictionary::new(), predicted);
        s.compress_brotli();
        s.content.to_vec()
    };
    assert_eq!(
        decode(
            "BrotliDecode",
            Some(params([("Predictor", 12), ("Columns", 40)])),
            packed.clone()
        )
        .unwrap(),
        rows
    );
    // Too much output and damaged data are errors.
    assert!(matches!(
        decode_capped("BrotliDecode", packed.clone(), 100),
        Err(Error::Limit(_))
    ));
    assert!(matches!(
        decode("BrotliDecode", None, packed[..packed.len() - 3].to_vec()),
        Err(Error::Filter {
            filter: "BrotliDecode",
            ..
        })
    ));
}
