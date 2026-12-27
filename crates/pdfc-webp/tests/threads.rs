//! Decoding on two threads gives the same pixels, and the same errors on
//! damaged files, as decoding on one.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::{random_rgba, smooth_rgba};
use pdfc_webp::{
    DecodeOptions, LosslessOptions, LossyOptions, PixelLayout, StreamDecoder, decode,
    encode_lossless, encode_lossy,
};

/// Several batches and macroblock rows; small enough for debug builds.
/// (The automatic choice would use one thread here: the tests ask for
/// two explicitly, and `pipeline`'s unit test covers the choice.)
const WIDTH: u32 = 520;
const HEIGHT: u32 = 300;

fn options(layout: PixelLayout, threads: usize) -> DecodeOptions {
    DecodeOptions {
        layout,
        threads,
        ..DecodeOptions::default()
    }
}

fn images() -> Vec<Vec<u8>> {
    let (w, h) = (WIDTH as usize, HEIGHT as usize);
    let smooth = smooth_rgba(w, h, true);
    let noisy = random_rgba(w, h, 40, 7);
    let mut files = Vec::new();
    for rgba in [&smooth, &noisy] {
        for keep_alpha in [false, true] {
            let lossy = LossyOptions {
                quality: 60,
                keep_alpha,
            };
            files.push(encode_lossy(rgba, WIDTH, HEIGHT, PixelLayout::Rgba8, &lossy).unwrap());
        }
        let lossless = LosslessOptions::default();
        files.push(encode_lossless(rgba, WIDTH, HEIGHT, PixelLayout::Rgba8, &lossless).unwrap());
    }
    files
}

#[test]
fn two_threads_match_one() {
    for file in images() {
        for layout in [PixelLayout::Rgba8, PixelLayout::Rgb8] {
            let one = decode(&file, &options(layout, 1)).unwrap();
            for threads in [2, 9] {
                let many = decode(&file, &options(layout, threads)).unwrap();
                assert!(many == one, "threads {threads}, layout {layout:?}");
            }
        }
    }
}

#[test]
fn damaged_files_fail_alike() {
    for file in images() {
        // Truncations, then single flipped bytes, through the bitstream.
        let len = file.len();
        let mut variants: Vec<Vec<u8>> = (1..5).map(|k| file[..len * k / 5].to_vec()).collect();
        for k in 1..8 {
            let mut flipped = file.clone();
            flipped[40 + (len - 40) * k / 8] ^= 0x5a;
            variants.push(flipped);
        }
        for data in &variants {
            let one = decode(data, &options(PixelLayout::Rgba8, 1));
            let two = decode(data, &options(PixelLayout::Rgba8, 2));
            assert_eq!(one, two);
            let stream = |threads| {
                let mut dec = StreamDecoder::new(options(PixelLayout::Rgba8, threads));
                let mut frames = Vec::new();
                let pushed = dec.push(data, |frame| frames.push(frame.pixels.to_vec()));
                (pushed.and_then(|()| dec.finish()), frames)
            };
            assert_eq!(stream(1), stream(2));
        }
    }
}
