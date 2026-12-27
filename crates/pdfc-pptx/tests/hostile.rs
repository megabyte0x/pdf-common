//! Hostile, truncated and random inputs: nothing may panic, every error is
//! a `PptxError`, and whatever is written is still a well-formed package.
#![allow(
    clippy::unreadable_literal,
    clippy::case_sensitive_file_extension_comparisons,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    missing_docs
)]

mod common;

use std::sync::Arc;

use pdfc_pptx::*;

/// A small deterministic generator (xorshift64*).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| (self.next() >> 32) as u8).collect()
    }
}

/// Writes `pres` and checks every XML part is well-formed and free of
/// characters XML 1.0 forbids.
fn assert_valid(pres: &Presentation) {
    let bytes = pres.write().expect("write");
    for (name, data) in common::parts(&bytes) {
        if name.ends_with(".xml") || name.ends_with(".rels") {
            let text = String::from_utf8(data).unwrap_or_else(|_| panic!("{name}: not UTF-8"));
            if let Err(e) = common::check_well_formed(&text) {
                panic!("{name}: {e}");
            }
            assert!(
                !text.chars().any(|c| matches!(c, '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}')),
                "{name}: forbidden character"
            );
        }
    }
}

fn one_object_deck(add: impl FnOnce(&mut Slide)) -> Result<Presentation, PptxError> {
    let mut pres = Presentation::new();
    let mut slide = Slide::new();
    add(&mut slide);
    pres.add_slide(slide)?;
    Ok(pres)
}

#[test]
fn random_bytes_are_rejected_or_written_as_images() {
    let mut rng = Rng(0x5EED);
    let prefixes: [&[u8]; 5] = [
        b"",
        b"\x89PNG\r\n\x1a\n",
        b"\xFF\xD8\xFF",
        b"GIF89a",
        b"<svg",
    ];
    for round in 0..400 {
        let mut data = prefixes[round % prefixes.len()].to_vec();
        let len = (rng.next() % 300) as usize;
        data.extend(rng.bytes(len));
        if let Ok(image) = ImageData::new(data) {
            let pres = one_object_deck(|s| {
                s.add_image(
                    Image::new(image, Rect::inches(1.0, 1.0, 2.0, 2.0)).sizing(Sizing::Contain),
                );
            })
            .unwrap();
            assert_valid(&pres);
        }
    }
}

#[test]
fn truncated_image_headers_do_not_panic() {
    let png = common::png(9, 7);
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
    jpeg.extend_from_slice(b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
    jpeg.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 0x10, 0x00, 0x20, 0x03]);
    jpeg.extend_from_slice(&[
        0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01, 0xFF, 0xD9,
    ]);
    let gif = b"GIF89a\x10\x00\x08\x00\x80\x00\x00\xff\xff\xff\x00\x00\x00;".to_vec();
    for full in [png, jpeg, gif] {
        for cut in 0..full.len() {
            let _ = ImageData::new(full[..cut].to_vec());
        }
        assert!(ImageData::new(full).is_ok());
    }
    // A JPEG whose segment lengths point past the end, or are zero.
    let _ = ImageData::new(vec![0xFF, 0xD8, 0xFF, 0xE1, 0xFF, 0xFF, 0x00]);
    let _ = ImageData::new(vec![0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x00, 0xFF, 0xC0]);
    let _ = ImageData::new([0xFF, 0xD8].repeat(10_000));
}

