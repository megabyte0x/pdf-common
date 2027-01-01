//! Small pages whose pixels are known.
#![allow(clippy::unwrap_used)]
use pdfc_view::{Bitmap, Document, Error, RenderOptions};
use std::fmt::Write;
use std::sync::Arc;
use std::time::Duration;

/// A page of 100 by 100 points. `objects` are numbered from 5 on; without
/// `table` there is no cross-reference table.
fn file(resources: &str, content: &str, objects: &[&str], table: bool) -> Vec<u8> {
    let stream = format!(
        "<< /Length {} >>\nstream\n{content}\nendstream",
        content.len()
    );
    let page = format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /Resources << {resources} >> >>"
    );
    let first = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &page,
        &stream,
    ];
    let mut out = String::from("%PDF-1.7\n");
    let mut places = Vec::new();
    for (i, o) in first.iter().chain(objects).enumerate() {
        places.push(out.len());
        write!(out, "{} 0 obj\n{o}\nendobj\n", i + 1).unwrap();
    }
    let at = out.len();
    let n = places.len() + 1;
    if table {
        write!(out, "xref\n0 {n}\n0000000000 65535 f \n").unwrap();
        for p in places {
            writeln!(out, "{p:010} 00000 n ").unwrap();
        }
    }
    write!(
        out,
        "trailer\n<< /Size {n} /Root 1 0 R >>\nstartxref\n{at}\n%%EOF\n"
    )
    .unwrap();
    out.into_bytes()
}

fn draw(file: Vec<u8>, side: u32, options: &RenderOptions) -> Bitmap {
    let doc = Arc::new(Document::open(file).unwrap());
    let page = doc.page(1).unwrap();
    doc.render(&page, side, side, options).unwrap()
}

fn plain(resources: &str, content: &str, objects: &[&str]) -> Bitmap {
    draw(
        file(resources, content, objects, true),
        100,
        &RenderOptions::default(),
    )
}

/// The pixel at `x`, `y` points from the lower left corner.
fn at(image: &Bitmap, x: u32, y: u32) -> [u8; 3] {
    let scale = image.width / 100;
    let row = image.height - 1 - y * scale;
    let i = (row * image.width + x * scale) as usize * 3;
    [image.rgb[i], image.rgb[i + 1], image.rgb[i + 2]]
}

const WHITE: [u8; 3] = [255; 3];
const RED: [u8; 3] = [255, 0, 0];

#[test]
fn fills_what_is_inside() {
    let image = plain(
        "",
        "1 0 0 rg 10 10 30 30 re f 0 0 1 rg 50 50 m 90 50 l 90 90 l h f",
        &[],
    );
    assert_eq!(at(&image, 10, 10), RED);
    assert_eq!(at(&image, 39, 39), RED);
    assert_eq!(at(&image, 40, 39), WHITE);
    assert_eq!(at(&image, 85, 55), [0, 0, 255]);
    assert_eq!(at(&image, 55, 85), WHITE);
}

#[test]
fn covers_parts_of_pixels() {
    let image = plain("", "10.5 10 20 20 re f", &[]);
    let edge = at(&image, 10, 15)[0];
    assert!((126..=129).contains(&edge), "{edge}");
}

#[test]
fn even_odd_leaves_holes() {
    let content = "1 0 0 rg 10 10 80 80 re 30 30 40 40 re f*";
    let image = plain("", content, &[]);
    assert_eq!(at(&image, 50, 50), WHITE);
    assert_eq!(at(&image, 20, 50), RED);
}

#[test]
fn clips_and_restores() {
    let content = "q 20 20 20 20 re W n 1 0 0 rg 0 0 100 100 re f Q 0 1 0 rg 60 60 20 20 re f";
    let image = plain("", content, &[]);
    assert_eq!(at(&image, 25, 25), RED);
    assert_eq!(at(&image, 50, 50), WHITE);
    assert_eq!(at(&image, 65, 65), [0, 255, 0]);
}

#[test]
fn blends_with_what_is_there() {
    let states = "/ExtGState << /M << /BM /Multiply >> /H << /ca 0.5 >> >>";
    let content =
        "1 1 0 rg 0 0 50 100 re f /M gs 0 1 1 rg 0 0 100 50 re f /H gs 0 g 60 60 20 20 re f";
    let image = plain(states, content, &[]);
    assert_eq!(at(&image, 25, 25), [0, 255, 0]);
    assert_eq!(at(&image, 75, 25), [0, 255, 255]);
    let half = at(&image, 70, 70)[0];
    assert!((126..=129).contains(&half), "{half}");
}

#[test]
fn tiles_a_pattern() {
    let tile = "<< /Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] \
                /XStep 20 /YStep 20 /Resources << >> /Length 23 >>\nstream\n1 0 0 rg 0 0 10 10 re f\nendstream";
    let content = "/Pattern cs /P scn 0 0 100 100 re f";
    let image = plain("/Pattern << /P 5 0 R >>", content, &[tile]);
    for i in 0..5 {
        assert_eq!(at(&image, 20 * i + 5, 45), RED);
        assert_eq!(at(&image, 20 * i + 15, 45), WHITE);
    }
}

#[test]
fn draws_an_image() {
    let content = "q 40 0 0 40 10 10 cm BI /W 2 /H 1 /BPC 8 /CS /G /F /AHx ID 00FF> EI Q";
    let image = plain("", content, &[]);
    assert_eq!(at(&image, 15, 30), [0; 3]);
    assert_eq!(at(&image, 45, 30), WHITE);
}

