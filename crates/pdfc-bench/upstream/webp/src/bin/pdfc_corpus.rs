//! pdfc-webp against libwebp, in one process, on every still image of a
//! directory (libwebp's own test corpus, `libwebp-test-data`): checks that
//! the pixels are identical and times both, interleaved, call by call.
//!
//! Usage: pdfc_corpus <dir> [threads] [budget_ms]
//! `threads` is pdfc-webp's thread count (1, or 0 for automatic);
//! libwebp's simple API always decodes on one thread. Each file is decoded
//! until `budget_ms` (default 40) of each library's time is spent, at
//! least 5 times; the minimum and median wall time per file are printed.
use std::hint::black_box;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = args
        .first()
        .expect("usage: pdfc_corpus <dir> [threads] [budget_ms]");
    let threads: usize = args.get(1).map_or(1, |t| t.parse().expect("threads"));
    let budget_ms: f64 = args.get(2).map_or(40.0, |b| b.parse().expect("budget"));
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .expect("read dir")
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "webp"))
        .collect();
    names.sort();
    println!(
        "file\tkind\twidth\theight\tidentical\tours_min_us\tours_med_us\tlibwebp_min_us\tlibwebp_med_us"
    );
    let (mut identical, mut differ, mut skipped) = (0, 0, 0);
    for path in &names {
        let data = std::fs::read(path).expect("read file");
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        // libwebp's simple decoder: RGBA when the file has alpha, else RGB.
        let Some(reference) = webp::Decoder::new(&data).decode() else {
            skipped += 1;
            println!("{name}\tskipped (libwebp's simple API does not decode it)");
            continue;
        };
        let alpha = reference.is_alpha();
        let layout = if alpha {
            pdfc_webp::PixelLayout::Rgba8
        } else {
            pdfc_webp::PixelLayout::Rgb8
        };
        let options = pdfc_webp::DecodeOptions {
            layout,
            threads,
            ..Default::default()
        };
        let ours = match pdfc_webp::decode(&data, &options) {
            Ok(image) => image,
            Err(error) => {
                differ += 1;
                println!("{name}\tours failed: {error}");
                continue;
            }
        };
        let same = ours.pixels[..] == reference[..];
        if same {
            identical += 1
        } else {
            differ += 1
        }
        let kind = match pdfc_webp::probe(&data).map(|i| i.compression) {
            Ok(pdfc_webp::Compression::Lossy) => "lossy",
            Ok(pdfc_webp::Compression::Lossless) => "lossless",
            Err(_) => "?",
        };
        let (mut t_ours, mut t_ref) = (Vec::new(), Vec::new());
        let (mut spent_ours, mut spent_ref) = (0.0, 0.0);
        while t_ours.len() < 5 || spent_ours < budget_ms || spent_ref < budget_ms {
            let s = Instant::now();
            black_box(
                pdfc_webp::decode(black_box(&data), &options)
                    .map(|i| i.pixels.len())
                    .unwrap_or(0),
            );
            let a = s.elapsed().as_secs_f64() * 1e3;
            let s = Instant::now();
            black_box(
                webp::Decoder::new(black_box(&data))
                    .decode()
                    .map(|i| i.len())
                    .unwrap_or(0),
            );
            let b = s.elapsed().as_secs_f64() * 1e3;
            t_ours.push(a);
            t_ref.push(b);
            spent_ours += a;
            spent_ref += b;
            if t_ours.len() >= 2000 {
                break;
            }
        }
        let stats = |v: &mut Vec<f64>| {
            v.sort_by(f64::total_cmp);
            (v[0] * 1e3, v[v.len() / 2] * 1e3)
        };
        let (om, od) = stats(&mut t_ours);
        let (rm, rd) = stats(&mut t_ref);
        println!(
            "{name}\t{kind}\t{}\t{}\t{same}\t{om:.0}\t{od:.0}\t{rm:.0}\t{rd:.0}",
            ours.width, ours.height
        );
    }
    eprintln!("identical {identical}, different {differ}, skipped {skipped}");
}
