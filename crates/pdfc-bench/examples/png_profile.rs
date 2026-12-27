//! Splits PNG decode time into its stages on the `png-decode` benchmark
//! images: `cargo run --release -p pdfc-bench --example png_profile [filter]`.
//!
//! For every case it prints the compressed size, the histogram of scanline
//! filter types, and the fastest of several runs of: pdfc-png decode, the
//! `png` crate's decode, and pdfc-flate's inflate of the image data alone.
//! With `PNG_PROFILE_DUMP=dir` the files are also written to `dir`.
//!
//! With `PNG_PROFILE_KERNELS=1` the cases are instead photo-like images of
//! every pixel size, each written with one fixed filter, so that the time
//! left after inflating measures a single reconstruction kernel. Its
//! throughput is the last column.
#![allow(
    missing_docs,
    clippy::expect_used,
    clippy::print_stdout,
    clippy::too_many_arguments
)]

use std::collections::HashMap;
use std::hint::black_box;
use std::io::Cursor;
use std::time::Instant;

use pdfc_bench::png_images::{photo_pixels, screenshot_pixels};
use pdfc_png::{BitDepth, ColorType, EncodeOptions, FilterStrategy, FilterType};

const SIDE_PX: u32 = 2000;

fn png_encode(
    pixels: &[u8],
    color: png::ColorType,
    depth: png::BitDepth,
    palette: Option<Vec<u8>>,
) -> Vec<u8> {
    let mut out = Vec::new();
    let mut info = png::Info::with_size(SIDE_PX, SIDE_PX);
    info.color_type = color;
    info.bit_depth = depth;
    if let Some(palette) = palette {
        info.palette = Some(palette.into());
    }
    let mut encoder = png::Encoder::with_info(&mut out, info).expect("info");
    encoder.set_compression(png::Compression::Balanced);
    let mut writer = encoder.write_header().expect("header");
    writer.write_image_data(pixels).expect("data");
    writer.finish().expect("finish");
    out
}

fn png_decode(data: &[u8]) -> Vec<u8> {
    let mut decoder = png::Decoder::new(Cursor::new(data));
    decoder.set_transformations(png::Transformations::IDENTITY);
    let mut reader = decoder.read_info().expect("info");
    let mut out = vec![0; reader.output_buffer_size().expect("size")];
    reader.next_frame(&mut out).expect("frame");
    out
}

fn to_indexed(rgb: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut lookup: HashMap<[u8; 3], u8> = HashMap::new();
    let mut palette = Vec::new();
    let indices = rgb
        .as_chunks::<3>()
        .0
        .iter()
        .map(|p| {
            let key = [p[0], p[1], p[2]];
            *lookup.entry(key).or_insert_with(|| {
                palette.extend_from_slice(&key);
                u8::try_from(palette.len() / 3 - 1).expect("at most 256 colours")
            })
        })
        .collect();
    (palette, indices)
}

/// One fixed-filter file per pixel size and filter: name, PNG bytes, bytes
/// per pixel.
fn kernel_cases() -> Vec<(String, Vec<u8>, usize)> {
    let side = SIDE_PX as usize;
    let formats = [
        ("gray8", 1, 1, ColorType::Gray, BitDepth::Eight),
        ("gray16", 1, 2, ColorType::Gray, BitDepth::Sixteen),
        ("rgb8", 1, 3, ColorType::Rgb, BitDepth::Eight),
        ("rgba8", 1, 4, ColorType::Rgba, BitDepth::Eight),
        ("rgb16", 2, 3, ColorType::Rgb, BitDepth::Sixteen),
        ("rgba16", 2, 4, ColorType::Rgba, BitDepth::Sixteen),
    ];
    let mut cases = Vec::new();
    for (format, sample_bytes, channels, color_type, bit_depth) in formats {
        // A wider 8-bit photo read as 16-bit samples.
        let pixels = photo_pixels(side * sample_bytes, side, channels);
        for filter in [
            FilterType::Sub,
            FilterType::Up,
            FilterType::Average,
            FilterType::Paeth,
        ] {
            let options = EncodeOptions {
                bit_depth,
                filter: FilterStrategy::Fixed(filter),
                level: 1,
                ..EncodeOptions::new(color_type)
            };
            let file = pdfc_png::encode(&pixels, SIDE_PX, SIDE_PX, &options).expect("encode");
            let name = format!("{format}-{filter:?}").to_lowercase();
            cases.push((name, file, sample_bytes * channels));
        }
    }
    // Flat content under the serial filters, where shortcuts matter more
    // than the kernels.
    let shot = screenshot_pixels(side, side, 3);
    for filter in [FilterType::Average, FilterType::Paeth] {
        let options = EncodeOptions {
            filter: FilterStrategy::Fixed(filter),
            ..EncodeOptions::new(ColorType::Rgb)
        };
        let file = pdfc_png::encode(&shot, SIDE_PX, SIDE_PX, &options).expect("encode");
        let name = format!("rgb8-screenshot-{filter:?}").to_lowercase();
        cases.push((name, file, 3));
    }
    cases
}