#[test]
fn reads_a_file_without_its_table() {
    let made = file("", "1 0 0 rg 10 10 30 30 re f", &[], false);
    let image = draw(made, 100, &RenderOptions::default());
    assert_eq!(at(&image, 20, 20), RED);
}

#[test]
fn threads_make_no_difference() {
    let mut content = String::new();
    for i in 0..500 {
        let (x, y) = (i * 37 % 100, i * 61 % 100);
        writeln!(
            content,
            "0.{} 0.3 0.{} rg {x} {y} 7.3 4.1 re f",
            i % 10,
            i % 7
        )
        .unwrap();
    }
    let with = |threads| {
        let options = RenderOptions {
            threads,
            ..RenderOptions::default()
        };
        draw(file("", &content, &[], true), 300, &options)
    };
    let one = with(1);
    assert_eq!(one, with(2));
    assert_eq!(one, with(7));
}

// Shapes that share their borders leave nothing between them once each pixel
// is looked at in many places.
#[test]
fn refining_closes_seams() {
    let mut content = String::from("0 g\n");
    let edge = |i: i32| {
        let t = f64::from(i) / 600.0 * std::f64::consts::TAU;
        [50.0 + 90.0 * t.cos(), 50.0 + 90.0 * t.sin()]
    };
    for i in 0..600 {
        let ([ax, ay], [bx, by]) = (edge(i), edge(i + 1));
        writeln!(content, "50 50 m {ax:.4} {ay:.4} l {bx:.4} {by:.4} l f").unwrap();
    }
    let made = file("", &content, &[], true);
    let options = RenderOptions {
        refine: Some(Duration::from_secs(60)),
        ..RenderOptions::default()
    };
    let image = draw(made, 100, &options);
    // In the middle the shapes are narrower than the places that are looked
    // at.
    for (i, v) in image.rgb.iter().enumerate() {
        let (x, y) = (i / 3 % 100, i / 300);
        assert!(
            *v == 0 || x.abs_diff(50).max(y.abs_diff(50)) < 15,
            "{v} at {x}, {y}"
        );
    }
}

/// Two patterns for the objects 5 and 6: tiles much smaller than a pixel,
/// turned, filled with others.
fn small_tiles() -> [String; 2] {
    let outer = "/Pattern cs /Q scn 0 0 3 3 re f";
    let inner = "0 0 1 rg 0 0 0.35 0.7 re f";
    let tile = |step: f64, matrix: &str, resources: &str, content: &str| {
        format!(
            "<< /Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 {step} {step}] \
             /XStep {step} /YStep {step} /Matrix [{matrix}] /Resources << {resources} >> /Length {} >>\n\
             stream\n{content}\nendstream",
            content.len()
        )
    };
    [
        tile(
            6.0,
            "0.8 0.6 -0.6 0.8 1.3 2.1",
            "/Pattern << /Q 6 0 R >>",
            outer,
        ),
        tile(0.7, "0.6 0.3 -0.3 0.6 0.4 0.7", "", inner),
    ]
}

// Tiles much smaller than a pixel, turned and one inside of the other, give
// the color of what they cover on average.
#[test]
fn refined_small_tiles_keep_their_color() {
    let [first, second] = small_tiles();
    let content = "/Pattern cs /P scn 0 0 100 100 re f";
    let options = RenderOptions {
        refine: Some(Duration::from_secs(60)),
        ..RenderOptions::default()
    };
    let made = file("/Pattern << /P 5 0 R >>", content, &[&first, &second], true);
    let image = draw(made, 100, &options);
    // A quarter of the page is covered by tiles that are half blue.
    let sum = |c: usize| -> f64 {
        let all = image.rgb.iter().skip(c).step_by(3);
        all.map(|v| f64::from(*v)).sum::<f64>() / 10_000.0
    };
    for (c, wanted) in [(0, 255.0 * 0.875), (1, 255.0 * 0.875), (2, 255.0)] {
        assert!((sum(c) - wanted).abs() < 1.5, "{c}: {}", sum(c));
    }
}

/// How much of the ink of black shapes is on a page, in pixels of `side`.
fn ink(content: &str, side: u32, refine: bool) -> f64 {
    let options = RenderOptions {
        refine: refine.then_some(Duration::from_secs(60)),
        ..RenderOptions::default()
    };
    // Pages with such tiles are refined. Nothing is left of them.
    let [first, second] = small_tiles();
    let hidden = "/Pattern cs /P scn 0 0 9 9 re f 1 g 0 0 9 9 re f 0 g 0 G";
    let content = format!("{hidden} {content}");
    let made = file(
        "/Pattern << /P 5 0 R >>",
        &content,
        &[&first, &second],
        true,
    );
    let image = draw(made, side, &options);
    let dark = image.rgb.iter().step_by(3);
    dark.map(|v| 1.0 - f64::from(*v) / 255.0).sum()
}

