//! pdfc-webp against libwebp (through the `webp` crate), the speed bar
//! for every row. Inputs are generated 1500x1500 photo-like and
//! screenshot-like images; files to decode are written by libwebp.
#![allow(missing_docs, clippy::expect_used)]

use std::hint::black_box;

use pdfc_bench::harness::{Harness, Throughput};
use pdfc_bench::{photo_rgb, screenshot_rgb};
use pdfc_webp::{DecodeOptions, LosslessOptions, LossyOptions, PixelLayout};

const SIDE: usize = 1500;

fn ours_decode(data: &[u8]) -> usize {
    let options = DecodeOptions {
        layout: PixelLayout::Rgb8,
        ..DecodeOptions::default()
    };
    pdfc_webp::decode(data, &options)
        .expect("decode")
        .pixels
        .len()
}

fn libwebp_decode(data: &[u8]) -> usize {
    webp::Decoder::new(data).decode().expect("decode").len()
}

fn main() {
    let side = SIDE as u32;
    let images = [
        ("photo", photo_rgb(SIDE, SIDE)),
        ("screen", screenshot_rgb(SIDE, SIDE)),
    ];
    let pixels = Throughput::Bytes((SIDE * SIDE * 3) as u64);
    let mut h = Harness::from_args();
    for (case, rgb) in &images {
        let lossy = webp::Encoder::from_rgb(rgb, side, side)
            .encode(75.0)
            .to_vec();
        h.group(format!("webp-decode-lossy/{case}"))
            .throughput(pixels)
            .ours("pdfc-webp", || ours_decode(black_box(&lossy)))
            .reference("webp", || libwebp_decode(black_box(&lossy)));
        let lossless = webp::Encoder::from_rgb(rgb, side, side)
            .encode_lossless()
            .to_vec();
        h.group(format!("webp-decode-lossless/{case}"))
            .throughput(pixels)
            .ours("pdfc-webp", || ours_decode(black_box(&lossless)))
            .reference("webp", || libwebp_decode(black_box(&lossless)));
        h.group(format!("webp-encode-lossless/{case}"))
            .throughput(pixels)
            .sample_size(10)
            .ours("pdfc-webp", || {
                let options = LosslessOptions::default();
                pdfc_webp::encode_lossless(black_box(rgb), side, side, PixelLayout::Rgb8, &options)
                    .expect("encode")
                    .len()
            })
            .reference("webp", || {
                webp::Encoder::from_rgb(black_box(rgb), side, side)
                    .encode_lossless()
                    .len()
            });
        h.group(format!("webp-encode-lossy-q75/{case}"))
            .throughput(pixels)
            .sample_size(10)
            .ours("pdfc-webp", || {
                let options = LossyOptions {
                    quality: 75,
                    keep_alpha: false,
                };
                pdfc_webp::encode_lossy(black_box(rgb), side, side, PixelLayout::Rgb8, &options)
                    .expect("encode")
                    .len()
            })
            .reference("webp", || {
                webp::Encoder::from_rgb(black_box(rgb), side, side)
                    .encode(75.0)
                    .len()
            });
    }
    animation_rows(&mut h);
    h.finish();
}

