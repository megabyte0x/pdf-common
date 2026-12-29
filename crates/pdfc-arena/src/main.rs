//! PDF Arena adapter: `pdfc-arena FILE SIDE PREFIX PAGE...` draws each page
//! with its longest side at `SIDE` pixels, writes `PREFIX_pN.ppm` and tells
//! what it did in JSON lines.
#![allow(clippy::print_stdout)]
use pdfc_view::{Document, RenderOptions};
use std::fmt::Display;
use std::io::Write;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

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
    let doc = std::fs::read(file)
        .map_err(|e| e.to_string())
        .and_then(|b| Document::open(b).map_err(|e| e.to_string()));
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
    let limit = std::env::var("PDFC_TIME_LIMIT").ok().and_then(|v| v.parse().ok());
    let options = RenderOptions {
        time_limit: Some(Duration::from_secs(limit.unwrap_or(40))),
        refine: Some(Duration::from_secs(40)),
        ..RenderOptions::default()
    };
    let mut code = ExitCode::SUCCESS;
    for n in pages {
        let start = Instant::now();
        let n: usize = n.parse().unwrap_or(0);
        let drawn = doc.page(n).and_then(|page| {
            let (w, h) = page.size();
            let scale = side / w.max(h);
            let px = |v: f64| (v * scale).round().max(1.0) as u32;
            let image = doc.render(&page, px(w), px(h), &options)?;
            Ok((image, w, h))
        });
        match drawn {
            Ok((image, w, h)) => {
                println!(
                    "{{\"paso\":\"pagina\",\"n\":{n},\"s\":{},\"pt\":[{w},{h}],\"px\":[{},{}]}}",
                    start.elapsed().as_secs_f64(),
                    image.width,
                    image.height
                );
                let head = format!("P6\n{} {}\n255\n", image.width, image.height);
                let saved = std::fs::File::create(format!("{prefix}_p{n}.ppm")).and_then(|mut f| {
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
