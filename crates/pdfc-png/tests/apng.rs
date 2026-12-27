//! Animated PNG decoding from hand-built files.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_possible_truncation
)]

mod common;

use common::{Rng, SIGNATURE, chunk, ihdr};
use pdfc_png::{
    Animation, AnimationControl, BitDepth, BlendOp, ColorType, DecodeError, DecodeOptions,
    DisposeOp, EncodeOptions, Frame, FrameControl, Header, ImageInfo, Limits, Metadata,
    OutputFormat, TextEntry, Transparency, decode, decode_animation, decode_with, encode,
    encode_animation, raw_image_data,
};

/// The zlib image data of `pixels` (RGBA8) as our encoder writes it.
fn image_data(pixels: &[u8], width_px: u32, height_px: u32) -> Vec<u8> {
    let file = encode(
        pixels,
        width_px,
        height_px,
        &EncodeOptions::new(ColorType::Rgba),
    )
    .unwrap();
    raw_image_data(&file, &DecodeOptions::default())
        .unwrap()
        .data
}

#[allow(clippy::too_many_arguments)]
fn fctl(sequence: u32, w: u32, h: u32, x: u32, y: u32, dispose: u8, blend: u8) -> Vec<u8> {
    let mut data = Vec::new();
    for value in [sequence, w, h, x, y] {
        data.extend_from_slice(&value.to_be_bytes());
    }
    data.extend_from_slice(&1u16.to_be_bytes());
    data.extend_from_slice(&30u16.to_be_bytes());
    data.extend_from_slice(&[dispose, blend]);
    data
}

fn fdat(sequence: u32, data: &[u8]) -> Vec<u8> {
    let mut out = sequence.to_be_bytes().to_vec();
    out.extend_from_slice(data);
    chunk(*b"fdAT", &out)
}

struct Built {
    file: Vec<u8>,
    first: Vec<u8>,
    second: Vec<u8>,
}

/// A 6x4 animation of two frames; the static image is the first frame
/// unless `hidden` (then it is a separate, hidden image).
fn build(hidden: bool) -> Built {
    let mut rng = Rng::new(20);
    let first = rng.bytes(6 * 4 * 4);
    let second = rng.bytes(3 * 2 * 4);
    let mut file = SIGNATURE.to_vec();
    file.extend(chunk(*b"IHDR", &ihdr(6, 4, 8, 6, 0)));
    let mut actl = 2u32.to_be_bytes().to_vec();
    actl.extend_from_slice(&0u32.to_be_bytes());
    file.extend(chunk(*b"acTL", &actl));
    let mut sequence = 0;
    if hidden {
        file.extend(chunk(*b"IDAT", &image_data(&first, 6, 4)));
        file.extend(chunk(*b"fcTL", &fctl(sequence, 6, 4, 0, 0, 0, 0)));
        sequence += 1;
        file.extend(fdat(sequence, &image_data(&first, 6, 4)));
        sequence += 1;
    } else {
        file.extend(chunk(*b"fcTL", &fctl(sequence, 6, 4, 0, 0, 0, 0)));
        sequence += 1;
        file.extend(chunk(*b"IDAT", &image_data(&first, 6, 4)));
    }
    file.extend(chunk(*b"fcTL", &fctl(sequence, 3, 2, 2, 1, 1, 1)));
    sequence += 1;
    // The second frame's data split over two fdAT chunks.
    let data = image_data(&second, 3, 2);
    let (head, tail) = data.split_at(data.len() / 2);
    file.extend(fdat(sequence, head));
    file.extend(fdat(sequence + 1, tail));
    file.extend(chunk(*b"IEND", &[]));
    Built {
        file,
        first,
        second,
    }
}

#[test]
fn frames_decode_with_their_controls() {
    for hidden in [false, true] {
        let built = build(hidden);
        let animation = decode_animation(&built.file, &DecodeOptions::default()).unwrap();
        let control = animation.info.animation.unwrap();
        assert_eq!((control.frame_count, control.play_count), (2, 0));
        assert_eq!(animation.frames.len(), 2);
        assert_eq!(animation.frames[0].pixels, built.first);
        assert_eq!(animation.frames[1].pixels, built.second);
        let second = animation.frames[1].control;
        assert_eq!((second.width_px, second.height_px), (3, 2));
        assert_eq!((second.x_offset_px, second.y_offset_px), (2, 1));
        assert_eq!((second.delay_numerator, second.delay_denominator), (1, 30));
        assert_eq!(second.dispose_op, DisposeOp::Background);
        assert_eq!(second.blend_op, BlendOp::Over);
        assert_eq!(animation.hidden_image.is_some(), hidden);
        // The still decode sees the static image either way.
        assert_eq!(
            decode_with(&built.file, &DecodeOptions::default())
                .unwrap()
                .pixels,
            built.first
        );
    }
}