// Curves are drawn as short lines, and with many samples it has to be seen
// that these do not cut the same bit off each of them.
#[test]
fn refined_curves_keep_their_size() {
    let mut content = String::new();
    // Circles of 3 points across, close together and many times over each
    // other, so that the page is refined.
    for i in 0..400 {
        let (x, y) = (
            f64::from(i % 20) * 4.93 + 2.5,
            f64::from(i / 20) * 4.87 + 2.5,
        );
        let (r, k) = (1.5, 1.5 * 0.552_284_75);
        for _ in 0..12 {
            write!(
                content,
                "{} {y} m {} {} {} {} {x} {} c {} {} {} {} {} {y} c \
                 {} {} {} {} {x} {} c {} {} {} {} {} {y} c f ",
                x + r,
                x + r,
                y + k,
                x + k,
                y + r,
                y + r,
                x - k,
                y + r,
                x - r,
                y + k,
                x - r,
                x - r,
                y - k,
                x - k,
                y - r,
                y - r,
                x + k,
                y - r,
                x + r,
                y - k,
                x + r,
            )
            .unwrap();
        }
    }
    let wanted = 400.0 * std::f64::consts::PI * 1.5 * 1.5;
    let found = ink(&content, 100, true);
    assert!((found / wanted - 1.0).abs() < 0.002, "{found} of {wanted}");
}

// A thin line that goes there and back again is no darker than one.
#[test]
fn refined_thin_lines_count_once() {
    let mut content = String::from("0.2 w ");
    for i in 0..100 {
        let x = f64::from(i) * 0.987 + 0.4;
        for _ in 0..8 {
            write!(content, "{x} 10 m {x} 50 l {x} 90 l {x} 50 l {x} 10 l S ").unwrap();
        }
    }
    let found = ink(&content, 100, true);
    assert!((found - 1600.0).abs() < 40.0, "{found}");
}

// Rows with thousands of edges are counted on a grid.
#[test]
fn a_shape_of_thousands_of_edges_has_its_size() {
    let mut content = String::new();
    for i in 0..4000 {
        let x = f64::from(i) * 0.025;
        write!(
            content,
            "{x} 10 m {} 10 l {} 90 l {} 90 l h ",
            x + 0.01,
            x + 0.017,
            x + 0.007
        )
        .unwrap();
    }
    content.push('f');
    let found = ink(&content, 100, false);
    assert!((found / 3200.0 - 1.0).abs() < 0.004, "{found}");
    // What is inside 65,536 times is inside.
    let content = format!("{}f", "20 20 30 30 re ".repeat(65_536));
    assert!((ink(&content, 100, false) - 900.0).abs() < 0.5);
}

#[test]
fn an_image_is_used_again() {
    let doc = Arc::new(Document::open(file("", "1 0 0 rg 10 10 30 30 re f", &[], true)).unwrap());
    let page = doc.page(1).unwrap();
    let options = RenderOptions::default();
    let fresh = doc.render(&page, 100, 100, &options).unwrap();
    let mut used = Bitmap {
        width: 100,
        height: 100,
        rgb: vec![7; 90_000],
    };
    doc.render_into(&page, &mut used, &options).unwrap();
    assert_eq!(used, fresh);
    (used.width, used.height) = (0, 5);
    assert_eq!(
        doc.render_into(&page, &mut used, &options),
        Err(Error::PageSize)
    );
}

#[test]
fn damage_is_no_reason_to_panic() {
    let whole = file(
        "",
        "q 1 0 0 rg 10 10 30 30 re f Q (text) Tj [1 2",
        &[],
        true,
    );
    for cut in (0..whole.len()).step_by(7) {
        if let Ok(doc) = Document::open(whole[..cut].to_vec()) {
            let doc = Arc::new(doc);
            if let Ok(page) = doc.page(1) {
                let _ = doc.render(&page, 20, 20, &RenderOptions::default());
            }
        }
    }
}

#[test]
fn many_pages_are_the_same_as_one() {
    let content = "1 0 0 rg 10 10 30.3 30 re f 0 0 1 RG 5 w 60 60 m 90 80 l S";
    let doc = Arc::new(Document::open(file("", content, &[], true)).unwrap());
    let options = RenderOptions {
        scale: Some(1.5),
        ..RenderOptions::default()
    };
    let alone = doc
        .render(&doc.page(1).unwrap(), 150, 150, &options)
        .unwrap();
    for threads in [1, 3] {
        let seen = std::sync::Mutex::new((0, 0));
        let options = RenderOptions {
            threads,
            ..RenderOptions::default()
        };
        doc.render_pages(&[1, 1, 2, 1, 1], 1.5, &options, |number, drawn| {
            let mut seen = seen.lock().unwrap();
            if let Ok(image) = drawn {
                assert_eq!((number, image), (1, &alone));
                seen.0 += 1;
            } else {
                assert_eq!(number, 2);
                seen.1 += 1;
            }
        });
        assert_eq!(*seen.lock().unwrap(), (4, 1));
    }
}

#[test]
fn an_exact_scale_leaves_the_rest_white() {
    let options = RenderOptions {
        scale: Some(0.5),
        ..RenderOptions::default()
    };
    let image = draw(file("", "0 g 0 0 100 100 re f", &[], true), 60, &options);
    for (i, v) in image.rgb.iter().enumerate() {
        let (x, y) = (i / 3 % 60, i / 180);
        assert_eq!(*v, if x < 50 && y < 50 { 0 } else { 255 }, "{x}, {y}");
    }
}

#[test]
fn a_rule_thinner_than_a_pixel_shows() {
    let rule = |h: f64| {
        let content = format!(
            "0 g q 80 0 0 {h} 10 50.4 cm BI /W 8 /H 1 /IM true /D [1 0] /F /AHx ID FF> EI Q"
        );
        plain("", &content, &[])
    };
    assert_eq!(at(&rule(0.2), 50, 50), [0; 3]);
    assert_eq!(at(&rule(0.2), 50, 51), WHITE);
}

