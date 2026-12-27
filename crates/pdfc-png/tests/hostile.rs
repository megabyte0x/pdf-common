//! Truncated, corrupted, random and hostile inputs: every decode entry
//! point must return (an error or an image) without panicking, and limits
//! must stop oversized work before it is done.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_possible_truncation
)]

mod common;

use common::{ALL_FORMATS, Rng, SIGNATURE, chunk, ihdr, options, pixels};
use pdfc_png::{
    Animation, AnimationControl, BitDepth, BlendOp, ColorType, DecodeError, DecodeOptions,
    DisposeOp, EncodeError, EncodeOptions, Frame, FrameControl, Header, ImageInfo, Limits,
    Metadata, OutputFormat, TextEntry, Transparency, decode_animation, decode_with, encode,
    encode_animation, raw_image_data, read_info, to_pdf_image,
};

/// Runs every entry point on `data` under `options`; only panics matter.
fn exercise(data: &[u8], options: &DecodeOptions) {
    let _ = read_info(data, options);
    let _ = decode_with(data, options);
    if let Ok(anim) = decode_animation(data, options) {
        let _ = anim.visit_rgba8_frames(|_| {}, &options.limits);
    }
    let _ = raw_image_data(data, options);
    let _ = to_pdf_image(data, options, 1);
    for output in [OutputFormat::Rgba8, OutputFormat::Gray8] {
        let converted = DecodeOptions { output, ..*options };
        let _ = decode_with(data, &converted);
    }
}

fn lenient() -> DecodeOptions {
    DecodeOptions {
        check_crc: false,
        check_adler32: true,
        limits: Limits {
            max_pixels: 1 << 16,
            max_image_data_bytes: 1 << 20,
            max_output_bytes: 1 << 20,
            max_metadata_bytes: 1 << 16,
            max_frames: 16,
            ..Limits::default()
        },
        ..DecodeOptions::default()
    }
}

fn sample_files() -> Vec<Vec<u8>> {
    let mut rng = Rng::new(10);
    let mut files = Vec::new();
    for (color, depth) in ALL_FORMATS {
        for interlaced in [false, true] {
            let input = pixels(&mut rng, color, depth, 11, 6);
            let mut opts = options(color, depth);
            opts.interlaced = interlaced;
            opts.metadata
                .texts
                .push(TextEntry::utf8("k", "text text text", true));
            files.push(encode(&input, 11, 6, &opts).unwrap());
        }
    }
    files
}

#[test]
fn every_truncation_is_handled() {
    for file in sample_files().iter().step_by(3) {
        for length in 0..file.len() {
            let prefix = &file[..length];
            exercise(prefix, &DecodeOptions::default());
            if length < file.len() - 12 {
                assert!(decode_with(prefix, &DecodeOptions::default()).is_err());
            }
        }
    }
}

#[test]
fn corrupted_bytes_are_handled() {
    let mut rng = Rng::new(11);
    let options = lenient();
    for file in sample_files() {
        for _ in 0..150 {
            let mut corrupt = file.clone();
            for _ in 0..=rng.below(4) {
                let at = 8 + rng.below(corrupt.len() as u64 - 8) as usize;
                corrupt[at] = rng.next_u64() as u8;
            }
            exercise(&corrupt, &options);
        }
    }
}

#[test]
fn random_input_is_handled() {
    let mut rng = Rng::new(12);
    for length in [0usize, 1, 7, 8, 9, 33, 100, 1000, 5000] {
        for _ in 0..20 {
            let mut data = rng.bytes(length);
            if rng.below(2) == 0 && data.len() >= 8 {
                data[..8].copy_from_slice(&SIGNATURE);
            }
            exercise(&data, &lenient());
        }
    }
}