#[test]
fn hostile_svg_sizes_do_not_panic() {
    let cases = [
        r#"<svg width="1e400" height="-5"/>"#,
        r#"<svg viewBox="NaN NaN inf -inf"/>"#,
        r#"<svg width="99999999999999999999999px" height="0"/>"#,
        r#"<svg width='12' height='"/>"#,
        r#"<svg width="10%" height="3em" viewBox="0 0"/>"#,
        "<svg",
        "<svg width=\"\u{1F600}\" height=\"\u{0}\">",
        r#"<?xml version="1.0"?><!-- <svg width="1"/> --><svg/>"#,
    ];
    for svg in cases {
        let data = ImageData::svg(svg.as_bytes().to_vec(), None);
        if let Ok(data) = data {
            if let Some((w, h)) = data.size_px() {
                assert!(w > 0 && h > 0, "{svg}: zero size");
            }
            let pres = one_object_deck(|s| {
                s.add_image(
                    Image::new(data, Rect::inches(0.0, 0.0, 1.0, 1.0)).sizing(Sizing::Cover),
                );
            })
            .unwrap();
            assert_valid(&pres);
        }
    }
    // A fallback that is not an image is refused.
    let fallback: Arc<[u8]> = Arc::from(&b"not a png"[..]);
    assert!(ImageData::svg(b"<svg width=\"1\" height=\"1\"/>".to_vec(), Some(fallback)).is_err());
}

#[test]
fn non_finite_numbers_are_clamped() {
    let weird = [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        1e300,
        -1e300,
        -0.0,
    ];
    for (i, v) in weird.iter().copied().enumerate() {
        let pres = one_object_deck(|s| {
            let rect = Rect::inches(v, v, v, v);
            let shape = Shape::new(ShapeType::ALL[i * 13 % ShapeType::ALL.len()], rect)
                .rotate(v)
                .fill(Fill::translucent(Color::WHITE, v))
                .outline(LineStyle::new(Color::BLACK, v))
                .corner_radius(Length::points(v))
                .text(TextBody::plain("x").margins([v; 4]))
                .font_size(v)
                .char_spacing(v)
                .line_spacing(Spacing::Points(v));
            s.add_shape(shape);
            s.add_image(
                Image::new(
                    ImageData::new(common::png(2, 2)).unwrap(),
                    Rect::percent(v, v, v, v),
                )
                .sizing(Sizing::Crop {
                    left_pct: v,
                    top_pct: v,
                    right_pct: v,
                    bottom_pct: v,
                })
                .transparency(v)
                .rotate(v),
            );
            let chart = Chart::new(ChartKind::Line, Rect::inches(0.0, 0.0, 4.0, 3.0))
                .categories(["a", "b"])
                .series(Series::new("s", vec![v, 1.0]));
            s.add_chart(chart);
        })
        .unwrap();
        assert_valid(&pres);
    }
}

#[test]
fn markup_and_control_characters_are_escaped() {
    let nasty = "a<b>&c\"d'e]]>\u{0}\u{1}\u{b}\u{1f}\u{fffe}\u{ffff}\u{1F600}\r\n\t</p:sld>";
    let mut pres = Presentation::new();
    pres.metadata = Metadata {
        title: Some(nasty.into()),
        author: Some(nasty.into()),
        subject: Some(nasty.into()),
        company: Some(nasty.into()),
        keywords: Some(nasty.into()),
        ..Metadata::default()
    };
    let master = SlideMaster::new(nasty).placeholder(Placeholder::new(
        nasty,
        PlaceholderKind::Body,
        Rect::inches(1.0, 1.0, 3.0, 1.0),
    ));
    let layout = pres.define_master(master).unwrap();
    pres.add_section(nasty);
    let mut slide = Slide::with_layout(layout);
    slide
        .add_text(Rect::inches(1.0, 1.0, 4.0, 1.0), nasty)
        .add_shape(
            Shape::new(ShapeType::Rect, Rect::inches(0.0, 0.0, 1.0, 1.0))
                .name(nasty)
                .alt_text(nasty)
                .link(Hyperlink::url(nasty).tooltip(nasty)),
        )
        .add_placeholder_text(nasty, nasty)
        .add_chart(
            Chart::new(ChartKind::Bar, Rect::inches(0.0, 0.0, 4.0, 3.0))
                .title(nasty)
                .categories([nasty, nasty])
                .series(Series::new(nasty, vec![1.0, 2.0])),
        )
        .add_table(Table::new(
            Rect::inches(0.0, 3.0, 4.0, 1.0),
            vec![vec![Cell::new(nasty)]],
        ))
        .set_notes(nasty);
    pres.add_slide(slide).unwrap();
    assert_valid(&pres);
}