#[test]
fn rings_are_hollow() {
    // A circle of four curves, stroked: its middle stays paper.
    let content = "0 G 10 w 80 50 m 80 66.57 66.57 80 50 80 c 33.43 80 20 66.57 20 50 c \
        20 33.43 33.43 20 50 20 c 66.57 20 80 33.43 80 50 c s";
    let image = plain("", content, &[]);
    for (x, y) in [(80, 50), (50, 80), (20, 50), (50, 20), (71, 71), (29, 29)] {
        assert_eq!(at(&image, x, y), [0; 3], "{x}, {y}");
    }
    for (x, y) in [(50, 50), (50, 70), (32, 50), (90, 90), (88, 50)] {
        assert_eq!(at(&image, x, y), WHITE, "{x}, {y}");
    }
}

#[test]
fn a_group_leaves_nothing_behind_for_the_next() {
    let group = |content: &str| {
        format!(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] /Group << /S /Transparency >> \
             /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        )
    };
    let (a, b) = (
        group("1 0 0 rg 10 10 20 20 re f"),
        group("0 0 1 rg 60 60 20 20 re f"),
    );
    let image = plain(
        "/XObject << /A 5 0 R /B 6 0 R >> /ExtGState << /H << /ca 0.5 >> >>",
        "/H gs /A Do /B Do /B Do",
        &[&a, &b],
    );
    assert_eq!(at(&image, 20, 20), [255, 128, 128]);
    assert_eq!(at(&image, 45, 45), WHITE);
    assert_eq!(at(&image, 70, 20), WHITE);
    let [r, g, b] = at(&image, 70, 70);
    assert!(r == g && r.abs_diff(64) <= 1 && b == 255, "{r} {g} {b}");
}

#[test]
fn a_form_is_no_part_of_itself() {
    // Painted twice in itself, and so on, it would never end.
    let form = "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] /Length 38 \
        /Resources << /XObject << /A 5 0 R >> >> >>\n\
        stream\n/A Do /A Do 1 0 0 rg 10 10 20 20 re f  \nendstream";
    let image = plain("/XObject << /A 5 0 R >>", "/A Do", &[form]);
    assert_eq!(at(&image, 20, 20), [255, 0, 0]);
    assert_eq!(at(&image, 45, 45), WHITE);
}

#[test]
fn a_glyph_is_no_part_of_itself() {
    // Twice in itself, as the form above.
    let font = "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] \
        /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 65 /Widths [1000] \
        /Encoding << /Differences [65 /a] >> /CharProcs << /a 6 0 R >> \
        /Resources << /Font << /F 5 0 R >> >> >>";
    let glyph = "<< /Length 62 >>\nstream\n\
        1000 0 d0 0 0 500 500 re f BT /F 500 Tf 500 500 Td (AA) Tj ET \nendstream";
    let image = plain(
        "/Font << /F 5 0 R >>",
        "BT /F 40 Tf 10 10 Td (AA) Tj ET",
        &[font, glyph],
    );
    for (x, y) in [(20, 20), (60, 20)] {
        assert_eq!(at(&image, x, y), [0, 0, 0]);
        assert_eq!(at(&image, x + 13, y + 13), WHITE);
    }
}

// Bits that look like chance.
fn noise(seed: &mut u32) -> bool {
    *seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
    *seed >> 16 & 7 < 3
}

fn hex(bits: &[Vec<bool>]) -> String {
    let mut out = String::new();
    for row in bits {
        for b in row.chunks(8) {
            let v = (0..8).fold(0, |v, i| v << 1 | u8::from(b.get(i) == Some(&true)));
            write!(out, "{v:02X}").unwrap();
        }
    }
    out
}

/// A scan on its side is the same picture as its turned bits, whatever its
/// space calls black and white.
#[test]
fn turned_scans_match_upright_ones() {
    let (w, h) = (203, 141);
    let mut seed = 7;
    let bits: Vec<Vec<bool>> = (0..h)
        .map(|_| (0..w).map(|_| noise(&mut seed)).collect())
        .collect();
    // A quarter turn: the first row becomes the right column.
    let turned: Vec<Vec<bool>> = (0..w)
        .map(|x| (0..h).rev().map(|y| bits[y][x]).collect())
        .collect();
    for space in ["/G", "[/I /G 1 <00FF>]", "[/I /RGB 1 <102030E0E0E0>]"] {
        let up = plain(
            "",
            &format!(
                "q 50 0 0 70 20 10 cm BI /W {h} /H {w} /BPC 1 /CS {space} /F /AHx ID {}> EI Q",
                hex(&turned)
            ),
            &[],
        );
        let side = plain(
            "",
            &format!(
                "q 0 -70 50 0 20 80 cm BI /W {w} /H {h} /BPC 1 /CS {space} /F /AHx ID {}> EI Q",
                hex(&bits)
            ),
            &[],
        );
        assert!(up.rgb.iter().any(|v| *v < 200));
        for (a, b) in up.rgb.iter().zip(&side.rgb) {
            assert!(a.abs_diff(*b) <= 1, "{space}: {a} {b}");
        }
    }
}

