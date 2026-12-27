//! Untrusted input: truncated, corrupted, random and oversized files must
//! come back as errors (or valid images), never as panics, and the limits
//! must be enforced.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::{Frame, Rng, animation, body, chunk, random_rgba, riff, smooth_rgba, vp8x};
use pdfc_webp::{
    AnimationCanvas, AnimationFrameInput, AnimationOptions, BlendMethod, DecodeError,
    DecodeOptions, DisposeMethod, EncodeError, FrameEncoding, Limits, LosslessOptions,
    LossyOptions, PixelLayout, StreamDecoder, decode, decode_animation, encode_animation,
    encode_lossless, encode_lossy, probe,
};

/// Runs every entry point; only the absence of panics matters.
fn exercise(data: &[u8]) {
    let _ = probe(data);
    for layout in [PixelLayout::Rgba8, PixelLayout::Rgb8] {
        let options = DecodeOptions {
            layout,
            ..DecodeOptions::default()
        };
        if let Ok(image) = decode(data, &options) {
            let expected = image.width as usize * image.height as usize * layout.bytes_per_pixel();
            assert_eq!(image.pixels.len(), expected);
        }
        let mut dec = StreamDecoder::new(options);
        if dec
            .push(data, |f| {
                let expected = f.width as usize * f.height as usize * layout.bytes_per_pixel();
                assert_eq!(f.pixels.len(), expected);
            })
            .is_ok()
        {
            let _ = dec.finish();
        }
    }
    let options = DecodeOptions::default();
    let _ = decode_animation(data, &options);
}

/// A selection of valid files covering every bitstream feature.
fn samples() -> Vec<(&'static str, Vec<u8>)> {
    let (w, h) = (37u32, 29u32);
    let smooth = smooth_rgba(w as usize, h as usize, true);
    let palette = random_rgba(w as usize, h as usize, 9, 4);
    let noise = random_rgba(w as usize, h as usize, 0, 5);
    let ll = |rgba: &[u8], effort| {
        let options = LosslessOptions {
            effort,
            exact: true,
        };
        encode_lossless(rgba, w, h, PixelLayout::Rgba8, &options).unwrap()
    };
    let lossy_alpha =
        encode_lossy(&smooth, w, h, PixelLayout::Rgba8, &LossyOptions::default()).unwrap();
    let lossy = encode_lossy(
        &noise,
        w,
        h,
        PixelLayout::Rgb8,
        &LossyOptions {
            quality: 90,
            keep_alpha: false,
        },
    )
    .unwrap_or_default();
    let lossy = if lossy.is_empty() {
        let rgb = common::to_rgb(&noise);
        encode_lossy(&rgb, w, h, PixelLayout::Rgb8, &LossyOptions::default()).unwrap()
    } else {
        lossy
    };
    let frame = ll(&palette, 2);
    let small = encode_lossless(
        &smooth[..8 * 4 * 4],
        8,
        4,
        PixelLayout::Rgba8,
        &LosslessOptions::default(),
    )
    .unwrap();
    let anim = animation(
        w,
        h,
        [1, 2, 3, 4],
        &[
            Frame {
                x: 0,
                y: 0,
                width: w,
                height: h,
                duration_ms: 10,
                blend: false,
                dispose: true,
                chunks: body(&frame),
            },
            Frame {
                x: 4,
                y: 2,
                width: 8,
                height: 4,
                duration_ms: 20,
                blend: true,
                dispose: false,
                chunks: body(&small),
            },
            Frame {
                x: 0,
                y: 0,
                width: w,
                height: h,
                duration_ms: 30,
                blend: true,
                dispose: false,
                chunks: body(&lossy_alpha)[18..].as_ref(),
            },
        ],
    );
    vec![
        ("lossless smooth e0", ll(&smooth, 0)),
        ("lossless smooth e6", ll(&smooth, 6)),
        ("lossless palette", frame.clone()),
        ("lossless noise", ll(&noise, 4)),
        ("lossy", lossy),
        ("lossy alpha", lossy_alpha),
        ("animation", anim),
    ]
}

#[test]
fn samples_are_valid() {
    for (name, data) in samples() {
        let n = decode_animation(&data, &DecodeOptions::default())
            .unwrap_or_else(|e| panic!("{name}: {e}"))
            .frames
            .len();
        assert!(n >= 1, "{name}");
    }
}

#[test]
fn every_truncation_is_an_error() {
    for (name, data) in samples() {
        for len in 0..data.len() {
            let cut = &data[..len];
            exercise(cut);
            assert!(
                decode(cut, &DecodeOptions::default()).is_err(),
                "{name} cut at {len} decoded"
            );
        }
    }
}

