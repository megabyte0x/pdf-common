//! Splits PNG and APNG encode time into stages on the six benchmark rows:
//! `cargo run --profile bench -p pdfc-bench --example png_encode_profile -- [--stages] [--runs N] [filter]`.
//!
//! Interleaves `pdfc-png` and the `png` crate run by run and reports the
//! fastest of `N` (default 15) runs, output byte sizes, and scanline filter
//! histograms for both encoders. With `--stages`, also breaks down filtering,
//! `fast` level-1 coding, and `pdfc_flate` levels 1..=6 on the filtered stream.
#![allow(
    missing_docs,
    clippy::expect_used,
    clippy::print_stdout,
    clippy::too_many_arguments
)]

use std::hint::black_box;
use std::io::Cursor;
use std::time::Instant;

use pdfc_bench::png_images::{photo_pixels, screenshot_pixels};
use pdfc_png::{ColorType, DecodeOptions, EncodeOptions, FilterStrategy, FilterType, Limits};

const SIDE_PX: u32 = 2000;

fn png_encode_still(
    pixels: &[u8],
    width: u32,
    height: u32,
    compression: png::Compression,
) -> Vec<u8> {
    let mut out = Vec::new();
    let mut info = png::Info::with_size(width, height);
    info.color_type = png::ColorType::Rgb;
    info.bit_depth = png::BitDepth::Eight;
    let mut encoder = png::Encoder::with_info(&mut out, info).expect("info");
    encoder.set_compression(compression);
    let mut writer = encoder.write_header().expect("header");
    writer.write_image_data(pixels).expect("data");
    writer.finish().expect("finish");
    out
}

fn png_decode_still(data: &[u8]) -> Vec<u8> {
    let mut decoder = png::Decoder::new(Cursor::new(data));
    decoder.set_transformations(png::Transformations::IDENTITY);
    let mut reader = decoder.read_info().expect("info");
    let mut out = vec![0; reader.output_buffer_size().expect("size")];
    reader.next_frame(&mut out).expect("frame");
    out
}

fn idat_payload(png: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut at = 8;
    while at + 12 <= png.len() {
        let len = u32::from_be_bytes(png[at..at + 4].try_into().expect("four")) as usize;
        let kind = &png[at + 4..at + 8];
        if kind == b"IDAT" {
            out.extend_from_slice(&png[at + 8..at + 8 + len]);
        }
        at += 12 + len;
    }
    out
}

fn filter_histogram(png: &[u8], row_bytes: usize) -> [usize; 5] {
    let stream = idat_payload(png);
    let raw = pdfc_flate::zlib_decompress(&stream).expect("inflate");
    let mut hist = [0usize; 5];
    for line in raw.chunks_exact(row_bytes + 1) {
        if let Some(slot) = hist.get_mut(usize::from(line[0])) {
            *slot += 1;
        }
    }
    hist
}

fn time_once<R>(f: impl FnOnce() -> R) -> f64 {
    let start = Instant::now();
    black_box(f());
    start.elapsed().as_secs_f64() * 1e3
}

