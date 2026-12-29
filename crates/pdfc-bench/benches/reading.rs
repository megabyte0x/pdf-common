//! Compare identical page programs, excluding PDF loading on both sides.
//! Target: `PDFium` chromium/8206 (via `pdfium-render`, enabled when
//! `PDFC_PDFIUM_LIB` is set). Rust context: `lopdf` / `lopdf + tiny-skia`.
#![allow(clippy::expect_used, clippy::print_stdout)]
use lopdf::{Document as Reference, content::Content};
use pdfc_bench::{harness::Harness, text_pdf};
use pdfc_content::{Event, Page};
use pdfc_core::{Dictionary, Document, Object, Stream};
#[cfg(feature = "industry-refs")]
use pdfium_render::prelude::*;
use std::fmt::Write;
use tiny_skia::{Paint, Pixmap, Rect, Transform};

#[cfg(feature = "industry-refs")]
fn load_pdfium() -> Option<Pdfium> {
    let Ok(path) = std::env::var("PDFC_PDFIUM_LIB") else {
        println!("skipping PDFium rows (PDFC_PDFIUM_LIB is not set)");
        return None;
    };
    let bindings = Pdfium::bind_to_library(&path).expect("failed to load PDFium library");
    Some(Pdfium::new(bindings))
}

#[cfg(feature = "industry-refs")]
fn pdfium_walk_grid(page: &PdfPage<'_>) -> u32 {
    let mut sum = 0u32;
    for obj in page.objects().iter() {
        if let Ok(bounds) = obj.bounds() {
            sum += bounds.left().value.round() as u32 + bounds.bottom().value.round() as u32;
        }
    }
    sum
}

#[cfg(feature = "industry-refs")]
fn pdfium_render_grid(page: &PdfPage<'_>) -> Vec<u8> {
    let config = PdfRenderConfig::new()
        .set_target_width(595)
        .set_target_height(842)
        .clear_before_rendering(true);
    page.render_with_config(&config)
        .expect("pdfium render")
        .as_rgba_bytes()
}

fn grid() -> Vec<u8> {
    let original = text_pdf(1, false);
    let mut doc = Document::load(&original).expect("fixture");
    let mut program = String::with_capacity(40000);
    for i in 0..900 {
        let x = 10 + i % 30 * 19;
        let y = 10 + i / 30 * 27;
        writeln!(
            program,
            "q 1 0 0 1 {x} {y} cm {} 0 1 rg 0 0 15 22 re f Q",
            i % 2
        )
        .expect("write");
    }
    let mut stream = Stream::new(Dictionary::new(), program.into_bytes());
    stream.compress(6);
    let id = doc.add_object(stream);
    let page = doc.page_ids()[0];
    doc.get_dictionary_mut(page)
        .expect("page")
        .set("Contents", id);
    doc.save()
}
const ICC_RGB: &[u8] = include_bytes!("../../pdfc-color/tests/data/v2.icc");
const ICC_RGB_TABLE: &[u8] = include_bytes!("../../pdfc-color/tests/data/rgb_lut16_lab.icc");
const ICC_CMYK: &[u8] = include_bytes!("../../pdfc-color/tests/data/cmyk_lut8_lab.icc");