#[test]
fn random_chunks_after_a_valid_header_are_handled() {
    let mut rng = Rng::new(13);
    let kinds: [&[u8; 4]; 14] = [
        b"PLTE", b"tRNS", b"IDAT", b"gAMA", b"cHRM", b"sRGB", b"iCCP", b"pHYs", b"tEXt", b"zTXt",
        b"iTXt", b"acTL", b"fcTL", b"fdAT",
    ];
    for _ in 0..3000 {
        let color = [0u8, 2, 3, 4, 6][rng.below(5) as usize];
        let depth = [1u8, 2, 4, 8, 16][rng.below(5) as usize];
        let mut file = SIGNATURE.to_vec();
        file.extend(chunk(
            *b"IHDR",
            &ihdr(
                1 + rng.below(9) as u32,
                1 + rng.below(9) as u32,
                depth,
                color,
                rng.below(2) as u8,
            ),
        ));
        for _ in 0..rng.below(6) {
            let kind = kinds[rng.below(kinds.len() as u64) as usize];
            let length = rng.below(40) as usize;
            let mut data = rng.bytes(length);
            if kind == b"IDAT" || kind == b"zTXt" || kind == b"iCCP" {
                // Sometimes a real zlib stream, so that decoding goes deeper.
                if rng.below(2) == 0 {
                    data = pdfc_flate::zlib_compress(&rng.bytes(length), 6);
                }
            }
            file.extend(chunk(*kind, &data));
        }
        file.extend(chunk(*b"IEND", &[]));
        exercise(&file, &DecodeOptions::default());
    }
}

#[test]
fn oversized_dimensions_are_refused_before_allocating() {
    for (width, height) in [(1u32 << 20, 1u32 << 20), (u32::MAX, 1), (1, 0x7fff_ffff)] {
        let mut file = SIGNATURE.to_vec();
        file.extend(chunk(*b"IHDR", &ihdr(width, height, 16, 6, 0)));
        file.extend(chunk(*b"IDAT", &pdfc_flate::zlib_compress(&[0; 64], 6)));
        file.extend(chunk(*b"IEND", &[]));
        let error = decode_with(&file, &DecodeOptions::default()).unwrap_err();
        assert!(
            matches!(
                error,
                DecodeError::LimitExceeded(_) | DecodeError::InvalidHeader(_)
            ),
            "{error:?}"
        );
    }
}

#[test]
fn decompression_bombs_are_cut_off() {
    // 16x16 grey needs 16 * 17 bytes; the stream inflates to 64 MiB.
    let mut file = SIGNATURE.to_vec();
    file.extend(chunk(*b"IHDR", &ihdr(16, 16, 8, 0, 0)));
    file.extend(chunk(
        *b"IDAT",
        &pdfc_flate::zlib_compress(&vec![0; 64 << 20], 9),
    ));
    file.extend(chunk(*b"IEND", &[]));
    let error = decode_with(&file, &DecodeOptions::default()).unwrap_err();
    assert!(
        matches!(error, DecodeError::ImageDataSize { .. }),
        "{error:?}"
    );

    // A text chunk that inflates past the metadata limit is refused.
    let mut text = b"Comment\0\0".to_vec();
    text.extend(pdfc_flate::zlib_compress(&vec![b'a'; 1 << 20], 9));
    let mut file = SIGNATURE.to_vec();
    file.extend(chunk(*b"IHDR", &ihdr(1, 1, 8, 0, 0)));
    file.extend(chunk(*b"zTXt", &text));
    file.extend(chunk(*b"IDAT", &pdfc_flate::zlib_compress(&[0, 0], 6)));
    file.extend(chunk(*b"IEND", &[]));
    let options = DecodeOptions {
        limits: Limits {
            max_metadata_bytes: 1000,
            ..Limits::default()
        },
        ..DecodeOptions::default()
    };
    let error = decode_with(&file, &options).unwrap_err();
    assert!(matches!(error, DecodeError::LimitExceeded(_)), "{error:?}");
    let skipped = DecodeOptions {
        read_metadata: false,
        ..options
    };
    let texts = decode_with(&file, &skipped).unwrap().info.metadata.texts;
    assert_eq!(texts, []);
}