fn animation_rows(h: &mut Harness) {
    use pdfc_webp::{
        AnimationCanvas, AnimationFrameInput, AnimationOptions, BlendMethod, DisposeMethod,
        FrameEncoding, Limits, StreamDecoder,
    };

    let side = 512usize;
    let side_u32 = side as u32;
    let frame_count = 8usize;
    let base_rgb = photo_rgb(side, side);
    let frames_rgb: Vec<Vec<u8>> = (0..frame_count)
        .map(|i| {
            let shift = (i * 19) as u8;
            let mut out = Vec::with_capacity(side * side * 3);
            for px in base_rgb.as_chunks::<3>().0 {
                out.extend_from_slice(&[
                    px[0].wrapping_add(shift),
                    px[1],
                    px[2].wrapping_sub(shift),
                ]);
            }
            out
        })
        .collect();
    let frames_rgba: Vec<Vec<u8>> = frames_rgb
        .iter()
        .map(|rgb| {
            let mut out = Vec::with_capacity(side * side * 4);
            for px in rgb.as_chunks::<3>().0 {
                out.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
            out
        })
        .collect();
    let total_bytes = Throughput::Bytes((side * side * 4 * frame_count) as u64);
    let total_rgb_bytes = Throughput::Bytes((side * side * 3 * frame_count) as u64);
    let canvas = AnimationCanvas {
        width: side_u32,
        height: side_u32,
    };
    let limits = Limits::default();
    let frame_inputs: Vec<AnimationFrameInput<'_>> = frames_rgba
        .iter()
        .map(|pixels| AnimationFrameInput {
            pixels,
            layout: PixelLayout::Rgba8,
            x: 0,
            y: 0,
            width: side_u32,
            height: side_u32,
            duration_ms: 50,
            blend: BlendMethod::Overwrite,
            dispose: DisposeMethod::None,
            encoding: None,
        })
        .collect();
    let frame_inputs_rgb: Vec<AnimationFrameInput<'_>> = frames_rgb
        .iter()
        .map(|pixels| AnimationFrameInput {
            pixels,
            layout: PixelLayout::Rgb8,
            x: 0,
            y: 0,
            width: side_u32,
            height: side_u32,
            duration_ms: 50,
            blend: BlendMethod::Overwrite,
            dispose: DisposeMethod::None,
            encoding: None,
        })
        .collect();

    // Animated WebP encode: lossless and lossy q=75 vs libwebp AnimEncoder.
    let lossless_opts = AnimationOptions {
        loop_count: 0,
        background_rgba: [0, 0, 0, 0],
        encoding: FrameEncoding::Lossless(LosslessOptions::default()),
    };
    let mut libwebp_lossless_cfg = webp::WebPConfig::new().expect("webp config");
    libwebp_lossless_cfg.lossless = 1;
    let libwebp_anim_lossless = || {
        let mut enc = webp::AnimEncoder::new(side_u32, side_u32, &libwebp_lossless_cfg);
        for (i, frame) in frames_rgba.iter().enumerate() {
            enc.add_frame(webp::AnimFrame::new(
                black_box(frame),
                webp::PixelLayout::Rgba,
                side_u32,
                side_u32,
                (i as i32) * 50,
                Some(&libwebp_lossless_cfg),
            ));
        }
        enc.encode().to_vec()
    };
    let anim_lossless_ref = libwebp_anim_lossless();
    h.group("webp-anim-encode-lossless/8x512")
        .throughput(total_bytes)
        .sample_size(10)
        .ours("pdfc-webp", || {
            pdfc_webp::encode_animation(canvas, black_box(&frame_inputs), &lossless_opts, &limits)
                .expect("encode lossless anim")
                .len()
        })
        .reference("webp", || libwebp_anim_lossless().len());

    let lossy_opts = AnimationOptions {
        loop_count: 0,
        background_rgba: [0, 0, 0, 0],
        encoding: FrameEncoding::Lossy(LossyOptions {
            quality: 75,
            keep_alpha: false,
        }),
    };
    let mut libwebp_lossy_cfg = webp::WebPConfig::new().expect("webp config");
    libwebp_lossy_cfg.quality = 75.0;
    let libwebp_anim_lossy = || {
        let mut enc = webp::AnimEncoder::new(side_u32, side_u32, &libwebp_lossy_cfg);
        for (i, frame) in frames_rgb.iter().enumerate() {
            enc.add_frame(webp::AnimFrame::new(
                black_box(frame),
                webp::PixelLayout::Rgb,
                side_u32,
                side_u32,
                (i as i32) * 50,
                Some(&libwebp_lossy_cfg),
            ));
        }
        enc.encode().to_vec()
    };
    let anim_lossy_ref = libwebp_anim_lossy();
    // Verify lossy animated encode output decodes cleanly with libwebp.
    let our_lossy_anim =
        pdfc_webp::encode_animation(canvas, &frame_inputs_rgb, &lossy_opts, &limits)
            .expect("encode lossy anim");
    let decoded_our_lossy = webp::AnimDecoder::new(&our_lossy_anim)
        .decode()
        .expect("libwebp decodes our lossy anim");
    assert_eq!(decoded_our_lossy.len(), frame_count);
    for frame in &decoded_our_lossy {
        assert_eq!(frame.get_image().len(), side * side * 4);
    }
    h.group("webp-anim-encode-lossy-q75/8x512")
        .throughput(total_rgb_bytes)
        .sample_size(10)
        .ours("pdfc-webp", || {
            pdfc_webp::encode_animation(canvas, black_box(&frame_inputs_rgb), &lossy_opts, &limits)
                .expect("encode lossy anim")
                .len()
        })
        .reference("webp", || libwebp_anim_lossy().len());

    // Stream decode animated WebP (lossless and lossy) vs libwebp AnimDecoder and image-webp.
    let stream_decode = |data: &[u8]| -> usize {
        let mut dec = StreamDecoder::new(DecodeOptions {
            layout: PixelLayout::Rgba8,
            ..DecodeOptions::default()
        });
        let mut total = 0usize;
        for chunk in data.chunks(4096) {
            dec.push(chunk, |frame| total += frame.pixels.len())
                .expect("stream push");
        }
        dec.finish().expect("stream finish");
        total
    };
    let image_webp_decode = |data: &[u8]| -> usize {
        let mut dec = image_webp::WebPDecoder::new(std::io::Cursor::new(data)).expect("open");
        let mut buf = vec![0u8; dec.output_buffer_size().expect("buf size")];
        let mut total = 0usize;
        for _ in 0..dec.num_frames() {
            dec.read_frame(&mut buf).expect("read_frame");
            total += buf.len();
        }
        total
    };

    // Verify lossless stream decode parity against libwebp AnimDecoder.
    let mut our_frames = Vec::new();
    {
        let mut dec = StreamDecoder::new(DecodeOptions {
            layout: PixelLayout::Rgba8,
            ..DecodeOptions::default()
        });
        for chunk in anim_lossless_ref.chunks(4096) {
            dec.push(chunk, |frame| our_frames.push(frame.pixels.to_vec()))
                .expect("stream push");
        }
        dec.finish().expect("stream finish");
    }
    let ref_anim = webp::AnimDecoder::new(&anim_lossless_ref)
        .decode()
        .expect("libwebp anim decode");
    assert_eq!(our_frames.len(), ref_anim.len());
    for (ours, theirs) in our_frames.iter().zip(&ref_anim) {
        assert_eq!(ours.as_slice(), theirs.get_image());
    }

    // Verify lossy stream decode parity against libwebp AnimDecoder.
    let mut our_lossy_frames = Vec::new();
    {
        let mut dec = StreamDecoder::new(DecodeOptions {
            layout: PixelLayout::Rgba8,
            ..DecodeOptions::default()
        });
        for chunk in anim_lossy_ref.chunks(4096) {
            dec.push(chunk, |frame| our_lossy_frames.push(frame.pixels.to_vec()))
                .expect("stream push");
        }
        dec.finish().expect("stream finish");
    }
    let ref_lossy_anim = webp::AnimDecoder::new(&anim_lossy_ref)
        .decode()
        .expect("libwebp lossy anim decode");
    assert_eq!(our_lossy_frames.len(), ref_lossy_anim.len());
    for (ours, theirs) in our_lossy_frames.iter().zip(&ref_lossy_anim) {
        let ref_bytes = theirs.get_image();
        assert_eq!(ours.len(), ref_bytes.len());
        let max_diff = ours
            .iter()
            .zip(ref_bytes)
            .map(|(&a, &b)| a.abs_diff(b))
            .max()
            .expect("nonempty frame");
        assert!(
            max_diff <= 4,
            "lossy stream decode max diff vs libwebp was {max_diff}"
        );
    }

    h.group("webp-anim-stream-decode-lossless/8x512")
        .throughput(total_bytes)
        .sample_size(10)
        .ours("pdfc-webp", || stream_decode(black_box(&anim_lossless_ref)))
        .reference("webp", || {
            webp::AnimDecoder::new(black_box(&anim_lossless_ref))
                .decode()
                .expect("anim decode")
                .len()
        })
        .ours("pdfc-webp", || stream_decode(black_box(&anim_lossless_ref)))
        .context("image-webp", || {
            image_webp_decode(black_box(&anim_lossless_ref))
        });

    h.group("webp-anim-stream-decode-lossy/8x512")
        .throughput(total_bytes)
        .sample_size(10)
        .ours("pdfc-webp", || stream_decode(black_box(&anim_lossy_ref)))
        .reference("webp", || {
            webp::AnimDecoder::new(black_box(&anim_lossy_ref))
                .decode()
                .expect("anim decode")
                .len()
        })
        .ours("pdfc-webp", || stream_decode(black_box(&anim_lossy_ref)))
        .context("image-webp", || {
            image_webp_decode(black_box(&anim_lossy_ref))
        });
}