#[test]
fn hostile_tables_are_rejected_or_written() {
    let rect = Rect::inches(0.5, 0.5, 9.0, 4.0);
    let cases: Vec<Vec<Vec<Cell>>> = vec![
        vec![],
        vec![vec![]],
        vec![vec![Cell::new("a").span(u32::MAX, u32::MAX)]],
        vec![
            vec![Cell::new("a").span(0, 0), Cell::new("b")],
            vec![Cell::new("c")],
        ],
        vec![
            vec![Cell::new("a").span(3, 1)],
            vec![Cell::new("b"); 7],
            vec![],
        ],
        vec![
            vec![Cell::new("a").span(1, 1000)],
            vec![Cell::new("b").span(2, 2)],
        ],
    ];
    for rows in cases {
        let table = Table::new(rect, rows)
            .col_widths(vec![
                Length::inches(f64::NAN),
                Length::emu(i64::MAX),
                Length::emu(i64::MIN),
            ])
            .row_heights(vec![Length::inches(-1.0)])
            .auto_page(AutoPage::default());
        match one_object_deck(|s| {
            s.add_table(table);
        }) {
            Ok(pres) => assert_valid(&pres),
            Err(e) => assert!(
                matches!(
                    e,
                    PptxError::InvalidTable(_) | PptxError::LimitExceeded { .. }
                ),
                "{e}"
            ),
        }
    }
}

#[test]
fn table_cell_limit_holds_before_allocating() {
    let mut pres = Presentation::new();
    pres.limits.max_table_cells = 100;
    let mut slide = Slide::new();
    slide.add_table(Table::new(
        Rect::inches(0.0, 0.0, 4.0, 4.0),
        vec![vec![Cell::new("x").span(1_000_000, 1_000_000)]],
    ));
    assert!(matches!(
        pres.add_slide(slide),
        Err(PptxError::LimitExceeded { .. })
    ));
}

#[test]
fn unknown_references_are_errors() {
    // A layout id from another presentation.
    let mut other = Presentation::new();
    other.define_master(SlideMaster::new("a")).unwrap();
    let foreign = other.define_master(SlideMaster::new("b")).unwrap();
    let mut pres = Presentation::new();
    assert!(matches!(
        pres.add_slide(Slide::with_layout(foreign)),
        Err(PptxError::UnknownLayout(2))
    ));

    let mut slide = Slide::new();
    slide.add_placeholder_text("nope", "text");
    pres.add_slide(slide).unwrap();
    assert!(matches!(
        pres.write(),
        Err(PptxError::UnknownPlaceholder(_))
    ));

    let mut pres = Presentation::new();
    let mut slide = Slide::new();
    slide.add_shape(
        Shape::new(ShapeType::Rect, Rect::inches(0.0, 0.0, 1.0, 1.0)).link(Hyperlink::slide(99)),
    );
    pres.add_slide(slide).unwrap();
    assert!(matches!(pres.write(), Err(PptxError::UnknownSlide(99))));

    let mut pres = Presentation::new();
    let mut slide = Slide::new();
    slide.add_shape(
        Shape::new(ShapeType::Rect, Rect::inches(0.0, 0.0, 1.0, 1.0)).link(Hyperlink::slide(0)),
    );
    pres.add_slide(slide).unwrap();
    assert!(pres.write().is_err());
}

#[test]
fn bad_charts_are_errors() {
    let rect = Rect::inches(0.0, 0.0, 4.0, 3.0);
    let empty = Chart::new(ChartKind::Pie, rect);
    let too_long = Chart::new(ChartKind::Bar, rect)
        .categories(["a"])
        .series(Series::new("s", vec![1.0, 2.0]));
    for chart in [empty, too_long] {
        let mut pres = Presentation::new();
        let mut slide = Slide::new();
        slide.add_chart(chart);
        assert!(matches!(
            pres.add_slide(slide),
            Err(PptxError::InvalidChart(_))
        ));
    }
    let mut pres = Presentation::new();
    pres.limits.max_chart_points = 10;
    let mut slide = Slide::new();
    slide.add_chart(
        Chart::new(ChartKind::Area, rect)
            .categories(vec!["c"; 100])
            .series(Series::new("s", vec![1.0; 100])),
    );
    assert!(matches!(
        pres.add_slide(slide),
        Err(PptxError::LimitExceeded { .. })
    ));
}

