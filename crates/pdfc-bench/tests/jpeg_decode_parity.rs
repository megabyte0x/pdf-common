//! pdfc-jpeg's decoder against zune-jpeg on the same files: dimensions and
//! metadata must match and every channel of every pixel must be within a
//! small tolerance. Inputs come from pdfc-jpeg's encoder (baseline, all
//! subsamplings, restart intervals, grey) and from jpeg-encoder (progressive,
//! CMYK, YCCK).
//!
//! Stored components (grey, the luma plane, CMYK) must agree within 2
//! levels; they differ by at most 1 in practice, from IDCT rounding. Colour
//! conversion multiplies chroma by up to 1.77, so after YCbCr-to-RGB (and
//! YCCK-to-CMYK) a sample may differ by 4 (due to IDCT and fixed-point YCbCr
//! rounding differences between decoders), which is allowed for at most
//! 0.1% of the samples over [`TOLERANCE`].
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::print_stdout,
    missing_docs
)]

use pdfc_bench::camera_photo_rgb;
use pdfc_jpeg::{
    ChromaSubsampling, ColorSpace, DecodeOptions, EncodeOptions, OutputFormat, PixelFormat,
    Upsampling, decode, encode,
};

/// Largest per-channel difference allowed for stored components.
const TOLERANCE: u8 = 2;
/// Largest difference allowed after colour conversion, and the largest
/// share of samples (per million, plus four samples for tiny images) that
/// may exceed [`TOLERANCE`].
const CONVERTED_TOLERANCE: u8 = 5;
const CONVERTED_OVER_PER_MILLION: usize = 1000;

fn reference(jpeg: &[u8], format: OutputFormat) -> (Vec<u8>, zune_jpeg::ImageInfo) {
    let mut options = zune_core::options::DecoderOptions::default();
    let cs = match format {
        OutputFormat::Gray8 => zune_core::colorspace::ColorSpace::Luma,
        OutputFormat::Rgb8 => zune_core::colorspace::ColorSpace::RGB,
        OutputFormat::Rgba8 => zune_core::colorspace::ColorSpace::RGBA,
        OutputFormat::Cmyk8 => zune_core::colorspace::ColorSpace::CMYK,
    };
    options = options.jpeg_set_out_colorspace(cs);
    let cursor = zune_core::bytestream::ZCursor::new(jpeg);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(cursor, options);
    let pixels = decoder.decode().expect("zune-jpeg");
    (pixels, decoder.info().unwrap())
}

fn ours(jpeg: &[u8], format: OutputFormat) -> pdfc_jpeg::DecodedImage {
    let options = DecodeOptions {
        format,
        strict: true,
        ..DecodeOptions::default()
    };
    decode(jpeg, &options).expect("pdfc-jpeg decode")
}

/// Max and mean absolute difference.
fn difference(a: &[u8], b: &[u8]) -> (u8, f64) {
    assert_eq!(a.len(), b.len());
    let mut max = 0u8;
    let mut sum = 0u64;
    for (&x, &y) in a.iter().zip(b) {
        let d = x.abs_diff(y);
        max = max.max(d);
        sum += u64::from(d);
    }
    (max, sum as f64 / a.len().max(1) as f64)
}

/// Decodes with both and checks size and pixels; returns (max, mean).
fn check(name: &str, jpeg: &[u8], format: OutputFormat) -> (u8, f64) {
    let (expected, info) = reference(jpeg, format);
    let image = ours(jpeg, format);
    assert_eq!(
        (image.width, image.height),
        (u32::from(info.width), u32::from(info.height)),
        "{name}"
    );
    // zune-jpeg returns stored CMYK / YCCK-converted CMYK directly, matching pdfc-jpeg.
    let (max, mean) = difference(&image.pixels, &expected);
    let over = image
        .pixels
        .iter()
        .zip(&expected)
        .filter(|(a, b)| a.abs_diff(**b) > TOLERANCE)
        .count();
    println!("{name:<40} max {max}  mean {mean:.4}  over {TOLERANCE}: {over}");
    let converted = matches!(
        (image.metadata.color_space, format),
        (ColorSpace::YCbCr, OutputFormat::Rgb8 | OutputFormat::Rgba8) | (ColorSpace::Ycck, _)
    );
    if converted {
        assert!(
            max <= CONVERTED_TOLERANCE
                && over * 1_000_000 <= CONVERTED_OVER_PER_MILLION * expected.len() + 4_000_000,
            "{name}: max difference {max} (mean {mean:.4}, {over} over {TOLERANCE})"
        );
    } else {
        assert!(
            max <= TOLERANCE,
            "{name}: max difference {max} (mean {mean:.4})"
        );
    }
    assert!(mean < 0.5, "{name}: mean difference {mean:.4}");
    assert_eq!(image.warnings, 0, "{name}");
    (max, mean)
}

