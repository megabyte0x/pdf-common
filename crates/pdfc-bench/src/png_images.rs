//! Synthetic images for the PNG benchmarks and parity tests.

use crate::Rng;

/// A photo-like image: smooth colour fields with fine noise, which PNG
/// filters predict well but not perfectly. `channels` is 1 to 4; the
/// fourth channel is a soft alpha ramp.
#[must_use]
pub fn photo_pixels(width: usize, height: usize, channels: usize) -> Vec<u8> {
    assert!((1..=4).contains(&channels));
    let mut rng = Rng::new(0xF070);
    let mut out = Vec::with_capacity(width * height * channels);
    let (w, h) = (width.max(1) as f32, height.max(1) as f32);
    for y in 0..height {
        let fy = y as f32 / h;
        for x in 0..width {
            let fx = x as f32 / w;
            let base = [
                0.5 + 0.35 * (fx * 7.0 + fy * 3.0).sin() + 0.15 * (fy * 21.0).cos(),
                0.5 + 0.30 * (fx * 4.0 - fy * 9.0).cos() + 0.1 * (fx * 33.0).sin(),
                0.45 + 0.4 * (fx * fy * 12.0).sin(),
                0.6 + 0.4 * (fx * 2.0 + fy).sin(),
            ];
            let noise = rng.next_u64();
            for (c, value) in base.iter().enumerate().take(channels) {
                let jitter = ((noise >> (c * 8)) & 7) as f32 - 3.5;
                let v = value * 255.0 + jitter;
                out.push(v.clamp(0.0, 255.0) as u8);
            }
        }
    }
    out
}

/// A screenshot-like image: flat backgrounds, panels, rules and lines of
/// anti-aliased "text", with few distinct colours. `channels` is 3 or 4.
#[must_use]
pub fn screenshot_pixels(width: usize, height: usize, channels: usize) -> Vec<u8> {
    assert!(channels == 3 || channels == 4);
    let mut rng = Rng::new(0x5C2E);
    let palette: [[u8; 3]; 6] = [
        [255, 255, 255],
        [240, 242, 245],
        [33, 37, 41],
        [13, 110, 253],
        [108, 117, 125],
        [220, 53, 69],
    ];
    let mut glyphs = [[0u8; 8]; 64];
    for glyph in &mut glyphs {
        for row in glyph.iter_mut() {
            *row = rng.next_u64() as u8;
        }
    }
    let mut out = vec![0u8; width * height * channels];
    for y in 0..height {
        for x in 0..width {
            let sidebar = x < width / 6;
            let toolbar = y < 48;
            let background = if toolbar {
                palette[3]
            } else if sidebar {
                palette[1]
            } else {
                palette[0]
            };
            let mut color = background;
            let line = (y % 24) / 2;
            let in_text = !toolbar && y % 24 < 16 && (x / 7) % 17 != 0 && line < 8;
            if in_text && (x * 7 + y * 3) % (width / 2 + 13) < width / 3 {
                let glyph = &glyphs[(x / 8 + (y / 24) * 31) % 64];
                if glyph[line] >> (x % 8) & 1 == 1 {
                    color = if sidebar { palette[4] } else { palette[2] };
                } else if x % 8 > 0 && glyph[line] >> (x % 8 - 1) & 1 == 1 {
                    color = [
                        color[0].midpoint(background[0]),
                        palette[2][1].midpoint(background[1]),
                        palette[2][2].midpoint(background[2]),
                    ];
                }
            }
            if y % 200 == 199 || (x == width / 6 && !toolbar) {
                color = palette[4];
            }
            if (300..340).contains(&(y % 400)) && (width / 3..width / 3 + 120).contains(&x) {
                color = palette[5];
            }
            let at = (y * width + x) * channels;
            out[at..at + 3].copy_from_slice(&color);
            if channels == 4 {
                out[at + 3] = if toolbar { 230 } else { 255 };
            }
        }
    }
    out
}
