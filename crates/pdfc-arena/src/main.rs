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

/// Reads a file on several threads: most of the time goes to filling fresh
/// memory.
fn read_file(name: &str) -> std::io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    const PART_BYTES: usize = 1 << 20;
    let size = std::fs::metadata(name)?.len() as usize;
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let part = size.div_ceil(threads).max(PART_BYTES);
    if size <= part {
        return std::fs::read(name);
    }
    let mut data = vec![0; size];
    std::thread::scope(|s| {
        let parts: Vec<_> = data
            .chunks_mut(part)
            .enumerate()
            .map(|(i, to)| {
                s.spawn(move || {
                    let mut file = std::fs::File::open(name)?;
                    file.seek(SeekFrom::Start((i * part) as u64))?;
                    file.read_exact(to)
                })
            })
            .collect();
        parts.into_iter().try_for_each(|p| match p.join() {
            Ok(r) => r,
            Err(_) => Err(std::io::ErrorKind::Other.into()),
        })
    })?;
    Ok(data)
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
    let doc = read_file(file)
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
            doc.render_into(&page, &mut image, &options)?;
            Ok((w, h))
        });
        match drawn {
            Ok((w, h)) => {
                println!(
                    "{{\"paso\":\"pagina\",\"n\":{n},\"s\":{},\"pt\":[{w},{h}],\"px\":[{},{}]}}",
                    start.elapsed().as_secs_f64(),
                    image.width,
                    image.height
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
