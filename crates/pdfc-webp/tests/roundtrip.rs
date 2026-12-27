//! Encode/decode round trips through the public API: lossless must be
//! exact at every effort and layout, lossy must reach sensible PSNR and
//! keep alpha exactly, and hand-built animations must compose correctly.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::{Frame, animation, body, psnr_rgb, random_rgba, smooth_rgba, to_rgb};
use pdfc_webp::{
    AnimationCanvas, AnimationFrameInput, AnimationOptions, BlendMethod, Compression,
    DecodeOptions, DisposeMethod, EncodeError, FrameEncoding, Limits, LosslessOptions,
    LossyOptions, PixelLayout, StreamDecoder, decode, decode_animation, encode_animation,
    encode_lossless, encode_lossy, probe,
};

const RGBA: DecodeOptions = DecodeOptions {
    layout: PixelLayout::Rgba8,
    limits: Limits {
        max_width_px: 16_384,
        max_height_px: 16_384,
        max_pixels: 1 << 28,
        max_frames: 4_096,
        max_animation_pixels: 1 << 30,
    },
    threads: 0,
};

fn rgba_options() -> DecodeOptions {
    RGBA
}

fn rgb_options() -> DecodeOptions {
    DecodeOptions {
        layout: PixelLayout::Rgb8,
        ..RGBA
    }
}

fn lossless(rgba: &[u8], w: u32, h: u32, effort: u8) -> Vec<u8> {
    let options = LosslessOptions {
        effort,
        exact: true,
    };
    encode_lossless(rgba, w, h, PixelLayout::Rgba8, &options).unwrap()
}

#[test]
fn lossless_is_exact_for_every_effort_and_size() {
    let sizes = [(1, 1), (1, 7), (13, 1), (17, 9), (64, 33), (130, 70)];
    for (i, &(w, h)) in sizes.iter().enumerate() {
        let inputs = [
            smooth_rgba(w, h, true),
            smooth_rgba(w, h, false),
            random_rgba(w, h, 0, i as u64),
            random_rgba(w, h, 2, i as u64),
            random_rgba(w, h, 13, i as u64),
            random_rgba(w, h, 300, i as u64),
        ];
        for (k, rgba) in inputs.iter().enumerate() {
            for effort in [0, 1, 3, 4, 6, 9] {
                let file = lossless(rgba, w as u32, h as u32, effort);
                let image = decode(&file, &rgba_options()).unwrap();
                assert_eq!((image.width, image.height), (w as u32, h as u32));
                assert!(image.pixels == *rgba, "{w}x{h} input {k} effort {effort}");
            }
        }
    }
}

