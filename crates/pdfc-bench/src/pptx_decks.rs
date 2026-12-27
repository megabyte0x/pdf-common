//! The decks pdfc-pptx is benchmarked and parity-tested on, built with
//! pdfc-pptx here and with pptxgenjs by `benches/support/pptxgenjs_bench.js`
//! (the two definitions must stay in step), plus helpers to run that
//! script.
//!
//! The reference needs `node` on the `PATH` and the `pptxgenjs` package
//! (3.12.0). Its directory is taken from `PPTXGENJS_DIR`, or found as
//! `node-ref/pptx/node_modules/pptxgenjs` in any ancestor of this crate.
//! When either is missing the comparisons are skipped.

use std::path::{Path, PathBuf};
use std::process::Command;

use pdfc_pptx::{
    Anchor, ArrowHead, AutoPage, Border, Bullet, Cell, Color, Fill, Image, ImageData, Length,
    LineStyle, Paragraph, ParagraphStyled, Presentation, Rect, Run, RunStyle, Shape, ShapeType,
    Slide, SlideNumber, SlideSize, Styled, Table, TextBody,
};

/// The benchmark decks.
pub const DECKS: [&str; 3] = ["text", "media", "table"];

/// The PNG used by the media deck: 256 × 256 RGBA.
#[must_use]
pub fn bench_png() -> Vec<u8> {
    let (w, h) = (256u32, 256u32);
    let mut raw = Vec::with_capacity((w * h * 4 + h) as usize);
    for y in 0..h {
        raw.push(0);
        for x in 0..w {
            raw.extend_from_slice(&[(x * 3 % 256) as u8, (y * 3 % 256) as u8, 128, 255]);
        }
    }
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8; 4], data: &[u8]| {
        png.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = png.len();
        png.extend_from_slice(kind);
        png.extend_from_slice(data);
        let crc = pdfc_flate::crc32(&png[start..]);
        png.extend_from_slice(&crc.to_be_bytes());
    };
    let mut ihdr = w.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &pdfc_flate::zlib_compress(&raw, 6));
    chunk(b"IEND", &[]);
    png
}

/// The JPEG used by the media deck: 320 × 240.
#[must_use]
pub fn bench_jpeg() -> Vec<u8> {
    let pixels = crate::rgb_image(320, 240);
    pdfc_jpeg::encode(
        &pixels,
        320,
        240,
        pdfc_jpeg::PixelFormat::Rgb8,
        &pdfc_jpeg::EncodeOptions::default(),
    )
    .expect("encode JPEG")
}

/// Images shared by every build of the media deck.
#[derive(Clone, Debug)]
pub struct Assets {
    /// PNG.
    pub png: ImageData,
    /// JPEG.
    pub jpeg: ImageData,
}

impl Assets {
    /// Generates the images.
    #[must_use]
    pub fn new() -> Self {
        Self {
            png: ImageData::new(bench_png()).expect("png"),
            jpeg: ImageData::new(bench_jpeg()).expect("jpeg"),
        }
    }

    /// Writes `image.png` and `image.jpg` for the Node script.
    ///
    /// # Errors
    ///
    /// Any error writing the files.
    pub fn write_to(dir: &Path) -> std::io::Result<()> {
        std::fs::write(dir.join("image.png"), bench_png())?;
        std::fs::write(dir.join("image.jpg"), bench_jpeg())
    }
}

impl Default for Assets {
    fn default() -> Self {
        Self::new()
    }
}

fn new_presentation() -> Presentation {
    let mut pres = Presentation::with_size(SlideSize::WIDE_16X9);
    pres.metadata.title = Some("Benchmark deck".into());
    pres.metadata.author = Some("pdf-common".into());
    pres
}