#[test]
fn limits_are_enforced() {
    let file = encode(
        &[0; 64 * 64 * 3],
        64,
        64,
        &options(ColorType::Rgb, BitDepth::Eight),
    )
    .unwrap();
    let tight = |limits: Limits| DecodeOptions {
        limits,
        ..DecodeOptions::default()
    };
    for limits in [
        Limits {
            max_width_px: 63,
            ..Limits::default()
        },
        Limits {
            max_height_px: 63,
            ..Limits::default()
        },
        Limits {
            max_pixels: 4095,
            ..Limits::default()
        },
        Limits {
            max_image_data_bytes: 64 * 193 - 1,
            ..Limits::default()
        },
        Limits {
            max_output_bytes: 64 * 64 * 3 - 1,
            ..Limits::default()
        },
    ] {
        let error = decode_with(&file, &tight(limits)).unwrap_err();
        assert!(
            matches!(error, DecodeError::LimitExceeded(_)),
            "{limits:?}: {error:?}"
        );
    }
    assert!(
        decode_with(
            &file,
            &tight(Limits {
                max_pixels: 4096,
                ..Limits::default()
            })
        )
        .is_ok()
    );
}

#[test]
fn crc_checking_is_configurable() {
    let mut file = encode(&[1, 2, 3], 1, 1, &options(ColorType::Rgb, BitDepth::Eight)).unwrap();
    // Flip a bit in IHDR's CRC (the 4 bytes after its 13 data bytes).
    file[8 + 8 + 13] ^= 1;
    assert!(matches!(
        decode_with(&file, &DecodeOptions::default()),
        Err(DecodeError::CrcMismatch { .. })
    ));
    let unchecked = DecodeOptions {
        check_crc: false,
        ..DecodeOptions::default()
    };
    assert_eq!(decode_with(&file, &unchecked).unwrap().pixels, [1, 2, 3]);
}

#[test]
fn structural_errors_are_reported() {
    let good = encode(&[9], 1, 1, &options(ColorType::Gray, BitDepth::Eight)).unwrap();
    assert!(matches!(
        decode_with(b"not a png", &DecodeOptions::default()),
        Err(DecodeError::NotPng)
    ));
    // No IDAT.
    let mut file = SIGNATURE.to_vec();
    file.extend(chunk(*b"IHDR", &ihdr(1, 1, 8, 0, 0)));
    file.extend(chunk(*b"IEND", &[]));
    assert!(decode_with(&file, &DecodeOptions::default()).is_err());
    // Indexed without PLTE.
    let mut file = SIGNATURE.to_vec();
    file.extend(chunk(*b"IHDR", &ihdr(1, 1, 8, 3, 0)));
    file.extend(chunk(*b"IDAT", &pdfc_flate::zlib_compress(&[0, 0], 6)));
    file.extend(chunk(*b"IEND", &[]));
    assert!(matches!(
        decode_with(&file, &DecodeOptions::default()),
        Err(DecodeError::MissingPalette)
    ));
    // Bad filter byte.
    let mut file = SIGNATURE.to_vec();
    file.extend(chunk(*b"IHDR", &ihdr(1, 1, 8, 0, 0)));
    file.extend(chunk(*b"IDAT", &pdfc_flate::zlib_compress(&[5, 0], 6)));
    file.extend(chunk(*b"IEND", &[]));
    assert!(matches!(
        decode_with(&file, &DecodeOptions::default()),
        Err(DecodeError::InvalidFilter(5))
    ));
    // Unknown critical chunk.
    let mut file = good[..33].to_vec();
    file.extend(chunk(*b"ABCD", &[1, 2]));
    file.extend_from_slice(&good[33..]);
    assert!(matches!(
        decode_with(&file, &DecodeOptions::default()),
        Err(DecodeError::UnknownCriticalChunk(_))
    ));
    // Unknown ancillary chunks are skipped.
    let mut file = good[..33].to_vec();
    file.extend(chunk(*b"abCD", &[1, 2]));
    file.extend_from_slice(&good[33..]);
    assert_eq!(
        decode_with(&file, &DecodeOptions::default())
            .unwrap()
            .pixels,
        [9]
    );
}