#[test]
fn rejected_slide_does_not_consume_media_budget() {
    let mut pres = Presentation::new();
    let png = common::png(8, 8);
    pres.limits.max_media_bytes = png.len();
    let image = Image::new(
        ImageData::new(png).unwrap(),
        Rect::inches(0.0, 0.0, 1.0, 1.0),
    );
    let mut rejected = Slide::new();
    rejected.add_image(image.clone());
    rejected.add_image(image.clone());
    assert!(matches!(
        pres.add_slide(rejected),
        Err(PptxError::LimitExceeded { .. })
    ));
    let mut valid = Slide::new();
    valid.add_image(image);
    assert_eq!(pres.add_slide(valid).unwrap(), 0);
}

#[test]
fn slide_and_size_limits_hold() {
    let mut pres = Presentation::new();
    pres.limits.max_slides = 2;
    pres.add_slide(Slide::new()).unwrap();
    pres.add_slide(Slide::new()).unwrap();
    assert!(matches!(
        pres.add_slide(Slide::new()),
        Err(PptxError::LimitExceeded { .. })
    ));

    // A table that would page onto more slides than allowed.
    let mut pres = Presentation::new();
    pres.limits.max_slides = 3;
    let rows = vec![vec![Cell::new("row")]; 200];
    let mut slide = Slide::new();
    slide.add_table(
        Table::new(Rect::inches(0.5, 0.5, 9.0, 1.0), rows).auto_page(AutoPage::default()),
    );
    assert!(matches!(
        pres.add_slide(slide),
        Err(PptxError::LimitExceeded { .. })
    ));

    let mut pres = Presentation::new();
    pres.limits.max_image_bytes = 10;
    let mut slide = Slide::new();
    slide.add_image(Image::new(
        ImageData::new(common::png(8, 8)).unwrap(),
        Rect::inches(0.0, 0.0, 1.0, 1.0),
    ));
    assert!(matches!(
        pres.add_slide(slide),
        Err(PptxError::LimitExceeded { .. })
    ));

    let mut pres = Presentation::new();
    pres.limits.max_objects_per_slide = 1;
    let mut slide = Slide::new();
    slide
        .add_text(Rect::inches(0.0, 0.0, 1.0, 1.0), "a")
        .add_text(Rect::inches(0.0, 0.0, 1.0, 1.0), "b");
    assert!(matches!(
        pres.add_slide(slide),
        Err(PptxError::LimitExceeded { .. })
    ));

    for (w, h) in [
        (0.0, 5.0),
        (f64::NAN, 5.0),
        (100.0, 5.0),
        (5.0, f64::INFINITY),
        (-3.0, -3.0),
    ] {
        assert!(
            SlideSize::custom(Length::inches(w), Length::inches(h)).is_err(),
            "{w} x {h}"
        );
    }
    assert!(SlideSize::custom(Length::percent(50.0), Length::inches(5.0)).is_err());
}

#[test]
fn deep_and_wide_text_stays_bounded() {
    let mut body = TextBody::new();
    for i in 0..2_000 {
        body = body.paragraph(
            Paragraph::text(format!("p{i}"))
                .level(u8::MAX)
                .bullet(Bullet::numbered()),
        );
    }
    let long_run = "x".repeat(1 << 20);
    let pres = one_object_deck(|s| {
        s.add_text(Rect::inches(0.0, 0.0, 4.0, 4.0), body);
        s.add_text(Rect::inches(0.0, 0.0, 4.0, 4.0), long_run.as_str());
    })
    .unwrap();
    assert_valid(&pres);
}
