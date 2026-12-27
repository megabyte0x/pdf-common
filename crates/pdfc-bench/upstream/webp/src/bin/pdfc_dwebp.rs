//! The decoding half of libwebp's `dwebp` for pdfc-webp: decodes one file
//! to RGB (`-ppm`, the default here) or RGBA (`-pam`), optionally on two
//! threads (`-mt`), and with `-v` prints the decode time exactly as
//! `dwebp -v` does ("Time to decode picture: 0.012s"), measured the same
//! way: around the decode call only, after the file is in memory.
//! `-o out` writes the pixels as a PPM/PAM so outputs can be compared.
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let input = args
        .first()
        .expect("usage: pdfc_dwebp in.webp [-ppm|-pam] [-mt] [-v] [-o out]");
    let rgba = args.iter().any(|a| a == "-pam");
    let threads = if args.iter().any(|a| a == "-mt") {
        0
    } else {
        1
    };
    let verbose = args.iter().any(|a| a == "-v");
    let out = args
        .iter()
        .position(|a| a == "-o")
        .and_then(|i| args.get(i + 1));
    let data = std::fs::read(input).expect("read input");
    let options = pdfc_webp::DecodeOptions {
        layout: if rgba {
            pdfc_webp::PixelLayout::Rgba8
        } else {
            pdfc_webp::PixelLayout::Rgb8
        },
        threads,
        ..pdfc_webp::DecodeOptions::default()
    };
    let start = Instant::now();
    let image = pdfc_webp::decode(&data, &options).expect("decode");
    let seconds = start.elapsed().as_secs_f64();
    if verbose {
        println!("Time to decode picture: {seconds:.3}s");
        // Finer than dwebp's own resolution, for the harness.
        println!("Microseconds: {:.0}", seconds * 1e6);
    }
    if let Some(path) = out {
        let header = if rgba {
            format!(
                "P7\nWIDTH {}\nHEIGHT {}\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n",
                image.width, image.height
            )
        } else {
            format!("P6\n{} {}\n255\n", image.width, image.height)
        };
        let mut file = header.into_bytes();
        file.extend_from_slice(&image.pixels);
        std::fs::write(path, file).expect("write output");
    }
}