#[test]
fn corrupted_bytes_never_panic() {
    let mut rng = Rng::new(99);
    for (_, data) in samples() {
        for _ in 0..600 {
            let mut bad = data.clone();
            let flips = 1 + rng.below(4);
            for _ in 0..flips {
                let i = rng.below(bad.len() as u64) as usize;
                bad[i] ^= 1 << rng.below(8);
            }
            exercise(&bad);
            let mut bad = data.clone();
            let i = 12 + rng.below(bad.len() as u64 - 12) as usize;
            bad[i] = rng.next_u64() as u8;
            exercise(&bad);
        }
    }
}

#[test]
fn random_bodies_never_panic() {
    let mut rng = Rng::new(1234);
    for round in 0..3000 {
        let len = rng.below(300) as usize;
        let payload: Vec<u8> = (0..len).map(|_| rng.next_u64() as u8).collect();
        let fourcc: &[u8; 4] = match round % 4 {
            0 => b"VP8L",
            1 => b"VP8 ",
            2 => b"VP8X",
            _ => b"ANMF",
        };
        let mut chunks = Vec::new();
        let mut payload = payload;
        if round % 4 == 0 && !payload.is_empty() {
            payload[0] = 0x2f;
        }
        chunk(&mut chunks, *fourcc, &payload);
        exercise(&riff(&chunks));
        exercise(&payload);
    }
}

fn limits(max_width_px: u32, max_height_px: u32, max_pixels: u64) -> DecodeOptions {
    DecodeOptions {
        layout: PixelLayout::Rgba8,
        limits: Limits {
            max_width_px,
            max_height_px,
            max_pixels,
            ..Limits::default()
        },
        threads: 0,
    }
}

#[test]
fn limits_are_enforced() {
    let rgba = smooth_rgba(40, 30, false);
    let file = encode_lossless(
        &rgba,
        40,
        30,
        PixelLayout::Rgba8,
        &LosslessOptions::default(),
    )
    .unwrap();
    assert!(decode(&file, &limits(40, 30, 1200)).is_ok());
    for options in [
        limits(39, 30, 1 << 20),
        limits(40, 29, 1 << 20),
        limits(100, 100, 1199),
    ] {
        assert!(matches!(
            decode(&file, &options),
            Err(DecodeError::LimitExceeded(_))
        ));
    }
    let lossy = encode_lossy(&rgba, 40, 30, PixelLayout::Rgba8, &LossyOptions::default()).unwrap();
    assert!(matches!(
        decode(&lossy, &limits(39, 30, 1 << 20)),
        Err(DecodeError::LimitExceeded(_))
    ));
}

#[test]
fn animation_limits_are_enforced() {
    let rgba = smooth_rgba(4, 4, false);
    let frame =
        encode_lossless(&rgba, 4, 4, PixelLayout::Rgba8, &LosslessOptions::default()).unwrap();
    let frames: Vec<Frame<'_>> = (0..5)
        .map(|_| Frame {
            x: 0,
            y: 0,
            width: 4,
            height: 4,
            duration_ms: 1,
            blend: false,
            dispose: false,
            chunks: body(&frame),
        })
        .collect();
    let file = animation(4, 4, [0; 4], &frames);
    assert_eq!(
        decode_animation(&file, &DecodeOptions::default())
            .unwrap()
            .frames
            .len(),
        5
    );
    let few_frames = DecodeOptions {
        limits: Limits {
            max_frames: 4,
            ..Limits::default()
        },
        ..DecodeOptions::default()
    };
    assert!(matches!(
        decode_animation(&file, &few_frames),
        Err(DecodeError::LimitExceeded(_))
    ));
    let few_pixels = DecodeOptions {
        limits: Limits {
            max_animation_pixels: 79,
            ..Limits::default()
        },
        ..DecodeOptions::default()
    };
    assert!(matches!(
        decode_animation(&file, &few_pixels),
        Err(DecodeError::LimitExceeded(_))
    ));
}