/// An image so large that it is scaled while it is read, against the same
/// one used twice, which is kept.
#[test]
fn large_images_are_scaled_on_the_way() {
    let (w, h) = (3000, 3000);
    let mut data = String::with_capacity(w * h + 200);
    write!(
        data,
        "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /BitsPerComponent 8 \
         /ColorSpace /DeviceGray /Length {} >>\nstream\n",
        w * h
    )
    .unwrap();
    for y in 0..h {
        for x in 0..w {
            data.push(char::from(
                (x * 7 / 50 + y * 3 / 40 + (x ^ y) % 5) as u8 % 96 + 32,
            ));
        }
    }
    data.push_str("\nendstream");
    let names = "/XObject << /I 5 0 R >>";
    for place in ["80 0 0 60 10 20", "80 0 0 -60 10 80", "-80 0 0 60 90 20"] {
        let once = plain(names, &format!("q {place} cm /I Do Q"), &[&data]);
        let twice = plain(
            names,
            &format!("q {place} cm /I Do Q q 1 0 0 1 0 0 cm 0 0 9 9 re W n {place} cm /I Do Q"),
            &[&data],
        );
        for (i, (a, b)) in once.rgb.iter().zip(&twice.rgb).enumerate() {
            assert!(a.abs_diff(*b) <= 1, "{place} at {i}: {a} {b}");
        }
    }
}

#[test]
fn an_annotation_is_blended_as_one_group() {
    // Yellow on the left half, and over the lower half an annotation that
    // paints cyan twice, the second time over itself.
    let paint = "0 1 1 rg 0 0 100 50 re f 0 1 1 rg 0 0 100 50 re f";
    let shown = |mode: &str, group: &str| {
        let form = format!(
            "<< /Subtype /Form /BBox [0 0 100 50] {group} /Length {} >>\nstream\n{paint}\nendstream",
            paint.len()
        );
        let annotation =
            format!("<< /Subtype /Highlight /Rect [0 0 100 50] /AP << /N 5 0 R >> {mode} >>");
        let file = file("", "1 1 0 rg 0 0 50 100 re f", &[&form, &annotation], true);
        let file = String::from_utf8(file).unwrap();
        // The table is found again by reading the file through.
        let file = file.replace("/Type /Page /Parent", "/Type /Page /Annots [6 0 R] /Parent");
        let image = draw(file.into_bytes(), 100, &RenderOptions::default());
        [at(&image, 25, 25), at(&image, 75, 25), at(&image, 25, 75)]
    };
    let (cyan, green, yellow) = ([0, 255, 255], [0, 255, 0], [255, 255, 0]);
    let group = "/Group << /S /Transparency /I true >>";
    for group in ["", group] {
        assert_eq!(shown("", group), [cyan, cyan, yellow]);
        assert_eq!(shown("/BM /Multiply", group), [green, cyan, yellow]);
        assert_eq!(shown("/BM /Normal", group), [cyan, cyan, yellow]);
    }
}

/// A Type 3 font whose letter `A` fills its square, for `/Font << /F ... >>`.
const BLOCKS: [&str; 2] = [
    "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] \
     /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 65 /Widths [1000] \
     /Encoding << /Differences [65 /a] >> /CharProcs << /a 6 0 R >> >>",
    "<< /Length 42 >>\nstream\n1000 0 0 0 1000 1000 d1 0 0 1000 1000 re f\nendstream",
];

#[test]
fn invisible_text_stays_invisible_in_every_font() {
    let content = "BT /F 20 Tf 10 10 Td 3 Tr (A) Tj 0 Tr (A) Tj ET";
    let image = plain("/Font << /F 5 0 R >>", content, &BLOCKS);
    assert_eq!(at(&image, 20, 20), WHITE);
    assert_eq!(at(&image, 40, 20), [0; 3]);
}

#[test]
fn letters_of_a_text_object_are_one_shape() {
    // The same bold letter three times in one place, half transparent.
    let darkest = |knockout: &str| {
        let resources = format!(
            "/Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Courier-Bold >> >> \
             /ExtGState << /H << /ca 0.5 {knockout} >> >>"
        );
        let content = "/H gs BT /F 120 Tf -72 Tc 10 10 Td (III) Tj ET";
        let image = plain(&resources, content, &[]);
        image.rgb.iter().copied().min().unwrap()
    };
    for knockout in ["", "/TK true"] {
        let v = darkest(knockout);
        assert!((126..=129).contains(&v), "{v}");
    }
    assert!(darkest("/TK false") < 40);
}

#[test]
fn a_clip_along_an_image_shows_no_seam() {
    // Two halves of a black square that meet within a row of pixels.
    let image = "q 0 0 100 50.4 re W n 100 0 0 50.4 0 0 cm /I Do Q \
                 q 0 50.4 100 49.6 re W n 100 0 0 49.6 0 50.4 cm /I Do Q";
    let black = "<< /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 \
                 /ColorSpace /DeviceGray /Filter /ASCIIHexDecode /Length 3 >>\nstream\n00>\nendstream";
    let image = plain("/XObject << /I 5 0 R >>", image, &[black]);
    assert!(image.rgb.iter().all(|v| *v == 0));
}

#[test]
fn a_curve_after_a_closed_path_starts_where_that_began() {
    // A line there and back, then `v` straight up from its first point.
    let image = plain("", "10 10 m 90 10 l h 10 90 10 90 v f", &[]);
    assert_eq!(at(&image, 30, 40), WHITE);
}

#[test]
fn a_code_without_a_glyph_paints_nothing() {
    let font = "/Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Courier-Bold \
                /Encoding << /Differences [65 /.notdef] >> >> >>";
    let image = plain(font, "BT /F 80 Tf 20 20 Td (A) Tj ET", &[]);
    assert!(image.rgb.iter().all(|v| *v == 255));
    // It is as wide as a space: the stem of the next letter is 24 points on.
    let image = plain(font, "BT /F 80 Tf 0 20 Td (AI) Tj ET", &[]);
    assert_eq!(at(&image, 48 + 24, 40), [0; 3]);
}