#[test]
fn split_image_data_and_empty_chunks_decode() {
    let mut rng = Rng::new(14);
    let input = pixels(&mut rng, ColorType::Rgb, BitDepth::Eight, 20, 20);
    let stream = pdfc_flate::zlib_compress(
        &{
            let mut filtered = Vec::new();
            for row in input.as_chunks::<60>().0 {
                filtered.push(0);
                filtered.extend_from_slice(row);
            }
            filtered
        },
        6,
    );
    let mut file = SIGNATURE.to_vec();
    file.extend(chunk(*b"IHDR", &ihdr(20, 20, 8, 2, 0)));
    for piece in stream.chunks(7) {
        file.extend(chunk(*b"IDAT", piece));
        file.extend(chunk(*b"IDAT", &[]));
    }
    file.extend(chunk(*b"IEND", &[]));
    assert_eq!(
        decode_with(&file, &DecodeOptions::default())
            .unwrap()
            .pixels,
        input
    );
}

fn sample_animation(hidden: bool) -> Animation {
    let fc = |w, h, x, y| FrameControl {
        sequence_number: 0,
        width_px: w,
        height_px: h,
        x_offset_px: x,
        y_offset_px: y,
        delay_numerator: 1,
        delay_denominator: 10,
        dispose_op: DisposeOp::None,
        blend_op: BlendOp::Source,
    };
    Animation {
        info: ImageInfo {
            header: Header {
                width_px: 4,
                height_px: 3,
                bit_depth: BitDepth::Eight,
                color_type: ColorType::Rgba,
                interlaced: false,
            },
            palette: None,
            transparency: None,
            metadata: Metadata::default(),
            animation: Some(AnimationControl {
                frame_count: 2,
                play_count: 0,
            }),
        },
        color_type: ColorType::Rgba,
        bit_depth: BitDepth::Eight,
        frames: vec![
            Frame {
                control: fc(4, 3, 0, 0),
                pixels: vec![1u8; 4 * 3 * 4],
            },
            Frame {
                control: fc(2, 2, 1, 1),
                pixels: vec![2u8; 2 * 2 * 4],
            },
        ],
        hidden_image: hidden.then(|| vec![3u8; 4 * 3 * 4]),
    }
}