#[test]
fn frame_limit_and_bad_regions_are_errors() {
    let built = build(false);
    let options = DecodeOptions {
        limits: Limits {
            max_frames: 1,
            ..Limits::default()
        },
        ..DecodeOptions::default()
    };
    assert!(matches!(
        decode_animation(&built.file, &options),
        Err(DecodeError::LimitExceeded(_))
    ));

    // A frame that leaves the canvas.
    let mut file = SIGNATURE.to_vec();
    file.extend(chunk(*b"IHDR", &ihdr(6, 4, 8, 6, 0)));
    let mut actl = 1u32.to_be_bytes().to_vec();
    actl.extend_from_slice(&0u32.to_be_bytes());
    file.extend(chunk(*b"acTL", &actl));
    file.extend(chunk(*b"IDAT", &image_data(&[0; 96], 6, 4)));
    file.extend(chunk(*b"fcTL", &fctl(0, 5, 4, 2, 0, 0, 0)));
    file.extend(fdat(1, &image_data(&[0; 80], 5, 4)));
    file.extend(chunk(*b"IEND", &[]));
    assert!(decode_animation(&file, &DecodeOptions::default()).is_err());
}

#[test]
fn a_still_image_is_a_one_frame_animation() {
    let file = encode(&[1, 2, 3, 4], 1, 1, &EncodeOptions::new(ColorType::Rgba)).unwrap();
    let animation = decode_animation(&file, &DecodeOptions::default()).unwrap();
    assert!(animation.info.animation.is_none());
    assert_eq!(animation.frames.len(), 1);
    assert_eq!(animation.frames[0].pixels, [1, 2, 3, 4]);
}

#[test]
fn truncated_and_reordered_animations_do_not_panic() {
    let built = build(true);
    for length in 0..built.file.len() {
        let _ = decode_animation(&built.file[..length], &DecodeOptions::default());
    }
    let mut rng = Rng::new(21);
    let unchecked = DecodeOptions {
        check_crc: false,
        ..DecodeOptions::default()
    };
    for _ in 0..2000 {
        let mut corrupt = built.file.clone();
        let at = 8 + rng.below(corrupt.len() as u64 - 8) as usize;
        corrupt[at] = rng.next_u64() as u8;
        let _ = decode_animation(&corrupt, &unchecked);
    }
}

fn solid(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for _ in 0..(w * h) {
        out.extend_from_slice(&px);
    }
    out
}

fn pixel(canvas: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * w + x) * 4) as usize;
    [canvas[i], canvas[i + 1], canvas[i + 2], canvas[i + 3]]
}

#[allow(clippy::too_many_arguments)]
fn make_fc(
    w: u32,
    h: u32,
    x: u32,
    y: u32,
    delay_num: u16,
    delay_den: u16,
    dispose_op: DisposeOp,
    blend_op: BlendOp,
) -> FrameControl {
    FrameControl {
        sequence_number: 999, // encoder must assign fresh sequential numbers
        width_px: w,
        height_px: h,
        x_offset_px: x,
        y_offset_px: y,
        delay_numerator: delay_num,
        delay_denominator: delay_den,
        dispose_op,
        blend_op,
    }
}

fn make_animation(
    w: u32,
    h: u32,
    play_count: u32,
    frames: Vec<Frame>,
    hidden_image: Option<Vec<u8>>,
) -> Animation {
    Animation {
        info: ImageInfo {
            header: Header {
                width_px: w,
                height_px: h,
                bit_depth: BitDepth::Eight,
                color_type: ColorType::Rgba,
                interlaced: false,
            },
            palette: None,
            transparency: None,
            metadata: Metadata::default(),
            animation: Some(AnimationControl {
                frame_count: frames.len() as u32,
                play_count,
            }),
        },
        color_type: ColorType::Rgba,
        bit_depth: BitDepth::Eight,
        frames,
        hidden_image,
    }
}