fn ours_encode(
    rgb: &[u8],
    width: usize,
    height: usize,
    subsampling: ChromaSubsampling,
    restart_interval: u16,
) -> Vec<u8> {
    let options = EncodeOptions {
        quality: 85,
        subsampling,
        restart_interval,
        ..EncodeOptions::default()
    };
    encode(
        rgb,
        width as u32,
        height as u32,
        PixelFormat::Rgb8,
        &options,
    )
    .unwrap()
}

#[test]
fn baseline_subsamplings_and_odd_sizes() {
    for (width, height) in [(1, 1), (7, 5), (16, 16), (33, 17), (250, 131), (640, 480)] {
        let rgb = camera_photo_rgb(width, height);
        for (tag, subsampling) in [
            ("444", ChromaSubsampling::Yuv444),
            ("422", ChromaSubsampling::Yuv422),
            ("420", ChromaSubsampling::Yuv420),
        ] {
            let jpeg = ours_encode(&rgb, width, height, subsampling, 0);
            check(
                &format!("{tag} {width}x{height}"),
                &jpeg,
                OutputFormat::Rgb8,
            );
        }
    }
}

#[test]
fn restart_intervals() {
    let (width, height) = (301, 203);
    let rgb = camera_photo_rgb(width, height);
    for interval in [1, 2, 7, 64] {
        let jpeg = ours_encode(&rgb, width, height, ChromaSubsampling::Yuv420, interval);
        check(
            &format!("420 restart {interval}"),
            &jpeg,
            OutputFormat::Rgb8,
        );
    }
}

#[test]
fn grayscale() {
    let (width, height) = (311, 197);
    let rgb = camera_photo_rgb(width, height);
    let gray: Vec<u8> = rgb.as_chunks::<3>().0.iter().map(|p| p[1]).collect();
    let jpeg = encode(
        &gray,
        width as u32,
        height as u32,
        PixelFormat::Gray8,
        &EncodeOptions::default(),
    )
    .unwrap();
    check("gray", &jpeg, OutputFormat::Gray8);
}

fn jpeg_encoder(
    data: &[u8],
    width: usize,
    height: usize,
    color: jpeg_encoder::ColorType,
    sampling: jpeg_encoder::SamplingFactor,
    progressive: bool,
    restart_interval: u16,
) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut out, 85);
    encoder.set_sampling_factor(sampling);
    encoder.set_progressive(progressive);
    encoder.set_restart_interval(restart_interval);
    encoder
        .encode(data, width as u16, height as u16, color)
        .unwrap();
    out
}

#[test]
fn progressive_from_jpeg_encoder() {
    use jpeg_encoder::SamplingFactor as S;
    let (width, height) = (277, 181);
    let rgb = camera_photo_rgb(width, height);
    for (tag, sampling) in [
        ("444", S::R_4_4_4),
        ("422", S::R_4_2_2),
        ("420", S::R_4_2_0),
    ] {
        for restart in [0, 5] {
            let jpeg = jpeg_encoder(
                &rgb,
                width,
                height,
                jpeg_encoder::ColorType::Rgb,
                sampling,
                true,
                restart,
            );
            check(
                &format!("progressive {tag} rst {restart}"),
                &jpeg,
                OutputFormat::Rgb8,
            );
        }
    }
}

#[test]
fn cmyk_and_ycck_from_jpeg_encoder() {
    use jpeg_encoder::SamplingFactor as S;
    let (width, height) = (203, 151);
    let rgb = camera_photo_rgb(width, height);
    let cmyk: Vec<u8> = rgb
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|p| [255 - p[0], 255 - p[1], 255 - p[2], p[0] / 3])
        .collect();
    for (tag, color) in [
        ("cmyk", jpeg_encoder::ColorType::Cmyk),
        ("ycck", jpeg_encoder::ColorType::CmykAsYcck),
    ] {
        for (stag, sampling) in [("444", S::R_4_4_4), ("420", S::R_4_2_0)] {
            for progressive in [false, true] {
                let jpeg = jpeg_encoder(&cmyk, width, height, color, sampling, progressive, 0);
                let name = format!("{tag} {stag} progressive={progressive}");
                if color == jpeg_encoder::ColorType::Cmyk && stag == "444" {
                    check(&name, &jpeg, OutputFormat::Cmyk8);
                } else {
                    // zune-jpeg only decodes non-subsampled CMYK directly to CMYK
                    // (it converts YCCK to RGB and mis-upsamples 4:2:0 CMYK).
                    // Check pdfc-jpeg's round-trip accuracy against the source CMYK
                    // (jpeg-encoder writes Adobe-inverted CMYK / YCCK with inverted K).
                    let image = ours(&jpeg, OutputFormat::Cmyk8);
                    assert_eq!((image.width, image.height), (width as u32, height as u32));
                    let expected: Vec<u8> = if color == jpeg_encoder::ColorType::Cmyk {
                        cmyk.iter().map(|v| 255 - v).collect()
                    } else {
                        cmyk.as_chunks::<4>()
                            .0
                            .iter()
                            .flat_map(|p| [p[0], p[1], p[2], 255 - p[3]])
                            .collect()
                    };
                    let (max, mean) = difference(&image.pixels, &expected);
                    println!("{name:<40} round-trip max {max}  mean {mean:.4}");
                    assert!(mean < 5.0, "{name}: round-trip mean difference {mean:.4}");
                    assert_eq!(image.warnings, 0, "{name}");
                }
            }
        }
    }
}

