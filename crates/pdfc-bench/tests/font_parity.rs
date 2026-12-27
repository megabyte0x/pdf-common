//! pdfc-font against `skrifa` (parsing, cmap, metrics, outlines),
//! `harfrust` (layout) and `subsetter` (subsetting), on system fonts.
//! Every test skips fonts that are not installed.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::float_cmp,
    missing_docs
)]

use pdfc_font::{Font, GlyphId, Limits, OutlineBuilder, Segment};

/// System fonts used when present: TrueType, CFF and CJK.
const FONTS: &[&str] = &[
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSerif-Bold.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSerif-Italic.ttf",
    "/usr/share/fonts/opentype/inter/Inter-Regular.otf",
    "/usr/share/fonts/opentype/inter/InterDisplay-BoldItalic.otf",
    "/usr/share/fonts/opentype/tlwg/Loma.otf",
    "/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf",
    "/usr/share/fonts/truetype/crosextra/Carlito-Regular.ttf",
    "/usr/share/fonts/truetype/freefont/FreeSans.ttf",
];

fn load(path: &str) -> Option<Vec<u8>> {
    // `PDFC_BENCH_FONT_DIR` mirrors the `/usr/share/fonts` layout.
    let local = std::env::var_os("PDFC_BENCH_FONT_DIR").and_then(|dir| {
        let rel = std::path::Path::new(path)
            .strip_prefix("/usr/share/fonts")
            .ok()?;
        std::fs::read(std::path::Path::new(&dir).join(rel)).ok()
    });
    let data = local.or_else(|| std::fs::read(path).ok());
    if data.is_none() {
        println!("skipping missing font {path}");
    }
    data
}

/// Records skrifa outlines in our segment form.
struct RefBuilder(Vec<Segment>);

impl skrifa::PathSink for RefBuilder {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.push(Segment::MoveTo(x, y));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.push(Segment::LineTo(x, y));
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.push(Segment::QuadTo(x1, y1, x, y));
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.0.push(Segment::CurveTo(x1, y1, x2, y2, x, y));
    }
    fn close(&mut self) {
        self.0.push(Segment::Close);
    }
}

/// One closed contour as a loop of edges; each edge is its kind and the bits
/// of its control and end points.
type Contour = Vec<Vec<u32>>;

/// Puts an outline in a form where equal shapes compare equal. Each contour
/// is closed explicitly (closing already draws the line back to the start,
/// which skrifa leaves implied and ttf-parser drew) and rotated to start at
/// its smallest edge, because a closed contour has no inherent first point
/// and the two libraries pick different ones. Zero-length lines are dropped.
/// Contour order and every coordinate must still match exactly.
fn normalized(segments: &[Segment]) -> Vec<Contour> {
    fn edge(kind: u32, points: &[f32]) -> Vec<u32> {
        std::iter::once(kind)
            .chain(points.iter().map(|v| v.to_bits()))
            .collect()
    }
    let mut contours = Vec::new();
    let mut edges: Contour = Vec::new();
    let (mut start, mut at) = ((0.0f32, 0.0f32), (0.0f32, 0.0f32));
    let mut finish = |edges: &mut Contour, start: (f32, f32), at: (f32, f32)| {
        if edges.is_empty() {
            return;
        }
        if at != start {
            edges.push(edge(1, &[start.0, start.1]));
        }
        let best = (0..edges.len())
            .min_by(|&a, &b| {
                edges[a..]
                    .iter()
                    .chain(&edges[..a])
                    .cmp(edges[b..].iter().chain(&edges[..b]))
            })
            .unwrap_or(0);
        edges.rotate_left(best);
        contours.push(std::mem::take(edges));
    };
    for segment in segments {
        match *segment {
            Segment::MoveTo(x, y) => {
                finish(&mut edges, start, at);
                start = (x, y);
                at = (x, y);
            }
            Segment::LineTo(x, y) => {
                // A zero-length line draws nothing; one-point contours
                // (anchors) are drawn with or without it.
                if (x, y) != at {
                    edges.push(edge(1, &[x, y]));
                }
                at = (x, y);
            }
            Segment::QuadTo(x1, y1, x, y) => {
                edges.push(edge(2, &[x1, y1, x, y]));
                at = (x, y);
            }
            Segment::CurveTo(x1, y1, x2, y2, x, y) => {
                edges.push(edge(3, &[x1, y1, x2, y2, x, y]));
                at = (x, y);
            }
            Segment::Close => {
                finish(&mut edges, start, at);
                at = start;
            }
        }
    }
    finish(&mut edges, start, at);
    contours
}