/// Parses raw PNG chunk types, offsets, payloads and CRCs from `file`.
fn parse_raw_chunks(file: &[u8]) -> Vec<([u8; 4], usize, &[u8], u32)> {
    assert_eq!(&file[..8], &SIGNATURE);
    let mut pos = 8;
    let mut out = Vec::new();
    while pos < file.len() {
        let len = u32::from_be_bytes(file[pos..pos + 4].try_into().unwrap()) as usize;
        let kind: [u8; 4] = file[pos + 4..pos + 8].try_into().unwrap();
        let data = &file[pos + 8..pos + 8 + len];
        let crc = u32::from_be_bytes(file[pos + 8 + len..pos + 12 + len].try_into().unwrap());
        assert_eq!(
            pdfc_flate::crc32(&file[pos + 4..pos + 8 + len]),
            crc,
            "bad CRC on {:?}",
            std::str::from_utf8(&kind)
        );
        out.push((kind, pos, data, crc));
        pos += 12 + len;
    }
    out
}

#[test]
fn encode_animation_chunk_ordering_crc_and_round_trip() {
    let mut rng = Rng::new(77);
    let poster = rng.bytes(6 * 4 * 4);
    let f0_full = rng.bytes(6 * 4 * 4);
    let f0_sub = rng.bytes(3 * 2 * 4);
    let f1 = rng.bytes(4 * 3 * 4);
    let f2 = rng.bytes(2 * 2 * 4);

    for (hidden, interlaced, level) in [
        (false, false, 6u8),
        (true, false, 6),
        (false, false, 0),
        (false, false, 1),
        (true, true, 6),
    ] {
        let frames = vec![
            Frame {
                control: if hidden {
                    make_fc(3, 2, 1, 1, 5, 0, DisposeOp::Background, BlendOp::Source)
                } else {
                    make_fc(6, 4, 0, 0, 5, 0, DisposeOp::None, BlendOp::Source)
                },
                pixels: if hidden {
                    f0_sub.clone()
                } else {
                    f0_full.clone()
                },
            },
            Frame {
                control: make_fc(4, 3, 2, 1, 1, 20, DisposeOp::Previous, BlendOp::Over),
                pixels: f1.clone(),
            },
            Frame {
                control: make_fc(2, 2, 0, 2, 3, 100, DisposeOp::None, BlendOp::Source),
                pixels: f2.clone(),
            },
        ];
        let anim = make_animation(6, 4, 3, frames, hidden.then(|| poster.clone()));
        let mut opts = EncodeOptions::new(ColorType::Rgba);
        opts.interlaced = interlaced;
        opts.level = level;
        opts.metadata.texts.push(TextEntry::latin1("Title", "Demo"));

        let bytes = encode_animation(&anim, &opts, &Limits::default()).unwrap();
        let chunks = parse_raw_chunks(&bytes);
        let kinds: Vec<[u8; 4]> = chunks.iter().map(|c| c.0).collect();
        if hidden {
            assert_eq!(
                kinds,
                vec![
                    *b"IHDR", *b"acTL", *b"tEXt", *b"IDAT", *b"fcTL", *b"fdAT", *b"fcTL", *b"fdAT",
                    *b"fcTL", *b"fdAT", *b"IEND"
                ]
            );
        } else {
            assert_eq!(
                kinds,
                vec![
                    *b"IHDR", *b"acTL", *b"tEXt", *b"fcTL", *b"IDAT", *b"fcTL", *b"fdAT", *b"fcTL",
                    *b"fdAT", *b"IEND"
                ]
            );
        }

        // Check strictly increasing sequence numbers across fcTL and fdAT.
        let seqs: Vec<u32> = chunks
            .iter()
            .filter(|c| c.0 == *b"fcTL" || c.0 == *b"fdAT")
            .map(|c| u32::from_be_bytes(c.2[0..4].try_into().unwrap()))
            .collect();
        let expected_seqs: Vec<u32> = (0..seqs.len() as u32).collect();
        assert_eq!(seqs, expected_seqs);

        // Verify bad CRC on acTL, fcTL, IDAT or fdAT is rejected.
        for &(kind, offset, data, _) in &chunks {
            if matches!(&kind, b"acTL" | b"fcTL" | b"IDAT" | b"fdAT") {
                let mut damaged = bytes.clone();
                damaged[offset + 8 + data.len()] ^= 0x80;
                assert_eq!(
                    decode_animation(&damaged, &DecodeOptions::default()).unwrap_err(),
                    DecodeError::CrcMismatch { chunk: kind }
                );
            }
        }

        // Static decode sees the hidden poster or frame 0.
        let still = decode(&bytes).unwrap();
        assert_eq!(&still.pixels, if hidden { &poster } else { &f0_full });

        // Animation decode round-trips all metadata, controls and pixels.
        let decoded = decode_animation(&bytes, &DecodeOptions::default()).unwrap();
        assert_eq!(
            decoded.info.animation,
            Some(AnimationControl {
                frame_count: 3,
                play_count: 3,
            })
        );
        assert_eq!(
            decoded.hidden_image.as_deref(),
            hidden.then_some(poster.as_slice())
        );
        assert_eq!(decoded.frames.len(), 3);
        assert_eq!(
            &decoded.frames[0].pixels,
            if hidden { &f0_sub } else { &f0_full }
        );
        assert_eq!(decoded.frames[1].pixels, f1);
        assert_eq!(decoded.frames[2].pixels, f2);
        assert_eq!(decoded.frames[0].control.delay_numerator, 5);
        assert_eq!(decoded.frames[0].control.delay_denominator, 0);
        assert_eq!(decoded.frames[0].control.effective_delay_denominator(), 100);
        assert_eq!(decoded.frames[0].control.delay_ms(), 50);
    }
}