#[test]
fn an_ink_may_change_its_color_at_once() {
    let function = "<< /FunctionType 4 /Domain [0 1] /Range [0 1 0 1 0 1] /Length 47 >>\nstream\n\
                    {0.5002 lt {1 0 0} {0 0 1} ifelse}             \nendstream";
    let resources = "/ColorSpace << /S [/Separation /Spot /DeviceRGB 5 0 R] >>";
    let content = "/S cs 0.5 sc 0 0 50 100 re f 0.5004 sc 50 0 50 100 re f";
    let image = plain(resources, content, &[function]);
    assert_eq!(at(&image, 20, 50), RED);
    assert_eq!(at(&image, 80, 50), [0, 0, 255]);
}

#[test]
fn no_ink_at_all_is_white() {
    let image = plain("", "0 0 0 0 k 0 0 100 100 re f", &[]);
    assert!(image.rgb.iter().all(|v| *v == 255));
}

#[test]
fn the_soft_mask_of_an_image_takes_the_place_of_the_one_that_is_set() {
    let image = "<< /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /SMask 6 0 R \
                 /ColorSpace /DeviceGray /Filter /ASCIIHexDecode /Length 3 >>\nstream\n00>\nendstream";
    let own = "<< /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 \
               /ColorSpace /DeviceGray /Filter /ASCIIHexDecode /Length 3 >>\nstream\nFF>\nendstream";
    // It lets nothing through.
    let group = "<< /Subtype /Form /BBox [0 0 100 100] /Length 0 \
                 /Group << /S /Transparency /CS /DeviceGray >> >>\nstream\n\nendstream";
    let resources =
        "/XObject << /I 5 0 R >> /ExtGState << /M << /SMask << /S /Luminosity /G 7 0 R >> >> >>";
    let content = "/M gs 0 0 50 100 re f q 50 0 0 100 50 0 cm /I Do Q";
    let image = plain(resources, content, &[image, own, group]);
    assert_eq!(at(&image, 20, 50), WHITE);
    assert_eq!(at(&image, 80, 50), [0; 3]);
}

#[test]
fn a_pattern_lies_where_it_was_set() {
    // Its red half is on the left of the page, also in a form that is moved.
    let tile = "<< /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 100 100] /XStep 100 \
                /YStep 100 /Resources << >> /Length 23 >>\nstream\n1 0 0 rg 0 0 50 100 re f\nendstream";
    let form = "<< /Subtype /Form /BBox [0 0 100 100] /Matrix [1 0 0 1 30 0] /Length 17 >>\n\
                stream\n0 0 60 100 re f  \nendstream";
    let resources = "/Pattern << /P 5 0 R >> /XObject << /F 6 0 R >>";
    let image = plain(resources, "/Pattern cs /P scn /F Do", &[tile, form]);
    assert_eq!(at(&image, 20, 50), WHITE);
    assert_eq!(at(&image, 40, 50), RED);
    assert_eq!(at(&image, 60, 50), WHITE);
}

#[test]
fn a_group_used_often_keeps_the_text_state_around_it() {
    // Small enough, and used often enough, to be drawn from a picture.
    let form = "<< /Subtype /Form /BBox [0 0 40 40] /Length 24 \
                /Group << /S /Transparency /I true >> /Resources << >> >>\n\
                stream\nBT 0 0 Td (A) Tj ET      \nendstream";
    let resources = "/Font << /F 5 0 R >> /XObject << /X 8 0 R >>";
    let mut content = String::from("/F 5 Tf ");
    for _ in 0..12 {
        content.push_str("/X Do ");
    }
    content.push_str("/F 30 Tf 1 0 0 1 50 50 cm /X Do");
    let objects = [BLOCKS[0], BLOCKS[1], "null", form];
    let image = plain(resources, &content, &objects);
    assert_eq!(at(&image, 2, 2), [0; 3]);
    assert_eq!(at(&image, 10, 10), WHITE);
    assert_eq!(at(&image, 75, 75), [0; 3]);
}

#[test]
fn colors_of_a_mesh_are_mixed_in_their_own_space() {
    // From magenta to green, whose mean in Lab is gray.
    let row = |x: &str, color: &str| format!("{x}{x}0000{color}{x}{x}FFFF{color}");
    let data = format!("{}{}>", row("00", "C8FF80"), row("FF", "C80080"));
    let mesh = format!(
        "<< /ShadingType 5 /VerticesPerRow 2 /BitsPerCoordinate 16 /BitsPerComponent 8 \
         /ColorSpace [/Lab << /WhitePoint [0.9505 1 1.089] /Range [-60 60 -60 60] >>] \
         /Decode [0 100 0 100 0 100 -60 60 -60 60] /Filter /ASCIIHexDecode /Length {} >>\n\
         stream\n{data}\nendstream",
        data.len()
    );
    let image = plain("/Shading << /S 5 0 R >>", "/S sh", &[&mesh]);
    let [r, g, b] = at(&image, 50, 50);
    assert!(r.abs_diff(g) < 12 && g.abs_diff(b) < 12, "{r} {g} {b}");
    let [r, g, _] = at(&image, 3, 50);
    assert!(r > g.saturating_add(60), "{r} {g}");
}

