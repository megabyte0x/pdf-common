//! Writes the inputs of crates/pdfc-bench/benches/webp.rs to a directory,
//! for the command-line tools: the 1500x1500 photo-like and screenshot-like
//! images as binary PPM, and the files the bench decodes, written by
//! libwebp exactly as the bench writes them (lossy at quality 75, lossless).
fn main() {
    let dir = std::env::args()
        .nth(1)
        .expect("usage: pdfc_bench_inputs <dir>");
    std::fs::create_dir_all(&dir).expect("create dir");
    const SIDE: usize = 1500;
    let side = SIDE as u32;
    for (name, rgb) in [
        ("photo", pdfc_bench::photo_rgb(SIDE, SIDE)),
        ("screen", pdfc_bench::screenshot_rgb(SIDE, SIDE)),
    ] {
        let mut ppm = format!("P6\n{SIDE} {SIDE}\n255\n").into_bytes();
        ppm.extend_from_slice(&rgb);
        std::fs::write(format!("{dir}/{name}.ppm"), ppm).expect("write ppm");
        let lossy = webp::Encoder::from_rgb(&rgb, side, side)
            .encode(75.0)
            .to_vec();
        std::fs::write(format!("{dir}/lossy-{name}.webp"), lossy).expect("write lossy");
        let lossless = webp::Encoder::from_rgb(&rgb, side, side)
            .encode_lossless()
            .to_vec();
        std::fs::write(format!("{dir}/lossless-{name}.webp"), lossless).expect("write lossless");
    }
}