#[test]
fn huge_declared_sizes_fail_fast() {
    // A VP8L header claiming 16384 x 16384 with no image data.
    let mut vp8l = vec![0x2f];
    let bits: u32 = 16_383 | 16_383 << 14 | 1 << 28;
    vp8l.extend_from_slice(&bits.to_le_bytes());
    vp8l.extend_from_slice(&[0; 6]);
    let mut chunks = Vec::new();
    chunk(&mut chunks, *b"VP8L", &vp8l);
    let file = riff(&chunks);
    let small = limits(4096, 4096, 1 << 22);
    assert!(matches!(
        decode(&file, &small),
        Err(DecodeError::LimitExceeded(_))
    ));
    assert!(decode(&file, &DecodeOptions::default()).is_err());
    // A VP8X canvas larger than the limits.
    let mut chunks = Vec::new();
    chunk(&mut chunks, *b"VP8X", &vp8x(0x02, 16_384, 16_384));
    chunk(&mut chunks, *b"ANIM", &[0; 6]);
    assert!(decode(&riff(&chunks), &small).is_err());
    // A frame that does not fit on its canvas.
    let rgba = smooth_rgba(8, 8, false);
    let frame =
        encode_lossless(&rgba, 8, 8, PixelLayout::Rgba8, &LosslessOptions::default()).unwrap();
    let file = animation(
        6,
        6,
        [0; 4],
        &[Frame {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
            duration_ms: 1,
            blend: false,
            dispose: false,
            chunks: body(&frame),
        }],
    );
    assert!(decode_animation(&file, &DecodeOptions::default()).is_err());
}

#[test]
fn stream_decoder_premature_eof_at_every_offset() {
    for (name, data) in samples() {
        for len in 0..data.len() {
            let prefix = &data[..len];
            let mut dec = StreamDecoder::new(DecodeOptions::default());
            let pushed = dec.push(prefix, |_| {});
            let result = pushed.and_then(|()| dec.finish());
            assert_eq!(
                result,
                Err(DecodeError::Truncated),
                "{name} truncated at {len}/{}",
                data.len()
            );
        }
        // Also test byte-by-byte premature EOF on the last byte.
        let mut dec = StreamDecoder::new(DecodeOptions::default());
        for &b in &data[..data.len() - 1] {
            dec.push(&[b], |_| {}).unwrap();
        }
        assert_eq!(
            dec.finish(),
            Err(DecodeError::Truncated),
            "{name} byte-by-byte premature EOF"
        );
    }
}