#[test]
fn letters_of_other_colors_do_not_show_through() {
    // A red letter over a blue one, half transparent, in one text object.
    let shown = |knockout: &str| {
        let resources = format!(
            "/Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Courier-Bold >> >> \
             /ExtGState << /H << /ca 0.5 {knockout} >> >>"
        );
        let content = "/H gs BT /F 120 Tf 10 10 Td 0 0 1 rg (I) Tj \
                       1 0 0 1 10 10 Tm 1 0 0 rg (I) Tj ET";
        at(&plain(&resources, content, &[]), 46, 40)
    };
    let [r, g, b] = shown("");
    assert!(
        r > 250 && g.abs_diff(127) < 3 && b.abs_diff(127) < 3,
        "{r} {g} {b}"
    );
    assert!(shown("/TK false")[0] < 200);
}

#[test]
fn an_image_is_stretched_to_the_pixels_it_fills() {
    // Two columns, dark and light, from 10.6 to 19.4: they fill nine pixels.
    let image = "<< /Subtype /Image /Width 3 /Height 1 /BitsPerComponent 8 \
                 /ColorSpace /DeviceGray /Filter /ASCIIHexDecode /Length 7 >>\nstream\n00FF00>\nendstream";
    let image = plain(
        "/XObject << /I 5 0 R >>",
        "8.8 0 0 50 10.6 0 cm /I Do",
        &[image],
    );
    let row: Vec<u8> = (9..22).map(|x| at(&image, x, 20)[0]).collect();
    assert_eq!(row[0], 255);
    assert_eq!(row[1], 0, "{row:?}");
    // The first third ends at 13.33.
    assert!(row[4] > 150, "{row:?}");
    assert_eq!(row[10], 0, "{row:?}");
    assert_eq!(row[11], 255);
}

#[test]
fn what_two_clips_cut_meets_without_a_seam() {
    // The same black square twice, cut within a row of pixels.
    let content = "q 0 0 100 50.4 re W n 0 0 100 100 re f Q \
                   q 0 50.4 100 49.6 re W n 0 0 100 100 re f Q";
    let image = plain("", content, &[]);
    assert!(image.rgb.iter().all(|v| *v == 0));
}

#[test]
fn the_default_spaces_stand_for_the_device_ones() {
    // Red by its numbers, and green by what the default space makes of it.
    let resources = "/ColorSpace << /DefaultRGB [/DeviceN [/a /b /c] /DeviceRGB 5 0 R] >>";
    let swap = "<< /FunctionType 4 /Domain [0 1 0 1 0 1] /Range [0 1 0 1 0 1] /Length 14 >>\n\
                stream\n{3 -1 roll}   \nendstream";
    let image = plain(resources, "1 0 0 rg 0 0 100 100 re f", &[swap]);
    assert_eq!(at(&image, 50, 50), [0, 0, 255]);
}

#[test]
fn inline_data_may_hold_the_keyword_that_ends_it() {
    // Forty rows of one byte, among them the keyword between spaces.
    let mut rows = [0u8; 40];
    rows[10..14].copy_from_slice(b" EI ");
    let mut packed = Vec::new();
    for part in rows.chunks(20) {
        packed.push(part.len() as u8 - 1);
        packed.extend_from_slice(part);
    }
    packed.push(128);
    let mut content = b"q 100 0 0 100 0 0 cm BI /W 8 /H 40 /BPC 1 /CS /G /F /RL ID ".to_vec();
    content.extend_from_slice(&packed);
    content.extend_from_slice(b" EI Q 1 0 0 rg 0 0 10 10 re f");
    let hex: String = content.iter().fold(String::new(), |mut s, b| {
        write!(s, "{b:02x}").unwrap();
        s
    });
    let stream = format!(
        "<< /Length {} /Filter /ASCIIHexDecode >>\nstream\n{hex}>\nendstream",
        hex.len() + 1
    );
    let file = String::from_utf8(file("", "", &[&stream], false)).unwrap();
    let file = file.replace("/Contents 4 0 R", "/Contents 5 0 R");
    let image = draw(file.into_bytes(), 100, &RenderOptions::default());
    assert_eq!(at(&image, 5, 5), RED);
    assert_eq!(at(&image, 50, 90), [0; 3]);
    assert_eq!(at(&image, 50, 30), [0; 3]);
}

#[test]
fn an_annotation_in_a_hidden_layer_is_hidden() {
    let shown = |layer: &str| {
        let form = format!(
            "<< /Subtype /Form /BBox [0 0 50 50] {layer} /Length 24 >>\nstream\n\
             1 0 0 rg 0 0 50 50 re f \nendstream"
        );
        let annotation = "<< /Subtype /Stamp /Rect [0 0 50 50] /AP << /N 5 0 R >> >>";
        let group = "<< /Type /OCG /Name (Layer) >>";
        let file = String::from_utf8(file("", "", &[&form, annotation, group], true)).unwrap();
        let file = file
            .replace("/Type /Page /Parent", "/Type /Page /Annots [6 0 R] /Parent")
            .replace(
                "/Type /Catalog",
                "/Type /Catalog /OCProperties << /OCGs [7 0 R] /D << /OFF [7 0 R] >> >>",
            );
        at(
            &draw(file.into_bytes(), 100, &RenderOptions::default()),
            25,
            25,
        )
    };
    assert_eq!(shown(""), RED);
    assert_eq!(shown("/OC 7 0 R"), WHITE);
}

