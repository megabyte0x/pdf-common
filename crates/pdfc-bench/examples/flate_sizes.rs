//! Prints pdfc-flate's zlib output size next to flate2's for every level on
//! the benchmark inputs: `cargo run --release -p pdfc-bench --example flate_sizes`.
#![allow(missing_docs, clippy::print_stdout, clippy::expect_used)]

use std::io::Write;

use pdfc_bench::{content_stream_bytes, random_bytes, text_bytes};

fn flate2_compress(data: &[u8], level: u32) -> Vec<u8> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(level));
    encoder.write_all(data).expect("compress");
    encoder.finish().expect("finish")
}

fn main() {
    let inputs = [
        ("content-stream-2MB", content_stream_bytes(2 << 20)),
        ("text-4MB", text_bytes(4 << 20)),
        ("random-4MB", random_bytes(4 << 20)),
    ];
    println!("| input | level | pdfc | flate2 | pdfc/flate2 |");
    println!("| --- | --- | --- | --- | --- |");
    for (name, data) in &inputs {
        for level in 1..=9u8 {
            let ours = pdfc_flate::zlib_compress(data, level);
            assert_eq!(
                pdfc_flate::zlib_decompress(&ours).expect("round trip"),
                *data
            );
            let theirs = flate2_compress(data, u32::from(level));
            let ratio = ours.len() as f64 / theirs.len() as f64;
            let flag = if ratio > 1.01 { " OVER" } else { "" };
            println!(
                "| {name} | {level} | {} | {} | {ratio:.4}{flag} |",
                ours.len(),
                theirs.len()
            );
        }
    }
}