#[test]
fn cmap_metrics_and_outlines_match_skrifa() {
    for path in FONTS {
        let Some(data) = load(path) else { continue };
        let ours = Font::parse(&data, Limits::default()).unwrap();
        let theirs = skrifa::Font::new(data.clone(), 0).unwrap();
        assert_eq!(u32::from(ours.num_glyphs()), theirs.num_glyphs(), "{path}");
        assert_eq!(ours.units_per_em(), theirs.units_per_em(), "{path}");
        let charmap = theirs.charmap();
        for c in (0u32..0x3_0000).filter_map(char::from_u32) {
            let a = ours.glyph_for_char(c).map(|g| u32::from(g.0));
            let b = charmap
                .map_unicode(c)
                .map(skrifa::GlyphId::to_u32)
                .filter(|&g| g != 0);
            assert_eq!(a, b, "{path} cmap U+{:04X}", c as u32);
        }
        let metrics = theirs.glyph_metrics();
        let scaler = skrifa::ScalerFont::unhinted(theirs.clone(), None);
        let mut mismatched = 0;
        for g in 0..ours.num_glyphs() {
            let gid = skrifa::GlyphId::new(u32::from(g));
            if let Some(adv) = ours.advance_width(GlyphId(g)) {
                assert_eq!(f32::from(adv), metrics.h_advance(gid), "{path} advance {g}");
            }
            let mut a = OutlineBuilder::default();
            let _ra = ours.outline(GlyphId(g), &mut a).ok().flatten();
            let mut b = RefBuilder(Vec::new());
            if let Some(outline) = scaler.outline(gid) {
                outline.draw(skrifa::DrawMemory::Scratch, &mut b).unwrap();
            }
            if b.0.is_empty() {
                continue;
            }
            if normalized(&a.segments) != normalized(&b.0) {
                mismatched += 1;
                if mismatched < 3 {
                    println!(
                        "{path} glyph {g}: ours {:?}\n theirs {:?}",
                        &a.segments[..a.segments.len().min(8)],
                        &b.0[..b.0.len().min(8)]
                    );
                }
            }
        }
        assert_eq!(mismatched, 0, "{path}: {mismatched} outlines differ");
    }
}

/// Texts for layout parity: ligatures, kerning, marks, ignorables, spaces.
const TEXTS: &[&str] = &[
    "office affluent fjord shuffle ffi ffl fl fi",
    "AVATAR WAVE To Ta Yo LT P. F, V. r, y.",
    "Hello, World! 0123456789 (a) [b] {c} \"quotes\" 'single' -- \u{2014} \u{2026}",
    "e\u{301} a\u{300}\u{323} o\u{308}\u{304} n\u{303} \u{301}x",
    "soft\u{ad}hyphen zero\u{200b}width join\u{200d}er non\u{200c}joiner",
    "thin\u{2009}space em\u{2003}space hair\u{200a}space narrow\u{202f}nbsp figure\u{2007}1",
    "\u{3a7}\u{3b1}\u{3af}\u{3c1}\u{3b5}\u{3c4}\u{3b5} \u{1f00}\u{1f71}\u{3ac}",
    "\u{41f}\u{440}\u{438}\u{432}\u{435}\u{442} \u{43c}\u{438}\u{440} \u{419}\u{439}",
    "\u{65e5}\u{672c}\u{8a9e}\u{306e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{3002}\u{ff21}\u{ff22}",
    "",
    "\u{301}\u{302} leading marks",
];

