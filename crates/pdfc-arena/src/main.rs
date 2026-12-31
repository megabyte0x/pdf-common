//! PDF Arena adapter: `pdfc-arena FILE SIDE PREFIX PAGE...` draws each page
//! with its longest side at `SIDE` pixels, writes `PREFIX_pN.ppm` and tells
//! what it did in JSON lines.
#![allow(clippy::print_stdout)]
use pdfc_view::{Bitmap, Document, RenderOptions};
use std::fmt::Display;
use std::io::Write;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a page may take to be drawn better.
const REFINE_FOR: Duration = Duration::from_secs(36);

fn quoted(e: impl Display) -> String {
    format!("\"{}\"", e.to_string().replace(['"', '\\'], "'"))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let [_, file, side, prefix, pages @ ..] = &args[..] else {
        eprintln!("usage: pdfc-arena FILE SIDE PREFIX PAGE...");
        return ExitCode::from(2);
    };
    println!(
        "{{\"paso\":\"motor\",\"nombre\":\"pdf-common\",\"version\":\"{}\"}}",
        env!("CARGO_PKG_VERSION")
    );
    let side: f64 = side.parse().unwrap_or(1000.0);
    let start = Instant::now();
    let doc = Document::open_file(file);
    let doc = match doc {
        Ok(d) => Arc::new(d),
        Err(e) => {
            println!("{{\"paso\":\"abrir\",\"error\":{}}}", quoted(e));
            return ExitCode::FAILURE;
        }
    };
    println!(
        "{{\"paso\":\"abrir\",\"s\":{},\"paginas\":{}}}",
        start.elapsed().as_secs_f64(),
        doc.page_count()
    );
    let limit = std::env::var("PDFC_TIME_LIMIT")
        .ok()
        .and_then(|v| v.parse().ok());
    let options = RenderOptions {
        time_limit: Some(Duration::from_secs(limit.unwrap_or(36))),
        refine: Some(REFINE_FOR),
        ..RenderOptions::default()
    };
    let mut code = ExitCode::SUCCESS;
    let mut image = Bitmap::default();
    for n in pages {
        let start = Instant::now();
        let n: usize = n.parse().unwrap_or(0);
        let drawn = doc.page(n).and_then(|page| {
            let (w, h) = page.size();
            let scale = side / w.max(h);
            let px = |v: f64| (v * scale).round().max(1.0) as u32;
            (image.width, image.height) = (px(w), px(h));
            let whole = doc.render_in_time(&page, &mut image, &options)?;
            Ok((w, h, whole))
        });
        match drawn {
            Ok((w, h, whole)) => {
                println!(
                    "{{\"paso\":\"pagina\",\"n\":{n},\"s\":{},\"pt\":[{w},{h}],\"px\":[{},{}]{}}}",
                    start.elapsed().as_secs_f64(),
                    image.width,
                    image.height,
                    // The arena's word for a page that ran out of time.
                    if whole { "" } else { ",\"parcial\":true" }
                );
                let head = format!("P6\n{} {}\n255\n", image.width, image.height);
                let saved =
                    std::fs::File::create(format!("{prefix}_p{n}.ppm")).and_then(|mut f| {
                        f.write_all(head.as_bytes())?;
                        f.write_all(&image.rgb)
                    });
                if saved.is_err() {
                    code = ExitCode::FAILURE;
                }
            }
            Err(e) => {
                println!("{{\"paso\":\"pagina\",\"n\":{n},\"error\":{}}}", quoted(e));
                code = ExitCode::FAILURE;
            }
        }
    }
    code
}