#[test]
fn lossless_rgb_input_and_output() {
    let (w, h) = (37, 21);
    let rgb = to_rgb(&smooth_rgba(w, h, false));
    let file = encode_lossless(
        &rgb,
        w as u32,
        h as u32,
        PixelLayout::Rgb8,
        &LosslessOptions::default(),
    )
    .unwrap();
    let info = probe(&file).unwrap();
    assert!(!info.has_alpha);
    assert_eq!(info.compression, Compression::Lossless);
    let image = decode(&file, &rgb_options()).unwrap();
    assert_eq!(image.pixels, rgb);
    let rgba = decode(&file, &rgba_options()).unwrap();
    assert!(rgba.pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
}

#[test]
fn lossless_inexact_only_changes_invisible_pixels() {
    let (w, h) = (40, 40);
    let mut rgba = random_rgba(w, h, 0, 7);
    for p in rgba.as_chunks_mut::<4>().0.iter_mut().step_by(3) {
        p[3] = 0;
    }
    let options = LosslessOptions {
        effort: 4,
        exact: false,
    };
    let file = encode_lossless(&rgba, w as u32, h as u32, PixelLayout::Rgba8, &options).unwrap();
    let image = decode(&file, &rgba_options()).unwrap();
    for (a, b) in rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(image.pixels.as_chunks::<4>().0.iter())
    {
        if a[3] == 0 {
            assert_eq!(b[3], 0);
        } else {
            assert_eq!(a, b);
        }
    }
}

#[test]
fn lossy_quality_controls_size_and_psnr() {
    let (w, h) = (160, 120);
    let rgba = smooth_rgba(w, h, false);
    let mut last_size = 0;
    for quality in [5, 30, 60, 75, 90, 100] {
        let options = LossyOptions {
            quality,
            keep_alpha: true,
        };
        let file = encode_lossy(&rgba, w as u32, h as u32, PixelLayout::Rgba8, &options).unwrap();
        let info = probe(&file).unwrap();
        assert_eq!(info.compression, Compression::Lossy);
        assert!(!info.has_alpha, "opaque input needs no alpha");
        let image = decode(&file, &rgba_options()).unwrap();
        let psnr = psnr_rgb(&rgba, &image.pixels);
        let floor = match quality {
            90.. => 34.0,
            60.. => 27.0,
            _ => 20.0,
        };
        eprintln!("q{quality}: {} bytes, {psnr:.2} dB", file.len());
        assert!(psnr > floor, "q{quality}: {psnr:.2} dB");
        assert!(
            file.len() >= last_size,
            "q{quality} smaller than a lower quality"
        );
        last_size = file.len();
    }
}

#[test]
fn lossy_odd_sizes_and_rgb_layout() {
    for (w, h) in [(1, 1), (3, 5), (17, 33), (31, 2)] {
        let rgba = smooth_rgba(w, h, false);
        let rgb = to_rgb(&rgba);
        let options = LossyOptions::default();
        let a = encode_lossy(&rgba, w as u32, h as u32, PixelLayout::Rgba8, &options).unwrap();
        let b = encode_lossy(&rgb, w as u32, h as u32, PixelLayout::Rgb8, &options).unwrap();
        assert_eq!(a, b, "{w}x{h}: layouts encode alike");
        let image = decode(&a, &rgb_options()).unwrap();
        assert_eq!(image.pixels.len(), w * h * 3);
        let full = decode(&a, &rgba_options()).unwrap();
        assert_eq!(to_rgb(&full.pixels), image.pixels);
    }
}

#[test]
fn lossy_keeps_alpha_exactly() {
    let (w, h) = (45, 30);
    let rgba = smooth_rgba(w, h, true);
    let file = encode_lossy(
        &rgba,
        w as u32,
        h as u32,
        PixelLayout::Rgba8,
        &LossyOptions::default(),
    )
    .unwrap();
    assert!(probe(&file).unwrap().has_alpha);
    let image = decode(&file, &rgba_options()).unwrap();
    for (a, b) in rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(image.pixels.as_chunks::<4>().0.iter())
    {
        assert_eq!(a[3], b[3]);
    }
    let options = LossyOptions {
        keep_alpha: false,
        ..LossyOptions::default()
    };
    let file = encode_lossy(&rgba, w as u32, h as u32, PixelLayout::Rgba8, &options).unwrap();
    assert!(!probe(&file).unwrap().has_alpha);
}

#[test]
fn encoders_reject_bad_input() {
    let options = LosslessOptions::default();
    assert!(matches!(
        encode_lossless(&[], 0, 1, PixelLayout::Rgba8, &options),
        Err(EncodeError::InvalidDimensions { .. })
    ));
    assert!(matches!(
        encode_lossless(&[0; 4], 16_385, 1, PixelLayout::Rgba8, &options),
        Err(EncodeError::InvalidDimensions { .. })
    ));
    assert!(matches!(
        encode_lossy(&[0; 11], 2, 2, PixelLayout::Rgb8, &LossyOptions::default()),
        Err(EncodeError::BufferSizeMismatch {
            expected: 12,
            actual: 11
        })
    ));
}

fn solid(w: usize, h: usize, px: [u8; 4]) -> Vec<u8> {
    px.iter().copied().cycle().take(w * h * 4).collect()
}

fn pixel(image: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
    let i = (y * width + x) * 4;
    [image[i], image[i + 1], image[i + 2], image[i + 3]]
}

#[test]
fn animation_frames_are_composed() {
    let base = random_rgba(8, 8, 5, 3);
    let base = base
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[0], p[1], p[2], 255])
        .collect::<Vec<_>>();
    let red = solid(4, 4, [255, 0, 0, 255]);
    let half_blue = solid(2, 2, [0, 0, 255, 128]);
    let (f1, f2, f3) = (
        lossless(&base, 8, 8, 2),
        lossless(&red, 4, 4, 2),
        lossless(&half_blue, 2, 2, 2),
    );
    let file = animation(
        8,
        8,
        [10, 20, 30, 255],
        &[
            Frame {
                x: 0,
                y: 0,
                width: 8,
                height: 8,
                duration_ms: 40,
                blend: false,
                dispose: false,
                chunks: body(&f1),
            },
            Frame {
                x: 2,
                y: 2,
                width: 4,
                height: 4,
                duration_ms: 50,
                blend: false,
                dispose: true,
                chunks: body(&f2),
            },
            Frame {
                x: 6,
                y: 6,
                width: 2,
                height: 2,
                duration_ms: 60,
                blend: true,
                dispose: false,
                chunks: body(&f3),
            },
        ],
    );
    let info = probe(&file).unwrap();
    assert!(info.is_animated);
    assert_eq!(info.frame_count, 3);
    let anim = decode_animation(&file, &rgba_options()).unwrap();
    assert_eq!((anim.width, anim.height, anim.frames.len()), (8, 8, 3));
    assert_eq!(anim.background_rgba, [30, 20, 10, 255]);
    let durations: Vec<u32> = anim.frames.iter().map(|f| f.duration_ms).collect();
    assert_eq!(durations, [40, 50, 60]);
    assert_eq!(anim.frames[0].image.pixels, base);
    let second = &anim.frames[1].image.pixels;
    for y in 0..8 {
        for x in 0..8 {
            let inside = (2..6).contains(&x) && (2..6).contains(&y);
            let want = if inside {
                [255, 0, 0, 255]
            } else {
                pixel(&base, 8, x, y)
            };
            assert_eq!(pixel(second, 8, x, y), want, "frame 2 at {x},{y}");
        }
    }
    let third = &anim.frames[2].image.pixels;
    for y in 0..8 {
        for x in 0..8 {
            let p = pixel(third, 8, x, y);
            if (2..6).contains(&x) && (2..6).contains(&y) {
                assert_eq!(p, [0, 0, 0, 0], "disposed area at {x},{y}");
            } else if x >= 6 && y >= 6 {
                let under = pixel(&base, 8, x, y);
                assert_eq!(p[3], 255);
                assert!(p[2] >= under[2] / 2, "blended blue at {x},{y}");
                assert!(
                    (i32::from(p[0]) - i32::from(under[0]) / 2).abs() <= 2,
                    "{p:?} over {under:?}"
                );
            } else {
                assert_eq!(p, pixel(&base, 8, x, y));
            }
        }
    }
    let first = decode(&file, &rgba_options()).unwrap();
    assert_eq!(first.pixels, base);
}