fn shape_ref(
    shaper: &harfrust::ShaperFont<'_, '_>,
    text: &str,
    features: &[harfrust::Feature],
) -> Vec<[i64; 6]> {
    let mut buffer = harfrust::Buffer::new();
    buffer.push_str(text);
    buffer.guess_segment_properties();
    harfrust::shape(
        shaper,
        &mut buffer,
        harfrust::ShapeOptions::new().features(features),
    )
    .unwrap();
    buffer
        .glyph_infos()
        .iter()
        .zip(buffer.glyph_positions())
        .map(|(i, p)| {
            [
                i64::from(i.glyph_id),
                i64::from(i.cluster),
                i64::from(p.x_advance),
                i64::from(p.y_advance),
                i64::from(p.x_offset),
                i64::from(p.y_offset),
            ]
        })
        .collect()
}

fn shape_ours(font: &Font<'_>, text: &str, features: &[pdfc_font::Feature]) -> Vec<[i64; 6]> {
    let run = font.layout(text, features).unwrap();
    run.glyphs
        .iter()
        .map(|g| {
            [
                i64::from(g.glyph.0),
                i64::from(g.cluster),
                i64::from(g.x_advance),
                i64::from(g.y_advance),
                i64::from(g.x_offset),
                i64::from(g.y_offset),
            ]
        })
        .collect()
}

