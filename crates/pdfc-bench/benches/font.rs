//! pdfc-font against `FreeType` 2.15.0 (parsing, cmap, outlines), `HarfBuzz`
//! 15.2.0 (layout) and `HarfBuzz` `hb-subset` (subsetting), with `skrifa`,
//! `harfrust` and `subsetter` as Rust context rows. Rows whose font is not
//! installed are skipped.
#![allow(missing_docs, clippy::expect_used, clippy::print_stdout)]

use std::hint::black_box;

use pdfc_bench::Rng;
use pdfc_bench::harness::{Harness, Throughput};
use pdfc_font::{Font, GlyphId, Limits, OutlineSink};

const TRUETYPE: &str = "truetype/dejavu/DejaVuSans.ttf";
const CFF: &str = "opentype/inter/Inter-Regular.otf";

fn load(path: &str) -> Option<Vec<u8>> {
    let root = std::env::var_os("PDFC_BENCH_FONT_DIR").unwrap_or_else(|| "/usr/share/fonts".into());
    let path = std::path::Path::new(&root).join(path);
    let data = std::fs::read(&path).ok();
    if data.is_none() {
        println!("skipping rows for missing font {}", path.display());
    }
    data
}

/// Latin prose with ligature and kerning pairs, punctuation and digits.
fn latin_text(len: usize) -> String {
    const WORDS: &[&str] = &[
        "office",
        "affluent",
        "fjord",
        "efficient",
        "shuffle",
        "flow",
        "first",
        "AVATAR",
        "WAVE",
        "Today",
        "Yours",
        "the",
        "of",
        "and",
        "to",
        "with",
        "invoice",
        "total",
        "Typography",
        "kerning",
        "VAT",
        "LTD.",
        "P.O.",
        "1,250.00",
        "(draft)",
        "\"quoted\"",
        "naïve",
        "café",
        "Zürich",
        "fiancée",
        "waffle",
        "difficult",
        "T-shirt",
    ];
    let mut rng = Rng::new(7);
    let mut out = String::with_capacity(len + 16);
    while out.len() < len {
        out.push_str(WORDS[(rng.next_u64() % WORDS.len() as u64) as usize]);
        out.push(if rng.next_u64().is_multiple_of(11) {
            '\n'
        } else {
            ' '
        });
    }
    while out.len() > len {
        out.pop();
    }
    out
}

/// Counts outline commands.
#[derive(Default)]
struct Count(usize);

impl OutlineSink for Count {
    fn move_to(&mut self, _: f32, _: f32) {
        self.0 += 1;
    }
    fn line_to(&mut self, _: f32, _: f32) {
        self.0 += 1;
    }
    fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {
        self.0 += 1;
    }
    fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {
        self.0 += 1;
    }
    fn close(&mut self) {
        self.0 += 1;
    }
}

impl skrifa::PathSink for Count {
    fn move_to(&mut self, _: f32, _: f32) {
        self.0 += 1;
    }
    fn line_to(&mut self, _: f32, _: f32) {
        self.0 += 1;
    }
    fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {
        self.0 += 1;
    }
    fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {
        self.0 += 1;
    }
    fn close(&mut self) {
        self.0 += 1;
    }
}

fn parse_cmap(h: &mut Harness, name: &str, data: &[u8], text: &str) {
    #[cfg(feature = "industry-refs")]
    let ft_lib = freetype::Library::init().expect("freetype init");
    let shared: std::sync::Arc<dyn AsRef<[u8]> + Send + Sync> = std::sync::Arc::new(data.to_vec());
    #[cfg(feature = "industry-refs")]
    let ft_bytes: std::rc::Rc<[u8]> = data.into();
    let mut group = h.group(format!("font-parse-cmap/{name}"));
    group
        .throughput(Throughput::Bytes(text.len() as u64))
        .ours("pdfc-font", || {
            let font = Font::parse(black_box(data), Limits::default()).expect("parse");
            text.chars()
                .map(|c| font.glyph_for_char(c).map_or(0, |g| u32::from(g.0)))
                .sum::<u32>()
        });
    #[cfg(feature = "industry-refs")]
    group.reference("freetype", || {
        let face = ft_lib
            .new_memory_face2(black_box(ft_bytes.clone()), 0)
            .expect("ft parse");
        text.chars()
            .map(|c| face.get_char_index(c as usize).unwrap_or(0))
            .sum::<u32>()
    });
    group.context("skrifa", || {
        let blob = skrifa::font::Blob::from(black_box(shared.clone()));
        let font = skrifa::Font::new(blob, 0).expect("parse");
        let charmap = font.charmap();
        text.chars()
            .map(|c| charmap.map_unicode(c).map_or(0, skrifa::GlyphId::to_u32))
            .sum::<u32>()
    });
}