#[test]
fn still_image_decodes_as_one_frame_animation() {
    let rgba = smooth_rgba(10, 6, true);
    let file = lossless(&rgba, 10, 6, 4);
    let anim = decode_animation(&file, &rgba_options()).unwrap();
    assert_eq!(anim.frames.len(), 1);
    assert_eq!(anim.frames[0].image.pixels, rgba);
}

#[test]
fn encode_animation_lossless_rgba_exact_and_loops() {
    let base = random_rgba(12, 10, 5, 11)
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[0], p[1], p[2], 255])
        .collect::<Vec<_>>();
    let red_patch = solid(4, 4, [240, 20, 10, 255]);
    let semi_blue = solid(6, 4, [10, 30, 240, 128]);
    let clear_patch = solid(2, 2, [5, 10, 15, 0]);

    let canvas = AnimationCanvas {
        width: 12,
        height: 10,
    };
    let opts = AnimationOptions {
        loop_count: 3,
        background_rgba: [10, 20, 30, 255],
        encoding: FrameEncoding::Lossless(LosslessOptions {
            effort: 2,
            exact: true,
        }),
    };
    let inputs = [
        AnimationFrameInput {
            pixels: &base,
            layout: PixelLayout::Rgba8,
            x: 0,
            y: 0,
            width: 12,
            height: 10,
            duration_ms: 40,
            blend: BlendMethod::Overwrite,
            dispose: DisposeMethod::None,
            encoding: None,
        },
        AnimationFrameInput {
            pixels: &red_patch,
            layout: PixelLayout::Rgba8,
            x: 2,
            y: 2,
            width: 4,
            height: 4,
            duration_ms: 0,
            blend: BlendMethod::Overwrite,
            dispose: DisposeMethod::Background,
            encoding: None,
        },
        AnimationFrameInput {
            pixels: &semi_blue,
            layout: PixelLayout::Rgba8,
            x: 4,
            y: 2,
            width: 6,
            height: 4,
            duration_ms: (1 << 24) - 1,
            blend: BlendMethod::AlphaBlend,
            dispose: DisposeMethod::None,
            encoding: None,
        },
        AnimationFrameInput {
            pixels: &clear_patch,
            layout: PixelLayout::Rgba8,
            x: 0,
            y: 0,
            width: 2,
            height: 2,
            duration_ms: 75,
            blend: BlendMethod::Overwrite,
            dispose: DisposeMethod::None,
            encoding: None,
        },
    ];

    let file = encode_animation(canvas, &inputs, &opts, &Limits::default()).unwrap();
    let info = probe(&file).unwrap();
    assert!(info.is_animated);
    assert!(info.has_alpha);
    assert_eq!(info.frame_count, 4);
    assert_eq!(info.compression, Compression::Lossless);

    let anim = decode_animation(&file, &rgba_options()).unwrap();
    assert_eq!((anim.width, anim.height), (12, 10));
    assert_eq!(anim.loop_count, 3);
    assert_eq!(anim.background_rgba, [10, 20, 30, 255]);
    assert_eq!(anim.frames.len(), 4);
    assert_eq!(
        anim.frames
            .iter()
            .map(|f| f.duration_ms)
            .collect::<Vec<_>>(),
        vec![40, 0, (1 << 24) - 1, 75]
    );
    assert_eq!(anim.frames[0].image.pixels, base);

    // Frame 1: red_patch at (2..6, 2..6).
    for y in 0..10 {
        for x in 0..12 {
            let want = if (2..6).contains(&x) && (2..6).contains(&y) {
                [240, 20, 10, 255]
            } else {
                pixel(&base, 12, x, y)
            };
            assert_eq!(pixel(&anim.frames[1].image.pixels, 12, x, y), want);
        }
    }

    // Frame 2: (2..4, 2..6) was disposed to transparent; (4..6, 2..6) was also disposed so
    // AlphaBlend inside disposed rect keeps semi_blue directly; (6..10, 2..6) blends over base.
    for y in 0..10 {
        for x in 0..12 {
            let got = pixel(&anim.frames[2].image.pixels, 12, x, y);
            if (2..4).contains(&x) && (2..6).contains(&y) {
                assert_eq!(got, [0, 0, 0, 0], "disposed at ({x},{y})");
            } else if (4..6).contains(&x) && (2..6).contains(&y) {
                assert_eq!(got, [10, 30, 240, 128], "disposed overlap at ({x},{y})");
            } else if (6..10).contains(&x) && (2..6).contains(&y) {
                assert_eq!(got[3], 255);
            } else {
                assert_eq!(got, pixel(&base, 12, x, y));
            }
        }
    }

    // Frame 3: Overwrite clear_patch at (0..2, 0..2), rest unchanged from frame 2.
    for y in 0..10 {
        for x in 0..12 {
            let want = if x < 2 && y < 2 {
                [5, 10, 15, 0]
            } else {
                pixel(&anim.frames[2].image.pixels, 12, x, y)
            };
            assert_eq!(pixel(&anim.frames[3].image.pixels, 12, x, y), want);
        }
    }
}

