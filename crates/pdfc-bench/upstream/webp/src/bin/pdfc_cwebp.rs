//! The encoding half of libwebp's `cwebp` for pdfc-webp: reads a binary
//! PPM, encodes it lossy at `-q N` (default 75) or `-lossless`, and with
//! `-v` prints the encode time as `cwebp -v` does ("Time to encode
//! picture: 0.123s"), around the encode call only. `-o out` writes the
//! file, so its size and quality can be compared.
use std::time::Instant;

fn read_ppm(data: &[u8]) -> (u32, u32, &[u8]) {
    // "P6", width, height, maxval, then one whitespace byte; no comments.
    let mut fields = Vec::new();
    let mut at = 0;
    while fields.len() < 4 {
        while data[at].is_ascii_whitespace() {
            at += 1;
        }
        let start = at;
        while !data[at].is_ascii_whitespace() {
            at += 1;
        }
        fields.push(std::str::from_utf8(&data[start..at]).expect("ascii header"));
    }
    assert_eq!(fields[0], "P6", "binary PPM expected");
    assert_eq!(fields[3], "255", "8-bit PPM expected");
    let (w, h): (u32, u32) = (
        fields[1].parse().expect("width"),
        fields[2].parse().expect("height"),
    );
    let pixels = &data[at + 1..];
    assert_eq!(pixels.len(), w as usize * h as usize * 3);
    (w, h, pixels)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let input = args
        .first()
        .expect("usage: pdfc_cwebp in.ppm [-q N | -lossless] [-v] [-o out]");
    let lossless = args.iter().any(|a| a == "-lossless");
    let quality: u8 = args
        .iter()
        .position(|a| a == "-q")
        .and_then(|i| args.get(i + 1))
        .map_or(75, |q| q.parse().expect("quality"));
    let verbose = args.iter().any(|a| a == "-v");
    let out = args
        .iter()
        .position(|a| a == "-o")
        .and_then(|i| args.get(i + 1));
    let data = std::fs::read(input).expect("read input");
    let (w, h, pixels) = read_ppm(&data);
    let layout = pdfc_webp::PixelLayout::Rgb8;
    let start = Instant::now();
    let webp = if lossless {
        pdfc_webp::encode_lossless(pixels, w, h, layout, &pdfc_webp::LosslessOptions::default())
    } else {
        let options = pdfc_webp::LossyOptions {
            quality,
            keep_alpha: false,
        };
        pdfc_webp::encode_lossy(pixels, w, h, layout, &options)
    }
    .expect("encode");
    let seconds = start.elapsed().as_secs_f64();
    if verbose {
        println!("Time to encode picture: {seconds:.3}s");
        println!("Microseconds: {:.0}", seconds * 1e6);
        println!("Output size: {} bytes", webp.len());
    }
    if let Some(path) = out {
        std::fs::write(path, &webp).expect("write output");
    }
}