/// 50 slides of formatted text with bullets, notes and slide numbers.
#[must_use]
pub fn text_deck() -> Presentation {
    let mut pres = new_presentation();
    for i in 0..50 {
        let mut s = Slide::new();
        let title = TextBody::plain(&format!("Slide {}: Quarterly update", i + 1))
            .font_size(32.0)
            .bold()
            .color(Color::from_u32(0x20_3864))
            .font_face("Arial")
            .anchor(Anchor::Middle);
        s.add_text(Rect::inches(0.5, 0.3, 9.0, 0.8), title);
        let mut body = TextBody::new().font_size(18.0).anchor(Anchor::Top);
        for k in 0..5 {
            body = body.paragraph(
                Paragraph::new()
                    .bullet(Bullet::dot())
                    .run(Run::new(format!("Point {}: ", k + 1)).bold())
                    .run(
                        Run::new(format!(
                            "revenue grew {}% in region {k}",
                            (i * 7 + k * 3) % 40
                        ))
                        .color(Color::from_u32(0x40_4040)),
                    )
                    .run(Run::new(" (note)").italic()),
            );
        }
        s.add_text(Rect::inches(0.5, 1.3, 9.0, 3.5), body);
        let footer = TextBody::plain("Confidential \u{2014} internal use")
            .font_size(10.0)
            .color(Color::from_u32(0x80_8080))
            .anchor(Anchor::Middle);
        s.add_text(Rect::inches(0.5, 5.0, 6.0, 0.4), footer);
        s.set_notes(format!("Speaker notes for slide {}", i + 1));
        s.slide_number = Some(SlideNumber {
            rect: Rect::inches(9.0, 5.1, 0.8, 0.3),
            style: RunStyle::default().font_size(10.0),
            align: None,
        });
        pres.add_slide(s).expect("add slide");
    }
    pres
}

const SHAPES: [ShapeType; 6] = [
    ShapeType::Rect,
    ShapeType::Ellipse,
    ShapeType::RoundRect,
    ShapeType::Triangle,
    ShapeType::RightArrow,
    ShapeType::Star5,
];
const FILLS: [u32; 6] = [
    0x44_72C4, 0xED_7D31, 0xA5_A5A5, 0xFF_C000, 0x5B_9BD5, 0x70_AD47,
];

/// 20 slides, each with a PNG, a JPEG, six filled shapes with text, an
/// arrow and a caption.
#[must_use]
pub fn media_deck(assets: &Assets) -> Presentation {
    let mut pres = new_presentation();
    for i in 0..20 {
        let mut s = Slide::new();
        s.add_image(Image::new(
            assets.png.clone(),
            Rect::inches(0.4, 0.4, 3.0, 3.0),
        ));
        s.add_image(Image::new(
            assets.jpeg.clone(),
            Rect::inches(3.6, 0.4, 3.0, 2.25),
        ));
        for j in 0..6 {
            let shape = Shape::new(
                SHAPES[j],
                Rect::inches(0.4 + j as f64 * 1.55, 3.8, 1.4, 1.2),
            )
            .fill(Fill::solid(Color::from_u32(FILLS[j])))
            .outline(LineStyle::new(Color::from_u32(0x33_3333), 1.0))
            .rotate(j as f64 * 10.0)
            .text(TextBody::plain(&format!("S{}", j + 1)).anchor(Anchor::Middle))
            .font_size(12.0)
            .color(Color::WHITE)
            .align(pdfc_pptx::Align::Center);
            s.add_shape(shape);
        }
        let arrow =
            LineStyle::new(Color::from_u32(0xFF_0000), 2.0).arrows(None, Some(ArrowHead::Triangle));
        s.add_shape(Shape::line(Rect::inches(6.8, 0.5, 2.8, 0.0), arrow));
        s.add_text(
            Rect::inches(6.8, 1.0, 2.8, 2.0),
            TextBody::plain(&format!("Figure {}", i + 1)).font_size(14.0),
        );
        pres.add_slide(s).expect("add slide");
    }
    pres
}