#[test]
fn encode_animation_lossy_alpha_and_mixed_frames() {
    let (w, h) = (32u32, 24u32);
    let opaque = smooth_rgba(w as usize, h as usize, false);
    let alpha_patch = smooth_rgba(16, 12, true);
    let rgb_opaque = to_rgb(&opaque);

    // 1. Opaque full-canvas lossy animation should NOT set VP8X alpha flag.
    let opaque_file = encode_animation(
        AnimationCanvas {
            width: w,
            height: h,
        },
        &[AnimationFrameInput {
            pixels: &rgb_opaque,
            layout: PixelLayout::Rgb8,
            x: 0,
            y: 0,
            width: w,
            height: h,
            duration_ms: 50,
            blend: BlendMethod::Overwrite,
            dispose: DisposeMethod::None,
            encoding: Some(FrameEncoding::Lossy(LossyOptions {
                quality: 85,
                keep_alpha: true,
            })),
        }],
        &AnimationOptions::default(),
        &Limits::default(),
    )
    .unwrap();
    let info = probe(&opaque_file).unwrap();
    assert!(info.is_animated);
    assert!(!info.has_alpha);
    assert_eq!(info.compression, Compression::Lossy);
    let decoded = decode_animation(&opaque_file, &rgba_options()).unwrap();
    assert!(psnr_rgb(&opaque, &decoded.frames[0].image.pixels) > 30.0);

    // 2. Mixed lossy + ALPH + lossless sub-frame animation.
    let mixed = encode_animation(
        AnimationCanvas {
            width: w,
            height: h,
        },
        &[
            AnimationFrameInput {
                pixels: &opaque,
                layout: PixelLayout::Rgba8,
                x: 0,
                y: 0,
                width: w,
                height: h,
                duration_ms: 40,
                blend: BlendMethod::Overwrite,
                dispose: DisposeMethod::None,
                encoding: Some(FrameEncoding::Lossy(LossyOptions {
                    quality: 85,
                    keep_alpha: true,
                })),
            },
            AnimationFrameInput {
                pixels: &alpha_patch,
                layout: PixelLayout::Rgba8,
                x: 8,
                y: 6,
                width: 16,
                height: 12,
                duration_ms: 60,
                blend: BlendMethod::Overwrite,
                dispose: DisposeMethod::None,
                encoding: Some(FrameEncoding::Lossy(LossyOptions {
                    quality: 85,
                    keep_alpha: true,
                })),
            },
            AnimationFrameInput {
                pixels: &solid(8, 8, [255, 0, 128, 255]),
                layout: PixelLayout::Rgba8,
                x: 4,
                y: 4,
                width: 8,
                height: 8,
                duration_ms: 80,
                blend: BlendMethod::AlphaBlend,
                dispose: DisposeMethod::Background,
                encoding: Some(FrameEncoding::Lossless(LosslessOptions::default())),
            },
        ],
        &AnimationOptions::default(),
        &Limits::default(),
    )
    .unwrap();
    assert!(probe(&mixed).unwrap().has_alpha);
    let anim = decode_animation(&mixed, &rgba_options()).unwrap();
    assert_eq!(anim.frames.len(), 3);
    // Check lossy ALPH preserved exact alpha channel inside (8..24, 6..18) of frame 1.
    for y in 0..12 {
        for x in 0..16 {
            let want_a = pixel(&alpha_patch, 16, x, y)[3];
            let got_a = pixel(&anim.frames[1].image.pixels, w as usize, x + 8, y + 6)[3];
            assert_eq!(got_a, want_a, "alpha mismatch at ({x},{y})");
        }
    }
    // Check lossless frame 2 patch is exact.
    for y in 4..12 {
        for x in 4..12 {
            assert_eq!(
                pixel(&anim.frames[2].image.pixels, w as usize, x, y),
                [255, 0, 128, 255]
            );
        }
    }
}

