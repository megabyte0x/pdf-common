//! `set_density` and `read_info` on encoder output and hand-built headers,
//! every `ParseError`, and truncated or mutated input.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::{Rng, segments, smooth_rgb};
use pdfc_jpeg::{
    EncodeLimits, EncodeOptions, JpegInfo, ParseError, PixelFormat, encode, encode_progressive,
    read_info, set_density,
};

fn sample(density_dpi: Option<u16>) -> Vec<u8> {
    let rgb = smooth_rgb(24, 16);
    let opts = EncodeOptions {
        density_dpi,
        ..EncodeOptions::default()
    };
    encode(&rgb, 24, 16, PixelFormat::Rgb8, &opts).unwrap()
}

/// A marker segment with its length field.
fn seg(marker: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0xFF, marker];
    out.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// A frame header payload: precision, height, width, components.
fn sof_payload(precision: u8, height: u16, width: u16, components: u8) -> Vec<u8> {
    let mut p = vec![precision];
    p.extend_from_slice(&height.to_be_bytes());
    p.extend_from_slice(&width.to_be_bytes());
    p.push(components);
    for id in 1..=components {
        p.extend_from_slice(&[id, 0x11, 0]);
    }
    p
}

/// Adobe APP14 payload (Adobe technical note 5116): "Adobe", version,
/// flags0, flags1, transform.
fn adobe(transform: u8) -> Vec<u8> {
    let mut p = b"Adobe".to_vec();
    p.extend_from_slice(&[0, 100, 0, 0, 0, 0, transform]);
    p
}

fn file(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8];
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

// ----- set_density ---------------------------------------------------------------

#[test]
fn set_density_patches_existing_jfif_in_place() {
    let original = sample(None);
    for dpi in [1_u16, 72, 96, 300, 600, u16::MAX] {
        let patched = set_density(&original, dpi).unwrap();
        assert_eq!(patched.len(), original.len());
        // Units = 1 (dots per inch) at offset 13, X density at 14..16,
        // Y density at 16..18 (T.871 §10.1).
        let d = dpi.to_be_bytes();
        assert_eq!(&patched[13..18], [1, d[0], d[1], d[0], d[1]], "{dpi}");
        // Nothing else changes.
        let differing: Vec<usize> = (0..original.len())
            .filter(|&i| original[i] != patched[i])
            .collect();
        assert!(
            differing.iter().all(|i| (13..18).contains(i)),
            "{differing:?}"
        );
        assert_eq!(read_info(&patched).unwrap(), read_info(&original).unwrap());
    }
    // Patching twice is the same as patching once with the last value.
    let twice = set_density(&set_density(&original, 150).unwrap(), 300).unwrap();
    assert_eq!(twice, set_density(&original, 300).unwrap());
    // The encoder's own density option writes the same bytes.
    assert_eq!(set_density(&original, 300).unwrap(), sample(Some(300)));
}

#[test]
fn set_density_inserts_jfif_when_absent() {
    let original = sample(None);
    // Strip the 18-byte APP0 segment (FF E0, length 16).
    assert_eq!(&original[2..4], [0xFF, 0xE0]);
    let mut stripped = original[..2].to_vec();
    stripped.extend_from_slice(&original[20..]);
    assert!(read_info(&stripped).is_ok());

    let inserted = set_density(&stripped, 300).unwrap();
    assert_eq!(inserted.len(), stripped.len() + 18);
    assert_eq!(&inserted[..2], [0xFF, 0xD8]);
    assert_eq!(&inserted[2..6], [0xFF, 0xE0, 0x00, 0x10]);
    assert_eq!(&inserted[6..11], b"JFIF\0");
    assert_eq!(&inserted[11..13], [1, 1]);
    assert_eq!(&inserted[13..18], [1, 0x01, 0x2C, 0x01, 0x2C]);
    assert_eq!(&inserted[18..20], [0, 0]);
    assert_eq!(&inserted[20..], &stripped[2..]);
    // Reinserting gives back exactly what the encoder writes for 300 dpi.
    assert_eq!(inserted, sample(Some(300)));
    let (segs, _) = segments(&inserted);
    assert_eq!(segs[0].marker, 0xE0);
}

