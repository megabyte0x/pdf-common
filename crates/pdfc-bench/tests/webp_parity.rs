//! Parity between `pdfc-webp` and the reference WebP codecs: libwebp itself
//! (through the `webp` crate) and the pure-Rust `image-webp`.
//!
//! Decoding must match pixel for pixel (lossy too: VP8 reconstruction and
//! the fancy upsampler are exact). Files we write must decode with libwebp,
//! to the exact pixels for lossless.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use std::io::Cursor;

use pdfc_bench::{photo_rgb, screenshot_rgb, with_alpha};
use pdfc_webp::{DecodeOptions, LosslessOptions, LossyOptions, PixelLayout};

fn libwebp_decode(data: &[u8]) -> (bool, Vec<u8>) {
    let image = webp::Decoder::new(data).decode().expect("libwebp decodes");
    (image.is_alpha(), image.to_vec())
}

fn image_webp_decode(data: &[u8]) -> (bool, Vec<u8>) {
    let mut decoder = image_webp::WebPDecoder::new(Cursor::new(data)).expect("image-webp header");
    let mut out = vec![0; decoder.output_buffer_size().expect("size")];
    decoder.read_image(&mut out).expect("image-webp decodes");
    (decoder.has_alpha(), out)
}

fn ours(data: &[u8], layout: PixelLayout) -> Vec<u8> {
    let options = DecodeOptions {
        layout,
        ..DecodeOptions::default()
    };
    pdfc_webp::decode(data, &options)
        .expect("pdfc-webp decodes")
        .pixels
}

fn layout_for(alpha: bool) -> PixelLayout {
    if alpha {
        PixelLayout::Rgba8
    } else {
        PixelLayout::Rgb8
    }
}

fn first_difference(a: &[u8], b: &[u8], bpp: usize, width: usize) -> String {
    match a.iter().zip(b).position(|(x, y)| x != y) {
        Some(i) => {
            let px = i / bpp;
            format!(
                "first difference at byte {i} (x {}, y {}): ours {} reference {}",
                px % width,
                px / width,
                a[i],
                b[i]
            )
        }
        None => format!("lengths differ: {} vs {}", a.len(), b.len()),
    }
}

fn assert_same(label: &str, ours: &[u8], reference: &[u8], bpp: usize, width: usize) {
    assert!(
        ours == reference,
        "{label}: {}",
        first_difference(ours, reference, bpp, width)
    );
}

fn config(lossless: bool, quality: f32, method: i32) -> webp::WebPConfig {
    let mut config = webp::WebPConfig::new().expect("config");
    config.lossless = i32::from(lossless);
    config.quality = quality;
    config.method = method;
    config
}

fn check_decode(label: &str, data: &[u8], width: usize) {
    let (alpha, reference) = libwebp_decode(data);
    let bpp = if alpha { 4 } else { 3 };
    let options = DecodeOptions {
        layout: layout_for(alpha),
        ..DecodeOptions::default()
    };
    let got = match pdfc_webp::decode(data, &options) {
        Ok(image) => image.pixels,
        Err(e) => panic!("{label}: pdfc-webp failed: {e}"),
    };
    assert_same(&format!("{label} vs libwebp"), &got, &reference, bpp, width);
    let (alpha2, reference2) = image_webp_decode(data);
    if alpha2 == alpha {
        assert_same(
            &format!("{label} vs image-webp"),
            &got,
            &reference2,
            bpp,
            width,
        );
    }
}

fn sizes() -> [(usize, usize); 4] {
    [(1, 1), (17, 5), (33, 47), (257, 131)]
}

#[test]
fn lossy_decode_matches_libwebp() {
    for (w, h) in sizes() {
        for (name, rgb) in [("photo", photo_rgb(w, h)), ("screen", screenshot_rgb(w, h))] {
            for q in [0.0, 10.0, 50.0, 75.0, 95.0, 100.0] {
                let data = webp::Encoder::from_rgb(&rgb, w as u32, h as u32).encode(q);
                check_decode(&format!("lossy {name} {w}x{h} q{q}"), &data, w);
            }
        }
    }
}