/// A page of the kind that had no race: photos in `DeviceRGB` and in three ICC
/// colour spaces (a matrix profile, an RGB table profile and a CMYK table
/// profile), one photo behind a soft mask, and translucent shapes with a
/// blend mode on top, some of them inside a transparency group.
fn rich_page() -> Vec<u8> {
    const SIDE: usize = 256;
    let original = text_pdf(1, false);
    let mut doc = Document::load(&original).expect("fixture");
    let rgb = pdfc_bench::photo_rgb(SIDE, SIDE);
    let cmyk: Vec<u8> = rgb
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|px| {
            let k = 255 - px[0].max(px[1]).max(px[2]);
            [255 - px[0] - k, 255 - px[1] - k, 255 - px[2] - k, k]
        })
        .collect();
    let mask: Vec<u8> = (0..SIDE * SIDE)
        .map(|i| ((i % SIDE) * 255 / (SIDE - 1)) as u8)
        .collect();
    let mut add_stream = |entries: Vec<(&str, Object<'static>)>, data: Vec<u8>| {
        let mut stream = Stream::new(Dictionary::from_iter(entries), data);
        stream.compress(6);
        doc.add_object(stream)
    };
    let mut profile = |bytes: &[u8], n: i64| {
        let id = add_stream(vec![("N", Object::Integer(n))], bytes.to_vec());
        Object::Array(vec![Object::name("ICCBased"), Object::Reference(id)])
    };
    let spaces = [
        Object::name("DeviceRGB"),
        profile(ICC_RGB, 3),
        profile(ICC_RGB_TABLE, 3),
        profile(ICC_CMYK, 4),
    ];
    let image = |space: Object<'static>| {
        vec![
            ("Type", Object::name("XObject")),
            ("Subtype", Object::name("Image")),
            ("Width", Object::Integer(SIDE as i64)),
            ("Height", Object::Integer(SIDE as i64)),
            ("BitsPerComponent", Object::Integer(8)),
            ("ColorSpace", space),
        ]
    };
    let mask_id = add_stream(image(Object::name("DeviceGray")), mask);
    let mut xobjects = Dictionary::new();
    for (index, space) in spaces.into_iter().enumerate() {
        let data = if index == 3 {
            cmyk.clone()
        } else {
            rgb.clone()
        };
        let id = add_stream(image(space), data);
        xobjects.set(format!("Im{index}"), Object::Reference(id));
    }
    let mut masked = image(Object::name("DeviceRGB"));
    masked.push(("SMask", Object::Reference(mask_id)));
    let masked_id = add_stream(masked, rgb);
    xobjects.set("Im4", Object::Reference(masked_id));
    let group_id = add_stream(
        vec![
            ("Type", Object::name("XObject")),
            ("Subtype", Object::name("Form")),
            (
                "BBox",
                Object::Array([0, 0, 200, 200].map(Object::Integer).to_vec()),
            ),
            (
                "Group",
                Object::Dictionary(Dictionary::from_iter([
                    ("S", Object::name("Transparency")),
                    ("CS", Object::name("DeviceRGB")),
                ])),
            ),
        ],
        b"1 0 0 rg 0 0 140 140 re f 0 0 1 rg 60 60 140 140 re f".to_vec(),
    );
    xobjects.set("Fm0", Object::Reference(group_id));
    let state = |alpha: f64, mode: &str| {
        Object::Dictionary(Dictionary::from_iter([
            ("Type", Object::name("ExtGState")),
            ("ca", Object::Real(alpha)),
            ("CA", Object::Real(alpha)),
            ("BM", Object::name(mode)),
        ]))
    };
    let resources = Dictionary::from_iter([
        ("XObject", Object::Dictionary(xobjects)),
        (
            "ExtGState",
            Object::Dictionary(Dictionary::from_iter([
                ("G0", state(0.5, "Normal")),
                ("G1", state(0.6, "Multiply")),
                ("G2", state(0.7, "Screen")),
            ])),
        ),
    ]);
    let mut program = String::with_capacity(8192);
    for index in 0..5 {
        let (x, y) = (20 + index % 2 * 285, 560 - index / 2 * 270);
        writeln!(program, "q 270 0 0 255 {x} {y} cm /Im{index} Do Q").expect("write");
    }
    for i in 0..60 {
        let (x, y) = (15 + i % 10 * 57, 30 + i / 10 * 135);
        writeln!(
            program,
            "q /G{} gs {} {} {} rg {x} {y} 80 110 re f Q",
            i % 3,
            i % 2,
            (i / 2) % 2,
            (i / 4) % 2
        )
        .expect("write");
    }
    program.push_str("q /G0 gs 1 0 0 1 340 40 cm /Fm0 Do Q\n");
    let content = add_stream(Vec::new(), program.into_bytes());
    let page = doc.page_ids()[0];
    let page = doc.get_dictionary_mut(page).expect("page");
    page.set("Contents", content);
    page.set("Resources", Object::Dictionary(resources));
    doc.save()
}