#[test]
fn stream_decoder_enforces_frame_buffer_and_limits() {
    let rgba = smooth_rgba(16, 12, true);
    let simple = encode_lossless(
        &rgba,
        16,
        12,
        PixelLayout::Rgba8,
        &LosslessOptions::default(),
    )
    .unwrap();
    // Payload length of the VP8L chunk (stored at bytes 16..20).
    let vp8l_payload_len = u32::from_le_bytes(simple[16..20].try_into().unwrap()) as usize;

    // Exact cap succeeds; cap - 1 fails immediately with LimitExceeded.
    let mut ok = StreamDecoder::with_max_frame_bytes(DecodeOptions::default(), vp8l_payload_len);
    ok.push(&simple, |_| {}).unwrap();
    ok.finish().unwrap();

    let mut tight =
        StreamDecoder::with_max_frame_bytes(DecodeOptions::default(), vp8l_payload_len - 1);
    assert!(matches!(
        tight.push(&simple, |_| {}),
        Err(DecodeError::LimitExceeded(_))
    ));

    // Huge declared chunk size fails fast on header bytes without buffering.
    let mut huge = Vec::new();
    huge.extend_from_slice(b"RIFF");
    huge.extend_from_slice(&(4u32 + 8 + 100 * 1024 * 1024).to_le_bytes());
    huge.extend_from_slice(b"WEBP");
    huge.extend_from_slice(b"VP8L");
    huge.extend_from_slice(&(100u32 * 1024 * 1024).to_le_bytes());
    let mut dec = StreamDecoder::new(limits(64, 64, 4096));
    assert!(matches!(
        dec.push(&huge, |_| {}),
        Err(DecodeError::LimitExceeded(_))
    ));

    // Animation without ANIM chunk or without ANMF frames rejected on finish.
    let mut no_anim_chunks = Vec::new();
    chunk(&mut no_anim_chunks, *b"VP8X", &vp8x(0x02, 4, 4));
    let no_anim = riff(&no_anim_chunks);
    let mut dec = StreamDecoder::new(DecodeOptions::default());
    dec.push(&no_anim, |_| {}).unwrap();
    assert!(matches!(dec.finish(), Err(DecodeError::Malformed(_))));

    let mut no_frames_chunks = Vec::new();
    chunk(&mut no_frames_chunks, *b"VP8X", &vp8x(0x02, 4, 4));
    chunk(&mut no_frames_chunks, *b"ANIM", &[0; 6]);
    let no_frames = riff(&no_frames_chunks);
    let mut dec = StreamDecoder::new(DecodeOptions::default());
    dec.push(&no_frames, |_| {}).unwrap();
    assert!(matches!(dec.finish(), Err(DecodeError::Malformed(_))));

    // Animation frame limit and cumulative pixel limit enforced incrementally.
    let anim = encode_animation(
        AnimationCanvas {
            width: 4,
            height: 4,
        },
        &[
            AnimationFrameInput {
                pixels: &[0; 64],
                layout: PixelLayout::Rgba8,
                x: 0,
                y: 0,
                width: 4,
                height: 4,
                duration_ms: 10,
                blend: BlendMethod::Overwrite,
                dispose: DisposeMethod::None,
                encoding: None,
            },
            AnimationFrameInput {
                pixels: &[1; 64],
                layout: PixelLayout::Rgba8,
                x: 0,
                y: 0,
                width: 4,
                height: 4,
                duration_ms: 10,
                blend: BlendMethod::Overwrite,
                dispose: DisposeMethod::None,
                encoding: None,
            },
        ],
        &AnimationOptions::default(),
        &Limits::default(),
    )
    .unwrap();
    let max_2_frames = DecodeOptions {
        limits: Limits {
            max_frames: 2,
            ..Limits::default()
        },
        ..DecodeOptions::default()
    };
    let mut dec = StreamDecoder::new(max_2_frames);
    let mut emitted = 0usize;
    dec.push(&anim, |_| emitted += 1).unwrap();
    dec.finish().unwrap();
    assert_eq!(emitted, 2);

    let max_1_frame = DecodeOptions {
        limits: Limits {
            max_frames: 1,
            ..Limits::default()
        },
        ..DecodeOptions::default()
    };
    let mut dec = StreamDecoder::new(max_1_frame);
    assert!(matches!(
        dec.push(&anim, |_| {}),
        Err(DecodeError::LimitExceeded(_))
    ));

    let max_32_px = DecodeOptions {
        limits: Limits {
            max_animation_pixels: 32,
            ..Limits::default()
        },
        ..DecodeOptions::default()
    };
    let mut dec = StreamDecoder::new(max_32_px);
    let mut emitted = 0usize;
    dec.push(&anim, |_| emitted += 1).unwrap();
    dec.finish().unwrap();
    assert_eq!(emitted, 2);

    let max_31_px = DecodeOptions {
        limits: Limits {
            max_animation_pixels: 31,
            ..Limits::default()
        },
        ..DecodeOptions::default()
    };
    let mut dec = StreamDecoder::new(max_31_px);
    assert!(matches!(
        dec.push(&anim, |_| {}),
        Err(DecodeError::LimitExceeded(_))
    ));

    // ANMF before ANIM must be rejected immediately during push without
    // emitting any frames (matching batch decode_animation).
    let frame_still = encode_lossless(
        &[0u8; 64],
        4,
        4,
        PixelLayout::Rgba8,
        &LosslessOptions::default(),
    )
    .unwrap();
    let mut anmf_payload = Vec::new();
    anmf_payload.extend_from_slice(&[0, 0, 0]); // x/2 = 0
    anmf_payload.extend_from_slice(&[0, 0, 0]); // y/2 = 0
    anmf_payload.extend_from_slice(&[3, 0, 0]); // w-1 = 3
    anmf_payload.extend_from_slice(&[3, 0, 0]); // h-1 = 3
    anmf_payload.extend_from_slice(&[10, 0, 0]); // duration = 10ms
    anmf_payload.push(0); // flags
    anmf_payload.extend_from_slice(body(&frame_still));
    let mut anmf_before_anim_chunks = Vec::new();
    chunk(&mut anmf_before_anim_chunks, *b"VP8X", &vp8x(0x02, 4, 4));
    chunk(&mut anmf_before_anim_chunks, *b"ANMF", &anmf_payload);
    let anmf_before_anim = riff(&anmf_before_anim_chunks);
    assert!(decode_animation(&anmf_before_anim, &DecodeOptions::default()).is_err());
    let mut dec = StreamDecoder::new(DecodeOptions::default());
    let mut frames_emitted = 0usize;
    assert!(matches!(
        dec.push(&anmf_before_anim, |_| frames_emitted += 1),
        Err(DecodeError::Malformed(_))
    ));
    assert_eq!(frames_emitted, 0);
    assert!(dec.header().is_none());
}