#[test]
fn stream_decoder_matches_exact_at_every_split_point() {
    let rgba = smooth_rgba(16, 12, true);
    let opaque = smooth_rgba(16, 12, false);
    let simple_ll = lossless(&rgba, 16, 12, 2);
    let simple_ly = encode_lossy(
        &to_rgb(&opaque),
        16,
        12,
        PixelLayout::Rgb8,
        &LossyOptions::default(),
    )
    .unwrap();
    let ext_ly_alpha =
        encode_lossy(&rgba, 16, 12, PixelLayout::Rgba8, &LossyOptions::default()).unwrap();
    let anim_file = encode_animation(
        AnimationCanvas {
            width: 12,
            height: 8,
        },
        &[
            AnimationFrameInput {
                pixels: &solid(12, 8, [30, 60, 90, 255]),
                layout: PixelLayout::Rgba8,
                x: 0,
                y: 0,
                width: 12,
                height: 8,
                duration_ms: 25,
                blend: BlendMethod::Overwrite,
                dispose: DisposeMethod::None,
                encoding: Some(FrameEncoding::Lossless(LosslessOptions {
                    effort: 1,
                    exact: true,
                })),
            },
            AnimationFrameInput {
                pixels: &solid(6, 4, [200, 10, 20, 160]),
                layout: PixelLayout::Rgba8,
                x: 2,
                y: 2,
                width: 6,
                height: 4,
                duration_ms: 50,
                blend: BlendMethod::AlphaBlend,
                dispose: DisposeMethod::Background,
                encoding: Some(FrameEncoding::Lossy(LossyOptions {
                    quality: 80,
                    keep_alpha: true,
                })),
            },
            AnimationFrameInput {
                pixels: &solid(4, 4, [10, 220, 30, 255]),
                layout: PixelLayout::Rgba8,
                x: 4,
                y: 2,
                width: 4,
                height: 4,
                duration_ms: 75,
                blend: BlendMethod::AlphaBlend,
                dispose: DisposeMethod::None,
                encoding: Some(FrameEncoding::Lossless(LosslessOptions::default())),
            },
        ],
        &AnimationOptions {
            loop_count: 5,
            background_rgba: [1, 2, 3, 4],
            encoding: FrameEncoding::default(),
        },
        &Limits::default(),
    )
    .unwrap();

    for (name, file) in [
        ("simple lossless", simple_ll),
        ("simple lossy", simple_ly),
        ("extended lossy alpha", ext_ly_alpha),
        ("animation", anim_file.clone()),
    ] {
        for layout in [PixelLayout::Rgba8, PixelLayout::Rgb8] {
            let options = DecodeOptions { layout, ..RGBA };
            let expected = decode_animation(&file, &options).unwrap();

            // 1. Every single 2-part split point 0..=file.len().
            for split in 0..=file.len() {
                let mut dec = StreamDecoder::new(options);
                let mut got = Vec::new();
                dec.push(&file[..split], |f| {
                    assert_eq!(f.layout, layout);
                    got.push((f.index, f.width, f.height, f.duration_ms, f.pixels.to_vec()));
                })
                .unwrap_or_else(|e| panic!("{name} split {split} part 1: {e}"));
                dec.push(&file[split..], |f| {
                    assert_eq!(f.layout, layout);
                    got.push((f.index, f.width, f.height, f.duration_ms, f.pixels.to_vec()));
                })
                .unwrap_or_else(|e| panic!("{name} split {split} part 2: {e}"));
                let hdr = dec.header().expect("header parsed");
                assert_eq!((hdr.width, hdr.height), (expected.width, expected.height));
                assert_eq!(hdr.loop_count, expected.loop_count);
                assert_eq!(hdr.background_rgba, expected.background_rgba);
                assert_eq!(dec.frames_emitted(), expected.frames.len() as u32);
                dec.finish()
                    .unwrap_or_else(|e| panic!("{name} split {split} finish: {e}"));
                assert_eq!(got.len(), expected.frames.len(), "{name} split {split}");
                for (i, exp) in expected.frames.iter().enumerate() {
                    assert_eq!(got[i].0, i as u32);
                    assert_eq!((got[i].1, got[i].2), (exp.image.width, exp.image.height));
                    assert_eq!(got[i].3, exp.duration_ms);
                    assert_eq!(got[i].4, exp.image.pixels, "{name} split {split} frame {i}");
                }
            }

            // 2. Byte-by-byte streaming with interleaved empty pushes and trailing garbage.
            let mut dec = StreamDecoder::new(options);
            let mut got = Vec::new();
            let mut emit_offsets = Vec::new();
            for (pos, &byte) in file.iter().enumerate() {
                dec.push(&[], |_| panic!("empty push emitted frame"))
                    .unwrap();
                dec.push(&[byte], |f| {
                    emit_offsets.push(pos);
                    got.push(f.pixels.to_vec());
                })
                .unwrap();
            }
            // Trailing bytes past RIFF end are ignored.
            dec.push(b"EXTRA_TRAILING_BYTES", |_| {
                panic!("trailing bytes emitted frame")
            })
            .unwrap();
            dec.finish().unwrap();
            assert_eq!(got.len(), expected.frames.len());
            for (i, exp) in expected.frames.iter().enumerate() {
                assert_eq!(got[i], exp.image.pixels, "{name} byte-by-byte frame {i}");
            }
            // Verify animations emit frames strictly incrementally before the final byte.
            if expected.frames.len() > 1 {
                assert!(
                    emit_offsets[0] < emit_offsets[1] && emit_offsets[1] < emit_offsets[2],
                    "expected strictly incremental emission: {emit_offsets:?}"
                );
                assert!(emit_offsets[0] < file.len() / 2);
            }
        }
    }
}