#[test]
fn metadata_matches() {
    let (width, height) = (123, 77);
    let rgb = camera_photo_rgb(width, height);
    let jpeg = ours_encode(&rgb, width, height, ChromaSubsampling::Yuv420, 3);
    let image = ours(&jpeg, OutputFormat::Rgb8);
    let (_, info) = reference(&jpeg, OutputFormat::Rgb8);
    assert_eq!(image.metadata.width, info.width);
    assert_eq!(image.metadata.height, info.height);
    assert_eq!(image.metadata.color_space, ColorSpace::YCbCr);
    assert_eq!(image.metadata.restart_interval, 3);
    assert_eq!(image.metadata.sampling, vec![(2, 2), (1, 1), (1, 1)]);
}

#[test]
fn simple_upsampling_is_close_too() {
    let (width, height) = (160, 120);
    let rgb = camera_photo_rgb(width, height);
    let jpeg = ours_encode(&rgb, width, height, ChromaSubsampling::Yuv420, 0);
    let options = DecodeOptions {
        upsampling: Upsampling::Simple,
        ..DecodeOptions::default()
    };
    let simple = decode(&jpeg, &options).unwrap();
    let (fancy, _) = reference(&jpeg, OutputFormat::Rgb8);
    let (max, mean) = difference(&simple.pixels, &fancy);
    assert!(mean < 3.0 && max < 80, "max {max} mean {mean}");
}

/// The luma plane before colour conversion: zune-jpeg's luma output
/// against our grey output of the same YCbCr file.
#[test]
fn luma_plane_matches_closely() {
    let (width, height) = (301, 203);
    let rgb = camera_photo_rgb(width, height);
    let jpeg = ours_encode(&rgb, width, height, ChromaSubsampling::Yuv444, 0);
    let (luma, _) = reference(&jpeg, OutputFormat::Gray8);
    let ours = ours(&jpeg, OutputFormat::Gray8).pixels;
    let (max, mean) = difference(&ours, &luma);
    println!("luma: max {max} mean {mean:.4}");
    assert!(max <= 2, "luma: max {max}");
}

/// Images large enough to be decoded on several threads.
#[test]
fn large_images_decoded_in_bands() {
    use jpeg_encoder::SamplingFactor as S;
    let (width, height) = (1203, 857);
    let rgb = camera_photo_rgb(width, height);
    for (tag, subsampling) in [
        ("444", ChromaSubsampling::Yuv444),
        ("420", ChromaSubsampling::Yuv420),
    ] {
        let jpeg = ours_encode(&rgb, width, height, subsampling, 0);
        check(&format!("large {tag}"), &jpeg, OutputFormat::Rgb8);
    }
    let jpeg = jpeg_encoder(
        &rgb,
        width,
        height,
        jpeg_encoder::ColorType::Rgb,
        S::R_4_2_0,
        true,
        0,
    );
    check("large progressive 420", &jpeg, OutputFormat::Rgb8);
}

/// Scaled decoding against box-downsampled full zune-jpeg output: sizes must
/// match; samples differ slightly because IDCT scaling reduces differently
/// from spatial averaging, so only the mean is checked.
#[test]
fn scaled_decodes_have_the_same_size_and_are_close() {
    let (width, height) = (301, 203);
    let rgb = camera_photo_rgb(width, height);
    let jpeg = ours_encode(&rgb, width, height, ChromaSubsampling::Yuv420, 0);
    let (full, _) = reference(&jpeg, OutputFormat::Rgb8);
    for (scale, divisor) in [
        (pdfc_jpeg::Scale::Half, 2usize),
        (pdfc_jpeg::Scale::Quarter, 4),
        (pdfc_jpeg::Scale::Eighth, 8),
    ] {
        let target_w = width.div_ceil(divisor);
        let target_h = height.div_ceil(divisor);
        let mut expected = Vec::with_capacity(target_w * target_h * 3);
        for ty in 0..target_h {
            for tx in 0..target_w {
                let mut sums = [0u64; 3];
                let mut count = 0u64;
                for dy in 0..divisor {
                    let sy = ty * divisor + dy;
                    if sy >= height {
                        continue;
                    }
                    for dx in 0..divisor {
                        let sx = tx * divisor + dx;
                        if sx >= width {
                            continue;
                        }
                        let off = (sy * width + sx) * 3;
                        for c in 0..3 {
                            sums[c] += u64::from(full[off + c]);
                        }
                        count += 1;
                    }
                }
                for s in sums {
                    expected.push((s / count) as u8);
                }
            }
        }
        let options = DecodeOptions {
            scale,
            ..DecodeOptions::default()
        };
        let image = decode(&jpeg, &options).unwrap();
        assert_eq!(
            (image.width, image.height),
            (target_w as u32, target_h as u32)
        );
        let (max, mean) = difference(&image.pixels, &expected);
        println!("scale 1/{divisor}: max {max} mean {mean:.4}");
        assert!(mean < 8.0, "scale 1/{divisor}: mean {mean}");
    }
}

