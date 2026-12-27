//! OCR fixtures: pages of text rendered with a system font, the
//! Tesseract command-line tool as the reference, and character error rate.
//!
//! Nothing here is checked in: fonts are read from `/usr/share/fonts` (or
//! from `PDFC_BENCH_FONT_DIR`, laid out the same way: `truetype/dejavu/...`) and
//! the model is found through `PDFC_OCR_MODEL` or the usual install paths.
//! Every helper returns `None` when what it needs is missing, so benches and
//! tests can skip cleanly.

use std::path::{Path, PathBuf};
use std::process::Command;

use ab_glyph::{Font, FontVec, PxScale, ScaleFont, point};

use crate::Rng;

/// System fonts used for rendering, by short name.
pub const FONTS: [(&str, &str); 3] = [
    ("sans", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"),
    (
        "serif",
        "/usr/share/fonts/truetype/liberation/LiberationSerif-Regular.ttf",
    ),
    (
        "mono",
        "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
    ),
];

const WORDS: &[&str] = &[
    "the",
    "quick",
    "brown",
    "fox",
    "jumps",
    "over",
    "lazy",
    "dog",
    "while",
    "invoice",
    "totals",
    "of",
    "$1,234.56",
    "were",
    "paid",
    "on",
    "2024-03-15",
    "by",
    "customer",
    "number",
    "4471",
    "according",
    "to",
    "section",
    "12(b)",
    "agreement",
    "which",
    "states",
    "that",
    "all",
    "amounts",
    "are",
    "due",
    "within",
    "thirty",
    "days",
    "and",
    "late",
    "fees",
    "apply",
    "at",
    "1.5%",
    "per",
    "month",
    "offline",
    "processing",
    "keeps",
    "private",
    "documents",
    "local",
    "merge",
    "split",
    "compress",
    "sign",
    "pages",
    "without",
    "uploading",
    "anything",
    "server",
];

/// How to render a test page.
#[derive(Clone, Debug)]
pub struct PageSpec {
    /// Index into [`FONTS`].
    pub font: usize,
    /// Font size in pixels (the em height).
    pub size_px: f32,
    /// Number of text lines.
    pub lines: usize,
    /// Standard deviation of the added noise, in gray levels (0 for none).
    pub noise: f32,
    /// Rotation of the whole page about its centre, in degrees.
    pub angle_deg: f32,
    /// Page width in pixels.
    pub width: u32,
    /// Seed for the words and the noise.
    pub seed: u64,
}

/// A rendered page: 8-bit gray pixels and the text drawn on it, one line of
/// text per drawn line.
#[derive(Clone, Debug)]
pub struct RenderedPage {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Row-major gray pixels, 0 = black.
    pub pixels: Vec<u8>,
    /// The ground truth.
    pub text: String,
}

/// Loads font `index` of [`FONTS`], or `None` when it is not installed.
#[must_use]
pub fn load_font(index: usize) -> Option<FontVec> {
    let system = Path::new(FONTS.get(index)?.1);
    let path = match std::env::var_os("PDFC_BENCH_FONT_DIR") {
        Some(dir) => PathBuf::from(dir).join(system.strip_prefix("/usr/share/fonts").ok()?),
        None => system.to_path_buf(),
    };
    let bytes = std::fs::read(path).ok()?;
    FontVec::try_from_vec(bytes).ok()
}

/// Renders a page of pseudo-random words, or `None` when the font is missing.
#[must_use]
pub fn render_page(spec: &PageSpec) -> Option<RenderedPage> {
    let font = load_font(spec.font)?;
    let scaled = font.as_scaled(PxScale::from(spec.size_px));
    let margin = 100.0f32;
    let usable = spec.width as f32 - 2.0 * margin;
    let line_pitch = (spec.size_px * 1.45).ceil();
    let height = (2.0 * margin + line_pitch * spec.lines as f32) as u32;
    let mut coverage = vec![0f32; spec.width as usize * height as usize];
    let mut rng = Rng::new(spec.seed.wrapping_mul(2_654_435_761).wrapping_add(1));
    let mut lines = Vec::with_capacity(spec.lines);
    for row in 0..spec.lines {
        let text = line_text(&mut rng, |s| text_width(&scaled, s), usable);
        let baseline = margin + line_pitch * row as f32 + scaled.ascent();
        draw_text(&scaled, &text, margin, baseline, spec.width, &mut coverage);
        lines.push(text);
    }
    let mut pixels: Vec<u8> = coverage
        .iter()
        .map(|c| (255.0 * (1.0 - c.min(1.0))).round() as u8)
        .collect();
    if spec.angle_deg != 0.0 {
        pixels = rotate(&pixels, spec.width, height, spec.angle_deg);
    }
    if spec.noise > 0.0 {
        add_noise(&mut pixels, spec.noise, &mut rng);
    }
    Some(RenderedPage {
        width: spec.width,
        height,
        pixels,
        text: lines.join("\n"),
    })
}

fn line_text(rng: &mut Rng, width_of: impl Fn(&str) -> f32, usable: f32) -> String {
    let mut text = String::new();
    loop {
        let word = WORDS[(rng.next_u64() % WORDS.len() as u64) as usize];
        let word = if rng.next_u64().is_multiple_of(7) {
            let mut chars = word.chars();
            chars
                .next()
                .map(|c| c.to_uppercase().chain(chars).collect())
                .unwrap_or_default()
        } else {
            word.to_owned()
        };
        let candidate = if text.is_empty() {
            word
        } else {
            format!("{text} {word}")
        };
        if width_of(&candidate) > usable {
            return text;
        }
        text = candidate;
    }
}

fn text_width<F: Font>(font: &ab_glyph::PxScaleFont<&F>, text: &str) -> f32 {
    let mut x = 0.0;
    let mut previous = None;
    for c in text.chars() {
        let id = font.glyph_id(c);
        if let Some(p) = previous {
            x += font.kern(p, id);
        }
        x += font.h_advance(id);
        previous = Some(id);
    }
    x
}

fn draw_text<F: Font>(
    font: &ab_glyph::PxScaleFont<&F>,
    text: &str,
    left: f32,
    baseline: f32,
    width: u32,
    coverage: &mut [f32],
) {
    let height = coverage.len() / width as usize;
    let mut x = left;
    let mut previous = None;
    for c in text.chars() {
        let id = font.glyph_id(c);
        if let Some(p) = previous {
            x += font.kern(p, id);
        }
        let glyph = id.with_scale_and_position(font.scale(), point(x, baseline));
        if let Some(outline) = font.outline_glyph(glyph) {
            let bounds = outline.px_bounds();
            outline.draw(|gx, gy, c| {
                let px = bounds.min.x as i64 + i64::from(gx);
                let py = bounds.min.y as i64 + i64::from(gy);
                if px >= 0 && py >= 0 && (px as usize) < width as usize && (py as usize) < height {
                    let at = py as usize * width as usize + px as usize;
                    coverage[at] = (coverage[at] + c).min(1.0);
                }
            });
        }
        x += font.h_advance(id);
        previous = Some(id);
    }
}

/// Rotates about the centre with bilinear sampling and white fill.
fn rotate(pixels: &[u8], width: u32, height: u32, angle_deg: f32) -> Vec<u8> {
    let (sin, cos) = angle_deg.to_radians().sin_cos();
    let (cx, cy) = (width as f32 / 2.0, height as f32 / 2.0);
    let sample = |x: f32, y: f32| -> f32 {
        if x < 0.0 || y < 0.0 || x >= (width - 1) as f32 || y >= (height - 1) as f32 {
            return 255.0;
        }
        let (x0, y0) = (x.floor() as usize, y.floor() as usize);
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let at = |xx: usize, yy: usize| f32::from(pixels[yy * width as usize + xx]);
        let top = at(x0, y0) * (1.0 - fx) + at(x0 + 1, y0) * fx;
        let bottom = at(x0, y0 + 1) * (1.0 - fx) + at(x0 + 1, y0 + 1) * fx;
        top * (1.0 - fy) + bottom * fy
    };
    let mut out = vec![255u8; pixels.len()];
    for y in 0..height {
        for x in 0..width {
            let (dx, dy) = (x as f32 - cx, y as f32 - cy);
            // Inverse mapping: rotate the destination point back.
            let sx = cx + dx * cos - dy * sin;
            let sy = cy + dx * sin + dy * cos;
            out[(y * width + x) as usize] = sample(sx, sy).round() as u8;
        }
    }
    out
}

/// Adds roughly Gaussian noise (sum of uniforms) and rare salt and pepper.
fn add_noise(pixels: &mut [u8], sigma: f32, rng: &mut Rng) {
    let mut uniform = || (rng.next_u64() >> 40) as f32 / (1u64 << 24) as f32;
    for p in pixels.iter_mut() {
        let gauss = (0..4).map(|_| uniform()).sum::<f32>() - 2.0;
        // The sum of four uniforms has variance 1/3.
        let value = f32::from(*p) + gauss * sigma * 3f32.sqrt();
        let speck = uniform();
        *p = if speck < 0.0005 {
            0
        } else if speck > 0.9995 {
            255
        } else {
            value.round().clamp(0.0, 255.0) as u8
        };
    }
}

/// Binary PGM (P5) bytes from raw dimensions and row-major grayscale pixels.
#[must_use]
pub fn pgm_raw(width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
    let mut out = format!("P5\n{width} {height}\n255\n").into_bytes();
    out.extend_from_slice(pixels);
    out
}

/// Binary PGM (P5) bytes of a page, which both engines read.
#[must_use]
pub fn pgm(page: &RenderedPage) -> Vec<u8> {
    pgm_raw(page.width, page.height, &page.pixels)
}

/// The model file: `PDFC_OCR_MODEL`, else `eng.traineddata` under
/// `TESSDATA_PREFIX` or the usual install paths.
#[must_use]
pub fn model_path() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("PDFC_OCR_MODEL") {
        return Some(PathBuf::from(path)).filter(|p| p.is_file());
    }
    let mut candidates = Vec::new();
    if let Ok(prefix) = std::env::var("TESSDATA_PREFIX") {
        candidates.push(PathBuf::from(prefix).join("eng.traineddata"));
    }
    for version in ["5", "4.00"] {
        candidates.push(PathBuf::from(format!(
            "/usr/share/tesseract-ocr/{version}/tessdata/eng.traineddata"
        )));
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Whether the `tesseract` command runs.
#[must_use]
pub fn tesseract_available() -> bool {
    Command::new("tesseract")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Runs `tesseract <input> - --psm 3` on one thread with the given model
/// and returns its text, or `None` when it fails. `input` may be an image
/// or a text file listing images (one process then reads every page).
#[must_use]
pub fn run_tesseract(input: &Path, model: &Path) -> Option<String> {
    run_tesseract_psm(input, model, "3")
}

/// Whether `osd.traineddata` sits beside the given model file so
/// `tesseract --psm 1` (orientation and script detection) can run.
#[must_use]
pub fn tesseract_osd_available(model: &Path) -> bool {
    model
        .parent()
        .is_some_and(|dir| dir.join("osd.traineddata").is_file())
}

/// Runs `tesseract <input> - --psm 1` (automatic page segmentation with
/// orientation and script detection) on one thread with the given model.
/// Returns `None` when `osd.traineddata` is missing beside `model`.
#[must_use]
pub fn run_tesseract_osd(input: &Path, model: &Path) -> Option<String> {
    if !tesseract_osd_available(model) {
        return None;
    }
    run_tesseract_psm(input, model, "1")
}

fn run_tesseract_psm(input: &Path, model: &Path, psm: &str) -> Option<String> {
    let tessdata = model.parent()?;
    let language = model.file_stem()?.to_str()?;
    let output = Command::new("tesseract")
        .arg(input)
        .arg("-")
        .args(["--psm", psm, "--oem", "1", "-l", language, "--tessdata-dir"])
        .arg(tessdata)
        .env("OMP_THREAD_LIMIT", "1")
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Whitespace-normalized text: words joined by single spaces.
#[must_use]
pub fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Character error rate: the edit distance between the normalized texts
/// divided by the length of the normalized truth.
#[must_use]
pub fn character_error_rate(output: &str, truth: &str) -> f64 {
    let out: Vec<char> = normalize(output).chars().collect();
    let truth: Vec<char> = normalize(truth).chars().collect();
    let mut previous: Vec<usize> = (0..=truth.len()).collect();
    let mut current = vec![0; truth.len() + 1];
    for (i, &a) in out.iter().enumerate() {
        current[0] = i + 1;
        for (j, &b) in truth.iter().enumerate() {
            let substitution = previous[j] + usize::from(a != b);
            current[j + 1] = substitution.min(previous[j + 1] + 1).min(current[j] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[truth.len()] as f64 / truth.len().max(1) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tesseract_osd_available_checks_sibling_osd_traineddata() {
        assert!(!tesseract_osd_available(Path::new("")));

        let dir = std::env::temp_dir().join(format!("pdfc-bench-osd-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let model = dir.join("eng.traineddata");
        std::fs::write(&model, b"").expect("write dummy model");

        assert!(!tesseract_osd_available(&model));
        assert!(run_tesseract_osd(&model, &model).is_none());

        let osd = dir.join("osd.traineddata");
        std::fs::write(&osd, b"").expect("write dummy osd");
        assert!(tesseract_osd_available(&model));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
