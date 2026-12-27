//! The baseline encoder: every pixel format, subsampling, quality and
//! awkward size; the file structure it writes (ITU-T T.81 Annex B, T.871);
//! and every `EncodeError`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::{
    K1_LUMA, K2_CHROMA, K3_DC_LUMA_BITS, K4_DC_CHROMA_BITS, K5_AC_LUMA_BITS, K6_AC_CHROMA_BITS,
    Rng, ZIGZAG, find, segments, smooth_rgb, to_gray, with_alpha,
};
use pdfc_jpeg::{
    ChromaSubsampling, Coding, DecodeOptions, EncodeError, EncodeLimits, EncodeOptions, MAX_PIXELS,
    OutputFormat, PixelFormat, Scale, decode, encode, encode_progressive, read_info,
};

const SUBSAMPLINGS: [ChromaSubsampling; 3] = [
    ChromaSubsampling::Yuv444,
    ChromaSubsampling::Yuv422,
    ChromaSubsampling::Yuv420,
];

const SIZES: [(u32, u32); 9] = [
    (1, 1),
    (2, 1),
    (1, 2),
    (7, 3),
    (8, 8),
    (9, 17),
    (17, 9),
    (16, 16),
    (33, 31),
];

fn pixels(format: PixelFormat, width: u32, height: u32) -> Vec<u8> {
    let rgb = smooth_rgb(width as usize, height as usize);
    match format {
        PixelFormat::Rgb8 => rgb,
        PixelFormat::Rgba8 => with_alpha(&rgb, &mut Rng::new(u64::from(width * height))),
        PixelFormat::Gray8 => to_gray(&rgb),
    }
}

fn options(quality: u8, subsampling: ChromaSubsampling) -> EncodeOptions {
    EncodeOptions {
        quality,
        subsampling,
        ..EncodeOptions::default()
    }
}

#[test]
fn every_format_subsampling_quality_and_size() {
    for format in [PixelFormat::Rgb8, PixelFormat::Rgba8, PixelFormat::Gray8] {
        for (width, height) in SIZES {
            let input = pixels(format, width, height);
            for subsampling in SUBSAMPLINGS {
                for quality in [1, 25, 50, 85, 100] {
                    for optimize_huffman in [true, false] {
                        let opts = EncodeOptions {
                            optimize_huffman,
                            ..options(quality, subsampling)
                        };
                        let jpeg = encode(&input, width, height, format, &opts).unwrap();
                        let info = read_info(&jpeg).unwrap();
                        let label = format!(
                            "{format:?} {width}x{height} {subsampling:?} q{quality} opt {optimize_huffman}"
                        );
                        assert_eq!(u32::from(info.width), width, "{label}");
                        assert_eq!(u32::from(info.height), height, "{label}");
                        let components = if format == PixelFormat::Gray8 { 1 } else { 3 };
                        assert_eq!(info.components, components, "{label}");
                        assert_eq!(info.bits_per_component, 8, "{label}");
                        assert!(!info.progressive, "{label}");
                        assert_eq!(info.adobe_transform, None, "{label}");
                        assert_eq!(&jpeg[jpeg.len() - 2..], [0xFF, 0xD9], "{label}");
                    }
                }
            }
        }
    }
}

#[test]
fn default_options() {
    let defaults = EncodeOptions::default();
    assert_eq!(defaults.quality, 85);
    assert_eq!(defaults.subsampling, ChromaSubsampling::Yuv444);
    assert_eq!(defaults.density_dpi, None);
    assert!(defaults.optimize_huffman);
    assert_eq!(defaults.restart_interval, 0);
    assert_eq!(ChromaSubsampling::default(), ChromaSubsampling::Yuv444);
    assert_eq!(PixelFormat::Rgba8.bytes_per_pixel(), 4);
    assert_eq!(PixelFormat::Rgb8.bytes_per_pixel(), 3);
    assert_eq!(PixelFormat::Gray8.bytes_per_pixel(), 1);
}

