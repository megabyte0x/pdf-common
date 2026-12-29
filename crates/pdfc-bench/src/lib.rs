//! Shared, deterministic inputs for the head-to-head benchmarks.
//!
//! Every benchmark in `benches/` runs one pdf-common crate and the library it
//! replaces on the same bytes, so results are directly comparable. Inputs are
//! generated here rather than checked in, which keeps the repository small and
//! the fixtures reproducible.
//!
//! Run everything with `cargo bench -p pdfc-bench`, or one group with
//! `cargo bench -p pdfc-bench --bench pdf`.

#![allow(clippy::missing_panics_doc, clippy::expect_used, clippy::unwrap_used)]

/// The same operations written the usual way with lopdf: the baseline that
/// `pdfc-ops` is benchmarked and parity-tested against.
pub mod baseline;

/// Generated HTML inputs for the sanitizer benchmarks and parity tests.
pub mod html;

/// The std-only timing harness the benchmarks in `benches/` run on.
pub mod harness;

/// A blocking HTTP/1.1 client shared by the `http` benchmarks and parity tests.
pub mod http_client;
/// Synthetic photo-like and screenshot-like images for the PNG benchmarks.
pub mod png_images;
/// Scenes shared by the pdfc-raster benchmarks and parity tests.
pub mod raster;

/// The tagged report for the accessibility benchmark, by pdfc-build and by
/// krilla.
pub mod tagged;

/// Minimal safe FFI wrappers around system `HarfBuzz` and `HarfBuzz`-subset.
#[cfg(feature = "industry-refs")]
pub mod harfbuzz;
/// One web application on pdfc-http and on `hyper`.
pub mod http_fixture;
/// Rendered text pages, the Tesseract command-line reference and character
/// error rate, for the OCR benchmark and parity test.
pub mod ocr;
/// Decks for the pdfc-pptx benchmarks and parity tests, and the runner of
/// the pptxgenjs reference script.
pub mod pptx_decks;
/// Industry-standard `qpdf` 12.4.3 reference operations.
#[cfg(feature = "industry-refs")]
pub mod qpdf_ref;
/// Runtime version verification for linked C/C++ reference libraries.
#[cfg(feature = "industry-refs")]
pub mod ref_versions;
/// Safe wrappers around system `zlib` (`libz-sys`).
#[cfg(feature = "industry-refs")]
pub mod zlib;

/// Checks and prints runtime versions of linked C/C++ reference libraries when
/// the `industry-refs` feature is enabled, or prints a one-line notice that
/// industry targets are disabled and how to enable them.
#[allow(clippy::print_stdout)]
pub fn check_industry_refs() {
    #[cfg(feature = "industry-refs")]
    ref_versions::check_and_print();
    #[cfg(not(feature = "industry-refs"))]
    {
        static NOTICED: std::sync::Once = std::sync::Once::new();
        NOTICED.call_once(|| {
            println!(
                "note: industry C/C++ reference targets are off; rerun with --features industry-refs"
            );
        });
    }
}

use lopdf::content::{Content, Operation};
use lopdf::{Document, Object, Stream, dictionary};

/// A small, fast xorshift generator so fixtures are identical on every run.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    /// Creates a generator from a non-zero seed.
    #[must_use]
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    /// Returns the next pseudo-random 64-bit value.
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    /// Fills `out` with pseudo-random bytes.
    pub fn fill(&mut self, out: &mut [u8]) {
        for chunk in out.chunks_mut(8) {
            let bytes = self.next_u64().to_le_bytes();
            chunk.copy_from_slice(&bytes[..chunk.len()]);
        }
    }
}

/// Incompressible bytes.
#[must_use]
pub fn random_bytes(len: usize) -> Vec<u8> {
    let mut out = vec![0; len];
    Rng::new(0x5EED).fill(&mut out);
    out
}

