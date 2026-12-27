//! Cross-decodes pdfc-jpeg output with an independent std-only baseline
//! decoder (`support/jpeg_decode.rs`), which shares no code with pdfc-jpeg: every subsampling, grayscale, restart intervals, standard and
//! optimized Huffman tables and odd sizes must decode to the right
//! dimensions and format, and the pixels must be close to the input
//! (PSNR floors on smooth synthetic images).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    missing_docs
)]

mod support;

use pdfc_bench::rgb_image;
use pdfc_jpeg::{ChromaSubsampling, EncodeOptions, PixelFormat, encode, read_info};

/// Smooth gradients plus a gentle wave: the kind of content JPEG is for.
fn smooth_rgb(width: usize, height: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        for x in 0..width {
            let fx = x as f64 / width.max(1) as f64;
            let fy = y as f64 / height.max(1) as f64;
            let wave = ((fx * 6.0).sin() * (fy * 4.0).cos() + 1.0) * 30.0;
            out.push((fx * 180.0 + wave) as u8);
            out.push((fy * 190.0 + wave * 0.5) as u8);
            out.push(((1.0 - fx) * 120.0 + fy * 60.0 + wave) as u8);
        }
    }
    out
}

fn to_gray(rgb: &[u8]) -> Vec<u8> {
    rgb.as_chunks::<3>()
        .0
        .iter()
        .map(|p| ((u32::from(p[0]) * 77 + u32::from(p[1]) * 150 + u32::from(p[2]) * 29) >> 8) as u8)
        .collect()
}

fn psnr(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let sse: f64 = a
        .iter()
        .zip(b)
        .map(|(&x, &y)| {
            let d = f64::from(x) - f64::from(y);
            d * d
        })
        .sum();
    if sse == 0.0 {
        return f64::INFINITY;
    }
    let mse = sse / a.len() as f64;
    10.0 * (255.0 * 255.0 / mse).log10()
}

/// Decodes with the independent decoder, checking its header against
/// `read_info`.
fn decode(jpeg: &[u8], width: usize, height: usize, gray: bool) -> Vec<u8> {
    let image = support::jpeg_decode::decode(jpeg)
        .unwrap_or_else(|e| panic!("the baseline decoder rejected pdfc-jpeg output: {e}"));
    assert_eq!(image.width, width);
    assert_eq!(image.height, height);
    assert_eq!(image.components, if gray { 1 } else { 3 });
    let ours = read_info(jpeg).unwrap();
    assert_eq!(ours.width as usize, width);
    assert_eq!(ours.height as usize, height);
    assert_eq!(ours.components, if gray { 1 } else { 3 });
    assert!(!ours.progressive);
    assert_eq!(
        image.pixels.len(),
        width * height * if gray { 1 } else { 3 }
    );
    image.pixels
}

fn options(quality: u8, subsampling: ChromaSubsampling) -> EncodeOptions {
    EncodeOptions {
        quality,
        subsampling,
        ..EncodeOptions::default()
    }
}

const SUBSAMPLINGS: [ChromaSubsampling; 3] = [
    ChromaSubsampling::Yuv444,
    ChromaSubsampling::Yuv422,
    ChromaSubsampling::Yuv420,
];

#[test]
fn decodes_every_configuration_at_odd_sizes() {
    let sizes = [
        (1, 1),
        (7, 3),
        (8, 8),
        (15, 17),
        (16, 16),
        (33, 9),
        (100, 75),
    ];
    for &(w, h) in &sizes {
        let rgb = smooth_rgb(w, h);
        let gray = to_gray(&rgb);
        for subsampling in SUBSAMPLINGS {
            for quality in [1, 50, 85, 100] {
                for optimize_huffman in [false, true] {
                    for restart_interval in [0, 1, 3] {
                        let opts = EncodeOptions {
                            quality,
                            subsampling,
                            optimize_huffman,
                            restart_interval,
                            density_dpi: Some(144),
                        };
                        let what = format!("{w}x{h} {opts:?}");
                        let jpeg =
                            encode(&rgb, w as u32, h as u32, PixelFormat::Rgb8, &opts).unwrap();
                        decode(&jpeg, w, h, false);
                        let jpeg = encode(&gray, w as u32, h as u32, PixelFormat::Gray8, &opts)
                            .unwrap_or_else(|e| panic!("{what}: {e}"));
                        decode(&jpeg, w, h, true);
                    }
                }
            }
        }
    }
}