fn ours(doc: &Document<'_>) -> u32 {
    let mut sum = 0;
    Page::new(doc, 1)
        .expect("page")
        .walk(|ctx, e| {
            if let Event::Op(op) = e
                && op.operator == b"re"
            {
                sum += ctx.matrix.e as u32 + ctx.matrix.f as u32;
            }
            Ok(())
        })
        .expect("walk");
    sum
}
/// Reference interpreter restricted to the fixture's translated rectangles.
fn reference(doc: &Reference, mut pixels: Option<&mut Pixmap>) -> u32 {
    let bytes = doc.get_page_content(doc.get_pages()[&1]);
    let ops = Content::decode(&bytes).expect("operators");
    let mut position = (0., 0.);
    let mut paint = Paint::default();
    let mut stack = Vec::with_capacity(1);
    let mut rect = None;
    let mut sum = 0;
    for op in ops.operations {
        let n = |i: usize| op.operands[i].as_float().expect("number");
        match op.operator.as_str() {
            "q" => stack.push((position, paint.clone())),
            "Q" => (position, paint) = stack.pop().expect("save"),
            "cm" => {
                position.0 += n(4);
                position.1 += n(5);
            }
            "rg" if pixels.is_some() => {
                paint.set_color(tiny_skia::Color::from_rgba(n(0), n(1), n(2), 1.).expect("color"));
            }
            "re" => {
                sum += position.0 as u32 + position.1 as u32;
                if pixels.is_some() {
                    rect = Rect::from_xywh(
                        position.0 + n(0),
                        842. - position.1 - n(1) - n(3),
                        n(2),
                        n(3),
                    );
                }
            }
            "f" => {
                if let Some(p) = pixels.as_deref_mut() {
                    p.fill_rect(
                        rect.take().expect("rectangle"),
                        &paint,
                        Transform::identity(),
                        None,
                    );
                }
            }
            _ => {}
        }
    }
    sum
}
fn draw(doc: &Reference) -> Pixmap {
    let mut image = Pixmap::new(595, 842).expect("allocate");
    image.fill(tiny_skia::Color::WHITE);
    reference(doc, Some(&mut image));
    image
}
fn main() {
    pdfc_bench::check_industry_refs();
    let mut h = Harness::from_args();
    #[cfg(feature = "industry-refs")]
    let pdfium = load_pdfium();
    #[cfg(feature = "industry-refs")]
    let has_pdfium = pdfium.is_some();
    #[cfg(not(feature = "industry-refs"))]
    let has_pdfium = false;
    let bytes = grid();
    let doc = Document::load(&bytes).expect("load");
    let other = Reference::load_mem(&bytes).expect("load");
    let ours_sum = ours(&doc);
    assert_eq!(ours_sum, reference(&other, None));
    let ours_grid = pdfc_render::render_page(&doc, 1, 1.).expect("render");
    assert_eq!(ours_grid.data(), draw(&other).data());

    #[cfg(feature = "industry-refs")]
    let pdfium_grid_doc = pdfium.as_ref().map(|p| {
        p.load_pdf_from_byte_slice(&bytes, None)
            .expect("pdfium load")
    });
    #[cfg(feature = "industry-refs")]
    let pdfium_grid_page = pdfium_grid_doc
        .as_ref()
        .map(|d| d.pages().get(0).expect("pdfium page 0"));
    #[cfg(feature = "industry-refs")]
    if let Some(page) = pdfium_grid_page.as_ref() {
        assert_eq!(pdfium_walk_grid(page), ours_sum, "pdfium walk sum");
        assert_eq!(
            pdfium_render_grid(page),
            ours_grid.data(),
            "pdfium render grid pixels"
        );
    }

    {
        let mut g = h.group("walk/grid-900");
        g.ours("pdfc-content", || ours(&doc));
        #[cfg(feature = "industry-refs")]
        if let Some(page) = pdfium_grid_page.as_ref() {
            g.reference("pdfium", || pdfium_walk_grid(page));
        }
        g.context("lopdf", || reference(&other, None));
    }
    {
        let mut g = h.group("render/grid-900");
        g.ours("pdfc-render", || {
            pdfc_render::render_page(&doc, 1, 1.).expect("render")
        });
        #[cfg(feature = "industry-refs")]
        if let Some(page) = pdfium_grid_page.as_ref() {
            g.reference("pdfium", || pdfium_render_grid(page));
        }
        g.context("lopdf + tiny-skia", || draw(&other));
    }
    #[cfg(feature = "industry-refs")]
    {
        drop(pdfium_grid_page);
        drop(pdfium_grid_doc);
    }

    {
        let bytes = rich_page();
        let doc = Document::load(&bytes).expect("load");
        let page = pdfc_render::render_page(&doc, 1, 1.).expect("render");
        let inked = page.data().as_chunks::<4>().0.iter();
        assert!(inked.filter(|px| px[..3] != [255; 3]).count() > 595 * 842 / 2);
        #[cfg(feature = "industry-refs")]
        let pdfium_doc = pdfium.as_ref().map(|p| {
            p.load_pdf_from_byte_slice(&bytes, None)
                .expect("pdfium load")
        });
        #[cfg(feature = "industry-refs")]
        let pdfium_page = pdfium_doc
            .as_ref()
            .map(|d| d.pages().get(0).expect("pdfium page 0"));
        let mut g = h.group("render/images-icc-transparency");
        g.ours("pdfc-render", || {
            pdfc_render::render_page(&doc, 1, 1.).expect("render")
        });
        #[cfg(feature = "industry-refs")]
        if let Some(page) = pdfium_page.as_ref() {
            g.reference("pdfium", || pdfium_render_grid(page));
        }
    }

    let grid_rgb = draw(&other)
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|px| [px[0], px[1], px[2]])
        .collect::<Vec<_>>();
    for engine in ENGINES {
        let mut group = h.group(format!("render/grid-900/{engine}"));
        let quick = group.is_quick();
        group.ours("pdfc-render", || {
            pdfc_render::render_page(&doc, 1, 1.).expect("render")
        });
        add_external(
            &mut group,
            engine,
            external_is_target(engine, has_pdfium),
            || external(engine, "grid", &bytes, &grid_rgb, quick),
        );
    }
    let bytes = text_pdf(1, true);
    let doc = Document::load(&bytes).expect("load");
    let other = Reference::load_mem(&bytes).expect("load");
    let text = || pdfc_text::extract_text(&doc, 1).expect("text");
    let baseline = || other.extract_text(&[1]).expect("text");
    assert_eq!(
        text().replace('\n', "").trim_end(),
        baseline().replace('\n', "").trim_end()
    );
    #[cfg(feature = "industry-refs")]
    let pdfium_text_doc = pdfium.as_ref().map(|p| {
        p.load_pdf_from_byte_slice(&bytes, None)
            .expect("pdfium load")
    });
    #[cfg(feature = "industry-refs")]
    let pdfium_text_page = pdfium_text_doc
        .as_ref()
        .map(|d| d.pages().get(0).expect("pdfium page 0"));
    #[cfg(feature = "industry-refs")]
    if let Some(page) = pdfium_text_page.as_ref() {
        let pd_text = page
            .text()
            .expect("pdfium text")
            .all()
            .replace("\r\n", "\n");
        assert_eq!(pd_text.trim_end(), text().trim_end(), "pdfium text parity");
    }
    {
        let mut g = h.group("extract/45-lines");
        g.ours("pdfc-text", text);
        #[cfg(feature = "industry-refs")]
        if let Some(page) = pdfium_text_page.as_ref() {
            g.reference("pdfium", || page.text().expect("pdfium text").all());
        }
        g.context("lopdf", baseline);
    }
    #[cfg(feature = "industry-refs")]
    {
        drop(pdfium_text_page);
        drop(pdfium_text_doc);
    }
    let expected = text();
    assert_eq!(expected.lines().count(), 45);
    let first = &pdfc_text::extract_page(&doc, 1).expect("positions")[0];
    assert!((first.matrix.e - 72.).abs() < 0.01 && (first.matrix.f - 760.).abs() < 0.01);
    for engine in ENGINES {
        let mut group = h.group(format!("extract/45-lines/{engine}"));
        let quick = group.is_quick();
        group.ours("pdfc-text", text);
        add_external(
            &mut group,
            engine,
            external_is_target(engine, has_pdfium),
            || external(engine, "text", &bytes, expected.as_bytes(), quick),
        );
    }
    font_checks(&mut h, &bytes);
    h.finish();
}