/// One slide with a 500-row table that pages onto continuation slides,
/// repeating its header row.
#[must_use]
pub fn table_deck() -> Presentation {
    let mut pres = new_presentation();
    let mut s = Slide::new();
    s.add_text(
        Rect::inches(0.5, 0.2, 9.0, 0.5),
        TextBody::plain("Inventory").font_size(24.0).bold(),
    );
    let head = |t: &str| {
        Cell::new(t)
            .bold()
            .fill(Fill::solid(Color::from_u32(0x20_3864)))
            .color(Color::WHITE)
    };
    let mut rows = vec![vec![
        head("#"),
        head("Product"),
        head("Category"),
        head("Stock"),
        head("Margin"),
    ]];
    for r in 0..500u32 {
        rows.push(vec![
            Cell::new(r.to_string()),
            Cell::new(format!("Product {r}")),
            Cell::new(format!("Category {}", r % 7)),
            Cell::new(format!("{}", r * 37 % 1000)),
            Cell::new(format!("{}%", r * 13 % 100)),
        ]);
    }
    let widths = [1.0, 3.0, 2.0, 1.5, 1.5].map(Length::inches).to_vec();
    let mut table = Table::new(Rect::inches(0.5, 0.9, 9.0, 4.0), rows)
        .col_widths(widths)
        .row_heights(vec![Length::inches(0.25)])
        .border(Border::new(Color::from_u32(0x99_9999), 1.0))
        .font_size(10.0)
        .auto_page(AutoPage {
            repeat_header_rows: 1,
            bottom_margin: Length::inches(0.45),
            continuation_y: Some(Length::inches(0.9)),
        });
    table.margins_pt = Some([3.6; 4]);
    s.add_table(table);
    pres.add_slide(s).expect("add slide");
    pres
}

/// Builds deck `name` (one of [`DECKS`]) with pdfc-pptx; `None` for an
/// unknown name.
#[must_use]
pub fn build(name: &str, assets: &Assets) -> Option<Presentation> {
    match name {
        "text" => Some(text_deck()),
        "media" => Some(media_deck(assets)),
        "table" => Some(table_deck()),
        _ => None,
    }
}

/// The pptxgenjs module directory, if installed.
#[must_use]
pub fn pptxgenjs_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("PPTXGENJS_DIR") {
        let dir = PathBuf::from(dir);
        return dir.join("package.json").is_file().then_some(dir);
    }
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let local = here.join("node_modules/pptxgenjs");
    if local.join("package.json").is_file() {
        return Some(local);
    }
    here.ancestors()
        .map(|a| a.join("node-ref/pptx/node_modules/pptxgenjs"))
        .find(|d| d.join("package.json").is_file())
}

/// Whether `node` runs.
#[must_use]
pub fn node_available() -> bool {
    Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Path of the Node benchmark script.
#[must_use]
pub fn script_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("benches/support/pptxgenjs_bench.js")
}

/// Runs the Node script: builds `deck` once (written to `out` if given),
/// then `iterations` more times, and returns its milliseconds per deck.
/// `None` when node or pptxgenjs is missing or the script fails.
#[must_use]
pub fn run_pptxgenjs(
    deck: &str,
    iterations: u32,
    assets_dir: &Path,
    out: Option<&Path>,
) -> Option<f64> {
    let module = pptxgenjs_dir()?;
    if !node_available() {
        return None;
    }
    let mut cmd = Command::new("node");
    cmd.arg(script_path())
        .arg(&module)
        .arg(assets_dir)
        .arg(deck)
        .arg(iterations.to_string());
    if let Some(out) = out {
        cmd.arg(out);
    }
    let output = cmd.output().ok()?;
    if !output.status.success() {
        eprintln!(
            "pptxgenjs script failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .find_map(|l| l.strip_prefix("ms_per_deck "))
        .and_then(|v| v.trim().parse().ok())
}

/// A fresh, empty scratch directory under the system temp directory.
#[must_use]
pub fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfc-pptx-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}