#[test]
fn encode_animation_validation_and_limits() {
    let px4x4 = vec![10u8; 4 * 4 * 4];
    let frame = |x, y, w, h, dur| AnimationFrameInput {
        pixels: &px4x4,
        layout: PixelLayout::Rgba8,
        x,
        y,
        width: w,
        height: h,
        duration_ms: dur,
        blend: BlendMethod::AlphaBlend,
        dispose: DisposeMethod::None,
        encoding: None,
    };
    let canvas = AnimationCanvas {
        width: 8,
        height: 8,
    };
    let opts = AnimationOptions::default();

    // Empty frames rejected.
    assert!(matches!(
        encode_animation(canvas, &[], &opts, &Limits::default()),
        Err(EncodeError::InvalidAnimation(_))
    ));

    // Odd x or y offsets rejected.
    assert!(matches!(
        encode_animation(canvas, &[frame(1, 0, 4, 4, 10)], &opts, &Limits::default()),
        Err(EncodeError::InvalidAnimation(_))
    ));
    assert!(matches!(
        encode_animation(canvas, &[frame(0, 3, 4, 4, 10)], &opts, &Limits::default()),
        Err(EncodeError::InvalidAnimation(_))
    ));

    // 24-bit duration overflow rejected; exact 24-bit max succeeds.
    assert!(matches!(
        encode_animation(
            canvas,
            &[frame(0, 0, 4, 4, 1 << 24)],
            &opts,
            &Limits::default()
        ),
        Err(EncodeError::InvalidAnimation(_))
    ));
    assert!(
        encode_animation(
            canvas,
            &[frame(0, 0, 4, 4, (1 << 24) - 1)],
            &opts,
            &Limits::default()
        )
        .is_ok()
    );

    // 24-bit canvas dimension and 32-bit canvas area overflow rejected.
    assert!(matches!(
        encode_animation(
            AnimationCanvas {
                width: (1 << 24) + 1,
                height: 1,
            },
            &[frame(0, 0, 4, 4, 10)],
            &opts,
            &Limits::default()
        ),
        Err(EncodeError::InvalidAnimation(_))
    ));
    assert!(matches!(
        encode_animation(
            AnimationCanvas {
                width: 65_536,
                height: 65_536,
            },
            &[frame(0, 0, 4, 4, 10)],
            &opts,
            &Limits {
                max_width_px: 100_000,
                max_height_px: 100_000,
                max_pixels: u64::MAX,
                max_frames: 10,
                max_animation_pixels: u64::MAX,
            }
        ),
        Err(EncodeError::InvalidAnimation(_))
    ));

    // Frame outside canvas rejected.
    assert!(matches!(
        encode_animation(canvas, &[frame(6, 0, 4, 4, 10)], &opts, &Limits::default()),
        Err(EncodeError::InvalidAnimation(_))
    ));

    // Wrong pixel buffer size rejected.
    let mut bad_buf = frame(0, 0, 4, 4, 10);
    bad_buf.pixels = &px4x4[..63];
    assert!(matches!(
        encode_animation(canvas, &[bad_buf], &opts, &Limits::default()),
        Err(EncodeError::BufferSizeMismatch {
            expected: 64,
            actual: 63
        })
    ));

    // Exact limits pass; one below each limit fails with LimitExceeded.
    let two_frames = [frame(0, 0, 4, 4, 10), frame(4, 4, 4, 4, 20)];
    assert!(
        encode_animation(
            canvas,
            &two_frames,
            &opts,
            &Limits {
                max_width_px: 8,
                max_height_px: 8,
                max_pixels: 64,
                max_frames: 2,
                max_animation_pixels: 128,
            }
        )
        .is_ok()
    );
    for tight in [
        Limits {
            max_width_px: 7,
            ..Limits::default()
        },
        Limits {
            max_height_px: 7,
            ..Limits::default()
        },
        Limits {
            max_pixels: 63,
            ..Limits::default()
        },
        Limits {
            max_frames: 1,
            ..Limits::default()
        },
        Limits {
            max_animation_pixels: 127,
            ..Limits::default()
        },
    ] {
        assert!(
            matches!(
                encode_animation(canvas, &two_frames, &opts, &tight),
                Err(EncodeError::LimitExceeded(_))
            ),
            "{tight:?}"
        );
    }

    // Lossy frame with dimension == 16384 rejected.
    let wide = vec![0u8; 16_384 * 3];
    assert!(matches!(
        encode_animation(
            AnimationCanvas {
                width: 16_384,
                height: 1,
            },
            &[AnimationFrameInput {
                pixels: &wide,
                layout: PixelLayout::Rgb8,
                x: 0,
                y: 0,
                width: 16_384,
                height: 1,
                duration_ms: 10,
                blend: BlendMethod::Overwrite,
                dispose: DisposeMethod::None,
                encoding: Some(FrameEncoding::Lossy(LossyOptions::default())),
            }],
            &opts,
            &Limits::default()
        ),
        Err(EncodeError::InvalidDimensions {
            width: 16_384,
            height: 1
        })
    ));
}
