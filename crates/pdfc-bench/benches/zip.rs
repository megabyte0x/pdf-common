//! pdfc-zip against the `zip` crate (Rust stand-in for jszip).
#![allow(missing_docs, clippy::expect_used)]

use std::hint::black_box;
use std::io::{Cursor, Read, Write};

use pdfc_bench::harness::{Harness, Throughput};
use pdfc_bench::{content_stream_bytes, random_bytes, text_bytes};

fn files() -> Vec<(String, Vec<u8>)> {
    (0..24)
        .map(|i| {
            let data = match i % 3 {
                0 => text_bytes(400_000),
                1 => content_stream_bytes(300_000),
                _ => random_bytes(200_000),
            };
            (format!("pages-{}-{}.pdf", i * 10 + 1, i * 10 + 10), data)
        })
        .collect()
}

fn write_pdfc(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut writer = pdfc_zip::ZipWriter::new();
    let options = pdfc_zip::FileOptions::default();
    for (name, data) in files {
        writer.add_file(name, data, &options).expect("add");
    }
    writer.finish().expect("finish")
}

fn write_zip_crate(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .compression_level(Some(6));
    for (name, data) in files {
        writer.start_file(name.as_str(), options).expect("start");
        writer.write_all(data).expect("write");
    }
    writer.finish().expect("finish").into_inner()
}

fn main() {
    let files = files();
    let total: usize = files.iter().map(|(_, d)| d.len()).sum();
    let mut h = Harness::from_args();
    h.group("zip-write-level6")
        .throughput(Throughput::Bytes(total as u64))
        .sample_size(10)
        .ours("pdfc-zip", || write_pdfc(black_box(&files)))
        .reference("zip", || write_zip_crate(black_box(&files)));

    let archive = write_zip_crate(&files);
    h.group("zip-read-all")
        .throughput(Throughput::Bytes(total as u64))
        .ours("pdfc-zip", || {
            let zip = pdfc_zip::ZipArchive::new(black_box(&archive)).expect("open");
            zip.entries()
                .map(|e| zip.read(e).expect("read").len())
                .sum::<usize>()
        })
        .reference("zip", || {
            let mut zip = zip::ZipArchive::new(Cursor::new(black_box(&archive))).expect("open");
            let mut total = 0;
            for i in 0..zip.len() {
                let mut out = Vec::new();
                zip.by_index(i)
                    .expect("entry")
                    .read_to_end(&mut out)
                    .expect("read");
                total += out.len();
            }
            total
        });
    h.finish();
}