fn outlines(h: &mut Harness, name: &str, data: &[u8]) {
    let font = Font::parse(data, Limits::default()).expect("parse");
    #[cfg(feature = "industry-refs")]
    let ft_lib = freetype::Library::init().expect("freetype init");
    #[cfg(feature = "industry-refs")]
    let ft_face = ft_lib.new_memory_face2(data.to_vec(), 0).expect("ft parse");
    let sk_font = skrifa::Font::new(data.to_vec(), 0).expect("parse");
    let scaler = skrifa::ScalerFont::unhinted(sk_font, None);
    let n = font.num_glyphs();
    let mut group = h.group(format!("font-outlines/{name}"));
    group
        .throughput(Throughput::Elements(u64::from(n)))
        .ours("pdfc-font", || {
            let mut sink = Count::default();
            for g in 0..n {
                let _ = font.outline(GlyphId(g), &mut sink);
            }
            sink.0
        });
    #[cfg(feature = "industry-refs")]
    group.reference("freetype", || {
        let mut count = 0usize;
        for g in 0..n {
            if ft_face
                .load_glyph(u32::from(g), freetype::face::LoadFlag::NO_SCALE)
                .is_ok()
                && let Some(outline) = ft_face.glyph().outline()
            {
                for contour in outline.contours_iter() {
                    count += contour.into_iter().count();
                }
            }
        }
        count
    });
    group.context("skrifa", || {
        let mut sink = Count::default();
        for g in 0..n {
            if let Some(outline) = scaler.outline(skrifa::GlyphId::new(u32::from(g))) {
                let _ = outline.draw(skrifa::DrawMemory::Scratch, &mut sink);
            }
        }
        sink.0
    });
}

fn layout(h: &mut Harness, name: &str, data: &[u8], text: &str) {
    let font = Font::parse(data, Limits::default()).expect("parse");
    #[cfg(feature = "industry-refs")]
    let hb_face = pdfc_bench::harfbuzz::Face::from_bytes(data.to_vec(), 0).expect("hb face");
    let hr_font = harfrust::Font::new(data.to_vec(), 0).expect("face");
    let shaper = harfrust::ShaperFont::new(&hr_font);
    let mut group = h.group(format!("font-layout/{name}"));
    group
        .throughput(Throughput::Bytes(text.len() as u64))
        .sample_size(10)
        .ours("pdfc-font", || {
            font.layout(black_box(text), &[])
                .expect("layout")
                .advance_width()
        });
    #[cfg(feature = "industry-refs")]
    group.reference("harfbuzz", || {
        let out = hb_face.shape(black_box(text), None, None, &[]);
        out.positions
            .iter()
            .map(|p| i64::from(p.x_advance))
            .sum::<i64>()
    });
    group.context("harfrust", || {
        let mut buffer = harfrust::Buffer::new();
        buffer.push_str(black_box(text));
        buffer.guess_segment_properties();
        harfrust::shape(&shaper, &mut buffer, harfrust::ShapeOptions::default()).expect("shape");
        buffer
            .glyph_positions()
            .iter()
            .map(|p| i64::from(p.x_advance))
            .sum::<i64>()
    });
}

/// About 200 glyphs: those of the sample text, then every 5th glyph.
fn subset_glyphs(font: &Font<'_>, text: &str) -> Vec<u16> {
    let mut glyphs: Vec<u16> = Vec::new();
    for c in text.chars() {
        if let Some(g) = font.glyph_for_char(c)
            && !glyphs.contains(&g.0)
        {
            glyphs.push(g.0);
        }
        if glyphs.len() >= 100 {
            break;
        }
    }
    let mut g = 1;
    while glyphs.len() < 200 && g < font.num_glyphs() {
        if !glyphs.contains(&g) {
            glyphs.push(g);
        }
        g += 5;
    }
    glyphs
}

fn subset(h: &mut Harness, name: &str, data: &[u8], text: &str) {
    let font = Font::parse(data, Limits::default()).expect("parse");
    let glyphs = subset_glyphs(&font, text);
    let ids: Vec<GlyphId> = glyphs.iter().map(|&g| GlyphId(g)).collect();
    // Both sides produce an sfnt; CFF fonts are written CID-keyed like the
    // reference does.
    let options = pdfc_font::SubsetOptions {
        cff_to_cid: true,
        cff_in_opentype: true,
        ..pdfc_font::SubsetOptions::default()
    };
    #[cfg(feature = "industry-refs")]
    let hb_face = pdfc_bench::harfbuzz::Face::from_bytes(data.to_vec(), 0).expect("hb face");
    let mut group = h.group(format!("font-subset/{name}"));
    group
        .throughput(Throughput::Elements(glyphs.len() as u64))
        .ours("pdfc-font", || {
            let font = Font::parse(black_box(data), Limits::default()).expect("parse");
            font.subset(&ids, &options).expect("subset").data.len()
        });
    #[cfg(feature = "industry-refs")]
    group.reference("hb-subset", || {
        hb_face.subset(black_box(&glyphs)).expect("hb-subset").len()
    });
    group.context("subsetter", || {
        let mapper = subsetter::GlyphRemapper::new_from_glyphs(&glyphs);
        subsetter::subset(black_box(data), 0, &mapper)
            .expect("subset")
            .len()
    });
}

fn main() {
    pdfc_bench::check_industry_refs();
    let mut h = Harness::from_args();
    let text = latin_text(100_000);
    for (name, path) in [("truetype-dejavu", TRUETYPE), ("cff-inter", CFF)] {
        let Some(data) = load(path) else { continue };
        parse_cmap(&mut h, name, &data, &text);
        outlines(&mut h, name, &data);
        layout(&mut h, name, &data, &text);
        subset(&mut h, name, &data, &text);
    }
    h.finish();
}