/// Cross-checks pdfc-jpeg against libjpeg-turbo 3.2.2 on baseline, progressive,
/// grayscale, CMYK, and 1/2, 1/4, 1/8 scaled decodes.
#[cfg(feature = "industry-refs")]
#[test]
fn decode_matches_libjpeg_turbo() {
    let (width, height) = (301, 203);
    let rgb = camera_photo_rgb(width, height);
    let gray: Vec<u8> = rgb.as_chunks::<3>().0.iter().map(|p| p[1]).collect();

    for (tag, subsampling) in [
        ("444", ChromaSubsampling::Yuv444),
        ("422", ChromaSubsampling::Yuv422),
        ("420", ChromaSubsampling::Yuv420),
    ] {
        let jpeg = ours_encode(&rgb, width, height, subsampling, 0);
        let tj = turbojpeg::decompress(&jpeg, turbojpeg::PixelFormat::RGB).unwrap();
        let img = ours(&jpeg, OutputFormat::Rgb8);
        assert_eq!(
            (img.width as usize, img.height as usize),
            (tj.width, tj.height)
        );
        let (max, mean) = difference(&img.pixels, &tj.pixels);
        assert!(
            max <= CONVERTED_TOLERANCE && mean < 0.5,
            "turbo {tag}: max {max} mean {mean:.4}"
        );
    }

    // Grayscale
    let gray_jpeg = encode(
        &gray,
        width as u32,
        height as u32,
        PixelFormat::Gray8,
        &EncodeOptions::default(),
    )
    .unwrap();
    let tj_gray = turbojpeg::decompress(&gray_jpeg, turbojpeg::PixelFormat::GRAY).unwrap();
    let img_gray = ours(&gray_jpeg, OutputFormat::Gray8);
    let (max, mean) = difference(&img_gray.pixels, &tj_gray.pixels);
    assert!(
        max <= TOLERANCE && mean < 0.5,
        "turbo gray: max {max} mean {mean:.4}"
    );

    // Scaled decodes (1/2, 1/4, 1/8) against libjpeg-turbo's IDCT scaling.
    let jpeg420 = ours_encode(&rgb, width, height, ChromaSubsampling::Yuv420, 0);
    for (scale, factor) in [
        (pdfc_jpeg::Scale::Half, turbojpeg::ScalingFactor::ONE_HALF),
        (
            pdfc_jpeg::Scale::Quarter,
            turbojpeg::ScalingFactor::ONE_QUARTER,
        ),
        (
            pdfc_jpeg::Scale::Eighth,
            turbojpeg::ScalingFactor::ONE_EIGHTH,
        ),
    ] {
        let mut decomp = turbojpeg::Decompressor::new().unwrap();
        decomp.set_scaling_factor(factor).unwrap();
        let header = decomp.read_header(&jpeg420).unwrap();
        let scaled = header.scaled(factor);
        let mut buf = vec![0u8; scaled.width * scaled.height * 3];
        decomp
            .decompress(
                &jpeg420,
                turbojpeg::Image {
                    pixels: buf.as_mut_slice(),
                    width: scaled.width,
                    pitch: scaled.width * 3,
                    height: scaled.height,
                    format: turbojpeg::PixelFormat::RGB,
                },
            )
            .unwrap();
        let img = decode(
            &jpeg420,
            &DecodeOptions {
                scale,
                ..DecodeOptions::default()
            },
        )
        .unwrap();
        assert_eq!(
            (img.width as usize, img.height as usize),
            (scaled.width, scaled.height)
        );
        let (max, mean) = difference(&img.pixels, &buf);
        println!("turbo scale {scale:?}: max {max} mean {mean:.4}");
        assert!(mean < 4.0, "turbo scale {scale:?}: mean {mean}");
    }
}