#[test]
fn set_density_on_minimal_and_unusual_headers() {
    // SOI + EOI only.
    let out = set_density(&[0xFF, 0xD8, 0xFF, 0xD9], 150).unwrap();
    assert_eq!(out.len(), 22);
    assert_eq!(&out[6..11], b"JFIF\0");
    assert_eq!(&out[13..18], [1, 0, 150, 0, 150]);
    assert_eq!(&out[20..], [0xFF, 0xD9]);

    // JFIF APP0 after an APP1 segment: patched where it is.
    let mut app0 = b"JFIF\0".to_vec();
    app0.extend_from_slice(&[1, 2, 0, 0, 1, 0, 1, 0, 0]);
    let input = file(&[
        seg(0xE1, b"Exif\0\0data"),
        seg(0xE0, &app0),
        vec![0xFF, 0xD9],
    ]);
    let out = set_density(&input, 200).unwrap();
    assert_eq!(out.len(), input.len());
    let at = 2 + 4 + 10 + 4; // SOI, APP1 header + payload, APP0 header
    assert_eq!(&out[at + 7..at + 12], [1, 0, 200, 0, 200]);

    // A JFXX APP0 or a too-short JFIF payload is not a JFIF header: insert.
    for payload in [&b"JFXX\0\x10abc"[..], b"JFIF\0\x01"] {
        let input = file(&[seg(0xE0, payload), vec![0xFF, 0xD9]]);
        let out = set_density(&input, 72).unwrap();
        assert_eq!(out.len(), input.len() + 18, "{payload:?}");
        assert_eq!(&out[6..11], b"JFIF\0");
        assert_eq!(&out[20..], &input[2..]);
    }

    // A JFIF APP0 after the frame header is not looked at.
    let frame = seg(0xC0, &sof_payload(8, 4, 4, 1));
    let input = file(&[frame, seg(0xE0, &app0), vec![0xFF, 0xD9]]);
    assert_eq!(set_density(&input, 72).unwrap().len(), input.len() + 18);
}

#[test]
fn set_density_errors() {
    let jpeg = sample(None);
    assert_eq!(set_density(&jpeg, 0), Err(ParseError::InvalidDensity));
    for not_jpeg in [&b""[..], b"\xFF", b"\xFF\xD9", b"\x89PNG\r\n", b"\xD8\xFF"] {
        assert_eq!(
            set_density(not_jpeg, 72),
            Err(ParseError::NotJpeg),
            "{not_jpeg:?}"
        );
    }
    // A segment whose length runs past the end of the data.
    assert_eq!(
        set_density(&[0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x40, 1, 2, 3], 72),
        Err(ParseError::Truncated)
    );
    // A length field cut in half.
    assert_eq!(
        set_density(&[0xFF, 0xD8, 0xFF, 0xE1, 0x00], 72),
        Err(ParseError::Truncated)
    );
    // Lengths below 2.
    for len in [0_u8, 1] {
        assert_eq!(
            set_density(&[0xFF, 0xD8, 0xFF, 0xE1, 0x00, len, 0, 0], 72),
            Err(ParseError::InvalidSegmentLength { offset: 2 })
        );
    }
}

// ----- read_info ------------------------------------------------------------------

#[test]
fn read_info_progressive_sof2_with_adobe_app14() {
    let jpeg = file(&[
        seg(0xEE, &adobe(2)),
        seg(0xDB, &[0; 65]),
        seg(0xC2, &sof_payload(8, 480, 640, 4)),
        seg(0xDA, &[1, 1, 0, 0, 63, 0]),
        vec![0x12, 0x34, 0xFF, 0x00, 0xFF, 0xD9],
    ]);
    assert_eq!(
        read_info(&jpeg).unwrap(),
        JpegInfo {
            width: 640,
            height: 480,
            components: 4,
            bits_per_component: 8,
            progressive: true,
            adobe_transform: Some(2),
        }
    );
}

#[test]
fn read_info_frame_types() {
    // (marker, progressive): every SOFn except DHT (C4), JPG (C8), DAC (CC).
    for (marker, progressive) in [
        (0xC0, false),
        (0xC1, false),
        (0xC2, true),
        (0xC3, false),
        (0xC5, false),
        (0xC6, true),
        (0xC7, false),
        (0xC9, false),
        (0xCA, true),
        (0xCB, false),
        (0xCD, false),
        (0xCE, true),
        (0xCF, false),
    ] {
        let jpeg = file(&[seg(marker, &sof_payload(12, 7, 9, 3)), vec![0xFF, 0xD9]]);
        let info = read_info(&jpeg).unwrap();
        assert_eq!((info.width, info.height, info.components), (9, 7, 3));
        assert_eq!(info.bits_per_component, 12);
        assert_eq!(info.progressive, progressive, "{marker:#x}");
        assert_eq!(info.adobe_transform, None);
    }
    for not_sof in [0xC4, 0xC8, 0xCC] {
        let jpeg = file(&[seg(not_sof, &sof_payload(8, 7, 9, 3)), vec![0xFF, 0xD9]]);
        assert_eq!(
            read_info(&jpeg),
            Err(ParseError::NoFrameHeader),
            "{not_sof:#x}"
        );
    }
}