#[test]
fn psnr_floor_on_smooth_image() {
    let (w, h) = (256, 192);
    let rgb = smooth_rgb(w, h);
    for subsampling in SUBSAMPLINGS {
        let jpeg = encode(
            &rgb,
            w as u32,
            h as u32,
            PixelFormat::Rgb8,
            &options(85, subsampling),
        )
        .unwrap();
        let q85 = psnr(&rgb, &decode(&jpeg, w, h, false));
        assert!(q85 > 30.0, "{subsampling:?} q85: {q85:.2} dB");

        let jpeg = encode(
            &rgb,
            w as u32,
            h as u32,
            PixelFormat::Rgb8,
            &options(100, subsampling),
        )
        .unwrap();
        let q100 = psnr(&rgb, &decode(&jpeg, w, h, false));
        assert!(q100 > 36.0, "{subsampling:?} q100: {q100:.2} dB");
        assert!(q100 > q85, "{subsampling:?}: {q100:.2} <= {q85:.2}");
    }
    // Grayscale has no chroma loss, so it does better.
    let gray = to_gray(&rgb);
    let jpeg = encode(
        &gray,
        w as u32,
        h as u32,
        PixelFormat::Gray8,
        &options(85, ChromaSubsampling::Yuv444),
    )
    .unwrap();
    let q85 = psnr(&gray, &decode(&jpeg, w, h, true));
    assert!(q85 > 38.0, "gray q85: {q85:.2} dB");
}

#[test]
fn psnr_grows_with_quality() {
    let (w, h) = (128, 128);
    let rgb = smooth_rgb(w, h);
    let mut last = 0.0;
    for quality in [10, 30, 50, 70, 85, 95, 100] {
        let jpeg = encode(
            &rgb,
            w as u32,
            h as u32,
            PixelFormat::Rgb8,
            &options(quality, ChromaSubsampling::Yuv444),
        )
        .unwrap();
        let value = psnr(&rgb, &decode(&jpeg, w, h, false));
        assert!(value > last, "q{quality}: {value:.2} dB after {last:.2} dB");
        last = value;
    }
}

#[test]
fn optimized_huffman_and_restarts_do_not_change_pixels() {
    // Entropy coding is lossless: the decoded pixels only depend on
    // quality and subsampling.
    let (w, h) = (61, 47);
    let rgb = smooth_rgb(w, h);
    for subsampling in SUBSAMPLINGS {
        let base = decode(
            &encode(
                &rgb,
                w as u32,
                h as u32,
                PixelFormat::Rgb8,
                &options(75, subsampling),
            )
            .unwrap(),
            w,
            h,
            false,
        );
        for (optimize_huffman, restart_interval) in [(true, 0), (false, 2), (true, 5)] {
            let opts = EncodeOptions {
                optimize_huffman,
                restart_interval,
                ..options(75, subsampling)
            };
            let jpeg = encode(&rgb, w as u32, h as u32, PixelFormat::Rgb8, &opts).unwrap();
            assert_eq!(decode(&jpeg, w, h, false), base, "{opts:?}");
        }
    }
}

#[test]
fn rgba_decodes_like_rgb_and_textured_image_holds_up() {
    let (w, h) = (200, 150);
    let rgb = rgb_image(w, h);
    let rgba: Vec<u8> = rgb
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|p| [p[0], p[1], p[2], 0x80])
        .collect();
    let opts = options(90, ChromaSubsampling::Yuv420);
    let from_rgb = decode(
        &encode(&rgb, w as u32, h as u32, PixelFormat::Rgb8, &opts).unwrap(),
        w,
        h,
        false,
    );
    let from_rgba = decode(
        &encode(&rgba, w as u32, h as u32, PixelFormat::Rgba8, &opts).unwrap(),
        w,
        h,
        false,
    );
    assert_eq!(from_rgb, from_rgba);
    // Noisy, edgy content at q90 still stays recognisably close.
    let value = psnr(&rgb, &from_rgb);
    assert!(value > 25.0, "textured q90: {value:.2} dB");
}

#[cfg(feature = "industry-refs")]
#[test]
fn libjpeg_turbo_decodes_our_baseline_and_progressive_jpegs() {
    let (w, h) = (320, 240);
    let rgb = smooth_rgb(w, h);
    let limits = pdfc_jpeg::EncodeLimits::default();
    for quality in [65u8, 85, 97] {
        let opts = options(quality, ChromaSubsampling::Yuv444);
        let base_jpeg = encode(&rgb, w as u32, h as u32, PixelFormat::Rgb8, &opts).unwrap();
        let tj_base = turbojpeg::decompress(&base_jpeg, turbojpeg::PixelFormat::RGB).unwrap();
        assert_eq!((tj_base.width, tj_base.height), (w, h));
        let p = psnr(&rgb, &tj_base.pixels);
        assert!(p > 30.0, "libjpeg-turbo baseline q{quality}: {p:.2} dB");

        let prog_jpeg = pdfc_jpeg::encode_progressive(
            &rgb,
            w as u32,
            h as u32,
            PixelFormat::Rgb8,
            &opts,
            &limits,
        )
        .unwrap();
        let tj_prog = turbojpeg::decompress(&prog_jpeg, turbojpeg::PixelFormat::RGB).unwrap();
        assert_eq!((tj_prog.width, tj_prog.height), (w, h));
        // Baseline and progressive at the same quality/tables decode identically in libjpeg-turbo.
        assert_eq!(tj_base.pixels, tj_prog.pixels, "q{quality} prog vs base");
    }
}