#[test]
fn lossy_decode_with_options_matches_libwebp() {
    let (w, h) = (201, 99);
    let rgb = photo_rgb(w, h);
    let rgba = with_alpha(&rgb, w, h);
    for method in [0, 3, 6] {
        for (segments, filter_type, sharpness, partitions) in
            [(1, 0, 0, 0), (4, 1, 7, 3), (2, 1, 3, 1), (4, 0, 5, 2)]
        {
            let mut c = config(false, 60.0, method);
            c.segments = segments;
            c.filter_type = filter_type;
            c.filter_sharpness = sharpness;
            c.partitions = partitions;
            let data = webp::Encoder::from_rgb(&rgb, w as u32, h as u32)
                .encode_advanced(&c)
                .expect("encode");
            check_decode(
                &format!("lossy m{method} s{segments} f{filter_type}"),
                &data,
                w,
            );
            for (alpha_compression, alpha_filtering) in [(0, 0), (1, 0), (1, 1), (1, 2)] {
                c.alpha_compression = alpha_compression;
                c.alpha_filtering = alpha_filtering;
                let data = webp::Encoder::from_rgba(&rgba, w as u32, h as u32)
                    .encode_advanced(&c)
                    .expect("encode");
                check_decode(
                    &format!("lossy+alpha m{method} ac{alpha_compression} af{alpha_filtering}"),
                    &data,
                    w,
                );
            }
        }
    }
}

#[test]
fn lossless_decode_matches_libwebp() {
    for (w, h) in sizes() {
        let rgb = photo_rgb(w, h);
        let screen = screenshot_rgb(w, h);
        let rgba = with_alpha(&rgb, w, h);
        for method in [0, 2, 4, 6] {
            for quality in [0.0, 50.0, 100.0] {
                let c = config(true, quality, method);
                for (name, data) in [
                    (
                        "photo",
                        webp::Encoder::from_rgb(&rgb, w as u32, h as u32).encode_advanced(&c),
                    ),
                    (
                        "screen",
                        webp::Encoder::from_rgb(&screen, w as u32, h as u32).encode_advanced(&c),
                    ),
                    (
                        "alpha",
                        webp::Encoder::from_rgba(&rgba, w as u32, h as u32).encode_advanced(&c),
                    ),
                ] {
                    let data = data.expect("encode");
                    check_decode(
                        &format!("lossless {name} {w}x{h} m{method} q{quality}"),
                        &data,
                        w,
                    );
                }
            }
        }
    }
}

#[test]
fn lossless_palette_images_match_libwebp() {
    // Few colours exercise colour indexing with each pixel bundling width.
    for colours in [2usize, 3, 4, 11, 16, 17, 200] {
        let (w, h) = (97, 41);
        let mut rgba = Vec::with_capacity(w * h * 4);
        for i in 0..w * h {
            let c = ((i * 7 + i / w * 3) % colours) as u8;
            rgba.extend_from_slice(&[c.wrapping_mul(37), c.wrapping_mul(91), c, 255 - c]);
        }
        let data = webp::Encoder::from_rgba(&rgba, w as u32, h as u32).encode_lossless();
        check_decode(&format!("palette {colours}"), &data, w);
        let got = ours(&data, PixelLayout::Rgba8);
        assert_eq!(got, rgba, "palette {colours} exact");
    }
}