#[test]
fn visit_rgba8_frames_all_disposals_and_blends() {
    let w = 6u32;
    let h = 4u32;
    let blue = [10, 20, 220, 255];
    let red_half = [240, 20, 10, 128];
    let green = [20, 220, 40, 255];
    let clear_tint = [50, 60, 70, 0];
    let purple_semi = [160, 40, 200, 100];

    let frames = vec![
        // Frame 0: full opaque blue, DisposeOp::None.
        Frame {
            control: make_fc(w, h, 0, 0, 5, 0, DisposeOp::None, BlendOp::Source),
            pixels: solid(w, h, blue),
        },
        // Frame 1: 3x2 semi-transparent red at (1,1) with BlendOp::Over and DisposeOp::Previous.
        // Only the (1..4, 1..3) rect is saved and restored after visiting!
        Frame {
            control: make_fc(3, 2, 1, 1, 1, 10, DisposeOp::Previous, BlendOp::Over),
            pixels: solid(3, 2, red_half),
        },
        // Frame 2: 2x2 opaque green at (2,1) with BlendOp::Source and DisposeOp::Background.
        // Sees blue restored everywhere (not frame 1's red), then clears (2..4, 1..3) to transparent.
        Frame {
            control: make_fc(2, 2, 2, 1, 0, 0, DisposeOp::Background, BlendOp::Source),
            pixels: solid(2, 2, green),
        },
        // Frame 3: 3x2 semi-transparent purple at (1,1) with BlendOp::Over, DisposeOp::None.
        // Overlaps blue at x=1 and cleared transparent [0,0,0,0] at x=2..4!
        Frame {
            control: make_fc(3, 2, 1, 1, 1, 30, DisposeOp::None, BlendOp::Over),
            pixels: solid(3, 2, purple_semi),
        },
        // Frame 4: 2x2 fully transparent [50,60,70,0] at (0,0) with BlendOp::Source.
        // Source overwrites alpha to 0 (unlike Over which would keep blue).
        Frame {
            control: make_fc(2, 2, 0, 0, 2, 5, DisposeOp::None, BlendOp::Source),
            pixels: solid(2, 2, clear_tint),
        },
    ];
    let anim = make_animation(w, h, 0, frames, None);
    let encoded = encode_animation(
        &anim,
        &EncodeOptions::new(ColorType::Rgba),
        &Limits::default(),
    )
    .unwrap();
    let decoded = decode_animation(&encoded, &DecodeOptions::default()).unwrap();

    let mut visited = Vec::new();
    let mut delays = Vec::new();
    decoded
        .visit_rgba8_frames(
            |frame| {
                assert_eq!((frame.width_px, frame.height_px), (w, h));
                delays.push((
                    frame.index,
                    frame.delay_numerator,
                    frame.delay_denominator,
                    frame.delay_ms(),
                ));
                visited.push(frame.pixels.to_vec());
            },
            &Limits::default(),
        )
        .unwrap();

    assert_eq!(visited.len(), 5);
    assert_eq!(
        delays,
        vec![
            (0, 5, 100, 50),
            (1, 1, 10, 100),
            (2, 0, 100, 0),
            (3, 1, 30, 33),
            (4, 2, 5, 400),
        ]
    );

    // Frame 0: all blue.
    assert_eq!(visited[0], solid(w, h, blue));

    // Frame 1: red_half over opaque blue inside (1..4, 1..3), blue elsewhere.
    // Exact integer Porter-Duff Over: (s*128 + d*127 + 127) / 255.
    let blended_red_blue = [
        ((240u32 * 128 + 10 * 127 + 127) / 255) as u8,
        ((20u32 * 128 + 20 * 127 + 127) / 255) as u8,
        ((10u32 * 128 + 220 * 127 + 127) / 255) as u8,
        255,
    ];
    for y in 0..h {
        for x in 0..w {
            let want = if (1..4).contains(&x) && (1..3).contains(&y) {
                blended_red_blue
            } else {
                blue
            };
            assert_eq!(pixel(&visited[1], w, x, y), want, "f1 ({x},{y})");
        }
    }

    // Frame 2: Previous restored blue before frame 2, then green at (2..4, 1..3).
    for y in 0..h {
        for x in 0..w {
            let want = if (2..4).contains(&x) && (1..3).contains(&y) {
                green
            } else {
                blue
            };
            assert_eq!(pixel(&visited[2], w, x, y), want, "f2 ({x},{y})");
        }
    }

    // Frame 3: Background cleared (2..4, 1..3) to [0,0,0,0]. Purple over blue at x=1,
    // purple over transparent (= purple) at x=2..4, blue elsewhere.
    let blended_purple_blue = [
        ((160u32 * 100 + 10 * 155 + 127) / 255) as u8,
        ((40u32 * 100 + 20 * 155 + 127) / 255) as u8,
        ((200u32 * 100 + 220 * 155 + 127) / 255) as u8,
        255,
    ];
    for y in 0..h {
        for x in 0..w {
            let want = if x == 1 && (1..3).contains(&y) {
                blended_purple_blue
            } else if (2..4).contains(&x) && (1..3).contains(&y) {
                purple_semi
            } else {
                blue
            };
            assert_eq!(pixel(&visited[3], w, x, y), want, "f3 ({x},{y})");
        }
    }

    // Frame 4: Source overwrote (0..2, 0..2) with clear_tint including alpha=0;
    // rest of canvas retains frame 3.
    for y in 0..h {
        for x in 0..w {
            let want = if x < 2 && y < 2 {
                clear_tint
            } else {
                pixel(&visited[3], w, x, y)
            };
            assert_eq!(pixel(&visited[4], w, x, y), want, "f4 ({x},{y})");
        }
    }
}

