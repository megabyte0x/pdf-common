//! Helpers shared by the integration tests: a deck using every feature,
//! a reader for the parts of a written package, and an XML
//! well-formedness checker.
#![allow(
    clippy::unreadable_literal,
    clippy::case_sensitive_file_extension_comparisons,
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic
)]

use std::collections::BTreeMap;

use pdfc_pptx::*;

/// A tiny valid PNG of `w` x `h` pixels (solid colour, stored deflate).
pub(crate) fn png(w: u32, h: u32) -> Vec<u8> {
    let mut raw = Vec::new();
    for y in 0..h {
        raw.push(0u8);
        for x in 0..w {
            raw.extend_from_slice(&[(x * 7) as u8, (y * 5) as u8, 128, 255]);
        }
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8; 4], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let crc = pdfc_flate_crc(&out[start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    };
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &zlib_stored(&raw));
    chunk(b"IEND", &[]);
    out
}

fn pdfc_flate_crc(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let chunks: Vec<&[u8]> = if data.is_empty() {
        vec![&[]]
    } else {
        data.chunks(65_535).collect()
    };
    for (i, c) in chunks.iter().enumerate() {
        out.push(u8::from(i + 1 == chunks.len()));
        out.extend_from_slice(&(c.len() as u16).to_le_bytes());
        out.extend_from_slice(&(!(c.len() as u16)).to_le_bytes());
        out.extend_from_slice(c);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    out.extend_from_slice(&((b << 16) | a).to_be_bytes());
    out
}

/// A deck exercising every feature.
pub(crate) fn kitchen_sink() -> Presentation {
    let mut pres = Presentation::with_size(SlideSize::WIDESCREEN);
    pres.metadata = Metadata {
        title: Some("Kitchen <sink> & \"friends\"".into()),
        author: Some("Tester".into()),
        subject: Some("All features".into()),
        company: Some("Example Co".into()),
        keywords: Some("a, b".into()),
        revision: Some(3),
        created: Some(Timestamp {
            year: 2026,
            month: 12,
            day: 1,
            hour: 9,
            minute: 30,
            second: 0,
        }),
    };
    let logo = ImageData::new(png(40, 20)).unwrap();
    let master = SlideMaster::new("Branded")
        .background(Background::Color(Color::from_u32(0xF4F6FA)))
        .object(Object::Shape(
            Shape::new(ShapeType::Rect, Rect::percent(0.0, 0.0, 100.0, 4.0))
                .fill(Fill::solid(Color::from_u32(0x203864))),
        ))
        .unwrap()
        .object(Object::Image(Image::new(
            logo.clone(),
            Rect::inches(12.0, 6.8, 1.0, 0.5),
        )))
        .unwrap()
        .placeholder(
            Placeholder::new(
                "title",
                PlaceholderKind::Title,
                Rect::inches(0.5, 0.3, 12.0, 1.0),
            )
            .font_size(32.0),
        )
        .placeholder(
            Placeholder::new(
                "body",
                PlaceholderKind::Body,
                Rect::inches(0.5, 1.5, 12.0, 5.0),
            )
            .prompt("Body text"),
        )
        .placeholder(Placeholder::new(
            "photo",
            PlaceholderKind::Picture,
            Rect::inches(9.0, 1.5, 3.0, 3.0),
        ))
        .slide_number(SlideNumber::default());
    let branded = pres.define_master(master).unwrap();

    pres.add_section("Intro");
    // 1: rich text.
    let mut s = Slide::new();
    s.add_text(
        Rect::inches(0.5, 0.5, 12.0, 1.0),
        TextBody::plain("Title line\nSecond line")
            .font_size(40.0)
            .bold()
            .color(Color::Scheme(SchemeColor::Accent1)),
    );
    let rich = TextBody::runs([
        Run::new("Bold ").bold(),
        Run::new("italic ").italic(),
        Run::new("under ").underline(Underline::Double),
        Run::new("strike ").strike(Strike::Single),
        Run::new("high").highlight(Color::from_u32(0xFFFF00)),
        Run::new("x").superscript(),
        Run::new("2").subscript(),
        Run::new(" link").hyperlink(Hyperlink::url("https://example.com/?a=1&b=2").tooltip("go")),
        Run::new(" jump").hyperlink(Hyperlink::slide(3)),
        Run::new(" face")
            .font_face("Courier New")
            .font_size(14.0)
            .char_spacing(2.0),
        Run::new(" \u{1}ctl\u{FFFF} <&> \"q\" 'a' — ünï 😀"),
    ])
    .paragraph(Paragraph::text("Bullet one").bullet(Bullet::dot()))
    .paragraph(Paragraph::text("Bullet two").bullet(Bullet::dot()).level(1))
    .paragraph(Paragraph::text("Numbered").bullet(Bullet::numbered()))
    .paragraph(Paragraph::text("Numbered from 5").bullet(Bullet::Number {
        scheme: NumberScheme::RomanUpperPeriod,
        start_at: 5,
    }))
    .paragraph(
        Paragraph::text("Right, spaced")
            .align(Align::Right)
            .line_spacing(Spacing::Points(30.0))
            .space_before(6.0)
            .space_after(6.0),
    )
    .paragraph(
        Paragraph::text("Justified 1.5")
            .align(Align::Justify)
            .line_spacing(Spacing::Multiple(1.5)),
    )
    .margins([10.0, 5.0, 10.0, 5.0])
    .anchor(Anchor::Middle)
    .autofit(Autofit::Shrink);
    s.add_text(Rect::inches(0.5, 1.6, 8.0, 5.0), rich);
    s.add_text(
        Rect::inches(9.0, 1.6, 1.0, 5.0),
        TextBody::plain("Vertical")
            .direction(TextDirection::Vertical270)
            .autofit(Autofit::Resize)
            .wrap(false),
    );
    s.slide_number = Some(SlideNumber::default());
    s.set_notes("Speaker notes line 1\nline 2 <&>");
    pres.add_slide(s).unwrap();

    // 2: shapes and lines.
    let mut s = Slide::new();
    s.set_background(Background::Color(Color::from_u32(0xFFF8E7)));
    for (i, kind) in [
        ShapeType::Rect,
        ShapeType::Ellipse,
        ShapeType::Star5,
        ShapeType::RightArrow,
        ShapeType::Heart,
        ShapeType::FlowChartDecision,
        ShapeType::Cloud,
        ShapeType::Gear9,
    ]
    .into_iter()
    .enumerate()
    {
        let x = 0.3 + (i % 4) as f64 * 3.2;
        let y = 0.5 + (i / 4) as f64 * 2.5;
        s.add_shape(
            Shape::new(kind, Rect::inches(x, y, 2.8, 2.0))
                .fill(Fill::translucent(
                    Color::from_u32(0x4472C4 + i as u32 * 0x101010),
                    20.0,
                ))
                .outline(LineStyle::new(Color::BLACK, 1.5).dash(Dash::DashDot))
                .shadow(Shadow::default())
                .rotate(i as f64 * 15.0)
                .flip(i % 2 == 0, i % 3 == 0)
                .text(format!("Shape {i}"))
                .color(Color::WHITE),
        );
    }
    s.add_shape(
        Shape::new(ShapeType::RoundRect, Rect::inches(0.3, 5.6, 3.0, 1.0))
            .corner_radius(Length::inches(0.3))
            .fill(Fill::solid(Color::from_u32(0x70AD47)))
            .link(Hyperlink::url("https://example.org")),
    );
    s.add_shape(Shape::line(
        Rect::inches(4.0, 6.0, 4.0, 0.0),
        LineStyle::new(Color::from_u32(0xC00000), 3.0)
            .arrows(Some(ArrowHead::Oval), Some(ArrowHead::Triangle)),
    ));
    s.add_shape(
        Shape::line(
            Rect::inches(8.5, 5.5, 3.0, 1.0),
            LineStyle::new(Color::BLACK, 2.0).arrows(None, Some(ArrowHead::Stealth)),
        )
        .flip(false, true),
    );
    pres.add_slide(s).unwrap();

    pres.add_section("Data");
    // 3: images.
    let mut s = Slide::new();
    let wide = ImageData::new(png(64, 32)).unwrap();
    s.add_image(Image::new(wide.clone(), Rect::inches(0.3, 0.3, 3.0, 3.0)));
    s.add_image(Image::new(wide.clone(), Rect::inches(3.5, 0.3, 3.0, 3.0)).sizing(Sizing::Contain));
    s.add_image(
        Image::new(wide.clone(), Rect::inches(6.7, 0.3, 3.0, 3.0))
            .sizing(Sizing::Cover)
            .shape(ImageShape::Ellipse),
    );
    s.add_image(
        Image::new(wide.clone(), Rect::inches(0.3, 3.6, 3.0, 3.0))
            .sizing(Sizing::Crop {
                left_pct: 10.0,
                top_pct: 0.0,
                right_pct: 30.0,
                bottom_pct: 20.0,
            })
            .shape(ImageShape::RoundRect(Length::inches(0.4)))
            .transparency(30.0)
            .rotate(10.0)
            .alt_text("cropped"),
    );
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="50"><rect width="100" height="50" fill="#c00"/></svg>"##;
    let svg = ImageData::svg(svg.to_vec(), Some(png(100, 50).into())).unwrap();
    s.add_image(Image::new(svg, Rect::inches(3.5, 3.6, 3.0, 1.5)).link(Hyperlink::slide(1)));
    let jpeg_like = ImageData::new(png(64, 32)).unwrap(); // same bytes: stored once
    s.add_image(Image::new(jpeg_like, Rect::inches(6.7, 3.6, 2.0, 1.0)));
    s.set_background(Background::Image(logo));
    pres.add_slide(s).unwrap();

    // 4: table with merges, then a long auto-paged one.
    let mut s = Slide::new();
    let header = Cell::new("Merged header")
        .span(3, 1)
        .bold()
        .fill(Fill::solid(Color::from_u32(0x203864)))
        .color(Color::WHITE)
        .align(Align::Center);
    let rows = vec![
        vec![header],
        vec![
            Cell::new("Tall").span(1, 2).anchor(Anchor::Middle),
            Cell::new("b1"),
            Cell::new("c1").border(Border::new(Color::from_u32(0xFF0000), 2.0)),
        ],
        vec![
            Cell::new("b2").italic(),
            Cell::new("c2").fill(Fill::solid(Color::from_u32(0xEEEEEE))),
        ],
        vec![Cell::new("a3"), Cell::new("b3 & c3").span(2, 1)],
    ];
    let mut t = Table::new(Rect::inches(0.5, 0.5, 8.0, 2.0), rows)
        .col_widths(vec![
            Length::inches(2.0),
            Length::inches(3.0),
            Length::inches(3.0),
        ])
        .border(Border::new(Color::from_u32(0x999999), 1.0))
        .font_size(14.0);
    t.margins_pt = Some([4.0, 2.0, 4.0, 2.0]);
    s.add_table(t);
    pres.add_slide(s).unwrap();

    let mut s = Slide::new();
    let mut rows = vec![vec![
        Cell::new("#").bold(),
        Cell::new("Name").bold(),
        Cell::new("Value").bold(),
    ]];
    for i in 0..60 {
        rows.push(vec![
            Cell::new(i.to_string()),
            Cell::new(format!("Item {i}")),
            Cell::new(format!("{}", i * 37 % 101)),
        ]);
    }
    s.add_table(
        Table::new(Rect::inches(0.5, 1.0, 12.0, 5.0), rows)
            .font_size(12.0)
            .border(Border::new(Color::BLACK, 0.5))
            .auto_page(AutoPage {
                repeat_header_rows: 1,
                ..AutoPage::default()
            }),
    );
    s.add_text(Rect::inches(0.5, 0.2, 12.0, 0.6), "Long table");
    pres.add_slide(s).unwrap();

    pres.add_section("Charts");
    let rect = |i: usize| {
        Rect::inches(
            0.3 + (i % 3) as f64 * 4.3,
            0.3 + (i / 3) as f64 * 3.6,
            4.1,
            3.4,
        )
    };
    let mut s = Slide::new();
    let cats = ["Q1", "Q2", "Q3", "Q4"];
    let series = || {
        [
            Series::new("North", vec![10.0, 12.5, 9.0, 14.0]).color(Color::from_u32(0x4472C4)),
            Series::new("South", vec![7.0, f64::NAN, 11.0, 13.0]),
        ]
    };
    let mut col = Chart::new(ChartKind::Column, rect(0))
        .categories(cats)
        .title("Column");
    for se in series() {
        col = col.series(se);
    }
    col.show_values = true;
    col.value_axis_title = Some("Units".into());
    col.category_axis_title = Some("Quarter".into());
    s.add_chart(col);
    let mut bar = Chart::new(ChartKind::Bar, rect(1))
        .categories(cats)
        .title("Stacked bar");
    for se in series() {
        bar = bar.series(se);
    }
    bar.grouping = Grouping::Stacked;
    bar.legend = Some(LegendPosition::Bottom);
    s.add_chart(bar);
    let mut line = Chart::new(ChartKind::Line, rect(2)).categories(cats);
    for se in series() {
        line = line.series(se);
    }
    line.markers = true;
    line.smooth = true;
    line.value_min = Some(0.0);
    line.value_max = Some(20.0);
    s.add_chart(line);
    let mut area = Chart::new(ChartKind::Area, rect(3)).categories(cats);
    for se in series() {
        area = area.series(se);
    }
    area.grouping = Grouping::PercentStacked;
    area.number_format = Some("0%".into());
    s.add_chart(area);
    let mut pie = Chart::new(ChartKind::Pie, rect(4))
        .categories(cats)
        .series(Series::new("Share", vec![1.0, 2.0, 3.0, 4.0]));
    pie.show_percent = true;
    pie.point_colors = vec![Color::from_u32(0xFF0000), Color::from_u32(0x00FF00)];
    s.add_chart(pie);
    let mut dough = Chart::new(ChartKind::Doughnut, rect(5))
        .categories(cats)
        .series(Series::new("Share", vec![4.0, 3.0, 2.0, 1.0]));
    dough.hole_size_pct = Some(60);
    s.add_chart(dough);
    pres.add_slide(s).unwrap();
    let mut s = Slide::new();
    let mut sc = Chart::new(ChartKind::Scatter, Rect::inches(1.0, 1.0, 8.0, 5.0))
        .series(Series::new("y = x^2", vec![0.0, 1.0, 4.0, 9.0, 16.0]));
    sc.x_values = vec![0.0, 1.0, 2.0, 3.0, 4.0];
    sc.markers = true;
    s.add_chart(sc);
    pres.add_slide(s).unwrap();

    // Branded master slide with placeholders.
    let mut s = Slide::with_layout(branded);
    s.add_placeholder_text("title", "Branded title");
    s.add_placeholder_text("body", TextBody::plain("Point one\nPoint two"));
    s.hidden = true;
    pres.add_slide(s).unwrap();
    pres
}

/// The parts of a package, by name.
pub(crate) fn parts(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let zip = pdfc_zip::ZipArchive::new(bytes).expect("zip");
    zip.entries()
        .map(|e| (e.name.clone(), zip.read(e).expect("read")))
        .collect()
}

/// Checks that `text` is well-formed XML: one root, balanced and properly
/// nested tags, quoted attributes without duplicates or raw `<`, and
/// only the five predefined or numeric entity references.
pub(crate) fn check_well_formed(text: &str) -> Result<(), String> {
    let b = text.as_bytes();
    let mut i = 0usize;
    let mut stack: Vec<&str> = Vec::new();
    let mut roots = 0;
    if text.starts_with("<?xml") {
        i = text.find("?>").ok_or("unterminated declaration")? + 2;
    }
    while i < b.len() {
        if b[i] == b'<' {
            if text[i..].starts_with("<!--") {
                i += text[i..].find("-->").ok_or("unterminated comment")? + 3;
                continue;
            }
            let end = i + text[i..].find('>').ok_or("unterminated tag")?;
            let tag = &text[i + 1..end];
            if let Some(name) = tag.strip_prefix('/') {
                let open = stack.pop().ok_or_else(|| format!("stray </{name}>"))?;
                if open != name.trim() {
                    return Err(format!("</{name}> closes <{open}>"));
                }
            } else {
                let self_closing = tag.ends_with('/');
                let body = tag.trim_end_matches('/');
                let name_end = body.find(|c: char| c.is_whitespace()).unwrap_or(body.len());
                let name = &body[..name_end];
                if name.is_empty() || name.contains(['"', '\'', '<', '&']) {
                    return Err(format!("bad tag name in <{tag}>"));
                }
                check_attributes(&body[name_end..])?;
                if stack.is_empty() {
                    roots += 1;
                }
                if !self_closing {
                    stack.push(name);
                }
            }
            i = end + 1;
        } else {
            let end = text[i..].find('<').map_or(b.len(), |e| i + e);
            check_text(&text[i..end])?;
            if stack.is_empty() && !text[i..end].trim().is_empty() {
                return Err("text outside the root".into());
            }
            i = end;
        }
    }
    if !stack.is_empty() {
        return Err(format!("unclosed <{}>", stack.join("><")));
    }
    if roots != 1 {
        return Err(format!("{roots} root elements"));
    }
    Ok(())
}

fn check_attributes(mut s: &str) -> Result<(), String> {
    let mut seen = Vec::new();
    loop {
        s = s.trim_start();
        if s.is_empty() {
            return Ok(());
        }
        let eq = s
            .find('=')
            .ok_or_else(|| format!("attribute without value: {s}"))?;
        let name = s[..eq].trim();
        if seen.contains(&name) {
            return Err(format!("duplicate attribute {name}"));
        }
        seen.push(name);
        let rest = s[eq + 1..].trim_start();
        let q = rest.chars().next().ok_or("missing quote")?;
        if q != '"' && q != '\'' {
            return Err(format!("unquoted attribute {name}"));
        }
        let close = rest[1..].find(q).ok_or("unterminated attribute")? + 1;
        let value = &rest[1..close];
        if value.contains('<') {
            return Err(format!("< in attribute {name}"));
        }
        check_text(value)?;
        s = &rest[close + 1..];
    }
}

fn check_text(s: &str) -> Result<(), String> {
    for c in s.chars() {
        let ok =
            matches!(c, '\t' | '\n' | '\r') || (c >= ' ' && c != '\u{FFFE}' && c != '\u{FFFF}');
        if !ok {
            return Err(format!("forbidden character U+{:04X}", c as u32));
        }
    }
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        let after = &rest[pos + 1..];
        let semi = after.find(';').ok_or("unterminated entity")?;
        let ent = &after[..semi];
        let ok = matches!(ent, "amp" | "lt" | "gt" | "quot" | "apos")
            || ent
                .strip_prefix("#x")
                .is_some_and(|h| u32::from_str_radix(h, 16).is_ok())
            || ent
                .strip_prefix('#')
                .is_some_and(|d| d.parse::<u32>().is_ok());
        if !ok {
            return Err(format!("bad entity &{ent};"));
        }
        rest = &after[semi + 1..];
    }
    Ok(())
}