#[test]
fn animation_matches_libwebp() {
    let (w, h) = (64usize, 48usize);
    let base = photo_rgb(w, h);
    let frames: Vec<Vec<u8>> = (0..5)
        .map(|k| {
            let mut rgba = with_alpha(&base, w, h);
            for (i, p) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (x, y) = (i % w, i / w);
                if (x + k * 9) % 40 < 12 && y > 10 {
                    p[0] = 250;
                    p[1] = (k * 40) as u8;
                    p[3] = if k % 2 == 0 { 255 } else { 128 };
                }
                if k >= 3 && x < 20 {
                    p.copy_from_slice(&[0, 0, 0, 0]);
                }
            }
            rgba
        })
        .collect();
    for lossless in [true, false] {
        let c = config(lossless, 70.0, 4);
        let mut encoder = webp::AnimEncoder::new(w as u32, h as u32, &c);
        encoder.set_bgcolor([10, 20, 30, 40]);
        encoder.set_loop_count(3);
        for (k, f) in frames.iter().enumerate() {
            encoder.add_frame(webp::AnimFrame::from_rgba(
                f,
                w as u32,
                h as u32,
                k as i32 * 100,
            ));
        }
        let data = encoder.encode().to_vec();
        let reference = webp::AnimDecoder::new(&data)
            .decode()
            .expect("libwebp anim");
        let animation =
            pdfc_webp::decode_animation(&data, &DecodeOptions::default()).expect("ours anim");
        assert_eq!(animation.frames.len(), reference.len());
        assert_eq!(animation.loop_count, 3);
        for (k, frame) in animation.frames.iter().enumerate() {
            let expected = reference.get_frame(k).expect("frame");
            assert_same(
                &format!("anim lossless={lossless} frame {k}"),
                &frame.image.pixels,
                expected.get_image(),
                4,
                w,
            );
        }
    }
}

fn psnr(a: &[u8], b: &[u8]) -> f64 {
    let se: f64 = a
        .iter()
        .zip(b)
        .map(|(&x, &y)| f64::from((i32::from(x) - i32::from(y)).pow(2)))
        .sum();
    let mse = se / a.len() as f64;
    if mse == 0.0 {
        99.0
    } else {
        10.0 * (255.0 * 255.0 / mse).log10()
    }
}

#[test]
fn our_lossless_files_decode_with_libwebp() {
    for (w, h) in sizes() {
        let rgb = photo_rgb(w, h);
        let screen = screenshot_rgb(w, h);
        for (name, rgba) in [
            ("alpha", with_alpha(&rgb, w, h)),
            (
                "photo",
                with_alpha(&rgb, w, h)
                    .chunks(4)
                    .flat_map(|p| [p[0], p[1], p[2], 255])
                    .collect(),
            ),
            (
                "screen",
                screen
                    .chunks(3)
                    .flat_map(|p| [p[0], p[1], p[2], 255])
                    .collect::<Vec<u8>>(),
            ),
        ] {
            for effort in [0, 2, 4, 6, 9] {
                let options = LosslessOptions {
                    effort,
                    exact: true,
                };
                let data = pdfc_webp::encode_lossless(
                    &rgba,
                    w as u32,
                    h as u32,
                    PixelLayout::Rgba8,
                    &options,
                )
                .expect("encode");
                let (_, ref_pixels) = image_webp_decode(&data);
                let lib = webp::Decoder::new(&data)
                    .decode()
                    .expect("libwebp decodes ours");
                let lib_rgba: Vec<u8> = if lib.is_alpha() {
                    lib.to_vec()
                } else {
                    lib.chunks(3)
                        .flat_map(|p| [p[0], p[1], p[2], 255])
                        .collect()
                };
                assert_same(
                    &format!("ours lossless {name} {w}x{h} e{effort}"),
                    &lib_rgba,
                    &rgba,
                    4,
                    w,
                );
                let iw_rgba: Vec<u8> = if ref_pixels.len() == rgba.len() {
                    ref_pixels
                } else {
                    ref_pixels
                        .chunks(3)
                        .flat_map(|p| [p[0], p[1], p[2], 255])
                        .collect()
                };
                assert_same(
                    &format!("image-webp ours {name} e{effort}"),
                    &iw_rgba,
                    &rgba,
                    4,
                    w,
                );
                let back = ours(&data, PixelLayout::Rgba8);
                assert_same(&format!("round trip {name} e{effort}"), &back, &rgba, 4, w);
            }
        }
    }
}