#[test]
fn frame_zero_dispose_previous_acts_as_background() {
    let w = 4u32;
    let h = 4u32;
    let frames = vec![
        Frame {
            control: make_fc(w, h, 0, 0, 1, 10, DisposeOp::Previous, BlendOp::Source),
            pixels: solid(w, h, [255, 0, 0, 255]),
        },
        Frame {
            control: make_fc(2, 2, 1, 1, 1, 10, DisposeOp::None, BlendOp::Over),
            pixels: solid(2, 2, [0, 255, 0, 200]),
        },
    ];
    let anim = make_animation(w, h, 0, frames, None);
    let mut visited = Vec::new();
    anim.visit_rgba8_frames(|f| visited.push(f.pixels.to_vec()), &Limits::default())
        .unwrap();
    assert_eq!(visited[0], solid(w, h, [255, 0, 0, 255]));
    for y in 0..h {
        for x in 0..w {
            let want = if (1..3).contains(&x) && (1..3).contains(&y) {
                [0, 255, 0, 200]
            } else {
                [0, 0, 0, 0]
            };
            assert_eq!(pixel(&visited[1], w, x, y), want);
        }
    }
}

#[test]
fn visit_rgba8_frames_converts_native_indexed_animation() {
    // Hand-build a 2-frame Indexed APNG with tRNS and decode in OutputFormat::Native.
    let mut file = SIGNATURE.to_vec();
    file.extend(chunk(*b"IHDR", &ihdr(2, 2, 8, 3, 0)));
    file.extend(chunk(*b"PLTE", &[255, 0, 0, 0, 255, 0, 0, 0, 255]));
    file.extend(chunk(*b"tRNS", &[255, 0])); // index 0 opaque red, index 1 transparent, index 2 opaque blue
    let mut actl = 2u32.to_be_bytes().to_vec();
    actl.extend_from_slice(&0u32.to_be_bytes());
    file.extend(chunk(*b"acTL", &actl));
    file.extend(chunk(*b"fcTL", &fctl(0, 2, 2, 0, 0, 0, 0)));
    // Row 0: [0, 0], Row 1: [0, 0] (all red)
    let idat = pdfc_flate::zlib_compress(&[0, 0, 0, 0, 0, 0], 6);
    file.extend(chunk(*b"IDAT", &idat));
    // Frame 1: 2x2 with index 1 (transparent) and index 2 (blue), BlendOp::Over.
    file.extend(chunk(*b"fcTL", &fctl(1, 2, 2, 0, 0, 0, 1)));
    let f1 = pdfc_flate::zlib_compress(&[0, 1, 2, 0, 2, 1], 6);
    file.extend(fdat(2, &f1));
    file.extend(chunk(*b"IEND", &[]));

    let native = decode_animation(&file, &DecodeOptions::default()).unwrap();
    assert_eq!(native.color_type, ColorType::Indexed);
    let mut native_frames = Vec::new();
    native
        .visit_rgba8_frames(
            |f| native_frames.push(f.pixels.to_vec()),
            &Limits::default(),
        )
        .unwrap();

    let rgba_opts = DecodeOptions {
        output: OutputFormat::Rgba8,
        ..DecodeOptions::default()
    };
    let rgba = decode_animation(&file, &rgba_opts).unwrap();
    let mut rgba_frames = Vec::new();
    rgba.visit_rgba8_frames(|f| rgba_frames.push(f.pixels.to_vec()), &Limits::default())
        .unwrap();

    assert_eq!(native_frames, rgba_frames);
    // Frame 1: transparent index 1 keeps red underneath; index 2 draws blue.
    assert_eq!(pixel(&native_frames[1], 2, 0, 0), [255, 0, 0, 255]);
    assert_eq!(pixel(&native_frames[1], 2, 1, 0), [0, 0, 255, 255]);
    assert_eq!(pixel(&native_frames[1], 2, 0, 1), [0, 0, 255, 255]);
    assert_eq!(pixel(&native_frames[1], 2, 1, 1), [255, 0, 0, 255]);

    // Also verify Transparency import is used for an RGB+tRNS native animation.
    let mut rgb_anim = Animation {
        info: ImageInfo {
            header: Header {
                width_px: 2,
                height_px: 1,
                bit_depth: BitDepth::Eight,
                color_type: ColorType::Rgb,
                interlaced: false,
            },
            palette: None,
            transparency: Some(Transparency::Rgb([1, 2, 3])),
            metadata: Metadata::default(),
            animation: None,
        },
        color_type: ColorType::Rgb,
        bit_depth: BitDepth::Eight,
        frames: vec![Frame {
            control: make_fc(2, 1, 0, 0, 1, 10, DisposeOp::None, BlendOp::Source),
            pixels: vec![1, 2, 3, 9, 8, 7],
        }],
        hidden_image: None,
    };
    let mut out = Vec::new();
    rgb_anim
        .visit_rgba8_frames(|f| out.push(f.pixels.to_vec()), &Limits::default())
        .unwrap();
    assert_eq!(out[0], vec![1, 2, 3, 0, 9, 8, 7, 255]);
    rgb_anim.info.transparency = None;
}

