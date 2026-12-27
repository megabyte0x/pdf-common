//! pdfc-jpeg against libjpeg-turbo 3.2.1 (target, `industry-refs`) and jpeg-encoder (Rust context).
#![allow(missing_docs, clippy::expect_used)]

use std::hint::black_box;

use pdfc_bench::harness::{Harness, Throughput};
use pdfc_bench::rgb_image;

#[cfg(feature = "industry-refs")]
fn turbo_encode(
    pixels: &[u8],
    width: usize,
    height: usize,
    quality: u8,
    progressive: bool,
) -> Vec<u8> {
    let mut comp = turbojpeg::Compressor::new().expect("turbojpeg init");
    comp.set_quality(i32::from(quality)).expect("quality");
    comp.set_subsamp(turbojpeg::Subsamp::None).expect("subsamp");
    comp.set_optimize(true).expect("optimize");
    comp.set_progressive(progressive).expect("progressive");
    let img = turbojpeg::Image {
        pixels,
        width,
        pitch: width * 3,
        height,
        format: turbojpeg::PixelFormat::RGB,
    };
    comp.compress_to_vec(img).expect("turbojpeg compress")
}

fn main() {
    pdfc_bench::check_industry_refs();
    let (width, height) = (1700usize, 2200usize); // a US Letter page at 200 DPI
    let pixels = rgb_image(width, height);
    let mut h = Harness::from_args();
    let mut group = h.group("jpeg-encode-letter-200dpi");
    group
        .throughput(Throughput::Elements((width * height) as u64))
        .sample_size(10);
    for quality in [65u8, 85, 97] {
        let options = pdfc_jpeg::EncodeOptions {
            quality,
            ..Default::default()
        };
        #[cfg(feature = "industry-refs")]
        {
            let ours_once = pdfc_jpeg::encode(
                &pixels,
                width as u32,
                height as u32,
                pdfc_jpeg::PixelFormat::Rgb8,
                &options,
            )
            .expect("encode");
            let tj_decoded =
                turbojpeg::decompress(&ours_once, turbojpeg::PixelFormat::RGB).expect("tj decode");
            assert_eq!((tj_decoded.width, tj_decoded.height), (width, height));
        }

        group.ours(format!("pdfc-jpeg/{quality}"), || {
            pdfc_jpeg::encode(
                black_box(&pixels),
                width as u32,
                height as u32,
                pdfc_jpeg::PixelFormat::Rgb8,
                &options,
            )
            .expect("encode")
        });
        #[cfg(feature = "industry-refs")]
        group.reference(format!("libjpeg-turbo/{quality}"), || {
            turbo_encode(black_box(&pixels), width, height, quality, false)
        });
        group.context(format!("jpeg-encoder/{quality}"), || {
            let mut out = Vec::new();
            let mut encoder = jpeg_encoder::Encoder::new(&mut out, quality);
            encoder.set_sampling_factor(jpeg_encoder::SamplingFactor::R_4_4_4);
            encoder.set_optimized_huffman_tables(true);
            encoder
                .encode(
                    black_box(&pixels),
                    width as u16,
                    height as u16,
                    jpeg_encoder::ColorType::Rgb,
                )
                .expect("encode");
            out
        });
    }
    drop(group);

    let mut prog_group = h.group("jpeg-encode-progressive-letter-200dpi");
    prog_group
        .throughput(Throughput::Elements((width * height) as u64))
        .sample_size(10);
    let limits = pdfc_jpeg::EncodeLimits::default();
    for quality in [65u8, 85] {
        let options = pdfc_jpeg::EncodeOptions {
            quality,
            ..Default::default()
        };
        let ours_once = pdfc_jpeg::encode_progressive(
            &pixels,
            width as u32,
            height as u32,
            pdfc_jpeg::PixelFormat::Rgb8,
            &options,
            &limits,
        )
        .expect("progressive encode");
        #[cfg(feature = "industry-refs")]
        {
            let tj_decoded =
                turbojpeg::decompress(&ours_once, turbojpeg::PixelFormat::RGB).expect("tj decode");
            assert_eq!((tj_decoded.width, tj_decoded.height), (width, height));
        }
        #[cfg(not(feature = "industry-refs"))]
        {
            let decoded = pdfc_jpeg::decode(&ours_once, &pdfc_jpeg::DecodeOptions::default())
                .expect("decode");
            assert_eq!(
                (decoded.width, decoded.height),
                (width as u32, height as u32)
            );
        }
        prog_group.ours(format!("pdfc-jpeg/{quality}"), || {
            pdfc_jpeg::encode_progressive(
                black_box(&pixels),
                width as u32,
                height as u32,
                pdfc_jpeg::PixelFormat::Rgb8,
                &options,
                &limits,
            )
            .expect("progressive encode")
        });
        #[cfg(feature = "industry-refs")]
        prog_group.reference(format!("libjpeg-turbo/{quality}"), || {
            turbo_encode(black_box(&pixels), width, height, quality, true)
        });
        prog_group.context(format!("jpeg-encoder/{quality}"), || {
            let mut out = Vec::new();
            let mut encoder = jpeg_encoder::Encoder::new(&mut out, quality);
            encoder.set_sampling_factor(jpeg_encoder::SamplingFactor::R_4_4_4);
            encoder.set_optimized_huffman_tables(true);
            encoder.set_progressive(true);
            encoder
                .encode(
                    black_box(&pixels),
                    width as u16,
                    height as u16,
                    jpeg_encoder::ColorType::Rgb,
                )
                .expect("progressive encode");
            out
        });
    }
    drop(prog_group);
    h.finish();
}
