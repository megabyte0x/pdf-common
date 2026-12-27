//! Replays the png crate's decoder benchmark (`benches/decoder.rs` of
//! image-rs/image-png at 0.18.1, commit 2a3f980) through pdfc-png and png.
//!
//! `pdfc-png-upstream <tests/benches dir> [rounds]`
//!
//! Upstream's benchmark, per file: build a `Reader` with
//! `Transformations::EXPAND` (what the `image` crate uses) and call
//! `next_frame` into a buffer allocated once. Here both decoders run on the
//! same files with that work, alternated call by call for `rounds` rounds;
//! the minimum and median of each are printed with the ratio
//! `png / pdfc-png`.
//!
//! EXPAND turns palette images into RGB (RGBA with tRNS) and low bit depths
//! into 8 bits. pdfc-png is asked for the output that gives the same bytes:
//! its native layout where EXPAND changes nothing, 8-bit RGB or RGBA for
//! palette images. Every file is checked byte for byte before timing; a file
//! where no pdfc-png output matches is reported and skipped.
//!
//! pdfc-png returns a new buffer per call (`decode_with`), so its time
//! includes allocating the output; png writes into the buffer it was given.
#![allow(clippy::print_stdout, clippy::expect_used, clippy::unwrap_used)]

use std::io::{Cursor, Write};
use std::time::Instant;

use pdfc_png::{DecodeOptions, OutputFormat};

/// What upstream's `create_reader` does.
fn png_reader(data: &[u8]) -> png::Reader<Cursor<&[u8]>> {
    let mut decoder = png::Decoder::new(Cursor::new(data));
    decoder.set_transformations(png::Transformations::EXPAND);
    decoder.read_info().unwrap()
}

/// One upstream iteration: a new reader, one frame into `image`.
fn png_decode(data: &[u8], image: &mut [u8]) {
    let mut reader = png_reader(data);
    reader.next_frame(image).unwrap();
}

fn pdfc_decode(data: &[u8], options: &DecodeOptions) -> Vec<u8> {
    pdfc_png::decode_with(data, options).expect("decode").pixels
}

/// The pdfc-png output format whose bytes equal png's EXPAND output.
fn matching_format(data: &[u8], expected: &[u8]) -> Option<OutputFormat> {
    for output in [
        OutputFormat::Native,
        OutputFormat::Rgb8,
        OutputFormat::Rgba8,
    ] {
        let options = DecodeOptions {
            output,
            ..DecodeOptions::default()
        };
        if pdfc_png::decode_with(data, &options).is_ok_and(|image| image.pixels == expected) {
            return Some(output);
        }
    }
    None
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn bench(name: &str, data: &[u8], rounds: usize) {
    let mut reader = png_reader(data);
    let mut image = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut image).unwrap();
    image.truncate(info.buffer_size());
    let Some(output) = matching_format(data, &image) else {
        println!("{name}: no pdfc-png output equals png's EXPAND output; skipped");
        return;
    };
    let options = DecodeOptions {
        output,
        ..DecodeOptions::default()
    };
    let mut image = vec![0; png_reader(data).output_buffer_size().unwrap()];
    let (mut ours, mut theirs) = (Vec::new(), Vec::new());
    // A few calls first so that both start warm.
    for _ in 0..3 {
        std::hint::black_box(pdfc_decode(data, &options));
        png_decode(data, &mut image);
    }
    for _ in 0..rounds {
        let start = Instant::now();
        std::hint::black_box(pdfc_decode(std::hint::black_box(data), &options));
        ours.push(start.elapsed().as_secs_f64() * 1e3);
        let start = Instant::now();
        png_decode(std::hint::black_box(data), &mut image);
        std::hint::black_box(&image);
        theirs.push(start.elapsed().as_secs_f64() * 1e3);
    }
    let (ours_min, theirs_min) = (
        ours.iter().copied().fold(f64::INFINITY, f64::min),
        theirs.iter().copied().fold(f64::INFINITY, f64::min),
    );
    let (ours_med, theirs_med) = (median(&mut ours), median(&mut theirs));
    println!(
        "{name:58} {output:6?} | pdfc-png min {ours_min:9.4} med {ours_med:9.4} ms | png min {theirs_min:9.4} med {theirs_med:9.4} ms | ratio min {:.2}x med {:.2}x",
        theirs_min / ours_min,
        theirs_med / ours_med
    );
}

/// Upstream's `write_chunk`.
fn write_chunk(w: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    let mut crc = crc32fast::Hasher::new();
    crc.update(kind);
    crc.update(data);
    w.write_all(&u32::try_from(data.len()).unwrap().to_be_bytes())
        .unwrap();
    w.write_all(kind).unwrap();
    w.write_all(data).unwrap();
    w.write_all(&crc.finalize().to_be_bytes()).unwrap();
}

/// Upstream's `write_noncompressed_png`: a `size` x `size` RGBA8 image of
/// unfiltered rows in stored deflate blocks, split into IDAT chunks of
/// `idat_bytes`.
fn noncompressed_png(size: u32, idat_bytes: usize) -> Vec<u8> {
    let mut row = vec![0u8];
    row.extend((0..size).flat_map(|i| {
        let color = (i * 255 / size) as u8;
        [color, 255 - color, color / 2, 0xff]
    }));
    let pixels: Vec<u8> = std::iter::repeat_n(row, size as usize).flatten().collect();
    let mut zlib = Vec::new();
    let mut compressor = fdeflate::StoredOnlyCompressor::new(Cursor::new(&mut zlib)).unwrap();
    compressor.write_data(&pixels).unwrap();
    compressor.finish().unwrap();

    let mut out = vec![137, 80, 78, 71, 13, 10, 26, 10];
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&size.to_be_bytes());
    ihdr.extend_from_slice(&size.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    write_chunk(&mut out, b"IHDR", &ihdr);
    for chunk in zlib.chunks(idat_bytes) {
        write_chunk(&mut out, b"IDAT", chunk);
    }
    write_chunk(&mut out, b"IEND", &[]);
    out
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = args
        .get(1)
        .expect("usage: pdfc-png-upstream <tests/benches dir> [rounds]");
    let rounds: usize = args.get(2).map_or(50, |r| r.parse().expect("rounds"));
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "png"))
        .collect();
    files.sort();
    println!("group decode");
    for path in &files {
        let data = std::fs::read(path).unwrap();
        let name = path.file_name().unwrap().to_string_lossy();
        bench(&name, &data, rounds);
    }
    // Upstream's generated groups, except the 12288 x 12288 (576 MB) images,
    // which this shared machine cannot hold several copies of.
    for (group, idat_bytes, sizes) in [
        (
            "generated-noncompressed-4k-idat",
            4096,
            &[8u32, 128, 2048][..],
        ),
        ("generated-noncompressed-64k-idat", 65536, &[128, 2048][..]),
        ("generated-noncompressed-2g-idat", 0x7fff_ffff, &[2048][..]),
    ] {
        println!("group {group}");
        for &size in sizes {
            let data = noncompressed_png(size, idat_bytes);
            bench(&format!("{size}x{size}.png"), &data, rounds);
        }
    }
}