#[test]
fn read_info_adobe_variants() {
    let frame = seg(0xC0, &sof_payload(8, 2, 2, 4));
    for transform in [0, 1, 2] {
        // APP14 before or after the frame header (but before the scan).
        let before = file(&[
            seg(0xEE, &adobe(transform)),
            frame.clone(),
            seg(0xDA, &[0; 6]),
        ]);
        let after = file(&[
            frame.clone(),
            seg(0xEE, &adobe(transform)),
            seg(0xDA, &[0; 6]),
        ]);
        assert_eq!(read_info(&before).unwrap().adobe_transform, Some(transform));
        assert_eq!(read_info(&after).unwrap().adobe_transform, Some(transform));
    }
    // Not Adobe's, or too short: ignored.
    for payload in [&b"Adobf\0\x64\0\0\0\0\x01"[..], b"Adobe\0\x64"] {
        let jpeg = file(&[seg(0xEE, payload), frame.clone(), vec![0xFF, 0xD9]]);
        assert_eq!(read_info(&jpeg).unwrap().adobe_transform, None);
    }
    // APP14 after the scan starts is not read.
    let jpeg = file(&[frame.clone(), seg(0xDA, &[0; 6]), seg(0xEE, &adobe(1))]);
    assert_eq!(read_info(&jpeg).unwrap().adobe_transform, None);
}

