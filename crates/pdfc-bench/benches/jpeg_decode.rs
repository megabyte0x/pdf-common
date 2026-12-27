//! pdfc-jpeg's decoder against libjpeg-turbo 3.2.1 (target) and zune-jpeg
//! (Rust context). Inputs are photograph-like images of a scanned page's size,
//! encoded by pdfc-jpeg (baseline) or jpeg-encoder (progressive, CMYK) at
//! quality 85.
#![allow(missing_docs, clippy::expect_used)]

use std::hint::black_box;

use pdfc_bench::camera_photo_rgb;
use pdfc_bench::harness::{Harness, Throughput};
#[cfg(feature = "industry-refs")]
use pdfc_jpeg::Scale;
use pdfc_jpeg::{ChromaSubsampling, DecodeOptions, EncodeOptions, OutputFormat, PixelFormat};

const WIDTH: usize = 2500;
const HEIGHT: usize = 3300;

fn ours_encode(
    pixels: &[u8],
    format: PixelFormat,
    subsampling: ChromaSubsampling,
    restart: u16,
) -> Vec<u8> {
    let options = EncodeOptions {
        quality: 85,
        subsampling,
        restart_interval: restart,
        ..EncodeOptions::default()
    };
    pdfc_jpeg::encode(pixels, WIDTH as u32, HEIGHT as u32, format, &options).expect("encode")
}

fn other_encode(pixels: &[u8], color: jpeg_encoder::ColorType, progressive: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut out, 85);
    encoder.set_sampling_factor(if color == jpeg_encoder::ColorType::Rgb {
        jpeg_encoder::SamplingFactor::R_4_2_0
    } else {
        jpeg_encoder::SamplingFactor::R_4_4_4
    });
    encoder.set_progressive(progressive);
    encoder
        .encode(pixels, WIDTH as u16, HEIGHT as u16, color)
        .expect("encode");
    out
}

/// The benchmark inputs: (group, file, our output format).
fn cases() -> Vec<(&'static str, Vec<u8>, OutputFormat)> {
    let rgb = camera_photo_rgb(WIDTH, HEIGHT);
    let gray: Vec<u8> = rgb.as_chunks::<3>().0.iter().map(|p| p[1]).collect();
    let cmyk: Vec<u8> = rgb
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|p| [255 - p[0], 255 - p[1], 255 - p[2], p[1] / 4])
        .collect();
    vec![
        (
            "jpeg-decode-baseline-420",
            ours_encode(&rgb, PixelFormat::Rgb8, ChromaSubsampling::Yuv420, 0),
            OutputFormat::Rgb8,
        ),
        (
            "jpeg-decode-baseline-444",
            ours_encode(&rgb, PixelFormat::Rgb8, ChromaSubsampling::Yuv444, 0),
            OutputFormat::Rgb8,
        ),
        (
            "jpeg-decode-progressive-420",
            other_encode(&rgb, jpeg_encoder::ColorType::Rgb, true),
            OutputFormat::Rgb8,
        ),
        (
            "jpeg-decode-gray",
            ours_encode(&gray, PixelFormat::Gray8, ChromaSubsampling::Yuv444, 0),
            OutputFormat::Gray8,
        ),
        (
            "jpeg-decode-cmyk",
            other_encode(&cmyk, jpeg_encoder::ColorType::Cmyk, false),
            OutputFormat::Cmyk8,
        ),
        (
            "jpeg-decode-restart-420",
            ours_encode(&rgb, PixelFormat::Rgb8, ChromaSubsampling::Yuv420, 16),
            OutputFormat::Rgb8,
        ),
    ]
}

#[cfg(feature = "industry-refs")]
fn turbo_format(format: OutputFormat) -> turbojpeg::PixelFormat {
    match format {
        OutputFormat::Gray8 => turbojpeg::PixelFormat::GRAY,
        OutputFormat::Rgb8 => turbojpeg::PixelFormat::RGB,
        OutputFormat::Rgba8 => turbojpeg::PixelFormat::RGBA,
        OutputFormat::Cmyk8 => turbojpeg::PixelFormat::CMYK,
    }
}

#[cfg(feature = "industry-refs")]
fn turbo_decode(jpeg: &[u8], format: OutputFormat) -> Vec<u8> {
    turbojpeg::decompress(jpeg, turbo_format(format))
        .expect("libjpeg-turbo")
        .pixels
}

fn zune_decode(jpeg: &[u8]) -> Vec<u8> {
    let cursor = zune_core::bytestream::ZCursor::new(jpeg);
    zune_jpeg::JpegDecoder::new(cursor)
        .decode()
        .expect("zune-jpeg")
}

fn main() {
    pdfc_bench::check_industry_refs();
    let mut h = Harness::from_args();
    for (name, jpeg, format) in cases() {
        let options = DecodeOptions {
            format,
            ..DecodeOptions::default()
        };
        let mut group = h.group(name);
        group
            .throughput(Throughput::Elements((WIDTH * HEIGHT) as u64))
            .sample_size(10);
        let ours = || pdfc_jpeg::decode(black_box(&jpeg), &options).expect("decode");
        group.ours("pdfc-jpeg", ours);
        #[cfg(feature = "industry-refs")]
        group.reference("libjpeg-turbo", || turbo_decode(black_box(&jpeg), format));
        group.context("zune-jpeg", || zune_decode(black_box(&jpeg)));
    }
    #[cfg(feature = "industry-refs")]
    thumbnail(&mut h);
    h.finish();
}

/// One-eighth-size decode, as for a thumbnail.
#[cfg(feature = "industry-refs")]
fn thumbnail(h: &mut Harness) {
    let rgb = camera_photo_rgb(WIDTH, HEIGHT);
    let jpeg = ours_encode(&rgb, PixelFormat::Rgb8, ChromaSubsampling::Yuv420, 0);
    let options = DecodeOptions {
        scale: Scale::Eighth,
        ..DecodeOptions::default()
    };
    let factor = turbojpeg::ScalingFactor::ONE_EIGHTH;
    let mut group = h.group("jpeg-decode-thumbnail-1-8");
    group.sample_size(10);
    group
        .ours("pdfc-jpeg", || {
            pdfc_jpeg::decode(black_box(&jpeg), &options).expect("decode")
        })
        .reference("libjpeg-turbo", || {
            let mut decomp = turbojpeg::Decompressor::new().expect("tj init");
            decomp.set_scaling_factor(factor).expect("scale");
            let header = decomp.read_header(black_box(&jpeg)).expect("header");
            let scaled = header.scaled(factor);
            let mut buf = vec![0u8; scaled.width * scaled.height * 3];
            let img = turbojpeg::Image {
                pixels: buf.as_mut_slice(),
                width: scaled.width,
                pitch: scaled.width * 3,
                height: scaled.height,
                format: turbojpeg::PixelFormat::RGB,
            };
            decomp.decompress(black_box(&jpeg), img).expect("tj decode");
            buf
        });
}