fn main() {
    let mut filter_arg: Option<String> = None;
    let mut runs: usize = std::env::var("PNG_ENCODE_RUNS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(15);
    let mut stages = std::env::var("PNG_ENCODE_STAGES").is_ok();

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--stages" => stages = true,
            "--runs" => {
                if let Some(v) = args.next() {
                    runs = v.parse().expect("--runs takes an integer");
                }
            }
            other => filter_arg = Some(other.to_owned()),
        }
    }

    let side = SIDE_PX as usize;
    let photo = photo_pixels(side, side, 3);
    let shot = screenshot_pixels(side, side, 3);

    println!(
        "{:<34} {:>9} {:>9} {:>7} {:>8} {:>8} {:>6}  filters ours vs png",
        "case", "ours B", "png B", "size%", "ours ms", "png ms", "ratio"
    );

    for (name, pixels) in [("rgb8-photo", &photo), ("rgb8-screenshot", &shot)] {
        for (level_name, ours_level, theirs) in [
            ("fast", 1u8, png::Compression::Fast),
            ("default", 6u8, png::Compression::Balanced),
        ] {
            let case_name = format!("png-encode/{name}/{level_name}");
            if filter_arg
                .as_ref()
                .is_some_and(|f| !case_name.contains(f.as_str()))
            {
                continue;
            }
            let options = EncodeOptions {
                level: ours_level,
                ..EncodeOptions::new(ColorType::Rgb)
            };
            let ours_bytes = pdfc_png::encode(pixels, SIDE_PX, SIDE_PX, &options).expect("encode");
            let theirs_bytes = png_encode_still(pixels, SIDE_PX, SIDE_PX, theirs);
            assert_eq!(png_decode_still(&ours_bytes), *pixels, "{case_name}");

            let ours_hist = filter_histogram(&ours_bytes, side * 3);
            let theirs_hist = filter_histogram(&theirs_bytes, side * 3);

            let (mut ours_ms, mut theirs_ms) = (f64::INFINITY, f64::INFINITY);
            for _ in 0..runs {
                ours_ms = ours_ms.min(time_once(|| {
                    pdfc_png::encode(black_box(pixels), SIDE_PX, SIDE_PX, &options).expect("encode")
                }));
                theirs_ms = theirs_ms.min(time_once(|| {
                    png_encode_still(black_box(pixels), SIDE_PX, SIDE_PX, theirs)
                }));
            }
            let size_pct = (ours_bytes.len() as f64 / theirs_bytes.len() as f64 - 1.0) * 100.0;
            println!(
                "{case_name:<34} {:>9} {:>9} {size_pct:>+6.2}% {ours_ms:>8.3} {theirs_ms:>8.3} {:>5.2}x  {ours_hist:?} vs {theirs_hist:?}",
                ours_bytes.len(),
                theirs_bytes.len(),
                theirs_ms / ours_ms
            );

            if stages {
                let raw_filtered =
                    pdfc_flate::zlib_decompress(&idat_payload(&ours_bytes)).expect("inflate");
                let opt_l0_adapt = EncodeOptions {
                    level: 0,
                    filter: FilterStrategy::Adaptive,
                    ..EncodeOptions::new(ColorType::Rgb)
                };
                let opt_l0_none = EncodeOptions {
                    level: 0,
                    filter: FilterStrategy::Fixed(FilterType::None),
                    ..EncodeOptions::new(ColorType::Rgb)
                };
                let opt_fixed_none = EncodeOptions {
                    level: ours_level,
                    filter: FilterStrategy::Fixed(FilterType::None),
                    ..EncodeOptions::new(ColorType::Rgb)
                };
                let opt_fixed_up = EncodeOptions {
                    level: ours_level,
                    filter: FilterStrategy::Fixed(FilterType::Up),
                    ..EncodeOptions::new(ColorType::Rgb)
                };
                let opt_fixed_avg = EncodeOptions {
                    level: ours_level,
                    filter: FilterStrategy::Fixed(FilterType::Average),
                    ..EncodeOptions::new(ColorType::Rgb)
                };
                let (mut l0_adapt, mut l0_none, mut fixed_none, mut fixed_up, mut fixed_avg) = (
                    f64::INFINITY,
                    f64::INFINITY,
                    f64::INFINITY,
                    f64::INFINITY,
                    f64::INFINITY,
                );
                let s_runs = runs.min(6);
                for _ in 0..s_runs {
                    l0_adapt = l0_adapt.min(time_once(|| {
                        pdfc_png::encode(black_box(pixels), SIDE_PX, SIDE_PX, &opt_l0_adapt)
                            .expect("l0")
                    }));
                    l0_none = l0_none.min(time_once(|| {
                        pdfc_png::encode(black_box(pixels), SIDE_PX, SIDE_PX, &opt_l0_none)
                            .expect("l0 none")
                    }));
                    fixed_none = fixed_none.min(time_once(|| {
                        pdfc_png::encode(black_box(pixels), SIDE_PX, SIDE_PX, &opt_fixed_none)
                            .expect("fixed none")
                    }));
                    fixed_up = fixed_up.min(time_once(|| {
                        pdfc_png::encode(black_box(pixels), SIDE_PX, SIDE_PX, &opt_fixed_up)
                            .expect("fixed up")
                    }));
                    fixed_avg = fixed_avg.min(time_once(|| {
                        pdfc_png::encode(black_box(pixels), SIDE_PX, SIDE_PX, &opt_fixed_avg)
                            .expect("fixed avg")
                    }));
                }
                println!(
                    "  stages: l0_none={l0_none:.2}ms  l0_full_adapt={l0_adapt:.2}ms (adapt_delta={:.2}ms)  l{ours_level}_none={fixed_none:.2}ms  l{ours_level}_up={fixed_up:.2}ms  l{ours_level}_avg={fixed_avg:.2}ms",
                    (l0_adapt - l0_none).max(0.0),
                );
                if ours_level == 6 {
                    for fl in [1u8, 2, 3, 4, 5, 6] {
                        let out = pdfc_flate::zlib_compress(&raw_filtered, fl);
                        let mut best = f64::INFINITY;
                        for _ in 0..s_runs {
                            best = best.min(time_once(|| {
                                pdfc_flate::zlib_compress(black_box(&raw_filtered), fl)
                            }));
                        }
                        println!(
                            "    pdfc_flate level {fl} on filtered: {:>9} B ({:>+6.2}% vs png) in {best:>7.2} ms",
                            out.len(),
                            ((out.len() + 57) as f64 / theirs_bytes.len() as f64 - 1.0) * 100.0
                        );
                    }
                }
            }
        }
    }

    // APNG rows: 8 frames of 512x512 RGBA8.
    let apng_side = 512usize;
    let apng_side_u32 = apng_side as u32;
    let frame_count = 8usize;
    let base = photo_pixels(apng_side, apng_side, 4);
    let frames: Vec<Vec<u8>> = (0..frame_count)
        .map(|i| {
            let mut f = base.clone();
            let shift = (i * 19) as u8;
            for px in f.as_chunks_mut::<4>().0 {
                px[0] = px[0].wrapping_add(shift);
                px[2] = px[2].wrapping_sub(shift);
            }
            f
        })
        .collect();
    let animation = pdfc_png::Animation {
        info: pdfc_png::ImageInfo {
            header: pdfc_png::Header {
                width_px: apng_side_u32,
                height_px: apng_side_u32,
                color_type: ColorType::Rgba,
                bit_depth: pdfc_png::BitDepth::Eight,
                interlaced: false,
            },
            palette: None,
            transparency: None,
            animation: Some(pdfc_png::AnimationControl {
                frame_count: frame_count as u32,
                play_count: 0,
            }),
            metadata: pdfc_png::Metadata::default(),
        },
        color_type: ColorType::Rgba,
        bit_depth: pdfc_png::BitDepth::Eight,
        hidden_image: None,
        frames: frames
            .iter()
            .enumerate()
            .map(|(idx, pixels)| pdfc_png::Frame {
                control: pdfc_png::FrameControl {
                    sequence_number: idx as u32,
                    width_px: apng_side_u32,
                    height_px: apng_side_u32,
                    x_offset_px: 0,
                    y_offset_px: 0,
                    delay_numerator: 1,
                    delay_denominator: 20,
                    dispose_op: pdfc_png::DisposeOp::None,
                    blend_op: pdfc_png::BlendOp::Source,
                },
                pixels: pixels.clone(),
            })
            .collect(),
    };
    let limits = Limits::default();
    let decode_opts = DecodeOptions::default();

    for (level_name, ours_level, theirs) in [
        ("fast", 1u8, png::Compression::Fast),
        ("default", 6u8, png::Compression::Balanced),
    ] {
        let case_name = format!("apng-encode/rgba8-8x512/{level_name}");
        if filter_arg
            .as_ref()
            .is_some_and(|f| !case_name.contains(f.as_str()))
        {
            continue;
        }
        let options = EncodeOptions {
            level: ours_level,
            ..EncodeOptions::new(ColorType::Rgba)
        };
        let ours_call = || {
            pdfc_png::encode_animation(black_box(&animation), &options, &limits)
                .expect("encode APNG")
        };
        let theirs_call = || {
            let mut out = Vec::new();
            let mut encoder = png::Encoder::new(&mut out, apng_side_u32, apng_side_u32);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(theirs);
            encoder
                .set_animated(frame_count as u32, 0)
                .expect("animated");
            let mut writer = encoder.write_header().expect("header");
            writer.set_frame_delay(1, 20).expect("delay");
            writer
                .set_dispose_op(png::DisposeOp::None)
                .expect("dispose");
            writer.set_blend_op(png::BlendOp::Source).expect("blend");
            for frame in &frames {
                writer.write_image_data(black_box(frame)).expect("frame");
            }
            writer.finish().expect("finish");
            out
        };
        let ours_bytes = ours_call();
        let theirs_bytes = theirs_call();
        let decoded = pdfc_png::decode_animation(&ours_bytes, &decode_opts).expect("decode APNG");
        for (i, frame) in frames.iter().enumerate() {
            assert_eq!(decoded.frames[i].pixels, *frame, "{case_name} frame {i}");
        }
        let ours_hist = filter_histogram(&ours_bytes, apng_side * 4);
        let theirs_hist = filter_histogram(&theirs_bytes, apng_side * 4);

        let (mut ours_ms, mut theirs_ms) = (f64::INFINITY, f64::INFINITY);
        for _ in 0..runs {
            ours_ms = ours_ms.min(time_once(ours_call));
            theirs_ms = theirs_ms.min(time_once(theirs_call));
        }
        let size_pct = (ours_bytes.len() as f64 / theirs_bytes.len() as f64 - 1.0) * 100.0;
        println!(
            "{case_name:<34} {:>9} {:>9} {size_pct:>+6.2}% {ours_ms:>8.3} {theirs_ms:>8.3} {:>5.2}x  f0:{ours_hist:?} vs {theirs_hist:?}",
            ours_bytes.len(),
            theirs_bytes.len(),
            theirs_ms / ours_ms
        );

        if stages {
            let opt_l0_adapt = EncodeOptions {
                level: 0,
                filter: FilterStrategy::Adaptive,
                ..EncodeOptions::new(ColorType::Rgba)
            };
            let opt_l0_none = EncodeOptions {
                level: 0,
                filter: FilterStrategy::Fixed(FilterType::None),
                ..EncodeOptions::new(ColorType::Rgba)
            };
            let opt_fixed_avg = EncodeOptions {
                level: ours_level,
                filter: FilterStrategy::Fixed(FilterType::Average),
                ..EncodeOptions::new(ColorType::Rgba)
            };
            let (mut l0_adapt, mut l0_none, mut fixed_avg) =
                (f64::INFINITY, f64::INFINITY, f64::INFINITY);
            for _ in 0..runs.min(6) {
                l0_adapt = l0_adapt.min(time_once(|| {
                    pdfc_png::encode_animation(black_box(&animation), &opt_l0_adapt, &limits)
                        .expect("l0")
                }));
                l0_none = l0_none.min(time_once(|| {
                    pdfc_png::encode_animation(black_box(&animation), &opt_l0_none, &limits)
                        .expect("l0 none")
                }));
                fixed_avg = fixed_avg.min(time_once(|| {
                    pdfc_png::encode_animation(black_box(&animation), &opt_fixed_avg, &limits)
                        .expect("fixed avg")
                }));
            }
            println!(
                "  stages: l0_none={l0_none:.2}ms  l0_full_adapt={l0_adapt:.2}ms (adapt_delta={:.2}ms)  l{ours_level}_avg={fixed_avg:.2}ms",
                (l0_adapt - l0_none).max(0.0),
            );
        }
    }
}