#[test]
fn patterns_within_patterns_end() {
    // Forty of them, each filled twice with the next: 2^40 fills.
    let cell = |inner: usize| {
        let paint = "/Pattern cs /P scn 0 0 100 100 re f /P scn 0 0 100 100 re f";
        format!(
            "<< /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 100 100] /XStep 100 \
             /YStep 100 /Resources << /Pattern << /P {inner} 0 R >> >> /Length {} >>\n\
             stream\n{paint}\nendstream",
            paint.len()
        )
    };
    let mut objects: Vec<String> = (0..40).map(|i| cell(6 + i)).collect();
    objects.push(
        "<< /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 100 100] /XStep 100 \
         /YStep 100 /Resources << >> /Length 26 >>\nstream\n1 0 0 rg 0 0 100 100 re f \nendstream"
            .to_owned(),
    );
    let objects: Vec<&str> = objects.iter().map(String::as_str).collect();
    let content = "/Pattern cs /P scn 0 0 100 100 re f";
    let image = plain("/Pattern << /P 5 0 R >>", content, &objects);
    assert_eq!(at(&image, 50, 50), RED);
}

#[test]
fn a_long_page_stops_at_its_time_limit() {
    // Ten forms, each drawn ten times by the one before, blending.
    let form = |body: &str, resources: &str| {
        format!(
            "<< /Subtype /Form /BBox [0 0 100 100] /Group << /S /Transparency >> \
             /Resources << {resources} >> /Length {} >>\nstream\n{body}\nendstream",
            body.len()
        )
    };
    let ten = "/F Do ".repeat(10);
    let mut objects: Vec<String> = (0..12)
        .map(|i| form(&ten, &format!("/XObject << /F {} 0 R >>", 6 + i)))
        .collect();
    objects.push(form(
        "/M gs 1 0 0 rg 0 0 50 50 re f",
        "/ExtGState << /M << /BM /Multiply >> >>",
    ));
    let objects: Vec<&str> = objects.iter().map(String::as_str).collect();
    let file = file("/XObject << /F 5 0 R >>", "/F Do", &objects, true);
    let begun = std::time::Instant::now();
    let options = RenderOptions {
        time_limit: Some(Duration::from_millis(300)),
        ..RenderOptions::default()
    };
    let doc = Arc::new(Document::open(file).unwrap());
    let mut image = Bitmap {
        width: 100,
        height: 100,
        ..Bitmap::default()
    };
    let page = doc.page(1).unwrap();
    assert!(!doc.render_in_time(&page, &mut image, &options).unwrap());
    assert!(begun.elapsed() < Duration::from_secs(20));
}

#[test]
fn tiny_shapes_side_by_side_cover_the_paper() {
    let at_step = |k: u32| 40.0 + f64::from(k) * 0.1;
    let squares: Vec<String> = (0..10_000)
        .map(|k| format!("{:.1} {:.1} .1 .1 re f", at_step(k / 100), at_step(k % 100)))
        .collect();
    let content = format!("1 0 0 rg {}", squares.join(" "));
    let image = plain("", &content, &[]);
    let [r, g, b] = at(&image, 45, 45);
    assert!(r == 255 && g < 3 && b < 3);
    assert_eq!(at(&image, 38, 45), WHITE);
}

/// A page whose content holds the next one inside of it, `depth` times over.
fn nested(depth: usize, entry: &str, show: &str, object: impl Fn(&str, &str) -> String) -> Vec<u8> {
    let objects: Vec<String> = (0..depth)
        .map(|i| {
            let (resources, content) = if i + 1 == depth {
                (String::new(), String::from("1 0 0 rg 0 0 100 100 re f"))
            } else {
                (entry.replace('#', &(i + 6).to_string()), show.to_owned())
            };
            object(&resources, &content)
        })
        .collect();
    let objects: Vec<&str> = objects.iter().map(String::as_str).collect();
    file(&entry.replace('#', "5"), show, &objects, true)
}

fn nested_form(extra: &str, resources: &str, content: &str) -> String {
    format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] {extra} /Resources << {resources} >> /Length {} >>\nstream\n{content}\nendstream",
        content.len()
    )
}

/// Contents may sit inside one another as deep as a file likes: what is too
/// deep is left out, and the thread that reads them never runs out of stack.
#[test]
fn stops_at_contents_nested_too_deep() {
    const DEEP: usize = 3000;
    let options = RenderOptions {
        time_limit: Some(Duration::from_secs(20)),
        ..RenderOptions::default()
    };
    let form = "/XObject << /X # 0 R >>";
    let group = "/Group << /S /Transparency /I true >>";
    for extra in ["", group] {
        let whole = nested(300, form, "/X Do", |r, c| nested_form(extra, r, c));
        let bitmap = draw(whole, 20, &options);
        assert_eq!(&bitmap.rgb[..3], &[255, 0, 0], "300 deep is still drawn");
        draw(
            nested(DEEP, form, "/X Do", |r, c| nested_form(extra, r, c)),
            20,
            &options,
        );
    }
    let pattern = |r: &str, c: &str| {
        format!(
            "<< /Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 100 100] /XStep 100 /YStep 100 /Resources << {r} >> /Length {} >>\nstream\n{c}\nendstream",
            c.len()
        )
    };
    draw(
        nested(
            DEEP,
            "/Pattern << /X # 0 R >>",
            "/Pattern cs /X scn 0 0 100 100 re f",
            pattern,
        ),
        20,
        &options,
    );
    // Soft masks whose groups have soft masks, written in place.
    draw(
        nested(
            DEEP,
            "/ExtGState << /X << /SMask << /S /Luminosity /G # 0 R >> >> >>",
            "/X gs 1 0 0 rg 0 0 100 100 re f",
            |r, c| nested_form(group, r, c),
        ),
        20,
        &options,
    );
}