/// The benchmark's files: name, PNG bytes, bytes per pixel.
fn cases() -> Vec<(String, Vec<u8>, usize)> {
    let side = SIDE_PX as usize;
    let eight = png::BitDepth::Eight;
    let mut cases = Vec::new();
    for (photo_name, shot_name, channels, color) in [
        ("rgb8-photo", "rgb8-screenshot", 3, png::ColorType::Rgb),
        ("rgba8-photo", "rgba8-screenshot", 4, png::ColorType::Rgba),
    ] {
        let photo = photo_pixels(side, side, channels);
        let shot = screenshot_pixels(side, side, channels);
        cases.push((
            photo_name.to_owned(),
            png_encode(&photo, color, eight, None),
            channels,
        ));
        cases.push((
            shot_name.to_owned(),
            png_encode(&shot, color, eight, None),
            channels,
        ));
    }
    let (palette, indices) = to_indexed(&screenshot_pixels(side, side, 3));
    let indexed = png_encode(&indices, png::ColorType::Indexed, eight, Some(palette));
    cases.push(("palette8-screenshot".to_owned(), indexed, 1));
    let gray16 = photo_pixels(side, side, 2);
    let gray16_file = png_encode(
        &gray16,
        png::ColorType::Grayscale,
        png::BitDepth::Sixteen,
        None,
    );
    cases.push(("gray16-photo".to_owned(), gray16_file, 2));
    let photo = photo_pixels(side, side, 3);
    let interlaced = pdfc_png::encode(
        &photo,
        SIDE_PX,
        SIDE_PX,
        &EncodeOptions {
            interlaced: true,
            ..EncodeOptions::new(ColorType::Rgb)
        },
    )
    .expect("encode");
    cases.push(("rgb8-photo-interlaced".to_owned(), interlaced, 3));
    cases
}

/// The concatenated `IDAT` data of a PNG file.
fn idat(png: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut at = 8;
    while at + 12 <= png.len() {
        let len = u32::from_be_bytes(png[at..at + 4].try_into().expect("four")) as usize;
        if &png[at + 4..at + 8] == b"IDAT" {
            out.extend_from_slice(&png[at + 8..at + 8 + len]);
        }
        at += 12 + len;
    }
    out
}

/// Fastest of `runs` calls, in milliseconds.
fn fastest<R>(runs: usize, mut f: impl FnMut() -> R) -> f64 {
    let mut best = f64::INFINITY;
    for _ in 0..runs {
        let start = Instant::now();
        black_box(f());
        best = best.min(start.elapsed().as_secs_f64() * 1e3);
    }
    best
}

fn main() {
    let filter = std::env::args().nth(1);
    let runs = std::env::var("PNG_PROFILE_RUNS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(40);
    let dump = std::env::var("PNG_PROFILE_DUMP").ok();
    let kernels = std::env::var("PNG_PROFILE_KERNELS").is_ok();
    println!(
        "{:<24} {:>9} {:>8} {:>8} {:>8} {:>6}  {}",
        "case",
        "file B",
        "ours ms",
        "png ms",
        "infl ms",
        "ratio",
        if kernels {
            "reconstruction GB/s"
        } else {
            "filters none/sub/up/avg/paeth"
        }
    );
    let cases = if kernels { kernel_cases() } else { cases() };
    for (name, file, bytes_per_pixel) in cases {
        if filter.as_ref().is_some_and(|f| !name.contains(f.as_str())) {
            continue;
        }
        if let Some(dir) = &dump {
            std::fs::write(format!("{dir}/{name}.png"), &file).expect("dump");
        }
        if let Some(seconds) = std::env::var("PNG_PROFILE_LOOP")
            .ok()
            .and_then(|v| v.parse::<f64>().ok())
        {
            // For a sampling profiler: decode this case alone, repeatedly.
            let start = Instant::now();
            while start.elapsed().as_secs_f64() < seconds {
                black_box(pdfc_png::decode(black_box(&file)).expect("decode"));
            }
            continue;
        }
        let stream = idat(&file);
        let unchecked = pdfc_flate::InflateOptions {
            verify_checksum: false,
            ..pdfc_flate::InflateOptions::default()
        };
        let raw = pdfc_flate::zlib_decompress(&stream).expect("inflate");
        let mut histogram = [0usize; 5];
        if !name.contains("interlaced") {
            let row = SIDE_PX as usize * bytes_per_pixel + 1;
            for line in raw.chunks_exact(row) {
                histogram[usize::from(line[0])] += 1;
            }
        }
        assert_eq!(
            pdfc_png::decode(&file).expect("decode").pixels,
            png_decode(&file)
        );
        // Interleave the three so that load on the machine hits them alike.
        let (mut ours, mut theirs, mut inflate) = (f64::INFINITY, f64::INFINITY, f64::INFINITY);
        for _ in 0..runs {
            ours = ours.min(fastest(1, || {
                pdfc_png::decode(black_box(&file)).expect("decode")
            }));
            theirs = theirs.min(fastest(1, || png_decode(black_box(&file))));
            inflate = inflate.min(fastest(1, || {
                pdfc_flate::zlib_decompress_with(black_box(&stream), &unchecked).expect("inflate")
            }));
        }
        let last = if kernels {
            let bytes = (SIDE_PX as usize).pow(2) * bytes_per_pixel;
            format!("{:.2}", bytes as f64 / 1e6 / (ours - inflate).max(1e-3))
        } else {
            format!("{histogram:?}")
        };
        println!(
            "{name:<24} {:>9} {ours:>8.3} {theirs:>8.3} {inflate:>8.3} {:>5.2}x  {last}",
            file.len(),
            theirs / ours
        );
    }
}