#[test]
fn apng_sequence_and_count_errors_are_rejected() {
    // Mismatched acTL frame_count (declares 3, file has 2).
    let mut file = SIGNATURE.to_vec();
    file.extend(chunk(*b"IHDR", &ihdr(2, 2, 8, 6, 0)));
    let mut actl = 3u32.to_be_bytes().to_vec();
    actl.extend_from_slice(&0u32.to_be_bytes());
    file.extend(chunk(*b"acTL", &actl));
    file.extend(chunk(*b"fcTL", &fctl(0, 2, 2, 0, 0, 0, 0)));
    file.extend(chunk(
        *b"IDAT",
        &image_data(&solid(2, 2, [1, 2, 3, 255]), 2, 2),
    ));
    file.extend(chunk(*b"fcTL", &fctl(1, 2, 2, 0, 0, 0, 0)));
    file.extend(fdat(2, &image_data(&solid(2, 2, [4, 5, 6, 255]), 2, 2)));
    file.extend(chunk(*b"IEND", &[]));
    assert!(matches!(
        decode_animation(&file, &DecodeOptions::default()),
        Err(DecodeError::InvalidChunk { chunk, .. }) if chunk == *b"acTL"
    ));

    // Out-of-order sequence number on fdAT.
    let mut bad_seq = SIGNATURE.to_vec();
    bad_seq.extend(chunk(*b"IHDR", &ihdr(2, 2, 8, 6, 0)));
    let mut actl = 2u32.to_be_bytes().to_vec();
    actl.extend_from_slice(&0u32.to_be_bytes());
    bad_seq.extend(chunk(*b"acTL", &actl));
    bad_seq.extend(chunk(*b"fcTL", &fctl(0, 2, 2, 0, 0, 0, 0)));
    bad_seq.extend(chunk(
        *b"IDAT",
        &image_data(&solid(2, 2, [1, 2, 3, 255]), 2, 2),
    ));
    bad_seq.extend(chunk(*b"fcTL", &fctl(1, 2, 2, 0, 0, 0, 0)));
    bad_seq.extend(fdat(5, &image_data(&solid(2, 2, [4, 5, 6, 255]), 2, 2)));
    bad_seq.extend(chunk(*b"IEND", &[]));
    assert!(matches!(
        decode_animation(&bad_seq, &DecodeOptions::default()),
        Err(DecodeError::InvalidChunk { chunk, .. }) if chunk == *b"fdAT"
    ));
}