#[test]
fn our_lossy_files_decode_with_libwebp() {
    for (w, h) in sizes() {
        let rgb = photo_rgb(w, h);
        for alpha in [false, true] {
            let rgba: Vec<u8> = if alpha {
                with_alpha(&rgb, w, h)
            } else {
                rgb.chunks(3)
                    .flat_map(|p| [p[0], p[1], p[2], 255])
                    .collect()
            };
            for quality in [0, 25, 50, 75, 90, 100] {
                let options = LossyOptions {
                    quality,
                    keep_alpha: true,
                };
                let data = pdfc_webp::encode_lossy(
                    &rgba,
                    w as u32,
                    h as u32,
                    PixelLayout::Rgba8,
                    &options,
                )
                .expect("encode");
                let (lib_alpha, lib_pixels) = libwebp_decode(&data);
                assert_eq!(lib_alpha, alpha, "alpha flag {w}x{h} q{quality}");
                let ours_pixels = ours(&data, layout_for(lib_alpha));
                let bpp = if alpha { 4 } else { 3 };
                assert_same(
                    &format!("lossy ours {w}x{h} q{quality}"),
                    &ours_pixels,
                    &lib_pixels,
                    bpp,
                    w,
                );
                if w * h > 1000 && quality >= 50 {
                    let source: Vec<u8> = rgba.chunks(4).flat_map(|p| p[..bpp].to_vec()).collect();
                    let p = psnr(&source, &lib_pixels);
                    assert!(p > 26.0, "psnr {p} at q{quality} {w}x{h}");
                }
                if alpha {
                    for (a, b) in rgba.chunks(4).zip(lib_pixels.chunks(4)) {
                        assert_eq!(a[3], b[3], "alpha kept exactly");
                    }
                }
            }
        }
    }
}

#[test]
fn animated_lossy_encode_and_stream_decode_parity() {
    use pdfc_webp::{
        AnimationCanvas, AnimationFrameInput, AnimationOptions, BlendMethod, DisposeMethod,
        FrameEncoding, Limits, StreamDecoder,
    };

    let side = 64usize;
    let side_u32 = side as u32;
    let frame_count = 3usize;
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
    let canvas = AnimationCanvas {
        width: side_u32,
        height: side_u32,
    };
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
    let lossy_opts = AnimationOptions {
        loop_count: 0,
        background_rgba: [0, 0, 0, 0],
        encoding: FrameEncoding::Lossy(LossyOptions {
            quality: 75,
            keep_alpha: false,
        }),
    };
    let our_anim =
        pdfc_webp::encode_animation(canvas, &frame_inputs_rgb, &lossy_opts, &Limits::default())
            .expect("encode lossy animation");
    let decoded = webp::AnimDecoder::new(&our_anim)
        .decode()
        .expect("libwebp decodes our lossy animation");
    assert_eq!(decoded.len(), frame_count);
    for frame in &decoded {
        assert_eq!(frame.get_image().len(), side * side * 4);
    }

    let mut cfg = webp::WebPConfig::new().expect("webp config");
    cfg.quality = 75.0;
    let mut enc = webp::AnimEncoder::new(side_u32, side_u32, &cfg);
    for (i, frame) in frames_rgb.iter().enumerate() {
        enc.add_frame(webp::AnimFrame::new(
            frame,
            webp::PixelLayout::Rgb,
            side_u32,
            side_u32,
            (i as i32) * 50,
            Some(&cfg),
        ));
    }
    let ref_anim_bytes = enc.encode().to_vec();
    let mut our_frames = Vec::new();
    let mut dec = StreamDecoder::new(DecodeOptions {
        layout: PixelLayout::Rgba8,
        ..DecodeOptions::default()
    });
    for chunk in ref_anim_bytes.chunks(1024) {
        dec.push(chunk, |frame| our_frames.push(frame.pixels.to_vec()))
            .expect("stream push");
    }
    dec.finish().expect("stream finish");
    let ref_frames = webp::AnimDecoder::new(&ref_anim_bytes)
        .decode()
        .expect("libwebp decodes ref lossy animation");
    assert_eq!(our_frames.len(), ref_frames.len());
    for (ours, theirs) in our_frames.iter().zip(&ref_frames) {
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
}
