//! PDF Arena adapter over the strict renderer (baseline measurement).
#![allow(clippy::print_stdout)]
use std::time::Instant;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    println!("{{\"paso\":\"motor\",\"nombre\":\"pdf-common\",\"version\":\"0.1.0\"}}");
    let side: f32 = a[2].parse().unwrap_or(1000.);
    let t = Instant::now();
    let Ok(bytes) = std::fs::read(&a[1]) else { std::process::exit(1) };
    let doc = match pdfc_core::Document::load(&bytes) {
        Ok(d) => d,
        Err(e) => { println!("{{\"paso\":\"abrir\",\"error\":\"{e:?}\"}}"); std::process::exit(1) }
    };
    println!("{{\"paso\":\"abrir\",\"s\":{},\"paginas\":{}}}", t.elapsed().as_secs_f64(), doc.page_ids().len());
    let dir = "/usr/share/fonts/truetype/liberation/Liberation";
    let f = |n: &str| std::fs::read(format!("{dir}{n}.ttf")).ok();
    let fam = |n: &str| ["Regular", "Bold", "Italic", "BoldItalic"].map(|s| f(&format!("{n}-{s}")));
    let (sa, se, mo) = (fam("Sans"), fam("Serif"), fam("Mono"));
    let r = |x: &'_ [Option<Vec<u8>>; 4]| -> [Option<&'static [u8]>; 4] { [0,1,2,3].map(|i| x[i].clone().map(|v| &*v.leak())) };
    let fallback = pdfc_render::FallbackFonts { sans: r(&sa), serif: r(&se), mono: r(&mo), symbol: None };
    let mut bad = 0;
    for n in &a[4..] {
        let n: u32 = n.parse().unwrap_or(0);
        let t = Instant::now();
        let res = (|| {
            let p = pdfc_content::Page::new(&doc, n)?;
            let [l, b, r, t] = p.bounds;
            let scale = side / ((r - l).max(t - b) * p.user_unit()) * 0.999_99;
            pdfc_render::render_with_report(&doc, n, pdfc_render::RenderOptions { scale, fallback, missing_fonts: pdfc_render::MissingFonts::Skip, annotations: pdfc_render::Annotations::NormalAppearance, optional_content: pdfc_render::OptionalContent::DefaultView, ..Default::default() })
        })();
        match res {
            Ok((p, _)) => {
                let s = t.elapsed().as_secs_f64();
                let rgba = p.to_rgba8();
                let mut out = format!("P6\n{} {}\n255\n", p.width(), p.height()).into_bytes();
                for c in rgba.chunks_exact(4) { out.extend_from_slice(&c[..3]); }
                println!("{{\"paso\":\"pagina\",\"n\":{n},\"s\":{s},\"pt\":[1,1],\"px\":[{},{}]}}", p.width(), p.height());
                let _ = std::fs::write(format!("{}_p{n}.ppm", a[3]), out);
            }
            Err(e) => { bad = 1; println!("{{\"paso\":\"pagina\",\"n\":{n},\"error\":\"{}\"}}", format!("{e:?}").replace(['"', '\\'], "'")); }
        }
    }
    std::process::exit(bad)
}
