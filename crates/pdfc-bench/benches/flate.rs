//! pdfc-flate against system zlib 1.4 (target, `industry-refs`) and flate2
//! (`miniz_oxide`), `crc32fast`, `adler2` (Rust context); pdfc-brotli against
//! the Rust port of the reference Brotli library.
#![allow(missing_docs, clippy::expect_used)]

use std::hint::black_box;
use std::io::{Read, Write};

use pdfc_bench::harness::{Harness, Throughput};
#[cfg(feature = "industry-refs")]
use pdfc_bench::zlib;
use pdfc_bench::{content_stream_bytes, random_bytes, text_bytes};

fn flate2_compress(data: &[u8], level: u32) -> Vec<u8> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(level));
    encoder.write_all(data).expect("compress");
    encoder.finish().expect("finish")
}

fn flate2_decompress(data: &[u8], size_hint: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(size_hint);
    flate2::read::ZlibDecoder::new(data)
        .read_to_end(&mut out)
        .expect("decompress");
    out
}

fn inputs() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("content-stream-2MB", content_stream_bytes(2 << 20)),
        ("text-4MB", text_bytes(4 << 20)),
        ("random-4MB", random_bytes(4 << 20)),
    ]
}

fn compress(h: &mut Harness) {
    for (name, data) in inputs() {
        let mut group = h.group(format!("zlib-compress/{name}"));
        group
            .throughput(Throughput::Bytes(data.len() as u64))
            .sample_size(10);
        for level in [1u8, 6, 9] {
            #[cfg(feature = "industry-refs")]
            {
                let ours_out = pdfc_flate::zlib_compress(&data, level);
                assert_eq!(zlib::decompress(&ours_out, data.len()), data);
            }
            group.ours(format!("pdfc-flate/{level}"), || {
                pdfc_flate::zlib_compress(black_box(&data), level)
            });
            #[cfg(feature = "industry-refs")]
            group.reference(format!("zlib/{level}"), || {
                zlib::compress(black_box(&data), i32::from(level))
            });
            group.context(format!("flate2/{level}"), || {
                flate2_compress(black_box(&data), u32::from(level))
            });
        }
    }
}

fn decompress(h: &mut Harness) {
    for (name, data) in inputs() {
        #[cfg(feature = "industry-refs")]
        let compressed = zlib::compress(&data, 6);
        #[cfg(not(feature = "industry-refs"))]
        let compressed = flate2_compress(&data, 6);
        assert_eq!(
            pdfc_flate::zlib_decompress(&compressed).expect("inflate"),
            data
        );
        let mut group = h.group(format!("zlib-decompress/{name}"));
        group
            .throughput(Throughput::Bytes(data.len() as u64))
            .ours("pdfc-flate", || {
                pdfc_flate::zlib_decompress(black_box(&compressed)).expect("inflate")
            });
        #[cfg(feature = "industry-refs")]
        group.reference("zlib", || {
            zlib::decompress(black_box(&compressed), data.len())
        });
        group.context("flate2", || {
            flate2_decompress(black_box(&compressed), data.len())
        });
    }
}

fn checksums(h: &mut Harness) {
    let data = random_bytes(4 << 20);
    #[cfg(feature = "industry-refs")]
    {
        assert_eq!(pdfc_flate::crc32(&data), zlib::crc32(&data));
        assert_eq!(pdfc_flate::adler32(&data), zlib::adler32(&data));
    }

    let mut crc_group = h.group("crc32/4MB");
    crc_group
        .throughput(Throughput::Bytes(data.len() as u64))
        .ours("pdfc-flate", || pdfc_flate::crc32(black_box(&data)));
    #[cfg(feature = "industry-refs")]
    crc_group.reference("zlib", || zlib::crc32(black_box(&data)));
    crc_group.context("crc32fast", || crc32fast::hash(black_box(&data)));
    drop(crc_group);

    let mut adler_group = h.group("adler32/4MB");
    adler_group
        .throughput(Throughput::Bytes(data.len() as u64))
        .ours("pdfc-flate", || pdfc_flate::adler32(black_box(&data)));
    #[cfg(feature = "industry-refs")]
    adler_group.reference("zlib", || zlib::adler32(black_box(&data)));
    adler_group.context("adler2", || adler2::adler32_slice(black_box(&data)));
}

fn reference_brotli_compress(data: &[u8], quality: i32) -> Vec<u8> {
    let params = brotli::enc::BrotliEncoderParams {
        quality,
        lgwin: 22,
        ..Default::default()
    };
    let mut out = Vec::new();
    brotli::BrotliCompress(&mut &data[..], &mut out, &params).expect("compress");
    out
}

fn reference_brotli_decompress(data: &[u8], size_hint: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(size_hint);
    brotli::Decompressor::new(data, 1 << 16)
        .read_to_end(&mut out)
        .expect("decompress");
    out
}

/// Brotli as the `BrotliDecode` filter of PDF uses it. The reference
/// encoder runs at quality 5, the nearest to what pdfc-brotli does (hash
/// chains, one prefix code per kind, no context modelling).
fn brotli_races(h: &mut Harness) {
    for (name, data) in [
        ("content-stream-2MB", content_stream_bytes(2 << 20)),
        ("text-4MB", text_bytes(4 << 20)),
    ] {
        let ours = pdfc_brotli::compress(&data);
        assert_eq!(reference_brotli_decompress(&ours, data.len()), data);
        let mut group = h.group(format!("brotli-compress/{name}"));
        group
            .throughput(Throughput::Bytes(data.len() as u64))
            .sample_size(10);
        group.ours("pdfc-brotli", || pdfc_brotli::compress(black_box(&data)));
        group.context("brotli/5", || {
            reference_brotli_compress(black_box(&data), 5)
        });
        drop(group);

        let compressed = reference_brotli_compress(&data, 9);
        assert_eq!(
            pdfc_brotli::decompress(&compressed, data.len()).expect("brotli"),
            data
        );
        let mut group = h.group(format!("brotli-decompress/{name}"));
        group
            .throughput(Throughput::Bytes(data.len() as u64))
            .ours("pdfc-brotli", || {
                pdfc_brotli::decompress(black_box(&compressed), data.len()).expect("brotli")
            })
            .context("brotli", || {
                reference_brotli_decompress(black_box(&compressed), data.len())
            });
    }
}

fn main() {
    pdfc_bench::check_industry_refs();
    let mut h = Harness::from_args();
    compress(&mut h);
    decompress(&mut h);
    checksums(&mut h);
    brotli_races(&mut h);
    h.finish();
}