/// Natural-language-like text with a realistic amount of repetition.
#[must_use]
pub fn text_bytes(len: usize) -> Vec<u8> {
    const WORDS: &[&str] = &[
        "the",
        "invoice",
        "total",
        "page",
        "document",
        "local",
        "private",
        "offline",
        "merge",
        "split",
        "compress",
        "signature",
        "amount",
        "customer",
        "address",
        "and",
        "of",
        "to",
        "with",
        "for",
        "is",
        "this",
        "PDF",
        "report",
        "quarter",
        "revenue",
        "2026",
    ];
    let mut rng = Rng::new(42);
    let mut out = Vec::with_capacity(len + 16);
    while out.len() < len {
        let word = WORDS[(rng.next_u64() % WORDS.len() as u64) as usize];
        out.extend_from_slice(word.as_bytes());
        out.push(if rng.next_u64().is_multiple_of(12) {
            b'\n'
        } else {
            b' '
        });
    }
    out.truncate(len);
    out
}

/// PDF page-content operators, the most common kind of Flate stream in PDFs.
#[must_use]
pub fn content_stream_bytes(len: usize) -> Vec<u8> {
    let mut rng = Rng::new(7);
    let mut out = Vec::with_capacity(len + 128);
    while out.len() < len {
        let x = rng.next_u64() % 500;
        let y = rng.next_u64() % 760;
        let size = 8 + rng.next_u64() % 10;
        out.extend_from_slice(
            format!(
                "q 1 0 0 1 {x} {y} cm BT /F1 {size} Tf 0 0 Td (Line {x} of the report) Tj ET Q\n"
            )
            .as_bytes(),
        );
    }
    out.truncate(len);
    out
}

/// An RGB image with gradients, edges and noise, resembling a rendered page or photo.
#[must_use]
pub fn rgb_image(width: usize, height: usize) -> Vec<u8> {
    let mut rng = Rng::new(99);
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

/// A photograph-like RGB image: smooth large-scale shading, some sharp
/// edges, fine texture and a little sensor noise, so that a JPEG of it has
/// the coefficient statistics of a camera picture at ordinary qualities.
#[must_use]
pub fn camera_photo_rgb(width: usize, height: usize) -> Vec<u8> {
    let mut rng = Rng::new(7);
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

/// A text-only PDF with `pages` pages, optionally saved with object and xref streams.
#[must_use]
pub fn text_pdf(pages: usize, modern: bool) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! { "F1" => font_id },
    });
    let mut kids = Vec::with_capacity(pages);
    for number in 0..pages {
        let mut operations = vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 11.into()]),
            Operation::new("Td", vec![72.into(), 760.into()]),
        ];
        for line in 0..45 {
            operations.push(Operation::new(
                "Tj",
                vec![Object::string_literal(format!(
                    "Page {} line {line}: offline PDF tools keep every byte on the device.",
                    number + 1
                ))],
            ));
            operations.push(Operation::new("Td", vec![0.into(), (-15).into()]));
        }
        operations.push(Operation::new("ET", vec![]));
        let content = Content { operations }.encode().expect("encode content");
        let mut stream = Stream::new(dictionary! {}, content);
        stream.compress().expect("compress content");
        let content_id = doc.add_object(stream);
        kids.push(Object::Reference(doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
        })));
    }
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => pages as i64,
            "Resources" => resources_id,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        }),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    let mut out = Vec::new();
    if modern {
        doc.save_modern(&mut out).expect("save modern");
    } else {
        doc.save_to(&mut out).expect("save");
    }
    out
}

/// A one-page PDF holding a raw (uncompressed) RGB image of `width` x `height` pixels.
#[must_use]
pub fn image_pdf(width: usize, height: usize) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let image_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image",
            "Width" => width as i64, "Height" => height as i64,
            "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8,
        },
        rgb_image(width, height),
    ));
    let content = b"q 595 0 0 842 0 0 cm /Im0 Do Q".to_vec();
    let content_id = doc.add_object(Stream::new(dictionary! {}, content));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages_id, "Contents" => content_id,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => image_id } },
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        }),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    let mut out = Vec::new();
    doc.save_to(&mut out).expect("save");
    out
}

