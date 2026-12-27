//! Writes the inputs of crates/pdfc-bench/benches/jpeg.rs and jpeg_decode.rs
//! as files for tjbench: `letter.ppm` (the 1700 x 2200 page the encode rows
//! compress) and the decode rows' `gray.jpg`, `baseline-420.jpg` and
//! `progressive-420.jpg`. The generators are copies of `rgb_image` and
//! `camera_photo_rgb` in crates/pdfc-bench/src/lib.rs.
#![allow(clippy::print_stdout)]

use pdfc_jpeg::{ChromaSubsampling, EncodeOptions, PixelFormat};

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

fn rgb_image(width: usize, height: usize) -> Vec<u8> {
    let mut rng = Rng(99);
    let mut out = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        for x in 0..width {
            let noise = (rng.next_u64() % 24) as usize;
            let edge = if (x / 64 + y / 64) % 2 == 0 { 40 } else { 0 };
            out.push(((x * 255 / width.max(1)) + noise).min(255) as u8);
            out.push(((y * 255 / height.max(1)) + edge).min(255) as u8);
            out.push((((x + y) * 128 / (width + height).max(1)) + noise + edge).min(255) as u8);
        }
    }
    out
}

fn camera_photo_rgb(width: usize, height: usize) -> Vec<u8> {
    let mut rng = Rng(7);
    let mut out = Vec::with_capacity(width * height * 3);
    let (w, h) = (width.max(1) as f64, height.max(1) as f64);
    for y in 0..height {
        let fy = y as f64 / h;
        for x in 0..width {
            let fx = x as f64 / w;
            let shade = ((fx * 3.1).sin() * (fy * 2.3).cos() + 1.0) * 70.0;
            let texture = ((x as f64 * 0.37).sin() + (y as f64 * 0.29).cos()) * 9.0;
            let disc = (fx - 0.6).hypot(fy - 0.4) < 0.18;
            let edge = if disc { 60.0 } else { 0.0 };
            let noise = (rng.next_u64() % 9) as f64 - 4.0;
            let base = shade + texture + noise;
            out.push((base + edge + 40.0).clamp(0.0, 255.0) as u8);
            out.push((base * 0.8 + fy * 60.0 + 30.0).clamp(0.0, 255.0) as u8);
            out.push((base * 0.6 - edge + fx * 90.0 + 20.0).clamp(0.0, 255.0) as u8);
        }
    }
    out
}

fn main() -> std::io::Result<()> {
    let dir = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let dir = std::path::Path::new(&dir);
    let (lw, lh) = (1700usize, 2200usize);
    let mut ppm = format!("P6\n{lw} {lh}\n255\n").into_bytes();
    ppm.extend(rgb_image(lw, lh));
    std::fs::write(dir.join("letter.ppm"), ppm)?;

    let (w, h) = (2500usize, 3300usize);
    let rgb = camera_photo_rgb(w, h);
    let gray: Vec<u8> = rgb.chunks_exact(3).map(|p| p[1]).collect();
    let ours = |pixels: &[u8], format: PixelFormat, subsampling: ChromaSubsampling| {
        let options = EncodeOptions {
            quality: 85,
            subsampling,
            ..EncodeOptions::default()
        };
        pdfc_jpeg::encode(pixels, w as u32, h as u32, format, &options)
            .map_err(std::io::Error::other)
    };
    std::fs::write(
        dir.join("gray.jpg"),
        ours(&gray, PixelFormat::Gray8, ChromaSubsampling::Yuv444)?,
    )?;
    std::fs::write(
        dir.join("baseline-420.jpg"),
        ours(&rgb, PixelFormat::Rgb8, ChromaSubsampling::Yuv420)?,
    )?;
    let mut progressive = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut progressive, 85);
    encoder.set_sampling_factor(jpeg_encoder::SamplingFactor::R_4_2_0);
    encoder.set_progressive(true);
    encoder
        .encode(&rgb, w as u16, h as u16, jpeg_encoder::ColorType::Rgb)
        .map_err(std::io::Error::other)?;
    std::fs::write(dir.join("progressive-420.jpg"), progressive)?;
    println!(
        "wrote letter.ppm, gray.jpg, baseline-420.jpg, progressive-420.jpg to {}",
        dir.display()
    );
    Ok(())
}