#[test]
fn read_info_skips_fill_bytes_and_stray_data() {
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xFF, 0xFF];
    jpeg.extend_from_slice(&seg(0xE0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0")[1..]);
    jpeg.extend_from_slice(b"stray bytes \x00 here");
    jpeg.extend_from_slice(&seg(0xC0, &sof_payload(8, 100, 200, 1)));
    let info = read_info(&jpeg).unwrap();
    assert_eq!((info.width, info.height, info.components), (200, 100, 1));
    // Only the first frame header counts.
    let jpeg = file(&[
        seg(0xC0, &sof_payload(8, 1, 2, 1)),
        seg(0xC2, &sof_payload(8, 3, 4, 3)),
        vec![0xFF, 0xD9],
    ]);
    assert_eq!(read_info(&jpeg).unwrap().width, 2);
}

#[test]
fn read_info_errors() {
    for not_jpeg in [&b""[..], b"\xFF", b"\xFF\xD9\xFF\xD8", b"GIF89a"] {
        assert_eq!(read_info(not_jpeg), Err(ParseError::NotJpeg));
    }
    // No frame header at all, or the scan comes first.
    assert_eq!(read_info(&[0xFF, 0xD8]), Err(ParseError::NoFrameHeader));
    assert_eq!(
        read_info(&[0xFF, 0xD8, 0xFF, 0xD9]),
        Err(ParseError::NoFrameHeader)
    );
    let scan_first = file(&[seg(0xDA, &[0; 6]), seg(0xC0, &sof_payload(8, 1, 1, 1))]);
    assert_eq!(read_info(&scan_first), Err(ParseError::NoFrameHeader));
    // Impossible frames.
    for payload in [
        sof_payload(0, 8, 8, 1),
        sof_payload(17, 8, 8, 1),
        sof_payload(8, 0, 8, 1),
        sof_payload(8, 8, 0, 1),
        sof_payload(8, 8, 8, 0),
        sof_payload(8, 8, 8, 5),
        sof_payload(8, 8, 8, 3)[..10].to_vec(),
        vec![8, 0, 8],
    ] {
        let jpeg = file(&[seg(0xC0, &payload), vec![0xFF, 0xD9]]);
        assert_eq!(
            read_info(&jpeg),
            Err(ParseError::InvalidFrameHeader),
            "{payload:?}"
        );
    }
    // Damage before the frame header.
    assert_eq!(
        read_info(&[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x30, 1, 2]),
        Err(ParseError::Truncated)
    );
    assert_eq!(
        read_info(&[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x01, 0xFF, 0xC0]),
        Err(ParseError::InvalidSegmentLength { offset: 2 })
    );
    // Damage after the frame header does not matter.
    let mut jpeg = file(&[seg(0xC0, &sof_payload(8, 5, 6, 3))]);
    jpeg.extend_from_slice(&[0xFF, 0xE1, 0x00, 0x00]);
    assert_eq!(read_info(&jpeg).unwrap().width, 6);
    jpeg.truncate(jpeg.len() - 1);
    assert_eq!(read_info(&jpeg).unwrap().width, 6);
}

#[test]
fn parse_error_display() {
    for error in [
        ParseError::NotJpeg,
        ParseError::Truncated,
        ParseError::InvalidSegmentLength { offset: 9 },
        ParseError::NoFrameHeader,
        ParseError::InvalidFrameHeader,
        ParseError::InvalidDensity,
    ] {
        assert_ne!(error.to_string(), "");
        let _: &dyn std::error::Error = &error;
    }
    assert!(
        ParseError::InvalidSegmentLength { offset: 9 }
            .to_string()
            .contains('9')
    );
}

// ----- hostile input ---------------------------------------------------------------

#[test]
fn every_truncation_never_panics() {
    let jpeg = sample(Some(96));
    let (segs, _) = segments(&jpeg);
    let sof_end = segs.iter().find(|s| s.marker == 0xC0).unwrap().offset + 2 + 2 + 9 + 6;
    for len in 0..=jpeg.len() {
        let cut = &jpeg[..len];
        let info = read_info(cut);
        let _ = set_density(cut, 300);
        // Once the frame header is complete the info is always available.
        if len >= sof_end {
            assert_eq!(info.unwrap().width, 24, "len {len}");
        }
    }
}

#[test]
fn random_mutations_never_panic() {
    let mut rng = Rng::new(0xD0C);
    let seeds = [
        sample(None),
        sample(Some(300)),
        file(&[
            seg(0xEE, &adobe(1)),
            seg(0xC2, &sof_payload(8, 9, 9, 3)),
            seg(0xDA, &[0; 6]),
            vec![0xFF, 0xD9],
        ]),
    ];
    for seed in &seeds {
        for _ in 0..2000 {
            let mut data = seed.clone();
            for _ in 0..=rng.below(4) {
                let at = rng.below(data.len());
                match rng.below(5) {
                    0 => data[at] ^= 1 << rng.below(8),
                    1 => data[at] = 0xFF,
                    2 => data[at] = rng.byte(),
                    3 => data.insert(at, [0xFF, 0x00, 0xD8, 0xC0, 0xDA][rng.below(5)]),
                    _ => {
                        data.truncate(at.max(1));
                    }
                }
            }
            if let Ok(info) = read_info(&data) {
                assert!(info.width > 0 && info.height > 0);
                assert!((1..=4).contains(&info.components));
            }
            if let Ok(out) = set_density(&data, 1 + rng.below(1000) as u16) {
                assert!(out.len() == data.len() || out.len() == data.len() + 18);
            }
        }
    }
}

#[test]
fn random_garbage_never_panics() {
    let mut rng = Rng::new(99);
    for _ in 0..2000 {
        let len = rng.below(64);
        let mut data = vec![0xFF, 0xD8];
        // Bias towards 0xFF so marker parsing is exercised.
        data.extend((0..len).map(|_| if rng.below(3) == 0 { 0xFF } else { rng.byte() }));
        let _ = read_info(&data);
        let _ = set_density(&data, 72);
    }
}

#[test]
fn read_info_and_set_density_on_progressive() {
    let rgb = smooth_rgb(25, 17);
    let prog = encode_progressive(
        &rgb,
        25,
        17,
        PixelFormat::Rgb8,
        &EncodeOptions::default(),
        &EncodeLimits::default(),
    )
    .unwrap();
    let info = read_info(&prog).unwrap();
    assert_eq!(
        info,
        JpegInfo {
            width: 25,
            height: 17,
            components: 3,
            bits_per_component: 8,
            progressive: true,
            adobe_transform: None,
        }
    );
    let patched = set_density(&prog, 300).unwrap();
    assert_eq!(patched.len(), prog.len());
    assert_eq!(&patched[13..18], [1, 0x01, 0x2C, 0x01, 0x2C]);
    assert_eq!(read_info(&patched).unwrap(), info);
}