const ENGINES: [&str; 3] = ["PyMuPDF", "PDFium", "pdf.js"];

/// Whether an external engine is the target for a workload. `PDFium` is the
/// target; its Python build stands in only where the in-process `PDFium` row
/// (`pdfium`) is absent. `PyMuPDF` and `pdf.js` are context rows.
fn external_is_target(engine: &str, has_inprocess_pdfium: bool) -> bool {
    engine == "PDFium" && !has_inprocess_pdfium
}

fn add_external(
    group: &mut pdfc_bench::harness::Group<'_>,
    engine: &str,
    is_target: bool,
    measure: impl FnOnce() -> Option<f64>,
) {
    if is_target {
        group.reference_external(engine, measure);
    } else {
        group.context_external(engine, measure);
    }
}
fn external(engine: &str, mode: &str, bytes: &[u8], expected: &[u8], quick: bool) -> Option<f64> {
    use std::{
        io::Write as _,
        process::{Command, Stdio},
    };
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let (bin, file) = if engine == "pdf.js" {
        ("node".to_owned(), "reading.cjs")
    } else {
        let python = std::env::var("PDFC_PYTHON").unwrap_or_else(|_| {
            let venv = format!("{manifest_dir}/.venv/bin/python");
            if std::path::Path::new(&venv).is_file() {
                venv
            } else {
                "python3".into()
            }
        });
        (python, "reading.py")
    };
    let mut cmd = Command::new(bin);
    cmd.arg(format!("{manifest_dir}/helpers/{file}"))
        .args([engine, mode, if quick { "4" } else { "20" }])
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("NODE_PATH", format!("{manifest_dir}/node_modules"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    let mut child = cmd.spawn().ok()?;
    child.stdin.take()?.write_all(bytes).ok()?;
    let output = child.wait_with_output().ok()?;
    if !output.status.success() {
        return None;
    }
    let split = output.stdout.iter().position(|b| *b == b'\n')?;
    let header = std::str::from_utf8(&output.stdout[..split]).ok()?;
    let mut fields = header.split_ascii_whitespace();
    let time = fields.next()?.parse().ok()?;
    let actual = &output.stdout[split + 1..];
    match mode {
        "text" => {
            let x = fields.next()?.parse::<f32>().ok()?;
            let y = fields.next()?.parse::<f32>().ok()?;
            assert!(
                (x - 72.).abs() < 0.1 && (y - 760.).abs() < 0.1,
                "{engine} origin {x} {y}"
            );
            let text = std::str::from_utf8(actual)
                .expect("text")
                .replace("\r\n", "\n");
            assert_eq!(
                text.trim_end(),
                std::str::from_utf8(expected).expect("expected"),
                "{engine} text"
            );
        }
        "grid" => assert!(actual == expected, "{engine} grid pixels"),
        _ => compare_ink(engine, expected, actual),
    }
    Some(time)
}
fn compare_ink(engine: &str, a: &[u8], b: &[u8]) {
    assert_eq!(a.len(), 595 * 842 * 3);
    assert_eq!(a.len(), b.len());
    for row in 0..45 {
        let bounds = |image: &[u8]| {
            let y = 82 + row * 15;
            let mut left = 595;
            let mut right = 0;
            let mut count = 0;
            for (i, p) in image[(y - 11) * 595 * 3..(y + 4) * 595 * 3]
                .as_chunks::<3>()
                .0
                .iter()
                .enumerate()
            {
                if p[0] < 200 {
                    left = left.min(i % 595);
                    right = right.max(i % 595);
                    count += 1;
                }
            }
            (left, right, count)
        };
        let (l, r, n) = bounds(a);
        let (x, z, m) = bounds(b);
        assert!(
            l.abs_diff(x) <= 2
                && r.abs_diff(z) <= 5
                && n > 300
                && m > 300
                && n < 2 * m
                && m < 2 * n,
            "{engine} row {row}: {l} {r} {n} vs {x} {z} {m}"
        );
    }
}
fn font_checks(h: &mut Harness, bytes: &[u8]) {
    let root = std::env::var("PDFC_FONT_DIR")
        .unwrap_or_else(|_| "/System/Library/Fonts/Supplemental".into());
    for (base, file) in [
        ("Helvetica", "Arial"),
        ("Times-Roman", "Times New Roman"),
        ("Courier", "Courier New"),
    ] {
        let Ok(font) = std::fs::read(format!("{root}/{file}.ttf")) else {
            eprintln!("skipped {base}: {file}.ttf unavailable");
            continue;
        };
        let mut doc = Document::load(bytes).expect("fixture");
        let id = doc
            .objects
            .iter()
            .find(|(_, o)| o.as_dict().is_ok_and(|d| d.has(b"BaseFont")))
            .expect("font")
            .0
            .to_owned();
        doc.get_dictionary_mut(id)
            .expect("font")
            .set("BaseFont", Object::name(base));
        let pdf = doc.save();
        let doc = Document::load(&pdf).expect("load");
        let draw = || {
            pdfc_render::render_with_fonts(
                &doc,
                1,
                1.,
                &[(base.as_bytes(), &font)],
                pdfc_raster::Color::WHITE,
            )
            .expect("font render")
        };
        let rgb = draw().to_rgb8([255; 3]);
        compare_ink(base, &rgb, &rgb);
        for engine in ENGINES {
            let mut group = h.group(format!("render/{base}/{engine}"));
            let quick = group.is_quick();
            group.ours("pdfc-render", draw);
            add_external(
                &mut group,
                engine,
                external_is_target(engine, false),
                || external(engine, "font", &pdf, &rgb, quick),
            );
        }
    }
}