#[test]
fn rgba_output_equals_rgb_output() {
    let mut rng = Rng::new(4);
    for (width, height) in [(1, 1), (13, 7), (40, 24)] {
        let rgb = smooth_rgb(width, height);
        let rgba = with_alpha(&rgb, &mut rng);
        let opaque: Vec<u8> = rgb
            .chunks(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect();
        for subsampling in SUBSAMPLINGS {
            for optimize_huffman in [true, false] {
                let opts = EncodeOptions {
                    optimize_huffman,
                    restart_interval: 2,
                    ..options(77, subsampling)
                };
                let (w, h) = (width as u32, height as u32);
                let from_rgb = encode(&rgb, w, h, PixelFormat::Rgb8, &opts).unwrap();
                assert_eq!(
                    encode(&rgba, w, h, PixelFormat::Rgba8, &opts).unwrap(),
                    from_rgb
                );
                assert_eq!(
                    encode(&opaque, w, h, PixelFormat::Rgba8, &opts).unwrap(),
                    from_rgb
                );
            }
        }
    }
}

#[test]
fn output_is_deterministic() {
    let input = pixels(PixelFormat::Rgb8, 50, 30);
    let opts = options(85, ChromaSubsampling::Yuv420);
    let a = encode(&input, 50, 30, PixelFormat::Rgb8, &opts).unwrap();
    let b = encode(&input, 50, 30, PixelFormat::Rgb8, &opts).unwrap();
    assert_eq!(a, b);
}

#[test]
fn file_structure() {
    let input = pixels(PixelFormat::Rgb8, 20, 12);
    for subsampling in SUBSAMPLINGS {
        let jpeg = encode(&input, 20, 12, PixelFormat::Rgb8, &options(85, subsampling)).unwrap();
        let (segs, _) = segments(&jpeg);
        let order: Vec<u8> = segs.iter().map(|s| s.marker).collect();
        // APP0, DQT, SOF0, DHT, SOS.
        assert_eq!(order, [0xE0, 0xDB, 0xC0, 0xC4, 0xDA], "{subsampling:?}");
        // JFIF 1.01 header right after SOI (T.871 §10.1).
        assert_eq!(segs[0].offset, 2);
        assert_eq!(&segs[0].payload[..5], b"JFIF\0");
        assert_eq!(&segs[0].payload[5..7], [1, 1]);
        // SOF0: precision, height, width, 3 components with sampling factors.
        let sof = &segs[2].payload;
        assert_eq!(sof[0], 8);
        assert_eq!(u16::from_be_bytes([sof[1], sof[2]]), 12);
        assert_eq!(u16::from_be_bytes([sof[3], sof[4]]), 20);
        assert_eq!(sof[5], 3);
        let luma_sampling = match subsampling {
            ChromaSubsampling::Yuv444 => 0x11,
            ChromaSubsampling::Yuv422 => 0x21,
            ChromaSubsampling::Yuv420 => 0x22,
        };
        assert_eq!(&sof[6..9], [1, luma_sampling, 0]);
        assert_eq!(&sof[9..12], [2, 0x11, 1]);
        assert_eq!(&sof[12..15], [3, 0x11, 1]);
        // SOS: all three components, full spectral range, no approximation.
        let sos = &segs[4].payload;
        assert_eq!(sos, &[3, 1, 0x00, 2, 0x11, 3, 0x11, 0, 63, 0]);
    }
    // Greyscale: one component, one quantization table, two Huffman tables.
    let gray = pixels(PixelFormat::Gray8, 9, 9);
    let jpeg = encode(
        &gray,
        9,
        9,
        PixelFormat::Gray8,
        &options(85, ChromaSubsampling::Yuv420),
    )
    .unwrap();
    let (segs, _) = segments(&jpeg);
    let sof = &find(&segs, 0xC0).unwrap().payload;
    assert_eq!(sof.len(), 9);
    assert_eq!(&sof[5..9], [1, 1, 0x11, 0]);
    assert_eq!(find(&segs, 0xDB).unwrap().payload.len(), 65);
    let dht = &find(&segs, 0xC4).unwrap().payload;
    assert_eq!(dht[0], 0x00);
}

/// The two DQT tables in natural order.
fn quant_tables(jpeg: &[u8]) -> Vec<[u8; 64]> {
    let (segs, _) = segments(jpeg);
    let dqt = &find(&segs, 0xDB).unwrap().payload;
    dqt.chunks(65)
        .map(|chunk| {
            assert_eq!(chunk[0] >> 4, 0, "8-bit tables only");
            let mut natural = [0_u8; 64];
            for (zz, &value) in chunk[1..].iter().enumerate() {
                natural[ZIGZAG[zz]] = value;
            }
            natural
        })
        .collect()
}

#[test]
fn quality_scaling_of_tables() {
    let input = pixels(PixelFormat::Rgb8, 8, 8);
    let tables = |quality| {
        quant_tables(
            &encode(
                &input,
                8,
                8,
                PixelFormat::Rgb8,
                &options(quality, ChromaSubsampling::Yuv444),
            )
            .unwrap(),
        )
    };
    // Quality 100: every entry 1.
    assert_eq!(tables(100), vec![[1; 64], [1; 64]]);
    // IJG scaling: q < 50 -> 5000/q percent, else 200 - 2q percent
    // (q = 50 -> 100%, i.e., the unscaled Annex K tables),
    // rounded and clamped to 1..=255.
    for quality in [1_u8, 10, 25, 50, 75, 90] {
        let q = u32::from(quality);
        let scale = if q < 50 { 5000 / q } else { 200 - 2 * q };
        let expect =
            |base: &[u8; 64]| base.map(|b| ((u32::from(b) * scale + 50) / 100).clamp(1, 255) as u8);
        assert_eq!(
            tables(quality),
            vec![expect(&K1_LUMA), expect(&K2_CHROMA)],
            "q{quality}"
        );
    }
    // Quality 0 behaves as 1, above 100 as 100.
    let encode_q = |quality| {
        encode(
            &input,
            8,
            8,
            PixelFormat::Rgb8,
            &options(quality, ChromaSubsampling::Yuv444),
        )
        .unwrap()
    };
    assert_eq!(encode_q(0), encode_q(1));
    assert_eq!(encode_q(101), encode_q(100));
    assert_eq!(encode_q(255), encode_q(100));
}

#[test]
fn higher_quality_means_larger_files() {
    let input = pixels(PixelFormat::Rgb8, 64, 64);
    let size = |quality| {
        encode(
            &input,
            64,
            64,
            PixelFormat::Rgb8,
            &options(quality, ChromaSubsampling::Yuv444),
        )
        .unwrap()
        .len()
    };
    let sizes: Vec<usize> = [5, 30, 60, 90, 100].map(size).to_vec();
    assert!(sizes.windows(2).all(|w| w[0] < w[1]), "{sizes:?}");
    // Subsampling saves space on colour images.
    let sub = |s| {
        encode(&input, 64, 64, PixelFormat::Rgb8, &options(85, s))
            .unwrap()
            .len()
    };
    assert!(sub(ChromaSubsampling::Yuv420) < sub(ChromaSubsampling::Yuv444));
    assert!(sub(ChromaSubsampling::Yuv422) < sub(ChromaSubsampling::Yuv444));
}

#[test]
fn standard_huffman_tables_when_not_optimizing() {
    let input = pixels(PixelFormat::Rgb8, 16, 16);
    let opts = EncodeOptions {
        optimize_huffman: false,
        ..EncodeOptions::default()
    };
    let jpeg = encode(&input, 16, 16, PixelFormat::Rgb8, &opts).unwrap();
    let (segs, _) = segments(&jpeg);
    let dht = &find(&segs, 0xC4).unwrap().payload;
    // Walk the four tables: class/id, 16 counts, symbols.
    let mut pos = 0;
    let mut found = Vec::new();
    while pos < dht.len() {
        let class_id = dht[pos];
        let bits: [u8; 16] = dht[pos + 1..pos + 17].try_into().unwrap();
        let count: usize = bits.iter().map(|&b| usize::from(b)).sum();
        let symbols = &dht[pos + 17..pos + 17 + count];
        found.push((class_id, bits, symbols.to_vec()));
        pos += 17 + count;
    }
    assert_eq!(found.len(), 4);
    assert_eq!((found[0].0, found[0].1), (0x00, K3_DC_LUMA_BITS));
    assert_eq!(found[0].2, (0..12).collect::<Vec<u8>>());
    assert_eq!((found[1].0, found[1].1), (0x10, K5_AC_LUMA_BITS));
    assert_eq!(found[1].2.len(), 162);
    // Table K.5 starts 01 02 03 00 04 11 ...
    assert_eq!(&found[1].2[..6], [0x01, 0x02, 0x03, 0x00, 0x04, 0x11]);
    assert_eq!((found[2].0, found[2].1), (0x01, K4_DC_CHROMA_BITS));
    assert_eq!((found[3].0, found[3].1), (0x11, K6_AC_CHROMA_BITS));
    assert_eq!(found[3].2.len(), 162);
}

#[test]
fn optimized_tables_are_valid_and_smaller() {
    let input = pixels(PixelFormat::Rgb8, 64, 48);
    let size = |optimize_huffman| {
        let opts = EncodeOptions {
            optimize_huffman,
            ..EncodeOptions::default()
        };
        encode(&input, 64, 48, PixelFormat::Rgb8, &opts).unwrap()
    };
    let optimized = size(true);
    assert!(optimized.len() < size(false).len());
    // T.81 Annex C: no code longer than 16 bits, and no all-ones code,
    // i.e. the Kraft sum over the code lengths stays below 1.
    let (segs, _) = segments(&optimized);
    let dht = &find(&segs, 0xC4).unwrap().payload;
    let mut pos = 0;
    while pos < dht.len() {
        let bits = &dht[pos + 1..pos + 17];
        let kraft: f64 = bits
            .iter()
            .enumerate()
            .map(|(i, &n)| f64::from(n) / f64::from(1_u32 << (i + 1)))
            .sum();
        assert!(kraft < 1.0, "Kraft sum {kraft}");
        let count: usize = bits.iter().map(|&b| usize::from(b)).sum();
        assert!(count > 0);
        pos += 17 + count;
    }
}

#[test]
fn restart_markers() {
    for (width, height, subsampling) in [
        (40, 24, ChromaSubsampling::Yuv444),
        (41, 25, ChromaSubsampling::Yuv420),
        (33, 9, ChromaSubsampling::Yuv422),
    ] {
        let (mcu_w, mcu_h) = match subsampling {
            ChromaSubsampling::Yuv444 => (8, 8),
            ChromaSubsampling::Yuv422 => (16, 8),
            ChromaSubsampling::Yuv420 => (16, 16),
        };
        let mcus = (width as usize).div_ceil(mcu_w) * (height as usize).div_ceil(mcu_h);
        let input = pixels(PixelFormat::Rgb8, width, height);
        for interval in [1_u16, 2, 3, 7, 1000] {
            for optimize_huffman in [true, false] {
                let opts = EncodeOptions {
                    restart_interval: interval,
                    optimize_huffman,
                    subsampling,
                    ..EncodeOptions::default()
                };
                let jpeg = encode(&input, width, height, PixelFormat::Rgb8, &opts).unwrap();
                let (segs, scan) = segments(&jpeg);
                assert_eq!(
                    find(&segs, 0xDD).unwrap().payload,
                    interval.to_be_bytes(),
                    "DRI"
                );
                // Every 0xFF in entropy data is stuffed (FF 00) or a marker.
                let mut restarts = Vec::new();
                let mut i = 0;
                while i + 1 < scan.len() {
                    if scan[i] == 0xFF {
                        let next = scan[i + 1];
                        assert!(next == 0x00 || (0xD0..=0xD7).contains(&next), "{next:#x}");
                        if next != 0 {
                            restarts.push(next);
                        }
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                let expected = (mcus - 1) / usize::from(interval);
                assert_eq!(restarts.len(), expected, "interval {interval}, {mcus} MCUs");
                // RST0..RST7 in sequence (T.81 B.2.1).
                for (n, marker) in restarts.iter().enumerate() {
                    assert_eq!(*marker, 0xD0 + (n % 8) as u8);
                }
            }
        }
    }
    // No DRI segment without restarts.
    let jpeg = encode(
        &pixels(PixelFormat::Rgb8, 8, 8),
        8,
        8,
        PixelFormat::Rgb8,
        &EncodeOptions::default(),
    )
    .unwrap();
    assert!(find(&segments(&jpeg).0, 0xDD).is_none());
}

#[test]
fn density_option() {
    let input = pixels(PixelFormat::Gray8, 4, 4);
    let with = |density_dpi| {
        encode(
            &input,
            4,
            4,
            PixelFormat::Gray8,
            &EncodeOptions {
                density_dpi,
                ..EncodeOptions::default()
            },
        )
    };
    // APP0 at offset 2: FF E0, length 16, "JFIF\0", version 1.01, then
    // units (offset 13), Xdensity (14..16), Ydensity (16..18).
    let jpeg = with(None).unwrap();
    assert_eq!(&jpeg[2..6], [0xFF, 0xE0, 0x00, 0x10]);
    assert_eq!(&jpeg[13..18], [0, 0, 1, 0, 1]);
    let jpeg = with(Some(300)).unwrap();
    assert_eq!(&jpeg[13..18], [1, 0x01, 0x2C, 0x01, 0x2C]);
    let jpeg = with(Some(u16::MAX)).unwrap();
    assert_eq!(&jpeg[13..18], [1, 0xFF, 0xFF, 0xFF, 0xFF]);
    assert_eq!(with(Some(0)), Err(EncodeError::InvalidDensity));
}

#[test]
fn flat_and_extreme_images() {
    for value in [0_u8, 1, 127, 128, 254, 255] {
        let rgb = vec![value; 24 * 16 * 3];
        for subsampling in SUBSAMPLINGS {
            let jpeg = encode(&rgb, 24, 16, PixelFormat::Rgb8, &options(90, subsampling)).unwrap();
            assert_eq!(read_info(&jpeg).unwrap().width, 24);
        }
    }
    // Saturated colours and noise at maximum quality (the largest symbols).
    let noise = Rng::new(1).bytes(32 * 32 * 3);
    for optimize_huffman in [true, false] {
        let opts = EncodeOptions {
            quality: 100,
            optimize_huffman,
            ..EncodeOptions::default()
        };
        let jpeg = encode(&noise, 32, 32, PixelFormat::Rgb8, &opts).unwrap();
        assert!(jpeg.len() > 32 * 32);
    }
    // Long thin images.
    let wide = pixels(PixelFormat::Rgb8, 1000, 1);
    let jpeg = encode(
        &wide,
        1000,
        1,
        PixelFormat::Rgb8,
        &options(85, ChromaSubsampling::Yuv420),
    )
    .unwrap();
    assert_eq!(read_info(&jpeg).unwrap().width, 1000);
    let tall = pixels(PixelFormat::Gray8, 1, 1000);
    let jpeg = encode(
        &tall,
        1,
        1000,
        PixelFormat::Gray8,
        &EncodeOptions::default(),
    )
    .unwrap();
    assert_eq!(read_info(&jpeg).unwrap().height, 1000);
}

#[test]
fn invalid_dimensions() {
    let opts = EncodeOptions::default();
    for (width, height) in [
        (0, 1),
        (1, 0),
        (0, 0),
        (65_536, 1),
        (1, 65_536),
        (u32::MAX, u32::MAX),
    ] {
        assert_eq!(
            encode(&[], width, height, PixelFormat::Rgb8, &opts),
            Err(EncodeError::InvalidDimensions { width, height })
        );
    }
    // 65 535 per side is allowed (it then fails on the pixel limit).
    assert!(matches!(
        encode(&[], 65_535, 65_535, PixelFormat::Gray8, &opts),
        Err(EncodeError::TooManyPixels { .. })
    ));
}

#[test]
fn too_many_pixels() {
    let opts = EncodeOptions::default();
    // 16 385 x 16 384 = 2^28 + 16 384 > MAX_PIXELS.
    assert_eq!(
        encode(&[], 16_385, 16_384, PixelFormat::Rgba8, &opts),
        Err(EncodeError::TooManyPixels {
            pixels: 16_385 * 16_384
        })
    );
    assert_eq!(
        encode(&[], 65_535, 65_535, PixelFormat::Rgb8, &opts),
        Err(EncodeError::TooManyPixels {
            pixels: 65_535 * 65_535
        })
    );
    // Exactly MAX_PIXELS passes the pixel check; the empty buffer then
    // fails the length check without anything being allocated.
    assert_eq!(MAX_PIXELS, 1 << 28);
    assert_eq!(
        encode(&[], 16_384, 16_384, PixelFormat::Rgba8, &opts),
        Err(EncodeError::BufferSizeMismatch {
            expected: (1 << 28) * 4,
            actual: 0
        })
    );
}

#[test]
fn buffer_size_mismatch() {
    let opts = EncodeOptions::default();
    for format in [PixelFormat::Rgb8, PixelFormat::Rgba8, PixelFormat::Gray8] {
        let expected = 5 * 3 * format.bytes_per_pixel();
        for actual in [0, expected - 1, expected + 1, expected * 2] {
            assert_eq!(
                encode(&vec![0; actual], 5, 3, format, &opts),
                Err(EncodeError::BufferSizeMismatch { expected, actual }),
                "{format:?} {actual}"
            );
        }
        assert!(encode(&vec![0; expected], 5, 3, format, &opts).is_ok());
    }
}

#[test]
fn error_display() {
    let errors = [
        EncodeError::InvalidDimensions {
            width: 0,
            height: 3,
        },
        EncodeError::TooManyPixels { pixels: 1 << 40 },
        EncodeError::BufferSizeMismatch {
            expected: 12,
            actual: 3,
        },
        EncodeError::InvalidDensity,
        EncodeError::LimitExceeded("memory"),
        EncodeError::OutOfMemory,
    ];
    for error in &errors {
        let text = error.to_string();
        assert_ne!(text, "");
        let _: &dyn std::error::Error = error;
    }
    assert!(errors[0].to_string().contains("0x3"));
    assert!(errors[2].to_string().contains("12"));
    assert!(errors[4].to_string().contains("memory"));
}

// ----- Progressive encoder --------------------------------------------------------

/// One walked scan: `(sos_payload, entropy_bytes, dht_payloads_before_scan)`.
type WalkedScan = (Vec<u8>, Vec<u8>, Vec<Vec<u8>>);

/// Expected progressive scan metadata: `(comp_ids, ss, se, ah, al, unit_count)`.
type ExpectedScan<'a> = (&'a [u8], u8, u8, u8, u8, usize);

/// Walks a multi-scan JPEG, returning `(header_segs, scans)`.
fn walk_progressive(jpeg: &[u8]) -> (Vec<common::Seg>, Vec<WalkedScan>) {
    assert_eq!(&jpeg[..2], [0xFF, 0xD8], "SOI");
    assert_eq!(&jpeg[jpeg.len() - 2..], [0xFF, 0xD9], "EOI");
    let mut pos = 2;
    let mut header = Vec::new();
    let mut scans = Vec::new();
    let mut pending_dhts = Vec::new();
    let mut in_header = true;

    while pos + 2 <= jpeg.len() {
        assert_eq!(jpeg[pos], 0xFF, "marker prefix at {pos}");
        let marker = jpeg[pos + 1];
        if marker == 0xD9 {
            assert_eq!(pos + 2, jpeg.len());
            break;
        }
        let len = usize::from(u16::from_be_bytes([jpeg[pos + 2], jpeg[pos + 3]]));
        let payload = jpeg[pos + 4..pos + 2 + len].to_vec();
        if marker == 0xC4 {
            pending_dhts.push(payload.clone());
        }
        if in_header && marker != 0xDA {
            header.push(common::Seg {
                marker,
                offset: pos,
                payload: payload.clone(),
            });
        }
        pos += 2 + len;
        if marker == 0xDA {
            in_header = false;
            let entropy_start = pos;
            while pos + 1 < jpeg.len() {
                if jpeg[pos] == 0xFF {
                    let next = jpeg[pos + 1];
                    if next == 0x00 || (0xD0..=0xD7).contains(&next) {
                        pos += 2;
                        continue;
                    }
                    break;
                }
                pos += 1;
            }
            scans.push((
                payload,
                jpeg[entropy_start..pos].to_vec(),
                std::mem::take(&mut pending_dhts),
            ));
        }
    }
    (header, scans)
}

fn count_restarts(entropy: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < entropy.len() {
        if entropy[i] == 0xFF {
            let next = entropy[i + 1];
            assert!(next == 0x00 || (0xD0..=0xD7).contains(&next), "{next:#x}");
            if next != 0 {
                out.push(next);
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

fn assert_valid_dht(dht: &[u8]) {
    let mut pos = 0;
    while pos < dht.len() {
        let bits = &dht[pos + 1..pos + 17];
        let kraft: f64 = bits
            .iter()
            .enumerate()
            .map(|(i, &n)| f64::from(n) / f64::from(1_u32 << (i + 1)))
            .sum();
        assert!(kraft < 1.0, "Kraft sum {kraft}");
        let count: usize = bits.iter().map(|&b| usize::from(b)).sum();
        assert!(count > 0);
        pos += 17 + count;
    }
    assert_eq!(pos, dht.len());
}

#[test]
fn progressive_scan_order_and_restarts() {
    let limits = EncodeLimits::default();
    // Color (odd 4:2:0 size 41x25 -> 3x2 MCUs, Y non-interleaved 6x4 blocks, Cb/Cr 3x2).
    let rgb = pixels(PixelFormat::Rgb8, 41, 25);
    for optimize_huffman in [true, false] {
        for restart_interval in [0u16, 1, 2, 3] {
            let opts = EncodeOptions {
                quality: 85,
                subsampling: ChromaSubsampling::Yuv420,
                optimize_huffman,
                restart_interval,
                ..EncodeOptions::default()
            };
            let jpeg = encode_progressive(&rgb, 41, 25, PixelFormat::Rgb8, &opts, &limits).unwrap();
            let info = read_info(&jpeg).unwrap();
            assert!(info.progressive);
            assert_eq!((info.width, info.height, info.components), (41, 25, 3));

            let (header, scans) = walk_progressive(&jpeg);
            assert!(find(&header, 0xC2).is_some(), "SOF2");
            assert!(find(&header, 0xC0).is_none(), "not SOF0");
            assert_eq!(find(&header, 0xDD).is_some(), restart_interval != 0);
            assert_eq!(scans.len(), 10);

            let expected_scans: [ExpectedScan<'_>; 10] = [
                (&[1, 2, 3], 0, 0, 0, 1, 3 * 2), // DC first interleaved
                (&[1], 1, 5, 0, 2, 6 * 4),       // Y AC low
                (&[3], 1, 63, 0, 1, 3 * 2),      // Cr AC
                (&[2], 1, 63, 0, 1, 3 * 2),      // Cb AC
                (&[1], 6, 63, 0, 2, 6 * 4),      // Y AC high
                (&[1], 1, 63, 2, 1, 6 * 4),      // Y AC refine 1
                (&[1, 2, 3], 0, 0, 1, 0, 3 * 2), // DC refine interleaved
                (&[3], 1, 63, 1, 0, 3 * 2),      // Cr AC refine 0
                (&[2], 1, 63, 1, 0, 3 * 2),      // Cb AC refine 0
                (&[1], 1, 63, 1, 0, 6 * 4),      // Y AC refine 0
            ];
            for (idx, ((sos, entropy, dhts), &(comps, ss, se, ah, al, units))) in
                scans.iter().zip(&expected_scans).enumerate()
            {
                let ns = usize::from(sos[0]);
                assert_eq!(ns, comps.len(), "scan {idx}");
                let ids: Vec<u8> = (0..ns).map(|i| sos[1 + 2 * i]).collect();
                assert_eq!(ids, comps, "scan {idx}");
                let tail = &sos[1 + 2 * ns..];
                assert_eq!(tail, &[ss, se, (ah << 4) | al], "scan {idx}");
                for dht in dhts {
                    assert_valid_dht(dht);
                }
                let restarts = count_restarts(entropy);
                let expected_restarts = if restart_interval == 0 {
                    0
                } else {
                    (units - 1) / usize::from(restart_interval)
                };
                assert_eq!(
                    restarts.len(),
                    expected_restarts,
                    "scan {idx} interval {restart_interval} units {units}"
                );
                for (n, &marker) in restarts.iter().enumerate() {
                    assert_eq!(marker, 0xD0 + (n % 8) as u8);
                }
            }
        }
    }

    // Grayscale: 6 scans, optimized is smaller than standard on textured input.
    let gray = pixels(PixelFormat::Gray8, 64, 48);
    let opt_jpg = encode_progressive(
        &gray,
        64,
        48,
        PixelFormat::Gray8,
        &EncodeOptions {
            optimize_huffman: true,
            ..EncodeOptions::default()
        },
        &limits,
    )
    .unwrap();
    let std_jpg = encode_progressive(
        &gray,
        64,
        48,
        PixelFormat::Gray8,
        &EncodeOptions {
            optimize_huffman: false,
            ..EncodeOptions::default()
        },
        &limits,
    )
    .unwrap();
    let (_, gray_scans) = walk_progressive(&opt_jpg);
    assert_eq!(gray_scans.len(), 6);
    assert!(opt_jpg.len() < std_jpg.len());
}

#[test]
fn progressive_matches_baseline_identically() {
    let limits = EncodeLimits::default();
    let odd_sizes: [(u32, u32); 12] = [
        (1, 1),
        (2, 1),
        (1, 2),
        (7, 3),
        (7, 7),
        (8, 8),
        (9, 7),
        (9, 17),
        (17, 9),
        (16, 16),
        (33, 31),
        (41, 25),
    ];
    for format in [PixelFormat::Rgb8, PixelFormat::Rgba8, PixelFormat::Gray8] {
        for &(width, height) in &odd_sizes {
            let input = pixels(format, width, height);
            for subsampling in SUBSAMPLINGS {
                if format == PixelFormat::Gray8 && subsampling != ChromaSubsampling::Yuv444 {
                    continue;
                }
                for quality in [1, 50, 85, 100] {
                    for optimize_huffman in [true, false] {
                        for restart_interval in [0u16, 2] {
                            let opts = EncodeOptions {
                                quality,
                                subsampling,
                                optimize_huffman,
                                restart_interval,
                                ..EncodeOptions::default()
                            };
                            let base = encode(&input, width, height, format, &opts).unwrap();
                            let prog =
                                encode_progressive(&input, width, height, format, &opts, &limits)
                                    .unwrap();
                            let out_fmt = if format == PixelFormat::Gray8 {
                                OutputFormat::Gray8
                            } else {
                                OutputFormat::Rgb8
                            };
                            let dec_opts = DecodeOptions {
                                format: out_fmt,
                                strict: true,
                                threads: 1,
                                ..DecodeOptions::default()
                            };
                            let base_img = decode(&base, &dec_opts).unwrap();
                            let prog_img = decode(&prog, &dec_opts).unwrap();
                            assert_eq!(prog_img.warnings, 0);
                            assert_eq!(prog_img.metadata.coding, Coding::Progressive);
                            assert_eq!(
                                prog_img.pixels, base_img.pixels,
                                "{format:?} {width}x{height} {subsampling:?} q{quality} opt={optimize_huffman} rst={restart_interval}"
                            );
                        }
                    }
                }
            }
        }
    }
    // Also check high-frequency random noise at quality 100 (large AC values & negative DCs).
    let noise = Rng::new(77).bytes(33 * 29 * 3);
    for subsampling in SUBSAMPLINGS {
        for restart_interval in [0u16, 1, 3] {
            let opts = EncodeOptions {
                quality: 100,
                subsampling,
                restart_interval,
                ..EncodeOptions::default()
            };
            let base = encode(&noise, 33, 29, PixelFormat::Rgb8, &opts).unwrap();
            let prog =
                encode_progressive(&noise, 33, 29, PixelFormat::Rgb8, &opts, &limits).unwrap();
            for scale in [Scale::Full, Scale::Eighth] {
                let dec_opts = DecodeOptions {
                    format: OutputFormat::Rgb8,
                    scale,
                    strict: true,
                    threads: 1,
                    ..DecodeOptions::default()
                };
                assert_eq!(
                    decode(&prog, &dec_opts).unwrap().pixels,
                    decode(&base, &dec_opts).unwrap().pixels,
                    "noise {subsampling:?} rst={restart_interval} {scale:?}"
                );
            }
        }
    }
}

#[test]
fn progressive_eob_runs_and_rollover() {
    // 1536x1536 flat grayscale = 192*192 = 36,864 blocks > EOBRUN_MAX (32,767),
    // forcing EOB14 flush and rollover across blocks.
    let width = 1536u32;
    let height = 1536u32;
    let flat = vec![123u8; (width * height) as usize];
    let opts = EncodeOptions {
        quality: 85,
        optimize_huffman: true,
        ..EncodeOptions::default()
    };
    let jpeg = encode_progressive(
        &flat,
        width,
        height,
        PixelFormat::Gray8,
        &opts,
        &EncodeLimits::default(),
    )
    .unwrap();
    // DC first + DC refine take 1 bit per block each (~9216 bytes total),
    // while each of the four AC scans compresses all 36,864 blocks into two
    // EOBn symbols (EOB14 + EOB12 -> under 16 bytes per AC scan).
    assert!(jpeg.len() < 10_000, "unexpected size {}", jpeg.len());
    let (_, scans) = walk_progressive(&jpeg);
    assert_eq!(scans.len(), 6);
    for ac_idx in [1usize, 2, 3, 5] {
        assert!(
            scans[ac_idx].1.len() <= 16,
            "AC scan {ac_idx} should be a compact EOB run, got {} bytes",
            scans[ac_idx].1.len()
        );
    }
    let decoded = decode(
        &jpeg,
        &DecodeOptions {
            format: OutputFormat::Gray8,
            strict: true,
            threads: 1,
            ..DecodeOptions::default()
        },
    )
    .unwrap();
    assert_eq!(decoded.warnings, 0);
    assert!(decoded.pixels.iter().all(|&v| v == 123));
}

/// The smallest `max_memory_bytes` with which `encode_progressive` of
/// `pixels` succeeds, by bisection over `0..2^32`.
fn progressive_memory_needed(
    pixels: &[u8],
    width: u32,
    height: u32,
    format: PixelFormat,
    opts: &EncodeOptions,
) -> u64 {
    let attempt = |limit: u64| {
        let limits = EncodeLimits {
            max_memory_bytes: limit,
            ..EncodeLimits::default()
        };
        encode_progressive(pixels, width, height, format, opts, &limits)
    };
    let (mut lo, mut hi) = (0u64, 1u64 << 32);
    assert!(attempt(hi).is_ok());
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if attempt(mid).is_ok() {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    lo
}

/// The memory limit holds exactly at several image shapes whose AC
/// first-scan tokens grow over many MCU rows: the needed amount passes with
/// the same output as an unlimited encode, one byte less fails with
/// `LimitExceeded("memory")`, and limits further away agree.
#[test]
fn progressive_memory_limit_is_exact() {
    let mut seed = 0x0DDB_1A5E_5BAD_5EED_u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for (width, height, format, subsampling, quality) in [
        (
            96u32,
            200u32,
            PixelFormat::Rgb8,
            ChromaSubsampling::Yuv444,
            95u8,
        ),
        (120, 136, PixelFormat::Rgb8, ChromaSubsampling::Yuv420, 75),
        (64, 256, PixelFormat::Gray8, ChromaSubsampling::Yuv444, 100),
    ] {
        let count = (width * height) as usize * format.bytes_per_pixel();
        // Noise makes many tokens per block, so the token store grows.
        let pixels: Vec<u8> = (0..count).map(|_| next() as u8).collect();
        let opts = EncodeOptions {
            quality,
            subsampling,
            ..EncodeOptions::default()
        };
        let unlimited = encode_progressive(
            &pixels,
            width,
            height,
            format,
            &opts,
            &EncodeLimits::default(),
        )
        .unwrap();
        let needed = progressive_memory_needed(&pixels, width, height, format, &opts);
        // The tokens alone of a noisy image take tens of kilobytes.
        assert!(needed > 32 * 1024, "{width}x{height}: {needed}");
        // Every limit from `needed` up passes: spare capacity never decides.
        let sweep = (needed..2 * needed).step_by((needed / 24).max(1) as usize);
        for limit in [needed, needed + 1, needed + 4096].into_iter().chain(sweep) {
            let limits = EncodeLimits {
                max_memory_bytes: limit,
                ..EncodeLimits::default()
            };
            let jpeg = encode_progressive(&pixels, width, height, format, &opts, &limits).unwrap();
            assert_eq!(jpeg, unlimited, "{width}x{height} at {limit}");
        }
        for limit in [needed - 1, needed - 2, needed / 2, 0] {
            let limits = EncodeLimits {
                max_memory_bytes: limit,
                ..EncodeLimits::default()
            };
            assert_eq!(
                encode_progressive(&pixels, width, height, format, &opts, &limits),
                Err(EncodeError::LimitExceeded("memory")),
                "{width}x{height} at {limit}"
            );
        }
    }
}

#[test]
fn progressive_limits_and_errors() {
    let rgb = pixels(PixelFormat::Rgb8, 16, 16);
    let opts = EncodeOptions::default();

    // Pixel limit at exact boundary and one below.
    let exact_px = EncodeLimits {
        max_pixels: 16 * 16,
        ..EncodeLimits::default()
    };
    assert!(encode_progressive(&rgb, 16, 16, PixelFormat::Rgb8, &opts, &exact_px).is_ok());
    let under_px = EncodeLimits {
        max_pixels: 16 * 16 - 1,
        ..EncodeLimits::default()
    };
    assert_eq!(
        encode_progressive(&rgb, 16, 16, PixelFormat::Rgb8, &opts, &under_px),
        Err(EncodeError::LimitExceeded("pixel count"))
    );

    // Exact max_memory_bytes boundary: needed passes, needed - 1 fails.
    let mut lo = 0u64;
    let mut hi = 1u64 << 20;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let lim = EncodeLimits {
            max_memory_bytes: mid,
            ..EncodeLimits::default()
        };
        if encode_progressive(&rgb, 16, 16, PixelFormat::Rgb8, &opts, &lim).is_ok() {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    assert!(lo > 512 && lo < (1 << 20));
    let exact_mem = EncodeLimits {
        max_memory_bytes: lo,
        ..EncodeLimits::default()
    };
    assert!(encode_progressive(&rgb, 16, 16, PixelFormat::Rgb8, &opts, &exact_mem).is_ok());
    let under_mem = EncodeLimits {
        max_memory_bytes: lo - 1,
        ..EncodeLimits::default()
    };
    assert_eq!(
        encode_progressive(&rgb, 16, 16, PixelFormat::Rgb8, &opts, &under_mem),
        Err(EncodeError::LimitExceeded("memory"))
    );

    // Other validation errors match baseline.
    let defaults = EncodeLimits::default();
    assert_eq!(
        encode_progressive(&[], 0, 8, PixelFormat::Rgb8, &opts, &defaults),
        Err(EncodeError::InvalidDimensions {
            width: 0,
            height: 8
        })
    );
    assert_eq!(
        encode_progressive(&[], 16_385, 16_384, PixelFormat::Gray8, &opts, &defaults),
        Err(EncodeError::TooManyPixels {
            pixels: 16_385 * 16_384
        })
    );
    assert_eq!(
        encode_progressive(&rgb[..10], 16, 16, PixelFormat::Rgb8, &opts, &defaults),
        Err(EncodeError::BufferSizeMismatch {
            expected: 16 * 16 * 3,
            actual: 10
        })
    );
    assert_eq!(
        encode_progressive(
            &rgb,
            16,
            16,
            PixelFormat::Rgb8,
            &EncodeOptions {
                density_dpi: Some(0),
                ..opts
            },
            &defaults
        ),
        Err(EncodeError::InvalidDensity)
    );
}

#[test]
fn progressive_decodes_with_djpeg_and_pillow() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let has_djpeg = Command::new("djpeg")
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok();
    let python = "/tmp/pdfc-ref-codecs/bin/python";
    let has_pillow = std::path::Path::new(python).exists();
    if !has_djpeg && !has_pillow {
        return;
    }

    let limits = EncodeLimits::default();
    let cases = [
        (
            PixelFormat::Rgb8,
            33u32,
            31u32,
            ChromaSubsampling::Yuv420,
            0u16,
            true,
        ),
        (PixelFormat::Rgb8, 17, 9, ChromaSubsampling::Yuv420, 2, true),
        (
            PixelFormat::Rgb8,
            25,
            19,
            ChromaSubsampling::Yuv422,
            3,
            false,
        ),
        (
            PixelFormat::Rgb8,
            24,
            16,
            ChromaSubsampling::Yuv444,
            0,
            true,
        ),
        (
            PixelFormat::Gray8,
            19,
            13,
            ChromaSubsampling::Yuv444,
            2,
            true,
        ),
    ];

    for (format, width, height, subsampling, restart_interval, optimize_huffman) in cases {
        let input = pixels(format, width, height);
        let opts = EncodeOptions {
            quality: 88,
            subsampling,
            restart_interval,
            optimize_huffman,
            ..EncodeOptions::default()
        };
        let base = encode(&input, width, height, format, &opts).unwrap();
        let prog = encode_progressive(&input, width, height, format, &opts, &limits).unwrap();

        if has_djpeg {
            let run_djpeg = |bytes: &[u8]| -> Vec<u8> {
                let mut child = Command::new("djpeg")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap();
                child.stdin.as_mut().unwrap().write_all(bytes).unwrap();
                let out = child.wait_with_output().unwrap();
                assert!(
                    out.status.success(),
                    "djpeg failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
                out.stdout
            };
            let base_pnm = run_djpeg(&base);
            let prog_pnm = run_djpeg(&prog);
            assert_eq!(
                prog_pnm, base_pnm,
                "djpeg mismatch for {format:?} {width}x{height} {subsampling:?} rst={restart_interval}"
            );
        }

        if has_pillow {
            let run_pillow = |bytes: &[u8]| -> Vec<u8> {
                let mut child = Command::new(python)
                    .arg("-c")
                    .arg(
                        "import sys, io; from PIL import Image; \
                         im = Image.open(io.BytesIO(sys.stdin.buffer.read())); \
                         sys.stdout.buffer.write(im.tobytes())",
                    )
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap();
                child.stdin.as_mut().unwrap().write_all(bytes).unwrap();
                let out = child.wait_with_output().unwrap();
                assert!(
                    out.status.success(),
                    "Pillow failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
                out.stdout
            };
            let base_px = run_pillow(&base);
            let prog_px = run_pillow(&prog);
            assert_eq!(
                prog_px, base_px,
                "Pillow mismatch for {format:?} {width}x{height} {subsampling:?} rst={restart_interval}"
            );
        }
    }
}