#[test]
fn encode_animation_enforces_limits_and_validation() {
    let anim = sample_animation(true);
    let rgba_opts = EncodeOptions::new(ColorType::Rgba);

    // Filtered bytes = hidden (3 * (16 + 1) = 51) + f0 (51) + f1 (2 * (8 + 1) = 18) = 120.
    let exact_bytes = encode_animation(
        &anim,
        &rgba_opts,
        &Limits {
            max_width_px: 4,
            max_height_px: 3,
            max_pixels: 12,
            max_frames: 2,
            max_image_data_bytes: 120,
            ..Limits::default()
        },
    )
    .unwrap();
    let encoded_len = exact_bytes.len();
    assert!(
        encode_animation(
            &anim,
            &rgba_opts,
            &Limits {
                max_output_bytes: encoded_len,
                ..Limits::default()
            },
        )
        .is_ok()
    );

    // One below each limit must fail with LimitExceeded.
    for tight in [
        Limits {
            max_width_px: 3,
            ..Limits::default()
        },
        Limits {
            max_height_px: 2,
            ..Limits::default()
        },
        Limits {
            max_pixels: 11,
            ..Limits::default()
        },
        Limits {
            max_frames: 1,
            ..Limits::default()
        },
        Limits {
            max_image_data_bytes: 119,
            ..Limits::default()
        },
        Limits {
            max_output_bytes: encoded_len - 1,
            ..Limits::default()
        },
    ] {
        assert!(
            matches!(
                encode_animation(&anim, &rgba_opts, &tight),
                Err(EncodeError::LimitExceeded(_))
            ),
            "{tight:?}"
        );
    }

    // Metadata budget exact vs one below.
    let mut meta_opts = rgba_opts.clone();
    meta_opts
        .metadata
        .texts
        .push(TextEntry::latin1("Key", "12345")); // 3 + 5 = 8 bytes
    assert!(
        encode_animation(
            &anim,
            &meta_opts,
            &Limits {
                max_metadata_bytes: 8,
                ..Limits::default()
            }
        )
        .is_ok()
    );
    assert!(matches!(
        encode_animation(
            &anim,
            &meta_opts,
            &Limits {
                max_metadata_bytes: 7,
                ..Limits::default()
            }
        ),
        Err(EncodeError::LimitExceeded(_))
    ));

    // Validation errors.
    let mut empty = sample_animation(false);
    empty.frames.clear();
    empty.info.animation = None;
    assert!(matches!(
        encode_animation(&empty, &rgba_opts, &Limits::default()),
        Err(EncodeError::InvalidAnimation(_))
    ));

    let mut bad_first = sample_animation(false);
    bad_first.frames[0].control.width_px = 2;
    bad_first.frames[0].pixels = vec![0; 2 * 3 * 4];
    assert!(matches!(
        encode_animation(&bad_first, &rgba_opts, &Limits::default()),
        Err(EncodeError::InvalidAnimation(_))
    ));

    let mut bad_count = sample_animation(false);
    bad_count.info.animation = Some(AnimationControl {
        frame_count: 9,
        play_count: 0,
    });
    assert!(matches!(
        encode_animation(&bad_count, &rgba_opts, &Limits::default()),
        Err(EncodeError::InvalidAnimation(_))
    ));

    let mut out_of_bounds = sample_animation(false);
    out_of_bounds.frames[1].control.x_offset_px = 3; // 3 + 2 > 4
    assert!(matches!(
        encode_animation(&out_of_bounds, &rgba_opts, &Limits::default()),
        Err(EncodeError::InvalidAnimation(_))
    ));

    let mut short_buf = sample_animation(false);
    short_buf.frames[1].pixels.pop();
    assert!(matches!(
        encode_animation(&short_buf, &rgba_opts, &Limits::default()),
        Err(EncodeError::BufferSize { .. })
    ));

    let mut non_rgba = sample_animation(false);
    non_rgba.color_type = ColorType::Rgb;
    assert!(matches!(
        encode_animation(&non_rgba, &rgba_opts, &Limits::default()),
        Err(EncodeError::Unsupported(_))
    ));

    let mut auto_pal = rgba_opts.clone();
    auto_pal.auto_palette = true;
    assert!(matches!(
        encode_animation(&anim, &auto_pal, &Limits::default()),
        Err(EncodeError::Unsupported(_))
    ));

    let mut bad_trns = rgba_opts;
    bad_trns.transparency = Some(Transparency::Gray(0));
    assert!(matches!(
        encode_animation(&anim, &bad_trns, &Limits::default()),
        Err(EncodeError::InvalidTransparency(_))
    ));
}

#[test]
fn visit_rgba8_frames_enforces_limits_without_partial_visits() {
    let anim = sample_animation(false);
    // Canvas is 4*3*4 = 48 bytes; 2 frames = 96 cumulative output bytes.
    let mut count = 0usize;
    anim.visit_rgba8_frames(
        |_| count += 1,
        &Limits {
            max_width_px: 4,
            max_height_px: 3,
            max_pixels: 12,
            max_frames: 2,
            max_output_bytes: 96,
            ..Limits::default()
        },
    )
    .unwrap();
    assert_eq!(count, 2);

    for tight in [
        Limits {
            max_width_px: 3,
            ..Limits::default()
        },
        Limits {
            max_height_px: 2,
            ..Limits::default()
        },
        Limits {
            max_pixels: 11,
            ..Limits::default()
        },
        Limits {
            max_frames: 1,
            ..Limits::default()
        },
        Limits {
            max_output_bytes: 95,
            ..Limits::default()
        },
    ] {
        let mut visits = 0usize;
        let err = anim
            .visit_rgba8_frames(|_| visits += 1, &tight)
            .unwrap_err();
        assert!(
            matches!(err, DecodeError::LimitExceeded(_)),
            "{tight:?}: {err:?}"
        );
        assert_eq!(visits, 0, "must not emit partial frames on limit error");
    }

    // Malformed second frame must reject before visiting frame 0.
    let mut bad = sample_animation(false);
    bad.frames[1].pixels.pop();
    let mut visits = 0usize;
    assert!(matches!(
        bad.visit_rgba8_frames(|_| visits += 1, &Limits::default()),
        Err(DecodeError::ImageDataSize { .. })
    ));
    assert_eq!(visits, 0);
}