#[test]
fn encode_animation_and_stream_match_pillow_reference() {
    use std::io::Write;
    use std::path::Path;
    use std::process::{Command, Stdio};

    let python = Path::new("/tmp/pdfc-ref-codecs/bin/python");
    if !python.exists() {
        return;
    }

    // 1. Encode a 3-frame lossless WebP animation (sub-rects, AlphaBlend, Overwrite, Dispose::Background)
    //    and verify Pillow (libwebp) decodes exact identical canvases, durations and loop count.
    let w = 12u32;
    let h = 8u32;
    let base = solid(w as usize, h as usize, [20, 50, 200, 255]);
    let red_patch = solid(4, 4, [230, 30, 40, 255]);
    let semi_green = solid(6, 4, [20, 220, 60, 128]);
    let file = encode_animation(
        AnimationCanvas {
            width: w,
            height: h,
        },
        &[
            AnimationFrameInput {
                pixels: &base,
                layout: PixelLayout::Rgba8,
                x: 0,
                y: 0,
                width: w,
                height: h,
                duration_ms: 40,
                blend: BlendMethod::Overwrite,
                dispose: DisposeMethod::None,
                encoding: None,
            },
            AnimationFrameInput {
                pixels: &red_patch,
                layout: PixelLayout::Rgba8,
                x: 2,
                y: 2,
                width: 4,
                height: 4,
                duration_ms: 60,
                blend: BlendMethod::Overwrite,
                dispose: DisposeMethod::Background,
                encoding: None,
            },
            AnimationFrameInput {
                pixels: &semi_green,
                layout: PixelLayout::Rgba8,
                x: 4,
                y: 2,
                width: 6,
                height: 4,
                duration_ms: 80,
                blend: BlendMethod::AlphaBlend,
                dispose: DisposeMethod::None,
                encoding: None,
            },
        ],
        &AnimationOptions {
            loop_count: 2,
            background_rgba: [0, 0, 0, 0],
            encoding: FrameEncoding::Lossless(LosslessOptions {
                effort: 2,
                exact: true,
            }),
        },
        &Limits::default(),
    )
    .unwrap();

    let mut dec = StreamDecoder::new(rgba_options());
    let mut rust_frames = Vec::new();
    for chunk in file.chunks(17) {
        dec.push(chunk, |f| {
            rust_frames.push((f.duration_ms, f.pixels.to_vec()));
        })
        .unwrap();
    }
    dec.finish().unwrap();

    let script = r"
import io, sys, struct
from PIL import Image

data = sys.stdin.buffer.read()
im = Image.open(io.BytesIO(data))
out = bytearray()
out += struct.pack('<II', im.n_frames, int(im.info.get('loop', 0)))
for i in range(im.n_frames):
    im.seek(i)
    raw = im.convert('RGBA').tobytes()
    dur = int(im.info.get('duration', 0))
    out += struct.pack('<II', dur, len(raw)) + raw
sys.stdout.buffer.write(out)
";
    let mut child = Command::new(python)
        .arg("-c")
        .arg(script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&file).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "pillow failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let buf = &output.stdout;
    let n_frames = u32::from_le_bytes(buf[0..4].try_into().unwrap()) as usize;
    let loop_count = u32::from_le_bytes(buf[4..8].try_into().unwrap());
    assert_eq!(n_frames, 3);
    assert_eq!(loop_count, 2);
    let mut pos = 8;
    for (i, (rust_dur, rust_px)) in rust_frames.iter().enumerate() {
        let dur = u32::from_le_bytes(buf[pos..pos + 4].try_into().unwrap());
        let len = u32::from_le_bytes(buf[pos + 4..pos + 8].try_into().unwrap()) as usize;
        pos += 8;
        let pillow_px = &buf[pos..pos + len];
        pos += len;
        assert_eq!(dur, *rust_dur, "frame {i} duration");
        assert_eq!(pillow_px, rust_px.as_slice(), "frame {i} canvas mismatch");
    }
    assert_eq!(pos, buf.len());

    // 2. Decode a Pillow-generated animated WebP via StreamDecoder and compare exact canvases.
    let gen_script = r"
import io, sys, struct
from PIL import Image

f0 = Image.new('RGBA', (10, 8), (15, 45, 95, 255))
f1 = Image.new('RGBA', (10, 8), (15, 45, 95, 255))
for y in range(2, 6):
    for x in range(2, 8):
        f1.putpixel((x, y), (220, 40, 20, 255))
f2 = Image.new('RGBA', (10, 8), (0, 0, 0, 0))
for y in range(1, 7):
    for x in range(1, 9):
        f2.putpixel((x, y), (40, 200, 120, 180))

buf = io.BytesIO()
f0.save(buf, format='WEBP', save_all=True, append_images=[f1, f2], duration=[30, 50, 70], loop=4, lossless=True)
webp_bytes = buf.getvalue()
im = Image.open(io.BytesIO(webp_bytes))
out = bytearray()
out += struct.pack('<I', len(webp_bytes)) + webp_bytes
out += struct.pack('<I', im.n_frames)
for i in range(im.n_frames):
    im.seek(i)
    raw = im.convert('RGBA').tobytes()
    out += struct.pack('<I', len(raw)) + raw
sys.stdout.buffer.write(out)
";
    let output = Command::new(python)
        .arg("-c")
        .arg(gen_script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "pillow gen failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let buf = &output.stdout;
    let webp_len = u32::from_le_bytes(buf[0..4].try_into().unwrap()) as usize;
    let webp_bytes = &buf[4..4 + webp_len];
    let mut pos = 4 + webp_len;
    let n_frames = u32::from_le_bytes(buf[pos..pos + 4].try_into().unwrap()) as usize;
    pos += 4;
    let mut pillow_frames = Vec::new();
    for _ in 0..n_frames {
        let len = u32::from_le_bytes(buf[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        pillow_frames.push(buf[pos..pos + len].to_vec());
        pos += len;
    }

    let mut dec = StreamDecoder::new(rgba_options());
    let mut stream_frames = Vec::new();
    for &b in webp_bytes {
        dec.push(&[b], |f| stream_frames.push(f.pixels.to_vec()))
            .unwrap();
    }
    assert_eq!(dec.header().unwrap().loop_count, 4);
    dec.finish().unwrap();
    assert_eq!(stream_frames, pillow_frames);
}