/// Smoothly interpolated value noise in `0.0..1.0`, with lattice spacing
/// `cell` pixels: a cheap stand-in for natural texture.
fn value_noise(seed: u64, cell: usize, width: usize, height: usize) -> Vec<f32> {
    let gw = width / cell + 2;
    let gh = height / cell + 2;
    let mut rng = Rng::new(seed);
    let lattice: Vec<f32> = (0..gw * gh)
        .map(|_| (rng.next_u64() % 1024) as f32 / 1024.0)
        .collect();
    let mut out = Vec::with_capacity(width * height);
    for y in 0..height {
        let gy = y / cell;
        let fy = (y % cell) as f32 / cell as f32;
        let sy = fy * fy * (3.0 - 2.0 * fy);
        for x in 0..width {
            let gx = x / cell;
            let fx = (x % cell) as f32 / cell as f32;
            let sx = fx * fx * (3.0 - 2.0 * fx);
            let at = |i: usize, j: usize| lattice[j * gw + i];
            let top = at(gx, gy) * (1.0 - sx) + at(gx + 1, gy) * sx;
            let bottom = at(gx, gy + 1) * (1.0 - sx) + at(gx + 1, gy + 1) * sx;
            out.push(top * (1.0 - sy) + bottom * sy);
        }
    }
    out
}

/// A photo-like RGB image: smooth colour fields, shaded discs, textures
/// at two scales and a little sensor noise.
#[must_use]
pub fn photo_rgb(width: usize, height: usize) -> Vec<u8> {
    let coarse = value_noise(11, 96, width, height);
    let medium = value_noise(23, 17, width, height);
    let fine = value_noise(37, 4, width, height);
    let mut rng = Rng::new(0xF070);
    let discs: Vec<(f32, f32, f32, [f32; 3])> = (0..12)
        .map(|_| {
            let cx = (rng.next_u64() % width.max(1) as u64) as f32;
            let cy = (rng.next_u64() % height.max(1) as u64) as f32;
            let r = 20.0 + (rng.next_u64() % (width.max(40) as u64 / 6)) as f32;
            let c = [
                (rng.next_u64() % 256) as f32,
                (rng.next_u64() % 256) as f32,
                (rng.next_u64() % 256) as f32,
            ];
            (cx, cy, r, c)
        })
        .collect();
    let mut out = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        for x in 0..width {
            let i = y * width + x;
            let (fx, fy) = (x as f32, y as f32);
            let mut c = [
                60.0 + 150.0 * coarse[i] + 30.0 * (fx / 180.0).sin(),
                70.0 + 120.0 * coarse[i] * 0.8 + 40.0 * (fy / 140.0).cos(),
                90.0 + 100.0 * (1.0 - coarse[i]) + 20.0 * ((fx + fy) / 220.0).sin(),
            ];
            for &(cx, cy, r, col) in &discs {
                let d2 = (fx - cx) * (fx - cx) + (fy - cy) * (fy - cy);
                if d2 < r * r {
                    let shade = 1.0 - 0.5 * (d2 / (r * r));
                    for k in 0..3 {
                        c[k] = col[k] * shade + c[k] * 0.15;
                    }
                }
            }
            let tex = 28.0 * (medium[i] - 0.5) + 14.0 * (fine[i] - 0.5);
            for v in c {
                let noise = (rng.next_u64() % 7) as f32 - 3.0;
                out.push((v + tex + noise).clamp(0.0, 255.0) as u8);
            }
        }
    }
    out
}