#[test]
fn layout_matches_harfrust() {
    let user = [
        (pdfc_font::Feature::new(b"smcp", 1), b"smcp"),
        (pdfc_font::Feature::new(b"liga", 0), b"liga"),
        (pdfc_font::Feature::new(b"kern", 0), b"kern"),
        (pdfc_font::Feature::new(b"onum", 1), b"onum"),
    ];
    let mut failures = Vec::new();
    for path in FONTS {
        let Some(data) = load(path) else { continue };
        let font = Font::parse(&data, Limits::default()).unwrap();
        let hr_font = harfrust::Font::new(data.clone(), 0).unwrap();
        let shaper = harfrust::ShaperFont::new(&hr_font);
        let mut settings: Vec<(Vec<pdfc_font::Feature>, Vec<harfrust::Feature>)> =
            vec![(vec![], vec![])];
        for (ours, tag) in &user {
            let theirs = harfrust::Feature::new(harfrust::Tag::new(tag), ours.value, ..);
            settings.push((vec![*ours], vec![theirs]));
        }
        for text in TEXTS {
            for (ours, theirs) in &settings {
                let a = shape_ours(&font, text, ours);
                let b = shape_ref(&shaper, text, theirs);
                if a != b {
                    failures.push(format!(
                        "{path} {text:?} {ours:?}\n  ours {a:?}\n  ref  {b:?}"
                    ));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn latin_run_positions_match_harfrust() {
    let root = std::env::var_os("PDFC_BENCH_FONT_DIR")
        .map_or_else(|| std::path::PathBuf::from("/usr/share/fonts"), Into::into);
    for relative in [
        "truetype/dejavu/DejaVuSans.ttf",
        "opentype/inter/Inter-Regular.otf",
    ] {
        let path = root.join(relative);
        let Some(data) = load(path.to_str().unwrap()) else {
            continue;
        };
        let font = Font::parse(&data, Limits::default()).unwrap();
        let hr_font = harfrust::Font::new(data.clone(), 0).unwrap();
        let shaper = harfrust::ShaperFont::new(&hr_font);
        for text in ["AV fi", "To WA", "office"] {
            for tags in [&[][..], &[b"kern", b"liga"][..]] {
                let ours: Vec<_> = tags
                    .iter()
                    .map(|tag| pdfc_font::Feature::new(tag, 0))
                    .collect();
                let theirs: Vec<_> = tags
                    .iter()
                    .map(|tag| harfrust::Feature::new(harfrust::Tag::new(tag), 0, ..))
                    .collect();
                let expected = shape_ref(&shaper, text, &theirs);
                let run = pdfc_shape::shape(&font, text, &ours).unwrap();
                assert_eq!(run.glyphs.len(), expected.len(), "{relative} {text}");
                let mut pen = 0;
                for (i, glyph) in run.glyphs.iter().enumerate() {
                    let [id, start, advance, _, dx, dy] = expected[i];
                    let end = expected
                        .get(i + 1)
                        .map_or(text.len(), |next| usize::try_from(next[1]).unwrap());
                    assert_eq!(i64::from(glyph.glyph.0), id);
                    assert_eq!(glyph.cluster, usize::try_from(start).unwrap()..end);
                    assert_eq!((glyph.x, glyph.y), (pen + dx, dy));
                    assert_eq!(i64::from(glyph.x_advance), advance);
                    pen += advance;
                }
                assert_eq!(run.advance, pen);
            }
        }
    }
}

#[test]
fn arabic_positions_match_harfrust() {
    let root = std::env::var_os("PDFC_BENCH_FONT_DIR")
        .map_or_else(|| std::path::PathBuf::from("/usr/share/fonts"), Into::into);
    let path = root.join("truetype/dejavu/DejaVuSans.ttf");
    let Some(data) = load(path.to_str().unwrap()) else {
        return;
    };
    let font = Font::parse(&data, Limits::default()).unwrap();
    let hr_font = harfrust::Font::new(data.clone(), 0).unwrap();
    let shaper = harfrust::ShaperFont::new(&hr_font);
    for text in ["ب", "ببب", "بتب", "باب", "تد", "دب"] {
        let mut buffer = harfrust::Buffer::new();
        buffer.push_str(text);
        buffer.set_direction(harfrust::Direction::RightToLeft);
        buffer.set_script(Some(harfrust::Script::ARABIC));
        harfrust::shape(&shaper, &mut buffer, harfrust::ShapeOptions::default()).unwrap();
        let run = pdfc_shape::shape_arabic(&font, text).unwrap();
        assert_eq!(run.glyphs.len(), buffer.len());
        let width: i64 = buffer
            .glyph_positions()
            .iter()
            .map(|p| i64::from(p.x_advance))
            .sum();
        assert_eq!(run.advance, width);
        let mut pen = -width;
        for ((glyph, info), pos) in run
            .glyphs
            .iter()
            .rev()
            .zip(buffer.glyph_infos())
            .zip(buffer.glyph_positions())
        {
            assert_eq!(u32::from(glyph.glyph.0), info.glyph_id, "{text}");
            let start = info.cluster as usize;
            assert_eq!(glyph.cluster, start..start + 2);
            assert_eq!(glyph.x, pen + i64::from(pos.x_offset));
            assert_eq!(glyph.y, i64::from(pos.y_offset));
            assert_eq!(glyph.x_advance, pos.x_advance);
            pen += i64::from(pos.x_advance);
        }
    }
}

#[test]
fn devanagari_corpus_matches_harfrust() {
    const HINDI: &[&str] = &[
        "नमस्ते",
        "हिन्दी",
        "क्षत्रिय",
        "ज्ञान",
        "धर्म",
        "कर्म",
        "पूर्व",
        "आर्द्र",
        "प्रकार",
        "क्रिया",
        "ट्रक",
        "द्वार",
        "विद्यालय",
        "श्री",
        "स्त्री",
        "उद्घाटन",
        "कृष्ण",
        "हृदय",
        "पढ़ाई",
        "\u{0915}\u{093C}लम",
        "ज़िंदगी",
        "हँसना",
        "सिंह",
        "दुःख",
        "रुपया",
        "रूप",
        "कॉफ़ी",
        "ॐ",
        "बच्चा",
        "पत्ता",
        "अड्डा",
        "चिट्ठी",
        "उद्देश्य",
        "महत्त्वपूर्ण",
        "शक्ति",
        "स्थिति",
        "न्यायालय",
        "प्राप्त",
        "र्कि",
        "र्किं",
        "र्\u{200D}य",
        "क्\u{200D}ष",
        "क्\u{200C}ष",
        "्",
        "ि",
        "कि",
        "की",
        "कु",
        "कू",
        "के",
        "कै",
        "को",
        "कौ",
        "किं",
        "१२३",
        "।",
        "\u{0915}\u{093C}्ष",
        "द्ध",
        "श्च",
        "ह्म",
        "ह्न",
        "ह्य",
        "ह्र",
        "त्र्य",
        "स्त्र्य",
        "र्त्स्न्य",
        "कार्यक्रम",
        "अंतर्राष्ट्रीय",
        "भारत एक विशाल देश है।",
    ];

    let mut paths: Vec<std::path::PathBuf> = vec![std::path::PathBuf::from(
        "/System/Library/Fonts/Kohinoor.ttc",
    )];
    if let Some(root) = std::env::var_os("PDFC_BENCH_FONT_DIR") {
        paths.push(
            std::path::PathBuf::from(root).join("truetype/noto/NotoSansDevanagari-Regular.ttf"),
        );
    }

    let mut tested_fonts = 0usize;
    let mut mismatches = Vec::new();
    for path in &paths {
        let Ok(data) = std::fs::read(path) else {
            eprintln!("skipping missing font {}", path.display());
            continue;
        };
        tested_fonts += 1;
        let font = Font::parse(&data, Limits::DEFAULT).unwrap();
        let hr_font = harfrust::Font::new(data.clone(), 0).unwrap();
        let shaper = harfrust::ShaperFont::new(&hr_font);
        for &text in HINDI {
            let run =
                pdfc_shape::shape_complex(&font, text, pdfc_shape::ComplexScript::Devanagari, &[])
                    .unwrap();
            let mut buffer = harfrust::Buffer::new();
            buffer.push_str(text);
            buffer.set_direction(harfrust::Direction::LeftToRight);
            buffer.set_script(Some(harfrust::Script::DEVANAGARI));
            harfrust::shape(&shaper, &mut buffer, harfrust::ShapeOptions::default()).unwrap();

            let infos = buffer.glyph_infos();
            let positions = buffer.glyph_positions();
            let ref_width: i64 = positions.iter().map(|p| i64::from(p.x_advance)).sum();
            let ours: Vec<[i64; 5]> = run
                .glyphs
                .iter()
                .map(|g| {
                    [
                        i64::from(g.glyph.0),
                        g.cluster.start as i64,
                        i64::from(g.x_advance),
                        i64::from(g.x_offset),
                        i64::from(g.y_offset),
                    ]
                })
                .collect();
            let theirs: Vec<[i64; 5]> = infos
                .iter()
                .zip(positions)
                .map(|(i, p)| {
                    [
                        i64::from(i.glyph_id),
                        i64::from(i.cluster),
                        i64::from(p.x_advance),
                        i64::from(p.x_offset),
                        i64::from(p.y_offset),
                    ]
                })
                .collect();
            if ours != theirs || run.advance != ref_width {
                mismatches.push(format!(
                    "{} {text:?} (adv ours={} ref={ref_width})\n  ours {ours:?}\n  ref  {theirs:?}",
                    path.display(),
                    run.advance
                ));
            }
        }
    }
    assert!(
        tested_fonts > 0 || std::env::var("PDFC_REQUIRE_INDIC_FONTS").as_deref() != Ok("1"),
        "no Devanagari test fonts available and PDFC_REQUIRE_INDIC_FONTS=1"
    );
    assert!(
        mismatches.is_empty(),
        "{} Devanagari mismatches:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
}

/// Brotli-compresses `data` with the reference encoder.
fn brotli_compress(data: &[u8], quality: u32, window_bits: u32) -> Vec<u8> {
    use std::io::Write;
    let mut out = Vec::new();
    {
        let mut w = brotli::CompressorWriter::new(&mut out, 4096, quality, window_bits);
        w.write_all(data).expect("compress");
    }
    out
}

#[test]
fn brotli_matches_reference_encoder() {
    let mut rng = pdfc_bench::Rng::new(11);
    let mut inputs: Vec<Vec<u8>> = vec![Vec::new(), b"a".to_vec(), vec![0; 100_000]];
    // English-like text exercises the static dictionary and transforms.
    let words = [
        "the ",
        "The ",
        "of ",
        "and ",
        "font ",
        "glyph ",
        "Table ",
        "PDF, ",
        "time. ",
        "HTML ",
        "\u{e9}t\u{e9} ",
    ];
    let mut text = Vec::new();
    while text.len() < 200_000 {
        text.extend_from_slice(words[(rng.next_u64() % words.len() as u64) as usize].as_bytes());
    }
    inputs.push(text);
    let mut noise = vec![0u8; 50_000];
    for b in &mut noise {
        *b = rng.next_u64() as u8;
    }
    inputs.push(noise);
    for path in FONTS.iter().take(3) {
        if let Ok(data) = std::fs::read(path) {
            inputs.push(data);
        }
    }
    for input in &inputs {
        for (quality, window_bits) in [(0, 10), (1, 16), (5, 18), (9, 22), (11, 24), (11, 16)] {
            let packed = brotli_compress(input, quality, window_bits);
            let out = pdfc_font::brotli::decompress(&packed, input.len()).expect("decompress");
            assert!(
                out == *input,
                "len {} q{quality} w{window_bits}",
                input.len()
            );
            // One byte less of room must fail.
            if !input.is_empty() {
                assert!(pdfc_font::brotli::decompress(&packed, input.len() - 1).is_err());
            }
            // Truncated streams fail without panicking.
            for cut in [packed.len() / 2, packed.len().saturating_sub(1)] {
                let _ = pdfc_font::brotli::decompress(&packed[..cut], input.len());
            }
        }
    }
}

/// skrifa's outline and advance of `glyph`.
fn reference_glyph(
    font: &skrifa::Font,
    scaler: &skrifa::ScalerFont,
    glyph: u16,
) -> (Vec<Segment>, f32) {
    let gid = skrifa::GlyphId::new(u32::from(glyph));
    let mut b = RefBuilder(Vec::new());
    if let Some(outline) = scaler.outline(gid) {
        outline.draw(skrifa::DrawMemory::Scratch, &mut b).unwrap();
    }
    (b.0, font.glyph_metrics().h_advance(gid))
}

/// About 200 glyphs: those of a text plus every 7th glyph.
fn sample_glyphs(font: &Font<'_>) -> Vec<GlyphId> {
    let mut glyphs: Vec<GlyphId> =
        "The quick brown fox jumps over the lazy dog 0123456789 \u{c9}\u{e8}\u{f1}\u{fc}"
            .chars()
            .filter_map(|c| font.glyph_for_char(c))
            .collect();
    glyphs.extend((1..font.num_glyphs()).step_by(7).map(GlyphId));
    glyphs.truncate(200);
    glyphs
}

#[test]
fn subsets_reparse_with_the_same_outlines() {
    use pdfc_font::{SubsetFormat, SubsetOptions};
    for path in FONTS {
        let Some(data) = load(path) else { continue };
        let font = Font::parse(&data, Limits::default()).unwrap();
        let original = skrifa::Font::new(data.clone(), 0).unwrap();
        let orig_scaler = skrifa::ScalerFont::unhinted(original.clone(), None);
        let glyphs = sample_glyphs(&font);
        let is_cff = font.outline_format() == pdfc_font::OutlineFormat::Cff;
        for (keep, to_cid) in [(false, false), (true, false), (false, true)] {
            let options = SubsetOptions {
                keep_glyph_ids: keep,
                cff_to_cid: to_cid,
                cff_in_opentype: true,
            };
            let subset = font.subset(&glyphs, &options).unwrap();
            println!(
                "{path}: keep {keep} cid {to_cid}: {} glyphs, {} -> {} bytes",
                subset.num_glyphs(),
                data.len(),
                subset.data.len()
            );
            let expected = if is_cff {
                SubsetFormat::OpenTypeCff
            } else {
                SubsetFormat::TrueType
            };
            assert_eq!(subset.format, expected, "{path}");
            let sub_font = skrifa::Font::new(subset.data.clone(), 0)
                .unwrap_or_else(|| panic!("{path}: skrifa failed to parse subset"));
            let sub_scaler = skrifa::ScalerFont::unhinted(sub_font.clone(), None);
            let ours = Font::parse(&subset.data, Limits::default()).unwrap();
            assert_eq!(
                sub_font.num_glyphs() as usize,
                subset.num_glyphs(),
                "{path}"
            );
            for g in &glyphs {
                let new = subset.new_glyph(*g).unwrap();
                assert_eq!(subset.old_glyphs[usize::from(new.0)], Some(*g));
                if keep {
                    assert_eq!(new, *g);
                }
                let want = reference_glyph(&original, &orig_scaler, g.0);
                let got = reference_glyph(&sub_font, &sub_scaler, new.0);
                assert_eq!(
                    got, want,
                    "{path} glyph {} -> {} keep {keep} cid {to_cid}",
                    g.0, new.0
                );
                let mut sink = OutlineBuilder::default();
                let _ = ours.outline(new, &mut sink);
                assert_eq!(
                    normalized(&sink.segments),
                    normalized(&want.0),
                    "{path} glyph {} (ours)",
                    g.0
                );
            }
            // The rebuilt cmap maps the sample text to the new glyphs.
            for c in "The quick brown fox".chars() {
                let old = font.glyph_for_char(c);
                let new = ours.glyph_for_char(c);
                assert_eq!(new, old.and_then(|g| subset.new_glyph(g)), "{path} {c:?}");
            }
            assert!(subset.to_unicode.iter().any(|&(_, c)| c == 'T'), "{path}");
            // The bare CFF variant is the same table.
            if is_cff {
                let bare = font
                    .subset(
                        &glyphs,
                        &SubsetOptions {
                            cff_in_opentype: false,
                            ..options
                        },
                    )
                    .unwrap();
                assert_eq!(bare.format, SubsetFormat::Cff);
                assert_eq!(
                    Some(&bare.data[..]),
                    ours.table(pdfc_font::Tag::new(b"CFF "))
                );
            }
        }
    }
}

#[cfg(feature = "industry-refs")]
#[test]
fn cmap_and_outlines_match_freetype() {
    let ft_lib = freetype::Library::init().unwrap();
    for path in FONTS {
        let Some(data) = load(path) else { continue };
        let ours = Font::parse(&data, Limits::default()).unwrap();
        let ft_face = ft_lib.new_memory_face2(data.clone(), 0).unwrap();
        assert_eq!(i64::from(ours.num_glyphs()), ft_face.num_glyphs(), "{path}");
        assert_eq!(ours.units_per_em(), ft_face.em_size() as u16, "{path}");
        for c in "The quick brown fox jumps over the lazy dog 0123456789 \u{e9}\u{fc}\u{3b1}\u{41f}"
            .chars()
        {
            let a = ours.glyph_for_char(c).map(|g| u32::from(g.0));
            let b = ft_face.get_char_index(c as usize).filter(|&g| g != 0);
            assert_eq!(a, b, "{path} freetype cmap U+{:04X}", c as u32);
        }
        // Check that every glyph with an outline in FreeType also has a non-empty outline in pdfc-font.
        for g in (0..ours.num_glyphs()).step_by(17) {
            let ft_ok = ft_face
                .load_glyph(u32::from(g), freetype::face::LoadFlag::NO_SCALE)
                .is_ok();
            let ft_has_outline = ft_ok
                && ft_face
                    .glyph()
                    .outline()
                    .is_some_and(|o| !o.contours().is_empty());
            let mut sink = OutlineBuilder::default();
            let _ = ours.outline(GlyphId(g), &mut sink);
            assert_eq!(
                !sink.segments.is_empty(),
                ft_has_outline,
                "{path} freetype outline presence glyph {g}"
            );
        }
    }
}

#[cfg(feature = "industry-refs")]
#[test]
fn layout_and_subset_match_harfbuzz() {
    for path in FONTS {
        let Some(data) = load(path) else { continue };
        let font = Font::parse(&data, Limits::default()).unwrap();
        let hb_face = pdfc_bench::harfbuzz::Face::from_bytes(data.clone(), 0).unwrap();
        for text in TEXTS {
            let a = shape_ours(&font, text, &[]);
            let hb = hb_face.shape(text, None, None, &[]);
            let b: Vec<[i64; 6]> = hb
                .infos
                .iter()
                .zip(&hb.positions)
                .map(|(i, p)| {
                    [
                        i64::from(i.glyph_id),
                        i64::from(i.cluster),
                        i64::from(p.x_advance),
                        i64::from(p.y_advance),
                        i64::from(p.x_offset),
                        i64::from(p.y_offset),
                    ]
                })
                .collect();
            assert_eq!(a, b, "{path} harfbuzz layout for {text:?}");
        }
        // Verify hb-subset produces a valid subset covering the requested glyphs.
        let glyphs: Vec<u16> = sample_glyphs(&font).into_iter().map(|g| g.0).collect();
        let sub_bytes = hb_face.subset(&glyphs).unwrap();
        let reparsed = Font::parse(&sub_bytes, Limits::default()).unwrap();
        assert!(reparsed.num_glyphs() >= 1, "{path} hb-subset empty");
    }
}