#[test]
fn encode_and_composite_match_pillow_reference() {
    use std::io::Write;
    use std::path::Path;
    use std::process::{Command, Stdio};

    let python = Path::new("/tmp/pdfc-ref-codecs/bin/python");
    if !python.exists() {
        return;
    }

    // 1. Encode two animations (without and with hidden poster) exercising all disposals,
    // Source/Over blending (with opaque and fully transparent pixels where Pillow's APNG
    // reader agrees with the PNG spec), sub-rectangles, and zero delay denominator.
    let w = 8u32;
    let h = 6u32;
    let base = solid(w, h, [20, 40, 200, 255]);
    let mut overlay = solid(4, 3, [220, 30, 40, 255]);
    // Make checkerboard pixels fully transparent so Over reveals the canvas underneath.
    for y in 0..3u32 {
        for x in 0..4u32 {
            if (x + y) % 2 == 0 {
                let i = ((y * 4 + x) * 4) as usize;
                overlay[i..i + 4].copy_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
    let patch_green = solid(3, 3, [30, 210, 50, 255]);
    let patch_yellow = solid(4, 2, [240, 220, 20, 255]);
    let poster = solid(w, h, [120, 120, 120, 255]);

    for hidden in [false, true] {
        let frames = vec![
            Frame {
                control: make_fc(w, h, 0, 0, 5, 0, DisposeOp::None, BlendOp::Source),
                pixels: base.clone(),
            },
            Frame {
                control: make_fc(4, 3, 2, 1, 1, 20, DisposeOp::Previous, BlendOp::Over),
                pixels: overlay.clone(),
            },
            Frame {
                control: make_fc(3, 3, 1, 2, 1, 10, DisposeOp::Background, BlendOp::Source),
                pixels: patch_green.clone(),
            },
            Frame {
                control: make_fc(4, 2, 2, 2, 2, 25, DisposeOp::None, BlendOp::Over),
                pixels: patch_yellow.clone(),
            },
        ];
        let anim = make_animation(w, h, 2, frames, hidden.then(|| poster.clone()));
        let encoded = encode_animation(
            &anim,
            &EncodeOptions::new(ColorType::Rgba),
            &Limits::default(),
        )
        .unwrap();
        let decoded = decode_animation(&encoded, &DecodeOptions::default()).unwrap();
        let mut rust_canvases = Vec::new();
        decoded
            .visit_rgba8_frames(
                |f| rust_canvases.push(f.pixels.to_vec()),
                &Limits::default(),
            )
            .unwrap();

        let script = r"
import io, sys, struct
from PIL import Image

data = sys.stdin.buffer.read()
im = Image.open(io.BytesIO(data))
out = bytearray()
out += struct.pack('<II', im.n_frames, int(im.info.get('loop', 0)))
start = 1 if im.info.get('default_image') else 0
out += struct.pack('<I', start)
for i in range(start, im.n_frames):
    im.seek(i)
    dur = int(round(im.info.get('duration', 0)))
    rgba = im.convert('RGBA').tobytes()
    out += struct.pack('<II', dur, len(rgba))
    out += rgba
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
        child.stdin.take().unwrap().write_all(&encoded).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "pillow failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let buf = &output.stdout;
        let n_frames = u32::from_le_bytes(buf[0..4].try_into().unwrap());
        let loop_count = u32::from_le_bytes(buf[4..8].try_into().unwrap());
        let start = u32::from_le_bytes(buf[8..12].try_into().unwrap());
        assert_eq!(loop_count, 2);
        assert_eq!(start, u32::from(hidden));
        assert_eq!(n_frames - start, 4);
        let mut pos = 12;
        let expected_durs = [50u32, 50, 100, 80];
        for (i, want_canvas) in rust_canvases.iter().enumerate() {
            let dur = u32::from_le_bytes(buf[pos..pos + 4].try_into().unwrap());
            let len = u32::from_le_bytes(buf[pos + 4..pos + 8].try_into().unwrap()) as usize;
            pos += 8;
            let got = &buf[pos..pos + len];
            pos += len;
            assert_eq!(dur, expected_durs[i], "hidden={hidden} frame {i} duration");
            assert_eq!(
                got,
                want_canvas.as_slice(),
                "hidden={hidden} frame {i} pixels"
            );
        }
        assert_eq!(pos, buf.len());
    }

    // 2. Decode a Pillow-generated APNG with our decoder + visit_rgba8_frames and compare.
    let gen_script = r"
import io, sys, struct
from PIL import Image

f0 = Image.new('RGBA', (8, 6), (30, 60, 90, 255))
f1 = Image.new('RGBA', (8, 6), (30, 60, 90, 255))
for y in range(1, 4):
    for x in range(2, 6):
        f1.putpixel((x, y), (200, 10, 50, 255))
f2 = Image.new('RGBA', (8, 6), (0, 0, 0, 0))
for y in range(2, 5):
    for x in range(1, 5):
        f2.putpixel((x, y), (10, 220, 120, 255))

buf = io.BytesIO()
f0.save(buf, format='PNG', save_all=True, append_images=[f1, f2], duration=[40, 80, 120], loop=1, disposal=[0, 1, 2])
png_bytes = buf.getvalue()
im = Image.open(io.BytesIO(png_bytes))
out = bytearray()
out += struct.pack('<I', len(png_bytes)) + png_bytes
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
    let png_len = u32::from_le_bytes(buf[0..4].try_into().unwrap()) as usize;
    let png_bytes = &buf[4..4 + png_len];
    let mut pos = 4 + png_len;
    let n_frames = u32::from_le_bytes(buf[pos..pos + 4].try_into().unwrap()) as usize;
    pos += 4;
    let mut pillow_frames = Vec::new();
    for _ in 0..n_frames {
        let len = u32::from_le_bytes(buf[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        pillow_frames.push(buf[pos..pos + len].to_vec());
        pos += len;
    }

    let decoded = decode_animation(png_bytes, &DecodeOptions::default()).unwrap();
    let mut rust_frames = Vec::new();
    decoded
        .visit_rgba8_frames(|f| rust_frames.push(f.pixels.to_vec()), &Limits::default())
        .unwrap();
    assert_eq!(rust_frames, pillow_frames);
}