/// A screenshot-like RGB image: flat panels, borders, buttons, many lines
/// of small high-contrast glyphs and an embedded photo.
#[must_use]
pub fn screenshot_rgb(width: usize, height: usize) -> Vec<u8> {
    let mut out = vec![0u8; width * height * 3];
    let fill = |out: &mut Vec<u8>, x0: usize, y0: usize, w: usize, h: usize, c: [u8; 3]| {
        for y in y0.min(height)..(y0 + h).min(height) {
            for x in x0.min(width)..(x0 + w).min(width) {
                out[(y * width + x) * 3..(y * width + x) * 3 + 3].copy_from_slice(&c);
            }
        }
    };
    fill(&mut out, 0, 0, width, height, [246, 247, 249]);
    fill(&mut out, 0, 0, width, 56, [36, 41, 47]);
    fill(&mut out, 0, 56, 240.min(width), height, [232, 234, 237]);
    let mut rng = Rng::new(0x5C2E);
    // Panels with borders.
    let mut y = 80;
    while y + 120 < height {
        let x = 270;
        let w = width.saturating_sub(x + 30);
        fill(&mut out, x, y, w, 1, [208, 215, 222]);
        fill(&mut out, x, y + 110, w, 1, [208, 215, 222]);
        fill(&mut out, x, y, 1, 110, [208, 215, 222]);
        fill(
            &mut out,
            x + w.saturating_sub(1),
            y,
            1,
            110,
            [208, 215, 222],
        );
        fill(&mut out, x + 12, y + 80, 90, 22, [31, 136, 61]);
        y += 140;
    }
    // Glyph rows: 6x9 cells with random 5x7 bitmaps.
    let glyphs: Vec<u64> = (0..64).map(|_| rng.next_u64()).collect();
    let mut ty = 70;
    while ty + 9 < height {
        let left = if ty % 140 < 70 { 20 } else { 285 };
        let line_len = 20 + (rng.next_u64() % 120) as usize;
        for k in 0..line_len {
            let gx = left + k * 7;
            if gx + 6 >= width {
                break;
            }
            if rng.next_u64().is_multiple_of(6) {
                continue; // space
            }
            let bits = glyphs[(rng.next_u64() % 64) as usize];
            let color = if ty < 56 {
                [240, 240, 240]
            } else {
                [36, 41, 47]
            };
            for gy in 0..7 {
                for gxx in 0..5 {
                    if (bits >> (gy * 5 + gxx)) & 1 == 1 {
                        let p = ((ty + gy) * width + gx + gxx) * 3;
                        out[p..p + 3].copy_from_slice(&color);
                    }
                }
            }
        }
        ty += 14;
    }
    // An embedded photo.
    let (pw, ph) = ((width / 4).max(1), (height / 5).max(1));
    let photo = photo_rgb(pw, ph);
    let (px, py) = (
        width.saturating_sub(pw + 40),
        height.saturating_sub(ph + 40),
    );
    for y in 0..ph {
        for x in 0..pw {
            let d = ((py + y) * width + px + x) * 3;
            let s = (y * pw + x) * 3;
            if d + 3 <= out.len() {
                out[d..d + 3].copy_from_slice(&photo[s..s + 3]);
            }
        }
    }
    out
}

/// Adds an alpha channel to RGB pixels: opaque in the middle, fading to
/// fully transparent corners, with a hard-edged transparent hole.
#[must_use]
pub fn with_alpha(rgb: &[u8], width: usize, height: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(width * height * 4);
    let (cx, cy) = (width as f32 / 2.0, height as f32 / 2.0);
    let rmax = (cx * cx + cy * cy).sqrt();
    for (i, p) in rgb.as_chunks::<3>().0.iter().enumerate() {
        let (x, y) = ((i % width) as f32, (i / width) as f32);
        let d = ((x - cx) * (x - cx) + (y - cy) * (y - cy)).sqrt() / rmax;
        let mut a = ((1.15 - d * 1.3) * 255.0).clamp(0.0, 255.0) as u8;
        if (x - cx * 0.6).abs() < width as f32 / 12.0 && (y - cy * 0.6).abs() < height as f32 / 12.0
        {
            a = 0;
        }
        out.extend_from_slice(&[p[0], p[1], p[2], a]);
    }
    out
}
