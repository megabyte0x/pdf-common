//! hayro-jpeg2000's own benchmark (`benches/src/jpx_decode_bench.rs` in
//! LaurenzV/hayro at 3edadef, the 0.6.0 release commit) applied to the
//! conformance streams that ship with hayro-jpeg2000
//! (`hayro-jpeg2000/tests/streams`), with pdfc-jpx decoding the same bytes.
//!
//! Upstream's tool reads JPX streams out of a PDF. The PDFs in hayro's test
//! suite use features pdfc-jpx does not support (see the research notes), so
//! the conformance streams are used directly.
//!
//! Timing follows upstream: hayro parses each image once outside the timed
//! loop and reuses one `DecoderContext` and one output buffer per image;
//! `--iterations` passes over all images (default 10), average per decode.
//! pdfc-jpx has no separate parse step, so its time includes parsing and the
//! output allocation. `interleaved` mode instead alternates the two decoders
//! sample by sample and keeps the best per image.
//!
//! Usage: `cargo run --release -- <tests/streams dir> [upstream|interleaved] [iterations or rounds]`
#![allow(clippy::unwrap_used, clippy::expect_used)]

use hayro_jpeg2000::{DecodeSettings, DecoderContext, Image};
use std::hint::black_box;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const BUDGET: usize = 1 << 28;

struct Stream {
    name: String,
    data: &'static [u8],
    image: &'static Image<'static>,
    output_len: usize,
    lossless: bool,
}

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = PathBuf::from(
        args.next()
            .expect("usage: jpx-streams <tests/streams dir> [upstream|interleaved] [n]"),
    );
    let mode = args.next().unwrap_or_else(|| "upstream".into());
    let n: usize = args.next().map_or(10, |r| r.parse().unwrap());
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "j2k" || e == "jp2"))
        .collect();
    paths.sort();
    let (mut theirs_failed, mut ours_failed, mut differ) = (0, 0, 0);
    let mut why: std::collections::BTreeMap<String, u32> = Default::default();
    let mut streams = Vec::new();
    for path in &paths {
        let data: &'static [u8] = Box::leak(std::fs::read(path).unwrap().into_boxed_slice());
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let Ok(image) = Image::new(data, &DecodeSettings::default()) else {
            theirs_failed += 1;
            continue;
        };
        let image: &'static Image<'static> = Box::leak(Box::new(image));
        let channels = image.color_space().num_channels() as usize + usize::from(image.has_alpha());
        let output_len = image.width() as usize * image.height() as usize * channels;
        let mut expected = vec![0; output_len];
        let mut ctx = DecoderContext::default();
        if image
            .decode(&mut ctx)
            .and_then(|d| d.store_u8_into(&mut expected).map_err(Into::into))
            .is_err()
        {
            theirs_failed += 1;
            continue;
        }
        let actual = match pdfc_jpx::decode(data, BUDGET) {
            Ok(a) => a,
            Err(e) => {
                ours_failed += 1;
                *why.entry(format!("{e:?}")).or_default() += 1;
                continue;
            }
        };
        let max = if actual.len() == expected.len() {
            actual
                .iter()
                .zip(&expected)
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap_or(0)
        } else {
            u8::MAX
        };
        // Reversible streams must match exactly; irreversible ones within one
        // level, since the two decoders round the 9/7 wavelet differently.
        if max > 1 {
            differ += 1;
            continue;
        }
        streams.push(Stream {
            name,
            data,
            image,
            output_len,
            lossless: max == 0,
        });
    }
    println!(
        "{} streams: {theirs_failed} rejected by hayro-jpeg2000, {ours_failed} rejected by pdfc-jpx {why:?}, \
         {differ} differ by more than 1, {} timed ({} bit-exact)",
        paths.len(),
        streams.len(),
        streams.iter().filter(|s| s.lossless).count()
    );
    let mut outputs: Vec<Vec<u8>> = streams.iter().map(|s| vec![0; s.output_len]).collect();
    let mut contexts: Vec<DecoderContext<'static>> =
        streams.iter().map(|_| DecoderContext::default()).collect();
    let mut theirs = |i: usize, outputs: &mut Vec<Vec<u8>>| {
        let s = &streams[i];
        s.image
            .decode(&mut contexts[i])
            .and_then(|d| d.store_u8_into(&mut outputs[i]).map_err(Into::into))
            .unwrap();
    };
    let ours = |i: usize| {
        black_box(pdfc_jpx::decode(black_box(streams[i].data), BUDGET).unwrap());
    };
    let count = streams.len();
    let mut t_ours = vec![f64::MAX; count];
    let mut t_ref = vec![f64::MAX; count];
    if mode == "upstream" {
        println!(
            "upstream rule: {n} iterations over all streams, average per decode, each decoder on its own"
        );
        // Warm-up round, as upstream.
        for i in 0..count {
            theirs(i, &mut outputs);
            ours(i);
        }
        let mut sum = vec![Duration::ZERO; count];
        for _ in 0..n {
            for (i, s) in sum.iter_mut().enumerate() {
                let start = Instant::now();
                theirs(i, &mut outputs);
                *s += start.elapsed();
            }
        }
        t_ref = sum.iter().map(|d| d.as_secs_f64() / n as f64).collect();
        let mut sum = vec![Duration::ZERO; count];
        for _ in 0..n {
            for (i, s) in sum.iter_mut().enumerate() {
                let start = Instant::now();
                ours(i);
                *s += start.elapsed();
            }
        }
        t_ours = sum.iter().map(|d| d.as_secs_f64() / n as f64).collect();
    } else {
        println!("interleaved: {n} rounds, samples of at least 1 ms alternating, best per stream");
        let sample = |f: &mut dyn FnMut()| {
            let start = Instant::now();
            let mut runs = 0u32;
            while start.elapsed() < Duration::from_millis(1) {
                f();
                runs += 1;
            }
            start.elapsed().as_secs_f64() / f64::from(runs)
        };
        for _ in 0..n {
            for i in 0..count {
                t_ref[i] = t_ref[i].min(sample(&mut || theirs(i, &mut outputs)));
                t_ours[i] = t_ours[i].min(sample(&mut || ours(i)));
            }
        }
    }
    println!(
        "{:52} {:>10} {:>10} {:>8}",
        "stream", "pdfc ms", "hayro ms", "speedup"
    );
    let mut ratios = Vec::new();
    let (mut so, mut sr) = (0.0, 0.0);
    for i in 0..count {
        let r = t_ref[i] / t_ours[i];
        ratios.push(r);
        so += t_ours[i];
        sr += t_ref[i];
        println!(
            "{:52} {:10.4} {:10.4} {:7.2}x",
            streams[i].name,
            t_ours[i] * 1e3,
            t_ref[i] * 1e3,
            r
        );
    }
    let below = ratios.iter().filter(|&&r| r < 1.5).count();
    ratios.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let geo = (ratios.iter().map(|r| r.ln()).sum::<f64>() / count as f64).exp();
    println!(
        "TOTAL {:.3} ms vs {:.3} ms: {:.2}x; geometric mean {:.2}x; median {:.2}x; lowest {:.2}x; {below} of {count} below 1.5x",
        so * 1e3,
        sr * 1e3,
        sr / so,
        geo,
        ratios[count / 2],
        ratios[0]
    );
}
